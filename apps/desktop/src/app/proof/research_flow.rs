//! Offscreen proof scenes for Warm Start creation, folder icons, the Harness standing
//! protocol editor, and the Agent research trajectory with human stage intervention.
use super::*;
use crate::flow::research::standing::{EnvPolicy, StandingProtocol};
use crate::flow::research::trajectory::{Ledger, OutcomePayload, SteerMode};
use crate::flow::research::warm_start::{ManualDraft, Plan, Session as WarmSession};
use crate::flow::research::{Project, Record};
use rd_research::{Goal, ResearchEvent, TaskState};

fn ensure(h: &Harness, condition: bool, what: &str) {
    assert!(
        condition,
        "research-flow proof: {what}; visible: {:?}",
        h.labels()
    );
}

pub(super) async fn create_managed_project(
    h: &mut Harness,
    name: &str,
) -> anyhow::Result<rd_core::ProjectId> {
    let scope = h.app.cx.scope();
    h.app.cx.emit(crate::desk::Intent::ProposeProject {
        scope,
        name: name.to_owned(),
        question: String::new(),
    });
    h.wait("Proposed by assistant")?;
    h.click_exact("Create project")?;
    h.wait("Warm Start")?;
    h.app
        .cx
        .projects
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.id)
        .ok_or_else(|| anyhow::anyhow!("project {name} was not created"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn warm_start_form_icons_and_standing_harness_protocol() -> anyhow::Result<()> {
    rd_core::Language::English.activate();
    let mut h = Harness::new(false, 1440, 920, false)?;
    h.settle();

    // Form via real assistant proposal intent, with no Research Question field.
    let scope = h.app.cx.scope();
    h.app.cx.emit(crate::desk::Intent::ProposeProject {
        scope,
        name: "Graph Vector Study".into(),
        question: String::new(),
    });
    h.wait("Proposed by assistant")?;
    ensure(
        &h,
        h.seen("Warm Start"),
        "Warm Start card missing on New project form",
    );
    ensure(
        &h,
        !h.seen("Research question (optional)"),
        "Research question field still rendered",
    );
    h.settle();
    h.save("warm-start-new-project-form-icons")?;

    h.click_exact("Create project")?;
    h.wait("Warm Start")?;
    h.settle();
    h.save("warm-start-guide-in-project-chat")?;

    // Open the Harness standing protocol editor through its chip and select the
    // local-verify -> remote-formal preset. Selection persists immediately.
    h.click("Research Context (Harness)")?;
    h.wait("Research Context for this project")?;
    h.click("Local verify → remote formal")?;
    for (hint, value) in [
        (
            "e.g. Local: 16C",
            "Local: smoke tests only. Full runs: research cluster.",
        ),
        (
            "e.g. k=10",
            "k=10, M=16, efConstruction=200. Change only efSearch.",
        ),
        (
            "e.g. Fixed SIFT1M",
            "SIFT1M. Freeze the query split before comparing runs.",
        ),
        (
            "e.g. recall@10",
            "Recall@10 at fixed latency. Report mean and SD for seeds 0, 1, 2.",
        ),
    ] {
        h.click(hint)?;
        h.input(value);
        h.wait(value)?;
    }
    h.click("Fixed parameters (apply")?;
    h.frame(vec![egui::Event::PointerGone]);
    let saved = StandingProtocol::load(&h.app.cx.store, &h.app.cx.key());
    ensure(
        &h,
        saved.fixed_params.contains("M=16") && saved.metrics_protocol.contains("seeds 0, 1, 2"),
        "editing a second protocol field discarded an earlier constraint",
    );
    ensure(
        &h,
        saved.env_policy == EnvPolicy::LocalThenRemote,
        "standing preset was not persisted",
    );
    h.save("harness-standing-protocol-editor")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn agent_trajectory_failed_point_and_human_steer() -> anyhow::Result<()> {
    rd_core::Language::English.activate();
    let mut h = Harness::new(false, 1440, 1160, false)?;
    h.settle();
    let pid = create_managed_project(&mut h, "Graph Rerank Study").await?;
    let scope_key = h.app.cx.key();

    // Warm Start milestone already applied (succeeded point on trajectory).
    let plan = Plan::from_manual(&ManualDraft {
        problem: "Improve two-stage ANN recall under fixed latency budget".into(),
        scenario: "Local smoke verification only; formal runs on remote cluster".into(),
        metric: "recall@10 (higher is better)".into(),
        baselines: "HNSW | strong graph baseline\nIVF-PQ | classical quantized baseline".into(),
        datasets: "SIFT1M | 1M vectors benchmark\nGIST1M | higher-dimensional stress test".into(),
        stack: "Rust + rd-lab".into(),
        strategy: "Modular evaluator reusing HNSW baseline".into(),
        modules: "index, search, rerank, eval".into(),
        evaluator: "CLI JSONL stdout with step and recall fields, fixed seed".into(),
        milestone: "Reproduce HNSW baseline locally on 50k subset".into(),
    })
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    WarmSession {
        active: false,
        applied: true,
        expanded: false,
        plan: Some(plan),
        ..Default::default()
    }
    .save(&h.app.cx.store, &scope_key);

    // A real failed research task persisted in the project's task journal.
    let mut record = Record::new(
        2,
        pid,
        Goal::Improve,
        "Compare HNSW ef=200 vs ef=400 on rerank recall".into(),
    );
    record.task.apply(ResearchEvent::Failed)?;
    assert_eq!(record.task.state, TaskState::Failed);
    record.note =
        "Run exited with code 1 (non-zero exit). Numbers printed before crash are invalid.".into();
    let task_id = record.task.id;
    let key = format!("task:{task_id}");
    let table_scope = format!("{scope_key}/research");
    h.app.cx.store.put(
        rd_store::Table::Task,
        &table_scope,
        &record.task.id.to_string(),
        &record,
    )?;

    let mut ledger = Ledger::default();
    let iid = ledger
        .record_intervention(
            &key,
            SteerMode::Retry,
            "Stop tuning ef blindly; fix ef=200 and M=16 and verify dataset split hash first.",
        )
        .map_err(|e| anyhow::anyhow!(e))?;
    ledger.attach_analysis(
        &key,
        &OutcomePayload {
            analysis: "The run aborted locally with non-zero exit before recall extraction, and changed M together with ef. Two variables moved at once, so recall cannot be attributed to ef.".into(),
            next_step: "Fix M=16 and efConstruction=200, declare split checksum, run a 10k local smoke check with exit code 0 before any remote formal run.".into(),
            verdict: "Failed".into(),
            hypothesis: "Controlled single-variable runs isolate the recall gain from M changes".into(),
            criterion: "Exit code 0 and recall@10 reported for identical query split".into(),
        },
        "Research model (recorded turn)",
    );
    ledger.complete_intervention(&key, iid, "Revised local smoke protocol fixed M=16, efConstruction=200 and declared the dataset split hash. Ready for your next approval.");
    ledger.save(&h.app.cx.store, &scope_key);

    // Reload project panel through the real Changed broadcast, then open Trajectory tab.
    h.app.cx.emit(crate::desk::Intent::Changed);
    h.settle();
    h.app.cx.emit(crate::desk::Intent::Navigate(
        crate::ui::shell::Section::Projects,
    ));
    h.settle();
    h.click("Research trajectory")?;
    h.wait("Agent research trajectory")?;
    h.settle();
    ensure(
        &h,
        h.seen("Cause analysis (why it succeeded or failed)"),
        "cause analysis section missing on failed point",
    );
    ensure(
        &h,
        h.seen("Stage intervention · guide the AI from here"),
        "stage intervention console missing",
    );
    h.save("agent-trajectory-failed-point-steer")?;
    let _ = Project::default();
    Ok(())
}

/// A paper arrives first, then a competing solution and a pending lab handoff.
/// All project metadata lives in the harness's temporary profile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "offscreen project overview with the public library (RD_PUBLIC_REVIEW, RD_UI_PROOF)"]
async fn decision_overview_from_one_paper_to_lab_review() -> anyhow::Result<()> {
    use crate::desk::Intent;
    use crate::flow::research::versions::{self, Status, Update};
    use crate::ui::shell::Section;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let mut h = Harness::new(true, 1440, 900, false)?;
    super::evidence::wait_loaded_catalog(&mut h)?;
    let pid = create_managed_project(&mut h, "Graph search").await?;
    super::evidence::wait_loaded_catalog(&mut h)?;
    let paper = h
        .app
        .cx
        .papers
        .iter()
        .find(|paper| {
            paper.pdf.is_some()
                && paper
                    .title
                    .to_lowercase()
                    .contains("hierarchical navigable")
        })
        .ok_or_else(|| anyhow::anyhow!("HNSW missing from public catalog"))?
        .id;
    h.app.cx.emit(Intent::LinkPapers(vec![paper]));
    let deadline = Instant::now() + Duration::from_secs(15);
    while !h
        .app
        .cx
        .papers
        .iter()
        .any(|p| p.id == paper && p.projects.contains(&pid))
    {
        anyhow::ensure!(Instant::now() < deadline, "project link did not persist");
        h.settle();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.wait("Overview")?;
    h.click_exact("Overview")?;
    h.wait("Discuss updates")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("project-one-paper")?;
    ensure(
        &h,
        h.seen_fully("Discuss updates") && h.seen_fully("Research trail"),
        "the linked paper's next action and progress must coexist",
    );
    ensure(
        &h,
        !h.seen_exact("Not set"),
        "absent solutions displayed as placeholders",
    );
    h.resize(720, 600);
    h.save("project-one-paper-narrow")?;
    ensure(
        &h,
        h.seen_fully("Discuss updates"),
        "compact view hid the next action",
    );
    h.resize(1440, 900);

    let Update::Loaded(mut history) = versions::load(&h.app.cx, &h.ctx).await?? else {
        anyhow::bail!("empty project history could not be loaded");
    };
    for (status, label) in [
        (Status::Baseline, "HNSW with a fixed search budget"),
        (Status::Proposed, "Rerank the top 50 candidates"),
        (Status::Exploring, "Adapt the budget to each query"),
    ] {
        let parents = history.nodes().first().map(|n| n.id).into_iter().collect();
        let mut plan = versions::Plan::new(status, parents);
        plan.message = label.into();
        plan.motivation = "Compare recall at the same latency budget.".into();
        let Update::Saved(next) =
            versions::append(&h.app.cx, &h.ctx, Arc::new(history), plan).await??
        else {
            anyhow::bail!("solution branch was not saved");
        };
        history = next;
    }
    let adopted = history.nodes()[1].id;
    let Update::Adopted(_) =
        versions::adopt(&h.app.cx, &h.ctx, Arc::new(history), adopted).await??
    else {
        anyhow::bail!("working branch was not adopted");
    };
    let subject = "Check recall at a fixed latency budget";
    let mut handoff = Record::new(1, pid, Goal::Improve, subject.into());
    for event in [
        ResearchEvent::Prepared,
        ResearchEvent::Approve,
        ResearchEvent::Response { proposed: true },
        ResearchEvent::HandedOff,
    ] {
        handoff.task.apply(event)?;
    }
    h.app.cx.store.put(
        rd_store::Table::Task,
        &format!("{}/research", h.app.cx.key()),
        &handoff.task.id.to_string(),
        &handoff,
    )?;
    h.app.cx.emit(Intent::Changed);
    h.settle();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !h
        .app
        .cx
        .papers
        .iter()
        .any(|p| p.id == paper && p.projects.contains(&pid))
    {
        anyhow::ensure!(
            Instant::now() < deadline,
            "project link disappeared after reload"
        );
        h.settle();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.app.cx.emit(Intent::Navigate(Section::Projects));
    h.wait("Overview")?;
    h.click_exact("Overview")?;
    h.wait("Review task")?;
    h.wait("Rerank the top 50")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("project-decision")?;
    ensure(
        &h,
        h.seen_fully(subject),
        "pending task not identified on the overview",
    );
    h.click_exact("Review task")?;
    h.wait("Waiting for run evidence")?;
    ensure(
        &h,
        h.app.cx.section == Section::Projects && h.seen(subject),
        "review did not open the pending task in this project",
    );
    Ok(())
}
