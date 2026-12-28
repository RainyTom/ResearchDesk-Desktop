//! Project-scoped research records, single-use side effects and delivery to the active generation.
pub(crate) mod agent;
pub(crate) mod chronicle;
pub(crate) mod direction;
mod environment;
pub(crate) mod folder_defaults;
pub mod harness;
pub(crate) mod intent;
pub(crate) mod locations;
mod materials;
pub(crate) mod model;
pub(crate) mod standing;
pub(crate) mod steering;
pub(crate) mod trajectory;
pub(crate) mod trials;
pub(crate) mod versions;
pub(crate) mod warm_start;

use crate::desk::{Desk, Intent};
pub(crate) use materials::{Available, Range, SharedNote, Sources};
pub(crate) use model::{Destination, disclose, infer, prepare_harness};
use rd_core::*;
use rd_platform::Permit;
use rd_research::{
    Action, Answer, Context, Goal, NoteInput, NoteKind, ResearchEvent, ResearchTask, Stage,
    TaskState, draft_note, protect_secrets, replace_selection, replacement,
};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

pub(crate) fn pilot_context(
    store: &Store,
    key: &str,
    project: ProjectId,
) -> Result<Vec<(String, String)>> {
    chronicle::shared(store, key, project)
}

pub(crate) fn goal_label(goal: Goal) -> &'static str {
    match goal {
        Goal::Ask => tr!("Ask a question", "研究问答"),
        Goal::Compare => tr!("Compare papers", "比较文献"),
        Goal::Notes => tr!("Generate notes", "生成笔记"),
        Goal::Hypothesis => tr!("Propose a hypothesis", "提出假设"),
        Goal::Improve => tr!("Improve design", "优化方案"),
        Goal::Code => tr!("Reproduce or edit code", "复现与改代码"),
        Goal::Analyse => tr!("Analyze run", "分析运行"),
        Goal::Writing => tr!("Draft chapter", "撰写章节"),
    }
}

/// Only explicitly included files are searchable; attaching a project never grants a directory scan.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Project {
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scenario: String,
    pub metric: String,
    pub local: bool,
    pub online: bool,
    pub notes: Vec<FileRef>,
    pub roots: Vec<RootId>,
    #[serde(default, skip_serializing_if = "locations::Locations::is_empty")]
    pub locations: locations::Locations,
}

impl Project {
    pub fn check_brief(&self) -> Result<()> {
        protect_secrets(&self.scenario)?;
        protect_secrets(&self.question)?;
        protect_secrets(&self.metric)
    }
}

