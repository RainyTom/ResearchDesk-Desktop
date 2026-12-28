//! Explicit method-change statements in the citing work itself.
//!
//! Candidates are gathered during the one existing native-page scan and
//! only survive when the same pair also has a bibliography match. A
//! candidate needs a unique whole scheme-name alias for the cited work,
//! an explicit citing-work subject, a modification cue next to that
//! alias, and a specific change right after the cue. Anything negated,
//! conditional, hedged, ambiguous, third-party, or inside the reference
//! list is discarded; the plain reference match is unaffected.
use super::Passage;
use rd_library::Catalog;
use std::collections::{HashMap, HashSet};

const GENERIC: [&str; 22] = [
    "graph",
    "graphs",
    "search",
    "index",
    "indexing",
    "method",
    "methods",
    "model",
    "models",
    "network",
    "networks",
    "system",
    "systems",
    "algorithm",
    "algorithms",
    "paper",
    "papers",
    "data",
    "vector",
    "vectors",
    "learning",
    "retrieval",
];
const NOUNS: [&str; 11] = [
    "work",
    "paper",
    "article",
    "study",
    "approach",
    "method",
    "algorithm",
    "system",
    "model",
    "framework",
    "proposal",
];
const REJECT_TOKENS: [&str; 37] = [
    "not",
    "never",
    "neither",
    "nor",
    "without",
    "if",
    "whether",
    "may",
    "might",
    "could",
    "would",
    "perhaps",
    "maybe",
    "possibly",
    "likely",
    "unknown",
    "unclear",
    "uncertain",
    "unconfirmed",
    "supposedly",
    "hypothetically",
    "suggests",
    "suggest",
    "suggested",
    "appears",
    "seems",
    "seem",
    "assume",
    "assumes",
    "assumed",
    "suppose",
    "supposes",
    "imagine",
    "imagines",
    "failed",
    "fails",
    "refuses",
];
const REJECT_PHRASES: [&str; 24] = [
    "does not",
    "do not",
    "did not",
    "is not",
    "are not",
    "was not",
    "were not",
    "has not",
    "have not",
    "could not",
    "would not",
    "should not",
    "cannot",
    "can not",
    "no longer",
    "current edition",
    "latest edition",
    "new edition",
    "revised edition",
    "updated edition",
    "latest version",
    "revised version",
    "n't",
    "n’t",
];

struct Tok {
    text: String,
    start: usize,
    end: usize,
}

fn tokenize(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for (at, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            match &mut current {
                Some((_, value)) => value.extend(ch.to_lowercase()),
                None => current = Some((at, ch.to_lowercase().collect())),
            }
        } else if let Some((start, value)) = current.take() {
            out.push(Tok {
                text: value,
                start,
                end: at,
            });
        }
    }
    if let Some((start, value)) = current {
        out.push(Tok {
            text: value,
            start,
            end: text.len(),
        });
    }
    out
}

fn alias_source(paper: &rd_library::Paper) -> Option<String> {
    let scheme = paper.meta.scheme_name.trim();
    if !scheme.is_empty() {
        return Some(scheme.to_owned());
    }
    let prefix = paper.meta.title.split([':', '：']).next()?.trim();
    let first = prefix.split_whitespace().next()?;
    (first.len() >= 3
        && first.chars().any(|ch| ch.is_ascii_uppercase())
        && !first.chars().any(|ch| ch.is_ascii_lowercase())
        && prefix.chars().count() <= 28)
        .then(|| prefix.to_owned())
}

/// Unique whole scheme-name aliases, tokenized once per catalog snapshot.
pub(super) struct Aliases {
    token: HashMap<String, usize>,
    phrase: HashMap<String, usize>,
    phrase_starts: HashSet<String>,
    max_phrase: usize,
    own: HashMap<usize, Vec<String>>,
}

impl Aliases {
    pub(super) fn build(book: &Catalog, ambiguous: &HashSet<usize>) -> Self {
        let mut registered: HashMap<String, Vec<usize>> = HashMap::new();
        for (row, paper) in book.papers.iter().enumerate() {
            if ambiguous.contains(&row) {
                continue;
            }
            let Some(raw) = alias_source(paper) else {
                continue;
            };
            let toks: Vec<String> = tokenize(&raw).into_iter().map(|tok| tok.text).collect();
            if toks.is_empty() || toks.len() > 6 {
                continue;
            }
            if toks.len() == 1 {
                let tok = &toks[0];
                let acronym = raw.chars().any(|ch| ch.is_ascii_uppercase())
                    && !raw.chars().any(|ch| ch.is_ascii_lowercase());
                if tok.chars().count() < 3 || (!acronym && GENERIC.contains(&tok.as_str())) {
                    continue;
                }
            }
            registered.entry(toks.join(" ")).or_default().push(row);
        }
        let mut aliases = Self {
            token: HashMap::new(),
            phrase: HashMap::new(),
            phrase_starts: HashSet::new(),
            max_phrase: 0,
            own: HashMap::new(),
        };
        for (key, rows) in registered {
            if rows.len() != 1 {
                continue;
            }
            let row = rows[0];
            let toks: Vec<String> = key.split(' ').map(str::to_owned).collect();
            if toks.len() == 1 {
                aliases.token.insert(key.clone(), row);
            } else {
                aliases.max_phrase = aliases.max_phrase.max(toks.len());
                aliases.phrase_starts.insert(toks[0].clone());
                aliases.phrase.insert(key.clone(), row);
            }
            aliases.own.insert(row, toks);
        }
        aliases
    }
}

