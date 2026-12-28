//! Typed stewardship records and pure Markdown helpers. No I/O lives here.
//!
//! A steward note is reachable only through one of three explicit doors:
//! the opt-in library section (`收件箱/ResearchDesk`, `rd_scope: library`, plus a
//! workspace record), a project note whose YAML names the current project, or a
//! paper report that the legacy visibility rules already expose. Anything else
//! in the vault stays invisible to the assistant, exactly as before.

use rd_core::{
    Change, DeskError, Document, FileRef, ProjectId, RelPath, Result, Revision, TaskId, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(crate) const LIBRARY_DIR: &str = "收件箱/ResearchDesk";
pub(crate) const MAX_TITLE_CHARS: usize = 120;
pub(crate) const MAX_BODY_BYTES: usize = 256 * 1024;
pub(crate) const MAX_FIND_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum AccessKind {
    /// Created in the opt-in library section; usable with no project selected.
    Library,
    /// A note whose YAML `project` names the current project.
    Project,
    /// A paper report under `论文精读` that legacy rules expose to this scope.
    Report,
}

/// Exact owner of a steward-owned file. A project record is never listed,
/// previewed or restored under another project or with no project selected;
/// library records belong to no project and stay visible in every scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum RecordOwner {
    Library,
    Project(ProjectId),
}

impl RecordOwner {
    /// Whether this record may be shown in the given current scope.
    pub(crate) fn visible_in(self, current_project: ProjectId) -> bool {
        match self {
            Self::Library => true,
            Self::Project(owner) => owner == current_project && !owner.0.is_nil(),
        }
    }
}

/// Durable location of a steward-touched note. Every pending state is written
/// before its move executes, so a crash mid-operation can be reconciled on
/// the next scan: `PendingCreate` carries the intended after-bytes SHA-256,
/// the move states carry the archive item identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum RecordState {
    Active { revision: Revision },
    PendingCreate { revision: Revision },
    PendingTrash { item: TaskId, revision: Revision },
    Trashed { item: TaskId, revision: Revision },
    PendingRestore { item: TaskId, revision: Revision },
}

impl RecordState {
    /// Whether this row still owns its archive destination.
    pub(crate) fn reserves_destination(&self) -> bool {
        matches!(
            self,
            Self::PendingTrash { .. } | Self::Trashed { .. } | Self::PendingRestore { .. }
        )
    }
}

/// Case-insensitive relative-path equality, matching `NoteRecord::key`:
/// the same vault file addressed with different letter case is one file.
pub(crate) fn same_rel_path(a: &RelPath, b: &RelPath) -> bool {
    a.as_path()
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase()
        == b.as_path()
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase()
}

/// Workspace-scoped catalog row for one steward-created or steward-trashed note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NoteRecord {
    pub file: FileRef,
    pub title: String,
    pub owner: RecordOwner,
    pub state: RecordState,
}

impl NoteRecord {
    pub(crate) fn key(file: &FileRef) -> String {
        format!(
            "{}:{}",
            file.root,
            file.path
                .as_path()
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase()
        )
    }

    /// Whether this row addresses the same file as `file`, by catalog key
    /// (root plus case-insensitive path), never by exact-case path equality.
    pub(crate) fn matches_file(&self, file: &FileRef) -> bool {
        Self::key(&self.file) == Self::key(file)
    }

    pub(crate) fn revision(&self) -> Revision {
        match self.state {
            RecordState::Active { revision }
            | RecordState::PendingCreate { revision }
            | RecordState::PendingTrash { revision, .. }
            | RecordState::Trashed { revision, .. }
            | RecordState::PendingRestore { revision, .. } => revision,
        }
    }

    pub(crate) fn item(&self) -> Option<TaskId> {
        match self.state {
            RecordState::PendingTrash { item, .. }
            | RecordState::Trashed { item, .. }
            | RecordState::PendingRestore { item, .. } => Some(item),
            RecordState::Active { .. } | RecordState::PendingCreate { .. } => None,
        }
    }
}

/// The frozen write preview shown to the user before any approval exists.
#[derive(Clone, Debug)]
pub(crate) enum ReviewKind {
    Create,
    Edit,
    Trash,
    Restore,
}

