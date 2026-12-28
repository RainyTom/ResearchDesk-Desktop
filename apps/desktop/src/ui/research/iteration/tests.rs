use super::*;
use rd_core::{RelPath, Revision, RootId, Stream};
use rd_lab::{Direction, Experiment, MetricSpec, RunOutput, RunSpec, extract_metrics};
use rd_store::{Store, Table};
use std::{fs, path::PathBuf, time::Duration};
use tokio::runtime::Handle;

// Archive fixtures: real input and source manifests, parsed log bytes, no launch permits.
fn fixture() -> anyhow::Result<(tempfile::TempDir, Desk, Run)> {
    let dir = tempfile::Builder::new().prefix("rd-result-").tempdir()?;
    let store = Store::open(&dir.path().join("app"))?;
    let mut cx = Desk::new(store, Handle::current())?;
    let project = cx.add_project("results".into());
    cx.change_project(project);
    let root = dir.path().join("code");
    fs::create_dir(&root)?;
    fs::write(root.join("eval.rs"), "fn main() {}")?;
    fs::write(root.join("arm.txt"), "control")?;
    let data = dir.path().join("inputs.txt");
    fs::write(&data, "input")?;
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe");
    let mut metric = MetricSpec::new("score", "points", Direction::Higher);
    metric.step = Some("step".into());
    let mut spec = RunSpec::new(exe, metric);
    spec.name = "private-protocol".into();
    spec.constraints = "single worker".into();
    spec.data_scope = "one input".into();
    spec.inputs.push(data);
    spec.evaluator = Some(RelPath::new("eval.rs")?);
    spec.variable = Some(RelPath::new("arm.txt")?);
    let run = Run::prepare(Experiment::baseline(project, RootId::new(), &root, "private goal", spec)?)?;
    Ok((dir, cx, run))
}

fn archive(cx: &Desk, mut run: Run, value: u32) -> anyhow::Result<Arc<Run>> {
    // The final step is not the last physical row.
    let log = format!("{{\"step\":2,\"score\":{value}}}\n{{\"step\":1,\"score\":0}}\n");
    let dir = run.directory(&cx.store.root().join("runs"));
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("stdout.log"), &log)?;
    run.status = RunStatus::Succeeded;
    run.exit_code = Some(0);
    run.stdout = Some(Revision::of(log.as_bytes()));
    run.observations = extract_metrics(&RunOutput {
        id: run.id, stream: Stream::Stdout, bytes: log.as_bytes(), truncated: false,
    }, &run.experiment.protocol.metric)?;
    cx.store.put(Table::Run, &cx.key(), &run.id.to_string(), &run)?;
    Ok(Arc::new(run))
}

async fn settle(iter: &mut Iteration, cx: &Desk) -> Option<Next> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let next = if iter.armed() { iter.pending(cx) } else { iter.finish(cx) };
            if next.is_some() || iter.check.is_none() { return next; }
            tokio::task::yield_now().await;
        }
    }).await.expect("bounded source check did not finish")
}

#[tokio::test]
async fn one_follow_waits_for_all_seeds_resumes_once_and_does_not_publish_logs() -> anyhow::Result<()> {
    let (_dir, cx, run) = fixture()?;
    let mut iter = Iteration::default();
    iter.observe(&cx, &[Arc::new(run.clone())], Some((0, 2, false)));
    iter.follow_once(&egui::Context::default());
    assert!(iter.armed());
    let mut second = run.clone();
    second.id = RunId::new();
    second.created_ms += 1;
    second.experiment.protocol.seed = 1;
    let first = archive(&cx, run, 47)?;
    iter.observe(&cx, std::slice::from_ref(&first), Some((1, 2, true)));
    assert!(iter.pending(&cx).is_none());
    assert!(iter.check.is_none());
    iter.pause();
    let last = archive(&cx, second, 91)?;
    iter.observe(&cx, &[last.clone(), first.clone()], None);
    assert!(!iter.armed());
    assert!(iter.pending(&cx).is_none());
    iter.resume();
    let Some(Next::Review { query, sources }) = settle(&mut iter, &cx).await else { panic!("missing review") };
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source, last.observations[0].source);
    assert_eq!(sources[0].excerpt, r#"{"step":2,"score":91}"#);
    assert!(sources[0].verified);
    assert!(!query.contains("91") && !query.contains("private") && !query.contains("score\""));
    assert!(cx.store.list::<Evidence>(Table::Evidence, &cx.key())?.is_empty());
    iter.observe(&cx, &[last, first], None);
    iter.resume();
    assert!(!iter.armed());
    assert!(iter.pending(&cx).is_none());
    Ok(())
}

