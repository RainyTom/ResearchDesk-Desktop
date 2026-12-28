//! Paint-only transitions. Widget geometry, input and focus never depend on progress.
use std::hash::{DefaultHasher, Hash, Hasher};

use egui::{
    Context, Id, Ui,
    style::{KineticScrollStyle, ScrollAnimation},
};

pub(super) const DURATION: f32 = 0.15;

/// Apply after appearance changes, before creating the next frame's UIs.
/// The palette and the existing viewport transition both use this style value.
pub(crate) fn configure(ctx: &Context, reduced: bool) {
    let duration = if reduced { 0. } else { DURATION };
    let (scroll, kinetic) = if reduced {
        (
            ScrollAnimation::none(),
            KineticScrollStyle {
                decay_time: 0.,
                rubber_band: false,
                ..Default::default()
            },
        )
    } else {
        (ScrollAnimation::default(), KineticScrollStyle::default())
    };
    let mut changed = false;
    ctx.all_styles_mut(|style| {
        changed |= style.animation_time != duration
            || style.scroll_animation != scroll
            || style.spacing.scroll.kinetic != kinetic;
        style.animation_time = duration;
        style.scroll_animation = scroll;
        style.spacing.scroll.kinetic = kinetic;
    });
    if changed {
        ctx.clear_animations();
        ctx.request_repaint();
    }
}

/// Reversible easing for a color or decorative mark, never for a hit rectangle.
pub(crate) fn state(ui: &Ui, id: Id, active: bool) -> f32 {
    let duration = ui.style().animation_time.min(DURATION);
    if duration <= 0. {
        return f32::from(active as u8);
    }
    let t = ui.ctx().animate_bool_with_time(id, active, duration);
    t * t * (3. - 2. * t)
}

#[derive(Clone, Copy)]
struct Entrance {
    key: u64,
    started: Option<f64>,
}

/// Call once at the start of a temporary content child with a stable page/turn ID.
/// Reuse the same child slot across page changes; do not key it by streaming text.
pub(crate) fn enter(ui: &mut Ui, key: impl Hash) {
    if !ui.is_visible() {
        return;
    }
    // Keep only one opaque key per slot, even over a long conversation.
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    let key = hasher.finish();
    let ctx = ui.ctx();
    let slot = ui
        .next_auto_id()
        .with(("content-entrance", ctx.viewport_id()));
    let now = ctx.input(|i| i.time);
    let duration = f64::from(ui.style().animation_time.min(DURATION));
    let remaining = ctx.data_mut(|data| {
        let fresh = Entrance {
            key,
            started: Some(now),
        };
        let entry = data.get_temp_mut_or(slot, fresh);
        if entry.key != key {
            *entry = fresh;
        }
        if let Some(start) = entry.started {
            let elapsed = now - start;
            if (0.0..duration).contains(&elapsed) {
                return (1. - elapsed / duration) as f32;
            }
            entry.started = None;
        }
        0.
    });
    if remaining > 0. {
        ctx.request_repaint();
        ui.multiply_opacity(1. - 0.28 * remaining * remaining * remaining);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{RawInput, Theme};

    #[test]
    fn entrance_is_local_settles_and_replays_only_on_a_new_page() {
        let ctx = Context::default();
        configure(&ctx, false);
        let frame = |time, key| {
            let mut opacity = 0.;
            let out = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    ui.set_opacity(0.8);
                    ui.scope(|ui| {
                        enter(ui, key);
                        opacity = ui.opacity();
                        ui.label("Answer");
                    });
                    assert_eq!(ui.opacity(), 0.8);
                },
            );
            out.drop_without_applying_deltas();
            opacity
        };
        let start = frame(0., 1);
        assert!(start > 0. && start < 0.8);
        assert!(frame(0.05, 1) > start);
        assert_eq!(frame(1., 1), 0.8);
        assert_eq!(frame(5., 1), 0.8);
        assert_eq!(frame(6., 2), start);
        assert_eq!(frame(7., 1), start);
    }

    #[test]
    fn reduced_motion_finishes_existing_content_and_survives_theme_switches() {
        let ctx = Context::default();
        let frame = |time, key| {
            let mut opacity = 0.;
            let out = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    enter(ui, key);
                    opacity = ui.opacity();
                },
            );
            out.drop_without_applying_deltas();
            opacity
        };
        configure(&ctx, false);
        assert!(frame(0., 1) < 1.);
        configure(&ctx, true);
        for theme in [Theme::Dark, Theme::Light] {
            ctx.set_theme(theme);
            assert_eq!(ctx.global_style().animation_time, 0.);
            assert_eq!(ctx.global_style().scroll_animation.duration.max, 0.);
            assert_eq!(ctx.global_style().spacing.scroll.kinetic.decay_time, 0.);
            assert!(!ctx.global_style().spacing.scroll.kinetic.rubber_band);
            assert_eq!(frame(0.01, 1), 1.);
        }
        configure(&ctx, false);
        assert!(ctx.global_style().scroll_animation.duration.max > 0.);
        assert!(ctx.global_style().spacing.scroll.kinetic.decay_time > 0.);
        assert_eq!(frame(0.02, 1), 1.);
        assert!(frame(0.03, 2) < 1.);
        ctx.set_theme(Theme::Dark);
        assert!(frame(0.04, 3) < 1.);
    }
}
