//! Explicitly approved interactive Windows terminal. The host supplies no prompt, commands
//! or project contents. A selected CLI can read its own configuration and working directory.

use crate::{
    agents::{validate_program, verify_profile, Harness, Installation},
    paths::{absolute, open_pinned, Access, Dir, Root},
    Permit, RootKind, Roots,
};
use rd_core::{DeskError, Effect, Launch, Result, Revision, RootId, Scope};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::{
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc,
    },
    thread,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::System::Console::COORD;

mod native;
#[cfg(test)]
mod tests;

enum Profile<'a> {
    Cmd,
    PowerShell,
    Harness(&'a Installation),
}

// The selected cwd may not have a checkout registration. Match the registry's
// case-insensitive, component-wise overlap rule for every verified profile path.
fn check_profile_location(item: &Installation, cwd: &Path) -> Result<()> {
    if item.profile.is_empty() {
        return Ok(());
    }
    let folded = cwd.to_string_lossy().to_uppercase();
    let cwd = Path::new(&folded);
    for value in item.profile.values() {
        let folded = value.to_uppercase();
        let path = Path::new(&folded);
        if path.starts_with(cwd) || cwd.starts_with(path) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Keep the CLI profile and project folder separate.",
                    "请将 CLI 配置与课题目录分开，两者不能互相包含。"
                )
                .into(),
            ));
        }
    }
    Ok(())
}

struct EntryPins {
    executable: (Dir, File),
    script: Option<(Dir, File)>,
}

impl EntryPins {
    fn open(roots: &Roots, launch: &Launch, harness: Option<&Installation>) -> Result<Self> {
        let access = if let Some(item) = harness {
            validate_program(item.kind, &item.program)?;
            verify_profile(item, roots)?;
            check_profile_location(item, &launch.cwd)?;
            Access::Harness
        } else {
            Access::Tool
        };
        let pin = |path: &Path| {
            roots.require_outside(path)?;
            let pinned = open_pinned(path, access)?;
            // A saved project location need not have a registered checkout yet.
            if pinned.0.path.starts_with(&launch.cwd) {
                return Err(DeskError::Denied(
                    rd_core::tr!(
                        "Select a terminal program installed outside the project.",
                        "请选择安装在课题目录之外的终端程序。"
                    )
                    .into(),
                ));
            }
            Ok(pinned)
        };
        Ok(Self {
            executable: pin(&launch.exe)?,
            // Only an npm installation has an argument, always the normalized entry path.
            script: harness
                .and_then(|_| launch.args.first())
                .map(|arg| pin(Path::new(arg)))
                .transpose()?,
        })
    }

    fn revisions(&self) -> Result<(Revision, Option<Revision>)> {
        Ok((
            Revision::reader(&self.executable.1)?,
            self.script
                .as_ref()
                .map(|(_, file)| Revision::reader(file))
                .transpose()?,
        ))
    }
}

/// A frozen interactive launch. No file or directory locks are held during review.
pub struct TerminalPlan {
    roots: Roots,
    folder: Root,
    checkout: Option<RootId>,
    scope: Scope,
    effect: Effect,
    harness: Option<Box<Installation>>,
    revisions: (Revision, Option<Revision>),
}

impl TerminalPlan {
    /// Inspect the system command processor and a selected local project folder, without
    /// starting a process. Vault, application data and replaced directories are refused.
    /// For a linked checkout pass its registered ID; never replace it with a path-only grant.
    pub fn prepare_checked(
        roots: &Roots,
        scope: Scope,
        cwd: &Path,
        checkout: Option<RootId>,
    ) -> Result<Self> {
        Self::prepare(roots, scope, cwd, checkout, Profile::Cmd)
    }

    /// Review the system Windows PowerShell without a startup profile or initial command.
    /// Fails if the system executable or selected project directory cannot be verified.
    pub fn prepare_powershell(
        roots: &Roots,
        scope: Scope,
        cwd: &Path,
        checkout: Option<RootId>,
    ) -> Result<Self> {
        Self::prepare(roots, scope, cwd, checkout, Profile::PowerShell)
    }

    /// Freeze a selected interactive CLI, its optional package entry and non-secret overrides.
    /// Refuses web handoffs, unverified programs, changed profiles and unauthorized folders.
    pub fn prepare_harness(
        roots: &Roots,
        scope: Scope,
        cwd: &Path,
        checkout: Option<RootId>,
        item: &Installation,
    ) -> Result<Self> {
        Self::prepare(roots, scope, cwd, checkout, Profile::Harness(item))
    }

    /// The exact installation selected for review, or None for a system shell.
    pub fn harness(&self) -> Option<&Installation> {
        self.harness.as_deref()
    }

