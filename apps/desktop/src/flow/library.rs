//! Workspace-scoped background services. The GUI exchanges values; it never scans files or issues HTTP.
pub(crate) mod assistant;
pub(crate) mod bibliography;
mod index;
mod ingest;
pub(crate) mod lookup;
pub(crate) mod noted;
pub(crate) mod passages;
pub(crate) mod recovery;
pub(crate) mod references;
pub(crate) mod relations;
pub(crate) mod selection;

use crate::desk::{Desk, PaperInfo};
use egui::Context;
use rd_core::{
    Change, DeskError, Document, DocumentId, FileRef, LineSpan, PaperId, ProjectId, Result,
    Revision, RootId,
};
use rd_library::{Candidate, Catalog, Field, Hit, ImportChoice, LibraryQuery, ReadState};
use rd_platform::Roots;
use rd_store::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

pub(crate) use ingest::{
    Batch, Input, Intake, Origin, discover_query, run as run_discovery_intake,
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Layout {
    List,
    #[default]
    Table,
    Preview,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Preferences {
    pub layout: Layout,
    #[serde(default)]
    pub columns: Option<Vec<rd_library::Order>>,
    pub query: LibraryQuery,
    pub saved: BTreeMap<String, LibraryQuery>,
    pub current: Option<PaperId>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Draft {
    pub id: DocumentId,
    pub base: Document,
    pub text: String,
    pub cursor: (usize, usize),
}

pub(crate) struct Opened {
    pub id: DocumentId,
    pub requested: FileRef,
    pub offline: bool,
    pub doc: Document,
    pub jump: Option<LineSpan>,
    pub draft: Option<Draft>,
    pub compare: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Progress {
    pub indexed: usize,
    pub total: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum GroupKind {
    Category,
    Tag,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct LibraryGroups {
    pub categories: Vec<String>,
    pub tags: Vec<String>,
}

pub(crate) struct Snapshot {
    pub catalog: Arc<Catalog>,
    pub relations: Arc<relations::Index>,
    pub groups: Arc<LibraryGroups>,
    pub display_titles: Arc<HashMap<PaperId, String>>,
    pub papers: Vec<PaperInfo>,
    pub lookup: lookup::Lookup,
    pub versions: HashMap<Revision, PathBuf>,
    pub issues: Vec<String>,
    pub progress: HashMap<Revision, Progress>,
    pub index: Vec<(Revision, PathBuf)>,
    pub preferences: Option<Preferences>,
    pub renamed: Vec<(FileRef, FileRef, Revision)>,
    pub new_drafts: Vec<Draft>,
    pub discovered_projects: Vec<String>,
    pub has_unassigned: bool,
    pub evidence_index: Arc<std::sync::RwLock<rd_library::EvidenceIndex>>,
    pub index_stats: rd_library::IndexStats,
}

pub(crate) struct Results {
    pub query: LibraryQuery,
    pub hits: Vec<Hit>,
    pub notes: HashMap<DocumentId, String>,
    pub stale_notes: bool,
    pub reasons: HashMap<PaperId, String>,
    pub capped: bool,
    pub weak: bool,
}

pub(crate) enum Event {
    Snapshot(Snapshot),
    RefreshFailed(DeskError),
    Results(Results),
    Opened(Opened),
    Proposal(Change),
    Batch(Batch),
    Indexed(Revision, Progress),
    Ask(String, Vec<rd_core::Evidence>),
    Remember(rd_core::Evidence),
    Thumbnail(Revision, Result<egui::ColorImage>),
}

pub(crate) enum Organize {
    Link,
    Note(String),
    Version(Revision),
}

pub(crate) struct Edit {
    pub id: PaperId,
    pub before: Candidate,
    pub after: Candidate,
    pub status: ReadState,
    pub previous_status: ReadState,
    pub tags: Option<(Vec<String>, Vec<String>)>,
    pub report: Option<(FileRef, Revision)>,
}

pub(crate) struct MetadataPatch {
    pub id: PaperId,
    pub before: Candidate,
    pub item: Candidate,
    pub fields: Vec<Field>,
}

/// A reviewed paper and its original memberships. Only the final two lists are additions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupPatch {
    pub id: PaperId,
    pub before: Candidate,
    pub previous_categories: Vec<String>,
    pub previous_tags: Vec<String>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
}

pub(crate) enum Command {
    Refresh,
    Search(LibraryQuery),
    Preferences(Preferences),
    Projects(Vec<(String, ProjectId)>),
    Open {
        file: FileRef,
        jump: Option<(Revision, LineSpan)>,
        compare: bool,
    },
    Draft(Draft),
    Discard(DocumentId),
    IndexPage {
        sha: Revision,
        page: u32,
        original: String,
        translation: Option<String>,
    },
    Organize(Vec<PaperId>, Organize),
    Group(GroupKind, String, Vec<PaperId>, bool),
    ApplyGroups(Vec<GroupPatch>),
    Quote {
        file: FileRef,
        revision: Revision,
        range: std::ops::Range<usize>,
        ask: bool,
    },
    Thumbnail(Revision),
    Edit(Edit),
    Enrich(Vec<MetadataPatch>),
    Import {
        input: Input,
        choice: ImportChoice,
        fields: Vec<Field>,
    },
}

/// The legacy projection mixed editable reader layouts into PDF originals. Rebuild all
/// search rows and native page progress together, without moving durable catalog records.
pub(super) fn search_scope(library: &str) -> String {
    format!("{library}/search-v2")
}

/// Private FTS partition for ordinary Markdown, separate from global publications and translated pages.
pub(crate) fn project_note_search_scope(project: &str) -> String {
    format!("{project}/library-notes")
}

/// Freeze the current library partition before handing a read-only scan to a worker.
pub(crate) fn reference_scan(
    cx: &Desk,
    book: Arc<Catalog>,
) -> impl FnOnce(&tokio_util::sync::CancellationToken) -> rd_core::Result<Vec<bibliography::Reference>>
+ use<> {
    let store = cx.store.clone();
    let scope = search_scope(&library_key(cx));
    move |cancel| bibliography::scan(&store, &scope, &book, cancel)
}

fn library_key(cx: &Desk) -> String {
    format!("{}/library", cx.workspace_key())
}

struct Binding {
    store: Store,
    roots: Roots,
    root: RootId,
    vault: Option<PathBuf>,
    workspace: String,
    search_scope: String,
    project: String,
    project_name: Option<String>,
    project_id: ProjectId,
    projects: HashMap<String, ProjectId>,
}

impl Binding {
    fn new(cx: &Desk) -> Self {
        let workspace = library_key(cx);
        Self {
            store: cx.store.clone(),
            roots: cx.roots.clone(),
            root: cx.vault_id,
            vault: cx.vault.clone(),
            search_scope: search_scope(&workspace),
            workspace,
            project: cx.key(),
            project_name: cx.has_project().then(|| cx.project_name.clone()),
            project_id: cx.project_id,
            projects: cx.projects.iter().map(|p| (p.name.clone(), p.id)).collect(),
        }
    }
}

type Report = Result<Event>;

struct Worker {
    commands: mpsc::Sender<Command>,
    reports: mpsc::Receiver<Report>,
    delivery: mpsc::Sender<Report>,
    changed: Arc<AtomicBool>,
}

impl Worker {
    fn start(cx: &Desk, ctx: &Context, lock: Arc<std::sync::Mutex<()>>) -> Self {
        let (commands, mut inbox) = mpsc::channel(64);
        let (delivery, reports) = mpsc::channel(32);
        let out = delivery.clone();
        let changed = Arc::new(AtomicBool::new(false));
        let changed_flag = changed.clone();
        let ctx = ctx.clone();
        let binding = Binding::new(cx);
        // Each binding owns both channel ends. Dropping the receiver revokes deliveries from all old jobs.
        cx.runtime.spawn_blocking(move || {
            let wake = ctx.clone();
            let mut service = index::Service::new(binding, move || {
                changed_flag.store(true, Ordering::Release);
                wake.request_repaint();
            });
            while let Some(command) = inbox.blocking_recv() {
                ctx.request_repaint();
                let survives_detach = matches!(
                    command,
                    Command::Draft(_) | Command::Discard(_) | Command::Preferences(_)
                );
                if !survives_detach && out.is_closed() {
                    continue;
                }
                let refresh = matches!(command, Command::Refresh);
                let result = match lock.lock() {
                    // The old receiver may have been dropped while this command waited.
                    Ok(_guard) if survives_detach || !out.is_closed() => service.apply(command),
                    Ok(_) => continue,
                    Err(_) => Err(DeskError::Unavailable(
                        rd_core::tr!(
                            "Library indexing stopped. Reopen the workspace.",
                            "文献索引已停止，请重新打开工作区"
                        )
                        .into(),
                    )),
                };
                let result = match result {
                    Ok(Some(event)) => Ok(event),
                    Ok(None) => continue,
                    Err(e) if refresh => Ok(Event::RefreshFailed(e)),
                    Err(e) => Err(e),
                };
                let _ = out.blocking_send(result);
                ctx.request_repaint();
            }
        });
        Self {
            commands,
            reports,
            delivery,
            changed,
        }
    }
}

/// A fresh channel pair per context is the generation boundary, even for A → B → A switches.
#[derive(Default)]
pub(crate) struct Flow {
    worker: Option<Worker>,
    queue: VecDeque<Command>,
    intake: VecDeque<Intake>,
    scope: String,
    debounce: Option<Instant>,
    lock: Arc<std::sync::Mutex<()>>,
}

impl Flow {
    pub fn reset(&mut self, cx: &Desk) {
        self.worker = None;
        self.queue.clear();
        self.intake.clear();
        self.debounce = None;
        self.scope = cx.key();
        self.send(Command::Refresh);
    }

    pub fn send(&mut self, command: Command) {
        if let Command::Discard(id) = command {
            self.queue
                .retain(|c| !matches!(c, Command::Draft(d) if d.id == id));
            if let Some(worker) = &self.worker
                && worker.commands.try_send(Command::Discard(id)).is_ok()
            {
                return;
            }
            self.queue.push_back(Command::Discard(id));
            return;
        }
        match &command {
            Command::Refresh if self.queue.iter().any(|c| matches!(c, Command::Refresh)) => return,
            Command::Search(_) => self.queue.retain(|c| !matches!(c, Command::Search(_))),
            Command::Preferences(_) => self.queue.retain(|c| !matches!(c, Command::Preferences(_))),
            _ => (),
        }
        self.queue.push_back(command);
    }

    pub fn intake(&mut self, action: Intake) {
        self.intake.push_back(action);
    }

    pub fn poll(&mut self, ctx: &Context, cx: &Desk) -> Vec<Report> {
        if self.scope != cx.key() {
            self.reset(cx);
        }
        let worker = self
            .worker
            .get_or_insert_with(|| Worker::start(cx, ctx, self.lock.clone()));
        let mut reports = Vec::new();
        while let Ok(report) = worker.reports.try_recv() {
            reports.push(report);
        }
        if worker.changed.swap(false, Ordering::AcqRel) {
            self.debounce = Some(Instant::now() + Duration::from_millis(400));
        }
        if let Some(at) = self.debounce {
            if at <= Instant::now() {
                self.debounce = None;
                if !self.queue.iter().any(|c| matches!(c, Command::Refresh)) {
                    self.queue.push_back(Command::Refresh);
                }
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
            }
        }
        while let Some(command) = self.queue.pop_front() {
            match worker.commands.try_send(command) {
                Ok(()) => (),
                Err(mpsc::error::TrySendError::Full(command)) => {
                    self.queue.push_front(command);
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    reports.push(Err(DeskError::Unavailable(
                        rd_core::tr!(
                            "The library service stopped. Reopen the workspace.",
                            "文献后台服务中断，请重新打开工作区"
                        )
                        .into(),
                    )));
                    break;
                }
            }
        }
        while let Some(action) = self.intake.pop_front() {
            let out = worker.delivery.clone();
            let ctx = ctx.clone();
            cx.runtime.spawn_blocking(move || {
                if out.is_closed() {
                    return;
                }
                let report = ingest::run(action).map(Event::Batch);
                let _ = out.blocking_send(report);
                ctx.request_repaint();
            });
        }
        reports
    }

    pub fn needs_poll(&self) -> bool {
        !self.queue.is_empty() || !self.intake.is_empty()
    }
}
