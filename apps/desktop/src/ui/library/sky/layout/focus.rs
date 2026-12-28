use super::{Body, Neighbor};
use egui::{Pos2, Vec2, vec2};
use std::f32::consts::TAU;

// Store hop count and parent visit order, keeping siblings together in each band.
// Direction zero walks every edge, including evidence that carries no lineage.
fn walk(graph: &[Vec<Neighbor>], root: usize, direction: i8) -> Vec<(usize, usize)> {
    let mut route = vec![(usize::MAX, usize::MAX); graph.len()];
    let mut queue = vec![root];
    route[root] = (0, 0);
    let mut cursor = 0;
    while cursor < queue.len() {
        let i = queue[cursor];
        for edge in &graph[i] {
            if (direction == 0 || edge.direction == direction) && route[edge.to].0 == usize::MAX {
                route[edge.to] = (route[i].0 + 1, cursor);
                queue.push(edge.to);
            }
        }
        cursor += 1;
    }
    route
}

pub(super) fn place(
    nodes: &[Body],
    graph: &[Vec<Neighbor>],
    root: usize,
    radius: f32,
) -> Vec<Pos2> {
    let before = walk(graph, root, -1);
    let after = walk(graph, root, 1);
    let nearby = walk(graph, root, 0);
    // A cycle through the focus is not evidence for either side of its timeline.
    let lane = |i: usize| match (before[i].0 != usize::MAX, after[i].0 != usize::MAX) {
        (true, false) => (-1, before[i]),
        (false, true) => (1, after[i]),
        _ => (0, nearby[i]),
    };
    let mut order: Vec<_> = (0..nodes.len()).filter(|&i| i != root).collect();
    order.sort_unstable_by_key(|&i| {
        let (side, route) = lane(i);
        // Years only order siblings within a supported direction, never choose a side.
        (
            side,
            route,
            if side == 0 { None } else { nodes[i].year },
            nodes[i].id,
        )
    });
    let neutral_only = order.iter().all(|&i| lane(i).0 == 0);
    let pitch = (2. * radius + 30.).max(if order.len() > 24 { 64. } else { 76. });
    let mut points = vec![Pos2::ZERO; nodes.len()];
    for group in order.chunk_by(|&a, &b| lane(a).0 == lane(b).0) {
        let side = lane(group[0]).0;
        let mut distance = pitch.max(116.);
        for layer in group.chunk_by(|&a, &b| lane(a).1.0 == lane(b).1.0) {
            distance = if neutral_only {
                orbit(&mut points, layer, distance, pitch)
            } else if side == 0 {
                let (upper, lower) = layer.split_at(layer.len().div_ceil(2));
                let top = fan(&mut points, upper, -Vec2::Y, distance, pitch);
                let bottom = fan(&mut points, lower, Vec2::Y, distance, pitch);
                top.max(bottom)
            } else {
                fan(&mut points, layer, vec2(side as f32, 0.), distance, pitch)
            } + 40.;
        }
    }
    points
}

// With no directional evidence, use the full circle rather than imply an axis.
fn orbit(points: &mut [Pos2], mut layer: &[usize], mut distance: f32, pitch: f32) -> f32 {
    while !layer.is_empty() {
        let capacity = (TAU * distance / (pitch * 1.25)) as usize;
        let (ring, rest) = layer.split_at(capacity.min(layer.len()));
        for (i, &paper) in ring.iter().enumerate() {
            let angle = TAU * i as f32 / ring.len() as f32 - distance / pitch;
            points[paper] = (Vec2::angled(angle) * distance).to_pos2();
        }
        distance += pitch;
        layer = rest;
    }
    distance
}

// Bow each column within a 90-degree sector, leaving half a pitch at its seams.
// Increasing capacity with distance keeps even a large hub roughly square.
fn fan(points: &mut [Pos2], mut layer: &[usize], axis: Vec2, mut distance: f32, pitch: f32) -> f32 {
    let across = vec2(-axis.y, axis.x);
    while !layer.is_empty() {
        let capacity = (2. * distance / pitch) as usize;
        let (column, rest) = layer.split_at(capacity.min(layer.len()));
        for (i, &paper) in column.iter().enumerate() {
            let offset = (i as f32 - (column.len() - 1) as f32 * 0.5) * pitch;
            let bow = 16. * (1. - (offset / distance).powi(2));
            points[paper] = (axis * (distance + bow) + across * offset).to_pos2();
        }
        distance += pitch;
        layer = rest;
    }
    distance
}
