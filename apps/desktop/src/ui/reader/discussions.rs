//! The sidebar and native-page gutter share one scoped snapshot, never a live chat buffer.
use super::{icons, kit, Book, Desk, Intent, Panel};
use crate::flow::discussions::{Anchor, Discussion, Origin};
use egui::{Context, Rect, ScrollArea, Ui};
use rd_core::{tr, trf, ProjectId, Revision, Source, TaskId, WorkspaceId};
use rd_reader::{reflow, PageLayout};
use std::{collections::HashSet, sync::Arc};

mod overlay;
#[cfg(test)]
mod tests;
pub(super) use overlay::{PageLinks, GUTTER};

pub(super) struct Turns {
    workspace: WorkspaceId,
    project: Option<ProjectId>,
    sha: Revision,
    pages: u32,
    rows: Arc<Vec<Discussion>>,
}

impl Turns {
    pub(super) fn load(ctx: &Context, cx: &mut Desk, book: &Book) -> Self {
        let doc = &book.file.doc;
        Self {
            workspace: cx.workspace_id,
            project: cx.has_project().then_some(cx.project_id),
            sha: doc.sha,
            pages: doc.pages,
            rows: cx.paper_discussions(ctx, doc.sha),
        }
    }

    // One answer can cite several different PDFs. Only this revision's links belong here.
    fn anchors(&self, row: usize) -> impl Iterator<Item = (usize, &Anchor, u32)> {
        let turn = &self.rows[row];
        turn.anchors
            .iter()
            .enumerate()
            .filter_map(move |(idx, anchor)| {
                let Source::Pdf { sha, page, boxes } = &anchor.source else {
                    return None;
                };
                (turn.workspace == self.workspace
                    && turn.project == self.project
                    && *sha == self.sha
                    && (1..=self.pages).contains(page)
                    && !boxes.is_empty()
                    && !anchor.excerpt.trim().is_empty())
                .then_some((idx, anchor, *page))
            })
    }
}

#[derive(Default)]
pub(super) struct Links {
    requested: bool,
    page_only: bool,
    focused: Vec<TaskId>,
    confirm: Option<TaskId>,
    expanded: HashSet<TaskId>,
}

impl Panel {
    /// Consumed by the shell before deciding which reader inspector to display.
    pub(crate) fn take_discussion_request(&mut self) -> bool {
        self.active
            .as_mut()
            .is_some_and(|s| std::mem::take(&mut s.links.requested))
    }

    /// Shows saved exchanges even if the live conversation no longer exists.
    pub(crate) fn discussions(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(screen) = &mut self.active else {
            return;
        };
        let turns = Turns::load(ui.ctx(), cx, &screen.book);
        let page = screen.book.session.view.page;
        let links = screen.canvas.as_mut().map(|canvas| {
            canvas.links.refresh(&turns);
            &canvas.links
        });
        screen.links.show(ui, cx, &turns, page, links);
    }
}

impl Links {
    pub(super) fn focus(&mut self, ids: Vec<TaskId>) {
        self.requested = true;
        self.page_only = true;
        self.confirm = None;
        self.focused = ids;
    }

