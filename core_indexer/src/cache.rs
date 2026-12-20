//! Disposable extraction/ProjectedGraph cache (OKFgraph migration Phase 2).
//!
//! The graph cache lives at `.coderadar/cache/graph.bin`. It is never part of
//! a backup or migration: losing it only costs re-extraction. Every failure
//! to read, validate or write it is ignored by the graph builders (the cache
//! never fails project open and never supplies a stale/wrong graph).
//!
//! File layout (all integers little-endian):
//!
//! ```text
//! magic            8 bytes  b"CRGRAPH\0"
//! format_version   u16      1
//! extractor_version u32
//! config_fingerprint [u8; 32]  BLAKE3 derive_key("coderadar.cache.v1", canonical JSON bytes)
//! payload          postcard-serialized CachePayload
//! checksum         [u8; 32]  BLAKE3 of every preceding byte
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::ProjectedGraph;

/// Cache file magic.
pub const MAGIC: &[u8; 8] = b"CRGRAPH\0";
/// Current cache container format version.
pub const CACHE_FORMAT_VERSION: u16 = 1;
/// Extraction schema version. Bump when extracted fragments change shape.
pub const EXTRACTOR_VERSION: u32 = 1;
/// Directory holding disposable cache files (root-relative).
pub const CACHE_DIR: &str = ".coderadar/cache";
/// The graph cache filename.
pub const CACHE_FILE: &str = "graph.bin";

const HEADER_LEN: usize = 8 + 2 + 4 + 32;
const CHECKSUM_LEN: usize = 32;
const LOCK_WAIT_ATTEMPTS: usize = 400;
const LOCK_STALE_SECS: u64 = 120;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Per-file cache key.
///
/// Inside Git repositories the key is the Git blob object id (dirty working
/// tree files are hashed to the same object id space with `gix`). Non-Git
/// projects use an explicitly tagged content-hash variant (BLAKE3 hex).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ContentKey {
    Git {
        blob_oid: String,
        path: String,
        extractor_version: u32,
    },
    NonGit {
        content_hash: String,
        path: String,
        extractor_version: u32,
    },
}

impl ContentKey {
    pub fn git(blob_oid: impl Into<String>, path: impl Into<String>) -> Self {
        ContentKey::Git {
            blob_oid: blob_oid.into(),
            path: path.into(),
            extractor_version: EXTRACTOR_VERSION,
        }
    }

    pub fn non_git(content_hash: impl Into<String>, path: impl Into<String>) -> Self {
        ContentKey::NonGit {
            content_hash: content_hash.into(),
            path: path.into(),
            extractor_version: EXTRACTOR_VERSION,
        }
    }

    pub fn path(&self) -> &str {
        match self {
            ContentKey::Git { path, .. } | ContentKey::NonGit { path, .. } => path,
        }
    }

    pub fn extractor_version(&self) -> u32 {
        match self {
            ContentKey::Git {
                extractor_version, ..
            }
            | ContentKey::NonGit {
                extractor_version, ..
            } => *extractor_version,
        }
    }

    pub fn is_git(&self) -> bool {
        matches!(self, ContentKey::Git { .. })
    }
}

/// One cached per-file extraction result plus the metadata history reads need.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedFile {
    /// Root-relative forward-slash path.
    pub path: String,
    /// Extracted, pre-resolution fragment (`CodeGraph::build_fragment`).
    pub fragment: ProjectedGraph,
    /// SHA-256 hex of the exact source bytes (existing digest shape).
    pub digest: String,
    /// Raw source byte count.
    pub size_bytes: u64,
    /// Line count using the existing content-spine rule.
    pub line_count: u64,
}

/// Framework route node persisted alongside the disposable extraction cache.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedRoute {
    pub id: String,
    pub pattern: String,
    pub file_path: String,
    pub handler_id: String,
    #[serde(default)]
    pub methods: Vec<String>,
    pub framework: String,
}

