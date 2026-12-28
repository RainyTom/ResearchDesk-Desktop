//! A paper owns one claim from preflight through its last paragraph. Only the supervisor
//! owns the process transition lock; it never holds a claim on its own lifetime.
use super::{Engine, blocking};
use rd_core::{Decision, DeskError, Effect, ProjectId, ProviderId, ProviderKind, Purpose, Result,
    RouteSnapshot, Scope, TaskId, tr};
use rd_models::{PendingStart, Registry};
use rd_platform::{Gate, InferenceDevice, Permit};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard, OnceCell, watch};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Demand {
    // One transition spans preparation, startup, service and the final process wait. Manual
    // launches use the same lock but release it once the general-purpose session is ready.
    turn: Arc<AsyncMutex<()>>,
    current: Mutex<Option<Current>>,
    pub(super) closed: CancellationToken,
}

struct Current {
    profile: RouteSnapshot,
    flight: Weak<Flight>,
    stop: CancellationToken,
    issued: bool,
}

// Only waiting papers and returned leases hold strong references. Dropping even an aborted
// acquisition therefore participates in the same last-user decision as normal completion.
struct Flight {
    stop: CancellationToken,
    ready: OnceCell<watch::Receiver<Option<Result<()>>>>,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// One paper's use of an authenticated managed session. Dropping also requests release.
#[must_use]
pub(crate) struct TranslationLease {
    route: RouteSnapshot,
    flight: Arc<Flight>,
}

impl TranslationLease {
    /// The actual authenticated route for the paper's disclosure, never the cache profile.
    pub(crate) fn route(&self) -> &RouteSnapshot {
        &self.route
    }

    /// The last paper waits for the supervisor to finish stopping the owned job.
    pub(crate) async fn release(self) {
        if let Some(mut flight) = Arc::into_inner(self.flight) {
            flight.stop.cancel();
            let status = flight.ready.get_mut().expect("lease follows startup");
            // The supervisor is the only sender and drops it after releasing the process.
            while status.changed().await.is_ok() {}
        }
    }
}

fn busy() -> DeskError {
    DeskError::Conflict(tr!(
        "A local model is in use. Wait for current tasks to finish or stop the general model in Models & API.",
        "本地模型正在使用中。请等待当前任务完成，或在“模型与 API”中停用通用模型。"
    ).into())
}

fn changed() -> DeskError {
    DeskError::Conflict(tr!(
        "The selected translator changed. Start translation again.",
        "翻译模型已变更，请重新开始翻译。"
    ).into())
}

impl Engine {
    /// The global paper profile, including stopped GGUFs. No file, credential or network I/O.
    pub(crate) fn translation_profile(&self) -> Result<RouteSnapshot> {
        let registry = self.registry();
        if let Some(pick) = registry.assigned(Purpose::Translate, None) {
            let provider = registry.provider(pick.provider_id)?;
            if let Some(weights) = &provider.weights {
                let profile = RouteSnapshot {
                    provider_id: provider.id,
                    kind: ProviderKind::ManagedGguf,
                    base_url: String::new(),
                    revision: provider.revision,
                    model_id: pick.model_id.clone(),
                    weights: Some(weights.sha),
                    workspace: None,
                };
                registry.check(&profile)?;
                return Ok(profile);
            }
        }
        registry.resolve(Purpose::Translate, ProjectId(uuid::Uuid::nil()), None)
    }

    fn check_profile(&self, profile: &RouteSnapshot) -> Result<()> {
        let registry = self.registry();
        if !profile.base_url.is_empty() || registry.check(profile).is_err()
            || !registry.assigned(Purpose::Translate, None).is_some_and(|pick| {
                pick.provider_id == profile.provider_id && pick.model_id == profile.model_id
            })
        {
            return Err(changed());
        }
        Ok(())
    }

    // Linearize registry publication with both registration and the first lease. An edit
    // cancels unissued startup even if the old selection is restored before it finishes.
    pub(super) fn install(&self, registry: Registry) {
        let current = self.0.demand.current.lock().expect("translation demand lock");
        self.0.gateway.install(registry);
        if let Some(current) = current.as_ref()
            && !current.issued && !current.stop.is_cancelled()
            && self.check_profile(&current.profile).is_err()
        {
            current.stop.cancel();
        }
    }

