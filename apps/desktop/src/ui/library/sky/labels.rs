//! Screen-space collisions only. Reuse the grid while panning; text never obscures another node.
use egui::{vec2, Pos2, Rect, Vec2};

const CELL: f32 = 48.;
const END: usize = usize::MAX;

#[derive(Default)]
pub(super) struct Labels {
    area: Option<Rect>,
    cols: usize,
    heads: Vec<usize>,
    rects: Vec<Rect>,
    chain: Vec<(usize, usize)>,
}

impl Labels {
    #[cfg(test)]
    fn new(area: Rect) -> Self {
        let mut labels = Self::default();
        labels.reset(area);
        labels
    }
    pub(super) fn reset(&mut self, area: Rect) {
        self.area = Some(area);
        self.cols = (area.width() / CELL).ceil().max(1.) as usize;
        self.heads.clear();
        self.heads.resize(
            self.cols * (area.height() / CELL).ceil().max(1.) as usize,
            END,
        );
        self.rects.clear();
        self.chain.clear();
    }

    fn cells(&self, rect: Rect) -> impl Iterator<Item = usize> + use<> {
        let area = self.area.unwrap();
        let cols = self.cols;
        let rows = self.heads.len() / cols;
        let min = (rect.min - area.min) / CELL;
        let max = (rect.max - area.min) / CELL;
        let xs = min.x as usize..(max.x.ceil() as usize).min(cols);
        let ys = min.y as usize..(max.y.ceil() as usize).min(rows);
        ys.flat_map(move |y| xs.clone().map(move |x| y * cols + x))
    }

    pub(super) fn block(&mut self, rect: Rect) {
        let rect = rect.expand(1.);
        if !self.area.unwrap().intersects(rect) {
            return;
        }
        let entry = self.rects.len();
        self.rects.push(rect);
        for cell in self.cells(rect) {
            self.chain.push((entry, self.heads[cell]));
            self.heads[cell] = self.chain.len() - 1;
        }
    }
    fn occupied(&self, rect: Rect) -> bool {
        self.cells(rect).any(|cell| {
            let mut next = self.heads[cell];
            while next != END {
                let (entry, prev) = self.chain[next];
                if self.rects[entry].intersects(rect) {
                    return true;
                }
                next = prev;
            }
            false
        })
    }
    pub(super) fn place(&mut self, center: Pos2, radius: f32, text: Vec2) -> Option<Rect> {
        let offset = text * 0.5 + Vec2::splat(radius + 2.);
        for delta in [
            vec2(0., offset.y),
            vec2(0., -offset.y),
            vec2(-offset.x, 0.),
            vec2(offset.x, 0.),
        ] {
            let candidate = Rect::from_center_size(center + delta, text);
            if self.area.unwrap().contains_rect(candidate) && !self.occupied(candidate) {
                self.block(candidate);
                return Some(candidate);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_at_viewport_edges() {
        let mut labels = Labels::new(Rect::from_min_max(
            Pos2::new(0.0, 0.0),
            Pos2::new(100.0, 100.0),
        ));
        // Below would leave the bottom edge, so the label goes above the node.
        assert_eq!(
            labels.place(Pos2::new(50.0, 96.0), 2.0, Vec2::new(20.0, 10.0)),
            Some(Rect::from_min_max(
                Pos2::new(40.0, 82.0),
                Pos2::new(60.0, 92.0)
            ))
        );
        // Below/above would leave the right edge, so the label goes to the left side.
        assert_eq!(
            labels.place(Pos2::new(96.0, 50.0), 2.0, Vec2::new(20.0, 10.0)),
            Some(Rect::from_min_max(
                Pos2::new(72.0, 45.0),
                Pos2::new(92.0, 55.0)
            ))
        );
    }

    #[test]
    fn blocked_below_falls_back_above() {
        let mut labels = Labels::new(Rect::from_min_max(
            Pos2::new(0.0, 0.0),
            Pos2::new(200.0, 100.0),
        ));
        // Fully offscreen blocks are clipped away and must not allocate blockers.
        labels.block(Rect::from_min_max(
            Pos2::new(-40.0, -40.0),
            Pos2::new(-10.0, -10.0),
        ));
        // Neighboring node disk overlapping the below-node slot.
        labels.block(Rect::from_min_max(
            Pos2::new(95.0, 58.0),
            Pos2::new(105.0, 68.0),
        ));
        assert_eq!(
            labels.place(Pos2::new(100.0, 50.0), 5.0, Vec2::new(20.0, 10.0)),
            Some(Rect::from_min_max(
                Pos2::new(90.0, 33.0),
                Pos2::new(110.0, 43.0)
            ))
        );
    }
}
