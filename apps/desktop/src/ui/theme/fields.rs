//! Field geometry stays fixed across hover, keyboard focus and open menus.
use egui::{
    class::HasClasses as _,
    epaint::Shadow,
    theme::{DefaultStyle, StyleProvider},
    widget_style::{ButtonStyle, StyleArgs, TextEditStyle, WidgetState},
    Button, ComboBox, Context, Frame, Margin, Stroke, TextEdit, Visuals,
};

struct Fields;

pub(super) fn install(ctx: &Context) {
    ctx.add_widget_theme::<TextEditStyle>(Fields);
    ctx.add_widget_theme::<ButtonStyle>(Fields);
}

pub(crate) fn frame(v: &Visuals, state: WidgetState) -> Frame {
    let active = state == WidgetState::Active;
    let hover = state == WidgetState::Hovered;
    let accent = v.hyperlink_color;
    let ink = v.text_color();
    let face = v.panel_fill;
    let base = if v.dark_mode {
        face.lerp_to_gamma(ink, 0.055)
    } else {
        v.extreme_bg_color
    };
    let fill = if active || hover {
        if v.dark_mode {
            base.lerp_to_gamma(ink, 0.026)
        } else {
            face
        }
    } else {
        base
    };
    let border = if active {
        face.lerp_to_gamma(accent, if v.dark_mode { 0.84 } else { 0.76 })
    } else {
        face.lerp_to_gamma(ink, if hover { 0.32 } else { 0.15 })
    };
    let mut frame = Frame::NONE
        .inner_margin(Margin::symmetric(10, 6))
        .corner_radius(9)
        .fill(fill)
        .stroke(Stroke::new(1., border));
    if active {
        frame.shadow = Shadow {
            offset: [0, 0],
            blur: 1,
            spread: 2,
            color: accent.gamma_multiply(0.15),
        };
    }
    frame
}

impl StyleProvider<TextEditStyle> for Fields {
    fn style(&mut self, args: &StyleArgs<'_>) -> TextEditStyle {
        let mut field: TextEditStyle = DefaultStyle.style(args);
        if !args.classes.has_class(&TextEdit::CLASS_READ_ONLY) {
            field.atom_layout.frame = frame(&args.style.visuals, args.state);
        }
        field
    }
}

impl StyleProvider<ButtonStyle> for Fields {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let mut button: ButtonStyle = DefaultStyle.style(args);
        let v = &args.style.visuals;
        let layout = &mut button.atom_layout;
        if args.classes.has_class(&ComboBox::CLASS) {
            let open = args.classes.has_class(&ComboBox::CLASS_OPEN);
            layout.frame = frame(
                v,
                if open {
                    WidgetState::Active
                } else {
                    args.state
                },
            );
            layout.align2 = Some(egui::Align2::LEFT_CENTER);
            layout.gap = 7.;
        } else if args.classes.has_class(&Button::CLASS_SELECTED)
            && args.stack.contained_in(egui::UiKind::Menu)
        {
            layout.frame.fill = v
                .window_fill
                .lerp_to_gamma(v.hyperlink_color, if v.dark_mode { 0.18 } else { 0.095 });
            layout.frame.corner_radius = 7.into();
        }
        button
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_opening_a_picker_do_not_move_the_controls_or_the_row_below() {
        let id = egui::Id::unique("question");
        let draw = |ctx: &Context, text: &mut String, events| {
            let mut rects = [egui::Rect::NOTHING; 3];
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320., 380.),
                )),
                events,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                rects[0] = ui
                    .add(
                        TextEdit::singleline(text)
                            .id(id)
                            .desired_width(f32::INFINITY),
                    )
                    .rect;
                rects[1] = crate::ui::kit::combo("locale")
                    .width(ui.available_width())
                    .selected_text("简体中文")
                    .show_ui(ui, |ui| {
                        ui.label("English");
                    })
                    .response
                    .rect;
                rects[2] = ui.button("Continue").rect;
            });
            let option = output.shapes.iter().find_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                let bounds = t.galley.mesh_bounds.translate(t.pos.to_vec2());
                (t.galley.text() == "English" && shape.clip_rect.expand(1.).contains_rect(bounds))
                    .then_some(bounds)
            });
            output.drop_without_applying_deltas();
            (rects, option)
        };
        for theme in [egui::ThemePreference::Light, egui::ThemePreference::Dark] {
            let ctx = Context::default();
            super::super::install(&ctx);
            ctx.set_theme(theme);
            let mut text = String::new();
            let (initial, closed) = draw(&ctx, &mut text, vec![]);
            assert!(closed.is_none());
            assert!(initial[0].height() >= 30. && initial[1].height() >= 30.);
            assert!((initial[0].height() - initial[1].height()).abs() <= 2.);
            ctx.memory_mut(|m| m.request_focus(id));
            assert_eq!(
                initial,
                draw(&ctx, &mut text, vec![egui::Event::Text("检索".into())]).0
            );
            let pos = initial[1].center();
            for pressed in [true, false] {
                let click = egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                };
                assert_eq!(
                    initial,
                    draw(&ctx, &mut text, vec![egui::Event::PointerMoved(pos), click]).0
                );
            }
            let (open, option) = draw(&ctx, &mut text, vec![]);
            assert_eq!(initial, open);
            let option = option.expect("the dropdown must paint its full option after opening");
            assert!(option.top() >= open[1].bottom() && option.bottom() < 380.);
            assert_eq!(text, "检索");
        }
    }
}
