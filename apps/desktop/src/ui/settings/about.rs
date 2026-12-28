//! Settings > About. Update actions are returned to the desktop controller.
use super::{Page, preference_row};
use crate::{
    app::updates::{Outcome, Updates},
    ui::kit::{self, icons},
};
use egui::{Frame, Id, Ui};
use rd_core::{tr, trf};

pub(crate) enum UpdateAction {
    Check,
    Daily(bool),
}

fn check_status(ui: &mut Ui, outcome: Option<Outcome>) {
    let hint = match outcome {
        None => tr!("Not checked yet.", "尚未检查。"),
        Some(Outcome::Release(version)) => {
            ui.label(trf!(
                "Latest stable release: {version} (last check)",
                "上次查到的稳定版：{version}"
            ));
            if version.newer_than_installed() {
                ui.strong(tr!("New version available.", "有新版本可用。"));
            } else {
                ui.weak(tr!(
                    "No newer version found.",
                    "未发现比当前版本更新的稳定版。"
                ));
            }
            ui.hyperlink_to(
                tr!("View release on GitHub", "查看 GitHub 发布页"),
                version.release_url(),
            );
            return;
        }
        Some(Outcome::NotFound) => tr!(
            "No public stable release found (GitHub 404).",
            "未找到公开的稳定版（GitHub 404）。"
        ),
        Some(Outcome::NotStable) => tr!(
            "The returned release is a draft or prerelease.",
            "返回的是草稿或预发布版。"
        ),
        Some(Outcome::RateLimited) => tr!(
            "GitHub rate limit reached. Try again later.",
            "已达 GitHub 请求频率上限，请稍后再试。"
        ),
        Some(Outcome::Http(403)) => tr!(
            "GitHub denied the check (403). Access may be rate-limited.",
            "GitHub 拒绝检查（403），可能限制了请求频率。"
        ),
        Some(Outcome::Http(code)) => {
            ui.label(trf!(
                "GitHub returned HTTP {code}. Try again later.",
                "GitHub 返回 HTTP {code}，请稍后再试。"
            ));
            return;
        }
        Some(Outcome::Network) => tr!(
            "Could not reach GitHub. Check your connection and try again.",
            "无法连接 GitHub，请检查网络后重试。"
        ),
        Some(Outcome::TimedOut) => tr!(
            "GitHub timed out. Try again later.",
            "GitHub 请求超时，请稍后重试。"
        ),
        Some(Outcome::TooLarge) => tr!(
            "The release response exceeded the size limit.",
            "发布信息超过大小限制。"
        ),
        Some(Outcome::Invalid) => tr!(
            "The release data or stable version tag is invalid.",
            "发布信息或稳定版标签无效。"
        ),
        Some(Outcome::Interrupted) => tr!(
            "The check did not finish. Check again to retry.",
            "上次检查未完成，可再次检查。"
        ),
    };
    ui.weak(hint);
}

fn update_controls(ui: &mut Ui, updates: &Updates) -> Option<UpdateAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !updates.checking(),
                egui::Button::new(tr!("Check for updates", "检查更新")),
            )
            .clicked()
        {
            action = Some(UpdateAction::Check);
        }
        if updates.checking() {
            ui.spinner();
            ui.label(tr!("Checking GitHub…", "正在检查 GitHub…"));
        } else {
            check_status(ui, updates.last_check());
        }
    });
    let mut daily = updates.daily();
    if ui
        .checkbox(&mut daily, tr!("Check daily for updates", "每天检查更新"))
        .changed()
    {
        action = Some(UpdateAction::Daily(daily));
    }
    kit::muted(
        ui,
        tr!(
            "Checks the public RainyTom/ResearchDesk-Desktop release on GitHub. Daily checks run while the app is open. No files or account details are sent; updates are never downloaded or installed.",
            "仅查询 GitHub 上 RainyTom/ResearchDesk-Desktop 的公开版本。启用后仅在研舟打开时每日检查，不发送文件或账号信息，也不下载或安装更新。"
        ),
    );
    if let Some(issue) = &updates.storage_issue {
        ui.colored_label(ui.visuals().error_fg_color, issue);
    }
    action
}

