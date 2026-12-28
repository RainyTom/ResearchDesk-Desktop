//! Project-bound, in-memory conversations. Every thread owns its draft and result receiver.
mod activity;
mod controls;
mod grounding;
mod lookup;
mod pins;
pub(super) mod steward;
#[cfg(test)]
mod steward_tests;
#[cfg(test)]
mod tests;
mod trail;
mod view;

use crate::{
    desk::{Desk, Intent},
    flow::research::{
        Choices, Range, Sources,
        agent::{
            self, Exchange, GuidanceMode, GuidancePayload, PatchSources, Preview, Route, Target,
            TrailSnapshot,
        },
        chronicle::{self, Op, Trace, protocol::Report},
        scope, stale,
    },
    ui::{
        approval,
        kit::{self, icons},
    },
};
use egui::{ScrollArea, Ui};
use rd_core::*;
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Threads {
    pub(super) active: Chat,
    recent: Vec<Chat>,
    pins: pins::Pins,
    background_work: bool,
}

impl Threads {
    pub(super) fn mark_documented(
        &mut self,
        origin: &chronicle::Origin,
        kind: chronicle::Kind,
        id: uuid::Uuid,
    ) {
        if let Some(chat) = std::iter::once(&mut self.active)
            .chain(&mut self.recent)
            .find(|chat| chat.thread == origin.thread)
        {
            if let Some((i, mark)) = chat
                .turns
                .iter_mut()
                .find(|(_, mark)| mark.id == origin.turn)
            {
                if !mark.archived.contains(&kind) {
                    mark.archived.push(kind);
                }
                if *i + 1 == chat.history.len()
                    && chat.branch.is_some_and(|(subject, _)| subject == kind)
                {
                    chat.branch = Some((kind, id));
                }
            }
        }
    }

    pub(super) fn new_chat(&mut self, cx: &mut Desk) {
        let mut next = Chat::default();
        next.bind(cx.workspace_id, cx.project_id);
        next.focus = true;
        self.activate(next, cx);
    }

    fn select(&mut self, index: usize, cx: &mut Desk) {
        let next = self.recent.remove(index);
        self.activate(next, cx);
    }

    fn activate(&mut self, next: Chat, cx: &mut Desk) {
        // Only an already approved model turn may continue in the background.
        self.active.activity.team.leave();
        self.active.revoke_pending(cx);
        let previous = std::mem::replace(&mut self.active, next);
        if previous.has_content() {
            self.background_work |= previous.worker.is_some() || previous.activity.team.live();
            self.recent.push(previous);
        }
    }

    pub(super) fn tick(&mut self, ctx: &egui::Context, cx: &mut Desk) -> Vec<Op> {
        let mut documents = Vec::new();
        self.active.tick(ctx, cx);
        if let Some(op) = self.active.update.take() {
            documents.push(*op);
        }
        if self.background_work {
            self.background_work = false;
            for chat in &mut self.recent {
                if chat.worker.is_some() || chat.activity.team.live() {
                    chat.tick(ctx, cx);
                    if let Some(op) = chat.update.take() {
                        documents.push(*op);
                    }
                    self.background_work |= chat.worker.is_some() || chat.activity.team.live();
                }
            }
        }
        documents
    }

    /// Keep the text, selections and completed peer receipts but never park
    /// a worker, grant, pending action or in-flight child job in another
    /// scope. The whole parked set is restored only for its own binding.
    pub(super) fn suspend(&mut self, cx: &Desk) -> bool {
        for chat in std::iter::once(&mut self.active).chain(&mut self.recent) {
            chat.trail.pause();
            chat.stop(cx);
            chat.activity.team.suspend();
            chat.proposal = None;
            chat.focus = false;
            for draft in
                std::iter::once(&mut chat.input).chain(chat.queued.iter_mut().map(|d| &mut d.input))
            {
                for range in &mut draft.files {
                    range.editable = false;
                }
            }
        }
        self.background_work = false;
        self.active.has_content() || !self.recent.is_empty()
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk, visible: bool) -> bool {
        let fresh = !self.active.has_content();
        let new = kit::nav_row(
            ui,
            false,
            icons::NOTE_PENCIL,
            tr!("New chat", "新建会话"),
            None,
        )
        .clicked();
        if let Some(question) = self.pins.list(ui, cx) {
            self.new_chat(cx);
            self.active.seed(question, vec![]);
            return true;
        }
        let current = !fresh && self.active.row(ui, visible, &mut self.pins, cx);
        let mut selected = None;
        for (index, chat) in self.recent.iter().enumerate().rev() {
            if chat.row(ui, false, &mut self.pins, cx) {
                selected = Some(index);
            }
        }
        if new {
            self.new_chat(cx);
        } else if let Some(index) = selected {
            self.select(index, cx);
        }
        new || current || selected.is_some()
    }
}

