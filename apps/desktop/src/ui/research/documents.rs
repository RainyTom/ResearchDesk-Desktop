//! Project document workspace. Conversation continues while the journal serializes revisions.
mod editor;
mod handoff;
#[cfg(test)]
mod tests;

use super::{
    lineage::{Action, Lineage},
    *,
};
use crate::flow::research::chronicle::{Book, Kind, Node, Op, Reply, Request, Trace};
use editor::Edit;
use std::collections::VecDeque;
use tokio::sync::oneshot::{self, error::TryRecvError};
use uuid::Uuid;

pub(super) enum EditorState {
    Document(Box<Edit>),
    Sharing { id: Uuid, summary: String },
}

struct Pending {
    rx: oneshot::Receiver<Result<Reply>>,
    editing: bool,
}

#[derive(Default)]
pub(super) struct Documents {
    pub(super) book: Book,
    graph: Lineage,
    pending: VecDeque<Pending>,
    editor: Option<EditorState>,
    trace: Option<(Uuid, Trace)>,
    pub(super) solutions: bool,
    pub(super) error: Option<String>,
    archived: Option<Uuid>,
}

impl Documents {
    pub(super) fn with_editor(editor: Option<EditorState>) -> Self {
        Self {
            editor,
            ..Default::default()
        }
    }

    pub(super) fn take_editor(&mut self) -> Option<EditorState> {
        self.editor.take()
    }

    fn show_node(&mut self, id: Uuid) {
        self.solutions = false;
        self.trace = None;
        self.graph.focus(id);
        self.archived = None;
    }

    fn next(&mut self) -> Option<(bool, Result<Reply>)> {
        let waiting = self.pending.front_mut()?;
        let result = match waiting.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Closed) => Err(stale()),
            Err(TryRecvError::Empty) => return None,
        };
        let editing = waiting.editing;
        self.pending.pop_front();
        Some((editing, result))
    }
}

impl Panel {
    pub(super) fn queue_document(&mut self, cx: &mut Desk, op: Op) {
        let editing = matches!(op, Op::Save { .. } | Op::Share(..));
        let (ack, rx) = oneshot::channel();
        let request = Persist::Documents(Box::new(Request { op, ack }));
        if let Err(error) = self
            .journal
            .as_ref()
            .ok_or_else(stale)
            .and_then(|journal| journal.push(self.generation, cx.key(), request))
        {
            self.documents.error = Some(error.to_string());
            cx.status(error.to_string());
            return;
        }
        self.documents.error = None;
        self.documents.pending.push_back(Pending { rx, editing });
    }

