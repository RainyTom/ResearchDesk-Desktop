//! Explicit per-draft references. A library reference never grants project membership.
use super::{noted, selection};
use crate::{desk::Desk, flow::focus::Filter};
use rd_core::{DocumentId, PaperId, ProjectId, Result, Revision, RootId, WorkspaceId};
use rd_library::Note;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Domain {
    Project,
    Library,
}

impl Domain {
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::Project => "@project:",
            Self::Library => "@library:",
        }
    }

    pub(crate) fn includes(self, note: &Note, cx: &Desk) -> bool {
        if !noted::visible(note, cx.has_project()) {
            return false;
        }
        // The current snapshot is already filtered by the full project list. A
        // note is re-read under that authority before its contents can be used.
        match self {
            Self::Library => note.report && note.project.is_none(),
            Self::Project => cx.has_project() && (!note.report || note.project.is_some()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Owner {
    workspace: WorkspaceId,
    project: Option<ProjectId>,
}

impl Owner {
    fn new(cx: &Desk, domain: Domain) -> Self {
        Self {
            workspace: cx.workspace_id,
            project: (domain == Domain::Project).then_some(cx.project_id),
        }
    }

    fn domain(self) -> Domain {
        if self.project.is_some() {
            Domain::Project
        } else {
            Domain::Library
        }
    }

    fn current(self, cx: &Desk) -> bool {
        self.workspace == cx.workspace_id
            && self
                .project
                .is_none_or(|p| cx.has_project() && p == cx.project_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct PaperPin {
    owner: Owner,
    id: PaperId,
    sha: Option<Revision>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct NotePin {
    owner: Owner,
    root: RootId,
    id: DocumentId,
    sha: Revision,
}

#[derive(Clone, Default, Debug, Eq, PartialEq, Hash)]
pub(crate) struct References {
    papers: Vec<PaperPin>,
    notes: Vec<NotePin>,
}

impl References {
    pub(crate) fn bind_paper(&mut self, cx: &Desk, domain: Domain, id: PaperId) -> bool {
        let Some(p) = cx.papers.iter().find(|p| p.id == id) else {
            return false;
        };
        if self.papers.iter().any(|r| r.id == id)
            || (domain == Domain::Project
                && (!cx.has_project() || !p.projects.contains(&cx.project_id)))
        {
            return false;
        }
        self.papers.push(PaperPin {
            owner: Owner::new(cx, domain),
            id,
            sha: p.sha,
        });
        true
    }

    pub(crate) fn bind_note(&mut self, cx: &Desk, domain: Domain, id: DocumentId) -> bool {
        let Some(n) = cx.note_catalog.as_ref().and_then(|c| c.note(id)) else {
            return false;
        };
        if self.contains_note(id) || !domain.includes(n, cx) {
            return false;
        }
        self.notes.push(NotePin {
            owner: Owner::new(cx, domain),
            root: cx.vault_id,
            id,
            sha: n.revision,
        });
        true
    }

    pub(crate) fn library_version(&self, sha: Revision) -> Option<PaperId> {
        self.papers
            .iter()
            .find(|p| p.owner.project.is_none() && p.sha == Some(sha))
            .map(|p| p.id)
    }

    pub(crate) fn has_project(&self) -> bool {
        self.papers.iter().any(|p| p.owner.project.is_some())
            || self.notes.iter().any(|n| n.owner.project.is_some())
    }

    pub(crate) fn active(&self) -> bool {
        !self.papers.is_empty() || self.has_notes()
    }
    pub(crate) fn has_notes(&self) -> bool {
        !self.notes.is_empty()
    }
    pub(crate) fn note_ids(&self) -> Vec<DocumentId> {
        self.notes.iter().map(|n| n.id).collect()
    }
    pub(crate) fn contains_note(&self, id: DocumentId) -> bool {
        self.notes.iter().any(|n| n.id == id)
    }
    pub(crate) fn domain(&self, id: PaperId) -> Option<Domain> {
        self.papers
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.owner.domain())
    }
    pub(crate) fn allows(&self, id: PaperId, sha: Option<Revision>) -> bool {
        self.papers
            .iter()
            .any(|pin| pin.id == id && pin.sha == sha && pin.owner.project.is_none())
    }
    pub(crate) fn retain_papers(&mut self, ids: &[PaperId]) {
        self.papers.retain(|p| ids.contains(&p.id));
    }
    pub(crate) fn retain_notes(&mut self, mut keep: impl FnMut(Domain, DocumentId) -> bool) {
        self.notes.retain(|pin| keep(pin.owner.domain(), pin.id));
    }

    /// Recheck at preview and approval. No unresolved selection may broaden into automatic retrieval.
    pub(crate) fn validate(&self, cx: &Desk, papers: &[PaperId], filter: &Filter) -> Result<()> {
        for pin in &self.papers {
            if !pin.owner.current(cx)
                || !papers.contains(&pin.id)
                || !cx.papers.iter().any(|p| {
                    p.id == pin.id
                        && p.sha == pin.sha
                        && pin
                            .owner
                            .project
                            .is_none_or(|project| p.projects.contains(&project))
                })
                || (filter.active()
                    && !cx
                        .note_catalog
                        .as_ref()
                        .is_some_and(|book| book.paper(pin.id).is_some_and(|p| filter.paper(p))))
            {
                return Err(selection::excluded());
            }
        }
        for pin in &self.notes {
            if !pin.owner.current(cx)
                || cx.vault.is_none()
                || pin.root != cx.vault_id
                || !cx
                    .note_catalog
                    .as_ref()
                    .and_then(|book| book.note(pin.id))
                    .is_some_and(|n| {
                        n.revision == pin.sha
                            && pin.owner.domain().includes(n, cx)
                            && filter.note(n)
                    })
            {
                return Err(selection::excluded());
            }
        }
        Ok(())
    }
}
