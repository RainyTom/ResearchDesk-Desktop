//! Single-use Tern handoffs and read guards for ordinary local Git checkouts.
use crate::{
    Permit, RootKind, Roots,
    paths::{Access, Dir, Root, open_pinned, read_leaf},
};
use rd_core::{DeskError, Effect, Launch, OpenHandoff, RelPath, Result, Revision, Scope, tr, trf};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::Read,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    System::Threading::CREATE_NO_WINDOW,
};

fn changed() -> DeskError {
    DeskError::Denied(
        tr!(
            "The tool or project changed. Review it again.",
            "工具或课题已变更，请重新核对。"
        )
        .into(),
    )
}

fn visible(path: &Path) -> Result<&str> {
    path.to_str().filter(|text| !text.chars().any(|c| {
        c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    })).ok_or_else(changed)
}

fn pin_asset(path: &Path, folder: &Path, expected: Revision) -> Result<(Dir, File)> {
    RelPath::new(path.strip_prefix(folder).map_err(|_| changed())?)?;
    if !matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("ipynb" | "db" | "sqlite" | "sqlite3")
    ) {
        return Err(DeskError::Denied(
            tr!(
                "Choose a project notebook or SQLite file.",
                "请选择课题内的笔记本或 SQLite 文件。"
            )
            .into(),
        ));
    }
    let (dir, file) = open_pinned(path, Access::Material)?;
    if file.metadata()?.len() > 512 * 1024 * 1024 {
        return Err(DeskError::Invalid(
            tr!(
                "Choose a file of at most 512 MiB for a verified handoff.",
                "核对交接仅支持不超过 512 MiB 的文件。"
            )
            .into(),
        ));
    }
    if Revision::reader(&file)? != expected {
        return Err(DeskError::Conflict(
            tr!(
                "The file changed since preview. Reopen it before handing it off.",
                "文件在预览后已变更，请重新预览后再交接。"
            )
            .into(),
        ));
    }
    Ok((dir, file))
}

fn pin_tern(roots: &Roots, exe: &Path, folder: &Path, digest: &str) -> Result<(Dir, File)> {
    if crate::paths::absolute(exe, Access::Material)? != exe {
        return Err(changed());
    }
    roots.require_outside(exe)?;
    if !exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("tern.exe"))
        || Path::new(&visible(exe)?.to_uppercase()).starts_with(visible(folder)?.to_uppercase())
    {
        return Err(changed());
    }
    let (dir, file) = open_pinned(exe, Access::Material)?;
    if Revision::reader(&file)?.to_string() != digest {
        return Err(DeskError::Denied(
            tr!(
                "Tern changed. Pin the trusted executable again in Extensions.",
                "Tern 已变更，请在扩展设置中重新固定可信程序。"
            )
            .into(),
        ));
    }
    Ok((dir, file))
}

/// A frozen target and Tern executable. No shell, inherited pane, or arbitrary arguments.
#[must_use]
pub struct StudyOpen {
    roots: Roots,
    scope: Scope,
    folder: Root,
    digest: String,
    effect: Effect,
}

impl StudyOpen {
    /// Prepare only. The desktop must verify project membership and the extension opt-in again on approval.
    pub fn prepare(
        roots: &Roots,
        scope: Scope,
        base: &Path,
        (target, revision): (&Path, Revision),
        exe: &Path,
        digest: &str,
    ) -> Result<Self> {
        let base = roots.validate_project_location(base)?;
        let folder = Dir::open(&base, Access::Material)?.root(RootKind::Project)?;
        let (tool_dir, _file) = pin_tern(roots, exe, &base, digest)?;
        pin_asset(target, &base, revision)?;
        let args = vec!["open".into(), "--tab".into(), visible(target)?.to_owned()];
        // Do not let a project directory participate in the launcher's DLL search.
        let launch = Launch {
            exe: exe.to_owned(),
            cwd: tool_dir.path,
            args,
            env: Default::default(),
            timeout_s: 0,
        };
        let effect = Effect::Open(OpenHandoff {
            path: target.to_owned(),
            revision: Some(revision),
            association: None,
            launch: Some(launch),
            new_console: false,
        });
        Ok(Self {
            roots: roots.clone(),
            scope,
            folder,
            digest: digest.to_owned(),
            effect,
        })
    }

    /// Exact program, argv, working directory and optional file revision for the review surface.
    pub fn effect(&self) -> &Effect {
        &self.effect
    }

