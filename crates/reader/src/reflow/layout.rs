//! Pagination is shared by the reader and PDF export. No raster or font I/O here.

use super::{Figure, Sheet, TextLine, Typeface, HEIGHT, WIDTH};
use crate::{Block, PageLayout};
use rd_core::Rect10000;
use source::{Content, Item};

mod captions;
mod reading;
mod source;
mod wrap;

pub use captions::{caption_label, caption_regions};
pub use reading::evidence_lines;

#[cfg(test)]
mod tests;

const MARGIN: f32 = 40.0;
const GUTTER: f32 = 21.0;
const ACROSS: f32 = WIDTH - 2.0 * MARGIN;
const COLUMN: f32 = (ACROSS - GUTTER) / 2.0;
const BOTTOM: f32 = HEIGHT - MARGIN;
const BODY: f32 = 11.0;
const HEADING: f32 = 13.5;
const TITLE: f32 = 18.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Across,
    Left,
    Right,
}

impl Lane {
    fn width(self) -> f32 {
        if self == Self::Across {
            ACROSS
        } else {
            COLUMN
        }
    }

    fn x(self) -> f32 {
        if self == Self::Right {
            MARGIN + COLUMN + GUTTER
        } else {
            MARGIN
        }
    }
}

/// Typesets one source page into one or more sheets in reading order, in points.
/// `aspect` is the source height divided by its width. The callback borrows completed
/// translations only; each line owns its displayed slice and retains the block's byte offsets.
pub fn compose<'a>(
    page: &PageLayout,
    aspect: f32,
    font: &Typeface,
    translated: impl Fn(&Block) -> Option<&'a str>,
) -> Vec<Sheet> {
    paginate(page, aspect, |c, size| font.advance(c, size), translated)
}

fn paginate<'a>(
    page: &PageLayout,
    aspect: f32,
    advance: impl Fn(char, f32) -> f32,
    translated: impl Fn(&Block) -> Option<&'a str>,
) -> Vec<Sheet> {
    let (columns, items, footer) = source::order(page);
    let mut flow = Flow {
        current: Sheet {
            source_page: page.page,
            columns,
            lines: Vec::new(),
            images: Vec::new(),
        },
        finished: Vec::new(),
        lane: Lane::Across,
        y: MARGIN,
        band_top: MARGIN,
        left_end: MARGIN,
    };
    let place = |flow: &mut Flow, item: &Item<'_>| match item.content {
        Content::Image => flow.image(item.bounds, aspect),
        Content::Text(block, size) => {
            let target = translated(block).filter(|text| !text.trim().is_empty());
            flow.paragraph(block, target, size, &advance);
        }
    };

    // A spanning object closes both columns. Within each band, keep the source column
    // boundary when it fits, but let a long left column flow through the right and on.
    let mut rest = items.as_slice();
    while !rest.is_empty() {
        let n = rest
            .iter()
            .position(|i| i.lane == Lane::Across)
            .unwrap_or(rest.len());
        let (band, tail) = rest.split_at(n);
        if !band.is_empty() {
            let start_sheet = flow.finished.len();
            flow.lane = Lane::Left;
            flow.band_top = flow.y;
            for item in band.iter().filter(|i| i.lane == Lane::Left) {
                place(&mut flow, item);
            }
            if flow.lane == Lane::Left && flow.finished.len() == start_sheet {
                flow.move_right();
            }
            for item in band.iter().filter(|i| i.lane == Lane::Right) {
                place(&mut flow, item);
            }
            if flow.lane == Lane::Right {
                flow.y = flow.y.max(flow.left_end);
            }
            flow.lane = Lane::Across;
        }
        let Some((span, next)) = tail.split_first() else {
            break;
        };
        place(&mut flow, span);
        rest = next;
    }
    if let Some(source) = footer {
        let [l, t, r, b] = source.0;
        let width = f32::from(r - l) * WIDTH / 10_000.;
        let height = (f32::from(b - t) * aspect * WIDTH / 10_000.).min(MARGIN * 0.5);
        flow.current.images.push(Figure {
            source,
            x: (WIDTH - width) * 0.5,
            y: BOTTOM + (MARGIN - height) * 0.5,
            width,
            height,
        });
    }
    flow.finished.push(flow.current);
    flow.finished
}

struct Flow {
    current: Sheet,
    finished: Vec<Sheet>,
    lane: Lane,
    y: f32,
    band_top: f32,
    left_end: f32,
}

impl Flow {
    fn move_right(&mut self) {
        self.left_end = self.y;
        self.lane = Lane::Right;
        self.y = self.band_top;
    }

    // Only this operation moves to the next column or sheet. A figure is indivisible;
    // text calls this once per measured line, never once for the entire paragraph.
    fn reserve(&mut self, height: f32) -> (f32, f32) {
        if self.y + height > BOTTOM {
            if self.lane == Lane::Left && self.band_top + height <= BOTTOM {
                self.move_right();
            } else {
                let next = Sheet {
                    source_page: self.current.source_page,
                    columns: self.current.columns,
                    lines: Vec::new(),
                    images: Vec::new(),
                };
                self.finished
                    .push(std::mem::replace(&mut self.current, next));
                if self.lane != Lane::Across {
                    self.lane = Lane::Left;
                }
                self.band_top = MARGIN;
                self.y = MARGIN;
            }
        }
        let origin = (self.lane.x(), self.y);
        self.y += height;
        origin
    }

    fn paragraph(
        &mut self,
        block: &Block,
        target: Option<&str>,
        size: f32,
        advance: &impl Fn(char, f32) -> f32,
    ) {
        let text = target.unwrap_or(&block.text);
        let width = self.lane.width();
        let leading = size * 1.5;
        wrap::lines(text, size, width, advance, |range, measured| {
            if range.is_empty() {
                // An explicit blank line adds space, but cannot create an empty last sheet.
                self.y += leading;
                return;
            }
            let (mut x, y) = self.reserve(leading);
            if size == TITLE {
                x += (width - measured.min(width)) / 2.0;
            }
            // Only a single, indivisible grapheme can exceed a whole column.
            let size = if measured > width {
                size * width / measured
            } else {
                size
            };
            self.current.lines.push(TextLine {
                block: block.id,
                text: text[range.clone()].into(),
                range,
                x,
                y,
                size,
                width: measured.min(width),
                translated: target.is_some(),
            });
        });
        self.y += if size == TITLE { 9.0 } else { 4.0 };
    }

    fn image(&mut self, source: Rect10000, aspect: f32) {
        let [l, t, r, b] = source.0;
        let w = f32::from(r - l);
        let h = f32::from(b - t) * aspect;
        // Cap both dimensions with one scale; never enlarge an equation to page width.
        let available = self.lane.width();
        let scale = (WIDTH / 10_000.0)
            .min(available / w)
            .min((BOTTOM - MARGIN) / h);
        // Avoid a rounding-only page break for an exactly page-height crop.
        let width = (w * scale).min(available);
        let height = (h * scale).min(BOTTOM - MARGIN);
        let (x, y) = self.reserve(height);
        self.current.images.push(Figure {
            source,
            x: x + (available - width) / 2.0,
            y,
            width,
            height,
        });
        self.y += 7.0;
    }
}
