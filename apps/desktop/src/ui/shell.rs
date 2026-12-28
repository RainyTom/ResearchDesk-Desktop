//! Navigation chrome and pure selection rules. No document or task payload lives here.

use egui::{
    vec2, Align, Button, Event, Frame, ImeEvent, Key, Label, Layout, Margin, Modifiers, RichText,
    ScrollArea, Ui,
};
use rd_core::{tr, ProjectId, TaskId, WorkspaceId};
use serde::{Deserialize, Serialize};

use super::kit::{self, icons};

pub(crate) mod commands;
pub(crate) mod shortcuts;
mod tools;
pub use tools::StudyTool;
pub(crate) mod window;
pub(crate) use shortcuts::Shortcut;
use shortcuts::{Chord, Keymap};

/// Primary workspace sections, in navigation order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Section {
    #[default]
    Library,
    Projects,
    Notes,
    Code,
    Experiments,
    Writing,
    Models,
}

impl Section {

    fn glyph(self) -> &'static str {
        match self {
            Self::Library => icons::BOOKS,
            Self::Projects => icons::FOLDER_SIMPLE,
            Self::Notes => icons::NOTEBOOK,
            Self::Code => icons::CODE,
            Self::Experiments => icons::FLASK,
            Self::Writing => icons::PENCIL_LINE,
            Self::Models => icons::CPU,
        }
    }

    /// Localized navigation title, also used for compact icon accessibility.
    pub fn label(self) -> &'static str {
        match self {
            Self::Library => tr!("Library", "知识库"),
            Self::Projects => tr!("Projects", "课题"),
            Self::Notes => tr!("Notes", "笔记"),
            Self::Code => tr!("Code assets", "代码资产"),
            Self::Experiments => tr!("Experiments", "实验"),
            Self::Writing => tr!("Manuscripts", "文稿"),
            Self::Models => tr!("Models", "模型中心"),
        }
    }
}

/// A single user intent. Tab indices refer to the titles passed to this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellAction {
    Navigate(Section),
    Study(StudyTool),
    NewTerminal,
    Select(usize),
    Close(usize),
    Reveal(usize),
    Commands,
    Search,
    Import,
    Save,
    Cite,
    ModelCenter,
    ToggleAssistant,
    Escape,
}

/// Persisted panel preferences, independent of the current window width.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Shell {
    pub section: Section,
    pub left_open: bool,
    pub right_open: bool,
    /// Temporary narrow-window navigation must not replace the desktop preference.
    #[serde(skip)]
    pub compact_open: bool,
    #[serde(skip)]
    pub terminal_focused: bool,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            section: Section::Library,
            left_open: true,
            right_open: true,
            compact_open: false,
            terminal_focused: false,
        }
    }
}

/// Suggested widths in logical points. Keep the user's drag widths on regular panels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellLayout {
    pub compact_left: bool,
    pub show_right: bool,
    pub left_width: f32,
    pub right_width: f32,
}

impl Shell {
    /// Resolve temporary auto-collapse without overwriting saved choices.
    pub fn layout(&self, width: f32) -> ShellLayout {
        let compact_left = if width < 960. { !self.compact_open } else { !self.left_open };
        let show_right = self.right_open && width >= 1200.0;
        ShellLayout {
            compact_left,
            show_right,
            left_width: if compact_left { 56. } else { (width * 0.32).clamp(188., 236.) },
            right_width: if show_right { 320.0 } else { 0.0 },
        }
    }

