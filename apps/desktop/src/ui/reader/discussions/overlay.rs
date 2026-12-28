use super::super::canvas::project;
use super::{
    reflow, tr, trf, Discussion, HashSet, PageLayout, ProjectId, Rect, Revision, Source, TaskId,
    Turns, Ui, WorkspaceId,
};
use egui::{pos2, vec2, Align2, Color32, FontId, Sense, StrokeKind};
use rd_core::Rect10000;
use std::sync::{Arc, Weak};

pub(in crate::ui::reader) const GUTTER: f32 = 26.;
const STEP: f32 = 24.;

pub(super) struct Mark {
    pub(super) row: usize,
    pub(super) idx: usize,
    pub(super) region: Option<Rect10000>,
    paint: bool,
}

/// Bound to the worker's immutable page, never to OCR, a manual edit or a translated sheet.
pub(in crate::ui::reader) struct PageLinks {
    native: Arc<PageLayout>,
    snapshot: Weak<Vec<Discussion>>,
    scope: Option<(WorkspaceId, Option<ProjectId>, Revision)>,
    pub(super) marks: Vec<Mark>,
}

impl PageLinks {
    pub(in crate::ui::reader) fn new(native: Arc<PageLayout>) -> Self {
        Self {
            native,
            snapshot: Weak::new(),
            scope: None,
            marks: Vec::new(),
        }
    }

    pub(in crate::ui::reader) fn refresh(&mut self, turns: &Turns) {
        let scope = Some((turns.workspace, turns.project, turns.sha));
        if self.scope == scope && self.snapshot.as_ptr() == Arc::as_ptr(&turns.rows) {
            return;
        }
        self.scope = scope;
        self.snapshot = Arc::downgrade(&turns.rows);
        self.marks.clear();
        let page = &self.native;
        if page.sha != turns.sha {
            return;
        }
        let mut regions = None;
        let mut seen = HashSet::new();
        for row in 0..turns.rows.len() {
            for (idx, anchor, n) in turns.anchors(row) {
                if n != page.page {
                    continue;
                }
                let Source::Pdf { boxes, .. } = &anchor.source else {
                    continue;
                };
                let Some(original) = page.at_boxes(boxes.clone()) else {
                    continue;
                };
                if original.needs_review || original.excerpt != anchor.excerpt {
                    continue;
                }
                let region = reflow::caption_label(&anchor.excerpt).and_then(|_| {
                    let crops = regions.get_or_insert_with(|| reflow::caption_regions(page));
                    crops.iter().find_map(|&(line, crop)| {
                        rd_reader::intersects(boxes[0], line).then_some(crop)
                    })
                });
                // Citing the same passage in many turns must not progressively obscure the PDF.
                self.marks.push(Mark {
                    row,
                    idx,
                    region,
                    paint: seen.insert(boxes.as_slice()),
                });
            }
        }
    }

    pub(in crate::ui::reader) fn visible(&self) -> bool {
        !self.marks.is_empty()
    }

    pub(in crate::ui::reader) fn paint(
        &self,
        ui: &Ui,
        pane: Rect,
        sheet: Rect,
        turns: &Turns,
    ) -> Vec<TaskId> {
        let mut selected = Vec::new();
        if self.marks.is_empty() || pane.height() < STEP {
            return selected;
        }
        let p = ui.painter().with_clip_rect(pane);
        let ink = Color32::from_rgba_unmultiplied(0, 148, 136, 37);
        let outline = Color32::from_rgba_unmultiplied(0, 129, 119, 170);
        let mut slots = Vec::new();
        for mark in &self.marks {
            let anchor = &turns.rows[mark.row].anchors[mark.idx];
            let Source::Pdf { boxes, .. } = &anchor.source else {
                continue;
            };
            let mut add_badge = |r: Rect| {
                let y = r.intersect(pane).center().y;
                let slot = ((y - pane.top()) / STEP)
                    .floor()
                    .min((pane.height() / STEP).floor() - 1.);
                slots.push((slot as usize, mark.row));
            };
            let mut placed = false;
            for &b in boxes {
                let r = project(sheet, b);
                if !p.clip_rect().intersects(r) {
                    continue;
                }
                if mark.paint {
                    p.rect_filled(r, 0.5, ink);
                }
                if !placed {
                    add_badge(r);
                    placed = true;
                }
            }
            if let Some(image) = mark.region {
                let r = project(sheet, image);
                if p.clip_rect().intersects(r) {
                    if mark.paint {
                        p.rect_stroke(r, 1., (1.5, outline), StrokeKind::Inside);
                    }
                    add_badge(r);
                }
            }
        }
        slots.sort_unstable();
        slots.dedup();
        for group in slots.chunk_by(|a, b| a.0 == b.0) {
            let (slot, row) = group[0];
            let first = &turns.rows[row];
            let center = pos2(
                pane.left() - GUTTER / 2. - 2.,
                pane.top() + (slot as f32 + 0.5) * STEP,
            );
            let hit = Rect::from_center_size(center, vec2(22., 22.));
            let id = ui.make_persistent_id((
                "pdf-discussion",
                turns.sha,
                self.native.page,
                slot,
                first.id,
            ));
            let response = ui
                .interact(hit, id, Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let count = group.len();
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    ui.is_enabled(),
                    false,
                    trf!("Linked discussions: {count}", "关联讨论：{count}"),
                )
            });
            let color = if response.hovered() || response.has_focus() {
                Color32::from_rgb(0, 94, 92)
            } else {
                Color32::from_rgb(12, 126, 118)
            };
            let face = hit.shrink2(vec2(1., 2.));
            ui.painter().rect_filled(face, 6., color);
            ui.painter().line_segment(
                [
                    face.left_bottom() + vec2(4., 0.),
                    face.left_bottom() + vec2(3., 2.),
                ],
                (2., color),
            );
            let number = if count > 9 {
                "9+".to_owned()
            } else {
                count.to_string()
            };
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                number,
                FontId::proportional(12.),
                Color32::WHITE,
            );
            if response.clicked() {
                selected.extend(group.iter().map(|&(_, row)| turns.rows[row].id));
            }
            response.on_hover_ui(|ui| {
                let width = (ui.ctx().content_rect().width() - 42.).clamp(145., 450.);
                ui.set_max_width(width);
                for &(_, row) in group.iter().take(3) {
                    let turn = &turns.rows[row];
                    for (text, rows) in [
                        (egui::RichText::new(&turn.query).strong(), 2),
                        (egui::RichText::new(&turn.answer), 5),
                    ] {
                        let label = crate::ui::kit::caption(ui, text, width, rows);
                        ui.add(egui::Label::new(label).show_tooltip_when_elided(false));
                    }
                }
                ui.weak(tr!("Open linked discussions", "查看关联讨论"));
            });
        }
        selected
    }
}
