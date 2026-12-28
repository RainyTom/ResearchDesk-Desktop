//! Windows process entry. Keep the Tokio runtime alive until the last native panel closes.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use rd_core::{tr, trf, DeskError, Result};
use rd_store::Store;
use research_desk::{
    app::{SavedAppearance, Workbench},
    desk::Desk,
};
use std::path::{Path, PathBuf};

fn start() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut data = None;
    let mut vault = None;
    while let Some(flag) = args.next() {
        let path = PathBuf::from(args.next().ok_or_else(|| {
            anyhow::anyhow!(tr!(
                "Expected a local directory after the option",
                "参数后需要指定本地目录"
            ))
        })?);
        if !path.is_absolute() {
            anyhow::bail!(tr!("Use an absolute local path", "请使用本地绝对路径"));
        }
        if flag == "--data-dir" && data.is_none() {
            data = Some(path);
        } else if flag == "--vault" && vault.is_none() {
            vault = Some(path);
        } else {
            anyhow::bail!(tr!(
                "Usage: research-desk.exe [--data-dir ABSOLUTE_PATH] [--vault ABSOLUTE_PATH]",
                "用法：research-desk.exe [--data-dir 绝对路径] [--vault 知识库绝对路径]"
            ));
        }
    }
    let data = match data {
        Some(path) => path,
        None => Store::default_root()?,
    };
    validate_data(&data, vault.as_deref())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("rd-worker")
        .build()?;
    let store = Store::open(&data)?;
    let appearance = SavedAppearance::load(&store);
    let mut desk = Desk::new(store, runtime.handle().clone())?;
    if let Some(path) = vault {
        // An explicit vault always wins and never triggers data folder creation.
        desk.bind_vault(&path)?;
    } else {
        // Only a fresh profile opens its managed base; previous explicit
        // workspaces are restored unchanged by Desk::new.
        desk.open_fresh_managed_base()?;
    }
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_title(tr!("ResearchDesk", "研舟 · ResearchDesk"))
            .with_inner_size([1440., 900.])
            .with_min_inner_size([720., 480.])
            .with_clamp_size_to_monitor_size(true)
            .with_icon(application_icon()),
        centered: true,
        ..Default::default()
    };
    // Keep eframe's storage identity stable across language changes.
    let result = eframe::run_native(
        "研舟 · ResearchDesk",
        native,
        Box::new(move |cc| Ok(Box::new(Workbench::new(cc, desk, appearance)))),
    )
    .map_err(|e| {
        anyhow::anyhow!(trf!(
            "Could not create the desktop window: {e}",
            "无法创建桌面窗口：{e}"
        ))
    });
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    result
}

fn validate_data(data: &Path, vault: Option<&Path>) -> Result<()> {
    for dir in data.ancestors() {
        if dir.join(".obsidian").exists()
            || dir.join("论文精读").is_dir()
            || dir.join("论文库.base").is_file()
        {
            return Err(DeskError::Denied(
                tr!(
                    "Store app data outside the vault",
                    "应用数据必须保存在知识库以外"
                )
                .into(),
            ));
        }
    }
    if let Some(vault) = vault {
        if !vault.is_dir() {
            return Err(DeskError::Missing(
                tr!("Vault directory not found", "知识库目录不存在").into(),
            ));
        }
        let a = PathBuf::from(std::path::absolute(data)?.to_string_lossy().to_lowercase());
        let b = PathBuf::from(std::path::absolute(vault)?.to_string_lossy().to_lowercase());
        if a.starts_with(&b) || b.starts_with(&a) {
            return Err(DeskError::Denied(
                tr!(
                    "The app data folder and vault cannot contain one another",
                    "数据目录与知识库不能嵌套"
                )
                .into(),
            ));
        }
    }
    Ok(())
}

fn application_icon() -> egui::IconData {
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for y in 0i32..64 {
        for x in 0i32..64 {
            let dx = (x - 31).abs();
            let dy = (y - 31).abs();
            let outside = (dx - 18).max(0).pow(2) + (dy - 18).max(0).pow(2) > 13 * 13;
            let sail = (12..38).contains(&y)
                && ((x < 30 && x > 37 - y * 3 / 4) || (x > 33 && x < 27 + y * 2 / 3));
            let hull = (41..50).contains(&y) && dx < 23 - (y - 41);
            let color = if outside {
                [0, 0, 0, 0]
            } else if hull || sail {
                [249, 252, 255, 255]
            } else {
                [22, 88 + (x / 2) as u8, 177, 255]
            };
            rgba.extend(color);
        }
    }
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}
fn main() {
    if let Err(error) = start() {
        eprintln!("{error:#}");
        rfd::MessageDialog::new()
            .set_title(tr!("ResearchDesk could not start", "研舟 · 无法启动"))
            .set_level(rfd::MessageLevel::Error)
            .set_description(format!("{error:#}"))
            .show();
        std::process::exit(1);
    }
}
