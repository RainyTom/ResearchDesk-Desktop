//! Model-center operations and the shared, permit-only desktop facade.
use rd_core::{
    BlockRequest, DeskError, ModelReply, ModelRequest, ProjectId, ProviderId,
    ProviderKind, Purpose, ReasoningEffort, Result, RouteSnapshot, tr,
};
pub use rd_models::ModelRoute;
use rd_models::{
    ActiveModel, Assignments, Gateway, Provider, Registry, Weights,
    catalog::{self, Progress, TranslationPreset},
    headers,
};
use rd_platform::{CallPermit, Credentials, ManagedLaunch, Permit};
use rd_store::{Store, Table};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU8, Ordering}},
};
use tokio::sync::{RwLock, watch};
use tokio_util::sync::CancellationToken;

mod demand;
pub(crate) use demand::TranslationLease;

const SETTINGS: &str = "model-center/v1";
const ASSIGNMENTS: &str = "assignments";

/// One immutable, complete listing shared by the picker and the commit-time membership check.
pub(crate) type CatalogIds = Arc<Vec<String>>;
// None is the explicit manual-entry path; Some(empty) is an authoritative empty catalog.
type CatalogIndex = BTreeMap<ProviderId, (u64, Option<CatalogIds>)>;

#[derive(Clone, Copy)]
pub(crate) enum ModelChange {
    Listed,
    Manual,
    Disable,
}

fn changed_catalog() -> DeskError {
    DeskError::Conflict(tr!(
        "The provider or its model list changed. Choose an available model.",
        "服务或模型列表已变化，请重新选择可用模型。"
    ).into())
}

struct Backend {
    gateway: Gateway,
    demand: demand::Demand,
    store: Store,
    keys: Credentials,
    // A credential rotation must not race an approved request reading the previous key.
    key_access: RwLock<()>,
    // Serialize copy-on-edit registry publications, including background catalog updates.
    settings_write: Mutex<CatalogIndex>,
    cpu_only: AtomicBool,
    parallelism: AtomicU8,
    temperature: AtomicU8,
    language: std::sync::RwLock<rd_reader::TargetLanguage>,
    directory: PathBuf,
}

fn stored_assignments(store: &Store) -> Result<Assignments> {
    Ok(store.get(Table::ModelRoute, SETTINGS, ASSIGNMENTS)?.unwrap_or_default())
}

pub(crate) fn has_project_routes(store: &Store, id: ProjectId) -> Result<bool> {
    Ok(stored_assignments(store)?.has_project_routes(id))
}

/// Cheap shared access to the current settings and one managed process per data directory.
#[derive(Clone)]
pub struct Engine(Arc<Backend>);

impl Engine {
    fn load(store: Store) -> Result<Self> {
        let providers = store.list::<Provider>(Table::Provider, SETTINGS)?;
        let assignments = stored_assignments(&store)?;
        let registry = Registry::load(providers, assignments)?;
        let keys = Credentials::default();
        let gateway = Gateway::new(registry, keys.clone())?;
        let directory = store.root().join("models");
        let cpu_only = store.get::<bool>(Table::Session, SETTINGS, "cpu-only")?.unwrap_or(false);
        let parallelism = store.get::<u8>(Table::Session, SETTINGS, "translation-slots")?
            .filter(|n| (1..=ManagedLaunch::MAX_SLOTS).contains(n)).unwrap_or(ManagedLaunch::DEFAULT_SLOTS);
        let language = store.get::<rd_reader::TargetLanguage>(Table::Session, SETTINGS, "target-language")?.unwrap_or_default();
        let temperature = store.get::<u8>(Table::Session, SETTINGS, "translation-temperature-tenths")?
            .filter(|n| *n <= 10).unwrap_or(2);
        Ok(Self(Arc::new(Backend {
            gateway,
            demand: demand::Demand::default(),
            store,
            keys,
            key_access: RwLock::new(()),
            settings_write: Mutex::default(),
            cpu_only: AtomicBool::new(cpu_only),
            parallelism: AtomicU8::new(parallelism),
            temperature: AtomicU8::new(temperature),
            language: std::sync::RwLock::new(language),
            directory,
        })))
    }

    /// Ordered display labels and stable choices; selection does not make a network request.
    pub fn choices(&self, purpose: Purpose) -> Vec<(String, ModelRoute)> {
        self.registry().choices(purpose)
    }