#[derive(Clone, Default)]
pub(crate) struct Choices {
    pub goal: Goal,
    pub query: String,
    pub term: String,
    pub evidence: Vec<Evidence>,
    pub papers: Vec<PaperId>,
    pub references: crate::flow::library::references::References,
    /// Scoped to this draft; a bibliographic mention alone never authorizes reading the PDF.
    pub search_pdfs: bool,
    pub search_notes: bool,
    pub files: Vec<Range>,
    pub pages: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Draft {
    pub input: NoteInput,
    pub sources: Vec<Evidence>,
    pub target: Option<Evidence>,
    pub origin: Option<TaskId>,
}

impl Draft {
    pub fn empty(cx: &Desk) -> Self {
        Self {
            input: NoteInput {
                vault: cx.vault_id,
                project: cx.project_name.clone(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn add(&mut self, cx: &Desk, evidence: Evidence) {
        if self
            .sources
            .iter()
            .any(|e| e.source == evidence.source && e.excerpt == evidence.excerpt)
        {
            return;
        }
        if let Source::Pdf { sha, .. } = &evidence.source {
            if let Some(p) = cx.papers.iter().find(|p| p.sha == Some(*sha)) {
                self.input.pdf_keys.insert(*sha, p.key.clone());
            }
        }
        if let Source::Text { file, .. } = &evidence.source {
            if file.root == cx.vault_id
                && let Some(s) = file.path.as_path().file_stem().and_then(|s| s.to_str())
                && !self.input.links.iter().any(|l| l == s)
            {
                self.input.links.push(s.to_owned());
            }
        }
        self.sources.push(evidence);
    }

    /// Carry only cited items, remapping tokens in a single pass so reordered sources stay correct.
    pub fn from_answer(
        cx: &Desk,
        record: &Record,
        kind: NoteKind,
        body: &str,
        criterion: &str,
    ) -> Result<Self> {
        let round = record.rounds.last().ok_or_else(stale)?;
        let answer = round
            .output
            .as_ref()
            .and_then(|o| o.answer.as_ref())
            .ok_or_else(stale)?;
        let mut draft = Self::empty(cx);
        draft.input.kind = kind;
        draft.origin = Some(record.task.id);
        let mut map = std::collections::BTreeMap::new();
        for token in &answer.sources {
            let source = round.context.get(token)?;
            draft.add(cx, source.evidence.clone());
            let index = draft
                .sources
                .iter()
                .position(|e| {
                    e.source == source.evidence.source && e.excerpt == source.evidence.excerpt
                })
                .ok_or_else(stale)?;
            map.insert(token.as_str(), format!("[S{}]", index + 1));
        }
        let re = regex::Regex::new(r"\[(S[0-9]+)\]").expect("source reference");
        let remap = |text: &str| {
            re.replace_all(text, |c: &regex::Captures<'_>| {
                map.get(&c[1])
                    .cloned()
                    .unwrap_or_else(|| "[未验证]".to_owned())
            })
            .into_owned()
        };
        draft.input.body = remap(body);
        draft.input.next_action = remap(criterion);
        if let [(key, title)] = round.context.papers.as_slice() {
            draft.input.report.title = title.clone();
            if let Some(p) = cx.papers.iter().find(|p| p.key == *key)
                && let Some(file) = &p.report
                && let Some(name) = file.path.as_path().file_stem().and_then(|n| n.to_str())
                && kind != NoteKind::Report
                && !draft.input.links.iter().any(|s| s == name)
            {
                draft.input.links.push(name.to_owned());
            }
        }
        Ok(draft)
    }

    /// Fingerprint the entire journal snapshot, including metadata, sources and edit target.
    pub fn revision(&self) -> Result<Revision> {
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, self)?;
        Ok(Revision(hash.finalize().into()))
    }

    pub fn plan(mut self, io: &Sources) -> Result<Review> {
        // Bind the unmodified editor values, not the normalized Markdown projection.
        let draft_revision = Some(self.revision()?);
        io.verify(&self.sources)?;
        if let Some(target) = self.target {
            io.verify([&target])?;
            let Source::Text { file, lines, .. } = &target.source else {
                return Err(stale());
            };
            let doc = io.editable_document(file)?;
            let change = replace_selection(&doc, *lines, &target.excerpt, &self.input.body)?;
            self.sources.push(target);
            return Ok(Review::new(&doc, change, self.sources, draft_revision));
        }
        self.input.links.retain(|s| !s.trim().is_empty());
        self.input.tags.retain(|s| !s.trim().is_empty());
        self.input.report.authors.retain(|s| !s.trim().is_empty());
        self.input
            .report
            .domain_tags
            .retain(|s| !s.trim().is_empty());
        let change = draft_note(&self.input, &self.sources)?;
        Ok(Review {
            before: String::new(),
            change,
            sources: self.sources,
            draft_revision,
            accepted: Vec::new(),
        })
    }
}

/// Store only a receipt after navigation or restart, never the local model's advice.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LocalReply {
    #[serde(skip)]
    pub answer: Option<Answer>,
}

/// Raw nonconforming output is displayed locally, without attaching action controls.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Output {
    pub answer: Option<Answer>,
    pub unchecked: Vec<String>,
    #[serde(default)]
    pub reported_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<LocalReply>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Round {
    pub goal: Goal,
    pub context: Arc<Context>,
    pub route: Option<RouteSnapshot>,
    #[serde(default)]
    pub harness: Option<harness::Provenance>,
    pub label: String,
    pub output: Option<Arc<Output>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub order: u64,
    pub task: ResearchTask,
    pub query: String,
    pub rounds: Vec<Round>,
    pub note: String,
    pub saved: Option<FileRef>,
    pub saved_excerpt: Option<Evidence>,
}

impl Record {
    pub fn new(order: u64, project: ProjectId, goal: Goal, query: String) -> Self {
        Self {
            order,
            query,
            task: ResearchTask::new(project, goal),
            rounds: vec![],
            note: String::new(),
            saved: None,
            saved_excerpt: None,
        }
    }

