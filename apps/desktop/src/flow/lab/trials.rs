//! One review, one capability per seed. Only a matching successful terminal event
//! can release the next capability; neither plans nor grants are persisted.
use super::{Binding, Form, Jobs, Message, Mode, Work};
use crate::desk::Desk;
use rd_core::{
    Decision, DeskError, Effect, ProposalId, Result, Revision, RootId, RunId, Scope, TaskId, tr, trf,
};
use rd_lab::{Preparation, Run, RunStatus};
use rd_platform::{Gate, Permit, open_local_file};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

pub(crate) const MAX_SEEDS: usize = 8;
const LIFETIME: Duration = Duration::from_secs(30 * 60);

fn seeds(first: u32, raw: &str) -> Result<Vec<u32>> {
    let mut values = vec![first];
    if raw.trim().is_empty() {
        return Ok(values);
    }
    for item in raw.split([',', '，']) {
        if values.len() == MAX_SEEDS {
            return Err(DeskError::Invalid(trf!(
                "Choose at most {MAX_SEEDS} seeds including the first.",
                "含首个种子在内，最多选择 {MAX_SEEDS} 个种子。"
            )));
        }
        let item = item.trim();
        let Some(value) = item.parse::<u32>().ok().filter(|_| item.bytes().all(|b| b.is_ascii_digit())) else {
            return Err(DeskError::Invalid(tr!(
                "Separate whole seeds (0–4294967295) with commas. No empty entries.",
                "以逗号分隔整数种子（0–4294967295），不能留空项。"
            ).into()));
        };
        if values.contains(&value) {
            return Err(DeskError::Invalid(trf!("Duplicate seed: {value}", "种子重复：{value}")));
        }
        values.push(value);
    }
    Ok(values)
}

fn budget(count: usize, builds: usize, timeout_s: u64) -> Result<u64> {
    (builds as u64).checked_add(1)
        .and_then(|steps| steps.checked_mul(count as u64))
        .and_then(|steps| steps.checked_mul(timeout_s))
        .filter(|seconds| (1..=LIFETIME.as_secs()).contains(seconds))
        .ok_or_else(|| DeskError::Invalid(tr!(
            "Allow at most 30 minutes across all build and evaluation steps. Reduce the timeout or seed count.",
            "所有构建与评价步骤的超时总和不能超过 30 分钟，请缩短超时或减少种子。"
        ).into()))
}

pub(crate) struct TrialRow {
    pub run: Arc<Run>,
    pub scope: Scope,
    pub effect: Effect,
}

pub(crate) struct TrialPlan {
    rows: Vec<TrialRow>,
    pub changes: Vec<String>,
    pub budget_s: u64,
}

impl Work {
    /// Capture once on the worker. Every seed in the arm uses the same immutable
    /// source, data, program and tool fingerprints; only run identity and seed vary.
    pub fn preview(self, binding: Binding, form: Form) -> Result<Message> {
        let values = seeds(form.seed, &form.more_seeds)?;
        if values.len() == 1 {
            let (run, changes) = form.prepare(&self, &binding)?;
            return self.propose(run, changes);
        }
        let budget_s = budget(values.len(), form.build.len(), form.timeout_s)?;
        let parent = match &form.mode {
            Mode::Baseline => None,
            Mode::Branch(run) | Mode::Repair(run) => Some(run.clone()),
        };
        let (mut first, mut changes) = form.prepare(&self, &binding)?;
        first.series_seeds.clone_from(&values);
        if let Some(parent) = parent
            && parent.experiment.protocol != first.experiment.protocol
        {
            let before = serde_json::to_value(&parent.experiment.protocol)?;
            let after = serde_json::to_value(&first.experiment.protocol)?;
            if let serde_json::Value::Object(fields) = after {
                for (key, value) in fields {
                    let prior = &before[&key];
                    if prior != &value {
                        changes.push(format!("{key}: {prior} → {value}"));
                    }
                }
            }
        }
        let root = self.runs();
        let mut rows = Vec::with_capacity(values.len());
        let (workspace, project) = (self.scope.workspace_id, self.scope.project_id);
        rows.push(TrialRow {
            scope: first.scope(self.scope),
            effect: first.effect(&root)?,
            run: Arc::new(first),
        });
        for seed in values.into_iter().skip(1) {
            let mut run = Run::clone(&rows[0].run);
            run.id = RunId::new();
            run.experiment.protocol.seed = seed;
            rows.push(TrialRow {
                scope: run.scope(Scope::new(workspace, project)),
                effect: run.effect(&root)?,
                run: Arc::new(run),
            });
        }
        Ok(Message::Trials(TrialPlan { rows, changes, budget_s }))
    }
}

impl TrialPlan {
    pub fn rows(&self) -> &[TrialRow] {
        &self.rows
    }

    /// Consume only the outstanding preview request. A late worker cannot stage anything.
    pub fn stage(self, waiting: &mut Preparation, task: TaskId, cx: &Desk) -> Option<TrialReview> {
        let owner = &self.rows[0].scope;
        if owner.task_id != task || !waiting.finish(task)
            || owner.project_id != cx.project_id || owner.workspace_id != cx.workspace_id
        {
            return None;
        }
        let staged = Instant::now();
        let ids = self.rows.iter().map(|row| {
            cx.gate.stage(row.scope.clone(), row.effect.clone())
        }).collect();
        Some(TrialReview { plan: self, gate: cx.gate.clone(), ids, staged })
    }
}

pub(crate) struct TrialReview {
    plan: TrialPlan,
    gate: Arc<Gate>,
    ids: VecDeque<ProposalId>,
    staged: Instant,
}

