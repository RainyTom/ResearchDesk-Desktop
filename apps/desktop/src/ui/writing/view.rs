use super::{Desk, Intent, Panel, flow};
use crate::flow::tools::ExplorerTarget;
use crate::ui::kit::{self, icons};
use egui::{ScrollArea, Ui};
use rd_core::*;
use rd_writing::Mode;

fn title(file: &FileRef) -> &str {
    file.path
        .as_path()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(tr!("Untitled", "未命名"))
}

fn explorer_menu(row: &egui::Response) -> bool {
    let mut clicked = false;
    row.context_menu(|ui| {
        clicked = ui
            .button(tr!("Show in Explorer", "在资源管理器中显示"))
            .clicked();
        if clicked {
            ui.close();
        }
    });
    clicked
}

pub(super) enum ListAction {
    Move(usize, usize),
    Main,
    Remove,
}

impl Panel {
    pub(crate) fn has_draft_in(&self, root: RootId) -> bool {
        self.drafts.iter().any(|d| d.original.file.root == root)
    }

    pub fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.current(cx) {
            return;
        }
        kit::section(ui, tr!("Manuscripts", "稿件"));
        let mut action = None;
        for (i, book) in self.session.books.iter().enumerate() {
            let ms = &book.manuscript;
            let Some(file) = ms.main.as_ref().or_else(|| ms.dependencies.first()) else {
                continue;
            };
            let mode = if ms.mode == Mode::Latex {
                "LaTeX"
            } else {
                "Markdown"
            };
            let row = kit::nav_row(
                ui,
                i == self.session.current,
                icons::BOOK_OPEN,
                title(file),
                Some(mode),
            )
            .on_hover_text(file.path.to_string());
            if row.clicked() {
                action = Some(Intent::OpenFile(file.clone()));
            }
            if explorer_menu(&row) {
                action = Some(Intent::Explorer(ExplorerTarget::File(file.clone())));
            }
        }
        if self.session.books.is_empty() {
            kit::muted(ui, tr!("No files linked yet", "尚未关联稿件"));
        }
        ui.add_space(6.);
        ui.separator();
        kit::section(ui, tr!("Linked folders", "已关联目录"));
        for (root, path) in &cx.project_roots {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let row = kit::nav_row(ui, false, icons::FOLDER_OPEN, &name, None)
                .on_hover_text(path.display().to_string());
            if explorer_menu(&row) {
                action = Some(Intent::Explorer(ExplorerTarget::Folder(*root, None)));
            }
            if row.clicked() {
                let id = *root;
                self.pick(cx, Some(id));
                return;
            }
        }
        if kit::action(ui, icons::FOLDER_PLUS, tr!("Link folder", "关联目录")).clicked() {
            action = Some(Intent::AttachProject);
        }
        if let Some(msg) = action {
            cx.emit(msg);
        }
    }

    fn pick(&mut self, cx: &mut Desk, root: Option<RootId>) {
        let mut dialog = rfd::FileDialog::new()
            .set_title(tr!("Select existing manuscript files", "选择已有稿件文件"))
            .add_filter(
                tr!("Chapters and related files", "章节与关联文件"),
                &["md", "tex", "bib", "sty", "cls", "bst"],
            );
        if let Some((_, path)) = cx.project_roots.iter().find(|(id, _)| Some(*id) == root) {
            dialog = dialog.set_directory(path);
        }
        let Some(paths) = dialog.pick_files() else {
            return;
        };
        let result = paths
            .iter()
            .map(|path| {
                let file = flow::chosen_file(cx, path)?;
                let mode = flow::allowed_path(cx, &file)?;
                let doc = cx.roots.read_text(&file)?;
                if mode == Mode::Markdown {
                    flow::markdown_owner(&doc.text, &cx.project_name)?;
                }
                Ok(file)
            })
            .collect::<Result<Vec<_>>>();
        match result {
            Ok(files) => {
                for file in &files {
                    if let Err(err) = self.session.activate(file, cx.project_id) {
                        self.fail(cx, err);
                        return;
                    }
                }
                if let Some(first) = files.into_iter().next() {
                    self.persist(cx);
                    cx.emit(Intent::OpenFile(first));
                }
            }
            Err(err) => self.fail(cx, err),
        }
    }

    pub(super) fn list_action(&mut self, cx: &mut Desk, action: ListAction) -> Result<()> {
        let file = self.clean(cx)?.document.file.clone();
        let book = self
            .session
            .books
            .get_mut(self.session.current)
            .ok_or_else(|| {
                DeskError::Missing(tr!("Select a manuscript.", "请选择稿件。").into())
            })?;
        book.stale = true;
        let ms = &mut book.manuscript;
        match action {
            ListAction::Move(from, to) => ms.move_chapter(from, to)?,
            ListAction::Main if ms.mode == Mode::Latex && ms.chapters.contains(&file) => {
                ms.main = Some(file)
            }
            ListAction::Main => {
                return Err(DeskError::Invalid(
                    tr!("Choose a TeX file.", "请选择 TeX 文件。").into(),
                ));
            }
            ListAction::Remove => {
                self.session.unlink(&file);
                self.active = None;
                self.local_lines = None;
                self.rebinding = None;
            }
        }
        self.persist(cx);
        Ok(())
    }

    fn asset_list(&self, ui: &mut Ui, cx: &mut Desk) {
        let Some(book) = self.session.book() else {
            return;
        };
        let ms = &book.manuscript;
        for (i, file) in ms.files().enumerate() {
            let dependency = i >= ms.chapters.len();
            if i == 0 && !dependency {
                kit::section(ui, tr!("Chapter order", "章节顺序"));
            }
            if i == ms.chapters.len() {
                kit::section(ui, tr!("Related files", "关联文件"));
            }
            let tag = if self.draft(file).is_some() {
                Some(tr!("Draft", "旧草稿"))
            } else if ms.mode == Mode::Latex && ms.main.as_ref() == Some(file) {
                Some(tr!("Main", "主稿"))
            } else {
                None
            };
            let label = if dependency {
                file.path.to_string()
            } else {
                format!("{}. {}", i + 1, file.path)
            };
            let row = kit::nav_row(
                ui,
                self.session.active.as_ref() == Some(file),
                if dependency {
                    icons::FILE_CODE
                } else {
                    icons::FILE_TEXT
                },
                &label,
                tag,
            )
            .on_hover_text(file.path.to_string());
            if row.clicked() {
                cx.emit(Intent::OpenFile(file.clone()));
            }
            if explorer_menu(&row) {
                cx.emit(Intent::Explorer(ExplorerTarget::File(file.clone())));
            }
        }
    }

    fn selected(&mut self, ui: &mut Ui, cx: &mut Desk) -> Result<()> {
        let Some(opened) = &self.active else {
            return Ok(());
        };
        let file = &opened.document.file;
        let Some(sha) = opened.document.revision else {
            return Ok(());
        };
        ui.add(
            egui::Label::new(kit::emphasis(title(file), 18.))
                .wrap()
                .selectable(true),
        );
        if let Some(folder) = file
            .path
            .as_path()
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            ui.add(
                egui::Label::new(egui::RichText::new(folder.to_string_lossy()).weak())
                    .wrap()
                    .selectable(true),
            );
        }
        let digest = sha.to_string();
        ui.weak(trf!(
            "Revision {} · {} source markers",
            "版本 {} · {} 条出处",
            &digest[..12],
            opened.scan.markers.len()
        ))
        .on_hover_text(digest);
        if let Some(lines) = opened.jump {
            ui.label(trf!(
                "Source lines {}–{}",
                "来源行 {}–{}",
                lines.start,
                lines.end
            ));
        }
        let clean = self.draft(file).is_none();
        if !clean {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Recover the draft before using the disk file.",
                    "请先处理旧草稿，再交接磁盘文件。"
                ),
            );
        }
        ui.add_space(6.);
        let mut ask = false;
        let mut open = false;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(clean && !opened.document.text.is_empty(), |ui| {
                ask = kit::primary(
                    ui,
                    icons::CHAT_CIRCLE_TEXT,
                    tr!("Ask project AI", "问课题 AI"),
                )
                .on_hover_text(tr!(
                    "Attach this file or the located lines to an unsent question.",
                    "将该文件或定位行附到待发送的问题，不会自动发送。"
                ))
                .clicked();
            });
            open = ui
                .add_enabled_ui(clean, |ui| {
                    kit::action(ui, icons::ARROW_SQUARE_OUT, tr!("Open with…", "打开方式…"))
                })
                .inner
                .clicked();
            if kit::action(
                ui,
                icons::FOLDER_OPEN,
                tr!("Show in Explorer", "在资源管理器中显示"),
            )
            .clicked()
            {
                cx.emit(Intent::Explorer(ExplorerTarget::File(file.clone())));
            }
        });
        if ask {
            let evidence = self.support(cx)?;
            cx.emit(Intent::Ask {
                query: tr!("Which claims in this material need stronger evidence? Cite the relevant lines.", "这份材料中哪些论断还需要补充证据？请标出对应行号。").into(),
                sources: vec![evidence],
            });
        }
        if open {
            self.handoff(cx)?;
        }
        let Some(book) = self.session.book() else {
            return Ok(());
        };
        let ms = &book.manuscript;
        let mut action = None;
        ui.add_space(4.);
        ui.separator();
        kit::section(ui, tr!("File in manuscript", "稿件编排"));
        ui.add_enabled_ui(clean, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(i) = ms.chapters.iter().position(|f| f == file) {
                    if ms.mode == Mode::Latex
                        && ms.main.as_ref() != Some(file)
                        && kit::action(ui, icons::PUSH_PIN, tr!("Set as main", "设为主稿"))
                            .clicked()
                    {
                        action = Some(ListAction::Main);
                    }
                    if i > 0 && kit::action(ui, icons::ARROW_UP, tr!("Move up", "上移")).clicked()
                    {
                        action = Some(ListAction::Move(i, i - 1));
                    }
                    if i + 1 < ms.chapters.len()
                        && kit::action(ui, icons::ARROW_DOWN, tr!("Move down", "下移")).clicked()
                    {
                        action = Some(ListAction::Move(i, i + 1));
                    }
                }
                if kit::action(ui, icons::MINUS_CIRCLE, tr!("Unlink", "移出清单"))
                    .on_hover_text(tr!("Keep the original file on disk.", "不删除磁盘文件。"))
                    .clicked()
                {
                    action = Some(ListAction::Remove);
                }
            })
        });
        if let Some(action) = action {
            self.list_action(cx, action)?;
        }
        Ok(())
    }

    fn recovery(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.drafts.is_empty() {
            return;
        }
        ui.separator();
        kit::section(ui, tr!("Recovered drafts", "待恢复的旧草稿"));
        for draft in &self.drafts {
            let file = &draft.original.file;
            ui.add(egui::Label::new(kit::emphasis(file.path.to_string(), 14.)).wrap());
            ui.horizontal_wrapped(|ui| {
                if kit::action(ui, icons::COPY, tr!("Copy draft", "复制草稿")).clicked() {
                    ui.ctx().copy_text(draft.text.clone());
                    cx.status(tr!(
                        "Draft copied. The original and recovery copy are unchanged.",
                        "草稿已复制，原件和恢复副本均保留。"
                    ));
                }
                if kit::action(ui, icons::GIT_DIFF, tr!("Review save", "审核保存")).clicked()
                    && let Err(error) = self.propose(cx, file)
                {
                    cx.status(error.to_string());
                }
            });
        }
    }

    fn file_actions(&mut self, ui: &mut Ui, cx: &mut Desk, empty: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let add = tr!("Add existing files", "添加已有文件");
            if empty
                && kit::primary(
                    ui,
                    icons::CHAT_CIRCLE_TEXT,
                    tr!("Draft with AI", "与 AI 起草"),
                )
                .clicked()
            {
                cx.emit(Intent::DiscussProject(rd_research::Goal::Writing));
            }
            if kit::action(ui, icons::FOLDER_OPEN, add).clicked() {
                self.pick(cx, None);
            }
            if empty
                && kit::action(ui, icons::FOLDER_PLUS, tr!("Link folder", "关联目录")).clicked()
            {
                cx.emit(Intent::AttachProject);
            }
            if kit::action(ui, icons::QUOTES, tr!("Copy citation", "复制引文")).clicked() {
                cx.emit(Intent::Cite);
            }
            if crate::ui::extensions::overleaf_enabled(ui, cx) {
                self.overleaf.button(ui, cx);
            }
            if let Some(file) = &self.session.active
                && kit::tool(ui, icons::ARROWS_CLOCKWISE, tr!("Refresh file", "刷新文件")).clicked()
            {
                self.schedule_open(file.clone(), None, None);
                ui.ctx().request_repaint();
            }
        });
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        if !self.current(cx) {
            return;
        }
        let empty = self.session.book().is_none();
        if empty && self.request.is_none() && self.drafts.is_empty() {
            kit::workspace_start(
                ui,
                icons::PENCIL_LINE,
                tr!("Manuscripts", "文稿"),
                tr!(
                    "Draft a section in conversation or bring in an existing manuscript.",
                    "直接讨论你要写的内容，或接入已有的 Markdown、TeX 稿件。"
                ),
                |ui| self.file_actions(ui, cx, true),
            );
            return;
        }
        ui.label(kit::emphasis(tr!("Manuscript files", "稿件文件"), 20.));
        ui.add_space(4.);
        self.file_actions(ui, cx, empty);
        ui.separator();
        ui.add_space(4.);
        let details = |panel: &mut Self, ui: &mut Ui, cx: &mut Desk| {
            if panel.request.is_some() {
                ui.spinner();
            } else if let Err(err) = panel.selected(ui, cx) {
                panel.fail(cx, err);
            }
            panel.recovery(ui, cx);
        };
        if !empty && ui.available_width() >= 800. {
            let width = (ui.available_width() * 0.42).min(500.);
            let height = ui.available_height().max(0.);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ScrollArea::vertical()
                            .id_salt(("manuscript-assets", self.session.current))
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.asset_list(ui, cx));
                    },
                );
                ui.separator();
                ui.vertical(|ui| {
                    ScrollArea::vertical()
                        .id_salt(("manuscript-detail", &self.session.active))
                        .auto_shrink([false, false])
                        .show(ui, |ui| details(self, ui, cx));
                });
            });
        } else {
            ScrollArea::vertical()
                .id_salt(("manuscript-stacked", &self.session.active))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    details(self, ui, cx);
                    if self.active.is_some() {
                        ui.separator();
                    }
                    self.asset_list(ui, cx);
                });
        }
    }
}
