//! The live UI paints the new palette. Only the old viewport needs a texture.

use std::{
    f32::consts::TAU,
    sync::{Arc, mpsc},
};

use egui::{
    Color32, ColorImage, Context, Event, LayerId, Mesh, Painter, Pos2, Rect, TextureHandle,
    TextureId, TextureOptions, Theme, ThemePreference, Vec2, epaint::Vertex,
};

const DURATION: f64 = 0.450;
const CAPTURE_TIMEOUT: f64 = 0.200;

/// Owns at most one in-memory readback or texture for the app viewport.
#[derive(Default)]
pub(crate) struct Transition(Option<Wipe>);

struct Wipe {
    rect: Rect,
    scale: f32,
    origin: Pos2,
    target: Theme,
    since: f64,
    phase: Phase,
}

enum Phase {
    Capturing {
        preference: ThemePreference,
        image: mpsc::Receiver<Arc<ColorImage>>,
    },
    Playing(TextureHandle),
}

impl Transition {
    /// Schedule a switch about `origin` in viewport points, replacing any prior switch.
    pub(crate) fn request(&mut self, ctx: &Context, theme: ThemePreference, origin: Pos2) {
        self.0 = None;
        let target = match theme {
            ThemePreference::Dark => Theme::Dark,
            ThemePreference::Light => Theme::Light,
            ThemePreference::System => ctx.system_theme().unwrap_or_else(|| ctx.options(|o| o.fallback_theme)),
        };
        let (rect, scale, now, max_side) = ctx.input(|i| {
            (i.viewport_rect(), i.pixels_per_point(), i.time, i.max_texture_side)
        });
        ctx.request_repaint();
        if target == ctx.theme()
            || ctx.global_style().animation_time <= 0.
            || !resolution(rect, scale).iter().all(|n| (1..=max_side).contains(n))
        {
            ctx.set_theme(theme);
            return;
        }

        // eframe captures the next rendered frame. Keep its palette unchanged until
        // readback. Each callback has its own receiver, so late frames cannot be reused.
        let (send, image) = mpsc::sync_channel(1);
        let wake = ctx.clone();
        ctx.request_screenshot(move |pixels| {
            if send.try_send(pixels).is_ok() { wake.request_repaint(); }
        });
        self.0 = Some(Wipe {
            rect,
            scale,
            origin: rect.clamp(origin),
            target,
            since: now,
            phase: Phase::Capturing { preference: theme, image },
        });
    }

    /// Poll before drawing. Abandon only the effect if capture fails or the view changes.
    pub(crate) fn tick(&mut self, ctx: &Context) {
        let Some(wipe) = &mut self.0 else { return };
        let (now, interrupted) = ctx.input(|i| {
            let interrupted = i.viewport_rect() != wipe.rect
                || i.pixels_per_point() != wipe.scale
                || i.events.iter().any(|e| matches!(e,
                    Event::PointerButton { pressed: true, .. } | Event::Key { pressed: true, .. }
                    | Event::MouseWheel { .. } | Event::Zoom(_)
                ));
            (i.time, interrupted)
        });
        let elapsed = now - wipe.since;
        match &wipe.phase {
            Phase::Capturing { preference, image } => {
                let pixels = if interrupted || ctx.theme() == wipe.target {
                    None
                } else {
                    match image.try_recv() {
                        Ok(pixels) => Some(pixels),
                        Err(mpsc::TryRecvError::Empty) if elapsed < CAPTURE_TIMEOUT => {
                            // The native integration records the next painted frame. Poll at
                            // display cadence and let the readback worker wake us on delivery.
                            ctx.request_repaint_after(std::time::Duration::from_millis(16));
                            return;
                        }
                        Err(_) => None,
                    }
                };
                ctx.set_theme(*preference);
                ctx.request_repaint();
                if let Some(pixels) = pixels
                    && pixels.resolution() == resolution(wipe.rect, wipe.scale)
                    && ctx.theme() == wipe.target
                {
                    wipe.since = now;
                    wipe.phase = Phase::Playing(ctx.load_texture(
                        "theme/old-viewport", pixels, TextureOptions::NEAREST,
                    ));
                } else {
                    self.0 = None;
                }
            }
            Phase::Playing(_) => {
                if interrupted || elapsed >= DURATION || ctx.theme() != wipe.target {
                    self.0 = None;
                }
            }
        }
    }

