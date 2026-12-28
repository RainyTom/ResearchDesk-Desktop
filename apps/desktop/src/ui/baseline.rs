use crate::desk::Desk;
use crate::desk::Intent;
use crate::flow::baselines::{self as flow, Baseline, Implementation};
use crate::ui::kit::{self, icons};
use rd_core::{tr, trf, PaperId};
use std::{path::PathBuf, sync::Arc};
#[derive(Clone, Default)]
struct Cache {
    implementation: Option<crate::flow::baselines::Implementation>,

    error: Option<String>,
    repo: String,
    revision: String,
    checkout: Option<PathBuf>,
    confirm_remove: bool,
}

fn key(cx: &Desk, id: PaperId) -> egui::Id {
    egui::Id::unique(("paper-source", cx.workspace_id, id))
}
fn pins_key(cx: &Desk) -> egui::Id {
    egui::Id::unique(("project-baselines", cx.workspace_id, cx.project_id))
}

// A pinned paper can disappear from the project or return in a later catalog snapshot.
pub(crate) fn refresh_membership(ctx: &egui::Context, cx: &Desk) {
    ctx.data_mut(|data| data.remove::<Arc<Vec<Baseline>>>(pins_key(cx)));
}
pub(crate) fn invalidate(ctx: &egui::Context, cx: &Desk, id: PaperId) {
    ctx.data_mut(|data| {
        data.remove::<Cache>(key(cx, id));
        data.remove::<Arc<Vec<Baseline>>>(pins_key(cx));
    });
    ctx.request_repaint();
}

pub(crate) fn pins(ui: &egui::Ui, cx: &Desk) -> Arc<Vec<Baseline>> {
    let key = pins_key(cx);
    if let Some(pins) = ui.data(|d| d.get_temp::<Arc<Vec<Baseline>>>(key)) {
        return pins;
    }
    let result = Arc::new(flow::baselines(cx).unwrap_or_default());
    ui.data_mut(|d| d.insert_temp(key, Arc::clone(&result)));
    result
}

