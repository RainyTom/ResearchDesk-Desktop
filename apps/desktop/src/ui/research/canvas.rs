//! A private, free-form map. Its links are associations, not plan ancestry or grants.
mod model;
mod picker;
mod session;
mod surface;
#[cfg(test)]
mod tests;

use crate::{
    desk::Desk,
    flow::research::Project,
    ui::kit::{self, icons},
};
use egui::{vec2, Key, Modifiers, Rect, Ui};
use model::{Book, Content, Id, Map, LIMIT};
use picker::Picker;
use rd_core::{tr, trf, ProjectId, WorkspaceId};
use session::{Journal, Receipt, Request};
use surface::View;
use tokio::sync::oneshot::error::TryRecvError;

#[derive(Default)]
pub(super) struct Canvas {
    binding: Option<(WorkspaceId, ProjectId)>,
    journal: Option<Journal>,
    receipt: Option<Receipt>,
    sheet: Option<Sheet>,
    failed: bool,
}

impl Canvas {
    fn submit(&mut self, ui: &Ui, cx: &Desk) {
        let request = match &self.sheet {
            Some(sheet) => Request::Save(sheet.book.clone()),
            None => Request::Load(cx.key()),
        };
        // Every save includes the entire current revision, so only its latest receipt matters.
        let journal = self
            .journal
            .get_or_insert_with(|| Journal::start(cx, ui.ctx()));
        self.receipt = journal.push(request);
        self.failed = self.receipt.is_none();
    }

    pub(super) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project) {
        if !cx.has_project() {
            kit::muted(
                ui,
                tr!(
                    "Open a project to use its canvas.",
                    "请先打开课题，再使用画布。"
                ),
            );
            return;
        }
        let binding = (cx.workspace_id, cx.project_id);
        if self.binding != Some(binding) {
            self.binding = Some(binding);
            self.sheet = None;
            self.submit(ui, cx);
        }
        if let Some(rx) = &mut self.receipt {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                reply => {
                    self.receipt = None;
                    match reply {
                        Ok(Ok(Some(book))) if book.scope == cx.key() => {
                            self.sheet = Some(Sheet::open(book))
                        }
                        Ok(Ok(None)) => {}
                        _ => self.failed = true,
                    }
                }
            }
        }
        if self.failed {
            let message = if self.sheet.is_some() {
                tr!(
                    "Not saved. Retry before switching projects.",
                    "未保存，请在切换课题前重试。"
                )
            } else {
                tr!(
                    "Canvas unavailable. The saved version is unchanged.",
                    "画布暂时无法读取，已保留原记录。"
                )
            };
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, message);
                if kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Retry", "重试")).clicked() {
                    self.submit(ui, cx);
                }
            });
        }
        let Some(sheet) = &mut self.sheet else {
            if !self.failed {
                ui.spinner();
            }
            return;
        };
        ui.push_id(("research-canvas", binding), |ui| {
            sheet.show(ui, cx, prefs, self.receipt.is_some())
        });
        if std::mem::take(&mut sheet.changed) {
            self.submit(ui, cx);
            ui.ctx().request_repaint();
        }
    }
}

#[derive(Default)]
struct Edit {
    id: Option<Id>,
    text: String,
    at: Option<[f32; 2]>,
    focus: bool,
}

struct Sheet {
    book: Book,
    view: View,
    fit: bool,
    selected: Option<Id>,
    linking: bool,
    removing: bool,
    edit: Option<Edit>,
    picker: Option<Picker>,
    changed: bool,
    dragging: Option<Id>,
}

