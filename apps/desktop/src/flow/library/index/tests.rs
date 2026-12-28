//! Filtered passage scale report: descriptive latency at 10,000 papers (opt-in).
//!
//! Run from the ResearchDesk root:
//! `RD_PASSAGE_SCALE=1 cargo test --locked -p research-desk filtered_passage_scale_report -- --ignored --nocapture`
//! (PowerShell: set `$env:RD_PASSAGE_SCALE = "1"` first.)
//!
//! This report asserts coverage facts only (non-empty in-scope hits, zero
//! facet leakage, real original-page snippets, stable hit counts). Latencies
//! are printed descriptively: no mode is claimed better and no timing
//! threshold is asserted. Realistic filtered queries are timed through the
//! actual `Service::results`, never the lower-level evidence index alone.

use super::*;
use crate::desk::Desk;
use rd_library::{Catalog, HitField, Paper, RetrievalMode, SearchArea, Version, page_key};
use rd_store::Table;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Exactly this many current papers are generated, reproducibly (fixed seed).
const SCALE_TOTAL: usize = 10_000;
/// Fixed SplitMix64 seed: paper ids, revisions, facets and bodies derive only
/// from this value and the paper index, so a rerun regenerates the same corpus.
const SCALE_SEED: u64 = 0x5244_3734_7465_7374;
/// The one exact phrase planted in relevant and out-of-scope trap page bodies.
const SCALE_PHRASE: &str = "vector graph recall";
const SCALE_PHRASE_TERMS: [&str; 3] = ["vector", "graph", "recall"];
/// Conjunctive facets every timed query carries. In-scope papers match all
/// three; near-miss distractors each fail exactly one.
const SCALE_TAG: &str = "scale-in-scope";
const SCALE_YEAR: &str = "2024";
const SCALE_VENUE: &str = "ScaleConf";
const SCALE_WARMUPS: usize = 3;
/// Timed calls per (mode, query shape). The specification permits dropping
/// to 11 if a future corpus makes 21 impractical; 21 is used here because
/// nearest-rank p95 needs the larger sample to be meaningful.
const SCALE_TIMED: usize = 21;

const SCALE_FILLER: [&str; 44] = [
    "index", "search", "data", "system", "paper", "study", "method", "result", "measured",
    "workload", "latency", "throughput", "cluster", "partition", "storage", "cache", "query",
    "document", "collection", "answer", "value", "range", "table", "section", "appendix",
    "figure", "budget", "limit", "window", "scan", "order", "group", "level", "layer", "node",
    "edge", "path", "root", "leaf", "branch", "stream", "block", "chunk", "buffer",
];
const SCALE_TITLE_ADJ: [&str; 8] = [
    "fast", "robust", "scalable", "adaptive", "exact", "approximate", "distributed", "compact",
];
const SCALE_TITLE_NOUN: [&str; 8] = [
    "index", "search", "storage", "ranking", "partition", "cluster", "cache", "lookup",
];
const SCALE_SURNAMES: [&str; 8] = [
    "Author", "Builder", "Carter", "Dahl", "Eng", "Ferrer", "Gomez", "Hale",
];

/// SplitMix64: tiny deterministic PRNG, no extra dependency for a fixture.
struct ScaleRng(u64);

impl ScaleRng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        ((self.next_u64() >> 11) % (bound as u64)) as usize
    }

    fn pick(&mut self, words: &'static [&'static str]) -> &'static str {
        words[self.below(words.len())]
    }

    fn filler(&mut self, words: usize) -> String {
        (0..words)
            .map(|_| self.pick(&SCALE_FILLER))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Expected-membership sets derived while generating, used only for assertions.
struct ScaleSets {
    in_scope: HashSet<PaperId>,
    relevant_in_scope: HashSet<PaperId>,
    phrase_out_scope: HashSet<PaperId>,
    sha_by_paper: HashMap<PaperId, Revision>,
}

fn scale_mode_label(mode: RetrievalMode) -> &'static str {
    match mode {
        RetrievalMode::Literal => "literal",
        RetrievalMode::Hybrid => "hybrid",
        RetrievalMode::Reranked => "reranked",
    }
}