struct Queued {
    input: Choices,
    local: Option<Box<lookup::Tray>>,
}

type Branch = (chronicle::Kind, uuid::Uuid);
struct TurnMark {
    id: TaskId,
    portable: bool,
    manuscript: bool,
    archived: Vec<chronicle::Kind>,
    branch: Option<Branch>,
    trail: Option<TrailSnapshot>,
    trail_edges: Vec<crate::flow::trail::Edge>,
    steward: Option<steward::StewardTurn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum GuidanceTarget {
    WarmStart,
    Trajectory {
        point_key: String,
        intervention_id: Option<uuid::Uuid>,
    },
}

pub(super) struct GuidanceOutcome {
    pub target: GuidanceTarget,
    pub payload: Option<GuidancePayload>,
    pub answer: String,
    pub model: String,
}

#[derive(Default)]
pub(super) struct Chat {
    activity: activity::Activity,
    mode: GuidanceMode,
    active_guidance: Option<GuidanceTarget>,
    pub(super) guidance_result: Option<GuidanceOutcome>,
    binding: Option<(WorkspaceId, ProjectId)>,
    thread: TaskId,
    editor: TaskId,
    focus: bool,
    composing: bool,
    route: Route,
    methods: crate::ui::conversation::methods::Picker,
    input: Choices,
    local: Option<Box<lookup::Tray>>,
    review_after_retrieval: bool,
    queued: VecDeque<Queued>,
    history: Vec<Arc<Exchange>>,
    turns: std::collections::BTreeMap<usize, TurnMark>,
    pub(super) branch: Option<Branch>,
    sending_branch: Option<Branch>,
    update: Option<Box<Op>>,
    pub(super) record: Option<(chronicle::Origin, Arc<Exchange>, Option<Branch>)>,
    pub(super) manuscript: Option<Arc<Exchange>>,
    preparing_writing: bool,
    linked: std::collections::BTreeMap<usize, (TaskId, Vec<usize>)>,
    cited: std::collections::BTreeMap<usize, crate::flow::library::references::References>,
    trail: crate::ui::conversation::trail::Pane,
    sending_trail: Option<TrailSnapshot>,
    auto_source: Option<TaskId>,
    jump: Option<usize>,
    first: usize,
    omit_history: bool,
    allow_runs: bool,
    // The outstanding action belongs to the last exchange. Only it needs the full send scope.
    proposal: Option<Scope>,
    sending_stamp: Option<crate::ui::conversation::selector::RouteStamp>,
    worker: Option<Worker>,
    pending: Option<Pending>,
    task: Option<TaskId>,
    error: String,
}

struct Pending {
    id: ProposalId,
    preview: Box<Preview>,
    citations: grounding::Selection,
}

enum Event {
    Picked(Range),
    Found(Box<lookup::Tray>),
    Prepared(Box<Preview>, grounding::Selection),
    Answered(
        Arc<Exchange>,
        Scope,
        usize,
        Report,
        Option<crate::ui::conversation::steward::StewardCall>,
        Option<GuidancePayload>,
    ),
    Review(Box<Intent>),
}

struct Worker {
    cancel: CancellationToken,
    rx: oneshot::Receiver<Result<Event>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Worker {
    fn start<F, Fut>(ctx: &egui::Context, cx: &Desk, make: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<Event>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let cancel = CancellationToken::new();
        let future = make(cancel.clone());
        let wake = ctx.clone();
        cx.runtime.spawn(async move {
            let _ = tx.send(future.await);
            wake.request_repaint();
        });
        Self { cancel, rx }
    }

    fn local(
        ctx: &egui::Context,
        cx: &Desk,
        f: impl FnOnce(Sources, CancellationToken) -> Result<Event> + Send + 'static,
    ) -> Self {
        let io = Sources::from_desk(cx);
        Self::start(ctx, cx, move |cancel| async move {
            tokio::task::spawn_blocking(move || {
                if cancel.is_cancelled() {
                    return Err(DeskError::Cancelled);
                }
                f(io, cancel)
            })
            .await
            .map_err(|_| stale())?
        })
    }
}

impl Chat {
    pub(super) fn thread_id(&self) -> TaskId {
        self.thread
    }

