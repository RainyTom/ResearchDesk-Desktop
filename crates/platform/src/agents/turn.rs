//! One approved stdin exchange. Neither pipe is connected to the experiment log.
use super::protocol::{CODEX_EFFORT, CodexSession, CodexStep};
use super::{Harness, Installation, LaunchSpec, Program, Protocol, discovery::validate_program};
use crate::{
    Permit, Roots,
    paths::{Access, Dir, absolute, open_pinned},
    process::terminate,
};
use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
use rd_core::{DeskError, Effect, Launch, OutputDetails, Result, Revision};
use std::{
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const STDIN_SHA: &str = "RD_STDIN_SHA256";
const EXE_SHA: &str = "RD_EXE_SHA256";
const SCRIPT_SHA: &str = "RD_SCRIPT_SHA256";
const VERSION_CHECK: &str = "RD_OPENCODE_VERSION_CHECK";
const CODEX_MODEL: &str = "RD_CODEX_MODEL";
const PI_PROXY: &str = "PI_PROXY";
const MAX_STDOUT: u64 = 8 * 1024 * 1024;
const MAX_STDERR: u64 = 2 * 1024 * 1024;

/// An immutable, single-use request. Only its launch manifest is safe to record.
pub struct Turn {
    roots: Roots,
    kind: Harness,
    launch: Launch,
    prompt: String,
}

/// Hold both the file and all its parent directories against replacement.
type Pinned = (Dir, File);

fn require_external(roots: &Roots, exe: &Path, script: Option<&Path>) -> Result<()> {
    // Compare normalized DOS paths, including for a verbatim-path installation.
    for path in std::iter::once(exe).chain(script) {
        roots.require_outside(&absolute(path, Access::Harness)?)?;
    }
    Ok(())
}

fn fingerprint(path: &Path) -> Result<(Pinned, String)> {
    let pin = open_pinned(path, Access::Harness)?;
    let sha = Revision::reader(&pin.1)?;
    Ok((pin, sha.to_string()))
}

fn unsupported_omp_proxy() -> DeskError {
    DeskError::Invalid(rd_core::tr!(
        "PI_PROXY is set but is not a supported anonymous loopback proxy. Set PI_PROXY to http://127.0.0.1:<port> or unset it, then review the request again.",
        "PI_PROXY 已设置，但不是支持的匿名回环代理。请将 PI_PROXY 设置为 http://127.0.0.1:<port>，或取消设置后重新核对请求。"
    ).into())
}

fn configured_pi_proxy() -> Result<Option<String>> {
    match env::var(PI_PROXY) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(unsupported_omp_proxy()),
    }
}

/// Preserve only a complete anonymous `http://127.0.0.1:<port>` URL (optional trailing slash).
fn omp_launch_proxy(kind: Harness, configured: Option<String>) -> Result<Option<String>> {
    if kind != Harness::Omp {
        return Ok(None);
    }
    let Some(value) = configured else {
        return Ok(None);
    };
    let rest = value
        .strip_prefix("http://127.0.0.1:")
        .map(|rest| rest.strip_suffix('/').unwrap_or(rest))
        .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(unsupported_omp_proxy)?;
    if rest.parse::<u16>().ok().filter(|port| *port > 0).is_none() {
        return Err(unsupported_omp_proxy());
    }
    Ok(Some(value))
}

fn omp_proxy_unchanged(
    kind: Harness,
    bound: Option<&str>,
    configured: Option<String>,
) -> Result<()> {
    if kind != Harness::Omp || bound == configured.as_deref() {
        return Ok(());
    }
    Err(DeskError::Denied(rd_core::tr!(
        "PI_PROXY changed since this request was reviewed. Review the OMP request again before sending.",
        "PI_PROXY 自本次请求核对后已变化。发送前请重新核对 OMP 请求。"
    ).into()))
}

impl Turn {
    /// Validate a discovered CLI and hash its entry points without creating a directory or process.
    pub fn prepare(
        roots: &Roots,
        data: &Path,
        installation: &Installation,
        model: &str,
        prompt: String,
    ) -> Result<Self> {
        Self::prepare_with_effort(
            roots,
            data,
            installation,
            model,
            rd_core::ReasoningEffort::Default,
            prompt,
        )
    }

