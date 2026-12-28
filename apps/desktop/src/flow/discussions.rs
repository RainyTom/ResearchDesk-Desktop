//! Backlinks to completed, verified exchanges. No permissions travel with a link.
mod ledger;
#[cfg(test)]
mod tests;
mod view;
mod worker;

use crate::desk::Desk;
use ledger::{Change, Ledger, Owner};
#[cfg(test)]
use ledger::{KEY, MAX_TURNS};
use rd_core::{
    DeskError, FileRef, ProjectId, Rect10000, Result, Revision, Source, TaskId, WorkspaceId, tr,
};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, fmt, sync::Arc};
use view::View;
use worker::{Pending, Worker};

/// Exact PDF geometry or vault note lines and their original excerpt, never a translation.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub source: Source,
    pub excerpt: String,
    /// Original one-based token (S for project chat, E otherwise); never infer it from position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u16>,
}

/// The originating chat, not a grant to load a project or a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Origin {
    Library,
    Reader(Revision),
    Project(TaskId),
}

/// A user-visible completed exchange. This projection deliberately cannot resume a request.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discussion {
    pub id: TaskId,
    pub workspace: WorkspaceId,
    pub project: Option<ProjectId>,
    pub origin: Origin,
    pub query: String,
    pub answer: String,
    pub model: String,
    pub anchors: Vec<Anchor>,
}

impl fmt::Debug for Discussion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Discussion")
            .field("id", &self.id)
            .field("anchor_count", &self.anchors.len())
            .finish_non_exhaustive()
    }
}

impl Discussion {
    // Every local transcript begins with its literal retrieval rank, even when
    // the model label is localized or a source contains citation-like text.
    fn library_answer(&self) -> bool {
        self.origin == Origin::Library
            && self.project.is_none()
            && !self
                .answer
                .trim_start()
                .strip_prefix('E')
                .is_some_and(|rest| {
                    rest.trim_start_matches(|c: char| c.is_ascii_digit())
                        .starts_with(" · ")
                })
    }

    fn references(&self, sha: Revision) -> bool {
        self.anchors
            .iter()
            .any(|a| matches!(a.source, Source::Pdf { sha: s, .. } if s == sha))
    }

    fn references_note(&self, file: &FileRef, sha: Revision) -> bool {
        self.anchors.iter().any(
            |a| matches!(&a.source, Source::Text { file: f, sha: s, .. } if f == file && *s == sha),
        )
    }
}

#[derive(Default)]
pub(crate) struct Shelf {
    worker: Option<Worker>,
    pending: VecDeque<Pending>,
    project: Option<Cache>,
    library: Option<Cache>,
    empty: Arc<Vec<Discussion>>,
    empty_graph: Arc<Vec<Arc<Discussion>>>,
}

impl Shelf {
    fn slot(&mut self, owner: Owner) -> &mut Option<Cache> {
        if owner.project.is_some() {
            &mut self.project
        } else {
            &mut self.library
        }
    }

    fn cache(&self, owner: Owner) -> Option<&Cache> {
        if owner.project.is_some() {
            self.project.as_ref()
        } else {
            self.library.as_ref()
        }
    }
}

struct Cache {
    owner: Owner,
    ledger: Ledger,
    view: Option<View>,
}

impl Cache {
    fn new(owner: Owner, ledger: Ledger) -> Self {
        Self {
            owner,
            ledger,
            view: None,
        }
    }
}

impl Desk {
    /// Refreshing an identical local result in one project thread is not another answer.
    /// Only reuse links that are still visible, never a removed or stale record.
    pub(crate) fn remember_project_lookup(
        &mut self,
        ctx: &egui::Context,
        turn: Discussion,
    ) -> TaskId {
        if let Some(id) = self
            .discussion_view(ctx)
            .and_then(|view| view.project_match(&turn))
        {
            return id;
        }
        let id = turn.id;
        self.remember_discussion(ctx, turn);
        id
    }

    /// Only the completed exchange and its verified, in-scope excerpts may be linked.
    pub(crate) fn remember_discussion(&mut self, ctx: &egui::Context, mut turn: Discussion) {
        self.poll_discussions();
        let owner = Owner::of(self).for_turn(&turn);
        if turn.anchors.len() <= 64 {
            // Legacy exchanges can repeat an excerpt. Numbered anchors must instead
            // reject any repeated token, even when the associated excerpt is identical.
            let mut index = 0;
            while index < turn.anchors.len() {
                if turn.anchors[index].ordinal.is_none()
                    && turn.anchors[..index].contains(&turn.anchors[index])
                {
                    turn.anchors.remove(index);
                } else {
                    index += 1;
                }
            }
        }
        if !turn.valid(owner) || !turn.available(self) {
            self.status(tr!(
                "This exchange could not be safely linked to the current source versions.",
                "本轮对话无法安全关联到当前版本的论文或笔记。"
            ));
            return;
        }
        self.change_discussion(ctx, owner, Change::Add(Arc::new(turn)));
    }

