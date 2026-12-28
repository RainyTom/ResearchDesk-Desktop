use super::{BODY, Block, HEADING, HEIGHT, Lane, PageLayout, Rect10000, TITLE};
use crate::BlockKind;

#[derive(Clone, Copy)]
pub(super) enum Content<'a> {
    Text(&'a Block, f32),
    Image,
}

pub(super) struct Item<'a> {
    pub bounds: Rect10000,
    pub lane: Lane,
    pub content: Content<'a>,
}

pub(super) fn union(Rect10000(a): Rect10000, Rect10000(b): Rect10000) -> Rect10000 {
    Rect10000([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

fn lane(Rect10000([l, _, r, _]): Rect10000, cut: Option<u16>) -> Lane {
    // Ragged line endings can bias the estimated strip toward one side. A small
    // overhang is not a spanning object; a centered object still crosses the strip.
    let overhang = ((r - l) / 8).min(350);
    match cut {
        Some(x) if r <= x + overhang => Lane::Left,
        Some(x) if l + overhang >= x => Lane::Right,
        _ => Lane::Across,
    }
}

// The vertical bins tolerate asynchronous baselines, but distinguish different page regions.
fn bands(top: u16, bottom: u16) -> u128 {
    (1u128 << ((bottom + 40) / 100 + 1)) - (1u128 << (top.saturating_sub(40) / 100))
}

fn side(l: u16, r: u16, cut: u16) -> Option<(usize, u16)> {
    if r + 50 <= cut {
        Some((0, cut - r))
    } else if l >= cut + 50 {
        Some((1, l - cut))
    } else {
        None
    }
}

// In staggered columns, prose on each side can face a figure instead of other prose.
// Require both pairings. Neither a spanning illustration nor two panels of one image
// constitute independent evidence for a gutter.
fn staggered(cut: u16, prose: [u128; 2], ink: &[Ink], clearance: &mut u16) -> u32 {
    let mut pictures = [0u128; 2];
    let mut spanning = 0u128;
    for piece in ink {
        let [l, t, r, b] = piece.bounds.0;
        if r - l < 1600 || b - t < 300 {
            continue;
        }
        let rows = bands(t, b);
        if let Some((i, gap)) = side(l, r, cut)
            && r - l <= 5500
        {
            pictures[i] |= rows;
            if rows & prose[1 - i] != 0 {
                *clearance = (*clearance).min(gap);
            }
        } else {
            spanning |= rows;
        }
    }
    let left = prose[0] & pictures[1] & !(pictures[0] | spanning);
    let right = prose[1] & pictures[0] & !(pictures[1] | spanning);
    if left == 0 || right == 0 {
        0
    } else {
        (left | right).count_ones()
    }
}

fn gutter(text: &[Item<'_>], ink: &[Ink]) -> Option<u16> {
    if text.len() < 2 {
        return None;
    }
    let mut best = (0, 0, 0, 0);
    let mut result = None;
    for cut in (2500..=7500u16).step_by(50) {
        let mut occupied = [0u128; 2];
        let mut crossing = 0u128;
        let mut rows = [0usize; 2];
        let mut widest = [0u16; 2];
        let mut clearance = 10000;
        for item in text {
            let Content::Text(block, _) = item.content else { continue };
            let [l, t, r, b] = item.bounds.0;
            let vertical = bands(t, b);
            let Some((side, gap)) = side(l, r, cut) else {
                crossing |= vertical;
                continue;
            };
            occupied[side] |= vertical;
            rows[side] += block.lines.len();
            widest[side] = widest[side].max(r - l);
            clearance = clearance.min(gap);
        }
        if (0..2).any(|i| rows[i] < 2 && widest[i] < 1100) {
            continue;
        }
        let mut overlap = (occupied[0] & occupied[1]).count_ones();
        if overlap == 0 {
            overlap = staggered(cut, occupied, ink, &mut clearance);
            if overlap == 0 {
                continue;
            }
        }
        // A lone, narrow pair (e.g. authors) does not outweigh a solid text column.
        let support = rows[0].min(rows[1]);
        if support == 1 && widest[0] + widest[1] < 5000 && crossing.count_ones() > 3 * overlap {
            continue;
        }
        let score = (overlap, support, clearance, 5000 - cut.abs_diff(5000));
        if score > best {
            best = score;
            result = Some(cut);
        }
    }
    result
}

fn source_size(block: &Block) -> f32 {
    let Some(line) = block.lines.first() else { return BODY };
    if line.glyphs.first().is_some_and(|g| g.size_pt > 0.0) {
        return crate::layout::body_size(line);
    }
    // A transcribed region can be a paragraph-sized box, not a font measurement.
    let height = line.bounds.0[3] - line.bounds.0[1];
    if block.kind == BlockKind::Body && height <= 320 {
        f32::from(height) * HEIGHT / 10_000.0
    } else {
        BODY
    }
}

/// An isolated printed page number is not a table cell. Keep its source pixels for linking,
/// but exclude it from the column vote and the sequence of body figures.
fn folio(page: &PageLayout) -> Option<&Block> {
    let candidate = page.blocks.iter().find(|b| {
        if b.kind != BlockKind::Protected || b.lines.len() != 1 { return false; }
        let [l, t, r, bottom] = b.lines[0].bounds.0;
        let text = b.text.trim();
        t >= 9000 && bottom - t < 200 && r - l < 600
            && !text.is_empty() && text.len() <= 5 && text.bytes().all(|c| c.is_ascii_digit())
    })?;
    let top = candidate.lines[0].bounds.0[1];
    if page.obstacles.iter().any(|r| r.0[3] >= top - 100) {
        return None;
    }
    let mut neighbors = page.blocks.iter().filter(|b| {
        b.id != candidate.id && b.lines.iter().any(|line| line.bounds.0[3] >= top - 100)
    });
    if let Some(b) = neighbors.next()
        && (b.kind != BlockKind::Body || b.lines.len() != 1
            || b.lines[0].bounds.0[1].abs_diff(top) > 90 || neighbors.next().is_some())
    {
        return None;
    }
    Some(candidate)
}

pub(super) fn order(page: &PageLayout) -> (u8, Vec<Item<'_>>, Option<Rect10000>) {
    let footer = folio(page);
    let mut items = Vec::with_capacity(page.blocks.len());
    // Keep a running head and its page number as one spanning strip. Neither should
    // participate in the body-column vote or displace the paper's actual title.
    let header = match page.blocks.as_slice() {
        [left, right, ..] if [left, right].iter().all(|b| {
            b.kind == BlockKind::Protected && b.lines.len() == 1 && b.lines[0].bounds.0[3] <= 700
        }) && [left, right].iter().any(|b| b.text.trim().parse::<u16>().is_ok())
            && left.lines[0].bounds.0[1].abs_diff(right.lines[0].bounds.0[1]) < 65 =>
        {
            Some(union(left.lines[0].bounds, right.lines[0].bounds))
        }
        _ => None,
    };
    let mut sizes = Vec::new();
    let mut ink: Vec<_> = page.obstacles.iter().map(|&bounds| Ink {
        bounds,
        kind: InkKind::Graphic,
    }).collect();
    for block in page.blocks.iter().skip(if header.is_some() { 2 } else { 0 }) {
        if footer.is_some_and(|b| b.id == block.id) { continue; }
        let bounds = block.lines.iter().map(|l| l.bounds).reduce(union);
        if let Some(bounds) = bounds
            && matches!(block.kind, BlockKind::Protected | BlockKind::Original)
        {
            let kind = if block.kind == BlockKind::Protected {
                InkKind::Cell
            } else {
                InkKind::Graphic
            };
            ink.push(Ink { bounds, kind });
            continue;
        }
        if block.text.trim().is_empty() {
            continue;
        }
        let size = source_size(block);
        sizes.push(size);
        items.push(Item {
            bounds: bounds.unwrap_or(Rect10000([0, 0, 10000, 10000])),
            lane: Lane::Across,
            content: Content::Text(block, size),
        });
    }
    let cut = gutter(&items, &ink);
    if !sizes.is_empty() {
        let mid = (sizes.len() - 1) / 2;
        let normal = *sizes.select_nth_unstable_by(mid, f32::total_cmp).1;
        let first = items.iter().min_by_key(|i| i.bounds.0[1]).unwrap().bounds.0;
        let isolated = items.iter().filter(|i| i.bounds.0[1] < first[3]).count() == 1;
        for item in &mut items {
            let [l, top, r, _] = item.bounds.0;
            item.lane = lane(item.bounds, cut);
            let Content::Text(block, size) = &mut item.content else { continue };
            let short = block.kind == BlockKind::Body && block.lines.len() <= 3
                && block.text.chars().nth(160).is_none();
            let prominent = *size >= normal * 1.17;
            let centered = l.abs_diff(10000 - r) < 1200;
            let broad_title = item.lane == Lane::Across
                && (prominent || (cut.is_some() && centered && !block.text.ends_with(['.', '。'])));
            let title = top == first[1] && top < 2600
                && (broad_title || (isolated && *size >= normal * 1.4));
            *size = if short && title {
                item.lane = Lane::Across;
                TITLE
            } else if short && prominent {
                HEADING
            } else {
                BODY
            };
        }
    }
    // Sorting by source height exposes spanning separators. Within each resulting band
    // the paginator consumes the left stream, then the right, even for staggered rows.
    pictures(ink, cut, &mut items);
    if let Some(bounds) = header {
        items.push(Item { bounds, lane: Lane::Across, content: Content::Image });
    }
    items.sort_by_key(|item| (item.bounds.0[1], item.bounds.0[0]));
    (if cut.is_some() { 2 } else { 1 }, items, footer.map(|b| b.lines[0].bounds))
}

// A table border, its paths and its protected text can all be separate PDF objects.
// Keep one crop for the connected ink, and retain row geometry for unframed cells.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InkKind {
    Graphic,
    Cell,
    Group,
}

struct Ink {
    bounds: Rect10000,
    kind: InkKind,
}

const ROW_GAP: u16 = 110;

impl Ink {
    fn joins(&self, other: &Self, cut: Option<u16>) -> bool {
        let [l, t, r, b] = self.bounds.0;
        let [x, y, u, v] = other.bounds.0;
        let dx = l.max(x).saturating_sub(r.min(u));
        let dy = t.max(y).saturating_sub(b.min(v));
        if dx <= 45 && dy <= 35 {
            return true;
        }
        if self.kind == InkKind::Graphic || other.kind == InkKind::Graphic {
            return false;
        }
        // Isolated formulas in opposite columns need not be related. A run of
        // aligned cells can itself be a spanning table even without a frame.
        let same_row = b.abs_diff(v) <= 45 && dy == 0;
        let table = self.kind == InkKind::Group || other.kind == InkKind::Group;
        (dx == 0 && dy <= ROW_GAP)
            || (same_row && (table || lane(self.bounds, cut) == lane(other.bounds, cut) || dx <= 700))
    }
}

// Index actual source lines, not a paragraph's surrounding whitespace. The running
// maximum bottom edge lets each candidate crop skip all earlier, disjoint lines.
fn prose_index(items: &[Item<'_>]) -> Vec<(Rect10000, u16)> {
    let mut lines = Vec::new();
    for item in items {
        if let Content::Text(block, _) = item.content {
            lines.extend(block.lines.iter().map(|line| (line.bounds, 0)));
        }
    }
    lines.sort_unstable_by_key(|(bounds, _)| bounds.0[1]);
    let mut bottom = 0;
    for (rect, end) in &mut lines {
        bottom = bottom.max(rect.0[3]);
        *end = bottom;
    }
    lines
}

fn captures_prose(bounds: Rect10000, lines: &[(Rect10000, u16)]) -> bool {
    let first = lines.partition_point(|(_, end)| *end <= bounds.0[1]);
    lines[first..]
        .iter()
        .take_while(|(rect, _)| rect.0[1] < bounds.0[3])
        .any(|(rect, _)| crate::intersects(*rect, bounds))
}

fn pictures(mut ink: Vec<Ink>, cut: Option<u16>, items: &mut Vec<Item<'_>>) {
    let mut prose = None;
    let mut active = Vec::<Ink>::new();
    let picture = |ink: Ink| Item {
        bounds: ink.bounds,
        lane: lane(ink.bounds, cut),
        content: Content::Image,
    };
    ink.sort_unstable_by_key(|i| (i.bounds.0[1], i.bounds.0[0]));
    for mut piece in ink {
        let top = piece.bounds.0[1];
        let mut index = 0;
        while index < active.len() {
            let region = &active[index];
            if region.bounds.0[3] + ROW_GAP < top {
                items.push(picture(active.swap_remove(index)));
            } else if region.joins(&piece, cut) {
                let merged = union(piece.bounds, region.bounds);
                // A frame may already contain labels. Only expansion can pick up new
                // text, e.g. the paragraph above an equation beside a multi-row table.
                if merged != piece.bounds && merged != region.bounds {
                    let lines = prose.get_or_insert_with(|| prose_index(items));
                    if captures_prose(merged, lines) {
                        index += 1;
                        continue;
                    }
                }
                let region = active.swap_remove(index);
                piece.bounds = merged;
                piece.kind = match (piece.kind, region.kind) {
                    (InkKind::Graphic, _) | (_, InkKind::Graphic) => InkKind::Graphic,
                    _ => InkKind::Group,
                };
                // A connecting stroke can join multiple formerly separate paths.
                index = 0;
            } else {
                index += 1;
            }
        }
        active.push(piece);
    }
    items.extend(active.into_iter().map(picture));
}
