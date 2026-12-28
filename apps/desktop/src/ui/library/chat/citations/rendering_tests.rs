use super::*;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use rd_core::{Evidence, EvidenceId, FileRef, LineSpan, RelPath, RootId};

fn note() -> Passage {
    Passage {
        paper: None,
        source: Source::Text {
            file: FileRef {
                root: RootId::new(),
                path: RelPath::new("研究概念/private-folder/Graph notes.md").unwrap(),
            },
            sha: Revision::of(b"original"),
            lines: LineSpan { start: 4, end: 6 },
        },
        text: "Notes record 12 ms.".into(),
    }
}

fn turn(answer: &str) -> Exchange {
    let paper = PaperId::new();
    let sha = Revision::of(b"version");
    let evidence = vec![
        Passage {
            paper: Some(paper),
            source: Source::Pdf {
                sha,
                page: 2,
                boxes: vec![],
            },
            text: "Figure 4 compares two methods. Printed [E2] is data.".into(),
        },
        note(),
    ];
    Exchange {
        trail: Default::default(),
        discussion: None,
        details: Default::default(),
        local: false,
        coverage: String::new(),
        query: "methods".into(),
        model: String::new(),
        answer: answer.into(),
        lines: parse(answer, &evidence),
        evidence,
        papers: vec![(paper, Some(sha), "Graph methods".into())],
    }
}

#[test]
fn a_long_note_name_and_its_line_range_remain_identifiable_on_wide_screens() {
    let mut item = note();
    let Source::Text { file, .. } = &mut item.source else {
        unreachable!()
    };
    file.path = RelPath::new("研究概念/HNSW-memory-budget-2025-corrections.md").unwrap();
    let label = excerpt_label(0, &item);
    assert_eq!(label, "E1 · HNSW-memory-budget-2025-corrections · L4–6");
}

#[test]
fn note_source_uses_stem_and_line_span_without_claiming_pdf_evidence() {
    let turn = turn("Latency 12 ms [E2]. Latency 50 ms [E2].");
    assert_eq!(linked_indices(&turn.lines), [1]);
    assert!(!turn.lines[1].warnings.is_empty());
    let label = &turn.lines[0].refs[0].label;
    assert!(label.contains("Graph notes") && label.contains("L4–6"));
    let card = render_evidence_card(&turn, &[None]);
    assert!(!card.contains("private-folder"));
    let note = card.split_once("### [E2]").unwrap().1;
    assert!(note.contains("Graph notes") && note.contains("L4–6"));
    assert!(!note.contains("Target paper") && !note.contains("PDF digest"));
}

#[test]
fn code_and_links_cannot_become_automatic_backlinks() {
    let turn = turn(
        "Example `[E2]`\n\n~~~text\nvalue [E2]\n~~~\n\n[E2](https://example.org)\n\nActual [E1].",
    );
    assert_eq!(linked_indices(&turn.lines), [0]);
}

#[test]
fn plain_line_breaks_do_not_lend_the_next_lines_citation() {
    let turn = turn("Unknown duration 30 ms\nActual duration **12 ms** [E2].");
    assert_eq!(turn.lines.len(), 2);
    assert!(!turn.lines[0].warnings.is_empty());
    assert!(turn.lines[1].warnings.is_empty());
    assert_eq!(linked_indices(&turn.lines), [1]);
}

#[test]
fn active_evidence_never_highlights_an_earlier_claim_after_text_reflow() {
    for preset in typography::Reading::ALL {
        for split in ["\n", ". ", "。"] {
            let source = format!("Unknown 30 ms{split}Actual **12 ms** [E2].");
            let paragraphs = rich::build(&source, false, preset);
            let p = &paragraphs[0];
            let claim = inline::claims(p, false);
            let marker = p.markers[0].start;
            let start = inline::claim_start(&claim, marker);
            assert_eq!(&p.job.text[start..marker], "Actual 12 ms ");
        }
    }
}

#[test]
fn a_private_file_path_in_a_local_excerpt_is_not_copied() {
    let mut turn = turn("Actual [E2].");
    turn.local = true;
    turn.evidence[1].text = r"See C:\private\notes.md for details.".into();
    turn.answer = turn.evidence[1].text.clone();
    let card = render_evidence_card(&turn, &[None]);
    assert!(!card.contains("private"));
    assert!(card.contains("Graph notes"));
}

#[derive(Debug)]
struct Label {
    text: String,
    rect: Rect,
    highlighted: bool,
}

