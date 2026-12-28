use std::{fs, thread};

use rd_core::{DeskError, Evidence, EvidenceId, Rect10000, Revision, Source};
use rd_store::{Store, Table};
use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::tempdir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn rebuilding_search_keeps_the_workspace_and_versioned_evidence() -> TestResult {
    let temp = tempdir()?;
    let root = temp.path().join("研舟 数据");
    let evidence = Evidence {
        id: EvidenceId::new(),
        source: Source::Pdf {
            sha: Revision::of(b"original PDF"),
            page: 3,
            boxes: vec![Rect10000([100, 200, 400, 350])],
        },
        excerpt: "原文证据".into(),
        verified: true,
    };
    let key = evidence.id.to_string();
    let note = json!({"evidence": key, "comment": "保留标注"});
    let store = Store::open(&root)?;
    store.put(Table::Workspace, "", "w", &"研究资料")?;
    store.put(Table::Evidence, "w", &key, &evidence)?;
    store.put(Table::Annotation, "w", &key, &note)?;
    store.put(Table::ModelRoute, "w", "notes", &"local")?;
    store.put(Table::Experiment, "w", "base", &"基线")?;
    store.index("w", &key, "原文证据")?;
    drop(store);

    let store = Store::open(&root)?;
    assert_eq!(
        store.get::<String>(Table::Workspace, "", "w")?.as_deref(),
        Some("研究资料")
    );
    assert_eq!(store.search("w", "原文证据", 1)?[0].0, key);
    store.clear_index("w")?;
    assert!(store.search("w", "原文证据", 1)?.is_empty());
    store.index("w", &key, "重新生成的索引")?;
    assert_eq!(
        store.get::<Evidence>(Table::Evidence, "w", &key)?,
        Some(evidence)
    );
    assert_eq!(store.list::<Value>(Table::Annotation, "w")?, vec![note]);
    assert_eq!(store.list::<String>(Table::ModelRoute, "w")?, ["local"]);
    assert_eq!(store.list::<String>(Table::Experiment, "w")?, ["基线"]);
    Ok(())
}

#[test]
fn updating_and_removing_a_key_preserves_other_scopes_and_tables() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(temp.path())?;
    let key = "k' OR 1=1 --";
    store.put(Table::Paper, "a", key, &1)?;
    store.put(Table::Paper, "a", key, &2)?;
    store.put(Table::Paper, "b", key, &3)?;
    store.put(Table::PaperVersion, "a", key, &4)?;
    assert_eq!(store.list::<i32>(Table::Paper, "a")?, [2]);
    store.remove(Table::Paper, "a", key)?;
    assert_eq!(store.get::<i32>(Table::Paper, "a", key)?, None);
    assert_eq!(store.list::<i32>(Table::Paper, "b")?, [3]);
    assert_eq!(store.get::<i32>(Table::PaperVersion, "a", key)?, Some(4));
    Ok(())
}

#[test]
fn search_returns_literal_scoped_snippets_and_forgets_old_postings() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(temp.path())?;
    let phrase = r#"alpha" OR "beta"#;
    let text = format!("{}图索引 {phrase}", "背景材料".repeat(80));
    store.index("a", "one", &text)?;
    store.index("a", "two", "alpha 不应命中")?;
    store.index("b", "one", &text)?;
    for needle in ["图", "图索", "图索引", phrase] {
        let hits = store.search("a", needle, 10)?;
        assert_eq!(hits.len(), 1, "{needle}");
        assert_eq!(hits[0].0, "one");
        assert!(hits[0].1.contains(needle), "{}", hits[0].1);
        assert!(hits[0].1.len() < text.len());
    }
    assert_eq!(store.search("a", "alpha", 1)?.len(), 1);
    assert!(store.search("a", "alpha", 0)?.is_empty());
    assert!(store.search("a", "", 10)?.is_empty());
    store.index("a", "one", "替换后的内容")?;
    assert!(store.search("a", "图索引", 10)?.is_empty());
    assert!(store.search("a", "图索", 10)?.is_empty());
    assert_eq!(store.search("a", "替换后", 10)?[0].0, "one");
    store.clear_index("a")?;
    assert!(store.search("a", "替换后", 10)?.is_empty());
    assert_eq!(store.search("b", "图索引", 10)?[0].0, "one");
    Ok(())
}

