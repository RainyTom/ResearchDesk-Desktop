//! Test-only CPU painter for the `app::proof` harness.
//!
//! `frame` consumes every [`egui::FullOutput`] handed to it: texture sets are
//! applied immediately, texture frees are drained (an unapplied
//! [`egui::TexturesDelta`] panics on drop in debug builds) and queued for
//! removal at the start of the next frame, and the latest shapes are retained
//! un-tessellated. Tessellation happens only in `save`, on demand.
//!
//! Frees are deferred because painting is deferred: egui's contract is
//! "apply sets before painting, free after painting", and a mesh in the
//! retained frame may still reference a texture freed in that same frame.
//! Removing a queued free at the start of the next `frame` (before that
//! frame's sets are applied) preserves that ordering for `save`.
//!
//! Color model (egui 0.38.1): [`Color32`] texels and vertex colors are sRGBA
//! with premultiplied alpha. The GPU shader computes
//! `src = vertex_color * texel` per channel, then blends premultiplied
//! (`One` / `OneMinusSrcAlpha` for RGB). The framebuffer here is kept
//! premultiplied in gamma space and unmultiplied only for the PNG write.
//! Sampling mirrors egui-wgpu's predictable filtering: nearest is
//! `floor(uv * size)`, linear is bilinear over taps at `uv * size - 0.5`,
//! both honouring the texture wrap mode.
//!
//! Unsupported, by design: `Primitive::Callback` (a GPU paint callback
//! cannot run on the CPU; such primitives are skipped), meshes whose texture
//! never arrived in a delta (backend-owned `TextureId::User` textures;
//! skipped), and minification/mipmaps (only the magnification filter is
//! honoured, which is the relevant mode at pixels_per_point = 1). Scrolled
//! content needs no special handling: shapes are already in screen
//! coordinates and each primitive carries its clip rectangle.
//!
//! Single viewport is assumed, matching the harness: the retained shapes
//! are the latest `FullOutput`'s.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Context as _;
use egui::epaint::{ClippedShape, Primitive, Vertex};
use egui::{Color32, ImageData, TextureFilter, TextureId, TextureWrapMode};
use image::{codecs::png::PngEncoder, ImageEncoder as _};

/// One CPU copy of an egui texture: premultiplied RGBA, row-major.
struct CpuTexture {
    width: u32,
    height: u32,
    pixels: Vec<[u8; 4]>,
    filter: TextureFilter,
    wrap: TextureWrapMode,
}

/// Test-only CPU renderer: retains the latest frame, rasterizes on `save`.
#[derive(Default)]
pub(super) struct Painter {
    textures: HashMap<TextureId, CpuTexture>,
    /// Drained frees, removed at the start of the next `frame`.
    pending_free: Vec<TextureId>,
    shapes: Vec<ClippedShape>,
    pixels_per_point: f32,
    /// Captured in `frame` so a later `save` uses this frame's theme.
    background: Color32,
    has_frame: bool,
}

impl Painter {
    /// Consume one frame: apply its texture delta, queue its frees, and
    /// retain its shapes for a possible later `save`.
    pub(super) fn frame(&mut self, ctx: &egui::Context, mut output: egui::FullOutput) {
        // Frees queued by the previous frame take effect now, before this
        // frame's sets: the previous frame's shapes are replaced below and
        // any `save` of them has already run.
        for id in std::mem::take(&mut self.pending_free) {
            self.textures.remove(&id);
        }

        let mut delta = std::mem::take(&mut output.textures_delta);
        for (id, deltas) in delta.set.drain() {
            for patch in deltas {
                self.apply(id, patch);
            }
        }
        // Drain (do not drop) the frees so `delta` is empty on drop; removal
        // is deferred to the next frame, see the module docs.
        self.pending_free.extend(delta.free.drain());
        debug_assert!(delta.is_empty());

        self.background = ctx.global_style().visuals.panel_fill;
        self.pixels_per_point = sane_pixels_per_point(output.pixels_per_point);
        self.shapes = std::mem::take(&mut output.shapes);
        self.has_frame = true;
        // `output` drops here with an empty textures_delta: no warning.
    }

