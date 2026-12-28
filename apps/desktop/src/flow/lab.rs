//! Scoped lab workflows. The UI only dispatches intents, renders results and decides permits.
mod form;
mod jobs;
mod trials;
pub(crate) use trials::{Campaign, MAX_SEEDS, TrialPlan, TrialReview};
pub(crate) use form::{Field, Form, Format, Mode, ProgramFields};
pub(crate) use jobs::Jobs;

use crate::desk::Desk;
use rd_core::{
    DeskError, Document, Effect, Evidence, EvidenceId, FileRef, LineSpan, PaperId, RelPath, Result,
    Revision, RootId, RunId, Scope, Source, Stream, WorkspaceId, tr, trf,
};
use rd_lab::DirectoryCommit;
use rd_lab::{
    Comparison, Entry, LogPage, Restore, Run, RunStatus, SearchHit, compare, list_entries,
    new_project, reattach, search_project, source_allowed,
};
use rd_platform::{RootKind, Roots, open_local_file, validate_local_dir};
use rd_store::{Batch, Store, Table};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Recheck project ownership, process outcome, drift, complete log digest and line bounds.
/// Use immediately before sending or citing an excerpt; this does not grant upload permission.
pub fn verify_run(store: &Store, key: &str, source: &Source) -> Result<String> {
    let Source::Run { id, .. } = source else {
        return Err(DeskError::Invalid(tr!("Not a run source", "不是运行出处").into()));
    };
    let run = store
        .get::<Run>(Table::Run, key, &id.to_string())?
        .ok_or_else(|| DeskError::Missing(tr!("This run is not linked to the current project", "本课题未关联该运行").into()))?;
    if run.status != RunStatus::Succeeded || run.exit_code != Some(0) || !run.drift.is_empty() {
        return Err(DeskError::Denied(
            tr!("The run did not succeed or its conditions changed. It cannot serve as measured evidence.", "运行未正常结束或条件已变化，不能作为实测证据").into(),
        ));
    }
    run.excerpt(&store.root().join("runs"), source)
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub id: RootId,
    pub path: PathBuf,
    // Retain older paper links on reattachment; new bindings are project-only.
    #[serde(default)]
    papers: Vec<PaperId>,
    pub restored: Option<RunId>,
}

fn roots_key(workspace: WorkspaceId) -> String {
    format!("lab/{workspace}")
}

impl Binding {
    pub(crate) fn selected(path: PathBuf) -> Self {
        Self { id: RootId::new(), path, papers: vec![], restored: None }
    }

    fn identify(&mut self, store: &Store, index: &str) -> Result<String> {
        let key = form::path_key(&self.path)?;
        if let Some(id) = store.get(Table::Root, index, &key)? {
            self.id = id;
        }
        Ok(key)
    }

    fn stage(&self, batch: &mut Batch, index: &str, key: &str, project: &str) -> Result<()> {
        batch.put(Table::Root, index, key, &self.id)?;
        batch.put(Table::Root, project, &self.id.to_string(), self)
    }

    pub fn title(&self) -> &str {
        self.path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(tr!("Code", "工程"))
    }
}