fn scale_area_label(area: SearchArea) -> &'static str {
    match area {
        SearchArea::All => "all",
        SearchArea::Original => "original",
        SearchArea::Metadata => "metadata",
        SearchArea::Notes => "notes",
        SearchArea::Translation => "translation",
    }
}

/// Nearest-rank percentile over already-sorted durations, in milliseconds.
fn scale_nearest_rank_ms(sorted: &[Duration], percentile: f64) -> f64 {
    assert!(!sorted.is_empty(), "percentile of an empty sample");
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    let rank = rank.clamp(1, sorted.len());
    sorted[rank - 1].as_secs_f64() * 1000.0
}

/// The exact same realistic filtered query for every retrieval mode.
fn scale_query(area: SearchArea, mode: RetrievalMode) -> LibraryQuery {
    LibraryQuery {
        text: SCALE_PHRASE.into(),
        area,
        retrieval: mode,
        tag: SCALE_TAG.into(),
        year: SCALE_YEAR.into(),
        venue: SCALE_VENUE.into(),
        ..Default::default()
    }
}

/// Invoke the actual service entry point, not the evidence index alone.
fn scale_call(service: &Service, query: &LibraryQuery) -> Result<Results> {
    let Event::Results(results) = service.results(query.clone())? else {
        panic!("missing search results");
    };
    Ok(results)
}

/// (returned, relevant_in_top10, leakage) after the coverage assertions.
/// Runs after the timed interval, so checking never inflates latencies.
fn scale_check(
    label: &str,
    results: &Results,
    area: SearchArea,
    sets: &ScaleSets,
) -> (usize, usize, usize) {
    let leakage = results
        .hits
        .iter()
        .filter(|hit| !sets.in_scope.contains(&hit.paper))
        .count();
    assert_eq!(
        leakage, 0,
        "{label}: {} hit(s) leaked outside the tag/year/venue filter",
        leakage
    );
    assert!(
        !results.hits.is_empty(),
        "{label}: expected non-empty hits inside the filtered subset"
    );
    let top10_relevant = results
        .hits
        .iter()
        .take(10)
        .filter(|hit| sets.relevant_in_scope.contains(&hit.paper))
        .count();
    assert!(
        top10_relevant >= 1,
        "{label}: no planted relevant paper in the ranked top 10"
    );
    if area == SearchArea::Original {
        let mut any_full_phrase_snippet = false;
        for hit in &results.hits {
            assert_eq!(
                hit.field,
                HitField::Original,
                "{label}: original-only query returned a non-original hit"
            );
            let expected_sha = sets.sha_by_paper[&hit.paper];
            assert_eq!(
                hit.page,
                Some((expected_sha, 1)),
                "{label}: original hit is not pinned to the generated page 1"
            );
            let snippet = hit.snippet.to_lowercase();
            assert!(
                SCALE_PHRASE_TERMS.iter().any(|&term| snippet.contains(term)),
                "{label}: original page snippet carries no query term: {:?}",
                hit.snippet
            );
            if SCALE_PHRASE_TERMS.iter().all(|&term| snippet.contains(term)) {
                any_full_phrase_snippet = true;
            }
        }
        assert!(
            any_full_phrase_snippet,
            "{label}: no returned original snippet contains the full planted phrase"
        );
    }
    (results.hits.len(), top10_relevant, leakage)
}

