//! Project-bound terminals. Each tab owns one launch, parser and input surface.
mod grid;
mod input;
mod launch;
mod profiles;
mod session;
mod tabs;
#[cfg(test)]
mod tests;

use crate::{
    desk::{Desk, Intent},
    flow::{bridge::checkouts, research::Project},
    ui::{kit::{self, icons}, shell},
};
use egui::{Context, Label, RichText, ScrollArea, Sides, Ui};
use grid::Grid;
use profiles::Profile;
use rd_core::{DeskError, Effect, ProjectId, WorkspaceId, tr};
use rd_platform::{agents::{Harness, Installation}, terminal::TerminalPlan};
use session::Session;
use std::path::PathBuf;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Working(launch::Worker),
    Ready(Box<TerminalPlan>),
    Session(Box<Session>),
}

pub(crate) use tabs::Dock;

#[derive(Clone, Copy, PartialEq)]
enum End { Session, Close }

struct Tab {
    id: egui::Id,
    folder: PathBuf,
    profile: Profile,
    state: State,
    confirm: Option<End>,
    stopping: Option<End>,
    error: Option<String>,
    show_environment: bool,
}

impl Tab {
    fn new(profile: Profile) -> Self {
        Self {
            id: egui::Id::unique(("terminal-tab", rd_core::TaskId::new())),
            folder: PathBuf::new(),
            profile,
            state: State::Idle,
            confirm: None,
            stopping: None,
            error: None,
            show_environment: false,
        }
    }

    fn running(&self) -> bool {
        match &self.state {
            State::Working(job) => job.starting(),
            State::Session(session) => session.live(),
            _ => false,
        }
    }

    fn stop(&mut self, end: End) {
        if self.stopping.is_some() || !self.running() { return; }
        self.confirm = None;
        self.stopping = Some(end);
        match &mut self.state {
            State::Working(job) => job.stop(),
            State::Session(session) => session.stop(),
            _ => {}
        }
    }

    fn blur(&mut self, ctx: &Context) {
        self.confirm = None;
        self.show_environment = false;
        if let State::Session(session) = &mut self.state { session.blur(ctx); }
    }

    fn confirm_stop(&mut self) {
        if let Some(end) = self.confirm.take() { self.stop(end); }
    }

