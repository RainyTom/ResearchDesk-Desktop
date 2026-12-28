//! Native resources for one pseudoconsole. Process creation atomically joins a private
//! kill-on-close job; the shell is not resumed if any startup condition fails.

use crate::{gate::Authority, harness_session::append_arg};
use rd_core::{DeskError, Launch, Result};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
    sync::Arc,
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON},
        JobObjects::{
            CreateJobObjectW, IsProcessInJob, JobObjectBasicAccountingInformation,
            JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Pipes::CreatePipe,
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, GetProcessId,
            InitializeProcThreadAttributeList, OpenProcess, ResumeThread,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
            LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            STARTUPINFOW,
        },
    },
};

pub(super) fn system_shell() -> io::Result<PathBuf> {
    let mut directory = [0; 260];
    // SAFETY: a writable buffer and its exact size in UTF-16 code units. Never trust COMSPEC,
    // PATH, the current directory, or an inherited SystemRoot for the initial executable.
    let n = unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
    if n == 0 {
        return Err(io::Error::last_os_error());
    }
    if n >= directory.len() {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    Ok(PathBuf::from(OsString::from_wide(&directory[..n])).join("cmd.exe"))
}

pub(super) fn environment(system_cmd: &Path) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    // Only these ordinary toolchain and user paths cross the boundary. In particular, no
    // provider tokens, shell startup hooks, user prompt strings or inherited handles.
    for name in [
        "APPDATA",
        "LOCALAPPDATA",
        "PATH",
        "PROCESSOR_ARCHITECTURE",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "SYSTEMDRIVE",
        "TEMP",
        "TMP",
        "USERPROFILE",
    ] {
        if let Ok(value) = std::env::var(name) {
            vars.insert(name.to_owned(), value);
        }
    }
    let root = system_cmd
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_string_lossy();
    vars.insert("SYSTEMROOT".into(), root.to_string());
    vars.insert("WINDIR".into(), root.into_owned());
    vars.insert("COMSPEC".into(), system_cmd.to_string_lossy().into_owned());
    vars.insert("PATHEXT".into(), ".COM;.EXE;.BAT;.CMD".into());
    vars.insert("NODEFAULTCURRENTDIRECTORYINEXEPATH".into(), "1".into());
    vars
}

