use crate::Permit;
use crate::gate::Authority;
use crate::paths::{Access, Dir, absolute, open_pinned};
use process_wrap::tokio::{ChildWrapper, CommandWrap, CreationFlags, JobObject, KillOnDrop};
use rd_core::{DeskError, Effect, Launch, Result, Stream, TaskId};
use std::collections::HashSet;
use std::env;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Raw output with zero-based step and per-stream chunk sequence. Bytes may split a UTF-8 scalar.
#[derive(Debug)]
pub struct ProcessEvent {
    pub task_id: TaskId,
    pub step: usize,
    pub stream: Stream,
    pub seq: u64,
    pub bytes: Vec<u8>,
}

fn validate(launch: &Launch) -> Result<()> {
    let exe = absolute(&launch.exe, Access::Tool)?;
    absolute(&launch.cwd, Access::Material)?;
    let name = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !name.ends_with(".exe")
        || matches!(
            name.as_str(),
            "cmd.exe"
                | "powershell.exe"
                | "powershell_ise.exe"
                | "pwsh.exe"
                | "wscript.exe"
                | "cscript.exe"
                | "mshta.exe"
                | "llama-server.exe"
        )
    {
        return Err(DeskError::Denied(
            rd_core::tr!("Choose a local .exe directly, not a shell or managed model launcher.", "请选择明确的本地程序 .exe，不通过命令解释器或托管模型入口运行").into(),
        ));
    }
    if launch.timeout_s == 0
        || std::time::Instant::now()
            .checked_add(Duration::from_secs(launch.timeout_s))
            .is_none()
        || launch.args.iter().any(|s| s.contains('\0'))
    {
        return Err(DeskError::Invalid(
            rd_core::tr!("Check the arguments and set a positive timeout in seconds.", "请检查程序参数和以秒为单位的正数超时值").into(),
        ));
    }
    let mut names = HashSet::new();
    for (key, value) in &launch.env {
        let key = key.to_uppercase();
        if key.is_empty()
            || key.contains(['\0', '='])
            || value.contains('\0')
            || key.starts_with("LLAMA_")
            || key.ends_with("API_KEY")
            || key.ends_with("AUTH_TOKEN")
            || !names.insert(key)
        {
            return Err(DeskError::Denied(
                rd_core::tr!("Remove secrets, reserved names and duplicate environment variables.", "请移除密钥、保留项或重复的环境变量").into(),
            ));
        }
    }
    Ok(())
}

/// Private common spawn primitive; the only token-bearing caller is the fixed managed launcher.
pub(crate) fn job(launch: &Launch, token: Option<&str>) -> Result<Box<dyn ChildWrapper>> {
    let mut command = CommandWrap::with_new(&launch.exe, |cmd| {
        cmd.args(&launch.args)
            .current_dir(&launch.cwd)
            .env_clear()
            .stdin(Stdio::null());
        for key in [
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        if let Some(token) = token {
            if let Some(root) = env::var_os("SystemRoot") {
                cmd.env("PATH", PathBuf::from(root).join("System32"));
            }
            cmd.env("LLAMA_API_KEY", token)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        } else {
            // Keep Windows SDK discovery working: without ProgramData rustc can
            // resolve Git's unrelated `link.exe` instead of the MSVC linker.
            for key in [
                "PATH",
                "ProgramData",
                "ProgramFiles",
                "ProgramFiles(x86)",
                "ProgramW6432",
                "SystemDrive",
                "PROCESSOR_ARCHITECTURE",
            ] {
                if let Some(value) = env::var_os(key) {
                    cmd.env(key, value);
                }
            }
            cmd.envs(&launch.env)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        }
    });
    // JobObject starts suspended and resumes only after successful assignment. Never retry bare.
    command
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(KillOnDrop)
        .wrap(JobObject)
        .spawn()
        .map_err(|e| {
            DeskError::Unavailable(rd_core::trf!(
                "Could not start managed job: {e}. Check the program path, permissions and system job limits.",
                "启动受管作业失败：{e}。请检查程序路径、权限与系统作业限制"
            ))
        })
}

pub(crate) async fn terminate(child: &mut dyn ChildWrapper) -> Result<()> {
    if child.try_wait()?.is_none() {
        child.start_kill()?;
        child.wait().await?;
    }
    Ok(())
}

async fn drain(
    mut pipe: impl AsyncRead + Unpin,
    tx: &Sender<ProcessEvent>,
    task_id: TaskId,
    step: usize,
    stream: Stream,
) -> io::Result<()> {
    let mut seq = 0;
    loop {
        let mut bytes = Vec::with_capacity(8192);
        if pipe.read_buf(&mut bytes).await? == 0 {
            return Ok(());
        }
        tx.send(ProcessEvent {
            task_id,
            step,
            stream: stream.clone(),
            seq,
            bytes,
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, rd_core::tr!("Log receiver stopped. Job interrupted.", "日志接收已停止，作业被中断")))?;
        seq += 1;
    }
}

async fn run_step(
    mut child: Box<dyn ChildWrapper>,
    step: usize,
    timeout_s: u64,
    auth: &Authority,
    cancel: &CancellationToken,
    events: &Sender<ProcessEvent>,
) -> Result<i32> {
    let out = child
        .stdout()
        .take()
        .ok_or_else(|| DeskError::Unavailable(rd_core::tr!("Cannot read standard output.", "无法接收标准输出").into()))?;
    let err = child
        .stderr()
        .take()
        .ok_or_else(|| DeskError::Unavailable(rd_core::tr!("Cannot read standard error.", "无法接收标准错误").into()))?;
    let task = auth.scope.task_id;
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(DeskError::Cancelled),
        _ = auth.cancelled.cancelled() => Err(DeskError::Cancelled),
        _ = tokio::time::sleep(Duration::from_secs(timeout_s)) => {
            Err(DeskError::Io(io::Error::new(io::ErrorKind::TimedOut, rd_core::tr!("Program timed out. Process tree stopped.", "程序超时，已停止作业树"))))
        }
        outcome = async {
            tokio::try_join!(
                child.wait(),
                drain(out, events, task, step, Stream::Stdout),
                drain(err, events, task, step, Stream::Stderr),
            )
        } => match outcome {
            Ok((status, (), ())) => status.code().ok_or_else(|| DeskError::Unavailable(rd_core::tr!("No exit code. Check the logs.", "未取得程序退出码，请检查日志").into())),
            Err(error) => Err(error.into()),
        },
    };
    if result.is_err() {
        terminate(child.as_mut()).await?;
    }
    result
}

