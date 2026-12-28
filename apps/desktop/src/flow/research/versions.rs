//! Append-only plan history. A folder link is a label and a path, never a filesystem grant.
pub(crate) mod papers;
use super::{locations::Locations, Project};
use crate::desk::Desk;
use rd_core::{tr, trf, DeskError, ProjectId, RelPath, Result, Revision, RunId};
use rd_lab::RunStatus;
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use time::OffsetDateTime;
use tokio::sync::oneshot;
use uuid::Uuid;

const RECORD: &str = "research-versions-v1";
// A write can outlive its originating panel during an A → B → A switch.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Cheap invalidation signal for the one active desktop; no database polling.
pub(crate) fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

pub(crate) const MESSAGE_LIMIT: usize = 120;
pub(crate) const NOTE_LIMIT: usize = 2_000;

/// Author's recorded assessment, independent of execution, evidence checks and adoption.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Outcome {
    #[default]
    Undecided,
    Succeeded,
    Failed,
}

impl Outcome {
    fn undecided(&self) -> bool {
        *self == Self::Undecided
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Status {
    // Keep the v1 wire name for the project's own initial solution.
    Baseline,
    Proposed,
    Exploring,
    DeadEnd,
    Combined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Folder {
    Root,
    Code,
    Writing,
    Baselines,
    Datasets,
    Results,
    Plots,
}

impl Folder {
    pub const ALL: [Self; 7] = [
        Self::Root,
        Self::Code,
        Self::Writing,
        Self::Baselines,
        Self::Datasets,
        Self::Results,
        Self::Plots,
    ];

    pub fn path(self, locations: &Locations) -> &Path {
        match self {
            Self::Root => &locations.root,
            Self::Code => &locations.code,
            Self::Writing => &locations.writing,
            Self::Baselines => &locations.baselines,
            Self::Datasets => &locations.datasets,
            Self::Results => &locations.results,
            Self::Plots => &locations.plots,
        }
    }
}

// Project just the references needed from Table::Run; never retain argv, env or source manifests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Origin {
    project_id: ProjectId,
    hypothesis: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RunLink {
    pub id: RunId,
    experiment: Origin,
    created_ms: u64,
    pub status: RunStatus,
    pub stdout: Option<Revision>,
    pub stderr: Option<Revision>,
    pub artifacts: BTreeMap<RelPath, Revision>,
}

impl RunLink {
    pub fn title(&self) -> &str {
        &self.experiment.hypothesis
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Plan {
    // Match a late save after a project switch. Never persist or replay the request itself.
    #[serde(skip)]
    pub(crate) submitted: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<Uuid>,
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub motivation: String,
    #[serde(default, skip_serializing_if = "Outcome::undecided")]
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub status: Status,
    pub parents: Vec<Uuid>,
    pub folders: BTreeMap<Folder, PathBuf>,
    pub run: Option<Arc<RunLink>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub papers: Vec<papers::PaperLink>,
}

impl Plan {
    /// A recorded run need not have succeeded; an adopted version must not rely on a failed run.
    pub(crate) fn can_adopt(&self) -> bool {
        self.status != Status::DeadEnd
            && self.outcome != Outcome::Failed
            && self
                .run
                .as_ref()
                .is_none_or(|run| run.status == RunStatus::Succeeded)
    }

    pub fn new(status: Status, parents: Vec<Uuid>) -> Self {
        Self {
            submitted: None,
            message: String::new(),
            document: None,
            motivation: String::new(),
            outcome: Outcome::Undecided,
            reason: String::new(),
            status,
            parents,
            folders: BTreeMap::new(),
            run: None,
            papers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Commit {
    pub id: Uuid,
    pub unix_seconds: i64,
    pub plan: Plan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct History {
    key: String,
    nodes: Vec<Commit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adopted: Option<Uuid>,
}

impl History {
    pub fn nodes(&self) -> &[Commit] {
        &self.nodes
    }

    /// The persisted choice is an immutable commit ID, never a display index or latest revision.
    pub(crate) fn adopted_index(&self) -> Option<usize> {
        let id = self.adopted?;
        self.nodes.iter().position(|node| node.id == id)
    }

    fn candidate(&self, id: Uuid) -> Result<&Plan> {
        let node = self
            .nodes
            .iter()
            .find(|node| node.id == id)
            .ok_or_else(wrong_project)?;
        if !node.plan.can_adopt() {
            return Err(DeskError::Denied(
                tr!(
                    "Cannot adopt a dead end, a failed version or one linked to an unsuccessful run.",
                    "行不通、已判定失败或关联运行未成功的版本不能设为当前方案。"
                )
                .into(),
            ));
        }
        Ok(&node.plan)
    }

    fn validate(&self, archive: &Archive) -> Result<()> {
        if self.key != archive.key {
            return Err(wrong_project());
        }
        // Stored order is the revision order. Requiring strictly earlier parents also forbids
        // cycles (including self-edges) without recursion, even for untrusted persisted rows.
        let mut earlier = HashSet::with_capacity(self.nodes.len());
        let mut distinct = HashSet::new();
        for node in &self.nodes {
            let plan = &node.plan;
            papers::validate(&plan.papers)?;
            if plan.message.trim().is_empty()
                || plan.message.chars().any(char::is_control)
                || plan.message.chars().count() > MESSAGE_LIMIT
            {
                return Err(DeskError::Invalid(trf!(
                    "Write a one-line change summary of up to {MESSAGE_LIMIT} characters.",
                    "请用一行说明改动，最多 {MESSAGE_LIMIT} 个字符。"
                )));
            }
            if [&plan.motivation, &plan.reason]
                .into_iter()
                .any(|text| text.chars().count() > NOTE_LIMIT)
            {
                return Err(DeskError::Invalid(trf!(
                    "Limit motivation and outcome notes to {NOTE_LIMIT} characters each.",
                    "修改动机和结果说明各限 {NOTE_LIMIT} 个字符。"
                )));
            }
            let valid_parents = match plan.status {
                Status::Baseline => earlier.is_empty() && plan.parents.is_empty(),
                Status::Combined => plan.parents.len() >= 2,
                _ => plan.parents.len() == 1,
            };
            distinct.clear();
            if !valid_parents
                || node.id.is_nil()
                || plan
                    .parents
                    .iter()
                    .any(|id| !earlier.contains(id) || !distinct.insert(*id))
                || !earlier.insert(node.id)
                || OffsetDateTime::from_unix_timestamp(node.unix_seconds).is_err()
            {
                return Err(DeskError::Invalid(
                    tr!(
                        "Invalid revision or parent links. Reload the plan history before saving.",
                        "版本或父版本关系无效，请重新载入方案历史后再保存。"
                    )
                    .into(),
                ));
            }
            if plan
                .run
                .as_ref()
                .is_some_and(|run| run.experiment.project_id != archive.project)
            {
                return Err(wrong_project());
            }
        }
        if let Some(id) = self.adopted {
            self.candidate(id)?;
        }
        Ok(())
    }
}

fn wrong_project() -> DeskError {
    DeskError::Denied(
        tr!(
            "Select versions and runs from this project.",
            "请选择本课题的版本和运行记录。"
        )
        .into(),
    )
}

struct Archive {
    store: Store,
    key: String,
    project: ProjectId,
}

impl Archive {
    fn read(&self) -> Result<History> {
        Ok(self
            .store
            .get(Table::Session, &self.key, RECORD)?
            .unwrap_or_else(|| History {
                key: self.key.clone(),
                nodes: Vec::new(),
                adopted: None,
            }))
    }

    fn load(&self) -> Result<History> {
        let history = self.read()?;
        history.validate(self)?;
        Ok(history)
    }

    fn runs(&self) -> Result<Vec<Arc<RunLink>>> {
        let mut runs = self.store.list::<Arc<RunLink>>(Table::Run, &self.key)?;
        runs.retain(|run| run.experiment.project_id == self.project);
        runs.sort_by_key(|run| std::cmp::Reverse(run.created_ms));
        Ok(runs)
    }

    fn check_links(&self, plan: &Plan) -> Result<()> {
        papers::check(&self.store, &self.key, &plan.papers)?;
        if let Some(id) = plan.document {
            super::chronicle::check_origin(&self.store, &self.key, id)?;
        }
        if !plan.folders.is_empty() {
            let prefs = self
                .store
                .get::<Project>(Table::Session, &self.key, "research")?
                .unwrap_or_default();
            if plan.folders.iter().any(|(kind, path)| {
                path.as_os_str().is_empty() || kind.path(&prefs.locations) != path.as_path()
            }) {
                return Err(DeskError::Conflict(
                    tr!(
                        "Project locations changed. Review the folder links before saving.",
                        "课题位置已更改，请重新核对目录引用。"
                    )
                    .into(),
                ));
            }
        }
        if let Some(run) = &plan.run {
            let current = self
                .store
                .get::<RunLink>(Table::Run, &self.key, &run.id.to_string())?;
            if current.as_ref() != Some(run.as_ref()) {
                return Err(DeskError::Conflict(
                    tr!(
                        "The run changed or is missing. Refresh and select it again.",
                        "运行记录已变更或缺失，请刷新后重新选择。"
                    )
                    .into(),
                ));
            }
        }
        Ok(())
    }

    fn append(&self, expected: &History, mut plan: Plan) -> Result<History> {
        self.change(expected, |history| {
            plan.message = plan.message.trim().to_owned();
            self.check_links(&plan)?;
            history.nodes.push(Commit {
                id: plan.submitted.take().unwrap_or_else(Uuid::new_v4),
                unix_seconds: OffsetDateTime::now_utc().unix_timestamp(),
                plan,
            });
            Ok(())
        })
    }

    fn adopt(&self, expected: &History, id: Uuid) -> Result<History> {
        self.change(expected, |history| {
            let plan = history.candidate(id)?;
            // Folder and paper references are historical. Recheck a linked run against the
            // current scoped record, without granting file access or promoting any result.
            if let Some(run) = &plan.run {
                #[derive(Deserialize)]
                struct RunOutcome {
                    #[serde(flatten)]
                    link: RunLink,
                    exit_code: Option<i32>,
                    drift: Vec<serde::de::IgnoredAny>,
                }
                let live = self
                    .store
                    .get::<RunOutcome>(Table::Run, &self.key, &run.id.to_string())?;
                if !live.is_some_and(|row| {
                    row.link == **run && row.exit_code == Some(0) && row.drift.is_empty()
                }) {
                    return Err(DeskError::Conflict(
                        tr!(
                            "The linked run is missing, changed or unsuccessful. Review it before adopting.",
                            "关联运行缺失、条件已变化或未正常结束，请核对后再采用。"
                        )
                        .into(),
                    ));
                }
            }
            history.adopted = Some(id);
            Ok(())
        })
    }

    fn change(
        &self,
        expected: &History,
        edit: impl FnOnce(&mut History) -> Result<()>,
    ) -> Result<History> {
        // Store exclusively leases its data directory. Serialize this record's read/compare/put
        // across outstanding saves, including a rapid A → B → A project switch.
        static WRITER: Mutex<()> = Mutex::new(());
        let _guard = WRITER.lock().map_err(|_| {
            DeskError::Unavailable(
                tr!(
                    "Plan history writer interrupted. Restart ResearchDesk.",
                    "方案历史写入中断，请重启研舟。"
                )
                .into(),
            )
        })?;
        let mut history = self.read()?;
        if &history != expected {
            return Err(DeskError::Conflict(
                tr!(
                    "Plan history changed. Refresh and check your parents before saving.",
                    "方案历史已更新，请刷新并核对父版本后再保存。"
                )
                .into(),
            ));
        }
        edit(&mut history)?;
        history.validate(self)?;
        self.store
            .put(Table::Session, &self.key, RECORD, &history)?;
        CHANGES.fetch_add(1, Ordering::Release);
        Ok(history)
    }
}

pub(super) fn check_revision(store: &Store, key: &str, project: ProjectId, id: Uuid) -> Result<()> {
    let archive = Archive {
        store: store.clone(),
        key: key.to_owned(),
        project,
    };
    if archive.load()?.nodes().iter().any(|node| node.id == id) {
        Ok(())
    } else {
        Err(wrong_project())
    }
}

pub(crate) enum Update {
    Loaded(History),
    Saved(History),
    Adopted(History),
}

pub(crate) type Reply<T = Update> = oneshot::Receiver<Result<T>>;

/// Only the version composer needs the project's run list.
pub(crate) fn runs(cx: &Desk, ctx: &egui::Context) -> Reply<Vec<Arc<RunLink>>> {
    request(cx, ctx, Archive::runs)
}

/// Load immutable history and the explicit selection together.
pub(crate) fn load(cx: &Desk, ctx: &egui::Context) -> Reply {
    request(cx, ctx, |archive| archive.load().map(Update::Loaded))
}

/// Append the reviewed plan without changing which version is adopted.
pub(crate) fn append(cx: &Desk, ctx: &egui::Context, history: Arc<History>, plan: Plan) -> Reply {
    request(cx, ctx, move |archive| {
        archive.append(&history, plan).map(Update::Saved)
    })
}

/// Change only this project's adoption pointer, subject to the same stale-writer check.
pub(crate) fn adopt(cx: &Desk, ctx: &egui::Context, history: Arc<History>, id: Uuid) -> Reply {
    request(cx, ctx, move |archive| {
        archive.adopt(&history, id).map(Update::Adopted)
    })
}

fn request<T: Send + 'static>(
    cx: &Desk,
    ctx: &egui::Context,
    work: impl FnOnce(&Archive) -> Result<T> + Send + 'static,
) -> Reply<T> {
    let (tx, rx) = oneshot::channel();
    if !cx.has_project() {
        let _ = tx.send(Err(wrong_project()));
        return rx;
    }
    let archive = Archive {
        store: cx.store.clone(),
        key: cx.key(),
        project: cx.project_id,
    };
    let ctx = ctx.clone();
    let before = changes();
    cx.runtime.spawn_blocking(move || {
        let result = work(&archive);
        if tx.send(result).is_ok() || changes() != before {
            ctx.request_repaint();
        }
    });
    rx
}

#[cfg(test)]
mod tests;
