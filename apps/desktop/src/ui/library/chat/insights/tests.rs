use super::*;
use crate::flow::discussions::{Anchor, Origin};
use rd_core::{
    FileRef, LineSpan, ProjectId, Rect10000, RelPath, Revision, RootId, TaskId, WorkspaceId,
};

fn comparison(answer: &str) -> Discussion {
    let pdf = |ordinal, text: &str| Anchor {
        ordinal: Some(ordinal),
        source: Source::Pdf {
            sha: Revision::of(text.as_bytes()),
            page: 3,
            boxes: vec![Rect10000([10, 20, 100, 200])],
        },
        excerpt: text.into(),
    };
    Discussion {
        id: TaskId::new(),
        workspace: WorkspaceId::new(),
        project: None,
        origin: Origin::Library,
        query: "Compare the graph methods.".into(),
        answer: answer.into(),
        model: "Reviewed".into(),
        anchors: vec![
            pdf(7, "Birch adds pruning to Oak's graph search."),
            pdf(2, "Oak searches a graph."),
        ],
    }
}

#[test]
fn sparse_tokens_point_to_the_original_anchors_in_deliberate_order() {
    let turn = comparison(
        "Extension: Birch adds pruning to Oak's search [E2] [E7].\n\n两种方法都搜索图结构 [E7] [E2]。",
    );
    let edges = claims(&turn);
    assert_eq!(edges.len(), 2);
    assert_eq!(
        (edges[0].from, edges[0].to, edges[0].kind),
        (1, 0, Kind::Extends)
    );
    assert!(edges[0].reason.contains("pruning"));
    assert_eq!(
        (edges[1].from, edges[1].to, edges[1].kind),
        (0, 1, Kind::Related)
    );
    for (text, kind) in [
        ("改进：Birch 为 Oak 增加剪枝 [E2][E7]。", Kind::Extends),
        (
            "迁移：Birch 将 Oak 的搜索用于动态图 [E2] [E7]。",
            Kind::Adapts,
        ),
        (
            "Comparison: Oak and Birch use different pruning rules. [E2] [E7]",
            Kind::Compares,
        ),
        (
            "质疑：Birch 的反例质疑了 Oak 的剪枝假设 [E2] [E7]。",
            Kind::Challenges,
        ),
    ] {
        let edges = claims(&comparison(text));
        assert_eq!(edges.len(), 1, "{text}");
        assert_eq!((edges[0].from, edges[0].to, edges[0].kind), (1, 0, kind));
    }
}

#[test]
fn separate_shared_reading_reports_can_support_an_attributed_comparison() {
    let mut turn = comparison("对比：两份精读报告分别描述了静态图和动态图 [E2] [E7]。");
    let root = RootId::new();
    for (anchor, name) in turn.anchors.iter_mut().zip(["Birch", "Oak"]) {
        anchor.source = Source::Text {
            file: FileRef {
                root,
                path: RelPath::new(format!("论文精读/{name}.md")).unwrap(),
            },
            sha: Revision::of(name.as_bytes()),
            lines: LineSpan { start: 2, end: 2 },
        };
    }
    let edges = claims(&turn);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, Kind::Compares);
    let source = turn.anchors[0].source.clone();
    turn.anchors[1].source = source;
    let Source::Text { lines, .. } = &mut turn.anchors[1].source else {
        unreachable!()
    };
    *lines = LineSpan { start: 4, end: 5 };
    assert!(claims(&turn).is_empty());
    let Source::Text { file, .. } = &mut turn.anchors[1].source else {
        unreachable!()
    };
    file.path = RelPath::new("研究概念/Oak.md").unwrap();
    assert!(claims(&turn).is_empty());
}

