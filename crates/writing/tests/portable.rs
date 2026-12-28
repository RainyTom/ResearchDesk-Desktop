use rd_core::*;
use rd_writing::*;

fn manuscript_note() -> FileRef {
    FileRef {
        root: RootId::new(),
        path: RelPath::new("研究概念/中文--节点.md").unwrap(),
    }
}

#[test]
fn moved_note_has_no_old_root_or_inherited_authority() {
    let bytes = "一行\r\n图索引\r\n".as_bytes();
    let old = manuscript_note();
    let local = manuscript_note();
    let source = Source::Text {
        file: old.clone(),
        sha: Revision::of(bytes),
        lines: LineSpan { start: 2, end: 2 },
    };
    for mode in [Mode::Markdown, Mode::Latex] {
        let anchor = portable(&source, None).unwrap();
        let line = marker_line(&anchor, mode);
        assert!(!line.contains(&old.root.to_string()));
        assert!(!line.contains("研究概念"));
        assert_eq!(parse_marker(&line).unwrap(), anchor);
        let bound = bind(
            &anchor,
            Candidate::Text {
                file: &local,
                bytes,
            },
        )
        .unwrap();
        assert!(!bound.verified);
        assert_eq!(bound.excerpt, "图索引");
        assert!(matches!(bound.source, Source::Text { file, .. } if file == local));
        assert!(bind(
            &anchor,
            Candidate::Text {
                file: &local,
                bytes: b"changed"
            }
        )
        .is_err());
    }
}

#[test]
fn pdf_requires_matching_bytes_and_an_existing_one_based_page() {
    let sha = Revision::of(b"revision A");
    let boxes = vec![
        Rect10000([100, 200, 400, 350]),
        Rect10000([100, 360, 390, 480]),
    ];
    let source = Source::Pdf {
        sha,
        page: 3,
        boxes,
    };
    let a = portable(&source, Some("Search2018_abcd1234")).unwrap();
    assert!(bind(
        &a,
        Candidate::Pdf {
            sha: Revision::of(b"revision B"),
            pages: 3
        }
    )
    .is_err());
    assert!(bind(&a, Candidate::Pdf { sha, pages: 2 }).is_err());
    let bound = bind(&a, Candidate::Pdf { sha, pages: 3 }).unwrap();
    assert_eq!(bound.source, source);
    assert!(!bound.verified);
    assert_eq!(
        insert_citation("Search2018_abcd1234", Mode::Markdown).unwrap(),
        "[@Search2018_abcd1234]"
    );
    assert_eq!(
        insert_citation("Search2018_abcd1234", Mode::Latex).unwrap(),
        r"\cite{Search2018_abcd1234}"
    );
    assert!(insert_citation("x}\\input{file", Mode::Latex).is_err());
}

#[test]
fn artifacts_need_exact_run_stream_full_digest_and_line_range() {
    let id = RunId::new();
    let stream = Stream::Artifact(RelPath::new("汇总/实验--明细.csv").unwrap());
    let bytes = b"k,recall\n4,0.75\n4,1.00\n";
    let sha = Revision::of(bytes);
    let lines = LineSpan { start: 2, end: 3 };
    let source = Source::Run {
        id,
        stream: stream.clone(),
        sha,
        lines,
    };
    let a = parse_marker(&marker_line(
        &portable(&source, None).unwrap(),
        Mode::Markdown,
    ))
    .unwrap();
    let mut rebound = bind(
        &a,
        Candidate::Run {
            id,
            stream: &stream,
            bytes,
        },
    )
    .unwrap();
    assert_eq!(rebound.excerpt, "4,0.75\n4,1.00");
    assert!(evidence_paragraph(&rebound, None, Mode::Markdown).is_err());
    rebound.verified = true;
    assert!(evidence_paragraph(&rebound, None, Mode::Markdown)
        .unwrap()
        .contains("lines=2:3"));
    assert!(bind(
        &a,
        Candidate::Run {
            id: RunId::new(),
            stream: &stream,
            bytes
        }
    )
    .is_err());
    assert!(bind(
        &a,
        Candidate::Run {
            id,
            stream: &Stream::Stdout,
            bytes
        }
    )
    .is_err());
    assert!(bind(
        &a,
        Candidate::Run {
            id,
            stream: &stream,
            bytes: b"changed\n4,0.75\n4,1.00\n"
        }
    )
    .is_err());
    let out_of_range = PortableAnchor::Run {
        id,
        stream: stream.clone(),
        sha,
        lines: LineSpan { start: 3, end: 4 },
    };
    assert!(bind(
        &out_of_range,
        Candidate::Run {
            id,
            stream: &stream,
            bytes
        }
    )
    .is_err());
}

#[test]
fn only_complete_non_code_markers_bind_to_the_prior_paragraph() {
    let a = PortableAnchor::Text {
        name: "起点.md".into(),
        sha: Revision::of(b"note"),
        lines: LineSpan { start: 1, end: 1 },
    };
    let b = PortableAnchor::Run {
        id: RunId::new(),
        stream: Stream::Stdout,
        sha: Revision::of(b"raw"),
        lines: LineSpan { start: 3, end: 3 },
    };
    let x = marker_line(&a, Mode::Markdown);
    let y = marker_line(&b, Mode::Markdown);
    let text = format!(
        "```md\n{x}\n```\n\n    {x}\n\n有前缀 {x}\n\n第一行\n第二行\n{x}\n{y}\n<!-- rd:v9 unknown -->\n<!-- rd:v1 broken -->\n"
    );
    let scan = scan_markers(&text, Mode::Markdown);
    assert_eq!(scan.issues, [13, 14]);
    assert_eq!(scan.markers.len(), 2);
    assert_eq!(scan.markers[0].anchor, a);
    assert_eq!(scan.markers[1].anchor, b);
    assert_eq!(scan.markers[0].paragraph, scan.markers[1].paragraph);
    let edited = scan_markers(&text.replace("第一行", "已修改"), Mode::Markdown);
    assert!(edited.markers[0].needs_review(&scan.markers));
    assert!(!edited.markers[0].needs_review(&edited.markers));
    assert!(edited.markers[0].needs_review(&[]));
    let tex = marker_line(&a, Mode::Latex);
    let literal = format!("\\begin{{verbatim}}\n{tex}\n\\end{{verbatim}}\n结论\n{tex}\n");
    let result = scan_markers(&literal, Mode::Latex);
    assert_eq!(result.markers.len(), 1);
    assert_eq!(result.markers[0].line, 5);
}
