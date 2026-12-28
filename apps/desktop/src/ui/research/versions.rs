//! Project plan navigation and review. Only an explicit save appends a revision.
mod brief;
mod graph;
mod inspector;
mod papers;
#[cfg(test)]
mod tests;

use crate::{
    desk::Desk,
    flow::research::{
        Project,
        versions::{self as flow, Commit, History, Plan, Reply, RunLink, Status, Update},
    },
    ui::kit::{self, icons},
};
use egui::{Align, Rect, ScrollArea, Sense, Ui, UiBuilder};
use graph::Graph;
pub(super) use graph::Graph as Layout;
use rd_core::{DeskError, ProjectId, WorkspaceId, tr, trf};
use std::sync::Arc;
use time::OffsetDateTime;
use tokio::sync::oneshot::error::TryRecvError;

#[derive(Default)]
pub(super) struct Versions {
    pub(super) document_jump: Option<uuid::Uuid>,
    binding: Option<(WorkspaceId, ProjectId)>,
    pending: Option<Reply>,
    seen: u64,
    history: Option<Arc<History>>,
    adopted: Option<usize>,
    pending_runs: Option<Reply<Vec<Arc<RunLink>>>>,
    last_edit_frame: Option<u64>,
    runs: Vec<Arc<RunLink>>,
    run_error: Option<String>,
    error: Option<String>,
    graph: Option<Graph>,
    selected: usize,
    reveal: bool,
    draft: Option<Plan>,
    // History navigation suspends a review or an explicit edit without changing the draft.
    browsing: bool,
    editing: bool,
}

/// Recorded failures only: an incomplete (e.g. pending-run) version is not a caution.
fn failed_plan(plan: &Plan) -> bool {
    plan.outcome == flow::Outcome::Failed || plan.status == Status::DeadEnd
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Baseline => tr!("Initial solution", "基础方案"),
        Status::Proposed => tr!("Proposed", "提议方案"),
        Status::Exploring => tr!("Exploring", "探索中"),
        Status::DeadEnd => tr!("Dead end", "行不通"),
        Status::Combined => tr!("Combined", "合并方案"),
    }
}

fn timestamp(node: &Commit, compact: bool) -> String {
    let date = OffsetDateTime::from_unix_timestamp(node.unix_seconds).expect("validated timestamp");
    if compact {
        date.date().to_string()
    } else {
        format!(
            "{} {:02}:{:02}:{:02} UTC",
            date.date(),
            date.hour(),
            date.minute(),
            date.second()
        )
    }
}

// Keep a bounded, editable first line even when the handoff is a multi-paragraph note.
fn summary(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(flow::MESSAGE_LIMIT));
    let mut remaining = flow::MESSAGE_LIMIT;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            space = !out.is_empty();
            continue;
        }
        let needed = 1 + usize::from(space);
        if needed > remaining {
            break;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
        remaining -= needed;
        if remaining == 0 {
            break;
        }
    }
    out
}

impl Versions {
    /// Bind before consuming replies; a detached project's receiver cannot update this view.
    pub(super) fn sync(&mut self, cx: &Desk, ctx: &egui::Context) {
        if !cx.has_project() {
            if self.binding.is_some() {
                *self = Self::default();
            }
            return;
        }
        let binding = (cx.workspace_id, cx.project_id);
        if self.binding != Some(binding) {
            *self = Self {
                binding: Some(binding),
                ..Self::default()
            };
            self.refresh(cx, ctx);
        }
        self.poll();
        if self.pending.is_none() && self.seen != flow::changes() {
            self.refresh(cx, ctx);
        }
    }

    fn refresh(&mut self, cx: &Desk, ctx: &egui::Context) {
        self.seen = flow::changes();
        self.pending = Some(flow::load(cx, ctx));
        self.last_edit_frame = None;
        self.error = None;
    }

    /// Leave only the editable values with the project owner, not workers or pending actions.
    pub(super) fn take_draft(&mut self) -> Option<Plan> {
        self.poll();
        let draft = self.draft.take();
        *self = Self::default();
        draft.filter(|plan| *plan != Plan::new(Status::Baseline, Vec::new()))
    }

