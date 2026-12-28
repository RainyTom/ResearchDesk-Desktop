use super::{
    Passages,
    discussions::{GUTTER, PageLinks, Turns},
};
use crate::flow::reader::{BASE_WIDTH, Book, Mode, Raster, Session, TILE_SIZE, Tile, typeface};
use egui::{
    Align2, Color32, CursorIcon, FontId, Painter, PointerButton, Pos2, Rect, Response, Sense,
    StrokeKind, Ui, pos2, vec2,
};
use rd_core::{BlockId, Rect10000, RouteSnapshot, tr};
use rd_reader::{Anchor, MarkStyle, PageLayout, PageMap, SelectMode, Viewport, intersects};
use std::sync::Arc;

mod pagination;
#[cfg(test)]
mod tests;
mod translated;
mod wheel;
#[cfg(test)]
mod wheel_tests;

use translated::{SelectionOrigin, TranslationPages};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub(super) enum Tool {
    #[default]
    Text,
    Region,
    Pan,
}

#[derive(Default)]
pub(super) struct Interaction {
    pub promote: Option<BlockId>,
    pub detail: Option<Tile>,
    pub expand: bool,
    pub changed: bool,
    pub turn: i32,
    pub discussions: Vec<rd_core::TaskId>,
}

impl Interaction {
    // A translated continuation belongs to the current PDF page. Only a source
    // transition leaves this canvas and asks the reader to load another page.
    fn request_turn(
        &mut self,
        step: i32,
        page: u32,
        pages: u32,
        sheets: Option<(&mut Viewport, u32)>,
    ) {
        if let Some((view, count)) = sheets {
            let next = view.page.saturating_add_signed(step);
            if (1..=count).contains(&next) {
                view.page = next;
                view.y_fraction = if step > 0 { 0. } else { 1. };
                view.x_fraction = 0.;
                return;
            }
        }
        if (1..=pages).contains(&page.saturating_add_signed(step)) {
            self.turn = step;
        }
    }

    fn click(&mut self, session: &mut Session, response: &Response, anchor: Option<Anchor>) {
        self.expand = response.secondary_clicked() && anchor.is_some();
        if response.double_clicked() {
            self.promote = anchor.as_ref().and_then(|a| a.block);
        }
        self.changed |= session.selection != anchor;
        session.selection = anchor;
    }
}

#[derive(Clone, Copy)]
struct Pane {
    rect: Rect,
    translated: bool,
}

impl Pane {
    fn header(self) -> Rect {
        Rect::from_min_max(self.rect.min - vec2(0., 34.), self.rect.right_top())
    }

    fn area(self) -> [f32; 2] {
        [self.rect.width(), self.rect.height()]
    }

    fn interact(self, ui: &Ui, layout: &PageLayout) -> Response {
        ui.interact(
            self.rect,
            ui.make_persistent_id(("reader-surface", layout.sha, layout.page, self.translated)),
            Sense::click_and_drag(),
        )
    }

