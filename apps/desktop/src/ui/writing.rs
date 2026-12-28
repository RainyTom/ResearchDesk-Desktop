//! Manuscript assets are references to external files. Only pre-existing drafts are recoverable.
mod inspector;
mod view;
#[cfg(test)]
mod tests;

use crate::{
    desk::{Desk, Intent},
    flow::writing::{self as flow, Draft, Job, Location, Opened, Session},
};
use egui::Context;
use rd_core::*;
use rd_writing::Mode;

struct OpenRequest {
    file: FileRef,
    target: Option<(Revision, LineSpan)>,
    expected: Option<Revision>,
}

#[derive(Default)]
pub struct Panel {
    key: String,
    binding: Option<(WorkspaceId, ProjectId)>,
    session: Session,
    overleaf: crate::ui::extensions::overleaf::Overleaf,
    drafts: Vec<Draft>,
    active: Option<Opened>,
    request: Option<OpenRequest>,
    loading: Option<Job<Opened>>,
    needs_restore: bool,
    restoring: Option<Job<flow::Owners>>,
    owners: flow::Owners,
    rebinding: Option<Job<Location>>,
    local_lines: Option<Location>,
    error: String,
    show_evidence: bool,
    evidence_search: String,
}

impl Panel {
    pub(crate) fn needs_inspector(&self, cx: &Desk) -> bool {
        self.current(cx) && (self.session.book().is_some() || !cx.evidence.is_empty()
            || self.local_lines.is_some() || self.rebinding.is_some())
    }

    fn current(&self, cx: &Desk) -> bool {
        cx.has_project() && self.binding == Some((cx.workspace_id, cx.project_id))
    }

    fn fail(&mut self, cx: &mut Desk, error: DeskError) {
        self.error = error.to_string();
        cx.status(self.error.clone());
    }

    fn persist(&mut self, cx: &mut Desk) {
        if self.current(cx) && let Err(err) = self.session.persist(&cx.store, &self.key) {
            self.fail(cx, err);
        }
    }

    fn reload(&mut self, cx: &mut Desk) {
        *self = Self::default();
        if !cx.has_project() {
            return;
        }
        self.key = cx.key();
        // Never flush an empty replacement over a failed read or a different project's drafts.
        match Session::drafts(&cx.store, &self.key) {
            Ok(drafts) => self.drafts = drafts,
            Err(error) => {
                self.fail(cx, error);
                return;
            }
        }
        match Session::load(&cx.store, &self.key) {
            Ok(session) => self.session = session,
            Err(error) => {
                self.fail(cx, error);
                return;
            }
        }
        self.binding = Some((cx.workspace_id, cx.project_id));
        self.needs_restore = true;
        if let Some(file) = self.session.active.clone() {
            self.schedule_open(file, None, None);
        }
    }

    fn schedule_open(&mut self, file: FileRef, target: Option<(Revision, LineSpan)>, expected: Option<Revision>) {
        self.active = None;
        self.rebinding = None;
        self.local_lines = None;
        self.loading = None;
        self.request = Some(OpenRequest { file, target, expected });
        self.error.clear();
    }

    fn opened(&mut self, cx: &mut Desk, opened: Opened) -> Result<()> {
        self.active = None;
        let file = &opened.document.file;
        if flow::allowed_path(cx, file)? == Mode::Markdown {
            flow::markdown_owner(&opened.document.text, &cx.project_name)?;
        }
        self.session.activate(file, cx.project_id)?;
        self.active = Some(opened);
        self.persist(cx);
        Ok(())
    }

    /// The newest index event supersedes an ordinary read, never a jump to a pinned source.
    pub(crate) fn refresh_chapter(&mut self, cx: &Desk, indexed: impl FnOnce(&FileRef) -> Option<Revision>) {
        if !self.current(cx) { return; }
        let (file, known) = if let Some(request) = &self.request {
            if request.target.is_some() || (request.expected.is_none() && self.loading.is_none()) { return; }
            (&request.file, request.expected)
        } else if let Some(active) = &self.active {
            (&active.document.file, active.document.revision)
        } else {
            return;
        };
        if file.root == cx.vault_id && let Some(sha) = indexed(file) && Some(sha) != known {
            self.schedule_open(file.clone(), None, Some(sha));
        }
    }

    /// A local legacy link is never permission to override a different project in live YAML.
    pub fn allows_chapter(&self, cx: &Desk, file: &FileRef) -> bool {
        if !self.current(cx) || !matches!(flow::allowed_path(cx, file), Ok(Mode::Markdown)) {
            return false;
        }
        let selected = self.session.books.iter().any(|book| {
            book.manuscript.project_id == cx.project_id && book.manuscript.chapters.contains(file)
        });
        match cx.roots.read_text(file) {
            Ok(disk) => flow::markdown_owner(&disk.text, &cx.project_name)
                .is_ok_and(|direct| direct || selected),
            Err(DeskError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                self.draft(file).is_some_and(|draft| draft.original.revision.is_none()
                    && flow::markdown_owner(&draft.text, &cx.project_name).is_ok_and(|direct| direct || selected))
            }
            Err(_) => false,
        }
    }

    fn draft(&self, file: &FileRef) -> Option<&Draft> {
        self.drafts.iter().find(|draft| &draft.original.file == file)
    }

