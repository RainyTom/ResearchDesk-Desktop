//! Reconstruct reading runs for quotations, without changing segmentation or translation IDs.
use super::captions::caption_label;
use crate::{layout::body_size, BlockKind, Line, PageLayout};

struct Row<'a> {
    order: usize,
    block: usize,
    kind: BlockKind,
    line: &'a Line,
    size: f32,
}

struct Run<'a> {
    last: Row<'a>,
    caption: bool,
    lines: Vec<&'a Line>,
}

impl Run<'_> {
    fn joins(&self, row: &Row<'_>) -> bool {
        let last = &self.last;
        if row.order <= last.order { return false; }
        let [l, t, r, b] = last.line.bounds.0;
        let [x, y, u, v] = row.line.bounds.0;
        let h = (b - t).max(v - y);
        // Never stitch across a column break or join two parts of one table row.
        if y <= t || v <= b || y.saturating_sub(b) > h.min(145) || r <= x || u <= l { return false; }
        if last.block == row.block && !self.caption { return true; }
        if last.size <= 0. || row.size <= 0. || last.size.max(row.size) > last.size.min(row.size) * 1.12 {
            return false;
        }
        let aligned = l.abs_diff(x) <= h.saturating_mul(2).max(100);
        if self.caption {
            let centered = (l + r).abs_diff(x + u) <= 2 * h + 120;
            // A centered table number may be much narrower than its following caption.
            let standalone = caption_label(&last.line.text).is_some_and(|label| {
                last.line.text.trim().trim_end_matches(['.', ':', '：', '。']).trim_end() == label
            });
            return (aligned || centered) && (standalone || r - l >= 950)
                && row.line.text.chars().filter(|ch| ch.is_alphabetic()).nth(3).is_some()
                && (u - x >= 480 || row.line.text.ends_with(['.', '。']));
        }
        // Protected fragments are frequently numeric cells, labels and formula tokens.
        // They do not become prose simply because they are vertically aligned.
        if last.kind != BlockKind::Body || row.kind != BlockKind::Body || !aligned || r - l < 1050 {
            return false;
        }
        !last.line.text.trim_end().ends_with(['.', '?', '!', ':', '。', '？', '！', '：'])
            && !row.line.text.trim_start().starts_with('[')
    }
}

/// Columns may alternate in a PDF's physical row order. Preserve the native order within
/// every run so `PageLayout::at_boxes` reopens exactly the same string on the original page.
pub fn evidence_lines(page: &PageLayout) -> Vec<Vec<&Line>> {
    let mut rows = Vec::new();
    for (block, item) in page.blocks.iter().enumerate() {
        if !matches!(item.kind, BlockKind::Body | BlockKind::Protected) { continue; }
        for line in &item.lines {
            if line.glyphs.is_empty() { continue; }
            rows.push(Row { order: rows.len(), block, line, kind: item.kind, size: body_size(line) });
        }
    }
    rows.sort_by_key(|r| r.line.bounds.0[1]);
    let mut runs: Vec<Run<'_>> = Vec::new();
    let mut active = Vec::<usize>::new();
    for row in rows {
        let y = row.line.bounds.0[1];
        active.retain(|&i| runs[i].last.line.bounds.0[3].saturating_add(145) >= y);
        let caption = caption_label(&row.line.text).is_some();
        if !caption {
            let mut possible = active.iter().copied().filter(|&i| runs[i].joins(&row));
            if let Some(i) = possible.next() && possible.next().is_none() {
                runs[i].lines.push(row.line);
                runs[i].last = row;
                continue;
            }
        }
        active.push(runs.len());
        runs.push(Run { lines: vec![row.line], last: row, caption });
    }
    runs.into_iter().map(|run| run.lines).collect()
}
