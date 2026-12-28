use super::*;
use rd_core::{PaperId, Revision};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize},
};
// Fixtures live only under this non-hidden tempfile prefix, never in the project tree.
fn id(n: u128) -> PaperId {
    PaperId(uuid::Uuid::from_u128(n))
}
fn put(root: &Path, rel: &str, bytes: &[u8]) -> rd_core::Result<PathBuf> {
    let p = root.join(rel);
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(&p, bytes)?;
    Ok(p)
}
fn run_scan(dir: &Path, missing: &[(PaperId, Revision)]) -> rd_core::Result<Report> {
    scan(dir, missing, &AtomicBool::new(false), &AtomicUsize::new(0))
}
fn apply(store: &rd_store::Store, scope: &str, found: &[Found]) -> Restored {
    restore(
        store,
        scope,
        found,
        &AtomicBool::new(false),
        &AtomicUsize::new(0),
    )
}
fn register(
    store: &rd_store::Store,
    scope: &str,
    paper: PaperId,
    sha: Revision,
) -> rd_core::Result<()> {
    let version = rd_library::Version {
        sha,
        arxiv: "1603.09320".into(),
        legacy: None,
        original_name: None,
    };
    store.put(
        rd_store::Table::PaperVersion,
        scope,
        &format!("{paper}:{sha}"),
        &(paper, version),
    )
}
#[test]
fn renamed_nested_pdf_preserves_source_and_excludes_same_name_and_ambiguous_owner(
) -> rd_core::Result<()> {
    let t = tempfile::Builder::new().prefix("rd-relink-").tempdir()?;
    let store = rd_store::Store::open(&t.path().join("app"))?;
    let dir = t.path().join("paper");
    let original = b"original document";
    let sha = Revision::of(original);
    let ambiguous = Revision::of(b"ambiguous");
    put(&dir, "expected.pdf", b"different bytes")?;
    let new = put(&dir, "a/renamed.PDF", original)?;
    put(&dir, "b/another.pdf", original)?;
    put(&dir, "other.pdf", b"ambiguous")?;
    put(&dir, "ignored.bin", original)?;
    let report = run_scan(
        &dir,
        &[(id(1), sha), (id(2), ambiguous), (id(3), ambiguous)],
    )?;
    assert_eq!((report.checked, report.found.len()), (4, 1));
    let found = &report.found[0];
    assert_eq!((&found.path, found.paper, found.sha), (&new, id(1), sha));
    assert!(!store.object_path(sha).exists());
    register(&store, "a/library", id(1), sha)?;
    assert_eq!(apply(&store, "b/library", &report.found).failed, 1);
    assert!(!store.object_path(sha).exists());
    let restored = apply(&store, "a/library", &report.found);
    assert_eq!((restored.saved, restored.failed), (1, 0));
    assert_eq!(fs::read(&new)?, original);
    assert_eq!(fs::read(store.object_path(sha))?, original);
    assert_eq!(fs::read_dir(store.root().join("objects"))?.count(), 1);
    Ok(())
}
#[test]
fn changed_removed_cancelled_or_unregistered_inputs_never_create_objects() -> rd_core::Result<()> {
    let t = tempfile::Builder::new().prefix("rd-relink-").tempdir()?;
    let store = rd_store::Store::open(&t.path().join("app"))?;
    let dir = t.path().join("input");
    let file = put(&dir, "same.pdf", b"approved")?;
    let sha = Revision::of(b"approved");
    let report = run_scan(&dir, &[(id(1), sha)])?;
    assert_eq!(apply(&store, "library", &report.found).failed, 1);
    register(&store, "library", id(1), sha)?;
    assert!(
        restore(
            &store,
            "library",
            &report.found,
            &AtomicBool::new(true),
            &AtomicUsize::new(0)
        )
        .cancelled
    );
    fs::write(&file, b"changed")?;
    assert_eq!(apply(&store, "library", &report.found).failed, 1);
    fs::remove_file(&file)?;
    assert_eq!(apply(&store, "library", &report.found).failed, 1);
    assert_eq!(fs::read_dir(store.root().join("objects"))?.count(), 0);
    Ok(())
}
#[test]
fn never_follows_links_or_scans_after_cancel() -> rd_core::Result<()> {
    let t = tempfile::Builder::new().prefix("rd-relink-").tempdir()?;
    let dir = t.path().join("source");
    let outside = t.path().join("outside");
    fs::create_dir(&dir)?;
    put(&outside, "hidden.pdf", b"outside")?;
    #[cfg(windows)]
    junction::create(&outside, dir.join("link"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dir.join("link"))?;
    let missing = [(id(1), Revision::of(b"outside"))];
    let report = run_scan(&dir, &missing)?;
    assert!(report.found.is_empty());
    assert_eq!(report.unavailable, 1);
    #[cfg(windows)]
    junction::delete(dir.join("link"))?;
    put(&dir, "copy.pdf", b"outside")?;
    let stopped = scan(&dir, &missing, &AtomicBool::new(true), &AtomicUsize::new(0))?;
    assert!(stopped.found.is_empty());
    assert_eq!(stopped.checked, 0);
    let stop = AtomicBool::new(true);
    assert!(hash_file(&dir.join("copy.pdf"), &stop).is_err());
    Ok(())
}
#[cfg(windows)]
#[test]
fn offline_recall_and_reparse_attributes_are_not_opened() {
    for bits in [0x1000, 0x40000, 0x400000, 0x400, 0x2] {
        assert!(unavailable(bits));
    }
    assert!(!unavailable(0x20));
}
