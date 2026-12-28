//! Project folder choices are a draft until the user creates the project.
use super::{Desk, ExplorerTarget, Intent, NewProject, ProjectMode, flow, icons, kit};
use egui::{Align, Frame, Id, Layout, Margin, ScrollArea, Stroke, TextEdit, Ui};
use flow::locations::Locations;
use rd_core::tr;
mod editor;
use crate::ui::folder_icons;
use editor::{Edit, Target};
use flow::locations::{Folder, role, suggested_purpose};
use std::path::Path;

pub(super) enum Action {
    Create,
    Cancel,
}

fn root_label() -> &'static str {
    tr!("Project folder", "课题目录")
}

fn input(ui: &mut Ui, id: Id, title: &str, edit: TextEdit<'_>) -> egui::Response {
    ui.add(
        edit.id(id)
            .margin(Margin::symmetric(8, 5))
            .desired_width(f32::INFINITY),
    )
    .accessible_name(title)
}

/// Short portable preview for a single-component name; anything else stays abstract
/// so the form never renders a raw absolute path while the user types.
fn managed_preview(name: &str) -> String {
    let name = name.trim();
    let single =
        !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != "..";
    if single {
        format!("%DATA%/projects/{name}")
    } else {
        "%DATA%/projects/<name>".to_owned()
    }
}

