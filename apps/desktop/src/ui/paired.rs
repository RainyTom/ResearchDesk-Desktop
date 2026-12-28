//! Read a citation in the conversation's own layout. Only the explicit expand action opens a tab.
mod note;
mod pdf;
mod prose;
mod strip;
#[cfg(test)]
mod tests;

use crate::{
    desk::{Desk, Intent},
    flow::discussions::{Discussion, Origin},
    ui::kit::{self, icons},
};
use egui::{Context, Frame, Panel, Ui, Vec2};
use rd_core::{LineSpan, ProjectId, Revision, Source, TaskId, WorkspaceId, tr};
use rd_store::Table;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Host {
    Library,
    Project(TaskId),
    Reader(Revision),
    Research,
}

impl From<Origin> for Host {
    fn from(origin: Origin) -> Self {
        match origin {
            Origin::Library => Self::Library,
            Origin::Project(id) => Self::Project(id),
            Origin::Reader(sha) => Self::Reader(sha),
        }
    }
}

#[derive(Clone)]
pub struct Request {
    pub(crate) source: Source,
    excerpt: String,
    bound: (WorkspaceId, ProjectId),
    borrowed: Option<(TaskId, rd_core::PaperId)>,
    pub(crate) turn: Option<TaskId>,
    pub(crate) automatic: bool,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("ReadingTarget")
            .field("turn", &self.turn)
            .finish_non_exhaustive()
    }
}

impl Request {
    pub(crate) fn for_turn(
        cx: &Desk,
        turn: &Discussion,
        anchor: &crate::flow::discussions::Anchor,
    ) -> Self {
        Self {
            source: anchor.source.clone(),
            excerpt: anchor.excerpt.clone(),
            bound: (cx.workspace_id, cx.project_id),
            borrowed: None,
            turn: Some(turn.id),
            automatic: true,
        }
    }

    pub(crate) fn belongs(&self, cx: &Desk) -> bool {
        self.bound == (cx.workspace_id, cx.project_id) && self.borrowed.is_none_or(|(_, id)| {
            matches!(self.source, Source::Pdf { sha, .. } if cx.papers.iter().any(|p| p.id == id && p.sha == Some(sha)))
        })
    }

    pub(crate) fn linked(&self, turn: &Discussion) -> bool {
        self.turn == Some(turn.id)
            && turn
                .anchors
                .iter()
                .any(|a| a.source == self.source && a.excerpt == self.excerpt)
    }
}

impl Desk {
    /// Citation clicks carry the exact text, version and location, never a path supplied by an answer.
    pub(crate) fn pair_source(
        &mut self,
        source: Source,
        excerpt: &str,
        turn: Option<TaskId>,
        automatic: bool,
    ) {
        if !matches!(source, Source::Pdf { .. })
            && !matches!(&source, Source::Text {file, ..}
            if file.root == self.vault_id && rd_library::is_note(&file.path))
        {
            if !automatic {
                self.open_source(source);
            }
            return;
        }
        self.emit(Intent::PairSource(Box::new(Request {
            bound: (self.workspace_id, self.project_id),
            borrowed: None,
            source,
            excerpt: excerpt.into(),
            turn,
            automatic,
        })));
    }

    /// A reference can be opened for comparison without making the paper a project member.
    pub(crate) fn pair_reference(
        &mut self,
        source: Source,
        excerpt: &str,
        turn: Option<TaskId>,
        thread: TaskId,
        refs: &crate::flow::library::references::References,
    ) {
        if let Source::Pdf { sha, .. } = &source
            && let Some(id) = refs.library_version(*sha)
        {
            self.emit(Intent::PairSource(Box::new(Request {
                source,
                excerpt: excerpt.into(),
                bound: (self.workspace_id, self.project_id),
                borrowed: Some((thread, id)),
                turn,
                automatic: false,
            })));
        } else {
            self.pair_source(source, excerpt, turn, false);
        }
    }