    /// The host reserves the caption buttons first, even when the tab strip overflows.
    pub fn top(
        &mut self,
        ui: &mut Ui,
        tabs: &[String],
        selected: Option<usize>,
        has_project: bool,
        show_details: bool,
        chat_drawer: Option<&mut bool>,
        active_tool: Option<StudyTool>,
    ) -> Option<ShellAction> {
        let selected = selected.filter(|&index| index < tabs.len());
        let mut intent = if self.terminal_focused {
            if ime_busy(ui) || !shortcuts_allowed(ui) { None } else {
                shortcuts::terminal_tab(ui.ctx())
            }
        } else {
            keyboard(ui, tabs.len(), selected)
        };
        let viewport = ui.ctx().content_rect().width();
        let wide = viewport >= 960.;
        ui.spacing_mut().item_spacing.x = 5.;
        let left = if wide { &mut self.left_open } else { &mut self.compact_open };
        let tip = if *left {
            tr!("Collapse sidebar", "收起导航")
        } else {
            tr!("Expand sidebar", "展开导航")
        };
        if kit::tool(ui, icons::SIDEBAR_SIMPLE, tip).clicked() {
            *left = !*left;
        }
        ui.add_space(4.);
        brand(ui);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if show_details && let Some(open) = chat_drawer {
                let label = if *open { tr!("Hide sources", "收起资料") } else { tr!("Show sources", "展开资料") };
                if kit::tool(ui, icons::SIDEBAR, label).clicked() {
                    *open = !*open;
                }
            } else if show_details && viewport >= 1200. {
                let tip = if self.right_open {
                    tr!("Hide details", "收起详情")
                } else {
                    tr!("Show details", "展开详情")
                };
                if kit::tool(ui, icons::SIDEBAR, tip).clicked() {
                    self.right_open = !self.right_open;
                }
            }
            let settings = Shortcut::Settings.tip(ui, Shortcut::Settings.label());
            if kit::tool(ui, icons::GEAR, &settings).clicked() {
                intent = Some(ShellAction::ModelCenter);
            }
            if has_project
                && (show_details || matches!(self.section, Section::Notes | Section::Code | Section::Writing))
                && !matches!(self.section, Section::Library | Section::Projects)
            {
                let label = tr!("Assistant", "研究助手");
                let action = if wide {
                    kit::action(ui, icons::CHAT_CIRCLE_TEXT, label)
                } else {
                    kit::tool(ui, icons::CHAT_CIRCLE_TEXT, label)
                };
                if action.clicked() {
                    intent = Some(ShellAction::ToggleAssistant);
                }
            }
            if has_project && let Some(tool) = tools::strip(ui, active_tool, !tabs.is_empty()) {
                intent = Some(ShellAction::Study(tool));
            }
            let (trigger, right_gap) = command_trigger(ui, tabs);
            if trigger.clicked() {
                intent = Some(ShellAction::Commands);
            }
            let mut free = ui.available_rect_before_wrap();
            // Wide mode keeps the drag lane to the right of the trigger. In compact
            // mode the trigger is a normal tool and the lane follows the last tab.
            let lane = if right_gap.is_some() {
                free.max.x = trigger.rect.left() - 8.;
                0.
            } else {
                DRAG_LANE
            };
            let strip_width = free.width() - lane;
            if !tabs.is_empty() && strip_width >= 114. {
                let mut strip = free;
                strip.max.x = strip.left() + strip_width;
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(strip)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                child.set_clip_rect(strip.intersect(ui.clip_rect()));
                let (action, used) = tab_strip(&mut child, tabs, selected);
                free.min.x = strip.left() + used.min(strip_width);
                if let Some(action) = action {
                    intent = Some(action);
                }
            } else if !tabs.is_empty() {
                ui.menu_button(kit::icon(icons::FILES), |ui| {
                    let viewport = ui.ctx().content_rect();
                    ui.set_width((viewport.width() - 60.).min(520.));
                    ScrollArea::vertical()
                        .max_height((viewport.height() - 88.).max(36.))
                        .show(ui, |ui| {
                            let close = Shortcut::CloseTab.tip(ui, Shortcut::CloseTab.label());
                            for (index, title) in tabs.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    let width = (ui.available_width() - 44.).max(16.);
                                    let name = kit::caption(ui, RichText::new(title), width - 20., 2);
                                    let label = Button::selectable(selected == Some(index), egui::WidgetText::from(name));
                                    if ui
                                        .add_sized([width, 30.], label)
                                        .accessible_name(title)
                                        .on_hover_text(title)
                                        .clicked()
                                    {
                                        intent = Some(ShellAction::Select(index));
                                        ui.close();
                                    }
                                    if kit::tool(ui, icons::X, &close).clicked() {
                                        intent = Some(ShellAction::Close(index));
                                        ui.close();
                                    }
                                });
                            }
                        });
                })
                .response
                .accessible_name(tr!("Open tabs", "已打开的标签"))
                .on_hover_text(tr!("Open tabs", "已打开的标签"));
                free = ui.available_rect_before_wrap();
            }
            if !ui.memory(|m| {
                m.top_modal_layer()
                    .is_some_and(|layer| layer.id == super::settings::overlay_id())
            }) {
                window::drag_area(ui, free);
                if let Some(gap) = right_gap {
                    let mut right =
                        ui.new_child(egui::UiBuilder::new().id_salt("command-gap").max_rect(gap));
                    window::drag_area(&mut right, gap);
                }
            }
        });
        intent
    }

    /// VSCode-style activity bar: icon-only column pinned to the window's
    /// left edge. Clicking another section navigates and opens its panel;
    /// clicking the current section toggles the panel. The AI assistant sits
    /// with the top group (this is an AI-centered workspace) and Settings is
    /// pinned to the bottom.
    pub fn activity_bar(&mut self, ui: &mut Ui, assistant_open: bool) -> Option<ShellAction> {
        let mut intent = None;
        let icon_button = |ui: &mut Ui, glyph: &'static str, label: &str, active: bool| {
            let fill = if active {
                ui.visuals().selection.bg_fill
            } else {
                egui::Color32::TRANSPARENT
            };
            let tint = if active {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().weak_text_color()
            };
            let response = ui
                .add(
                    Button::new(kit::icon(glyph).size(20.).color(tint))
                        .fill(fill)
                        .corner_radius(8)
                        .min_size(vec2(40., 40.)),
                )
                .accessible_name(label)
                .on_hover_text(label);
            if active {
                let stripe = egui::Rect::from_min_size(
                    egui::pos2(response.rect.min.x - 6., response.rect.center().y - 10.),
                    vec2(3., 20.),
                );
                ui.painter()
                    .rect_filled(stripe, 1., ui.visuals().hyperlink_color);
            }
            response
        };
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            for section in [
                Section::Library,
                Section::Projects,
            ] {
                let label = section.label();
                if icon_button(ui, section.glyph(), label, self.section == section).clicked() {
                    if self.section == section {
                        self.toggle_panel(ui.ctx().content_rect().width());
                    } else {
                        self.open_panel();
                        intent = Some(ShellAction::Navigate(section));
                    }
                }
            }
            ui.add_space(6.);
            let ai_label = tr!("AI assistant", "AI 助手");
            if icon_button(ui, icons::CHAT_CIRCLE_TEXT, ai_label, assistant_open).clicked() {
                intent = Some(ShellAction::ToggleAssistant);
            }
            ui.add_space(6.);
            for section in [
                Section::Notes,
                Section::Code,
                Section::Experiments,
                Section::Writing,
                Section::Models,
            ] {
                let label = section.label();
                if icon_button(ui, section.glyph(), label, self.section == section).clicked() {
                    if self.section == section {
                        self.toggle_panel(ui.ctx().content_rect().width());
                    } else {
                        self.open_panel();
                        intent = Some(ShellAction::Navigate(section));
                    }
                }
            }
        });
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            let label = Shortcut::Settings.tip(ui, Shortcut::Settings.label());
            if icon_button(ui, icons::GEAR, &label, false).clicked() {
                intent = Some(ShellAction::ModelCenter);
            }
        });
        intent
    }

    fn panel_open(&self, width: f32) -> bool {
        if width < 960. {
            self.compact_open
        } else {
            self.left_open
        }
    }

    fn open_panel(&mut self) {
        self.left_open = true;
        self.compact_open = true;
    }

    fn toggle_panel(&mut self, width: f32) {
        let open = !self.panel_open(width);
        if width < 960. {
            self.compact_open = open;
        } else {
            self.left_open = open;
        }
    }
}

