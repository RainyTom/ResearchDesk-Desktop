use super::{Content, Desk, Id, Key, LIMIT, Map, Rect, Sheet, Ui, icons, tr, vec2};
use egui::{Align2, CursorIcon, FontFamily, FontId, Painter, PointerButton, Pos2, Sense, Stroke, StrokeKind, Vec2};
use std::sync::Arc;

const SIZE: Vec2 = Vec2::new(226., 126.);

pub(super) struct View {
    center: Vec2,
    pub zoom: f32,
}

impl Default for View {
    fn default() -> Self {
        Self { center: Vec2::ZERO, zoom: 1. }
    }
}

fn bounded(p: Vec2) -> [f32; 2] {
    [p.x.clamp(-LIMIT, LIMIT), p.y.clamp(-LIMIT, LIMIT)]
}

impl View {
    pub(super) fn screen(&self, area: Rect, at: [f32; 2]) -> Pos2 {
        area.center() + (Vec2::from(at) - self.center) * self.zoom
    }

    pub(super) fn world(&self, area: Rect, at: Pos2) -> [f32; 2] {
        bounded(self.center + (at - area.center()) / self.zoom)
    }

    pub(super) fn rect(&self, area: Rect, at: [f32; 2]) -> Rect {
        Rect::from_center_size(self.screen(area, at), SIZE * self.zoom)
    }

    pub(super) fn scale(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(0.00001, 2.5);
    }

    pub(super) fn zoom_at(&mut self, area: Rect, at: Pos2, factor: f32) {
        let before = self.center + (at - area.center()) / self.zoom;
        self.scale(factor);
        self.center = bounded(before - (at - area.center()) / self.zoom).into();
    }

    pub(super) fn fit(&mut self, area: Rect, map: &Map) {
        if map.cards.is_empty() { return; }
        let mut bounds = Rect::NOTHING;
        for card in map.cards.values() {
            bounds = bounds.union(Rect::from_center_size(card.at.into(), SIZE));
        }
        self.center = bounds.center().to_vec2();
        self.zoom = ((area.width() - 40.).max(1.) / bounds.width())
            .min((area.height() - 40.).max(1.) / bounds.height()).clamp(0.00001, 1.);
    }

    pub(super) fn free_space(&self, map: &Map, selected: Option<Id>) -> [f32; 2] {
        if map.cards.is_empty() { return [0., 0.]; }
        let base = selected.and_then(|id| map.cards.get(&id)).map_or(self.center, |c| c.at.into());
        let gap = SIZE + vec2(48., 42.);
        let clear = |at: Vec2| map.cards.values().all(|c| {
            let d = Vec2::from(c.at) - at;
            d.x.abs() >= SIZE.x + 12. || d.y.abs() >= SIZE.y + 12.
        });
        let mut best = None;
        for card in map.cards.values() {
            let p = Vec2::from(card.at);
            for delta in [vec2(gap.x, 0.), vec2(0., gap.y), vec2(-gap.x, 0.), vec2(0., -gap.y)] {
                let at = Vec2::from(bounded(p + delta));
                let score = (at - self.center).length_sq() + 0.2 * (at - base).length_sq();
                if best.is_none_or(|(s, _)| score < s) && clear(at) {
                    best = Some((score, at));
                }
            }
        }
        bounded(best.map_or(self.center, |(_, at)| at))
    }
}

enum Gesture {
    Click(Id, bool),
    Move(Id, Vec2, bool),
    Delete(Id),
}