/// Stage only the explicit folder for a new project. Normal lab loading registers it on switch.
pub(crate) fn stage_folder(
    cx: &Desk,
    project: &str,
    batch: &mut Batch,
    path: &Path,
    separate: &[&Path],
) -> Result<RootId> {
    let index = roots_key(cx.workspace_id);
    let mut binding = Binding::selected(path.to_owned());
    let key = binding.identify(&cx.store, &index)?;
    cx.roots.validate_project_binding(binding.id, path, separate)?;
    binding.stage(batch, &index, &key, project)?;
    Ok(binding.id)
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Draft<D = Document, S = String> {
    pub original: D,
    pub text: S,
}

pub(crate) struct Opened {
    pub document: Document,
    pub draft: Option<Draft>,
    pub line: Option<u32>,
    pub exact: bool,
}

pub(crate) struct Session {
    pub roots: Vec<Binding>,
    pub runs: Vec<Arc<Run>>,
    pub drafts: Vec<Draft>,
    pub active: Option<RootId>,
    pub warnings: Vec<String>,
}

pub(crate) enum Approval {
    Execute {
        run: Arc<Run>,
        changes: Vec<String>,
    },
    Directory { restored: Option<RunId> },
}
pub(crate) struct Proposal {
    pub scope: Scope,
    pub effect: Effect,
    pub action: Approval,
}

pub(crate) enum Message {
    Loaded(Session),
    Chosen(Binding),
    Attached(Binding),
    Entries(RootId, Option<RelPath>, Vec<Entry>),
    Found(RootId, Vec<SearchHit>),
    Opened(Opened),
    CompareFile(FileRef, String),
    Field(RootId, Field, String),
    Preview(Proposal),
    Trials(TrialPlan),
    Running(RunId),
    Live(RunId, String),
    Finished(Arc<Run>),
    Imported(Arc<Run>, Option<Source>),
    Page(RunId, LogPage, Option<LineSpan>),
    Verified(Evidence),
    Compared(Result<Comparison>),
}

#[derive(Clone)]
pub(crate) struct Work {
    store: Store,
    roots: Roots,
    vault: Option<PathBuf>,
    key: String,
    pub scope: Scope,
}

fn draft_key(file: &FileRef) -> String {
    format!("lab/{}/{}", file.root, file.path)
}

impl Work {
    /// Snapshot a selected project's lab scope, rejecting the shared library scope.
    pub fn new(cx: &Desk) -> Result<Self> {
        if !cx.has_project() {
            return Err(DeskError::Denied(tr!("Select or create a project first", "请先选择或新建课题").into()));
        }
        Ok(Self {
            store: cx.store.clone(),
            roots: cx.roots.clone(),
            vault: cx.vault.clone(),
            key: cx.key(),
            scope: cx.scope(),
        })
    }
    fn runs(&self) -> PathBuf {
        self.store.root().join("runs")
    }
    pub fn history_path(&self, run: &Run) -> String {
        run.directory(&self.runs()).display().to_string()
    }

    pub fn load(mut self) -> Result<Message> {
        let mut roots = Vec::new();
        let mut warnings = Vec::new();
        for binding in self.store.list::<Binding>(Table::Root, &self.key)? {
            match self
                .roots
                .register(binding.id, &binding.path, RootKind::Project)
            {
                Ok(()) => roots.push(binding),
                Err(e) => warnings.push(trf!("Code folder offline: {} · {e}", "工程离线：{} · {e}", binding.path.display())),
            }
        }
        let mut history = self.store.list::<Run>(Table::Run, &self.key)?;
        for run in &mut history {
            if run.status == RunStatus::Interrupted && run.stdout.is_none() && run.linked.is_none()
            {
                match run.recover(&self.runs()) {
                    Ok(true) => self.persist(run)?,
                    Err(e) => warnings.push(trf!("Run {} needs review: {e}", "历史运行 {} 待复核：{e}", run.id)),
                    _ => (),
                }
            }
        }
        history.sort_by_key(|r| std::cmp::Reverse(r.created_ms));
        let index = self
            .store
            .get::<Vec<FileRef>>(Table::Draft, &self.key, "lab/index")?
            .unwrap_or_default();
        let mut drafts = Vec::with_capacity(index.len());
        for file in index {
            if let Some(draft) =
                self.store
                    .get::<Draft>(Table::Draft, &self.key, &draft_key(&file))?
                && draft.original.file == file
            {
                drafts.push(draft);
            }
        }
        let active = self.store.get(Table::Session, &self.key, "lab/active")?;
        Ok(Message::Loaded(Session {
            roots,
            runs: history.into_iter().map(Arc::new).collect(),
            drafts,
            active,
            warnings,
        }))
    }

    pub fn active(&self, id: RootId) -> Result<()> {
        self.store.put(Table::Session, &self.key, "lab/active", &id)
    }

    fn register(
        &mut self,
        mut binding: Binding,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Message> {
        let index = roots_key(self.scope.workspace_id);
        let key = binding.identify(&self.store, &index)?;
        if let Some(old) =
            self.store
                .get::<Binding>(Table::Root, &self.key, &binding.id.to_string())?
        {
            binding.restored = binding.restored.or(old.restored);
            binding.papers = old.papers;
        }
        // The last check before committing: once started, finish in the captured project.
        if cancel.is_some_and(tokio_util::sync::CancellationToken::is_cancelled) {
            return Err(DeskError::Cancelled);
        }
        self.roots
            .register(binding.id, &binding.path, RootKind::Project)?;
        let mut batch = Batch::default();
        binding.stage(&mut batch, &index, &key, &self.key)?;
        self.store.put_batch(batch)?;
        Ok(Message::Attached(binding))
    }

    pub fn attach(self) -> Result<Message> {
        let path = rfd::FileDialog::new()
            .set_title(tr!("Link a code folder without initializing Git", "挂接已有工程 · 不初始化 Git"))
            .pick_folder()
            .ok_or(DeskError::Cancelled)?;
        Ok(Message::Chosen(Binding::selected(validate_local_dir(&path)?)))
    }

    pub fn bind(
        mut self,
        binding: Binding,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Message> {
        self.register(binding, Some(cancel))
    }

    pub fn create(self, name: String) -> Result<Message> {
        let parent = rfd::FileDialog::new()
            .set_title(tr!("Choose a parent folder outside the vault for the new code folder", "为新工程选择库外父目录"))
            .pick_folder()
            .ok_or(DeskError::Cancelled)?;
        let plan = new_project(&parent, &name)?;
        Ok(Message::Preview(Proposal {
            scope: self.scope,
            effect: Effect::Materialize(plan),
            action: Approval::Directory { restored: None },
        }))
    }

    pub fn restore(self, run: Arc<Run>) -> Result<Message> {
        if run.linked.is_some() {
            return Err(DeskError::Denied(
                tr!("Linked external runs have no local source snapshots", "仅关联的外部历史不包含本地源码对象").into(),
            ));
        }
        let target = rfd::FileDialog::new()
            .set_title(tr!("Choose a separate empty folder for source, configuration and lockfiles", "恢复源码、配置与锁文件 · 选择独立空目录"))
            .set_can_create_directories(true)
            .pick_folder()
            .ok_or(DeskError::Cancelled)?;
        let restore = Restore {
            roots: &self.roots,
            object_path: &|sha| self.store.object_path(sha),
        };
        let plan = restore.plan_restore(&run.experiment.source_manifest, &target)?;
        Ok(Message::Preview(Proposal {
            scope: self.scope,
            effect: Effect::Materialize(plan),
            action: Approval::Directory {
                restored: Some(run.id),
            },
        }))
    }

    pub fn materialize(
        mut self,
        commit: DirectoryCommit,
        restored: Option<RunId>,
    ) -> Result<Message> {
        let permit = commit.begin()?;
        if permit.scope().project_id != self.scope.project_id
            || permit.scope().workspace_id != self.scope.workspace_id
        {
            return Err(DeskError::Denied(tr!("This action belongs to another project. Review it again.", "操作不属于当前课题，请重新确认").into()));
        }
        let Effect::Materialize(plan) = permit.effect() else {
            return Err(DeskError::Denied(tr!("This permit does not authorize folder creation", "不是目录创建许可").into()));
        };
        let path = plan.target.clone();
        let id = if restored.is_some() {
            Restore {
                roots: &self.roots,
                object_path: &|sha| self.store.object_path(sha),
            }
            .restore(permit)?
        } else {
            self.roots.materialize(permit)?
        };
        self.register(
            Binding {
                id,
                path,
                papers: vec![],
                restored,
            },
            None,
        )
    }

    pub fn expand(self, root: Binding, parent: Option<RelPath>) -> Result<Message> {
        let entries = list_entries(&root.path, parent.as_ref())?;
        Ok(Message::Entries(root.id, parent, entries))
    }

    pub fn search(self, root: Binding, query: String) -> Result<Message> {
        Ok(Message::Found(
            root.id,
            search_project(&self.roots, root.id, &root.path, &query)?,
        ))
    }

    pub fn create_file(root: RootId, name: &str) -> Result<Document> {
        let path = RelPath::new(name)?;
        if !source_allowed(&path) {
            return Err(DeskError::Denied(
                tr!("Choose a source file in the code folder, not a generated file or credentials", "请选择工程内的源码名，而非生成物或凭据").into(),
            ));
        }
        Ok(Document {
            file: FileRef { root, path },
            text: String::new(),
            revision: None,
            bom: false,
            crlf: true,
        })
    }

    pub fn open(
        self,
        file: FileRef,
        line: Option<u32>,
        exact: Option<(Revision, LineSpan)>,
    ) -> Result<Message> {
        if !source_allowed(&file.path)
            || self
                .store
                .get::<Binding>(Table::Root, &self.key, &file.root.to_string())?
                .is_none()
        {
            return Err(DeskError::Denied(tr!("The file is outside the authorized source tree for this project", "文件不在本课题的授权源码树内").into()));
        }
        let draft = self
            .store
            .get::<Draft>(Table::Draft, &self.key, &draft_key(&file))?;
        let document = match self.roots.read_text(&file) {
            Ok(d) => d,
            Err(DeskError::Io(e))
                if e.kind() == std::io::ErrorKind::NotFound && draft.is_some() =>
            {
                Self::create_file(file.root, &file.path.to_string())?
            }
            Err(e) => return Err(e),
        };
        if let Some((sha, lines)) = exact {
            if document.revision != Some(sha)
                || lines.start == 0
                || lines.end < lines.start
                || document.text.lines().nth(lines.end as usize - 1).is_none()
            {
                return Err(DeskError::Conflict(
                    tr!("The source version or line numbers changed. Check the corresponding snapshot.", "源码版本或行号已变化，请核对对应快照").into(),
                ));
            }
            if draft.as_ref().is_some_and(|d| d.text != document.text) {
                return Err(DeskError::Conflict(
                    tr!("The local draft differs from the evidence version. Resolve the draft first.", "本地草稿与证据版本不同，请先处理草稿").into(),
                ));
            }
        }
        Ok(Message::Opened(Opened {
            document,
            draft,
            line,
            exact: exact.is_some(),
        }))
    }

    pub fn draft(
        &self,
        doc: &Document,
        text: Option<&str>,
        index: &mut Vec<FileRef>,
    ) -> Result<()> {
        let key = draft_key(&doc.file);
        if let Some(text) = text {
            self.store.put(
                Table::Draft,
                &self.key,
                &key,
                &Draft {
                    original: doc,
                    text,
                },
            )?;
            if index.contains(&doc.file) {
                return Ok(());
            }
            index.push(doc.file.clone());
        } else {
            self.store.remove(Table::Draft, &self.key, &key)?;
            index.retain(|file| file != &doc.file);
        }
        self.store.put(Table::Draft, &self.key, "lab/index", index)
    }

    pub fn compare_file(self, file: FileRef, run: Arc<Run>) -> Result<Message> {
        if run.linked.is_some() || run.experiment.root_id != file.root {
            return Err(DeskError::Denied(tr!("Select a local snapshot of this code folder", "请选择此工程的本地快照").into()));
        }
        let recorded = run
            .experiment
            .source_manifest
            .files
            .iter()
            .find(|f| f.path == file.path)
            .ok_or_else(|| DeskError::Missing(tr!("This file is not in the source snapshot", "此文件不在该次源码快照中").into()))?;
        let mut bytes = Vec::new();
        open_local_file(&self.store.object_path(recorded.sha))?.read_to_end(&mut bytes)?;
        if Revision::of(&bytes) != recorded.sha {
            return Err(DeskError::Conflict(tr!("Snapshot verification failed", "快照对象校验未通过").into()));
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|_| DeskError::Invalid(tr!("Snapshot is not UTF-8", "快照不是 UTF-8").into()))?;
        Ok(Message::CompareFile(
            file,
            text.trim_start_matches('\u{feff}').replace("\r\n", "\n"),
        ))
    }

    fn allow_input(&self, path: &Path) -> Result<()> {
        let input = PathBuf::from(path.to_string_lossy().to_lowercase());
        for protected in self
            .vault
            .iter()
            .map(|p| p.as_path())
            .chain(std::iter::once(self.store.root()))
        {
            let protected = PathBuf::from(protected.to_string_lossy().to_lowercase());
            if input.starts_with(&protected) || protected.starts_with(&input) {
                return Err(DeskError::Denied(
                    tr!("Declared inputs cannot include the vault or private app data", "明示输入不能包含知识库或应用私有数据").into(),
                ));
            }
        }
        Ok(())
    }

    pub fn field(self, binding: Binding, field: Field) -> Result<Message> {
        Ok(Message::Field(
            binding.id,
            field,
            form::pick_field(&binding, field)?,
        ))
    }

    pub fn replay(self, binding: Binding, old: Arc<Run>) -> Result<Message> {
        if old.experiment.root_id != binding.id && binding.restored != Some(old.id) {
            return Err(DeskError::Denied(
                tr!("Select the original code folder or one restored from this snapshot", "请选择原工程或由此快照恢复的新工程").into(),
            ));
        }
        let run = old.replay_at(binding.id, &binding.path)?;
        self.propose(
            run,
            vec![tr!("Rerun under the same conditions · Recheck inputs, environment locks, evaluation script, tools and generated executable", "原条件重跑 · 重新核对输入、环境锁、评价脚本、工具及生成程序").into()],
        )
    }
    fn propose(self, run: Run, changes: Vec<String>) -> Result<Message> {
        let effect = run.effect(&self.runs())?;
        Ok(Message::Preview(Proposal {
            scope: run.scope(self.scope),
            effect,
            action: Approval::Execute {
                run: Arc::new(run),
                changes,
            },
        }))
    }
    fn require_repairable(&self, old: &Run) -> Result<()> {
        if self
            .store
            .list::<Run>(Table::Run, &self.key)?
            .iter()
            .any(|r| {
                r.experiment.id == old.experiment.id
                    && matches!(
                        r.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Succeeded
                    )
            })
        {
            return Err(DeskError::Conflict(
                tr!("This experiment has a successful or pending run. Create a child experiment.", "节点已有成功或未结束的运行，请新建子实验").into(),
            ));
        }
        Ok(())
    }
    pub fn persist(&self, run: &Run) -> Result<()> {
        let id = run.id.to_string();
        self.store.put(Table::Run, &self.key, &id, run)?;
        if run.linked.is_none() {
            self.store.put(
                Table::Experiment,
                &self.key,
                &run.experiment.id.to_string(),
                &run.experiment,
            )?;
        }
        if !run.observations.is_empty() {
            self.store
                .put(Table::Metric, &self.key, &id, &run.observations)?;
        }
        Ok(())
    }

    pub fn import(self, source: Option<Source>) -> Result<Message> {
        let dir = rfd::FileDialog::new()
            .set_title(tr!("Choose the run folder containing manifest.json and the original logs", "选择包含 manifest.json 和原始日志的运行目录"))
            .pick_folder()
            .ok_or(DeskError::Cancelled)?;
        let expected = match &source {
            Some(Source::Run { id, .. }) => Some(*id),
            _ => None,
        };
        let run = reattach(&dir, expected)?;
        if let Some(source) = &source {
            run.excerpt(&self.runs(), source)?;
        }
        if let Some(old) = self
            .store
            .get::<Run>(Table::Run, &self.key, &run.id.to_string())?
            && (old.linked.is_none()
                || old.stdout != run.stdout
                || old.stderr != run.stderr
                || old.artifacts != run.artifacts)
        {
            return Err(DeskError::Conflict(
                tr!("A local run has this ID or the original logs differ. Nothing was replaced.", "已有同 ID 本地运行或原始日志不一致，未替换").into(),
            ));
        }
        Ok(Message::Imported(Arc::new(run), source))
    }

    pub fn page(
        self,
        run: Arc<Run>,
        stream: Stream,
        start: u32,
        focus: Option<LineSpan>,
        expected: Option<Revision>,
    ) -> Result<Message> {
        if expected.is_some() && expected != run.digest(&stream) {
            return Err(DeskError::Conflict(tr!("The log does not match the cited version", "当前日志与出处版本不一致").into()));
        }
        let first = start.max(1);
        let page = run.read_lines(
            &self.runs(),
            &stream,
            LineSpan {
                start: first,
                end: first.saturating_add(199).max(focus.map_or(0, |s| s.end)),
            },
        )?;
        if focus.is_some_and(|lines| {
            lines.start < first
                || lines.end < lines.start
                || lines.end - first >= page.rows.len() as u32
        }) {
            return Err(DeskError::Missing(tr!("The cited lines are missing. Relink the log.", "日志缺少引证行，请重新关联").into()));
        }
        Ok(Message::Page(run.id, page, focus))
    }
    pub fn verify(self, source: Source) -> Result<Message> {
        let excerpt = verify_run(&self.store, &self.key, &source)?;
        if excerpt.trim().is_empty() {
            return Err(DeskError::Missing(tr!("The selected lines contain no verifiable text", "所选行没有可核验的正文").into()));
        }
        Ok(Message::Verified(Evidence {
            id: EvidenceId::new(),
            source,
            excerpt,
            verified: true,
        }))
    }
    pub fn compare(self, a: Vec<Arc<Run>>, b: Vec<Arc<Run>>) -> Result<Message> {
        let left: Vec<_> = a.iter().map(Arc::as_ref).collect();
        let right: Vec<_> = b.iter().map(Arc::as_ref).collect();
        let result = compare(&left, &right).and_then(|comparison| {
            for run in a.iter().chain(&b) {
                if let Some(point) = run.observations.last() {
                    run.excerpt(&self.runs(), &point.source)?;
                }
            }
            Ok(comparison)
        });
        Ok(Message::Compared(result))
    }
}
