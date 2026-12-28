//! Project only explicit, visible pairs from a completed library answer. The caller
//! resolves each anchor to one current catalog paper before displaying the claim.
use super::{Discussion, Origin, Passage, citations};
use crate::flow::library::assistant::protocol::{MAX_EXCERPTS, check_text, valid_excerpt};
use pulldown_cmark::{Event, Options, Parser, Tag};
use rd_core::{PaperId, Revision, Source};
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui::library) enum Kind {
    Extends,
    Adapts,
    Compares,
    Challenges,
    Motivation,
    Related,
}

/// Indices into the saved anchors, not E numbers. For lineage the foundation is first.
pub(in crate::ui::library) struct Claim {
    pub from: usize,
    pub to: usize,
    pub kind: Kind,
    pub reason: String,
}

fn relationship(text: &str) -> Option<(Kind, &str)> {
    // CommonMark renders an unordered list marker as a bullet. Only normalize
    // the marker and the label, never formatting within the actual assertion.
    let text = text
        .strip_prefix(['-', '+', '*', '•'])
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map_or(text, str::trim_start);
    let quoted = |s: &str| s.starts_with(['"', '\'', '“', '‘', '「', '『', '│', '>']);
    let Some((mut label, mut body)) = text.split_once([':', '：']) else {
        return (!quoted(text)).then_some((Kind::Related, text));
    };
    if let Some(strong) = label.strip_prefix("**") {
        if let Some(inner) = strong.strip_suffix("**") {
            label = inner;
        } else {
            label = strong;
            body = body.strip_prefix("**")?;
        }
    }
    let kind = match label.trim().to_ascii_lowercase().as_str() {
        "extension" | "improvement" | "扩展" | "改进" => Kind::Extends,
        "adaptation" | "迁移" | "适配" => Kind::Adapts,
        "comparison" | "对比" | "比较" => Kind::Compares,
        "challenge" | "质疑" | "挑战" => Kind::Challenges,
        "motivation" | "background" | "motivate" | "动机" | "背景" | "问题来源" => Kind::Motivation,
        _ => return None,
    };
    let body = body.trim();
    (!quoted(body)).then_some((kind, body))
}

fn distinct(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::Pdf { sha: a, .. }, Source::Pdf { sha: b, .. }) => a != b,
        (Source::Text { file: a, .. }, Source::Text { file: b, .. }) => {
            a.root == b.root && a.path != b.path
        }
        // Only the catalog can determine whether a report describes this PDF.
        // Network::new resolves both original anchors and rejects self-pairs.
        (Source::Pdf { .. }, Source::Text { .. }) | (Source::Text { .. }, Source::Pdf { .. }) => {
            true
        }
        _ => false,
    }
}

fn trim(text: &str) -> &str {
    text.trim().trim_end_matches(['.', '。']).trim_end()
}

type Pair<'a> = (Kind, &'a str, usize, usize);

