mod native_questions;
mod native_report;

use super::*;
use rd_core::Rect10000;
use rd_reader::Glyph;

fn page(number: u32, lines: &[&str]) -> PageLayout {
    let mut glyphs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let y = 900 + i as u16 * 140;
        for (j, ch) in line.chars().enumerate() {
            let x = 500 + j as u16 * 65;
            glyphs.push(Glyph {
                ch,
                bounds: Rect10000([x, y, x + 60, y + 100]),
                baseline: y + 100,
                size_pt: 11.,
            });
        }
    }
    PageLayout::new(Revision::of(b"paper"), number, &glyphs, vec![])
}

fn pick(query: &str, pages: &[PageLayout]) -> Result<Vec<Passage>> {
    let q = Query::new(query);
    let mut pool = Vec::new();
    let paper = PaperId::new();
    for p in pages {
        collect(&mut pool, paper, p, 10, &q);
    }
    ranked(pool, 1)
}

#[test]
fn chinese_memory_question_prefers_original_caption_and_exact_line_boxes() -> Result<()> {
    let caption = "Figure 4. Memory overhead per vector in bytes at fixed recall.";
    let pages = [
        page(1, &["Abstract: We present a nearest neighbor algorithm."]),
        page(5, &["The baseline compares search time on three datasets."]),
        page(8, &[caption]),
    ];
    let passages = pick("每个向量的内存开销是多少？", &pages)?;
    assert_eq!(passages[0].text, caption);
    assert_eq!(
        passages[0].source,
        Source::Pdf {
            sha: Revision::of(b"paper"),
            page: 8,
            boxes: vec![Rect10000([
                500,
                900,
                500 + caption.len() as u16 * 65 - 5,
                1000
            ])],
        }
    );
    Ok(())
}

#[test]
fn later_parameter_in_long_block_reopens_at_its_own_lines() -> Result<()> {
    let mut lines = vec!["A long description of unrelated experimental details."; 16];
    lines.push("For index construction we set efConstruction to 192.");
    let p = page(6, &lines);
    let results = pick(
        "构图参数 efConstruction 如何设置？",
        std::slice::from_ref(&p),
    )?;
    let hit = &results[0];
    assert!(hit.text.contains("efConstruction to 192"));
    let Source::Pdf { boxes, .. } = &hit.source else {
        panic!()
    };
    assert!(boxes[0].0[1] > 900);
    assert_eq!(p.at_boxes(boxes.clone()).unwrap().excerpt, hit.text);
    Ok(())
}

#[test]
fn unseen_language_samples_sections_without_repeating_headers() -> Result<()> {
    let mut pages: Vec<_> = (1..=10)
        .map(|n| page(n, &["Proceedings of the annual research symposium."]))
        .collect();
    pages[0] = page(1, &["Abstract: we investigate selective search."]);
    pages[3] = page(
        4,
        &["Our algorithm builds a sparse graph for each partition."],
    );
    pages[7] = page(
        8,
        &["Experiments compare two configurations on held-out data."],
    );
    let results = pick("请帮我读懂这篇文章", &pages)?;
    for expected in [1, 4, 8] {
        assert!(results
            .iter()
            .any(|p| matches!(p.source, Source::Pdf { page, .. } if page == expected)));
    }
    assert!(!results.iter().any(|p| p.text.contains("Proceedings")));
    Ok(())
}

#[test]
fn strong_first_paper_does_not_displace_other_selected_papers() -> Result<()> {
    let mut groups = Vec::new();
    for i in 0..3 {
        let pages: Vec<_> = (1..=14)
            .map(|n| {
                let line = format!(
                    "Experiment {i} group {n} reports the latency of search in milliseconds."
                );
                let mut p = page(n, &[line.as_str(); 8]);
                p.sha = Revision::of(&[i]);
                p
            })
            .collect();
        groups.push(pick("latency", &pages)?);
    }
    let hits = interleave(groups);
    assert!(hits.len() <= 12 && hits.iter().map(|p| p.text.chars().count()).sum::<usize>() <= 7000);
    for i in 0..3 {
        assert!(hits
            .iter()
            .any(|hit| matches!(hit.source, Source::Pdf { sha, .. } if sha == Revision::of(&[i]))));
    }
    Ok(())
}

