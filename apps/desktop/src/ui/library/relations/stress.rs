// Synthetic publication replicas seeded from public bibliographic references (HNSW, ANN, graph index); not real catalog records.
use super::{Index, Neighbor, PaperId, ProjectId};
use std::{collections::HashSet, time::Instant};

const QUERIES: usize = 16;
const SEEDS: &[(&str, &str, &str)] = &[
    ("Approximate Nearest Neighbors: Towards Removing the Curse of Dimensionality", "Piotr Indyk, Rajeev Motwani", "1998"),
    ("Similarity Search in High Dimensions via Hashing", "Aristides Gionis, Piotr Indyk, Rajeev Motwani", "1999"),
    ("Product Quantization for Nearest Neighbor Search", "Herve Jegou, Matthijs Douze, Cordelia Schmid", "2011"),
    ("The Inverted Multi-Index", "Artem Babenko, Victor Lempitsky", "2012"),
    ("Efficient and Robust Approximate Nearest Neighbor Search Using Hierarchical Navigable Small World Graphs", "Yu A. Malkov, D. A. Yashunin", "2020"),
    ("Billion-Scale Similarity Search with GPUs", "Jeff Johnson, Matthijs Douze, Herve Jegou", "2019"),
];
const TAGS: &[&str] = &[
    "graph-index",
    "approximate-nearest-neighbor",
    "hnsw",
    "vector-search",
    "quantization",
    "hashing",
];
const LONG: &str = "a comparative study of graph indexes, candidate pruning, quantization, and recall-latency tradeoffs in large-scale approximate nearest-neighbor retrieval";
fn pid(n: u128) -> PaperId {
    PaperId(uuid::Uuid::from_u128(n))
}
fn proj(n: u128) -> ProjectId {
    ProjectId(uuid::Uuid::from_u128(9_000 + n))
}
fn paper(
    id: u128,
    title: &str,
    authors: &str,
    year: &str,
    tags: &[&str],
    folders: &[&str],
    projects: Vec<ProjectId>,
) -> rd_library::Paper {
    let mut p = rd_library::Paper::default();
    p.id = pid(id);
    p.meta.title = title.to_owned();
    p.meta.authors = authors.to_owned();
    p.meta.year = year.to_owned();
    p.tags = tags.iter().map(|s| (*s).to_owned()).collect();
    p.folders = folders.iter().map(|s| (*s).to_owned()).collect();
    p.projects = projects;
    p
}
fn catalog(n: usize, common: bool) -> rd_library::Catalog {
    let mut papers = Vec::with_capacity(n);
    for i in 0..n {
        if common {
            let (seed_title, authors, year) = SEEDS[i % SEEDS.len()];
            let title = format!("{}: {} (synthetic replica {})", seed_title, LONG, i);
            let tags: Vec<&str> = [i % 6, (i + 2) % 6, (i + 4) % 6]
                .iter()
                .map(|&k| TAGS[k])
                .collect();
            papers.push(paper(
                i as u128 + 1,
                &title,
                authors,
                year,
                &tags,
                &["Graph Indexing"],
                vec![proj((i % 4) as u128), proj(((i + 2) % 4) as u128)],
            ));
        } else {
            let (tag, folder, author, year) = (
                format!("unique-tag-{}", i),
                format!("Category {}", i),
                format!("Unique Author {}", i),
                format!("{}", 1990 + i % 36),
            );
            papers.push(paper(
                i as u128 + 1,
                &format!("{} {}", LONG, i),
                &author,
                &year,
                &[&tag],
                &[&folder],
                vec![],
            ));
        }
    }
    rd_library::Catalog {
        papers,
        ..Default::default()
    }
}

