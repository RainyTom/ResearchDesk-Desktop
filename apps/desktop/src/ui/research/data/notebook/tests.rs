use super::*;
use egui::{vec2, Context, Pos2, RawInput, Rect, Shape};

fn visible(ctx: &Context, book: &mut Book, width: f32) -> Vec<(String, Rect)> {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 660.));
    let input = RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| book.detail(ui));
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| {
            let Shape::Text(text) = &shape.shape else {
                return None;
            };
            let bounds = text.galley.mesh_bounds.translate(text.pos.to_vec2());
            (screen.intersect(shape.clip_rect).intersects(bounds)
                && text.galley.text().starts_with("source-"))
            .then(|| (text.galley.text().to_string(), bounds))
        })
        .collect();
    output.drop_without_applying_deltas();
    labels
}

#[test]
fn continuous_cells_reveal_distant_sources_after_wrapping_and_resizing() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut book = Book {
        nbformat: 4,
        selected: 0,
        flow: Default::default(),
        cells: (0..MAX_CELLS)
            .map(|i| Cell {
                kind: Kind::Code,
                text: if i == 1500 {
                    format!("source-{i}-{}", "a".repeat(800))
                } else {
                    format!("source-{i}")
                },
                clipped: false,
                redacted: false,
            })
            .collect(),
    };
    let first = visible(&ctx, &mut book, 1020.);
    assert!(first.iter().any(|(label, _)| label == "source-0"));
    assert!(first.iter().any(|(label, _)| label == "source-2"));
    book.jump(1500);
    let wide = visible(&ctx, &mut book, 1020.);
    let long = wide
        .iter()
        .find(|(label, _)| label.starts_with("source-1500-"))
        .unwrap()
        .1;
    assert!(long.width() < 790.);
    let narrow = visible(&ctx, &mut book, 300.);
    let wrapped = narrow
        .iter()
        .find(|(label, _)| label.starts_with("source-1500-"))
        .unwrap()
        .1;
    assert!(wrapped.width() < 300. && wrapped.height() > long.height());
    book.jump(MAX_CELLS - 1);
    visible(&ctx, &mut book, 300.);
    let last = visible(&ctx, &mut book, 300.);
    assert!(last.iter().any(|(label, _)| label == "source-2047"));
    book.jump(0);
    assert!(visible(&ctx, &mut book, 300.)
        .iter()
        .any(|(label, _)| label == "source-0"));
}
