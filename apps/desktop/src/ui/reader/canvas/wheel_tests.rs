use super::{Interaction, Pane, Tool};
use egui::{
    pos2, vec2, Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, RawInput, Rect,
    TouchPhase,
};
use rd_core::Revision;
use rd_reader::{reflow, PageLayout, Viewport};

const LEFT: Pos2 = pos2(240., 220.);
const RIGHT: Pos2 = pos2(840., 220.);

fn wheel(unit: MouseWheelUnit, y: f32) -> Event {
    Event::MouseWheel {
        unit,
        delta: vec2(0., y),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    }
}

struct Reader {
    ctx: Context,
    layout: PageLayout,
    pdf: Viewport,
    translation: Viewport,
    height: f32,
}

impl Reader {
    fn new(height: f32) -> Self {
        let mut reader = Self {
            ctx: Context::default(),
            layout: PageLayout::new(Revision::of(b"wheel"), 1, &[], vec![]),
            pdf: Viewport {
                zoom: 0.97,
                ..Default::default()
            },
            translation: Viewport {
                zoom: 0.82,
                ..Default::default()
            },
            height,
        };
        // egui hit-tests against the previous frame's widgets.
        reader.frame(LEFT, vec![]);
        reader
    }

    fn frame(&mut self, pointer: Pos2, events: Vec<Event>) -> i32 {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1160., 1000.))),
            time: Some(self.ctx.input(|i| i.time) + 0.016),
            ..Default::default()
        };
        input.events.push(Event::PointerMoved(pointer));
        input.events.extend(events);
        let mut action = Interaction::default();
        self.ctx
            .run_ui(input, |ui| {
                for (translated, left, aspect, view) in [
                    (false, 10., 792. / 612., &mut self.pdf),
                    (
                        true,
                        590.,
                        reflow::HEIGHT / reflow::WIDTH,
                        &mut self.translation,
                    ),
                ] {
                    let pane = Pane {
                        rect: Rect::from_min_size(pos2(left, 34.), vec2(555.5, self.height)),
                        translated,
                    };
                    let (_, _, step) = pane.navigate(ui, &self.layout, Tool::Text, view, aspect);
                    if step != 0 {
                        action.request_turn(
                            step,
                            self.layout.page,
                            13,
                            translated.then_some((view, 2)),
                        );
                    }
                }
            })
            .drop_without_applying_deltas();
        action.turn
    }
}

#[test]
fn one_line_at_a_fractional_pdf_bottom_advances_only_the_pdf() {
    let mut reader = Reader::new(530.25);
    let translation = reader.translation;
    reader.pdf.y_fraction = 1.;
    assert_eq!(
        reader.frame(LEFT, vec![wheel(MouseWheelUnit::Line, -1.)]),
        1
    );
    assert_eq!(reader.translation, translation);
    assert_eq!(reader.pdf.zoom, 0.97);
}

#[test]
fn a_fitted_translation_visits_each_sheet_before_requesting_the_next_source() {
    let mut reader = Reader::new(800.);
    reader.pdf.y_fraction = 0.17;
    let source = reader.pdf;
    let next = || wheel(MouseWheelUnit::Line, -1.);
    assert_eq!(reader.frame(RIGHT, vec![next()]), 0);
    assert_eq!(
        (reader.translation.page, reader.translation.y_fraction),
        (2, 0.)
    );
    assert_eq!(reader.frame(RIGHT, vec![next()]), 1);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, 1.)]),
        0
    );
    assert_eq!(
        (reader.translation.page, reader.translation.y_fraction),
        (1, 1.)
    );
    assert_eq!(reader.pdf, source);
    assert_eq!(reader.translation.zoom, 0.82);
}