pub(super) fn form(ui: &mut Ui, cx: &mut Desk, new: &mut NewProject) -> Option<Action> {
    if new.templates.is_none() {
        new.templates =
            Some(flow::folder_defaults::ProjectTemplates::load(&cx.store).unwrap_or_default());
        new.template_icons = Some(folder_icons::load_template_overrides(&cx.store));
    }
    // Enter confirms the name field only as a deliberate act: never while an IME
    // composition is active or commits in this frame, and never merely because
    // the focused proposal form opened.
    let composing_before = new.ime_composing;
    let mut ime_this_frame = false;
    for event in ui.input(|input| input.events.clone()) {
        match event {
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                ime_this_frame = true;
                new.ime_composing = !text.is_empty();
            }
            egui::Event::Ime(egui::ImeEvent::Commit(_)) => {
                ime_this_frame = true;
                new.ime_composing = false;
            }
            egui::Event::Ime(_) => ime_this_frame = true,
            _ => {}
        }
    }
    let enter_blocked = ime_this_frame || composing_before;
    let id = ui.make_persistent_id(("new-project", cx.workspace_id, cx.project_id));
    let available = ui.available_width();
    let width = 560.0_f32.min(available);
    // Compact spacing follows the real viewport height, never width alone.
    // At short heights the card tightens and its body scrolls above a sticky
    // footer, so Create project and Cancel stay in the first viewport.
    // ScrollArea hosts can report unbounded height; the clip rect at entry is
    // the visible truth. Inside a one-row child available_height collapses,
    // so the body budget is derived here from the outer viewport instead.
    let viewport_height = ui.available_height().min(ui.clip_rect().height());
    let compact = viewport_height < 600.;
    let section_gap = if compact { 10. } else { 16. };
    let footer_gap = if compact { 10. } else { 18. };
    let pad_y: i8 = if compact { 12 } else { 24 };
    let inset = if compact {
        4.
    } else {
        ((viewport_height - 480.) * 0.26).clamp(4., 120.)
    };
    let body_max = (viewport_height - inset - f32::from(pad_y) * 2. - footer_gap - 34.).max(120.);
    let ready = !new.name.trim().is_empty()
        && (new.mode == ProjectMode::Managed || !new.existing_text.trim().is_empty());
    let mut action = None;
    let mut enter = false;
    ui.horizontal(|ui| {
        ui.add_space(((available - width) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.add_space(inset);
            Frame::NONE
                .fill(ui.visuals().panel_fill)
                .stroke(Stroke::new(1., ui.visuals().widgets.noninteractive.bg_stroke.color))
                .corner_radius(12)
                .inner_margin(Margin::symmetric(if compact { 18 } else { 26 }, pad_y))
                .show(ui, |ui| {
                    // Inside the one-row centering layout, available_outer collapses
                    // to a single row; min_scrolled_height pins the viewport to the
                    // budget derived from the outer clip, max_height caps it, and
                    // auto-shrink still lets a shorter body keep its natural height.
                    ScrollArea::vertical()
                        .id_salt(id.with("body"))
                        .max_height(body_max)
                        .min_scrolled_height(body_max)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                    if new.proposal.is_some() {
                        Frame::NONE
                            .fill(ui.visuals().faint_bg_color)
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(kit::icon(icons::LIGHTBULB).weak());
                                    ui.label(
                                        egui::RichText::new(tr!(
                                            "Proposed by assistant — review, then create.",
                                            "由助手提议——请确认后再创建。"
                                        ))
                                        .small(),
                                    );
                                });
                            });
                        ui.add_space(if compact { 8. } else { 14. });
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            kit::icon(icons::FOLDER_PLUS)
                                .size(24.)
                                .color(ui.visuals().hyperlink_color),
                        );
                        ui.label(kit::emphasis(tr!("New project", "新建课题"), 21.));
                    });
                    ui.add_space(section_gap);
                    let name_label = tr!("Project name", "课题名称");
                    ui.label(name_label);
                    let name_response = input(
                        ui,
                        id.with("name"),
                        name_label,
                        TextEdit::singleline(&mut new.name)
                            .hint_text(tr!("e.g. Graph search", "例如：图索引检索")),
                    );
                    if new.focus_name {
                        name_response.request_focus();
                        new.focus_name = false;
                    }
                    if name_response.changed() {
                        new.error.clear();
                    }
                    enter = !enter_blocked
                        && name_response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if new.mode == ProjectMode::Managed {
                        ui.add_space(if compact { 4. } else { 6. });
                        ui.horizontal_wrapped(|ui| {
                            let preview = managed_preview(&new.name);
                            let shown = ui.add(
                                egui::Label::new(egui::RichText::new(preview).monospace().small().weak())
                                    .wrap(),
                            );
                            let trimmed = new.name.trim();
                            if !trimmed.is_empty()
                                && !trimmed.contains(['/', '\\', ':'])
                                && trimmed != "."
                                && trimmed != ".."
                            {
                                shown.on_hover_text(
                                    cx.data_folder()
                                        .join("projects")
                                        .join(trimmed)
                                        .to_string_lossy()
                                        .into_owned(),
                                );
                            }
                            if ui.link(tr!("Data folder", "数据文件夹")).clicked() {
                                cx.emit(Intent::OpenDataSettings);
                            }
                        });
                    }
                    ui.add_space(section_gap);
                    Frame::NONE
                        .fill(ui.visuals().faint_bg_color)
                        .stroke(Stroke::new(1., ui.visuals().widgets.noninteractive.bg_stroke.color))
                        .corner_radius(10)
                        .inner_margin(Margin::symmetric(12, if compact { 8 } else { 10 }))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(kit::icon(icons::SPARKLE).color(ui.visuals().hyperlink_color));
                                ui.label(kit::emphasis(tr!("Warm Start", "Warm Start"), 15.));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.checkbox(&mut new.warm_start, tr!("AI-guided setup", "AI 引导初始化")).changed() {
                                        new.error.clear();
                                    }
                                });
                            });
                            kit::muted(ui, tr!(
                                "AI guides setup: baselines, datasets and coding plan",
                                "AI 引导初始化：基线、数据集与编码方案",
                            ));
                            if new.warm_start {
                                if !compact {
                                    kit::muted(ui, tr!(
                                        "Covers candidate baselines, datasets & metrics, coding/evaluation scheme and first milestone. AI asks key questions in project chat; nothing is applied without your review.",
                                        "覆盖候选基线、数据集与指标、编码与评测方案和首个里程碑。创建后在课题对话中与 AI 确认关键问题，方案经你确认才生效。",
                                    ));
                                }
                                if !new.question.trim().is_empty() {
                                    kit::muted(ui, &format!(
                                        "{} {}",
                                        tr!("Seed direction from proposal:", "提议附带的初始方向："),
                                        new.question
                                    ));
                                }
                            } else {
                                kit::muted(ui, tr!(
                                    "Create an empty project shell without starting the AI guide.",
                                    "仅创建课题与目录结构，不启动 AI 初始化引导。",
                                ));
                            }
                        });
                    ui.add_space(section_gap);
                    let template_label = tr!("Project template", "课题模板");
                    ui.label(template_label);
                    {
                        let templates = new.templates.as_ref().expect("loaded above");
                        let remembered = cx.memory().last_template.clone();
                        let selected_id = if !new.template_id.is_empty() {
                            new.template_id.clone()
                        } else if let Some(remembered) = &remembered
                            && templates.get(Some(remembered)).is_some()
                        {
                            remembered.clone()
                        } else {
                            templates.default_id.clone()
                        };
                        let selected_name = templates
                            .get(Some(&selected_id))
                            .map(|t| t.name.clone())
                            .unwrap_or_default();
                        let mut picked: Option<String> = None;
                        egui::ComboBox::from_id_salt(id.with("template"))
                            .selected_text(if selected_name.is_empty() {
                                template_label.to_owned()
                            } else {
                                selected_name
                            })
                            .width(ui.available_width())
                            .show_ui(ui, |ui| {
                                for template in &templates.templates {
                                    if ui
                                        .selectable_value(
                                            &mut picked,
                                            Some(template.id.clone()),
                                            &template.name,
                                        )
                                        .clicked()
                                    {
                                        // picked updated by selectable_value
                                    }
                                }
                            });
                        if let Some(picked_id) = picked {
                            new.template_id = picked_id;
                            new.error.clear();
                        }
                    }
                    ui.add_space(section_gap);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_value(
                                &mut new.mode,
                                ProjectMode::Managed,
                                tr!("Managed folder", "托管目录"),
                            )
                            .clicked()
                        {
                            new.error.clear();
                        }
                        if ui
                            .selectable_value(
                                &mut new.mode,
                                ProjectMode::Existing,
                                tr!("Existing folder", "已有文件夹"),
                            )
                            .clicked()
                        {
                            new.error.clear();
                        }
                    });
                    if new.mode == ProjectMode::Existing {
                        ui.add_space(if compact { 6. } else { 8. });
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let choose = tr!("Choose existing folder", "选择已有文件夹");
                                let browse = tr!("Browse", "浏览");
                                if kit::action(ui, icons::FOLDER_OPEN, browse)
                                    .accessible_name(choose)
                                    .clicked()
                                    && let Some(chosen) = rfd::FileDialog::new()
                                        .set_title(choose)
                                        .set_can_create_directories(false)
                                        .pick_folder()
                                {
                                    new.existing_text = chosen.to_string_lossy().into_owned();
                                    new.error.clear();
                                }
                                let folder = tr!("Existing folder path", "已有文件夹路径");
                                let response = input(
                                    ui,
                                    id.with("existing-root"),
                                    folder,
                                    TextEdit::singleline(&mut new.existing_text)
                                        .hint_text(tr!("Absolute path to an existing folder", "已有文件夹的绝对路径")),
                                );
                                if response.changed() {
                                    new.error.clear();
                                }
                            })
                        });
                        kit::muted(
                            ui,
                            tr!(
                                "The folder must already exist. ResearchDesk uses it in place and creates nothing there.",
                                "该文件夹必须已存在。ResearchDesk 直接使用它，不在其中创建任何内容。"
                            ),
                        );
                    }
                    {
                        let templates = new.templates.as_ref().expect("loaded above");
                        let remembered = cx.memory().last_template.clone();
                        let selected_id = if !new.template_id.is_empty() {
                            new.template_id.clone()
                        } else if let Some(remembered) = &remembered
                            && templates.get(Some(remembered)).is_some()
                        {
                            remembered.clone()
                        } else {
                            templates.default_id.clone()
                        };
                        if let Some(template) = templates.get(Some(&selected_id)) {
                            ui.add_space(if compact { 6. } else { 10. });
                            if template.folders.is_empty() {
                                kit::muted(
                                    ui,
                                    tr!(
                                        "No folders — only the project root is linked.",
                                        "不包含文件夹——仅关联课题根目录。"
                                    ),
                                );
                            } else {
                                let small = ui
                                    .style()
                                    .text_styles
                                    .get(&egui::TextStyle::Small)
                                    .map(|style| style.size)
                                    .unwrap_or(11.);
                                let text_w = |text: &str, family: egui::FontFamily| {
                                    ui.fonts_mut(|fonts| {
                                        fonts
                                            .layout_no_wrap(
                                                text.to_owned(),
                                                egui::FontId::new(small, family),
                                                egui::Color32::TRANSPARENT,
                                            )
                                            .size()
                                            .x
                                    })
                                };
                                let name_w = template
                                    .folders
                                    .iter()
                                    .map(|folder| {
                                        text_w(&folder.name, egui::FontFamily::Monospace)
                                    })
                                    .fold(0., f32::max);
                                let display_w = template
                                    .folders
                                    .iter()
                                    .map(|folder| {
                                        text_w(
                                            &folder.effective_display(),
                                            egui::FontFamily::Proportional,
                                        )
                                    })
                                    .fold(0., f32::max);
                                let desc_w = (ui.available_width() - name_w - display_w - 78.)
                                    .max(96.);
                                let icon_overrides = new.template_icons.clone().unwrap_or_default();
                                egui::Grid::new("new-project-template-folders")
                                    .num_columns(5)
                                    .spacing([10., 3.])
                                    .show(ui, |ui| {
                                        for folder in &template.folders {
                                            let explicit = folder_icons::template_explicit(
                                                &icon_overrides,
                                                &template.id,
                                                &folder.name,
                                            );
                                            let glyph = folder_icons::resolve(
                                                folder.role,
                                                &folder.name,
                                                &folder.effective_display(),
                                                &folder.description,
                                                &explicit,
                                            );
                                            ui.scope(|ui| {
                                                ui.set_width(18.);
                                                ui.label(kit::icon(glyph).size(14.).weak());
                                            });
                                            ui.scope(|ui| {
                                                ui.set_width(name_w);
                                                ui.label(
                                                    egui::RichText::new(&folder.name)
                                                        .monospace()
                                                        .small(),
                                                );
                                            });
                                            kit::muted(ui, "—");
                                            ui.scope(|ui| {
                                                ui.set_width(display_w);
                                                ui.label(
                                                    egui::RichText::new(
                                                        folder.effective_display(),
                                                    )
                                                    .small(),
                                                );
                                            });
                                            let description = if folder
                                                .description
                                                .trim()
                                                .is_empty()
                                            {
                                                folder
                                                    .role
                                                    .map(suggested_purpose)
                                                    .unwrap_or_default()
                                            } else {
                                                folder.description.as_str()
                                            };
                                            if description.is_empty() {
                                                ui.label("");
                                            } else {
                                                ui.scope(|ui| {
                                                    ui.set_width(desc_w);
                                                    ui.style_mut().wrap_mode =
                                                        Some(egui::TextWrapMode::Wrap);
                                                    kit::muted(ui, description);
                                                });
                                            }
                                            ui.end_row();
                                        }
                                    });
                            }
                        }
                    }
                    if !new.error.is_empty() {
                        ui.add_space(if compact { 8. } else { 12. });
                        ui.add(egui::Label::new(
                            egui::RichText::new(&new.error).color(ui.visuals().error_fg_color),
                        ).wrap());
                    }
                        });
                    ui.add_space(footer_gap);
                    ui.horizontal_wrapped(|ui| {
                        let create = ui
                            .add_enabled_ui(ready, |ui| {
                                kit::primary(ui, icons::CHECK, tr!("Create project", "创建课题"))
                                    .clicked()
                            })
                            .inner;
                        if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                            action = Some(Action::Cancel);
                        } else if create || (enter && ready) {
                            action = Some(Action::Create);
                        }
                    });
                });
        });
    });
    action
}