#[tokio::test]
async fn historical_foreign_cancelled_and_switched_results_cannot_spend_opt_in() -> anyhow::Result<()> {
    let (_dir, mut cx, run) = fixture()?;
    let mut iter = Iteration::default();
    let ctx = egui::Context::default();
    iter.observe(&cx, &[], None);
    iter.follow_once(&ctx);
    let mut old = run.clone();
    old.created_ms = 1;
    old.id = RunId::new();
    let old = archive(&cx, old, 50)?;
    let mut foreign = run.clone();
    foreign.experiment.project_id = ProjectId::new();
    iter.observe(&cx, &[Arc::new(foreign), old], None);
    assert!(iter.pending(&cx).is_none());
    assert!(iter.armed() && iter.check.is_none());
    iter.observe(&cx, &[Arc::new(run.clone())], None);
    iter.stop();
    let result = archive(&cx, run, 50)?;
    iter.observe(&cx, std::slice::from_ref(&result), None);
    assert!(iter.pending(&cx).is_none() && !iter.armed());
    iter.follow_once(&ctx);
    assert!(iter.pending(&cx).is_none() && iter.check.is_none());
    let other = cx.add_project("other".into());
    cx.change_project(other);
    assert!(iter.pending(&cx).is_none());
    iter.observe(&cx, &[result], None);
    assert!(!iter.armed() && iter.assessment.is_none());
    Ok(())
}

