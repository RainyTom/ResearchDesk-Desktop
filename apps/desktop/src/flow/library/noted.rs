//! Markdown evidence is reconstructed from the registered original, never an FTS snippet.
use super::{
    assistant::protocol::{check_text, valid_excerpt},
    passages::{MetadataQuery, Passage},
    project_note_search_scope, search_scope,
};
use crate::desk::Desk;
use rd_core::{
    tr, DeskError, Document, DocumentId, Evidence, EvidenceId, FileRef, LineSpan, ProjectId,
    Result, RootId, Source,
};
use rd_library::{Catalog, Note};
use rd_research::{build_context, project_links, protect_secrets, Material};
use regex::Regex;
use std::{
    cmp::Reverse,
    collections::HashSet,
    fs::File,
    sync::{Arc, LazyLock},
};
use tokio_util::sync::CancellationToken;

const CANDIDATES_PER_TERM: usize = 512;
const MAX_EXCERPTS: usize = 12;
const MAX_BYTES: usize = 1700;

/// Evaluate the full Markdown header, not a truncated preview or the paper's public metadata.
/// Only unassigned reading reports are shared without a project grant.
pub(crate) fn belongs(text: &str, report: bool, project: Option<&str>) -> Result<bool> {
    let links = project_links(text)?;
    Ok(if links.is_empty() {
        report
    } else {
        project.is_some_and(|name| links.iter().any(|link| link == name))
    })
}

/// Only for the current, project-filtered library snapshot. File reads recheck full YAML.
pub(crate) fn visible(note: &Note, has_project: bool) -> bool {
    note.online
        && note.diagnostic.is_none()
        && rd_library::is_note(&note.path)
        && note.report == (note.section() == rd_library::NOTE_DIRS[0])
        && (note.report || has_project)
}

fn denied() -> DeskError {
    DeskError::Denied(tr!(
        "This note is unavailable, private, or requires separate approval for run data. Review the source and project.",
        "笔记不可用、不在当前范围，或包含需单独批准的运行材料。请核对来源和课题。"
    ).into())
}

fn changed() -> DeskError {
    DeskError::Conflict(
        tr!(
            "The note or excerpt has changed. Refresh the library and review the excerpt again.",
            "笔记版本或摘录已变化，请刷新知识库并重新核对。"
        )
        .into(),
    )
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(DeskError::Cancelled)
    } else {
        Ok(())
    }
}

/// Frozen, read-only workspace and project identity; the catalog is shared with the UI.
#[derive(Clone)]
pub(crate) struct Scope {
    catalog: Arc<Catalog>,
    allowed: Option<Arc<HashSet<DocumentId>>>,
    store: rd_store::Store,
    roots: rd_platform::Roots,
    root: RootId,
    project: ProjectId,
    name: Option<String>,
    private: String,
    reports: String,
}

impl Scope {
    /// Capture only the currently mounted vault, without file or database work on the UI thread.
    pub(crate) fn capture(cx: &Desk, catalog: Arc<Catalog>) -> Result<Self> {
        if cx.vault.is_none() {
            return Err(DeskError::Missing(
                tr!(
                    "Open a vault to search Markdown notes.",
                    "请先打开知识库再检索 Markdown 笔记。"
                )
                .into(),
            ));
        }
        Ok(Self {
            catalog,
            allowed: None,
            store: cx.store.clone(),
            roots: cx.roots.clone(),
            root: cx.vault_id,
            project: cx.project_id,
            name: cx.has_project().then(|| cx.project_name.clone()),
            private: project_note_search_scope(&cx.key()),
            reports: search_scope(&format!("{}/library", cx.workspace_id)),
        })
    }

    /// Narrow the captured catalog. An empty selection revokes every note, including reports.
    pub(crate) fn restrict(mut self, allowed: Arc<HashSet<DocumentId>>) -> Self {
        self.allowed = Some(match self.allowed {
            Some(previous) => Arc::new(previous.intersection(&allowed).copied().collect()),
            None => allowed,
        });
        self
    }

    pub(crate) fn public_only(mut self) -> Self {
        self.name = None;
        self
    }

