use super::*;
use crate::flow::library::Layout;
use egui::{pos2, vec2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use rd_library::{Order, Paper, ReadState, SearchArea};

const LONG: &str = "A multilingual study of nearest-neighbor retrieval in hierarchical indexes: 面向多语言科研项目的超长论文标题与中文连续换行测试";

fn papers() -> Panel {
    let mut first = Paper {
        id: PaperId::new(),
        key: "paper_7ac06e2b".into(),
        ..Default::default()
    };
    first.meta.title = "HNSW".into();
    first.meta.year = "2024".into();
    first.meta.authors = "A. Author".into();
    first.meta.venue = "SIGIR".into();
    let mut second = Paper {
        id: PaperId::new(),
        key: "paper_00000000".into(),
        ..Default::default()
    };
    second.meta.title = "Second paper".into();
    let mut panel = Panel::default();
    panel.display_titles = Arc::new(HashMap::from([(first.id, LONG.to_owned())]));
    panel.rows = HashMap::from([(first.id, 0), (second.id, 1)]);
    panel.catalog = Arc::new(Catalog {
        papers: vec![first, second],
        ..Default::default()
    });
    panel.accept_results(panel.catalog.search(&LibraryQuery::default(), &[]).unwrap());
    panel
}

fn draw(
    panel: &mut Panel,
    ctx: &Context,
    width: f32,
    click: Option<(Pos2, PointerButton, bool)>,
) -> Vec<(String, Rect)> {
    let (text, activated) = frame(panel, ctx, width, click, Modifiers::NONE);
    assert!(
        activated.is_none(),
        "selection and header operations must not open a document"
    );
    text
}

fn frame(
    panel: &mut Panel,
    ctx: &Context,
    width: f32,
    click: Option<(Pos2, PointerButton, bool)>,
    modifiers: Modifiers,
) -> (Vec<(String, Rect)>, Option<(usize, row_menu::Action)>) {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 820.));
    let mut input = RawInput {
        screen_rect: Some(screen),
        time: Some(ctx.input(|input| input.time) + 0.06),
        ..Default::default()
    };
    input.events.push(Event::ModifiersChanged(modifiers));
    if let Some((pos, button, pressed)) = click {
        input.events.push(Event::PointerMoved(pos));
        input.events.push(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        });
    }
    let mut activated = None;
    let mut tint = egui::Color32::TRANSPARENT;
    let output = ctx.run_ui(input, |ui| {
        tint = selection_tint(ui);
        if let Some(action) = panel.publications(ui) {
            activated = Some(action);
        }
    });
    let mut selected = None;
    let mut text = Vec::new();
    for shape in &output.shapes {
        match &shape.shape {
            Shape::Text(label) => {
                let rect = label.galley.rect.translate(label.pos.to_vec2());
                if !label.galley.elided
                    && screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(rect)
                {
                    text.push((label.galley.text().to_owned(), rect));
                }
            }
            Shape::Rect(rect) if rect.fill == tint => {
                selected = Some(rect.rect.intersect(shape.clip_rect))
            }
            _ => (),
        }
    }
    output.drop_without_applying_deltas();
    if click.is_none() {
        let selected = selected.expect("selected row");
        assert!(
            (screen.right() - selected.right()).abs() <= 1.,
            "{screen:?} {selected:?}"
        );
    }
    (text, activated)
}

fn bounds(visible: &[(String, Rect)], title: &str) -> Rect {
    visible
        .iter()
        .find(|(text, _)| text == title)
        .unwrap_or_else(|| panic!("Missing or clipped: {title}; visible: {visible:?}"))
        .1
}

