//! Public-fixture holdout report over the shipped `Service::results` (opt-in).
//!
//! Run from the ResearchDesk root with the public fixture vault named by
//! `RD_PUBLIC_REVIEW` (existing absolute directory, used read-only):
//! `cargo test --locked -p research-desk public_service_holdout_report -- --ignored --nocapture --test-threads=1`
//!
//! The vault is loaded exactly as after a normal scan (`bind_vault` +
//! `Command::Refresh` on a throwaway store), so all 32 public papers and
//! their indexed metadata are the corpus. Every frozen question in
//! `labels::HOLDOUT` is issued through the actual `Service::results` with
//! `SearchArea::Metadata` under one identical user scope for all three
//! retrieval modes; only `retrieval` differs. Returned hits are deduplicated
//! by paper, preserving first-occurrence order, and graded on the first 10
//! papers. Relevance is binary and judged-only: a paper is relevant iff its
//! exact `scheme_name` appears in the question's label list.
//!
//! Reported per mode: unweighted macro P@5, R@10, MRR and nDCG@10 over the
//! positive (non-empty-answer) questions, plus, over the empty-answer
//! questions, how many queries returned anything and the total false-positive
//! hits. Also reported: win/tie/loss of each non-literal mode's nDCG@10
//! against Literal over the positive questions. These are descriptive
//! counts only — no improvement is asserted. Assertions cover corpus
//! identity completeness, in-corpus eligibility of labels and hits, the
//! exact paper count, and stable frozen ordering and scope (identical
//! repeated rankings, identical query scope across modes).

mod labels;

use super::*;
use crate::desk::Desk;
use rd_library::{Hit, Paper, RetrievalMode, SearchArea};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Exactly this many papers the public fixture loads after a normal scan.
const HOLDOUT_PAPERS: usize = 32;

const HOLDOUT_MODES: [RetrievalMode; 3] = [
    RetrievalMode::Literal,
    RetrievalMode::Hybrid,
    RetrievalMode::Reranked,
];

fn holdout_mode_label(mode: RetrievalMode) -> &'static str {
    match mode {
        RetrievalMode::Literal => "literal",
        RetrievalMode::Hybrid => "hybrid",
        RetrievalMode::Reranked => "reranked",
    }
}

/// One frozen LibraryQuery template per question: unrestricted user scope,
/// Metadata area. Modes clone it and change only `retrieval`.
fn holdout_query(text: &str, mode: RetrievalMode) -> LibraryQuery {
    LibraryQuery {
        text: text.to_owned(),
        area: SearchArea::Metadata,
        retrieval: mode,
        ..Default::default()
    }
}

/// Invoke the actual service entry point, not the evidence index alone.
fn holdout_call(service: &Service, query: &LibraryQuery) -> Result<Results> {
    let Event::Results(results) = service.results(query.clone())? else {
        panic!("missing search results");
    };
    Ok(results)
}

/// Ordered unique paper ids: first occurrence wins, hit order preserved.
fn holdout_dedup(hits: &[Hit]) -> Vec<PaperId> {
    let mut seen: HashSet<PaperId> = HashSet::new();
    let mut ordered = Vec::new();
    for hit in hits {
        if seen.insert(hit.paper) {
            ordered.push(hit.paper);
        }
    }
    ordered
}

/// Repeatable fixture identity: SHA-256 (as `Revision`) over the indexed
/// metadata fields of every paper sorted by paper id, followed by the
/// frozen HOLDOUT entries in declaration order.
fn holdout_fixture_hash(papers: &[Paper]) -> Revision {
    let mut sorted: Vec<&Paper> = papers.iter().collect();
    sorted.sort_by_key(|paper| paper.id.to_string());
    let mut bytes: Vec<u8> = Vec::new();
    for paper in sorted {
        bytes.extend_from_slice(paper.id.to_string().as_bytes());
        bytes.push(0);
        for (name, value) in paper.index_fields() {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'=');
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(b'\n');
        }
        bytes.push(b'\n');
    }
    for (id, text, relevant) in labels::HOLDOUT {
        bytes.extend_from_slice(id.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(relevant.join("\u{1f}").as_bytes());
        bytes.push(0);
    }
    Revision::of(&bytes)
}

#[derive(Default)]
struct HoldoutModeScore {
    p_at_5_sum: f64,
    r_at_10_sum: f64,
    mrr_sum: f64,
    ndcg_10_sum: f64,
    /// nDCG@10 per positive question, in frozen HOLDOUT order (W/T/L rows).
    ndcg_10: Vec<f64>,
    empty_nonempty_queries: usize,
    empty_false_positive_hits: usize,
}