/// Generate exactly `SCALE_TOTAL` papers and one scoped original page body
/// each. In-scope papers are every tenth paper (exactly 1,000); about half of
/// them are relevant. Out-of-scope near-miss distractors each fail exactly
/// one facet, and about a fifth of out-of-scope bodies plant the query phrase
/// as a leakage trap. No paper, body or facet depends on wall-clock or I/O.
fn scale_generate() -> Result<(Vec<Paper>, Vec<String>, ScaleSets)> {
    let mut rng = ScaleRng(SCALE_SEED);
    let mut papers = Vec::with_capacity(SCALE_TOTAL);
    let mut bodies = Vec::with_capacity(SCALE_TOTAL);
    let mut sets = ScaleSets {
        in_scope: HashSet::new(),
        relevant_in_scope: HashSet::new(),
        phrase_out_scope: HashSet::new(),
        sha_by_paper: HashMap::new(),
    };
    for i in 0..SCALE_TOTAL {
        let id: PaperId = format!("00000000-0000-4000-8000-{i:012x}").parse()?;
        let sha = Revision::of(format!("rd74-passage-scale-paper-{i}").as_bytes());
        let in_scope = i % 10 == 0;
        let relevant = in_scope && rng.below(2) == 0;
        let trap = !in_scope && rng.below(5) == 0;
        let (tag, year, venue): (&str, String, &str) = if in_scope {
            (SCALE_TAG, SCALE_YEAR.into(), SCALE_VENUE)
        } else {
            match i % 10 {
                // Near-miss distractors: each satisfies two facets, fails one.
                3 => (SCALE_TAG, "2019".into(), SCALE_VENUE),
                5 => (SCALE_TAG, SCALE_YEAR.into(), "OtherConf"),
                7 => ("scale-other", SCALE_YEAR.into(), SCALE_VENUE),
                _ => (
                    "scale-other",
                    ["2018", "2020", "2022", "2023"][rng.below(4)].into(),
                    ["OtherConf", "MiniConf", "OldSymp"][rng.below(3)],
                ),
            }
        };
        let mut paper = Paper::default();
        paper.id = id;
        paper.key = format!("scale{i:05}");
        paper.meta.key.clone_from(&paper.key);
        paper.meta.title = format!(
            "{} {} study {i}",
            rng.pick(&SCALE_TITLE_ADJ),
            rng.pick(&SCALE_TITLE_NOUN)
        );
        paper.meta.authors = format!(
            "{}. {} and {}. {}",
            ['A', 'B', 'C', 'D'][rng.below(4)],
            rng.pick(&SCALE_SURNAMES),
            ['E', 'F', 'G', 'H'][rng.below(4)],
            rng.pick(&SCALE_SURNAMES)
        );
        paper.meta.scheme_name = format!("ScaleScheme{i}");
        paper.meta.year = year;
        paper.meta.venue = venue.into();
        paper.tags = vec![tag.into()];
        paper.attach(sha, "", None);
        let body = if relevant || trap {
            format!(
                "{} The method improves {} under the measured workload. {}",
                rng.filler(48),
                SCALE_PHRASE,
                rng.filler(24)
            )
        } else if in_scope {
            // In-scope distractor: query terms present, planted phrase absent.
            format!(
                "{} The vector representation and graph traversal are described without a measured gain. {}",
                rng.filler(48),
                rng.filler(24)
            )
        } else {
            format!("{} {}", rng.filler(48), rng.filler(24))
        };
        if in_scope {
            sets.in_scope.insert(id);
            if relevant {
                sets.relevant_in_scope.insert(id);
            }
        } else if trap {
            sets.phrase_out_scope.insert(id);
        }
        sets.sha_by_paper.insert(id, sha);
        papers.push(paper);
        bodies.push(body);
    }
    Ok((papers, bodies, sets))
}

