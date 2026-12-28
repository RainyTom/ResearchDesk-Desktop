//! Small presentation adapters for the same egui buttons, atoms and labels across all workspaces.
//! Keep native button input and focus even when the glyph and text need independent alignment.
use super::theme::motion;
use egui::{
    emath::GuiRounding as _, vec2, Button, Color32, FontFamily, Response, RichText, Stroke, Ui,
};
pub use egui_phosphor::regular as icons;

/// The regular Phosphor family is registered once by theme::install.
pub fn icon(glyph: &'static str) -> RichText {
    RichText::new(glyph)
        .family(FontFamily::Name("phosphor".into()))
        .size(17.)
}

/// Use a real semibold face for the title tier, with the regular CJK fallback chain.
pub(super) fn emphasis(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text)
        .family(FontFamily::Name("semibold".into()))
        .size(size)
        .strong()
}

/// Shape at the actual theme face and display scale. Reuse the galley for painting
/// so a width decision never depends on the number of bytes or characters.
pub(super) fn caption(
    ui: &Ui,
    text: RichText,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    egui::WidgetText::from(text).into_galley_impl(
        ui.ctx(),
        ui.style(),
        egui::text::TextWrapping {
            max_width: width.max(1.),
            max_rows: rows,
            break_anywhere: rows == 1,
            ..Default::default()
        },
        egui::TextStyle::Button.into(),
        egui::Align::Center,
    )
}

pub(super) fn text_width(ui: &Ui, text: RichText) -> f32 {
    caption(ui, text, f32::INFINITY, 1).size().x.ceil()
}

/// Center the actual icon outline, not the font's line box.
pub(super) fn paint_icon(ui: &Ui, glyph: &'static str, center: egui::Pos2, color: Color32) {
    let mark = caption(ui, icon(glyph).size(18.), f32::INFINITY, 1);
    let at = center - mark.mesh_bounds.center().to_vec2();
    ui.painter()
        .galley(at.round_to_pixels(ui.ctx().pixels_per_point()), mark, color);
}

// Read the native response before the button paints. Only its fill is animated;
// egui still owns the frame padding, focus stroke, label and hit testing.
pub(super) fn hover(ui: &Ui) -> f32 {
    let id = ui.next_auto_id();
    let over = ui.is_enabled()
        && ui
            .ctx()
            .read_response(id)
            .is_some_and(|r| r.hovered() || r.has_focus());
    motion::state(ui, id.with("command-hover"), over)
}

fn wash(ui: &Ui, over: f32, selected: f32) -> Color32 {
    let v = ui.visuals();
    let tint = v.text_color().lerp_to_gamma(v.hyperlink_color, selected);
    let alpha = if v.dark_mode { 0.16 } else { 0.105 };
    tint.gamma_multiply(alpha * (selected + over * (0.56 - selected * 0.20)))
}

pub(super) fn command(ui: &mut Ui, button: Button<'_>, selected: f32) -> Response {
    let fill = wash(ui, hover(ui), selected);
    ui.add(button.fill(fill))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// An icon that retains a localized name when the toolbar collapses.
pub fn tool(ui: &mut Ui, glyph: &'static str, label: &str) -> Response {
    command(
        ui,
        Button::new(icon(glyph))
            .frame_when_inactive(false)
            .min_size(vec2(30., 28.)),
        0.,
    )
    .accessible_name(label)
    .on_hover_text(label)
}

/// Phosphor glyphs are text atoms too. Tell egui to shorten the caption, not the icon.
pub(crate) fn row_text<'a>(text: impl egui::AtomExt<'a>) -> egui::Atom<'a> {
    text.atom_shrink(true)
}

/// A compact secondary command, using the native hover, click and focus states.
pub fn action(ui: &mut Ui, glyph: &'static str, label: &str) -> Response {
    command(
        ui,
        Button::new((icon(glyph), row_text(label)))
            .gap(6.)
            .min_size(vec2(0., 28.))
            .frame_when_inactive(false),
        0.,
    )
    .accessible_name(label)
}

