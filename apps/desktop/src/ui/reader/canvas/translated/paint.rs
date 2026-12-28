use super::super::{
    Pane, hover_color, ink, mark_rect,
    pagination::{Matches, Sources},
    selection_color, shadow,
};
use super::{ASPECT, TranslationPages, figure_rect, line_rect, sheet_rect, to_screen};
use crate::{
    flow::reader::{Raster, ReadingFont, ReadingPaper, ReadingPrefs, Session},
    ui::kit::{self, icons},
};
use egui::{
    Align, Button, Color32, FontFamily, FontId, Galley, Layout, Painter, Rect, RichText, Ui,
    UiBuilder, pos2, text::CCursor,
};
use rd_core::{BlockId, Rect10000, tr, trf};
use rd_reader::{
    MarkStyle, Viewport,
    reflow::{Sheet, TextLine, Typeface},
};
use std::sync::Arc;

fn zoom_controls(ui: &mut Ui, view: &mut Viewport, area: [f32; 2]) {
    let center = area.map(|v| v * 0.5);
    if kit::tool(
        ui,
        icons::MAGNIFYING_GLASS_MINUS,
        tr!("Zoom out translation", "缩小译文"),
    )
    .clicked()
    {
        view.zoom_at(view.zoom / 1.2, center, area, ASPECT);
    }
    ui.label(RichText::new(format!("{:.0}%", view.zoom * 100.)).size(12.));
    if kit::tool(
        ui,
        icons::MAGNIFYING_GLASS_PLUS,
        tr!("Zoom in translation", "放大译文"),
    )
    .clicked()
    {
        view.zoom_at(view.zoom * 1.2, center, area, ASPECT);
    }
    if kit::tool(
        ui,
        icons::ARROWS_OUT_LINE_HORIZONTAL,
        tr!("Fit translation to width", "译文适宽"),
    )
    .clicked()
    {
        view.zoom = 1.;
        view.x_fraction = 0.;
    }
}

// egui measures font sizes in logical line heights, while compose uses font em advances.
// Cache the fitted sizes, not galleys (whose atlas can be replaced when DPI or fonts change).
#[derive(Default)]
pub(super) struct LineFonts {
    key: (u32, f32, f32),
    sizes: Vec<f32>,
}

impl LineFonts {
    fn begin(&mut self, page: u32, width: f32, dpi: f32, len: usize) {
        if self.key != (page, width, dpi) {
            self.key = (page, width, dpi);
            self.sizes.clear();
            self.sizes.resize(len, 0.);
        }
    }

    fn galley(
        &mut self,
        p: &Painter,
        i: usize,
        line: &TextLine,
        rect: Rect,
        ink: Color32,
    ) -> Arc<Galley> {
        let layout = |size| {
            let font = FontId::new(size, FontFamily::Name("translation".into()));
            p.layout_no_wrap(line.text.clone(), font, ink)
        };
        let size = &mut self.sizes[i];
        if *size > 0. {
            return layout(*size);
        }
        *size = rect.height();
        let mut row = layout(*size);
        for _ in 0..2 {
            let width = row.size().x;
            if width <= 0. || (rect.width() - width).abs() < 0.5 {
                break;
            }
            *size *= rect.width() / width;
            row = layout(*size);
        }
        row
    }
}

#[derive(Default)]
pub(super) struct ReadingCache {
    key: Option<(u32, u32, &'static str, u32)>,
    blocks: Vec<ReadingBlock>,
}

/// One block re-wrapped for reading mode at a fixed page width/font/scale.
pub(super) struct ReadingBlock {
    id: BlockId,
    origin: egui::Pos2,
    width: f32,
    lines: Vec<String>,
    font_size: f32,
    translated: bool,
    needs_review: bool,
}

fn reading_family(font: ReadingFont) -> &'static str {
    match font {
        ReadingFont::Follow => "translation",
        ReadingFont::Serif => "reading-serif",
        ReadingFont::Sans => "reading-sans",
        ReadingFont::Kai => "reading-kai",
    }
}

fn paper_color(paper: ReadingPaper) -> Color32 {
    match paper {
        ReadingPaper::White => Color32::WHITE,
        ReadingPaper::Cream => Color32::from_rgb(247, 241, 227),
        ReadingPaper::Gray => Color32::from_rgb(232, 232, 232),
    }
}

