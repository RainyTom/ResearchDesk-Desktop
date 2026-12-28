use crate::ui::kit::{self, icons};
use egui::{vec2, Align, Button, Layout, Response, Stroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Columns,
    Rows,
    Previous,
    Next,
    Expand,
    Close,
}

fn icon_button(ui: &mut egui::Ui, glyph: &'static str, label: &str, enabled: bool) -> Response {
    if enabled {
        kit::tool(ui, glyph, label)
    } else {
        ui.add_enabled(
            false,
            Button::new(kit::icon(glyph))
                .frame_when_inactive(false)
                .min_size(vec2(30., 28.)),
        )
        .accessible_name(label)
        .on_disabled_hover_text(label)
    }
}

fn split_button(ui: &mut egui::Ui, vertical: bool, active: bool, label: &str) -> Response {
    let resp = ui
        .add(
            Button::selectable(active, "")
                .min_size(vec2(30., 28.))
                .corner_radius(6),
        )
        .accessible_name(label)
        .on_hover_text(label);
    let color = if active {
        ui.visuals().hyperlink_color
    } else {
        ui.visuals().weak_text_color()
    };
    let center = resp.rect.center();
    let mark = egui::Rect::from_center_size(center, vec2(16., 13.));
    let stroke = Stroke::new(1.4, color);
    ui.painter()
        .rect_stroke(mark, 2., stroke, egui::StrokeKind::Inside);
    let (start, end) = if vertical {
        (
            egui::pos2(center.x, mark.top() + 2.),
            egui::pos2(center.x, mark.bottom() - 2.),
        )
    } else {
        (
            egui::pos2(mark.left() + 2., center.y),
            egui::pos2(mark.right() - 2., center.y),
        )
    };
    ui.painter().line_segment([start, end], stroke);
    resp
}

fn source_title(
    ui: &egui::Ui,
    title: &str,
    inline: f32,
    stacked_width: f32,
) -> (std::sync::Arc<egui::Galley>, bool) {
    let tall = ui.available_height() >= 290.;
    let rows = if tall && inline >= 200. { 3 } else { 2 };
    let shape = |width, rows| kit::caption(ui, kit::emphasis(title, 14.), width, rows);
    if inline < 1. {
        return (shape(stacked_width, 2), true);
    }
    let label = shape(inline, rows);
    // Test the actual word breaks: a narrow column can elide even a two-line title.
    if label.elided && (inline < 200. || !tall) {
        let stacked = shape(stacked_width, 2);
        if inline < 110. || !stacked.elided {
            return (stacked, true);
        }
    }
    (label, false)
}

