//! Workspace-only conversations. A review owns a frozen subset, never the live table selection.
mod activity;
mod build_review;
mod citations;
pub(super) mod insights;
mod trail;
use crate::flow::library::{noted, selection as support};
pub(crate) use citations::{
    attributed, excerpt_label, excerpt_link, paired_position, saved as saved_turn, saved_prefix,
};
mod proof;
mod request;
mod retrieval;
mod review;
mod review_handoff;
pub(super) mod steward;
mod turns;
pub(crate) use turns::project_links;
#[cfg(test)]
mod steward_tests;
#[cfg(test)]
mod tests;
mod view;

use super::{Panel, enrich};
use crate::flow::discussions::{Anchor, Discussion, Origin};
use crate::{
    desk::{Desk, Intent},
    flow::library::{
        Command, GroupPatch,
        assistant::{Input, Prepared, Record, Reply, Suggestion, Target},
        passages::{self, Document, Passage},
    },
    ui::{
        approval,
        kit::{self, icons},
    },
};
use egui::{Context, Ui};
use rd_core::{
    Decision, DeskError, Message, PaperId, ProjectId, Result, Revision, Scope, Source, tr, trf,
};
use rd_library::{Candidate, Paper, Publication};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Range {
    Results,
    Selection,
    #[default]
    All,
    Project,
    Notes(Option<rd_core::DocumentId>),
    Knowledge,
    General,
    Paper(PaperId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Question,
    Organize,
    Verify,
}

impl Range {
    fn notes(self) -> bool {
        matches!(self, Self::Notes(_) | Self::Knowledge)
    }

    fn scope(self, cx: &Desk) -> Option<ProjectId> {
        (self == Self::Project).then_some(cx.project_id)
    }
}

fn parse(text: &str) -> Result<(Action, &str)> {
    let text = text.trim();
    let (command, tail) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    match command {
        "/organize" => Ok((Action::Organize, tail.trim())),
        "/verify" if tail.is_empty() => Ok((Action::Verify, "")),
        "/verify" => Err(invalid(tr!(
            "Choose the papers in Scope and ask about their publication status.",
            "请先选择论文范围，再询问发表状态。"
        ))),
        "" => Err(invalid(tr!("Enter a question.", "请输入问题。"))),
        _ if command.starts_with('/') => Err(invalid(tr!(
            "Please describe your request in words.",
            "请直接描述你的需求。"
        ))),
        _ => Ok((request::action(text), text)),
    }
}

fn invalid(text: &str) -> DeskError {
    DeskError::Invalid(text.into())
}
fn stale() -> DeskError {
    DeskError::Conflict(
        tr!(
            "Papers changed. Review the current selection again.",
            "文献已变化，请重新核对所选范围。"
        )
        .into(),
    )
}

struct Snapshot {
    id: PaperId,
    title: String,
    key: String,
    before: Candidate,
    tags: Vec<String>,
    categories: Vec<String>,
    report: bool,
}

impl Snapshot {
    fn of(p: &Paper, title: Option<&String>) -> Self {
        Self {
            id: p.id,
            title: title.unwrap_or(&p.meta.title).clone(),
            key: p.key.clone(),
            before: p.meta.clone(),
            tags: p.tags.clone(),
            categories: p.folders.clone(),
            report: !p.reports.is_empty(),
        }
    }

    fn record(&self) -> Record {
        Record {
            id: self.id,
            title: self.title.clone(),
            authors: self.before.authors.clone(),
            year: self.before.year.clone(),
            venue: self.before.venue.clone(),
            categories: self.categories.clone(),
            tags: self.tags.clone(),
        }
    }

    fn matches(&self, panel: &Panel) -> bool {
        panel.rows.get(&self.id).is_some_and(|&i| {
            let p = &panel.catalog.papers[i];
            self.before == p.meta
                && self.tags == p.tags
                && self.categories == p.folders
                && self.report == !p.reports.is_empty()
                && &self.title == panel.display_titles.get(&p.id).unwrap_or(&p.meta.title)
        })
    }

    fn patch(&self, suggestion: Suggestion) -> Option<GroupPatch> {
        let tags = if self.report {
            Vec::new()
        } else {
            suggestion.tags
        };
        (!tags.is_empty() || !suggestion.categories.is_empty()).then(|| GroupPatch {
            id: self.id,
            before: self.before.clone(),
            previous_tags: self.tags.clone(),
            previous_categories: self.categories.clone(),
            categories: suggestion.categories,
            tags,
        })
    }
}

/// Frozen identity of one paper in an approved turn. Title, key and digest are
/// rechecked against the current records before any trail may open; a changed
/// record is stale, never silently retargeted to a different paper.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrailPaper {
    id: PaperId,
    sha: Option<Revision>,
    key: String,
    title: String,
    year: String,
    project_pick: bool,
}

/// Trail data travels with its own exchange, so trimming earlier turns can
/// never alias this capture onto a different reply.
#[derive(Clone, Debug, Default)]
struct TurnTrail {
    workspace: Option<rd_core::WorkspaceId>,
    thread: Option<rd_core::TaskId>,
    project: Option<ProjectId>,
    papers: Vec<TrailPaper>,
    edges: Vec<crate::flow::trail::Edge>,
}

struct Exchange {
    trail: TurnTrail,
    details: rd_core::OutputDetails,
    discussion: Option<rd_core::TaskId>,
    local: bool,
    coverage: String,
    query: String,
    answer: String,
    model: String,
    lines: Vec<citations::Line>,
    evidence: Vec<Passage>,
    papers: Vec<(PaperId, Option<Revision>, String)>,
}

enum Step {
    Ready(Vec<Prepared>, Vec<Passage>),
    Ranked(retrieval::Pick, Vec<Prepared>),
    Reply(Reply, rd_core::OutputDetails),
    Verified(Vec<Result<Publication>>),
}

