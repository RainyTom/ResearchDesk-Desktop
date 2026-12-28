//! Policy and persisted settings. No credentials or live sockets are serializable.
use crate::{
    ActiveModel, Weights,
    catalog::{self, TranslationPreset},
};
use rd_core::{
    DeskError, Disclosure, Effect, ProjectId, ProviderId, ProviderKind, Purpose, ReasoningEffort, Result, RouteSnapshot,
};
use rd_platform::Permit;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use url::{Host, Url};

/// A named service. Only active, explicitly selected IDs are exposed in `models`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: ProviderId,
    pub kind: ProviderKind,
    pub label: String,
    pub base_url: String,
    pub revision: u64,
    pub workspace: Option<String>,
    pub models: Vec<String>,
    pub translation_only: bool,
    pub weights: Option<Weights>,
    key_bound: bool,
    #[serde(default)]
    session_only: bool,
    // Legacy manual choices confer no permission to connect in the background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog: Option<Box<RouteSnapshot>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    suspended: Vec<String>,
}

/// Stable choice; resolution adds current service revision, address and weight digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRoute {
    pub provider_id: ProviderId,
    pub model_id: String,
}

/// Persisted defaults and overrides; absence means inherit, not try another service on failure.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Assignments {
    defaults: BTreeMap<Purpose, ModelRoute>,
    projects: BTreeMap<ProjectId, BTreeMap<Purpose, ModelRoute>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    efforts: BTreeMap<ProviderId, BTreeMap<String, ReasoningEffort>>,
}

impl Assignments {
    /// An offline or suspended API is still an explicit choice, not permission to switch.
    pub fn has_assignment(&self, purpose: Purpose) -> bool {
        self.defaults.contains_key(&purpose)
            || self.projects.values().any(|routes| routes.contains_key(&purpose))
    }

    /// Whether the project owns an explicit model assignment, even if its service is offline.
    pub fn has_project_routes(&self, id: ProjectId) -> bool {
        self.projects
            .get(&id)
            .is_some_and(|routes| !routes.is_empty())
    }
}

/// Validated registry with copy-on-edit semantics for storage and in-flight requests.
#[derive(Clone, Default)]
pub struct Registry {
    providers: BTreeMap<ProviderId, Provider>,
    assignments: Assignments,
}

fn endpoint(kind: ProviderKind, raw: &str) -> Result<String> {
    let invalid = || {
        DeskError::Invalid(
            rd_core::tr!("Enter an HTTPS URL without credentials, query or fragment. Local endpoints must use 127.0.0.1 or [::1].", "请填写无凭据、查询串或片段的 HTTPS 地址；本机接口须用 127.0.0.1 或 [::1]").into(),
        )
    };
    if raw.contains(['@', '\\', '?', '#'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || !raw.contains("://")
        || raw.split('/').any(|s| matches!(s, "." | ".."))
    {
        return Err(invalid());
    }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let Some(host) = url.host() else {
        return Err(invalid());
    };
    if url.port() == Some(0) || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    let loopback = match host {
        Host::Ipv4(ip) if ip == std::net::Ipv4Addr::LOCALHOST => true,
        Host::Ipv6(ip) if ip.is_loopback() => true,
        Host::Ipv4(ip) if ip.is_loopback() => return Err(invalid()),
        Host::Ipv6(ip) if ip.to_ipv4().is_some_and(|v4| v4.is_loopback()) => return Err(invalid()),
        Host::Domain(name)
            if name.trim_end_matches('.').rsplit('.').next() == Some("localhost") =>
        {
            return Err(invalid());
        }
        _ => false,
    };
    match kind {
        ProviderKind::LocalEndpoint if loopback && matches!(url.scheme(), "http" | "https") => {}
        ProviderKind::OpenAiChat | ProviderKind::AnthropicMessages
            if !loopback && url.scheme() == "https" => {}
        _ => return Err(invalid()),
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 256
        || id.split('/').any(|part| matches!(part, "" | "." | ".."))
        || !id
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.:/+@".contains(c))
    {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Invalid model ID. Check the ID on the server.",
                "模型标识无效，请核对服务端的模型 ID"
            )
            .into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_workspace(workspace: &str) -> Result<()> {
    if workspace.is_empty()
        || workspace.len() > 128
        || !workspace
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Check the Anthropic workspace ID.",
                "请核对 Anthropic 工作区 ID"
            )
            .into(),
        ));
    }
    Ok(())
}

