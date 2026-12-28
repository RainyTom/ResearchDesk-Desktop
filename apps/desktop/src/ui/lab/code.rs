//! Source tree, versioned handoffs and recovery of legacy drafts.
use super::{Jobs, Message, State};
use crate::flow::lab::Draft;
use crate::{
    desk::{Desk, Intent},
    flow::tools::{ExplorerTarget, ToolTarget},
    ui::{
        diff,
        kit::{self, icons},
        shell::Section,
    },
};
use egui::{ScrollArea, Ui};
use rd_core::{
    DeskError, Document, Evidence, EvidenceId, FileRef, LineSpan, RelPath, Result, Revision,
    Source, TaskId, tr, trf,
};
use rd_lab::{Entry, SearchHit};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[cfg(test)]
mod tests;

fn file_menu(row: &egui::Response, cx: &mut Desk, root: rd_core::RootId, path: &RelPath) {
    row.context_menu(|ui| {
        if ui.button(tr!("Open with…", "打开方式…")).clicked() {
            cx.handoff(
                ToolTarget::ProjectFile(FileRef {
                    root,
                    path: path.clone(),
                }),
                cx.scope(),
            );
            ui.close();
        }
        if ui
            .button(tr!("Show in Explorer", "在资源管理器中显示"))
            .clicked()
        {
            cx.emit(Intent::Explorer(ExplorerTarget::File(FileRef {
                root,
                path: path.clone(),
            })));
            ui.close();
        }
    });
}

impl super::Panel {
    /// Selected project file, including files that cannot supply UTF-8 context.
    pub(crate) fn current_file(&self) -> Option<&FileRef> {
        self.state.code.current.as_ref()
    }

    pub(crate) fn tree_activation(&self) -> u64 {
        self.state.code.activation
    }

    pub(crate) fn has_draft_in(&self, root: rd_core::RootId) -> bool {
        self.state.code.drafts.keys().any(|file| file.root == root)
    }
}

struct Resource {
    document: Document,
    count: u32,
    lines: LineSpan,
}

impl Resource {
    fn new(document: Document, requested: Option<LineSpan>) -> Result<Self> {
        let count = document.text.lines().count() as u32;
        if let Some(span) = requested
            && (span.start == 0 || span.start > span.end || span.end > count)
        {
            return Err(DeskError::Conflict(
                tr!(
                    "The selected lines no longer exist. Refresh the search or check a snapshot.",
                    "选定行已不存在，请重新搜索或核对快照。"
                )
                .into(),
            ));
        }
        // Empty files still have a valid insertion point for external opening.
        let lines = requested.unwrap_or(LineSpan { start: 1, end: 1 });
        Ok(Self {
            document,
            count,
            lines,
        })
    }

    fn ask(&self, cx: &mut Desk, sha: Revision) {
        let mut lines = self.document.text.split_inclusive('\n');
        let start = lines
            .by_ref()
            .take((self.lines.start - 1) as usize)
            .map(str::len)
            .sum::<usize>();
        let len = lines
            .take((self.lines.end - self.lines.start + 1) as usize)
            .map(str::len)
            .sum::<usize>();
        let excerpt = self.document.text[start..start + len].trim_end_matches('\n');
        if excerpt.trim().is_empty() {
            cx.status(tr!("Select lines containing text.", "请选择包含文字的行。"));
            return;
        }
        cx.emit(Intent::Ask {
            query: String::new(),
            sources: vec![Evidence {
                id: EvidenceId::new(),
                source: Source::Text {
                    file: self.document.file.clone(),
                    sha,
                    lines: self.lines,
                },
                excerpt: excerpt.to_owned(),
                verified: false,
            }],
        });
    }

    fn range(&mut self, ui: &mut Ui) {
        if self.count == 0 {
            kit::muted(ui, tr!("Empty file", "空文件"));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Start line", "起始行"));
            if ui
                .add(egui::DragValue::new(&mut self.lines.start).range(1..=self.count))
                .changed()
            {
                self.lines.end = self.lines.end.max(self.lines.start);
            }
            ui.label(tr!("End line", "结束行"));
            ui.add(egui::DragValue::new(&mut self.lines.end).range(self.lines.start..=self.count));
            kit::muted(ui, &trf!("{} lines total", "共 {} 行", self.count));
        });
    }
}

