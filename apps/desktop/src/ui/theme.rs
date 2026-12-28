//! Native typography and the two palettes used by the workspace chrome.

pub(crate) mod backdrop;
pub(crate) mod fields;
pub(crate) mod motion;
pub(crate) mod palette;
pub(crate) mod transition;
pub(crate) mod typography;

use egui::{vec2, Color32, Context, Frame, Margin, Stroke, Style, ThemePreference, Ui};

/// Install both themes and the available Windows fonts once at startup.
/// Missing faces fall through to egui's built-ins and eframe's system provider.
pub fn install(ctx: &Context) {
    typography::install(ctx);
    ctx.all_styles_mut(configure);
    fields::install(ctx);
    ctx.set_theme(ThemePreference::System);
}

fn configure(style: &mut Style) {
    style.animation_time = motion::DURATION;
    style.spacing.item_spacing = vec2(7.0, 4.0);
    style.spacing.button_padding = vec2(8.0, 2.5);
    style.spacing.interact_size.y = 26.0;
    style.spacing.window_margin = Margin::same(12);
    style.spacing.menu_margin = Margin::same(7);
    style.spacing.menu_width = 260.;
    style.spacing.combo_height = 366.;

    let v = &mut style.visuals;
    let dark = v.dark_mode;
    let tone = |light: u32, night: u32| {
        let [_, r, g, b] = if dark { night } else { light }.to_be_bytes();
        Color32::from_rgb(r, g, b)
    };
    let paper = tone(0xffffff, 0x191b1e);
    let sidebar = tone(0xf5f6f8, 0x141517);
    let text = tone(0x242a35, 0xe3e8f0);
    let strong = tone(0x111927, 0xf7f9fc);
    let edge = Stroke::new(1.0, tone(0xe5e8ee, 0x343942));
    let control_edge = Stroke::new(1.0, tone(0xd9dfe8, 0x424a57));
    let accent = palette::Accent::default().color(dark);
    let active = tone(0xe4eaf3, 0x363e4b);
    let hover = tone(0xedf1f6, 0x2b313b);
    v.window_fill = paper;
    v.panel_fill = paper;
    v.window_stroke = edge;
    v.window_corner_radius = 12.into();
    v.menu_corner_radius = 12.into();
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 7],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 92 } else { 32 }),
    };
    v.text_cursor.stroke = Stroke::new(1.6, accent);
    v.faint_bg_color = sidebar;
    v.extreme_bg_color = tone(0xf9fafb, 0x15171b);
    // Neutral is the pre-apply default; `palette::apply` retunes this per paper.
    v.weak_text_color = Some(palette::Paper::Neutral.weak_text_color(dark));
    // Keep a visible fade on disabled controls, but far less than egui's 0.5:
    // at 0.75 a disabled label still reads at AA contrast once blended over
    // its panel (see the contrast tests below).
    v.disabled_alpha = 0.75;
    v.selection.bg_fill = active;
    v.selection.stroke = Stroke::new(1.0, accent);
    v.hyperlink_color = accent;
    v.warn_fg_color = tone(0x925400, 0xffc472);
    v.error_fg_color = tone(0xb32937, 0xff939d);
    let widgets = &mut v.widgets;
    for (widget, fill, foreground, border) in [
        (&mut widgets.noninteractive, sidebar, text, edge),
        (
            &mut widgets.inactive,
            tone(0xf3f5f8, 0x262c35),
            text,
            control_edge,
        ),
        (&mut widgets.hovered, hover, strong, control_edge),
        (
            &mut widgets.active,
            active,
            strong,
            Stroke::new(1.0, accent),
        ),
        (&mut widgets.open, active, strong, control_edge),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke.color = foreground;
        widget.bg_stroke = border;
        widget.corner_radius = 8.into();
        widget.expansion = 0.0;
    }
    widgets.inactive.weak_bg_fill = tone(0xf9fafb, 0x23262c);
}

