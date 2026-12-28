//! The sticky header and every visible publication share these exact column boundaries.
use super::{selection_tint, Panel};
use crate::{
    flow::library::{Layout, Preferences},
    ui::kit::{self, icons},
};
use egui::{
    pos2, vec2, Align2, Button, CursorIcon, FontFamily, FontId, Rect, Response, Sense, Stroke, Ui,
};
use rd_core::{tr, trf};
use rd_library::{LibraryQuery, Order};

const FIELDS: [Order; 6] = [
    Order::Title,
    Order::Authors,
    Order::Venue,
    Order::Tags,
    Order::Year,
    Order::Status,
];
const DEFAULT: &[Order] = &[Order::Venue, Order::Year, Order::Status];
const COMPACT: &[Order] = &[Order::Year, Order::Status];
const PAD: f32 = 8.;

fn name(field: Order) -> &'static str {
    match field {
        Order::Title => tr!("Title", "题名"),
        Order::Authors => tr!("Authors", "作者"),
        Order::Venue => tr!("Venue", "会议期刊"),
        Order::Tags => tr!("Tags", "标签"),
        Order::Year => tr!("Year", "年份"),
        Order::Status => tr!("Status", "阅读进度"),
    }
}

fn enabled(view: &Preferences, field: Order) -> bool {
    field == Order::Title
        || ((view.layout != Layout::List || COMPACT.contains(&field))
            && view.columns.as_deref().unwrap_or(DEFAULT).contains(&field))
}

pub(super) fn toggle(view: &mut Preferences, field: Order, show: bool) {
    if field == Order::Title || enabled(view, field) == show {
        return;
    }
    if view.layout == Layout::List && !COMPACT.contains(&field) {
        view.columns.get_or_insert_with(|| COMPACT.to_vec());
        view.layout = Layout::Table;
    }
    let columns = view.columns.get_or_insert_with(|| DEFAULT.to_vec());
    columns.retain(|&old| old != field);
    if show {
        columns.push(field);
    }
}

fn sort(query: &mut LibraryQuery, field: Order) {
    query.reverse = query.order == field && !query.reverse;
    query.order = field;
}

pub(super) fn sorting_menu(ui: &mut Ui, query: &mut LibraryQuery) {
    for field in FIELDS {
        let active = field == query.order;
        let mut button = Button::selectable(active, (name(field), egui::Atom::grow()));
        if active {
            let arrow = if query.descending() {
                icons::ARROW_DOWN
            } else {
                icons::ARROW_UP
            };
            button = button.right_text(kit::icon(arrow).size(13.));
        }
        if ui.add(button).clicked() {
            sort(query, field);
            ui.close();
        }
    }
}

impl Panel {
    pub(super) fn column_menu(&mut self, ui: &mut Ui, compact: bool) {
        let label = tr!("Columns", "显示列");
        let button = if compact {
            kit::tool(ui, icons::COLUMNS, label)
        } else {
            kit::action(ui, icons::COLUMNS, label)
        };
        egui::Popup::menu(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(198.);
                kit::section(ui, label);
                for field in FIELDS {
                    let mut show = enabled(&self.view, field);
                    let check = egui::Checkbox::new(&mut show, name(field));
                    if ui.add_enabled(field != Order::Title, check).changed() {
                        toggle(&mut self.view, field, show);
                    }
                }
                ui.separator();
                if kit::action(
                    ui,
                    icons::ARROW_CLOCKWISE,
                    tr!("Reset columns", "恢复默认列"),
                )
                .clicked()
                {
                    self.view.columns = None;
                    self.grid.widths = Widths::default();
                    ui.close();
                }
            });
    }
}

#[derive(Default)]
pub(super) struct Widths([Option<f32>; FIELDS.len()]);

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Columns {
    widths: [f32; FIELDS.len()],
    pub(super) lead: f32,
    pub(super) preview: bool,
}

fn minimum(field: Order) -> f32 {
    match field {
        Order::Authors => 104.,
        Order::Venue => 94.,
        Order::Tags => 84.,
        Order::Year => 62.,
        Order::Status => 44.,
        Order::Title => unreachable!("the title takes all remaining space"),
    }
}

impl Columns {
    pub(super) fn fit(width: f32, view: &Preferences, resized: &Widths) -> Self {
        let preview = view.layout == Layout::Preview;
        let lead = if preview && width >= 280. {
            60.
        } else if width >= 196. {
            36.
        } else {
            6.
        };
        let mut widths = [0.; FIELDS.len()];
        // Budget from actual text space, not a fixed maximum for the title. Even
        // with every column selected a wide table should read like a bibliography.
        let content = (width - lead - PAD).max(0.);
        let mut space = (content - (content * 0.57).max(156.)).max(0.);
        // Keep the compact fields first. A recently enabled data column takes priority
        // over older ones when there isn't room for both, without changing preferences.
        for field in COMPACT
            .iter()
            .chain(view.columns.as_deref().unwrap_or(DEFAULT).iter().rev())
            .copied()
        {
            if field == Order::Title || widths[field as usize] > 0. || !enabled(view, field) {
                continue;
            }
            let min = minimum(field);
            if space >= min {
                widths[field as usize] = min;
                space -= min;
            }
        }
        for field in [
            Order::Status,
            Order::Year,
            Order::Authors,
            Order::Venue,
            Order::Tags,
        ] {
            let w = &mut widths[field as usize];
            if *w == 0. {
                continue;
            }
            let target = match field {
                Order::Status if *w + space >= 98. => 98.,
                Order::Status => *w,
                Order::Year => 66.,
                Order::Authors => (width * 0.19).min(220.),
                _ => (width * 0.15).min(184.),
            };
            let extra = (resized.0[field as usize].unwrap_or(target) - *w).clamp(0., space);
            *w += extra;
            space -= extra;
        }
        widths[Order::Title as usize] = width - widths.iter().sum::<f32>();
        Self {
            widths,
            lead,
            preview,
        }
    }