    pub fn saved(&mut self, doc: &Document, vault: RootId) -> Result<()> {
        self.step(ResearchEvent::Saved, format!("已保存 · {}", doc.file.path))?;
        self.saved = Some(doc.file.clone());
        if doc.file.root != vault {
            return Ok(());
        }
        let mut front = false;
        for (i, line) in doc.text.lines().enumerate() {
            if i == 0 && line.trim_end() == "---" {
                front = true;
                continue;
            }
            if front {
                if matches!(line.trim_end(), "---" | "...") {
                    front = false;
                }
                continue;
            }
            let text = line.trim();
            if text.is_empty() || text.starts_with('#') || text.starts_with("<!--") {
                continue;
            }
            let n = i as u32 + 1;
            self.saved_excerpt = Some(Evidence {
                id: EvidenceId::new(),
                verified: false,
                excerpt: line.to_owned(),
                source: Source::Text {
                    file: doc.file.clone(),
                    sha: doc.revision.ok_or_else(stale)?,
                    lines: LineSpan { start: n, end: n },
                },
            });
            break;
        }
        Ok(())
    }
    pub fn step(&mut self, event: ResearchEvent, message: impl Into<String>) -> Result<()> {
        self.task.apply(event)?;
        self.note = message.into();
        Ok(())
    }

    pub fn last(&self) -> Result<&Round> {
        self.rounds.last().ok_or_else(stale)
    }

    pub fn awaiting_import(&self) -> bool {
        self.task.stage == Stage::Inference
            && self.task.state == TaskState::Working
            && self
                .rounds
                .last()
                .is_some_and(|r| r.harness.is_some() && r.output.is_none())
    }

    pub fn current_action(&self) -> Result<&Action> {
        if self.task.stage != Stage::Proposal || self.task.state != TaskState::AwaitingUser {
            return Err(stale());
        }
        self.last()?
            .output
            .as_ref()
            .and_then(|o| o.answer.as_ref())
            .and_then(|a| a.action.as_ref())
            .ok_or_else(stale)
    }
}

/// Both model transports use Chat's advisory-only handoff. Lab owns program selection.
pub(crate) fn experiment(record: &Record) -> Result<Intent> {
    match record.current_action()? {
        action @ Action::Experiment { .. } => {
            let round = record.last()?;
            let answer = round
                .output
                .as_ref()
                .and_then(|o| o.answer.as_ref())
                .ok_or_else(stale)?;
            agent::experiment(
                &round.context,
                &answer.text,
                action,
                crate::desk::ExperimentFrom::Task(record.task.id),
            )
        }
        Action::Hypothesis {
            hypothesis,
            criterion,
        } => Ok(Intent::NewExperiment {
            protocol: None,
            from: crate::desk::ExperimentFrom::Task(record.task.id),
            hypothesis: trf!(
                "{hypothesis}\nCriterion: {criterion}",
                "{hypothesis}\n判据：{criterion}"
            ),
            program: None,
            args: Vec::new(),
        }),
        _ => Err(stale()),
    }
}
pub(crate) fn stale() -> DeskError {
    DeskError::Conflict(
        tr!(
            "The task or materials changed. Select and review them again.",
            "任务或材料已变化，请重新选择并核对"
        )
        .into(),
    )
}

/// Transient pre-approval comparison. Never persist a proposal ID or a saved permit.
pub(crate) struct Review {
    pub before: String,
    pub change: Change,
    pub sources: Vec<Evidence>,
    /// Direct suggestions have no claim on an editor draft, even within the same task.
    pub draft_revision: Option<Revision>,
    pub accepted: Vec<bool>,
}

impl Review {
    fn new(
        doc: &Document,
        change: Change,
        sources: Vec<Evidence>,
        draft_revision: Option<Revision>,
    ) -> Self {
        Self {
            before: doc.change(&doc.text).after,
            change,
            sources,
            draft_revision,
            accepted: vec![],
        }
    }