/// Greedy wrap: latin words stay whole, CJK chars break anywhere.
fn wrap_block(
    p: &Painter,
    text: &str,
    font: &FontId,
    max_w: f32,
    cache: &mut std::collections::HashMap<String, f32>,
) -> Vec<String> {
    let measure = |token: &str, cache: &mut std::collections::HashMap<String, f32>| {
        *cache.entry(token.to_owned()).or_insert_with(|| {
            p.layout_no_wrap(token.to_owned(), font.clone(), Color32::BLACK)
                .size()
                .x
        })
    };
    let space_w = measure(" ", cache);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut line_w = 0f32;
    let mut token = String::new();
    let mut token_space = false;
    let mut pending_space = false;
    let flush = |token: &str,
                 token_space: bool,
                 line: &mut String,
                 line_w: &mut f32,
                 lines: &mut Vec<String>,
                 cache: &mut std::collections::HashMap<String, f32>| {
        if token.is_empty() {
            return;
        }
        let w = measure(token, cache);
        let add = w + if token_space && !line.is_empty() {
            space_w
        } else {
            0.
        };
        if !line.is_empty() && *line_w + add > max_w {
            lines.push(std::mem::take(line));
            *line_w = 0.;
            line.push_str(token);
            *line_w = w;
        } else {
            if token_space && !line.is_empty() {
                line.push(' ');
            }
            line.push_str(token);
            *line_w += add;
        }
    };
    for ch in text.chars() {
        if ch.is_whitespace() {
            flush(
                &token,
                token_space,
                &mut line,
                &mut line_w,
                &mut lines,
                cache,
            );
            token.clear();
            pending_space = true;
            continue;
        }
        let latin = ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '-' | '.' | ',' | ':');
        if latin {
            if token.is_empty() {
                token_space = pending_space;
            }
            token.push(ch);
        } else {
            flush(
                &token,
                token_space,
                &mut line,
                &mut line_w,
                &mut lines,
                cache,
            );
            token.clear();
            flush(
                &ch.to_string(),
                pending_space,
                &mut line,
                &mut line_w,
                &mut lines,
                cache,
            );
            pending_space = false;
        }
    }
    flush(
        &token,
        token_space,
        &mut line,
        &mut line_w,
        &mut lines,
        cache,
    );
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

impl TranslationPages {
    pub fn header(&self, ui: &mut Ui, pane: Pane, view: &mut Viewport, face: &Typeface) {
        let bounds = pane.header();
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(bounds)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.set_clip_rect(bounds.intersect(ui.clip_rect()));
        row.spacing_mut().item_spacing.x = 3.;
        let area = pane.area();
        let count = self.sheets.len() as u32;
        let room = bounds.width() - if count > 1 { 136. } else { 0. };
        let linked = self.matches.first_sheet();
        if room > 96. {
            let language = self.sources.language;
            let label = if room > 180. {
                language.label()
            } else {
                language.tag()
            };
            row.label(RichText::new(label).size(12.))
                .on_hover_text(language.label())
                .on_hover_text(tr!(
                    "Untranslated passages use lighter source text. Orange marks need review. Hold Space and drag to pan.",
                    "待译段以浅色显示原文，橙色下划线表示需核对。按住空格拖动平移。"
                ));
            let coverage = self.sources.coverage;
            if coverage.done < coverage.total && room > 230. {
                let note = if coverage.flagged > 0 && room > 370. {
                    tr!(
                        "Gray: original · Orange: review",
                        "灰字为未译原文 · 橙线需核对"
                    )
                } else {
                    tr!("Gray: original", "灰字为未译原文")
                };
                row.label(RichText::new(note).size(12.))
                    .on_hover_text(coverage.summary());
            } else if self.selected.is_some() && linked.is_none() && room > 420. {
                row.label(
                    RichText::new(tr!("No linked translation", "暂无对应译文"))
                        .weak()
                        .size(12.),
                );
            }
        }
        if count > 1 {
            let page = view.page;
            let previous = row
                .add_enabled_ui(page > 1, |ui| {
                    kit::tool(
                        ui,
                        icons::CARET_LEFT,
                        tr!("Previous translation sheet", "上一张译文页"),
                    )
                })
                .inner
                .clicked();
            let counter = RichText::new(format!("{page} / {count}")).size(12.);
            let mut next = None;
            if let Some(first) = linked {
                let button = Button::new(counter.color(row.visuals().hyperlink_color))
                    .frame_when_inactive(false);
                if row
                    .add(button)
                    .on_hover_text(trf!(
                        "Go to the selection on sheet {first}",
                        "转到第 {first} 张译文页的对应选段"
                    ))
                    .clicked()
                {
                    next = Some(first);
                }
            } else {
                row.label(counter).on_hover_text(tr!(
                    "Translation sheets for this PDF page",
                    "当前原页的译文分页"
                ));
            }
            let forward = row
                .add_enabled_ui(page < count, |ui| {
                    kit::tool(
                        ui,
                        icons::CARET_RIGHT,
                        tr!("Next translation sheet", "下一张译文页"),
                    )
                })
                .inner
                .clicked();
            if previous {
                next = Some(page - 1);
            } else if forward {
                next = Some(page + 1);
            }
            if let Some(page) = next {
                self.show_match(view, page, area, face);
            }
        }
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.available_width() >= 154. {
                ui.horizontal(|ui| zoom_controls(ui, view, area));
            } else {
                let zoom = kit::tool(
                    ui,
                    icons::MAGNIFYING_GLASS_PLUS,
                    tr!("Translation zoom", "译文缩放"),
                );
                egui::Popup::menu(&zoom).show(|ui| {
                    ui.horizontal(|ui| zoom_controls(ui, view, area));
                });
            }
        });
    }

    fn layers(&self) -> impl Iterator<Item = (MarkStyle, Color32, &Matches)> {
        self.marks
            .values()
            .map(|(style, spans)| (*style, ink(*style), spans))
            .chain(std::iter::once((
                MarkStyle::Highlight,
                selection_color(),
                &self.matches,
            )))
    }
}

