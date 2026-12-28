//! Stream local source and declared inputs separately; only source objects are restorable.
use crate::project::{hidden, linked, source_allowed, walk};
use rd_core::{DeskError, Effect, FileManifest, RelPath, Result, Revision, RootId};
use rd_platform::{open_local_file, study_tools::GitMetadata, validate_local_dir, Permit, Roots};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

/// An attached work tree, optional relative configuration, and explicit absolute data/weight paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSelection {
    pub root: PathBuf,
    pub extra: Vec<RelPath>,
    pub inputs: Vec<PathBuf>,
}
impl SnapshotSelection {
    /// Default to source files and build/dependency locks only.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.into(),
            extra: Vec::new(),
            inputs: Vec::new(),
        }
    }
}

/// An exact file fingerprint. Length counts original bytes, including any BOM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub path: RelPath,
    pub bytes: u64,
    pub sha: Revision,
}

/// The files of one input in stable relative-path order. No dataset contents are archived.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputManifest {
    pub path: PathBuf,
    pub files: Vec<Fingerprint>,
}

/// Reproducibility record for the exact on-disk work tree, not just the committed version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub selection: SnapshotSelection,
    pub git_head: Option<String>,
    pub files: Vec<Fingerprint>,
    pub inputs: Vec<InputManifest>,
    pub excluded: Vec<PathBuf>,
}

fn automatic(path: &RelPath) -> bool {
    let name = path
        .as_path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "makefile"
            | "dockerfile"
            | "cmakelists.txt"
            | "meson.build"
            | "go.mod"
            | "go.sum"
            | "package.json"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "environment.yml"
            | "environment.yaml"
            | "pipfile"
            | "rust-toolchain"
            | "gradlew"
            | "pom.xml"
    ) || (name.starts_with("requirements") && name.ends_with(".txt"))
        || matches!(
            name.rsplit('.').next(),
            Some(
                "rs" | "c"
                    | "h"
                    | "cc"
                    | "hh"
                    | "cxx"
                    | "cpp"
                    | "hxx"
                    | "hpp"
                    | "cu"
                    | "cuh"
                    | "inl"
                    | "py"
                    | "pyi"
                    | "java"
                    | "kt"
                    | "cs"
                    | "go"
                    | "js"
                    | "ts"
                    | "jsx"
                    | "tsx"
                    | "r"
                    | "m"
                    | "jl"
                    | "f90"
                    | "sh"
                    | "ps1"
                    | "cmake"
                    | "lock"
                    | "toml"
                    | "gradle"
                    | "sln"
                    | "vcxproj"
                    | "csproj"
            )
        )
}

fn fingerprint(path: RelPath, full: &Path) -> Result<Fingerprint> {
    let file = open_local_file(full)?;
    let bytes = file.metadata()?.len();
    let sha = Revision::reader(file)?;
    Ok(Fingerprint { path, bytes, sha })
}

fn input_manifest(path: &Path) -> Result<InputManifest> {
    if !path.is_absolute() {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Enter an absolute path to the data or weights.",
                "请指定数据或权重的绝对路径"
            )
            .into(),
        ));
    }
    let mut files = Vec::new();
    if fs::symlink_metadata(path)?.is_file() {
        let leaf = path.file_name().ok_or_else(|| {
            DeskError::Invalid(rd_core::tr!("Invalid input file name.", "输入文件名无效").into())
        })?;
        files.push(fingerprint(RelPath::new(leaf)?, path)?);
    } else {
        let mut pending = vec![path.to_owned()];
        while let Some(dir) = pending.pop() {
            validate_local_dir(&dir)?;
            for item in fs::read_dir(dir)? {
                let full = item?.path();
                let meta = fs::symlink_metadata(&full)?;
                if linked(&meta) || hidden(&meta) {
                    return Err(DeskError::Denied(rd_core::trf!(
                        "Data folder contains a link or hidden item: {}. Choose specific files instead.",
                        "数据目录含链接或隐藏项：{}，请改选具体文件",
                        full.display()
                    )));
                }
                let rel = RelPath::new(full.strip_prefix(path).map_err(|_| {
                    DeskError::Denied(
                        rd_core::tr!("Input file outside the allowed folder.", "输入文件越界")
                            .into(),
                    )
                })?)?;
                if meta.is_dir() {
                    pending.push(full);
                } else {
                    files.push(fingerprint(rel, &full)?);
                }
            }
        }
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    }
    if files.is_empty() {
        return Err(DeskError::Missing(rd_core::trf!(
            "Empty input folder: {}",
            "输入目录为空：{}",
            path.display()
        )));
    }
    Ok(InputManifest {
        path: path.into(),
        files,
    })
}

