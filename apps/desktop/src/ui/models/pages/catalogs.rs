//! One bounded background lookup per opted-in account, independent of the foreground panel job.
use super::{Desk, Panel, Provider, ProviderId, Registry};
use crate::flow::models::CatalogIds;
use egui::Context;
use rd_core::{DeskError, Result, tr};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const REFRESH: Duration = Duration::from_secs(30 * 60);
const MAX_IN_FLIGHT: usize = 3;

#[derive(Default)]
pub(in crate::ui::models) struct Catalogs {
    observed: Weak<Registry>,
    entries: BTreeMap<ProviderId, Catalog>,
}

pub(super) struct Catalog {
    grant: u64,
    due: Option<Instant>,
    pending: Option<Lookup>,
    pub(super) result: Option<Result<CatalogIds>>,
}

struct Lookup {
    cancel: CancellationToken,
    receiver: oneshot::Receiver<Result<CatalogIds>>,
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Catalog {
    pub(super) fn loading(&self) -> bool {
        self.pending.is_some() || self.result.is_none()
    }

    pub(super) fn retry(&mut self) {
        self.due = Some(Instant::now());
    }

    fn start(
        &mut self,
        now: Instant,
    ) -> Option<(CancellationToken, oneshot::Sender<Result<CatalogIds>>)> {
        if self.due? > now {
            return None;
        }
        self.due = None;
        let (sender, receiver) = oneshot::channel();
        let cancel = CancellationToken::new();
        self.pending = Some(Lookup { cancel: cancel.clone(), receiver });
        Some((cancel, sender))
    }

    fn poll(&mut self, now: Instant) {
        let Some(work) = &mut self.pending else { return };
        let result = match work.receiver.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => Err(DeskError::Unavailable(
                tr!("Model listing interrupted.", "模型列表查询中断。").into(),
            )),
        };
        self.pending = None;
        // Do not keep probing a failing or rate-limited endpoint.
        self.due = result.is_ok().then_some(now + REFRESH);
        self.result = Some(result);
    }
}

impl Catalogs {
    fn observe(&mut self, registry: &Arc<Registry>, now: Instant) {
        self.observed = Arc::downgrade(registry);
        self.entries.retain(|&id, entry| {
            registry.provider(id).is_ok_and(|p| p.catalog_revision() == Some(entry.grant))
        });
        for provider in registry.providers() {
            if let Some(grant) = provider.catalog_revision() {
                self.entries.entry(provider.id).or_insert_with(|| Catalog {
                    grant,
                    due: Some(now),
                    pending: None,
                    result: None,
                });
            }
        }
    }

    pub(super) fn cancel(&self, id: ProviderId) {
        if let Some(work) = self.entries.get(&id).and_then(|entry| entry.pending.as_ref()) {
            work.cancel.cancel();
        }
    }

    pub(super) fn current(&mut self, provider: &Provider) -> Option<&mut Catalog> {
        self.entries.get_mut(&provider.id)
            .filter(|entry| provider.catalog_revision() == Some(entry.grant))
    }
}

impl Panel {
    pub(in crate::ui::models) fn tick_catalogs(&mut self, ctx: &Context, cx: &Desk) {
        let Some(engine) = &cx.engine else { return };
        let now = Instant::now();
        let registry = engine.registry();
        let catalogs = &mut self.catalogs;
        if catalogs.observed.as_ptr() != Arc::as_ptr(&registry) {
            catalogs.observe(&registry, now);
            // Availability can change the revision while the user is editing the form.
            // Rebase only within the same consent, preserving every unsaved form field.
            if let Some(draft) = &mut self.draft
                && let Ok(saved) = registry.provider(draft.id)
                && draft.revision != saved.revision
                && draft.catalog_revision().is_some()
                && draft.catalog_revision() == saved.catalog_revision()
            {
                let mut updated = saved.clone();
                std::mem::swap(&mut draft.label, &mut updated.label);
                std::mem::swap(&mut draft.base_url, &mut updated.base_url);
                std::mem::swap(&mut draft.workspace, &mut updated.workspace);
                updated.translation_only = draft.translation_only;
                *draft = updated;
            }
        }
        let mut running = 0;
        for entry in catalogs.entries.values_mut() {
            entry.poll(now);
            if entry.pending.is_some() {
                running += 1;
            }
        }
        for (&id, entry) in &mut catalogs.entries {
            if running >= MAX_IN_FLIGHT {
                break;
            }
            if let Some((cancel, done)) = entry.start(now) {
                let engine = engine.clone();
                let ctx = ctx.clone();
                let grant = entry.grant;
                cx.runtime.spawn(async move {
                    let result = engine.catalog(id, grant, cancel).await;
                    let _ = done.send(result);
                    ctx.request_repaint();
                });
                running += 1;
            }
        }
        if let Some(due) = catalogs.entries.values().filter_map(|entry| entry.due)
            .filter(|&due| due > now).min()
        {
            ctx.request_repaint_after(due - now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::models::Service;
    use rd_core::{Decision, Effect, Scope};
    use rd_platform::Gate;

    #[test]
    fn refreshes_coalesce_and_a_superseded_account_cannot_publish_ids() -> Result<()> {
        let now = Instant::now();
        let mut registry = Registry::default();
        let provider = registry.register(Service::OpenAi.draft()?)?;
        let id = provider.id;
        let mut catalogs = Catalogs::default();
        catalogs.observe(&Arc::new(registry.clone()), now);
        assert!(catalogs.entries.is_empty());
        let gate = Gate::default();
        let proposal = gate.stage(
            Scope::default(),
            Effect::Send(provider.catalog_disclosure()?),
        );
        let permit = gate.decide(proposal, Decision::Approve)?.unwrap();
        let mut provider = registry.enable_catalog(provider, permit)?;
        catalogs.observe(&Arc::new(registry.clone()), now);
        let (cancel, first) = catalogs.entries.get_mut(&id).unwrap().start(now).unwrap();
        provider.set_model_enabled("chosen", true);
        registry.register(provider)?;
        catalogs.observe(&Arc::new(registry.clone()), now);
        let entry = catalogs.entries.get_mut(&id).unwrap();
        assert!(entry.start(now).is_none());
        assert!(!cancel.is_cancelled());
        // Empty is an authoritative result, not a protocol error that stops scheduling.
        first.send(Ok(Arc::new(Vec::new()))).unwrap();
        entry.poll(now);
        assert!(entry.start(now).is_none());
        let (cancel, stale) = entry.start(now + REFRESH).unwrap();
        registry.bind_key(id, true)?;
        catalogs.observe(&Arc::new(registry), now + REFRESH);
        assert!(cancel.is_cancelled());
        assert!(stale.send(Ok(Arc::new(vec!["old-account".into()]))).is_err());
        let fresh = catalogs.entries.get_mut(&id).unwrap();
        assert!(fresh.result.is_none());
        assert!(fresh.start(now + REFRESH).is_some());
        Ok(())
    }
}
