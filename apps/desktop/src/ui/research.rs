//! Project hub and the shared research inspector. Switching projects drops all live capabilities.
mod agent;
mod assistant;
mod bridge;
mod canvas;
#[cfg(test)]
mod center_seams;
mod data;
mod details;
mod documents;
mod drafts;
mod home;
mod hub;
mod iteration;
mod lineage;
mod navigation;
mod papers;
mod standing;
mod tasks;
mod trajectory;
mod versions;
mod warm_start;
mod watch;

use crate::{
    desk::{Desk, Intent},
    flow::{
        models::ModelRoute,
        research::{
            self as flow, Available, Board, Choices, Destination, Draft, Event, Job, Journal,
            Persist, Project, Range, Record, Review, Round, Sources, harness, stale,
        },
    },
    ui::{
        approval, diff,
        kit::{self, icons},
        shell::{Section, StudyTool},
    },
};
use egui::{Button, ScrollArea, TextEdit, Ui};
use rd_core::*;
use rd_research::{Action, Goal, NoteKind, Origin, ResearchEvent as Step, Stage, TaskState};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Chat,
    Papers,
    Hub,
    Setup,
    Watch,
    Materials,
    Versions,
    Trajectory,
    Tool(StudyTool),
    Tasks,
    Draft,
    Assistant,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
enum MaterialView {
    #[default]
    Papers,
    Notes,
    Files,
    Evidence,
}

