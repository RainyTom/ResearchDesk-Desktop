//! Scoped ResearchDesk records, rebuildable search, and private immutable objects.
#![forbid(unsafe_code)]

mod db;
mod history;
pub mod inspect;
pub mod native;
mod workspace;

use std::{
    env,
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

use rd_core::{DeskError, Result};

pub use workspace::{Batch, Table};

/// A clone shares the same synchronous request queue and data-directory lease.
/// The last handle joins the database worker before releasing the lease.
#[derive(Clone)]
pub struct Store(Arc<Inner>);

struct Inner {
    root: PathBuf,
    db: db::Worker,
    // Digest stripes keep coordination bounded even for large object stores.
    publications: [Mutex<()>; 16],
    // Fields drop in declaration order: this file must outlive the connection.
    _lease: File,
}

impl Store {
    /// Resolves the Windows per-user data location without creating it.
    /// Returns an error if LOCALAPPDATA is missing or not absolute.
    pub fn default_root() -> Result<PathBuf> {
        env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|base| base.is_absolute())
            .map(|base| base.join("ResearchDesk"))
            .ok_or_else(|| {
                DeskError::Unavailable(
                    rd_core::tr!("Local app data folder not found. Use --data-dir with an absolute path outside the vault.", "未找到本机应用数据目录，请用 --data-dir 指定库外绝对路径。").into(),
                )
            })
    }

    /// Opens an absolute, application-private root selected outside user material.
    /// Rejects another owner, unsafe paths, and unreadable or newer databases.
    pub fn open(root: &Path) -> Result<Self> {
        checked_metadata(root)?;
        fs::create_dir_all(root)?;
        let lease_path = root.join("desk.lock");
        checked_metadata(&lease_path)?;
        let lease = file_options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lease_path)?;
        private_metadata(&lease)?;
        match lease.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(DeskError::Conflict(
                    rd_core::tr!("App data folder in use. Close the other ResearchDesk window or choose another folder.", "应用数据目录正在使用，请先关闭另一个研舟窗口或选择其他目录。").into(),
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let db = db::Worker::start(root)?;
        Ok(Self(Arc::new(Inner {
            root: root.to_owned(),
            db,
            publications: Default::default(),
            _lease: lease,
        })))
    }

    /// Borrows the absolute data directory held by this handle.
    pub fn root(&self) -> &Path {
        &self.0.root
    }
}

// Reject network/device paths and excluded material before probing any prefix.
// A temporary or engine output directory may itself start with a dot.
fn validate_path(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Enter an absolute local path without parent directory references.",
                "请指定不含上级跳转的本机绝对路径。"
            )
            .into(),
        ));
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Network and device paths are not allowed. Choose a local file.",
                "不能访问网络或设备路径，请选择本机文件。"
            )
            .into(),
        ));
    }
    for component in path.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        let name = name.as_encoded_bytes();
        if name.eq_ignore_ascii_case(b".obsidian")
            || name.eq_ignore_ascii_case(b".git")
            || name.eq_ignore_ascii_case(b".trash")
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Choose materials outside configuration, version control and trash folders.",
                    "不能使用配置、版本控制或回收目录，请另选材料。"
                )
                .into(),
            ));
        }
        #[cfg(windows)]
        if name.ends_with(b" ") || name.ends_with(b".") || name.contains(&b':') {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Path contains an alias or data stream. Choose a regular file.",
                    "路径含别名或数据流，请选择普通文件。"
                )
                .into(),
            ));
        }
    }
    Ok(())
}

fn redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

// Walk from the drive root, never stat a child through an unchecked junction.
fn checked_metadata(path: &Path) -> Result<Option<Metadata>> {
    validate_path(path)?;
    let mut current = PathBuf::with_capacity(path.as_os_str().len());
    let mut result = None;
    for part in path.components() {
        current.push(part.as_os_str());
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if redirected(&metadata) {
            return Err(DeskError::Denied(rd_core::trf!(
                "Path {} contains a link or reparse point. Choose a regular file or folder.",
                "路径 {} 包含链接或重解析点，请改选普通文件或目录。",
                current.display()
            )));
        }
        result = Some(metadata);
    }
    Ok(result)
}

fn file_options() -> OpenOptions {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // Keep the lease name pinned while permitting other openers to reach
        // try_lock. Open the final entry itself if it became a reparse point.
        options
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

fn regular_metadata(file: &File) -> Result<Metadata> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || redirected(&metadata) {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Not a regular file. Check the destination path.",
                "目标不是普通文件，请检查路径。"
            )
            .into(),
        ));
    }
    Ok(metadata)
}

// Query the open handle, not a second lookup by name. An unavailable link
// count must never be interpreted as evidence that the file is independent.
fn private_metadata(file: &File) -> Result<Metadata> {
    let metadata = regular_metadata(file)?;
    #[cfg(windows)]
    let links = winapi_util::file::information(file)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&metadata);
    if links != 1 {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "App data file has hard links. Remove the links and verify the original.",
                "应用数据文件不是独立文件，请移除硬链接并核对原件。"
            )
            .into(),
        ));
    }
    Ok(metadata)
}

fn open_private_file(path: &Path) -> Result<Option<(File, Metadata)>> {
    let Some(entry) = checked_metadata(path)? else {
        return Ok(None);
    };
    if !entry.is_file() {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "App data path occupied. Check the file type.",
                "应用数据路径被占用，请检查文件类型。"
            )
            .into(),
        ));
    }
    let file = file_options().open(path)?;
    let metadata = private_metadata(&file)?;
    Ok(Some((file, metadata)))
}

fn private_directory(path: &Path) -> Result<()> {
    match checked_metadata(path)? {
        Some(metadata) if metadata.is_dir() => Ok(()),
        Some(_) => Err(DeskError::Conflict(rd_core::trf!(
            "A file occupies the app data folder path {}. Check the data location.",
            "应用数据目录 {} 被文件占用，请检查数据位置。",
            path.display()
        ))),
        None => Ok(fs::create_dir(path)?),
    }
}
