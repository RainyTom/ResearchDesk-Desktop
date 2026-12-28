//! OpenAI-compatible non-streaming chat. Never send a system field alongside messages.
use crate::catalog::TranslationPreset;
use crate::client::{check_request, count, finish_reply, protocol};
use rd_core::{
    DeskError, ModelReply, ModelRequest, OutputDetails, ProviderKind, Result, RouteSnapshot,
    TurnMetrics,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;

/// Encode approved text and roles without exposing local identifiers.
pub fn body(model: &str, request: &ModelRequest) -> Result<Value> {
    check_request(model, request)?;
    let mut messages =
        Vec::with_capacity(request.messages.len() + usize::from(request.system.is_some()));
    if let Some(system) = &request.system {
        messages.push(json!({"role": "system", "content": system}));
    }
    for message in &request.messages {
        messages.push(serde_json::to_value(message)?);
    }
    let mut value = json!({"model": model, "stream": false});
    value["messages"] = Value::Array(messages);
    if crate::catalog::is_index(model) {
        value["temperature"] = json!(0);
        value["max_tokens"] = json!(1024);
        value["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    Ok(value)
}

// Keep the official one-item TranslateGemma content intact in the text-only approval record.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GemmaText<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    source_lang_code: &'a str,
    target_lang_code: &'a str,
    #[serde(borrow)]
    text: Cow<'a, str>,
}

pub(crate) fn gemma_content(target: &str, text: &str) -> String {
    serde_json::to_string(&[GemmaText {
        kind: "text",
        source_lang_code: "en",
        target_lang_code: target,
        text: Cow::Borrowed(text.trim()),
    }])
    .expect("text-only translation content")
}

fn invalid_translation() -> DeskError {
    DeskError::Invalid(rd_core::tr!(
        "This model needs one English passage and a supported target language. Check the translation settings.",
        "此模型需要单段英文原文和支持的目标语言，请检查翻译设置。"
    ).into())
}

pub(crate) fn body_for_route(route: &RouteSnapshot, request: &ModelRequest) -> Result<Value> {
    use TranslationPreset::{Gemma4, Lmt4, Lmt06};

    let Some(preset @ (Lmt4 | Lmt06 | Gemma4)) = TranslationPreset::for_route(route) else {
        return body(&route.model_id, request);
    };
    check_request(&route.model_id, request)?;
    let [turn] = request.messages.as_slice() else {
        return Err(invalid_translation());
    };
    if request.system.is_some() || turn.role != "user" {
        return Err(invalid_translation());
    }
    let mut value = json!({"model": route.model_id, "stream": false, "temperature": 0});
    if preset == Gemma4 {
        // llama.cpp b13368 common/parsers/translate-gemma.cpp wraps plain text in the
        // template's content schema; missing kwargs would silently default to en-GB.
        let [part]: [GemmaText<'_>; 1] =
            serde_json::from_str(&turn.content).map_err(|_| invalid_translation())?;
        if part.kind != "text"
            || part.source_lang_code != "en"
            || !preset.supports_target(part.target_lang_code)
            || part.text.trim().is_empty()
        {
            return Err(invalid_translation());
        }
        value["chat_template_kwargs"] = json!({
            "source_lang_code": part.source_lang_code,
            "target_lang_code": part.target_lang_code,
        });
        value["messages"] = json!([{"role": "user"}]);
        value["messages"][0]["content"] = Value::String(part.text.into_owned());
    } else {
        let target = turn
            .content
            .rsplit_once('\n')
            .and_then(|(_, s)| s.strip_suffix(':'));
        if !target.is_some_and(|name| preset.supports_target(name)) {
            return Err(invalid_translation());
        }
        value["messages"] = serde_json::to_value(&request.messages)?;
        value["max_tokens"] = json!(512);
        // Qwen3's `false` branch inserts a synthetic empty <think> turn. NiuTrans
        // trains with just the assistant prefix from add_generation_prompt=True.
        value["chat_template_kwargs"] = json!({"enable_thinking": true});
    }
    Ok(value)
}

/// Decode the first answer, rejecting truncated, filtered, or tool-only completions.
pub fn reply(value: &Value) -> Result<ModelReply> {
    decode(value, false)
}

pub(crate) fn decode(value: &Value, index_translation: bool) -> Result<ModelReply> {
    let first = &value["choices"][0];
    match first["finish_reason"].as_str() {
        Some("stop") => {}
        Some("length") => {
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
    let message = &first["message"];
    if (!message["role"].is_null() && message["role"] != "assistant")
        || !message["function_call"].is_null()
        || (!message["tool_calls"].is_null()
            && !message["tool_calls"].as_array().is_some_and(Vec::is_empty))
        || !OutputDetails::visible_answer(value)
        || !OutputDetails::visible_answer(first)
        || !OutputDetails::visible_answer(message)
    {
        return Err(protocol());
    }
    let text = message["content"].as_str().ok_or_else(protocol)?;
    // Index Translate can prefill the opening tag. Never expose that implicit prefix.
    let text = if index_translation {
        text.rsplit_once("</think>")
            .map_or(text, |(_, translation)| translation.trim())
    } else {
        text
    };
    let mut details = OutputDetails::default();
    details.push_reported_summary(message);
    if details.summary().is_none() {
        details.push_reported_summary(&message["reasoning"]);
    }
    if details.summary().is_none()
        && let Some(parts) = message["reasoning_details"].as_array()
    {
        for part in parts
            .iter()
            .filter(|part| part["type"] == "reasoning.summary")
        {
            details.push_reported_summary(part);
        }
    }
    finish_reply(text.to_owned(), details, value, ProviderKind::OpenAiChat)
}

pub(crate) fn cache_and_timings(value: &Value, metrics: &mut TurnMetrics) {
    let usage = &value["usage"];
    let details = &usage["prompt_tokens_details"];
    let cached = OutputDetails::visible_answer(details)
        .then(|| count(&details["cached_tokens"]))
        .flatten();
    let hit = count(&usage["prompt_cache_hit_tokens"]);
    // DeepSeek reports the same cache hits twice, already included in prompt_tokens.
    metrics.cache_read = match (cached, hit) {
        (Some(a), Some(b)) if a != b => None,
        _ => cached.or(hit),
    }
    .filter(|&n| metrics.input.is_none_or(|input| n <= input));

    let settings = &value["generation_settings"];
    if OutputDetails::visible_answer(settings) {
        metrics.context_window = count(&settings["n_ctx"]);
    }
    // llama.cpp b13368: prompt_n excludes cache_n. Never combine these with prompt_tokens.
    let timings = &value["timings"];
    if !timings.is_object() || !OutputDetails::visible_answer(timings) {
        return;
    }
    let cache = count(&timings["cache_n"]);
    let prompt = count(&timings["prompt_n"])
        .zip(cache)
        .and_then(|(n, c)| n.checked_add(c));
    if usage.get("prompt_tokens").is_none() {
        metrics.input = prompt;
    }
    if prompt.is_some() && prompt == metrics.input && cached.is_none() && hit.is_none() {
        metrics.cache_read = cache;
    }
    let predicted = count(&timings["predicted_n"]);
    if usage.get("completion_tokens").is_none() {
        metrics.output = predicted;
    }
    if metrics.output.is_some()
        && (timings.get("predicted_n").is_none() || predicted == metrics.output)
    {
        metrics.decode_ms = timings["predicted_ms"]
            .as_f64()
            .map(f64::round)
            .filter(|ms| (1.0..=300_000.0).contains(ms))
            .map(|ms| ms as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare_translation;
    use rd_core::{BlockRequest, ProviderId, ProviderKind, Revision};

    fn translation(preset: TranslationPreset, language: &str) -> (RouteSnapshot, ModelRequest) {
        let route = RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::ManagedGguf,
            model_id: "gguf-import".into(),
            revision: 1,
            weights: Some(preset.item().sha256.parse().unwrap()),
            base_url: "http://127.0.0.1:4567/v1".into(),
            workspace: None,
        };
        let block = BlockRequest {
            id: Revision::of(b"local block"),
            text: "The \"index\"\ncontains ⟦RD0⟧ vectors.".into(),
            protected_spans: vec!["private".into()],
            target_language: language.into(),
        };
        let request = prepare_translation(&route, &block, &[]);
        (route, request)
    }

    #[test]
    fn output_details_never_collect_an_implicit_index_translation_prefix() {
        let wire = json!({"choices":[{"finish_reason":"stop","message":{
            "content":"internal prefix</think>\n译文"
        }}]});
        assert!(reply(&wire).is_err());
        let translated = decode(&wire, true).unwrap();
        assert_eq!(translated.text, "译文");
        assert!(translated.details.summary().is_none());
    }

    #[test]
    fn lmt_uses_the_published_one_turn_prompt_without_hidden_source_spans() {
        for preset in [TranslationPreset::Lmt4, TranslationPreset::Lmt06] {
            for (language, target) in [("zh-CN", "Chinese"), ("韩语", "Korean"), ("de", "German")]
            {
                let (route, request) = translation(preset, language);
                let wire = body_for_route(&route, &request).unwrap();
                let expected = format!(
                    "Translate the following text from English into {target}:\nEnglish: The \"index\"\ncontains ⟦RD0⟧ vectors.\n{target}:"
                );
                assert_eq!(
                    wire["messages"],
                    json!([{"role":"user","content":expected}])
                );
                assert_eq!(wire["temperature"], 0);
                assert_eq!(wire["max_tokens"], 512);
            }
        }
    }

    #[test]
    fn translate_gemma_sends_plain_text_and_both_native_template_arguments() {
        for (language, code) in [
            ("zh-CN", "zh-Hans"),
            ("繁体中文", "zh-Hant"),
            ("葡萄牙语", "pt"),
            ("ja", "ja"),
        ] {
            let (route, mut request) = translation(TranslationPreset::Gemma4, language);
            let wire = body_for_route(&route, &request).unwrap();
            assert_eq!(
                wire["chat_template_kwargs"],
                json!({"source_lang_code":"en","target_lang_code":code})
            );
            assert_eq!(
                wire["messages"],
                json!([{"role":"user","content":"The \"index\"\ncontains ⟦RD0⟧ vectors."}])
            );
            assert_eq!(wire["temperature"], 0);
            request.messages[0].content = "ordinary chat".into();
            assert!(body_for_route(&route, &request).is_err());
        }
    }
}