    /// Tessellate the retained frame and write it as a PNG at the given
    /// pixel size. The caller supplies a frame at pixels_per_point = 1, so
    /// points map 1:1 to pixels; a different stored scale is still applied
    /// to vertex and clip coordinates.
    pub(super) fn save(
        &mut self,
        ctx: &egui::Context,
        width: u32,
        height: u32,
        path: &Path,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(self.has_frame, "painter save called before any frame");
        anyhow::ensure!(width > 0 && height > 0, "painter save has zero size");

        let primitives = ctx.tessellate(self.shapes.clone(), self.pixels_per_point);

        let num_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .context("screenshot size overflow")?;
        let mut framebuffer = vec![0_u8; num_bytes];
        let background = self.background.to_array();
        for pixel in framebuffer.chunks_exact_mut(4) {
            pixel.copy_from_slice(&background);
        }

        for primitive in &primitives {
            let clip = clip_pixels(primitive.clip_rect, self.pixels_per_point, width, height);
            if clip.2 <= clip.0 || clip.3 <= clip.1 {
                continue;
            }
            match &primitive.primitive {
                Primitive::Mesh(mesh) => {
                    if let Some(texture) = self.textures.get(&mesh.texture_id) {
                        draw_mesh(
                            &mut framebuffer,
                            width,
                            clip,
                            texture,
                            mesh,
                            self.pixels_per_point,
                        );
                    }
                    // No CPU copy of this texture ever arrived (a backend
                    // `TextureId::User` texture): skip the mesh, see docs.
                }
                Primitive::Clear(rect) => {
                    clear_rect(&mut framebuffer, width, clip, *rect, self.pixels_per_point);
                }
                // A GPU paint callback cannot run here; skip it, see docs.
                Primitive::Callback(_) => {}
            }
        }

        unmultiply(&mut framebuffer);

        let mut file = std::fs::File::create(path).context("create screenshot PNG")?;
        PngEncoder::new(&mut file)
            .write_image(&framebuffer, width, height, image::ExtendedColorType::Rgba8)
            .context("encode screenshot PNG")?;
        file.sync_all().context("flush screenshot PNG")?;
        Ok(())
    }

    /// Apply one `ImageDelta` (whole replacement or a positioned patch) to
    /// the CPU copy of texture `id`.
    fn apply(&mut self, id: TextureId, delta: egui::epaint::ImageDelta) {
        // `Color` is the only `ImageData` variant in egui 0.38.1.
        let ImageData::Color(image) = &delta.image;
        let patch_w = image.width();
        let patch_h = image.height();
        match delta.pos {
            None => {
                self.textures.insert(
                    id,
                    CpuTexture {
                        width: patch_w as u32,
                        height: patch_h as u32,
                        pixels: image.pixels().iter().map(|c| c.to_array()).collect(),
                        filter: delta.options.magnification,
                        wrap: delta.options.wrap_mode,
                    },
                );
            }
            Some([px, py]) => {
                let texture = self.textures.entry(id).or_insert_with(|| CpuTexture {
                    width: 0,
                    height: 0,
                    pixels: Vec::new(),
                    filter: delta.options.magnification,
                    wrap: delta.options.wrap_mode,
                });
                // A patch outside the stored size (a delta arriving without
                // its whole update first) grows the copy, transparent-filled.
                let need_w = (px + patch_w) as u32;
                let need_h = (py + patch_h) as u32;
                if need_w > texture.width || need_h > texture.height {
                    let new_w = need_w.max(texture.width);
                    let new_h = need_h.max(texture.height);
                    let mut pixels = vec![[0_u8; 4]; new_w as usize * new_h as usize];
                    for y in 0..texture.height as usize {
                        let row = y * texture.width as usize;
                        pixels[y * new_w as usize..y * new_w as usize + texture.width as usize]
                            .copy_from_slice(&texture.pixels[row..row + texture.width as usize]);
                    }
                    texture.width = new_w;
                    texture.height = new_h;
                    texture.pixels = pixels;
                }
                for row in 0..patch_h {
                    let src = &image.pixels()[row * patch_w..(row + 1) * patch_w];
                    let start = (py + row) * texture.width as usize + px;
                    texture.pixels[start..start + patch_w]
                        .iter_mut()
                        .zip(src)
                        .for_each(|(dst, src)| *dst = src.to_array());
                }
                texture.filter = delta.options.magnification;
                texture.wrap = delta.options.wrap_mode;
            }
        }
    }
}