    fn permits(&self, note: &Note) -> bool {
        self.allowed.as_ref().is_none_or(|ids| ids.contains(&note.id))
            && visible(note, self.name.is_some()) && (self.name.is_some() || note.project.is_none())
    }

    fn member(&self, passage: &Passage) -> Option<&Note> {
        let Source::Text { file, sha, .. } = &passage.source else {
            return None;
        };
        if file.root != self.root || !valid_excerpt(passage) {
            return None;
        }
        self.catalog.notes.iter().find(|note| {
            note.revision == *sha && note.path == file.path && self.permits(note)
        })
    }

    /// Check only the current catalog identity. This does not grant permission to disclose bytes.
    pub(crate) fn matches(&self, passage: &Passage) -> bool {
        self.member(passage).is_some()
    }

    fn document(&self, note: &Note) -> Result<Document> {
        let doc = self.roots.read_text(&FileRef {
            root: self.root,
            path: note.path.clone(),
        })?;
        if doc.revision != Some(note.revision) {
            return Err(changed());
        }
        if !belongs(&doc.text, note.report, self.name.as_deref())? {
            return Err(denied());
        }
        // Check before splitting: a credential or a run marker can be far from its summary.
        protect_secrets(&doc.text)?;
        Ok(doc)
    }

    fn provenance(&self, doc: &Document, passage: &Passage) -> Result<()> {
        let hit = Material::hit(
            self.project,
            Evidence {
                id: EvidenceId::new(),
                source: passage.source.clone(),
                excerpt: passage.text.clone(),
                verified: false,
            },
        )
        .in_document(doc)?;
        if build_context(self.project, &[hit], "note")?.needs_run_consent() {
            return Err(denied());
        }
        Ok(())
    }

