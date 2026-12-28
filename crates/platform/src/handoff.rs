//! Single-use document and folder handoffs, distinct from cancellable experiment jobs.
use crate::{
    Gate, Permit, RootKind, Roots,
    harness_session::spawn_console,
    paths::{Access, Dir, Root, absolute, open_pinned, read_leaf},
};
use rd_core::{
    Decision, DeskError, Effect, FileRef, Launch, LineSpan, OpenHandoff, RelPath, Result, Revision,
    RootId, Scope,
};
use std::{
    env,
    fmt::Write,
    fs::File,
    io::{self, Read, Seek},
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr,
};
use windows_sys::Win32::{
    Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
    System::{
        Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        Registry::{HKEY, RegCloseKey},
    },
    UI::{
        Shell::{
            ASSOCKEY_SHELLEXECCLASS, AssocQueryKeyW, SEE_MASK_CLASSKEY, SEE_MASK_FLAG_NO_UI,
            SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, SHParseDisplayName,
            ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

/// Fixed argument conventions. No user-defined templates, shell commands or operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OpenAdapter {
    System,
    File,
    Folder,
    VsCode,
    PyCharm,
    Idea,
    Neovim,
    Obsidian,
}

/// A Windows association, or a user-selected native executable with one fixed adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OpenApp {
    #[default]
    System,
    Program {
        exe: PathBuf,
        adapter: OpenAdapter,
    },
}

impl OpenApp {
    /// UI name for the chosen program or Windows default association.
    pub fn label(&self) -> String {
        match self {
            Self::System => system_label().to_owned(),
            Self::Program { exe, .. } => exe
                .file_name()
                .unwrap_or(exe.as_os_str())
                .to_string_lossy()
                .into_owned(),
        }
    }

    /// A selected adapter, including System for an association.
    pub fn adapter(&self) -> OpenAdapter {
        match self {
            Self::System => OpenAdapter::System,
            Self::Program { adapter, .. } => *adapter,
        }
    }

    /// Validate a selected program without launching or modifying Windows associations.
    pub fn validate(&self) -> Result<()> {
        if let Self::Program { exe, adapter } = self {
            pin_program(exe, *adapter)?;
        }
        Ok(())
    }
}

fn pin_program(exe: &Path, adapter: OpenAdapter) -> Result<(Dir, File)> {
    check_display_path(exe)?;
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let known = match adapter {
        OpenAdapter::VsCode => matches!(
            name.as_str(),
            "code.exe" | "code - insiders.exe" | "code-insiders.exe"
        ),
        OpenAdapter::PyCharm => name == "pycharm64.exe",
        OpenAdapter::Idea => name == "idea64.exe",
        OpenAdapter::Neovim => name == "nvim.exe",
        OpenAdapter::Obsidian => name == "obsidian.exe",
        OpenAdapter::File | OpenAdapter::Folder => {
            let stem = name.strip_suffix(".exe").unwrap_or_default();
            !stem.is_empty()
                && !matches!(
                    stem,
                    "cmd"
                        | "command"
                        | "explorer"
                        | "openwith"
                        | "powershell"
                        | "powershell_ise"
                        | "pwsh"
                        | "bash"
                        | "sh"
                        | "zsh"
                        | "fish"
                        | "dash"
                        | "ksh"
                        | "busybox"
                        | "wsl"
                        | "wslhost"
                        | "wscript"
                        | "cscript"
                        | "mshta"
                        | "rundll32"
                        | "regsvr32"
                        | "msiexec"
                        | "msbuild"
                        | "installutil"
                        | "regasm"
                        | "regsvcs"
                        | "wmic"
                        | "forfiles"
                        | "conhost"
                        | "wt"
                        | "node"
                        | "nodejs"
                        | "deno"
                        | "bun"
                        | "java"
                        | "javaw"
                        | "julia"
                        | "lua"
                        | "luajit"
                        | "perl"
                        | "ruby"
                        | "php"
                        | "py"
                        | "pyw"
                        | "r"
                        | "rscript"
                )
                && !stem.starts_with("python")
        }
        OpenAdapter::System => false,
    };
    if !exe.is_absolute() || !known {
        return Err(DeskError::Denied(
            rd_core::tr!("Choose a matching local .exe. Launchers, interpreters, scripts and shortcuts are not allowed.", "请选择与打开方式匹配的本机 .exe，不接受启动器、解释器、脚本或快捷方式").into(),
        ));
    }
    open_pinned(exe, Access::Material).map_err(|e| {
        DeskError::Unavailable(rd_core::trf!(
            "Cannot safely open {}: {e}. Select an installed app again.",
            "无法安全打开 {}：{e}。请重新选择已安装的应用",
            exe.display()
        ))
    })
}

/// Reject invisible text controls that could disguise a path in the approval dialog.
fn check_display_path(path: &Path) -> Result<()> {
    let text = path.to_str().ok_or_else(scope_mismatch)?;
    if text.chars().any(|c| {
        matches!(
            c,
            '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}'
        )
    }) {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Hidden direction or formatting marks in path.",
                "路径包含隐藏的方向或格式控制符"
            )
            .into(),
        ));
    }
    Ok(())
}

