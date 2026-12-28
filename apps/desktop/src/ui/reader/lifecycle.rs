//! One visible reader; only an already approved document queue can outlive its view.
use super::*;

impl Panel {
    pub(super) fn bind(&mut self, cx: &mut Desk) {
        let scope = (cx.workspace_id, cx.project_id);
        if self.bound.replace(scope).is_some_and(|previous| previous != scope) {
            self.deactivate(cx);
        }
    }

    pub(super) fn open(&mut self, cx: &mut Desk, open: Open) {
        if let Some(screen) = &mut self.active
            && screen.matches(&open.path, open.expected)
        {
            screen.follow(cx, open);
            return;
        }
        if self.error.is_none() && self.request.as_ref().is_some_and(|r| {
            r.path == open.path && r.expected == open.expected && r.page == open.page && r.boxes == open.boxes
        }) {
            return;
        }
        self.suspend(cx);
        let parked = self.parked.iter().find_map(|(&generation, screen)| {
            screen.matches(&open.path, open.expected).then_some(generation)
        });
        if let Some(mut screen) = parked.and_then(|key| self.parked.remove(&key)) {
            screen.follow(cx, open);
            self.active = Some(screen);
        } else {
            self.request = Some(open);
        }
    }

    /// Navigation hides the view, not a document translation the user already approved.
    pub(crate) fn suspend(&mut self, cx: &mut Desk) {
        self.bind(cx);
        self.leave(cx, true);
    }

    fn leave(&mut self, cx: &mut Desk, suspend: bool) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(job) = self.opening.take() {
            job.cancel.cancel();
        }
        self.request = None;
        self.password = String::new();
        self.error = None;
        let Some(mut screen) = self.active.take() else { return };
        let keep = suspend && screen.busy.as_ref().is_some_and(|a| {
            a.running_document() || (a.translation.is_some_and(|(scope, _)| scope == Extent::Document)
                && a.review.is_none() && !a.job.cancel.is_cancelled()
                && screen.route.as_ref().is_some_and(|r| r.kind == rd_core::ProviderKind::ManagedGguf))
        });
        if !keep {
            screen.stop(cx);
        }
        if let Some(job) = screen.page_job.take() {
            job.cancel.cancel();
        }
        screen.reset_search();
        screen.canvas = None;
        screen.persist(cx);
        if keep {
            screen.pending_translation = None;
            screen.drawer = None;
            screen.link.writes.clear();
            self.parked.insert(screen.link.generation, screen);
        }
    }

    /// Closing a tab revokes that version only, even when another paper is selected.
    pub(crate) fn close_pdf(&mut self, path: &Path, sha: Option<Revision>, cx: &mut Desk) {
        self.bind(cx);
        if self.active.as_ref().is_some_and(|s| s.matches(path, sha))
            || self.request.as_ref().is_some_and(|open| {
                open.path == path && (sha.is_none() || open.expected.is_none() || open.expected == sha)
            })
        {
            if let Some(screen) = &mut self.active {
                screen.close_translation(cx);
            }
            self.leave(cx, false);
        }
        self.parked.retain(|_, screen| {
            if !screen.matches(path, sha) {
                return true;
            }
            screen.close_translation(cx);
            false
        });
    }

    /// On scope change or shutdown revoke all reader work, not just the foreground job.
    pub fn deactivate(&mut self, cx: &mut Desk) {
        self.leave(cx, false);
        for screen in self.parked.values_mut() {
            screen.stop(cx);
        }
        self.parked.clear();
        if let Some((job, _)) = self.index.take() {
            job.cancel.cancel();
        }
        self.queue.clear();
    }

    /// Summarize approved work outside the visible tab, never a page preparation scan.
    pub(crate) fn background_status(&self) -> Option<String> {
        if self.parked.is_empty() {
            return None;
        }
        let mut sum = Passages::default();
        for progress in self.parked.values().filter_map(|s| s.busy.as_ref()?.progress) {
            sum.total += progress.total;
            sum.done += progress.done;
            sum.flagged += progress.flagged;
        }
        Some(trf!("Background translation · {}", "后台翻译 · {}", sum.summary()))
    }

    pub(super) fn check_routes(&mut self, cx: &mut Desk) {
        if self.active.is_none() && self.parked.is_empty() {
            return;
        }
        // Check before consuming queued replies, especially stale page-index notifications.
        let route = resolve(cx).ok();
        if let Some(screen) = &mut self.active {
            screen.update_route(cx, route.as_ref());
        }
        self.parked.retain(|_, screen| {
            screen.update_route(cx, route.as_ref());
            screen.keep_background(cx)
        });
    }
}

impl Screen {
    fn matches(&self, path: &Path, sha: Option<Revision>) -> bool {
        self.book.file.path == path && sha.is_none_or(|sha| sha == self.book.file.doc.sha)
    }

    fn follow(&mut self, cx: &mut Desk, open: Open) {
        if let Some(page) = open.page {
            if (1..=self.book.file.doc.pages).contains(&page) {
                self.goto(cx, page, open.boxes);
                return;
            }
            cx.status(tr!("The source page is outside this PDF.", "出处页码超出原件范围"));
        }
        if self.canvas.is_none() && self.page_job.is_none() {
            self.load(cx, true);
        }
    }

    fn close_translation(&mut self, cx: &mut Desk) {
        if self.busy.as_ref().is_some_and(|a| a.progress.is_some()) {
            self.interrupted(cx, DeskError::Cancelled);
            cx.status(format!("{} · {}", self.notice, self.title));
        }
    }

    pub(super) fn keep_background(&self, cx: &mut Desk) -> bool {
        if self.busy.is_some() {
            return true;
        }
        // The worker publishes each row after its durable put, then sends the terminal event.
        cx.status(format!("{} · {}", self.notice, self.title));
        false
    }
}
