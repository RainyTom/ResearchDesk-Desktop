//! Immutable project documents. Only a user decision can adopt a snapshot or publish its summary.
pub(crate) mod automatic;
pub(crate) mod protocol;
mod storage;
#[cfg(test)]
mod tests;

use super::{stale, steering, versions::Outcome};
use rd_core::{tr, DeskError, ProjectId, Result, Source, TaskId, WorkspaceId};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::oneshot;
use uuid::Uuid;

pub(super) use storage::check_origin;
pub(crate) use storage::{execute, shared, ticket};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Background,
    #[serde(rename = "problem")]
    Question,
    #[serde(rename = "solution")]
    Approach,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Background, Self::Question, Self::Approach];

    pub fn label(self) -> &'static str {
        match self {
            Self::Background => tr!("Background", "课题背景"),
            Self::Question => tr!("Problem", "研究问题"),
            Self::Approach => tr!("Solution", "方案思路"),
        }
    }

    fn field(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Question => "problem",
            Self::Approach => "solution",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Text {
    pub kind: Kind,
    pub title: String,
    pub body: String,
    pub trigger: String,
    pub motivation: String,
    pub outcome: Outcome,
    pub reason: String,
}

impl Text {
    pub fn blank(kind: Kind) -> Self {
        Self {
            kind,
            title: String::new(),
            body: String::new(),
            trigger: String::new(),
            motivation: String::new(),
            outcome: Outcome::Undecided,
            reason: String::new(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.title.trim().is_empty()
            || self.title.chars().count() > 120
            || self.title.chars().any(char::is_control)
            || self.body.trim().is_empty()
            || self.body.len() > 64 * 1024
        {
            return Err(DeskError::Invalid(
                tr!(
                    "Provide a one-line title (up to 120 characters) and a document up to 64 KiB.",
                    "请填写单行标题（最多 120 字）和正文（最多 64 KiB）。"
                )
                .into(),
            ));
        }
        if self.trigger.trim().is_empty()
            || self.motivation.trim().is_empty()
            || (self.outcome != Outcome::Undecided && self.reason.trim().is_empty())
            || [&self.trigger, &self.motivation, &self.reason]
                .iter()
                .any(|s| s.chars().count() > 2000)
        {
            return Err(DeskError::Invalid(tr!(
                "Describe what changed and why. For an outcome, give a reason or say what is unknown. Limit each to 2,000 characters.",
                "请说明触发事件与动机。记录成败时须写明原因或尚未确定的部分，每项最多 2,000 字。"
            ).into()));
        }
        for field in [
            &self.title,
            &self.trigger,
            &self.motivation,
            &self.reason,
            &self.body,
        ] {
            rd_research::protect_secrets(field)?;
            if field.contains('\0') || field.contains("rd:v") {
                return Err(stale());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Origin {
    pub thread: TaskId,
    pub turn: TaskId,
    pub model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Citation {
    pub token: String,
    pub source: Source,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Node {
    pub id: Uuid,
    pub parents: Vec<Uuid>,
    pub related: Vec<Uuid>,
    pub text: Text,
    pub origin: Option<Origin>,
    pub citations: Vec<Citation>,
    pub unix_seconds: i64,
    pub plan: Option<Uuid>,
    pub conflict: bool,
}

impl Node {
    pub fn can_adopt(&self) -> bool {
        self.text.kind != Kind::Approach || self.text.outcome != Outcome::Failed
    }
}

// Keep membership, working copies, adoption, and disclosure distinct. A pause invalidates every
// in-flight ticket, including after a pause/resume between model dispatch and delivery.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Cursor {
    head: Option<Uuid>,
    adopted: Option<Uuid>,
    summary: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Index {
    key: String,
    count: usize,
    version: u64,
    tracking: Option<Uuid>,
    documents: [Cursor; 3],
}

impl Index {
    fn public_context(&self) -> Result<Vec<(String, String)>> {
        let mut pairs = Vec::new();
        for kind in Kind::ALL {
            let entry = &self.documents[kind as usize];
            if entry.summary.is_empty() {
                continue;
            }
            if entry.adopted.is_none() || entry.summary.chars().count() > 384 {
                return Err(DeskError::Invalid(
                    tr!(
                        "Share at most 384 characters per adopted document.",
                        "每份已采纳文档的共享摘要最多 384 字。"
                    )
                    .into(),
                ));
            }
            pairs.push((kind.field().to_owned(), entry.summary.clone()));
        }
        steering::check_pilot_context(&pairs)?;
        Ok(pairs)
    }
}

#[derive(Default)]
pub(crate) struct Book {
    pub nodes: Vec<Node>,
    index: Index,
    by_id: HashMap<Uuid, usize>,
}

impl Book {
    pub fn node(&self, id: Uuid) -> Option<&Node> {
        if let Some(&i) = self.by_id.get(&id) {
            return self.nodes.get(i);
        }
        if self.nodes.len() != self.by_id.len() {
            return self.nodes.iter().find(|node| node.id == id);
        }
        None
    }
    pub fn head(&self, kind: Kind) -> Option<Uuid> {
        self.index.documents[kind as usize].head
    }
    pub fn adopted(&self, kind: Kind) -> Option<Uuid> {
        self.index.documents[kind as usize].adopted
    }
    pub fn summary(&self, kind: Kind) -> &str {
        &self.index.documents[kind as usize].summary
    }
    /// Local context for the current workspace only. Not a model disclosure or a citation.
    pub(crate) fn topic<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.head(Kind::Question)
            .and_then(|id| self.node(id))
            .map_or(fallback, |node| node.text.title.as_str())
    }

    pub fn tracking(&self) -> bool {
        self.index.tracking.is_some()
    }
    pub fn ready(&self) -> bool {
        !self.index.key.is_empty()
    }

    pub fn apply(&mut self, index: Index, nodes: Vec<Node>) -> Result<()> {
        if self.index.key != index.key
            || self.index.version.checked_add(1) != Some(index.version)
            || self.nodes.len().checked_add(nodes.len()) != Some(index.count)
        {
            return Err(stale());
        }
        self.index = index;
        for node in nodes {
            self.by_id.insert(node.id, self.nodes.len());
            self.nodes.push(node);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Ticket {
    key: String,
    tracking: Uuid,
    bases: [Option<Uuid>; 3],
}

impl Ticket {
    /// The conversation can continue a non-current branch. The store resolves this ID locally.
    pub(crate) fn branch(&mut self, kind: Kind, id: Uuid) {
        self.bases[kind as usize] = Some(id);
    }
}

pub(crate) struct Suggestion {
    pub text: Text,
    pub citations: Vec<Citation>,
    pub related: Vec<Kind>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Trace {
    pub question: String,
    pub answer: String,
}

pub(crate) enum Op {
    Open,
    Track(bool),
    Save {
        text: Text,
        parents: Vec<Uuid>,
        related: Vec<Uuid>,
        plan: Option<Uuid>,
        from_chat: Option<(Origin, Option<Trace>)>,
        citations: Vec<Citation>,
    },
    Capture {
        ticket: Ticket,
        origin: Origin,
        trace: Option<Trace>,
        updates: Vec<Suggestion>,
    },
    Adopt(Uuid),
    Share(Uuid, String),
    Transcript(Uuid),
}

pub(crate) enum Reply {
    Opened(Book),
    Changed(Index, Vec<Node>),
    Transcript(Uuid, Option<Trace>),
}

pub(crate) struct Request {
    pub op: Op,
    pub ack: oneshot::Sender<Result<Reply>>,
}

fn project_of(key: &str) -> Result<ProjectId> {
    let (owner, project) = key.split_once('/').ok_or_else(stale)?;
    let owner: WorkspaceId = owner.parse().map_err(|_| stale())?;
    let project: ProjectId = project.parse().map_err(|_| stale())?;
    if owner.0.is_nil() || project.0.is_nil() || key != format!("{owner}/{project}") {
        return Err(stale());
    }
    Ok(project)
}
