//! Project templates are desktop preferences, independent of existing project journals.
use crate::{
    desk::Desk,
    flow::research::{
        folder_defaults::{ProjectTemplate, ProjectTemplates, TemplateFolder},
        locations::{role, suggested_purpose},
    },
    ui::kit::{self, icons},
};
use egui::{Id, ScrollArea, TextEdit, Ui};
use rd_core::{tr, trf};
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
struct DraftState {
    current: ProjectTemplates,
    saved: ProjectTemplates,
    selected: String,
    icons: crate::ui::folder_icons::Overrides,
    error: Option<String>,
    load_failed: bool,
}

impl DraftState {
    fn load(cx: &Desk) -> Self {
        match ProjectTemplates::load(&cx.store) {
            Ok(saved) => {
                let selected = saved.default_id.clone();
                Self {
                    current: saved.clone(),
                    saved,
                    selected,
                    icons: crate::ui::folder_icons::load_template_overrides(&cx.store),
                    ..Default::default()
                }
            }
            Err(e) => Self {
                error: Some(e.to_string()),
                load_failed: true,
                ..Default::default()
            },
        }
    }

    fn save(&mut self, cx: &Desk) {
        // A partially typed template must not replace the last good set.
        match self.current.save(&cx.store) {
            Ok(()) => {
                crate::ui::folder_icons::save_template_overrides(&cx.store, &self.icons);
                self.saved = self.current.clone();
                self.error = None;
                self.load_failed = false;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

/// A deliberate Settings > Projects decision about the data folder: either
/// save the checked path, or save it (when it changed) and also open its
/// managed library. Nothing here runs on typing or rendering alone.
#[derive(Clone, Debug)]
pub(crate) enum DataFolderChoice {
    Save(PathBuf),
    OpenManaged(PathBuf),
}

/// A data folder choice is confirmed only after an explicit check of the exact
/// text currently entered; editing the path afterwards revokes the check.
#[derive(Clone, Default)]
struct DataDraft {
    text: String,
    saved_text: String,
    checked_text: Option<String>,
    checked_path: Option<PathBuf>,
    error: Option<String>,
}

impl DataDraft {
    fn load(cx: &Desk) -> Self {
        let text = cx.data_folder().display().to_string();
        Self {
            saved_text: text.clone(),
            text,
            ..Default::default()
        }
    }

    fn invalidate(&mut self) {
        self.checked_text = None;
        self.checked_path = None;
        self.error = None;
    }

    fn set_text(&mut self, text: String) {
        if self.text != text {
            self.text = text;
            self.invalidate();
        }
    }

    fn check(&mut self, cx: &Desk) {
        match cx.validate_data_folder_candidate(Path::new(self.text.trim())) {
            Ok(checked) => {
                self.checked_text = Some(self.text.clone());
                self.checked_path = Some(checked);
                self.error = None;
            }
            Err(error) => {
                self.invalidate();
                self.error = Some(error.to_string());
            }
        }
    }

    fn confirmed(&self) -> Option<PathBuf> {
        match (&self.checked_text, &self.checked_path) {
            (Some(checked), Some(path)) if checked == &self.text => Some(path.clone()),
            _ => None,
        }
    }

    /// Target for "Open managed library": a freshly checked new path, or the
    /// unchanged current data folder. An unchecked edit never opens anything.
    fn open_target(&self, cx: &Desk) -> Option<PathBuf> {
        if let Some(checked) = self.confirmed() {
            return Some(checked);
        }
        (self.text == self.saved_text).then(|| cx.data_folder().to_path_buf())
    }
}

fn field(ui: &mut Ui, text: &mut String, title: &str, hint: &str) -> bool {
    ui.add(
        TextEdit::singleline(text)
            .min_size(egui::vec2(0., 30.))
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    )
    .accessible_name(title)
    .changed()
}

fn labeled_field(ui: &mut Ui, text: &mut String, title: &str, hint: &str) -> bool {
    ui.label(egui::RichText::new(title).size(13.5));
    field(ui, text, title, hint)
}

fn templates(
    ui: &mut Ui,
    draft: &mut ProjectTemplates,
    selected: &mut String,
    icon_overrides: &mut crate::ui::folder_icons::Overrides,
) -> bool {
    let mut changed = false;
    if draft.get(Some(selected)).is_none() {
        *selected = draft.default_id.clone();
    }
    ui.horizontal_wrapped(|ui| {
        let choices: Vec<(String, String)> = draft
            .templates
            .iter()
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        for (id, name) in choices {
            if ui.selectable_value(selected, id, name).changed() {
                changed = true;
            }
        }
        if kit::action(ui, icons::PLUS, tr!("New template", "新建模板")).clicked() {
            let name = tr!("New template", "新建模板").to_owned();
            let id = draft.fresh_id(&name);
            draft.templates.push(ProjectTemplate {
                id: id.clone(),
                name,
                folders: Vec::new(),
                auto_bind: false,
            });
            *selected = id;
            changed = true;
        }
    });
    ui.add_space(10.);
    let selected_id = selected.clone();
    let template_id_for_icons = selected_id.clone();
    let template_count = draft.templates.len();
    let default_is_selected = draft.default_id == selected_id;
    let mut delete_template = false;
    let mut set_default = false;
    {
        let Some(template) = draft.get_mut(&selected_id) else {
            return changed;
        };
        changed |= labeled_field(
            ui,
            &mut template.name,
            tr!("Template name", "模板名称"),
            tr!("e.g. Survey", "例如：综述"),
        );
        ui.horizontal_wrapped(|ui| {
            let mut is_default = default_is_selected;
            if ui
                .checkbox(
                    &mut is_default,
                    tr!("Default for new projects", "新建项目默认使用"),
                )
                .changed()
            {
                set_default = is_default;
            }
            if template_count > 1
                && kit::action(ui, icons::X, tr!("Delete template", "删除模板")).clicked()
            {
                delete_template = true;
            }
        });
        ui.add_space(8.);
        kit::muted(
            ui,
            tr!(
                "Folder · Display name · Description. The name and description are sent to the assistant as placement guidance, not file permissions.",
                "文件夹 · 显示名称 · 描述。名称与描述会作为放置指引发送给助手，不授予文件权限。"
            ),
        );
        ui.add_space(6.);
        let mut remove = None;
        for (i, folder) in template.folders.iter_mut().enumerate() {
            ui.push_id(("template-folder", i), |ui| {
                let total = ui.available_width();
                let name_w = (total * 0.24).max(70.);
                let disp_w = (total * 0.20).max(60.);
                let desc_w = (total - name_w - disp_w - 72.).max(84.);
                let disp_hint = folder.role.map_or(tr!("Display name", "显示名称"), role);
                let desc_hint = folder.role.map_or(
                    tr!("What belongs here?", "这里存放哪些材料？"),
                    suggested_purpose,
                );
                let folder_label = tr!("Folder name", "文件夹名");
                let disp_label = tr!("Display name", "显示名称");
                let desc_label = tr!("Description", "描述");
                ui.horizontal(|ui| {
                    use crate::ui::folder_icons as fi;
                    let mut explicit =
                        fi::template_explicit(icon_overrides, &template_id_for_icons, &folder.name);
                    let glyph = fi::resolve(
                        folder.role,
                        &folder.name,
                        &folder.effective_display(),
                        &folder.description,
                        &explicit,
                    );
                    if fi::picker_button(ui, glyph, &mut explicit) {
                        fi::set_template_explicit(
                            icon_overrides,
                            &template_id_for_icons,
                            &folder.name,
                            &explicit,
                        );
                        changed = true;
                    }
                    changed |= ui
                        .add(
                            TextEdit::singleline(&mut folder.name)
                                .desired_width(name_w)
                                .hint_text("experiments/raw"),
                        )
                        .accessible_name(folder_label)
                        .changed();
                    changed |= ui
                        .add(
                            TextEdit::singleline(&mut folder.display_name)
                                .desired_width(disp_w)
                                .hint_text(disp_hint),
                        )
                        .accessible_name(disp_label)
                        .changed();
                    changed |= ui
                        .add(
                            TextEdit::singleline(&mut folder.description)
                                .desired_width(desc_w)
                                .hint_text(desc_hint),
                        )
                        .accessible_name(desc_label)
                        .changed();
                    if kit::tool(
                        ui,
                        icons::X,
                        tr!("Remove folder from template", "从模板移除文件夹"),
                    )
                    .clicked()
                    {
                        remove = Some(i);
                    }
                });
            });
            ui.add_space(3.);
        }
        if let Some(i) = remove {
            template.folders.remove(i);
            changed = true;
        }
        if kit::action(ui, icons::PLUS, tr!("Add folder", "添加文件夹")).clicked() {
            template.folders.push(TemplateFolder::default());
            changed = true;
        }
        if template
            .folders
            .iter()
            .any(|f| matches!(f.role, Some(0 | 1)))
        {
            ui.add_space(10.);
            changed |= ui
                .checkbox(
                    &mut template.auto_bind,
                    tr!(
                        "Authorize matching Code and Manuscript folders in new projects",
                        "为新课题自动授权匹配的代码与文稿文件夹"
                    ),
                )
                .changed();
        }
    }
    if set_default {
        draft.default_id = selected_id.clone();
        changed = true;
    }
    if delete_template {
        draft.templates.retain(|t| t.id != selected_id);
        if draft.default_id == selected_id {
            draft.default_id = draft
                .templates
                .first()
                .map_or_else(String::new, |t| t.id.clone());
        }
        *selected = draft.default_id.clone();
        changed = true;
    }
    changed
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Desk) -> Option<DataFolderChoice> {
    let id = Id::unique(("settings-folder-defaults", cx.store.root()));
    let mut state = ui
        .data_mut(|data| data.remove_temp::<DraftState>(id))
        .unwrap_or_else(|| DraftState::load(cx));
    let data_id = Id::unique((
        "settings-data-folder",
        cx.store.root().to_path_buf(),
        cx.data_folder().to_path_buf(),
    ));
    let mut data = ui
        .data_mut(|data| data.remove_temp::<DataDraft>(data_id))
        .unwrap_or_else(|| DataDraft::load(cx));
    let mut confirmed = None;
    ScrollArea::vertical().id_salt(id).auto_shrink([false, true]).show(ui, |ui| {
        super::page_title(ui, tr!("Projects", "项目"));
        ui.add_space(4.);
        kit::section(ui, tr!("Data folder", "数据文件夹"));
        ui.add_space(4.);
        kit::muted(ui, tr!(
            "Managed projects and the Markdown library live in this folder. The private app profile stays separate.",
            "受管课题与 Markdown 文献库位于此文件夹；应用私有配置目录与之独立。"
        ));
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(tr!("Current folder", "当前文件夹")).size(13.5));
            ui.monospace(cx.data_folder().display().to_string())
                .on_hover_text(cx.display_data_path(cx.data_folder()));
        });
        ui.add_space(4.);
        for (alias, label) in [
            ("%DATA%/base", tr!("Library", "文献库")),
            ("%DATA%/projects", tr!("Managed project folders", "受管课题目录")),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::icon(icons::FOLDER).weak());
                ui.monospace(alias);
                kit::muted(ui, label);
            });
        }
        ui.add_space(8.);
        if labeled_field(
            ui,
            &mut data.text,
            tr!("Data folder path", "数据文件夹路径"),
            tr!("Absolute local folder", "本机绝对路径"),
        ) {
            data.invalidate();
        }
        ui.add_space(6.);
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::FOLDER_OPEN, tr!("Browse…", "浏览…")).clicked() {
                let picked = rfd::FileDialog::new()
                    .set_title(tr!("Choose a data folder", "选择数据文件夹"))
                    .set_directory(cx.data_folder())
                    .pick_folder();
                if let Some(path) = picked {
                    data.set_text(path.display().to_string());
                }
            }
            if kit::action(ui, icons::CHECK, tr!("Check folder", "检查文件夹")).clicked() {
                data.check(cx);
            }
            let ready = data.confirmed().is_some();
            ui.add_enabled_ui(ready, |ui| {
                if kit::action(ui, icons::CHECK, tr!("Use this data folder", "使用此数据文件夹")).clicked() {
                    confirmed = data.confirmed().map(DataFolderChoice::Save);
                }
            });
            if !cx.is_managed_base_active() {
                let can_open = data.open_target(cx).is_some();
                ui.add_enabled_ui(can_open, |ui| {
                    if kit::action(ui, icons::FOLDER_OPEN, tr!("Open managed library", "打开受管文献库")).clicked() {
                        confirmed = data.open_target(cx).map(DataFolderChoice::OpenManaged);
                    }
                });
            }
            if !ready && data.text != data.saved_text {
                kit::muted(ui, tr!(
                    "Check the folder first, then confirm.",
                    "请先检查文件夹，再确认。"
                ));
            }
        });
        if let Some(checked) = &data.checked_path {
            ui.add_space(6.);
            ui.monospace(trf!(
                "Library: {}",
                "文献库：{}",
                checked.join("base").display()
            ));
            ui.monospace(trf!(
                "Managed project folders: {}",
                "受管课题目录：{}",
                checked.join("projects").display()
            ));
        }
        if let Some(error) = &data.error {
            ui.colored_label(
                ui.visuals().error_fg_color,
                trf!("Data folder not changed: {error}", "数据文件夹未更改：{error}"),
            );
        }
        kit::muted(ui, tr!(
            "Your existing vault and projects stay where they are. Switching opens the new library folder; the previous one is kept and can be reopened any time.",
            "现有知识库与课题保持原样。切换后打开新的文献库文件夹；旧文件夹会保留，可随时重新打开。"
        ));
        ui.add_space(12.);
        ui.separator();
        ui.add_space(8.);
        kit::section(ui, tr!("Project templates", "课题模板"));
        ui.add_space(4.);
        ui.weak(tr!(
            "New projects start from the template you pick here. Listed folders are included; remove a folder to leave it out.",
            "新建项目时选择这里的模板。列表中的文件夹会被包含；移除某一行即不再包含。"
        ));
        ui.add_space(12.);
        let mut changed = false;
        if !state.load_failed {
            changed |= templates(ui, &mut state.current, &mut state.selected, &mut state.icons);
        }
        ui.add_space(12.);
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::ARROW_COUNTER_CLOCKWISE, tr!("Restore standard folders", "恢复标准文件夹")).clicked() {
                let standard = ProjectTemplate::standard();
                if let Some(template) = state.current.get_mut(&state.selected.clone()) {
                    template.folders = standard.folders;
                    template.auto_bind = false;
                }
                changed = true;
            }
            if state.error.is_some() && kit::action(ui, icons::CHECK, tr!("Retry", "重试")).clicked() {
                if state.load_failed { state = DraftState::load(cx); } else { changed = true; }
            }
        });
        if changed { state.save(cx); }
        if let Some(error) = &state.error {
            ui.colored_label(ui.visuals().error_fg_color, trf!("Not saved: {error}", "未保存：{error}"));
        } else {
            kit::muted(ui, tr!("Valid changes save automatically.", "有效更改会自动保存。"));
        }
    });
    ui.data_mut(|data| data.insert_temp(id, state));
    ui.data_mut(|store| store.insert_temp(data_id, data));
    confirmed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn data_folder_draft_confirms_only_a_checked_unchanged_path() -> rd_core::Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-draft-")
            .tempdir()?;
        let store = rd_store::Store::open(&temp.path().join("app"))?;
        let cx = Desk::new(store, tokio::runtime::Handle::current())?;
        let mut draft = DataDraft::load(&cx);
        assert!(draft.confirmed().is_none());
        // The unchanged current folder can be opened directly; an unchecked
        // edit cannot.
        assert_eq!(draft.open_target(&cx), Some(cx.data_folder().to_path_buf()));
        draft.set_text(temp.path().join("ResearchHome").display().to_string());
        assert_eq!(draft.open_target(&cx), None);
        draft.check(&cx);
        assert_eq!(
            draft
                .open_target(&cx)
                .map(|path| path.file_name().unwrap().to_owned()),
            Some("ResearchHome".into())
        );
        assert!(draft.error.is_none());
        let confirmed = draft.confirmed().expect("checked path confirms");
        assert_eq!(confirmed.file_name().unwrap(), "ResearchHome");
        assert!(!confirmed.exists(), "checking creates nothing");
        draft.set_text(format!("{}x", confirmed.display()));
        assert!(draft.confirmed().is_none(), "editing revokes the check");
        draft.set_text(cx.store.root().join("inner").display().to_string());
        draft.check(&cx);
        assert!(draft.error.is_some() && draft.confirmed().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn incomplete_custom_edit_cannot_replace_saved_layout_or_leak_an_authorization()
    -> rd_core::Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("rd-project-context-")
            .tempdir()?;
        let store = rd_store::Store::open(&temp.path().join("app"))?;
        let cx = Desk::new(store, tokio::runtime::Handle::current())?;
        let mut draft = DraftState::load(&cx);
        draft.current.templates[0].folders[0].name = "tools/src".into();
        draft.current.templates[0].auto_bind = true;
        draft.save(&cx);
        assert!(draft.error.is_none(), "{:?}", draft.error);
        draft.current.templates[0].folders[0].name = "../secret".into();
        draft.save(&cx);
        assert!(draft.error.is_some());
        assert_eq!(
            ProjectTemplates::load(&cx.store)?.templates[0].folders[0].name,
            "tools/src"
        );
        draft.current.templates[0].folders[0].name = "tools/src".into();
        draft.current.templates[0].auto_bind = false;
        draft.save(&cx);
        let reopened = ProjectTemplates::load(&cx.store)?;
        assert_eq!(reopened.templates[0].folders[0].name, "tools/src");
        assert!(!reopened.templates[0].auto_bind);
        Ok(())
    }
}
