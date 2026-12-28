use rd_core::*;
use rd_research::*;

fn report() -> NoteInput {
    NoteInput {
        vault: RootId::new(),
        project: "vector-index-frontier".into(),
        kind: NoteKind::Report,
        name: "索引探索".into(),
        body: "查询吞吐量为 3200。".into(),
        report: ReportFields {
            title: "Index: a study".into(),
            domain: "向量检索".into(),
            scheme_name: "ExampleIndex".into(),
            authors: vec!["A. Li".into()],
            venue: "Demo".into(),
            year: "2025".into(),
            has_code: Some(false),
            domain_tags: vec!["图检索".into()],
            core_problem_type: "检索".into(),
            doi: "10.1234/unconfirmed".into(),
            figure: "Table 2".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn new_report_is_complete_without_guessing_code_doi_community_or_results() {
    let mut input = report();
    let change = draft_note(&input, &[]).unwrap();
    assert_eq!(
        change.file.path,
        RelPath::new("论文精读/向量检索/2025-Demo-ExampleIndex.md").unwrap()
    );
    assert!(change.before.is_none());
    let text = change.after;
    for expected in [
        "title: \"Index: a study\"",
        "scheme_name:",
        "authors:",
        "year: 2025",
        "venue:",
        "alphaxiv_url:",
        "domain_tags:",
        "core_problem_type:",
        "has_code: false",
        "status: 待精读",
        "0. 速览与 alphaxiv 社区视角",
        "1. 问题背景与直观场景",
        "2. 从一般解法到作者思路的演进推导",
        "3. 方案完整细节与端到端流程",
        "4. 实验设置与核心结果图解",
        "5. 临界分析与科研启发",
        "6. VikingDB 多视角检索摘要区",
        "身份与出处",
        "核心问题画像",
        "核心方案与创新点",
        "适用场景与工程边界",
        "关键实验结论",
        "未取图",
        "Table 2",
        "[未验证] 查询吞吐量为 3200。",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
    assert!(!text.contains("暂无有效社区讨论"));
    assert!(!text.contains("doi:"));
    assert_eq!(project_links(&text).unwrap(), ["vector-index-frontier"]);
    input.report.community = Community::NoDiscussion;
    input.report.doi_confirmed = true;
    let checked = draft_note(&input, &[]).unwrap().after;
    assert!(checked.contains("暂无有效社区讨论"));
    assert!(checked.contains("doi:"));
    input.report.has_code = None;
    assert!(draft_note(&input, &[]).is_err());
}

#[test]
fn old_hand_edits_and_status_survive_a_selected_edit_including_bom_and_crlf() {
    let original = "---\nstatus: 已略读 # 手改\n---\n不要修改这一段\n旧结论\n";
    let file = FileRef {
        root: RootId::new(),
        path: RelPath::new("论文精读/自选.md").unwrap(),
    };
    let sha = Revision::of(format!("\u{feff}{}", original.replace('\n', "\r\n")).as_bytes());
    let doc = Document {
        file,
        text: original.into(),
        revision: Some(sha),
        bom: true,
        crlf: true,
    };
    let change =
        replace_selection(&doc, LineSpan { start: 5, end: 5 }, "旧结论", "新结论").unwrap();
    assert_eq!(change.before, Some(sha));
    assert_eq!(
        change.after,
        "\u{feff}---\r\nstatus: 已略读 # 手改\r\n---\r\n不要修改这一段\r\n新结论\r\n"
    );
    assert!(replace_selection(&doc, LineSpan { start: 5, end: 5 }, "不要修改", "").is_err());
    assert!(replace_selection(&doc, LineSpan { start: 2, end: 2 }, "已略读", "已精读").is_err());
}

#[test]
fn idea_to_experiment_creates_a_separate_proposal_and_carries_portable_sources() {
    let mut input = NoteInput {
        kind: NoteKind::Idea,
        name: "索引优化".into(),
        project: "课题甲".into(),
        body: "调节候选规模可能降低开销".into(),
        next_action: "验证相同召回率的延迟".into(),
        links: vec!["原文笔记".into()],
        ..Default::default()
    };
    let sha = Revision::of(b"pdf");
    let evidence = Evidence {
        id: EvidenceId::new(),
        verified: false,
        excerpt: "results".into(),
        source: Source::Pdf {
            sha,
            page: 5,
            boxes: vec![Rect10000([1, 20, 300, 440])],
        },
    };
    input.pdf_keys.insert(sha, "Index_paper".into());
    let idea = draft_note(&input, std::slice::from_ref(&evidence)).unwrap();
    assert!(idea.after.contains("status: raw"));
    for field in [
        "type: idea",
        "hypothesis:",
        "next_action:",
        "evidence:",
        "project:",
        "tags:",
        "[[原文笔记]]",
        "[推断]",
    ] {
        assert!(idea.after.contains(field));
    }
    let anchor = parse_marker(
        idea.after
            .lines()
            .find(|s| s.starts_with("<!-- rd:"))
            .unwrap(),
    )
    .unwrap();
    assert!(matches!(anchor, PortableAnchor::Pdf {page: 5, sha: s, ..} if s == sha));
    input.kind = NoteKind::Experiment;
    let plan = draft_note(&input, &[evidence]).unwrap();
    assert_ne!(idea.file, plan.file);
    assert!(plan.before.is_none());
    assert!(plan
        .after
        .contains("type: experiment-design\nstatus: proposed"));
    assert!(!plan.after.contains("status: completed"));
    input.name = "../另一课题".into();
    assert!(draft_note(&input, &[]).is_err());
}

#[test]
fn a_summary_or_an_unrelated_verified_metric_cannot_ground_a_number() {
    let mut input = report();
    input.body = "[S1] 吞吐量 3200。".into();
    let mut e = Evidence {
        id: EvidenceId::new(),
        verified: true,
        excerpt: "3200".into(),
        source: Source::Text {
            file: FileRef {
                root: input.vault,
                path: RelPath::new("论文精读/摘要.md").unwrap(),
            },
            sha: Revision::of(b"summary"),
            lines: LineSpan { start: 1, end: 1 },
        },
    };
    assert!(draft_note(&input, &[e.clone()])
        .unwrap()
        .after
        .contains("[未验证] [S1] 吞吐量 3200"));
    e.source = Source::Run {
        id: RunId::new(),
        stream: Stream::Stdout,
        sha: Revision::of(b"log"),
        lines: LineSpan { start: 7, end: 7 },
    };
    e.excerpt = "qps: 32001".into();
    assert!(draft_note(&input, &[e.clone()])
        .unwrap()
        .after
        .contains("[未验证] [S1] 吞吐量 3200"));
    e.excerpt = "qps: 3200".into();
    assert!(!draft_note(&input, &[e])
        .unwrap()
        .after
        .contains("[未验证] [S1] 吞吐量 3200"));
}

#[test]
fn project_links_only_come_from_explicit_frontmatter() {
    assert_eq!(
        project_links("\u{feff}---\r\nproject: vector-index-frontier  # old\r\n---\r\n").unwrap(),
        ["vector-index-frontier"]
    );
    assert_eq!(
        project_links("---\nprojects: [\"[[课题甲]]\", \"课题乙\"]\n---\n").unwrap(),
        ["课题甲", "课题乙"]
    );
    assert!(project_links("---\nproject: \"\"\n---\nproject: other\n")
        .unwrap()
        .is_empty());
    assert!(project_links("正文\nproject: other\n").unwrap().is_empty());
    assert!(project_links("---\nproject: null\n---\n")
        .unwrap()
        .is_empty());
    assert_eq!(
        project_links("---\nproject: \"null\"\n---\n").unwrap(),
        ["null"]
    );
    assert!(project_links("---\nproject: [oops\n").is_err());
}
