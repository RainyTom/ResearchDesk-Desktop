//! One-shot world geometry. Only the result uses catalog order for placement.
use egui::Pos2;
use rd_core::PaperId;

mod focus;
mod global;
#[cfg(test)]
mod tests;

/// A visible paper and the radius of its disc in world points.
#[derive(Clone, Copy, Debug)]
pub(super) struct Body {
    pub id: PaperId,
    pub year: Option<i32>,
    pub radius: f32,
}

/// A unique pair of visible indices; only supported influence runs from a to b.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spring {
    pub a: usize,
    pub b: usize,
    pub weight: f32,
    pub directed: bool,
}

struct Neighbor {
    to: usize,
    weight: f32,
    direction: i8,
}

/// Return one world point per input paper, centering the selected paper if any.
pub(super) fn arrange(nodes: &[Body], links: &[Spring], focus: Option<usize>) -> Vec<Pos2> {
    if nodes.len() < 2 {
        return vec![Pos2::ZERO; nodes.len()];
    }
    let mut graph: Vec<Vec<Neighbor>> = (0..nodes.len()).map(|_| Vec::new()).collect();
    for &Spring {
        a,
        b,
        weight,
        directed,
    } in links
    {
        let direction = i8::from(directed);
        graph[a].push(Neighbor {
            to: b,
            weight,
            direction,
        });
        graph[b].push(Neighbor {
            to: a,
            weight,
            direction: -direction,
        });
    }
    // Make traversal, sibling order and floating point reductions independent of refresh order.
    for edges in &mut graph {
        edges.sort_unstable_by(|a, b| {
            b.weight
                .total_cmp(&a.weight)
                .then_with(|| nodes[a.to].id.cmp(&nodes[b.to].id))
        });
    }
    let radius = nodes.iter().map(|n| n.radius).fold(0., f32::max);
    let mut points = match focus {
        Some(root) => focus::place(nodes, &graph, root, radius),
        None => global::place(nodes, &graph, radius),
    };
    relax(nodes, &graph, &mut points, focus);
    points
}

/// Directed side of each node relative to the focus root: `-1` papers the
/// root builds on, `1` papers built on the root's side, `0` neutral.
fn sides(graph: &[Vec<Neighbor>], root: usize) -> Vec<i32> {
    let reach = |direction: i8| {
        let mut seen = vec![false; graph.len()];
        let mut queue = vec![root];
        seen[root] = true;
        let mut cursor = 0;
        while cursor < queue.len() {
            let i = queue[cursor];
            for edge in &graph[i] {
                if edge.direction == direction && !seen[edge.to] {
                    seen[edge.to] = true;
                    queue.push(edge.to);
                }
            }
            cursor += 1;
        }
        seen
    };
    let (before, after) = (reach(-1), reach(1));
    (0..graph.len())
        .map(|i| match (before[i], after[i]) {
            (true, false) if i != root => -1,
            (false, true) if i != root => 1,
            _ => 0,
        })
        .collect()
}

fn clamp_point(p: &mut Pos2, i: usize, side: &Option<Vec<i32>>, y_sign: &[f32]) {
    if let Some(side) = side {
        match side[i] {
            -1 if p.x > -8. => p.x = -8.,
            1 if p.x < 8. => p.x = 8.,
            0 => {
                let s = y_sign[i];
                if s * p.y < p.x.abs() + 8. {
                    p.y = s * (p.x.abs() + 8.);
                }
            }
            _ => {}
        }
    }
}