#[test]
fn concurrent_clones_share_one_lock_until_the_last_handle_closes() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(temp.path())?;
    let last = store.clone();
    thread::scope(|scope| {
        for id in 0..8 {
            let worker = store.clone();
            scope.spawn(move || {
                worker
                    .put(Table::Draft, "project", &id.to_string(), &id)
                    .unwrap()
            });
        }
    });
    drop(store);
    assert!(matches!(
        Store::open(temp.path()),
        Err(DeskError::Conflict(_))
    ));
    drop(last);
    let reopened = Store::open(temp.path())?;
    assert_eq!(
        reopened.list::<i32>(Table::Draft, "project")?,
        [0, 1, 2, 3, 4, 5, 6, 7]
    );
    Ok(())
}

#[test]
fn reopen_interrupts_live_jobs_but_neither_replays_nor_forgets_pending_saves() -> TestResult {
    let temp = tempdir()?;
    let root = temp.path().join("data");
    let target = temp.path().join("章节.md");
    fs::write(&target, "外部修改")?;
    let journal = json!({"file": target, "after": "旧提案", "stage": "pending"});
    let store = Store::open(&root)?;
    store.put(Table::Journal, "w", "save", &journal)?;
    store.put(Table::Run, "p", "1", &json!({"status":"Queued", "seed":42}))?;
    store.put(
        Table::Run,
        "p",
        "2",
        &json!({"state":"Running", "log":"原日志"}),
    )?;
    store.put(
        Table::Run,
        "p",
        "3",
        &json!({"state":"Succeeded", "value":1}),
    )?;
    store.put(Table::Task, "q", "1", &json!({"state":"Working"}))?;
    store.put(Table::Task, "q", "2", &json!({"state":"AwaitingUser"}))?;
    store.put(Table::Task, "q", "3", &json!({"state":"Cancelled"}))?;
    drop(store);

    let store = Store::open(&root)?;
    assert_eq!(
        store.list::<Value>(Table::Run, "p")?,
        [
            json!({"status":"Interrupted", "seed":42}),
            json!({"state":"Interrupted", "log":"原日志"}),
            json!({"state":"Succeeded", "value":1}),
        ]
    );
    assert_eq!(
        store.list::<Value>(Table::Task, "q")?,
        [
            json!({"state":"Interrupted"}),
            json!({"state":"Interrupted"}),
            json!({"state":"Cancelled"}),
        ]
    );
    assert_eq!(store.list::<Value>(Table::Journal, "w")?, vec![journal]);
    assert_eq!(fs::read_to_string(target)?, "外部修改");
    Ok(())
}

#[test]
fn future_schema_is_refused_before_any_change_to_the_database() -> TestResult {
    let temp = tempdir()?;
    let db = temp.path().join("desk.sqlite3");
    Connection::open(&db)?.execute_batch(
        "CREATE TABLE future(data TEXT); INSERT INTO future VALUES('保留'); PRAGMA user_version=999;",
    )?;
    let before = fs::read(&db)?;
    assert!(Store::open(temp.path()).is_err());
    assert_eq!(fs::read(&db)?, before);
    Ok(())
}

#[test]
fn refusing_a_future_schema_never_checkpoints_its_outstanding_wal() -> TestResult {
    use rusqlite::config::DbConfig;

    let temp = tempdir()?;
    let db = temp.path().join("desk.sqlite3");
    let wal = temp.path().join("desk.sqlite3-wal");
    let connection = Connection::open(&db)?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    connection.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    connection.execute_batch(
        "CREATE TABLE future(data TEXT); INSERT INTO future VALUES('未合并'); PRAGMA user_version=999;",
    )?;
    drop(connection);
    let before = fs::read(&db)?;
    let pending = fs::read(&wal)?;
    assert!(Store::open(temp.path()).is_err());
    assert_eq!(fs::read(&db)?, before);
    assert_eq!(fs::read(&wal)?, pending);
    Ok(())
}

