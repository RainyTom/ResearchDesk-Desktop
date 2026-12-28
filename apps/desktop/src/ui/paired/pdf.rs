//! A read-only original beside the conversation. Its document lease, viewport and
//! navigation never touch the standalone reader or its saved position.
use crate::{
    desk::Desk,
    flow::discussions::Discussion,
    ui::kit::{self, icons},
};
use egui::{Color32, Rect, ScrollArea, Sense, Ui, Vec2, pos2, vec2};
use rd_core::{DeskError, ProjectId, Rect10000, Revision, Source, TaskId, WorkspaceId, tr, trf};
use rd_reader::DocumentInfo;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::oneshot;

mod load;
mod marks;
#[cfg(test)]
mod tests;
use load::Loaded;
use marks::{Mark, Marks};

#[derive(Default)]
pub(super) struct Viewer {
    view: Option<View>,
}

struct Target {
    workspace: WorkspaceId,
    project: Option<ProjectId>,
    path: PathBuf,
    sha: Revision,
    page: u32,
    boxes: Vec<Rect10000>,
    excerpt: String,
}

impl Target {
    fn precise(&self) -> bool {
        !self.boxes.is_empty() && !self.excerpt.trim().is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Backlink {
    row: usize,
    anchor: usize,
}

struct View {
    target: Arc<Target>,
    slot: usize,
    archived: bool,
    doc: Option<DocumentInfo>,
    page: u32,
    zoom: f32,
    pending: Option<Pending>,
    sheet: Option<Sheet>,
    error: Option<String>,
    choices: Vec<Backlink>,
    position: Option<Position>,
}

struct Pending {
    width: u32,
    rx: oneshot::Receiver<rd_core::Result<Loaded>>,
}

struct Sheet {
    width: u32,
    texture: egui::TextureHandle,
    marks: Arc<Marks>,
}

struct Position {
    sheet: Vec2,
    pane: Vec2,
    offset: Vec2,
}

impl Position {
    fn reflow(&self, marks: &Marks, sheet: Vec2, pane: Vec2) -> Vec2 {
        // A fitted page may be clamped at its edge with the passage far from its center.
        // Follow the passage until the reader deliberately scrolls away from it.
        if marks.items.first().is_some_and(|m| m.primary)
            && (self.offset - marks.initial_offset(self.sheet, self.pane))
                .abs()
                .max_elem()
                <= 1.
        {
            return marks.initial_offset(sheet, pane);
        }
        let center = (self.offset + self.pane * 0.5) / self.sheet;
        (center * sheet - pane * 0.5).clamp(Vec2::ZERO, (sheet - pane).max(Vec2::ZERO))
    }
}

impl Viewer {
    /// Returns a discussion only after the user selects a verified mark in the current scope.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        source: &Source,
        excerpt: &str,
    ) -> Option<TaskId> {
        let Source::Pdf { sha, page, boxes } = source else {
            self.view = None;
            return None;
        };
        let project = cx.has_project().then_some(cx.project_id);
        let current = self.view.as_ref().is_some_and(|v| {
            let t = &v.target;
            t.workspace == cx.workspace_id
                && t.project == project
                && t.sha == *sha
                && t.page == *page
                && t.excerpt == excerpt
                && t.boxes == *boxes
                && cx.papers.get(v.slot).is_some_and(|p| {
                    p.sha == Some(*sha)
                        && match &p.pdf {
                            Some(path) => !v.archived && path == &t.path,
                            None => v.archived,
                        }
                })
        });
        if !current {
            // Dropping the receiver cancels the old load, even for another passage on this page.
            self.view = None;
            let Some(slot) = cx.papers.iter().position(|p| p.sha == Some(*sha)) else {
                ui.weak(tr!(
                    "This PDF version is no longer in the library.",
                    "文献库中已找不到此版本的 PDF。"
                ));
                return None;
            };
            let path = &cx.papers[slot].pdf;
            self.view = Some(View {
                target: Arc::new(Target {
                    workspace: cx.workspace_id,
                    project,
                    path: path.clone().unwrap_or_else(|| cx.store.object_path(*sha)),
                    sha: *sha,
                    page: *page,
                    boxes: boxes.clone(),
                    excerpt: excerpt.into(),
                }),
                slot,
                archived: path.is_none(),
                doc: None,
                page: *page,
                zoom: 1.,
                pending: None,
                sheet: None,
                error: None,
                choices: Vec::new(),
                position: None,
            });
        }
        self.view.as_mut()?.show(ui, cx)
    }
}

impl View {
    fn request(
        &mut self,
        ui: &Ui,
        cx: &Desk,
        width: u32,
        max_side: u32,
        rows: Arc<Vec<Discussion>>,
    ) {
        let ctx = ui.ctx().clone();
        let (tx, rx) = oneshot::channel();
        let target = self.target.clone();
        let doc = self.doc.clone();
        let page = self.page;
        let links = match &self.sheet {
            Some(sheet) => load::Links::Verified(sheet.marks.clone()),
            None => load::Links::New(rows),
        };
        cx.runtime.spawn_blocking(move || {
            let result = load::page(&target, doc, page, width, max_side, links, || {
                tx.is_closed()
            });
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
        self.pending = Some(Pending { width, rx });
    }

    fn receive(&mut self, ui: &Ui) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        let result = match pending.rx.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => Err(DeskError::Unavailable(
                tr!("The PDF task stopped. Try again.", "PDF 任务中断，请重试。").into(),
            )),
        };
        match result {
            Ok(loaded) => {
                self.doc = Some(loaded.doc);
                self.sheet = Some(Sheet {
                    width: pending.width,
                    texture: ui.ctx().load_texture(
                        "paired-original",
                        loaded.image,
                        egui::TextureOptions::LINEAR,
                    ),
                    marks: loaded.marks,
                });
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.pending = None;
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut Desk) -> Option<TaskId> {
        self.receive(ui);
        let rows = self
            .target
            .precise()
            .then(|| cx.paper_discussions(ui.ctx(), self.target.sha));
        if let Some(rows) = &rows
            && self
                .sheet
                .as_ref()
                .is_some_and(|s| !Arc::ptr_eq(rows, &s.marks.rows) && **rows != *s.marks.rows)
        {
            self.sheet = None;
            self.choices.clear();
        }
        let selected = self.toolbar(ui);
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button(tr!("Retry", "重试")).clicked() {
                self.error = None;
                ui.ctx().request_repaint();
            }
            return None;
        }
        let max_side = ui.input(|i| i.max_texture_side.min(4096) as u32);
        let pane = ui.available_size().max(Vec2::splat(1.));
        let display_width = pane.x * self.zoom;
        // Quantize raster size, not display width. Keep the last sharp page during a drag.
        let width = ((display_width * ui.ctx().pixels_per_point()).ceil() as u32)
            .clamp(896, 2560)
            .next_multiple_of(128)
            .min(max_side);
        if self.pending.is_none() && self.sheet.as_ref().is_none_or(|s| s.width != width) {
            self.request(ui, cx, width, max_side, rows.unwrap_or_default());
        }
        let Some(sheet) = &self.sheet else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(tr!("Reading original…", "正在读取原文…"));
            });
            return None;
        };
        let chosen = selected.or_else(|| sheet.marks.choose(ui, &mut self.choices));
        let pane = ui.available_size().max(Vec2::splat(1.));
        let pixels = sheet.texture.resolution_vec2();
        let size = vec2(display_width, display_width * pixels.y / pixels.x);
        let mut scroll = ScrollArea::both()
            .id_salt(("paired-pdf", self.target.sha, self.page))
            .auto_shrink(false)
            .min_scrolled_height(1.)
            .min_scrolled_width(1.);
        if let Some(old) = &self.position {
            if old.sheet != size || old.pane != pane {
                scroll = scroll.scroll_offset(old.reflow(&sheet.marks, size, pane));
            }
        } else {
            scroll = scroll.scroll_offset(sheet.marks.initial_offset(size, pane));
        }
        let out = scroll.show(ui, |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            ui.painter().image(
                sheet.texture.id(),
                rect,
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                Color32::WHITE,
            );
            sheet.marks.paint(ui, rect, response, &mut self.choices)
        });
        self.position = Some(Position {
            sheet: size,
            pane,
            offset: out.state.clamped_offset(),
        });
        let link = chosen.or(out.inner)?;
        let row = &sheet.marks.rows[link.row];
        if !cx.discussion_is_current(row, self.target.sha) {
            return None;
        }
        cx.paired = Some((
            Some(row.id),
            row.anchors[link.anchor].source.clone(),
            row.anchors[link.anchor].excerpt.clone(),
        ));
        Some(row.id)
    }

    fn toolbar(&mut self, ui: &mut Ui) -> Option<Backlink> {
        let pages = self.doc.as_ref()?.pages;
        let mut page = self.page;
        let mut selected = None;
        let narrow = ui.available_width() < 370.;
        let mut page_controls = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.spacing_mut().button_padding.x = 5.;
            if ui
                .add_enabled_ui(page > 1, |ui| {
                    kit::tool(ui, icons::CARET_LEFT, tr!("Previous page", "上一页"))
                })
                .inner
                .clicked()
            {
                page -= 1;
            }
            ui.add(egui::DragValue::new(&mut page).range(1..=pages).speed(0.2))
                .accessible_name(tr!("Page number", "页码"));
            ui.label(egui::RichText::new(format!("/ {pages}")).size(13.5).weak());
            if ui
                .add_enabled_ui(page < pages, |ui| {
                    kit::tool(ui, icons::CARET_RIGHT, tr!("Next page", "下一页"))
                })
                .inner
                .clicked()
            {
                page += 1;
            }
            if kit::tool(ui, icons::CROSSHAIR, tr!("Return to citation", "回到引文")).clicked()
            {
                page = self.target.page;
                self.position = None;
            }
        };
        if narrow {
            ui.horizontal_wrapped(&mut page_controls);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.spacing_mut().button_padding.x = 5.;
            if !narrow {
                page_controls(ui);
                ui.add_space(7.);
            }
            if kit::tool(ui, icons::MAGNIFYING_GLASS_MINUS, tr!("Zoom out", "缩小")).clicked() {
                self.zoom = (self.zoom / 1.25).max(1.);
            }
            ui.label(kit::emphasis(format!("{:.0}%", self.zoom * 100.), 14.));
            if kit::tool(ui, icons::MAGNIFYING_GLASS_PLUS, tr!("Zoom in", "放大")).clicked() {
                self.zoom = (self.zoom * 1.25).min(4.);
            }
            if kit::tool(
                ui,
                icons::ARROWS_OUT_LINE_HORIZONTAL,
                tr!("Fit width", "适宽"),
            )
            .clicked()
            {
                self.zoom = 1.;
            }
            if !self.target.precise() {
                ui.weak(tr!("Page only", "仅定位到页"));
            } else if let Some(sheet) = &self.sheet {
                selected = sheet.marks.tag(ui, &mut self.choices);
            }
        });
        if self.page != page {
            self.page = page;
            self.pending = None;
            self.sheet = None;
            self.position = None;
            self.error = None;
            self.choices.clear();
        }
        selected
    }
}
