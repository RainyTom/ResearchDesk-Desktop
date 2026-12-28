//! Project literature watch. A catalog observation cannot change membership or start a model call.
mod index;
#[cfg(test)]
mod tests;
mod view;

use crate::desk::{Desk, Intent, PaperInfo};
use egui::Ui;
#[cfg(test)]
use index::review_scope;
use index::{Change, Feed, Row, TOPICS};
use rd_core::{tr, DeskError, PaperId, ProjectId, Result, WorkspaceId};
use rd_library::Catalog;
use rd_store::Table;
use std::{collections::BTreeSet, sync::Arc};
use tokio::sync::oneshot::{self, error::TryRecvError};
use view::Action;

#[derive(Default)]
pub(super) struct Watch {
    binding: Option<(WorkspaceId, ProjectId)>,
    catalog: Option<Arc<Catalog>>,
    projection: usize,
    question: String,
    pending: Option<oneshot::Receiver<Result<Feed>>>,
    feed: Option<Feed>,
    issue: Option<String>,
    discovery: bool,
    draft: Option<String>,
    selected: usize,
    chosen: BTreeSet<usize>,
}

impl Watch {
    /// Poll only the worker for this workspace, project, catalog generation and topic.
    pub(super) fn sync(&mut self, cx: &Desk, ctx: &egui::Context, question: &str) {
        if !cx.has_project() {
            *self = Self::default();
            return;
        }
        let binding = (cx.workspace_id, cx.project_id);
        if self.binding != Some(binding) {
            *self = Self {
                binding: Some(binding),
                ..Self::default()
            };
        }
        let Some(catalog) = cx
            .note_catalog
            .as_ref()
            .filter(|c| c.papers.len() == cx.papers.len())
        else {
            self.invalidate();
            return;
        };
        if !self.current(cx) || self.question != question {
            if self.question != question {
                self.draft = None;
            }
            self.invalidate();
            self.catalog = Some(Arc::clone(catalog));
            self.projection = cx.papers.as_ptr() as usize;
            self.question = question.to_owned();
            let (send, receive) = oneshot::channel();
            self.pending = Some(receive);
            let catalog = Arc::clone(catalog);
            let store = cx.store.clone();
            let scope = cx.key();
            let project = cx.project_id;
            let question = self.question.clone();
            let ctx = ctx.clone();
            cx.runtime.spawn_blocking(move || {
                if send.is_closed() {
                    return;
                }
                let result = Feed::load(&store, &scope, project, &catalog, &question, || {
                    send.is_closed()
                });
                if send.send(result).is_ok() {
                    ctx.request_repaint();
                }
            });
        }
        let Some(reply) = &mut self.pending else {
            return;
        };
        match reply.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => {
                self.issue = Some(
                    tr!(
                        "Watch interrupted. Refresh to retry.",
                        "文献观察已中断，请刷新重试。"
                    )
                    .into(),
                );
            }
            Ok(Err(error)) => self.issue = Some(error.to_string()),
            Ok(Ok(feed)) => self.feed = Some(feed),
        }
        self.pending = None;
    }

    // The library publishes a copy-on-write catalog and a fresh, same-order PaperInfo vector.
    // Keep the Arc alive so a later allocation cannot look like the observed generation.
    fn current(&self, cx: &Desk) -> bool {
        self.binding == Some((cx.workspace_id, cx.project_id))
            && self
                .catalog
                .as_ref()
                .zip(cx.note_catalog.as_ref())
                .is_some_and(|(old, new)| {
                    Arc::ptr_eq(old, new)
                        && new.papers.len() == cx.papers.len()
                        && self.projection == cx.papers.as_ptr() as usize
                })
    }

    fn invalidate(&mut self) {
        // Dropping the old receiver cancels work and rejects even a result already in transit.
        self.pending = None;
        self.catalog = None;
        self.feed = None;
        self.issue = None;
        self.chosen.clear();
        self.selected = 0;
    }

    /// Only linked papers contribute to the project badge, even when discovery is open.
    pub(super) fn unread(&self) -> usize {
        self.feed.as_ref().map_or(0, |feed| feed.unread.len())
    }

    /// IDs follow the visible project list, never a hash-map or discovery order.
    pub(super) fn linked_updates(&self) -> Vec<PaperId> {
        let Some(feed) = &self.feed else {
            return Vec::new();
        };
        feed.unread.clone()
    }

    pub(super) fn ready(&self) -> bool {
        self.feed.is_some()
    }

    pub(super) fn issue_text(&self) -> Option<&str> {
        self.issue.as_deref()
    }

    fn mark(&mut self, cx: &Desk, discovery: bool, index: usize) -> Result<()> {
        if !self.current(cx) {
            return Err(stale());
        }
        let feed = self.feed.as_mut().ok_or_else(stale)?;
        let rows = if discovery {
            &mut feed.discovery
        } else {
            &mut feed.linked
        };
        let row = rows.get_mut(index).ok_or_else(stale)?;
        paper_info(cx, row, discovery).ok_or_else(stale)?;
        if row.change != Change::Seen {
            row.acknowledge(&cx.store, &cx.key(), discovery)?;
            if !discovery {
                feed.unread.retain(|id| *id != row.id);
            }
        }
        Ok(())
    }

    fn save_terms(&mut self, cx: &Desk, terms: Option<&str>) -> Result<()> {
        if !self.current(cx) || !self.ready() {
            return Err(stale());
        }
        cx.store.put(Table::Session, &cx.key(), TOPICS, &terms)?;
        self.draft = None;
        self.invalidate();
        Ok(())
    }

    /// Only a deliberate review returns paper IDs to the parent. This does not send anything.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        question: &str,
    ) -> Option<Vec<PaperId>> {
        self.sync(cx, ui.ctx(), question);
        let binding = self.binding?;
        let action = ui
            .push_id(("literature-watch", binding), |ui| self.view(ui, cx))
            .inner?;
        self.issue = None;
        let result = match action {
            Action::Refresh => {
                cx.emit(Intent::Refresh);
                self.invalidate();
                Ok(())
            }
            Action::Apply(terms) => self.save_terms(cx, terms.as_deref()),
            Action::Seen => self.mark(cx, self.discovery, self.selected),
            Action::Link | Action::Open | Action::Review => {
                return match self.act(cx, action) {
                    Ok(ids) => ids,
                    Err(error) => {
                        self.issue = Some(error.to_string());
                        None
                    }
                };
            }
        };
        if let Err(error) = result {
            self.issue = Some(error.to_string());
        }
        ui.ctx().request_repaint();
        None
    }

    fn act(&self, cx: &mut Desk, action: Action) -> Result<Option<Vec<PaperId>>> {
        if !self.current(cx) {
            return Err(stale());
        }
        let rows = self.feed.as_ref().ok_or_else(stale)?.rows(self.discovery);
        let resolve = |i: usize| {
            let row = rows.get(i).ok_or_else(stale)?;
            paper_info(cx, row, self.discovery).ok_or_else(stale)
        };
        let selected = resolve(self.selected)?;
        match action {
            Action::Review if !self.discovery => {
                let ids = if self.chosen.is_empty() {
                    vec![selected.id]
                } else {
                    self.chosen
                        .iter()
                        .map(|&i| resolve(i).map(|p| p.id))
                        .collect::<Result<_>>()?
                };
                return Ok(Some(ids));
            }
            Action::Link if self.discovery => cx.emit(Intent::LinkPapers(vec![selected.id])),
            Action::Open if !self.discovery => {
                let path = selected.pdf.clone().ok_or_else(stale)?;
                let sha = selected.sha.ok_or_else(stale)?;
                cx.emit(Intent::OpenPdf {
                    path,
                    sha: Some(sha),
                    page: None,
                    boxes: vec![],
                });
            }
            _ => return Err(stale()),
        }
        Ok(None)
    }
}

fn paper_info<'a>(cx: &'a Desk, row: &Row, discovery: bool) -> Option<&'a PaperInfo> {
    let paper = cx.note_catalog.as_ref()?.papers.get(row.index)?;
    cx.papers.get(row.index).filter(|p| {
        paper.id == row.id
            && p.id == row.id
            && p.sha == paper.meta.sha
            && p.title == paper.meta.title
            && p.projects.contains(&cx.project_id) != discovery
    })
}

fn stale() -> DeskError {
    DeskError::Conflict(
        tr!(
            "The library changed. Refresh and select again.",
            "文献库已变化，请刷新后重新选择。"
        )
        .into(),
    )
}
