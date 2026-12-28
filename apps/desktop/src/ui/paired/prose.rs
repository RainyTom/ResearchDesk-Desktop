use egui::{Align, Align2, Color32, FontFamily, FontId, Label, RichText, ScrollArea, Sense};

pub(super) fn body(
    ui: &mut egui::Ui,
    start: u32,
    lines: std::str::Lines<'_>,
    target: rd_core::LineSpan,
    jump: bool,
) {
    let dark = ui.visuals().dark_mode;
    let dim = if dark {
        Color32::from_gray(165)
    } else {
        Color32::from_gray(105)
    };
    let tint = if dark {
        Color32::from_rgba_unmultiplied(96, 165, 250, 46)
    } else {
        Color32::from_rgba_unmultiplied(59, 130, 246, 34)
    };
    let accent = Color32::from_rgb(59, 130, 246);
    ScrollArea::vertical()
        .id_salt("paired-prose-source")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(10.0);
            let mut in_fence = false;
            let mut jumped = false;
            for (index, raw) in lines.enumerate() {
                let line_no = start + index as u32;
                let cited = line_no >= target.start && line_no <= target.end;
                let trimmed = raw.trim_start();
                let fence = trimmed.starts_with("```");
                let fenced = in_fence || fence;
                if fence {
                    in_fence = !in_fence;
                }
                let (size, strong, mono) = if fenced {
                    (12.5, false, true)
                } else if trimmed.starts_with("### ") {
                    (16.0, true, false)
                } else if trimmed.starts_with("## ") {
                    (18.0, true, false)
                } else if trimmed.starts_with("# ") {
                    (21.0, true, false)
                } else {
                    (15.0, false, false)
                };
                let available_width = ui.available_width();
                let inner = ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (gutter, _) =
                        ui.allocate_exact_size(egui::vec2(38.0, size + 4.0), Sense::hover());
                    let _ = ui.painter().text(
                        gutter.right_top(),
                        Align2::RIGHT_TOP,
                        line_no.to_string(),
                        FontId::new(12.0, FontFamily::Monospace),
                        dim,
                    );
                    let shown = if raw.is_empty() { " " } else { raw };
                    let mut text = RichText::new(shown).size(size);
                    if mono {
                        text = text.family(FontFamily::Monospace);
                    }
                    if strong {
                        text = text.strong();
                    }
                    ui.add(Label::new(text).wrap().selectable(true));
                });
                if cited {
                    let mut rect = inner.response.rect;
                    rect.max.x = rect.min.x + available_width;
                    let painter = ui.painter();
                    painter.rect_filled(rect, 0.0, tint);
                    painter.rect_filled(
                        egui::Rect::from_min_size(rect.min, egui::vec2(2.5, rect.height())),
                        0.0,
                        accent,
                    );
                    if !jumped {
                        let key = ui.make_persistent_id("cited-line-viewport");
                        let size = ui.clip_rect().size();
                        let visible = ui.is_rect_visible(rect);
                        let followed = ui.data_mut(|data| {
                            let old = data.get_temp::<(egui::Vec2, bool)>(key);
                            data.insert_temp(key, (size, visible));
                            old.is_some_and(|(prior, seen)| seen && prior != size)
                        });
                        if jump || followed {
                            ui.scroll_to_rect(rect, Some(Align::Center));
                        }
                        jumped = true;
                    }
                }
            }
            ui.add_space(10.0);
        });
}
