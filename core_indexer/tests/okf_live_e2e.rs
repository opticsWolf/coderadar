//! Live end-to-end check against a real OKFgraph 0.19.0 `okf serve` owner.
//!
//! Opt-in: set `CODERADAR_LIVE_OKF_TESTS=1` and optionally
//! `CODERADAR_OKF_BIN=/path/to/okf`. The test starts its own server on an
//! ephemeral port with a fresh temporary database, exercises annotations,
//! provenance (`record_edit`, `record_commit`, `verify_chain`, `agent_blame`)
//! and code-entity vectors (`upsert`, `search`, `pins`) through the
//! client-blocking HTTP bridge, then shuts the server down and removes the
//! temporary directory. It never touches the repository or OKFgraph sources.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use core_indexer::okf::client::{EmbeddingUpsertItem, OkfBridge};
use core_indexer::okf::provenance::{EventBuilder, ProvenanceWriter};
use core_indexer::okf::transport::{HttpTransport, OkfTransport};
use serde_json::Value;

fn live_enabled() -> bool {
    std::env::var("CODERADAR_LIVE_OKF_TESTS").ok().as_deref() == Some("1")
}

fn okf_binary() -> Option<PathBuf> {
    if let Ok(configured) = std::env::var("CODERADAR_OKF_BIN") {
        let path = PathBuf::from(configured);
        if path.is_file() {
            return Some(path);
        }
    }
    for candidate in [
        r"D:\User\Documents\Rust\OKFGraph\target\debug\okf.exe",
        r"D:\User\Documents\Rust\OKFGraph\target\release\okf.exe",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

struct Server {
    child: Child,
    db: PathBuf,
    url: String,
    root: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn start_server(okf: &Path, root: PathBuf) -> Server {
    std::fs::create_dir_all(&root).expect("create temp server root");
    let db = root.join("okfgraph.db");
    let child = Command::new(okf)
        .arg("--db-path")
        .arg(&db)
        .args(["serve", "--port", "0", "--no-auth", "--quiet"])
        .current_dir(&root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn okf serve");
    let mut server = Server {
        child,
        db: db.clone(),
        url: String::new(),
        root,
    };
    let discovery = PathBuf::from(format!("{}.serve.json", db.display()));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Some(code)) = server.child.try_wait() {
            panic!("okf serve exited early with {code}");
        }
        if discovery.is_file() {
            if let Ok(text) = std::fs::read_to_string(&discovery) {
                if let Ok(record) = serde_json::from_str::<Value>(&text) {
                    if let Some(url) = record.get("url").and_then(Value::as_str) {
                        server.url = url.to_string();
                        break;
                    }
                }
            }
        }
        if Instant::now() > deadline {
            panic!("okf serve did not write a discovery record in time");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    server
}

fn connect(server: &Server) -> OkfBridge {
    let transport: Arc<dyn OkfTransport> = Arc::new(
        HttpTransport::at_url(&server.url, None, Duration::from_secs(20))
            .expect("connect HTTP transport"),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if transport.health().is_ok() {
            break;
        }
        if Instant::now() > deadline {
            panic!("okf serve at {} never became healthy", server.url);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    OkfBridge::with_transport("coderadar-live-e2e", transport).with_db_path(&server.db)
}

#[test]
fn live_okfgraph_e2e_annotations_provenance_and_vectors() {
    if !live_enabled() {
        eprintln!("SKIP live OKFgraph E2E: set CODERADAR_LIVE_OKF_TESTS=1 and CODERADAR_OKF_BIN");
        return;
    }
    let Some(okf) = okf_binary() else {
        eprintln!("SKIP live OKFgraph E2E: okf executable not found (set CODERADAR_OKF_BIN)");
        return;
    };
    let unique = format!(
        "coderadar-okf-live-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let root = std::env::temp_dir().join(unique);
    let server = start_server(&okf, root.clone());
    let bridge = connect(&server);

    // ── Annotations/comments/open items/export/import/enrich ───────────────
    let created = bridge
        .annotations_create("annotation", "a.py::alpha", "- [ ] live check\n")
        .expect("create annotation");
    assert_eq!(created.id, "annotation:a.py::alpha:1");
    assert_eq!(created.n, 1);
    assert_eq!(created.open, 1);
    let revised = bridge
        .annotations_revise(&created.id, "- [x] live check\n")
        .expect("revise annotation");
    assert!(revised.revised);
    assert_eq!(revised.open, 0);
    let versions = bridge
        .annotations_versions(&created.id)
        .expect("annotation versions");
    assert_eq!(versions.len(), 2, "{versions:?}");
    let on = bridge
        .annotations_on("a.py::alpha", false)
        .expect("annotations on");
    assert_eq!(on.len(), 1);
    assert!(on[0].current);
    let comment = bridge
        .annotations_create("comment", "a.py::alpha", "why this exists\n")
        .expect("create comment");
    assert_eq!(comment.id, "comment:a.py::alpha:1");
    assert_eq!(
        bridge
            .annotations_comments_on("a.py::alpha")
            .expect("comments on")
            .len(),
        1
    );
    let second = bridge
        .annotations_create("annotation", "a.py::beta", "- [ ] still open\n")
        .expect("create open annotation");
    assert_eq!(second.open, 1);
    let items = bridge
        .annotations_open_items(Some("a.py"))
        .expect("open items");
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].about, "a.py::beta");
    assert_eq!(items[0].text, "still open");
    let enrich = bridge
        .annotations_enrich(&["a.py::alpha".to_string()])
        .expect("enrich");
    let enriched = enrich.by_id.get("a.py::alpha").expect("enrich row");
    assert_eq!(enriched.annotations.len(), 1);
    assert_eq!(enriched.comments.len(), 1);
    let export = bridge.annotations_export().expect("export annotations");
    assert_eq!(export.format, "coderadar.annotations.v1");
    assert_eq!(export.rows.len(), 3);
    let export_value = serde_json::to_value(&export).expect("serialize export");
    let skipped = bridge
        .annotations_import(&export_value, "skip")
        .expect("re-import annotations");
    assert_eq!(skipped.imported, 0);
    assert_eq!(skipped.skipped.len(), 3);

    // ── Provenance: record_edit, verify_chain, agent_blame, record_commit ──
    let pre_hash = "11".repeat(32);
    let post_hash = "22".repeat(32);
    let mut writer = ProvenanceWriter::new(bridge.clone(), &root).with_session_id("live-session");
    writer.push_builder(
        EventBuilder::new(
            &root,
            None,
            "replace_body",
            "Applied",
            "a.py",
            &pre_hash,
            Some(&post_hash),
        )
        .rationale("live e2e edit one")
        .diff_patch("--- a/a.py\n+++ b/a.py\n")
        .target("a.py::alpha", "entity"),
    );
    writer.push_builder(
        EventBuilder::new(
            &root,
            None,
            "update_file",
            "Applied",
            "a.py",
            &post_hash,
            Some(&"33".repeat(32)),
        )
        .rationale("live e2e edit two")
        .diff_patch("--- a/a.py\n+++ b/a.py\n")
        .target("a.py::alpha", "entity"),
    );
    let recorded = writer.flush().expect("record edit batch");
    assert_eq!(recorded.event_ids.len(), 2);
    assert_eq!(recorded.entry_hashes.len(), 2);
    assert_eq!(recorded.head_seq, 2);
    let verified = bridge
        .provenance_verify_chain()
        .expect("verify provenance chain");
    assert!(verified.ok, "{verified:?}");
    assert_eq!(verified.length, 2);
    let blame = bridge
        .provenance_agent_blame("a.py::alpha")
        .expect("agent blame");
    assert_eq!(blame.repo, "coderadar-live-e2e");
    assert_eq!(blame.canonical_id, "a.py::alpha");
    assert_eq!(blame.events.len(), 2);
    assert_eq!(
        blame.latest.as_ref().map(|event| event.event_id.as_str()),
        recorded.event_ids.last().map(String::as_str)
    );
    assert_eq!(
        blame.chain.get("ok").and_then(Value::as_bool),
        Some(true),
        "{}",
        blame.chain
    );
    let sha = "abcdef0123456789abcdef0123456789abcdef01";
    let commit = bridge
        .provenance_record_commit(
            sha,
            Some(1_700_000_000),
            Some("live e2e commit"),
            Some(&["a.py".to_string()]),
        )
        .expect("record commit");
    assert_eq!(commit.commit_key, format!("coderadar-live-e2e@{sha}"));
    // The second event superseded the first on the same target, so only the
    // live tip event is closed by the commit anchor.
    assert_eq!(
        commit.closed_event_ids,
        vec![recorded.event_ids[1].clone()],
        "only the live tip closes at commit"
    );
    let verified_after = bridge
        .provenance_verify_chain()
        .expect("verify chain after commit");
    assert!(verified_after.ok, "{verified_after:?}");
    assert_eq!(verified_after.length, 2);

    // ── Code-entity vectors: upsert, pins, search ─────────────────────────
    let model = "google/embeddinggemma-2";
    let digest = "ab".repeat(32);
    let embedding_key = format!("{model}#pp2#{digest}");
    let mut vector = vec![0.0f32; 512];
    vector[0] = 1.0;
    let item = EmbeddingUpsertItem {
        canonical_id: "a.py::alpha".to_string(),
        kind: Some("function".to_string()),
        embedding_key: embedding_key.clone(),
        vector: vector.clone(),
    };
    let first = bridge
        .code_entities_upsert_embeddings(model, 2, Some("int8"), std::slice::from_ref(&item))
        .expect("upsert vectors");
    assert_eq!(first.upserted, 1);
    assert_eq!(first.skipped, 0);
    let second = bridge
        .code_entities_upsert_embeddings(model, 2, Some("int8"), std::slice::from_ref(&item))
        .expect("dedup vectors");
    assert_eq!(second.upserted, 0);
    assert_eq!(second.skipped, 1);
    let pins = bridge
        .code_entities_embedding_pins()
        .expect("embedding pins");
    assert_eq!(pins.model.as_deref(), Some(model));
    assert_eq!(pins.preprocess_version, Some(2));
    assert_eq!(pins.dimension, Some(512));
    assert_eq!(pins.precision.as_deref(), Some("int8"));
    let hits = bridge
        .code_entities_search(&vector, 5, Some(model), Some(2), Some(512), Some("int8"))
        .expect("search vectors");
    assert_eq!(hits.hits.len(), 1, "{hits:?}");
    assert_eq!(hits.hits[0].canonical_id, "a.py::alpha");
    assert!(hits.hits[0].score > 0.9, "{:?}", hits.hits[0]);
}
