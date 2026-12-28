//! One visibility decision per exchange, shared by both reading panes and the chat.
use super::*;
use crate::flow::library::noted;
use rd_core::{RelPath, RootId};
use rd_library::Catalog;
use std::{collections::HashMap, sync::Weak};

type Papers = HashMap<Revision, Option<(usize, bool)>>;

// Index only referenced paths and versions, not the entire library. The note paths are
// borrowed from the ledger and need not survive beyond this projection.
struct Sources<'a> {
    papers: Papers,
    notes: HashMap<&'a RelPath, Option<Revision>>,
    vault: RootId,
}

impl<'a> Sources<'a> {
    fn collect(cx: &Desk, rows: impl Iterator<Item = &'a Discussion>, project: bool) -> Self {
        let mut papers = Papers::new();
        let mut notes = HashMap::new();
        for anchor in rows.flat_map(|row| &row.anchors) {
            match &anchor.source {
                Source::Pdf { sha, .. } => {
                    papers.insert(*sha, None);
                }
                Source::Text { file, .. } if file.root == cx.vault_id => {
                    notes.insert(&file.path, None);
                }
                _ => {}
            }
        }
        if !papers.is_empty() {
            for (i, paper) in cx.papers.iter().enumerate() {
                if let Some(slot) = paper.sha.and_then(|s| papers.get_mut(&s)) {
                    let member = paper.projects.contains(&cx.project_id);
                    if slot.is_none() || member {
                        *slot = Some((i, member));
                    }
                }
            }
        }
        // Only the active snapshot is eligible. The library worker has already filtered
        // private notes by the complete YAML header (which may exceed the preview).
        if !notes.is_empty()
            && cx.vault.is_some()
            && let Some(book) = &cx.note_catalog
        {
            for note in &book.notes {
                if let Some(slot) = notes.get_mut(&note.path)
                    && noted::visible(note, project)
                    && (project || note.project.is_none())
                {
                    // Ambiguous paths cannot be resolved by choosing whichever row is last.
                    *slot = Some(if slot.is_some() {
                        Revision([0; 32])
                    } else {
                        note.revision
                    });
                }
            }
        }
        Self {
            papers,
            notes,
            vault: cx.vault_id,
        }
    }

    fn allows(&self, row: &Discussion) -> bool {
        let project_only = matches!(row.origin, Origin::Project(_));
        row.anchors.iter().all(|anchor| match &anchor.source {
            Source::Pdf { sha, .. } => {
                self.papers[sha].is_some_and(|(_, member)| !project_only || member)
            }
            Source::Text { file, sha, .. } => {
                file.root == self.vault && self.notes.get(&file.path) == Some(&Some(*sha))
            }
            Source::Run { .. } => false,
        })
    }
}

impl Discussion {
    pub(super) fn available(&self, cx: &Desk) -> bool {
        Sources::collect(cx, std::iter::once(self), self.project.is_some()).allows(self)
    }
}

type Links = Arc<Vec<Discussion>>;

pub(super) struct View {
    papers: (usize, usize),
    witnesses: Papers,
    displaced: HashMap<Revision, usize>,
    scan_missing: bool,
    catalog: Option<Weak<Catalog>>,
    vault: Option<RootId>,
    rows: Vec<Arc<Discussion>>,
    pub(super) shared: Arc<Vec<Arc<Discussion>>>,
    paper: Option<(Revision, Links)>,
    note: Option<(FileRef, Revision, Links)>,
}

impl View {
    pub(super) fn current(&self, cx: &Desk, shared: Option<&Arc<Vec<Arc<Discussion>>>>) -> bool {
        // A normal refresh replaces the catalog or detaches its Weak via Arc::make_mut.
        // Also watch the previous slot across in-place changes, including B -> C -> B.
        shared.is_none_or(|rows| Arc::ptr_eq(&self.shared, rows))
            && self.vault == cx.vault.as_ref().map(|_| cx.vault_id)
            && self.catalog.as_ref().map(Weak::as_ptr) == cx.note_catalog.as_ref().map(Arc::as_ptr)
            && self.papers == (cx.papers.as_ptr() as usize, cx.papers.len())
            && self.witnesses.iter().all(|(&digest, witness)| {
                if let Some((index, member)) = *witness {
                    let paper = &cx.papers[index];
                    paper.sha == Some(digest) && paper.projects.contains(&cx.project_id) == member
                } else {
                    self.displaced
                        .get(&digest)
                        .is_none_or(|&i| cx.papers[i].sha != Some(digest))
                }
            })
            && (!self.scan_missing
                || !cx.papers.iter().any(|paper| {
                    paper
                        .sha
                        .is_some_and(|sha| self.witnesses.get(&sha) == Some(&None))
                }))
    }

