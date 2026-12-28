//! The attachment chip authorizes metadata only. A separate per-turn control selects native PDF search.
use super::*;
use crate::flow::{
    discussions::{Anchor, Discussion, Origin},
    focus::Filter,
    library::{
        noted,
        passages::{self, Document},
        selection as support,
    },
};

#[derive(Default)]
pub(super) struct Selection {
    versions: Vec<(PaperId, Revision)>,
    filter: Option<Filter>,
    attachments: Vec<PaperId>,
    references: crate::flow::library::references::References,
    notes: Vec<Source>,
    pub(super) coverage: String,
}

impl Selection {
    pub(super) fn new(input: &Choices, filter: &Filter) -> Self {
        let scoped = !input.papers.is_empty() || input.search_notes || input.search_pdfs;
        Self {
            attachments: input.papers.clone(),
            references: input.references.clone(),
            filter: scoped.then(|| filter.clone()),
            ..Self::default()
        }
    }

    pub(super) fn record(&mut self, passage: &passages::Passage) -> Result<()> {
        match &passage.source {
            Source::Pdf { sha, .. } => {
                let paper = passage.paper.ok_or_else(stale)?;
                if !self.versions.contains(&(paper, *sha)) {
                    self.versions.push((paper, *sha));
                }
            }
            Source::Text { .. } => self.notes.push(passage.source.clone()),
            Source::Run { .. } => return Err(stale()),
        }
        Ok(())
    }

    pub(super) fn include(
        &mut self, input: &mut Choices, passages: impl IntoIterator<Item = passages::Passage>,
    ) -> Result<()> {
        let mut seen = false;
        for passage in passages {
            seen = true;
            self.record(&passage)?;
            if !input.evidence.iter().any(|e| e.source == passage.source) {
                input.evidence.push(Evidence {
                    id: EvidenceId::new(),
                    source: passage.source,
                    excerpt: passage.text,
                    verified: false,
                });
            }
        }
        if !seen { return Err(support::excluded()); }
        Ok(())
    }

    pub(super) fn check(&self, cx: &Desk) -> Result<()> {
        self.references.validate(cx, &self.attachments, &cx.focus)?;
        if let Some(filter) = &self.filter {
            if filter != &cx.focus {
                return Err(stale());
            }
            if filter.active() || !self.notes.is_empty() {
                let catalog = cx.note_catalog.as_ref().ok_or_else(stale)?;
                for id in self
                    .versions
                    .iter()
                    .map(|(id, _)| id)
                    .chain(&self.attachments)
                {
                    if !catalog.papers.iter().any(|p| {
                        p.id == *id && (p.projects.contains(&cx.project_id) || self.references.allows(*id, p.meta.sha)) && filter.paper(p)
                    }) {
                        return Err(stale());
                    }
                }
                for source in &self.notes {
                    let Source::Text { file, sha, .. } = source else {
                        return Err(stale());
                    };
                    if file.root != cx.vault_id
                        || !catalog.notes.iter().any(|n| {
                            n.path == file.path
                                && n.revision == *sha
                                && noted::visible(n, cx.has_project())
                                && filter.note(n)
                        })
                    {
                        return Err(stale());
                    }
                }
            }
        }
        for (id, sha) in &self.versions {
            if !cx
                .papers
                .iter()
                .any(|p| p.id == *id && p.sha == Some(*sha)
                    && (p.projects.contains(&cx.project_id) || self.references.allows(*id, p.sha)))
            {
                return Err(stale());
            }
        }
        Ok(())
    }
}

pub(super) fn documents(cx: &Desk, input: &Choices) -> Result<Vec<Document>> {
    if !cx.has_project() {
        return Err(stale());
    }
    input.references.validate(cx, &input.papers, &cx.focus)?;
    let ids: std::collections::HashSet<_> = input.papers.iter().copied().collect();
    if input.search_pdfs && ids.len() > cx.focus.limit() {
        return Err(support::over_budget(cx.focus.limit()));
    }
    let allowed = if cx.focus.active() && (input.search_pdfs || !ids.is_empty()) {
        let catalog = cx.note_catalog.as_ref().ok_or_else(stale)?;
        let matches: std::collections::HashSet<_> = catalog
            .papers
            .iter()
            .filter(|p| (p.projects.contains(&cx.project_id) || input.references.allows(p.id, p.meta.sha)) && cx.focus.paper(p))
            .map(|p| p.id)
            .collect();
        if !ids.is_subset(&matches) {
            return Err(support::excluded());
        }
        Some(matches)
    } else {
        None
    };
    if !input.search_pdfs {
        return Ok(vec![]);
    }
    let docs: Vec<_> = cx
        .papers
        .iter()
        .filter_map(|paper| {
            if !(paper.projects.contains(&cx.project_id) || input.references.allows(paper.id, paper.sha))
                || (!ids.is_empty() && !ids.contains(&paper.id))
                || allowed.as_ref().is_some_and(|set| !set.contains(&paper.id))
            {
                return None;
            }
            let sha = paper.sha?;
            Some(Document {
                id: paper.id,
                path: paper
                    .pdf
                    .clone()
                    .unwrap_or_else(|| cx.store.object_path(sha)),
                sha,
            })
        })
        .collect();
    if (docs.is_empty() && !input.search_notes) || (!ids.is_empty() && docs.len() != ids.len()) {
        return Err(DeskError::Missing(
            tr!(
                "Check that the selected papers and their PDFs are linked to this project.",
                "请确认所选论文及其 PDF 已关联到当前课题。"
            )
            .into(),
        ));
    }
    Ok(docs)
}

