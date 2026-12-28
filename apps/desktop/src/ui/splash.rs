//! Startup splash: an original two-page spread opening from the spine
//! (left original page, right translation page), then fading into the
//! workspace. Purely decorative and non-interactive: it never consumes
//! pointer input, and any press or key skips it. Disabled under the
//! offscreen proof harness (`RD_UI_PROOF`) so screenshots stay clean.
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use rd_core::tr;

/// Total splash duration in seconds (open, hold, fade).
pub(crate) const DURATION: f64 = 1.6;

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// `(open01, alpha01)` for an elapsed time in seconds.
pub(crate) fn phase(elapsed: f64) -> (f32, f32) {
    let t = elapsed.max(0.) as f32;
    let open = smooth(t / 0.85);
    let alpha = 1. - smooth((t - 1.15) / 0.45);
    (open, alpha)
}

/// Paint the splash over the whole viewport on the foreground layer.
pub(crate) fn paint(ctx: &egui::Context, elapsed: f64) {
    let (open, alpha) = phase(elapsed);
    if alpha <= 0. || open <= 0. {
        return;
    }
    let rect = ctx.content_rect();
    if !rect.is_positive() {
        return;
    }
    let dark = ctx.global_style().visuals.dark_mode;
    let tint = |c: Color32, a: f32| c.gamma_multiply(alpha * a);
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("splash"),
    ));
    let bg = if dark {
        Color32::from_rgb(18, 22, 30)
    } else {
        Color32::from_rgb(246, 247, 249)
    };
    painter.rect_filled(rect, 0., tint(bg, 1.));
    let accent = ctx.global_style().visuals.hyperlink_color;
    let strong = ctx.global_style().visuals.strong_text_color();
    let weak = ctx.global_style().visuals.weak_text_color();
    let center = rect.center() + Vec2::new(0., -18.);
    let page_w = (rect.width() * 0.20).min(210.).max(90.) * open;
    let page_h = page_w * 1.32;
    let top = center.y - page_h / 2.;
    let bottom = center.y + page_h / 2.;
    let page_fill = tint(
        if dark {
            Color32::from_rgb(30, 36, 48)
        } else {
            Color32::WHITE
        },
        1.,
    );
    let edge = Stroke::new(1.2, tint(accent, 0.55));
    // Left (original) and right (translation) pages unfold from the spine.
    for side in [-1f32, 1.] {
        let outer_x = center.x + side * page_w;
        let page = Rect::from_min_max(
            Pos2::new(outer_x.min(center.x), top),
            Pos2::new(outer_x.max(center.x), bottom),
        );
        painter.rect_filled(page, 3., page_fill);
        painter.rect_stroke(page, 3., edge, egui::StrokeKind::Inside);
        // Text lines appear staggered as the page opens.
        let line_y0 = top + page_h * 0.22;
        for i in 0..6 {
            let reveal = (open * 1.5 - i as f32 * 0.14).clamp(0., 1.);
            if reveal <= 0. {
                continue;
            }
            let y = line_y0 + i as f32 * page_h * 0.11;
            let inset = page_w * 0.14;
            let span = page_w * 0.72 * reveal;
            let x0 = if side < 0. {
                center.x - inset - span
            } else {
                center.x + inset
            };
            painter.line_segment(
                [Pos2::new(x0, y), Pos2::new(x0 + span, y)],
                Stroke::new(2.2, tint(if i % 2 == 0 { accent } else { weak }, 0.5)),
            );
        }
    }
    // Spine.
    painter.line_segment(
        [
            Pos2::new(center.x, top - 4.),
            Pos2::new(center.x, bottom + 4.),
        ],
        Stroke::new(1.5, tint(accent, 0.65)),
    );
    // Brand emblem centred on the spread; the motif palette is opaque, so
    // it only shows while the splash is fully opaque, then fades with the
    // pages (drawn under the same alpha by shrinking into the fade).
    if alpha > 0.98 {
        let emblem =
            Rect::from_center_size(center + Vec2::new(0., -page_h * 0.18), Vec2::splat(52.));
        super::conversation::motif::paint(&painter, emblem, accent, dark);
    }
    let rise = (1. - open) * 10.;
    let name_y = bottom + 34. + rise;
    painter.text(
        Pos2::new(center.x, name_y),
        Align2::CENTER_CENTER,
        tr!("ResearchDesk", "研舟"),
        FontId::proportional(27.),
        tint(strong, 1.),
    );
    painter.text(
        Pos2::new(center.x, name_y + 30.),
        Align2::CENTER_CENTER,
        tr!(
            "Evidence-first research workspace",
            "以证据为先的科研工作台"
        ),
        FontId::proportional(13.),
        tint(weak, 1.),
    );
    // Expanding rule under the wordmark.
    let rule_w = 132. * open;
    painter.line_segment(
        [
            Pos2::new(center.x - rule_w / 2., name_y + 52.),
            Pos2::new(center.x + rule_w / 2., name_y + 52.),
        ],
        Stroke::new(2., tint(accent, 0.8)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_draws_the_wordmark_mid_open() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let scene = crate::ui::kit::geometry::draw(&ctx, 800., vec![], |ui| {
            super::paint(ui.ctx(), 0.4);
        });
        scene.full_text("ResearchDesk");
    }

    #[test]
    fn phase_opens_holds_then_fades() {
        assert_eq!(phase(0.), (0., 1.));
        let (open, alpha) = phase(0.45);
        assert!(open > 0.4 && open < 0.6 && alpha == 1.);
        let (open, alpha) = phase(1.0);
        assert_eq!(open, 1.);
        assert_eq!(alpha, 1.);
        let (_, alpha) = phase(1.4);
        assert!(alpha > 0.1 && alpha < 0.9);
        let (_, alpha) = phase(DURATION);
        assert!(alpha <= 0.01);
    }
}