    /// Freeze a supported one-turn setting into the same manifest as the approved stdin digest.
    pub fn prepare_with_effort(
        roots: &Roots,
        data: &Path,
        installation: &Installation,
        model: &str,
        effort: rd_core::ReasoningEffort,
        prompt: String,
    ) -> Result<Self> {
        let kind = installation.kind;
        let mut spec = Protocol::spec_with_effort(kind, model, effort)?;
        super::verify_profile(installation, roots)?;
        spec.env.extend(
            installation
                .profile
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        // PI_PROXY is frozen into Launch.env here only for OMP, so it is previewable
        // and approval-bound; it is never read implicitly from the parent at spawn.
        if kind == Harness::Omp {
            if let Some(proxy) = omp_launch_proxy(kind, configured_pi_proxy()?)? {
                spec.env.insert(PI_PROXY.into(), proxy);
            }
        }
        if kind == Harness::Codex {
            // Codex selects its model in thread/start, not on the command line.
            spec.env.insert(CODEX_MODEL.into(), model.into());
        }
        validate_program(kind, &installation.program)?;
        Self::freeze(roots, data, kind, &installation.program, spec, prompt)
    }

    fn freeze(
        roots: &Roots,
        data: &Path,
        kind: Harness,
        program: &Program,
        mut spec: LaunchSpec,
        prompt: String,
    ) -> Result<Self> {
        if prompt.trim().is_empty() || prompt.contains('\0') {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Enter a nonempty text prompt without NUL characters.",
                    "请输入非空文本，且不要包含空字符。"
                )
                .into(),
            ));
        }
        require_external(roots, &program.exe, program.script.as_deref())?;
        let cwd = roots
            .validate_data_dir(data)?
            .join(format!("rd-turn-{}", uuid::Uuid::new_v4()));
        spec.env.insert(
            STDIN_SHA.into(),
            Revision::of(prompt.as_bytes()).to_string(),
        );
        spec.env
            .insert(EXE_SHA.into(), fingerprint(&program.exe)?.1);
        if kind == Harness::OpenCode {
            spec.env.insert(
                VERSION_CHECK.into(),
                "--version (stdin empty; 10s); stable >=2.2.6, <3.0.0".into(),
            );
        }
        if let Some(script) = &program.script {
            spec.env.insert(SCRIPT_SHA.into(), fingerprint(script)?.1);
            // open_pinned has already required a UTF-8 local absolute path.
            spec.args.insert(0, script.to_str().unwrap().to_owned());
        }
        Ok(Self {
            roots: roots.clone(),
            kind,
            launch: Launch {
                exe: program.exe.clone(),
                args: spec.args,
                cwd,
                env: spec.env,
                timeout_s: 300,
            },
            prompt,
        })
    }

    /// Exact run effect to display and stage in the workspace gate.
    pub fn launch(&self) -> &Launch {
        &self.launch
    }

    /// Exact UTF-8 stdin for private disclosure review, including whitespace.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    fn check_locations(&self) -> Result<()> {
        let script = self
            .launch
            .env
            .contains_key(SCRIPT_SHA)
            .then(|| Path::new(&self.launch.args[0]));
        require_external(&self.roots, &self.launch.exe, script)?;
        super::check_overrides(self.kind, &self.launch.env, &self.roots)
    }

    fn pin_program(&self) -> Result<(Pinned, Option<Pinned>)> {
        let verify = |path: &Path, expected: &str| {
            let (pin, actual) = fingerprint(path)?;
            if expected != actual {
                return Err(DeskError::Conflict(
                    rd_core::tr!(
                        "The CLI or its script changed. Review the installation again.",
                        "程序或入口脚本已变化，请重新核对安装。"
                    )
                    .into(),
                ));
            }
            Ok(pin)
        };
        let exe = verify(&self.launch.exe, &self.launch.env[EXE_SHA])?;
        let script = self
            .launch
            .env
            .get(SCRIPT_SHA)
            .map(|sha| verify(Path::new(&self.launch.args[0]), sha))
            .transpose()?;
        self.check_locations()?;
        Ok((exe, script))
    }

    /// Consume the matching approval and return only the decoded answer. Never retry a send.
    pub async fn run(self, permit: Permit, cancel: CancellationToken) -> Result<String> {
        self.run_checked(permit, cancel, || Ok(())).await
    }

    /// Recheck desktop opt-in after the potentially slow file hashes, before creating a process.
    /// The blocking callback may veto a launch but cannot change any approved field.
    pub async fn run_checked(
        self,
        permit: Permit,
        cancel: CancellationToken,
        check: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<String> {
        self.run_checked_with_details(permit, cancel, check)
            .await
            .map(|(answer, _)| answer)
    }

    /// Consume the same single-use permit and return public display details separately.
    pub async fn run_checked_with_details(
        self,
        permit: Permit,
        cancel: CancellationToken,
        check: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<(String, OutputDetails)> {
        if !matches!(permit.effect(), Effect::Run(launch) if launch == &self.launch) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Approval does not match this CLI request. Review it again.",
                    "本次批准与命令行请求不符，请重新核对。"
                )
                .into(),
            ));
        }
        let auth = permit.auth;
        if cancel.is_cancelled() || auth.cancelled.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        // Re-read only to verify the reviewed value, never to adopt a new one.
        if self.kind == Harness::Omp {
            omp_proxy_unchanged(
                self.kind,
                self.launch.env.get(PI_PROXY).map(String::as_str),
                configured_pi_proxy()?,
            )?;
        }
        let preflight = auth.clone();
        let (turn, _program, _inputs) = tokio::task::spawn_blocking(move || {
            preflight.check(Some(&self.roots))?;
            let inputs = preflight.pin_inputs()?;
            let program = self.pin_program()?;
            check()?;
            Ok::<_, DeskError>((self, program, inputs))
        })
        .await
        .map_err(|_| transport_error())??;

        let launch = &turn.launch;
        let mut dir = Dir::open(launch.cwd.parent().unwrap(), Access::Material)?;
        turn.roots.validate_data_dir(&dir.path)?;
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        auth.check_live()?;
        dir.create_child(launch.cwd.file_name().unwrap().to_str().unwrap())?;
        // Reverse drop order: unpin the directory before attempting empty-only removal.
        let _cleanup = PrivateDir(&launch.cwd);
        let _cwd = dir;
        require_empty(&launch.cwd)?;
        // The registry may have changed while the blocking preflight returned to Tokio.
        turn.check_locations()?;
        auth.start_job()?;
        if turn.kind == Harness::OpenCode {
            // Both invocations share the same pinned files and directory. The probe receives
            // neither the selected model nor disclosure metadata nor any stdin bytes.
            let probe = version_probe(launch);
            let version = exchange(&probe, "", &cancel, &auth.cancelled).await?;
            check_opencode_version(&version)?;
            require_empty(&launch.cwd)?;
            turn.check_locations()?;
            auth.check_live()?;
        }
        if turn.kind == Harness::Codex {
            let model = &launch.env[CODEX_MODEL];
            return run_job(
                launch,
                &cancel,
                &auth.cancelled,
                Finish::StopServer,
                |stdin, stdout| {
                    codex_session(
                        stdin,
                        stdout,
                        model,
                        launch.env.get(CODEX_EFFORT).map(String::as_str),
                        &turn.prompt,
                    )
                },
            )
            .await;
        }
        let start = Instant::now();
        let out = exchange(launch, &turn.prompt, &cancel, &auth.cancelled).await?;
        let (answer, mut details) = Protocol::decode_with_details(turn.kind, &out)?;
        details.metrics_mut().elapsed_ms = start.elapsed().as_millis().try_into().ok();
        Ok((answer, details))
    }
}