#[tokio::test]
#[ignore = "filtered passage scale report (10,000 papers): opt-in via RD_PASSAGE_SCALE=1"]
async fn filtered_passage_scale_report() -> Result<()> {
    assert!(
        matches!(std::env::var("RD_PASSAGE_SCALE").as_deref(), Ok("1")),
        "opt-in only: set RD_PASSAGE_SCALE=1 and run with --ignored --nocapture"
    );
    let root = tempfile::Builder::new()
        .prefix("rd-passage-scale-")
        .tempdir()?;
    let store = rd_store::Store::open(&root.path().join("应用数据"))?;
    let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
    let project = desk.add_project("规模课题".into());
    desk.change_project(project);
    let mut service = Service::new(Binding::new(&desk), || {});

    // Fixture generation is reported separately from cold indexing; neither
    // desk/service construction (startup) nor generation is in query timings.
    let generation_started = Instant::now();
    let (papers, bodies, sets) = scale_generate()?;
    let generation_ms = generation_started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(papers.len(), SCALE_TOTAL, "exactly 10,000 current papers");
    assert_eq!(bodies.len(), SCALE_TOTAL, "one scoped original page body each");
    assert_eq!(sets.in_scope.len(), 1_000, "every tenth paper is in scope");
    assert!(
        !sets.relevant_in_scope.is_empty(),
        "planted relevant in-scope papers missing"
    );
    assert!(
        !sets.phrase_out_scope.is_empty(),
        "planted out-of-scope phrase traps missing"
    );

    // One efficient batched projection: catalog rows, versions, metadata
    // fields and the single original page body per paper land in a single
    // transaction, mirroring `persist` plus `index_page` without per-paper
    // round trips. No live PDF or vault file is needed by `Service::results`.
    let projection_started = Instant::now();
    let mut batch = rd_store::Batch::default();
    for (paper, body) in papers.iter().zip(&bodies) {
        for version in &paper.versions {
            batch.put(
                Table::PaperVersion,
                &service.db.workspace,
                &format!("{}:{}", paper.id, version.sha),
                &(paper.id, version),
            )?;
        }
        batch.put(
            Table::Paper,
            &service.db.workspace,
            &paper.id.to_string(),
            paper,
        )?;
        for (name, value) in paper.index_fields() {
            batch.index(
                &service.db.search_scope,
                format!("paper:{}:{name}", paper.id),
                value,
            );
        }
        let sha = sets.sha_by_paper[&paper.id];
        batch.index(
            &service.db.search_scope,
            page_key(sha, 1, false),
            body.clone(),
        );
    }
    service.db.store.put_batch(batch)?;

    // Bind the catalog exactly as `scan` does: paper rows round-trip through
    // the store (`versions` is serde-skipped on `Paper`), then the
    // `Table::PaperVersion` rows written above merge back in, and `files`
    // gains only archived objects that actually exist (none here). Hybrid
    // page hits additionally require `meta.sha` to be that bound version and
    // its owner to be unambiguous, so asserting that intersection and the
    // one-owner-per-sha invariant here makes the snippet checks below
    // validate the production binding instead of in-memory fixture state.
    // Startup-only `scan` work `results` never reads (per-paper re-persist,
    // snapshot relations, bibtex rendering) is still skipped. The first
    // evidence-index sync is cold indexing too, timed separately below.
    let mut binaries: HashMap<PaperId, Vec<Version>> = HashMap::new();
    for (id, version) in service
        .db
        .store
        .list::<(PaperId, Version)>(Table::PaperVersion, &service.db.workspace)?
    {
        binaries.entry(id).or_default().push(version);
    }
    let mut bound_papers: Vec<Paper> =
        service.db.store.list::<Paper>(Table::Paper, &service.db.workspace)?;
    for paper in &mut bound_papers {
        paper.versions = binaries.remove(&paper.id).unwrap_or_default();
    }
    assert_eq!(bound_papers.len(), SCALE_TOTAL, "exactly 10,000 bound papers");
    assert!(binaries.is_empty(), "version rows without a paper row");
    let mut seen_sha: HashSet<Revision> = HashSet::new();
    for paper in &bound_papers {
        assert_eq!(
            paper.versions.len(),
            1,
            "one bound version per generated paper"
        );
        let version = &paper.versions[0];
        assert_eq!(
            paper.meta.sha,
            Some(version.sha),
            "current sha must be selected from versions"
        );
        assert!(
            seen_sha.insert(version.sha),
            "version sha owned by more than one paper"
        );
        assert_eq!(sets.sha_by_paper[&paper.id], version.sha);
        let archived = service.db.store.object_path(version.sha);
        if archived.is_file() {
            service.files.insert(version.sha, archived);
        }
    }
    assert_eq!(seen_sha.len(), SCALE_TOTAL);
    for sha in service.files.keys() {
        assert!(seen_sha.contains(sha), "files map holds an unbound version");
    }
    service.book = Arc::new(Catalog {
        papers: bound_papers,
        notes: Vec::new(),
    });
    assert_eq!(service.book.papers.len(), SCALE_TOTAL);
    let cold_projection_ms = projection_started.elapsed().as_secs_f64() * 1000.0;
    let sync_started = Instant::now();
    service.ensure_evidence();
    let cold_evidence_sync_ms = sync_started.elapsed().as_secs_f64() * 1000.0;

    let shapes: [(SearchArea, &str); 2] = [
        (SearchArea::All, "all"),
        (SearchArea::Original, "original"),
    ];
    let modes: [RetrievalMode; 3] = [
        RetrievalMode::Literal,
        RetrievalMode::Hybrid,
        RetrievalMode::Reranked,
    ];
    println!(
        "scale-report papers={} in_scope={} relevant_in_scope={} phrase_out_scope={} \
         page_bodies_per_paper=1 generation_ms={:.3} cold_projection_ms={:.3} \
         cold_evidence_sync_ms={:.3}",
        SCALE_TOTAL,
        sets.in_scope.len(),
        sets.relevant_in_scope.len(),
        sets.phrase_out_scope.len(),
        generation_ms,
        cold_projection_ms,
        cold_evidence_sync_ms,
    );
    println!("scale-report descriptive only: no mode is claimed better; no timing threshold is asserted");

    // Warmups, modes rotated round-robin per round, also fix the expected
    // hit count every timed call must reproduce.
    let mut baseline: [[usize; 3]; 2] = [[0; 3]; 2];
    for round in 0..SCALE_WARMUPS {
        for (shape_index, &(area, _)) in shapes.iter().enumerate() {
            for mode_slot in 0..modes.len() {
                let mode_index = (mode_slot + round) % modes.len();
                let mode = modes[mode_index];
                let label = format!(
                    "{}:{}",
                    scale_area_label(area),
                    scale_mode_label(mode)
                );
                let results = scale_call(&service, &scale_query(area, mode))?;
                let (returned, _, _) = scale_check(&label, &results, area, &sets);
                baseline[shape_index][mode_index] = returned;
            }
        }
    }

    // Timed calls: modes rotate round-robin across repetitions so ordering
    // effects are spread across modes instead of favouring the first mode.
    let mut durations: [[Vec<Duration>; 3]; 2] =
        std::array::from_fn(|_| std::array::from_fn(|_| Vec::new()));
    let mut first_metrics: [[Option<(usize, usize, usize)>; 3]; 2] =
        std::array::from_fn(|_| std::array::from_fn(|_| None));
    for rep in 0..SCALE_TIMED {
        for (shape_index, &(area, _)) in shapes.iter().enumerate() {
            for mode_slot in 0..modes.len() {
                let mode_index = (mode_slot + rep) % modes.len();
                let mode = modes[mode_index];
                let label = format!(
                    "{}:{}",
                    scale_area_label(area),
                    scale_mode_label(mode)
                );
                let started = Instant::now();
                let results = scale_call(&service, &scale_query(area, mode))?;
                let elapsed = started.elapsed();
                let metrics = scale_check(&label, &results, area, &sets);
                assert_eq!(
                    metrics.0,
                    baseline[shape_index][mode_index],
                    "{label}: hit count drifted from the warmup baseline"
                );
                durations[shape_index][mode_index].push(elapsed);
                if rep == 0 {
                    first_metrics[shape_index][mode_index] = Some(metrics);
                }
            }
        }
    }

    for (shape_index, &(_, area_label)) in shapes.iter().enumerate() {
        for (mode_index, mode) in modes.iter().enumerate() {
            let mut sorted = durations[shape_index][mode_index].clone();
            assert_eq!(
                sorted.len(),
                SCALE_TIMED,
                "timed sample count for {}:{}",
                area_label,
                scale_mode_label(*mode)
            );
            sorted.sort_unstable();
            let (returned, top10_relevant, leakage) =
                first_metrics[shape_index][mode_index].expect("first timed call metrics");
            println!(
                "scale-report area={area_label} mode={} text={:?} \
                 tag={} year={} venue={} n={} \
                 p50_ms={:.3} p95_ms={:.3} returned={returned} \
                 top10_relevant={top10_relevant}/10 leakage={leakage}",
                scale_mode_label(*mode),
                SCALE_PHRASE,
                SCALE_TAG,
                SCALE_YEAR,
                SCALE_VENUE,
                sorted.len(),
                scale_nearest_rank_ms(&sorted, 0.50),
                scale_nearest_rank_ms(&sorted, 0.95),
            );
        }
    }
    Ok(())
}
