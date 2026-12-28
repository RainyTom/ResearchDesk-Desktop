//! Shared session state. Panels exchange value messages and never borrow one another.
use crate::{flow::models::Engine, ui::shell::Section};
use rd_core::*;
use rd_platform::{Gate, RootKind, Roots, WriteJournal};
use rd_store::{Batch, Store, Table};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::Value;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::runtime::Handle;
mod managed;

const NO_PROJECT: ProjectId = ProjectId(uuid::Uuid::nil());
const LEGACY_PROJECT_NAME: &str = "个人研究";
const ADOPTED_LEGACY_PROJECT: &str = "adopted-legacy-project";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: ProjectId,
    pub name: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaperInfo {
    pub id: PaperId,
    pub title: String,
    pub key: String,
    pub bibtex: String,
    pub report: Option<FileRef>,
    pub pdf: Option<PathBuf>,
    pub sha: Option<Revision>,
    pub projects: Vec<ProjectId>,
}

/// A proposed form does not become an experiment until its owner accepts the handoff.
#[derive(Clone, Debug)]
pub enum ExperimentFrom {
    Chat(Scope),
    Task(TaskId),
    Note(TaskId),
}

/// Only navigable resources, never queued actions or approvals, may be restored on launch.
#[derive(Clone, Debug)]
pub enum Intent {
    Explorer(crate::flow::tools::ExplorerTarget),
    Changed,
    OpenVault,
    PairSource(Box<crate::ui::paired::Request>),
    PairDiscussion(TaskId),
    NoteDiscussion(FileRef, Revision, TaskId),
    DiscussNote(DocumentId),
    ClosePair,
    OpenExtensions,
    ProjectNote,
    Import,
    StandaloneLibrary,
    DropFiles(Vec<PathBuf>),
    Search(String),
    ProjectPapers,
    LocateDiscussion(TaskId, usize),
    StudyTool(crate::ui::shell::StudyTool),
    OpenStudyAsset(PathBuf, Revision),
    ImportGit(Option<PaperId>),
    AttachCheckout(PathBuf),
    ReproducePaper(PaperId),
    Cite,
    InsertCitation(PaperId),
    Save,
    OpenPdf {
        path: PathBuf,
        sha: Option<Revision>,
        /// None resumes reading. Some(1) is a real jump to the first page.
        page: Option<u32>,
        boxes: Vec<Rect10000>,
    },
    OpenFile(FileRef),
    Handoff {
        target: crate::flow::tools::ToolTarget,
        scope: Scope,
    },
    OpenIde {
        root: RootId,
        app: rd_platform::OpenApp,
    },
    FindIde {
        root: RootId,
    },
    OpenAgentChat,
    DiscussProject(rd_research::Goal),
    OpenLibraryChat,
    ToggleOutline,
    OpenHarness {
        choice: crate::flow::agents::Choice,
    },
    ManageHarnesses,
    ProjectTerminal(Box<rd_platform::agents::Installation>),
    LibraryCenter,
    PaperEvolution(Revision),
    VaultIndexed,
    JumpText {
        file: FileRef,
        lines: LineSpan,
        sha: Revision,
    },
    JumpRun {
        id: RunId,
        stream: Stream,
        sha: Revision,
        lines: LineSpan,
    },
    Ask {
        query: String,
        sources: Vec<Evidence>,
    },
    ResearchRun {
        workspace: WorkspaceId,
        project: ProjectId,
        id: RunId,
        objective: Option<String>,
    },
    NewExperiment {
        protocol: Option<Box<rd_research::ExperimentDraft>>,
        from: ExperimentFrom,
        hypothesis: String,
        program: Option<PathBuf>,
        args: Vec<String>,
    },
    InsertEvidence(Evidence),
    Propose(Change),
    ProposeChat {
        change: Change,
        scope: Scope,
    },
    Navigate(Section),
    SwitchProject(ProjectId),
    LeaveProject,
    OpenSettings,
    OpenModels,
    OpenTranslationModels,
    NewProject,
    OpenDataSettings,
    ProposeProject {
        scope: Scope,
        name: String,
        question: String,
    },
    Knowledge(Box<crate::steward::Request>),
    Refresh,
    IndexPage {
        sha: Revision,
        page: u32,
        original: String,
        translation: Option<String>,
    },
    IndexPdf {
        sha: Revision,
        path: PathBuf,
    },
    AttachProject,
    Saved(Document),
    Renamed {
        from: FileRef,
        to: FileRef,
        sha: Revision,
    },
    LinkPapers(Vec<PaperId>),
    Tab {
        title: String,
        open: Box<Intent>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct Workspace {
    id: WorkspaceId,
    vault_id: RootId,
    directory: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_project: Option<ProjectId>,
}
impl Workspace {
    fn new(directory: Option<PathBuf>) -> Self {
        Self {
            id: WorkspaceId::new(),
            vault_id: RootId::new(),
            directory,
            first_project: None,
        }
    }
}

// Legacy releases persisted the placeholder even when it never contained user work.
fn legacy_is_empty(store: &Store, roots: &Roots, w: &Workspace, id: ProjectId) -> Result<bool> {
    let scope = format!("{}/{id}", w.id);
    let library = format!("{}/library", w.id);
    // Workspace-level catalog rows and cached reading positions are not project work.
    if crate::flow::models::has_project_routes(store, id)?
        || store.has_records(
            &[
                Table::Root,
                Table::Evidence,
                Table::Task,
                Table::Experiment,
                Table::Run,
                Table::Metric,
            ],
            &scope,
        )?
        || store.has_records(&[Table::Task], &format!("{scope}/research"))?
        || store
            .list::<(ProjectId, PaperId)>(Table::ProjectPaper, &library)?
            .iter()
            .any(|(project, _)| *project == id)
    {
        return Ok(false);
    }

    let prefs = serde_json::to_value(crate::flow::research::Project::default())?;
    let manuscript = serde_json::to_value(crate::flow::writing::Session::default())?;
    if store
        .get::<Value>(Table::Session, &scope, "research")?
        .is_some_and(|v| v != prefs)
        || store
            .get::<Value>(Table::Session, &scope, "research-shares")?
            .is_some_and(|v| v != serde_json::json!([]))
        || store
            .list::<Value>(Table::Manuscript, &scope)?
            .into_iter()
            .any(|v| v != manuscript)
    {
        return Ok(false);
    }

    let draft = serde_json::to_value(crate::flow::research::Draft {
        input: rd_research::NoteInput {
            vault: w.vault_id,
            project: LEGACY_PROJECT_NAME.into(),
            ..Default::default()
        },
        ..Default::default()
    })?;
    if store
        .list::<Value>(Table::Draft, &scope)?
        .into_iter()
        .any(|v| v != draft && v.as_array().is_none_or(|items| !items.is_empty()))
    {
        return Ok(false);
    }

    let reader = format!("{scope}/reader");
    let settings = serde_json::to_value(crate::flow::reader::Settings::default())?;
    if store
        .list_descendants::<rd_reader::Annotation>(Table::Annotation, &format!("{}/reader", w.id))?
        .iter()
        .any(|(_, mark)| mark.owner == id)
        || store
            .list_descendants::<rd_reader::Translation>(Table::Translation, &reader)?
            .iter()
            .any(|(_, translated)| translated.manual_version != 0)
        || store
            .list_descendants::<IgnoredAny>(Table::Session, &reader)?
            .iter()
            .any(|(scope, _)| scope.ends_with("/layout"))
        || store
            .get::<Value>(Table::Session, &reader, "settings")?
            .is_some_and(|v| v != settings)
    {
        return Ok(false);
    }

    for note in store.list::<rd_library::Note>(Table::Document, &library)? {
        if note.project.as_deref() == Some(LEGACY_PROJECT_NAME) || note.diagnostic.is_some() {
            return Ok(false);
        }
        // The index saves up to 700 characters. Do not mistake a cut line for a
        // complete YAML closing fence; an incomplete header leaves ownership unknown.
        let preview = if note.preview.chars().count() >= 700 {
            note.preview
                .rsplit_once('\n')
                .map_or(note.preview.as_str(), |(complete, _)| complete)
        } else {
            &note.preview
        };
        if rd_research::project_links(preview)?
            .iter()
            .any(|name| name == LEGACY_PROJECT_NAME)
        {
            return Ok(false);
        }
    }

    if let Some(vault) = &w.directory {
        // Catalog rows can be stale or absent. Check the Markdown sources read-only.
        let catalog = rd_library::scan_registered(vault, roots, w.vault_id)?;
        if !catalog.issues.is_empty() {
            return Ok(false);
        }
        for note in &catalog.notes {
            if note.project.as_deref() == Some(LEGACY_PROJECT_NAME) {
                return Ok(false);
            }
            let Some(text) = catalog.text.get(&note.path) else {
                return Ok(false);
            };
            if rd_research::project_links(text)?
                .iter()
                .any(|name| name == LEGACY_PROJECT_NAME)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[derive(Serialize, Deserialize)]
struct PendingWrite {
    file: FileRef,
    before: Option<Revision>,
    after: Revision,
    stage: PathBuf,
}
/// Retain the evidence, not a caption rendered in the language used at startup.
pub(crate) enum Recovery {
    Target(PathBuf),
    Write(RelPath, PathBuf),
}

struct Journal(Store, WorkspaceId);
impl Journal {
    fn key(file: &FileRef) -> String {
        format!("{}/{}", file.root, file.path)
    }
}
impl WriteJournal for Journal {
    fn target(&self, root: RootId, target: &Path) -> Result<()> {
        self.0.put(
            Table::Journal,
            &format!("targets/{}", self.1),
            &root.to_string(),
            &(root, target),
        )
    }
    fn complete_target(&self, root: RootId) -> Result<()> {
        self.0.remove(
            Table::Journal,
            &format!("targets/{}", self.1),
            &root.to_string(),
        )
    }
    fn pending(
        &self,
        file: &FileRef,
        before: Option<Revision>,
        after: Revision,
        stage: &Path,
    ) -> Result<()> {
        let pending = PendingWrite {
            file: file.clone(),
            before,
            after,
            stage: stage.to_owned(),
        };
        self.0.put(
            Table::Journal,
            &format!("writes/{}", self.1),
            &Self::key(file),
            &pending,
        )
    }
    fn finished(&self, file: &FileRef) -> Result<()> {
        self.0.remove(
            Table::Journal,
            &format!("writes/{}", self.1),
            &Self::key(file),
        )
    }
}

/// Local diagnostic-log preferences (Settings > Privacy & data). Nothing is
/// ever sent to a server in this version; enabling `share` only starts the
/// local log under the data folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DiagnosticsPrefs {
    #[serde(default)]
    pub share: bool,
    #[serde(default)]
    pub errors: bool,
}

pub struct Desk {
    pub store: Store,
    pub roots: Roots,
    pub gate: Arc<Gate>,
    pub runtime: Handle,
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub project_name: String,
    pub vault: Option<PathBuf>,
    pub vault_id: RootId,
    pub(crate) data_folder_path: PathBuf,
    pub(crate) fresh_profile: bool,
    pub section: Section,
    /// The document tab, rather than the underlying page, owns center selection.
    pub(crate) reading: bool,
    pub papers: Vec<PaperInfo>,
    pub(crate) paper_lookup: crate::flow::library::lookup::Lookup,
    pub(crate) discussions: crate::flow::discussions::Shelf,
    pub(crate) note_catalog: Option<Arc<rd_library::Catalog>>,
    pub(crate) focus: crate::flow::focus::Filter,
    pub(crate) library_focus: crate::flow::focus::Filter,
    pub(crate) project_home: Option<PathBuf>,
    pub(crate) output: crate::ui::settings::output::Preferences,
    /// Open paired source as (turn, source, excerpt). The excerpt is part of
    /// the identity: one source can carry several distinct passages.
    pub(crate) paired: Option<(Option<TaskId>, Source, String)>,
    pub evidence: Vec<Evidence>,
    /// Live scholarly-provider connections for this app profile. Mount
    /// callers preserve this instance across vault switches so verified
    /// state and session-only secrets do not silently vanish.
    pub(crate) scholars: crate::flow::scholar::Accounts,
    pub engine: Option<Engine>,
    pub agents: crate::flow::agents::Catalog,
    pub ides: Vec<rd_platform::ides::IdeApp>,
    pub projects: Vec<ProjectInfo>,
    pub project_roots: Vec<(RootId, PathBuf)>,
    hidden_legacy_project: Option<ProjectInfo>,
    pub(crate) project_roots_ready: bool,
    pub(crate) status_line: String,
    pub(crate) models_visible: bool,
    pub(crate) queue: VecDeque<Intent>,
    pub(crate) recovery: Vec<Recovery>,
    pub(crate) diagnostics: DiagnosticsPrefs,
    pub(crate) memory: crate::flow::memory::LocalMemory,
    pub(crate) memory_backend: crate::flow::memory::MemoryBackend,
    memory_recalled: bool,
    qdrant_key: Option<String>,
}
impl Desk {
    /// Open the last reachable vault. A missing mount must not cause its directory to be recreated.
    pub fn new(store: Store, runtime: Handle) -> Result<Self> {
        let previous: Option<Workspace> = store.get(Table::Session, "desktop", "last")?;
        // A fresh profile has neither a last workspace nor a standalone record.
        // Only then may startup open the managed base; any previous explicit
        // vault or standalone library wins and is never replaced implicitly.
        let fresh = previous.is_none()
            && store
                .get::<Workspace>(Table::Workspace, "local", "standalone")?
                .is_none();
        let active = match previous {
            Some(active) => active,
            None => Self::standalone(&store)?,
        };
        let mut desk = Self::mount(store, runtime, active, true, true)?;
        desk.fresh_profile = fresh;
        Ok(desk)
    }

    fn standalone(store: &Store) -> Result<Workspace> {
        Ok(store
            .get(Table::Workspace, "local", "standalone")?
            .unwrap_or_else(|| Workspace::new(None)))
    }

    /// Return to the same local-only library, including materials imported before a vault was opened.
    pub fn use_standalone(&mut self) -> Result<()> {
        if self.vault.is_none() {
            return Ok(());
        }
        let local = Self::standalone(&self.store)?;
        let mut next = Self::mount(self.store.clone(), self.runtime.clone(), local, false, true)?;
        self.gate.revoke_pending();
        next.discussions = std::mem::take(&mut self.discussions);
        next.scholars = self.scholars.clone();
        next.qdrant_key = self.qdrant_key.clone();
        *self = next;
        Ok(())
    }

    fn mount(
        store: Store,
        runtime: Handle,
        w: Workspace,
        restoring: bool,
        publish_last: bool,
    ) -> Result<Self> {
        let mut roots = Roots::default()
            .with_data_dir(store.root())?
            .with_journal(Arc::new(Journal(store.clone(), w.id)));
        if let Some(path) = &w.directory
            && let Err(error) = roots.register(w.vault_id, path, RootKind::Vault)
        {
            if !restoring {
                return Err(error);
            }
            let local = Self::standalone(&store)?;
            let mut desk = Self::mount(store, runtime, local, false, true)?;
            desk.status(trf!(
                "Could not safely open the last vault: {error}. Choose the folder again.",
                "无法安全打开上次的知识库：{error}。请重新选择目录"
            ));
            return Ok(desk);
        }
        // The managed data folder is validated without creating anything and
        // never blocks startup: an unavailable saved path falls back to the
        // raw candidate with a status warning the user can repair in Settings.
        let saved_data_folder: Option<PathBuf> =
            store.get(Table::Session, "desktop", "data-folder")?;
        let candidate_data_folder =
            saved_data_folder.unwrap_or_else(|| Self::default_data_folder_for(store.root()));
        // Stored bindings and locations of unopened projects count too: a
        // candidate overlapping them must never win merely by spelling.
        let checked_data = roots
            .validate_managed_data_folder(&candidate_data_folder)
            .and_then(|checked| {
                if Self::stored_data_conflict(&store, w.id, &checked)? {
                    Err(Self::stored_overlap_error())
                } else {
                    Ok(checked)
                }
            });
        let (data_folder_path, data_folder_warning) = match checked_data {
            Ok(checked) => (checked, None),
            Err(error) => (candidate_data_folder, Some(error)),
        };
        let scope = w.id.to_string();
        let mut projects = store.list::<ProjectInfo>(Table::Project, &scope)?;
        projects.retain(|p| p.id != NO_PROJECT);
        let hidden_legacy_project = w
            .first_project
            .and_then(|id| {
                projects
                    .iter()
                    .position(|p| p.id == id && p.name == LEGACY_PROJECT_NAME)
            })
            .filter(|&index| {
                let id = projects[index].id;
                matches!(
                    store.get::<ProjectId>(Table::Session, &scope, ADOPTED_LEGACY_PROJECT),
                    Ok(None)
                ) && matches!(legacy_is_empty(&store, &roots, &w, id), Ok(true))
            })
            .map(|index| projects.remove(index));
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        let selected = store
            .get::<Option<ProjectId>>(Table::Session, &scope, "project")?
            .flatten();
        let (project_id, project_name, evidence) =
            match selected.and_then(|id| projects.iter().find(|p| p.id == id)) {
                Some(project) => (
                    project.id,
                    project.name.clone(),
                    store.list(Table::Evidence, &format!("{scope}/{}", project.id))?,
                ),
                None => (NO_PROJECT, String::new(), Vec::new()),
            };
        let mut recovery = Vec::new();
        let targets =
            store.list::<(RootId, PathBuf)>(Table::Journal, &format!("targets/{scope}"))?;
        for (_, path) in targets {
            recovery.push(Recovery::Target(path));
        }
        for entry in store.list::<PendingWrite>(Table::Journal, &format!("writes/{scope}"))? {
            if entry.file.root == w.vault_id
                && roots.read_text(&entry.file).ok().and_then(|d| d.revision) == Some(entry.after)
            {
                Journal(store.clone(), w.id).finished(&entry.file)?;
            } else {
                recovery.push(Recovery::Write(entry.file.path, entry.stage));
            }
        }
        if w.directory.is_none() {
            store.put(Table::Workspace, "local", "standalone", &w)?;
        }
        if publish_last {
            store.put(Table::Session, "desktop", "last", &w)?;
        }
        let gate = Arc::new(Gate::with_roots(roots.clone()));
        let diagnostics: DiagnosticsPrefs = store
            .get(Table::Session, "desktop", "diagnostics")?
            .unwrap_or_default();
        let memory_backend = crate::flow::memory::load_backend(&store);
        let memory = crate::flow::memory::load_builtin(&store);
        let output = crate::ui::settings::output::Preferences::load(&store)?;
        let scholars = crate::flow::scholar::Accounts::new(&store);
        let mut desk = Self {
            store,
            output,
            scholars,
            paired: None,
            note_catalog: None,
            focus: Default::default(),
            library_focus: Default::default(),
            project_home: None,
            roots,
            gate,
            runtime,
            workspace_id: w.id,
            project_id,
            project_name,
            vault: w.directory,
            vault_id: w.vault_id,
            data_folder_path,
            fresh_profile: false,
            section: Section::Library,
            reading: false,
            papers: vec![],
            paper_lookup: Default::default(),
            discussions: Default::default(),
            evidence,
            engine: None,
            agents: Default::default(),
            ides: Vec::new(),
            projects,
            project_roots: vec![],
            hidden_legacy_project,
            project_roots_ready: false,
            status_line: data_folder_warning
                .map(|error| {
                    trf!(
                        "Data folder unavailable: {}. Choose a data folder in Settings > Projects.",
                        "数据文件夹不可用：{}。请在“设置 > 项目”中重新选择。",
                        error
                    )
                })
                .unwrap_or_default(),
            models_visible: false,
            queue: VecDeque::from([Intent::Changed]),
            recovery,
            diagnostics,
            memory,
            memory_backend,
            memory_recalled: false,
            qdrant_key: None,
        };
        if let Some(limit) = desk.memory.excerpt_limit {
            desk.focus.set_limit(limit);
            desk.library_focus.set_limit(limit);
        }
        Ok(desk)
    }
    /// Switch only after the new root and its state have passed validation.
    pub fn bind_vault(&mut self, path: &Path) -> Result<()> {
        let checked = rd_platform::validate_local_dir(path)?;
        let identity = checked.to_string_lossy().to_lowercase();
        let key = Revision::of(identity.as_bytes()).to_string();
        let w = self
            .store
            .get::<Workspace>(Table::Workspace, "roots", &key)?
            .unwrap_or_else(|| Workspace::new(Some(checked)));
        let mut next = Self::mount(
            self.store.clone(),
            self.runtime.clone(),
            w.clone(),
            false,
            true,
        )?;
        self.store.put(Table::Workspace, "roots", &key, &w)?;
        self.gate.revoke_pending();
        next.discussions = std::mem::take(&mut self.discussions);
        next.scholars = self.scholars.clone();
        next.qdrant_key = self.qdrant_key.clone();
        *self = next;
        Ok(())
    }
    pub fn workspace_key(&self) -> String {
        self.workspace_id.to_string()
    }
    /// Whether the current selection authorizes project-owned operations.
    pub fn has_project(&self) -> bool {
        self.project_id != NO_PROJECT && self.projects.iter().any(|p| p.id == self.project_id)
    }

    pub fn key(&self) -> String {
        format!("{}/{}", self.workspace_id, self.project_id)
    }
    pub fn scope(&self) -> Scope {
        Scope::new(self.workspace_id, self.project_id)
    }
    pub fn status(&mut self, message: impl Into<String>) {
        self.status_line = message.into();
        if self.diagnostics.share && self.diagnostics.errors {
            self.log_diagnostic(&self.status_line.clone());
        }
    }

    /// Persist diagnostic-log preferences; the in-memory copy follows only
    /// after the store write succeeds.
    pub(crate) fn set_diagnostics(&mut self, prefs: DiagnosticsPrefs) -> Result<()> {
        self.store
            .put(Table::Session, "desktop", "diagnostics", &prefs)?;
        self.diagnostics = prefs;
        Ok(())
    }

    pub(crate) fn memory_backend(&self) -> &crate::flow::memory::MemoryBackend {
        &self.memory_backend
    }

    /// Session-only external API key (never persisted).
    pub(crate) fn set_qdrant_key(&mut self, key: String) {
        self.qdrant_key = (!key.trim().is_empty()).then_some(key);
        self.memory_recalled = false;
    }

    pub(crate) fn set_memory_backend(
        &mut self,
        backend: crate::flow::memory::MemoryBackend,
    ) -> Result<()> {
        self.store
            .put(Table::Session, "desktop", "memory-backend", &backend)?;
        self.memory_backend = backend;
        self.memory_recalled = false;
        if self.memory_backend.kind == crate::flow::memory::MemoryKind::Builtin {
            self.memory = crate::flow::memory::load_builtin(&self.store);
        }
        Ok(())
    }

    fn qdrant_client(&self) -> Option<crate::flow::memory::QdrantMemory> {
        crate::flow::memory::QdrantMemory::new(
            &self.memory_backend.endpoint,
            &self.memory_backend.collection,
            self.qdrant_key.clone(),
        )
        .ok()
    }

    /// Recall external preferences once per session (blocking, short
    /// timeout; silent fallback to the built-in cache on any failure).
    pub(crate) fn ensure_memory_recalled(&mut self) {
        if self.memory_backend.kind != crate::flow::memory::MemoryKind::External
            || self.memory_recalled
        {
            return;
        }
        self.memory_recalled = true;
        let Some(client) = self.qdrant_client() else {
            return;
        };
        for (key, value) in client.recall("preferences", 8) {
            self.memory.apply_pair(&key, &value);
        }
        if let Some(limit) = self.memory.excerpt_limit {
            self.focus.set_limit(limit);
            self.library_focus.set_limit(limit);
        }
    }

    pub(crate) fn memory(&mut self) -> &crate::flow::memory::LocalMemory {
        self.ensure_memory_recalled();
        &self.memory
    }

    /// Record one explicit preference choice to the active backend.
    pub(crate) fn record_preference(&mut self, kind: &str, value: &str) -> Result<()> {
        use crate::flow::memory::MemoryKind;
        match self.memory_backend.kind {
            MemoryKind::Off => Ok(()),
            MemoryKind::Builtin => {
                self.memory.apply_pair(kind, value);
                self.store
                    .put(Table::Session, "desktop", "local-memory", &self.memory)
            }
            MemoryKind::External => {
                self.memory.apply_pair(kind, value);
                let endpoint = self.memory_backend.endpoint.clone();
                let collection = self.memory_backend.collection.clone();
                let key = self.qdrant_key.clone();
                let kind = kind.to_owned();
                let value = value.to_owned();
                self.runtime.spawn_blocking(move || {
                    if let Ok(client) =
                        crate::flow::memory::QdrantMemory::new(&endpoint, &collection, key)
                    {
                        let _ = client.upsert_preference(&kind, &value);
                    }
                });
                Ok(())
            }
        }
    }

    pub(crate) fn clear_memory(&mut self) -> Result<()> {
        use crate::flow::memory::MemoryKind;
        self.memory = crate::flow::memory::LocalMemory::default();
        match self.memory_backend.kind {
            MemoryKind::External => {
                if let Some(client) = self.qdrant_client() {
                    // Best effort on a worker thread; local cache is cleared now.
                    let endpoint = self.memory_backend.endpoint.clone();
                    let collection = self.memory_backend.collection.clone();
                    let key = self.qdrant_key.clone();
                    drop(client);
                    self.runtime.spawn_blocking(move || {
                        if let Ok(client) =
                            crate::flow::memory::QdrantMemory::new(&endpoint, &collection, key)
                        {
                            let _ = client.clear();
                        }
                    });
                }
                Ok(())
            }
            _ => self
                .store
                .put(Table::Session, "desktop", "local-memory", &self.memory),
        }
    }

    /// Test the external backend connection (blocking, caller is a
    /// one-shot settings action).
    pub(crate) fn test_memory_backend(&mut self) -> Result<String> {
        self.memory_recalled = false;
        let client = self.qdrant_client().ok_or_else(|| {
            DeskError::Unavailable(
                tr!("Invalid external memory settings.", "外部记忆设置无效。").to_string(),
            )
        })?;
        client.test()
    }

    /// Whether PDF imports keep the original file name as a search alias.
    pub(crate) fn keep_original_name(&self) -> bool {
        self.store
            .get::<bool>(Table::Session, "desktop", "keep-original-name")
            .ok()
            .flatten()
            .unwrap_or(true)
    }

    pub(crate) fn set_keep_original_name(&mut self, keep: bool) -> Result<()> {
        self.store
            .put(Table::Session, "desktop", "keep-original-name", &keep)
    }

    /// Folders watched for auto-import (Settings > Library).
    pub(crate) fn auto_import_folders(&self) -> Vec<PathBuf> {
        self.store
            .get::<Vec<String>>(Table::Session, "desktop", "auto-import-folders")
            .ok()
            .flatten()
            .unwrap_or_default()
            .into_iter()
            .map(PathBuf::from)
            .collect()
    }

    pub(crate) fn set_auto_import_folders(&mut self, folders: &[PathBuf]) -> Result<()> {
        let stored: Vec<String> = folders
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        self.store
            .put(Table::Session, "desktop", "auto-import-folders", &stored)
    }

    /// Append one scrubbed line to `<data>/diagnostics.log` (best effort,
    /// capped at 1 MiB). Paths and secrets never enter the log.
    fn log_diagnostic(&self, message: &str) {
        let mut line = message.to_string();
        for raw in [
            self.store.root().to_string_lossy().into_owned(),
            self.data_folder().to_string_lossy().into_owned(),
        ] {
            if !raw.is_empty() {
                line = line.replace(&raw, "<path>");
            }
        }
        let line: String = line
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(300)
            .collect();
        let path = self.data_folder().join("diagnostics.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_048_576) {
            let _ = std::fs::remove_file(&path);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            use std::io::Write;
            let _ = writeln!(file, "{line}");
        }
    }
    pub fn emit(&mut self, intent: Intent) {
        self.queue.push_back(intent);
    }
    /// Request the displayed revision only, not whatever happens to be on disk later.
    pub(crate) fn handoff_note(&mut self, file: FileRef, revision: Revision) {
        let mut scope = self.scope();
        scope.revisions.push((file.clone(), revision));
        self.handoff(crate::flow::tools::ToolTarget::Note(file), scope);
    }

    pub(crate) fn handoff(&mut self, target: crate::flow::tools::ToolTarget, scope: Scope) {
        self.emit(Intent::Handoff { target, scope });
    }
    pub fn add_project(&mut self, name: String) -> ProjectId {
        let name = name.trim();
        if name.is_empty() {
            self.status(tr!("Enter a project name", "请填写课题名称"));
            return self.project_id;
        }
        if let Some(p) = self.projects.iter().find(|p| p.name == name) {
            return p.id;
        }
        self.publish_project(name, |_, _, _| Ok(()))
            .unwrap_or_else(|error| {
                self.status(error.to_string());
                self.project_id
            })
    }

    /// Publish a new or reclaimed project only after all of its initial records commit.
    pub(crate) fn publish_project(
        &mut self,
        name: &str,
        initialize: impl FnOnce(&Self, ProjectId, &mut Batch) -> Result<()>,
    ) -> Result<ProjectId> {
        let legacy = self
            .hidden_legacy_project
            .as_ref()
            .filter(|p| p.name == name);
        let id = legacy.map_or_else(ProjectId::new, |p| p.id);
        let item = ProjectInfo {
            id,
            name: name.into(),
        };
        let mut batch = Batch::default();
        if legacy.is_some() {
            batch.put(
                Table::Session,
                &self.workspace_key(),
                ADOPTED_LEGACY_PROJECT,
                &id,
            )?;
        } else {
            batch.put(
                Table::Project,
                &self.workspace_key(),
                &id.to_string(),
                &item,
            )?;
        }
        initialize(self, id, &mut batch)?;
        self.store.put_batch(batch)?;
        if legacy.is_some() {
            self.hidden_legacy_project = None;
        }
        self.projects.push(item);
        Ok(id)
    }
    /// Revoke pending actions on scope change. All outbound events target the selected project only.
    pub fn change_project(&mut self, id: ProjectId) {
        if self.project_id == id {
            return;
        }
        let Some(project) = self
            .projects
            .iter()
            .find(|p| p.id == id && id != NO_PROJECT)
            .cloned()
        else {
            self.status(tr!(
                "This project is not in the current workspace",
                "课题不在当前工作区"
            ));
            return;
        };
        let evidence = self
            .store
            .list(Table::Evidence, &format!("{}/{id}", self.workspace_id));
        let evidence = match evidence {
            Ok(v) => v,
            Err(e) => {
                self.status(e.to_string());
                return;
            }
        };
        if let Err(e) = self
            .store
            .put(Table::Session, &self.workspace_key(), "project", &id)
        {
            self.status(e.to_string());
            return;
        }
        self.gate.revoke_pending();
        self.reset_project_state();
        self.project_id = id;
        self.project_name = project.name;
        self.evidence = evidence;
    }

    /// Return to the workspace library once the cleared selection is durable.
    pub fn leave_project(&mut self) {
        self.leave_project_after(|store, scope| {
            store.put(Table::Session, scope, "project", &NO_PROJECT)
        });
    }

    fn leave_project_after(&mut self, persist: impl FnOnce(&Store, &str) -> Result<()>) {
        if self.project_id == NO_PROJECT {
            self.section = Section::Library;
            return;
        }
        self.gate.revoke_pending();
        if let Err(error) = persist(&self.store, &self.workspace_key()) {
            self.status(trf!(
                "Could not leave the current project: {error}",
                "未能退出当前课题：{error}"
            ));
            return;
        }
        self.reset_project_state();
        self.project_id = NO_PROJECT;
        self.project_name.clear();
        self.evidence.clear();
        self.section = Section::Library;
    }

    fn reset_project_state(&mut self) {
        self.queue.clear();
        self.note_catalog = None;
        self.focus = Default::default();
        self.library_focus = Default::default();
        self.project_home = None;
        self.paired = None;
        self.project_roots.clear();
        self.project_roots_ready = false;
        self.status_line.clear();
        self.emit(Intent::Changed);
    }

    /// Save evidence to the active project, replacing only the same stable ID.
    pub fn remember(&mut self, evidence: Evidence) {
        if !self.has_project() {
            self.status(tr!(
                "Select a project before saving evidence",
                "请先选择课题，再保存证据"
            ));
            return;
        }
        if let Err(e) = self.store.put(
            Table::Evidence,
            &self.key(),
            &evidence.id.to_string(),
            &evidence,
        ) {
            self.status(e.to_string());
            return;
        }
        if let Some(current) = self.evidence.iter_mut().find(|e| e.id == evidence.id) {
            *current = evidence;
        } else {
            self.evidence.push(evidence);
        }
    }
    pub fn open_source(&mut self, source: Source) {
        let intent = match source {
            Source::Pdf { sha, page, boxes } => {
                let archived = self.store.object_path(sha);
                let registered = self
                    .papers
                    .iter()
                    .find(|p| p.sha == Some(sha))
                    .and_then(|p| p.pdf.clone());
                let Some(path) = archived.is_file().then_some(archived).or(registered) else {
                    self.status(tr!(
                        "PDF version not found. Check the original in Library.",
                        "找不到此 PDF 版本，请在文献库核对原件"
                    ));
                    return;
                };
                Intent::OpenPdf {
                    path,
                    sha: Some(sha),
                    page: Some(page),
                    boxes,
                }
            }
            Source::Text { file, sha, lines }
                if self.has_project() || file.root == self.vault_id =>
            {
                Intent::JumpText { file, sha, lines }
            }
            Source::Run {
                id,
                stream,
                sha,
                lines,
            } if self.has_project() => Intent::JumpRun {
                id,
                stream,
                sha,
                lines,
            },
            Source::Text { .. } | Source::Run { .. } => {
                self.status(tr!(
                    "Select a project before opening this source",
                    "请先选择课题，再打开此出处"
                ));
                return;
            }
        };
        self.emit(intent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_leave_keeps_the_project_but_revokes_its_unused_approval() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-leave-").tempdir()?;
        let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
        let project = cx.add_project("正在研究".into());
        cx.change_project(project);
        cx.section = Section::Projects;
        let file = FileRef {
            root: cx.vault_id,
            path: RelPath::new("研究想法/计划.md")?,
        };
        let pending = cx.gate.stage(
            cx.scope(),
            Effect::Save(Change {
                file,
                before: None,
                after: "new".into(),
            }),
        );
        cx.leave_project_after(|_, _| {
            Err(DeskError::Unavailable("synthetic commit failure".into()))
        });
        assert_eq!(cx.project_id, project);
        assert_eq!(
            cx.store
                .get::<ProjectId>(Table::Session, &cx.workspace_key(), "project")?,
            Some(project)
        );
        assert!(matches!(cx.section, Section::Projects));
        assert!(cx.status_line.contains("synthetic commit failure"));
        assert!(cx.gate.decide(pending, Decision::Approve).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn scholars_instance_survives_vault_switch() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-scholars-").tempdir()?;
        // The vault must be a sibling of the app-data directory, never
        // nested inside it: separate non-nested roots are required.
        let mut cx = Desk::new(Store::open(&dir.path().join("data"))?, Handle::current())?;
        cx.scholars.set_local_only(!cx.scholars.local_only())?;
        let local_only = cx.scholars.local_only();
        let revision = cx.scholars.revision();
        let vault = dir.path().join("vault");
        std::fs::create_dir(&vault)?;
        cx.bind_vault(&vault)?;
        assert_eq!(cx.scholars.local_only(), local_only);
        assert_eq!(cx.scholars.revision(), revision);
        Ok(())
    }

    #[tokio::test]
    async fn center_seams_switch_removes_previous_handoff_path() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-switch-").tempdir()?;
        let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
        let other = cx.add_project("另一个课题".into());
        let path = r"C:\private-project\source.rs";
        cx.status(format!("已交接：{path}"));
        cx.change_project(cx.project_id);
        assert!(cx.status_line.contains(path));
        cx.change_project(other);
        assert_eq!(cx.project_id, other);
        assert!(!cx.status_line.contains(path));
        Ok(())
    }
}
