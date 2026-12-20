//! Canonical repository-relative paths and entity ids (migration plan §4.2).
//!
//! The contract is lexical: no filesystem access, no case folding, no Unicode
//! normalization. Windows and POSIX callers that name the same project file
//! produce the same key. Mirrored from the OKFgraph 0.19.0 canonicalizer so
//! both write boundaries agree byte-for-byte.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalError {
    pub message: String,
    pub raw: String,
}

impl std::fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CanonicalError {}

fn invalid(message: impl Into<String>, raw: &str) -> CanonicalError {
    CanonicalError {
        message: message.into(),
        raw: raw.to_string(),
    }
}

/// Normalize a repo-relative file path.
///
/// * `\` becomes `/`, leading `./` is stripped and duplicate `/` collapse.
/// * Absolute paths, Windows drive prefixes, `..` segments, empty paths and
///   newlines/NUL bytes are refused.
/// * Case and Unicode are preserved exactly.
pub fn normalize_file_path(raw: &str) -> Result<String, CanonicalError> {
    if raw.is_empty() || raw.trim().is_empty() {
        return Err(invalid("file path must not be empty", raw));
    }
    if raw.contains('\n') || raw.contains('\r') || raw.contains('\0') {
        return Err(invalid(
            "file path must not contain newlines or NUL bytes",
            raw,
        ));
    }
    let replaced = raw.replace('\\', "/");
    if replaced.starts_with('/') {
        return Err(invalid(
            format!("file path must be relative, got absolute path '{raw}'"),
            raw,
        ));
    }
    let mut rest = replaced.as_str();
    loop {
        if let Some(stripped) = rest.strip_prefix("./") {
            rest = stripped;
        } else if rest == "." {
            rest = "";
        } else {
            break;
        }
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(invalid(
            format!("file path must not carry a drive prefix: '{raw}'"),
            raw,
        ));
    }
    let trailing_slash = rest.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(invalid(
                format!("file path must not escape its root with '..': '{raw}'"),
                raw,
            ));
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return Err(invalid("file path is empty after normalization", raw));
    }
    let mut out = segments.join("/");
    if trailing_slash {
        out.push('/');
    }
    Ok(out)
}

/// Normalize a canonical entity id: `<relative-path>::<Qualified.name>` or a
/// file-only `<relative-path>` anchor. Only the path half is normalized; the
/// symbol half is preserved verbatim. The function is idempotent.
pub fn normalize_canonical_id(raw: &str) -> Result<String, CanonicalError> {
    if raw.is_empty() || raw.trim().is_empty() {
        return Err(invalid("canonical id must not be empty", raw));
    }
    if raw.contains('\n') || raw.contains('\r') || raw.contains('\0') {
        return Err(invalid(
            "canonical id must not contain newlines or NUL bytes",
            raw,
        ));
    }
    match raw.split_once("::") {
        Some((path, symbol)) => {
            if symbol.is_empty() {
                return Err(invalid("canonical id has an empty symbol name", raw));
            }
            let path = normalize_file_path(path)?;
            Ok(format!("{path}::{symbol}"))
        }
        None => normalize_file_path(raw),
    }
}

/// Normalize an annotation `about` target when it is a canonical entity id;
/// legacy arbitrary targets (`commit:…`, `branch:…`, …) are preserved
/// verbatim so existing annotation ids stay stable.
pub fn normalize_about_lenient(raw: &str) -> Result<String, CanonicalError> {
    if raw.trim().is_empty() || raw.contains('\n') || raw.contains('\r') {
        return Err(invalid(
            format!("cannot annotate {raw:?}: about must be non-empty and have no newline"),
            raw,
        ));
    }
    if raw.starts_with("annotation:") || raw.starts_with("comment:") {
        return Err(invalid(
            format!("cannot annotate {raw:?}: annotations cannot target annotations or comments"),
            raw,
        ));
    }
    if raw.starts_with("commit:")
        || raw.starts_with("branch:")
        || raw.starts_with("http:")
        || raw.starts_with("https:")
        || raw.contains("://")
    {
        return Ok(raw.to_string());
    }
    Ok(normalize_canonical_id(raw).unwrap_or_else(|_| raw.to_string()))
}

/// Render a project root as the canonical `repo_id` spelling: absolute path
/// with forward slashes, no trailing slash (except for a filesystem root).
pub fn canonical_root_id(root: &Path) -> String {
    let resolved: PathBuf = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let resolved = crate::fs::strip_verbatim_prefix(resolved);
    let mut text = resolved.to_string_lossy().replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') && !text.ends_with(":/") {
        text.pop();
    }
    if text.is_empty() {
        text = "/".to_string();
    }
    text
}

/// Resolve an existing path as far as possible, re-appending a missing tail.
/// Canonicalization returns verbatim Windows paths and expands 8.3 short
/// names; normalizing both sides to this form keeps root and file prefixes
/// comparable even when the caller passed a short or missing path.
fn canonical_existing(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return crate::fs::strip_verbatim_prefix(resolved);
    }
    let Some(parent) = path.parent() else {
        return crate::fs::strip_verbatim_prefix(path.to_path_buf());
    };
    if parent == path {
        return crate::fs::strip_verbatim_prefix(path.to_path_buf());
    }
    let mut base = canonical_existing(parent);
    if let Some(name) = path.file_name() {
        base.push(name);
    }
    base
}

