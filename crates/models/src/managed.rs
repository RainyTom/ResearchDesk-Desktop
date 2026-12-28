//! One live, authenticated llama.cpp session. The platform exclusively owns process creation.
use crate::{
    Gateway,
    client::{headers, network, parse_models, response_json},
};
use rd_core::{DeskError, Launch, ModelReply, ProviderId, ProviderKind, Result, Revision, RouteSnapshot};
use rd_platform::{CallPermit, InferenceDevice, ManagedChild, ManagedLaunch, Permit};
use reqwest::{Client, StatusCode};
use std::sync::Arc;
use tokio::sync::{RwLock, Semaphore, SemaphorePermit, watch};
use tokio::time::{Duration, sleep, timeout};
use tokio_util::sync::CancellationToken;

/// Public session identity; the API token and process handle stay with the platform child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveModel {
    pub provider_id: ProviderId,
    pub sha: Revision,
    pub base_url: String,
}

/// Reserved socket and verified command awaiting a user decision. Dropping releases the port.
pub struct PendingStart {
    launch: ManagedLaunch,
    info: ActiveModel,
    revision: u64,
    slots: u8,
}

impl PendingStart {
    /// Provider bound to this reservation, independent of the UI's current selection.
    pub fn provider_id(&self) -> ProviderId {
        self.info.provider_id
    }

    /// Exact argv, working directory and public environment for the approval dialog.
    pub fn launch(&self) -> &Launch {
        self.launch.launch()
    }
}

struct Session {
    child: ManagedChild,
    queue: DispatchQueue,
}

struct DispatchQueue {
    model: ActiveModel,
    slots: Semaphore,
}

impl DispatchQueue {
    fn new(model: ActiveModel, slots: u8) -> Self {
        Self {
            model,
            slots: Semaphore::new(usize::from(slots)),
        }
    }

    async fn enter(&self, route: &RouteSnapshot) -> Result<SemaphorePermit<'_>> {
        if route.provider_id != self.model.provider_id
            || Some(self.model.sha) != route.weights
            || route.base_url != self.model.base_url
        {
            return Err(unavailable());
        }
        Ok(self.slots.acquire().await.expect("session queue is never closed"))
    }
}

pub(crate) struct Managed {
    // The read lock pins the session through queuing and reply. A writer drains prior calls
    // and blocks new readers until stop/start has finished switching the session.
    current: RwLock<Option<Session>>,
    published: watch::Sender<Option<ActiveModel>>,
}

impl Default for Managed {
    fn default() -> Self {
        Self {
            current: RwLock::new(None),
            published: watch::channel(None).0,
        }
    }
}

const LOCAL: ProviderKind = ProviderKind::ManagedGguf;

// Only status classes belong in diagnostics; the request and response bodies are private.
#[derive(Clone, Copy)]
enum Health {
    Waiting,
    Connecting(Option<std::io::ErrorKind>),
    TimedOut,
    Loading,
    Authenticating,
}

impl Health {
    fn connection(error: &reqwest::Error) -> Self {
        use std::error::Error;
        let mut cause = error.source();
        while let Some(source) = cause {
            if let Some(io) = source.downcast_ref::<std::io::Error>() {
                return Self::Connecting(Some(io.kind()));
            }
            cause = source.source();
        }
        Self::Connecting(None)
    }

    fn describe(self) -> String {
        match self {
            Self::Waiting => rd_core::tr!("Waiting for /health", "尚未收到 /health 响应").into(),
            Self::Connecting(Some(kind)) => rd_core::trf!("/health connection error ({kind:?})", "/health 连接错误（{kind:?}）"),
            Self::Connecting(None) => rd_core::tr!("Cannot connect to /health (Connect)", "/health 无法连接（Connect）").into(),
            Self::TimedOut => rd_core::tr!("/health request timed out (TimedOut)", "/health 请求超时（TimedOut）").into(),
            Self::Loading => rd_core::tr!("/health returned HTTP 503; model still loading", "/health 返回 HTTP 503，模型仍在加载").into(),
            Self::Authenticating => rd_core::tr!("/health returned ok; verifying session alias at /v1/models", "/health 返回 ok，正在核对 /v1/models 会话别名").into(),
        }
    }
}

fn exited() -> DeskError {
    DeskError::Unavailable(rd_core::tr!("Managed process exited. Check model format, available memory and port before selecting or starting again.", "托管进程已退出，请核对模型格式、可用内存和端口后重新选择或启动").into())
}

fn unavailable() -> DeskError {
    DeskError::Conflict(rd_core::tr!("Managed model or session changed. Select again and approve this request.", "托管模型或会话已变化，请重新选择并批准本次请求").into())
}

impl Session {
    fn alive(&self) -> Result<()> {
        if !self.child.is_running()? {
            return Err(exited());
        }
        Ok(())
    }

