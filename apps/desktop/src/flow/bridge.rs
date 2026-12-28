//! Project tools start only on a user gesture. Each worker owns one scoped reply channel.
use crate::{desk::Desk, flow::research::Project};
use rd_core::{Decision, DeskError, RelPath, Result, Revision, TaskId, tr};
use rd_platform::{Gate, study_tools::StudyOpen};
use std::{path::{Path, PathBuf}, sync::Arc};
use tokio::sync::oneshot;

mod git;
#[cfg(test)]
mod tests;
pub(crate) use git::Snapshot;

fn stale() -> DeskError {
    DeskError::Denied(tr!("Save the project location first, then review this action again.", "请先保存课题目录，再重新核对操作。").into())
}

/// These are choices, not permissions. Each gesture also checks saved membership and disk identity.
pub(crate) fn checkouts<'a>(cx: &'a Desk, prefs: &'a Project) -> Vec<&'a Path> {
    let mut result = Vec::with_capacity(cx.project_roots.len() + 2);
    for path in [&prefs.locations.code, &prefs.locations.root].into_iter().chain(cx.project_roots.iter().map(|(_, p)| p)) {
        if !path.as_os_str().is_empty() && !result.contains(&path.as_path()) { result.push(path.as_path()); }
    }
    result
}

fn all_folders(cx: &Desk, prefs: &Project) -> Vec<PathBuf> {
    let loc = &prefs.locations;
    checkouts(cx, prefs).into_iter().chain([loc.writing.as_path(), &loc.baselines, &loc.datasets, &loc.results, &loc.plots])
        .filter(|p| !p.as_os_str().is_empty()).map(Path::to_owned)
        .chain(loc.custom_paths().into_iter().filter(|p| !p.as_os_str().is_empty())).collect()
}

fn outside(exe: &Path, folders: &[PathBuf]) -> Result<()> {
    let exe = PathBuf::from(exe.to_string_lossy().to_uppercase());
    if folders.iter().any(|p| exe.starts_with(p.to_string_lossy().to_uppercase())) {
        return Err(DeskError::Denied(tr!("Choose an installed program outside all project folders.", "请选择安装在所有课题目录之外的程序。").into()));
    }
    Ok(())
}

fn asset_base(folders: &[PathBuf], path: &Path) -> Result<PathBuf> {
    folders.iter().filter(|base| path.strip_prefix(base).is_ok_and(|relative| RelPath::new(relative).is_ok()))
        .max_by_key(|base| base.components().count()).cloned().ok_or_else(stale)
}

fn saved(cx: &Desk) -> Result<Project> {
    if !cx.has_project() { return Err(stale()); }
    Ok(cx.store.get(rd_store::Table::Session, &cx.key(), "research")?.unwrap_or_default())
}

pub(crate) struct Review {
    pub plan: StudyOpen,
    pin: (PathBuf, String),
    folder: PathBuf,
}

impl Review {
    /// Recheck both the displayed and persisted grant immediately before issuing an approval.
    pub(crate) fn approve(self, cx: &Desk, prefs: &Project, pin: (PathBuf, String), ctx: &egui::Context) -> Result<Job> {
        let scope = self.plan.scope();
        if scope.workspace_id != cx.workspace_id || scope.project_id != cx.project_id || self.pin != pin { return Err(stale()); }
        for project in [prefs, &saved(cx)?] {
            let folders = all_folders(cx, project);
            if !folders.contains(&self.folder) {
                return Err(stale());
            }
            outside(&pin.0, &folders)?;
        }
        let task = scope.task_id;
        let proposal = cx.gate.stage(scope.clone(), self.plan.effect().clone());
        let permit = cx.gate.decide(proposal, Decision::Approve)?.ok_or(DeskError::Cancelled)?;
        Ok(Job::start(cx, ctx, Some(task), async move {
            tokio::task::spawn_blocking(move || self.plan.handoff(permit)).await.map_err(|_| stopped())??;
            Ok(Reply::Dispatched)
        }))
    }
}

pub(crate) enum Reply {
    Review(Box<Review>),
    GitReview(GitReview),
    Dispatched,
    Inspected(Snapshot),
}