impl ReadingCache {
    fn rebuild(
        sources: &Sources,
        p: &Painter,
        page: Rect,
        sheet: &Sheet,
        prefs: &ReadingPrefs,
        family: &'static str,
    ) -> Vec<ReadingBlock> {
        let mut blocks: Vec<ReadingBlock> = Vec::new();
        let mut raws: Vec<String> = Vec::new();
        let mut at: std::collections::HashMap<BlockId, usize> = std::collections::HashMap::new();
        for line in &sheet.lines {
            let cell = to_screen(page, line_rect(line));
            let index = match at.get(&line.block) {
                Some(&i) => i,
                None => {
                    let i = blocks.len();
                    at.insert(line.block, i);
                    blocks.push(ReadingBlock {
                        id: line.block,
                        origin: cell.min,
                        width: cell.width(),
                        lines: Vec::new(),
                        font_size: (cell.height() * prefs.scale / 1.15).max(6.),
                        translated: line.translated,
                        needs_review: sources.needs_review(line.block),
                    });
                    raws.push(String::new());
                    i
                }
            };
            let raw = &mut raws[index];
            if !raw.is_empty()
                && raw.chars().last().is_some_and(|c| c.is_alphanumeric())
                && line
                    .text
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric())
            {
                raw.push(' ');
            }
            raw.push_str(&line.text);
            if line.translated {
                blocks[index].translated = true;
            }
        }
        let mut cache: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
        for (block, raw) in blocks.iter_mut().zip(raws.iter()) {
            let font = FontId::new(block.font_size, FontFamily::Name(family.into()));
            block.lines = wrap_block(p, raw, &font, block.width, &mut cache);
        }
        blocks
    }

    fn paint_lines(
        &mut self,
        sources: &Sources,
        p: &Painter,
        page: Rect,
        sheet: &Sheet,
        prefs: &ReadingPrefs,
        hover: Option<BlockId>,
        view_page: u32,
    ) {
        let family = reading_family(prefs.font);
        let key = (
            view_page,
            page.width() as u32,
            family,
            (prefs.scale * 1000.) as u32,
        );
        if self.key != Some(key) {
            let blocks = Self::rebuild(sources, p, page, sheet, prefs, family);
            self.blocks = blocks;
            self.key = Some(key);
        }
        let spacing = prefs.line_spacing.clamp(0.8, 1.8);
        for block in &self.blocks {
            let row_h = block.font_size * 1.22 * spacing;
            let height = row_h * block.lines.len() as f32;
            let rect = Rect::from_min_size(block.origin, egui::vec2(block.width, height));
            if Some(block.id) == hover {
                p.rect_filled(rect, 1., hover_color());
            }
            let ink = if block.translated {
                Color32::from_gray(28)
            } else {
                Color32::from_gray(94)
            };
            let font = FontId::new(block.font_size, FontFamily::Name(family.into()));
            let mut y = block.origin.y;
            for line in &block.lines {
                let galley = p.layout_no_wrap(line.clone(), font.clone(), ink);
                p.galley(pos2(block.origin.x, y), galley, ink);
                y += row_h;
            }
            if block.needs_review && !block.lines.is_empty() {
                p.line_segment(
                    [
                        pos2(block.origin.x, y - 2.),
                        pos2(block.origin.x + block.width, y - 2.),
                    ],
                    (1.3, Color32::from_rgb(198, 105, 12)),
                );
            }
        }
    }
}