/// A user-reviewed subset must never be replaced by a new ranked query.
pub(super) enum Plan {
    Automatic(Search),
    Selected(Selection),
}

pub(super) struct Search {
    docs: Vec<Document>,
    attached: usize,
    notes: Option<noted::Scope>,
    named: Vec<DocumentId>,
    filter: Filter,
    workspace: WorkspaceId,
}

impl Search {
    pub(super) fn capture(cx: &Desk, input: &Choices) -> Result<Self> {
        let docs = documents(cx, input)?;
        let named = input.references.note_ids();
        let explicit = if input.search_pdfs { input.papers.len() } else { 0 };
        if explicit + named.len() > cx.focus.limit() { return Err(support::over_budget(cx.focus.limit())); }
        if !named.is_empty() && !input.search_notes { return Err(support::excluded()); }
        let notes = if input.search_notes {
            Some(support::note_scope(
                cx,
                cx.note_catalog.as_ref().ok_or_else(stale)?,
                &cx.focus,
            )?)
        } else {
            None
        };
        Ok(Self {
            docs,
            attached: explicit,
            notes,
            named,
            filter: cx.focus.clone(),
            workspace: cx.workspace_id,
        })
    }

    pub(super) fn collect(
        self,
        store: &rd_store::Store,
        input: &mut Choices,
        cancel: &CancellationToken,
    ) -> Result<Selection> {
        let mut selection = Selection::new(input, &self.filter);
        if !input.search_notes && !input.search_pdfs {
            return Ok(selection);
        }
        let limit = self.filter.limit();
        let passages = self.ranked(store, &input.query, cancel)?;
        selection.coverage = support::receipt(&passages, limit);
        selection.include(input, passages)?;
        Ok(selection)
    }

    pub(super) fn ranked(
        self, store: &rd_store::Store, query: &str, cancel: &CancellationToken,
    ) -> Result<Vec<passages::Passage>> {
        let notes = match self.notes {
            Some(scope) if !self.named.is_empty() => scope.named(query, &self.named, self.filter.limit() - self.attached, cancel)?,
            Some(scope) => scope.find(query, None, cancel)?,
            None => Vec::new(),
        };
        let attached = self.attached;
        let mut pdf = if self.docs.is_empty() {
            Vec::new()
        } else if attached > 0 {
            passages::retrieve(self.docs, query, cancel)?
        } else {
            match passages::indexed(store, self.workspace, self.docs, query, cancel) {
                Ok(result) => result.passages,
                Err(DeskError::Missing(_)) if !notes.is_empty() => Vec::new(),
                Err(e) => return Err(e),
            }
        };
        if cancel.is_cancelled() { return Err(DeskError::Cancelled); }
        pdf.truncate(self.filter.limit() - self.named.len());
        support::combine(pdf, notes, self.filter.limit(), attached)
    }
}

impl Chat {
    pub(super) fn link_answer(&mut self, ctx: &egui::Context, cx: &mut Desk, id: TaskId) {
        let Some(turn) = self.history.last() else {
            return;
        };
        if self.history[self.first..].iter().any(|prior| {
            prior.private.is_some()
                || prior.context.needs_run_consent()
                || prior
                    .context
                    .items
                    .iter()
                    .any(|item| match &item.evidence.source {
                        Source::Pdf { .. } => false,
                        Source::Text { file, .. } => {
                            file.root != cx.vault_id || !rd_library::is_note(&file.path)
                        }
                        Source::Run { .. } => true,
                    })
        }) {
            return;
        }
        let indices = crate::ui::library::project_links(cx, turn);
        if indices.is_empty() {
            return;
        }
        let anchors = indices
            .iter()
            .map(|&index| {
                let e = &turn.context.items[index].evidence;
                Anchor {
                    ordinal: u16::try_from(index + 1).ok(),
                    source: e.source.clone(),
                    excerpt: e.excerpt.clone(),
                }
            })
            .collect();
        cx.remember_discussion(
            ctx,
            Discussion {
                id,
                workspace: cx.workspace_id,
                project: Some(cx.project_id),
                origin: Origin::Project(self.thread),
                query: turn.context.query.clone(),
                answer: turn.answer.clone(),
                model: turn.label.clone(),
                anchors,
            },
        );
        self.linked.insert(self.history.len() - 1, (id, indices));
        self.auto_source = Some(id);
    }
}

impl Threads {
    pub(in crate::ui::research) fn locate(
        &mut self,
        cx: &mut Desk,
        thread: TaskId,
        id: TaskId,
    ) -> bool {
        let find = |chat: &Chat| {
            if chat.thread != thread
                || chat.binding != Some((cx.workspace_id, cx.project_id))
                || chat.busy()
            {
                return None;
            }
            if chat.local.as_ref().is_some_and(|tray| tray.id == id) {
                return Some(chat.history.len());
            }
            chat.turns.iter().find_map(|(&index, mark)| (mark.id == id).then_some(index))
                .or_else(|| chat.linked.iter().find_map(|(&index, (key, _))| (*key == id).then_some(index)))
        };
        if let Some(index) = find(&self.active) {
            self.active.jump = Some(index);
        } else if !self.active.busy() {
            let Some((tab, index)) = self
                .recent
                .iter()
                .enumerate()
                .find_map(|(i, chat)| find(chat).map(|index| (i, index)))
            else {
                return false;
            };
            self.select(tab, cx);
            self.active.jump = Some(index);
        } else {
            return false;
        }
        if self.active.jump == Some(self.active.history.len()) && let Some(tray) = &mut self.active.local {
            tray.reveal = true;
            tray.selected_only = false;
            self.active.jump = None;
        }
        self.active.focus = false;
        true
    }
}
