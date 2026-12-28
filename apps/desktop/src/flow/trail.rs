//! Research trails: detect evolution questions and project only explicit,
//! visible relationship statements from one approved answer into edges.
//! A title/record pair is a tentative lead, never proven descent; an excerpt
//! pair stays a model statement anchored to the two supplied excerpts.
use pulldown_cmark::{Event, Options, Parser, Tag};
use rd_core::{PaperId, Rect10000, Source};
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

pub(crate) mod direction;

#[cfg(test)]
mod tests;

/// A paper as approved for one answer. `title` is the exact Desk title at approval.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Paper {
    pub(crate) id: PaperId,
    pub(crate) sha: Option<rd_core::Revision>,
    pub(crate) title: String,
    pub(crate) year: String,
}

/// How the later work relates to the earlier one. `Related` makes no descent claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) enum Kind {
    Extension,
    Adaptation,
    Comparison,
    Challenge,
    /// The cited work only motivates the problem; no scheme was inherited.
    Motivation,
    Related,
}

/// Provenance of one hop. `Reading` carries the two excerpt anchors in cited order.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Basis {
    Reading {
        first: (Source, String),
        second: (Source, String),
    },
    Record,
    Reference {
        page: u32,
    },
    /// Verbatim indexed method-context passage from the later work, extracted
    /// offline by the library scanner (never model prose); direction unverified.
    /// Consumers validate `page > 0` and a non-empty `quote`.
    Passage {
        page: u32,
        quote: String,
    },
    Report,
    Similarity,
}

/// One explicit hop. For extension-style kinds `from` is the foundation cited first.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Edge {
    pub(crate) from: PaperId,
    pub(crate) to: PaperId,
    pub(crate) kind: Kind,
    pub(crate) reason: String,
    pub(crate) basis: Basis,
}

/// System suffix consumers append only when `requested` matches the approved query.
pub(crate) const INSTRUCTION: &str = "\n\nPaper trail (only when the question asks about evolution, ancestry or a chain of papers): for each specific connection write one standalone sentence `Extension: <specific reuse and change> [P1] [P2]`, citing the foundation first and the later work second. Labels: Improvement/Extension (改进/扩展), Adaptation (迁移/适配), Comparison (对比/比较), Challenge (质疑/挑战), Motivation (动机来源:问题背景引用,不代表方法被继承), Related (关联). [P1] [P2] are the ordered supplied paper records; they identify papers only and never prove descent, so with metadata only phrase links as tentative thematic leads, not advances. If supplied excerpts actually support the mechanism, end the same sentence with the current excerpt pair instead ([E1] [E2] in library chat, [S1] [S2] in project chat; never require both, never mix namespaces). Shared topics, dates, mere mentions and better scores alone never show improvement; omit uncertain links.";

const ZH_EVOLUTION: &[&str] = &[
    "演变",
    "演进",
    "演化",
    "进化",
    "发展历程",
    "发展史",
    "起源",
    "溯源",
    "源流",
    "谱系",
    "沿革",
    "如何发展",
    "怎样发展",
    "发展过程",
    "发展脉络",
    "领域的发展",
    "关系链",
    "一步步发展",
    "逐步发展",
    "后续工作",
    "后续论文",
    "后续研究",
    "继承自",
    "沿袭自",
    "脱胎于",
    "前世今生",
    "发展到了",
];

const EN_STEMS: &[&str] = &[
    "evolution",
    "evolv",
    "paper trail",
    "ancestr",
    "lineage",
    "genealog",
    "family tree",
    "descend",
    "successor",
    "followed by",
    "came after",
    "what followed",
    "built on",
    "building on",
    "builds on",
    "build upon",
    "originated from",
    "origins of",
    "developed from",
    "development of",
    "developed into",
    "subsequent work",
    "subsequent paper",
    "later work",
    "later paper",
    "follow-up work",
    "follow up work",
    "history of",
    "trace how",
];

