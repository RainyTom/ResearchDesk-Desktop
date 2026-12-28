use super::*;
use Harness::*;

#[test]
fn reasoning_effort_is_allowlisted_and_never_reenables_tools() {
    use rd_core::ReasoningEffort::*;
    let muse = "opencode-go/muse-ember-1.1";
    let spec = Protocol::spec_with_effort(Omp, muse, Max).unwrap();
    assert!(spec.args.ends_with(&[
        "--model".into(),
        muse.into(),
        "--thinking".into(),
        "max".into()
    ]));
    assert!(spec.args.iter().any(|s| s == "--no-tools"));
    let configured =
        Protocol::spec_with_effort(Omp, "opencode-go/muse-ember-1.1:max", Low).unwrap();
    assert!(configured.args.ends_with(&[
        "--model".into(),
        muse.into(),
        "--thinking".into(),
        "low".into()
    ]));
    assert!(Protocol::spec_with_effort(Omp, "opencode-go/muse-ember-1.1:unknown", Low).is_err());
    assert!(
        !Protocol::spec(Omp, muse)
            .unwrap()
            .args
            .iter()
            .any(|s| s == "--thinking")
    );
    for (kind, model) in [
        (Pi, muse),
        (Omp, "unknown/muse-ember-1.1"),
        (Omp, ""),
        (Codex, "custom"),
    ] {
        assert!(Protocol::spec_with_effort(kind, model, High).is_err());
    }
    let codex = Protocol::spec_with_effort(Codex, "gpt-5.5", XHigh).unwrap();
    assert_eq!(codex.args, ["app-server", "--listen", "stdio://"]);
    assert_eq!(codex.env["RD_CODEX_EFFORT"], "xhigh");
    assert!(Protocol::spec_with_effort(Codex, "gpt-5.5", Max).is_err());
}

