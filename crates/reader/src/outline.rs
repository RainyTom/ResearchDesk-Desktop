//! Native bookmark validation and layout-based fallback for papers without a usable outline.

use crate::{BlockKind, Line, PageLayout, intersects, layout};
use rd_core::Rect10000;
use std::collections::{HashMap, HashSet};

mod text;

// Match the native bookmark traversal limit. No page, paragraph or glyph buffer is retained.
const MAX_CHAPTERS: usize = 4096;

/// A one-based PDF destination. Level zero is a top-level section. Inferred headings own
/// their source line boxes (top-left coordinates in 0..10000); native bookmarks have none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    pub title: String,
    pub page: u32,
    pub level: u8,
    pub boxes: Vec<Rect10000>,
}

/// Keeps distinct, named destinations in PDF bookmark order; ignores invalid one-based pages.
/// An empty result means the reader can try layout detection instead of displaying page labels.
pub fn bookmarks(records: &[(String, u32)], pages: u32) -> Vec<Chapter> {
    let mut seen = HashSet::new();
    records
        .iter()
        .filter_map(|(title, page)| {
            let title = title.trim();
            if !(1..=pages).contains(page) {
                return None;
            }
            let level = text::bookmark_level(title)?;
            seen.insert((*page, title)).then(|| Chapter {
                title: text::normalized(title),
                page: *page,
                level,
                boxes: Vec::new(),
            })
        })
        .take(MAX_CHAPTERS)
        .collect()
}

/// Incremental fallback for one PDF. Retains at most 4096 short headings and their boxes.
#[derive(Default)]
pub struct Detector {
    chapters: Vec<Chapter>,
}

impl Detector {
    /// Borrows a single page in source reading order, without keeping its layout alive.
    pub fn push(&mut self, layout: &PageLayout) {
        if layout.page == 0 || self.chapters.len() >= MAX_CHAPTERS {
            return;
        }
        let Some(normal) = body_font(layout) else { return };
        let mut lines = rows(layout).peekable();
        while let Some(start) = lines.next() {
            if self.chapters.len() >= MAX_CHAPTERS {
                break;
            }
            let raw = start.line.text.trim();
            if start.first && let Some(label) = text::abstract_label(raw) {
                if text::usable(label) && start.visible(layout) {
                    self.chapters.push(Chapter {
                        title: text::normalized(label),
                        page: layout.page,
                        level: 0,
                        boxes: vec![label_box(start.line, label)],
                    });
                }
                continue;
            }
            if !text::usable(raw) {
                continue;
            }
            let prefix = text::numbered(raw);
            let split = prefix.is_some_and(|(_, body)| body.is_empty());
            let (row, body) = if split {
                let Some(&next) = lines.peek() else { continue };
                // A numbered list in a table can split into many ordinary text cells.
                let list_cell = start.kind == BlockKind::Protected && next.kind == BlockKind::Protected
                    && raw.ends_with('.') && !text::standard(next.line.text.trim())
                    && next.size() < normal * 1.15;
                if list_cell || !start.adjoins(next) || !start.visible(layout)
                {
                    continue;
                }
                (next, next.line.text.trim())
            } else {
                (start, prefix.map_or(raw, |(_, body)| body))
            };
            if !row.is_heading(body, prefix.is_some(), normal, layout.page) || !row.visible(layout) {
                continue;
            }

            let mut title = text::normalized(raw);
            let mut boxes = vec![start.line.bounds];
            if split {
                lines.next();
                title.push(' ');
                title.push_str(body);
                boxes.push(row.line.bounds);
            }
            if let Some(&next) = lines.peek()
                && row.wraps_to(next, body)
                && next.visible(layout)
            {
                layout::join_line(&mut title);
                title.push_str(next.line.text.trim());
                boxes.push(next.line.bounds);
                lines.next();
            }
            self.chapters.push(Chapter {
                title,
                page: layout.page,
                level: prefix.map_or(0, |(level, _)| level),
                boxes,
            });
        }
    }

    /// Consumes the candidates, excluding repeated running heads and duplicate destinations.
    /// Within a page, preserve the layout engine's column order rather than sorting by height.
    pub fn finish(mut self) -> Vec<Chapter> {
        self.chapters.sort_by_key(|c| c.page);
        let mut seen = HashMap::new();
        let mut omit = vec![false; self.chapters.len()];
        for (i, c) in self.chapters.iter().enumerate() {
            let [_, top, _, bottom] = c.boxes[0].0;
            let key = if top < 1350 || bottom > 9000 {
                // Folios may be part of the running title, on alternating ends of the line.
                (0, c.title.trim_matches(|ch: char| ch.is_ascii_digit() || ch.is_whitespace()))
            } else {
                (c.page, c.title.as_str())
            };
            let first = *seen.entry(key).or_insert(i);
            if first != i {
                omit[i] = true;
                if self.chapters[first].page != c.page {
                    omit[first] = true;
                }
            }
        }
        let mut omit = omit.into_iter();
        self.chapters.retain(|_| omit.next() == Some(false));
        // Figures spanning columns sometimes make the layout stream visit the
        // right column first. Put a numbered parent before its own children.
        for i in 1..self.chapters.len() {
            let entry = &self.chapters[i];
            if entry.level != 0 { continue; }
            let Some((number, _)) = entry.title.split_once(' ') else { continue };
            if !number.bytes().all(|b| b.is_ascii_digit()) { continue; }
            let first = self.chapters[..i].partition_point(|c| c.page < entry.page);
            if let Some(j) = self.chapters[first..i].iter().position(|c| c.level > 0
                && c.title.strip_prefix(number).is_some_and(|suffix| suffix.starts_with('.')))
            {
                self.chapters[first+j..=i].rotate_right(1);
            }
        }
        self.chapters
    }
}