fn pipe() -> io::Result<(File, File)> {
    let (mut read, mut write) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: both out-pointers are writable. Null security attributes make the synchronous
    // pipe non-inheritable; successful creation transfers each end to exactly one File.
    unsafe {
        if CreatePipe(&mut read, &mut write, ptr::null(), 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((File::from_raw_handle(read), File::from_raw_handle(write)))
    }
}

fn job() -> io::Result<OwnedHandle> {
    // SAFETY: null arguments request an anonymous non-inheritable job. A non-null return
    // transfers ownership to us. The limits struct lives until the synchronous call returns.
    unsafe {
        let handle = CreateJobObjectW(ptr::null(), ptr::null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

pub(super) struct Console(HPCON);

impl Console {
    fn create(size: COORD, input: &File, output: &File) -> Result<Self> {
        let mut handle = 0;
        // SAFETY: both pipe ends stay open until after CreateProcessW. No inherited-cursor
        // handshake is requested, so shutdown never depends on an answer from the UI.
        let hr = unsafe {
            CreatePseudoConsole(
                size,
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut handle,
            )
        };
        if hr < 0 {
            return Err(DeskError::Unavailable(rd_core::trf!(
                "Cannot create a Windows pseudoconsole ({hr:#x}). Check ConPTY support.",
                "无法创建 Windows 伪控制台（{hr:#x}），请检查 ConPTY 支持。"
            )));
        }
        Ok(Self(handle))
    }

    pub(super) fn resize(&self, size: COORD) -> io::Result<()> {
        // SAFETY: the input worker retains an Arc throughout the call. No other thread resizes.
        let hr = unsafe { ResizePseudoConsole(self.0, size) };
        if hr < 0 {
            return Err(io::Error::other(rd_core::trf!(
                "Cannot resize the terminal ({hr:#x}).",
                "终端尺寸调整失败（{hr:#x}）。"
            )));
        }
        Ok(())
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: only the final owner closes a successfully created HPCON, never CloseHandle.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

/// Heap allocation is pointer-aligned and never moved or resized after initialization.
struct Attributes(Vec<usize>);

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: the first call requests only the byte count. The second uses at least that
        // many aligned bytes for exactly two attributes. Only initialized lists get dropped.
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), 2, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            if InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(storage))
        }
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: paired with the successful initialization, before freeing the backing storage.
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

pub(super) struct Child {
    // On worker creation failure, release the pipes before closing the pseudoconsole.
    pub(super) output: File,
    pub(super) input: File,
    pub(super) session: Session,
}

pub(super) struct Session {
    // Declaration order deliberately kills remaining children before closing ConPTY.
    job: OwnedHandle,
    process: OwnedHandle,
    pub(super) console: Arc<Console>,
}

// Job accounting can reach zero before the individual process objects become signaled.
// Retain actual process handles across termination rather than polling PIDs after teardown.
fn descendants(
    job: &OwnedHandle,
    shell: &OwnedHandle,
    children: &mut Vec<OwnedHandle>,
) -> io::Result<()> {
    const HEADER: usize =
        std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
    let mut buffer = vec![0usize; HEADER + 8];
    let pids = loop {
        let bytes = u32::try_from(size_of_val(buffer.as_slice()))
            .map_err(|_| io::ErrorKind::InvalidData)?;
        // SAFETY: pointer-sized words align the variable-length structure. The header and
        // at least one PID slot are allocated; only the reported prefix is inspected.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                bytes,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(error);
            }
        } else {
            // SAFETY: on success the fixed header has been initialized by the query.
            let list = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
            if list.NumberOfProcessIdsInList == list.NumberOfAssignedProcesses {
                break &buffer[HEADER..HEADER + list.NumberOfProcessIdsInList as usize];
            }
        }
        buffer.resize(buffer.len() * 2, 0);
    };
    // SAFETY: the original CreateProcess handle remains owned by this session.
    let shell_pid = unsafe { GetProcessId(shell.as_raw_handle()) };
    for &pid in pids {
        if pid == shell_pid as usize {
            continue;
        }
        // SAFETY: request only query and synchronization access; the handle is never inherited.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid as u32,
            )
        };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                continue; // The process exited between enumeration and OpenProcess.
            }
            return Err(error);
        }
        // SAFETY: a successful OpenProcess transfers this handle to us. PIDs may have been
        // reused, so verify membership with the process object before retaining it for a wait.
        let child = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut member = 0;
        if unsafe { IsProcessInJob(raw, job.as_raw_handle(), &mut member) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if member != 0 {
            children.push(child);
        }
    }
    Ok(())
}

impl Session {
    pub(super) fn finish(&self, cancel: &CancellationToken) -> Result<u32> {
        let status = self.wait(cancel);
        let job = self.job.as_raw_handle();
        // Even a normally exiting shell can leave detached descendants. A snapshot error
        // must not prevent killing the job or waiting for the handles already captured.
        let mut children = Vec::new();
        let snapshot = descendants(&self.job, &self.process, &mut children);
        // SAFETY: this worker owns the unnamed, non-inheritable job with full access.
        if unsafe { TerminateJobObject(job, 1) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        for process in std::iter::once(&self.process).chain(&children) {
            // SAFETY: all handles are owned through the wait, have SYNCHRONIZE access, and
            // belong to the terminated job. This runs on the supervisor, not the UI thread.
            if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        // Also cover job members created while the snapshot was being collected.
        loop {
            let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: the job remains open. The output pointer and size match the class.
            let ok = unsafe {
                QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    (&raw mut counts).cast(),
                    size_of_val(&counts) as u32,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error().into());
            }
            if counts.ActiveProcesses == 0 {
                snapshot?;
                return status;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn wait(&self, cancel: &CancellationToken) -> Result<u32> {
        loop {
            // SAFETY: this supervisor owns the process handle throughout both calls. A finite
            // wait also observes tab closure and gate revocation without an async runtime.
            match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 50) } {
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    // SAFETY: the process has terminated and code is writable.
                    if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                        return Err(io::Error::last_os_error().into());
                    }
                    return Ok(code);
                }
                WAIT_TIMEOUT if cancel.is_cancelled() => return Err(DeskError::Cancelled),
                WAIT_TIMEOUT => (),
                _ => return Err(io::Error::last_os_error().into()),
            }
        }
    }
}