#[test]
fn fixed_launch_and_model_boundary() {
    for kind in [Claude, Pi, Omp, OpenCode, Codex] {
        assert!(Protocol::supports(kind));
        let default = Protocol::spec(kind, "").unwrap();
        assert!(!default.args.iter().any(|a| a == "--model"));
        for invalid in [
            "--tools",
            "a\n--auto",
            "a b",
            "a\0",
            "../model",
            "x;cmd",
            "https://user@host",
            "a,*",
        ] {
            assert!(Protocol::spec(kind, invalid).is_err());
        }
        let model = if kind == OpenCode {
            "provider/model#high"
        } else {
            "model-1.2"
        };
        let spec = Protocol::spec(kind, model).unwrap();
        if kind == Codex {
            assert_eq!(spec.args, ["app-server", "--listen", "stdio://"]);
        } else {
            assert!(spec.args.ends_with(&["--model".into(), model.into()]));
        }
        match kind {
            Pi | Omp => {
                for flag in [
                    "--print",
                    "--no-tools",
                    "--no-context-files",
                    "--no-extensions",
                    "--no-session",
                ] {
                    assert!(spec.args.iter().any(|a| a == flag));
                }
            }
            Claude => {
                assert!(spec.args.windows(2).any(|a| a == ["--tools", ""]));
                assert!(spec.args.iter().any(|a| a == "--strict-mcp-config"));
            }
            OpenCode => {
                assert!(spec.args.iter().any(|a| a == "--standalone"));
                let config: Value =
                    serde_json::from_str(&spec.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
                assert_eq!(config["agents"]["research-desk"]["steps"], 1);
                for action in [
                    "tool.use",
                    "mcp.use",
                    "websearch.use",
                    "skill.use",
                    "plugin.use",
                ] {
                    assert!(config["policies"].as_array().unwrap().iter().any(|rule| {
                        rule["action"] == action
                            && rule["resource"] == "*"
                            && rule["effect"] == "deny"
                    }));
                }
            }
            _ => {}
        }
    }
    for kind in [Antigravity, Dsh] {
        assert!(!Protocol::supports(kind));
        assert!(!Protocol::reason(kind).is_empty());
        assert!(Protocol::spec(kind, "").is_err());
        assert!(Protocol::decode(kind, b"answer").is_err());
    }
}

#[test]
fn only_completed_assistant_text_survives() {
    let pi = br#"{"type":"message_end","message":{"role":"user","content":"private"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"partial"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"a "},{"type":"text","text":"b"}]}}
{"type":"agent_end","messages":[]}"#;
    for kind in [Pi, Omp] {
        assert_eq!(Protocol::decode(kind, pi).unwrap(), "a b");
        assert!(Protocol::decode(kind, &pi[..pi.len() - 2]).is_err());
    }
    let events = br#"{"type":"step_start"}
{"type":"reasoning","part":{"text":"private"}}
{"type":"text","part":{"text":"a "}}
{"type":"text","part":{"text":"b"}}
{"type":"step_finish","part":{"reason":"stop"}}"#;
    assert_eq!(Protocol::decode(OpenCode, events).unwrap(), "a b");
    let result = br#"{"type":"result","subtype":"success","is_error":false,"result":"answer","session_id":"private"}"#;
    assert_eq!(Protocol::decode(Claude, result).unwrap(), "answer");
    assert!(Protocol::decode(Codex, result).is_err());
}

#[test]
fn diagnostics_and_partial_or_tool_results_never_become_answers() {
    for (kind, data) in [
        (
            Claude,
            r#"{"type":"result","subtype":"success","is_error":true,"result":"private"}"#,
        ),
        (
            Claude,
            r#"{"type":"result","subtype":"success","is_error":false,"stop_reason":"max_tokens","result":"private"}"#,
        ),
        (
            OpenCode,
            "{\"type\":\"text\",\"part\":{\"text\":\"private\"}}\n{\"type\":\"error\"}",
        ),
        (OpenCode, r#"{"type":"tool_use","part":{"text":"private"}}"#),
        (
            Pi,
            r#"{"type":"message_end","message":{"role":"assistant","stopReason":"length","content":[{"type":"text","text":"private"}]}}"#,
        ),
        (
            Omp,
            r#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"toolCall","text":"private"}]}}"#,
        ),
    ] {
        assert!(
            !Protocol::decode(kind, data.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("private")
        );
    }
    for kind in Harness::ALL {
        for output in [b"private".as_slice(), b"", b"\xff"] {
            assert!(Protocol::decode(kind, output).is_err());
        }
    }
}

fn start(session: &mut CodexSession<'_>) {
    assert!(!session.initialize().contains("private"));
    let CodexStep::Send(start) = session
        .receive(br#"{"id":1,"result":{"userAgent":"codex"}}"#, "private")
        .unwrap()
    else {
        panic!()
    };
    assert!(!start.contains("private"));
    let frame: Value = serde_json::from_str(start.lines().nth(1).unwrap()).unwrap();
    assert_eq!(frame["params"]["isolatedDynamicTools"], true);
    assert_eq!(frame["params"]["dynamicTools"], serde_json::json!([]));
    assert_eq!(frame["params"]["environments"], serde_json::json!([]));
}

const THREAD: &str = r#"{"id":2,"result":{"isolatedDynamicTools":true,"model":"m","thread":{"id":"t","ephemeral":true,"turns":[]},"instructionSources":[]}}"#;

#[test]
fn codex_requires_isolated_echo_and_empty_history_before_disclosure() {
    for rejected in [
        THREAD.replace("\"isolatedDynamicTools\":true,", ""),
        THREAD.replace(
            "\"isolatedDynamicTools\":true",
            "\"isolatedDynamicTools\":false",
        ),
        THREAD.replace("\"ephemeral\":true", "\"ephemeral\":false"),
        THREAD.replace("\"turns\":[]", "\"turns\":[{}]"),
        THREAD.replace("\"m\"", "\"other\""),
        THREAD.replace(
            "\"instructionSources\":[]",
            "\"instructionSources\":[\"private\"]",
        ),
        THREAD.replace(
            "\"instructionSources\":[]",
            "\"instructionSources\":[],\"dynamicTools\":[{}]",
        ),
        r#"{"method":"item/commandExecution/requestApproval","id":2,"params":{}}"#.into(),
    ] {
        let mut session = CodexSession::new("m", None);
        start(&mut session);
        assert!(session.receive(rejected.as_bytes(), "private").is_err());
    }
}

fn running() -> CodexSession<'static> {
    let mut session = CodexSession::new("m", None);
    start(&mut session);
    let prompt = "private\n\"x\"";
    let CodexStep::SendPrompt(send) = session.receive(THREAD.as_bytes(), prompt).unwrap() else {
        panic!()
    };
    assert_eq!(send.lines().count(), 1);
    let frame: Value = serde_json::from_str(&send).unwrap();
    assert_eq!(frame["params"]["input"][0]["text"], prompt);
    assert!(frame["params"].get("effort").is_none());
    assert!(matches!(
        session.receive(
            br#"{"id":3,"result":{"turn":{"id":"u","status":"inProgress"}}}"#,
            prompt
        ),
        Ok(CodexStep::Wait)
    ));
    session
}

#[test]
fn codex_ignores_deltas_and_rejects_cross_turn_and_late_events() {
    let item = r#"{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"agentMessage","phase":"final_answer","text":"reply"}}}"#;
    for invalid in [
        item.replace("\"u\"", "\"other\""),
        item.replace("\"t\"", "\"other\""),
        item.replace("agentMessage", "commandExecution"),
    ] {
        assert!(running().receive(invalid.as_bytes(), "").is_err());
    }
    let mut session = running();
    for frame in [
        r#"{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"t","turnId":"u","delta":"private"}}"#.into(),
        r#"{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"reasoning","summary":["Public summary"],"content":["private"],"encryptedContent":"private"}}}"#.into(),
        item.replace("final_answer", "commentary"),
        item.replace("agentMessage", "reasoning"),
        item.replace("item/completed", "item/agentMessage/delta"),
        item.into(),
    ] {
        assert!(matches!(
            session.receive(frame.as_bytes(), ""),
            Ok(CodexStep::Wait)
        ));
    }
    let end = br#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}"#;
    let Ok(CodexStep::Done(text, details)) = session.receive(end, "") else {
        panic!()
    };
    assert_eq!(text, "reply");
    assert_eq!(details.summary(), Some("Public summary"));
    assert!(session.receive(item.as_bytes(), "").is_err());
}

#[test]
fn native_metrics_only_count_the_final_assistant_once() {
    let events = br#"{"type":"session","id":"s"}
{"type":"message_update","usage":{"input":500,"output":42}}
{"type":"message_end","message":{"role":"assistant","model":"gpt-5.5","stopReason":"stop","content":[{"type":"text","text":"OK"}],"usage":{"input":12,"output":9,"cacheRead":8,"cacheWrite":4,"reasoning":5,"totalTokens":133,"contextTokens":29}}}
{"type":"agent_end","messages":[{"role":"assistant","usage":{"input":80,"output":51}}]}"#;
    for kind in [Pi, Omp] {
        let (answer, details) = Protocol::decode_with_details(kind, events).unwrap();
        let m = details.metrics().unwrap();
        assert_eq!(answer, "OK");
        assert_eq!(m.reported(), Some("gpt-5.5"));
        assert_eq!((m.input, m.output), (Some(24), Some(9)));
        assert_eq!((m.cache_read, m.cache_write), (Some(8), Some(4)));
        assert_eq!((m.context_used, m.context_window), (Some(29), None));
    }
}

#[test]
fn native_metrics_do_not_publish_estimates_hidden_usage_or_masked_counters() {
    use serde_json::json;
    for usage in [
        json!({"private":true,"input":7,"output":1,"contextTokens":9}),
        json!({"tokensMissing":true,"input":0,"output":0,"cacheRead":0,"cacheWrite":0}),
        json!({"input":u64::MAX,"cacheRead":-1,"output":"2","contextTokensSource":"estimate","contextTokens":9}),
        json!({"input":4,"cacheRead":1.25,"output":-1}),
        json!({"input":8,"output":12,"issue":"unavailable"}),
    ] {
        let event = json!({"type":"message_end","message":{
            "role":"assistant","model":"https://private.example","stopReason":"stop",
            "content":[{"type":"text","text":"OK"}],"usage":usage
        }});
        let (answer, d) = Protocol::decode_with_details(Omp, event.to_string().as_bytes()).unwrap();
        assert_eq!(answer, "OK");
        if let Some(m) = d.metrics() {
            assert_eq!((m.input, m.output, m.context_used), (None, None, None));
            assert_eq!(
                (m.cache_read, m.cache_write, m.reported()),
                (None, None, None)
            );
        }
    }
    let partial = br#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"OK"}],"usage":{"input":6,"output":0,"cacheRead":0,"cacheReadMissing":true}}}"#;
    let (_, d) = Protocol::decode_with_details(Omp, partial).unwrap();
    let m = d.metrics().unwrap();
    assert_eq!(
        (m.input, m.output, m.cache_read, m.cache_write),
        (Some(6), Some(0), None, None)
    );
    assert_eq!(m.cache_ratio(), None);
}

#[test]
fn native_metrics_masked_nonzero_read_cannot_inflate_the_denominator() {
    let event = br#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"OK"}],"usage":{"input":6,"output":4,"cacheRead":15,"cacheReadMissing":true,"cacheWrite":2}}}"#;
    let (_, details) = Protocol::decode_with_details(Omp, event).unwrap();
    let m = details.metrics().unwrap();
    assert_eq!((m.input, m.cache_read, m.cache_ratio()), (None, None, None));
    assert_eq!((m.cache_write, m.output), (Some(2), Some(4)));
}

#[test]
fn native_metrics_context_is_scoped_to_the_reporting_turn() {
    let session = r#"{"type":"session","id":"s"}"#;
    let start = r#"{"type":"turn_start","turnId":"u"}"#;
    let end = r#"{"type":"message_end","turnId":"u","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"OK"}],"usage":{"output":7}}}"#;
    let legacy = r#"{"type":"usage_update","used":1,"size":12}"#;
    let matched = r#"{"type":"usage_update","sessionId":"s","turnId":"u","used":21,"size":4000}"#;
    let other = r#"{"type":"usage_update","sessionId":"s","turnId":"old","used":40,"size":5000}"#;
    let context = |events: String| {
        let (answer, details) = Protocol::decode_with_details(Pi, events.as_bytes()).unwrap();
        assert_eq!(answer, "OK");
        let m = details.metrics().unwrap();
        assert_eq!(m.output, Some(7));
        (m.context_used, m.context_window)
    };
    for events in [
        format!("{legacy}\n{session}\n{end}"),
        format!("{session}\n{legacy}\n{start}\n{end}"),
        format!("{session}\n{matched}\n{end}"),
        format!("{session}\n{start}\n{end}\n{other}"),
        format!("{session}\n{start}\n{matched}\n{start}\n{end}"),
    ] {
        assert_eq!(context(events), (None, None));
    }
    for events in [
        format!("{session}\n{start}\n{matched}\n{end}\n{other}"),
        format!("{session}\n{end}\n{matched}"),
    ] {
        assert_eq!(context(events), (Some(21), Some(4000)));
    }
}

#[test]
fn native_metrics_context_update_cannot_supply_a_reply_or_billing_data() {
    let answer = r#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"OK"}],"usage":{"output":7}}}"#;
    let update = r#"{"type":"usage_update","used":21,"size":4000,"output":900,"planType":"pro","cost":{"amount":9}}"#;
    assert!(Protocol::decode(Omp, update.as_bytes()).is_err());
    for events in [format!("{answer}\n{update}"), format!("{update}\n{answer}")] {
        let (_, d) = Protocol::decode_with_details(Omp, events.as_bytes()).unwrap();
        let m = d.metrics().unwrap();
        assert_eq!((m.context_used, m.context_window), (Some(21), Some(4000)));
        assert_eq!((m.input, m.output, m.plan), (None, Some(7), None));
    }
    let tool = r#"{"type":"tool_execution_start","toolName":"write"}"#;
    let events = format!("{update}\n{tool}\n{answer}");
    assert!(Protocol::decode(Omp, events.as_bytes()).is_err());
    for event in [
        r#"{"type":"usage_update","used":42,"size":2}"#,
        r#"{"type":"usage_update","used":42,"size":8000,"hidden":true}"#,
        r#"{"type":"usage_update","used":42,"size":8000,"sessionId":"other"}"#,
        r#"{"type":"usage_update","used":1,"size":"8000"}"#,
    ] {
        let events = format!("{{\"type\":\"session\",\"id\":\"s\"}}\n{answer}\n{event}");
        let (_, d) = Protocol::decode_with_details(Omp, events.as_bytes()).unwrap();
        let m = d.metrics().unwrap();
        assert_eq!((m.context_used, m.context_window), (None, None));
    }
}

#[test]
fn native_metrics_claude_uses_main_loop_only_and_requires_unique_model() {
    let mut result = serde_json::json!({
        "type":"result","is_error":false,"subtype":"success","result":"OK",
        "usage":{"input_tokens":2,"output_tokens":8,"cache_read_input_tokens":13,
            "cache_creation_input_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":5}},
        "modelUsage":{"claude-sonnet-4":{"inputTokens":700,"outputTokens":900,"contextWindow":200000}}
    });
    let decode = |value: &Value| {
        Protocol::decode_with_details(Claude, value.to_string().as_bytes())
            .unwrap()
            .1
    };
    let d = decode(&result);
    let m = d.metrics().unwrap();
    assert_eq!(
        (m.input, m.output, m.cache_read, m.cache_write),
        (Some(20), Some(8), Some(13), Some(5))
    );
    assert_eq!(
        (m.reported(), m.context_window),
        (Some("claude-sonnet-4"), Some(200000))
    );
    result["modelUsage"]["other"] = serde_json::json!({"contextWindow":128000});
    let d = decode(&result);
    let m = d.metrics().unwrap();
    assert_eq!(
        (m.reported(), m.context_window, m.input),
        (None, None, Some(20))
    );
    result["tool_calls"] = serde_json::json!([{"name":"write"}]);
    assert!(Protocol::decode(Claude, result.to_string().as_bytes()).is_err());
}

#[test]
fn native_metrics_opencode_counts_separate_reasoning_and_cache_buckets() {
    let events = r#"{"type":"text","sessionID":"s","part":{"messageID":"a","text":"OK","tokens":{"input":800}}}
{"type":"step_finish","sessionID":"s","part":{"messageID":"a","reason":"stop","tokens":{"input":12,"output":10,"reasoning":3,"cache":{"read":4,"write":2}}}}"#;
    let (_, d) = Protocol::decode_with_details(OpenCode, events.as_bytes()).unwrap();
    let m = d.metrics().unwrap();
    assert_eq!(
        (m.input, m.output, m.cache_read, m.cache_write),
        (Some(18), Some(13), Some(4), Some(2))
    );
    for bad in [
        events.replacen("\"s\"", "\"other\"", 1),
        events.replacen("\"a\"", "\"other\"", 1),
        events.replace("\"stop\"", "\"tool-calls\""),
        events.replace(
            "\"reason\":\"stop\"",
            "\"type\":\"tool_use\",\"reason\":\"stop\"",
        ),
    ] {
        assert!(Protocol::decode(OpenCode, bad.as_bytes()).is_err());
    }
}

fn finish_metrics(mut session: CodexSession<'_>) -> OutputDetails {
    let item = br#"{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"agentMessage","text":"OK"}}}"#;
    assert!(matches!(session.receive(item, ""), Ok(CodexStep::Wait)));
    let end = br#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}"#;
    let Ok(CodexStep::Done(answer, details)) = session.receive(end, "") else {
        panic!()
    };
    assert_eq!(answer, "OK");
    details
}

const USAGE: &str = r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"modelContextWindow":4096,"last":{"inputTokens":25,"cachedInputTokens":12,"cacheWriteInputTokens":2,"outputTokens":7,"reasoningOutputTokens":3,"totalTokens":32},"total":{"inputTokens":800,"outputTokens":350,"totalTokens":1150}}}}"#;