    pub(super) fn method_preferences(&mut self, ui: &mut Ui, cx: &Desk) {
        if !self.busy() && self.methods.show(ui, cx, true) {
            self.omit_history = !self.history.is_empty();
            self.allow_runs = false;
            self.error.clear();
        }
    }

    pub(super) fn awaiting_decision(&self) -> bool {
        self.pending.is_some() || self.proposal.is_some()
    }

    pub(super) fn bind(&mut self, workspace: WorkspaceId, project: ProjectId) {
        let binding = Some((workspace, project));
        if self.binding.is_some() && self.binding != binding {
            *self = Self::default();
        }
        self.binding = binding;
    }

    pub(super) fn busy(&self) -> bool {
        self.worker.is_some() || self.pending.is_some() || self.proposal.is_some()
    }

    fn has_content(&self) -> bool {
        !self.history.is_empty()
            || self.has_draft()
            || !self.queued.is_empty()
            || self.busy()
            || self.trail.keeps_edits()
    }

    fn row(&self, ui: &mut Ui, selected: bool, pins: &mut pins::Pins, cx: &Desk) -> bool {
        let query = self
            .history
            .first()
            .map_or(&self.input.query, |turn| &turn.context.query);
        let title = query.trim().lines().next().unwrap_or(tr!("Draft", "草稿"));
        let status = if self.worker.is_some() {
            Some(tr!("Working", "处理中"))
        } else if self.pending.is_some() || self.proposal.is_some() {
            Some(tr!("Review", "待核对"))
        } else {
            None
        };
        let glyph = if self.has_draft() && !self.busy() {
            icons::NOTE_PENCIL
        } else {
            icons::CHAT_CIRCLE_TEXT
        };
        ui.push_id(self.thread, |ui| {
            let row = kit::nav_row(ui, selected, glyph, title, status);
            if !query.trim().is_empty()
                && self
                    .history
                    .first()
                    .is_none_or(|turn| turn.private.is_none())
            {
                row.context_menu(|ui| pins.offer(ui, cx, query));
            }
            row.clicked()
        })
        .inner
    }

    fn uses_library(&self) -> bool {
        self.input.search_pdfs || self.input.search_notes || !self.input.papers.is_empty()
    }

    fn has_draft(&self) -> bool {
        self.local.is_some()
            || self.input.references.active()
            || !self.input.query.is_empty()
            || !self.input.files.is_empty()
            || !self.input.evidence.is_empty()
            || !self.input.papers.is_empty()
    }

    pub(super) fn start_for(&mut self, goal: rd_research::Goal) {
        self.input.goal = goal;
        self.focus = true;
    }

    pub(super) fn attach_papers(&mut self, papers: Vec<PaperId>) {
        // An explicit literature review starts with the bibliography. PDF excerpts are opt-in.
        self.input.papers = papers;
        self.input.search_pdfs = false;
    }

    pub(super) fn model_available(&self, cx: &Desk) -> bool {
        crate::ui::conversation::selector::available(cx, &self.route, false)
    }

    pub(super) fn focus_composer(&mut self) {
        self.focus = true;
    }

    pub(super) fn guidance_staged(&self) -> bool {
        self.active_guidance.is_some()
    }

    pub(super) fn error_text(&self) -> &str {
        &self.error
    }

    pub(super) fn has_draft_public(&self) -> bool {
        self.has_draft()
    }

    pub(super) fn last_answer_text(&self) -> Option<&str> {
        self.history.last().map(|turn| turn.answer.as_str())
    }

