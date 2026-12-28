//! Foreground modal rendering for one steward request. Pure presentation:
//! decisions return as events and never execute here.

use super::model::{AccessKind, Resolution, ReviewKind};
use super::{Phase, StewardState, portable_path};
use crate::{
    desk::Desk,
    ui::{
        approval,
        kit::{self, icons},
    },
};
use egui::{Button, Label, RichText, ScrollArea, Ui, vec2};
use rd_core::tr;

pub(super) enum ViewEvent {
    None,
    Cancel,
    Close,
    Reject,
    Approve,
    /// Restore this exact Trash entry by internal archive identity.
    RestoreEntry(rd_core::TaskId),
}

pub(super) fn render(ctx: &egui::Context, state: &mut StewardState, cx: &Desk) -> ViewEvent {
    let mut event = ViewEvent::None;
    let modal = approval::modal(
        ctx,
        egui::Id::unique(("steward-notes", state.generation)),
        false,
    )
    .show(ctx, |ui| {
        ui.set_width(approval::content_width(ctx, false));
        event = body(ui, state, cx);
    });
    if modal.should_close() {
        return match &state.phase {
            Phase::Loading | Phase::Review { .. } | Phase::Confirming { .. } => ViewEvent::Cancel,
            Phase::Saving { .. } => ViewEvent::None,
            Phase::Ready(_) | Phase::Finished { .. } => ViewEvent::Close,
        };
    }
    event
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).strong().size(19.)).wrap());
    ui.add_space(4.);
}

fn field(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).weak());
        ui.add(Label::new(value).wrap());
    });
}

fn scope_label(cx: &Desk, access: AccessKind) -> String {
    match access {
        AccessKind::Library => tr!("Library", "文库").into(),
        AccessKind::Project => {
            if cx.project_name.is_empty() {
                tr!("Project", "课题").into()
            } else {
                cx.project_name.clone()
            }
        }
        AccessKind::Report => tr!("Paper report", "论文报告").into(),
    }
}

/// Fixed footer row height reserved below every scrolling body, so the
/// decision buttons stay on screen at any viewport size.
const FOOTER_H: f32 = 34.;

/// Scrollable body height derived from the screen, not from
/// `ui.available_height()`: inside the modal Area the available height
/// reflects last frame's shrunken content size, which collapses the
/// scrollport to its 60px floor and never recovers. The budget also
/// avoids the absolute cursor position, which feeds back through modal
/// recentering between frames: it uses only the height consumed by the
/// rows above within this frame (relative to the content top), the
/// viewport height, a viewport-percentage cap, and `reserve` for the
/// fixed footer below. The modal therefore cannot extend offscreen and
/// the budget is stable frame to frame.
pub(super) fn scroll_budget(ui: &Ui, reserve: f32) -> f32 {
    let viewport_h = ui.ctx().content_rect().height();
    // Height consumed by heading/fields above, relative to this Ui's top:
    // independent of where the self-sizing modal happens to be centered.
    let consumed = ui.next_widget_position().y - ui.min_rect().top();
    // Modal chrome: screen gutters (2x16) + frame padding (2x22) + stroke.
    const CHROME: f32 = 77.;
    let by_screen = viewport_h - CHROME - consumed - reserve;
    by_screen.min(viewport_h * 0.65).clamp(60., 640.)
}

/// Minimum scrollport height. On compact viewports (<= 560px tall) the
/// floor is the full budget: header and footer keep their reserved rows
/// and the body gets every remaining pixel, so a short note is entirely
/// visible without relying on auto-shrink measurement. On taller
/// viewports the floor is a readable screenful (180px) and shorter
/// content shrinks toward it; long content scrolls inside the budget.
pub(super) fn scroll_floor(ui: &Ui, budget: f32) -> f32 {
    if ui.ctx().content_rect().height() <= 560. {
        budget
    } else {
        budget.min(180.)
    }
}

/// Full note text inside the caller's bounded scroll area. No truncation
/// and no per-frame reassembly: the text is handed to the label as-is and
/// reaches the reader by scrolling. Compact 12.5px monospace keeps a
/// short note on screen at compact heights, and trailing line breaks
/// (which would add a phantom empty row to the label's rect) are not
/// rendered.
fn text_body(ui: &mut Ui, title: &str, text: &str) {
    ui.strong(title);
    ui.add_space(2.);
    let text = text.trim_end_matches(['\n', '\r']);
    ui.add(Label::new(RichText::new(text).monospace().size(12.5)).wrap());
    ui.add_space(4.);
}