#[test]
fn native_metrics_codex_race_requires_both_ids_and_never_binds_a_turn() {
    for id in ["u", "other"] {
        let mut s = CodexSession::new("", None);
        start(&mut s);
        assert!(matches!(
            s.receive(THREAD.as_bytes(), ""),
            Ok(CodexStep::SendPrompt(_))
        ));
        let early = USAGE.replace("\"u\"", &format!("\"{id}\""));
        assert!(matches!(
            s.receive(early.as_bytes(), ""),
            Ok(CodexStep::Wait)
        ));
        let ack = br#"{"id":3,"result":{"turn":{"id":"u","status":"inProgress"}}}"#;
        if id != "u" {
            assert!(s.receive(ack, "").is_err());
            continue;
        }
        assert!(matches!(s.receive(ack, ""), Ok(CodexStep::Wait)));
        let d = finish_metrics(s);
        let m = d.metrics().unwrap();
        assert_eq!(
            (m.input, m.output, m.cache_read, m.cache_write),
            (Some(25), Some(7), Some(12), Some(2))
        );
        assert_eq!((m.context_used, m.context_window), (Some(32), Some(4096)));
    }
    let mut s = CodexSession::new("", None);
    start(&mut s);
    s.receive(THREAD.as_bytes(), "").unwrap();
    s.receive(USAGE.as_bytes(), "").unwrap();
    let item = br#"{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"agentMessage","text":"early"}}}"#;
    assert!(s.receive(item, "").is_err());
    for bad in [
        USAGE.replace("\"u\"", "\"other\""),
        USAGE.replace("\"t\"", "\"other\""),
    ] {
        assert!(running().receive(bad.as_bytes(), "").is_err());
    }
}