#[test]
fn related_long_title_and_nav_row_stay_within_panel_widths() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    for width in [232., 288.] {
        let mut panel = papers();
        let first_id = panel.catalog.papers[0].id;
        let second_id = panel.catalog.papers[1].id;
        let tagged = &mut Arc::make_mut(&mut panel.catalog).papers;
        for paper in tagged {
            paper.tags.push("shared-topic".to_owned());
        }
        panel.relations = Arc::new(crate::flow::library::relations::Index::build(
            &panel.catalog,
        ));
        panel.view.current = Some(second_id);
        let mut min_rect = Rect::NOTHING;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            panel.related(ui);
            let _ = kit::nav_row(ui, false, icons::CHAT_CIRCLE_TEXT, LONG, Some("42"));
            min_rect = ui.min_rect();
        });
        let mut texts = Vec::new();
        for shape in &output.shapes {
            if let Shape::Text(label) = &shape.shape {
                texts.push((
                    label.galley.text().to_owned(),
                    label.galley.rect.translate(label.pos.to_vec2()),
                    label.galley.elided,
                ));
            }
        }
        output.drop_without_applying_deltas();
        assert!(
            min_rect.width() <= width + 1.0 && min_rect.right() <= width + 1.0,
            "width={width} min_rect={min_rect:?} texts={texts:?}"
        );
        let titles: Vec<Rect> = texts
            .iter()
            .filter(|(text, _, _)| text.starts_with("A multilingual"))
            .map(|(_, rect, _)| *rect)
            .collect();
        assert_eq!(titles.len(), 2, "width={width} texts={texts:?}");
        for title in &titles {
            assert!(
                title.width() > 16. && title.left() >= 0.0 && title.right() <= width + 1.0,
                "width={width} title={title:?}"
            );
            assert!(
                texts
                    .iter()
                    .any(|(text, rect, _)| text.as_str() == icons::CHAT_CIRCLE_TEXT
                        && rect.right() <= title.left() + 1.0
                        && rect.top() < title.bottom()
                        && rect.bottom() > title.top()),
                "width={width} title={title:?} texts={texts:?}"
            );
        }
        assert!(
            texts
                .iter()
                .any(|(text, rect, _)| text.as_str() == "42" && rect.right() <= width + 1.0),
            "width={width} texts={texts:?}"
        );
        for pressed in [true, false] {
            let click = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                events: vec![
                    Event::PointerMoved(titles[0].center()),
                    Event::PointerButton {
                        pos: titles[0].center(),
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            ctx.run_ui(click, |ui| panel.related(ui))
                .drop_without_applying_deltas();
        }
        assert!(
            panel.selection.contains(&first_id) && panel.selection.contains(&second_id),
            "width={width} selection={:?}",
            panel.selection
        );
    }
}
#[test]
fn long_projected_titles_wrap_in_all_layouts_without_covering_the_next_paper() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = papers();
    for layout in [Layout::Table, Layout::List, Layout::Preview] {
        panel.view.layout = layout;
        for width in [290., 450., 900., 1060.] {
            let visible = draw(&mut panel, &ctx, width, None);
            let title = bounds(&visible, LONG);
            assert!(title.bottom() < bounds(&visible, "Second paper").top());
            if width < 300. {
                assert!(title.height() > 40. && title.right() <= width);
            }
            assert!(!visible.iter().any(|(text, _)| text.contains("paper_")));
        }
    }
    assert_eq!(panel.catalog.papers[0].meta.title, "HNSW");
}

#[test]
fn restored_columns_survive_narrow_layout_and_keep_the_title_pinned() {
    let mut view: Preferences = serde_json::from_str(
        r#"{
        "layout":"Table","saved":{},"current":null,
        "query":{"text":"x","area":"Metadata","status":null,"year":"","venue":"",
                 "project":null,"tag":"","folder":"","order":"Rating","flagged":true,"min_rating":3}
    }"#,
    )
    .unwrap();
    assert_eq!(view.query.text, "x");
    columns::toggle(&mut view, Order::Authors, true);
    columns::toggle(&mut view, Order::Status, false);
    columns::toggle(&mut view, Order::Title, false);
    let restored: Preferences =
        serde_json::from_slice(&serde_json::to_vec(&view).unwrap()).unwrap();
    let narrow = columns::Columns::fit(214., &restored, &Default::default());
    let wide = columns::Columns::fit(1100., &restored, &Default::default());
    assert!(narrow.width(Order::Title) > 100.);
    assert!(wide.width(Order::Title) > 100. && wide.width(Order::Authors) > 0.);
    assert_eq!(wide.width(Order::Status), 0.);
    assert_eq!(
        wide.width(Order::Year)
            + wide.width(Order::Venue)
            + wide.width(Order::Title)
            + wide.width(Order::Authors)
            + wide.width(Order::Tags),
        1100.
    );
}

