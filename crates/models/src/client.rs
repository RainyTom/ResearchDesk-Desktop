//! Single gateway: outbound inference consumes a platform ticket immediately before dispatch.
use crate::catalog::{self, TranslationPreset};
use crate::managed::Managed;
use crate::route::{validate_id, validate_workspace};
use crate::{ModelRoute, Provider, Registry, anthropic, openai};
use rd_core::{
    BlockRequest, DeskError, Message, ModelReply, ModelRequest, OutputDetails, ProjectId,
    ProviderKind, Purpose, ReasoningEffort, Result, RouteSnapshot, Usage,
};
use rd_platform::{CallPermit, Credentials};
use reqwest::{
    Client, Response,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};
use tokio_util::sync::CancellationToken;

mod limits;

/// Shared immutable settings snapshots, pooled HTTP connections and one owned inference process.
#[derive(Clone)]
pub struct Gateway {
    registry: Arc<RwLock<Arc<Registry>>>,
    credentials: Credentials,
    cloud: Client,
    pub(crate) direct: Client,
    pub(crate) managed: Arc<Managed>,
}

fn http(direct: bool) -> Result<Client> {
    let builder = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false);
    let builder = if direct {
        builder.no_proxy()
    } else {
        builder.https_only(true)
    };
    builder.build().map_err(|_| {
        DeskError::Unavailable(
            rd_core::tr!(
                "Cannot initialize the model connection. Check system TLS settings.",
                "无法初始化模型连接，请检查系统 TLS 配置"
            )
            .into(),
        )
    })
}

impl Gateway {
    /// Build clients without probing endpoints, reading credentials or starting any process.
    pub fn new(registry: Registry, credentials: Credentials) -> Result<Self> {
        Ok(Self {
            registry: Arc::new(RwLock::new(Arc::new(registry))),
            credentials,
            cloud: http(false)?,
            direct: http(true)?,
            managed: Arc::default(),
        })
    }

    /// Cheap current snapshot. No lock is held while consumers read, render or await.
    pub fn registry(&self) -> Arc<Registry> {
        self.registry
            .read()
            .expect("settings lock poisoned")
            .clone()
    }

    /// Publish a validated registry to all clones. Outstanding network calls keep their old route.
    pub fn install(&self, next: Registry) {
        *self.registry.write().expect("settings lock poisoned") = Arc::new(next);
    }

    /// Resolve once, project, then default. Missing or stopped services are errors, never fallbacks.
    pub fn resolve(
        &self,
        purpose: Purpose,
        project: ProjectId,
        once: Option<ModelRoute>,
    ) -> Result<RouteSnapshot> {
        self.registry()
            .snapshot(purpose, project, once, self.active().as_ref())
    }

    fn client(&self, kind: ProviderKind) -> &Client {
        match kind {
            ProviderKind::LocalEndpoint | ProviderKind::ManagedGguf => &self.direct,
            _ => &self.cloud,
        }
    }

