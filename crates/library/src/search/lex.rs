//! Lexical analysis for metadata retrieval: whole terms, CJK character
//! n-grams, light stemming, acronyms, exact identifiers and bounded
//! bilingual alias expansion. Pure functions; no corpus state is retained.

/// English function words excluded from sparse terms. Phrase checks use raw text.
pub(super) const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "by", "for", "from", "in", "is", "of", "on", "the", "to",
    "with", "via",
];

fn is_stopword(token: &str) -> bool {
    STOPWORDS.contains(&token)
}

/// CJK scripts without spaces between words: Han, kana and Hangul syllables.
pub(super) fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{3040}'..='\u{30FF}'
        | '\u{AC00}'..='\u{D7AF}')
}

/// True for a single-script alphabetic English token eligible for stemming/trigrams.
pub(super) fn is_latin_word(token: &str) -> bool {
    token.len() >= 2 && token.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Raw maximal alphanumeric runs, preserving case for acronym/camel handling.
fn runs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Split one run at lower/digit-to-upper transitions (`DiskANN` -> disk, ann).
fn camel_parts(run: &str) -> Vec<String> {
    let chars: Vec<char> = run.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let (prev, cur) = (chars[i - 1], chars[i]);
        let boundary = (prev.is_lowercase() || prev.is_ascii_digit()) && cur.is_uppercase();
        if boundary && start < i {
            parts.push(chars[start..i].iter().collect::<String>().to_lowercase());
            start = i;
        }
    }
    if start < chars.len() {
        parts.push(chars[start..].iter().collect::<String>().to_lowercase());
    }
    parts
}

/// Per-run term groups of a text: lowercased Latin words (plus camelCase
/// parts) and, for CJK runs, every character and adjacent character pair.
/// Stopwords and single Latin letters are dropped, so `图索` lexes to
/// [图, 图索, 索]. Runs producing no terms yield empty groups.
pub(super) fn word_runs(text: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for run in runs(text) {
        let mut tokens = Vec::new();
        let chars: Vec<char> = run.chars().collect();
        if chars.first().is_some_and(|c| is_cjk(*c)) {
            for i in 0..chars.len() {
                tokens.push(chars[i].to_string());
                if i + 1 < chars.len() {
                    tokens.push(chars[i..=i + 1].iter().collect());
                }
            }
        } else {
            let lower = run.to_lowercase();
            if lower.chars().count() >= 2 && !is_stopword(&lower) {
                tokens.push(lower);
            }
            let parts = camel_parts(&run);
            if parts.len() > 1 {
                for part in parts {
                    if part.chars().count() >= 2 && !is_stopword(&part) {
                        tokens.push(part);
                    }
                }
            }
        }
        out.push(tokens);
    }
    out
}

/// Whole terms of a text: the flattened [`word_runs`] groups.
pub(super) fn tokenize(text: &str) -> Vec<String> {
    word_runs(text).into_iter().flatten().collect()
}

/// Conservative suffix stemmer for English words; identity for other tokens.
/// `indexing`/`indexed` -> `index`, `graphs` -> `graph`, `queries` -> `query`.
pub(super) fn stem(token: &str) -> String {
    if !is_latin_word(token) || token.len() < 4 {
        return token.to_string();
    }
    let word = token;
    let stripped = if let Some(s) = word.strip_suffix("ies").filter(|s| s.len() >= 3) {
        format!("{s}y")
    } else if let Some(s) = word.strip_suffix("ing").filter(|s| s.len() >= 4) {
        s.to_string()
    } else if let Some(s) = word.strip_suffix("edly").filter(|s| s.len() >= 4) {
        s.to_string()
    } else if let Some(s) = word.strip_suffix("ed").filter(|s| s.len() >= 4) {
        s.to_string()
    } else if let Some(s) = word.strip_suffix("es").filter(|s| s.len() >= 4) {
        s.to_string()
    } else if let Some(s) = word
        .strip_suffix('s')
        .filter(|s| s.len() >= 3 && !s.ends_with('s'))
    {
        s.to_string()
    } else {
        word.to_string()
    };
    if stripped.len() >= 3 {
        stripped
    } else {
        token.to_string()
    }
}

/// Character trigrams of a Latin word, prefixed so they never collide with terms.
pub(super) fn char_trigrams(token: &str) -> Vec<String> {
    if !is_latin_word(token) || token.len() < 4 {
        return Vec::new();
    }
    let chars: Vec<char> = token.chars().collect();
    chars
        .windows(3)
        .map(|w| format!("g:{}", w.iter().collect::<String>()))
        .collect()
}

/// Uppercase runs (potential acronyms) in original case, lowercased, len >= 2.
pub(super) fn uppercase_terms(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for run in runs(text) {
        if run.chars().count() >= 2
            && run.chars().all(|c| c.is_uppercase() || c.is_ascii_digit())
            && run.chars().any(|c| c.is_uppercase())
        {
            out.push(run.to_lowercase());
        }
    }
    out
}