    pub(crate) fn efforts(&self, route: &ModelRoute) -> &'static [ReasoningEffort] {
        let registry = self.registry();
        let Ok(provider) = registry.provider(route.provider_id) else {
            return &[ReasoningEffort::Default];
        };
        ReasoningEffort::chat_levels(provider.kind, &provider.base_url, &route.model_id)
    }

    pub(crate) fn effort(&self, route: &ModelRoute) -> ReasoningEffort {
        self.registry().effort(route.provider_id, &route.model_id)
    }

    pub(crate) fn reviewed_effort(&self, route: &RouteSnapshot) -> Result<ReasoningEffort> {
        let registry = self.registry();
        registry.check(route)?;
        Ok(registry.effort(route.provider_id, &route.model_id))
    }

    pub(crate) fn set_effort(&self, route: &ModelRoute, effort: ReasoningEffort) -> Result<()> {
        let _write = self.0.settings_write.lock().expect("settings lock poisoned");
        let mut next = (*self.registry()).clone();
        next.set_effort(route, effort)?;
        self.save_assignments(next)
    }

    /// Freeze a one-time, project or user selection; no provider is chosen on failure.
    pub fn resolve(
        &self,
        purpose: Purpose,
        project: ProjectId,
        override_route: Option<ModelRoute>,
    ) -> Result<RouteSnapshot> {
        if purpose == Purpose::Translate {
            // Older profiles may still contain project overrides. They are never selected for a paper.
            return self.0.gateway.resolve(purpose, ProjectId(uuid::Uuid::nil()), None);
        }
        self.0.gateway.resolve(purpose, project, override_route)
    }

    /// Never relabel a historical reply with the current name of a changed provider.
    pub fn label(&self, route: &RouteSnapshot) -> String {
        let registry = self.registry();
        let name = registry.check(route).map_or_else(
            |_| {
                format!(
                    "#{:08x} · {}",
                    route.provider_id.0.as_fields().0,
                    route.base_url
                )
            },
            Provider::caption,
        );
        format!("{name} · {}", route.model_id)
    }

    /// Render already masked text and matching terms before the disclosure is approved.
    pub fn translation_request(
        &self,
        route: &RouteSnapshot,
        block: &BlockRequest,
        terms: &[(String, String)],
    ) -> ModelRequest {
        rd_models::prepare_translation(route, block, terms)
    }

    /// One approved ticket, one exact frozen request. Never retries or changes providers.
    pub async fn complete(
        &self,
        permit: CallPermit,
        cancel: CancellationToken,
    ) -> Result<ModelReply> {
        self.send(permit, cancel, false).await
    }

    pub(crate) async fn translate(&self, permit: CallPermit, cancel: CancellationToken) -> Result<ModelReply> {
        self.send(permit, cancel, true).await
    }

    async fn send(&self, permit: CallPermit, cancel: CancellationToken, translation: bool) -> Result<ModelReply> {
        let managed = permit.route().kind == ProviderKind::ManagedGguf;
        let _read = if managed {
            None
        } else {
            Some(tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DeskError::Cancelled),
                guard = self.0.key_access.read() => guard,
            })
        };
        let send = async {
            if translation {
                self.0.gateway.complete_translation(permit, cancel, self.temperature()).await
            } else {
                self.0.gateway.complete(permit, cancel).await
            }
        };
        tokio::select! {
            biased;
            _ = self.0.demand.closed.cancelled(), if managed => Err(DeskError::Cancelled),
            result = send => result,
        }
    }

    pub(crate) fn target_language(&self) -> rd_reader::TargetLanguage {
        *self.0.language.read().expect("translation language")
    }

    pub(crate) fn set_target_language(&self, language: rd_reader::TargetLanguage) -> Result<()> {
        let mut current = self.0.language.write().expect("translation language");
        if *current != language {
            self.0.store.put(Table::Session, SETTINGS, "target-language", &language)?;
            *current = language;
        }
        Ok(())
    }
    pub(crate) fn parallelism(&self) -> u8 {
        self.0.parallelism.load(Ordering::Relaxed)
    }

    pub(crate) fn set_parallelism(&self, count: u8) -> Result<()> {
        if !(1..=ManagedLaunch::MAX_SLOTS).contains(&count) {
            return Err(DeskError::Invalid(tr!("Choose 1–4 paragraphs.", "并行翻译段数应为 1 至 4。").into()));
        }
        self.0.store.put(Table::Session, SETTINGS, "translation-slots", &count)?;
        self.0.parallelism.store(count, Ordering::Relaxed);
        Ok(())
    }

    /// Stored in tenths so UI steps survive serialization without rounding drift.
    pub(crate) fn temperature(&self) -> u8 {
        self.0.temperature.load(Ordering::Relaxed)
    }

    pub(crate) fn set_temperature(&self, tenths: u8) -> Result<()> {
        if tenths > 10 {
            return Err(DeskError::Invalid(tr!("Temperature must be between 0 and 1.", "温度应为 0 至 1。").into()));
        }
        self.0.store.put(Table::Session, SETTINGS, "translation-temperature-tenths", &tenths)?;
        self.0.temperature.store(tenths, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn registry(&self) -> Arc<Registry> {
        self.0.gateway.registry()
    }
    pub(crate) fn cpu_only(&self) -> bool {
        self.0.cpu_only.load(Ordering::Relaxed)
    }

    pub(crate) fn set_cpu_only(&self, enabled: bool) -> Result<()> {
        self.0.store.put(Table::Session, SETTINGS, "cpu-only", &enabled)?;
        self.0.cpu_only.store(enabled, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn active(&self) -> Option<ActiveModel> {
        self.0.gateway.active()
    }
    pub(crate) fn activity(&self) -> watch::Receiver<Option<ActiveModel>> {
        self.0.gateway.activity()
    }
    pub(crate) fn shares_store(&self, store: &Store) -> bool {
        self.0.store.root() == store.root()
    }
    pub(crate) fn directory(&self) -> &std::path::Path {
        &self.0.directory
    }



    fn store_provider(&self, provider: &Provider) -> Result<()> {
        self.0.store.put(
            Table::Provider,
            SETTINGS,
            &provider.id.to_string(),
            provider,
        )
    }

    fn save(&self, provider: Provider) -> Result<Provider> {
        self.edit_provider(|_, _| Ok(provider))
    }

    /// Commit service fields only. Keep the latest selections if availability changed
    /// under the same catalog grant; never copy an old key or grant out of the form.
    pub(crate) fn save_service(&self, before: &Registry, draft: &Provider) -> Result<Provider> {
        self.edit_provider(|registry, _| {
            if draft.kind == ProviderKind::ManagedGguf {
                return Err(changed_catalog());
            }
            if draft.revision == 0 {
                return Ok(draft.clone());
            }
            let base = before.provider(draft.id)?;
            let current = registry.provider(draft.id)?;
            if draft.kind != base.kind || draft.catalog_revision() != base.catalog_revision() {
                return Err(changed_catalog());
            }
            if (base.revision != current.revision || base.revision != draft.revision)
                && (base.catalog_revision().is_none()
                    || current.catalog_revision() != base.catalog_revision()
                    || current.kind != base.kind
                    || current.base_url != base.base_url
                    || current.workspace != base.workspace
                    || current.key_bound() != base.key_bound()
                    || current.session_only() != base.session_only()
                    || current.label != base.label
                    || current.translation_only != base.translation_only)
            {
                return Err(changed_catalog());
            }
            let mut next = current.clone();
            next.label.clone_from(&draft.label);
            next.base_url.clone_from(&draft.base_url);
            next.workspace.clone_from(&draft.workspace);
            next.translation_only = draft.translation_only;
            Ok(next)
        })
    }

    pub(crate) fn set_model(&self, id: ProviderId, target: u64, model: &str, change: ModelChange) -> Result<Provider> {
        self.edit_provider(|registry, catalogs| {
            let current = registry.provider(id)?;
            // The catalog may have suspended this very selection since the click. Apply
            // the edit to the latest sets, never to a stale clone or a different target.
            if current.kind == ProviderKind::ManagedGguf
                || current.catalog_revision().unwrap_or(current.revision) != target
            {
                return Err(changed_catalog());
            }
            let enabled = match (change, catalogs.get(&id)) {
                (ModelChange::Disable, _) => false,
                (ModelChange::Listed, Some((grant, Some(_))))
                | (ModelChange::Manual, Some((grant, None))) if *grant == target => true,
                _ => return Err(changed_catalog()),
            };
            let mut updated = current.clone();
            updated.set_model_enabled(model, enabled);
            Ok(updated)
        })
    }

    fn edit_provider(&self, edit: impl FnOnce(&Registry, &CatalogIndex) -> Result<Provider>) -> Result<Provider> {
        let mut catalogs = self.0.settings_write.lock().expect("settings lock poisoned");
        let registry = self.registry();
        let provider = edit(&registry, &catalogs)?;
        let mut next = (*registry).clone();
        let saved = next.register(provider)?;
        // Do not strand a manually enabled model by hiding its only stop action.
        let _general = if saved.kind == ProviderKind::ManagedGguf && saved.translation_only
            && registry.provider(saved.id).is_ok_and(|p| !p.translation_only)
        {
            Some(self.guard_general_edit(saved.id)?)
        } else {
            None
        };
        if let Some((grant, Some(ids))) = catalogs.get(&saved.id)
            && saved.catalog_revision() == Some(*grant)
            && saved.models.iter().any(|model| ids.binary_search(model).is_err())
        {
            return Err(changed_catalog());
        }
        self.store_provider(&saved)?;
        if saved.catalog_revision().is_none() {
            catalogs.remove(&saved.id);
        }
        self.install(next);
        Ok(saved)
    }

    fn enable(&self, provider: Provider, secret: Option<String>, permit: Permit) -> Result<Outcome> {
        let mut catalogs = self.0.settings_write.lock().expect("settings lock poisoned");
        let mut next = (*self.registry()).clone();
        let saved = next.enable_catalog(provider, permit)?;
        let outcome = if secret.is_some() {
            self.commit_key(next, saved.id, secret)?
        } else {
            self.store_provider(&saved)?;
            self.install(next);
            Outcome::Updated(Some(saved.id), tr!("Provider enabled.", "已启用服务。"))
        };
        catalogs.remove(&saved.id);
        Ok(outcome)
    }

    /// Index one opt-in, never falling back to a generation probe. Only choices are persisted.
    pub(crate) async fn catalog(
        &self,
        id: ProviderId,
        grant: u64,
        cancel: CancellationToken,
    ) -> Result<CatalogIds> {
        let result = {
            let _read = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DeskError::Cancelled),
                guard = self.0.key_access.read() => guard,
            };
            let registry = self.registry();
            let provider = registry.provider(id)?;
            if provider.catalog_revision() != Some(grant) {
                return Err(DeskError::Cancelled);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DeskError::Cancelled),
                result = self.0.gateway.list_models(provider) => result,
            }
        };
        let owner = self.clone();
        blocking(move || {
            if cancel.is_cancelled() {
                return Err(DeskError::Cancelled);
            }
            if matches!(&result, Err(DeskError::Protocol(_))) {
                let mut catalogs = owner.0.settings_write.lock().expect("settings lock poisoned");
                if owner.registry().provider(id)?.catalog_revision() != Some(grant) {
                    return Err(DeskError::Cancelled);
                }
                catalogs.insert(id, (grant, None));
            }
            let mut ids = result?;
            ids.sort_unstable();
            ids.dedup();
            let ids = Arc::new(ids);
            owner.reconcile_catalog(id, grant, &ids)?;
            Ok(ids)
        })
        .await
    }

    fn reconcile_catalog(&self, id: ProviderId, grant: u64, ids: &CatalogIds) -> Result<()> {
        let mut catalogs = self.0.settings_write.lock().expect("settings lock poisoned");
        let registry = self.registry();
        let provider = registry.provider(id)?;
        if provider.catalog_revision() != Some(grant) {
            return Err(DeskError::Cancelled);
        }
        if let Some(changed) = provider.reconciled_catalog(ids) {
            let mut next = (*registry).clone();
            self.store_provider(&next.register(changed)?)?;
            self.install(next);
        }
        // Even an unchanged selection can have lost an unselected candidate.
        catalogs.insert(id, (grant, Some(Arc::clone(ids))));
        Ok(())
    }

    pub(crate) fn select(
        &self,
        purpose: Purpose,
        project: Option<ProjectId>,
        pick: Option<ModelRoute>,
    ) -> Result<()> {
        let _write = self.0.settings_write.lock().expect("settings lock poisoned");
        let registry = self.registry();
        // The global translator is a persisted profile, not a request to run it.
        if purpose == Purpose::Translate
            && let (Some(project), Some(route)) = (project, &pick)
            && registry.provider(route.provider_id)?.kind == ProviderKind::ManagedGguf
        {
            self.0.gateway.resolve(purpose, project, Some(route.clone()))?;
        }
        let mut next = (*registry).clone();
        next.choose(purpose, project, pick)?;
        self.save_assignments(next)
    }

    fn save_assignments(&self, next: Registry) -> Result<()> {
        self.0
            .store
            .put(Table::ModelRoute, SETTINGS, ASSIGNMENTS, next.assignments())?;
        self.install(next);
        Ok(())
    }

    fn key_change(&self, id: ProviderId, revision: u64, secret: Option<String>) -> Result<Outcome> {
        let mut catalogs = self.0.settings_write.lock().expect("settings lock poisoned");
        let registry = self.registry();
        if registry.provider(id)?.revision != revision {
            return Err(DeskError::Conflict(tr!(
                "Provider changed. Check the destination and enter the key again.",
                "服务已变更。请核对目标地址并重新输入密钥。"
            ).into()));
        }
        let outcome = self.commit_key((*registry).clone(), id, secret)?;
        catalogs.remove(&id);
        Ok(outcome)
    }

    fn commit_key(&self, mut next: Registry, id: ProviderId, secret: Option<String>) -> Result<Outcome> {
        let provider = next.provider(id)?;
        if provider.kind == ProviderKind::ManagedGguf {
            return Err(DeskError::Denied(tr!("The managed process uses its own session key.", "本地托管进程使用专属会话密钥").into()));
        }
        let message = if let Some(secret) = secret {
            // Validate header safety before touching Windows Credential Manager.
            headers(provider.kind, Some(&secret), provider.workspace.as_deref())?;
            self.0.keys.set(id, &provider.base_url, &secret)?;
            if self.0.keys.session_only(id, &provider.base_url) {
                next.bind_session_key(id)?;
                tr!("Credential Manager is unavailable. The key is valid for this session only.", "凭据管理器不可用，密钥仅限本次会话")
            } else {
                next.bind_key(id, true)?;
                tr!("Key saved in Windows Credential Manager for this endpoint.", "密钥已绑定此端点，保存在 Windows 凭据管理器")
            }
        } else {
            self.0.keys.remove(id, &provider.base_url)?;
            next.bind_key(id, false)?;
            tr!("Key removed for this endpoint.", "已移除此端点的密钥")
        };
        let stored = self.store_provider(next.provider(id)?);
        // A completed OS credential change invalidates old tickets even if SQLite is unavailable.
        // Never start a background request from an opt-in that failed to save.
        if stored.is_err() {
            let mut disabled = next.provider(id)?.clone();
            disabled.disable_catalog();
            next.register(disabled)?;
        }
        self.install(next);
        stored.map_err(|_| {
            DeskError::Unavailable(tr!(
                "The key changed, but the settings could not be saved. Check the disk and bind the key again.",
                "凭据已变更，但配置保存失败；请检查磁盘并重新绑定"
            ).into())
        })?;
        Ok(Outcome::Updated(Some(id), message))
    }

    fn register_translation_weights(&self, weights: Weights) -> Result<Outcome> {
        let registry = self.registry();
        if let Some(existing) = registry
            .providers()
            .find(|p| p.weights.as_ref() == Some(&weights))
        {
            return Ok(Outcome::Acquired(existing.id));
        }
        let provider = self.save(Provider::managed(weights, true)?)?;
        Ok(Outcome::Acquired(provider.id))
    }
}

