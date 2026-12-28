use rd_core::{
    BlockRequest, Decision, Disclosure, Effect, Message, ModelRequest, ProjectId, ProviderKind,
    Purpose, Revision, Scope, Usage,
};
use rd_models::{
    Gateway, ModelRoute, Provider, Registry, anthropic, headers, openai, parse_models,
    translation_request,
};
use rd_platform::{Credentials, Gate};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

fn request() -> ModelRequest {
    ModelRequest {
        system: Some("仅引用选区".into()),
        messages: vec![Message {
            role: "user".into(),
            content: "所选段落".into(),
        }],
    }
}

#[test]
fn endpoint_policy_blocks_credentials_and_insecure_remote_hosts() {
    for raw in [
        "http://api.example/v1",
        "https://name:key@api.example",
        "https://@api.example",
        "https://localhost:8800/v1",
        "https://127.0.0.2/v1",
        "https://[::ffff:127.0.0.1]/v1",
        "https://api.example?k=secret",
        "https://api.example#token",
        "https://api.example/\rpath",
        "https://api.example/../private",
        "https://api.example\\@host",
    ] {
        let err = Provider::remote(ProviderKind::OpenAiChat, "云", raw).unwrap_err();
        assert!(!err.to_string().contains("secret"));
    }
    for raw in [
        "http://localhost:8000",
        "http://0.0.0.0",
        "http://127.0.0.1.invalid:80",
    ] {
        assert!(Provider::remote(ProviderKind::LocalEndpoint, "本机", raw).is_err());
    }
    assert_eq!(
        Provider::remote(
            ProviderKind::LocalEndpoint,
            "本机",
            "http://[::1]:8800/v1///"
        )
        .unwrap()
        .base_url,
        "http://[::1]:8800/v1"
    );
    assert_eq!(
        Provider::remote(ProviderKind::OpenAiChat, "云", "https://api.deepseek.com/")
            .unwrap()
            .base_url,
        "https://api.deepseek.com"
    );
}

#[test]
fn wire_formats_do_not_mix_system_messages_or_expose_keys() {
    let secret = "fake-header-for-redaction";
    let chat = headers(ProviderKind::OpenAiChat, Some(secret), None).unwrap();
    assert_eq!(chat["authorization"], "Bearer fake-header-for-redaction");
    assert!(!format!("{chat:?}").contains(secret));
    let anon = headers(ProviderKind::LocalEndpoint, None, None).unwrap();
    assert!(!anon.contains_key("authorization"));
    assert_eq!(
        openai::body("model-1", &request()).unwrap(),
        json!({
            "model":"model-1", "stream":false, "messages":[
                {"role":"system", "content":"仅引用选区"}, {"role":"user", "content":"所选段落"}
            ]
        })
    );
    let messages = headers(ProviderKind::AnthropicMessages, Some(secret), Some("ws_1")).unwrap();
    assert_eq!(messages["x-api-key"], secret);
    assert_eq!(messages["anthropic-version"], "2026-10-21");
    assert_eq!(messages["anthropic-workspace-id"], "ws_1");
    assert!(!messages.contains_key("authorization"));
    assert!(!format!("{messages:?}").contains(secret));
    assert_eq!(
        anthropic::body("model-1", &request()).unwrap(),
        json!({
            "model":"model-1", "stream":false, "max_tokens":2048, "system":"仅引用选区",
            "messages":[{"role":"user", "content":"所选段落"}]
        })
    );
    assert!(headers(ProviderKind::OpenAiChat, Some("x\r\ny"), None).is_err());
    assert!(openai::body("bad\nid", &request()).is_err());
    assert_eq!(
        parse_models(&json!({"data":[{"id":"a"},{"id":"b/c:2"},{"id":"a"}]})).unwrap(),
        ["a", "b/c:2"]
    );
    assert!(parse_models(&json!({"data":[{"id":""}]})).is_err());
}

