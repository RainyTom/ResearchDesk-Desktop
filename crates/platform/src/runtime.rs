use crate::Permit;
use crate::paths::{Access, Dir, absolute, open_pinned, read_leaf};
use crate::process::{job, terminate};
use process_wrap::tokio::ChildWrapper;
use rd_core::{DeskError, Effect, Launch, Result, Revision};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::net::{Ipv4Addr, TcpListener};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

const TRUSTED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/runtime-manifest.json"));
const LLAMA: &str = "runtime/llama/";
const SERVER: &str = "llama-server.exe";

fn untrusted() -> DeskError {
    DeskError::Unavailable(
        rd_core::tr!("Bundled runtime missing or inconsistent with the release manifest. Restore a trusted ResearchDesk runtime.", "随包运行库缺失或与发布清单不符，请重新准备受信任的 ResearchDesk 运行库").into(),
    )
}

fn root_path() -> Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(path) = env::var_os("RD_RUNTIME_DIR") {
        return absolute(Path::new(&path), Access::Runtime);
    }
    let exe = env::current_exe()?;
    absolute(exe.parent().ok_or_else(untrusted)?, Access::Runtime)
}

fn manifest(root: &Dir) -> Result<BTreeMap<String, Revision>> {
    if TRUSTED.is_empty() {
        return Err(untrusted());
    }
    let file = read_leaf(&root.path.join("runtime-manifest.json"), false, false)
        .map_err(|_| untrusted())?;
    if file.metadata()?.len() != TRUSTED.len() as u64
        || Revision::reader(file)? != Revision::of(TRUSTED)
    {
        return Err(untrusted());
    }
    serde_json::from_slice(TRUSTED).map_err(|_| untrusted())
}

fn verified(path: &Path, expected: Option<&Revision>) -> Result<File> {
    let expected = expected.ok_or_else(untrusted)?;
    let file = read_leaf(path, false, false).map_err(|_| untrusted())?;
    if Revision::reader(&file)? != *expected {
        return Err(untrusted());
    }
    Ok(file)
}

/// Verify the bundled DLL without consulting PATH or the working directory.
pub fn verified_pdfium() -> Result<PathBuf> {
    verified_pdfium_in(&root_path()?)
}

/// Debug fixtures may supply an absolute runtime root. Release builds require the app directory.
/// Hold the checked DLL and its parents for the lifetime of the process, including the load gap.
pub fn verified_pdfium_in(runtime: &Path) -> Result<PathBuf> {
    static PIN: OnceLock<(Dir, File)> = OnceLock::new();
    let root = Dir::open(runtime, Access::Runtime)?;
    #[cfg(not(debug_assertions))]
    if root.path != Dir::open(&root_path()?, Access::Runtime)?.path {
        return Err(untrusted());
    }
    let path = root.path.join("pdfium.dll");
    let digest = manifest(&root)?;
    let dll = verified(&path, digest.get("pdfium.dll"))?;
    let pinned = PIN.get_or_init(|| (root, dll));
    if path.parent() != Some(pinned.0.path.as_path()) {
        return Err(DeskError::Conflict(
            rd_core::tr!("A different PDF runtime is loaded. Restart to switch.", "当前进程已绑定另一份 PDF 运行库，请重启后切换").into(),
        ));
    }
    Ok(path)
}

// Keep all imported DLLs and the approved GGUF read-only in place while the server uses them.
struct RuntimeFiles {
    _bin: Dir,
    _libraries: Vec<File>,
    _weights: (Dir, File),
}

fn weights(path: &Path) -> Result<(Dir, File)> {
    let invalid = || DeskError::Invalid(rd_core::tr!("Choose a complete local GGUF model file.", "请选择完整的本地 GGUF 模型文件").into());
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("gguf"))
    {
        return Err(invalid());
    }
    let (dir, mut file) = open_pinned(path, Access::Material)?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header).map_err(|_| invalid())?;
    if &header[..4] != b"GGUF" {
        return Err(invalid());
    }
    file.rewind()?;
    Ok((dir, file))
}