/// Normalize a source extension, not permission to invoke its registered action.
pub fn normalize_open_extension(ext: &str) -> Result<String> {
    let ext = ext.trim();
    let ext = ext.strip_prefix('.').unwrap_or(ext).to_lowercase();
    if ext.is_empty()
        || ext.trim() != ext
        || ext
            .chars()
            .any(|c| c.is_control() || ".\\/<>:\"|?*".contains(c))
        || matches!(
            ext.as_str(),
            "exe"
                | "com"
                | "bat"
                | "cmd"
                | "dll"
                | "cpl"
                | "scr"
                | "pif"
                | "lnk"
                | "url"
                | "website"
                | "scf"
                | "msc"
                | "msi"
                | "msp"
                | "mst"
                | "msix"
                | "appx"
                | "appref-ms"
                | "appinstaller"
                | "application"
                | "reg"
                | "hta"
                | "inf"
                | "chm"
                | "iso"
                | "img"
                | "jar"
                | "jse"
                | "vbs"
                | "vbe"
                | "wsf"
                | "wsh"
                | "sct"
                | "settingcontent-ms"
                | "search-ms"
                | "library-ms"
                | "code-workspace"
                | "sln"
                | "slnx"
                | "suo"
        )
    {
        return Err(DeskError::Invalid(
            rd_core::tr!("Only document and source files are supported. Programs, shortcuts and project descriptors are not allowed.", "仅支持文档和源码，不接受程序、快捷方式或工程描述文件").into(),
        ));
    }
    check_display_path(Path::new(&ext))?;
    Ok(ext)
}

fn system_label() -> &'static str {
    rd_core::tr!("Windows default", "Windows 默认")
}

// Only inert text formats and non-script source types can use an open verb.
// Unknown extensions, archives and scripts are selected in Explorer, never activated.
fn source_class(path: &Path) -> Option<&'static str> {
    const CLASSES: &[&str] = &[
        ".txt",
        ".md",
        ".markdown",
        ".rst",
        ".tex",
        ".bib",
        ".json",
        ".jsonl",
        ".toml",
        ".yaml",
        ".yml",
        ".rs",
        ".c",
        ".h",
        ".cc",
        ".cpp",
        ".cxx",
        ".hpp",
        ".hxx",
        ".go",
        ".css",
    ];
    let ext = path.extension()?.to_str()?;
    CLASSES
        .iter()
        .copied()
        .find(|class| class[1..].eq_ignore_ascii_case(ext))
}

/// Only registered folders or versioned files can enter the external handoff path.
#[derive(Clone, Debug)]
pub enum ToolTarget {
    CodeProject(RootId),
    /// Open a visible project file as bytes, without requiring a UTF-8 preview.
    ProjectFile(FileRef),
    /// Select a project file in Explorer without decoding it or invoking its association.
    Reveal(FileRef),
    CodeLocation {
        file: FileRef,
        lines: LineSpan,
        sha: Revision,
    },
    Note(FileRef),
    /// A real, explicitly authorized file path and the digest of the displayed PDF.
    Pdf {
        path: PathBuf,
        sha: Revision,
    },
}

impl ToolTarget {
    /// Registered workspace root, if the target is relative to one.
    pub fn root(&self) -> Option<RootId> {
        match self {
            Self::CodeProject(id) => Some(*id),
            Self::CodeLocation { file, .. }
            | Self::ProjectFile(file)
            | Self::Reveal(file)
            | Self::Note(file) => Some(file.root),
            Self::Pdf { .. } => None,
        }
    }

    /// File affected by an open, if it has a registered relative reference.
    pub fn file(&self) -> Option<&FileRef> {
        match self {
            Self::CodeLocation { file, .. }
            | Self::ProjectFile(file)
            | Self::Reveal(file)
            | Self::Note(file) => Some(file),
            Self::CodeProject(_) | Self::Pdf { .. } => None,
        }
    }