    fn checked_checkout(roots: &Roots, id: RootId, selected: &Path) -> Result<Root> {
        let registered = roots.get(id)?;
        if registered.kind != RootKind::Project || registered.path != selected {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This folder does not match the linked checkout. Select it again.",
                    "所选目录与关联工程不符，请重新选择。"
                )
                .into(),
            ));
        }
        Ok(registered)
    }

    fn prepare(
        roots: &Roots,
        scope: Scope,
        cwd: &Path,
        checkout: Option<RootId>,
        profile: Profile<'_>,
    ) -> Result<Self> {
        let selected = roots.validate_project_location(cwd)?;
        let folder = if let Some(id) = checkout {
            let registered = Self::checked_checkout(roots, id, &selected)?;
            registered.pin()?;
            registered
        } else {
            Dir::open(&selected, Access::Material)?.root(RootKind::Project)?
        };
        let cmd = native::system_shell()?;
        let mut env = native::environment(&cmd);
        let (exe, args, harness) = match profile {
            Profile::Cmd => (cmd, vec!["/D".into()], None), // Disable registry AutoRun.
            Profile::PowerShell => (
                cmd.with_file_name(r"WindowsPowerShell\v1.0\powershell.exe"),
                vec!["-NoLogo".into(), "-NoProfile".into()],
                None,
            ),
            Profile::Harness(item) => {
                if item.kind == Harness::Dsh {
                    return Err(DeskError::Denied(
                        rd_core::tr!(
                            "Open DeepSeek Harness through its web handoff.",
                            "请使用网页交接打开 DeepSeek Harness。"
                        )
                        .into(),
                    ));
                }
                let exe = absolute(&item.program.exe, Access::Harness)?;
                let mut args = Vec::new();
                if let Some(path) = &item.program.script {
                    let entry = absolute(path, Access::Harness)?;
                    args.push(entry.into_os_string().into_string().map_err(|_| {
                        DeskError::Invalid(
                            rd_core::tr!("Invalid entry path", "入口路径无效").into(),
                        )
                    })?);
                }
                env.extend(item.profile.iter().map(|(k, v)| (k.clone(), v.clone())));
                (exe, args, Some(Box::new(item.clone())))
            }
        };
        let launch = Launch {
            env,
            exe,
            args,
            cwd: folder.path.clone(),
            timeout_s: 0, // Lifetime is controlled by the terminal tab and its approval.
        };
        let revisions = EntryPins::open(roots, &launch, harness.as_deref())?.revisions()?;
        Ok(Self {
            roots: roots.clone(),
            folder,
            checkout,
            scope,
            effect: Effect::Run(launch),
            harness,
            revisions,
        })
    }

    /// Checkout ID reviewed for this directory, or None for a saved project location.
    pub fn checkout(&self) -> Option<RootId> {
        self.checkout
    }

    /// Exact scope to stage, including the fresh task ID.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Exact program, arguments, working directory and environment for review and staging.
    pub fn effect(&self) -> &Effect {
        &self.effect
    }

    /// Consume a matching permit on a worker thread. Recheck and pin the source versions,
    /// directory identity and executable through process creation. Dimensions are in cells.
    pub fn launch(
        self,
        permit: Permit,
        rows: u16,
        cols: u16,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Terminal> {
        if permit.scope() != &self.scope || permit.effect() != &self.effect {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This approval belongs to another terminal. Review the session again.",
                    "批准与本次终端会话不符，请重新核对。"
                )
                .into(),
            ));
        }
        let Effect::Run(launch) = self.effect else {
            unreachable!()
        };
        let size = dimensions(rows, cols)?;
        let auth = permit.auth;
        let (child, script) = {
            let _lock = self.roots.serial()?;
            auth.check(Some(&self.roots))?;
            let _cwd = self.folder.pin()?;
            let selected = self.roots.validate_project_location(&launch.cwd)?;
            if let Some(id) = self.checkout {
                Self::checked_checkout(&self.roots, id, &selected)?;
            }
            let pins = EntryPins::open(&self.roots, &launch, self.harness.as_deref())?;
            if pins.revisions()? != self.revisions {
                return Err(DeskError::Conflict(
                    rd_core::tr!(
                        "The terminal program or entry script changed. Review the session again.",
                        "终端程序或入口脚本已更改，请重新核对会话。"
                    )
                    .into(),
                ));
            }
            let _inputs = auth.pin_inputs()?;
            (native::start(&launch, size, &auth)?, pins.script)
        };
        let (input, commands) = mpsc::sync_channel(64);
        let (events, output) = mpsc::sync_channel(64);
        let stop = input.clone();
        let cancel = auth.cancelled.child_token();
        let signal = cancel.clone();
        thread::Builder::new()
            .name("terminal-session".into())
            .spawn(move || {
                // Keep the authority registered for Gate::cancel until all process handles close.
                let result = supervise(child, commands, stop, &events, &signal, &*repaint);
                // Node and Bun open the script asynchronously after CreateProcessW returns.
                drop(script);
                drop(auth);
                signal.cancel();
                let event = match result {
                    Ok(code) => Output::Exited(code),
                    Err(error) => Output::Failed(error.to_string()),
                };
                if events.send(event).is_ok() {
                    repaint();
                }
            })?;
        Ok(Terminal {
            input,
            output,
            cancel,
        })
    }
}

/// Raw UTF-8/VT chunks (a scalar may span two chunks), followed by one terminal status.
#[derive(Debug)]
pub enum Output {
    Data(Vec<u8>),
    Exited(u32),
    Failed(String),
}