fn brand(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(23., 23.), egui::Sense::hover());
    super::conversation::motif::paint(ui.painter(), rect, ui.visuals().hyperlink_color, ui.visuals().dark_mode);
    if ui.ctx().content_rect().width() >= 600. {
        ui.add(Label::new(kit::emphasis(tr!("ResearchDesk", "研舟"), 15.)).selectable(false));
        ui.add_space(16.);
    }
}

const DRAG_LANE: f32 = 48.;
const TAB_TRAILING: f32 = 46.;

fn tab_width(ui: &Ui, title: &str) -> f32 {
    (kit::text_width(ui, RichText::new(title).size(14.)) + 2. * ui.spacing().button_padding.x + 4.).max(68.)
}

fn command_trigger(ui: &mut Ui, titles: &[String]) -> (egui::Response, Option<egui::Rect>) {
    let tip = Shortcut::Commands.tip(ui, Shortcut::Commands.label());
    let viewport = ui.ctx().content_rect();
    let free = ui.available_rect_before_wrap();
    let right = free.right() - DRAG_LANE;
    // Prefer the full title over extra space around a centered command field.
    let mut needed = 0.;
    for title in titles {
        needed += tab_width(ui, title) + TAB_TRAILING + 8.;
        if needed > free.width() { break; }
    }
    let budget = if titles.len() == 1 { needed } else { needed.min((right - free.left() - 244.).max(120.)) };
    let left = free.left() + budget;
    let width = (viewport.width() * 0.26)
        .clamp(244., 380.)
        .min(right - left);
    if width < 224. {
        return (kit::tool(ui, icons::MAGNIFYING_GLASS, &tip), None);
    }

    let x = (viewport.center().x - width * 0.5)
        .max(left)
        .min(right - width);
    let rect = egui::Rect::from_min_size(egui::pos2(x, free.center().y - 15.), vec2(width, 30.));
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let shortcut = Keymap::active(ui.ctx()).hint(Shortcut::Commands);
    let full = tr!("Search or run a command", "搜索或执行命令");
    let room = width - 2. * ui.spacing().button_padding.x - 3. * 7. - 2.
        - kit::text_width(ui, kit::icon(icons::MAGNIFYING_GLASS))
        - kit::text_width(ui, RichText::new(shortcut.as_str()).size(12.));
    let label = if kit::text_width(ui, RichText::new(full).size(13.)) <= room {
        full
    } else {
        tr!("Commands", "命令面板")
    };
    let button = Button::new((
        kit::icon(icons::MAGNIFYING_GLASS).weak(),
        kit::row_text(RichText::new(label).size(13.)),
        egui::Atom::grow(),
        RichText::new(shortcut).size(12.).weak(),
    ))
    .gap(7.)
    .corner_radius(8)
    .min_size(rect.size())
    .truncate();
    let trigger = row.add(button).accessible_name(&tip).on_hover_text(tip);
    let mut gap = free;
    gap.min.x = trigger.rect.right();
    (trigger, Some(gap))
}

