use super::*;
use crate::flow::focus::Filter;
use rd_core::{DeskError, PaperId, ProjectId, Result};
use rd_library::{Candidate, Catalog, Paper};
use std::collections::{HashMap, HashSet};
use tokio_util::sync::CancellationToken;

fn paper(title: &str) -> Paper {
    Paper {
        id: PaperId::new(),
        meta: Candidate {
            title: title.to_owned(),
            authors: "Test Author".to_owned(),
            year: "2024".to_owned(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn index_of(papers: &[Paper]) -> rd_library::EvidenceIndex {
    let mut index = rd_library::EvidenceIndex::default();
    index.sync(
        &Catalog {
            papers: papers.to_vec(),
            ..Default::default()
        },
        &HashMap::new(),
    );
    index
}

fn ids(pick: &MetadataPick) -> Vec<PaperId> {
    pick.papers.iter().map(|p| p.id).collect()
}

#[test]
fn cold_index_falls_back_to_the_catalog_scan() -> Result<()> {
    let wanted = paper("Efficient HNSW construction for vector search");
    let other = paper("Cooking recipes for weeknight dinners");
    let catalog = vec![wanted.clone(), other];
    let pick = ranked_metadata(
        &catalog,
        &HashMap::new(),
        None,
        "HNSW vector search",
        None,
        None,
        &Default::default(),
        6,
        &CancellationToken::new(),
    )?;
    assert_eq!(ids(&pick), [wanted.id]);
    assert_eq!(pick.indexed, 0);
    assert!(pick.reasons.is_empty());
    Ok(())
}

#[test]
fn partial_index_is_supplemented_without_dropping_catalog_matches() -> Result<()> {
    let indexed_paper = paper("HNSW graph search for dense vectors");
    let unindexed = paper("HNSW construction and graph search parameters");
    let catalog = vec![indexed_paper.clone(), unindexed.clone()];
    // The shared index only ever saw the first paper (partial sync).
    let index = index_of(&[indexed_paper.clone()]);
    let pick = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "HNSW graph search",
        None,
        None,
        &Default::default(),
        6,
        &CancellationToken::new(),
    )?;
    assert_eq!(ids(&pick)[0], indexed_paper.id);
    assert!(ids(&pick).contains(&unindexed.id));
    assert_eq!(pick.indexed, 1);
    Ok(())
}

#[test]
fn explicit_allowed_and_project_scope_gate_ranking_before_the_cap() -> Result<()> {
    let project = ProjectId::new();
    let mut mine = paper("HNSW graph search in my project");
    mine.projects.push(project);
    let mut theirs = paper("HNSW graph search for other work");
    theirs.projects.push(ProjectId::new());
    let catalog = vec![mine.clone(), theirs.clone()];
    let index = index_of(&catalog);
    let scoped = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "HNSW graph search",
        None,
        Some(project),
        &Default::default(),
        6,
        &CancellationToken::new(),
    )?;
    assert_eq!(ids(&scoped), [mine.id]);

    let only_theirs = HashSet::from([theirs.id]);
    let mentioned = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "HNSW graph search",
        Some(&only_theirs),
        None,
        &Default::default(),
        6,
        &CancellationToken::new(),
    )?;
    assert_eq!(ids(&mentioned), [theirs.id]);

    let empty: HashSet<PaperId> = HashSet::new();
    let none = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "HNSW graph search",
        Some(&empty),
        None,
        &Default::default(),
        6,
        &CancellationToken::new(),
    )?;
    assert!(none.papers.is_empty());
    Ok(())
}

#[test]
fn large_catalog_respects_the_cap_and_keeps_stable_ties() -> Result<()> {
    let mut catalog: Vec<Paper> = (0..500)
        .map(|i| paper(&format!("Unrelated proceedings volume {i}")))
        .collect();
    let mut wanted = Vec::new();
    for title in [
        "HNSW graph search for approximate nearest neighbors",
        "Graph search with HNSW layers and vector quantization",
        "Approximate nearest neighbor search on HNSW graphs",
    ] {
        let p = paper(title);
        wanted.push(p.id);
        catalog.push(p);
    }
    let index = index_of(&catalog);
    let run = |index: &rd_library::EvidenceIndex| {
        ranked_metadata(
            &catalog,
            &HashMap::new(),
            Some(index),
            "HNSW graph search neighbors",
            None,
            None,
            &Default::default(),
            2,
            &CancellationToken::new(),
        )
    };
    let first = run(&index)?;
    let second = run(&index)?;
    assert_eq!(first.papers.len(), 2);
    assert!(ids(&first).iter().all(|id| wanted.contains(id)));
    assert_eq!(ids(&first), ids(&second));
    // Reasons, when present, belong to returned papers only and carry no
    // detached snippet text into the pick.
    assert!(first.reasons.iter().all(|(id, _)| ids(&first).contains(id)));
    Ok(())
}

#[test]
fn no_match_and_cancelled_requests_return_no_papers() -> Result<()> {
    let catalog = vec![paper("A study of tidal pools")];
    let index = index_of(&catalog);
    let none = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "Zzabsentterm",
        None,
        None,
        &Default::default(),
        6,
        &CancellationToken::new(),
    )?;
    assert!(none.papers.is_empty());

    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        ranked_metadata(
            &catalog,
            &HashMap::new(),
            Some(&index),
            "tidal pools",
            None,
            None,
            &Default::default(),
            6,
            &token,
        ),
        Err(DeskError::Cancelled)
    ));
    Ok(())
}

#[test]
fn title_and_year_facets_intersect_before_the_index_top_k() -> Result<()> {
    let mut strong = paper("HNSW graph search layers");
    strong.meta.year = "2024".into();
    let mut kept = paper("HNSW graph search indexed graph");
    kept.meta.year = "2024".into();
    let mut stale = paper("HNSW graph search indexed graph");
    stale.meta.year = "2022".into();
    let catalog = vec![strong, kept.clone(), stale];
    let index = index_of(&catalog);
    let mut filter = Filter::default();
    filter.title = "indexed".into();
    filter.start = "2023".into();
    filter.end = "2024".into();
    let pick = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "HNSW graph search",
        None,
        None,
        &filter,
        1,
        &CancellationToken::new(),
    )?;
    // Only the paper passing both facets survives, even at cap 1: the
    // intersected subset gated the index instead of a post-filtered top-k.
    assert_eq!(ids(&pick), [kept.id]);
    assert_eq!(pick.total, 1);

    // Limits above the old clamp ceiling stay exact instead of panicking.
    let wide = ranked_metadata(
        &catalog,
        &HashMap::new(),
        Some(&index),
        "HNSW graph search",
        None,
        None,
        &filter,
        100,
        &CancellationToken::new(),
    )?;
    assert_eq!(ids(&wide), [kept.id]);
    Ok(())
}