fn sane_pixels_per_point(pixels_per_point: f32) -> f32 {
    if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    }
}

/// Scissor rectangle in framebuffer pixels: `(x0, y0, x1, y1)` with `x1`/`y1`
/// exclusive, intersected with the framebuffer.
fn clip_pixels(
    clip: egui::Rect,
    pixels_per_point: f32,
    width: u32,
    height: u32,
) -> (i32, i32, i32, i32) {
    let x0 = (clip.min.x * pixels_per_point)
        .floor()
        .clamp(0.0, width as f32) as i32;
    let y0 = (clip.min.y * pixels_per_point)
        .floor()
        .clamp(0.0, height as f32) as i32;
    let x1 = (clip.max.x * pixels_per_point)
        .ceil()
        .clamp(0.0, width as f32) as i32;
    let y1 = (clip.max.y * pixels_per_point)
        .ceil()
        .clamp(0.0, height as f32) as i32;
    (x0, y0, x1, y1)
}

/// Set the pixel-centre-covered part of `rect` (intersected with `clip`) to
/// transparent black, without blending.
fn clear_rect(
    framebuffer: &mut [u8],
    width: u32,
    clip: (i32, i32, i32, i32),
    rect: egui::Rect,
    pixels_per_point: f32,
) {
    let x0 = ((rect.min.x * pixels_per_point - 0.5).ceil() as i32).max(clip.0);
    let y0 = ((rect.min.y * pixels_per_point - 0.5).ceil() as i32).max(clip.1);
    let x1 = ((rect.max.x * pixels_per_point - 0.5).ceil() as i32).min(clip.2);
    let y1 = ((rect.max.y * pixels_per_point - 0.5).ceil() as i32).min(clip.3);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for y in y0..y1 {
        let start = (y as u32 * width + x0 as u32) as usize * 4;
        let row = &mut framebuffer[start..start + (x1 - x0) as usize * 4];
        for pixel in row.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 0]);
        }
    }
}

fn draw_mesh(
    framebuffer: &mut [u8],
    width: u32,
    clip: (i32, i32, i32, i32),
    texture: &CpuTexture,
    mesh: &egui::Mesh,
    pixels_per_point: f32,
) {
    for [ia, ib, ic] in mesh.triangles() {
        let (Some(a), Some(b), Some(c)) = (
            mesh.vertices.get(ia as usize),
            mesh.vertices.get(ib as usize),
            mesh.vertices.get(ic as usize),
        ) else {
            continue;
        };
        draw_triangle(framebuffer, width, clip, texture, pixels_per_point, a, b, c);
    }
}

