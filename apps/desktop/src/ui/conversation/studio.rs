//! Common chat geometry and controls. View only: no route selection or authorization lives here.
use super::{motif, rich};
use crate::ui::{
    brand,
    kit::{self, icons},
    theme::{motion, typography},
};
use egui::{
    Align, Button, Color32, Frame, Id, Label, Layout, Margin, Response, RichText, Sense, Stroke,
    Ui, vec2,
};
use rd_core::tr;

/// Outer reading column in points, shared by the project and library canvases.
pub(crate) const COLUMN: f32 = 912.;

fn tone(ui: &Ui, light: Color32, dark: Color32) -> Color32 {
    if ui.visuals().dark_mode { dark } else { light }
}

pub(crate) fn quiet(ui: &mut Ui) {
    let ink = ui.visuals().text_color();
    let hover = tone(
        ui,
        Color32::from_black_alpha(12),
        Color32::from_white_alpha(20),
    );
    let active = tone(
        ui,
        Color32::from_black_alpha(21),
        Color32::from_white_alpha(31),
    );
    let w = &mut ui.visuals_mut().widgets;
    for (v, color) in [
        (&mut w.inactive, Color32::TRANSPARENT),
        (&mut w.hovered, hover),
        (&mut w.open, active),
        (&mut w.active, active),
    ] {
        v.bg_fill = color;
        v.weak_bg_fill = color;
        v.bg_stroke = Stroke::NONE;
        v.fg_stroke.color = ink;
        v.corner_radius = 8.into();
        v.expansion = 0.;
    }
    ui.spacing_mut().button_padding = vec2(7., 4.);
    ui.spacing_mut().interact_size.y = 30.;
    ui.spacing_mut().item_spacing.x = 4.;
}

pub(crate) fn dock(ui: &mut Ui, salt: &'static str, content: impl FnOnce(&mut Ui)) {
    let wide = ui.available_width() >= 470.;
    let bottom = if wide && ui.available_height() > 480. {
        22
    } else {
        6
    };
    let inset = if wide { 12 } else { 4 };
    egui::Panel::bottom(ui.make_persistent_id(salt))
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin {
            top: 12,
            left: inset,
            right: inset,
            bottom,
        }))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 5.;
            content(ui);
        });
}

/// Keep editing and the approval action in view even after a long paste.
pub(crate) fn editor(
    ui: &mut Ui,
    id: Id,
    text: &mut String,
    focus: &mut bool,
    hint: &str,
    height: f32,
) -> bool {
    let reading = typography::reading(ui.ctx());
    let margin = Margin::symmetric(5, 2);
    let two_rows = 2. * reading.line() + margin.sum().y;
    let limit = (height * 0.19).clamp(two_rows, 142.);
    egui::ScrollArea::vertical()
        .id_salt((id, "draft-scroll"))
        .auto_shrink([false, true])
        // Measure against the actual cap, not the dock's previous height. Short drafts
        // still shrink to their text; a long paste reserves the toolbar in one pass.
        .min_scrolled_height(limit)
        .max_height(limit)
        .show(ui, |ui| {
            // TextEdit uses the same native row metrics for its caret, IME and galley.
            // Limit this adjustment to the scroll area's child, not the toolbar.
            let font = egui::FontId::proportional(reading.size());
            let row = ui.fonts_mut(|fonts| fonts.row_height(&font));
            ui.spacing_mut().extra_text_line_spacing = reading.line() - row;
            let input = egui::TextEdit::multiline(text)
                .id(id)
                .frame(Frame::NONE)
                .font(font)
                .margin(margin)
                .desired_width(f32::INFINITY)
                .desired_rows(2)
                .hint_text(hint)
                .return_key(Some(egui::KeyboardShortcut::new(
                    egui::Modifiers::SHIFT,
                    egui::Key::Enter,
                )));
            let field = ui.add(input).accessible_name(hint);
            if *focus
                && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()))
                && !ui.ctx().any_popup_open()
            {
                field.request_focus();
                *focus = false;
            }
            field.changed()
        })
        .inner
}

