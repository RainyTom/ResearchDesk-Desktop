//! Fixed stdin-only CLI contracts. These constrain trusted installations, not arbitrary binaries.
use super::{Harness, LaunchSpec};
use rd_core::{DeskError, OutputDetails, ReasoningEffort, Result, tr};
use serde_json::Value;

mod codex;
mod metrics;
pub(super) use codex::{CodexSession, CodexStep};
#[cfg(test)]
mod tests;

/// Protocol selection for native model turns. No discovery, process or credential access.
pub struct Protocol;

pub(super) const CODEX_EFFORT: &str = "RD_CODEX_EFFORT";

// An omp role may already carry a thinking suffix. Do not send two competing overrides.
// Leave all other provider IDs, including arbitrary colon-delimited IDs, untouched.
fn omp_base(model: &str) -> &str {
    match model.rsplit_once(':') {
        Some((id, "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "auto")) => id,
        _ => model,
    }
}

impl Protocol {
    /// Whether this harness has a constrained transport (not an installed-version check).
    pub fn supports(kind: Harness) -> bool {
        !matches!(kind, Harness::Antigravity | Harness::Dsh)
    }

    /// Explain required isolation or why only an interactive handoff is available.
    pub fn reason(kind: Harness) -> &'static str {
        match kind {
            Harness::Antigravity => tr!(
                "Interactive only: agy plan mode and terminal sandbox do not disable all tools.",
                "仅限交互：agy 的规划模式和终端沙箱无法关闭全部工具。"
            ),
            Harness::Dsh => tr!(
                "Interactive only: dsh headless permission presets retain native tools.",
                "仅限交互：dsh 的无界面权限预设仍保留原生工具。"
            ),
            Harness::OpenCode => tr!(
                "Requires OpenCode 2.x from 2.2.6, a private server and a one-step agent with tools denied.",
                "需 OpenCode 2.x（至少 2.2.6），使用独立服务及禁用工具的单步智能体。"
            ),
            Harness::Codex => tr!(
                "Requires app-server confirmation of isolated dynamic tools. Managed hooks still apply.",
                "需 app-server 确认动态工具隔离；管理员策略钩子仍生效。"
            ),
            Harness::Claude => tr!(
                "Safe mode without built-in tools or MCP. Managed policies still apply.",
                "安全模式，禁用内置工具及 MCP。管理员策略仍生效。"
            ),
            Harness::Pi | Harness::Omp => tr!(
                "One turn without tools, extensions or context files.",
                "单轮调用，禁用工具、扩展及上下文文件。"
            ),
        }
    }

    /// Only expose known native levels; never infer capabilities from a user alias or CLI default.
    pub fn efforts(kind: Harness, model: &str) -> &'static [ReasoningEffort] {
        use ReasoningEffort::*;
        // https://github.com/can1357/oh-my-pi/pull/22339
        // https://github.com/openai/codex/blob/main/codex-rs/models-manager/models.json
        let id = match kind {
            Harness::Omp => match omp_base(model).split_once('/') {
                Some((
                    "opencode-go" | "opencode-zen",
                    "muse-ember-1.0" | "muse-ember-1.1" | "muse-ember-1.1-free",
                )) => return &[Default, Minimal, Low, Medium, High, XHigh, Max],
                Some(("openai-codex", id)) => id,
                _ => return &[Default],
            },
            Harness::Codex => model,
            _ => return &[Default],
        };
        match id {
            "gpt-6.3-astra" | "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-sol" | "gpt-6.1-terra"
            | "gpt-6-astra" | "gpt-6-sol" | "gpt-5.6-sol" | "gpt-5.6-terra" => {
                if kind == Harness::Codex {
                    &[Default, Low, Medium, High, XHigh, Max, Ultra]
                } else {
                    &[Default, Low, Medium, High, XHigh, Max]
                }
            }
            "gpt-6-luna" | "gpt-5.6-luna" => &[Default, Low, Medium, High, XHigh, Max],
            "gpt-5.5" | "gpt-5.4" | "gpt-5.3-codex" | "gpt-5.2-codex" => {
                &[Default, Low, Medium, High, XHigh]
            }
            _ => &[Default],
        }
    }

    /// Build an approved native override without accepting free-form flags or changing CLI settings.
    pub fn spec_with_effort(
        kind: Harness,
        model: &str,
        effort: ReasoningEffort,
    ) -> Result<LaunchSpec> {
        if !Self::efforts(kind, model).contains(&effort) {
            return Err(DeskError::Invalid(
                tr!(
                    "This model does not support the selected reasoning level.",
                    "此模型不支持所选推理强度。"
                )
                .into(),
            ));
        }
        let selected = if kind == Harness::Omp && effort != ReasoningEffort::Default {
            omp_base(model)
        } else {
            model
        };
        let mut spec = Self::spec(kind, selected)?;
        if let Some(value) = effort.wire() {
            match kind {
                Harness::Omp => spec.args.extend(["--thinking".into(), value.into()]),
                Harness::Codex => {
                    spec.env.insert(CODEX_EFFORT.into(), value.into());
                }
                _ => unreachable!(),
            }
        }
        Ok(spec)
    }

    /// Produce fixed argv and non-secret environment overrides. An empty ID uses the CLI default.
    /// Codex receives the validated model in `thread/start`, never as a server command option.
    pub fn spec(kind: Harness, model: &str) -> Result<LaunchSpec> {
        if !Self::supports(kind) {
            return Err(DeskError::Unavailable(Self::reason(kind).into()));
        }
        if !model.is_empty() && !valid_model(kind, model) {
            return Err(DeskError::Invalid(
                tr!(
                    "Enter a single model ID, or leave it empty for the CLI default.",
                    "请填写单个模型 ID，或留空使用命令行默认模型。"
                )
                .into(),
            ));
        }
        let (args, env): (&[&str], &[(&str, &str)]) = match kind {
            // https://code.claude.com/docs/en/cli-reference#cli-flags
            // --bare alone keeps shell and file tools and changes native login behavior.
            Harness::Claude => (
                &[
                    "--print",
                    "--output-format",
                    "json",
                    "--safe-mode",
                    "--tools",
                    "",
                    "--strict-mcp-config",
                    "--disable-slash-commands",
                    "--no-session-persistence",
                    "--permission-mode",
                    "dontAsk",
                    "--max-turns",
                    "1",
                ],
                &[
                    ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
                    ("CLAUDE_CODE_DISABLE_ARTIFACT", "1"),
                    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
                    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
                ],
            ),
            // https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/cli/args.ts
            Harness::Pi => (
                &[
                    "--print",
                    "--mode",
                    "json",
                    "--no-session",
                    "--no-tools",
                    "--no-extensions",
                    "--no-context-files",
                    "--no-skills",
                    "--no-prompt-templates",
                    "--no-mcp",
                ],
                &[],
            ),
            // https://github.com/can1357/oh-my-pi/blob/main/packages/coding-agent/src/main.ts
            Harness::Omp => (
                &[
                    "--print",
                    "--mode",
                    "json",
                    "--no-session",
                    "--no-tools",
                    "--no-extensions",
                    "--no-context-files",
                    "--no-skills",
                    "--no-prewalk",
                    "--no-rules",
                    "--no-title",
                ],
                &[],
            ),
            Harness::OpenCode => (
                &[
                    "run",
                    "--standalone",
                    "--format",
                    "json",
                    "--agent",
                    "research-desk",
                ],
                &[("OPENCODE_CONFIG_CONTENT", OPEN_CODE_CONFIG)],
            ),
            Harness::Codex => (&["app-server", "--listen", "stdio://"], &[]),
            Harness::Antigravity | Harness::Dsh => unreachable!(),
        };
        let override_model = !model.is_empty() && kind != Harness::Codex;
        let mut argv = Vec::with_capacity(args.len() + if override_model { 2 } else { 0 });
        argv.extend(args.iter().copied().map(String::from));
        if override_model {
            argv.extend(["--model".into(), model.into()]);
        }
        Ok(LaunchSpec {
            args: argv,
            env: env.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
        })
    }

    /// Extract only a successful final answer from complete UTF-8 stdout after a clean exit.
    /// Codex needs a live capability handshake and cannot be decoded as an offline transcript.
    pub fn decode(kind: Harness, stdout: &[u8]) -> Result<String> {
        Self::decode_with_details(kind, stdout).map(|(answer, _)| answer)
    }

    pub(super) fn decode_with_details(
        kind: Harness,
        stdout: &[u8],
    ) -> Result<(String, OutputDetails)> {
        match kind {
            Harness::Claude => {
                let mut event: Value = serde_json::from_slice(stdout).map_err(|_| invalid())?;
                if event["type"] != "result"
                    || !OutputDetails::visible(&event)
                    || !event["tool_calls"].is_null()
                    || !event["function_call"].is_null()
                    || event["subtype"] != "success"
                    || event["is_error"] != false
                    || (!event["stop_reason"].is_null()
                        && event["stop_reason"] != "end_turn"
                        && event["stop_reason"] != "stop_sequence")
                    || event["permission_denials"]
                        .as_array()
                        .is_some_and(|v| !v.is_empty())
                {
                    return Err(invalid());
                }
                let Value::String(text) = event["result"].take() else {
                    return Err(invalid());
                };
                let mut details = OutputDetails::default();
                details.push_reported_summary(&event);
                if metrics::public(&event) {
                    metrics::claude(details.metrics_mut(), &event);
                }
                details.split_answer(text)
            }
            Harness::Pi | Harness::Omp | Harness::OpenCode => decode_events(kind, stdout),
            Harness::Codex => Err(invalid()),
            Harness::Antigravity | Harness::Dsh => {
                Err(DeskError::Unavailable(Self::reason(kind).into()))
            }
        }
    }
}

