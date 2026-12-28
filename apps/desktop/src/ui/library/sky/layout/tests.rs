use super::{arrange, Body, Spring};
use egui::Pos2;
use rd_core::PaperId;
use std::collections::HashMap;
use uuid::Uuid;

fn papers(count: usize) -> Vec<Body> {
    (0..count)
        .map(|i| Body {
            id: PaperId(Uuid::from_u128(100 + i as u128)),
            year: Some(2000 + (i % 25) as i32),
            radius: 5. + (i % 9) as f32,
        })
        .collect()
}

fn influence(a: usize, b: usize) -> Spring {
    Spring {
        a,
        b,
        weight: 1.,
        directed: true,
    }
}

fn related(a: usize, b: usize) -> Spring {
    Spring {
        a,
        b,
        weight: 0.24,
        directed: false,
    }
}

// Check visible disc clearance without comparing every pair in the large fixtures.
fn check_clearance(nodes: &[Body], points: &[Pos2]) {
    assert_eq!(nodes.len(), points.len());
    let mut cells: HashMap<_, Vec<usize>> = HashMap::new();
    for (i, p) in points.iter().enumerate() {
        assert!(p.is_finite());
        let x = (p.x / 40.).floor() as i32;
        let y = (p.y / 40.).floor() as i32;
        for col in x - 1..=x + 1 {
            for row in y - 1..=y + 1 {
                for &j in cells.get(&(col, row)).into_iter().flatten() {
                    assert!(
                        p.distance(points[j]) > nodes[i].radius + nodes[j].radius + 5.,
                        "nodes {i} and {j} overlap: distance {} <= discs {} + 5 ({p:?} vs {:?})",
                        p.distance(points[j]),
                        nodes[i].radius + nodes[j].radius,
                        points[j],
                    );
                }
            }
        }
        cells.entry((x, y)).or_default().push(i);
    }
}

#[test]
fn only_unambiguous_directed_paths_move_to_lineage_sides() {
    let mut nodes = papers(10);
    nodes[0].year = None;
    nodes[5].year = Some(1975);
    let links = [
        influence(0, 1),
        influence(1, 2),
        influence(2, 3),
        influence(3, 4),
        related(5, 2),
        influence(6, 5),
        related(3, 7),
        influence(2, 8),
        influence(8, 9),
        influence(9, 2),
    ];
    let p = arrange(&nodes, &links, Some(2));
    assert_eq!(p[2], Pos2::ZERO);
    for i in 0..4 {
        assert!(p[i].x < p[i + 1].x);
    }
    for point in &p[5..] {
        assert!(point.y.abs() > point.x.abs());
    }
    check_clearance(&nodes, &p);
}

#[test]
fn refreshing_catalog_and_link_order_preserves_paper_positions() {
    let mut nodes = papers(12);
    let links = [
        related(0, 1),
        influence(0, 2),
        influence(3, 0),
        related(1, 4),
        related(1, 2),
        related(6, 7),
        influence(8, 6),
        related(8, 9),
    ];
    let global = arrange(&nodes, &links, None);
    let local = arrange(&nodes, &links, Some(0));
    nodes.reverse();
    let mut reversed = links;
    reversed.reverse();
    for edge in &mut reversed {
        edge.a = nodes.len() - 1 - edge.a;
        edge.b = nodes.len() - 1 - edge.b;
        if !edge.directed {
            std::mem::swap(&mut edge.a, &mut edge.b);
        }
    }
    for (focus, expected) in [(None, global), (Some(11), local)] {
        let mut refreshed = arrange(&nodes, &reversed, focus);
        refreshed.reverse();
        assert_eq!(refreshed, expected);
    }
}

#[test]
fn small_groups_stay_readable_and_do_not_merge_with_unrelated_papers() {
    let nodes = papers(8);
    let links = [influence(0, 5), influence(3, 7), influence(2, 6)];
    let p = arrange(&nodes, &links, None);
    check_clearance(&nodes, &p);
    for edge in links {
        let length = p[edge.a].distance(p[edge.b]);
        assert!((90.0..=165.0).contains(&length));
        for (j, &point) in p.iter().enumerate() {
            if j != edge.a && j != edge.b {
                assert!(point.distance(p[edge.a]) > length);
                assert!(point.distance(p[edge.b]) > length);
            }
        }
    }
    let weak = arrange(&nodes[..2], &[related(0, 1)], None);
    let strong = arrange(&nodes[..2], &[influence(0, 1)], None);
    assert!(weak[0].distance(weak[1]) > strong[0].distance(strong[1]));
}

#[test]
fn dense_hubs_spread_in_two_dimensions_without_covering_the_focus() {
    let nodes = papers(301);
    for split in [false, true] {
        let links: Vec<_> = (1..nodes.len())
            .map(|i| match (split, i % 3) {
                (true, 0) => influence(i, 0),
                (true, 1) => influence(0, i),
                _ => related(0, i),
            })
            .collect();
        let p = arrange(&nodes, &links, Some(0));
        check_clearance(&nodes, &p);
        assert_eq!(p[0], Pos2::ZERO);
        assert!(p.iter().all(|q| q.distance(p[0]) < 1800.));
        if split {
            for edge in links.iter().filter(|e| e.directed) {
                assert!(p[edge.a].x < p[edge.b].x);
            }
        }
    }
}

#[test]
fn sparse_catalog_with_hubs_chains_and_isolates_stays_compact() {
    let nodes = papers(4096);
    let mut links: Vec<_> = (1..1024).map(|i| related(0, i)).collect();
    links.extend((1025..3584).map(|i| influence(i - 1, i)));
    let p = arrange(&nodes, &links, None);
    check_clearance(&nodes, &p);
    let bounds = egui::Rect::from_points(&p);
    assert!(bounds.width() < 12_000. && bounds.height() < 10_000.);
    assert!((0.75..2.5).contains(&bounds.aspect_ratio()));
}

#[test]
fn filtering_to_one_isolate_keeps_it_at_the_origin() {
    let nodes = papers(1);
    assert_eq!(arrange(&nodes, &[], None), [Pos2::ZERO]);
    assert_eq!(arrange(&nodes, &[], Some(0)), [Pos2::ZERO]);
    assert!(arrange(&[], &[], None).is_empty());
}