    pub(super) fn leave_page(&mut self) {
        self.focused.clear();
        self.confirm = None;
        self.requested = false;
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        turns: &Turns,
        page: u32,
        links: Option<&PageLinks>,
    ) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(!self.page_only, tr!("All pages", "全部页面"))
                .clicked()
            {
                self.page_only = false;
                self.leave_page();
            }
            if ui
                .selectable_label(
                    self.page_only && self.focused.is_empty(),
                    trf!("Page {page}", "第 {page} 页"),
                )
                .clicked()
            {
                self.page_only = true;
                self.leave_page();
            }
            if !self.focused.is_empty() {
                ui.strong(tr!("At this mark", "当前标记"));
            }
        });
        let key = (
            "discussion-list",
            turns.workspace,
            turns.project,
            turns.sha,
            self.page_only.then_some(page),
            &self.focused,
        );
        let scroll = ScrollArea::vertical().id_salt(key);
        let page_only = self.page_only;
        scroll.show(ui, |ui| {
            let mut any = false;
            for (row, turn) in turns.rows.iter().enumerate() {
                if !self.focused.is_empty() && !self.focused.contains(&turn.id) { continue; }
                let mut refs = turns.anchors(row).filter(|&(_, _, n)| !page_only || page == n).peekable();
                let Some(&(first, _, _)) = refs.peek() else { continue; };
                let active = turns.anchors(row).find(|&(_, _, n)| n == page).map_or(first, |(idx, _, _)| idx);
                any = true;
                ui.push_id(turn.id, |ui| {
                    ui.add_space(6.);
                    ui.add(egui::Label::new(egui::RichText::new(&turn.query).strong()).selectable(true).wrap());
                    for (idx, anchor, n) in refs {
                        let current = links.filter(|_| n == page);
                        let mark = current.and_then(|l| l.marks.iter().find(|m| m.row == row && m.idx == idx));
                        let valid = current.is_none() || mark.is_some();
                        let label = reference_label(n, &anchor.excerpt, mark.is_some_and(|m| m.region.is_some()));
                        if ui.add_enabled_ui(valid, |ui| kit::action(ui, icons::FILE_PDF, &label))
                            .inner.on_hover_text(&anchor.excerpt).clicked()
                        {
                            cx.open_source(anchor.source.clone());
                        }
                        if !valid {
                            kit::muted(ui, tr!("Native text did not match. No highlight.", "原生文字不匹配，未标记。"));
                        }
                    }
                    self.answer(ui, turn);
                    let origin = match &turn.origin {
                        Origin::Library => tr!("Library", "文献库"),
                        Origin::Reader(_) => tr!("Reader", "阅读器"),
                        Origin::Project(_) => tr!("Project", "课题"),
                    };
                    kit::muted(ui, &format!("{origin} · {}", turn.model));
                    ui.horizontal_wrapped(|ui| {
                        if kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Go to chat", "回到对话")).clicked() {
                            cx.emit(Intent::LocateDiscussion(turn.id, active));
                        }
                        if ui.small_button(tr!("Unlink…", "解除关联…")).clicked() {
                            self.confirm = Some(turn.id);
                        }
                    });
                    if self.confirm == Some(turn.id) {
                        ui.label(tr!("Unlink this discussion from all sources? The original chat and files will not change.",
                            "解除本条讨论与所有来源的关联？保留原对话和原件。"));
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(tr!("Cancel", "取消")).clicked() { self.confirm = None; }
                            if ui.button(tr!("Unlink discussion", "确认解除")).clicked() {
                                self.confirm = None;
                                self.focused.retain(|id| *id != turn.id);
                                cx.remove_discussion(ui.ctx(), turns.sha, turn.id);
                            }
                        });
                    }
                    ui.separator();
                });
            }
            if !any {
                kit::muted(ui, tr!("No discussions linked here yet. Search the original or ask about a passage.",
                    "这里还没有关联讨论。可检索原文，或就原文段落提问。"));
            }
        });
    }

    fn answer(&mut self, ui: &mut Ui, turn: &Discussion) {
        let split = turn.answer.char_indices().nth(240).map(|(i, _)| i);
        let full = self.expanded.contains(&turn.id) || !self.focused.is_empty();
        let body = match split {
            Some(end) if !full => &turn.answer[..end],
            _ => &turn.answer,
        };
        ui.add(egui::Label::new(body).selectable(true).wrap());
        if split.is_some() && self.focused.is_empty() {
            if full {
                if ui.link(tr!("Show less", "收起")).clicked() {
                    self.expanded.remove(&turn.id);
                }
            } else if ui.link(tr!("Show full text", "展开全文")).clicked() {
                self.expanded.insert(turn.id);
            }
        }
    }
}

fn reference_label(page: u32, text: &str, region: bool) -> String {
    let Some(label) = reflow::caption_label(text) else {
        return trf!("Page {page} · Text", "第 {page} 页 · 正文");
    };
    if region {
        trf!(
            "Page {page} · {label} + caption",
            "第 {page} 页 · {label} 与题注"
        )
    } else {
        trf!(
            "Page {page} · {label} · caption only",
            "第 {page} 页 · {label} · 仅题注"
        )
    }
}