fn managed_model_id(weights: &Weights, label: &str) -> String {
    let index = TranslationPreset::identify(weights).map_or_else(
        || catalog::is_index(label),
        |preset| preset == TranslationPreset::Index,
    );
    let prefix = if index {
        TranslationPreset::Index.name()
    } else {
        "gguf"
    };
    format!("{prefix}-{}", &weights.sha.to_string()[..16])
}

impl Provider {
    /// Create a new endpoint draft without network I/O; rejects unsafe base URLs.
    pub fn remote(kind: ProviderKind, label: &str, base_url: &str) -> Result<Self> {
        let mut provider = Self {
            id: ProviderId::new(),
            kind,
            label: label.trim().to_owned(),
            base_url: base_url.into(),
            revision: 0,
            workspace: None,
            models: Vec::new(),
            translation_only: false,
            weights: None,
            key_bound: false,
            session_only: false,
            catalog: None,
            suspended: Vec::new(),
        };
        provider.normalize()?;
        Ok(provider)
    }

    /// Reference verified local bytes in place. A random server alias never becomes the saved ID.
    pub fn managed(weights: Weights, translation_only: bool) -> Result<Self> {
        let label = weights
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| {
                DeskError::Invalid(
                    rd_core::tr!(
                        "Cannot display the model file name. Select the GGUF again.",
                        "模型文件名无法显示，请重新选择 GGUF"
                    )
                    .into(),
                )
            })?;
        let mut provider = Self {
            id: ProviderId::new(),
            kind: ProviderKind::ManagedGguf,
            label: label.to_owned(),
            base_url: String::new(),
            revision: 0,
            workspace: None,
            models: vec![managed_model_id(&weights, label)],
            translation_only,
            weights: Some(weights),
            key_bound: false,
            session_only: false,
            catalog: None,
            suspended: Vec::new(),
        };
        provider.normalize()?;
        Ok(provider)
    }

    /// Stable non-secret account discriminator, including for identical service labels and URLs.
    pub fn caption(&self) -> String {
        format!("#{:08x} · {}", self.id.0.as_fields().0, self.label)
    }

    /// True for translation-specialized weights regardless of the user-selected import flag.
    pub fn forced_translation(&self) -> bool {
        self.weights.as_ref().is_some_and(catalog::translation_only)
    }

    /// Whether a separately stored key is required for this exact endpoint.
    pub fn key_bound(&self) -> bool {
        self.key_bound
    }

    /// A session binding must not fall back to an older OS credential on the next launch.
    pub fn session_only(&self) -> bool {
        self.session_only
    }

    /// The metadata grant changes only on opt-in or key rotation, not on model switches.
    pub fn catalog_revision(&self) -> Option<u64> {
        self.catalog.as_ref().map(|route| route.revision)
    }

    fn catalog_route(&self) -> Result<RouteSnapshot> {
        if self.kind == ProviderKind::ManagedGguf {
            return Err(DeskError::Denied(
                rd_core::tr!("Managed models have no upstream catalog.", "托管模型没有上游目录").into(),
            ));
        }
        Ok(RouteSnapshot {
            provider_id: self.id,
            kind: self.kind,
            base_url: self.base_url.clone(),
            revision: self.revision,
            model_id: String::new(),
            weights: None,
            workspace: self.workspace.clone(),
        })
    }

    /// Freeze the canonical destination. An empty request set cannot mint an inference ticket.
    pub fn catalog_disclosure(&self) -> Result<Disclosure> {
        let mut draft = self.clone();
        draft.normalize()?;
        let route = draft.catalog_route()?;
        Ok(Disclosure {
            description: rd_core::trf!(
                "Allow automatic GET {}/models with this endpoint’s key, if bound. No prompts or project data.",
                "允许自动 GET {}/models，使用此端点绑定的密钥（如有）。不发送提示词或课题材料。",
                route.base_url
            ),
            route,
            requests: Vec::new(),
        })
    }

    /// Revoke listing and routing, retaining the user's choices separately from live routes.
    pub fn disable_catalog(&mut self) {
        self.catalog = None;
        self.suspended.append(&mut self.models);
    }

    /// Previously selected IDs not currently available for dispatch.
    pub fn suspended_models(&self) -> &[String] {
        &self.suspended
    }

    /// Change just this choice. Registry registration validates the ID before publication.
    pub fn set_model_enabled(&mut self, id: &str, enabled: bool) {
        self.suspended.retain(|model| model != id);
        if enabled {
            if !self.models.iter().any(|model| model == id) {
                self.models.push(id.to_owned());
            }
        } else {
            self.models.retain(|model| model != id);
        }
    }

    /// Reconcile a sorted, complete listing with prior selections only. Never adopt new IDs.
    pub fn reconciled_catalog(&self, ids: &[String]) -> Option<Self> {
        let available = |id: &String| ids.binary_search(id).is_ok();
        if self.catalog.is_none()
            || (self.models.iter().all(available) && !self.suspended.iter().any(available))
        {
            return None;
        }
        let mut next = self.clone();
        let selected = std::mem::take(&mut next.models)
            .into_iter()
            .chain(std::mem::take(&mut next.suspended));
        (next.models, next.suspended) = selected.partition(available);
        Some(next)
    }

    fn normalize(&mut self) -> Result<()> {
        self.label = self.label.trim().to_owned();
        if self.label.is_empty() || self.label.chars().any(char::is_control) {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Enter a recognizable provider name.",
                    "请填写可辨认的服务名称"
                )
                .into(),
            ));
        }
        if let Some(workspace) = self.workspace.as_deref() {
            let trimmed = workspace.trim();
            if trimmed.is_empty() {
                self.workspace = None;
            } else if trimmed.len() != workspace.len() {
                self.workspace = Some(trimmed.to_owned());
            }
        }
        if let Some(workspace) = self.workspace.as_deref() {
            if self.kind != ProviderKind::AnthropicMessages {
                return Err(DeskError::Invalid(
                    rd_core::tr!(
                        "Only Anthropic supports workspace IDs.",
                        "仅 Anthropic 支持工作区 ID"
                    )
                    .into(),
                ));
            }
            validate_workspace(workspace)?;
        }
        for id in self.models.iter().chain(&self.suspended) {
            validate_id(id)?;
        }
        let mut seen = BTreeSet::new();
        self.models.retain(|id| seen.insert(id.clone()));
        self.suspended.retain(|id| seen.insert(id.clone()));
        match (&self.weights, self.kind) {
            (Some(weights), ProviderKind::ManagedGguf)
                if self.models.len() == 1
                    && self.base_url.is_empty()
                    && weights.path.is_absolute()
                    && !self.key_bound =>
            {
                self.translation_only |= catalog::translation_only(weights);
            }
            (None, kind) if kind != ProviderKind::ManagedGguf => {
                self.base_url = endpoint(kind, &self.base_url)?;
            }
            _ => {
                return Err(DeskError::Invalid(
                    rd_core::tr!(
                        "Model source does not match the provider type. Update the configuration.",
                        "模型来源与服务类型不匹配，请重新配置"
                    )
                    .into(),
                ));
            }
        }
        Ok(())
    }

    /// Role restrictions for an active model ID, independent of any request approval.
    pub fn allows(&self, purpose: Purpose, id: &str) -> bool {
        purpose == Purpose::Translate
            || (!self.translation_only && !catalog::is_translation_name(id))
    }
}

