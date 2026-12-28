//! Persist the reviewed exchange only, never a model request, profile or tool payload.
use super::*;
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

// Keep the original key and Source encoding. Reading old PDF-only rows never rewrites them.
pub(super) const KEY: &str = "pdf-discussions-v1";
pub(super) const MAX_TURNS: usize = 64;
const MAX_WEIGHT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Owner {
    workspace: WorkspaceId,
    pub(super) project: Option<ProjectId>,
}

impl Owner {
    pub(super) fn of(cx: &Desk) -> Self {
        Self {
            workspace: cx.workspace_id,
            project: cx.has_project().then_some(cx.project_id),
        }
    }

    pub(super) fn library(self) -> Self {
        Self {
            project: None,
            ..self
        }
    }

    pub(super) fn for_turn(self, turn: &Discussion) -> Self {
        if turn.library_answer() {
            self.library()
        } else {
            self
        }
    }

    pub(super) fn key(self) -> String {
        match self.project {
            Some(id) => format!("{}/{}", self.workspace, id),
            None => self.workspace.to_string(),
        }
    }
}

fn safe(text: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)[0-9a-f]{32,}|rd:v[0-9]+|%PDF-|data:application/pdf|",
            r"file:[/\\]|[a-z]:\\|\b[a-z]:/|\\\\|",
            r#"(?:^|[\s"'=（(])(?:\.{1,2}[/\\]|~[/\\]|/[^/\s]+/)|"#,
            r"[^\s/\\]+[/\\][^\s/\\]+\.(?:pdf|md|tex|json|toml|exe|ps1|bat)\b|",
            r#""(?:system|messages|tool_calls?|function_call|prompt|action|argv)"\s*:|"#,
            r"<\|(?:im_start|system|tool)|<tool_call>|[\x00-\x08\x0b\x0c\x0e-\x1f\x{202a}-\x{202e}\x{2066}-\x{2069}]",
        ))
        .expect("private discussion material pattern")
    });
    !text.trim().is_empty() && rd_research::protect_secrets(text).is_ok() && !PRIVATE.is_match(text)
}

impl Discussion {
    pub(super) fn valid(&self, owner: Owner) -> bool {
        if self.id.0.is_nil()
            || self.workspace.0.is_nil()
            || self.workspace != owner.workspace
            || self.project != owner.project
            || !(1..=64).contains(&self.anchors.len())
            || self.query.len() > 16 * 1024
            || self.answer.len() > 64 * 1024
            || self.model.len() > 512
            || self.model.chars().any(char::is_control)
            || !safe(&self.query)
            || !safe(&self.answer)
            || !safe(&self.model)
        {
            return false;
        }
        match self.origin {
            Origin::Reader(sha) if !self.references(sha) => return false,
            Origin::Project(thread) if thread.0.is_nil() || self.project.is_none() => return false,
            _ => {}
        }
        let mut seen = HashSet::new();
        let mut ordinals = HashSet::new();
        let mut remaining_text = 64 * 1024;
        let mut remaining_boxes = 8192;
        for anchor in &self.anchors {
            if anchor
                .ordinal
                .is_some_and(|n| n == 0 || !ordinals.insert(n))
            {
                return false;
            }
            let sha = match &anchor.source {
                Source::Pdf { sha, page, boxes } => {
                    if *page == 0
                        || boxes.is_empty()
                        || boxes.len() > remaining_boxes
                        || boxes.iter().any(|b| Rect10000::try_from(b.0).is_err())
                    {
                        return false;
                    }
                    remaining_boxes -= boxes.len();
                    sha
                }
                Source::Text { file, sha, lines } => {
                    let path = file.path.as_path();
                    if file.root.0.is_nil()
                        || !rd_library::is_note(&file.path)
                        || (!path.starts_with(rd_library::NOTE_DIRS[0]) && owner.project.is_none())
                        || lines.start == 0
                        || lines.end < lines.start
                        || path.as_os_str().len() > remaining_text
                        || !path.iter().all(|part| part.to_str().is_some_and(safe))
                    {
                        return false;
                    }
                    remaining_text -= path.as_os_str().len();
                    sha
                }
                Source::Run { .. } => return false,
            };
            if *sha == Revision([0; 32])
                || anchor.excerpt.len() > remaining_text
                || !safe(&anchor.excerpt)
                || !seen.insert(&anchor.source)
            {
                return false;
            }
            remaining_text -= anchor.excerpt.len();
        }
        true
    }

    // Account for geometry and per-anchor overhead as well as UTF-8 payloads.
    fn weight(&self) -> usize {
        self.query.len()
            + self.answer.len()
            + self.model.len()
            + self
                .anchors
                .iter()
                .map(|a| {
                    let locator = match &a.source {
                        Source::Pdf { boxes, .. } => 24 * boxes.len(),
                        Source::Text { file, .. } => file.path.as_path().as_os_str().len(),
                        Source::Run { .. } => 0,
                    };
                    128 + a.excerpt.len() + locator
                })
                .sum::<usize>()
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Ledger(pub(super) Vec<Arc<Discussion>>);

pub(super) enum Change {
    Load,
    Add(Arc<Discussion>),
    Remove(Arc<Discussion>),
}

fn invalid() -> DeskError {
    DeskError::Invalid(
        tr!(
            "The saved discussion links are inconsistent. The original records were kept.",
            "对话关联记录不一致，已保留原记录。"
        )
        .into(),
    )
}

impl Ledger {
    pub(super) fn apply(&mut self, change: &Change) -> Result<bool> {
        match change {
            Change::Load => return Ok(false),
            Change::Add(turn) => {
                if let Some(old) = self.0.iter().find(|old| old.id == turn.id) {
                    return if old == turn {
                        Ok(false)
                    } else {
                        Err(invalid())
                    };
                }
                self.0.insert(0, turn.clone());
                let mut remaining = MAX_WEIGHT;
                let keep = self
                    .0
                    .iter()
                    .take(MAX_TURNS)
                    .take_while(|row| {
                        let Some(next) = remaining.checked_sub(row.weight()) else {
                            return false;
                        };
                        remaining = next;
                        true
                    })
                    .count();
                self.0.truncate(keep);
            }
            Change::Remove(turn) => {
                let index = self
                    .0
                    .iter()
                    .position(|old| old == turn)
                    .ok_or_else(invalid)?;
                self.0.remove(index);
            }
        }
        Ok(true)
    }

    /// Called only on the FIFO worker. Failed reads must never become an empty overwrite.
    pub(super) fn update(store: &Store, owner: Owner, change: &Change) -> Result<Self> {
        let scope = owner.key();
        let mut ledger = store
            .get::<Self>(Table::Session, &scope, KEY)?
            .unwrap_or_default();
        let mut seen = HashSet::new();
        if ledger.0.len() > MAX_TURNS
            || ledger
                .0
                .iter()
                .any(|t| !t.valid(owner) || !seen.insert(t.id))
            || ledger.0.iter().map(|t| t.weight()).sum::<usize>() > MAX_WEIGHT
        {
            return Err(invalid());
        }
        if ledger.apply(change)? {
            if ledger.0.is_empty() {
                store.remove(Table::Session, &scope, KEY)?;
            } else {
                store.put(Table::Session, &scope, KEY, &ledger)?;
            }
        }
        Ok(ledger)
    }
}
