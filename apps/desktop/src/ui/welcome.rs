//! First-run surfaces use the entire workspace, not the paper or project detail panes.
use super::kit::{self, icons};
use egui::{
    vec2, Align, Color32, Layout, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
};
use rd_core::tr;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Space {
    Library,
    Projects,
}

/// Native vector artwork. Scales with the workspace zoom and uses no font glyphs or bitmaps.
fn illustration(ui: &mut Ui, space: Space, height: f32) {
    let scale = (height / 146.).min(ui.available_width() / 280.);
    let (r, _) = ui.allocate_exact_size(vec2(280., 146.) * scale, Sense::hover());
    let p = ui.painter_at(r);
    let point = |x: f32, y: f32| r.min + vec2(x, y) * scale;
    let dark = ui.visuals().dark_mode;
    let pair = |light, night| if dark { night } else { light };
    let rgb = Color32::from_rgb;
    let ink = pair(rgb(75, 92, 128), rgb(165, 188, 224));
    let paper = pair(rgb(255, 255, 255), rgb(48, 56, 73));
    let edge = pair(rgb(170, 185, 208), rgb(97, 117, 146));
    let faint = pair(rgb(210, 220, 235), rgb(70, 83, 107));
    let blue = pair(rgb(51, 111, 221), rgb(121, 167, 255));
    let tint = pair(rgb(228, 238, 255), rgb(51, 71, 109));
    let line = |a: Pos2, b: Pos2, w: f32, c| p.line_segment([a, b], Stroke::new(w * scale, c));
    let panel = |x, y, w, h, corner: f32, fill: Color32, stroke: Color32| {
        p.rect(
            Rect::from_min_size(point(x, y), vec2(w, h) * scale),
            corner * scale,
            fill,
            Stroke::new(scale, stroke),
            StrokeKind::Inside,
        );
    };
    for i in 0..19 {
        for j in 0..9 {
            let x = (i as f32 - 9.) / 9.;
            let y = (j as f32 - 4.) / 4.;
            let opacity = (1.2 - x * x - y * y).clamp(0., 1.);
            if opacity > 0. {
                p.circle_filled(
                    point(140. + x * 133., 73. + y * 61.),
                    scale,
                    edge.gamma_multiply(opacity),
                );
            }
        }
    }
    let sheet = |x: f32, y: f32, w: f32, h: f32, tilt: f32, bg, accent| {
        let q = |u: f32, v: f32| point(x + u - tilt * v, y + v + tilt * u);
        let card = |dy: f32, fill, border| {
            p.add(Shape::convex_polygon(
                vec![q(0., dy), q(w, dy), q(w, h + dy), q(0., h + dy)],
                fill,
                Stroke::new(scale, border),
            ))
        };
        card(3., Color32::from_black_alpha(12), Color32::TRANSPARENT);
        card(0., bg, edge);
        line(q(10., 13.), q(w * 0.68, 13.), 3.5, accent);
        for (row, len) in [0.92, 0.73, 0.98, 0.84].into_iter().enumerate() {
            let dy = 24. + row as f32 * 6.;
            line(q(10., dy), q(10. + (w - 20.) * len, dy), 1.8, edge);
        }
        for (i, size) in [0.35, 0.72, 0.51, 0.95, 0.8].into_iter().enumerate() {
            let u = 13. + i as f32 * 8.;
            line(q(u, h - 12.), q(u, h - 12. - size * 21.), 4., accent);
        }
    };
    match space {
        Space::Library => {
            sheet(75., 42., 67., 85., -0.18, tint, blue);
            sheet(151., 25., 63., 89., 0.17, paper, ink);
            sheet(102., 17., 72., 98., -0.04, paper, blue);
            let center = point(180., 95.);
            line(point(195., 110.), point(212., 127.), 8., ink);
            p.circle(center, 24. * scale, tint, Stroke::new(4. * scale, ink));
            line(point(166., 101.), point(174., 92.), 2.8, blue);
            line(point(174., 92.), point(182., 97.), 2.8, blue);
            line(point(182., 97.), point(193., 84.), 2.8, blue);
            for (x, y) in [(166., 101.), (174., 92.), (182., 97.), (193., 84.)] {
                p.circle_filled(point(x, y), 2.6 * scale, blue);
            }
        }
        Space::Projects => {
            panel(69., 42., 57., 34., 8., ink, ink);
            panel(69., 52., 140., 69., 8., ink, ink);
            sheet(92., 30., 69., 82., -0.12, paper, blue);
            sheet(141., 16., 60., 87., 0.1, paper, ink);
            panel(66., 72., 148., 56., 9., faint, edge);
            panel(66., 64., 148., 61., 9., tint, edge);
            let nodes = [(113., 94.), (137., 82.), (162., 103.)];
            for pair in nodes.windows(2) {
                line(
                    point(pair[0].0, pair[0].1),
                    point(pair[1].0, pair[1].1),
                    2.5,
                    blue,
                );
            }
            for (x, y) in nodes {
                p.circle(
                    point(x, y),
                    5. * scale,
                    paper,
                    Stroke::new(2.4 * scale, blue),
                );
            }
        }
    }
}