pub(crate) fn paper(ui: &mut egui::Ui, cx: &mut Desk, id: PaperId, in_project: bool) -> bool {
    let state = key(cx, id);
    let mut cache = ui
        .data_mut(|data| data.remove_temp::<Cache>(state))
        .unwrap_or_else(|| {
            let mut entry = Cache::default();
            match flow::code(cx, id) {
                Ok(Some(link)) => {
                    entry.repo = link.repo.clone();
                    entry.checkout = link.checkout.clone();
                    entry.revision = link.revision.clone();
                    entry.implementation = Some(link);
                }
                Ok(None) => (),
                Err(e) => entry.error = Some(e.to_string()),
            }
            entry
        });
    let mut changed = false;
    let member = in_project
        && cx.has_project()
        && cx
            .papers
            .iter()
            .any(|p| p.id == id && p.projects.contains(&cx.project_id));
    let pins = if member { Some(pins(ui, cx)) } else { None };
    let frozen = pins
        .as_ref()
        .and_then(|list| list.iter().find(|b| b.paper == id));
    ui.separator();
    let edit = ui
        .horizontal_wrapped(|ui| {
            ui.strong(tr!("Implementation", "论文代码"));
            let label = if cache.implementation.is_some() {
                tr!("Edit link", "修改关联")
            } else {
                tr!("Link code", "关联代码")
            };
            kit::action(ui, icons::LINK, label)
        })
        .inner;
    egui::Popup::menu(&edit)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(336.);
            ui.strong(tr!("Paper implementation", "论文实现"));
            ui.label(tr!("Public repository", "公开仓库"));
            ui.add(
                egui::TextEdit::singleline(&mut cache.repo)
                    .desired_width(f32::INFINITY)
                    .hint_text("https://github.com/owner/repo"),
            )
            .accessible_name(tr!("Repository URL", "仓库地址"));
            ui.label(tr!("Tag or commit", "标签或提交号"));
            ui.add(
                egui::TextEdit::singleline(&mut cache.revision)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr!("Optional", "可选")),
            )
            .accessible_name(tr!("Code revision", "代码版本"));
            if let Some(path) = &cache.checkout {
                ui.add(egui::Label::new(path.display().to_string()).wrap());
                if ui.link(tr!("Unlink folder", "取消目录关联")).clicked() {
                    cache.checkout = None;
                }
            } else if kit::action(
                ui,
                icons::FOLDER_OPEN,
                tr!("Use local checkout…", "选择已有代码目录…"),
            )
            .clicked()
            {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    cache.checkout = Some(dir);
                }
            }
            if let Some(err) = &cache.error {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
            if kit::primary(ui, icons::CHECK, tr!("Apply link", "确认关联")).clicked() {
                let candidate = Implementation {
                    repo: cache.repo.clone(),
                    revision: cache.revision.clone(),
                    checkout: cache.checkout.clone(),
                };
                match flow::set_code(cx, id, &candidate) {
                    Ok(v) => {
                        cache.implementation = Some(v);
                        cache.error = None;
                        changed = true;
                        ui.close();
                    }
                    Err(e) => cache.error = Some(e.to_string()),
                }
            }
        });
    if let Some(saved) = &cache.implementation {
        if !saved.repo.is_empty() {
            ui.hyperlink_to(saved.repo.trim_start_matches("https://"), &saved.repo);
        }
        if !saved.revision.is_empty() {
            ui.add(
                egui::Label::new(egui::RichText::new(&saved.revision).monospace().small())
                    .truncate(),
            )
            .on_hover_text(&saved.revision);
        }
        if saved.checkout.is_none() {
            kit::muted(
                ui,
                tr!(
                    "Repository link only · Not downloaded",
                    "仅关联了远端仓库 · 尚未下载"
                ),
            );
        }
        if let Some(path) = &saved.checkout {
            kit::section(ui, tr!("Local checkout", "本地代码目录"));
            let leaf = path.file_name().unwrap_or_default().to_string_lossy();
            let folder = kit::action(ui, icons::FOLDER_OPEN, &leaf)
                .on_hover_text(path.display().to_string());
            let mut reveal = folder.clicked();
            folder.context_menu(|ui| {
                if ui
                    .button(tr!("Open in Explorer", "在资源管理器中打开"))
                    .clicked()
                {
                    reveal = true;
                    ui.close();
                }
            });
            if reveal {
                cx.emit(Intent::Explorer(
                    crate::flow::tools::ExplorerTarget::Implementation(id),
                ));
            }
        }
    }
    if cache
        .implementation
        .as_ref()
        .is_none_or(|v| v.checkout.is_none())
        && kit::action(
            ui,
            icons::GIT_BRANCH,
            tr!("Clone from Git…", "从 Git 导入…"),
        )
        .clicked()
    {
        cx.emit(Intent::ImportGit(Some(id)));
    }
    if member && cache.implementation.is_some() {
        if let Some(base) = frozen {
            ui.add_space(5.);
            ui.strong(trf!("Baseline · {}", "基线 · {}", cx.project_name));
            if cache.implementation.as_ref() != Some(&base.implementation) {
                let revision = &base.implementation.revision;
                let pinned = if !revision.is_empty() {
                    revision.as_str()
                } else if !base.implementation.repo.is_empty() {
                    base.implementation.repo.as_str()
                } else {
                    tr!("Local folder", "本地代码目录")
                };
                kit::muted(
                    ui,
                    &trf!("Project still uses: {pinned}", "课题仍使用：{pinned}"),
                );
                if ui
                    .link(tr!("Use updated implementation", "更新本课题基线版本"))
                    .clicked()
                {
                    match flow::pin(cx, id) {
                        Ok(_) => changed = true,
                        Err(e) => cache.error = Some(e.to_string()),
                    }
                }
            }
            ui.horizontal_wrapped(|ui| {
                if base.implementation.checkout.is_some()
                    && kit::action(ui, icons::FLASK, tr!("Set up reproduction", "配置复现"))
                        .clicked()
                {
                    cx.emit(Intent::ReproducePaper(id));
                }
                if kit::tool(ui, icons::MINUS_CIRCLE, tr!("Remove baseline", "移除基线")).clicked()
                {
                    cache.confirm_remove = true;
                }
            });
            if cache.confirm_remove {
                ui.label(tr!(
                    "Remove from this project’s baselines? Existing runs are kept.",
                    "移除此课题的基线关联？已有运行记录将保留。"
                ));
                ui.horizontal(|ui| {
                    if ui.button(tr!("Remove", "移除")).clicked() {
                        match flow::unpin(cx, id) {
                            Ok(()) => changed = true,
                            Err(e) => cache.error = Some(e.to_string()),
                        }
                        cache.confirm_remove = false;
                    }
                    if ui.button(tr!("Cancel", "取消")).clicked() {
                        cache.confirm_remove = false;
                    }
                });
            }
        } else {
            if kit::action(ui, icons::PUSH_PIN, tr!("Use as baseline", "设为基线论文")).clicked()
            {
                match flow::pin(cx, id) {
                    Ok(_) => changed = true,
                    Err(e) => cache.error = Some(e.to_string()),
                }
            }
        }
    }
    if let Some(error) = &cache.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    if changed {
        invalidate(ui.ctx(), cx, id);
    } else {
        ui.data_mut(|data| data.insert_temp(state, cache));
    }
    changed
}