fn conflict() -> DeskError {
    DeskError::Conflict(
        rd_core::tr!(
            "Model or endpoint changed. Select again and confirm before sending.",
            "模型或端点已变化，请重新选择并确认本次发送"
        )
        .into(),
    )
}

impl Registry {
    /// Revalidate persisted records, preserving revisions and unresolved assignments.
    pub fn load(providers: Vec<Provider>, assignments: Assignments) -> Result<Self> {
        let mut registry = Self {
            providers: BTreeMap::new(),
            assignments,
        };
        for mut provider in providers {
            provider.normalize()?;
            if let Some(grant) = &provider.catalog {
                let mut expected = provider.catalog_route()?;
                expected.revision = grant.revision;
                if grant.revision == 0 || grant.revision > provider.revision || **grant != expected {
                    return Err(conflict());
                }
            }
            // Older imports selected the prompt by filename alone. Repair only exact bindings.
            if let Some(weights) = &provider.weights
                && let Some(preset) = TranslationPreset::identify(weights)
                && (preset == TranslationPreset::Index) != catalog::is_index(&provider.models[0])
            {
                let corrected = managed_model_id(weights, &provider.label);
                let assignments = &mut registry.assignments;
                for route in assignments.defaults.values_mut().chain(
                    assignments.projects.values_mut().flat_map(|routes| routes.values_mut()),
                ) {
                    if route.provider_id == provider.id && route.model_id == provider.models[0] {
                        route.model_id.clone_from(&corrected);
                    }
                }
                provider.models[0] = corrected;
            }
            if provider.revision == 0 || registry.providers.insert(provider.id, provider).is_some()
            {
                return Err(DeskError::Invalid(
                    rd_core::tr!(
                        "Corrupt or duplicate provider revision. Check model settings.",
                        "服务版本损坏或重复，请检查模型设置"
                    )
                    .into(),
                ));
            }
        }
        Ok(registry)
    }

