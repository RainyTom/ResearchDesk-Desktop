//! Query expansion is only used for local ranking, never for reconstructing a quote.
use super::{caption::Captions, Passage, MAX_PASSAGES};
use rd_core::Revision;
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

// Units are a ranking cue, never a verified value. A latency measurement in a
// sentence that also mentions memory does not substantiate a memory estimate.
static STORAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[0-9]\s*(?:(?:[kmgtp]i?)?(?:bytes?|bits?|b)\b|字节|比特)").unwrap()
});
static TIMING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[0-9]\s*(?:[nmµμu]?s\b|seconds?\b|ms/query\b|qps\b|queries/s\b|毫秒|微秒|秒)")
        .unwrap()
});

fn measurement_for(question: &str) -> Option<&'static LazyLock<Regex>> {
    let q = question.to_ascii_lowercase();
    let memory = [
        "内存",
        "显存",
        "空间开销",
        "存储",
        "字节",
        "memory",
        "footprint",
        "storage",
        "bytes",
    ]
    .iter()
    .any(|k| q.contains(k));
    let timing = [
        "延迟",
        "耗时",
        "吞吐",
        "latency",
        "throughput",
        "qps",
        "query time",
    ]
    .iter()
    .any(|k| q.contains(k));
    match (memory, timing) {
        (true, false) => Some(&STORAGE),
        (false, true) => Some(&TIMING),
        _ => None,
    }
}

const INTENTS: &[(&[&str], &[&str])] = &[
    (
        &["内存", "显存", "空间开销", "存储"],
        &["memory", "overhead", "bytes", "storage", "footprint"],
    ),
    (
        &["参数", "设置", "调参"],
        &["parameter", "setting", "configured", "setto", "tuning"],
    ),
    (
        &["构建", "建图", "构图", "插入"],
        &["construction", "build", "insertion"],
    ),
    (
        &["方法", "算法", "原理", "机制"],
        &["algorithm", "method", "approach", "procedure"],
    ),
    (&["复杂度"], &["complexity", "asymptotic", "logarithmic"]),
    (
        &["评估", "实验", "基线", "对比", "比较", "性能"],
        &[
            "experiment",
            "evaluation",
            "baseline",
            "comparison",
            "performance",
            "benchmark",
        ],
    ),
    (
        &["数据集", "训练集"],
        &["dataset", "benchmark", "trainingdata"],
    ),
    (
        &["召回", "准确", "精度"],
        &["recall", "accuracy", "precision"],
    ),
    (
        &["延迟", "吞吐", "耗时", "速度"],
        &["latency", "throughput", "querytime", "qps", "speed"],
    ),
    (&["检索", "搜索", "查询"], &["retrieval", "search", "query"]),
    (&["近邻", "邻居"], &["neighbor", "neighbour", "nearest"]),
    (&["向量"], &["vector", "embedding"]),
    (&["图索引", "图结构", "图搜索"], &["graph"]),
    (&["分层", "层次"], &["hierarch", "layer", "level"]),
    (&["相似度", "距离"], &["similarity", "distance"]),
    (
        &["图注", "图表", "图中", "表格", "表中"],
        &["figure", "fig", "table"],
    ),
    (
        &["创新", "贡献", "概述", "摘要"],
        &["abstract", "contribution", "propose", "introduce"],
    ),
    (
        &["讨论", "局限", "不足", "结论"],
        &["discussion", "limitation", "drawback", "conclusion"],
    ),
];

pub(super) fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub(super) struct Query {
    terms: Vec<String>,
    related: Vec<&'static str>,
    measurement: Option<&'static LazyLock<Regex>>,
    pub captions: Captions,
}

impl Query {
    pub fn new(question: &str) -> Self {
        let mut terms = Vec::new();
        for word in question.split(|c: char| !c.is_ascii_alphanumeric()) {
            if word.len() < 2 && !word.starts_with(|c: char| c.is_ascii_uppercase()) {
                continue;
            }
            let term = word.to_ascii_lowercase();
            if !matches!(
                term.as_str(),
                "an" | "the"
                    | "to"
                    | "of"
                    | "in"
                    | "for"
                    | "is"
                    | "was"
                    | "on"
                    | "and"
                    | "what"
                    | "why"
                    | "how"
                    | "are"
                    | "do"
                    | "does"
                    | "this"
                    | "paper"
                    | "used"
            ) && !terms.contains(&term)
            {
                terms.push(term);
                if terms.len() == 24 {
                    break;
                }
            }
        }
        // Overlapping pairs match unsegmented Chinese text without a tokenizer.
        let mut prev = None;
        for (i, c) in question.char_indices() {
            if terms.len() == 40 {
                break;
            }
            if c.is_alphabetic() && !c.is_ascii() {
                if let Some(start) = prev {
                    let pair = &question[start..i + c.len_utf8()];
                    if !terms.iter().any(|t| t == pair) {
                        terms.push(pair.to_owned());
                    }
                }
                prev = Some(i);
            } else {
                prev = None;
            }
        }
        let mut related = Vec::new();
        for &(keys, words) in INTENTS {
            if keys.iter().any(|&key| question.contains(key)) {
                related.extend_from_slice(words);
            }
        }
        Self {
            terms,
            related,
            measurement: measurement_for(question),
            captions: Captions::new(question),
        }
    }