/// The postcard payload of `graph.bin`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CachePayload {
    pub files: BTreeMap<ContentKey, CachedFile>,
    /// Synthetic framework route nodes (Phase 3; absent in older caches).
    #[serde(default)]
    pub routes: BTreeMap<String, CachedRoute>,
    /// Synthetic projection edges as `(source, target)` pairs.
    #[serde(default)]
    pub synthetic_edges: std::collections::BTreeSet<(String, String)>,
}

impl CachePayload {
    pub fn get(&self, key: &ContentKey) -> Option<&CachedFile> {
        self.files.get(key)
    }

    pub fn insert(&mut self, key: ContentKey, file: CachedFile) -> Option<CachedFile> {
        self.files.insert(key, file)
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// Parsed header of a cache file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheHeader {
    pub format_version: u16,
    pub extractor_version: u32,
    pub config_fingerprint: [u8; 32],
}

/// Typed cache errors (maintenance/test surface; graph builders ignore them).
#[derive(Debug)]
pub enum CacheError {
    Io(String),
    BadMagic,
    UnsupportedFormat(u16),
    ExtractorMismatch { found: u32, expected: u32 },
    FingerprintMismatch,
    ChecksumMismatch,
    Truncated,
    Decode(String),
    LockTimeout,
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CacheError::Io(message) => write!(f, "cache I/O error: {message}"),
            CacheError::BadMagic => write!(f, "not a CodeRadar graph cache (bad magic)"),
            CacheError::UnsupportedFormat(version) => {
                write!(f, "unsupported graph cache format version {version}")
            }
            CacheError::ExtractorMismatch { found, expected } => write!(
                f,
                "graph cache extractor version {found} does not match {expected}"
            ),
            CacheError::FingerprintMismatch => {
                write!(f, "graph cache config fingerprint does not match")
            }
            CacheError::ChecksumMismatch => write!(f, "graph cache checksum mismatch"),
            CacheError::Truncated => write!(f, "graph cache is truncated"),
            CacheError::Decode(message) => write!(f, "graph cache decode failed: {message}"),
            CacheError::LockTimeout => write!(f, "timed out waiting for graph cache lock"),
        }
    }
}

impl std::error::Error for CacheError {}

impl From<std::io::Error> for CacheError {
    fn from(error: std::io::Error) -> Self {
        CacheError::Io(error.to_string())
    }
}

impl CacheError {
    /// Whether an existing cache file should be removed after this error.
    pub fn invalidates_file(&self) -> bool {
        !matches!(self, CacheError::Io(_) | CacheError::LockTimeout)
    }
}

/// `.coderadar/cache/graph.bin` for `root`.
pub fn cache_path(root: &Path) -> PathBuf {
    root.join(CACHE_DIR).join(CACHE_FILE)
}