fn draw(
    ctx: &Context,
    width: f32,
    events: Vec<Event>,
    mut render: impl FnMut(&mut Ui) -> Option<usize>,
) -> (Option<usize>, Vec<Label>) {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 880.));
    let input = RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let mut clicked = None;
    let output = ctx.run_ui(input, |ui| clicked = render(ui).or(clicked));
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::Shape::Text(t) = &shape.shape else {
                return None;
            };
            let rect = t.galley.mesh_bounds.translate(t.pos.to_vec2());
            if !rect.is_positive() || !shape.clip_rect.intersects(rect) {
                return None;
            }
            assert!(
                screen.expand(3.).contains_rect(rect),
                "{} clipped at {width}: {rect:?}",
                t.galley.text()
            );
            Some(Label {
                text: t.galley.text().to_owned(),
                rect,
                highlighted: t
                    .galley
                    .job
                    .sections
                    .iter()
                    .any(|s| s.format.background != egui::Color32::TRANSPARENT),
            })
        })
        .collect();
    output.drop_without_applying_deltas();
    (clicked, labels)
}

fn press(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            pressed,
            physical_key: None,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into()
}

fn find<'a>(labels: &'a [Label], prefix: &str) -> &'a Label {
    labels
        .iter()
        .find(|l| l.text.starts_with(prefix))
        .unwrap_or_else(|| panic!("Missing {prefix}: {labels:?}"))
}

#[test]
fn desktop_and_narrow_markers_stay_inline_and_open_exact_note_by_pointer_or_keyboard() {
    let turn =
        turn("## Methods\n\nFast [E2]. Next [E1].\n\n- Short **list**\n\n```txt\ncode [E2]\n```");
    for width in [264., 980.] {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let run = |events| draw(&ctx, width, events, |ui| show(ui, &turn, Some(1)));
        let (_, labels) = run(vec![]);
        let claim = find(&labels, "Fast");
        assert!(claim.highlighted);
        let marker = find(&labels, "E2 ·");
        assert!(marker.text.contains("L4–6") && marker.rect.left() >= claim.rect.right() - 2.);
        assert!(marker.rect.center().y < claim.rect.bottom());
        assert!(find(&labels, "E1 ·").text.contains("Figure 4"));
        assert!(find(&labels, "Methods").rect.top() < claim.rect.top());
        find(&labels, "• Short");
        find(&labels, "code [E2]");
        assert_eq!(
            labels.iter().filter(|l| l.text.starts_with("E2 ·")).count(),
            1
        );
        run(key(Key::Tab));
        run(vec![]);
        assert_eq!(run(key(Key::Enter)).0, Some(1));
        let pos = marker.rect.center();
        run(press(pos, true));
        assert_eq!(run(press(pos, false)).0, Some(1));
    }
}

#[test]
fn project_markers_only_resolve_current_exact_tokens_and_preserve_untrusted_text() {
    let items: Vec<_> = turn("")
        .evidence
        .into_iter()
        .enumerate()
        .map(|(i, p)| rd_research::Item {
            token: format!("S{}", i + 1),
            evidence: Evidence {
                id: EvidenceId::new(),
                source: p.source,
                excerpt: p.text,
                verified: false,
            },
            origin: rd_research::Origin::Selection,
            truncated: false,
            derived_runs: Some(vec![]),
        })
        .collect();
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let answer = "Result [S2][S1]. Invalid [S3] and [S02]. Literal `[S2]` and [P1].";
    let run = |events| {
        draw(&ctx, 520., events, |ui| {
            attributed(ui, answer, &items, None)
        })
    };
    let (_, labels) = run(vec![]);
    let pos = find(&labels, "S2 ·").rect.center();
    assert!(find(&labels, "S1 ·").text.contains("Figure 4"));
    assert_eq!(
        labels.iter().filter(|l| l.text.starts_with("S2 ·")).count(),
        1
    );
    for id in ["[S3]", "[S02]", "[P1]"] {
        assert!(labels.iter().any(|l| l.text.contains(id)));
    }
    run(press(pos, true));
    assert_eq!(run(press(pos, false)).0, Some(1));
}