    // Prefer explicit model/algorithm names to a generic intent such as "performance".
    // Do not search every Chinese question bigram: matches on "什么" are not evidence.
    pub fn index_terms(&self, question: &str) -> Vec<String> {
        if self.captions.requested() {
            return self.captions.terms();
        }
        let mut words: Vec<_> = self
            .terms
            .iter()
            .filter(|s| {
                s.is_ascii()
                    && s.len() >= 2
                    && s.bytes().any(|b| b.is_ascii_alphabetic())
                    && !matches!(
                        s.as_str(),
                        "can"
                            | "you"
                            | "explain"
                            | "describe"
                            | "please"
                            | "summarize"
                            | "compare"
                            | "about"
                            | "papers"
                            | "which"
                            | "with"
                            | "these"
                            | "that"
                            | "from"
                            | "where"
                            | "their"
                            | "use"
                            | "using"
                    )
            })
            .cloned()
            .collect();
        if !words.is_empty() {
            // Acronyms and identifiers (DiskANN, efConstruction, …) should not be
            // optional merely because the question also mentions a common metric.
            let identifiers: Vec<_> = question
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| {
                    s.bytes()
                        .skip(1)
                        .any(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                })
                .filter(|s| words.iter().any(|w| s.eq_ignore_ascii_case(w)))
                .take(24)
                .collect();
            if !identifiers.is_empty() {
                words.retain(|w| identifiers.iter().any(|s| s.eq_ignore_ascii_case(w)));
            }
            if words.iter().any(|w| w.len() >= 3) {
                words.retain(|w| w.len() >= 3);
            }
            return words;
        }
        if !self.related.is_empty() {
            for &(keys, alternatives) in INTENTS {
                if keys.iter().any(|&key| question.contains(key)) {
                    words.extend(alternatives.iter().map(|&s| s.to_owned()));
                    words.extend(
                        keys.iter()
                            .filter(|&&s| question.contains(s))
                            .map(|&s| s.to_owned()),
                    );
                }
            }
            return words;
        }
        // Unmapped topics must occur literally. Never use section position or
        // non-specific prompt fragments as a fallback in a broad library search.
        question
            .split(|c: char| c.is_ascii() || !c.is_alphabetic())
            .map(|s| {
                s.trim_start_matches("请问")
                    .trim_start_matches("如何")
                    .trim_end_matches("是什么")
                    .trim_end_matches("有哪些")
            })
            .filter(|s| {
                s.chars().nth(1).is_some()
                    && !matches!(
                        *s,
                        "什么" | "哪些" | "如何" | "这篇论文" | "论文" | "文献" | "请问"
                    )
            })
            .take(12)
            .map(str::to_owned)
            .collect()
    }

    /// Add bounded corpus-derived cues for scoring only. The caller keeps its
    /// exact index terms for retrieval, so a synonym can rank a passage that
    /// was opened for a literal hit but can never reconstruct a quote.
    pub(super) fn add_terms(&mut self, extra: &[String]) {
        for term in extra {
            let term = term.trim().to_ascii_lowercase();
            if term.is_empty()
                || term.contains('\0')
                || term.chars().count() > 64
                || self.terms.iter().any(|t| t.eq_ignore_ascii_case(&term))
            {
                continue;
            }
            self.terms.push(term);
            if self.terms.len() == 40 {
                break;
            }
        }
    }

