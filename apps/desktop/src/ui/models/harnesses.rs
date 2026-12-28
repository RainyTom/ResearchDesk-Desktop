//! Local agents and their opt-in model catalogs. Console launches still require review.
use super::pages::directory;
use crate::{
    desk::{Desk, Intent},
    flow::agents::{Catalog, Choice},
    ui::{brand, kit::{self, icons}},
};
use egui::{Label, RichText, Ui};
use rd_core::{tr, trf};
use rd_platform::agents::{Harness, Installation, Protocol};

#[derive(Default)]
pub(super) struct Browser {
    details: Option<Harness>,
    folded: std::collections::BTreeSet<Harness>,
}

enum Action {
    Agent(Harness, bool),
    Model(Harness, String, bool),
    Console(Harness),
    Embedded(Harness),
    Read(Installation),
    Default(Choice),
}

impl super::Panel {
    pub(super) fn harnesses(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::emphasis(tr!("Detected tools", "已检测的工具"), 16.));
            if cx.agents.busy() { ui.spinner(); }
            if ui.add_enabled_ui(cx.has_project(), |ui| {
                kit::action(ui, icons::CHAT, tr!("Project chat", "课题对话"))
            }).inner.on_disabled_hover_text(tr!("Select a project first", "请先选择课题")).clicked() {
                cx.emit(Intent::OpenAgentChat);
            }
        });
        if let Some(error) = cx.agents.error() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        kit::muted(ui, tr!(
            "Enable a tool to read its local model list, then enable the models you want. This does not start a session.",
            "启用工具后读取本机模型列表，再勾选可用模型。此操作不会启动会话。"
        ));
        ui.add_space(5.);
        let catalog = &cx.agents;
        let suggest = !catalog.requested() && cx.engine.as_ref().is_some_and(|engine| {
            !engine.registry().assignments().has_assignment(rd_core::Purpose::Research)
        });
        ui.add_enabled_ui(!catalog.busy(), |ui| {
            for item in catalog.installations() {
                ui.push_id(item.kind, |ui| {
                    self.harness_browser.agent(ui, catalog, item, cx.has_project(), suggest, &mut action);
                });
            }
        });
        if !catalog.busy() {
            let mut heading = false;
            for kind in Harness::ALL {
                if catalog.installations().iter().any(|i| i.kind == kind) { continue; }
                if !heading {
                    ui.separator();
                    kit::section(ui, tr!("Not detected", "未检测到"));
                    heading = true;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled(false, egui::Checkbox::new(&mut false, (directory::logo(kind.name()), kind.name())))
                        .accessible_name(kind.name());
                    if !Protocol::supports(kind) {
                        kit::muted(ui, tr!("Console only", "仅终端"));
                    }
                });
            }
        }
        let outcome = match action {
            Some(Action::Agent(kind, enabled)) => cx.agents.set_agent(kind, enabled, &cx.store),
            Some(Action::Model(kind, id, on)) => cx.agents.set_model(kind, &id, on, &cx.store),
            Some(Action::Read(item)) => cx.agents.allow_inventory(&item, &cx.store),
            Some(Action::Default(choice)) => cx.agents.choose(Some(choice), &cx.store),
            Some(Action::Embedded(kind)) => {
                if let Some(item) = cx.agents.installations().iter().find(|item| item.kind == kind && cx.agents.enabled(item)) {
                    cx.emit(Intent::ProjectTerminal(Box::new(item.clone())));
                }
                return;
            }
            Some(Action::Console(kind)) => {
                if let Some(item) = cx.agents.installations().iter().find(|i| i.kind == kind)
                    && cx.agents.enabled(item)
                {
                    let choice = Choice { installation: item.clone(), model: String::new() };
                    cx.emit(Intent::OpenHarness { choice });
                }
                return;
            }
            None => return,
        };
        match outcome {
            Ok(()) => {
                self.notice.clear();
                ui.ctx().request_repaint();
            }
            Err(error) => self.tell(error.to_string(), true),
        }
    }
}

