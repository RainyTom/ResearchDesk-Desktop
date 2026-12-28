use super::*;
use crate::flow::lab::{Binding, Form, Mode, ProgramFields, Work};
use rd_core::RunId;
use rd_lab::{Run, RunStatus};
use rd_platform::Gate;
use rd_store::{Store, Table};
use std::{env, fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::{runtime::Handle, time::{sleep, timeout}};

struct Fixture {
    panel: Panel,
    cx: Desk,
    binding: Binding,
    input: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::Builder::new().prefix("rd-series-").tempdir()?;
        let root = temp.path().join("trial code");
        fs::create_dir(&root)?;
        fs::write(root.join("eval.rs"), "// fixed evaluator")?;
        fs::write(root.join("arm.rs"), "// first arm")?;
        let input = temp.path().join("dataset.txt");
        fs::write(&input, "original")?;
        let store = Store::open(&temp.path().join("data"))?;
        let mut cx = Desk::new(store, Handle::current())?;
        let id = cx.add_project("seed comparison".into());
        cx.change_project(id);
        let binding = Binding::selected(root);
        Work::new(&cx)?.bind(binding.clone(), &Default::default())?;
        let mut panel = Panel::default();
        panel.state.active = Some(binding.id);
        panel.state.roots.push(binding.clone());
        panel.state.work = Some(Work::new(&cx)?);
        panel.state.experiments.edit(Form {
            hypothesis: "measure score".into(),
            name: "fixed evaluation".into(),
            data_scope: "one sample".into(),
            constraints: "single worker".into(),
            metric: "score".into(),
            unit: "points".into(),
            evaluator: "eval.rs".into(),
            variable: "arm.rs".into(),
            inputs: input.display().to_string(),
            program: ProgramFields {
                exe: env::current_exe()?.display().to_string(),
                args: vec!["trial_child_records_approved_seed".into(), "--nocapture".into()],
            },
            env: "TRIAL_CHILD=measure".into(),
            seed: 9,
            more_seeds: "3".into(),
            timeout_s: 10,
            ..Form::default()
        });
        Ok(Self { panel, cx, binding, input, _temp: temp })
    }

    async fn until(&mut self, done: impl Fn(&Panel) -> bool) {
        let ctx = egui::Context::default();
        timeout(Duration::from_secs(15), async {
            loop {
                self.panel.tick(&ctx, &mut self.cx);
                if done(&self.panel) { break; }
                sleep(Duration::from_millis(2)).await;
            }
        }).await.expect("trial pipeline did not settle");
    }

    async fn preview(&mut self) {
        let form = self.panel.state.experiments.form.clone();
        let binding = self.binding.clone();
        self.panel.state.request(&self.panel.jobs, &self.cx, move |w| w.preview(binding, form));
        self.until(|p| !p.state.waiting.pending()).await;
        assert!(self.panel.state.trial_review.is_some(), "{}", self.panel.state.notice);
    }

    fn decide(&mut self, decision: Decision) {
        self.panel.state.decide_trials(&mut self.panel.jobs, &mut self.cx, decision);
    }

    fn no_launch(&self) -> Result<()> {
        assert!(!self.panel.busy());
        assert!(self.panel.research_runs().is_empty());
        assert!(self.cx.store.list::<Run>(Table::Run, &self.cx.key())?.is_empty());
        assert!(!self.binding.path.join("started.log").exists());
        Ok(())
    }
}

#[test]
fn trial_child_records_approved_seed() {
    use std::io::Write;
    let Ok(mode) = env::var("TRIAL_CHILD") else { return };
    let seed = env::var("RD_SEED").unwrap().parse::<u32>().unwrap();
    let id = env::var("RD_RUN_ID").unwrap().parse::<RunId>().unwrap();
    let output = PathBuf::from(env::var_os("RD_OUTPUT_DIR").unwrap());
    assert!(output.ends_with(PathBuf::from(id.to_string()).join("artifacts")));
    let mut file = fs::OpenOptions::new().create(true).append(true).open("started.log").unwrap();
    writeln!(file, "{seed}").unwrap();
    if mode == "fail" { std::process::exit(7); }
    if mode == "ambiguous" {
        println!("\n{{\"step\":1,\"score\":1}}\n{{\"step\":1,\"score\":2}}");
    } else {
        println!("\n{{\"score\":{seed}}}");
    }
}