#[derive(Clone, Copy)]
struct Row<'a> {
    line: &'a Line,
    kind: BlockKind,
    first: bool,
    last: bool,
}

fn rows(layout: &PageLayout) -> impl Iterator<Item = Row<'_>> {
    layout.blocks.iter()
        .filter(|b| matches!(b.kind, BlockKind::Body | BlockKind::Protected))
        .flat_map(|b| b.lines.iter().enumerate().map(move |(i, line)| Row {
            line,
            kind: b.kind,
            first: i == 0,
            last: i + 1 == b.lines.len(),
        }))
}

impl Row<'_> {
    fn size(self) -> f32 {
        // PDFium may insert a one-point space between a section number and its
        // small caps. That separator isn't a body glyph following a drop cap.
        self.line.glyphs.iter().find(|g| !g.ch.is_whitespace()).map_or(0., |g| g.size_pt)
    }

    fn visible(self, page: &PageLayout) -> bool {
        self.line.bounds.0[3] <= 9550
            && !page.obstacles.iter().any(|&r| intersects(r, self.line.bounds))
    }

    // A bare numeric cell is usually protected by the segmenter. Only join it to a title
    // immediately beside it on the same baseline, or directly below at the same indent.
    fn adjoins(self, next: Self) -> bool {
        let [l, t, r, b] = self.line.bounds.0;
        let [x, y, _, bottom] = next.line.bounds.0;
        let h = (b - t).max(bottom - y);
        (x >= r && x - r <= h.saturating_mul(7).clamp(450, 1000) && b.abs_diff(bottom) <= h / 2)
            || (y >= b && y - b <= h && x.abs_diff(l) <= h)
    }

    fn is_heading(self, body: &str, numbered: bool, normal: f32, page: u32) -> bool {
        if !text::usable(body) || !text::plausible(body) {
            return false;
        }
        if text::standard(body) {
            return true;
        }
        if !text::title_start(body) {
            return false;
        }
        let size = self.size();
        if size > 0.0 && size < normal * 0.85 {
            return false;
        }
        let prominent = normal > 0.0 && size >= normal * 1.15;
        if numbered {
            return self.first || prominent || text::capitals(body);
        }
        // Do not turn the article title, authors, figure labels or individual acronyms into
        // sections. Unnumbered, non-standard headings need separate typographic evidence.
        let top = self.line.bounds.0[1];
        self.kind == BlockKind::Body && self.first && self.last
            && (page != 1 || top > 2400)
            && (prominent
                || (top >= 1350 && body.len() >= 10 && body.contains(' ') && text::capitals(body)))
            && text::bookmark_level(body).is_some()
    }

    fn wraps_to(self, next: Self, body: &str) -> bool {
        let [l, t, _, b] = self.line.bounds.0;
        let [x, y, _, bottom] = next.line.bounds.0;
        let h = (b - t).max(bottom - y);
        if y < b || y - b > h || l.abs_diff(x) > h * 3 || !next.last
            || (self.size() - next.size()).abs() > self.size() * 0.1
        {
            return false;
        }
        let rest = next.line.text.trim();
        let broken_word = body.ends_with(['-', '\u{ad}']);
        // A short hanging continuation can be its own block and end with a period.
        let hanging = next.first && x > l + h && self.kind == BlockKind::Body
            && next.kind == BlockKind::Body && rest.starts_with(char::is_lowercase)
            && rest.split_whitespace().nth(4).is_none();
        let check = if hanging { rest.trim_end_matches('.') } else { rest };
        (broken_word || (body.chars().nth(22).is_some()
            && (!next.first || hanging || (text::capitals(body) && text::capitals(rest)))))
            && text::usable(rest) && text::plausible(check)
            && text::numbered(rest).is_none() && !text::standard(rest)
    }
}

// Count lines rather than blocks so a body paragraph outweighs a single large title. A
// fixed half-point histogram avoids allocating or sorting a font sample for each page.
fn body_font(layout: &PageLayout) -> Option<f32> {
    let mut counts = [0u32; 128];
    let mut mode = 0;
    let mut leaders = 0;
    for row in rows(layout) {
        let s = row.line.text.trim();
        if text::contents(s) {
            return None;
        }
        // Algorithm ranges (e.g. L … 0) in protected pseudocode aren't a contents page.
        if row.kind == BlockKind::Body && s.ends_with(|c: char| c.is_ascii_digit())
            && (s.contains("...") || s.contains(". . .") || s.contains('…'))
        {
            leaders += 1;
            if leaders > 1 {
                return None;
            }
        }
        if row.kind == BlockKind::Body {
            let bin = (row.size() * 2.0).round() as usize;
            if (1..counts.len()).contains(&bin) {
                counts[bin] += 1;
                if counts[bin] > counts[mode] {
                    mode = bin;
                }
            }
        }
    }
    Some(mode as f32 * 0.5)
}

// IEEE-style abstracts often start inline. Never highlight their first sentence as the title.
fn label_box(line: &Line, label: &str) -> Rect10000 {
    line.glyphs.iter().take(label.chars().count()).map(|g| g.bounds)
        .reduce(|Rect10000(a), Rect10000(b)| Rect10000([
            a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3]),
        ]))
        .unwrap_or(line.bounds)
}
