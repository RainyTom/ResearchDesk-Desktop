use rd_core::{Rect10000, Revision};
use rd_reader::outline::{bookmarks, Chapter, Detector};
use rd_reader::{Glyph, PageLayout, PdfWorker};

fn titles(chapters: &[Chapter]) -> Vec<(u32, u8, &str)> {
    chapters
        .iter()
        .map(|c| (c.page, c.level, c.title.as_str()))
        .collect()
}

#[test]
fn bookmarks_keep_real_destinations_and_discard_page_placeholders() {
    let records = [
        ("Page 1", 1),
        ("  PAGE 2 of 5 ", 2),
        ("p. 3", 3),
        ("第 4 页", 4),
        ("5", 5),
        ("2.1", 3),
        ("\0Bad", 1),
        ("  ", 1),
        ("Outside", 0),
        ("Outside", 6),
        ("  1  Introduction  ", 1),
        ("II. RELATED WORK", 2),
        ("A. Prior art", 2),
        ("2.1 Graphs", 3),
        ("2.1.1 Greedy search", 3),
        ("2.1 Graphs", 3),
        ("第三章 评估", 4),
        ("第一节 实验设置", 4),
        ("Supplementary material", 5),
    ]
    .map(|(s, p)| (s.to_owned(), p));
    assert!(bookmarks(&records[..10], 5).is_empty());
    let got = bookmarks(&records, 5);
    assert!(got.iter().all(|c| c.boxes.is_empty()));
    assert_eq!(
        titles(&got),
        [
            (1, 0, "1 Introduction"),
            (2, 0, "II. RELATED WORK"),
            (2, 1, "A. Prior art"),
            (3, 1, "2.1 Graphs"),
            (3, 2, "2.1.1 Greedy search"),
            (4, 0, "第三章 评估"),
            (4, 1, "第一节 实验设置"),
            (5, 0, "Supplementary material"),
        ]
    );
}

// Use the reader's actual segmentation, including its protected numeric cells and column order.
fn page(number: u32, rows: &[(u16, u16, f32, &str)]) -> PageLayout {
    let mut glyphs = Vec::new();
    for &(left, top, size_pt, text) in rows {
        for (i, ch) in text.chars().enumerate() {
            let x = left + i as u16 * 60;
            glyphs.push(Glyph {
                ch,
                size_pt,
                bounds: Rect10000([x, top, x + 55, top + 100]),
                baseline: top + 95,
            });
        }
    }
    PageLayout::new(Revision::of(b"outline"), number, &glyphs, vec![])
}

#[test]
fn split_numbers_keep_both_boxes_without_borrowing_from_another_column() {
    let layout = page(
        1,
        &[
            (600, 1000, 10., "Abstract—We describe a new approach."),
            (600, 1600, 12., "1"),
            (1040, 1600, 12., "INTRODUCTION"),
            (5400, 1600, 10., "The right column starts here."),
            (600, 1900, 10., "Here we introduce the problem."),
            (600, 2400, 10., "2.1"),
            (1000, 2400, 10., "Graph construction"),
            (600, 2900, 10., "3"),
            (5400, 2900, 12., "References"),
        ],
    );
    let mut detector = Detector::default();
    detector.push(&layout);
    let got = detector.finish();
    assert_eq!(
        titles(&got),
        [
            (1, 0, "Abstract"),
            (1, 0, "1 INTRODUCTION"),
            (1, 1, "2.1 Graph construction"),
            (1, 0, "References"),
        ]
    );
    assert_eq!(got[0].boxes, [Rect10000([600, 1000, 1075, 1100])]);
    assert_eq!(
        got[1].boxes,
        [
            Rect10000([600, 1600, 655, 1700]),
            Rect10000([1040, 1600, 1755, 1700]),
        ]
    );
    assert_eq!(got[3].boxes, [Rect10000([5400, 2900, 5995, 3000])]);
}