fn note_kinds() -> [(NoteKind, &'static str, &'static str); 5] {
    [
        (NoteKind::Concept, icons::NOTE, tr!("Concept", "概念")),
        (NoteKind::Idea, icons::LIGHTBULB, tr!("Idea", "想法")),
        (
            NoteKind::Experiment,
            icons::FLASK,
            tr!("Experiment plan", "实验方案"),
        ),
        (
            NoteKind::Report,
            icons::BOOK_OPEN,
            tr!("Reading report", "精读报告"),
        ),
        (NoteKind::Chapter, icons::FILE_TEXT, tr!("Chapter", "章节")),
    ]
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ProjectMode {
    #[default]
    Managed,
    Existing,
}

/// One new-project draft. Nothing is created until the user clicks Create project;
/// a proposal only prefills this state and records the scope it arrived in.
struct NewProject {
    name: String,
    question: String,
    /// Warm Start AI-guided initialization on creation (default on).
    warm_start: bool,
    /// Selected template project id; empty means the stored default.
    template_id: String,
    /// Lazily loaded template set for the selector and folder preview.
    templates: Option<flow::folder_defaults::ProjectTemplates>,
    template_icons: Option<crate::ui::folder_icons::Overrides>,
    mode: ProjectMode,
    existing_text: String,
    proposal: Option<(WorkspaceId, ProjectId)>,
    error: String,
    focus_name: bool,
    ime_composing: bool,
}

impl Default for NewProject {
    fn default() -> Self {
        Self {
            name: String::new(),
            question: String::new(),
            warm_start: true,
            template_id: String::new(),
            templates: None,
            template_icons: None,
            mode: ProjectMode::default(),
            existing_text: String::new(),
            proposal: None,
            error: String::new(),
            focus_name: false,
            ime_composing: false,
        }
    }
}

impl NewProject {
    fn manual() -> Self {
        Self {
            focus_name: true,
            ..Default::default()
        }
    }

    fn proposed(scope: &Scope, name: String, question: String) -> Self {
        Self {
            name,
            question,
            proposal: Some((scope.workspace_id, scope.project_id)),
            focus_name: true,
            ..Default::default()
        }
    }

    fn pristine(&self) -> bool {
        self.name.trim().is_empty()
            && self.question.trim().is_empty()
            && self.warm_start
            && self.mode == ProjectMode::Managed
            && self.existing_text.trim().is_empty()
            && self.proposal.is_none()
    }
}

enum RunPlan {
    Console(Box<harness::Plan>),
    Model(Box<flow::model::LocalInference>),
}

struct Pending {
    task: TaskId,
    proposal: ProposalId,
    effect: Effect,
    before: String,
    evidence: Vec<Evidence>,
    draft_revision: Option<Revision>,
    harness: Option<RunPlan>,
}

impl Pending {
    fn save(cx: &Desk, task: TaskId, review: Review) -> Result<Self> {
        let scope = flow::scope(cx, task, &review.sources)?;
        let effect = Effect::Save(review.change);
        let proposal = cx.gate.stage(scope, effect.clone());
        Ok(Self {
            task,
            proposal,
            effect,
            before: review.before,
            evidence: review.sources,
            draft_revision: review.draft_revision,
            harness: None,
        })
    }
}

struct SaveReceipt {
    id: TaskId,
    doc: Document,
    draft_revision: Option<Revision>,
    ack: tokio::sync::oneshot::Receiver<Result<Record>>,
}

/// A panel owns its background receivers, ephemeral choices and the current project's task board.
#[derive(Default)]
pub struct Panel {
    binding: Option<(WorkspaceId, ProjectId)>,
    generation: u64,
    journal: Option<Journal>,
    loading: bool,
    loaded: bool,
    load_failed: bool,
    board: Board,
    versions: versions::Versions,
    warm_start: flow::warm_start::Session,
    pending_warm_start: Option<(WorkspaceId, ProjectId, String)>,
    trajectory_ledger: flow::trajectory::Ledger,
    trajectory_ui: trajectory::UiState,
    standing_draft: flow::standing::StandingProtocol,
    standing_open: bool,
    standing_msg: String,
    kanban: tasks::Kanban,
    canvas: canvas::Canvas,
    bridge: bridge::Bridge,
    data: data::Data,
    page: Page,
    paper_view: papers::ProjectPapers,
    chats: agent::Threads,
    branches: crate::flow::branch::Branches,
    documents: documents::Documents,
    iteration: iteration::Iteration,
    followup: Option<iteration::Next>,
    watch: watch::Watch,
    parked_documents: HashMap<(WorkspaceId, ProjectId), documents::EditorState>,
    parked_plans: HashMap<(WorkspaceId, ProjectId), flow::versions::Plan>,
    brief: Option<home::Brief>,
    parked_chats: HashMap<(WorkspaceId, ProjectId), agent::Threads>,
    parked_choices: HashMap<(WorkspaceId, ProjectId), Choices>,
    creating: Option<NewProject>,
    share_to: Option<ProjectId>,
    available: Option<Vec<Available>>,
    shared_preview: Option<Document>,
    material_view: MaterialView,
    filter: String,
    choices: Choices,
    selected: Option<TaskId>,
    model: Option<ModelRoute>,
    copy_preview: Option<harness::Preview>,
    allow_run: bool,
    destination: Option<Destination>,
    job: Option<Job>,
    approved_save: Option<Job>,
    save_receipt: Option<SaveReceipt>,
    preview: Option<(TaskId, Review)>,
    pending: Option<Pending>,
    incoming: Option<Box<Draft>>,
    want_preview: bool,
    message: String,
}

impl Panel {
    fn reset(&mut self, cx: &Desk) {
        let key = (cx.workspace_id, cx.project_id);
        let mut parked_choices = std::mem::take(&mut self.parked_choices);
        let mut choices = std::mem::take(&mut self.choices);
        for range in &mut choices.files {
            range.editable = false;
        }
        if self.binding != Some(key) {
            if let Some(previous) = self.binding
                && (!choices.query.is_empty()
                    || !choices.term.is_empty()
                    || !choices.papers.is_empty()
                    || !choices.evidence.is_empty()
                    || !choices.files.is_empty()
                    || choices.goal != Goal::Ask)
            {
                parked_choices.insert(previous, choices);
            }
            choices = parked_choices.remove(&key).unwrap_or_default();
        }
        let mut parked_plans = std::mem::take(&mut self.parked_plans);
        if let Some(previous) = self.binding
            && let Some(plan) = self.versions.take_draft()
        {
            parked_plans.insert(previous, plan);
        }
        let mut parked_documents = std::mem::take(&mut self.parked_documents);
        let mut documents = std::mem::take(&mut self.documents);
        if self.binding != Some(key) {
            if let Some(previous) = self.binding
                && let Some(editor) = documents.take_editor()
            {
                parked_documents.insert(previous, editor);
            }
            documents = documents::Documents::with_editor(parked_documents.remove(&key));
        }
        let mut parked_chats = std::mem::take(&mut self.parked_chats);
        let mut chats = std::mem::take(&mut self.chats);
        if self.binding != Some(key) {
            if let Some(previous) = self.binding
                && chats.suspend(cx)
            {
                parked_chats.insert(previous, chats);
            }
            chats = parked_chats.remove(&key).unwrap_or_default();
        }
        let page = if cx.has_project() {
            chats.active.bind(cx.workspace_id, cx.project_id);
            Page::Chat
        } else {
            Page::Hub
        };
        let pending_warm_start = self.pending_warm_start.take();
        let (warm_start, trajectory_ledger, standing_draft) = if cx.has_project() {
            (
                flow::warm_start::Session::load(&cx.store, &cx.key()),
                flow::trajectory::Ledger::load(&cx.store, &cx.key()),
                flow::standing::StandingProtocol::load(&cx.store, &cx.key()),
            )
        } else {
            Default::default()
        };
        *self = Self {
            binding: Some(key),
            generation: self.generation.wrapping_add(1),
            journal: self.journal.take(),
            kanban: self.kanban.reset(),
            canvas: std::mem::take(&mut self.canvas),
            chats,
            parked_chats,
            documents,
            parked_documents,
            parked_plans,
            choices,
            parked_choices,
            page,
            warm_start,
            pending_warm_start,
            trajectory_ledger,
            standing_draft,
            ..Self::default()
        };
    }

    pub(crate) fn awaiting_decision(&self) -> bool {
        self.pending.is_some()
            || self.preview.is_some()
            || self.bridge.reviewing_asset()
            || (self.chat_visible() && self.chats.active.awaiting_decision())
    }

    pub(crate) fn loaded_project(&self, cx: &Desk) -> Option<&Project> {
        (cx.has_project() && self.loaded && self.binding == Some((cx.workspace_id, cx.project_id)))
            .then_some(&self.board.prefs)
    }

    pub(crate) fn active_thread(&self) -> TaskId {
        self.chats.active.thread_id()
    }

    pub(crate) fn show_chat_status(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.binding != Some((cx.workspace_id, cx.project_id)) {
            return;
        }
        self.branches.update(cx, ui.ctx());
        self.chats.pulse(ui, cx, self.branches.current(cx));
    }

    pub(crate) fn method_preferences(&mut self, ui: &mut Ui, cx: &Desk) {
        if self.binding == Some((cx.workspace_id, cx.project_id)) && cx.has_project() {
            self.chats.active.method_preferences(ui, cx);
        }
    }

    pub(crate) fn chat_visible(&self) -> bool {
        self.binding.is_some() && self.page == Page::Chat
    }

    pub(crate) fn needs_inspector(&self, cx: &Desk) -> bool {
        if self.pending.is_some() || self.preview.is_some() {
            return true;
        }
        match self.page {
            Page::Tool(_) | Page::Versions | Page::Trajectory | Page::Watch => false,
            Page::Tasks => self.active_task().is_some(),
            Page::Materials | Page::Assistant => self.material_count() > 0,
            Page::Draft => {
                self.board.draft.target.is_some() || !self.board.draft.sources.is_empty()
            }
            Page::Hub if self.creating.is_some() => false,
            Page::Chat | Page::Hub => {
                !self.board.records.is_empty()
                    || !self.board.prefs.metric.is_empty()
                    || !cx.evidence.is_empty()
                    || !cx.project_roots.is_empty()
                    || cx
                        .papers
                        .iter()
                        .any(|p| p.projects.contains(&cx.project_id))
            }
            _ => true,
        }
    }

    pub(crate) fn locate_discussion(
        &mut self,
        cx: &mut Desk,
        thread: TaskId,
        turn: TaskId,
    ) -> bool {
        if self.binding != Some((cx.workspace_id, cx.project_id))
            || self.busy()
            || !self.chats.locate(cx, thread, turn)
        {
            return false;
        }
        self.page = Page::Chat;
        true
    }
    pub(crate) fn active_tool(&self) -> Option<StudyTool> {
        match self.page {
            Page::Tool(tool) => Some(tool),
            Page::Tasks => Some(StudyTool::Board),
            Page::Setup => Some(StudyTool::Folders),
            _ => None,
        }
    }

    pub(crate) fn asset_dialog(&mut self, ctx: &egui::Context, cx: &mut Desk) {
        if self.binding != Some((cx.workspace_id, cx.project_id))
            || !self.loaded
            || self.pending.is_some()
            || self.preview.is_some()
        {
            return;
        }
        match self.page {
            Page::Tool(StudyTool::Database | StudyTool::Notebook) => {
                self.bridge.overlay(ctx, cx, &self.board.prefs)
            }
            _ => {}
        }
    }

    /// Intent::Ask only fills the composer. It never sends material, changes a file or starts a run.
    pub fn receive(&mut self, msg: Intent, cx: &mut Desk) {
        let same_scope = self.binding == Some((cx.workspace_id, cx.project_id));
        if !same_scope || (matches!(msg, Intent::Changed) && !self.saving_approved_change()) {
            self.revoke_chat_approval(cx);
            let page = self.page;
            let creating = self.creating.take();
            self.reset(cx);
            if same_scope {
                self.page = page;
                self.creating = creating;
            }
        }
        if !cx.has_project() && !matches!(msg, Intent::NewProject | Intent::ProposeProject { .. }) {
            return;
        }
        match msg {
            Intent::NewProject => {
                if self.creating.is_none() {
                    self.creating = Some(NewProject::manual());
                }
                self.page = Page::Hub;
            }
            Intent::ProposeProject {
                scope,
                name,
                question,
            } => {
                self.propose_new_project(cx, scope, name, question);
            }
            Intent::DiscussProject(goal) => {
                self.page = Page::Chat;
                if self.chats.active.awaiting_decision() {
                    cx.status(tr!(
                        "Finish reviewing the current suggestion first.",
                        "请先处理当前对话中的待核对建议。"
                    ));
                    return;
                }
                self.chats.new_chat(cx);
                self.chats.active.start_for(goal);
            }
            Intent::OpenAgentChat => {
                self.page = Page::Chat;
            }
            Intent::ProjectPapers => {
                self.page = Page::Papers;
            }
            Intent::ProjectNote => self.page = Page::Draft,
            Intent::StudyTool(tool) => {
                self.creating = None;
                self.page = match tool {
                    StudyTool::Folders => Page::Setup,
                    StudyTool::Board => Page::Tasks,
                    StudyTool::Terminal | StudyTool::Notes | StudyTool::Experiments => return,
                    _ => Page::Tool(tool),
                };
            }
            Intent::OpenStudyAsset(path, sha)
                if same_scope
                    && self.loaded
                    && matches!(
                        self.page,
                        Page::Tool(StudyTool::Database | StudyTool::Notebook)
                    ) =>
            {
                self.bridge.asset(cx, path, sha);
            }
            Intent::Ask { query, sources } => {
                self.chats.active.seed(query, sources);
                self.page = Page::Chat;
            }
            Intent::Save if self.page == Page::Draft && !self.busy() => self.want_preview = true,
            Intent::Saved(_) => self.available = None,
            _ => {}
        }
    }

    pub(crate) fn chat_sources(&self, scope: &Scope) -> Option<flow::agent::PatchSources> {
        self.chats.active.patch_sources(scope)
    }

    pub(crate) fn offer_experiment(
        &mut self,
        cx: &mut Desk,
        lab: &mut crate::ui::lab::Panel,
        intent: Intent,
    ) -> Result<()> {
        use crate::desk::ExperimentFrom;
        if self.binding != Some((cx.workspace_id, cx.project_id)) || !cx.has_project() {
            return Err(stale());
        }
        let Intent::NewExperiment { ref from, .. } = intent else {
            return Err(stale());
        };
        match from {
            ExperimentFrom::Chat(_) if !self.chats.active.owns_proposal(&intent) => {
                return Err(stale());
            }
            ExperimentFrom::Task(id) => {
                self.board.find(*id)?.current_action()?;
            }
            ExperimentFrom::Note(id) if self.board.find(*id)?.saved.is_none() => {
                return Err(stale());
            }
            _ => {}
        }
        let Intent::NewExperiment {
            from,
            hypothesis,
            program,
            args,
            protocol,
        } = intent
        else {
            unreachable!()
        };
        // Harness standing protocol: merge saved fixed parameters and local/remote rules into
        // experiment drafts automatically so the user does not repeat them in prompts.
        let standing = flow::standing::StandingProtocol::load(&cx.store, &cx.key());
        let protocol = if standing.is_empty() {
            protocol
        } else {
            let mut draft = protocol
                .map(|b| *b)
                .unwrap_or(rd_research::ExperimentDraft {
                    name: None,
                    data_scope: None,
                    constraints: None,
                    metric: None,
                    unit: None,
                    direction: None,
                    seeds: Vec::new(),
                });
            flow::standing::merge_experiment_draft(&mut draft, &standing);
            Some(Box::new(draft))
        };
        lab.receive_proposal(cx, hypothesis, program, args, protocol)?;
        match from {
            ExperimentFrom::Chat(_) => self.chat_proposal_accepted(),
            ExperimentFrom::Task(id) => self.update(cx, id, |record| {
                record.step(
                    Step::HandedOff,
                    "已交给实验页配置，尚未运行。请单独批准并核验结果。",
                )
            })?,
            ExperimentFrom::Note(_) => {}
        }
        Ok(())
    }

    /// Reset live tools now, but retain the per-workspace editor values and FIFO journal.
    pub(crate) fn detach_workspace(&mut self, cx: &mut Desk) {
        self.revoke_chat_approval(cx);
        self.reset(cx);
        self.canvas = Default::default();
        self.kanban = Default::default();
    }

    pub(crate) fn chat_proposal_accepted(&mut self) {
        self.chats.active.proposal_accepted();
    }

    pub(crate) fn revoke_chat_approval(&mut self, cx: &mut Desk) {
        self.chats.active.revoke_pending(cx);
    }

    fn issue(&mut self, cx: &mut Desk, error: DeskError) {
        self.message = error.to_string();
        cx.status(self.message.clone());
    }

    fn store(&mut self, cx: &mut Desk, cmd: Persist) {
        let result = self
            .journal
            .as_ref()
            .ok_or_else(stale)
            .and_then(|j| j.push(self.generation, cx.key(), cmd));
        if let Err(e) = result {
            if self.loading {
                self.loading = false;
                self.load_failed = true;
            }
            self.issue(cx, e);
        }
    }

    fn update(
        &mut self,
        cx: &mut Desk,
        id: TaskId,
        edit: impl FnOnce(&mut Record) -> Result<()>,
    ) -> Result<()> {
        self.update_pinned(cx, id, vec![], edit)
    }

    fn update_pinned(
        &mut self,
        cx: &mut Desk,
        id: TaskId,
        pins: Vec<std::fs::File>,
        edit: impl FnOnce(&mut Record) -> Result<()>,
    ) -> Result<()> {
        let record = self
            .board
            .records
            .iter_mut()
            .find(|r| r.task.id == id && r.task.project_id == cx.project_id)
            .ok_or_else(stale)?;
        edit(record)?;
        let changed = record.clone();
        self.store(cx, Persist::Task(changed, pins));
        Ok(())
    }

    fn append(&mut self, cx: &mut Desk, goal: Goal, query: String) -> TaskId {
        let order = self.board.records.last().map_or(1, |r| r.order + 1);
        let record = Record::new(order, cx.project_id, goal, query);
        let id = record.task.id;
        self.board.records.push(record);
        self.selected = Some(id);
        id
    }

    /// Keep the original scope alive until the journal acknowledges the completed save.
    pub fn saving_approved_change(&self) -> bool {
        self.approved_save.is_some() || self.save_receipt.is_some()
    }

    fn busy(&self) -> bool {
        self.saving_approved_change()
            || self.job.is_some()
            || self.pending.is_some()
            || self.preview.is_some()
    }

    fn fail(&mut self, cx: &mut Desk, id: Option<TaskId>, error: DeskError) {
        if let Some(id) = id {
            cx.gate.cancel(id);
            let _ = self.update(cx, id, |r| r.step(Step::Failed, error.to_string()));
        }
        self.destination = None;
        self.issue(cx, error);
    }

    fn cancel(&mut self, cx: &mut Desk, id: TaskId) {
        if self
            .approved_save
            .as_ref()
            .is_some_and(|job| job.task == Some(id))
            || self
                .save_receipt
                .as_ref()
                .is_some_and(|receipt| receipt.id == id)
        {
            cx.status(tr!(
                "Finishing the approved write. Wait for the save receipt.",
                "已批准的写入正在完成，请等待保存回执"
            ));
            return;
        }
        cx.gate.cancel(id);
        if self.job.as_ref().is_some_and(|job| job.task == Some(id)) {
            self.job = None;
        }
        self.preview = None;
        self.copy_preview = None;
        self.pending = None;
        self.destination = None;
        if let Err(e) = self.update(cx, id, |r| {
            r.step(Step::Cancel, "已取消；再次操作需要重新确认")
        }) {
            self.issue(cx, e);
        }
    }

    fn apply(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        id: Option<TaskId>,
        event: Event,
    ) -> Result<()> {
        match event {
            Event::Notes(rows) => self.available = Some(rows),
            Event::CopyPreview(preview) => {
                if self.active_task() != Some(preview.task())
                    || !self.board.find(preview.task())?.awaiting_import()
                {
                    return Err(stale());
                }
                self.copy_preview = Some(preview);
            }
            Event::SharedPreview(doc) => self.shared_preview = Some(doc),
            Event::Shared => cx.status(tr!(
                "Shared only this version of the document, not conversations or other files.",
                "已分享所选文档的当前版本，未分享会话或其他文件"
            )),
            Event::Picked(range) => self.add_file(range),
            Event::Editing(e) => {
                let mut draft = Draft::empty(cx);
                draft.input.body = e.excerpt.clone();
                draft.target = Some(e);
                self.offer_draft(cx, draft);
            }
            Event::Collected(context) => {
                let id = id.ok_or_else(stale)?;
                if context.project_id != cx.project_id {
                    return Err(stale());
                }
                self.update(cx, id, |r| {
                    if r.task.stage == Stage::Lab {
                        if !context.items.iter().any(|i| {
                            i.evidence.verified && matches!(i.evidence.source, Source::Run { .. })
                        }) {
                            return Err(stale());
                        }
                        // The worker has already required a successful, drift-free run and exact log bytes.
                        r.task.apply(Step::Run {
                            success: true,
                            verified: true,
                        })?;
                    }
                    r.step(Step::Prepared, "本地材料已就绪，尚未发送")?;
                    r.rounds.push(Round {
                        goal: r.task.goal,
                        context: Arc::new(context),
                        route: None,
                        harness: None,
                        label: String::new(),
                        output: None,
                    });
                    Ok(())
                })?;
                self.selected = Some(id);
                self.allow_run = false;
            }
            Event::LocalPreview(plan) => {
                let id = id.ok_or_else(stale)?;
                plan.check(cx)?;
                let scope = self.harness_scope(cx, id, &plan.context)?;
                let effect = Effect::Run(plan.turn.launch().clone());
                let proposal = cx.gate.stage(scope, effect.clone());
                self.pending = Some(Pending {
                    task: id,
                    proposal,
                    effect,
                    before: String::new(),
                    evidence: Vec::new(),
                    draft_revision: None,
                    harness: Some(RunPlan::Model(plan)),
                });
            }
            Event::HarnessPreview(plan) => {
                let id = id.ok_or_else(stale)?;
                assistant::check_omp(cx, plan.launch())?;
                if self.harness_scope(cx, id, plan.context())? != *plan.scope() {
                    return Err(stale());
                }
                self.update(cx, id, |r| {
                    r.note = "待确认打开独立 omp 会话，不附带材料".into();
                    Ok(())
                })?;
                let effect = Effect::Run(plan.launch().clone());
                let proposal = cx.gate.stage(plan.scope().clone(), effect.clone());
                self.pending = Some(Pending {
                    task: id,
                    proposal,
                    effect,
                    before: String::new(),
                    evidence: vec![],
                    draft_revision: None,
                    harness: Some(RunPlan::Console(plan)),
                });
            }
            Event::Disclosure(disclosure) => {
                let id = id.ok_or_else(stale)?;
                let dest = self.destination.as_mut().ok_or_else(stale)?;
                dest.engine(cx)?;
                let record = self.board.find(id)?;
                let scope = flow::scope(
                    cx,
                    id,
                    record.last()?.context.items.iter().map(|s| &s.evidence),
                )?;
                let (proposal, effect) = dest.stage(&cx.gate, scope, disclosure)?;
                let route = dest.route.clone();
                let label = dest.label.clone();
                self.update(cx, id, |r| {
                    let round = r.rounds.last_mut().ok_or_else(stale)?;
                    round.route = Some(route);
                    round.label = label;
                    r.note = "待确认模型与材料范围".into();
                    Ok(())
                })?;
                self.pending = Some(Pending {
                    task: id,
                    proposal,
                    effect,
                    before: String::new(),
                    evidence: vec![],
                    draft_revision: None,
                    harness: None,
                });
            }
            Event::Answered(output) => {
                self.answered(cx, id.ok_or_else(stale)?, output, None, vec![])?
            }
            Event::HarnessOpened(record) => {
                let id = id.ok_or_else(stale)?;
                self.update(cx, id, |r| {
                    r.rounds.last_mut().ok_or_else(stale)?.harness = Some(record);
                    r.note = "已交接 · 仅启动 omp，未传材料。由你选择服务、发送与回传。".into();
                    Ok(())
                })?;
                self.selected = Some(id);
            }
            Event::Clipboard(copy) => {
                let id = self.return_task(cx, &copy)?;
                if self.active_task() != Some(id) {
                    return Err(stale());
                }
                ctx.copy_text(copy.value);
                self.update_pinned(cx, id, copy.pins, |r| {
                    r.note = "已请求复制本轮选段。请核对剪贴板和接收方，再自行粘贴。".into();
                    Ok(())
                })?;
            }
            Event::HarnessReply(reply) => {
                let id = self.return_task(cx, &reply)?;
                self.copy_preview = None;
                let output = flow::Output {
                    answer: Some(reply.value.answer),
                    ..Default::default()
                };
                self.answered(cx, id, output, Some(reply.value.sha), reply.pins)?;
            }
            Event::LabReady => {
                let id = id.ok_or_else(stale)?;
                let intent = flow::experiment(self.board.find(id)?)?;
                cx.emit(intent);
            }
            Event::Review(review) => {
                let id = id.ok_or_else(stale)?;
                self.update(cx, id, |r| {
                    r.step(Step::ReviewChange, "待逐块核对；尚未写入")
                })?;
                self.preview = Some((id, review));
                self.selected = Some(id);
            }
            Event::Saved(..) => return Err(stale()),
        }
        Ok(())
    }

    fn answered(
        &mut self,
        cx: &mut Desk,
        id: TaskId,
        output: flow::Output,
        imported: Option<Revision>,
        pins: Vec<std::fs::File>,
    ) -> Result<()> {
        self.destination = None;
        self.update_pinned(cx, id, pins, |r| {
            let proposed = output.answer.as_ref().is_some_and(|a| a.action.is_some());
            let status = if imported.is_some() {
                "已关联手动选择的 JSON，提供方与内容待核验；未执行提案"
            } else if !output.unchecked.is_empty() {
                "含待核对文本，不会触发工具"
            } else if proposed {
                "有一项建议待处理"
            } else {
                "已收到回复"
            };
            r.step(Step::Response { proposed }, status)?;
            let round = r.rounds.last_mut().ok_or_else(stale)?;
            if let Some(sha) = imported {
                round.harness.as_mut().ok_or_else(stale)?.result = Some(sha);
            }
            round.output = Some(Arc::new(output));
            Ok(())
        })?;
        self.selected = Some(id);
        Ok(())
    }

    fn return_task<T>(&self, cx: &Desk, delivery: &harness::Delivery<T>) -> Result<TaskId> {
        let id = delivery.scope.task_id;
        let r = self.board.find(id)?;
        if r.task.stage != Stage::Inference
            || r.task.state != TaskState::Working
            || r.last()?.harness.is_none()
            || self.harness_scope(cx, id, &delivery.context)? != delivery.scope
        {
            return Err(stale());
        }
        Ok(id)
    }

    fn harness_scope(
        &self,
        cx: &Desk,
        id: TaskId,
        context: &Arc<rd_research::Context>,
    ) -> Result<Scope> {
        let round = self.board.find(id)?.last()?;
        if !Arc::ptr_eq(&round.context, context) || context.project_id != cx.project_id {
            return Err(stale());
        }
        flow::scope(cx, id, context.items.iter().map(|s| &s.evidence))
    }

    fn finish_approved_save(&mut self, cx: &mut Desk, result: Result<Event>) -> Result<()> {
        let id = self.approved_save.take().and_then(|job| job.task);
        let (doc, draft_revision) = match result {
            Ok(Event::Saved(doc, draft_revision)) => (doc, draft_revision),
            result => {
                let error = result.err().unwrap_or_else(stale);
                self.fail(cx, id, DeskError::Unavailable(error.to_string()));
                return Err(error);
            }
        };
        let queued = (|| {
            let id = id.ok_or_else(stale)?;
            let mut record = self.board.find(id)?.clone();
            record.saved(&doc, cx.vault_id)?;
            let (tx, ack) = tokio::sync::oneshot::channel();
            self.journal.as_ref().ok_or_else(stale)?.push(
                self.generation,
                cx.key(),
                Persist::SaveReceipt(record, tx),
            )?;
            Ok(SaveReceipt {
                id,
                doc,
                draft_revision,
                ack,
            })
        })();
        match queued {
            Ok(receipt) => {
                self.save_receipt = Some(receipt);
                Ok(())
            }
            Err(error) => Err(self.save_receipt_failed(cx, error)),
        }
    }

    fn save_receipt_failed(&mut self, cx: &mut Desk, cause: DeskError) -> DeskError {
        let message = trf!(
            "File written, but the task receipt could not be confirmed. Draft retained. {cause}",
            "文件已写入，但研究任务回执未能确认已入库；草稿已保留。{cause}"
        );
        self.issue(cx, DeskError::Unavailable(message.clone()));
        DeskError::Unavailable(message)
    }

    fn finish_save_receipt(&mut self, cx: &mut Desk, result: Result<Record>) -> Result<()> {
        let receipt = self.save_receipt.take().ok_or_else(stale)?;
        let record = match result {
            Ok(record) => record,
            Err(error) => return Err(self.save_receipt_failed(cx, error)),
        };
        let id = receipt.id;
        let current = self
            .board
            .records
            .iter_mut()
            .find(|r| r.task.id == id)
            .ok_or_else(stale)?;
        *current = record;
        if let Some(saved) = receipt.draft_revision
            && self.board.draft.origin == Some(id)
            && self
                .board
                .draft
                .revision()
                .is_ok_and(|current| current == saved)
        {
            self.board.draft = Draft::empty(cx);
            self.persist_draft(cx);
        }
        cx.emit(Intent::Saved(receipt.doc));
        cx.emit(Intent::Refresh);
        self.page = Page::Tasks;
        self.selected = Some(id);
        Ok(())
    }

    /// Drain this project's worker and ordered journal even when another section is visible.
    pub fn tick(&mut self, ctx: &egui::Context, cx: &mut Desk) {
        if self.binding != Some((cx.workspace_id, cx.project_id)) {
            self.receive(Intent::Changed, cx);
        }
        let has_project = cx.has_project();
        if has_project {
            if self.journal.is_none() {
                self.journal = Some(Journal::start(cx, ctx));
            }
            self.tick_documents(cx);
            for op in self.chats.tick(ctx, cx) {
                self.queue_document(cx, op);
            }
            self.tick_warm_start(ctx, cx);
            if !self.loaded && !self.loading && !self.load_failed {
                self.loading = true;
                let initial = Persist::Load(cx.project_id, Box::new(Draft::empty(cx)));
                self.store(cx, initial);
            }
        }
        while let Some((generation, result)) = self.journal.as_mut().and_then(Journal::next) {
            if generation != self.generation {
                continue;
            }
            match result {
                Ok(Some(board)) => {
                    self.loading = false;
                    self.loaded = true;
                    cx.project_home = Some(board.prefs.locations.root.clone());
                    self.board = board;
                }
                Err(e) => {
                    if self.loading {
                        self.loading = false;
                        self.load_failed = true;
                    }
                    self.issue(cx, e);
                }
                _ => {}
            }
        }
        if !has_project {
            return;
        }
        if self.loaded {
            self.versions.sync(cx, ctx);
            if !self.parked_plans.is_empty()
                && let Some(plan) = self.parked_plans.remove(&(cx.workspace_id, cx.project_id))
            {
                self.versions.restore_draft(plan);
            }
            self.watch.sync(
                cx,
                ctx,
                self.documents.book.topic(&self.board.prefs.question),
            );
        }
        if let Some((id, result)) = self
            .job
            .as_mut()
            .and_then(|j| j.poll().map(|out| (j.task, out)))
        {
            self.job = None;
            if let Err(e) = result.and_then(|event| self.apply(ctx, cx, id, event)) {
                self.fail(cx, id, e);
            }
        }
        if let Some(result) = self.approved_save.as_mut().and_then(Job::poll) {
            let _ = self.finish_approved_save(cx, result);
        }
        if let Some(receipt) = &mut self.save_receipt {
            let result = match receipt.ack.try_recv() {
                Ok(result) => Some(result),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => None,
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    Some(Err(DeskError::Unavailable(
                        tr!("The project record queue is closed.", "课题记录队列已关闭").into(),
                    )))
                }
            };
            if let Some(result) = result {
                let _ = self.finish_save_receipt(cx, result);
            }
        }
        if self.loaded && !self.busy() && std::mem::take(&mut self.want_preview) {
            self.plan_note(ctx, cx);
        }
    }

    fn decide(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        pending: Pending,
        decision: Decision,
    ) -> Result<()> {
        let id = pending.task;
        if decision == Decision::Reject {
            cx.gate.decide(pending.proposal, decision)?;
            self.destination = None;
            return self.update(cx, id, |r| {
                let step = if r.task.stage == Stage::Inference {
                    Step::Cancel
                } else {
                    Step::Reject
                };
                r.step(step, "已拒绝；本次批准作废")
            });
        }
        let dest = self.destination.take();
        let engine = dest.as_ref().map(|d| d.engine(cx)).transpose()?;
        let permit = cx
            .gate
            .decide(pending.proposal, decision)?
            .ok_or_else(stale)?;
        if permit.scope().workspace_id != cx.workspace_id
            || permit.scope().project_id != cx.project_id
            || permit.scope().task_id != id
        {
            return Err(stale());
        }
        match pending.effect {
            Effect::Run(_) => match pending.harness.ok_or_else(stale)? {
                RunPlan::Console(plan) => {
                    assistant::check_omp(cx, plan.launch())?;
                    if self.harness_scope(cx, id, plan.context())? != *plan.scope() {
                        return Err(stale());
                    }
                    self.update(cx, id, |r| {
                        r.step(Step::Approve, "正在核对程序并打开空白会话")
                    })?;
                    self.job = Some(Job::blocking(ctx, cx, Some(id), move || {
                        let (console, receipt) = plan.open(permit)?;
                        let _ = std::thread::Builder::new().spawn(move || console.wait());
                        Ok(Event::HarnessOpened(receipt))
                    }));
                }
                RunPlan::Model(plan) => {
                    plan.check(cx)?;
                    if self.harness_scope(cx, id, &plan.context)? != *permit.scope() {
                        return Err(stale());
                    }
                    self.run_cli(ctx, cx, id, plan, permit)?;
                }
            },
            Effect::Send(_) => {
                let dest = dest.ok_or_else(stale)?;
                let engine = engine.ok_or_else(stale)?;
                let context = self.board.find(id)?.last()?.context.clone();
                self.update(cx, id, |r| r.step(Step::Approve, "模型处理中"))?;
                let io = Sources::from_desk(cx);
                let wake = ctx.clone();
                self.job = Some(Job::start(ctx, cx, Some(id), move |cancel, progress| {
                    flow::infer(io, engine, dest, context, permit, cancel, progress, wake)
                }));
            }
            Effect::Save(_) => {
                self.update(cx, id, |r| r.step(Step::Approve, "正在复核版本并写入"))?;
                self.approved_save = Some(Job::local(ctx, cx, Some(id), move |io, cancel| {
                    flow::save(io, permit, pending.evidence, pending.draft_revision, cancel)
                }));
            }
            _ => return Err(stale()),
        }
        Ok(())
    }

    fn confirmation(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if let Some(pending) = &self.pending {
            let id = pending.task;
            kit::muted(
                ui,
                &trf!("Current project · {}", "当前课题 · {}", cx.project_name),
            );
            if let Some(RunPlan::Model(plan)) = &pending.harness {
                assistant::cli_manifest(ui, id, plan);
            }
            if let Some(RunPlan::Console(plan)) = &pending.harness {
                ui.strong(tr!(
                    "Open a blank omp session without sending questions, sources, paths or history",
                    "在 omp 打开空白会话 · 不传问题、来源、路径或历史"
                ));
                ui.label(trf!(
                    "Executable SHA-256: {}",
                    "程序 SHA-256：{}",
                    plan.provenance().executable
                ));
                kit::muted(
                    ui,
                    tr!(
                        "Close the separate console yourself (timeout 0 means unmanaged). Select and verify the service in omp.",
                        "独立控制台由你关闭（超时 0 表示不托管）。请在 omp 中自行选择并核对服务。"
                    ),
                );
            }
            let choice = ui
                .push_id(pending.proposal, |ui| {
                    if let Some(RunPlan::Model(plan)) = &pending.harness {
                        approval::model_turn(ui, &pending.effect, plan.turn.prompt())
                    } else {
                        approval::show(ui, &pending.effect, &pending.before)
                    }
                })
                .inner;
            if let Some(decision) = choice {
                let p = self.pending.take().unwrap();
                if let Err(e) = self.decide(ui.ctx(), cx, p, decision) {
                    self.fail(cx, Some(id), e);
                }
            }
            return;
        }
        if let Some((id, review)) = self.preview.as_mut() {
            let id = *id;
            kit::heading(
                ui,
                icons::GIT_DIFF,
                tr!("Review changes by block", "逐块核对"),
            );
            ui.label(format!("{} · {}", cx.project_name, review.change.file.path));
            if review.change.before.is_none() {
                kit::muted(
                    ui,
                    tr!(
                        "The document and missing folders are created only after final confirmation. Existing files are not overwritten.",
                        "最终确认后才创建文档及缺少的目录，不覆盖已有文件。"
                    ),
                );
            }
            ui.separator();
            let merged = ui
                .push_id(id, |ui| {
                    diff::review(
                        ui,
                        &review.before,
                        &review.change.after,
                        &mut review.accepted,
                    )
                })
                .inner;
            ui.separator();
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if kit::action(ui, icons::X, tr!("Reject changes", "拒绝改动")).clicked() {
                    action = Some(false);
                }
                ui.add_enabled_ui(merged != review.before, |ui| {
                    if kit::primary(
                        ui,
                        icons::GIT_DIFF,
                        tr!("Review final diff", "查看最终差异"),
                    )
                    .clicked()
                    {
                        action = Some(true);
                    }
                });
            });
            if let Some(next) = action {
                if next
                    && let Err(error) =
                        rd_research::validate_markers(&review.before, &review.change.after, &merged)
                {
                    self.issue(cx, error);
                    return;
                }
                let (_, mut review) = self.preview.take().unwrap();
                if next {
                    review.change.after = merged;
                    match Pending::save(cx, id, review) {
                        Ok(pending) => self.pending = Some(pending),
                        Err(e) => self.fail(cx, Some(id), e),
                    }
                } else if let Err(e) =
                    self.update(cx, id, |r| r.step(Step::Reject, "已拒绝建议，原文未改动"))
                {
                    self.issue(cx, e);
                }
            }
        }
    }

    fn show_message(&mut self, ui: &mut Ui) {
        if !self.message.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if kit::tool(ui, icons::X, tr!("Dismiss", "收起提示")).clicked() {
                    self.message.clear();
                } else {
                    ui.colored_label(ui.visuals().warn_fg_color, &self.message);
                }
            });
        }
    }

    fn notice(&mut self, ui: &mut Ui, cx: &mut Desk) -> bool {
        self.show_message(ui);
        if self.load_failed {
            if kit::action(
                ui,
                icons::ARROW_CLOCKWISE,
                tr!("Reopen project records", "重新打开课题记录"),
            )
            .clicked()
            {
                self.load_failed = false;
                ui.ctx().request_repaint();
            }
            return false;
        }
        if !self.loaded {
            ui.spinner();
            return false;
        }
        if self.save_receipt.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(tr!(
                    "File written. Saving task receipt…",
                    "文件已写入，正在保存任务回执"
                ));
            });
        } else if let Some(job) = self.approved_save.as_ref().or(self.job.as_ref()) {
            let id = job.task;
            let (done, total) = *job.progress.borrow();
            let saving = self.saving_approved_change();
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if total > 0 {
                    ui.label(trf!(
                        "Received {done} / {total} segments",
                        "已返回 {done} / {total} 段"
                    ));
                } else {
                    ui.label(if saving {
                        tr!("Writing…", "正在写入")
                    } else {
                        tr!("Processing…", "处理中")
                    });
                }
                if !saving && kit::action(ui, icons::STOP, tr!("Cancel task", "取消任务")).clicked()
                {
                    if let Some(id) = id {
                        self.cancel(cx, id);
                    } else {
                        self.job = None;
                    }
                }
            });
        }
        true
    }

    /// Main project tab. Narrow layouts expose the assistant here without relying on a right pane.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !cx.has_project()
            || (self.creating.is_some()
                && self.page == Page::Hub
                && self.pending.is_none()
                && self.preview.is_none())
        {
            ScrollArea::vertical()
                .id_salt(("project-entry", self.creating.is_some()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let width =
                        ui.available_width()
                            .min(if self.creating.is_some() { 800. } else { 580. });
                    let height = ui
                        .clip_rect()
                        .height()
                        .min(ui.ctx().content_rect().height())
                        .max(0.);
                    ui.vertical_centered(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(width);
                                self.show_message(ui);
                                self.hub(ui, cx);
                            },
                        );
                    });
                });
            return;
        }
        if self.page == Page::Chat {
            self.chat_header(ui, cx);
            self.standing_bar(ui, cx);
            if self.page == Page::Chat {
                // The independent model chat remains cancellable even if the task journal fails.
                self.notice(ui, cx);
                if self.warm_start.active {
                    self.warm_start_card(ui, cx);
                }
                self.chats.active.show(
                    ui,
                    cx,
                    self.documents.book.topic(&self.board.prefs.question),
                );
            }
            return;
        }
        if self.page == Page::Trajectory {
            if self.notice(ui, cx) {
                self.trajectory_view(ui, cx);
            }
            return;
        }
        if self.pending.is_some() || self.preview.is_some() {
            ScrollArea::vertical()
                .id_salt((
                    "research-review",
                    cx.project_id,
                    self.pending.as_ref().map(|p| p.proposal),
                    self.preview.as_ref().map(|p| p.0),
                ))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.notice(ui, cx) {
                        self.confirmation(ui, cx);
                    }
                });
            return;
        }
        if let Page::Tool(tool) = self.page {
            if !self.notice(ui, cx) {
                return;
            }
            let prefs = &self.board.prefs;
            match tool {
                StudyTool::Canvas => self.canvas.show(ui, cx, prefs),
                StudyTool::Database | StudyTool::Notebook => {
                    self.data.show(ui, cx, prefs, tool == StudyTool::Notebook)
                }
                StudyTool::Git => self.bridge.show(ui, cx, prefs),
                _ => unreachable!("navigation routes have their own workspaces"),
            }
            return;
        }
        if self.page == Page::Tasks {
            if self.notice(ui, cx) {
                self.tasks(ui, cx);
            }
            return;
        }
        if self.page == Page::Papers {
            if self.notice(ui, cx) {
                self.paper_view.show(ui, cx);
            }
            return;
        }
        if self.page == Page::Versions {
            if self.notice(ui, cx) {
                self.history_workspace(ui, cx);
            }
            return;
        }
        ScrollArea::vertical()
            .id_salt(("research-main", self.page, cx.project_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if !self.notice(ui, cx) {
                    return;
                }
                match self.page {
                    Page::Hub => kit::form_column(ui, 970., |ui| self.home(ui, cx)),
                    Page::Setup => kit::form_column(ui, 920., |ui| self.hub(ui, cx)),
                    Page::Watch => kit::form_column(ui, 920., |ui| self.literature(ui, cx)),
                    Page::Materials => kit::form_column(ui, 920., |ui| self.materials(ui, cx)),
                    Page::Versions
                    | Page::Papers
                    | Page::Tasks
                    | Page::Trajectory
                    | Page::Tool(_) => {
                        unreachable!("the project canvas owns its scrolling")
                    }
                    Page::Draft => kit::form_column(ui, 780., |ui| self.draft(ui, cx)),
                    Page::Assistant => {
                        kit::form_column(ui, 780., |ui| self.assistant(ui, cx, false))
                    }
                    Page::Chat => ui.ctx().request_repaint(),
                }
            });
    }

    /// The same composer is reachable from the reader, library, lab and writer.
    pub fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let project_visible = cx.section == Section::Projects;
        self.assistant_pane(ui, cx, project_visible);
    }

    pub(crate) fn assistant_pane(&mut self, ui: &mut Ui, cx: &mut Desk, project_visible: bool) {
        if !cx.has_project() {
            kit::muted(
                ui,
                tr!(
                    "Open or create a project to use Assistant.",
                    "选择或新建课题后使用研究助手。"
                ),
            );
            return;
        }
        if self.chat_visible() {
            if !project_visible {
                ui.horizontal_wrapped(|ui| {
                    if kit::action(ui, icons::ARROW_SQUARE_OUT, tr!("Project chat", "课题对话"))
                        .clicked()
                    {
                        cx.emit(Intent::OpenAgentChat);
                    }
                    if kit::tool(ui, icons::LIST_CHECKS, tr!("Open tasks", "打开任务板")).clicked()
                    {
                        self.open(cx, Page::Tasks);
                    }
                });
                ui.add(egui::Label::new(&cx.project_name).truncate())
                    .on_hover_text(&cx.project_name);
                self.chats.active.show(ui, cx, "");
            }
            return;
        }
        let reviewing = self.pending.is_some() || self.preview.is_some();
        ScrollArea::vertical()
            .id_salt((
                "research-inspector",
                cx.project_id,
                self.pending.as_ref().map(|p| p.proposal),
                self.preview.as_ref().map(|p| p.0),
            ))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if kit::tool(ui, icons::LIST_CHECKS, tr!("Open tasks", "打开任务板")).clicked()
                    {
                        self.open(cx, Page::Tasks);
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(&cx.project_name).strong()).truncate(),
                    )
                    .on_hover_text(&cx.project_name);
                });
                if reviewing && project_visible {
                    kit::muted(
                        ui,
                        tr!(
                            "Review this action in Projects.",
                            "请在课题页核对这项操作。"
                        ),
                    );
                    if kit::action(ui, icons::ARROW_SQUARE_OUT, tr!("Open project", "展开课题"))
                        .clicked()
                    {
                        self.open(cx, Page::Tasks);
                    }
                    return;
                }
                if !self.notice(ui, cx) {
                    return;
                }
                if reviewing {
                    self.confirmation(ui, cx);
                } else {
                    if kit::action(ui, icons::CHAT, tr!("Project chat", "课题对话")).clicked() {
                        cx.emit(Intent::OpenAgentChat);
                    }
                    self.assistant(ui, cx, true);
                }
            });
    }

    fn open(&mut self, cx: &mut Desk, page: Page) {
        self.page = page;
        cx.emit(Intent::Navigate(Section::Projects));
    }
}
