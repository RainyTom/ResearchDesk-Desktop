use crate::Roots;
use crate::paths::{Access, Dir, open_pinned};
use rd_core::{
    Decision, DeskError, Effect, ModelRequest, ProposalId, ReasoningEffort, Result, Revision, RouteSnapshot, Scope, TaskId,
};
use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// In-memory proposals and revocation records. Only the user-facing controller decides them.
pub struct Gate {
    entries: Mutex<VecDeque<Entry>>,
    roots: Option<Roots>,
    capacity: usize,
    ttl: Duration,
}

struct Entry {
    id: ProposalId,
    auth: Arc<Authority>,
    pending: Option<Effect>,
}

// Only the transition from READY can win a race between queue eviction and process start.
const READY: u8 = 0;
const RUNNING: u8 = 1;
const RETIRED: u8 = 2;

pub(crate) struct Authority {
    pub(crate) scope: Scope,
    effort: Option<ReasoningEffort>,
    pub(crate) cancelled: CancellationToken,
    state: AtomicU8,
    roots: Option<Roots>,
    staged: Instant,
    ttl: Duration,
}

/// Owns one approved effect. Neither serializable nor cloneable.
#[must_use]
pub struct Permit {
    pub(crate) auth: Arc<Authority>,
    pub(crate) effect: Effect,
}

// Extra conditions can only veto a frozen disclosure, never change the payload or destination.
type DispatchCheck = Arc<dyn Fn() -> Result<()> + Send + Sync>;

/// Owns exactly one of the requests shown in the disclosure preview.
#[must_use]
pub struct CallPermit {
    auth: Arc<Authority>,
    route: Arc<RouteSnapshot>,
    request: ModelRequest,
    dispatch_check: Option<DispatchCheck>,
    // Only the tickets currently being dispatched own this guard. Redemption or drop releases it.
    source: Option<Arc<(Dir, File)>>,
}

fn expired() -> DeskError {
    DeskError::Denied(rd_core::tr!("Approval expired or already used. Review and confirm again.", "批准已失效或已使用，请重新核对并确认").into())
}

impl Authority {
    pub(crate) fn check_live(&self) -> Result<()> {
        let state = self.state.load(Ordering::Acquire);
        if self.cancelled.is_cancelled()
            || state == RETIRED
            || (state == READY && self.staged.elapsed() >= self.ttl)
        {
            return Err(expired());
        }
        Ok(())
    }

    fn retire_if_unstarted(&self) -> bool {
        let retired = self
            .state
            .compare_exchange(READY, RETIRED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        if retired {
            self.cancelled.cancel();
        }
        retired
    }

    pub(crate) fn start_job(&self) -> Result<()> {
        self.check_live()?;
        match self
            .state
            .compare_exchange(READY, RUNNING, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) | Err(RUNNING) => self.check_live(),
            Err(_) => Err(expired()),
        }
    }

    pub(crate) fn pin_inputs(&self) -> Result<Vec<File>> {
        self.check_live()?;
        let roots = self
            .roots
            .as_ref()
            .ok_or_else(|| DeskError::Denied(rd_core::tr!("Run source not linked. Confirm in the original workspace.", "未绑定运行来源，请在原工作区确认").into()))?;
        self.scope
            .revisions
            .iter()
            .map(|(file, expected)| roots.verified_input(file, *expected))
            .collect()
    }

    pub(crate) fn check(&self, receiver: Option<&Roots>) -> Result<()> {
        self.check_live()?;
        if let Some(actual) = receiver
            && !self
                .roots
                .as_ref()
                .is_some_and(|bound| bound.shares_registry(actual))
        {
            return Err(DeskError::Denied(
                rd_core::tr!("Workspace not linked or changed. Request approval again.", "工作空间未绑定或已切换，请重新申请批准").into(),
            ));
        }
        if !self.scope.revisions.is_empty() {
            let roots = self
                .roots
                .as_ref()
                .ok_or_else(|| DeskError::Denied(rd_core::tr!("Source root not linked. Confirm in the original workspace.", "未绑定来源根目录，请在原工作区确认").into()))?;
            if let Err(error) = roots.check_revisions(&self.scope) {
                self.cancelled.cancel();
                return Err(error);
            }
        }
        self.check_live()
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::with_limits(128, Duration::from_secs(30 * 60))
    }
}

impl Gate {
    /// Bind the live registry used to recheck revisions just before a side effect.
    pub fn with_roots(roots: Roots) -> Self {
        Self {
            roots: Some(roots),
            ..Self::default()
        }
    }

    /// Bind a registry with an explicit queue capacity and approval lifetime.
    pub fn with_roots_and_limits(roots: Roots, capacity: usize, ttl: Duration) -> Self {
        Self {
            roots: Some(roots),
            ..Self::with_limits(capacity, ttl)
        }
    }