    /// Paint above settings and window controls, without registering any hit area.
    pub(crate) fn paint(&mut self, ctx: &Context) {
        let Some(wipe) = &self.0 else { return };
        let Phase::Playing(texture) = &wipe.phase else { return };
        let time = ctx.input(|i| (i.time - wipe.since) / DURATION);
        Painter::new(ctx.clone(), LayerId::debug(), wipe.rect)
            .add(wipe.mask(texture.id(), ease_in(time as f32)));
        ctx.request_repaint();
    }
}

fn resolution(rect: Rect, scale: f32) -> [usize; 2] {
    let size = (rect.size() * scale).round();
    [size.x as usize, size.y as usize]
}

// CSS ease-in: solve x(s) for cubic-bezier(0.42, 0, 1, 1), then return y(s).
fn ease_in(time: f32) -> f32 {
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..16 {
        let s = (lo + hi) * 0.5;
        if s * (1.26 + s * (0.48 - 0.74 * s)) < time {
            lo = s;
        } else {
            hi = s;
        }
    }
    lo * lo * (3. - 2. * lo)
}

impl Wipe {
    fn mask(&self, texture: TextureId, progress: f32) -> Mesh {
        let mut mesh = Mesh::with_texture(texture);
        if progress == 0. {
            let uv = Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.));
            mesh.add_rect_with_uv(self.rect, uv, Color32::WHITE);
            return mesh;
        }

        let center = self.origin;
        let radius = (center - self.rect.min).max(self.rect.max - center).length();
        let pixel = self.scale.recip();
        let dark = self.target == Theme::Dark;
        // Dark: keep the light disk. Light: keep the dark annulus outside the hole.
        // Only the moving boundary is feathered, over one physical pixel.
        let edge = radius * if dark { 1. - progress } else { progress };
        let offset = if dark { 0.5 * pixel } else { -0.5 * pixel };
        let solid = (edge - offset).max(0.);
        let clear = (edge + offset).max(0.);
        let vertex = |pos: Pos2, color| Vertex {
            pos,
            uv: ((pos - self.rect.min) / self.rect.size()).to_pos2(),
            color,
        };

        // Keep chord error below 1/8 pixel. The viewport scissor clips the outer ring.
        let count = (TAU * (radius * self.scale).sqrt()).ceil() as u32;
        let step = TAU / count as f32;
        let first = u32::from(dark);
        let stride = if dark { 2 } else { 3 };
        mesh.reserve_vertices((first + count * stride) as usize);
        mesh.reserve_triangles((count * (stride + 1)) as usize);
        if dark {
            mesh.vertices.push(vertex(center, Color32::WHITE));
        }
        for i in 0..count {
            let dir = Vec2::angled(step * i as f32);
            let a = first + i * stride;
            let b = first + ((i + 1) % count) * stride;
            mesh.vertices.push(vertex(center + dir * solid, Color32::WHITE));
            mesh.vertices.push(vertex(center + dir * clear, Color32::TRANSPARENT));
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(b, a + 1, b + 1);
            if dark {
                mesh.add_triangle(0, a, b);
            } else {
                mesh.vertices.push(vertex(center + dir * (radius + pixel), Color32::WHITE));
                mesh.add_triangle(a, b, a + 2);
                mesh.add_triangle(b, b + 2, a + 2);
            }
        }
        mesh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, RawInput, ScreenshotCallback, Shape, ViewportCommand, ViewportId};

    struct Frame {
        capture: Option<ScreenshotCallback>,
        mask: Option<Arc<Mesh>>,
        freed: Vec<TextureId>,
    }

    struct Window {
        ctx: Context,
        transition: Transition,
        rect: Rect,
    }

    impl Window {
        fn new(theme: Theme) -> Self {
            let ctx = Context::default();
            ctx.set_theme(theme);
            Self {
                ctx,
                transition: Transition::default(),
                rect: Rect::from_min_size(pos2(10., 20.), vec2(100., 80.)),
            }
        }

        fn frame(&mut self, time: f64, request: Option<ThemePreference>) -> Frame {
            let input = RawInput {
                screen_rect: Some(self.rect),
                time: Some(time),
                ..Default::default()
            };
            let out = self.ctx.run_ui(input, |ui| {
                self.transition.tick(ui.ctx());
                if let Some(theme) = request {
                    self.transition.request(ui.ctx(), theme, pos2(30., 40.));
                }
                self.transition.paint(ui.ctx());
            });
            let frame = Frame {
                capture: out.viewport_output[&ViewportId::ROOT]
                    .commands
                    .iter()
                    .find_map(|cmd| match cmd {
                        ViewportCommand::Screenshot(callback) => Some(callback.clone()),
                        _ => None,
                    }),
                mask: out.shapes.iter().find_map(|entry| match &entry.shape {
                    Shape::Mesh(mesh) => Some(Arc::clone(mesh)),
                    _ => None,
                }),
                freed: out.textures_delta.free.iter().copied().collect(),
            };
            out.drop_without_applying_deltas();
            frame
        }
    }

    fn pixels() -> Arc<ColorImage> {
        Arc::new(ColorImage::filled([100, 80], Color32::WHITE))
    }

    fn covered(mesh: &Mesh, point: Pos2) -> bool {
        mesh.triangles().any(|indices| {
            let [a, b, c] = indices.map(|i| mesh.vertices[i as usize].pos);
            let side = |a: Pos2, b: Pos2| (b - a).rot90().dot(point - a);
            let sides = [side(a, b), side(b, c), side(c, a)];
            sides.iter().all(|&s| s >= 0.) || sides.iter().all(|&s| s <= 0.)
        })
    }

    #[test]
    fn old_frame_shrinks_to_the_click_or_opens_outward_then_releases_its_texture() {
        for (from, to) in [(Theme::Light, Theme::Dark), (Theme::Dark, Theme::Light)] {
            let mut window = Window::new(from);
            let capture = window.frame(0., Some(to.into())).capture.unwrap();
            assert_eq!(window.ctx.theme(), from);
            capture.complete(pixels());
            let first = window.frame(0.02, None).mask.unwrap();
            assert_eq!(window.ctx.theme(), to);
            assert!(covered(&first, pos2(109.9, 99.9)));
            let mid = window.frame(0.245, None).mask.unwrap();
            // Farthest corner: 100 pt. Halfway through CSS ease-in, radii are 68.5 and 31.5.
            assert_eq!(covered(&mid, pos2(33., 43.)), to == Theme::Dark);
            assert!(covered(&mid, pos2(54., 64.)));
            assert!(covered(&mid, pos2(82., 80.)));
            assert_eq!(covered(&mid, pos2(90., 88.)), to == Theme::Light);
            for vertex in &mid.vertices {
                let mapped = window.rect.min + vertex.uv.to_vec2() * window.rect.size();
                assert!(mapped.distance(vertex.pos) < 0.001);
            }
            let last = window.frame(0.471, None);
            assert!(last.mask.is_none());
            assert!(last.freed.contains(&mid.texture_id));
        }
    }

    #[test]
    fn cancelled_readback_cannot_drive_a_later_switch_and_resize_drops_the_mask() {
        let mut window = Window::new(Theme::Light);
        let stale = window
            .frame(0., Some(ThemePreference::Dark))
            .capture
            .unwrap();
        assert!(window
            .frame(0.01, Some(ThemePreference::Light))
            .capture
            .is_none());
        let current = window
            .frame(0.02, Some(ThemePreference::Dark))
            .capture
            .unwrap();
        stale.complete(pixels());
        assert!(window.frame(0.03, None).mask.is_none());
        assert_eq!(window.ctx.theme(), Theme::Light);
        current.complete(pixels());
        let mask = window.frame(0.04, None).mask.unwrap();
        window.rect.max.x += 20.;
        let resized = window.frame(0.05, None);
        assert!(resized.mask.is_none());
        assert!(resized.freed.contains(&mask.texture_id));
        assert_eq!(window.ctx.theme(), Theme::Dark);
    }

    #[test]
    fn a_missing_capture_still_applies_the_preference_and_late_pixels_are_ignored() {
        let mut window = Window::new(Theme::Light);
        let late = window
            .frame(0., Some(ThemePreference::Dark))
            .capture
            .unwrap();
        assert!(window.frame(0.25, None).mask.is_none());
        assert_eq!(window.ctx.theme(), Theme::Dark);
        late.complete(pixels());
        assert!(window.frame(0.26, None).mask.is_none());
        window
            .ctx
            .options_mut(|options| options.fallback_theme = Theme::Dark);
        assert!(window
            .frame(0.27, Some(ThemePreference::System))
            .capture
            .is_none());
        assert_eq!(
            window.ctx.options(|o| o.theme_preference),
            ThemePreference::System
        );
    }
}
