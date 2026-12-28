//! Lazy, local-only project browsing. Directory discovery never follows a reparse point.
use rd_core::{DeskError, FileManifest, FileRef, Launch, RelPath, Result, RootId};
use rd_platform::{Roots, open_local_file, validate_local_dir};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A single tree entry relative to the attached root. Sizes are bytes.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: RelPath,
    pub directory: bool,
    pub size: u64,
}

/// A text match, with a one-based line and a short preview.
#[derive(Debug)]
pub struct SearchHit {
    pub file: FileRef,
    pub line: u32,
    pub snippet: String,
}

pub(crate) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

pub(crate) fn hidden(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x2 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn excluded(name: &str) -> bool {
    matches!(
        name,
        "target"
            | "build"
            | "dist"
            | "datasets"
            | "dataset"
            | "data"
            | "weights"
            | "node_modules"
            | "output"
            | "outputs"
            | "results"
            | "cache"
            | "__pycache__"
            | "venv"
            | "artifacts"
            | "history"
            | "logs"
            | "bin"
            | "obj"
            | "secrets"
            | "id_rsa"
            | "id_ed25519"
    ) || name.starts_with("cmake-build-")
        || name.starts_with("credentials.")
        || name.starts_with("secrets.")
        || name.starts_with("secret.")
        || name.starts_with("private_key.")
        || matches!(
            name.rsplit('.').next(),
            Some(
                "key"
                    | "pem"
                    | "p12"
                    | "pfx"
                    | "gguf"
                    | "safetensors"
                    | "ckpt"
                    | "pt"
                    | "pth"
                    | "onnx"
                    | "exe"
                    | "dll"
                    | "obj"
                    | "lib"
                    | "pdb"
                    | "pyc"
                    | "log"
            )
        )
}

/// Whether a non-hidden path is eligible for browsing and explicit snapshot inclusion.
pub fn source_allowed(path: &RelPath) -> bool {
    !path
        .as_path()
        .iter()
        .any(|p| excluded(&p.to_string_lossy().to_ascii_lowercase()))
}

/// Read one level, ignoring generated/private entries and refusing unsafe directories.
pub fn list_entries(root: &Path, parent: Option<&RelPath>) -> Result<Vec<Entry>> {
    list(root, parent, None)
}

fn list(
    root: &Path,
    parent: Option<&RelPath>,
    mut skipped: Option<&mut Vec<PathBuf>>,
) -> Result<Vec<Entry>> {
    if parent.is_some_and(|p| !source_allowed(p)) {
        return Err(DeskError::Denied(rd_core::tr!("This folder is outside the source tree.", "此目录不属于源码树").into()));
    }
    let prefix = parent.map(RelPath::as_path).unwrap_or(Path::new(""));
    let directory = root.join(prefix);
    validate_local_dir(&directory)?;
    let mut entries = Vec::new();
    for child in fs::read_dir(directory)? {
        let child = child?;
        let relative = prefix.join(child.file_name());
        let meta = fs::symlink_metadata(child.path())?;
        if !linked(&meta)
            && !hidden(&meta)
            && (meta.is_dir() || meta.is_file())
            && let Ok(path) = RelPath::new(&relative)
            && source_allowed(&path)
        {
            entries.push(Entry {
                path,
                directory: meta.is_dir(),
                size: meta.len(),
            });
        } else if let Some(excluded) = skipped.as_deref_mut() {
            excluded.push(relative);
        }
    }
    entries.sort_unstable_by(|a, b| {
        b.directory
            .cmp(&a.directory)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(entries)
}

pub(crate) fn walk(
    root: &Path,
    inputs: &[PathBuf],
    mut skipped: Option<&mut Vec<PathBuf>>,
    mut visit: impl FnMut(Entry) -> Result<bool>,
) -> Result<()> {
    let mut pending = vec![None];
    while let Some(parent) = pending.pop() {
        for entry in list(root, parent.as_ref(), skipped.as_deref_mut())? {
            if !inputs.is_empty() && inputs.contains(&root.join(&entry.path)) {
                if let Some(skipped) = skipped.as_deref_mut() {
                    skipped.push(entry.path.as_path().to_owned());
                }
            } else if entry.directory {
                pending.push(Some(entry.path));
            } else if !visit(entry)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Search readable UTF-8 source files for a literal string, limiting results to 500 rows.
pub fn search_project(
    roots: &Roots,
    id: RootId,
    root: &Path,
    query: &str,
) -> Result<Vec<SearchHit>> {
    if query.is_empty() {
        return Err(DeskError::Invalid(rd_core::tr!("Enter text to find.", "请输入查找内容").into()));
    }
    let mut hits = Vec::new();
    walk(root, &[], None, |entry| {
        if entry.size > 8 * 1024 * 1024 {
            return Ok(true);
        }
        let file = FileRef {
            root: id,
            path: entry.path,
        };
        let Ok(doc) = roots.read_text(&file) else {
            return Ok(true);
        };
        for (n, line) in doc.text.lines().enumerate() {
            if let Some(at) = line.find(query) {
                let start = line[..at]
                    .char_indices()
                    .rev()
                    .nth(32)
                    .map_or(0, |(i, _)| i);
                hits.push(SearchHit {
                    file: file.clone(),
                    line: n as u32 + 1,
                    snippet: line[start..].chars().take(156).collect(),
                });
                if hits.len() == 500 {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    })?;
    Ok(hits)
}

/// Stage a fresh directory only; no tree or Git metadata is actually created here.
pub fn new_project(parent: &Path, name: &str) -> Result<FileManifest> {
    validate_local_dir(parent)?;
    let name = RelPath::new(name)?;
    let target = parent.join(&name);
    if name.as_path().components().count() != 1 || target.try_exists()? {
        return Err(DeskError::Conflict(rd_core::tr!("Choose a folder name that is not in use.", "请输入一个尚不存在的目录名").into()));
    }
    Ok(FileManifest {
        target,
        files: Vec::new(),
    })
}

/// Build a one-file editor invocation; the caller must present and authorize the launch.
pub fn external_editor(roots: &Roots, file: &FileRef, exe: &Path) -> Result<Launch> {
    if !exe.is_absolute()
        || !exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Err(DeskError::Invalid(rd_core::tr!("Choose an absolute path to the editor .exe.", "请选择编辑器的绝对 .exe 路径").into()));
    }
    open_local_file(exe)?;
    let path = roots.resolve(file)?;
    open_local_file(&path)?;
    let cwd = path
        .parent()
        .ok_or_else(|| DeskError::Missing(rd_core::tr!("File has no parent folder.", "文件没有父目录").into()))?
        .to_owned();
    Ok(Launch {
        exe: exe.into(),
        args: vec![path.to_string_lossy().into_owned()],
        cwd,
        env: Default::default(),
        timeout_s: 86400,
    })
}