// Require the original, literal standalone sentence as well as the renderer’s
// checked version: Markdown can hide qualifiers and the checker deduplicates IDs.
fn literal_pair(line: &str) -> Option<Pair<'_>> {
    static PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^([^\[\]【】［］`<>$\\|{}?？]+?)\s*\[E([1-9][0-9]?)\]\s*\[E([1-9][0-9]?)\][.。]?$",
        )
        .unwrap()
    });
    let pair = PAIR.captures(line.trim())?;
    let (kind, reason) = relationship(trim(pair.get(1)?.as_str()))?;
    let first = pair[2].parse::<usize>().ok()? - 1;
    let second = pair[3].parse::<usize>().ok()? - 1;
    Some((kind, reason, first, second))
}

fn pairs(turn: &Discussion) -> Vec<(&str, Pair<'_>)> {
    static EXAMPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:examples?|sample|template|hypothetical|illustration)\b|\be\.g\.|",
            r"示例|举例|例如|比如|模板|假设如下"
        ))
        .unwrap()
    });
    static HIDDEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<\s*(?:think|analysis|reasoning)\b").unwrap());
    if HIDDEN.is_match(&turn.answer) {
        return vec![];
    }
    // A quoted instruction from the question or an excerpt is not a new claim.
    let quoted: HashSet<_> = std::iter::once(turn.query.as_str())
        .chain(turn.anchors.iter().map(|a| a.excerpt.as_str()))
        .flat_map(str::lines)
        .filter(|line| line.contains("[E"))
        .filter_map(literal_pair)
        .collect();
    // Identify excluded ranges in the complete Markdown before checking standalone
    // lines. The same words in a fence and an example must never validate each other.
    enum Boundary {
        Block,
        Inline,
        Heading(u8),
    }
    let mut excluded = Parser::new_ext(&turn.answer, Options::ENABLE_MATH)
        .into_offset_iter()
        .filter_map(|(event, span)| match event {
            Event::Start(Tag::CodeBlock(_) | Tag::BlockQuote(_) | Tag::HtmlBlock)
            | Event::DisplayMath(_)
            | Event::Html(_) => Some((span, Boundary::Block)),
            Event::Start(Tag::Heading { level, .. }) => Some((span, Boundary::Heading(level as u8))),
            Event::Start(Tag::Image { .. } | Tag::Link { .. })
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::InlineHtml(_) => Some((span, Boundary::Inline)),
            _ => None,
        })
        .peekable();
    let mut pairs = Vec::new();
    let mut offset = 0;
    let mut example = false;
    let mut awaiting_example = false;
    let mut example_section = None;
    for raw in turn.answer.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        while excluded.next_if(|(span, _)| span.end <= start).is_some() {}
        // Inline markup disqualifies a claim, but can still surround visible
        // example headings. Fenced and quoted blocks cannot supply either.
        let exclusion = excluded.peek().filter(|(span, _)| span.start < offset);
        // A Markdown heading scopes every paragraph below it, including subsections.
        // A regular example sentence still ends at its paragraph boundary.
        if let Some((span, Boundary::Heading(level))) = exclusion {
            if example_section.is_none_or(|outer| *level <= outer) {
                example_section = EXAMPLE.is_match(&turn.answer[span.clone()]).then_some(*level);
            }
            example = false;
            awaiting_example = false;
            continue;
        }
        if example_section.is_some() || matches!(exclusion, Some((_, Boundary::Block))) {
            continue;
        }
        let line = raw.trim_end();
        if line.is_empty() {
            example = awaiting_example;
            continue;
        }
        if EXAMPLE.is_match(line) {
            example = true;
            let label = line.trim_matches(['#', '*', '_', ' ', ':', '：']);
            awaiting_example = line.trim_end_matches(['*', '_']).ends_with([':', '：'])
                || EXAMPLE.find(label).is_some_and(|m| m.as_str() == label);
            continue;
        }
        awaiting_example = false;
        if exclusion.is_none()
            && !example
            && let Some(pair) = literal_pair(line)
            && !quoted.contains(&pair)
        {
            pairs.push((line, pair));
        }
    }
    pairs
}

/// Only warning-free, same-claim citations can support a relationship. Unlabelled
/// co-discussion is never interpreted as a directional claim.
pub(in crate::ui::library) fn claims(turn: &Discussion) -> Vec<Claim> {
    static HEDGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:may|might|could|would|if|whether|likely|seems?|appears?|suggests?|",
            r"no|not|never|cannot|unconfirmed|unclear|insufficient|unknown|uncertain|speculative|",
            r"unlikely|unproven|undetermined|unsupported|without|neither|nor|unrelated|",
            r"decline[sd]?|refuse[sd]?|den(?:y|ies|ied)|doubt(?:s|ful)?|fails? to|",
            r"hypothesis|assume|suppose|imagine|lack(?:s|ing)?)\b|n['’]t\b|",
            r"并不|未必|未见|未有|无(?:直接|充分|可靠|明确)?(?:证据|依据|法|从)|",
            r"(?:不|未)(?:直接|明确|曾)?(?:沿用|采用|使用|复用|借鉴|继承|基于|扩展|拓展|改进|迁移|适配|依赖|证明|表明|确认|提及|能断定)|",
            r"拒绝|否认|无关|难说|不能断言|保留判断|尚待|有待证实|不足以|",
            r"是否|也许|或许|似乎|猜想|尚未|并未|未能|没有|并非|无法|不能|不足|不明|",
            r"不支持|不一定|不是|不构成|假如|如果|有待|疑似|待验证|缺乏|存疑|难以|未证实"
        ))
        .unwrap()
    });
    if turn.project.is_some()
        || turn.origin != Origin::Library
        || !(2..=MAX_EXCERPTS).contains(&turn.anchors.len())
        || citations::is_local(turn)
        || check_text(&turn.answer).is_err()
    {
        return vec![];
    }
    let pairs = pairs(turn);
    if pairs.is_empty() {
        return vec![];
    }

    // A sparse slot must fail valid_excerpt. Never compact the E namespace: a
    // warned or omitted E1 does not make the next saved anchor become E1.
    let mut indices = [None; MAX_EXCERPTS];
    let mut evidence = Vec::with_capacity(MAX_EXCERPTS);
    for (index, anchor) in turn.anchors.iter().enumerate() {
        let Some(n @ 1..=MAX_EXCERPTS) = anchor.ordinal.map(usize::from) else {
            return vec![];
        };
        if indices[n - 1].replace(index).is_some() {
            return vec![];
        }
        let paper = match &anchor.source {
            // Only presence is consumed by valid_excerpt. A saved anchor carries
            // a digest, not a catalog ID; never invent a navigable paper here.
            Source::Pdf { boxes, .. } if !boxes.is_empty() => Some(PaperId(uuid::Uuid::nil())),
            Source::Text { file, .. }
                if file.path.as_path().starts_with(rd_library::NOTE_DIRS[0]) =>
            {
                None
            }
            _ => return vec![],
        };
        let passage = Passage {
            paper,
            source: anchor.source.clone(),
            text: anchor.excerpt.clone(),
        };
        if !valid_excerpt(&passage) {
            return vec![];
        }
        if evidence.len() < n {
            evidence.resize_with(n, || Passage {
                paper: None,
                source: Source::Pdf {
                    sha: Revision([0; 32]),
                    page: 0,
                    boxes: vec![],
                },
                text: String::new(),
            });
        }
        evidence[n - 1] = passage;
    }
    pairs
        .into_iter()
        .filter_map(|(raw, pair)| {
            let parsed = citations::parse(raw, &evidence);
            let [line] = parsed.as_slice() else {
                return None;
            };
            let [a, b] = line.refs.as_slice() else {
                return None;
            };
            let text = trim(&line.text);
            let (kind, reason) = relationship(text)?;
            if a.paper
                || b.paper
                || pair != (kind, reason, a.idx, b.idx)
                || citations::linked_indices(&parsed).len() != 2
                || HEDGE.is_match(text)
            {
                return None;
            }
            let from = indices[a.idx]?;
            let to = indices[b.idx]?;
            if !reason.chars().any(char::is_alphabetic)
                || !distinct(&turn.anchors[from].source, &turn.anchors[to].source)
            {
                return None;
            }
            Some(Claim {
                from,
                to,
                kind,
                reason: reason.into(),
            })
        })
        .collect()
}