    // The public health check alone cannot establish ownership of a listening socket.
    async fn ready(&self, client: &Client, last: &mut Health) -> Result<bool> {
        self.alive()?;
        let health = format!("http://127.0.0.1:{}/health", self.child.port());
        let response = match client
            .get(health)
            .timeout(Duration::from_secs(3))
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) if error.is_timeout() || error.is_connect() => {
                *last = if error.is_timeout() {
                    Health::TimedOut
                } else {
                    Health::connection(&error)
                };
                return Ok(false);
            }
            Err(error) => return Err(network(&error, LOCAL)),
        };
        if response.status() == StatusCode::SERVICE_UNAVAILABLE {
            *last = Health::Loading;
            return Ok(false);
        }
        let health = response_json(response, LOCAL).await?;
        if health["status"] != "ok" {
            return Err(DeskError::Unavailable(
                rd_core::tr!("Managed service not ready. Check the port and model.", "托管服务尚未就绪，请检查端口和模型").into(),
            ));
        }
        *last = Health::Authenticating;
        self.alive()?;
        let response = client
            .get(format!("{}/models", self.queue.model.base_url))
            .headers(headers(LOCAL, Some(self.child.token()), None)?)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|error| network(&error, LOCAL))?;
        let models = parse_models(&response_json(response, LOCAL).await?)?;
        if !models.iter().any(|model| model == self.child.alias()) {
            return Err(DeskError::Denied(
                rd_core::tr!("The service on this port is not the model just started. Stop and restart it.", "端口上的服务并非本次启动的模型，请停止后重新启动").into(),
            ));
        }
        self.alive()?;
        Ok(true)
    }
}

impl Gateway {
    /// Nonblocking snapshot of the last authenticated, still-owned local session.
    pub fn active(&self) -> Option<ActiveModel> {
        self.managed.published.borrow().clone()
    }

    /// Coalesced start, stop and unexpected-exit notifications for an event-driven UI.
    pub fn activity(&self) -> watch::Receiver<Option<ActiveModel>> {
        self.managed.published.subscribe()
    }

    /// Freeze the GGUF and parallel request limit on a blocking worker. Invalid counts fail
    /// before the trusted runtime reserves a port.
    pub fn prepare(&self, id: ProviderId, device: InferenceDevice, slots: u8) -> Result<PendingStart> {
        if self.active().is_some() {
            return Err(DeskError::Conflict(
                rd_core::tr!("Stop the active managed model or wait for the current task to finish.", "请先停止当前托管模型，或等待当前任务结束").into(),
            ));
        }
        let registry = self.registry();
        let provider = registry.provider(id)?;
        let weights = provider.weights.as_ref().ok_or_else(unavailable)?;
        let launch = ManagedLaunch::prepare(&weights.path, weights.sha, device, slots)?;
        let info = ActiveModel {
            provider_id: id,
            sha: weights.sha,
            base_url: format!("http://127.0.0.1:{}/v1", launch.port()),
        };
        Ok(PendingStart {
            launch,
            info,
            revision: provider.revision,
            slots,
        })
    }