    /// Task identity to bind to the single-use approval.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Consume the matching approval once. Success means process creation, not that a tab was rendered.
    pub fn handoff(self, permit: Permit) -> Result<()> {
        if permit.scope() != &self.scope || permit.effect() != &self.effect {
            return Err(changed());
        }
        permit.auth.check(Some(&self.roots))?;
        let Effect::Open(open) = &self.effect else {
            return Err(changed());
        };
        let launch = open.launch.as_ref().ok_or_else(changed)?;
        let folder = self.folder.pin()?;
        self.roots.validate_project_location(&folder.path)?;
        let (dir, _exe) = pin_tern(&self.roots, &launch.exe, &folder.path, &self.digest)?;
        if dir.path != launch.cwd {
            return Err(changed());
        }
        let _asset = pin_asset(&open.path, &folder.path, open.revision.ok_or_else(changed)?)?;
        let mut command = Command::new(&launch.exe);
        command
            .args(&launch.args)
            .current_dir(&launch.cwd)
            .env_clear()
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for key in [
            "APPDATA",
            "LOCALAPPDATA",
            "SystemRoot",
            "WINDIR",
            "USERPROFILE",
            "TEMP",
            "TMP",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
            "SystemDrive",
            "PROCESSOR_ARCHITECTURE",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Some(system) = env::var_os("SystemRoot") {
            command.env("PATH", PathBuf::from(system).join("System32"));
        }
        permit.auth.start_job()?;
        drop(command.spawn().map_err(|e| {
            DeskError::Unavailable(trf!("Could not start Tern: {e}", "无法启动 Tern：{e}"))
        })?);
        Ok(())
    }
}

fn unsupported() -> DeskError {
    DeskError::Denied(tr!(
        "Choose a standard local checkout. Linked metadata, external configuration and custom Git drivers are not inspected.",
        "请选择普通本地仓库。不检查含链接元数据、外部配置或自定义 Git 驱动的仓库。"
    ).into())
}

// Only passive clone metadata is needed. In particular, a project-local filter.*.clean
// can run even on `status`; turning off hooks alone cannot make that operation read-only.
fn passive_config(text: &str) -> bool {
    let mut section = "";
    for raw in text.lines() {
        let line = raw.trim();
        if line.contains('\0') || line.ends_with('\\') {
            return false;
        }
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            let (name, rest) = header
                .split_once(char::is_whitespace)
                .unwrap_or((header, ""));
            section = match name.to_ascii_lowercase().as_str() {
                "core" if rest.is_empty() => "core",
                "user" if rest.is_empty() => "user",
                "branch" | "remote"
                    if rest.starts_with('"')
                        && rest.ends_with('"')
                        && !rest.contains([']', '[', '\\'])
                        && rest.matches('"').count() == 2 =>
                {
                    "tracking"
                }
                _ => return false,
            };
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim().to_ascii_lowercase();
        if !match section {
            "core" => matches!(
                key.as_str(),
                "repositoryformatversion"
                    | "filemode"
                    | "bare"
                    | "logallrefupdates"
                    | "symlinks"
                    | "ignorecase"
                    | "autocrlf"
                    | "safecrlf"
                    | "eol"
                    | "longpaths"
                    | "protectntfs"
                    | "precomposeunicode"
                    | "hidedotfiles"
                    | "quotepath"
                    | "hookspath"
                    | "fsmonitor"
            ),
            "tracking" => matches!(
                key.as_str(),
                "url"
                    | "fetch"
                    | "remote"
                    | "merge"
                    | "rebase"
                    | "pushurl"
                    | "tagopt"
                    | "vscode-merge-base"
            ),
            "user" => matches!(key.as_str(), "name" | "email" | "signingkey"),
            _ => false,
        } {
            return false;
        }
    }
    !section.is_empty()
}

// .git is normally hidden on Windows. Pin just this child without granting access
// to hidden folders as materials or following a worktree's gitdir redirect.
fn metadata_dir(git: &Path) -> Result<File> {
    let metadata = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(git)
        .map_err(|_| {
            DeskError::Missing(
                tr!(
                    "No local .git directory here. Choose the checkout root.",
                    "此处没有本地 .git 目录，请选择仓库根目录。"
                )
                .into(),
            )
        })?;
    let info = metadata.metadata()?;
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(unsupported());
    }
    Ok(metadata)
}

/// Physical identity of a chosen project directory, without a material or tool grant.
pub struct GitMetadata(Root);

impl GitMetadata {
    /// Capture the selected project home or verify an existing project binding by ID and path.
    pub fn project(
        roots: &Roots,
        folder: &Path,
        registered: Option<rd_core::RootId>,
    ) -> Result<Self> {
        if let Some(id) = registered {
            let root = roots.get(id)?;
            if root.kind != RootKind::Project || root.path != folder {
                return Err(changed());
            }
            root.pin()?;
            Ok(Self(root))
        } else {
            let dir = Dir::open(folder, Access::Material)?;
            if roots.validate_project_location(folder)? != dir.path {
                return Err(changed());
            }
            Ok(Self(dir.root(RootKind::Project)?))
        }
    }

