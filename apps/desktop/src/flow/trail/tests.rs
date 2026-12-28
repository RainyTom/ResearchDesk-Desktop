use super::*;
use rd_core::{FileRef, LineSpan, Rect10000, RelPath, Revision, RootId};

fn paper(n: u128, title: &str) -> Paper {
    Paper {
        id: PaperId(uuid::Uuid::from_u128(n)),
        sha: Some(Revision([n as u8; 32])),
        title: title.into(),
        year: "2020".into(),
    }
}

fn pdf_evidence(paper: &Paper, page: u32, text: &str) -> Option<(PaperId, Source, String)> {
    Some((
        paper.id.clone(),
        Source::Pdf {
            sha: paper.sha.unwrap(),
            page,
            boxes: vec![Rect10000([10, 20, 100, 200])],
        },
        text.into(),
    ))
}

fn text_evidence(
    paper: &Paper,
    root: RootId,
    path: &str,
    text: &str,
) -> Option<(PaperId, Source, String)> {
    Some((
        paper.id.clone(),
        Source::Text {
            file: FileRef {
                root,
                path: RelPath::new(path).unwrap(),
            },
            sha: Revision::of(text.as_bytes()),
            lines: LineSpan { start: 2, end: 3 },
        },
        text.into(),
    ))
}

fn two_papers() -> (Paper, Paper) {
    (paper(1, "Oak Graph Search"), paper(2, "Birch Graph Search"))
}

#[test]
fn direction_review_keeps_the_original_claim_and_reopens_the_branch() {
    use direction::{Direction, Mark};
    let (oak, birch) = two_papers();
    let cedar = paper(3, "Cedar");
    let evidence = [
        pdf_evidence(&oak, 2, "Greedy traversal"),
        pdf_evidence(&birch, 5, "Candidate selection"),
        pdf_evidence(&cedar, 7, "Query-time filters"),
    ];
    let papers = [oak, birch, cedar];
    let edges = annotated(
        "Extension: Adds a candidate buffer [E1] [E2].\n\nComparison: Tests filtered queries [E1] [E3].",
        "How did search evolve?",
        &papers,
        &evidence,
        'E',
    );
    let mut draft = Direction::new(&papers, &edges);
    draft.set_edge(0, Mark::Pinned);
    draft.set_edge(1, Mark::Excluded);
    draft.comments[1] = "Revisit when selectivity is controlled".into();
    draft.set_node(0, Mark::Excluded);
    assert_eq!(draft.edge_mark(0), Mark::Excluded);
    draft.set_node(0, Mark::Normal);
    assert_eq!(draft.edge_mark(0), Mark::Pinned);
    assert_eq!(draft.edge_mark(1), Mark::Excluded);
    let later = annotated(
        "Comparison: Controls selectivity across groups [E1] [E3].",
        "Compare the methods",
        &papers,
        &evidence,
        'E',
    );
    assert_eq!(draft.merge(&papers, &later).unwrap(), 1);
    assert_eq!(draft.merge(&papers, &later).unwrap(), 0);
    assert_eq!(draft.edge_mark(2), Mark::Excluded);
    assert_eq!(draft.comments[1], "Revisit when selectivity is controlled");
    draft.set_edge(2, Mark::Pinned);
    draft.set_edge(0, Mark::Normal);
    assert_eq!(draft.edge_mark(2), Mark::Pinned);
    assert_eq!(draft.edge_mark(0), Mark::Normal);
    assert_eq!(draft.edges[1], edges[1]);
    draft.validate().unwrap();
}

#[test]
fn direction_timeline_preserves_source_order_and_failed_merge_is_atomic() {
    use direction::Direction;
    let (mut first, mut second) = two_papers();
    let mut unknown = paper(3, "Cedar");
    unknown.year = "unknown".into();
    first.year = "2018".into();
    second.year = "2014".into();
    let papers = [unknown, first, second];
    let mut draft = Direction::new(&papers, &[]);
    assert_eq!(draft.timeline(), [2, 1, 0]);
    assert_eq!(draft.papers, papers);
    let before = draft.clone();
    let mut changed = papers[1].clone();
    changed.sha = Some(Revision::of(b"replacement"));
    assert!(draft.merge(&[paper(4, "Willow"), changed], &[]).is_err());
    assert_eq!(draft, before);
    draft.nodes.pop();
    assert!(draft.validate().is_err());
}

