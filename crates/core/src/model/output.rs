//! Ephemeral annotations on a completed, tool-free reply.
use super::TurnMetrics;
use crate::{DeskError, Result, tr};
use serde_json::Value;
use std::fmt;

const MAX_BYTES: usize = 4096;

/// Public summary text and fixed local operation names, never a provider event or tool payload.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutputDetails {
    summary: String,
    tools: Vec<&'static str>,
    metrics: Option<Box<TurnMetrics>>,
}

impl fmt::Debug for OutputDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputDetails")
            .field("summary_bytes", &self.summary.len())
            .field("tool_count", &self.tools.len())
            .finish()
    }
}

impl OutputDetails {
    /// Ephemeral measurements for this delivery only.
    pub fn metrics(&self) -> Option<&TurnMetrics> {
        self.metrics.as_deref()
    }

    /// Allocate the meter only for deliveries that supply observations.
    pub fn metrics_mut(&mut self) -> &mut TurnMetrics {
        self.metrics.get_or_insert_with(Box::default)
    }

    /// Suppress a rejected summary while preserving safe counters and operation names.
    pub fn clear_summary(&mut self) {
        self.summary.clear();
    }

    /// Public text only, bounded to 4096 UTF-8 bytes, with no Markdown interpretation.
    pub fn summary(&self) -> Option<&str> {
        (!self.summary.is_empty()).then_some(&self.summary)
    }

    /// Append an explicitly visible summary block, never a raw event or a signed payload.
    pub fn push_summary(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty()
            || self.summary.len() >= MAX_BYTES - 3
            || text.chars().any(|c| c.is_control() && !c.is_whitespace())
            || contains_trace(text)
        {
            return;
        }
        if !self.summary.is_empty() {
            self.summary.push('\n');
        }
        let room = MAX_BYTES - self.summary.len();
        if text.len() <= room {
            self.summary.push_str(text);
        } else {
            self.summary
                .push_str(&text[..text.floor_char_boundary(room - 3)]);
            self.summary.push('…');
        }
    }

    /// Only read the provider's dedicated summary field, never sibling content or signatures.
    pub fn push_reported_summary(&mut self, block: &Value) {
        if !Self::visible(block) {
            return;
        }
        let value = block.get("reasoning_summary").unwrap_or(&block["summary"]);
        let parts = value
            .as_array()
            .map_or(std::slice::from_ref(value), Vec::as_slice);
        for part in parts {
            if let Some(text) = part.as_str() {
                self.push_summary(text);
            } else if part["type"] == "summary_text"
                && Self::visible(part)
                && let Some(text) = part["text"].as_str()
            {
                self.push_summary(text);
            }
        }
    }

    /// Check visibility flags before reading a known public field on a supported block.
    pub fn visible(block: &Value) -> bool {
        if matches!(
            block["type"].as_str(),
            Some("redacted_thinking" | "reasoning.encrypted" | "encrypted")
        ) {
            return false;
        }
        ["private", "hidden", "redacted", "encrypted"]
            .iter()
            .all(|key| {
                let flag = &block[*key];
                flag.is_null() || flag.as_bool() == Some(false)
            })
            && (block["visibility"].is_null() || block["visibility"] == "public")
    }

    /// A private event cannot supply the final answer, even if it also has a text field.
    pub fn visible_answer(block: &Value) -> bool {
        Self::visible(block) && !block["type"].as_str().is_some_and(trace_type)
    }

    /// Local operation identifiers only. Names come from the desktop, not model output.
    pub fn tools(&self) -> &[&'static str] {
        &self.tools
    }

    /// Record an actual completed desktop operation, without arguments or paths.
    pub fn record_tool(&mut self, name: &'static str) {
        if !self.tools.contains(&name) {
            self.tools.push(name);
        }
    }

    /// Discard a leading `<think>` block. Only explicit public summary fields are displayable.
    /// Reject ambiguous, nested, escaped or partial traces instead of guessing at a boundary.
    pub fn split_answer(self, mut text: String) -> Result<(String, Self)> {
        let invalid = || {
            DeskError::Protocol(
                tr!(
                    "Incomplete or unsupported reply format. Ask for a text-only answer.",
                    "回复格式不完整或不受支持，请要求模型仅返回正文。"
                )
                .into(),
            )
        };
        if let Some(rest) = text.trim_start().strip_prefix("<think>") {
            let (discarded, body) = rest.split_once("</think>").ok_or_else(invalid)?;
            if discarded.contains("<think>") {
                return Err(invalid());
            }
            let prefix = text.len() - body.trim_start().len();
            text.drain(..prefix);
        }
        if text.trim().is_empty() || text.contains('\0') || contains_trace(&text) {
            return Err(invalid());
        }
        Ok((text, self))
    }
}