#[derive(Default)]
pub(super) struct Code {
    activation: u64,
    current: Option<FileRef>,
    source: Option<Resource>,
    drafts: HashMap<FileRef, Draft>,
    tree: BTreeMap<Option<RelPath>, Vec<Entry>>,
    expanded: BTreeSet<RelPath>,
    query: String,
    found: Vec<SearchHit>,
    next_line: Option<(FileRef, u32)>,
    exact_lines: Option<LineSpan>,
    opening: Option<TaskId>,
    searching: Option<TaskId>,
    comparing: Option<TaskId>,
    showing: Option<String>,
}

impl Code {
    pub(super) fn switch_root(&mut self) {
        *self = Self {
            activation: self.activation.wrapping_add(1),
            drafts: std::mem::take(&mut self.drafts),
            ..Self::default()
        };
    }

    pub(super) fn pending_edit(&self, file: Option<&FileRef>) -> Option<rd_core::Change> {
        let draft = match file {
            Some(file) => self.drafts.get(file),
            None => self
                .current
                .as_ref()
                .and_then(|f| self.drafts.get(f))
                .or_else(|| self.drafts.values().next()),
        }?;
        Some(draft.original.change(&draft.text))
    }

    pub(super) fn restore_draft(&mut self, draft: Draft) {
        if draft.original.revision.is_none() || draft.original.text != draft.text {
            self.drafts
                .entry(draft.original.file.clone())
                .or_insert(draft);
        }
    }

    pub(super) fn failed(&mut self, task: TaskId) {
        if self.opening == Some(task) {
            self.opening = None;
            self.source = None;
            self.exact_lines = None;
        }
        if self.searching == Some(task) {
            self.searching = None;
        }
        if self.comparing == Some(task) {
            self.comparing = None;
        }
    }

    fn tree_rows(
        &self,
        ui: &mut Ui,
        cx: &mut Desk,
        root: rd_core::RootId,
        parent: Option<RelPath>,
        click: &mut Option<(RelPath, bool)>,
    ) {
        let Some(entries) = self.tree.get(&parent) else {
            kit::muted(ui, tr!("Loading…", "载入中…"));
            return;
        };
        if entries.is_empty() {
            kit::muted(ui, tr!("No visible source files", "无可见源码"));
        }
        for entry in entries {
            let name = entry.path.as_path().file_name().unwrap().to_string_lossy();
            if entry.directory {
                let expanded = self.expanded.contains(&entry.path);
                let folder = if expanded {
                    icons::FOLDER_OPEN
                } else {
                    icons::FOLDER
                };
                let row = kit::nav_row(ui, false, folder, &name, None).on_hover_ui(|ui| {
                    ui.label(entry.path.to_string());
                });
                super::folder_menu(&row, cx, root, Some(&entry.path));
                if row.clicked() {
                    *click = Some((entry.path.clone(), true));
                }
                if expanded {
                    ui.indent(&entry.path, |ui| {
                        self.tree_rows(ui, cx, root, Some(entry.path.clone()), click)
                    });
                }
            } else {
                let active = self
                    .current
                    .as_ref()
                    .is_some_and(|file| file.path == entry.path);
                let row =
                    kit::nav_row(ui, active, icons::FILE_CODE, &name, None).on_hover_ui(|ui| {
                        ui.label(trf!(
                            "{}  ·  {} bytes",
                            "{}  ·  {} 字节",
                            entry.path,
                            entry.size
                        ));
                    });
                file_menu(&row, cx, root, &entry.path);
                if row.clicked() {
                    *click = Some((entry.path.clone(), false));
                }
            }
        }
    }
}

impl State {
    pub(super) fn discard_file(&mut self, file: &FileRef, cx: &mut Desk) {
        let Some(draft) = self.code.drafts.get(file) else {
            return;
        };
        if let Some(work) = &self.work
            && let Err(e) = work.draft(&draft.original, None, &mut self.draft_files)
        {
            self.warn(cx, e.to_string());
            return;
        }
        self.code.drafts.remove(file);
        if self.code.current.as_ref() == Some(file) {
            self.code.opening = None;
            if self
                .code
                .source
                .as_ref()
                .is_none_or(|s| s.document.revision.is_none())
            {
                self.code.current = None;
                self.code.source = None;
            }
        }
    }

