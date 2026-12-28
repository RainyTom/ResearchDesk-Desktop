use super::{Command, Flow, GroupKind};
use crate::ui::kit::{self, icons};
use egui::{
    containers::menu, Color32, Event, ImeEvent, Key, Label, Popup, PopupCloseBehavior, TextEdit, Ui,
};
use rd_core::{tr, trf};
use rd_library::Paper;

#[derive(Default)]
pub(super) struct List {
    pub(super) rows: Vec<(String, usize)>,
    draft: String,
    composing: bool,
}

// A tag keeps its color as its paper count and list position change.
fn tag_color(ui: &Ui, name: &str) -> Color32 {
    let colors = if ui.visuals().dark_mode {
        [0x94c4ff_u32, 0x7bd4be, 0xc2a7fb, 0xffbc8d]
    } else {
        [0x3068a4, 0x147666, 0x7753ad, 0xa45025]
    };
    let [_, r, g, b] = colors[egui::Id::unique(name).value() as usize % colors.len()].to_be_bytes();
    Color32::from_rgb(r, g, b)
}

// Report YAML owns its tags even when the report is temporarily offline.
pub(super) fn membership(paper: &Paper, kind: GroupKind, name: &str) -> Option<bool> {
    let names = match kind {
        GroupKind::Category => &paper.folders,
        GroupKind::Tag if !paper.reports.is_empty() => return None,
        GroupKind::Tag => &paper.tags,
    };
    Some(names.iter().any(|s| s == name))
}

fn assignments<'a>(
    ui: &mut Ui,
    kind: GroupKind,
    name: &str,
    existing: bool,
    selection: impl Iterator<Item = &'a Paper> + Clone,
    flow: &mut Flow,
) {
    let targets = selection.map(|p| (p.id, membership(p, kind, name)));
    let (mut add, mut remove, mut locked) = (0, 0, false);
    for (_, member) in targets.clone() {
        match member {
            Some(false) => add += 1,
            Some(true) => remove += 1,
            None => locked = true,
        }
    }
    if locked {
        kit::muted(
            ui,
            tr!(
                "Report papers are excluded. Edit domain_tags or tags in the report’s YAML.",
                "已跳过关联报告的文献。请在报告的 YAML 中修改 domain_tags 或 tags。"
            ),
        );
    } else if existing && add + remove == 0 {
        kit::muted(
            ui,
            tr!(
                "Select papers in the library to change membership.",
                "请先在文献库中选择要调整的文献。"
            ),
        );
    }
    for (include, count) in [(true, add), (false, remove)] {
        if count == 0 {
            continue;
        }
        let (icon, label) = if !include {
            (
                icons::MINUS,
                trf!("Remove selected ({count})", "移出所选文献（{count}）"),
            )
        } else if existing {
            (
                icons::PLUS,
                trf!("Add selected ({count})", "加入所选文献（{count}）"),
            )
        } else {
            (
                icons::PLUS,
                trf!(
                    "Create and add selected ({count})",
                    "新建并加入所选文献（{count}）"
                ),
            )
        };
        if kit::action(ui, icon, &label).clicked() {
            let ids = targets
                .filter_map(|(id, member)| (member == Some(!include)).then_some(id))
                .collect();
            flow.send(Command::Group(kind, name.to_owned(), ids, include));
            ui.close();
            return;
        }
    }
}