/// Canonicalize a JSON value (sorted object keys) so fingerprints are stable
/// across serializers/insertion orders.
fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for key in keys {
                out.insert(key.clone(), canonical_json(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

/// BLAKE3 fingerprint over the active project/resolution/framework config.
///
/// Encoding contract: recursively sort every JSON object key (arrays keep
/// their order), then serialize compactly with `serde_json::to_vec` (UTF-8,
/// no insignificant whitespace), and hash with `BLAKE3(derive_key(
/// "coderadar.cache.v1"), canonical_bytes)` (32 bytes, lowercase hex in
/// fixtures). The empty config case hashes zero bytes.
pub fn config_fingerprint_bytes(canonical_bytes: &[u8]) -> [u8; 32] {
    crate::okf::hash::derive_32(crate::okf::hash::CACHE_CONFIG_DOMAIN, canonical_bytes)
}

pub fn config_fingerprint_for(config: &Value) -> [u8; 32] {
    let canonical = canonical_json(config);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    config_fingerprint_bytes(&bytes)
}

/// Fingerprint of the process's currently active configuration.
pub fn config_fingerprint() -> [u8; 32] {
    config_fingerprint_for(&crate::config_activation::active_json())
}

/// Encode a payload into the versioned file format.
pub fn encode(
    payload: &CachePayload,
    fingerprint: [u8; 32],
    extractor_version: u32,
    format_version: u16,
) -> Result<Vec<u8>, CacheError> {
    let payload_bytes = postcard::to_allocvec(payload)
        .map_err(|error| CacheError::Decode(format!("serialize: {error}")))?;
    let mut out = Vec::with_capacity(HEADER_LEN + payload_bytes.len() + CHECKSUM_LEN);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&format_version.to_le_bytes());
    out.extend_from_slice(&extractor_version.to_le_bytes());
    out.extend_from_slice(&fingerprint);
    out.extend_from_slice(&payload_bytes);
    let checksum = blake3::hash(&out);
    out.extend_from_slice(checksum.as_bytes());
    Ok(out)
}

/// Decode and validate a cache file's header and checksum.
pub fn decode_header(bytes: &[u8]) -> Result<CacheHeader, CacheError> {
    if bytes.len() < HEADER_LEN + CHECKSUM_LEN {
        return Err(CacheError::Truncated);
    }
    let body_len = bytes.len() - CHECKSUM_LEN;
    let body = &bytes[..body_len];
    let trailer = &bytes[body_len..];
    let expected = blake3::hash(body);
    if trailer != expected.as_bytes() {
        return Err(CacheError::ChecksumMismatch);
    }
    if &body[..8] != MAGIC {
        return Err(CacheError::BadMagic);
    }
    let format_version = u16::from_le_bytes([body[8], body[9]]);
    if format_version != CACHE_FORMAT_VERSION {
        return Err(CacheError::UnsupportedFormat(format_version));
    }
    let extractor_version = u32::from_le_bytes([body[10], body[11], body[12], body[13]]);
    let mut fingerprint = [0u8; 32];
    fingerprint.copy_from_slice(&body[14..46]);
    Ok(CacheHeader {
        format_version,
        extractor_version,
        config_fingerprint: fingerprint,
    })
}

/// Full decode with expected extractor version and fingerprint.
pub fn decode(
    bytes: &[u8],
    expected_fingerprint: [u8; 32],
    expected_extractor: u32,
) -> Result<(CachePayload, CacheHeader), CacheError> {
    let header = decode_header(bytes)?;
    if header.extractor_version != expected_extractor {
        return Err(CacheError::ExtractorMismatch {
            found: header.extractor_version,
            expected: expected_extractor,
        });
    }
    if header.config_fingerprint != expected_fingerprint {
        return Err(CacheError::FingerprintMismatch);
    }
    let body_len = bytes.len() - CHECKSUM_LEN;
    let payload_bytes = &bytes[HEADER_LEN..body_len];
    let payload: CachePayload = postcard::from_bytes(payload_bytes)
        .map_err(|error| CacheError::Decode(error.to_string()))?;
    Ok((payload, header))
}

/// Read a cache file at an explicit path, validating it against the given
/// expected header values. Corrupt/mismatched files are removed best-effort.
pub fn load_from(
    path: &Path,
    expected_fingerprint: [u8; 32],
    expected_extractor: u32,
) -> Option<CachePayload> {
    let bytes = fs::read(path).ok()?;
    match decode(&bytes, expected_fingerprint, expected_extractor) {
        Ok((payload, _header)) => Some(payload),
        Err(error) => {
            if error.invalidates_file() {
                let _ = fs::remove_file(path);
            }
            None
        }
    }
}

/// Read `root`'s cache using the active config fingerprint. Any mismatch or
/// corruption deletes the cache and returns `None` (never fails open).
pub fn load(root: &Path) -> Option<CachePayload> {
    let fingerprint = config_fingerprint();
    load_with_fingerprint(root, fingerprint)
}

/// Read `root`'s cache with an explicit configuration fingerprint.
pub fn load_with_fingerprint(root: &Path, fingerprint: [u8; 32]) -> Option<CachePayload> {
    load_from(&cache_path(root), fingerprint, EXTRACTOR_VERSION)
}

fn acquire_lock(lock_path: &Path) -> Result<FileLock, CacheError> {
    for _ in 0..LOCK_WAIT_ATTEMPTS {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_path)
        {
            Ok(mut file) => {
                let _ = write!(file, "{}", std::process::id());
                let _ = file.sync_all();
                return Ok(FileLock {
                    path: lock_path.to_path_buf(),
                });
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                // Break a stale lock left by a crashed writer.
                if let Ok(meta) = fs::metadata(lock_path) {
                    if let Ok(modified) = meta.modified() {
                        if SystemTime::now()
                            .duration_since(modified)
                            .is_ok_and(|age| age.as_secs() > LOCK_STALE_SECS)
                        {
                            let _ = fs::remove_file(lock_path);
                            continue;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(CacheError::LockTimeout)
}

struct FileLock {
    path: PathBuf,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        for _ in 0..10 {
            match fs::remove_file(&self.path) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    }
}

#[cfg(unix)]
fn set_private_mode(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_private_mode(_path: &Path) -> std::io::Result<()> {
    // Windows has no POSIX mode bits; the file inherits the user-profile
    // ACLs of `.coderadar`. Best-effort no-op.
    Ok(())
}

/// Atomically write `root`'s cache with the active config fingerprint.
///
/// Uses a sibling temp file + rename and an advisory lock file. Callers treat
/// errors as non-fatal (cache never fails project open).
pub fn write(root: &Path, payload: &CachePayload) -> Result<(), CacheError> {
    let fingerprint = config_fingerprint();
    write_with_fingerprint(root, payload, fingerprint)
}

/// Atomically write `root`'s cache with an explicit configuration fingerprint.
pub fn write_with_fingerprint(
    root: &Path,
    payload: &CachePayload,
    fingerprint: [u8; 32],
) -> Result<(), CacheError> {
    write_with_header(
        root,
        payload,
        fingerprint,
        EXTRACTOR_VERSION,
        CACHE_FORMAT_VERSION,
    )
}

/// Atomic write at an explicit path/header (used by cache tests and Git
/// builders that already computed the fingerprint).
pub fn write_to(
    path: &Path,
    payload: &CachePayload,
    fingerprint: [u8; 32],
    extractor_version: u32,
    format_version: u16,
) -> Result<(), CacheError> {
    let bytes = encode(payload, fingerprint, extractor_version, format_version)?;
    let parent = path
        .parent()
        .ok_or_else(|| CacheError::Io("cache path has no parent".to_string()))?;
    fs::create_dir_all(parent)?;
    let lock_path = path.with_extension("bin.lock");
    let lock = acquire_lock(&lock_path)?;
    let _guard = lock;
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = path.with_file_name(format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("graph.bin"),
        std::process::id(),
        seq
    ));
    let result = (|| -> Result<(), CacheError> {
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        set_private_mode(&temp_path)?;
        // Windows can transiently refuse a replace while another handle
        // (antivirus/indexer) closes on the freshly written file; retry a
        // few times without giving up the serialized atomic replace.
        let mut renamed = fs::rename(&temp_path, path);
        if renamed.is_err() {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(5));
                renamed = fs::rename(&temp_path, path);
                if renamed.is_ok() {
                    break;
                }
            }
        }
        renamed?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn write_with_header(
    root: &Path,
    payload: &CachePayload,
    fingerprint: [u8; 32],
    extractor_version: u32,
    format_version: u16,
) -> Result<(), CacheError> {
    write_to(
        &cache_path(root),
        payload,
        fingerprint,
        extractor_version,
        format_version,
    )
}

/// Remove the cache file if present (best effort).
pub fn clear(root: &Path) {
    let _ = fs::remove_file(cache_path(root));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Language, Module};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn fragment(path: &str) -> ProjectedGraph {
        let mut g = ProjectedGraph {
            modules: HashMap::new(),
            classes: HashMap::new(),
            functions: HashMap::new(),
            imports: HashMap::new(),
            constants: HashMap::new(),
            type_aliases: HashMap::new(),
            routes: HashMap::new(),
            file_to_modules: HashMap::new(),
            module_by_dotted_name: HashMap::new(),
            module_path_index: HashMap::new(),
            importers: HashMap::new(),
            imports_by_importer: HashMap::new(),
            callers_by_callee: HashMap::new(),
            callees_by_caller: HashMap::new(),
            call_evidence: HashMap::new(),
            call_confidence: HashMap::new(),
            subclasses: HashMap::new(),
            implementers: HashMap::new(),
            instantiated_by: HashMap::new(),
            referenced_by: HashMap::new(),
            path_maps: crate::graph::path_maps::PathMaps::default(),
            decorated_by: HashMap::new(),
            overridden_by: HashMap::new(),
            overrides_base: HashMap::new(),
            ambiguous_bases: Vec::new(),
            synthetic_edges: Default::default(),
        };
        let id = format!("{path}::module");
        g.modules.insert(
            id.clone(),
            Arc::new(Module {
                id,
                name: path.to_string(),
                path: PathBuf::from(path),
                language: Language::Python,
                package: None,
                exports: Vec::new(),
                star_exports: None,
                uses: Vec::new(),
                resolved_uses: Vec::new(),
                attr_reads: Vec::new(),
                classes: Vec::new(),
                functions: Vec::new(),
                imports: Vec::new(),
                constants: Vec::new(),
                type_aliases: Vec::new(),
                parse_quality: crate::types::ParseQuality::Clean,
                file_version: 1,
                content_hash: 1,
                embedding: Default::default(),
            }),
        );
        g
    }

    fn payload(path: &str) -> CachePayload {
        let mut p = CachePayload::default();
        let key = ContentKey::git("a".repeat(40), path);
        p.insert(
            key,
            CachedFile {
                path: path.to_string(),
                fragment: fragment(path),
                digest: "b".repeat(64),
                size_bytes: 7,
                line_count: 1,
            },
        );
        p
    }

    #[test]
    fn round_trip_reuse_and_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let fp = [7u8; 32];
        let path = cache_path(dir.path());
        let p = payload("a.py");
        write_to(&path, &p, fp, EXTRACTOR_VERSION, CACHE_FORMAT_VERSION).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], MAGIC);
        let (got, header) = decode(&bytes, fp, EXTRACTOR_VERSION).unwrap();
        assert_eq!(header.format_version, 1);
        assert_eq!(got.files.len(), 1);
        let entry = got.files.values().next().unwrap();
        assert_eq!(entry.path, "a.py");
        assert!(entry.fragment.modules.contains_key("a.py::module"));
        // Wrong fingerprint/mismatched extractor/truncated/corrupt all reject.
        assert!(matches!(
            decode(&bytes, [8u8; 32], EXTRACTOR_VERSION),
            Err(CacheError::FingerprintMismatch)
        ));
        assert!(matches!(
            decode(&bytes, fp, EXTRACTOR_VERSION + 1),
            Err(CacheError::ExtractorMismatch { .. })
        ));
        assert!(matches!(
            decode(&bytes[..bytes.len() - 1], fp, EXTRACTOR_VERSION),
            Err(CacheError::ChecksumMismatch) | Err(CacheError::Truncated)
        ));
        let mut bad = bytes.clone();
        let mid = HEADER_LEN + 1;
        bad[mid] ^= 0xff;
        assert!(matches!(
            decode(&bad, fp, EXTRACTOR_VERSION),
            Err(CacheError::ChecksumMismatch)
        ));
        // Version mismatch.
        let old = encode(&p, fp, EXTRACTOR_VERSION, 99).unwrap();
        assert!(matches!(
            decode(&old, fp, EXTRACTOR_VERSION),
            Err(CacheError::UnsupportedFormat(99))
        ));
    }

    #[test]
    fn corrupt_or_missing_file_is_deleted_and_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(dir.path());
        let fp = [1u8; 32];
        assert!(load_from(&path, fp, EXTRACTOR_VERSION).is_none());
        write_to(
            &path,
            &payload("a.py"),
            fp,
            EXTRACTOR_VERSION,
            CACHE_FORMAT_VERSION,
        )
        .unwrap();
        fs::write(&path, b"not a cache").unwrap();
        assert!(load_from(&path, fp, EXTRACTOR_VERSION).is_none());
        assert!(!path.exists(), "corrupt cache must be deleted");
        write_to(
            &path,
            &payload("a.py"),
            fp,
            EXTRACTOR_VERSION,
            CACHE_FORMAT_VERSION,
        )
        .unwrap();
        // Config fingerprint mismatch deletes it too.
        assert!(load_from(&path, [2u8; 32], EXTRACTOR_VERSION).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn atomic_write_replaces_existing_and_sets_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(dir.path());
        let fp = [3u8; 32];
        write_to(
            &path,
            &payload("a.py"),
            fp,
            EXTRACTOR_VERSION,
            CACHE_FORMAT_VERSION,
        )
        .unwrap();
        write_to(
            &path,
            &payload("b.py"),
            fp,
            EXTRACTOR_VERSION,
            CACHE_FORMAT_VERSION,
        )
        .unwrap();
        let (got, _) = decode(&fs::read(&path).unwrap(), fp, EXTRACTOR_VERSION).unwrap();
        assert_eq!(got.files.len(), 1);
        assert_eq!(got.files.values().next().unwrap().path, "b.py");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // No temp or lock files left behind.
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["graph.bin".to_string()]);
    }

    #[test]
    fn concurrent_writers_are_serialized_and_leave_valid_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let fp = [9u8; 32];
        let path = cache_path(&root);
        let mut handles = Vec::new();
        for i in 0..8 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let p = payload(&format!("f{i}.py"));
                write_to(&path, &p, fp, EXTRACTOR_VERSION, CACHE_FORMAT_VERSION).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let (got, _) = decode(&fs::read(&path).unwrap(), fp, EXTRACTOR_VERSION).unwrap();
        assert_eq!(got.files.len(), 1);
        let name = got.files.values().next().unwrap().path.clone();
        assert!(name.starts_with('f') && name.ends_with(".py"));
    }

    #[test]
    fn content_key_is_explicitly_tagged_and_path_scoped() {
        let git = ContentKey::git("a".repeat(40), "pkg/a.py");
        let nongit = ContentKey::non_git("b".repeat(64), "pkg/a.py");
        assert_ne!(git, nongit);
        assert!(git.is_git());
        assert!(!nongit.is_git());
        assert_eq!(git.path(), "pkg/a.py");
        assert_eq!(git.extractor_version(), EXTRACTOR_VERSION);
        // A different blob/hash for the same path is a cache miss.
        assert_ne!(git, ContentKey::git("c".repeat(40), "pkg/a.py"));
        assert_ne!(git, ContentKey::git("a".repeat(40), "pkg/b.py"));
    }
}

#[cfg(test)]
mod config_fingerprint_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fingerprint_is_canonical_and_sensitive_to_values() {
        let a = config_fingerprint_for(&json!({"b": [1, 2], "a": {"y": 2, "x": 1}}));
        let b = config_fingerprint_for(&json!({"a": {"x": 1, "y": 2}, "b": [1, 2]}));
        let c = config_fingerprint_for(&json!({"a": {"x": 1, "y": 3}, "b": [1, 2]}));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn fingerprint_matches_hash_contract_fixture_cases() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/okf/embeddings/hash_contract.json"
        ))
        .expect("hash contract fixture");
        let cases = fixture["config_fingerprint_cases"].as_array().unwrap();
        assert_eq!(cases.len(), 3);
        for case in cases {
            let bytes = case["canonical_bytes_utf8"].as_str().unwrap().as_bytes();
            let want = case["blake3_hex"].as_str().unwrap();
            let got = crate::okf::hash::hex_lower(&config_fingerprint_bytes(bytes));
            assert_eq!(got, want, "{}", case["name"]);
        }
        // The JSON canonical encoding produces the same bytes as the
        // fixture's recorded strings for the two JSON cases.
        let minimal = config_fingerprint_for(&json!({"roots": [], "exclude": []}));
        assert_eq!(
            crate::okf::hash::hex_lower(&minimal),
            "043d9b47412d29e25b78681f86df706262bc8568a42f751a21c78e7b0d2bf887"
        );
        let project = config_fingerprint_for(&json!({
            "exclude": ["**/__pycache__/**"],
            "roots": ["src", "tests"],
            "embedding": {
                "model": "google/embeddinggemma-2",
                "dimension": 512,
            },
        }));
        assert_eq!(
            crate::okf::hash::hex_lower(&project),
            "34a66dbe41446a43afffa346f64b4f2dccf2832de338e1285a69ed0001d518cf"
        );
        // Empty config: canonical bytes are empty, not "{}".
        assert_eq!(
            crate::okf::hash::hex_lower(&config_fingerprint_bytes(b"")),
            "1ce2141437173b25b57732c1c7f0e510d65cca4ab9478e36df9d5ef16701aada"
        );
    }

    #[test]
    fn root_cache_roundtrips_with_active_fingerprint_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = CachePayload::default();
        p.insert(
            ContentKey::non_git("a".repeat(64), "pkg/a.py"),
            CachedFile {
                path: "pkg/a.py".to_string(),
                fragment: ProjectedGraph {
                    modules: std::collections::HashMap::new(),
                    classes: std::collections::HashMap::new(),
                    functions: std::collections::HashMap::new(),
                    imports: std::collections::HashMap::new(),
                    constants: std::collections::HashMap::new(),
                    type_aliases: std::collections::HashMap::new(),
                    routes: std::collections::HashMap::new(),
                    file_to_modules: std::collections::HashMap::new(),
                    module_by_dotted_name: std::collections::HashMap::new(),
                    module_path_index: std::collections::HashMap::new(),
                    importers: std::collections::HashMap::new(),
                    imports_by_importer: std::collections::HashMap::new(),
                    callers_by_callee: std::collections::HashMap::new(),
                    callees_by_caller: std::collections::HashMap::new(),
                    call_evidence: std::collections::HashMap::new(),
                    call_confidence: std::collections::HashMap::new(),
                    subclasses: std::collections::HashMap::new(),
                    implementers: std::collections::HashMap::new(),
                    instantiated_by: std::collections::HashMap::new(),
                    referenced_by: std::collections::HashMap::new(),
                    path_maps: crate::graph::path_maps::PathMaps::default(),
                    decorated_by: std::collections::HashMap::new(),
                    overridden_by: std::collections::HashMap::new(),
                    overrides_base: std::collections::HashMap::new(),
                    ambiguous_bases: Vec::new(),
                    synthetic_edges: Default::default(),
                },
                digest: "b".repeat(64),
                size_bytes: 1,
                line_count: 1,
            },
        );
        let path = cache_path(dir.path());
        let fingerprint = config_fingerprint();
        write_to(
            &path,
            &p,
            fingerprint,
            EXTRACTOR_VERSION,
            CACHE_FORMAT_VERSION,
        )
        .unwrap();
        let loaded =
            load_from(&path, fingerprint, EXTRACTOR_VERSION).expect("matching fingerprint loads");
        assert_eq!(loaded.files.len(), 1);
        clear(dir.path());
        assert!(load_from(&path, fingerprint, EXTRACTOR_VERSION).is_none());
        assert!(!path.exists());
    }
}
