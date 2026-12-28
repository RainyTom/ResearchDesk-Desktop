mod evidence;
#[cfg(test)]
#[path = "index/tests.rs"]
mod filtered_passage_scale_tests;
#[cfg(test)]
mod holdout;
mod titles;

use super::{
    Binding, Command, Draft, Edit, Event, GroupKind, LibraryGroups, Opened, Organize, Progress,
    Results, Snapshot, project_note_search_scope,
};
use crate::desk::PaperInfo;
use rd_core::{
    DeskError, Document, DocumentId, Evidence, EvidenceId, FileRef, LineSpan, PaperId, RelPath,
    Result, Revision, Source, tr, trf,
};
use rd_library::{
    Catalog, CitationStyle, EvidenceIndex, Field, IndexStats, LibraryQuery, Note, Paper, PdfInfo,
    RetrievalMode, Version, format_reference, inspect_pdf, is_note, page_key, scan_registered,
    set_field, watch,
};
use rd_store::Table;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

pub(super) struct Service {
    db: Binding,
    book: Arc<Catalog>,
    relations: super::relations::Cache,
    groups: Arc<LibraryGroups>,
    display_titles: Arc<HashMap<PaperId, String>>,
    failed_titles: HashSet<Revision>,
    _watcher: Option<notify::RecommendedWatcher>,
    watch_error: Option<String>,
    issues: Vec<String>,
    initialized: bool,
    requested: HashSet<Revision>,
    files: HashMap<Revision, PathBuf>,
    checked: HashMap<RelPath, (SystemTime, u64, PdfInfo)>,
    progress: HashMap<Revision, Progress>,
    renamed: Vec<(FileRef, FileRef, Revision)>,
    redirects: HashMap<FileRef, DocumentId>,
    discovered_projects: Vec<String>,
    has_unassigned: bool,
    evidence_index: Arc<RwLock<EvidenceIndex>>,
    evidence_stats: RwLock<IndexStats>,
    evidence_dirty: AtomicBool,
    paper_rows: RwLock<HashMap<PaperId, usize>>,
    note_rows: RwLock<HashMap<DocumentId, usize>>,
}

fn draft_key(id: DocumentId) -> String {
    format!("library:{id}")
}
fn stale() -> DeskError {
    DeskError::Conflict(
        tr!(
            "The file or paper record changed. Review the differences before submitting again.",
            "磁盘或文献记录已变化，请重新对照再提交"
        )
        .into(),
    )
}

fn project_required() -> DeskError {
    DeskError::Denied(tr!("Select a project first.", "请先明确选择课题").into())
}

fn note_denied() -> DeskError {
    DeskError::Denied(
        tr!(
            "This note is outside the current project or not yet indexed.",
            "此笔记未归入当前课题，或尚无可用的索引记录"
        )
        .into(),
    )
}

fn group_name(kind: GroupKind, name: String) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 100
        || trimmed.chars().any(char::is_control)
        || (kind == GroupKind::Tag && trimmed.contains([',', '，']))
    {
        return Err(DeskError::Invalid(
            tr!(
                "Use a short name without line breaks or tag separators.",
                "名称不能留空、包含换行或标签分隔符，最多 100 个字。"
            )
            .into(),
        ));
    }
    Ok(if trimmed.len() == name.len() {
        name
    } else {
        trimmed.to_owned()
    })
}

fn check_group_edit(kind: GroupKind, paper: &Paper) -> Result<()> {
    if kind == GroupKind::Tag && !paper.reports.is_empty() {
        return Err(DeskError::Denied(
            tr!(
                "Edit report tags in the source report.",
                "精读报告的标签请在源报告中编辑。"
            )
            .into(),
        ));
    }
    Ok(())
}

fn add_shelf(groups: &mut Arc<LibraryGroups>, kind: GroupKind, name: &str) -> bool {
    let shelf = match kind {
        GroupKind::Category => &groups.categories,
        GroupKind::Tag => &groups.tags,
    };
    if shelf.iter().any(|n| n == name) {
        return false;
    }
    let groups = Arc::make_mut(groups);
    match kind {
        GroupKind::Category => groups.categories.push(name.to_owned()),
        GroupKind::Tag => groups.tags.push(name.to_owned()),
    }
    true
}

impl Service {
    pub(super) fn new(db: Binding, wake: impl Fn() + Send + 'static) -> Self {
        let mut watch_error = None;
        let watcher = db
            .vault
            .as_deref()
            .and_then(|path| match watch(path, wake) {
                Ok(watcher) => Some(watcher),
                Err(e) => {
                    watch_error = Some(e.to_string());
                    None
                }
            });
        Self {
            db,
            book: Arc::default(),
            relations: Default::default(),
            groups: Arc::default(),
            display_titles: Arc::default(),
            failed_titles: HashSet::new(),
            _watcher: watcher,
            watch_error,
            issues: Vec::new(),
            initialized: false,
            requested: HashSet::new(),
            files: HashMap::new(),
            checked: HashMap::new(),
            progress: HashMap::new(),
            renamed: Vec::new(),
            redirects: HashMap::new(),
            discovered_projects: Vec::new(),
            has_unassigned: false,
            evidence_index: Arc::new(RwLock::new(EvidenceIndex::default())),
            evidence_stats: RwLock::new(IndexStats::default()),
            evidence_dirty: AtomicBool::new(true),
            paper_rows: RwLock::new(HashMap::new()),
            note_rows: RwLock::new(HashMap::new()),
        }
    }

    /// Sync the shared metadata index from the frozen catalog. Runs only on this
    /// worker thread; UI readers use `try_read` and never wait for this write.
    fn sync_evidence(&self) {
        let stats = match self.evidence_index.write() {
            Ok(mut guard) => guard.sync(&self.book, &self.display_titles),
            Err(poisoned) => {
                // A panic mid-sync may leave partial postings. Rebuild exact.
                let mut guard = poisoned.into_inner();
                *guard = EvidenceIndex::default();
                guard.sync(&self.book, &self.display_titles)
            }
        };
        *self
            .evidence_stats
            .write()
            .unwrap_or_else(|e| e.into_inner()) = stats;
        // Retained O(1) row maps for this catalog snapshot, rebuilt only on
        // sync (worker thread). Lookups verify the row id and fall back to a
        // linear scan only if a map entry is missing or stale.
        let mut paper_rows = HashMap::with_capacity(self.book.papers.len());
        for (index, paper) in self.book.papers.iter().enumerate() {
            paper_rows.insert(paper.id, index);
        }
        let mut note_rows = HashMap::with_capacity(self.book.notes.len());
        for (index, note) in self.book.notes.iter().enumerate() {
            note_rows.insert(note.id, index);
        }
        *self.paper_rows.write().unwrap_or_else(|e| e.into_inner()) = paper_rows;
        *self.note_rows.write().unwrap_or_else(|e| e.into_inner()) = note_rows;
        self.evidence_dirty.store(false, Ordering::Release);
    }

    fn ensure_evidence(&self) {
        if self.evidence_dirty.load(Ordering::Acquire) {
            self.sync_evidence();
        }
    }

    fn mark_evidence_dirty(&self) {
        self.evidence_dirty.store(true, Ordering::Release);
    }

    fn paper_by_id(&self, id: PaperId) -> Option<&Paper> {
        let row = self
            .paper_rows
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .copied();
        if let Some(paper) = row
            .and_then(|index| self.book.papers.get(index))
            .filter(|paper| paper.id == id)
        {
            return Some(paper);
        }
        self.book.paper(id)
    }

    fn note_by_id(&self, id: DocumentId) -> Option<&Note> {
        let row = self
            .note_rows
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .copied();
        if let Some(note) = row
            .and_then(|index| self.book.notes.get(index))
            .filter(|note| note.id == id)
        {
            return Some(note);
        }
        self.book.note(id)
    }

