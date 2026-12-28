//! Interaction is in sheet points. Only a block ID or a crop can lead back to a PDF anchor.
use super::{
    Interaction, Pane, Tool,
    pagination::{Matches, Sources, figure_rect, line_rect},
};
use crate::flow::reader::Book;
use egui::{PointerButton, Pos2, Rect, Ui, pos2, vec2};
use rd_core::{AnnotationId, BlockId, Rect10000, RouteSnapshot, tr};
use rd_reader::{
    Anchor, Block, MarkStyle, PageLayout, SelectMode, Viewport,
    reflow::{Figure, HEIGHT, Sheet, Typeface, WIDTH, compose},
};
use std::{collections::HashMap, sync::Arc};

mod paint;

const ASPECT: f32 = HEIGHT / WIDTH;

pub(super) fn sheet_rect(pane: Rect, view: Viewport) -> Rect {
    let map = view.map([pane.width(), pane.height()], ASPECT);
    Rect::from_min_size(
        pane.min + vec2(map.origin[0], map.origin[1]),
        vec2(map.size[0], map.size[1]),
    )
}

pub(super) fn to_screen(page: Rect, points: Rect) -> Rect {
    let scale = page.width() / WIDTH;
    Rect::from_min_size(
        page.min + points.min.to_vec2() * scale,
        points.size() * scale,
    )
}

fn to_points(page: Rect, position: Pos2) -> Pos2 {
    let relative = (position - page.min) * (WIDTH / page.width());
    pos2(relative.x, relative.y)
}

/// Keep a visible selection still. For a long span reveal its start, not the whole column.
pub(super) fn reveal(view: &mut Viewport, area: [f32; 2], points: Rect) {
    let sheet = sheet_rect(
        Rect::from_min_size(Pos2::ZERO, vec2(area[0], area[1])),
        *view,
    );
    let target = to_screen(sheet, points);
    let delta = |lo: f32, hi: f32, extent: f32| {
        if lo >= 0. && hi <= extent {
            0.
        } else {
            (extent * 0.08).min((extent - (hi - lo)).max(0.)) - lo
        }
    };
    let dx = delta(target.left(), target.right(), area[0]);
    let dy = delta(target.top(), target.bottom(), area[1]);
    if dx != 0. || dy != 0. {
        view.pan([dx, dy], area, ASPECT);
    }
}

fn crop_point(image: &Figure, point: Pos2) -> [u16; 2] {
    let bounds = figure_rect(image);
    let pos = bounds.clamp(point) - bounds.min;
    let Rect10000([x0, y0, x1, y1]) = image.source;
    [
        x0 + (pos.x / image.width * f32::from(x1 - x0)).round() as u16,
        y0 + (pos.y / image.height * f32::from(y1 - y0)).round() as u16,
    ]
}

#[derive(Clone, Copy)]
pub(super) enum Piece {
    Line(usize),
    Image { index: usize, start: [u16; 2] },
}

pub(super) fn pick(sheet: &Sheet, at: Pos2) -> Option<Piece> {
    if let Some(index) = sheet.lines.iter().position(|l| line_rect(l).contains(at)) {
        return Some(Piece::Line(index));
    }
    let (index, image) = sheet
        .images
        .iter()
        .enumerate()
        .find(|(_, image)| figure_rect(image).contains(at))?;
    Some(Piece::Image {
        index,
        start: crop_point(image, at),
    })
}

