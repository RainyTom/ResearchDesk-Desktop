//! Read-only document history. Only the owner can turn a selection into a proposal.
mod detail;
mod graph;
#[cfg(test)]
mod tests;

use super::versions::Layout;
use crate::{
    desk::Desk,
    flow::research::{
        chronicle::{Book, Kind, Node},
        versions::Outcome,
    },
    ui::kit::{self, icons},
};
use detail::Detail;
use egui::{Align, Rect, ScrollArea, Sense, Ui, UiBuilder};
use graph::Projection;
use rd_core::tr;
use std::collections::BTreeMap;
use uuid::Uuid;

/// IDs always identify document nodes; the owner resolves linked turns and plans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    New(Kind),
    Branch(Uuid),
    Merge(Uuid, Uuid),
    Adopt(Uuid),
    Share(Uuid),
    Continue(Uuid),
    Caution(Uuid),
    Steer(Uuid),
    Conversation(Uuid),
    Plan(Uuid),
    ToPlan(Uuid),
    ToNote(Uuid),
}

#[derive(Default)]
pub(super) struct Lineage {
    filter: Option<Kind>,
    choices: BTreeMap<Option<Kind>, Uuid>,
    pending: Option<Uuid>,
    projection: Option<Projection>,
    reveal: bool,
    detail: Detail,
}

fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Background => icons::BOOKS,
        Kind::Question => icons::LIGHTBULB,
        Kind::Approach => icons::GIT_BRANCH,
    }
}

fn outcome(value: Outcome) -> &'static str {
    match value {
        Outcome::Undecided => tr!("Undecided", "待判断"),
        Outcome::Succeeded => tr!("Succeeded", "成功"),
        Outcome::Failed => tr!("Failed", "失败"),
    }
}

impl Lineage {
    /// Resolve on display, including when the requested snapshot is still loading.
    pub(super) fn focus(&mut self, id: Uuid) {
        self.pending = Some(id);
    }

    fn select(&mut self, node: &Node) {
        self.pending = None;
        if self.filter.is_some() {
            self.filter = Some(node.text.kind);
        }
        self.choices.insert(self.filter, node.id);
        self.choices.insert(Some(node.text.kind), node.id);
        self.reveal = true;
        self.detail = Detail::default();
    }

    /// Fill the available center area without relying on the shell's inspector.
    pub(super) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, book: &Book) -> Option<Action> {
        if let Some(node) = self.pending.and_then(|id| book.node(id)) {
            self.select(node);
        }
        ui.push_id(("lineage", cx.workspace_id, cx.project_id), |ui| {
            if book.nodes.is_empty() {
                empty(ui, cx, None);
                return None;
            }
            let action = self.toolbar(ui, book);
            ui.separator();
            if self
                .projection
                .as_ref()
                .is_none_or(|p| !p.matches(book, self.filter))
            {
                self.projection = Some(Projection::new(book, self.filter));
                self.reveal = true;
            }
            let projection = self.projection.as_mut().unwrap();
            let Some(last) = projection.rows.last().copied() else {
                empty(ui, cx, self.filter);
                return action;
            };
            let id = self
                .choices
                .get(&self.filter)
                .copied()
                .filter(|&id| projection.contains(id))
                .or_else(|| self.filter.and_then(|kind| book.head(kind)))
                .unwrap_or(book.nodes[last].id);
            if self.choices.get(&self.filter) != Some(&id) {
                self.choices.insert(self.filter, id);
                self.detail = Detail::default();
                self.reveal = true;
            }
            projection.select(book, id);
            let (mut canvas, mut inspector) = panes(ui);
            let picked = projection.show(&mut canvas, book, std::mem::take(&mut self.reveal));
            let mut jump = None;
            let command = ScrollArea::vertical()
                .id_salt(("document-detail", id))
                .auto_shrink([false, false])
                .show(&mut inspector, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.;
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    ui.add_space(6.);
                    self.detail.show(ui, cx, book, projection, &mut jump)
                })
                .inner;
            if let Some(index) = picked.or(jump) {
                self.select(&book.nodes[index]);
                ui.ctx().request_repaint();
            }
            action.or(command)
        })
        .inner
    }

    fn toolbar(&mut self, ui: &mut Ui, book: &Book) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for filter in std::iter::once(None).chain(Kind::ALL.map(Some)) {
                let (glyph, label) = filter
                    .map_or((icons::STACK, tr!("Overview", "全景")), |kind| {
                        (icon(kind), kind.label())
                    });
                if kit::choice(ui, self.filter == filter, glyph, label).clicked() {
                    self.pending = None;
                    self.filter = filter;
                    self.reveal = true;
                    self.detail = Detail::default();
                }
            }
            if let Some(kind) = self.filter {
                let head = book.head(kind);
                let adopted = book.adopted(kind);
                if head.is_some()
                    && kit::action(ui, icons::PENCIL_LINE, tr!("Working", "工作版")).clicked()
                {
                    self.pending = head;
                    ui.ctx().request_repaint();
                }
                if adopted.is_some()
                    && adopted != head
                    && kit::action(ui, icons::CHECK, tr!("Adopted", "已采用")).clicked()
                {
                    self.pending = adopted;
                    ui.ctx().request_repaint();
                }
            }
            ui.menu_button(
                (
                    kit::icon(icons::PENCIL_LINE),
                    tr!("Manual correction", "手动修订"),
                ),
                |ui| {
                    for kind in Kind::ALL {
                        if self.filter.is_some_and(|filter| filter != kind) {
                            continue;
                        }
                        if kit::action(ui, icon(kind), kind.label()).clicked() {
                            action = Some(Action::New(kind));
                            ui.close();
                        }
                    }
                },
            );
        });
        action
    }
}

fn empty(ui: &mut Ui, cx: &mut Desk, filter: Option<Kind>) {
    kit::workspace_start(
        ui,
        filter.map_or(icons::GIT_BRANCH, icon),
        filter.map_or(tr!("No revisions yet", "暂无修订记录"), Kind::label),
        tr!(
            "As you discuss this project, AI will trace how your ideas change and why.",
            "随着课题讨论推进，AI 会在这里记录思路的变化和原因。"
        ),
        |ui| {
            if ui.link(tr!("Continue in chat", "回到对话")).clicked() {
                cx.emit(crate::desk::Intent::OpenAgentChat);
            }
        },
    );
}

fn panes(ui: &mut Ui) -> (Ui, Ui) {
    let (bounds, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let mut graph = bounds;
    let mut document = bounds;
    if bounds.width() >= 700. {
        let split = bounds.right() - (bounds.width() * 0.44).clamp(340., 570.);
        graph.max.x = split - 7.;
        document.min.x = split + 7.;
    } else {
        let split = bounds.top() + (bounds.height() * 0.39).min(320.);
        graph.max.y = split - 5.;
        document.min.y = split + 5.;
    }
    ui.painter()
        .rect_filled(graph, 10., ui.visuals().faint_bg_color);
    let mut pane = |name: &str, rect: Rect| {
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(name)
                .max_rect(rect)
                .layout(egui::Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(rect));
        child
    };
    (
        pane("history-canvas", graph),
        pane("history-reader", document),
    )
}
