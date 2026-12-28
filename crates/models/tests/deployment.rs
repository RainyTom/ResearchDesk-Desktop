use rd_core::{
    Decision, DeskError, Disclosure, Effect, Message, ModelRequest, ProjectId, ProviderKind,
    Purpose, Revision, Scope,
};
use rd_models::{
    Gateway, ModelRoute, Provider, Registry, Weights,
    catalog::{Transfer, TranslationPreset, allowed_download, download_translation, resume_plan},
};
use rd_platform::{Credentials, Gate};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;

#[test]
fn partial_responses_must_match_the_exact_verified_prefix() {
    assert_eq!(
        resume_plan(206, Some("bytes 40-99/100"), Some(60), 40, 100).unwrap(),
        Transfer::Append
    );
    assert_eq!(
        resume_plan(200, None, Some(100), 40, 100).unwrap(),
        Transfer::Fresh
    );
    for header in [
        None,
        Some("bytes 39-99/100"),
        Some("bytes 40-98/100"),
        Some("bytes 40-99/101"),
        Some("bytes 40-99/*"),
        Some("bytes */100"),
    ] {
        assert!(resume_plan(206, header, Some(60), 40, 100).is_err());
    }
    assert!(resume_plan(206, Some("bytes 40-99/100"), Some(59), 40, 100).is_err());
    assert!(resume_plan(416, None, None, 40, 100).is_err());
    assert!(resume_plan(200, None, Some(1234), 0, 100).is_err());
}

#[test]
fn download_redirects_are_limited_to_distribution_servers() {
    for raw in [
        "https://huggingface.co/org/model/resolve/main/a.gguf",
        "https://cas-bridge.xethub.hf.co/xet-bridge-us/example?signature=sample",
        "https://cdn-lfs.huggingface.co/weights",
    ] {
        assert!(allowed_download(&Url::parse(raw).unwrap()));
    }
    for raw in [
        "http://huggingface.co/x",
        "https://huggingface.co.invalid/x",
        "https://alice@huggingface.co/x",
        "https://user.hf.space/x",
        "https://example.hf.co/x",
        "https://huggingface.co:8443/x",
    ] {
        assert!(!allowed_download(&Url::parse(raw).unwrap()));
    }
}

fn gguf_header() -> Vec<u8> {
    let mut file = b"GGUF".to_vec();
    file.extend_from_slice(&3u32.to_le_bytes());
    file.extend_from_slice(&1u64.to_le_bytes());
    file.extend_from_slice(&1u64.to_le_bytes());
    file
}

#[test]
fn index_translate_is_translation_only_and_uses_one_insttrans_turn() {
    let dir = tempfile::Builder::new()
        .prefix("研舟 Index ")
        .tempdir()
        .unwrap();
    let path = dir.path().join("Index-Translate-2B.Q8_0.gguf");
    std::fs::write(&path, gguf_header()).unwrap();
    assert_index_prompt(Provider::managed(Weights::inspect(&path).unwrap(), false).unwrap());
}

fn assert_index_prompt(provider: Provider) {
    assert!(provider.translation_only && provider.forced_translation());
    let mut edited = provider.clone();
    edited.revision = 0;
    edited.translation_only = false;
    assert!(
        Registry::default()
            .register(edited)
            .unwrap()
            .translation_only
    );
    let model = &provider.models[0];
    let route = rd_core::RouteSnapshot {
        provider_id: provider.id,
        kind: provider.kind,
        model_id: model.clone(),
        revision: 1,
        weights: provider.weights.as_ref().map(|w| w.sha),
        base_url: "http://127.0.0.1:4567/v1".into(),
        workspace: None,
    };
    let block = rd_core::BlockRequest {
        id: Revision::of(b"local"),
        text: "index ⟦RD0⟧".into(),
        protected_spans: vec!["private".into()],
        target_language: "zh-CN".into(),
    };
    let req = rd_models::prepare_translation(&route, &block, &[("index".into(), "索引".into())]);
    let [message] = req.messages.as_slice() else {
        panic!("one turn required")
    };
    assert!(req.system.is_none());
    assert_eq!(message.role, "user");
    for phrase in [
        "翻译成简体中文",
        "【源文】\nindex ⟦RD0⟧",
        "【约束要求】",
        "【硬性要求】",
        "专名/术语对照: index→索引",
        "只输出译文，不要有任何额外说明。",
    ] {
        assert!(message.content.contains(phrase), "{phrase}");
    }
    assert!(!message.content.contains("private"));
    let body = rd_models::openai::body(model, &req).unwrap();
    assert_eq!(body["temperature"], 0);
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
    let generic = rd_models::openai::body("other-model", &req).unwrap();
    assert!(generic.get("chat_template_kwargs").is_none());
}