    fn change_discussion(&mut self, ctx: &egui::Context, owner: Owner, change: Change) {
        let cache = self
            .discussions
            .slot(owner)
            .get_or_insert_with(|| Cache::new(owner, Ledger::default()));
        match cache.ledger.apply(&change) {
            Ok(true) => cache.view = None,
            Ok(false) => return,
            Err(error) => {
                self.status(error.to_string());
                return;
            }
        }
        self.queue_discussion(ctx, owner, change);
    }

    // The graph reads only the workspace ledger, even while a project is selected.
    // Project panes overlay those same public answers, never the reverse.
    fn scoped_view(
        &mut self,
        ctx: &egui::Context,
        owner: Owner,
        shared: Option<Arc<Vec<Arc<Discussion>>>>,
    ) -> Option<&mut View> {
        if self.discussions.cache(owner).is_none() {
            *self.discussions.slot(owner) = Some(Cache::new(owner, Ledger::default()));
            self.queue_discussion(ctx, owner, Change::Load);
        }
        let cache = self.discussions.cache(owner)?;
        if cache
            .view
            .as_ref()
            .is_none_or(|view| !view.current(self, shared.as_ref()))
        {
            let view = View::build(self, &cache.ledger, shared, cache.view.as_ref());
            self.discussions.slot(owner).as_mut()?.view = Some(view);
        }
        self.discussions.slot(owner).as_mut()?.view.as_mut()
    }

    /// Current workspace-only model answers; identity is stable across warm lookups.
    pub(crate) fn graph_discussions(&mut self, ctx: &egui::Context) -> Arc<Vec<Arc<Discussion>>> {
        self.poll_discussions();
        self.scoped_view(ctx, Owner::of(self).library(), None)
            .map(|view| view.shared.clone())
            .unwrap_or_else(|| self.discussions.empty_graph.clone())
    }

    fn discussion_view(&mut self, ctx: &egui::Context) -> Option<&mut View> {
        let owner = Owner::of(self);
        let shared = if owner.project.is_some() {
            Some(self.graph_discussions(ctx))
        } else {
            self.poll_discussions();
            None
        };
        self.scoped_view(ctx, owner, shared)
    }

    /// Exact PDF revision, newest first within each ledger (active project, then workspace).
    pub(crate) fn paper_discussions(
        &mut self,
        ctx: &egui::Context,
        sha: Revision,
    ) -> Arc<Vec<Discussion>> {
        self.discussion_view(ctx)
            .map(|view| view.paper(sha))
            .unwrap_or_else(|| self.discussions.empty.clone())
    }

    /// Exact vault, path and revision, newest first within each ledger (active project, then workspace).
    pub(crate) fn note_discussions(
        &mut self,
        ctx: &egui::Context,
        file: &FileRef,
        sha: Revision,
    ) -> Arc<Vec<Discussion>> {
        self.discussion_view(ctx)
            .map(|view| view.note(file, sha))
            .unwrap_or_else(|| self.discussions.empty.clone())
    }

    /// Find a previously linked exchange in the current scope, never by answer text.
    pub(crate) fn discussion_for(
        &mut self,
        ctx: &egui::Context,
        id: TaskId,
    ) -> Option<Arc<Discussion>> {
        self.discussion_view(ctx)?.find(id)
    }

    /// Recheck the full displayed record at dispatch time, not just its chat or turn id.
    pub(crate) fn discussion_is_current(&self, turn: &Discussion, sha: Revision) -> bool {
        let owner = Owner::of(self).for_turn(turn);
        self.discussions.cache(owner).is_some_and(|cache| {
            cache.owner == owner
                && cache.ledger.0.iter().any(|row| row.as_ref() == turn)
                && turn.references(sha)
                && turn.available(self)
        })
    }

    /// Invoked only after the user confirms unlinking this exchange, not deleting its chat.
    pub(crate) fn remove_discussion(&mut self, ctx: &egui::Context, sha: Revision, id: TaskId) {
        if let Some(turn) = self
            .discussion_for(ctx, id)
            .filter(|row| row.references(sha))
        {
            self.change_discussion(ctx, Owner::of(self).for_turn(&turn), Change::Remove(turn));
        }
    }

    /// Unlink a user-confirmed, currently visible exchange from all its sources at once.
    pub(crate) fn unlink_discussion(&mut self, ctx: &egui::Context, id: TaskId) {
        if let Some(turn) = self.discussion_for(ctx, id) {
            self.change_discussion(ctx, Owner::of(self).for_turn(&turn), Change::Remove(turn));
        }
    }
}