#[derive(Clone, Debug)]
pub(crate) struct Review {
    pub kind: ReviewKind,
    pub file: FileRef,
    pub title: String,
    pub access: AccessKind,
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    /// Exact create/edit payload. `None` for trash and restore moves.
    pub change: Option<Change>,
    /// Full normalized text before the change (edit) or the trashed text (restore).
    pub before_text: String,
    /// Full normalized text after the change (create/edit).
    pub after_text: String,
    /// Revision the frozen preview was computed from.
    pub expected_revision: Option<Revision>,
    /// Trash item identity for reversible moves.
    pub item: Option<TaskId>,
    /// Literal edit operands, kept so confirmation can recompute the change.
    pub find: Option<String>,
    pub replace: Option<String>,
    /// Owner frozen at preview time; moves check it again at confirmation.
    pub record_owner: Option<RecordOwner>,
    /// YAML project links the preview was computed from. Confirmation
    /// requires the same links, so an ownership swap is a conflict.
    pub expected_links: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct FindHit {
    pub title: String,
    pub path: Option<RelPath>,
    pub access: Option<AccessKind>,
    /// Paper metadata hits have no note path and no body.
    pub paper: bool,
    pub snippet: String,
}

#[derive(Clone, Debug)]
pub(crate) struct TrashEntry {
    pub title: String,
    pub path: RelPath,
    pub revision: Revision,
    pub available: bool,
    /// Internal archive identity for the per-entry Restore action. Entries
    /// are addressed by this, never by a model-provided path.
    pub item: TaskId,
}

/// Owned result of one background resolution. Never borrows the library panel.
#[derive(Clone, Debug)]
pub(crate) enum Resolution {
    Find(Vec<FindHit>),
    Read {
        title: String,
        path: RelPath,
        access: AccessKind,
        text: String,
    },
    ListTrash(Vec<TrashEntry>),
    Review(Box<Review>),
    /// Intelligible non-actionable outcomes: no match, ambiguous title,
    /// outside the current scope, or bare paper metadata.
    Message(String),
}

/// Outcome of one approved execution, reported back to the panel.
#[derive(Clone, Debug)]
pub(crate) enum ExecOutcome {
    Saved(Document),
    Trashed { item: TaskId, revision: Revision },
    Restored(Document),
}

pub(crate) fn invalid(message: impl Into<String>) -> DeskError {
    DeskError::Invalid(message.into())
}

pub(crate) fn conflict(message: impl Into<String>) -> DeskError {
    DeskError::Conflict(message.into())
}

/// Normalize a user/model supplied title for exact matching only. The value is
/// never turned into a filesystem path.
pub(crate) fn match_key(input: &str) -> String {
    let trimmed = input.trim();
    let trimmed = trimmed.strip_suffix(".md").unwrap_or(trimmed).trim();
    trimmed.replace('\\', "/").to_lowercase()
}

/// Validate one note file name and return its stem. Rejects separators and
/// every component shape `RelPath` would reject, before any path is built.
pub(crate) fn note_stem(title: &str) -> Result<String> {
    let stem = title.trim();
    let stem = stem.strip_suffix(".md").unwrap_or(stem).trim();
    if stem.is_empty()
        || stem.chars().count() > MAX_TITLE_CHARS
        || stem.contains(['/', '\\'])
        || stem.chars().any(|c| c.is_control())
        || stem.starts_with('.')
        || stem.ends_with([' ', '.'])
        || stem.contains(['<', '>', ':', '"', '|', '?', '*'])
    {
        return Err(invalid(rd_core::tr!(
            "Enter a note title without a path, using at most 120 characters.",
            "请填写不含路径的笔记标题（120 字以内）"
        )));
    }
    Ok(stem.to_owned())
}

/// Root-relative path for a new note. Creation is the only caller; the folder
/// is chosen by stewardship rules, never by the request text.
pub(crate) fn library_note_path(stem: &str) -> Result<RelPath> {
    RelPath::new(Path::new(LIBRARY_DIR).join(format!("{stem}.md")))
}

pub(crate) fn is_library_path(path: &RelPath) -> bool {
    path.as_path().starts_with(LIBRARY_DIR)
}

/// Read the `rd_scope` YAML value from the opening header, if present.
pub(crate) fn rd_scope(text: &str) -> Option<String> {
    let body_start = header_end(text)?;
    let mut lines = text[..body_start].lines();
    let _ = lines.next(); // opening fence
    for line in lines {
        if let Some(value) = line.trim().strip_prefix("rd_scope:") {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// Byte offset where the Markdown body starts (after a closed YAML header).
/// Returns 0 when the document has no header, and the text length when the
/// header runs to the end of the file.
pub(crate) fn body_start(text: &str) -> usize {
    header_end(text).unwrap_or(0)
}

fn header_end(text: &str) -> Option<usize> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut offset = text.len() - text.trim_start_matches('\u{feff}').len();
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    offset += first.len();
    for line in lines {
        offset += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return Some(offset);
        }
    }
    None
}

/// Byte ranges inside `body` that a literal edit must never touch: portable
/// evidence markers (HTML comments and LaTeX `% rd:v1` lines).
fn protected_ranges(body: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut search = 0;
    while let Some(start) = body[search..].find("<!-- rd:") {
        let start = search + start;
        let end = body[start..]
            .find("-->")
            .map_or(body.len(), |close| start + close + 3);
        ranges.push((start, end));
        search = end;
    }
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        if line.trim_start().starts_with("% rd:v1") {
            ranges.push((offset, offset + line.len()));
        }
        offset += line.len();
    }
    ranges
}

/// Replace exactly one literal occurrence in the document body. The YAML
/// header and portable evidence markers are never rewritten, and the change
/// preserves the document's BOM and line-ending convention.
pub(crate) fn literal_edit(doc: &Document, find: &str, replace: &str) -> Result<(Change, String)> {
    if find.is_empty() || find.len() > MAX_FIND_BYTES {
        return Err(invalid(rd_core::tr!(
            "Choose a short, unique passage from the note body to replace.",
            "请选择笔记正文中一小段唯一文字进行替换"
        )));
    }
    if replace.contains('\0') || replace.len() > MAX_BODY_BYTES {
        return Err(invalid(rd_core::tr!(
            "The replacement text is invalid or too large.",
            "替换文字无效或过长"
        )));
    }
    let start = body_start(&doc.text);
    let body = &doc.text[start..];
    let protected = protected_ranges(body);
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for (at, _) in body.match_indices(find) {
        let range = (at, at + find.len());
        let guarded = protected
            .iter()
            .any(|&(lo, hi)| range.0 < hi && lo < range.1);
        if !guarded {
            hits.push(range);
        }
    }
    match hits.len() {
        0 => Err(invalid(rd_core::tr!(
            "That text was not found in the note body. It may be in the header, an evidence marker, or the note changed.",
            "正文中未找到该文字；它可能位于属性区、证据标记内，或笔记已变化"
        ))),
        1 => {
            let (lo, hi) = hits[0];
            let mut text = String::with_capacity(doc.text.len() + replace.len());
            text.push_str(&doc.text[..start + lo]);
            text.push_str(replace);
            text.push_str(&doc.text[start + hi..]);
            Ok((doc.change(&text), text))
        }
        count => Err(conflict(rd_core::trf!(
            "That text appears {count} times in the note body. Include more context so it matches exactly once.",
            "该文字在正文中出现 {count} 次，请补充更多上下文使其唯一"
        ))),
    }
}

/// Initial Markdown for a created note. Library notes carry the explicit
/// `rd_scope: library` marker; project notes carry the project name.
pub(crate) fn new_note_text(
    access: AccessKind,
    stem: &str,
    project_name: Option<&str>,
    body: &str,
) -> Result<String> {
    if body.trim().is_empty() {
        return Err(invalid(rd_core::tr!(
            "Enter the note text first.",
            "请先填写笔记正文"
        )));
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(invalid(rd_core::tr!(
            "The note text is too large.",
            "笔记正文过长"
        )));
    }
    let mut text = String::from("---\n");
    match access {
        AccessKind::Library => text.push_str("rd_scope: library\n"),
        AccessKind::Project => {
            let project = project_name
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| {
                    invalid(rd_core::tr!(
                        "Select a project before creating a project note.",
                        "创建课题笔记前请先选择课题"
                    ))
                })?;
            text.push_str("type: concept\nstatus: draft\n");
            text.push_str(&format!(
                "project: {}\nrd_scope: project\n",
                serde_json::to_string(project)?
            ));
        }
        AccessKind::Report => {
            return Err(invalid(rd_core::tr!(
                "A new note cannot be created as a paper report here.",
                "此处不能新建论文精读报告"
            )));
        }
    }
    text.push_str(&format!(
        "title: {}\n---\n\n# {}\n\n",
        serde_json::to_string(stem)?,
        stem
    ));
    text.push_str(body.trim_end());
    text.push('\n');
    Ok(text)
}

#[cfg(test)]
mod model_tests {
    use super::*;

    #[test]
    fn literal_edit_rejects_header_and_markers_and_duplicates() {
        let doc = Document {
            file: FileRef {
                root: rd_core::RootId::new(),
                path: RelPath::new("研究概念/样例.md").unwrap(),
            },
            text: "---\ntitle: 样例\n---\n正文目标句。\n<!-- rd:v1 pdf key=K sha=abc -->\n再次目标。\n".into(),
            revision: Some(Revision::of(b"seed")),
            bom: false,
            crlf: false,
        };
        // Header text is not editable through the body path.
        assert!(literal_edit(&doc, "title: 样例", "x").is_err());
        // Marker contents are protected.
        assert!(literal_edit(&doc, "key=K", "x").is_err());
        // A body string occurring twice is ambiguous; the marker copy is guarded.
        assert!(literal_edit(&doc, "目标", "x").is_err());
        let (change, text) = literal_edit(&doc, "正文目标句。", "新句。").unwrap();
        assert!(text.contains("新句。"));
        assert!(change.after.contains("<!-- rd:v1"));
        assert_eq!(change.before, doc.revision);
    }
}