fn trace_field(key: &str) -> bool {
    matches!(
        key,
        "reasoning"
            | "reasoning_content"
            | "reasoning_summary"
            | "reasoning_details"
            | "thinking"
            | "redacted_thinking"
            | "encrypted_content"
            | "encryptedContent"
            | "tool_calls"
            | "function_call"
            | "tool_use"
    )
}

fn trace_type(kind: &str) -> bool {
    matches!(
        kind,
        "redacted_thinking"
            | "thinking"
            | "thinking_delta"
            | "signature_delta"
            | "reasoning"
            | "summary_text"
            | "encrypted"
            | "toolCall"
            | "tool_call"
            | "tool_use"
            | "server_tool_use"
            | "tool_result"
            | "function_call"
            | "function_call_output"
    ) || kind.starts_with("reasoning.")
        || kind.starts_with("response.reasoning_")
}

// Check values as well as keys: an opaque provider event can be nested in any answer field.
fn provider_event(value: &Value) -> bool {
    match value {
        Value::Object(fields) => {
            !OutputDetails::visible_answer(value)
                || matches!(value["role"].as_str(), Some("tool" | "function"))
                || fields
                    .iter()
                    .any(|(key, part)| trace_field(key) || provider_event(part))
        }
        Value::Array(items) => items.iter().any(provider_event),
        Value::String(text) => contains_trace(text),
        _ => false,
    }
}