    async fn secret(&self, provider: &Provider) -> Result<Option<String>> {
        if !provider.key_bound() {
            return Ok(None);
        }
        let credentials = self.credentials.clone();
        let id = provider.id;
        let endpoint = provider.base_url.clone();
        let session_only = provider.session_only();
        let key = tokio::task::spawn_blocking(move || {
            if session_only && !credentials.session_only(id, &endpoint) {
                return Err(DeskError::Missing(
                    rd_core::tr!(
                        "Previous session key expired. Reconnect the key before sending.",
                        "上次的会话密钥已失效，请重新绑定后再发送"
                    )
                    .into(),
                ));
            }
            credentials.get(id, &endpoint)
        })
        .await
        .map_err(|_| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "Credential service not responding. Reconnect the key.",
                    "凭据服务无响应，请重新绑定密钥"
                )
                .into(),
            )
        })??;
        key.map(Some).ok_or_else(|| {
            DeskError::Missing(
                rd_core::tr!(
                    "Endpoint key unavailable. Reconnect it in Models.",
                    "此端点的密钥不可用，请在模型中心重新绑定"
                )
                .into(),
            )
        })
    }

    /// Fetch metadata only for the registered opt-in. Never post a prompt or follow a server URL.
    pub async fn list_models(&self, provider: &Provider) -> Result<Vec<String>> {
        let grant = provider.catalog_revision().ok_or_else(|| {
            DeskError::Missing(
                rd_core::tr!(
                    "Enable this provider to allow automatic model listing.",
                    "请启用此服务以允许自动获取模型列表。"
                )
                .into(),
            )
        })?;
        if self.registry().provider(provider.id)? != provider {
            return Err(changed());
        }
        let still_authorized = || -> Result<()> {
            if self.registry().provider(provider.id)?.catalog_revision() != Some(grant) {
                return Err(changed());
            }
            Ok(())
        };
        let key = self.secret(provider).await?;
        let endpoint = format!("{}/models", provider.base_url);
        let mut ids = Vec::new();
        let mut cursors = HashSet::new();
        let mut after: Option<String> = None;
        loop {
            still_authorized()?;
            let mut req = self
                .client(provider.kind)
                .get(endpoint.as_str())
                .timeout(Duration::from_secs(25))
                .headers(headers(
                    provider.kind,
                    key.as_deref(),
                    provider.workspace.as_deref(),
                )?);
            if let Some(id) = after.as_deref() {
                req = req.query(&[("after_id", id)]);
            }
            let response = req.send().await.map_err(|e| network(&e, provider.kind))?;
            if matches!(response.status().as_u16(), 404 | 405 | 501) {
                return Err(DeskError::Protocol(
                    rd_core::tr!(
                        "GET /models is not available on this endpoint.",
                        "此端点不提供 GET /models。"
                    )
                    .into(),
                ));
            }
            let value = response_json(response, provider.kind).await?;
            still_authorized()?;
            let page = catalog_ids(&value, key.as_deref())?;
            if ids.len() + page.len() > 16_384 {
                return Err(incomplete_catalog());
            }
            if value.get("has_more").and_then(Value::as_bool) != Some(true) {
                // A complete empty list revokes previously available models. A missing
                // listing interface or malformed page is a different outcome.
                if ids.is_empty() {
                    return Ok(page);
                }
                ids.extend(page);
                return Ok(ids);
            }
            // A partial catalog must never deactivate models missing from just the first page.
            let last = value["last_id"].as_str().ok_or_else(incomplete_catalog)?;
            if provider.kind != ProviderKind::AnthropicMessages
                || page.last().map(String::as_str) != Some(last)
                || cursors.len() >= 31
                || !cursors.insert(last.to_owned())
            {
                return Err(incomplete_catalog());
            }
            after = Some(last.to_owned());
            ids.extend(page);
        }
    }

    /// Consume exactly one frozen request. Cancellation drops pending network or queue work.
    pub async fn complete(
        &self,
        permit: CallPermit,
        cancel: CancellationToken,
    ) -> Result<ModelReply> {
        self.complete_with(permit, cancel, None).await
    }

    /// Consume one approved translation ticket. Temperature is in tenths (0..=10);
    /// invalid settings fail before any credential lookup or network request.
    pub async fn complete_translation(
        &self,
        ticket: CallPermit,
        cancel: CancellationToken,
        temperature: u8,
    ) -> Result<ModelReply> {
        if temperature > 10 {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Translation temperature must be between 0.0 and 1.0.",
                    "翻译温度须在 0.0 至 1.0 之间。"
                )
                .into(),
            ));
        }
        self.complete_with(ticket, cancel, Some(f64::from(temperature) / 10.0))
            .await
    }

    async fn complete_with(
        &self,
        permit: CallPermit,
        cancel: CancellationToken,
        temperature: Option<f64>,
    ) -> Result<ModelReply> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DeskError::Cancelled),
            result = self.dispatch(permit, temperature) => result,
        }
    }

    async fn dispatch(&self, permit: CallPermit, temperature: Option<f64>) -> Result<ModelReply> {
        let registry = self.registry();
        let provider = registry.check(permit.route())?;
        if let Some(effort) = permit.effort() {
            let route = permit.route();
            if temperature.is_some()
                || registry.effort(route.provider_id, &route.model_id) != effort
                || !ReasoningEffort::chat_levels(route.kind, &route.base_url, &route.model_id)
                    .contains(&effort)
            {
                return Err(changed());
            }
        }
        if provider.kind == ProviderKind::ManagedGguf {
            return self.complete_managed(permit, temperature).await;
        }
        let secret = self.secret(provider).await?;
        self.send(permit, secret.as_deref(), None, temperature)
            .await
    }

    pub(crate) async fn send(
        &self,
        permit: CallPermit,
        secret: Option<&str>,
        alias: Option<&str>,
        temperature: Option<f64>,
    ) -> Result<ModelReply> {
        let effort = permit.effort();
        let (route, request) = permit.redeem().await?;
        let registry = self.registry();
        registry.check(&route)?;
        if effort.is_some_and(|level| level != registry.effort(route.provider_id, &route.model_id))
        {
            return Err(changed());
        }
        let (path, body) = wire_request(
            &route,
            &request,
            alias,
            temperature,
            effort.unwrap_or_default(),
        )?;
        let req = self
            .client(route.kind)
            .post(format!("{}/{path}", route.base_url))
            .headers(headers(route.kind, secret, route.workspace.as_deref())?)
            .json(&body);
        let started = Instant::now();
        let response = req.send().await.map_err(|e| network(&e, route.kind))?;
        let windows = limits::windows(
            response.headers(),
            route.kind,
            secret.is_some(),
            SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_secs(),
        );
        let value = response_json(response, route.kind).await?;
        let mut reply = checked_reply(&value, &route, secret, alias)?;
        let metrics = reply.details.metrics_mut();
        metrics.elapsed_ms = u64::try_from(started.elapsed().as_millis()).ok();
        metrics.limits = windows;
        Ok(reply)
    }
}