fn oracle() {
    let papers = vec![
        paper(
            0,
            "Query",
            "Alice Smith, Bob Jones",
            "2001",
            &["Rust", "Graph"],
            &["Methods"],
            vec![proj(11)],
        ),
        paper(
            1,
            "Candidate 1",
            "Alice Smith, Carol Lee",
            "2002",
            &["Rust"],
            &["Methods"],
            vec![proj(11)],
        ),
        paper(
            2,
            "Candidate 2",
            "Bob Jones, Carol Lee",
            "2003",
            &["Rust"],
            &["Methods"],
            vec![],
        ),
        paper(
            3,
            "Candidate 3",
            "Bob Jones, Dan Kim",
            "2004",
            &["Rust"],
            &["Methods"],
            vec![],
        ),
        paper(
            4,
            "Candidate 4",
            "Carol Lee",
            "2005",
            &["Graph"],
            &["Survey"],
            vec![proj(11)],
        ),
        paper(
            5,
            "Candidate 5",
            "Dan Kim",
            "2006",
            &["Graph"],
            &["Survey"],
            vec![proj(11)],
        ),
        paper(
            6,
            "Candidate 6",
            "Eve Park",
            "2007",
            &["Data"],
            &["Methods"],
            vec![],
        ),
        paper(
            7,
            "Candidate 7",
            "Fred Wu",
            "2008",
            &["Rust"],
            &["Survey"],
            vec![],
        ),
        paper(
            8,
            "Candidate 8",
            "Gia Fox",
            "2009",
            &["Data"],
            &["Survey"],
            vec![],
        ),
    ];
    let catalog = rd_library::Catalog {
        papers,
        ..Default::default()
    };
    let index = Index::build(&catalog);
    let got: Vec<Neighbor> = index.neighbors(pid(0)).into_iter().take(6).collect();
    assert_eq!(
        got.iter().map(|n| n.id).collect::<Vec<_>>(),
        (1..=6u128).map(pid).collect::<Vec<_>>()
    );
    assert_eq!(
        got.iter().map(|n| n.reasons.len()).collect::<Vec<_>>(),
        vec![4, 3, 3, 2, 2, 1]
    );
    for n in &got {
        assert_ne!(n.id, pid(0));
        assert_eq!(
            n.reasons.iter().collect::<HashSet<_>>().len(),
            n.reasons.len()
        );
    }
    let has = |n: &Neighbor, token: &str| n.reasons.iter().any(|r| r.contains(token));
    assert!(has(&got[0], "Rust") && has(&got[0], "Methods") && has(&got[0], "Alice Smith"));
    assert!(has(&got[1], "Rust") && has(&got[1], "Methods") && has(&got[1], "Bob Jones"));
    assert!(has(&got[3], "Graph") && has(&got[5], "Methods"));
}
#[test]
fn first_six_oracle() {
    oracle();
}

fn run_case(profile: &str, n: usize, common: bool) {
    let t = Instant::now();
    let catalog = catalog(n, common);
    let queries: Vec<PaperId> = (0..QUERIES)
        .map(|k| pid(1 + ((k * n / QUERIES) % n) as u128))
        .collect();
    let prep = t.elapsed();
    let t = Instant::now();
    let index = Index::build(&catalog);
    let build = t.elapsed();
    let mut samples = Vec::with_capacity(QUERIES);
    for id in &queries {
        let t = Instant::now();
        let got: Vec<Neighbor> = index.neighbors(*id).into_iter().take(6).collect();
        std::hint::black_box(&got);
        std::hint::black_box(got.iter().map(|n| n.reasons.len()).sum::<usize>());
        samples.push(t.elapsed());
        if common {
            assert_eq!(got.len(), 6);
        } else {
            assert!(got.is_empty());
        }
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
    println!("stress_relationships data=synthetic_publication_replicas profile={} n={} queries={} prep_us={} build_us={} p50_us={} p95_us={}", profile, n, samples.len(), prep.as_micros(), build.as_micros(), p50.as_micros(), p95.as_micros());
}
#[test]
#[ignore = "stress: run explicitly with --ignored --nocapture"]
fn stress_relationships() {
    oracle();
    run_case("hundreds_common_posting", 512, true);
    run_case("ten_thousand_common_posting", 10_000, true);
    run_case("ten_thousand_no_common_posting", 10_000, false);
}