/// Scanline triangle fill. Cost is O(rows + covered pixels): each row's
/// x-interval comes from intersecting the triangle edges with the scanline,
/// and attributes are interpolated incrementally along the row from
/// barycentric weights evaluated once per row. Constant-UV and
/// constant-color triangles (the common untextured, glyph, and image cases)
/// take paths that skip per-pixel sampling or tint interpolation.
#[allow(clippy::too_many_arguments)]
fn draw_triangle(
    framebuffer: &mut [u8],
    width: u32,
    clip: (i32, i32, i32, i32),
    texture: &CpuTexture,
    pixels_per_point: f32,
    a: &Vertex,
    b: &Vertex,
    c: &Vertex,
) {
    let colors = [a.color.to_array(), b.color.to_array(), c.color.to_array()];
    if colors == [[0, 0, 0, 0]; 3] {
        return;
    }
    let xs = [
        a.pos.x * pixels_per_point,
        b.pos.x * pixels_per_point,
        c.pos.x * pixels_per_point,
    ];
    let ys = [
        a.pos.y * pixels_per_point,
        b.pos.y * pixels_per_point,
        c.pos.y * pixels_per_point,
    ];
    // Barycentric denominator and x-gradients of the weights.
    let denom = (ys[1] - ys[2]) * (xs[0] - xs[2]) + (xs[2] - xs[1]) * (ys[0] - ys[2]);
    if !denom.is_finite() || denom == 0.0 {
        return;
    }
    let dwx = [
        (ys[1] - ys[2]) / denom,
        (ys[2] - ys[0]) / denom,
        (ys[0] - ys[1]) / denom,
    ];
    let grad_x = |values: [f32; 3]| values[0] * dwx[0] + values[1] * dwx[1] + values[2] * dwx[2];

    let x_start = ((min3(xs) - 0.5).ceil() as i32).max(clip.0);
    let x_end = ((max3(xs) - 0.5).ceil() as i32).min(clip.2);
    let y_start = ((min3(ys) - 0.5).ceil() as i32).max(clip.1);
    let y_end = ((max3(ys) - 0.5).ceil() as i32).min(clip.3);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let uv_const = a.uv == b.uv && b.uv == c.uv;
    let color_const = a.color == b.color && b.color == c.color;
    let const_texel = uv_const.then(|| sample(texture, a.uv.x, a.uv.y));
    // Fully constant source colour: fill rows without any interpolation.
    let const_src = if uv_const && color_const {
        const_texel.map(|texel| multiply(texel, colors[0]))
    } else {
        None
    };

    let du = grad_x([a.uv.x, b.uv.x, c.uv.x]);
    let dv = grad_x([a.uv.y, b.uv.y, c.uv.y]);
    let dcolor = [
        grad_x([
            f32::from(colors[0][0]),
            f32::from(colors[1][0]),
            f32::from(colors[2][0]),
        ]),
        grad_x([
            f32::from(colors[0][1]),
            f32::from(colors[1][1]),
            f32::from(colors[2][1]),
        ]),
        grad_x([
            f32::from(colors[0][2]),
            f32::from(colors[1][2]),
            f32::from(colors[2][2]),
        ]),
        grad_x([
            f32::from(colors[0][3]),
            f32::from(colors[1][3]),
            f32::from(colors[2][3]),
        ]),
    ];
    let texel_is_white = const_texel == Some([255, 255, 255, 255]);
    let tint_is_white = colors[0] == [255, 255, 255, 255];

    for py in y_start..y_end {
        let y = py as f32 + 0.5;
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        let mut hits = 0;
        for &(i, j) in &[(0, 1), (1, 2), (2, 0)] {
            if (ys[i] <= y && y < ys[j]) || (ys[j] <= y && y < ys[i]) {
                let x = xs[i] + (y - ys[i]) * (xs[j] - xs[i]) / (ys[j] - ys[i]);
                lo = lo.min(x);
                hi = hi.max(x);
                hits += 1;
            }
        }
        if hits < 2 {
            continue;
        }
        let row_lo = ((lo - 0.5).ceil() as i32).max(x_start);
        let row_hi = ((hi - 0.5).ceil() as i32).min(x_end);
        if row_lo >= row_hi {
            continue;
        }
        let start = (py as u32 * width + row_lo as u32) as usize * 4;
        let row = &mut framebuffer[start..start + (row_hi - row_lo) as usize * 4];

        if let Some(src) = const_src {
            fill_row(row, src);
            continue;
        }

        // Attributes at the leftmost pixel centre, then step along the row.
        let x = row_lo as f32 + 0.5;
        let w0 = ((ys[1] - ys[2]) * (x - xs[2]) + (xs[2] - xs[1]) * (y - ys[2])) / denom;
        let w1 = ((ys[2] - ys[0]) * (x - xs[2]) + (xs[0] - xs[2]) * (y - ys[2])) / denom;
        let w2 = 1.0 - w0 - w1;
        let mut uv = [
            w0 * a.uv.x + w1 * b.uv.x + w2 * c.uv.x,
            w0 * a.uv.y + w1 * b.uv.y + w2 * c.uv.y,
        ];
        let mut color = [
            w0 * f32::from(colors[0][0])
                + w1 * f32::from(colors[1][0])
                + w2 * f32::from(colors[2][0]),
            w0 * f32::from(colors[0][1])
                + w1 * f32::from(colors[1][1])
                + w2 * f32::from(colors[2][1]),
            w0 * f32::from(colors[0][2])
                + w1 * f32::from(colors[1][2])
                + w2 * f32::from(colors[2][2]),
            w0 * f32::from(colors[0][3])
                + w1 * f32::from(colors[1][3])
                + w2 * f32::from(colors[2][3]),
        ];

        if uv_const {
            let texel = const_texel.unwrap_or([0, 0, 0, 0]);
            for dst in row.chunks_exact_mut(4) {
                let tint = [
                    to_u8(color[0]),
                    to_u8(color[1]),
                    to_u8(color[2]),
                    to_u8(color[3]),
                ];
                let src = if texel_is_white {
                    tint
                } else {
                    multiply(texel, tint)
                };
                blend(dst, src);
                color[0] += dcolor[0];
                color[1] += dcolor[1];
                color[2] += dcolor[2];
                color[3] += dcolor[3];
            }
        } else if color_const {
            let tint = colors[0];
            for dst in row.chunks_exact_mut(4) {
                let texel = sample(texture, uv[0], uv[1]);
                let src = if tint_is_white {
                    texel
                } else {
                    multiply(texel, tint)
                };
                blend(dst, src);
                uv[0] += du;
                uv[1] += dv;
            }
        } else {
            for dst in row.chunks_exact_mut(4) {
                let tint = [
                    to_u8(color[0]),
                    to_u8(color[1]),
                    to_u8(color[2]),
                    to_u8(color[3]),
                ];
                let src = multiply(sample(texture, uv[0], uv[1]), tint);
                blend(dst, src);
                uv[0] += du;
                uv[1] += dv;
                color[0] += dcolor[0];
                color[1] += dcolor[1];
                color[2] += dcolor[2];
                color[3] += dcolor[3];
            }
        }
    }
}