    fn claim_translation(&self, profile: &RouteSnapshot) -> Result<Arc<Flight>> {
        let demand = &self.0.demand;
        let mut current = demand.current.lock().expect("translation demand lock");
        if demand.closed.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        if profile.kind != ProviderKind::ManagedGguf {
            return Err(DeskError::Denied(tr!(
                "External translation requires a separate disclosure.", "外部服务翻译需要单独确认发送范围。"
            ).into()));
        }
        self.check_profile(profile)?;
        if let Some(prior) = current.as_ref() && !prior.stop.is_cancelled() {
            if prior.profile != *profile {
                return Err(busy());
            }
            if let Some(flight) = prior.flight.upgrade() {
                return Ok(flight);
            }
        }
        let flight = Arc::new(Flight {
            stop: demand.closed.child_token(),
            ready: OnceCell::new(),
        });
        *current = Some(Current {
            profile: profile.clone(),
            flight: Arc::downgrade(&flight),
            stop: flight.stop.clone(),
            issued: false,
        });
        Ok(flight)
    }

    /// Called only for uncached work requested by Translate. Cancelling a waiter cannot
    /// cancel work still needed by a second paper, including during GGUF verification.
    pub(crate) async fn acquire_translation(
        &self,
        profile: &RouteSnapshot,
        gate: &Gate,
        scope: Scope,
        cancel: CancellationToken,
    ) -> Result<super::TranslationLease> {
        let flight = self.claim_translation(profile)?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DeskError::Cancelled),
            _ = flight.stop.cancelled() => return Err(DeskError::Cancelled),
            result = self.await_start(&flight, profile, gate, scope) => result?,
        }
        let mut current = self.0.demand.current.lock().expect("translation demand lock");
        if cancel.is_cancelled() || flight.stop.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        self.check_profile(profile)?;
        let route = self.resolve(Purpose::Translate, ProjectId(uuid::Uuid::nil()), None)?;
        current.as_mut().expect("live translation claim").issued = true;
        Ok(TranslationLease { route, flight })
    }

    async fn await_start(&self, flight: &Flight, profile: &RouteSnapshot, gate: &Gate, scope: Scope) -> Result<()> {
        let mut status = flight.ready.get_or_init(|| async {
            let turn = self.0.demand.turn.clone().lock_owned().await;
            let (sender, receiver) = watch::channel(None);
            // The gate is borrowed only until the exact command has been frozen. No
            // caller's cancellation token or strong flight reference enters the worker.
            match self.prepare_translation(profile, gate, scope, &flight.stop).await {
                Err(error) => { sender.send_replace(Some(Err(error))); }
                Ok(launch) => {
                    let gateway = self.0.gateway.clone();
                    let id = profile.provider_id;
                    let stop = flight.stop.clone();
                    tokio::spawn(async move {
                        let _turn = turn;
                        let mut activity = gateway.activity();
                        let owned = launch.is_some();
                        if let Some((pending, permit)) = launch
                            && let Err(error) = gateway.start(pending, permit, stop.clone()).await
                        {
                            sender.send_replace(Some(Err(error)));
                            return;
                        }
                        sender.send_replace(Some(Ok(())));
                        tokio::select! {
                            _ = stop.cancelled() => (),
                            _ = activity.wait_for(Option::is_none) => {
                                stop.cancel();
                                return;
                            }
                        }
                        if owned {
                            let _ = gateway.stop(id).await;
                        }
                    });
                }
            }
            receiver
        }).await.clone();
        let ready = status.wait_for(Option::is_some).await.map_err(|_| DeskError::Cancelled)?;
        match ready.as_ref().expect("startup result") {
            Ok(()) => Ok(()),
            Err(DeskError::Cancelled) => Err(DeskError::Cancelled),
            Err(DeskError::Conflict(reason)) => Err(DeskError::Conflict(reason.clone())),
            Err(DeskError::Denied(reason)) => Err(DeskError::Denied(reason.clone())),
            Err(DeskError::Unavailable(reason)) => Err(DeskError::Unavailable(reason.clone())),
            Err(error) => Err(DeskError::Unavailable(error.to_string())),
        }
    }

    async fn prepare_translation(
        &self,
        profile: &RouteSnapshot,
        gate: &Gate,
        mut scope: Scope,
        stop: &CancellationToken,
    ) -> Result<Option<(PendingStart, Permit)>> {
        self.check_profile(profile)?;
        if let Some(active) = self.active() {
            // A manually enabled general model stays owned by its original user action.
            if active.provider_id != profile.provider_id || Some(active.sha) != profile.weights {
                return Err(busy());
            }
            return Ok(None);
        }
        let engine = self.clone();
        let id = profile.provider_id;
        let pending = blocking(move || engine.prepare_local(id)).await?;
        if stop.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        self.check_profile(profile)?;
        // The process and paper must never replace one another's grants in Gate.
        scope.task_id = TaskId::new();
        let proposal = gate.stage(scope, Effect::Run(pending.launch().clone()));
        let permit = gate.decide(proposal, Decision::Approve)?.ok_or(DeskError::Cancelled)?;
        Ok(Some((pending, permit)))
    }

    pub(super) fn prepare_local(&self, id: ProviderId) -> Result<PendingStart> {
        let device = if self.cpu_only() { InferenceDevice::CpuOnly } else { InferenceDevice::PreferGpu };
        self.0.gateway.prepare(id, device, self.parallelism())
    }

    pub(super) fn check_general(&self, id: ProviderId) -> Result<()> {
        if self.0.demand.closed.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        let registry = self.registry();
        let provider = registry.provider(id)?;
        if provider.kind != ProviderKind::ManagedGguf || provider.translation_only
            || !provider.allows(Purpose::Research, &provider.models[0])
        {
            return Err(DeskError::Denied(tr!(
                "Only a model shared with other AI roles can be started here.", "此处只能启用已允许用于其他 AI 用途的模型。"
            ).into()));
        }
        Ok(())
    }

    pub(super) fn guard_general_edit(&self, id: ProviderId) -> Result<MutexGuard<'_, ()>> {
        let turn = self.0.demand.turn.try_lock().map_err(|_| busy())?;
        if self.active().is_some_and(|active| active.provider_id == id) {
            return Err(busy());
        }
        Ok(turn)
    }

    pub(super) async fn start_general(&self, pending: PendingStart, permit: Permit, cancel: CancellationToken) -> Result<()> {
        let _turn = self.0.demand.turn.try_lock().map_err(|_| busy())?;
        let id = pending.provider_id();
        self.check_general(id)?;
        let stop = cancel.child_token();
        let startup = self.0.gateway.start(pending, permit, stop.clone());
        tokio::pin!(startup);
        tokio::select! {
            biased;
            _ = self.0.demand.closed.cancelled() => {
                stop.cancel();
                startup.await?;
            }
            result = &mut startup => result?,
        }
        if cancel.is_cancelled() || self.0.demand.closed.is_cancelled() {
            self.0.gateway.stop(id).await?;
            return Err(DeskError::Cancelled);
        }
        Ok(())
    }

    /// Translation holds the transition lock even when borrowing a general model.
    pub(crate) fn can_stop_general(&self, id: ProviderId) -> bool {
        let Ok(_turn) = self.0.demand.turn.try_lock() else { return false };
        !self.0.demand.closed.is_cancelled() && self.active().is_some_and(|a| a.provider_id == id)
    }

    pub(super) async fn stop_general(&self, id: ProviderId) -> Result<()> {
        let _turn = self.0.demand.turn.try_lock().map_err(|_| busy())?;
        self.0.gateway.stop(id).await
    }

    /// Permanently close this engine, interrupt startup and managed calls, and join the
    /// last owner. Only an explicitly enabled general session can remain after that join.
    pub(crate) async fn shutdown_translation(&self) {
        self.0.demand.closed.cancel();
        let _turn = self.0.demand.turn.lock().await;
        if let Some(active) = self.active() {
            let _ = self.0.gateway.stop(active.provider_id).await;
        }
    }
}
