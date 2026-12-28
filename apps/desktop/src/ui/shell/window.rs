//! Client-side title bar. Windows still owns dragging, snapping, resizing and maximizing.
use egui::{
    pos2, vec2, viewport::ResizeDirection, Align, Button, Color32, CursorIcon, Frame, Layout,
    Panel, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, ViewportCommand,
};
use rd_core::tr;

#[cfg(test)]
mod tests;

const HEIGHT: f32 = 44.;
const EDGE: f32 = 4.;

fn maximized(ui: &Ui) -> bool {
    ui.input(|i| i.viewport().maximized.unwrap_or(false))
}

/// Modal backdrops cover the entire viewport. Keep only native window operations
/// above them, so minimizing never counts as dismissing a pending approval.
fn chrome(ui: &mut Ui, rect: Rect) -> Ui {
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("window-chrome"));
    ui.new_child(UiBuilder::new().max_rect(rect).layer_id(layer))
}

/// Only empty chrome can initiate a drag. Tab, search and caption hits are disjoint.
pub(crate) fn drag_area(ui: &mut Ui, rect: Rect) {
    if !rect.is_positive() {
        return;
    }
    let ui = chrome(ui, rect);
    let response = ui.interact(
        rect,
        ui.make_persistent_id("drag-window"),
        Sense::click_and_drag(),
    );
    if response.double_clicked_by(PointerButton::Primary) {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized(&ui)));
    } else if response.drag_started_by(PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

#[derive(Clone, Copy)]
enum Caption {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl Caption {
    fn show(self, ui: &mut Ui, rect: Rect) -> bool {
        let label = match self {
            Self::Minimize => tr!("Minimize", "最小化"),
            Self::Maximize => tr!("Maximize", "最大化"),
            Self::Restore => tr!("Restore", "还原"),
            Self::Close => tr!("Close window", "关闭窗口"),
        };
        let hit = ui
            .put(rect, Button::new("").frame(false).min_size(rect.size()))
            .accessible_name(label)
            .on_hover_text(label);
        let painter = ui.painter();
        let active = hit.hovered() || hit.is_pointer_button_down_on() || hit.has_focus();
        let close = active && matches!(self, Self::Close);
        if active {
            let bg = if close {
                Color32::from_rgb(196, 43, 28)
            } else if hit.is_pointer_button_down_on() {
                ui.visuals().selection.bg_fill
            } else {
                ui.visuals().widgets.hovered.bg_fill
            };
            painter.rect_filled(rect, 0, bg);
        }
        let color = if close {
            Color32::WHITE
        } else {
            ui.visuals().text_color()
        };
        let stroke = Stroke::new(1., color);
        let icon = Rect::from_center_size(rect.center(), vec2(11., 11.));
        match self {
            Self::Minimize => {
                painter.line_segment([icon.left_center(), icon.right_center()], stroke);
            }
            Self::Maximize => {
                painter.rect_stroke(icon, 1, stroke, StrokeKind::Inside);
            }
            Self::Restore => {
                let back = Rect::from_min_max(icon.min + vec2(2., 0.), icon.max - vec2(0., 2.));
                let front = back.translate(vec2(-2., 2.));
                painter.line_segment([back.left_top(), back.right_top()], stroke);
                painter.line_segment([back.right_top(), back.right_bottom()], stroke);
                painter.rect_stroke(front, 1, stroke, StrokeKind::Inside);
            }
            Self::Close => {
                painter.line_segment([icon.min, icon.max], stroke);
                painter.line_segment([icon.left_bottom(), icon.right_top()], stroke);
            }
        }
        hit.clicked()
    }
}

/// Returns a close *request*, never a command to discard a draft or terminate the app.
pub(crate) fn title_bar(ui: &mut Ui, content: impl FnOnce(&mut Ui)) -> bool {
    Panel::top("title-bar")
        .exact_size(HEIGHT)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(ui.visuals().faint_bg_color))
        .show(ui, |ui| {
            let bounds = ui.max_rect();
            let width = if bounds.width() < 560. { 36. } else { 46. };
            let button = |index: f32| {
                Rect::from_min_size(
                    pos2(bounds.right() - width * index, bounds.top()),
                    vec2(width, HEIGHT),
                )
            };
            let max = maximized(ui);
            let mid = if max {
                Caption::Restore
            } else {
                Caption::Maximize
            };
            let tools = Rect::from_min_max(
                // Align the caption toggle with the center of the 48-point activity rail.
                bounds.min + vec2(if bounds.width() >= 960. { 8. } else { 12. }, 0.),
                button(3.).left_bottom() - vec2(10., 0.),
            );
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(tools)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            row.set_clip_rect(tools.intersect(ui.clip_rect()));
            content(&mut row);
            let ui = &mut chrome(ui, button(3.).union(button(1.)));
            if Caption::Minimize.show(ui, button(3.)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            if mid.show(ui, button(2.)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
            }
            Caption::Close.show(ui, button(1.))
        })
        .inner
}

fn resize_direction(bounds: Rect, p: Pos2, maximized: bool) -> Option<ResizeDirection> {
    if maximized || !bounds.contains(p) {
        return None;
    }
    let x = if p.x < bounds.left() + EDGE {
        -1
    } else if p.x > bounds.right() - EDGE {
        1
    } else {
        0
    };
    let y = if p.y < bounds.top() + EDGE {
        -1
    } else if p.y > bounds.bottom() - EDGE {
        1
    } else {
        0
    };
    use ResizeDirection::*;
    Some(match (x, y) {
        (-1, -1) => NorthWest,
        (0, -1) => North,
        (1, -1) => NorthEast,
        (-1, 0) => West,
        (1, 0) => East,
        (-1, 1) => SouthWest,
        (0, 1) => South,
        (1, 1) => SouthEast,
        _ => return None,
    })
}

/// Use the OS resize loop, including its DPI and minimum-window-size constraints.
pub(crate) fn resize_edges(ui: &mut Ui) {
    let bounds = ui.ctx().content_rect();
    let max = maximized(ui);
    if !max {
        let ui = chrome(ui, bounds);
        // Reserve native resize handles above adjacent widgets, including the close button.
        let inner = bounds.shrink(EDGE);
        for (i, rect) in [
            Rect::from_min_max(bounds.min, pos2(bounds.right(), inner.top())),
            Rect::from_min_max(pos2(bounds.left(), inner.bottom()), bounds.max),
            Rect::from_min_max(pos2(bounds.left(), inner.top()), inner.left_bottom()),
            Rect::from_min_max(inner.right_top(), pos2(bounds.right(), inner.bottom())),
        ]
        .into_iter()
        .enumerate()
        {
            ui.interact(
                rect,
                ui.make_persistent_id(("resize", i)),
                Sense::click_and_drag(),
            );
        }
    }
    let Some(p) = ui.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let Some(dir) = resize_direction(bounds, p, max) else {
        return;
    };
    use ResizeDirection::*;
    ui.ctx().set_cursor_icon(match dir {
        East | West => CursorIcon::ResizeHorizontal,
        North | South => CursorIcon::ResizeVertical,
        NorthWest | SouthEast => CursorIcon::ResizeNwSe,
        NorthEast | SouthWest => CursorIcon::ResizeNeSw,
    });
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}
