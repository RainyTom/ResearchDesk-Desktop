//! A profile pins an entry point, not the list of models discovered for that account.
use super::{Desk, DeskError, Effect, Harness, Installation, Label, RichText, TerminalPlan, Ui, icons, kit, shell};
use rd_core::{Result, tr};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) enum Profile {
    #[default]
    Cmd,
    PowerShell,
    Harness(Arc<Installation>),
}

impl Profile {
    pub fn local(item: Installation) -> Self { Self::Harness(Arc::new(item)) }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Cmd => "CMD",
            Self::PowerShell => "Windows PowerShell",
            Self::Harness(item) => item.kind.name(),
        }
    }

    pub fn matches_item(&self, other: &Installation) -> bool {
        matches!(self, Self::Harness(item) if item.kind == other.kind && item.program == other.program
            && item.profile == other.profile && item.kind != Harness::Dsh)
    }

    pub fn check(&self, cx: &Desk) -> Result<()> {
        if let Self::Harness(item) = self && (item.kind == Harness::Dsh || !cx.agents.enabled(item)) {
            return Err(DeskError::Denied(tr!(
                "This Harness is disabled or has changed. Review it in Manage Harnesses, then select it again.",
                "此 Harness 未启用或配置已变更。请在“管理 Harness”中核对后重新选择。"
            ).into()));
        }
        Ok(())
    }

    pub fn matches_plan(&self, plan: &TerminalPlan) -> bool {
        if let Some(item) = plan.harness() { return self.matches_item(item); }
        let exe = match self {
            Self::Cmd => "cmd.exe",
            Self::PowerShell => "powershell.exe",
            Self::Harness(_) => return false,
        };
        matches!(plan.effect(), Effect::Run(run) if run.exe.file_name().and_then(|s| s.to_str()).is_some_and(|name| name.eq_ignore_ascii_case(exe)))
    }
}

pub(super) enum Pick {
    Select(Profile),
    Manage,
}

pub(super) fn picker(ui: &mut Ui, cx: &Desk, profile: &Profile) -> Option<Pick> {
    let mut action = None;
    let title = tr!("Terminal profile", "终端启动配置");
    let width = ui.available_size_before_wrap().x.min(232.);
    let mark = egui::Atom::paint(egui::vec2(18., 18.), |ui, args| {
        kit::paint_icon(ui, icons::TERMINAL_WINDOW, args.rect.center(), ui.visuals().weak_text_color());
    });
    kit::combo("terminal-profile").width(width).wrap()
        .selected_text((mark, profile.name())).show_ui(ui, |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 46.).clamp(146., 306.));
            kit::section(ui, tr!("System shells", "系统终端"));
            for (choice, selected, description) in [
                (Profile::Cmd, matches!(profile, Profile::Cmd), tr!("Windows command prompt", "Windows 命令提示符")),
                (Profile::PowerShell, matches!(profile, Profile::PowerShell), tr!("Shell and PowerShell scripts", "命令行与 PowerShell 脚本")),
            ] {
                if kit::menu_option(ui, selected, icons::TERMINAL_WINDOW, choice.name(), description).clicked() {
                    if !selected { action = Some(Pick::Select(choice)); }
                    ui.close();
                }
            }
            let mut local = cx.agents.installations().iter().filter(|item| item.kind != Harness::Dsh).peekable();
            if local.peek().is_some() {
                ui.separator();
                let unavailable = local.clone().any(|item| !cx.agents.enabled(item));
                let label = if unavailable {
                    tr!("Coding tools · Enable in Manage Harnesses", "编程工具 · 可在「管理 Harness」中启用")
                } else { tr!("Coding tools", "编程工具") };
                kit::section(ui, label);
            }
            for item in local {
                let selected = profile.matches_item(item);
                let enabled = cx.agents.enabled(item);
                let choose = ui.add_enabled_ui(enabled, |ui| {
                    kit::menu_option(ui, selected, icons::ROBOT, item.kind.name(), "")
                }).inner;
                if choose.on_hover_text(item.program.exe.to_string_lossy().as_ref()).clicked() {
                    if !selected { action = Some(Pick::Select(Profile::local(item.clone()))); }
                    ui.close();
                }
            }
        }).response.accessible_name(title);
    if kit::action(ui, icons::GEAR, tr!("Manage Harnesses", "管理 Harness")).clicked() && shell::shortcuts_allowed(ui) {
        action = Some(Pick::Manage);
    }
    action
}

pub(super) fn preview(ui: &mut Ui, plan: &TerminalPlan, show_environment: &mut bool) {
    let Effect::Run(run) = plan.effect() else { return };
    let argv = &run.args;
    egui::Frame::NONE.fill(ui.visuals().faint_bg_color).corner_radius(8)
        .inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.weak(tr!("Program", "启动程序"));
                ui.add(Label::new(RichText::new(run.exe.to_string_lossy()).monospace()).wrap().selectable(true));
                for arg in argv {
                    ui.add(Label::new(RichText::new(arg).monospace()).wrap().selectable(true));
                }
            });
        });
    ui.add_space(2.);
    if plan.harness().is_some() {
        ui.label(tr!(
            "This CLI uses its own account and settings. It may read project files, run tools and send data online. No prompt is supplied.",
            "此 CLI 使用自己的账户与设置，可能读取课题文件、运行工具或联网发送数据。启动时不传入提示词。"
        ));
    } else {
        ui.label(tr!(
            "Commands can change files and access the network with your Windows permissions.",
            "命令以你的 Windows 账户权限运行，可修改文件或联网。"
        ));
    }
    ui.weak(tr!("Hidden sessions keep running. Switching projects ends all sessions.", "收起后会话继续运行，切换课题将结束全部会话。"));
    if !run.env.is_empty() {
        ui.checkbox(show_environment, tr!("Show environment variables", "显示环境变量"));
        if *show_environment {
            for (name, value) in &run.env {
                ui.add(Label::new(RichText::new(format!("{name}={value:?}")).monospace()).wrap().selectable(true));
            }
        }
    }
}