fn location_row(
    ui: &mut Ui,
    cx: &mut Desk,
    title: &str,
    purpose: &str,
    glyph: &'static str,
    path: &Path,
    target: Target,
) -> Option<Target> {
    let mut selected = None;
    let bound = cx.project_roots.iter().any(|(_, base)| base == path);
    ui.horizontal(|ui| {
        ui.label(kit::icon(glyph).color(ui.visuals().hyperlink_color));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if kit::tool(ui, icons::PENCIL_SIMPLE, tr!("Edit link", "编辑关联")).clicked() {
                selected = Some(target);
            }
            if !path.as_os_str().is_empty() {
                if kit::tool(
                    ui,
                    icons::FOLDER_OPEN,
                    tr!("Open in File Explorer", "在资源管理器中打开"),
                )
                .clicked()
                {
                    cx.emit(Intent::Explorer(ExplorerTarget::ProjectPath(
                        cx.project_id,
                        path.to_owned(),
                    )));
                }
                if kit::tool(ui, icons::COPY, tr!("Copy path", "复制路径")).clicked() {
                    ui.ctx().copy_text(path.to_string_lossy().into_owned());
                }
                if let Target::Link(Folder::Role(i @ 0..=1)) = target {
                    if bound {
                        ui.label(
                            kit::icon(icons::SHIELD_CHECK).color(ui.visuals().hyperlink_color),
                        )
                        .on_hover_text(tr!("Authorized project root", "已授权工程根目录"));
                    } else if kit::tool(
                        ui,
                        icons::SHIELD_CHECK,
                        tr!("Review project access", "审核工程授权"),
                    )
                    .clicked()
                    {
                        selected = Some(Target::Authorize(i));
                    }
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(kit::emphasis(title, 14.)).truncate())
                    .on_hover_text(title);
            });
        });
    });
    if !path.as_os_str().is_empty() {
        let text = path.to_string_lossy();
        ui.add(
            egui::Label::new(
                egui::RichText::new(cx.display_data_path(path))
                    .monospace()
                    .small(),
            )
            .truncate(),
        )
        .on_hover_text(text.as_ref());
    }
    if !purpose.is_empty() {
        ui.add(egui::Label::new(egui::RichText::new(purpose).weak().small()).truncate())
            .on_hover_text(purpose);
    }
    ui.add_space(6.);
    selected
}

