//! Bounded worker mailbox. Every project root has a FIFO launch lane, even across tab changes.
use super::{Binding, Message, Work};
use crate::desk::Desk;
use rd_core::{DeskError, ProjectId, Result, RunId, Scope, Stream, TaskId, WorkspaceId, tr};
use rd_lab::{Run, RunStatus, execute};
use rd_platform::Permit;
use rd_store::Table;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use tokio::{runtime::Handle, sync::mpsc};
use tokio_util::sync::CancellationToken;

type Owner = (WorkspaceId, ProjectId);
type Update = (TaskId, Result<Message>);

// Only short-lived UI work belongs to a view generation. Processes outlive the view.
#[derive(Clone, Copy)]
enum Origin {
    View(u64),
    Run(RunId),
}
#[derive(Clone, Copy)]
struct Stamp {
    owner: Owner,
    origin: Origin,
}
struct Envelope {
    stamp: Stamp,
    task: TaskId,
    message: Result<Message>,
}
#[derive(Clone)]
struct Mail {
    stamp: Stamp,
    task: TaskId,
    tx: mpsc::Sender<Envelope>,
    ctx: Arc<OnceLock<egui::Context>>,
}
impl Mail {
    fn wake(&self) {
        if let Some(ctx) = self.ctx.get() {
            ctx.request_repaint();
        }
    }
    fn send(&self, message: Result<Message>) {
        if self
            .tx
            .blocking_send(Envelope {
                stamp: self.stamp,
                task: self.task,
                message,
            })
            .is_ok()
        {
            self.wake();
        }
    }
    fn progress(&self, message: Message) {
        if self
            .tx
            .try_send(Envelope {
                stamp: self.stamp,
                task: self.task,
                message: Ok(message),
            })
            .is_ok()
        {
            self.wake();
        }
    }
}

struct Ticket {
    work: Work,
    mail: Mail,
    run: Arc<Run>,
    permit: Permit,
    cancel: CancellationToken,
    previous_output: Option<rd_core::Revision>,
}
impl Ticket {
    fn execute(self, runtime: Handle) -> Result<Message> {
        let Self {
            work,
            mail,
            run,
            permit,
            cancel,
            previous_output,
        } = self;
        let mut run = Arc::unwrap_or_clone(run);
        let id = run.id;
        if cancel.is_cancelled() {
            run.status = RunStatus::Cancelled;
            work.persist(&run)?;
            return Ok(Message::Finished(Arc::new(run)));
        }
        let launch = || -> Result<Run> {
            if let Some(expected) = previous_output {
                run = super::trials::after_build(run, expected)?;
            }
            run.experiment
                .source_manifest
                .archive(|path| work.store.put_object(path))?;
            if cancel.is_cancelled() {
                return Err(DeskError::Cancelled);
            }
            run.status = RunStatus::Running;
            work.persist(&run)?;
            mail.send(Ok(Message::Running(id)));
            run.status = RunStatus::Queued;
            let mut pending = Vec::<u8>::new();
            let mut origin = None;
            runtime.block_on(execute(
                run,
                permit,
                &work.runs(),
                cancel.clone(),
                |event| {
                    let stderr = event.stream == Stream::Stderr;
                    if origin != Some((event.step, stderr)) {
                        pending.clear();
                        origin = Some((event.step, stderr));
                    }
                    pending.extend_from_slice(&event.bytes);
                    let usable = match std::str::from_utf8(&pending) {
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        _ => pending.len(),
                    };
                    if usable != 0 {
                        let stream = if stderr { tr!("stderr", "错误") } else { tr!("stdout", "输出") };
                        mail.progress(Message::Live(
                            id,
                            format!(
                                "[{}·{stream}] {}",
                                event.step + 1,
                                String::from_utf8_lossy(&pending[..usable])
                            ),
                        ));
                        pending.drain(..usable);
                    }
                },
            ))
        };
        let result = match launch() {
            Ok(run) => run,
            Err(error) => {
                let mut failed = work
                    .store
                    .get::<Run>(Table::Run, &work.key, &id.to_string())?
                    .ok_or_else(|| DeskError::Missing(tr!("The run record was not saved", "运行记录未持久化").into()))?;
                failed.status = if cancel.is_cancelled() {
                    RunStatus::Cancelled
                } else {
                    RunStatus::Failed
                };
                failed.detail = error.to_string();
                failed
            }
        };
        work.persist(&result)?;
        Ok(Message::Finished(Arc::new(result)))
    }
}

