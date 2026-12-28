//! Only the nbformat version, cell types and source strings enter the preview. Rich output,
//! attachments, widgets, kernel metadata and notebook trust flags are skipped by the parser.
use crate::ui::kit::{self, icons};
use egui::{Align, Frame, Label, Layout, Rect, RichText, ScrollArea, Stroke, Ui, UiBuilder, vec2};
use rd_core::{tr, trf, DeskError, Result, Revision};
use serde::{
    de::{self, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use std::{
    fmt,
    fs::File,
    io::{BufReader, Read},
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CELLS: usize = 2048;
const CELL_BYTES: usize = 16 * 1024;

#[cfg(test)]
mod tests;

const MAX_WIDTH: f32 = 790.;
const GAP: f32 = 12.;

/// Prefixes hold measured card heights and a short estimate for unseen cells. Only visible
/// sources are laid out; jumping directly to an unmeasured cell needs no preceding galleys.
#[derive(Default)]
struct Flow {
    tops: Vec<f32>,
    geometry: Option<(f32, f32)>,
    jump: bool,
    reveal_outline: bool,
}

impl Flow {
    fn prepare(&mut self, count: usize, width: f32, scale: f32) {
        if self.geometry != Some((width, scale)) {
            self.geometry = Some((width, scale));
            self.tops.clear();
            self.tops.extend((0..=count).map(|i| i as f32 * 112.));
            self.jump = true;
            self.reveal_outline = true;
        }
    }

    fn measure(&mut self, index: usize, height: f32) {
        let delta = self.tops[index] + height.ceil() + GAP - self.tops[index + 1];
        if delta != 0. {
            for top in &mut self.tops[index + 1..] {
                *top += delta;
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Book {
    nbformat: u32,
    #[serde(deserialize_with = "cells")]
    pub(super) cells: Vec<Cell>,
    #[serde(skip)]
    selected: usize,
    #[serde(skip)]
    flow: Flow,
}

pub(super) struct Cell {
    kind: Kind,
    pub(super) text: String,
    pub(super) clipped: bool,
    pub(super) redacted: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Code,
    Markdown,
    Raw,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Code => tr!("Code", "代码"),
            Self::Markdown => "Markdown",
            Self::Raw => tr!("Raw text", "原始文本"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Code => icons::CODE,
            Self::Markdown => icons::NOTEBOOK,
            Self::Raw => icons::FILE_TEXT,
        }
    }
}

#[derive(Deserialize)]
struct Input {
    cell_type: Kind,
    #[serde(deserialize_with = "source")]
    source: String,
}

fn source<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    struct Source;
    impl<'de> Visitor<'de> for Source {
        type Value = String;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("source string or sequence of strings")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<String, E> {
            Ok(value.to_owned())
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<String, A::Error> {
            let mut joined = String::new();
            while let Some(chunk) = seq.next_element::<String>()? {
                joined.push_str(&chunk);
            }
            Ok(joined)
        }
    }
    d.deserialize_any(Source)
}

fn cells<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<Cell>, D::Error> {
    struct Cells;
    impl<'de> Visitor<'de> for Cells {
        type Value = Vec<Cell>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("notebook cells")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Vec<Cell>, A::Error> {
            let mut out = Vec::new();
            while let Some(input) = seq.next_element::<Input>()? {
                if out.len() == MAX_CELLS {
                    return Err(de::Error::custom("too many cells"));
                }
                let redacted = rd_research::protect_secrets(&input.source).is_err();
                let clipped = input.source.len() > CELL_BYTES;
                let text = if redacted {
                    String::new()
                } else {
                    let end = input
                        .source
                        .floor_char_boundary(CELL_BYTES.min(input.source.len()));
                    input.source[..end].replace("\r\n", "\n").replace(|c: char| {
                        (c.is_control() && !matches!(c, '\n' | '\t')) || matches!(c,
                            '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    }, "�")
                };
                out.push(Cell {
                    kind: input.cell_type,
                    text,
                    clipped,
                    redacted,
                });
            }
            Ok(out)
        }
    }
    d.deserialize_seq(Cells)
}

impl Book {
    pub(super) fn read(file: File) -> Result<(Self, Revision)> {
        if file.metadata()?.len() > MAX_BYTES {
            return Err(DeskError::Invalid(
                tr!(
                    "Notebook preview is limited to 8 MiB.",
                    "Notebook 预览上限为 8 MiB。"
                )
                .into(),
            ));
        }
        let invalid = || {
            DeskError::Invalid(
                tr!(
                    "Choose a valid Jupyter v4 notebook with up to 2,048 cells.",
                    "请选择有效的 Jupyter v4 文件，最多支持 2,048 个单元。"
                )
                .into(),
            )
        };
        rd_store::inspect::read_versioned(file, |reader| {
            let book: Self = serde_json::from_reader(BufReader::new(reader.take(MAX_BYTES + 1)))
                .map_err(|_| invalid())?;
            if book.nbformat != 4 {
                return Err(invalid());
            }
            Ok(book)
        })
    }

    fn jump(&mut self, index: usize) {
        self.selected = index;
        self.flow.jump = true;
        self.flow.reveal_outline = true;
    }

    pub(super) fn outline(&mut self, ui: &mut Ui) {
        let total = self.cells.len();
        ui.spacing_mut().item_spacing.y = 3.;
        kit::section(ui, &trf!("Outline · {total}", "单元大纲 · {total}"));
        let mut scroll = ScrollArea::vertical().id_salt("cells").auto_shrink([false, false]);
        if std::mem::take(&mut self.flow.reveal_outline) {
            let pitch = 33. + ui.spacing().item_spacing.y;
            let height = ui.available_height();
            let offset = self.selected as f32 * pitch - (height - pitch) * 0.5;
            scroll = scroll.vertical_scroll_offset(offset.clamp(0., (total as f32 * pitch - height).max(0.)));
        }
        scroll.show_rows(ui, 33., total, |ui, range| {
                for i in range {
                    let cell = &self.cells[i];
                    let caption = cell
                        .text
                        .trim_start()
                        .lines()
                        .next()
                        .unwrap_or(cell.kind.label());
                    let short = &caption[..caption.floor_char_boundary(caption.len().min(100))];
                    let title = format!("{}  {short}", i + 1);
                    if kit::nav_row(ui, self.selected == i, cell.kind.icon(), &title, None)
                        .on_hover_text(&title)
                        .clicked()
                    {
                        self.jump(i);
                        self.flow.reveal_outline = false;
                    }
                }
            });
    }

    pub(super) fn detail(&mut self, ui: &mut Ui) {
        if self.cells.is_empty() {
            ui.label(tr!("This notebook has no cells.", "这个 Notebook 没有单元。"));
            return;
        }
        let index = self.selected + 1;
        let total = self.cells.len();
        let width = ui.available_width().min(MAX_WIDTH);
        self.flow.prepare(total, width, ui.ctx().pixels_per_point());
        ui.horizontal_wrapped(|ui| {
            ui.add_space(((ui.available_width() - width) * 0.5).max(0.));
            ui.label(kit::emphasis(trf!("Cell {index} / {total}", "单元 {index} / {total}"), 14.));
            if ui
                .add_enabled_ui(self.selected > 0, |ui| {
                    kit::tool(ui, icons::CARET_LEFT, tr!("Previous cell", "上一个单元"))
                })
                .inner
                .clicked()
            {
                self.jump(self.selected - 1);
            }
            if ui
                .add_enabled_ui(index < total, |ui| {
                    kit::tool(ui, icons::CARET_RIGHT, tr!("Next cell", "下一个单元"))
                })
                .inner
                .clicked()
            {
                self.jump(self.selected + 1);
            }
        });
        ui.add_space(4.);
        let mut scroll = ScrollArea::vertical().id_salt("cell-flow").auto_shrink([false, false]);
        let jumping = std::mem::take(&mut self.flow.jump);
        if jumping {
            let last_top = (self.flow.tops[total] - GAP - ui.available_height()).max(0.);
            scroll = scroll.vertical_scroll_offset(self.flow.tops[self.selected].min(last_top));
            ui.ctx().request_repaint();
        }
        scroll.show_viewport(ui, |ui, viewport| {
            let width = viewport.width().min(MAX_WIDTH);
            let origin = ui.max_rect().min + vec2((viewport.width() - width) * 0.5, 0.);
            let first = self.flow.tops.partition_point(|&top| top <= viewport.top())
                .saturating_sub(1).min(total - 1);
            let mut picked = None;
            for i in first..total {
                let top = self.flow.tops[i];
                if top >= viewport.bottom() { break; }
                let rect = Rect::from_min_size(origin + vec2(0., top), vec2(width, viewport.height()));
                let mut child = ui.new_child(UiBuilder::new().id_salt(("cell", i))
                    .max_rect(rect).layout(Layout::top_down(Align::Min)));
                let response = self.cells[i].card(&mut child, i, self.selected == i);
                self.flow.measure(i, response.rect.height());
                if response.contains_pointer() && ui.input(|input| input.pointer.primary_clicked()) {
                    picked = Some(i);
                }
            }
            ui.set_min_height(self.flow.tops[total] - GAP);
            // Keep an explicit selection while it remains visible, including near the end
            // where the scroll area clamps the requested top to the final viewport.
            let selected_gone = self.flow.tops[self.selected + 1] - GAP <= viewport.top()
                || self.flow.tops[self.selected] >= viewport.bottom();
            if jumping && selected_gone && picked.is_none() {
                // A newly measured long predecessor can push a near-end target below the fold.
                // Keep its identity for the corrected jump rather than selecting that predecessor.
                self.flow.jump = true;
                ui.ctx().request_repaint();
                return;
            }
            let visible = if self.flow.tops[first + 1] - GAP <= viewport.top() {
                (first + 1).min(total - 1)
            } else { first };
            if let Some(i) = picked.or_else(|| selected_gone.then_some(visible))
                && i != self.selected {
                self.selected = i;
                self.flow.reveal_outline = true;
                ui.ctx().request_repaint();
            }
        });
    }
}

impl Cell {
    fn card(&self, ui: &mut Ui, index: usize, selected: bool) -> egui::Response {
        let accent = ui.visuals().hyperlink_color;
        let edge = if selected { accent } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
        let fill = if selected {
            accent.gamma_multiply(if ui.visuals().dark_mode { 0.09 } else { 0.045 })
        } else if matches!(self.kind, Kind::Code) {
            ui.visuals().faint_bg_color
        } else {
            ui.visuals().panel_fill
        };
        Frame::new().inner_margin(12).corner_radius(10).fill(fill).stroke(Stroke::new(1., edge))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(8., 6.);
                ui.horizontal(|ui| {
                    let color = if selected { accent } else { ui.visuals().weak_text_color() };
                    ui.label(kit::icon(self.kind.icon()).color(color));
                    ui.label(kit::emphasis(format!("{:02}  {}", index + 1, self.kind.label()), 14.).color(color));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !self.text.is_empty()
                            && kit::tool(ui, icons::COPY, tr!("Copy visible source", "复制可见内容")).clicked() {
                            ui.ctx().copy_text(self.text.clone());
                        }
                    });
                });
                if self.redacted {
                    ui.label(tr!("Possible credentials. This cell is hidden.", "此单元可能包含凭据，已隐藏。"));
                } else if self.text.is_empty() {
                    kit::muted(ui, tr!("Empty cell", "空单元"));
                } else {
                    if self.clipped {
                        kit::muted(ui, tr!("Showing the first 16 KiB of this cell.", "仅显示此单元开头的 16 KiB。"));
                    }
                    let mut text = RichText::new(&self.text).size(14.);
                    if matches!(self.kind, Kind::Code) { text = text.monospace(); }
                    ui.add(Label::new(text).selectable(true).wrap());
                }
            }).response
    }
}
