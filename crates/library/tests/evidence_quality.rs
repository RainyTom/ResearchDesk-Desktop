//! Held-out evidence-ranking quality bench (Role Q).
//!
//! The qrels in [`CASES`] were frozen from paper titles, scheme names and
//! domain tags of the public QA corpus BEFORE any ranking code was run
//! against them. They are blind to the ranker implementation: they must not
//! be edited to make a system win. Adding cases is allowed; changing an
//! existing query, label or grade requires a new case id and a note here.
//!
//! Compared systems, on the same corpus and the same facets:
//! - baseline: genuine SQLite FTS5 via `rd-store` (`Store::search` with the
//!   whole literal query) joined through `Catalog::search_with_titles`
//!   (the shipped literal path in the app);
//! - candidate hybrid / reranked: `EvidenceIndex::search` (contract A).
//!
//! Both systems receive one identical projection corpus: per paper only
//! title, scheme name, authors, arXiv id and tags as searchable content,
//! plus the facet carriers year/tags/status/projects/folders and a PDF
//! digest used solely by the has_pdf facet. The scan of the public fixture
//! yields no PDF digest (`meta.sha` stays empty), so has_pdf is derived
//! here from the scanner's verified paired path (`note.paired` existing as
//! a file) hashed with `Revision::file` — never from ranker output.
//! Venue/doi/keys/notes/reports/versions are cleared from the projection.
//! Both rankings are folded to at most 100 unique papers before scoring.
//!
//! Reporting strata are derived from the frozen case fields: exact controls
//! and facet cases are reported separately and never enter the headline.
//! The headline is paraphrases only (EN+ZH), judged-only: recall and nDCG
//! denominators treat the labelled relevant set as complete, so unlabelled
//! relevant papers score zero for whichever system returns them. Wins,
//! ties and declines are reported per metric and per query; no statistical
//! significance is claimed. Negatives are reported as false-positive counts.
//! Determinism is checked against freshly rebuilt indexes/stores synced in
//! reversed paper order, not by re-querying the same objects. Timings use
//! the nearest-rank percentile method after untimed warmups.
//!
//! This test reports per-case wins, ties and declines. It never asserts
//! that the candidate beats the baseline on average; asserted properties
//! are limited to rebuilt determinism, facet/scope eligibility, corpus
//! fingerprint stability inputs and exact controls.
//! Metadata only: no PDF bodies participate in either ranking.
//!
//! Run the public-corpus A/B (32 papers, read-only scan):
//!   RD_PUBLIC_REVIEW=<public QA folder containing 论文精读> \
//!     cargo test --locked -p rd-library --test evidence_quality \
//!       public_qa_ab_report -- --ignored --nocapture
//! The 10k scale smoke and all other tests are self-contained and run
//! unconditionally. Timings are printed, never asserted.

use rd_core::{PaperId, Revision};
use rd_library::{
    scan, Candidate, Catalog, EvidenceIndex, LibraryQuery, Paper, RetrievalMode, SearchArea,
};
use rd_store::Store;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use tempfile::Builder;

// ---------------------------------------------------------------- metrics

#[derive(Clone, Copy, Debug, Default)]
struct Metrics {
    p5: f64,
    r5: f64,
    r10: f64,
    mrr: f64,
    ndcg10: f64,
}

fn metrics(ranked: &[PaperId], rel: &HashMap<PaperId, u8>) -> Metrics {
    let n_rel = rel.len();
    if n_rel == 0 {
        return Metrics::default();
    }
    let grade = |id: &PaperId| rel.get(id).copied().unwrap_or(0) as f64;
    let hits5 = ranked.iter().take(5).filter(|id| grade(id) > 0.0).count();
    let hits10 = ranked.iter().take(10).filter(|id| grade(id) > 0.0).count();
    let mrr = ranked
        .iter()
        .position(|id| grade(id) > 0.0)
        .map_or(0.0, |i| 1.0 / (i as f64 + 1.0));
    let dcg = |ids: &[PaperId]| -> f64 {
        ids.iter()
            .enumerate()
            .map(|(i, id)| grade(id) / ((i as f64 + 2.0).log2()))
            .sum()
    };
    let mut ideal_ids: Vec<PaperId> = rel.keys().copied().collect();
    ideal_ids.sort_by(|a, b| grade(b).partial_cmp(&grade(a)).unwrap());
    let idcg = dcg(&ideal_ids[..ideal_ids.len().min(10)]);
    Metrics {
        p5: hits5 as f64 / 5.0,
        r5: hits5 as f64 / n_rel as f64,
        r10: hits10 as f64 / n_rel as f64,
        mrr,
        ndcg10: if idcg > 0.0 {
            dcg(&ranked[..ranked.len().min(10)]) / idcg
        } else {
            0.0
        },
    }
}

fn rank_of(ranked: &[PaperId], id: PaperId) -> Option<usize> {
    ranked.iter().position(|&r| r == id).map(|i| i + 1)
}

// ------------------------------------------------------------------- qrels
// Frozen 2026-12-28 from public titles/schemes/tags only. Grade 2 =
// highly relevant for this query surface (several papers may share it on
// broad tag queries), 1 = relevant. Do not retune after seeing results.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    En,
    Zh,
}

struct Case {
    id: &'static str,
    lang: Lang,
    query: &'static str,
    relevant: &'static [(&'static str, u8)],
    year: &'static str,
    tag: &'static str,
    has_pdf: bool,
    /// "" none, "reranked-first" exact control, "both-first" baseline too.
    exact: &'static str,
}