pub(crate) struct Job {
    rx: oneshot::Receiver<Result<Reply>>,
    authority: Option<(Arc<Gate>, TaskId)>,
}

fn stopped() -> DeskError {
    DeskError::Unavailable(tr!("The project tool stopped. Try again.", "课题工具已停止，请重试。").into())
}

impl Job {
    fn start(cx: &Desk, ctx: &egui::Context, task: Option<TaskId>, work: impl Future<Output = Result<Reply>> + Send + 'static) -> Self {
        let (tx, rx) = oneshot::channel();
        let ctx = ctx.clone();
        cx.runtime.spawn(async move {
            let result = work.await;
            if tx.send(result).is_ok() { ctx.request_repaint(); }
        });
        Self { rx, authority: task.map(|task| (cx.gate.clone(), task)) }
    }

    pub(crate) fn poll(&mut self) -> Option<Result<Reply>> {
        match self.rx.try_recv() {
            Ok(reply) => { self.authority = None; Some(reply) }
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Err(stopped())),
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some((gate, task)) = self.authority.take() { gate.cancel(task); }
    }
}

/// Preparing a read-only notebook/database handoff never starts a shell.
pub(crate) fn prepare(cx: &Desk, prefs: &Project, (path, preview): (PathBuf, Revision), pin: (PathBuf, String), ctx: &egui::Context) -> Result<Job> {
    let stored = saved(cx)?;
    let folders = all_folders(cx, &stored);
    outside(&pin.0, &folders)?;
    let folder = asset_base(&folders, &path)?;
    if !all_folders(cx, prefs).contains(&folder) { return Err(stale()); }
    let roots = cx.roots.clone();
    let scope = cx.scope();
    Ok(Job::start(cx, ctx, None, async move {
        tokio::task::spawn_blocking(move || {
            let plan = StudyOpen::prepare(&roots, scope, &folder, (&path, preview), &pin.0, &pin.1)?;
            Ok(Reply::Review(Box::new(Review { plan, pin, folder })))
        }).await.map_err(|_| stopped())?
    }))
}

/// Discover a local installation without executing any candidate. The result requires a second click.
pub(crate) fn inspect(cx: &Desk, prefs: &Project, folder: &Path, ctx: &egui::Context) -> Result<Job> {
    let stored = saved(cx)?;
    if !checkouts(cx, prefs).contains(&folder) || !checkouts(cx, &stored).contains(&folder) { return Err(stale()); }
    let folders = all_folders(cx, &stored);
    let roots = cx.roots.clone();
    let key = cx.key();
    let folder = folder.to_owned();
    Ok(Job::start(cx, ctx, None, async move {
        tokio::task::spawn_blocking(move || {
            let (exe, digest) = git::resolve(&roots, &folders)?;
            Ok(Reply::GitReview(GitReview { key, folder, exe, digest }))
        }).await.map_err(|_| stopped())?
    }))
}

pub(crate) struct GitReview {
    key: String,
    folder: PathBuf,
    exe: PathBuf,
    digest: Revision,
}

impl GitReview {
    pub(crate) fn executable(&self) -> &Path { &self.exe }
    pub(crate) fn digest(&self) -> Revision { self.digest }

    /// Issue a single read-only batch after the user has seen this particular program and SHA-256.
    pub(crate) fn approve(self, cx: &Desk, prefs: &Project, folder: &Path, ctx: &egui::Context) -> Result<Job> {
        if self.key != cx.key() || self.folder != folder { return Err(stale()); }
        for project in [prefs, &saved(cx)?] {
            if !checkouts(cx, project).contains(&folder) { return Err(stale()); }
            outside(&self.exe, &all_folders(cx, project))?;
        }
        let effect = git::inspection(folder, &self.exe)?;
        let scope = cx.scope();
        let task = scope.task_id;
        let proposal = cx.gate.stage(scope, effect);
        let permit = cx.gate.decide(proposal, Decision::Approve)?.ok_or(DeskError::Cancelled)?;
        let roots = cx.roots.clone();
        let stop = permit.cancellation_token();
        Ok(Job::start(cx, ctx, Some(task), async move {
            git::read(roots, self.folder, self.digest, permit, stop).await.map(Reply::Inspected)
        }))
    }
}