fn checked_reply(
    value: &Value,
    route: &RouteSnapshot,
    secret: Option<&str>,
    alias: Option<&str>,
) -> Result<ModelReply> {
    let mut reply = if route.kind == ProviderKind::AnthropicMessages {
        anthropic::reply(value)?
    } else {
        openai::decode(value, catalog::is_index(&route.model_id))?
    };
    // Check the original identifier even when it was ineligible for public display.
    let reported = value["model"].as_str();
    match route.kind {
        ProviderKind::ManagedGguf if alias.is_none() || reported != alias => {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Managed model ID failed session verification. Result discarded.",
                    "托管模型标识未通过本次会话核对，已丢弃结果"
                )
                .into(),
            ));
        }
        ProviderKind::ManagedGguf => {
            // rd-platform runtime::managed_args freezes -c 8192*slots and -np slots.
            reply.details.metrics_mut().context_window = Some(8192);
        }
        ProviderKind::LocalEndpoint if reported.is_some_and(|id| id != route.model_id) => {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "Local service returned a different model ID. Check proxy settings.",
                    "本机服务返回的模型标识与所选模型不符，请检查代理配置"
                )
                .into(),
            ));
        }
        _ => {}
    }
    let reflected = |s: &str| {
        [secret, alias]
            .into_iter()
            .flatten()
            .any(|key| !key.is_empty() && s.contains(key))
    };
    if reflected(&reply.text) {
        return Err(protocol());
    }
    if reported.is_some_and(reflected) {
        reply.reported_model = None;
        reply.details.metrics_mut().clear_reported();
    }
    if reply.details.summary().is_some_and(reflected) {
        reply.details.clear_summary();
    }
    Ok(reply)
}

fn wire_request(
    route: &RouteSnapshot,
    request: &ModelRequest,
    alias: Option<&str>,
    temperature: Option<f64>,
    effort: ReasoningEffort,
) -> Result<(&'static str, Value)> {
    let (path, mut body) = if route.kind == ProviderKind::AnthropicMessages {
        ("messages", anthropic::body(&route.model_id, request)?)
    } else {
        ("chat/completions", openai::body_for_route(route, request)?)
    };
    if let Some(value) = effort.wire() {
        if temperature.is_some()
            || alias.is_some()
            || !ReasoningEffort::chat_levels(route.kind, &route.base_url, &route.model_id)
                .contains(&effort)
        {
            return Err(changed());
        }
        body["reasoning_effort"] = Value::from(value);
    }
    // Decode the stable model ID first; only then apply the session alias and task override.
    if let Some(alias) = alias {
        body["model"] = Value::String(alias.to_owned());
    }
    if let Some(temperature) = temperature {
        body["temperature"] = Value::from(temperature);
    }
    Ok((path, body))
}

fn changed() -> DeskError {
    DeskError::Conflict(
        rd_core::tr!(
            "Endpoint settings changed. Confirm the model list request again.",
            "端点设置已变化，请重新确认模型列表请求"
        )
        .into(),
    )
}