    /// Limit pending and unstarted proposals. A zero lifetime or capacity denies all.
    pub fn with_limits(capacity: usize, ttl: Duration) -> Self {
        Self {
            entries: Mutex::default(),
            roots: None,
            capacity,
            ttl,
        }
    }

    /// Freeze the whole proposal. Replacing the same task revokes even its queued calls.
    pub fn stage(&self, scope: Scope, effect: Effect) -> ProposalId {
        self.freeze(scope, effect, None)
    }

    /// Bind a reviewed assistant setting to a disclosure. Other callers never inherit it.
    pub fn stage_with_effort(&self, scope: Scope, effect: Effect, effort: ReasoningEffort) -> ProposalId {
        self.freeze(scope, effect, Some(effort))
    }

    fn freeze(&self, scope: Scope, effect: Effect, effort: Option<ReasoningEffort>) -> ProposalId {
        let id = ProposalId::new();
        let mut entries = self.entries.lock().expect("approval registry poisoned");
        let mut waiting = 0;
        entries.retain(|entry| {
            if entry.pending.is_none() && Arc::strong_count(&entry.auth) == 1 {
                return false;
            }
            if entry.auth.state.load(Ordering::Acquire) == RUNNING {
                return true;
            }
            if entry.auth.scope.task_id == scope.task_id || entry.auth.check_live().is_err() {
                return !entry.auth.retire_if_unstarted();
            }
            waiting += 1;
            true
        });
        if self.capacity == 0 {
            return id;
        }
        if waiting >= self.capacity
            && let Some(i) = entries
                .iter()
                .position(|entry| entry.auth.retire_if_unstarted())
        {
            entries.remove(i);
        }
        entries.push_back(Entry {
            id,
            auth: Arc::new(Authority {
                scope,
                effort,
                roots: self.roots.clone(),
                staged: Instant::now(),
                ttl: self.ttl,
                cancelled: CancellationToken::new(),
                state: AtomicU8::new(READY),
            }),
            pending: Some(effect),
        });
        id
    }

    /// Consume the pending decision once; rejection returns no capability.
    pub fn decide(&self, id: ProposalId, decision: Decision) -> Result<Option<Permit>> {
        let mut entries = self.entries.lock().map_err(|_| expired())?;
        let index = entries
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(expired)?;
        let entry = &mut entries[index];
        let effect = entry.pending.take().ok_or_else(expired)?;
        entry.auth.check_live()?;
        if decision == Decision::Reject {
            entry.auth.cancelled.cancel();
            entries.remove(index);
            return Ok(None);
        }
        if entry.auth.roots.is_none()
            && matches!(effect, Effect::Save(_) | Effect::Materialize(_) | Effect::Open(_) | Effect::NoteTransfer { .. })
        {
            return Err(DeskError::Denied(
                rd_core::tr!("Link a workspace before approving a handoff, save or export.", "未绑定工作区，不允许批准交接、保存或导出").into(),
            ));
        }
        Ok(Some(Permit {
            auth: entry.auth.clone(),
            effect,
        }))
    }

    /// Revoke pending and already-issued work for this task only.
    pub fn cancel(&self, task: TaskId) {
        let mut entries = self.entries.lock().expect("approval registry poisoned");
        entries.retain(|entry| {
            let keep = entry.auth.scope.task_id != task;
            if !keep {
                entry.auth.cancelled.cancel();
            }
            keep
        });
    }

    /// On navigation, retire undecided proposals and unused permits, not running jobs.
    /// The transition competes atomically with `start_job`, including during preflight.
    pub fn revoke_pending(&self) {
        self.entries
            .lock()
            .expect("approval registry poisoned")
            .retain(|entry| !entry.auth.retire_if_unstarted());
    }

    /// Invalidate every outstanding capability, including queued model calls.
    pub fn clear(&self) {
        for entry in self
            .entries
            .lock()
            .expect("approval registry poisoned")
            .drain(..)
        {
            entry.auth.cancelled.cancel();
        }
    }
}

impl Permit {
    /// Reasoning override frozen alongside the approved effect, if this was an assistant request.
    pub fn effort(&self) -> Option<ReasoningEffort> {
        self.auth.effort
    }

    /// Borrow the frozen project, task and source versions.
    pub fn scope(&self) -> &Scope {
        &self.auth.scope
    }

    /// Borrow the exact action approved in the user interface.
    pub fn effect(&self) -> &Effect {
        &self.effect
    }

    /// A worker can abandon queued work on revocation without controlling its parent grant.
    pub fn cancellation_token(&self) -> CancellationToken {
        self.auth.cancelled.child_token()
    }

    /// Consume one disclosure and mint only its enumerated requests, in preview order.
    pub fn into_calls(self) -> Result<Vec<CallPermit>> {
        self.mint_calls(None)
    }

