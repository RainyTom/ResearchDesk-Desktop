//! Project metadata, paper links and explicit local grants.
mod entry;
#[cfg(test)]
mod tests;

use super::*;
use crate::flow::{research::SharedNote, tools::ExplorerTarget};

fn search_options(ui: &mut Ui, project: &mut Project) -> bool {
    let local = ui.checkbox(
        &mut project.local,
        tr!(
            "Find relevant passages in selected papers and notes",
            "从所选论文和已加入的笔记中匹配相关段落"
        ),
    );
    let online = ui.checkbox(
        &mut project.online,
        tr!(
            "Show online search (confirm each time)",
            "在线查找入口（逐次确认）"
        ),
    );
    local.changed() || online.changed()
}

/// Canonical form without requiring the whole path to exist: resolve the longest
/// existing ancestor (drive aliases and junctions included) and re-append the rest.
fn canonical_best_effort(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(found) = path.canonicalize() {
        return found;
    }
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut ancestor = path;
    while let Some(parent) = ancestor.parent() {
        if let Some(name) = ancestor.file_name() {
            suffix.push(name.to_os_string());
        }
        ancestor = parent;
        if let Ok(found) = ancestor.canonicalize() {
            let mut out = found;
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return out;
        }
    }
    path.to_path_buf()
}