fn body(ui: &mut Ui, state: &StewardState, cx: &Desk) -> ViewEvent {
    match &state.phase {
        Phase::Loading => {
            heading(ui, tr!("Notes", "笔记"));
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("Searching your notes…", "正在搜索笔记…"));
            });
            ui.add_space(12.);
            if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                ViewEvent::Cancel
            } else {
                ViewEvent::None
            }
        }
        Phase::Confirming { .. } => {
            heading(ui, tr!("Notes", "笔记"));
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!(
                    "Checking the note again before applying…",
                    "应用前正在重新核对笔记…"
                ));
            });
            ui.add_space(12.);
            if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                ViewEvent::Cancel
            } else {
                ViewEvent::None
            }
        }
        Phase::Saving { .. } => {
            heading(ui, tr!("Notes", "笔记"));
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("Working…", "处理中…"));
            });
            ViewEvent::None
        }
        Phase::Finished { ok, message } => {
            heading(ui, tr!("Notes", "笔记"));
            if *ok {
                ui.label(message.as_str());
            } else {
                ui.colored_label(ui.visuals().warn_fg_color, message.as_str());
            }
            ui.add_space(12.);
            if ui
                .add(Button::new(tr!("Close", "关闭")).min_size(vec2(82., 34.)))
                .clicked()
            {
                ViewEvent::Close
            } else {
                ViewEvent::None
            }
        }
        Phase::Ready(resolution) => ready(ui, resolution, cx),
        Phase::Review { review, .. } => review_body(ui, review, cx),
    }
}

fn ready(ui: &mut Ui, resolution: &Resolution, cx: &Desk) -> ViewEvent {
    match resolution {
        Resolution::Message(message) => {
            heading(ui, tr!("Notes", "笔记"));
            ui.add(Label::new(message.as_str()).wrap());
            ui.add_space(12.);
            close_button(ui)
        }
        Resolution::Find(hits) => {
            heading(ui, tr!("Notes", "笔记"));
            if hits.is_empty() {
                ui.label(tr!(
                    "No matches in the current scope.",
                    "当前范围内没有匹配项"
                ));
            } else {
                let budget = scroll_budget(ui, FOOTER_H + 12.);
                ScrollArea::vertical()
                    .id_salt("steward-find")
                    .max_height(budget)
                    .min_scrolled_height(scroll_floor(ui, budget))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for hit in hits {
                            ui.strong(&hit.title);
                            let scope = match hit.access {
                                Some(access) => scope_label(cx, access),
                                None if hit.paper => tr!("Paper", "文献").into(),
                                None => String::new(),
                            };
                            let path = hit
                                .path
                                .as_ref()
                                .map(|path| portable_path(cx, path))
                                .unwrap_or_default();
                            let meta = [scope.as_str(), path.as_str()]
                                .iter()
                                .filter(|part| !part.is_empty())
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" · ");
                            if !meta.is_empty() {
                                ui.label(RichText::new(meta).weak());
                            }
                            if !hit.snippet.is_empty() {
                                ui.add(Label::new(hit.snippet.as_str()).wrap());
                            }
                            ui.separator();
                        }
                    });
            }
            ui.add_space(12.);
            close_button(ui)
        }
        Resolution::Read {
            title,
            path,
            access,
            text,
        } => {
            heading(ui, title);
            field(ui, tr!("Target", "目标"), &portable_path(cx, path));
            field(ui, tr!("Scope", "范围"), &scope_label(cx, *access));
            ui.add_space(8.);
            let budget = scroll_budget(ui, FOOTER_H + 20.);
            ScrollArea::vertical()
                .id_salt("steward-read")
                .max_height(budget)
                .min_scrolled_height(scroll_floor(ui, budget))
                .auto_shrink([false, true])
                .show(ui, |ui| text_body(ui, tr!("Note", "笔记"), text));
            ui.add_space(12.);
            close_button(ui)
        }
        Resolution::ListTrash(entries) => {
            heading(ui, tr!("Trash", "回收站"));
            let mut event = ViewEvent::None;
            if entries.is_empty() {
                ui.label(tr!("Trash is empty.", "回收站为空"));
            } else {
                let budget = scroll_budget(ui, FOOTER_H + 12.);
                ScrollArea::vertical()
                    .id_salt("steward-trash")
                    .max_height(budget)
                    .min_scrolled_height(scroll_floor(ui, budget))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for entry in entries {
                            ui.horizontal(|ui| {
                                ui.strong(&entry.title);
                                let restore = ui
                                    .add_enabled_ui(entry.available, |ui| {
                                        kit::action(ui, icons::CHECK, tr!("Restore", "恢复"))
                                    })
                                    .inner;
                                if restore.clicked() {
                                    event = ViewEvent::RestoreEntry(entry.item);
                                }
                            });
                            let state = if entry.available {
                                tr!("Ready to restore", "可恢复")
                            } else {
                                tr!("Copy unavailable", "副本不可用")
                            };
                            ui.label(
                                RichText::new(format!(
                                    "{} · {} · {} {}",
                                    portable_path(cx, &entry.path),
                                    state,
                                    tr!("SHA-256", "SHA-256"),
                                    &entry.revision.to_string()[..12]
                                ))
                                .weak(),
                            );
                            ui.separator();
                        }
                    });
            }
            ui.add_space(12.);
            if matches!(event, ViewEvent::None) {
                close_button(ui)
            } else {
                event
            }
        }
        Resolution::Review(_) => ViewEvent::None,
    }
}