/// Whether the query naturally asks how a field, method or paper chain developed.
/// Ordinary factual questions about one paper do not match.
pub(crate) fn requested(query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return false;
    }
    if ZH_EVOLUTION.iter().any(|term| q.contains(term)) {
        return true;
    }
    if EN_STEMS.iter().any(|term| q.contains(term)) {
        return true;
    }
    let how = q.contains("how");
    (how && (q.contains("develop")
        || q.contains("progress")
        || q.contains("improved over")
        || q.contains("change over time")
        || q.contains("changed over time")))
        || (q.contains("over time")
            && (q.contains("improv") || q.contains("develop") || q.contains("progress")))
}

/// One parsed standalone pair. Indices are zero-based into `papers` or `evidence`.
struct Pair<'a> {
    kind: Kind,
    reason: &'a str,
    namespace: char,
    first: usize,
    second: usize,
}

fn trim(text: &str) -> &str {
    text.trim().trim_end_matches(['.', '。']).trim_end()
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
        "extension" | "improvement" | "扩展" | "改进" => Kind::Extension,
        "adaptation" | "迁移" | "适配" => Kind::Adaptation,
        "comparison" | "对比" | "比较" => Kind::Comparison,
        "challenge" | "质疑" | "挑战" => Kind::Challenge,
        "motivation" | "background" | "动机" | "背景" | "问题来源" => Kind::Motivation,
        "related" | "关联" => Kind::Related,
        _ => return None,
    };
    let body = body.trim();
    (!quoted(body)).then_some((kind, body))
}

