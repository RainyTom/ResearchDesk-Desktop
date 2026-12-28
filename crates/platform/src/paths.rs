use crate::WriteJournal;
use rd_core::{DeskError, FileRef, RelPath, Result, Revision, RootId, Scope, WorkspaceId};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
mod managed;
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    BY_HANDLE_FILE_INFORMATION, FILE_APPEND_DATA, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

/// A registered tree's write policy. Data is read-only; exports are creation-only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootKind {
    Vault,
    Project,
    Data,
    Export,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    volume: u32,
    file: u64,
}

impl Identity {
    pub(crate) fn append_identity(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.volume.to_le_bytes());
        out.extend_from_slice(&self.file.to_le_bytes());
    }
}

/// UTF-16 with a NUL terminator is unambiguous for validated Windows path components.
pub(crate) fn append_path(out: &mut Vec<u8>, path: &std::ffi::OsStr) {
    out.extend(path.encode_wide().chain([0]).flat_map(u16::to_le_bytes));
}

/// The path is never used as the sole identity of a root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Root {
    pub(crate) path: PathBuf,
    pub(crate) kind: RootKind,
    identity: Identity,
}

#[derive(Default)]
struct Bindings {
    roots: HashMap<RootId, Root>,
    data_dir: Option<Root>,
}

#[derive(Default)]
struct Registry {
    bindings: RwLock<Bindings>,
    writer: Mutex<()>,
}

/// Clones share registrations and one writer lock, including clones held by the gate.
#[derive(Clone, Default)]
pub struct Roots {
    registry: Arc<Registry>,
    pub(crate) journal: Option<Arc<dyn WriteJournal>>,
}

fn denied() -> DeskError {
    DeskError::Denied(
        rd_core::tr!(
            "Unsafe or aliased path. Choose the original in a visible local folder.",
            "路径不安全或存在别名，请选择本机非隐藏目录中的原件"
        )
        .into(),
    )
}

fn unavailable() -> DeskError {
    DeskError::Unavailable(
        rd_core::tr!(
            "Folder registry unavailable. Reopen the workspace.",
            "目录注册表不可用，请重新打开工作区"
        )
        .into(),
    )
}

pub(crate) fn missing(error: &DeskError) -> bool {
    matches!(error, DeskError::Io(e) if e.kind() == io::ErrorKind::NotFound)
}

pub(crate) fn wide(path: &Path) -> Vec<u16> {
    // Only normalized local DOS paths reach this helper. Use verbatim form for long names.
    OsStr::new(r"\\?\")
        .encode_wide()
        .chain(path.as_os_str().encode_wide())
        .chain([0])
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Access {
    Material,
    Tool,
    Runtime,
    Harness,
}

impl Access {
    fn special_dir(self, name: &str) -> bool {
        match self {
            Self::Runtime => name == ".runtime",
            Self::Tool => matches!(name, ".cargo" | ".rustup"),
            Self::Harness => matches!(
                name,
                ".local"
                    | ".bun"
                    | ".claude"
                    | ".agents"
                    | ".config"
                    | ".codex"
                    | ".omp"
                    | ".pi"
                    | ".opencode"
                    | ".dsh"
                    | ".antigravity"
                    | ".antigravitycli"
                    | ".gemini"
                    | ".cache"
                    | ".npm"
                    | ".npm-global"
                    | ".cargo"
                    | ".rustup"
                    | ".volta"
                    | ".nvm"
            ),
            Self::Material => false,
        }
    }
}

/// Validate the raw spelling before Path::components can discard `.` components.
pub(crate) fn absolute(path: &Path, access: Access) -> Result<PathBuf> {
    let text = path.to_str().ok_or_else(denied)?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let b = text.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || !matches!(b[2], b'/' | b'\\') {
        return Err(denied());
    }
    let letter = b[0].to_ascii_uppercase();
    let drive = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // SAFETY: drive is a NUL-terminated UTF-16 drive root, valid for this call.
    let drive_type = unsafe { GetDriveTypeW(drive.as_ptr()) };
    if !matches!(drive_type, 2 | 3 | 6) {
        // Removable, fixed, RAM disk; never a mapped network drive.
        return Err(denied());
    }
    let mut result = PathBuf::from(OsString::from_wide(&drive[..3]));
    let tail = &text[3..];
    if !tail.is_empty() {
        let tail = tail.strip_suffix(['/', '\\']).unwrap_or(tail);
        for name in tail.split(['/', '\\']) {
            if !access.special_dir(name) {
                RelPath::new(name)?;
            }
            result.push(name);
        }
    }
    Ok(result)
}

fn file_info(file: &File) -> Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns a live Windows handle and info is writable for its full ABI size.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(denied());
    }
    Ok(info)
}