/// Endpoint presets never assign a paid model or connect until the user opts in.
#[derive(Clone, Copy)]
pub(crate) enum Service {
    OpenAi,
    DeepSeek,
    Anthropic,
    Custom,
    CustomMessages,
    Local,
}

impl Service {
    pub(crate) fn draft(self) -> Result<Provider> {
        let (kind, name, endpoint) = match self {
            Self::OpenAi => (
                ProviderKind::OpenAiChat,
                "OpenAI",
                "https://api.openai.com/v1",
            ),
            Self::DeepSeek => (
                ProviderKind::OpenAiChat,
                "DeepSeek",
                "https://api.deepseek.com",
            ),
            Self::Anthropic => (
                ProviderKind::AnthropicMessages,
                "Anthropic",
                "https://api.anthropic.com/v1",
            ),
            Self::Custom => (
                ProviderKind::OpenAiChat,
                tr!("Compatible service", "兼容服务"),
                "https://example.invalid",
            ),
            Self::CustomMessages => (
                ProviderKind::AnthropicMessages,
                tr!("Messages service", "Messages 兼容服务"),
                "https://example.invalid",
            ),
            Self::Local => (
                ProviderKind::LocalEndpoint,
                tr!("Local service", "本机服务"),
                "http://127.0.0.1:8080/v1",
            ),
        };
        let mut draft = Provider::remote(kind, name, endpoint)?;
        if matches!(self, Self::Custom | Self::CustomMessages) {
            draft.base_url.clear();
        }
        Ok(draft)
    }
}