pub(crate) fn input_frame(ui: &Ui, focused: bool) -> Frame {
    let wide = ui.available_width() >= 465.;
    let dark = ui.visuals().dark_mode;
    let t = motion::state(ui, ui.make_persistent_id("compose-focus"), focused);
    let border = tone(
        ui,
        Color32::from_rgb(219, 222, 228),
        Color32::from_rgb(65, 69, 77),
    );
    let accent = ui.visuals().hyperlink_color;
    let edge = border.lerp_to_gamma(accent, t * if dark { 0.84 } else { 0.76 });
    let surface = if dark {
        ui.visuals()
            .panel_fill
            .lerp_to_gamma(Color32::from_rgb(76, 81, 93), 0.22)
    } else {
        ui.visuals().panel_fill.lerp_to_gamma(Color32::WHITE, 0.88)
    };
    Frame::NONE
        .fill(surface)
        .stroke(Stroke::new(1., edge))
        .inner_margin(if wide {
            Margin {
                left: 13,
                right: 12,
                top: 14,
                bottom: 10,
            }
        } else {
            Margin::symmetric(8, 9)
        })
        .corner_radius(if wide { 16 } else { 13 })
        .shadow(egui::epaint::Shadow {
            offset: [0, ((1. - t) * if wide { 3. } else { 2. }).round() as i8],
            blur: (3. + (1. - t) * if wide { 13. } else { 7. }).round() as u8,
            spread: (2. * t).round() as u8,
            color: Color32::from_black_alpha(if dark { 58 } else { 15 })
                .lerp_to_gamma(accent.gamma_multiply(0.16), t),
        })
}

pub(crate) fn send(ui: &mut Ui, ready: bool, label: &str) -> Response {
    let side = if ui.available_width() < 32. { 29. } else { 32. };
    let dark = ui.visuals().dark_mode;
    ui.scope(|ui| {
        let t = motion::state(ui, ui.next_auto_id().with("send-ready"), ready);
        let accent = ui.visuals().hyperlink_color;
        // Change contrast immediately with eligibility; only the tint settles.
        let (ink, fill) = if ready {
            let base = if dark {
                Color32::WHITE
            } else {
                Color32::from_gray(23)
            };
            let ink = if dark {
                Color32::from_gray(18)
            } else {
                Color32::WHITE
            };
            let hover = kit::hover(ui);
            (ink, base.lerp_to_gamma(accent, t * (1. - 0.28 * hover)))
        } else {
            let base = ui
                .visuals()
                .panel_fill
                .lerp_to_gamma(ui.visuals().text_color(), if dark { 0.14 } else { 0.08 });
            (
                ui.visuals().weak_text_color(),
                base.lerp_to_gamma(accent, 0.14 * t),
            )
        };
        ui.visuals_mut().disabled_alpha = 1.;
        ui.spacing_mut().button_padding = vec2(0., 0.);
        let widgets = &mut ui.visuals_mut().widgets;
        for w in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke.color = ink;
        }
        widgets.active.bg_stroke = Stroke::new(1., ink);
        let response = ui.add_enabled(
            ready,
            Button::new(kit::icon(icons::ARROW_UP).size(20.).color(ink))
                .min_size(vec2(side, side))
                .corner_radius(20),
        );
        response.accessible_name(label).on_hover_text(label)
    })
    .inner
}

pub(crate) fn add_button(ui: &mut Ui) -> Response {
    let label = tr!("Add context", "添加资料");
    kit::command(
        ui,
        Button::new(kit::icon(icons::PLUS).size(20.))
            .frame_when_inactive(false)
            .min_size(vec2(30., 30.))
            .corner_radius(15),
        0.,
    )
    .accessible_name(label)
    .on_hover_text(label)
}

/// Appending the marker only opens the local picker. No sources are selected implicitly.
pub(crate) fn request_mention(query: &mut String, focus: &mut bool) {
    if super::trailing_mention(query).is_none() {
        if !query.is_empty() && !query.ends_with(char::is_whitespace) {
            query.push(' ');
        }
        query.push('@');
    }
    *focus = true;
}

pub(super) fn chevron_width(ui: &Ui) -> f32 {
    kit::text_width(ui, kit::icon(icons::CARET_DOWN).size(11.)) + 5.
}

/// Bounds for a one-line picker. A small label never buys a wide empty button.
pub(super) fn picker_width(ui: &Ui, label: &str) -> f32 {
    kit::text_width(ui, RichText::new(label).size(14.))
        + chevron_width(ui)
        + 16.
        + 5.
        + 2. * ui.spacing().button_padding.x
        + 2.
}

pub(crate) fn chooser(ui: &mut Ui, name: &str, icon: &'static str, width: f32) -> Response {
    picker(ui, name, name, kit::icon(icon).size(16.).into(), width)
}