#[test]
fn restored_excerpts_stay_grouped_and_a_quoted_model_answer_keeps_its_conclusion() {
    let item = note();
    let mut saved_turn = Discussion {
        id: rd_core::TaskId::new(),
        workspace: rd_core::WorkspaceId::new(),
        project: Some(rd_core::ProjectId::new()),
        origin: Origin::Library,
        query: "What do these notes show?".into(),
        answer: format!("{}\n{}", excerpt_label(4, &item), item.text),
        model: "Local".into(),
        anchors: vec![crate::flow::discussions::Anchor {
            source: item.source.clone(),
            excerpt: item.text.clone(),
            ordinal: Some(5),
        }],
    };
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let render = |turn: &Discussion| {
        draw(&ctx, 520., vec![], |ui| {
            saved(ui, turn, &item.source, &item.text)
        })
        .1
    };
    let labels = render(&saved_turn);
    find(&labels, "E5 · Graph notes");
    assert!(find(&labels, "Notes record 12 ms.").highlighted);
    saved_turn.origin = Origin::Project(rd_core::TaskId::new());
    assert_eq!(saved_prefix(&saved_turn), 'E');
    assert!(find(&render(&saved_turn), "Notes record 12 ms.").highlighted);
    saved_turn.answer = format!("{} [S5]\n\nThe second run is still pending.", item.text);
    assert_eq!(saved_prefix(&saved_turn), 'S');
    find(&render(&saved_turn), "The second run is still pending.");
    saved_turn.origin = Origin::Library;
    saved_turn.answer = format!("{} [E5]\n\nThe second run is still pending.", item.text);
    let labels = render(&saved_turn);
    find(&labels, "The second run is still pending.");
    find(&labels, "E5 · Graph notes");
}

#[test]
fn table_claims_never_borrow_a_neighbors_citation_or_make_a_literal_clickable() {
    let exchange = turn(concat!(
        "| Method | Time | Note |\n| --- | ---: | --- |\n",
        "| 未引述 99 ms | **12 ms** [E2] | `[E1]` |\n",
        "| [E1](https://example.org) | 52 ms [E2] | \\[E1\\] |\n",
        "| &#91;E1&#93; | 12 ms | [E2] |",
    ));
    let claim = |value: &str| {
        exchange
            .lines
            .iter()
            .find(|l| l.text.trim() == value)
            .unwrap()
    };
    let good = exchange
        .lines
        .iter()
        .find(|l| l.text.trim() == "12 ms" && !l.refs.is_empty())
        .unwrap();
    assert!(good.warnings.is_empty());
    assert_eq!(good.refs[0].idx, 1);
    assert!(!claim("未引述 99 ms").warnings.is_empty());
    assert!(!claim("52 ms").warnings.is_empty());
    assert!(
        exchange
            .lines
            .iter()
            .any(|l| l.text.trim() == "12 ms" && l.refs.is_empty() && !l.warnings.is_empty())
    );
    assert_eq!(linked_indices(&exchange.lines), [1]);
    assert!(
        exchange
            .lines
            .iter()
            .flat_map(|l| &l.refs)
            .all(|r| r.idx == 1)
    );
}

#[test]
fn swapped_table_values_warn_in_both_chats_without_losing_manual_source_access() {
    let mut exchange =
        turn("| Method | Time |\n| --- | ---: |\n| Alpha | 12 ms [E1] |\n| Beta | 9 ms [E1] |");
    exchange.evidence[0].text = "Alpha 9 ms\nBeta 12 ms".into();
    exchange.lines = parse(&exchange.answer, &exchange.evidence);
    let project = exchange.answer.replace("[E1]", "[S1]");
    let project_lines = parse_tokens(&project, &exchange.evidence, true);
    for lines in [&exchange.lines, &project_lines] {
        assert!(linked_indices(lines).is_empty());
        for value in ["12 ms", "9 ms"] {
            let cell = lines.iter().find(|l| l.text.trim() == value).unwrap();
            assert_eq!(cell.refs[0].idx, 0);
            assert!(cell.warnings.iter().any(|w| w.contains("E1")));
        }
    }
    let corrected = parse(
        "| Method | Time |\n| --- | --- |\n| Alpha 777 [E2] | 9 ms [E1] |",
        &exchange.evidence,
    );
    let good = corrected.iter().find(|l| l.text.trim() == "9 ms").unwrap();
    assert!(good.warnings.is_empty());
    assert_eq!(linked_indices(&corrected), [0]);
    let p = &exchange.evidence[0];
    let items = [rd_research::Item {
        token: "S1".into(),
        evidence: Evidence {
            id: EvidenceId::new(),
            source: p.source.clone(),
            excerpt: p.text.clone(),
            verified: false,
        },
        origin: rd_research::Origin::Selection,
        truncated: false,
        derived_runs: Some(vec![]),
    }];
    for library in [true, false] {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let run = |events| {
            draw(&ctx, 680., events, |ui| {
                if library {
                    show(ui, &exchange, None)
                } else {
                    attributed(ui, &project, &items, None)
                }
            })
        };
        let (_, labels) = run(vec![]);
        if !library {
            assert_eq!(
                labels
                    .iter()
                    .filter(|l| l.text.contains("Check S1") || l.text.contains("核对 S1"))
                    .count(),
                2
            );
        }
        let pos = find(&labels, if library { "E1 ·" } else { "S1 ·" })
            .rect
            .center();
        run(press(pos, true));
        assert_eq!(run(press(pos, false)).0, Some(0));
    }
}

