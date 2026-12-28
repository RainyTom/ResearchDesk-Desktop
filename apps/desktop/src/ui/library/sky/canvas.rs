//! No continuous physics tick. The canvas repaints only for input and a brief focus transition.
use super::*;
use egui::{Color32, CursorIcon, Key, Painter, Pos2, Sense, Shape, Stroke, Vec2, vec2};
use scene::Link;

#[derive(Default)]
pub(super) struct Ink {
    points: Vec<Pos2>,
    lit: Vec<bool>,
    labels: labels::Labels,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Dot(usize),
    Line(usize),
}

impl Layer {
    pub(super) fn color(self, dark: bool) -> Color32 {
        let [r, g, b] = match (self, dark) {
            (Self::Model, false) => [115, 77, 198],
            (Self::Model, true) => [196, 163, 252],
            (Self::Reference, false) => [33, 104, 179],
            (Self::Reference, true) => [109, 178, 251],
            (Self::Wiki, false) => [20, 133, 116],
            (Self::Wiki, true) => [93, 209, 180],
            (Self::Similar, false) => [104, 119, 143],
            (Self::Similar, true) => [158, 173, 197],
        };
        Color32::from_rgb(r, g, b)
    }
}

pub(super) fn community(group: usize, dark: bool) -> Color32 {
    const DARK: [[u8; 3]; 6] = [
        [119, 176, 247],
        [75, 204, 182],
        [182, 158, 250],
        [240, 166, 106],
        [117, 197, 221],
        [219, 144, 182],
    ];
    const LIGHT: [[u8; 3]; 6] = [
        [51, 106, 187],
        [19, 143, 126],
        [130, 93, 192],
        [195, 115, 47],
        [42, 132, 165],
        [178, 90, 130],
    ];
    if group == usize::MAX {
        return Layer::Similar.color(dark);
    }
    let [r, g, b] = if dark { DARK } else { LIGHT }[group % LIGHT.len()];
    Color32::from_rgb(r, g, b)
}
fn radius(scene: &Scene, i: usize, zoom: f32) -> f32 {
    (scene.radii[i] * zoom.sqrt()).clamp(2.15, 19.)
}

impl Scene {
    fn at(&self, points: &[Pos2], pointer: Pos2, zoom: f32) -> Option<Hit> {
        let mut dot = None;
        let mut nearest = f32::INFINITY;
        for (i, &point) in points.iter().enumerate() {
            let d = point.distance_sq(pointer);
            if d < nearest && d <= (radius(self, i, zoom) + 5.).powi(2) {
                dot = Some(Hit::Dot(i));
                nearest = d;
            }
        }
        if dot.is_some() {
            return dot;
        }
        let mut line = None;
        nearest = 25.;
        for (k, e) in self.links.iter().enumerate() {
            let (a, b) = (points[e.a], points[e.b]);
            let v = b - a;
            let t = (pointer - a).dot(v) / v.length_sq().max(0.001);
            if !(0.0..1.0).contains(&t) {
                continue;
            }
            let d = pointer.distance_sq(a + t * v);
            if d < nearest {
                line = Some(Hit::Line(k));
                nearest = d;
            }
        }
        line
    }

    fn pick(&self, hit: Hit, book: &Catalog) -> Pick {
        let id = |i: usize| book.papers[self.nodes[i]].id;
        match hit {
            Hit::Dot(i) => Pick::Node(id(i)),
            Hit::Line(k) => {
                let e = &self.links[k];
                Pick::Pair(id(e.a), id(e.b))
            }
        }
    }
}