pub(super) fn picker(
    ui: &mut Ui,
    name: &str,
    description: &str,
    mark: egui::Atom<'_>,
    limit: f32,
) -> Response {
    let natural = picker_width(ui, name);
    let mut width = natural.min(limit).min(ui.available_width()).max(30.);
    let button = if width >= natural {
        Button::new((
            mark,
            kit::row_text(RichText::new(name).size(14.)),
            kit::icon(icons::CARET_DOWN).size(11.).weak(),
        ))
    } else if width >= natural - chevron_width(ui)
        || width >= 16. + 5. + 2. * ui.spacing().button_padding.x + 30.
    {
        Button::new((mark, kit::row_text(RichText::new(name).size(14.))))
    } else {
        width = 30.;
        Button::new(mark)
    };
    ui.add_sized(
        [width, 30.],
        button
            .gap(5.)
            .truncate()
            .corner_radius(9)
            .frame_when_inactive(false),
    )
    .accessible_name(description)
    .on_hover_text(description)
}

pub(crate) fn model_button(ui: &mut Ui, name: &str, model: &str, max_width: f32) -> Response {
    let mark = egui::Atom::paint(vec2(16., 16.), |ui, args| {
        brand::paint(ui, args.rect, model)
    });
    picker(ui, name, model, mark, max_width)
}

pub(crate) fn user_message(ui: &mut Ui, query: &str) {
    let max = (ui.available_width() * 0.84 - 28.).max(65.);
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        let tint = ui.visuals().panel_fill.lerp_to_gamma(
            ui.visuals().hyperlink_color,
            if ui.visuals().dark_mode { 0.14 } else { 0.075 },
        );
        Frame::NONE
            .fill(tint)
            .corner_radius(egui::CornerRadius {
                ne: 5,
                ..egui::CornerRadius::same(17)
            })
            .inner_margin(Margin::symmetric(15, 11))
            .show(ui, |ui| {
                ui.set_max_width(max);
                ui.add(
                    Label::new(rich::prose(ui, query))
                        .wrap()
                        .halign(Align::Min)
                        .selectable(true),
                );
            });
    });
}

pub(crate) fn response_heading(ui: &mut Ui, model: &str, copy_title: Option<&str>) -> bool {
    ui.add_space(14.);
    let clicked = ui
        .horizontal(|ui| {
            motif::emblem(ui, 23.);
            ui.label(kit::emphasis(tr!("ResearchDesk", "研舟"), 14.));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let copy =
                    copy_title.is_some_and(|label| kit::tool(ui, icons::COPY, label).clicked());
                ui.add(Label::new(RichText::new(model).weak().size(13.)).truncate())
                    .on_hover_text(model);
                copy
            })
            .inner
        })
        .inner;
    ui.add_space(6.);
    clicked
}

pub(crate) fn compact_pill(ui: &mut Ui, id: Id, glyph: &'static str, label: &str) -> bool {
    const LEADING: f32 = 32.;
    const REMOVE: f32 = 28.;
    const GUTTER: f32 = 4.;
    let width = ui.available_width();
    ui.push_id(id, |ui| {
        let title = kit::caption(
            ui,
            RichText::new(label).size(14.),
            width - LEADING - REMOVE - 2. * GUTTER,
            usize::MAX,
        );
        let height = (title.size().y + 12.).max(32.);
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let tint = ui.visuals().hyperlink_color;
        let fill = tint.gamma_multiply(if ui.visuals().dark_mode { 0.13 } else { 0.065 });
        ui.painter().rect_filled(rect, 8., fill);
        let at = rect.left_center() + vec2(LEADING, -title.size().y * 0.5);
        ui.painter().galley(at, title, ui.visuals().text_color());

        // Both controls stay on the first line, even for a title taller than the scroll area.
        kit::paint_icon(ui, glyph, rect.min + vec2(16., 16.), tint);
        let close = egui::Rect::from_min_size(
            rect.right_top() + vec2(-REMOVE - GUTTER, 2.),
            vec2(REMOVE, REMOVE),
        );
        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
        ui.spacing_mut().interact_size = close.size();
        let tip = tr!("Remove attachment", "移除附件");
        let response = ui
            .place(
                close,
                Button::new(kit::icon(icons::X).size(16.))
                    .frame_when_inactive(false)
                    .corner_radius(6),
            )
            .accessible_name(tip)
            .on_hover_text(tip);
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(label));
        response.clicked()
    })
    .inner
}