    pub(super) fn save(&self, cx: &mut Desk) {
        let Some(source) = &self.code.source else {
            return;
        };
        let Some(draft) = self.code.drafts.get(&source.document.file) else {
            return;
        };
        if draft.original.revision != source.document.revision {
            cx.status(tr!(
                "The disk version changed. Copy the draft to reconcile it externally.",
                "磁盘版本已变化，请复制草稿后在外部工具中核对。"
            ));
            return;
        }
        cx.emit(Intent::Propose(draft.original.change(&draft.text)));
    }

    pub(super) fn saved(&mut self, document: Document, jobs: &Jobs, cx: &mut Desk) {
        let current = self.code.current.as_ref() == Some(&document.file);
        let draft = self.code.drafts.get(&document.file);
        if !current && draft.is_none() {
            return;
        }
        // A different approved proposal must not erase or rebase a recovered draft.
        if draft.is_some_and(|d| d.text == document.text) && document.revision.is_some() {
            self.discard_file(&document.file, cx);
        }
        if self.active == Some(document.file.root) {
            self.refresh_tree(jobs, cx);
        }
        if current {
            self.code.current = Some(document.file.clone());
            self.code.opening = None;
            self.code.comparing = None;
            self.code.showing = None;
            self.code.source = Some(Resource::new(document, None).expect("no requested range"));
        }
    }

