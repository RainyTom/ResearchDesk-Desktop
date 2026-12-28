//! An applied direction and its local, undoable working copy. Opening a turn never writes.
use super::{Direction, Edge, Mark, Paper, Pick};

#[derive(Default)]
pub(super) struct Review {
    pub(super) saved: Direction,
    pub(super) draft: Direction,
    undo: Vec<Direction>,
    pub(super) dirty: bool,
    pub(super) touched: bool,
}

impl Review {
    pub(super) fn from_saved(saved: Direction) -> Self {
        Self {
            draft: saved.clone(),
            saved,
            ..Self::default()
        }
    }

    pub(super) fn offer(&mut self, papers: &[Paper], edges: &[Edge]) -> rd_core::Result<()> {
        // A rejected merge (for example a different PDF version) cannot partly change the preview.
        let mut next = self.draft.clone();
        next.merge(papers, edges)?;
        if next != self.draft {
            let old = std::mem::replace(&mut self.draft, next);
            self.remember(old);
            self.dirty = self.draft != self.saved;
        }
        Ok(())
    }

    fn remember(&mut self, direction: Direction) {
        if self.undo.len() == 16 {
            self.undo.remove(0);
        }
        self.undo.push(direction);
    }

    fn edit(&mut self, update: impl FnOnce(&mut Direction)) {
        let old = self.draft.clone();
        update(&mut self.draft);
        if self.draft != old {
            self.remember(old);
            self.dirty = self.draft != self.saved;
            self.touched = true;
        }
    }

    pub(super) fn mark(&mut self, pick: Pick, mark: Mark) {
        self.edit(|draft| match pick {
            Pick::Node(i) => draft.set_node(i, mark),
            Pick::Edge(i) => draft.set_edge(i, mark),
        });
    }

    pub(super) fn text(&mut self, edge: Option<usize>, text: String) {
        self.edit(|draft| match edge {
            Some(i) => draft.comments[i] = text,
            None => draft.focus = text,
        });
    }

    pub(super) fn decline(&mut self, i: usize) {
        if self.saved.edges.contains(&self.draft.edges[i]) {
            return;
        }
        let (a, b) = (self.draft.edges[i].from, self.draft.edges[i].to);
        let prune = [a, b].map(|id| !self.saved.papers.iter().any(|p| p.id == id));
        self.edit(|draft| {
            draft.edges.remove(i);
            draft.links.remove(i);
            draft.comments.remove(i);
            for (id, new_paper) in [a, b].into_iter().zip(prune) {
                if new_paper
                    && !draft.edges.iter().any(|e| e.from == id || e.to == id)
                    && let Some(n) = draft.papers.iter().position(|p| p.id == id)
                    && draft.nodes[n] == Mark::Normal
                {
                    draft.papers.remove(n);
                    draft.nodes.remove(n);
                }
            }
        });
    }

    pub(super) fn clear(&mut self) {
        self.edit(|draft| {
            *draft = Direction {
                revision: draft.revision,
                ..Direction::default()
            }
        });
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn undo(&mut self) {
        if let Some(mut previous) = self.undo.pop() {
            previous.revision = self.saved.revision;
            self.draft = previous;
            self.dirty = self.draft != self.saved;
            self.touched = true;
        }
    }

    pub(super) fn restore(&mut self, previous: Direction) {
        self.edit(move |draft| *draft = previous);
    }

    pub(super) fn applied(&mut self) {
        // The previous applied version is project history, not authority cached by this editor.
        self.saved.clone_from(&self.draft);
        self.undo.clear();
        self.dirty = false;
        self.touched = false;
    }
}