impl List {
    fn editor<'a>(
        &mut self,
        ui: &mut Ui,
        kind: GroupKind,
        opened: bool,
        selection: impl Iterator<Item = &'a Paper> + Clone,
        flow: &mut Flow,
    ) {
        ui.set_width(238.);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let label = match kind {
            GroupKind::Category => tr!("Category name", "分类名称"),
            GroupKind::Tag => tr!("Tag name", "标签名称"),
        };
        ui.label(kit::emphasis(label, 13.));
        let field = ui
            .add(
                TextEdit::singleline(&mut self.draft)
                    .desired_width(f32::INFINITY)
                    .return_key(None)
                    .hint_text(tr!("New or existing name", "输入新名称或已有名称")),
            )
            .accessible_name(label);
        if opened {
            field.request_focus();
        }
        let enter = !opened
            && field.has_focus()
            && ui.input_mut(|input| {
                let mut skip = self.composing;
                for event in &input.events {
                    match event {
                        Event::Ime(ImeEvent::Preedit { text, .. }) => {
                            self.composing = !text.is_empty()
                        }
                        Event::Ime(ImeEvent::Commit(_)) => self.composing = false,
                        _ => continue,
                    }
                    skip = true;
                }
                !skip && input.consume_key(egui::Modifiers::NONE, Key::Enter)
            });
        let name = self.draft.trim();
        let existing = !name.is_empty() && self.rows.iter().any(|(item, _)| item == name);
        if existing {
            kit::muted(ui, tr!("This name already exists.", "该名称已存在。"));
        } else {
            let create = ui
                .add_enabled_ui(!name.is_empty(), |ui| {
                    kit::primary(ui, icons::CHECK, tr!("Create", "新建"))
                })
                .inner;
            if !name.is_empty() && (enter || create.clicked()) {
                flow.send(Command::Group(kind, name.to_owned(), Vec::new(), true));
                ui.close();
                return;
            }
        }
        if !name.is_empty() {
            assignments(ui, kind, name, existing, selection, flow);
        }
    }

    pub(super) fn show<'a>(
        &mut self,
        ui: &mut Ui,
        kind: GroupKind,
        current: &mut String,
        selection: impl Iterator<Item = &'a Paper> + Clone,
        flow: &mut Flow,
    ) -> bool {
        let (title, new, empty) = match kind {
            GroupKind::Category => (
                tr!("Categories", "分类"),
                tr!("New category", "新建分类"),
                tr!("No categories", "暂无分类"),
            ),
            GroupKind::Tag => (
                tr!("Tags", "标签"),
                tr!("New tag", "新建标签"),
                tr!("No tags", "暂无标签"),
            ),
        };
        let mut changed = false;
        let header_color = tag_color(ui, title);
        ui.add_space(6.);
        let plus = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                ui.add_space(8.);
                ui.label(
                    kit::icon(match kind {
                        GroupKind::Category => icons::FOLDER,
                        GroupKind::Tag => icons::TAG,
                    })
                    .color(header_color),
                );
                ui.label(kit::emphasis(title, 13.).color(ui.visuals().weak_text_color()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let plus = kit::tool(ui, icons::PLUS, new);
                    if !current.is_empty()
                        && kit::tool(
                            ui,
                            icons::X,
                            &trf!("Clear filter: {current}", "取消筛选：{current}"),
                        )
                        .clicked()
                    {
                        current.clear();
                        changed = true;
                    }
                    plus
                })
                .inner
            })
            .inner;
        // The compact sidebar is itself a menu. A second top-level popup would close it.
        let nested = menu::is_in_menu(ui);
        let editor = |ui: &mut Ui| self.editor(ui, kind, plus.clicked(), selection.clone(), flow);
        let outside = PopupCloseBehavior::CloseOnClickOutside;
        let popup = if nested {
            menu::SubMenu::new()
                .config(menu::MenuConfig::new().close_behavior(outside))
                .show(ui, &plus, editor)
        } else {
            Popup::from_toggle_button_response(&plus)
                .close_behavior(outside)
                .show(editor)
        };
        if popup.is_none() {
            self.draft.clear();
            self.composing = false;
        }
        if self.rows.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(8.);
                kit::muted(ui, empty);
            });
            return changed;
        }
        let gap = ui.spacing().item_spacing.y;
        let pitch = 33. + gap;
        let visible = (ui.clip_rect().height() * 0.2 / pitch)
            .floor()
            .clamp(2., 5.);
        egui::ScrollArea::vertical()
            .max_height(visible * pitch - gap)
            .auto_shrink([false, true])
            .show_rows(ui, 33., self.rows.len(), |ui, range| {
                for (name, count) in &self.rows[range] {
                    ui.push_id(name, |ui| {
                        let active = current == name;
                        let count = count.to_string();
                        let row = match kind {
                            GroupKind::Category => {
                                let color = tag_color(ui, name);
                                kit::colored_nav_row(ui, active, icons::FOLDER, name, Some(&count), color)
                            }
                            GroupKind::Tag => {
                                let color = tag_color(ui, name);
                                kit::colored_nav_row(ui, active, icons::TAG, name, Some(&count), color)
                            }
                        };
                        if row.clicked() {
                            if active {
                                current.clear();
                            } else {
                                current.clone_from(name);
                            }
                            changed = true;
                            if nested {
                                ui.close();
                            }
                        }
                        let actions = |ui: &mut Ui| {
                            ui.set_width(226.);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.add(Label::new(kit::emphasis(name, 13.)).truncate())
                                .on_hover_text(name);
                            assignments(ui, kind, name, true, selection.clone(), flow);
                        };
                        if nested {
                            menu::SubMenu::new().show(ui, &row, actions);
                        } else {
                            let open = row.secondary_clicked()
                                || (row.has_focus() && ui.input_mut(|input| {
                                    input.consume_key(egui::Modifiers::SHIFT, Key::F10)
                                }));
                            Popup::menu(&row)
                                .open_memory(open.then_some(egui::containers::SetOpenCommand::Bool(true)))
                                .show(actions);
                            row.on_hover_ui(|ui| {
                                ui.label(name);
                                kit::muted(
                                    ui,
                                    tr!(
                                        "Right-click or Shift+F10 to add or remove selected papers.",
                                        "右键或按 Shift+F10 加入或移出所选文献。"
                                    ),
                                );
                            });
                        }
                    });
                }
            });
        changed
    }
}