    /// Bounded distinctive descriptive terms from the question that the
    /// exact index terms dropped. When capitalized identifiers are present
    /// `index_terms` keeps only those identifiers; this second set lets the
    /// caller shortlist multi-signal mechanism pages while the identifier
    /// terms remain the relevance gate. Direct question units (ASCII words,
    /// then CJK bigrams, longest/earliest first) take most of the bound;
    /// a small reserve is guaranteed to the strongest related aliases so
    /// Chinese questions still carry English cues into English PDFs, but
    /// speculative aliases can never displace the units actually asked.
    pub(super) fn mechanism_terms(&self, question: &str, base: &[String]) -> Vec<String> {
        const GENERIC: &[&str] = &[
            "what",
            "which",
            "when",
            "where",
            "whether",
            "using",
            "used",
            "use",
            "uses",
            "with",
            "from",
            "this",
            "that",
            "these",
            "those",
            "about",
            "into",
            "over",
            "under",
            "between",
            "among",
            "through",
            "first",
            "second",
            "other",
            "more",
            "most",
            "than",
            "then",
            "there",
            "their",
            "them",
            "they",
            "been",
            "were",
            "would",
            "could",
            "should",
            "will",
            "shall",
            "have",
            "has",
            "had",
            "does",
            "did",
            "explain",
            "describe",
            "please",
            "summarize",
            "summarise",
            "compare",
            "discuss",
            "tell",
            "give",
            "show",
            "find",
            "list",
            "name",
            "current",
            "selected",
            "attached",
            "related",
            "previous",
            "prior",
            "paper",
            "papers",
            "article",
            "articles",
            "publication",
            "publications",
            "work",
            "works",
            "study",
            "studies",
            "research",
            "method",
            "methods",
            "approach",
            "approaches",
            "algorithm",
            "algorithms",
            "mechanism",
            "mechanisms",
            "principle",
            "principles",
            "technique",
            "techniques",
        ];
        const CAP: usize = 8;
        const RELATED_RESERVE: usize = 3;
        if self.captions.requested() {
            return Vec::new();
        }
        let mut related: Vec<&str> = self
            .related
            .iter()
            .copied()
            .filter(|w| w.len() >= 4 && !GENERIC.contains(w))
            .collect();
        related.sort_by(|a, b| b.len().cmp(&a.len()));
        let direct_limit = CAP - RELATED_RESERVE.min(related.len());
        let mut out: Vec<String> = Vec::new();
        let mut push = |term: String, limit: usize| {
            if out.len() < limit
                && !term.is_empty()
                && !base.iter().any(|t| t.eq_ignore_ascii_case(&term))
                && !out.iter().any(|t| t.eq_ignore_ascii_case(&term))
            {
                out.push(term);
            }
        };
        let mut words: Vec<String> = question
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| {
                w.len() >= 4
                    && w.bytes().any(|b| b.is_ascii_alphabetic())
                    && !w
                        .bytes()
                        .skip(1)
                        .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
            .map(|w| w.to_ascii_lowercase())
            .filter(|w| !GENERIC.contains(&w.as_str()))
            .collect();
        words.sort_by(|a, b| b.len().cmp(&a.len()));
        for word in words {
            push(word, direct_limit);
        }
        // CJK bigrams from runs of at least four characters, in order.
        for run in question.split(|c: char| c.is_ascii() || !c.is_alphabetic()) {
            let chars: Vec<char> = run.chars().collect();
            if chars.len() < 4 {
                continue;
            }
            for pair in chars.windows(2) {
                let term: String = pair.iter().collect();
                if !matches!(
                    term.as_str(),
                    "什么"
                        | "如何"
                        | "哪些"
                        | "是否"
                        | "可以"
                        | "怎么"
                        | "怎样"
                        | "论文"
                        | "文献"
                        | "这篇"
                        | "本文"
                        | "工作"
                        | "进行"
                ) {
                    push(term, direct_limit);
                }
            }
        }
        for word in related {
            push(word.to_owned(), CAP);
        }
        out
    }

    pub fn relevant(&self, text: &str, terms: &[String]) -> bool {
        if self.captions.requested() {
            return self.captions.matches(text);
        }
        let lower = text.to_ascii_lowercase();
        terms.iter().any(|term| {
            if term.is_ascii() && term.len() <= 3 {
                lower
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|s| s == term)
            } else {
                lower.contains(term.as_str())
            }
        })
    }

