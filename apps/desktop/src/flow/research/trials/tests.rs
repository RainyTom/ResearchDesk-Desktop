use super::*;
use rd_core::{Decision, ExperimentId, PaperId, RelPath, Revision, RootId, Scope};
use rd_lab::{extract_metrics, Experiment, MetricSpec, PaperOrigin, Program, RunOutput, RunSpec};
use rd_platform::{Gate, RootKind, Roots};
use std::{fs, path::PathBuf, sync::LazyLock};
use tokio_util::sync::CancellationToken;

// Run the desktop journey's evaluator once per arm, not once per assertion. The assessment
// receives only the archived records; it must not reread the working tree or launch a replay.
fn measured() -> anyhow::Result<(Run, Run)> {
    let dir = tempfile::Builder::new().prefix("rd-pairs-").tempdir()?;
    let fixture = xtask::fixtures::write_fixture(&dir.path().join("trials"))?;
    let project = ProjectId::new();
    let root = RootId::new();
    let mut roots = Roots::default();
    roots.register(root, &fixture.project, RootKind::Project)?;
    let gate = Gate::with_roots(roots);
    let runs = dir.path().join("runs");
    let runtime = tokio::runtime::Runtime::new()?;
    let evaluate = |exp| -> anyhow::Result<Run> {
        let run = Run::prepare(exp)?;
        let scope = run.scope(Scope {
            project_id: project,
            ..Scope::default()
        });
        let id = gate.stage(scope, run.effect(&runs)?);
        let permit = gate.decide(id, Decision::Approve)?.unwrap();
        let result = runtime.block_on(rd_lab::execute(
            run,
            permit,
            &runs,
            CancellationToken::new(),
            |_| {},
        ))?;
        assert_eq!(result.status, RunStatus::Succeeded, "{}", result.detail);
        Ok(result)
    };
    let compiler = match std::env::var_os("RD_TEST_RUSTC") {
        Some(path) => PathBuf::from(path),
        None => {
            let output = std::process::Command::new("rustup")
                .args(["which", "rustc"])
                .output()?;
            anyhow::ensure!(output.status.success(), "rustup which rustc failed");
            PathBuf::from(String::from_utf8(output.stdout)?.trim())
        }
    };
    let mut metric = MetricSpec::new("recall", "ratio", Direction::Higher);
    metric.step = Some("step".into());
    let mut spec = RunSpec::new(fixture.project.join("evaluate.exe"), metric);
    spec.build.push(Program {
        exe: compiler,
        args: ["--edition=2024", "evaluate.rs", "-o", "evaluate.exe"]
            .map(String::from)
            .to_vec(),
    });
    spec.name = "top4".into();
    spec.constraints = "k=4,threads=1".into();
    spec.data_scope = "truth".into();
    spec.inputs.push(fixture.truth.clone());
    spec.args.push(fixture.truth.display().to_string());
    spec.evaluator = Some(RelPath::new("evaluate.rs")?);
    spec.variable = Some(RelPath::new("candidates.txt")?);
    let base = evaluate(Experiment::baseline(
        project,
        root,
        &fixture.project,
        "V0",
        spec.clone(),
    )?)?;
    fs::write(&fixture.candidates, "1 2 3 4\n")?;
    let next = evaluate(base.experiment.branch("replace last", spec)?)?;
    Ok((base, next))
}

fn pair() -> (Run, Run) {
    static PAIR: LazyLock<(Run, Run)> = LazyLock::new(|| {
        let (mut base, mut next) = measured().unwrap();
        base.created_ms = 10;
        next.created_ms = 20;
        (base, next)
    });
    (*PAIR).clone()
}

fn judge(runs: &[&Run]) -> Assessment {
    let project = runs[0].experiment.project_id;
    let runs: Vec<_> = runs.iter().map(|r| Arc::new((*r).clone())).collect();
    assess(project, &runs).unwrap()
}

fn another(run: &Run, seed: u32, bytes: &[u8]) -> Run {
    let mut next = run.clone();
    next.id = RunId::new();
    next.created_ms += 1;
    next.experiment.protocol.seed = seed;
    next.stdout = Some(Revision::of(bytes));
    next.observations = extract_metrics(
        &RunOutput {
            id: next.id,
            stream: Stream::Stdout,
            bytes,
            truncated: false,
        },
        &next.experiment.protocol.metric,
    )
    .unwrap();
    next
}