    // The two sides share gestures but never share a transform or a scroll position.
    fn navigate(
        self,
        ui: &Ui,
        layout: &PageLayout,
        tool: Tool,
        view: &mut Viewport,
        aspect: f32,
    ) -> (Response, bool, i32) {
        let response = self.interact(ui, layout);
        let panning = tool == Tool::Pan
            || ui.input(|i| i.key_down(egui::Key::Space))
            || response.dragged_by(PointerButton::Middle);
        let mut turn = 0;
        if let Some(pos) = response.hover_pos() {
            let zoom = ui.input(|i| i.zoom_delta());
            if zoom != 1. {
                let at = pos - self.rect.min;
                view.zoom_at(view.zoom * zoom, [at.x, at.y], self.area(), aspect);
            } else {
                // Unlike the hit target, the gesture survives replacement of this page.
                let id = ui.make_persistent_id(("reader-wheel", layout.sha, self.translated));
                turn = wheel::scroll(ui, id, view, self.area(), aspect, response.dragged());
            }
            ui.ctx().set_cursor_icon(if panning {
                CursorIcon::Grab
            } else if tool == Tool::Region {
                CursorIcon::Crosshair
            } else {
                CursorIcon::Text
            });
        }
        if panning && response.dragged() {
            let drag = response.drag_delta();
            view.pan([drag.x, drag.y], self.area(), aspect);
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        (response, panning, turn)
    }

    fn page_point(self, map: PageMap, pos: Pos2) -> Option<[u16; 2]> {
        let local = pos - self.rect.min;
        map.page_point([local.x, local.y])
    }

    fn page(self, map: PageMap) -> Rect {
        Rect::from_min_size(
            self.rect.min + vec2(map.origin[0], map.origin[1]),
            vec2(map.size[0], map.size[1]),
        )
    }
}

pub(super) fn project(page: Rect, Rect10000([l, t, r, b]): Rect10000) -> Rect {
    let point = |x: u16, y: u16| {
        pos2(
            page.left() + f32::from(x) * page.width() / 10_000.0,
            page.top() + f32::from(y) * page.height() / 10_000.0,
        )
    };
    Rect::from_min_max(point(l, t), point(r, b))
}

fn ink(style: MarkStyle) -> Color32 {
    match style {
        MarkStyle::Highlight => Color32::from_rgba_unmultiplied(255, 216, 22, 85),
        MarkStyle::Note => Color32::from_rgba_unmultiplied(245, 156, 42, 70),
        MarkStyle::Underline => Color32::from_rgb(212, 117, 23),
    }
}

fn selection_color() -> Color32 {
    Color32::from_rgba_unmultiplied(32, 118, 227, 68)
}

fn hover_color() -> Color32 {
    Color32::from_rgba_unmultiplied(48, 143, 229, 34)
}

fn mark_rect(p: &Painter, r: Rect, style: MarkStyle, color: Color32, first: bool) {
    if !r.intersects(p.clip_rect()) {
        return;
    }
    if style == MarkStyle::Underline {
        p.line_segment([r.left_bottom(), r.right_bottom()], (1.6, color));
    } else {
        p.rect_filled(r, 0.5, color);
    }
    if first && style == MarkStyle::Note {
        p.circle_filled(r.left_top(), 3.5, Color32::from_rgb(218, 135, 21));
    }
}

fn paint_boxes(p: &Painter, page: Rect, boxes: &[Rect10000], style: MarkStyle, color: Color32) {
    for (i, &b) in boxes.iter().enumerate() {
        mark_rect(p, project(page, b), style, color, i == 0);
    }
}

fn region(p: &Painter, page: Rect, anchor: &Anchor) {
    paint_boxes(
        p,
        page,
        &anchor.boxes,
        MarkStyle::Highlight,
        selection_color(),
    );
    if let [r] = &anchor.boxes[..] {
        p.rect_stroke(
            project(page, *r),
            1.0,
            (1.5, Color32::from_rgb(25, 104, 204)),
            StrokeKind::Inside,
        );
    }
}

fn shadow(p: &Painter, page: Rect) {
    p.rect_filled(
        page.translate(vec2(1.5, 2.5)),
        1.,
        Color32::from_black_alpha(34),
    );
}

pub(super) struct Canvas {
    pub layout: Arc<PageLayout>,
    pub links: PageLinks,
    base: Raster,
    tiles: Vec<Raster>,
    waiting: Option<Tile>,
    failed: Option<Tile>,
    drag: Option<([u16; 2], SelectMode)>,
    translated: TranslationPages,
    pub area: [f32; 2],
}

impl Canvas {
    pub fn new(base: Raster, layout: Arc<PageLayout>) -> Self {
        Self {
            links: PageLinks::new(Arc::clone(&layout)),
            layout,
            base,
            tiles: vec![],
            waiting: None,
            failed: None,
            drag: None,
            translated: TranslationPages::default(),
            area: [1.0, 1.0],
        }
    }