impl Sheet {
    pub(super) fn surface(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let size = ui.available_size().min(ui.clip_rect().size());
        if size.x < 2. || size.y < 2. || self.book.map.cards.is_empty() { return; }
        let (area, background) = ui.allocate_exact_size(size, Sense::click_and_drag());
        if std::mem::take(&mut self.fit) { self.view.fit(area, &self.book.map); }
        let enabled = self.edit.is_none() && self.picker.is_none() && !self.removing
            && ui.is_enabled() && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()));
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|pos| area.contains(*pos));
        if enabled {
            if background.dragged() {
                self.view.center = bounded(self.view.center - background.drag_delta() / self.view.zoom).into();
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else if background.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if background.double_clicked() && let Some(pos) = background.interact_pointer_pos() {
                self.begin_edit(None, Some(self.view.world(area, pos)));
            } else if background.clicked() {
                self.select(None);
            }
            if let Some(pos) = pointer {
                let factor = ui.input(|i| {
                    let zoom = i.zoom_delta();
                    if zoom != 1. { zoom } else { (i.smooth_scroll_delta().y * 0.003).exp() }
                });
                if factor != 1. { self.view.zoom_at(area, pos, factor); }
            }
        }
        let painter = ui.painter().with_clip_rect(area);
        let visuals = ui.visuals();
        let accent = visuals.hyperlink_color;
        let muted = visuals.weak_text_color();
        painter.rect_filled(area, 6., visuals.faint_bg_color);
        let step = (24. * self.view.zoom).clamp(17., 42.);
        let origin = self.view.screen(area, [0., 0.]) - area.min;
        let dots = muted.gamma_multiply(0.16);
        let start = area.min + vec2(origin.x.rem_euclid(step), origin.y.rem_euclid(step));
        let inner = area.shrink(5.);
        for row in 0..=(area.height() / step) as usize {
            for col in 0..=(area.width() / step) as usize {
                let pos = start + vec2(col as f32 * step, row as f32 * step);
                if inner.contains(pos) { painter.circle_filled(pos, 0.9, dots); }
            }
        }
        let cards = &self.book.map.cards;
        for &(a, b) in &self.book.map.links {
            let from = self.view.rect(area, cards[&a].at);
            let to = self.view.rect(area, cards[&b].at);
            if !from.union(to).intersects(area) { continue; }
            let stroke = if self.selected == Some(a) || self.selected == Some(b) {
                Stroke::new(2., accent)
            } else {
                Stroke::new(1.5, muted.gamma_multiply(0.68))
            };
            let start = port(from, to.center());
            let end = port(to, from.center());
            painter.line_segment([start, end], stroke);
            for at in [start, end] { painter.circle_filled(at, 3., stroke.color); }
        }
        if self.linking && let (Some(id), Some(pos)) = (self.selected, pointer) {
            painter.line_segment([self.view.screen(area, cards[&id].at), pos], Stroke::new(1.5, accent));
        }
        let mut gesture = None;
        let order = cards.keys().copied().filter(|id| Some(*id) != self.selected).chain(self.selected);
        for id in order {
            let card = &cards[&id];
            let rect = self.view.rect(area, card.at);
            if !rect.intersects(area) && self.dragging != Some(id) { continue; }
            let active = self.selected == Some(id);
            let mut hover = false;
            if enabled {
                let target = if rect.intersects(area) {
                    rect.intersect(area)
                } else {
                    Rect::from_center_size(area.clamp(rect.center()), Vec2::ZERO)
                };
                let hit = ui.interact(target, ui.make_persistent_id(("canvas-card", id)), Sense::click_and_drag());
                hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, card.content.text()));
                hover = hit.hovered() || hit.has_focus();
                if hit.clicked() {
                    hit.request_focus();
                    let activate = hit.double_clicked() || hit.interact_pointer_pos().is_none();
                    gesture = Some(Gesture::Click(id, activate));
                } else if hit.dragged_by(PointerButton::Primary) && !self.linking {
                    gesture = Some(Gesture::Move(id, hit.drag_delta() / self.view.zoom, true));
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                } else if hit.has_focus() && !self.linking {
                    gesture = gesture.or_else(|| ui.input(|i| {
                        if i.key_pressed(Key::Delete) { return Some(Gesture::Delete(id)); }
                        let delta = if i.key_pressed(Key::ArrowLeft) { -Vec2::X }
                            else if i.key_pressed(Key::ArrowRight) { Vec2::X }
                            else if i.key_pressed(Key::ArrowUp) { -Vec2::Y }
                            else if i.key_pressed(Key::ArrowDown) { Vec2::Y }
                            else { return None; };
                        Some(Gesture::Move(id, delta * if i.modifiers.shift { 40. } else { 8. }, false))
                    }));
                }
                if hit.hovered() && !hit.dragged() {
                    let cursor = if self.linking { CursorIcon::Crosshair } else { CursorIcon::Grab };
                    hit.on_hover_cursor(cursor).on_hover_ui(|ui| {
                        ui.set_max_width(340.);
                        ui.strong(card.content.label());
                        let text = card.content.text();
                        if matches!(card.content.as_ref(), Content::Paper { .. }) {
                            ui.add(egui::Label::new(text).wrap());
                        } else {
                            ui.label(text.chars().take(600).collect::<String>());
                        }
                        if let Some(start) = self.selected && self.linking && id != start {
                            let linked = self.book.map.connected(start, id);
                            ui.label(if linked { tr!("Click to disconnect", "点击断开") } else { tr!("Click to connect", "点击连接") });
                        } else {
                            kit_hint(ui, &card.content);
                        }
                    });
                }
            }
            paint_card(&painter, visuals, rect, &card.content, active, hover);
        }
        match gesture {
            Some(Gesture::Click(id, double)) => {
                if self.linking && let Some(start) = self.selected {
                    if start != id {
                        self.book.toggle(start, id);
                        self.changed = true;
                    }
                    self.select(Some(start));
                } else {
                    self.select(Some(id));
                    if double { self.activate(cx, id); }
                }
            }
            Some(Gesture::Move(id, delta, drag)) => {
                if !drag || self.dragging != Some(id) { self.book.checkpoint(); }
                self.select(Some(id));
                let card = Arc::make_mut(&mut self.book.map).cards.get_mut(&id).unwrap();
                card.at = bounded(Vec2::from(card.at) + delta);
                if drag { self.dragging = Some(id); } else { self.changed = true; }
            }
            Some(Gesture::Delete(id)) => {
                self.select(Some(id));
                self.removing = true;
            }
            None => {}
        }
        if self.dragging.is_some() && !ui.input(|i| i.pointer.primary_down()) {
            self.dragging = None;
            self.changed = true;
        }
    }
}

