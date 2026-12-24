//! Offline, forge-agnostic workflow outputs (PR briefs, issue drafts, policy
//! gates). This module composes existing graph and Git primitives into a
//! deterministic, typed contract shared by the Rust API, CLI, MCP and Python.
//!
//! [`github`] is the one exception to "offline": it can file those outputs on
//! GitHub through the user's `gh` CLI, when the project opts in.

pub mod github;
pub mod issue_draft;
pub mod pr_brief;
pub mod pr_check;

pub use github::*;
pub use issue_draft::*;
pub use pr_brief::*;
pub use pr_check::*;

/// Version of the workflow JSON contracts.
pub const WORKFLOW_SCHEMA_VERSION: u32 = 1;

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;

    use crate::fs::git_test_support as ts;

    pub(crate) struct Fixture {
        pub dir: tempfile::TempDir,
        pub base: String,
        pub head: String,
    }

    fn commit_as(dir: &Path, author: &str, email: &str, date: &str, message: &str) -> String {
        ts::stage_all(dir);
        ts::git_with(
            dir,
            &["commit", "-q", "-m", message],
            &[
                ("GIT_AUTHOR_NAME", author),
                ("GIT_AUTHOR_EMAIL", email),
                ("GIT_COMMITTER_NAME", author),
                ("GIT_COMMITTER_EMAIL", email),
            ],
            date,
            None,
        );
        ts::rev_parse(dir, "HEAD")
    }

    pub(crate) fn golden_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("golden")
    }

    pub(crate) fn normalize_platform(text: &str) -> String {
        let mut out = text.to_string();
        for os in [
            "windows",
            "linux",
            "macos",
            "freebsd",
            "openbsd",
            "netbsd",
            "dragonfly",
            "android",
            "ios",
        ] {
            out = out.replace(&format!("\"os\": \"{os}\""), "\"os\": \"<os>\"");
            out = out.replace(&format!("Platform:** {os} "), "Platform:** <os> ");
        }
        for arch in [
            "x86_64",
            "aarch64",
            "arm",
            "x86",
            "riscv64",
            "powerpc64",
            "s390x",
            "sparc64",
        ] {
            out = out.replace(&format!("\"arch\": \"{arch}\""), "\"arch\": \"<arch>\"");
            out = out.replace(&format!(" ({arch})"), " (<arch>)");
        }
        out
    }

    pub(crate) fn assert_golden(name: &str, actual: &str) {
        let path = golden_dir().join(name);
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, actual).unwrap();
            return;
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
            panic!(
                "missing golden {}; run with UPDATE_GOLDEN=1",
                path.display()
            )
        });
        assert_eq!(
            normalize_platform(actual),
            normalize_platform(&expected),
            "golden drift in {}",
            path.display()
        );
    }

    #[test]
    fn platform_normalizer_treats_linux_and_windows_goldens_as_equal() {
        let windows = "{\n  \"os\": \"windows\",\n  \"arch\": \"x86_64\"\n}\n- **Platform:** windows (x86_64)\n";
        let linux = "{\n  \"os\": \"linux\",\n  \"arch\": \"aarch64\"\n}\n- **Platform:** linux (aarch64)\n";
        assert_eq!(normalize_platform(windows), normalize_platform(linux));
    }

    pub(crate) fn fixture_repo() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        ts::init(root);
        ts::write_files(
            root,
            &[
                (
                    "core.py",
                    "def public_api(value):\n    return value + 1\n\n\
                     def legacy_fn():\n    return \"legacy\"\n\n\
                     def gone_fn():\n    return 0\n\n\
                     def _private_helper():\n    return 42\n",
                ),
                (
                    "app.py",
                    "from core import public_api\nfrom core import gone_fn\n\n\
                     def handler():\n    return public_api(2)\n\n\
                     def uses_gone():\n    return gone_fn()\n",
                ),
                (
                    "other.py",
                    "from core import public_api\n\n\
                     def other_entry():\n    return public_api(5)\n",
                ),
            ],
        );
        let base = commit_as(
            root,
            "Alice",
            "alice@example.com",
            "2026-01-01T10:00:00+00:00",
            "base",
        );
        ts::write_files(
            root,
            &[
                (
                    "core.py",
                    "def public_api(value, scale=1):\n    return value * scale + 1\n\n\
                     def modern_fn():\n    return \"legacy\"\n\n\
                     def new_public(item):\n    return item\n\n\
                     def _private_helper():\n    return 42\n",
                ),
                (
                    "app.py",
                    "from core import public_api\nfrom core import gone_fn\n\
                     from other import other_entry\n\n\
                     def handler():\n    return public_api(2)\n\n\
                     def uses_gone():\n    return gone_fn()\n\n\
                     def bridge():\n    return other_entry()\n",
                ),
                (
                    "other.py",
                    "from core import public_api\nfrom app import handler\n\n\
                     def other_entry():\n    return public_api(5)\n\n\
                     def call_handler():\n    return handler()\n",
                ),
            ],
        );
        commit_as(
            root,
            "Bob",
            "bob@example.com",
            "2026-02-01T10:00:00+00:00",
            "feature",
        );
        ts::write_files(
            root,
            &[(
                "core.py",
                "def public_api(value, scale=1):\n    return value * scale + 2\n\n\
                 def modern_fn():\n    return \"legacy\"\n\n\
                 def new_public(item):\n    return item\n\n\
                 def _private_helper():\n    return 42\n",
            )],
        );
        let head = commit_as(
            root,
            "Carol",
            "carol@example.com",
            "2026-03-01T10:00:00+00:00",
            "polish",
        );
        Fixture { dir, base, head }
    }
}