    pub fn suggestion(
        io: &Sources,
        record: &Record,
        keys: &std::collections::BTreeMap<Revision, String>,
    ) -> Result<Self> {
        let context = &record.last()?.context;
        let action = record.current_action()?;
        let token = match action {
            Action::Replace { file, .. } => file,
            Action::Draft { chapter, .. } => chapter,
            _ => return Err(stale()),
        };
        let item = context.get(token)?;
        let Source::Text { file, .. } = &item.evidence.source else {
            return Err(stale());
        };
        io.verify(context.items.iter().map(|s| &s.evidence))?;
        io.verify_derived(context)?;
        let doc = io.editable_document(file)?;
        let change = if item.is_chapter() {
            let answer = record
                .last()?
                .output
                .as_ref()
                .and_then(|o| o.answer.as_ref())
                .ok_or_else(stale)?;
            rd_research::chapter_change(&doc, context, answer, keys)?
        } else {
            replacement(&doc, context, action)?
        };
        Ok(Self::new(
            &doc,
            change,
            context.items.iter().map(|s| s.evidence.clone()).collect(),
            None,
        ))
    }
}

/// Freeze source revisions into the platform scope, rejecting conflicting versions of one file.
pub(crate) fn scope<'a>(
    cx: &Desk,
    id: TaskId,
    evidence: impl IntoIterator<Item = &'a Evidence>,
) -> Result<Scope> {
    let mut scope = cx.scope();
    scope.task_id = id;
    for e in evidence {
        if let Source::Text { file, sha, .. } = &e.source {
            if let Some((_, existing)) = scope.revisions.iter().find(|(f, _)| f == file) {
                if existing != sha {
                    return Err(stale());
                }
            } else {
                scope.revisions.push((file.clone(), *sha));
            }
        }
    }
    Ok(scope)
}

pub(crate) fn save(
    io: Sources,
    permit: Permit,
    evidence: Vec<Evidence>,
    draft_revision: Option<Revision>,
    cancel: CancellationToken,
) -> Result<Event> {
    if permit.scope().project_id != io.project {
        return Err(stale());
    }
    let _pins = io.verify(&evidence)?;
    if cancel.is_cancelled() {
        return Err(DeskError::Cancelled);
    }
    Ok(Event::Saved(io.roots.save(permit)?, draft_revision))
}

#[derive(Default)]
pub(crate) struct Board {
    pub prefs: Project,
    pub records: Vec<Record>,
    pub draft: Draft,
}

impl Board {
    pub fn find(&self, id: TaskId) -> Result<&Record> {
        self.records
            .iter()
            .find(|r| r.task.id == id)
            .ok_or_else(stale)
    }

