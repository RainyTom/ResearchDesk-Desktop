use super::*;
use egui::{Key, Modifiers, TextEdit};

#[derive(Default)]
pub(super) struct Saved {
    pub(super) open: bool,
    pub(super) name: String,
    rows: Vec<Preset>,
    confirm: Option<Action>,
    focus: Option<usize>,
}

enum Action {
    Apply(Preset),
    Remove(Preset),
}

fn scan_label(preset: &Preset) -> Option<&'static str> {
    match preset.scans() {
        (true, true) => Some(tr!("Personal and project definitions", "个人与本课题定义")),
        (true, false) => Some(tr!("Personal definitions", "个人定义")),
        (false, true) => Some(tr!("Project definitions", "本课题定义")),
        _ => None,
    }
}

impl Saved {
    pub(super) fn list(&mut self, rows: Vec<Preset>) {
        self.rows = rows;
        self.focus = (!self.rows.is_empty()).then_some(0);
    }

    pub(super) fn cancel(&mut self) {
        self.confirm = None;
        self.focus = None;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.cancel();
        self.rows.clear();
    }

    fn choices(&mut self, ui: &mut Ui, base: &[Recipe], room: f32) -> Option<Action> {
        let mut action = None;
        let mut next = None;
        let focus = self.focus.take();
        ScrollArea::vertical()
            .id_salt("method-presets")
            .auto_shrink([false, true])
            .max_height(room.clamp(80., 300.))
            .show(ui, |ui| {
                for (index, preset) in self.rows.iter().enumerate() {
                    ui.push_id(preset.name(), |ui| {
                        ui.horizontal(|ui| {
                            let remove = tr!("Remove", "删除");
                            let room = ui.available_width() - kit::text_width(ui, RichText::new(remove))
                                - ui.spacing().item_spacing.x - 2. * ui.spacing().button_padding.x - 4.;
                            let label = trf!("Apply · {}", "使用 · {}", preset.name());
                            let row = ui.add_sized([room.max(32.), 28.], Button::new(&label).truncate())
                                .accessible_name(&label).on_hover_text(&label);
                            if focus == Some(index) {
                                row.request_focus();
                                row.scroll_to_me(None);
                            }
                            if row.has_focus() {
                                ui.input_mut(|i| {
                                    if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                                        next = Some((index + 1) % self.rows.len());
                                    } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                                        next = Some((index + self.rows.len() - 1) % self.rows.len());
                                    }
                                });
                            }
                            if row.clicked() { action = Some(Action::Apply(preset.clone())); }
                            if ui.small_button(remove)
                                .accessible_name(trf!("Remove preset {}", "删除组合：{}", preset.name())).clicked() {
                                action = Some(Action::Remove(preset.clone()));
                            }
                        });
                        let summary = preset.summary(base);
                        ui.add(Label::new(RichText::new(&summary).weak().small()).truncate()).on_hover_text(summary);
                    });
                }
            });
        if next.is_some() {
            self.focus = next;
            ui.ctx().request_repaint();
        }
        action
    }
}

impl Picker {
    pub(super) fn open_presets(&mut self, ui: &Ui, cx: &Desk, project: bool) {
        self.cancel();
        self.saved.open = true;
        self.saved.rows.clear();
        let loader = Loader::capture(cx, project);
        self.start(ui, cx, move |_| loader?.presets().map(Loaded::Presets));
    }

    fn run_preset(&mut self, ui: &Ui, cx: &Desk, project: bool, action: Action, confirmed: bool) {
        let loader = Loader::capture(cx, project);
        self.start(ui, cx, move |cancelled| {
            let loader = loader?;
            match action {
                Action::Apply(preset) => loader.resolve_preset(&preset, confirmed, cancelled).map(Loaded::Applied),
                Action::Remove(preset) => {
                    loader.remove_preset(&preset, cancelled)?;
                    loader.presets().map(Loaded::Presets)
                }
            }
        });
    }

    pub(super) fn preset_page(&mut self, ui: &mut Ui, cx: &Desk, project: bool, room: f32) {
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button(tr!("Cancel", "取消")).clicked() { self.cancel(); }
            });
            return;
        }
        if let Some(confirm) = &self.saved.confirm {
            let button = match confirm {
                Action::Apply(preset) => {
                    ui.strong(trf!("Scan and apply “{}”?", "扫描并使用“{}”？", preset.name()));
                    let scope = scan_label(preset).expect("only file presets need scan consent");
                    ui.label(trf!(
                        "Scan: {scope}. Only matching definitions are loaded. No commands or uploads. If a file changed, your selection stays intact.",
                        "扫描范围：{scope}。只载入匹配的定义，不执行命令、不上传。文件变化时保留当前选择。"
                    ));
                    tr!("Scan and apply", "确认扫描并使用")
                }
                Action::Remove(preset) => {
                    ui.strong(trf!("Remove preset “{}”?", "删除组合“{}”？", preset.name()));
                    ui.label(tr!("The current selection and local files will not change.", "不影响当前选择，也不会删除本地文件。"));
                    tr!("Confirm removal", "确认删除")
                }
            };
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr!("Cancel", "取消")).clicked() {
                    self.cancel();
                } else if ui.button(button).clicked() && let Some(action) = self.saved.confirm.take() {
                    self.run_preset(ui, cx, project, action, true);
                }
            });
            return;
        }
        let top = ui.cursor().top();
        let has_agent = self.bundle.items().first().is_some_and(|r| r.kind == Kind::Agent);
        ui.horizontal_wrapped(|ui| {
            ui.strong(if project { tr!("Project presets", "本课题组合") } else { tr!("Library presets", "全库组合") });
            if !has_agent {
                ui.weak(tr!("Choose an Agent first to save a preset.", "先选一个 Agent，再保存组合。"));
            } else {
                ui.weak(tr!("Save the current selection. Never enabled automatically.", "保存当前选择，不会自动启用。"));
            }
        });
        let save = ui.horizontal(|ui| {
            let hint = tr!("Preset name", "组合名称");
            let width = (ui.available_width() - 70.).max(64.);
            ui.add(TextEdit::singleline(&mut self.saved.name).hint_text(hint).desired_width(width).char_limit(64))
                .accessible_name(hint);
            ui.add_enabled(has_agent && !self.saved.name.trim().is_empty(), Button::new(tr!("Save", "保存"))).clicked()
        }).inner;
        if save {
            let loader = Loader::capture(cx, project);
            let name = self.saved.name.clone();
            let bundle = self.bundle.clone();
            self.start(ui, cx, move |cancelled| {
                let loader = loader?;
                loader.save_preset(&name, &bundle, cancelled)?;
                loader.presets().map(Loaded::Saved)
            });
            return;
        }
        if self.saved.rows.is_empty() {
            if self.error.is_empty() { ui.weak(tr!("No saved presets yet.", "尚未保存组合。")); }
            return;
        }
        ui.separator();
        ui.weak(tr!("↑ ↓ to browse · Enter to apply", "↑ ↓ 切换组合 · Enter 使用"));
        let (_, base) = self.common.as_ref().unwrap();
        let available = room - (ui.cursor().top() - top) - if self.error.is_empty() { 32. } else { 86. };
        if let Some(action) = self.saved.choices(ui, base, available) {
            self.error.clear();
            if matches!(&action, Action::Apply(preset) if scan_label(preset).is_none()) {
                self.run_preset(ui, cx, project, action, false);
            } else {
                self.saved.confirm = Some(action);
            }
        }
    }
}