fn require_empty(cwd: &Path) -> Result<()> {
    if fs::read_dir(cwd)?.next().is_some() {
        return Err(DeskError::Conflict(
            rd_core::tr!(
                "The CLI working folder is not empty. Launch cancelled.",
                "命令行工作目录非空，已取消启动。"
            )
            .into(),
        ));
    }
    Ok(())
}

fn version_probe(launch: &Launch) -> Launch {
    let mut args = Vec::with_capacity(2);
    if launch.env.contains_key(SCRIPT_SHA) {
        args.push(launch.args[0].clone());
    }
    args.push("--version".into());
    Launch {
        exe: launch.exe.clone(),
        args,
        cwd: launch.cwd.clone(),
        env: super::profile_keys(Harness::OpenCode)
            .iter()
            .filter_map(|&key| launch.env.get_key_value(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        timeout_s: 10,
    }
}

// Accept one stable SemVer line, optionally with valid build metadata. Never pick
// a plausible substring out of a warning, prerelease tag or multi-line response.
fn stable_release(raw: &[u8]) -> Option<(u64, u64, u64)> {
    let text = std::str::from_utf8(raw).ok()?;
    let line = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    let core = if let Some((core, build)) = line.split_once('+') {
        if !build
            .split('.')
            .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return None;
        }
        core
    } else {
        line
    };
    let mut fields = core.split('.');
    let mut number = || {
        let field = fields.next()?;
        if (field.len() > 1 && field.starts_with('0')) || !field.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        field.parse::<u64>().ok()
    };
    let release = (number()?, number()?, number()?);
    fields.next().is_none().then_some(release)
}

fn check_opencode_version(raw: &[u8]) -> Result<()> {
    if matches!(stable_release(raw), Some((2, minor, patch)) if (minor, patch) >= (2, 6)) {
        return Ok(());
    }
    Err(DeskError::Denied(
        rd_core::tr!(
            "OpenCode requires a verified stable version >=2.2.6 and <3.0.0. No prompt was sent.",
            "仅支持已核验的 OpenCode 稳定版（>=2.2.6 且 <3.0.0）。未发送提示词。"
        )
        .into(),
    ))
}

struct PrivateDir<'a>(&'a Path);

