use super::{Grid, icons, kit, shell};
use egui::{Context, Label, RichText, ScrollArea, Ui, ViewportCommand};
use rd_core::{tr, trf};
use rd_platform::terminal::{Output, Terminal};
use std::path::Path;

#[cfg(test)]
mod tests;

pub(super) struct Session {
    terminal: Option<Terminal>,
    size: (u16, u16),
    grid: Grid,
    notice: Option<String>,
}

#[derive(Default, PartialEq)]
pub(super) enum Action {
    #[default]
    None,
    Stop, Restart, Interrupt, Paste, Copy, Clear, Focus, Latest, Smaller, Larger, Reset,
}

impl Session {
    pub fn new(terminal: Terminal, size: (u16, u16)) -> Self {
        Self { terminal: Some(terminal), size, grid: Grid::new(size), notice: None }
    }

    pub fn live(&self) -> bool { self.terminal.is_some() }

    pub fn stop(&mut self) {
        if let Some(terminal) = &self.terminal { terminal.stop(); }
    }

    pub fn accepts_input(&self) -> bool { self.live() && self.grid.review.is_none() }

    pub fn focused(&self, ctx: &Context) -> bool {
        self.accepts_input() && self.grid.focused(ctx)
    }

    pub fn blur(&mut self, ctx: &Context) {
        self.grid.blur(ctx);
        self.grid.clear_selection();
        self.grid.review = None;
        self.grid.warning = None;
    }

    fn ended(&mut self, ctx: &Context, status: String) {
        self.terminal = None;
        self.blur(ctx);
        self.notice = Some(status);
    }

    pub fn drain(&mut self, ctx: &Context) {
        let Some(terminal) = self.terminal.as_mut() else { return };
        let mut remaining = 128_usize * 1024;
        while let Some(event) = terminal.try_recv() {
            match event {
                Output::Data(chunk) => {
                    self.grid.parser.process(&chunk);
                    remaining = remaining.saturating_sub(chunk.len());
                    if remaining == 0 { ctx.request_repaint(); break; }
                }
                Output::Exited(code) => {
                    self.ended(ctx, trf!("Exited with code {code}", "已退出，退出码 {code}"));
                    break;
                }
                Output::Failed(message) => { self.ended(ctx, message); break; }
            }
        }
    }

    fn controls(&self, ui: &mut Ui) -> Action {
        ui.spacing_mut().item_spacing.x = 4.;
        if self.accepts_input() {
            let mode = if self.focused(ui.ctx()) { tr!("Typing", "输入中") } else { tr!("Click to type", "点击输入") };
            if kit::action(ui, icons::KEYBOARD, mode)
                .on_hover_text(tr!("Click here or the screen to type · Ctrl+Shift+Tab to leave", "点此处或终端屏幕开始输入 · Ctrl+Shift+Tab 移出焦点")).clicked()
            {
                return Action::Focus;
            }
            if ui.add(egui::Button::new(tr!("Interrupt", "中断")).frame_when_inactive(false))
                .on_hover_text(tr!("Ctrl+C without a selection", "无选区时按 Ctrl+C")).clicked() {
                return Action::Interrupt;
            }
            ui.separator();
            if ui.add(egui::Button::new(tr!("Paste", "粘贴")).frame_when_inactive(false))
                .on_hover_text("Ctrl+V").clicked() { return Action::Paste; }
        } else if self.live() {
            return Action::None;
        }
        let copy = if self.grid.selected() {
            tr!("Copy selection · Ctrl+C", "复制选区 · Ctrl+C")
        } else {
            tr!("Copy screen · Drag to select", "复制屏幕内容 · 拖动可选中部分文字")
        };
        if ui.add(egui::Button::new(tr!("Copy", "复制")).frame_when_inactive(false))
            .accessible_name(copy).on_hover_text(copy).clicked() { return Action::Copy; }
        if ui.add(egui::Button::new(tr!("Clear screen", "清屏")).frame_when_inactive(false))
            .on_hover_text(tr!("Erase the visible screen only. No command is sent.", "只清除当前屏幕内容，不发送命令。")).clicked()
        {
            return Action::Clear;
        }
        ui.separator();
        if kit::tool(ui, icons::MINUS, tr!("Smaller text · Ctrl+−", "缩小字号 · Ctrl+−")).clicked() { return Action::Smaller; }
        let size = (egui::TextStyle::Monospace.resolve(ui.style()).size + f32::from(self.grid.zoom)).clamp(10., 36.);
        if ui.add(egui::Button::new(format!("{size} pt")).frame_when_inactive(false))
            .on_hover_text(tr!("Reset text size · Ctrl+0", "重置字号 · Ctrl+0")).clicked() {
            return Action::Reset;
        }
        if kit::tool(ui, icons::PLUS, tr!("Larger text · Ctrl++", "增大字号 · Ctrl++")).clicked() { return Action::Larger; }
        ui.separator();
        if kit::action(ui, icons::ARROW_DOWN, tr!("Latest", "最新输出"))
            .on_hover_text(tr!("Follow latest output · Shift+End", "跟随最新输出 · Shift+End")).clicked() {
            return Action::Latest;
        }
        Action::None
    }

