//! Cached, top-to-bottom plan layout. Only the cards in the viewport need text layout.
use super::{kit, status_label, timestamp};
use crate::flow::research::versions::{Commit, Outcome, Status};
use egui::{
    Align, Color32, Painter, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, pos2,
    vec2,
};
use std::collections::HashMap;
use uuid::Uuid;

const WIDTH: f32 = 232.;
const HEIGHT: f32 = 84.;
const COLUMN_GAP: f32 = 18.;
const ROW_GAP: f32 = 46.;
const PAD: f32 = 14.;

struct Card {
    rect: Rect,
    parents: Vec<usize>,
    children: Vec<usize>,
}

struct Edge {
    from: usize,
    to: usize,
    start: Pos2,
    tip: Pos2,
    // Edges crossing one or more entire ranks have their own channel outside the cards.
    track: Option<f32>,
}

#[derive(Default)]
pub(in crate::ui::research) struct Graph {
    pub(super) adopted: Option<usize>,
    nodes: Vec<Card>,
    edges: Vec<Edge>,
    size: Vec2,
}

impl Graph {
    pub(super) fn new(history: &[Commit]) -> Self {
        let index: HashMap<_, _> = history
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id, i))
            .collect();
        let parents = history
            .iter()
            .map(|node| node.plan.parents.iter().map(|id| index[id]).collect())
            .collect();
        Self::layout(parents)
    }

    /// Lay out a nonempty DAG whose parents strictly precede each child in revision order.
    pub(in crate::ui::research) fn layout(parents: Vec<Vec<usize>>) -> Self {
        let mut nodes: Vec<Card> = Vec::with_capacity(parents.len());
        let mut ranks: Vec<usize> = Vec::with_capacity(parents.len());
        let mut widths = Vec::new();
        for (i, mut links) in parents.into_iter().enumerate() {
            let rank = links.iter().map(|&p| ranks[p] + 1).max().unwrap_or(0);
            if rank == widths.len() {
                widths.push(0_f32);
            }
            // Keep direct links in screen order, even when the user selected B before A.
            links.sort_by_key(|&p| (ranks[p] + 1 != rank, p));
            for &p in &links {
                nodes[p].children.push(i);
            }
            ranks.push(rank);
            nodes.push(Card {
                rect: Rect::NOTHING,
                parents: links,
                children: Vec::new(),
            });
        }
        let mut width = 0_f32;
        for (node, &rank) in nodes.iter_mut().zip(&ranks) {
            let ports = node.parents.len().max(node.children.len());
            let w = WIDTH.max(32. + 12. * (ports + 1) as f32);
            let start = pos2(widths[rank], PAD + rank as f32 * (HEIGHT + ROW_GAP));
            node.rect = Rect::from_min_size(start, vec2(w, HEIGHT));
            widths[rank] += w + COLUMN_GAP;
            width = width.max(widths[rank]);
        }
        for (node, &rank) in nodes.iter_mut().zip(&ranks) {
            let dx = PAD + (width - widths[rank]) * 0.5;
            node.rect = node.rect.translate(vec2(dx, 0.));
        }
        let mut size = vec2(
            width - COLUMN_GAP + 2. * PAD,
            widths.len() as f32 * (HEIGHT + ROW_GAP) - ROW_GAP + 2. * PAD,
        );
        let mut edges = Vec::new();
        let mut ports = vec![(0, 0); nodes.len()];
        for (to, child) in nodes.iter().enumerate() {
            for (input, &from) in child.parents.iter().enumerate() {
                let parent = &nodes[from];
                let (direct, distant) = &mut ports[from];
                let (output, track) = if ranks[from] + 1 == ranks[to] {
                    *direct += 1;
                    (*direct - 1, None)
                } else {
                    *distant += 1;
                    size.x += 12.;
                    (parent.children.len() - *distant, Some(size.x - PAD))
                };
                let port = |rect: Rect, i: usize, count: usize| {
                    rect.left() + 16. + (rect.width() - 32.) * (i + 1) as f32 / (count + 1) as f32
                };
                let start = pos2(
                    port(parent.rect, output, parent.children.len()),
                    parent.rect.bottom(),
                );
                let tip = pos2(
                    port(child.rect, input, child.parents.len()),
                    child.rect.top(),
                );
                edges.push(Edge {
                    from,
                    to,
                    start,
                    tip,
                    track,
                });
            }
        }
        Self {
            nodes,
            edges,
            size,
            adopted: None,
        }
    }

    pub(super) fn neighbors(&self, index: usize) -> (&[usize], &[usize]) {
        let card = &self.nodes[index];
        (&card.parents, &card.children)
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        history: &[Commit],
        selected: usize,
        parents: Option<&[Uuid]>,
        reveal: bool,
    ) -> Option<usize> {
        let active = |i: usize| parents.map_or(i == selected, |ids| ids.contains(&history[i].id));
        self.show_custom(
            ui,
            selected,
            reveal,
            |from, to| active(from) || active(to),
            |ui, i, rect| paint_card(ui, &history[i], i, rect, active(i), self.adopted == Some(i)),
        )
    }

    /// Paint visible cards in screen coordinates. Return the clicked revision, if any.
    pub(in crate::ui::research) fn show_custom(
        &self,
        ui: &mut Ui,
        selected: usize,
        reveal: bool,
        active_edge: impl Fn(usize, usize) -> bool,
        mut paint: impl FnMut(&mut Ui, usize, Rect) -> bool,
    ) -> Option<usize> {
        let width = ui.available_width().max(self.size.x);
        ScrollArea::both()
            .id_salt("plan-graph")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (area, _) = ui.allocate_exact_size(vec2(width, self.size.y), Sense::hover());
                // Stretch the cached lanes, ports and bypass tracks together; keep type at native size.
                let stretch = (width / self.size.x).min(1.65);
                let offset = area.min.to_vec2() + vec2((width - self.size.x * stretch) * 0.5, 0.);
                let screen = |p: Pos2| pos2(p.x * stretch, p.y) + offset;
                let accent = ui.visuals().hyperlink_color;
                let muted = ui.visuals().weak_text_color().gamma_multiply(0.68);
                for edge in &self.edges {
                    let stroke = if active_edge(edge.from, edge.to) {
                        Stroke::new(1.8, accent)
                    } else {
                        Stroke::new(1.35, muted)
                    };
                    edge.paint(ui.painter(), &screen, stroke);
                }
                let mut clicked = None;
                for (i, card) in self.nodes.iter().enumerate() {
                    let rect = Rect::from_min_max(screen(card.rect.min), screen(card.rect.max));
                    if reveal && selected == i {
                        ui.scroll_to_rect(rect.expand(8.), Some(Align::Center));
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    if paint(ui, i, rect) {
                        clicked = Some(i);
                    }
                }
                clicked
            })
            .inner
    }
}

