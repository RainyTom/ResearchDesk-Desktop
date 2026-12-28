//! Opt-in judged retrieval diagnostic over the six authorized public PDFs.
//!
//! Fixed labels come from `native_questions`. This report measures only this
//! retrieval path; it is not a survey proof and compares against no other
//! method. Page text is never printed: only ids, stems, pages and ranks.

use super::super::{indexed, Document};
use super::native_questions::LABELS;
use rd_core::{DeskError, PaperId, Result, Revision, Source, WorkspaceId};
use rd_reader::PdfWorker;
use std::collections::HashMap;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// The only files this diagnostic may open, by stem.
const FILES: [&str; 6] = ["HNSW", "ACORN", "NSG", "SPANN", "Faiss", "ANN-Benchmarks"];

struct CorpusDoc {
    stem: &'static str,
    id: PaperId,
    path: PathBuf,
    sha: Revision,
    pages: u32,
    indexed_pages: usize,
}

fn stem_key(stem: &str) -> String {
    let lowered = stem.trim().to_ascii_lowercase();
    lowered.strip_suffix(".pdf").unwrap_or(&lowered).to_string()
}

#[test]
#[ignore = "Opt-in: set RD_NATIVE_EVIDENCE to the folder holding the six authorized PDFs"]
fn public_native_evidence_report() -> Result<()> {
    let folder = PathBuf::from(
        std::env::var_os("RD_NATIVE_EVIDENCE")
            .expect("RD_NATIVE_EVIDENCE must name the six-PDF folder"),
    );
    assert!(
        folder.is_absolute(),
        "RD_NATIVE_EVIDENCE must be an absolute path"
    );
    assert!(
        !LABELS.is_empty(),
        "native_questions::LABELS must not be empty"
    );

    let worker = PdfWorker::new()?;
    let dir = tempfile::Builder::new()
        .prefix("rd-native-evidence-")
        .tempdir()?;
    let store = rd_store::Store::open(&dir.path().join("data"))?;
    let workspace = WorkspaceId::new();
    let scope = super::super::super::search_scope(&format!("{workspace}/library"));

    // Index every actual page of exactly the six authorized files, once, in
    // one isolated batch. Each document version is its content digest.
    let mut batch = rd_store::Batch::default();
    let mut corpus: Vec<CorpusDoc> = Vec::new();
    for stem in FILES {
        let path = folder.join(format!("{stem}.pdf"));
        assert!(path.is_file(), "missing authorized PDF {}", path.display());
        let doc = worker.open(&path, None, None)?;
        assert_eq!(
            doc.sha,
            Revision::of(&std::fs::read(&path)?),
            "document version must be bound by file content for {stem}"
        );
        let mut indexed_pages = 0usize;
        for n in 1..=doc.pages {
            let text = worker.text(doc.sha, n)?;
            if !text.trim().is_empty() {
                batch.index(&scope, rd_library::page_key(doc.sha, n, false), text);
                indexed_pages += 1;
            }
        }
        corpus.push(CorpusDoc {
            stem,
            id: PaperId::new(),
            path,
            sha: doc.sha,
            pages: doc.pages,
            indexed_pages,
        });
    }
    store.put_batch(batch)?;
    // A Missing result is a quality outcome only against a healthy corpus:
    // every one of the six documents contributed at least one indexed page.
    let healthy = corpus.iter().all(|d| d.indexed_pages > 0);
    assert!(
        healthy,
        "indexed corpus unhealthy: {:?}",
        corpus
            .iter()
            .map(|d| (d.stem, d.indexed_pages))
            .collect::<Vec<_>>()
    );

    let by_stem: HashMap<String, usize> = corpus
        .iter()
        .enumerate()
        .map(|(i, d)| (stem_key(d.stem), i))
        .collect();
    let by_sha: HashMap<Revision, usize> =
        corpus.iter().enumerate().map(|(i, d)| (d.sha, i)).collect();

    for (id, _query, stem, pages) in LABELS.iter().copied() {
        let doc = &corpus[*by_stem
            .get(&stem_key(stem))
            .unwrap_or_else(|| panic!("label {id} names unknown pdf_stem {stem:?}"))];
        assert!(
            !pages.is_empty() && pages.iter().all(|p| (1..=doc.pages).contains(p)),
            "label {id} has no in-range pages for {}",
            doc.stem
        );
    }

    let token = CancellationToken::new();
    let mut hit_at_1 = 0usize;
    let mut hit_at_5 = 0usize;
    let mut hit_at_12 = 0usize;
    let mut correct = 0usize;
    let mut reciprocal_rank_sum = 0.0f64;
    let mut no_evidence: Vec<&str> = Vec::new();
    let mut missed: Vec<&str> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut returned = 0usize;
    let mut reanchored = 0usize;

    for (id, query, stem, expected_pages) in LABELS.iter().copied() {
        let expected = &corpus[by_stem[&stem_key(stem)]];
        // The same six authorized documents the AI-facing path would receive.
        let documents: Vec<Document> = corpus
            .iter()
            .map(|d| Document {
                id: d.id,
                path: d.path.clone(),
                sha: d.sha,
            })
            .collect();
        let retrieval = match indexed(&store, workspace, documents, query, &token) {
            Ok(retrieval) => retrieval,
            Err(DeskError::Missing(_)) if healthy => {
                no_evidence.push(id);
                lines.push(format!(
                    "NO-EVIDENCE {id} -> expected {} pages={expected_pages:?}",
                    expected.stem
                ));
                continue;
            }
            // Only a proper Missing against the healthy corpus above is a
            // reported quality result; every other error fails loudly.
            Err(error) => panic!("indexed failed for {id}: {error}"),
        };

        let mut first_correct: Option<(usize, u32)> = None;
        let mut first_actual: Option<(&'static str, u32)> = None;
        for (index, passage) in retrieval.passages.iter().enumerate() {
            let rank = index + 1;
            let Source::Pdf { sha, page, boxes } = &passage.source else {
                panic!("non-PDF source for {id} at rank {rank}");
            };
            assert!(!boxes.is_empty(), "missing boxes for {id} at rank {rank}");
            let owner = &corpus[*by_sha
                .get(sha)
                .unwrap_or_else(|| panic!("false identity: unknown sha for {id} at rank {rank}"))];
            assert_eq!(
                passage.paper,
                Some(owner.id),
                "wrong owner for {id} at rank {rank}"
            );
            assert!(
                (1..=owner.pages).contains(page),
                "page out of range for {id} at rank {rank}"
            );
            // PdfWorker documents live only while a `DocumentInfo` lease is
            // held, and `indexed` has dropped its leases by now. Re-open
            // exactly this owner's file pinned to its content sha, retaining
            // only this single handle for the layout + re-anchor check; it is
            // dropped at the end of this iteration.
            let lease = worker.open(&owner.path, Some(owner.sha), None)?;
            assert_eq!(
                (lease.sha, lease.pages),
                (owner.sha, owner.pages),
                "reopened version drift for {id} at rank {rank}"
            );
            let layout = worker.layout(*sha, *page)?;
            assert_eq!(
                (layout.sha, layout.page),
                (*sha, *page),
                "layout identity mismatch for {id} at rank {rank}"
            );
            let anchor = layout
                .at_boxes(boxes.clone())
                .unwrap_or_else(|| panic!("no native anchor for {id} at rank {rank}"));
            assert!(
                anchor.excerpt == passage.text,
                "excerpt does not re-anchor exactly for {id} at rank {rank} ({} p.{})",
                owner.stem,
                page
            );
            returned += 1;
            reanchored += 1;
            if first_actual.is_none() {
                first_actual = Some((owner.stem, *page));
            }
            if first_correct.is_none()
                && passage.paper == Some(expected.id)
                && *sha == expected.sha
                && expected_pages.contains(page)
            {
                first_correct = Some((rank, *page));
            }
        }

        match first_correct {
            Some((rank, page)) => {
                correct += 1;
                if rank <= 1 {
                    hit_at_1 += 1;
                }
                if rank <= 5 {
                    hit_at_5 += 1;
                }
                if rank <= 12 {
                    hit_at_12 += 1;
                }
                reciprocal_rank_sum += 1.0 / rank as f64;
                lines.push(format!(
                    "HIT {id} -> {} p.{page} rank={rank} (expected pages={expected_pages:?})",
                    expected.stem
                ));
            }
            None => match first_actual {
                Some((stem, page)) => {
                    missed.push(id);
                    lines.push(format!(
                        "MISS {id} -> actual {stem} p.{page} rank=1 (expected {} pages={expected_pages:?})",
                        expected.stem
                    ));
                }
                None => {
                    no_evidence.push(id);
                    lines.push(format!(
                        "NO-EVIDENCE {id} -> expected {} pages={expected_pages:?}",
                        expected.stem
                    ));
                }
            },
        }
    }

    let total = LABELS.len();
    let mrr = reciprocal_rank_sum / total as f64;
    for line in &lines {
        eprintln!("{line}");
    }
    eprintln!(
        "public_native_evidence_report labels={total} Hit@1={hit_at_1}/{total} Hit@5={hit_at_5}/{total} Hit@12={hit_at_12}/{total} MRR={mrr:.4}"
    );
    eprintln!(
        "no-evidence ({}) : {}",
        no_evidence.len(),
        no_evidence.join(", ")
    );
    eprintln!(
        "missed-with-evidence ({}) : {}",
        missed.len(),
        missed.join(", ")
    );
    eprintln!(
        "native re-anchor {reanchored}/{returned} returned excerpts re-anchored exactly to immutable version + page + owner"
    );
    eprintln!(
        "corpus indexed pages: {}",
        corpus
            .iter()
            .map(|d| format!("{}:{}/{}", d.stem, d.indexed_pages, d.pages))
            .collect::<Vec<_>>()
            .join(" ")
    );
    assert_eq!(
        correct + missed.len() + no_evidence.len(),
        total,
        "every label must be accounted for exactly once"
    );
    assert!(
        returned > 0 && reanchored == returned,
        "nonvacuous coverage requires at least one exactly re-anchored native excerpt"
    );
    Ok(())
}
