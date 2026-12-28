use crate::paths::{
    Access, Dir, Root, absolute, append_path, check_leaf, missing, open_pinned, read_leaf,
};
use crate::publication::{ReplacementDir, backup_path, install_new, replace};
use crate::{Permit, RootKind, Roots};
use rd_core::{
    Change, DeskError, Document, Effect, FileManifest, FileRef, Result, Revision, RootId, TaskId,
    WorkspaceId,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
};

/// Durable desktop adapter. Callbacks run under the workspace writer lock, never reenter writes.
pub trait WriteJournal: Send + Sync {
    /// Persist intent before touching user files. Find a replacement's backup via [`backup_path`].
    fn pending(
        &self,
        file: &FileRef,
        before: Option<Revision>,
        after: Revision,
        stage: &Path,
    ) -> Result<()>;
    /// Commit only after checking the actual installed revision and the displaced bytes.
    fn finished(&self, file: &FileRef) -> Result<()>;

    /// Persist the absolute destination before creating a directory, including an empty project.
    fn target(&self, _root: RootId, _target: &Path) -> Result<()> {
        Err(DeskError::Unavailable(
            rd_core::tr!(
                "Restore journal unavailable. Connect to the workspace database first.",
                "未接入恢复目标日志，请先连接工作区数据库"
            )
            .into(),
        ))
    }

    /// Finish the target mapping only after every file was installed and verified.
    fn complete_target(&self, _root: RootId) -> Result<()> {
        Err(DeskError::Unavailable(
            rd_core::tr!(
                "Could not confirm the restore. Check the destination journal.",
                "无法确认恢复完成，请检查目标日志"
            )
            .into(),
        ))
    }
}

fn invalid_text() -> DeskError {
    DeskError::Invalid(
        rd_core::tr!(
            "Binary and non-UTF-8 files are read-only. Convert to UTF-8 to edit.",
            "文件为二进制或非 UTF-8，仅可只读查看，请先转换编码"
        )
        .into(),
    )
}

fn text(file: &File) -> Result<String> {
    let mut bytes = Vec::new();
    let mut reader = file;
    reader.read_to_end(&mut bytes)?;
    if bytes.contains(&0) {
        return Err(invalid_text());
    }
    String::from_utf8(bytes).map_err(|_| invalid_text())
}

fn document(file: FileRef, mut text: String, revision: Revision) -> Document {
    let bom = text.starts_with('\u{feff}');
    if bom {
        text.drain(..3);
    }
    let crlf = text.contains("\r\n");
    if crlf {
        text = text.replace("\r\n", "\n");
    }
    Document {
        file,
        text,
        revision: Some(revision),
        bom,
        crlf,
    }
}