    /// Consume an exact Run approval; publish only after both health and alias checks succeed.
    pub async fn start(
        &self,
        pending: PendingStart,
        permit: Permit,
        cancel: CancellationToken,
    ) -> Result<()> {
        let revoked = permit.cancellation_token();
        let mut slot = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DeskError::Cancelled),
            _ = revoked.cancelled() => return Err(DeskError::Cancelled),
            slot = self.managed.current.write() => slot,
        };
        let current = |model: &ActiveModel| {
            self.registry().provider(model.provider_id).is_ok_and(|provider| {
                provider.revision == pending.revision
                    && provider.weights.as_ref().is_some_and(|w| w.sha == model.sha)
            })
        };
        if slot.is_some() || !current(&pending.info) {
            return Err(unavailable());
        }
        let child = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DeskError::Cancelled),
            _ = revoked.cancelled() => return Err(DeskError::Cancelled),
            result = pending.launch.start(permit) => result?,
        };
        let session = Session {
            child,
            queue: DispatchQueue::new(pending.info, pending.slots),
        };
        let mut last = Health::Waiting;
        let attempt = tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(Err(DeskError::Cancelled)),
            _ = revoked.cancelled() => Ok(Err(DeskError::Cancelled)),
            result = timeout(Duration::from_secs(120), async {
                while !session.ready(&self.direct, &mut last).await? {
                    sleep(Duration::from_millis(250)).await;
                }
                Ok(())
            }) => result,
        };
        let ready = attempt.unwrap_or_else(|_| {
            Err(DeskError::Unavailable(rd_core::trf!(
                "Managed startup exceeded 120 seconds. Last status: {}. Check the process, port and available memory.",
                "托管启动超过 120 秒；最后状态：{}。请检查进程、端口和可用内存",
                last.describe()
            )))
        });
        let ready = ready.and_then(|()| {
            if cancel.is_cancelled() || revoked.is_cancelled() {
                Err(DeskError::Cancelled)
            } else if !current(&session.queue.model) {
                Err(unavailable())
            } else {
                Ok(())
            }
        });
        if let Err(error) = ready {
            session.child.stop().await?;
            return Err(error);
        }
        let alias = session.child.alias().to_owned();
        self.managed
            .published
            .send_replace(Some(session.queue.model.clone()));
        *slot = Some(session);
        self.observe_exit(alias);
        Ok(())
    }

    fn observe_exit(&self, alias: String) {
        let weak = Arc::downgrade(&self.managed);
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(1)).await;
                let Some(managed) = weak.upgrade() else {
                    return;
                };
                let Ok(mut slot) = managed.current.try_write() else {
                    continue;
                };
                let Some(session) = slot.as_ref() else { return };
                if session.child.alias() != alias {
                    return;
                }
                if session.alive().is_err() {
                    managed.published.send_replace(None);
                    *slot = None;
                    return;
                }
            }
        });
    }

    /// Drain prior requests and stop only the selected child job, never an external endpoint.
    pub async fn stop(&self, id: ProviderId) -> Result<()> {
        let mut slot = self.managed.current.write().await;
        if slot.as_ref().map(|s| s.queue.model.provider_id) != Some(id) {
            return Err(unavailable());
        }
        let session = slot.take().ok_or_else(unavailable)?;
        self.managed.published.send_replace(None);
        session.child.stop().await
    }

    pub(crate) async fn complete_managed(
        &self,
        permit: CallPermit,
        temperature: Option<f64>,
    ) -> Result<ModelReply> {
        let slot = self.managed.current.read().await;
        let session = slot.as_ref().ok_or_else(exited)?;
        let _lease = session.queue.enter(permit.route()).await?;
        let mut health = Health::Waiting;
        if !session.ready(&self.direct, &mut health).await? {
            return Err(DeskError::Unavailable(rd_core::trf!(
                "Managed model not ready: {}. Check the local service. No materials sent.",
                "托管模型尚未就绪：{}。请检查本机服务，未发送材料",
                health.describe()
            )));
        }
        // The random wire alias is authenticated against this exact stable weights ID and endpoint.
        self.send(
            permit,
            Some(session.child.token()),
            Some(session.child.alias()),
            temperature,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    #[tokio::test]
    async fn queued_call_rechecks_consent_after_the_only_slot_is_released() -> Result<()> {
        use rd_core::{Decision, Disclosure, Effect, Message, ModelRequest, Scope};
        use std::sync::atomic::{AtomicBool, Ordering};
        let model = ActiveModel {
            provider_id: ProviderId::new(), sha: Revision::of(b"weights"),
            base_url: "http://127.0.0.1:4567/v1".into(),
        };
        let route = RouteSnapshot {
            provider_id: model.provider_id, kind: LOCAL, base_url: model.base_url.clone(),
            revision: 1, model_id: "gguf-import".into(), weights: Some(model.sha), workspace: None,
        };
        let queue = DispatchQueue::new(model, 1);
        let held = queue.enter(&route).await?;
        let gate = rd_platform::Gate::default();
        let effect = Effect::Send(Disclosure {
            route: route.clone(), description: String::new(),
            requests: vec![ModelRequest {
                system: None, messages: vec![Message { role: "user".into(), content: "old goal".into() }],
            }],
        });
        let id = gate.stage(Scope::default(), effect);
        let permit = gate.decide(id, Decision::Approve)?.unwrap();
        let current = Arc::new(AtomicBool::new(true));
        let check = current.clone();
        let ticket = permit.into_checked_calls(move || {
            if check.load(Ordering::Acquire) { Ok(()) } else { Err(DeskError::Conflict("changed".into())) }
        })?.pop().unwrap();
        let mut waiting = pin!(async {
            let _lease = queue.enter(ticket.route()).await?;
            ticket.redeem().await
        });
        assert!(waiting.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        current.store(false, Ordering::Release);
        drop(held);
        assert!(matches!(waiting.await, Err(DeskError::Conflict(_))));
        Ok(())
    }

    #[tokio::test]
    async fn managed_queue_limits_live_calls_and_rejects_stale_sessions_before_waiting() {
        let model = ActiveModel {
            provider_id: ProviderId::new(),
            sha: Revision::of(b"weights"),
            base_url: "http://127.0.0.1:4567/v1".into(),
        };
        let route = RouteSnapshot {
            provider_id: model.provider_id,
            kind: LOCAL,
            base_url: model.base_url.clone(),
            revision: 1,
            model_id: "gguf-import".into(),
            weights: Some(model.sha),
            workspace: None,
        };
        let mut stale = route.clone();
        stale.base_url = "http://127.0.0.1:4568/v1".into();
        let mut cx = Context::from_waker(Waker::noop());
        for slots in 1..=ManagedLaunch::MAX_SLOTS {
            let queue = DispatchQueue::new(model.clone(), slots);
            let mut active = Vec::new();
            for _ in 0..slots {
                let Poll::Ready(Ok(lease)) = pin!(queue.enter(&route)).poll(&mut cx) else {
                    panic!("configured capacity was not available")
                };
                active.push(lease);
            }
            let mut next = pin!(queue.enter(&route));
            assert!(next.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(
                pin!(queue.enter(&stale)).poll(&mut cx),
                Poll::Ready(Err(DeskError::Conflict(_)))
            ));
            drop(active.pop());
            assert!(matches!(next.poll(&mut cx), Poll::Ready(Ok(_))));
        }
    }
}