fn ref_text(file: fs::File) -> Option<String> {
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text).ok()?;
    if text.len() > 4096 {
        return None;
    }
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Some(text)
}

fn head_text(repo: &GitMetadata) -> Option<String> {
    ref_text(repo.file(&RelPath::new("HEAD").ok()?).ok()?)
}

fn object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Read only HEAD for display. An unborn or packed branch needs no ref or object lookup.
pub fn git_branch(repo: &GitMetadata) -> Option<String> {
    let head = head_text(repo)?;
    if object_id(&head) && !head.bytes().all(|b| b == b'0') {
        return Some(rd_core::trf!(
            "Detached HEAD {}",
            "分离的 HEAD {}",
            &head[..8]
        ));
    }
    let branch = head.strip_prefix("ref: refs/heads/")?;
    if branch.chars().count() > 96
        || branch.starts_with('-')
        || branch.contains("..")
        || branch.split('/').any(|part| part.ends_with(".lock"))
        || !branch
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./+".contains(c))
    {
        return None;
    }
    RelPath::new(branch).ok()?;
    Some(branch.to_owned())
}

/// Resolve the snapshot commit, including packed references, without invoking Git.
pub fn git_head(root: &Path) -> Option<String> {
    let repo = GitMetadata::project(&Roots::default(), root, None).ok()?;
    let head = head_text(&repo)?;
    let sha = if let Some(name) = head
        .strip_prefix("ref: ")
        .filter(|n| n.starts_with("refs/"))
    {
        let rel = RelPath::new(name).ok()?;
        if let Ok(file) = repo.file(&rel) {
            ref_text(file)?
        } else {
            let refs = repo.file(&RelPath::new("packed-refs").ok()?).ok()?;
            BufReader::new(refs)
                .lines()
                .map_while(|l| l.ok())
                .find_map(|line| {
                    let (sha, key) = line.split_once(' ')?;
                    (key == name).then(|| sha.to_string())
                })?
        }
    } else {
        head
    };
    object_id(&sha).then_some(sha)
}