struct Worker {
    cancel: CancellationToken,
    result: oneshot::Receiver<Result<Step>>,
    status: &'static str,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl Worker {
    fn start<F, Fut>(cx: &Desk, ctx: &Context, status: &'static str, task: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Step>> + Send + 'static,
    {
        let (tx, result) = oneshot::channel();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let ctx = ctx.clone();
        cx.runtime.spawn(async move {
            let out = task(stop).await;
            if tx.send(out).is_ok() {
                ctx.request_repaint();
            }
        });
        Self {
            cancel,
            result,
            status,
        }
    }
}

#[cfg(test)]
#[test]
fn project_answer_is_not_history_for_global_or_other_project_even_with_identical_sources() {
    let project = ProjectId::new();
    let turn = |answer: &str| Exchange {
        trail: Default::default(),
        details: Default::default(),
        discussion: None,
        local: false,
        coverage: String::new(),
        query: "What next?".into(),
        answer: answer.into(),
        model: "same".into(),
        papers: vec![],
        evidence: vec![],
        lines: vec![],
    };
    let mut chat = Chat {
        replies: vec![turn("global"), turn("project only")],
        history_project: Some(project),
        history_start: 1,
        ..Default::default()
    };
    assert!(chat.history(None, "same", &[]).is_empty());
    assert!(chat.history(Some(ProjectId::new()), "same", &[]).is_empty());
    let scoped = chat.history(Some(project), "same", &[]);
    assert_eq!(scoped.len(), 2);
    assert_eq!(scoped[1].content, "project only");
    chat.history_project = None;
    chat.history_start = chat.replies.len();
    chat.replies.push(turn("global again"));
    let global = chat.history(None, "same", &[]);
    assert_eq!(global.len(), 2);
    assert_eq!(global[1].content, "global again");
}

#[cfg(test)]
#[tokio::test]
async fn navigation_keeps_independent_library_tail_and_draft_but_not_project_citations()
-> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-library-tail-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("app"))?,
        tokio::runtime::Handle::current(),
    )?;
    let first = cx.add_project("First".into());
    let next = cx.add_project("Next".into());
    cx.change_project(first);
    let turn = |answer: &str| Exchange {
        trail: Default::default(),
        details: Default::default(),
        discussion: None,
        local: false,
        coverage: String::new(),
        query: "What next?".into(),
        answer: answer.into(),
        model: "same".into(),
        papers: vec![],
        evidence: vec![],
        lines: vec![],
    };
    let mut chat = Chat {
        range: Range::General,
        query: "unsent".into(),
        open: true,
        replies: vec![turn("project only"), turn("library answer")],
        history_start: 1,
        jump: Some(0),
        auto_source: Some(rd_core::TaskId::new()),
        ..Default::default()
    };
    cx.change_project(next);
    assert!(chat.can_retain(&cx));
    assert_eq!(chat.query, "unsent");
    assert!(chat.jump.is_none() && chat.auto_source.is_none());
    assert_eq!(chat.replies.len(), 1);
    assert_eq!(chat.history(None, "same", &[])[1].content, "library answer");
    chat.prompt_start = chat.replies.len();
    assert!(chat.history(None, "same", &[]).is_empty());
    assert!(chat.can_retain(&cx));
    assert_eq!(chat.replies[0].answer, "library answer");
    chat.history_project = Some(next);
    chat.replies = vec![turn("next project")];
    chat.query = "another independent draft".into();
    cx.leave_project();
    assert!(chat.can_retain(&cx));
    assert!(chat.replies.is_empty());
    assert_eq!(chat.query, "another independent draft");
    Ok(())
}

#[derive(Default)]
struct Round {
    owner: Option<(rd_core::WorkspaceId, ProjectId)>,
    request: Option<Revision>,
    source_generation: Option<(Range, u64)>,
    references: crate::flow::library::references::References,
    filter: Option<crate::flow::focus::Filter>,
    coverage: String,
    papers: Vec<Snapshot>,
    project: Option<ProjectId>,
    model: String,
    batches: VecDeque<Prepared>,
    total: usize,
    evidence: Vec<Passage>,
    suggestions: Vec<Suggestion>,
    selected: Vec<(bool, GroupPatch)>,
    checking: bool,
    checked: Vec<Result<Publication>>,
    done: Arc<AtomicUsize>,
    worker: Option<Worker>,
    grant: Option<(Arc<rd_platform::Gate>, rd_core::TaskId)>,
    steward_stamp: Option<crate::ui::conversation::selector::RouteStamp>,
}
impl Round {
    fn pending(chat: &Chat, panel: &Panel, cx: &Desk, range: Range) -> Self {
        let mut round = Self::default();
        round.owner = Some((cx.workspace_id, cx.project_id));
        round.request = Some(Revision::of(chat.query.as_bytes()));
        round.source_generation = matches!(range, Range::Selection | Range::Results)
            .then_some((range, panel.source_generation));
        round.references = chat.references.clone();
        round.filter = (range != Range::General || !chat.mentions.is_empty())
            .then(|| cx.library_focus.clone());
        round.project = chat.bound_project(cx);
        round
    }

    fn validate_request(&self, panel: &Panel, cx: &Desk, query: &str) -> Result<()> {
        if self.request != Some(Revision::of(query.as_bytes())) {
            return Err(stale());
        }
        self.validate(panel, cx)
    }

    fn validate(&self, panel: &Panel, cx: &Desk) -> Result<()> {
        if self.references.active() {
            let ids = self.papers.iter().map(|p| p.id).collect::<Vec<_>>();
            self.references.validate(cx, &ids, &cx.library_focus)?;
        }
        if self
            .owner
            .is_some_and(|key| key != (cx.workspace_id, cx.project_id))
            || self.source_generation.is_some_and(|(range, generation)| {
                generation != panel.source_generation
                    || panel.waiting_for_results()
                    || range == Range::Selection
                        && self.papers.iter().any(|p| !panel.selection.contains(&p.id))
            })
            || self
                .filter
                .as_ref()
                .is_some_and(|filter| filter != &cx.library_focus)
            || self
                .project
                .is_some_and(|id| !cx.has_project() || id != cx.project_id)
            || !self.papers.iter().all(|p| {
                p.matches(panel)
                    && self
                        .filter
                        .as_ref()
                        .is_none_or(|filter| filter.paper(&panel.catalog.papers[panel.rows[&p.id]]))
                    && self.project.is_none_or(|id| {
                        panel.catalog.papers[panel.rows[&p.id]]
                            .projects
                            .contains(&id)
                            || self.references.allows(p.id, p.before.sha)
                    })
            })
        {
            return Err(stale());
        }
        Ok(())
    }
}

impl Drop for Round {
    fn drop(&mut self) {
        if let Some((gate, task)) = self.grant.take() {
            gate.cancel(task);
        }
    }
}

#[derive(Default)]
pub(super) struct Chat {
    activity: activity::Activity,
    pub(super) open: bool,
    thread: rd_core::TaskId,
    route: crate::flow::research::agent::Route,
    methods: crate::ui::conversation::methods::Picker,
    range: Range,
    mentions: Vec<PaperId>,
    references: crate::flow::library::references::References,
    use_pdf: bool,
    excerpt: Option<Passage>,
    query: String,
    focus: bool,
    composing: bool,
    replies: Vec<Exchange>,
    history_project: Option<ProjectId>,
    history_start: usize,
    // Changing a filter or role can shorten the model prompt, never the visible transcript.
    prompt_start: usize,
    auto_source: Option<rd_core::TaskId>,
    trail: crate::ui::conversation::trail::Pane,
    trail_capture: Option<trail::TrailCapture>,
    trail_pending: Option<trail::TrailState>,
    trail_auto: Option<trail::TrailState>,
    jump: Option<usize>,
    round: Option<Round>,
    proposals: std::collections::HashMap<usize, steward::Proposal>,
    steward_call: Option<crate::ui::conversation::steward::StewardCall>,
    error: String,
    info: String,
}

fn current_source(cx: &Desk, passage: &Passage) -> bool {
    match &passage.source {
        Source::Pdf { sha, .. } => cx
            .papers
            .iter()
            .any(|p| Some(p.id) == passage.paper && p.sha == Some(*sha)),
        Source::Text { file, sha, .. } => {
            file.root == cx.vault_id
                && cx.note_catalog.as_ref().is_some_and(|book| {
                    book.notes.iter().any(|n| {
                        n.path == file.path
                            && n.revision == *sha
                            && noted::visible(n, cx.has_project())
                    })
                })
        }
        Source::Run { .. } => false,
    }
}

/// Documents for the papers that actually have their frozen PDF in the
/// library. Attached papers without one are skipped, never substituted:
/// they stay in the turn as records (metadata leads) with no excerpt.
fn pdf_documents(papers: &[Snapshot], cx: &Desk) -> Result<(Vec<Document>, usize)> {
    let mut documents = Vec::new();
    let mut skipped = 0usize;
    for p in papers {
        let doc = cx
            .papers
            .iter()
            .find(|doc| doc.id == p.id)
            .ok_or_else(stale)?;
        let Some(sha) = doc.sha.filter(|&s| Some(s) == p.before.sha) else {
            skipped += 1;
            continue;
        };
        let path = doc.pdf.clone().unwrap_or_else(|| cx.store.object_path(sha));
        documents.push(Document {
            id: p.id,
            path,
            sha,
        });
    }
    Ok((documents, skipped))
}