/// UI work items. No Debug or serialization: a key may be owned briefly in transit.
pub(crate) enum Operation {
    Load(Store),
    Save(Provider),
    SetModel(ProviderId, u64, String, ModelChange),
    Select(Purpose, Option<ProjectId>, Option<ModelRoute>),
    ChangeKey(ProviderId, u64, Option<String>),
    Enable(Provider, Option<String>, Permit),

    ImportTranslation,
    DownloadTranslation(TranslationPreset, rd_platform::Roots),

    PrepareGeneral(ProviderId),
    StartGeneral(rd_models::PendingStart, Permit),
    StopGeneral(ProviderId),
}

pub(crate) enum Outcome {
    Ready(Engine),
    Updated(Option<ProviderId>, &'static str),

    Acquired(ProviderId),
    GeneralPrepared(ProviderId, rd_models::PendingStart),
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| DeskError::Unavailable(tr!("Model task interrupted. Check the local service.", "模型后台任务中断，请检查本地服务").into()))?
}

/// Execute one explicit UI operation; long-running work stays off the draw thread.
pub(crate) async fn run(
    engine: Option<Engine>,
    operation: Operation,
    cancel: CancellationToken,
    progress: impl Fn(Progress) + Send + Sync + 'static,
) -> Result<Outcome> {
    let operation = match operation {
        Operation::Load(store) => {
            return blocking(move || Engine::load(store).map(Outcome::Ready)).await;
        }
        op => op,
    };
    let engine =
        engine.ok_or_else(|| DeskError::Unavailable(tr!("Model settings have not loaded yet. Try again shortly.", "模型配置尚未载入，请稍后重试").into()))?;
    if cancel.is_cancelled() {
        return Err(DeskError::Cancelled);
    }
    match operation {
        Operation::Load(_) => unreachable!(),
        Operation::Save(provider) => {
            blocking(move || {
                let saved = engine.save(provider)?;
                Ok(Outcome::Updated(Some(saved.id), tr!("Service settings saved.", "服务设置已保存")))
            })
            .await
        }
        Operation::SetModel(id, target, model, change) => {
            blocking(move || {
                engine.set_model(id, target, &model, change)?;
                Ok(Outcome::Updated(Some(id), tr!("Model selection saved.", "已保存模型选择。")))
            })
            .await
        }
        Operation::Select(purpose, project, route) => {
            blocking(move || {
                engine.select(purpose, project, route)?;
                Ok(Outcome::Updated(
                    None,
                    tr!("Model role saved. Requests in progress keep their original settings.", "模型用途已保存，已发出的请求保持原配置"),
                ))
            })
            .await
        }
        Operation::ChangeKey(id, revision, secret) => {
            let _guard = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DeskError::Cancelled),
                guard = engine.0.key_access.write() => guard,
            };
            let owner = engine.clone();
            blocking(move || owner.key_change(id, revision, secret)).await
        }
        Operation::Enable(provider, secret, permit) => {
            let _guard = if secret.is_some() {
                Some(tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(DeskError::Cancelled),
                    guard = engine.0.key_access.write() => guard,
                })
            } else {
                None
            };
            let owner = engine.clone();
            blocking(move || owner.enable(provider, secret, permit)).await
        }

        Operation::ImportTranslation => {
            let picker = rfd::AsyncFileDialog::new()
                .set_title(tr!("Choose a local GGUF model", "选择本地 GGUF 模型"))
                .add_filter("GGUF", &["gguf"]);
            let file = picker.pick_file().await.ok_or(DeskError::Cancelled)?;
            let path = file.path().to_path_buf();
            blocking(move || {
                let weights = Weights::inspect_with(&path, &cancel, progress)?;
                if cancel.is_cancelled() {
                    return Err(DeskError::Cancelled);
                }
                engine.register_translation_weights(weights)
            })
            .await
        }
        Operation::DownloadTranslation(preset, roots) => {
            let weights = catalog::download_translation(preset, roots, cancel.clone(), progress).await?;
            if cancel.is_cancelled() {
                return Err(DeskError::Cancelled);
            }
            blocking(move || engine.register_translation_weights(weights)).await
        }

        Operation::PrepareGeneral(id) => {
            blocking(move || {
                engine.check_general(id)?;
                let pending = engine.prepare_local(id)?;
                if cancel.is_cancelled() {
                    return Err(DeskError::Cancelled);
                }
                Ok(Outcome::GeneralPrepared(id, pending))
            })
            .await
        }
        Operation::StartGeneral(pending, permit) => {
            engine.start_general(pending, permit, cancel).await?;
            Ok(Outcome::Updated(None, tr!("Local model enabled.", "本地模型已启用。")))
        }
        Operation::StopGeneral(id) => {
            engine.stop_general(id).await?;
            Ok(Outcome::Updated(None, tr!("Local model disabled.", "本地模型已停用。")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::{Decision, Effect, Scope};
    use rd_platform::Gate;

    fn catalog_permit(provider: &Provider, gate: &Gate, scope: Scope) -> Result<Permit> {
        let disclosure = provider.catalog_disclosure()?;
        assert!(disclosure.requests.is_empty());
        assert!(disclosure.route.model_id.is_empty());
        let id = gate.stage(scope, Effect::Send(disclosure));
        Ok(gate.decide(id, Decision::Approve)?.expect("approved listing"))
    }

    #[test]
    fn reasoning_effort_survives_reopen_without_crossing_accounts_or_models() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-effort-api-").tempdir()?;
        let store = Store::open(dir.path())?;
        let engine = Engine::load(store.clone())?;
        let mut provider = Service::OpenAi.draft()?;
        provider.models = vec!["gpt-5.4".into(), "gpt-5.2".into(), "unrecognized".into()];
        let a = engine.save(provider.clone())?;
        provider.id = ProviderId::new();
        let b = engine.save(provider)?;
        let route = ModelRoute { provider_id: a.id, model_id: "gpt-5.4".into() };
        engine.set_effort(&route, ReasoningEffort::High)?;
        let reopened = Engine::load(store)?;
        assert_eq!(reopened.effort(&route), ReasoningEffort::High);
        assert_eq!(reopened.effort(&ModelRoute { provider_id: b.id, ..route.clone() }), ReasoningEffort::Default);
        assert_eq!(reopened.effort(&ModelRoute { model_id: "gpt-5.2".into(), ..route.clone() }), ReasoningEffort::Default);
        let unknown = ModelRoute { model_id: "unrecognized".into(), ..route };
        assert!(reopened.set_effort(&unknown, ReasoningEffort::High).is_err());
        Ok(())
    }

    #[test]
    fn local_compute_choice_is_hot_and_scoped_to_the_store() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("data"))?;
        let engine = Engine::load(store.clone())?;
        let reader = engine.clone();
        assert!(!engine.cpu_only());
        engine.set_cpu_only(true)?;
        assert!(reader.cpu_only());
        for slots in 1..=4 {
            engine.set_parallelism(slots)?;
            assert_eq!(reader.parallelism(), slots);
        }
        engine.set_temperature(7)?;
        assert_eq!(reader.temperature(), 7);
        assert!(engine.set_temperature(11).is_err());
        assert!(engine.set_parallelism(0).is_err());
        assert!(engine.set_parallelism(5).is_err());
        let reloaded = Engine::load(store.clone())?;
        assert_eq!((reloaded.parallelism(), reloaded.temperature()), (4, 7));
        assert!(Engine::load(store.clone())?.cpu_only());
        assert!(!Engine::load(Store::open(&dir.path().join("other"))?)?.cpu_only());
        engine.set_cpu_only(false)?;
        assert!(!Engine::load(store)?.cpu_only());
        Ok(())
    }
    #[test]
    fn legacy_manual_choices_survive_normalization_but_not_an_endpoint_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::load(Store::open(&dir.path().join("data"))?)?;
        let mut manual = Service::CustomMessages.draft()?;
        manual.base_url = "https://one.example/v1".into();
        manual.models.push("chosen".into());
        let mut saved = engine.save(manual)?;
        let route = ModelRoute { provider_id: saved.id, model_id: "chosen".into() };
        assert!(!stored_assignments(&engine.0.store)?.has_assignment(Purpose::Research));
        engine.select(Purpose::Research, None, Some(route.clone()))?;
        assert!(stored_assignments(&engine.0.store)?.has_assignment(Purpose::Research));
        let project = ProjectId::new();
        saved.base_url.push('/');
        let mut normalized = engine.save(saved)?;
        assert_eq!(engine.resolve(Purpose::Research, project, None)?.base_url, "https://one.example/v1");
        normalized.base_url = "https://two.example/v1".into();
        let changed = engine.save(normalized)?;
        assert!(changed.suspended_models().is_empty());
        assert!(engine.choices(Purpose::Research).is_empty());
        assert!(engine.resolve(Purpose::Research, project, None).is_err());
        assert!(engine.resolve(Purpose::Research, project, Some(route)).is_err());
        Ok(())
    }

    #[test]
    fn refreshed_catalog_rejects_stale_additions_but_honors_removal_after_suspension() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::load(Store::open(&dir.path().join("data"))?)?;
        let service = Service::OpenAi.draft()?;
        let id = service.id;
        let permit = catalog_permit(&service, &Gate::default(), Scope::default())?;
        engine.enable(service, None, permit)?;
        let grant = engine.registry().provider(id)?.catalog_revision().unwrap();
        let both = Arc::new(vec!["a".into(), "b".into()]);
        engine.reconcile_catalog(id, grant, &both)?;
        engine.set_model(id, grant, "a", ModelChange::Listed)?;
        let mut stale = engine.registry().provider(id)?.clone();
        stale.set_model_enabled("b", true);
        // The membership changed without changing any currently enabled ID.
        engine.reconcile_catalog(id, grant, &Arc::new(vec!["a".into()]))?;
        assert!(engine.save(stale).is_err());
        assert!(engine.set_model(id, grant, "b", ModelChange::Listed).is_err());
        assert!(engine.set_model(id, grant, "b", ModelChange::Manual).is_err());
        assert_eq!(engine.registry().provider(id)?.models, ["a"]);
        // The user's uncheck arrives after the selected model moved to the suspended set.
        engine.reconcile_catalog(id, grant, &Arc::new(Vec::new()))?;
        engine.set_model(id, grant, "a", ModelChange::Disable)?;
        engine.reconcile_catalog(id, grant, &both)?;
        assert!(engine.choices(Purpose::Research).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn catalog_only_lists_after_opt_in_and_never_activates_an_advertised_model() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut service = Service::Local.draft()?;
        service.base_url = format!("http://{}/v1/", listener.local_addr()?);
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("data"))?;
        let engine = Engine::load(store.clone())?;
        let saved = engine.save(service)?;
        assert_eq!(saved.catalog_revision(), None);
        tokio::select! {
            result = engine.0.gateway.list_models(&saved) => assert!(result.is_err()),
            _ = listener.accept() => panic!("saving a provider did not grant network access"),
        }

        let scope = Scope::default();
        let project = scope.project_id;
        let permit = catalog_permit(&saved, &Gate::default(), scope)?;
        engine.enable(saved.clone(), None, permit)?;
        let engine = Engine::load(store)?;
        let grant = engine.registry().provider(saved.id)?.catalog_revision().unwrap();
        let server = tokio::spawn(async move {
            for (status, body) in [
                (200, r#"{"data":[{"id":"b/c"},{"id":"a"},{"id":"a"}]}"#),
                (200, r#"{"data":[],"has_more":false}"#),
                (404, r#"{"error":"no listing endpoint"}"#),
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                    assert_ne!(socket.read_buf(&mut bytes).await.unwrap(), 0);
                }
                let wire = String::from_utf8(bytes).unwrap();
                assert!(wire.starts_with("GET /v1/models HTTP/1.1\r\n"));
                assert!(wire.ends_with("\r\n\r\n"));
                assert!(!wire.to_ascii_lowercase().contains("authorization:"));
                assert!(!wire.contains(&project.to_string()));
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let ids = engine.catalog(saved.id, grant, CancellationToken::new()).await?;
        assert_eq!(ids.as_slice(), ["a", "b/c"]);
        assert!(engine.choices(Purpose::Research).is_empty());
        let mut selected = engine.registry().provider(saved.id)?.clone();
        selected.models.push("b/c".into());
        let selected = engine.save(selected)?;
        assert_eq!(selected.catalog_revision(), Some(grant));
        let route = ModelRoute { provider_id: saved.id, model_id: "b/c".into() };
        assert_eq!(engine.choices(Purpose::Research)[0].1, route);
        engine.select(Purpose::Research, Some(project), Some(route.clone()))?;
        let frozen = engine.resolve(Purpose::Research, project, None)?;
        assert!(engine.catalog(saved.id, grant, CancellationToken::new()).await?.is_empty());
        assert!(engine.choices(Purpose::Research).is_empty());
        assert!(engine.set_model(saved.id, grant, "b/c", ModelChange::Listed).is_err());
        assert_eq!(engine.registry().provider(saved.id)?.suspended_models(), ["b/c"]);
        assert!(engine.registry().check(&frozen).is_err());
        assert!(engine.resolve(Purpose::Research, project, None).is_err());
        assert_eq!(engine.registry().assigned(Purpose::Research, Some(project)), Some(&route));
        engine.reconcile_catalog(saved.id, grant, &ids)?;
        assert_eq!(engine.resolve(Purpose::Research, project, None)?.model_id, "b/c");
        assert!(matches!(
            engine.catalog(saved.id, grant, CancellationToken::new()).await,
            Err(DeskError::Protocol(_))
        ));
        server.await.unwrap();
        assert!(engine.set_model(saved.id, grant, "a", ModelChange::Listed).is_err());
        let manual = engine.set_model(saved.id, grant, "manual-id", ModelChange::Manual)?;
        assert!(manual.models.iter().any(|id| id == "manual-id"));
        let mut disabled = engine.registry().provider(saved.id)?.clone();
        disabled.disable_catalog();
        engine.save(disabled)?;
        assert!(engine.choices(Purpose::Research).is_empty());
        assert!(engine.reconcile_catalog(saved.id, grant, &ids).is_err());
        assert!(engine.resolve(Purpose::Research, project, Some(route)).is_err());
        Ok(())
    }

    #[test]
    fn catalog_consent_cannot_follow_an_edited_target_or_revoked_approval() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::load(Store::open(&dir.path().join("data"))?)?;
        let mut custom = Service::CustomMessages.draft()?;
        custom.base_url = "https://messages.example.org/v1".into();
        custom.workspace = Some("ws_first".into());
        let gate = Gate::default();
        let permit = catalog_permit(&custom, &gate, Scope::default())?;
        let mut changed = custom.clone();
        changed.workspace = Some("ws_other".into());
        assert!(engine.enable(changed, None, permit).is_err());
        let scope = Scope::default();
        let task = scope.task_id;
        let revoked = catalog_permit(&custom, &gate, scope)?;
        gate.cancel(task);
        assert!(engine.enable(custom.clone(), None, revoked).is_err());
        assert!(engine.registry().provider(custom.id).is_err());
        let permit = catalog_permit(&custom, &gate, Scope::default())?;
        engine.enable(custom.clone(), None, permit)?;
        let mut edited = engine.registry().provider(custom.id)?.clone();
        edited.models.push("team/chat".into());
        let mut edited = engine.save(edited)?;
        edited.base_url = "https://another.example.org/v1".into();
        let old_grant = edited.catalog_revision().unwrap();
        let disabled = engine.save(edited)?;
        assert_eq!(disabled.catalog_revision(), None);
        assert!(engine.choices(Purpose::Notes).is_empty());
        let permit = catalog_permit(&disabled, &gate, Scope::default())?;
        engine.enable(disabled, None, permit)?;
        let new_grant = engine.registry().provider(custom.id)?.catalog_revision().unwrap();
        engine.reconcile_catalog(custom.id, new_grant, &Arc::new(vec!["team/chat".into()]))?;
        assert!(engine.set_model(custom.id, old_grant, "team/chat", ModelChange::Listed).is_err());
        assert!(engine.choices(Purpose::Notes).is_empty());
        Ok(())
    }
}