pub(super) fn header(
    ui: &mut egui::Ui,
    title: &str,
    note: bool,
    columns: bool,
    previous: bool,
    next: bool,
) -> Option<Action> {
    let mut action = None;
    let width = ui.available_width();
    let show_nav = previous || next;
    let accent = ui.visuals().hyperlink_color;
    let previous_label = rd_core::tr!("Previous source", "上一个来源");
    let next_label = rd_core::tr!("Next source", "下一个来源");
    let columns_label = rd_core::tr!("Side by side", "左右分屏");
    let rows_label = rd_core::tr!("Stacked", "上下分屏");
    let expand_label = rd_core::tr!("Open full document", "打开完整文档");
    let close_label = rd_core::tr!("Close source", "关闭来源分屏");
    // Keep a single fixed-width action group, including the disabled end of history.
    // In a narrow split move the group below the title rather than losing controls.
    let group_width = if show_nav {
        6. * 30. + 5. * 3. + 8.
    } else {
        4. * 30. + 3. * 3. + 4.
    };
    let glyph = if note {
        icons::NOTEBOOK
    } else {
        icons::FILE_PDF
    };
    let icon = kit::caption(
        ui,
        kit::icon(glyph).size(16.).color(accent),
        f32::INFINITY,
        1,
    );
    let leading = icon.size().x.ceil() + 6.;
    let inline = width - leading - group_width - 6.;
    let (label, stacked) = source_title(ui, title, inline, width - leading);
    let text_width = if stacked { width - leading } else { inline };
    let title_height = (label.size().y.ceil() + 4.).max(if stacked { 24. } else { 36. });
    let height = title_height + if stacked { 32. } else { 0. };
    let (_, rect) = ui.allocate_space(vec2(width, height));
    let title_rect = egui::Rect::from_min_size(rect.min, vec2(leading + text_width, title_height));
    let mut start = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    start.spacing_mut().item_spacing.x = 6.;
    start.add(egui::Label::new(icon).selectable(false));
    start
        .add(egui::Label::new(label).selectable(false))
        .accessible_name(title);

    let mut buttons = rect;
    if stacked {
        buttons.min.y += title_height;
    }
    buttons.min.x = buttons.right() - group_width;
    let mut controls = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(buttons)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let ui = &mut controls;
    ui.spacing_mut().item_spacing = vec2(3., 0.);
    ui.spacing_mut().button_padding = vec2(4., 2.);
    if icon_button(ui, icons::X, close_label, true).clicked() {
        action = Some(Action::Close);
    }
    if icon_button(ui, icons::ARROW_SQUARE_OUT, expand_label, true).clicked() {
        action = Some(Action::Expand);
    }
    ui.add_space(4.);
    ui.push_id("source-rows", |ui| {
        if split_button(ui, false, !columns, rows_label).clicked() {
            action = Some(Action::Rows);
        }
    });
    ui.push_id("source-columns", |ui| {
        if split_button(ui, true, columns, columns_label).clicked() {
            action = Some(Action::Columns);
        }
    });
    if show_nav {
        ui.add_space(4.);
        if icon_button(ui, icons::ARROW_RIGHT, next_label, next).clicked() {
            action = Some(Action::Next);
        }
        if icon_button(ui, icons::ARROW_LEFT, previous_label, previous).clicked() {
            action = Some(Action::Previous);
        }
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{kit::geometry, theme};
    use rd_core::tr;

    #[test]
    fn medium_split_reclaims_the_history_lane_for_a_long_source_title() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let title = "Comparing calibrated evidence across independent retrieval systems";
        let scene = geometry::draw(&ctx, 386., vec![], |ui| {
            header(ui, title, true, false, true, false);
        });
        let heading = scene.full_text(title);
        let previous = scene.button(tr!("Previous source", "上一个来源"));
        let close = scene.button(tr!("Close source", "关闭来源分屏"));
        assert!(heading.bottom() <= previous.top() && previous.right() < close.left());
    }

    #[test]
    fn source_title_uses_the_free_lane_and_history_keeps_all_actions() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let title = "A study of calibrated retrieval with independent evidence and bilingual scientific abstracts";
        let render = |width, history| {
            geometry::draw(&ctx, width, vec![], |ui| {
                header(ui, title, false, true, history, history);
            })
        };
        let wide = render(1000., false);
        let one_line = wide.text(title, 1, false);
        let fit = render(one_line.width().ceil() + 174., false);
        fit.text(title, 1, false);
        let medium = render(one_line.width().ceil() + 174., true);
        let text = medium.text(title, 2, false);
        assert!(text.right() < medium.button(tr!("Previous source", "上一个来源")).left());
        let hnsw = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs";
        let history = geometry::draw(&ctx, 532., vec![], |ui| {
            header(ui, hnsw, false, true, true, true);
        });
        let heading = history.text(hnsw, 3, false);
        assert!(heading.right() < history.button(tr!("Previous source", "上一个来源")).left());
        let narrow = render(232., true);
        let text = narrow.text(title, 2, true);
        let mut right = 0.;
        for name in [
            tr!("Previous source", "上一个来源"),
            tr!("Next source", "下一个来源"),
            tr!("Side by side", "左右分屏"),
            tr!("Stacked", "上下分屏"),
            tr!("Open full document", "打开完整文档"),
            tr!("Close source", "关闭来源分屏"),
        ] {
            let bounds = narrow.button(name);
            assert!(
                bounds.width() >= 30. && bounds.left() >= right && bounds.top() >= text.bottom(),
                "{name}: {bounds:?}"
            );
            right = bounds.right();
        }
    }
}