#[test]
fn overflowing_table_is_inert_but_surrounding_sources_and_code_remain_separate() {
    let answer = format!(
        "Before [E1]\n\n{}|\n{}|\n{}\n```txt\ncode [E1]\n```\n\nAfter 12 ms [E2]",
        "|x".repeat(256),
        "|---".repeat(256),
        "| hidden [E2] |\n".repeat(9)
    );
    let exchange = turn(&answer);
    assert_eq!(linked_indices(&exchange.lines), [0, 1]);
    assert!(!exchange.lines.iter().any(|l| l.text.contains("code")));
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let run = |events| draw(&ctx, 1800., events, |ui| show(ui, &exchange, Some(1)));
    let (_, labels) = run(vec![]);
    assert!(find(&labels, "After 12 ms").highlighted);
    find(&labels, tr!("Copy code", "复制代码"));
    find(&labels, "code [E1]");
    for (idx, prefix) in [(0, "E1 ·"), (1, "E2 ·")] {
        assert_eq!(
            labels.iter().filter(|l| l.text.starts_with(prefix)).count(),
            1
        );
        let pos = find(&labels, prefix).rect.center();
        run(press(pos, true));
        assert_eq!(run(press(pos, false)).0, Some(idx));
    }
}

#[test]
fn table_code_markers_and_link_labels_never_grant_source_actions() {
    let exchange = turn(concat!(
        "| Paper | Example | Actual |\n| --- | --- | --- |\n",
        "| [P1] | ```[E2]``` | Method [E1] |\n",
        "| [label [E2] here](https://example.org) | $[E2]$ | [E09] |",
    ));
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (_, labels) = draw(&ctx, 880., vec![], |ui| show(ui, &exchange, None));
    find(&labels, "P1 ·");
    find(&labels, "E1 ·");
    find(&labels, "[E09]");
    assert!(
        !labels
            .iter()
            .any(|l| l.text.starts_with("E2 ·") || l.text.contains("example.org"))
    );
    assert_eq!(linked_indices(&exchange.lines), [0]);
}

#[test]
fn table_opens_only_the_selected_cells_source_in_dark_compact_and_wide_layouts() {
    let exchange = turn(concat!(
        "| 方案 | Latency | Δ |\n| :--- | ---: | ---: |\n",
        "| 图索引 [E1] | 12 ms [E2] | -8% |\n",
        "| 对照 | 23 ms | — |\n\nConclusion",
    ));
    for (width, dark) in [(268., true), (920., false)] {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        let run = |events| draw(&ctx, width, events, |ui| show(ui, &exchange, Some(1)));
        let (_, labels) = run(vec![]);
        let cell = find(&labels, "12 ms");
        assert!(cell.highlighted && !find(&labels, "图索引").highlighted);
        assert!(find(&labels, "对照").rect.top() > cell.rect.bottom());
        assert!(find(&labels, "Conclusion").rect.top() > find(&labels, "—").rect.bottom());
        if width > 900. {
            assert!(cell.rect.left() > find(&labels, "图索引").rect.right());
            assert!(find(&labels, "-8%").rect.left() > cell.rect.right());
        }
        let pos = find(&labels, "E2 · Graph notes").rect.center();
        run(press(pos, true));
        assert_eq!(run(press(pos, false)).0, Some(1));
    }
}