impl TranslationPages {
    pub fn paint(
        &mut self,
        ui: &Ui,
        pane: Pane,
        session: &Session,
        base: &Raster,
        hover: Option<BlockId>,
        reading: &ReadingPrefs,
    ) {
        let view = session.translation_view;
        let sheet = &self.sheets[view.page as usize - 1];
        let page = sheet_rect(pane.rect, view);
        let painter = ui.painter().with_clip_rect(pane.rect);
        shadow(&painter, page);
        let fill = if reading.enabled {
            paper_color(reading.paper)
        } else {
            Color32::WHITE
        };
        painter.rect_filled(page, 0., fill);
        let p = painter.with_clip_rect(page.intersect(painter.clip_rect()));
        for image in &sheet.images {
            let dest = to_screen(page, figure_rect(image));
            if !dest.intersects(p.clip_rect()) {
                continue;
            }
            let Rect10000(raw) = image.source;
            let [x0, y0, x1, y1] = raw.map(|x| f32::from(x) / 10_000.);
            let uv = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
            p.image(base.texture.id(), dest, uv, Color32::WHITE);
        }
        for (style, color, spans) in self.layers() {
            for (i, crop) in spans
                .crops
                .iter()
                .filter(|c| c.sheet == view.page)
                .enumerate()
            {
                mark_rect(&p, to_screen(page, crop.rect), style, color, i == 0);
            }
        }
        if reading.enabled {
            let cache = &mut self.reading;
            let sources = &self.sources;
            cache.paint_lines(sources, &p, page, sheet, reading, hover, view.page);
            return;
        }
        self.fonts.begin(
            view.page,
            page.width(),
            ui.ctx().pixels_per_point(),
            sheet.lines.len(),
        );
        for (i, line) in sheet.lines.iter().enumerate() {
            let cell = to_screen(page, line_rect(line));
            if !cell.intersects(p.clip_rect()) || line.text.is_empty() || !cell.is_positive() {
                continue;
            }
            let color = if line.translated {
                Color32::from_gray(28)
            } else {
                Color32::from_gray(94)
            };
            let row = self.fonts.galley(&p, i, line, cell, color);
            let origin = pos2(cell.left(), cell.center().y - row.size().y * 0.5);
            if Some(line.block) == hover {
                p.rect_filled(cell, 1., hover_color());
            }
            if self.sources.needs_review(line.block) {
                p.line_segment(
                    [cell.left_bottom(), cell.right_bottom()],
                    (1.3, Color32::from_rgb(198, 105, 12)),
                );
            }
            if line.translated {
                // Use the cursor positions of this exact galley, not char counts times mean width.
                let x = |byte: usize| {
                    let cursor = CCursor::new(line.text[..byte].chars().count());
                    origin.x + row.pos_from_cursor(cursor).left()
                };
                for (style, fill, spans) in self.layers() {
                    for span in spans.on_line(view.page, i) {
                        let rect = Rect::from_min_max(
                            pos2(x(span.bytes.start), cell.top()),
                            pos2(x(span.bytes.end), cell.bottom()),
                        );
                        let first = style == MarkStyle::Note
                            && spans
                                .lines
                                .iter()
                                .find(|s| s.sheet == view.page)
                                .is_some_and(|s| std::ptr::eq(s, span));
                        mark_rect(&p, rect, style, fill, first);
                    }
                }
            }
            p.galley(origin, row, color);
        }
    }
}