fn final_path(file: &File) -> Result<PathBuf> {
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: file stays open, the vector has exactly len writable u16s. Zero flags request
        // the normalized DOS name, not the spellings used to open a short-name alias.
        let n = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if n < buf.len() {
            if !buf[..n].starts_with(&[92, 92, 63, 92]) {
                return Err(denied());
            }
            return Ok(PathBuf::from(OsString::from_wide(&buf[4..n])));
        }
        buf.resize(n + 1, 0);
    }
}

pub(crate) fn file_identity(file: &File) -> Result<Identity> {
    Ok(identity(&file_info(file)?))
}

fn identity(info: &BY_HANDLE_FILE_INFORMATION) -> Identity {
    Identity {
        volume: info.dwVolumeSerialNumber,
        file: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    }
}

fn attributes(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?)
}

fn system_ancestor(path: &Path, access: Access) -> bool {
    // Windows marks AppData itself hidden. Permit only actual ancestors of the configured
    // system locations, never an arbitrary hidden subtree *under* those locations.
    let name = path.file_name().and_then(OsStr::to_str);
    if name.is_some_and(|name| access.special_dir(name)) {
        return true;
    }
    ["LOCALAPPDATA", "APPDATA", "TEMP", "TMP"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .any(|known| known.ancestors().any(|ancestor| same_path(ancestor, path)))
}

/// Each component is opened without following a reparse point and without delete-sharing.
/// Keep the handles alive through all pathname-based operations on its children.
pub(crate) struct Dir {
    pub(crate) path: PathBuf,
    handles: Vec<File>,
    identity: Identity,
}

impl Dir {
    pub(crate) fn open(path: &Path, access: Access) -> Result<Self> {
        let path = absolute(path, access)?;
        let drive = path.ancestors().last().ok_or_else(denied)?;
        let first = attributes(drive)?;
        let mut current = Self {
            path: drive.to_owned(),
            identity: identity(&file_info(&first)?),
            handles: vec![first],
        };
        for part in path.components().skip(2) {
            current.enter(part.as_os_str(), false, Some(access))?;
        }
        let actual = final_path(current.handles.last().unwrap())?;
        // Accept differences in the spelling of a user-selected absolute path's case only.
        if !same_path(&actual, &path) {
            return Err(denied());
        }
        current.path = actual;
        Ok(current)
    }

    fn enter(&mut self, part: &OsStr, create: bool, absolute_access: Option<Access>) -> Result<()> {
        self.path.push(part);
        let handle = match attributes(&self.path) {
            Err(e) if create && missing(&e) => {
                fs::create_dir(&self.path)?;
                attributes(&self.path)?
            }
            result => result?,
        };
        let info = file_info(&handle)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_HIDDEN != 0
                && !absolute_access.is_some_and(|access| system_ancestor(&self.path, access)))
            || (absolute_access.is_none() && final_path(&handle)? != self.path)
        {
            return Err(denied());
        }
        self.identity = identity(&info);
        self.handles.push(handle);
        Ok(())
    }

    pub(crate) fn descend(&mut self, path: &RelPath, create: bool) -> Result<PathBuf> {
        let relative = path.as_path();
        if let Some(parent) = relative.parent() {
            for part in parent.iter() {
                self.enter(part, create, None)?;
            }
        }
        Ok(self.path.join(relative.file_name().ok_or_else(denied)?))
    }

    pub(crate) fn create_child(&mut self, name: &str) -> Result<()> {
        RelPath::new(name)?;
        fs::create_dir(self.path.join(name))?;
        self.enter(OsStr::new(name), false, None)
    }

    pub(crate) fn root(&self, kind: RootKind) -> Result<Root> {
        if self.path.parent().is_none()
            || file_info(self.handles.last().unwrap())?.dwFileAttributes & FILE_ATTRIBUTE_HIDDEN
                != 0
        {
            return Err(denied());
        }
        Ok(Root {
            path: self.path.clone(),
            identity: self.identity,
            kind,
        })
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let a = PathBuf::from(a.to_string_lossy().to_uppercase());
    let b = PathBuf::from(b.to_string_lossy().to_uppercase());
    a.starts_with(&b) || b.starts_with(&a)
}

pub(crate) fn check_leaf(
    file: &File,
    path: &Path,
    allow_links: bool,
    allow_dir: bool,
) -> Result<()> {
    let info = file_info(file)?;
    let directory = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if (!allow_dir && directory)
        || info.dwFileAttributes & FILE_ATTRIBUTE_HIDDEN != 0
        || (!directory && !allow_links && info.nNumberOfLinks != 1)
        || final_path(file)? != path
    {
        return Err(denied());
    }
    Ok(())
}

/// The caller must hold a Dir guard on the already-validated parent.
pub(crate) fn read_leaf(path: &Path, replace: bool, allow_links: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(if replace {
            FILE_SHARE_READ | FILE_SHARE_DELETE
        } else {
            FILE_SHARE_READ
        })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    check_leaf(&file, path, allow_links, false)?;
    Ok(file)
}

pub(crate) fn open_pinned(path: &Path, access: Access) -> Result<(Dir, File)> {
    let path = absolute(path, access)?;
    let dir = Dir::open(path.parent().ok_or_else(denied)?, access)?;
    let leaf = dir.path.join(path.file_name().ok_or_else(denied)?);
    // npm publishes this native entry as a hard link to its platform package.
    // It is opened read-only with no write/delete sharing, then fingerprinted at approval.
    let linked_cli = access == Access::Harness
        && leaf.ends_with("node_modules/@anthropic-ai/claude-code/bin/claude.exe");
    let file = read_leaf(&leaf, false, access == Access::Tool || linked_cli)?;
    Ok((dir, file))
}

/// Open an explicitly selected local file without following links; hold it against modification.
/// Explicit toolchain executables may use the hard-linked rustup proxy layout.
pub fn open_local_file(path: &Path) -> Result<File> {
    let tool = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"));
    let (_, file) = open_pinned(path, if tool { Access::Tool } else { Access::Material })?;
    Ok(file)
}

/// Validate a local directory at the instant of inspection. Recheck at any later use.
pub fn validate_local_dir(path: &Path) -> Result<PathBuf> {
    Ok(Dir::open(path, Access::Material)?.path)
}

impl Root {
    pub(crate) fn append_binding(&self, out: &mut Vec<u8>) {
        self.identity.append_identity(out);
        append_path(out, self.path.as_os_str());
    }

    fn overlaps(&self, other: &Root) -> bool {
        self.identity == other.identity || overlaps(&self.path, &other.path)
    }

    pub(crate) fn pin(&self) -> Result<Dir> {
        let dir = Dir::open(&self.path, Access::Material)?;
        if dir.identity != self.identity
            || dir.path != self.path
            || file_info(dir.handles.last().unwrap())?.dwFileAttributes & FILE_ATTRIBUTE_HIDDEN != 0
        {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "Registered folder replaced. Select the original folder again.",
                    "已登记目录被替换，请重新选择原目录"
                )
                .into(),
            ));
        }
        Ok(dir)
    }
}

