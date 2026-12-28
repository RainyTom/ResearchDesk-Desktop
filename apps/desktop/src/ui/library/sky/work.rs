//! One cancellable reader per catalog snapshot. A replaced job loses its delivery channel.
use super::*;
use crate::flow::library::{bibliography::Reference, reference_scan};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub(super) struct Job<T> {
    reply: oneshot::Receiver<rd_core::Result<T>>,
    stop: CancellationToken,
}
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
impl<T: Send + 'static> Job<T> {
    pub(super) fn start(
        cx: &Desk,
        ctx: &Context,
        work: impl FnOnce(&CancellationToken) -> rd_core::Result<T> + Send + 'static,
    ) -> Self {
        let (tx, reply) = oneshot::channel();
        let stop = CancellationToken::new();
        let token = stop.clone();
        let ctx = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            if !token.is_cancelled() && tx.send(work(&token)).is_ok() {
                ctx.request_repaint();
            }
        });
        Self { reply, stop }
    }
    pub(super) fn take(&mut self) -> Option<rd_core::Result<T>> {
        match self.reply.try_recv() {
            Ok(result) => Some(result),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => {
                Some(Err(rd_core::DeskError::Unavailable(
                    tr!(
                        "The graph could not be prepared. Refresh the library.",
                        "关系图未能生成，请刷新文献库。"
                    )
                    .into(),
                )))
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Bibliography {
    pub rows: Arc<Vec<Reference>>,
    read: Option<Job<Vec<Reference>>>,
    started: bool,
    changed: Option<Instant>,
    pub error: Option<String>,
}
impl Bibliography {
    pub(super) fn dirty(&mut self, ctx: &Context) {
        // Coalesce the per-page index stream. Never scan on chat or table-only workspaces.
        if self.started {
            let delay = Duration::from_millis(480);
            self.changed = Some(Instant::now() + delay);
            ctx.request_repaint_after(delay);
        }
    }
    pub(super) fn pending(&self) -> bool {
        self.read.is_some() || self.changed.is_some()
    }
    pub(super) fn update(&mut self, cx: &Desk, ctx: &Context, book: &Arc<Catalog>) {
        if let Some(result) = self.read.as_mut().and_then(Job::take) {
            self.read = None;
            match result {
                Ok(rows) => {
                    if rows != *self.rows {
                        self.rows = Arc::new(rows);
                    }
                    self.error = None;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if self.read.is_some() || self.started && self.changed.is_none() {
            return;
        }
        if let Some(wait) = self
            .changed
            .and_then(|due| due.checked_duration_since(Instant::now()))
        {
            ctx.request_repaint_after(wait);
            return;
        }
        self.started = true;
        self.changed = None;
        if book.papers.len() < 2 || !book.papers.iter().any(|p| p.meta.sha.is_some()) {
            return;
        }
        self.read = Some(Job::start(cx, ctx, reference_scan(cx, book.clone())));
    }
}
