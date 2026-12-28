use crate::{metadata, Metadata};
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rd_core::{DeskError, DocumentId, FileRef, RelPath, Result, Revision, RootId};
use rd_platform::{RootKind, Roots};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// Only these peer trees contain searchable, editable Markdown.
pub const NOTE_DIRS: [&str; 6] = [
    "论文精读",
    "研究概念",
    "研究想法",
    "实验与基准",
    "论文写作",
    "收件箱",
];

/// Persistent index row. Read the physical file and compare revision before quoting or proposing edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: DocumentId,
    pub path: RelPath,
    pub revision: Revision,
    pub online: bool,
    pub report: bool,
    pub title: String,
    pub project: Option<String>,
    pub metadata: Metadata,
    pub paired: Option<RelPath>,
    pub links: Vec<String>,
    pub preview: String,
    pub diagnostic: Option<String>,
}

impl Note {
    /// Display the knowledge section, not a guessed type from front matter.
    pub fn section(&self) -> &str {
        section(self.path.as_path()).unwrap_or_default()
    }

    /// Test exact WikiLink stems or path suffixes without silently breaking ties.
    pub fn is_target(&self, target: &str) -> bool {
        let target = target
            .strip_suffix(".md")
            .unwrap_or(target)
            .replace('\\', "/")
            .to_lowercase();
        let path = self
            .path
            .as_path()
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase();
        self.online
            && (path == target || path.strip_suffix(&target).is_some_and(|s| s.ends_with('/')))
    }
}

/// A single scan. Full text is short-lived and belongs to the index writer, not UI rows.
#[derive(Default)]
pub struct Inventory {
    pub notes: Vec<Note>,
    pub text: HashMap<RelPath, String>,
    pub issues: Vec<String>,
}

impl Inventory {
    /// Return every candidate so a user can choose between same-named notes.
    pub fn targets(&self, link: &str) -> Vec<&Note> {
        self.notes.iter().filter(|n| n.is_target(link)).collect()
    }
}

fn section(path: &Path) -> Option<&str> {
    path.iter().next()?.to_str()
}

/// Restrict editor, draft and source navigation to the agreed Markdown roots.
pub fn is_note(path: &RelPath) -> bool {
    let path = path.as_path();
    section(path).is_some_and(|s| NOTE_DIRS.contains(&s))
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// Build a user-confirmed new note path. No directory is created during preview.
pub fn new_note_path(folder: &str, name: &str) -> Result<RelPath> {
    let name = name.trim().strip_suffix(".md").unwrap_or(name.trim());
    if !NOTE_DIRS.contains(&folder) || name.is_empty() || name.contains(['/', '\\']) {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Choose a notes folder and enter a file name without a path.",
                "请选择笔记目录和不含路径的文件名"
            )
            .into(),
        ));
    }
    RelPath::new(Path::new(folder).join(format!("{name}.md")))
}

fn visible(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_REPARSE: u32 = 0x2 | 0x400;
        if meta.file_attributes() & HIDDEN_OR_REPARSE != 0 {
            return false;
        }
    }
    true
}

fn collect_paths(vault: &Path, issues: &mut Vec<String>) -> Vec<RelPath> {
    let mut pending: Vec<_> = NOTE_DIRS.iter().map(|d| vault.join(d)).collect();
    let mut paths = Vec::new();
    while let Some(dir) = pending.pop() {
        match fs::symlink_metadata(&dir) {
            Ok(m) if visible(&m) && m.is_dir() => (),
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                issues.push(rd_core::trf!("{}: {e}", "{}：{e}", dir.display()));
                continue;
            }
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                issues.push(rd_core::trf!("{}: {e}", "{}：{e}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    issues.push(e.to_string());
                    continue;
                }
            };
            let path = entry.path();
            let Some(rel) = path
                .strip_prefix(vault)
                .ok()
                .and_then(|p| RelPath::new(p).ok())
            else {
                continue;
            };
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !visible(&meta) {
                continue;
            }
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file() && is_note(&rel) {
                paths.push(rel);
            }
        }
    }
    paths.sort();
    paths
}