    pub fn aspect(&self) -> f32 {
        self.base.full[1] as f32 / self.base.full[0] as f32
    }

    pub(super) fn coverage(&mut self, book: &Book, route: Option<&RouteSnapshot>) -> Passages {
        self.translated.coverage(&self.layout, book, route)
    }

    pub fn accept_tile(&mut self, tile: Tile, image: Option<Raster>) {
        if self.waiting == Some(tile) {
            self.waiting = None;
            if let Some(raster) = image {
                self.tiles.push(raster);
            } else {
                self.failed = Some(tile);
            }
        }
    }

    fn request_detail(&mut self, map: PageMap, dpi: f32) -> Option<Tile> {
        let width = ((map.size[0] * dpi / 128.0).ceil() as u32)
            .saturating_mul(128)
            .min(32_768);
        if width <= BASE_WIDTH {
            self.tiles.clear();
            return None;
        }
        let scale = width as f32 / map.size[0];
        let mut first = [0; 2];
        let mut last = [0; 2];
        for i in 0..2 {
            first[i] = ((-map.origin[i] * scale).max(0.0) as u32) / TILE_SIZE;
            last[i] = (((self.area[i] - map.origin[i]).min(map.size[i]) * scale).ceil() as u32)
                .div_ceil(TILE_SIZE);
        }
        self.tiles.retain(|r| {
            r.tile.width == width
                && (first[0]..last[0]).contains(&(r.tile.x / TILE_SIZE))
                && (first[1]..last[1]).contains(&(r.tile.y / TILE_SIZE))
        });
        if self.waiting.is_some() || self.tiles.len() >= 32 {
            return None;
        }
        for y in first[1]..last[1] {
            for x in first[0]..last[0] {
                let tile = Tile {
                    page: self.layout.page,
                    width,
                    x: x * TILE_SIZE,
                    y: y * TILE_SIZE,
                };
                if self.failed != Some(tile) && !self.tiles.iter().any(|r| r.tile == tile) {
                    self.waiting = Some(tile);
                    return Some(tile);
                }
            }
        }
        None
    }

    fn background(&self, p: &Painter, page: Rect) {
        shadow(p, page);
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        p.image(self.base.texture.id(), page, uv, Color32::WHITE);
        for tile in &self.tiles {
            let point = |x: u32, y: u32| {
                page.min
                    + vec2(
                        x as f32 / tile.full[0] as f32 * page.width(),
                        y as f32 / tile.full[1] as f32 * page.height(),
                    )
            };
            let (x, y) = (tile.tile.x, tile.tile.y);
            let rect = Rect::from_min_max(point(x, y), point(x + tile.size[0], y + tile.size[1]));
            p.image(tile.texture.id(), rect, uv, Color32::WHITE);
        }
    }

    fn original_input(
        &mut self,
        ui: &Ui,
        pane: Pane,
        book: &mut Book,
        tool: Tool,
        action: &mut Interaction,
    ) -> (Option<BlockId>, bool) {
        let session = &mut book.session;
        let (response, pan, turn) =
            pane.navigate(ui, &self.layout, tool, &mut session.view, self.aspect());
        if turn != 0 {
            action.request_turn(turn, self.layout.page, book.file.doc.pages, None);
        }
        let map = session.view.map(self.area, self.aspect());
        let hit = response
            .hover_pos()
            .and_then(|pos| pane.page_point(map, pos))
            .and_then(|point| self.layout.hit(point));
        let mut follow = false;
        if pan {
            self.drag = None;
        } else if response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            && let Some(start) = pane.page_point(map, origin)
        {
            let precision = if tool == Tool::Region {
                SelectMode::Region
            } else {
                SelectMode::Text
            };
            self.drag = Some((start, precision));
        }
        if let Some((start, precision)) = self.drag
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(end) = pane.page_point(map, pane.rect.intersect(pane.page(map)).clamp(pos))
        {
            let next = self.layout.select(start, end, precision);
            follow = next != session.selection;
            action.changed |= follow;
            session.selection = next;
        }
        if !response.dragged() {
            self.drag = None;
        }
        if !pan && (response.clicked() || response.double_clicked() || response.secondary_clicked())
        {
            action.click(
                session,
                &response,
                hit.map(|block| self.layout.paragraph(block)),
            );
            follow = true;
        }
        (hit.map(|b| b.id), follow)
    }

