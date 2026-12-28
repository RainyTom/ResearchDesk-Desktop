//! A late preparation cannot renew itself. A queued directory write and cancellation race once.
use rd_core::{DeskError, Effect, ProposalId, Result, Scope, TaskId};
use rd_platform::{Gate, Permit};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

/// Tracks the single worker result currently requested by the user, not every in-flight worker.
#[derive(Default)]
pub struct Preparation(Option<TaskId>);
impl Preparation {
    /// Supersede any older request, including its undelivered result.
    pub fn start(&mut self, task: TaskId) {
        self.0 = Some(task);
    }
    /// Invalidate a pending response without accepting it.
    pub fn cancel(&mut self) {
        self.0 = None;
    }
    /// Whether a requested result is still outstanding.
    pub fn pending(&self) -> bool {
        self.0.is_some()
    }
    /// Claim the matching result only once; stale messages cannot clear a newer request.
    pub fn finish(&mut self, task: TaskId) -> bool {
        self.0.take_if(|current| *current == task).is_some()
    }
    /// Stage the exact preview only if both the worker and the live request agree on the task.
    pub fn stage(
        &mut self,
        gate: &Gate,
        worker: TaskId,
        scope: &Scope,
        effect: &Effect,
    ) -> Option<ProposalId> {
        (worker == scope.task_id && self.finish(worker))
            .then(|| gate.stage(scope.clone(), effect.clone()))
    }
}

/// The worker owns the only permit. It cannot claim it after cancellation or UI teardown.
pub struct DirectoryCommit {
    permit: Permit,
    queued: Arc<AtomicBool>,
}
/// A cancellation handle that becomes inactive atomically when the worker starts committing.
pub struct CommitControl(Arc<AtomicBool>);
impl DirectoryCommit {
    /// Hand the permit to a worker and retain only the cancellation handle in the UI.
    pub fn queue(permit: Permit) -> (Self, CommitControl) {
        let queued = Arc::new(AtomicBool::new(true));
        (
            Self {
                permit,
                queued: queued.clone(),
            },
            CommitControl(queued),
        )
    }
    /// Claim immediately before invoking the platform writer. Cancellation consumes the ticket.
    pub fn begin(self) -> Result<Permit> {
        if !self.queued.swap(false, Ordering::AcqRel) {
            return Err(DeskError::Cancelled);
        }
        if !matches!(self.permit.effect(), Effect::Materialize(_)) {
            return Err(DeskError::Denied(
                rd_core::tr!("No permission to write to this folder.", "无目录写入许可").into(),
            ));
        }
        Ok(self.permit)
    }
}
impl CommitControl {
    /// True only until the worker claims the ticket or the user cancels.
    pub fn queued(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    /// Return true only when this action prevented the write from starting.
    pub fn cancel(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}
impl Drop for CommitControl {
    fn drop(&mut self) {
        self.cancel();
    }
}