#[test]
fn a_reading_report_and_a_pdf_keep_their_attribution_and_foundation_order() {
    let mut turn =
        comparison("迁移：据 Birch 精读报告，Birch 将 Oak 原文中的图搜索用于动态数据 [E2] [E7]。");
    turn.anchors[0].source = Source::Text {
        file: FileRef {
            root: RootId::new(),
            path: RelPath::new("论文精读/Birch.md").unwrap(),
        },
        sha: Revision::of(b"Birch report"),
        lines: LineSpan { start: 2, end: 2 },
    };
    let edges = claims(&turn);
    assert_eq!(edges.len(), 1);
    assert_eq!(
        (edges[0].from, edges[0].to, edges[0].kind),
        (1, 0, Kind::Adapts)
    );
    assert!(edges[0].reason.contains("Birch 精读报告"));
    turn.answer =
        "Comparison: The Birch report and the Oak paper both describe graph search [E7] [E2]."
            .into();
    let edges = claims(&turn);
    assert_eq!(edges.len(), 1);
    assert_eq!(
        (edges[0].from, edges[0].to, edges[0].kind),
        (0, 1, Kind::Compares)
    );
    let Source::Text { file, .. } = &mut turn.anchors[0].source else {
        unreachable!()
    };
    file.path = RelPath::new("研究概念/Birch.md").unwrap();
    assert!(claims(&turn).is_empty());
}

#[test]
fn list_and_strong_labels_preserve_direction_but_quotes_and_code_are_not_claims() {
    for prefix in ["- 改进：", "- **改进：** ", "* **改进**：", "**改进：**"] {
        let text = format!("{prefix}Birch 在 Oak 上增加剪枝 [E2] [E7]。");
        let edges = claims(&comparison(&text));
        assert_eq!(edges.len(), 1, "{text}");
        assert_eq!(
            (edges[0].from, edges[0].to, edges[0].kind),
            (1, 0, Kind::Extends)
        );
        assert_eq!(edges[0].reason, "Birch 在 Oak 上增加剪枝");
    }
    for text in [
        "> - **改进：** Birch 在 Oak 上增加剪枝 [E2] [E7]。",
        "- “Birch 在 Oak 上增加剪枝” [E2] [E7]。",
        "示例：\n- **改进：** Birch 在 Oak 上增加剪枝 [E2] [E7]。",
        "```\n- **改进：** Birch 在 Oak 上增加剪枝 [E2] [E7]。\n```",
        "- `改进：` Birch 在 Oak 上增加剪枝 [E2] [E7]。",
        "- **改进：** Birch 可能在 Oak 上增加剪枝 [E2] [E7]。",
    ] {
        assert!(claims(&comparison(text)).is_empty(), "{text}");
    }
}

#[test]
fn a_directional_label_does_not_override_a_denial_or_reservation() {
    for predicate in [
        "并不沿用",
        "不沿用",
        "未采用",
        "无证据表明它沿用",
        "没有沿用",
        "未必沿用",
        "拒绝采用",
    ] {
        let text = format!("改进：Birch {predicate} Oak 的搜索结构 [E2] [E7]。");
        assert!(claims(&comparison(&text)).is_empty(), "{text}");
    }
    for predicate in [
        "does not reuse",
        "never adopts",
        "doesn’t extend",
        "declines to adopt",
        "is unlikely to reuse",
        "is not proven to extend",
    ] {
        let text = format!("Improvement: Birch {predicate} Oak's search structure [E2] [E7].");
        assert!(claims(&comparison(&text)).is_empty(), "{text}");
    }
    for text in [
        "改进：Birch 沿用 Oak 的搜索结构并增加剪枝 [E2] [E7]。",
        "Improvement: Birch reuses Oak's search structure with pruning [E2] [E7].",
    ] {
        let edges = claims(&comparison(text));
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].kind, Kind::Extends);
    }
}