#[test]
fn clicking_blank_header_space_reorders_only_the_current_scoped_search() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = papers();
    let scope = LibraryQuery {
        order: Order::Year,
        project: Some(rd_core::ProjectId::new()),
        status: Some(ReadState::Unread),
        area: SearchArea::Original,
        text: "index".into(),
        tag: "Graphs".into(),
        ..Default::default()
    };
    panel.view.query = scope.clone();
    let _ = draw(&mut panel, &ctx, 1024., None);
    for reverse in [false, true] {
        for pressed in [true, false] {
            let _ = draw(
                &mut panel,
                &ctx,
                1024.,
                Some((pos2(240., 15.), PointerButton::Primary, pressed)),
            );
        }
        assert_eq!(
            panel.view.query,
            LibraryQuery {
                order: Order::Title,
                reverse,
                ..scope.clone()
            }
        );
    }
}

#[test]
fn row_single_click_selects_and_only_unmodified_double_click_opens() {
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    for (target, modifiers, linked) in [
        (LONG, Modifiers::NONE, true),
        ("2024", Modifiers::NONE, true),
        (ReadState::Unread.label(), Modifiers::NONE, false),
        ("", Modifiers::NONE, false),
        (LONG, ctrl, true),
        ("2024", Modifiers::SHIFT, true),
    ] {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = papers();
        panel.view.layout = Layout::Table;
        if linked {
            let sha = Revision::of(b"linked PDF");
            Arc::make_mut(&mut panel.catalog).papers[0].attach(sha, "", None);
            panel.versions.insert(sha, PathBuf::from("paper.pdf"));
        }
        panel.choose(1, false, false);
        let visible = draw(&mut panel, &ctx, 1060., None);
        let title = bounds(&visible, LONG);
        let pos = match target {
            LONG => title.left_top() + vec2(5., 8.),
            "" => pos2(title.left() - 5., title.center().y),
            label => bounds(&visible, label).center(),
        };
        for click in 1..=2 {
            for pressed in [true, false] {
                let (_, action) = frame(
                    &mut panel,
                    &ctx,
                    1060.,
                    Some((pos, PointerButton::Primary, pressed)),
                    modifiers,
                );
                if click == 2 && !pressed && modifiers == Modifiers::NONE {
                    assert!(
                        matches!(action, Some((0, row_menu::Action::OpenHit))),
                        "{target}"
                    );
                } else {
                    assert!(action.is_none(), "{target}");
                }
            }
            if click == 1 {
                assert_eq!(
                    panel.view.current,
                    Some(panel.catalog.papers[0].id),
                    "{target}"
                );
                assert_eq!(
                    panel.selection.contains(&panel.catalog.papers[1].id),
                    modifiers.command || modifiers.shift
                );
            }
        }
    }
}

#[test]
fn right_click_selects_target_and_open_pdf_stays_enabled_without_attachment() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = papers();
    let visible = draw(&mut panel, &ctx, 680., None);
    let pos = bounds(&visible, "Second paper").center();
    for pressed in [true, false] {
        let _ = draw(
            &mut panel,
            &ctx,
            680.,
            Some((pos, PointerButton::Secondary, pressed)),
        );
    }
    assert_eq!(panel.view.current, Some(panel.catalog.papers[1].id));
    assert_eq!(
        panel.selection,
        BTreeSet::from([panel.catalog.papers[1].id])
    );
    let menu = draw(&mut panel, &ctx, 680., None);
    let open = bounds(&menu, tr!("Open PDF", "打开 PDF"));
    assert!(open.bottom() < bounds(&menu, tr!("Attach PDF…", "关联原文…")).top());
    assert!(!menu
        .iter()
        .any(|(label, _)| label == tr!("Open PDF externally", "外部打开 PDF")));
    let pos = open.center();
    draw(
        &mut panel,
        &ctx,
        680.,
        Some((pos, PointerButton::Primary, true)),
    );
    let (_, action) = frame(
        &mut panel,
        &ctx,
        680.,
        Some((pos, PointerButton::Primary, false)),
        Modifiers::NONE,
    );
    assert!(matches!(action, Some((1, row_menu::Action::OpenHit))));
}

