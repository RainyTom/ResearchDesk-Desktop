//! A filtered graph uses dense indices; camera state and manual placement belong to one view.
use super::*;
use egui::{Pos2, Rect, Vec2, pos2};
use layout::{Body, Spring};
use std::cmp::Reverse;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Filters {
    pub wiki: bool,
    pub model: bool,
    pub reference: bool,
    pub similar: bool,
    pub orphans: bool,
    pub through: Option<i32>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            wiki: true,
            model: true,
            reference: true,
            similar: true,
            orphans: true,
            through: None,
        }
    }
}
impl Filters {
    pub(super) fn has(&self, layer: Layer) -> bool {
        match layer {
            Layer::Similar => self.similar,
            Layer::Wiki => self.wiki,
            Layer::Model => self.model,
            Layer::Reference => self.reference,
        }
    }
    pub(super) fn toggle(&mut self, layer: Layer) {
        let flag = match layer {
            Layer::Similar => &mut self.similar,
            Layer::Wiki => &mut self.wiki,
            Layer::Model => &mut self.model,
            Layer::Reference => &mut self.reference,
        };
        *flag = !*flag;
    }
}

pub(super) struct Link {
    pub pair: usize,
    pub a: usize,
    pub b: usize,
    pub layer: Layer,
    pub directed: bool,
}

impl Link {
    /// An arrow is reserved for a paired-excerpt extension/adaptation
    /// claim. A directed reference match is still only a mention.
    pub(super) fn method_change(&self) -> bool {
        self.layer == Layer::Model && self.directed
    }
}

pub(super) struct Scene {
    pub nodes: Vec<usize>,
    pub links: Vec<Link>,
    pub near: Vec<Vec<usize>>,
    pub positions: Vec<Pos2>,
    pub radii: Vec<f32>,
    pub labels: Vec<usize>,
    pub focus: Option<usize>,
    pub colors: Vec<usize>,
}

pub(super) fn year(p: &rd_library::Paper) -> Option<i32> {
    p.meta
        .year
        .trim()
        .parse()
        .ok()
        .filter(|v| (1000..=9999).contains(v))
}

