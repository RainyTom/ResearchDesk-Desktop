//! Transient command picker. The host closes its modal before routing the choice.
mod items;
#[cfg(test)]
mod tests;

use super::{icons, kit, Section, ShellAction};
use crate::desk::{Desk, Intent};
use egui::{
    vec2, Align, Align2, Button, Event, EventFilter, FontId, Id, Key, Label, Layout, Margin,
    RichText, ScrollArea, TextEdit, Ui,
};
use items::{Catalog, Hit, Row};
use rd_core::{tr, ProjectId, WorkspaceId};
use regex::{Regex, RegexBuilder};

pub(crate) enum Choice {
    Shell(ShellAction),
    Intent(Intent),
    /// Trimmed literal query for an evidence search in the library.
    Evidence(String),
    Cancel,
}

/// Why an evidence search was refused, shown in the palette and the status
/// line. The message names the blocking surface only, never the query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EvidenceRefusal {
    Report,
    Reading,
    Review,
}

impl EvidenceRefusal {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Report => tr!(
                "Evidence Search is not available in the report editor.",
                "报告编辑器中无法使用证据检索。"
            ),
            Self::Reading => tr!(
                "Close the reader to search evidence.",
                "请先关闭阅读器再检索证据。"
            ),
            Self::Review => tr!("Finish the current review first.", "请先完成当前审核。"),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Group {
    #[default]
    All,
    Commands,
    Papers,
    Projects,
    Tabs,
}

impl Group {
    const ORDER: [Self; 5] = [
        Self::All,
        Self::Commands,
        Self::Papers,
        Self::Projects,
        Self::Tabs,
    ];

    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::All => (icons::MAGNIFYING_GLASS, tr!("All", "全部")),
            Self::Commands => (icons::GEAR, tr!("Commands", "命令")),
            Self::Papers => (icons::BOOKS, tr!("Papers", "文献")),
            Self::Projects => (icons::FOLDER_SIMPLE, Section::Projects.label()),
            Self::Tabs => (icons::FILES, tr!("Open tabs", "打开的标签")),
        }
    }

    fn show(&mut self, ui: &mut Ui, step: isize) {
        let index = (*self as isize + step).rem_euclid(Self::ORDER.len() as isize);
        *self = Self::ORDER[index as usize];
        let required = Self::ORDER
            .iter()
            .map(|group| {
                let (_, label) = group.label();
                (kit::text_width(ui, RichText::new(label).size(13.))
                    + 2. * ui.spacing().button_padding.x
                    + 2.)
                    .max(32.)
            })
            .sum::<f32>()
            + 3. * (Self::ORDER.len() - 1) as f32;
        let compact = ui.available_width() < required;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            for group in Self::ORDER {
                let (icon, label) = group.label();
                let text = if compact {
                    kit::icon(icon)
                } else {
                    RichText::new(label).size(13.)
                };
                let button = Button::selectable(*self == group, text).min_size(vec2(32., 30.));
                let response = ui.add(button).accessible_name(label);
                if response.clicked() {
                    *self = group;
                }
                if compact {
                    response.on_hover_text(label);
                }
            }
        });
    }
}

#[derive(Default)]
struct Keys {
    row: isize,
    group: isize,
    submit: bool,
    evidence: bool,
    cancel: bool,
}

// Handle list navigation before TextEdit can move the caret or surrender focus.
// Consume composition keys without dispatching them to the list or modal backdrop.
fn navigation(ui: &Ui, field: Id) -> Keys {
    let mut keys = Keys::default();
    if !super::shortcuts_allowed(ui) {
        return keys;
    }
    if !ui.memory(|memory| memory.has_focus(field)) {
        ui.memory_mut(|memory| memory.request_focus(field));
    }
    let composing = super::ime_busy(ui);
    ui.input_mut(|input| {
        input.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                repeat,
                ..
            } = event
            else {
                return true;
            };
            // Ctrl/Cmd+Enter is the evidence route; plain Enter keeps opening
            // the selected existing hit and Tab keeps switching groups.
            let evidence_enter = *key == Key::Enter
                && (modifiers.ctrl || modifiers.command)
                && !modifiers.alt
                && !modifiers.shift;
            if !modifiers.is_none()
                && !(*key == Key::Tab && modifiers.shift_only())
                && !evidence_enter
            {
                return true;
            }
            match key {
                Key::ArrowUp if modifiers.is_none() => keys.row -= 1,
                Key::ArrowDown if modifiers.is_none() => keys.row += 1,
                Key::Tab => keys.group += if modifiers.shift { -1 } else { 1 },
                Key::Enter if evidence_enter => keys.evidence |= !*repeat,
                Key::Enter if modifiers.is_none() => keys.submit |= !*repeat,
                Key::Escape if modifiers.is_none() => keys.cancel = true,
                _ => return true,
            }
            false
        });
    });
    if composing {
        Keys::default()
    } else {
        keys
    }
}

const ROW_HEIGHT: f32 = 48.;