    pub(crate) fn follow_discussion(&mut self, ctx: &Context, turn: TaskId) {
        if let Some(link) = self.discussion_for(ctx, turn)
            && let Some(anchor) = link.anchors.first()
        {
            self.pair_source(anchor.source.clone(), &anchor.excerpt, Some(turn), true);
        }
    }
}

const DIRECTION: &str = "source-split-columns";
const HISTORY: usize = 20;

#[derive(Default)]
pub(crate) struct Workspace {
    pub(crate) host: Option<Host>,
    history: Vec<Request>,
    cursor: usize,
    direction: Option<bool>,
    document: pdf::Viewer,
    text: note::Viewer,
    pub(crate) archived: Option<Arc<Discussion>>,
}

fn columns(preference: Option<bool>, size: Vec2) -> bool {
    if size.x < 556. {
        return false;
    }
    if size.y < 413. {
        return true;
    }
    preference.unwrap_or(size.x >= 818.)
}

fn reserve(ui: &mut Ui, horizontal: bool, draw: impl FnOnce(&mut Ui)) {
    let available = ui.available_size();
    let (panel, size, min, reserve): (_, f32, f32, f32) = if horizontal {
        (
            Panel::right("paired-document-right"),
            available.x,
            248.,
            288.,
        )
    } else {
        (
            Panel::bottom("paired-document-below"),
            available.y,
            185.,
            305.,
        )
    };
    let limit = (size - reserve).max(size * 0.49);
    let floor = min.min(limit);
    // In a stacked view the fixed chat toolbar and composer also consume vertical space.
    let fraction = if horizontal { 0.51 } else { 0.40 };
    panel
        .resizable(true)
        .drag_to_open(false)
        .show_separator_line(true)
        .default_size((size * fraction).clamp(floor, limit))
        .size_range(floor..=limit)
        .frame(
            Frame::NONE
                .fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin::symmetric(10, 5)),
        )
        .show(ui, |ui| {
            // A loading spinner must not replace the user's chosen split with its own height.
            ui.set_min_size(ui.available_size());
            draw(ui);
        });
}

impl Workspace {
    pub(crate) fn load(cx: &Desk) -> Self {
        Self {
            direction: cx
                .store
                .get(Table::Session, "desktop", DIRECTION)
                .ok()
                .flatten(),
            ..Self::default()
        }
    }

    fn current(&self) -> Option<&Request> {
        self.history.get(self.cursor)
    }

    pub(crate) fn visible(&self, cx: &Desk, host: Option<Host>) -> bool {
        host.is_some()
            && self.host == host
            && self.current().is_some_and(|request| request.belongs(cx))
    }

    pub(crate) fn close(&mut self, cx: &mut Desk) {
        cx.paired = None;
        *self = Self {
            direction: self.direction,
            ..Self::default()
        };
    }

    pub(crate) fn open(&mut self, cx: &mut Desk, host: Host, request: Request) {
        if !request.belongs(cx)
            || request
                .borrowed
                .is_some_and(|(thread, _)| Host::Project(thread) != host)
        {
            return;
        }
        if !self.visible(cx, Some(host)) {
            self.close(cx);
        }
        self.host = Some(host);
        if self.current().is_some_and(|r| {
            r.source == request.source
                && r.turn == request.turn
                && r.borrowed == request.borrowed
                && r.excerpt == request.excerpt
        }) {
            if !request.automatic {
                self.document = Default::default();
                self.text = Default::default();
            }
            return;
        }
        self.history.truncate(self.cursor + 1);
        if self.history.len() >= HISTORY {
            self.history.remove(0);
        }
        self.history.push(request);
        self.select(cx, self.history.len() - 1);
    }

    fn select(&mut self, cx: &mut Desk, index: usize) {
        let Some(request) = self.history.get(index) else {
            return;
        };
        self.cursor = index;
        self.document = Default::default();
        self.text = Default::default();
        cx.paired = Some((
            request.turn,
            request.source.clone(),
            request.excerpt.clone(),
        ));
    }