impl Chat {
    pub(super) fn idle(&self) -> bool {
        self.round.is_none()
    }
    /// End the current round immediately: drop its grant and worker,
    /// retire the pending send stamp and its live timer. A completed
    /// receipt from an earlier turn is left untouched.
    pub(super) fn drop_round(&mut self) {
        self.activity.abandon();
        self.activity.sending = None;
        self.round = None;
    }
    pub(super) fn peer_work(&self) -> bool {
        self.activity.team.live()
    }
    pub(super) fn poll_peers(&mut self, ctx: &Context, cx: &Desk) {
        self.activity.team.tick(ctx, cx, &self.route);
    }

    fn occupied(&self) -> bool {
        !self.idle()
            || !self.query.trim().is_empty()
            || !self.mentions.is_empty()
            || self.references.active()
            || self.excerpt.is_some()
    }

    fn has_draft(&self) -> bool {
        self.occupied()
            || self.methods.bundle.active()
            || matches!(self.range, Range::Paper(_) | Range::Notes(Some(_)))
    }

    fn title(&self) -> Option<&str> {
        let text = self
            .replies
            .first()
            .map_or(self.query.as_str(), |entry| &entry.query);
        text.trim()
            .lines()
            .next()
            .or_else(|| self.has_draft().then_some(tr!("Draft", "草稿")))
    }

    fn history_row(&self, ui: &mut Ui, active: bool) -> bool {
        self.title().is_some_and(|title| {
            ui.push_id(self.thread, |ui| {
                kit::nav_row(ui, active, icons::CHAT_CIRCLE_TEXT, title, None)
                    .on_hover_text(title)
                    .clicked()
            })
            .inner
        })
    }

    /// Cancel any live dispatch or review on navigation, but keep completed
    /// peer receipts attached to the turns that survive. Only the latest
    /// independent segment and its draft can cross projects. Citation focus
    /// uses absolute turn indexes, so it cannot cross a trim.
    pub(super) fn can_retain(&mut self, cx: &Desk) -> bool {
        self.drop_round();
        self.activity.team.suspend();
        self.jump = None;
        self.auto_source = None;
        self.methods = Default::default();
        if self.references.has_project()
            && self
                .references
                .validate(cx, &self.mentions, &Default::default())
                .is_err()
        {
            return false;
        }
        if self.history_project == Some(cx.project_id) && cx.has_project() {
            self.activity.team.resume(cx);
            return true;
        }
        self.close_trail();
        if self.history_project.is_some() || self.history_start > 0 {
            self.proposals.clear();
            if self.history_project.is_some() {
                self.activity.team.trim(self.replies.len(), 0);
                self.replies.clear();
                self.prompt_start = 0;
            } else {
                let count = self.history_start.min(self.replies.len());
                self.replies.drain(..count);
                self.activity.team.trim(count, self.replies.len());
                self.prompt_start = self.prompt_start.saturating_sub(count);
            }
            self.history_project = None;
            self.history_start = 0;
            self.info.clear();
            self.error.clear();
        }
        if self.range == Range::Project || self.range.notes() {
            self.proposals.clear();
            if self.replies.is_empty() {
                return false;
            }
            self.range = Range::All;
            self.query.clear();
            self.mentions.clear();
            self.excerpt = None;
            self.use_pdf = false;
            self.composing = false;
            self.info.clear();
            self.error.clear();
        }
        self.activity.team.resume(cx);
        true
    }

    fn history(
        &self,
        project: Option<ProjectId>,
        model: &str,
        papers: &[Snapshot],
    ) -> Vec<Message> {
        if self.history_project != project {
            return Vec::new();
        }
        let mut previous = self.replies.len();
        for turn in self
            .replies
            .iter()
            .skip(self.history_start.max(self.prompt_start))
            .rev()
        {
            if turn.local
                || turn.evidence.iter().any(|p| p.paper.is_none())
                || turn.model != model
                || !turn
                    .papers
                    .iter()
                    .map(|p| (p.0, p.1))
                    .eq(papers.iter().map(|p| (p.id, p.before.sha)))
            {
                break;
            }
            previous -= 1;
        }
        let mut history = Vec::with_capacity((self.replies.len() - previous) * 2);
        for turn in &self.replies[previous..] {
            history.push(Message {
                role: "user".into(),
                content: turn.query.clone(),
            });
            history.push(Message {
                role: "assistant".into(),
                content: turn.answer.clone(),
            });
        }
        history
    }

    pub(super) fn home(&mut self) {
        self.open = false;
        if self.idle()
            && self.replies.is_empty()
            && self.query.trim().is_empty()
            && self.mentions.is_empty()
            && self.excerpt.is_none()
            && !self.range.notes()
            && !matches!(self.range, Range::Project | Range::Results)
        {
            self.close_trail();
            self.range = Range::All;
            self.use_pdf = false;
        }
    }
}
impl Panel {
    /// Keep scoped drafts off the new project's rail. Never park a worker or an approval.
    pub(super) fn rotate_chats(&mut self, cx: &Desk) {
        let Some((_, previous)) = self.bound.filter(|(vault, _)| *vault == cx.vault_id) else {
            self.chat = Chat::default();
            self.recent_chats.clear();
            self.parked_chats.clear();
            return;
        };
        let mut active = std::mem::take(&mut self.chat);
        let mut suspend = |chat: &mut Chat| {
            if previous != cx.project_id {
                chat.activity.team.suspend();
            }
            if chat.references.has_project()
                || chat.history_project.is_some()
                || chat.range == Range::Project
            {
                chat.drop_round();
                chat.jump = None;
                chat.auto_source = None;
                chat.focus = false;
                chat.composing = false;
                chat.methods = Default::default();
                if previous != cx.project_id {
                    self.parked_chats
                        .entry(previous)
                        .or_default()
                        .push(std::mem::take(chat));
                    return false;
                }
                return true;
            }
            chat.can_retain(cx)
        };
        self.recent_chats.retain_mut(&mut suspend);
        if suspend(&mut active) {
            self.chat = active;
        }
        if let Some(mut returning) = self.parked_chats.remove(&cx.project_id) {
            if !self.chat.has_draft()
                && self.chat.replies.is_empty()
                && let Some(mut chat) = returning.pop()
            {
                chat.activity.team.resume(cx);
                self.chat = chat;
            }
            self.recent_chats.append(&mut returning);
        }
    }

    pub(super) fn switch_chat(&mut self, saved: Option<usize>, cx: &mut Desk) {
        if !self.chat.idle() {
            cx.status(tr!(
                "Finish or cancel the current request first.",
                "请先完成或取消当前请求。"
            ));
            return;
        }
        let mut next = saved
            .map(|i| self.recent_chats.remove(i))
            .unwrap_or_default();
        next.activity.team.resume(cx);
        next.focus = true;
        next.open = false;
        self.activate_chat(next);
        cx.emit(Intent::LibraryCenter);
    }

    fn activate_chat(&mut self, next: Chat) {
        let mut previous = std::mem::replace(&mut self.chat, next);
        previous.activity.team.leave();
        if previous.has_draft() || !previous.replies.is_empty() {
            previous.composing = false;
            previous.auto_source = None;
            self.recent_chats.push(previous);
        }
        self.request_dock = false;
        self.page = super::Page::Home;
    }