/// Frame for a docked tool panel; `vertical_margin` is in logical points.
pub fn chrome(ui: &Ui, vertical_margin: i8) -> Frame {
    Frame::NONE
        .fill(ui.visuals().panel_fill)
        .inner_margin(Margin::symmetric(8, vertical_margin))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    /// Color left after egui paints `foreground` at `alpha` opacity over `behind`:
    /// `multiply_opacity` premultiplies in gamma space, then the GPU blends.
    fn faded(foreground: Color32, behind: Color32, alpha: f32) -> Color32 {
        behind.blend(foreground.gamma_multiply(alpha))
    }
    fn applied(dark: bool, accent: palette::Accent, paper: palette::Paper) -> Style {
        let mut style = Style::default();
        style.visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        configure(&mut style);
        palette::apply(&mut style, accent, paper);
        style
    }
    /// Every surface secondary or standard text is actually painted on:
    /// paper panel/window/sidebar/field fills, widget fills, the field frame,
    /// combo and library selection tints, and the kit row wash at its
    /// hover-only, selected-only and hovered-selected extremes.
    fn backgrounds(style: &Style) -> Vec<(String, Color32)> {
        let v = &style.visuals;
        let mut out: Vec<(String, Color32)> = vec![
            ("panel".into(), v.panel_fill),
            ("window".into(), v.window_fill),
            ("faint/sidebar".into(), v.faint_bg_color),
            ("extreme".into(), v.extreme_bg_color),
            (
                "noninteractive fill".into(),
                v.widgets.noninteractive.bg_fill,
            ),
            (
                "noninteractive weak fill".into(),
                v.widgets.noninteractive.weak_bg_fill,
            ),
            ("inactive fill".into(), v.widgets.inactive.bg_fill),
            ("inactive weak fill".into(), v.widgets.inactive.weak_bg_fill),
            ("hovered fill".into(), v.widgets.hovered.bg_fill),
            ("hovered weak fill".into(), v.widgets.hovered.weak_bg_fill),
            ("active fill".into(), v.widgets.active.bg_fill),
            ("active weak fill".into(), v.widgets.active.weak_bg_fill),
            ("open fill".into(), v.widgets.open.bg_fill),
            ("open weak fill".into(), v.widgets.open.weak_bg_fill),
            ("selection".into(), v.selection.bg_fill),
            (
                "field inactive".into(),
                super::fields::frame(v, egui::widget_style::WidgetState::Inactive).fill,
            ),
            (
                "field hovered".into(),
                super::fields::frame(v, egui::widget_style::WidgetState::Hovered).fill,
            ),
            (
                "field active".into(),
                super::fields::frame(v, egui::widget_style::WidgetState::Active).fill,
            ),
            (
                "combo selection".into(),
                v.window_fill.lerp_to_gamma(v.hyperlink_color, 0.11),
            ),
        ];
        let wash_alpha = if v.dark_mode { 0.16 } else { 0.105 };
        for (over, selected) in [(1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            let tint = v.text_color().lerp_to_gamma(v.hyperlink_color, selected);
            let wash =
                tint.gamma_multiply(wash_alpha * (selected + over * (0.56 - selected * 0.20)));
            out.push((
                format!("row wash over={over} selected={selected} on panel"),
                v.panel_fill.blend(wash),
            ));
            out.push((
                format!("row wash over={over} selected={selected} on sidebar"),
                v.faint_bg_color.blend(wash),
            ));
        }
        let accent = v.hyperlink_color;
        let tint_alpha = if v.dark_mode { 36 } else { 21 };
        let sel_tint =
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), tint_alpha);
        out.push((
            "library selection tint on panel".into(),
            v.panel_fill.blend(sel_tint),
        ));
        out.push((
            "library selection tint on sidebar".into(),
            v.faint_bg_color.blend(sel_tint),
        ));
        out
    }

    #[test]
    fn secondary_and_standard_text_pass_on_every_applied_surface() {
        for dark in [false, true] {
            for paper in palette::Paper::ALL {
                for accent in palette::Accent::ALL {
                    let style = applied(dark, accent, paper);
                    let v = &style.visuals;
                    for (name, background) in backgrounds(&style) {
                        for (what, foreground) in [
                            ("secondary", v.weak_text_color()),
                            ("standard", v.text_color()),
                        ] {
                            assert!(
                                contrast(foreground, background) >= 4.5,
                                "{what} text on {name}: {paper:?} {accent:?} dark={dark}"
                            );
                        }
                    }
                    for (name, background) in [
                        ("panel", v.panel_fill),
                        ("sidebar", v.faint_bg_color),
                        ("extreme", v.extreme_bg_color),
                    ] {
                        for (what, foreground) in
                            [("warning", v.warn_fg_color), ("error", v.error_fg_color)]
                        {
                            assert!(
                                contrast(foreground, background) >= 4.5,
                                "{what} text on {name}: {paper:?} dark={dark}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn faded_disabled_labels_stay_readable_without_full_opacity() {
        for dark in [false, true] {
            for paper in palette::Paper::ALL {
                for accent in palette::Accent::ALL {
                    let style = applied(dark, accent, paper);
                    let v = &style.visuals;
                    let alpha = v.disabled_alpha;
                    assert!(
                        alpha < 1.0 && alpha >= 0.7,
                        "disabled fade retained at {alpha}: {paper:?} dark={dark}"
                    );
                    let combos = [
                        (
                            "inactive button",
                            v.widgets.inactive.fg_stroke.color,
                            v.widgets.inactive.weak_bg_fill,
                            v.panel_fill,
                        ),
                        (
                            "inactive button strong fill",
                            v.widgets.inactive.fg_stroke.color,
                            v.widgets.inactive.bg_fill,
                            v.panel_fill,
                        ),
                        (
                            "label on sidebar",
                            v.text_color(),
                            v.faint_bg_color,
                            v.faint_bg_color,
                        ),
                        ("label on panel", v.text_color(), v.panel_fill, v.panel_fill),
                        (
                            "hovered button",
                            v.widgets.hovered.fg_stroke.color,
                            v.widgets.hovered.weak_bg_fill,
                            v.panel_fill,
                        ),
                        (
                            "active button",
                            v.widgets.active.fg_stroke.color,
                            v.widgets.active.weak_bg_fill,
                            v.panel_fill,
                        ),
                    ];
                    for (name, foreground, fill, behind) in combos {
                        let bg = faded(fill, behind, alpha);
                        let ink = faded(foreground, bg, alpha);
                        assert!(
                            contrast(ink, bg) >= 4.5,
                            "disabled {name}: {paper:?} {accent:?} dark={dark}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn palette_reapplication_keeps_weak_disabled_and_motion_settings() {
        for dark in [false, true] {
            let mut style = Style::default();
            style.visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            configure(&mut style);
            let alpha = style.visuals.disabled_alpha;
            let animation = style.animation_time;
            for paper in palette::Paper::ALL {
                for accent in palette::Accent::ALL {
                    palette::apply(&mut style, accent, paper);
                    assert_eq!(
                        style.visuals.weak_text_color,
                        Some(paper.weak_text_color(dark)),
                        "{paper:?} dark={dark}"
                    );
                    assert_eq!(style.visuals.disabled_alpha, alpha);
                    assert_eq!(style.animation_time, animation);
                    assert_eq!(style.visuals.panel_fill, paper.surfaces(dark)[0]);
                }
            }
        }
    }
}
