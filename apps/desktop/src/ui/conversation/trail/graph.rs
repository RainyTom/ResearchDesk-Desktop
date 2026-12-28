//! A chronological branch diagram. Nodes occur once; each relation has its own rail and
//! a selectable label attached to that rail. Year controls placement, never arrow direction.
use super::*;
use egui::{Pos2, Rect, pos2};

pub(crate) trait Node {
    fn id(&self) -> PaperId;
    fn title(&self) -> &str;
    fn year(&self) -> &str;
}

impl Node for Paper {
    fn id(&self) -> PaperId {
        self.id
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn year(&self) -> &str {
        &self.year
    }
}

struct Rail {
    edge: usize,
    from: usize,
    to: usize,
    lane: usize,
    label_y: f32,
}

fn segment(ui: &Ui, a: Pos2, b: Pos2, stroke: Stroke, solid: bool) {
    if solid {
        ui.painter().line_segment([a, b], stroke);
    } else {
        let line = [a, b];
        ui.painter()
            .extend(egui::Shape::dashed_line(&line, stroke, 4., 3.));
    }
}

/// Draw a bounded graph from frozen identities; disabled/excluded branches remain inspectable.
pub(super) fn show<N: Node>(
    ui: &mut Ui,
    cx: &Desk,
    papers: &[N],
    edges: &[Edge],
    selection: Option<&Item>,
    review: Option<&Review>,
    endpoints_only: bool,
) -> Option<Item> {
    let indices: HashMap<_, _> = papers
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id(), i))
        .collect();
    let mut used = vec![false; papers.len()];
    let mut rails = Vec::with_capacity(edges.len());
    for (i, edge) in edges.iter().enumerate() {
        let (Some(&from), Some(&to)) = (indices.get(&edge.from), indices.get(&edge.to)) else {
            continue;
        };
        if from == to {
            continue;
        }
        used[from] = true;
        used[to] = true;
        rails.push(Rail {
            edge: i,
            from,
            to,
            lane: 0,
            label_y: 0.,
        });
    }
    let mut order: Vec<_> = (0..papers.len())
        .filter(|&i| !endpoints_only || used[i])
        .collect();
    order.sort_by_key(|&i| {
        papers[i]
            .year()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|y| (1000..=9999).contains(y))
            .unwrap_or(u16::MAX)
    });
    let mut rank = vec![0; papers.len()];
    for (r, &i) in order.iter().enumerate() {
        rank[i] = r;
    }
    // Interval coloring reuses a rail only after its previous connection has ended.
    rails.sort_by_key(|r| {
        (
            rank[r.from].min(rank[r.to]),
            rank[r.from].max(rank[r.to]),
            r.edge,
        )
    });
    let mut ends = Vec::<usize>::new();
    let mut labels = vec![Vec::new(); order.len()];
    for (i, rail) in rails.iter_mut().enumerate() {
        let (a, b) = (
            rank[rail.from].min(rank[rail.to]),
            rank[rail.from].max(rank[rail.to]),
        );
        let lane = ends.iter().position(|&end| end < a).unwrap_or(ends.len());
        if lane == ends.len() {
            ends.push(b);
        } else {
            ends[lane] = b;
        }
        rail.lane = lane;
        labels[b].push(i);
    }
    let mut node_y = vec![0.; papers.len()];
    let mut y = 3.;
    for (r, &i) in order.iter().enumerate() {
        for &rail in &labels[r] {
            rails[rail].label_y = y + 11.;
            y += 25.;
        }
        node_y[i] = y + 14.;
        y += 34.;
    }
    let width = ui.available_width().max(1.);
    let (area, _) = ui.allocate_exact_size(vec2(width, y), Sense::hover());
    if !ui.is_rect_visible(area) {
        return None;
    }
    let mut canvas = ui.new_child(UiBuilder::new().id_salt("trail-diagram").max_rect(area));
    canvas.set_clip_rect(ui.clip_rect().intersect(area));
    let gutter = (15. + 9. * ends.len() as f32).min(width * 0.34);
    let hub = area.left() + gutter;
    let label_x = hub + 8.;
    let right = area.right() - 2.;
    let w = (right - label_x).max(10.);
    let top = area.top();
    let mut chosen = None;
    let marks = review.map(|r| &r.draft);
    let background = canvas.interact(area, canvas.scope_id().with("rails"), Sense::click());
    let pointer = background
        .interact_pointer_pos()
        .filter(|_| background.clicked());
    let mut nearest = (5_f32, None);
    for rail in &rails {
        let edge = &edges[rail.edge];
        let selected = matches!(selection, Some(Item::Relation(e)) if e == edge);
        let mark = marks
            .and_then(|d| {
                d.edges
                    .iter()
                    .position(|e| e == edge)
                    .map(|i| d.edge_mark(i))
            })
            .unwrap_or_default();
        let color = if selected || mark == Mark::Pinned {
            ui.visuals().hyperlink_color
        } else if mark == Mark::Excluded {
            ui.visuals().weak_text_color().gamma_multiply(0.7)
        } else {
            kind_color(ui, edge.kind)
        };
        let stroke = Stroke::new(
            if selected || mark == Mark::Pinned {
                2.2
            } else {
                1.35
            },
            color,
        );
        let x =
            hub - 7. - (rail.lane + 1) as f32 * (gutter - 9.).max(0.) / ends.len().max(1) as f32;
        let (a, b) = (top + node_y[rail.from], top + node_y[rail.to]);
        let caption_y = top + rail.label_y;
        if let Some(p) = pointer {
            let spans = [
                (pos2(hub, a), pos2(x, a)),
                (pos2(x, a), pos2(x, b)),
                (pos2(x, b), pos2(hub, b)),
                (pos2(x, caption_y), pos2(label_x, caption_y)),
            ];
            let distance = spans
                .into_iter()
                .map(|(start, end)| {
                    let between = Rect::from_two_pos(start, end);
                    p.distance(pos2(
                        p.x.clamp(between.left(), between.right()),
                        p.y.clamp(between.top(), between.bottom()),
                    ))
                })
                .fold(f32::INFINITY, f32::min);
            if distance < nearest.0 - 0.25 {
                nearest = (distance, Some(rail.edge));
            } else if (distance - nearest.0).abs() < 0.25 {
                nearest.1 = None;
            }
        }
        let solid = directional(edge);
        for (p, q) in [
            (pos2(hub, a), pos2(x, a)),
            (pos2(x, a), pos2(x, b)),
            (pos2(x, b), pos2(hub, b)),
        ] {
            segment(&canvas, p, q, stroke, solid);
        }
        canvas
            .painter()
            .line_segment([pos2(x, caption_y), pos2(label_x, caption_y)], stroke);
        canvas
            .painter()
            .circle_filled(pos2(x, caption_y), 2.5, color);
        if solid {
            let sign = (b - a).signum();
            let tip = pos2(x, b - sign * 6.);
            for dx in [-3., 3.] {
                canvas
                    .painter()
                    .line_segment([tip, tip + vec2(dx, -sign * 5.)], stroke);
            }
        }
        let code = format!("R{}", rail.edge + 1);
        let badge = review.and_then(|r| {
            if !r.draft.edges.contains(edge) {
                Some(tr!("Not in preview", "未采纳"))
            } else if !r.saved.edges.contains(edge) {
                Some(tr!("New", "新增"))
            } else {
                None
            }
        });
        let caption = if let Some(badge) = badge {
            format!(
                "{code} · {} · {badge} · {}",
                kind_label(edge.kind),
                edge.reason.trim()
            )
        } else {
            format!(
                "{code} · {} · {}",
                kind_label(edge.kind),
                edge.reason.trim()
            )
        };
        let label = kit::caption(
            &canvas,
            RichText::new(caption).size(12.).color(color),
            (w - 12.).max(8.),
            1,
        );
        let rect = Rect::from_min_max(
            pos2(label_x, caption_y - 11.),
            pos2(right.max(label_x + 1.), caption_y + 11.),
        );
        if canvas
            .put(
                rect,
                Button::new(egui::WidgetText::from(label))
                    .selected(selected)
                    .frame_when_inactive(false),
            )
            .accessible_name(&code)
            .on_hover_ui(|ui| {
                ui.strong(kind_label(edge.kind));
                ui.label(&edge.reason);
                ui.weak(group_heading(group_rank(&edge.basis)));
            })
            .clicked()
        {
            chosen = Some(Item::Relation(edge.clone()));
        }
    }
    for &i in &order {
        let paper = &papers[i];
        let id = paper.id();
        let selected = matches!(selection, Some(Item::Paper(selected)) if *selected == id);
        let mark = marks
            .and_then(|d| d.papers.iter().position(|p| p.id == id).map(|j| d.nodes[j]))
            .unwrap_or_default();
        let title = if paper.title().trim().is_empty() {
            tr!("Untitled paper", "无标题论文")
        } else {
            paper.title()
        };
        let short = cx
            .note_catalog
            .as_ref()
            .and_then(|c| c.paper(id))
            .filter(|p| p.meta.title == title)
            .map(|p| p.meta.scheme_name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(title);
        let year = paper.year().trim();
        let name = if year.is_empty() {
            short.to_owned()
        } else {
            format!("{year}  {short}")
        };
        let color = match mark {
            Mark::Pinned => ui.visuals().hyperlink_color,
            Mark::Excluded => ui.visuals().weak_text_color(),
            Mark::Normal => ui.visuals().text_color(),
        };
        let text = RichText::new(name).size(13.).strong().color(color);
        let label = kit::caption(
            &canvas,
            if mark == Mark::Excluded {
                text.strikethrough()
            } else {
                text
            },
            (w - 14.).max(8.),
            1,
        );
        let cy = top + node_y[i];
        let rect = Rect::from_min_max(
            pos2(label_x, cy - 13.),
            pos2(right.max(label_x + 1.), cy + 13.),
        );
        canvas
            .painter()
            .circle_filled(pos2(hub, cy), if selected { 4.5 } else { 3.5 }, color);
        if canvas
            .put(
                rect,
                Button::new(egui::WidgetText::from(label)).selected(selected),
            )
            .accessible_name(title)
            .on_hover_text(title)
            .clicked()
        {
            chosen = Some(Item::Paper(id));
        }
    }
    chosen.or_else(|| nearest.1.map(|i| Item::Relation(edges[i].clone())))
}