/// Capture the selected work tree once; report unreadable, excluded or ambiguous explicit files.
pub fn capture(selection: &SnapshotSelection) -> Result<Manifest> {
    let root = &selection.root;
    validate_local_dir(root)?;
    let mut files = Vec::new();
    let mut excluded = Vec::new();
    let mut other = Vec::new();
    let mut extra: BTreeSet<_> = selection.extra.iter().cloned().collect();
    walk(root, &selection.inputs, Some(&mut excluded), |entry| {
        if extra.remove(&entry.path) || automatic(&entry.path) {
            let full = root.join(&entry.path);
            files.push(fingerprint(entry.path, &full)?);
        } else {
            other.push(entry.path.as_path().to_owned());
        }
        Ok(true)
    })?;
    if let Some(path) = extra.first() {
        return Err(DeskError::Missing(rd_core::trf!(
            "No source or configuration to snapshot: {path}. Check the path, hidden items and excluded folders.",
            "未找到可快照的源码或配置：{path}（请检查路径、隐藏项与排除目录）"
        )));
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut seen = BTreeSet::new();
    if files
        .iter()
        .any(|f| !seen.insert(f.path.to_string().to_lowercase()))
    {
        return Err(DeskError::Conflict(
            rd_core::tr!(
                "Snapshot file names differ only in case.",
                "快照文件名存在大小写冲突"
            )
            .into(),
        ));
    }
    excluded.append(&mut other);
    excluded.sort_unstable();
    let mut inputs = selection
        .inputs
        .iter()
        .map(|p| input_manifest(p))
        .collect::<Result<Vec<_>>>()?;
    inputs.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(Manifest {
        selection: selection.clone(),
        git_head: git_head(root),
        files,
        inputs,
        excluded,
    })
}

impl Manifest {
    /// Archive each distinct source once through the application object store, rejecting drift.
    pub fn archive(&self, mut put: impl FnMut(&Path) -> Result<Revision>) -> Result<()> {
        let mut stored = BTreeSet::new();
        for file in &self.files {
            if stored.insert(file.sha) {
                let path = self.selection.root.join(&file.path);
                open_local_file(&path)?;
                if put(&path)? != file.sha {
                    return Err(DeskError::Conflict(rd_core::trf!(
                        "{} changed during archiving. Preview again.",
                        "归档期间 {} 已修改，请重新预览",
                        file.path
                    )));
                }
            }
        }
        Ok(())
    }

    /// Versions changed, added or removed between inventories, including datasets and locks.
    pub fn differences(&self, next: &Manifest) -> Vec<String> {
        let mut changes = Vec::new();
        let mut files: BTreeMap<_, _> = self.files.iter().map(|f| (&f.path, f.sha)).collect();
        for new in &next.files {
            match files.remove(&new.path) {
                None => changes.push(rd_core::trf!("Added {}", "新增 {}", new.path)),
                Some(sha) if sha != new.sha => {
                    changes.push(rd_core::trf!("Modified {}", "已修改 {}", new.path))
                }
                _ => (),
            }
        }
        changes.extend(
            files
                .keys()
                .map(|p| rd_core::trf!("Removed {p}", "已移除 {p}")),
        );
        if self.git_head != next.git_head {
            changes.push(rd_core::tr!("Git HEAD changed", "Git HEAD 已变化").into());
        }
        for data in &self.inputs {
            if !next.inputs.contains(data) {
                changes.push(rd_core::trf!(
                    "Data or weights changed: {}",
                    "数据或权重变化：{}",
                    data.path.display()
                ));
            }
        }
        for data in &next.inputs {
            if !self.inputs.iter().any(|old| old.path == data.path) {
                changes.push(rd_core::trf!(
                    "Added input: {}",
                    "新增输入：{}",
                    data.path.display()
                ));
            }
        }
        changes
    }

    /// Recompute source, lock and input fingerprints immediately before execution.
    pub fn verify(&self) -> Result<()> {
        let changes = self.differences(&capture(&self.selection)?);
        if !changes.is_empty() {
            return Err(DeskError::Conflict(rd_core::trf!(
                "{}. Preview again or create a branch.",
                "{}；请重新预览或新建分支",
                changes.join(rd_core::tr!("; ", "；"))
            )));
        }
        Ok(())
    }
}

/// Resolve immutable objects locally, never from locations embedded in an imported manifest.
pub struct Restore<'a> {
    pub roots: &'a Roots,
    pub object_path: &'a dyn Fn(Revision) -> PathBuf,
}
impl Restore<'_> {
    /// Preview only the archived sources into a new or empty target outside the current project.
    pub fn plan_restore(&self, manifest: &Manifest, empty_target: &Path) -> Result<FileManifest> {
        if !empty_target.is_absolute()
            || empty_target.starts_with(&manifest.selection.root)
            || manifest.files.is_empty()
        {
            return Err(DeskError::Denied(
                rd_core::tr!("Choose an empty folder outside the current code folder and confirm a source snapshot exists.", "请选择当前工程外的空目录，并确认存在源码快照").into(),
            ));
        }
        if empty_target.try_exists()? {
            validate_local_dir(empty_target)?;
            if fs::read_dir(empty_target)?.next().is_some() {
                return Err(DeskError::Conflict(
                    rd_core::tr!(
                        "Restore folder not empty. Choose another folder.",
                        "恢复目录非空，请另选目录"
                    )
                    .into(),
                ));
            }
        } else {
            validate_local_dir(empty_target.parent().ok_or_else(|| {
                DeskError::Invalid(
                    rd_core::tr!("Restore folder has no parent.", "恢复目录缺少父目录").into(),
                )
            })?)?;
        }
        let mut files = Vec::with_capacity(manifest.files.len());
        for file in &manifest.files {
            let object = (self.object_path)(file.sha);
            if !source_allowed(&file.path)
                || Revision::reader(open_local_file(&object)?)? != file.sha
            {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "Source object missing or failed verification: {}",
                    "源码对象缺失或校验失败：{}",
                    file.path
                )));
            }
            files.push((file.path.clone(), object, file.sha));
        }
        Ok(FileManifest {
            target: empty_target.into(),
            files,
        })
    }

    /// Consume exactly the approved restore. The platform repeats physical-root and SHA checks.
    pub fn restore(&self, permit: Permit) -> Result<RootId> {
        let Effect::Materialize(plan) = permit.effect() else {
            return Err(DeskError::Denied(
                rd_core::tr!("Not a restore permit.", "不是恢复许可").into(),
            ));
        };
        if plan.files.is_empty()
            || plan.files.iter().any(|(path, object, sha)| {
                !source_allowed(path) || object != &(self.object_path)(*sha)
            })
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Only archived source code can be restored.",
                    "恢复仅允许已归档源码"
                )
                .into(),
            ));
        }
        self.roots.materialize(permit)
    }
}
