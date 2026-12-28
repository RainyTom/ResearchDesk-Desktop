//! Settings > Library: online citation lookup, arXiv storage location,
//! original PDF names and auto-import folders.
use super::{Page, preference_row};
use crate::{
    desk::Desk,
    ui::kit::{self, icons},
};
use egui::Ui;
use rd_core::{tr, trf};

pub(crate) fn show(ui: &mut Ui, cx: &mut Desk) -> Option<Page> {
    let mut nav = None;
    kit::section(ui, tr!("Library", "论文库"));
    ui.add_space(4.);
    preference_row(
        ui,
        tr!(
            "Read full text to organize the library",
            "阅读全文并整理文献库"
        ),
        |ui| {
            if kit::action(ui, icons::CPU, tr!("View model settings", "查看模型设置")).clicked()
            {
                nav = Some(Page::Models);
            }
        },
    );
    kit::muted(
        ui,
        tr!(
            "This version never sends full text automatically; every send shows its provider, model and scope for confirmation first.",
            "本版本不自动发送论文全文；每次发送前都会展示服务商、模型与范围供你确认。"
        ),
    );
    preference_row(
        ui,
        tr!("Look up citation metadata online", "联网查询引用信息"),
        |ui| {
            let mut online = !cx.scholars.local_only();
            if ui.checkbox(&mut online, "").changed() {
                if let Err(e) = cx.scholars.set_local_only(!online) {
                    cx.status(e.to_string());
                } else {
                    cx.status(tr!(
                        "Online citation lookup updated.",
                        "联网查询引用信息已更新。"
                    ));
                }
            }
        },
    );
    kit::muted(
        ui,
        tr!(
            "Only the DOI, arXiv id or title is sent to the selected provider, for citations and venue classification.",
            "仅向所选服务商发送 DOI、arXiv 编号或题名，用于引用信息、期刊分类和检索。"
        ),
    );
    preference_row(
        ui,
        tr!("arXiv storage location", "arXiv 论文保存位置"),
        |ui| {
            ui.label(
                egui::RichText::new(cx.data_folder().join("base").display().to_string())
                    .monospace()
                    .small(),
            );
            if kit::action(ui, icons::FOLDER_OPEN, tr!("Choose…", "选择…")).clicked() {
                nav = Some(Page::ProjectFolders);
            }
        },
    );
    preference_row(
        ui,
        tr!("Keep original PDF file names", "保留 PDF 原文件名"),
        |ui| {
            let mut keep = cx.keep_original_name();
            if ui.checkbox(&mut keep, "").changed() {
                if let Err(e) = cx.set_keep_original_name(keep) {
                    cx.status(e.to_string());
                }
            }
        },
    );
    kit::muted(
        ui,
        tr!(
            "New imports keep the original file name as a search alias. Turning this off affects future imports only.",
            "新导入的 PDF 将以原文件名作为搜索别名。关闭后仅影响以后的导入。"
        ),
    );
    ui.add_space(14.);
    kit::section(ui, tr!("Auto-import folders", "自动导入文件夹"));
    ui.add_space(4.);
    kit::muted(
        ui,
        tr!(
            "New PDFs in these folders are discovered automatically and opened for import review.",
            "这些文件夹中新增的 PDF 会被自动发现，并打开导入确认。"
        ),
    );
    ui.add_space(8.);
    let mut folders = cx.auto_import_folders();
    let mut remove: Option<usize> = None;
    for (i, folder) in folders.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(kit::icon(icons::FOLDER_OPEN).weak());
            ui.label(folder.display().to_string());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if kit::tool(
                    ui,
                    icons::X,
                    tr!("Stop watching this folder", "取消监听此文件夹"),
                )
                .clicked()
                {
                    remove = Some(i);
                }
            });
        });
        ui.add_space(2.);
    }
    if let Some(i) = remove {
        folders.remove(i);
        if let Err(e) = cx.set_auto_import_folders(&folders) {
            cx.status(e.to_string());
        }
    }
    if kit::action(ui, icons::FOLDER_OPEN, tr!("Add folder", "添加文件夹")).clicked()
        && let Some(picked) = rfd::FileDialog::new()
            .set_title(tr!("Auto-import folder", "自动导入文件夹"))
            .set_can_create_directories(false)
            .pick_folder()
    {
        if !folders.contains(&picked) {
            folders.push(picked);
            if let Err(e) = cx.set_auto_import_folders(&folders) {
                cx.status(e.to_string());
            } else {
                cx.status(trf!(
                    "Watching {}",
                    "正在监听 {}",
                    folders
                        .last()
                        .map_or_else(String::new, |p| p.display().to_string())
                ));
            }
        } else {
            kit::muted(
                ui,
                tr!("That folder is already watched.", "该文件夹已在监听中。"),
            );
        }
    }
    nav
}