    /// Start or prefill a guided turn. Preparation still stages a normal user-reviewed
    /// disclosure approval; nothing is sent until the user approves it.
    pub(super) fn start_guidance(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        target: GuidanceTarget,
        prompt: String,
        auto: bool,
    ) {
        self.error.clear();
        self.mode = match target {
            GuidanceTarget::WarmStart => GuidanceMode::WarmStart,
            GuidanceTarget::Trajectory { .. } => GuidanceMode::Trajectory,
        };
        if !auto {
            self.active_guidance = Some(target);
            self.seed(prompt, Vec::new());
            self.focus = true;
            return;
        }
        if self.worker.is_some() || self.pending.is_some() {
            self.error = tr!(
                "Wait for the current model turn to finish first.",
                "请先等当前模型回合结束。"
            )
            .into();
            return;
        }
        self.input = Choices {
            query: prompt,
            goal: rd_research::Goal::Ask,
            ..Default::default()
        };
        self.local = None;
        self.omit_history = true;
        self.focus = false;
        self.active_guidance = Some(target);
        match self.route.target_for_draft(cx, &self.input) {
            Ok(route_target) => self.prepare(ctx, cx, route_target),
            Err(error) => {
                self.error = error.to_string();
                self.active_guidance = None;
            }
        }
        if self.worker.is_none() {
            self.active_guidance = None;
        }
    }

    pub(super) fn seed(&mut self, query: String, evidence: Vec<Evidence>) {
        let next = Queued {
            input: Choices {
                query,
                evidence,
                ..Default::default()
            },
            local: None,
        };
        if self.busy() || self.has_draft() || !self.queued.is_empty() {
            self.queued.push_back(next);
        } else {
            self.load_question(next);
        }
    }

    fn load_question(&mut self, next: Queued) {
        self.input = next.input;
        self.local = next.local;
        self.auto_source = None;
        self.editor = TaskId::new();
        self.focus = true;
        // A selection is not consent to include unrelated dialogue or run data.
        self.omit_history = !self.history.is_empty();
        self.allow_runs = false;
        self.error.clear();
    }

    fn open_next(&mut self) {
        if self.busy() {
            return;
        }
        let Some(next) = self.queued.pop_front() else {
            return;
        };
        if self.has_draft() {
            self.queued.push_back(Queued {
                input: std::mem::take(&mut self.input),
                local: self.local.take(),
            });
        }
        self.load_question(next);
    }

    /// Snapshot only the dialogue sent with this action. The controller may still decline it.
    pub(super) fn patch_sources(&self, scope: &Scope) -> Option<PatchSources> {
        (self.proposal.as_ref() == Some(scope))
            .then(|| PatchSources::capture(scope, &self.history[self.first..]))
    }

    /// Only a staged global review (or an explicit dismissal) retires a patch.
    pub(super) fn proposal_accepted(&mut self) {
        if self.proposal.take().is_some() {
            self.error.clear();
            if !self.has_draft() {
                self.open_next();
            }
        }
    }

    pub(super) fn owns_proposal(&self, intent: &Intent) -> bool {
        matches!(intent, Intent::ProposeChat { scope, .. }
            | Intent::NewExperiment { from: crate::desk::ExperimentFrom::Chat(scope), .. }
            if self.proposal.as_ref() == Some(scope))
    }

    fn submitting(&self, cx: &Desk) -> bool {
        self.proposal.is_some() && cx.queue.iter().any(|msg| self.owns_proposal(msg))
    }

    /// Closing can race a local preview or a queued patch. Never cancel a running model turn.
    pub(super) fn revoke_pending(&mut self, cx: &mut Desk) {
        self.trail.pause();
        self.sending_trail = None;
        self.allow_runs = false;
        if self.pending.is_some() || (self.worker.is_some() && self.task.is_none()) {
            self.stop(cx);
        }
        if self.proposal.is_some() {
            cx.queue.retain(|msg| !self.owns_proposal(msg));
        }
    }

    fn review(&mut self, ctx: &egui::Context, cx: &Desk) -> Result<()> {
        let approved = self.proposal.as_ref().ok_or_else(stale)?;
        if !cx.has_project() || self.worker.is_some() || self.submitting(cx) {
            return Err(stale());
        }
        let turns = &self.history[self.first..];
        let current = scope(
            cx,
            approved.task_id,
            turns
                .iter()
                .flat_map(|t| t.context.items.iter().map(|s| &s.evidence)),
        )?;
        let sources = self.patch_sources(&current).ok_or_else(stale)?;
        self.error.clear();
        self.worker = Some(Worker::local(ctx, cx, move |io, _| {
            sources
                .propose(&io, current)
                .map(|intent| Event::Review(Box::new(intent)))
        }));
        Ok(())
    }