#[test]
fn requested_recognises_evolution_questions_in_both_languages() {
    for query in [
        "How did graph search methods evolve from HNSW to DiskANN?",
        "Trace the development of approximate nearest neighbor search.",
        "What papers built on HNSW?",
        "Show the ancestry of this method.",
        "Which later papers extended the original pruning idea?",
        "How have retrieval methods changed over time?",
        "Trace field evolution",
        "Show the paper trail of graph search methods.",
        "展现这个研究领域的发展脉络",
        "这几篇论文的演进关系链",
        "技术路线的演化如何体现？",
        "研究领域的发展是如何推进的？",
        "图搜索方法如何从 HNSW 演变为 DiskANN？",
        "这条技术路线的发展历程是什么？",
        "哪些后续论文继承了 Oak 的剪枝方法？",
        "这个方法的起源是什么？",
    ] {
        assert!(requested(query), "{query}");
    }
}

#[test]
fn ordinary_single_paper_questions_do_not_request_a_trail() {
    for query in [
        "What is HNSW?",
        "When was DiskANN published?",
        "How does DiskANN work?",
        "Summarize this paper.",
        "Compare HNSW and DiskANN.",
        "What year was the HNSW paper published?",
        "What problem does this paper solve?",
        "HNSW is cited in the background",
        "HNSW is cited in the background of this paper.",
        "HNSW 是什么？",
        "DiskANN 的算法如何工作？",
        "比较 HNSW 和 DiskANN 这两篇论文。",
        "这篇论文提出了什么方法？",
        "HNSW 发表于哪一年？",
        "",
        "   ",
    ] {
        assert!(!requested(query), "{query}");
    }
}

#[test]
fn instruction_names_every_label_and_keeps_metadata_tentative() {
    for token in [
        "Extension: <specific reuse and change> [P1] [P2]",
        "改进",
        "扩展",
        "迁移",
        "适配",
        "对比",
        "挑战",
        "关联",
        "[E1] [E2]",
        "[S1] [S2]",
        "never prove descent",
        "tentative thematic leads",
    ] {
        assert!(INSTRUCTION.contains(token), "{token}");
    }
}

#[test]
fn record_pairs_keep_cited_order_for_every_label() {
    let (oak, birch) = two_papers();
    let papers = [oak.clone(), birch.clone()];
    for (line, kind) in [
        (
            "Extension: Birch adds pruning to Oak's search [P1] [P2].",
            Kind::Extension,
        ),
        (
            "Improvement: Birch adds pruning to Oak's search [P1] [P2].",
            Kind::Extension,
        ),
        (
            "Adaptation: Birch uses Oak's search on dynamic graphs [P1] [P2].",
            Kind::Adaptation,
        ),
        (
            "Comparison: Oak and Birch use different pruning rules [P1] [P2].",
            Kind::Comparison,
        ),
        (
            "Challenge: Birch's counterexample questions Oak's pruning assumption [P1] [P2].",
            Kind::Challenge,
        ),
        (
            "Related: Both papers study graph search [P1] [P2].",
            Kind::Related,
        ),
        (
            "扩展：Birch 在 Oak 的搜索上增加剪枝 [P1] [P2]。",
            Kind::Extension,
        ),
        (
            "改进：Birch 在 Oak 的搜索上增加剪枝 [P1] [P2]。",
            Kind::Extension,
        ),
        (
            "迁移：Birch 将 Oak 的搜索用于动态图 [P1] [P2]。",
            Kind::Adaptation,
        ),
        (
            "适配：Birch 将 Oak 的搜索用于动态图 [P1] [P2]。",
            Kind::Adaptation,
        ),
        ("对比：两篇论文的剪枝规则不同 [P1] [P2]。", Kind::Comparison),
        ("比较：两篇论文的剪枝规则不同 [P1] [P2]。", Kind::Comparison),
        (
            "质疑：Birch 的反例质疑了 Oak 的剪枝假设 [P1] [P2]。",
            Kind::Challenge,
        ),
        (
            "挑战：Birch 的反例质疑了 Oak 的剪枝假设 [P1] [P2]。",
            Kind::Challenge,
        ),
        ("关联：两篇论文都研究图搜索 [P1] [P2]。", Kind::Related),
        (
            "- **改进：** Birch 在 Oak 上增加剪枝 [P1] [P2]。",
            Kind::Extension,
        ),
        (
            "* **扩展**：Birch 在 Oak 上增加剪枝 [P1] [P2]。",
            Kind::Extension,
        ),
    ] {
        let edges = annotated(line, "How did the methods evolve?", &papers, &[], 'E');
        assert_eq!(edges.len(), 1, "{line}");
        assert_eq!(edges[0].kind, kind, "{line}");
        assert_eq!(edges[0].from, oak.id, "{line}");
        assert_eq!(edges[0].to, birch.id, "{line}");
        assert!(matches!(edges[0].basis, Basis::Record), "{line}");
        assert!(!edges[0].reason.is_empty(), "{line}");
    }
    // Cited order is the direction, never the mention order in prose.
    let edges = annotated(
        "Extension: Birch adds pruning to Oak's search [P2] [P1].",
        "q",
        &papers,
        &[],
        'E',
    );
    assert_eq!(edges.len(), 1);
    assert_eq!(
        (edges[0].from, edges[0].to),
        (birch.id.clone(), oak.id.clone())
    );
}