#[test]
fn fractional_lines_and_momentum_do_not_skip_the_continuation_but_a_new_touch_can() {
    let mut reader = Reader::new(800.);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, -1.25)]),
        0
    );
    assert_eq!(reader.translation.page, 2);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, -1.125)]),
        0
    );
    let touch = |source, phase| Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., -3.),
        phase,
        source,
        modifiers: Modifiers::NONE,
    };
    let momentum = touch(MouseWheelSource::Momentum, TouchPhase::Move);
    assert_eq!(reader.frame(RIGHT, vec![momentum]), 0);
    let start = touch(MouseWheelSource::Trackpad, TouchPhase::Start);
    let movement = touch(MouseWheelSource::Trackpad, TouchPhase::Move);
    assert_eq!(reader.frame(RIGHT, vec![start, movement]), 1);
}

#[test]
fn a_tiny_control_wheel_zooms_only_the_hovered_sheet() {
    let mut reader = Reader::new(800.);
    let zoom = Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., -0.0625),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        },
    };
    assert_eq!(reader.frame(RIGHT, vec![zoom]), 0);
    assert_eq!(reader.translation.page, 1);
    assert!(reader.translation.zoom < 0.82);
    assert_eq!(reader.pdf.zoom, 0.97);
}

#[test]
fn smooth_motion_pans_a_tall_sheet_then_a_fractional_stroke_turns_at_the_edge() {
    let mut reader = Reader::new(405.);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Point, -0.25)]),
        0
    );
    assert!(reader.translation.y_fraction > 0.);
    assert_eq!(reader.translation.page, 1);
    reader.translation.y_fraction = 1.;
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Point, -0.0625)]),
        0
    );
    assert_eq!(
        (reader.translation.page, reader.translation.y_fraction),
        (2, 0.)
    );
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Point, 0.125)]),
        0
    );
    let map = reader
        .translation
        .map([555.5, 405.], reflow::HEIGHT / reflow::WIDTH);
    assert_eq!(reader.translation.page, 1);
    assert!((map.origin[1] + map.size[1] - 405.).abs() < 0.01);
}

#[test]
fn smoothing_and_an_unphased_precision_tail_do_not_skip_fitted_pages() {
    let mut reader = Reader::new(800.);
    assert_eq!(
        reader.frame(LEFT, vec![wheel(MouseWheelUnit::Point, -42.)]),
        1
    );
    reader.layout.page = 2;
    reader.pdf.goto(2, 13);
    assert_eq!(reader.frame(LEFT, vec![]), 0);
    for y in [-16., -9., -2., -0.2] {
        assert_eq!(reader.frame(LEFT, vec![wheel(MouseWheelUnit::Point, y)]), 0);
    }
    for _ in 0..15 {
        assert_eq!(reader.frame(LEFT, vec![]), 0);
    }
    assert_eq!(
        reader.frame(LEFT, vec![wheel(MouseWheelUnit::Point, -0.25)]),
        1
    );
}

#[test]
fn no_turn_past_document_ends_or_on_a_zoom_or_an_outside_hit() {
    let mut reader = Reader::new(800.);
    assert_eq!(reader.frame(LEFT, vec![wheel(MouseWheelUnit::Line, 1.)]), 0);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, 1.)]),
        0
    );
    assert_eq!(
        reader.frame(pos2(580., 100.), vec![wheel(MouseWheelUnit::Line, -3.)]),
        0
    );
    assert_eq!(
        reader.frame(
            LEFT,
            vec![Event::Zoom(1.1), wheel(MouseWheelUnit::Line, -3.)]
        ),
        0
    );
    assert!(reader.pdf.zoom > 0.97);
    assert_eq!(reader.translation.zoom, 0.82);
    reader.layout.page = 13;
    reader.pdf.goto(13, 13);
    reader.translation.page = 2;
    reader.frame(LEFT, vec![]);
    assert_eq!(
        reader.frame(LEFT, vec![wheel(MouseWheelUnit::Line, -1.)]),
        0
    );
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, -1.)]),
        0
    );
    assert_eq!(reader.translation.page, 2);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, 1.)]),
        0
    );
    assert_eq!(reader.translation.page, 1);
    assert_eq!(
        reader.frame(RIGHT, vec![wheel(MouseWheelUnit::Line, 1.)]),
        -1
    );
}