/// Strict vault Markdown: a content folder of a registered vault plus a
/// case-insensitive `.md` extension. This is the only shape NoteTransfer
/// may move, in either direction.
fn vault_markdown(path: &Path) -> bool {
    let first = path.iter().next().and_then(OsStr::to_str);
    matches!(
        first,
        Some("论文精读" | "研究概念" | "研究想法" | "实验与基准" | "论文写作" | "收件箱")
    ) && path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// Bytes binding an archive namespace to one workspace, one registered
/// vault (root ID plus physical identity and path) and nothing else.
fn vault_binding(root: &Root, workspace: WorkspaceId, file: &FileRef) -> Vec<u8> {
    let mut bytes = b"rd-note-trash-v1\0".to_vec();
    bytes.extend_from_slice(workspace.0.as_bytes());
    bytes.extend_from_slice(file.root.0.as_bytes());
    root.append_binding(&mut bytes);
    bytes
}

fn trash_token(root: &Root, workspace: WorkspaceId, file: &FileRef) -> String {
    Revision::of(&vault_binding(root, workspace, file)).to_string()
}

/// Opaque archive name bound to the workspace, vault, item and the exact
/// relative path. A forged path or item derives a different name, so it
/// can only ever address its own (missing) entry.
fn trash_name(root: &Root, workspace: WorkspaceId, file: &FileRef, item: TaskId) -> String {
    let mut bytes = vault_binding(root, workspace, file);
    bytes.extend_from_slice(item.0.as_bytes());
    for part in file.path.as_path().iter() {
        append_path(&mut bytes, part);
    }
    format!("{}.md", Revision::of(&bytes))
}

fn child_dir(dir: Dir, name: &str, create: bool) -> Result<Dir> {
    match Dir::open(&dir.path.join(name), Access::Material) {
        Ok(opened) => Ok(opened),
        Err(error) if create && missing(&error) => {
            let mut dir = dir;
            dir.create_child(name)?;
            Ok(dir)
        }
        Err(error) => Err(error),
    }
}

/// Presence check under an already-pinned parent, immediately before the
/// no-replace rename. Any entry at all (file, directory or link) counts as
/// existing; the rename itself stays the atomic guard against races.
fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Open the exact file to move: read plus DELETE for the handle rename,
/// sharing reads only, so the bytes cannot change under the open handle.
fn open_for_move(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .access_mode(FILE_GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    check_leaf(&file, path, false, false)?;
    Ok(file)
}

/// Hash the open handle and confirm it is editable UTF-8 Markdown text.
/// Runs before any directory is created or anything is moved.
fn verify_handle(file: &File, expected: Revision) -> Result<()> {
    let mut cursor = file;
    cursor.rewind()?;
    if Revision::reader(file)? != expected {
        return Err(DeskError::Conflict(rd_core::trf!(
            "The note changed: expected SHA-256 {expected}. Review it again.",
            "笔记已变化：预期 SHA-256 {expected}，请重新核对"
        )));
    }
    cursor.rewind()?;
    text(file)?;
    Ok(())
}

/// After a successful rename the note is at its new location even if the
/// read-back verification fails; say so plainly instead of implying that
/// nothing moved. The message carries no archive path or identity.
fn moved_unverified(error: DeskError) -> DeskError {
    let message = rd_core::tr!(
        "Move completed; verification at the new location failed. Reopen the note to confirm before doing anything else.",
        "移动已完成；新位置核对失败。请先重新打开笔记确认，再做其他操作。"
    )
    .into();
    match error {
        DeskError::Conflict(_) => DeskError::Conflict(message),
        DeskError::Invalid(_) => DeskError::Invalid(message),
        DeskError::Denied(_) => DeskError::Denied(message),
        DeskError::Cancelled => DeskError::Cancelled,
        _ => DeskError::Unavailable(message),
    }
}

fn trashed_missing() -> DeskError {
    DeskError::Missing(
        rd_core::tr!(
            "Trashed note not found for this item. Nothing was moved.",
            "未找到此条目的回收站笔记，未移动任何文件"
        )
        .into(),
    )
}

fn can_write(kind: RootKind, change: &Change) -> Result<()> {
    if change.after.contains('\0') {
        return Err(invalid_text());
    }
    let path = change.file.path.as_path();
    let allowed = match kind {
        RootKind::Project => true,
        RootKind::Data => false,
        RootKind::Export => change.before.is_none(),
        RootKind::Vault => vault_markdown(path),
    };
    if !allowed {
        return Err(DeskError::Denied(
            rd_core::tr!("Read-only destination. Choose Markdown in a vault content folder or authorized code outside the vault.", "目标只读，请选择知识目录中的 Markdown 或已授权的库外工程").into(),
        ));
    }
    Ok(())
}

fn stage_file(
    dir: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result<(PathBuf, File)> {
    let path = dir.join(format!("{}.tmp", Uuid::new_v4()));
    // Keep this exclusive writer from creation to publication. The journal can inspect the bytes,
    // but no path-based open can rewrite, unlink or rename them while we check the original.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    write(&mut file)
        .and_then(|_| file.sync_all())
        .map_err(|e| {
            DeskError::Unavailable(rd_core::trf!(
                "Staging failed: {e}. Check disk space and permissions. Staging path: {}",
                "暂存失败：{e}。检查磁盘空间及权限；暂存位置：{}",
                path.display()
            ))
        })?;
    Ok((path, file))
}

fn verify_stage(file: &mut File, path: &Path, expected: Revision) -> Result<()> {
    check_leaf(file, path, false, false)?;
    file.rewind()?;
    if Revision::reader(file)? != expected {
        return Err(DeskError::Conflict(rd_core::trf!(
            "Staged content changed: {}. Review it again.",
            "暂存内容 {} 已变化，请重新核对",
            path.display()
        )));
    }
    Ok(())
}

fn verify(path: &Path, expected: Revision) -> Result<()> {
    let handle = read_leaf(path, false, false).map_err(|e| {
        DeskError::Unavailable(rd_core::trf!(
            "Could not reopen {} to verify the saved version: {e}",
            "无法重新打开 {} 以核对落盘版本：{e}",
            path.display()
        ))
    })?;
    let actual = Revision::reader(handle)?;
    if actual != expected {
        return Err(DeskError::Conflict(rd_core::trf!(
            "{} changed: expected {expected}, found {actual}. Compare again.",
            "{} 的版本已变化：预期 {expected}，实际 {actual}，请重新比对",
            path.display()
        )));
    }
    Ok(())
}

fn retain_locations(error: DeskError, path: &Path, stage: &Path) -> DeskError {
    let message = rd_core::trf!(
        "{error}. Compare the original and recovery files before retrying. Original: {}; staged: {}; backup: {}",
        "{error}。请比对原件和恢复文件，勿直接重试。原件：{}；暂存：{}；备份：{}",
        path.display(),
        stage.display(),
        backup_path(stage).display()
    );
    match error {
        DeskError::Conflict(_) => DeskError::Conflict(message),
        DeskError::Invalid(_) => DeskError::Invalid(message),
        DeskError::Denied(_) => DeskError::Denied(message),
        DeskError::Cancelled => DeskError::Cancelled,
        _ => DeskError::Unavailable(message),
    }
}

fn publish(
    auth: &crate::gate::Authority,
    mut object: File,
    stage: &Path,
    target: &Path,
    before: Option<Revision>,
    after: Revision,
) -> Result<()> {
    let current = match read_leaf(target, true, false) {
        Ok(file) => Some(file),
        Err(e) if missing(&e) => None,
        Err(e) => return Err(e),
    };
    match (before, current) {
        (None, None) => {
            verify_stage(&mut object, stage, after)?;
            auth.check_live()?;
            install_new(object, target)?;
        }
        (None, Some(_)) => {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "File already exists. Nothing was overwritten.",
                    "新文件已存在，未覆盖原件"
                )
                .into(),
            ));
        }
        (Some(_), None) => {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "The original was removed. Check the source.",
                    "原件已移除，请核对来源"
                )
                .into(),
            ));
        }
        (Some(expected), Some(handle)) => {
            let actual = Revision::of(text(&handle)?.as_bytes());
            if actual != expected {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "The original changed externally: expected {expected}, found {actual}",
                    "原件已外部修改：预期 {expected}，实际 {actual}"
                )));
            }
            // The live target handle denies concurrent writes but shares DELETE for ReplaceFileW.
            // An external rename can still win: check the *displaced* bytes before reporting success.
            let backup = backup_path(stage);
            verify_stage(&mut object, stage, after).map_err(|e| {
                DeskError::Conflict(rd_core::trf!(
                    "Staging verification failed: {e}",
                    "暂存物核对失败：{e}"
                ))
            })?;
            auth.check_live()?;
            replace(object, stage, target, &backup)?;
            drop(handle);
            verify(&backup, expected)?;
        }
    }
    verify(target, after)
}

