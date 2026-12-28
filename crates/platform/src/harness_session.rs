//! A user-owned interactive console, not an inference subprocess. Never inherits parent streams.
use crate::{
    agents::{validate_program, Harness, Installation},
    paths::{open_pinned, Access, Dir},
    Permit, Roots,
};
use rd_core::{DeskError, Effect, Launch, Result, Revision};
use std::{
    env,
    ffi::OsStr,
    fs, io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{
        CreateProcessW, WaitForSingleObject, CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT,
        INFINITE, PROCESS_INFORMATION, STARTUPINFOW,
    },
};

/// Frozen interactive launch; the constructor has no field accepting prompt bytes or arbitrary argv.
pub struct HarnessSession {
    launch: Launch,
    sha: Revision,
    script: Option<(PathBuf, Revision)>,
    kind: Harness,
}

impl HarnessSession {
    /// Fingerprint the explicitly selected program and reserve a fresh, uncreated private cwd name.
    pub fn prepare(roots: &Roots, data: &Path, exe: PathBuf) -> Result<Self> {
        if !exe
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("omp.exe"))
        {
            return Err(DeskError::Missing(
                rd_core::tr!(
                    "Choose a trusted, installed omp.exe.",
                    "请选择已安装且可信的 omp.exe"
                )
                .into(),
            ));
        }
        let exe = crate::paths::absolute(&exe, Access::Harness)?;
        roots.require_outside(&exe)?;
        let env = crate::agents::profile(Harness::Omp)?;
        crate::agents::check_overrides(Harness::Omp, &env, roots)?;
        let (_, binary) = open_pinned(&exe, Access::Harness).map_err(|_| {
            DeskError::Missing(rd_core::trf!(
                "Cannot safely open {}. Select omp.exe again.",
                "无法安全打开 {}，请重新选择 omp.exe",
                exe.display()
            ))
        })?;
        let launch = Launch {
            exe,
            args: [
                "--no-session",
                "--no-tools",
                "--no-context-files",
                "--no-rules",
                "--no-skills",
            ]
            .map(String::from)
            .into(),
            cwd: roots
                .validate_data_dir(data)?
                .join(format!("rd-omp-{}", uuid::Uuid::new_v4())),
            env,
            timeout_s: 0, // Detached: the user closes the console, not the desk's job timer.
        };
        Ok(Self {
            launch,
            sha: Revision::reader(binary)?,
            script: None,
            kind: Harness::Omp,
        })
    }

    /// An explicit handoff starts an empty session owned by the chosen native app.
    /// Neither project paths nor prompts are accepted by this entry point.
    pub fn interactive(roots: &Roots, data: &Path, item: &Installation) -> Result<Self> {
        validate_program(item.kind, &item.program)?;
        crate::agents::verify_profile(item, roots)?;
        let exe = crate::paths::absolute(&item.program.exe, Access::Harness)?;
        roots.require_outside(&exe)?;
        let (_, program) = open_pinned(&exe, Access::Harness)?;
        let sha = Revision::reader(program)?;
        let mut args = Vec::new();
        let script = if let Some(path) = &item.program.script {
            let path = crate::paths::absolute(path, Access::Harness)?;
            roots.require_outside(&path)?;
            let (_, file) = open_pinned(&path, Access::Harness)?;
            args.push(
                path.to_str()
                    .ok_or_else(|| {
                        DeskError::Invalid(
                            rd_core::tr!("Invalid entry path", "入口路径无效").into(),
                        )
                    })?
                    .to_owned(),
            );
            Some((path, Revision::reader(file)?))
        } else {
            None
        };
        if item.kind == Harness::Dsh {
            args.push("web".into());
        }
        let launch = Launch {
            exe,
            args,
            cwd: roots.validate_data_dir(data)?.join(format!(
                "rd-{}-{}",
                item.kind.command(),
                uuid::Uuid::new_v4()
            )),
            env: item.profile.clone(),
            timeout_s: 0,
        };
        Ok(Self {
            launch,
            sha,
            script,
            kind: item.kind,
        })
    }

    /// Exact run value for the one-use gate and the desktop preview.
    pub fn launch(&self) -> &Launch {
        &self.launch
    }

    /// SHA-256 of the selected executable bytes, not a claim of publisher trust.
    pub fn revision(&self) -> Revision {
        self.sha
    }

    /// Start only the matching approved binary in a new, empty application-private directory.
    pub fn open(self, roots: &Roots, permit: Permit) -> Result<HarnessConsole> {
        if !matches!(permit.effect(), Effect::Run(cmd) if cmd == &self.launch) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Approval does not match this session.",
                    "此次批准与会话交接清单不符"
                )
                .into(),
            ));
        }
        permit.auth.check(Some(roots))?;
        let launch = self.launch;
        roots.require_outside(&launch.exe)?;
        crate::agents::check_overrides(self.kind, &launch.env, roots)?;
        let (_parent, exe) = open_pinned(&launch.exe, Access::Harness)?;
        let changed = || {
            DeskError::Conflict(
                rd_core::tr!(
                    "The CLI changed. Review it again.",
                    "命令行程序已变更，请重新核对。"
                )
                .into(),
            )
        };
        if Revision::reader(&exe)? != self.sha {
            return Err(changed());
        }
        let _script = if let Some((path, revision)) = &self.script {
            roots.require_outside(path)?;
            let pinned = open_pinned(path, Access::Harness)?;
            if Revision::reader(&pinned.1)? != *revision {
                return Err(changed());
            }
            Some(pinned)
        } else {
            None
        };
        let mut dir = Dir::open(launch.cwd.parent().unwrap(), Access::Material)?;
        roots.validate_data_dir(&dir.path)?;
        let _inputs = permit.auth.pin_inputs()?;
        dir.create_child(launch.cwd.file_name().unwrap().to_str().unwrap())?;
        let result = (|| {
            if fs::read_dir(&dir.path)?.next().is_some() {
                return Err(DeskError::Conflict(
                    rd_core::tr!(
                        "The session directory is not empty. Launch cancelled.",
                        "会话工作目录不为空，已取消启动"
                    )
                    .into(),
                ));
            }
            permit.auth.start_job()?;
            create_console(&launch)
        })();
        drop(dir);
        if result.is_err() {
            let _ = fs::remove_dir(&launch.cwd);
        }
        result
    }
}