impl Row<'_> {
    fn show(&self, ui: &mut Ui, selected: bool) -> bool {
        let width = ui.available_width();
        let mut icon = kit::icon(self.icon).size(18.);
        if selected {
            icon = icon.color(ui.visuals().hyperlink_color);
        }
        // Keep the virtual row height fixed. Only the caption may occupy a
        // second line; neither the icon nor a long project name can push it out.
        let response = ui
            .add(
                Button::selectable(selected, ())
                    .min_size(vec2(width, ROW_HEIGHT))
                    .corner_radius(8),
            )
            .accessible_name(self.title);
        let rect = response.rect.shrink2(vec2(10., 0.));
        let icon = kit::caption(ui, icon, 24., 1);
        let ink = ui.visuals().text_color();
        let muted = ui.visuals().weak_text_color();
        let center = rect.left_center() + vec2(10., 0.);
        ui.painter()
            .galley(center - icon.mesh_bounds.center().to_vec2(), icon, ink);
        let mut text = rect;
        text.min.x += 30.;
        if let Some(chord) = self.shortcut {
            let key = kit::caption(
                ui,
                RichText::new(chord.to_string()).size(12.).weak(),
                f32::INFINITY,
                1,
            );
            if text.width() >= key.size().x + 98. {
                let at = text.right_center() - vec2(key.size().x, key.size().y / 2.);
                text.max.x = at.x - 10.;
                ui.painter().galley(at, key, muted);
            }
        }
        let title = kit::caption(ui, RichText::new(self.title).size(14.), text.width(), 2);
        let detail = (title.rows.len() == 1 && !self.detail.is_empty()).then(|| {
            kit::caption(
                ui,
                RichText::new(self.detail).size(12.5).weak(),
                text.width(),
                1,
            )
        });
        let height = title.size().y + detail.as_ref().map_or(0., |d| d.size().y + 2.);
        let at = text.left_center() - vec2(0., height / 2.);
        let below = at + vec2(0., title.size().y + 2.);
        let painter = ui.painter().with_clip_rect(text);
        painter.galley(at, title, ink);
        if let Some(detail) = detail {
            painter.galley(below, detail, muted);
        }
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(self.detail));
        response
            .on_hover_ui(|ui| {
                ui.label(self.title);
                ui.weak(self.detail);
                if let Some(chord) = self.shortcut {
                    ui.monospace(chord.to_string());
                }
            })
            .clicked()
    }
}

#[derive(Default)]
pub(crate) struct Palette {
    scope: Option<(WorkspaceId, ProjectId)>,
    field: Option<Id>,
    query: String,
    notice: Option<EvidenceRefusal>,
    filter: Option<Regex>,
    group: Group,
    hits: Vec<Hit>,
    index: usize,
    selected: Option<Id>,
    offset: f32,
}

impl Palette {
    /// Keep the invocation open with a brief refusal reason. The typed query
    /// is retained; the host shows the notice until the next input or close.
    pub(crate) fn refuse_evidence(&mut self, reason: EvidenceRefusal) {
        self.notice = Some(reason);
    }