    /// Restore after binding. Reopen in review, not in the correction form.
    pub(super) fn restore_draft(&mut self, plan: Plan) {
        self.draft = Some(plan);
        self.browsing = false;
        self.editing = false;
        if let Some(history) = self.history.clone() {
            self.restore_selection(&history);
            self.reveal = true;
        }
    }

    /// A borrowed, project-local snapshot. The second value is not the inspected card.
    pub(super) fn snapshot(&self) -> Option<(&History, Option<usize>)> {
        Some((self.history.as_deref()?, self.adopted))
    }

    /// Report an archive failure separately from the absence of an initial solution.
    pub(super) fn issue_text(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Inspect a stored revision without losing a draft or switching the adopted version.
    pub(super) fn focus_node(&mut self, id: uuid::Uuid) -> rd_core::Result<()> {
        let index = self
            .history
            .as_ref()
            .and_then(|history| history.nodes().iter().position(|node| node.id == id))
            .ok_or_else(|| {
                DeskError::Missing(
                    tr!(
                        "Version unavailable. Refresh this project's history.",
                        "找不到此版本，请刷新本课题的方案历史。"
                    )
                    .into(),
                )
            })?;
        self.selected = index;
        self.browsing = self.draft.is_some();
        self.reveal = true;
        Ok(())
    }

    /// Prepare a reviewable branch; neither selection nor saving implies adoption.
    pub(super) fn draft_from_current(&mut self, message: &str) -> rd_core::Result<()> {
        let Some(history) = self.history.as_ref().filter(|_| self.pending.is_none()) else {
            return Err(DeskError::Unavailable(
                tr!(
                    "Wait for the solution history to load.",
                    "请先等方案历史加载完成。"
                )
                .into(),
            ));
        };
        let nodes = history.nodes();
        if self.draft.as_ref().is_some_and(|draft| {
            !nodes.is_empty() || *draft != Plan::new(Status::Baseline, Vec::new())
        }) {
            self.browsing = false;
            return Err(DeskError::Conflict(
                tr!(
                    "Finish or cancel the unsaved version before starting another.",
                    "已有未保存的版本，请先完成或取消该草稿。"
                )
                .into(),
            ));
        }
        let parent = self
            .adopted
            .or_else(|| nodes.iter().rposition(|node| !failed_plan(&node.plan)));
        let mut plan = if let Some(i) = parent {
            self.selected = i;
            Plan::new(Status::Proposed, vec![nodes[i].id])
        } else {
            Plan::new(Status::Baseline, vec![])
        };
        plan.message = summary(message);
        self.draft = Some(plan);
        self.browsing = false;
        self.editing = false;
        self.reveal = true;
        Ok(())
    }

    /// Preview the document's explanation and source, never as verified evidence.
    pub(super) fn draft_with_reason(
        &mut self,
        document: uuid::Uuid,
        summary: &str,
        motivation: &str,
        outcome: flow::Outcome,
        reason: &str,
    ) -> rd_core::Result<()> {
        self.draft_from_current(summary)?;
        let draft = self.draft.as_mut().expect("draft was just created");
        draft.document = Some(document);
        draft.motivation = motivation.trim().chars().take(flow::NOTE_LIMIT).collect();
        draft.outcome = outcome;
        draft.reason = reason.trim().chars().take(flow::NOTE_LIMIT).collect();
        Ok(())
    }

    pub(super) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project) {
        self.sync(cx, ui.ctx());
        let Some(binding) = self.binding else {
            kit::muted(
                ui,
                tr!(
                    "Select a project to view its plan history.",
                    "请选择课题以查看方案历史。"
                ),
            );
            return;
        };
        if self.draft.is_some() && self.editing && !self.browsing {
            let frame = ui.ctx().cumulative_frame_nr();
            if self
                .last_edit_frame
                .is_none_or(|last| frame.saturating_sub(last) > 1)
            {
                self.pending_runs = Some(flow::runs(cx, ui.ctx()));
                self.run_error = None;
            }
            self.last_edit_frame = Some(frame);
        } else {
            self.last_edit_frame = None;
        }
        ui.push_id(("plan-versions", binding), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.label(kit::emphasis(tr!("Solution history", "方案历史"), 20.));
                if let Some(history) = &self.history {
                    let count = history.nodes().len();
                    if count != 0 {
                        kit::muted(ui, &trf!("{count} revisions", "{count} 个版本"));
                    }
                    if let Some(i) = self.adopted {
                        let label = trf!("Current: V{i}", "当前方案：V{i}");
                        if kit::action(ui, icons::CHECK, &label).clicked() {
                            self.selected = i;
                            self.browsing = self.draft.is_some();
                            self.reveal = true;
                        }
                    } else if count > 0 {
                        kit::muted(ui, tr!("None adopted", "尚未采用方案"));
                    }
                    if count > 0 && self.draft.is_some() {
                        let label = if self.browsing {
                            tr!("Resume draft", "返回草稿")
                        } else {
                            tr!("Inspect history", "查看历史版本")
                        };
                        if kit::action(ui, icons::GIT_BRANCH, label).clicked() {
                            self.browsing = !self.browsing;
                            if !self.browsing
                                && let Some(id) =
                                    self.draft.as_ref().and_then(|p| p.parents.first())
                                && let Some(i) = history.nodes().iter().position(|n| n.id == *id)
                            {
                                self.selected = i;
                            }
                            self.reveal = true;
                        }
                    }
                    if count > 1
                        && (self.draft.is_none() || self.browsing)
                        && kit::action(ui, icons::ARROW_RIGHT, tr!("Latest", "最新版本")).clicked()
                    {
                        self.selected = count - 1;
                        self.reveal = true;
                    }
                }
                if self.pending.is_some() {
                    ui.spinner();
                } else if kit::tool(
                    ui,
                    icons::ARROW_CLOCKWISE,
                    tr!("Refresh history and runs", "刷新方案和运行记录"),
                )
                .clicked()
                {
                    self.refresh(cx, ui.ctx());
                }
            });
            ui.separator();
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if self.history.is_some() {
                ui.add_enabled_ui(self.pending.is_none(), |ui| self.content(ui, cx, prefs));
            }
        });
    }

    fn poll(&mut self) {
        if let Some(reply) = &mut self.pending_runs {
            match reply.try_recv() {
                Err(TryRecvError::Empty) => {}
                result => {
                    self.pending_runs = None;
                    self.runs.clear();
                    match result {
                        Ok(Ok(runs)) => self.runs = runs,
                        Ok(Err(err)) => self.run_error = Some(err.to_string()),
                        Err(_) => {
                            self.run_error = Some(
                                tr!(
                                    "Run list interrupted. Refresh to retry.",
                                    "运行列表加载中断，请刷新重试。"
                                )
                                .into(),
                            );
                        }
                    }
                }
            }
        }
        let Some(reply) = &mut self.pending else {
            return;
        };
        let result = reply.try_recv();
        if matches!(result, Err(TryRecvError::Empty)) {
            return;
        }
        self.pending = None;
        self.error = None;
        let history = match result {
            Ok(Ok(Update::Loaded(history))) => {
                self.restore_selection(&history);
                history
            }
            Ok(Ok(Update::Saved(history))) => {
                self.seen = self.seen.wrapping_add(1);
                self.draft = None;
                self.browsing = false;
                self.selected = history.nodes().len() - 1;
                history
            }
            Ok(Ok(Update::Adopted(history))) => {
                self.seen = self.seen.wrapping_add(1);
                self.adopted = history.adopted_index();
                self.history = Some(Arc::new(history));
                return;
            }
            Ok(Err(error)) => {
                self.error = Some(error.to_string());
                return;
            }
            Err(_) => {
                self.error = Some(
                    tr!(
                        "Request interrupted. Refresh to check the saved revisions.",
                        "操作中断，请刷新查看已保存的版本。"
                    )
                    .into(),
                );
                return;
            }
        };
        // The home screen only consumes the snapshot, not the potentially large layout.
        self.graph = None;
        self.adopted = history.adopted_index();
        self.history = Some(Arc::new(history));
        self.reveal = true;
    }

    fn restore_selection(&mut self, history: &History) {
        let nodes = history.nodes();
        if nodes.is_empty() {
            self.selected = 0;
            self.browsing = false;
            return;
        }
        // A save may have finished after its original receiver was dropped. Match its UUID
        // AND contents: earlier identical plans or subsequent edits must not consume a draft.
        if let Some(plan) = &mut self.draft
            && let Some(id) = plan.submitted
            && let Some(index) = nodes.iter().position(|node| node.id == id)
        {
            plan.submitted = None;
            if *plan == nodes[index].plan {
                self.draft = None;
                self.selected = index;
                self.browsing = false;
                return;
            }
        }
        let previous = self
            .history
            .as_ref()
            .and_then(|old| old.nodes().get(self.selected));
        self.selected = previous
            .and_then(|old| nodes.iter().position(|node| node.id == old.id))
            .or_else(|| history.adopted_index())
            .unwrap_or(nodes.len() - 1);
        if self.draft.as_ref() == Some(&Plan::new(Status::Baseline, Vec::new())) {
            self.draft = None;
        }
        if let Some(plan) = &mut self.draft {
            // Refresh after a conflict preserves the user's words, never silently reparents them.
            let count = plan.parents.len();
            plan.parents
                .retain(|id| nodes.iter().any(|node| node.id == *id));
            if plan.status == Status::Baseline || count != plan.parents.len() {
                if plan.status == Status::Baseline {
                    plan.status = Status::Proposed;
                }
                self.error = Some(
                    tr!(
                        "History changed. Review the parent versions before saving this draft.",
                        "方案历史已变化，请核对草稿的父版本后再保存。"
                    )
                    .into(),
                );
            }
            if !self.browsing
                && let Some(parent) = plan.parents.first()
                && let Some(i) = nodes.iter().position(|node| node.id == *parent)
            {
                self.selected = i;
            }
        }
    }

    fn content(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project) {
        let Some(history) = self.history.as_ref() else {
            return;
        };
        let nodes = history.nodes();
        if nodes.is_empty() && self.draft.is_none() {
            kit::workspace_start(
                ui,
                icons::GIT_BRANCH,
                tr!("No saved versions yet", "暂无已保存的版本"),
                tr!(
                    "Discuss your approach in chat. You can review the version AI prepares before saving it here.",
                    "在对话中讨论方案。AI 整理出的版本经你查看并保存后，会出现在这里。"
                ),
                |ui| {
                    if ui.link(tr!("Continue in chat", "回到对话")).clicked() {
                        cx.emit(crate::desk::Intent::OpenAgentChat);
                    }
                    ui.menu_button(tr!("Advanced", "高级"), |ui| {
                        if kit::action(
                            ui,
                            icons::PENCIL_LINE,
                            tr!("Enter V0 manually", "手动补录 V0"),
                        )
                        .clicked()
                        {
                            self.draft = Some(Plan::new(Status::Baseline, vec![]));
                            self.editing = true;
                            ui.close();
                        }
                    });
                },
            );
            return;
        }
        let draft_visible = self.draft.is_some() && !self.browsing;
        let editing = draft_visible && self.editing;
        let graph = self.graph.get_or_insert_with(|| Graph::new(nodes));
        graph.adopted = self.adopted;
        let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let details = if nodes.is_empty() {
            let width = area.width().min(660.);
            Rect::from_center_size(area.center(), egui::vec2(width, area.height()))
        } else {
            let (canvas, details) = split(ui, area);
            let mut view = pane(ui, "canvas", canvas);
            let picked = graph.show(
                &mut view,
                nodes,
                self.selected,
                self.draft
                    .as_ref()
                    .filter(|_| draft_visible)
                    .map(|plan| plan.parents.as_slice()),
                std::mem::take(&mut self.reveal),
            );
            if let Some(i) = picked {
                if let Some(plan) = self.draft.as_mut().filter(|_| editing) {
                    // Failed versions stay inspectable but can never become parents here.
                    if !failed_plan(&nodes[i].plan) {
                        let id = nodes[i].id;
                        if plan.status != Status::Combined {
                            plan.parents.clear();
                            plan.parents.push(id);
                        } else if plan.parents.contains(&id) {
                            plan.parents.retain(|&parent| parent != id);
                        } else {
                            plan.parents.push(id);
                        }
                    }
                } else {
                    self.selected = i;
                    self.browsing = self.draft.is_some();
                }
            }
            details
        };
        let mut side = pane(ui, "revision", details);
        let action = ScrollArea::vertical()
            .id_salt(("details", draft_visible, editing, self.selected))
            .auto_shrink([false, false])
            .show(&mut side, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.spacing_mut().item_spacing.y = 6.;
                ui.add_space(8.);
                if let Some(plan) = self.draft.as_mut().filter(|_| editing) {
                    inspector::edit(
                        ui,
                        cx,
                        plan,
                        nodes,
                        &prefs.locations,
                        self.pending_runs.is_none().then_some(self.runs.as_slice()),
                        self.run_error.as_deref(),
                    )
                } else if let Some(plan) = self.draft.as_ref().filter(|_| !self.browsing) {
                    inspector::review(ui, plan, nodes)
                } else {
                    inspector::view(
                        ui,
                        cx,
                        nodes,
                        self.selected,
                        self.adopted,
                        self.draft.is_some(),
                        graph,
                    )
                }
            })
            .inner;
        let Some(action) = action else { return };
        self.error = None;
        match action {
            inspector::Action::Document(id) => self.document_jump = Some(id),
            inspector::Action::View(i) => {
                self.selected = i;
                self.browsing = self.draft.is_some();
                self.reveal = true;
            }
            inspector::Action::Edit => self.editing = true,
            inspector::Action::Start(status) => {
                if failed_plan(&nodes[self.selected].plan) {
                    self.error = Some(
                        tr!(
                            "A failed version cannot be branched from. Use it as a caution instead.",
                            "失败版本不能作分支起点，请将其作为参照使用。",
                        )
                        .into(),
                    );
                } else {
                    self.draft = Some(Plan::new(status, vec![nodes[self.selected].id]));
                    self.editing = true;
                    self.reveal = true;
                }
            }
            inspector::Action::Adopt => {
                self.pending = Some(flow::adopt(
                    cx,
                    ui.ctx(),
                    Arc::clone(history),
                    nodes[self.selected].id,
                ));
            }
            inspector::Action::Save => {
                if let Some(plan) = &mut self.draft {
                    plan.submitted = Some(uuid::Uuid::new_v4());
                    if plan.message.trim() != plan.message {
                        plan.message = plan.message.trim().to_owned();
                    }
                    self.pending = Some(flow::append(
                        cx,
                        ui.ctx(),
                        Arc::clone(history),
                        plan.clone(),
                    ));
                }
            }
            inspector::Action::Cancel => {
                self.draft = None;
                self.editing = false;
                self.reveal = true;
            }
        }
    }
}

fn pane(ui: &mut Ui, id: &'static str, bounds: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(bounds)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(bounds.intersect(ui.clip_rect()));
    child
}

// Each pane owns its scroll area. Narrow windows keep the graph above the editor.
fn split(ui: &Ui, bounds: Rect) -> (Rect, Rect) {
    let mut graph = bounds;
    let mut details = bounds;
    let line = ui.visuals().window_stroke;
    if bounds.width() >= 680. {
        let x = bounds.right() - (bounds.width() * 0.39).clamp(312., 428.);
        ui.painter().vline(x, bounds.y_range(), line);
        graph.max.x = x - 5.;
        details.min.x = x + 14.;
    } else {
        let y = bounds.top() + (bounds.height() * 0.40).min(320.);
        ui.painter().hline(bounds.x_range(), y, line);
        graph.max.y = y - 5.;
        details.min.y = y + 5.;
    }
    (graph, details)
}