fn path_components(path: &std::path::Path) -> Vec<String> {
    path.components()
        .map(|part| {
            let text = part.as_os_str().to_string_lossy().to_lowercase();
            let text = text
                .strip_prefix(r"\\?\")
                .or_else(|| text.strip_prefix(r"\\.\"))
                .unwrap_or(&text)
                .to_owned();
            text
        })
        .filter(|part| part != ".")
        .collect()
}

fn is_component_prefix(prefix: &[String], path: &[String]) -> bool {
    prefix.len() <= path.len() && prefix == &path[..prefix.len()]
}

/// A chosen existing root must never overlap the managed data tree in either
/// direction: the data folder itself, its projects container, any managed home,
/// any descendant of one, or any ancestor of the data folder all collide.
/// Unrelated folders outside the data tree stay selectable. The comparison is
/// component-aware and case-insensitive over canonical forms.
fn overlaps_managed_data(cx: &Desk, chosen: &std::path::Path) -> bool {
    let data = canonical_best_effort(cx.data_folder());
    let data_components = path_components(&data);
    let chosen_components = path_components(chosen);
    is_component_prefix(&chosen_components, &data_components)
        || is_component_prefix(&data_components, &chosen_components)
}

fn check<T: Copy + PartialEq>(ui: &mut Ui, values: &mut Vec<T>, id: T, text: &str) -> bool {
    let mut checked = values.contains(&id);
    if !ui.checkbox(&mut checked, text).changed() {
        return false;
    }
    if checked {
        values.push(id);
    } else {
        values.retain(|item| *item != id);
    }
    true
}

impl Panel {
    pub(super) fn project_list(ui: &mut Ui, cx: &mut Desk, entry: bool) {
        let mut action = None;
        for project in &cx.projects {
            let active = project.id == cx.project_id;
            let glyph = if active {
                icons::FOLDER_OPEN
            } else {
                icons::FOLDER
            };
            let response = ui
                .push_id(project.id, |ui| {
                    if entry {
                        let icon = kit::icon(glyph)
                            .size(18.)
                            .color(ui.visuals().hyperlink_color);
                        let row = Button::new((
                            icon,
                            kit::row_text(kit::emphasis(&project.name, 15.)),
                            egui::Atom::grow(),
                            kit::icon(icons::CARET_RIGHT).weak(),
                        ))
                        .frame_when_inactive(false)
                        .gap(12.)
                        .corner_radius(9)
                        .min_size(egui::vec2(ui.available_width(), 46.))
                        .truncate();
                        ui.add(row)
                            .accessible_name(&project.name)
                            .on_hover_text(&project.name)
                    } else {
                        kit::nav_row(ui, active, glyph, &project.name, None)
                    }
                })
                .inner;
            if response.gained_focus() {
                response.scroll_to_me(None);
            }
            if response.clicked() {
                action = Some(if active {
                    Intent::OpenAgentChat
                } else {
                    Intent::SwitchProject(project.id)
                });
                if !entry && cx.has_project() {
                    ui.close();
                }
            }
            let reveal = |ui: &mut Ui| {
                if kit::action(
                    ui,
                    icons::FOLDER_OPEN,
                    tr!("Open in File Explorer", "在资源管理器中打开"),
                )
                .clicked()
                {
                    action = Some(Intent::Explorer(ExplorerTarget::Project(project.id)));
                    ui.close();
                }
            };
            if entry || !cx.has_project() {
                response.context_menu(reveal);
            } else {
                // Only the nested row menu uses private state. The workspace switcher
                // must relinquish egui's popup slot when another tool is opened.
                let key = response.id.with("project-row-menu");
                let mut show = response.secondary_clicked()
                    || (ui.ctx().read_response(key).is_some()
                        && ui.data(|data| data.get_temp::<bool>(key).unwrap_or(false)));
                if show {
                    egui::Popup::menu(&response)
                        .id(key)
                        .open_bool(&mut show)
                        .align(egui::RectAlign::RIGHT_START)
                        .show(reveal);
                    ui.data_mut(|data| data.insert_temp(key, show));
                }
            }
        }
        if let Some(intent) = action {
            cx.emit(intent);
        }
    }

    /// Fixed 56-point footer; only the project list inside the menu scrolls.
    pub(crate) fn project_switcher(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !cx.has_project() {
            return;
        }
        ui.add_space(7.);
        let icon = kit::icon(icons::FOLDER_OPEN)
            .size(18.)
            .color(ui.visuals().hyperlink_color);
        let button = Button::new((
            icon,
            kit::row_text(kit::emphasis(&cx.project_name, 15.)),
            egui::Atom::grow(),
            kit::icon(icons::CARET_UP).weak(),
        ))
        .gap(8.)
        .min_size(egui::vec2(ui.available_width(), 42.))
        .corner_radius(8)
        .truncate();
        let root = ui
            .add(button)
            .accessible_name(&cx.project_name)
            .on_hover_text(&cx.project_name);
        let explorer = tr!("Open in File Explorer", "在资源管理器中打开");
        root.context_menu(|ui| {
            if kit::action(ui, icons::FOLDER_OPEN, explorer).clicked() {
                cx.emit(Intent::Explorer(ExplorerTarget::Project(cx.project_id)));
                ui.close();
            }
        });

        let picker = root
            .id
            .with(("project-picker", cx.workspace_id, cx.project_id));
        if root.clicked() {
            root.request_focus();
        } else if egui::Popup::is_id_open(ui.ctx(), picker) {
            let outside = ui
                .memory(|m| m.focused())
                .and_then(|id| ui.ctx().read_response(id))
                .is_some_and(|r| r.id != root.id && r.layer_id.order != egui::Order::Foreground);
            if outside || !ui.is_enabled() {
                egui::Popup::close_id(ui.ctx(), picker);
            }
        }
        egui::Popup::menu(&root)
            .id(picker)
            .align(egui::RectAlign::TOP_START)
            .align_alternatives(&[])
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width((root.rect.width() - 16.).max(1.));
                let title = ui.label(kit::emphasis(tr!("Switch project", "切换课题"), 14.));
                ui.add_space(4.);
                let above = root.rect.top() - ui.ctx().content_rect().top();
                ScrollArea::vertical()
                    .id_salt("project-list")
                    .max_height((above - title.rect.height() - 134.).clamp(64., 340.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| Self::project_list(ui, cx, false));
                ui.separator();
                if kit::action(ui, icons::PLUS, tr!("New project", "新建课题")).clicked() {
                    cx.emit(Intent::NewProject);
                    ui.close();
                }
                if kit::action(ui, icons::FOLDER_OPEN, explorer).clicked() {
                    cx.emit(Intent::Explorer(ExplorerTarget::Project(cx.project_id)));
                    ui.close();
                }
                if kit::action(ui, icons::X, tr!("Close project", "关闭课题")).clicked() {
                    cx.emit(Intent::LeaveProject);
                    ui.close();
                }
            });
    }

    pub(super) fn chat_header(&mut self, ui: &mut Ui, cx: &mut Desk) {
        self.research_links(ui, cx);
        if (self.pending.is_some() || self.preview.is_some())
            && kit::action(ui, icons::LIST_CHECKS, tr!("Review task", "核对任务")).clicked()
        {
            self.open(cx, Page::Tasks);
        }
    }

    fn recent_materials(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let last = self.board.records.iter().rev().find_map(|record| {
            let round = record.rounds.last()?;
            let context = &round.context;
            (!context.items.is_empty() || !context.papers.is_empty())
                .then_some((record.task.id, context))
        });
        let Some((id, context)) = last else { return };
        kit::section(ui, tr!("Recent materials", "最近材料"));
        for item in context.items.iter().take(3) {
            if crate::ui::source::link(ui, &item.evidence.source) {
                cx.open_source(item.evidence.source.clone());
            }
            ui.add(egui::Label::new(&item.evidence.excerpt).truncate())
                .on_hover_text(&item.evidence.excerpt);
        }
        for (_, title) in context
            .papers
            .iter()
            .take(3usize.saturating_sub(context.items.len()))
        {
            ui.add(egui::Label::new(title).truncate())
                .on_hover_text(title);
        }
        if ui.link(tr!("View source task", "查看来源任务")).clicked() {
            self.select_task(id);
            self.page = Page::Tasks;
        }
    }

    fn compose_selection(&mut self) {
        if !self.busy() {
            self.selected = None;
            self.allow_run = false;
        }
        self.page = Page::Assistant;
    }

    /// Prefill the shared form from an assistant proposal. A stale scope, a competing
    /// review, or a nonempty unrelated draft rejects it without touching the draft.
    /// No project, folder or grant exists before the user clicks Create project.
    pub(super) fn propose_new_project(
        &mut self,
        cx: &mut Desk,
        scope: Scope,
        name: String,
        question: String,
    ) {
        if scope.workspace_id != cx.workspace_id || scope.project_id != cx.project_id {
            cx.status(tr!(
                "That suggestion belongs to another view and was not opened.",
                "该提议属于其他界面，已忽略，未打开。"
            ));
            return;
        }
        if self.pending.is_some() || self.preview.is_some() {
            cx.status(tr!(
                "Finish the current review before opening a project suggestion.",
                "请先完成当前核对，再打开课题提议。"
            ));
            return;
        }
        if let Some(existing) = &self.creating
            && !existing.pristine()
        {
            cx.status(tr!(
                "A new-project draft is already open, so the suggestion was not applied.",
                "新建课题草稿已打开，助手提议未应用。"
            ));
            return;
        }
        self.creating = Some(NewProject::proposed(&scope, name, question));
        self.page = Page::Hub;
    }

    fn fail_new(&mut self, cx: &mut Desk, error: DeskError) {
        self.fail_new_text(cx, error.to_string());
    }

    fn fail_new_text(&mut self, cx: &mut Desk, message: String) {
        self.message = message.clone();
        if let Some(new) = &mut self.creating {
            new.error = message.clone();
        }
        cx.status(message);
    }

    /// The one create path for manual and proposed drafts. Validation, including
    /// case-variant duplicates, always runs before any directory is created.
    pub(super) fn submit_new_project(&mut self, cx: &mut Desk) {
        let Some(new) = &self.creating else { return };
        let name = new.name.trim().to_owned();
        let question = new.question.clone();
        let mode = new.mode;
        let existing_text = new.existing_text.clone();
        let template_id = new.template_id.clone();
        let proposal = new.proposal;
        let warm_start = new.warm_start;
        if let Some((workspace, project)) = proposal
            && (workspace != cx.workspace_id || project != cx.project_id)
        {
            self.creating = None;
            self.issue(cx, DeskError::Conflict(tr!("This suggestion is stale for the current view. Nothing was created; open New project to start again.", "该提议已与当前界面不一致，未创建任何内容；请重新打开新建课题。").into()));
            return;
        }
        if name.is_empty() {
            self.fail_new(
                cx,
                DeskError::Invalid(tr!("Enter a project name.", "请填写课题名称").into()),
            );
            return;
        }
        if cx
            .projects
            .iter()
            .any(|p| p.name.to_lowercase() == name.to_lowercase())
        {
            self.fail_new(
                cx,
                DeskError::Conflict(
                    tr!(
                        "A project with this name exists. Open it or choose a different name.",
                        "已有同名课题，请切换到该课题或换一个名称"
                    )
                    .into(),
                ),
            );
            return;
        }
        // Every content validation runs before any directory exists, so a rejected
        // name or question leaves neither a folder nor a project behind.
        if let Err(e) = rd_research::protect_secrets(&name) {
            self.fail_new(cx, e);
            return;
        }
        if question.chars().count() > 1000 {
            self.fail_new(
                cx,
                DeskError::Invalid(
                    tr!(
                        "Research question is too long. Shorten it to at most 1000 characters.",
                        "研究问题过长，请缩短到 1000 个字符以内。"
                    )
                    .into(),
                ),
            );
            return;
        }
        let brief = Project {
            question: question.clone(),
            ..Default::default()
        };
        if let Err(e) = brief.check_brief() {
            self.fail_new(cx, e);
            return;
        }
        let defaults = match flow::folder_defaults::ProjectTemplates::load(&cx.store) {
            Ok(defaults) => defaults,
            Err(e) => {
                self.fail_new(cx, e);
                return;
            }
        };
        let root = match mode {
            ProjectMode::Managed => match Desk::validate_managed_project_name(&name)
                .and_then(|()| cx.create_managed_project_dir(&name))
            {
                Ok(path) => path,
                Err(e) => {
                    self.fail_new(cx, e);
                    return;
                }
            },
            ProjectMode::Existing => {
                let raw = std::path::PathBuf::from(existing_text.trim());
                if raw.as_os_str().is_empty() {
                    self.fail_new(
                        cx,
                        DeskError::Invalid(
                            tr!("Choose an existing folder.", "请选择已有的文件夹").into(),
                        ),
                    );
                    return;
                }
                // Validate live input through the platform guard first: the canonical
                // location resolves drive aliases, so the overlap check cannot be
                // bypassed by an alias, a junction spelling, or different casing.
                let path = match cx.roots.validate_project_location(&raw) {
                    Ok(path) => path,
                    Err(e) => {
                        self.fail_new(cx, e);
                        return;
                    }
                };
                if overlaps_managed_data(cx, &path) {
                    self.fail_new(cx, DeskError::Denied(tr!("That folder overlaps ResearchDesk's managed data folder. Choose a folder outside it, or use the default managed folder.", "该目录与 ResearchDesk 的托管数据目录重叠。请选择其之外的文件夹，或使用默认托管目录。").into()));
                    return;
                }
                path
            }
        };
        let managed_dir = (mode == ProjectMode::Managed).then(|| root.clone());
        let created = defaults
            .resolve(
                cx,
                &root,
                (!new.template_id.is_empty()).then_some(new.template_id.as_str()),
            )
            .and_then(|locations| {
                flow::create_project(
                    cx,
                    &name,
                    &Project {
                        question: question.clone(),
                        locations,
                        ..Default::default()
                    },
                )
            });
        match created {
            Ok(id) => {
                if let Some(used) = defaults
                    .get((!template_id.is_empty()).then_some(template_id.as_str()))
                    .map(|t| t.id.clone())
                {
                    let _ = cx.record_preference("template", &used);
                }
                // Carry template folder icon choices into the new project's icon overrides.
                let template_icons = crate::ui::folder_icons::load_template_overrides(&cx.store);
                if !template_icons.is_empty() {
                    let used_template = defaults
                        .get(Some(&template_id))
                        .or_else(|| defaults.get(Some(&defaults.default_id)));
                    if let Some(tpl) = used_template {
                        let mut project_icons = crate::ui::folder_icons::Overrides::new();
                        for folder in &tpl.folders {
                            let explicit = crate::ui::folder_icons::template_explicit(
                                &template_icons,
                                &tpl.id,
                                &folder.name,
                            );
                            if explicit.is_empty() {
                                continue;
                            }
                            let key = match folder.role {
                                Some(r) if r < 6 => crate::ui::folder_icons::role_key(r),
                                _ => crate::ui::folder_icons::link_key(&folder.name),
                            };
                            crate::ui::folder_icons::set_project_explicit(
                                &mut project_icons,
                                key,
                                &explicit,
                            );
                        }
                        let scope_key = format!("{}/{}", cx.workspace_id, id);
                        crate::ui::folder_icons::save_project_overrides(
                            &cx.store,
                            &scope_key,
                            &project_icons,
                        );
                    }
                }
                self.creating = None;
                cx.emit(Intent::SwitchProject(id));
                if warm_start {
                    self.queue_warm_start_after_create(cx, id, question);
                }
            }
            Err(e) => {
                if let Some(dir) = &managed_dir {
                    // The folder exists but nothing was registered. Say so plainly
                    // with the path and a retry; never delete it behind the user.
                    self.fail_new_text(cx, trf!(
                        "The project could not be saved: {e}. A managed folder was created at {} ({}), but nothing was registered. Choose a different name to try again, or remove that folder yourself in File Explorer.",
                        "课题未能保存：{e}。已创建托管目录 {}（{}），但未登记任何课题。请换一个名称重试，或在文件资源管理器中自行删除该目录。",
                        cx.display_data_path(dir),
                        dir.display()
                    ));
                } else {
                    self.fail_new(cx, e);
                }
            }
        }
    }

    pub(super) fn hub(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if let Some(new) = &mut self.creating {
            match entry::form(ui, cx, new) {
                Some(entry::Action::Create) => self.submit_new_project(cx),
                Some(entry::Action::Cancel) => {
                    self.creating = None;
                    if cx.has_project() {
                        self.page = Page::Chat;
                    }
                }
                None => {}
            }
            return;
        }
        if !cx.has_project() {
            use crate::ui::welcome;
            if cx.projects.is_empty() {
                welcome::intro(ui, welcome::Space::Projects, |ui| {
                    if welcome::new_project(ui) {
                        self.creating = Some(NewProject::manual());
                    }
                });
            } else {
                ui.add_space((ui.clip_rect().height() * 0.14).min(116.));
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::emphasis(tr!("Projects", "课题"), 25.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if welcome::new_project(ui) {
                            self.creating = Some(NewProject::manual());
                        }
                    });
                });
                ui.add_space(14.);
                ui.separator();
                ui.add_space(4.);
                Self::project_list(ui, cx, true);
            }
            return;
        }
        crate::ui::ides::header(ui, cx, None, |ui, cx| {
            ui.add(egui::Label::new(kit::emphasis(&cx.project_name, 20.)).truncate())
                .on_hover_text(&cx.project_name);
        });
        let linked = cx
            .papers
            .iter()
            .filter(|p| p.projects.contains(&cx.project_id))
            .count();
        let mut changed = entry::overview(ui, cx, &mut self.board.prefs.locations);
        changed |= search_options(ui, &mut self.board.prefs);
        ui.add_space(8.);
        self.tracking_switch(ui, cx);
        ui.collapsing(tr!("Correct project details", "修正课题信息"), |ui| {
            self.project_brief(ui, cx)
        });
        ui.horizontal_wrapped(|ui| {
            let prefs = &self.board.prefs;
            let ready = !prefs.question.trim().is_empty() || !prefs.metric.trim().is_empty();
            if ui
                .add_enabled_ui(ready, |ui| {
                    kit::primary(
                        ui,
                        icons::CHAT_CIRCLE_TEXT,
                        tr!("Ask in new chat", "新对话提问"),
                    )
                })
                .inner
                .on_hover_text(tr!(
                    "Prepare a new question without replacing other drafts or sending.",
                    "新建对话草稿，不替换已有提问，也不发送。"
                ))
                .clicked()
            {
                let mut query = prefs.question.clone();
                if !prefs.metric.trim().is_empty() {
                    query.push_str(&trf!("\nMetric: {}", "\n关注指标：{}", prefs.metric));
                }
                if let Err(e) = self.new_discussion(cx, query, vec![]) {
                    self.issue(cx, e);
                }
            }
            if kit::action(ui, icons::PAPERCLIP, tr!("Choose materials", "选择材料")).clicked()
            {
                self.page = Page::Materials;
            }
        });
        ui.add_space(16.0);
        self.recent_materials(ui, cx);
        ui.add_space(12.0);
        ui.separator();
        egui::CollapsingHeader::new(trf!("Project papers · {linked}", "课题文献 · {linked}"))
            .id_salt("linked-papers")
            .show(ui, |ui| {
                if linked == 0 {
                    kit::muted(
                        ui,
                        tr!(
                            "Choose papers in Materials to link them to this project.",
                            "在材料页选择文献并加入课题。"
                        ),
                    );
                } else {
                    self.linked_papers(ui, cx);
                }
            });
        egui::CollapsingHeader::new(trf!("Code and experiments · {}", "工程与实验 · {}", cx.project_roots.len()))
            .id_salt("linked-roots")
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if kit::action(ui, icons::FOLDER_OPEN, tr!("Manage code", "管理工程")).clicked() {
                        cx.emit(Intent::Navigate(Section::Code));
                    }
                    if kit::action(ui, icons::GIT_BRANCH, tr!("Experiment tree", "实验树")).clicked() {
                        cx.emit(Intent::Navigate(Section::Experiments));
                    }
                });
                if !cx.project_roots.is_empty() {
                    kit::muted(ui, tr!("Check a folder to select individual files in Materials. Subfolders are not scanned.", "勾选后可在材料页选择单个文件，不会递归读取目录。"));
                }
                for (root, path) in &cx.project_roots {
                    changed |= check(
                        ui,
                        &mut self.board.prefs.roots,
                        *root,
                        &cx.display_data_path(path),
                    );
                }
            });
        if changed {
            cx.project_home = Some(self.board.prefs.locations.root.clone());
            self.store(cx, Persist::Project(self.board.prefs.clone()));
        }
    }

    fn linked_papers(&self, ui: &mut Ui, cx: &mut Desk) {
        let mut open = None;
        for p in cx
            .papers
            .iter()
            .filter(|p| p.projects.contains(&cx.project_id))
        {
            ui.push_id(p.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(doc) = &p.report
                        && kit::tool(
                            ui,
                            icons::NOTEBOOK,
                            tr!("Open reading report", "打开精读报告"),
                        )
                        .clicked()
                    {
                        open = Some(Intent::OpenFile(doc.clone()));
                    }
                    if let Some(path) = &p.pdf
                        && kit::tool(ui, icons::FILE_PDF, tr!("Open original", "打开原文"))
                            .clicked()
                    {
                        open = Some(Intent::OpenPdf {
                            path: path.clone(),
                            sha: p.sha,
                            page: None,
                            boxes: vec![],
                        });
                    }
                    ui.label(&p.title);
                });
            });
        }
        if let Some(intent) = open {
            cx.emit(intent);
        }
    }

    fn material_papers(&mut self, ui: &mut Ui, cx: &mut Desk, needle: &str) {
        kit::muted(
            ui,
            tr!(
                "Check a title to include its citation. Use the report button to choose an excerpt.",
                "勾选题名附上题录，点击笔记图标选择报告片段。"
            ),
        );
        let mut add = None;
        let mut index = None;
        ScrollArea::vertical()
            .id_salt("research-papers")
            .max_height(390.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for p in cx
                    .papers
                    .iter()
                    .filter(|p| p.projects.contains(&cx.project_id))
                    .filter(|p| needle.is_empty() || p.title.to_lowercase().contains(needle))
                {
                    ui.push_id(p.id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(file) = &p.report
                                && kit::tool(
                                    ui,
                                    icons::NOTEBOOK,
                                    tr!("Select report excerpt", "选择报告片段"),
                                )
                                .clicked()
                            {
                                add = Some(Range::new(file.clone()));
                            }
                            if let (Some(sha), Some(path)) = (p.sha, &p.pdf)
                                && kit::tool(
                                    ui,
                                    icons::FILE_MAGNIFYING_GLASS,
                                    tr!("Extract text", "提取原文"),
                                )
                                .clicked()
                            {
                                index = Some(Intent::IndexPdf {
                                    sha,
                                    path: path.clone(),
                                });
                            }
                            check(ui, &mut self.choices.papers, p.id, &p.title);
                        })
                    });
                }
            });
        if let Some(file) = add {
            self.add_file(file);
        }
        if let Some(intent) = index {
            cx.emit(intent);
        }
        if kit::action(
            ui,
            icons::BOOKS,
            tr!("Manage project papers", "管理课题论文"),
        )
        .clicked()
        {
            self.open(cx, Page::Papers);
        }
    }

    fn material_notes(&mut self, ui: &mut Ui, cx: &mut Desk, needle: &str) {
        ui.add_enabled_ui(!self.busy(), |ui| {
            let label = if self.available.is_some() {
                tr!("Refresh notes", "刷新笔记")
            } else {
                tr!("Load notes", "读取笔记清单")
            };
            if kit::action(ui, icons::ARROW_CLOCKWISE, label).clicked() {
                self.job = Some(Job::local(ui.ctx(), cx, None, |io, _| {
                    io.notes().map(Event::Notes)
                }));
            }
        });
        if self.available.is_none() {
            return;
        }
        kit::muted(
            ui,
            tr!(
                "Adding a note enables project search only. Select an excerpt to use it this round. Sharing applies only to this version.",
                "加入仅允许课题内检索。选择片段后才作为本轮材料；共享仅限当前版本。"
            ),
        );
        kit::combo("share-to")
            .width(ui.available_width().min(320.0))
            .wrap()
            .selected_text(
                self.share_to
                    .and_then(|id| cx.projects.iter().find(|p| p.id == id))
                    .map_or(tr!("Share with…", "选择共享目标"), |p| {
                        p.name.as_str()
                    }),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.share_to, None, tr!("Do not share", "不共享"));
                for p in cx.projects.iter().filter(|p| p.id != cx.project_id) {
                    ui.selectable_value(&mut self.share_to, Some(p.id), &p.name);
                }
            });
        let mut changed = false;
        let mut open = None;
        let mut add = None;
        let mut share = None;
        let idle = !self.busy();
        ScrollArea::vertical()
            .id_salt("research-notes")
            .max_height(390.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for row in self
                    .available
                    .iter()
                    .flatten()
                    .filter(|r| needle.is_empty() || r.label.to_lowercase().contains(needle))
                {
                    ui.push_id(&row.file, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let mut enabled = self.board.prefs.notes.contains(&row.file);
                            if ui.checkbox(&mut enabled, tr!("Add", "加入")).changed() {
                                if enabled {
                                    self.board.prefs.notes.push(row.file.clone());
                                } else {
                                    self.board.prefs.notes.retain(|f| f != &row.file);
                                }
                                changed = true;
                            }
                            kit::muted(
                                ui,
                                if row.linked {
                                    tr!("This project", "本课题")
                                } else if row.shared {
                                    tr!("Shared", "已共享")
                                } else {
                                    tr!("Ungrouped", "未分组")
                                },
                            );
                            if kit::tool(
                                ui,
                                icons::SELECTION_PLUS,
                                tr!("Select excerpt", "选择片段"),
                            )
                            .clicked()
                            {
                                let mut range = Range::new(row.file.clone());
                                range.shared_revision =
                                    (row.shared && !row.linked).then_some(row.sha);
                                add = Some(range);
                            }
                            if let Some(dest) = self.share_to
                                && row.linked
                            {
                                ui.add_enabled_ui(idle, |ui| {
                                    if kit::action(
                                        ui,
                                        icons::SHARE,
                                        tr!("Share this version", "共享此版本"),
                                    )
                                    .clicked()
                                    {
                                        share = Some((
                                            dest,
                                            SharedNote {
                                                file: row.file.clone(),
                                                sha: row.sha,
                                            },
                                        ));
                                    }
                                });
                            }
                            let only_shared = row.shared && !row.linked;
                            if ui
                                .add_enabled(!only_shared || idle, egui::Link::new(&row.label))
                                .clicked()
                            {
                                open = Some((row.file.clone(), only_shared.then_some(row.sha)));
                            }
                        })
                    });
                }
            });
        if changed {
            cx.project_home = Some(self.board.prefs.locations.root.clone());
            self.store(cx, Persist::Project(self.board.prefs.clone()));
        }
        if let Some((file, revision)) = open {
            self.open_material(ui.ctx(), cx, file, revision);
        }
        if let Some(file) = add {
            self.add_file(file);
        }
        if let Some((dest, share)) = share {
            let key = format!("{}/{dest}", cx.workspace_key());
            self.job = Some(Job::local(ui.ctx(), cx, None, move |io, _| {
                io.share(key, share)?;
                Ok(Event::Shared)
            }));
        }
    }

    pub(super) fn open_material(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        file: FileRef,
        shared_revision: Option<Revision>,
    ) {
        if let Some(sha) = shared_revision {
            if self.busy() {
                return;
            }
            self.shared_preview = None;
            if self.page != Page::Materials || cx.section != Section::Projects {
                self.open(cx, Page::Materials);
            }
            let share = SharedNote { file, sha };
            self.job = Some(Job::local(ctx, cx, None, move |io, _| {
                io.shared_document(&share).map(Event::SharedPreview)
            }));
        } else {
            cx.emit(Intent::OpenFile(file));
        }
    }

    fn show_shared_preview(&mut self, ui: &mut Ui) {
        let Some(doc) = &self.shared_preview else {
            return;
        };
        let mut close = false;
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(tr!(
                    "Shared note · Read-only snapshot",
                    "共享笔记 · 只读快照"
                ));
                if kit::tool(ui, icons::X, tr!("Close preview", "关闭预览")).clicked() {
                    close = true;
                }
            });
            ScrollArea::vertical()
                .id_salt(("shared-note-preview", doc.revision))
                .max_height(340.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(doc.text.as_str()).wrap().selectable(true));
                });
        });
        if close {
            self.shared_preview = None;
        }
    }

    fn material_files(&mut self, ui: &mut Ui, cx: &mut Desk) {
        kit::section(ui, tr!("Code files", "工程内文本"));
        let mut pick = None;
        for (root, path) in &cx.project_roots {
            let enabled = self.board.prefs.roots.contains(root);
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(enabled && !self.busy(), |ui| {
                    if kit::action(ui, icons::FOLDER_OPEN, tr!("Choose file", "选择文件")).clicked()
                    {
                        pick = Some(*root);
                    }
                });
                ui.label(cx.display_data_path(path))
                    .on_hover_text(path.display().to_string());
            });
        }
        if let Some(root) = pick {
            self.job = Some(Job::local(ui.ctx(), cx, None, move |io, _| {
                io.pick(root).map(Event::Picked)
            }));
        }
        if self.board.prefs.roots.is_empty() {
            kit::muted(
                ui,
                tr!(
                    "Link and select a code folder in Project settings.",
                    "可在课题设置中绑定并勾选工程。"
                ),
            );
        }
    }

    pub(super) fn materials(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.label(kit::emphasis(tr!("Choose materials", "选择研究材料"), 20.));
        ui.add_space(6.);
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for (view, glyph, label) in [
                (MaterialView::Papers, icons::BOOKS, tr!("Papers", "论文")),
                (
                    MaterialView::Notes,
                    icons::NOTEBOOK,
                    tr!("Notes and chapters", "笔记与章节"),
                ),
                (MaterialView::Files, icons::CODE, tr!("Code", "工程")),
                (
                    MaterialView::Evidence,
                    icons::QUOTES,
                    tr!("Evidence", "证据"),
                ),
            ] {
                if kit::choice(ui, self.material_view == view, glyph, label).clicked()
                    && self.material_view != view
                {
                    self.material_view = view;
                    self.filter.clear();
                }
            }
        });
        if matches!(
            self.material_view,
            MaterialView::Papers | MaterialView::Notes
        ) {
            let label = if self.material_view == MaterialView::Papers {
                tr!("Filter project papers", "筛选课题论文")
            } else {
                tr!("Filter notes and chapters", "筛选笔记与章节")
            };
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .desired_width(f32::INFINITY)
                    .hint_text(label),
            )
            .accessible_name(label);
        }
        ui.add_space(6.);
        match self.material_view {
            MaterialView::Papers => {
                self.material_papers(ui, cx, &self.filter.trim().to_lowercase())
            }
            MaterialView::Notes => self.material_notes(ui, cx, &self.filter.trim().to_lowercase()),
            MaterialView::Files => self.material_files(ui, cx),
            MaterialView::Evidence => self.evidence_picker(ui, cx),
        }
        self.show_shared_preview(ui);
        ui.separator();
        kit::section(ui, &self.selection_title());
        self.ranges(ui, cx);
        let count = self.material_count();
        let idle = !self.busy();
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let ask = ui.add_enabled_ui(count > 0 && idle, |ui| {
                kit::primary(ui, icons::CHAT_CIRCLE_TEXT, tr!("Ask about selection", "基于所选材料提问"))
            }).inner;
            if ask.on_hover_text(tr!("Open in Assistant without sending.", "带入研究助手，暂不发送。")).clicked() {
                if self.choices.goal == Goal::Compare && count < 2 {
                    self.choices.goal = Goal::Ask;
                }
                self.compose_selection();
            }
            let compare = ui.add_enabled_ui(count >= 2 && idle, |ui| {
                kit::action(ui, icons::STACK, tr!("Compare selection", "比较所选"))
            }).inner;
            if compare.on_disabled_hover_text(tr!("Select at least two materials.", "请至少选择两份材料。")).clicked() {
                self.choices.goal = Goal::Compare;
                if self.choices.query.is_empty() {
                    self.choices.query = tr!("Compare the questions, methods, evidence and unresolved issues in these materials.",
                        "比较所选材料的研究问题、方法、证据和待验证之处。").into();
                }
                self.compose_selection();
            }
        });
        if count == 0 {
            kit::muted(
                ui,
                tr!(
                    "Choose one item to ask a question, or two or more to compare.",
                    "选中一份材料即可提问，选中两份或更多材料可进行对比。"
                ),
            );
        }
    }
}
