//! Agent research trajectory: AI drives research points while the human steers at stages.
//! `Point` is a read-only projection over plans, tasks and Warm Start. `Ledger` stores only
//! human interventions, human notes and accepted AI cause analyses. Nothing here executes code,
//! adopts a version or sends a model request by itself.
use super::chronicle::{Book, Node};

fn plan_status_label(status: PlanStatus) -> &'static str {
    match status {
        PlanStatus::Baseline => tr!("Initial solution", "基础方案"),
        PlanStatus::Proposed => tr!("Proposed", "提议方案"),
        PlanStatus::Exploring => tr!("Exploring", "探索中"),
        PlanStatus::DeadEnd => tr!("Dead end", "行不通"),
        PlanStatus::Combined => tr!("Combined", "合并方案"),
    }
}

fn stage_label(s: rd_research::Stage) -> &'static str {
    use rd_research::Stage as S;
    match s {
        S::Collect => tr!("Finding relevant passages", "匹配相关段落"),
        S::Disclosure => tr!("Material approval", "材料授权"),
        S::Inference => tr!("Model request", "模型请求"),
        S::Proposal => tr!("Proposal review", "审阅提案"),
        S::Change => tr!("Write approval", "写入确认"),
        S::Saving => tr!("Writing", "写入"),
        S::Lab => tr!("Experiments and verification", "实验与核验"),
        S::End => tr!("Result", "结果"),
    }
}

fn state_label(s: rd_research::TaskState) -> &'static str {
    use rd_research::TaskState as T;
    match s {
        T::Ready => tr!("Ready", "就绪"),
        T::Working => tr!("Working", "处理中"),
        T::AwaitingUser => tr!("Pending", "待确认"),
        T::Completed => tr!("Completed", "已完成"),
        T::Failed => tr!("Failed", "失败"),
        T::Cancelled => tr!("Cancelled", "已取消"),
        T::Interrupted => tr!("Interrupted", "已中断"),
    }
}
use super::versions::Status as PlanStatus;
use super::versions::{Commit, Outcome};
use super::{Record, goal_label};
use crate::flow::research::steering::clean_hint;
use crate::flow::research::warm_start;
use rd_core::{ProjectId, tr};
use rd_lab::RunStatus;
use rd_research::protect_secrets;
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

const SESSION_KEY: &str = "agent-trajectory-v1";
const MAX_OVERLAYS: usize = 256;
const MAX_INTERVENTIONS: usize = 32;

fn clean(text: &str, max_chars: usize, multiline: bool) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars * 2));
    for ch in text.chars() {
        if multiline && (ch == '\n' || ch == '\t') {
            out.push(ch);
        } else if ch == '\n' || ch == '\r' || ch == '\t' {
            out.push(' ');
        } else if !ch.is_control()
            && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            out.push(ch);
        }
    }
    let cleaned = out.replace("rd:v", "version ");
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(max_chars).collect()
    }
}

fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SteerMode {
    /// Advance along the current line to the next research stage.
    #[default]
    Continue,
    /// Human redirects the AI away from the current direction.
    Redirect,
    /// Human asks the AI to revise the hypothesis and retry a failed point.
    Retry,
}