#[tokio::test]
async fn stopped_series_and_superseded_pending_review_do_not_fall_through_to_the_next_run() -> anyhow::Result<()> {
    let (_dir, cx, run) = fixture()?;
    let ctx = egui::Context::default();
    let mut iter = Iteration::default();
    let queued = Arc::new(run.clone());
    iter.observe(&cx, std::slice::from_ref(&queued), Some((0, 2, false)));
    iter.follow_once(&ctx);
    let first = archive(&cx, run.clone(), 63)?;
    iter.observe(&cx, std::slice::from_ref(&first), None);
    assert!(!iter.armed() && iter.pending(&cx).is_none());

    iter.observe(&cx, &[queued], None);
    iter.follow_once(&ctx);
    iter.pause();
    iter.observe(&cx, std::slice::from_ref(&first), None);
    let mut unrelated = run;
    unrelated.id = RunId::new();
    unrelated.created_ms += 1;
    unrelated.experiment.id = rd_core::ExperimentId::new();
    iter.observe(&cx, &[Arc::new(unrelated), first], None);
    iter.resume();
    assert!(!iter.armed() && iter.pending(&cx).is_none());
    Ok(())
}
#[tokio::test]
async fn failed_drift_and_repeated_runs_never_seed_a_result_review() -> anyhow::Result<()> {
    let (_dir, cx, run) = fixture()?;
    let base = archive(&cx, run.clone(), 48)?;
    let mut retry = run;
    retry.created_ms += 1;
    retry.id = RunId::new();
    retry.experiment.id = rd_core::ExperimentId::new();
    let result = archive(&cx, retry.clone(), 48)?;
    for expected in [Verdict::Failed, Verdict::Incomparable, Verdict::Repeated] {
        let mut iter = Iteration::default();
        iter.observe(&cx, &[Arc::new(retry.clone()), base.clone()], None);
        iter.follow_once(&egui::Context::default());
        let mut terminal = result.clone();
        match expected {
            Verdict::Failed => Arc::make_mut(&mut terminal).status = RunStatus::Failed,
            Verdict::Incomparable => Arc::make_mut(&mut terminal).drift.push("data".into()),
            _ => (),
        }
        iter.observe(&cx, &[terminal, base.clone()], None);
        assert_eq!(iter.assessment.as_ref().unwrap().kind, expected);
        assert!(iter.pending(&cx).is_none() && !iter.armed() && iter.check.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn missing_earlier_seed_blocks_overview_and_invalidates_a_cached_comparison_on_review() -> anyhow::Result<()> {
    let (_dir, cx, run) = fixture()?;
    let seed = |mut run: Run| {
        run.id = RunId::new();
        run.created_ms += 1;
        run.experiment.protocol.seed = 1;
        run
    };
    let parent = archive(&cx, run.clone(), 50)?;
    let other_parent = archive(&cx, seed(run), 51)?;
    fs::write(parent.experiment.source_manifest.selection.root.join("arm.txt"), "candidate")?;
    let mut child = Run::prepare(parent.experiment.branch("next", parent.experiment.protocol.clone())?)?;
    child.created_ms = other_parent.created_ms + 1;
    let first = archive(&cx, child.clone(), 70)?;
    let last = archive(&cx, seed(child), 71)?;
    let removed = first.directory(&cx.store.root().join("runs")).join("stdout.log");
    let runs = [last, first, other_parent, parent];
    let ctx = egui::Context::default();
    let mut iter = Iteration::default();
    assert!(iter.observe(&cx, &runs, None));
    assert!(!iter.measured() && iter.branch(false).is_none() && iter.check.is_none());
    iter.start(&cx, &ctx, Purpose::Inspect);
    assert!(settle(&mut iter, &cx).await.is_none());
    assert!(iter.measured() && iter.branch(false).is_some());
    assert!(!iter.observe(&cx, &runs, None));
    fs::remove_file(removed)?;
    iter.start(&cx, &ctx, Purpose::Review);
    assert!(settle(&mut iter, &cx).await.is_none());
    assert!(!iter.measured() && iter.branch(false).is_none());
    assert!(matches!(iter.issue, Some(Issue::Log)));

    let mut reopened = Iteration::default();
    reopened.observe(&cx, &runs, None);
    reopened.start(&cx, &ctx, Purpose::Inspect);
    assert!(settle(&mut reopened, &cx).await.is_none());
    assert!(!reopened.measured() && reopened.branch(false).is_none());
    assert!(matches!(reopened.issue, Some(Issue::Log)));
    assert!(iter.observe(&cx, &runs, Some((1, 2, true))));
    Ok(())
}
#[tokio::test]
async fn regression_branches_from_parent_and_writing_requires_selected_exact_untampered_rows() -> anyhow::Result<()> {
    let (_dir, mut cx, run) = fixture()?;
    let base = archive(&cx, run, 91)?;
    fs::write(base.experiment.source_manifest.selection.root.join("arm.txt"), "candidate")?;
    let mut child = Run::prepare(base.experiment.branch("candidate", base.experiment.protocol.clone())?)?;
    child.created_ms = base.created_ms + 1;
    let last = archive(&cx, child, 47)?;
    let mut iter = Iteration::default();
    iter.observe(&cx, &[last.clone(), base.clone()], None);
    let ctx = egui::Context::default();
    iter.start(&cx, &ctx, Purpose::Inspect);
    assert!(settle(&mut iter, &cx).await.is_none());
    let Some(Next::Improve { parent, .. }) = iter.branch(true) else { panic!("no rollback branch") };
    assert_eq!(parent, base.id);
    iter.start(&cx, &ctx, Purpose::Review);
    let Some(Next::Review { sources, .. }) = settle(&mut iter, &cx).await else { panic!("no pair") };
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0].source, base.observations[0].source);
    assert_eq!(sources[1].source, last.observations[0].source);
    cx.remember(sources[1].clone());
    iter.start(&cx, &ctx, Purpose::Write);
    assert!(iter.check.is_none());
    iter.selected[1] = Some(sources[1].id);
    cx.evidence[0].source = last.observations[1].source.clone();
    iter.start(&cx, &ctx, Purpose::Write);
    assert!(iter.check.is_none());
    cx.evidence[0] = sources[1].clone();
    iter.start(&cx, &ctx, Purpose::Inspect);
    assert!(settle(&mut iter, &cx).await.is_none());
    iter.start(&cx, &ctx, Purpose::Write);
    let Some(Next::Write(rows)) = settle(&mut iter, &cx).await else { panic!("no verified row") };
    assert_eq!(rows, sources[1..]);
    fs::write(last.directory(&cx.store.root().join("runs")).join("stdout.log"), "changed")?;
    iter.start(&cx, &ctx, Purpose::Write);
    assert!(settle(&mut iter, &cx).await.is_none());
    Ok(())
}