impl Drop for PrivateDir<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir(self.0);
    }
}

fn transport_error() -> DeskError {
    DeskError::Unavailable(
        rd_core::tr!(
            "CLI request failed. Check installation, sign-in and model access.",
            "命令行请求失败，请检查程序安装、登录状态与模型权限。"
        )
        .into(),
    )
}

async fn exchange(
    launch: &Launch,
    prompt: &str,
    cancel: &CancellationToken,
    revoked: &CancellationToken,
) -> Result<Vec<u8>> {
    run_job(
        launch,
        cancel,
        revoked,
        Finish::WaitForExit,
        |mut stdin, stdout| async move {
            let mut answer = Vec::new();
            tokio::try_join!(
                async move {
                    stdin.write_all(prompt.as_bytes()).await?;
                    stdin.shutdown().await
                },
                async {
                    stdout.take(MAX_STDOUT + 1).read_to_end(&mut answer).await?;
                    check_limit(answer.len() as u64, MAX_STDOUT)
                },
            )
            .map_err(pipe_error)?;
            Ok(answer)
        },
    )
    .await
}

async fn codex_session(
    mut stdin: impl AsyncWrite + Unpin,
    stdout: impl AsyncRead + Unpin,
    model: &str,
    effort: Option<&str>,
    prompt: &str,
) -> Result<(String, OutputDetails)> {
    let mut session = CodexSession::new(model, effort);
    stdin
        .write_all(session.initialize().as_bytes())
        .await
        .map_err(pipe_error)?;
    stdin.flush().await.map_err(pipe_error)?;
    let mut input = BufReader::new(stdout.take(MAX_STDOUT + 1));
    let mut line = Vec::new();
    let mut received = 0;
    let mut sent_at = None;
    loop {
        line.clear();
        received += input
            .read_until(b'\n', &mut line)
            .await
            .map_err(pipe_error)? as u64;
        check_limit(received, MAX_STDOUT).map_err(pipe_error)?;
        if line.pop() != Some(b'\n') {
            return Err(DeskError::Protocol(
                rd_core::tr!(
                    "Codex closed the connection before completing the turn.",
                    "Codex 在本轮完成前关闭了连接。"
                )
                .into(),
            ));
        }
        let frame = line.strip_suffix(b"\r").unwrap_or(&line);
        let message = match session.receive(frame, prompt)? {
            CodexStep::Wait => continue,
            CodexStep::Send(message) => message,
            CodexStep::SendPrompt(message) if sent_at.is_none() => {
                // Even if the handshake fit in a single buffered read, poll the biased
                // cancellation/timeout branches again before the first disclosure.
                tokio::task::yield_now().await;
                sent_at = Some(Instant::now());
                message
            }
            CodexStep::Done(answer, mut details) => {
                let start = sent_at.ok_or_else(transport_error)?;
                details.metrics_mut().elapsed_ms = start.elapsed().as_millis().try_into().ok();
                return Ok((answer, details));
            }
            _ => return Err(transport_error()),
        };
        stdin
            .write_all(message.as_bytes())
            .await
            .map_err(pipe_error)?;
        stdin.flush().await.map_err(pipe_error)?;
    }
}

fn pipe_error(error: io::Error) -> DeskError {
    if error.kind() == io::ErrorKind::FileTooLarge {
        return DeskError::Protocol(
            rd_core::tr!(
                "CLI output exceeded the limit. Request a shorter response.",
                "命令行输出超出上限，请缩短回复。"
            )
            .into(),
        );
    }
    transport_error()
}

#[derive(Clone, Copy)]
enum Finish {
    WaitForExit,
    StopServer,
}

