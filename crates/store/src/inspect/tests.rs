use super::*;
use std::fs;

#[test]
fn quoted_tables_page_real_rows_without_mutating_or_loading_virtual_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("results.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(r#"
        CREATE TABLE "trial""; --" (id INTEGER PRIMARY KEY, "a""b" TEXT, thumbnail BLOB, score REAL, password TEXT);
        WITH RECURSIVE nums(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM nums WHERE n<27)
        INSERT INTO "trial""; --" SELECT n, '检测' || char(27) || n, x'1234', NULL, 'do not display' FROM nums;
        CREATE VIEW hidden AS SELECT * FROM "trial""; --";
        CREATE VIRTUAL TABLE search USING fts5(note);
        CREATE TABLE "bad
name" (id);
        CREATE TABLE credentials (token);
    "#).unwrap();
    drop(conn);
    let original = fs::read(&path).unwrap();
    let mut snapshot = Snapshot::open(File::open(&path).unwrap()).unwrap();
    let table = "trial\"; --";
    assert_eq!(snapshot.tables(), &[table]);
    for name in [
        "hidden",
        "sqlite_schema",
        "search",
        "search_data",
        "credentials",
        "bad\nname",
        "a;DROP TABLE x",
        "\0",
    ] {
        assert!(snapshot.page(name, 0).is_err(), "{name:?}");
    }
    let first = snapshot.page(table, 0).unwrap();
    assert!(first.more);
    assert_eq!(first.columns[1].name, "a\"b");
    assert!(first.columns[0].primary_key);
    assert_eq!(first.rows[0], ["1", "检测�1", "BLOB · 2 B", "NULL"]);
    let last = snapshot.page(table, first.rows.len()).unwrap();
    assert_eq!(
        last.rows.first().unwrap()[0],
        (first.rows.len() + 1).to_string()
    );
    assert_eq!(last.rows.last().unwrap()[0], "27");
    assert!(!last.more);
    assert!(snapshot.page(table, usize::MAX).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn snapshot_does_not_mix_edits_or_compute_generated_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.sqlite");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE runs(raw TEXT, derived TEXT AS (hex(zeroblob(5000000))));
                      INSERT INTO runs(raw) VALUES ('first'), (hex(zeroblob(800))); ",
    )
    .unwrap();
    let expected = Revision::file(&path).unwrap();
    let mut snapshot = Snapshot::open(File::open(&path).unwrap()).unwrap();
    db.execute_batch("UPDATE runs SET raw='updated' WHERE raw='first'")
        .unwrap();
    let page = snapshot.page("runs", 0).unwrap();
    assert_eq!(snapshot.revision(), expected);
    assert_ne!(snapshot.revision(), Revision::file(&path).unwrap());
    assert_eq!(page.rows[0], ["first"]);
    assert!(page.rows[1][0].ends_with('…'));
    assert!(page.rows[1][0].len() < 1024);
    assert!(page.omitted_columns);
}

#[test]
fn invalid_wal_or_oversized_images_are_not_previewed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.sqlite3");
    fs::write(&path, b"not a database").unwrap();
    assert!(Snapshot::open(File::open(&path).unwrap()).is_err());
    fs::remove_file(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE runs(id INTEGER);")
        .unwrap();
    drop(db);
    assert!(Snapshot::open(File::open(&path).unwrap()).is_err());
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();
    assert!(Snapshot::open(File::open(&path).unwrap()).is_err());
}

#[test]
#[ignore = "Creates an isolated QA workspace under a new temporary folder"]
fn isolated_data_workspace_fixture() {
    let temp = tempfile::Builder::new()
        .prefix("rd-data-qa-")
        .tempdir()
        .unwrap();
    let project = temp.path().join("研究课题");
    fs::create_dir(&project).unwrap();
    let data = temp.path().join("app-data");
    drop(crate::Store::open(&data).unwrap());
    let db_path = project.join("measurements.db");
    let db = Connection::open(&db_path).unwrap();
    db.execute_batch("CREATE TABLE measurements(run INTEGER PRIMARY KEY, dataset TEXT, recall REAL, seed INTEGER);
        WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<35)
        INSERT INTO measurements SELECT i, 'QA-'||i, i/40.0, i%3 FROM seq;
        CREATE TABLE protocols(name TEXT, description TEXT);
        INSERT INTO protocols VALUES('QA','Synthetic data for preview only');").unwrap();
    drop(db);
    let mut preview = Snapshot::open(File::open(&db_path).unwrap()).unwrap();
    assert!(preview.page("measurements", 0).unwrap().more);
    fs::write(project.join("analysis.ipynb"), serde_json::json!({
        "nbformat": 4, "nbformat_minor": 5, "metadata": {},
        "cells": [
            {"id":"intro", "cell_type":"markdown", "metadata":{}, "source":["# 预览夹具\n", "仅使用合成数据。"]},
            {"id":"score", "cell_type":"code", "metadata":{}, "execution_count":null,"outputs":[], "source":"scores = [0.7, 0.8]\nsum(scores) / len(scores)"},
            {"id":"notes", "cell_type":"raw", "metadata":{}, "source":"Compare seeds before reporting a result."}
        ]
    }).to_string()).unwrap();
    println!("QA root: {}", temp.keep().display());
}
