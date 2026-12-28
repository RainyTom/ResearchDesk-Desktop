//! Local branch guidance over frozen lab records. No I/O, evidence creation or approval.
use rd_core::{tr, trf, ExperimentId, ProjectId, RunId, Source, Stream};
use rd_lab::{compare, Comparison, Direction, MetricInput, Run, RunStatus};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Running,
    Failed,
    Incomparable,
    Repeated,
    Reference,
    Improved,
    Regressed,
    Unchanged,
}

/// `recommended` is a possible origin for the next local branch, never an adopted solution.
#[derive(Clone, Debug)]
pub(crate) struct Assessment {
    pub latest: RunId,
    pub parent: Option<RunId>,
    pub recommended: Option<RunId>,
    pub kind: Verdict,
    pub summary: String,
    pub reason: String,
    pub external: bool,
    /// One final row per participating run. Each must be rechecked on disk before use.
    pub sources: Vec<Source>,
}

/// Assess the newest project run against its recorded parent, not the previous row in the UI.
/// Refresh after a lab or language change. Log contents still require separate verification.
pub(crate) fn assess(project: ProjectId, runs: &[Arc<Run>]) -> Option<Assessment> {
    let history = runs
        .iter()
        .map(Arc::as_ref)
        .filter(|r| r.experiment.project_id == project);
    let latest = history.clone().min_by_key(|r| Reverse(r.created_ms))?;
    let exp = &latest.experiment;
    // An experiment ID locates the control arm, not necessarily the matching seed's row.
    let anchor = exp.parent_id.filter(|id| *id != exp.id).and_then(|id| {
        history.filter(|r| r.experiment.id == id).min_by_key(|r| Reverse(r.created_ms))
    });
    let external = latest.paper_origin.is_some();
    let Measurement { pair, sources } = match evaluate(latest, anchor, runs) {
        Ok(measurement) => measurement,
        Err((kind, reason)) => {
            let summary = match kind {
                Verdict::Running => tr!("Waiting for results", "等待运行结果"),
                Verdict::Failed => tr!("Run did not succeed", "运行未成功"),
                Verdict::Repeated => tr!("Repeated attempt", "相同条件已运行"),
                _ => tr!("No reliable comparison", "暂无可比结果"),
            };
            return Some(Assessment {
                latest: latest.id,
                parent: None,
                recommended: None,
                kind,
                summary: summary.into(),
                reason,
                external,
                sources: Vec::new(),
            });
        }
    };
    let (kind, recommended, summary, reason) = match pair {
        None if external => (
            Verdict::Reference,
            None,
            tr!("External reproduction", "外部基线复现").into(),
            tr!(
                "Keep this control separate from your own V0.",
                "将这次复现作为对照，与自己的 V0 分开。"
            )
            .into(),
        ),
        None => (
            Verdict::Reference,
            Some(latest.id),
            tr!("Own starting point · V0", "自己的起点 · V0").into(),
            tr!(
                "Branch from this run and change only the declared variable.",
                "从本次运行创建分支，只改声明的自变量。"
            )
            .into(),
        ),
        Some((parent, pair)) => {
            let delta = pair.delta;
            let higher = exp.protocol.metric.direction == Direction::Higher;
            let kind = if delta == 0.0 {
                Verdict::Unchanged
            } else if (delta > 0.0) == higher {
                Verdict::Improved
            } else {
                Verdict::Regressed
            };
            let recommended = if external {
                None
            } else if kind == Verdict::Improved {
                Some(latest.id)
            } else {
                Some(parent)
            };
            let summary = trf!(
                "Parent → candidate: {} → {} (Δ {delta:+})",
                "父实验 → 候选：{} → {}（差值 {delta:+}）",
                pair.baseline.mean,
                pair.candidate.mean
            );
            let direction = if higher {
                tr!("higher is better", "越高越好")
            } else {
                tr!("lower is better", "越低越好")
            };
            let outcome = match kind {
                Verdict::Improved => tr!("Improved", "改善"),
                Verdict::Regressed => tr!("Regressed", "退步"),
                _ => tr!("Unchanged", "持平"),
            };
            let n = pair.candidate.samples;
            let reason = trf!(
                "{outcome} vs. parent · primary metric ({direction}) · paired seeds: {n}",
                "相对父实验{outcome} · 主指标{direction} · 配对种子数：{n}"
            );
            (kind, recommended, summary, reason)
        }
    };
    Some(Assessment {
        latest: latest.id,
        parent: pair.map(|(id, _)| id),
        sources,
        recommended,
        kind,
        summary,
        reason,
        external,
    })
}

fn same_context(a: &Run, b: &Run) -> bool {
    a.experiment.project_id == b.experiment.project_id
        && a.experiment.root_id == b.experiment.root_id
        && a.experiment.source_manifest.selection.root
            == b.experiment.source_manifest.selection.root
        && a.paper_origin == b.paper_origin
        && a.linked.is_none()
        && b.linked.is_none()
}