    pub(super) fn conversation_history(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.recent_chats.is_empty() && self.chat.title().is_none() {
            return;
        }
        // Only the newest threads render inline; older ones stay one
        // explicit expansion away instead of an unbounded block pushing
        // the filters down the rail. Empty history renders nothing at all.
        const INLINE: usize = 3;
        let total = self.recent_chats.len();
        let expanded_id = ui.make_persistent_id("library-recent-chats-expanded");
        let stored = ui
            .data_mut(|d| d.get_temp::<bool>(expanded_id))
            .unwrap_or(false);
        if total <= INLINE && stored {
            ui.data_mut(|d| d.insert_temp(expanded_id, false));
        }
        let expanded = stored && total > INLINE;
        kit::section(ui, tr!("Recent chats", "最近会话"));
        if self
            .chat
            .history_row(ui, self.central_chat() && !cx.reading)
        {
            self.page = super::Page::Home;
            cx.emit(Intent::LibraryCenter);
        }
        let visible = if expanded { total } else { total.min(INLINE) };
        let mut picked = None;
        for index in (0..total).rev().take(visible) {
            if self.recent_chats[index].history_row(ui, false) {
                picked = Some(index);
            }
        }
        if let Some(index) = picked {
            // switch_chat parks the current draft/thread untouched; it
            // never submits the thread being opened.
            self.switch_chat(Some(index), cx);
            return;
        }
        if total > INLINE {
            let (label, glyph) = if expanded {
                (
                    tr!("Show fewer chats", "收起会话").to_owned(),
                    icons::CARET_UP,
                )
            } else {
                (
                    trf!("Show all {} chats", "显示全部 {} 个会话", total),
                    icons::CARET_DOWN,
                )
            };
            if kit::nav_row(ui, false, glyph, &label, None).clicked() {
                ui.data_mut(|d| d.insert_temp(expanded_id, !expanded));
                ui.ctx().request_repaint();
            }
        }
    }

    pub(super) fn query_results(&mut self, cx: &mut Desk) {
        if self.chat.occupied() {
            cx.status(tr!(
                "Finish the request or the existing draft before asking about results.",
                "已有草稿或待审核请求，请先处理再基于结果提问。"
            ));
            return;
        }
        if self.waiting_for_results() || self.hits.is_empty() {
            cx.status(tr!(
                "Wait for matching papers before asking about results.",
                "请先等待筛选完成，确认有匹配文献后再提问。"
            ));
            return;
        }
        self.chat.range = Range::Results;
        self.chat.open = false;
        self.chat.focus = true;
        self.chat.use_pdf = false;
        self.page = super::Page::Home;
    }

    pub(crate) fn use_note(&mut self, cx: &mut Desk, id: rd_core::DocumentId) -> bool {
        if self.chat.occupied() {
            cx.status(tr!(
                "Finish the current request or draft before choosing this note.",
                "请先处理当前请求或草稿，再选择这条笔记。"
            ));
            return false;
        }
        if !self
            .catalog
            .note(id)
            .is_some_and(|note| noted::visible(note, cx.has_project()))
        {
            cx.status(stale().to_string());
            return false;
        }
        self.page = super::Page::Home;
        let domain = if crate::flow::library::references::Domain::Library
            .includes(self.catalog.note(id).unwrap(), cx)
        {
            crate::flow::library::references::Domain::Library
        } else {
            crate::flow::library::references::Domain::Project
        };
        self.chat.references = Default::default();
        if !self.chat.references.bind_note(cx, domain, id) {
            return false;
        }
        self.chat.range = Range::Notes(Some(id));
        self.chat.open = false;
        self.chat.focus = true;
        true
    }

    /// Optional preferences apply only to future turns in the current library conversation.
    pub(crate) fn method_preferences(&mut self, ui: &mut Ui, cx: &Desk) {
        if self.chat.idle() && self.chat.methods.show(ui, cx, false) {
            self.chat.prompt_start = self.chat.replies.len();
            self.chat.error.clear();
        }
    }