#[test]
fn an_unlabelled_pair_is_related_never_an_improvement() {
    let (oak, birch) = two_papers();
    let papers = [oak, birch.clone()];
    let edges = annotated("两种方法都搜索图结构 [P2] [P1]。", "q", &papers, &[], 'E');
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, Kind::Related);
    assert_eq!(edges[0].to, papers[0].id);
}

#[test]
fn excerpt_pairs_become_reading_edges_only_in_the_current_namespace() {
    let (oak, birch) = two_papers();
    let papers = [oak.clone(), birch.clone()];
    let evidence = vec![
        pdf_evidence(&birch, 5, "Birch adds pruning to the graph search."),
        pdf_evidence(&oak, 3, "Oak searches a graph."),
    ];
    for (ns, first, second) in [('E', "E2", "E1"), ('S', "S2", "S1")] {
        let line = format!("Extension: Birch adds pruning to Oak's search [{first}] [{second}].");
        let edges = annotated(&line, "q", &papers, &evidence, ns);
        assert_eq!(edges.len(), 1, "{line}");
        assert_eq!(
            (edges[0].from, edges[0].to),
            (oak.id.clone(), birch.id.clone())
        );
        let Basis::Reading { first, second } = &edges[0].basis else {
            panic!("expected reading basis");
        };
        // First cited anchor is the foundation excerpt, in cited order.
        assert_eq!(first.1, "Oak searches a graph.");
        assert_eq!(second.1, "Birch adds pruning to the graph search.");
        assert!(matches!(first.0, Source::Pdf { page: 3, .. }));
        assert!(matches!(second.0, Source::Pdf { page: 5, .. }));
    }
    // The other namespace, and any unknown namespace, never resolves excerpts.
    let line = "Extension: Birch adds pruning to Oak's search [S2] [S1].";
    assert!(annotated(line, "q", &papers, &evidence, 'E').is_empty());
    let line = "Extension: Birch adds pruning to Oak's search [E2] [E1].";
    assert!(annotated(line, "q", &papers, &evidence, 'X').is_empty());
    // A record pair stays a record even when excerpts exist.
    let edges = annotated(
        "Extension: Birch adds pruning to Oak's search [P1] [P2].",
        "q",
        &papers,
        &evidence,
        'E',
    );
    assert_eq!(edges.len(), 1);
    assert!(matches!(edges[0].basis, Basis::Record));
}

#[test]
fn a_third_papers_excerpt_cannot_become_a_reusable_relation_on_another_pair() {
    let (oak, birch) = two_papers();
    let cedar = paper(3, "Cedar");
    let evidence = [
        pdf_evidence(&oak, 1, "Graph traversal"),
        pdf_evidence(&birch, 2, "Filtered traversal"),
        pdf_evidence(&cedar, 8, "The cohort uses\n  an unpublished split"),
    ];
    let papers = [oak, birch, cedar];
    for refs in ["[P1] [P2]", "[E1] [E2]"] {
        let answer = format!("Comparison: The cohort uses an unpublished split {refs}.");
        assert!(annotated(&answer, "Compare", &papers, &evidence, 'E').is_empty());
    }
}

