//! A fixed header over a variable-height viewport. Only visible titles are typeset.
use super::{
    Panel,
    columns::{Columns, Widths, highlight},
    reading_badge, report_excerpt,
    row_menu::{self, Action},
};
use crate::{flow::library::{Layout as TableLayout, Progress}, ui::kit::{self, icons}};
use egui::{
    Align, Color32, FontFamily, FontId, Galley, Label, Layout, PointerButton, Rect,
    ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2, vec2,
};
use rd_core::{DocumentId, tr, trf};
use rd_library::{Catalog, Hit, HitField, Note, Order, Paper};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Grid {
    pub(super) widths: Widths,
    pub(super) reset_scroll: bool,
    reports: HashMap<DocumentId, usize>,
    geometry: Option<(Columns, f32, bool)>,
    heights: Heights,
}

impl Grid {
    pub(super) fn index_reports(&mut self, catalog: &Catalog) {
        self.reports.clear();
        self.reports.extend(catalog.notes.iter().enumerate()
            .filter(|(_, note)| note.report && note.online).map(|(i, note)| (note.id, i)));
        self.invalidate_rows();
    }

    fn report<'a>(&self, catalog: &'a Catalog, paper: &Paper, hit: &Hit) -> Option<&'a Note> {
        hit.note.filter(|id| paper.reports.contains(id)).iter().chain(&paper.reports)
            .find_map(|id| self.reports.get(id)).map(|&i| &catalog.notes[i])
    }

    pub(super) fn invalidate_rows(&mut self) {
        self.geometry = None;
    }

    fn prepare(&mut self, columns: Columns, scale: f32, hits: &[Hit], compact: bool) {
        // The compact flag is part of the cache key: crossing the height
        // threshold on resize must re-measure the virtual scroll offsets
        // instead of reusing the other mode's row heights.
        if self.geometry == Some((columns, scale, compact)) {
            return;
        }
        self.geometry = Some((columns, scale, compact));
        let search = hits.first().is_some_and(|hit| hit.field != HitField::Unfiltered);
        let estimate = if compact {
            42.
        } else if columns.preview {
            80.
        } else {
            54.
        } + if search && !compact { 18. } else { 0. };
        self.heights.reset(hits.len(), estimate);
    }
}

// Fenwick tree of deviations from an unmeasured row's estimate. A random scroll jump
// needs only a prefix lookup, not measurements of every paper preceding the viewport.
#[derive(Default)]
pub(super) struct Heights {
    estimate: f32,
    deltas: Vec<f32>,
}

impl Heights {
    pub(super) fn reset(&mut self, count: usize, estimate: f32) {
        self.estimate = estimate;
        self.deltas.clear();
        self.deltas.resize(count, 0.);
    }

    pub(super) fn top(&self, mut count: usize) -> f32 {
        let mut y = count as f32 * self.estimate;
        while count > 0 {
            y += self.deltas[count - 1];
            count &= count - 1;
        }
        y
    }

    pub(super) fn set_bottom(&mut self, index: usize, bottom: f32) {
        let change = bottom - self.top(index + 1);
        if change == 0. { return; }
        let mut node = index;
        while node < self.deltas.len() {
            self.deltas[node] += change;
            node |= node + 1;
        }
    }

    pub(super) fn first_visible(&self, offset: f32) -> usize {
        let mut index = 0;
        let mut y = 0.;
        let mut step = self.deltas.len().next_power_of_two();
        while step > 0 {
            let next = index + step;
            if next <= self.deltas.len() {
                let end = y + step as f32 * self.estimate + self.deltas[next - 1];
                if end <= offset {
                    index = next;
                    y = end;
                }
            }
            step /= 2;
        }
        index
    }
}

pub(super) fn byline(p: &Paper, title: &str, columns: &Columns, progress: Option<&Progress>) -> String {
    let meta = &p.meta;
    let mut text = String::new();
    for (field, value) in [
        (Order::Year, meta.year.as_str()),
        (Order::Venue, meta.venue.as_str()),
        (Order::Authors, meta.authors.as_str()),
    ] {
        if columns.width(field) == 0. && !value.is_empty() && value != title {
            if !text.is_empty() { text.push_str("  ·  "); }
            text.push_str(value);
        }
    }
    if !text.is_empty() { return text; }
    if !meta.scheme_name.is_empty() && meta.scheme_name != title {
        return meta.scheme_name.clone();
    }
    if !meta.doi.is_empty() { return meta.doi.clone(); }
    if !meta.arxiv.is_empty() { return format!("arXiv:{}", meta.arxiv); }
    if columns.width(Order::Tags) == 0. && !p.tags.is_empty() {
        return p.tags.join("  ·  ");
    }
    if let Some(progress) = progress.filter(|progress| progress.total > 0) {
        if progress.total == 1 { return tr!("PDF · 1 page", "PDF · 1 页").into(); }
        return trf!("PDF · {} pages", "PDF · {} 页", progress.total);
    }
    if !p.reports.is_empty() {
        return tr!("Reading report", "精读报告").into();
    }
    text
}