/// Convert an absolute or root-relative file path into a canonical
/// repo-relative path for provenance `file_path` and target anchors.
///
/// Returns `Err` when the path cannot be expressed as a repo-relative path
/// without escaping `root`.
pub fn project_relative(root: &Path, path: &Path) -> Result<String, CanonicalError> {
    let raw = path.to_string_lossy().to_string();
    // Fast path: already relative.
    if !path.is_absolute() {
        return normalize_file_path(&raw);
    }
    let canon_root = canonical_existing(root);
    let canon_path = canonical_existing(path);
    if let Ok(rel) = canon_path.strip_prefix(&canon_root) {
        if let Some(rel_text) = rel.to_str() {
            if !rel_text.is_empty() {
                return normalize_file_path(rel_text);
            }
        }
    }
    // Lexical fallback for paths whose spelling differs from the canonical
    // root (e.g. a Windows drive-letter case difference).
    let root_text = canon_root.to_string_lossy().replace('\\', "/");
    let path_text = canon_path.to_string_lossy().replace('\\', "/");
    let root_prefix = if root_text.ends_with('/') {
        root_text.clone()
    } else {
        format!("{root_text}/")
    };
    if let Some(rel) = path_text.strip_prefix(&root_prefix) {
        return normalize_file_path(rel);
    }
    Err(invalid(
        format!(
            "path '{}' is outside project root '{}'",
            path.display(),
            root.display()
        ),
        &raw,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_and_posix_paths_converge() {
        assert_eq!(normalize_file_path("src\\lib.rs").unwrap(), "src/lib.rs");
        assert_eq!(normalize_file_path("src/lib.rs").unwrap(), "src/lib.rs");
        assert_eq!(normalize_file_path("./src//lib.rs").unwrap(), "src/lib.rs");
        assert_eq!(normalize_file_path("././src\\a.py").unwrap(), "src/a.py");
        assert_eq!(normalize_file_path("a//b///c").unwrap(), "a/b/c");
        assert_eq!(normalize_file_path("Café/Ω.py").unwrap(), "Café/Ω.py");
        assert_eq!(normalize_file_path("a/b/").unwrap(), "a/b/");
    }

    #[test]
    fn bad_paths_are_refused() {
        for raw in [
            "",
            "   ",
            "/abs/path",
            "\\\\server\\share",
            "C:\\repo\\a.py",
            "c:/repo/a.py",
            "./C:/repo/a.py",
            "../escape.py",
            "a/../../b",
            "a/../b",
            "a\nb",
            "a\rb",
            "a\0b",
            ".",
            "./",
        ] {
            assert!(
                normalize_file_path(raw).is_err(),
                "{raw:?} should be refused"
            );
        }
    }

    #[test]
    fn canonical_ids_are_idempotent() {
        let cases = [
            ("src\\lib.rs::Foo::bar", "src/lib.rs::Foo::bar"),
            ("./src/lib.rs", "src/lib.rs"),
            ("src//lib.rs::Foo", "src/lib.rs::Foo"),
            ("pkg/Ω.py::Café.método", "pkg/Ω.py::Café.método"),
            ("a.py::C", "a.py::C"),
        ];
        for (raw, want) in cases {
            let once = normalize_canonical_id(raw).unwrap();
            assert_eq!(once, want);
            let twice = normalize_canonical_id(&once).unwrap();
            assert_eq!(twice, once, "not idempotent: {raw:?}");
        }
        for raw in [
            "",
            "::Foo",
            "a.py::",
            "C:\\x.py::f",
            "/x.py",
            "a/../b",
            "a\nb",
        ] {
            assert!(
                normalize_canonical_id(raw).is_err(),
                "{raw:?} should be refused"
            );
        }
    }

    #[test]
    fn annotation_about_keeps_legacy_shapes() {
        assert_eq!(
            normalize_about_lenient("src\\lib.rs::Foo").unwrap(),
            "src/lib.rs::Foo"
        );
        assert_eq!(
            normalize_about_lenient("commit:abc123").unwrap(),
            "commit:abc123"
        );
        assert_eq!(
            normalize_about_lenient("branch:main:content:a.py").unwrap(),
            "branch:main:content:a.py"
        );
        assert_eq!(
            normalize_about_lenient("https://example.test/x").unwrap(),
            "https://example.test/x"
        );
        assert!(normalize_about_lenient("").is_err());
        assert!(normalize_about_lenient("a\nb").is_err());
        assert!(normalize_about_lenient("annotation:a:1").is_err());
        assert!(normalize_about_lenient("comment:a:1").is_err());
    }

    #[test]
    fn project_relative_strips_root() {
        let dir = std::env::temp_dir().join(format!("coderadar-okf-rel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join("lib.rs"), "fn x() {}\n").unwrap();
        let rel = project_relative(&dir, &dir.join("src").join("lib.rs")).unwrap();
        assert_eq!(rel, "src/lib.rs");
        let missing = project_relative(&dir, &dir.join("src").join("new.py")).unwrap();
        assert_eq!(missing, "src/new.py");
        assert!(project_relative(&dir, Path::new("/definitely/elsewhere.py")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_id_is_forward_slashed() {
        let root = Path::new("D:\\User\\Documents\\Rust\\coderadar");
        let id = canonical_root_id(root);
        assert!(!id.contains('\\'), "{id}");
        assert!(!id.ends_with('/'), "{id}");
    }
}
