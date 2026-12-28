//! Local caption selectors. Never invent a label, caption or table cell in an excerpt.
use regex::Regex;
use std::sync::LazyLock;

static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)((?-u:\b)(?:figure|fig\.?|table|tab\.?)|图|表)\s*([0-9]+(?:\.[0-9]+)*|[ivxlcdm]+(?-u:\b))").unwrap()
});

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Figure,
    Table,
}

impl Kind {
    fn of(label: &str) -> Self {
        if label.starts_with(['t', 'T', '表']) {
            Self::Table
        } else {
            Self::Figure
        }
    }
}

pub(super) struct Captions(Vec<(Kind, String)>);

impl Captions {
    pub fn new(question: &str) -> Self {
        let mut labels: Vec<_> = LABEL
            .captures_iter(question)
            .take(8)
            .map(|c| (Kind::of(&c[1]), c[2].to_ascii_lowercase()))
            .collect();
        if labels.is_empty() {
            let mut figure = ["图注", "图表", "图中", "插图"]
                .iter()
                .any(|s| question.contains(s));
            let mut table = ["表格", "图表", "表中", "表注"]
                .iter()
                .any(|s| question.contains(s));
            for word in question.split(|c: char| !c.is_ascii_alphanumeric()) {
                figure |= word.eq_ignore_ascii_case("figure") || word.eq_ignore_ascii_case("fig");
                table |= word.eq_ignore_ascii_case("table");
            }
            if figure {
                labels.push((Kind::Figure, String::new()));
            }
            if table {
                labels.push((Kind::Table, String::new()));
            }
        }
        Self(labels)
    }

    pub fn requested(&self) -> bool {
        !self.0.is_empty()
    }

    // Also split at a different caption so its content cannot bleed into this one.
    pub fn boundary(&self, line: &str) -> bool {
        self.requested()
            && LABEL
                .find(line.trim_start())
                .is_some_and(|m| m.start() == 0)
    }

    pub fn matches(&self, line: &str) -> bool {
        if !self.requested() {
            return false;
        }
        let line = line.trim_start();
        let Some(c) = LABEL.captures(line) else {
            return false;
        };
        let label = c.get(0).unwrap();
        if label.start() != 0 {
            return false;
        }
        // Do not promote common in-text cross-references at a line break to captions.
        if line[label.end()..]
            .split_whitespace()
            .next()
            .is_some_and(|word| {
                [
                    "shows",
                    "illustrates",
                    "compares",
                    "lists",
                    "presents",
                    "reports",
                    "depicts",
                ]
                .iter()
                .any(|verb| word.eq_ignore_ascii_case(verb))
            })
        {
            return false;
        }
        self.0.iter().any(|(kind, n)| {
            *kind == Kind::of(&c[1]) && (n.is_empty() || c[2].eq_ignore_ascii_case(n))
        })
    }

    pub fn terms(&self) -> Vec<String> {
        let mut terms = Vec::new();
        for (kind, number) in &self.0 {
            let labels = match kind {
                Kind::Figure => ["figure", "fig.", "fig", "图"],
                Kind::Table => ["table", "tab.", "tab", "表"],
            };
            for label in labels {
                if number.is_empty() {
                    if label.len() >= 3 && label.is_ascii() {
                        terms.push(label.into());
                    }
                } else {
                    terms.push(format!("{label} {number}"));
                    let joined = format!("{label}{number}");
                    if joined.chars().count() >= 3 {
                        terms.push(joined);
                    } else {
                        for sep in [' ', '.', ':', '：', '、'] {
                            terms.push(format!("{joined}{sep}"));
                        }
                    }
                }
            }
        }
        terms
    }
}