#[tokio::test]
async fn blank_schedule_stays_single_and_cancelled_preview_cannot_reappear() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut form = f.panel.state.experiments.form.clone();
    form.more_seeds.clear();
    let one = Work::new(&f.cx)?.preview(f.binding.clone(), form)?;
    assert!(matches!(one, Message::Preview(p) if matches!(p.effect, Effect::Run(_))));

    let work = Work::new(&f.cx)?;
    let task = work.scope.task_id;
    let form = f.panel.state.experiments.form.clone();
    f.panel.state.waiting.start(task);
    f.panel.state.revoke(&f.cx);
    let Message::Trials(plan) = work.preview(f.binding.clone(), form)? else {
        panic!("expected a finite series");
    };
    assert!(plan.stage(&mut f.panel.state.waiting, task, &f.cx).is_none());
    f.no_launch()
}

#[tokio::test]
async fn preview_rejection_expiry_and_partial_gate_eviction_never_launch() -> Result<()> {
    let mut f = Fixture::new()?;
    f.preview().await;
    f.no_launch()?;
    f.decide(Decision::Reject);
    f.no_launch()?;
    for (capacity, ttl) in [(1, Duration::from_secs(60)), (8, Duration::ZERO)] {
        f.cx.gate = Arc::new(Gate::with_roots_and_limits(f.cx.roots.clone(), capacity, ttl));
        f.preview().await;
        f.decide(Decision::Approve);
        f.no_launch()?;
    }
    Ok(())
}

fn draft(protocol: serde_json::Value) -> Result<Option<Box<rd_research::ExperimentDraft>>> {
    let context = rd_research::build_context(rd_core::ProjectId::new(), &[], "测量缓存延迟")?;
    let raw = serde_json::json!({
        "text":"待核对的缓存实验","sources":[],
        "action":{"type":"experiment","variable":"缓存","program":null,"argv":[],"protocol":protocol}
    });
    let answer = rd_research::parse_reply(&context, &raw.to_string())?;
    let Some(rd_research::Action::Experiment { protocol, .. }) = answer.action else {
        panic!("expected a draft");
    };
    Ok(protocol)
}

#[tokio::test]
async fn experiment_draft_handoff_only_prepares_reviewable_fields() -> Result<()> {
    let mut f = Fixture::new()?;
    f.panel.state.experiments.edit(Form::default());
    let protocol = draft(serde_json::json!({
        "name":"cache comparison","data_scope":"validation","constraints":"k=10",
        "metric":"latency","unit":"ms","direction":"lower","seeds":[7,0,5]
    }))?;
    f.panel.receive_proposal(&mut f.cx, "compare cache".into(), None, vec!["--json".into()], protocol)?;
    let form = &f.panel.state.experiments.form;
    assert_eq!(form.name, "cache comparison");
    assert_eq!(form.data_scope, "validation");
    assert_eq!(form.constraints, "k=10");
    assert_eq!(form.metric, "latency");
    assert_eq!(form.unit, "ms");
    assert!(matches!(form.direction, rd_lab::Direction::Lower));
    assert_eq!((form.seed, form.more_seeds.as_str()), (7, "0,5"));
    assert_eq!(form.program.args, ["--json"]);
    assert!(form.program.exe.is_empty() && form.build.is_empty());
    assert!(form.env.is_empty() && form.cwd.is_empty() && form.inputs.is_empty());
    assert!(form.extra.is_empty() && form.evaluator.is_empty() && form.variable.is_empty());
    assert!(f.panel.state.trial_review.is_none());
    assert!(Work::new(&f.cx)?.preview(f.binding.clone(), form.clone()).is_err());
    f.no_launch()?;

    f.panel.state.experiments.form.program.exe = env::current_exe()?.display().to_string();
    f.preview().await;
    let rows = f.panel.state.trial_review.as_ref().unwrap().plan().rows();
    assert_eq!(rows.iter().map(|r| r.run.experiment.protocol.seed).collect::<Vec<_>>(), [7, 0, 5]);
    f.decide(Decision::Reject);
    f.no_launch()
}