enum Input {
    Bytes(Vec<u8>),
    Resize(COORD),
    Stop,
}

/// Owns the session. Dropping it requests process-tree termination without waiting on UI.
pub struct Terminal {
    input: SyncSender<Input>,
    output: Receiver<Output>,
    cancel: CancellationToken,
}

impl Terminal {
    /// Enqueue user keystrokes without blocking. At most 64 KiB per write; a saturated
    /// input queue rejects the entire write rather than silently dropping a suffix.
    pub fn write(&self, data: Vec<u8>) -> Result<()> {
        if data.len() > 65_536 {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Paste at most 64 KiB at a time.",
                    "每次粘贴的内容不能超过 64 KiB。"
                )
                .into(),
            ));
        }
        self.submit(Input::Bytes(data))
    }

    /// Enqueue a resize in input order, in terminal cells (1–500 rows, 1–1000 columns).
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.submit(Input::Resize(dimensions(rows, cols)?))
    }

    fn submit(&self, input: Input) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        self.input.try_send(input).map_err(|error| match error {
            TrySendError::Disconnected(_) => DeskError::Cancelled,
            TrySendError::Full(_) => DeskError::Unavailable(
                rd_core::tr!(
                    "Terminal input is busy. Try again.",
                    "终端输入繁忙，请稍后重试。"
                )
                .into(),
            ),
        })
    }

    /// Disable input and request job termination. Keep draining until Exited or Failed
    /// before switching project; this call never blocks on a Windows process or pipe.
    pub fn stop(&self) {
        self.cancel.cancel();
    }

    /// Return the next output chunk or final status without waiting for the child.
    pub fn try_recv(&mut self) -> Option<Output> {
        self.output.try_recv().ok()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.stop();
    }
}

fn dimensions(rows: u16, cols: u16) -> Result<COORD> {
    if !(1..=500).contains(&rows) || !(1..=1000).contains(&cols) {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Invalid terminal size. Resize the panel.",
                "终端尺寸无效，请调整面板大小。"
            )
            .into(),
        ));
    }
    Ok(COORD {
        X: cols as i16,
        Y: rows as i16,
    })
}

fn supervise(
    child: native::Child,
    commands: Receiver<Input>,
    stop: SyncSender<Input>,
    events: &SyncSender<Output>,
    cancel: &CancellationToken,
    repaint: &(dyn Fn() + Send + Sync),
) -> Result<u32> {
    let native::Child {
        output,
        mut input,
        session,
    } = child;
    thread::scope(|scope| {
        let reader = thread::Builder::new()
            .name("terminal-output".into())
            .spawn_scoped(scope, || {
                let result = drain(output, events, cancel, repaint);
                if result.is_err() {
                    cancel.cancel();
                }
                result
            })?;
        // A blocking input write must not keep the console alive during shutdown. Only a
        // resize borrows a strong reference, so closing the console unblocks both pipes.
        let console = Arc::downgrade(&session.console);
        let writer = thread::Builder::new()
            .name("terminal-input".into())
            .spawn_scoped(scope, move || {
                while let Ok(command) = commands.recv() {
                    // A full queue cannot accept Stop. Detect closure before processing any
                    // queued keystrokes, including empty writes that would not touch the pipe.
                    if cancel.is_cancelled() || console.strong_count() == 0 {
                        break;
                    }
                    let result = match command {
                        Input::Bytes(bytes) => input.write_all(&bytes),
                        Input::Resize(size) => {
                            let Some(console) = console.upgrade() else {
                                break;
                            };
                            console.resize(size)
                        }
                        Input::Stop => break,
                    };
                    if let Err(error) = result {
                        cancel.cancel();
                        return Err(error);
                    }
                }
                Ok(())
            })?;
        let status = session.finish(cancel);
        // Release the empty job first, then the ConPTY. Its final frame must be drained
        // concurrently, even on pre-24H2 Windows where ClosePseudoConsole blocks.
        drop(session);
        let _ = stop.try_send(Input::Stop);
        let failed = |_| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "Terminal worker stopped unexpectedly.",
                    "终端工作线程异常停止。"
                )
                .into(),
            )
        };
        reader.join().map_err(failed)??;
        writer.join().map_err(failed)??;
        status
    })
}

fn drain(
    mut pipe: File,
    events: &SyncSender<Output>,
    cancel: &CancellationToken,
    repaint: &(dyn Fn() + Send + Sync),
) -> io::Result<()> {
    let mut bytes = [0; 8192];
    loop {
        let n = match pipe.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            other => other?,
        };
        let mut event = Output::Data(bytes[..n].to_vec());
        loop {
            match events.try_send(event) {
                Ok(()) => break,
                Err(TrySendError::Disconnected(_)) => return Ok(()),
                Err(TrySendError::Full(_)) if cancel.is_cancelled() => return Ok(()),
                Err(TrySendError::Full(pending)) => {
                    // Backpressure preserves VT state. Recheck cancellation even if the view
                    // is hidden and never consumes another chunk.
                    event = pending;
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        repaint();
    }
}