impl Edge {
    fn paint(&self, painter: &Painter, screen: &impl Fn(Pos2) -> Pos2, stroke: Stroke) {
        let start = screen(self.start);
        let tip = screen(self.tip);
        if tip.y < painter.clip_rect().top() || start.y > painter.clip_rect().bottom() {
            return;
        }
        let lead = start + vec2(0., 8.);
        let tail = tip - vec2(0., 18.);
        painter.line_segment([start, lead], stroke);
        if let Some(track) = self.track {
            let enter = pos2(screen(pos2(track, 0.)).x, start.y + ROW_GAP * 0.55);
            let exit = pos2(enter.x, tip.y - ROW_GAP * 0.65);
            painter.line_segment([lead, enter], stroke);
            painter.line_segment([enter, exit], stroke);
            painter.line_segment([exit, tail], stroke);
        } else {
            painter.line_segment([lead, tail], stroke);
        }
        painter.arrow(tail, tip - tail, stroke);
    }
}

fn dashed_rect(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let bounds = rect.shrink(1.);
    let edge = |from: Pos2, to: Pos2| {
        let length = from.distance(to);
        if length <= 0. {
            return;
        }
        let direction = (to - from) / length;
        let mut at = 0.;
        while at < length {
            let end = (at + 7.).min(length);
            painter.line_segment([from + direction * at, from + direction * end], stroke);
            at += 11.;
        }
    };
    edge(bounds.left_top(), bounds.right_top());
    edge(bounds.right_top(), bounds.right_bottom());
    edge(bounds.right_bottom(), bounds.left_bottom());
    edge(bounds.left_bottom(), bounds.left_top());
}

fn paint_card(
    ui: &mut Ui,
    node: &Commit,
    index: usize,
    rect: Rect,
    active: bool,
    adopted: bool,
) -> bool {
    let id = ui.make_persistent_id(("plan-card", node.id));
    let message = &node.plan.message;
    let status = status_label(node.plan.status);
    let failed = node.plan.outcome == Outcome::Failed || node.plan.status == Status::DeadEnd;
    let meta = if adopted {
        let current = rd_core::tr!("Current", "当前方案");
        format!("V{index}  ·  {current}  ·  {status}")
    } else if failed {
        format!(
            "V{index}  ·  {status}  ·  {}  ·  {}",
            timestamp(node, true),
            rd_core::tr!("Failed branch", "失败分支"),
        )
    } else {
        format!("V{index}  ·  {status}  ·  {}", timestamp(node, true))
    };
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(message);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            active,
            format!("{meta}  {message}"),
        )
    });
    let visuals = ui.visuals();
    let accent = visuals.hyperlink_color;
    let hover = response.hovered() || response.has_focus();
    let stroke = if active || response.has_focus() {
        Stroke::new(1., accent)
    } else {
        visuals.window_stroke
    };
    let painter = ui.painter();
    painter.rect(rect, 9., visuals.panel_fill, stroke, StrokeKind::Inside);
    // Failed offshoots stay visually separate from the adopted path.
    if failed && !adopted {
        dashed_rect(painter, rect, visuals.warn_fg_color);
    }
    if active || hover {
        painter.rect_filled(
            rect.shrink(1.),
            8.,
            accent.gamma_multiply(if active { 0.09 } else { 0.04 }),
        );
    }
    let left = rect.left() + 13.;
    let title = kit::caption(ui, kit::emphasis(message, 15.), rect.width() - 26., 2);
    painter.galley(pos2(left, rect.top() + 10.), title, visuals.text_color());
    let color = match node.plan.status {
        _ if adopted => accent,
        _ if failed => visuals.warn_fg_color,
        Status::Combined => accent,
        _ => visuals.weak_text_color(),
    };
    let y = rect.bottom() - 18.;
    painter.circle_filled(pos2(left + 3., y), 3., color);
    let text = egui::RichText::new(meta).size(13.);
    let text = if adopted {
        text.color(accent)
    } else {
        text.weak()
    };
    let meta = kit::caption(ui, text, rect.width() - 39., 1);
    painter.galley(
        pos2(left + 13., y - meta.size().y * 0.5),
        meta,
        visuals.weak_text_color(),
    );
    response.clicked()
}

#[cfg(test)]
mod tests;