#[tokio::test]
async fn experiment_draft_omissions_require_review_or_a_real_parent() -> Result<()> {
    let f = Fixture::new()?;
    let mut source = f.panel.state.experiments.form.clone();
    source.more_seeds.clear();
    let (parent, _) = source.prepare(&Work::new(&f.cx)?, &f.binding)?;
    let parent = Arc::new(parent);
    let mut different = Form::suggested(
        "cache latency".into(), None, Vec::new(), draft(serde_json::json!({"metric":"latency"}))?,
    );
    different.choose_parent(parent.clone());
    assert!(different.unit.is_empty());
    assert!(different.draft.as_ref().unwrap().missing_direction);
    let protocol = draft(serde_json::json!({
        "name":"comparison","data_scope":"one sample","constraints":"single worker",
        "metric":"score","unit":"points"
    }))?;
    let mut form = Form::suggested("cache".into(), None, Vec::new(), protocol);
    form.program.exe = env::current_exe()?.display().to_string();
    let mut missing_seed = form.clone();
    missing_seed.draft.as_mut().unwrap().missing_direction = false;
    assert!(Work::new(&f.cx)?.preview(f.binding.clone(), missing_seed).is_err());
    let mut missing_direction = form.clone();
    missing_direction.draft.as_mut().unwrap().pending_seed = None;
    assert!(Work::new(&f.cx)?.preview(f.binding.clone(), missing_direction).is_err());
    form.program.exe.clear();
    form.choose_parent(parent);
    assert!(matches!(form.mode, Mode::Branch(_)));
    assert_eq!(form.name, "comparison");
    assert_eq!(form.seed, 9);
    assert_eq!(form.hypothesis, "cache");
    assert_eq!(form.env, "TRIAL_CHILD=measure");
    assert_eq!(form.evaluator, "eval.rs");
    assert_eq!(form.program.args[0], "trial_child_records_approved_seed");
    assert!(matches!(Work::new(&f.cx)?.preview(f.binding.clone(), form)?, Message::Preview(_)));
    f.no_launch()
}

#[tokio::test]
async fn experiment_draft_without_a_code_folder_is_visible_and_editable() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-unbound-draft-").tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
    let id = cx.add_project("Protocol only".into());
    cx.change_project(id);
    cx.section = crate::ui::shell::Section::Experiments;
    let mut panel = Panel::default();
    panel.state.work = Some(Work::new(&cx)?);
    let protocol = draft(serde_json::json!({"name":"cache test","metric":"latency"}))?;
    panel.receive_proposal(&mut cx, "Cache experiment".into(), None, vec![], protocol)?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut draw = |events| kit::geometry::draw(&ctx, 720., events, |ui| panel.show(ui, &mut cx));
    draw(vec![]);
    let scene = draw(vec![]);
    scene.full_text("Cache experiment");
    scene.full_text(tr!("Protocol: cache test", "评价协议：cache test"));
    assert!(scene.buttons(tr!("Preview snapshot & run", "预览快照与运行")).is_empty());
    let toggle = scene.full_text(tr!("Correct protocol", "修订协议")).center();
    let click = |pos| {
        [true, false].map(|pressed| vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            },
        ])
    };
    for events in click(toggle) { draw(events); }
    draw(vec![]);
    let name = draw(vec![]).full_text("cache test").center();
    for events in click(name) { draw(events); }
    draw(vec![egui::Event::Text("X".into())]);
    assert!(panel.state.experiments.form.name.contains('X'));
    assert!(panel.state.binding().is_none());
    assert!(!panel.busy());
    assert!(cx.store.list::<Run>(Table::Run, &cx.key())?.is_empty());
    Ok(())
}