#[test]
fn native_metrics_codex_unbound_notifications_do_not_drop_the_reply_or_bind_a_turn() {
    for params in [r#"{"threadId":"t"}"#, r#"{"turnId":"u"}"#, "{}"] {
        let mut s = running();
        let mut event: Value = serde_json::from_str(USAGE).unwrap();
        let usage = event["params"]["tokenUsage"].take();
        event["params"] = serde_json::from_str(params).unwrap();
        event["params"]["tokenUsage"] = usage;
        assert!(matches!(
            s.receive(event.to_string().as_bytes(), ""),
            Ok(CodexStep::Wait)
        ));
        let details = finish_metrics(s);
        let m = details.metrics().unwrap();
        assert_eq!((m.input, m.output, m.context_window), (None, None, None));
    }
    let mut s = CodexSession::new("", None);
    start(&mut s);
    s.receive(THREAD.as_bytes(), "").unwrap();
    s.receive(
        br#"{"method":"thread/tokenUsage/updated","params":{"turnId":"old"}}"#,
        "",
    )
    .unwrap();
    s.receive(
        br#"{"id":3,"result":{"turn":{"id":"u","status":"inProgress"}}}"#,
        "",
    )
    .unwrap();
    finish_metrics(s);
    for conflict in [
        br#"{"method":"thread/tokenUsage/updated","params":{"threadId":"other"}}"#.as_slice(),
        br#"{"method":"thread/tokenUsage/updated","params":{"turnId":"other"}}"#,
    ] {
        assert!(running().receive(conflict, "").is_err());
    }
}