fn literal_pair<'a>(line: &'a str, evidence_ns: Option<char>) -> Option<Pair<'a>> {
    static PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^([^\[\]【】［］`<>$\\|{}?？]+?)\s*\[([PES])([1-9][0-9]*)\]\s*\[([PES])([1-9][0-9]*)\][.。]?$",
        )
        .unwrap()
    });
    let pair = PAIR.captures(line.trim())?;
    let first_ns = pair.get(2)?.as_str();
    if first_ns != pair.get(4)?.as_str() {
        return None;
    }
    let namespace = first_ns.chars().next()?;
    if namespace != 'P' && Some(namespace) != evidence_ns {
        return None;
    }
    let (kind, reason) = relationship(trim(pair.get(1)?.as_str()))?;
    let first = pair[3].parse::<usize>().ok()?.checked_sub(1)?;
    let second = pair[5].parse::<usize>().ok()?.checked_sub(1)?;
    if first == second {
        return None;
    }
    Some(Pair {
        kind,
        reason,
        namespace,
        first,
        second,
    })
}

fn hedge() -> &'static Regex {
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
    &HEDGE
}

fn pairs<'a>(answer: &'a str, evidence_ns: Option<char>) -> Vec<Pair<'a>> {
    static EXAMPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:examples?|sample|template|hypothetical|illustration)\b|\be\.g\.|",
            r"示例|举例|例如|比如|模板|假设如下"
        ))
        .unwrap()
    });
    // Identify excluded ranges in the complete Markdown before checking standalone
    // lines. The same words in a fence and an example must never validate each other.
    enum Boundary {
        Block,
        Inline,
        Heading(u8),
    }
    let mut excluded = Parser::new_ext(answer, Options::ENABLE_MATH)
        .into_offset_iter()
        .filter_map(|(event, span)| match event {
            Event::Start(Tag::CodeBlock(_) | Tag::BlockQuote(_) | Tag::HtmlBlock)
            | Event::DisplayMath(_)
            | Event::Html(_) => Some((span, Boundary::Block)),
            Event::Start(Tag::Heading { level, .. }) => {
                Some((span, Boundary::Heading(level as u8)))
            }
            Event::Start(Tag::Image { .. } | Tag::Link { .. })
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::InlineHtml(_) => Some((span, Boundary::Inline)),
            _ => None,
        })
        .peekable();
    let mut found = Vec::new();
    let mut offset = 0;
    let mut example = false;
    let mut awaiting_example = false;
    let mut example_section = None;
    for raw in answer.split_inclusive('\n') {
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
                example_section = EXAMPLE.is_match(&answer[span.clone()]).then_some(*level);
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
            && let Some(pair) = literal_pair(line, evidence_ns)
        {
            found.push(pair);
        }
    }
    found
}

/// Pairs already voiced by the question or an excerpt are echoes, not new claims.
fn quoted_pairs(
    query: &str,
    evidence: &[Option<(PaperId, Source, String)>],
    evidence_ns: Option<char>,
) -> HashSet<(Kind, String, usize, usize, char)> {
    query
        .lines()
        .chain(
            evidence
                .iter()
                .flatten()
                .flat_map(|(_, _, text)| text.lines()),
        )
        .filter(|line| line.contains('['))
        .filter_map(|line| literal_pair(line, evidence_ns))
        .map(|pair| {
            (
                pair.kind,
                pair.reason.to_owned(),
                pair.first,
                pair.second,
                pair.namespace,
            )
        })
        .collect()
}

fn source_ok(source: &Source) -> bool {
    match source {
        Source::Pdf { page, boxes, .. } => {
            *page > 0
                && !boxes.is_empty()
                && boxes.iter().all(|rect| Rect10000::try_from(rect.0).is_ok())
        }
        Source::Text { lines, .. } => lines.start > 0 && lines.end >= lines.start,
        // Run logs are not paper readings; the caller passes `None` for them.
        Source::Run { .. } => false,
    }
}

/// Two supplied anchors must name distinct works in the same cited order.
fn distinct(
    first_paper: &PaperId,
    first: &Source,
    second_paper: &PaperId,
    second: &Source,
) -> bool {
    if first_paper == second_paper {
        return false;
    }
    match (first, second) {
        (Source::Pdf { sha: a, .. }, Source::Pdf { sha: b, .. }) => a != b,
        (Source::Text { file: a, .. }, Source::Text { file: b, .. }) => {
            a.root == b.root && a.path != b.path
        }
        (Source::Pdf { .. }, Source::Text { .. }) | (Source::Text { .. }, Source::Pdf { .. }) => {
            true
        }
        _ => false,
    }
}

/// Explicit mention-only language never promotes a pair into descent evidence.
fn mention_only(reason: &str) -> bool {
    let lower = reason.to_lowercase();
    [
        "mention",
        "bibliograph",
        "cited in",
        "is cited",
        "提及",
        "参考文献",
        "列入参考",
    ]
    .iter()
    .any(|term| lower.contains(term))
}

/// An interpretation can be reused as project guidance, but copied source
/// text stays within its own review. Ignore line wrapping in PDF excerpts.
pub(crate) fn repeats_excerpt(text: &str, quote: &str) -> bool {
    fn flat(s: &str) -> std::borrow::Cow<'_, str> {
        let s = s.trim();
        if s.contains("  ") || s.contains(|c: char| c != ' ' && c.is_whitespace()) {
            std::borrow::Cow::Owned(s.split_whitespace().collect::<Vec<_>>().join(" "))
        } else {
            std::borrow::Cow::Borrowed(s)
        }
    }
    let text = flat(text);
    let quote = flat(quote);
    text == quote
        || (quote.chars().nth(15).is_some() && text.contains(quote.as_ref()))
        || (text.chars().nth(15).is_some() && quote.contains(text.as_ref()))
}

/// Project only explicit, standalone, hedge-free pair statements from `answer`.
/// `papers[0]` is P1; `evidence[0]` is E1 or S1 by `namespace` (`'E'`/`'S'`).
/// `None` evidence holes keep their number and are never compacted. A P pair
/// yields a tentative `Record` edge; only a resolvable same-namespace excerpt
/// pair yields `Reading`; mention-only language is demoted to an unquoted
/// `Related` record lead — `Passage` is never synthesized here (it is reserved
/// for verbatim indexed passages supplied by the library graph). Quoted, coded, exemplified,
/// negated, ambiguous, unknown or out-of-range mentions yield nothing.
pub(crate) fn annotated(
    answer: &str,
    query: &str,
    papers: &[Paper],
    evidence: &[Option<(PaperId, Source, String)>],
    namespace: char,
) -> Vec<Edge> {
    static HIDDEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<\s*(?:think|analysis|reasoning)\b").unwrap());
    if HIDDEN.is_match(answer) {
        return vec![];
    }
    let evidence_ns = matches!(namespace, 'E' | 'S').then_some(namespace);
    let quoted = quoted_pairs(query, evidence, evidence_ns);
    let mut edges = Vec::new();
    let mut seen: HashSet<(char, PaperId, PaperId, Kind, String, usize, usize)> = HashSet::new();
    for pair in pairs(answer, evidence_ns) {
        if quoted.contains(&(
            pair.kind,
            pair.reason.to_owned(),
            pair.first,
            pair.second,
            pair.namespace,
        )) || hedge().is_match(pair.reason)
            || !pair.reason.chars().any(char::is_alphabetic)
        {
            continue;
        }
        // The two anchors of a reading are retained for the disclosure
        // check. No such check is possible later for unrelated excerpts.
        if evidence.iter().enumerate().any(|(i, item)| {
            (pair.namespace == 'P' || (i != pair.first && i != pair.second))
                && item
                    .as_ref()
                    .is_some_and(|(_, _, text)| repeats_excerpt(pair.reason, text))
        }) {
            continue;
        }
        let reason = pair.reason.to_owned();
        if pair.namespace == 'P' {
            let (Some(from), Some(to)) = (papers.get(pair.first), papers.get(pair.second)) else {
                continue;
            };
            if from.id == to.id {
                continue;
            }
            let kind = if mention_only(&reason)
                && matches!(pair.kind, Kind::Extension | Kind::Adaptation)
            {
                Kind::Related
            } else {
                pair.kind
            };
            let key = (
                pair.namespace,
                from.id.clone(),
                to.id.clone(),
                kind,
                reason.clone(),
                pair.first,
                pair.second,
            );
            if seen.insert(key) {
                edges.push(Edge {
                    from: from.id.clone(),
                    to: to.id.clone(),
                    kind,
                    reason,
                    basis: Basis::Record,
                });
            }
            continue;
        }
        let (Some(Some(first)), Some(Some(second))) =
            (evidence.get(pair.first), evidence.get(pair.second))
        else {
            continue;
        };
        let (first_paper, first_source, first_text) = first;
        let (second_paper, second_source, second_text) = second;
        if first_text.trim().is_empty()
            || second_text.trim().is_empty()
            || !source_ok(first_source)
            || !source_ok(second_source)
            || !distinct(first_paper, first_source, second_paper, second_source)
        {
            continue;
        }
        if mention_only(&reason) && matches!(pair.kind, Kind::Extension | Kind::Adaptation) {
            // Mention-only language never promotes, and no passage, page or
            // quote is synthesized from model text: keep only an unquoted
            // related lead. (Basis::Passage is reserved for verbatim indexed
            // passages extracted offline by the library graph.)
            let key = (
                pair.namespace,
                first_paper.clone(),
                second_paper.clone(),
                Kind::Related,
                reason.clone(),
                pair.first,
                pair.second,
            );
            if seen.insert(key) {
                edges.push(Edge {
                    from: first_paper.clone(),
                    to: second_paper.clone(),
                    kind: Kind::Related,
                    reason,
                    basis: Basis::Record,
                });
            }
            continue;
        }
        let key = (
            pair.namespace,
            first_paper.clone(),
            second_paper.clone(),
            pair.kind,
            reason.clone(),
            pair.first,
            pair.second,
        );
        if seen.insert(key) {
            edges.push(Edge {
                from: first_paper.clone(),
                to: second_paper.clone(),
                kind: pair.kind,
                reason,
                basis: Basis::Reading {
                    first: (first_source.clone(), first_text.clone()),
                    second: (second_source.clone(), second_text.clone()),
                },
            });
        }
    }
    edges
}