    pub(super) fn width(&self, field: Order) -> f32 {
        self.widths[field as usize]
    }

    pub(super) fn title_width(&self) -> f32 {
        (self.width(Order::Title) - self.lead - PAD).max(1.)
    }

    pub(super) fn cells(&self, row: Rect) -> impl Iterator<Item = (Order, Rect)> + '_ {
        let mut x = row.left();
        FIELDS.into_iter().filter_map(move |field| {
            let w = self.width(field);
            if w == 0. {
                return None;
            }
            let cell = Rect::from_min_size(pos2(x, row.top()), vec2(w, row.height()));
            x += w;
            Some((field, cell))
        })
    }

    pub(super) fn header(&self, ui: &mut Ui, query: &mut LibraryQuery, resized: &mut Widths) {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
        let weak = ui.visuals().weak_text_color();
        for (field, cell) in self.cells(row) {
            let id = ui.make_persistent_id(("library-heading", field));
            let label = name(field);
            let action = trf!("Sort by {label}", "按{label}排序");
            // A resize grip straddles the boundary. It must never double as a
            // sort button, even for a press/release without a drag.
            let response = ui
                .interact(cell.shrink2(vec2(3., 0.)), id, Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if response.clicked() {
                sort(query, field);
            }
            highlight(ui, &response, false);
            let painter = ui.painter().with_clip_rect(cell);
            let y = cell.center().y;
            let x = cell.left()
                + if field == Order::Title {
                    self.lead
                } else {
                    PAD
                };
            let active = field == query.order;
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    ui.is_enabled(),
                    active,
                    action.as_str(),
                )
            });
            let color = if active {
                ui.visuals().text_color()
            } else {
                weak
            };
            let icon = FontFamily::Name("phosphor".into());
            let (caption, font) = if field == Order::Status && cell.width() < 70. {
                (icons::BOOK_OPEN, FontId::new(15., icon.clone()))
            } else {
                (
                    label,
                    FontId::new(13.5, FontFamily::Name("semibold".into())),
                )
            };
            let heading = painter.text(pos2(x, y), Align2::LEFT_CENTER, caption, font, color);
            if active {
                let arrow = if query.descending() {
                    icons::ARROW_DOWN
                } else {
                    icons::ARROW_UP
                };
                painter.text(
                    pos2((heading.right() + 5.).min(cell.right() - 16.), y),
                    Align2::LEFT_CENTER,
                    arrow,
                    FontId::new(13., icon),
                    color,
                );
            }
            response.on_hover_text(action);
        }
        for (field, cell) in self.cells(row) {
            if matches!(field, Order::Title | Order::Status) {
                continue;
            }
            let edge = Rect::from_center_size(cell.left_center(), vec2(6., row.height() - 6.));
            let handle = ui
                .interact(
                    edge,
                    ui.make_persistent_id(("resize-column", field)),
                    Sense::click_and_drag(),
                )
                .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
            if handle.hovered() || handle.dragged() {
                ui.painter()
                    .vline(cell.left(), edge.y_range(), ui.visuals().window_stroke);
            }
            if handle.dragged() {
                let limit = if field == Order::Year { 100. } else { 380. };
                resized.0[field as usize] =
                    Some((cell.width() - handle.drag_delta().x).clamp(minimum(field), limit));
                ui.ctx().request_repaint();
            }
        }
        ui.painter()
            .hline(row.x_range(), row.bottom(), ui.visuals().window_stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    #[test]
    fn extra_columns_leave_room_for_the_paper_and_a_complete_year() {
        let view = Preferences {
            layout: Layout::Table,
            columns: Some(FIELDS[1..].to_vec()),
            ..Default::default()
        };
        for width in [292., 440., 640., 940., 1280.] {
            let columns = Columns::fit(width, &view, &Widths::default());
            assert!(columns.title_width() >= width * 0.5, "width={width}");
            assert!(columns.width(Order::Year) >= 60., "width={width}");
        }
    }

    #[test]
    fn clicking_a_resize_grip_does_not_sort_either_column() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut query = LibraryQuery {
            order: Order::Status,
            ..Default::default()
        };
        let mut widths = Widths::default();
        let view = Preferences {
            layout: Layout::Table,
            ..Default::default()
        };
        let columns = Columns::fit(820., &view, &widths);
        let pos = pos2(columns.width(Order::Title) + 1., 16.);
        for pressed in [None, Some(true), Some(false)] {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(820., 120.))),
                ..Default::default()
            };
            if let Some(pressed) = pressed {
                input.events = vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ];
            }
            ctx.run_ui(input, |ui| columns.header(ui, &mut query, &mut widths))
                .drop_without_applying_deltas();
        }
        assert_eq!(query.order, Order::Status);
        assert!(!query.reverse);
    }
}

pub(super) fn highlight(ui: &Ui, response: &Response, selected: bool) {
    let rect = response.rect;
    let visuals = ui.visuals();
    let hover = if ui.style().animation_time > 0. {
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.110)
    } else if response.hovered() {
        1.
    } else {
        0.
    };
    if selected {
        ui.painter().rect_filled(rect, 6., selection_tint(ui));
    }
    if hover > 0. {
        let fill = if selected {
            visuals.hyperlink_color.linear_multiply(0.08)
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(rect, 6., fill.linear_multiply(hover));
    }
    if response.has_focus() && !response.hovered() {
        ui.painter().rect_stroke(
            rect,
            6.,
            Stroke::new(1., visuals.hyperlink_color),
            egui::StrokeKind::Inside,
        );
    }
}