#[cfg(test)]
#[test]
fn output_details_only_use_successful_cli_summaries_not_deltas_or_tool_data() {
    let events = br#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"private"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","thinking":"private","summary":"Visible"},{"type":"redacted_thinking","summary":"private"},{"type":"text","text":"Final"}]}}"#;
    let (text, details) = Protocol::decode_with_details(Harness::Omp, events).unwrap();
    assert_eq!(text, "Final");
    assert_eq!(details.summary(), Some("Visible"));
    let tagged = br#"{"type":"result","subtype":"success","is_error":false,"result":"<think>private</think>Answer"}"#;
    let (text, details) = Protocol::decode_with_details(Harness::Claude, tagged).unwrap();
    assert_eq!(text, "Answer");
    assert!(details.summary().is_none());
    let envelope = br#"{"type":"result","subtype":"success","is_error":false,"result":"[{\"type\":\"redacted_thinking\",\"data\":\"private\"}]"}"#;
    assert!(Protocol::decode_with_details(Harness::Claude, envelope).is_err());
    let broken =
        br#"{"type":"result","subtype":"success","is_error":false,"result":"<think>private"}"#;
    assert!(Protocol::decode_with_details(Harness::Claude, broken).is_err());
    let mixed = br#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","summary":"Visible"},{"type":"toolCall","arguments":"private"}]}}"#;
    assert!(Protocol::decode_with_details(Harness::Pi, mixed).is_err());
}