#[test]
fn cancellation_empty_scope_and_scans_cannot_become_title_answers() {
    let token = CancellationToken::new();
    assert!(matches!(
        retrieve(vec![], "query", &token),
        Err(DeskError::Invalid(_))
    ));
    let papers = (0..13)
        .map(|_| Document {
            id: PaperId::new(),
            sha: Revision::of(b""),
            path: PathBuf::new(),
        })
        .collect();
    assert!(matches!(
        retrieve(papers, "query", &token),
        Err(DeskError::Invalid(_))
    ));
    token.cancel();
    assert!(matches!(
        retrieve(vec![], "query", &token),
        Err(DeskError::Cancelled)
    ));
    assert!(matches!(
        pick("query", &[page(1, &[])]),
        Err(DeskError::Missing(_))
    ));
}

#[test]
fn metadata_shortlisting_requires_a_topic_and_rewards_specific_matches() {
    let query = MetadataQuery::new("如何降低向量索引的内存开销？");
    assert!(query.score("The annual meeting proceedings").is_none());
    let general = query.score("Vector indexing").unwrap();
    assert!(query.score("内存优化").is_some());
    assert!(query.score("Memory overhead of vector indexing").unwrap() > general);
    let named = MetadataQuery::new("HNSW 的内存开销是多少？");
    assert!(named
        .score("Graph memory usage in other algorithms")
        .is_none());
    assert!(named.score("Efficient HNSW construction").is_some());
    assert!(
        MetadataQuery::new("What is the memory footprint of ZzAbsent?")
            .score("Graph memory footprint")
            .is_none()
    );
    assert!(MetadataQuery::new("什么")
        .score("Title of any article")
        .is_none());
}

#[test]
fn measurement_queries_prefer_matching_units_not_keyword_rows_or_generic_mentions() -> Result<()> {
    let pages = [
        page(
            1,
            &["Index Terms — memory, storage and information retrieval."],
        ),
        page(
            3,
            &["The algorithm has a small memory footprint and a latency of 5 ms."],
        ),
        page(7, &["The index uses 64 bytes of memory per item."]),
    ];
    let hits = pick("如何估算内存开销？", &pages)?;
    assert!(hits[0].text.contains("64 bytes"));
    assert!(!hits.iter().any(|p| p.text.contains("Index Terms")));
    Ok(())
}

#[test]
fn numbered_caption_uses_its_own_native_lines_not_an_incidental_reference() -> Result<()> {
    let figure = "Fig. 2. Search latency on held-out queries.";
    let table = "Table 2: Average memory per vector.";
    let layout = page(
        2,
        &[
            "We describe the experiment in Fig. 2.",
            "Figure 20. A very different experiment.",
            figure,
            table,
        ],
    );
    for (query, label) in [("图2比较了什么？", figure), ("How to read Table 2?", table)] {
        let result = pick(query, std::slice::from_ref(&layout))?;
        assert_eq!(result[0].text, label);
        let Source::Pdf { boxes, .. } = &result[0].source else {
            panic!()
        };
        assert_eq!(layout.at_boxes(boxes.clone()).unwrap().excerpt, label);
    }
    Ok(())
}