fn close_button(ui: &mut Ui) -> ViewEvent {
    if ui
        .add(Button::new(tr!("Close", "关闭")).min_size(vec2(82., 34.)))
        .clicked()
    {
        ViewEvent::Close
    } else {
        ViewEvent::None
    }
}

fn review_body(ui: &mut Ui, review: &super::model::Review, cx: &Desk) -> ViewEvent {
    let (title, verb) = match review.kind {
        ReviewKind::Create => (
            tr!("Create note", "新建笔记"),
            tr!("Create note", "新建笔记"),
        ),
        ReviewKind::Edit => (
            tr!("Edit note", "编辑笔记"),
            tr!("Save changes", "保存修改"),
        ),
        ReviewKind::Trash => (
            tr!("Move to trash", "移入回收站"),
            tr!("Move to trash", "移入回收站"),
        ),
        ReviewKind::Restore => (
            tr!("Restore note", "恢复笔记"),
            tr!("Restore note", "恢复笔记"),
        ),
    };
    heading(ui, title);
    field(
        ui,
        tr!("Target", "目标"),
        &portable_path(cx, &review.file.path),
    );
    // Scope and source digest share one row so short viewports keep more
    // room for the note body itself.
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr!("Scope", "范围")).weak());
        ui.label(scope_label(cx, review.access));
        if let Some(revision) = review.expected_revision {
            ui.label(RichText::new(tr!("Source SHA-256", "来源 SHA-256")).weak());
            ui.monospace(&revision.to_string()[..16]);
        }
    });
    ui.add_space(4.);
    // One bounded scroll for the whole preview body; the decision row below
    // stays fixed and reachable at any viewport height. Edit previews render
    // the exact changed hunks (never a truncated before/after dump), so a
    // replacement at the very end of a long file is always reviewable.
    let budget = scroll_budget(ui, FOOTER_H + 16.);
    ScrollArea::vertical()
        .id_salt("steward-review-body")
        .max_height(budget)
        .min_scrolled_height(scroll_floor(ui, budget))
        .auto_shrink([false, true])
        .show(ui, |ui| match review.kind {
            ReviewKind::Create => {
                text_body(ui, tr!("New note", "新笔记"), &review.after_text);
            }
            ReviewKind::Edit => {
                crate::ui::diff::preview(ui, &review.before_text, &review.after_text);
            }
            ReviewKind::Trash => {
                ui.add(
                    Label::new(tr!(
                        "This moves the note to the app trash. Nothing is permanently deleted, and you can restore it later from Trash.",
                        "此操作将笔记移入应用回收站，不会永久删除，之后可从回收站恢复"
                    ))
                    .wrap(),
                );
                ui.add_space(4.);
                text_body(ui, tr!("Note", "笔记"), &review.before_text);
            }
            ReviewKind::Restore => {
                ui.add(
                    Label::new(tr!(
                        "This restores the trashed copy to its original path. It applies only if that path is still free.",
                        "此操作将回收站副本恢复到原路径；仅当原路径仍为空闲时执行"
                    ))
                    .wrap(),
                );
                ui.add_space(4.);
                text_body(ui, tr!("Trashed copy", "回收站副本"), &review.before_text);
            }
        });
    ui.add_space(6.);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().interact_size.y = 34.;
            let approve = kit::primary(ui, icons::CHECK, verb);
            let reject = ui.add(Button::new(tr!("Reject", "拒绝")).min_size(vec2(82., 34.)));
            let mut event = ViewEvent::None;
            if reject.clicked() {
                event = ViewEvent::Reject;
            } else if approve.clicked() {
                event = ViewEvent::Approve;
            }
            event
        },
    )
    .inner
}
