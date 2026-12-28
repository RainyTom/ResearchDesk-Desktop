//! Anthropic Messages adapter; thinking and tool blocks never become a text answer.
use crate::client::{check_request, count, finish_reply, protocol};
use rd_core::{
    DeskError, ModelReply, ModelRequest, OutputDetails, ProviderKind, Result, TurnMetrics,
};
use serde_json::{Value, json};

/// Serialize the frozen message list with a separate optional system instruction.
pub fn body(model: &str, request: &ModelRequest) -> Result<Value> {
    check_request(model, request)?;
    let mut body =
        json!({"model":model, "messages":request.messages, "max_tokens":2048, "stream":false});
    if let Some(system) = &request.system {
        body["system"] = Value::String(system.clone());
    }
    Ok(body)
}

/// Concatenate text blocks in order and retain token usage when supplied.
pub fn reply(value: &Value) -> Result<ModelReply> {
    if (!value["role"].is_null() && value["role"] != "assistant")
        || !OutputDetails::visible_answer(value)
    {
        return Err(protocol());
    }
    match value["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence") => {}
        Some("max_tokens" | "model_context_window_exceeded") => {
            return Err(DeskError::Protocol(
                rd_core::tr!(
                    "Reply truncated. Reduce the context and confirm again.",
                    "回复已截断，请缩小上下文后重新确认"
                )
                .into(),
            ));
        }
        _ => return Err(protocol()),
    }
    let mut text = String::new();
    let mut details = OutputDetails::default();
    for block in value["content"].as_array().ok_or_else(protocol)? {
        match block["type"].as_str() {
            Some("text") if OutputDetails::visible(block) => {
                text.push_str(block["text"].as_str().ok_or_else(protocol)?);
            }
            Some("thinking") => details.push_reported_summary(block),
            Some("redacted_thinking") => {}
            _ => return Err(protocol()),
        }
    }
    finish_reply(text, details, value, ProviderKind::AnthropicMessages)
}

// https://platform.claude.com/docs/en/build-with-claude/prompt-caching
// Missing cache fields are optional. Present but malformed fields invalidate the sum.
pub(crate) fn cache_usage(usage: &Value, metrics: &mut TurnMetrics) {
    let read = usage.get("cache_read_input_tokens");
    let write = usage.get("cache_creation_input_tokens");
    metrics.cache_read = read.and_then(count);
    metrics.cache_write = write.and_then(count);
    metrics.input = metrics.input.and_then(|base| {
        base.checked_add(read.map_or(Some(0), count)?)?
            .checked_add(write.map_or(Some(0), count)?)
    });
}