/// Construct transient secret headers. Their debug representations are redacted by the HTTP crate.
pub fn headers(
    kind: ProviderKind,
    key: Option<&str>,
    workspace: Option<&str>,
) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    if kind == ProviderKind::AnthropicMessages {
        headers.insert("anthropic-version", HeaderValue::from_static("2026-10-21"));
        if let Some(id) = workspace {
            validate_workspace(id)?;
            let id = HeaderValue::from_str(id).map_err(|_| {
                DeskError::Invalid(
                    rd_core::tr!("Check the workspace ID.", "请核对工作区 ID").into(),
                )
            })?;
            headers.insert("anthropic-workspace-id", id);
        }
    }
    if let Some(key) = key {
        let invalid = || {
            DeskError::Invalid(
                rd_core::tr!(
                    "Enter a nonempty key without whitespace or control characters.",
                    "密钥不能为空或包含空白、控制字符，请重新填写"
                )
                .into(),
            )
        };
        if key.is_empty() || !key.bytes().all(|c| c.is_ascii_graphic()) {
            return Err(invalid());
        }
        if kind == ProviderKind::AnthropicMessages {
            let mut value = HeaderValue::from_str(key).map_err(|_| invalid())?;
            value.set_sensitive(true);
            headers.insert("x-api-key", value);
        } else {
            let mut value =
                HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| invalid())?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
    }
    Ok(headers)
}

fn incomplete_catalog() -> DeskError {
    DeskError::Protocol(
        rd_core::tr!(
            "The service did not return a complete model list.",
            "服务未返回完整的模型列表。"
        )
        .into(),
    )
}

/// Validate a listing page in advertised order. An empty `data` array is valid metadata.
pub fn parse_models(value: &Value) -> Result<Vec<String>> {
    catalog_ids(value, None)
}