fn draw_link(
    painter: &Painter,
    mut start: Pos2,
    stop: Pos2,
    ra: f32,
    rb: f32,
    edge: &Link,
    hot: bool,
    alpha: f32,
    dark: bool,
) {
    let v = stop - start;
    let len = v.length();
    if len <= ra + rb + 2.
        || !painter
            .clip_rect()
            .intersects(Rect::from_two_pos(start, stop).expand(3.))
    {
        return;
    }
    let dir = v / len;
    start += dir * (ra + 1.);
    let tip = stop - dir * (rb + 1.5);
    // Only a method-change claim earns an arrow. Reference mentions use a
    // thin dashed clue even though their mention direction is known.
    let head = if edge.method_change() && len > ra + rb + 18. && (hot || len > 43.) {
        if hot { 8. } else { 6. }
    } else {
        0.
    };
    let end = tip - dir * head;
    let color = edge.layer.color(dark).gamma_multiply(alpha);
    let width = if hot {
        1.85
    } else {
        match edge.layer {
            Layer::Model => {
                if edge.method_change() {
                    1.55
                } else {
                    1.15
                }
            }
            Layer::Reference => 0.9,
            Layer::Wiki => 1.18,
            Layer::Similar => 0.85,
        }
    };
    let stroke = Stroke::new(width, color);
    let dashed =
        edge.layer == Layer::Reference || (edge.layer == Layer::Model && !edge.method_change());
    let span = (end - start).length();
    if dashed && span > 18. {
        let (dash, gap) = if edge.layer == Layer::Reference {
            (3.5, 3.)
        } else {
            (6.7, 3.3)
        };
        if span > 0. {
            let unit = (end - start) / span;
            let mut at = 0.;
            while at < span {
                let stop_at = (at + dash).min(span);
                painter.line_segment([start + unit * at, start + unit * stop_at], stroke);
                at += dash + gap;
            }
        }
    } else {
        painter.line_segment([start, end], stroke);
    }
    if head > 0. {
        let wing = dir.rot90() * head * 0.45;
        painter.add(Shape::convex_polygon(
            vec![tip, end + wing, end - wing],
            color,
            Stroke::NONE,
        ));
    }
}