/// Run only the approved argv. Drain `events` concurrently; any nonzero exit stops a batch.
pub async fn spawn_approved(
    permit: Permit,
    cancel: CancellationToken,
    events: Sender<ProcessEvent>,
) -> Result<i32> {
    spawn_checked(permit, cancel, events, |_, _| Ok(())).await
}

/// Recheck the gate, inputs, and caller's preflight before each zero-based step. Timeouts are
/// `DeskError::Io` with `ErrorKind::TimedOut`. Cancellation kills and waits for the entire job.
pub async fn spawn_checked(
    permit: Permit,
    cancel: CancellationToken,
    events: Sender<ProcessEvent>,
    mut before: impl FnMut(usize, &Launch) -> Result<()> + Send,
) -> Result<i32> {
    let launches = match &permit.effect {
        Effect::Run(run) => std::slice::from_ref(run),
        Effect::Build(batch) if !batch.is_empty() => batch.as_slice(),
        _ => {
            return Err(DeskError::Denied(
                rd_core::tr!("Approval includes no executable. Review the command again.", "这次批准不含可执行的程序，请重新核对命令").into(),
            ));
        }
    };
    for launch in launches {
        validate(launch)?;
    }
    for (step, launch) in launches.iter().enumerate() {
        if cancel.is_cancelled() || permit.auth.cancelled.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        permit.auth.check_live()?;
        let child = {
            let (_exe_dir, _exe) = open_pinned(&launch.exe, Access::Tool)?;
            let _cwd = Dir::open(&launch.cwd, Access::Material)?;
            before(step, launch)?;
            // The callback may take time. Hash only after it returns, then hold every source
            // without write/delete sharing across CreateProcess and job assignment.
            let _inputs = if permit.auth.scope.revisions.is_empty() {
                Vec::new()
            } else {
                let auth = Arc::clone(&permit.auth);
                tokio::task::spawn_blocking(move || auth.pin_inputs())
                    .await
                    .map_err(|_| {
                        DeskError::Unavailable(rd_core::tr!("Cannot verify the source. Reopen the workspace.", "无法核对来源，请重新打开工作区").into())
                    })??
            };
            if cancel.is_cancelled() || permit.auth.cancelled.is_cancelled() {
                return Err(DeskError::Cancelled);
            }
            permit.auth.start_job()?;
            job(launch, None)?
        };
        let status = run_step(
            child,
            step,
            launch.timeout_s,
            &permit.auth,
            &cancel,
            &events,
        )
        .await?;
        if status != 0 {
            return Ok(status);
        }
    }
    Ok(0)
}