    /// Start an independent discussion about the exact visible endpoints, never the table selection.
    pub(super) fn discuss_graph(&mut self, cx: &mut Desk, ids: &[PaperId]) {
        use crate::flow::library::references::Domain;
        if !self.chat.idle() {
            cx.status(tr!(
                "Finish or cancel the current request first.",
                "请先完成或取消当前请求。"
            ));
            return;
        }
        let mut next = Chat {
            focus: true,
            ..Default::default()
        };
        let mut materials = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(paper) = self.rows.get(id).map(|&i| &self.catalog.papers[i]) else {
                cx.status(stale().to_string());
                return;
            };
            let mut reports = paper
                .reports
                .iter()
                .filter_map(|&doc| self.catalog.note(doc))
                .filter(|n| Domain::Library.includes(n, cx));
            let report = reports.next().filter(|_| reports.next().is_none());
            let pdf = paper
                .meta
                .sha
                .is_some_and(|sha| self.versions.contains_key(&sha));
            materials.push((paper.id, pdf, report.map(|n| n.id)));
        }
        // A missing source must not silently turn a comparison into a claim about just one work.
        let grounded = materials
            .iter()
            .all(|(_, pdf, note)| *pdf || note.is_some());
        for (id, pdf, note) in materials {
            if grounded
                && !pdf
                && let Some(note) = note
            {
                if !next.references.bind_note(cx, Domain::Library, note) {
                    cx.status(stale().to_string());
                    return;
                }
            } else {
                if !next.references.bind_paper(cx, Domain::Library, id) {
                    cx.status(stale().to_string());
                    return;
                }
                next.mentions.push(id);
                next.use_pdf |= grounded && pdf;
            }
        }
        if ids.len() == 2 {
            next.query = if grounded {
                tr!("How are these papers related? Which ideas, if any, did one build on or change?",
                    "这两篇论文有什么联系？后来的工作沿用了什么，又改了什么？").into()
            } else {
                tr!(
                    "What similarities can you identify from these two records alone?",
                    "仅从这两篇论文的题录看，它们有哪些共同点？"
                )
                .into()
            };
        }
        if !grounded {
            next.info = tr!(
                "Metadata only. The original sources are incomplete.",
                "来源不全，本轮只比较题录。"
            )
            .into();
        }
        self.activate_chat(next);
        self.page = super::Page::Map;
        self.open_chat(true);
    }
    pub(crate) fn chat_open(&self) -> bool {
        self.chat.open
    }
    pub(crate) fn open_chat(&mut self, open: bool) {
        self.chat.open = open && !self.central_chat();
        // Switching a linked reply to its graph closes chat, not its pending evidence drawer.
        self.request_dock = self.chat.open
            || (self.request_dock && self.page == super::Page::Map && self.sky.inspecting());
        if open {
            self.chat.focus = true;
        }
    }
    /// Seed the home chat with a `/project` draft so the assistant can
    /// propose a project for review from the Projects sidebar.
    pub(crate) fn seed_project_command(&mut self) {
        self.page = super::Page::Home;
        if self.chat.round.is_none() && self.chat.query.trim().is_empty() {
            self.chat.query = "/project ".into();
        }
        self.chat.focus = true;
    }

    pub(crate) fn ask_library(&mut self, id: PaperId) {
        self.open_chat(true);
        if self.chat.round.is_none() {
            self.chat.range = Range::Paper(id);
            self.chat.mentions.clear();
            self.chat.references = Default::default();
            self.chat.excerpt = None;
            self.chat.use_pdf = self
                .rows
                .get(&id)
                .is_some_and(|&i| self.catalog.papers[i].meta.sha.is_some());
        }
    }
    pub(super) fn ask_selection(&mut self) {
        self.open_chat(true);
        if self.chat.round.is_some() {
            return;
        }
        self.chat.range = Range::Selection;
        self.chat.mentions.clear();
        self.chat.references = Default::default();
        self.chat.excerpt = None;
        self.chat.use_pdf = (1..=12).contains(&self.selection.len())
            && self.selection.iter().all(|id| {
                self.rows
                    .get(id)
                    .is_some_and(|&i| self.catalog.papers[i].meta.sha.is_some())
            });
    }
    pub(crate) fn ask_excerpt(&mut self, cx: &mut Desk, query: String, item: rd_core::Evidence) {
        let Source::Pdf { sha, .. } = item.source else {
            return;
        };
        let Some(p) = cx.papers.iter().find(|p| p.sha == Some(sha)) else {
            cx.status(tr!(
                "Import this version before asking the library.",
                "请将此版本加入文献库后再提问。"
            ));
            return;
        };
        let id = p.id;
        let mut chat = self.reader_chats.remove(&sha).unwrap_or_default();
        chat.open = false;
        chat.focus = true;
        if chat.round.is_some() || !chat.query.trim().is_empty() {
            cx.status(tr!(
                "Finish the current library request or clear the draft first.",
                "请先完成当前文献库请求或清空输入。"
            ));
            self.reader_chats.insert(sha, chat);
            return;
        }
        chat.range = Range::Paper(id);
        chat.excerpt = None;
        chat.use_pdf = true;
        chat.query = query;
        chat.excerpt = Some(Passage {
            paper: Some(id),
            source: item.source,
            text: item.excerpt,
        });
        self.reader_chats.insert(sha, chat);
    }
    /// Supply a scripted answer, retaining the live catalog and the same
    /// frozen, version-checked E attribution used by the actual renderer.
    #[cfg(test)]
    pub(crate) fn seed_test_exchange(
        &mut self,
        cx: &Desk,
        query: String,
        answer: String,
        evidence: Vec<Passage>,
        papers: Vec<(PaperId, Option<Revision>, String)>,
        discussion: Option<rd_core::TaskId>,
    ) {
        let capture = trail::TrailCapture {
            workspace: cx.workspace_id,
            thread: self.chat.thread,
            project: None,
            local: None,
            papers: papers
                .iter()
                .map(|(id, sha, title)| {
                    let row = &self.catalog.papers[self.rows[id]];
                    TrailPaper {
                        id: *id,
                        sha: *sha,
                        key: row.key.clone(),
                        title: title.clone(),
                        year: row.meta.year.clone(),
                        project_pick: false,
                    }
                })
                .collect(),
        };
        let flow = trail::flow_papers(Some(self), cx, &capture).expect("public catalog changed");
        let anchors = trail::evidence_for(Some(self), cx, None, &capture.papers, &evidence);
        let edges = trail::induced(
            crate::flow::trail::annotated(&answer, &query, &flow, &anchors, 'E'),
            &capture.papers,
            trail::MAX_TRAIL_EDGES,
        );
        self.page = super::Page::Papers;
        self.chat.open = true;
        self.chat.replies.push(Exchange {
            trail: TurnTrail {
                workspace: Some(capture.workspace),
                thread: Some(capture.thread),
                project: capture.project,
                papers: capture.papers,
                edges,
            },
            details: Default::default(),
            discussion,
            local: false,
            coverage: String::new(),
            query,
            answer,
            model: "Illustrative answer".into(),
            lines: vec![],
            evidence,
            papers,
        });
    }

    pub(crate) fn locate_discussion(&mut self, sha: Option<Revision>, id: rd_core::TaskId) -> bool {
        if sha.is_none()
            && self.chat.idle()
            && !self.chat.replies.iter().any(|r| r.discussion == Some(id))
            && let Some(index) = self
                .recent_chats
                .iter()
                .position(|c| c.replies.iter().any(|r| r.discussion == Some(id)))
        {
            let next = self.recent_chats.remove(index);
            self.activate_chat(next);
        }
        let chat = match sha {
            Some(sha) => {
                let Some(chat) = self.reader_chats.get_mut(&sha) else {
                    return false;
                };
                chat
            }
            None => &mut self.chat,
        };
        if !chat.idle() {
            return false;
        }
        let Some(index) = chat.replies.iter().position(|r| r.discussion == Some(id)) else {
            return false;
        };
        chat.jump = Some(index);
        chat.focus = false;
        if sha.is_none() {
            self.page = super::Page::Home;
            self.request_dock = false;
            chat.open = false;
        }
        true
    }

    pub(crate) fn reader_chat_panel(&mut self, ui: &mut Ui, cx: &mut Desk, sha: Revision) {
        let Some(p) = cx.papers.iter().find(|p| p.sha == Some(sha)) else {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("This PDF is not in the library. Import it before asking about it; no content from outside the library will be used.", "此 PDF 不在文献库中。请先将它加入文献库后再提问；不会使用文献库外的内容。"),
            );
            return;
        };
        let id = p.id;
        let existed = self.reader_chats.contains_key(&sha);
        let mut chat = self.reader_chats.remove(&sha).unwrap_or_default();
        if !existed {
            chat.range = Range::Paper(id);
            chat.use_pdf = true;
        }
        chat.open = false;
        chat.show(ui, self, cx, true);
        self.reader_chats.insert(sha, chat);
    }
    pub(crate) fn chat_panel(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut chat = std::mem::take(&mut self.chat);
        chat.show(ui, self, cx, false);
        self.chat = chat;
    }

    fn scope_papers(&self, range: Range) -> Result<Vec<Snapshot>> {
        self.matching_papers(range, |_| true)
    }

    fn matching_papers(
        &self,
        range: Range,
        include: impl Fn(&Paper) -> bool,
    ) -> Result<Vec<Snapshot>> {
        if matches!(range, Range::Project) {
            return Err(stale());
        }
        if matches!(range, Range::General) {
            return Ok(Vec::new());
        }
        if !self.catalog_ready
            || self.loading
            || (matches!(range, Range::Results | Range::Selection) && self.waiting_for_results())
        {
            return Err(invalid(tr!(
                "Wait for the current library search.",
                "请等待文献库检索完成。"
            )));
        }
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        let mut push = |id| {
            if seen.insert(id)
                && let Some(&i) = self.rows.get(&id)
                && include(&self.catalog.papers[i])
            {
                rows.push(Snapshot::of(
                    &self.catalog.papers[i],
                    self.display_titles.get(&id),
                ));
            }
        };
        match range {
            Range::Paper(id) => push(id),
            Range::All => self.catalog.papers.iter().for_each(|p| push(p.id)),
            Range::Results => self.hits.iter().for_each(|h| push(h.paper)),
            Range::Selection => self.selection.iter().copied().for_each(push),
            Range::Project | Range::Knowledge | Range::Notes(_) => return Err(stale()),
            Range::General => {}
        }
        if rows.is_empty() && matches!(range, Range::Selection | Range::Paper(_)) {
            return Err(stale());
        }
        Ok(rows)
    }
}

impl Chat {
    fn base_ids(range: Range, panel: &Panel) -> Option<HashSet<PaperId>> {
        if matches!(range, Range::Results | Range::Selection) && panel.waiting_for_results() {
            return Some(HashSet::new());
        }
        match range {
            Range::Paper(id) => Some(HashSet::from([id])),
            Range::Results => Some(panel.hits.iter().map(|hit| hit.paper).collect()),
            Range::Selection => Some(panel.selection.iter().copied().collect()),
            _ => None,
        }
    }

