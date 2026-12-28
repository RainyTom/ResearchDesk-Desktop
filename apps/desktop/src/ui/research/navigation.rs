//! Project-wide destinations stay on the rail; local views travel with the center pane.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Project(Page),
    Workspace(Section),
}

impl Tab {
    // The last project page stays alive while another section or a PDF has focus.
    fn current(cx: &Desk, page: Page) -> Option<Self> {
        if cx.reading {
            return None;
        }
        match cx.section {
            Section::Projects => Some(Self::Project(page)),
            Section::Notes | Section::Experiments | Section::Code | Section::Writing => {
                Some(Self::Workspace(cx.section))
            }
            Section::Library | Section::Models => None,
        }
    }

    fn rail(self) -> Page {
        match self {
            Self::Project(Page::Hub | Page::Setup | Page::Assistant) => Page::Hub,
            Self::Project(Page::Chat) => Page::Chat,
            Self::Project(Page::Papers | Page::Watch | Page::Materials | Page::Draft)
            | Self::Workspace(Section::Notes) => Page::Papers,
            Self::Project(Page::Versions | Page::Trajectory | Page::Tasks | Page::Tool(_))
            | Self::Workspace(_) => Page::Versions,
        }
    }
}

impl Panel {
    /// The host scrolls the four destinations and chat history above its fixed project picker.
    pub fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.spacing_mut().item_spacing.y = 1.;
        if !cx.has_project() {
            if kit::nav_row(
                ui,
                self.creating.is_some(),
                icons::PLUS,
                tr!("New project", "新建课题"),
                None,
            )
            .clicked()
            {
                cx.emit(Intent::NewProject);
            }
            if kit::nav_row(
                ui,
                false,
                icons::CHAT_CIRCLE_TEXT,
                tr!("New chat to create a project", "新建对话创建课题"),
                None,
            )
            .on_hover_text(tr!(
                "Opens chat with a /create-project draft; the assistant proposes, you confirm in the form.",
                "在对话中打开 /create-project 草稿；由助手提议，你在表单中确认。"
            ))
            .clicked()
            {
                cx.emit(Intent::Ask {
                    query: "/create-project ".into(),
                    sources: Vec::new(),
                });
            }
            Self::project_list(ui, cx, false);
            return;
        }
        if self.binding != Some((cx.workspace_id, cx.project_id)) {
            return;
        }
        let active = Tab::current(cx, self.page).map(Tab::rail);
        let mut next = None;
        for (page, glyph, label) in [
            (Page::Hub, icons::FOLDER_OPEN, tr!("Overview", "课题总览")),
            (
                Page::Chat,
                icons::CHAT_CIRCLE_TEXT,
                tr!("Conversations", "课题对话"),
            ),
            (Page::Papers, icons::BOOKS, tr!("Materials", "资料")),
            (Page::Versions, icons::STACK, tr!("Workspace", "工作区")),
        ] {
            if kit::nav_row(ui, active == Some(page), glyph, label, None).clicked() {
                next = Some(page);
            }
        }
        if kit::nav_row(
            ui,
            false,
            icons::CHAT_CIRCLE_TEXT,
            tr!("New chat to create a project", "新建对话创建课题"),
            None,
        )
        .on_hover_text(tr!(
            "Opens this project's chat with a /create-project draft; review the proposal form before anything is created.",
            "在本课题对话中打开 /create-project 草稿；创建前请先核对提议表单。"
        ))
        .clicked()
        {
            cx.emit(Intent::Ask {
                query: "/create-project ".into(),
                sources: Vec::new(),
            });
        }
        ui.separator();
        let visible = active == Some(Page::Chat);
        if self.chats.sidebar(ui, cx, visible) && !visible {
            next = Some(Page::Chat);
        }
        if let Some(page) = next {
            self.open(cx, page);
        }
    }

    /// Render only the current family's controls, including on the host's native section pages.
    pub(crate) fn workspace_bar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        use Tab::{Project, Workspace};
        if !cx.has_project() || self.binding != Some((cx.workspace_id, cx.project_id)) {
            return;
        }
        let Some(current) = Tab::current(cx, self.page) else {
            return;
        };
        if matches!(current, Project(Page::Tool(_)))
            || (cx.section == Section::Projects
                && (self.pending.is_some() || self.preview.is_some()))
        {
            return;
        }
        let select = tr!("Select material", "选取材料");
        let tabs = match current.rail() {
            Page::Papers => vec![
                (Project(Page::Papers), icons::BOOKS, tr!("Papers", "论文")),
                (
                    Project(Page::Watch),
                    icons::BELL,
                    tr!("Updates", "文献动态"),
                ),
                (
                    Workspace(Section::Notes),
                    icons::NOTEBOOK,
                    Section::Notes.label(),
                ),
                (Project(Page::Materials), icons::STACK, select),
                (
                    Project(Page::Draft),
                    icons::NOTE_PENCIL,
                    tr!("Draft note", "草拟笔记"),
                ),
            ],
            Page::Versions => vec![
                (
                    Project(Page::Versions),
                    icons::GIT_BRANCH,
                    tr!("History", "研究历程"),
                ),
                (
                    Project(Page::Trajectory),
                    icons::FLOW_ARROW,
                    tr!("Research trajectory", "研究轨迹"),
                ),
                (
                    Workspace(Section::Experiments),
                    icons::FLASK,
                    Section::Experiments.label(),
                ),
                (Workspace(Section::Code), icons::CODE, Section::Code.label()),
                (
                    Workspace(Section::Writing),
                    icons::PENCIL_LINE,
                    Section::Writing.label(),
                ),
                (Project(Page::Tasks), icons::KANBAN, tr!("Board", "看板")),
            ],
            Page::Hub if matches!(current, Project(Page::Assistant | Page::Setup)) => {
                ui.horizontal_wrapped(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    if kit::action(ui, icons::ARROW_LEFT, tr!("Back to overview", "返回总览"))
                        .clicked()
                    {
                        self.open(cx, Page::Hub);
                    }
                    if current == Project(Page::Assistant)
                        && kit::action(ui, icons::STACK, select).clicked()
                    {
                        self.open(cx, Page::Materials);
                    }
                });
                return;
            }
            _ => return,
        };
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for (tab, glyph, label) in tabs {
                if !kit::choice(ui, current == tab, glyph, label).clicked() {
                    continue;
                }
                match tab {
                    Workspace(section) => cx.emit(Intent::Navigate(section)),
                    Project(page) => {
                        if page == Page::Tasks
                            && tab != current
                            && !self.busy()
                            && let Some(record) = self.board.records.iter().rev().find(|record| {
                                record.task.state == TaskState::AwaitingUser
                                    || record.awaiting_import()
                            })
                        {
                            self.select_task(record.task.id);
                        }
                        self.open(cx, page);
                    }
                }
            }
        });
        ui.separator();
    }
}