async fn run_job<T, F: Future<Output = Result<T>>>(
    launch: &Launch,
    cancel: &CancellationToken,
    revoked: &CancellationToken,
    finish: Finish,
    communicate: impl FnOnce(ChildStdin, ChildStdout) -> F,
) -> Result<T> {
    if cancel.is_cancelled() || revoked.is_cancelled() {
        return Err(DeskError::Cancelled);
    }
    let mut command = CommandWrap::with_new(&launch.exe, |cmd| {
        cmd.args(&launch.args)
            .current_dir(&launch.cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
        if let Some(root) = env::var_os("SystemRoot") {
            cmd.env("PATH", PathBuf::from(root).join("System32"));
        }
        // RD_* are gate metadata, not protocol settings. In particular, send no digest
        // of private material to an app-server before its isolation handshake.
        cmd.envs(launch.env.iter().filter(|(key, _)| !key.starts_with("RD_")));
    });
    let mut child = command
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(KillOnDrop)
        .wrap(JobObject)
        .spawn()
        .map_err(|_| transport_error())?;
    let stdin = child.stdin().take().ok_or_else(transport_error)?;
    let stdout = child.stdout().take().ok_or_else(transport_error)?;
    let stderr = child.stderr().take().ok_or_else(transport_error)?;
    let conversation = communicate(stdin, stdout);
    let diagnostics = async {
        let n = tokio::io::copy(&mut stderr.take(MAX_STDERR + 1), &mut tokio::io::sink())
            .await
            .map_err(pipe_error)?;
        check_limit(n, MAX_STDERR).map_err(pipe_error)
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(DeskError::Cancelled),
        _ = revoked.cancelled() => Err(DeskError::Cancelled),
        _ = tokio::time::sleep(Duration::from_secs(launch.timeout_s)) => {
            Err(DeskError::Io(io::Error::new(io::ErrorKind::TimedOut, rd_core::tr!(
                "CLI request timed out. The job was stopped.",
                "命令行请求超时，已停止作业。"
            ))))
        }
        result = async {
            match finish {
                Finish::WaitForExit => {
                    let wait = async { child.wait().await.map_err(pipe_error) };
                    let (status, (), answer) = tokio::try_join!(wait, diagnostics, conversation)?;
                    if !status.success() {
                        return Err(transport_error());
                    }
                    Ok(answer)
                }
                Finish::StopServer => {
                    // The server keeps running after turn/completed. Drain stderr alongside
                    // the protocol, but neither EOF nor a clean exit is an answer.
                    tokio::select! {
                        biased;
                        Err(error) = diagnostics => Err(error),
                        answer = conversation => answer,
                    }
                }
            }
        } => result,
    };
    if result.is_err() || matches!(finish, Finish::StopServer) {
        terminate(child.as_mut())
            .await
            .map_err(|_| transport_error())?;
    }
    result
}

fn check_limit(size: u64, max: u64) -> io::Result<()> {
    if size > max {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gate;
    use rd_core::{Decision, Scope};
    use std::io::{Read, Write};

    // The same test executable doubles as a local pipe peer. No CLI or account is involved.
    #[test]
    fn local_pipe_peer() {
        let Ok(mode) = std::env::var("TEST_PIPE_MODE") else {
            return;
        };
        assert_eq!(
            std::env::current_dir().unwrap().read_dir().unwrap().count(),
            0
        );
        assert!(std::env::var_os("NODE_OPTIONS").is_none());
        assert!(std::env::var_os(STDIN_SHA).is_none());
        assert_eq!(
            std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap(),
            std::env::current_dir().unwrap(),
        );
        std::io::stderr().write_all(&[b'x'; 128 * 1024]).unwrap();
        eprintln!("sensitive diagnostic");
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes).unwrap();
        println!("received:{}", Revision::of(&bytes));
        match mode.as_str() {
            "fail" => panic!("sensitive failure"),
            "wait" => std::thread::sleep(Duration::from_secs(30)),
            "overflow" => {
                let mut err = std::io::stderr().lock();
                for _ in 0..40 {
                    err.write_all(&[b'x'; 65536]).unwrap();
                }
            }
            "echo" => (),
            _ => panic!("invalid fixture mode"),
        }
    }

    fn fixture(dir: &Path, mode: &str) -> Launch {
        Launch {
            exe: std::env::current_exe().unwrap(),
            args: vec![
                "--exact".into(),
                format!(
                    "{}::local_pipe_peer",
                    module_path!().split_once("::").unwrap().1
                ),
                "--nocapture".into(),
            ],
            env: [
                ("TEST_PIPE_MODE".into(), mode.into()),
                ("CODEX_HOME".into(), dir.to_str().unwrap().into()),
                (STDIN_SHA.into(), Revision::of(b"private").to_string()),
            ]
            .into(),
            cwd: dir.to_owned(),
            timeout_s: 10,
        }
    }

    #[test]
    fn omp_proxy_is_loopback_only_and_never_leaks_or_changes_silently() {
        assert_eq!(omp_launch_proxy(Harness::Omp, None).unwrap(), None);
        for valid in ["http://127.0.0.1:1", "http://127.0.0.1:65535/"] {
            assert_eq!(
                omp_launch_proxy(Harness::Omp, Some(valid.into())).unwrap(),
                Some(valid.into())
            );
        }
        for invalid in [
            "",
            "https://127.0.0.1:7890",
            "http://localhost:7890",
            "http://[::1]:7890",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:7890/path",
            "http://127.0.0.1:7890?x=1",
            "http://127.0.0.1:7890//",
            "http://user:secret@127.0.0.1:7890",
            "http://127.0.0.1:7890@evil.example",
        ] {
            let err = omp_launch_proxy(Harness::Omp, Some(invalid.into())).unwrap_err();
            if !invalid.is_empty() {
                assert!(!err.to_string().contains(invalid));
            }
        }
        for kind in [Harness::Codex, Harness::OpenCode] {
            assert_eq!(
                omp_launch_proxy(kind, Some("http://127.0.0.1:7890".into())).unwrap(),
                None
            );
            assert_eq!(
                omp_launch_proxy(kind, Some("http://user:secret@127.0.0.1:7890".into())).unwrap(),
                None
            );
            omp_proxy_unchanged(kind, None, Some("http://127.0.0.1:7890".into())).unwrap();
        }
        omp_proxy_unchanged(Harness::Omp, None, None).unwrap();
        omp_proxy_unchanged(
            Harness::Omp,
            Some("http://127.0.0.1:7890"),
            Some("http://127.0.0.1:7890".into()),
        )
        .unwrap();
        for (bound, configured) in [
            (None, Some("http://127.0.0.1:7890".to_string())),
            (Some("http://127.0.0.1:7890"), None),
            (
                Some("http://127.0.0.1:7890"),
                Some("http://127.0.0.1:7891".to_string()),
            ),
            (
                Some("http://127.0.0.1:7890"),
                Some("http://user:secret@127.0.0.1:7890".to_string()),
            ),
        ] {
            let err = omp_proxy_unchanged(Harness::Omp, bound, configured).unwrap_err();
            assert!(!err.to_string().contains("secret"));
            assert!(!err.to_string().contains("7891"));
        }
    }

    #[tokio::test]
    async fn stdin_is_exact_and_stderr_never_reaches_the_answer_or_error() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let prompt = "资料\r\n\" --other & | ".repeat(16_384);
        let out = exchange(&fixture(dir.path(), "echo"), &prompt, &cancel, &cancel)
            .await
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!("received:{}", Revision::of(prompt.as_bytes()))));
        assert!(!text.contains("sensitive"));
        let err = exchange(&fixture(dir.path(), "fail"), &prompt, &cancel, &cancel)
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("sensitive"));
    }

    #[tokio::test]
    async fn oversized_diagnostics_fail_even_with_valid_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let result = exchange(
            &fixture(dir.path(), "overflow"),
            "message",
            &cancel,
            &cancel,
        )
        .await;
        assert!(matches!(result, Err(DeskError::Protocol(_))));
    }

    #[tokio::test]
    async fn revocation_interrupts_a_waiting_peer() {
        let dir = tempfile::tempdir().unwrap();
        let launch = fixture(dir.path(), "wait");
        let cancel = CancellationToken::new();
        let revoked = CancellationToken::new();
        let (result, ()) = tokio::join!(exchange(&launch, "message", &cancel, &revoked), async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            revoked.cancel();
        });
        assert!(matches!(result, Err(DeskError::Cancelled)));
    }

    #[tokio::test]
    async fn codex_eof_during_handshake_never_sends_the_prompt() {
        let (client, server) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(client);
        let (mut incoming, outgoing) = tokio::io::split(server);
        let prompt = "private_material_not_for_initialization";
        let (result, sent) = tokio::join!(
            codex_session(writer, reader, "test-model", None, prompt),
            async {
                let mut outgoing = outgoing;
                outgoing.shutdown().await.unwrap();
                let mut sent = String::new();
                incoming.read_to_string(&mut sent).await.unwrap();
                sent
            }
        );
        assert!(result.is_err());
        assert!(sent.contains("initialize"));
        assert!(!sent.contains(prompt));
    }

    #[tokio::test]
    async fn codex_discloses_only_after_the_isolation_echo_and_requires_completion() {
        let frames = concat!(
            "{\"id\":1,\"result\":{\"userAgent\":\"codex\"}}\r\n",
            "{\"id\":2,\"result\":{\"isolatedDynamicTools\":true,\"model\":\"gpt-5\",",
            "\"thread\":{\"id\":\"t\",\"ephemeral\":true,\"turns\":[]},\"instructionSources\":[]}}\n",
            "{\"id\":3,\"result\":{\"turn\":{\"id\":\"u\",\"status\":\"inProgress\"}}}\n",
            "{\"method\":\"item/completed\",\"params\":{\"threadId\":\"t\",\"turnId\":\"u\",",
            "\"item\":{\"type\":\"agentMessage\",\"phase\":\"final_answer\",\"text\":\"OK\"}}}\n",
            "{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"t\",",
            "\"turn\":{\"id\":\"u\",\"status\":\"completed\"}}}\n",
        );
        let prompt = "private_prompt_485";
        let mut sent = Vec::new();
        let missing = frames.replace("\"isolatedDynamicTools\":true,", "");
        assert!(
            codex_session(&mut sent, missing.as_bytes(), "gpt-5", Some("high"), prompt)
                .await
                .is_err()
        );
        let preflight = std::str::from_utf8(&sent).unwrap();
        assert!(preflight.contains("thread/start"));
        assert!(!preflight.contains(prompt));
        sent.clear();
        let partial = frames.rsplit_once("\n{").unwrap().0;
        assert!(
            codex_session(&mut sent, partial.as_bytes(), "gpt-5", None, prompt)
                .await
                .is_err()
        );
        sent.clear();
        let (reply, details) =
            codex_session(&mut sent, frames.as_bytes(), "gpt-5", Some("high"), prompt)
                .await
                .unwrap();
        assert_eq!(reply, "OK");
        assert!(details.summary().is_none());
        let metrics = details.metrics().unwrap();
        assert_eq!(metrics.reported(), Some("gpt-5"));
        assert!(metrics.elapsed_ms.is_some());
        assert_eq!(metrics.output, None);
        assert_eq!(metrics.rate(), None);
        let sent = std::str::from_utf8(&sent).unwrap();
        assert_eq!(sent.matches(prompt).count(), 1);
        assert!(sent.find("thread/start").unwrap() < sent.find(prompt).unwrap());
        let turn: serde_json::Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        assert_eq!(turn["method"], "turn/start");
        assert_eq!(turn["params"]["effort"], "high");
    }

    #[test]
    fn opencode_requires_an_unambiguous_stable_supported_release() {
        for raw in ["2.2.6", "2.2.7\r\n", "2.10.0\n", "2.3.0+build.04-win"] {
            assert!(check_opencode_version(raw.as_bytes()).is_ok(), "{raw}");
        }
        for raw in [
            "",
            "2",
            "2.2",
            "2.2.5",
            "2.1.999",
            "1.99.99",
            "3.0.0",
            "4.0.0",
            "02.2.6",
            "2.02.6",
            "2.2.06",
            "2.2.+6",
            "2.2.6.0",
            "v2.2.6",
            "2.2.6-rc.1",
            "2.4.0-dev+build",
            "2.2.6+",
            "2.2.6+one..two",
            "2.2.6\n2.2.7",
            "diagnostic: 2.2.6",
            "2.2.6\nsensitive diagnostic",
        ] {
            let error = check_opencode_version(raw.as_bytes()).unwrap_err();
            assert!(!error.to_string().contains("sensitive"));
        }
        assert!(check_opencode_version(b"2.2.6+\xff").is_err());
    }

    #[test]
    fn opencode_probe_preserves_only_the_pinned_entrypoint_and_private_cwd() {
        let dir = tempfile::Builder::new()
            .prefix("rd-probe-")
            .tempdir()
            .unwrap();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        let roots = Roots::default().with_data_dir(&data).unwrap();
        for scripted in [false, true] {
            let exe = dir
                .path()
                .join(if scripted { "node.exe" } else { "opencode.exe" });
            let script = scripted.then(|| dir.path().join("cli.js"));
            fs::write(&exe, b"program").unwrap();
            if let Some(path) = &script {
                fs::write(path, b"script").unwrap();
            }
            let program = Program { exe, script };
            let mut spec = LaunchSpec {
                args: vec!["run".into(), "--model".into(), "selected-model".into()],
                env: [("FIXED_OPTION".into(), "setting".into())].into(),
            };
            let keys = super::super::profile_keys(Harness::OpenCode);
            for &key in keys {
                spec.env
                    .insert(key.into(), dir.path().to_str().unwrap().into());
            }
            let turn = Turn::freeze(
                &roots,
                &data,
                Harness::OpenCode,
                &program,
                spec,
                "private".into(),
            )
            .unwrap();
            assert!(turn.launch().env[VERSION_CHECK].contains("--version"));
            let probe = version_probe(turn.launch());
            assert_eq!(probe.exe, program.exe);
            assert_eq!(probe.cwd, turn.launch().cwd);
            assert!(!probe.cwd.exists());
            assert_eq!(probe.env.len(), keys.len());
            for &key in keys {
                assert_eq!(probe.env[key], dir.path().to_str().unwrap());
            }
            if let Some(path) = program.script {
                assert_eq!(probe.args, [path.to_str().unwrap(), "--version"]);
            } else {
                assert_eq!(probe.args, ["--version"]);
            }
        }
    }

    #[tokio::test]
    async fn registering_either_entrypoint_as_project_invalidates_approval_before_spawn() {
        for script_root in [false, true] {
            let dir = tempfile::Builder::new()
                .prefix("rd-root-")
                .tempdir()
                .unwrap();
            let data = dir.path().join("data");
            let runtime = dir.path().join("runtime");
            let package = dir.path().join("package");
            for path in [&data, &runtime, &package] {
                fs::create_dir(path).unwrap();
            }
            let mut roots = Roots::default().with_data_dir(&data).unwrap();
            let gate = Gate::with_roots(roots.clone());
            let exe = runtime.join("node.exe");
            let script = package.join("cli.js");
            fs::write(&exe, b"not executable").unwrap();
            fs::write(&script, b"entry").unwrap();
            let program = Program {
                exe,
                script: Some(script),
            };
            let freeze = |roots: &Roots| {
                Turn::freeze(
                    roots,
                    &data,
                    Harness::Pi,
                    &program,
                    LaunchSpec {
                        args: Vec::new(),
                        env: Default::default(),
                    },
                    "private".into(),
                )
            };
            let turn = freeze(&roots).unwrap();
            let launch = turn.launch().clone();
            let id = gate.stage(Scope::default(), Effect::Run(launch.clone()));
            let permit = gate.decide(id, Decision::Approve).unwrap().unwrap();
            let project = if script_root { &package } else { &runtime };
            roots
                .register(rd_core::RootId::new(), project, crate::RootKind::Project)
                .unwrap();
            assert!(matches!(freeze(&roots), Err(DeskError::Denied(_))));
            assert!(matches!(
                turn.run(permit, CancellationToken::new()).await,
                Err(DeskError::Denied(_))
            ));
            assert!(!launch.cwd.exists());
        }
    }

    #[tokio::test]
    async fn reasoning_effort_revocation_vetoes_an_already_approved_launch() {
        let dir = tempfile::Builder::new()
            .prefix("rd-effort-veto-")
            .tempdir()
            .unwrap();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        let roots = Roots::default().with_data_dir(&data).unwrap();
        let gate = Gate::with_roots(roots.clone());
        let exe = dir.path().join("codex.exe");
        fs::write(&exe, b"runtime").unwrap();
        let program = Program { exe, script: None };
        let mut spec =
            Protocol::spec_with_effort(Harness::Codex, "gpt-5.5", rd_core::ReasoningEffort::High)
                .unwrap();
        spec.env
            .extend(crate::agents::profile(Harness::Codex).unwrap());
        spec.env.insert(CODEX_MODEL.into(), "gpt-5.5".into());
        let turn = Turn::freeze(
            &roots,
            &data,
            Harness::Codex,
            &program,
            spec,
            "private".into(),
        )
        .unwrap();
        let cwd = turn.launch().cwd.clone();
        let id = gate.stage(Scope::default(), Effect::Run(turn.launch().clone()));
        let permit = gate.decide(id, Decision::Approve).unwrap().unwrap();
        let result = turn
            .run_checked(permit, CancellationToken::new(), || {
                Err(DeskError::Cancelled)
            })
            .await;
        assert!(matches!(result, Err(DeskError::Cancelled)));
        assert!(!cwd.exists());
    }

    #[tokio::test]
    async fn approval_binds_stdin_and_both_program_files_before_creating_cwd() {
        let dir = tempfile::Builder::new()
            .prefix("rd-turn-")
            .tempdir()
            .unwrap();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        let roots = Roots::default().with_data_dir(&data).unwrap();
        let gate = Gate::with_roots(roots.clone());
        let exe = dir.path().join("node.exe");
        let script = dir.path().join("cli.js");
        fs::write(&exe, b"runtime").unwrap();
        fs::write(&script, b"script").unwrap();
        let program = Program {
            exe,
            script: Some(script.clone()),
        };
        let prompt = "private input\n";
        let turn = Turn::freeze(
            &roots,
            &data,
            Harness::Pi,
            &program,
            LaunchSpec {
                args: vec!["--print".into()],
                env: Default::default(),
            },
            prompt.into(),
        )
        .unwrap();
        let mut approved = turn.launch().clone();
        assert!(!format!("{approved:?}").contains(prompt.trim()));
        assert_eq!(
            approved.env[STDIN_SHA],
            Revision::of(prompt.as_bytes()).to_string()
        );
        assert_eq!(approved.env[EXE_SHA], Revision::of(b"runtime").to_string());
        assert_eq!(
            approved.env[SCRIPT_SHA],
            Revision::of(b"script").to_string()
        );
        assert_eq!(approved.args[0], script.to_str().unwrap());
        assert!(!approved.cwd.exists());
        fs::write(&script, b"edited").unwrap();
        assert!(matches!(turn.pin_program(), Err(DeskError::Conflict(_))));
        approved.env.insert(
            STDIN_SHA.into(),
            Revision::of(prompt.trim().as_bytes()).to_string(),
        );
        let cwd = approved.cwd.clone();
        let id = gate.stage(Scope::default(), Effect::Run(approved));
        let permit = gate.decide(id, Decision::Approve).unwrap().unwrap();
        assert!(matches!(
            turn.run(permit, CancellationToken::new()).await,
            Err(DeskError::Denied(_))
        ));
        assert!(!cwd.exists());
    }
}