#[test]
fn an_upgrade_backs_up_the_previous_database_and_rolls_back_on_collision() -> TestResult {
    let temp = tempdir()?;
    let db = temp.path().join("desk.sqlite3");
    Connection::open(&db)?
        .execute_batch("CREATE TABLE run(legacy TEXT); INSERT INTO run VALUES('历史结果');")?;
    assert!(Store::open(temp.path()).is_err());
    let backup = fs::read_dir(temp.path().join("backups"))?
        .next()
        .unwrap()?
        .path();
    for path in [&db, &backup] {
        let conn = Connection::open(path)?;
        let value: String = conn.query_row("SELECT legacy FROM run", [], |row| row.get(0))?;
        assert_eq!(value, "历史结果");
        let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        assert_eq!(version, 0);
        let partial: i32 = conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='workspace'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(partial, 0);
    }
    Ok(())
}

#[test]
fn ingest_keeps_a_durable_copy_of_the_actual_bytes_and_deduplicates_by_digest() -> TestResult {
    let temp = tempdir()?;
    let root = temp.path().join("data");
    let source = temp.path().join("源 文件.pdf");
    let bytes = [0xa5; 131_073];
    fs::write(&source, bytes)?;
    let store = Store::open(&root)?;
    let sha = store.put_object(&source)?;
    assert_eq!(sha, Revision::of(&bytes));
    assert_eq!(store.put_object(&source)?, sha);
    assert_eq!(fs::read_dir(root.join("objects"))?.count(), 1);
    fs::write(&source, b"new version")?;
    let next = store.put_object(&source)?;
    assert_ne!(next, sha);
    drop(store);

    let store = Store::open(&root)?;
    assert_eq!(fs::read(store.object_path(sha))?, bytes);
    assert_eq!(fs::read(store.object_path(next))?, b"new version");
    assert_eq!(fs::read(source)?, b"new version");
    Ok(())
}

#[test]
fn ingest_refuses_to_reuse_or_overwrite_a_corrupt_existing_object() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(&temp.path().join("data"))?;
    let source = temp.path().join("input");
    fs::write(&source, b"correct")?;
    let target = store.object_path(Revision::of(b"correct"));
    fs::write(&target, b"damaged")?;
    let mut permissions = fs::metadata(&target)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&target, permissions)?;
    assert!(matches!(
        store.put_object(&source),
        Err(DeskError::Conflict(_))
    ));
    assert_eq!(fs::read(target)?, b"damaged");
    Ok(())
}

#[test]
fn sqlite_never_initializes_or_writes_through_external_hard_links() -> TestResult {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let temp = tempdir()?;
        let root = temp.path().join("应用数据");
        fs::create_dir(&root)?;
        let external = temp.path().join("原件");
        fs::write(&external, b"")?;
        fs::hard_link(&external, root.join(format!("desk.sqlite3{suffix}")))?;
        assert!(
            matches!(Store::open(&root), Err(DeskError::Denied(_))),
            "{suffix}"
        );
        assert_eq!(fs::read(&external)?, b"");
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn the_live_lease_cannot_be_renamed_to_bypass_the_lock() -> TestResult {
    let temp = tempdir()?;
    let lock = temp.path().join("desk.lock");
    let moved = temp.path().join("moved.lock");
    let store = Store::open(temp.path())?;
    let last = store.clone();
    drop(store);
    assert!(fs::rename(&lock, &moved).is_err());
    assert!(matches!(
        Store::open(temp.path()),
        Err(DeskError::Conflict(_))
    ));
    drop(last);
    fs::rename(&lock, &moved)?;
    let reopened = Store::open(temp.path())?;
    assert!(reopened.root().join("desk.lock").is_file());
    Ok(())
}

#[test]
fn forbidden_material_is_not_ingested_but_temporary_engine_outputs_are() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(&temp.path().join("data"))?;
    for name in [".ObSiDiAn", ".git", ".TRASH"] {
        let dir = temp.path().join(name).join("nested");
        fs::create_dir_all(&dir)?;
        let source = dir.join("private.txt");
        fs::write(&source, b"excluded")?;
        assert!(matches!(
            store.put_object(&source),
            Err(DeskError::Denied(_))
        ));
    }
    assert_eq!(fs::read_dir(store.root().join("objects"))?.count(), 0);
    let dir = temp.path().join(".runtime").join("build");
    fs::create_dir_all(&dir)?;
    let output = dir.join("output.pdf");
    fs::write(&output, b"generated")?;
    assert_eq!(store.put_object(&output)?, Revision::of(b"generated"));
    Ok(())
}

