use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

/// Shared reading position. Scroll offsets are fractions of the full displayed page.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Viewport {
    pub page: u32,
    pub x_fraction: f32,
    pub y_fraction: f32,
    pub zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            page: 1,
            x_fraction: 0.0,
            y_fraction: 0.0,
            zoom: 1.0,
        }
    }
}

/// Transform from one pane's local logical pixels to canonical page coordinates.
#[derive(Clone, Copy, Debug)]
pub struct PageMap {
    pub size: [f32; 2],
    pub origin: [f32; 2],
}

impl PageMap {
    /// Is the edge exposed in the given content-motion direction (positive = down)?
    /// Compare in logical pixels: normalized offsets can round either side of a clamp.
    pub fn at_vertical_edge(self, height: f32, delta_y: f32) -> bool {
        const SLOP: f32 = 0.5;
        (delta_y > 0.0 && self.origin[1] >= -SLOP)
            || (delta_y < 0.0 && self.origin[1] + self.size[1] <= height + SLOP)
    }

    /// Logical pixels relative to the pane, not the whole window.
    pub fn screen_point(self, [x, y]: [u16; 2]) -> [f32; 2] {
        [
            self.origin[0] + f32::from(x) * self.size[0] / 10_000.0,
            self.origin[1] + f32::from(y) * self.size[1] / 10_000.0,
        ]
    }

    /// Rejects hits in the gutter and off the page.
    pub fn page_point(self, [x, y]: [f32; 2]) -> Option<[u16; 2]> {
        let f = [
            (x - self.origin[0]) / self.size[0],
            (y - self.origin[1]) / self.size[1],
        ];
        f.iter()
            .all(|a| (0.0..=1.0).contains(a))
            .then(|| f.map(|a| (a * 10_000.0).round() as u16))
    }
}

impl Viewport {
    /// Resets vertical scroll on a one-based page change, keeping zoom and horizontal position.
    pub fn goto(&mut self, page: u32, count: u32) {
        self.page = page.clamp(1, count.max(1));
        self.y_fraction = 0.0;
    }

    /// Places a normalized source rectangle just below the top margin.
    pub fn reveal(&mut self, [x, y, ..]: [u16; 4]) {
        self.x_fraction = (f32::from(x) / 10_000.0 - 0.06).max(0.0);
        self.y_fraction = (f32::from(y) / 10_000.0 - 0.09).max(0.0);
    }

    /// Creates the identical transform for either pane, given page height divided by width.
    pub fn map(&self, area: [f32; 2], aspect: f32) -> PageMap {
        let width = area[0].max(1.0) * self.zoom.clamp(0.4, 10.0);
        let size = [width, width * aspect];
        let offsets = [self.x_fraction, self.y_fraction];
        let origin = std::array::from_fn(|i| {
            let slack = area[i] - size[i];
            if slack >= 0.0 {
                slack * 0.5
            } else {
                (-size[i] * offsets[i]).clamp(slack, 0.0)
            }
        });
        PageMap { size, origin }
    }

    /// Drags the paper by a logical pixel delta. Returns whether any motion was possible.
    pub fn pan(&mut self, delta: [f32; 2], area: [f32; 2], aspect: f32) -> bool {
        let map = self.map(area, aspect);
        self.position(
            [map.origin[0] + delta[0], map.origin[1] + delta[1]],
            map.size,
            area,
        );
        self.map(area, aspect).origin != map.origin
    }

    /// Zooms around a pane-local anchor without accumulating normalized rounding error.
    pub fn zoom_at(&mut self, zoom: f32, anchor: [f32; 2], area: [f32; 2], aspect: f32) {
        let old = self.map(area, aspect);
        self.zoom = zoom.clamp(0.4, 10.0);
        let size = self.map(area, aspect).size;
        self.position(
            std::array::from_fn(|i| {
                anchor[i] - (anchor[i] - old.origin[i]) * size[i] / old.size[i]
            }),
            size,
            area,
        );
    }

    fn position(&mut self, origin: [f32; 2], size: [f32; 2], area: [f32; 2]) {
        let offset =
            |i: usize| (-origin[i] / size[i]).clamp(0.0, (1.0 - area[i] / size[i]).max(0.0));
        self.x_fraction = offset(0);
        self.y_fraction = offset(1);
    }
}

/// Line previews borrow the entire accessible translation for the expansion popover.
pub struct Preview<'a> {
    pub visible: Vec<&'a str>,
    pub overflow: bool,
    pub full: &'a str,
}

/// Fits grapheme-safe slices into nonuniform safe widths measured by the actual painter.
pub fn fit_lines<'a>(
    full: &'a str,
    widths: &[f32],
    mut measure: impl FnMut(&str) -> f32,
) -> Preview<'a> {
    let mut rest = full;
    let mut visible = Vec::with_capacity(widths.len());
    let mut ends = Vec::new();
    for &width in widths {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let line = rest.split(['\r', '\n']).next().unwrap_or_default();
        ends.clear();
        ends.push(0);
        for (n, unit) in line.grapheme_indices(true) {
            let end = n + unit.len();
            ends.push(end);
            if ends.len().is_power_of_two() && measure(&line[..end]) > width {
                break;
            }
        }
        let idx = ends.partition_point(|&end| end == 0 || measure(&line[..end]) <= width);
        let end = ends[idx - 1];
        visible.push(&line[..end]);
        rest = &rest[end..];
    }
    Preview {
        visible,
        overflow: !rest.trim().is_empty(),
        full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_edge_depends_on_vertical_space_not_motion_or_offset_equality() {
        let area = [557.25, 480.5];
        let mut view = Viewport {
            zoom: 1.75,
            ..Default::default()
        };
        let top = view.map(area, 1.4);
        assert!(top.at_vertical_edge(area[1], 0.01));
        assert!(!top.at_vertical_edge(area[1], -0.01));
        view.pan([-30., -120.], area, 1.4);
        let middle = view.map(area, 1.4);
        assert!(!middle.at_vertical_edge(area[1], -0.000001));
        assert!(!middle.at_vertical_edge(area[1], 0.000001));
        view.pan([0., -10_000.], area, 1.4);
        view.y_fraction = view.y_fraction.next_down();
        let bottom = view.map(area, 1.4);
        assert!(bottom.at_vertical_edge(area[1], -0.01));
        assert!(!bottom.at_vertical_edge(area[1], 0.));
        assert!(!bottom.at_vertical_edge(area[1], 0.01));
    }
}
