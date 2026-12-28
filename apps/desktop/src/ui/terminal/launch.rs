//! Only read-only preparation runs on opening the dock. A click consumes one pinned shell plan.
use super::{Desk, Profile, Project, Session, State};
use crate::{desk::ProjectInfo, flow::{agents::check_interactive, bridge::checkouts, lab::Binding}};
use egui::Context;
use rd_core::{Decision, DeskError, Effect, ProjectId, Result, RootId, TaskId, tr};
use rd_platform::{Gate, terminal::TerminalPlan};
use rd_store::{Store, Table};
use std::{path::{Path, PathBuf}, sync::Arc};
use tokio::sync::oneshot;

fn stale() -> DeskError {
    DeskError::Denied(tr!("Save this project folder or link the checkout, then review it again.", "请先保存课题目录或关联工程，再重新核对。").into())
}

pub(super) struct Grant {
    store: Store,
    workspace: String,
    project: ProjectId,
    key: String,
    folder: PathBuf,
    configured: bool,
    checkout: Option<RootId>,
}

impl Grant {
    pub fn capture(cx: &Desk, prefs: &Project, folder: &Path) -> Result<Self> {
        if !cx.has_project() || !checkouts(cx, prefs).contains(&folder) { return Err(stale()); }
        Ok(Self {
            store: cx.store.clone(), workspace: cx.workspace_key(), project: cx.project_id, key: cx.key(),
            folder: folder.to_owned(),
            configured: prefs.locations.root == folder || prefs.locations.code == folder,
            checkout: cx.project_roots.iter().find(|(_, path)| path == folder).map(|(id, _)| *id),
        })
    }

    pub fn verify(&self) -> Result<()> {
        if self.store.get::<ProjectId>(Table::Session, &self.workspace, "project")? != Some(self.project)
            || self.store.get::<ProjectInfo>(Table::Project, &self.workspace, &self.project.to_string())?
                .is_none_or(|p| p.id != self.project)
        { return Err(stale()); }
        if let Some(id) = self.checkout {
            let binding = self.store.get::<Binding>(Table::Root, &self.key, &id.to_string())?.ok_or_else(stale)?;
            return if binding.id == id && binding.path == self.folder { Ok(()) } else { Err(stale()) };
        }
        // A still-loading or offline checkout must not be silently downgraded to a path grant.
        if self.configured && let Some(p) = self.store.get::<Project>(Table::Session, &self.key, "research")?
            && (p.locations.root == self.folder || p.locations.code == self.folder)
            && !self.store.list::<Binding>(Table::Root, &self.key)?.iter().any(|b| b.path == self.folder)
        { return Ok(()); }
        Err(stale())
    }
}

pub(super) struct Worker {
    rx: oneshot::Receiver<Result<State>>,
    authority: Option<(Arc<Gate>, TaskId)>,
}

impl Worker {
    fn spawn(cx: &Desk, ctx: &Context, task: Option<TaskId>, work: impl FnOnce() -> Result<State> + Send + 'static) -> State {
        let (tx, rx) = oneshot::channel();
        let ctx = ctx.clone();
        cx.runtime.spawn(async move {
            let result = tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| Err(stopped()));
            if tx.send(result).is_ok() { ctx.request_repaint(); }
        });
        State::Working(Self { rx, authority: task.map(|id| (cx.gate.clone(), id)) })
    }

    pub fn starting(&self) -> bool { self.authority.is_some() }

    pub fn stop(&self) {
        if let Some((gate, id)) = &self.authority { gate.cancel(*id); }
    }

    pub fn poll(&mut self) -> Option<Result<State>> {
        match self.rx.try_recv() {
            Ok(state) => { self.authority = None; Some(state) }
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Err(stopped())),
        }
    }
}

fn stopped() -> DeskError {
    DeskError::Unavailable(tr!("The terminal worker stopped. Try again.", "终端工作线程已停止，请重试。").into())
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn prepare(cx: &Desk, prefs: &Project, folder: &Path, profile: &Profile, ctx: &Context) -> Result<State> {
    profile.check(cx)?;
    let profile = profile.clone();
    let grant = Grant::capture(cx, prefs, folder)?;
    let roots = cx.roots.clone();
    let scope = cx.scope();
    Ok(Worker::spawn(cx, ctx, None, move || {
        grant.verify()?;
        let plan = match &profile {
            Profile::Cmd => TerminalPlan::prepare_checked(&roots, scope, &grant.folder, grant.checkout)?,
            Profile::PowerShell => TerminalPlan::prepare_powershell(&roots, scope, &grant.folder, grant.checkout)?,
            Profile::Harness(item) => {
                check_interactive(&grant.store, item)?;
                TerminalPlan::prepare_harness(&roots, scope, &grant.folder, grant.checkout, item)?
            }
        };
        if !profile.matches_plan(&plan)
            || !matches!(plan.effect(), Effect::Run(run) if run.cwd == grant.folder && run.exe.is_absolute()) {
            return Err(stale());
        }
        Ok(State::Ready(Box::new(plan)))
    }))
}

pub(super) fn start(cx: &Desk, prefs: &Project, folder: &Path, profile: &Profile, plan: TerminalPlan, size: (u16, u16), ctx: &Context) -> Result<State> {
    profile.check(cx)?;
    if !profile.matches_plan(&plan) || (plan.harness().is_some() && cx.agents.busy()) {
        return Err(DeskError::Denied(tr!(
            "The terminal profile has changed or is refreshing. Review it again.",
            "终端启动配置已变化或正在刷新，请重新核对。"
        ).into()));
    }
    let scope = plan.scope();
    if scope.workspace_id != cx.workspace_id || scope.project_id != cx.project_id
        || !matches!(plan.effect(), Effect::Run(run) if run.cwd == folder)
    { return Err(stale()); }
    let grant = Grant::capture(cx, prefs, folder)?;
    if grant.checkout != plan.checkout() { return Err(stale()); }
    let id = cx.gate.stage(scope.clone(), plan.effect().clone());
    let permit = cx.gate.decide(id, Decision::Approve)?.ok_or(DeskError::Cancelled)?;
    let repaint = ctx.clone();
    Ok(Worker::spawn(cx, ctx, Some(scope.task_id), move || {
        grant.verify()?;
        if let Some(item) = plan.harness() { check_interactive(&grant.store, item)?; }
        let terminal = plan.launch(permit, size.0, size.1, Arc::new(move || repaint.request_repaint()))?;
        Ok(State::Session(Box::new(Session::new(terminal, size))))
    }))
}