impl SteerMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Continue => tr!("Continue", "继续推进"),
            Self::Redirect => tr!("Redirect", "调整方向"),
            Self::Retry => tr!("Retry after failure", "针对失败重试"),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Continue => {
                "Mode: Continue. Keep the current research direction, absorb the human instruction, and advance one concrete research stage (hypothesis -> minimal experiment design or code step -> expected criterion)."
            }
            Self::Redirect => {
                "Mode: Redirect. The human wants to steer away from the current direction. Pivot to a materially different baseline, dataset, metric or implementation route that honors the human instruction and explain what old assumption is dropped."
            }
            Self::Retry => {
                "Mode: Retry after failure. Treat the prior point as failed or unsatisfactory. First isolate the root cause from the failure evidence, then propose a revised hypothesis and the smallest controlled retry that tests it without repeating the failed configuration."
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Intervention {
    pub id: Uuid,
    pub instruction: String,
    pub mode: SteerMode,
    pub sent: bool,
    pub answered: bool,
    pub result: String,
    pub unix_seconds: i64,
}

impl Default for Intervention {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            instruction: String::new(),
            mode: SteerMode::Continue,
            sent: false,
            answered: false,
            result: String::new(),
            unix_seconds: now_unix(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Analysis {
    pub summary: String,
    pub next_step: String,
    pub hypothesis: String,
    pub criterion: String,
    pub model: String,
    pub unix_seconds: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Overlay {
    pub analysis: Option<Analysis>,
    pub note: String,
    pub interventions: Vec<Intervention>,
}

impl Overlay {
    fn bounded(&mut self) {
        self.note = clean(&self.note, 4_000, true);
        self.interventions
            .retain(|i| !i.instruction.trim().is_empty());
        if self.interventions.len() > MAX_INTERVENTIONS {
            let drop = self.interventions.len() - MAX_INTERVENTIONS;
            self.interventions.drain(..drop);
        }
        for item in &mut self.interventions {
            item.instruction = clean(&item.instruction, 1_500, true);
            item.result = clean(&item.result, 16_000, true);
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Ledger {
    pub overlays: BTreeMap<String, Overlay>,
    pub drafts: BTreeMap<String, String>,
}

impl Ledger {
    pub fn load(store: &Store, key: &str) -> Self {
        store
            .get::<Self>(Table::Session, key, SESSION_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save(&mut self, store: &Store, key: &str) {
        for overlay in self.overlays.values_mut() {
            overlay.bounded();
        }
        while self.overlays.len() > MAX_OVERLAYS {
            // BTreeMap keys are content hashes/UUIDs, not timestamps; trim lexicographically
            // oldest insertion order is not required, cap size deterministically.
            if let Some(first) = self.overlays.keys().next().cloned() {
                self.overlays.remove(&first);
            } else {
                break;
            }
        }
        self.drafts.retain(|k, v| {
            self.overlays.contains_key(k) || !v.trim().is_empty() && v.len() <= 6_000
        });
        if self.drafts.len() > MAX_OVERLAYS {
            if let Some(first) = self.drafts.keys().next().cloned() {
                self.drafts.remove(&first);
            }
        }
        let _ = store.put(Table::Session, key, SESSION_KEY, self);
    }

    pub fn overlay_mut(&mut self, point_key: &str) -> &mut Overlay {
        self.overlays.entry(point_key.to_owned()).or_default()
    }

    pub fn draft(&self, point_key: &str) -> &str {
        self.drafts.get(point_key).map(String::as_str).unwrap_or("")
    }

    pub fn set_draft(&mut self, point_key: &str, value: String) {
        if value.trim().is_empty() {
            self.drafts.remove(point_key);
        } else {
            self.drafts
                .insert(point_key.to_owned(), clean(&value, 1_500, true));
        }
    }

    /// Record a human stage intervention locally before any model request is sent.
    pub fn record_intervention(
        &mut self,
        point_key: &str,
        mode: SteerMode,
        instruction: &str,
    ) -> Result<Uuid, String> {
        let instruction = clean(instruction, 1_500, true);
        if instruction.is_empty() {
            return Err(tr!(
                "Enter an instruction for the AI at this stage.",
                "请填写这一环节给 AI 的引导指令。"
            )
            .into());
        }
        protect_secrets(&instruction).map_err(|e| e.to_string())?;
        let id = Uuid::new_v4();
        let overlay = self.overlay_mut(point_key);
        overlay.interventions.push(Intervention {
            id,
            instruction,
            mode,
            unix_seconds: now_unix(),
            ..Default::default()
        });
        self.drafts.remove(point_key);
        Ok(id)
    }

    pub fn attach_analysis(&mut self, point_key: &str, outcome: &OutcomePayload, model: &str) {
        let analysis = Analysis {
            summary: clean(&outcome.analysis, 4_000, true),
            next_step: clean(&outcome.next_step, 2_000, true),
            hypothesis: clean(&outcome.hypothesis, 800, true),
            criterion: clean(&outcome.criterion, 600, true),
            model: clean(model, 120, false),
            unix_seconds: now_unix(),
        };
        self.overlay_mut(point_key).analysis = Some(analysis);
    }

    pub fn complete_intervention(&mut self, point_key: &str, intervention_id: Uuid, answer: &str) {
        if let Some(overlay) = self.overlays.get_mut(point_key) {
            if let Some(item) = overlay
                .interventions
                .iter_mut()
                .find(|i| i.id == intervention_id)
            {
                item.sent = true;
                item.answered = true;
                item.result = clean(answer, 16_000, true);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointStatus {
    Succeeded,
    Failed,
    Active,
    Awaiting,
    Draft,
}

impl PointStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Succeeded => tr!("Succeeded", "成功/完成"),
            Self::Failed => tr!("Failed", "失败/受阻"),
            Self::Active => tr!("In progress", "推进中"),
            Self::Awaiting => tr!("Needs your call", "待你干预"),
            Self::Draft => tr!("Draft", "准备草案"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointKind {
    WarmStart,
    Plan,
    Task,
    Document,
}

impl PointKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::WarmStart => tr!("Warm Start", "启动准备"),
            Self::Plan => tr!("Plan version", "方案版本"),
            Self::Task => tr!("Research task", "研究任务"),
            Self::Document => tr!("Milestone", "研究文档"),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Point {
    pub key: String,
    pub kind: PointKind,
    pub title: String,
    pub subtitle: String,
    pub status: PointStatus,
    pub facts: String,
    pub context: String,
    pub parents: Vec<String>,
    pub unix_seconds: i64,
}

fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => tr!("Queued", "排队中"),
        RunStatus::Running => tr!("Running", "运行中"),
        RunStatus::Succeeded => tr!("Run succeeded", "运行成功"),
        RunStatus::Failed => tr!("Run failed (non-zero exit)", "运行失败（非零退出）"),
        RunStatus::Cancelled => tr!("Run cancelled", "运行已取消"),
        RunStatus::TimedOut => tr!("Run timed out", "运行超时"),
        RunStatus::Interrupted => tr!("Run interrupted", "运行被中断"),
    }
}

/// Pure projection of research points. Order is deterministic, newest first.
pub(crate) fn project_points(
    project_id: ProjectId,
    warm: &warm_start::Session,
    commits: &[Commit],
    records: &[Record],
    book: &Book,
) -> Vec<Point> {
    let mut points = Vec::new();
    if let Some(plan) = &warm.plan {
        let title = clean(&plan.problem, 120, false);
        let facts = format!(
            "{}: {} · {}: {} · {} {}",
            tr!("Baselines", "基线"),
            plan.baselines.iter().filter(|i| i.chosen).count(),
            tr!("Datasets", "数据集"),
            plan.datasets.iter().filter(|i| i.chosen).count(),
            tr!("Stack", "技术栈"),
            clean(&plan.coding.stack, 60, false)
        );
        points.push(Point {
            key: format!("warm:{project_id}"),
            kind: PointKind::WarmStart,
            title: if title.is_empty() {
                tr!("Warm Start preparation", "Warm Start 启动准备").into()
            } else {
                title
            },
            subtitle: if warm.applied {
                tr!("Applied to project brief", "已写入课题概况").into()
            } else {
                tr!("Draft awaiting confirmation", "草案待确认").into()
            },
            status: if warm.applied {
                PointStatus::Succeeded
            } else {
                PointStatus::Draft
            },
            facts,
            context: format!(
                "Warm Start 方案：{}\n场景：{}\n主指标：{}\n编码策略：{}\n评测契约：{}",
                plan.problem,
                plan.scenario,
                plan.metric,
                plan.coding.strategy,
                plan.coding.evaluator
            ),
            parents: Vec::new(),
            unix_seconds: 0,
        });
    }
    for commit in commits {
        let plan = &commit.plan;
        let failed_run = plan.run.as_ref().is_some_and(|r| {
            matches!(
                r.status,
                RunStatus::Failed
                    | RunStatus::Cancelled
                    | RunStatus::TimedOut
                    | RunStatus::Interrupted
            )
        });
        let running = plan
            .run
            .as_ref()
            .is_some_and(|r| matches!(r.status, RunStatus::Queued | RunStatus::Running))
            || plan.status == PlanStatus::Exploring;
        let (status, status_label) = if plan.outcome == Outcome::Failed
            || plan.status == PlanStatus::DeadEnd
            || failed_run
        {
            (PointStatus::Failed, tr!("Failed", "失败/受阻"))
        } else if plan.outcome == Outcome::Succeeded {
            (PointStatus::Succeeded, tr!("Succeeded", "成功"))
        } else if running {
            (PointStatus::Active, tr!("In progress", "推进中"))
        } else {
            (
                PointStatus::Awaiting,
                tr!("Awaiting outcome judgment", "待判断成效"),
            )
        };
        let mut facts = String::new();
        if !plan.reason.trim().is_empty() {
            facts.push_str(&format!(
                "{}：{}",
                tr!("Recorded reason", "已记录原因"),
                plan.reason.trim()
            ));
        }
        if let Some(run) = &plan.run {
            if !facts.is_empty() {
                facts.push_str(" · ");
            }
            facts.push_str(run_status_label(run.status));
            if run.status == RunStatus::Failed {
                facts.push_str(tr!(
                    " (non-zero exit; printed digits ignored)",
                    "（非零退出，日志中的数字不算有效指标）"
                ));
            }
        }
        if facts.is_empty() {
            facts.push_str(status_label);
        }
        points.push(Point {
            key: format!("plan:{}", commit.id),
            kind: PointKind::Plan,
            title: clean(&plan.message, 120, false),
            subtitle: format!("{} · {status_label}", plan_status_label(plan.status)),
            status,
            facts: clean(&facts, 600, false),
            context: format!(
                "方案改动：{}\n动机：{}\n关联运行假设：{}\n记录原因：{}",
                plan.message,
                plan.motivation,
                plan.run.as_ref().map(|r| r.title()).unwrap_or("无"),
                plan.reason
            ),
            parents: plan.parents.iter().map(|p| format!("plan:{p}")).collect(),
            unix_seconds: commit.unix_seconds,
        });
    }
    for record in records {
        let task = &record.task;
        let status = match task.state {
            rd_research::TaskState::Completed => PointStatus::Succeeded,
            rd_research::TaskState::Failed
            | rd_research::TaskState::Cancelled
            | rd_research::TaskState::Interrupted => PointStatus::Failed,
            rd_research::TaskState::Working | rd_research::TaskState::Ready => PointStatus::Active,
            rd_research::TaskState::AwaitingUser => PointStatus::Awaiting,
        };
        let last_answer = record.rounds.iter().rev().find_map(|r| {
            r.output
                .as_deref()
                .and_then(|o| o.answer.as_ref())
                .map(|a| a.text.as_str())
        });
        let mut facts = record.note.trim().to_owned();
        if let Some(answer) = last_answer
            && !answer.trim().is_empty()
        {
            if !facts.is_empty() {
                facts.push_str(" · ");
            }
            facts.push_str(&clean(answer, 200, false));
        }
        let ts = record
            .rounds
            .last()
            .and_then(|r| r.route.as_ref())
            .map(|_| commit_like_unix(record))
            .unwrap_or_else(|| commit_like_unix(record));
        points.push(Point {
            key: format!("task:{}", task.id),
            kind: PointKind::Task,
            title: clean(&record.query, 120, false),
            subtitle: format!("{} · {}", goal_label(task.goal), stage_label(task.stage)),
            status,
            facts: clean(&facts, 600, false),
            context: format!(
                "任务目标类型：{}\n原始问题：{}\n当前阶段：{}（{}）\n最近模型回应摘要：{}",
                goal_label(task.goal),
                record.query,
                stage_label(task.stage),
                state_label(task.state),
                last_answer.unwrap_or("尚无")
            ),
            parents: Vec::new(),
            unix_seconds: ts,
        });
    }
    for node in &book.nodes {
        if node.text.outcome != Outcome::Succeeded && node.text.outcome != Outcome::Failed {
            continue;
        }
        // Only show outcome-bearing chronicle milestones that are not already mirrored above.
        points.push(document_point(node));
    }
    points.sort_by(|a, b| {
        b.unix_seconds
            .cmp(&a.unix_seconds)
            .then_with(|| a.key.cmp(&b.key))
    });
    points
}

fn commit_like_unix(record: &Record) -> i64 {
    // Deterministic fallback preserving record order without inventing timestamps.
    record.order.min(i64::MAX as u64) as i64
}

pub(crate) fn point_from_node(node: &Node) -> Point {
    document_point(node)
}

fn document_point(node: &Node) -> Point {
    let failed = node.text.outcome == Outcome::Failed;
    Point {
        key: format!("doc:{}", node.id),
        kind: PointKind::Document,
        title: clean(&node.text.title, 120, false),
        subtitle: format!(
            "{} · {}",
            node.text.kind.label(),
            if failed {
                tr!("Failed", "失败")
            } else {
                tr!("Succeeded", "成功")
            }
        ),
        status: if failed {
            PointStatus::Failed
        } else {
            PointStatus::Succeeded
        },
        facts: if failed && node.text.reason.trim().is_empty() {
            clean(&node.text.body, 200, false)
        } else {
            clean(&node.text.reason, 400, false)
        },
        context: format!(
            "文档类型：{}\n内容：\n{}",
            node.text.kind.label(),
            clean(&node.text.body, 2_000, true)
        ),
        parents: node.parents.iter().map(|p| format!("doc:{p}")).collect(),
        unix_seconds: node.unix_seconds,
    }
}

// ---- Structured model reply payload for trajectory analysis / intervention turns ----

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct OutcomePayload {
    #[serde(alias = "cause", alias = "reason")]
    pub analysis: String,
    #[serde(default)]
    pub verdict: String,
    #[serde(alias = "next", alias = "next_action")]
    pub next_step: String,
    #[serde(default)]
    pub hypothesis: String,
    #[serde(default, alias = "expected", alias = "metric")]
    pub criterion: String,
}

const OPEN: &str = "<rd-trajectory>";
const END: &str = "</rd-trajectory>";

/// Extract and strip `<rd-trajectory>` from a trajectory turn answer.
pub(crate) fn extract(raw: &mut String) -> Option<OutcomePayload> {
    let start = raw.rfind(OPEN)?;
    let after_open = start + OPEN.len();
    let rel_end = raw.get(after_open..)?.find(END)?;
    let end = after_open + rel_end;
    let inner = raw.get(after_open..end)?.trim().to_owned();
    raw.replace_range(start..end + END.len(), "");
    let trimmed_end = raw.trim_end().len();
    raw.truncate(trimmed_end);
    let parsed = serde_json::from_str::<OutcomePayload>(&inner)
        .ok()
        .or_else(|| {
            let first = inner.find('{')?;
            let last = inner.rfind('}')?;
            (last > first)
                .then(|| serde_json::from_str::<OutcomePayload>(&inner[first..=last]).ok())
                .flatten()
        })?;
    let out = OutcomePayload {
        analysis: clean(&parsed.analysis, 4_000, true),
        verdict: clean(&parsed.verdict, 60, false),
        next_step: clean(&parsed.next_step, 2_000, true),
        hypothesis: clean(&parsed.hypothesis, 800, false),
        criterion: clean(&parsed.criterion, 600, false),
    };
    if out.analysis.trim().is_empty() && out.next_step.trim().is_empty() {
        return None;
    }
    protect_secrets(&out.analysis)
        .is_ok()
        .then(|| protect_secrets(&out.next_step).is_ok())
        .unwrap_or(false)
        .then_some(out)
}

pub(crate) const SYSTEM_RULES: &str = "\n[Agent trajectory turn] The human is steering an ongoing AI scientific research process. Each research point has real context and local observations (run status, metric comparison or failure stage). Your job: (1) explain success or failure causes honestly, separating verified facts from hypotheses, never treating a non-zero exit's printed numbers as valid metrics and never inventing unmeasured numbers; (2) respond to the human's stage instruction concretely as their research collaborator, advancing the project by proposing the smallest informative next hypothesis, experimental comparison (baseline, dataset, metric direction/unit, controls, seeds) or code change; (3) never claim you ran experiments or modified files. Write in Chinese with method/dataset names in original form, in clear Markdown. Do NOT output <rd-documents> or rd-propose markers. End your whole reply with a new line <rd-trajectory> and ONE JSON object (no code fence) followed by </rd-trajectory>, keys: analysis (string, root-cause summary of why the point succeeded or failed and why your next step follows), verdict (string, e.g. 成功/失败/待验证), next_step (string, concrete next action for the AI to execute next), hypothesis (string, falsifiable hypothesis for the next step), criterion (string, metric, direction and pass/stop threshold). JSON strings must not contain <, >, backticks, http URLs or local file paths.";

fn overlay_brief(overlay: Option<&Overlay>) -> String {
    let Some(overlay) = overlay else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(analysis) = &overlay.analysis {
        out.push_str(&format!(
            "\n此前 AI 归因摘要：{}\n此前建议下一步：{}",
            analysis.summary, analysis.next_step
        ));
    }
    let recent: Vec<&Intervention> = overlay.interventions.iter().rev().take(3).collect();
    if !recent.is_empty() {
        out.push_str("\n最近的人工干预（新→旧）：");
        for item in recent.into_iter().rev() {
            out.push_str(&format!(
                "\n- 人指令：{}（结果已回：{}）",
                item.instruction,
                if item.answered { "是" } else { "否" }
            ));
        }
    }
    out
}

pub(crate) fn analysis_prompt(point: &Point, overlay: Option<&Overlay>) -> String {
    format!(
        "请分析以下研究点的结果成因与下一步研究方向，这是一个研究轨迹节点。\n研究点类型：{}\n标题/目标：{}\n状态：{}\n本地观测事实：{}\n背景与上下文：\n{}{}\n\n请解释为什么成功/失败（区分已由观测证实的原因与待验证猜测），并给出下一步最该做的一件事与判据。最后按约定输出 <rd-trajectory> 结构块。",
        point.kind.label(),
        clean_hint(&point.title, 120),
        point.status.label(),
        clean_hint(&point.facts, 300),
        clean_hint(&point.context, 900),
        overlay_brief(overlay)
    )
}

pub(crate) fn intervention_prompt(
    point: &Point,
    overlay: Option<&Overlay>,
    mode: SteerMode,
    instruction: &str,
) -> String {
    let instruction = clean(instruction, 1_500, true);
    format!(
        "这是人在 Agent 研究轨迹上的一次环节干预。请结合研究点上下文、既有成败事实和人的指令，把研究往前推进一步。\n研究点类型：{}\n标题/目标：{}\n当前状态：{}\n本地观测事实：{}\n背景与上下文：\n{}{}\n\n人的环节干预方式：{}\n{}\n人的具体指令（请优先遵循）：\n{}\n\n请在你的回复里直接给出：1) 对当前研究点成败或阶段状态的简短判断；2) 按人的指令修订后的研究方案或实验设计（写清自变量、基线/数据集、主指标与单位方向、控制条件、seed）；3) 下一步具体执行步骤与停止/回滚判据。最后按约定输出 <rd-trajectory> 结构块。",
        point.kind.label(),
        clean_hint(&point.title, 120),
        point.status.label(),
        clean_hint(&point.facts, 300),
        clean_hint(&point.context, 900),
        overlay_brief(overlay),
        mode.label(),
        mode.hint(),
        instruction
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::research::steering::check_input;

    #[test]
    fn failed_points_are_projected_and_accept_human_interventions() {
        let mut commit_plan = super::super::versions::Plan::new(PlanStatus::DeadEnd, Vec::new());
        commit_plan.message = "HNSW ef 调参尝试".into();
        commit_plan.outcome = Outcome::Failed;
        commit_plan.reason = "recall 提升 0.1% 但内存翻倍".into();
        let commit = Commit {
            id: Uuid::new_v4(),
            unix_seconds: 10,
            plan: commit_plan,
        };
        let warm = warm_start::Session::default();
        let book = Book::default();
        let points = project_points(ProjectId::new(), &warm, &[commit], &[], &book);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].status, PointStatus::Failed);
        assert!(points[0].facts.contains("内存翻倍"));

        let mut ledger = Ledger::default();
        let id = ledger
            .record_intervention(
                &points[0].key,
                SteerMode::Retry,
                "放弃堆内存，改测稀疏量化重排",
            )
            .unwrap();
        let _ = id;
        ledger.complete_intervention(&points[0].key, id, "建议先验证 PQ 码本重训练。");
        let prompt = intervention_prompt(
            &points[0],
            ledger.overlays.get(&points[0].key),
            SteerMode::Retry,
            "放弃堆内存，改测稀疏量化重排",
        );
        check_input(&prompt).expect("trajectory prompt passes privacy/path checks");
        assert!(prompt.contains("稀疏量化重排"));
    }

    #[test]
    fn trajectory_block_is_extracted_and_bounded_without_secrets() {
        let mut raw = "正文分析。\n<rd-trajectory>{\"analysis\":\"父实验与候选 ef 不同导致召回不可比\",\"verdict\":\"口径不一致\",\"next_step\":\"固定 ef=200 只改 M\",\"hypothesis\":\"同 ef 下 M 主导图连通性\",\"criterion\":\"recall@10\"}</rd-trajectory>".to_owned();
        let payload = extract(&mut raw).expect("valid trajectory payload");
        assert_eq!(raw, "正文分析。");
        assert!(payload.analysis.contains("不可比"));
        assert_eq!(payload.hypothesis, "同 ef 下 M 主导图连通性");

        let mut bad = "<rd-trajectory>{\"analysis\":\"\"}</rd-trajectory>".to_owned();
        assert!(extract(&mut bad).is_none());
        assert!(!bad.contains("<rd-trajectory>"));
    }
}
