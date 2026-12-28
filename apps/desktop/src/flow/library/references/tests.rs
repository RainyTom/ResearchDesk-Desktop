use super::*;
use crate::desk::PaperInfo;
use rd_core::RootId;
use std::sync::Arc;

#[tokio::test]
async fn library_paper_is_a_per_draft_exception_not_a_project_membership() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-pinned-paper-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
    let a = cx.add_project("Current".into());
    let b = cx.add_project("Other".into());
    cx.change_project(a);
    let id = PaperId::new();
    let sha = Revision::of(b"v1");
    cx.papers.push(PaperInfo { id, key: "HNSW".into(), title: "Graph paper".into(),
        projects: vec![b], sha: Some(sha), pdf: None, report: None, bibtex: String::new() });
    let mut refs = References::default();
    assert!(!refs.bind_paper(&cx, Domain::Project, id));
    assert!(refs.bind_paper(&cx, Domain::Library, id));
    refs.validate(&cx, &[id], &cx.focus)?;
    assert_eq!(cx.papers[0].projects, [b]);
    assert!(!refs.allows(PaperId::new(), Some(sha)));
    assert!(refs.validate(&cx, &[], &cx.focus).is_err());
    cx.papers[0].sha = Some(Revision::of(b"v2"));
    assert!(refs.validate(&cx, &[id], &cx.focus).is_err());
    cx.papers[0].sha = Some(sha);
    cx.papers[0].projects.push(a);
    let mut scoped = References::default();
    assert!(scoped.bind_paper(&cx, Domain::Project, id));
    assert!(!scoped.allows(id, Some(sha)));
    cx.change_project(b);
    assert!(scoped.validate(&cx, &[id], &cx.focus).is_err());
    Ok(())
}

#[tokio::test]
async fn a_project_note_cannot_be_addressed_as_a_global_report_or_retargeted() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-pinned-note-").tempdir()?;
    let vault = tmp.path().join("Vault");
    std::fs::create_dir_all(vault.join("研究想法"))?;
    std::fs::write(vault.join("研究想法/实验.md"), "---\nproject: Graph\n---\n# Setup\n\nA bounded claim about search.")?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("state"))?, tokio::runtime::Handle::current())?;
    cx.bind_vault(&vault)?;
    let id = cx.add_project("Graph".into());
    cx.change_project(id);
    let book = Arc::new(rd_library::Catalog {notes: rd_library::scan(&vault)?.notes, ..Default::default()});
    let note = book.notes[0].id;
    cx.note_catalog = Some(book.clone());
    let mut refs = References::default();
    assert!(!refs.bind_note(&cx, Domain::Library, note));
    assert!(refs.bind_note(&cx, Domain::Project, note));
    refs.validate(&cx, &[], &cx.focus)?;
    let scope = super::super::noted::Scope::capture(&cx, book)?;
    let items = scope.named("Explain this", &refs.note_ids(), 3, &tokio_util::sync::CancellationToken::new())?;
    assert_eq!(items[0].text, "A bounded claim about search.");
    assert!(matches!(items[0].source, rd_core::Source::Text { lines, .. } if lines.start == 6 && lines.end == 6));
    std::fs::write(vault.join("研究想法/实验.md"), "---\nproject: Other\n---\nReplaced.")?;
    assert!(scope.pin(&items).is_err());
    cx.vault_id = RootId::new();
    assert!(refs.validate(&cx, &[], &cx.focus).is_err());
    Ok(())
}