#[test]
fn native_metrics_codex_nullable_windows_keep_reported_percent_only() {
    let mut s = running();
    let quota = br#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"limitId":null,"primary":null,"secondary":{"usedPercent":100,"windowDurationMins":null,"resetsAt":null}}}}"#;
    s.receive(quota, "").unwrap();
    let d = finish_metrics(s);
    let m = d.metrics().unwrap();
    assert_eq!(m.limits.len(), 1);
    assert_eq!(
        (
            m.limits[0].remaining,
            m.limits[0].minutes,
            m.limits[0].resets_at
        ),
        (0, None, None)
    );
}

#[test]
fn native_metrics_codex_replaces_snapshots_and_ignores_unrelated_or_redacted_counts() {
    let mut s = running();
    for event in [
        USAGE,
        r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"last":{"outputTokens":0},"total":{"inputTokens":1000}}}}"#,
        r#"{"method":"unknown","params":{"planType":"plus","tokenUsage":{"last":{"outputTokens":32}}}}"#,
    ] {
        assert!(matches!(
            s.receive(event.as_bytes(), ""),
            Ok(CodexStep::Wait)
        ));
    }
    let d = finish_metrics(s);
    let m = d.metrics().unwrap();
    assert_eq!(
        (m.input, m.output, m.cache_read, m.plan),
        (None, Some(0), None, None)
    );
    assert_eq!((m.context_used, m.context_window), (None, None));
    let mut s = running();
    let invalid = USAGE.replace("\"cachedInputTokens\":12", "\"cachedInputTokens\":200");
    s.receive(invalid.as_bytes(), "").unwrap();
    let d = finish_metrics(s);
    let m = d.metrics().unwrap();
    assert_eq!(
        (m.input, m.cache_read, m.cache_ratio()),
        (Some(25), None, None)
    );
    let mut s = running();
    let hidden = USAGE.replace("\"last\":{", "\"last\":{\"redacted\":true,");
    s.receive(hidden.as_bytes(), "").unwrap();
    let d = finish_metrics(s);
    let m = d.metrics().unwrap();
    assert_eq!((m.input, m.cache_read, m.output), (None, None, None));
}