    /// Button and approval label for a project file's Windows action, without I/O.
    pub fn source_label(path: &Path) -> &'static str {
        if source_class(path).is_some() {
            system_label()
        } else {
            Self::reveal_label()
        }
    }

    /// Explorer selection never activates the file, even for a known document extension.
    pub fn reveal_label() -> &'static str {
        rd_core::tr!("Show in folder", "在文件夹中显示")
    }

    fn association(&self) -> Option<&'static str> {
        match self {
            Self::ProjectFile(file) | Self::CodeLocation { file, .. } => {
                source_class(file.path.as_path())
            }
            Self::CodeProject(_) => Some("Folder"),
            Self::Note(_) => Some(".md"),
            Self::Pdf { .. } => Some(".pdf"),
            Self::Reveal(_) => None,
        }
    }

    /// True only when Windows may activate the target, as opposed to selecting it in Explorer.
    pub fn offers_system_open(&self) -> bool {
        self.association().is_some()
    }

    /// Compatible fixed adapters for a direct, explicitly approved handoff.
    pub fn allowed_adapters(&self) -> &'static [OpenAdapter] {
        use OpenAdapter::*;
        match self {
            Self::CodeProject(_) => &[System, Folder, VsCode, PyCharm, Idea, Neovim],
            Self::Reveal(_) => &[System],
            Self::ProjectFile(_) if !self.offers_system_open() => &[File, VsCode, Neovim],
            Self::ProjectFile(_) | Self::CodeLocation { .. } => &[System, File, VsCode, Neovim],
            Self::Note(_) => &[System, File, VsCode, Neovim, Obsidian],
            Self::Pdf { .. } => &[System, File],
        }
    }

    /// Freeze the safe canonical path, source identity and revision; no process is started here.
    pub fn prepare(self, roots: &Roots, mut scope: Scope) -> Result<ToolPlan> {
        let registered = self.root().map(|id| roots.get(id)).transpose()?;
        if let Self::CodeLocation { file, .. } | Self::ProjectFile(file) | Self::Reveal(file) =
            &self
        {
            if !registered
                .as_ref()
                .is_some_and(|r| r.kind == RootKind::Project)
            {
                return Err(scope_mismatch());
            }
            if let Some(ext) = file.path.as_path().extension() {
                let ext = ext.to_str().ok_or_else(scope_mismatch)?;
                if ext.trim() != ext {
                    return Err(scope_mismatch());
                }
                normalize_open_extension(ext)?;
            }
        }
        let pin = |file: &FileRef| -> Result<_> {
            let mut dir = registered.as_ref().ok_or_else(scope_mismatch)?.pin()?;
            let path = dir.descend(&file.path, false)?;
            let handle = read_leaf(&path, false, false)?;
            let identity = file_identity(&handle)?;
            Ok((dir, path, handle, identity))
        };
        let (path, revision, identity) = match (&self, scope.revisions.as_slice()) {
            (Self::CodeProject(_), []) => {
                let root = registered.as_ref().ok_or_else(scope_mismatch)?;
                if root.kind != RootKind::Project {
                    return Err(scope_mismatch());
                }
                (root.pin()?.path, None, None)
            }
            (Self::ProjectFile(file) | Self::Reveal(file), []) => {
                let (_dir, path, handle, identity) = pin(file)?;
                let sha = Revision::reader(&handle)?;
                scope.revisions.push((file.clone(), sha));
                (path, Some(sha), Some(identity))
            }
            (Self::CodeLocation { file, lines, sha }, [(source, expected)])
                if file == source && sha == expected =>
            {
                let (_dir, path, _handle, identity) = pin(file)?;
                let doc = roots.read_text(file)?;
                if doc.revision != Some(*sha) {
                    return Err(DeskError::Conflict(
                        rd_core::tr!(
                            "Source code changed. Check the line number again.",
                            "源码已变化，请重新核对行号"
                        )
                        .into(),
                    ));
                }
                if lines.start == 0
                    || lines.end < lines.start
                    || doc.text.split('\n').nth(lines.end as usize - 1).is_none()
                {
                    return Err(DeskError::Invalid(
                        rd_core::tr!(
                            "Line outside the source file. Select another line.",
                            "定位超出源码行范围，请重新选择"
                        )
                        .into(),
                    ));
                }
                (path, Some(*sha), Some(identity))
            }
            (Self::Note(file), [(source, sha)])
                if file == source
                    && file
                        .path
                        .as_path()
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("md")) =>
            {
                if !registered
                    .as_ref()
                    .is_some_and(|r| r.kind == RootKind::Vault)
                {
                    return Err(scope_mismatch());
                }
                let (_dir, path, _handle, identity) = pin(file)?;
                if roots.read_text(file)?.revision != Some(*sha) {
                    return Err(DeskError::Conflict(
                        rd_core::tr!(
                            "Note changed. Refresh and select it again.",
                            "笔记已变化，请刷新并重新选择"
                        )
                        .into(),
                    ));
                }
                (path, Some(*sha), Some(identity))
            }
            (Self::Pdf { path, sha }, []) => {
                let (_dir, file, path) = pin_pdf(roots, path, *sha)?;
                let identity = file_identity(&file)?;
                verify_pdf(&file, *sha)?;
                (path, Some(*sha), Some(identity))
            }
            _ => return Err(scope_mismatch()),
        };
        check_display_path(&path)?;
        Ok(ToolPlan {
            target: self,
            scope,
            path,
            revision,
            identity,
            registered,
            roots: roots.clone(),
        })
    }
}

