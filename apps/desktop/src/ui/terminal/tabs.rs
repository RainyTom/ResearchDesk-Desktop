//! A close request owns its tab until the worker or process tree acknowledges it.
use super::{Context, Desk, DeskError, End, Installation, Profile, Project, ProjectId, ScrollArea, Sides, State, Tab, Ui, WorkspaceId, icons, kit, shell, tr};
use egui::{Key, Modifiers, RichText};
use rd_core::Result;

const LIMIT: usize = 6;

pub(crate) struct Dock {
    owner: Option<(WorkspaceId, ProjectId)>,
    pub(super) tabs: Vec<Tab>,
    active: usize,
    rebinding: bool,
    stopping_all: bool,
    reveal: bool,
    focus_tab: bool,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            owner: None,
            tabs: vec![Tab::new(Profile::default())],
            active: 0,
            rebinding: false,
            stopping_all: false,
            reveal: true,
            focus_tab: false,
        }
    }
}

fn limit_message() -> &'static str {
    tr!("Six terminal tabs are open. Close a tab first.", "已打开 6 个终端标签，请先关闭一个。")
}

fn tab_caption(ui: &Ui, number: usize, profile: &str, folder: Option<&str>, status: &str, max_width: f32) -> String {
    let mut caption = format!("{number}  {profile}");
    let prefix = caption.len();
    if let Some(folder) = folder {
        caption.push_str(" · ");
        caption.push_str(folder);
    }
    caption.push_str(" · ");
    caption.push_str(status);
    if kit::text_width(ui, RichText::new(&caption)) > max_width {
        caption.truncate(prefix);
        if folder.is_some() {
            caption.push_str(" · ");
            caption.push_str(status);
            if kit::text_width(ui, RichText::new(&caption)) > max_width {
                caption.truncate(prefix);
            }
        }
    }
    caption
}

pub(super) fn stopping(ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(tr!("Stopping terminal and child processes…", "正在结束终端及其子进程…"));
    });
}

impl Dock {
    pub(super) fn current(&self) -> &Tab { &self.tabs[self.active] }
    pub(super) fn current_mut(&mut self) -> &mut Tab { &mut self.tabs[self.active] }

    /// Include launches whose process handle is still on a worker, even while cancelling.
    pub(crate) fn running(&self) -> bool { self.tabs.iter().any(Tab::running) }

    /// Request shutdown of all sessions. The host must keep ticking until `running` is false.
    pub(crate) fn stop(&mut self) {
        self.stopping_all = self.running();
        for tab in &mut self.tabs { tab.stop(End::Session); }
    }

    pub(crate) fn focused(&self, ctx: &Context) -> bool {
        let tab = self.current();
        tab.stopping.is_none() && tab.confirm.is_none()
            && matches!(&tab.state, State::Session(session) if session.focused(ctx))
    }

    /// Discard transient input and disclosure state, not the process or its scrollback.
    pub(crate) fn blur(&mut self, ctx: &Context) {
        self.focus_tab = false;
        self.current_mut().blur(ctx);
    }

    fn bind(&mut self, ctx: &Context, cx: &Desk) {
        let owner = cx.has_project().then_some((cx.workspace_id, cx.project_id));
        if self.owner != owner && !self.rebinding {
            self.blur(ctx);
            self.stop();
            self.rebinding = true;
        }
        if self.rebinding && !self.running() {
            *self = Self { owner, ..Self::default() };
        }
    }

