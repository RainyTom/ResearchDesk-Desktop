//! The recorder owns key events only while a command is explicitly selected.
use super::{Change, Page};
use crate::ui::{
    kit::{self, icons},
    shell::{
        self,
        shortcuts::{Chord, Keymap},
        Shortcut,
    },
};
use egui::{
    pos2, vec2, Align, Align2, Button, Event, FontId, Key, Layout, Rect, ScrollArea, Stroke,
    StrokeKind, TextEdit, Ui,
};
use rd_core::{tr, trf};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Keyboard {
    query: String,
    pub(super) recording: Option<Shortcut>,
    pub(super) error: Option<String>,
}

impl Keyboard {
    pub(super) fn cancel(&mut self) {
        self.recording = None;
        self.error = None;
    }

    fn change(&mut self, map: &Keymap, id: Shortcut, value: Option<Chord>) -> Option<Change> {
        if map.binding(id) == value {
            self.cancel();
            return None;
        }
        match map.updated(id, value) {
            Ok(next) => {
                self.cancel();
                Some(Change::Keyboard(next))
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn capture(&mut self, ui: &Ui, map: &Keymap) -> Option<Change> {
        let id = self.recording?;
        if ui.input(|i| !i.focused || i.pointer.any_pressed()) || !shell::shortcuts_allowed(ui) {
            self.cancel();
            return None;
        }
        let composing = shell::ime_busy(ui);
        let mut press = None;
        let mut clipboard = false;
        ui.input_mut(|input| {
            input.events.retain(|event| {
                match event {
                    Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if !matches!(
                        key,
                        Key::ShiftLeft
                            | Key::ShiftRight
                            | Key::ControlLeft
                            | Key::ControlRight
                            | Key::AltLeft
                            | Key::AltRight
                            | Key::SuperLeft
                            | Key::SuperRight
                            | Key::Fn
                    ) =>
                    {
                        press.get_or_insert((*key, *modifiers));
                    }
                    Event::Copy | Event::Cut | Event::Paste(_) | Event::PasteImage(_) => {
                        clipboard = true
                    }
                    Event::Key { .. } | Event::Text(_) => {}
                    _ => return true,
                }
                false
            })
        });
        if composing {
            return None;
        }
        if clipboard {
            self.error = Some(
                tr!(
                    "Clipboard shortcuts are reserved for editing.",
                    "剪贴板快捷键已保留给文本编辑。"
                )
                .into(),
            );
            return None;
        }
        let (key, modifiers) = press?;
        if key == Key::Escape {
            self.cancel();
            return None;
        }
        self.change(map, id, Some(Chord::new(key, modifiers)))
    }

    pub(super) fn show(&mut self, ui: &mut Ui) -> Option<Change> {
        let map = Keymap::active(ui.ctx());
        let mut change = self.capture(ui, &map);
        let title = |ui: &mut Ui| {
            ui.label(kit::emphasis(Page::Keyboard.label(), 18.));
        };
        let bulk = |ui: &mut Ui| {
            if ui
                .add_enabled(map.customized(), Button::new(tr!("Reset all", "全部重置")))
                .clicked()
            {
                return Some(Keymap::default());
            }
            let bound = Shortcut::GROUPS
                .into_iter()
                .flatten()
                .any(|&id| map.binding(id).is_some());
            ui.add_enabled(bound, Button::new(tr!("Unbind all", "全部解绑")))
                .on_hover_text(tr!(
                    "Clear all shortcuts, including hidden rows",
                    "清除全部快捷键，包括已筛掉的行"
                ))
                .clicked()
                .then(Keymap::unbound)
        };
        let reset = if ui.available_width() < 360. {
            title(ui);
            ui.horizontal(bulk).inner
        } else {
            ui.horizontal(|ui| {
                title(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), bulk)
                    .inner
            })
            .inner
        };
        if let Some(next) = reset {
            self.cancel();
            change = Some(Change::Keyboard(next));
        }
        ui.add_space(5.);
        let hint = tr!("Search commands or shortcuts", "搜索命令或快捷键");
        let mut filter_changed = false;
        ui.horizontal(|ui| {
            let clear = !self.query.is_empty();
            let width = (ui.available_width() - 34. - ui.spacing().item_spacing.x).max(40.);
            let search = TextEdit::singleline(&mut self.query)
                .id_salt("shortcut-search")
                .prefix(kit::icon(icons::MAGNIFYING_GLASS))
                .hint_text(hint)
                .desired_width(width)
                .min_size(vec2(0., 32.))
                .align(Align2::LEFT_CENTER);
            let edit = ui.add_sized([width, 32.], search).accessible_name(hint);
            filter_changed = edit.changed();
            if ui
                .add_enabled_ui(clear, |ui| {
                    kit::tool(ui, icons::X, tr!("Clear search", "清空搜索"))
                })
                .inner
                .clicked()
            {
                self.query.clear();
                filter_changed = true;
                edit.request_focus();
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        } else if let Some(id) = self.recording {
            let name = id.label();
            ui.colored_label(
                ui.visuals().hyperlink_color,
                trf!(
                    "{name} · Press a shortcut, or Esc to cancel",
                    "{name} · 请按下快捷键，Esc 取消"
                ),
            );
        } else {
            kit::muted(
                ui,
                tr!(
                    "Click a command to record. Changes apply to all workspaces immediately.",
                    "点击命令录入快捷键，修改后立即对所有工作区生效。"
                ),
            );
        }
        let needle = self.query.trim().to_lowercase();
        let mut list = ScrollArea::vertical()
            .id_salt("keyboard-list")
            .auto_shrink([false, false]);
        if filter_changed {
            list = list.vertical_scroll_offset(0.);
        }
        list.show(ui, |ui| {
            let titles = [
                tr!("Workbench", "工作台"),
                tr!("Documents", "文档"),
                tr!("Tabs", "标签页"),
            ];
            let mut any = false;
            for (title, commands) in titles.into_iter().zip(Shortcut::GROUPS) {
                let all = needle.is_empty() || title.to_lowercase().contains(&needle);
                let mut first = true;
                for &id in commands {
                    if !all
                        && !id.label().to_lowercase().contains(&needle)
                        && !map.hint(id).to_lowercase().contains(&needle)
                    {
                        continue;
                    }
                    if first {
                        ui.add_space(8.);
                        ui.label(kit::emphasis(title, 14.));
                        ui.separator();
                        first = false;
                        any = true;
                    }
                    let result = ui.push_id(id, |ui| self.row(ui, &map, id)).inner;
                    if result.is_some() {
                        change = result;
                    }
                }
            }
            if !any {
                ui.weak(tr!("No matching commands", "没有匹配的命令"));
            }
        });
        change
    }

    fn row(&mut self, ui: &mut Ui, map: &Keymap, id: Shortcut) -> Option<Change> {
        let chord = map.binding(id);
        let default = id.default_key();
        let recording = self.recording == Some(id);
        let stacked = ui.available_width() < 410.;
        let size = vec2(ui.available_width(), if stacked { 58. } else { 36. });
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let reset = ui
                .add_enabled_ui(default != chord, |ui| {
                    kit::tool(
                        ui,
                        icons::ARROW_COUNTER_CLOCKWISE,
                        tr!("Reset shortcut", "恢复默认快捷键"),
                    )
                })
                .inner;
            if reset.clicked() {
                return self.change(map, id, default);
            }
            let clear = ui
                .add_enabled_ui(chord.is_some(), |ui| {
                    kit::tool(ui, icons::ERASER, tr!("Unbind shortcut", "解除绑定"))
                })
                .inner;
            if clear.clicked() {
                return self.change(map, id, None);
            }
            let button = Button::selectable(recording, "")
                .frame_when_inactive(false)
                .corner_radius(7)
                .min_size(vec2(ui.available_width(), size.y));
            let label = id.tip(ui, id.label());
            let row = ui
                .add(button)
                .accessible_name(&label)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(label);
            if ui.is_rect_visible(row.rect) {
                paint(
                    ui,
                    row.rect.shrink2(vec2(9., 0.)),
                    id,
                    chord,
                    stacked,
                    recording,
                );
            }
            if row.clicked() {
                self.error = None;
                self.recording = Some(id);
                row.request_focus();
                row.scroll_to_me(None);
                ui.ctx().request_repaint();
            }
            None
        })
        .inner
    }
}

fn paint(ui: &Ui, rect: Rect, id: Shortcut, chord: Option<Chord>, stacked: bool, recording: bool) {
    let painter = ui.painter_at(rect);
    let ink = ui.visuals().text_color();
    let accent = ui.visuals().hyperlink_color;
    let y = rect.center().y;
    let title = pos2(rect.left(), if stacked { y - 13. } else { y });
    painter.text(
        title,
        Align2::LEFT_CENTER,
        id.label(),
        FontId::proportional(14.),
        if recording { accent } else { ink },
    );
    let mut edge = pos2(rect.right(), if stacked { y + 12. } else { y });
    let font = FontId::proportional(13.);
    if recording || chord.is_none() {
        let (text, color) = if recording {
            (tr!("Press keys…", "请按键…"), accent)
        } else {
            (tr!("Unbound", "未绑定"), ui.visuals().weak_text_color())
        };
        painter.text(edge, Align2::RIGHT_CENTER, text, font, color);
    } else if let Some(chord) = chord {
        if stacked && rect.width() < 250. {
            painter.text(edge, Align2::RIGHT_CENTER, chord.to_string(), font, ink);
            return;
        }
        let fill = ui.visuals().widgets.inactive.weak_bg_fill;
        let border = Stroke::new(1., ui.visuals().window_stroke.color);
        for key in chord.parts().rev() {
            let galley = painter.layout_no_wrap(key.to_owned(), font.clone(), ink);
            let width = (galley.size().x + 13.).max(24.);
            let cap = Rect::from_center_size(edge - vec2(width * 0.5, 0.), vec2(width, 23.));
            painter.rect_filled(cap, 5, fill);
            painter.rect_stroke(cap, 5, border, StrokeKind::Inside);
            painter.galley(cap.center() - galley.size() * 0.5, galley, ink);
            edge.x -= width + 4.;
        }
    }
}