impl View {
    pub(super) fn canvas(&mut self, ui: &mut Ui, panel: &Panel, net: &Network) -> Option<Action> {
        let size = ui.available_size().min(ui.clip_rect().size());
        if size.y < 54. || size.x < 12. {
            return None;
        }
        let (area, response) =
            ui.allocate_exact_size(vec2(size.x, size.y - 44.), Sense::click_and_drag());
        let scene = self.scene.as_mut()?;
        let enabled = ui.is_enabled()
            && !ui.ctx().any_popup_open()
            && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()));
        let now = ui.input(|i| i.time);
        let enter = now - *self.enter.get_or_insert(now);
        let t = if ui.style().animation_time <= 0. {
            1.
        } else {
            (enter as f32 / 0.2).clamp(0., 1.)
        };
        if t < 1. {
            ui.ctx().request_repaint();
        }
        if !self.camera.manual && (self.area != area || t == 0. || self.fit) {
            self.camera.fit(area, scene);
        }
        self.fit = false;
        self.area = area;
        let mut action = None;
        let hover = response
            .hover_pos()
            .filter(|pos| enabled && area.contains(*pos));
        if let Some(pos) = hover {
            let factor = ui.input(|i| {
                let z = i.zoom_delta();
                if z != 1. {
                    z
                } else {
                    (i.smooth_scroll_delta().y * 0.0038).exp()
                }
            });
            if factor != 1. {
                self.camera.zoom_at(area, pos, factor);
            }
        }
        if enabled && response.has_focus() {
            ui.input(|i| {
                let motion = vec2(
                    f32::from(i.key_down(Key::ArrowRight) as u8)
                        - f32::from(i.key_down(Key::ArrowLeft) as u8),
                    f32::from(i.key_down(Key::ArrowDown) as u8)
                        - f32::from(i.key_down(Key::ArrowUp) as u8),
                );
                if motion != Vec2::ZERO {
                    self.camera.center +=
                        motion * (if i.modifiers.shift { 910. } else { 340. }) * i.stable_dt
                            / self.camera.zoom;
                    self.camera.manual = true;
                    ui.ctx().request_repaint();
                }
                if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                    self.camera.zoom_at(area, area.center(), 1.25);
                }
                if i.key_pressed(Key::Minus) {
                    self.camera.zoom_at(area, area.center(), 0.8);
                }
                if i.key_pressed(Key::Home) {
                    self.camera.fit(area, scene);
                }
            });
        }
        let ink = &mut self.ink;
        ink.points.clear();
        ink.points
            .extend(scene.positions.iter().map(|&p| self.camera.screen(area, p)));
        if response.drag_started() && enabled {
            self.pending_click = None;
            self.drag = ui
                .input(|i| i.pointer.press_origin())
                .and_then(|point| scene.at(&ink.points, point, self.camera.zoom))
                .and_then(|hit| if let Hit::Dot(i) = hit { Some(i) } else { None });
        }
        if response.dragged() && enabled {
            let delta = response.drag_delta();
            self.camera.manual = true;
            if let Some(i) = self.drag {
                scene.positions[i] += delta / self.camera.zoom;
                ink.points[i] += delta;
            } else {
                self.camera.center -= delta / self.camera.zoom;
                for p in &mut ink.points {
                    *p += delta;
                }
            }
        } else if !ui.input(|i| i.pointer.any_down()) {
            self.drag = None;
        }
        let hovered = hover.and_then(|p| scene.at(&ink.points, p, self.camera.zoom));
        let pick = hovered.map(|hit| scene.pick(hit, &panel.catalog));
        // Opening the inspector changes the viewport. Highlight the first click immediately,
        // but keep the canvas in place until egui can no longer classify it as a double-click.
        // Windows may deliver press and release together: clicked() is true, down_on is already false.
        if !enabled
            || (ui.input(|i| i.pointer.any_pressed())
                && !response.is_pointer_button_down_on()
                && !response.clicked())
        {
            self.pending_click = None;
        }
        if enabled && response.clicked() {
            response.request_focus();
            let combine = ui.input(|i| i.modifiers.shift || i.modifiers.command);
            let pending = self.pending_click.take().map(|(id, _)| Pick::Node(id));
            match (pick, pending.or(self.selected)) {
                (Some(Pick::Node(id)), Some(Pick::Node(first))) if combine && id != first => {
                    action = Some(Action::Select(Pick::Pair(first, id)));
                }
                (Some(Pick::Node(id)), Some(Pick::Node(first)))
                    if response.double_clicked() && id == first =>
                {
                    action = Some(Action::Focus(id));
                }
                (Some(Pick::Node(id)), _) => {
                    let interval = ui.ctx().options(|o| o.input_options.max_double_click_delay);
                    self.pending_click = Some((id, now + interval));
                }
                (Some(edge), _) => action = Some(Action::Select(edge)),
                (None, _) => action = Some(Action::Clear),
            }
        }
        if let Some((id, deadline)) = self.pending_click {
            if deadline > now {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(deadline - now));
            } else if !ui.input(|i| i.pointer.any_down()) {
                self.pending_click = None;
                action = Some(Action::Select(Pick::Node(id)));
            }
        }
        if response.hovered() && enabled {
            ui.ctx().set_cursor_icon(if response.dragged() {
                CursorIcon::Grabbing
            } else if pick.is_some() {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Grab
            });
        }
        let active = pick
            .or_else(|| self.pending_click.map(|(id, _)| Pick::Node(id)))
            .or(self.selected);
        let painter = ui.painter().with_clip_rect(area);
        let bg = ui.visuals().panel_fill;
        let dark = ui.visuals().dark_mode;
        let z = self.camera.zoom;
        let id = |i: usize| panel.catalog.papers[scene.nodes[i]].id;
        let selected = |i: usize| active.is_some_and(|p| p.includes(id(i)));
        let dim = if ui.style().animation_time > 0. {
            ui.ctx()
                .animate_bool_with_time(response.id.with("near"), active.is_some(), 0.13)
        } else {
            f32::from(active.is_some() as u8)
        };
        ink.lit.clear();
        ink.lit.resize(scene.nodes.len(), false);
        if let Some(pick) = active {
            for paper in match pick {
                Pick::Node(a) => [Some(a), None],
                Pick::Pair(a, b) => [Some(a), Some(b)],
            }
            .into_iter()
            .flatten()
            {
                if let Some(i) = panel.rows.get(&paper).and_then(|&row| scene.index(row)) {
                    ink.lit[i] = true;
                    if matches!(pick, Pick::Node(_)) {
                        for &k in &scene.near[i] {
                            let e = &scene.links[k];
                            ink.lit[e.a] = true;
                            ink.lit[e.b] = true;
                        }
                    }
                }
            }
        }
        let busy = scene.links.len() > 800;
        for (k, e) in scene.links.iter().enumerate() {
            let hot = match active {
                Some(Pick::Node(_)) => selected(e.a) || selected(e.b),
                Some(Pick::Pair(..)) => selected(e.a) && selected(e.b),
                None => false,
            };
            let alpha = if hot {
                0.99
            } else {
                let strength = match e.layer {
                    Layer::Similar => {
                        if busy {
                            0.16
                        } else {
                            0.31
                        }
                    }
                    Layer::Reference => {
                        if busy {
                            0.24
                        } else {
                            0.44
                        }
                    }
                    Layer::Wiki => {
                        if busy {
                            0.36
                        } else {
                            0.63
                        }
                    }
                    Layer::Model => {
                        if e.method_change() {
                            if busy { 0.75 } else { 0.95 }
                        } else if busy {
                            0.45
                        } else {
                            0.68
                        }
                    }
                };
                strength * (1. - 0.85 * dim) * (0.6 + t * 0.4)
            };
            if alpha < 0.04 {
                continue;
            }
            draw_link(
                &painter,
                ink.points[e.a],
                ink.points[e.b],
                radius(scene, e.a, z),
                radius(scene, e.b, z),
                e,
                hot,
                alpha,
                dark,
            );
            if Some(Hit::Line(k)) == hovered
                && let Some(point) = hover
            {
                painter.circle_filled(point, 3.2, e.layer.color(dark));
            }
        }
        ink.labels.reset(area.shrink(3.));
        for (i, &p) in ink.points.iter().enumerate() {
            if !area.expand(25.).contains(p) {
                continue;
            }
            let root = Some(i) == scene.focus;
            let active_dot = selected(i);
            let lit = ink.lit[i];
            let r = radius(scene, i, z);
            let mut color = if root {
                ui.visuals().hyperlink_color
            } else {
                community(scene.colors[i], dark)
            };
            if !lit && !root {
                color = color.gamma_multiply(1. - dim * 0.75);
            }
            if root || active_dot {
                painter.circle_filled(p, r + 7. + (1. - t) * 10., color.gamma_multiply(0.11));
                painter.circle_stroke(p, r + 3.8, Stroke::new(1.6, color));
            }
            painter.circle_filled(p, r + 1.3, bg);
            if scene.near[i].is_empty() && !root && !active_dot {
                painter.circle_stroke(p, r, Stroke::new(1.65, color));
            } else {
                painter.circle_filled(p, r * (0.86 + 0.14 * t), color);
            }
            ink.labels
                .block(Rect::from_center_size(p, Vec2::splat(2. * (r + 2.))));
        }
        let budget = (area.area() / 4000.).clamp(12., 280.) as usize;
        let mut drawn = 0;
        let fg = ui.visuals().text_color();
        // Subtle theme-aware halo so labels stay legible over crossing links.
        let halo =
            Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), if dark { 204 } else { 188 });
        let searching = !self.query.trim().is_empty();
        for primary in [true, false] {
            for &i in &scene.labels {
                let p = ink.points[i];
                if !area.contains(p) {
                    continue;
                }
                let found = searching && self.hits.binary_search(&i).is_ok();
                let hot = selected(i) || Some(i) == scene.focus || found;
                if hot != primary {
                    continue;
                }
                let lit = ink.lit[i];
                if found {
                    painter.circle_stroke(
                        p,
                        radius(scene, i, z) + 6.,
                        Stroke::new(2.1, ui.visuals().hyperlink_color),
                    );
                }
                if !hot
                    && ((searching && !lit)
                        || active.is_some() && !lit
                        || !lit && (drawn >= budget || z < 0.37 && scene.near[i].len() < 4))
                {
                    continue;
                }
                let paper = &panel.catalog.papers[scene.nodes[i]];
                let text = label(paper);
                let color = if hot || lit {
                    fg
                } else {
                    fg.gamma_multiply(0.82)
                };
                let font = if hot {
                    kit::emphasis(text, 15.)
                } else {
                    egui::RichText::new(text).size(13.)
                };
                let galley = kit::caption(ui, font.color(color), if hot { 220. } else { 149. }, 1);
                if let Some(rect) = ink.labels.place(
                    p,
                    radius(scene, i, z) + if hot { 6. } else { 3. },
                    galley.size() + vec2(5., 1.),
                ) {
                    painter.rect_filled(rect, 4., halo);
                    painter.galley(rect.center() - galley.size() * 0.5, galley, color);
                    drawn += 1;
                }
            }
        }
        // Keep the same reference number in the inspector when a short
        // segment only fits a badge. Use the sparse adjacency of the pick.
        let focus = match active {
            Some(Pick::Node(a) | Pick::Pair(a, _)) => {
                panel.rows.get(&a).and_then(|&row| scene.index(row))
            }
            None => scene.focus,
        };
        if let Some(i) = focus {
            for &k in &scene.near[i] {
                let e = &scene.links[k];
                if matches!(active, Some(Pick::Pair(..))) && !(selected(e.a) && selected(e.b)) {
                    continue;
                }
                let (a, b) = (ink.points[e.a], ink.points[e.b]);
                if !area.intersects(Rect::from_two_pos(a, b)) {
                    continue;
                }
                let note = trail::line(&panel.relations, net, e);
                let number = k + 1;
                let short = match note.page {
                    Some(page) => trf!(
                        "#{number} {} · p. {page}",
                        "#{number} {} · 第 {page} 页",
                        note.label
                    ),
                    None if note.reason.is_empty() => format!("#{number} {}", note.label),
                    None => format!("#{number} {} · {}", note.label, note.reason),
                };
                let color = e.layer.color(dark);
                let mid = a + (b - a) * 0.5;
                for (compact, text) in std::iter::once((false, short))
                    .chain(std::iter::once_with(|| (true, format!("#{number}"))))
                {
                    let galley = kit::caption(
                        ui,
                        egui::RichText::new(text).size(12.).color(color),
                        174.,
                        1,
                    );
                    let size = galley.size() + vec2(7., 3.);
                    let place = [0.50, 0.34, 0.66]
                        .into_iter()
                        .find_map(|t| {
                            let point = a + (b - a) * t;
                            ink.labels.place(point, 0., size)
                        })
                        .or_else(|| {
                            if !compact {
                                return None;
                            }
                            [14., 30., 46.]
                                .into_iter()
                                .find_map(|r| ink.labels.place(mid, r, size))
                        });
                    if let Some(rect) = place {
                        if compact && rect.center().distance(mid) > 22. {
                            painter.line_segment([mid, rect.center()], Stroke::new(0.8, color));
                        }
                        painter.rect_filled(rect, 4., bg);
                        painter.galley(rect.center() - galley.size() * 0.5, galley, color);
                        let tag = ui.interact(rect, response.id.with(("trail", k)), Sense::click());
                        if tag
                            .on_hover_text(if note.reason.is_empty() {
                                note.label
                            } else {
                                note.reason
                            })
                            .clicked()
                        {
                            action = Some(Action::Select(scene.pick(Hit::Line(k), &panel.catalog)));
                        }
                        break;
                    }
                }
            }
        }
        if let Some(hit) = hovered.filter(|_| !response.dragged()) {
            response.on_hover_ui_at_pointer(|ui| {
                ui.set_max_width(352.);
                match hit {
                    Hit::Dot(i) => {
                        let p = &panel.catalog.papers[scene.nodes[i]];
                        ui.strong(title(p, &panel.display_titles));
                        ui.horizontal_wrapped(|ui| {
                            if !p.meta.year.is_empty() {
                                ui.weak(&p.meta.year);
                            }
                            if !p.meta.venue.is_empty() {
                                ui.weak(&p.meta.venue);
                            }
                            kit::muted(ui, &trf!("{} links", "{} 条关联", scene.near[i].len()));
                        });
                        kit::muted(
                            ui,
                            tr!(
                                "Double-click to explore · Ctrl-click to compare",
                                "双击看演进 · 按住 Ctrl 再选一篇可对比"
                            ),
                        );
                        kit::muted(
                            ui,
                            tr!(
                                "Dot colour groups nearby papers (orange included); line colour shows evidence type.",
                                "圆点颜色表示邻近分组（包括橙色组）；线条颜色表示证据类型。"
                            ),
                        );
                    }
                    Hit::Line(k) => {
                        let e = &scene.links[k];
                        let passage_page = if e.layer == Layer::Reference {
                            net.pairs[e.pair]
                                .reasons
                                .iter()
                                .filter_map(|reason| match reason {
                                    Proof::Reference(i) => {
                                        net.references[*i].passage.as_ref().map(|passage| passage.page)
                                    }
                                    _ => None,
                                })
                                .min()
                        } else {
                            None
                        };
                        let heading = if let Some(page) = passage_page {
                            trf!(
                                "Reference match · explicit passage p. {}",
                                "文献表匹配 · 第 {} 页有明确方法表述",
                                page
                            )
                        } else {
                            e.layer.name().to_owned()
                        };
                        ui.colored_label(e.layer.color(dark), heading);
                        let a = label(&panel.catalog.papers[scene.nodes[e.a]]);
                        let b = label(&panel.catalog.papers[scene.nodes[e.b]]);
                        ui.strong(format!("{a} {} {b}", if e.method_change() { "→" } else { "·" }));
                        let count =
                            net.pairs[e.pair].reasons.iter().filter(|r| self.filters.has(r.layer())).count();
                        kit::muted(ui, &trf!("{} reasons · Click to inspect", "{} 条依据 · 点击查看", count));
                        let note: String = match e.layer {
                            Layer::Model if e.method_change() => tr!(
                                "Arrow: extension/adaptation from paired excerpts",
                                "箭头：基于成对摘录的扩展/适配主张"
                            )
                            .to_owned(),
                            Layer::Model => tr!(
                                "AI reading without a direction",
                                "无方向的 AI 解读"
                            )
                            .to_owned(),
                            Layer::Reference if passage_page.is_some() => tr!(
                                "The citing work states a method passage here — a clue, not a verified advance.",
                                "引用论文在此写有方法表述——只是线索，未核实为演进。"
                            )
                            .to_owned(),
                            Layer::Reference => tr!(
                                "Reference mention only · not a method change",
                                "仅为文献表提及 · 不代表方法演进"
                            )
                            .to_owned(),
                            Layer::Wiki => tr!(
                                "Explicit report link · no direction",
                                "报告中的明确链接 · 无方向"
                            )
                            .to_owned(),
                            Layer::Similar => tr!(
                                "Shared metadata only · no direction",
                                "仅共同元数据 · 无方向"
                            )
                            .to_owned(),
                        };
                        kit::muted(ui, &note);
                        let line = trail::line(&panel.relations, net, e);
                        if !line.reason.is_empty() {
                            ui.label(format!("#{} {}: {}", k + 1, line.label, line.reason));
                        }
                    }
                }
            });
        }
        action
    }
}