// Limit auxiliary rows by the shaped text, never a character count. Keep the
// complete string in the galley for hover and let the main title wrap freely.
pub(super) fn fitted_text(
    ui: &Ui, text: String, font: FontId, color: Color32, width: f32, rows: usize,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap.max_width = width.max(1.);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    ui.painter().layout_job(job)
}
struct TextBlock {
    lines: [Option<Arc<Galley>>; 4],
    height: f32,
    gap: f32,
}

impl TextBlock {
    fn layout(
        ui: &Ui, columns: &Columns, title: &str, p: &Paper, hit: &Hit,
        progress: Option<&Progress>, preview: Option<&Note>, compact: bool,
    ) -> Self {
        let width = columns.title_width();
        let weak = ui.visuals().weak_text_color();
        let auxiliary = |text, color, rows| {
            fitted_text(ui, text, FontId::proportional(13.), color, width, rows)
        };
        let font = FontId::new(15., FontFamily::Name("semibold".into()));
        // Compact rows ellipsize the title to one line; the full text
        // stays in the galley and appears in the hover runs below.
        let heading = if compact {
            fitted_text(ui, title.to_owned(), font, ui.visuals().text_color(), width, 1)
        } else {
            ui.painter().layout(title.to_owned(), font, ui.visuals().text_color(), width)
        };
        let info = byline(p, title, columns, progress);
        let meta = (!info.is_empty()).then(|| auxiliary(info, weak, 1));
        let snippet = if compact {
            // One optional source line, only when the byline row is
            // absent: name the matched PDF page instead of repeating
            // the snippet (and with it, often, the title itself).
            if meta.is_some() {
                None
            } else {
                hit.page.map(|(_, n)| auxiliary(trf!("PDF · p. {n}", "PDF · 第 {n} 页"), weak, 1))
            }
        } else {
            (!hit.snippet.is_empty()).then(|| {
                let page = hit.page.map(|(_, n)| trf!(" · p. {n}", " · 第 {n} 页")).unwrap_or_default();
                let text = format!("{}{page}   {}", hit.field.label(), hit.snippet.replace(['\r', '\n'], " "));
                auxiliary(text, ui.visuals().text_color(), 2)
            })
        };
        let mut summary = None;
        if columns.preview && !compact {
            let excerpt = preview.map(|note| report_excerpt(&note.preview))
                .filter(|s| !s.is_empty()).unwrap_or(p.note.trim());
            if !excerpt.is_empty() {
                summary = Some(auxiliary(excerpt.replace(['\r', '\n'], " "), weak, 2));
            }
        }
        let lines = [Some(heading), meta, snippet, summary];
        let gap = if compact { 2. } else { 3. };
        let height = lines.iter().flatten().map(|line| line.size().y + gap).sum::<f32>() - gap;
        Self { lines, height, gap }
    }

    fn origin(&self, row: Rect, columns: &Columns) -> egui::Pos2 {
        pos2(row.left() + columns.lead, row.center().y - self.height * 0.5)
    }

    fn paint(self, ui: &Ui, row: Rect, columns: &Columns) {
        let mut pos = self.origin(row, columns);
        let painter = ui.painter().with_clip_rect(row);
        for line in self.lines.into_iter().flatten() {
            let h = line.size().y;
            painter.galley(pos, line, ui.visuals().text_color());
            pos.y += h + self.gap;
        }
    }
}

fn cell_ui(ui: &mut Ui, id: egui::Id, bounds: Rect) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(bounds)
        .layout(Layout::left_to_right(Align::Center)));
    child.set_clip_rect(bounds.intersect(ui.clip_rect()));
    child
}