fn scope_mismatch() -> DeskError {
    DeskError::Denied(
        rd_core::tr!(
            "Handoff target does not match the approved folder or file version.",
            "交接目标与已授权的目录或文件版本不符"
        )
        .into(),
    )
}

fn pin_pdf(roots: &Roots, path: &Path, sha: Revision) -> Result<(Dir, File, PathBuf)> {
    let path = absolute(path, Access::Material)?;
    let archived = path.extension().is_none()
        && path
            .file_name()
            .is_some_and(|n| n == sha.to_string().as_str())
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "objects");
    if archived {
        let data = path
            .parent()
            .and_then(Path::parent)
            .ok_or_else(scope_mismatch)?;
        roots.validate_data_dir(data)?;
    } else if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Only original PDFs or PDFs pinned in the current data folder can open externally.",
                "只能外部打开真实 PDF 或当前数据目录中已固定的 PDF"
            )
            .into(),
        ));
    }
    let (dir, file) = open_pinned(&path, Access::Material)?;
    let path = dir.path.join(path.file_name().ok_or_else(scope_mismatch)?);
    Ok((dir, file, path))
}

fn verify_pdf(mut file: &File, sha: Revision) -> Result<()> {
    if Revision::reader(file)? != sha {
        return Err(DeskError::Conflict(
            rd_core::tr!(
                "The source version changed. Reopen and confirm the PDF.",
                "原文已换版，请重新打开并确认该 PDF"
            )
            .into(),
        ));
    }
    file.rewind()?;
    let mut header = [0u8; 5];
    if file.read(&mut header)? != header.len() || &header != b"%PDF-" {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "The original is not a PDF. No open request was sent.",
                "原件不是 PDF，未提交打开请求"
            )
            .into(),
        ));
    }
    Ok(())
}