/// Label and fill for a primary command. A disabled primary drops the accent
/// fill for the neutral inactive fill and standard text color: after egui's
/// disabled fade the saturated fill and its inverse ink would crush together
/// (white on mid-blue), while the neutral pair stays readable and visibly
/// stops being the focal action. Hover never lifts a disabled primary.
fn primary_colors(visuals: &egui::Visuals, enabled: bool, hover_t: f32) -> (Color32, Color32) {
    if !enabled {
        return (visuals.text_color(), visuals.widgets.inactive.weak_bg_fill);
    }
    let (ink, base) = if visuals.dark_mode {
        (Color32::from_rgb(15, 22, 32), Color32::WHITE)
    } else {
        (Color32::WHITE, Color32::from_rgb(12, 18, 27))
    };
    let fill = base.lerp_to_gamma(visuals.hyperlink_color, 0.42 + 0.48 * hover_t);
    (ink, fill)
}

/// Primary command. Keep a single focal action in each toolbar or confirmation area.
pub fn primary(ui: &mut Ui, glyph: &'static str, label: &str) -> Response {
    ui.scope(|ui| {
        let enabled = ui.is_enabled();
        let t = hover(ui);
        let visuals = ui.visuals_mut();
        let (ink, fill) = primary_colors(visuals, enabled, t);
        let inactive_stroke = if enabled {
            Stroke::NONE
        } else {
            visuals.widgets.inactive.bg_stroke
        };
        let active_stroke = if enabled {
            Stroke::new(1.0, visuals.text_color())
        } else {
            Stroke::NONE
        };
        let widgets = &mut visuals.widgets;
        for (widget, stroke) in [
            (&mut widgets.inactive, inactive_stroke),
            (&mut widgets.hovered, Stroke::NONE),
            (&mut widgets.active, active_stroke),
        ] {
            widget.weak_bg_fill = fill;
            widget.bg_stroke = stroke;
            widget.fg_stroke.color = ink;
            widget.corner_radius = 8.into();
        }
        ui.add(
            Button::new((
                icon(glyph).color(ink),
                row_text(RichText::new(label).color(ink)),
            ))
            .min_size(vec2(0., 30.))
            .gap(6.),
        )
        .accessible_name(label)
    })
    .inner
}

/// A mutually exclusive view or filter without extra state outside the caller.
pub fn choice(ui: &mut Ui, active: bool, glyph: &'static str, label: &str) -> Response {
    let selected = motion::state(ui, ui.next_auto_id().with("choice"), active);
    command(
        ui,
        Button::selectable(active, (icon(glyph), row_text(label)))
            .min_size(vec2(0., 28.))
            .gap(6.),
        selected,
    )
    .accessible_name(label)
}

/// Keep the native ComboBox focus/IME, keyboard and accessibility behavior.
pub(crate) fn combo<'a>(id: impl std::hash::Hash + std::fmt::Debug) -> egui::ComboBox<'a> {
    static MENU: std::sync::OnceLock<egui::style::StyleModifier> = std::sync::OnceLock::new();
    let menu = MENU.get_or_init(|| {
        egui::style::StyleModifier::new(|style| {
            style.spacing.item_spacing.y = 2.;
            style.spacing.interact_size.y = 34.;
            style.spacing.button_padding = vec2(10., 5.);
            let v = &mut style.visuals;
            v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            v.widgets.inactive.bg_stroke = Stroke::NONE;
            v.widgets.hovered.bg_stroke = Stroke::NONE;
            v.widgets.active.bg_stroke = Stroke::NONE;
            v.selection.bg_fill = v.window_fill.lerp_to_gamma(v.hyperlink_color, 0.11);
        })
    });
    egui::ComboBox::from_id_salt(id)
        .popup_style(menu.clone())
        .icon(|ui, rect, _, open| {
            let ink = if open {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().weak_text_color()
            };
            let tip = rect.center() + vec2(0., if open { -2. } else { 2. });
            let edge = if open { 4. } else { -4. };
            let stroke = Stroke::new(1.55, ink);
            for x in [-4.5, 4.5] {
                ui.painter()
                    .line_segment([tip, tip + vec2(x, edge)], stroke);
            }
        })
}

fn row_surface(ui: &Ui, row: &Response, active: bool) -> f32 {
    let over = motion::state(
        ui,
        row.id.with("row-hover"),
        row.hovered() || row.has_focus() || row.is_pointer_button_down_on(),
    );
    let selected = motion::state(ui, row.id.with("row-selection"), active);
    if over > 0. || selected > 0. {
        ui.painter()
            .rect_filled(row.rect, 8., wash(ui, over, selected));
    }
    if row.has_focus() {
        ui.painter().rect_stroke(
            row.rect,
            8.,
            Stroke::new(1., ui.visuals().hyperlink_color),
            egui::StrokeKind::Inside,
        );
    }
    selected
}