    /// Show the body of one invocation. Never keep a pending choice or a document payload.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &Desk,
        tabs: &[String],
        active: Option<usize>,
    ) -> Option<Choice> {
        let scope = (cx.workspace_id, cx.project_id);
        if *self.scope.get_or_insert(scope) != scope {
            return Some(Choice::Cancel);
        }
        // Each invocation has its own text undo history, including across project switches.
        let field = *self.field.get_or_insert_with(|| {
            ui.make_persistent_id(("command-query", ui.ctx().cumulative_frame_nr()))
        });
        let keys = navigation(ui, field);
        let top = ui.next_widget_position().y;
        let hint = tr!(
            "Search commands, papers, projects and open tabs",
            "搜索命令、文献、课题和打开的标签"
        );
        let edit = ui
            .add(
                TextEdit::singleline(&mut self.query)
                    .id(field)
                    .prefix(kit::icon(icons::MAGNIFYING_GLASS).size(20.))
                    .hint_text(hint)
                    .font(FontId::proportional(16.))
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(0., 44.))
                    .margin(Margin::symmetric(12, 4))
                    .align(Align2::LEFT_CENTER)
                    .char_limit(256)
                    .return_key(None)
                    .event_filter(EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        tab: true,
                        escape: true,
                    }),
            )
            .accessible_name(hint);
        if edit.changed() {
            self.notice = None;
            let needle = self.query.trim();
            self.filter = (!needle.is_empty()).then(|| {
                RegexBuilder::new(&regex::escape(needle))
                    .case_insensitive(true)
                    .build()
                    .expect("bounded, escaped literal")
            });
        }
        if let Some(reason) = self.notice {
            ui.add(
                Label::new(
                    RichText::new(reason.message())
                        .size(12.5)
                        .color(ui.visuals().warn_fg_color),
                )
                .wrap(),
            );
            ui.add_space(2.);
        }
        ui.add_space(5.);
        let old_group = self.group;
        self.group.show(ui, keys.group);
        ui.separator();
        let keymap = super::Keymap::active(ui.ctx());
        let trimmed = self.query.trim();
        let evidence_query = matches!(self.group, Group::All | Group::Papers)
            .then_some(trimmed)
            .filter(|query| !query.is_empty());
        let catalog = Catalog {
            cx,
            tabs,
            active,
            keys: &keymap,
            evidence_query,
        };
        catalog.collect(self.group, self.filter.as_ref(), &mut self.hits);
        let reset = edit.changed() || old_group != self.group;
        let stale =
            !reset && self.selected != self.hits.get(self.index).map(|&hit| catalog.key(hit));
        if reset || stale {
            self.index = 0;
        }
        if !self.hits.is_empty() {
            self.index =
                (self.index as isize + keys.row).rem_euclid(self.hits.len() as isize) as usize;
        }
        let selected = self.hits.get(self.index).copied();
        self.selected = selected.map(|hit| catalog.key(hit));

        // A centered modal remembers its previous height. Size the virtual list from
        // the viewport instead, leaving space for the host's frame and our footer.
        let header = ui.next_widget_position().y - top;
        let height = (ui.ctx().content_rect().height() - header - 132.).clamp(ROW_HEIGHT, 386.);
        let mut area = ScrollArea::vertical()
            .id_salt("command-results")
            .min_scrolled_height(height)
            .max_height(height)
            .auto_shrink([false, false]);
        if reset || stale || keys.row != 0 {
            let y = self.index as f32 * (ROW_HEIGHT + ui.spacing().item_spacing.y);
            area = area.vertical_scroll_offset(self.offset.clamp(y + ROW_HEIGHT - height, y));
        }
        let list = area.show_rows(ui, ROW_HEIGHT, self.hits.len(), |ui, range| {
            if self.hits.is_empty() {
                ui.weak(tr!("No matching results", "没有匹配的结果"));
            }
            for index in range {
                let hit = self.hits[index];
                let clicked = ui
                    .push_id(catalog.key(hit), |ui| {
                        catalog.row(hit).show(ui, index == self.index)
                    })
                    .inner;
                if clicked {
                    return Some(hit);
                }
            }
            None
        });
        self.offset = list.state.clamped_offset().y;
        ui.separator();
        let footer = vec2(ui.available_width(), ui.spacing().interact_size.y.max(30.));
        let close = ui
            .allocate_ui_with_layout(footer, Layout::right_to_left(Align::Center), |ui| {
                let close_label = tr!("Close command palette", "关闭命令面板");
                let close = ui
                    .add(Button::new(RichText::new("Esc").size(12.)).min_size(vec2(44., 30.)))
                    .accessible_name(close_label)
                    .on_hover_text(close_label)
                    .clicked();
                let (full, compact) = if evidence_query.is_some() {
                    (
                        tr!(
                            "↑ ↓  Navigate      Enter  Open      Ctrl+Enter  Search evidence      Tab  Switch group",
                            "↑ ↓  选择      Enter  打开      Ctrl+Enter  搜索证据      Tab  切换分组"
                        ),
                        tr!(
                            "↑ ↓  Select    Enter  Open    Ctrl+Enter  Evidence",
                            "↑ ↓  选择    Enter  打开    Ctrl+Enter  证据"
                        ),
                    )
                } else {
                    (
                        tr!(
                            "↑ ↓  Navigate      Enter  Open      Tab  Switch group",
                            "↑ ↓  选择      Enter  打开      Tab  切换分组"
                        ),
                        tr!("↑ ↓  Select    Enter  Open", "↑ ↓  选择    Enter  打开"),
                    )
                };
                let hint =
                    if kit::text_width(ui, RichText::new(full).size(12.)) <= ui.available_width() {
                        full
                    } else {
                        compact
                    };
                ui.add(Label::new(RichText::new(hint).size(12.).weak()).truncate())
                    .on_hover_text(full);
                close
            })
            .inner;
        if keys.cancel || close {
            return Some(Choice::Cancel);
        }
        if keys.evidence {
            if let Some(query) = evidence_query {
                return Some(Choice::Evidence(query.to_owned()));
            }
        }
        let submit = keys.submit && !stale;
        // Plain Enter never activates the evidence row: it keeps opening the
        // selected existing hit. Evidence opens by click or Ctrl+Enter above.
        let from_enter = selected.filter(|hit| submit && !matches!(hit, Hit::Evidence));
        list.inner.or(from_enter).map(|hit| catalog.choose(hit))
    }
}

#[test]
fn a_long_project_detail_cannot_crowd_out_the_command_or_icon() {
    use crate::ui::{kit::geometry, theme};
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let row = Row {
        icon: icons::FLASK,
        title: "Compare experiment results",
        detail:
            "Controlled experiment on scientific literature retrieval and multilingual abstracts",
        shortcut: None,
    };
    let scene = geometry::draw(&ctx, 360., vec![], |ui| {
        row.show(ui, true);
    });
    let button = scene.button(row.title);
    let title = scene.text(row.title, 1, false);
    let detail = scene.text(row.detail, 1, true);
    let icon = scene.text(row.icon, 1, false);
    assert!(button.contains_rect(title) && button.contains_rect(detail));
    assert!(icon.right() < title.left() && title.bottom() < detail.top());
}