    /// The shell uses this both for close prompts and to block a handoff of a dirty file.
    pub fn pending_edit(&self, file: Option<&FileRef>) -> Option<Change> {
        let draft = match file {
            Some(file) => self.draft(file),
            None => self.session.active.as_ref().and_then(|file| self.draft(file)).or_else(|| self.drafts.first()),
        }?;
        Some(draft.original.change(&draft.text))
    }

    fn retire(&mut self, file: &FileRef, cx: &mut Desk, discard: bool) {
        let Some(index) = self.drafts.iter().position(|d| &d.original.file == file) else { return };
        let draft = self.drafts.remove(index);
        if let Err(error) = Session::save_drafts(&cx.store, &self.key, &self.drafts) {
            self.drafts.insert(index, draft);
            self.fail(cx, error);
        } else if discard && draft.original.revision.is_none() {
            self.session.unlink(file);
            if self.active.as_ref().is_some_and(|a| &a.document.file == file) {
                self.active = None;
            }
            self.persist(cx);
        }
    }

    /// Called only after the user selects discard for this exact file in the shell.
    pub fn discard_file(&mut self, file: &FileRef, cx: &mut Desk) {
        if self.current(cx) { self.retire(file, cx, true); }
    }

    fn propose(&self, cx: &mut Desk, file: &FileRef) -> Result<()> {
        let draft = self.draft(file).ok_or_else(|| DeskError::Missing(
            tr!("No draft to recover.", "没有待恢复的草稿。").into()))?;
        if flow::allowed_path(cx, file)? == Mode::Markdown {
            flow::markdown_owner(&draft.text, &cx.project_name)?;
            if !self.allows_chapter(cx, file) {
                return Err(DeskError::Denied(tr!("Check project ownership first.", "请先核对稿件的课题归属。").into()));
            }
        }
        cx.emit(Intent::Propose(draft.original.change(&draft.text)));
        Ok(())
    }

    fn clean(&self, cx: &Desk) -> Result<&Opened> {
        self.active.as_ref().filter(|item| self.current(cx) && self.draft(&item.document.file).is_none())
            .ok_or_else(|| DeskError::Conflict(tr!("Refresh the file or recover its draft first.", "请先刷新文件或处理旧草稿。").into()))
    }

    fn handoff(&self, cx: &mut Desk) -> Result<()> {
        let opened = self.clean(cx)?;
        flow::handoff(cx, opened)
    }

    fn support(&self, cx: &Desk) -> Result<Evidence> {
        flow::support(cx, self.clean(cx)?)
    }

    /// Format for the current external manuscript; never create or mutate a local draft.
    pub(crate) fn clipboard_text(&self, cx: &Desk, msg: &Intent) -> Result<String> {
        if !self.current(cx) {
            return Err(DeskError::Denied(tr!("Select a project first.", "请先选择课题。").into()));
        }
        let mode = self.session.book().map_or(Mode::Markdown, |b| b.manuscript.mode);
        flow::clipboard_text(cx, msg, &self.owners, mode)
    }

    pub fn receive(&mut self, msg: Intent, cx: &mut Desk) {
        match msg {
            Intent::Changed => self.reload(cx),
            _ if !self.current(cx) => return,
            Intent::OpenFile(file) => self.schedule_open(file, None, None),
            Intent::JumpText { file, lines, sha } => self.schedule_open(file, Some((sha, lines)), None),
            Intent::Save => {
                if let Some(opened) = &self.active
                    && let Err(err) = self.propose(cx, &opened.document.file) { self.fail(cx, err); }
            }
            Intent::Saved(doc) => {
                if let Some(draft) = self.draft(&doc.file)
                    && doc.revision == Some(Revision::of(draft.original.change(&draft.text).after.as_bytes()))
                {
                    self.retire(&doc.file, cx, false);
                }
                if self.request.as_ref().map(|r| &r.file).or(self.session.active.as_ref()) == Some(&doc.file) {
                    self.schedule_open(doc.file, None, doc.revision);
                }
            }
            _ => {}
        }
    }

    pub fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        if !self.current(cx) || !cx.project_roots_ready { return; }
        if self.needs_restore {
            self.needs_restore = false;
            self.restoring = Some(flow::restore(cx, ctx));
        }
        if let Some(result) = Job::poll(&mut self.restoring, cx) {
            match result {
                Ok(owners) => self.owners = owners,
                Err(err) => self.fail(cx, err),
            }
        }
        if self.loading.is_none() && let Some(request) = &self.request {
            if let Err(err) = flow::allowed_path(cx, &request.file) {
                self.request = None;
                self.fail(cx, err);
            } else {
                let roots = cx.roots.clone();
                let file = request.file.clone();
                let target = request.target;
                self.loading = Some(Job::blocking(cx, ctx, move || flow::load(&roots, file, target)));
            }
        }
        if let Some(reply) = Job::poll(&mut self.loading, cx) {
            let expected = self.request.take().and_then(|r| r.expected);
            let result = reply.and_then(|opened| {
                if expected.is_some() && expected != opened.document.revision {
                    return Err(DeskError::Conflict(tr!("File changed again. Refresh to check it.", "文件再次变更，请刷新核对。").into()));
                }
                self.opened(cx, opened)
            });
            if let Err(err) = result { self.fail(cx, err); }
        }
        if let Some(reply) = Job::poll(&mut self.rebinding, cx) {
            match reply {
                Ok(location) => self.bound(cx, location),
                Err(err) => self.fail(cx, err),
            }
        }
    }
}