    fn orientation(&mut self, cx: &mut Desk, columns: bool) {
        if let Err(error) = cx.store.put(Table::Session, "desktop", DIRECTION, &columns) {
            cx.status(error.to_string());
        }
        self.direction = Some(columns);
    }

    pub(crate) fn render(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let horizontal = columns(self.direction, ui.available_size());
        let Some(request) = self.history.get(self.cursor) else {
            return;
        };
        let mut action = None;
        let mut jump = None;
        reserve(ui, horizontal, |ui| {
            let title = match &request.source {
                Source::Pdf { sha, .. } => cx
                    .papers
                    .iter()
                    .find(|p| p.sha == Some(*sha))
                    .map(|p| p.title.as_str()),
                Source::Text { file, .. } => {
                    file.path.as_path().file_stem().and_then(|s| s.to_str())
                }
                _ => None,
            }
            .unwrap_or(tr!("Source", "原文"));
            let text = matches!(request.source, Source::Text { .. });
            action = strip::header(
                ui,
                title,
                text,
                horizontal,
                self.cursor > 0,
                self.cursor + 1 < self.history.len(),
            );
            ui.separator();
            if let Some(id) = request.turn
                && request.automatic
                && cx.discussion_for(ui.ctx(), id).is_none()
            {
                ui.weak(tr!(
                    "This source link is no longer available in the current scope.",
                    "此关联已失效或不属于当前范围。"
                ));
                return;
            }
            if let Host::Project(_) = self.host.unwrap_or(Host::Library)
                && let Source::Pdf { sha, .. } = request.source
                && request.borrowed.is_none()
                && !cx
                    .papers
                    .iter()
                    .any(|p| p.sha == Some(sha) && p.projects.contains(&cx.project_id))
            {
                ui.weak(tr!(
                    "Paper no longer linked to this project.",
                    "当前课题已不再关联这篇论文。"
                ));
                return;
            }
            jump = if text {
                self.text.show(ui, cx, &request.source, &request.excerpt)
            } else {
                self.document
                    .show(ui, cx, &request.source, &request.excerpt)
            };
        });
        if let Some(id) = jump {
            cx.emit(Intent::PairDiscussion(id));
        }
        if let Some(action) = action {
            use strip::Action::*;
            match action {
                Previous | Next => {
                    let index = if action == Previous {
                        self.cursor.saturating_sub(1)
                    } else {
                        self.cursor + 1
                    };
                    self.select(cx, index);
                    if let Some(request) = self.current()
                        && let Some(id) = request.turn
                        && cx
                            .discussion_for(ui.ctx(), id)
                            .is_some_and(|turn| request.linked(&turn))
                    {
                        cx.emit(Intent::PairDiscussion(id));
                    } else {
                        self.archived = None;
                    }
                }
                Columns => self.orientation(cx, true),
                Rows => self.orientation(cx, false),
                Close => self.close(cx),
                Expand => {
                    let source = request.source.clone();
                    self.close(cx);
                    cx.open_source(source);
                }
            }
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn saved_answer(&mut self, ui: &mut Ui, cx: &mut Desk) -> bool {
        let Some(turn) = self.archived.as_ref() else {
            return false;
        };
        if cx.discussion_for(ui.ctx(), turn.id).is_none() {
            self.archived = None;
            return false;
        }
        if kit::action(
            ui,
            icons::ARROW_LEFT,
            tr!("Back to current conversation", "返回当前对话"),
        )
        .clicked()
        {
            self.archived = None;
            return false;
        }
        let Some(current) = self.current() else {
            return false;
        };
        let picked = egui::ScrollArea::vertical()
            .id_salt(("saved-answer", turn.id))
            .show(ui, |ui| {
                super::conversation::studio::user_message(ui, &turn.query);
                super::conversation::studio::response_heading(ui, &turn.model, None);
                super::library::saved_turn(ui, turn, &current.source, &current.excerpt)
            })
            .inner;
        if let Some(anchor) = picked.and_then(|i| turn.anchors.get(i))
            && let Some(host) = self.host
        {
            self.open(cx, host, Request::for_turn(cx, turn, anchor));
        }
        true
    }
}
