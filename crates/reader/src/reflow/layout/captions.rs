use super::{source, Content, PageLayout, Rect10000};
use crate::intersects;
use regex::Regex;
use std::sync::LazyLock;

/// Returns the original numbered caption prefix, not a prose mention such as “Figure 2 shows…”.
pub fn caption_label(text: &str) -> Option<&str> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^((?:figure|fig\.?|table|tab\.?|图|表)\s*(?:[A-Z]?[0-9]+(?:[.-][0-9]+)*|[IVXLCDM]+))\s*(?:[:：。．—]|\.(?:\s|$)|$)").unwrap()
    });
    Some(LABEL.captures(text.trim())?.get(1)?.as_str())
}

/// Pairs native caption lead lines with unambiguous original-page crops in 0..10000 coordinates.
/// These are visual navigation hints only; the cited text and its boxes are never expanded.
pub fn caption_regions(page: &PageLayout) -> Vec<(Rect10000, Rect10000)> {
    let captions: Vec<_> = super::evidence_lines(page)
        .into_iter()
        .filter_map(|lines| {
            let first = lines.first()?;
            let label = caption_label(&first.text)?;
            let table = label.starts_with(['T', 't', '表']);
            let bounds = lines.iter().map(|l| l.bounds).reduce(source::union)?;
            Some((first.bounds, bounds, table))
        })
        .collect();
    if captions.is_empty() {
        return Vec::new();
    }
    // A publisher may enclose both columns in one Form XObject. The reflow crop
    // then contains the captions themselves; the individual native frames do not.
    let (_, items, _) = source::order(page);
    let grouped = items
        .iter()
        .filter(|i| matches!(i.content, Content::Image))
        .map(|i| i.bounds);
    let mut edges = Vec::new();
    for image in page.obstacles.iter().copied().chain(grouped) {
        let [l, t, r, b] = image.0;
        if r - l < 900
            || b - t < 220
            || captions.iter().any(|&(_, area, _)| intersects(area, image))
        {
            continue;
        }
        for &(lead, caption, table) in &captions {
            if !adjacent(page, image, caption) {
                continue;
            }
            let graphic = page.obstacles.iter().any(|&o| {
                let [x, y, u, v] = o.0;
                contains(image, o) && u - x >= 800 && v - y >= 200
            });
            if !graphic && !(table && has_cells(page, image)) {
                continue;
            }
            // Nested drawings in the same frame are a single candidate. Distinct
            // panels on opposite sides of one label must remain ambiguous.
            if edges
                .iter()
                .any(|&(line, area)| line == lead && contains(area, image))
            {
                continue;
            }
            edges.retain(|&(line, area)| line != lead || !contains(image, area));
            edges.push((lead, image));
        }
    }
    // Neither a caption between two images nor two captions beside a single image prove a pair.
    edges
        .iter()
        .copied()
        .filter(|&(line, image)| {
            edges
                .iter()
                .filter(|&&(a, b)| a == line || b == image)
                .count()
                == 1
        })
        .collect()
}

fn contains(Rect10000([l, t, r, b]): Rect10000, Rect10000([x, y, u, v]): Rect10000) -> bool {
    l <= x && t <= y && r >= u && b >= v
}

fn adjacent(page: &PageLayout, image: Rect10000, caption: Rect10000) -> bool {
    let [l, t, r, b] = image.0;
    let [x, y, u, v] = caption.0;
    let (top, bottom) = if b <= y {
        (b, y)
    } else if v <= t {
        (v, t)
    } else {
        return false;
    };
    let overlap = r.min(u).saturating_sub(l.max(x));
    if bottom - top > 300
        || 3 * overlap < 2 * (r - l).min(u - x)
        || ((l + r).abs_diff(x + u) > 1000 && l.abs_diff(x) > 250)
    {
        return false;
    }
    let gap = Rect10000([l.max(x), top, r.min(u), bottom]);
    top == bottom
        || !page
            .blocks
            .iter()
            .flat_map(|block| &block.lines)
            .any(|line| intersects(line.bounds, gap))
}

// A protected equation alone is not an unframed table. Require two separate rows with cells.
fn has_cells(page: &PageLayout, image: Rect10000) -> bool {
    let mut cells: Vec<_> = page
        .blocks
        .iter()
        .filter(|block| block.kind == crate::BlockKind::Protected)
        .flat_map(|block| &block.lines)
        .filter(|line| !line.glyphs.is_empty() && intersects(line.bounds, image))
        .map(|line| line.bounds.0)
        .collect();
    cells.sort_unstable_by_key(|b| (b[3], b[0]));
    let mut rows = 0;
    let mut cells = cells.as_slice();
    while let Some(first) = cells.first() {
        let n = cells.partition_point(|b| b[3] - first[3] <= 45);
        if cells[1..n]
            .iter()
            .any(|b| b[0] >= first[2] || b[2] <= first[0])
        {
            rows += 1;
            if rows == 2 {
                return true;
            }
        }
        cells = &cells[n..];
    }
    false
}
