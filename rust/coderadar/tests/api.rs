use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use coderadar::api::{
    Project, ProjectConfig, QueryParams, SearchParams, StatusParams, UpdateFileParams,
};

fn write(path: &std::path::Path, text: &str) {
    std::fs::write(path, text).expect("write fixture");
}

#[test]
fn project_api_reads_concurrently_and_mutations_serialize() {
    let root = std::env::temp_dir().join(format!(
        "coderadar-api-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    write(
        &root.join("mod.py"),
        "def alpha():\n    return 1\n\n\ndef beta():\n    return alpha()\n",
    );

    let project = Arc::new(Project::open(&root, ProjectConfig::default()).expect("open"));
    let status = project.status(StatusParams {}).expect("status");
    assert_eq!(status["loaded"], true, "{status:?}");
    let search = project
        .search(SearchParams {
            query: "alpha".to_string(),
            ..Default::default()
        })
        .expect("search");
    assert!(!search.is_empty());
    let rows = project
        .query(QueryParams {
            query: "functions select name".to_string(),
        })
        .expect("query");
    assert!(rows.iter().any(|row| row["name"] == "alpha"));

    // Serde round-trip on params and rows (the RPC wire contract).
    let params_json = serde_json::to_value(SearchParams {
        query: "alpha".to_string(),
        kind: Some("function".to_string()),
        top_k: 3,
    })
    .expect("serialize params");
    let back: SearchParams = serde_json::from_value(params_json).expect("deserialize params");
    assert_eq!(back.query, "alpha");
    assert_eq!(back.top_k, 3);
    let row_json = serde_json::to_value(&search[0]).expect("serialize row");
    let row_back: coderadar::api::Row =
        serde_json::from_value(row_json.clone()).expect("deserialize row");
    assert_eq!(row_back.value(), &row_json);

    // Concurrent reads against the same Project must not block each other.
    let done = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    for _ in 0..6 {
        let project = Arc::clone(&project);
        let done = Arc::clone(&done);
        readers.push(std::thread::spawn(move || {
            let mut reads = 0usize;
            while !done.load(Ordering::Relaxed) {
                let rows = project
                    .query(QueryParams {
                        query: "functions select name".to_string(),
                    })
                    .expect("concurrent query");
                assert!(rows.iter().any(|row| row["name"] == "alpha"));
                let found = project
                    .search(SearchParams {
                        query: "beta".to_string(),
                        ..Default::default()
                    })
                    .expect("concurrent search");
                assert!(!found.is_empty());
                reads += 1;
                if reads >= 8 {
                    break;
                }
            }
            reads
        }));
    }

    // Two mutations overlap in time; per-project serialization keeps both
    // applicable and leaves a readable graph.
    let mut writers = Vec::new();
    for marker in ["gamma", "delta"] {
        let project = Arc::clone(&project);
        writers.push(std::thread::spawn(move || {
            let text = format!(
                "def alpha():\n    return 1\n\n\ndef beta():\n    return alpha()\n\n\ndef {marker}():\n    return 2\n"
            );
            for _ in 0..3 {
                let report = project
                    .update_file(UpdateFileParams {
                        file_path: "mod.py".to_string(),
                        content: Some(text.clone()),
                        session_id: Some(format!("session-{marker}")),
                    })
                    .expect("update_file");
                assert_eq!(report["fully_applied"], true, "{report:?}");
            }
        }));
    }
    for writer in writers {
        writer.join().expect("writer thread");
    }
    done.store(true, Ordering::Relaxed);
    for reader in readers {
        let reads = reader.join().expect("reader thread");
        assert!(reads > 0);
    }

    let final_rows = project
        .query(QueryParams {
            query: "functions select name".to_string(),
        })
        .expect("final query");
    assert!(
        final_rows
            .iter()
            .any(|row| row["name"] == "gamma" || row["name"] == "delta"),
        "{final_rows:?}"
    );

    let _ = std::fs::remove_dir_all(root);
}