fn port(rect: Rect, target: Pos2) -> Pos2 {
    let d = target - rect.center();
    let factor = (d.x.abs() / rect.width()).max(d.y.abs() / rect.height());
    if factor == 0. { rect.center() } else { rect.center() + d * (0.5 / factor) }
}

fn kit_hint(ui: &mut Ui, content: &Content) {
    ui.weak(content.caption());
    if matches!(content, Content::Paper { sha: Some(_), .. } | Content::Evidence(_)) {
        ui.weak(tr!("Double-click to open the pinned source", "双击打开绑定版本的出处"));
    }
}

fn paint_card(p: &Painter, visuals: &egui::Visuals, rect: Rect, content: &Content, active: bool, hover: bool) {
    let icon = match content {
        Content::Idea(_) => icons::LIGHTBULB,
        Content::Evidence(_) => icons::BOOKMARK,
        Content::Paper { .. } => icons::BOOK_OPEN,
    };
    let color = if active { visuals.hyperlink_color } else { visuals.weak_text_color() };
    let z = rect.width() / SIZE.x;
    let border = if active || hover { Stroke::new(1., color) } else { visuals.window_stroke };
    let radius = (8. * z).min(10.);
    p.rect(rect, radius, visuals.panel_fill, border, StrokeKind::Inside);
    if z < 0.30 {
        p.rect_filled(rect, radius, color.gamma_multiply(if active { 0.8 } else { 0.42 }));
        return;
    }
    if active || hover { p.rect_filled(rect.shrink(1.), radius, color.gamma_multiply(if active { 0.08 } else { 0.04 })); }
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let at = |x, y| rect.min + vec2(x, y) * z;
    p.text(at(21., 21.), Align2::CENTER_CENTER, icon, FontId::new(17. * z, FontFamily::Name("phosphor".into())), color);
    p.text(at(36., 21.), Align2::LEFT_CENTER, content.label(), FontId::new(13. * z, FontFamily::Name("semibold".into())), color);
    let text = match content {
        Content::Paper { title, .. } => title.clone(),
        _ => content.text().chars().take(256).collect(),
    };
    let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(14.5 * z), visuals.text_color());
    job.wrap.max_width = (SIZE.x - 28.) * z;
    job.wrap.max_rows = 3;
    job.break_on_newline = true;
    let galley = p.layout_job(job);
    p.galley(at(14., 38.), galley, visuals.text_color());
    let muted = visuals.weak_text_color();
    let mut bottom = egui::text::LayoutJob::simple_singleline(content.caption(), FontId::proportional(13. * z), muted);
    bottom.wrap = egui::text::TextWrapping::truncate_at_width((SIZE.x - 28.) * z);
    let line = p.layout_job(bottom);
    p.galley(at(14., 99.), line, muted);
}