    /// Add a local precondition to every call. It runs at redemption, after provider queueing.
    /// A failed precondition revokes the remaining calls in this disclosure.
    pub fn into_checked_calls(
        self, check: impl Fn() -> Result<()> + Send + Sync + 'static,
    ) -> Result<Vec<CallPermit>> {
        self.mint_calls(Some(Arc::new(check)))
    }

    fn mint_calls(self, dispatch_check: Option<DispatchCheck>) -> Result<Vec<CallPermit>> {
        let Effect::Send(disclosure) = self.effect else {
            return Err(DeskError::Denied(rd_core::tr!("This approval does not allow sending materials.", "这次批准不允许发送材料").into()));
        };
        self.auth.check(None)?;
        if disclosure.requests.is_empty() {
            return Err(DeskError::Invalid(rd_core::tr!("Nothing to send. Select materials again.", "发送清单为空，请重新选择材料").into()));
        }
        let route = Arc::new(disclosure.route);
        Ok(disclosure
            .requests
            .into_iter()
            .map(|request| CallPermit {
                auth: self.auth.clone(),
                route: route.clone(),
                request,
                dispatch_check: dispatch_check.clone(),
                source: None,
            })
            .collect())
    }
}

impl CallPermit {
    /// Preserve the approved setting through queuing and single-use redemption.
    pub fn effort(&self) -> Option<ReasoningEffort> {
        self.auth.effort
    }

    /// Inspect only the frozen destination while waiting for the provider queue.
    pub fn route(&self) -> &RouteSnapshot {
        &self.route
    }

    /// On a blocking worker, pin one local source through redemption of this dispatch group.
    /// Parent folders and bytes stay immutable during preflight, not while awaiting replies.
    pub fn pin_source<'a>(
        path: &Path,
        expected: Revision,
        tickets: impl IntoIterator<Item = &'a mut Self>,
    ) -> Result<()> {
        let mut tickets = tickets.into_iter();
        let first = tickets.next().ok_or_else(expired)?;
        first.auth.check_live()?;
        let checked = open_pinned(path, Access::Material)
            .and_then(|input| Ok((Revision::reader(&input.1)?, input)));
        let pin = match checked {
            Ok((actual, input)) if actual == expected => Arc::new(input),
            _ => return Err(DeskError::Conflict(rd_core::tr!(
                "The source changed or is unavailable. Reopen it and approve the remaining passages again.",
                "原件已变化或无法访问。请重新打开原件并批准余下段落"
            ).into())),
        };
        for ticket in std::iter::once(first).chain(tickets) {
            ticket.auth.check_live()?;
            if ticket.source.is_some() {
                return Err(expired());
            }
            ticket.source = Some(pin.clone());
        }
        Ok(())
    }

    /// Consume at dispatch, rejecting expired consent or changed local material. May block.
    pub fn try_into_parts(self) -> Result<(RouteSnapshot, ModelRequest)> {
        self.auth.check(None)?;
        if let Some(check) = self.dispatch_check {
            if let Err(error) = check() {
                self.auth.cancelled.cancel();
                return Err(error);
            }
            self.auth.check_live()?;
        }
        Ok((Arc::unwrap_or_clone(self.route), self.request))
    }

    /// Redeem after acquiring the provider slot. Keep filesystem and desktop checks off the
    /// async executor and recheck revocation when the blocking worker hands the result back.
    pub async fn redeem(self) -> Result<(RouteSnapshot, ModelRequest)> {
        if self.dispatch_check.is_none() && self.auth.scope.revisions.is_empty() {
            return self.try_into_parts();
        }
        let auth = self.auth.clone();
        let parts = tokio::task::spawn_blocking(move || self.try_into_parts())
            .await.map_err(|_| expired())??;
        auth.check_live()?;
        Ok(parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::Launch;

    #[test]
    fn project_navigation_revokes_only_unstarted_jobs() {
        let gate = Gate::default();
        let launch = Launch {
            exe: std::env::current_exe().unwrap(),
            args: vec!["--list".into()],
            cwd: std::env::temp_dir(),
            env: Default::default(),
            timeout_s: 10,
        };
        let propose = || {
            gate.stage(
                Scope::default(),
                Effect::Build(vec![launch.clone(), launch.clone()]),
            )
        };
        let approve = || gate.decide(propose(), Decision::Approve).unwrap().unwrap();
        let running = approve();
        let other = approve();
        running.auth.start_job().unwrap();
        other.auth.start_job().unwrap();
        let queued = approve();
        let pending = propose();

        gate.revoke_pending();
        gate.revoke_pending();
        assert!(gate.decide(pending, Decision::Approve).is_err());
        assert!(queued.auth.start_job().is_err());
        // The second step of each already-started batch is still authorized.
        running.auth.start_job().unwrap();
        other.auth.start_job().unwrap();
        gate.cancel(running.scope().task_id);
        assert!(running.auth.check_live().is_err());
        other.auth.check_live().unwrap();
        gate.clear();
        assert!(other.auth.check_live().is_err());
    }
}