#[cfg(windows)]
#[test]
fn unc_inputs_are_rejected_as_nonlocal_instead_of_probed() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(temp.path())?;
    for path in [
        r"\\localhost\share\file.pdf",
        r"\\?\UNC\localhost\share\file.pdf",
    ] {
        assert!(matches!(
            store.put_object(std::path::Path::new(path)),
            Err(DeskError::Denied(_))
        ));
    }
    assert_eq!(fs::read_dir(store.root().join("objects"))?.count(), 0);
    Ok(())
}

#[test]
fn ingestion_refuses_a_redirected_parent_on_either_side() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(&temp.path().join("data"))?;
    let outside = temp.path().join("outside");
    let alias = temp.path().join("alias");
    let objects = store.root().join("objects");
    fs::create_dir_all(outside.join("nested"))?;
    fs::write(outside.join("nested").join("input"), b"private")?;
    #[cfg(windows)]
    junction::create(&outside, &alias)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &alias)?;
    let source = alias.join("nested").join("input");
    assert!(matches!(
        store.put_object(&source),
        Err(DeskError::Denied(_))
    ));
    assert_eq!(fs::read_dir(&objects)?.count(), 0);

    fs::rename(&objects, store.root().join("original-objects"))?;
    #[cfg(windows)]
    junction::create(&outside, &objects)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &objects)?;
    let source = temp.path().join("trusted.txt");
    fs::write(&source, b"trusted")?;
    assert!(matches!(
        store.put_object(&source),
        Err(DeskError::Denied(_))
    ));
    assert_eq!(fs::read_dir(&outside)?.count(), 1);
    assert_eq!(fs::read(outside.join("nested").join("input"))?, b"private");
    Ok(())
}

#[test]
fn a_writable_object_left_by_interruption_is_not_trusted() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(&temp.path().join("data"))?;
    let source = temp.path().join("input");
    let target = store.object_path(Revision::of(b"content"));
    fs::write(&source, b"content")?;
    fs::write(&target, b"content")?;
    assert!(matches!(
        store.put_object(&source),
        Err(DeskError::Conflict(_))
    ));
    assert_eq!(fs::read(&target)?, b"content");
    Ok(())
}

#[test]
fn a_matching_hard_link_is_not_an_independent_object() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(&temp.path().join("data"))?;
    let source = temp.path().join("input");
    let target = store.object_path(Revision::of(b"content"));
    fs::write(&source, b"content")?;
    fs::hard_link(&source, &target)?;
    assert!(matches!(
        store.put_object(&source),
        Err(DeskError::Denied(_))
    ));
    assert!(!fs::metadata(&source)?.permissions().readonly());
    fs::write(&source, b"changed")?;
    assert_eq!(fs::read(&target)?, b"changed");
    Ok(())
}

#[test]
fn concurrent_identical_imports_share_one_read_only_object() -> TestResult {
    let temp = tempdir()?;
    let store = Store::open(&temp.path().join("data"))?;
    let source = temp.path().join("same-input");
    let bytes = b"two importers, one immutable snapshot";
    fs::write(&source, bytes)?;
    let expected = Revision::of(bytes);
    let start = std::sync::Barrier::new(2);
    let import = |worker: Store| {
        start.wait();
        worker.put_object(&source)
    };
    let (first, second) = thread::scope(|scope| {
        let first = scope.spawn(|| import(store.clone()));
        let second = scope.spawn(|| import(store.clone()));
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(first?, expected);
    assert_eq!(second?, expected);
    let object = store.object_path(expected);
    assert!(fs::metadata(&object)?.permissions().readonly());
    assert_eq!(fs::read(&object)?, bytes);
    assert_eq!(fs::read_dir(store.root().join("objects"))?.count(), 1);
    Ok(())
}