fn check_names(manifest: &FileManifest) -> Result<()> {
    let mut seen = HashMap::<String, (&Path, bool)>::new();
    for (file, _, _) in &manifest.files {
        for (i, path) in file.as_path().ancestors().enumerate() {
            if path.as_os_str().is_empty() {
                break;
            }
            let key = path.to_string_lossy().to_uppercase();
            if let Some((old, is_file)) = seen.insert(key, (path, i == 0))
                && (old != path || is_file || i == 0)
            {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "Conflicting restore path: {}. Check for case differences and duplicates.",
                    "恢复清单路径冲突：{}，请检查大小写和重复文件",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn empty_directory(dir: &Dir) -> Result<()> {
    if fs::read_dir(&dir.path)?.next().transpose()?.is_some() {
        return Err(DeskError::Conflict(
            rd_core::tr!(
                "Destination not empty. Choose a new empty folder.",
                "目标目录非空，请选择新的空目录"
            )
            .into(),
        ));
    }
    Ok(())
}

impl Roots {
    /// Attach the desktop's durable write journal before cloning the workspace for workers.
    pub fn with_journal(mut self, journal: Arc<dyn WriteJournal>) -> Self {
        self.journal = Some(journal);
        self
    }

    /// Read a single pinned UTF-8 file. Its revision covers the original BOM and line endings.
    pub fn read_text(&self, file: &FileRef) -> Result<Document> {
        let raw = text(&self.read_registered(file)?)?;
        let revision = Revision::of(raw.as_bytes());
        Ok(document(file.clone(), raw, revision))
    }

    /// Consume a save permit under the registry's writer lock; conflicts retain recovery files.
    pub fn save(&self, permit: Permit) -> Result<Document> {
        let Effect::Save(change) = permit.effect else {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This approval does not allow file writes.",
                    "这次批准不允许写文件"
                )
                .into(),
            ));
        };
        let _serial = self.serial()?;
        permit.auth.check(Some(self))?;
        let root = self.get(change.file.root)?;
        can_write(root.kind, &change)?;
        let journal = self.journal.as_ref().ok_or_else(|| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "Save journal disconnected. Open the workspace database first.",
                    "保存日志未连接，请先打开工作区数据库"
                )
                .into(),
            )
        })?;
        let mut dir = root.pin()?;
        let staging = self.stage_dir(
            root.path.parent().unwrap(),
            &dir,
            permit.auth.scope.workspace_id,
        )?;
        let slot = change
            .before
            .map(|_| ReplacementDir::create(&staging.path))
            .transpose()?;
        let folder = slot.as_ref().map_or(&staging.path, |slot| &slot.path);
        let (stage, object) = stage_file(folder, |file| file.write_all(change.after.as_bytes()))?;
        if let Some(slot) = &slot {
            slot.seal()?;
        }
        let after = Revision::of(change.after.as_bytes());
        let commit = || -> Result<()> {
            journal.pending(&change.file, change.before, after, &stage)?;
            permit.auth.check(Some(self))?;
            let path = dir.descend(&change.file.path, change.before.is_none())?;
            publish(&permit.auth, object, &stage, &path, change.before, after)?;
            journal.finished(&change.file)
        };
        commit().map_err(|e| {
            retain_locations(e, &root.path.join(change.file.path.as_path()), &stage)
        })?;
        Ok(document(change.file, change.after, after))
    }

    /// Restore only the enumerated bytes to a new or still-empty independent directory.
    /// All source hashes are checked before publishing even the first file. Never replace a collision.
    pub fn materialize(&self, permit: Permit) -> Result<RootId> {
        let Effect::Materialize(manifest) = permit.effect else {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This approval does not allow file restoration or export.",
                    "这次批准不允许恢复或导出文件"
                )
                .into(),
            ));
        };
        let _serial = self.serial()?;
        permit.auth.check(Some(self))?;
        check_names(&manifest)?;
        let target = absolute(&manifest.target, Access::Material)?;
        self.require_outside(&target)?;
        let name = target
            .file_name()
            .and_then(OsStr::to_str)
            .filter(|n| !n.eq_ignore_ascii_case("ResearchDesk-Staging"))
            .ok_or_else(|| {
                DeskError::Denied(
                    rd_core::tr!(
                        "Choose a new destination outside the vault.",
                        "请选择新的库外目标目录"
                    )
                    .into(),
                )
            })?;
        let mut parent = Dir::open(target.parent().unwrap(), Access::Material)?;
        let existing = match Dir::open(&target, Access::Material) {
            Ok(dir) => {
                dir.root(RootKind::Project)?;
                empty_directory(&dir)?;
                Some(dir)
            }
            Err(e) if missing(&e) => None,
            Err(e) => return Err(e),
        };
        let root_id = RootId::new();
        let mut ready = Vec::with_capacity(manifest.files.len());
        let journal = self.journal.as_ref().ok_or_else(|| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "Restore journal disconnected. Open the workspace database first.",
                    "恢复日志未连接，请先打开工作区数据库"
                )
                .into(),
            )
        })?;
        let _staging = if manifest.files.is_empty() {
            None
        } else {
            let staging = self.stage_dir(&parent.path, &parent, permit.auth.scope.workspace_id)?;
            for (relative, source, sha) in manifest.files {
                permit.auth.check_live()?;
                let (_guard, mut input) = open_pinned(&source, Access::Material)?;
                let (stage, mut object) =
                    stage_file(&staging.path, |out| io::copy(&mut input, out).map(|_| ()))?;
                verify_stage(&mut object, &stage, sha)?;
                let file = FileRef {
                    root: root_id,
                    path: relative,
                };
                ready.push((file, stage, object, sha));
            }
            Some(staging)
        };
        // Creating the destination is itself a mutation, even for an empty manifest.
        journal.target(root_id, &target)?;
        for (file, stage, _, sha) in &ready {
            journal.pending(file, None, *sha, stage)?;
        }
        permit.auth.check(Some(self))?;
        let target_dir = if let Some(existing) = existing {
            existing.root(RootKind::Project)?;
            empty_directory(&existing)?;
            existing
        } else {
            parent.create_child(name)?;
            parent
        };
        for (file, stage, object, sha) in ready {
            permit.auth.check_live()?;
            let mut inside = Dir::open(&target_dir.path, Access::Material)?;
            let destination = inside.descend(&file.path, true)?;
            install_new(object, &destination)
                .map_err(|e| retain_locations(e, &destination, &stage))?;
            verify(&destination, sha)?;
            journal.finished(&file)?;
        }
        self.register_locked(root_id, &target_dir, RootKind::Project)?;
        journal.complete_target(root_id)?;
        Ok(root_id)
    }

    /// Pinned archive directory for one workspace and vault:
    /// `<vault parent>/ResearchDesk-Staging/<workspace>/<vault token>`.
    /// It always sits beside the vault, so it is on the vault's volume by
    /// construction and can be re-derived after a restart without creating
    /// anything. With `create` false every component must already exist.
    fn trash_dir(
        &self,
        root: &Root,
        workspace: WorkspaceId,
        file: &FileRef,
        create: bool,
    ) -> Result<Dir> {
        let parent = root.path.parent().ok_or_else(|| {
            DeskError::Denied(
                rd_core::tr!(
                    "Choose the original vault folder again.",
                    "请重新选择原来的知识库目录"
                )
                .into(),
            )
        })?;
        self.require_outside(&parent.join("ResearchDesk-Staging"))?;
        let mut dir = Dir::open(parent, Access::Material)?;
        let names = [
            "ResearchDesk-Staging".to_string(),
            workspace.to_string(),
            trash_token(root, workspace, file),
        ];
        for name in &names {
            dir = child_dir(dir, name, create)?;
        }
        Ok(dir)
    }

    fn transfer_root(&self, file: &FileRef) -> Result<Root> {
        let root = self.get(file.root)?;
        if root.kind != RootKind::Vault || !vault_markdown(file.path.as_path()) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Only Markdown notes inside the registered vault can move to or from the trash.",
                    "只有已登记知识库中的 Markdown 笔记才能移入或移出回收站"
                )
                .into(),
            ));
        }
        Ok(root)
    }

    /// Read the exact archived bytes for review. This only opens pinned,
    /// existing directories and files; it never creates anything, and the
    /// workspace, vault, item and path must all match the archive entry.
    pub fn trashed_note(
        &self,
        workspace: WorkspaceId,
        file: &FileRef,
        item: TaskId,
        revision: Revision,
    ) -> Result<Document> {
        let root = self.transfer_root(file)?;
        root.pin()?;
        let trash = self
            .trash_dir(&root, workspace, file, false)
            .map_err(|error| {
                if missing(&error) {
                    trashed_missing()
                } else {
                    error
                }
            })?;
        let archive = trash.path.join(trash_name(&root, workspace, file, item));
        let handle = read_leaf(&archive, false, false).map_err(|error| {
            if missing(&error) {
                trashed_missing()
            } else {
                error
            }
        })?;
        let raw = text(&handle)?;
        let actual = Revision::of(raw.as_bytes());
        if actual != revision {
            return Err(DeskError::Conflict(rd_core::trf!(
                "The archived note changed: expected SHA-256 {revision}, found {actual}. Review it again.",
                "存档笔记已变化：预期 SHA-256 {revision}，实际 {actual}，请重新核对"
            )));
        }
        Ok(document(file.clone(), raw, actual))
    }

    /// Consume a NoteTransfer permit under the writer lock. Trashing renames
    /// the note handle itself into the scoped archive; restoring renames the
    /// archived handle back to its original vault path. `install_new` never
    /// overwrites and there is no copy-and-delete fallback, so a refusal
    /// leaves the note exactly where it was.
    pub fn transfer_note(&self, permit: Permit) -> Result<()> {
        let Effect::NoteTransfer {
            file,
            revision,
            item,
            restore,
        } = permit.effect
        else {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This approval does not allow moving a note to or from the trash.",
                    "这次批准不允许移入或移出回收站"
                )
                .into(),
            ));
        };
        let _serial = self.serial()?;
        permit.auth.check(Some(self))?;
        let root = self.transfer_root(&file)?;
        let workspace = permit.auth.scope.workspace_id;
        let mut vault_dir = root.pin()?;
        let name = trash_name(&root, workspace, &file, item);
        if restore {
            let trash = self
                .trash_dir(&root, workspace, &file, false)
                .map_err(|error| {
                    if missing(&error) {
                        trashed_missing()
                    } else {
                        error
                    }
                })?;
            let archive = trash.path.join(&name);
            let handle = open_for_move(&archive).map_err(|error| {
                if missing(&error) {
                    trashed_missing()
                } else {
                    error
                }
            })?;
            verify_handle(&handle, revision)?;
            permit.auth.check(Some(self))?;
            // Only an approved restore recreates the approved ancestor
            // chain. Every refusal above (including cancellation) happens
            // first and creates nothing; preview stays read-only.
            let destination = vault_dir.descend(&file.path, true)?;
            if exists(&destination)? {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "{} already exists. Nothing was overwritten; restore the archived copy after comparing.",
                    "{} 已存在，未覆盖任何文件；请比对后再恢复存档",
                    destination.display()
                )));
            }
            check_leaf(&handle, &archive, false, false)?;
            permit.auth.check(Some(self))?;
            install_new(handle, &destination)?;
            verify(&destination, revision).map_err(moved_unverified)
        } else {
            let source = vault_dir.descend(&file.path, false)?;
            let handle = open_for_move(&source).map_err(|error| {
                if missing(&error) {
                    DeskError::Missing(rd_core::trf!(
                        "Note {} not found in the vault. Nothing was moved.",
                        "知识库中找不到笔记 {}，未移动任何文件",
                        file.path
                    ))
                } else {
                    error
                }
            })?;
            verify_handle(&handle, revision)?;
            let trash = self.trash_dir(&root, workspace, &file, true)?;
            let archive = trash.path.join(&name);
            if exists(&archive)? {
                return Err(DeskError::Conflict(
                    rd_core::tr!(
                        "This note is already in the trash. Nothing was overwritten.",
                        "此笔记已在回收站中，未覆盖任何文件"
                    )
                    .into(),
                ));
            }
            check_leaf(&handle, &source, false, false)?;
            permit.auth.check(Some(self))?;
            install_new(handle, &archive)?;
            verify(&archive, revision).map_err(moved_unverified)
        }
    }
}