fn min3(values: [f32; 3]) -> f32 {
    values[0].min(values[1]).min(values[2])
}

fn max3(values: [f32; 3]) -> f32 {
    values[0].max(values[1]).max(values[2])
}

#[inline(always)]
fn to_u8(value: f32) -> u8 {
    (value + 0.5).clamp(0.0, 255.0) as u8
}

/// Componentwise premultiplied multiplication, as in the egui shader:
/// `src = vertex_color * texel` with both operands already premultiplied.
#[inline(always)]
fn multiply(a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
    let mut out = [0_u8; 4];
    for i in 0..4 {
        out[i] = ((u32::from(a[i]) * u32::from(b[i]) + 127) / 255) as u8;
    }
    out
}

/// Premultiplied blend matching egui-wgpu's blend state: RGB is
/// `src + dst * (1 - src_a)`, alpha is `src_a * (1 - dst_a) + dst_a`.
#[inline(always)]
fn blend(dst: &mut [u8], src: [u8; 4]) {
    let src_a = u32::from(src[3]);
    if src_a == 255 {
        dst.copy_from_slice(&src);
        return;
    }
    if src == [0, 0, 0, 0] {
        return;
    }
    let inv = 255 - src_a;
    for i in 0..3 {
        let value = u32::from(src[i]) + (u32::from(dst[i]) * inv + 127) / 255;
        dst[i] = value.min(255) as u8;
    }
    let dst_a = u32::from(dst[3]);
    dst[3] = (((src_a * (255 - dst_a) + 127) / 255) + dst_a).min(255) as u8;
}

fn fill_row(row: &mut [u8], src: [u8; 4]) {
    if src[3] == 255 {
        for dst in row.chunks_exact_mut(4) {
            dst.copy_from_slice(&src);
        }
    } else {
        for dst in row.chunks_exact_mut(4) {
            blend(dst, src);
        }
    }
}

