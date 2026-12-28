//! Freeze the user's scope before ranking. Only shortlisted rows become model inputs.
mod metadata;

use super::*;
use rd_core::{WorkspaceId, trf};
use std::{path::PathBuf, sync::RwLock};

pub(super) struct Pick {
    pub papers: Vec<Snapshot>,
    pub evidence: Vec<Passage>,
    pub coverage: String,
}

/// Keep the immutable catalog once, not a second copy of each record on the UI thread.
pub(super) struct Pool {
    catalog: Arc<rd_library::Catalog>,
    titles: Arc<HashMap<PaperId, String>>,
    allowed: Option<HashSet<PaperId>>,
    project: Option<ProjectId>,
    store: rd_store::Store,
    workspace: WorkspaceId,
    documents: Option<Vec<Document>>,
    notes: Option<(noted::Scope, Option<rd_core::DocumentId>)>,
    named: Vec<rd_core::DocumentId>,
    mixed: bool,
    filter: crate::flow::focus::Filter,
    attached: usize,
    evidence_index: Option<Arc<RwLock<rd_library::EvidenceIndex>>>,
}

impl Pool {
    #[cfg(test)]
    pub(super) fn capture(chat: &Chat, panel: &Panel, cx: &Desk, pdf: bool) -> Result<Self> {
        Self::capture_in(chat, panel, cx, pdf, None)
    }

    pub(super) fn capture_in(
        chat: &Chat, panel: &Panel, cx: &Desk, pdf: bool, selection: Option<HashSet<PaperId>>,
    ) -> Result<Self> {
        if !panel.catalog_ready || panel.loading || panel.bound.is_some_and(|b| b != (cx.vault_id, cx.project_id)) {
            return Err(stale());
        }
        chat.references.validate(cx, &chat.mentions, &cx.library_focus)?;
        let range = if selection.is_some() { Range::Selection } else { chat.effective_range() };
        let project = chat.effective_range().scope(cx);
        if project.is_some() && !cx.has_project() { return Err(stale()); }
        if range == Range::General { return Err(support::excluded()); }
        let allowed = match selection {
            Some(ids) => Some(ids),
            None => chat.allowed(panel)?,
        };
        if let Some(ids) = &allowed && (ids.is_empty() || ids.iter().any(|id| {
            panel.rows.get(id).and_then(|&i| panel.catalog.papers.get(i)).is_none_or(|p| {
                p.id != *id || project.is_some_and(|scope| !p.projects.contains(&scope))
            })
        })) { return Err(stale()); }
        let filter = cx.library_focus.clone();
        let attached = !chat.mentions.is_empty() || matches!(range, Range::Selection | Range::Paper(_));
        if attached && let Some(ids) = &allowed {
            if ids.iter().any(|id| !filter.paper(&panel.catalog.papers[panel.rows[id]])) {
                return Err(support::excluded());
            }
            if pdf && ids.len() > filter.limit() { return Err(support::over_budget(filter.limit())); }
        }
        let attached = if attached { allowed.as_ref().map_or(0, HashSet::len) } else { 0 };
        let named = chat.references.note_ids();
        if named.len() + if pdf { attached } else { 0 } > filter.limit() {
            return Err(support::over_budget(filter.limit()));
        }
        let notes = match range {
            Range::Knowledge => Some((support::note_scope(cx, &panel.catalog, &filter)?, None)),
            Range::Notes(only) => {
                if let Some(id) = only && !panel.catalog.note(id).is_some_and(|note| filter.note(note)) {
                    return Err(support::excluded());
                }
                Some((support::note_scope(cx, &panel.catalog, &filter)?, only))
            }
            _ => None,
        };
        let notes = notes.map(|(scope, only)| {
            (if chat.bound_project(cx).is_none() { scope.public_only() } else { scope }, only)
        });
        let mixed = range == Range::Knowledge;
        let mut pool = Self {
            catalog: panel.catalog.clone(), titles: panel.display_titles.clone(), allowed, project,
            store: cx.store.clone(), workspace: cx.workspace_id, documents: None, notes, named, mixed, filter, attached,
            evidence_index: Some(panel.evidence_index.clone()),
        };
        if pdf && !matches!(range, Range::Notes(_)) {
            pool.documents = Some(cx.papers.iter().filter_map(|entry| {
                let sha = entry.sha?;
                let paper = panel.catalog.papers.get(*panel.rows.get(&entry.id)?)?;
                if !pool.includes(paper) || paper.id != entry.id || paper.meta.sha != Some(sha)
                    || project.is_some_and(|id| !entry.projects.contains(&id)) { return None; }
                Some(Document { id: entry.id, sha, path: entry.pdf.clone().unwrap_or_else(|| cx.store.object_path(sha)) })
            }).collect());
        }
        if let Some(documents) = &pool.documents {
            if pool.attached > 0 && documents.len() != pool.attached {
                return Err(invalid(tr!("A selected paper is missing its PDF. Review the selection.", "所选论文缺少 PDF，请核对选择。")));
            }
            if documents.is_empty() && pool.notes.is_none() { return Err(support::excluded()); }
        }
        Ok(pool)
    }