    fn toolbar(&self, ui: &mut Ui, folder: &Path) -> Action {
        let title = &self.grid.parser.callbacks().0;
        let (action, session) = egui::Sides::new().shrink_left().show(ui, |ui| {
            ScrollArea::horizontal().id_salt(("terminal-controls", self.grid.id))
                .min_scrolled_width(0.).max_width(ui.available_width()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let action = self.controls(ui);
                        let offset = self.grid.parser.screen().scrollback();
                        if self.grid.selected() {
                            ui.weak(tr!("Selected · Esc to clear", "已选中 · Esc 取消"));
                        } else if offset > 0 {
                            ui.weak(trf!("{offset} lines up", "上移 {offset} 行"));
                        }
                        let folder_label = ui.weak(folder.to_string_lossy().as_ref());
                        if !title.is_empty() {
                            folder_label.on_hover_text(trf!("Terminal title: {title}", "终端标题：{title}"));
                        }
                        action
                    }).inner
                }).inner
        }, |ui| {
            if self.accepts_input() {
                if kit::action(ui, icons::STOP, tr!("End session…", "结束会话…")).clicked() {
                    return Some(Action::Stop);
                }
            } else if !self.live() && kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Restart…", "重新启动…")).clicked() {
                return Some(Action::Restart);
            }
            None
        });
        session.unwrap_or(action)
    }

    fn send(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() && let Some(terminal) = &self.terminal {
            self.grid.latest();
            self.notice = terminal.write(bytes).err().map(|e| e.to_string());
        }
    }

    fn review_paste(&mut self, ui: &mut Ui) {
        self.grid.blur(ui.ctx());
        let Some(text) = &self.grid.review else { return };
        let lines = text.bytes().filter(|&b| b == b'\n').count();
        ui.label(trf!("This paste includes {lines} line breaks and may run commands immediately.", "粘贴内容含 {lines} 个换行符，可能立即执行命令。"));
        let mut approve = false;
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            cancel = ui.button(tr!("Cancel", "取消")).clicked();
            approve = ui.button(tr!("Paste these lines", "确认粘贴这些行")).clicked();
        });
        ScrollArea::vertical().id_salt(("terminal-review", self.grid.id)).show(ui, |ui| {
            ui.add(Label::new(RichText::new(text.replace('\n', " ↵\n")).monospace()).wrap());
        });
        if cancel && shell::shortcuts_allowed(ui) {
            self.grid.review = None;
            self.grid.focus(ui.ctx());
        } else if approve && shell::shortcuts_allowed(ui) {
            let bytes = self.grid.approve_paste();
            self.send(bytes);
            self.grid.focus(ui.ctx());
        }
    }

    pub fn show(&mut self, ui: &mut Ui, folder: &Path) -> Action {
        let action = self.toolbar(ui, folder);
        let allowed = shell::shortcuts_allowed(ui);
        if allowed {
            match action {
                Action::Restart | Action::Stop => {
                    self.blur(ui.ctx());
                    return action;
                }
                Action::Interrupt => self.send(vec![3]),
                Action::Paste => ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste),
                Action::Copy => ui.ctx().copy_text(self.grid.copy_text()),
                Action::Clear => self.grid.clear_screen(),
                Action::Latest => self.grid.latest(),
                Action::Smaller => self.grid.zoom_by(-1),
                Action::Larger => self.grid.zoom_by(1),
                Action::Reset => self.grid.zoom = 0,
                Action::Focus | Action::None => {}
            }
        }
        if self.grid.review.is_some() {
            self.review_paste(ui);
            return Action::None;
        }
        if let Some(message) = self.grid.warning.or(self.notice.as_deref()) {
            let dismiss = ui.horizontal(|ui| {
                let dismiss = self.live() && kit::tool(ui, icons::X, tr!("Dismiss", "关闭提示")).clicked();
                ui.add(Label::new(message).truncate()).on_hover_text(message);
                dismiss
            }).inner;
            if dismiss {
                self.grid.warning = None;
                self.notice = None;
            }
        }
        let active = self.accepts_input();
        let bytes = self.grid.show(ui, active);
        if self.grid.review.is_some() { ui.ctx().request_repaint(); }
        let size = self.grid.parser.screen().size();
        if let Some(terminal) = &self.terminal && size != self.size {
            match terminal.resize(size.0, size.1) {
                Ok(()) => self.size = size,
                Err(e) => self.notice = Some(e.to_string()),
            }
        }
        self.send(bytes);
        if matches!(action, Action::Focus | Action::Paste) && allowed && active { self.grid.focus(ui.ctx()); }
        Action::None
    }
}
