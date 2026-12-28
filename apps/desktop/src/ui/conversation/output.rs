//! Optional display metadata. Never feed these strings to Markdown, citation or copy actions.
use crate::{desk::Desk, ui::settings::output::Preferences};
use egui::{CollapsingHeader, Frame, Label, Margin, RichText, ScrollArea, Stroke, Ui, vec2};
use rd_core::{OutputDetails, tr};

/// `local` is the controller's own localized operation status, never the model's claim.
pub(crate) fn show(ui: &mut Ui, cx: &Desk, details: &OutputDetails, local: Option<&str>) {
    display(ui, cx.output, details, local);
}

fn line(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).small().weak()).wrap().selectable(false));
}

fn display(ui: &mut Ui, prefs: Preferences, details: &OutputDetails, local: Option<&str>) {
    if prefs.show_tools {
        let status = local.filter(|s| !s.trim().is_empty());
        let checked = details.tools().contains(&"verify_sources");
        if status.is_some() || checked {
            let receipt = Frame::NONE
                .inner_margin(Margin { left: 13, ..Margin::ZERO })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.;
                    if let Some(status) = status {
                        line(ui, status);
                    }
                    if checked {
                        line(ui, tr!("Source check completed", "已核对来源"));
                    }
                })
                .response
                .rect;
            let tint = ui.visuals().hyperlink_color.gamma_multiply(0.42);
            ui.painter().line_segment(
                [receipt.left_top() + vec2(3., 3.), receipt.left_bottom() + vec2(3., -3.)],
                Stroke::new(2., tint),
            );
        }
    }
    if prefs.show_reasoning && let Some(summary) = details.summary() {
        let id = ui.next_auto_id();
        CollapsingHeader::new(RichText::new(tr!("Reasoning summary", "思考摘要")).small().weak())
            .id_salt(id)
            .default_open(true)
            .show(ui, |ui| {
                ScrollArea::vertical().id_salt(id.with("text")).max_height(108.).min_scrolled_height(0.)
                    .show(ui, |ui| line(ui, summary));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_tool_receipt_wraps_in_its_own_margin_above_the_answer() {
        use crate::ui::{kit::geometry, theme};

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let details = OutputDetails::default();
        let mut prefs = Preferences::default();
        prefs.show_tools = true;
        let status = "来源已核对。 Matched only the sources selected for this conversation.";
        let scene = geometry::draw(&ctx, 208., vec![], |ui| {
            display(ui, prefs, &details, Some(status));
            ui.label("Answer");
        });
        let note = scene.full_text(status);
        assert!(note.left() > scene.full_text("Answer").left());
        assert!(note.height() > scene.full_text("Answer").height());
        assert!(note.bottom() < scene.full_text("Answer").top());
    }

    #[test]
    fn output_visibility_omits_hidden_text_and_never_invents_missing_steps() {
        let mut details = OutputDetails::default();
        details.push_summary("visible reasoning [S99]");
        let render = |prefs: Preferences, details: &OutputDetails, local: Option<&str>| {
            let ctx = egui::Context::default();
            let output = ctx.run_ui(Default::default(), |ui| {
                display(ui, prefs, details, local);
            });
            let text: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            text.join(" ")
        };
        let local = Some("3 source matches");
        let mut prefs = Preferences::default();
        assert!(render(prefs, &details, local).is_empty());
        prefs.show_tools = true;
        let tools = render(prefs, &details, local);
        assert!(tools.contains("3 source matches") && !tools.contains("[S99]"));
        prefs.show_reasoning = true;
        prefs.show_tools = false;
        let summary = render(prefs, &details, local);
        assert!(summary.contains("[S99]") && !summary.contains("3 source matches"));
        prefs.show_tools = true;
        assert!(render(prefs, &OutputDetails::default(), None).is_empty());
    }
}