fn links(text: &str) -> Vec<String> {
    static WIKI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[([^\[\]\n]+)\]\]").unwrap());
    let mut result = Vec::new();
    for caps in WIKI.captures_iter(text) {
        let target = caps[1]
            .split(['|', '#', '^'])
            .next()
            .unwrap_or_default()
            .trim();
        if !target.is_empty() && !result.iter().any(|s| s == target) {
            result.push(target.to_owned());
        }
    }
    result
}

fn legacy(roots: &Roots, root: RootId, path: &RelPath) -> Option<RelPath> {
    let suffix = path.as_path().strip_prefix(NOTE_DIRS[0]).ok()?;
    let path = RelPath::new(Path::new("论文原文").join(suffix).with_extension("pdf")).ok()?;
    let resolved = roots
        .resolve(&FileRef {
            root,
            path: path.clone(),
        })
        .ok()?;
    fs::symlink_metadata(resolved)
        .ok()
        .filter(|m| m.is_file() && visible(m))
        .map(|_| path)
}

/// Read a selected vault with a fresh read-only registration, without creating directories.
pub fn scan(vault: &Path) -> Result<Inventory> {
    let root = RootId::new();
    let mut roots = Roots::default();
    roots.register(root, vault, RootKind::Vault)?;
    scan_registered(vault, &roots, root)
}

/// Scan a registered vault on a worker; invalid headers are indexed as raw editable notes.
pub fn scan_registered(vault: &Path, roots: &Roots, root: RootId) -> Result<Inventory> {
    if !vault.is_absolute() || !visible(&fs::symlink_metadata(vault)?) {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Choose a regular local folder for the vault.",
                "请选择普通本地知识库目录"
            )
            .into(),
        ));
    }
    let mut inv = Inventory::default();
    for path in collect_paths(vault, &mut inv.issues) {
        let doc = match roots.read_text(&FileRef {
            root,
            path: path.clone(),
        }) {
            Ok(doc) => doc,
            Err(e) => {
                inv.issues.push(rd_core::trf!("{path}: {e}", "{path}：{e}"));
                continue;
            }
        };
        let Some(revision) = doc.revision else {
            continue;
        };
        let report = path.as_path().starts_with(NOTE_DIRS[0]);
        let (metadata, diagnostic) = match metadata(&doc.text) {
            Ok(m) => (m, None),
            Err(e) => (Metadata::default(), Some(e.to_string())),
        };
        let title = if metadata.candidate.title.is_empty() {
            path.as_path()
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            metadata.candidate.title.clone()
        };
        inv.notes.push(Note {
            id: DocumentId::new(),
            path: path.clone(),
            revision,
            online: true,
            report,
            title,
            project: metadata.project.clone(),
            metadata,
            paired: legacy(roots, root, &path),
            links: links(&doc.text),
            preview: doc.text.chars().take(700).collect(),
            diagnostic,
        });
        inv.text.insert(path, doc.text);
    }
    Ok(inv)
}

/// Watch only relevant writes and renames; caller coalesces events before rescanning.
pub fn watch(
    vault: &Path,
    notify_change: impl Fn() + Send + 'static,
) -> Result<RecommendedWatcher> {
    let base = PathBuf::from(vault);
    let fail = |e: notify::Error| {
        DeskError::Unavailable(rd_core::trf!(
            "Folder monitoring is unavailable. Refresh manually: {e}",
            "目录监听不可用，请手动刷新：{e}"
        ))
    };
    let mut watcher = RecommendedWatcher::new(
        move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else {
                notify_change();
                return;
            };
            if !matches!(event.kind, EventKind::Access(_))
                && event.paths.iter().any(|path| {
                    path.strip_prefix(&base)
                        .ok()
                        .and_then(section)
                        .is_some_and(|s| NOTE_DIRS.contains(&s) || s == "论文原文")
                })
            {
                notify_change();
            }
        },
        Config::default().with_follow_symlinks(false),
    )
    .map_err(fail)?;
    watcher
        .watch(vault, RecursiveMode::Recursive)
        .map_err(fail)?;
    Ok(watcher)
}