// Don't let Markdown escaping, code fences, or JSON-escaped angle brackets bypass separation.
fn contains_trace(text: &str) -> bool {
    if text.contains('"') {
        if text.trim_start().starts_with(['{', '['])
            && let Ok(value) = serde_json::from_str::<Value>(text)
            && provider_event(&value)
        {
            return true;
        }
        // Truncated, fenced and repeatedly escaped payloads need not be standalone JSON.
        let mut fields = text.split('"').peekable();
        while let Some(key) = fields.next() {
            let key = key.trim_end_matches('\\');
            if fields
                .peek()
                .is_some_and(|rest| rest.trim_start().starts_with(':'))
                && (trace_field(key)
                    || key == "type"
                        && fields
                            .clone()
                            .nth(1)
                            .is_some_and(|kind| trace_type(kind.trim_end_matches('\\'))))
            {
                return true;
            }
        }
    }
    text.match_indices(['<', '&', '\\']).any(|(at, _)| {
        let rest = &text[at..];
        let Some(tag) = ["<", "&lt;", "&#60;", "&#x3c;", "\\u003c"]
            .iter()
            .find_map(|prefix| {
                rest.get(..prefix.len())
                    .filter(|s| s.eq_ignore_ascii_case(prefix))
                    .map(|_| &rest[prefix.len()..])
            })
        else {
            return false;
        };
        let tag = tag.trim_start_matches(['/', ' ', '\t', '\\']);
        ["think", "thinking", "analysis", "tool_call", "tool_use"]
            .iter()
            .any(|name| {
                tag.get(..name.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
                    && !tag
                        .as_bytes()
                        .get(name.len())
                        .is_some_and(u8::is_ascii_alphabetic)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_metrics_survive_summary_removal_without_entering_history_or_debug() {
        let mut details = OutputDetails::default();
        details.push_summary("sensitive summary");
        details.record_tool("search");
        let metrics = details.metrics_mut();
        metrics.set_reported("claude-opus-4-5");
        metrics.set_plan("pro_lite");
        metrics.cache_read = Some(12345);
        details.clear_summary();
        assert_eq!(details.summary(), None);
        assert_eq!(details.tools(), &["search"]);
        let metrics = details.metrics().unwrap();
        assert_eq!(metrics.reported(), Some("claude-opus-4-5"));
        assert_eq!(metrics.plan, Some("pro_lite"));
        assert_eq!(metrics.cache_read, Some(12345));
        let reply = crate::ModelReply {
            text: "answer".into(),
            reported_model: None,
            usage: None,
            details,
        };
        let json = serde_json::to_string(&reply).unwrap();
        let debug = format!("{reply:?}");
        for private in ["sensitive", "claude-opus", "pro_lite", "12345"] {
            assert!(!json.contains(private) && !debug.contains(private));
        }
        let restored: crate::ModelReply = serde_json::from_str(&json).unwrap();
        assert!(restored.details.metrics().is_none());
    }

    #[test]
    fn turn_metrics_reject_unsafe_and_stale_labels() {
        let mut m = crate::TurnMetrics::default();
        for invalid in [
            "",
            " a",
            "foo\nbar",
            "user@example.com",
            "http://server",
            "C:\\Models\\id",
            "team/model",
            "..",
            "untrusted body",
            "sk-proj-reflected",
            "gpt-sk-ant-test",
            "Bearer.token",
            "ghp_example",
            "api_key",
            "gpt-5\u{202e}file",
            "rd-1234567890abcdef1234567890abcdef",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            m.set_reported("gpt-5.4-mini");
            assert_eq!(m.reported(), Some("gpt-5.4-mini"));
            m.set_reported(invalid);
            assert!(m.reported().is_none());
            m.set_plan("plus");
            m.set_plan(invalid);
            assert!(m.plan.is_none());
        }
        m.set_plan("pro-tenant-1");
        assert_eq!(m.plan, None);
        m.set_reported("gpt-5.4-mini");
        m.input = Some(99);
        m.clear_reported();
        assert_eq!((m.reported(), m.input), (None, Some(99)));
    }

    #[test]
    fn turn_metrics_do_not_invent_denominators_or_exceed_one() {
        let mut m = crate::TurnMetrics::default();
        m.cache_read = Some(0);
        assert_eq!(m.cache_ratio(), None);
        m.input = Some(0);
        assert_eq!(m.cache_ratio(), None);
        m.input = Some(8);
        assert_eq!(m.cache_ratio(), Some(0.0));
        m.cache_read = Some(8);
        assert_eq!(m.cache_ratio(), Some(1.0));
        m.cache_read = Some(9);
        assert_eq!(m.cache_ratio(), None);
        m.output = Some(10);
        m.decode_ms = Some(0);
        assert_eq!(m.rate(), None);
        m.elapsed_ms = Some(2000);
        assert_eq!(m.rate(), Some((5.0, false)));
        m.decode_ms = Some(250);
        assert_eq!(m.rate(), Some((40.0, true)));
        m.output = None;
        assert_eq!(m.rate(), None);
    }

    #[test]
    fn output_details_reject_broken_traces_instead_of_releasing_partial_text() {
        for raw in [
            "<think>private",
            "private</think>answer",
            "<think>private<think>nested</think>answer",
            "<think>private</think>answer</think>trailing",
            "answer<think>private</think>",
            "<THINK>private</THINK>answer",
            "```\n<think>private</think>\n```",
            r"\<think\>private\</think\>answer",
            r#"{"text":"\u003cthink\u003eprivate"}"#,
            "&lt;think&gt;private&lt;/think&gt;",
            "<think>private</think>   ",
            "<think>private</think><tool_call>secret arguments</tool_call>",
        ] {
            let error = OutputDetails::default()
                .split_answer(raw.into())
                .unwrap_err();
            assert!(!error.to_string().contains("private"));
        }
        let (answer, details) = OutputDetails::default()
            .split_answer(" \n<think>private [S9]</think>\n  actual [S1]".into())
            .unwrap();
        assert_eq!(answer, "actual [S1]");
        assert!(details.summary().is_none());
        assert!(!format!("{details:?}").contains("private"));
    }

    #[test]
    fn output_details_block_nested_provider_events_but_not_normal_answer_json() {
        for raw in [
            r#"{"type":"redacted_thinking","data":"private"}"#,
            r#"[{"type":"text","text":"final"},{"type":"reasoning","content":["private"]}]"#,
            r#"{"text":"final","content":{"type":"reasoning.encrypted","data":"private"}}"#,
            r#"{"text":[{"\u0074ype":"\u0074hinking","text":"private"}]}"#,
            r#"{"text":"<thi\u006ek>private"}"#,
            r#"{"type":"text","data":{"hidden":true,"text":"private"}}"#,
            r#"{"type":"toolCall","arguments":"private"}"#,
            r#"{"text":"{\"type\":\"redacted_thinking\",\"data\":\"private\"}"}"#,
            "```json\n{\"type\": \"thinking_delta\", \"delta\":\"private\"}\n```",
            r#"{"type":"redacted_thinking","data":"private"#,
        ] {
            let error = OutputDetails::default()
                .split_answer(raw.into())
                .unwrap_err();
            assert!(!error.to_string().contains("private"));
            let mut details = OutputDetails::default();
            details.push_summary(raw);
            assert!(details.summary().is_none());
        }
        let raw = r#"{"text":"Ordinary result","sources":[],"action":{"type":"experiment","variable":"seed","argv":[]}}"#;
        assert_eq!(
            OutputDetails::default().split_answer(raw.into()).unwrap().0,
            raw
        );
    }

    #[test]
    fn output_details_bound_unicode_and_do_not_repeat_oversized_blocks() {
        let mut details = OutputDetails::default();
        details.push_summary(&"研".repeat(5000));
        details.push_summary("ignored");
        let summary = details.summary().unwrap();
        assert!(summary.len() <= 4096);
        assert!(summary.starts_with('研') && summary.ends_with('…'));
    }
}