    /// Borrow all provider records, including stopped managed models.
    pub fn providers(&self) -> impl Iterator<Item = &Provider> {
        self.providers.values()
    }

    /// Borrow one provider, failing instead of silently picking another.
    pub fn provider(&self, id: ProviderId) -> Result<&Provider> {
        self.providers.get(&id).ok_or_else(|| {
            DeskError::Missing(
                rd_core::tr!(
                    "Provider not found. Select another in Models.",
                    "服务不存在，请打开模型中心重新选择"
                )
                .into(),
            )
        })
    }

    /// Insert or revise a provider. Endpoint edits require an explicit new credential binding.
    pub fn register(&mut self, provider: Provider) -> Result<Provider> {
        self.register_with(provider, None)
    }

    /// Consume one metadata-only opt-in, bound to this exact service and draft revision.
    pub fn enable_catalog(&mut self, provider: Provider, permit: Permit) -> Result<Provider> {
        self.register_with(provider, Some(permit))
    }

    fn register_with(&mut self, mut provider: Provider, permit: Option<Permit>) -> Result<Provider> {
        provider.normalize()?;
        let old = self.providers.get(&provider.id);
        if old.map_or(0, |p| p.revision) != provider.revision {
            return Err(conflict());
        }
        if let Some(previous) = old
            && (previous.base_url != provider.base_url
                || previous.kind != provider.kind
                || previous.workspace != provider.workspace)
        {
            // Manual and suspended choices belong to the original normalized destination too.
            provider.models.clear();
            provider.suspended.clear();
            provider.catalog = None;
        }
        if let Some(permit) = permit {
            let mut route = provider.catalog_route()?;
            if permit.cancellation_token().is_cancelled()
                || !permit.scope().revisions.is_empty()
                || !matches!(permit.effect(), Effect::Send(d) if d.requests.is_empty() && d.route == route)
            {
                return Err(conflict());
            }
            route.revision = provider.revision.checked_add(1).ok_or_else(conflict)?;
            provider.catalog = Some(Box::new(route));
        } else if provider.catalog.is_some()
            && provider.catalog.as_deref() != old.and_then(|p| p.catalog.as_deref())
        {
            return Err(conflict());
        }
        provider.key_bound = old.is_some_and(|p| {
            p.key_bound && p.base_url == provider.base_url && p.kind == provider.kind
        });
        provider.session_only = provider.key_bound && old.is_some_and(|p| p.session_only);
        if old != Some(&provider) {
            provider.revision = provider.revision.checked_add(1).ok_or_else(conflict)?;
            self.providers.insert(provider.id, provider.clone());
        }
        Ok(provider)
    }