pub(crate) struct Jobs {
    tx: mpsc::Sender<Envelope>,
    rx: mpsc::Receiver<Envelope>,
    ctx: Arc<OnceLock<egui::Context>>,
    generation: u64,
    loading: Option<TaskId>,
    binding_scope: Option<CancellationToken>,
    deferred: HashMap<Owner, VecDeque<Update>>,
    lanes: HashMap<PathBuf, mpsc::Sender<Ticket>>,
    active: HashMap<RunId, CancellationToken>,
}
impl Default for Jobs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(128);
        Self {
            tx,
            rx,
            generation: 0,
            loading: None,
            binding_scope: None,
            deferred: HashMap::new(),
            lanes: HashMap::new(),
            active: HashMap::new(),
            ctx: Arc::default(),
        }
    }
}
impl Drop for Jobs {
    fn drop(&mut self) {
        self.revoke_binding();
        for token in self.active.values() {
            token.cancel();
        }
    }
}
impl Jobs {
    fn mail(&self, scope: &Scope, origin: Origin) -> Mail {
        Mail {
            stamp: Stamp {
                owner: (scope.workspace_id, scope.project_id),
                origin,
            },
            task: scope.task_id,
            tx: self.tx.clone(),
            ctx: self.ctx.clone(),
        }
    }

    /// Refresh the project view without replacing the FIFO lanes or cancelling running work.
    pub fn attach(&mut self, cx: &Desk) -> Option<TaskId> {
        self.revoke_binding();
        self.generation = self.generation.wrapping_add(1);
        self.loading = cx.has_project().then(|| self.submit(cx, Work::load));
        self.loading
    }

    /// Invalidate every existing-folder selection that has not started registration.
    pub fn revoke_binding(&mut self) {
        if let Some(scope) = self.binding_scope.take() {
            scope.cancel();
        }
    }