#[test]
fn measured_gain_and_loss_follow_direction_and_the_actual_project_parent() {
    let (mut base, mut next) = pair();
    let mut foreign = next.clone();
    foreign.experiment.project_id = ProjectId::new();
    foreign.created_ms += 1;
    assert!(assess(ProjectId::new(), &[Arc::new(foreign.clone())]).is_none());
    let gain = judge(&[&base, &foreign, &next]);
    assert_eq!(gain.latest, next.id);
    assert_eq!(gain.parent, Some(base.id));
    assert_eq!(gain.kind, Verdict::Improved);
    assert_eq!(gain.recommended, Some(next.id));
    assert!(gain.summary.contains("0.25"));
    for run in [&mut base, &mut next] {
        run.experiment.protocol.metric.direction = Direction::Lower;
    }
    let loss = judge(&[&next, &base]);
    assert_eq!(loss.kind, Verdict::Regressed);
    assert_eq!(loss.recommended, Some(base.id));
    base.experiment.project_id = ProjectId::new();
    let missing = judge(&[&next, &base]);
    assert_eq!(missing.kind, Verdict::Incomparable);
    assert_eq!(missing.parent, None);
    assert_eq!(missing.recommended, None);
}

#[test]
fn full_seed_denominator_changes_the_decision_and_cannot_drop_an_unmatched_row() {
    let (base, next) = pair();
    let mut a = another(&base, 7, br#"{"step":1,"recall":1}"#);
    let mut b = another(&next, 7, br#"{"step":1,"recall":0.75}"#);
    b.created_ms = next.created_ms + 2;
    assert_eq!(judge(&[&base, &a, &next]).kind, Verdict::Incomparable);
    let tie = judge(&[&base, &next, &a, &b]);
    assert_eq!(tie.kind, Verdict::Unchanged);
    assert_eq!(tie.recommended, Some(a.id));
    b.experiment.parent_id = Some(ExperimentId::new());
    assert_eq!(judge(&[&base, &a, &next, &b]).kind, Verdict::Incomparable);
    b.experiment.parent_id = Some(base.experiment.id);
    let mut broken = next.clone();
    broken.experiment.parent_id = Some(ExperimentId::new());
    assert_eq!(judge(&[&base, &a, &broken, &b]).kind, Verdict::Incomparable);
    // Older single-run branches can have distinct experiment IDs for the same two arms.
    a.experiment.id = ExperimentId::new();
    b.experiment.id = ExperimentId::new();
    b.experiment.parent_id = Some(a.experiment.id);
    assert_eq!(judge(&[&base, &a, &next, &b]).kind, Verdict::Unchanged);
    a.drift.push("input changed".into());
    assert_eq!(judge(&[&base, &next, &a, &b]).kind, Verdict::Incomparable);
}

#[test]
fn partial_series_in_either_arm_cannot_be_completed_by_a_sibling_after_reopen() {
    for partial_parent in [false, true] {
        let (mut base, mut next) = pair();
        let mut a = another(&base, 7, br#"{"step":1,"recall":1}"#);
        let mut b = another(&next, 7, br#"{"step":1,"recall":0.75}"#);
        if partial_parent {
            base.series_seeds = vec![0, 7];
            a.experiment.id = ExperimentId::new();
        } else {
            next.series_seeds = vec![0, 7];
            b.experiment.id = ExperimentId::new();
        }
        let reopened: Vec<Run> =
            serde_json::from_slice(&serde_json::to_vec(&[base, next, a, b]).unwrap()).unwrap();
        for rows in [&reopened[..2], &reopened[..]] {
            let result = judge(&rows.iter().collect::<Vec<_>>());
            assert_eq!(result.kind, Verdict::Incomparable);
            assert_eq!(result.recommended, None);
            assert!(result.sources.is_empty());
        }
    }
}

#[test]
fn complete_series_uses_the_unique_same_seed_parent_and_each_highest_step_only() {
    let (base, mut next) = pair();
    let mut a = another(&base, 7, br#"{"step":1,"recall":1}"#);
    a.experiment.id = ExperimentId::new();
    next.series_seeds = vec![0, 7];
    let b = another(
        &next,
        7,
        b"{\"step\":1,\"recall\":0.75}\n{\"step\":0,\"recall\":0.5}",
    );
    let result = judge(&[&base, &next, &a, &b]);
    assert_eq!(result.kind, Verdict::Unchanged);
    assert_eq!(result.latest, b.id);
    assert_eq!(result.parent, Some(a.id));
    assert_eq!(result.recommended, Some(a.id));
    assert_eq!(result.sources.len(), 4);
    for run in [&base, &a, &next, &b] {
        assert!(result.sources.contains(&run.observations[0].source));
    }
    let reference = judge(&[&base, &a]);
    assert_eq!(reference.kind, Verdict::Reference);
    assert_eq!(reference.sources.len(), 2);
    assert!(reference.sources.contains(&base.observations[0].source));
    assert!(reference.sources.contains(&a.observations[0].source));
}

#[test]
fn zero_reference_uses_an_absolute_difference_not_a_relative_gain() {
    let (base, next) = pair();
    let zero = another(&base, 0, br#"{"step":1,"recall":0}"#);
    let gain = judge(&[&zero, &next]);
    assert_eq!(gain.kind, Verdict::Improved);
    assert!(!gain.summary.contains('%'));
    assert!(!gain.summary.contains("inf"));
}

#[test]
fn a_newer_failure_cannot_be_treated_as_a_repaired_parent() {
    let (base, next) = pair();
    let mut failure = another(&base, 0, b"");
    failure.status = RunStatus::Failed;
    let blocked = judge(&[&base, &failure, &next]);
    assert_eq!(blocked.kind, Verdict::Failed);
    assert_eq!(blocked.recommended, None);
    failure.created_ms = base.created_ms - 1;
    assert_eq!(judge(&[&base, &failure, &next]).kind, Verdict::Improved);
}

#[test]
fn malformed_missing_or_unbound_rows_and_changed_inputs_are_not_promoted() {
    let (base, next) = pair();
    for case in 0..12 {
        let mut bad = next.clone();
        match case {
            0 => bad.observations.clear(),
            1 => bad.stdout = None,
            2 => bad.stdout = Some(Revision::of(b"changed")),
            3 => bad = another(&next, 0, br#"{"recall":1"#),
            4 => bad.experiment.source_manifest.inputs[0].files[0].sha = Revision::of(b"other"),
            5 => bad.experiment.protocol.metric.unit = "%".into(),
            6 => bad.linked = Some("history".into()),
            7 => bad.drift.push("private details".into()),
            8 => bad.observations[0].step = None,
            9 => {
                bad.id = base.id;
                let Source::Run { id, .. } = &mut bad.observations[0].source else {
                    panic!()
                };
                *id = base.id;
            }
            10 => {
                let Source::Run { lines, .. } = &mut bad.observations[0].source else {
                    panic!()
                };
                lines.start = 0;
            }
            _ => {
                let Source::Run { stream, .. } = &mut bad.observations[0].source else {
                    panic!()
                };
                *stream = Stream::Stderr;
                bad.stderr = bad.stdout;
            }
        }
        let decision = judge(&[&base, &bad]);
        assert_eq!(decision.kind, Verdict::Incomparable, "case {case}");
        assert_eq!(decision.recommended, None);
        assert!(!decision.reason.contains("private details"));
        assert!(decision.sources.is_empty());
    }
}

#[test]
fn rerun_is_not_an_improvement_and_a_failed_attempt_never_uses_logged_values() {
    let (base, next) = pair();
    let mut rerun = another(&next, 0, br#"{"step":1,"recall":1}"#);
    assert_eq!(judge(&[&base, &next, &rerun]).kind, Verdict::Repeated);
    rerun.detail = "secret process output".into();
    for (status, kind) in [
        (RunStatus::Running, Verdict::Running),
        (RunStatus::Queued, Verdict::Running),
        (RunStatus::Failed, Verdict::Failed),
        (RunStatus::Cancelled, Verdict::Failed),
    ] {
        rerun.status = status;
        let decision = judge(&[&base, &next, &rerun]);
        assert_eq!(decision.kind, kind);
        assert_eq!(decision.recommended, None);
        assert!(!decision.reason.contains("secret"));
    }
    rerun.status = RunStatus::Succeeded;
    rerun.exit_code = Some(1);
    assert_eq!(judge(&[&base, &rerun]).kind, Verdict::Failed);
}

#[test]
fn own_reference_and_external_reproduction_stay_distinct() {
    let (mut base, next) = pair();
    let own = judge(&[&base]);
    assert_eq!(own.kind, Verdict::Reference);
    assert!(!own.external);
    assert_eq!(own.recommended, Some(base.id));
    base.paper_origin = Some(PaperOrigin {
        paper: PaperId::new(),
        pdf: None,
        repository: "private location".into(),
        revision: "main".into(),
    });
    let external = judge(&[&base]);
    assert!(external.external);
    assert_eq!(external.kind, Verdict::Reference);
    assert_eq!(external.recommended, None);
    assert!(!external.summary.contains("private location"));
    assert_eq!(judge(&[&next, &base]).kind, Verdict::Incomparable);
}