impl Piece {
    fn block<'a>(self, sheet: &Sheet, layout: &'a PageLayout) -> Option<&'a Block> {
        match self {
            Self::Line(i) => layout.blocks.iter().find(|b| b.id == sheet.lines[i].block),
            Self::Image { start, .. } => layout.hit(start),
        }
    }

    pub fn anchor(self, sheet: &Sheet, layout: &PageLayout) -> Option<Anchor> {
        if let Some(block) = self.block(sheet, layout) {
            return Some(layout.paragraph(block));
        }
        if let Self::Image { index, .. } = self {
            return layout.at_boxes(vec![sheet.images[index].source]);
        }
        None
    }

    pub fn drag(self, sheet: &Sheet, layout: &PageLayout, at: Pos2) -> Option<Anchor> {
        match self {
            Self::Image { index, start } => {
                let end = crop_point(&sheet.images[index], at);
                layout.select(start, end, SelectMode::Region)
            }
            Self::Line(start) => {
                let Some(Self::Line(end)) = pick(sheet, at) else {
                    return self.anchor(sheet, layout);
                };
                // There is no lexical inverse from selected Chinese glyphs to PDF glyphs.
                // Keep full original paragraphs in reading order, even when dragging backwards.
                let mut selection = Self::Line(start.min(end)).anchor(sheet, layout)?;
                let mut previous = selection.block;
                for i in start.min(end) + 1..=start.max(end) {
                    let id = sheet.lines[i].block;
                    if previous == Some(id) {
                        continue;
                    }
                    let part = Self::Line(i).anchor(sheet, layout)?;
                    selection.excerpt.push('\n');
                    selection.excerpt.push_str(&part.excerpt);
                    selection.boxes.extend(part.boxes);
                    selection.needs_review |= part.needs_review;
                    previous = Some(id);
                }
                Some(selection)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SelectionOrigin {
    Session,
    Source,
    Translation,
}

#[derive(Default)]
pub(super) struct TranslationPages {
    sources: Sources,
    sheets: Vec<Sheet>,
    fonts: paint::LineFonts,
    reading: paint::ReadingCache,
    selected: Option<Anchor>,
    matches: Matches,
    reflowed: bool,
    pending_reveal: Option<[f32; 2]>,
    marks: HashMap<AnnotationId, (MarkStyle, Matches)>,
    drag: Option<Piece>,
}

/// Decide from the old viewport whether to follow the selection. Bounding the sheet first
/// can both hide a followed match and mistake a manually chosen continuation for one.
fn reflow_target(
    view: &mut Viewport,
    count: u32,
    previous: Option<u32>,
    current: Option<u32>,
) -> Option<u32> {
    let following = previous.is_none_or(|page| page == view.page);
    view.page = view.page.clamp(1, count);
    current.filter(|_| following)
}

impl TranslationPages {
    // Original-only mode can report partial cache coverage without typesetting any sheets.
    pub(super) fn coverage(
        &mut self,
        layout: &Arc<PageLayout>,
        book: &Book,
        route: Option<&RouteSnapshot>,
    ) -> super::Passages {
        if self.sources.update(layout, &book.cache, route, &book.terms) {
            self.sheets.clear();
        }
        self.sources.coverage
    }

    pub fn prepare(
        &mut self,
        layout: &Arc<PageLayout>,
        book: &mut Book,
        route: Option<&RouteSnapshot>,
        aspect: f32,
        face: &Typeface,
    ) {
        self.coverage(layout, book, route);
        if self.sheets.is_empty() {
            self.sheets = compose(layout, aspect, face, |b| {
                self.sources.translation(&book.cache, b.id)
            });
            self.fonts = paint::LineFonts::default();
            self.marks.clear();
            self.reflowed = true;
            self.drag = None;
        }
        // Annotation geometry is immutable. A sharing toggle keeps its ID and its location.
        for mark in &book.marks {
            if mark.anchor.page == layout.page && mark.anchor.sha == layout.sha {
                self.marks.entry(mark.id).or_insert_with(|| {
                    (
                        mark.style,
                        self.sources.locate(&book.cache, &self.sheets, &mark.anchor),
                    )
                });
            }
        }
    }

    pub fn sync_selection(
        &mut self,
        book: &mut Book,
        face: &Typeface,
        area: [f32; 2],
        origin: SelectionOrigin,
    ) {
        let changed = self.selected != book.session.selection;
        let previous = self.matches.first_sheet();
        let reflowed = std::mem::take(&mut self.reflowed);
        if changed || reflowed {
            if changed {
                self.selected.clone_from(&book.session.selection);
            }
            self.matches = self.selected.as_ref().map_or_else(Matches::default, |a| {
                self.sources.locate(&book.cache, &self.sheets, a)
            });
        }
        // Selecting opens the action strip on the following frame, shrinking the visible page.
        let resized = self.pending_reveal.take().is_some_and(|old| old != area);
        let view = &mut book.session.translation_view;
        let first = self.matches.first_sheet();
        let mut target = if reflowed || resized {
            reflow_target(view, self.sheets.len() as u32, previous, first)
        } else {
            None
        };
        if origin == SelectionOrigin::Translation {
            return;
        }
        if origin == SelectionOrigin::Source || changed {
            self.pending_reveal = first.map(|_| area);
            target = first;
        }
        if let Some(page) = target {
            self.show_match(view, page, area, face);
        }
    }

    fn show_match(&self, view: &mut Viewport, page: u32, area: [f32; 2], face: &Typeface) {
        if view.page != page {
            view.goto(page, self.sheets.len() as u32);
            view.x_fraction = 0.;
        }
        if let Some(points) = self
            .matches
            .focus(page, &self.sheets[page as usize - 1], face)
        {
            reveal(view, area, points);
        }
    }

    pub fn input(
        &mut self,
        ui: &Ui,
        pane: Pane,
        tool: Tool,
        layout: &PageLayout,
        book: &mut Book,
        action: &mut Interaction,
    ) -> (Option<BlockId>, bool) {
        let view = &mut book.session.translation_view;
        let (response, pan, turn) = pane.navigate(ui, layout, tool, view, ASPECT);
        if turn != 0 {
            action.request_turn(
                turn,
                layout.page,
                book.file.doc.pages,
                Some((&mut *view, self.sheets.len() as u32)),
            );
            self.drag = None;
        }
        let sheet = &self.sheets[view.page as usize - 1];
        let page = sheet_rect(pane.rect, *view);
        let piece = |pos| pick(sheet, to_points(page, pos));
        let hit = response.hover_pos().and_then(piece);
        let hover = hit.and_then(|h| h.block(sheet, layout)).map(|b| b.id);
        let mut picked = false;
        if pan {
            self.drag = None;
        } else if response.drag_started_by(PointerButton::Primary) {
            self.drag = ui.input(|i| i.pointer.press_origin()).and_then(piece);
        }
        if let Some(start) = self.drag
            && let Some(pos) = response.interact_pointer_pos()
        {
            let at = to_points(page, pane.rect.intersect(page).clamp(pos));
            let next = start.drag(sheet, layout, at);
            picked = next != book.session.selection;
            action.changed |= picked;
            book.session.selection = next;
        }
        if !response.dragged() {
            self.drag = None;
        }
        if !pan && (response.clicked() || response.double_clicked() || response.secondary_clicked())
        {
            action.click(
                &mut book.session,
                &response,
                hit.and_then(|h| h.anchor(sheet, layout)),
            );
            action.expand |=
                response.clicked() && hover.is_some_and(|id| self.sources.needs_review(id));
            picked = true;
        }
        if tool == Tool::Region && matches!(hit, Some(Piece::Line(_))) {
            response.on_hover_text(tr!(
                "Text selects original paragraphs. Draw on the PDF or a figure for a precise region.",
                "这里的文字对应原文整段。请在原页或图中框选精确区域。"
            ));
        }
        (hover, picked)
    }
}

#[cfg(test)]
mod reflow_tests {
    use super::*;

    #[test]
    fn reverse_wheel_lands_at_the_bottom_of_the_last_composed_sheet() {
        let mut view = Viewport {
            page: u32::MAX,
            zoom: 0.82,
            y_fraction: 1.,
            x_fraction: 0.,
        };
        assert_eq!(reflow_target(&mut view, 3, None, None), None);
        let map = view.map([555.5, 405.], ASPECT);
        assert_eq!(view.page, 3);
        assert!((map.origin[1] + map.size[1] - 405.).abs() < 0.01);
    }

    #[test]
    fn shorter_translation_follows_the_match_from_a_removed_sheet() {
        let mut view = Viewport {
            page: 3,
            ..Default::default()
        };
        assert_eq!(reflow_target(&mut view, 2, Some(3), Some(1)), Some(1));
    }

    #[test]
    fn a_manual_continuation_does_not_become_a_selection_jump_when_clamped() {
        let mut view = Viewport {
            page: 3,
            zoom: 2.,
            y_fraction: 0.3,
            ..Default::default()
        };
        // The new last sheet coincides with the previous match only after clamping.
        assert_eq!(reflow_target(&mut view, 2, Some(2), Some(1)), None);
        assert_eq!(view.page, 2);
        assert_eq!(view.y_fraction, 0.3);
        assert_eq!(view.zoom, 2.);
    }
}