    fn stop(&mut self, cx: &Desk) {
        self.active_guidance = None;
        if self.mode != GuidanceMode::WarmStart {
            self.mode = GuidanceMode::Normal;
        }
        self.sending_stamp = None;
        self.sending_trail = None;
        self.review_after_retrieval = false;
        if let Some(id) = self.task.take() {
            cx.gate.cancel(id);
        }
        self.pending = None;
        self.worker = None;
        self.activity.sending = None;
        self.activity.collecting = None;
        // Retire a pending send that was failed, cancelled, rejected or
        // suspended. An accepted completion has already converted its
        // stamp in `apply`, so this cannot erase that completed receipt.
        self.activity.abandon();
        self.allow_runs = false;
    }

    pub(super) fn tick(&mut self, ctx: &egui::Context, cx: &mut Desk) {
        self.bind(cx.workspace_id, cx.project_id);
        self.activity.team.tick(ctx, cx, &self.route);
        let Some(worker) = &mut self.worker else {
            if let Some(pending) = &self.pending {
                if let Err(err) = pending.preview.check_route(cx, &self.route) {
                    self.revoke_pending(cx);
                    self.error = err.to_string();
                }
            } else if self.task.is_some() {
                self.stop(cx);
            }
            return;
        };
        let result = match worker.rx.try_recv() {
            Ok(event) => event,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => Err(stale()),
        };
        self.worker = None;
        let result = result.and_then(|event| {
            let completed = match &event {
                Event::Answered(_, scope, _, _, _, _) => Some(scope.task_id),
                _ => None,
            };
            let found = matches!(&event, Event::Found(_));
            self.apply(cx, event)?;
            if let Some(id) = completed {
                self.link_answer(ctx, cx, id);
                self.request_peers(ctx, cx);
            }
            if found && let Some(tray) = &mut self.local {
                tray.remember(ctx, cx, self.thread);
                self.auto_source = Some(tray.id);
                if std::mem::take(&mut self.review_after_retrieval) {
                    let target = self.route.target_for_draft(cx, &self.input)?;
                    self.prepare(ctx, cx, target);
                }
            }
            Ok(())
        });
        if let Err(err) = result {
            self.stop(cx);
            if !matches!(err, DeskError::Cancelled) {
                self.error = err.to_string();
            }
        }
        ctx.request_repaint();
    }