#[test]
fn renamed_presets_require_exact_bytes_and_digest_and_keep_their_prompt() {
    let dir = tempfile::tempdir().unwrap();
    for preset in TranslationPreset::ALL {
        let item = preset.item();
        let mut weights = Weights {
            path: dir.path().join("renamed.gguf"),
            bytes: item.bytes,
            sha: item.sha256.parse().unwrap(),
        };
        assert!(preset.matches(&weights));
        let provider = Provider::managed(weights.clone(), false).unwrap();
        assert!(provider.translation_only && provider.forced_translation());
        assert!(!provider.allows(Purpose::Research, &provider.models[0]));
        let mut route = rd_core::RouteSnapshot {
            provider_id: provider.id,
            kind: provider.kind,
            model_id: provider.models[0].clone(),
            revision: 1,
            weights: Some(weights.sha),
            base_url: "http://127.0.0.1:4567/v1".into(),
            workspace: None,
        };
        assert_eq!(TranslationPreset::for_route(&route), Some(preset));
        route.weights = Some(Revision::of(b"different weights"));
        assert_eq!(TranslationPreset::for_route(&route), None);
        route.weights = Some(weights.sha);
        route.kind = ProviderKind::LocalEndpoint;
        assert_eq!(TranslationPreset::for_route(&route), None);

        if preset == TranslationPreset::Index {
            assert_index_prompt(provider);
        } else {
            weights.path = dir.path().join("Index-Translate-2B.gguf");
            let renamed = Provider::managed(weights.clone(), false).unwrap();
            assert!(!renamed.models[0].contains("Index-Translate"));
        }
        weights.bytes -= 1;
        assert!(!preset.matches(&weights));
        weights.bytes += 1;
        weights.sha.0[31] ^= 1;
        assert!(!preset.matches(&weights));
    }
}

#[test]
fn english_source_templates_only_offer_supported_target_and_glossary_options() {
    for preset in [
        TranslationPreset::Lmt4,
        TranslationPreset::Lmt06,
        TranslationPreset::Gemma4,
    ] {
        assert!(preset.supports_target("zh-Hans"));
        assert!(preset.supports_target("简体中文"));
        assert!(preset.supports_target("日语"));
        assert!(!preset.supports_target("en"));
        assert!(!preset.supports_target("unlisted"));
        assert!(!preset.supports_glossary());
    }
    for preset in [TranslationPreset::Lmt4, TranslationPreset::Lmt06, TranslationPreset::Index] {
        assert!(!preset.supports_target("zh-Hant"));
        assert!(!preset.supports_target("繁体中文"));
    }
    assert!(TranslationPreset::Gemma4.supports_target("zh-TW"));
    assert!(TranslationPreset::HyMt3.supports_target("zh-Hant"));
    assert!(TranslationPreset::Index.supports_glossary());
}

#[test]
fn saved_renamed_index_keeps_translation_assignments_when_its_prompt_is_corrected() {
    let dir = tempfile::tempdir().unwrap();
    let item = TranslationPreset::Index.item();
    let mut provider = Provider::managed(
        Weights {
            path: dir.path().join("other.gguf"),
            bytes: item.bytes,
            sha: item.sha256.parse().unwrap(),
        },
        false,
    )
    .unwrap();
    provider.models[0] = format!("gguf-{}", &item.sha256[..16]);
    let mut registry = Registry::default();
    let provider = registry.register(provider).unwrap();
    let project = ProjectId::new();
    for scope in [None, Some(project)] {
        registry.choose(Purpose::Translate, scope, Some(ModelRoute {
            provider_id: provider.id,
            model_id: provider.models[0].clone(),
        })).unwrap();
    }
    let loaded = Registry::load(vec![provider.clone()], registry.assignments().clone()).unwrap();
    let restored = loaded.provider(provider.id).unwrap();
    for scope in [None, Some(project)] {
        let choice = loaded.assigned(Purpose::Translate, scope).unwrap();
        assert_eq!(choice.model_id, restored.models[0]);
    }
    assert_index_prompt(restored.clone());
}