#[test]
fn mixed_heading_schemes_exclude_running_heads_contents_figures_and_citations() {
    let mut detector = Detector::default();
    detector.push(&page(
        1,
        &[
            (600, 900, 14., "目 录"),
            (600, 1300, 12., "一、方法"),
            (7900, 1300, 12., "2"),
            (600, 1600, 12., "2.1 数据 …… 4"),
        ],
    ));
    detector.push(&page(
        2,
        &[
            (600, 450, 10., "2 RESEARCH NOTES"),
            (600, 1000, 12., "II. RELATED WORK"),
            (600, 1500, 10., "A. Subheading"),
            (600, 1850, 10., "2.1.1 Sampling"),
            (600, 2200, 10., "Here is the actual text of the paper."),
            (600, 2500, 14., "Figure 1. Graph search"),
            (600, 2800, 14., "TABLE II"),
            (600, 3100, 10., "2 x = y + 3"),
            (600, 3500, 10., "3 shows the quality of the results"),
            (600, 4000, 10., "4. As discussed in [2]"),
            (600, 4600, 10., "5 Results . . . . . 6"),
            (600, 9650, 10., "6 FAKE FOOTER"),
        ],
    ));
    detector.push(&page(
        3,
        &[
            (600, 450, 10., "3 RESEARCH NOTES"),
            (600, 1300, 12., "一、方法"),
            (600, 1800, 10., "（一）研究设计"),
            (600, 2300, 10., "2.1数据来源"),
            (600, 2600, 10., "这是一段正文。"),
            (600, 3000, 14., "图 1 模型结构"),
            (600, 3500, 14., "参考文献"),
            (600, 4000, 10., "[1] A. Author, A Paper."),
            (600, 4300, 10., "A. B. Author, C. Author, Journal"),
        ],
    ));
    assert_eq!(
        titles(&detector.finish()),
        [
            (2, 0, "II. RELATED WORK"),
            (2, 1, "A. Subheading"),
            (2, 2, "2.1.1 Sampling"),
            (3, 0, "一、方法"),
            (3, 1, "（一）研究设计"),
            (3, 1, "2.1数据来源"),
            (3, 0, "参考文献"),
        ]
    );
}

#[test]
fn preserves_wrapped_titles_but_not_the_following_paragraph() {
    let layout = page(
        4,
        &[
            (650, 1100, 12., "4 CONSTRUCTION OF A HIERARCHICAL"),
            (650, 1250, 12., "SEARCH GRAPH"),
            (650, 1500, 10., "This paragraph is not part of the heading."),
            (650, 2400, 14., "Implementation details"),
            (650, 2650, 10., "This is an ordinary sentence."),
            (650, 2800, 10., "The next sentence continues the paragraph."),
            (650, 2950, 10., "Most lines are in the body font."),
        ],
    );
    let mut detector = Detector::default();
    detector.push(&layout);
    let got = detector.finish();
    assert_eq!(
        titles(&got),
        [
            (4, 0, "4 CONSTRUCTION OF A HIERARCHICAL SEARCH GRAPH"),
            (4, 0, "Implementation details"),
        ]
    );
    assert_eq!(got[0].boxes.len(), 2);
}

#[test]
#[ignore = "Set RD_HNSW_PDF to the selected 13-page manuscript and RD_RUNTIME_DIR to the verified PDFium runtime"]
fn hnsw_outline() -> rd_core::Result<()> {
    let path = std::path::PathBuf::from(std::env::var_os("RD_HNSW_PDF").expect("select HNSW PDF"));
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    assert_eq!(doc.pages, 13);
    let mut detector = Detector::default();
    for page in 1..=doc.pages {
        let layout = worker.layout(doc.sha, page)?;
        detector.push(&layout);
    }
    let chapters = detector.finish();
    for c in &chapters {
        eprintln!("page={} level={} title={}", c.page, c.level, c.title);
    }
    assert!(chapters.iter().any(|c| {
        c.page == 1
            && c.level == 0
            && c.title.starts_with('1')
            && c.title
                .to_ascii_uppercase()
                .replace(' ', "")
                .contains("INTRODUCTION")
    }));
    for (page, title) in [
        (2, "2 RELATED WORKS"),
        (2, "3 MOTIVATION"),
        (4, "4 ALGORITHM DESCRIPTION"),
        (8, "5 PERFORMANCE EVALUATION"),
        (11, "6 DISCUSSION"),
        (11, "7 ACKNOWLEDGEMENTS"),
        (11, "8 REFERENCES"),
    ] {
        assert!(
            chapters
                .iter()
                .any(|c| c.page == page && c.level == 0 && c.title == title),
            "{title}"
        );
    }
    assert!(!chapters.iter().any(|c| c.title == "1. Baseline"));
    let parent = chapters
        .iter()
        .position(|c| c.title.starts_with("5 "))
        .unwrap();
    let child = chapters
        .iter()
        .position(|c| c.title.starts_with("5.1 "))
        .unwrap();
    assert!(parent < child);
    assert!(chapters
        .iter()
        .any(|c| c.level > 0 && c.title.starts_with(|ch: char| ch.is_ascii_digit())));
    assert!(chapters.iter().any(|c| c.level == 1
        && c.page == 10
        && c.boxes.len() == 2
        && c.title == "5.4 Comparison with product quantization based algorithms."));
    for c in &chapters {
        let label = c.title.to_ascii_lowercase();
        assert!(!c.boxes.is_empty() && (1..=doc.pages).contains(&c.page));
        assert!(
            !label.contains(['[', ']', '=']) && !label.contains("et al."),
            "{c:?}"
        );
        assert!(
            ![
                "page ",
                "fig.",
                "figure ",
                "table ",
                "algorithm ",
                "index terms",
                "arxiv:"
            ]
            .iter()
            .any(|s| label.starts_with(*s)),
            "{c:?}"
        );
    }
    Ok(())
}