    pub(super) fn document_receipt(
        &mut self,
        cx: &mut Desk,
        editing: bool,
        reply: Reply,
    ) -> Result<()> {
        match reply {
            Reply::Opened(book) => {
                for node in &book.nodes {
                    if let Some(origin) = &node.origin {
                        self.chats.mark_documented(origin, node.text.kind, node.id);
                    }
                }
                self.documents.book = book;
                self.documents.graph = Lineage::default();
            }
            Reply::Changed(index, nodes) => {
                let first = self.documents.book.nodes.len();
                self.documents.book.apply(index, nodes)?;
                let recent = &self.documents.book.nodes[first..];
                for node in recent {
                    if let Some(origin) = &node.origin {
                        self.chats.mark_documented(origin, node.text.kind, node.id);
                    }
                }
                let latest = recent.last().map(|n| n.id);
                let conflict = recent.iter().any(|node| node.conflict);
                if editing {
                    self.documents.editor = None;
                    if let Some(id) = latest {
                        self.documents.show_node(id);
                    }
                } else if let Some(id) = latest {
                    self.documents.archived = Some(id);
                }
                if conflict {
                    cx.status(tr!("The base changed. Preserved as a branch without replacing the working document.", "工作版已变化，本次更新保留为分支，未覆盖工作版。"));
                } else if latest.is_some() {
                    cx.status(tr!(
                        "Saved in project history. No project files or shared summaries changed.",
                        "已记录到课题历程，未改动工程文件或共享摘要。"
                    ));
                }
            }
            Reply::Transcript(id, trace) => {
                if let Some(trace) = trace {
                    self.documents.trace = Some((id, trace));
                } else {
                    return Err(DeskError::Missing(tr!("This conversation was not retained. The revision and source anchors are still available.",
                        "此轮问答未留存，仍可查看修订内容与原始出处。").into()));
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) async fn settle_documents_for_test(&mut self, cx: &mut Desk) -> Result<()> {
        self.tick_documents(cx);
        loop {
            let mut progressed = false;
            while let Some((editing, reply)) = self.documents.next() {
                self.document_receipt(cx, editing, reply?)?;
                progressed = true;
            }
            self.tick_documents(cx);
            if self.documents.pending.is_empty() {
                break;
            }
            if !progressed {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        Ok(())
    }
    pub(super) fn tick_documents(&mut self, cx: &mut Desk) {
        if !self.documents.book.ready()
            && self.documents.pending.is_empty()
            && self.documents.error.is_none()
        {
            self.queue_document(cx, Op::Open);
        }
        while let Some((editing, reply)) = self.documents.next() {
            if let Err(error) = reply.and_then(|r| self.document_receipt(cx, editing, r)) {
                self.documents.error = Some(error.to_string());
                cx.status(error.to_string());
            }
        }
        if let Some(turn) = self.chats.active.manuscript.take() {
            match handoff::manuscript(cx, &turn) {
                Ok(draft) => self.offer_draft(cx, draft),
                Err(error) => self.issue(cx, error),
            }
        }
        if let Some((origin, exchange, branch)) = self.chats.active.record.take() {
            if let Some(node) = self.documents.book.nodes.iter().rev().find(|n| {
                n.origin.as_ref().is_some_and(|author| {
                    author.thread == origin.thread && author.turn == origin.turn
                })
            }) {
                self.documents.show_node(node.id);
            } else if self.documents.editor.is_some() {
                cx.status(tr!(
                    "Finish or discard your document draft first. The conversation is unchanged.",
                    "已有文档草稿，请先保存或取消。原问答保持不变。"
                ));
            } else if self.documents.book.ready()
                && exchange.private.is_none()
                && exchange.context.project_id == cx.project_id
            {
                let edit = Edit::conversation(&self.documents.book, origin, &exchange, branch);
                self.documents.editor = Some(EditorState::Document(Box::new(edit)));
                self.documents.trace = None;
            } else {
                cx.status(tr!(
                    "Open project history before recording this answer.",
                    "请等待课题历程加载后再记录这条回答。"
                ));
                return;
            }
            self.documents.solutions = false;
            self.open(cx, Page::Versions);
        }
    }

    pub(super) fn tracking_switch(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut on = self.documents.book.tracking();
        let response = ui.add_enabled(self.documents.book.ready() && self.documents.pending.is_empty(),
            egui::Checkbox::new(&mut on, tr!("Maintain research history from conversations", "从对话自动更新研究历程")))
            .on_hover_text(tr!("Keep document changes in this project. Pausing cancels pending updates. Enabling again also keeps eligible source turns locally. Private replies and raw run turns are excluded.",
                "只在本课题本地记录文档变化。暂停时放弃在途建议。重新开启后还会留存可记录的对应问答，不留存私有回复或运行原始问答。"));
        if response.changed() {
            self.queue_document(cx, Op::Track(on));
        }
    }

    pub(super) fn research_links(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.chats.active.awaiting_decision() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let updated = self.documents.archived;
            let label = if updated.is_some() { tr!("View updates", "查看文档更新") } else { tr!("History", "研究历程") };
            if kit::action(ui, icons::GIT_BRANCH, label).clicked() {
                self.documents.solutions = false;
                if let Some(id) = updated { self.documents.show_node(id); }
                self.open(cx, Page::Versions);
            }
            if kit::action(ui, icons::FLOW_ARROW, tr!("Research trajectory", "研究轨迹"))
                .on_hover_text(tr!(
                    "Agent research trajectory: per-point success/failure analysis and your stage interventions.",
                    "Agent 研究轨迹：逐研究点分析成败原因，并进行人工环节干预。",
                ))
                .clicked()
            {
                self.open_trajectory_workspace(cx);
            }
            self.ready_review(ui,cx);
            if self.watch.unread() != 0 {
                let n = self.watch.unread();
                if kit::action(ui, icons::BELL, &trf!("Literature · {n}", "文献动态 · {n}")).clicked() {
                    self.open(cx, Page::Watch);
                }
            }
        });
    }

    pub(super) fn history_workspace(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for (plans, icon, label) in [
                (false, icons::GIT_BRANCH, tr!("Documents", "课题文档")),
                (true, icons::STACK, tr!("Solution versions", "方案版本")),
            ] {
                if kit::choice(ui, self.documents.solutions == plans, icon, label).clicked() {
                    self.documents.solutions = plans;
                }
            }
        });
        ui.add_space(4.);
        if self.documents.solutions {
            self.versions.show(ui, cx, &self.board.prefs);
            if let Some(id) = self.versions.document_jump.take() {
                if self.documents.book.node(id).is_some() {
                    self.documents.show_node(id);
                } else {
                    self.issue(cx, stale());
                }
            }
            return;
        }
        if let Some(error) = &self.documents.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
            if self.documents.pending.is_empty()
                && kit::action(
                    ui,
                    icons::ARROW_COUNTER_CLOCKWISE,
                    tr!("Reload history", "重新载入历程"),
                )
                .clicked()
            {
                self.queue_document(cx, Op::Open);
            }
        }
        if !self.documents.book.ready() {
            if !self.documents.pending.is_empty() {
                ui.spinner();
            }
            return;
        }
        if self.documents.editor.is_some() {
            self.document_editor(ui, cx);
            return;
        }
        if let Some((id, trace)) = self.documents.trace.as_ref() {
            let mut back = false;
            ScrollArea::vertical()
                .id_salt(("source-turn", id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    kit::form_column(ui, 790., |ui| {
                        back =
                            kit::action(ui, icons::ARROW_LEFT, tr!("Back to revision", "返回版本"))
                                .clicked();
                        kit::section(ui, tr!("Original question", "当时的提问"));
                        ui.add(
                            egui::Label::new(crate::ui::conversation::rich::prose(
                                ui,
                                &trace.question,
                            ))
                            .wrap()
                            .selectable(true),
                        );
                        ui.separator();
                        kit::section(ui, tr!("Archived answer", "留存的回答"));
                        crate::ui::conversation::rich::answer(ui, &trace.answer);
                    });
                });
            if back {
                self.documents.trace = None;
            }
            return;
        }
        let action = self.documents.graph.show(ui, cx, &self.documents.book);
        if let Some(action) = action
            && let Err(e) = self.document_action(cx, action)
        {
            self.issue(cx, e);
        }
    }
}