fn expanded(ui: &mut Ui, key: &'static str, text: &str) {
    let id = Id::unique(("about-expanded", key));
    let open = ui
        .data_mut(|data| data.get_temp::<bool>(id))
        .unwrap_or(false);
    if open {
        ui.add_space(4.);
        Frame::NONE
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.add(egui::Label::new(text).wrap());
            });
    }
}

fn toggle(ui: &mut Ui, key: &'static str) {
    let id = Id::unique(("about-expanded", key));
    let open = ui
        .data_mut(|data| data.get_temp::<bool>(id))
        .unwrap_or(false);
    if kit::action(ui, icons::CARET_DOWN, tr!("View", "查看")).clicked() {
        ui.data_mut(|data| data.insert_temp(id, !open));
    }
}

pub(crate) fn show(ui: &mut Ui, updates: &Updates) -> (Option<Page>, Option<UpdateAction>) {
    let mut nav = None;
    kit::section(ui, tr!("About", "关于"));
    ui.add_space(4.);
    preference_row(ui, tr!("Version", "版本"), |ui| {
        ui.label(env!("CARGO_PKG_VERSION"));
    });
    let update = update_controls(ui, updates);
    preference_row(ui, tr!("Author", "作者"), |ui| {
        kit::muted(ui, tr!("ResearchDesk project", "ResearchDesk 项目"));
    });
    preference_row(ui, tr!("Copyright", "版权"), |ui| {
        kit::muted(
            ui,
            tr!(
                "All rights reserved. For personal research use.",
                "保留所有权利，供个人科研使用。"
            ),
        );
        toggle(ui, "copyright");
    });
    expanded(
        ui,
        "copyright",
        tr!(
            "ResearchDesk is personal research software. Bundled third-party components keep their own licenses (see Third-party licenses below and the licenses/ folder shipped with the app).",
            "ResearchDesk 为个人科研软件。随包第三方组件保留各自许可证（见下方第三方许可证与随包 licenses/ 文件夹）。"
        ),
    );
    preference_row(ui, tr!("Keyboard shortcuts", "快捷键"), |ui| {
        if kit::action(ui, icons::KEYBOARD, tr!("View", "查看")).clicked() {
            nav = Some(Page::Keyboard);
        }
    });
    preference_row(ui, tr!("AI model terms", "AI 模型条款"), |ui| {
        toggle(ui, "ai-terms");
    });
    expanded(
        ui,
        "ai-terms",
        tr!(
            "Cloud models are provided by their respective providers and subject to their terms. Before any send, ResearchDesk shows the provider, model and exact material scope; approval covers only that task and scope.",
            "云端模型由各提供商提供，适用其条款。每次发送前，ResearchDesk 都展示服务商、模型与具体材料范围；批准仅覆盖本次任务与该范围。"
        ),
    );
    preference_row(ui, tr!("Third-party licenses", "第三方许可证"), |ui| {
        toggle(ui, "licenses");
    });
    expanded(
        ui,
        "licenses",
        concat!(
            "PDFium (bundled native library) — Apache-2.0/BSD terms, see licenses/ in the app folder.\n",
            "llama.cpp (bundled managed runtime) — MIT.\n",
            "Phosphor Icons — MIT (licenses/Phosphor.txt).\n",
            "LobeHub Icons — MIT (licenses/LobeHub-Icons.txt).\n",
            "Rust crates (serde, rusqlite/SQLite, tokio, eframe/egui, pdfium-render) — MIT/Apache-2.0 per Cargo.lock.\n",
            "Pandoc and MiKTeX are external tools used only when you invoke builds; they are not redistributed here."
        ),
    );
    (nav, update)
}
