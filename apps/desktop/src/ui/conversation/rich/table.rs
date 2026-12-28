//! A GFM table is a sequence of independent text layouts, never a single claim.
use super::{Paragraph, check_text, toolbar, typography};
use egui::{Align, Color32, FontFamily, Frame, Layout, Margin, Rect, Ui, pos2, vec2};
use pulldown_cmark::Alignment;
use rd_core::tr;
use std::sync::Arc;

pub(super) struct Table {
    columns: Vec<Alignment>,
    cells: Vec<Cell>,
    copy_safe: bool,
}

struct Cell {
    text: Paragraph,
    align: Align,
    // Positions within the column: zero and the actual signed value.
    bar: Option<(f32, f32)>,
}

impl Table {
    pub(super) fn new(columns: Vec<Alignment>) -> Self {
        Self {
            columns,
            cells: Vec::new(),
            copy_safe: true,
        }
    }

    pub(super) fn push(&mut self, text: Paragraph) {
        let align = match self.columns[self.cells.len() % self.columns.len()] {
            Alignment::None | Alignment::Left => Align::Min,
            Alignment::Right => Align::Max,
            Alignment::Center => Align::Center,
        };
        if self.copy_safe && !text.job.text.is_empty() {
            self.copy_safe = check_text(&text.job.text).is_ok();
        }
        self.cells.push(Cell {
            text,
            align,
            bar: None,
        });
    }

    pub(super) fn claim_cells(&self) -> impl Iterator<Item = &Paragraph> {
        let width = self.columns.len();
        self.cells
            .iter()
            .enumerate()
            .filter_map(move |(idx, cell)| {
                // Column labels are not uncited assertions. Explicit header references still count.
                (idx >= width || !cell.text.markers.is_empty()).then_some(&cell.text)
            })
    }

    pub(super) fn prepare(&mut self) {
        let width = self.columns.len();
        let header = &self.cells[..width];
        let label_col = header
            .iter()
            .position(|c| {
                let name = c.text.job.text.trim();
                matches!(name, "方法" | "模型" | "方案" | "算法")
                    || ["method", "model", "algorithm"]
                        .iter()
                        .any(|v| name.eq_ignore_ascii_case(v))
            })
            .unwrap_or(0);
        let same_units = header.iter().enumerate().all(|(col, c)| {
            let name = c.text.job.text.trim();
            if name != "单位"
                && !name.eq_ignore_ascii_case("unit")
                && !name.eq_ignore_ascii_case("units")
            {
                return true;
            }
            let mut units = self
                .cells
                .iter()
                .skip(width + col)
                .step_by(width)
                .map(|c| value_text(&c.text));
            units
                .next()
                .is_some_and(|first| !missing(first) && units.all(|unit| unit == first))
        });
        for row in self.cells.chunks_mut(width).skip(1) {
            let needs_label =
                |(col, cell): (usize, &Cell)| col != label_col && !cell.text.markers.is_empty();
            if !row.iter().enumerate().any(needs_label) {
                continue;
            }
            let key = &row[label_col].text;
            let name = &key.job.text;
            let shared: Arc<str> = if key.markers.is_empty() {
                Arc::from(name.trim())
            } else {
                let mut label = String::new();
                let mut start = 0;
                for marker in &key.markers {
                    label.push_str(&name[start..marker.start]);
                    label.push(' ');
                    start = marker.end;
                }
                label.push_str(&name[start..]);
                Arc::from(label.trim())
            };
            for (col, cell) in row.iter_mut().enumerate() {
                if needs_label((col, cell)) {
                    cell.text.row_label = Some(Arc::clone(&shared));
                }
            }
        }
        for col in 0..width {
            let mut unit = None;
            let mut comparable = true;
            let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
            for cell in self.cells.iter().skip(width + col).step_by(width) {
                let value = value_text(&cell.text);
                if missing(value) {
                    continue;
                }
                let Some((v, suffix)) = number(value) else {
                    comparable = false;
                    continue;
                };
                comparable &= unit.is_none_or(|u| u == suffix);
                unit = Some(suffix);
                min = min.min(v);
                max = max.max(v);
            }
            if unit.is_none() {
                continue;
            }
            let low = min.min(0.);
            let span = max.max(0.) - low;
            let bars = same_units && comparable && min != max && span.is_finite();
            if comparable && self.columns[col] == Alignment::None {
                self.cells[col].align = Align::Max;
            }
            for cell in self.cells.iter_mut().skip(width + col).step_by(width) {
                let Some((v, _)) = number(value_text(&cell.text)) else {
                    if comparable {
                        cell.align = Align::Max;
                    }
                    continue;
                };
                cell.align = Align::Max;
                for section in &mut Arc::make_mut(&mut cell.text.job).sections {
                    section.format.font_id.family = FontFamily::Monospace;
                }
                if bars {
                    cell.bar = Some(((-low / span) as f32, ((v - low) / span) as f32));
                }
            }
        }
    }

    // Serialize only the visible projection. Raw spans can hide URLs, images, HTML,
    // extra cells discarded by GFM or literal IDs that were never source buttons.
    fn markdown(&self) -> String {
        let mut out = String::new();
        for (i, row) in self.cells.chunks(self.columns.len()).enumerate() {
            out.push('|');
            for cell in row {
                out.push(' ');
                let p = &cell.text;
                let mut start = 0;
                for range in &p.markers {
                    escape(&mut out, &p.job.text[start..range.start]);
                    out.push_str(&p.job.text[range.clone()]);
                    start = range.end;
                }
                escape(&mut out, &p.job.text[start..]);
                out.push_str(" |");
            }
            out.push('\n');
            if i == 0 {
                out.push('|');
                for align in &self.columns {
                    out.push_str(match align {
                        Alignment::None => " --- |",
                        Alignment::Left => " :--- |",
                        Alignment::Center => " :---: |",
                        Alignment::Right => " ---: |",
                    });
                }
                out.push('\n');
            }
        }
        out
    }