fn tab_strip(ui: &mut Ui, tabs: &[String], selected: Option<usize>) -> (Option<ShellAction>, f32) {
    let key = ui.make_persistent_id("active-tab");
    let width = ui.available_width();
    let target = (selected, tabs.len(), width.round() as i32);
    let reveal = ui.data_mut(|data| {
        let previous = data.get_temp::<(Option<usize>, usize, i32)>(key);
        data.insert_temp(key, target);
        previous.is_none_or(|(old_selected, old_count, old_width)| {
            (old_selected, old_count) != (target.0, target.1) || target.2 < old_width
        })
    });
    let mut intent = None;
    let max_label = (width - TAB_TRAILING).max(68.);
    let close_tip = Shortcut::CloseTab.tip(ui, Shortcut::CloseTab.label());
    let strip = ScrollArea::horizontal()
        .id_salt("workspace-tabs")
        // A floating horizontal bar otherwise receives clicks in the middle of a tab.
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([true, true])
        .min_scrolled_width(0.0)
        .max_width(ui.available_width())
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (index, title) in tabs.iter().enumerate() {
                    let active = selected == Some(index);
                    let fill = if active {
                        ui.visuals().selection.bg_fill
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let (tab, close) = Frame::NONE
                        .fill(fill)
                        .corner_radius(6)
                        .inner_margin(Margin::symmetric(3, 0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                let text = RichText::new(title.as_str()).size(14.);
                                let text = if active { text.strong() } else { text };
                                let button = Button::selectable(active, text).truncate();
                                let tab = ui
                                    .add_sized([tab_width(ui, title).min(max_label), 30.], button)
                                    .accessible_name(title)
                                    .on_hover_text(title.as_str());
                                let close = kit::tool(ui, icons::X, &close_tip);
                                (tab, close)
                            })
                            .inner
                        })
                        .inner;
                    tab.context_menu(|ui| {
                        if kit::action(
                            ui,
                            icons::FOLDER_OPEN,
                            tr!("Show in Explorer", "在资源管理器中显示"),
                        )
                        .clicked()
                        {
                            intent = Some(ShellAction::Reveal(index));
                            ui.close();
                        }
                    });
                    if tab.middle_clicked() || close.clicked() {
                        intent = Some(ShellAction::Close(index));
                    } else if tab.clicked() {
                        intent = Some(ShellAction::Select(index));
                    }
                    let bounds = tab.rect.union(close.rect);
                    if (active && reveal && !ui.clip_rect().contains_rect(bounds))
                        || tab.gained_focus()
                        || close.gained_focus()
                    {
                        ui.scroll_to_rect(bounds, None);
                    }
                }
            });
        });
    (intent, strip.content_size.x)
}