#[test]
fn indexed_only_opens_matching_native_versions_and_rechecks_caption_geometry() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-indexed-pdf-")
        .tempdir()?;
    let store = rd_store::Store::open(&dir.path().join("data"))?;
    let workspace = rd_core::WorkspaceId::new();
    let scope = super::super::search_scope(&format!("{workspace}/library"));
    let path = dir.path().join("paper.pdf");
    std::fs::write(&path, xtask::fixtures::paper_pdf())?;
    let worker = PdfWorker::new()?;
    let pdf = worker.open(&path, None, None)?;
    let paper = PaperId::new();
    let make = |sha| Document {
        id: paper,
        path: path.clone(),
        sha,
    };
    let mut batch = rd_store::Batch::default();
    let mut docs = Vec::new();
    for i in 0u32..1200 {
        let sha = Revision::of(&i.to_be_bytes());
        batch.index(
            &scope,
            rd_library::page_key(sha, 1, false),
            "Unrelated original content.",
        );
        batch.index(
            &scope,
            rd_library::page_key(sha, 1, true),
            "Figure 1. Private translation.",
        );
        docs.push(Document {
            id: PaperId::new(),
            path: dir.path().join("not-opened.pdf"),
            sha,
        });
    }
    let missing = Revision::of(b"pending");
    docs.push(Document {
        id: PaperId::new(),
        path: PathBuf::new(),
        sha: missing,
    });
    docs.push(make(pdf.sha));
    docs.push(Document {
        id: PaperId::new(),
        path: PathBuf::new(),
        sha: pdf.sha,
    });
    batch.index(
        &scope,
        rd_library::page_key(pdf.sha, 1, false),
        worker.text(pdf.sha, 1)?,
    );
    store.put_batch(batch)?;
    let token = CancellationToken::new();
    let result = indexed(&store, workspace, docs, "解释图 1", &token)?;
    assert_eq!(
        (result.indexed, result.candidates, result.pages),
        (1201, 1, 1)
    );
    let hit = &result.passages[0];
    assert_eq!(hit.paper, Some(paper));
    assert!(hit.text.contains("Illustrative hit counts"));
    let Source::Pdf { sha, page, boxes } = &hit.source else {
        panic!()
    };
    assert_eq!((*sha, *page), (pdf.sha, 1));
    assert_eq!(
        worker
            .layout(*sha, *page)?
            .at_boxes(boxes.clone())
            .unwrap()
            .excerpt,
        hit.text
    );

    let ask = |sha, q| indexed(&store, workspace, vec![make(sha)], q, &token);
    assert!(matches!(ask(missing, "recall"), Err(DeskError::Missing(_))));
    assert!(matches!(ask(pdf.sha, "图 10"), Err(DeskError::Missing(_))));
    assert!(matches!(
        ask(pdf.sha, "ZzAbsent 的召回率"),
        Err(DeskError::Missing(_))
    ));
    // A stale projection is a page hint, never the source of a quote.
    store.index(
        &scope,
        &rd_library::page_key(pdf.sha, 2, false),
        "Fabricated zzabsent.",
    )?;
    assert!(matches!(
        ask(pdf.sha, "zzabsent"),
        Err(DeskError::Missing(_))
    ));
    store.index(
        &scope,
        &rd_library::page_key(missing, 1, false),
        "obsolete recall",
    )?;
    assert!(matches!(
        ask(missing, "recall"),
        Err(DeskError::Conflict(_))
    ));
    token.cancel();
    assert!(matches!(ask(pdf.sha, "recall"), Err(DeskError::Cancelled)));
    Ok(())
}