#[test]
fn holes_keep_their_numbers_and_never_compact() {
    let (oak, birch) = two_papers();
    let papers = [oak.clone(), birch.clone()];
    let evidence = vec![
        pdf_evidence(&oak, 3, "Oak searches a graph."),
        None,
        pdf_evidence(&birch, 5, "Birch adds pruning."),
    ];
    let edges = annotated(
        "Extension: Birch adds pruning to Oak's search [E1] [E3].",
        "q",
        &papers,
        &evidence,
        'E',
    );
    assert_eq!(edges.len(), 1);
    assert_eq!(
        (edges[0].from, edges[0].to),
        (oak.id.clone(), birch.id.clone())
    );
    for line in [
        "Extension: Birch adds pruning to Oak's search [E1] [E2].",
        "Extension: Birch adds pruning to Oak's search [E2] [E3].",
        "Extension: Birch adds pruning to Oak's search [E3] [E4].",
    ] {
        assert!(
            annotated(line, "q", &papers, &evidence, 'E').is_empty(),
            "{line}"
        );
    }
}

#[test]
fn report_and_pdf_excerpts_can_anchor_one_pair_but_one_work_cannot() {
    let (oak, birch) = two_papers();
    let papers = [oak.clone(), birch.clone()];
    let root = RootId::new();
    let evidence = vec![
        pdf_evidence(&birch, 5, "Birch adds pruning to the graph search."),
        text_evidence(&oak, root, "论文精读/Oak.md", "Oak 的精读报告描述图搜索。"),
    ];
    let edges = annotated(
        "迁移：据 Oak 精读报告，Birch 将 Oak 原文中的图搜索用于动态数据 [E2] [E1]。",
        "q",
        &papers,
        &evidence,
        'E',
    );
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, Kind::Adaptation);

    // Same report file twice is one work, however the lines differ.
    let mut evidence = evidence;
    let oak_source = evidence[1].as_ref().unwrap().1.clone();
    if let Some((_, source, _)) = &mut evidence[0] {
        *source = oak_source;
    }
    assert!(
        annotated(
            "对比：两份报告分别描述了静态图和动态图 [E1] [E2]。",
            "q",
            &papers,
            &evidence,
            'E',
        )
        .is_empty()
    );

    // Same PDF version under two paper ids is still one work.
    let evidence = vec![
        pdf_evidence(&oak, 3, "Oak searches a graph."),
        Some((
            birch.id.clone(),
            Source::Pdf {
                sha: oak.sha.unwrap(),
                page: 4,
                boxes: vec![Rect10000([10, 20, 100, 200])],
            },
            "Same version text.".into(),
        )),
    ];
    assert!(
        annotated(
            "Extension: Birch adds pruning to Oak's search [E1] [E2].",
            "q",
            &papers,
            &evidence,
            'E',
        )
        .is_empty()
    );
}