    fn load(store: &Store, key: &str, project: ProjectId, initial: Draft) -> Result<Self> {
        let prefs = store
            .get(Table::Session, key, "research")?
            .unwrap_or_default();
        let draft: Draft = store.get(Table::Draft, key, "research")?.unwrap_or(initial);
        let scope = format!("{key}/research");
        let mut records = store.list::<Record>(Table::Task, &scope)?;
        for r in &mut records {
            if r.task.project_id != project
                || r.rounds
                    .iter()
                    .any(|round| round.context.project_id != project)
            {
                return Err(stale());
            }
            // An opened console has no pending effect to replay. Keep its manual return link.
            if (matches!(r.task.state, TaskState::Working | TaskState::Ready)
                && !r.awaiting_import())
                || (r.task.state == TaskState::AwaitingUser
                    && matches!(r.task.stage, Stage::Disclosure | Stage::Change))
            {
                r.step(
                    ResearchEvent::Interrupted,
                    "已中断，旧批准失效。请从材料选择重新开始。",
                )?;
                store.put(Table::Task, &scope, &r.task.id.to_string(), r)?;
            }
        }
        records.sort_by_key(|r| r.order);
        Ok(Self {
            prefs,
            records,
            draft,
        })
    }
}

/// Persisted messages are serialized in one FIFO across project switches, including A→B→A.
pub(crate) enum Persist {
    Load(ProjectId, Box<Draft>),
    Task(Record, Vec<std::fs::File>),
    SaveReceipt(Record, oneshot::Sender<Result<Record>>),
    Draft(Box<Draft>),
    Project(Project),
    Documents(Box<chronicle::Request>),
}

type Receipt = (u64, Result<Option<Board>>);

pub(crate) struct Journal {
    tx: mpsc::Sender<(u64, String, Persist)>,
    rx: mpsc::Receiver<Receipt>,
}

impl Journal {
    pub fn start(cx: &Desk, ctx: &egui::Context) -> Self {
        let store = cx.store.clone();
        let ctx = ctx.clone();
        let (tx, mut inbox) = mpsc::channel::<(u64, String, Persist)>(32);
        let (out, rx) = mpsc::channel(8);
        cx.runtime.spawn_blocking(move || {
            while let Some((generation, key, cmd)) = inbox.blocking_recv() {
                let write_task = |record: &Record| {
                    store.put(
                        Table::Task,
                        &format!("{key}/research"),
                        &record.task.id.to_string(),
                        record,
                    )
                };
                let result = match cmd {
                    Persist::Load(project, initial) => {
                        Board::load(&store, &key, project, *initial).map(Some)
                    }
                    Persist::Documents(request) => {
                        let result = chronicle::execute(&store, &key, request.op);
                        let _ = request.ack.send(result);
                        ctx.request_repaint();
                        continue;
                    }
                    Persist::Task(record, _pins) => write_task(&record).map(|_| None),
                    Persist::SaveReceipt(record, ack) => {
                        let result = write_task(&record).map(|_| record);
                        let _ = ack.send(result);
                        ctx.request_repaint();
                        continue;
                    }
                    Persist::Draft(draft) => store
                        .put(Table::Draft, &key, "research", &draft)
                        .map(|_| None),
                    Persist::Project(prefs) => prefs
                        .check_brief()
                        .and_then(|_| store.put(Table::Session, &key, "research", &prefs))
                        .map(|_| None),
                };
                if !matches!(result, Ok(None)) {
                    let _ = out.blocking_send((generation, result));
                    ctx.request_repaint();
                }
            }
        });
        Self { tx, rx }
    }

    pub fn push(&self, generation: u64, key: String, command: Persist) -> Result<()> {
        self.tx.try_send((generation, key, command)).map_err(|_| {
            DeskError::Unavailable(
                tr!(
                    "The project queue is busy. Changes were not saved. Try again.",
                    "课题记录队列繁忙，本次更改尚未保存，请重试"
                )
                .into(),
            )
        })
    }

    pub fn next(&mut self) -> Option<Receipt> {
        self.rx.try_recv().ok()
    }
}

pub(crate) fn create_project(cx: &mut Desk, name: &str, prefs: &Project) -> Result<ProjectId> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(DeskError::Invalid(
            tr!("Enter a project name.", "请填写课题名称").into(),
        ));
    }
    let name = name.trim();
    protect_secrets(name)?;
    prefs.check_brief()?;
    if cx.projects.iter().any(|p| p.name == name) {
        return Err(DeskError::Conflict(
            tr!(
                "A project with this name exists. Open it or choose a different name.",
                "已有同名课题，请切换到该课题或换一个名称"
            )
            .into(),
        ));
    }
    // A new scope never inherits notes or research material grants from the previous board.
    let initial = Project {
        question: prefs.question.trim().to_owned(),
        scenario: prefs.scenario.trim().to_owned(),
        metric: prefs.metric.trim().to_owned(),
        local: prefs.local,
        online: prefs.online,
        locations: prefs.locations.checked(cx)?,
        ..Default::default()
    };
    cx.publish_project(name, |cx, id, batch| {
        let scope = format!("{}/{id}", cx.workspace_id);
        batch.put(Table::Session, &scope, "research", &initial)?;
        initial.locations.stage(cx, &scope, batch)
    })
}

/// Only the selected project and the latest generation retain a receiver. A dropped job is cancelled.
pub(crate) enum Event {
    Notes(Vec<Available>),
    Shared,
    SharedPreview(Document),
    Picked(Range),
    Editing(Evidence),
    Collected(Context),
    Disclosure(environment::Review),
    LocalPreview(Box<model::LocalInference>),
    HarnessPreview(Box<harness::Plan>),
    HarnessOpened(harness::Provenance),
    CopyPreview(harness::Preview),
    Clipboard(harness::Delivery<String>),
    HarnessReply(harness::Delivery<harness::Imported>),
    Answered(Output),
    LabReady,
    Review(Review),
    Saved(Document, Option<Revision>),
}