impl Drop for TrialReview {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            let _ = self.gate.decide(id, Decision::Reject);
        }
    }
}

fn expired() -> DeskError {
    DeskError::Denied(tr!(
        "Trial approval expired or scope changed. Review a new list before continuing.",
        "批次授权已过期或范围已变，请重新预览待运行清单。"
    ).into())
}

impl TrialReview {
    pub fn plan(&self) -> &TrialPlan {
        &self.plan
    }

    /// Called only by the review sheet's explicit decision. Collect every permit
    /// before allowing even the first enqueue. Any failure discards the whole set.
    pub fn decide(mut self, cx: &Desk, decision: Decision) -> Result<Option<Campaign>> {
        if decision == Decision::Reject {
            return Ok(None);
        }
        if !Arc::ptr_eq(&self.gate, &cx.gate) || self.staged.elapsed() >= LIFETIME {
            return Err(expired());
        }
        let total = self.plan.rows.len();
        let mut remaining = VecDeque::with_capacity(total);
        for row in &self.plan.rows {
            let id = self.ids.pop_front().ok_or_else(expired)?;
            let permit = self.gate.decide(id, decision)?.ok_or_else(expired)?;
            if permit.scope() != &row.scope || permit.effect() != &row.effect
                || row.scope.project_id != cx.project_id || row.scope.workspace_id != cx.workspace_id
            {
                return Err(expired());
            }
            remaining.push_back((row.run.clone(), permit));
        }
        Ok(Some(Campaign {
            gate: self.gate.clone(), staged: self.staged, total, remaining,
            active: None, paused: false, previous_output: None,
        }))
    }
}

pub(crate) struct Campaign {
    gate: Arc<Gate>,
    staged: Instant,
    total: usize,
    remaining: VecDeque<(Arc<Run>, Permit)>,
    active: Option<(RunId, TaskId, CancellationToken)>,
    paused: bool,
    previous_output: Option<Revision>,
}

impl Drop for Campaign {
    fn drop(&mut self) {
        if let Some((_, task, token)) = &self.active {
            self.gate.cancel(*task);
            token.cancel();
        }
        // The remaining unconsumed permits are dropped, never staged again.
    }
}

impl Campaign {
    pub fn progress(&self) -> (usize, usize, bool) {
        (self.total - self.remaining.len() - usize::from(self.active.is_some()), self.total, self.paused)
    }

    pub fn current(&self) -> Option<RunId> {
        self.active.as_ref().map(|a| a.0)
    }

    pub fn pause(&mut self, pause: bool) {
        self.paused = pause;
    }

    pub fn waiting_for(&self, task: TaskId) -> bool {
        self.active.as_ref().is_some_and(|a| a.1 == task)
    }

    /// A failed measurement, drift, cancellation (including a racing stop), or a
    /// mismatched terminal event is a hard stop, never a reason to skip one seed.
    pub fn complete(&mut self, run: &Run) -> Result<()> {
        let Some((id, _, cancel)) = self.active.take() else { return Err(expired()) };
        if cancel.is_cancelled() || id != run.id || run.status != RunStatus::Succeeded
            || !run.detail.is_empty()
        {
            return Err(DeskError::Conflict(tr!(
                "Series stopped. Check the run status, input changes and metric log.",
                "批次已停，请检查运行状态、输入变化与指标日志。"
            ).into()));
        }
        rd_lab::final_sample(run)?;
        if !run.experiment.protocol.build.is_empty() {
            self.previous_output = Some(run.executable_sha.ok_or_else(expired)?);
        }
        Ok(())
    }

    /// At most one ticket per campaign is ever in a FIFO lane. The platform
    /// independently checks expiry and pinned revisions at actual process start.
    pub fn advance(&mut self, jobs: &mut Jobs, cx: &Desk, root: Option<RootId>) -> Result<Option<Arc<Run>>> {
        if self.active.is_some() || self.remaining.is_empty() {
            return Ok(None);
        }
        let (run, permit) = &self.remaining[0];
        if !Arc::ptr_eq(&self.gate, &cx.gate)
            || self.staged.elapsed() >= LIFETIME
            || permit.scope().workspace_id != cx.workspace_id
            || permit.scope().project_id != cx.project_id
            || Some(run.experiment.root_id) != root
        {
            return Err(expired());
        }
        if self.paused {
            return Ok(None);
        }
        if permit.cancellation_token().is_cancelled() {
            return Err(expired());
        }
        let (mut run, permit) = self.remaining.pop_front().unwrap();
        let task = permit.scope().task_id;
        Arc::make_mut(&mut run).created_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let token = jobs.enqueue_trial(cx, run.clone(), permit, self.previous_output)?;
        self.active = Some((run.id, task, token));
        Ok(Some(run))
    }
}

/// A previous approved build legitimately replaced the original target. Re-pin
/// only that file, while held against writes, never the inputs or approved tools.
/// rd_lab then rechecks the prior output and every step before launching it.
pub(super) fn after_build(run: Run, expected: Revision) -> Result<Run> {
    let mut target = open_local_file(&run.experiment.protocol.executable)?;
    if Revision::reader(&mut target)? != expected {
        return Err(DeskError::Conflict(tr!(
            "The preceding build output changed. Review the series again.",
            "上一轮构建产物已变化，请重新核对批次。"
        ).into()));
    }
    let mut next = Run::prepare(run.experiment)?;
    if next.tools != run.tools {
        return Err(DeskError::Conflict(tr!("Build tools changed.", "构建工具已变化。").into()));
    }
    next.id = run.id;
    next.paper_origin = run.paper_origin;
    next.series_seeds = run.series_seeds;
    Ok(next)
}
