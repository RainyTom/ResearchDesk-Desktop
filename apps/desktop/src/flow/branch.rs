//! Read only HEAD on project-chat activity. Each selection owns a single reply channel.
use crate::desk::Desk;
use rd_core::{Language, ProjectId, RootId, WorkspaceId};
use rd_platform::{Roots, study_tools::GitMetadata};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

#[cfg(test)]
mod tests;

const REFRESH: Duration = Duration::from_secs(5);

// A project home has no registered RootId. Its first worker captures the physical
// identity once; changing the language or attached roots must not authorize a new one.
struct Home {
    path: PathBuf,
    identity: OnceLock<Option<GitMetadata>>,
}

struct Selection {
    workspace: WorkspaceId,
    project: ProjectId,
    home: Option<Arc<Home>>,
    registered: Vec<(RootId, PathBuf)>,
    language: Language,
}

fn registered(cx: &Desk) -> &[(RootId, PathBuf)] {
    if cx.project_roots_ready {
        &cx.project_roots
    } else {
        &[]
    }
}

impl Selection {
    fn same_home(&self, cx: &Desk) -> bool {
        self.workspace == cx.workspace_id
            && self.project == cx.project_id
            && self.home.as_ref().map(|h| &h.path) == cx.project_home.as_ref()
    }

    fn matches(&self, cx: &Desk) -> bool {
        self.same_home(cx)
            && self.registered == registered(cx)
            && self.language == Language::current()
            && cx.has_project()
    }
}

type Rows = Vec<(String, String)>;

fn row(path: &Path, repo: &GitMetadata) -> Option<(String, String)> {
    let folder = path.file_name()?.to_str()?;
    if folder.chars().count() > 64
        || folder.chars().any(|c| {
            c.is_control()
                || matches!(c, '@' | '=' | '\u{061c}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
    {
        return None;
    }
    rd_research::protect_secrets(folder).ok()?;
    let branch = rd_lab::git_branch(repo)?;
    rd_research::protect_secrets(&branch).ok()?;
    Some((folder.to_owned(), branch))
}

impl Selection {
    fn read(&self, roots: &Roots, tx: &oneshot::Sender<(Instant, Rows)>) -> Rows {
        let mut rows = Vec::new();
        if tx.is_closed() {
            return rows;
        }
        if let Some(home) = &self.home
            && let Some(repo) = home
                .identity
                .get_or_init(|| GitMetadata::project(roots, &home.path, None).ok())
            && let Some(item) = row(&home.path, repo)
        {
            rows.push(item);
        }
        for (id, path) in &self.registered {
            if tx.is_closed() {
                break;
            }
            if self.home.as_ref().is_none_or(|home| home.path != *path)
                && let Ok(repo) = GitMetadata::project(roots, path, Some(*id))
                && let Some(item) = row(path, &repo)
            {
                rows.push(item);
            }
        }
        rows
    }
}

/// Volatile display data for the selected project only, never part of model context.
#[derive(Default)]
pub(crate) struct Branches {
    selection: Option<Arc<Selection>>,
    pending: Option<oneshot::Receiver<(Instant, Rows)>>,
    rows: Rows,
    refresh: Option<Instant>,
}

impl Branches {
    /// Sample on scope changes or a later UI event, never on a self-sustaining repaint timer.
    pub(crate) fn update(&mut self, cx: &Desk, ctx: &egui::Context) {
        if !self.selection.as_ref().is_some_and(|s| s.matches(cx)) {
            let previous = self.selection.take().filter(|s| s.same_home(cx));
            // Drop the old receiver before polling, including when returning to the same project.
            *self = Self::default();
            if !cx.has_project() || (cx.project_home.is_none() && registered(cx).is_empty()) {
                return;
            }
            self.selection = Some(Arc::new(Selection {
                workspace: cx.workspace_id,
                project: cx.project_id,
                home: cx.project_home.as_ref().map(|path| {
                    previous
                        .as_ref()
                        .and_then(|s| s.home.clone())
                        .unwrap_or_else(|| {
                            Arc::new(Home {
                                path: path.clone(),
                                identity: OnceLock::new(),
                            })
                        })
                }),
                registered: registered(cx).to_vec(),
                language: Language::current(),
            }));
        }
        if let Some(rx) = &mut self.pending {
            let (observed, sample) = match rx.try_recv() {
                Ok(reply) => reply,
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(oneshot::error::TryRecvError::Closed) => (Instant::now(), Vec::new()),
            };
            self.pending = None;
            self.rows = sample;
            // A reply queued while project chat was hidden may already be stale.
            self.refresh = Some(observed + REFRESH);
        }
        if self.refresh.is_some_and(|due| Instant::now() < due) {
            return;
        }
        let Some(selection) = self.selection.clone() else {
            return;
        };
        let roots = cx.roots.clone();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        self.pending = Some(rx);
        cx.runtime.spawn_blocking(move || {
            let sample = selection.read(&roots, &tx);
            if tx.send((Instant::now(), sample)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    /// Return only short local labels; never show a previous project's pending or cached sample.
    pub(crate) fn current(&self, cx: &Desk) -> &[(String, String)] {
        if self.selection.as_ref().is_some_and(|s| s.matches(cx))
            && self
                .refresh
                .is_some_and(|due| Instant::now() < due + REFRESH)
        {
            &self.rows
        } else {
            &[]
        }
    }
}