pub(crate) struct Job {
    pub task: Option<TaskId>,
    pub progress: watch::Receiver<(usize, usize)>,
    cancel: CancellationToken,
    result: oneshot::Receiver<Result<Event>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Job {
    pub fn start<F, Fut>(ctx: &egui::Context, cx: &Desk, task: Option<TaskId>, f: F) -> Self
    where
        F: FnOnce(CancellationToken, watch::Sender<(usize, usize)>) -> Fut,
        Fut: Future<Output = Result<Event>> + Send + 'static,
    {
        let cancel = CancellationToken::new();
        let (tx, result) = oneshot::channel();
        let (watch, progress) = watch::channel((0, 0));
        let ctx = ctx.clone();
        let future = f(cancel.clone(), watch);
        cx.runtime.spawn(async move {
            let _ = tx.send(future.await);
            ctx.request_repaint();
        });
        Self {
            task,
            cancel,
            result,
            progress,
        }
    }

    pub fn blocking(
        ctx: &egui::Context,
        cx: &Desk,
        task: Option<TaskId>,
        f: impl FnOnce() -> Result<Event> + Send + 'static,
    ) -> Self {
        Self::start(ctx, cx, task, move |cancel, _| async move {
            tokio::task::spawn_blocking(move || {
                if cancel.is_cancelled() {
                    return Err(DeskError::Cancelled);
                }
                f()
            })
            .await
            .map_err(|_| stale())?
        })
    }

    pub fn local(
        ctx: &egui::Context,
        cx: &Desk,
        task: Option<TaskId>,
        f: impl FnOnce(Sources, CancellationToken) -> Result<Event> + Send + 'static,
    ) -> Self {
        let sources = Sources::from_desk(cx);
        Self::start(ctx, cx, task, move |cancel, _| async move {
            tokio::task::spawn_blocking(move || f(sources, cancel))
                .await
                .map_err(|_| stale())?
        })
    }

    pub fn poll(&mut self) -> Option<Result<Event>> {
        match self.result.try_recv() {
            Ok(out) => Some(out),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Err(DeskError::Unavailable(
                tr!(
                    "Research task interrupted. Try again.",
                    "研究任务已中断，请重新尝试"
                )
                .into(),
            ))),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    #[test]
    fn research_experiment_keeps_absolute_executable_advisory_only() -> Result<()> {
        let project = ProjectId::new();
        let context = rd_research::build_context(project, &[], "Plan")?;
        let candidate = r"C:\Tools\candidate.exe";
        let raw = serde_json::json!({
            "text": "Compare runs", "sources": [],
            "action": {
                "type": "experiment", "parent": null, "variable": "k",
                "program": candidate, "argv": ["--label", "two words"]
            }
        });
        let answer = rd_research::parse_reply(&context, &raw.to_string())?;
        let mut record = Record::new(1, project, Goal::Hypothesis, context.query.clone());
        for step in [
            ResearchEvent::Prepared,
            ResearchEvent::Approve,
            ResearchEvent::Response { proposed: true },
        ] {
            record.task.apply(step)?;
        }
        record.rounds.push(Round {
            goal: Goal::Hypothesis,
            context: Arc::new(context),
            route: None,
            harness: None,
            label: String::new(),
            output: Some(Arc::new(Output {
                answer: Some(answer),
                ..Default::default()
            })),
        });
        let Intent::NewExperiment {
            hypothesis,
            program,
            args,
            from,
            ..
        } = experiment(&record)?
        else {
            panic!("expected an experiment draft");
        };
        assert!(program.is_none());
        assert!(matches!(from,crate::desk::ExperimentFrom::Task(id) if id == record.task.id));
        assert!(hypothesis.contains(candidate));
        assert_eq!(args, ["--label", "two words"]);
        Ok(())
    }

    pub(crate) async fn finish(job: &mut Job) -> Result<Event> {
        (&mut job.result).await.expect("research worker dropped")
    }

    pub(crate) async fn loaded(journal: &mut Journal) -> Result<Board> {
        let (_, receipt) = journal.rx.recv().await.expect("journal dropped");
        receipt?.ok_or_else(stale)
    }
}