/// One native keyboard target per menu item, including its optional explanation.
pub(crate) fn menu_option(
    ui: &mut Ui,
    active: bool,
    glyph: &'static str,
    title: &str,
    detail: &str,
) -> Response {
    let width = ui.available_width();
    let text_width = (width - 66.).max(1.);
    let title_text = caption(ui, emphasis(title, 14.), text_width, usize::MAX);
    let note = (!detail.is_empty()).then(|| {
        caption(
            ui,
            RichText::new(detail).size(13.).weak(),
            text_width,
            usize::MAX,
        )
    });
    let title_height = title_text.size().y;
    let h = title_height + note.as_ref().map_or(0., |n| n.size().y + 1.);
    let row = ui
        .add(
            Button::new(())
                .frame(false)
                .min_size(vec2(width, (h + 12.).max(36.))),
        )
        .accessible_name(title)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if !detail.is_empty() {
        ui.ctx()
            .accesskit_node_builder(row.id, |node| node.set_description(detail));
    }
    if !ui.is_rect_visible(row.rect) {
        return row;
    }
    let v = ui.visuals();
    let selected = row_surface(ui, &row, active);
    let accent = v.hyperlink_color;
    let at = row.rect.left_center() + vec2(36., -h * 0.5);
    paint_icon(
        ui,
        glyph,
        row.rect.left_center() + vec2(18., 0.),
        v.weak_text_color().lerp_to_gamma(accent, selected),
    );
    ui.painter().galley(at, title_text, v.text_color());
    if let Some(text) = note {
        ui.painter()
            .galley(at + vec2(0., title_height + 1.), text, v.weak_text_color());
    }
    if active {
        paint_icon(
            ui,
            icons::CHECK,
            row.rect.right_center() - vec2(15., 0.),
            accent,
        );
    }
    row
}

/// Keep forms on the same reading axis while allowing narrow windows to use the entire width.
pub(crate) fn form_column(ui: &mut Ui, max: f32, form: impl FnOnce(&mut Ui)) {
    let width = ui.available_width().min(max);
    ui.vertical_centered(|ui| {
        ui.allocate_ui_with_layout(
            vec2(width, 0.),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 8.;
                form(ui);
            },
        );
    });
}

/// Give the whole navigation row one hit target, including its optional trailing count.
pub fn nav_row(
    ui: &mut Ui,
    active: bool,
    glyph: &'static str,
    label: &str,
    trailing: Option<&str>,
) -> Response {
    navigation(
        ui,
        active,
        glyph,
        label,
        trailing,
        ui.visuals().text_color(),
        2,
    )
}

/// Paper names in source shelves and short lists have room to wrap.
pub(crate) fn document_row(
    ui: &mut Ui,
    active: bool,
    glyph: &'static str,
    label: &str,
    trailing: Option<&str>,
) -> Response {
    navigation(
        ui,
        active,
        glyph,
        label,
        trailing,
        ui.visuals().text_color(),
        6,
    )
}