#[test]
fn generic_gguf_can_be_reassigned_without_reimporting_or_replacing_the_weights() {
    let dir = tempfile::Builder::new()
        .prefix("研舟通用 ")
        .tempdir()
        .unwrap();
    let path = dir.path().join("general.gguf");
    std::fs::write(&path, gguf_header()).unwrap();
    let mut registry = Registry::default();
    let mut saved = registry
        .register(Provider::managed(Weights::inspect(&path).unwrap(), true).unwrap())
        .unwrap();
    assert!(registry.choices(Purpose::Notes).is_empty());
    assert!(!saved.forced_translation());
    saved.translation_only = false;
    let changed = registry.register(saved).unwrap();
    assert_eq!(
        registry.choices(Purpose::Notes)[0].1.provider_id,
        changed.id
    );
    assert_eq!(std::fs::read(path).unwrap(), gguf_header());
}

#[test]
fn reject_html_truncated_and_modified_weights_without_replacing_user_files() {
    let dir = tempfile::Builder::new()
        .prefix("研舟 GGUF ")
        .tempdir()
        .unwrap();
    let path = dir.path().join("自选 模型.gguf");
    for data in [&b"<html>connection error</html>"[..], b"GGUF"] {
        std::fs::write(&path, data).unwrap();
        assert!(Weights::inspect(&path).is_err());
    }
    let raw = gguf_header();
    std::fs::write(&path, &raw).unwrap();
    let weights = Weights::inspect(&path).unwrap();
    assert_eq!(weights.sha, Revision::of(&raw));
    let mut other = raw;
    other[8] = 2;
    std::fs::write(&path, &other).unwrap();
    assert!(weights.verify().is_err());
    assert_eq!(std::fs::read(path).unwrap(), other);
}

fn request() -> ModelRequest {
    ModelRequest {
        system: None,
        messages: vec![Message {
            role: "user".into(),
            content: "hello".into(),
        }],
    }
}

#[tokio::test]
async fn cached_filename_is_not_proof_of_a_verified_catalog_download() {
    let app = tempfile::Builder::new()
        .prefix("研舟应用数据 ")
        .tempdir()
        .unwrap();
    let models = app.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let roots = rd_platform::Roots::default()
        .with_data_dir(app.path())
        .unwrap();
    let mut unverified = gguf_header();
    for preset in TranslationPreset::ALL {
        let path = models.join(preset.item().file);
        unverified.push(0);
        std::fs::write(&path, &unverified).unwrap();
        let expected_len = unverified.len() as u64;
        let result = download_translation(
            preset,
            roots.clone(),
            CancellationToken::new(),
            move |progress| assert_eq!(progress.total, expected_len),
        )
        .await;
        assert!(matches!(result, Err(DeskError::Invalid(_))));
        assert_eq!(std::fs::read(path).unwrap(), unverified);
    }
    assert_eq!(
        std::fs::read_dir(models).unwrap().count(),
        TranslationPreset::ALL.len()
    );
}

#[tokio::test]
async fn cancelling_cached_verification_preserves_weights_and_partial_files() {
    let app = tempfile::Builder::new().prefix("rd-translation-cancel-").tempdir().unwrap();
    let roots = rd_platform::Roots::default().with_data_dir(app.path()).unwrap();
    let models = app.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let mut bytes = gguf_header();
    bytes.push(1);
    for preset in TranslationPreset::ALL {
        let file = preset.item().file;
        let path = models.join(file);
        let partial = models.join(format!("{file}-paused.part"));
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(&partial, b"GGUF").unwrap();
        let cancel = CancellationToken::new();
        let result = download_translation(preset, roots.clone(), cancel.clone(), move |progress| {
            if progress.verifying {
                cancel.cancel();
            }
        })
        .await;
        assert!(matches!(result, Err(DeskError::Cancelled)));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(std::fs::read(partial).unwrap(), b"GGUF");
    }
}