fn catalog_ids(value: &Value, secret: Option<&str>) -> Result<Vec<String>> {
    if value.get("has_more").is_some_and(|flag| !flag.is_boolean()) {
        return Err(incomplete_catalog());
    }
    let data = value["data"]
        .as_array()
        .filter(|rows| rows.len() <= 16_384)
        .ok_or_else(incomplete_catalog)?;
    let mut seen = HashSet::with_capacity(data.len());
    let mut ids = Vec::with_capacity(data.len());
    for item in data {
        let id = item["id"].as_str().ok_or_else(incomplete_catalog)?;
        validate_id(id)?;
        if secret.is_some_and(|key| id.contains(key)) {
            return Err(incomplete_catalog());
        }
        if seen.insert(id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod turn_metrics_tests {
    use super::*;
    use rd_core::{LimitUnit, ProviderId};
    use serde_json::json;

    #[test]
    fn reflected_names_and_summaries_are_dropped_without_losing_usage() {
        let mut route = RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::OpenAiChat,
            base_url: "https://api.openai.com/v1".into(),
            revision: 1,
            model_id: "chosen".into(),
            weights: None,
            workspace: None,
        };
        let wire = json!({
            "model":"model-echo123","usage":{"prompt_tokens":3,"completion_tokens":4},
            "choices":[{"finish_reason":"stop","message":{
                "content":"Answer","reasoning_summary":"model-echo123"
            }}]
        });
        let reply = checked_reply(&wire, &route, Some("echo123"), None).unwrap();
        assert!(reply.details.summary().is_none() && reply.reported_model.is_none());
        let m = reply.details.metrics().unwrap();
        assert!(m.reported().is_none() && m.context_window.is_none());
        assert_eq!(m.input, Some(3));
        route.kind = ProviderKind::ManagedGguf;
        assert!(checked_reply(&wire, &route, None, Some("different")).is_err());
        let reply = checked_reply(&wire, &route, None, Some("model-echo123")).unwrap();
        let m = reply.details.metrics().unwrap();
        assert_eq!(m.context_window, Some(8192));
        assert!(m.reported().is_none() && reply.reported_model.is_none());
        assert!(reply.details.summary().is_none());
    }

    #[test]
    fn reflected_answer_is_rejected_after_joining_blocks_without_exposing_the_value() {
        let mut route = RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::AnthropicMessages,
            base_url: "https://api.anthropic.com/v1".into(),
            revision: 1,
            model_id: "chosen".into(),
            weights: None,
            workspace: None,
        };
        let messages = json!({
            "stop_reason":"end_turn",
            "content":[{"type":"text","text":"answer: echo"},{"type":"text","text":"123"}]
        });
        let error = checked_reply(&messages, &route, Some("echo123"), None).unwrap_err();
        assert!(matches!(error, DeskError::Protocol(_)));
        assert!(!error.to_string().contains("echo123"));

        route.kind = ProviderKind::ManagedGguf;
        let alias = "rd-0123456789abcdef0123456789abcdef";
        let chat = json!({"model":alias,"choices":[{"finish_reason":"stop","message":{
            "content":format!("model: {alias}")
        }}]});
        let error = checked_reply(&chat, &route, None, Some(alias)).unwrap_err();
        assert!(matches!(error, DeskError::Protocol(_)));
        assert!(!error.to_string().contains(alias));
    }

    #[test]
    fn local_version_tags_preserve_identity_without_bypassing_status_or_route_checks() {
        let route = RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::LocalEndpoint,
            base_url: "http://127.0.0.1:8080/v1".into(),
            revision: 1,
            model_id: "llama3.2:3b".into(),
            weights: None,
            workspace: None,
        };
        let mut wire = json!({"model":"llama3.2:3b","choices":[{"finish_reason":"stop","message":{
            "content":"Answer"
        }}]});
        let reply = checked_reply(&wire, &route, None, None).unwrap();
        assert_eq!(reply.reported_model.as_deref(), Some("llama3.2:3b"));
        assert!(reply.details.metrics().unwrap().reported().is_none());
        for id in [
            "llama3.2:8b",
            "llama3.2:sk-proj-test",
            "C:weights",
            "private/model",
        ] {
            wire["model"] = json!(id);
            assert!(matches!(
                checked_reply(&wire, &route, None, None),
                Err(DeskError::Conflict(_))
            ));
            if id != "llama3.2:8b" {
                assert!(openai::reply(&wire).unwrap().reported_model.is_none());
            }
        }
    }

    #[test]
    fn only_authenticated_scoped_windows_with_consistent_numbers_survive() {
        let mut headers = HeaderMap::new();
        for (key, value) in [
            ("x-ratelimit-limit-requests", "60"),
            ("x-ratelimit-remaining-requests", "0"),
            ("x-ratelimit-reset-requests", "1m2s500ms"),
            ("x-ratelimit-limit-tokens", "100"),
            ("x-ratelimit-remaining-tokens", "101"),
            ("anthropic-ratelimit-input-tokens-limit", "10000"),
            ("anthropic-ratelimit-input-tokens-remaining", "4000"),
            (
                "anthropic-ratelimit-input-tokens-reset",
                "2025-01-01T00:01:30Z",
            ),
            (
                "anthropic-ratelimit-output-tokens-limit",
                "18446744073709551615",
            ),
            ("anthropic-ratelimit-output-tokens-remaining", "0"),
            ("anthropic-ratelimit-requests-limit", "0"),
            ("anthropic-ratelimit-requests-remaining", "0"),
        ] {
            headers.insert(key, HeaderValue::from_static(value));
        }
        let now = 1_735_689_600;
        let chat = ProviderKind::OpenAiChat;
        assert!(limits::windows(&headers, chat, false, now).is_empty());
        assert!(limits::windows(&headers, ProviderKind::LocalEndpoint, true, now).is_empty());
        let limits = limits::windows(&headers, chat, true, now);
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].unit, LimitUnit::Requests);
        assert_eq!((limits[0].remaining, limits[0].limit), (0, 60));
        assert_eq!(limits[0].resets_at, Some(now + 63));
        assert!(limits[0].minutes.is_none());
        let windows = limits::windows(&headers, ProviderKind::AnthropicMessages, true, now);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].unit, LimitUnit::InputTokens);
        assert_eq!(windows[0].resets_at, Some(now + 90));
        for (raw, reset) in [
            ("1.25s", Some(now + 2)),
            ("1735689690000", Some(now + 90)),
            ("1735689690", Some(now + 90)),
            ("42", None),
            ("1s2h", None),
            ("18446744073709551615h", None),
            ("1s-private", None),
        ] {
            headers.insert("x-ratelimit-reset-requests", HeaderValue::from_static(raw));
            assert_eq!(
                limits::windows(&headers, chat, true, now)[0].resets_at,
                reset
            );
        }
        headers.append(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("5"),
        );
        assert!(limits::windows(&headers, chat, true, now).is_empty());
    }
}

#[cfg(test)]
mod translation_tests {
    use super::*;
    use rd_core::{ProviderId, Revision};