#[tokio::test]
#[ignore = "public holdout report: set RD_PUBLIC_REVIEW to the public fixture vault and run with --ignored --nocapture"]
async fn public_service_holdout_report() -> Result<()> {
    let raw = std::env::var("RD_PUBLIC_REVIEW")
        .expect("RD_PUBLIC_REVIEW must name the public fixture vault");
    let vault = PathBuf::from(raw);
    assert!(
        vault.is_absolute() && vault.is_dir(),
        "RD_PUBLIC_REVIEW must be an existing absolute directory"
    );

    // Normal loading only: throwaway store, bind the vault read-only, one
    // Refresh scan, which also persists the indexed metadata fields and
    // syncs the evidence index. No fixture file is modified.
    let root = tempfile::Builder::new()
        .prefix("rd-public-holdout-")
        .tempdir()?;
    let store = rd_store::Store::open(&root.path().join("app-data"))?;
    let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
    desk.bind_vault(&vault)?;
    let mut service = Service::new(Binding::new(&desk), || {});
    let Some(Event::Snapshot(_snapshot)) = service.apply(Command::Refresh)? else {
        panic!("missing snapshot after scan");
    };

    let papers = service.book.papers.clone();
    assert_eq!(
        papers.len(),
        HOLDOUT_PAPERS,
        "public fixture must load exactly {HOLDOUT_PAPERS} papers after scan"
    );
    let mut corpus_ids: HashSet<PaperId> = HashSet::new();
    let mut scheme_to_ids: HashMap<&str, Vec<PaperId>> = HashMap::new();
    for paper in &papers {
        assert!(corpus_ids.insert(paper.id), "duplicate paper id in corpus");
        scheme_to_ids
            .entry(paper.meta.scheme_name.as_str())
            .or_default()
            .push(paper.id);
    }

    assert!(!labels::HOLDOUT.is_empty(), "HOLDOUT must not be empty");
    let fixture_hash = holdout_fixture_hash(&papers);

    let mut seen_question_ids: HashSet<&str> = HashSet::new();
    let mut positive_questions = 0usize;
    let mut scores: [HoldoutModeScore; 3] = Default::default();

    for &(question_id, text, relevant_names) in labels::HOLDOUT {
        assert!(
            seen_question_ids.insert(question_id),
            "duplicate HOLDOUT question id {question_id}"
        );
        // Identity completeness: every judged name resolves in-corpus.
        let mut relevant_ids: HashSet<PaperId> = HashSet::new();
        for name in relevant_names {
            let ids = scheme_to_ids.get(name).unwrap_or_else(|| {
                panic!("HOLDOUT {question_id}: relevant scheme_name {name:?} is not in the corpus")
            });
            assert!(
                !ids.is_empty(),
                "HOLDOUT {question_id}: relevant scheme_name {name:?} resolved to no paper"
            );
            relevant_ids.extend(ids.iter().copied());
        }
        assert!(
            relevant_ids.iter().all(|id| corpus_ids.contains(id)),
            "HOLDOUT {question_id}: relevant paper outside the corpus"
        );
        let positive = !relevant_ids.is_empty();
        if positive {
            positive_questions += 1;
        }

        // Stable frozen scope: one template per question, modes differ
        // only in `retrieval`; the service must echo the sent scope.
        let templates: [LibraryQuery; 3] = HOLDOUT_MODES.map(|mode| holdout_query(text, mode));
        for (slot, query) in templates.iter().enumerate() {
            assert_eq!(query.area, SearchArea::Metadata, "holdout area must stay Metadata");
            assert_eq!(query.text, text, "holdout text drifted between modes");
            assert!(query.project.is_none() && query.status.is_none(), "holdout user scope must stay unrestricted");
            assert!(
                query.year.is_empty()
                    && query.venue.is_empty()
                    && query.tag.is_empty()
                    && query.folder.is_empty()
                    && !query.has_pdf
                    && query.constellation.is_none(),
                "holdout facets must stay empty for every mode"
            );
            if slot > 0 {
                let first = &templates[0];
                assert_eq!(query.text, first.text, "holdout text differs across modes");
                assert_eq!(query.area, first.area, "holdout area differs across modes");
                assert_eq!(query.project, first.project, "holdout project differs across modes");
                assert_eq!(query.status, first.status, "holdout status differs across modes");
                assert_eq!(query.year, first.year, "holdout year differs across modes");
                assert_eq!(query.venue, first.venue, "holdout venue differs across modes");
                assert_eq!(query.tag, first.tag, "holdout tag differs across modes");
                assert_eq!(query.folder, first.folder, "holdout folder differs across modes");
                assert_eq!(query.has_pdf, first.has_pdf, "holdout has_pdf differs across modes");
                assert_eq!(query.constellation, first.constellation, "holdout constellation differs across modes");
                assert_eq!(query.order, first.order, "holdout order differs across modes");
                assert_eq!(query.reverse, first.reverse, "holdout reverse differs across modes");
            }
        }

        for (mode_index, mode) in HOLDOUT_MODES.iter().enumerate() {
            let query = &templates[mode_index];
            let first = holdout_call(&service, query)?;
            assert_eq!(&first.query, query, "service must echo the frozen query scope");
            // Frozen ordering: a repeat call reproduces the ranking exactly.
            let repeat = holdout_call(&service, query)?;
            assert_eq!(&repeat.query, query, "service must echo the frozen query scope on repeat");
            let ranked = holdout_dedup(&first.hits);
            assert_eq!(
                ranked,
                holdout_dedup(&repeat.hits),
                "holdout ranking for {question_id} ({}) is not stable across repeats",
                holdout_mode_label(*mode)
            );
            for id in &ranked {
                assert!(
                    corpus_ids.contains(id),
                    "holdout hit outside the corpus for {question_id}"
                );
            }

            let score = &mut scores[mode_index];
            if positive {
                let top10 = &ranked[..ranked.len().min(10)];
                let hits_at_5 = top10[..top10.len().min(5)]
                    .iter()
                    .filter(|id| relevant_ids.contains(id))
                    .count();
                let hits_at_10 = top10
                    .iter()
                    .filter(|id| relevant_ids.contains(id))
                    .count();
                score.p_at_5_sum += hits_at_5 as f64 / 5.0;
                score.r_at_10_sum += hits_at_10 as f64 / relevant_ids.len() as f64;
                if let Some(rank) = top10.iter().position(|id| relevant_ids.contains(id)) {
                    score.mrr_sum += 1.0 / (rank as f64 + 1.0);
                }
                let dcg: f64 = top10
                    .iter()
                    .enumerate()
                    .filter(|(_, id)| relevant_ids.contains(id))
                    .map(|(index, _)| 1.0 / ((index as f64 + 2.0).log2()))
                    .sum();
                let ideal = relevant_ids.len().min(10);
                let idcg: f64 = (1..=ideal)
                    .map(|rank| 1.0 / ((rank as f64 + 1.0).log2()))
                    .sum();
                let ndcg = if idcg > 0.0 { dcg / idcg } else { 0.0 };
                score.ndcg_10_sum += ndcg;
                score.ndcg_10.push(ndcg);
            } else {
                if !ranked.is_empty() {
                    score.empty_nonempty_queries += 1;
                }
                score.empty_false_positive_hits += ranked.len();
            }
        }
    }

    assert!(positive_questions > 0, "HOLDOUT must contain positive questions");
    let negative_questions = labels::HOLDOUT.len() - positive_questions;
    let judged = positive_questions as f64;

    println!(
        "holdout fixture_hash={fixture_hash} papers={} questions={} positives={} negatives={} area=metadata",
        papers.len(),
        labels::HOLDOUT.len(),
        positive_questions,
        negative_questions
    );
    println!("holdout descriptive only: no mode is claimed better; no improvement is asserted");
    for (mode_index, mode) in HOLDOUT_MODES.iter().enumerate() {
        let score = &scores[mode_index];
        assert_eq!(
            score.ndcg_10.len(),
            positive_questions,
            "nDCG row count mismatch for {}",
            holdout_mode_label(*mode)
        );
        println!(
            "holdout mode={} macro_p_at_5={:.4} macro_r_at_10={:.4} macro_mrr={:.4} \
             macro_ndcg_at_10={:.4} judged={} empty_nonempty_queries={} empty_false_positive_hits={}",
            holdout_mode_label(*mode),
            score.p_at_5_sum / judged,
            score.r_at_10_sum / judged,
            score.mrr_sum / judged,
            score.ndcg_10_sum / judged,
            positive_questions,
            score.empty_nonempty_queries,
            score.empty_false_positive_hits,
        );
    }
    // Win/tie/loss per nDCG@10 against Literal, positive questions only.
    // Counts are reported as-is; ties are exact equality of identically
    // computed binary nDCG values.
    for (mode_index, mode) in HOLDOUT_MODES.iter().enumerate().skip(1) {
        let (mut wins, mut ties, mut losses) = (0usize, 0usize, 0usize);
        for (candidate, literal) in scores[mode_index]
            .ndcg_10
            .iter()
            .zip(scores[0].ndcg_10.iter())
        {
            if candidate > literal {
                wins += 1;
            } else if candidate < literal {
                losses += 1;
            } else {
                ties += 1;
            }
        }
        println!(
            "holdout wtl mode={} vs=literal wins={wins} ties={ties} losses={losses}",
            holdout_mode_label(*mode)
        );
    }
    Ok(())
}