    fn prepare_binding(
        &mut self,
        binding: Binding,
    ) -> impl FnOnce(Work) -> Result<Message> + Send + 'static + use<> {
        let cancel = self
            .binding_scope
            .get_or_insert_with(CancellationToken::new)
            .clone();
        move |work| work.bind(binding, &cancel)
    }

    pub fn bind(&mut self, cx: &Desk, binding: Binding) -> TaskId {
        let commit = self.prepare_binding(binding);
        self.submit(cx, commit)
    }

    /// Closing the window would stop these processes, including ones in other projects.
    pub fn busy(&self) -> bool {
        !self.active.is_empty()
    }
    pub fn cancel(&self, id: RunId) {
        if let Some(cancel) = self.active.get(&id) {
            cancel.cancel();
        }
    }
    pub fn submit(
        &self,
        cx: &Desk,
        job: impl FnOnce(Work) -> Result<Message> + Send + 'static,
    ) -> TaskId {
        let work = Work::new(cx);
        let origin = Origin::View(self.generation);
        let mail = match &work {
            Ok(work) => self.mail(&work.scope, origin),
            Err(_) => self.mail(&cx.scope(), origin),
        };
        let id = mail.task;
        cx.runtime.spawn_blocking(move || mail.send(work.and_then(job)));
        id
    }
    pub fn enqueue(&mut self, cx: &Desk, run: Arc<Run>, permit: Permit) -> Result<()> {
        self.enqueue_trial(cx, run, permit, None).map(drop)
    }

    pub(super) fn enqueue_trial(
        &mut self,
        cx: &Desk,
        run: Arc<Run>,
        permit: Permit,
        previous_output: Option<rd_core::Revision>,
    ) -> Result<CancellationToken> {
        if self.active.contains_key(&run.id) {
            return Err(DeskError::Conflict(
                tr!("Run already queued. Check the original run record.", "运行已在队列中，请查看原运行记录").into(),
            ));
        }
        if permit.scope().workspace_id != cx.workspace_id
            || permit.scope().project_id != cx.project_id
            || run.experiment.project_id != cx.project_id
        {
            return Err(DeskError::Denied(tr!("This run belongs to a different project. Review it again.", "运行不属于当前课题，请重新核对").into()));
        }
        let key = run.experiment.source_manifest.selection.root.clone();
        let work = Work::new(cx)?;
        let mail = self.mail(permit.scope(), Origin::Run(run.id));
        let sender = self.lanes.entry(key).or_insert_with(|| {
            let (tx, mut rx) = mpsc::channel::<Ticket>(32);
            let runtime = cx.runtime.clone();
            cx.runtime.spawn(async move {
                while let Some(ticket) = rx.recv().await {
                    let reply = ticket.mail.clone();
                    let handle = runtime.clone();
                    let message = runtime
                        .spawn_blocking(move || ticket.execute(handle))
                        .await
                        .unwrap_or_else(|_| {
                            Err(DeskError::Unavailable(
                                tr!("The run coordinator exited unexpectedly. Check existing logs.", "运行协调器异常退出，请核对现有日志").into(),
                            ))
                        });
                    let _ = reply
                        .tx
                        .send(Envelope {
                            stamp: reply.stamp,
                            task: reply.task,
                            message,
                        })
                        .await;
                    reply.wake();
                }
            });
            tx
        });
        let slot = sender.try_reserve().map_err(|_| {
            DeskError::Unavailable(tr!("The queue for this code folder is full. Approve again after a task finishes.", "当前工程等待队列已满，请等待任务结束后重新批准").into())
        })?;
        work.persist(&run)?;
        let cancel = permit.cancellation_token();
        self.active.insert(run.id, cancel.clone());
        slot.send(Ticket {
            work,
            mail,
            run,
            permit,
            cancel: cancel.clone(),
            previous_output,
        });
        Ok(cancel)
    }
    pub fn next(&mut self, ctx: &egui::Context, cx: &Desk) -> Option<Update> {
        self.ctx.get_or_init(|| ctx.clone());
        let current = (cx.workspace_id, cx.project_id);
        if self.loading.is_none()
            && let Some(queue) = self.deferred.get_mut(&current)
        {
            let update = queue.pop_front();
            if queue.is_empty() {
                self.deferred.remove(&current);
            }
            return update;
        }
        while let Ok(Envelope {
            stamp,
            task,
            message,
        }) = self.rx.try_recv()
        {
            let here = stamp.owner == current;
            match stamp.origin {
                Origin::View(generation) => {
                    if !here || generation != self.generation {
                        continue;
                    }
                    if self.loading == Some(task) {
                        self.loading = None;
                    }
                    return Some((task, message));
                }
                Origin::Run(_)
                    if matches!(&message, Ok(Message::Running(_) | Message::Live(..))) =>
                {
                    if !here || self.loading.is_some() {
                        continue;
                    }
                }
                Origin::Run(id) => {
                    self.active.remove(&id);
                    // A detached run was persisted by its own Work before this message.
                    if !here && matches!(&message, Ok(Message::Finished(_))) {
                        continue;
                    }
                }
            }
            if here && self.loading.is_none() {
                return Some((task, message));
            }
            // Finish delivery after a project load, whose snapshot may still say Running.
            self.deferred
                .entry(stamp.owner)
                .or_default()
                .push_back((task, message));
        }
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use rd_core::{Decision, RootId};
    use rd_lab::{Direction, Experiment, MetricSpec, RunSpec};
    use rd_platform::RootKind;
    use rd_store::Store;
    use std::{env, fs, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time::{sleep, timeout},
    };

    async fn event(jobs: &mut Jobs, cx: &Desk) -> Result<Message> {
        let context = egui::Context::default();
        loop {
            if let Some((_, result)) = jobs.next(&context, cx) {
                return result;
            }
            sleep(Duration::from_millis(2)).await;
        }
    }

    async fn switch(jobs: &mut Jobs, cx: &mut Desk, id: ProjectId) -> Result<Vec<Arc<Run>>> {
        cx.change_project(id);
        let _ = jobs.attach(cx);
        let Message::Loaded(session) = event(jobs, cx).await? else {
            panic!("a job escaped its project or overtook the history load");
        };
        Ok(session.runs)
    }

    #[tokio::test]
    async fn engineering_cannot_bind_a_root_from_the_global_library() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-bind-").tempdir()?;
        let path = temp.path().join("project");
        fs::create_dir(&path)?;
        let desk = Desk::new(Store::open(&temp.path().join("data"))?, Handle::current())?;
        let mut jobs = Jobs::default();
        jobs.bind(
            &desk,
            Binding {
                id: RootId::new(),
                path,
                papers: vec![],
                restored: None,
            },
        );
        let result = timeout(Duration::from_secs(2), event(&mut jobs, &desk))
            .await
            .expect("missing engineering authorization result");
        assert!(matches!(result, Err(DeskError::Denied(_))));
        assert!(desk.store.list::<Binding>(Table::Root, &desk.key())?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn reattaching_keeps_historical_paper_links() -> Result<()> {
        use rd_core::PaperId;

        let temp = tempfile::Builder::new().prefix("rd-bind-").tempdir()?;
        let path = temp.path().join("project");
        fs::create_dir(&path)?;
        let mut desk = Desk::new(Store::open(&temp.path().join("data"))?, Handle::current())?;
        let id = desk.add_project("engineering".into());
        desk.change_project(id);
        let root = RootId::new();
        let paper = PaperId::new();
        let mut jobs = Jobs::default();
        jobs.prepare_binding(Binding {
            id: root,
            path: path.clone(),
            papers: vec![paper],
            restored: None,
        })(Work::new(&desk)?)?;

        jobs.prepare_binding(Binding {
            id: RootId::new(),
            path,
            papers: vec![],
            restored: None,
        })(Work::new(&desk)?)?;
        let saved = desk.store.list::<Binding>(Table::Root, &desk.key())?;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id, root);
        assert_eq!(saved[0].papers, vec![paper]);
        Ok(())
    }

    #[tokio::test]
    async fn project_change_revokes_a_delayed_folder_bind() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-bind-").tempdir()?;
        let path = temp.path().join("project");
        fs::create_dir(&path)?;
        let mut desk = Desk::new(Store::open(&temp.path().join("data"))?, Handle::current())?;
        let first = desk.add_project("first".into());
        let second = desk.add_project("second".into());
        desk.change_project(first);
        let old_key = desk.key();
        let work = Work::new(&desk)?;
        let root = RootId::new();
        let mut jobs = Jobs::default();
        let delayed = jobs.prepare_binding(Binding {
            id: root,
            path: path.clone(),
            papers: vec![],
            restored: None,
        });
        // Refresh both views before releasing the queued bind.
        timeout(Duration::from_secs(2), async {
            switch(&mut jobs, &mut desk, second).await?;
            switch(&mut jobs, &mut desk, first).await
        })
        .await
        .expect("project root load stalled")?;
        assert!(matches!(delayed(work), Err(DeskError::Cancelled)));
        assert!(desk.store.list::<Binding>(Table::Root, &old_key)?.is_empty());
        assert!(
            desk.store
                .list::<RootId>(Table::Root, &format!("lab/{}", desk.workspace_id))?
                .is_empty()
        );
        // The stale bind did not register the path in the shared live root registry either.
        desk.roots.register(RootId::new(), &path, RootKind::Project)?;
        Ok(())
    }

    #[tokio::test]
    async fn project_navigation_keeps_live_jobs_scoped() -> Result<()> {
        // The child connects only after CreateProcess. Its parent decides when it can exit.
        if let Ok(port) = env::var("RD_JOB_TEST_PORT") {
            let mut socket =
                TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).await?;
            assert_eq!(socket.read_u8().await?, 1);
            println!("{{\"score\":1}}");
            return Ok(());
        }
        timeout(Duration::from_secs(20), navigate_with_live_children())
            .await
            .expect("children or mailbox stalled during project navigation")
    }

    async fn navigate_with_live_children() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-jobs-").tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("source.rs"), "fn main() {}")?;
        let store = Store::open(&temp.path().join("data"))?;
        let mut cx = Desk::new(store, Handle::current())?;
        let original = cx.add_project("original".into());
        cx.change_project(original);
        let other = cx.add_project("other".into());
        let root_id = RootId::new();
        cx.roots.register(root_id, &root, RootKind::Project)?;
        let ready = TcpListener::bind("127.0.0.1:0").await?;
        let mut spec = RunSpec::new(
            env::current_exe()?,
            MetricSpec::new("score", "ratio", Direction::Higher),
        );
        spec.name = "navigation".into();
        spec.constraints = "single worker".into();
        spec.data_scope = "synthetic".into();
        spec.timeout_s = 20;
        spec.args = vec![
            "project_navigation_keeps_live_jobs_scoped".into(),
            "--nocapture".into(),
        ];
        spec.env.insert(
            "RD_JOB_TEST_PORT".into(),
            ready.local_addr()?.port().to_string(),
        );
        let prepare = |name: &str| -> Result<Arc<Run>> {
            let exp = Experiment::baseline(original, root_id, &root, name, spec.clone())?;
            Ok(Arc::new(Run::prepare(exp)?))
        };
        let active = prepare("active")?;
        let queued = prepare("queued")?;
        let grant = |run: &Run| -> Result<Permit> {
            let effect = run.effect(&cx.store.root().join("runs"))?;
            let id = cx.gate.stage(run.scope(cx.scope()), effect);
            Ok(cx.gate.decide(id, Decision::Approve)?.unwrap())
        };
        let mut jobs = Jobs::default();
        jobs.enqueue(&cx, active.clone(), grant(&active)?)?;
        let (mut process, _) = ready.accept().await?;
        assert!(
            jobs.busy(),
            "the experiment still needs an exit confirmation"
        );
        assert!(jobs.enqueue(&cx, active.clone(), grant(&active)?).is_err());
        jobs.enqueue(&cx, queued.clone(), grant(&queued)?)?;

        assert!(switch(&mut jobs, &mut cx, other).await?.is_empty());
        let history = switch(&mut jobs, &mut cx, original).await?;
        assert!(
            history
                .iter()
                .any(|r| r.id == active.id && r.status == RunStatus::Running)
        );
        process.write_u8(1).await?;
        for (id, status) in [
            (active.id, RunStatus::Succeeded),
            (queued.id, RunStatus::Cancelled),
        ] {
            loop {
                if let Message::Finished(run) = event(&mut jobs, &cx).await? {
                    assert_eq!((run.id, run.status), (id, status), "{}", run.detail);
                    break;
                }
            }
        }
        assert!(!queued.directory(&cx.store.root().join("runs")).exists());
        assert!(!jobs.busy());
        assert!(switch(&mut jobs, &mut cx, other).await?.is_empty());
        let history = switch(&mut jobs, &mut cx, original).await?;
        assert!(
            history
                .iter()
                .any(|r| r.id == active.id && r.status == RunStatus::Succeeded)
        );
        Ok(())
    }
}