#[test]
fn replies_keep_usage_and_reject_empty_truncated_and_filtered_content() {
    let mut chat = json!({"model":"cloud-alias-2026-12", "choices":[{"message":{"content":"答复"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":9,"completion_tokens":2}});
    let reply = openai::reply(&chat).unwrap();
    assert_eq!(reply.text, "答复");
    assert_eq!(reply.reported_model.as_deref(), Some("cloud-alias-2026-12"));
    assert_eq!(
        reply.usage,
        Some(Usage {
            input: 9,
            output: 2
        })
    );
    for reason in ["length", "content_filter", "tool_calls"] {
        chat["choices"][0]["finish_reason"] = json!(reason);
        assert!(openai::reply(&chat).is_err());
    }
    let mut blocks = json!({"model":"other-version", "content":[{"type":"text","text":"中"},
        {"type":"thinking","thinking":"private"},{"type":"text","text":"文"}],
        "stop_reason":"end_turn", "usage":{"input_tokens":3,"output_tokens":4}});
    let reply = anthropic::reply(&blocks).unwrap();
    assert_eq!(reply.text, "中文");
    assert_eq!(reply.reported_model.as_deref(), Some("other-version"));
    assert_eq!(
        reply.usage,
        Some(Usage {
            input: 3,
            output: 4
        })
    );
    blocks["stop_reason"] = json!("max_tokens");
    assert!(anthropic::reply(&blocks).is_err());
    assert!(anthropic::reply(&json!({"content":[],"stop_reason":"end_turn"})).is_err());
    assert!(openai::reply(&json!({"choices":[{"message":{"content":"  "}}]})).is_err());
}

#[test]
fn turn_metrics_chat_counts_cache_once_and_never_uses_aggregate_totals() {
    let mut wire = json!({
        "model":"deepseek-v4-pro", "plan":"pro", "service_tier":"enterprise",
        "choices":[{"finish_reason":"stop","message":{"content":"Answer"}}],
        "usage":{"prompt_tokens":40,"completion_tokens":10,"total_tokens":50,
            "prompt_tokens_details":{"cached_tokens":30},"prompt_cache_hit_tokens":30},
        "total_usage":{"prompt_tokens":200,"completion_tokens":100}
    });
    for usage in [
        json!({"prompt_tokens":40,"completion_tokens":10,"prompt_tokens_details":{"cached_tokens":30}}),
        json!({"prompt_tokens":40,"completion_tokens":10,"prompt_cache_hit_tokens":30}),
        wire["usage"].take(),
    ] {
        wire["usage"] = usage;
        let reply = openai::reply(&wire).unwrap();
        let metrics = reply.details.metrics().unwrap();
        assert_eq!(metrics.reported(), Some("deepseek-v4-pro"));
        assert_eq!((metrics.input, metrics.output), (Some(40), Some(10)));
        assert_eq!(metrics.cache_ratio(), Some(0.75));
        assert_eq!(metrics.context_used, None);
        assert_eq!(metrics.context_window, None);
        assert_eq!(metrics.rate(), None);
        assert!(metrics.plan.is_none() && metrics.limits.is_empty());
    }
    wire["usage"]["prompt_cache_hit_tokens"] = json!(15);
    let reply = openai::reply(&wire).unwrap();
    assert_eq!(reply.details.metrics().unwrap().cache_ratio(), None);
    wire["usage"] = json!({"total_tokens":4000,"prompt_cache_hit_tokens":999});
    let reply = openai::reply(&wire).unwrap();
    let m = reply.details.metrics().unwrap();
    assert!(m.input.is_none() && m.output.is_none() && m.context_used.is_none());
    assert!(m.cache_ratio().is_none() && reply.usage.is_none());
}

#[test]
fn turn_metrics_messages_sum_disjoint_input_without_changing_legacy_usage() {
    let mut wire = json!({
        "stop_reason":"end_turn","content":[{"type":"text","text":"Answer"}],
        "usage":{"input_tokens":2,"output_tokens":4,"cache_read_input_tokens":15,
            "cache_creation_input_tokens":3,"cache_creation":{"ephemeral_5m_input_tokens":3}}
    });
    let reply = anthropic::reply(&wire).unwrap();
    assert_eq!(
        reply.usage,
        Some(Usage {
            input: 2,
            output: 4
        })
    );
    let m = reply.details.metrics().unwrap();
    assert_eq!(
        (m.input, m.output, m.cache_write),
        (Some(20), Some(4), Some(3))
    );
    assert_eq!(m.cache_ratio(), Some(0.75));
    assert_eq!(m.context_used, None);
    for bogus in [
        json!(-1),
        json!(u64::MAX),
        json!(0.25),
        json!("3"),
        json!(null),
    ] {
        wire["usage"]["cache_creation_input_tokens"] = bogus;
        let reply = anthropic::reply(&wire).unwrap();
        let m = reply.details.metrics().unwrap();
        assert_eq!(m.output, Some(4));
        assert!(m.input.is_none() && m.cache_ratio().is_none() && m.context_used.is_none());
    }
    wire["usage"] = json!({"input_tokens":0,"output_tokens":1});
    let reply = anthropic::reply(&wire).unwrap();
    let m = reply.details.metrics().unwrap();
    assert_eq!(m.input, Some(0));
    assert_eq!((m.cache_read, m.cache_write), (None, None));
}

#[test]
fn turn_metrics_llama_decode_uses_matching_per_call_counts_only() {
    let mut wire = json!({
        "choices":[{"finish_reason":"stop","message":{"content":"Answer"}}],
        "usage":{"prompt_tokens":32,"completion_tokens":8,"prompt_cache_hit_tokens":33},
        "timings":{"predicted_ms":250.1,"predicted_n":8,"predicted_per_second":700},
        "generation_settings":{"n_ctx":4096}
    });
    let reply = openai::reply(&wire).unwrap();
    let m = reply.details.metrics().unwrap();
    assert_eq!(m.rate(), Some((32.0, true)));
    assert_eq!(m.cache_ratio(), None);
    assert_eq!(m.context_window, Some(4096));
    wire["timings"]["predicted_n"] = json!(9);
    wire["generation_settings"]["n_ctx"] = json!(20);
    let reply = openai::reply(&wire).unwrap();
    let m = reply.details.metrics().unwrap();
    assert_eq!((m.decode_ms, m.context_window), (None, None));
    wire["usage"] = json!(null);
    wire["timings"] = json!({"cache_n":6, "prompt_n":2, "predicted_n":2, "predicted_ms":0});
    let reply = openai::reply(&wire).unwrap();
    let m = reply.details.metrics().unwrap();
    assert_eq!(
        (m.input, m.context_used, m.cache_ratio()),
        (Some(8), None, Some(0.75))
    );
    assert!(reply.usage.is_none() && m.rate().is_none());
    wire["timings"] = json!({"hidden":true,"predicted_ms":20,"predicted_n":8});
    wire["usage"] = json!({"private":true,"prompt_tokens":2,"completion_tokens":8});
    wire["model"] = json!("sk-proj-synthetic");
    let reply = openai::reply(&wire).unwrap();
    assert!(reply.reported_model.is_none());
    assert!(reply.usage.is_none());
    assert!(serde_json::to_value(&reply).unwrap()["usage"].is_null());
    assert!(reply.details.metrics().is_none_or(|m| {
        m.input.is_none() && m.output.is_none() && m.reported().is_none() && m.decode_ms.is_none()
    }));
    assert!(!format!("{reply:?}").contains("synthetic"));
}

#[test]
fn turn_metrics_hidden_messages_usage_never_enters_saved_replies() {
    let reply = anthropic::reply(&json!({
        "stop_reason":"end_turn","content":[{"type":"text","text":"Answer"}],
        "usage":{"visibility":"private","input_tokens":123,"output_tokens":456,
            "cache_creation_input_tokens":700,"cache_read_input_tokens":900}
    }))
    .unwrap();
    assert!(reply.details.metrics().is_none_or(|m| {
        m.input.is_none() && m.output.is_none() && m.cache_write.is_none() && m.cache_read.is_none()
    }));
    assert!(reply.usage.is_none());
    let saved = serde_json::to_value(&reply).unwrap();
    assert!(saved["usage"].is_null());
    assert!(
        serde_json::from_value::<rd_core::ModelReply>(saved)
            .unwrap()
            .usage
            .is_none()
    );
}

#[test]
fn output_details_keep_public_summaries_out_of_answers_logs_and_history() {
    let chat = json!({"choices":[{"finish_reason":"stop","message":{
        "content":"Answer [E1]",
        "reasoning_summary":[{"type":"summary_text","text":"Checked [E8]"}],
        "reasoning_content":"not a second copy",
        "reasoning_details":[{"type":"reasoning.encrypted","data":"private"}]
    }}]});
    let reply = openai::reply(&chat).unwrap();
    assert_eq!(reply.text, "Answer [E1]");
    assert_eq!(reply.details.summary(), Some("Checked [E8]"));
    for serialized in [format!("{reply:?}"), serde_json::to_string(&reply).unwrap()] {
        assert!(!serialized.contains("Checked") && !serialized.contains("private"));
    }
    let masked = json!({"choices":[{"finish_reason":"stop","message":{
        "content":"<think>private</think>Final", "reasoning_summary":[{"type":"summary_text","hidden":true,"text":"private"}],
        "reasoning_content":"must not fall back from hidden content"
    }}]});
    let reply = openai::reply(&masked).unwrap();
    assert_eq!(reply.text, "Final");
    assert!(reply.details.summary().is_none());
    let compat = json!({"choices":[{"finish_reason":"stop","message":{
        "content":"Final", "reasoning_content":"private"
    }}]});
    let reply = openai::reply(&compat).unwrap();
    assert_eq!(reply.text, "Final");
    assert!(reply.details.summary().is_none());
    let blocks = json!({"content":[
        {"type":"thinking","summary":"Visible", "thinking":"private", "signature":"private"},
        {"type":"thinking","thinking":"private"},
        {"type":"redacted_thinking","data":"private","thinking":"private"},
        {"type":"thinking","thinking":"private","hidden":true},
        {"type":"text","text":"Answer"}
    ],"stop_reason":"end_turn"});
    let reply = anthropic::reply(&blocks).unwrap();
    assert_eq!(reply.text, "Answer");
    assert_eq!(reply.details.summary(), Some("Visible"));
    assert!(reply.details.tools().is_empty());
}

#[test]
fn output_details_never_turn_corrupt_traces_or_mixed_tool_calls_into_replies() {
    for message in [
        json!({"content":"<think>private"}),
        json!({"content":"private</think>answer"}),
        json!({"content":"answer","tool_calls":[{"function":{"arguments":"private"}}]}),
        json!({"content":"answer","function_call":{"arguments":"private"}}),
        json!({"role":"tool","content":"private"}),
        json!({"type":"reasoning","content":"private"}),
        json!({"content":r#"{"reasoning_content":"private","text":"answer"}"#}),
        json!({"content":r#"{"type":"redacted_thinking","data":"private"}"#}),
        json!({"content":r#"[{"body":{"type":"thinking","text":"private"}}]"#}),
    ] {
        let response = json!({"choices":[{"finish_reason":"stop","message":message}]});
        assert!(
            !openai::reply(&response)
                .unwrap_err()
                .to_string()
                .contains("private")
        );
    }
    let mixed = json!({"content":[{"type":"text","text":"answer"},
        {"type":"tool_use","input":{"key":"private"}}],"stop_reason":"end_turn"});
    assert!(
        !anthropic::reply(&mixed)
            .unwrap_err()
            .to_string()
            .contains("private")
    );
    let tagged = json!({"choices":[{"finish_reason":"stop","message":{
        "content":"<think>private [E3]</think>\nAnswer [E1]", "reasoning_summary":"Public summary"}}]});
    let reply = openai::reply(&tagged).unwrap();
    assert_eq!(reply.text, "Answer [E1]");
    assert_eq!(reply.details.summary(), Some("Public summary"));
}

#[test]
fn distinct_accounts_are_identifiable_even_when_names_models_and_endpoints_match() {
    let mut registry = Registry::default();
    for id in [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
    ] {
        let mut provider = Provider::remote(
            ProviderKind::OpenAiChat,
            "OpenAI",
            "https://api.openai.com/v1",
        )
        .unwrap();
        provider.id = id.parse().unwrap();
        provider.models.push("same-model".into());
        registry.register(provider).unwrap();
    }
    let choices = registry.choices(Purpose::Notes);
    let [(first, a), (second, b)] = &choices[..] else {
        panic!("both accounts must be selectable")
    };
    assert_ne!(first, second);
    assert_ne!(a.provider_id, b.provider_id);
    assert!(first.contains(&a.provider_id.to_string()[..8]));
    assert!(second.contains(&b.provider_id.to_string()[..8]));
}

#[test]
fn project_and_once_routes_are_scoped_and_endpoint_changes_unbind_secrets() {
    let mut registry = Registry::default();
    let project = ProjectId::new();
    let mut p =
        Provider::remote(ProviderKind::OpenAiChat, "服务 A", "https://api.example/v1").unwrap();
    p.models = vec!["default".into(), "project".into(), "once".into()];
    let saved = registry.register(p).unwrap();
    let route = |name: &str| ModelRoute {
        provider_id: saved.id,
        model_id: name.into(),
    };
    registry
        .choose(Purpose::Notes, None, Some(route("default")))
        .unwrap();
    registry
        .choose(Purpose::Notes, Some(project), Some(route("project")))
        .unwrap();
    registry.bind_key(saved.id, true).unwrap();
    assert_eq!(
        registry
            .resolve(Purpose::Notes, ProjectId::new(), None)
            .unwrap()
            .model_id,
        "default"
    );
    assert_eq!(
        registry
            .resolve(Purpose::Notes, project, Some(route("once")))
            .unwrap()
            .model_id,
        "once"
    );
    let frozen = registry.resolve(Purpose::Notes, project, None).unwrap();
    assert_eq!(frozen.model_id, "project");
    assert!(
        registry
            .resolve(Purpose::Notes, project, Some(route("not-saved")))
            .is_err()
    );
    let mut edit = registry.provider(saved.id).unwrap().clone();
    assert!(edit.key_bound());
    edit.base_url = "https://other.example".into();
    let updated = registry.register(edit).unwrap();
    assert!(!updated.key_bound());
    assert!(updated.revision > frozen.revision);
    assert!(registry.check(&frozen).is_err());
    assert_eq!(frozen.base_url, "https://api.example/v1");
    assert!(registry.choices(Purpose::Notes).is_empty());
    assert!(
        registry
            .resolve(Purpose::Notes, ProjectId::new(), None)
            .is_err()
    );
    assert!(registry.resolve(Purpose::Notes, project, None).is_err());
    assert!(
        registry
            .resolve(Purpose::Notes, project, Some(route("once")))
            .is_err()
    );
    let mut restricted = updated;
    restricted.set_model_enabled("once", true);
    restricted.translation_only = true;
    registry.register(restricted).unwrap();
    assert!(registry.resolve(Purpose::Notes, project, None).is_err());
    assert!(registry.choices(Purpose::Research).is_empty());
    assert!(
        registry
            .resolve(Purpose::Translate, project, Some(route("once")))
            .is_ok()
    );
}

#[test]
fn no_project_translation_ignores_legacy_nil_override_and_rejects_new_ones() {
    let nil: ProjectId = "00000000-0000-0000-0000-000000000000".parse().unwrap();
    let project = ProjectId::new();
    let mut registry = Registry::default();
    let mut provider = Provider::remote(
        ProviderKind::LocalEndpoint,
        "本机",
        "http://127.0.0.1:8080/v1",
    )
    .unwrap();
    provider.models = vec!["default".into(), "project".into(), "legacy".into()];
    let provider = registry.register(provider).unwrap();
    let route = |id: &str| ModelRoute {
        provider_id: provider.id,
        model_id: id.into(),
    };
    let mut persisted = serde_json::to_value(registry.assignments()).unwrap();
    persisted["projects"][nil.to_string()] = json!({
        "Translate": route("legacy"),
    });
    let mut registry = Registry::load(
        vec![provider.clone()],
        serde_json::from_value(persisted).unwrap(),
    )
    .unwrap();
    registry
        .choose(Purpose::Translate, None, Some(route("default")))
        .unwrap();
    registry
        .choose(Purpose::Translate, Some(project), Some(route("project")))
        .unwrap();

    assert_eq!(
        registry
            .resolve(Purpose::Translate, nil, None)
            .unwrap()
            .model_id,
        "default"
    );
    assert_eq!(
        registry
            .resolve(Purpose::Translate, project, None)
            .unwrap()
            .model_id,
        "project"
    );
    assert!(
        registry
            .choose(Purpose::Translate, Some(nil), Some(route("project")))
            .is_err()
    );
    assert_eq!(
        registry
            .resolve(Purpose::Translate, nil, None)
            .unwrap()
            .model_id,
        "default"
    );
}

#[tokio::test]
async fn expired_session_binding_never_falls_back_to_a_previous_windows_credential() {
    let mut registry = Registry::default();
    let service = registry
        .register(
            Provider::remote(
                ProviderKind::LocalEndpoint,
                "会话服务",
                "http://127.0.0.1:12888/v1",
            )
            .unwrap(),
        )
        .unwrap();
    registry.bind_session_key(service.id).unwrap();
    let row = serde_json::to_vec(registry.provider(service.id).unwrap()).unwrap();
    let recovered: Provider = serde_json::from_slice(&row).unwrap();
    assert!(recovered.session_only());
    let next = Registry::load(vec![recovered.clone()], Default::default()).unwrap();
    let gateway = Gateway::new(next, Credentials::default()).unwrap();
    assert!(matches!(
        gateway.list_models(&recovered).await,
        Err(rd_core::DeskError::Missing(_))
    ));
}

#[test]
fn translation_never_exports_local_correlators_or_original_protected_spans() {
    let id = Revision::of(b"local-id");
    let block = BlockRequest {
        id,
        text: "The index contains <P0> vectors.".into(),
        protected_spans: vec!["private-span".into()],
        target_language: "zh-CN".into(),
    };
    let request = translation_request(&block, &[("index".into(), "索引".into())]);
    assert!(request.system.is_none());
    let [message] = &request.messages[..] else {
        panic!("one user turn required")
    };
    assert_eq!(message.role, "user");
    for wanted in ["索引", "简体中文", "<P0>", "只需要输出翻译后的结果"] {
        assert!(message.content.contains(wanted));
    }
    assert!(!message.content.contains("private-span"));
    assert!(!message.content.contains(&id.to_string()));
}

async fn local_gateway() -> (TcpListener, Gateway, ModelRoute) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let mut provider = Provider::remote(ProviderKind::LocalEndpoint, "本地代理", &url).unwrap();
    provider.models.push("model-1".into());
    let mut registry = Registry::default();
    let choice = ModelRoute {
        provider_id: registry.register(provider).unwrap().id,
        model_id: "model-1".into(),
    };
    let gateway = Gateway::new(registry, Credentials::default()).unwrap();
    (listener, gateway, choice)
}

async fn answer_local_completion(
    listener: &TcpListener,
    code: u16,
    body: &str,
) -> serde_json::Value {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut bytes = Vec::new();
    loop {
        let n = socket.read_buf(&mut bytes).await.unwrap();
        assert_ne!(n, 0);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = std::str::from_utf8(&bytes[..end]).unwrap();
            let length = head
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            if bytes.len() >= end + 4 + length {
                break;
            }
        }
    }
    let wire = String::from_utf8(bytes).unwrap();
    let (head, payload) = wire.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /v1/chat/completions HTTP/1.1"));
    assert!(!head.to_ascii_lowercase().contains("authorization:"));
    let response = format!(
        "HTTP/1.1 {code} Test\r\nContent-Type: application/json\r\nLocation: /wrong\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    serde_json::from_str(payload).unwrap()
}

#[tokio::test]
async fn translation_temperature_is_per_ticket_and_invalid_values_never_send() {
    let (listener, gateway, choice) = local_gateway().await;
    let gate = Gate::default();
    let ticket = |purpose, request| {
        let scope = Scope::default();
        let route = gateway
            .resolve(purpose, scope.project_id, Some(choice.clone()))
            .unwrap();
        let send = gate.stage(
            scope,
            Effect::Send(Disclosure {
                route,
                description: "仅一段".into(),
                requests: vec![request],
            }),
        );
        let permit = gate.decide(send, Decision::Approve).unwrap().unwrap();
        permit.into_calls().unwrap().pop().unwrap()
    };
    let block = BlockRequest {
        id: Revision::of(b"local"),
        text: "An index.".into(),
        protected_spans: vec![],
        target_language: "zh-CN".into(),
    };
    let translation = translation_request(&block, &[]);
    let approved = json!(translation.messages);
    let sample = tokio::spawn(async move {
        let body = r#"{"model":"model-1","choices":[{"message":{"content":"答复"},"finish_reason":"stop"}]}"#;
        for expected in [0.0, 0.7, 1.0] {
            let wire = answer_local_completion(&listener, 200, body).await;
            assert!(wire["temperature"].is_f64());
            assert_eq!(wire["temperature"], expected);
            assert_eq!(wire["messages"], approved);
        }
        let chat = answer_local_completion(&listener, 200, body).await;
        assert_eq!(chat["messages"][1]["content"], "所选段落");
        assert!(chat.get("temperature").is_none());
    });
    for value in [11, u8::MAX, 0, 7, 10] {
        let call = ticket(Purpose::Translate, translation.clone());
        let reply = gateway
            .complete_translation(call, CancellationToken::new(), value)
            .await;
        if value > 10 {
            assert!(matches!(reply, Err(rd_core::DeskError::Invalid(_))));
        } else {
            assert_eq!(reply.unwrap().text, "答复");
        }
    }
    let call = ticket(Purpose::Research, request());
    let reply = gateway
        .complete(call, CancellationToken::new())
        .await
        .unwrap();
    let m = reply.details.metrics().unwrap();
    assert_eq!(m.reported(), Some("model-1"));
    assert!(m.elapsed_ms.is_some() && m.rate().is_none());
    assert!(m.input.is_none() && m.context_window.is_none() && m.limits.is_empty());
    sample.await.unwrap();
}

#[tokio::test]
async fn third_party_loopback_only_gets_approved_content_and_never_follows_redirects() {
    let (listener, gateway, choice) = local_gateway().await;
    let route = gateway
        .resolve(Purpose::Research, ProjectId::new(), Some(choice))
        .unwrap();
    let gate = Gate::default();
    let effect = Effect::Send(Disclosure {
        route,
        description: "仅一段".into(),
        requests: vec![request()],
    });
    let proposal = gate.stage(Scope::default(), effect.clone());
    assert!(gate.decide(proposal, Decision::Reject).unwrap().is_none());
    let sample = tokio::spawn(async move {
        for code in [401, 429, 302, 400, 200] {
            let body = if code == 200 {
                r#"{"model":"model-2","choices":[{"message":{"content":"private-body"},"finish_reason":"stop"}]}"#
            } else {
                r#"{"error":{"code":"context_length_exceeded","message":"private-body"}}"#
            };
            let wire = answer_local_completion(&listener, code, body).await;
            assert_eq!(wire["messages"][1]["content"], "所选段落");
        }
    });
    for wanted in ["401", "429", "302", "Context limit", "model ID"] {
        let proposal = gate.stage(Scope::default(), effect.clone());
        let permit = gate.decide(proposal, Decision::Approve).unwrap().unwrap();
        let ticket = permit.into_calls().unwrap().pop().unwrap();
        let result = gateway
            .complete(ticket, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(result.to_string().contains(wanted), "{result}");
        assert!(!result.to_string().contains("private-body"));
    }
    sample.await.unwrap();
}
