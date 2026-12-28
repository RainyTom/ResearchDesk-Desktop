use crate::desk::Desk;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Binding {
    path: PathBuf,
    revision: String,
}

fn denied(message: impl Into<String>) -> rd_core::DeskError {
    rd_core::DeskError::Denied(message.into())
}

fn pinned(cx: &Desk) -> rd_core::Result<Option<Binding>> {
    cx.store
        .get(rd_store::Table::Session, "desktop", "tern.native.v1")
}

/// Read the existing opt-in for a project handoff. The worker verifies the digest at use.
pub(crate) fn project_pin(cx: &Desk) -> rd_core::Result<(PathBuf, String)> {
    if !cx
        .store
        .get::<bool>(
            rd_store::Table::Session,
            "desktop",
            "extension.tern.enabled",
        )?
        .unwrap_or(false)
    {
        return Err(denied(rd_core::tr!(
            "Enable Tern in Settings → Extensions, then choose the trusted tern.exe.",
            "请在设置 → 扩展中启用 Tern，并选择可信的 tern.exe。"
        )));
    }
    let binding = pinned(cx)?.ok_or_else(|| {
        denied(rd_core::tr!(
            "Choose a trusted tern.exe in Settings → Extensions.",
            "请在设置 → 扩展中选择可信的 tern.exe。"
        ))
    })?;
    Ok((binding.path, binding.revision))
}

fn pin(path: &Path, cx: &Desk) -> rd_core::Result<Binding> {
    let valid_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("tern.exe"));
    if !path.is_absolute() || !valid_name {
        return Err(denied(rd_core::tr!(
            "Choose a local file named tern.exe.",
            "请选择名为 tern.exe 的本地文件。"
        )));
    }
    let file = rd_platform::open_local_file(path)?;
    let metadata = std::fs::symlink_metadata(path).map_err(|_| {
        denied(rd_core::tr!(
            "Cannot inspect the chosen tern.exe.",
            "无法检查所选 tern.exe。"
        ))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(denied(rd_core::tr!(
            "Choose a regular local tern.exe file.",
            "请选择常规本地 tern.exe 文件。"
        )));
    }
    cx.roots.require_outside(path)?;
    Ok(Binding {
        path: path.to_path_buf(),
        revision: rd_core::Revision::reader(file)?.to_string(),
    })
}

pub(super) fn configure(ui: &mut egui::Ui, cx: &mut crate::desk::Desk) {
    ui.label(rd_core::tr!("External file viewer", "外部文件查看器"));
    ui.label(rd_core::tr!(
        "Choosing tern.exe trusts this executable. If it changes, choose it again.",
        "选择 tern.exe 即信任此可执行文件；若文件变更，请重新选择。"
    ));
    match pinned(cx) {
        Ok(Some(binding)) => {
            ui.label(rd_core::trf!(
                "Pinned: {}",
                "已固定：{}",
                binding.path.display()
            ));
        }
        Ok(None) => {
            ui.label(rd_core::tr!(
                "No tern.exe is pinned yet. Choose one before use.",
                "尚未固定 tern.exe，请先选择。"
            ));
        }
        Err(error) => {
            ui.label(error.to_string());
        }
    }
    // Hash only for this explicit choice, never repeatedly while painting.
    if ui
        .button(rd_core::tr!("Choose tern.exe", "选择 tern.exe"))
        .clicked()
    {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Executable", &["exe"])
            .pick_file()
        {
            match pin(&path, cx) {
                Ok(binding) => {
                    if let Err(error) = cx.store.put(
                        rd_store::Table::Session,
                        "desktop",
                        "tern.native.v1",
                        &binding,
                    ) {
                        ui.label(error.to_string());
                    }
                }
                Err(error) => {
                    ui.label(error.to_string());
                }
            }
        }
    }
}
