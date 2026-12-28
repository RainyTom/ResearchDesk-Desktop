//! Paper-trail reopening and the local evolution shortcut. Neither path sends
//! anything, attaches extra records or grants authority; the normal reviewed
//! send lane remains the only way a model sees material.
use super::*;

impl TurnMark {
    /// Open this turn's frozen trail in `pane`, after rechecking the snapshot
    /// against current membership, pins, titles, shas, keys and active scope.
    pub(super) fn open_trail(
        &self,
        cx: &Desk,
        thread: TaskId,
        index: usize,
        pane: &mut crate::ui::conversation::trail::Pane,
        visit: crate::ui::conversation::trail::Visit,
    ) -> bool {
        let (Some(snapshot), edges) = (&self.trail, &self.trail_edges) else {
            return false;
        };
        if edges.is_empty()
            || !snapshot.still_authorized(cx)
            || !crate::ui::conversation::trail::sources_current(cx, edges)
        {
            return false;
        }
        pane.open_turn(
            cx,
            thread,
            true,
            index,
            snapshot.papers.clone(),
            edges.clone(),
            visit,
        )
    }
}

impl Chat {
    /// Reopen one completed reply's frozen trail. Production code calls
    /// `TurnMark::open_trail` directly (the transcript closure cannot borrow
    /// all of `self`); this whole-chat form serves the tests.
    #[cfg(test)]
    pub(super) fn reopen_trail(&mut self, cx: &mut Desk, index: usize) -> bool {
        let Some(mark) = self.turns.get(&index) else {
            return false;
        };
        mark.open_trail(
            cx,
            self.thread,
            index,
            &mut self.trail,
            crate::ui::conversation::trail::Visit::Full,
        )
    }

    /// Queue a reviewable evolution question over the currently scoped project
    /// papers. An existing draft is preserved by the normal queue mechanism.
    pub(super) fn trace_evolution(&mut self, cx: &Desk) {
        match agent::evolution_scope(cx, &self.input) {
            Ok((papers, query)) => {
                self.error.clear();
                self.seed_papers(query, papers);
            }
            Err(error) => self.error = error.to_string(),
        }
    }

    pub(super) fn trail_eligible(&self, cx: &Desk) -> bool {
        self.input.papers.len() >= 2
            || cx
                .papers
                .iter()
                .filter(|p| p.projects.contains(&cx.project_id))
                .count()
                >= 2
    }

    fn seed_papers(&mut self, query: String, papers: Vec<PaperId>) {
        if (self.input.query == query && self.input.papers == papers)
            || self
                .queued
                .iter()
                .any(|q| q.input.query == query && q.input.papers == papers)
        {
            return;
        }
        let next = Queued {
            input: Choices {
                query,
                papers,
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
}