    fn effective_range(&self) -> Range {
        if self.references.has_notes() {
            if self.mentions.is_empty() {
                Range::Notes(None)
            } else {
                Range::Knowledge
            }
        } else if self.references.has_project()
            && !self.mentions.is_empty()
            && self.mentions.iter().all(|id| {
                self.references.domain(*id)
                    == Some(crate::flow::library::references::Domain::Project)
            })
        {
            Range::Project
        } else if !self.mentions.is_empty() && self.range.notes() {
            // Never combine a named paper with unselected notes from a previous scope.
            Range::All
        } else {
            self.range
        }
    }

    fn bound_project(&self, cx: &Desk) -> Option<ProjectId> {
        (self.range == Range::Project || self.references.has_project()).then_some(cx.project_id)
    }

    fn target(&self, cx: &Desk) -> Result<Target> {
        let bound = self.bound_project(cx).is_some();
        if matches!(self.route, crate::flow::research::agent::Route::Default) {
            if self.range == Range::Project {
                return Target::project(cx);
            }
            if !bound {
                return Target::resolve(cx);
            }
        }
        Target::for_chat(cx, &self.route, bound)
    }

    fn allowed(&self, panel: &Panel) -> Result<Option<HashSet<PaperId>>> {
        if matches!(self.range, Range::Results | Range::Selection) && panel.waiting_for_results() {
            return Err(invalid(tr!(
                "Wait for the current library search.",
                "请等待文献库检索完成。"
            )));
        }
        let scope = Self::base_ids(self.range, panel);
        if scope.as_ref().is_some_and(|ids| ids.is_empty()) {
            return Err(support::excluded());
        }
        if self.mentions.is_empty() {
            return Ok(scope);
        }
        if scope
            .as_ref()
            .is_some_and(|ids| self.mentions.iter().any(|id| !ids.contains(id)))
        {
            return Err(support::excluded());
        }
        Ok(Some(self.mentions.iter().copied().collect()))
    }

    fn sources(&self, panel: &Panel, cx: &Desk) -> Result<Vec<Snapshot>> {
        let range = self.range;
        if !self.mentions.is_empty() {
            self.allowed(panel)?;
        }
        let selected = self.unfiltered_sources(panel, cx)?;
        if selected.is_empty()
            && matches!(range, Range::Results | Range::Selection | Range::Project)
        {
            return Err(support::excluded());
        }
        if !cx.library_focus.active() || range == Range::General && self.mentions.is_empty() {
            return Ok(selected);
        }
        let count = selected.len();
        let selected: Vec<_> = selected
            .into_iter()
            .filter(|s| {
                cx.library_focus
                    .paper(&panel.catalog.papers[panel.rows[&s.id]])
            })
            .collect();
        if selected.is_empty()
            || (selected.len() != count
                && (!self.mentions.is_empty()
                    || matches!(range, Range::Selection | Range::Paper(_))))
        {
            return Err(support::excluded());
        }
        Ok(selected)
    }

    fn unfiltered_sources(&self, panel: &Panel, cx: &Desk) -> Result<Vec<Snapshot>> {
        if !self.mentions.is_empty() {
            let mut seen = HashSet::new();
            let mut rows = Vec::new();
            for &id in &self.mentions {
                if !seen.insert(id) {
                    continue;
                }
                if self.range == Range::Project
                    && (!cx.has_project()
                        || !panel.rows.get(&id).is_some_and(|&i| {
                            panel.catalog.papers[i].projects.contains(&cx.project_id)
                        }))
                {
                    return Err(stale());
                }
                rows.extend(panel.scope_papers(Range::Paper(id))?);
            }
            return Ok(rows);
        }
        match self.range {
            Range::General => Ok(Vec::new()),
            Range::Project => {
                if !cx.has_project() {
                    return Err(stale());
                }
                if !panel.catalog_ready || panel.loading {
                    return Err(stale());
                }
                Ok(panel
                    .catalog
                    .papers
                    .iter()
                    .filter(|p| p.projects.contains(&cx.project_id))
                    .map(|p| Snapshot::of(p, panel.display_titles.get(&p.id)))
                    .collect())
            }
            range => panel.scope_papers(range),
        }
    }
    /// Resolve references to the table before choosing between direct and ranked preparation.
    /// An explicit paper, excerpt or @ reference never pulls in unrelated table rows.
    fn turn_selection(
        &self,
        panel: &Panel,
        cx: &Desk,
        query: &str,
    ) -> Result<Option<HashSet<PaperId>>> {
        let single = request::singular(query);
        let paper = matches!(self.range, Range::Paper(_));
        if request::attached(query)
            && !paper
            && self.mentions.is_empty()
            && !self.references.has_notes()
        {
            return Err(invalid(tr!(
                "Attach the sources you mean first.",
                "请先引用要使用的资料。"
            )));
        }
        // Structural guard, independent of wording or language: a request
        // that still cites [P…] papers while the effective scope is the
        // no-sources General scope (e.g. after removing every attachment
        // from a review draft) must never reach the model with zero papers.
        // Editing the [P…] citations out makes the same text a defensible
        // general question again.
        if request::paper_refs(query)
            && !paper
            && self.mentions.is_empty()
            && self.effective_range() == Range::General
        {
            return Err(invalid(tr!(
                "Attach the papers you mean first — this question cites [P…] papers, but none are attached.",
                "请先引用所指论文——此问题引用了 [P…] 论文，但当前没有附加论文。"
            )));
        }
        if !self.mentions.is_empty() || paper || self.range == Range::Selection {
            let count = if !self.mentions.is_empty() {
                self.mentions.len()
            } else if paper {
                1
            } else {
                panel.selection.len()
            };
            if single && count != 1 {
                return Err(invalid(tr!(
                    "Select one paper for this request.",
                    "请先选定一篇论文。"
                )));
            }
            return Ok(None);
        }
        if !single && !request::selected(query, panel, self.effective_range()) {
            return Ok(None);
        }
        if self.references.has_notes()
            || !matches!(
                self.range,
                Range::All | Range::Results | Range::Project | Range::Knowledge
            )
        {
            return Err(support::excluded());
        }
        if !panel.catalog_ready || panel.loading || panel.waiting_for_results() {
            return Err(invalid(tr!(
                "Wait for the current library search.",
                "请等待文献库检索完成。"
            )));
        }
        if self.range == Range::Project && !cx.has_project() {
            return Err(stale());
        }
        let base = Self::base_ids(self.range, panel);
        let mut ids = HashSet::new();
        for &id in &panel.selection {
            if base.as_ref().is_some_and(|allowed| !allowed.contains(&id)) {
                continue;
            }
            let row = panel.rows.get(&id).ok_or_else(stale)?;
            let record = &panel.catalog.papers[*row];
            if self.range == Range::Project && !record.projects.contains(&cx.project_id) {
                continue;
            }
            if !cx.library_focus.paper(record) {
                return Err(support::excluded());
            }
            ids.insert(id);
        }
        if ids.is_empty() || single && ids.len() != 1 {
            return Err(invalid(if single {
                tr!("Select one paper for this request.", "请先选定一篇论文。")
            } else {
                tr!(
                    "Select papers in this scope first.",
                    "请先在当前范围内选择论文。"
                )
            }));
        }
        Ok(Some(ids))
    }