    fn current_index_stats(&self) -> IndexStats {
        *self
            .evidence_stats
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn document(&self, file: &FileRef) -> Result<Document> {
        if file.root != self.db.root || !is_note(&file.path) {
            return Err(DeskError::Denied(
                tr!(
                    "Only Markdown notes in the current vault can be opened.",
                    "只可打开当前知识库内的 Markdown 笔记"
                )
                .into(),
            ));
        }
        self.db.roots.read_text(file)
    }

    fn scoped_document(&self, note: &Note) -> Result<Document> {
        let doc = self.document(&FileRef {
            root: self.db.root,
            path: note.path.clone(),
        })?;
        // Frontmatter may change before the watcher refreshes the catalog.
        if doc.revision != Some(note.revision)
            && !super::noted::belongs(&doc.text, note.report, self.db.project_name.as_deref())?
        {
            return Err(note_denied());
        }
        Ok(doc)
    }

    fn belongs(&self, text: &str) -> bool {
        self.db.project_name.as_ref().is_some_and(|name| {
            rd_research::project_links(text).is_ok_and(|links| links.contains(name))
        })
    }

    fn valid_new_draft(&self, draft: &Draft) -> bool {
        draft.base.file.root == self.db.root
            && is_note(&draft.base.file.path)
            && !draft
                .base
                .file
                .path
                .as_path()
                .starts_with(rd_library::NOTE_DIRS[0])
            && self.belongs(&draft.text)
    }

    fn checked_pdf(&mut self, path: &RelPath) -> Result<PdfInfo> {
        let physical = self.db.roots.resolve(&FileRef {
            root: self.db.root,
            path: path.clone(),
        })?;
        let meta = physical.metadata()?;
        let modified = meta.modified()?;
        let info = match self.checked.get(path) {
            Some((time, len, info)) if *time == modified && *len == meta.len() => *info,
            _ => {
                let info = inspect_pdf(&physical)?;
                self.checked
                    .insert(path.clone(), (modified, meta.len(), info));
                info
            }
        };
        self.files.insert(info.sha, physical);
        Ok(info)
    }

    fn page_total(&mut self, sha: Revision, count: u32) -> Result<()> {
        if count != 0 {
            self.db.store.put(
                Table::Session,
                &self.db.workspace,
                &format!("page:{sha}:total"),
                &count,
            )?;
        }
        let indexed = self
            .db
            .store
            .get::<Vec<u32>>(
                Table::Session,
                &self.db.search_scope,
                &format!("page:{sha}:indexed"),
            )?
            .unwrap_or_default()
            .len();
        self.progress.insert(
            sha,
            Progress {
                total: count,
                indexed,
            },
        );
        Ok(())
    }

    fn scan(&mut self) -> Result<()> {
        let scope = &self.db.workspace;
        let mut book = Catalog {
            notes: self.db.store.list(Table::Document, scope)?,
            papers: self.db.store.list(Table::Paper, scope)?,
        };
        let mut binaries: HashMap<PaperId, Vec<Version>> = HashMap::new();
        for (id, version) in self
            .db
            .store
            .list::<(PaperId, Version)>(Table::PaperVersion, scope)?
        {
            binaries.entry(id).or_default().push(version);
        }
        for p in &mut book.papers {
            p.versions = binaries.remove(&p.id).unwrap_or_default();
        }
        self.issues.clear();
        self.files.clear();
        self.discovered_projects.clear();
        self.has_unassigned = false;
        if let Some(error) = &self.watch_error {
            self.issues.push(error.clone());
        }
        if let Some(path) = &self.db.vault {
            let mut inv = scan_registered(path, &self.db.roots, self.db.root)?;
            for n in &mut inv.notes {
                if let Some(rel) = &n.paired {
                    match self.checked_pdf(rel) {
                        Ok(info) => {
                            n.metadata.candidate.sha = Some(info.sha);
                            self.page_total(info.sha, info.pages)?;
                        }
                        Err(e) => self.issues.push(trf!(
                            "{rel}: {e}. You can still read the report or relink the PDF.",
                            "{rel}：{e}；可继续查看报告或重新关联原文"
                        )),
                    }
                }
            }
            let prior: HashMap<_, _> = book
                .notes
                .iter()
                .map(|n| (n.id, (n.path.clone(), n.revision)))
                .collect();
            book.reconcile(&mut inv)?;
            if !inv.issues.is_empty() {
                // Scanner diagnostics may identify unrelated private paths.
                self.issues.push(tr!("Some vault paths or records could not be indexed. Check folder permissions and paper identifiers.", "部分知识库路径或记录未能建立索引，请核对目录权限和文献标识。").into());
            }
            let project_scope = self
                .db
                .project_name
                .as_ref()
                .map(|_| project_note_search_scope(&self.db.project));
            let mut discovered = HashSet::new();
            let mut visible = HashSet::new();
            for n in &mut book.notes {
                let body = inv.text.get(&n.path).map(String::as_str);
                let projects = body
                    .map(rd_research::project_links)
                    .transpose()
                    .ok()
                    .flatten();
                let shared = n.report && projects.as_ref().is_some_and(|names| names.is_empty());
                let belongs = shared
                    || projects.as_ref().is_some_and(|names| {
                        self.db
                            .project_name
                            .as_ref()
                            .is_some_and(|name| names.contains(name))
                    });
                if belongs {
                    visible.insert(n.id);
                    if let Some(message) = &n.diagnostic {
                        self.issues
                            .push(trf!("{}: {message}", "{}：{message}", n.path));
                    }
                }
                if n.online
                    && let Some(names) = projects
                {
                    self.has_unassigned |= !n.report && names.is_empty();
                    discovered.extend(names);
                }
                self.db
                    .store
                    .put(Table::Document, &self.db.workspace, &n.id.to_string(), n)?;
                // The scanner reads scalar project, but projects: [...] can also restrict a
                // report. Mark the in-memory view only, after persisting the original row.
                if n.report && belongs && !shared && n.project.is_none() {
                    n.project.clone_from(&self.db.project_name);
                }
                let key = format!("note:{}", n.id);
                let content = match body.filter(|_| n.online && belongs) {
                    Some(body) => format!("{}\n{}\n{body}", n.path, n.title),
                    None => String::new(),
                };
                // Clear legacy global rows when this path is private, unassigned or offline.
                self.db.store.index(
                    &self.db.search_scope,
                    &key,
                    if shared { &content } else { "" },
                )?;
                if let Some(scope) = &project_scope {
                    self.db
                        .store
                        .index(scope, &key, if shared { "" } else { &content })?;
                }
            }
            self.discovered_projects = discovered.into_iter().collect();
            self.discovered_projects.sort_unstable();
            book.notes.retain(|n| visible.contains(&n.id));
            for n in book.notes.iter().filter(|n| n.online) {
                let Some((old, sha)) = prior.get(&n.id) else {
                    continue;
                };
                if old == &n.path
                    || *sha != n.revision
                    || old.to_string().eq_ignore_ascii_case(&n.path.to_string())
                {
                    continue;
                }
                let before = self.db.vault.as_ref().unwrap().join(old.as_path());
                if !matches!(std::fs::symlink_metadata(before), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
                {
                    return Err(DeskError::Conflict(trf!(
                        "Could not confirm that {old} was removed. Notes and drafts were not moved.",
                        "无法确认原路径 {old} 已消失，未迁移笔记与草稿"
                    )));
                }
                let from = FileRef {
                    root: self.db.root,
                    path: old.clone(),
                };
                let to = FileRef {
                    root: self.db.root,
                    path: n.path.clone(),
                };
                self.redirects.insert(from.clone(), n.id);
                self.renamed.push((from, to, *sha));
            }
        } else {
            book.notes.clear();
        }
        for p in &mut book.papers {
            for v in &p.versions {
                let archived = self.db.store.object_path(v.sha);
                if archived.is_file() {
                    self.files.insert(v.sha, archived);
                }
                if !self.progress.contains_key(&v.sha) {
                    let count = self
                        .db
                        .store
                        .get::<u32>(
                            Table::Session,
                            &self.db.workspace,
                            &format!("page:{}:total", v.sha),
                        )?
                        .unwrap_or_default();
                    self.page_total(v.sha, count)?;
                }
            }
            self.persist(p)?;
        }
        self.recover_titles(&book)?;
        self.book = Arc::new(book);
        self.memberships()
    }

    fn memberships(&mut self) -> Result<()> {
        let links = self
            .db
            .store
            .list::<(rd_core::ProjectId, PaperId)>(Table::ProjectPaper, &self.db.workspace)?;
        let book = Arc::make_mut(&mut self.book);
        let named: HashMap<_, _> = book
            .notes
            .iter()
            .filter(|n| n.online)
            .filter_map(|n| {
                self.db
                    .projects
                    .get(n.project.as_ref()?)
                    .copied()
                    .map(|p| (n.id, p))
            })
            .collect();
        let mut explicit = HashMap::<_, Vec<_>>::new();
        for (project, id) in links {
            explicit.entry(id).or_default().push(project);
        }
        for paper in &mut book.papers {
            paper.projects = explicit.remove(&paper.id).unwrap_or_default();
            for project in paper.reports.iter().filter_map(|id| named.get(id)) {
                if !paper.projects.contains(project) {
                    paper.projects.push(*project);
                }
            }
        }
        self.mark_evidence_dirty();
        Ok(())
    }

    fn persist(&self, p: &Paper) -> Result<()> {
        let scope = &self.db.workspace;
        for v in &p.versions {
            self.db.store.put(
                Table::PaperVersion,
                scope,
                &format!("{}:{}", p.id, v.sha),
                &(p.id, v),
            )?;
        }
        self.db
            .store
            .put(Table::Paper, scope, &p.id.to_string(), p)?;
        for (name, value) in p.index_fields() {
            self.db.store.index(
                &self.db.search_scope,
                &format!("paper:{}:{name}", p.id),
                &value,
            )?;
        }
        Ok(())
    }

    fn snapshot(&mut self) -> Result<Event> {
        self.ensure_evidence();
        let mut papers = Vec::with_capacity(self.book.papers.len());
        let mut index = Vec::new();
        let reports: HashMap<_, _> = self
            .book
            .notes
            .iter()
            .filter(|n| n.online)
            .map(|n| (n.id, n))
            .collect();
        let mut issues = self.issues.clone();
        for paper in &self.book.papers {
            let report = paper
                .reports
                .iter()
                .find_map(|id| reports.get(id))
                .map(|note| FileRef {
                    root: self.db.root,
                    path: note.path.clone(),
                });
            let sha = paper.meta.sha;
            let pdf = sha.and_then(|digest| self.files.get(&digest).cloned());
            for version in &paper.versions {
                let sha = version.sha;
                if let Some(path) = self.files.get(&sha)
                    && self
                        .progress
                        .get(&sha)
                        .is_none_or(|p| p.total == 0 || p.indexed < p.total as usize)
                    && self.requested.insert(sha)
                {
                    index.push((sha, path.clone()));
                }
            }
            let bibtex = match format_reference(paper, CitationStyle::BibTex) {
                Ok(text) => text,
                Err(e) => {
                    issues.push(trf!("{}: {e}", "{}：{e}", paper.meta.title));
                    String::new()
                }
            };
            papers.push(PaperInfo {
                id: paper.id,
                title: paper.meta.title.clone(),
                key: paper.key.clone(),
                bibtex,
                report,
                pdf,
                sha,
                projects: paper.projects.clone(),
            });
        }
        let mut new_drafts = Vec::new();
        let preferences = if self.initialized {
            None
        } else {
            self.groups = Arc::new(
                self.db
                    .store
                    .get(Table::Session, &self.db.workspace, "paper-groups")?
                    .unwrap_or_default(),
            );
            let registry = format!("{}/library-new", self.db.project);
            for id in self
                .db
                .store
                .list::<DocumentId>(Table::Session, &registry)?
            {
                if let Some(draft) =
                    self.db
                        .store
                        .get::<Draft>(Table::Draft, &self.db.project, &draft_key(id))?
                    && draft.id == id
                    && draft.base.revision.is_none()
                    && self.valid_new_draft(&draft)
                {
                    new_drafts.push(draft);
                }
            }
            self.initialized = true;
            Some(
                self.db
                    .store
                    .get(Table::Session, &self.db.project, "library-view")?
                    .unwrap_or_default(),
            )
        };
        Ok(Event::Snapshot(Snapshot {
            catalog: self.book.clone(),
            relations: self.relations.for_snapshot(&self.book),
            groups: self.groups.clone(),
            display_titles: self.display_titles.clone(),
            lookup: super::lookup::Lookup::build(&papers, &self.book.papers),
            papers,
            versions: self.files.clone(),
            issues,
            progress: self.progress.clone(),
            index,
            preferences,
            new_drafts,
            renamed: std::mem::take(&mut self.renamed),
            discovered_projects: self.discovered_projects.clone(),
            has_unassigned: self.has_unassigned,
            evidence_index: self.evidence_index.clone(),
            index_stats: self.current_index_stats(),
        }))
    }

    fn results(&self, query: LibraryQuery) -> Result<Event> {
        // Empty text keeps the exhaustive literal path for every mode.
        if query.retrieval != RetrievalMode::Literal && !query.text.trim().is_empty() {
            let out = self.results_hybrid(query.clone())?;
            return Ok(Event::Results(Results {
                query,
                hits: out.hits,
                notes: out.notes,
                stale_notes: out.stale_notes,
                reasons: out.reasons,
                capped: out.capped,
                weak: out.weak,
            }));
        }
        let needle = query.text.trim();
        let mut indexed = self
            .db
            .store
            .search(&self.db.search_scope, needle, usize::MAX)?;
        if matches!(
            query.area,
            rd_library::SearchArea::All | rd_library::SearchArea::Translation
        ) {
            indexed.extend(self.db.store.search(
                &format!("{}/library", self.db.project),
                needle,
                usize::MAX,
            )?);
        }
        let mut stale_notes = false;
        let mut notes = HashMap::new();
        if !needle.is_empty() {
            if self.db.project_name.is_some() {
                indexed.extend(self.db.store.search(
                    &project_note_search_scope(&self.db.project),
                    needle,
                    usize::MAX,
                )?);
            }
            // The paper record can outlive its report or be visible in another project.
            // Only return snippets whose indexed document is still in the active catalog.
            let allowed: HashMap<_, _> = self
                .book
                .notes
                .iter()
                .filter(|n| n.online)
                .map(|n| (n.id, n))
                .collect();
            indexed.retain_mut(|(key, text)| {
                let Some(raw) = key.strip_prefix("note:") else {
                    return true;
                };
                let Some(note) = raw
                    .parse::<DocumentId>()
                    .ok()
                    .and_then(|id| allowed.get(&id))
                else {
                    return false;
                };
                let doc = self.document(&FileRef {
                    root: self.db.root,
                    path: note.path.clone(),
                });
                let current = doc
                    .as_ref()
                    .is_ok_and(|doc| doc.revision == Some(note.revision));
                stale_notes |= !current;
                if current
                    && !note.report
                    && matches!(
                        query.area,
                        rd_library::SearchArea::All | rd_library::SearchArea::Notes
                    )
                    && query.project.is_none_or(|pid| pid == self.db.project_id)
                    && query.constellation.is_none()
                    && doc.as_ref().is_ok_and(|doc| self.belongs(&doc.text))
                {
                    notes.insert(note.id, std::mem::take(text));
                }
                current && note.report
            });
        }
        let hits = self
            .book
            .search_with_titles(&query, &indexed, &self.display_titles)?;
        Ok(Event::Results(Results {
            query,
            hits,
            notes,
            stale_notes,
            reasons: HashMap::new(),
            capped: false,
            weak: false,
        }))
    }

    fn record_page(&self, sha: Revision, page: u32, list: &str) -> Result<usize> {
        let key = format!("page:{sha}:{list}");
        let mut known = self
            .db
            .store
            .get::<Vec<u32>>(Table::Session, &self.db.search_scope, &key)?
            .unwrap_or_default();
        if let Err(index) = known.binary_search(&page) {
            known.insert(index, page);
            self.db
                .store
                .put(Table::Session, &self.db.search_scope, &key, &known)?;
        }
        Ok(known.len())
    }

    fn index_page(
        &mut self,
        sha: Revision,
        page: u32,
        original: String,
        translation: Option<String>,
    ) -> Result<Option<Event>> {
        if !self.files.contains_key(&sha) || page == 0 {
            return Ok(None);
        }
        let progress = self.progress.get(&sha).copied().unwrap_or_default();
        let total = progress.total;
        if total > 0 && page > total {
            return Err(DeskError::Invalid(
                tr!(
                    "The page number is outside this PDF.",
                    "索引页码超出当前原文范围"
                )
                .into(),
            ));
        }
        // A reader projection is private even if it contains a mixture of OCR and native text.
        // It must not replace an original or count as extraction of a scanned page.
        if let Some(text) = translation {
            if text.is_empty() {
                return Ok(None);
            }
            self.db.store.index(
                &format!("{}/library", self.db.project),
                &page_key(sha, page, true),
                &text,
            )?;
            return Ok(Some(Event::Indexed(sha, progress)));
        }
        if !original.trim().is_empty() {
            let key = page_key(sha, page, false);
            self.db
                .store
                .put(Table::Session, &self.db.search_scope, &key, &original)?;
            self.db
                .store
                .index(&self.db.search_scope, &key, &original)?;
            self.record_page(sha, page, "pages")?;
        }
        let indexed = self.record_page(sha, page, "indexed")?;
        let progress = Progress { indexed, total };
        self.progress.insert(sha, progress);
        Ok(Some(Event::Indexed(sha, progress)))
    }

    fn edit(&mut self, edit: Edit) -> Result<Event> {
        let paper = self.book.paper(edit.id).ok_or_else(stale)?;
        if paper.meta != edit.before || paper.status != edit.previous_status {
            return Err(stale());
        }
        if edit.after.title.trim().is_empty() {
            return Err(DeskError::Invalid(
                tr!("Enter a paper title.", "论文题名不能为空").into(),
            ));
        }
        if let Some((file, revision)) = edit.report {
            let note = paper
                .reports
                .iter()
                .filter_map(|id| self.book.note(*id))
                .find(|n| n.report && n.online && n.path == file.path)
                .filter(|_| file.root == self.db.root)
                .ok_or_else(stale)?;
            let doc = self.scoped_document(note)?;
            if doc.revision != Some(revision) {
                return Err(stale());
            }
            let mut text = doc.text.clone();
            for field in Field::ALL {
                if field.get(&edit.before) != field.get(&edit.after) {
                    text = set_field(&text, field.name(), field.get(&edit.after))?;
                }
            }
            if edit.status != edit.previous_status {
                text = set_field(&text, "status", edit.status.yaml())?;
            }
            return Ok(Event::Proposal(doc.change(&text)));
        }
        if !paper.reports.is_empty() {
            return Err(DeskError::Missing(
                tr!(
                    "The report is offline. Restore the file or refresh.",
                    "报告离线，请先恢复原文或刷新"
                )
                .into(),
            ));
        }
        let mut updated = paper.clone();
        updated.meta = edit.after;
        updated.status = edit.status;
        if let Some((before, after)) = edit.tags {
            if updated.tags != before {
                return Err(stale());
            }
            updated.tags = after;
        }
        self.persist(&updated)?;
        let row = Arc::make_mut(&mut self.book)
            .papers
            .iter_mut()
            .find(|p| p.id == edit.id)
            .unwrap();
        *row = updated;
        self.mark_evidence_dirty();
        self.snapshot()
    }

    fn enrich(&mut self, changes: Vec<super::MetadataPatch>) -> Result<Event> {
        // Validate the entire selection, including collisions within this batch, before writing.
        let mut known = self.book.matches();
        let mut seen = HashSet::new();
        let mut updates = Vec::with_capacity(changes.len());
        for change in changes {
            let (index, paper) = self
                .book
                .papers
                .iter()
                .enumerate()
                .find(|(_, p)| p.id == change.id)
                .ok_or_else(stale)?;
            if !seen.insert(paper.id) || paper.meta != change.before {
                return Err(stale());
            }
            let mut updated = paper.clone();
            for field in change.fields {
                let value = field.get(&change.item).trim();
                if value.is_empty() {
                    continue;
                }
                let old = field.get(&paper.meta);
                if !old.is_empty()
                    && (!paper.reports.is_empty() || matches!(field, Field::Doi | Field::Arxiv))
                {
                    return Err(stale());
                }
                *field.edit(&mut updated.meta) = value.to_owned();
            }
            if rd_library::scan_conflict(&updated.meta, &known, Some(change.id)) {
                return Err(DeskError::Conflict(tr!(
                    "A DOI, arXiv ID or PDF conflicts with another record. No metadata was applied.",
                    "DOI、arXiv ID 或原文归属冲突，本批次未更新。"
                ).into()));
            }
            known[index] = updated.identity();
            let reviewed = updated.meta.title != paper.meta.title;
            updates.push((index, updated, reviewed));
        }
        for (index, updated, reviewed) in updates {
            self.persist(&updated)?;
            let id = updated.id;
            Arc::make_mut(&mut self.book).papers[index] = updated;
            self.record_title_choice(id, reviewed)?;
        }
        self.mark_evidence_dirty();
        self.snapshot()
    }

    fn group(
        &mut self,
        kind: GroupKind,
        name: String,
        ids: Vec<PaperId>,
        add: bool,
    ) -> Result<Event> {
        let name = group_name(kind, name)?;
        let selected: HashSet<_> = ids.into_iter().collect();
        let mut targets = Vec::with_capacity(selected.len());
        for (i, paper) in self.book.papers.iter().enumerate() {
            if !selected.contains(&paper.id) {
                continue;
            }
            check_group_edit(kind, paper)?;
            targets.push(i);
        }
        if targets.len() != selected.len() {
            return Err(stale());
        }
        let mut next = self.groups.clone();
        if add && add_shelf(&mut next, kind, &name) {
            self.db.store.put(
                Table::Session,
                &self.db.workspace,
                "paper-groups",
                next.as_ref(),
            )?;
            self.groups = next;
        }
        for index in targets {
            let mut paper = self.book.papers[index].clone();
            let names = match kind {
                GroupKind::Category => &mut paper.folders,
                GroupKind::Tag => &mut paper.tags,
            };
            if names.contains(&name) == add {
                continue;
            }
            if add {
                names.push(name.clone());
            } else {
                names.retain(|n| n != &name);
            }
            self.persist(&paper)?;
            Arc::make_mut(&mut self.book).papers[index] = paper;
        }
        self.mark_evidence_dirty();
        self.snapshot()
    }

    fn apply_groups(&mut self, changes: Vec<super::GroupPatch>) -> Result<Event> {
        let empty = || {
            DeskError::Invalid(
                tr!(
                    "Select at least one new category or tag for each paper.",
                    "请为每篇文献至少选择一个新增分类或标签。"
                )
                .into(),
            )
        };
        if changes.is_empty() {
            return Err(empty());
        }
        let mut selected = HashMap::with_capacity(changes.len());
        for change in changes {
            if selected.insert(change.id, change).is_some() {
                return Err(stale());
            }
        }

        // Stage only selected rows. Keep the current inventory and any published snapshots intact.
        let mut updates = Vec::with_capacity(selected.len());
        let mut groups = self.groups.clone();
        let mut shelf_changed = false;
        for (index, paper) in self.book.papers.iter().enumerate() {
            let Some(change) = selected.remove(&paper.id) else {
                continue;
            };
            if paper.meta != change.before
                || paper.folders != change.previous_categories
                || paper.tags != change.previous_tags
            {
                return Err(stale());
            }
            let mut updated = paper.clone();
            for (kind, additions, names) in [
                (GroupKind::Category, change.categories, &mut updated.folders),
                (GroupKind::Tag, change.tags, &mut updated.tags),
            ] {
                if additions.is_empty() {
                    continue;
                }
                check_group_edit(kind, paper)?;
                for raw in additions {
                    let name = group_name(kind, raw)?;
                    if !names.contains(&name) {
                        shelf_changed |= add_shelf(&mut groups, kind, &name);
                        names.push(name);
                    }
                }
            }
            if updated.folders.len() == paper.folders.len()
                && updated.tags.len() == paper.tags.len()
            {
                return Err(empty());
            }
            updates.push((index, updated));
            if selected.is_empty() {
                break;
            }
        }
        if !selected.is_empty() {
            return Err(stale());
        }

        let mut batch = rd_store::Batch::default();
        if shelf_changed {
            batch.put(
                Table::Session,
                &self.db.workspace,
                "paper-groups",
                groups.as_ref(),
            )?;
        }
        for (index, paper) in &updates {
            batch.put(
                Table::Paper,
                &self.db.workspace,
                &paper.id.to_string(),
                paper,
            )?;
            if paper.tags.len() != self.book.papers[*index].tags.len() {
                for (name, value) in paper.index_fields() {
                    if name == "metadata" {
                        batch.index(
                            &self.db.search_scope,
                            format!("paper:{}:{name}", paper.id),
                            value,
                        );
                    }
                }
            }
        }
        self.db.store.put_batch(batch)?;
        self.groups = groups;
        let book = Arc::make_mut(&mut self.book);
        for (index, paper) in updates {
            book.papers[index] = paper;
        }
        self.mark_evidence_dirty();
        self.snapshot()
    }

    fn organize(&mut self, ids: Vec<PaperId>, action: Organize) -> Result<Event> {
        if matches!(action, Organize::Link) && self.db.project_name.is_none() {
            return Err(project_required());
        }
        for id in ids {
            let mut p = self.book.paper(id).ok_or_else(stale)?.clone();
            match &action {
                Organize::Link => {
                    let project = self.db.project_id;
                    self.db.store.put(
                        Table::ProjectPaper,
                        &self.db.workspace,
                        &format!("{project}:{id}"),
                        &(project, id),
                    )?;
                    if !p.projects.contains(&project) {
                        p.projects.push(project);
                    }
                }
                Organize::Note(note) => p.note.clone_from(note),

                Organize::Version(sha) => {
                    if !p.versions.iter().any(|v| v.sha == *sha) {
                        return Err(stale());
                    }
                    p.meta.sha = Some(*sha);
                }
            }
            self.persist(&p)?;
            *Arc::make_mut(&mut self.book)
                .papers
                .iter_mut()
                .find(|p| p.id == id)
                .unwrap() = p;
        }
        self.mark_evidence_dirty();
        self.snapshot()
    }

    fn thumbnail(&self, sha: Revision) -> Result<egui::ColorImage> {
        let path = self.files.get(&sha).ok_or_else(stale)?;
        let worker = rd_reader::PdfWorker::new()?;
        let doc = worker.open(path, Some(sha), None)?;
        let frame = worker.render_page(doc.sha, 1, 180)?;
        Ok(egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.rgba,
        ))
    }

    fn quote(
        &self,
        doc: &Document,
        sha: Revision,
        range: std::ops::Range<usize>,
    ) -> Result<Evidence> {
        let excerpt = doc
            .text
            .get(range.clone())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                DeskError::Invalid(
                    tr!("Select text in a saved note.", "请在已保存笔记中选择正文").into(),
                )
            })?;
        if doc.revision != Some(sha) {
            return Err(stale());
        }
        let start = doc.text[..range.start].matches('\n').count() as u32 + 1;
        let end = start + excerpt.trim_end_matches('\n').matches('\n').count() as u32;
        Ok(Evidence {
            id: EvidenceId::new(),
            source: Source::Text {
                file: doc.file.clone(),
                sha,
                lines: LineSpan { start, end },
            },
            excerpt: excerpt.to_string(),
            verified: false,
        })
    }

    pub(super) fn apply(&mut self, cmd: Command) -> Result<Option<Event>> {
        let event = match cmd {
            Command::Refresh => {
                self.scan()?;
                self.snapshot()?
            }
            Command::Thumbnail(sha) => Event::Thumbnail(sha, self.thumbnail(sha)),
            Command::Quote {
                file,
                revision,
                range,
                ask,
            } => {
                if self.db.project_name.is_none() {
                    return Err(project_required());
                }
                let note = self
                    .book
                    .notes
                    .iter()
                    .find(|n| n.online && n.path == file.path && file.root == self.db.root)
                    .ok_or_else(note_denied)?;
                let evidence = self.quote(&self.scoped_document(note)?, revision, range)?;
                if ask {
                    Event::Ask(
                        "分析所选笔记中的论点与仍需核实的证据".into(),
                        vec![evidence],
                    )
                } else {
                    Event::Remember(evidence)
                }
            }
            Command::Projects(projects) => {
                self.db.projects.extend(projects);
                self.memberships()?;
                self.snapshot()?
            }
            Command::Search(query) => self.results(query)?,
            Command::Preferences(view) => {
                self.db
                    .store
                    .put(Table::Session, &self.db.project, "library-view", &view)?;
                return Ok(None);
            }
            Command::Open {
                file,
                jump,
                compare,
            } => {
                if file.root != self.db.root || !is_note(&file.path) {
                    return Err(DeskError::Denied(
                        tr!(
                            "This note is outside the current vault.",
                            "笔记不属于当前知识库"
                        )
                        .into(),
                    ));
                }
                let note = self
                    .book
                    .notes
                    .iter()
                    .find(|n| n.path == file.path)
                    .or_else(|| self.redirects.get(&file).and_then(|id| self.book.note(*id)))
                    .ok_or_else(note_denied)?;
                let id = note.id;
                let mut draft: Option<Draft> =
                    self.db
                        .store
                        .get(Table::Draft, &self.db.project, &draft_key(id))?;
                let (doc, offline) = match self.scoped_document(note) {
                    Ok(doc) => (doc, false),
                    Err(_) if !note.online && jump.is_none() && !compare && draft.is_some() => {
                        (draft.as_ref().unwrap().base.clone(), true)
                    }
                    Err(e) => return Err(e),
                };
                if let Some(old) = &mut draft {
                    if old.id != id || old.base.file.root != self.db.root {
                        return Err(stale());
                    }
                    if !offline
                        && old.base.file != doc.file
                        && old.base.revision == Some(note.revision)
                        && doc.revision == old.base.revision
                    {
                        old.base.file = doc.file.clone();
                        self.db
                            .store
                            .put(Table::Draft, &self.db.project, &draft_key(id), &*old)?;
                    }
                }
                if let Some((sha, lines)) = jump {
                    if doc.revision != Some(sha)
                        || lines.start == 0
                        || lines.end < lines.start
                        || lines.end as usize > doc.text.lines().count()
                    {
                        return Err(DeskError::Conflict(
                            tr!("The cited version or line range does not match this file. No jump was made.", "引用版本或行号与当前文件不符，未跳转").into(),
                        ));
                    }
                }
                Event::Opened(Opened {
                    id,
                    requested: file,
                    offline,
                    doc,
                    jump: jump.map(|(_, lines)| lines),
                    draft,
                    compare,
                })
            }
            Command::Draft(draft) => {
                if draft.base.revision.is_none() {
                    if !self.valid_new_draft(&draft) {
                        return Err(note_denied());
                    }
                    self.db.store.put(
                        Table::Session,
                        &format!("{}/library-new", self.db.project),
                        &draft_key(draft.id),
                        &draft.id,
                    )?;
                } else if draft.base.file.root != self.db.root
                    || !self
                        .book
                        .note(draft.id)
                        .is_some_and(|n| n.path == draft.base.file.path)
                {
                    return Err(note_denied());
                }
                self.db
                    .store
                    .put(Table::Draft, &self.db.project, &draft_key(draft.id), &draft)?;
                return Ok(None);
            }
            Command::Discard(id) => {
                self.db
                    .store
                    .remove(Table::Draft, &self.db.project, &draft_key(id))?;
                self.db.store.remove(
                    Table::Session,
                    &format!("{}/library-new", self.db.project),
                    &draft_key(id),
                )?;
                return Ok(None);
            }
            Command::IndexPage {
                sha,
                page,
                original,
                translation,
            } => return self.index_page(sha, page, original, translation),
            Command::Organize(ids, action) => self.organize(ids, action)?,
            Command::Group(kind, name, ids, add) => self.group(kind, name, ids, add)?,
            Command::ApplyGroups(changes) => self.apply_groups(changes)?,
            Command::Enrich(changes) => self.enrich(changes)?,
            Command::Edit(edit) => {
                let id = edit.id;
                let changed = edit.before.title != edit.after.title;
                let mut event = self.edit(edit)?;
                if let Event::Snapshot(snapshot) = &mut event {
                    self.record_title_choice(id, changed)?;
                    snapshot.display_titles.clone_from(&self.display_titles);
                    self.ensure_evidence();
                    snapshot.index_stats = self.current_index_stats();
                }
                event
            }
            Command::Import {
                input,
                choice,
                fields,
            } => {
                if let Some(path) = input.origin.file() {
                    let mut pinned = rd_platform::open_local_file(path)?;
                    let sha = Revision::reader(&mut pinned)?;
                    if Some(sha) != input.item.sha {
                        return Err(stale());
                    }
                    if self.db.store.put_object(path)? != sha {
                        return Err(stale());
                    }
                    self.files.insert(sha, self.db.store.object_path(sha));
                    self.page_total(sha, input.pages)?;
                }
                let Some(id) =
                    Arc::make_mut(&mut self.book).import(&input.item, choice, &fields)?
                else {
                    return Ok(None);
                };
                let slot = self
                    .book
                    .papers
                    .iter()
                    .position(|p| p.id == id)
                    .ok_or_else(stale)?;
                // Downloaded PDFs have temporary names. Store just a user-picked leaf, never its parent.
                if let super::Origin::Pdf(path) = &input.origin
                    && self
                        .db
                        .store
                        .get::<bool>(Table::Session, "desktop", "keep-original-name")
                        .ok()
                        .flatten()
                        .unwrap_or(true)
                    && let Some(name) = path.file_name().and_then(|leaf| leaf.to_str())
                    && let Some(version) = Arc::make_mut(&mut self.book).papers[slot]
                        .versions
                        .iter_mut()
                        .find(|v| Some(v.sha) == input.item.sha)
                    && version.original_name.is_none()
                {
                    version.original_name = Some(name.to_owned());
                }
                self.persist(&self.book.papers[slot])?;
                self.record_title_choice(
                    id,
                    fields.contains(&Field::Title) && !input.item.title.trim().is_empty(),
                )?;
                self.mark_evidence_dirty();
                self.snapshot()?
            }
        };
        Ok(Some(event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Desk;
    use crate::flow::{
        library::{GroupPatch, Input, Origin},
        reader,
        research::{Choices, Project, Sources},
    };
    use rd_core::{Decision, Effect, Rect10000};
    use rd_library::{ImportChoice, SearchArea};
    use std::fs;
    use tokio_util::sync::CancellationToken;

    fn import_pdf(root: &std::path::Path) -> Result<(Desk, Service, Revision)> {
        let path = root.join("索引.pdf");
        fs::write(&path, xtask::fixtures::paper_pdf())?;
        let info = inspect_pdf(&path)?;
        let store = rd_store::Store::open(&root.join("应用数据"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let project = desk.add_project("课题甲".into());
        desk.change_project(project);
        let mut service = Service::new(Binding::new(&desk), || {});
        let mut input = Input::manual();
        input.item.title = "共享论文".into();
        input.item.sha = Some(info.sha);
        input.origin = Origin::Pdf(path);
        input.pages = info.pages;
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Import {
            input,
            choice: ImportChoice::New,
            fields: vec![Field::Title],
        })?
        else {
            panic!("missing imported paper")
        };
        desk.papers = snapshot.papers;
        Ok((desk, service, info.sha))
    }

    #[tokio::test]
    #[ignore = "Requires RD_HNSW_PDF verified public HNSW manuscript for isolated offline QA"]
    async fn offline_real_hnsw_profile() -> anyhow::Result<()> {
        use anyhow::{Context, ensure};
        let src = std::path::PathBuf::from(
            std::env::var_os("RD_HNSW_PDF").context("missing RD_HNSW_PDF")?,
        );
        ensure!(src.is_absolute(), "RD_HNSW_PDF must be absolute");
        let sha: Revision =
            "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8".parse()?;
        ensure!(
            Revision::file(&src)? == sha,
            "public HNSW manuscript SHA mismatch"
        );
        let dir = tempfile::Builder::new()
            .prefix("rd-offline-hnsw-")
            .tempdir()?;
        let store = rd_store::Store::open(&dir.path().join("app-data"))?;
        let desk = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
        let scope = format!("{}/library", desk.workspace_key());
        let mut first = Paper::default();
        first.id = "00000000-0000-0000-0000-000000000001".parse()?;
        first.key = "offline-hnsw-old".into();
        first.meta.title = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs".into();
        first.meta.authors = "Yu A. Malkov and D. A. Yashunin".into();
        first.meta.year = "2020".into();
        first.meta.arxiv = "1603.09320".into();
        first.meta.doi = "10.1109/TPAMI.2018.2889473".into();
        first.folders = vec!["Vector search".into()];
        first.tags = vec!["ANN".into(), "Graph search".into()];
        first.attach(sha.clone(), "1603.09320", None);
        let mut second = Paper::default();
        second.id = "00000000-0000-0000-0000-000000000002".parse()?;
        second.key = "offline-hnsw-related".into();
        second.meta.title = "Billion-scale similarity search with GPUs".into();
        second.meta.arxiv = "1702.08734".into();
        second.meta.year = "2017".into();
        second.folders = first.folders.clone();
        second.tags = vec!["ANN".into()];
        for paper in [&first, &second] {
            for version in &paper.versions {
                store.put(
                    Table::PaperVersion,
                    &scope,
                    &format!("{}:{}", paper.id, version.sha),
                    &(paper.id, version),
                )?;
            }
            store.put(Table::Paper, &scope, &paper.id.to_string(), paper)?;
        }
        let nested = dir.path().join("import-source").join("nested");
        fs::create_dir_all(&nested)?;
        let renamed = nested.join("recovered-renamed-hnsw.pdf");
        fs::copy(&src, &renamed)?;
        ensure!(
            Revision::file(&renamed)? == sha,
            "renamed HNSW copy digest mismatch"
        );
        let fake = nested.join(src.file_name().context("RD_HNSW_PDF has no file name")?);
        fs::write(&fake, b"not the public HNSW manuscript")?;
        ensure!(
            Revision::file(&fake)? != sha,
            "fake same-name file must have different bytes"
        );
        ensure!(
            !dir.path()
                .join("app-data")
                .join("objects")
                .join(sha.to_string())
                .exists(),
            "PDF object must be absent before recovery"
        );
        let mut service = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
            panic!("missing snapshot after offline seed");
        };
        ensure!(
            snapshot.catalog.papers.len() == 2,
            "expected two loaded papers"
        );
        ensure!(
            snapshot
                .catalog
                .papers
                .iter()
                .any(|paper| paper.id == first.id
                    && paper.meta.title == first.meta.title
                    && paper.versions.iter().any(|version| version.sha == sha)),
            "preserved id/title/current version missing after load"
        );
        ensure!(
            snapshot
                .catalog
                .papers
                .iter()
                .all(|paper| paper.folders == first.folders
                    && paper.tags.contains(&"ANN".to_string())),
            "loaded papers must be graph-related via shared folder and tags"
        );
        ensure!(
            snapshot
                .catalog
                .papers
                .iter()
                .find(|paper| paper.id == second.id)
                .is_some_and(|paper| paper.versions.is_empty()),
            "second paper must have no PDF version"
        );
        ensure!(
            snapshot
                .relations
                .neighbors(first.id)
                .iter()
                .any(|n| n.id == second.id)
        );
        if matches!(std::env::var("RD_KEEP_OFFLINE_PROFILE").as_deref(), Ok("1")) {
            let kept = dir.keep();
            println!(
                "kept offline QA profile at {}; launch with --data-dir {}",
                kept.display(),
                kept.join("app-data").display()
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn empty_categories_and_tag_membership_survive_a_library_reopen() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-groups-").tempdir()?;
        let (desk, mut service, sha) = import_pdf(dir.path())?;
        let id = service.book.papers[0].id;
        let group = |kind, name: &str, ids, add| Command::Group(kind, name.to_owned(), ids, add);
        service.apply(group(GroupKind::Category, "ANN", vec![], true))?;
        service.apply(group(GroupKind::Tag, "Graph", vec![id, id], true))?;
        service.apply(group(GroupKind::Category, "ANN", vec![id], true))?;
        service.apply(group(GroupKind::Category, "ANN", vec![id], false))?;
        assert!(
            service
                .apply(group(GroupKind::Tag, "Invalid,Tag", vec![id], true))
                .is_err()
        );
        let mut reopened = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(view)) = reopened.apply(Command::Refresh)? else {
            unreachable!()
        };
        assert_eq!(view.groups.categories, ["ANN"]);
        assert_eq!(view.groups.tags, ["Graph"]);
        let paper = view.catalog.paper(id).unwrap();
        assert_eq!(paper.tags, ["Graph"]);
        assert!(paper.folders.is_empty());
        assert_eq!(paper.meta.sha, Some(sha));
        reopened.apply(group(GroupKind::Tag, "Graph", vec![id], false))?;
        assert!(reopened.book.paper(id).unwrap().tags.is_empty());
        Ok(())
    }

    fn open_group_library(root: &std::path::Path) -> Result<Service> {
        let store = rd_store::Store::open(root)?;
        let desk = Desk::new(store, tokio::runtime::Handle::current())?;
        Ok(Service::new(Binding::new(&desk), || {}))
    }

    fn group_fixture(root: &std::path::Path) -> Result<(Service, [Paper; 3])> {
        let mut service = open_group_library(root)?;
        for title in ["Alpha", "Beta", "Spare"] {
            let paper = Paper {
                meta: rd_library::Candidate {
                    title: title.into(),
                    ..Default::default()
                },
                key: title.into(),
                folders: vec!["Prior".into()],
                tags: vec!["Curated".into()],
                note: "Keep my notes".into(),
                flagged: true,
                ..Default::default()
            };
            service.persist(&paper)?;
        }
        service.apply(Command::Refresh)?;
        let papers = service.book.papers.clone().try_into().unwrap();
        Ok((service, papers))
    }

    fn group_patch(paper: &Paper) -> GroupPatch {
        GroupPatch {
            id: paper.id,
            before: paper.meta.clone(),
            previous_categories: paper.folders.clone(),
            previous_tags: paper.tags.clone(),
            categories: vec!["Index".into()],
            tags: vec!["NeuralGraph".into()],
        }
    }

    #[tokio::test]
    async fn apply_groups_keeps_existing_names_empty_shelves_and_unselected_papers_on_restart()
    -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix("rd-group-apply-")
            .tempdir()?;
        let (mut service, [mut first, mut second, spare]) = group_fixture(dir.path())?;
        service.apply(Command::Group(
            GroupKind::Category,
            "Empty".into(),
            vec![],
            true,
        ))?;
        service.apply(Command::Group(
            GroupKind::Tag,
            "Unused".into(),
            vec![],
            true,
        ))?;
        let mut a = group_patch(&first);
        a.tags.extend([" NeuralGraph ".into(), "Curated".into()]);
        let mut b = group_patch(&second);
        b.tags.clear();
        let Some(Event::Snapshot(applied)) = service.apply(Command::ApplyGroups(vec![a, b]))?
        else {
            panic!("missing updated inventory")
        };
        first.folders.push("Index".into());
        first.tags.push("NeuralGraph".into());
        second.folders.push("Index".into());
        let found = hits(&service, "NeuralGraph", SearchArea::Metadata)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].paper, first.id);
        drop(service);

        let mut reopened = open_group_library(dir.path())?;
        let Some(Event::Snapshot(refreshed)) = reopened.apply(Command::Refresh)? else {
            panic!("missing restored inventory")
        };
        for snapshot in [&applied, &refreshed] {
            assert_eq!(snapshot.groups.categories, ["Empty", "Index"]);
            assert_eq!(snapshot.groups.tags, ["Unused", "NeuralGraph"]);
            for expected in [&first, &second, &spare] {
                assert_eq!(snapshot.catalog.paper(expected.id), Some(expected));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn apply_groups_rejects_the_whole_batch_for_stale_invalid_or_duplicate_rows() -> Result<()>
    {
        let dir = tempfile::Builder::new()
            .prefix("rd-group-reject-")
            .tempdir()?;
        let (mut service, papers) = group_fixture(dir.path())?;
        let [first, second, _] = &papers;
        for rejected in [
            group_patch(first),
            GroupPatch {
                id: PaperId::new(),
                ..group_patch(second)
            },
            GroupPatch {
                before: Default::default(),
                ..group_patch(second)
            },
            GroupPatch {
                previous_categories: vec![],
                ..group_patch(second)
            },
            GroupPatch {
                previous_tags: vec![],
                ..group_patch(second)
            },
            GroupPatch {
                categories: vec![" ".into()],
                ..group_patch(second)
            },
            GroupPatch {
                categories: vec!["长".repeat(101)],
                ..group_patch(second)
            },
            GroupPatch {
                tags: vec!["bad，tag".into()],
                ..group_patch(second)
            },
            GroupPatch {
                tags: vec!["bad\ntag".into()],
                ..group_patch(second)
            },
            GroupPatch {
                categories: vec![],
                tags: vec![],
                ..group_patch(second)
            },
        ] {
            assert!(
                service
                    .apply(Command::ApplyGroups(vec![group_patch(first), rejected]))
                    .is_err()
            );
            assert_eq!(service.book.papers, papers);
            assert!(service.groups.tags.is_empty() && service.groups.categories.is_empty());
        }
        assert!(hits(&service, "NeuralGraph", SearchArea::Metadata)?.is_empty());
        drop(service);
        let mut reopened = open_group_library(dir.path())?;
        let Some(Event::Snapshot(view)) = reopened.apply(Command::Refresh)? else {
            panic!("missing restored inventory")
        };
        assert_eq!(view.catalog.papers, papers);
        assert!(view.groups.tags.is_empty() && view.groups.categories.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn apply_groups_protects_report_tags_and_keeps_categories_through_rescans() -> Result<()>
    {
        let dir = tempfile::Builder::new()
            .prefix("rd-group-report-")
            .tempdir()?;
        let vault = dir.path().join("知识库");
        fs::create_dir_all(vault.join("论文精读"))?;
        let path = vault.join("论文精读/报告.md");
        let source = "---\ntitle: Alpha\ndomain_tags: Curated\n---\nOriginal";
        fs::write(&path, source)?;
        let store = rd_store::Store::open(&dir.path().join("data"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        desk.bind_vault(&vault)?;
        let mut service = Service::new(Binding::new(&desk), || {});
        service.apply(Command::Refresh)?;
        let paper = service.book.papers[0].clone();
        assert!(matches!(
            service.apply(Command::ApplyGroups(vec![group_patch(&paper)])),
            Err(DeskError::Denied(_))
        ));
        let category = GroupPatch {
            tags: vec![],
            ..group_patch(&paper)
        };
        service.apply(Command::ApplyGroups(vec![category]))?;
        assert_eq!(fs::read_to_string(&path)?, source);
        fs::write(path, source.replace("Curated", "Updated"))?;
        let Some(Event::Snapshot(view)) = service.apply(Command::Refresh)? else {
            panic!("missing refreshed report")
        };
        let updated = view.catalog.paper(paper.id).unwrap();
        assert_eq!(updated.tags, ["Updated"]);
        assert_eq!(updated.folders, ["Index"]);
        Ok(())
    }

    #[tokio::test]
    async fn enrichment_rejects_changed_records_and_keeps_the_pinned_pdf_and_key() -> Result<()> {
        let root = tempfile::Builder::new().prefix("rd-enrich-").tempdir()?;
        let (_desk, mut service, sha) = import_pdf(root.path())?;
        let before = service.book.papers[0].clone();
        let patch = || super::super::MetadataPatch {
            id: before.id,
            before: before.meta.clone(),
            item: rd_library::Candidate {
                title: "not selected".into(),
                authors: "A. Author".into(),
                year: "2018".into(),
                key: "other-key".into(),
                sha: Some(Revision::of(b"wrong PDF")),
                ..Default::default()
            },
            fields: vec![Field::Authors, Field::Year],
        };
        let Event::Snapshot(snapshot) = service.enrich(vec![patch()])? else {
            unreachable!()
        };
        let after = snapshot.catalog.paper(before.id).unwrap();
        assert_eq!(after.meta.authors, "A. Author");
        assert_eq!(after.meta.title, before.meta.title);
        assert_eq!(after.meta.sha, Some(sha));
        assert_eq!(after.key, before.key);
        assert_eq!(after.versions, before.versions);
        assert!(service.enrich(vec![patch()]).is_err());
        Ok(())
    }
    fn hits(service: &Service, text: &str, area: SearchArea) -> Result<Vec<rd_library::Hit>> {
        let Event::Results(results) = service.results(LibraryQuery {
            text: text.into(),
            area,
            ..Default::default()
        })?
        else {
            panic!("missing search results")
        };
        Ok(results.hits)
    }

    fn hybrid(service: &Service, query: LibraryQuery) -> Result<Results> {
        let Event::Results(results) = service.results(query)? else {
            panic!("missing search results")
        };
        Ok(results)
    }

    fn hybrid_query(text: &str, area: SearchArea, retrieval: RetrievalMode) -> LibraryQuery {
        LibraryQuery {
            text: text.into(),
            area,
            retrieval,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn hybrid_reuses_index_preserves_empty_literal_and_finds_terms() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-reuse-")
            .tempdir()?;
        let (_desk, mut service, sha) = import_pdf(root.path())?;
        service.index_page(sha, 1, "vectors graphs and recall together".into(), None)?;
        let Some(Event::Snapshot(first)) = service.apply(Command::Refresh)? else {
            panic!("missing snapshot")
        };
        let Some(Event::Snapshot(second)) = service.apply(Command::Refresh)? else {
            panic!("missing snapshot")
        };
        assert!(Arc::ptr_eq(&first.evidence_index, &second.evidence_index));
        assert!(Arc::ptr_eq(&first.evidence_index, &service.evidence_index));
        assert_eq!(second.index_stats.changed, 0);
        assert_eq!(second.index_stats.removed, 0);

        let literal = hybrid(&service, LibraryQuery::default())?;
        let empty = hybrid(
            &service,
            hybrid_query("", SearchArea::All, RetrievalMode::Hybrid),
        )?;
        assert_eq!(empty.hits.len(), literal.hits.len());
        assert!(empty.reasons.is_empty() && !empty.capped);

        let literal_terms = hybrid(
            &service,
            hybrid_query(
                "recall graphs vectors",
                SearchArea::Original,
                RetrievalMode::Literal,
            ),
        )?;
        assert!(literal_terms.hits.is_empty());
        let found = hybrid(
            &service,
            hybrid_query(
                "recall graphs vectors",
                SearchArea::Original,
                RetrievalMode::Reranked,
            ),
        )?;
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].page, Some((sha, 1)));
        assert!(!found.capped);
        assert!(
            found
                .reasons
                .get(&found.hits[0].paper)
                .is_some_and(|reason| !reason.trim().is_empty())
        );
        Ok(())
    }

    #[tokio::test]
    async fn hybrid_caps_after_facets_and_never_falls_back_when_scope_is_empty() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-cap-")
            .tempdir()?;
        let store = rd_store::Store::open(&root.path().join("data"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let project = desk.add_project("课题".into());
        desk.change_project(project);
        let mut service = Service::new(Binding::new(&desk), || {});
        for i in 0..205 {
            let mut paper = Paper::default();
            paper.id = PaperId::new();
            paper.meta.title = format!("Common vector retrieval {i}");
            paper.meta.key = format!("paper{i}");
            paper.key.clone_from(&paper.meta.key);
            paper.tags = vec!["common".into()];
            service.persist(&paper)?;
        }
        service.apply(Command::Refresh)?;
        let all = hybrid(
            &service,
            hybrid_query("common vector", SearchArea::Metadata, RetrievalMode::Hybrid),
        )?;
        assert_eq!(all.hits.len(), 200);
        assert!(all.capped);
        assert_eq!(all.reasons.len(), 200);
        assert!(all.reasons.values().all(|reason| !reason.trim().is_empty()));

        let with_pdf = hybrid(
            &service,
            LibraryQuery {
                text: "common vector".into(),
                area: SearchArea::Metadata,
                retrieval: RetrievalMode::Hybrid,
                has_pdf: true,
                ..Default::default()
            },
        )?;
        assert!(with_pdf.hits.is_empty() && !with_pdf.capped && with_pdf.reasons.is_empty());

        let missing_tag = hybrid(
            &service,
            LibraryQuery {
                tag: "absent".into(),
                ..hybrid_query(
                    "common vector",
                    SearchArea::Metadata,
                    RetrievalMode::Reranked,
                )
            },
        )?;
        assert!(missing_tag.hits.is_empty() && !missing_tag.capped);
        Ok(())
    }

    #[tokio::test]
    async fn hybrid_respects_project_translation_scope() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-scope-")
            .tempdir()?;
        let (mut desk, mut service, sha) = import_pdf(root.path())?;
        service.index_page(sha, 1, "公开原文 vectors".into(), None)?;
        service.index_page(sha, 1, String::new(), Some("私密译文共同词".into()))?;
        let own = hybrid(
            &service,
            hybrid_query("私密译文", SearchArea::Translation, RetrievalMode::Reranked),
        )?;
        assert_eq!(own.hits.len(), 1);
        assert_eq!(own.hits[0].page, Some((sha, 1)));

        let project_b = desk.add_project("课题乙".into());
        desk.change_project(project_b);
        let mut other = Service::new(Binding::new(&desk), || {});
        other.apply(Command::Refresh)?;
        let denied = hybrid(
            &other,
            hybrid_query("私密译文", SearchArea::Translation, RetrievalMode::Reranked),
        )?;
        assert!(denied.hits.is_empty() && denied.reasons.is_empty());
        let original = hybrid(
            &other,
            hybrid_query("vectors", SearchArea::Original, RetrievalMode::Hybrid),
        )?;
        assert_eq!(original.hits.len(), 1);
        assert_eq!(original.hits[0].page, Some((sha, 1)));
        Ok(())
    }

    #[tokio::test]
    async fn hybrid_rechecks_note_revision_before_using_scoped_snippet() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-note-")
            .tempdir()?;
        let vault = root.path().join("知识库");
        fs::create_dir_all(vault.join("研究想法"))?;
        let path = vault.join("研究想法/甲.md");
        fs::write(&path, "---\nproject: 甲\n---\n离线笔记检索词")?;
        let store = rd_store::Store::open(&root.path().join("应用数据"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        desk.bind_vault(&vault)?;
        let project = desk.add_project("甲".into());
        desk.change_project(project);
        let mut service = Service::new(Binding::new(&desk), || {});
        service.apply(Command::Refresh)?;

        let found = hybrid(
            &service,
            hybrid_query("离线笔记", SearchArea::All, RetrievalMode::Hybrid),
        )?;
        assert_eq!(found.notes.len(), 1);
        assert!(found.notes.values().any(|text| text.contains("离线笔记")));

        fs::write(&path, "---\nproject: 甲\n---\n完全不同正文")?;
        let stale = hybrid(
            &service,
            hybrid_query("离线笔记", SearchArea::All, RetrievalMode::Hybrid),
        )?;
        assert!(stale.notes.is_empty());
        assert!(stale.stale_notes);

        service.apply(Command::Refresh)?;
        let gone = hybrid(
            &service,
            hybrid_query("离线笔记", SearchArea::All, RetrievalMode::Hybrid),
        )?;
        assert!(gone.notes.is_empty() && !gone.stale_notes);
        Ok(())
    }

    #[tokio::test]
    async fn hybrid_metadata_update_replaces_terms_and_unindexed_pages_stay_absent() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-update-")
            .tempdir()?;
        let (_desk, mut service, sha) = import_pdf(root.path())?;
        service.index_page(sha, 1, "第一页 alpha 共同词".into(), None)?;
        let paper = service.book.papers[0].clone();
        let mut after = paper.meta.clone();
        after.title = "图索引加速系统".into();
        service.apply(Command::Edit(Edit {
            id: paper.id,
            before: paper.meta.clone(),
            after,
            status: paper.status,
            previous_status: paper.status,
            tags: None,
            report: None,
        }))?;

        let updated = hybrid(
            &service,
            hybrid_query("图索引加速", SearchArea::Metadata, RetrievalMode::Hybrid),
        )?;
        assert_eq!(updated.hits.len(), 1);
        assert_eq!(updated.hits[0].paper, paper.id);

        let stale_title = hybrid(
            &service,
            hybrid_query("共享论文", SearchArea::Metadata, RetrievalMode::Hybrid),
        )?;
        assert!(stale_title.hits.is_empty());

        let indexed_page = hybrid(
            &service,
            hybrid_query("alpha", SearchArea::Original, RetrievalMode::Hybrid),
        )?;
        assert_eq!(indexed_page.hits.len(), 1);
        assert_eq!(indexed_page.hits[0].page, Some((sha, 1)));

        let unindexed = hybrid(
            &service,
            hybrid_query(
                "zz未索引页面词",
                SearchArea::Original,
                RetrievalMode::Hybrid,
            ),
        )?;
        assert!(unindexed.hits.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn hybrid_stale_and_out_of_scope_matches_do_not_starve_scoped_title_hit() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-starve-")
            .tempdir()?;
        let store = rd_store::Store::open(&root.path().join("data"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let project = desk.add_project("课题".into());
        desk.change_project(project);
        let mut service = Service::new(Binding::new(&desk), || {});

        let current = Revision::of(b"current pdf");
        let stale = Revision::of(b"stale pdf");
        let mut target = Paper::default();
        target.id = PaperId::new();
        target.meta.title = "Scoped needle phrase title".into();
        target.meta.key = "scoped1".into();
        target.meta.sha = Some(current);
        target.key.clone_from(&target.meta.key);
        target.tags = vec!["target".into()];
        target.versions = vec![
            Version {
                sha: current,
                arxiv: String::new(),
                legacy: None,
                original_name: None,
            },
            Version {
                sha: stale,
                arxiv: String::new(),
                legacy: None,
                original_name: None,
            },
        ];
        service.persist(&target)?;
        for i in 0..8 {
            let mut decoy = Paper::default();
            decoy.id = PaperId::new();
            decoy.meta.title = format!("needle phrase needle phrase decoy {i}");
            decoy.meta.key = format!("decoy{i}");
            decoy.key.clone_from(&decoy.meta.key);
            decoy.tags = vec!["decoy".into()];
            service.persist(&decoy)?;
        }

        let scope = service.db.search_scope.clone();
        let stale_body = format!("{} staleonlyterm", "needle phrase ".repeat(20));
        for page in 1..=1100u32 {
            desk.store
                .index(&scope, &page_key(stale, page, false), &stale_body)?;
        }
        desk.store.index(
            &scope,
            &page_key(current, 1, false),
            "current page needle phrase",
        )?;
        service.apply(Command::Refresh)?;

        let query = |area: SearchArea, text: &str| LibraryQuery {
            text: text.into(),
            area,
            retrieval: RetrievalMode::Hybrid,
            tag: "target".into(),
            ..Default::default()
        };
        let metadata = hybrid(&service, query(SearchArea::Metadata, "needle phrase"))?;
        assert_eq!(metadata.hits.len(), 1);
        assert_eq!(metadata.hits[0].paper, target.id);
        assert_eq!(metadata.hits[0].field, rd_library::HitField::Title);
        assert!(!metadata.capped);

        let all = hybrid(&service, query(SearchArea::All, "needle phrase"))?;
        assert_eq!(all.hits.len(), 1);
        assert_eq!(all.hits[0].paper, target.id);
        assert_eq!(all.hits[0].field, rd_library::HitField::Title);
        assert_eq!(all.hits[0].page, None);
        assert!(!all.capped);

        let stale_only = hybrid(&service, query(SearchArea::All, "staleonlyterm"))?;
        assert!(stale_only.hits.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn hybrid_page_expansion_only_is_weak_en_and_strong_zh() -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-hybrid-weak-")
            .tempdir()?;
        let store = rd_store::Store::open(&root.path().join("data"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let project = desk.add_project("课题".into());
        desk.change_project(project);
        let mut service = Service::new(Binding::new(&desk), || {});

        let paper_with = |title: &str, key: &str, tag: &str, sha: Revision| {
            let mut paper = Paper::default();
            paper.id = PaperId::new();
            paper.meta.title = title.into();
            paper.meta.key = key.into();
            paper.key.clone_from(&paper.meta.key);
            paper.meta.sha = Some(sha);
            paper.tags = vec![tag.into()];
            paper.versions = vec![Version {
                sha,
                arxiv: String::new(),
                legacy: None,
                original_name: None,
            }];
            paper
        };
        let en_sha = Revision::of(b"en weak pdf");
        let zh_sha = Revision::of(b"zh strong pdf");
        let en = paper_with("Garden handbook", "enweak1", "enweak", en_sha);
        let zh = paper_with("存储技术手册", "zhstrong1", "zhstrong", zh_sha);
        service.persist(&en)?;
        service.persist(&zh)?;

        let scope = service.db.search_scope.clone();
        let en_body = format!("{} zeta {}", "filler ".repeat(30), "tail ".repeat(30));
        desk.store
            .index(&scope, &page_key(en_sha, 1, false), &en_body)?;
        desk.store
            .index(&scope, &page_key(zh_sha, 1, false), "延迟影响向量检索性能")?;
        service.apply(Command::Refresh)?;

        let weak_en = hybrid(
            &service,
            LibraryQuery {
                text: "zeta quokka vesper".into(),
                area: SearchArea::Original,
                retrieval: RetrievalMode::Reranked,
                tag: "enweak".into(),
                ..Default::default()
            },
        )?;
        assert_eq!(weak_en.hits.len(), 1);
        assert_eq!(weak_en.hits[0].page, Some((en_sha, 1)));
        assert!(weak_en.weak);

        let strong_zh = hybrid(
            &service,
            LibraryQuery {
                text: "向量 检索 延迟".into(),
                area: SearchArea::Original,
                retrieval: RetrievalMode::Reranked,
                tag: "zhstrong".into(),
                ..Default::default()
            },
        )?;
        assert_eq!(strong_zh.hits.len(), 1);
        assert_eq!(strong_zh.hits[0].page, Some((zh_sha, 1)));
        assert!(!strong_zh.weak);
        Ok(())
    }

    fn materials(desk: &Desk, term: &str) -> Result<rd_research::Context> {
        Sources::from_desk(desk).collect(
            &Project {
                local: true,
                ..Default::default()
            },
            &Choices {
                goal: rd_research::Goal::Notes,
                query: "核对论文".into(),
                pages: term.is_empty(),
                term: term.into(),
                ..Default::default()
            },
            &desk.papers,
            &CancellationToken::new(),
        )
    }

    fn legacy_pdf(desk: &Desk, path: &std::path::Path, alias: &str) -> Result<Paper> {
        let mut paper = Paper {
            key: "original_key".into(),
            ..Default::default()
        };
        paper.meta.title = alias.into();
        paper.attach(desk.store.put_object(path)?, "", None);
        // Pre-title imports kept the file stem but not the original path.
        Service::new(Binding::new(desk), || {}).persist(&paper)?;
        Ok(paper)
    }

    #[tokio::test]
    async fn pdf_title_legacy_display_does_not_rewrite_metadata_search_or_edits() -> Result<()> {
        let root = tempfile::Builder::new().prefix("rd-title-").tempdir()?;
        let path = root.path().join("SVI.pdf");
        fs::write(&path, xtask::fixtures::paper_pdf())?;
        let store = rd_store::Store::open(&root.path().join("data"))?;
        let desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let paper = legacy_pdf(&desk, &path, "SVI")?;
        let mut service = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
            panic!("missing catalog");
        };
        assert_eq!(
            snapshot.display_titles[&paper.id],
            "Measuring recall in a small vector index"
        );
        assert_eq!(snapshot.catalog.paper(paper.id).unwrap().meta.title, "SVI");
        assert_eq!(snapshot.papers[0].key, "original_key");
        assert_eq!(snapshot.papers[0].title, "SVI");
        assert_eq!(hits(&service, "SVI", SearchArea::Metadata)?.len(), 1);
        assert!(hits(&service, "Measuring", SearchArea::Metadata)?.is_empty());

        service.enrich(vec![super::super::MetadataPatch {
            id: paper.id,
            before: paper.meta.clone(),
            item: rd_library::Candidate {
                year: "2024".into(),
                ..Default::default()
            },
            fields: vec![Field::Year],
        }])?;
        let Some(Event::Snapshot(updated)) = service.apply(Command::Refresh)? else {
            unreachable!()
        };
        assert_eq!(
            updated.display_titles[&paper.id],
            "Measuring recall in a small vector index"
        );
        let paper = updated.catalog.paper(paper.id).unwrap().clone();
        // Even a deliberate abbreviation matching the heading must stay as entered.
        let mut after = paper.meta.clone();
        after.title = "MRIASVI".into();
        service.apply(Command::Edit(Edit {
            id: paper.id,
            before: paper.meta,
            after,
            status: paper.status,
            previous_status: paper.status,
            tags: Some((paper.tags.clone(), vec!["paper".to_owned()])),
            report: None,
        }))?;
        let mut reopened = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(snapshot)) = reopened.apply(Command::Refresh)? else {
            panic!("missing catalog after reopening");
        };
        assert!(!snapshot.display_titles.contains_key(&paper.id));
        assert_eq!(
            snapshot.catalog.paper(paper.id).unwrap().meta.title,
            "MRIASVI"
        );
        assert_eq!(snapshot.catalog.paper(paper.id).unwrap().tags, ["paper"]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Uses the verified public HNSW PDF in an isolated local library"]
    async fn original_filename_mention_survives_managed_copy_and_reopen() -> anyhow::Result<()> {
        use crate::flow::library::{Intake, lookup::candidates};
        let pdf = PathBuf::from(std::env::var("RD_HNSW_PDF")?);
        let sha: Revision =
            "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8".parse()?;
        anyhow::ensure!(Revision::file(&pdf)? == sha);
        let dir = tempfile::Builder::new()
            .prefix("rd-mention-real-")
            .tempdir()?;
        let folder = dir.path().join("not-a-search-alias");
        fs::create_dir(&folder)?;
        let name = "Graph-Walk-2020.PDF";
        let path = folder.join(name);
        fs::copy(&pdf, &path)?;
        let store = rd_store::Store::open(&dir.path().join("app-data"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let project = desk.add_project("Graph search".into());
        let other = desk.add_project("Other study".into());
        desk.change_project(project);
        let id = {
            let mut service = Service::new(Binding::new(&desk), || {});
            let mut batch = super::super::ingest::run(Intake::Drop(vec![path]))?;
            let input = batch.items.pop().expect("public PDF import");
            let Some(Event::Snapshot(snapshot)) = service.apply(Command::Import {
                input,
                choice: ImportChoice::New,
                fields: vec![Field::Title, Field::Arxiv],
            })?
            else {
                panic!("missing import result")
            };
            let id = snapshot.papers[0].id;
            service.organize(vec![id], Organize::Link)?;
            id
        };
        let mut reopened = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(snapshot)) = reopened.apply(Command::Refresh)? else {
            panic!("missing snapshot")
        };
        let record = &snapshot.papers[0];
        assert_eq!(
            record.pdf.as_deref(),
            Some(desk.store.object_path(sha).as_path())
        );
        assert_eq!(snapshot.lookup.display_name(record), Some(name));
        let hits = |query: &str, owner: Option<&rd_core::ProjectId>| {
            candidates(
                &snapshot.lookup,
                &snapshot.papers,
                owner,
                query,
                &[],
                |_, _| true,
            )
        };
        assert_eq!(hits("graph-walk-2020.pdf", None)[0].id, id);
        assert_eq!(hits("GRAPH-WALK", Some(&project))[0].id, id);
        assert!(hits("graph-walk", Some(&other)).is_empty());
        assert!(hits("not-a-search-alias", None).is_empty());
        assert!(hits(&sha.to_string(), None).is_empty());
        assert!(!record.bibtex.to_lowercase().contains("graph-walk"));
        println!("Verified original basename {name}, private parent excluded, managed SHA {sha}");
        if std::env::var("RD_KEEP_MENTION_PROFILE").as_deref() == Ok("1") {
            println!("Mention profile: {}", dir.keep().display());
        }
        Ok(())
    }

    #[tokio::test]
    async fn pdf_title_reviewed_import_beats_the_printed_heading() -> Result<()> {
        let root = tempfile::Builder::new().prefix("rd-title-").tempdir()?;
        let path = root.path().join("Local.pdf");
        fs::write(&path, xtask::fixtures::paper_pdf())?;
        let mut batch = super::super::ingest::run(super::super::Intake::Drop(vec![path]))?;
        let mut input = batch.items.pop().unwrap();
        input.item.title = "SVI".into();
        let store = rd_store::Store::open(&root.path().join("data"))?;
        let desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let mut service = Service::new(Binding::new(&desk), || {});
        service.apply(Command::Import {
            input,
            choice: ImportChoice::New,
            fields: vec![Field::Title],
        })?;
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
            panic!("missing reviewed import");
        };
        assert_eq!(snapshot.catalog.papers[0].meta.title, "SVI");
        assert!(snapshot.display_titles.is_empty());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Requires public HNSW and previously verified Hy-MT3 files for an isolated native QA session"]
    async fn hnsw_library_and_cold_translation_profile() -> anyhow::Result<()> {
        use crate::flow::models::{self, ModelRoute, Operation, Outcome};
        use anyhow::{Context, ensure};
        use rd_core::Purpose;
        use rd_models::catalog::TranslationPreset;
        let selected = |name: &str| -> anyhow::Result<std::path::PathBuf> {
            let path = std::path::PathBuf::from(
                std::env::var_os(name).context("missing native QA input")?,
            );
            ensure!(path.is_absolute(), "native QA input must be absolute");
            Ok(path)
        };
        let pdf = selected("RD_HNSW_PDF")?;
        let weights = selected("RD_HYMT3_GGUF")?;
        let sha: Revision =
            "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8".parse()?;
        ensure!(
            Revision::file(&pdf)? == sha,
            "public HNSW manuscript SHA mismatch"
        );
        let dir = tempfile::Builder::new()
            .prefix("rd-native-hnsw-")
            .tempdir()?;
        let store = rd_store::Store::open(&dir.path().join("app-data"))?;
        let mut desk = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
        let preset = TranslationPreset::HyMt3;
        let cached = desk.roots.model_directory()?.join(preset.item().file);
        ensure!(
            std::fs::metadata(&weights)?.len() == preset.item().bytes,
            "Hy-MT3 GGUF length mismatch"
        );
        ensure!(
            std::fs::copy(&weights, &cached)? == preset.item().bytes,
            "Hy-MT3 cache copy length mismatch"
        );
        ensure!(
            Revision::file(&cached)?.to_string() == preset.item().sha256,
            "Hy-MT3 cache hash mismatch"
        );
        let Outcome::Ready(engine) = models::run(
            None,
            Operation::Load(store.clone()),
            CancellationToken::new(),
            |_| {},
        )
        .await?
        else {
            unreachable!()
        };
        desk.engine = Some(engine.clone());
        let Outcome::Acquired(provider) = models::run(
            Some(engine.clone()),
            Operation::DownloadTranslation(preset, desk.roots.clone()),
            CancellationToken::new(),
            |_| {},
        )
        .await?
        else {
            unreachable!()
        };
        let model_id = engine.registry().provider(provider)?.models[0].clone();
        models::run(
            Some(engine.clone()),
            Operation::Select(
                Purpose::Translate,
                None,
                Some(ModelRoute {
                    provider_id: provider,
                    model_id,
                }),
            ),
            CancellationToken::new(),
            |_| {},
        )
        .await?;
        ensure!(
            engine.active().is_none(),
            "selecting translation weights launched an idle process"
        );
        let mut batch = super::super::ingest::run(super::super::Intake::Drop(vec![pdf]))?;
        let mut input = batch.items.pop().unwrap();
        ensure!(input.item.sha == Some(sha), "ingested HNSW SHA mismatch");
        if input.item.authors.is_empty() {
            input.item.authors = "Yu A. Malkov and D. A. Yashunin".into();
        }
        if input.item.venue.is_empty() {
            input.item.venue = "arXiv".into();
        }
        if input.item.year.is_empty() {
            input.item.year = "2016".into();
        }
        if input.item.arxiv.is_empty() {
            input.item.arxiv = "1603.09320".into();
        }
        let mut service = Service::new(Binding::new(&desk), || {});
        service.apply(Command::Import {
            input,
            choice: ImportChoice::New,
            fields: vec![
                Field::Title,
                Field::Authors,
                Field::Venue,
                Field::Year,
                Field::Arxiv,
            ],
        })?;
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
            panic!("missing snapshot after HNSW import");
        };
        ensure!(
            snapshot.catalog.papers.len() == 1,
            "HNSW import did not persist exactly one paper"
        );
        ensure!(
            !snapshot.catalog.papers[0].meta.title.trim().is_empty(),
            "reopened HNSW record lost its title"
        );
        if matches!(std::env::var("RD_KEEP_NATIVE_PROFILE").as_deref(), Ok("1")) {
            let kept = dir.keep();
            println!(
                "kept native QA profile; launch with --data-dir {}",
                kept.join("app-data").display()
            );
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Set RD_HNSW_PDF to the selected published manuscript; requires bundled PDFium"]
    async fn pdf_title_hnsw_import_and_managed_legacy_copy_keep_all_three_lines() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("RD_HNSW_PDF").expect("select HNSW PDF"));
        assert!(path.is_absolute());
        let expected = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs";
        let mut batch = super::super::ingest::run(super::super::Intake::Drop(vec![path.clone()]))?;
        assert!(batch.errors.is_empty(), "{:?}", batch.errors);
        let item = batch.items.pop().unwrap().item;
        assert_eq!(
            item.sha.unwrap().to_string(),
            "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8"
        );
        assert_eq!(item.title, expected);
        let root = tempfile::Builder::new().prefix("rd-title-").tempdir()?;
        let store = rd_store::Store::open(&root.path().join("data"))?;
        let desk = Desk::new(store, tokio::runtime::Handle::current())?;
        let paper = legacy_pdf(&desk, &path, "HNSW")?;
        let mut service = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
            panic!("missing legacy catalog");
        };
        assert_eq!(snapshot.display_titles[&paper.id], expected);
        assert_eq!(snapshot.catalog.paper(paper.id).unwrap().meta.title, "HNSW");
        Ok(())
    }

    #[tokio::test]
    async fn project_page_edits_cannot_replace_native_text_for_another_project() -> Result<()> {
        let root = tempfile::Builder::new().prefix("rd-index-").tempdir()?;
        let (mut desk, mut a, sha) = import_pdf(root.path())?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let job = reader::Job::new(&desk, &egui::Context::default(), tx, 1);
        job.open(
            desk.store.clone(),
            reader::Open {
                path: desk.store.object_path(sha),
                expected: Some(sha),
                page: Some(1),
                boxes: vec![],
            },
            None,
        );
        let reader::Event::Opened(mut book) = rx.recv().await.unwrap().result? else {
            panic!("missing opened book")
        };
        let native = book.file.worker.text(sha, 1)?;
        a.index_page(sha, 1, native.clone(), None)?;
        let mut edited = (*book.file.worker.layout(sha, 1)?).clone();
        let id = edited.designate(Rect10000([0, 0, 100, 100]), "甲的私密手录")?;
        // A merge changes the block kind; filtering only Manual/Ocr would leak this block.
        edited.merge_next(id)?;
        let ocr = rd_reader::parse_tsv(
            sha,
            3,
            100,
            100,
            "5\t1\t1\t1\t1\t1\t1\t2\t50\t10\t90\t甲的私密识别",
        )?;
        for page in [edited, ocr] {
            job.edit_layout(book.file.clone(), page);
            let reader::Event::Edited(layout) = rx.recv().await.unwrap().result? else {
                panic!("missing edited page")
            };
            book.edits.insert(layout.page, layout.clone());
            let (original, translation) = book.page_index(&layout, None);
            a.index_page(sha, layout.page, original, translation)?;
        }
        let project_b = desk.add_project("课题乙".into());
        desk.change_project(project_b);
        let mut b = Service::new(Binding::new(&desk), || {});
        b.scan()?;
        let context = materials(&desk, "")?;
        assert_eq!(context.items.len(), 1);
        assert_eq!(context.items[0].evidence.excerpt, native);
        assert_eq!(materials(&desk, "vectors")?.items.len(), 1);
        assert!(materials(&desk, "甲的私密")?.items.is_empty());
        assert!(hits(&b, "甲的私密", SearchArea::All)?.is_empty());
        assert_eq!(
            hits(&b, "vectors", SearchArea::Original)?[0].page,
            Some((sha, 1))
        );
        assert_eq!(hits(&a, "甲的私密", SearchArea::Translation)?.len(), 2);
        assert!(hits(&a, "甲的私密", SearchArea::Original)?.is_empty());
        assert_eq!(b.progress[&sha].indexed, 1);
        Ok(())
    }

    #[tokio::test]
    async fn project_page_legacy_edits_are_invisible_while_native_reindex_is_pending() -> Result<()>
    {
        let root = tempfile::Builder::new().prefix("rd-legacy-").tempdir()?;
        let (desk, old, sha) = import_pdf(root.path())?;
        let legacy = &old.db.workspace;
        let key = page_key(sha, 1, false);
        desk.store.index(legacy, &key, "旧版私密手录")?;
        desk.store
            .put(Table::Session, legacy, &key, "旧版私密手录")?;
        desk.store
            .put(Table::Session, legacy, &format!("page:{sha}:pages"), &[1])?;
        desk.store.put(
            Table::Session,
            legacy,
            &format!("page:{sha}:indexed"),
            &[1, 2, 3],
        )?;
        let mut current = Service::new(Binding::new(&desk), || {});
        let Some(Event::Snapshot(snapshot)) = current.apply(Command::Refresh)? else {
            panic!("missing library snapshot")
        };
        assert!(snapshot.index.iter().any(|(digest, _)| *digest == sha));
        assert!(hits(&current, "旧版私密", SearchArea::All)?.is_empty());
        assert!(materials(&desk, "旧版私密")?.items.is_empty());
        assert!(matches!(materials(&desk, ""), Err(DeskError::Missing(_))));
        Ok(())
    }

    #[tokio::test]
    async fn multi_project_report_links_are_not_global_when_a_project_is_open() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix("rd-sky-private-")
            .tempdir()?;
        let vault = dir.path().join("资料");
        let reports = vault.join("论文精读");
        fs::create_dir_all(&reports)?;
        fs::write(reports.join("Global.md"), "---\ntitle: Global\n---\nShared")?;
        fs::write(
            reports.join("Private.md"),
            "---\ntitle: Private\nprojects: [Alpha, Beta]\n---\n[[Global]]",
        )?;
        let mut cx = Desk::new(
            rd_store::Store::open(&dir.path().join("db"))?,
            tokio::runtime::Handle::current(),
        )?;
        cx.bind_vault(&vault)?;
        let id = cx.add_project("Beta".to_string());
        cx.change_project(id);
        let mut service = Service::new(Binding::new(&cx), || {});
        let Some(Event::Snapshot(s)) = service.apply(Command::Refresh)? else {
            panic!("no snapshot")
        };
        let n = s
            .catalog
            .notes
            .iter()
            .find(|n| n.title == "Private")
            .unwrap();
        assert!(!crate::flow::library::references::Domain::Library.includes(n, &cx));
        assert!(crate::flow::library::references::Domain::Project.includes(n, &cx));
        assert!(
            !s.relations
                .connections()
                .iter()
                .flat_map(|e| &e.signals)
                .any(|r| matches!(r, crate::flow::library::relations::Signal::Report { .. }))
        );
        Ok(())
    }

    #[tokio::test]
    async fn publications_remain_global_and_note_search_and_open_follow_the_selected_project()
    -> Result<()> {
        let root = tempfile::Builder::new()
            .prefix("rd-library-scope-")
            .tempdir()?;
        let vault = root.path().join("知识库");
        fs::create_dir_all(vault.join("论文精读"))?;
        fs::create_dir_all(vault.join("研究想法"))?;
        let records = [
            (
                "论文精读/报告.md",
                "---\ntitle: 共用论文\n---\n共同线索文献",
            ),
            ("研究想法/甲.md", "---\nproject: 甲\n---\n共同线索甲"),
            ("研究想法/乙.md", "---\nproject: 乙\n---\n共同线索乙"),
            ("研究想法/未归属.md", "共同线索未归属"),
            (
                "论文精读/甲报告.md",
                "---\ntitle: 专题论文\nproject: 甲\n---\n指定课题正文",
            ),
        ];
        for (path, text) in records {
            fs::write(vault.join(path), text)?;
        }
        let store = rd_store::Store::open(&root.path().join("应用数据"))?;
        let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
        desk.bind_vault(&vault)?;
        let a = desk.add_project("甲".into());
        let b = desk.add_project("乙".into());
        for (project, visible_note) in [(None, None), (Some(a), Some(1)), (Some(b), Some(2))] {
            if let Some(project) = project {
                desk.change_project(project);
            }
            let mut service = Service::new(Binding::new(&desk), || {});
            let Some(Event::Snapshot(snapshot)) = service.apply(Command::Refresh)? else {
                panic!("missing catalog");
            };
            let Some(Event::Results(results)) = service.apply(Command::Search(LibraryQuery {
                text: "共同线索".into(),
                ..Default::default()
            }))?
            else {
                panic!("missing search results");
            };
            assert_eq!(results.hits.len(), 1);
            assert!(results.hits[0].snippet.contains("共同线索文献"));
            let expected = visible_note.map(|i| records[i].0);
            assert_eq!(results.notes.len(), usize::from(expected.is_some()));
            if let Some(index) = visible_note {
                let suffix = if index == 1 {
                    "共同线索甲"
                } else {
                    "共同线索乙"
                };
                assert!(
                    results
                        .notes
                        .values()
                        .any(|snippet| snippet.contains(suffix))
                );
            }
            let global = desk
                .store
                .search(&service.db.search_scope, "共同线索", 10)?;
            assert_eq!(global.len(), 1);
            assert!(global[0].1.contains("共同线索文献"));
            assert!(
                desk.store
                    .search(&service.db.search_scope, "指定课题正文", 10)?
                    .is_empty()
            );
            let Some(Event::Results(assigned)) = service.apply(Command::Search(LibraryQuery {
                text: "指定课题正文".into(),
                ..Default::default()
            }))?
            else {
                panic!("missing assigned report results");
            };
            assert_eq!(assigned.hits.len(), usize::from(project == Some(a)));
            assert!(assigned.notes.is_empty());
            if project == Some(a) {
                assert!(assigned.hits[0].snippet.contains("指定课题正文"));
            }
            for (index, (path, text)) in records.iter().enumerate() {
                let file = FileRef {
                    root: desk.vault_id,
                    path: RelPath::new(path)?,
                };
                let permitted =
                    index == 0 || Some(index) == visible_note || (index == 4 && project == Some(a));
                assert_eq!(
                    snapshot.catalog.notes.iter().any(|n| n.path == file.path),
                    permitted
                );
                let quote = service.apply(Command::Quote {
                    file: file.clone(),
                    revision: Revision::of(text.as_bytes()),
                    range: 0..text.len(),
                    ask: true,
                });
                assert_eq!(
                    matches!(quote, Ok(Some(Event::Ask(_, _)))),
                    project.is_some() && permitted
                );
                let opened = service.apply(Command::Open {
                    file,
                    jump: None,
                    compare: false,
                });
                assert_eq!(matches!(opened, Ok(Some(Event::Opened(_)))), permitted);
            }
            if project.is_none() {
                assert!(matches!(
                    service.apply(Command::Organize(
                        vec![results.hits[0].paper],
                        Organize::Link
                    )),
                    Err(DeskError::Denied(_))
                ));
            }
        }
        desk.change_project(a);
        let mut service = Service::new(Binding::new(&desk), || {});
        service.apply(Command::Refresh)?;
        let path = vault.join(records[1].0);
        fs::write(path, "---\nproject: 乙\n---\n共同线索甲")?;
        fs::write(
            vault.join(records[4].0),
            "---\ntitle: 专题论文\nproject: 乙\n---\n指定课题正文",
        )?;
        let Some(Event::Results(stale_report)) = service.apply(Command::Search(LibraryQuery {
            text: "指定课题正文".into(),
            ..Default::default()
        }))?
        else {
            panic!("missing assigned report results");
        };
        assert!(stale_report.hits.is_empty() && stale_report.stale_notes);
        // The service has not consumed a Refresh after the external ownership change.
        let Some(Event::Results(stale)) = service.apply(Command::Search(LibraryQuery {
            text: "共同线索甲".into(),
            ..Default::default()
        }))?
        else {
            panic!("missing search results");
        };
        assert!(stale.notes.is_empty());
        assert!(
            stale.stale_notes,
            "the view must request a fresh index without waiting for the watcher"
        );
        assert_eq!(fs::read_to_string(vault.join(records[3].0))?, records[3].1);
        Ok(())
    }

    #[test]
    fn renamed_draft_reopens_at_the_same_selection_and_saves_only_the_new_path() {
        let root = tempfile::Builder::new()
            .prefix("rd-draft-")
            .tempdir()
            .unwrap();
        let vault = root.path().join("知识库");
        fs::create_dir_all(vault.join("研究想法")).unwrap();
        let old = vault.join("研究想法/A.md");
        let new = vault.join("研究想法/B.md");
        fs::write(&old, "---\nproject: 甲\n---\n已有正文").unwrap();
        fs::write(vault.join("研究想法/C.md"), "---\nproject: 甲\n---\n另一篇").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = rd_store::Store::open(&root.path().join("应用数据")).unwrap();
        let mut desk = Desk::new(store, runtime.handle().clone()).unwrap();
        desk.bind_vault(&vault).unwrap();
        let project = desk.add_project("甲".into());
        desk.change_project(project);
        let file = |name: &str| FileRef {
            root: desk.vault_id,
            path: RelPath::new(format!("研究想法/{name}.md")).unwrap(),
        };
        let mut service = Service::new(Binding::new(&desk), || {});
        service.scan().unwrap();
        let id = service
            .book
            .notes
            .iter()
            .find(|n| n.path == file("A").path)
            .unwrap()
            .id;
        let base = service.document(&file("A")).unwrap();
        let edited = "---\nproject: 甲\n---\n保留用户修改";
        service
            .apply(Command::Draft(Draft {
                id,
                base,
                text: edited.into(),
                cursor: (2, 5),
            }))
            .unwrap();
        fs::rename(&old, &new).unwrap();
        service.scan().unwrap();
        let open = |s: &mut Service, name: &str| {
            let cmd = Command::Open {
                file: file(name),
                jump: None,
                compare: false,
            };
            let Some(Event::Opened(info)) = s.apply(cmd).unwrap() else {
                panic!("not opened")
            };
            info
        };
        assert!(open(&mut service, "C").draft.is_none());
        assert_eq!(open(&mut service, "B").id, id);
        drop(service);
        let mut service = Service::new(Binding::new(&desk), || {});
        service.scan().unwrap();
        let draft = open(&mut service, "B").draft.unwrap();
        assert_eq!(draft.base.file, file("B"));
        assert_eq!(draft.cursor, (2, 5));
        assert_eq!(draft.text, edited);
        let scope = desk.scope();
        let proposal = desk
            .gate
            .stage(scope, Effect::Save(draft.base.change(&draft.text)));
        let permit = desk
            .gate
            .decide(proposal, Decision::Approve)
            .unwrap()
            .unwrap();
        desk.roots.save(permit).unwrap();
        assert!(!old.exists());
        assert_eq!(fs::read_to_string(new).unwrap(), edited);
    }
}