    /// Drain every pipe even when another tab is selected or the panel is hidden.
    pub(crate) fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        self.bind(ctx, cx);
        if self.stopping_all || !ctx.input(|i| i.focused) { self.blur(ctx); }
        for tab in &mut self.tabs { tab.tick(ctx, cx); }
        if self.stopping_all && !self.running() {
            self.stopping_all = false;
            self.bind(ctx, cx);
        }
        for index in (0..self.tabs.len()).rev() {
            let tab = &self.tabs[index];
            if tab.stopping == Some(End::Close) && !tab.running() { self.remove(index); }
        }
    }

    /// Open a fresh setup. Preparing a preview never approves a launch.
    pub(crate) fn new_tab(&mut self, ctx: &Context, cx: &Desk) -> Result<()> {
        self.open(ctx, cx, Profile::default(), false)
    }

    /// Preselect a reviewed Harness from Settings, preserving existing sessions and output.
    pub(crate) fn choose_harness(&mut self, ctx: &Context, cx: &Desk, item: Installation) -> Result<()> {
        let profile = Profile::local(item);
        profile.check(cx)?;
        self.open(ctx, cx, profile, true)
    }

    fn open(&mut self, ctx: &Context, cx: &Desk, profile: Profile, reuse_setup: bool) -> Result<()> {
        self.bind(ctx, cx);
        if !cx.has_project() {
            return Err(DeskError::Denied(tr!("Open a project first.", "请先打开课题。").into()));
        }
        if self.stopping_all {
            return Err(DeskError::Denied(tr!("Wait for the terminals to stop.", "请等待终端退出。").into()));
        }
        let replace = reuse_setup && self.tabs.len() == 1 && !self.running()
            && !matches!(self.current().state, State::Session(_));
        if self.tabs.len() == LIMIT { return Err(DeskError::Denied(limit_message().into())); }
        self.blur(ctx);
        if replace {
            let folder = std::mem::take(&mut self.current_mut().folder);
            self.tabs[0] = Tab { folder, ..Tab::new(profile) };
        } else {
            self.active = self.tabs.len();
            self.tabs.push(Tab::new(profile));
        }
        self.focus_tab = true;
        self.reveal = true;
        ctx.request_repaint();
        Ok(())
    }

    pub(super) fn select(&mut self, ctx: &Context, index: usize) {
        self.blur(ctx);
        self.active = index;
        self.reveal = true;
        ctx.request_repaint();
    }

    pub(super) fn request_close(&mut self, ctx: &Context) {
        if self.current().stopping.is_some() { return; }
        self.blur(ctx);
        if self.current().running() {
            self.current_mut().confirm = Some(End::Close);
        } else {
            self.remove(self.active);
        }
        ctx.request_repaint();
    }

    fn remove(&mut self, index: usize) {
        self.tabs.remove(index);
        if self.tabs.is_empty() { self.tabs.push(Tab::new(Profile::default())); }
        if index < self.active || self.active == self.tabs.len() { self.active -= 1; }
        self.reveal = true;
    }

    /// Return true to collapse the panel without terminating active sessions.
    pub(crate) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project) -> bool {
        self.bind(ui.ctx(), cx);
        if self.stopping_all { stopping(ui); return false; }
        // A disabled host must not even construct a ComboBox popup on a foreground layer.
        if !ui.is_enabled() || !ui.memory(|m| m.is_above_modal_layer(ui.layer_id())) || !ui.input(|i| i.focused) {
            self.blur(ui.ctx());
            ui.weak(tr!("Terminal input paused", "终端输入已暂停"));
            return false;
        }
        let can_close = self.current().stopping.is_none();
        let can_add = self.tabs.len() < LIMIT && cx.has_project();
        let (selection, command) = Sides::new().shrink_left().show(ui, |ui| self.strip(ui), |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            if kit::tool(ui, icons::CARET_DOWN, tr!("Hide terminal", "收起终端")).clicked() { return Some(Command::Hide); }
            let close = ui.add_enabled_ui(can_close, |ui| {
                kit::tool(ui, icons::X, tr!("Close active terminal tab", "关闭当前终端标签"))
            }).inner;
            if close.clicked() { return Some(Command::Close); }
            let label = tr!("New terminal tab", "新建终端标签");
            let add = ui.add_enabled_ui(can_add, |ui| {
                kit::action(ui, icons::PLUS, tr!("New", "新建"))
                    .accessible_name(label)
                    .on_hover_text(shell::Shortcut::NewTerminal.tip(ui, label))
            }).inner;
            if add.on_disabled_hover_text(limit_message()).clicked() { return Some(Command::New); }
            None
        });
        if shell::shortcuts_allowed(ui) && let Some(action) = command.or(selection) {
            match action {
                Command::Hide => { self.blur(ui.ctx()); return true; }
                Command::New => if let Err(e) = self.new_tab(ui.ctx(), cx) { cx.status(e.to_string()); },
                Command::Close => self.request_close(ui.ctx()),
                Command::Select(index, focus) => {
                    self.select(ui.ctx(), index);
                    self.focus_tab = focus;
                }
            }
            return false;
        }
        if self.owner.is_none() {
            ui.label(tr!("Open a project to use its terminal.", "请先打开课题，再使用课题终端。"));
            return false;
        }
        let tab = self.current_mut();
        ui.push_id(tab.id, |ui| tab.show(ui, cx, prefs));
        false
    }

    fn strip(&mut self, ui: &mut Ui) -> Option<Command> {
        let reveal = std::mem::take(&mut self.reveal);
        let focus = std::mem::take(&mut self.focus_tab) && shell::shortcuts_allowed(ui);
        let mut keyboard = self.focused(ui.ctx());
        let mut command = None;
        let width = ui.available_width();
        let slot = (width / self.tabs.len() as f32).max(158.).min(width);
        let caption_width = slot - 2. * ui.spacing().button_padding.x - 4.;
        ScrollArea::horizontal().id_salt("terminal-tabs").min_scrolled_width(0.)
            .max_width(ui.available_width()).auto_shrink([true, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    for (index, tab) in self.tabs.iter().enumerate() {
                        let selected = index == self.active;
                        let profile = tab.profile.name();
                        let folder = tab.folder.file_name().map(|s| s.to_string_lossy());
                        let status = tab.status();
                        let caption = tab_caption(ui, index + 1, profile, folder.as_deref(), status, caption_width);
                        let button = ui.push_id(tab.id, |ui| {
                            ui.add(egui::Button::selectable(selected, caption).min_size(egui::vec2(0., 28.)))
                                .accessible_name(format!("{}  {profile} · {status}", index + 1))
                        }).inner;
                        if selected && focus { button.request_focus(); }
                        if (selected && reveal) || button.gained_focus() { ui.scroll_to_rect(button.rect, None); }
                        keyboard |= button.has_focus();
                        if button.clicked() { command = Some(Command::Select(index, button.has_focus())); }
                        button.on_hover_ui(|ui| {
                            ui.strong(format!("{profile} · {status}"));
                            if !tab.folder.as_os_str().is_empty() { ui.label(tab.folder.to_string_lossy().as_ref()); }
                            ui.weak(tr!("Ctrl+PageUp / PageDown · Switch terminal tabs", "Ctrl+PageUp / PageDown · 切换终端标签"));
                        });
                    }
                });
            });
        if self.tabs.len() > 1 && keyboard && shell::shortcuts_allowed(ui) && !shell::ime_busy(ui) {
            let count = self.tabs.len();
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::CTRL, Key::PageDown) {
                    command = Some(Command::Select((self.active + 1) % count, true));
                } else if i.consume_key(Modifiers::CTRL, Key::PageUp) {
                    command = Some(Command::Select((self.active + count - 1) % count, true));
                }
            });
        }
        command
    }
}

enum Command { New, Close, Hide, Select(usize, bool) }

impl Tab {
    fn status(&self) -> &'static str {
        if self.stopping.is_some() { return tr!("Stopping", "正在停止"); }
        match &self.state {
            State::Session(s) if s.live() => tr!("Running", "运行中"),
            State::Session(_) => tr!("Exited", "已退出"),
            State::Working(job) if job.starting() => tr!("Starting", "正在启动"),
            State::Idle if self.error.is_some() => tr!("Check failed", "核对失败"),
            _ => tr!("Setup", "待启动"),
        }
    }
}
