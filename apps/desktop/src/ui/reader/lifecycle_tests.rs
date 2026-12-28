//! Drive the native open, preparation and consent paths. Stop at the permit boundary:
//! these tests exercise delivery to the reader without ever connecting to a provider.
use super::*;
use crate::flow::models::{self, ModelRoute, Operation, Outcome};
use rd_core::{ProviderKind, Purpose};
use rd_models::Provider;
use rd_platform::Permit;
use rd_reader::TranslationJob;
use tokio_util::sync::CancellationToken;

async fn reviewing(root: &Path) -> anyhow::Result<(Panel, Desk, Context)> {
    let path = root.join("paper.pdf");
    std::fs::write(&path, xtask::fixtures::paper_pdf())?;
    let store = rd_store::Store::open(&root.join("data"))?;
    let mut cx = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    let Outcome::Ready(engine) = models::run(
        None, Operation::Load(store), CancellationToken::new(), |_| {},
    ).await? else { panic!("model settings unavailable") };
    let mut provider = Provider::remote(ProviderKind::LocalEndpoint, "Reader", "http://127.0.0.1:8080/v1")?;
    let route = ModelRoute { provider_id: provider.id, model_id: "reader".into() };
    provider.models.push(route.model_id.clone());
    for op in [Operation::Save(provider), Operation::Select(Purpose::Translate, None, Some(route))] {
        models::run(Some(engine.clone()), op, CancellationToken::new(), |_| {}).await?;
    }
    cx.engine = Some(engine);
    let ctx = Context::default();
    let mut panel = Panel::default();
    let link = Link::new(&panel.tx, &ctx, panel.generation);
    link.job(&cx).open(cx.store.clone(), Open {
        expected: Some(Revision::file(&path)?), path, page: Some(1), boxes: vec![],
    }, None);
    let Event::Opened(book) = panel.rx.recv().await.unwrap().result? else { panic!("missing PDF") };
    let mut screen = Screen::new(*book, link, &cx);
    screen.translate_document(&mut cx, false);
    while screen.busy.as_ref().unwrap().review.is_none() {
        let msg = panel.rx.recv().await.unwrap();
        screen.event(&mut cx, msg.scope.task_id, Ok(msg.result?));
    }
    panel.active = Some(screen);
    Ok((panel, cx, ctx))
}

fn approve(panel: &mut Panel, cx: &Desk) -> Result<(Job, Permit)> {
    let activity = panel.active.as_mut().unwrap().busy.as_mut().unwrap();
    let (id, review) = activity.review.as_ref().unwrap();
    let count = review.count();
    let permit = cx.gate.decide(*id, Decision::Approve)?.unwrap();
    let approved = activity.begin_approved().unwrap();
    assert_eq!(approved.count(), count);
    Ok((activity.job.clone(), permit))
}

fn deliver(panel: &Panel, job: &Job, result: Result<Event>) {
    assert!(panel.tx.try_send(Message {
        scope: job.scope.clone(), generation: job.generation, result,
    }).is_ok());
}