#[tokio::test]
async fn broken_local_service_and_cancelled_or_outdated_tickets_never_switch_endpoints() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut registry = Registry::default();
    let mut local = Provider::remote(
        ProviderKind::LocalEndpoint,
        "本地代理",
        &format!("http://{}/v1", listener.local_addr().unwrap()),
    )
    .unwrap();
    drop(listener);
    local.models.push("local".into());
    let local = registry.register(local).unwrap();
    let mut cloud =
        Provider::remote(ProviderKind::OpenAiChat, "云", "https://cloud.invalid").unwrap();
    cloud.models.push("remote".into());
    let cloud = registry.register(cloud).unwrap();
    registry
        .choose(
            Purpose::Notes,
            None,
            Some(ModelRoute {
                provider_id: cloud.id,
                model_id: "remote".into(),
            }),
        )
        .unwrap();
    let project = ProjectId::new();
    let once = ModelRoute {
        provider_id: local.id,
        model_id: "local".into(),
    };
    let frozen = registry
        .resolve(Purpose::Notes, project, Some(once))
        .unwrap();
    let gateway = Gateway::new(registry, Credentials::default()).unwrap();
    let gate = Gate::default();
    let proposal = gate.stage(
        Scope::default(),
        Effect::Send(Disclosure {
            route: frozen.clone(),
            description: "测试异常处理".into(),
            requests: vec![request(); 3],
        }),
    );
    let mut tickets = gate
        .decide(proposal, Decision::Approve)
        .unwrap()
        .unwrap()
        .into_calls()
        .unwrap();
    let err = gateway
        .complete(tickets.pop().unwrap(), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, DeskError::Unavailable(_)) && err.to_string().contains("local service"));
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        gateway.complete(tickets.pop().unwrap(), cancelled).await,
        Err(DeskError::Cancelled)
    ));
    let mut updated = (*gateway.registry()).clone();
    let mut moved = local;
    moved.base_url = "http://127.0.0.1:12345".into();
    updated.register(moved).unwrap();
    gateway.install(updated);
    assert!(matches!(
        gateway
            .complete(tickets.pop().unwrap(), CancellationToken::new())
            .await,
        Err(DeskError::Conflict(_))
    ));
}

#[test]
fn managed_gateway_rejects_invalid_slots_before_reserving_a_server() {
    let dir = tempfile::Builder::new().prefix("rd-gguf-slots-").tempdir().unwrap();
    let path = dir.path().join("test.gguf");
    std::fs::write(&path, gguf_header()).unwrap();
    let mut registry = Registry::default();
    let provider = registry
        .register(Provider::managed(Weights::inspect(&path).unwrap(), true).unwrap())
        .unwrap();
    let gateway = Gateway::new(registry, Credentials::default()).unwrap();
    for slots in [0, 5, u8::MAX] {
        assert!(matches!(
            gateway.prepare(provider.id, Default::default(), slots),
            Err(DeskError::Invalid(_))
        ));
    }
}

#[tokio::test]
async fn failed_real_server_startup_leaves_no_active_session_or_routable_weights() {
    let dir = tempfile::Builder::new()
        .prefix("研舟 GGUF ")
        .tempdir()
        .unwrap();
    let path = dir.path().join("不完整 权重.gguf");
    std::fs::write(&path, gguf_header()).unwrap();
    let weights = Weights::inspect(&path).unwrap();
    let mut registry = Registry::default();
    let provider = registry
        .register(Provider::managed(weights, true).unwrap())
        .unwrap();
    let choice = ModelRoute {
        provider_id: provider.id,
        model_id: provider.models[0].clone(),
    };
    assert!(
        registry
            .choose(Purpose::Research, None, Some(choice.clone()))
            .is_err()
    );
    registry
        .choose(Purpose::Translate, None, Some(choice))
        .unwrap();
    let gateway = Gateway::new(registry, Credentials::default()).unwrap();
    let pending = gateway.prepare(provider.id, Default::default(), 3).unwrap();
    let command = pending.launch().clone();
    assert!(command.args.windows(2).any(|w| w == ["-np", "3"]));
    assert!(command.args.windows(2).any(|w| w == ["-c", "24576"]));
    assert!(!command.env.contains_key("LLAMA_API_KEY"));
    assert!(!command.args.iter().any(|arg| arg.contains("--api-key")));
    let gate = Gate::default();
    let proposal = gate.stage(Scope::default(), Effect::Run(command));
    let permit = gate.decide(proposal, Decision::Approve).unwrap().unwrap();
    assert!(
        gateway
            .start(pending, permit, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(gateway.active().is_none());
    assert!(
        gateway
            .resolve(Purpose::Translate, ProjectId::new(), None)
            .is_err()
    );
}
