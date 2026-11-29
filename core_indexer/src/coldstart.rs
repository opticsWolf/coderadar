//! Cold-start staleness helpers.
//!
//! `store_db_path`, `store_is_fresh` and `stale_source_files` are the
//! primitives `build_graph` and the CLI's load-vs-analyze decision share.
//! They mirror `py_agent/src/coderadar/coldstart.py`, including the two
//! deliberate properties of that module: the database path honours
//! `[database] path` relative to the project root, and the walk reuses the
//! engine's indexable-file projection (`api::project_files`) so the
//! staleness check cannot drift from what `analyze` actually parses.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The default store location, matching `graph::DatabaseConfig::default`.
pub const DEFAULT_DB_PATH: &str = ".coderadar/store/coderadar.db";

/// Grace period that absorbs the seconds between the last file an analyze
/// walked and the ledger commit that recorded it.
pub const DEFAULT_GRACE_SECONDS: f64 = 2.0;

/// Where the Macrame store file lives for `root`.
///
/// A `[database] path` that is absolute is used as-is, a relative one is
/// root-relative, and a missing or broken config falls back to
/// [`DEFAULT_DB_PATH`]. The config is read without activating it: asking
/// where the store lives must not become a project switch.
pub fn store_db_path(root: &Path) -> PathBuf {
    let configured = configured_database_path(root)
        .unwrap_or_else(|| DEFAULT_DB_PATH.to_string())
        .trim()
        .to_string();
    let candidate = PathBuf::from(&configured);
    if candidate.is_absolute() {
        candidate
    } else {
        root.join(candidate)
    }
}

fn configured_database_path(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(".coderadar.toml")).ok()?;
    let document: toml::Value = toml::from_str(&text).ok()?;
    document
        .get("database")?
        .get("path")?
        .as_str()
        .map(str::to_string)
}

/// Whether the store exists and no indexable file is newer than it.
///
/// Fresh means: the store file exists and no indexable source file under
/// `root` has an mtime more than `grace_s` newer than the store's. The
/// check hashes nothing, so it is safe to run on every start.
pub fn store_is_fresh(root: &Path, db_path: &Path, grace_s: f64) -> bool {
    db_mtime(db_path).is_some_and(|db| stale_after(root, db, grace_s).is_empty())
}

/// The indexable files [`store_is_fresh`] would flag — as a list.
///
/// A missing store returns an empty list, matching the reference: there is
/// nothing to be stale relative to.
pub fn stale_source_files(root: &Path, db_path: &Path, grace_s: f64) -> Vec<PathBuf> {
    let Some(db) = db_mtime(db_path) else {
        return Vec::new();
    };
    stale_after(root, db, grace_s)
}

fn db_mtime(db_path: &Path) -> Option<f64> {
    seconds(std::fs::metadata(db_path).ok()?.modified().ok()?)
}

fn seconds(time: SystemTime) -> Option<f64> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_secs_f64())
}

/// The walk shared by both predicates: indexable files newer than `db_mtime`
/// by more than `grace_s`, with excludes applied by `project_files`.
fn stale_after(root: &Path, db_mtime: f64, grace_s: f64) -> Vec<PathBuf> {
    crate::api::project_files(&root.to_string_lossy(), &[])
        .into_iter()
        .map(|relative| root.join(relative))
        .filter(|path| {
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(seconds)
                .is_some_and(|mtime| mtime > db_mtime + grace_s)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, text).expect("write file");
    }

    #[test]
    fn store_db_path_honours_relative_and_absolute_config() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        assert_eq!(store_db_path(root), root.join(DEFAULT_DB_PATH));

        write(
            &root.join(".coderadar.toml"),
            "[database]\npath = \"store/x.db\"\n",
        );
        assert_eq!(store_db_path(root), root.join("store/x.db"));

        let absolute = std::env::temp_dir().join("coderadar-coldstart-absolute.db");
        write(
            &root.join(".coderadar.toml"),
            &format!(
                "[database]\npath = {:?}\n",
                absolute.to_string_lossy().as_ref()
            ),
        );
        assert_eq!(store_db_path(root), absolute);
    }

    #[test]
    fn broken_config_falls_back_to_the_default_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        write(&root.join(".coderadar.toml"), "[database\npath = ");
        assert_eq!(store_db_path(root), root.join(DEFAULT_DB_PATH));
    }

    #[test]
    fn freshness_follows_mtimes_and_grace() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let source = root.join("app.py");
        write(&source, "x = 1\n");
        let db = root.join(DEFAULT_DB_PATH);
        write(&db, "");

        assert!(store_is_fresh(root, &db, DEFAULT_GRACE_SECONDS));
        assert!(stale_source_files(root, &db, 0.0).is_empty());

        std::thread::sleep(std::time::Duration::from_millis(25));
        write(&source, "x = 2\n");

        assert!(!store_is_fresh(root, &db, 0.0));
        assert_eq!(stale_source_files(root, &db, 0.0), vec![source.clone()]);
        assert!(store_is_fresh(root, &db, 60.0));
    }

    #[test]
    fn missing_store_is_never_fresh_and_lists_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        write(&root.join("app.py"), "x = 1\n");
        let missing = root.join("store/missing.db");

        assert!(!store_is_fresh(root, &missing, DEFAULT_GRACE_SECONDS));
        assert!(stale_source_files(root, &missing, DEFAULT_GRACE_SECONDS).is_empty());
    }

    #[test]
    fn excluded_and_non_indexable_files_never_count_as_stale() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let db = root.join(DEFAULT_DB_PATH);
        write(&db, "");
        std::thread::sleep(std::time::Duration::from_millis(25));
        write(&root.join("target/generated.py"), "x = 1\n");
        write(&root.join("notes.txt"), "not code\n");

        assert!(stale_source_files(root, &db, 0.0).is_empty());
        assert!(store_is_fresh(root, &db, 0.0));
    }
}