// Exclusions are not inputs (a build may leave a new ignored executable in the tree).
fn same_snapshot(a: &Run, b: &Run) -> bool {
    let left = &a.experiment.source_manifest;
    let right = &b.experiment.source_manifest;
    same_context(a, b)
        && a.tools == b.tools
        && left.git_head == right.git_head
        && left.files == right.files
        && left.inputs == right.inputs
}

// Campaigns share an experiment ID. Older individual trials can have separate IDs; only
// combine siblings indistinguishable except for seed. Never select by score or intersect seeds.
fn arm<'a>(runs: &'a [Arc<Run>], anchor: &Run, parents: &HashSet<ExperimentId>) -> Vec<&'a Run> {
    let exp = &anchor.experiment;
    let mut protocol = None;
    let mut group = Vec::new();
    for run in runs.iter().map(Arc::as_ref) {
        let other = &run.experiment;
        if other.project_id != exp.project_id {
            continue;
        }
        if other.id != exp.id {
            if other.parent_id != exp.parent_id
                && !other.parent_id.is_some_and(|id| parents.contains(&id))
            {
                continue;
            }
            if !same_snapshot(anchor, run)
                || (exp.protocol.build.is_empty() && anchor.executable_sha != run.executable_sha)
            {
                continue;
            }
            let spec = protocol.get_or_insert_with(|| exp.protocol.clone());
            spec.seed = other.protocol.seed;
            if *spec != other.protocol {
                continue;
            }
        }
        group.push(run);
    }
    // A repair reuses its failed experiment ID and seed. A second success is not a repair:
    // keep both so the lab's duplicate-seed guard rejects an ambiguous denominator.
    if group.iter().any(|r| failed(r)) {
        fn key(r: &Run) -> (ExperimentId, u32, &[u32]) {
            (r.experiment.id, r.experiment.protocol.seed, &r.series_seeds)
        }
        let mut successes = HashMap::new();
        for &run in &group {
            if run.status == RunStatus::Succeeded && run.exit_code == Some(0) {
                let time = successes.entry(key(run)).or_insert(run.created_ms);
                *time = (*time).max(run.created_ms);
            }
        }
        group.retain(|r| {
            !failed(r)
                || successes
                    .get(&key(r))
                    .is_none_or(|time| *time <= r.created_ms)
        });
    }
    group
}

// The persisted declaration survives a stopped queue. Consume each expected seed exactly
// once under its own experiment ID, even when separately complete arms can be pooled.
fn complete_series(group: &[&Run]) -> bool {
    let mut series = HashMap::new();
    for run in group.iter().filter(|r| !r.series_seeds.is_empty()) {
        let (declared, missing) = series.entry(run.experiment.id).or_insert_with(|| {
            (run.series_seeds.as_slice(), run.series_seeds.iter().copied().collect::<HashSet<_>>())
        });
        if *declared != run.series_seeds.as_slice() || missing.len() != declared.len() {
            return false;
        }
    }
    if series.is_empty() {
        return true;
    }
    for run in group {
        if let Some((_, missing)) = series.get_mut(&run.experiment.id)
            && (run.series_seeds.is_empty()
                || run.status != RunStatus::Succeeded
                || run.exit_code != Some(0)
                || !missing.remove(&run.experiment.protocol.seed))
        {
            return false;
        }
    }
    series.values().all(|(_, missing)| missing.is_empty())
}

fn failed(run: &Run) -> bool {
    !matches!(
        run.status,
        RunStatus::Running | RunStatus::Queued | RunStatus::Succeeded
    ) || (run.status == RunStatus::Succeeded && run.exit_code != Some(0))
}

// `compare` verifies digest, unit, identity, final step and paired protocol. Check the source
// header as well: a matching stderr digest, for example, is not the declared JSONL stream.
fn valid_header(run: &Run) -> bool {
    let spec = &run.experiment.protocol;
    let manifest = &run.experiment.source_manifest;
    let metric = &spec.metric;
    !run.observations.is_empty()
        && run.tools.len() == spec.build.len()
        && !spec.inputs.is_empty()
        && manifest.selection.inputs == spec.inputs
        && manifest.inputs.len() == spec.inputs.len()
        && manifest.inputs.iter().all(|input| !input.files.is_empty())
        && spec.inputs.iter().all(|path| {
            manifest
                .inputs
                .binary_search_by(|input| input.path.cmp(path))
                .is_ok()
        })
        && [
            &spec.name,
            &spec.data_scope,
            &spec.constraints,
            &metric.column,
            &metric.unit,
        ]
        .iter()
        .all(|field| !field.trim().is_empty())
        && run.observations.iter().all(|point| {
            let Source::Run { stream, lines, .. } = &point.source else {
                return false;
            };
            point.step.is_some() == metric.step.is_some()
                && point.value.is_some_and(f64::is_finite)
                && lines.start > 0
                && lines.end >= lines.start
                && match (&metric.input, stream) {
                    (MetricInput::Jsonl, Stream::Stdout) => lines.start == lines.end,
                    (
                        MetricInput::ProjectCsv(path) | MetricInput::ArtifactCsv(path),
                        Stream::Artifact(actual),
                    ) => path == actual && lines.start > 1,
                    _ => false,
                }
        })
}