    /// Blocking. Explicit selection never expands to another note, even when no terms match.
    pub(crate) fn find(
        &self,
        query: &str,
        only: Option<DocumentId>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Passage>> {
        check(cancel)?;
        let query = query.trim();
        if query.is_empty() || query.len() > 16 * 1024 || query.contains('\0') {
            return Err(DeskError::Invalid(
                tr!(
                    "Enter a shorter, nonempty search question.",
                    "请填写非空、长度合适的检索问题。"
                )
                .into(),
            ));
        }
        let query = note_query(query);
        if let Some(id) = only {
            let note = self
                .catalog
                .note(id)
                .filter(|n| self.permits(n))
                .ok_or_else(denied)?;
            return Ok(self
                .excerpts(note, &query, MAX_EXCERPTS, false, cancel)?
                .into_iter()
                .map(|(_, p)| p)
                .collect());
        }

        // Assigned reports live in the project index, unassigned reports in the global one.
        // Scope both queries before their limits; neither index can supply evidence text.
        let mut private = Vec::new();
        let mut reports = Vec::new();
        for note in &self.catalog.notes {
            check(cancel)?;
            if self.permits(note) {
                if self.name.is_some() {
                    private.push(note.id);
                }
                if note.report {
                    reports.push(note.id);
                }
            }
        }
        let terms = &query.terms[..query.terms.len().min(12)];
        let search = |scope: &str, ids: &mut Vec<DocumentId>| -> Result<_> {
            let token = cancel.clone();
            let hits = self.store.note_candidates(
                scope,
                ids,
                terms,
                CANDIDATES_PER_TERM,
                move || token.is_cancelled(),
            )?;
            // A smaller union proves that no individual term filled its page.
            if hits.len() < CANDIDATES_PER_TERM {
                ids.clear();
            }
            Ok(hits)
        };
        let mut ranked = Vec::new();
        while !private.is_empty() || !reports.is_empty() {
            let mut candidates = search(&self.private, &mut private)?;
            candidates.extend(search(&self.reports, &mut reports)?);
            if candidates.is_empty() {
                break;
            }
            for note in self.catalog.notes.iter().filter(|n| candidates.contains(&n.id)) {
                check(cancel)?;
                match self.excerpts(note, &query, 3, false, cancel) {
                    Ok(hits) => ranked.extend(hits),
                    // Skip unavailable or unsafe notes, not the rest of the authorized results.
                    Err(
                        DeskError::Conflict(_)
                        | DeskError::Denied(_)
                        | DeskError::Invalid(_)
                        | DeskError::Io(_)
                        | DeskError::Missing(_),
                    ) => continue,
                    Err(error) => return Err(error),
                }
                ranked.sort_by_key(|(score, _)| Reverse(*score));
                ranked.truncate(MAX_EXCERPTS);
            }
            if ranked.len() == MAX_EXCERPTS {
                break;
            }
            // Page by exclusion, not OFFSET: a title-only hit or changed file is never
            // reopened, even if it also matched another literal or the other scope.
            private.retain(|id| !candidates.contains(id));
            reports.retain(|id| !candidates.contains(id));
        }
        check(cancel)?;
        Ok(ranked.into_iter().map(|(_, p)| p).collect())
    }

    /// Guarantee one passage per explicitly named note before allocating extra slots.
    pub(crate) fn named(
        &self, query: &str, ids: &[DocumentId], limit: usize, cancel: &CancellationToken,
    ) -> Result<Vec<Passage>> {
        if ids.len() > limit { return Err(super::selection::over_budget(limit)); }
        let query = note_query(query);
        let mut leads = Vec::with_capacity(ids.len());
        let mut extra = Vec::new();
        for id in ids {
            check(cancel)?;
            let note = self.catalog.note(*id).filter(|n| self.permits(n)).ok_or_else(denied)?;
            let mut selected = self.excerpts(note, &query, limit - ids.len() + 1, true, cancel)?.into_iter();
            leads.push(selected.next().ok_or_else(super::selection::excluded)?.1);
            extra.extend(selected);
        }
        extra.sort_by_key(|(score, _)| Reverse(*score));
        leads.extend(extra.into_iter().take(limit - ids.len()).map(|(_, passage)| passage));
        Ok(leads)
    }

    fn excerpts(
        &self,
        note: &Note,
        query: &MetadataQuery,
        limit: usize,
        named: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<(i64, Passage)>> {
        let doc = self.document(note)?;
        let mut hits = Vec::new();
        let mut opening = None;
        for (index, line) in doc.text.lines().enumerate().skip(body_start(&doc.text)?) {
            check(cancel)?;
            if line.trim().is_empty() || line.contains("rd:v") {
                continue;
            }
            // A direct reference like “explain this” need not repeat a word in the note.
            if named && opening.is_none() && !line.trim_start().starts_with(['#', '`', '<']) {
                opening = Some((index, line));
            }
            let Some(score) = query.score(line) else { continue; };
            check_text(line)?;
            let text = window(line, query);
            let number = u32::try_from(index + 1).map_err(|_| changed())?;
            hits.push((score, number, text));
            if hits.len() > limit {
                hits.sort_by_key(|(score, ..)| Reverse(*score));
                hits.truncate(limit);
            }
        }
        if hits.is_empty() && let Some((index, line)) = opening {
            check_text(line)?;
            let number = u32::try_from(index + 1).map_err(|_| changed())?;
            hits.push((0, number, window(line, query)));
        }
        hits.sort_by_key(|(score, ..)| Reverse(*score));
        let mut result = Vec::with_capacity(hits.len());
        for (score, number, text) in hits {
            let passage = Passage {
                paper: None,
                source: Source::Text {
                    file: doc.file.clone(),
                    sha: note.revision,
                    lines: LineSpan {
                        start: number,
                        end: number,
                    },
                },
                text: text.to_owned(),
            };
            if result.is_empty() {
                self.provenance(&doc, &passage)?;
            }
            result.push((score, passage));
        }
        Ok(result)
    }

    /// Blocking. Hold a read-only Windows share for each distinct reviewed note through dispatch.
    pub(crate) fn pin(&self, passages: &[Passage]) -> Result<Vec<File>> {
        let mut pinned = Vec::new();
        let mut seen = HashSet::new();
        for passage in passages {
            if matches!(passage.source, Source::Pdf { .. }) {
                continue;
            }
            let note = self.member(passage).ok_or_else(denied)?;
            let Source::Text { file, .. } = &passage.source else {
                return Err(denied());
            };
            if !seen.insert(file) {
                continue;
            }
            let handle = rd_platform::open_local_file(&self.roots.resolve(file)?)?;
            if rd_core::Revision::reader(&handle)? != note.revision {
                return Err(changed());
            }
            let doc = self.document(note)?;
            self.provenance(&doc, passage)?;
            let skip = body_start(&doc.text)?;
            for item in passages {
                let Source::Text {
                    file: other, lines, ..
                } = &item.source
                else {
                    continue;
                };
                if file != other {
                    continue;
                }
                let start = lines.start as usize;
                if start <= skip || lines.end < lines.start {
                    return Err(changed());
                }
                let mut rows = doc.text.lines().skip(start - 1);
                let mut excerpt = item.text.lines();
                for _ in lines.start..=lines.end {
                    let row = rows.next().ok_or_else(changed)?;
                    let reviewed = excerpt.next().ok_or_else(changed)?;
                    check_text(row)?;
                    let clipped = lines.start == lines.end && row.len() > MAX_BYTES;
                    if row != reviewed && !(clipped && row.contains(reviewed)) {
                        return Err(changed());
                    }
                }
                if excerpt.next().is_some() {
                    return Err(changed());
                }
            }
            pinned.push(handle);
        }
        Ok(pinned)
    }
}

// Return the number of entire lines to skip, retaining original one-based source coordinates.
fn body_start(text: &str) -> Result<usize> {
    let mut lines = text.lines();
    if lines.next().is_none_or(|s| s.trim_end() != "---") {
        return Ok(0);
    }
    lines
        .position(|s| matches!(s.trim_end(), "---" | "..."))
        .map(|i| i + 2)
        .ok_or_else(denied)
}

fn note_query(question: &str) -> MetadataQuery {
    // Preserve identifier precedence (e.g. HNSW) while making ordinary Chinese questions
    // searchable even when the topic is absent from the PDF ranker's bilingual glossary.
    static FILLER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"请问|请|根据|结合|这些|这个|这篇|这份|笔记|报告|文献|论文|解释|说说|概括|总结|如何|为什么|什么|怎么|哪些|怎样|可以|能否|关于|里面|提到|描述|[的了是有在中里吗呢和与及]|[^\p{Han}]+"
        ).unwrap()
    });
    let mut query = MetadataQuery::new(question);
    if !question.contains(|c: char| c.is_ascii_alphabetic()) {
        let mut terms = Vec::new();
        for s in FILLER
            .split(question)
            .filter(|s| s.chars().nth(1).is_some())
            .take(8)
        {
            if !terms.iter().any(|t| t == s) {
                terms.push(s.to_owned());
            }
        }
        if !terms.is_empty() {
            for term in query.terms.drain(..) {
                if !terms.contains(&term) {
                    terms.push(term);
                }
            }
            query.terms = terms;
        }
    }
    query
}