    #[test]
    fn reasoning_effort_is_native_only_for_the_verified_chat_endpoint_and_model() {
        use rd_core::ReasoningEffort::*;
        let mut route = RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::OpenAiChat,
            base_url: "https://api.openai.com/v1".into(),
            revision: 1,
            model_id: "gpt-5.4".into(),
            weights: None,
            workspace: None,
        };
        let request = user_turn("question".into());
        let wire =
            |route: &RouteSnapshot, effort| wire_request(route, &request, None, None, effort);
        let (_, value) = wire(&route, XHigh).unwrap();
        assert_eq!(value["reasoning_effort"], "xhigh");
        assert_eq!(value["messages"][0]["content"], "question");
        assert!(
            wire(&route, Default)
                .unwrap()
                .1
                .get("reasoning_effort")
                .is_none()
        );
        assert!(wire(&route, Max).is_err());
        assert!(wire_request(&route, &request, None, Some(0.3), High).is_err());
        route.base_url = "https://api.openai.com.example/v1".into();
        assert!(wire(&route, High).is_err());
        route.base_url = "https://api.deepseek.com".into();
        route.model_id = "deepseek-v4-pro".into();
        assert_eq!(wire(&route, Max).unwrap().1["reasoning_effort"], "max");
        assert!(wire(&route, Medium).is_err());
        route.kind = ProviderKind::LocalEndpoint;
        assert!(wire(&route, High).is_err());
    }

    #[test]
    fn translation_temperature_preserves_provider_templates_and_managed_aliases() {
        let mut route = RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::OpenAiChat,
            base_url: "https://api.example/v1".into(),
            revision: 1,
            model_id: "general".into(),
            weights: None,
            workspace: None,
        };
        let block = BlockRequest {
            id: Revision::of(b"local"),
            text: "An index.".into(),
            protected_spans: vec![],
            target_language: "zh-CN".into(),
        };
        for (kind, endpoint) in [
            (ProviderKind::OpenAiChat, "chat/completions"),
            (ProviderKind::AnthropicMessages, "messages"),
        ] {
            route.kind = kind;
            let request = prepare_translation(&route, &block, &[]);
            let (path, mut wire) =
                wire_request(&route, &request, None, Some(0.3), Default::default()).unwrap();
            assert_eq!(path, endpoint);
            assert_eq!(
                wire.as_object_mut().unwrap().remove("temperature"),
                Some(Value::from(0.3))
            );
            let (_, plain) =
                wire_request(&route, &request, None, None, Default::default()).unwrap();
            assert!(plain.get("temperature").is_none());
            assert_eq!(wire, plain);
        }
        route.kind = ProviderKind::ManagedGguf;
        route.base_url = "http://127.0.0.1:4567/v1".into();
        for preset in TranslationPreset::ALL {
            route.model_id = if preset == TranslationPreset::Index {
                "Index-Translate-2B-0123456789abcdef".into()
            } else {
                "gguf-import".into()
            };
            route.weights = Some(preset.item().sha256.parse().unwrap());
            let request = prepare_translation(&route, &block, &[]);
            let (path, wire) = wire_request(
                &route,
                &request,
                Some("session"),
                Some(0.6),
                Default::default(),
            )
            .unwrap();
            assert_eq!(path, "chat/completions");
            assert_eq!(wire["model"], "session");
            assert_eq!(wire["temperature"], 0.6);
            let native = openai::body_for_route(&route, &request).unwrap();
            assert_eq!(wire["chat_template_kwargs"], native["chat_template_kwargs"]);
            assert_eq!(wire["messages"], native["messages"]);
        }
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn empty_catalog_is_not_a_missing_or_malformed_listing() {
        assert!(
            parse_models(&serde_json::json!({"data":[], "has_more":false}))
                .unwrap()
                .is_empty()
        );
        for value in [
            serde_json::json!({}),
            serde_json::json!({"data":null}),
            serde_json::json!({"data":[], "has_more":"false"}),
        ] {
            assert!(parse_models(&value).is_err());
        }
    }

    #[test]
    fn a_reflected_credential_is_never_a_model_choice_or_an_error_detail() {
        let key = "synthetic-secret";
        let response = serde_json::json!({"data":[{"id":"safe"},{"id":"team/synthetic-secret"}]});
        let error = catalog_ids(&response, Some(key)).unwrap_err();
        assert!(!error.to_string().contains(key));
    }
}

pub(crate) fn check_request(model: &str, request: &ModelRequest) -> Result<()> {
    validate_id(model)?;
    if request.messages.is_empty()
        || request.messages.iter().any(|m| {
            !matches!(m.role.as_str(), "user" | "assistant") || m.content.trim().is_empty()
        })
    {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Empty message or unsupported role. Check the selected materials.",
                "发送内容为空或对话角色不支持，请检查选择的材料"
            )
            .into(),
        ));
    }
    Ok(())
}