    pub(super) fn build(
        cx: &Desk,
        ledger: &Ledger,
        shared: Option<Arc<Vec<Arc<Discussion>>>>,
        previous: Option<&Self>,
    ) -> Self {
        let sources = Sources::collect(cx, ledger.0.iter().map(Arc::as_ref), shared.is_some());
        let mut displaced = HashMap::new();
        let mut scan_missing = false;
        for (&digest, witness) in &sources.papers {
            if witness.is_some() {
                continue;
            }
            let index = previous.and_then(|view| {
                view.witnesses
                    .get(&digest)
                    .copied()
                    .flatten()
                    .map(|(i, _)| i)
                    .or_else(|| view.displaced.get(&digest).copied())
            });
            if let Some(i) = index.filter(|&i| i < cx.papers.len()) {
                displaced.insert(digest, i);
            } else if cx.note_catalog.is_none() {
                // Without a snapshot or any previous slot, check all unknowns in one pass.
                scan_missing = true;
            }
        }
        let mut rows: Vec<_> = ledger
            .0
            .iter()
            .filter(|row| sources.allows(row))
            .cloned()
            .collect();
        let shared = if let Some(shared) = shared {
            // The two newest-first ledgers have no shared clock. Keep the active
            // project's group first and the workspace group contiguous after it.
            rows.extend(shared.iter().cloned());
            shared
        } else {
            Arc::new(
                rows.iter()
                    .filter(|row| row.library_answer())
                    .cloned()
                    .collect(),
            )
        };
        Self {
            papers: (cx.papers.as_ptr() as usize, cx.papers.len()),
            witnesses: sources.papers,
            displaced,
            scan_missing,
            catalog: cx.note_catalog.as_ref().map(Arc::downgrade),
            vault: cx.vault.as_ref().map(|_| cx.vault_id),
            rows,
            shared,
            paper: None,
            note: None,
        }
    }

    pub(super) fn project_match(&self, candidate: &Discussion) -> Option<TaskId> {
        let Origin::Project(thread) = candidate.origin else {
            return None;
        };
        self.rows
            .iter()
            .find(|row| {
                row.origin == Origin::Project(thread)
                    && row.workspace == candidate.workspace
                    && row.project == candidate.project
                    && row.query == candidate.query
                    && row.model == candidate.model
                    && row.answer == candidate.answer
                    && row.anchors == candidate.anchors
            })
            .map(|row| row.id)
    }

    pub(super) fn find(&self, id: TaskId) -> Option<Arc<Discussion>> {
        // An id-only jump must not choose between colliding workspace and project rows.
        let mut matches = self.rows.iter().filter(|row| row.id == id);
        let row = matches.next()?;
        matches.next().is_none().then(|| row.clone())
    }

    fn matching(&self, include: impl Fn(&Discussion) -> bool) -> Links {
        Arc::new(
            self.rows
                .iter()
                .filter(|row| include(row))
                .map(|row| row.as_ref().clone())
                .collect(),
        )
    }

    // Keep one warm result for each pane so alternating PDF and note draws do not
    // repeatedly copy excerpts, answers or geometry.
    pub(super) fn paper(&mut self, sha: Revision) -> Links {
        if let Some((cached, links)) = &self.paper
            && *cached == sha
        {
            return links.clone();
        }
        let links = self.matching(|row| row.references(sha));
        self.paper = Some((sha, links.clone()));
        links
    }

    pub(super) fn note(&mut self, file: &FileRef, sha: Revision) -> Links {
        if let Some((cached, version, links)) = &self.note
            && cached == file
            && *version == sha
        {
            return links.clone();
        }
        let links = self.matching(|row| row.references_note(file, sha));
        self.note = Some((file.clone(), sha, links.clone()));
        links
    }
}