#[test]
fn one_tab_can_use_a_long_caption_without_covering_its_close_button() {
    use crate::ui::{kit::geometry, theme};
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let tabs = [String::from("Controlled comparison of two retrieval experiments")];
    let draw = |width| geometry::draw(&ctx, width, vec![], |ui| {
        ui.horizontal(|ui| {
            tab_strip(ui, &tabs, Some(0));
        });
    });
    for (width, elided) in [(590., false), (220., true)] {
        let scene = draw(width);
        let title = scene.text(&tabs[0], 1, elided);
        let close = scene.text(icons::X, 1, false);
        assert!(scene.button(&tabs[0]).contains_rect(title));
        assert!(title.right() < close.left());
    }
}

pub(super) fn ime_busy(ui: &Ui) -> bool {
    let state = ui.make_persistent_id("ime-composition");
    let focused = ui.memory(|m| m.focused());
    let previous = ui.data(|d| d.get_temp::<Option<egui::Id>>(state).flatten());
    let mut composing = previous.filter(|&id| Some(id) == focused);
    let mut skip = composing.is_some();
    ui.input(|input| {
        for event in &input.events {
            match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    composing = focused.filter(|_| !text.is_empty());
                    skip = true;
                }
                Event::Ime(ImeEvent::Commit(_)) | Event::WindowFocused(false) => {
                    composing = None;
                    skip = true;
                }
                _ => {}
            }
        }
    });
    if composing != previous {
        ui.data_mut(|d| d.insert_temp(state, composing));
    }
    skip
}

pub(super) fn shortcuts_allowed(ui: &Ui) -> bool {
    ui.is_enabled()
        && !ui.ctx().any_popup_open()
        && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()))
}

fn keyboard(ui: &Ui, count: usize, selected: Option<usize>) -> Option<ShellAction> {
    if ime_busy(ui) || !shortcuts_allowed(ui) {
        return None;
    }
    let map = Keymap::active(ui.ctx());
    shortcuts::take(ui.ctx(), |chord| {
        if chord == Chord::new(Key::Escape, Modifiers::NONE) {
            return Some(ShellAction::Escape);
        }
        map.command(chord)?.action(count, selected)
    })
}

/// Identity captured at dispatch. Carry it unchanged on progress and terminal events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TaskStamp {
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub task_id: TaskId,
    pub generation: u64,
}

/// A live view's presentation filter, not a permission to run a task.
#[derive(Debug)]
pub struct SessionSelector {
    workspace_id: WorkspaceId,
    project_id: ProjectId,
    generation: u64,
}

impl SessionSelector {
    /// Create one selector per desktop session and retain it across view changes.
    pub fn new(workspace_id: WorkspaceId, project_id: ProjectId) -> Self {
        Self {
            workspace_id,
            project_id,
            generation: 0,
        }
    }

    /// Invalidate pending presentation even when reopening the same project.
    pub fn switch(&mut self, workspace_id: WorkspaceId, project_id: ProjectId) {
        self.workspace_id = workspace_id;
        self.project_id = project_id;
        self.generation += 1;
    }