pub(crate) fn protocol() -> DeskError {
    DeskError::Protocol(
        rd_core::tr!(
            "Incomplete text response. Check the model ID and API type.",
            "服务未返回完整的文本答复，请检查模型 ID 和接口类型"
        )
        .into(),
    )
}

// Keep counters exactly representable when deriving ratios for the display.
pub(crate) fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&n| n < 1 << 53)
}

pub(crate) fn finish_reply(
    text: String,
    details: OutputDetails,
    value: &Value,
    protocol_kind: ProviderKind,
) -> Result<ModelReply> {
    let (text, details) = details.split_answer(text)?;
    let mut reply = ModelReply {
        text,
        details,
        reported_model: None,
        usage: None,
    };
    if let Some(model) = value.get("model") {
        let id = model.as_str().ok_or_else(protocol)?;
        validate_id(id).map_err(|_| protocol())?;
        reply.set_reported_model(id);
    }
    let usage = &value["usage"];
    if !OutputDetails::visible_answer(usage) {
        return Ok(reply);
    }
    let messages = protocol_kind == ProviderKind::AnthropicMessages;
    let (input, output) = if messages {
        ("input_tokens", "output_tokens")
    } else {
        ("prompt_tokens", "completion_tokens")
    };
    // The legacy pair retains the provider's original input convention.
    reply.usage = usage[input]
        .as_u64()
        .zip(usage[output].as_u64())
        .map(|(input, output)| Usage { input, output });
    let metrics = reply.details.metrics_mut();
    metrics.input = count(&usage[input]);
    metrics.output = count(&usage[output]);
    if messages {
        anthropic::cache_usage(usage, metrics);
    } else {
        openai::cache_and_timings(value, metrics);
    }
    // HTTP token usage is not a measurement of the retained context.
    metrics.context_window = metrics.context_window.filter(|&n| {
        n > 0 && metrics.input.is_none_or(|i| i <= n) && metrics.output.is_none_or(|o| o <= n)
    });
    Ok(reply)
}

pub(crate) fn network(error: &reqwest::Error, kind: ProviderKind) -> DeskError {
    let message = if error.is_timeout() {
        rd_core::tr!(
            "Model request timed out. Check service status. No automatic retry.",
            "模型请求超时，请检查服务状态；不会自动重试"
        )
    } else if matches!(
        kind,
        ProviderKind::LocalEndpoint | ProviderKind::ManagedGguf
    ) {
        rd_core::tr!(
            "Cannot connect to the local service. Check the process, port and protocol.",
            "无法连接本机服务，请检查进程、端口与协议"
        )
    } else {
        rd_core::tr!(
            "Connection failed. Check the network, HTTPS certificate and service URL.",
            "连接失败，请检查网络、HTTPS 证书与服务地址"
        )
    };
    DeskError::Unavailable(message.into())
}

fn http_error(status: u16, error: Option<&Value>) -> DeskError {
    let context_limit = matches!(status, 400 | 422)
        && error.is_some_and(|v| {
            ["code", "type", "message"].iter().any(|field| {
                v["error"][*field].as_str().is_some_and(|s| {
                    let s = s.to_ascii_lowercase();
                    [
                        "context_length",
                        "context length",
                        "context window",
                        "too many tokens",
                        "prompt is too long",
                        "context_exceeded",
                    ]
                    .iter()
                    .any(|token| s.contains(*token))
                })
            })
        });
    let message = match status {
        401 => rd_core::tr!(
            "Authentication failed. Reconnect the key for this endpoint.",
            "认证失败，请重新绑定当前端点的密钥"
        ),
        403 => rd_core::tr!(
            "Access denied. Check permissions and workspace.",
            "服务拒绝访问，请检查权限和工作区"
        ),
        404 | 405 => rd_core::tr!(
            "Unsupported API or model. Check the endpoint and model ID.",
            "接口或模型不支持，请核对端点地址和模型 ID。"
        ),
        408 | 504 => rd_core::tr!(
            "Service timed out. No automatic retry.",
            "服务超时，不会自动重试"
        ),
        429 => rd_core::tr!(
            "Rate limit reached. Check your quota or retry manually later.",
            "请求受限，请检查配额或稍后手动重试"
        ),
        300..=399 => rd_core::tr!(
            "Model requests do not follow redirects to avoid sending materials elsewhere.",
            "为防止材料外发，模型请求不跟随重定向"
        ),
        413 => rd_core::tr!(
            "Context limit exceeded. Select less material.",
            "材料超出上下文限制，请缩小范围"
        ),
        _ if context_limit => rd_core::tr!(
            "Context limit exceeded. Select less material.",
            "材料超出上下文限制，请缩小范围"
        ),
        _ => rd_core::tr!(
            "Request failed. Check the endpoint, protocol and model settings.",
            "请求失败，请检查端点、协议和模型设置"
        ),
    };
    DeskError::Unavailable(rd_core::trf!(
        "HTTP {status}: {message}",
        "HTTP {status}：{message}"
    ))
}