fn file_identity(file: &File) -> Result<(u32, u32, u32)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` owns a live Windows handle and `info` is fully writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

/// A desktop-authorized Explorer gesture. A registered target includes the expected attachment;
/// a project directory must be the exact saved location, not a path inferred from its name.
pub enum ExplorerItem<'a> {
    File(&'a FileRef, &'a Path),
    Folder(RootId, &'a Path, Option<&'a RelPath>),
    Project(&'a Path),
    Pdf(&'a Path, Revision),
}

enum ExplorerSource {
    Folder(Root),
    Select {
        identity: (u32, u32, u32),
        registered: Option<RootId>,
    },
}

/// One revocable request to navigate Explorer. Its permit cannot be extracted, rebound to
/// an application, or submitted to the general document/command handoff.
#[must_use]
pub struct ExplorerPlan {
    roots: Roots,
    source: ExplorerSource,
    permit: Permit,
}

impl ExplorerItem<'_> {
    /// Freeze metadata on the explicit menu click. Hashing and Shell calls belong to `show`.
    /// Reject stale attachments, unsafe paths and unrelated source approvals.
    pub fn approve(self, gate: &Gate, roots: &Roots, scope: Scope) -> Result<ExplorerPlan> {
        if !scope.revisions.is_empty() {
            return Err(scope_mismatch());
        }
        let registered = |id, expected: &Path| {
            let root = roots.get(id)?;
            if !matches!(root.kind, RootKind::Project | RootKind::Vault) || root.path != expected {
                return Err(scope_mismatch());
            }
            root.pin()
        };
        let (path, source, revision) = match self {
            Self::File(file, base) => {
                let mut dir = registered(file.root, base)?;
                let path = dir.descend(&file.path, false)?;
                let source = ExplorerSource::Select {
                    identity: file_identity(&read_leaf(&path, false, false)?)?,
                    registered: Some(file.root),
                };
                (path, source, None)
            }
            Self::Folder(id, base, relative) => {
                let mut dir = registered(id, base)?;
                if let Some(relative) = relative {
                    let path = dir.descend(relative, false)?;
                    dir = Dir::open(&path, Access::Material)?;
                    if dir.path != path {
                        return Err(scope_mismatch());
                    }
                }
                // This is only a read-only identity snapshot. Never register a new root.
                let folder = dir.root(RootKind::Data)?;
                (dir.path, ExplorerSource::Folder(folder), None)
            }
            Self::Project(path) => {
                let path = roots.validate_project_location(path)?;
                let dir = Dir::open(&path, Access::Material)?;
                let folder = dir.root(RootKind::Data)?;
                (dir.path, ExplorerSource::Folder(folder), None)
            }
            Self::Pdf(path, sha) => {
                let (_dir, file, path) = pin_pdf(roots, path, sha)?;
                let source = ExplorerSource::Select {
                    identity: file_identity(&file)?,
                    registered: None,
                };
                (path, source, Some(sha))
            }
        };
        check_display_path(&path)?;
        let id = gate.stage(
            scope,
            Effect::Open(OpenHandoff {
                path,
                revision,
                association: matches!(&source, ExplorerSource::Folder(_))
                    .then(|| "Folder".to_owned()),
                launch: None,
                new_console: false,
            }),
        );
        let permit = gate
            .decide(id, Decision::Approve)?
            .ok_or_else(scope_mismatch)?;
        permit.auth.check(Some(roots))?;
        Ok(ExplorerPlan {
            roots: roots.clone(),
            source,
            permit,
        })
    }
}

impl ExplorerPlan {
    fn description(&self) -> &OpenHandoff {
        let Effect::Open(open) = self.permit.effect() else {
            unreachable!()
        };
        open
    }

    /// Exact canonical path selected by the user, never a shell expression.
    pub fn path(&self) -> &Path {
        &self.description().path
    }

    fn class(&self) -> Option<&str> {
        self.description().association.as_deref()
    }

    fn pin(&self) -> Result<(Dir, Option<File>)> {
        self.permit.auth.check(Some(&self.roots))?;
        match &self.source {
            ExplorerSource::Folder(folder) => Ok((folder.pin()?, None)),
            ExplorerSource::Select {
                identity,
                registered,
            } => {
                let _base = registered.map(|id| self.roots.get(id)?.pin()).transpose()?;
                let (dir, file) = if let Some(sha) = self.description().revision {
                    let (dir, file, _) = pin_pdf(&self.roots, self.path(), sha)?;
                    (dir, file)
                } else {
                    open_pinned(self.path(), Access::Material)?
                };
                if file_identity(&file)? != *identity
                    || self.path().parent() != Some(dir.path.as_path())
                {
                    return Err(DeskError::Conflict(
                        rd_core::tr!(
                            "File replaced. Select it again.",
                            "文件已被替换，请重新选择。"
                        )
                        .into(),
                    ));
                }
                if let Some(sha) = self.description().revision {
                    verify_pdf(&file, sha)?;
                }
                Ok((dir, Some(file)))
            }
        }
    }

    /// Consume this gesture on a blocking worker. Pin through OS dispatch and never activate files.
    pub fn show(self) -> Result<()> {
        let _source = self.pin()?;
        self.permit.auth.start_job()?;
        system_handoff(self.path(), self.class())
    }
}

/// Read-only preview bound to its workspace, canonical destination and source versions.
pub struct ToolPlan {
    target: ToolTarget,
    scope: Scope,
    path: PathBuf,
    revision: Option<Revision>,
    identity: Option<(u32, u32, u32)>,
    registered: Option<Root>,
    roots: Roots,
}

impl ToolPlan {
    /// Borrow the typed destination.
    pub fn target(&self) -> &ToolTarget {
        &self.target
    }
    /// Borrow the task and exact registered file fingerprints.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    /// The readable canonical destination, not a shell expression.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Preflight revision for the displayed PDF or document, if any.
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    fn argv(&self, adapter: OpenAdapter) -> Vec<String> {
        use OpenAdapter::*;
        let path = self.path.display().to_string();
        match adapter {
            VsCode => match self.target {
                ToolTarget::CodeLocation { lines, .. } => vec![
                    "--new-window".into(),
                    "--goto".into(),
                    format!("{path}:{}", lines.start),
                ],
                ToolTarget::CodeProject(_) => vec![path],
                _ => vec!["--new-window".into(), path],
            },
            Neovim => {
                // Keep runtime plugins (including directory browsing), not user or project init/modelines.
                let mut args = vec![
                    "-u".into(),
                    "NORC".into(),
                    "--cmd".into(),
                    "set nomodeline noexrc".into(),
                ];
                if let ToolTarget::CodeLocation { lines, .. } = self.target {
                    args.push(format!("+{}", lines.start));
                }
                args.extend(["--".into(), path]);
                args
            }
            Obsidian => {
                let mut uri = String::from("obsidian://open?path=");
                // The absolute path overrides vault names; spaces are %20, not '+'.
                for byte in path.bytes() {
                    if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                        uri.push(byte as char);
                    } else {
                        write!(uri, "%{byte:02X}").unwrap();
                    }
                }
                vec![uri]
            }
            File | Folder | PyCharm | Idea => vec![path],
            System => vec![],
        }
    }

    /// Check the live workspace registry without touching the filesystem.
    pub fn check_registry(&self, roots: &Roots) -> Result<()> {
        if !self.roots.shares_registry(roots) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Workspace changed. Select again.",
                    "已切换工作区，请重新选择"
                )
                .into(),
            ));
        }
        Ok(())
    }

    /// Reject a switched registry, a replaced folder or an edited source before approval.
    pub fn revalidate(&self, roots: &Roots) -> Result<()> {
        self.check_registry(roots)?;
        let _pinned = self.pin_source()?;
        roots.check_revisions(&self.scope)
    }

    fn pin_source(&self) -> Result<(Dir, Option<File>)> {
        if let Some(root) = self.target.root() {
            let registered = self.roots.get(root)?;
            if Some(&registered) != self.registered.as_ref() {
                return Err(scope_mismatch());
            }
            let mut dir = registered.pin()?;
            let file = if let Some(file) = self.target.file() {
                let path = dir.descend(&file.path, false)?;
                let handle = read_leaf(&path, false, false)?;
                if path != self.path
                    || (self.identity.is_some() && Some(file_identity(&handle)?) != self.identity)
                {
                    return Err(DeskError::Conflict(
                        rd_core::tr!(
                            "File replaced. Select it again.",
                            "文件已被替换，请重新选择。"
                        )
                        .into(),
                    ));
                }
                Some(handle)
            } else {
                None
            };
            Ok((dir, file))
        } else {
            let (dir, file) = open_pinned(&self.path, Access::Material)?;
            if Some(file_identity(&file)?) != self.identity {
                return Err(DeskError::Conflict(
                    rd_core::tr!(
                        "Original PDF replaced. Reopen and confirm.",
                        "PDF 原件已替换，请重新打开并确认"
                    )
                    .into(),
                ));
            }
            verify_pdf(&file, self.revision.expect("prepared PDF revision"))?;
            Ok((dir, Some(file)))
        }
    }

    /// Bind a Windows association or pin an explicitly selected executable up to approval.
    pub fn bind(&self, app: &OpenApp) -> Result<ToolLaunch> {
        let adapter = app.adapter();
        if !self.target.allowed_adapters().contains(&adapter) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This target cannot open that way. Choose a compatible external app.",
                    "此目标不支持该打开方式；请选择适用的外部应用"
                )
                .into(),
            ));
        }
        let (launch, program) = match app {
            OpenApp::System => (None, None),
            OpenApp::Program { exe, adapter } => {
                let (dir, file) = pin_program(exe, *adapter)?;
                let exe = dir
                    .path
                    .join(exe.file_name().expect("validated program basename"));
                self.roots.require_outside(&exe)?;
                let launch = Launch {
                    exe,
                    args: self.argv(*adapter),
                    cwd: dir.path.clone(),
                    env: Default::default(),
                    timeout_s: 0,
                };
                (Some(launch), Some((dir, file)))
            }
        };
        let association = if launch.is_none() {
            self.target.association()
        } else {
            None
        };
        let label = if launch.is_none() && association.is_none() {
            ToolTarget::reveal_label().to_owned()
        } else {
            app.label()
        };
        Ok(ToolLaunch {
            effect: Effect::Open(OpenHandoff {
                path: self.path.clone(),
                revision: self.revision,
                association: association.map(str::to_owned),
                launch,
                new_console: adapter == OpenAdapter::Neovim,
            }),
            label,
            plan: ToolPlan {
                target: self.target.clone(),
                scope: self.scope.clone(),
                path: self.path.clone(),
                revision: self.revision,
                identity: self.identity,
                registered: self.registered.clone(),
                roots: self.roots.clone(),
            },
            _program: program,
        })
    }
}

/// Pinned approved operation, never an arbitrary unmanaged `Launch` supplied by a caller.
pub struct ToolLaunch {
    effect: Effect,
    label: String,
    plan: ToolPlan,
    _program: Option<(Dir, File)>,
}

impl ToolLaunch {
    /// Exact effect to display and stage with the existing approval gate.
    pub fn effect(&self) -> &Effect {
        &self.effect
    }

    /// The destination, revision, exact argv or explicit system association shown to the user.
    pub fn description(&self) -> &OpenHandoff {
        let Effect::Open(open) = &self.effect else {
            unreachable!()
        };
        open
    }

    /// The visible application name, not a path or a command.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Consume only the matching permit. Success acknowledges handoff, not a save or receipt.
    pub fn handoff(self, permit: Permit) -> Result<()> {
        if permit.scope() != &self.plan.scope || permit.effect() != &self.effect {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Handoff differs from the approval. Confirm again.",
                    "交接内容与批准不符，请重新确认"
                )
                .into(),
            ));
        }
        let Effect::Open(open) = permit.effect() else {
            return Err(scope_mismatch());
        };
        if let Some(launch) = &open.launch {
            self.plan.roots.require_outside(&launch.exe)?;
        }
        // Pin all parents and the actual source across final authorization and OS dispatch.
        // Release on return so the selected editor can save normally.
        let _source = self.plan.pin_source()?;
        permit.auth.check(Some(&self.plan.roots))?;
        permit.auth.start_job()?;
        match (&open.launch, open.association.as_deref()) {
            (Some(launch), None) => spawn(launch, open.new_console),
            (None, class) => system_handoff(&open.path, class),
            (Some(_), Some(_)) => Err(scope_mismatch()),
        }
    }
}

fn spawn(launch: &Launch, console: bool) -> Result<()> {
    const VARS: &[&str] = &[
        "APPDATA",
        "LOCALAPPDATA",
        "PATH",
        "PROCESSOR_ARCHITECTURE",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "SystemDrive",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "WINDIR",
    ];
    // These processes belong to the user. Dropping our handles does not close the application.
    if console {
        drop(spawn_console(launch, VARS)?);
        return Ok(());
    }
    let mut command = Command::new(&launch.exe);
    command
        .args(&launch.args)
        .current_dir(&launch.cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in VARS {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    drop(command.spawn().map_err(|e| {
        DeskError::Unavailable(rd_core::trf!(
            "Could not hand off to {}: {e}",
            "无法交接给 {}：{e}",
            launch.exe.display()
        ))
    })?);
    Ok(())
}

fn system_handoff(path: &Path, class: Option<&str>) -> Result<()> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: this guard is created only by successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
    struct ClassKey(HKEY);
    impl Drop for ClassKey {
        fn drop(&mut self) {
            // SAFETY: owns the HKEY returned by AssocQueryKeyW.
            unsafe { RegCloseKey(self.0) };
        }
    }
    // SAFETY: reserved pointer is null; this worker balances successful initialization.
    let status = unsafe {
        CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if status < 0 {
        return Err(DeskError::Unavailable(rd_core::trf!(
            "Could not initialize Windows Shell (HRESULT {status:#x})",
            "无法初始化 Windows 外壳（HRESULT {status:#x}）"
        )));
    }
    let _apartment = Apartment;
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let Some(class) = class else {
        let mut item = ptr::null_mut();
        // SAFETY: COM is initialized; the pinned absolute DOS path is NUL-terminated.
        // No binding context or attribute queries are needed for this single item.
        let status = unsafe {
            SHParseDisplayName(
                file.as_ptr(),
                ptr::null_mut(),
                &mut item,
                0,
                ptr::null_mut(),
            )
        };
        if status < 0 || item.is_null() {
            return Err(DeskError::Unavailable(rd_core::trf!(
                "Windows could not locate this file (HRESULT {status:#x})",
                "Windows 无法定位此文件（HRESULT {status:#x}）"
            )));
        }
        // SAFETY: with count zero, the absolute PIDL identifies the file to select in its
        // parent, not a folder to open. The Shell allocation belongs to us until freed.
        let status = unsafe {
            let result = SHOpenFolderAndSelectItems(item, 0, ptr::null(), 0);
            CoTaskMemFree(item.cast());
            result
        };
        if status < 0 {
            return Err(DeskError::Unavailable(rd_core::trf!(
                "Could not select the file in Explorer (HRESULT {status:#x})",
                "无法在资源管理器中选中文件（HRESULT {status:#x}）"
            )));
        }
        return Ok(());
    };
    let verb: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
    let mut key = ptr::null_mut();
    // SAFETY: all strings are NUL-terminated; `key` is a writable, aligned HKEY output.
    let status = unsafe {
        AssocQueryKeyW(
            0,
            ASSOCKEY_SHELLEXECCLASS,
            class.as_ptr(),
            verb.as_ptr(),
            &mut key,
        )
    };
    if status < 0 || key.is_null() {
        return Err(DeskError::Unavailable(
            rd_core::tr!(
                "No compatible default app. Set one in Windows Settings.",
                "没有适用的默认应用，请在 Windows 设置中指定"
            )
            .into(),
        ));
    }
    let key = ClassKey(key);
    // Give the Shell the approved class and exact source path, including extensionless PDF objects.
    // No command string, parameters, alternate verbs, registry writes, or implicit app fallback.
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_CLASSKEY | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        hkeyClass: key.0,
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: all pointed-to buffers and the class key remain valid throughout the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(DeskError::Unavailable(rd_core::trf!(
            "Windows rejected the open request: {}",
            "Windows 未接受打开请求：{}",
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_selects_documents_without_activation_and_rejects_replacements() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-case-").tempdir()?;
        let base = temp.path().join("代码 & 资料");
        std::fs::create_dir(&base)?;
        let root = RootId::new();
        let mut roots = Roots::default();
        roots.register(root, &base, RootKind::Project)?;
        let gate = Gate::with_roots(roots.clone());
        let source = FileRef {
            root,
            path: RelPath::new("文件, 1.md")?,
        };
        let path = base.join(&source.path);
        std::fs::write(&path, b"original")?;
        let prepare =
            || ExplorerItem::File(&source, &base).approve(&gate, &roots, Scope::default());
        let plan = prepare()?;
        assert_eq!(plan.path(), path);
        assert_eq!(plan.class(), None);
        assert!(plan.pin()?.1.is_some());
        std::fs::rename(&path, base.join("old.md"))?;
        std::fs::write(&path, b"original")?;
        assert!(matches!(plan.pin(), Err(DeskError::Conflict(_))));
        let pending = prepare()?;
        gate.revoke_pending();
        assert!(matches!(pending.pin(), Err(DeskError::Denied(_))));
        Ok(())
    }

    #[test]
    fn explorer_requires_pinned_real_folders_and_refuses_junctions() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-case-").tempdir()?;
        let base = temp.path().join("code");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(base.join("src"))?;
        std::fs::create_dir(&outside)?;
        std::fs::write(base.join("text.md"), b"file")?;
        let root = RootId::new();
        let mut roots = Roots::default();
        roots.register(root, &base, RootKind::Project)?;
        let gate = Gate::with_roots(roots.clone());
        let folder = |part: &str| {
            ExplorerItem::Folder(root, &base, Some(&RelPath::new(part)?)).approve(
                &gate,
                &roots,
                Scope::default(),
            )
        };
        let plan = folder("src")?;
        assert_eq!(plan.path(), base.join("src"));
        assert_eq!(plan.class(), Some("Folder"));
        assert!(plan.pin()?.1.is_none());
        assert!(folder("text.md").is_err());
        assert!(
            ExplorerItem::Folder(root, &outside, None)
                .approve(&gate, &roots, Scope::default())
                .is_err()
        );
        std::fs::rename(base.join("src"), base.join("saved"))?;
        std::fs::create_dir(base.join("src"))?;
        assert!(matches!(plan.pin(), Err(DeskError::Conflict(_))));
        let junction = base.join("portal");
        junction::create(&outside, &junction).unwrap();
        let rejected = folder("portal").is_err();
        junction::delete(&junction).unwrap();
        assert!(rejected);
        Ok(())
    }

    #[test]
    fn explorer_checks_pdf_bytes_and_digest_before_shell_dispatch() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-case-").tempdir()?;
        let roots = Roots::default();
        let gate = Gate::with_roots(roots.clone());
        let path = temp.path().join("article.pdf");
        let bytes = b"%PDF-1.7\nsample";
        std::fs::write(&path, bytes)?;
        let prepare = |sha| ExplorerItem::Pdf(&path, sha).approve(&gate, &roots, Scope::default());
        assert!(matches!(
            prepare(Revision::of(b"stale"))?.pin(),
            Err(DeskError::Conflict(_))
        ));
        let plan = prepare(Revision::of(bytes))?;
        assert_eq!(plan.class(), None);
        assert!(plan.pin()?.1.is_some());
        std::fs::write(&path, b"invalid")?;
        assert!(matches!(
            prepare(Revision::of(b"invalid"))?.pin(),
            Err(DeskError::Invalid(_))
        ));
        Ok(())
    }

    #[test]
    fn source_association_uses_only_the_final_document_extension() {
        for (path, class) in [
            ("main.RS", ".rs"),
            ("A & B.txt", ".txt"),
            ("notes.v2.MD", ".md"),
            ("手稿.TeX", ".tex"),
        ] {
            assert_eq!(source_class(Path::new(path)), Some(class));
        }
        for path in [
            "a.md.py",
            "b.js",
            "c.PS1",
            "d.cmd",
            "e.pdf.lnk",
            "f.url",
            "g.zip",
            "h.txt ",
            "i.hta",
            "j.bat",
            "k.exe",
            "l.vbs",
            "m",
            "n.unknown",
        ] {
            assert_eq!(source_class(Path::new(path)), None, "{path}");
        }
    }
}
