use super::*;
use crate::Batch;

#[test]
fn native_visit_stops_on_cancellation_without_interrupting_the_writer() -> Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let sha = Revision::of(b"selected");
    let mut batch = Batch::default();
    for page in 1..=3 {
        batch.index("scope", format!("page:{sha}:{page}:original"), "before");
    }
    store.put_batch(batch)?;
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    let mut visited = Vec::new();
    let result = store.visit_native_pages(
        "scope",
        &[sha],
        move || signal.load(Ordering::Relaxed),
        |revision, page, text| {
            assert_eq!((revision, text), (sha, "before"));
            visited.push(page);
            store.index("scope", &format!("page:{sha}:{page}:original"), "after")?;
            stop.store(true, Ordering::Relaxed);
            Ok(())
        },
    );
    assert!(matches!(result, Err(DeskError::Cancelled)));
    assert_eq!(visited.len(), 1);
    let hits = store.native_pages("scope", &[sha], &["after".into()], 1, 3, || false)?;
    assert_eq!(hits.pages, [(sha, visited[0])]);
    Ok(())
}

#[test]
fn native_pages_filter_before_ranking_and_count_versions_before_limits() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-native-scope-")
        .tempdir()?;
    let store = Store::open(dir.path())?;
    let mut batch = Batch::default();
    let mut allowed = Vec::new();
    for n in 0u32..2048 {
        let sha = Revision::of(&n.to_be_bytes());
        allowed.push(sha);
        let key = format!("page:{sha}:1:original");
        batch.index("workspace", &key, "Other native content.");
        batch.index("other-workspace", key, "needle needle needle");
        batch.index(
            "workspace",
            format!("page:{sha}:3:translation"),
            "needle needle",
        );
        let excluded = Revision::of(&(n + 2048).to_be_bytes());
        batch.index(
            "workspace",
            format!("page:{excluded}:1:original"),
            "needle needle needle",
        );
    }
    let a = allowed[2047];
    let b = allowed[2046];
    let c = allowed[2045];
    let obsolete = Revision::of(b"old version");
    let pending = Revision::of(b"new version");
    allowed.extend([a, pending]);
    for n in 2..102 {
        batch.index(
            "workspace",
            format!("page:{a}:{n}:original"),
            "needle needle",
        );
    }
    batch.index("workspace", format!("page:{b}:4:original"), "needle");
    batch.index(
        "workspace",
        format!("page:{c}:7:original"),
        "needle in a long unrelated passage",
    );
    batch.index("workspace", format!("page:{obsolete}:1:original"), "needle");
    for suffix in [
        "1:translation",
        "1:original:extra",
        "0:original",
        "x:original",
        "01:original",
    ] {
        batch.index("workspace", format!("page:{pending}:{suffix}"), "needle");
    }
    batch.index("workspace", format!("paper:{pending}:title"), "needle");
    store.put_batch(batch)?;
    let hits = store.native_pages("workspace", &allowed, &["needle".into()], 2, 2, || false)?;
    assert_eq!((hits.indexed, hits.candidates), (2048, 3));
    assert_eq!(hits.pages, [(a, 2), (a, 3), (b, 4)]);
    // The selected digest, not paper identity or an earlier projection, controls reuse.
    let search = || store.native_pages("workspace", &[pending], &["图索".into()], 1, 1, || false);
    assert_eq!(search()?.indexed, 0);
    store.index(
        "workspace",
        &format!("page:{pending}:5:original"),
        "分层图索引",
    )?;
    assert_eq!(search()?.pages, [(pending, 5)]);
    assert_eq!(search()?.candidates, 1);
    store.index(
        "workspace",
        &format!("page:{pending}:5:original"),
        "替换后无命中",
    )?;
    assert!(search()?.pages.is_empty());
    Ok(())
}

#[test]
fn native_pages_quote_operators_and_cancel_without_interrupting_writes() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-native-cancel-")
        .tempdir()?;
    let store = Store::open(dir.path())?;
    let sha = Revision::of(b"one");
    let key = format!("page:{sha}:1:original");
    store.index("papers", &key, "memory")?;
    let terms = ["abc\" OR \"memory".into()];
    assert!(
        store
            .native_pages("papers", &[sha], &terms, 1, 1, || false)?
            .pages
            .is_empty()
    );
    assert!(matches!(
        store.native_pages("papers", &[sha], &terms, 1, 1, || true),
        Err(DeskError::Cancelled)
    ));
    store.index("papers", &key, "abc\" OR \"memory")?;
    assert_eq!(
        store
            .native_pages("papers", &[sha], &terms, 1, 1, || false)?
            .pages,
        [(sha, 1)]
    );
    Ok(())
}