    /// Freeze the current workspace, project and generation for this task.
    pub fn stamp(&self, task_id: TaskId) -> TaskStamp {
        TaskStamp {
            workspace_id: self.workspace_id,
            project_id: self.project_id,
            task_id,
            generation: self.generation,
        }
    }

    /// Compare with the task expected by this view, not the incoming event's task.
    pub fn accepts(&self, active_task_id: TaskId, event: &TaskStamp) -> bool {
        self.stamp(active_task_id) == *event
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    type Labels = Vec<(String, Rect)>;

    fn draw(
        ctx: &Context,
        size: Vec2,
        width: f32,
        shell: &mut Shell,
        events: Vec<Event>,
    ) -> (Option<ShellAction>, Labels) {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut choice = None;
        let output = ctx.run_ui(input, |ui| {
            ui.set_width(width);
            choice = shell.activity_bar(ui, false).or(choice.take());
        });
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                let bounds = t.galley.mesh_bounds.translate(t.pos.to_vec2());
                (!t.galley.elided && screen.intersect(shape.clip_rect).expand(1.).contains_rect(bounds))
                    .then(|| (t.galley.text().to_owned(), bounds))
            })
            .collect();
        output.drop_without_applying_deltas();
        (choice, labels)
    }

    fn rect_of(labels: &Labels, text: &str) -> Rect {
        labels
            .iter()
            .find(|(seen, _)| seen == text)
            .map(|(_, bounds)| *bounds)
            .unwrap_or_else(|| panic!("Missing label {text}; {labels:?}"))
    }

    fn click(
        ctx: &Context,
        size: Vec2,
        width: f32,
        shell: &mut Shell,
        pos: Pos2,
    ) -> (Option<ShellAction>, Labels) {
        let mut latest = draw(ctx, size, width, shell, vec![]);
        for pressed in [true, false] {
            latest = draw(
                ctx,
                size,
                width,
                shell,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        latest
    }

    #[test]
    fn bar_icons_navigate_directly_and_current_icon_toggles_the_panel() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut shell = Shell {
            section: Section::Projects,
            ..Default::default()
        };
        let size = vec2(1440., 900.);
        let (_, labels) = draw(&ctx, size, 48., &mut shell, vec![]);
        rect_of(&labels, Section::Library.glyph());
        rect_of(&labels, Section::Projects.glyph());
        let (choice, _) = click(
            &ctx,
            size,
            48.,
            &mut shell,
            rect_of(&labels, Section::Library.glyph()).center(),
        );
        assert_eq!(choice, Some(ShellAction::Navigate(Section::Library)));
        assert!(shell.left_open);
        let (_, labels) = draw(&ctx, size, 48., &mut shell, vec![]);
        let (choice, _) = click(
            &ctx,
            size,
            48.,
            &mut shell,
            rect_of(&labels, Section::Projects.glyph()).center(),
        );
        assert_eq!(choice, None);
        assert!(!shell.left_open, "clicking the current icon closes its panel");
        let (_, labels) = draw(&ctx, size, 48., &mut shell, vec![]);
        click(
            &ctx,
            size,
            48.,
            &mut shell,
            rect_of(&labels, Section::Projects.glyph()).center(),
        );
        assert!(shell.left_open, "clicking again reopens the panel");
    }

    #[test]
    fn assistant_and_settings_icons_emit_their_actions() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut shell = Shell::default();
        let size = vec2(1440., 900.);
        let (_, labels) = draw(&ctx, size, 48., &mut shell, vec![]);
        let gear = rect_of(&labels, icons::GEAR);
        assert!(
            gear.center().y > size.y * 0.75,
            "settings gear pinned near the bottom: {gear:?}"
        );
        let (choice, _) = click(&ctx, size, 48., &mut shell, gear.center());
        assert_eq!(choice, Some(ShellAction::ModelCenter));
        let (_, labels) = draw(&ctx, size, 48., &mut shell, vec![]);
        let (choice, _) = click(
            &ctx,
            size,
            48.,
            &mut shell,
            rect_of(&labels, icons::CHAT_CIRCLE_TEXT).center(),
        );
        assert_eq!(choice, Some(ShellAction::ToggleAssistant));
    }
}