#[tokio::test]
async fn experiment_draft_switches_parent_without_losing_edits_or_reusing_launch_settings() -> Result<()> {
    let f = Fixture::new()?;
    let mut source = f.panel.state.experiments.form.clone();
    source.more_seeds.clear();
    let (a, _) = source.clone().prepare(&Work::new(&f.cx)?, &f.binding)?;
    source.name = "parent B".into();
    source.constraints = "two workers".into();
    source.data_scope = "second split".into();
    source.program.args.push("--second".into());
    source.env = "TRIAL_CHILD=second".into();
    source.seed = 12;
    let second = f.input.with_file_name("other.txt");
    fs::write(&second, "other")?;
    source.inputs = second.display().to_string();
    let (b, _) = source.prepare(&Work::new(&f.cx)?, &f.binding)?;
    let protocol = draft(serde_json::json!({
        "name":"fixed evaluation","data_scope":"AI split","seeds":[9,3]
    }))?;
    let mut form = Form::suggested("test cache".into(), None, vec![], protocol);
    form.choose_parent(Arc::new(a));
    form.metric = "latency".into();
    form.unit = "ms".into();
    form.direction = rd_lab::Direction::Lower;
    form.seed = 7;
    form.more_seeds = "0,5".into();
    let parent_id = b.experiment.id;
    form.choose_parent(Arc::new(b));
    let mut foreign = f.binding.clone();
    foreign.id = rd_core::RootId::new();
    assert!(matches!(
        Work::new(&f.cx)?.preview(foreign, form.clone()),
        Err(DeskError::Denied(_))
    ));
    let mut independent = form.clone();
    independent.choose_baseline();
    assert_eq!(independent.metric, "latency");
    assert_eq!(independent.more_seeds, "0,5");
    assert!(independent.constraints.is_empty());
    assert!(independent.program.exe.is_empty() && independent.program.args.is_empty());
    assert!(independent.env.is_empty() && independent.inputs.is_empty());
    let Message::Trials(plan) = Work::new(&f.cx)?.preview(f.binding.clone(), form)? else {
        panic!("the revised seed series must survive changing parents");
    };
    assert_eq!(plan.rows().iter().map(|r| r.run.experiment.protocol.seed).collect::<Vec<_>>(), [7,0,5]);
    for row in plan.rows() {
        assert_eq!(row.run.experiment.parent_id, Some(parent_id));
        let spec = &row.run.experiment.protocol;
        assert_eq!(spec.name, "fixed evaluation");
        assert_eq!(spec.data_scope, "AI split");
        assert_eq!(spec.constraints, "two workers");
        assert_eq!(spec.metric.column, "latency");
        assert_eq!(spec.metric.unit, "ms");
        assert_eq!(spec.metric.direction, rd_lab::Direction::Lower);
        assert_eq!(spec.inputs.as_slice(), std::slice::from_ref(&second));
        assert_eq!(spec.env["TRIAL_CHILD"], "second");
        assert_eq!(spec.args.last().unwrap(), "--second");
    }
    f.no_launch()
}

#[tokio::test]
async fn handoff_cannot_replace_an_unsubmitted_form_or_interrupt_a_paused_series() -> Result<()> {
    let mut f = Fixture::new()?;
    let before=f.panel.state.experiments.form.clone();
    let protocol = draft(serde_json::json!({"metric":"latency"}))?;
    assert!(f.panel.receive_proposal(&mut f.cx,"change".into(),None,vec![],protocol.clone()).is_err());
    assert!(f.panel.state.experiments.form==before);
    f.preview().await;
    f.decide(Decision::Approve);
    f.panel.state.trials.as_mut().unwrap().pause(true);
    f.until(|p| !p.jobs.busy()).await;
    assert!(f.panel.receive_proposal(&mut f.cx,"replace".into(),None,vec![],protocol).is_err());
    assert_eq!(f.panel.trial_progress(),Some((1,2,true)));
    f.panel.state.stop_trials(&mut f.cx);
    f.panel.receive_proposal(&mut f.cx,"new experiment".into(),None,vec!["--measure".into()],None)?;
    assert_eq!(f.panel.state.experiments.form.hypothesis,"new experiment");
    assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?,"9\n");
    Ok(())
}

#[tokio::test]
async fn approved_seeds_pause_resume_and_compare_as_one_arm() -> Result<()> {
    let mut f = Fixture::new()?;
    f.preview().await;
    let ids = f.panel.state.trial_review.as_ref().unwrap().plan().rows()
        .iter().map(|r| r.run.id).collect::<Vec<_>>();
    f.decide(Decision::Approve);
    f.panel.state.trials.as_mut().unwrap().pause(true);
    f.until(|p| !p.jobs.busy()).await;
    assert_eq!(f.panel.trial_progress(), Some((1, 2, true)));
    assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?, "9\n");
    f.panel.state.trials.as_mut().unwrap().pause(false);
    f.until(|p| !p.busy()).await;
    let runs = f.panel.research_runs();
    assert_eq!(runs.iter().rev().map(|r| r.id).collect::<Vec<_>>(), ids);
    assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?, "9\n3\n");
    assert_eq!(runs[0].experiment.id, runs[1].experiment.id);
    for run in runs {
        assert_eq!(run.series_seeds, [9, 3]);
        assert_eq!(f.panel.state.experiments.partial_series(run), None);
    }
    assert!(runs[0].replay()?.series_seeds.is_empty());
    assert_eq!(runs[0].observations[0].value, Some(3.0));
    assert_eq!(runs[1].observations[0].value, Some(9.0));
    let parent = runs[1].id;
    f.panel.view_research_run(&mut f.cx, parent)?;
    f.panel.improve_run(&mut f.cx, parent, "change arm")?;
    assert!(f.panel.improve_run(&mut f.cx, parent, "replace my work").is_err());
    let form = &mut f.panel.state.experiments.form;
    assert!(matches!(&form.mode, Mode::Branch(r) if r.id == parent));
    assert_eq!(form.hypothesis, "change arm");
    form.more_seeds = "3".into();
    fs::write(f.binding.path.join("arm.rs"), "// second arm")?;
    f.preview().await;
    f.decide(Decision::Approve);
    f.until(|p| !p.busy()).await;
    let runs = f.panel.research_runs();
    let comparison = rd_lab::compare(&[&runs[2], &runs[3]], &[&runs[0], &runs[1]])?;
    assert_eq!(comparison.baseline.mean, 6.0);
    assert_eq!(comparison.candidate.samples, 2);
    assert_eq!(comparison.delta, 0.0);
    Ok(())
}