/// A preference, not a claim that this machine has usable GPU memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InferenceDevice {
    #[default]
    PreferGpu,
    CpuOnly,
}

/// Fixed managed-model preview. Owns the reserved loopback port until launch or drop.
pub struct ManagedLaunch {
    launch: Launch,
    listener: TcpListener,
    port: u16,
    alias: String,
    weights: PathBuf,
    sha: Revision,
}

fn managed_args(
    path: &str,
    port: u16,
    alias: &str,
    device: InferenceDevice,
    slots: u8,
) -> Vec<String> {
    let mut args = vec![
        "-m".into(),
        path.into(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--alias".into(),
        alias.into(),
        "-c".into(),
        (8192 * u32::from(slots)).to_string(),
        "-np".into(),
        slots.to_string(),
        "--no-ui".into(),
        "--no-agent".into(),
        "--no-slots".into(),
        "--cors-origins".into(),
        "localhost".into(),
    ];
    // Let llama.cpp fit the model to available devices, including CPU-only hosts.
    match device {
        InferenceDevice::PreferGpu => args.extend(["-ngl", "auto"].map(String::from)),
        InferenceDevice::CpuOnly => args.extend(
            ["--device", "none", "-ngl", "0", "--no-kv-offload", "--no-op-offload"].map(String::from),
        ),
    }
    args
}

impl ManagedLaunch {
    /// Default concurrent requests, each with 8192 context tokens.
    pub const DEFAULT_SLOTS: u8 = 2;
    /// Largest supported number of concurrent requests on one managed server.
    pub const MAX_SLOTS: u8 = 4;

    /// Freeze the trusted launch command; reject invalid slot counts before reserving a port.
    pub fn prepare(path: &Path, sha: Revision, device: InferenceDevice, slots: u8) -> Result<Self> {
        if !(1..=Self::MAX_SLOTS).contains(&slots) {
            return Err(DeskError::Invalid(rd_core::trf!(
                "Choose between 1 and {} parallel paragraphs.",
                "并行段落数须为 1 至 {}。",
                Self::MAX_SLOTS
            )));
        }
        let path = absolute(path, Access::Material)?;
        weights(&path)?;
        let root = Dir::open(&root_path()?, Access::Runtime)?;
        let bin = Dir::open(&root.path.join("runtime").join("llama"), Access::Runtime)?;
        let cwd = bin.path.clone();
        let exe = cwd.join(SERVER);
        verified(&exe, manifest(&root)?.get("runtime/llama/llama-server.exe"))?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let alias = format!("rd-{}", Uuid::new_v4().simple());
        let args = managed_args(path.to_str().ok_or_else(untrusted)?, port, &alias, device, slots);
        let launch = Launch {
            exe,
            cwd,
            args,
            env: BTreeMap::new(),
            timeout_s: 0,
        };
        Ok(Self {
            launch,
            listener,
            port,
            alias,
            weights: path,
            sha,
        })
    }

    /// Clone this preview into `Effect::Run`. Zero seconds means explicitly stopped service.
    pub fn launch(&self) -> &Launch {
        &self.launch
    }

    /// Reserved IPv4 loopback TCP port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Exact model identifier that the authenticated server must advertise.
    pub fn alias(&self) -> &str {
        &self.alias
    }

    fn verify_files(&self) -> Result<RuntimeFiles> {
        let root = Dir::open(&root_path()?, Access::Runtime)?;
        let hashes = manifest(&root)?;
        let bin = Dir::open(&self.launch.cwd, Access::Runtime)?;
        if bin.path != root.path.join("runtime").join("llama")
            || self.launch.exe != bin.path.join(SERVER)
        {
            return Err(untrusted());
        }
        let mut libraries = Vec::new();
        for item in fs::read_dir(&bin.path)? {
            let item = item?;
            let name = item.file_name().into_string().map_err(|_| untrusted())?;
            let key = format!("{LLAMA}{name}");
            libraries.push(verified(&item.path(), hashes.get(&key))?);
        }
        if libraries.len() != hashes.keys().filter(|key| key.starts_with(LLAMA)).count() {
            return Err(untrusted());
        }
        let model = weights(&self.weights)?;
        if Revision::reader(&model.1)? != self.sha {
            return Err(DeskError::Conflict(
                rd_core::tr!("Model file changed. Verify its hash before starting.", "模型文件已变化，请重新核对摘要再启动").into(),
            ));
        }
        Ok(RuntimeFiles {
            _bin: bin,
            _libraries: libraries,
            _weights: model,
        })
    }

    /// Consume the matching permit and recheck all binaries and weights off the async worker.
    /// Server readiness and authenticated alias verification remain the model client's responsibility.
    pub async fn start(self, permit: Permit) -> Result<ManagedChild> {
        if !matches!(permit.effect(), Effect::Run(run) if run == &self.launch) {
            return Err(DeskError::Denied(
                rd_core::tr!("Managed model command differs from the approval. Confirm again.", "托管模型命令与批准内容不符，请重新确认").into(),
            ));
        }
        let auth = permit.auth;
        auth.check_live()?;
        let (preview, files, auth) = tokio::task::spawn_blocking(move || {
            let files = self.verify_files()?;
            auth.check(None)?;
            Ok::<_, DeskError>((self, files, auth))
        })
        .await
        .map_err(|_| untrusted())??;
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        auth.start_job()?;
        drop(preview.listener);
        let child = job(&preview.launch, Some(&token))?;
        Ok(ManagedChild {
            child: Mutex::new(child),
            port: preview.port,
            alias: preview.alias,
            token,
            _files: files,
        })
    }
}

/// Job-owned server. Dropping this handle terminates the managed job, never an external endpoint.
pub struct ManagedChild {
    // Only the zero-time process-handle probe needs exclusive access, never an HTTP request.
    child: Mutex<Box<dyn ChildWrapper>>,
    port: u16,
    alias: String,
    token: String,
    _files: RuntimeFiles,
}

impl ManagedChild {
    /// IPv4 loopback TCP port, not proof of server identity.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Random alias to check against the server's authenticated response.
    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// Borrow solely for this child's HTTP authorization header. Never log or persist it.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Check this exact process handle, not the port or a potentially recycled PID.
    pub fn is_running(&self) -> Result<bool> {
        let child = self.child.lock().expect("managed process handle");
        let Some(handle) = child.process_handle() else {
            return Ok(false);
        };
        // SAFETY: the process handle is borrowed from the live wrapper; zero timeout never blocks.
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => Ok(true),
            WAIT_OBJECT_0 => Ok(false),
            _ => Err(io::Error::last_os_error().into()),
        }
    }

    /// Stop this server's process tree and wait until the job is empty.
    pub async fn stop(self) -> Result<()> {
        let mut child = self.child.into_inner().expect("managed process handle");
        terminate(child.as_mut()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_server_preserves_the_single_request_context_budget() {
        for (slots, parallel, context) in [
            (1, "1", "8192"),
            (ManagedLaunch::DEFAULT_SLOTS, "2", "16384"),
            (3, "3", "24576"),
            (ManagedLaunch::MAX_SLOTS, "4", "32768"),
        ] {
            let args = |device| managed_args("test model.gguf", 12345, "session", device, slots);
            let gpu = args(InferenceDevice::default());
            assert!(gpu.windows(2).any(|w| w == ["-ngl", "auto"]));
            assert!(!gpu.iter().any(|arg| arg == "--device"));
            let cpu = args(InferenceDevice::CpuOnly);
            assert!(cpu.windows(2).any(|w| w == ["--device", "none"]));
            assert!(cpu.windows(2).any(|w| w == ["-ngl", "0"]));
            assert!(cpu.iter().any(|arg| arg == "--no-kv-offload"));
            assert!(cpu.iter().any(|arg| arg == "--no-op-offload"));
            for argv in [gpu, cpu] {
                assert!(argv.windows(2).any(|w| w == ["-np", parallel]));
                assert!(argv.windows(2).any(|w| w == ["-c", context]));
            }
        }
    }
}