    // Check revocation before polling: a launch may already have won the cancellation race.
    fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        if self.stopping.is_none() && self.running() && let Profile::Harness(item) = &self.profile
            && !cx.agents.enabled(item)
        {
            let name = item.kind.name();
            cx.status(rd_core::trf!(
                "{name} was disabled or its profile changed. Shutdown requested for the terminal and its child processes.",
                "{name} 已停用或配置已改变，已请求结束对应终端及其子进程。"
            ));
            self.blur(ctx);
            self.stop(End::Session);
        }
        if let State::Working(job) = &mut self.state && let Some(result) = job.poll() {
            self.transition(result);
            // Launch can win the race with Gate::cancel. Retain its receiver through the final event.
            if self.stopping.is_some() && let State::Session(session) = &mut self.state { session.stop(); }
        }
        if let State::Session(session) = &mut self.state { session.drain(ctx); }
        if !self.running() {
            self.confirm = None;
            if self.stopping == Some(End::Session) { self.stopping = None; }
        }
    }

    fn transition(&mut self, result: rd_core::Result<State>) {
        self.show_environment = false;
        self.error = None;
        self.state = result.unwrap_or_else(|e| { self.error = Some(e.to_string()); State::Idle });
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project) {
        if self.stopping.is_some() {
            tabs::stopping(ui);
            return;
        }
        if let Some(end) = self.confirm {
            ScrollArea::vertical().id_salt("terminal-stop").min_scrolled_height(0.).show(ui, |ui| {
                ui.label(tr!("End the shell and all of its child processes? Unsaved changes may be lost.", "结束终端及其所有子进程？未保存的更改可能丢失。"));
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr!("Keep running", "继续运行")).clicked() { self.confirm = None; }
                    let label = match end {
                        End::Session => tr!("End session", "结束会话"),
                        End::Close => tr!("End and close tab", "结束并关闭标签"),
                    };
                    if kit::action(ui, icons::STOP, label).clicked() && shell::shortcuts_allowed(ui) {
                        self.confirm_stop();
                    }
                });
            });
            return;
        }
        if let State::Session(session) = &mut self.state {
            match session.show(ui, &self.folder) {
                session::Action::Restart => self.transition(Ok(State::Idle)),
                session::Action::Stop => self.confirm = Some(End::Session),
                _ => return,
            }
            ui.ctx().request_repaint();
            return;
        }
        if self.running() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(tr!("Starting terminal…", "正在启动终端…"));
                if kit::action(ui, icons::X, tr!("Cancel launch", "取消启动")).clicked() && shell::shortcuts_allowed(ui) {
                    self.stop(End::Session);
                    ui.ctx().request_repaint();
                }
            });
            return;
        }
        let folders = checkouts(cx, prefs);
        if !folders.contains(&self.folder.as_path()) && (!folders.is_empty() || !self.folder.as_os_str().is_empty()) {
            self.folder = folders.first().map_or_else(PathBuf::new, |path| path.to_path_buf());
            self.transition(Ok(State::Idle));
        }
        let available = self.profile.check(cx);
        let refreshing = matches!(self.profile, Profile::Harness(_)) && cx.agents.busy();
        if available.is_err() && !matches!(self.state, State::Idle) {
            self.transition(Ok(State::Idle));
        }
        let ready = !refreshing && matches!(self.state, State::Ready(_));
        let size = Grid::initial_size(ui);
        let mut manage = false;
        ScrollArea::vertical().id_salt("terminal-launch").min_scrolled_height(0.).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            let controls = |ui: &mut Ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                profiles::picker(ui, cx, &self.profile)
            };
            let launch = |ui: &mut Ui| {
                let start = ui.add_enabled_ui(ready, |ui| {
                    kit::primary(ui, icons::PLAY, tr!("Start terminal", "启动终端"))
                }).inner;
                start.clicked() && ui.clip_rect().contains_rect(start.rect) && shell::shortcuts_allowed(ui)
            };
            let (choice, start) = if ui.available_width() >= 600. {
                ui.horizontal(|ui| {
                    let choice = controls(ui);
                    let start = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), launch).inner;
                    (choice, start)
                }).inner
            } else {
                (ui.horizontal_wrapped(controls).inner, launch(ui))
            };
            if let Some(action) = choice {
                match action {
                    profiles::Pick::Select(profile) => {
                        self.profile = profile;
                        self.transition(Ok(State::Idle));
                    }
                    profiles::Pick::Manage => manage = true,
                }
                ui.ctx().request_repaint();
                return;
            }
            if folders.is_empty() {
                ui.label(tr!("Set and save a project folder in Overview, or link a checkout in Code.", "请在课题概览中设置并保存目录，或在工程中关联代码目录。"));
                return;
            }
            let mut selected = self.folder.as_path();
            ui.horizontal(|ui| {
                ui.weak(tr!("Working folder", "工作目录"));
                if folders.len() == 1 {
                    ui.add(Label::new(self.folder.to_string_lossy().as_ref()).wrap().selectable(true));
                } else {
                    kit::combo("terminal-folder").width(ui.available_width()).wrap()
                        .selected_text(self.folder.to_string_lossy().as_ref()).show_ui(ui, |ui| {
                            for &folder in &folders {
                                ui.selectable_value(&mut selected, folder, folder.to_string_lossy().as_ref());
                            }
                        }).response.accessible_name(tr!("Working folder", "工作目录"));
                }
            });
            if selected != self.folder {
                self.folder = selected.to_owned();
                self.transition(Ok(State::Idle));
            }
            if let Err(error) = available.as_ref() {
                ui.colored_label(ui.visuals().warn_fg_color, error.to_string());
                if let Some(receipt) = &self.error { ui.label(receipt); }
                return;
            }
            if refreshing {
                ui.horizontal(|ui| { ui.spinner(); ui.label(tr!("Refreshing Harnesses…", "正在刷新 Harness…")); });
                return;
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Check again", "重新核对")).clicked() { self.error = None; }
                return;
            }
            if matches!(self.state, State::Idle) {
                self.transition(launch::prepare(cx, prefs, &self.folder, &self.profile, ui.ctx()));
                ui.ctx().request_repaint();
            }
            let State::Ready(plan) = &self.state else {
                ui.horizontal(|ui| { ui.spinner(); ui.label(tr!("Checking program and folder…", "正在核对程序和目录…")); });
                return;
            };
            profiles::preview(ui, plan, &mut self.show_environment);
            if start && let State::Ready(plan) = std::mem::take(&mut self.state) {
                self.transition(launch::start(cx, prefs, &self.folder, &self.profile, *plan, size, ui.ctx()));
                ui.ctx().request_repaint();
            }
        });
        if manage {
            cx.emit(Intent::ManageHarnesses);
        }
    }
}