    pub fn rank(&self, text: &str, page: u32, pages: u32) -> Rank {
        let flat = compact(text);
        let mut hits = 0;
        let mut found = 0usize;
        for term in &self.terms {
            let hit = if term.len() <= 3 {
                text.split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|s| s.eq_ignore_ascii_case(term))
            } else {
                flat.contains(term.as_str())
            };
            if hit {
                // Binary per term: repeating one incidental word cannot
                // outscore a page where several question terms co-occur.
                found += 1;
                hits += 3 + term.len().min(14);
            }
        }
        if found >= 3 {
            hits += 4 * (found - 2);
        }
        hits += 5 * self.related.iter().filter(|&&s| flat.contains(s)).count();
        if hits > 0 && self.measurement.is_some_and(|unit| unit.is_match(text)) {
            hits += 8;
        }
        // A page headed by a related-work section describes other systems;
        // demote it unless the page itself claims this paper's contribution.
        // Exact caption requests keep their dedicated path below.
        let head: String = flat.chars().take(64).collect();
        let related_work = !self.captions.requested()
            && [
                "relatedwork",
                "literaturereview",
                "previouswork",
                "priorwork",
                "相关工作",
                "文献综述",
            ]
            .iter()
            .any(|s| head.contains(s))
            && ![
                "wepropose",
                "ourmethod",
                "ourapproach",
                "thispaper",
                "wepresent",
                "weintroduce",
                "本文提出",
                "我们提出",
                "本方法",
            ]
            .iter()
            .any(|s| flat.contains(s));
        if related_work {
            hits /= 2;
        }
        if self.captions.requested() && text.lines().any(|s| self.captions.matches(s)) {
            hits += 100;
        }
        // Prefer real section cues. Position is a fallback only, not a claim about the source.
        let (topic, bonus) = if related_work {
            (3, 0)
        } else if flat.contains("abstract") || flat.contains("摘要") {
            (0, 9)
        } else if [
            "experiment",
            "evaluation",
            "results",
            "benchmark",
            "实验",
            "评估",
        ]
        .iter()
        .any(|&s| flat.contains(s))
        {
            (2, 7)
        } else if [
            "algorithm",
            "method",
            "approach",
            "wepropose",
            "算法",
            "方法",
        ]
        .iter()
        .any(|&s| flat.contains(s))
        {
            (1, 7)
        } else if flat.starts_with("fig") || flat.starts_with("table") {
            (2, 4)
        } else if page == 1 {
            (0, 0)
        } else if page as u64 * 5 <= pages as u64 * 3 {
            (1, 0)
        } else {
            (2, 0)
        };
        Rank {
            page,
            topic,
            hits,
            quality: bonus + flat.len().min(240) / 48,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Rank {
    page: u32,
    topic: u8,
    hits: usize,
    quality: usize,
}

impl Rank {
    pub(super) fn metadata_score(self) -> i64 {
        (self.hits * 32 + self.quality) as i64
    }

    // Diminishing returns for a second hit on the same page. Never let an
    // unmatched heading outrank a direct hit, even on a well-covered page.
    fn priority(self, used: &[Self]) -> (usize, usize) {
        let repeats = used.iter().filter(|r| r.page == self.page).count();
        let new_topic = !used.iter().any(|r| r.topic == self.topic);
        (
            self.hits * MAX_PASSAGES / (1 + repeats),
            self.quality + 16 * usize::from(new_topic) + 5 * usize::from(repeats == 0),
        )
    }
}

pub(super) fn select<T>(
    mut pool: Vec<(Rank, T)>,
    limit: usize,
    same: impl Fn(&T, &T) -> bool,
) -> Vec<T> {
    let mut chosen = Vec::with_capacity(limit);
    let mut used = Vec::with_capacity(limit);
    while chosen.len() < limit {
        let Some((i, _)) = pool
            .iter()
            .enumerate()
            .rev()
            .max_by_key(|(_, (r, _))| r.priority(&used))
        else {
            break;
        };
        let (rank, item) = pool.remove(i);
        pool.retain(|(_, other)| !same(&item, other));
        used.push(rank);
        chosen.push(item);
    }
    chosen
}

/// Merge shortlist pages with supplement pages under a per-document cap on
/// additions and a ceiling on distinct documents, preserving order and
/// deduplicating exact pages. Existing pages are never displaced.
pub(super) fn merge_pages(
    existing: &[(Revision, u32)],
    supplement: &[(Revision, u32)],
    max_documents: usize,
) -> Vec<(Revision, u32)> {
    let mut merged: Vec<(Revision, u32)> = Vec::new();
    let mut documents: HashSet<Revision> = HashSet::new();
    for &page in existing {
        if !merged.contains(&page) {
            documents.insert(page.0);
            merged.push(page);
        }
    }
    let mut added: HashMap<Revision, usize> = HashMap::new();
    for &page in supplement {
        if merged.contains(&page) {
            continue;
        }
        let extra = added.get(&page.0).copied().unwrap_or(0);
        if extra >= 2 {
            continue;
        }
        if !documents.contains(&page.0) {
            if documents.len() >= max_documents {
                continue;
            }
            documents.insert(page.0);
        }
        added.insert(page.0, extra + 1);
        merged.push(page);
    }
    merged
}

pub(super) fn top_passages(pool: Vec<(Rank, Passage)>) -> Vec<Passage> {
    let limit = pool
        .iter()
        .filter(|(r, _)| r.hits > 0)
        .count()
        .clamp(3, MAX_PASSAGES);
    select(pool, limit, |a, b| a.text.eq_ignore_ascii_case(&b.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_cues_bound_scoring_without_replacing_the_question_terms() {
        let base = Query::new("vector search latency");
        let mut expanded = Query::new("vector search latency");
        expanded.add_terms(&[
            "embedding".into(),
            "VECTOR".into(),
            "  ".into(),
            "search".into(),
        ]);
        let text = "Embedding throughput on held-out queries.";
        assert!(
            expanded.rank(text, 1, 1).metadata_score() > base.rank(text, 1, 1).metadata_score()
        );
        // Terms stay bounded at the same ceiling as question terms.
        let mut many = Query::new("vector search");
        many.add_terms(&(0..100).map(|i| format!("cue{i}")).collect::<Vec<_>>());
        assert!(many.terms.len() <= 40);
    }

    #[test]
    fn mechanism_terms_keep_descriptive_words_beside_identifiers() {
        let question = "How does the ZorBLAX layered graph navigation mechanism route queries?";
        let query = Query::new(question);
        let base = query.index_terms(question);
        assert!(
            base.iter().any(|t| t.eq_ignore_ascii_case("zorblax")),
            "{base:?}"
        );
        assert!(!base.iter().any(|t| t == "layered"), "{base:?}");
        let mechanism = query.mechanism_terms(question, &base);
        assert!(mechanism.len() <= 8, "{mechanism:?}");
        assert!(mechanism.iter().any(|t| t == "layered"), "{mechanism:?}");
        assert!(mechanism.iter().any(|t| t == "navigation"), "{mechanism:?}");
        assert!(!mechanism.iter().any(|t| t.eq_ignore_ascii_case("zorblax")));
        assert!(!mechanism.iter().any(|t| t == "does" || t == "with"));

        let zh = Query::new("ZorBLAX 分层图导航机制如何路由查询？");
        let zh_base = zh.index_terms("ZorBLAX 分层图导航机制如何路由查询？");
        let zh_mechanism = zh.mechanism_terms("ZorBLAX 分层图导航机制如何路由查询？", &zh_base);
        assert!(zh_mechanism.iter().any(|t| t == "分层"), "{zh_mechanism:?}");
        assert!(zh_mechanism.iter().any(|t| t == "导航"), "{zh_mechanism:?}");
        // Direct units take most of the bound, but the strongest English
        // aliases survive in the reserve for Chinese-to-English retrieval.
        assert!(
            zh_mechanism.iter().any(|t| t == "hierarch" || t == "layer"),
            "{zh_mechanism:?}"
        );
    }

    #[test]
    fn multi_signal_page_beats_repeated_incidental_mentions() {
        let query = Query::new("Zorblax layered navigation mechanism routing queries");
        let incidental = "Zorblax Zorblax Zorblax Zorblax graph graph graph.";
        let contextual =
            "The Zorblax layered navigation mechanism routes queries across graph layers.";
        assert!(
            query.rank(contextual, 5, 9).metadata_score()
                > query.rank(incidental, 5, 9).metadata_score()
        );
    }

    #[test]
    fn related_work_page_is_demoted_below_the_same_claims_as_method() {
        let query = Query::new("Zorblax layered navigation mechanism routing queries");
        let related = "Related work. Earlier systems use Zorblax layered navigation mechanism routing queries.";
        let method =
            "We propose a Zorblax layered navigation mechanism routing queries across layers.";
        assert!(
            query.rank(method, 5, 9).metadata_score() > query.rank(related, 5, 9).metadata_score()
        );
    }

    #[test]
    fn merge_pages_caps_additions_per_document_and_distinct_documents() {
        let a = Revision::of(b"doc-a");
        let b = Revision::of(b"doc-b");
        let c = Revision::of(b"doc-c");
        let existing = [(a, 1), (a, 2), (b, 1)];
        let supplement = [(a, 1), (a, 9), (a, 10), (a, 11), (b, 8), (c, 7), (c, 8)];
        let merged = merge_pages(&existing, &supplement, 2);
        assert_eq!(merged, [(a, 1), (a, 2), (b, 1), (a, 9), (a, 10), (b, 8)]);
    }
}
