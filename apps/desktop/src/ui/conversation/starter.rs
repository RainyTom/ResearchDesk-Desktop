//! The first question shares one neutral canvas in the library, reader and project.
//! No task templates or synthetic user messages are added to the conversation.
use super::motif;
use crate::ui::{kit, theme::motion};
use egui::{Align, Frame, Label, Margin, RichText, Ui};
use rd_core::tr;

/// Give the first question the center of a full page; dock it in side panes.
pub(crate) fn launch_fits(ui: &Ui) -> bool {
    ui.available_width() >= 600. && ui.available_height() >= 500.
}

pub(crate) fn launch(ui: &mut Ui, title: &str, subtitle: &str, body: impl FnOnce(&mut Ui)) {
    let height = ui.available_height();
    egui::ScrollArea::vertical()
        .id_salt("conversation-start")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::NONE
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 5.;
                    hero(ui, title, subtitle, height);
                    body(ui);
                });
        });
}

pub(crate) fn draft_hint(ui: &mut Ui) {
    ui.add_space(8.);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr!("Enter to review", "Enter 核对发送"))
                .weak()
                .size(14.),
        );
        ui.weak("·");
        ui.label(
            RichText::new(tr!("Shift + Enter for a new line", "Shift + Enter 换行"))
                .weak()
                .size(14.),
        );
    });
}

pub(crate) fn hero(ui: &mut Ui, title: &str, subtitle: &str, room: f32) {
    let w = ui.available_width();
    if w < 410. || room <= 0. {
        ui.add_space(10.);
        ui.horizontal(|ui| {
            motif::emblem(ui, 20.);
            ui.add(Label::new(kit::emphasis(title, 15.)).wrap());
        });
        if !subtitle.is_empty() {
            ui.add_space(3.);
            ui.add(Label::new(RichText::new(subtitle).size(13.).weak()).wrap());
        }
        ui.add_space(8.);
        return;
    }
    let tall = room > 405.;
    let block = if tall { 306. } else { 208. };
    ui.add_space(((room - block) * 0.45).max(6.));
    ui.vertical_centered(|ui| {
        motion::enter(ui, "welcome");
        if tall {
            motif::horizon(ui);
            ui.add_space(7.);
        }
        let size = if w > 550. { 28. } else { 21. };
        ui.add(
            Label::new(kit::emphasis(title, size))
                .halign(Align::Center)
                .wrap(),
        );
        if !subtitle.is_empty() {
            ui.add_space(2.);
            ui.add(
                Label::new(RichText::new(subtitle).weak().size(14.))
                    .halign(Align::Center)
                    .wrap(),
            );
        }
    });
    ui.add_space(if tall { 17. } else { 8. });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{vec2, Context, RawInput, Rect, Shape};

    #[test]
    fn narrow_empty_hero_is_compact_and_inside_a_320px_pane() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut consumed = 0.;
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 600.))),
                ..Default::default()
            },
            |ui| {
                let before = ui.cursor().top();
                hero(ui, "What are you researching?", "No sources attached", 0.);
                consumed = ui.cursor().top() - before;
            },
        );
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        for shape in &output.shapes {
            if let Shape::Text(t) = &shape.shape {
                let rect = t.galley.rect.translate(t.pos.to_vec2());
                assert!(
                    rect.left() >= -1. && rect.right() <= 321.,
                    "hero text must stay in the pane: {rect:?}"
                );
            }
        }
        output.drop_without_applying_deltas();
        assert!(
            consumed > 0. && consumed < 88.,
            "empty side-pane hero stays compact, consumed {consumed}px"
        );
        assert!(
            texts.iter().any(|t| t.contains("What are you researching")),
            "{texts:?}"
        );
    }
}