#[test]
fn project_table_checks_and_clicks_the_exact_in_cell_token() {
    let p = note();
    let items = [rd_research::Item {
        token: "S1".into(),
        evidence: Evidence {
            id: EvidenceId::new(),
            source: p.source,
            excerpt: p.text,
            verified: false,
        },
        origin: rd_research::Origin::Selection,
        truncated: false,
        derived_runs: Some(vec![]),
    }];
    let answer = "| 方法 | Time |\n| --- | ---: |\n| 77 ms | 12 ms [S1] |\n| `[S1]` | 15 ms [S1] |";
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let run = |events| {
        draw(&ctx, 620., events, |ui| {
            attributed(ui, answer, &items, Some(0))
        })
    };
    let (_, labels) = run(vec![]);
    assert!(find(&labels, "12 ms").highlighted);
    assert!(!find(&labels, "77 ms").highlighted);
    assert_eq!(
        labels.iter().filter(|l| l.text.starts_with("S1 ·")).count(),
        2
    );
    assert_eq!(
        labels
            .iter()
            .filter(|l| l.text.contains("Check S1") || l.text.contains("核对 S1"))
            .count(),
        1
    );
    let pos = find(&labels, "S1 · Graph notes").rect.center();
    run(press(pos, true));
    assert_eq!(run(press(pos, false)).0, Some(0));
}

#[test]
fn table_and_code_copy_only_visible_content_on_explicit_click() {
    let exchange = turn(concat!(
        "| 方案 | Gain |\n| --- | ---: |\n",
        "| A\\|B [E1] | 75% |\n",
        "| [B](https://example.org/hidden) | `[E2]` |\n",
        "| ![not-shown](https://example.org/image) | 25% |\n\n",
        "```rust\nlet n = 2;\n// [E2]\n```",
    ));
    for library in [false, true] {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let run = |events| {
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 800.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if library {
                        show(ui, &exchange, None);
                    } else {
                        rich::answer(ui, &exchange.answer);
                    }
                },
            );
            let mut buttons = Vec::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    let text = t.galley.text();
                    if text.contains("Markdown") || text == tr!("Copy code", "复制代码") {
                        buttons.push(t.galley.mesh_bounds.translate(t.pos.to_vec2()).center());
                    }
                }
            }
            let mut copies = Vec::new();
            for command in &output.platform_output.commands {
                match command {
                    egui::OutputCommand::CopyText(s) => copies.push(s.clone()),
                    egui::OutputCommand::OpenUrl(_) => panic!("Rendered a live link"),
                    _ => {}
                }
            }
            output.drop_without_applying_deltas();
            (buttons, copies)
        };
        let (buttons, copies) = run(vec![]);
        assert!(copies.is_empty());
        assert_eq!(buttons.len(), 2);
        let click = |pos| {
            assert!(run(press(pos, true)).1.is_empty());
            run(press(pos, false)).1
        };
        let table = click(buttons[0]);
        assert_eq!(table.len(), 1);
        let text = &table[0];
        assert!(text.contains("A\\|B [E1]") && text.contains("75%") && text.contains("25%"));
        assert!(!text.contains("example.org") && !text.contains("not-shown"));
        assert_eq!(linked_indices(&parse(text, &exchange.evidence)), [0]);
        assert_eq!(click(buttons[1]), ["let n = 2;\n// [E2]\n"]);
    }
}

#[test]
fn local_search_keeps_one_lead_and_expands_other_documents_without_parsing_printed_ids() {
    let mut turn = turn("");
    turn.local = true;
    turn.lines = turn
        .evidence
        .iter()
        .enumerate()
        .map(|(idx, p)| Line {
            text: p.text.clone(),
            refs: vec![Cite {
                idx,
                label: excerpt_label(idx, p),
                paper: false,
            }],
            warnings: vec![],
        })
        .collect();
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let run = |events| draw(&ctx, 420., events, |ui| show(ui, &turn, Some(0)));
    let (_, labels) = run(vec![]);
    assert!(
        !labels
            .iter()
            .any(|l| l.text.starts_with("E2 ·") || l.text.contains("12 ms"))
    );
    find(&labels, "E1 ·");
    assert!(
        labels
            .iter()
            .any(|l| l.text.contains("Printed [E2] is data."))
    );
    let pos = labels
        .iter()
        .find(|l| l.text.contains("Graph notes"))
        .unwrap()
        .rect
        .center();
    run(press(pos, true));
    run(press(pos, false));
    let (_, labels) = run(vec![]);
    find(&labels, "Notes record 12 ms.");
    let pos = find(&labels, "E2 ·").rect.center();
    run(press(pos, true));
    assert_eq!(run(press(pos, false)).0, Some(1));
}
