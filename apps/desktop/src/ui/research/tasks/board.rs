//! Manual cards have their own IDs, storage and commands. Research records are read-only projections.
mod storage;
#[cfg(test)]
mod tests;
mod view;

use super::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Lane {
    Next,
    Active,
    Review,
    Done,
}

impl Lane {
    const ALL: [Self; 4] = [Self::Next, Self::Active, Self::Review, Self::Done];

    fn label(self) -> &'static str {
        match self {
            Self::Next => tr!("To do", "待办"),
            Self::Active => tr!("In progress", "进行中"),
            Self::Review => tr!("Review", "待处理"),
            Self::Done => tr!("Done", "已完成"),
        }
    }

    fn for_record(record: &Record) -> Self {
        match record.task.state {
            TaskState::Ready => Self::Next,
            TaskState::Working if !record.awaiting_import() => Self::Active,
            TaskState::Completed => Self::Done,
            TaskState::Working
            | TaskState::AwaitingUser
            | TaskState::Interrupted
            | TaskState::Cancelled
            | TaskState::Failed => Self::Review,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Link {
    Paper(PaperId),
    Evidence(EvidenceId),
}

impl Link {
    fn label(self, cx: &Desk) -> Option<&str> {
        match self {
            Self::Paper(id) => cx
                .papers
                .iter()
                .find(|p| p.id == id && p.projects.contains(&cx.project_id))
                .map(|p| p.title.as_str()),
            Self::Evidence(id) => cx
                .evidence
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.excerpt.as_str()),
        }
        .filter(|s| !s.trim().is_empty())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Card {
    id: Uuid,
    title: String,
    notes: String,
    lane: Lane,
    archived: bool,
    link: Option<Link>,
}

impl Card {
    fn new(lane: Lane) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: String::new(),
            notes: String::new(),
            lane,
            archived: false,
            link: None,
        }
    }

    fn normalize(&mut self) -> Result<()> {
        if self.title.trim().is_empty() {
            return Err(DeskError::Invalid(
                tr!("Enter a card title.", "请输入卡片标题。").into(),
            ));
        }
        self.title = self.title.trim().to_owned();
        Ok(())
    }

    fn question(&self, cx: &Desk) -> Option<Intent> {
        if self.archived || !cx.has_project() || self.title.trim().is_empty() {
            return None;
        }
        let mut query = self.title.clone();
        if !self.notes.trim().is_empty() {
            query.push_str("\n\n");
            query.push_str(&self.notes);
        }
        let mut sources = Vec::new();
        if let Some(link) = self.link {
            let label = link.label(cx)?;
            match link {
                Link::Paper(_) => {
                    query.push_str(&trf!("\n\nPaper title: {label}", "\n\n论文题名：{label}"))
                }
                Link::Evidence(id) => {
                    sources.push(cx.evidence.iter().find(|e| e.id == id)?.clone())
                }
            }
        }
        Some(Intent::Ask { query, sources })
    }
}

enum ChangeCard {
    Load,
    Create(Card),
    Edit(Card),
    Move(Uuid, Lane),
    Archive(Uuid, bool),
}

struct Editor {
    card: Card,
    new: bool,
    focus_title: bool,
}

enum Interaction {
    New(Lane),
    Edit(Uuid),
    Ask(Uuid),
    Move(Uuid, Lane),
    Archive(Uuid, bool),
    Inspect(TaskId),
    Question,
}

pub(super) enum Selection {
    Task(TaskId),
    Question,
}

#[derive(Default)]
pub(in crate::ui::research) struct Kanban {
    binding: Option<(WorkspaceId, ProjectId)>,
    writer: Option<storage::Writer>,
    receipt: Option<storage::Receipt>,
    cards: Option<Vec<Card>>,
    error: Option<String>,
    editor: Option<Editor>,
    archive: bool,
    drag: Option<Uuid>,
    pub(super) collapsed: Option<TaskId>,
    pub(super) expanded: bool,
}

impl Kanban {
    /// Keep the FIFO alive across A → B → A; only the active page owns a receipt.
    pub(in crate::ui::research) fn reset(&mut self) -> Self {
        Self {
            writer: self.writer.take(),
            ..Self::default()
        }
    }

    fn request(&mut self, ctx: &egui::Context, cx: &Desk, change: ChangeCard) {
        if self.receipt.is_some()
            || self.binding != Some((cx.workspace_id, cx.project_id))
            || !cx.has_project()
        {
            return;
        }
        self.error = None;
        let writer = self
            .writer
            .get_or_insert_with(|| storage::Writer::start(cx, ctx));
        match writer.send(cx.key(), change) {
            Ok(receipt) => self.receipt = Some(receipt),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, cx: &Desk) {
        let binding = (cx.workspace_id, cx.project_id);
        if self.binding != Some(binding) {
            *self = self.reset();
            self.binding = Some(binding);
            self.request(ctx, cx, ChangeCard::Load);
        }
        let Some(receipt) = self.receipt.as_mut() else {
            return;
        };
        let result = match receipt.try_recv() {
            Ok(result) => result,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.writer = None;
                Err(stale())
            }
        };
        self.receipt = None;
        match result {
            Ok(cards) => {
                self.cards = Some(cards);
                self.editor = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn inspecting(&self, selected: Option<TaskId>) -> Option<TaskId> {
        selected.filter(|id| self.editor.is_none() && !self.archive && self.collapsed != Some(*id))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        records: &[Record],
        selected: Option<TaskId>,
    ) -> Option<Selection> {
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
            if self.cards.is_none()
                && kit::action(
                    ui,
                    icons::ARROW_CLOCKWISE,
                    tr!("Reload cards", "重新加载卡片"),
                )
                .clicked()
            {
                self.request(ui.ctx(), cx, ChangeCard::Load);
            }
        }
        if let Some(editor) = &mut self.editor {
            let mut result = None;
            ui.add_enabled_ui(self.receipt.is_none(), |ui| {
                result = view::editor(ui, cx, editor)
            });
            match result {
                Some(true) => {
                    let change = if editor.new {
                        ChangeCard::Create(editor.card.clone())
                    } else {
                        ChangeCard::Edit(editor.card.clone())
                    };
                    self.request(ui.ctx(), cx, change);
                }
                Some(false) => {
                    self.editor = None;
                    self.error = None;
                }
                None => {}
            }
            return None;
        }
        let cards = self.cards.as_deref().unwrap_or_default();
        let ready = self.cards.is_some() && self.receipt.is_none();
        let mut grid = view::Grid::default();
        grid.toolbar(
            ui,
            cards,
            &mut self.archive,
            ready,
            self.receipt.is_some(),
            self.drag.is_some(),
        );
        if self.archive {
            self.drag = None;
            ScrollArea::vertical()
                .id_salt("board-archive")
                .auto_shrink([false, false])
                .show(ui, |ui| grid.archive(ui, cards));
        } else {
            grid.show(ui, cards, records, selected);
        }
        if ready && !self.archive {
            grid.drop_card(ui, &mut self.drag, cards);
        }
        let event = grid.event?;
        match event {
            Interaction::Inspect(id) => {
                self.collapsed = None;
                return Some(Selection::Task(id));
            }
            Interaction::Question => return Some(Selection::Question),
            _ if !ready => return None,
            Interaction::New(lane) => {
                self.editor = Some(Editor {
                    card: Card::new(lane),
                    new: true,
                    focus_title: true,
                })
            }
            Interaction::Edit(id) => {
                let card = cards.iter().find(|c| c.id == id && !c.archived)?;
                self.editor = Some(Editor {
                    card: card.clone(),
                    new: false,
                    focus_title: true,
                });
            }
            Interaction::Ask(id) => {
                if let Some(question) = cards
                    .iter()
                    .find(|c| c.id == id)
                    .and_then(|c| c.question(cx))
                {
                    cx.emit(question);
                } else {
                    self.error = Some(tr!("The linked material is no longer in this project. Edit the card and choose another source.", "关联材料已不在本课题中，请编辑卡片并重新选择来源。").into());
                }
            }
            Interaction::Move(id, lane) => self.request(ui.ctx(), cx, ChangeCard::Move(id, lane)),
            Interaction::Archive(id, archived) => {
                self.request(ui.ctx(), cx, ChangeCard::Archive(id, archived))
            }
        }
        None
    }
}