// Keep a verbatim UTF-8 slice around the lexical hit. Never reconstruct text from index output.
fn window<'a>(line: &'a str, query: &MetadataQuery) -> &'a str {
    if line.len() <= MAX_BYTES {
        return line;
    }
    let lower = line.to_ascii_lowercase();
    let hit = query
        .terms
        .iter()
        .find_map(|term| lower.find(term.as_str()))
        .unwrap_or(0);
    let start = line.ceil_char_boundary(hit.saturating_sub(MAX_BYTES / 3));
    &line[start..line.floor_char_boundary((start + MAX_BYTES).min(line.len()))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::library::{index::Service, Binding, Command, Event};
    use std::fs;

    #[tokio::test]
    async fn note_search_pages_past_authorized_header_only_matches() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-note-page-").tempdir()?;
        let vault = dir.path().join("知识库");
        let reports = vault.join("论文精读");
        fs::create_dir_all(&reports)?;
        for i in 0..512 {
            fs::write(
                reports.join(format!("{i:04}.md")),
                "---\ntitle: 图索\n---\n这里只命中标题。",
            )?;
        }
        fs::write(reports.join("0512.md"), "---\ntitle: 正文\n---\n图索的有效摘录。")?;
        let store = rd_store::Store::open(&dir.path().join("app-data"))?;
        let mut cx = Desk::new(store, tokio::runtime::Handle::current())?;
        cx.bind_vault(&vault)?;
        let mut inventory = rd_library::scan(&vault)?;
        inventory.notes.sort_by(|a, b| a.path.as_path().cmp(b.path.as_path()));
        let mut batch = rd_store::Batch::default();
        let scope = search_scope(&format!("{}/library", cx.workspace_id));
        for (i, note) in inventory.notes.iter_mut().enumerate() {
            note.id = format!("00000000-0000-0000-0000-{i:012}").parse()?;
            batch.index(
                &scope,
                format!("note:{}", note.id),
                inventory.text.remove(&note.path).unwrap(),
            );
        }
        cx.store.put_batch(batch)?;
        let catalog = Catalog { notes: inventory.notes, ..Catalog::default() };
        let ids = catalog.notes.iter().map(|n| n.id).collect::<HashSet<_>>();
        assert_eq!(ids.len(), 513);
        let selected = Scope::capture(&cx, Arc::new(catalog))?.restrict(Arc::new(ids));
        let hits = selected.find("图索", None, &CancellationToken::new())?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "图索的有效摘录。");
        assert_eq!(selected.pin(&hits)?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn restricted_notes_cannot_expand_or_pin_revoked_sources() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-note-filter-").tempdir()?;
        let vault = dir.path().join("知识库");
        fs::create_dir_all(vault.join("研究概念"))?;
        fs::create_dir_all(vault.join("论文精读"))?;
        let local = vault.join("研究概念/局部.md");
        fs::write(&local, "---\nproject: Graph\n---\nHNSW 课题正文")?;
        fs::write(
            vault.join("论文精读/共享.md"),
            "---\ntitle: 共享\n---\nHNSW 共享正文",
        )?;
        let store = rd_store::Store::open(&dir.path().join("app-data"))?;
        let mut cx = Desk::new(store, tokio::runtime::Handle::current())?;
        cx.bind_vault(&vault)?;
        let project = cx.add_project("Graph".into());
        cx.change_project(project);
        let mut service = Service::new(Binding::new(&cx), || {});
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
            panic!("missing project snapshot");
        };
        let catalog = snapshot.catalog;
        let private = catalog.notes.iter().find(|n| !n.report).unwrap().id;
        let shared = catalog.notes.iter().find(|n| n.report).unwrap().id;
        let scope = Scope::capture(&cx, catalog)?;
        let cancel = CancellationToken::new();
        let selected = scope.clone().restrict(Arc::new(HashSet::from([private])));
        let notes = selected.find("HNSW", None, &cancel)?;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "HNSW 课题正文");
        assert!(selected.matches(&notes[0]));
        assert_eq!(selected.pin(&notes)?.len(), 1);

        let reports = scope.clone().restrict(Arc::new(HashSet::from([shared])));
        let hits = reports.find("HNSW", None, &cancel)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "HNSW 共享正文");
        assert!(!selected.matches(&hits[0]));
        assert!(selected.pin(&hits).is_err());
        assert!(selected.find("HNSW", Some(shared), &cancel).is_err());
        let empty = scope.restrict(Arc::new(HashSet::new()));
        let disjoint = reports.restrict(Arc::new(HashSet::from([private])));
        for revoked in [empty, disjoint] {
            assert!(revoked.find("HNSW", None, &cancel)?.is_empty());
            assert!(revoked.find("HNSW", Some(private), &cancel).is_err());
            assert!(!revoked.matches(&notes[0]));
            assert!(revoked.pin(&notes).is_err());
        }

        fs::write(&local, "---\nproject: Other\n---\nHNSW 新正文")?;
        assert!(selected.find("HNSW", None, &cancel)?.is_empty());
        assert!(selected.find("HNSW", Some(private), &cancel).is_err());
        assert!(selected.pin(&notes).is_err());
        Ok(())
    }
}