type SourceRow = fn(&mut Ui, bool, &'static str, &str, Option<&str>) -> Response;

/// Avoid fixed-height truncation for short lists. Virtualize larger result sets.
pub(crate) fn source_list(
    ui: &mut Ui,
    area: egui::ScrollArea,
    count: usize,
    mut show: impl FnMut(&mut Ui, usize, SourceRow),
) {
    if count <= 32 {
        area.show(ui, |ui| {
            for i in 0..count {
                show(ui, i, document_row);
            }
        });
    } else {
        area.show_rows(ui, 33., count, |ui, range| {
            for i in range {
                show(ui, i, fixed_nav_row);
            }
        });
    }
}

/// Single-line variant for virtualized lists with a fixed 33-point row pitch.
pub(crate) fn fixed_nav_row(
    ui: &mut Ui,
    active: bool,
    glyph: &'static str,
    label: &str,
    trailing: Option<&str>,
) -> Response {
    colored_nav_row(
        ui,
        active,
        glyph,
        label,
        trailing,
        ui.visuals().text_color(),
    )
}

pub fn colored_nav_row(
    ui: &mut Ui,
    active: bool,
    glyph: &'static str,
    label: &str,
    trailing: Option<&str>,
    color: Color32,
) -> Response {
    navigation(ui, active, glyph, label, trailing, color, 1)
}

fn navigation(
    ui: &mut Ui,
    active: bool,
    glyph: &'static str,
    label: &str,
    trailing: Option<&str>,
    color: Color32,
    rows: usize,
) -> Response {
    const LEADING: f32 = 34.;
    const GUTTER: f32 = 8.;
    let width = ui.available_width();
    let content = width - LEADING - GUTTER;
    // Reserve room for the title even when the suffix is a verbose status, not a count.
    let count = trailing.map(|value| {
        caption(
            ui,
            RichText::new(value).weak().size(13.),
            content - GUTTER - 4. * 14.,
            1,
        )
    });
    let title_width = content - count.as_ref().map_or(0., |c| c.size().x + GUTTER);
    let text = if active {
        emphasis(label, 14.)
    } else {
        RichText::new(label).size(14.)
    };
    let title = caption(ui, text, title_width, rows);
    let height = (title.size().y + 8.).max(33.);
    let response = ui
        .add(
            Button::new(())
                .min_size(vec2(width, height))
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE),
        )
        .accessible_name(label)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(response.rect) {
        return response;
    }
    let selected = row_surface(ui, &response, active);
    let rect = response.rect;
    let accent = ui.visuals().hyperlink_color;
    if selected > 0. {
        // A short registration mark keeps selection legible without relying on color alone.
        let center = rect.left_center() + vec2(2.5, 0.);
        let half = vec2(0., 7. * selected);
        ui.painter().line_segment(
            [center - half, center + half],
            Stroke::new(2.5, accent.gamma_multiply(selected)),
        );
    }
    let clipped = title.elided;
    let ink = if color == ui.visuals().text_color() {
        color.lerp_to_gamma(accent, selected)
    } else {
        color
    };
    paint_icon(ui, glyph, rect.left_center() + vec2(18., 0.), ink);
    let at = rect.left_center() + vec2(LEADING, -title.size().y * 0.5);
    let painter = ui.painter().with_clip_rect(rect);
    painter.galley(at, title, ui.visuals().text_color());
    if let (Some(suffix), Some(value)) = (count, trailing) {
        let at = rect.right_center() - vec2(GUTTER + suffix.size().x, suffix.size().y * 0.5);
        let short = suffix.elided;
        painter.galley(at, suffix, ui.visuals().weak_text_color());
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(value));
        if short {
            return response.on_hover_ui(|ui| {
                ui.label(label);
                ui.weak(value);
            });
        }
    }
    if clipped {
        response.on_hover_text(label)
    } else {
        response
    }
}

/// Muted group title for the library rail or the properties pane.
pub fn section(ui: &mut Ui, label: &str) {
    ui.add_space(4.);
    ui.label(RichText::new(label).size(13.).weak());
}
/// Main section title, with typographic emphasis instead of a decorative container.
pub fn heading(ui: &mut Ui, glyph: &'static str, label: &str) {
    ui.horizontal(|ui| {
        ui.label(icon(glyph).size(19.));
        ui.label(emphasis(label, 17.));
    });
}
pub fn muted(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).small().weak());
}

/// Short forms share a reading column; long or zoomed forms remain fully scrollable.
pub(crate) fn workspace_start(
    ui: &mut Ui,
    glyph: &'static str,
    title: &str,
    description: &str,
    body: impl FnOnce(&mut Ui),
) {
    let top = ((ui.available_height() - 320.) * 0.32).clamp(0., 166.);
    egui::ScrollArea::vertical()
        .id_salt(glyph)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(top);
            form_column(ui, 620., |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(40., 40.), egui::Sense::hover());
                    let tint = ui.visuals().hyperlink_color;
                    ui.painter()
                        .rect_filled(rect, 11., tint.gamma_multiply(0.1));
                    paint_icon(ui, glyph, rect.center(), tint);
                    ui.add(egui::Label::new(emphasis(title, 22.)).wrap());
                });
                ui.add(egui::Label::new(RichText::new(description).size(15.).weak()).wrap());
                ui.add_space(8.);
                body(ui);
            });
        });
}

#[cfg(test)]
pub(super) mod geometry {
    use egui::{vec2, Context, Event, Pos2, RawInput, Rect, Ui};

