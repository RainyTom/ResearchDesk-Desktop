//! Only committing a validated edit changes the board. Registration is a separate action.
use super::{Desk, Folder, Intent, Locations, Ui, icons, input, kit, role, root_label};
use crate::flow::research::locations::{Link, suggested_purpose};
use egui::{Align, Frame, Layout, TextEdit};
use rd_core::{Result, tr, trf};
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Target {
    Root,
    Link(Folder),
    Authorize(usize),
}

#[derive(Clone)]
pub(super) struct Edit {
    original: Locations,
    target: Target,
    adding: bool,
    draft: Link,
    error: Option<String>,
}

impl Edit {
    pub(super) fn new(paths: &Locations, target: Target) -> Self {
        let draft = match target {
            Target::Root => Link {
                relative: paths.root.to_string_lossy().into_owned(),
                ..Default::default()
            },
            Target::Link(folder) => paths.link(folder),
            Target::Authorize(_) => Link::default(),
        };
        Self {
            original: paths.clone(),
            target,
            adding: matches!(target, Target::Link(Folder::New)),
            draft,
            error: None,
        }
    }

    fn folder_input(&mut self, ui: &mut Ui) {
        let root = matches!(self.target, Target::Root);
        let title = if root {
            root_label()
        } else {
            tr!("Relative folder", "相对子目录")
        };
        ui.label(title);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let choose = tr!("Choose existing folder", "选择已有目录");
                if kit::tool(ui, icons::FOLDER_OPEN, choose).clicked() {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(choose)
                        .set_can_create_directories(false);
                    if !root {
                        dialog = dialog.set_directory(&self.original.root);
                    }
                    if let Some(picked) = dialog.pick_folder() {
                        if root {
                            self.draft.relative = picked.to_string_lossy().into_owned();
                            self.error = None;
                        } else if let Ok(child) = picked.strip_prefix(&self.original.root)
                            && !child.as_os_str().is_empty()
                        {
                            self.draft.relative = child.to_string_lossy().into_owned();
                            self.error = None;
                        } else {
                            self.error = Some(
                                tr!(
                                    "Choose a subfolder inside the project.",
                                    "请选择课题目录内的子目录。"
                                )
                                .into(),
                            );
                        }
                    }
                }
                let hint = if root {
                    tr!("Choose an existing folder", "选择已有文件夹")
                } else {
                    "experiments/raw"
                };
                let id = ui.make_persistent_id("folder");
                input(
                    ui,
                    id,
                    title,
                    TextEdit::singleline(&mut self.draft.relative).hint_text(hint),
                );
            })
        });
    }

    fn fields(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.adding {
            ui.horizontal_wrapped(|ui| {
                let Target::Link(folder) = &mut self.target else {
                    return;
                };
                ui.selectable_value(folder, Folder::New, tr!("Custom", "自定义"));
                for i in 0..6 {
                    if self.original.path(i).as_os_str().is_empty() {
                        ui.selectable_value(folder, Folder::Role(i), role(i));
                    }
                }
            });
            ui.add_space(8.);
        }
        match self.target {
            Target::Root => {
                self.folder_input(ui);
                kit::muted(
                    ui,
                    tr!(
                        "The root is for navigation. Existing role links and authorized folders keep their original paths.",
                        "课题根目录仅用于导航。原有角色关联和授权目录仍指向原位置。"
                    ),
                );
            }
            Target::Link(folder) => {
                let (name, purpose) = match folder {
                    Folder::Role(i) => (role(i), suggested_purpose(i)),
                    _ => (
                        tr!("e.g. Lab notes", "例如：实验笔记"),
                        tr!("What belongs here?", "这里存放哪些材料？"),
                    ),
                };
                ui.label(tr!("Icon", "图标"));
                ui.horizontal(|ui| {
                    use crate::ui::folder_icons as fi;
                    let scope_key = cx.key();
                    let cache_id =
                        egui::Id::unique(("project-folder-icons", cx.store.root(), &scope_key));
                    let mut overrides = ui
                        .ctx()
                        .data(|d| d.get_temp::<fi::Overrides>(cache_id))
                        .unwrap_or_else(|| fi::load_project_overrides(&cx.store, &scope_key));
                    let rel = match folder {
                        Folder::Role(i) => {
                            let base = self.original.path(i);
                            base.strip_prefix(&self.original.root)
                                .unwrap_or(base)
                                .to_string_lossy()
                                .into_owned()
                        }
                        Folder::Custom(i) => self
                            .original
                            .custom
                            .get(i)
                            .map(|l| l.relative.clone())
                            .unwrap_or_default(),
                        Folder::New => self.draft.relative.clone(),
                    };
                    let map_key = match folder {
                        Folder::Role(i) => fi::role_key(i),
                        _ => fi::link_key(&rel),
                    };
                    let mut explicit = overrides.get(&map_key).cloned().unwrap_or_default();
                    let preview = fi::resolve(
                        match folder {
                            Folder::Role(i) => Some(i),
                            _ => None,
                        },
                        &rel,
                        &self.draft.label,
                        &self.draft.purpose,
                        &explicit,
                    );
                    if fi::picker_button(ui, preview, &mut explicit) {
                        fi::set_project_explicit(&mut overrides, map_key, &explicit);
                        fi::save_project_overrides(&cx.store, &scope_key, &overrides);
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(cache_id, overrides.clone()));
                    }
                    kit::muted(
                        ui,
                        tr!(
                            "Auto-matched by folder name unless chosen here.",
                            "未指定时按目录名称自动匹配。"
                        ),
                    );
                });
                let label = tr!("Display name", "显示名称");
                ui.label(label);
                let id = ui.make_persistent_id("name");
                input(
                    ui,
                    id,
                    label,
                    TextEdit::singleline(&mut self.draft.label).hint_text(name),
                );
                self.folder_input(ui);
                let label = tr!("Purpose", "用途");
                ui.label(label);
                let id = ui.make_persistent_id("purpose");
                input(
                    ui,
                    id,
                    label,
                    TextEdit::singleline(&mut self.draft.purpose).hint_text(purpose),
                );
                kit::muted(
                    ui,
                    tr!(
                        "Only the link changes. Files and prior authorizations remain intact. Leave local paths out of descriptions.",
                        "只修改关联，不改动文件或撤销原有授权。说明中请勿填写本机路径。"
                    ),
                );
                if matches!(folder, Folder::Role(0 | 1)) {
                    kit::muted(
                        ui,
                        tr!(
                            "To grant access, save and then choose the shield beside this link.",
                            "如需授权，请先保存，再点击目录旁的盾牌。"
                        ),
                    );
                }
            }
            Target::Authorize(i) => {
                ui.label(kit::emphasis(
                    trf!("Authorize {}", "授权{}目录", role(i)),
                    16.,
                ));
                ui.add(egui::Label::new(self.original.path(i).to_string_lossy().as_ref()).wrap());
                ui.label(tr!(
                    "Link only this folder as an active project root for local tools. Existing roots stay authorized. This does not select files for the assistant.",
                    "仅将此目录授权给本地工具，并设为当前工程根目录。已有工程授权保留，不会自动为助手选择文件。"
                ));
            }
        }
    }

    fn commit(&self, cx: &mut Desk, paths: &mut Locations) -> Result<bool> {
        match self.target {
            Target::Root => paths.set_root(&cx.roots, Path::new(&self.draft.relative))?,
            Target::Link(folder) => paths.update(&cx.roots, folder, self.draft.clone())?,
            Target::Authorize(i) => {
                let path = paths.binding_target(cx, i)?;
                cx.emit(Intent::AttachCheckout(path));
                return Ok(false);
            }
        }
        Ok(*paths != self.original)
    }

    /// None keeps the editor open; Some(true) requests a project journal write.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        paths: &mut Locations,
    ) -> Option<bool> {
        let mut outcome = None;
        Frame::NONE
            .inner_margin(12)
            .corner_radius(10)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .show(ui, |ui| {
                let stale = *paths != self.original;
                if stale {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        tr!(
                            "Folder links changed. Close and reopen this editor.",
                            "目录关联已变化，请关闭后重新编辑。"
                        ),
                    );
                } else {
                    self.fields(ui, cx);
                }
                ui.add_space(8.);
                ui.horizontal_wrapped(|ui| {
                    let label = if matches!(self.target, Target::Authorize(_)) {
                        tr!("Authorize and activate", "授权并启用")
                    } else {
                        tr!("Save link", "保存关联")
                    };
                    if !stale && kit::primary(ui, icons::CHECK, label).clicked() {
                        match self.commit(cx, paths) {
                            Ok(changed) => outcome = Some(changed),
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    }
                    if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                        outcome = Some(false);
                    }
                    if !stale
                        && !self.adding
                        && let Target::Link(folder) = self.target
                        && ui.link(tr!("Unlink only", "仅解除关联")).clicked()
                    {
                        paths.unlink(folder);
                        outcome = Some(true);
                    }
                });
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            });
        outcome
    }
}