#[tokio::test]
async fn navigation_keeps_the_approved_job_and_close_revokes_only_that_version() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-reader-park-").tempdir()?;
    let (mut panel, mut cx, ctx) = reviewing(dir.path()).await?;
    let (job, permit) = approve(&mut panel, &cx)?;
    let screen = panel.active.as_ref().unwrap();
    let file = screen.book.file.clone();
    let sha = file.doc.sha;
    let layout = file.worker.layout(sha, 1)?;
    let block = layout.blocks.iter().find(|b| b.text.contains("32 vectors")).unwrap();
    let item = TranslationJob::new(block, 1, screen.route.as_ref().unwrap(), &screen.book.terms);
    let cached = item.finish(&item.request.text.replace("vectors", "个向量"));
    let flagged = item.finish("向量");
    assert!(cached.complete() && !flagged.complete());
    panel.suspend(&mut cx);
    assert!(panel.active.is_none() && panel.background_status().is_some());
    assert!(!job.cancel.is_cancelled() && !permit.cancellation_token().is_cancelled());
    // The normal file writer enqueues a record only after the store accepts it.
    job.correct(file.clone(), cached.clone());
    let committed = panel.rx.recv().await.unwrap();
    assert!(panel.tx.try_send(committed).is_ok());
    deliver(&panel, &job, Ok(Event::Translated(cached.clone())));
    let mut stale = job.clone();
    stale.scope.task_id = TaskId::new();
    deliver(&panel, &stale, Ok(Event::Translated(flagged.clone())));
    stale.scope = job.scope.clone();
    stale.generation += 1;
    deliver(&panel, &stale, Err(DeskError::Cancelled));
    let mut stale_route = flagged;
    stale_route.key.route.revision += 1;
    deliver(&panel, &job, Ok(Event::Translated(stale_route)));
    panel.tick(&ctx, &mut cx);
    assert!(panel.background_status().unwrap().contains("1/"));
    panel.receive(Intent::OpenPdf {
        path: dir.path().join("other.pdf"), sha: None, page: None, boxes: vec![],
    }, &mut cx);
    let reopen = || Intent::OpenPdf {
        path: file.path.clone(), sha: Some(sha), page: Some(2), boxes: vec![],
    };
    panel.receive(reopen(), &mut cx);
    panel.receive(reopen(), &mut cx);
    let resumed = panel.active.as_ref().unwrap();
    assert_eq!(resumed.book.session.view.page, 2);
    assert_eq!(resumed.book.cache.history().len(), 1);
    let running = resumed.busy.as_ref().unwrap();
    assert_eq!(running.job.scope.task_id, job.scope.task_id);
    assert!(running.review.is_none() && panel.background_status().is_none());
    assert_eq!(running.progress.unwrap().done, 1);
    panel.suspend(&mut cx);
    panel.close_pdf(&file.path, Some(Revision::of(b"another edition")), &mut cx);
    assert!(!job.cancel.is_cancelled());
    panel.close_pdf(&file.path, None, &mut cx);
    assert!(job.cancel.is_cancelled() && permit.cancellation_token().is_cancelled());
    assert!(panel.background_status().is_none());
    cx.status_line.clear();
    deliver(&panel, &job, Ok(Event::Done("late".into())));
    panel.tick(&ctx, &mut cx);
    assert!(cx.status_line.is_empty());
    let (tx, mut rx) = mpsc::channel(1);
    Job::new(&cx, &ctx, tx, 1).open(cx.store.clone(), Open {
        path: file.path, expected: Some(sha), page: None, boxes: vec![],
    }, None);
    let Event::Opened(book) = rx.recv().await.unwrap().result? else { panic!("missing PDF") };
    assert_eq!(book.cache.history()[0].id, cached.id);
    Ok(())
}

#[tokio::test]
async fn leaving_a_pending_review_never_authorizes_it() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-reader-review-").tempdir()?;
    let (mut panel, mut cx, _) = reviewing(dir.path()).await?;
    let activity = panel.active.as_ref().unwrap().busy.as_ref().unwrap();
    let id = activity.review.as_ref().unwrap().0;
    panel.suspend(&mut cx);
    assert!(panel.background_status().is_none());
    assert!(cx.gate.decide(id, Decision::Approve).is_err());
    Ok(())
}

#[tokio::test]
async fn current_worker_cancellation_releases_the_reader_and_late_errors_do_not_replace_it() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-reader-cancel-").tempdir()?;
    let (mut panel, mut cx, ctx) = reviewing(dir.path()).await?;
    let (job, permit) = approve(&mut panel, &cx)?;
    deliver(&panel, &job, Err(DeskError::Cancelled));
    panel.tick(&ctx, &mut cx);
    let screen = panel.active.as_ref().unwrap();
    assert!(screen.busy.is_none() && permit.cancellation_token().is_cancelled());
    let cancelled = screen.notice.clone();
    assert!(!cancelled.is_empty());
    deliver(&panel, &job, Err(DeskError::Unavailable("late".into())));
    panel.tick(&ctx, &mut cx);
    assert_eq!(panel.active.as_ref().unwrap().notice, cancelled);
    Ok(())
}

#[tokio::test]
async fn hidden_terminal_events_and_route_changes_leave_no_lingering_work() -> anyhow::Result<()> {
    for reason in ["done", "failed", "cancelled", "route", "context", "quit"] {
        let dir = tempfile::Builder::new().prefix("rd-reader-terminal-").tempdir()?;
        let (mut panel, mut cx, ctx) = reviewing(dir.path()).await?;
        let (job, permit) = approve(&mut panel, &cx)?;
        panel.suspend(&mut cx);
        cx.status_line.clear();
        match reason {
            "done" => deliver(&panel, &job, Ok(Event::Done("saved".into()))),
            "failed" => deliver(&panel, &job, Err(DeskError::Unavailable("offline".into()))),
            "cancelled" => deliver(&panel, &job, Err(DeskError::Cancelled)),
            "route" => cx.engine = None,
            "context" => {
                cx.project_id = rd_core::ProjectId::new();
                panel.receive(Intent::Changed, &mut cx);
            }
            "quit" => panel.deactivate(&mut cx),
            _ => unreachable!(),
        }
        panel.tick(&ctx, &mut cx);
        assert!(panel.background_status().is_none(), "{reason}");
        if reason != "done" {
            assert!(job.cancel.is_cancelled() && permit.cancellation_token().is_cancelled(), "{reason}");
        }
        if !matches!(reason, "context" | "quit") {
            assert!(!cx.status_line.is_empty(), "{reason}");
        }
    }
    Ok(())
}
