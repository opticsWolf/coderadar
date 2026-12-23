use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use coderadar::api::{
    CallersParams, ExploreParams, LspDefinitionParams, LspStatusParams, Project, ProjectConfig,
    QueryParams, ReindexParams, SearchParams, SetProjectParams, StatusParams, UpdateFileParams,
};
use serde_json::{Value, json};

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

// ── Multi-project engine acceptance (0.19) ─────────────────────────────────

fn fresh_root(label: &str) -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "coderadar-engine-{label}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos(),
        n
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    root
}

fn canonical_plain(path: &std::path::Path) -> std::path::PathBuf {
    let text = std::fs::canonicalize(path)
        .expect("canonical")
        .to_string_lossy()
        .into_owned();
    std::path::PathBuf::from(text.trim_start_matches(r"\\?\").to_string())
}

fn query_names(project: &Project) -> Vec<String> {
    project
        .query(QueryParams {
            query: "functions select name".to_string(),
        })
        .expect("query functions")
        .into_iter()
        .filter_map(|row| row["name"].as_str().map(str::to_string))
        .collect()
}

fn wait_for<T: Send + 'static>(rx: std::sync::mpsc::Receiver<T>, label: &str) -> T {
    rx.recv_timeout(std::time::Duration::from_secs(8))
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
}

#[test]
fn two_warm_roots_alternate_without_reload() {
    let a = fresh_root("alt-a");
    let b = fresh_root("alt-b");
    write(&a.join("mod.py"), "def alpha():\n    return 1\n");
    write(&b.join("mod.py"), "def beta():\n    return 2\n");
    let pa = Project::open(&a, ProjectConfig::default()).expect("open a");
    let pb = Project::open(&b, ProjectConfig::default()).expect("open b");
    let ida = coderadar::test_hooks::engine_identity(&pa).expect("engine a");
    let idb = coderadar::test_hooks::engine_identity(&pb).expect("engine b");
    assert_ne!(ida, idb);
    let ga = coderadar::test_hooks::generation_identity(&pa).expect("generation a");
    let gb = coderadar::test_hooks::generation_identity(&pb).expect("generation b");

    for round in 0..4 {
        let a_names = query_names(&pa);
        assert!(
            a_names.contains(&"alpha".to_string()),
            "round {round}: {a_names:?}"
        );
        assert!(
            !a_names.contains(&"beta".to_string()),
            "round {round}: {a_names:?}"
        );
        let b_names = query_names(&pb);
        assert!(
            b_names.contains(&"beta".to_string()),
            "round {round}: {b_names:?}"
        );
        assert!(
            !b_names.contains(&"alpha".to_string()),
            "round {round}: {b_names:?}"
        );
        let search = pb
            .search(SearchParams {
                query: "beta".to_string(),
                ..Default::default()
            })
            .expect("search b");
        assert!(!search.is_empty());
    }
    assert_eq!(
        coderadar::test_hooks::generation_identity(&pa),
        Some(ga),
        "alternating reads must not reload A"
    );
    assert_eq!(
        coderadar::test_hooks::generation_identity(&pb),
        Some(gb),
        "alternating reads must not reload B"
    );
    assert_eq!(coderadar::test_hooks::engine_identity(&pa), Some(ida));
    assert_eq!(coderadar::test_hooks::engine_identity(&pb), Some(idb));
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

#[test]
fn other_root_and_second_same_root_read_finish_while_read_is_parked() {
    let a = fresh_root("park-a");
    let b = fresh_root("park-b");
    write(&a.join("mod.py"), "def alpha():\n    return 1\n");
    write(&b.join("mod.py"), "def beta():\n    return 2\n");
    let pa = Arc::new(Project::open(&a, ProjectConfig::default()).expect("open a"));
    let pb = Arc::new(Project::open(&b, ProjectConfig::default()).expect("open b"));

    let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let first = Arc::new(AtomicBool::new(true));
    let (first_c, parked_c, release_c) = (
        Arc::clone(&first),
        parked_tx.clone(),
        Arc::clone(&release_rx),
    );
    coderadar::test_hooks::on_read(&a, move || {
        if first_c.swap(false, Ordering::SeqCst) {
            let _ = parked_c.send(());
            let _ = release_c.lock().unwrap().recv();
        }
    });

    let pa_parked = Arc::clone(&pa);
    let parked = std::thread::spawn(move || query_names(&pa_parked));
    wait_for(parked_rx, "A read parked");

    // B finishes while A's read is parked.
    let pb_read = Arc::clone(&pb);
    let (b_tx, b_rx) = std::sync::mpsc::channel();
    let b_thread = std::thread::spawn(move || {
        let _ = b_tx.send(query_names(&pb_read));
    });
    let b_names = wait_for(b_rx, "B read while A parked");
    assert!(b_names.contains(&"beta".to_string()), "{b_names:?}");
    b_thread.join().expect("B thread");

    // A second read on the same root finishes while the first is parked.
    let pa_read = Arc::clone(&pa);
    let (a2_tx, a2_rx) = std::sync::mpsc::channel();
    let a2_thread = std::thread::spawn(move || {
        let _ = a2_tx.send(query_names(&pa_read));
    });
    let a_names = wait_for(a2_rx, "second A read while first parked");
    assert!(a_names.contains(&"alpha".to_string()), "{a_names:?}");
    a2_thread.join().expect("A2 thread");

    release_tx.send(()).expect("release parked A read");
    let first_names = parked.join().expect("parked A thread");
    assert!(
        first_names.contains(&"alpha".to_string()),
        "{first_names:?}"
    );
    coderadar::test_hooks::clear_root(&a);
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

#[test]
fn same_root_read_finishes_during_parked_reindex_and_sees_old_generation() {
    let root = fresh_root("reindex");
    write(&root.join("mod.py"), "def alpha():\n    return 1\n");
    let project = Arc::new(Project::open(&root, ProjectConfig::default()).expect("open"));

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let release_c = Arc::clone(&release_rx);
    coderadar::test_hooks::on_reindex_before_publish(&root, move || {
        let _ = entered_tx.send(());
        let _ = release_c.lock().unwrap().recv();
    });

    // Change disk before the reindex builds private state. The published
    // generation stays old until the reindex publishes once.
    write(
        &root.join("mod.py"),
        "def alpha():\n    return 1\n\n\ndef gamma():\n    return 3\n",
    );
    let reindex_project = Arc::clone(&project);
    let reindex = std::thread::spawn(move || {
        reindex_project
            .reindex(ReindexParams {
                with_embeddings: false,
                full: true,
            })
            .expect("reindex")
    });
    wait_for(entered_rx, "reindex parked before publish");

    let (read_tx, read_rx) = std::sync::mpsc::channel();
    let read_project = Arc::clone(&project);
    let reader = std::thread::spawn(move || {
        let _ = read_tx.send(query_names(&read_project));
    });
    let during = wait_for(read_rx, "read during parked reindex");
    assert!(during.contains(&"alpha".to_string()), "{during:?}");
    assert!(
        !during.contains(&"gamma".to_string()),
        "read during reindex must see the old generation: {during:?}"
    );
    reader.join().expect("reader thread");

    // A second open of the same warm root/config must not queue behind the
    // root write permit held by the parked reindex.
    let open_root = root.clone();
    let (open_tx, open_rx) = std::sync::mpsc::channel();
    let opener = std::thread::spawn(move || {
        let opened = Project::open(&open_root, ProjectConfig::default())
            .expect("open warm root during parked reindex");
        let _ = open_tx.send((
            coderadar::test_hooks::engine_identity(&opened),
            query_names(&opened),
        ));
    });
    let (opened_identity, opened_names) = wait_for(open_rx, "second open during parked reindex");
    assert_eq!(
        opened_identity,
        coderadar::test_hooks::engine_identity(&project),
        "a warm same-root open must reuse the resident engine"
    );
    assert!(
        opened_names.contains(&"alpha".to_string()),
        "{opened_names:?}"
    );
    assert!(
        !opened_names.contains(&"gamma".to_string()),
        "a warm open during reindex must see the published old generation: {opened_names:?}"
    );
    opener.join().expect("opener thread");

    release_tx.send(()).expect("release reindex");
    reindex.join().expect("reindex thread");
    let after = query_names(&project);
    assert!(after.contains(&"gamma".to_string()), "{after:?}");
    coderadar::test_hooks::clear_root(&root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reindex_reports_real_counts_and_full_bypasses_cache() {
    let root = fresh_root("reindex-report");
    std::fs::create_dir_all(root.join(".coderadar")).expect("marker");
    write(
        &root.join("mod.py"),
        "def alpha():\n    return 1\n\n\ndef beta():\n    return alpha()\n",
    );
    let project = Project::open(&root, ProjectConfig::default()).expect("open");
    let cache_path = root.join(".coderadar/cache/graph.bin");
    assert!(cache_path.is_file(), "open writes the disposable cache");

    let incremental = project
        .reindex(ReindexParams {
            with_embeddings: false,
            full: false,
        })
        .expect("incremental reindex");
    assert!(
        incremental["files_indexed"].as_u64().unwrap_or(0) > 0,
        "incremental reindex must report real file counts: {incremental:?}"
    );
    assert!(
        incremental["entities_extracted"].as_u64().unwrap_or(0) > 0,
        "incremental reindex must report real entity counts: {incremental:?}"
    );
    assert_eq!(
        incremental["extraction_failures"],
        json!([]),
        "clean fixture must report an empty failure list: {incremental:?}"
    );
    assert_eq!(incremental["coldstart"]["path"], "load");
    assert_eq!(incremental["coldstart"]["reason"], "warm-cache");

    // Age the cache so a rewrite is observable; full=true must bypass the
    // cached per-file fragments and rewrite the cache with fresh parses.
    let old_stamp = std::time::SystemTime::now() - std::time::Duration::from_secs(90);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&cache_path)
        .expect("open cache for mtime")
        .set_modified(old_stamp)
        .expect("age cache");

    let full = project
        .reindex(ReindexParams {
            with_embeddings: false,
            full: true,
        })
        .expect("full reindex");
    assert!(
        full["files_indexed"].as_u64().unwrap_or(0) > 0,
        "full reindex must report real file counts: {full:?}"
    );
    assert!(
        full["entities_extracted"].as_u64().unwrap_or(0) > 0,
        "full reindex must report real entity counts: {full:?}"
    );
    assert_eq!(full["extraction_failures"], json!([]), "{full:?}");
    assert_eq!(full["coldstart"]["path"], "analyze");
    assert_eq!(full["coldstart"]["reason"], "full");
    assert_ne!(
        full["coldstart"]["reason"], incremental["coldstart"]["reason"],
        "full reindex must not report the incremental cache path"
    );
    let rewritten = std::fs::metadata(&cache_path)
        .and_then(|meta| meta.modified())
        .expect("cache mtime after full");
    assert!(
        rewritten > old_stamp + std::time::Duration::from_secs(30),
        "full reindex must rewrite the cache after bypassing it"
    );
    coderadar::test_hooks::clear_root(&root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn set_project_switch_is_atomic_and_preserves_old_in_flight_reads() {
    let a = fresh_root("switch-a");
    let b = fresh_root("switch-b");
    write(&a.join("mod.py"), "def alpha():\n    return 1\n");
    write(&b.join("mod.py"), "def beta():\n    return 2\n");
    let project = Arc::new(Project::open(&a, ProjectConfig::default()).expect("open a"));

    let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let first = Arc::new(AtomicBool::new(true));
    let (first_c, parked_c, release_c) = (Arc::clone(&first), parked_tx, Arc::clone(&release_rx));
    coderadar::test_hooks::on_read(&a, move || {
        if first_c.swap(false, Ordering::SeqCst) {
            let _ = parked_c.send(());
            let _ = release_c.lock().unwrap().recv();
        }
    });
    let old_read_project = Arc::clone(&project);
    let old_read = std::thread::spawn(move || query_names(&old_read_project));
    wait_for(parked_rx, "old A read parked");

    let report = project
        .set_project(SetProjectParams {
            project_path: b.to_string_lossy().into_owned(),
            confirm: true,
        })
        .expect("switch to B");
    let expected_b = b.canonicalize().unwrap().to_string_lossy().into_owned();
    let expected_b = expected_b.trim_start_matches(r"\\?\").to_string();
    assert_eq!(report["root"], json!(expected_b));
    assert_eq!(project.root(), canonical_plain(&b));
    let after = query_names(&project);
    assert!(after.contains(&"beta".to_string()), "{after:?}");
    assert!(!after.contains(&"alpha".to_string()), "{after:?}");

    // Failed switch keeps the new target untouched.
    let failed = project.set_project(SetProjectParams {
        project_path: "\0".to_string(),
        confirm: true,
    });
    assert!(failed.is_err());
    assert_eq!(project.root(), canonical_plain(&b));
    assert!(query_names(&project).contains(&"beta".to_string()));

    // The in-flight read retained its original target/generation.
    release_tx.send(()).expect("release old read");
    let old_names = old_read.join().expect("old read thread");
    assert!(old_names.contains(&"alpha".to_string()), "{old_names:?}");
    assert!(!old_names.contains(&"beta".to_string()), "{old_names:?}");
    coderadar::test_hooks::clear_root(&a);
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

#[cfg(windows)]
fn windows_alias(root: &std::path::Path) -> std::path::PathBuf {
    let canon = std::fs::canonicalize(root).expect("canonical alias root");
    let text = canon.to_string_lossy().to_string();
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
    std::path::PathBuf::from(format!(r"\\?\{}", stripped.to_uppercase()))
}

#[test]
fn same_root_reuse_conflicting_config_shares_write_permit_and_windows_alias() {
    let root = fresh_root("reuse");
    std::fs::create_dir_all(root.join(".coderadar")).expect("marker dir");
    write(&root.join("mod.py"), "def alpha():\n    return 1\n");
    write(&root.join("skip.py"), "def skipped():\n    return 2\n");
    let alt = root.join("alt.toml");
    write(&alt, "[project]\nexclude = [\"skip.py\"]\n");

    let p1 = Project::open(&root, ProjectConfig::default()).expect("open p1");
    let p2 = Project::open(&root, ProjectConfig::default()).expect("open p2");
    assert_eq!(
        coderadar::test_hooks::engine_identity(&p1),
        coderadar::test_hooks::engine_identity(&p2),
        "matching config reuses the resident engine"
    );
    let p3 = Project::open(
        &root,
        ProjectConfig {
            config_file: Some(alt.clone()),
            ensure_index: true,
        },
    )
    .expect("open p3 alt config");
    assert_ne!(
        coderadar::test_hooks::engine_identity(&p1),
        coderadar::test_hooks::engine_identity(&p3),
        "a different effective config gets its own engine"
    );
    assert!(query_names(&p1).contains(&"skipped".to_string()));
    assert!(!query_names(&p3).contains(&"skipped".to_string()));

    // Windows alias (verbatim + case) resolves to the same resident engine.
    #[cfg(windows)]
    {
        let alias = windows_alias(&root);
        let p_alias = Project::open(&alias, ProjectConfig::default()).expect("open alias");
        assert_eq!(
            coderadar::test_hooks::engine_identity(&p1),
            coderadar::test_hooks::engine_identity(&p_alias),
            "Windows alias must reuse the canonical-root engine"
        );
    }

    // Different engines for one root share the root write permit: a parked
    // reindex on p1 blocks a write on p3 until it finishes.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let release_c = Arc::clone(&release_rx);
    coderadar::test_hooks::on_reindex_before_publish(&root, move || {
        let _ = entered_tx.send(());
        let _ = release_c.lock().unwrap().recv();
    });
    let p1_reindex = Arc::new(p1);
    let p3_write = Arc::new(p3);
    let r_project = Arc::clone(&p1_reindex);
    let reindex = std::thread::spawn(move || {
        r_project
            .reindex(ReindexParams {
                with_embeddings: false,
                full: true,
            })
            .expect("p1 reindex")
    });
    wait_for(entered_rx, "p1 reindex parked");
    let (write_tx, write_rx) = std::sync::mpsc::channel();
    let w_project = Arc::clone(&p3_write);
    let writer = std::thread::spawn(move || {
        let result = w_project.update_file(UpdateFileParams {
            file_path: "mod.py".to_string(),
            content: Some("def alpha():\n    return 9\n".to_string()),
            session_id: None,
        });
        let _ = write_tx.send(result.is_ok());
    });
    assert!(
        write_rx
            .recv_timeout(std::time::Duration::from_millis(250))
            .is_err(),
        "same-root write must wait for the root permit held by reindex"
    );
    release_tx.send(()).expect("release reindex");
    reindex.join().expect("reindex thread");
    assert!(wait_for(write_rx, "p3 write after permit release"));
    writer.join().expect("writer thread");
    coderadar::test_hooks::clear_root(&root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn alternate_config_file_exclusions_and_cache_invalidation_with_two_roots() {
    let a = fresh_root("cfg-a");
    let b = fresh_root("cfg-b");
    std::fs::create_dir_all(a.join(".coderadar")).expect("marker a");
    std::fs::create_dir_all(b.join(".coderadar")).expect("marker b");
    write(&a.join("alpha.py"), "def alpha_fn():\n    return 1\n");
    write(&a.join("beta.py"), "def beta_fn():\n    return 2\n");
    write(&a.join("gamma.py"), "def gamma_fn():\n    return 3\n");
    write(&b.join("alpha.py"), "def alpha_b():\n    return 4\n");
    write(&b.join("beta.py"), "def beta_b():\n    return 5\n");
    write(
        &a.join("config.toml"),
        "[project]\nexclude = [\"beta.py\"]\n",
    );
    write(
        &b.join("config.toml"),
        "[project]\nexclude = [\"alpha.py\"]\n",
    );

    let pa = Project::open(
        &a,
        ProjectConfig {
            config_file: Some(std::path::PathBuf::from("config.toml")),
            ensure_index: true,
        },
    )
    .expect("open a alt relative config");
    let pb = Project::open(
        &b,
        ProjectConfig {
            config_file: Some(b.join("config.toml")),
            ensure_index: true,
        },
    )
    .expect("open b alt config");
    let a_names = query_names(&pa);
    assert!(a_names.contains(&"alpha_fn".to_string()), "{a_names:?}");
    assert!(a_names.contains(&"gamma_fn".to_string()), "{a_names:?}");
    assert!(!a_names.contains(&"beta_fn".to_string()), "{a_names:?}");
    let b_names = query_names(&pb);
    assert!(b_names.contains(&"beta_b".to_string()), "{b_names:?}");
    assert!(!b_names.contains(&"alpha_b".to_string()), "{b_names:?}");
    assert!(a.join(".coderadar/cache/graph.bin").is_file());
    assert!(b.join(".coderadar/cache/graph.bin").is_file());

    // Changing A's alternate config invalidates A's cache (new fingerprint,
    // new engine) without touching B's generation.
    let b_before = coderadar::test_hooks::generation_identity(&pb);
    write(
        &a.join("config.toml"),
        "[project]\nexclude = [\"beta.py\", \"alpha.py\"]\n",
    );
    let pa2 = Project::open(
        &a,
        ProjectConfig {
            config_file: Some(std::path::PathBuf::from("config.toml")),
            ensure_index: true,
        },
    )
    .expect("reopen a changed config");
    assert_ne!(
        coderadar::test_hooks::engine_identity(&pa),
        coderadar::test_hooks::engine_identity(&pa2)
    );
    let a2_names = query_names(&pa2);
    assert!(a2_names.contains(&"gamma_fn".to_string()), "{a2_names:?}");
    assert!(!a2_names.contains(&"alpha_fn".to_string()), "{a2_names:?}");
    assert!(!a2_names.contains(&"beta_fn".to_string()), "{a2_names:?}");
    assert_eq!(coderadar::test_hooks::generation_identity(&pb), b_before);
    assert!(query_names(&pb).contains(&"beta_b".to_string()));
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

#[test]
fn temporary_roots_keep_same_ids_sources_and_edges_local() {
    let a = fresh_root("local-a");
    let b = fresh_root("local-b");
    write(
        &a.join("a.py"),
        "def shared():\n    return 1\n\n\ndef only_a():\n    return shared()\n",
    );
    write(
        &b.join("a.py"),
        "def shared():\n    return 2\n\n\ndef only_b():\n    return shared()\n",
    );
    let pa = Project::open(&a, ProjectConfig::default()).expect("open a");
    let pb = Project::open(&b, ProjectConfig::default()).expect("open b");

    let explore_a = pa
        .explore(ExploreParams {
            query: String::new(),
            symbols: Some(vec!["shared".to_string()]),
            direction: "upstream".to_string(),
            max_files: 8,
        })
        .expect("explore a");
    let source_a = explore_a["files"][0]["entities"][0]["source"]
        .as_str()
        .expect("source a");
    assert!(source_a.contains("return 1"), "{source_a}");
    let explore_b = pb
        .explore(ExploreParams {
            query: String::new(),
            symbols: Some(vec!["shared".to_string()]),
            direction: "upstream".to_string(),
            max_files: 8,
        })
        .expect("explore b");
    let source_b = explore_b["files"][0]["entities"][0]["source"]
        .as_str()
        .expect("source b");
    assert!(source_b.contains("return 2"), "{source_b}");

    let callers_a = pa
        .callers(CallersParams {
            entity_id: "a.py::shared".to_string(),
        })
        .expect("callers a");
    let names_a: Vec<&str> = callers_a
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert!(names_a.contains(&"only_a"), "{names_a:?}");
    assert!(!names_a.contains(&"only_b"), "{names_a:?}");
    let callers_b = pb
        .callers(CallersParams {
            entity_id: "a.py::shared".to_string(),
        })
        .expect("callers b");
    let names_b: Vec<&str> = callers_b
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert!(names_b.contains(&"only_b"), "{names_b:?}");
    assert!(!names_b.contains(&"only_a"), "{names_b:?}");
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

// ── Typed Project LSP methods (Phase 1) ───────────────────────────────────

fn test_python() -> &'static str {
    static PYTHON: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    PYTHON.get_or_init(|| {
        let candidates: &[&str] = if cfg!(windows) {
            &["python", "python3"]
        } else {
            &["python3", "python"]
        };
        for candidate in candidates {
            let works = Command::new(candidate)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if works {
                return *candidate;
            }
        }
        panic!("python is required for the fake LSP server test");
    })
}

fn shell_quote(arg: &str) -> String {
    #[cfg(windows)]
    {
        format!("\"{arg}\"")
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn toml_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .expect("tasklist");
        let pid = pid.to_string();
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            line.split(',')
                .nth(1)
                .map(|cell| cell.trim().trim_matches('"') == pid)
                .unwrap_or(false)
        })
    }
    #[cfg(not(windows))]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

fn assert_process_gone(pid: u32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if !process_alive(pid) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("fake LSP server process {pid} is still alive");
}

fn started_pid(log: &std::path::Path) -> Option<u32> {
    let text = std::fs::read_to_string(log).ok()?;
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|entry| entry.get("event").and_then(Value::as_str) == Some("started"))
        .and_then(|entry| entry.get("pid").and_then(Value::as_u64))
        .map(|pid| pid as u32)
}

#[test]
fn project_lsp_methods_own_pool_and_shutdown_on_drop() {
    let root = fresh_root("project-lsp");
    write(&root.join("main.py"), "# café\nprint('hello')\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../core_indexer/tests/fixtures/fake_lsp.py");
    let log = root.join("fake lsp log.jsonl");
    let command = format!(
        "{} {} --mode location --log {}",
        test_python(),
        shell_quote(&script.to_string_lossy()),
        shell_quote(&log.to_string_lossy())
    );
    write(
        &root.join(".coderadar.toml"),
        &format!(
            "[resolution.lsp]\nenabled = true\nresult_ttl_s = 0\ntimeout_ms = 15000\nservers = {{ python = {} }}\n",
            toml_string(&command)
        ),
    );

    let project = Project::open(&root, ProjectConfig::default()).expect("open project");
    let status = project
        .lsp_status(LspStatusParams::default())
        .expect("lsp status");
    assert_eq!(status["enabled"], true, "{status:?}");
    let languages = status["languages"]
        .as_array()
        .expect("status languages array");
    assert!(
        languages
            .iter()
            .any(|row| row["language"] == "python" && row["command"] == command),
        "{status:?}"
    );

    let params = LspDefinitionParams {
        language: "py".to_string(),
        path: "main.py".to_string(),
        line: 0,
        column: 0,
    };
    let params_json = serde_json::to_value(&params).expect("serialize LSP params");
    let round_trip: LspDefinitionParams =
        serde_json::from_value(params_json).expect("deserialize LSP params");
    assert_eq!(round_trip.language, "py");
    let row = project.lsp_definition(params).expect("lsp definition");
    assert_eq!(row["range"]["start"]["line"], 10, "{row:?}");
    assert_eq!(row["range"]["start"]["character"], 4, "{row:?}");
    assert!(
        row["uri"]
            .as_str()
            .is_some_and(|uri| uri.ends_with("/main.py"))
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let pid = loop {
        if let Some(pid) = started_pid(&log) {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fake LSP server did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    drop(project);
    assert_process_gone(pid);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn project_lsp_discovers_sidecar_plugin_and_routes_its_definition() {
    let root = fresh_root("project-lsp-sidecar");
    std::fs::create_dir_all(root.join("lsp.d")).expect("lsp.d");
    std::fs::create_dir_all(root.join("project/src")).expect("zig dirs");
    write(&root.join("project/build.zig"), "pub fn build() {}\n");
    write(
        &root.join("project/src/main.zig"),
        "pub fn main() void {}\n",
    );
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../core_indexer/tests/fixtures/fake_lsp.py");
    let log = root.join("fake lsp log.jsonl");
    let command = format!(
        "{} {} --mode location --log {}",
        test_python(),
        shell_quote(&script.to_string_lossy()),
        shell_quote(&log.to_string_lossy())
    );
    write(
        &root.join(".coderadar.toml"),
        "[resolution.lsp]\nenabled = true\nresult_ttl_s = 0\ntimeout_ms = 15000\n",
    );
    write(
        &root.join("lsp.d/zig.toml"),
        &format!(
            "command = {}\nextensions = [\"zig\"]\nlanguage_id = \"zig\"\naliases = [\"z\"]\nroot_markers = [\"build.zig\"]\ninitialization_options = {{ enableBuild = true }}\n",
            toml_string(&command)
        ),
    );
    let project = Project::open(&root, ProjectConfig::default()).expect("open project");
    let status = project
        .lsp_status(LspStatusParams::default())
        .expect("lsp status");
    let zig = status["languages"]
        .as_array()
        .expect("languages")
        .iter()
        .find(|row| row["language"] == "zig")
        .expect("zig plugin status");
    assert_eq!(zig["origin"], "lsp.d", "{zig:?}");
    assert_eq!(zig["extensions"], json!(["zig"]), "{zig:?}");
    assert_eq!(zig["aliases"], json!(["z"]), "{zig:?}");
    assert_eq!(zig["root_markers"], json!(["build.zig"]), "{zig:?}");
    assert_eq!(status["diagnostics"], json!([]), "{status:?}");

    let row = project
        .lsp_definition(LspDefinitionParams {
            language: "z".to_string(),
            path: "project/src/main.zig".to_string(),
            line: 0,
            column: 0,
        })
        .expect("plugin definition");
    assert_eq!(row["range"]["start"]["line"], 10, "{row:?}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let log_entry = loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let initialize = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|entry| entry["method"] == "initialize");
        if let Some(entry) = initialize {
            break entry;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fake LSP server did not log initialize"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    assert!(
        log_entry["params"]["rootUri"]
            .as_str()
            .is_some_and(|uri| uri.ends_with("/project")),
        "{log_entry:?}"
    );
    assert_eq!(
        log_entry["params"]["initializationOptions"],
        json!({"enableBuild": true})
    );
    drop(project);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn project_lsp_status_reports_resolved_compile_database() {
    let root = fresh_root("project-lsp-compile-db");
    std::fs::create_dir_all(root.join("build")).expect("build dir");
    write(&root.join("main.c"), "int main(void) { return 0; }\n");
    write(&root.join("build/compile_commands.json"), "[]\n");
    write(
        &root.join(".coderadar.toml"),
        "[resolution.lsp]\nenabled = false\nservers = { c = \"clangd\", cpp = \"clangd\" }\n",
    );
    let project = Project::open(&root, ProjectConfig::default()).expect("open project");
    let status = project
        .lsp_status(LspStatusParams::default())
        .expect("lsp status");
    assert_eq!(status["enabled"], false, "{status:?}");
    assert_eq!(status["compile_database"]["source"], "build", "{status:?}");
    assert!(
        std::path::Path::new(
            status["compile_database"]["path"]
                .as_str()
                .expect("compile database path")
        )
        .ends_with(std::path::Path::new("build").join("compile_commands.json")),
        "{status:?}"
    );
    drop(project);
    let _ = std::fs::remove_dir_all(root);
}
