use super::*;
use crate::desk::PaperInfo;
use rd_core::Revision;
use rd_library::Paper;
use rd_store::{Store, Table};

fn paper(title: &str, project: ProjectId) -> Paper {
    let mut paper = Paper::default();
    paper.meta.title = title.into();
    paper.projects.push(project);
    paper
}

fn publish(cx: &mut Desk, papers: Vec<Paper>) {
    cx.papers = papers
        .iter()
        .map(|p| PaperInfo {
            id: p.id,
            title: p.meta.title.clone(),
            key: p.key.clone(),
            bibtex: String::new(),
            report: None,
            sha: p.meta.sha,
            pdf: None,
            projects: p.projects.clone(),
        })
        .collect();
    cx.note_catalog = Some(Arc::new(Catalog { papers, notes: vec![] }));
}

async fn settle(watch: &mut Watch, cx: &Desk, question: &str) {
    let ctx = egui::Context::default();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            watch.sync(cx, &ctx, question);
            assert_eq!(watch.issue_text(), None);
            if watch.ready() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the catalog worker must finish");
}

#[tokio::test(flavor = "current_thread")]
async fn explicit_review_is_scoped_and_reopened_by_real_revisions_only() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-watch-").tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let first = cx.add_project("First".into());
    let second = cx.add_project("Second".into());
    cx.change_project(first);
    let workspace = cx.workspace_id;
    let mut p = paper("A paper", first);
    p.projects.push(second);
    p.attach(Revision::of(b"first"), "", None);
    let id = p.id;
    publish(&mut cx, vec![p.clone()]);
    let mut watch = Watch::default();
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.linked_updates(), [id]);
    watch.mark(&cx, false, 0)?;
    assert_eq!(watch.unread(), 0);
    p.note = "annotation changed".into();
    p.tags.push("tag".into());
    p.flagged = true;
    publish(&mut cx, vec![p.clone()]);
    let mut watch = Watch::default();
    settle(&mut watch, &cx, "").await;
    assert!(watch.linked_updates().is_empty());

    cx.workspace_id = WorkspaceId::new();
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.unread(), 1);
    cx.workspace_id = workspace;
    cx.change_project(second);
    publish(&mut cx, vec![p.clone()]);
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.unread(), 1);
    cx.change_project(first);
    p.meta.venue = "Journal".into();
    publish(&mut cx, vec![p.clone()]);
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.feed.as_ref().unwrap().linked[0].change, Change::Metadata);
    watch.mark(&cx, false, 0)?;
    p.attach(Revision::of(b"second"), "", None);
    publish(&mut cx, vec![p.clone()]);
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.feed.as_ref().unwrap().linked[0].change, Change::Pdf);
    assert_eq!(watch.linked_updates(), [id]);
    watch.mark(&cx, false, 0)?;
    p.versions.reverse();
    publish(&mut cx, vec![p.clone()]);
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.unread(), 0);
    p.meta.sha = None;
    publish(&mut cx, vec![p]);
    settle(&mut watch, &cx, "").await;
    assert_eq!(watch.linked_updates(), [id]);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn discovery_is_metadata_only_and_never_becomes_review_input_without_linking() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-watch-").tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Topic".into());
    cx.change_project(project);
    cx.queue.clear();
    let other = ProjectId::new();
    let mut hidden = paper("Unrelated", other);
    hidden.note = "HNSW".into();
    hidden.tags = vec!["HNSW".into()];
    hidden.folders = vec!["HNSW".into()];
    let mut candidate = paper("Search", other);
    candidate.meta.scheme_name = "HNSW".into();
    let linked = paper("Survey", project);
    publish(&mut cx, vec![hidden.clone(), candidate.clone(), linked.clone()]);
    let mut watch = Watch::default();
    let question = "改进Hnsw索引";
    settle(&mut watch, &cx, question).await;
    let feed = watch.feed.as_ref().unwrap();
    assert_eq!(feed.discovery.len(), 1);
    assert_eq!(feed.discovery[0].id, candidate.id);
    assert_eq!(watch.linked_updates(), [linked.id]);
    assert_eq!(watch.unread(), 1);
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    for discovery in [false, true] {
        watch.discovery = discovery;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(watch.show(ui, &mut cx, question).is_none());
        })
        .drop_without_applying_deltas();
    }
    assert!(cx.queue.is_empty());
    assert!(!cx.store.has_records(&[Table::Session], &review_scope(&cx.key()))?);
    watch.mark(&cx, true, 0)?;
    candidate.projects.push(project);
    publish(&mut cx, vec![linked, candidate.clone()]);
    settle(&mut watch, &cx, question).await;
    assert!(watch.feed.as_ref().unwrap().discovery.is_empty());
    assert!(watch.linked_updates().contains(&candidate.id));
    watch.mark(&cx, false, 0)?;
    candidate.projects.clear();
    publish(&mut cx, vec![candidate.clone()]);
    settle(&mut watch, &cx, question).await;
    assert!(watch.linked_updates().is_empty());
    assert_eq!(watch.feed.as_ref().unwrap().discovery[0].change, Change::Seen);
    watch.save_terms(&cx, Some("unrelated"))?;
    publish(&mut cx, vec![candidate, hidden.clone()]);
    let mut reopened = Watch::default();
    settle(&mut reopened, &cx, question).await;
    let results = &reopened.feed.as_ref().unwrap().discovery;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, hidden.id);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn review_is_local_and_open_requires_the_displayed_pdf() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-watch-").tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Review".into());
    cx.change_project(project);
    cx.queue.clear();
    let mut a = paper("A", project);
    let b = paper("B", project);
    let sha = Revision::of(b"new");
    a.attach(Revision::of(b"old"), "", None);
    a.attach(sha, "", None);
    let other = paper("Graph", ProjectId::new());
    publish(&mut cx, vec![a.clone(), b.clone(), other.clone()]);
    let mut watch = Watch::default();
    settle(&mut watch, &cx, "graph").await;
    assert!(watch.act(&mut cx, Action::Open).is_err());
    watch.chosen.insert(1);
    assert_eq!(watch.act(&mut cx, Action::Review)?, Some(vec![b.id]));
    assert_eq!(watch.unread(), 2);
    watch.discovery = true;
    assert!(watch.act(&mut cx, Action::Review).is_err());
    assert!(cx.queue.is_empty());
    watch.act(&mut cx, Action::Link)?;
    assert!(matches!(cx.queue.pop_front(), Some(Intent::LinkPapers(ids)) if ids == [other.id]));
    watch.discovery = false;
    let path = dir.path().join("selected.pdf");
    cx.papers[0].pdf = Some(path.clone());
    watch.act(&mut cx, Action::Open)?;
    assert!(matches!(cx.queue.pop_front(),
        Some(Intent::OpenPdf { path: actual, sha: Some(rev), .. }) if actual == path && rev == sha));
    cx.papers[0].sha = Some(Revision::of(b"old"));
    assert!(watch.act(&mut cx, Action::Open).is_err());
    cx.papers[1].projects.clear();
    assert!(watch.act(&mut cx, Action::Review).is_err());
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn replaced_catalog_and_question_discard_pending_results_and_deleted_items() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-watch-").tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Scope".into());
    cx.change_project(project);
    let ctx = egui::Context::default();
    let mut watch = Watch::default();
    publish(&mut cx, vec![paper("Old", project)]);
    watch.sync(&cx, &ctx, "graph");
    let a = paper("A", project);
    let b = paper("B", project);
    let public = paper("Vector", ProjectId::new());
    publish(&mut cx, vec![b.clone(), public, a.clone()]);
    settle(&mut watch, &cx, "graph").await;
    assert!(watch.feed.as_ref().unwrap().discovery.is_empty());
    assert_eq!(watch.linked_updates(), [a.id, b.id]);
    settle(&mut watch, &cx, "vector").await;
    assert_eq!(watch.feed.as_ref().unwrap().discovery.len(), 1);
    publish(&mut cx, vec![]);
    assert!(watch.mark(&cx, false, 0).is_err());
    settle(&mut watch, &cx, "vector").await;
    assert!(watch.linked_updates().is_empty());
    assert!(watch.feed.as_ref().unwrap().discovery.is_empty());
    cx.note_catalog = None;
    watch.sync(&cx, &ctx, "vector");
    assert!(!watch.ready());
    Ok(())
}
