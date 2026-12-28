//! Only project typed counters and allowlisted labels; never retain the source event.
use rd_core::{LimitUnit, OutputDetails, RateWindow, TurnMetrics};
use serde_json::Value;

pub(super) fn public(value: &Value) -> bool {
    value.is_object()
        && OutputDetails::visible_answer(value)
        && value["issue"].is_null()
        && value["error"].is_null()
        && value["tool_calls"].is_null()
        && value["function_call"].is_null()
}

// The native JSON producers use JS numbers. A larger integer cannot reliably round-trip.
fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n < 1 << 53)
}

fn capacity(value: &Value) -> Option<u64> {
    count(value).filter(|n| *n > 0)
}

// A missing optional bucket stays absent. A malformed one invalidates the sum, not the reply.
fn sum(base: &Value, buckets: &[&Value]) -> Option<u64> {
    buckets.iter().try_fold(count(base)?, |n, bucket| {
        if bucket.is_null() {
            Some(n)
        } else {
            n.checked_add(count(bucket)?).filter(|sum| *sum < 1 << 53)
        }
    })
}

fn prompt(m: &mut TurnMetrics, input: &Value, read: &Value, write: &Value) {
    m.input = sum(input, &[read, write]);
    m.cache_read = count(read);
    m.cache_write = count(write);
}

// https://github.com/can1357/oh-my-pi/blob/main/packages/catalog/src/types.ts (Usage)
pub(super) fn assistant(m: &mut TurnMetrics, message: &Value) {
    if let Some(id) = message["model"].as_str() {
        m.set_reported(id);
    }
    let u = &message["usage"];
    if !public(u) {
        return;
    }
    if (u.get("contextTokensSource").is_none() || u["contextTokensSource"] == "server")
        && let Some(used) = count(&u["contextTokens"])
    {
        m.context_used = Some(used);
        m.context_window = m.context_window.filter(|size| *size >= used);
    }
    if u.get("tokensMissing").is_some() && u["tokensMissing"] != false {
        return;
    }
    if u.get("cacheReadMissing").is_some() && u["cacheReadMissing"] != false {
        // The documented zero placeholder is not a hit/miss observation. A nonzero
        // masked counter contradicts the flag and cannot establish a prompt total.
        m.cache_write = count(&u["cacheWrite"]);
        if u["cacheRead"].is_null() || u["cacheRead"] == 0 {
            m.input = sum(&u["input"], &[&u["cacheWrite"]]);
        }
    } else {
        prompt(m, &u["input"], &u["cacheRead"], &u["cacheWrite"]);
    }
    // Reasoning is already included; totalTokens can also include orchestration.
    m.output = count(&u["output"]);
}

// https://agentclientprotocol.com/protocol/schema#usageupdate (no cost or metadata)
pub(super) fn context(
    details: &mut OutputDetails,
    event: &Value,
    session: Option<&str>,
    turn: Option<&str>,
) {
    let unbound = |key: &str, expected: Option<&str>| {
        event
            .get(key)
            .is_some_and(|id| expected.is_none() || id.as_str() != expected)
    };
    if !public(event) || unbound("sessionId", session) || unbound("turnId", turn) {
        return;
    }
    if let (Some(used), Some(size)) = (count(&event["used"]), capacity(&event["size"]))
        && used <= size
    {
        let m = details.metrics_mut();
        m.context_used = Some(used);
        m.context_window = Some(size);
    }
}

// https://platform.claude.com/docs/en/agent-sdk/typescript#sdkresultmessage
pub(super) fn claude(m: &mut TurnMetrics, event: &Value) {
    let u = &event["usage"];
    if public(u) {
        prompt(
            m,
            &u["input_tokens"],
            &u["cache_read_input_tokens"],
            &u["cache_creation_input_tokens"],
        );
        m.output = count(&u["output_tokens"]);
    }
    // modelUsage also covers auxiliary calls. Never add its counts to the main loop's.
    if let Some(models) = event["modelUsage"].as_object()
        && models.len() == 1
        && let Some((name, model)) = models.iter().next()
        && public(model)
    {
        m.set_reported(name);
        if m.reported().is_some() {
            m.context_window = capacity(&model["contextWindow"]);
        }
    }
}

// https://github.com/anomalyco/opencode/blob/v2.2.6/packages/core/src/session/usage.ts
pub(super) fn opencode(m: &mut TurnMetrics, part: &Value) {
    let u = &part["tokens"];
    if !public(part) || !public(u) {
        return;
    }
    let cache = &u["cache"];
    if cache.is_null() || public(cache) {
        prompt(m, &u["input"], &cache["read"], &cache["write"]);
    }
    // Unlike Pi, OpenCode reports visible output and reasoning separately.
    m.output = sum(&u["output"], &[&u["reasoning"]]);
}

// thread/tokenUsage/updated is a snapshot, not a delta. Never fall back to thread totals.
pub(super) fn codex(m: &mut TurnMetrics, usage: &Value) {
    let last = &usage["last"];
    let valid = public(usage) && public(last);
    let tokens = |key: &str| valid.then(|| count(&last[key])).flatten();
    m.input = tokens("inputTokens");
    m.output = tokens("outputTokens");
    m.context_used = tokens("totalTokens");
    m.context_window = capacity(&usage["modelContextWindow"]).filter(|_| public(usage));
    // Codex input already includes cache hits, and output already includes reasoning.
    let fits = |n: &u64| m.input.is_none_or(|input| *n <= input);
    m.cache_read = tokens("cachedInputTokens").filter(fits);
    m.cache_write = tokens("cacheWriteInputTokens").filter(fits);
}

fn window(value: &Value) -> Option<RateWindow> {
    if !public(value) {
        return None;
    }
    Some(RateWindow {
        unit: LimitUnit::Percent,
        remaining: 100_u64.saturating_sub(count(&value["usedPercent"])?),
        limit: 100,
        minutes: capacity(&value["windowDurationMins"]).and_then(|n| u32::try_from(n).ok()),
        resets_at: capacity(&value["resetsAt"]).filter(|n| *n <= 253_402_300_799),
    })
}

pub(super) fn limits(m: &mut TurnMetrics, snapshot: &Value) {
    if !public(snapshot) || (!snapshot["limitId"].is_null() && snapshot["limitId"] != "codex") {
        return;
    }
    if let Some(plan) = snapshot["planType"].as_str() {
        m.set_plan(plan);
    }
    m.limits.clear();
    m.limits.extend(
        ["primary", "secondary"]
            .into_iter()
            .filter_map(|k| window(&snapshot[k])),
    );
}
