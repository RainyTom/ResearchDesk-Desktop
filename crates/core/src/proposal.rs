//! Serializable proposals describe intent only. Their one-use capabilities live in rd-platform.
use crate::{
    FileRef, ModelRequest, ProjectId, RelPath, Revision, RouteSnapshot, TaskId, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub file: FileRef,
    pub text: String,
    pub revision: Option<Revision>,
    pub bom: bool,
    pub crlf: bool,
}
impl Document {
    /// Preserve the original file's UTF-8 signature and line ending convention.
    pub fn change(&self, text: &str) -> Change {
        let mut after = String::with_capacity(text.len());
        if self.bom {
            after.push('\u{feff}');
        }
        for line in text.split_inclusive('\n') {
            if let Some(line) = line.strip_suffix('\n') {
                after.push_str(line.strip_suffix('\r').unwrap_or(line));
                after.push_str(if self.crlf { "\r\n" } else { "\n" });
            } else {
                after.push_str(line);
            }
        }
        Change {
            file: self.file.clone(),
            before: self.revision,
            after,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub file: FileRef,
    pub before: Option<Revision>,
    pub after: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub task_id: TaskId,
    pub revisions: Vec<(FileRef, Revision)>,
}
impl Scope {
    pub fn new(workspace_id: WorkspaceId, project_id: ProjectId) -> Self {
        Self {
            workspace_id,
            project_id,
            task_id: TaskId::new(),
            revisions: vec![],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Reject,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub timeout_s: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileManifest {
    pub target: PathBuf,
    pub files: Vec<(RelPath, PathBuf, Revision)>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disclosure {
    pub route: RouteSnapshot,
    pub requests: Vec<ModelRequest>,
    pub description: String,
}
/// One external handoff. With neither a program nor an association, Explorer selects the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenHandoff {
    pub path: PathBuf,
    pub revision: Option<Revision>,
    /// Exact approved Windows `open` class (e.g. `.pdf` or `Folder`), never used with a program.
    pub association: Option<String>,
    pub launch: Option<Launch>,
    pub new_console: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Save(Change),
    Run(Launch),
    Build(Vec<Launch>),
    Send(Disclosure),
    Materialize(FileManifest),
    Open(OpenHandoff),
    /// Move one vault Markdown note into the scoped trash archive
    /// (`restore: false`) or move the archived bytes back to `file`
    /// (`restore: true`). `item` binds the archive entry; `revision`
    /// is the exact SHA-256 the moved bytes must have.
    NoteTransfer {
        file: FileRef,
        revision: Revision,
        item: TaskId,
        restore: bool,
    },
}
