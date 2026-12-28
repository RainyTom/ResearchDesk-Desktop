use std::collections::BTreeSet;

use rd_core::{DeskError, Revision};
use rd_store::{Batch, Store};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sha_of(name: &str) -> String {
    Revision::of(name.as_bytes()).to_string()
}

fn page_key(sha: &str, page: u32, part: &str) -> String {
    format!("page:{sha}:{page}:{part}")
}

fn paper_key(id: &str, field: &str) -> String {
    format!("paper:{id}:{field}")
}

fn keys(hits: &[(String, String)]) -> Vec<String> {
    hits.iter().map(|(key, _)| key.clone()).collect()
}

fn key_set(hits: &[(String, String)]) -> BTreeSet<String> {
    hits.iter().map(|(key, _)| key.clone()).collect()
}

#[test]
fn scoped_hits_filter_more_than_a_thousand_allowed_before_limit() -> TestResult {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let mut batch = Batch::default();
    // Globally strongest hits are never allowed; a limit taken before the
    // allowed filter would return only these excluded rows.
    for i in 0..1200 {
        let id = format!("00000000-0000-0000-0000-{i:012}");
        batch.index(
            "ws",
            paper_key(&id, "title"),
            "needle needle needle needle needle",
        );
        batch.index(
            "other",
            paper_key(&id, "title"),
            "needle needle needle needle needle",
        );
    }
    let strong = "00000000-0000-0000-0000-000000009001";
    let weak = "00000000-0000-0000-0000-000000009002";
    batch.index(
        "ws",
        paper_key(strong, "title"),
        "needle needle needle needle",
    );
    batch.index("ws", paper_key(weak, "title"), "needle");
    // Same paper, unallowed field: exact keys must not widen to the paper.
    batch.index(
        "ws",
        paper_key(strong, "authors"),
        "needle needle needle needle needle needle",
    );
    store.put_batch(batch)?;

    // Over 1000 bound allowed entries would break a per-key parameter query.
    let mut allowed: Vec<String> = (0..1200)
        .map(|i| paper_key(&format!("00000000-0000-0000-0000-{i:012}"), "authors"))
        .collect();
    allowed.push(paper_key(strong, "title"));
    allowed.push(paper_key(weak, "title"));

    let hits = store.scoped_hits("ws", &allowed, &["needle".to_owned()], 2)?;
    assert_eq!(
        keys(&hits),
        [paper_key(strong, "title"), paper_key(weak, "title")]
    );
    assert!(hits.iter().all(|(_, snippet)| snippet.contains("needle")));
    let hits = store.scoped_hits("ws", &allowed, &["needle".to_owned()], 1)?;
    assert_eq!(keys(&hits), [paper_key(strong, "title")]);
    assert!(
        store
            .scoped_hits("other", &allowed, &["needle".to_owned()], 5)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn scoped_hits_page_prefix_forms_cover_only_canonical_current_revision_pages() -> TestResult {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let current = sha_of("current revision");
    let old = sha_of("old revision");
    let other = sha_of("other revision");
    let p1o = page_key(&current, 1, "original");
    let p2o = page_key(&current, 2, "original");
    let p1t = page_key(&current, 1, "translation");
    let p2t = page_key(&current, 2, "translation");
    let mut batch = Batch::default();
    for (key, body) in [
        (p1o.clone(), "alpha original page"),
        (p2o.clone(), "alpha second page"),
        (p1t.clone(), "alpha translated page"),
        (p2t.clone(), "beta translated only"),
        (page_key(&old, 1, "original"), "alpha old page"),
        (page_key(&other, 1, "original"), "alpha other page"),
        // Malformed projection rows under the same revision prefix.
        (format!("page:{current}:0:original"), "alpha zero page"),
        (
            format!("page:{current}:01:original"),
            "alpha leading zero page",
        ),
        (format!("page:{current}:x:original"), "alpha bad page"),
        (
            format!("page:{current}:1:original:extra"),
            "alpha extra suffix page",
        ),
        (
            format!("page:{current}:4294967296:original"),
            "alpha overflowing page",
        ),
        (format!("page:{current}:3:summary"), "alpha wrong kind page"),
    ] {
        batch.index("ws", key, body);
    }
    store.put_batch(batch)?;

    let all = format!("page:{current}:");
    let hits = store.scoped_hits("ws", &[all.clone()], &["alpha".to_owned()], 10)?;
    assert_eq!(
        key_set(&hits),
        BTreeSet::from([p1o.clone(), p2o.clone(), p1t.clone()])
    );

    // Overlapping allowed forms must not duplicate a hit.
    let duplicated = vec![
        all.clone(),
        all,
        format!("page:{current}:original"),
        p1o.clone(),
    ];
    let hits = store.scoped_hits("ws", &duplicated, &["alpha".to_owned()], 10)?;
    assert_eq!(hits.len(), 3);
    assert_eq!(
        key_set(&hits),
        BTreeSet::from([p1o.clone(), p2o.clone(), p1t.clone()])
    );

    let hits = store.scoped_hits(
        "ws",
        &[format!("page:{current}:original")],
        &["alpha".to_owned()],
        10,
    )?;
    assert_eq!(key_set(&hits), BTreeSet::from([p1o.clone(), p2o.clone()]));
    let hits = store.scoped_hits(
        "ws",
        &[format!("page:{current}:translation")],
        &["alpha".to_owned()],
        10,
    )?;
    assert_eq!(key_set(&hits), BTreeSet::from([p1t.clone()]));
    let hits = store.scoped_hits(
        "ws",
        &[format!("page:{current}:translation")],
        &["beta".to_owned()],
        10,
    )?;
    assert_eq!(keys(&hits), [p2t.clone()]);

    let hits = store.scoped_hits("ws", &[p2o.clone()], &["alpha".to_owned()], 10)?;
    assert_eq!(keys(&hits), [p2o.clone()]);
    let hits = store.scoped_hits("ws", &[format!("page:{old}:")], &["alpha".to_owned()], 10)?;
    assert_eq!(keys(&hits), [page_key(&old, 1, "original")]);

    // Invalid or ambiguous revisions and page forms contribute nothing.
    let truncated = current[..63].to_owned();
    for bad in [
        format!("page:{truncated}:"),
        "page:not-a-revision:".to_owned(),
        format!("page:{}:", current.to_uppercase()),
        format!("page:{current}:0:original"),
        format!("page:{current}:01:original"),
        format!("page:{current}:x:original"),
        format!("page:{current}:3"),
    ] {
        assert!(
            store
                .scoped_hits("ws", &[bad.clone()], &["alpha".to_owned()], 10)?
                .is_empty(),
            "invalid allowed form matched: {bad}"
        );
    }
    Ok(())
}

#[test]
fn scoped_hits_short_chinese_and_operator_terms_are_literal() -> TestResult {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let note1 = "note:ffffffff-ffff-ffff-ffff-fffffffffff1".to_owned();
    let note2 = "note:ffffffff-ffff-ffff-ffff-fffffffffff2".to_owned();
    let paper = "00000000-0000-0000-0000-0000000000aa";
    let title = paper_key(paper, "title");
    let mut batch = Batch::default();
    batch.index("ws", &note1, "HNSW 图索 100%_ \"a*b\" 分层图索引");
    batch.index("ws", &note2, "HNSW 图索 100xx \"axb\"");
    batch.index("ws", &title, "图索 检索系统");
    store.put_batch(batch)?;

    let notes = [note2.clone(), note1.clone()];
    // Two-character Chinese term: literal path, key order after equal scores.
    let hits = store.scoped_hits("ws", &notes, &["图索".to_owned()], 10)?;
    assert_eq!(keys(&hits), [note1.clone(), note2.clone()]);
    // Short English terms still fold ASCII case.
    for term in ["hn", "Hn"] {
        let hits = store.scoped_hits("ws", &notes, &[term.to_owned()], 10)?;
        assert_eq!(keys(&hits), [note1.clone(), note2.clone()], "term {term}");
    }
    // One-character terms, including punctuation, stay literal.
    let hits = store.scoped_hits("ws", &notes, &["图".to_owned()], 10)?;
    assert_eq!(
        key_set(&hits),
        BTreeSet::from([note1.clone(), note2.clone()])
    );
    for punctuation in ["%", "_"] {
        let hits = store.scoped_hits("ws", &notes, &[punctuation.to_owned()], 10)?;
        assert_eq!(keys(&hits), [note1.clone()], "term {punctuation}");
    }
    // Longer terms keep quotes, `%`, `_` and `*` literal through FTS5 quoting.
    for term in ["100%_", "\"a*b\"", "a*b"] {
        let hits = store.scoped_hits("ws", &notes, &[term.to_owned()], 10)?;
        assert_eq!(keys(&hits), [note1.clone()], "term {term}");
    }
    // Duplicate terms and duplicate allowed keys never duplicate a hit.
    let hits = store.scoped_hits(
        "ws",
        &[note1.clone(), note2.clone(), note1.clone()],
        &["图索".to_owned(), "图索".to_owned(), "HNSW".to_owned()],
        10,
    )?;
    assert_eq!(keys(&hits), [note1.clone(), note2.clone()]);
    // Paper fields are exact: the title key matches, an unindexed authors key
    // for the same paper does not widen the allowance.
    let hits = store.scoped_hits("ws", &[title.clone()], &["图索".to_owned()], 10)?;
    assert_eq!(keys(&hits), [title]);
    assert!(
        store
            .scoped_hits(
                "ws",
                &[paper_key(paper, "authors")],
                &["图索".to_owned()],
                10,
            )?
            .is_empty()
    );
    Ok(())
}

#[test]
fn scoped_hits_mixed_short_and_long_terms_match_any_literal() -> TestResult {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let note1 = "note:ffffffff-ffff-ffff-ffff-fffffffffff1".to_owned();
    let note2 = "note:ffffffff-ffff-ffff-ffff-fffffffffff2".to_owned();
    let note3 = "note:ffffffff-ffff-ffff-ffff-fffffffffff3".to_owned();
    let note4 = "note:ffffffff-ffff-ffff-ffff-fffffffffff4".to_owned();
    let mut batch = Batch::default();
    batch.index("ws", &note1, "图索 alpha page");
    batch.index("ws", &note2, "longtermword beta page");
    batch.index("ws", &note3, "gamma page");
    // Matches both branches: must appear once, ranked first by term count.
    batch.index("ws", &note4, "图索 longtermword both page");
    store.put_batch(batch)?;
    let allowed = [note1.clone(), note2.clone(), note3.clone(), note4.clone()];

    // The short term goes literal while the long term still uses FTS5; the
    // merged keys are deduped and ordered by matched count, then key.
    let terms = ["图索".to_owned(), "longtermword".to_owned()];
    let hits = store.scoped_hits("ws", &allowed, &terms, 10)?;
    assert_eq!(keys(&hits), [note4.clone(), note1.clone(), note2.clone()]);
    assert_eq!(store.scoped_hits("ws", &allowed, &terms, 10)?, hits);
    let hits = store.scoped_hits("ws", &allowed, &terms, 1)?;
    assert_eq!(keys(&hits), [note4.clone()]);
    // Each subset alone keeps its own path.
    let hits = store.scoped_hits("ws", &allowed, &["longtermword".to_owned()], 10)?;
    assert_eq!(
        key_set(&hits),
        BTreeSet::from([note2.clone(), note4.clone()])
    );
    let hits = store.scoped_hits("ws", &allowed, &["图索".to_owned()], 10)?;
    assert_eq!(keys(&hits), [note1, note4]);
    Ok(())
}

#[test]
fn scoped_hits_empty_inputs_scope_isolation_and_nul_term() -> TestResult {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let key = "note:ffffffff-ffff-ffff-ffff-fffffffffff1".to_owned();
    store.index("ws", &key, "needle winscope")?;
    store.index("other", &key, "needle losescope")?;
    let allowed = [key.clone()];

    assert!(
        store
            .scoped_hits("ws", &[], &["needle".to_owned()], 5)?
            .is_empty()
    );
    assert!(store.scoped_hits("ws", &allowed, &[], 5)?.is_empty());
    assert!(
        store
            .scoped_hits("ws", &allowed, &[String::new()], 5)?
            .is_empty()
    );
    assert!(
        store
            .scoped_hits("ws", &allowed, &["needle".to_owned()], 0)?
            .is_empty()
    );
    assert!(
        store
            .scoped_hits("missing", &allowed, &["needle".to_owned()], 5)?
            .is_empty()
    );
    let hits = store.scoped_hits("ws", &allowed, &["needle".to_owned()], 5)?;
    assert_eq!(hits.len(), 1);
    assert!(hits[0].1.contains("winscope") && !hits[0].1.contains("losescope"));
    assert!(matches!(
        store.scoped_hits("ws", &allowed, &["nee\u{0}dle".to_owned()], 5),
        Err(DeskError::Invalid(_))
    ));
    Ok(())
}

#[test]
fn scoped_hits_track_updates_reopen_and_return_bounded_snippets() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("研舟 数据");
    let key = "note:ffffffff-ffff-ffff-ffff-fffffffffff1".to_owned();
    let allowed = [key.clone()];
    let store = Store::open(&root)?;

    // Short-path snippets are a 50-character window, never the full body.
    let body = format!("{}图索{}", "背景 ".repeat(40), " 说明 ".repeat(40));
    store.index("ws", &key, &body)?;
    let hits = store.scoped_hits("ws", &allowed, &["图索".to_owned()], 5)?;
    assert_eq!(hits.len(), 1);
    assert!(hits[0].1.contains("图索"));
    assert!(hits[0].1.chars().count() <= 50);
    assert!(hits[0].1.chars().count() < body.chars().count());

    // Long-path snippets are bounded FTS windows around the match.
    let body = format!("{} needle {}", "word ".repeat(120), "tail ".repeat(120));
    store.index("ws", &key, &body)?;
    let hits = store.scoped_hits("ws", &allowed, &["needle".to_owned()], 5)?;
    assert_eq!(hits.len(), 1);
    assert!(hits[0].1.contains("needle") && hits[0].1.len() < body.len());
    assert!(
        store
            .scoped_hits("ws", &allowed, &["图索".to_owned()], 5)?
            .is_empty()
    );

    // Replacement drops the old terms; an unchanged rewrite keeps one hit.
    store.index("ws", &key, "beta only body")?;
    store.index("ws", &key, "beta only body")?;
    assert_eq!(
        store
            .scoped_hits("ws", &allowed, &["beta".to_owned()], 5)?
            .len(),
        1
    );
    assert!(
        store
            .scoped_hits("ws", &allowed, &["needle".to_owned()], 5)?
            .is_empty()
    );
    drop(store);

    let store = Store::open(&root)?;
    assert_eq!(
        store
            .scoped_hits("ws", &allowed, &["beta".to_owned()], 5)?
            .len(),
        1
    );
    assert!(
        store
            .scoped_hits("ws", &allowed, &["needle".to_owned()], 5)?
            .is_empty()
    );
    store.clear_index("ws")?;
    assert!(
        store
            .scoped_hits("ws", &allowed, &["beta".to_owned()], 5)?
            .is_empty()
    );
    Ok(())
}