#[test]
fn native_metrics_codex_uses_only_the_active_bucket_and_clears_on_logout() {
    let mut s = running();
    for event in [
        r#"{"method":"account/updated","params":{"authMode":"chatgpt","planType":"plus","email":"private"}}"#,
        r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":31,"windowDurationMins":15,"resetsAt":1730948100},"secondary":{"usedPercent":0}}}}"#,
        r#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"limitId":"other","primary":{"usedPercent":99},"planType":"pro"}}}"#,
    ] {
        assert!(matches!(
            s.receive(event.as_bytes(), ""),
            Ok(CodexStep::Wait)
        ));
    }
    let d = finish_metrics(s);
    let m = d.metrics().unwrap();
    assert_eq!(m.plan, Some("plus"));
    assert_eq!(m.limits.len(), 2);
    assert_eq!(
        m.limits[0],
        rd_core::RateWindow {
            unit: rd_core::LimitUnit::Percent,
            remaining: 69,
            limit: 100,
            minutes: Some(15),
            resets_at: Some(1730948100),
        }
    );
    assert_eq!(m.limits[1].remaining, 100);
    for logout in [false, true] {
        let mut s = running();
        let quota = br#"{"method":"account/rateLimits/updated","params":{"rateLimits":{"planType":"pro","primary":{"usedPercent":128,"windowDurationMins":0,"resetsAt":1730948100000},"secondary":{"windowDurationMins":30}}}}"#;
        s.receive(quota, "").unwrap();
        if logout {
            s.receive(
                br#"{"method":"account/updated","params":{"authMode":null,"planType":null}}"#,
                "",
            )
            .unwrap();
        }
        let d = finish_metrics(s);
        let m = d.metrics().unwrap();
        if logout {
            assert!(m.limits.is_empty() && m.plan.is_none());
        } else {
            assert_eq!(m.plan, Some("pro"));
            assert_eq!(m.limits.len(), 1);
            assert_eq!(m.limits[0].remaining, 0);
            assert_eq!((m.limits[0].minutes, m.limits[0].resets_at), (None, None));
        }
    }
}
