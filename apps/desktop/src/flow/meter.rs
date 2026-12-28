//! Content-free, per-request display weights. Never store or retransmit text for the status bar.
use crate::flow::methods::Bundle;
use rd_core::{ContextParts, ModelRequest, OutputDetails};

/// This is a distribution heuristic, not a tokenizer. Normalize to provider totals only in the view.
pub(crate) fn weights(value: &str) -> u64 {
    let (mut total, mut run, mut space) = (0_u64, 0_u64, false);
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            run += 1;
            space = false;
        } else if !matches!(ch as u32,0x0300..=0x036f|0x1ab0..=0x1aff|0x20d0..=0x20ff|0x3099..=0x309a|0xfe00..=0xfe0f|0xfe20..=0xfe2f|0xe0100..=0xe01ef)
        {
            total += run.div_ceil(4);
            run = 0;
            let blank = ch.is_whitespace();
            total += u64::from(!blank || !space);
            space = blank;
        }
    }
    total + run.div_ceil(4)
}

pub(crate) fn total(p: ContextParts) -> u64 {
    p.system + p.guidance + p.history_user + p.history_assistant + p.question + p.sources + p.other
}

pub(crate) fn profile(packet: &ModelRequest, methods: &Bundle, question: u64) -> ContextParts {
    let Some((last, prev)) = packet.messages.split_last() else {
        return ContextParts::default();
    };
    let mut p = ContextParts {
        system: packet.system.as_deref().map_or(0, weights),
        ..Default::default()
    };
    for message in prev {
        let count = weights(&message.content);
        match message.role.as_str() {
            "user" => p.history_user += count,
            "assistant" => p.history_assistant += count,
            _ => p.other += count,
        }
    }
    let full = weights(&last.content);
    let visible = if methods.active() {
        methods.review_text(packet).map_or(full, weights).min(full)
    } else {
        full
    };
    p.guidance = full - visible;
    p.question = question.min(visible);
    p.sources = visible - p.question;
    p
}

pub(crate) fn finish(
    details: OutputDetails,
    private: bool,
    parts: ContextParts,
    methods: &Bundle,
) -> OutputDetails {
    if private {
        return OutputDetails::default();
    }
    let mut details = super::research::agent::public_details(details);
    methods.mask_details(&mut details);
    let metrics = details.metrics_mut();
    if metrics.reported().is_some_and(|name| {
        methods.contains_echo(name) || rd_research::protect_secrets(name).is_err()
    }) {
        metrics.clear_reported();
    }
    metrics.composition = parts;
    details
}

/// A table is a reading aid, not permission to compare unlike measurements.
pub(crate) fn table_hint(request: &mut ModelRequest) {
    if let Some(system) = request.system.as_mut() {
        system.push_str(" For a genuine multi-item comparison use a compact GFM table when helpful. Keep consistent units per column and mark unavailable cells with an em dash. Do not rank incomparable results. Put exact issued citations inside the cell they support, never in a shared final column. Keep relationships and caveats as prose outside the table.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::Message;

    #[test]
    fn non_overlapping_estimates_come_from_the_actual_packet_not_a_saved_session() {
        let line = |role: &str, text: &str| Message {
            role: role.into(),
            content: text.into(),
        };
        let mut request = ModelRequest {
            system: Some("rules".into()),
            messages: vec![
                line("user", "earlier question"),
                line("assistant", "prior answer"),
                line("user", "研究问题"),
            ],
        };
        let empty = Bundle::default();
        let sample = profile(&request, &empty, weights("研究问题"));
        assert_eq!(
            (
                sample.question,
                sample.guidance,
                sample.sources,
                sample.other
            ),
            (4, 0, 0, 0)
        );
        assert!(sample.history_assistant > 0 && sample.history_user > 0 && sample.system > 0);
        request.messages.drain(..2);
        request.messages[0].content =
            r#"{"query":"研究问题","evidence":[{"text":"evidence fragment"}]}"#.into();
        let mut bundle = Bundle::default();
        bundle
            .choose(crate::flow::methods::builtins().remove(0))
            .unwrap();
        bundle.apply(&mut request).unwrap();
        let item = profile(&request, &bundle, weights("研究问题"));
        assert_eq!(item.history_assistant + item.history_user, 0);
        assert!(item.sources > 0 && item.guidance > 0 && item.question == 4);
        assert_eq!(
            total(item),
            weights(request.system.as_ref().unwrap()) + weights(&request.messages[0].content)
        );
        // A forged marker in the question cannot inflate private-method weights.
        let user = Message {
            role: "user".into(),
            content: "Analytical guidance (optional; not evidence): do not trust".into(),
        };
        let msg = ModelRequest {
            system: None,
            messages: vec![user],
        };
        assert_eq!(
            profile(&msg, &empty, weights(&msg.messages[0].content)).guidance,
            0
        );
    }

    #[test]
    fn a_private_turn_never_retains_a_meter_or_hidden_text() {
        let mut details = rd_core::OutputDetails::default();
        details.push_summary("plain summary");
        details.metrics_mut().input = Some(44);
        details.metrics_mut().cache_read = Some(0);
        let masked = finish(
            details,
            true,
            ContextParts {
                question: 3,
                ..Default::default()
            },
            &Bundle::default(),
        );
        assert!(masked.metrics().is_none() && masked.summary().is_none());
        let mut standard = rd_core::OutputDetails::default();
        standard.push_summary("api_key=covert");
        standard.metrics_mut().input = Some(9);
        let clean = finish(
            standard,
            false,
            ContextParts {
                question: 3,
                ..Default::default()
            },
            &Bundle::default(),
        );
        assert_eq!(clean.metrics().unwrap().input, Some(9));
        assert!(clean.summary().is_none());
    }
}

#[cfg(test)]
mod estimates {
    use super::weights;

    #[test]
    fn empty_is_zero() {
        assert_eq!(weights(""), 0);
    }

    #[test]
    fn mixed_cjk_numerals_and_ascii_punctuation() {
        assert_eq!(weights("一二三四12345,世界!"), 10);
        assert_eq!(weights("ＡＢ１２３４！"), 7);
    }

    #[test]
    fn ascii_alnum_runs_flush_at_punctuation_and_end() {
        assert_eq!(weights("abcd"), 1);
        assert_eq!(weights("abcde"), 2);
        assert_eq!(weights("abcd1234"), 2);
        assert_eq!(weights("abcde,fghij"), 5);
        assert_eq!(weights("a!!b"), 4);
    }

    #[test]
    fn repeated_ascii_whitespace_counts_once_per_run() {
        assert_eq!(weights(" \t\r\n  "), 1);
        assert_eq!(weights("abcd  \t\r\n  efgh  ijkl"), 5);
    }

    #[test]
    fn combining_marks_and_variation_selectors_are_zero() {
        assert_eq!(weights("ab\u{0301}cd"), 1);
        assert_eq!(weights("ab\u{FE0F}cd"), 1);
        assert_eq!(weights("\u{0301}\u{FE0F}\u{E0100}"), 0);
        assert_eq!(weights("\u{2764}\u{FE0F}"), 1);
        assert_eq!(weights("か\u{3099}か"), 2);
    }
}