    fn lookup(
        &mut self,
        panel: &Panel,
        cx: &Desk,
        ctx: &Context,
        question: String,
        selection: Option<HashSet<PaperId>>,
    ) -> Result<()> {
        if self.excerpt.is_some() {
            return Err(invalid(tr!(
                "Remove the selected passage before searching other pages.",
                "如需检索其他页面，请先移除已选片段。"
            )));
        }
        let range = if selection.is_some() {
            Range::Selection
        } else {
            self.range
        };
        let pdf = self.use_pdf || (range == Range::Knowledge && !self.references.active());
        let pool = retrieval::Pool::capture_in(self, panel, cx, pdf, selection)?;
        let target = self.target(cx)?.with_methods(&self.methods.bundle);
        self.error.clear();
        self.info.clear();
        let model = target.label().to_owned();
        let worker = Worker::start(
            cx,
            ctx,
            tr!("Searching this scope…", "正在所选范围内检索…"),
            move |cancel| async move {
                tokio::task::spawn_blocking(move || {
                    let selection = pool.find(&question, &cancel)?;
                    if cancel.is_cancelled() {
                        return Err(DeskError::Cancelled);
                    }
                    // Different ranked subsets cannot inherit previous evidence or identifiers.
                    let prepared = target.prepare(Input {
                        query: question,
                        organize: false,
                        history: vec![],
                        papers: selection.papers.iter().map(Snapshot::record).collect(),
                        evidence: selection.evidence.clone(),
                    })?;
                    Ok(Step::Ranked(selection, prepared))
                })
                .await
                .map_err(|_| DeskError::Cancelled)?
            },
        );
        let mut round = Round::pending(self, panel, cx, range);
        round.model = model;
        round.worker = Some(worker);
        self.round = Some(round);
        Ok(())
    }

    fn submit(&mut self, panel: &Panel, cx: &Desk, ctx: &Context) -> Result<()> {
        let (action, query) = parse(&self.query)?;
        self.references
            .validate(cx, &self.mentions, &cx.library_focus)?;
        if action != Action::Question && self.excerpt.is_some() {
            return Err(invalid(tr!(
                "Only the selected passage is in scope. Remove it to work with paper records.",
                "当前仅使用已选片段。请先移除片段，再处理论文题录。"
            )));
        }
        let selection = self.turn_selection(panel, cx, query)?;
        let range = if selection.is_some() {
            Range::Selection
        } else {
            self.range
        };
        if selection.is_none() && self.effective_range().notes() {
            if action != Action::Question {
                return Err(invalid(tr!(
                    "Choose papers for this action.",
                    "请选择论文后再执行此操作。"
                )));
            }
            return self.lookup(panel, cx, ctx, query.to_owned(), None);
        }
        if action == Action::Question && self.excerpt.is_none() && self.mentions.is_empty() {
            let limit = cx.library_focus.limit();
            let wide = match range {
                Range::All => panel.catalog.papers.len() > limit,
                Range::Project => panel
                    .catalog
                    .papers
                    .iter()
                    .filter(|p| p.projects.contains(&cx.project_id))
                    .nth(limit)
                    .is_some(),
                Range::Selection => {
                    selection
                        .as_ref()
                        .map_or(panel.selection.len(), HashSet::len)
                        > limit
                }
                Range::Results => panel.hits.len() > limit,
                _ => false,
            };
            if wide
                || (self.use_pdf && matches!(range, Range::All | Range::Results | Range::Project))
            {
                return self.lookup(panel, cx, ctx, query.to_owned(), selection);
            }
        }
        let bounded = range != Range::All || !self.mentions.is_empty() || cx.library_focus.active();
        let check = (action == Action::Verify)
            .then(|| request::publication_filter(query, bounded))
            .transpose()?;
        let mut papers = if let Some(include) = check.as_ref()
            && range == Range::All
            && self.mentions.is_empty()
        {
            let single = if cx.library_focus.active() {
                panel
                    .catalog
                    .papers
                    .iter()
                    .filter(|p| cx.library_focus.paper(p))
                    .take(2)
                    .count()
                    == 1
            } else {
                panel.catalog.papers.len() == 1
            };
            panel.matching_papers(range, |p| {
                cx.library_focus.paper(p) && include(&p.meta, single)
            })?
        } else if let Some(ids) = selection {
            panel.matching_papers(range, |p| ids.contains(&p.id))?
        } else {
            self.sources(panel, cx)?
        };
        let preprints = action == Action::Organize && request::preprints(query);
        if preprints {
            papers.retain(|p| rd_library::is_preprint(&p.before));
            if papers.is_empty() {
                return Err(invalid(tr!(
                    "No preprints in this scope.",
                    "所选范围内没有预印本。"
                )));
            }
        }
        if papers.is_empty()
            && (action == Action::Organize || action == Action::Verify && range == Range::General)
        {
            return Err(invalid(tr!("Select papers first.", "请先选择文献。")));
        }
        let mut state = Round::pending(self, panel, cx, range);
        if preprints && state.references.active() {
            state
                .references
                .retain_papers(&papers.iter().map(|p| p.id).collect::<Vec<_>>());
        }
        self.info.clear();
        self.error.clear();
        if let Some(include) = check {
            state.papers = papers;
            if range != Range::All || !self.mentions.is_empty() {
                let single = state.papers.len() == 1;
                state.papers.retain(|p| include(&p.before, single));
            }
            if state.papers.is_empty() {
                return Err(DeskError::Missing(
                    tr!(
                        "No matching identifier. Select one paper to check its exact title.",
                        "没有匹配的标识。选择一篇论文后，可以用准确题名核实发表状态。"
                    )
                    .into(),
                ));
            }
            if state.references.active() {
                state
                    .references
                    .retain_papers(&state.papers.iter().map(|p| p.id).collect::<Vec<_>>());
            }
            state.checking = true;
            self.round = Some(state);
            return Ok(());
        }
        let target = self.target(cx)?;
        let organize = action == Action::Organize;
        let target = target.with_methods(&self.methods.bundle);
        let history = if organize || self.references.active() || cx.library_focus.constrained() {
            Vec::new()
        } else {
            self.history(state.project, target.label(), &papers)
        };
        let limit = cx.library_focus.limit();
        let mut documents = vec![];
        let mut evidence = vec![];
        if self.use_pdf && !organize && (!papers.is_empty() || self.excerpt.is_some()) {
            if let Some(item) = &self.excerpt {
                if !papers.iter().any(|p| {
                    Some(p.id) == item.paper
                        && matches!(item.source, Source::Pdf {sha, ..} if p.before.sha == Some(sha))
                }) {
                    return Err(stale());
                }
                evidence.push(item.clone());
            } else {
                if papers.len() > limit {
                    return Err(support::over_budget(limit));
                }
                // Mixed attachments: excerpts are prepared only for papers
                // with their frozen PDF; the rest remain visible metadata
                // leads in the send review instead of failing the turn.
                let (prepared, skipped) = pdf_documents(&papers, cx)?;
                if skipped > 0 {
                    state.coverage = trf!(
                        "PDF excerpts: {} of {} attached papers have a PDF copy; {} remain metadata leads with no excerpt this turn.",
                        "PDF 摘录：{} / {} 篇附件有 PDF 副本；{} 篇本轮仅为题录线索、无摘录。",
                        prepared.len(),
                        papers.len(),
                        skipped
                    );
                }
                documents = prepared;
            }
        }
        state.model = target.label().to_owned();
        let mut input = Input {
            query: query.into(),
            organize,
            history,
            papers: papers.iter().map(Snapshot::record).collect(),
            evidence,
        };
        state.papers = papers;
        state.worker = Some(Worker::start(
            cx,
            ctx,
            tr!("Preparing sources…", "正在准备来源…"),
            move |cancel| async move {
                tokio::task::spawn_blocking(move || {
                    if !documents.is_empty() {
                        input.evidence = passages::retrieve(documents, &input.query, &cancel)?;
                        input.evidence.truncate(limit);
                    }
                    if cancel.is_cancelled() {
                        return Err(DeskError::Cancelled);
                    }
                    let evidence = input.evidence.clone();
                    Ok(Step::Ready(target.prepare(input)?, evidence))
                })
                .await
                .map_err(|_| DeskError::Cancelled)?
            },
        ));
        self.round = Some(state);
        Ok(())
    }