    fn apply(&mut self, cx: &mut Desk, event: Event) -> Result<()> {
        if !cx.has_project() || self.binding != Some((cx.workspace_id, cx.project_id)) {
            return Err(stale());
        }
        match event {
            Event::Picked(range) => {
                if !self.input.files.iter().any(|r| r.file == range.file) {
                    self.input.files.push(range);
                }
            }
            Event::Found(mut tray) => {
                tray.bind(cx, &self.input, self.local.as_deref())?;
                self.local = Some(tray);
                self.allow_runs = false;
                self.omit_history = !self.history.is_empty();
            }
            Event::Prepared(preview, citations) => {
                citations.check(cx)?;
                let task = TaskId::new();
                let scope = preview.scope(cx, task, &self.route)?;
                let id = preview.review.stage(&cx.gate, scope)?;
                self.task = Some(task);
                self.pending = Some(Pending {
                    id,
                    preview,
                    citations,
                });
            }
            Event::Answered(turn, scope, first, report, steward_call, guidance) => {
                let guidance_target = self.active_guidance.take();
                let guidance_answer = turn.answer.clone();
                let guidance_model = turn.label.clone();
                let sending_trail = self.sending_trail.take();
                // Only a response bound to this scope converts the frozen
                // send stamp. A stale or malformed completion returns Err
                // here and is abandoned by the caller's `stop`, never accepted.
                if turn.context.project_id != cx.project_id
                    || self.binding != Some((scope.workspace_id, scope.project_id))
                    || !matches!(
                        &report,
                        Report::None | Report::Invalid | Report::Documents { .. }
                    )
                    || (turn.private.is_some() && matches!(&report, Report::Documents { .. }))
                {
                    return Err(stale());
                }
                let steward_stamp = self.sending_stamp.take();
                self.activity.accepted();
                self.stop(cx);
                // This boundary belongs to the approved request. A different tab may
                // have changed the shared filters while the provider was responding.
                self.first = first;
                let portable = self.history.get(first..).is_some_and(|prior| {
                    prior
                        .iter()
                        .map(Arc::as_ref)
                        .chain(std::iter::once(turn.as_ref()))
                        .all(|exchange| {
                            exchange.private.is_none()
                                && !exchange.context.needs_run_consent()
                                && exchange
                                    .context
                                    .items
                                    .iter()
                                    .all(|item| item.origin != rd_research::Origin::Editable)
                        })
                });
                let trail_mark = agent::trail_for_turn(&turn, sending_trail);
                if let Some((snapshot, edges)) = &trail_mark
                    && agent::trail_auto_open(&turn.context.query, edges)
                    && snapshot.still_authorized(cx)
                    && cx.paired.is_none()
                    && !self.trail.has_preview()
                {
                    self.auto_source = None;
                    self.trail.open_turn(
                        cx,
                        self.thread,
                        true,
                        self.history.len(),
                        snapshot.papers.clone(),
                        edges.clone(),
                        crate::ui::conversation::trail::Visit::Full,
                    );
                }
                self.turns.insert(
                    self.history.len(),
                    TurnMark {
                        id: scope.task_id,
                        portable,
                        archived: Vec::new(),
                        branch: self.sending_branch.take(),
                        manuscript: self.preparing_writing
                            && turn.action.is_none()
                            && turn.private.is_none()
                            && !turn.answer.trim().is_empty()
                            && self.history[first..]
                                .iter()
                                .all(|t| t.private.is_none() && !t.context.needs_run_consent()),
                        trail: trail_mark.as_ref().map(|(snapshot, _)| snapshot.clone()),
                        trail_edges: trail_mark.map(|(_, edges)| edges).unwrap_or_default(),
                        steward: match (turn.private.is_none(), steward_call) {
                            (true, Some(call)) => Some(steward::StewardTurn {
                                call,
                                workspace: scope.workspace_id,
                                stamp: steward_stamp,
                            }),
                            _ => None,
                        },
                    },
                );
                match report {
                    Report::None => {}
                    Report::Invalid => {
                        cx.status(tr!("Answer received. The proposed document update was invalid and was not saved.", "回答已收到，文档建议未通过核对，未写入研究历程。"));
                    }
                    Report::Documents {
                        ticket,
                        updates,
                        retain_turn,
                    } if turn.private.is_none() => {
                        let trace = (retain_turn
                            && turn.context.query.len() + turn.answer.len() <= 64 * 1024)
                            .then(|| Trace {
                                question: turn.context.query.clone(),
                                answer: turn.answer.clone(),
                            });
                        self.update = Some(Box::new(Op::Capture {
                            ticket,
                            updates,
                            trace,
                            origin: chronicle::Origin {
                                thread: self.thread,
                                turn: scope.task_id,
                                model: turn.label.clone(),
                            },
                        }));
                    }
                    _ => return Err(stale()),
                }
                self.omit_history = false;
                self.proposal = turn.action.is_some().then(|| Scope {
                    task_id: TaskId::new(),
                    ..scope
                });
                if cx.paired.is_some() {
                    self.jump = Some(self.history.len());
                }
                if self.input.references.active() {
                    self.cited.insert(
                        self.history.len(),
                        std::mem::take(&mut self.input.references),
                    );
                }
                if let Some(target) = guidance_target {
                    let is_trajectory = matches!(target, GuidanceTarget::Trajectory { .. });
                    self.guidance_result = Some(GuidanceOutcome {
                        target,
                        payload: guidance,
                        answer: guidance_answer,
                        model: guidance_model,
                    });
                    if is_trajectory {
                        self.mode = GuidanceMode::Normal;
                    }
                }
                self.history.push(turn);
                self.local = None;
                self.input = Choices::default();
                if self.proposal.is_none() && !self.queued.is_empty() {
                    self.open_next();
                } else {
                    self.editor = TaskId::new();
                }
            }
            Event::Review(intent) => {
                if !self.owns_proposal(&intent) {
                    return Err(stale());
                }
                cx.emit(*intent);
            }
        }
        Ok(())
    }