pub(super) fn overview(ui: &mut Ui, cx: &mut Desk, paths: &mut Locations) -> bool {
    let id = ui.make_persistent_id(("location-editor", cx.workspace_id, cx.project_id));
    let mut edit = ui
        .data_mut(|data| data.remove_temp::<Option<Edit>>(id))
        .flatten();
    let mut selected = None;
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        kit::section(ui, tr!("Locations", "目录位置"));
        if edit.is_none() {
            if paths.root.as_os_str().is_empty() {
                if kit::action(
                    ui,
                    icons::FOLDER_OPEN,
                    tr!("Set project folder", "设置课题目录"),
                )
                .clicked()
                {
                    selected = Some(Target::Root);
                }
            } else if kit::action(ui, icons::PLUS, tr!("Add link", "添加关联")).clicked() {
                selected = Some(Target::Link(Folder::New));
            }
        }
    });
    ui.add_space(8.);
    if let Some(draft) = &mut edit {
        let result = ui.push_id(id, |ui| draft.show(ui, cx, paths)).inner;
        if let Some(saved) = result {
            edit = None;
            changed = saved;
        }
    } else {
        let icon_cache = egui::Id::unique(("project-folder-icons", cx.store.root(), cx.key()));
        let overrides = ui
            .ctx()
            .data(|d| d.get_temp::<folder_icons::Overrides>(icon_cache))
            .unwrap_or_else(|| folder_icons::load_project_overrides(&cx.store, &cx.key()));
        ui.ctx()
            .data_mut(|d| d.insert_temp(icon_cache, overrides.clone()));
        egui::ScrollArea::vertical()
            .id_salt(id.with("links"))
            .max_height(296.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if !paths.root.as_os_str().is_empty() {
                    selected = location_row(
                        ui,
                        cx,
                        root_label(),
                        "",
                        icons::FOLDER_OPEN,
                        &paths.root,
                        Target::Root,
                    )
                    .or(selected);
                } else {
                    kit::muted(
                        ui,
                        tr!(
                            "Set a root to link existing subfolders.",
                            "设置课题目录后即可关联已有子目录。"
                        ),
                    );
                }
                for i in 0..6 {
                    let path = paths.path(i);
                    if path.as_os_str().is_empty() {
                        continue;
                    }
                    ui.separator();
                    let title = paths.label(i);
                    let alias;
                    let heading = if title == role(i) {
                        title
                    } else {
                        alias = format!("{title} · {}", role(i));
                        &alias
                    };
                    let rel = path
                        .strip_prefix(&paths.root)
                        .unwrap_or(path)
                        .to_string_lossy();
                    let explicit = folder_icons::project_role_explicit(&overrides, i);
                    let glyph =
                        folder_icons::resolve(Some(i), &rel, &title, paths.purpose(i), &explicit);
                    selected = location_row(
                        ui,
                        cx,
                        heading,
                        paths.purpose(i),
                        glyph,
                        path,
                        Target::Link(Folder::Role(i)),
                    )
                    .or(selected);
                }
                for (i, link) in paths.custom.iter().enumerate() {
                    ui.separator();
                    let path = paths.custom_path(link).unwrap_or_default();
                    let explicit = folder_icons::project_link_explicit(&overrides, &link.relative);
                    let glyph = folder_icons::resolve(
                        None,
                        &link.relative,
                        &link.label,
                        &link.purpose,
                        &explicit,
                    );
                    selected = location_row(
                        ui,
                        cx,
                        &link.label,
                        &link.purpose,
                        glyph,
                        &path,
                        Target::Link(Folder::Custom(i)),
                    )
                    .or(selected);
                }
            });
        if let Some(target) = selected {
            edit = Some(Edit::new(paths, target));
            ui.ctx().request_repaint();
        }
    }
    if edit.is_some() {
        ui.data_mut(|data| data.insert_temp(id, edit));
    }
    changed
}