impl Sheet {
    fn open(book: Book) -> Self {
        let empty = book.map.cards.is_empty();
        Self {
            book,
            view: View::default(),
            fit: true,
            selected: None,
            linking: false,
            removing: false,
            edit: empty.then(Edit::default),
            picker: None,
            changed: false,
            dragging: None,
        }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project, saving: bool) {
        let empty = self.book.map.cards.is_empty();
        if ui.is_enabled()
            && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()))
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            if self.removing || self.linking {
                self.removing = false;
                self.linking = false;
            } else if self.picker.is_some() {
                self.picker = None;
            } else if self.edit.is_some() && !empty {
                self.edit = None;
            } else {
                self.selected = None;
            }
        }
        let narrow = ui.available_width() < 540.;
        let add_idea = tr!("New idea", "新建想法");
        let (icon, material) = if self.picker.is_some() {
            (icons::X, tr!("Close materials", "收起材料"))
        } else {
            (icons::BOOKMARK, tr!("Add material", "添加材料"))
        };
        ui.horizontal(|ui| {
            ui.label(kit::emphasis(tr!("Canvas", "画布"), 20.));
            let gap = ui.spacing().item_spacing.x;
            let undo_width = if self.book.previous.is_some() {
                30. + gap
            } else {
                0.
            };
            let action_width = |glyph, label: &str| {
                kit::text_width(ui, kit::icon(glyph))
                    + kit::text_width(ui, label.into())
                    + 2. * ui.spacing().button_padding.x
                    + 7.
                    + gap
            };
            let new_width = action_width(icons::PLUS, add_idea);
            let material_width = action_width(icon, material);
            if saving {
                ui.spinner();
            } else if !empty {
                let stats = trf!(
                    "{} cards · {} links",
                    "{} 张卡片 · {} 条连线",
                    self.book.map.cards.len(),
                    self.book.map.links.len()
                );
                if ui.available_width()
                    >= undo_width
                        + new_width
                        + material_width
                        + kit::text_width(ui, egui::RichText::new(&stats).small())
                        + gap
                {
                    kit::muted(ui, &stats);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.book.previous.is_some() && (self.edit.is_none() || empty) {
                    let undo = tr!(
                        "Swap with the previous version",
                        "切换到上一版本，再次点击可还原"
                    );
                    if kit::tool(ui, icons::ARROW_COUNTER_CLOCKWISE, undo).clicked() {
                        self.book.swap_previous();
                        self.changed = true;
                        self.fit = true;
                        self.select(None);
                        self.picker = None;
                        if self.book.map.cards.is_empty() {
                            self.edit = Some(Edit::default());
                        } else if self.edit.as_ref().is_some_and(|e| e.text.trim().is_empty()) {
                            self.edit = None;
                        }
                    }
                }
                if !empty && self.edit.is_none() {
                    let new = if ui.available_width() >= new_width + 30. {
                        kit::primary(ui, icons::PLUS, add_idea)
                    } else {
                        kit::tool(ui, icons::PLUS, add_idea)
                    };
                    if new.clicked() {
                        self.begin_edit(None, None);
                    }
                    let compact = ui.available_width() + gap < material_width;
                    if command(ui, compact, icon, material) {
                        self.picker = if self.picker.is_none() {
                            Some(Picker::default())
                        } else {
                            None
                        };
                        self.linking = false;
                        self.removing = false;
                    }
                }
            });
        });
        ui.separator();
        if self.book.map.cards.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("start")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let margin = ((ui.available_width() - 620.) * 0.5).max(0.);
                    ui.add_space((ui.available_height() * 0.05).min(34.));
                    ui.horizontal_top(|ui| {
                        ui.add_space(margin);
                        ui.vertical(|ui| {
                            ui.set_max_width(ui.available_width().min(620.));
                            ui.label(kit::emphasis(tr!("First idea", "第一个想法"), 17.));
                            ui.add_space(4.);
                            self.editor(ui, prefs, true);
                            if !self.book.map.cards.is_empty() {
                                return;
                            }
                            ui.add_space(12.);
                            ui.label(kit::emphasis(
                                tr!("Or add a project source", "或添加课题材料"),
                                16.,
                            ));
                            if let Some(content) = self.picker.get_or_insert_default().show(ui, cx)
                            {
                                self.add(content, None);
                                if self.edit.as_ref().is_some_and(|e| e.text.trim().is_empty()) {
                                    self.edit = None;
                                }
                            }
                        });
                    });
                });
            return;
        }
        if self.edit.is_some() {
            self.editor(ui, prefs, false);
        } else if let Some(picker) = &mut self.picker {
            if let Some(content) = picker.show(ui, cx) {
                self.add(content, None);
            }
        } else {
            self.controls(ui, cx, narrow);
        }
        ui.add_space(8.);
        self.surface(ui, cx);
    }

    fn controls(&mut self, ui: &mut Ui, cx: &mut Desk, narrow: bool) {
        ui.horizontal_wrapped(|ui| {
            if self.removing {
                ui.label(tr!("Remove this card and its links?", "移除卡片及其连线？"));
                if kit::action(ui, icons::TRASH, tr!("Remove", "移除")).clicked() {
                    if let Some(id) = self.selected {
                        self.book.remove(id);
                        self.changed = true;
                        self.select(None);
                        if self.book.map.cards.is_empty() {
                            self.edit = Some(Edit::default());
                            self.view = View::default();
                        }
                    }
                }
                if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                    self.removing = false;
                }
                return;
            }
            if self.linking {
                if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                    self.linking = false;
                }
                kit::muted(
                    ui,
                    tr!(
                        "Pick another card to connect or disconnect.",
                        "点击另一张卡片，连接或断开。"
                    ),
                );
                return;
            }
            if kit::tool(ui, icons::MINUS, tr!("Zoom out", "缩小")).clicked() {
                self.view.scale(1. / 1.2);
            }
            if ui
                .button(format!("{:.0}%", self.view.zoom * 100.))
                .on_hover_text(tr!("Actual size", "实际大小"))
                .clicked()
            {
                self.view.zoom = 1.;
            }
            if kit::tool(ui, icons::PLUS, tr!("Zoom in", "放大")).clicked() {
                self.view.scale(1.2);
            }
            if command(
                ui,
                narrow,
                icons::ARROWS_OUT_LINE_HORIZONTAL,
                tr!("Fit all", "适应画布"),
            ) {
                self.fit = true;
            }
            if let Some(id) = self.selected {
                ui.separator();
                let card = &self.book.map.cards[&id];
                match card.content.as_ref() {
                    Content::Idea(_) => {
                        if command(ui, narrow, icons::PENCIL_SIMPLE, tr!("Edit", "编辑")) {
                            self.begin_edit(Some(id), None);
                        }
                    }
                    Content::Paper { sha: None, .. } => {}
                    _ => {
                        if command(ui, narrow, icons::BOOK_OPEN, tr!("Open source", "查看出处"))
                        {
                            self.activate(cx, id);
                        }
                    }
                }
                if self.book.map.cards.len() > 1
                    && command(ui, narrow, icons::LINK, tr!("Link / unlink", "连接或断开"))
                {
                    self.linking = true;
                }
                if kit::tool(ui, icons::TRASH, tr!("Remove card", "移除卡片")).clicked() {
                    self.removing = true;
                }
            } else if !narrow {
                kit::muted(
                    ui,
                    tr!(
                        "Drag to pan · Scroll to zoom · Double-click to add",
                        "拖动平移 · 滚轮缩放 · 双击空白处添加"
                    ),
                );
            }
        });
    }

    fn select(&mut self, id: Option<Id>) {
        self.selected = id;
        self.linking = false;
        self.removing = false;
    }

    fn activate(&mut self, cx: &mut Desk, id: Id) {
        let content = &self.book.map.cards[&id].content;
        if let Some(source) = content.anchor() {
            cx.open_source(source);
        } else if matches!(content.as_ref(), Content::Idea(_)) {
            self.begin_edit(Some(id), None);
        } else {
            cx.status(tr!(
                "This card has no pinned PDF.",
                "此卡片没有绑定 PDF 版本。"
            ));
        }
    }

    fn begin_edit(&mut self, id: Option<Id>, at: Option<[f32; 2]>) {
        let text = id
            .map(|id| self.book.map.cards[&id].content.text().to_owned())
            .unwrap_or_default();
        self.edit = Some(Edit {
            id,
            text,
            at,
            focus: true,
        });
        self.picker = None;
        self.linking = false;
        self.removing = false;
    }

    fn editor(&mut self, ui: &mut Ui, prefs: &Project, empty: bool) {
        let edit = self.edit.get_or_insert_default();
        let mut save = false;
        let mut cancel = false;
        ui.scope(|ui| {
            let field_id = ui.make_persistent_id(("idea-text", edit.id));
            save = super::assistant::local_save_key(ui, &[field_id]);
            let response = egui::ScrollArea::vertical()
                .id_salt(("idea", edit.id))
                .max_height(108.)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut edit.text)
                            .id(field_id)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text(tr!(
                                "An observation, a question, a possible explanation…",
                                "一条观察、一个问题，或一种可能的解释…"
                            )),
                    )
                })
                .inner;
            if std::mem::take(&mut edit.focus) {
                response.request_focus();
            }
            let ready = !edit.text.trim().is_empty();
            save &= ready;
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                let label = if edit.id.is_some() {
                    tr!("Save", "保存")
                } else {
                    tr!("Add idea", "添加想法")
                };
                save |= ui
                    .add_enabled_ui(ready, |ui| kit::primary(ui, icons::CHECK, label))
                    .inner
                    .on_hover_text("Ctrl+Enter")
                    .clicked();
                if !empty && kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                    cancel = true;
                }
                if !ready
                    && edit.id.is_none()
                    && !prefs.question.trim().is_empty()
                    && kit::action(
                        ui,
                        icons::LIGHTBULB,
                        tr!("Use project question", "填入课题问题"),
                    )
                    .clicked()
                {
                    edit.text.clone_from(&prefs.question);
                    edit.focus = true;
                }
            });
        });
        if save {
            let edit = self.edit.take().unwrap();
            if let Some(id) = edit.id {
                self.book.edit(id, edit.text);
                self.changed = true;
            } else {
                self.add(Content::Idea(edit.text), edit.at);
            }
        } else if cancel {
            self.edit = None;
        }
    }

    fn add(&mut self, content: Content, at: Option<[f32; 2]>) {
        let pos = at.unwrap_or_else(|| self.view.free_space(&self.book.map, self.selected));
        let id = self.book.insert(content, pos);
        self.select(Some(id));
        self.picker = None;
        self.fit = at.is_none();
        self.changed = true;
    }
}

fn command(ui: &mut Ui, narrow: bool, icon: &'static str, name: &str) -> bool {
    if narrow {
        kit::tool(ui, icon, name)
    } else {
        kit::action(ui, icon, name)
    }
    .clicked()
}