    fn start_check(&mut self, panel: &Panel, cx: &Desk, ctx: &Context) -> Result<()> {
        let round = self.round.as_mut().ok_or_else(stale)?;
        round.validate_request(panel, cx, &self.query)?;
        let queries: Vec<_> = round
            .papers
            .iter()
            .map(|p| Candidate {
                title: p.title.clone(),
                authors: p.before.authors.clone(),
                arxiv: p.before.arxiv.clone(),
                doi: p.before.doi.clone(),
                venue: p.before.venue.clone(),
                year: p.before.year.clone(),
                ..Default::default()
            })
            .collect();
        let done = round.done.clone();
        let paint = ctx.clone();
        round.worker = Some(Worker::start(
            cx,
            ctx,
            tr!("Checking publication records…", "正在核实出版记录…"),
            move |cancel| async move {
                tokio::task::spawn_blocking(move || {
                    let mut entries = Vec::with_capacity(queries.len());
                    for item in queries {
                        if cancel.is_cancelled() {
                            return Err(DeskError::Cancelled);
                        }
                        entries.push(rd_library::verify_publication(&item));
                        done.store(entries.len(), Ordering::Relaxed);
                        paint.request_repaint();
                    }
                    Ok(Step::Verified(entries))
                })
                .await
                .map_err(|_| DeskError::Cancelled)?
            },
        ));
        Ok(())
    }

    fn approve(&mut self, panel: &Panel, cx: &Desk, ctx: &Context) -> Result<()> {
        let round = self.round.as_mut().ok_or_else(stale)?;
        round.validate_request(panel, cx, &self.query)?;
        let batch = round.batches.pop_front().ok_or_else(stale)?;
        batch.check(cx)?;
        let scope = Scope::new(
            cx.workspace_id,
            round.project.unwrap_or(ProjectId(uuid::Uuid::nil())),
        );
        let task = scope.task_id;
        let versions = retrieval::versions(cx, &round.evidence)?;
        let notes = if round.evidence.iter().any(|p| p.paper.is_none()) {
            let scope = support::note_scope(cx, &panel.catalog, &cx.library_focus)?;
            let scope = if round.project.is_none() {
                scope.public_only()
            } else {
                scope
            };
            if round
                .evidence
                .iter()
                .any(|item| item.paper.is_none() && !scope.matches(item))
            {
                return Err(stale());
            }
            Some((
                scope,
                round
                    .evidence
                    .iter()
                    .filter(|p| p.paper.is_none())
                    .cloned()
                    .collect::<Vec<_>>(),
            ))
        } else {
            None
        };
        let id = batch.stage(&cx.gate, scope);
        let permit = cx.gate.decide(id, Decision::Approve)?.ok_or_else(stale)?;
        round.grant = Some((cx.gate.clone(), task));
        round.steward_stamp =
            crate::ui::conversation::selector::freeze_stamp(cx, &self.route, true);
        self.activity.sending = Some(activity::Delivery {
            start: std::time::Instant::now(),
            composition: batch.composition,
        });
        self.activity.freeze(cx, &self.route);
        round.worker = Some(Worker::start(
            cx,
            ctx,
            tr!("Waiting for reply…", "正在等待模型回复…"),
            move |cancel| async move {
                let _pins = if versions.is_empty() && notes.is_none() {
                    vec![]
                } else {
                    tokio::task::spawn_blocking(move || {
                        let mut pins = retrieval::pin(versions)?;
                        if let Some((scope, sources)) = notes {
                            pins.extend(scope.pin(&sources)?);
                        }
                        Ok::<_, DeskError>(pins)
                    })
                    .await
                    .map_err(|_| stale())??
                };
                let (reply, details) = batch.send_with_details(permit, cancel).await?;
                Ok(Step::Reply(reply, details))
            },
        ));
        Ok(())
    }

    pub(super) fn poll(&mut self, ctx: &Context, cx: &mut Desk, origin: Origin) {
        self.activity.team.tick(ctx, cx, &self.route);
        let Some(state) = &mut self.round else { return };
        if state
            .owner
            .is_some_and(|owner| owner != (cx.workspace_id, cx.project_id))
            || (state.grant.is_none()
                && state
                    .filter
                    .as_ref()
                    .is_some_and(|f| f != &cx.library_focus))
        {
            self.drop_round();
            self.error = stale().to_string();
            return;
        }
        let Some(worker) = &mut state.worker else {
            return;
        };
        let result = match worker.result.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => Err(DeskError::Cancelled),
            Ok(result) => result,
        };
        state.worker = None;
        self.activity.sending = None;
        if let Some((gate, id)) = state.grant.take() {
            gate.cancel(id);
        }
        match result {
            Err(error) => {
                self.drop_round();
                self.error = error.to_string();
            }
            Ok(Step::Ready(batches, evidence)) => {
                state.evidence = evidence;
                state.total = batches.len();
                state.batches = batches.into();
            }
            Ok(Step::Ranked(pick, prepared)) => {
                state.coverage = pick.coverage;
                state.papers = pick.papers;
                state.evidence = pick.evidence;
                state.total = prepared.len();
                state.batches = prepared.into();
            }
            Ok(Step::Verified(records)) => {
                state.checked = records;
                self.query.clear();
            }
            Ok(Step::Reply(Reply::Answer(answer), details)) => {
                let completed = self.replies.len();
                self.finish(ctx, cx, origin, Some(answer), details);
                if self.replies.len() != completed {
                    self.activity.accepted();
                    self.activity.last_batch = None;
                    self.peer_request(cx, ctx);
                } else {
                    // `finish` rejected this response (stale evidence or no
                    // verifiable answer): nothing was accepted, so the
                    // frozen send is abandoned rather than completed.
                    self.activity.abandon();
                }
            }
            Ok(Step::Reply(Reply::Proposed { text, call }, details)) => {
                let completed = self.replies.len();
                self.steward_call = Some(call);
                self.finish(ctx, cx, origin, Some(text), details);
                if self.replies.len() != completed {
                    self.activity.accepted();
                    self.activity.last_batch = None;
                    self.peer_request(cx, ctx);
                } else {
                    self.activity.abandon();
                }
            }
            Ok(Step::Reply(Reply::Organized(rows), details)) => {
                self.activity.accepted();
                self.activity.last_batch =
                    details.metrics().map(|m| (state.model.clone(), m.clone()));
                state.suggestions.extend(rows);
                if state.batches.is_empty() {
                    let lookup: HashMap<_, _> = state.papers.iter().map(|p| (p.id, p)).collect();
                    state.selected = std::mem::take(&mut state.suggestions)
                        .into_iter()
                        .filter_map(|s| lookup.get(&s.id)?.patch(s).map(|p| (true, p)))
                        .collect();
                    if state.selected.is_empty() {
                        self.info = tr!(
                            "No new memberships. Existing names and report tags were preserved.",
                            "没有可新增的分类或标签。已有分组和报告标签均已保留。"
                        )
                        .into();
                        self.round = None;
                    }
                    self.query.clear();
                }
            }
        }
    }
}