type Issue = (Verdict, String);

struct Measurement {
    pair: Option<(RunId, Comparison)>,
    sources: Vec<Source>,
}

fn evaluate(
    latest: &Run,
    parent: Option<&Run>,
    runs: &[Arc<Run>],
) -> Result<Measurement, Issue> {
    let baseline = parent
        .map(|r| arm(runs, r, &HashSet::new()))
        .unwrap_or_default();
    let parents = baseline.iter().map(|r| r.experiment.id).collect();
    let candidate = arm(runs, latest, &parents);
    let all = candidate.iter().chain(&baseline).copied();
    if all
        .clone()
        .any(|r| matches!(r.status, RunStatus::Running | RunStatus::Queued))
    {
        return Err((
            Verdict::Running,
            tr!(
                "Wait for all paired runs to finish.",
                "等待本组运行全部结束。"
            )
            .into(),
        ));
    }
    let incomparable = |reason: &str| (Verdict::Incomparable, reason.to_owned());
    if !complete_series(&baseline) || !complete_series(&candidate) {
        return Err(incomparable(tr!(
            "A seed series is incomplete. Finish every declared seed in its original experiment.",
            "实验组尚未完整运行。请在原实验中完成全部声明的种子。"
        )));
    }
    if all.clone().any(failed) {
        return Err((
            Verdict::Failed,
            tr!(
                "Check the failed or interrupted run before retrying.",
                "请先查看失败或中断的运行，再决定是否重试。"
            )
            .into(),
        ));
    }
    let mut lineage = HashMap::new();
    if (latest.experiment.parent_id.is_some() && parent.is_none())
        || all.clone().any(|r| {
            let exp = &r.experiment;
            lineage
                .insert(exp.id, exp.parent_id)
                .is_some_and(|id| id != exp.parent_id)
        })
    {
        return Err(incomparable(tr!(
            "The parent experiment is missing or inconsistent in this project.",
            "本课题中父实验缺失或记录不一致。"
        )));
    }
    if all
        .clone()
        .any(|r| !same_context(latest, r) || !r.drift.is_empty())
    {
        return Err(incomparable(tr!(
            "Check the code folder, paper origin, linked history and input drift.",
            "请核对工程、论文来源、关联历史和输入漂移。"
        )));
    }
    let mut ids = HashSet::with_capacity(baseline.len() + candidate.len());
    if all.clone().any(|r| !ids.insert(r.id) || !valid_header(r)) {
        return Err(incomparable(tr!(
            "Check the primary metric, its source rows and the declared inputs.",
            "请核对主指标、原始行与声明的输入。"
        )));
    }
    let duplicate = runs.iter().map(Arc::as_ref).any(|r| {
        r.id != latest.id
            && r.experiment.project_id == latest.experiment.project_id
            && r.status == RunStatus::Succeeded
            && r.exit_code == Some(0)
            && r.drift.is_empty()
            && r.experiment.protocol == latest.experiment.protocol
            && r.executable_sha == latest.executable_sha
            && same_snapshot(latest, r)
            && valid_header(r)
            && compare(&[r], &[latest]).is_ok()
    });
    if duplicate {
        return Err((
            Verdict::Repeated,
            tr!(
                "The same snapshot, protocol and seed already ran. Change the variable or add a paired seed.",
                "相同快照、协议与种子已有结果。请调整自变量，或补充配对种子。"
            )
            .into(),
        ));
    }
    // A standalone reference must pass the same lab checks, but its self-comparison is never
    // presented as a change. The lab returns only fixed localized explanations on mismatch.
    let control = if parent.is_some() {
        &baseline
    } else {
        &candidate
    };
    let pair = compare(control, &candidate).map_err(|e| (Verdict::Incomparable, e.to_string()))?;
    let pair = if parent.is_some() {
        // `compare` has checked that seed sets are equal and each seed is unique in each arm.
        let matched = baseline.iter()
            .find(|run| run.experiment.protocol.seed == latest.experiment.protocol.seed)
            .expect("a successful comparison pairs every candidate seed");
        if matched.experiment.source_manifest.files == latest.experiment.source_manifest.files {
            return Err(incomparable(tr!(
                "The declared variable did not change.",
                "声明的自变量没有变化。"
            )));
        }
        Some((matched.id, pair))
    } else {
        None
    };
    // Identity and uniqueness were checked across both arms. Do not double the reference arm
    // for its self-check, or assume the last physical row is the final evaluation step.
    let sources = baseline.iter().chain(&candidate).map(|run| {
        run.observations.iter().max_by_key(|point| point.step)
            .expect("a successful comparison requires a final sample")
            .source.clone()
    }).collect();
    Ok(Measurement { pair, sources })
}

#[cfg(all(test, windows))]
mod tests;
