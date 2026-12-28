//! Project-local manuscript references, historical drafts and scoped file reads.
mod binding;
mod catalog;
mod publish;

use crate::desk::Desk;
use rd_core::*;
use rd_platform::Roots;
use rd_store::{Store, Table};
use rd_writing::{Manuscript, Marker, MarkerScan, Mode};
use serde::{Deserialize, Serialize};
use std::{future::Future, path::Path};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub(crate) use binding::{Binding, Location, anchor_caption, locate, pdf_key, rebind, source_key};
pub(crate) use catalog::{Owners, restore};
pub(crate) use publish::{clipboard_text, handoff, support};

#[derive(Serialize, Deserialize)]
pub(crate) struct Book {
    pub manuscript: Manuscript,
    // Round-trip old output provenance without loading, displaying or reusing the output.
    #[serde(default, rename = "preview")]
    archived: Option<serde_json::Value>,
    #[serde(default)]
    pub stale: bool,
}

#[derive(Serialize, Deserialize)]
struct Position {
    file: FileRef,
    revision: Option<Revision>,
    cursor: (usize, usize),
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Session {
    pub books: Vec<Book>,
    pub current: usize,
    pub active: Option<FileRef>,
    pub links: Vec<Binding>,
    positions: Vec<Position>,
    reviews: Vec<(FileRef, Vec<Marker>)>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Draft {
    pub original: Document,
    pub text: String,
    pub cursor: (usize, usize),
}

impl Session {
    pub fn load(store: &Store, scope: &str) -> Result<Self> {
        Ok(store.get(Table::Manuscript, scope, "writing")?.unwrap_or_default())
    }

    pub fn drafts(store: &Store, scope: &str) -> Result<Vec<Draft>> {
        Ok(store.get(Table::Draft, scope, "writing")?.unwrap_or_default())
    }

    pub fn persist(&self, store: &Store, scope: &str) -> Result<()> {
        store.put(Table::Manuscript, scope, "writing", self)
    }

    pub fn save_drafts(store: &Store, scope: &str, drafts: &[Draft]) -> Result<()> {
        if drafts.is_empty() {
            store.remove(Table::Draft, scope, "writing")
        } else {
            store.put(Table::Draft, scope, "writing", drafts)
        }
    }

    pub fn book(&self) -> Option<&Book> {
        self.books.get(self.current)
    }

    pub fn activate(&mut self, file: &FileRef, project: ProjectId) -> Result<()> {
        let mode = Mode::for_file(file)?;
        self.current = if let Some(index) = self.books.iter().position(|book| {
            book.manuscript.project_id == project
                && book.manuscript.mode == mode
                && book
                    .manuscript
                    .files()
                    .next()
                    .is_some_and(|first| first.root == file.root)
        }) {
            index
        } else {
            self.books.push(Book {
                manuscript: Manuscript::new(project, mode),
                archived: None,
                stale: true,
            });
            self.books.len() - 1
        };
        let book = &mut self.books[self.current];
        if !book.manuscript.files().any(|f| f == file) {
            book.manuscript.add(file.clone())?;
            book.stale = true;
        }
        self.active = Some(file.clone());
        Ok(())
    }

    pub fn unlink(&mut self, file: &FileRef) {
        if let Some(index) = self.books.iter().position(|b| b.manuscript.files().any(|f| f == file)) {
            let book = &mut self.books[index];
            book.manuscript.remove(file);
            book.stale = true;
            if book.manuscript.files().next().is_none() {
                self.books.remove(index);
                if self.current > index || self.current == self.books.len() {
                    self.current = self.current.saturating_sub(1);
                }
            }
        }
        if self.active.as_ref() == Some(file) {
            self.active = None;
        }
    }

    pub fn reviewed(&self, file: &FileRef) -> &[Marker] {
        self.reviews
            .iter()
            .find(|(f, _)| f == file)
            .map_or(&[], |(_, marks)| marks.as_slice())
    }

    pub fn review(&mut self, file: &FileRef, mark: Marker) {
        if let Some((_, marks)) = self.reviews.iter_mut().find(|(f, _)| f == file) {
            marks.retain(|old| old.line != mark.line);
            marks.push(mark);
        } else {
            self.reviews.push((file.clone(), vec![mark]));
        }
    }
}

/// At most one pending reply per operation kind. Replacing the slot also revokes its previous generation.
pub(crate) struct Job<T> {
    scope: Scope,
    rx: oneshot::Receiver<Result<T>>,
    token: CancellationToken,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

impl<T: Send + 'static> Job<T> {
    pub fn start<F, Fut>(cx: &Desk, ctx: &egui::Context, work: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let scope = cx.scope();
        let token = CancellationToken::new();
        let cancel = token.clone();
        let ctx = ctx.clone();
        cx.runtime.spawn(async move {
            let result = work(cancel).await;
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
        Self { scope, token, rx }
    }

    pub fn blocking(
        cx: &Desk,
        ctx: &egui::Context,
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Self {
        Self::start(cx, ctx, move |token| async move {
            tokio::task::spawn_blocking(move || {
                if token.is_cancelled() {
                    return Err(DeskError::Cancelled);
                }
                work()
            })
            .await
            .map_err(|_| DeskError::Unavailable(tr!("Writing task interrupted. Try again.", "写作后台任务中断，请重新操作").into()))?
        })
    }

    pub fn poll(slot: &mut Option<Self>, cx: &Desk) -> Option<Result<T>> {
        let job = slot.as_mut()?;
        if job.scope.workspace_id != cx.workspace_id || job.scope.project_id != cx.project_id {
            *slot = None;
            return None;
        }
        let value = match job.rx.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err(DeskError::Unavailable(tr!("The writing task returned no result.", "写作后台任务未能返回结果").into()))
            }
        };
        *slot = None;
        Some(value)
    }
}

pub(crate) fn allowed_path(cx: &Desk, file: &FileRef) -> Result<Mode> {
    if !cx.has_project() {
        return Err(DeskError::Denied(tr!("Select a project before opening a manuscript.", "请先选择研究课题，再打开稿件").into()));
    }
    let mode = Mode::for_file(file)?;
    let valid = match mode {
        Mode::Markdown => file.root == cx.vault_id && file.path.as_path().starts_with("论文写作"),
        Mode::Latex => rd_lab::source_allowed(&file.path)
            && cx.project_roots.iter().any(|(id, _)| *id == file.root),
    };
    if !valid {
        return Err(DeskError::Denied(
            tr!("Choose a chapter in the vault’s 论文写作 folder or link a typesetting folder outside the vault.", "请选择知识库的论文写作章节，或先为课题关联库外排版工程").into(),
        ));
    }
    Ok(mode)
}

/// Check the project's authority over the exact text that was read. The return value
/// distinguishes an explicit project link from an untagged legacy chapter.
pub(crate) fn markdown_owner(text: &str, project: &str) -> Result<bool> {
    let links = rd_research::project_links(text)?;
    if links.is_empty() {
        Ok(false)
    } else if links.iter().any(|link| link == project) {
        Ok(true)
    } else {
        Err(DeskError::Denied(tr!("This chapter belongs to another project.", "章节已归入其他课题，不能在当前课题使用。").into()))
    }
}

pub(crate) fn chosen_file(cx: &Desk, path: &Path) -> Result<FileRef> {
    let selected = cx
        .vault
        .as_ref()
        .map(|base| (cx.vault_id, base))
        .into_iter()
        .chain(cx.project_roots.iter().map(|(id, base)| (*id, base)))
        .find_map(|(root, base)| path.strip_prefix(base).ok().map(|part| (root, part)));
    let (root, path) =
        selected.ok_or_else(|| DeskError::Denied(tr!("The file is outside the selected vault and this project’s linked folders.", "文件不在已选择的知识库或本课题工程中").into()))?;
    Ok(FileRef {
        root,
        path: RelPath::new(path)?,
    })
}

pub(crate) struct Opened {
    pub document: Document,
    pub jump: Option<LineSpan>,
    pub scan: MarkerScan,
}

pub(crate) fn load(
    roots: &Roots,
    file: FileRef,
    target: Option<(Revision, LineSpan)>,
) -> Result<Opened> {
    let mode = Mode::for_file(&file)?;
    let document = roots.read_text(&file)?;
    if let Some((sha, lines)) = target
        && (document.revision != Some(sha)
            || lines.start == 0
            || lines.end < lines.start
            || document.text.lines().count() < lines.end as usize)
    {
        return Err(DeskError::Conflict(
            tr!("The source version or line range changed. Recheck the original.", "原件版本或行号不符，请重新核对。").into(),
        ));
    }
    Ok(Opened {
        scan: rd_writing::scan_markers(&document.text, mode),
        document,
        jump: target.map(|(_, lines)| lines),
    })
}
