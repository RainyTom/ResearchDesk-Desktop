use super::*;
use egui::{Context, Event, Modifiers, RawInput, ViewportId};

#[test]
fn edges_are_resizable_but_maximized_content_is_not() {
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(720., 480.));
    use ResizeDirection::*;
    for (x, y, dir) in [
        (1., 1., NorthWest),
        (360., 1., North),
        (719., 1., NorthEast),
        (1., 210., West),
        (719., 210., East),
        (1., 479., SouthWest),
        (360., 479., South),
        (719., 479., SouthEast),
    ] {
        let p = pos2(x, y);
        assert_eq!(resize_direction(rect, p, false), Some(dir));
        assert_eq!(resize_direction(rect, p, true), None);
    }
    assert_eq!(resize_direction(rect, pos2(710., 25.), false), None);
}

#[test]
fn caption_controls_do_not_begin_drag_or_bypass_the_close_guard() {
    let ctx = Context::default();
    let run = |p: Pos2, pressed: Option<bool>, maximized: bool| {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 480.))),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .maximized = Some(maximized);
        input.events.push(Event::PointerMoved(p));
        if let Some(pressed) = pressed {
            input.events.push(Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        let mut closing = false;
        let output = ctx.run_ui(input, |ui| {
            closing = title_bar(ui, |ui| drag_area(ui, ui.max_rect()));
            resize_edges(ui);
        });
        let commands = output.viewport_output[&ViewportId::ROOT].commands.clone();
        output.drop_without_applying_deltas();
        (closing, commands)
    };
    // Start with the double-click, before other rapid button presses can form a triple-click.
    let gap = pos2(320., 22.);
    let _ = run(gap, None, false);
    let _ = run(gap, Some(true), false);
    let (_, first) = run(gap, Some(false), false);
    assert!(!first.contains(&ViewportCommand::Maximized(true)));
    let _ = run(gap, Some(true), false);
    let (_, second) = run(gap, Some(false), false);
    assert!(
        second.contains(&ViewportCommand::Maximized(true)),
        "{second:?}"
    );
    for (x, maximized, close, cmd) in [
        (606., false, false, Some(ViewportCommand::Minimized(true))),
        (650., false, false, Some(ViewportCommand::Maximized(true))),
        (650., true, false, Some(ViewportCommand::Maximized(false))),
        (698., false, true, None),
    ] {
        let p = pos2(x, 20.);
        let _ = run(p, Some(true), maximized);
        let (closing, commands) = run(p, Some(false), maximized);
        assert_eq!(closing, close);
        assert!(!commands.iter().any(|c| matches!(
            c,
            ViewportCommand::Close | ViewportCommand::StartDrag | ViewportCommand::BeginResize(_)
        )));
        if let Some(cmd) = cmd {
            assert!(commands.contains(&cmd), "{commands:?}");
        }
    }
    let _ = run(pos2(310., 22.), Some(true), false);
    assert!(run(pos2(353., 22.), None, false)
        .1
        .contains(&ViewportCommand::StartDrag));
}

#[test]
fn minimizing_does_not_dismiss_an_open_approval() {
    let ctx = Context::default();
    let p = pos2(606., 22.);
    let mut minimized = false;
    for press in [None, None, Some(true), Some(false)] {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 480.))),
            ..Default::default()
        };
        input.events.push(Event::PointerMoved(p));
        if let Some(pressed) = press {
            input.events.push(Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        let out = ctx.run_ui(input, |ui| {
            assert!(!title_bar(ui, |ui| drag_area(ui, ui.max_rect())));
            let modal = egui::Modal::new(egui::Id::unique("approval"))
                .show(ui.ctx(), |ui| ui.label("Review changes"));
            assert!(
                !modal.should_close(),
                "caption click reached the approval backdrop"
            );
            resize_edges(ui);
        });
        minimized |= out.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Minimized(true));
        out.drop_without_applying_deltas();
    }
    assert!(minimized, "the modal blocked the minimize button");
}