pub(super) fn command_line(launch: &Launch) -> Vec<u16> {
    let mut command = Vec::new();
    append_arg(&mut command, launch.exe.as_os_str());
    for arg in &launch.args {
        command.push(b' ' as u16);
        // Keep switches such as cmd's /D bare. Quote literal paths for the native CRT;
        // a runtime entry never passes through a shell, wrapper or command string.
        if arg.is_empty() || arg.contains([' ', '\t', '"']) {
            append_arg(&mut command, OsStr::new(arg));
        } else {
            command.extend(arg.encode_utf16());
        }
    }
    command.push(0);
    command
}

pub(super) fn start(launch: &Launch, size: COORD, auth: &Authority) -> Result<Child> {
    let (read, input) = pipe()?;
    let (output, write) = pipe()?;
    let console = Arc::new(Console::create(size, &read, &write)?);
    let job = job()?;
    let job_handle = job.as_raw_handle();
    let mut attributes = Attributes::new()?;
    // SAFETY: ConPTY requires the opaque handle itself as lpValue; JOB_LIST requires a
    // pointer to a HANDLE array. Both handles and the one-element array outlive the list.
    unsafe {
        if UpdateProcThreadAttribute(
            attributes.ptr(),
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.0 as *const _,
            size_of::<HPCON>(),
            ptr::null_mut(),
            ptr::null(),
        ) == 0
            || UpdateProcThreadAttribute(
                attributes.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                (&raw const job_handle).cast(),
                size_of::<HANDLE>(),
                ptr::null_mut(),
                ptr::null(),
            ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            // Without an explicit null set, Windows can copy a redirected parent's pipe
            // handles into the child even with bInheritHandles=false, bypassing ConPTY.
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: ptr::null_mut(),
            hStdOutput: ptr::null_mut(),
            hStdError: ptr::null_mut(),
            ..Default::default()
        },
        lpAttributeList: attributes.ptr(),
    };
    let exe: Vec<_> = launch.exe.as_os_str().encode_wide().chain([0]).collect();
    let cwd: Vec<_> = launch.cwd.as_os_str().encode_wide().chain([0]).collect();
    let mut command = command_line(launch);
    let mut environment = Vec::new();
    for (name, value) in &launch.env {
        environment.extend(
            name.encode_utf16()
                .chain([b'=' as u16])
                .chain(value.encode_utf16())
                .chain([0]),
        );
    }
    environment.push(0);
    let mut info = PROCESS_INFORMATION::default();
    auth.start_job()?;
    // SAFETY: all strings are NUL-terminated and the sorted Unicode environment is double-NUL
    // terminated. STARTUPINFOEXW starts with STARTUPINFOW. No inherited handles. JOB_LIST
    // makes assignment atomic with creation; failure never falls back to a bare shell.
    let ok = unsafe {
        CreateProcessW(
            exe.as_ptr(),
            command.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            (&raw const startup).cast(),
            &mut info,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: successful CreateProcessW returned two unique owned handles.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(info.hProcess),
            OwnedHandle::from_raw_handle(info.hThread),
        )
    };
    drop(attributes);
    drop((read, write));
    auth.check_live()?;
    // SAFETY: the primary thread is still suspended and belongs to our kill-on-close job.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error().into());
    }
    Ok(Child {
        output,
        input,
        session: Session {
            job,
            process,
            console,
        },
    })
}
