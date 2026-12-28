//! The canvas owns one source page. Its translated sheets depend on content, never on zoom.
use egui::{Rect, pos2, vec2};
use rd_core::{BlockId, Rect10000, RouteSnapshot, TaskId};
use rd_reader::{
    Anchor, Glossary, PageLayout, TargetLanguage, Translation, TranslationCache,
    align::{line_ranges, record_ranges},
    intersects,
    reflow::{Figure, Sheet, TextLine, Typeface},
};
use std::{collections::HashMap, ops::Range, sync::Arc};

#[derive(PartialEq)]
struct Record {
    id: TaskId,
    complete: bool,
}

/// Keep identities, not a second copy of every translation or a strong reference to the
/// append-only book cache (which would force a deep copy on the next result).
#[derive(Default)]
pub(super) struct Sources {
    layout: Option<Arc<PageLayout>>,
    route: Option<RouteSnapshot>,
    terms: Glossary,
    pub(super) language: TargetLanguage,
    pub(super) coverage: super::Passages,
    seen: usize,
    last: Option<TaskId>,
    current: HashMap<BlockId, Record>,
}

impl Sources {
    /// True iff the page must be composed again. Results for other pages arrive out of order.
    pub fn update(
        &mut self,
        layout: &Arc<PageLayout>,
        cache: &TranslationCache,
        route: Option<&RouteSnapshot>,
        terms: &Glossary,
    ) -> bool {
        let same = self.layout.as_ref().is_some_and(|old| Arc::ptr_eq(old, layout))
            && self.language == cache.language()
            && self.route.as_ref() == route
            && &self.terms == terms;
        let rows = cache.history();
        let previous = self.seen;
        let appended = rows.get(..previous).is_some_and(|prefix| {
            prefix.last().map(|r| r.id) == self.last
        });
        self.seen = rows.len();
        self.last = rows.last().map(|r| r.id);
        if same && appended && !rows[previous..].iter().any(|r| r.page == layout.page) {
            return false;
        }
        let mut current = HashMap::new();
        let mut coverage = super::Passages::default();
        for block in layout.blocks.iter().filter(|b| b.translatable()) {
            coverage.total += 1;
            if let Some(route) = route
                && let Some(record) = cache.current(block, route, terms)
                && record.page == layout.page
            {
                let complete = record.complete();
                coverage.record(complete);
                current.insert(block.id, Record { id: record.id, complete });
            }
        }
        if same && current == self.current {
            return false;
        }
        self.layout = Some(Arc::clone(layout));
        self.route = route.cloned();
        self.language = cache.language();
        self.terms.clone_from(terms);
        self.current = current;
        self.coverage = coverage;
        true
    }

    fn record<'a>(&self, cache: &'a TranslationCache, block: BlockId) -> Option<&'a Translation> {
        let record = self.current.get(&block).filter(|r| r.complete)?;
        cache.versions(block).find(|r| r.id == record.id)
    }

    pub fn translation<'a>(&self, cache: &'a TranslationCache, block: BlockId) -> Option<&'a str> {
        self.record(cache, block).map(|r| r.text.as_str())
    }

    pub fn needs_review(&self, block: BlockId) -> bool {
        self.current.get(&block).is_some_and(|r| !r.complete)
    }

    pub fn locate(&self, cache: &TranslationCache, sheets: &[Sheet], anchor: &Anchor) -> Matches {
        let mut found = Matches::default();
        let Some(layout) = &self.layout else { return found };
        if layout.page != anchor.page || layout.sha != anchor.sha {
            return found;
        }
        // A drag can touch several blocks. The anchor's block alone is only the press origin.
        let mut ranges = HashMap::new();
        for block in &layout.blocks {
            if let Some(record) = self.record(cache, block.id)
                && block.lines.iter().any(|l| anchor.boxes.iter().any(|&b| intersects(b, l.bounds)))
            {
                let spans = record_ranges(block, record, anchor);
                if !spans.is_empty() {
                    ranges.insert(block.id, spans);
                }
            }
        }
        for (index, sheet) in sheets.iter().enumerate() {
            if sheet.source_page != anchor.page {
                continue;
            }
            let page = index as u32 + 1;
            for (line, row) in sheet.lines.iter().enumerate() {
                if row.translated && let Some(spans) = ranges.get(&row.block) {
                    for bytes in line_ranges(row, spans) {
                        found.lines.push(Fragment { sheet: page, line, bytes });
                    }
                }
            }
            // Only an actual bitmap crop shares source geometry. Text never uses this transform.
            for figure in &sheet.images {
                let crop = figure_rect(figure);
                let Rect10000([left, top, right, bottom]) = figure.source;
                let point = |x: u16, y: u16| pos2(
                    crop.left() + f32::from(x - left) * crop.width() / f32::from(right - left),
                    crop.top() + f32::from(y - top) * crop.height() / f32::from(bottom - top),
                );
                for &bounds in &anchor.boxes {
                    if intersects(figure.source, bounds) {
                        let [x0, y0, x1, y1] = bounds.0;
                        let rect = Rect::from_min_max(
                            point(x0.max(left), y0.max(top)), point(x1.min(right), y1.min(bottom)),
                        );
                        found.crops.push(Crop { sheet: page, rect });
                    }
                }
            }
        }
        found
    }
}

pub(super) fn figure_rect(image: &Figure) -> Rect {
    Rect::from_min_size(pos2(image.x, image.y), vec2(image.width, image.height))
}

pub(super) fn line_rect(line: &TextLine) -> Rect {
    Rect::from_min_size(pos2(line.x, line.y), vec2(line.width, line.size))
}

pub(super) struct Fragment {
    pub sheet: u32,
    pub line: usize,
    pub bytes: Range<usize>,
}

pub(super) struct Crop {
    pub sheet: u32,
    pub rect: Rect,
}

#[derive(Default)]
pub(super) struct Matches {
    pub lines: Vec<Fragment>,
    pub crops: Vec<Crop>,
}

impl Matches {
    pub fn first_sheet(&self) -> Option<u32> {
        self.lines.first().map(|s| s.sheet).or_else(|| self.crops.first().map(|s| s.sheet))
    }

    pub fn on_line(&self, page: u32, line: usize) -> impl Iterator<Item = &Fragment> {
        let start = self.lines.partition_point(|s| (s.sheet, s.line) < (page, line));
        self.lines[start..].iter().take_while(move |s| (s.sheet, s.line) == (page, line))
    }

    /// In a zoomed right column the sentence start, not the start of its line, must be visible.
    pub fn focus(&self, page: u32, sheet: &Sheet, face: &Typeface) -> Option<Rect> {
        if let Some(span) = self.lines.iter().find(|s| s.sheet == page) {
            let line = &sheet.lines[span.line];
            let advance = |s: &str| s.chars().map(|c| face.advance(c, line.size)).sum::<f32>();
            let x = line.x + advance(&line.text[..span.bytes.start]);
            let width = advance(&line.text[span.bytes.clone()]);
            Some(Rect::from_min_size(pos2(x, line.y), vec2(width, line.size)))
        } else {
            self.crops.iter().find(|c| c.sheet == page).map(|c| c.rect)
        }
    }
}
