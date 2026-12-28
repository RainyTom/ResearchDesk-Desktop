//! One FIFO across remounts. A request owns the Store lease only until its reply is ready.
use super::*;
use tokio::sync::{mpsc, oneshot};

const CAPACITY: usize = 16;

struct Request {
    store: Store,
    ctx: egui::Context,
    owner: Owner,
    change: Change,
    reply: oneshot::Sender<Result<Ledger>>,
}

pub(super) struct Pending {
    owner: Owner,
    loading: bool,
    reply: oneshot::Receiver<Result<Ledger>>,
}

pub(super) struct Worker(mpsc::Sender<Request>);

impl Worker {
    fn start(runtime: &tokio::runtime::Handle) -> Self {
        let (tx, mut rx) = mpsc::channel::<Request>(CAPACITY);
        runtime.spawn_blocking(move || {
            while let Some(Request {
                store,
                ctx,
                owner,
                change,
                reply,
            }) = rx.blocking_recv()
            {
                if matches!(change, Change::Load) && reply.is_closed() {
                    continue;
                }
                let result = Ledger::update(&store, owner, &change);
                drop(store);
                if reply.send(result).is_ok() {
                    ctx.request_repaint();
                }
            }
        });
        Self(tx)
    }
}

impl Desk {
    pub(super) fn queue_discussion(&mut self, ctx: &egui::Context, owner: Owner, change: Change) {
        let shelf = &mut self.discussions;
        let loading = matches!(change, Change::Load);
        let (reply, rx) = oneshot::channel();
        let worker = shelf
            .worker
            .get_or_insert_with(|| Worker::start(&self.runtime));
        let request = Request {
            store: self.store.clone(),
            ctx: ctx.clone(),
            owner,
            change,
            reply,
        };
        if shelf.pending.len() >= CAPACITY || worker.0.try_send(request).is_err() {
            if worker.0.is_closed() {
                shelf.worker = None;
            }
            *shelf.slot(owner) = None;
            self.status(tr!(
                "The discussion queue is busy. Try again.",
                "对话关联队列繁忙，请重试。"
            ));
            return;
        }
        shelf.pending.push_back(Pending {
            owner,
            loading,
            reply: rx,
        });
    }

    /// Consume completed I/O even after the reader pane closes. Never install another scope's rows.
    pub(crate) fn poll_discussions(&mut self) {
        let shelf = &mut self.discussions;
        if shelf.project.is_none() && shelf.library.is_none() && shelf.pending.is_empty() {
            return;
        }
        let owner = Owner::of(self);
        let shelf = &mut self.discussions;
        if shelf
            .project
            .as_ref()
            .is_some_and(|cache| cache.owner != owner)
        {
            shelf.project = None;
        }
        if shelf
            .library
            .as_ref()
            .is_some_and(|cache| cache.owner != owner.library())
        {
            shelf.library = None;
        }
        let mut failed = false;
        while let Some(job) = shelf.pending.front_mut() {
            let result = match job.reply.try_recv() {
                Ok(result) => result.ok(),
                Err(oneshot::error::TryRecvError::Empty) => break,
                Err(oneshot::error::TryRecvError::Closed) => {
                    shelf.worker = None;
                    None
                }
            };
            let Some(job) = shelf.pending.pop_front() else {
                break;
            };
            // Report failed writes even after a switch, without disclosing the old scope.
            let current = job.owner == owner || job.owner == owner.library();
            failed |= result.is_none() && (!job.loading || current);
            if !current {
                continue;
            }
            // A later queued mutation already has an optimistic projection in the UI. Its
            // receipt includes all earlier committed changes, even if one of them failed.
            let owner = job.owner;
            if shelf.pending.iter().any(|job| job.owner == owner) {
                continue;
            }
            let slot = shelf.slot(owner);
            *slot = match result {
                Some(ledger)
                    if slot
                        .as_ref()
                        .is_some_and(|cache| cache.ledger.0 == ledger.0) =>
                {
                    continue;
                }
                Some(ledger) => Some(Cache::new(owner, ledger)),
                None if job.loading => Some(Cache::new(owner, Ledger::default())),
                None => None,
            };
        }
        if failed {
            self.status(tr!(
                "Could not read or save discussion links. Reopen this project to retry. The sources and original answers are unchanged.",
                "无法读取或保存对话关联，请重新打开当前课题后重试。原文和原回答未改动。"
            ));
        }
    }
}