    pub struct Scene {
        labels: Vec<(String, Rect, usize, bool)>,
        buttons: Vec<(String, Rect)>,
    }

    impl Scene {
        pub fn text(&self, label: &str, rows: usize, elided: bool) -> Rect {
            let (_, bounds, _, _) = self
                .labels
                .iter()
                .find(|(s, _, n, e)| s == label && *n == rows && *e == elided)
                .unwrap_or_else(|| {
                    panic!("Missing, clipped or mis-sized {label:?}: {:?}", self.labels)
                });
            *bounds
        }

        pub fn full_text(&self, label: &str) -> Rect {
            self.labels
                .iter()
                .find(|(s, _, _, elided)| s == label && !elided)
                .unwrap_or_else(|| panic!("Incomplete text {label:?}: {:?}", self.labels))
                .1
        }

        pub fn buttons(&self, label: &str) -> Vec<Rect> {
            self.buttons
                .iter()
                .filter_map(|(name, rect)| (name == label).then_some(*rect))
                .collect()
        }

        pub fn button(&self, label: &str) -> Rect {
            self.buttons
                .iter()
                .find(|(name, _)| name == label)
                .unwrap_or_else(|| {
                    panic!("Missing accessible button {label:?}: {:?}", self.buttons)
                })
                .1
        }
    }

    pub fn draw(
        ctx: &Context,
        width: f32,
        events: Vec<Event>,
        mut render: impl FnMut(&mut Ui),
    ) -> Scene {
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 520.));
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| render(ui),
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                let bounds = t.galley.rect.translate(t.pos.to_vec2());
                screen
                    .intersect(shape.clip_rect)
                    .expand(1.)
                    .contains_rect(bounds)
                    .then(|| {
                        (
                            t.galley.text().to_owned(),
                            bounds,
                            t.galley.rows.len(),
                            t.galley.elided,
                        )
                    })
            })
            .collect();
        let buttons = output
            .platform_output
            .accesskit_update
            .iter()
            .flat_map(|tree| &tree.nodes)
            .filter_map(|(_, node)| {
                let rect = node.bounds()?;
                let rect = Rect::from_min_max(
                    egui::pos2(rect.x0 as f32, rect.y0 as f32),
                    egui::pos2(rect.x1 as f32, rect.y1 as f32),
                );
                (node.role() == egui::Role::Button && screen.expand(1.).contains_rect(rect))
                    .then(|| (node.label().unwrap_or_default().to_owned(), rect))
            })
            .collect();
        output.drop_without_applying_deltas();
        Scene { labels, buttons }
    }
}