fn metadata(ui: &mut Ui, id: egui::Id, row: Rect, columns: &Columns, p: &Paper) {
    for (field, cell) in columns.cells(row).skip(1) {
        let mut bounds = cell.shrink2(vec2(8., 0.));
        if field == Order::Status {
            bounds = Rect::from_center_size(bounds.center(), vec2(bounds.width(), 26.));
        }
        let mut cell_ui = cell_ui(ui, id.with(field), bounds);
        let tags;
        let value = match field {
            Order::Authors => p.meta.authors.as_str(),
            Order::Venue => p.meta.venue.as_str(),
            Order::Year => p.meta.year.as_str(),
            Order::Tags => {
                tags = p.tags.join(" · ");
                &tags
            }
            Order::Status => {
                reading_badge(&mut cell_ui, p.status, cell.width() < 70.);
                continue;
            }
            Order::Title => unreachable!("the title is the first column"),
        };
        if !value.is_empty() {
            let rows = if field == Order::Year { 1 } else { 2 };
            let text = fitted_text(ui, value.to_owned(), FontId::proportional(13.5),
                ui.visuals().text_color(), bounds.width(), rows);
            cell_ui.add(Label::new(text).selectable(false)).on_hover_text(value);
        }
    }
}

impl Panel {
    pub(super) fn publications(&mut self, ui: &mut Ui) -> Option<(usize, Action)> {
        let mut selected = None;
        let mut action = None;
        ui.push_id(("library-grid", self.bound), |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            let width = ui.available_width();
            let columns = Columns::fit(width, &self.view, &self.grid.widths);
            columns.header(ui, &mut self.view.query, &mut self.grid.widths);
            // Compact rows exist only for short-height Evidence Search in
            // Table layout. Ordinary Papers, List, Preview and wide
            // windows keep their existing measured rows exactly.
            let compact = self.evidence_mode()
                && self.view.layout == TableLayout::Table
                && ui.ctx().content_rect().height() <= 560.;
            self.grid.prepare(columns, ui.ctx().pixels_per_point(), &self.hits, compact);
            let mut scroll = ScrollArea::vertical().id_salt("publication-rows").auto_shrink([false, false]);
            if std::mem::take(&mut self.grid.reset_scroll) {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show_viewport(ui, |ui, viewport| {
                let start = self.grid.heights.first_visible(viewport.top());
                let origin = ui.max_rect().min;
                let mut y = self.grid.heights.top(start);
                for i in start..self.hits.len() {
                    // Measure the next keyboard target before asking egui to reveal it.
                    if y >= viewport.bottom() && self.scroll_to != Some(i) { break; }
                    let hit = &self.hits[i];
                    let Some(&index) = self.rows.get(&hit.paper) else {
                        y = self.grid.heights.top(i + 1);
                        continue;
                    };
                    let p = &self.catalog.papers[index];
                    let title = self.display_titles.get(&p.id).map_or(p.meta.title.as_str(), String::as_str);
                    let pdf = hit.page.map(|(sha, _)| sha).or(p.meta.sha).filter(|sha| self.versions.contains_key(sha));
                    let progress = pdf.and_then(|sha| self.progress.get(&sha));
                    let preview = if columns.preview { self.grid.report(&self.catalog, p, hit) } else { None };
                    let block = TextBlock::layout(ui, &columns, title, p, hit, progress, preview, compact);
                    // Compact rows cap at 42px so three results fit the
                    // measured 135px viewport at 720x480; all other modes
                    // keep their existing measured height unchanged.
                    let height = if compact {
                        (block.height.ceil() + 4.).min(42.)
                    } else {
                        let min = if columns.preview && columns.lead >= 60. { 80. } else { 48. };
                        (block.height.ceil() + 18.).max(min)
                    };
                    let rect = Rect::from_min_size(origin + vec2(0., y), vec2(width, height));
                    y += height;
                    self.grid.heights.set_bottom(i, y);

                    let active = self.active_row == Some(i) || (self.selection.len() > 1 && self.selection.contains(&p.id));
                    let id = ui.make_persistent_id((i, p.id, hit.note, hit.page, hit.field as u8));
                    let response = ui.interact(rect, id, Sense::click()).on_hover_ui(|ui| {
                        for line in block.lines.iter().flatten().filter(|line| line.elided) {
                            ui.add(Label::new(line.text()).wrap());
                        }
                        ui.weak(if pdf.is_some() {
                            tr!("Double-click or press Enter to open PDF", "双击或按 Enter 打开 PDF")
                        } else {
                            tr!("No PDF available. Right-click to attach one.", "暂无原文 PDF，右键可关联。")
                        });
                    });
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, title));
                    highlight(ui, &response, active);
                    if columns.lead >= 36. {
                        let bounds = Rect::from_min_size(rect.min + vec2(8., 0.), vec2(columns.lead - 16., height));
                        let mut source = cell_ui(ui, id.with("source"), bounds);
                        if columns.lead >= 60. && !compact && let Some(sha) = pdf {
                            let _ = self.thumbnails.show(&mut source, &mut self.flow, sha, vec2(43., 62.));
                        } else {
                            let (glyph, label) = if pdf.is_some() {
                                (icons::FILE_PDF, "PDF")
                            } else if !p.reports.is_empty() {
                                (icons::NOTEBOOK, tr!("Reading report", "精读报告"))
                            } else {
                                (icons::FILE_TEXT, tr!("Bibliographic record", "文献条目"))
                            };
                            source.add(Label::new(kit::icon(glyph).size(18.).weak()).selectable(false))
                                .accessible_name(label).on_hover_text(label);
                        }
                    }
                    block.paint(ui, rect, &columns);
                    metadata(ui, id, rect, &columns, p);
                    let edge = Stroke::new(1., ui.visuals().window_stroke.color.linear_multiply(0.52));
                    ui.painter().hline(rect.x_range(), rect.bottom(), edge);

                    if response.secondary_clicked() {
                        selected = Some((i, false, false));
                    } else if response.clicked() || response.double_clicked_by(PointerButton::Primary) {
                        let modifiers = ui.input(|input| input.modifiers);
                        selected = Some((i, modifiers.command || modifiers.ctrl, modifiers.shift));
                        // egui counts clicks across widgets; a rapid switch of rows isn't activation.
                        let double = self.active_row == Some(i) && response.double_clicked_by(PointerButton::Primary);
                        let activate = response.clicked() && !response.clicked_by(PointerButton::Primary);
                        if modifiers == egui::Modifiers::NONE && (double || activate) {
                            action = Some((i, Action::OpenHit));
                        }
                    }
                    response.context_menu(|ui| {
                        let report = self.grid.report(&self.catalog, p, hit).map(|n| n.id);
                        if let Some(picked) = row_menu::menu(ui, pdf, report) {
                            action = Some((i, picked));
                            ui.close();
                        }
                    });
                }
                ui.set_min_height(self.grid.heights.top(self.hits.len()));
                if let Some(index) = self.scroll_to.take().filter(|&i| i < self.hits.len()) {
                    let top = self.grid.heights.top(index);
                    let h = self.grid.heights.top(index + 1) - top;
                    ui.scroll_to_rect(Rect::from_min_size(origin + vec2(0., top), vec2(width, h)), None);
                }
            });
        });
        if let Some((i, add, range)) = selected {
            self.choose(i, add, range);
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_year_precedes_long_authors_and_preview_uses_the_second_line() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut paper = Paper::default();
        paper.meta.year = "2024".into();
        paper.meta.authors = "Long author list ".repeat(12);
        paper.note = "Heading\nAn observation from the second paragraph.".into();
        let hit = Hit {
            paper: paper.id, note: None, page: None, field: HitField::Unfiltered, snippet: String::new(),
        };
        let view = crate::flow::library::Preferences {
            layout: crate::flow::library::Layout::Preview,
            ..Default::default()
        };
        let narrow = Columns::fit(185., &view, &Widths::default());
        assert!(byline(&paper, "Title", &narrow, None).starts_with("2024"));
        let columns = Columns::fit(520., &view, &Widths::default());
        let mut summary = None;
        ctx.run_ui(Default::default(), |ui| {
            let block = TextBlock::layout(ui, &columns, "Title", &paper, &hit, None, None, false);
            summary = block.lines[3].clone();
        }).drop_without_applying_deltas();
        let summary = summary.unwrap();
        assert!(summary.text().contains("second paragraph."));
        assert!(!summary.elided);
        assert!(summary.size().x <= columns.title_width() + 1.);
    }

    #[test]
    fn jumping_across_wrapped_rows_uses_updated_bounds_and_discards_old_widths() {
        let mut heights = Heights::default();
        heights.reset(10_000, 50.);
        heights.set_bottom(0, 125.);
        heights.set_bottom(1, 155.);
        heights.set_bottom(9_998, 500_060.);
        assert_eq!(heights.first_visible(124.), 0);
        assert_eq!(heights.first_visible(125.), 1);
        assert_eq!(heights.first_visible(155.), 2);
        assert_eq!(heights.first_visible(500_059.), 9_998);
        assert_eq!(heights.first_visible(500_060.), 9_999);
        assert_eq!(heights.top(10_000), 500_110.);
        heights.reset(10_000, 40.);
        assert_eq!(heights.first_visible(159.), 3);
        assert_eq!(heights.top(10_000), 400_000.);
    }
}
