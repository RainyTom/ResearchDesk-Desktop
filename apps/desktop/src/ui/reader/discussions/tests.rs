use super::*;
use crate::flow::discussions::Origin;
use egui::{pos2, vec2, Context, Event, Modifiers, PointerButton, Pos2, RawInput};
use rd_core::Rect10000;
use rd_reader::{reflow, Block, BlockKind, Glyph, Line, PdfWorker};

fn block(text: &str, bounds: Rect10000, kind: BlockKind) -> Block {
    let [l, t, r, b] = bounds.0;
    let width = (r - l) / text.chars().count() as u16;
    let glyphs = text
        .chars()
        .enumerate()
        .map(|(i, ch)| {
            let x = l + width * i as u16;
            Glyph {
                ch,
                bounds: Rect10000([x, t, x + width, b]),
                baseline: b,
                size_pt: 10.,
            }
        })
        .collect();
    Block {
        id: Revision::of(text.as_bytes()),
        text: text.into(),
        kind,
        lines: vec![Line {
            text: text.into(),
            glyphs,
            bounds,
        }],
    }
}

#[test]
fn only_unique_adjacent_native_graphics_are_labeled_as_figures() {
    let caption = Rect10000([1000, 4000, 4900, 4120]);
    let image = Rect10000([1000, 2000, 4900, 3820]);
    let mut page = PageLayout {
        sha: Revision::of(b"figure"),
        page: 1,
        obstacles: vec![image],
        blocks: vec![block("Fig. 4: Results", caption, BlockKind::Body)],
    };
    assert_eq!(reflow::caption_regions(&page), [(caption, image)]);
    page.obstacles.push(Rect10000([1200, 4200, 4400, 5100]));
    assert!(reflow::caption_regions(&page).is_empty());
    page.obstacles.pop();
    page.blocks.push(block(
        "Body",
        Rect10000([1200, 3830, 4600, 3960]),
        BlockKind::Body,
    ));
    assert!(reflow::caption_regions(&page).is_empty());
    page.blocks.pop();
    page.blocks[0].kind = BlockKind::Manual;
    assert!(reflow::caption_regions(&page).is_empty());
    assert_eq!(reflow::caption_label("表 2：不同检索范围"), Some("表 2"));
    assert_eq!(
        reflow::caption_label("Table IV. Protocols"),
        Some("Table IV")
    );
    assert!(reflow::caption_label("Figure 4 shows the increase.").is_none());
    assert!(reflow::caption_label("See Fig. 4.").is_none());
}

#[test]
fn unframed_table_needs_multiple_rows_and_columns_not_just_a_protected_formula() {
    let caption = Rect10000([1000, 1000, 4100, 1120]);
    let mut page = PageLayout {
        sha: Revision::of(b"table"),
        page: 4,
        obstacles: vec![],
        blocks: vec![block("Table 3. Measured values", caption, BlockKind::Body)],
    };
    for (x, y, text) in [
        (1000, 1240, "K"),
        (2500, 1240, "Recall"),
        (1000, 1430, "5"),
        (2500, 1430, "0.5"),
    ] {
        page.blocks.push(block(
            text,
            Rect10000([x, y, x + 1200, y + 120]),
            BlockKind::Protected,
        ));
    }
    assert_eq!(
        reflow::caption_regions(&page),
        [(caption, Rect10000([1000, 1240, 3700, 1550]))]
    );
    page.blocks.truncate(2);
    page.blocks[1] = block(
        "x = y",
        Rect10000([1000, 1240, 4100, 1610]),
        BlockKind::Protected,
    );
    assert!(reflow::caption_regions(&page).is_empty());
}