    fn original(&self, ui: &Ui, pane: Pane, book: &Book, hover: Option<BlockId>) {
        let header = pane.header();
        let p = ui.painter().with_clip_rect(header);
        let label = if header.width() < 220. {
            "PDF"
        } else {
            tr!("Original  /  PDF", "原文  /  PDF")
        };
        p.text(
            header.left_center(),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.),
            ui.visuals().text_color(),
        );
        p.text(
            header.right_center(),
            Align2::RIGHT_CENTER,
            format!("{} / {}", self.layout.page, book.file.doc.pages),
            FontId::proportional(12.),
            ui.visuals().weak_text_color(),
        );

        let painter = ui.painter().with_clip_rect(pane.rect);
        let page = pane.page(book.session.view.map(self.area, self.aspect()));
        self.background(&painter, page);
        for mark in &book.marks {
            if mark.anchor.page == self.layout.page && mark.anchor.sha == self.layout.sha {
                paint_boxes(
                    &painter,
                    page,
                    &mark.anchor.boxes,
                    mark.style,
                    ink(mark.style),
                );
            }
        }
        if let Some(id) = hover
            && let Some(block) = self.layout.blocks.iter().find(|b| b.id == id)
        {
            for line in &block.lines {
                painter.rect_filled(project(page, line.bounds), 1., hover_color());
            }
        }
        if let Some(a) = &book.session.selection
            && a.page == self.layout.page
            && a.sha == self.layout.sha
        {
            region(&painter, page, a);
            let slot = ui.make_persistent_id("last-source-locator");
            let anchor_key = egui::Id::unique((
                a.sha,
                a.page,
                a.boxes.first(),
                a.boxes.last(),
                a.boxes.len(),
            ));
            let now = ui.input(|i| i.time);
            let start = ui.data_mut(|d| {
                let prev = d.get_temp::<(egui::Id, f64)>(slot);
                match prev {
                    Some((k, t)) if k == anchor_key => t,
                    _ => {
                        d.insert_temp(slot, (anchor_key, now));
                        now
                    }
                }
            });
            if ui.style().animation_time > 0.0 && !ui.input(|i| i.pointer.is_decidedly_dragging()) {
                let elapsed = now - start;
                if (0.0..1.2).contains(&elapsed) {
                    ui.ctx().request_repaint();
                    let ease = 1.0 - (1.0 - (elapsed / 1.2).clamp(0.0, 1.0)).powi(3);
                    let c =
                        Color32::from_rgba_unmultiplied(25, 104, 204, ((1.0 - ease) * 70.0) as u8);
                    for &b in &a.boxes {
                        let r = project(page, b);
                        painter.rect_filled(r, 0.5, c);
                        painter.rect_stroke(
                            r,
                            1.5,
                            (1.5 + 2.5 * ease as f32, c),
                            StrokeKind::Inside,
                        );
                    }
                }
            }
        } else if book.session.selection.is_none() {
            let slot = ui.make_persistent_id("last-source-locator");
            ui.data_mut(|d| d.remove::<(egui::Id, f64)>(slot));
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        book: &mut Book,
        tool: Tool,
        route: Option<&RouteSnapshot>,
        turns: &Turns,
    ) -> Interaction {
        let mut action = Interaction::default();
        let (response, p) = ui.allocate_painter(
            ui.available_size_before_wrap().max(vec2(4., 48.)),
            Sense::hover(),
        );
        let rect = response.rect;
        let bg = if ui.visuals().dark_mode {
            Color32::from_gray(40)
        } else {
            Color32::from_gray(232)
        };
        p.rect_filled(rect, 2., bg);
        let mode = book.session.mode;
        let sides = if mode == Mode::Duet { 2. } else { 1. };
        // The discussion gutter never intersects the PDF's click-and-drag surface.
        self.links.refresh(turns);
        let gutter = if mode != Mode::Translation && self.links.visible() {
            GUTTER
        } else {
            0.
        };
        let width = ((rect.width() - gutter - 10. * (sides + 1.)) / sides).max(1.);
        let height = (rect.height() - 43.).max(1.);
        self.area = [width, height];
        let pane = |translated| Pane {
            rect: Rect::from_min_size(
                pos2(
                    if translated {
                        rect.right() - 10. - width
                    } else {
                        rect.left() + 10. + gutter
                    },
                    rect.top() + 34.,
                ),
                vec2(width, height),
            ),
            translated,
        };
        let original = (mode != Mode::Translation).then(|| pane(false));
        let target = (mode != Mode::Original).then(|| pane(true));
        let before = (book.session.view, book.session.translation_view);
        let (mut hover, follow) = if let Some(source) = original {
            self.original_input(ui, source, book, tool, &mut action)
        } else {
            self.drag = None;
            (None, false)
        };
        let face = target.and_then(|_| typeface());
        if let (Some(target), Some(face)) = (target, face) {
            let aspect = self.aspect();
            self.translated
                .prepare(&self.layout, book, route, aspect, face);
            let origin = if follow {
                SelectionOrigin::Source
            } else {
                SelectionOrigin::Session
            };
            self.translated
                .sync_selection(book, face, self.area, origin);
            let (hit, picked) =
                self.translated
                    .input(ui, target, tool, &self.layout, book, &mut action);
            hover = hit.or(hover);
            if picked {
                self.translated
                    .sync_selection(book, face, self.area, SelectionOrigin::Translation);
                if let Some(a) = &book.session.selection
                    && let Some(b) = a.boxes.first()
                {
                    let view = &mut book.session.view;
                    let at = view.map(self.area, aspect).screen_point([b.0[0], b.0[1]]);
                    if at.iter().zip(self.area).any(|(&v, max)| v < 0. || v >= max) {
                        view.reveal(b.0);
                    }
                }
            }
            self.translated
                .header(ui, target, &mut book.session.translation_view, face);
        }
        // A cursor left on the selected sentence must not wash the entire paragraph blue.
        if let (Some(id), Some(a)) = (hover, &book.session.selection)
            && self
                .layout
                .blocks
                .iter()
                .find(|b| b.id == id)
                .is_some_and(|b| {
                    b.lines
                        .iter()
                        .any(|l| a.boxes.iter().any(|&r| intersects(l.bounds, r)))
                })
        {
            hover = None;
        }
        if let Some(source) = original {
            let map = book.session.view.map(self.area, self.aspect());
            action.detail = self.request_detail(map, ui.ctx().pixels_per_point());
            self.original(ui, source, book, hover);
            action.discussions = self.links.paint(ui, source.rect, source.page(map), turns);
        } else {
            self.tiles.clear();
        }
        if let Some(target) = target {
            if face.is_some() {
                self.translated.paint(
                    ui,
                    target,
                    &book.session,
                    &self.base,
                    hover,
                    &book.settings.reading,
                );
            } else {
                p.with_clip_rect(target.rect).text(
                    target.rect.center(),
                    Align2::CENTER_CENTER,
                    tr!("Translation font unavailable", "译文排版字体不可用"),
                    FontId::proportional(14.),
                    ui.visuals().weak_text_color(),
                );
            }
        }
        action.changed |= before != (book.session.view, book.session.translation_view);
        action
    }
}