pub(super) fn intro(ui: &mut Ui, space: Space, actions: impl FnOnce(&mut Ui)) {
    let (title, description) = match space {
        Space::Library => (
            tr!("Start your library", "从一篇论文开始"),
            tr!(
                "Drop PDFs or BibTeX files here, or open an existing vault.",
                "拖入 PDF 或 BibTeX 文件，也可以打开已有的知识库。"
            ),
        ),
        Space::Projects => (
            tr!("Start a research project", "开始一个研究课题"),
            tr!(
                "Keep the papers, code and drafts for one question together.",
                "围绕一个研究问题，整理文献、代码和写作草稿。"
            ),
        ),
    };
    let available = ui.available_height().min(ui.clip_rect().height());
    let narrow = ui.available_width() < 324.;
    // Reserve the wrapped description and a second row of actions before scaling artwork.
    let controls = if narrow { 222. } else { 158. };
    let art = (available - controls - 12.).clamp(0., 150.);
    let height = controls + if art >= 60. { art } else { 0. };
    ui.add_space(((available - height) * 0.43).max(0.));
    ui.vertical_centered(|ui| {
        if art >= 60. {
            illustration(ui, space, art);
            ui.add_space(12.);
        }
        ui.label(kit::emphasis(title, if narrow { 21. } else { 26. }));
        ui.add_space(5.);
        ui.add(
            egui::Label::new(RichText::new(description).size(14.5).weak())
                .wrap()
                .halign(Align::Center),
        );
        ui.add_space(20.);
        ui.spacing_mut().button_padding = vec2(16., 8.);
        ui.spacing_mut().interact_size.y = 38.;
        ui.spacing_mut().item_spacing.x = 12.;
        if space == Space::Library && !narrow {
            let slot = 149.;
            ui.allocate_ui_with_layout(
                vec2(2. * slot + 12., 42.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    actions(ui);
                },
            );
        } else {
            actions(ui);
        }
    });
}

pub(super) fn launch(
    ui: &mut Ui,
    glyph: &'static str,
    label: &str,
    primary: bool,
) -> egui::Response {
    ui.scope(|ui| {
        let dark = ui.visuals().dark_mode;
        let button = if primary {
            let foreground = if dark {
                Color32::from_gray(18)
            } else {
                Color32::WHITE
            };
            let colors = if dark { [245, 220, 202] } else { [32, 53, 13] };
            let palette = &mut ui.visuals_mut().widgets;
            for (look, gray) in [
                &mut palette.inactive,
                &mut palette.hovered,
                &mut palette.active,
            ]
            .into_iter()
            .zip(colors)
            {
                look.weak_bg_fill = Color32::from_gray(gray);
                look.fg_stroke.color = foreground;
                look.bg_stroke = Stroke::NONE;
            }
            egui::Button::new((
                kit::icon(glyph).color(foreground),
                kit::emphasis(label, 14.).color(foreground),
            ))
        } else {
            egui::Button::new((kit::icon(glyph), kit::emphasis(label, 14.)))
                .stroke(ui.visuals().window_stroke)
        };
        ui.add(button.gap(8.).min_size(vec2(149., 38.)).corner_radius(9))
            .accessible_name(label)
    })
    .inner
}

pub(super) fn new_project(ui: &mut Ui) -> bool {
    launch(ui, icons::PLUS, tr!("New project", "新建课题"), true).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_actions_stay_visible_and_centered_without_an_inspector() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        for space in [Space::Projects, Space::Library] {
            for size in [vec2(1568., 1010.), vec2(646., 300.), vec2(350., 360.)] {
                let screen = Rect::from_min_size(Pos2::ZERO, size);
                let body = Rect::from_min_max(egui::pos2(58., 52.), screen.max - vec2(10., 8.));
                let mut boxes = Vec::new();
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |root| {
                        let mut ui = root.new_child(
                            egui::UiBuilder::new()
                                .max_rect(body)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        intro(&mut ui, space, |ui| {
                            if space == Space::Projects {
                                boxes.push(launch(ui, icons::PLUS, "New project", true).rect);
                            } else {
                                boxes.push(launch(ui, icons::PLUS, "Import papers", true).rect);
                                boxes
                                    .push(launch(ui, icons::FOLDER_OPEN, "Open vault", false).rect);
                            }
                        });
                    },
                );
                output.drop_without_applying_deltas();
                let area = boxes.iter().copied().reduce(Rect::union).unwrap();
                assert!(
                    body.expand(1.).contains_rect(area),
                    "off-screen controls: {area:?} in {body:?}"
                );
                assert!(
                    (area.center().x - body.center().x).abs() < 10.,
                    "{area:?} in {body:?}"
                );
                assert!(boxes.windows(2).all(|pair| !pair[0].intersects(pair[1])));
            }
        }
    }
}