#[test]
fn animated_commands_keep_their_icons_labels_and_keyboard_targets() {
    use egui::{Event, Key, Modifiers, PointerButton};

    for reduced in [false, true] {
        let ctx = egui::Context::default();
        super::theme::install(&ctx);
        super::theme::motion::configure(&ctx, reduced);
        let draw = |selected, events| {
            let mut activated = [false; 2];
            let scene = geometry::draw(&ctx, 270., events, |ui| {
                ui.horizontal(|ui| {
                    let copy = tool(ui, icons::COPY, "Copy");
                    let item = choice(ui, selected, icons::BOOKS, "Papers");
                    if copy.clicked() {
                        item.request_focus();
                    }
                    activated = [copy.clicked(), item.clicked()];
                });
            });
            (scene, activated)
        };
        let (scene, _) = draw(false, vec![]);
        let copy = scene.button("Copy");
        let papers = scene.button("Papers");
        assert!(copy.expand(1.).contains_rect(scene.full_text(icons::COPY)));
        assert!(papers.expand(1.).contains_rect(scene.full_text("Papers")));
        let pos = copy.center();
        for pressed in [true, false] {
            let (scene, activated) = draw(
                true,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
            assert_eq!(copy, scene.button("Copy"));
            assert_eq!(papers, scene.button("Papers"));
            assert_eq!(activated, [!pressed, false]);
        }
        let (_, activated) = draw(
            true,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(activated, [false, true]);
    }
}

#[test]
fn navigation_keeps_the_count_outside_a_wrapped_title() {
    let ctx = egui::Context::default();
    super::theme::install(&ctx);
    let title = "Comparing measurements across reproducible graph search experiments";
    let draw = |width| {
        geometry::draw(&ctx, width, vec![], |ui| {
            nav_row(ui, true, icons::BOOKS, title, Some("1234"));
            nav_row(ui, false, icons::NOTE, "Notes", Some("8"));
        })
    };
    let wide = draw(800.);
    let full = wide.text(title, 1, false);
    assert!(full.width() > 300. && full.right() < wide.full_text("1234").left());
    let narrow = draw(228.);
    let wrapped = narrow.text(title, 2, true);
    let count = narrow.text("1234", 1, false);
    assert!(narrow.button(title).contains_rect(wrapped));
    assert!(wrapped.right() < count.left());
    assert!((count.right() - narrow.full_text("8").right()).abs() <= 1.);
    assert!(wrapped.bottom() < narrow.button("Notes").top());
}

#[test]
fn a_short_shelf_wraps_the_whole_paper_title_and_keeps_the_next_row_clickable() {
    let ctx = egui::Context::default();
    super::theme::install(&ctx);
    let names = ["Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs", "Another paper"];
    let scene = geometry::draw(&ctx, 242., vec![], |ui| {
        source_list(
            ui,
            egui::ScrollArea::vertical(),
            names.len(),
            |ui, i, row| {
                row(ui, false, icons::BOOKS, names[i], None);
            },
        );
    });
    let title = scene.full_text(names[0]);
    assert!(scene.button(names[0]).contains_rect(title));
    assert!(title.bottom() < scene.button(names[1]).top());
}

#[test]
fn fixed_navigation_keeps_virtual_rows_on_their_scroll_pitch() {
    let ctx = egui::Context::default();
    super::theme::install(&ctx);
    let title = "Comparing measurements across reproducible graph search experiments";
    let scene = geometry::draw(&ctx, 228., vec![], |ui| {
        egui::ScrollArea::vertical().show_rows(ui, 33., 2, |ui, rows| {
            for index in rows {
                let label = if index == 0 { title } else { "Notes" };
                fixed_nav_row(ui, false, icons::NOTE, label, None);
            }
        });
    });
    let first = scene.button(title);
    let next = scene.button("Notes");
    assert!(first.contains_rect(scene.text(title, 1, true)));
    assert!(first.height() <= 33. && first.bottom() <= next.top());
}

#[test]
fn disabled_primary_reads_without_its_accent_fill() {
    fn luminance(color: Color32) -> f32 {
        let linear = [color.r(), color.g(), color.b()].map(|v| {
            let s = f32::from(v) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        });
        linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722
    }
    fn contrast(a: Color32, b: Color32) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        let (hi, lo) = if x >= y { (x, y) } else { (y, x) };
        (hi + 0.05) / (lo + 0.05)
    }
    use super::theme::palette::{Accent, Paper};
    for dark in [false, true] {
        for paper in Paper::ALL {
            for accent in Accent::ALL {
                let ctx = egui::Context::default();
                super::theme::install(&ctx);
                ctx.all_styles_mut(|style| {
                    if style.visuals.dark_mode == dark {
                        super::theme::palette::apply(style, accent, paper);
                    }
                });
                ctx.set_theme(if dark {
                    egui::ThemePreference::Dark
                } else {
                    egui::ThemePreference::Light
                });
                let mut captured = None;
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(320., 200.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        captured = Some(ui.visuals().clone());
                    },
                );
                output.drop_without_applying_deltas();
                let visuals = captured.expect("root ui visuals");
                let (ink, fill) = primary_colors(&visuals, false, 1.0);
                assert_eq!(
                    fill, visuals.widgets.inactive.weak_bg_fill,
                    "disabled primary keeps the neutral fill: {paper:?} {accent:?} dark={dark}"
                );
                let alpha = visuals.disabled_alpha;
                let bg = visuals.panel_fill.blend(fill.gamma_multiply(alpha));
                let fg = bg.blend(ink.gamma_multiply(alpha));
                assert!(
                    contrast(fg, bg) >= 4.5,
                    "disabled primary label after the fade: {paper:?} {accent:?} dark={dark}"
                );
                let (enabled_ink, enabled_fill) = primary_colors(&visuals, true, 1.0);
                assert_ne!(enabled_fill, fill);
                assert!(
                    contrast(enabled_ink, enabled_fill) >= 4.5,
                    "enabled primary label: {paper:?} {accent:?} dark={dark}"
                );
            }
        }
    }
}
