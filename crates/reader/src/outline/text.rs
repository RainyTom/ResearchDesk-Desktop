//! Text rules shared by native bookmarks and headings inferred from page geometry.

use regex::Regex;
use std::sync::LazyLock;

// Limit both the work per candidate and what can be retained from untrusted PDF strings.
pub(super) fn usable(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 640
        && s.chars().nth(160).is_none()
        && !s
            .chars()
            .any(|c| c == '\u{fffd}' || (c.is_control() && !c.is_whitespace()))
}

pub(super) fn normalized(s: &str) -> String {
    let mut title = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    title
}

/// The body can be empty: the layout engine often isolates the number as a protected cell.
pub(super) fn numbered(s: &str) -> Option<(u8, &str)> {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?P<decimal>[0-9]{1,3}(?:[.．][0-9]{1,3}){0,5})[.．、:：]?",
            r"|[IVX]{1,6}(?:[.．、:：]|\s|$)",
            r"|(?P<letter>[A-Z])[.．]",
            r"|第\s*[零〇一二三四五六七八九十百两0-9]{1,8}\s*(?P<unit>[章节節篇])",
            r"|[一二三四五六七八九十百]{1,5}[、.．]",
            r"|(?P<item>[（(][一二三四五六七八九十百]{1,5}[）)]))"
        ))
        .expect("section prefix")
    });
    let parts = PREFIX.captures(s)?;
    let level = if let Some(number) = parts.name("decimal") {
        number.as_str().matches(['.', '．']).count() as u8
    } else {
        u8::from(
            parts.name("letter").is_some()
                || parts.name("item").is_some()
                || parts
                    .name("unit")
                    .is_some_and(|u| matches!(u.as_str(), "节" | "節")),
        )
    };
    Some((level, s[parts.get(0)?.end()..].trim_start()))
}

pub(super) fn bookmark_level(s: &str) -> Option<u8> {
    static FOLIO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:(?:(?:pages?|pg|p)\.?\s*[:#-]?\s*)?(?:[0-9]+|[ivxlcdm]+|n)",
            r"(?:\s*(?:/|of)\s*[0-9]+)?|第?\s*[零〇一二三四五六七八九十百千0-9]+\s*[页頁]",
            r"(?:\s*[/，,]?\s*共\s*[0-9]+\s*[页頁])?|[页頁]码?\s*[0-9]+)$"
        ))
        .expect("page label")
    });
    if !usable(s) || FOLIO.is_match(s) {
        return None;
    }
    let (level, body) = numbered(s).unwrap_or((0, s));
    body.chars().any(char::is_alphabetic).then_some(level)
}

pub(super) fn contents(s: &str) -> bool {
    static TOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:table\s+of\s+)?contents|目\s*[录錄])[:：]?$").expect("contents")
    });
    TOC.is_match(s)
}

pub(super) fn abstract_label(s: &str) -> Option<&str> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(abstract|摘\s*要)\s*(?:[—–:：.\-]|$)").expect("abstract label")
    });
    Some(LABEL.captures(s)?.get(1)?.as_str())
}

pub(super) fn standard(s: &str) -> bool {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:introduction|related work|background|preliminaries|(?:materials and )?methods?",
            r"|methodology|experiments?|evaluation|(?:experimental )?results(?: and discussion)?",
            r"|discussion|conclusions?(?: and future work)?|limitations|future work|summary",
            r"|acknowledg(?:e)?ments?|references|bibliography|appendi(?:x|ces)(?: [a-z])?",
            r"|引言|前言|绪论|相关工作|研究方法|实验(?:结果|分析)?|结果与讨论|讨论|结论|总结(?:与展望)?",
            r"|致\s*谢|参\s*考\s*文\s*献|附录)$"
        ))
        .expect("unnumbered academic headings")
    });
    HEADING.is_match(s)
}

// Evaluate the title *after* the section prefix. This keeps the decimal points in 2.1.3
// from being confused with initials, sentence breaks or dot leaders in a table of contents.
pub(super) fn plausible(body: &str) -> bool {
    static NOISE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i)[\[\]【】=+<>^@∑∫∏√∞≤≥≠≈±×÷⊕∂∇⇒→…;；。！“”"]|\.(?:\s|\.)|[.,，:：、]$"#,
            r"|^(?:(?:fig(?:ure)?|tab(?:le)?|algorithm|equation|eq|图|表|算法|公式)\.?\s*",
            r"(?:[0-9一二三四五六七八九十]|[ivx]+(?:\b|$))|index terms|keywords?|arxiv|doi\s*:|ieee\s)",
            r"|(?:https?://|www\.|et al\.|\s[0-9]{4}\b)"
        ))
        .expect("non-heading text")
    });
    body.chars().filter(|c| c.is_alphabetic()).nth(1).is_some()
        && body.split_whitespace().nth(18).is_none()
        && !NOISE.is_match(body)
}

pub(super) fn title_start(body: &str) -> bool {
    body.starts_with(|c: char| c.is_alphabetic() && !c.is_lowercase())
        || body.as_bytes().get(1) == Some(&b'-')
}

pub(super) fn capitals(body: &str) -> bool {
    body.chars().any(char::is_uppercase) && !body.chars().any(char::is_lowercase)
}