#[test]
fn long_answer_entrance_keeps_scroll_extent_and_copy_target_stable() {
    use crate::ui::{kit::geometry, theme};

    let ctx = egui::Context::default();
    theme::install(&ctx);
    typography::apply(
        &ctx,
        typography::Face::Windows,
        typography::Reading::ExtraLarge,
    );
    let reply =
        "This result applies only to the selected collection. 仅限本次结果。\n\n".repeat(30);
    let draw = |reduced| {
        theme::motion::configure(&ctx, reduced);
        let mut extent = egui::Vec2::ZERO;
        let scene = geometry::draw(&ctx, 292., vec![], |ui| {
            extent = egui::ScrollArea::vertical()
                .show(ui, |ui| {
                    response_heading(ui, "Model", Some("Copy answer"));
                    ui.scope(|ui| {
                        theme::motion::enter(ui, 42);
                        rich::answer(ui, &reply);
                    });
                })
                .content_size;
        });
        let copy = scene.button("Copy answer");
        assert!(scene.full_text("Model").right() < copy.left());
        assert!(extent.y > 520. && extent.x <= 293.);
        (copy, extent)
    };
    // Let the scroll area learn that the reply needs a vertical scrollbar.
    draw(false);
    assert_eq!(draw(false), draw(true));
}

#[test]
fn large_reading_keeps_two_draft_lines_and_the_send_arrow_visible_at_330() {
    use crate::ui::{
        kit::geometry,
        theme,
        theme::typography::{self, Face, Reading},
    };

    let ctx = egui::Context::default();
    theme::install(&ctx);
    let reading = Reading::ExtraLarge;
    typography::apply(&ctx, Face::Windows, reading);
    let mut draft = String::from("图索引 HNSW\nRecall 0.95");
    let mut focus = false;
    let scene = geometry::draw(&ctx, 330., vec![], |ui| {
        user_message(ui, "QPS 120\n向量检索");
        input_frame(ui, false).show(ui, |ui| {
            ui.set_width(ui.available_width());
            editor(ui, Id::unique("draft"), &mut draft, &mut focus, "Ask", 230.);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    send(ui, true, "Send");
                });
            });
        });
    });
    let bubble = scene.text("QPS 120\n向量检索", 2, false);
    let input = scene.text(&draft, 2, false);
    let arrow = scene.button("Send");
    assert!((input.height() - 2. * reading.line()).abs() <= 1.);
    assert!((input.height() - bubble.height()).abs() <= 1.);
    assert!(arrow.top() >= input.bottom() && arrow.right() > 300.);
}

#[test]
fn attachment_rows_wrap_inside_the_composer_and_remove_only_the_clicked_title() {
    use crate::ui::{kit::geometry, theme};
    use egui::{Event, Modifiers, PointerButton};

    let titles = [
        "Efficient and robust approximate nearest neighbor search with hierarchical graph indexes",
        "检索评测 https://example.org/longunbrokenidentifierforreproducibleexperimentalevidence1234567890",
    ];
    for width in [800., 292.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut removed = None;
        let mut draw = |events| {
            geometry::draw(&ctx, width, events, |ui| {
                input_frame(ui, false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (i, title) in titles.iter().enumerate() {
                        let row =
                            |ui: &mut Ui| compact_pill(ui, Id::unique(i), icons::FILE_PDF, title);
                        let clicked = if width == 800. {
                            row(ui)
                        } else {
                            ui.allocate_ui_with_layout(
                                vec2(ui.available_width(), 0.),
                                Layout::right_to_left(Align::Center),
                                row,
                            )
                            .inner
                        };
                        if clicked {
                            removed = Some(i);
                        }
                    }
                    ui.label("Draft");
                });
            })
        };
        let scene = draw(vec![]);
        let mut controls = scene.buttons(tr!("Remove attachment", "移除附件"));
        assert_eq!(controls.len(), 2);
        controls.sort_by(|a, b| a.top().total_cmp(&b.top()));
        let mut bottom = 0_f32;
        for (i, title) in titles.iter().enumerate() {
            let text = if width == 800. {
                scene.text(title, 1, false)
            } else {
                scene.full_text(title)
            };
            let close = controls[i];
            assert!(text.top() >= bottom && text.right() < close.left());
            assert!(close.right() > width - 36. && close.center().y <= text.bottom());
            if width == 800. {
                assert!(text.width() > 400.);
            } else {
                assert!(text.height() > close.height());
            }
            bottom = text.bottom().max(close.bottom());
        }
        assert!(bottom < scene.full_text("Draft").top());
        let pos = controls[1].center();
        for pressed in [true, false] {
            draw(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(removed, Some(1));
    }
}