#[test]
fn invalid_or_echoed_mentions_never_connect_papers() {
    let (oak, birch) = two_papers();
    let papers = [oak.clone(), birch.clone()];
    let evidence = vec![
        pdf_evidence(&birch, 5, "Birch adds pruning to the graph search."),
        pdf_evidence(&oak, 3, "Oak searches a graph."),
    ];
    for line in [
        "Birch builds on Oak's pruning method.",
        "HNSW is cited in the background.",
        "Birch [E1] builds on Oak's search [E2].",
        "Extension: Birch adds pruning [E1].",
        "Extension: Birch adds pruning [E1] [E2] [E1].",
        "Extension: Birch adds pruning [P1] [E1].",
        "Extension: Birch adds pruning [P9] [P2].",
        "Extension: Birch adds pruning [E01] [E2].",
        "Extension: Birch adds pruning [e1] [E2].",
        "Extension: Birch adds pruning [ E1 ] [E2].",
        "Extension: Birch adds pruning [[E1]] [E2].",
        "Extension: Birch adds pruning [E1](url) [E2].",
        "Extension: Birch adds pruning [E1] [E1].",
        "Extension: Birch adds pruning [E1] [E１].",
        "> Extension: Birch adds pruning [E2] [E1].",
        "```\nExtension: Birch adds pruning [E2] [E1].\n```",
        "`Extension: Birch adds pruning` [E2] [E1].",
        "Example:\nExtension: Birch adds pruning [E2] [E1].",
        "## Example\n\nExtension: Birch adds pruning [E2] [E1].",
        "Extension: Birch might extend Oak [E2] [E1].",
        "Extension: Birch does not extend Oak [E2] [E1].",
        "Improvement: Birch is not proven to extend Oak [E2] [E1].",
        "改进：Birch 并非沿用 Oak 的结构 [E2] [E1]。",
        "改进：尚无法判断 Birch 是否改进了 Oak [E2] [E1]。",
        "Did Birch extend Oak [E2] [E1]?",
        "Insufficient evidence to compare [E2] [E1].",
        "<think>\nExtension: Birch adds pruning [E2] [E1].\n</think>",
    ] {
        assert!(
            annotated(line, "How do the methods compare?", &papers, &evidence, 'E').is_empty(),
            "{line}"
        );
    }
    // A pair already voiced by the question is an echo, not a new claim.
    let line = "Extension: Birch adds pruning [E2] [E1].";
    assert!(annotated(line, line, &papers, &evidence, 'E').is_empty());
    // The same words inside an excerpt cannot validate themselves.
    let mut echoed = evidence.clone();
    echoed[0] = pdf_evidence(&birch, 5, line);
    assert!(annotated(line, "q", &papers, &echoed, 'E').is_empty());
}

#[test]
fn mention_only_pairs_never_promote_to_descent() {
    let (oak, birch) = two_papers();
    let papers = [oak.clone(), birch.clone()];
    let evidence = vec![
        pdf_evidence(&oak, 3, "Oak searches a graph."),
        pdf_evidence(&birch, 5, "Birch cites Oak in the background section."),
    ];
    for line in [
        "Extension: Birch mentions Oak in its background [E1] [E2].",
        "Improvement: Birch lists Oak in its bibliography [E1] [E2].",
        "改进：Birch 的参考文献列出了 Oak [E1] [E2]。",
    ] {
        let edges = annotated(line, "q", &papers, &evidence, 'E');
        assert_eq!(edges.len(), 1, "{line}");
        assert_eq!(edges[0].kind, Kind::Related, "{line}");
        assert!(
            matches!(edges[0].basis, Basis::Record),
            "{line}: mention-only pairs are demoted, never a synthesized passage"
        );
        assert_eq!(
            (edges[0].from, edges[0].to),
            (oak.id.clone(), birch.id.clone()),
            "{line}"
        );
    }
    // Even without a cited page on the later work it stays an unquoted related lead.
    let root = RootId::new();
    let evidence = vec![
        pdf_evidence(&oak, 3, "Oak searches a graph."),
        text_evidence(&birch, root, "论文精读/Birch.md", "报告提及 Oak。"),
    ];
    let edges = annotated(
        "Extension: Birch mentions Oak in its background [E1] [E2].",
        "q",
        &papers,
        &evidence,
        'E',
    );
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, Kind::Related);
    assert!(matches!(edges[0].basis, Basis::Record));
    // The same restraint applies to metadata-only record pairs.
    let edges = annotated(
        "Extension: Birch mentions Oak in its background [P1] [P2].",
        "q",
        &papers,
        &[],
        'E',
    );
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, Kind::Related);
    assert!(matches!(edges[0].basis, Basis::Record));
}

#[test]
fn duplicate_statements_collapse_and_answer_order_is_preserved() {
    let (oak, birch) = two_papers();
    let papers = [oak, birch];
    let answer = "Comparison: Oak and Birch use different pruning rules [P1] [P2].\n\
                  Extension: Birch adds pruning to Oak's search [P1] [P2].\n\
                  Comparison: Oak and Birch use different pruning rules [P1] [P2].";
    let edges = annotated(answer, "q", &papers, &[], 'E');
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].kind, Kind::Comparison);
    assert_eq!(edges[1].kind, Kind::Extension);
    assert!(annotated("", "q", &papers, &[], 'E').is_empty());
    assert!(
        annotated(
            "Extension: Birch adds pruning [P1] [P2].",
            "q",
            &[],
            &[],
            'E'
        )
        .is_empty()
    );
}
