//! A role changes the lens, not the model or its permissions. No file reads during paint.
mod presets;
#[cfg(test)]
mod tests;

use crate::{
    desk::Desk,
    flow::methods::{builtins, Bundle, Catalog, Loader, Preset, Recipe, MAX_SKILLS},
    ui::kit::{self, icons},
};
use egui::{Button, Label, Popup, PopupCloseBehavior, RichText, ScrollArea, Ui};
use rd_core::{tr, trf, DeskError, Language, ProjectId, Result, WorkspaceId};
use rd_platform::agents::recipes::Kind;
use tokio::sync::oneshot;

enum Loaded {
    Catalog(Loader, Catalog),
    Selected(Recipe),
    Presets(Vec<Preset>),
    Saved(Vec<Preset>),
    Applied(Bundle),
}

#[derive(Default)]
pub(crate) struct Picker {
    pub(crate) bundle: Bundle,
    owner: Option<(WorkspaceId, ProjectId, bool, Option<std::path::PathBuf>)>,
    saved: presets::Saved,
    local: Option<(Loader, Catalog)>,
    common: Option<(Language, Vec<Recipe>)>,
    pending: Option<oneshot::Receiver<Result<Loaded>>>,
    query: String,
    error: String,
    skills: bool,
    browsing: bool,
}

fn selection_caption(items: &[Recipe], room: f32, width: impl Fn(&str) -> f32) -> String {
    debug_assert!(!items.is_empty() && items.len() <= MAX_SKILLS + 1);
    let capacity =
        items.iter().map(|item| item.title.len()).sum::<usize>() + (items.len() - 1) * " · ".len();
    let mut buf = String::with_capacity(capacity);
    let mut ends = [0usize; MAX_SKILLS + 1];
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            buf.push_str(" · ");
        }
        buf.push_str(&item.title);
        ends[i] = buf.len();
    }
    if items.len() == 1 || width(&buf) <= room {
        return buf;
    }
    for shown in (1..items.len()).rev() {
        buf.truncate(ends[shown - 1]);
        buf.push_str(" +");
        buf.push(char::from(b'0' + (items.len() - shown) as u8));
        if shown == 1 || width(&buf) <= room {
            break;
        }
    }
    buf
}

fn method_row(ui: &mut Ui, title: &str, kind: Kind, selected: bool) -> bool {
    let icon = match kind {
        _ if selected => icons::CHECK,
        Kind::Agent => icons::ROBOT,
        Kind::Skill => icons::STACK,
    };
    kit::nav_row(ui, selected, icon, title, None)
        .on_hover_text(title)
        .clicked()
}