#[test]
fn compact_evidence_rows_fit_three_titles_at_720_and_grow_back_when_tall() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let titles = [
        "Alpha graph paper",
        "Beta graph paper",
        "Gamma graph paper",
        "Delta graph paper",
        "Epsilon graph paper",
    ];
    let mut panel = Panel::default();
    let papers: Vec<Paper> = titles
        .iter()
        .map(|title| {
            let mut paper = Paper::default();
            paper.meta.title = (*title).to_owned();
            paper.meta.year = "2024".to_owned();
            paper
        })
        .collect();
    panel.rows = papers.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    panel.catalog = Arc::new(Catalog {
        papers,
        ..Default::default()
    });
    panel.accept_results(panel.catalog.search(&LibraryQuery::default(), &[]).unwrap());
    // A title-only snippet must not be repeated as a second row line in
    // compact mode; it returns with the normal rows when tall again.
    panel.hits[0].snippet = "abstract words only".to_owned();
    panel.evidence_view = true;
    panel.view.layout = Layout::Table;
    let render = |panel: &mut Panel, height: f32| -> Vec<(String, Rect)> {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(720., height));
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                time: Some(ctx.input(|input| input.time) + 0.06),
                ..Default::default()
            },
            |ui| {
                let _ = panel.publications(ui);
            },
        );
        let mut texts = Vec::new();
        for shape in &output.shapes {
            if let Shape::Text(label) = &shape.shape {
                let rect = label.galley.rect.translate(label.pos.to_vec2());
                if screen
                    .intersect(shape.clip_rect)
                    .expand(1.)
                    .contains_rect(rect)
                {
                    texts.push((label.galley.text().to_owned(), rect));
                }
            }
        }
        output.drop_without_applying_deltas();
        texts
    };
    let title_rows = |visible: &[(String, Rect)]| -> Vec<Rect> {
        let mut rows: Vec<Rect> = titles
            .iter()
            .filter_map(|title| {
                visible
                    .iter()
                    .find(|(text, _)| text == title)
                    .map(|(_, rect)| *rect)
            })
            .collect();
        rows.sort_by(|a, b| {
            a.top()
                .partial_cmp(&b.top())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        rows
    };
    let visible = render(&mut panel, 480.);
    let rows = title_rows(&visible);
    assert!(rows.len() >= 3, "compact titles missing: {visible:?}");
    for row in &rows {
        assert!(row.height() <= 26., "title must be one line: {row:?}");
    }
    // Three compact rows (≤42px each by construction) start inside the
    // budget a 720x480 window leaves for the table.
    let compact_span = rows[2].top() - rows[0].top();
    assert!(
        compact_span <= 3. * 42.,
        "third compact row starts too low: span={compact_span} rows={rows:?}"
    );
    assert!(
        visible.iter().any(|(text, _)| text == "2024"),
        "{visible:?}"
    );
    assert!(
        visible
            .iter()
            .any(|(text, _)| text == &ReadState::Unread.label() || text == icons::FILE_TEXT),
        "status/source affordances missing: {visible:?}"
    );
    assert!(
        !visible
            .iter()
            .any(|(text, _)| text.contains("abstract words")),
        "compact rows repeat the snippet instead of one source line: {visible:?}"
    );
    // Resizing tall re-measures: normal rows (and the snippet) return.
    let tall = render(&mut panel, 820.);
    let tall_rows = title_rows(&tall);
    assert!(tall_rows.len() >= 3, "tall titles missing: {tall:?}");
    assert!(
        tall_rows[2].top() - tall_rows[0].top() > compact_span,
        "rows did not grow back when tall: compact={compact_span} tall={:?}",
        tall_rows[2].top() - tall_rows[0].top()
    );
    assert!(
        tall.iter().any(|(text, _)| text.contains("abstract words")),
        "normal snippet line missing when tall: {tall:?}"
    );
}