/// A wait handle only. Dropping it never terminates the external application.
pub struct HarnessConsole {
    handle: OwnedHandle,
    cwd: PathBuf,
}

impl HarnessConsole {
    /// Wait off the UI thread; remove only the still-empty directory, never user-created content.
    pub fn wait(self) -> Result<()> {
        // SAFETY: the owned process handle remains valid until the wait completes.
        if unsafe { WaitForSingleObject(self.handle.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error().into());
        }
        let _ = fs::remove_dir(self.cwd);
        Ok(())
    }
}

fn create_console(launch: &Launch) -> Result<HarnessConsole> {
    let handle = spawn_console(
        launch,
        &[
            "APPDATA",
            "LOCALAPPDATA",
            "ProgramData",
            "SystemDrive",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "WINDIR",
        ],
    )?;
    Ok(HarnessConsole {
        handle,
        cwd: launch.cwd.clone(),
    })
}

pub(crate) fn append_arg(command: &mut Vec<u16>, arg: &OsStr) {
    const SLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    command.push(QUOTE);
    let mut slashes = 0;
    for ch in arg.encode_wide() {
        if ch == SLASH {
            slashes += 1;
            continue;
        }
        // Microsoft CRT argv: double backslashes before a literal quote, and escape that quote.
        let count = if ch == QUOTE {
            2 * slashes + 1
        } else {
            slashes
        };
        command.extend(std::iter::repeat_n(SLASH, count));
        command.push(ch);
        slashes = 0;
    }
    command.extend(std::iter::repeat_n(SLASH, 2 * slashes));
    command.push(QUOTE);
}

/// Start an already validated process with Windows-owned console streams and a sorted environment allowlist.
pub(crate) fn spawn_console(launch: &Launch, vars: &[&str]) -> Result<OwnedHandle> {
    let exe = launch
        .exe
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let cwd = launch
        .cwd
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    // CreateProcessW accepts a mutable command line even when the executable is passed separately.
    // Quote each argv element for the native CRT; no command interpreter sees this buffer.
    let mut cmd = Vec::new();
    append_arg(&mut cmd, launch.exe.as_os_str());
    for arg in &launch.args {
        cmd.push(b' ' as u16);
        append_arg(&mut cmd, OsStr::new(arg));
    }
    cmd.push(0);
    let mut env_block = Vec::<u16>::new();
    let mut names = vars.to_vec();
    names.extend(launch.env.keys().map(String::as_str));
    names.sort_unstable_by_key(|name| name.to_ascii_uppercase());
    for name in names {
        if let Some(value) = launch
            .env
            .get(name)
            .map(std::ffi::OsString::from)
            .or_else(|| env::var_os(name))
        {
            env_block.extend(
                name.encode_utf16()
                    .chain([b'=' as u16])
                    .chain(value.encode_wide())
                    .chain([0]),
            );
        }
    }
    env_block.extend([0, 0]);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: absolute NUL-terminated application/cwd, mutable command line and double-NUL
    // Unicode environment live across the call. No inherited handles or STARTF_USESTDHANDLES:
    // Windows must allocate fresh terminal streams, including from a GUI-subsystem parent.
    let ok = unsafe {
        CreateProcessW(
            exe.as_ptr(),
            cmd.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr().cast(),
            cwd.as_ptr(),
            &startup,
            &mut child,
        )
    };
    if ok == 0 {
        return Err(DeskError::Unavailable(rd_core::trf!(
            "Could not start a separate console for {}: {}",
            "无法启动 {} 的独立控制台：{}",
            launch.exe.display(),
            io::Error::last_os_error()
        )));
    }
    // SAFETY: successful CreateProcessW transferred two unique, non-null handles to us.
    Ok(unsafe {
        CloseHandle(child.hThread);
        OwnedHandle::from_raw_handle(child.hProcess)
    })
}