    fn includes(&self, p: &Paper) -> bool {
        self.allowed.as_ref().is_none_or(|ids| ids.contains(&p.id))
            && self.project.is_none_or(|id| p.projects.contains(&id))
            && self.filter.paper(p)
    }

    fn snapshot(&self, paper: &Paper) -> Snapshot {
        Snapshot::of(paper, self.titles.get(&paper.id))
    }

    pub(super) fn find(mut self, query: &str, cancel: &CancellationToken) -> Result<Pick> {
        if cancel.is_cancelled() { return Err(DeskError::Cancelled); }
        if query.trim().is_empty() || query.len() > 16 * 1024 || query.contains('\0') {
            return Err(invalid(tr!("Enter a shorter, nonempty search question.", "请填写非空、长度合适的检索问题。")));
        }
        let limit = self.filter.limit();
        if let Some((notes, only)) = self.notes.take() {
            let attached = if self.documents.is_some() { self.attached } else { 0 };
            let note_hits = if self.named.is_empty() {
                notes.find(query, only, cancel)?
            } else {
                notes.named(query, &self.named, limit - attached, cancel)?
            };
            let named = self.named.len();
            let mut records = if self.mixed && self.documents.is_none() && self.attached > 0 {
                self.catalog.papers.iter().filter(|p| self.includes(p)).map(|p| self.snapshot(p)).collect::<Vec<_>>()
            } else { Vec::new() };
            let pdf = if self.mixed && self.documents.as_ref().is_some_and(|docs| !docs.is_empty()) {
                match self.find(query, cancel) {
                    Ok(pick) => Some(pick),
                    Err(DeskError::Missing(_)) if attached == 0 && !note_hits.is_empty() => None,
                    Err(error) => return Err(error),
                }
            } else { None };
            let (mut papers, mut pdf_hits) = pdf.map_or_else(Default::default, |pick| (pick.papers, pick.evidence));
            pdf_hits.truncate(limit - named);
            let evidence = support::combine(pdf_hits, note_hits, limit, attached)?;
            if evidence.is_empty() {
                return Err(DeskError::Missing(tr!("Matching notes or passages. Try a source keyword or adjust the filters.", "匹配的笔记或原文。请更换关键词或调整筛选。").into()));
            }
            papers.retain(|p| evidence.iter().any(|e| e.paper == Some(p.id)));
            papers.append(&mut records);
            let coverage = support::receipt(&evidence, limit);
            return Ok(Pick { papers, evidence, coverage });
        }
        if let Some(documents) = self.documents.take() {
            let total = self.catalog.papers.iter().filter(|p| self.includes(p)).count();
            let linked = documents.len();
            if self.attached > 0 {
                let mut evidence = passages::retrieve(documents, query, cancel)?;
                evidence.truncate(limit);
                let papers: Vec<_> = self.catalog.papers.iter().filter(|p| self.includes(p))
                    .map(|p| self.snapshot(p)).collect();
                if papers.iter().any(|p| !evidence.iter().any(|e| e.paper == Some(p.id))) {
                    return Err(support::over_budget(limit));
                }
                let coverage = support::receipt(&evidence, limit);
                return Ok(Pick { papers, evidence, coverage });
            }
            let mut result = passages::indexed(&self.store, self.workspace, documents, query, cancel)?;
            result.passages.truncate(limit);
            let ids: HashSet<_> = result.passages.iter().filter_map(|p| p.paper).collect();
            let papers: Vec<_> = self.catalog.papers.iter().filter(|p| ids.contains(&p.id) && self.includes(p))
                .map(|p| self.snapshot(p)).collect();
            if papers.is_empty() || papers.len() != ids.len() { return Err(stale()); }
            let (indexed, matches, pages, chosen) = (result.indexed, result.candidates, result.pages, papers.len());
            let coverage = trf!(
                "Scope: {total} · PDFs: {linked} · Indexed versions: {indexed} · Matches: {matches} · Pages checked: {pages} · Papers used: {chosen}",
                "范围 {total} 篇，{linked} 篇有 PDF，{indexed} 个版本已有原文页索引，命中 {matches} 个版本。复核 {pages} 页，仅采用其中 {chosen} 篇的摘录。"
            );
            let coverage = format!("{coverage}\n{}", support::receipt(&result.passages, limit));
            return Ok(Pick { papers, evidence: result.passages, coverage });
        }
        // A metadata-only request must never read a PDF. Keep a bounded, stable top-k.
        // The shared evidence index supplies identities and reason cues only;
        // a cold or partial index is supplemented from the catalog itself.
        let ranked = {
            let guard = self.evidence_index.as_ref().and_then(|index| index.read().ok());
            metadata::ranked_metadata(
                &self.catalog.papers,
                &self.titles,
                guard.as_deref(),
                query,
                self.allowed.as_ref(),
                self.project,
                &self.filter,
                limit,
                cancel,
            )?
        };
        if ranked.papers.is_empty() {
            return Err(DeskError::Missing(tr!("Matching records. Try a title or method name, or include PDF text.", "匹配的题录。请尝试题名、方法名，或启用 PDF 原文检索。").into()));
        }
        let chosen = ranked.papers.len();
        let mut coverage = trf!(
            "Metadata only · {matches} matches in {total} papers · {chosen} selected by relevance. No full text.",
            "仅题录 · 范围 {total} 篇，命中 {matches} 篇，按相关性选取 {chosen} 篇，未使用原文。",
            matches = ranked.matches,
            total = ranked.total,
            chosen = chosen
        );
        if ranked.indexed > 0 {
            coverage.push_str(&trf!(
                "\nIndexed metadata ranking supplied {} of {}; reasons are match cues, not evidence.",
                "\n索引题录排序提供 {} / {} 篇；理由仅为匹配线索，不是证据。",
                ranked.indexed,
                chosen
            ));
            for (id, reason) in &ranked.reasons {
                if let Some(index) = ranked.papers.iter().position(|p| p.id == *id) {
                    coverage.push_str(&trf!("\nP{}: {}", "\nP{}：{}", index + 1, reason));
                }
            }
        }
        Ok(Pick { papers: ranked.papers, evidence: vec![], coverage })
    }
}

pub(super) fn versions(cx: &Desk, evidence: &[Passage]) -> Result<Vec<(Revision, PathBuf)>> {
    let mut files = Vec::new();
    for p in evidence {
        if matches!(p.source, Source::Text {..}) && p.paper.is_none() { continue; }
        let Source::Pdf { sha, .. } = p.source else { return Err(stale()); };
        if files.iter().any(|(other, _)| sha == *other) { continue; }
        let paper = cx.papers.iter().find(|doc| Some(doc.id) == p.paper && doc.sha == Some(sha)).ok_or_else(stale)?;
        files.push((sha, paper.pdf.clone().unwrap_or_else(|| cx.store.object_path(sha))));
    }
    Ok(files)
}

/// Keep the guarded handles alive while the accepted request waits for a model slot.
pub(super) fn pin(files: Vec<(Revision, PathBuf)>) -> Result<Vec<std::fs::File>> {
    files.into_iter().map(|(sha, path)| {
        let file = rd_platform::open_local_file(&path)?;
        if Revision::reader(&file)? != sha { return Err(stale()); }
        Ok(file)
    }).collect()
}