const CASES: &[Case] = &[
    // Exact controls: literal identity must survive ranking.
    Case {
        id: "exact-scheme-hnsw",
        lang: Lang::En,
        query: "HNSW",
        relevant: &[("HNSW", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "both-first",
    },
    Case {
        id: "exact-arxiv-hnsw",
        lang: Lang::En,
        query: "1603.09320",
        relevant: &[("HNSW", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "both-first",
    },
    Case {
        id: "exact-scheme-diskann",
        lang: Lang::En,
        query: "DiskANN",
        relevant: &[("DiskANN", 2), ("FreshDiskANN", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "reranked-first",
    },
    Case {
        id: "exact-title-annbench",
        lang: Lang::En,
        query: "ANN-Benchmarks",
        relevant: &[("ANN-Benchmarks", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "reranked-first",
    },
    // English paraphrase / theme queries.
    Case {
        id: "product-quantization-en",
        lang: Lang::En,
        query: "product quantization",
        relevant: &[("PQ", 2), ("OPQ", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "navigable-small-world-en",
        lang: Lang::En,
        query: "navigable small world graph",
        relevant: &[("NSW", 2), ("HNSW", 1), ("NSG", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "gpu-nearest-en",
        lang: Lang::En,
        query: "GPU nearest neighbor search",
        relevant: &[("Faiss GPU", 2), ("SONG", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "billion-scale-en",
        lang: Lang::En,
        query: "billion-scale nearest neighbor search",
        relevant: &[("DiskANN", 2), ("SPANN", 2), ("Faiss GPU", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "dense-passage-en",
        lang: Lang::En,
        query: "dense passage retrieval",
        relevant: &[("DPR", 2), ("Contriever", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "locality-hashing-en",
        lang: Lang::En,
        query: "locality sensitive hashing",
        relevant: &[("LSH", 2), ("PM-LSH", 1), ("R2LSH", 1), ("EI-LSH", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "benchmark-en",
        lang: Lang::En,
        query: "benchmark evaluation",
        relevant: &[("ANN-Benchmarks", 2), ("BEIR", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "streaming-en",
        lang: Lang::En,
        query: "streaming similarity search",
        relevant: &[("FreshDiskANN", 2), ("DiskANN", 1), ("SPANN", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "knn-language-model-en",
        lang: Lang::En,
        query: "nearest neighbor language models",
        relevant: &[("kNN-LM", 2), ("REPLUG", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "hybrid-structured-en",
        lang: Lang::En,
        query: "hybrid queries structured data",
        relevant: &[("HQANN", 2), ("ACORN", 2), ("RoarGraph", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "graph-construction-en",
        lang: Lang::En,
        query: "nearest neighbor graph construction",
        relevant: &[("NN-Descent", 2), ("NSG", 1), ("NSW", 1), ("HNSW", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    // Intentionally misspelt / abbreviated surface forms (frozen).
    Case {
        id: "typo-hierarchial-en",
        lang: Lang::En,
        query: "hierarchial navigable small world",
        relevant: &[("HNSW", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "abbrev-disk-en",
        lang: Lang::En,
        query: "approx nearest neighbour search disk",
        relevant: &[("DiskANN", 2), ("FreshDiskANN", 1), ("SPANN", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    // Chinese surface variants (mostly domain tags).
    Case {
        id: "zh-graph",
        lang: Lang::Zh,
        query: "近邻图",
        relevant: &[
            ("HNSW", 2),
            ("NSW", 1),
            ("NSG", 1),
            ("NN-Descent", 1),
            ("ACORN", 1),
        ],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-quant",
        lang: Lang::Zh,
        query: "量化",
        relevant: &[
            ("PQ", 2),
            ("OPQ", 2),
            ("SOAR", 1),
            ("ScaNN", 1),
            ("Faiss", 1),
        ],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-disk",
        lang: Lang::Zh,
        query: "磁盘检索",
        relevant: &[("DiskANN", 2), ("FreshDiskANN", 2), ("SPANN", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-hash",
        lang: Lang::Zh,
        query: "哈希检索",
        relevant: &[
            ("LSH", 2),
            ("EI-LSH", 1),
            ("ITQ", 1),
            ("PM-LSH", 1),
            ("R2LSH", 1),
        ],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-dense",
        lang: Lang::Zh,
        query: "稠密检索",
        relevant: &[("DPR", 2), ("Contriever", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-benchmark",
        lang: Lang::Zh,
        query: "基准评测",
        relevant: &[("ANN-Benchmarks", 2), ("BEIR", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-hybrid",
        lang: Lang::Zh,
        query: "混合检索",
        relevant: &[("ACORN", 2), ("HQANN", 2), ("RoarGraph", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-graph-prune",
        lang: Lang::Zh,
        query: "图剪枝",
        relevant: &[("NSG", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-gpu",
        lang: Lang::Zh,
        query: "GPU 近邻检索",
        relevant: &[("Faiss GPU", 2), ("SONG", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-spatial",
        lang: Lang::Zh,
        query: "空间划分",
        relevant: &[("Cover trees", 2), ("FLANN", 1), ("KD-tree", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-hierarchical",
        lang: Lang::Zh,
        query: "分层导航",
        relevant: &[("HNSW", 2)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-inverted",
        lang: Lang::Zh,
        query: "倒排索引",
        relevant: &[("IMI", 2), ("SPANN", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "zh-language-model",
        lang: Lang::Zh,
        query: "语言模型",
        relevant: &[("kNN-LM", 2), ("REPLUG", 1)],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    // Negative matches: relevance set is empty by construction.
    Case {
        id: "neg-en-quantum",
        lang: Lang::En,
        query: "quantum blockchain consensus ledger",
        relevant: &[],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "neg-zh-quantum",
        lang: Lang::Zh,
        query: "量子区块链共识账本",
        relevant: &[],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "neg-en-baking",
        lang: Lang::En,
        query: "sourdough baking fermentation recipe",
        relevant: &[],
        year: "",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    // Facet-filtered cases (identical facets for both systems).
    Case {
        id: "filter-year2024-en",
        lang: Lang::En,
        query: "search",
        relevant: &[("ACORN", 1), ("Faiss", 1), ("RoarGraph", 1)],
        year: "2024",
        tag: "",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "filter-tag-quant-en",
        lang: Lang::En,
        query: "search",
        relevant: &[
            ("PQ", 1),
            ("OPQ", 1),
            ("SOAR", 1),
            ("ScaNN", 1),
            ("Faiss", 1),
        ],
        year: "",
        tag: "量化",
        has_pdf: false,
        exact: "",
    },
    Case {
        id: "filter-haspdf-graph-en",
        lang: Lang::En,
        query: "graph",
        relevant: &[("NSG", 2), ("HNSW", 1)],
        year: "",
        tag: "",
        has_pdf: true,
        exact: "",
    },
];

fn case_query(case: &Case, mode: RetrievalMode) -> LibraryQuery {
    LibraryQuery {
        text: case.query.to_owned(),
        area: SearchArea::Metadata,
        year: case.year.to_owned(),
        tag: case.tag.to_owned(),
        has_pdf: case.has_pdf,
        retrieval: mode,
        ..Default::default()
    }
}

/// Reporting stratum, derived only from the frozen case fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stratum {
    Exact,
    Facet,
    Negative,
    ParaEn,
    ParaZh,
}
impl Stratum {
    fn label(self) -> &'static str {
        match self {
            Stratum::Exact => "exact",
            Stratum::Facet => "facet",
            Stratum::Negative => "negative",
            Stratum::ParaEn => "paraphrase-en",
            Stratum::ParaZh => "paraphrase-zh",
        }
    }
}
fn stratum_of(case: &Case) -> Stratum {
    if !case.exact.is_empty() {
        Stratum::Exact
    } else if case.relevant.is_empty() {
        Stratum::Negative
    } else if !case.year.is_empty() || !case.tag.is_empty() || case.has_pdf {
        Stratum::Facet
    } else if case.lang == Lang::Zh {
        Stratum::ParaZh
    } else {
        Stratum::ParaEn
    }
}

const METRIC_NAMES: [&str; 4] = ["P@5", "R@10", "MRR", "nDCG@10"];
fn metric_values(m: &Metrics) -> [f64; 4] {
    [m.p5, m.r10, m.mrr, m.ndcg10]
}
fn verdict(candidate: f64, base: f64) -> &'static str {
    if candidate > base + 1e-9 {
        "win"
    } else if candidate < base - 1e-9 {
        "loss"
    } else {
        "tie"
    }
}
fn declines(candidate: &Metrics, base: &Metrics) -> String {
    let (c, b) = (metric_values(candidate), metric_values(base));
    let names: Vec<&str> = (0..4)
        .filter(|&i| c[i] < b[i] - 1e-9)
        .map(|i| METRIC_NAMES[i])
        .collect();
    if names.is_empty() {
        "-".to_owned()
    } else {
        names.join(",")
    }
}

/// Per-stratum accumulator: macro means and W/T/L per metric, base-relative.
#[derive(Default)]
struct Agg {
    scored: usize,
    sums: [[f64; 4]; 3],
    wtl_hybrid: [[usize; 3]; 4],
    wtl_reranked: [[usize; 3]; 4],
}
impl Agg {
    fn add(&mut self, base: &Metrics, hybrid: &Metrics, reranked: &Metrics) {
        self.scored += 1;
        let (b, h, r) = (
            metric_values(base),
            metric_values(hybrid),
            metric_values(reranked),
        );
        for i in 0..4 {
            self.sums[0][i] += b[i];
            self.sums[1][i] += h[i];
            self.sums[2][i] += r[i];
            for (wtl, value) in [
                (&mut self.wtl_hybrid[i], h[i]),
                (&mut self.wtl_reranked[i], r[i]),
            ] {
                match verdict(value, b[i]) {
                    "win" => wtl[0] += 1,
                    "loss" => wtl[2] += 1,
                    _ => wtl[1] += 1,
                }
            }
        }
    }
}
fn print_agg(label: &str, agg: &Agg) {
    if agg.scored == 0 {
        eprintln!("STRATUM {label} scored=0");
        return;
    }
    let mean = |row: usize| -> String {
        METRIC_NAMES
            .iter()
            .enumerate()
            .map(|(i, name)| format!("{name}={:.4}", agg.sums[row][i] / agg.scored as f64))
            .collect::<Vec<_>>()
            .join(" ")
    };
    eprintln!(
        "STRATUM {label} judged-only scored={} means base[{}] hybrid[{}] reranked[{}]",
        agg.scored,
        mean(0),
        mean(1),
        mean(2)
    );
    for i in 0..4 {
        let (h, r) = (&agg.wtl_hybrid[i], &agg.wtl_reranked[i]);
        eprintln!(
            "  {} hybrid W/T/L={}/{}/{} reranked W/T/L={}/{}/{}",
            METRIC_NAMES[i], h[0], h[1], h[2], r[0], r[1], r[2]
        );
    }
}

/// Nearest-rank percentile on an ascending sample: rank = ceil(pct/100 * n).
fn nearest_rank(sorted: &[std::time::Duration], pct: usize) -> std::time::Duration {
    assert!(!sorted.is_empty());
    let rank = (pct * sorted.len()).div_ceil(100).clamp(1, sorted.len());
    sorted[rank - 1]
}

// ------------------------------------------------------- deterministic unit

#[test]
fn metrics_match_hand_computed_values() {
    let (a, b, c, d) = (
        PaperId::new(),
        PaperId::new(),
        PaperId::new(),
        PaperId::new(),
    );
    let rel: HashMap<PaperId, u8> = HashMap::from([(a, 2), (b, 1), (d, 2)]);
    let m = metrics(&[a, b, c], &rel);
    assert!((m.p5 - 2.0 / 5.0).abs() < 1e-12);
    assert!((m.r5 - 2.0 / 3.0).abs() < 1e-12);
    assert!((m.r10 - 2.0 / 3.0).abs() < 1e-12);
    assert!((m.mrr - 1.0).abs() < 1e-12);
    let expected = (2.0 + 1.0 / 3f64.log2()) / (2.0 + 2.0 / 3f64.log2() + 0.5);
    assert!(
        (m.ndcg10 - expected).abs() < 1e-12,
        "{} vs {expected}",
        m.ndcg10
    );
    // No relevant documents: every metric is defined as zero.
    assert_eq!(metrics(&[a], &HashMap::new()).ndcg10, 0.0);
    assert_eq!(rank_of(&[a, b, c], c), Some(3));
    assert_eq!(rank_of(&[a], d), None);
    // Nearest-rank percentiles: n=21 -> p50 is the 11th, p95 the 20th sample.
    let ds: Vec<std::time::Duration> = (1..=21).map(std::time::Duration::from_millis).collect();
    assert_eq!(nearest_rank(&ds, 50), std::time::Duration::from_millis(11));
    assert_eq!(nearest_rank(&ds, 95), std::time::Duration::from_millis(20));
}

#[test]
fn frozen_qrels_shape_and_bilingual_coverage() {
    // Tripwire: editing the frozen set must be a deliberate act.
    assert_eq!(CASES.len(), 36);
    let mut ids = HashSet::new();
    let (mut en, mut zh, mut negatives, mut multi, mut exact, mut filtered) = (0, 0, 0, 0, 0, 0);
    for case in CASES {
        assert!(ids.insert(case.id), "duplicate case id {}", case.id);
        assert!(!case.query.trim().is_empty(), "{}", case.id);
        match case.lang {
            Lang::En => en += 1,
            Lang::Zh => {
                zh += 1;
                assert!(
                    case.query
                        .chars()
                        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "{}: zh case without CJK query",
                    case.id
                );
            }
        }
        if case.relevant.is_empty() {
            negatives += 1;
        }
        if case.relevant.len() > 1 {
            multi += 1;
        }
        if !case.exact.is_empty() {
            exact += 1;
            assert!(
                !case.relevant.is_empty(),
                "{}: exact case needs a target",
                case.id
            );
        }
        if !case.year.is_empty() || !case.tag.is_empty() || case.has_pdf {
            filtered += 1;
        }
        let mut schemes = HashSet::new();
        for (scheme, grade) in case.relevant {
            assert!(
                schemes.insert(*scheme),
                "{}: duplicate scheme {scheme}",
                case.id
            );
            assert!(*grade == 1 || *grade == 2, "{}: bad grade", case.id);
        }
    }
    assert!(en >= 15 && zh >= 10, "en={en} zh={zh}");
    assert!(negatives >= 3, "negatives={negatives}");
    assert!(multi >= 10, "multi={multi}");
    assert!(exact >= 3, "exact={exact}");
    assert!(filtered >= 3, "filtered={filtered}");
}

// ----------------------------------------------------- synthetic fixtures

fn synthetic_paper(
    title: &str,
    scheme: &str,
    authors: &str,
    year: &str,
    arxiv: &str,
    tags: &[&str],
    pdf: bool,
) -> Paper {
    let mut paper = Paper {
        meta: Candidate {
            title: title.to_owned(),
            scheme_name: scheme.to_owned(),
            authors: authors.to_owned(),
            year: year.to_owned(),
            venue: "arXiv".to_owned(),
            arxiv: arxiv.to_owned(),
            key: format!("syn{}", scheme.to_lowercase()),
            ..Default::default()
        },
        key: format!("syn{}", scheme.to_lowercase()),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        ..Default::default()
    };
    if pdf {
        paper.attach(Revision::of(title.as_bytes()), arxiv, None);
    }
    paper
}

fn synthetic_catalog() -> Catalog {
    let mut catalog = Catalog::default();
    catalog.papers.push(synthetic_paper(
        "Hierarchical Navigable Small World Graphs for Approximate Nearest Neighbor Search",
        "HNSW",
        "Malkov and Yashunin",
        "2016",
        "1603.09320",
        &["近邻图"],
        true,
    ));
    catalog.papers.push(synthetic_paper(
        "DiskANN Fast Accurate Billion-point Nearest Neighbor Search on a Single Node",
        "DiskANN",
        "Jayaram Subramanya et al.",
        "2019",
        "2001.00002",
        &["磁盘检索"],
        true,
    ));
    catalog.papers.push(synthetic_paper(
        "Product Quantization for Nearest Neighbor Search",
        "PQ",
        "Jegou et al.",
        "2011",
        "",
        &["量化"],
        false,
    ));
    catalog.papers.push(synthetic_paper(
        "Quantum Ledger Consensus for Distributed Accounting",
        "QLC",
        "Tester",
        "2023",
        "",
        &["ledger"],
        false,
    ));
    catalog
}

fn titles_of(catalog: &Catalog) -> HashMap<PaperId, String> {
    catalog
        .papers
        .iter()
        .map(|p| (p.id, p.meta.title.clone()))
        .collect()
}

fn ids(ranked: &[rd_library::RankedPaper]) -> Vec<PaperId> {
    ranked.iter().map(|r| r.id).collect()
}

#[test]
fn synthetic_exact_controls_scope_and_facets() {
    let catalog = synthetic_catalog();
    let by_scheme: HashMap<&str, PaperId> = catalog
        .papers
        .iter()
        .map(|p| (p.meta.scheme_name.as_str(), p.id))
        .collect();
    let mut index = EvidenceIndex::default();
    index.sync(&catalog, &titles_of(&catalog));

    let query = |text: &str, mode: RetrievalMode| LibraryQuery {
        text: text.to_owned(),
        area: SearchArea::Metadata,
        retrieval: mode,
        ..Default::default()
    };
    // Exact identifiers/terms rank their paper first under reranking.
    let by_arxiv = query("1603.09320", RetrievalMode::Reranked);
    let hit = index.search(&by_arxiv, None, 10);
    assert_eq!(rank_of(&ids(&hit), by_scheme["HNSW"]), Some(1));
    let by_scheme_q = query("HNSW", RetrievalMode::Reranked);
    assert_eq!(
        rank_of(
            &ids(&index.search(&by_scheme_q, None, 10)),
            by_scheme["HNSW"]
        ),
        Some(1)
    );
    // Misspelt paraphrase still surfaces the graph paper in a tiny corpus.
    let typo = query("hierarchial navigable small world", RetrievalMode::Reranked);
    let rank = rank_of(&ids(&index.search(&typo, None, 10)), by_scheme["HNSW"]);
    assert!(rank.is_some_and(|r| r <= 5), "typo rank {rank:?}");

    // Allowed-scope intersection happens before top-k; empty allows nothing.
    let pq = query("quantization", RetrievalMode::Hybrid);
    let only_pq: HashSet<PaperId> = HashSet::from([by_scheme["PQ"]]);
    let scoped = index.search(&pq, Some(&only_pq), 10);
    assert!(
        !scoped.is_empty(),
        "scoped search returned nothing for its only paper"
    );
    assert!(scoped.iter().all(|r| r.id == by_scheme["PQ"]));
    assert!(index.search(&pq, Some(&HashSet::new()), 10).is_empty());

    // Facets scope the small index too, and includes() agrees with scope().
    let mut year_q = query("", RetrievalMode::Hybrid);
    year_q.year = "2016".to_owned();
    let in_scope: HashSet<PaperId> = index.scope(&year_q).into_iter().collect();
    assert_eq!(in_scope, HashSet::from([by_scheme["HNSW"]]));
    for paper in &catalog.papers {
        assert_eq!(year_q.includes(paper), in_scope.contains(&paper.id));
    }
}

#[test]
fn synthetic_delta_sync_counts() {
    let mut catalog = synthetic_catalog();
    let titles = titles_of(&catalog);
    let mut index = EvidenceIndex::default();
    let first = index.sync(&catalog, &titles);
    assert_eq!(first.indexed, catalog.papers.len());
    let again = index.sync(&catalog, &titles);
    assert_eq!(
        (again.changed, again.removed),
        (0, 0),
        "unchanged sync must be a no-op"
    );

    catalog.papers[1].meta.title = "DiskANN Rebuilt Graph on SSD".to_owned();
    let changed = index.sync(&catalog, &titles_of(&catalog));
    assert_eq!((changed.changed, changed.removed), (1, 0));

    let dropped = catalog.papers.remove(3);
    let removed = index.sync(&catalog, &titles_of(&catalog));
    assert_eq!((removed.changed, removed.removed), (0, 1));
    let qlc = LibraryQuery {
        text: "QLC".to_owned(),
        retrieval: RetrievalMode::Reranked,
        ..Default::default()
    };
    assert!(!ids(&index.search(&qlc, None, 10)).contains(&dropped.id));
}

/// Deterministic 10k-paper smoke: explicit fixed seed, timings printed only.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize
    }
    fn pick<'a>(&mut self, pool: &'a [&'a str]) -> &'a str {
        pool[self.next() % pool.len()]
    }
}

#[test]
fn synthetic_10k_scale_smoke_reports_timings() {
    const WORDS: [&str; 28] = [
        "nearest",
        "neighbor",
        "graph",
        "search",
        "vector",
        "quantization",
        "disk",
        "index",
        "hybrid",
        "streaming",
        "approximate",
        "scalable",
        "hierarchical",
        "navigable",
        "small",
        "world",
        "binary",
        "codes",
        "dense",
        "retrieval",
        "subspace",
        "tree",
        "hashing",
        "locality",
        "sensitive",
        "gpu",
        "billion",
        "scale",
    ];
    const SURNAMES: [&str; 10] = [
        "Smith", "Garcia", "Kim", "Muller", "Rossi", "Chen", "Novak", "Ali", "Berg", "Costa",
    ];
    const TAGS: [&str; 8] = [
        "近邻图",
        "量化",
        "磁盘检索",
        "哈希检索",
        "稠密检索",
        "混合检索",
        "基准评测",
        "空间划分",
    ];
    let mut rng = Lcg(0x5eed_74);
    let mut catalog = Catalog::default();
    for i in 0..10_000 {
        let words: Vec<&str> = (0..5).map(|_| rng.pick(&WORDS)).collect();
        let scheme = format!("SYN{i:05}");
        let arxiv = if i % 23 == 0 {
            format!("{:04}.{:05}", 2000 + i % 24, i % 100_000)
        } else {
            String::new()
        };
        catalog.papers.push(synthetic_paper(
            &format!("{} for {}", words.join(" "), rng.pick(&WORDS)),
            &scheme,
            &format!("{} et al.", rng.pick(&SURNAMES)),
            &format!("{}", 1990 + i % 35),
            &arxiv,
            &[rng.pick(&TAGS), rng.pick(&TAGS)],
            i % 5 == 0,
        ));
    }
    let planted = synthetic_paper(
        "Planted Meridian Retrieval for Vector Search",
        "PLANTEDQM74",
        "Bench",
        "2024",
        "2401.07474",
        &["稠密检索"],
        true,
    );
    let planted_id = planted.id;
    catalog.papers.push(planted);

    let titles = titles_of(&catalog);
    let mut index = EvidenceIndex::default();
    let started = Instant::now();
    let stats = index.sync(&catalog, &titles);
    eprintln!(
        "10k cold sync: indexed={} changed={} removed={} in {:?}",
        stats.indexed,
        stats.changed,
        stats.removed,
        started.elapsed()
    );
    assert_eq!(index.scope(&LibraryQuery::default()).len(), 10_001);

    let probe = LibraryQuery {
        text: "PLANTEDQM74".to_owned(),
        retrieval: RetrievalMode::Reranked,
        ..Default::default()
    };
    assert_eq!(
        rank_of(&ids(&index.search(&probe, None, 10)), planted_id),
        Some(1)
    );

    let subset: HashSet<PaperId> = catalog.papers[..100].iter().map(|p| p.id).collect();
    let subset_query = LibraryQuery {
        text: "nearest neighbor search".to_owned(),
        retrieval: RetrievalMode::Hybrid,
        ..Default::default()
    };
    let subset_hits = ids(&index.search(&subset_query, Some(&subset), 50));
    assert!(!subset_hits.is_empty(), "subset search returned nothing");
    assert!(subset_hits.iter().all(|id| subset.contains(id)));

    // Warm repeated-query timings: reported, deliberately not asserted.
    for text in [
        "nearest neighbor graph search",
        "近邻图 磁盘检索",
        "vector quantization codes",
    ] {
        let q = LibraryQuery {
            text: text.to_owned(),
            retrieval: RetrievalMode::Reranked,
            ..Default::default()
        };
        for _ in 0..3 {
            index.search(&q, None, 10);
        }
        let mut durations: Vec<std::time::Duration> = (0..21)
            .map(|_| {
                let start = Instant::now();
                index.search(&q, None, 10);
                start.elapsed()
            })
            .collect();
        durations.sort();
        eprintln!(
            "10k warm {text:?}: nearest-rank p50={:?} p95={:?} (n=21 after 3 untimed warmups)",
            nearest_rank(&durations, 50),
            nearest_rank(&durations, 95)
        );
    }
}

// ------------------------------------------------------------ public A/B

/// Verified paired PDF for a report paper in the public fixture: the scanner
/// records `note.paired` but no digest, so existence on disk is the signal.
fn paired_pdf(
    catalog: &Catalog,
    paper: &Paper,
    vault: &std::path::Path,
) -> Option<std::path::PathBuf> {
    paper
        .reports
        .iter()
        .filter_map(|id| catalog.note(*id))
        .filter(|note| note.online)
        .find_map(|note| note.paired.as_ref().map(|rel| vault.join(rel.as_path())))
        .filter(|path| path.is_file())
}

/// One projection corpus for both systems: only title/scheme/authors/arXiv/
/// tags remain searchable; venue/doi/keys/notes/reports/versions cleared.
/// Facet carriers (year, tags, status, projects, folders) and the PDF
/// digest behind has_pdf are preserved.
fn projection_catalog(catalog: &Catalog, vault: &std::path::Path) -> Catalog {
    let mut out = Catalog::default();
    for paper in &catalog.papers {
        let pdf = paired_pdf(catalog, paper, vault);
        let mut projected = paper.clone();
        projected.note.clear();
        projected.reports.clear();
        projected.versions.clear();
        projected.meta.venue.clear();
        projected.meta.doi.clear();
        projected.meta.key.clear();
        projected.key.clear();
        projected.meta.sha = None;
        if let Some(path) = pdf {
            let sha = Revision::file(&path)
                .unwrap_or_else(|e| panic!("paired PDF {} unreadable: {e}", path.display()));
            let arxiv = projected.meta.arxiv.clone();
            projected.attach(sha, &arxiv, None);
        }
        out.papers.push(projected);
    }
    out
}

/// Digest over sorted scheme|title|authors|arXiv|tags|year|has_pdf rows.
fn corpus_digest(catalog: &Catalog) -> String {
    let mut rows: Vec<String> = catalog
        .papers
        .iter()
        .map(|p| {
            format!(
                "{}|{}|{}|{}|{}|{}|{}",
                p.meta.scheme_name,
                p.meta.title,
                p.meta.authors,
                p.meta.arxiv,
                p.tags.join(","),
                p.meta.year,
                p.meta.sha.is_some()
            )
        })
        .collect();
    rows.sort();
    Revision::of(rows.join("\n").as_bytes()).to_string()
}

/// Fingerprint of the static frozen qrels alone (independent of the corpus
/// and of every resolved PaperId).
fn qrels_fingerprint() -> String {
    let lines: Vec<String> = CASES
        .iter()
        .map(|c| {
            format!(
                "{}|{}|{}|{}|{}|{}|{}",
                c.id,
                c.query,
                c.relevant
                    .iter()
                    .map(|(scheme, grade)| format!("{scheme}:{grade}"))
                    .collect::<Vec<_>>()
                    .join(","),
                c.year,
                c.tag,
                c.has_pdf,
                c.exact
            )
        })
        .collect();
    Revision::of(lines.join("\n").as_bytes()).to_string()
}

/// Index exactly the projection fields as baseline documents:
/// title, authors, and metadata = scheme + arXiv + tags.
fn index_bench_fields(store: &Store, paper: &Paper) {
    let base = format!("paper:{}", paper.id);
    store
        .index(
            "evidence-bench",
            &format!("{base}:title"),
            &paper.meta.title,
        )
        .unwrap();
    store
        .index(
            "evidence-bench",
            &format!("{base}:authors"),
            &paper.meta.authors,
        )
        .unwrap();
    let metadata = [
        paper.meta.scheme_name.as_str(),
        paper.meta.arxiv.as_str(),
        &paper.tags.join(" "),
    ]
    .join(" ");
    store
        .index("evidence-bench", &format!("{base}:metadata"), &metadata)
        .unwrap();
}

fn bench_store(catalog: &Catalog, reversed: bool) -> (Store, tempfile::TempDir) {
    let dir = Builder::new()
        .prefix("rd-evidence-bench-")
        .tempdir()
        .unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut papers: Vec<&Paper> = catalog.papers.iter().collect();
    if reversed {
        papers.reverse();
    }
    for paper in papers {
        index_bench_fields(&store, paper);
    }
    (store, dir)
}

/// Genuine SQLite baseline (the shipped literal path): whole-literal
/// `Store::search`, then `Catalog::search_with_titles`, folded to at most
/// 100 unique papers — the same cap applied to the candidate rankings.
fn baseline_ranking(
    catalog: &Catalog,
    store: &Store,
    titles: &HashMap<PaperId, String>,
    case: &Case,
) -> Vec<PaperId> {
    let query = case_query(case, RetrievalMode::Literal);
    let indexed = store.search("evidence-bench", case.query, 4096).unwrap();
    let hits = catalog
        .search_with_titles(&query, &indexed, titles)
        .unwrap();
    let mut seen = HashSet::new();
    hits.into_iter()
        .map(|h| h.paper)
        .filter(|id| seen.insert(*id))
        .take(100)
        .collect()
}

#[test]
#[ignore = "held-out public A/B: set RD_PUBLIC_REVIEW to the public QA 知识库 folder and run with --ignored --nocapture"]
fn public_qa_ab_report() {
    let root = std::env::var("RD_PUBLIC_REVIEW").unwrap_or_else(|_| {
        panic!("RD_PUBLIC_REVIEW is not set; point it at the public QA folder containing 论文精读")
    });
    let vault = std::path::PathBuf::from(root);
    assert!(
        vault.is_dir(),
        "RD_PUBLIC_REVIEW is not a directory: {}",
        vault.display()
    );

    let mut inventory = scan(&vault).unwrap();
    let mut catalog = Catalog::default();
    catalog.reconcile(&mut inventory).unwrap();
    assert_eq!(
        catalog.papers.len(),
        32,
        "public QA corpus drift: expected the frozen 32 papers, found schemes {:?}",
        catalog
            .papers
            .iter()
            .map(|p| p.meta.scheme_name.clone())
            .collect::<Vec<_>>()
    );
    // Identical projection corpus for both systems (see module docs).
    // From here on `catalog` is shadowed: only the projection is measured.
    let catalog = projection_catalog(&catalog, &vault);
    let titles = titles_of(&catalog);
    eprintln!(
        "PUBLIC vault={} papers={} corpus_digest={} qrels_fingerprint={} cases={}",
        vault.display(),
        catalog.papers.len(),
        corpus_digest(&catalog),
        qrels_fingerprint(),
        CASES.len()
    );

    // Resolve frozen scheme identities; drift fails loudly, never retunes.
    let by_scheme: HashMap<String, PaperId> = catalog
        .papers
        .iter()
        .map(|p| (p.meta.scheme_name.trim().to_lowercase(), p.id))
        .collect();
    assert_eq!(
        by_scheme.len(),
        catalog.papers.len(),
        "duplicate scheme_name in corpus: identities would silently collide"
    );
    let mut missing: Vec<String> = Vec::new();
    let resolved: Vec<HashMap<PaperId, u8>> = CASES
        .iter()
        .map(|case| {
            case.relevant
                .iter()
                .filter_map(|(scheme, grade)| {
                    by_scheme
                        .get(&scheme.trim().to_lowercase())
                        .map(|id| (*id, *grade))
                        .or_else(|| {
                            missing.push(format!("{}: {scheme}", case.id));
                            None
                        })
                })
                .collect()
        })
        .collect();
    assert!(
        missing.is_empty(),
        "frozen qrel schemes missing from corpus: {missing:?}"
    );
    // Frozen premises: every labelled paper must satisfy its case facets
    // (year/tag/has_pdf drift then fails here instead of shifting results).
    for (case, rel) in CASES.iter().zip(&resolved) {
        let query = case_query(case, RetrievalMode::Hybrid);
        for id in rel.keys() {
            let paper = catalog.paper(*id).unwrap();
            assert!(
                query.includes(paper),
                "{}: scheme {} no longer satisfies the case facets",
                case.id,
                paper.meta.scheme_name
            );
        }
    }

    // Primary systems plus rebuilt systems synced/indexed in reversed paper
    // order, for rebuild determinism. Stores live outside the vault.
    let (store, _store_dir) = bench_store(&catalog, false);
    let (rebuilt_store, _rebuilt_store_dir) = bench_store(&catalog, true);
    let mut index = EvidenceIndex::default();
    let started = Instant::now();
    let stats = index.sync(&catalog, &titles);
    eprintln!(
        "public corpus: {} papers, cold sync indexed={} changed={} removed={} in {:?}",
        catalog.papers.len(),
        stats.indexed,
        stats.changed,
        stats.removed,
        started.elapsed()
    );
    let mut reversed_catalog = catalog.clone();
    reversed_catalog.papers.reverse();
    let mut rebuilt_index = EvidenceIndex::default();
    rebuilt_index.sync(&reversed_catalog, &titles);

    let (mut agg_exact, mut agg_facet, mut agg_para_en, mut agg_para_zh, mut agg_headline) = (
        Agg::default(),
        Agg::default(),
        Agg::default(),
        Agg::default(),
        Agg::default(),
    );
    let (mut neg_base, mut neg_hybrid, mut neg_reranked, mut neg_cases) = (0, 0, 0, 0);
    let mut exact_passed = 0;

    for (case, rel) in CASES.iter().zip(&resolved) {
        let stratum = stratum_of(case);
        let base = baseline_ranking(&catalog, &store, &titles, case);
        let hybrid_q = case_query(case, RetrievalMode::Hybrid);
        let rerank_q = case_query(case, RetrievalMode::Reranked);
        let hybrid = ids(&index.search(&hybrid_q, None, 100));
        let reranked = ids(&index.search(&rerank_q, None, 100));
        let scope_set: HashSet<PaperId> = index.scope(&rerank_q).into_iter().collect();

        // Rebuild determinism: fresh store/index synced in reversed paper
        // order must reproduce every ranking exactly (tie order included).
        assert_eq!(
            baseline_ranking(&catalog, &rebuilt_store, &titles, case),
            base,
            "{} base rebuilt",
            case.id
        );
        assert_eq!(
            ids(&rebuilt_index.search(&hybrid_q, None, 100)),
            hybrid,
            "{} hybrid rebuilt",
            case.id
        );
        assert_eq!(
            ids(&rebuilt_index.search(&rerank_q, None, 100)),
            reranked,
            "{} reranked rebuilt",
            case.id
        );
        // One entry per paper, folded at 100.
        for ranking in [&base, &hybrid, &reranked] {
            let unique: HashSet<PaperId> = ranking.iter().copied().collect();
            assert_eq!(unique.len(), ranking.len(), "{}: duplicate paper", case.id);
            assert!(ranking.len() <= 100, "{}: folded cap exceeded", case.id);
        }
        // Eligibility signals for every case: returned papers exist in the
        // projection, pass the case facets, and lie inside index.scope().
        for ranking in [&base, &hybrid, &reranked] {
            assert!(
                ranking
                    .iter()
                    .all(|id| catalog.paper(*id).is_some_and(|p| rerank_q.includes(p))),
                "{}: ineligible paper returned",
                case.id
            );
        }
        for ranking in [&hybrid, &reranked] {
            assert!(
                ranking.iter().all(|id| scope_set.contains(id)),
                "{}: paper outside scope() returned",
                case.id
            );
        }
        // Exact controls only: identifier queries must keep their paper first.
        // Exemption note: "reranked-first" cases do not assert the baseline
        // because the shipped literal path has no exact-scheme priority and
        // their baseline outcome depends on FTS tokenisation (the DiskANN
        // substring also matches FreshDiskANN; the hyphen in ANN-Benchmarks
        // is outside the frozen trigram phrase assumptions). "both-first"
        // cases additionally assert the baseline. Exact stratum is reported
        // separately and excluded from the paraphrase headline below.
        if !case.exact.is_empty() {
            // First listed relevant scheme is the exact target (never a
            // HashMap key: iteration order there is unspecified).
            let target = by_scheme[&case.relevant[0].0.trim().to_lowercase()];
            assert_eq!(
                rank_of(&reranked, target),
                Some(1),
                "{} reranked exact",
                case.id
            );
            if case.exact == "both-first" {
                assert_eq!(
                    rank_of(&base, target),
                    Some(1),
                    "{} baseline exact",
                    case.id
                );
            }
            exact_passed += 1;
        }

        if rel.is_empty() {
            neg_cases += 1;
            neg_base += base.len();
            neg_hybrid += hybrid.len();
            neg_reranked += reranked.len();
            eprintln!(
                "CASE {:24} {:10} NEGATIVE returned base={} hybrid={} reranked={} pool={}",
                case.id,
                stratum.label(),
                base.len(),
                hybrid.len(),
                reranked.len(),
                scope_set.len()
            );
            continue;
        }
        let (mb, mh, mr) = (
            metrics(&base, rel),
            metrics(&hybrid, rel),
            metrics(&reranked, rel),
        );
        match stratum {
            Stratum::Exact => agg_exact.add(&mb, &mh, &mr),
            Stratum::Facet => agg_facet.add(&mb, &mh, &mr),
            Stratum::ParaEn => {
                agg_para_en.add(&mb, &mh, &mr);
                agg_headline.add(&mb, &mh, &mr);
            }
            Stratum::ParaZh => {
                agg_para_zh.add(&mb, &mh, &mr);
                agg_headline.add(&mb, &mh, &mr);
            }
            Stratum::Negative => unreachable!("empty qrels handled above"),
        }
        eprintln!(
            "CASE {:24} {:16} nrel={} pool={} returned={}/{}/{} \
             base[p5={:.4} r10={:.4} mrr={:.4} ndcg={:.4}] \
             hybrid[p5={:.4} r10={:.4} mrr={:.4} ndcg={:.4} {}] \
             reranked[p5={:.4} r10={:.4} mrr={:.4} ndcg={:.4} {}] declines-h={} declines-r={}",
            case.id,
            stratum.label(),
            rel.len(),
            scope_set.len(),
            base.len(),
            hybrid.len(),
            reranked.len(),
            mb.p5,
            mb.r10,
            mb.mrr,
            mb.ndcg10,
            mh.p5,
            mh.r10,
            mh.mrr,
            mh.ndcg10,
            verdict(mh.ndcg10, mb.ndcg10),
            mr.p5,
            mr.r10,
            mr.mrr,
            mr.ndcg10,
            verdict(mr.ndcg10, mb.ndcg10),
            declines(&mh, &mb),
            declines(&mr, &mb),
        );
    }

    // Scope probe: an explicit allow-list must contain NSW and nothing else.
    let nsw = by_scheme["nsw"];
    let probe = LibraryQuery {
        text: "近邻图".to_owned(),
        area: SearchArea::Metadata,
        retrieval: RetrievalMode::Reranked,
        ..Default::default()
    };
    let allowed: HashSet<PaperId> = HashSet::from([nsw]);
    let probe_hits = ids(&index.search(&probe, Some(&allowed), 10));
    assert!(
        probe_hits.contains(&nsw),
        "allowed-scope probe returned nothing"
    );
    assert!(probe_hits.iter().all(|id| *id == nsw), "allowed-scope leak");

    // Headline: paraphrases only, judged-only. Exact controls, facet scope
    // checks and negatives are excluded from these means and W/T/L counts.
    print_agg("paraphrase-headline en+zh (judged-only)", &agg_headline);
    print_agg("paraphrase-en (judged-only)", &agg_para_en);
    print_agg("paraphrase-zh (judged-only)", &agg_para_zh);
    print_agg("exact-controls (excluded from headline)", &agg_exact);
    print_agg("facet-scope-checks (excluded from headline)", &agg_facet);
    eprintln!(
        "SUMMARY exact controls passed={exact_passed}/{} negatives={neg_cases} \
         false-positives base={neg_base} hybrid={neg_hybrid} reranked={neg_reranked}",
        agg_exact.scored
    );
}