    /// Return a pinned read handle for HEAD, packed-refs or a loose ref, never config or objects.
    pub fn file(&self, relative: &RelPath) -> Result<File> {
        let name = relative.as_path();
        if name != Path::new("HEAD")
            && name != Path::new("packed-refs")
            && !name.starts_with("refs")
        {
            return Err(unsupported());
        }
        let mut project = self.0.pin()?;
        project.path.push(".git");
        // Keep both the original root guard and the separate hidden directory handle
        // alive while descend checks each visible ref component against substitution.
        let _git = metadata_dir(&project.path)?;
        read_leaf(&project.descend(relative, false)?, false, false)
    }
}

/// Hold the project, Git metadata directory and its exact config against substitution during inspection.
pub struct Checkout {
    _project: Dir,
    _metadata: File,
    _config: File,
}

impl Checkout {
    /// Refuse discovery in parent repositories, redirects, external object stores and active Git drivers.
    pub fn pin(roots: &Roots, folder: &Path) -> Result<Self> {
        let project = Dir::open(folder, Access::Material)?;
        if roots.validate_project_location(folder)? != folder {
            return Err(changed());
        }
        let git = project.path.join(".git");
        let metadata = metadata_dir(&git)?;
        let mut config = read_leaf(&git.join("config"), false, false)?;
        let mut text = String::new();
        (&mut config)
            .take(64 * 1024 + 1)
            .read_to_string(&mut text)?;
        if text.len() > 64 * 1024 || !passive_config(&text) {
            return Err(unsupported());
        }
        let mut dirs = vec![git.clone()];
        let mut remaining = 32_768usize;
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir)? {
                remaining = remaining.checked_sub(1).ok_or_else(unsupported)?;
                let entry = entry?;
                let info = entry.metadata()?;
                if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(unsupported());
                }
                let path = entry.path();
                let rel = path.strip_prefix(&git).map_err(|_| unsupported())?;
                if [
                    "commondir",
                    "config.worktree",
                    r"objects\info\alternates",
                    r"objects\info\http-alternates",
                    r"info\grafts",
                ]
                .iter()
                .any(|item| {
                    rel.as_os_str()
                        .eq_ignore_ascii_case(Path::new(item).as_os_str())
                }) {
                    return Err(unsupported());
                }
                if info.is_dir() {
                    dirs.push(path);
                }
            }
        }
        Ok(Self {
            _project: project,
            _metadata: metadata,
            _config: config,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_metadata_rejects_aliases_non_project_grants_and_replaced_roots() -> Result<()> {
        let tmp = tempfile::Builder::new().prefix("rd-meta-").tempdir()?;
        let folder = tmp.path().join("project");
        let git = folder.join(".git");
        fs::create_dir_all(&git)?;
        let head = RelPath::new("HEAD")?;
        let outside = tmp.path().join("unrelated");
        fs::write(&outside, "ref: refs/heads/unrelated")?;
        fs::hard_link(&outside, git.join("HEAD"))?;
        fs::write(git.join("config"), "private")?;
        let mut roots = Roots::default();
        let id = rd_core::RootId::new();
        assert!(GitMetadata::project(&roots, &folder, Some(id)).is_err());
        roots.register(id, &folder, RootKind::Project)?;
        let repo = GitMetadata::project(&roots, &folder, Some(id))?;
        assert!(repo.file(&head).is_err());
        assert!(repo.file(&RelPath::new("config")?).is_err());
        fs::rename(&folder, tmp.path().join("old"))?;
        fs::create_dir_all(&git)?;
        fs::write(git.join("HEAD"), "ref: refs/heads/replacement")?;
        assert!(repo.file(&head).is_err());
        assert!(GitMetadata::project(&roots, &folder, Some(id)).is_err());
        Ok(())
    }

    #[test]
    fn local_guard_rejects_an_external_object_store_without_invoking_git() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-checkout-").tempdir()?;
        let git = temp.path().join(".git");
        fs::create_dir_all(git.join("objects/info"))?;
        fs::write(git.join("config"), "[core]\n\tbare = false\n")?;
        let roots = Roots::default();
        drop(Checkout::pin(&roots, temp.path())?);
        fs::write(git.join("objects/info/alternates"), "../outside\n")?;
        assert!(matches!(
            Checkout::pin(&roots, temp.path()),
            Err(DeskError::Denied(_))
        ));
        Ok(())
    }

    #[test]
    fn only_ordinary_checkout_configuration_is_inspected() {
        let standard = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[remote \"origin\"]\n\turl = https://example.invalid/repo\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
        assert!(passive_config(standard));
        for suffix in [
            "[filter \"lfs\"]\nclean = something",
            "[includeIf \"onbranch:main\"]\npath = outside",
            "[core]\nworktree = ../outside",
            "[remote \"origin\"]\npromisor = true",
            "[core]\nignorecase = true\\\n[filter \"x\"]",
        ] {
            assert!(!passive_config(&format!("{standard}{suffix}")));
        }
    }
}
