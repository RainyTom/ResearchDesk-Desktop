use rd_library::Catalog;
use std::collections::HashMap;

pub(super) struct Term<'a> {
    pub(super) name: &'a str,
    pub(super) papers: Vec<usize>,
}

fn cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{20000}'..='\u{323af}')
}

/// A lone ordinary word is weak evidence; retain specific names and CJK phrases.
pub(super) fn distinctive(word: &str) -> bool {
    !word.is_ascii() || word.len() >= 9 || word.bytes().filter(u8::is_ascii_uppercase).count() >= 2
}

fn generic(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "from"
            | "with"
            | "without"
            | "that"
            | "this"
            | "how"
            | "via"
            | "toward"
            | "towards"
            | "using"
            | "based"
            | "new"
            | "novel"
            | "efficient"
            | "fast"
            | "scalable"
            | "large"
            | "scale"
            | "robust"
            | "general"
            | "data"
            | "learning"
            | "deep"
            | "analysis"
            | "method"
            | "methods"
            | "approach"
            | "model"
            | "models"
            | "framework"
            | "system"
            | "systems"
            | "algorithm"
            | "algorithms"
            | "study"
            | "survey"
            | "review"
            | "paper"
            | "arxiv"
            | "pdf"
            | "untitled"
            | "introduction"
            | "applications"
            | "research"
    )
}

pub(super) fn postings<'a>(
    book: &'a Catalog,
    shared: &[bool],
    limit: usize,
) -> HashMap<String, Term<'a>> {
    let mut map = HashMap::new();
    for (pos, paper) in book.papers.iter().enumerate() {
        if !shared[pos] {
            continue;
        }
        let title = paper.meta.title.as_str();
        let mut add = |word: &'a str| {
            let key = word.to_ascii_lowercase();
            if generic(&key) {
                return;
            }
            let term = map.entry(key).or_insert_with(|| Term {
                name: word,
                papers: Vec::new(),
            });
            if term.papers.len() <= limit && term.papers.last() != Some(&pos) {
                term.name = term.name.min(word);
                term.papers.push(pos);
            }
        };
        for word in title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| (3..=40).contains(&s.len()) && s.bytes().any(|b| b.is_ascii_alphabetic()))
            .take(48)
        {
            add(word);
        }
        if !title.is_ascii() {
            // Overlapping trigrams also match phrases embedded in an unsegmented title.
            let (mut first, mut second) = (None, None);
            let mut remaining = 48;
            for (offset, c) in title.char_indices() {
                if !cjk(c) {
                    (first, second) = (None, None);
                    continue;
                }
                if let Some(start) = first {
                    let phrase = &title[start..offset + c.len_utf8()];
                    if !["的", "基于", "一种", "面向", "研究", "方法", "综述", "分析"]
                        .iter()
                        .any(|s| phrase.contains(*s))
                    {
                        add(phrase);
                        remaining -= 1;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
                (first, second) = (second, Some(offset));
            }
        }
    }
    map
}
