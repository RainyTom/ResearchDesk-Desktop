pub(crate) mod overleaf;
pub(crate) mod tern;
use super::kit::{self, icons};
use crate::desk::{Desk, Intent};
use egui::Ui;
use rd_core::tr;
use rd_store::Table;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Extension {
    Tern,
    Zotero,
    Overleaf,
}

impl Extension {
    pub(crate) const ALL: [Self; 3] = [Self::Tern, Self::Zotero, Self::Overleaf];
    fn key(self) -> &'static str {
        match self {
            Self::Tern => "extension.tern.enabled",
            Self::Zotero => "extension.zotero.enabled",
            Self::Overleaf => "extension.overleaf.enabled",
        }
    }
    pub(crate) fn label(self) -> String {
        match self {
            Self::Tern => tr!("Tern", "Tern").to_owned(),
            Self::Zotero => tr!("Zotero", "Zotero").to_owned(),
            Self::Overleaf => "Overleaf".to_owned(),
        }
    }
    pub(crate) fn description(self) -> String {
        match self {
            Self::Tern => tr!(
                "Optional external viewer for notebooks and SQLite files. The built-in terminal needs no extension.",
                "仅用于在外部打开笔记本与 SQLite 文件。内置终端无需扩展。"
            )
            .to_owned(),
            Self::Overleaf => tr!(
                "Link a manuscript in your browser. Local files are not synced.",
                "在文稿页关联在线项目，不同步本机文件。"
            )
            .to_owned(),
            Self::Zotero => tr!(
                "Review up to 50 recent records from Zotero on this computer.",
                "从本机 Zotero 预览最近的 50 条题录。"
            )
            .to_owned(),
        }
    }
    fn temp_id(self) -> egui::Id {
        egui::Id::unique(("extension-enabled", self.key()))
    }
}

fn load(ui: &egui::Ui, cx: &Desk, ext: Extension) -> Result<bool, String> {
    let id = ext.temp_id();
    if let Some(value) = ui.data_mut(|d| d.get_temp::<bool>(id)) {
        return Ok(value);
    }
    match cx.store.get::<bool>(Table::Session, "desktop", ext.key()) {
        Ok(stored) => {
            let value = stored.unwrap_or(false);
            ui.data_mut(|d| d.insert_temp(id, value));
            Ok(value)
        }
        Err(error) => Err(format!("{error:?}")),
    }
}

pub(crate) fn overleaf_enabled(ui: &egui::Ui, cx: &Desk) -> bool {
    load(ui, cx, Extension::Overleaf).unwrap_or(false)
}
pub(crate) fn zotero_enabled(ui: &egui::Ui, cx: &Desk) -> bool {
    load(ui, cx, Extension::Zotero).unwrap_or(false)
}

pub(crate) fn settings(ui: &mut Ui, cx: &mut Desk) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.heading(tr!("Extensions", "扩展"));
        for ext in Extension::ALL {
            let (mut value, mut error) = match load(ui, cx, ext) {
                Ok(value) => (value, None),
                Err(error) => (false, Some(error)),
            };
            let loaded = value;
            let glyph = match ext {
                Extension::Tern => icons::ARROW_SQUARE_OUT,
                Extension::Zotero => icons::BOOKS,
                Extension::Overleaf => icons::NOTEBOOK,
            };
            let width = ui.available_width();
            let compact = width < 300.0;
            ui.push_id(ext.key(), |ui| {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(kit::icon(glyph));
                    ui.vertical(|ui| {
                        if !compact {
                            ui.set_max_width((width - 100.0).max(140.0));
                        }
                        ui.label(egui::RichText::new(ext.label()).strong());
                        if !compact {
                            kit::muted(ui, &ext.description());
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let response = ui
                            .add(egui::Checkbox::without_text(&mut value))
                            .accessible_name(ext.label());
                        if response.changed() {
                            match cx.store.put(Table::Session, "desktop", ext.key(), &value) {
                                Ok(()) => {
                                    ui.data_mut(|d| d.insert_temp(ext.temp_id(), value));
                                    error = None;
                                }
                                Err(save_error) => {
                                    error = Some(format!("{save_error:?}"));
                                    value = loaded;
                                }
                            }
                        }
                    });
                });
                if compact {
                    ui.horizontal(|ui| {
                        ui.add_space(33.0);
                        ui.set_max_width((width - 48.0).max(120.0));
                        ui.label(ext.description());
                    });
                }
                if let Some(error) = &error {
                    ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                }
                ui.add_space(10.0);
            });
            ui.separator();
            if ext == Extension::Tern && value && error.is_none() {
                tern::configure(ui, cx);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("External notes", "外部笔记"));
            let open = tr!("Open external notes folder", "打开外部笔记文件夹");
            if kit::action(ui, icons::ARROW_SQUARE_OUT, &open).clicked() {
                cx.emit(Intent::OpenVault);
            }
            if cx.vault.is_some() {
                let back = tr!("Return to local library", "返回本地文献库");
                if kit::action(ui, icons::ARROW_LEFT, &back).clicked() {
                    cx.emit(Intent::StandaloneLibrary);
                }
            }
        });
    });
}