    pub(super) fn open(
        &mut self,
        jobs: &Jobs,
        cx: &mut Desk,
        file: FileRef,
        exact: Option<(Revision, LineSpan)>,
    ) {
        if !self.roots.iter().any(|b| b.id == file.root) {
            self.warn(
                cx,
                tr!(
                    "This file is not in a code folder linked to this project",
                    "此文件未绑定到本课题的工程"
                )
                .into(),
            );
            return;
        }
        self.activate(file.root, jobs, cx);
        self.code.showing = None;
        self.code.comparing = None;
        self.code.source = None;
        self.code.exact_lines = exact.map(|(_, span)| span);
        let hit = self.code.next_line.take().filter(|(f, _)| *f == file);
        let line = self
            .code
            .exact_lines
            .map(|span| span.start)
            .or_else(|| hit.map(|(_, n)| n));
        self.code.current = Some(file.clone());
        self.code.opening = Some(jobs.submit(cx, move |w| w.open(file, line, exact)));
    }
    pub(super) fn code_event(&mut self, cx: &mut Desk, task: TaskId, message: Message) {
        match message {
            Message::Entries(id, path, entries) if self.active == Some(id) => {
                self.code.tree.insert(path, entries);
            }
            Message::Found(id, hits)
                if self.active == Some(id) && self.code.searching == Some(task) =>
            {
                self.code.searching = None;
                cx.status(trf!(
                    "Matching lines: {} · Showing up to 500",
                    "命中 {} 行 · 最多显示 500 行",
                    hits.len()
                ));
                self.code.found = hits;
            }
            Message::CompareFile(file, before)
                if self.code.current.as_ref() == Some(&file)
                    && self.code.comparing == Some(task) =>
            {
                self.code.comparing = None;
                self.code.showing = Some(before);
            }
            Message::Opened(opened) if self.code.opening == Some(task) => {
                self.code.opening = None;
                let file = opened.document.file.clone();
                if self.code.current.as_ref() != Some(&file) {
                    return;
                }
                if let Some(draft) = opened.draft {
                    self.code.restore_draft(draft);
                }
                if opened.exact && self.code.drafts.contains_key(&file) {
                    self.warn(
                        cx,
                        tr!(
                            "Recover the local draft before following this citation.",
                            "请先处理本地草稿，再定位出处。"
                        )
                        .into(),
                    );
                    return;
                }
                let requested = self.code.exact_lines.take().or_else(|| {
                    opened.line.map(|line| LineSpan {
                        start: line,
                        end: line,
                    })
                });
                match Resource::new(opened.document, requested) {
                    Ok(source) => self.code.source = Some(source),
                    Err(e) => self.warn(cx, e.to_string()),
                }
            }
            _ => (),
        }
    }
    fn refresh_tree(&mut self, jobs: &Jobs, cx: &mut Desk) {
        if let Some(root) = self.binding().cloned() {
            self.code.expanded.clear();
            self.code.tree.clear();
            jobs.submit(cx, move |work| work.expand(root, None));
        }
    }
    pub(super) fn code_tree(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        if !self.code.drafts.is_empty() {
            kit::section(ui, tr!("Recover drafts", "恢复本地草稿"));
            for file in &self.draft_files {
                let Some(draft) = self.code.drafts.get(file) else {
                    continue;
                };
                let binding = self.roots.iter().find(|b| b.id == file.root);
                let label = format!(
                    "{} · {}",
                    binding.map_or(tr!("Offline", "离线"), super::Binding::title),
                    file.path
                );
                let row =
                    kit::nav_row(ui, false, icons::NOTE_PENCIL, &label, None).on_hover_text(label);
                if binding.is_some() {
                    file_menu(&row, cx, file.root, &file.path);
                    if row.clicked() {
                        cx.emit(Intent::OpenFile(file.clone()));
                    }
                } else if kit::action(ui, icons::COPY, tr!("Copy draft", "复制草稿")).clicked()
                {
                    ui.ctx().copy_text(draft.text.clone());
                }
            }
        }
        let Some(id) = self.active else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            kit::section(ui, tr!("Source", "源码"));
            if kit::tool(
                ui,
                icons::ARROW_CLOCKWISE,
                tr!("Refresh source tree", "刷新源码树"),
            )
            .clicked()
            {
                self.refresh_tree(jobs, cx);
            }
            if !self.code.found.is_empty()
                && kit::tool(ui, icons::X, tr!("Clear search results", "清除查找结果")).clicked()
            {
                self.code.found.clear();
            }
            if self.code.searching.is_some() {
                ui.spinner();
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.code.query)
                    .desired_width((ui.available_width() - 44.).max(40.))
                    .hint_text(tr!("Search code", "查找项目文本")),
            )
            .on_hover_text(tr!(
                "Search visible UTF-8 source files up to 8 MiB. Shows up to 500 lines.",
                "搜索 8 MiB 内的 UTF-8 可见源码，最多 500 行"
            ));
            if kit::tool(
                ui,
                icons::MAGNIFYING_GLASS,
                tr!("Find in files", "跨文件查找"),
            )
            .clicked()
                && let Some(root) = self.binding().cloned()
            {
                let query = self.code.query.clone();
                self.code.searching = Some(jobs.submit(cx, move |w| w.search(root, query)));
            }
        });
        if !self.code.found.is_empty() {
            kit::section(
                ui,
                &trf!("Matches · {}", "命中行 · {}", self.code.found.len()),
            );
        }
        for hit in &self.code.found {
            let text = format!("{}:{}  {}", hit.file.path, hit.line, hit.snippet);
            let row = kit::nav_row(ui, false, icons::FILE_TEXT, &text, None).on_hover_text(text);
            file_menu(&row, cx, hit.file.root, &hit.file.path);
            if row.clicked() {
                self.code.next_line = Some((hit.file.clone(), hit.line));
                cx.emit(Intent::OpenFile(hit.file.clone()));
            }
        }
        if !self.code.found.is_empty() {
            ui.separator();
        }
        let mut click = None;
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            ui.spacing_mut().indent = 12.;
            self.code.tree_rows(ui, cx, id, None, &mut click);
        });
        if let Some((path, directory)) = click {
            if !directory {
                cx.emit(Intent::OpenFile(FileRef { root: id, path }));
            } else if !self.code.expanded.remove(&path) {
                self.code.expanded.insert(path.clone());
                if let Some(root) = self.binding().cloned() {
                    jobs.submit(cx, move |w| w.expand(root, Some(path)));
                }
            }
        }
    }
    pub(super) fn code_body(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        let Some(binding) = self.binding() else {
            kit::workspace_start(
                ui,
                icons::CODE,
                tr!("Add code to this project", "添加课题代码"),
                tr!(
                    "Link an existing folder or import a Git repository. Select lines of code to discuss them in project chat.",
                    "关联已有工程或从 Git 导入仓库。打开源码后，选中需要讨论的代码行即可提问。"
                ),
                |ui| self.project_controls(ui, jobs, cx),
            );
            return;
        };
        let root = binding.id;
        let title = kit::emphasis(binding.title(), 17.);
        let path = binding.path.display().to_string();
        crate::ui::ides::header(ui, cx, Some(root), |ui, cx| {
            ui.label(kit::icon(icons::FOLDER_OPEN));
            let folder = ui
                .add(egui::Label::new(title).wrap().sense(egui::Sense::click()))
                .on_hover_text(path);
            super::folder_menu(&folder, cx, root, None);
            if kit::action(ui, icons::FLASK, tr!("Experiments", "实验与运行")).clicked() {
                cx.emit(Intent::Navigate(Section::Experiments));
            }
        });
        ui.separator();
        ScrollArea::vertical()
            .id_salt(("source-details", &self.code.current))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.file_details(ui, jobs, cx);
            });
    }

    fn file_details(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        if self.code.opening.is_some() {
            ui.spinner();
            ui.label(tr!("Checking the version on disk…", "正在核对磁盘版本…"));
            return;
        }
        let Some(file) = self.code.current.as_ref() else {
            kit::muted(
                ui,
                tr!(
                    "Select a file or search result to open externally or ask project chat.",
                    "选择源码文件或搜索结果，再用外部应用打开或询问课题 AI。"
                ),
            );
            return;
        };
        ui.add_space(8.);
        let path = file.path.as_path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        ui.add(egui::Label::new(kit::emphasis(name.as_ref(), 18.)).wrap());
        if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            kit::muted(ui, &folder.to_string_lossy());
        }
        if let Some(draft) = self.code.drafts.get(file) {
            let disk = self.code.source.as_ref().map(|s| &s.document);
            let matches = disk.is_some_and(|d| d.revision == draft.original.revision);
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("Recovered local draft", "已恢复本地草稿"),
            );
            ui.horizontal_wrapped(|ui| {
                if kit::action(ui, icons::COPY, tr!("Copy draft", "复制草稿")).clicked() {
                    ui.ctx().copy_text(draft.text.clone());
                }
                if matches
                    && kit::primary(
                        ui,
                        icons::FLOPPY_DISK,
                        tr!("Review and save draft", "核对并保存草稿"),
                    )
                    .clicked()
                {
                    self.save(cx);
                }
                if kit::action(
                    ui,
                    icons::ARROWS_CLOCKWISE,
                    tr!("Check disk version", "核对磁盘版本"),
                )
                .clicked()
                {
                    cx.emit(Intent::OpenFile(file.clone()));
                }
            });
            if !matches {
                kit::muted(
                    ui,
                    tr!(
                        "Disk version changed or unavailable. Copy the draft to reconcile it externally.",
                        "磁盘版本已变化或不可用。请复制草稿，在外部工具中核对。"
                    ),
                );
            }
            if let Some(doc) = disk {
                kit::muted(ui, tr!("Disk → recovered draft", "磁盘版本 → 恢复的草稿"));
                diff::preview(ui, &doc.text, &draft.text);
            }
            return;
        }
        let Some(source) = self.code.source.as_mut() else {
            kit::muted(
                ui,
                tr!(
                    "No text preview. Choose an app for the file on disk, or locate it in Explorer.",
                    "无可用文本预览。可为磁盘文件选择应用，或在资源管理器中定位。"
                ),
            );
            ui.horizontal_wrapped(|ui| {
                if kit::primary(ui, icons::ARROW_SQUARE_OUT, tr!("Open with…", "打开方式…"))
                    .clicked()
                {
                    cx.handoff(ToolTarget::ProjectFile(file.clone()), cx.scope());
                }
                if kit::action(ui, icons::FOLDER_OPEN, ToolTarget::reveal_label()).clicked() {
                    cx.handoff(ToolTarget::Reveal(file.clone()), cx.scope());
                }
                if kit::action(ui, icons::ARROWS_CLOCKWISE, tr!("Retry", "重试")).clicked() {
                    cx.emit(Intent::OpenFile(file.clone()));
                }
            });
            return;
        };
        let Some(sha) = source.document.revision else {
            return;
        };
        let digest = sha.to_string();
        let ending = if source.document.crlf { "CRLF" } else { "LF" };
        ui.label(
            egui::RichText::new(format!("UTF-8 · {ending} · SHA-256 {}", &digest[..12])).weak(),
        )
        .on_hover_text(digest);
        ui.add_space(8.);
        ui.push_id((file, sha), |ui| source.range(ui));
        ui.add_space(6.);
        ui.horizontal_wrapped(|ui| {
            if kit::primary(ui, icons::ARROW_SQUARE_OUT, tr!("Open with…", "打开方式…")).clicked()
            {
                cx.handoff(
                    ToolTarget::CodeLocation {
                        file: file.clone(),
                        lines: source.lines,
                        sha,
                    },
                    cx.scope(),
                );
            }
            if kit::action(
                ui,
                icons::FOLDER_OPEN,
                tr!("Show in Explorer", "在资源管理器中显示"),
            )
            .clicked()
            {
                cx.emit(Intent::Explorer(ExplorerTarget::File(file.clone())));
            }
            if source.count > 0
                && kit::action(
                    ui,
                    icons::CHAT_CIRCLE,
                    tr!("Ask project chat", "询问课题 AI"),
                )
                .clicked()
            {
                source.ask(cx, sha);
            }
        });
        if source.count > 0 {
            kit::muted(
                ui,
                tr!(
                    "Only the selected lines are added to chat. Nothing is sent until you confirm.",
                    "仅将选定行加入课题对话，确认前不会发送。"
                ),
            );
        }
        ui.add_space(6.);
        ui.separator();
        if kit::action(
            ui,
            icons::ARROWS_CLOCKWISE,
            tr!("Check disk version", "核对磁盘版本"),
        )
        .clicked()
        {
            cx.emit(Intent::OpenFile(file.clone()));
        }
        if self.code.comparing.is_some() {
            ui.spinner();
            kit::muted(ui, tr!("Checking snapshot…", "正在核对快照…"));
        } else if let Some(before) = &self.code.showing {
            let back =
                kit::action(ui, icons::ARROW_LEFT, tr!("Back to file", "返回文件信息")).clicked();
            kit::muted(ui, tr!("Snapshot → disk version", "历史快照 → 磁盘版本"));
            diff::preview(ui, before, &source.document.text);
            if back {
                self.code.showing = None;
            }
        } else if kit::action(
            ui,
            icons::GIT_DIFF,
            tr!("Compare with last snapshot", "与上次快照比较"),
        )
        .clicked()
        {
            if let Some(run) = self.runs.iter().find(|r| contains_file(r, file)).cloned() {
                let file = file.clone();
                self.code.comparing = Some(jobs.submit(cx, move |w| w.compare_file(file, run)));
            } else {
                cx.status(tr!(
                    "No snapshot contains this file",
                    "没有包含该文件的快照"
                ));
            }
        }
    }

    pub(super) fn code_inspector(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        kit::section(ui, tr!("Source version", "源码版本"));
        let Some(source) = &self.code.source else {
            kit::muted(
                ui,
                tr!(
                    "Select a file to check its version.",
                    "选择文件以核对版本。"
                ),
            );
            return;
        };
        let file = &source.document.file;
        ui.strong(file.path.to_string());
        if let Some(sha) = source.document.revision {
            ui.collapsing(tr!("File digest", "文件版本摘要"), |ui| {
                ui.monospace(sha.to_string());
            });
        }
        if self.code.drafts.contains_key(file) {
            return;
        }
        ui.separator();
        kit::section(ui, tr!("Snapshots", "历史快照"));
        let mut snapshots = self
            .runs
            .iter()
            .filter(|r| contains_file(r, file))
            .peekable();
        if snapshots.peek().is_none() {
            kit::muted(
                ui,
                tr!("No snapshot contains this file", "没有包含该文件的快照"),
            );
        }
        for run in snapshots {
            let title = format!(
                "{} · {}",
                &run.id.to_string()[..8],
                run.experiment.hypothesis
            );
            if kit::nav_row(ui, false, icons::GIT_DIFF, &title, None)
                .on_hover_text(&title)
                .clicked()
            {
                let selected = file.clone();
                let run = run.clone();
                self.code.showing = None;
                self.code.comparing = Some(jobs.submit(cx, move |w| w.compare_file(selected, run)));
            }
        }
    }
}

fn contains_file(run: &rd_lab::Run, file: &FileRef) -> bool {
    run.linked.is_none()
        && run.experiment.root_id == file.root
        && run
            .experiment
            .source_manifest
            .files
            .iter()
            .any(|f| f.path == file.path)
}
