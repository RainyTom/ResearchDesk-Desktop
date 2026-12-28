//! Lexical checks only. A match is a reason to offer the source, not a verdict on a claim.
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[+−-]?(?:(?:[0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)(?:\.[0-9]+)?|\.[0-9]+)(?:[eE][+−-]?[0-9]+)?",
    )
    .unwrap()
});
static UNIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:%|％|‰|×|倍|个百分点|毫秒|微秒|纳秒|秒|分钟|小时|字节|千字节|兆字节|吉字节|",
        r"(?:[kKMGT]?i?[Bb](?:/s)?|[kMGT]?Hz|[µμunmp]?s|secs?|mins?|hours?|milliseconds?|",
        r"microseconds?|seconds?|queries/s|[Qq][Pp][Ss]|ops/s|q/s|[kMGT]?FLOPS|",
        r"[kM]?W|[kM]?J|dB|mm|cm|km|m/s|kg|mg|pp|x|[kKMG])(?-u:\b))"
    ))
    .unwrap()
});
static FIGURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:(?:\bfig(?:ure)?\.?|图)|(\btab(?:le)?\.?|表))\s*$").unwrap()
});

fn quantities(text: &str) -> impl Iterator<Item = String> + '_ {
    NUMBER.find_iter(text).map(|number| {
        let before = &text[..number.start()];
        let after = &text[number.end()..];
        let mut value = String::new();
        // A figure number, an algorithm suffix (e.g. L2), and a measurement are not equivalent.
        let prefix = before
            .rsplit(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or("");
        let context = &before[before.ceil_char_boundary(before.len().saturating_sub(32))..];
        if let Some(caption) = FIGURE.captures(context) {
            value.push_str(if caption.get(1).is_some() {
                "table:"
            } else {
                "fig:"
            });
        } else if !prefix.is_empty() {
            value.push_str(prefix);
            value.push(':');
        }
        for c in number.as_str().trim_start_matches('+').chars() {
            match c {
                ',' => continue,
                'E' => value.push('e'),
                '−' => value.push('-'),
                c => value.push(c),
            }
        }
        let unit = UNIT.find(after.trim_start()).map_or_else(
            || {
                after
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .next()
                    .unwrap_or("")
            },
            |m| m.as_str(),
        );
        value.push_str(match unit {
            "％" => "%",
            "µs" | "μs" | "微秒" | "microsecond" | "microseconds" => "us",
            "毫秒" | "millisecond" | "milliseconds" => "ms",
            "纳秒" => "ns",
            "秒" | "sec" | "secs" | "second" | "seconds" => "s",
            "倍" | "×" => "x",
            _ => unit,
        });
        value
    })
}

fn labels(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| word.bytes().any(|c| c.is_ascii_uppercase()))
}

pub(super) struct Claim<'a> {
    values: Vec<String>,
    labels: Vec<&'a str>,
}

impl<'a> Claim<'a> {
    pub(super) fn new(text: &'a str, row_label: &'a str) -> Option<Self> {
        // A row name can narrow a match, never supply quantities or references.
        let values: Vec<_> = quantities(text).collect();
        (!values.is_empty()).then(|| Self {
            values,
            labels: labels(text).chain(labels(row_label)).collect(),
        })
    }
}

pub(super) struct Rows<'a> {
    names: HashSet<&'a str>,
    rows: Vec<(HashSet<String>, HashSet<&'a str>)>,
}

impl<'a> Rows<'a> {
    pub(super) fn new(excerpt: &'a str) -> Self {
        let mut rows = Vec::new();
        let mut names = HashSet::new();
        for row in excerpt.lines() {
            super::sentences(row, |sentence| {
                let values: HashSet<_> = quantities(sentence).collect();
                if !values.is_empty() {
                    let row_names: HashSet<_> = labels(sentence).collect();
                    names.extend(row_names.iter().copied());
                    rows.push((values, row_names));
                }
            });
        }
        Self { rows, names }
    }

    pub(super) fn supports(&self, claim: &Claim<'_>) -> bool {
        self.rows.iter().any(|(values, names)| {
            claim.values.iter().all(|value| values.contains(value))
                && claim
                    .labels
                    .iter()
                    .all(|name| !self.names.contains(name) || names.contains(name))
        })
    }
}