struct Mention {
    row: usize,
    tok: usize,
    len: usize,
}

fn mentions(toks: &[Tok], aliases: &Aliases) -> Vec<Mention> {
    let mut out = Vec::new();
    for i in 0..toks.len() {
        if let Some(&row) = aliases.token.get(&toks[i].text) {
            out.push(Mention {
                row,
                tok: i,
                len: 1,
            });
        }
        if aliases.phrase_starts.contains(&toks[i].text) {
            for len in (2..=aliases.max_phrase).rev() {
                if i + len > toks.len() {
                    continue;
                }
                let key = toks[i..i + len]
                    .iter()
                    .map(|tok| tok.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if let Some(&row) = aliases.phrase.get(&key) {
                    out.push(Mention { row, tok: i, len });
                    break;
                }
            }
        }
    }
    out
}

fn boundary(text: &str, at: usize, ch: char) -> bool {
    if !matches!(ch, '.' | '!' | '?' | '。' | '！' | '？') {
        return false;
    }
    let after = at + ch.len_utf8();
    if after >= text.len() {
        return true;
    }
    if !text[after..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        return false;
    }
    if ch == '.' {
        let word = text[..at].split_whitespace().last().unwrap_or("");
        if matches!(
            word.to_ascii_lowercase().as_str(),
            "e" | "g" | "i" | "al" | "etc" | "vs" | "fig" | "eq" | "dr" | "mr" | "mrs" | "prof"
        ) {
            return false;
        }
    }
    text[after..]
        .trim_start()
        .chars()
        .next()
        .is_none_or(|next| {
            next.is_uppercase()
                || next.is_ascii_digit()
                || matches!(next, '[' | '"' | '\'' | '“' | '‘' | '(')
        })
}

fn sentence_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut begin = 0;
    for (at, ch) in text[..start].char_indices() {
        if boundary(text, at, ch) {
            begin = at + ch.len_utf8();
        }
    }
    while text[begin..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        begin += text[begin..].chars().next().unwrap().len_utf8();
    }
    let mut finish = text.len();
    for (offset, ch) in text[end..].char_indices() {
        let at = end + offset;
        if boundary(text, at, ch) {
            finish = at + ch.len_utf8();
            break;
        }
    }
    (begin, finish)
}

fn heading_line(line: &str) -> bool {
    let mut text = line.trim();
    let digits: usize = text
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .map(|ch| ch.len_utf8())
        .sum();
    text = text[digits..].trim_start();
    if let Some(rest) = text.strip_prefix(['.', ')']) {
        text = rest.trim_start();
    }
    let text = text.trim_end_matches([':', '：']);
    text.eq_ignore_ascii_case("references")
        || text.eq_ignore_ascii_case("bibliography")
        || text == "参考文献"
}

fn body_prefix(text: &str) -> &str {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if heading_line(line) {
            return &text[..offset];
        }
        offset += line.len();
    }
    text
}

fn rejected(sentence: &str, toks: &[Tok]) -> bool {
    let trimmed = sentence.trim_end();
    if trimmed.ends_with('?') || trimmed.ends_with('？') || trimmed.starts_with('[') {
        return true;
    }
    let lower = sentence.to_lowercase();
    if REJECT_PHRASES.iter().any(|phrase| lower.contains(phrase)) {
        return true;
    }
    toks.iter()
        .any(|tok| REJECT_TOKENS.contains(&tok.text.as_str()))
}

fn cue_at(toks: &[Tok], at: usize) -> bool {
    let tok = toks[at].text.as_str();
    if matches!(tok, "build" | "builds" | "built" | "building") {
        return toks.get(at + 1).is_some_and(|next| next.text == "on");
    }
    [
        "adapt",
        "alter",
        "modif",
        "extend",
        "transform",
        "redesign",
        "rework",
        "refin",
        "enhanc",
        "improv",
    ]
    .iter()
    .any(|stem| tok.starts_with(stem))
}

fn specific_after(toks: &[Tok], cue: usize) -> bool {
    for at in cue + 1..(cue + 17).min(toks.len()) {
        let tok = toks[at].text.as_str();
        let next = toks.get(at + 1).map(|tok| tok.text.as_str());
        match tok {
            "to" => {
                if let Some(next) = next
                    && next.chars().count() >= 3
                    && !matches!(
                        next,
                        "the"
                            | "a"
                            | "an"
                            | "be"
                            | "been"
                            | "being"
                            | "do"
                            | "does"
                            | "have"
                            | "has"
                            | "is"
                            | "are"
                            | "was"
                            | "were"
                            | "it"
                            | "this"
                            | "that"
                    )
                {
                    return true;
                }
            }
            "by" | "for" => {
                if let Some(next) = next
                    && next.len() >= 5
                    && next.ends_with("ing")
                {
                    return true;
                }
            }
            "into" => return true,
            _ => {}
        }
    }
    false
}

