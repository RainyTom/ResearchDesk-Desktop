//! Side-by-side review of exact UTF-8 line spans. Display formatting is not merged.

use std::{ops::Range, sync::Arc};

use egui::{
    cache::{ComputerMut, FrameCache},
    Color32, Frame, Label, RichText, ScrollArea, Ui,
};
use rd_core::{tr, trf};
use similar::{DiffTag, TextDiff};

struct Hunk {
    old_bytes: Range<usize>,
    new_bytes: Range<usize>,
    old_line: usize,
    new_line: usize,
}

/// Borrow two immutable snapshots; retain only byte ranges and one-based line numbers.
pub struct LineReview<'a> {
    before: &'a str,
    after: &'a str,
    hunks: Arc<[Hunk]>,
}

impl<'a> LineReview<'a> {
    /// Compute one independently selectable hunk per contiguous group of changed lines.
    pub fn new(before: &'a str, after: &'a str) -> Self {
        let diff = TextDiff::from_lines(before, after);
        let mut old = diff.iter_old_slices();
        let mut new = diff.iter_new_slices();
        let mut a = 0;
        let mut b = 0;
        let mut hunks = Vec::new();
        for op in diff.ops() {
            let old_lines = op.old_range();
            let new_lines = op.new_range();
            let a_end = a + old
                .by_ref()
                .take(old_lines.len())
                .map(str::len)
                .sum::<usize>();
            let b_end = b + new
                .by_ref()
                .take(new_lines.len())
                .map(str::len)
                .sum::<usize>();
            if op.tag() != DiffTag::Equal {
                hunks.push(Hunk {
                    old_bytes: a..a_end,
                    new_bytes: b..b_end,
                    old_line: old_lines.start + 1,
                    new_line: new_lines.start + 1,
                });
            }
            a = a_end;
            b = b_end;
        }
        Self {
            before,
            after,
            hunks: hunks.into(),
        }
    }

    fn cached(ui: &Ui, before: &'a str, after: &'a str) -> Self {
        // FrameCache evicts hidden proposals. Never store manuscript text in UI data.
        let hunks = ui.memory_mut(|memory| {
            Arc::clone(
                memory
                    .caches
                    .cache::<FrameCache<Arc<[Hunk]>, ComputeHunks>>()
                    .get((before, after)),
            )
        });
        Self {
            before,
            after,
            hunks,
        }
    }

    /// Build a new string from checked hunks only. Missing choices mean keep original.
    pub fn merged(&self, accepted: &[bool]) -> String {
        let mut output = String::with_capacity(self.before.len());
        let mut from = 0;
        for (hunk, &use_new) in self.hunks.iter().zip(accepted) {
            if use_new {
                output.push_str(&self.before[from..hunk.old_bytes.start]);
                output.push_str(&self.after[hunk.new_bytes.clone()]);
                from = hunk.old_bytes.end;
            }
        }
        output.push_str(&self.before[from..]);
        output
    }

    fn show(&self, ui: &mut Ui, mut choices: Option<&mut [bool]>) {
        if self.hunks.is_empty() {
            ui.weak(tr!("No text changes", "正文没有变化"));
            return;
        }
        let wide = ui.available_width() >= 480.0;
        if wide {
            ui.columns(2, |cols| {
                cols[0].strong(tr!("Current", "当前内容"));
                cols[1].strong(tr!("Proposed", "建议内容"));
            });
        }
        for (index, hunk) in self.hunks.iter().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.weak(trf!(
                        "Change {} of {}",
                        "改动 {} / {}",
                        index + 1,
                        self.hunks.len()
                    ));
                    if let Some(checks) = choices.as_deref_mut() {
                        ui.checkbox(&mut checks[index], tr!("Accept change", "采用此处"));
                    }
                });
                let before = &self.before[hunk.old_bytes.clone()];
                let after = &self.after[hunk.new_bytes.clone()];
                if wide {
                    ui.columns(2, |cols| {
                        side(&mut cols[0], before, hunk.old_line, false);
                        side(&mut cols[1], after, hunk.new_line, true);
                    });
                } else {
                    side(ui, before, hunk.old_line, false);
                    side(ui, after, hunk.new_line, true);
                }
            });
            if index + 1 < self.hunks.len() {
                ui.separator();
            }
        }
    }
}

#[derive(Default)]
struct ComputeHunks;

impl ComputerMut<(&str, &str), Arc<[Hunk]>> for ComputeHunks {
    fn compute(&mut self, (before, after): (&str, &str)) -> Arc<[Hunk]> {
        LineReview::new(before, after).hunks
    }
}

fn side(ui: &mut Ui, source: &str, first: usize, added: bool) {
    let (sign, tint) = if added {
        ("+", [37, 168, 123])
    } else {
        ("−", [212, 77, 84])
    };
    let [r, g, b] = tint;
    let bg = Color32::from_rgba_unmultiplied(r, g, b, if ui.visuals().dark_mode { 36 } else { 22 });
    Frame::NONE
        .fill(bg)
        .inner_margin(6)
        .corner_radius(4)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if source.is_empty() {
                ui.weak(if added {
                    tr!("Delete this text", "删除这段")
                } else {
                    tr!("Insert here", "在此插入")
                });
                return;
            }
            for (index, line) in source.split_inclusive('\n').enumerate() {
                let (text, ending) = if let Some(content) = line.strip_suffix("\r\n") {
                    (content, "  CRLF")
                } else if let Some(content) = line.strip_suffix('\n') {
                    (content, "")
                } else {
                    (line, tr!("  [No final newline]", "  [无末尾换行]"))
                };
                ui.horizontal_top(|ui| {
                    ui.label(
                        RichText::new(format!("{sign} {}", first + index))
                            .small()
                            .weak(),
                    );
                    ui.vertical(|ui| {
                        if let Some(content) = text.strip_prefix('\u{feff}') {
                            ui.small("[UTF-8 BOM]");
                            ui.add(
                                Label::new(RichText::new(content).monospace())
                                    .wrap()
                                    .selectable(true),
                            );
                        } else {
                            ui.add(
                                Label::new(RichText::new(text).monospace())
                                    .wrap()
                                    .selectable(true),
                            );
                        }
                        if !ending.is_empty() {
                            ui.label(RichText::new(ending).small().weak());
                        }
                    });
                });
            }
        });
}

/// Review a proposal in its own UI scope. Supply a separate checkbox vector per proposal.
/// This only prepares text; the final change still needs a separate approval.
pub fn review(ui: &mut Ui, before: &str, after: &str, accepted: &mut Vec<bool>) -> String {
    let review = LineReview::cached(ui, before, after);
    accepted.resize(review.hunks.len(), false);
    if !accepted.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr!("Accept all", "全部采用")).clicked() {
                accepted.fill(true);
            }
            if ui
                .button(tr!("Keep all originals", "全部保留原文"))
                .clicked()
            {
                accepted.fill(false);
            }
            ui.weak(trf!(
                "Accepted {} of {}",
                "已采用 {} / {} 处",
                accepted.iter().filter(|&&v| v).count(),
                accepted.len()
            ));
        });
    }
    ScrollArea::vertical()
        .id_salt("proposal-diff")
        .max_height((ui.available_height() - 42.0).clamp(90.0, 480.0))
        .show(ui, |ui| review.show(ui, Some(accepted.as_mut_slice())));
    review.merged(accepted)
}

/// Render only the frozen changes in the approval panel, without editable choices.
pub(crate) fn preview(ui: &mut Ui, before: &str, after: &str) {
    LineReview::cached(ui, before, after).show(ui, None);
}