impl Picker {
    fn start(
        &mut self,
        ui: &Ui,
        cx: &Desk,
        work: impl FnOnce(&dyn Fn() -> bool) -> Result<Loaded> + Send + 'static,
    ) {
        let (tx, rx) = oneshot::channel();
        self.pending = Some(rx);
        self.error.clear();
        let ctx = ui.ctx().clone();
        cx.runtime.spawn_blocking(move || {
            if tx.is_closed() {
                return;
            }
            let result = work(&|| tx.is_closed());
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    /// Resolve only the active request; cancellation drops its receiver, even for queued results.
    fn receive(&mut self) -> Option<bool> {
        let rx = self.pending.as_mut()?;
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(oneshot::error::TryRecvError::Closed) => Err(DeskError::Cancelled),
        };
        self.pending = None;
        match result {
            Ok(Loaded::Catalog(loader, inventory)) => {
                self.local = Some((loader, inventory));
                self.query.clear();
            }
            Ok(Loaded::Selected(recipe)) => match self.bundle.choose(recipe) {
                Ok(()) => return Some(true),
                Err(e) => self.error = e.to_string(),
            },
            Ok(Loaded::Presets(rows)) => self.saved.list(rows),
            Ok(Loaded::Saved(rows)) => {
                self.saved.name.clear();
                self.saved.list(rows);
            }
            Ok(Loaded::Applied(bundle)) => {
                let changed = !self.bundle.same_methods(&bundle);
                self.bundle = bundle;
                return Some(changed);
            }
            Err(e) => self.error = e.to_string(),
        }
        None
    }

    fn trigger(&self, ui: &Ui, label: &str) -> Button<'static> {
        let items = self.bundle.items();
        let selected = !items.is_empty();
        let mark = kit::icon(icons::ROBOT).size(16.);
        let room = ui.available_width() - 16. - 5. - 2. * ui.spacing().button_padding.x;
        if room < 29. {
            return Button::selectable(selected, mark);
        }
        let width = |text: &str| kit::text_width(ui, RichText::new(text).size(13.));
        let text = if selected {
            let caption = selection_caption(items, room, width);
            if width(&caption) <= room {
                caption
            } else {
                items.len().to_string()
            }
        } else if width(label) <= room {
            label.to_owned()
        } else {
            return Button::selectable(false, mark);
        };
        Button::selectable(
            selected,
            (mark, kit::row_text(RichText::new(text).size(13.))),
        )
        .gap(5.)
        .truncate()
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, cx: &Desk, project: bool) -> bool {
        let mut changed = false;
        let folder = if project {
            cx.project_home.as_ref()
        } else {
            None
        };
        if self
            .owner
            .as_ref()
            .is_none_or(|(workspace, id, mode, old)| {
                *workspace != cx.workspace_id
                    || *id != cx.project_id
                    || *mode != project
                    || old.as_ref() != folder
            })
        {
            changed = self.bundle.active();
            *self = Self::default();
            self.owner = Some((cx.workspace_id, cx.project_id, project, folder.cloned()));
        }
        let label = tr!("Agents & skills", "Agent 与技能");
        let count = self.bundle.items().len();
        let button = self.trigger(ui, label);
        let response = ui
            .add(
                button
                    .frame_when_inactive(false)
                    .min_size(egui::vec2(30., 30.)),
            )
            .accessible_name(label)
            .on_hover_ui(|ui| {
                ui.strong(label);
                if count == 0 {
                    ui.label(tr!(
                        "Choose a role and optional methods for replies. No tools are enabled.",
                        "选择本次对话的研究角色和方法，不会启用工具。"
                    ));
                }
                for item in self.bundle.items() {
                    ui.label(item.title.as_ref());
                }
            });
        let popup = Popup::menu(&response)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if let Some(applied) = self.receive() {
                    changed |= applied;
                    ui.close();
                    return;
                }
                let top = ui.cursor().top();
                let viewport = ui.ctx().content_rect();
                let room = (response.rect.top() - viewport.top())
                    .max(viewport.bottom() - response.rect.bottom());
                ui.set_width((viewport.width() - 40.).clamp(190., 462.));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.spacing_mut().item_spacing.y = 5.;
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::emphasis(label, 16.));
                    if self.bundle.active() {
                        ui.weak(trf!("{count} selected", "已选 {count} 项"));
                        if ui.link(tr!("Clear all", "全部移除")).clicked() {
                            self.bundle = Bundle::default();
                            self.cancel();
                            changed = true;
                        }
                    }
                    if kit::tool(ui, icons::X, tr!("Close methods", "关闭方法面板")).clicked()
                    {
                        self.cancel();
                        ui.close();
                    }
                });
                ui.separator();
                let available = room - (ui.cursor().top() - top);
                changed |= self.catalog(ui, cx, project, available);
                if !self.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.error);
                }
            });
        if popup.is_none() {
            self.pending = None;
            self.saved.close();
        }
        changed
    }

    fn cancel(&mut self) {
        if self.pending.take().is_some() && self.saved.open {
            self.saved.close();
        } else {
            self.saved.cancel();
        }
        self.error.clear();
    }

    fn catalog(&mut self, ui: &mut Ui, cx: &Desk, project: bool, room: f32) -> bool {
        let top = ui.cursor().top();
        let mut changed = false;
        let mut remove = None;
        if self.bundle.active() {
            ui.horizontal_wrapped(|ui| {
                for recipe in self.bundle.items() {
                    let title = recipe.title.as_ref();
                    let (tag, action) = if recipe.kind == Kind::Agent {
                        ("Agent", trf!("Remove Agent {title}", "移除 Agent：{title}"))
                    } else {
                        (
                            tr!("Skill", "技能"),
                            trf!("Remove Skill {title}", "移除技能：{title}"),
                        )
                    };
                    if ui
                        .add(
                            Button::new((
                                RichText::new(tag).small().weak(),
                                kit::row_text(title),
                                kit::icon(icons::X).size(13.),
                            ))
                            .gap(4.)
                            .truncate(),
                        )
                        .accessible_name(&action)
                        .on_hover_text(action)
                        .clicked()
                    {
                        remove = Some((recipe.kind, recipe.id.clone()));
                    }
                }
            });
            if let Some((kind, id)) = remove {
                self.bundle.remove(kind, &id);
                self.cancel();
                changed = true;
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (skills, label) in [
                (false, tr!("Agent · choose one", "Agent · 单选")),
                (true, tr!("Skills", "技能")),
            ] {
                if ui
                    .selectable_label(!self.saved.open && self.skills == skills, label)
                    .clicked()
                {
                    if self.saved.open || self.skills != skills {
                        let was_saved = self.saved.open;
                        self.cancel();
                        self.saved.close();
                        if was_saved {
                            self.browsing = false;
                        }
                    }
                    self.skills = skills;
                    self.query.clear();
                    self.error.clear();
                }
            }
            ui.weak(format!("{}/{}", self.bundle.skills(), MAX_SKILLS));
            if kit::choice(ui, self.saved.open, icons::STACK, tr!("Presets", "组合")).clicked() {
                self.browsing = false;
                self.open_presets(ui, cx, project);
            }
            if kit::choice(ui, self.browsing, icons::FOLDER_OPEN, tr!("Local", "本地")).clicked()
            {
                self.browsing = !self.browsing;
                self.cancel();
                self.saved.close();
                self.query.clear();
            }
        });
        let locale = Language::current();
        if self
            .common
            .as_ref()
            .is_none_or(|(language, _)| *language != locale)
        {
            self.common = Some((locale, builtins()));
        }
        if self.saved.open {
            let available = room - (ui.cursor().top() - top);
            self.preset_page(ui, cx, project, available);
            return changed;
        }
        if self.browsing {
            ui.weak(tr!(
                "Scan for names, then choose one to load it. Nothing is sent or run.",
                "扫描后点击名称即可载入。扫描和选择不会发送资料或执行命令。"
            ));
            let mut scan = None;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        project && self.pending.is_none(),
                        Button::new(tr!("Scan project", "扫描本课题")),
                    )
                    .on_disabled_hover_text(tr!(
                        "Choose a project scope first.",
                        "请先选择课题资料范围。"
                    ))
                    .clicked()
                {
                    scan = Some(true);
                }
                if ui
                    .add_enabled(
                        self.pending.is_none(),
                        Button::new(tr!("Scan personal", "扫描个人范围")),
                    )
                    .clicked()
                {
                    scan = Some(false);
                }
            });
            if let Some(scope) = scan {
                self.local = None;
                let loader = Loader::capture(cx, scope);
                self.start(ui, cx, move |cancelled| {
                    let loader = loader?;
                    let inventory = loader.scan(cancelled)?;
                    Ok(Loaded::Catalog(loader, inventory))
                });
            }
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button(tr!("Cancel", "取消")).clicked() {
                    self.pending = None;
                }
            });
            return changed;
        }
        let placeholder = tr!("Search by name", "搜索名称");
        ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(placeholder)
                .desired_width(ui.available_width()),
        )
        .accessible_name(placeholder);
        let kind = if self.skills {
            Kind::Skill
        } else {
            Kind::Agent
        };
        let query = self.query.trim().to_lowercase();
        let matches = |name: &str| query.is_empty() || name.to_lowercase().contains(&query);
        let mut external = None;
        let mut toggle = None;
        let (_, base) = self.common.as_ref().unwrap();
        ScrollArea::vertical()
            .auto_shrink([false, true])
            .id_salt(("recipe-list", self.skills, self.browsing))
            .max_height((room - (ui.cursor().top() - top) - 74.).clamp(80., 334.))
            .show(ui, |ui| {
                let mut any = false;
                if self.browsing {
                    if let Some((loader, inventory)) = &self.local {
                        ui.weak(trf!(
                            "{} available · {} skipped",
                            "{} 项可用 · {} 项跳过",
                            inventory.entries.len(),
                            inventory.skipped
                        ));
                        if inventory.ambiguous > 0 {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                trf!(
                                    "{} duplicates hidden. Rename them and scan again.",
                                    "已隐藏 {} 个同名项，请重命名后重新扫描。",
                                    inventory.ambiguous
                                ),
                            );
                        }
                        for (i, entry) in inventory
                            .entries
                            .iter()
                            .enumerate()
                            .filter(|(_, e)| e.kind == kind && matches(&e.name))
                        {
                            let selected = self
                                .bundle
                                .items()
                                .iter()
                                .find(|r| r.entry() == Some(entry));
                            any = true;
                            if ui
                                .push_id(i, |ui| {
                                    method_row(ui, &entry.name, kind, selected.is_some())
                                })
                                .inner
                            {
                                if let Some(recipe) = selected {
                                    toggle = Some((recipe.clone(), true));
                                } else {
                                    external = Some((loader.clone(), entry.clone()));
                                }
                            }
                        }
                    }
                } else {
                    for r in base.iter().filter(|r| r.kind == kind && matches(&r.title)) {
                        let selected = self
                            .bundle
                            .items()
                            .iter()
                            .any(|s| s.kind == kind && s.entry().is_none() && s.id == r.id);
                        if ui
                            .push_id(r.id.as_ref(), |ui| method_row(ui, &r.title, kind, selected))
                            .inner
                        {
                            toggle = Some((r.clone(), selected));
                        }
                        any = true;
                    }
                }
                if !any {
                    ui.weak(if self.browsing && self.local.is_none() {
                        tr!("Choose where to look above.", "请先选择要扫描的位置。")
                    } else {
                        tr!("No matching definitions.", "没有匹配的定义。")
                    });
                }
            });
        if let Some((recipe, selected)) = toggle {
            self.error.clear();
            if selected {
                self.bundle.remove(recipe.kind, &recipe.id);
                changed = true;
            } else {
                match self.bundle.choose(recipe) {
                    Ok(()) => changed = true,
                    Err(e) => self.error = e.to_string(),
                }
            }
        }
        if let Some((loader, entry)) = external {
            self.start(ui, cx, move |_| loader.load(entry).map(Loaded::Selected));
        }
        ui.weak(tr!(
            "Applies to replies in this chat. No tools are enabled.",
            "只影响当前对话的回答，不会启用任何工具。"
        ));
        changed
    }
}