#[test]
fn the_literal_pair_and_visible_assertion_must_be_the_same_occurrence() {
    let text = "Extension: Birch adds pruning [E2] [E7].";
    for answer in [
        format!("```text\n{text}\n```\nExample:\n{text}"),
        format!("> {text}\n\n示例：\n\n{text}"),
        format!("Example:\n{text}\n\n```\n{text}\n```"),
        format!("Example using `Extension`:\n\n{text}"),
        format!("## Example using `Extension`\n\n{text}"),
        format!("## 示例：关系\n\n说明文字\n\n### 例句\n\n{text}"),
        format!("**Example using [Extension](#label):**\n\n{text}"),
        format!("示例：`扩展`：\n\n{text}"),
        format!("`{text}`"),
        format!("<think>\n\n{text}\n\n</think>"),
    ] {
        assert!(claims(&comparison(&answer)).is_empty(), "{answer}");
    }
    for answer in [
        format!("Example:\n{text}\n\n{text}"),
        format!("Here is an example of a query.\n\n{text}"),
        format!("## Example using `Extension`\n\n{text}\n\n## Findings\n\n{text}"),
        format!("```\nExample:\n{text}\n```\n{text}"),
        format!("> Example using `Extension`:\n\n{text}"),
    ] {
        let edges = claims(&comparison(&answer));
        assert_eq!(edges.len(), 1, "{answer}");
        assert_eq!(edges[0].kind, Kind::Extends);
    }
}

#[test]
fn examples_warnings_unpaired_and_malformed_citations_do_not_connect_papers() {
    for text in [
        "Oak searches graphs [E2]. Birch adds pruning [E7].",
        "Oak uses trees [E2], whereas Birch searches graphs [E7].",
        "Extension: Birch adds pruning [E1] [E2].",
        "Extension: Birch adds pruning [E2] [E7] [E7].",
        "Extension: Birch adds pruning [E2] [E7] [P1].",
        "Extension: Birch adds pruning [E02] [E7].",
        "Extension: Birch adds pruning [E2] [E7](url).",
        "Extension: Birch adds pruning `[E2] [E7]`.",
        "`Extension: Birch adds pruning` [E2] [E7].",
        "```text\nExtension: Birch adds pruning [E2] [E7].\n```",
        "> Extension: Birch adds pruning [E2] [E7].",
        "<think>\nExtension: Birch adds pruning [E2] [E7].\n</think>",
        "Example:\nExtension: Birch adds pruning [E2] [E7].",
        "示例：Birch 改进了 Oak [E2] [E7]。",
        "Extension: Birch might extend Oak [E2] [E7].",
        "Extension: Birch does not extend Oak [E2] [E7].",
        "改进：尚无法判断 Birch 是否改进了 Oak [E2] [E7]。",
        "Insufficient evidence to compare [E2] [E7].",
        "Did Birch extend Oak [E2] [E7]?",
        "[E2] [E7]",
    ] {
        assert!(claims(&comparison(text)).is_empty(), "{text}");
    }
    let mut turn = comparison("Comparison: Both reach 84% recall at 12 ms [E2] [E7].");
    turn.anchors[0].excerpt = "84% recall at 19 ms\n71% recall at 12 ms".into();
    turn.anchors[1].excerpt = "84% recall at 12 ms".into();
    assert!(claims(&turn).is_empty());
}

#[test]
fn no_links_from_raw_sources_local_lookups_or_ambiguous_provenance() {
    let text = "Extension: Birch adds pruning to Oak [E2] [E7].";
    let mut turn = comparison("No direct connection.");
    turn.query = text.into();
    turn.anchors[0].excerpt = text.into();
    assert!(claims(&turn).is_empty());
    turn.answer = format!("The supplied example follows.\n{text}");
    assert!(claims(&turn).is_empty());
    turn.answer = text.into();
    assert!(claims(&turn).is_empty());
    turn.answer = format!(
        "E7 · p. 3\n{text}\n\nE2 · p. 3\n{}",
        turn.anchors[1].excerpt
    );
    assert!(claims(&turn).is_empty());
    let mut turn = comparison(text);
    turn.project = Some(ProjectId::new());
    assert!(claims(&turn).is_empty());
    turn.project = None;
    turn.origin = Origin::Project(TaskId::new());
    assert!(claims(&turn).is_empty());
    for ordinal in [None, Some(0), Some(2), Some(u16::MAX)] {
        let mut turn = comparison(text);
        turn.anchors[0].ordinal = ordinal;
        assert!(claims(&turn).is_empty());
    }
    let mut turn = comparison(text);
    turn.anchors[1].source = turn.anchors[0].source.clone();
    let Source::Pdf { page, .. } = &mut turn.anchors[1].source else {
        unreachable!()
    };
    *page += 1;
    assert!(claims(&turn).is_empty());
}