fn turns(page: &PageLayout, block: &Block) -> Turns {
    let workspace = WorkspaceId::new();
    let project = Some(ProjectId::new());
    let turn = Discussion {
        id: TaskId::new(),
        workspace,
        project,
        origin: Origin::Library,
        query: "What do these values show?".into(),
        answer: "They are illustrative.".into(),
        model: "reader".into(),
        anchors: vec![Anchor {
            ordinal: Some(1),
            source: Source::Pdf {
                sha: page.sha,
                page: page.page,
                boxes: block.boxes(),
            },
            excerpt: block.text.clone(),
        }],
    };
    Turns {
        workspace,
        project,
        sha: page.sha,
        pages: page.page,
        rows: Arc::new(vec![turn]),
    }
}

#[test]
fn native_pdf_figure_and_excerpt_links_fail_closed_on_scope_version_or_text_changes(
) -> anyhow::Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-discussion-")
        .tempdir()?;
    let path = dir.path().join("paper.pdf");
    std::fs::write(&path, xtask::fixtures::paper_pdf())?;
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    let page = worker.layout(doc.sha, 1)?;
    let caption = page
        .blocks
        .iter()
        .find(|b| b.text.starts_with("Figure 1."))
        .unwrap();
    let mut data = turns(&page, caption);
    let mut links = PageLinks::new(page.clone());
    links.refresh(&data);
    let image = links.marks[0].region.unwrap();
    assert!(image.0[0] < 900 && image.0[2] > 4600 && image.0[2] < 5000);
    assert!(image.0[1] < 5200 && image.0[3] > 6800 && image.0[3] < 7000);
    let project = data.project.take();
    links.refresh(&data);
    assert!(links.marks.is_empty() && data.anchors(0).next().is_none());
    data.project = project;
    let original = data.workspace;
    data.workspace = WorkspaceId::new();
    links.refresh(&data);
    assert!(links.marks.is_empty() && data.anchors(0).next().is_none());
    data.workspace = original;
    data.sha = Revision::of(b"updated");
    links.refresh(&data);
    assert!(links.marks.is_empty() && data.anchors(0).next().is_none());
    data.sha = doc.sha;
    Arc::make_mut(&mut data.rows)[0].anchors[0].excerpt = "A different result".into();
    links.refresh(&data);
    assert!(links.marks.is_empty());
    let prose = page
        .blocks
        .iter()
        .find(|b| b.text.contains("32 vectors"))
        .unwrap();
    let data = turns(&page, prose);
    links.refresh(&data);
    assert_eq!(links.marks.len(), 1);
    assert!(links.marks[0].region.is_none());
    let mut other = PageLinks::new(worker.layout(doc.sha, 2)?);
    other.refresh(&data);
    assert!(other.marks.is_empty());
    Ok(())
}

#[test]
fn zoomed_margin_click_selects_the_real_turn_without_stealing_pdf_clicks() {
    let bounds = Rect10000([1000, 2000, 4100, 2200]);
    let page = Arc::new(PageLayout {
        sha: Revision::of(b"zoom"),
        page: 1,
        obstacles: vec![],
        blocks: vec![block("A cited sentence", bounds, BlockKind::Body)],
    });
    let data = turns(&page, &page.blocks[0]);
    let mut links = PageLinks::new(page);
    links.refresh(&data);
    let ctx = Context::default();
    let pane = Rect::from_min_size(pos2(40., 36.), vec2(400., 500.));
    let sheet = Rect::from_min_size(pos2(0., -100.), vec2(800., 1200.));
    let frame = |pos: Pos2, pressed: Option<bool>| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 700.))),
            ..Default::default()
        };
        input.events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            });
        }
        let mut hit = (false, Vec::new());
        ctx.run_ui(input, |ui| {
            hit.0 = ui
                .interact(
                    pane,
                    ui.scope_id().with("pdf"),
                    egui::Sense::click_and_drag(),
                )
                .clicked();
            hit.1 = links.paint(ui, pane, sheet, &data);
        })
        .drop_without_applying_deltas();
        hit
    };
    let text = pos2(186., 152.);
    frame(text, None);
    frame(text, Some(true));
    assert_eq!(frame(text, Some(false)), (true, vec![]));
    let margin = pos2(26., 152.);
    frame(margin, Some(true));
    assert_eq!(frame(margin, Some(false)), (false, vec![data.rows[0].id]));
}