    fn prepare(&mut self, ctx: &egui::Context, cx: &Desk, target: Target) {
        self.error.clear();
        let (mut input, plan) = match self.reviewed_input(cx) {
            Ok(value) => value,
            Err(error) => {
                self.error = error.to_string();
                return;
            }
        };
        let mut target = target.with_methods(&self.methods.bundle);
        target.branch = self.branch;
        self.sending_branch = self.branch;
        let previous = if self.omit_history
            || self.local.is_some()
            || self.input.references.active()
            || (self.uses_library() && cx.focus.constrained())
        {
            vec![]
        } else {
            self.history[self.first..].to_vec()
        };
        let purpose = crate::flow::research::intent::goal(&input);
        self.preparing_writing = purpose == rd_research::Goal::Writing;
        let mode = self.mode;
        let agent = mode == GuidanceMode::Normal
            && (!input.files.is_empty()
                || input.goal == rd_research::Goal::Improve
                || (purpose == rd_research::Goal::Improve
                    && crate::flow::research::intent::wants_experiment(&input.query)));
        let allow_runs = std::mem::take(&mut self.allow_runs);
        let engine = cx.engine.clone();
        self.activity.collecting = Some(std::time::Instant::now());
        self.worker = Some(Worker::local(ctx, cx, move |io, cancel| {
            let selection = match plan {
                grounding::Plan::Automatic(search) => {
                    search.collect(&io.store, &mut input, &cancel)?
                }
                grounding::Plan::Selected(chosen) => chosen,
            };
            Preview::prepare_with_mode(
                io, engine, target, input, previous, agent, allow_runs, cancel, mode,
            )
            .map(|p| Event::Prepared(Box::new(p), selection))
        }));
    }

    fn decide(&mut self, ctx: &egui::Context, cx: &Desk, decision: Decision) -> Result<()> {
        let Pending {
            id,
            preview,
            citations,
        } = self.pending.take().ok_or_else(stale)?;
        if decision == Decision::Reject {
            let rejected = cx.gate.decide(id, decision);
            self.stop(cx);
            return rejected.map(|_| ());
        }
        let task = self.task.ok_or_else(stale)?;
        citations.check(cx)?;
        let scope = preview.scope(cx, task, &self.route)?;
        let first = self
            .history
            .len()
            .checked_sub(preview.included_turns())
            .ok_or_else(stale)?;
        let permit = cx.gate.decide(id, decision)?.ok_or_else(stale)?;
        if permit.scope() != &scope {
            return Err(stale());
        }
        let io = Sources::from_desk(cx);
        self.activity.sending = Some(activity::Delivery {
            start: std::time::Instant::now(),
            model: preview.label.clone(),
            composition: preview.composition,
            sources: preview.context().items.len(),
            private: preview.private_meter,
        });
        self.activity.freeze(cx, &self.route);
        self.sending_stamp =
            crate::ui::conversation::selector::freeze_stamp(cx, &self.route, false);
        self.sending_trail = preview.trail_snapshot(cx);
        self.worker = Some(Worker::start(ctx, cx, move |cancel| async move {
            preview
                .send(io, permit, cancel)
                .await
                .map(|(t, report, call, guidance)| {
                    Event::Answered(Arc::new(t), scope, first, report, call, guidance)
                })
        }));
        Ok(())
    }
}

impl Pending {
    fn show(&self, ui: &mut Ui, cx: &Desk) -> Option<Decision> {
        let p = &self.preview;
        ui.strong(format!("{} · {}", cx.project_name, p.label));
        ui.add(egui::Label::new(&p.context().query).wrap());
        if !self.citations.coverage.is_empty() {
            kit::muted(ui, &self.citations.coverage);
        }
        if p.includes_runs() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Includes run data or derived answers.",
                    "包含运行数据或衍生回答。"
                ),
            );
        }
        for s in &p.context().items {
            if let Source::Pdf { sha, page, .. } = &s.evidence.source {
                ui.horizontal(|ui| {
                    ui.strong(trf!("{} · p. {page}", "{} · 第 {page} 页", s.token));
                    if let Some(paper) = cx
                        .papers
                        .iter()
                        .find(|p| p.sha == Some(*sha) && p.projects.contains(&cx.project_id))
                    {
                        ui.add(egui::Label::new(&paper.title).wrap().selectable(true));
                    }
                });
            }
            if let Source::Text { file, lines, sha } = &s.evidence.source {
                ui.label(format!(
                    "{} · {}:{}–{} · {}",
                    s.token, file.path, lines.start, lines.end, sha
                ));
            }
        }
        approval::chat_review(ui, p.review.effect(), p.prompt(), p.methods())
    }
}