/// Acronyms derived from word initials in one field, e.g. the initials of
/// "Hierarchical Navigable Small World" yield hnsw (prefixes of length >= 3,
/// with and without stopwords). Bounded and order-preserving.
pub(super) fn acronyms(text: &str) -> Vec<String> {
    let mut words: Vec<char> = Vec::new();
    let mut words_no_stop: Vec<char> = Vec::new();
    for run in runs(text) {
        let first = match run.chars().find(|c| c.is_alphabetic()) {
            Some(c) => c,
            None => continue,
        };
        if run.chars().count() < 2 {
            continue;
        }
        words.push(first);
        if !is_stopword(&run.to_lowercase()) {
            words_no_stop.push(first);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for seq in [&words, &words_no_stop] {
        let max = seq.len().min(8);
        for len in 3..=max {
            let ac: String = seq[..len].iter().collect::<String>().to_lowercase();
            if !out.contains(&ac) {
                out.push(ac);
            }
        }
    }
    out.truncate(24);
    out
}

/// Version-less arXiv stem: `1603.09320v2` -> `1603.09320`.
pub(super) fn arxiv_stem(id: &str) -> String {
    let trimmed = id.trim_end_matches(|c: char| c.is_ascii_digit());
    if trimmed.len() < id.len() && trimmed.ends_with('v') && trimmed.len() >= 2 {
        trimmed[..trimmed.len() - 1].to_string()
    } else {
        id.to_string()
    }
}

/// Normalized exact identifiers found in free text: `doi:<norm>`,
/// `arxiv:<stem>`, `arxiv:<lower full>`. Uses the catalog DOI/arXiv parsers.
pub(super) fn identifiers_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |key: String| {
        if !out.contains(&key) {
            out.push(key);
        }
    };
    let clean = |raw: &str| -> String {
        raw.trim()
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '.' | ','
                        | ';'
                        | ':'
                        | '!'
                        | '?'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '<'
                        | '>'
                        | '"'
                        | '\''
                )
            })
            .to_string()
    };
    for token in text.split_whitespace() {
        let token = clean(token);
        if token.is_empty() {
            continue;
        }
        if let Some(doi) = crate::normalize_doi(&token) {
            push(format!("doi:{doi}"));
            if let Some(id) = crate::arxiv_id(&doi) {
                push(format!("arxiv:{}", arxiv_stem(&id)));
                push(format!("arxiv:{}", id.to_ascii_lowercase()));
            }
        }
        if let Some(id) = crate::arxiv_id(&token) {
            push(format!("arxiv:{}", arxiv_stem(&id)));
            push(format!("arxiv:{}", id.to_ascii_lowercase()));
        }
    }
    // Whole query may be one resolver URL/DOI handled above; nothing else spans spaces.
    out
}

/// Domain-independent English alias mates of a surface term or its stem.
pub(super) fn alias_mates(token: &str) -> &'static [&'static str] {
    const SEARCH: &[&str] = &["retrieval", "search"];
    const APPROX: &[&str] = &["approximate", "approx", "approximation"];
    const NEIGHBOR: &[&str] = &["nearest", "neighbor", "neighbour", "knn"];
    const GRAPH: &[&str] = &["graph", "network"];
    const VECTOR: &[&str] = &["vector", "embedding"];
    const PERF: &[&str] = &["performance", "efficiency"];
    const SCALE: &[&str] = &["scalable", "scalability"];
    let stemmed = stem(token);
    for group in [SEARCH, APPROX, NEIGHBOR, GRAPH, VECTOR, PERF, SCALE] {
        if group.contains(&token) || group.iter().any(|m| stem(m) == stemmed) {
            return group;
        }
    }
    &[]
}

/// Bilingual mates: Chinese scholarly terms <-> English terms, both directions.
const BILINGUAL: &[(&str, &[&str])] = &[
    ("向量", &["vector"]),
    ("索引", &["index"]),
    ("检索", &["retrieval", "search"]),
    ("搜索", &["search"]),
    ("网络", &["network"]),
    ("近似", &["approximate"]),
    ("最近邻", &["nearest", "neighbor"]),
    ("嵌入", &["embedding"]),
    ("查询", &["query"]),
    ("性能", &["performance"]),
    ("效率", &["efficiency"]),
    ("可扩展", &["scalable"]),
    ("作者", &["author"]),
    ("标题", &["title"]),
    ("题名", &["title"]),
    ("剪枝", &["pruning", "prune", "heuristic"]),
    ("启发式", &["heuristic"]),
    ("多样性", &["diversity"]),
    ("邻居", &["neighbor"]),
];

/// Bilingual mates with their originating surface token or CJK key, so a
/// match through a mate can be credited to the query word that produced it.
pub(super) fn cross_lingual(text_lower: &str, surface: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (cjk, english) in BILINGUAL {
        if text_lower.contains(cjk) {
            out.extend(english.iter().map(|e| (e.to_string(), (*cjk).to_string())));
        }
        for token in surface {
            if english.contains(&token.as_str()) {
                out.push(((*cjk).to_string(), token.clone()));
            }
        }
    }
    // A lone 图 denotes a graph; embedded in longer words it stays ambiguous.
    let runs_cjk: Vec<String> = runs(text_lower)
        .into_iter()
        .filter(|r| r.chars().next().is_some_and(is_cjk))
        .collect();
    if runs_cjk.iter().any(|r| r == "图") && !out.iter().any(|(mate, _)| mate == "graph") {
        out.push(("graph".to_string(), "图".to_string()));
    }
    out
}

/// Bounded lexical expansion of a query for other search stages: surface
/// terms, stems, normalized identifiers, acronyms, alias and bilingual
/// mates. Deterministic order, at most 48 terms, no corpus access.
pub(super) fn expansion_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |term: String, out: &mut Vec<String>| {
        if !term.is_empty() && !out.contains(&term) && out.len() < 48 {
            out.push(term);
        }
    };
    let surface = tokenize(query);
    for token in &surface {
        push(token.clone(), &mut out);
        let stemmed = stem(token);
        push(stemmed, &mut out);
    }
    for id in identifiers_in(query) {
        push(id, &mut out);
    }
    for ac in uppercase_terms(query) {
        push(ac, &mut out);
    }
    for token in &surface {
        for mate in alias_mates(token) {
            if *mate != token {
                push((*mate).to_string(), &mut out);
            }
        }
    }
    for (mate, _) in cross_lingual(&query.to_lowercase(), &surface) {
        push(mate, &mut out);
    }
    out
}