impl Scene {
    pub(super) fn new(
        book: &Catalog,
        net: &Network,
        focus: Option<usize>,
        depth: u8,
        filters: &Filters,
    ) -> Self {
        let mut allowed = vec![true; book.papers.len()];
        if let Some(limit) = filters.through {
            for (i, paper) in book.papers.iter().enumerate() {
                allowed[i] = focus == Some(i) || year(paper).is_some_and(|y| y <= limit);
            }
        }
        let eligible = |e: &network::Pair| {
            allowed[e.a] && allowed[e.b] && e.reasons.iter().any(|r| filters.has(r.layer()))
        };
        let mut keep = vec![false; book.papers.len()];
        if let Some(root) = focus {
            let mut queue = vec![root];
            keep[root] = true;
            let mut start = 0;
            for _ in 0..depth {
                let end = queue.len();
                if start == end {
                    break;
                }
                for head in start..end {
                    let n = queue[head];
                    for &k in &net.near[n] {
                        let edge = &net.pairs[k];
                        let other = edge.other(n);
                        if !keep[other] && eligible(edge) {
                            keep[other] = true;
                            queue.push(other);
                        }
                    }
                }
                start = end;
            }
        } else if filters.orphans {
            keep = allowed;
        } else {
            for edge in net.pairs.iter().filter(|e| eligible(e)) {
                keep[edge.a] = true;
                keep[edge.b] = true;
            }
        }
        let mut dense = vec![usize::MAX; keep.len()];
        let nodes: Vec<_> = keep
            .iter()
            .enumerate()
            .filter(|(_, v)| **v)
            .map(|(i, _)| i)
            .collect();
        for (j, &i) in nodes.iter().enumerate() {
            dense[i] = j;
        }
        let mut links = Vec::new();
        let mut springs = Vec::new();
        let mut near = vec![Vec::new(); nodes.len()];
        for (pair, e) in net.pairs.iter().enumerate() {
            if !keep[e.a] || !keep[e.b] {
                continue;
            }
            let Some((layer, from)) = net.style(e, filters) else {
                continue;
            };
            let (a, b) = if from == Some(e.b) {
                (dense[e.b], dense[e.a])
            } else {
                (dense[e.a], dense[e.b])
            };
            let weight = match layer {
                Layer::Similar => 0.24,
                Layer::Wiki => 0.75,
                _ => 1.,
            };
            near[a].push(links.len());
            near[b].push(links.len());
            let directed = from.is_some();
            links.push(Link {
                pair,
                a,
                b,
                layer,
                directed,
            });
            springs.push(Spring {
                a,
                b,
                weight,
                directed,
            });
        }
        let focus = focus.map(|i| dense[i]);
        let mut labels: Vec<_> = (0..nodes.len()).collect();
        labels.sort_unstable_by_key(|&i| (Reverse(near[i].len()), book.papers[nodes[i]].id));
        let mut radii = Vec::with_capacity(nodes.len());
        let bodies: Vec<_> = nodes
            .iter()
            .enumerate()
            .map(|(i, &n)| {
                let paper = &book.papers[n];
                let radius = if Some(i) == focus {
                    13.
                } else {
                    5.2 + ((near[i].len() as f32).sqrt() * 1.6).min(6.8)
                };
                radii.push(radius);
                Body {
                    id: paper.id,
                    year: year(paper),
                    radius,
                }
            })
            .collect();
        let positions = layout::arrange(&bodies, &springs, focus);
        // Local communities share a color even if no categories have been assigned. Seed high-degree
        // neighborhoods first so a single cross-topic edge does not flatten the entire library.
        let mut colors = vec![usize::MAX; nodes.len()];
        let mut group = 0;
        for &i in &labels {
            if colors[i] != usize::MAX || near[i].is_empty() {
                continue;
            }
            colors[i] = group;
            for &k in &near[i] {
                let link = &links[k];
                let other = if link.a == i { link.b } else { link.a };
                if colors[other] == usize::MAX {
                    colors[other] = group;
                }
            }
            group += 1;
        }
        Self {
            nodes,
            links,
            near,
            positions,
            radii,
            labels,
            focus,
            colors,
        }
    }

    pub(super) fn index(&self, row: usize) -> Option<usize> {
        self.nodes.binary_search(&row).ok()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    pub center: Vec2,
    pub zoom: f32,
    pub manual: bool,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            center: Vec2::ZERO,
            zoom: 1.,
            manual: false,
        }
    }
}
impl Camera {
    pub(super) fn screen(&self, rect: Rect, world: Pos2) -> Pos2 {
        rect.center() + (world.to_vec2() - self.center) * self.zoom
    }
    pub(super) fn world(&self, rect: Rect, point: Pos2) -> Pos2 {
        (self.center + (point - rect.center()) / self.zoom).to_pos2()
    }
    pub(super) fn zoom_at(&mut self, rect: Rect, pointer: Pos2, factor: f32) {
        let pivot = self.world(rect, pointer);
        self.zoom = (self.zoom * factor).clamp(0.0001, 5.);
        self.center = pivot.to_vec2() - (pointer - rect.center()) / self.zoom;
        self.manual = true;
    }
    pub(super) fn fit(&mut self, rect: Rect, scene: &Scene) {
        if scene.positions.is_empty() {
            return;
        }
        let bounds = Rect::from_points(&scene.positions);
        self.center = if scene.focus.is_some() {
            Vec2::ZERO
        } else {
            bounds.center().to_vec2()
        };
        let extent = (bounds.max - self.center.to_pos2())
            .abs()
            .max((bounds.min - self.center.to_pos2()).abs());
        let half = pos2(
            (rect.width() * 0.5 - 78.).max(rect.width() * 0.24),
            (rect.height() * 0.5 - 47.).max(rect.height() * 0.24),
        );
        self.zoom = (half.x / extent.x.max(1.))
            .min(half.y / extent.y.max(1.))
            .min(1.85);
        self.manual = false;
    }
}
