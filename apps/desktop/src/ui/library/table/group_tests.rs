use super::*;
use egui::{Context, CursorIcon, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use rd_library::Paper;

#[test]
fn catalog_names_and_repeated_report_tags_count_each_paper_once() {
    let book = Catalog {
        papers: vec![
            Paper {
                tags: vec!["ANN".into(), "Graph".into(), "ANN".into()],
                folders: vec!["Survey".into(), "Survey".into()],
                ..Default::default()
            },
            Paper { tags: vec!["ANN".into()], ..Default::default() },
        ],
        ..Default::default()
    };
    let mut filters = Facets::default();
    let categories = ["Survey".into(), "Inbox".into()];
    let tags = ["ANN".into(), "Later".into(), "Later".into()];
    filters.update(&book, &categories, &tags);
    assert_eq!(filters.categories.rows, [("Survey".into(), 1), ("Inbox".into(), 0)]);
    assert_eq!(filters.tags.rows, [("ANN".into(), 2), ("Graph".into(), 1), ("Later".into(), 0)]);
    filters.update(&Catalog::default(), &categories, &tags);
    assert_eq!(filters.tags.rows, [("ANN".into(), 0), ("Later".into(), 0)]);
    assert_eq!(filters.categories.rows, [("Inbox".into(), 0), ("Survey".into(), 0)]);
}

#[test]
fn report_membership_is_read_only_for_tags_but_not_categories() {
    let mut paper = Paper {
        tags: vec!["Graph".into()],
        folders: vec!["Survey".into()],
        ..Default::default()
    };
    assert_eq!(groups::membership(&paper, GroupKind::Tag, "Graph"), Some(true));
    assert_eq!(groups::membership(&paper, GroupKind::Tag, "ANN"), Some(false));
    paper.reports.push(rd_core::DocumentId::new());
    assert_eq!(groups::membership(&paper, GroupKind::Tag, "Graph"), None);
    assert_eq!(groups::membership(&paper, GroupKind::Tag, "ANN"), None);
    assert_eq!(groups::membership(&paper, GroupKind::Category, "Survey"), Some(true));
    assert_eq!(groups::membership(&paper, GroupKind::Category, "Inbox"), Some(false));
}

fn frame(
    ctx: &Context,
    panel: &mut Panel,
    desk: &mut Desk,
    events: Vec<Event>,
) -> (Vec<(String, Rect)>, CursorIcon) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(184., 480.))),
        events,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| panel.sidebar(ui, desk));
    let mut visible = Vec::new();
    for shape in &output.shapes {
        if let Shape::Text(label) = &shape.shape {
            let rect = label.galley.rect.translate(label.pos.to_vec2());
            if shape.clip_rect.contains(rect.center()) {
                visible.push((label.galley.text().to_owned(), rect));
            }
        }
    }
    let cursor = output.platform_output.cursor_icon;
    output.drop_without_applying_deltas();
    (visible, cursor)
}

#[tokio::test]
async fn empty_library_keeps_both_creation_controls_and_clickable_zero_counts() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-facet-rail-").tempdir()?;
    let mut desk = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    let (empty, _) = frame(&ctx, &mut panel, &mut desk, vec![]);
    for title in [tr!("Categories", "分类"), tr!("Tags", "标签")] {
        let mut headings = empty.iter().filter(|(text, _)| text == title);
        let y = headings.next().expect("permanent group heading").1.center().y;
        assert!(headings.next().is_none());
        assert!(empty.iter().any(|(text, rect)| text == icons::PLUS && rect.y_range().contains(y)));
    }
    panel.filters.update(&panel.catalog, &["Survey".into()], &["Graph".into()]);
    panel.view.query.text = "HNSW".into();
    panel.view.query.folder = "Survey".into();
    let (labels, _) = frame(&ctx, &mut panel, &mut desk, vec![]);
    let y = labels.iter().find(|(s, _)| s == "Graph").unwrap().1.center().y;
    let pos = labels.iter().find(|(s, r)| s == "0" && r.y_range().contains(y)).unwrap().1.center();
    let (_, cursor) = frame(&ctx, &mut panel, &mut desk, vec![Event::PointerMoved(pos)]);
    assert_eq!(cursor, CursorIcon::PointingHand);
    for expected in ["Graph", ""] {
        for pressed in [true, false] {
            frame(&ctx, &mut panel, &mut desk, vec![Event::PointerButton {
                pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
            }]);
        }
        assert_eq!(panel.view.query.tag, expected);
        assert_eq!(panel.view.query.folder, "Survey");
        assert_eq!(panel.view.query.text, "HNSW");
    }
    Ok(())
}