fn marker_starts(toks: &[Tok]) -> Vec<usize> {
    let word = |at: usize| toks.get(at).map(|tok| tok.text.as_str());
    let mut out = Vec::new();
    for at in 0..toks.len() {
        if word(at) == Some("we") {
            out.push(at);
        }
        if matches!(word(at), Some("this" | "our"))
            && word(at + 1).is_some_and(|next| NOUNS.contains(&next))
        {
            out.push(at);
        }
        if word(at) == Some("in")
            && word(at + 1) == Some("this")
            && word(at + 2).is_some_and(|next| NOUNS.contains(&next))
        {
            out.push(at);
        }
        if word(at) == Some("the")
            && word(at + 1) == Some("proposed")
            && word(at + 2).is_some_and(|next| NOUNS.contains(&next))
        {
            out.push(at);
        }
    }
    out
}

fn name_starts(toks: &[Tok], own: Option<&Vec<String>>) -> Vec<usize> {
    let Some(own) = own else {
        return Vec::new();
    };
    if own.is_empty() || own.len() > toks.len() {
        return Vec::new();
    }
    (0..=toks.len() - own.len())
        .filter(|&at| {
            toks[at..at + own.len()]
                .iter()
                .zip(own)
                .all(|(tok, want)| tok.text == *want)
        })
        .collect()
}

fn qualifies(
    sentence: &str,
    toks: &[Tok],
    cited_tok: usize,
    cited_len: usize,
    sentence_mentions: &[(usize, usize)],
    citing: usize,
    cited: usize,
    aliases: &Aliases,
) -> bool {
    if rejected(sentence, toks) {
        return false;
    }
    let cues: Vec<usize> = (0..toks.len()).filter(|&at| cue_at(toks, at)).collect();
    let Some(&first_cue) = cues.first() else {
        return false;
    };
    if toks[..first_cue]
        .iter()
        .any(|tok| matches!(tok.text.as_str(), "survey" | "review" | "overview"))
    {
        return false;
    }
    let names = name_starts(toks, aliases.own.get(&citing));
    let markers = marker_starts(toks);
    let subject_first = names.iter().chain(&markers).min().copied();
    if sentence_mentions.iter().any(|&(row, at)| {
        row != citing
            && row != cited
            && at < cited_tok
            && subject_first.is_none_or(|subject| at < subject)
    }) {
        return false;
    }
    cues.into_iter().any(|cue| {
        let near_cited = if cue < cited_tok {
            cited_tok - cue <= 12
        } else if cue >= cited_tok + cited_len {
            cue + 1 - (cited_tok + cited_len) < 12
        } else {
            true
        };
        near_cited
            && (!names.is_empty() || markers.iter().any(|&at| at <= cue + 3))
            && specific_after(toks, cue)
    })
}

/// Gather at most one deterministic passage per (citing, cited) pair from
/// this page. The caller keeps only pairs that also matched a reference.
pub(super) fn gather(
    aliases: &Aliases,
    citing: usize,
    page: u32,
    text: &str,
    out: &mut HashMap<(usize, usize), Passage>,
) {
    let body = body_prefix(text);
    // Keep the original extracted text untouched so the stored quote is
    // the unmodified native passage, line breaks included.
    let normalized = body;
    if normalized.len() > 32 * 1024 {
        return;
    }
    let toks = tokenize(&normalized);
    let found = mentions(&toks, aliases);
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for mention in &found {
        if mention.row == citing {
            continue;
        }
        let (begin, end) = sentence_bounds(
            &normalized,
            toks[mention.tok].start,
            toks[mention.tok + mention.len - 1].end,
        );
        if end - begin > 640 || end - begin < 20 || !seen.insert((begin, mention.row)) {
            continue;
        }
        let sentence = &normalized[begin..end];
        let sent_toks = tokenize(sentence);
        let Some(cited_at) = sent_toks
            .iter()
            .position(|tok| tok.start == toks[mention.tok].start - begin)
        else {
            continue;
        };
        let first_tok = toks.iter().position(|tok| tok.start >= begin).unwrap_or(0);
        let relative: Vec<(usize, usize)> = found
            .iter()
            .filter(|other| {
                let start = toks[other.tok].start;
                start >= begin && start < end
            })
            .map(|other| (other.row, other.tok - first_tok))
            .collect();
        if !qualifies(
            sentence,
            &sent_toks,
            cited_at,
            mention.len,
            &relative,
            citing,
            mention.row,
            aliases,
        ) {
            continue;
        }
        let quote = sentence.trim().to_owned();
        let slot = out.entry((citing, mention.row)).or_insert_with(|| Passage {
            page,
            quote: quote.clone(),
        });
        if (page, quote.as_str()) < (slot.page, slot.quote.as_str()) {
            *slot = Passage { page, quote };
        }
    }
}