/// Synchronous half-overlap separation under the same pinned/sector
/// constraints as relaxation. Focus geometry starts separated, so this is
/// normally a no-op there; global layouts use it as the final guarantee.
fn separate(
    nodes: &[Body],
    points: &mut [Pos2],
    focus: Option<usize>,
    side: &Option<Vec<i32>>,
    y_sign: &[f32],
) {
    let n = nodes.len();
    let max_discs = nodes.iter().map(|b| b.radius).fold(0., f32::max) * 2.;
    let mut id_order: Vec<usize> = (0..n).collect();
    id_order.sort_unstable_by_key(|&i| nodes[i].id);
    for _ in 0..80 {
        let sep_cell = (max_discs + 6.).max(1.);
        let mut grid: std::collections::HashMap<(i32, i32), Vec<usize>> =
            std::collections::HashMap::new();
        for (i, p) in points.iter().enumerate() {
            grid.entry((
                (p.x / sep_cell).floor() as i32,
                (p.y / sep_cell).floor() as i32,
            ))
            .or_default()
            .push(i);
        }
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for (i, p) in points.iter().enumerate() {
            let (cx, cy) = (
                (p.x / sep_cell).floor() as i32,
                (p.y / sep_cell).floor() as i32,
            );
            for col in cx - 1..=cx + 1 {
                for row in cy - 1..=cy + 1 {
                    let Some(bucket) = grid.get(&(col, row)) else {
                        continue;
                    };
                    for &j in bucket {
                        if j > i {
                            pairs.push((i, j));
                        }
                    }
                }
            }
        }
        pairs.sort_unstable_by_key(|&(a, b)| (nodes[a].id, nodes[b].id));
        pairs.dedup();
        let mut moves = vec![egui::Vec2::ZERO; n];
        let mut worst = 0f32;
        for (a, b) in pairs {
            let delta = points[a] - points[b];
            let need = nodes[a].radius + nodes[b].radius + 6. - delta.length();
            if need > 0. && delta.length_sq() > 1e-9 {
                let push = delta / delta.length() * (need * 0.5);
                moves[a] += push;
                moves[b] -= push;
                worst = worst.max(need);
            }
        }
        if worst <= 0.01 {
            break;
        }
        for (i, p) in points.iter_mut().enumerate() {
            if Some(i) == focus {
                continue;
            }
            *p += moves[i];
            clamp_point(p, i, side, y_sign);
        }
    }
}