// OpenCode v2.2.6+: https://opencode.ai/docs/policies/ and https://opencode.ai/docs/agents/#steps
// The final step has no tools. Apply both per-agent permissions and hard denies, never --auto.
// The caller must check the pinned version before launch; older clients can ignore policy keys.
const OPEN_CODE_CONFIG: &str = r#"{
    "agents":{"research-desk":{"mode":"primary","steps":1,
        "permissions":[{"action":"*","resource":"*","effect":"deny"}]}},
    "permissions":[{"action":"*","resource":"*","effect":"deny"}],
    "policies":[
        {"action":"tool.use","resource":"*","effect":"deny"},
        {"action":"mcp.use","resource":"*","effect":"deny"},
        {"action":"skill.use","resource":"*","effect":"deny"},
        {"action":"plugin.use","resource":"*","effect":"deny"},
        {"action":"websearch.use","resource":"*","effect":"deny"}
    ]
}"#;

fn valid_model(kind: Harness, model: &str) -> bool {
    let token = |part: &str| {
        part.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
    };
    let (id, variant) = model
        .split_once('#')
        .map_or((model, None), |(id, v)| (id, Some(v)));
    model.len() <= 256
        && !model.contains("..")
        && variant.is_none_or(|v| kind == Harness::OpenCode && token(v))
        && (kind != Harness::OpenCode || id.contains('/'))
        && id.split(['/', ':']).all(token)
}

fn invalid() -> DeskError {
    DeskError::Protocol(
        tr!(
            "The CLI did not return a complete, tool-free answer. Check its version and sign-in.",
            "命令行未返回完整的无工具回答。请检查版本和登录状态。"
        )
        .into(),
    )
}