impl Bindings {
    fn check_registration(&self, id: RootId, root: &Root) -> Result<()> {
        if let Some(old) = self.roots.get(&id) {
            return if old.path == root.path
                && old.kind == root.kind
                && old.identity == root.identity
            {
                Ok(())
            } else {
                Err(DeskError::Conflict(
                    rd_core::tr!(
                        "Folder ID already linked elsewhere. Select again.",
                        "目录标识已绑定其他位置，请重新选择"
                    )
                    .into(),
                ))
            };
        }
        if self
            .roots
            .values()
            .chain(self.data_dir.iter())
            .any(|other| root.overlaps(other))
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Choose separate, non-nested folders for the vault, code and data.",
                    "库、工程和数据目录不能相互包含，请选择独立目录"
                )
                .into(),
            ));
        }
        Ok(())
    }
}

impl Roots {
    pub(crate) fn shares_registry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.registry, &other.registry)
    }

    pub(crate) fn serial(&self) -> Result<MutexGuard<'_, ()>> {
        self.registry.writer.lock().map_err(|_| unavailable())
    }

    /// Select an existing application-private data directory, never inside a registered tree.
    pub fn with_data_dir(self, path: &Path) -> Result<Self> {
        let data = Dir::open(path, Access::Material)?.root(RootKind::Data)?;
        {
            let _write = self.serial()?;
            self.require_outside(&data.path)?;
            let mut bindings = self.registry.bindings.write().map_err(|_| unavailable())?;
            if bindings.data_dir.is_some() {
                return Err(denied());
            }
            bindings.data_dir = Some(data);
        }
        Ok(self)
    }

    /// Check a local project location without granting file access. It may contain project
    /// folders, but cannot overlap the vault or data. Recheck before using the returned path.
    pub fn validate_project_location(&self, path: &Path) -> Result<PathBuf> {
        let dir = Dir::open(path, Access::Material)?;
        let location = dir.root(RootKind::Data)?;
        let bindings = self.registry.bindings.read().map_err(|_| unavailable())?;
        if bindings.roots.values().any(|registered| {
            registered.kind == RootKind::Project
                && same_path(&registered.path, &location.path)
                && registered.identity != location.identity
        }) {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "The linked project folder was replaced. Select it again.",
                    "已关联的工程目录被替换，请重新选择。"
                )
                .into(),
            ));
        }
        if bindings
            .roots
            .values()
            .filter(|other| other.kind != RootKind::Project)
            .chain(bindings.data_dir.iter())
            .any(|other| location.overlaps(other))
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Choose a project folder separate from the vault and app data.",
                    "请选择与知识库和应用数据互不包含的课题目录"
                )
                .into(),
            ));
        }
        Ok(location.path)
    }

    /// Preflight a prospective project grant against the live registry and other selected
    /// locations. No registration is made; `register` repeats its checks at activation.
    pub fn validate_project_binding(
        &self,
        id: RootId,
        path: &Path,
        separate: &[&Path],
    ) -> Result<()> {
        let dir = Dir::open(path, Access::Material)?;
        let root = dir.root(RootKind::Project)?;
        if separate
            .iter()
            .any(|p| !p.as_os_str().is_empty() && overlaps(&root.path, p))
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Keep code and manuscript folders separate from each other and from other materials.",
                    "代码和稿件目录须相互独立，且不能与其他材料目录重叠"
                )
                .into(),
            ));
        }
        self.registry
            .bindings
            .read()
            .map_err(|_| unavailable())?
            .check_registration(id, &root)
    }

    /// Register a user-selected tree. The same physical root and policy can be reopened by ID.
    pub fn register(&mut self, id: RootId, path: &Path, kind: RootKind) -> Result<()> {
        let _write = self.serial()?;
        let dir = Dir::open(path, Access::Material)?;
        self.register_locked(id, &dir, kind)
    }

    /// Resolve the exact private workspace directory for build outputs. A read-only dataset,
    /// a descendant, or a new directory occupying the same name is not the registered object.
    pub fn validate_data_dir(&self, path: &Path) -> Result<PathBuf> {
        let registered = self
            .registry
            .bindings
            .read()
            .map_err(|_| unavailable())?
            .data_dir
            .clone()
            .ok_or_else(|| {
                DeskError::Denied(
                    rd_core::tr!(
                        "App data folder not linked. Open the workspace first.",
                        "未绑定应用数据目录，请先打开工作区"
                    )
                    .into(),
                )
            })?;
        let selected = Dir::open(path, Access::Material)?;
        if selected.path != registered.path || selected.identity != registered.identity {
            return Err(DeskError::Denied(
                rd_core::tr!("Export path does not match the linked app data folder. Select the workspace again.", "导出位置不是已绑定的应用数据目录，请重新选择工作区").into(),
            ));
        }
        Ok(selected.path)
    }

    fn model_dir(&self) -> Result<Dir> {
        let root = self
            .registry
            .bindings
            .read()
            .map_err(|_| unavailable())?
            .data_dir
            .clone()
            .ok_or_else(|| {
                DeskError::Denied(
                    rd_core::tr!("Link the app data folder first.", "请先绑定应用数据目录").into(),
                )
            })?;
        let mut dir = root.pin()?;
        dir.enter(OsStr::new("models"), false, None)?;
        Ok(dir)
    }

    /// Inspect the existing private models directory without granting access to arbitrary roots.
    pub fn model_directory(&self) -> Result<PathBuf> {
        Ok(self.model_dir()?.path)
    }

    /// Open a single existing `.part` basename in the bound private cache for append only.
    pub fn open_model_partial(&self, name: &Path) -> Result<File> {
        let relative = RelPath::new(name)?;
        if relative.as_path().components().count() != 1
            || name.extension() != Some(OsStr::new("part"))
        {
            return Err(denied());
        }
        let dir = self.model_dir()?;
        let path = dir.path.join(relative.as_path());
        let file = OpenOptions::new()
            .access_mode(FILE_APPEND_DATA | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        check_leaf(&file, &path, false, false)?;
        Ok(file)
    }

    pub(crate) fn register_locked(&self, id: RootId, dir: &Dir, kind: RootKind) -> Result<()> {
        let root = dir.root(kind)?;
        let mut bindings = self.registry.bindings.write().map_err(|_| unavailable())?;
        bindings.check_registration(id, &root)?;
        bindings.roots.entry(id).or_insert(root);
        Ok(())
    }

    /// Reject a proposed external target that overlaps any registered root or application data.
    pub fn require_outside(&self, path: &Path) -> Result<()> {
        let bindings = self.registry.bindings.read().map_err(|_| unavailable())?;
        if bindings
            .roots
            .values()
            .chain(bindings.data_dir.iter())
            .any(|r| overlaps(path, &r.path))
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "The destination must be separate from the vault, code and app data.",
                    "目标目录必须独立于现有库、工程和应用数据"
                )
                .into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn get(&self, id: RootId) -> Result<Root> {
        self.registry
            .bindings
            .read()
            .map_err(|_| unavailable())?
            .roots
            .get(&id)
            .cloned()
            .ok_or_else(|| {
                DeskError::Missing(
                    rd_core::tr!(
                        "Folder not registered. Link the original folder first.",
                        "未登记此目录，请先关联原目录"
                    )
                    .into(),
                )
            })
    }

    pub(crate) fn stage_dir(
        &self,
        parent: &Path,
        volume: &Dir,
        workspace: WorkspaceId,
    ) -> Result<Dir> {
        let data = self
            .registry
            .bindings
            .read()
            .map_err(|_| unavailable())?
            .data_dir
            .clone();
        let mut dir =
            if let Some(data) = data.filter(|d| d.identity.volume == volume.identity.volume) {
                data.pin()?
            } else {
                self.require_outside(&parent.join("ResearchDesk-Staging"))?;
                Dir::open(parent, Access::Material)?
            };
        if dir.identity.volume != volume.identity.volume {
            return Err(DeskError::Unavailable(
                rd_core::tr!(
                    "No safe staging location on this volume. Check the app data folder.",
                    "无同卷安全暂存位置，请检查应用数据目录"
                )
                .into(),
            ));
        }
        dir.enter(OsStr::new("ResearchDesk-Staging"), true, None)?;
        dir.enter(OsStr::new(&workspace.to_string()), true, None)?;
        Ok(dir)
    }

    /// Resolve an existing entry or one missing final component, never following a reparse point.
    pub fn resolve(&self, file: &FileRef) -> Result<PathBuf> {
        let mut dir = self.get(file.root)?.pin()?;
        let path = dir.descend(&file.path, false)?;
        match attributes(&path) {
            Ok(handle) => check_leaf(&handle, &path, false, true)?,
            Err(e) if missing(&e) => (),
            Err(e) => return Err(e),
        }
        Ok(path)
    }

    pub(crate) fn read_registered(&self, file: &FileRef) -> Result<File> {
        let mut dir = self.get(file.root)?.pin()?;
        read_leaf(&dir.descend(&file.path, false)?, false, false)
    }

    pub(crate) fn verified_input(&self, file: &FileRef, expected: Revision) -> Result<File> {
        let handle = match self.read_registered(file) {
            Err(e) if missing(&e) => {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "Source {} removed. Select again.",
                    "来源 {} 已移除，请重新选择",
                    file.path
                )));
            }
            result => result?,
        };
        if Revision::reader(&handle)? != expected {
            return Err(DeskError::Conflict(rd_core::trf!(
                "Source {} changed. Compare and approve again.",
                "来源 {} 已变化，请重新比对并批准",
                file.path
            )));
        }
        Ok(handle)
    }

    pub(crate) fn check_revisions(&self, scope: &Scope) -> Result<()> {
        for (file, expected) in &scope.revisions {
            self.verified_input(file, *expected)?;
        }
        Ok(())
    }
}