/// Obsidian-style settling: synchronous spring attraction, short-range disc
/// repulsion and weak centering iterated until the largest step converges.
/// Deterministic (index order, no randomness); the focus root stays pinned
/// and directed sides keep their sign, so lineage lanes never flip.
fn relax(nodes: &[Body], graph: &[Vec<Neighbor>], points: &mut [Pos2], focus: Option<usize>) {
    let n = nodes.len();
    if n < 2 {
        return;
    }
    // Unique undirected springs. Global mode uses a weight-based rest
    // length; focus mode keeps each spring's initial length, because in a
    // dense hub every leaf would otherwise collapse onto one circle around
    // the root and overlap no matter how hard repulsion pushes.
    let mut springs: Vec<(usize, usize, f32)> = Vec::new();
    let mut spring_at: std::collections::HashMap<(usize, usize), usize> =
        std::collections::HashMap::new();
    for (i, edges) in graph.iter().enumerate() {
        for edge in edges {
            if edge.to > i {
                let rest = if focus.is_some() {
                    points[edge.to].distance(points[i]).clamp(85., 240.)
                } else {
                    150. - 44. * edge.weight.clamp(0., 1.)
                };
                match spring_at.get(&(i, edge.to)) {
                    Some(&at) => springs[at].2 = springs[at].2.min(rest),
                    None => {
                        spring_at.insert((i, edge.to), springs.len());
                        springs.push((i, edge.to, rest));
                    }
                }
            }
        }
    }
    springs.sort_unstable_by(|a, b| {
        (nodes[a.0].id, nodes[a.1].id).cmp(&(nodes[b.0].id, nodes[b.1].id))
    });
    let mut id_order: Vec<usize> = (0..n).collect();
    id_order.sort_unstable_by_key(|&i| nodes[i].id);
    let side = focus.map(|root| sides(graph, root));
    let y_sign: Vec<f32> = points
        .iter()
        .map(|p| if p.y >= 0. { 1. } else { -1. })
        .collect();
    if focus.is_some() {
        separate(nodes, points, focus, &side, &y_sign);
        return;
    }
    let mut contacts: Vec<Vec<(egui::Vec2, f32)>> = vec![Vec::new(); n];
    let max_discs = nodes.iter().map(|b| b.radius).fold(0., f32::max) * 2.;
    let range = max_discs + 96.;
    let cell = range.max(1.);
    let mut steps = vec![egui::Vec2::ZERO; n];
    const ROUNDS: usize = 90;
    for round in 0..ROUNDS {
        let cap = 16. * (1. - round as f32 / ROUNDS as f32) + 1.5;
        for step in &mut steps {
            *step = egui::Vec2::ZERO;
        }
        for bucket in &mut contacts {
            bucket.clear();
        }
        // Springs: pull toward each spring's rest length.
        for &(a, b, rest) in &springs {
            let delta = points[b] - points[a];
            let length = delta.length().max(0.01);
            let pull = delta / length * (length - rest) * 0.12;
            steps[a] += pull;
            steps[b] -= pull;
        }
        // Repulsion over a spatial grid: only pairs within `range` interact.
        // Pairs are applied in paper-id order so the result never depends on
        // catalog/input ordering.
        let mut grid: std::collections::HashMap<(i32, i32), Vec<usize>> =
            std::collections::HashMap::new();
        for (i, p) in points.iter().enumerate() {
            grid.entry(((p.x / cell).floor() as i32, (p.y / cell).floor() as i32))
                .or_default()
                .push(i);
        }
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for (i, p) in points.iter().enumerate() {
            let (cx, cy) = ((p.x / cell).floor() as i32, (p.y / cell).floor() as i32);
            for col in cx - 1..=cx + 1 {
                for row in cy - 1..=cy + 1 {
                    let Some(bucket) = grid.get(&(col, row)) else {
                        continue;
                    };
                    for &j in bucket {
                        if j > i {
                            pairs.push((i, j));
                        }
                    }
                }
            }
        }
        pairs.sort_unstable_by_key(|&(a, b)| (nodes[a].id, nodes[b].id));
        pairs.dedup();
        for (i, j) in pairs {
            let delta = points[i] - points[j];
            // Focus geometry (orbit rings / lineage fans) is already spread
            // on a ~76pt pitch; a long-range push would tear rings into
            // each other. Focus mode therefore only repels near-contacts.
            let (reach, stiffness) = if focus.is_some() {
                (36., 0.2)
            } else {
                (96., 0.30)
            };
            let pair_range = nodes[i].radius + nodes[j].radius + reach;
            let length_sq = delta.length_sq();
            if length_sq >= pair_range * pair_range || length_sq < 1e-6 {
                continue;
            }
            let length = length_sq.sqrt();
            let away = delta / length;
            let push = away * ((pair_range - length) * stiffness).min(14.);
            steps[i] += push;
            steps[j] -= push;
            let gap = length - nodes[i].radius - nodes[j].radius - 12.;
            contacts[i].push((away, gap));
            contacts[j].push((-away, gap));
        }
        // Weak centering so disconnected components drift together instead
        // of scattering to the spiral extremes.
        let anchor = match focus {
            Some(root) => points[root].to_vec2(),
            None => {
                let mut sum = egui::Vec2::ZERO;
                for &i in &id_order {
                    sum += points[i].to_vec2();
                }
                sum / n as f32
            }
        };
        // No centering pull in focus mode: a constant inward force would
        // compress the outer rings into their neighbours against springs
        // whose rest length is the initial radius.
        let gravity = if focus.is_some() { 0. } else { 0.006 };
        for (i, step) in steps.iter_mut().enumerate() {
            *step += (anchor - points[i].to_vec2()) * gravity;
        }
        let mut largest = 0f32;
        for (i, p) in points.iter_mut().enumerate() {
            if Some(i) == focus {
                continue;
            }
            let raw = steps[i];
            let len = raw.length();
            let mut step = if len > cap { raw * (cap / len) } else { raw };
            // Contact rule: a step may close at most half the remaining
            // disc gap along any separating axis this round.
            let mut factor = 1f32;
            for &(away, gap) in &contacts[i] {
                let closing = -step.dot(away);
                if closing > 0. {
                    factor = factor.min(0.49 * gap.max(0.) / closing);
                }
            }
            step *= factor;
            largest = largest.max(step.length());
            *p += step;
            clamp_point(p, i, &side, &y_sign);
        }
        if largest < 0.05 {
            break;
        }
    }
    // Final hard separation: synchronous half-overlap pushes until every
    // pair clears its discs plus a small gap, under the same constraints.
    separate(nodes, points, focus, &side, &y_sign);
    if focus.is_none() {
        let mut center = egui::Vec2::ZERO;
        for &i in &id_order {
            center += points[i].to_vec2();
        }
        center /= n as f32;
        for p in points.iter_mut() {
            *p -= center;
        }
    }
}