#[tokio::test]
async fn stale_input_or_failed_process_blocks_remaining_seeds() -> Result<()> {
    for stale in [true, false] {
        let mut f = Fixture::new()?;
        if !stale { f.panel.state.experiments.form.env = "TRIAL_CHILD=fail".into(); }
        f.preview().await;
        if stale { fs::write(&f.input, "changed")?; }
        f.decide(Decision::Approve);
        f.until(|p| !p.busy()).await;
        let [run] = f.panel.research_runs() else { panic!("unexpected additional launch") };
        assert_eq!(run.status, RunStatus::Failed);
        if stale {
            assert!(!f.binding.path.join("started.log").exists());
        } else {
            assert_eq!(run.exit_code, Some(7));
            assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?, "9\n");
        }
    }
    Ok(())
}

#[tokio::test]
async fn ambiguous_samples_prevent_the_next_process() -> Result<()> {
    for step in ["step", ""] {
        let mut f = Fixture::new()?;
        let form = &mut f.panel.state.experiments.form;
        form.step = step.into();
        form.env = "TRIAL_CHILD=ambiguous".into();
        f.preview().await;
        f.decide(Decision::Approve);
        f.until(|p| !p.busy()).await;
        assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?, "9\n");
        let [run] = f.panel.research_runs() else { panic!("unexpected additional run") };
        assert_eq!(run.exit_code, Some(0));
        assert_eq!(run.observations.len(), 2);
        assert!(run.observations.iter().all(|o| o.value.is_some()));
        assert!(rd_lab::final_sample(run).is_err());
        assert_eq!(f.panel.state.experiments.partial_series(run), Some(0));
    }
    Ok(())
}

#[tokio::test]
async fn stopped_series_remains_partial_after_history_reload() -> Result<()> {
    let mut f = Fixture::new()?;
    f.preview().await;
    f.decide(Decision::Approve);
    f.panel.state.trials.as_mut().unwrap().pause(true);
    f.until(|p| !p.jobs.busy()).await;
    f.panel.state.stop_trials(&mut f.cx);
    f.panel = Panel::default();
    f.panel.receive(crate::desk::Intent::Changed, &mut f.cx);
    f.until(|p| p.state.loading.is_none()).await;
    let [run] = f.panel.research_runs() else { panic!("expected only the first seed") };
    assert_eq!(run.series_seeds, [9, 3]);
    assert_eq!(run.experiment.protocol.seed, 9);
    assert_eq!(f.panel.state.experiments.partial_series(run), Some(1));
    assert_eq!(f.panel.trial_progress(), None);
    assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?, "9\n");
    Ok(())
}

#[tokio::test]
async fn cancelled_or_revoked_pause_cannot_restart_a_trial() -> Result<()> {
    for action in ["stop", "switch", "revoke"] {
        let mut f = Fixture::new()?;
        f.preview().await;
        f.decide(Decision::Approve);
        f.panel.state.trials.as_mut().unwrap().pause(true);
        f.until(|p| !p.jobs.busy()).await;
        if action == "stop" {
            f.panel.state.stop_trials(&mut f.cx);
        } else {
            if action == "switch" {
                let id = f.cx.add_project("other".into());
                f.cx.change_project(id);
            } else {
                f.cx.gate.revoke_pending();
            }
            f.panel.state.trials.as_mut().unwrap().pause(false);
        }
        f.until(|p| !p.busy()).await;
        assert_eq!(fs::read_to_string(f.binding.path.join("started.log"))?, "9\n");
        assert_eq!(f.panel.trial_progress(), None);
    }
    Ok(())
}