    pub(super) fn show(&self, ui: &mut Ui, text: &mut impl FnMut(&mut Ui, &Paragraph)) {
        let n = self.columns.len();
        let header = &self.cells[..n];
        let compact = self.cells.len() > n
            && ui.available_width() < n as f32 * typography::reading(ui.ctx()).size() * 7.;
        let line = ui.visuals().text_color().linear_multiply(0.13);
        Frame::NONE
            .stroke((1., line))
            .corner_radius(8)
            .show(ui, |ui| {
                ui.take_available_width();
                ui.spacing_mut().item_spacing.y = 0.;
                Frame::NONE
                    .inner_margin(Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        toolbar(
                            ui,
                            tr!("Table", "表格"),
                            tr!("Copy Markdown", "复制 Markdown"),
                            self.copy_safe,
                            || self.markdown(),
                        );
                    });
                for (i, row) in self.cells.chunks(n).enumerate().skip(usize::from(compact)) {
                    let tint = if i == 0 {
                        ui.visuals().hyperlink_color.linear_multiply(0.09)
                    } else if i % 2 == 0 {
                        ui.visuals().text_color().linear_multiply(0.036)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let row = Frame::NONE
                        .fill(tint)
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.take_available_width();
                            ui.spacing_mut().item_spacing = vec2(12., 3.);
                            let width = ui.available_width();
                            if compact {
                                for (key, value) in header.iter().zip(row) {
                                    ui.horizontal_top(|ui| {
                                        let available =
                                            (width - ui.spacing().item_spacing.x).max(1.);
                                        let key_width = available * 0.35;
                                        if i == 1 {
                                            key.show(ui, key_width, Align::Min, text);
                                        } else {
                                            // A repeated key is a label, not another source claim.
                                            ui.allocate_ui_with_layout(
                                                vec2(key_width, 0.),
                                                Layout::top_down(Align::Min),
                                                |ui| {
                                                    ui.set_width(key_width);
                                                    ui.add(
                                                        egui::Label::new(Arc::clone(&key.text.job))
                                                            .truncate(),
                                                    );
                                                },
                                            );
                                        }
                                        value.show(ui, available * 0.65, value.align, text);
                                    });
                                }
                            } else {
                                ui.horizontal_top(|ui| {
                                    let gap = ui.spacing().item_spacing.x;
                                    let cell_width = ((width + gap) / n as f32 - gap).max(1.);
                                    for cell in row {
                                        cell.show(ui, cell_width, cell.align, text);
                                    }
                                });
                            }
                        })
                        .response
                        .rect;
                    ui.painter().hline(row.x_range(), row.top(), (1., line));
                }
            });
    }
}

impl Cell {
    fn show(
        &self,
        ui: &mut Ui,
        width: f32,
        align: Align,
        text: &mut impl FnMut(&mut Ui, &Paragraph),
    ) {
        ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(align), |ui| {
            ui.set_width(width);
            if !self.text.job.text.is_empty() {
                text(ui, &self.text);
            }
            if let Some((zero, value)) = self.bar {
                let (_, area) = ui.allocate_space(vec2(width, 5.));
                let x = |fraction| area.left() + fraction * area.width();
                let origin = x(zero);
                let end = x(value);
                let accent = ui.visuals().hyperlink_color;
                if origin != end {
                    let rect = Rect::from_min_max(
                        pos2(origin.min(end), area.top() + 1.),
                        pos2(origin.max(end), area.bottom() - 1.),
                    );
                    ui.painter()
                        .rect_filled(rect, 1., accent.linear_multiply(0.55));
                }
                ui.painter().vline(origin, area.y_range(), (1., accent));
            }
        });
    }
}

fn value_text(p: &Paragraph) -> &str {
    let mut value = p.job.text.trim_end();
    for marker in p.markers.iter().rev() {
        if marker.end != value.len() {
            break;
        }
        value = value[..marker.start].trim_end();
    }
    value.trim_start()
}

fn missing(value: &str) -> bool {
    matches!(value, "" | "-" | "–" | "—" | "…" | "N/A" | "n/a" | "NA")
}

fn number(text: &str) -> Option<(f64, &str)> {
    let unsigned = text.strip_prefix('−').unwrap_or(text);
    let end = unsigned
        .find(|c: char| !matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E'))
        .unwrap_or(unsigned.len());
    let unit = unsigned[end..].trim_start();
    if !matches!(
        unit,
        "" | "%"
            | "％"
            | "×"
            | "x"
            | "ms"
            | "s"
            | "µs"
            | "μs"
            | "ns"
            | "min"
            | "h"
            | "Hz"
            | "B"
            | "KB"
            | "MB"
            | "GB"
            | "KiB"
            | "MiB"
            | "GiB"
            | "QPS"
            | "qps"
            | "秒"
            | "毫秒"
    ) {
        return None;
    }
    let mut value = unsigned[..end].parse::<f64>().ok()?;
    if unsigned.len() != text.len() {
        if unsigned.starts_with(['+', '-']) {
            return None;
        }
        value = -value;
    }
    value.is_finite().then_some((value, unit))
}

fn escape(out: &mut String, literal: &str) {
    for ch in literal.chars() {
        match ch {
            '\n' | '\r' => out.push(' '),
            '\\' | '|' | '`' | '[' | ']' | '<' | '>' | '&' | '*' | '_' | '$' | '!' | '~' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
}
