//! Rows are handles into this frame's workspace. Resolve a path only on activation.
use super::{Choice, Group, Section, ShellAction};
use crate::{
    desk::{Desk, Intent},
    ui::{
        kit::icons,
        shell::shortcuts::{Chord, Keymap, Shortcut},
    },
};
use egui::{Id, Key, Modifiers};
use rd_core::tr;
use regex::Regex;

pub(super) struct Catalog<'a> {
    pub cx: &'a Desk,
    pub tabs: &'a [String],
    pub active: Option<usize>,
    pub keys: &'a Keymap,
    /// Trimmed literal query, present only in All/Papers when non-empty.
    pub evidence_query: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Hash)]
pub(super) enum Hit {
    Search,
    Import,
    Translation,
    Settings,
    NewProject,
    NewTerminal,
    Assistant,
    LibraryChat,
    Tool(crate::ui::shell::StudyTool),
    Navigate(Section),
    Tab(usize),
    Project(usize),
    Paper(usize),
    Evidence,
}

pub(super) struct Row<'a> {
    pub icon: &'static str,
    pub title: &'a str,
    pub detail: &'a str,
    pub shortcut: Option<Chord>,
}

impl Catalog<'_> {
    pub fn collect(&self, group: Group, filter: Option<&Regex>, hits: &mut Vec<Hit>) {
        hits.clear();
        let include = |kind| group == Group::All || group == kind;
        let mut add = |hit| {
            if filter.is_none_or(|pattern| {
                let row = self.row(hit);
                pattern.is_match(row.title)
                    || pattern.is_match(row.detail)
                    || row
                        .shortcut
                        .is_some_and(|chord| pattern.is_match(&chord.to_string()))
            }) {
                hits.push(hit);
            }
        };
        if include(Group::Commands) {
            add(Hit::Search);
            add(Hit::Import);
            add(Hit::Translation);
            add(Hit::NewProject);
            let project = self.cx.has_project();
            if project {
                add(Hit::Assistant);
                add(Hit::NewTerminal);
            }
            add(Hit::LibraryChat);
            add(Hit::Navigate(Section::Models));
            add(Hit::Settings);
            add(Hit::Navigate(Section::Library));
            if project {
                for tool in crate::ui::shell::StudyTool::ALL {
                    add(Hit::Tool(tool));
                }
                for section in [Section::Projects, Section::Code, Section::Writing] {
                    add(Hit::Navigate(section));
                }
            } else {
                add(Hit::Navigate(Section::Projects));
            }
        }
        if include(Group::Tabs) {
            for index in 0..self.tabs.len() {
                add(Hit::Tab(index));
            }
        }
        if include(Group::Projects) {
            for index in 0..self.cx.projects.len() {
                add(Hit::Project(index));
            }
        }
        if include(Group::Papers) {
            for index in 0..self.cx.papers.len() {
                add(Hit::Paper(index));
            }
            // The typed query is the detail, so the escaped-literal filter
            // always admits this row even when no existing item matches.
            if self.evidence_query.is_some() {
                add(Hit::Evidence);
            }
        }
    }

    // The same screen index can refer to a different paper after background indexing.
    pub fn key(&self, hit: Hit) -> Id {
        match hit {
            Hit::Tab(i) => Id::NULL.with((hit, &self.tabs[i])),
            Hit::Project(i) => Id::NULL.with(self.cx.projects[i].id),
            Hit::Paper(i) => {
                let paper = &self.cx.papers[i];
                Id::NULL.with((paper.id, paper.sha, &paper.pdf, &paper.report))
            }
            _ => Id::NULL.with(hit),
        }
    }

    pub fn row(&self, hit: Hit) -> Row<'_> {
        let settings = tr!("Settings", "设置");
        let (icon, title, detail, shortcut) = match hit {
            Hit::Search => (
                icons::MAGNIFYING_GLASS,
                tr!("Search workspace", "搜索工作区"),
                tr!("Papers and notes", "文献与笔记"),
                self.keys.binding(Shortcut::Search),
            ),
            Hit::Import => (
                icons::FILE_PLUS,
                tr!("Import papers", "导入论文"),
                "PDF / DOI / BibTeX",
                self.keys.binding(Shortcut::Import),
            ),
            Hit::Translation => (
                icons::TRANSLATE,
                tr!("Translation models", "翻译模型"),
                settings,
                None,
            ),
            Hit::Settings => (
                icons::GEAR,
                settings,
                tr!("ResearchDesk", "研舟"),
                self.keys.binding(Shortcut::Settings),
            ),
            Hit::NewProject => (
                icons::FOLDER_PLUS,
                tr!("New project", "新建课题"),
                Section::Projects.label(),
                None,
            ),
            Hit::NewTerminal => (
                crate::ui::shell::StudyTool::Terminal.icon(),
                Shortcut::NewTerminal.label(),
                self.cx.project_name.as_str(),
                self.keys.binding(Shortcut::NewTerminal),
            ),
            Hit::Assistant => (
                icons::CHAT_CIRCLE_TEXT,
                tr!("Research assistant", "研究助手"),
                self.cx.project_name.as_str(),
                None,
            ),
            Hit::LibraryChat => (
                icons::CHAT_CIRCLE_TEXT,
                tr!("Library assistant", "文献库助手"),
                Section::Library.label(),
                None,
            ),
            Hit::Tool(tool) => (tool.icon(), tool.label(), &*self.cx.project_name, None),
            Hit::Navigate(Section::Models) => (
                icons::CPU,
                tr!("Models & API", "模型与 API"),
                settings,
                None,
            ),
            Hit::Navigate(section) => {
                (section.glyph(), section.label(), tr!("Go to", "前往"), None)
            }
            Hit::Tab(i) => {
                let detail = if self.active == Some(i) {
                    tr!("Active tab", "当前标签")
                } else {
                    tr!("Open tab", "已打开的标签")
                };
                (icons::FILES, self.tabs[i].as_str(), detail, None)
            }
            Hit::Project(i) => {
                let project = &self.cx.projects[i];
                let detail = if project.id == self.cx.project_id {
                    tr!("Current project", "当前课题")
                } else {
                    tr!("Switch project", "切换课题")
                };
                (icons::FOLDER_SIMPLE, project.name.as_str(), detail, None)
            }
            Hit::Paper(i) => {
                let paper = &self.cx.papers[i];
                let icon = if paper.pdf.is_some() {
                    icons::FILE_PDF
                } else if paper.report.is_some() {
                    icons::FILE_TEXT
                } else {
                    icons::BOOKS
                };
                (icon, paper.title.as_str(), paper.key.as_str(), None)
            }
            Hit::Evidence => (
                icons::FILE_MAGNIFYING_GLASS,
                tr!("Search evidence", "搜索证据"),
                self.evidence_query.unwrap_or_default(),
                Some(Chord::new(Key::Enter, Modifiers::CTRL)),
            ),
        };
        Row {
            icon,
            title,
            detail,
            shortcut,
        }
    }

    pub fn choose(&self, hit: Hit) -> Choice {
        match hit {
            Hit::Search => Choice::Shell(ShellAction::Search),
            Hit::Import => Choice::Shell(ShellAction::Import),
            Hit::Settings => Choice::Shell(ShellAction::ModelCenter),
            Hit::Translation => Choice::Intent(Intent::OpenTranslationModels),
            Hit::NewProject => Choice::Intent(Intent::NewProject),
            Hit::NewTerminal => Choice::Shell(ShellAction::NewTerminal),
            Hit::Assistant => Choice::Intent(Intent::OpenAgentChat),
            Hit::LibraryChat => Choice::Intent(Intent::OpenLibraryChat),
            Hit::Tool(tool) => Choice::Shell(ShellAction::Study(tool)),
            Hit::Navigate(section) => Choice::Intent(Intent::Navigate(section)),
            Hit::Tab(i) => Choice::Shell(ShellAction::Select(i)),
            Hit::Project(i) => {
                let id = self.cx.projects[i].id;
                Choice::Intent(if id == self.cx.project_id {
                    Intent::Navigate(Section::Projects)
                } else {
                    Intent::SwitchProject(id)
                })
            }
            Hit::Evidence => self
                .evidence_query
                .map_or(Choice::Cancel, |query| Choice::Evidence(query.to_owned())),
            Hit::Paper(i) => {
                let paper = &self.cx.papers[i];
                Choice::Intent(if let Some(path) = &paper.pdf {
                    Intent::OpenPdf {
                        path: path.clone(),
                        sha: paper.sha,
                        page: None,
                        boxes: vec![],
                    }
                } else if let Some(file) = &paper.report {
                    Intent::OpenFile(file.clone())
                } else {
                    Intent::Search(paper.title.clone())
                })
            }
        }
    }
}
