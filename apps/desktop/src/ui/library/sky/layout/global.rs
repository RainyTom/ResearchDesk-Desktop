use super::{Body, Neighbor};
use egui::{Pos2, Rect, Vec2, pos2};
use std::{cmp::Reverse, collections::HashMap};

// Visit strong neighborhoods together. Consecutive visits start about one spring
// apart on a compact elliptical spiral, even for long chains and isolated papers.
fn traversal(nodes: &[Body], graph: &[Vec<Neighbor>]) -> (Vec<usize>, Vec<usize>) {
    let mut starts: Vec<_> = (0..nodes.len()).collect();
    starts.sort_unstable_by_key(|&i| (Reverse(graph[i].len()), nodes[i].id));
    let mut order = Vec::with_capacity(nodes.len());
    let mut component = vec![usize::MAX; nodes.len()];
    let mut stack = Vec::new();
    for root in starts {
        if component[root] != usize::MAX {
            continue;
        }
        component[root] = root;
        stack.push(root);
        while let Some(i) = stack.pop() {
            order.push(i);
            for edge in graph[i].iter().rev() {
                if component[edge.to] == usize::MAX {
                    component[edge.to] = root;
                    stack.push(edge.to);
                }
            }
        }
    }
    (order, component)
}

fn attraction(i: usize, neighbors: &[Neighbor], points: &[Pos2]) -> Vec2 {
    let mut pull = Vec2::ZERO;
    for edge in neighbors {
        let delta = points[edge.to] - points[i];
        let length = delta.length();
        let rest = 151. - 46. * edge.weight;
        let strength = 0.09 + 0.16 * edge.weight;
        pull += delta * (strength * (length - rest).min(240.) / length);
    }
    pull / (neighbors.len().max(1) as f32).sqrt()
}

pub(super) fn place(nodes: &[Body], graph: &[Vec<Neighbor>], radius: f32) -> Vec<Pos2> {
    let (order, component) = traversal(nodes, graph);
    let mut points = vec![Pos2::ZERO; nodes.len()];
    let spacing = (2. * radius + 30.).max(62.);
    for (rank, &i) in order.iter().enumerate() {
        let t = (rank as f32).sqrt();
        let (sin, cos) = (3.54 * (t - 1.) + 0.24).sin_cos();
        points[i] = pos2(1.24 * spacing * t * cos, 0.90 * spacing * t * sin);
    }

    // The cell spans the longest force cutoff. A disc-clearance invariant bounds
    // cell occupancy even if thousands of papers share a single hub.
    let span = 196. + 2. * radius;
    let cell = |p: Pos2| ((p.x / span).floor() as i32, (p.y / span).floor() as i32);
    let mut grid: HashMap<_, Vec<usize>> = HashMap::new();
    let mut steps = vec![Vec2::ZERO; nodes.len()];
    let mut contacts = Vec::new();
    const ROUNDS: usize = 28;
    for round in 0..ROUNDS {
        for bucket in grid.values_mut() {
            bucket.clear();
        }
        for &i in &order {
            grid.entry(cell(points[i])).or_default().push(i);
        }
        let limit = 24. - 22. * round as f32 / (ROUNDS - 1) as f32;
        for &i in &order {
            let mut step = attraction(i, &graph[i], &points);
            let (x, y) = cell(points[i]);
            contacts.clear();
            for col in x - 1..=x + 1 {
                for row in y - 1..=y + 1 {
                    let Some(bucket) = grid.get(&(col, row)) else {
                        continue;
                    };
                    for &j in bucket {
                        if i == j {
                            continue;
                        }
                        let delta = points[i] - points[j];
                        let discs = nodes[i].radius + nodes[j].radius;
                        let range = discs
                            + if component[i] == component[j] {
                                134.
                            } else {
                                196.
                            };
                        if delta.length_sq() >= range * range {
                            continue;
                        }
                        let length = delta.length();
                        let away = delta / length;
                        let overlap = range - length;
                        step += away * (0.4 * overlap * overlap / range);
                        let gap = length - discs - 12.;
                        if gap < 2. * limit {
                            contacts.push((away, gap));
                        }
                    }
                }
            }
            // Synchronous steps: each endpoint can close at most half of the
            // remaining gap along the separating axis, but can always move away.
            let mut scale = limit / step.length().max(limit);
            for &(away, gap) in &contacts {
                let closing = -step.dot(away);
                if closing > 0. {
                    scale = scale.min(0.49 * gap.max(0.) / closing);
                }
            }
            steps[i] = step * scale;
        }
        for (p, step) in points.iter_mut().zip(&steps) {
            *p += *step;
        }
    }
    let center = Rect::from_points(&points).center().to_vec2();
    for p in &mut points {
        *p -= center;
    }
    points
}