#[test]
#[ignore = "Requires the verified public HNSW PDF and PDFium"]
fn hnsw_column_continuity_and_native_caption_regions() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("RD_HNSW_PDF").expect("select HNSW PDF"));
    let worker = PdfWorker::new()?;
    let sha: Revision =
        "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8".parse()?;
    let document = worker.open(&path, Some(sha), None)?;
    for (n, q, first, tail, excluded) in [
        (
            3,
            "Figure 1",
            "Illustration of the Hierarchical",
            "shown green",
            "isolated clusters",
        ),
        (
            8,
            "memory consumption",
            "The memory consumption of the Hierarchical",
            "storage of graph connections",
            "For the baseline NSW",
        ),
        (
            10,
            "Table 3",
            "TABLE 3",
            "Faiss on a 200M subset",
            "Build time",
        ),
    ] {
        let layout = worker.layout(document.sha, n)?;
        let hits = pick(q, std::slice::from_ref(&layout))?;
        let hit = hits
            .iter()
            .find(|p| p.text.contains(first) && p.text.contains(tail));
        let hit = hit.unwrap_or_else(|| panic!("Missing complete text for {q} on page {n}"));
        let Source::Pdf { boxes, .. } = &hit.source else {
            panic!()
        };
        assert_eq!(layout.at_boxes(boxes.clone()).unwrap().excerpt, hit.text);
        assert!(
            !hit.text.contains(excluded),
            "bleed across columns or into table cells: {}",
            hit.text
        );
        assert!(boxes.len() > 1);
        if n != 8 {
            let regions = rd_reader::reflow::caption_regions(&layout);
            let area = regions
                .iter()
                .find(|(label, _)| rd_reader::intersects(*label, boxes[0]))
                .unwrap_or_else(|| panic!("Missing unambiguous native region for {q}: {regions:?}"))
                .1;
            assert!(area.0[2] < 5050 && area.0[2] - area.0[0] >= 2500);
            if n == 3 {
                assert!(area.0[3] <= boxes[0].0[1]);
                assert!(regions.iter().any(|(_, right)| right.0[0] > area.0[2]));
            } else {
                assert!(area.0[1] >= boxes.last().unwrap().0[3]);
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "Set RD_HNSW_PDF and RD_RUNTIME_DIR for the local PDFium acceptance test"]
fn indexed_hnsw_reuses_native_projection_for_chinese_questions() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("RD_HNSW_PDF").expect("select HNSW PDF"));
    assert!(path.is_absolute() && std::env::var_os("RD_RUNTIME_DIR").is_some());
    let dir = tempfile::Builder::new()
        .prefix("rd-indexed-hnsw-")
        .tempdir()?;
    let store = rd_store::Store::open(dir.path())?;
    let workspace = rd_core::WorkspaceId::new();
    let scope = super::super::search_scope(&format!("{workspace}/library"));
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    let mut batch = rd_store::Batch::default();
    for n in 1..=doc.pages {
        let text = worker.text(doc.sha, n)?;
        if !text.trim().is_empty() {
            batch.index(&scope, rd_library::page_key(doc.sha, n, false), text);
        }
    }
    store.put_batch(batch)?;
    let id = PaperId::new();
    for (q, needle) in [
        ("如何估算内存开销？", "memory"),
        ("如何评估召回率？", "recall"),
    ] {
        let docs = vec![Document {
            id,
            sha: doc.sha,
            path: path.clone(),
        }];
        let hits = indexed(&store, workspace, docs, q, &CancellationToken::new())?;
        assert_eq!((hits.indexed, hits.candidates), (1, 1));
        assert!(hits.passages.len() <= 12);
        assert!(
            hits.passages
                .iter()
                .map(|p| p.text.chars().count())
                .sum::<usize>()
                <= 7000
        );
        if needle == "memory" {
            let best = &hits.passages[0];
            assert!(
                matches!(best.source, Source::Pdf { page: 8, .. })
                    && best.text.contains("bytes per object"),
                "Expected the paper's per-object byte estimate, got {}",
                best.text
            );
            assert!(hits
                .passages
                .iter()
                .all(|p| !p.text.starts_with("Index Terms")));
        }
        let hit = hits
            .passages
            .iter()
            .find(|p| compact(&p.text).contains(needle))
            .expect("question-specific native text");
        let Source::Pdf { sha, page, boxes } = &hit.source else {
            panic!()
        };
        assert_eq!((*sha, hit.paper), (doc.sha, Some(id)));
        assert_eq!(
            worker
                .layout(*sha, *page)?
                .at_boxes(boxes.clone())
                .unwrap()
                .excerpt,
            hit.text
        );
    }
    Ok(())
}

#[test]
#[ignore = "Set RD_HNSW_PDF and RD_RUNTIME_DIR for the local PDFium acceptance test"]
fn hnsw_original_passages_and_stale_digest() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("RD_HNSW_PDF").expect("select HNSW PDF"));
    assert!(std::env::var_os("RD_RUNTIME_DIR").is_some());
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    let paper = PaperId::new();
    let selected = |sha| Document {
        id: paper,
        path: path.clone(),
        sha,
    };
    let token = CancellationToken::new();
    for (question, needle) in [
        ("How is efConstruction used?", "efconstruction"),
        ("论文如何估算内存开销？", "memory"),
    ] {
        let results = retrieve(vec![selected(doc.sha)], question, &token)?;
        let hit = results
            .iter()
            .find(|hit| {
                matches!(hit.source, Source::Pdf { page: 2.., .. })
                    && compact(&hit.text).contains(needle)
            })
            .expect("specific evidence beyond the abstract");
        let Source::Pdf { sha, page, boxes } = &hit.source else {
            panic!()
        };
        assert_eq!((*sha, hit.paper), (doc.sha, Some(paper)));
        assert!(!boxes.is_empty() && boxes.iter().all(|r| Rect10000::try_from(r.0).is_ok()));
        assert_eq!(
            worker
                .layout(*sha, *page)?
                .at_boxes(boxes.clone())
                .unwrap()
                .excerpt,
            hit.text
        );
    }
    assert!(matches!(
        retrieve(
            vec![selected(Revision::of(b"other version"))],
            "memory",
            &token
        ),
        Err(DeskError::Conflict(_))
    ));
    Ok(())
}