    /// Rotate a binding even when replacing one key with another. No key is retained here.
    pub fn bind_key(&mut self, id: ProviderId, bound: bool) -> Result<()> {
        let p = self.providers.get_mut(&id).ok_or_else(conflict)?;
        if p.kind == ProviderKind::ManagedGguf {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Managed services use only the temporary key for this launch.",
                    "托管服务仅使用本次启动的临时密钥"
                )
                .into(),
            ));
        }
        p.revision = p.revision.checked_add(1).ok_or_else(conflict)?;
        if let Some(grant) = &mut p.catalog {
            grant.revision = p.revision;
        }
        p.key_bound = bound;
        p.session_only = false;
        Ok(())
    }

    /// Persist only the requirement for a volatile credential, not the credential itself.
    pub fn bind_session_key(&mut self, id: ProviderId) -> Result<()> {
        self.bind_key(id, true)?;
        self.providers
            .get_mut(&id)
            .ok_or_else(conflict)?
            .session_only = true;
        Ok(())
    }

    /// Return the persisted assignment data, separate from provider records.
    pub fn assignments(&self) -> &Assignments {
        &self.assignments
    }

    /// Return the explicit choice for a scope, without inheritance. Nil has no project assignment.
    pub fn assigned(&self, purpose: Purpose, project: Option<ProjectId>) -> Option<&ModelRoute> {
        match project {
            None => self.assignments.defaults.get(&purpose),
            Some(id) if !id.0.is_nil() => self.assignments.projects.get(&id)?.get(&purpose),
            Some(_) => None,
        }
    }

    /// Local assistant preference only. No setting changes the provider revision or translation route.
    pub fn effort(&self, id: ProviderId, model: &str) -> ReasoningEffort {
        let Some(&effort) = self.assignments.efforts.get(&id).and_then(|models| models.get(model)) else {
            return ReasoningEffort::Default;
        };
        if self.providers.get(&id).is_some_and(|p| {
            ReasoningEffort::chat_levels(p.kind, &p.base_url, model).contains(&effort)
        }) {
            effort
        } else {
            ReasoningEffort::Default
        }
    }

    /// Only enabled general-purpose routes can acquire a native reasoning override.
    pub fn set_effort(&mut self, route: &ModelRoute, effort: ReasoningEffort) -> Result<()> {
        let provider = self.select(Purpose::Research, route)?;
        if !ReasoningEffort::chat_levels(provider.kind, &provider.base_url, &route.model_id).contains(&effort) {
            return Err(conflict());
        }
        let efforts = &mut self.assignments.efforts;
        if effort == ReasoningEffort::Default {
            if let Some(models) = efforts.get_mut(&route.provider_id) {
                models.remove(&route.model_id);
                if models.is_empty() {
                    efforts.remove(&route.provider_id);
                }
            }
        } else {
            efforts.entry(route.provider_id).or_default().insert(route.model_id.clone(), effort);
        }
        Ok(())
    }

    /// Set or clear a user default or real project choice. Reject nil project IDs and invalid routes.
    pub fn choose(
        &mut self,
        purpose: Purpose,
        project: Option<ProjectId>,
        route: Option<ModelRoute>,
    ) -> Result<()> {
        if project.is_some_and(|id| id.0.is_nil()) {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Select a project first or use your default settings.",
                    "请先选择课题，或改用用户默认设置"
                )
                .into(),
            ));
        }
        if let Some(route) = &route {
            self.select(purpose, route)?;
        }
        let map = match project {
            None => &mut self.assignments.defaults,
            Some(id) => self.assignments.projects.entry(id).or_default(),
        };
        match route {
            Some(route) => {
                map.insert(purpose, route);
            }
            None => {
                map.remove(&purpose);
            }
        }
        Ok(())
    }

    /// Display names and stable choices, without dispatching any model-list probes.
    pub fn choices(&self, purpose: Purpose) -> Vec<(String, ModelRoute)> {
        let mut choices = Vec::new();
        for provider in self.providers() {
            for id in &provider.models {
                if provider.allows(purpose, id) {
                    choices.push((
                        format!("{} · {id}", provider.caption()),
                        ModelRoute {
                            provider_id: provider.id,
                            model_id: id.clone(),
                        },
                    ));
                }
            }
        }
        choices.sort_by(|a, b| a.0.cmp(&b.0));
        choices
    }

    fn select(&self, purpose: Purpose, route: &ModelRoute) -> Result<&Provider> {
        let p = self.provider(route.provider_id)?;
        if !p.models.contains(&route.model_id) {
            return Err(conflict());
        }
        if !p.allows(purpose, &route.model_id) {
            return Err(DeskError::Denied(
                rd_core::tr!("This model is for translation only. Choose a general-purpose model for this task.", "该模型仅适用于翻译，请为此用途选择通用模型").into(),
            ));
        }
        Ok(p)
    }

    /// Resolve endpoint-only choices. Managed models also require a live gateway session.
    pub fn resolve(
        &self,
        purpose: Purpose,
        project: ProjectId,
        once: Option<ModelRoute>,
    ) -> Result<RouteSnapshot> {
        self.snapshot(purpose, project, once, None)
    }

    pub(crate) fn snapshot(
        &self,
        purpose: Purpose,
        project: ProjectId,
        once: Option<ModelRoute>,
        active: Option<&ActiveModel>,
    ) -> Result<RouteSnapshot> {
        let choice = once
            .as_ref()
            .or_else(|| self.assigned(purpose, Some(project)))
            .or_else(|| self.assigned(purpose, None))
            .ok_or_else(|| {
                DeskError::Missing(
                    rd_core::tr!(
                        "No model selected for this task. Choose one in Models.",
                        "尚未选择此用途的模型，请打开模型中心设置"
                    )
                    .into(),
                )
            })?;
        let p = self.select(purpose, choice)?;
        let base_url = if let Some(weights) = &p.weights {
            let running = active
                .filter(|a| a.provider_id == p.id && a.sha == weights.sha)
                .ok_or_else(|| {
                    DeskError::Unavailable(
                        rd_core::tr!(
                            "Start the selected local model in Models.",
                            "请在模型中心启动所选本地模型"
                        )
                        .into(),
                    )
                })?;
            running.base_url.clone()
        } else {
            p.base_url.clone()
        };
        Ok(RouteSnapshot {
            provider_id: p.id,
            kind: p.kind,
            base_url,
            revision: p.revision,
            model_id: choice.model_id.clone(),
            weights: p.weights.as_ref().map(|w| w.sha),
            workspace: p.workspace.clone(),
        })
    }

    /// Check every frozen provider field. A live managed address is also checked by the gateway.
    pub fn check(&self, snapshot: &RouteSnapshot) -> Result<&Provider> {
        let p = self.provider(snapshot.provider_id)?;
        if p.kind != snapshot.kind
            || p.revision != snapshot.revision
            || !p.models.contains(&snapshot.model_id)
            || p.workspace != snapshot.workspace
            || p.weights.as_ref().map(|w| w.sha) != snapshot.weights
            || (p.kind != ProviderKind::ManagedGguf && p.base_url != snapshot.base_url)
        {
            return Err(conflict());
        }
        Ok(p)
    }
}
