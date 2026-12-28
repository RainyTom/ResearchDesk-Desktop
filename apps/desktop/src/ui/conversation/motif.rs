// Origami sailboat emblem for ResearchDesk, with a north-star accent.
use egui::{Color32, Pos2, Sense, Shape, Stroke, Vec2};

pub(crate) fn emblem(ui: &mut egui::Ui, side: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let dark = ui.visuals().dark_mode;
    let accent = ui.visuals().hyperlink_color;
    let painter = ui.painter_at(rect);
    paint(&painter, rect, accent, dark);
}

/// A chart's horizon and bearing ticks, confined to the empty-state illustration.
pub(super) fn horizon(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(272., 62.), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect);
    let accent = ui.visuals().hyperlink_color;
    let center = rect.center();
    for sign in [-1., 1.] {
        let point = |x, y| center + Vec2::new(sign * x, y);
        for (start, end, weight) in [(35., 62., 0.39), (62., 98., 0.24), (98., 130., 0.12)] {
            painter.line_segment(
                [point(start, 8.), point(end, 8.)],
                Stroke::new(1., accent.gamma_multiply(weight)),
            );
        }
        for i in 0..7 {
            let x = 48. + i as f32 * 12.;
            let length = if i % 3 == 0 { 3. } else { 1.5 };
            painter.line_segment(
                [point(x, 8. - length), point(x, 8. + length)],
                Stroke::new(1., accent.gamma_multiply(0.32)),
            );
        }
        painter.circle_filled(point(36., 8.), 1.7, accent.gamma_multiply(0.62));
    }
    paint(
        &painter,
        egui::Rect::from_center_size(center, Vec2::splat(62.)),
        accent,
        ui.visuals().dark_mode,
    );
}

fn poly(painter: &egui::Painter, points: Vec<Pos2>, fill: Color32) {
    painter.add(Shape::convex_polygon(points, fill, Stroke::NONE));
}

pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect, accent: egui::Color32, dark: bool) {
    if !painter.clip_rect().intersects(rect) || !rect.is_positive() {
        return;
    }
    let painter = painter.with_clip_rect(rect);
    let size = rect.width().min(rect.height());
    let large = size >= 44.0;
    let mix = |a: Color32, b: Color32, t: f32| {
        Color32::from_rgb(
            (f32::from(a.r()) * (1.0 - t) + f32::from(b.r()) * t).round() as u8,
            (f32::from(a.g()) * (1.0 - t) + f32::from(b.g()) * t).round() as u8,
            (f32::from(a.b()) * (1.0 - t) + f32::from(b.b()) * t).round() as u8,
        )
    };
    let navy = Color32::from_rgb(16, 30, 56);
    let darkest = mix(accent, navy, if dark { 0.58 } else { 0.72 });
    let deep = mix(accent, navy, if dark { 0.34 } else { 0.52 });
    let mid = mix(accent, Color32::WHITE, if dark { 0.14 } else { 0.04 });
    let pale = mix(accent, Color32::WHITE, if dark { 0.52 } else { 0.48 });
    let sparkle = mix(accent, Color32::WHITE, if dark { 0.40 } else { 0.22 });
    let pt = |x: f32, y: f32| rect.min + Vec2::new(x * rect.width(), y * rect.height());
    let peak = pt(0.435, 0.075);
    let main_fold = pt(0.285, 0.330);
    let mast_fold = pt(0.435, 0.330);
    let stern = pt(0.135, 0.585);
    let deck_mid = pt(0.435, 0.585);
    let jib_top = pt(0.435, 0.185);
    let jib_mast = pt(0.435, 0.385);
    let jib_mid = pt(0.640, 0.385);
    let bow = pt(0.845, 0.585);
    let hull_stern = pt(0.095, 0.585);
    let hull_bow = pt(0.885, 0.585);
    let bottom_stern = pt(0.215, 0.820);
    let bottom_mid = pt(0.495, 0.820);
    let bottom_bow = pt(0.765, 0.820);
    // Adjacent facets share exact edges, so the folds remain crisp at both sizes.
    poly(&painter, vec![peak, mast_fold, main_fold], pale);
    poly(&painter, vec![main_fold, deck_mid, stern], mid);
    poly(&painter, vec![main_fold, mast_fold, deck_mid], deep);
    poly(&painter, vec![jib_top, jib_mid, jib_mast], mid);
    poly(&painter, vec![jib_mast, jib_mid, bow, deck_mid], pale);
    poly(
        &painter,
        vec![hull_stern, deck_mid, bottom_mid, bottom_stern],
        darkest,
    );
    poly(
        &painter,
        vec![deck_mid, hull_bow, bottom_bow, bottom_mid],
        deep,
    );
    if large {
        // Pennant, north star, and ripples appear only at hero size.
        poly(&painter, vec![peak, pt(0.565, 0.130), jib_top], sparkle);
        let center = pt(0.855, 0.115);
        let star = [
            pt(0.855, 0.028),
            pt(0.876, 0.094),
            pt(0.942, 0.115),
            pt(0.876, 0.136),
            pt(0.855, 0.202),
            pt(0.834, 0.136),
            pt(0.768, 0.115),
            pt(0.834, 0.094),
        ];
        for i in 0..star.len() {
            let fill = if i % 2 == 0 { sparkle } else { pale };
            poly(
                &painter,
                vec![center, star[i], star[(i + 1) % star.len()]],
                fill,
            );
        }
        let water = mix(mid, pale, 0.52);
        let stroke = Stroke::new((size * 0.022).max(1.0), water);
        painter.line_segment([pt(0.22, 0.9), pt(0.49, 0.9)], stroke);
        painter.line_segment([pt(0.55, 0.9), pt(0.70, 0.9)], stroke);
    }
}
