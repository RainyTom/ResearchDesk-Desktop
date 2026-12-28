//! Windows publication primitives for a private staged file, never an arbitrary original.
use crate::paths::{check_leaf, wide};
use rd_core::{DeskError, Result};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use uuid::Uuid;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::{
    SetKernelObjectSecurity, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FileRenameInfo, ReplaceFileW, SetFileInformationByHandle,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ, WRITE_DAC,
};

/// Rename the verified, still-open file itself. Zero-initialization makes ReplaceIfExists false.
pub(crate) fn install_new(file: File, target: &Path) -> Result<()> {
    let name = wide(target);
    let bytes = size_of::<FILE_RENAME_INFO>() + size_of_val(name.as_slice());
    let size: u32 = bytes.try_into().map_err(|_| {
        DeskError::Invalid(
            rd_core::tr!(
                "Path too long. Shorten the file name.",
                "文件路径过长，请缩短名称"
            )
            .into(),
        )
    })?;
    // u64 storage meets FILE_RENAME_INFO's pointer alignment on Windows x64. Include room for
    // the terminating NUL, but do not count it in the ABI's byte length.
    let mut storage = vec![0u64; bytes.div_ceil(size_of::<u64>())];
    let base = storage.as_mut_ptr().cast::<u8>();
    // SAFETY: the zeroed allocation is aligned and large enough for the header and UTF-16 tail.
    // RootDirectory is null for absolute names. The source handle has DELETE access and remains
    // alive across this synchronous call. No overwrite, path-based source lookup or copy fallback.
    let ok = unsafe {
        let info = base.cast::<FILE_RENAME_INFO>();
        (*info).FileNameLength = ((name.len() - 1) * size_of::<u16>()) as u32;
        let tail = base
            .add(offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        ptr::copy_nonoverlapping(name.as_ptr(), tail, name.len());
        SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, info.cast(), size)
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(DeskError::Conflict(rd_core::trf!(
                "{} already exists. Choose another name.",
                "{} 已存在，请选新名称",
                target.display()
            )));
        }
        return Err(error.into());
    }
    Ok(())
}

const SLOT_PREFIX: &str = "replace-";

/// Locate the displaced version from the journal's stage path. The backup lives outside
/// the sealed input directory, since even ReplaceFileW may not create a name inside it.
pub fn backup_path(stage: &Path) -> PathBuf {
    match stage.parent() {
        Some(slot)
            if slot
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with(SLOT_PREFIX)) =>
        {
            slot.with_extension("bak")
        }
        _ => stage.with_extension("bak"),
    }
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn new(sealed: bool) -> Result<Self> {
        // FR, FX and SD grant reading, traversal and removal of the empty directory, but
        // neither creation of new entries nor DELETE_CHILD. Keep the child-only permissions:
        // Windows can recompute inherited ACEs during ReplaceFileW's ACL transfer. Without the
        // OI+IO entries the exclusive parent would leave the installed child inaccessible.
        let sddl = if sealed {
            windows_sys::w!("D:P(A;;FRFXSD;;;OW)(A;;FRFXSD;;;SY)(A;OIIO;FA;;;OW)(A;OIIO;FA;;;SY)")
        } else {
            windows_sys::w!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)")
        };
        let mut descriptor = ptr::null_mut();
        // SAFETY: the static UTF-16 input is terminated. The output is owned only on success.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl,
                1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: conversion allocated the descriptor with LocalAlloc. The calls only borrow it.
        unsafe {
            LocalFree(self.0);
        }
    }
}

/// One randomly named, pinned namespace for one replacement. Do not reuse it for another save.
pub(crate) struct ReplacementDir {
    pub(crate) path: PathBuf,
    guard: File,
}

impl ReplacementDir {
    pub(crate) fn create(base: &Path) -> Result<Self> {
        let path = base.join(format!("{SLOT_PREFIX}{}", Uuid::new_v4()));
        let wide = wide(&path);
        let acl = Descriptor::new(false)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: acl.0,
            bInheritHandle: 0,
        };
        // SAFETY: all arguments are live and initialized; the parent is pinned by the caller.
        // Apply privacy at creation, never by changing the ACL of a pre-existing directory.
        if unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let guard = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | WRITE_DAC)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        check_leaf(&guard, &path, false, true)?;
        if !guard.metadata()?.is_dir() {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Unsafe staging folder for replacement.",
                    "替换暂存位置不是安全目录"
                )
                .into(),
            ));
        }
        Ok(Self { path, guard })
    }

    pub(crate) fn seal(&self) -> Result<()> {
        let acl = Descriptor::new(true)?;
        // SAFETY: only this operation's newly created private directory is changed. The guard
        // owns WRITE_DAC and denies delete sharing until after the exclusive replacement reopen.
        if unsafe {
            SetKernelObjectSecurity(
                self.guard.as_raw_handle(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                acl.0,
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}

pub(crate) fn replace(file: File, stage: &Path, target: &Path, backup: &Path) -> Result<()> {
    match fs::symlink_metadata(backup) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
        Ok(_) => {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "Backup name taken. Request a new save.",
                    "备份名已占用，请重新申请保存"
                )
                .into(),
            ))
        }
    }
    let from = wide(stage);
    let to = wide(target);
    let old = wide(backup);
    // ReplaceFileW requires an exclusive reopen, including write access for the calling user.
    // The directory remains pinned and sealed: a removed input cannot be replaced by a new entry.
    // This is not a sandbox against arbitrary code with the application's own security token.
    drop(file);
    // SAFETY: all three NUL-terminated buffers and their directory guards are live across the
    // call. Neither of the two reserved parameters may be non-null.
    let ok = unsafe {
        ReplaceFileW(
            to.as_ptr(),
            from.as_ptr(),
            old.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return Err(DeskError::Unavailable(rd_core::trf!(
            "Windows atomic replacement failed: {error}. Check file locks and permissions.",
            "Windows 原子替换失败：{error}，请检查文件占用和权限"
        )));
    }
    Ok(())
}
