use super::*;

#[test]
fn merge_has_two_distinct_arrowheads_and_branch_cards_do_not_overlap() {
    // Independent variants, an abandoned child and a combination of both variants.
    let map = Graph::layout(vec![vec![], vec![0], vec![0], vec![1], vec![1, 2]]);
    let a = map.nodes[1].rect;
    let b = map.nodes[2].rect;
    let c = map.nodes[4].rect;
    assert!(a.bottom() < c.top() && b.bottom() < c.top());
    for (i, current) in map.nodes.iter().enumerate() {
        for other in &map.nodes[..i] {
            assert!(!current.rect.intersects(other.rect));
        }
    }
    let incoming: Vec<_> = map.edges.iter().filter(|edge| edge.to == 4).collect();
    assert_eq!(
        incoming.iter().map(|edge| edge.from).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(incoming[0].tip.x < incoming[1].tip.x);
    for arrow in incoming {
        assert_eq!(arrow.tip.y, c.top());
        assert!(c.x_range().contains(arrow.tip.x));
    }
    assert_eq!(map.nodes[1].children, [3, 4]);
}

#[test]
fn a_two_line_revision_title_fits_above_its_metadata() {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut plan = crate::flow::research::versions::Plan::new(Status::Baseline, vec![]);
    plan.message = "Compare median latency against the last baseline".into();
    let history = [Commit {
        id: Uuid::new_v4(),
        unix_seconds: 0,
        plan,
    }];
    let graph = Graph::new(&history);
    let scene = crate::ui::kit::geometry::draw(&ctx, 290., vec![], |ui| {
        graph.show(ui, &history, 0, None, false);
    });
    let title = scene.text(&history[0].plan.message, 2, false);
    let meta = format!("V0  ·  {}  ·  1970-01-01", status_label(Status::Baseline));
    assert!(title.bottom() < scene.full_text(&meta).top());
}

#[test]
fn long_parent_edges_bypass_intermediate_cards() {
    let map = Graph::layout(vec![vec![], vec![0], vec![1], vec![0, 2]]);
    let edge = map.edges.iter().find(|e| e.from == 0 && e.to == 3).unwrap();
    let track = edge.track.unwrap();
    assert!(track > map.nodes[1].rect.right() && track > map.nodes[2].rect.right());
    assert!(track < map.size.x);
    assert!(edge.start.y < map.nodes[1].rect.top());
    assert!(edge.tip.y > map.nodes[2].rect.bottom());
}