pub(crate) async fn response_json(mut response: Response, kind: ProviderKind) -> Result<Value> {
    let status = response.status().as_u16();
    if !(200..300).contains(&status) && !matches!(status, 400 | 422) {
        return Err(http_error(status, None));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| network(&e, kind))? {
        if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(DeskError::Protocol(
                rd_core::tr!(
                    "Model response too large. Select less material.",
                    "模型响应过大，请缩小材料范围"
                )
                .into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let value = serde_json::from_slice(&bytes).ok();
    if !(200..300).contains(&status) {
        return Err(http_error(status, value.as_ref()));
    }
    value.ok_or_else(protocol)
}

/// Freeze the masked user turn, including any model-specific language fields, before approval.
pub fn prepare_translation(
    route: &RouteSnapshot,
    block: &BlockRequest,
    terms: &[(String, String)],
) -> ModelRequest {
    match TranslationPreset::for_route(route) {
        Some(TranslationPreset::Lmt4 | TranslationPreset::Lmt06) => {
            // NiuTrans/LMT-60 Quickstart: one ChatML turn, no extra instructions or system role.
            let name = requested_target(block);
            let language = catalog::target(name).map_or(name, |t| t.english);
            return user_turn(format!(
                "Translate the following text from English into {language}:\nEnglish: {}\n{language}:",
                block.text.trim()
            ));
        }
        Some(TranslationPreset::Gemma4) => {
            let name = requested_target(block);
            let code = catalog::target(name).map_or(name, |t| t.tag);
            return user_turn(openai::gemma_content(code, &block.text));
        }
        Some(TranslationPreset::Index) => {}
        None if catalog::is_index(&route.model_id) => {}
        _ => return translation_request(block, terms),
    }
    let language = target_language(block);
    let mut content = format!(
        "请将以下学术论文文本翻译成{language}，并且严格遵循所有约束要求。\n\n【源文】\n{}\n\n【约束要求】\n1. 【硬性要求】原样保留所有数字、公式、引文编号和占位符，不得遗漏、改写或重复。",
        block.text.trim()
    );
    if !terms.is_empty() {
        content.push_str("\n2. 【硬性要求】专名/术语对照: ");
        for (i, (source, target)) in terms.iter().enumerate() {
            if i != 0 {
                content.push('、');
            }
            let _ = write!(content, "{source}→{target}");
        }
    }
    content.push_str("\n\n只输出译文，不要有任何额外说明。");
    user_turn(content)
}

fn user_turn(content: String) -> ModelRequest {
    ModelRequest {
        system: None,
        messages: vec![Message {
            role: "user".into(),
            content,
        }],
    }
}

fn requested_target(block: &BlockRequest) -> &str {
    match block.target_language.as_str() {
        "" => "简体中文",
        other => other,
    }
}

fn target_language(block: &BlockRequest) -> &str {
    let name = requested_target(block);
    catalog::target(name).map_or(name, |t| t.prompt)
}

/// Build one Hy-MT-compatible user turn from masked text and matched glossary entries only.
pub fn translation_request(block: &BlockRequest, terms: &[(String, String)]) -> ModelRequest {
    let mut content = String::new();
    if !terms.is_empty() {
        content.push_str("参考下面的翻译：\n");
        for (source, target) in terms {
            let _ = writeln!(content, "{source} 翻译成 {target}");
        }
    }
    let language = target_language(block);
    if !block.protected_spans.is_empty() {
        content.push_str("请逐一原样保留占位符，不得增加、遗漏或改写。\n");
    }
    let _ = write!(
        content,
        "将以下文本翻译为{language}，注意只需要输出翻译后的结果，不要额外解释：\n\n{}",
        block.text
    );
    user_turn(content)
}