/// Sample a premultiplied texel at `uv`, honouring the texture's filter and
/// wrap mode (mirrors egui-wgpu's predictable filtering).
fn sample(texture: &CpuTexture, u: f32, v: f32) -> [u8; 4] {
    if texture.width == 0 || texture.height == 0 {
        return [0, 0, 0, 0];
    }
    let width = i64::from(texture.width);
    let height = i64::from(texture.height);
    let texel = |x: i64, y: i64| -> [u8; 4] {
        let x = wrap_index(x, width, texture.wrap) as usize;
        let y = wrap_index(y, height, texture.wrap) as usize;
        texture.pixels[y * texture.width as usize + x]
    };
    match texture.filter {
        TextureFilter::Nearest => texel(
            (u * texture.width as f32).floor() as i64,
            (v * texture.height as f32).floor() as i64,
        ),
        TextureFilter::Linear => {
            let x = u * texture.width as f32 - 0.5;
            let y = v * texture.height as f32 - 0.5;
            let x0 = x.floor() as i64;
            let y0 = y.floor() as i64;
            let fx = x - x0 as f32;
            let fy = y - y0 as f32;
            let top_left = texel(x0, y0);
            let top_right = texel(x0 + 1, y0);
            let bottom_left = texel(x0, y0 + 1);
            let bottom_right = texel(x0 + 1, y0 + 1);
            let mut out = [0_u8; 4];
            for i in 0..4 {
                let top = mix(f32::from(top_left[i]), f32::from(top_right[i]), fx);
                let bottom = mix(f32::from(bottom_left[i]), f32::from(bottom_right[i]), fx);
                out[i] = to_u8(mix(top, bottom, fy));
            }
            out
        }
    }
}

#[inline(always)]
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn wrap_index(index: i64, size: i64, mode: TextureWrapMode) -> usize {
    match mode {
        TextureWrapMode::ClampToEdge => index.clamp(0, size - 1) as usize,
        TextureWrapMode::Repeat => index.rem_euclid(size) as usize,
        TextureWrapMode::MirroredRepeat => {
            let period = 2 * size;
            let phase = index.rem_euclid(period);
            if phase < size {
                phase as usize
            } else {
                (period - 1 - phase) as usize
            }
        }
    }
}

/// Convert the premultiplied framebuffer to unmultiplied RGBA for PNG.
/// Opaque pixels are already correct; alpha 0 is kept as-is, matching
/// [`Color32::to_srgba_unmultiplied`].
fn unmultiply(framebuffer: &mut [u8]) {
    for pixel in framebuffer.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha == 0 || alpha == 255 {
            continue;
        }
        let unmultiplied = Color32::from_rgba_premultiplied(pixel[0], pixel[1], pixel[2], alpha)
            .to_srgba_unmultiplied();
        pixel.copy_from_slice(&unmultiplied);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A red rect wider than its clip must stop at the clip edge, and text
    /// must appear: this exercises texture-set consumption (the font atlas
    /// arrives as a delta), clipping, and glyph sampling end to end.
    #[test]
    #[ignore = "proof painter smoke test; run with the app::proof harness"]
    fn clipping_and_font_atlas_render() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Light);
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(40.0, 20.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };

        let mut painter = Painter::default();
        // Two frames: the first carries the font-atlas delta.
        for _ in 0..2 {
            let output = ctx.run_ui(input.clone(), |ui| {
                let p = ui.painter_at(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(20.0, 20.0),
                ));
                p.rect_filled(screen, egui::CornerRadius::ZERO, Color32::RED);
                ui.label("Ag");
            });
            painter.frame(&ctx, output);
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("painter.png");
        painter.save(&ctx, 40, 20, &path).unwrap();
        let image = image::open(&path).unwrap().to_rgba8();

        // Inside the clip the rect is red; at x = 20 the clip has cut it
        // off, leaving the light panel background.
        let inside = image.get_pixel(19, 19);
        assert!(
            inside[0] > 200 && inside[1] < 80 && inside[2] < 80,
            "{inside:?}"
        );
        let clipped = image.get_pixel(20, 19);
        assert!(clipped[1] > 200 && clipped[2] > 200, "{clipped:?}");

        // Glyph pixels over the red rect have their R pulled well below
        // pure red as coverage rises, while G/B stay low; the unpainted
        // background is light grey on every channel. A pixel meeting this
        // therefore proves the font atlas texture was applied.
        let has_glyph_pixel = (0..20_u32).any(|y| {
            (0..20_u32).any(|x| {
                let p = image.get_pixel(x, y);
                p[0] < 180 && p[1] < 80 && p[2] < 80
            })
        });
        assert!(has_glyph_pixel, "no glyph pixels; font atlas not applied");
    }
}