impl Browser {
    fn agent(&mut self, ui: &mut Ui, catalog: &Catalog, item: &Installation, project: bool, suggest: bool, action: &mut Option<Action>) {
        let kind = item.kind;
        let enabled = catalog.enabled(item);
        let supported = Protocol::supports(kind);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let mut on = enabled;
            ui.set_min_height(34.);
            if ui.checkbox(&mut on, (directory::logo(kind.name()), kit::emphasis(kind.name(), 14.)))
                .accessible_name(kind.name())
                .on_hover_text(tr!("Allow local catalog updates. Select models separately; no session starts here.", "允许更新本机模型目录。模型需另行选择，不在这里启动会话。"))
                .changed()
            {
                if on { self.folded.remove(&kind); }
                *action = Some(Action::Agent(kind, on));
            }
            if kind == Harness::Omp && enabled && suggest
                && item.models.iter().any(|m| m == crate::flow::agents::MUSE)
            {
                kit::muted(ui, tr!("Suggested · MUSE Ember 1.1", "推荐 · MUSE Ember 1.1"));
            }
            if !supported {
                kit::muted(ui, tr!("Console only", "仅终端"));
            } else if enabled && !catalog.busy() && !item.models.is_empty() {
                let folded = self.folded.contains(&kind);
                let caret = if folded { icons::CARET_RIGHT } else { icons::CARET_DOWN };
                let label = trf!("Models · {}", "模型 · {}", item.models.len());
                if kit::action(ui, caret, &label).accessible_name(format!("{} · {label}", kind.name())).clicked() {
                    if folded { self.folded.remove(&kind); } else { self.folded.insert(kind); }
                }
            }
            if enabled {
                if project && kind != Harness::Dsh {
                    let label = tr!("Project terminal", "课题终端");
                    if kit::action(ui, icons::TERMINAL, label)
                        .accessible_name(format!("{} · {label}", kind.name()))
                        .on_hover_text(tr!("Choose the working folder and review before starting.", "选择工作目录并核对后再启动。"))
                        .clicked()
                    {
                        *action = Some(Action::Embedded(kind));
                    }
                }
                let label = if kind == Harness::Dsh {
                    tr!("Open web UI…", "打开网页界面…")
                } else {
                    tr!("Separate console", "独立终端")
                };
                if kit::action(ui, icons::TERMINAL, label)
                    .accessible_name(format!("{} {label}", kind.name()))
                    .on_hover_text(tr!("Review a separate launch without project material", "单独审核启动，不传入课题材料"))
                    .clicked()
                {
                    *action = Some(Action::Console(kind));
                }
            }
            let open = self.details == Some(kind);
            let details = |ui: &mut Ui| {
                let label = tr!("Details", "详情");
                let icon = if open { icons::CARET_UP } else { icons::CARET_DOWN };
                kit::action(ui, icon, label).accessible_name(format!("{} · {label}", kind.name())).clicked()
            };
            let clicked = if ui.available_width() >= 100. {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), details).inner
            } else {
                details(ui)
            };
            if clicked { self.details = (!open).then_some(kind); }
        });
        if self.details == Some(kind) {
            ui.indent("details", |ui| {
                kit::muted(ui, Protocol::reason(kind));
                for path in std::iter::once(&item.program.exe).chain(&item.program.script) {
                    ui.add(Label::new(RichText::new(path.to_string_lossy()).small().weak()).wrap());
                }
                if !enabled {
                    if supported {
                        kit::muted(ui, tr!(
                            "Read this tool’s local catalog once without enabling it, running it or sending any text.",
                            "仅读取一次此工具的本机模型目录，不启用或运行工具，也不发送内容。"
                        ));
                        if kit::action(ui, icons::MAGNIFYING_GLASS, tr!("Read model list once", "读取一次模型列表")).clicked() {
                            *action = Some(Action::Read(Choice::new(item, "").installation));
                        }
                        if !item.models.is_empty() {
                            directory::models(ui, &item.models, |ui, _, model| {
                                brand::mark(ui, model, 18.);
                                ui.add(Label::new(model).truncate()).on_hover_text(model);
                            });
                        }
                    }
                    return;
                }
                if let Some(path) = &item.config {
                    kit::muted(ui, &path.display().to_string());
                }
                if !item.environment.is_empty() {
                    kit::muted(ui, &item.environment.join("  ·  "));
                }
                if !supported && let Some(id) = &item.default_model {
                    ui.horizontal_wrapped(|ui| {
                        brand::mark(ui, id, 18.);
                        kit::muted(ui, &trf!("Local setting: {id}", "本机设置：{id}"));
                    });
                }
            });
        }
        if !enabled || !supported || (catalog.busy() && item.models.is_empty()) { return; }

        ui.indent("models", |ui| {
            if item.models.is_empty() || catalog.model_enabled(item, "") {
                let mut delegated = catalog.model_enabled(item, "");
                let label = tr!("Let the CLI choose the model", "由命令行工具选择模型");
                if ui.checkbox(&mut delegated, (directory::logo(kind.name()), label)).accessible_name(label)
                    .on_hover_text(tr!("The CLI decides which model to use at run time.", "实际模型由工具在运行时选择。"))
                    .changed()
                {
                    *action = Some(Action::Model(kind, String::new(), delegated));
                }
            }
            if item.models.is_empty() || self.folded.contains(&kind) { return; }
            directory::models(ui, &item.models, |ui, row, model| {
                let active = catalog.selected().is_some_and(|choice| {
                    choice.installation.kind == kind && choice.model == model
                });
                let source = catalog.model_source(kind, row);
                let configured = item.default_model.as_deref() == Some(model);
                let hint = if active {
                    tr!("Default", "默认")
                } else if configured {
                    tr!("Configured", "已配置")
                } else {
                    match (kind, source) {
                        (Harness::OpenCode, Some("model.json")) => tr!("Recent / favorite", "最近使用或收藏"),
                        (Harness::OpenCode, Some("models.json")) | (_, Some("models-catalog.bin")) => "models.dev",
                        (_, Some("models-store.json" | "models_cache.json")) => tr!("Cached", "本机缓存"),
                        _ => tr!("Settings", "本机配置"),
                    }
                };
                let width = ui.available_width();
                let mut on = catalog.model_enabled(item, model);
                let can_activate = on && !active;
                let show_hint = width >= 390. || ((active || configured) && width >= 210.);
                let title = model.split_once('/').map_or(model, |(_, name)| name);
                let label = if active { kit::emphasis(title, 14.) } else { RichText::new(title) };
                let check = ui.scope(|ui| {
                    if can_activate {
                        ui.set_width((width - 124.).max(30.));
                    } else if show_hint {
                        ui.set_width(width - if active || configured { 90. } else { 128. });
                    }
                    ui.checkbox(&mut on, (directory::logo(model), label))
                        .accessible_name(format!("{} · {model}", kind.name()))
                        .on_hover_ui(|ui| {
                            ui.label(model);
                            kit::muted(ui, hint);
                            if let Some(source) = source {
                                kit::muted(ui, &trf!("Source: {source}", "来源：{source}"));
                            }
                        })
                });
                if check.inner.changed() {
                    *action = Some(Action::Model(kind, model.to_owned(), on));
                }
                if can_activate {
                    let use_model = tr!("Set default", "设为默认");
                    if kit::action(ui, icons::CHECK_CIRCLE, use_model)
                        .accessible_name(format!("{use_model} {} · {model}", kind.name())).clicked()
                    {
                        *action = Some(Action::Default(Choice::new(item, model)));
                    }
                } else if show_hint {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        kit::muted(ui, hint);
                    });
                }
            });
        });
    }
}