// Keep optional native IDs local to this one stdout stream. Legacy framings omit them.
fn bind_id(bound: &mut Option<String>, id: Option<&Value>) -> Result<()> {
    if let Some(id) = id {
        let id = id
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(invalid)?;
        if let Some(expected) = bound.as_deref() {
            if expected != id {
                return Err(invalid());
            }
        } else {
            *bound = Some(id.to_owned());
        }
    }
    Ok(())
}

// https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/json.md
// https://github.com/can1357/oh-my-pi/blob/main/packages/coding-agent/src/modes/print-mode.ts
// https://github.com/anomalyco/opencode/blob/v2.2.6/packages/cli/src/run/noninteractive.ts
fn decode_events(kind: Harness, stdout: &[u8]) -> Result<(String, OutputDetails)> {
    let mut text = String::new();
    let mut details = OutputDetails::default();
    let mut finished = false;
    let mut session_id = None;
    let mut message_id = None;
    let mut turn_id = None;
    for line in std::str::from_utf8(stdout)
        .map_err(|_| invalid())?
        .lines()
        .filter(|s| !s.trim().is_empty())
    {
        let event: Value = serde_json::from_str(line).map_err(|_| invalid())?;
        let ty = event["type"].as_str().ok_or_else(invalid)?;
        if kind == Harness::OpenCode {
            let part = &event["part"];
            bind_id(&mut session_id, event.get("sessionID"))?;
            bind_id(&mut session_id, part.get("sessionID"))?;
            bind_id(&mut message_id, part.get("messageID"))?;
            match ty {
                "step_start" if !finished => {}
                "reasoning" if !finished => details.push_reported_summary(&event["part"]),
                "text" if !finished && OutputDetails::visible_answer(&event["part"]) => {
                    text.push_str(event["part"]["text"].as_str().ok_or_else(invalid)?)
                }
                "step_finish"
                    if !finished
                        && part["reason"] == "stop"
                        && (part["type"].is_null() || part["type"] == "step-finish")
                        && part["tool_calls"].is_null()
                        && part["function_call"].is_null() =>
                {
                    if metrics::public(&event) {
                        metrics::opencode(details.metrics_mut(), part);
                    }
                    finished = true;
                }
                _ => return Err(invalid()),
            }
            continue;
        }
        match ty {
            "session" | "turn_start" if !finished => {
                // Before a final message, only a provisional context snapshot can exist.
                details = OutputDetails::default();
                turn_id = None;
                if ty == "session" {
                    bind_id(&mut session_id, event.get("id"))?;
                } else {
                    bind_id(&mut session_id, event.get("sessionId"))?;
                    bind_id(&mut turn_id, event.get("turnId"))?;
                }
            }
            "message_end" if event["message"]["role"] == "user" && !finished => {}
            "message_end" if !finished => {
                let message = &event["message"];
                if message["role"] != "assistant"
                    || !OutputDetails::visible_answer(message)
                    || !message["tool_calls"].is_null()
                    || !message["function_call"].is_null()
                    || message["stopReason"] != "stop"
                    || !message["errorMessage"].is_null()
                {
                    return Err(invalid());
                }
                // Deltas and agent_end repeat the same data; message_end is authoritative.
                for block in message["content"].as_array().ok_or_else(invalid)? {
                    match block["type"].as_str() {
                        Some("thinking") => details.push_reported_summary(block),
                        Some("redacted_thinking") => {}
                        Some("text") if OutputDetails::visible(block) => {
                            text.push_str(block["text"].as_str().ok_or_else(invalid)?);
                        }
                        _ => return Err(invalid()),
                    }
                }
                bind_id(&mut session_id, event.get("sessionId"))?;
                bind_id(&mut session_id, message.get("sessionId"))?;
                bind_id(&mut turn_id, event.get("turnId"))?;
                bind_id(&mut turn_id, message.get("turnId"))?;
                if metrics::public(&event) && metrics::public(message) {
                    metrics::assistant(details.metrics_mut(), message);
                }
                finished = true;
            }
            "agent_start" | "message_start" | "message_update" if !finished => {}
            "turn_end" | "agent_end" | "agent_settled"
                if finished && event["willRetry"] != true => {}
            "notice" if event["level"] != "error" => {}
            "usage_update" => metrics::context(
                &mut details,
                &event,
                session_id.as_deref(),
                turn_id.as_deref(),
            ),
            _ => return Err(invalid()),
        }
    }
    if !finished {
        return Err(invalid());
    }
    details.split_answer(text)
}
