//! Smooth deltas pan within a page. Only a new vertical wheel movement may turn one.
use egui::{Event, Id, InputState, MouseWheelSource, MouseWheelUnit, TouchPhase, Ui, Vec2};
use rd_reader::Viewport;

// Windows supplies neither a reliable touch phase nor a device for precision scrolling.
// Use egui's wheel-action gap for unphased motion, not a cooldown on mouse notches.
const GESTURE_GAP: f64 = 0.150;

#[derive(Clone, Copy, Default)]
struct TurnLatch {
    direction: i32,
    last_move: f64,
}

#[derive(Default)]
struct Stroke {
    y: f32,
    restart: bool,
    momentum: bool,
}

impl Stroke {
    fn read(input: &InputState) -> Self {
        let mut stroke = Self::default();
        for event in &input.events {
            let Event::MouseWheel {
                unit,
                delta,
                phase,
                source,
                modifiers,
            } = event
            else {
                continue;
            };
            if *phase == TouchPhase::Start && *source != MouseWheelSource::Momentum {
                stroke.restart = true;
            }
            if *phase != TouchPhase::Move
                || delta.y == 0.
                || delta.y.abs() < delta.x.abs()
                || modifiers.command
                || modifiers.ctrl
                || modifiers.shift
            {
                continue;
            }
            // Use the last real direction even when egui is smoothing the opposite one.
            stroke.y = delta.y;
            stroke.momentum = *source == MouseWheelSource::Momentum;
            // Precision wheels can report fractional lines even at high velocity.
            stroke.restart |= *source == MouseWheelSource::Wheel
                || (*source == MouseWheelSource::Unknown
                    && (*unit == MouseWheelUnit::Page
                        || (*unit == MouseWheelUnit::Line && delta.y.fract() == 0.)));
        }
        stroke
    }
}

pub(super) fn scroll(
    ui: &Ui,
    id: Id,
    view: &mut Viewport,
    area: [f32; 2],
    aspect: f32,
    dragging: bool,
) -> i32 {
    let (delta, time, stroke) = ui.input(|i| (i.smooth_scroll_delta(), i.time, Stroke::read(i)));
    if delta == Vec2::ZERO && !stroke.restart {
        return 0;
    }
    let turn = ui.data_mut(|data| {
        let latch = data.get_temp_mut_or_default::<TurnLatch>(id);
        let direction = if stroke.y < 0. { 1 } else { -1 };
        if stroke.restart
            || (stroke.y != 0.
                && !stroke.momentum
                && (direction != latch.direction || time - latch.last_move > GESTURE_GAP))
        {
            latch.direction = 0;
        }
        if stroke.y != 0. {
            latch.last_move = time;
        }
        if latch.direction != 0 && delta.y != 0. {
            // Do not drag the newly displayed page away from its landing edge.
            return Some(0);
        }
        if !dragging
            && !stroke.momentum
            && stroke.y != 0.
            && delta.y != 0.
            && view.map(area, aspect).at_vertical_edge(area[1], stroke.y)
        {
            latch.direction = direction;
            return Some(direction);
        }
        None
    });
    if let Some(turn) = turn {
        return turn;
    }
    if delta != Vec2::ZERO {
        view.pan([delta.x, delta.y], area, aspect);
    }
    0
}
