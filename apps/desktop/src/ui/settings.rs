//! Workbench settings; persistence and launching belong to the controller.

use crate::ui::theme::typography::{Face, Reading};
use egui::{
    Align, Align2, Button, Color32, CursorIcon, FontId, Frame, Layout, Margin, Rect, ScrollArea,
    Sense, Stroke, StrokeKind, ThemePreference, Ui, Vec2, pos2, vec2,
};
use rd_core::{Language, tr};

use crate::ui::{
    kit::{self, icons},
    shell::{
        Shortcut,
        shortcuts::{self, Chord, Keymap},
    },
};

pub(crate) mod about;
pub(crate) mod folders;
mod keyboard;
pub(crate) mod library_page;
pub(crate) mod output;
pub(crate) mod privacy;
pub(crate) mod providers;

/// Settings destination, including the target of explicit model-center deep links.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Appearance,
    Translation,
    Models,
    Library,
    Privacy,
    About,
    Output,
    Keyboard,
    ProjectFolders,
    Providers,
    Extensions,
}

impl Page {
    const ALL: [Self; 11] = [
        Self::Appearance,
        Self::Translation,
        Self::Models,
        Self::Library,
        Self::Privacy,
        Self::About,
        Self::Output,
        Self::Keyboard,
        Self::ProjectFolders,
        Self::Providers,
        Self::Extensions,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => tr!("Appearance", "外观"),
            Self::Translation => tr!("Translation", "翻译"),
            Self::Models => tr!("Models & API", "模型与 API"),
            Self::Library => tr!("Library", "论文库"),
            Self::Privacy => tr!("Privacy & data", "隐私与数据"),
            Self::About => tr!("About", "关于"),
            Self::Output => tr!("AI output", "AI 输出"),
            Self::Keyboard => tr!("Keyboard", "键盘"),
            Self::ProjectFolders => tr!("Projects", "项目"),
            Self::Providers => tr!("Data providers", "数据服务"),
            Self::Extensions => tr!("Extensions", "扩展"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Appearance => icons::PALETTE,
            Self::Translation => icons::TRANSLATE,
            Self::Models => icons::CPU,
            Self::Library => icons::BOOK_OPEN,
            Self::Privacy => icons::LOCK,
            Self::About => icons::INFO,
            Self::Output => icons::CHAT_CIRCLE_TEXT,
            Self::Keyboard => icons::KEYBOARD,
            Self::ProjectFolders => icons::FOLDER_OPEN,
            Self::Providers => icons::DATABASE,
            Self::Extensions => icons::STACK,
        }
    }
}

/// Saved appearance. Scale is an egui zoom multiplier; `None` hides the scale control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Appearance {
    pub language: rd_core::Language,
    pub theme: ThemePreference,
    pub font_scale: Option<f32>,
    pub face: Face,
    pub reading: Reading,
    pub reduced_motion: bool,
}

/// Explicit preference changes requested by the user.
pub enum Change {
    /// New values and the theme activation point in viewport points, if applicable.
    Appearance(Appearance, Option<egui::Pos2>),
    /// A validated set of overrides. The host installs it only after the save succeeds.
    Keyboard(Keymap),
}

pub(super) fn overlay_id() -> egui::Id {
    egui::Id::unique("settings-overlay")
}

/// Last user-selected outer size in logical points, independent of temporary viewport limits.
pub(crate) fn saved_size(ctx: &egui::Context) -> Option<[f32; 2]> {
    ctx.data(|data| data.get_temp(overlay_id()))
}

/// Restore a preference before opening settings. Invalid dimensions are ignored.
pub(crate) fn restore_size(ctx: &egui::Context, size: [f32; 2]) {
    if size.iter().all(|v| v.is_finite() && *v > 0.) {
        ctx.data_mut(|data| data.insert_temp(overlay_id(), size));
        ctx.request_repaint();
    }
}

/// Return to automatic sizing without discarding any page edits.
pub(crate) fn reset_size(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.remove::<[f32; 2]>(overlay_id());
        data.remove::<ResizeDrag>(overlay_id());
    });
    ctx.request_repaint();
}

#[derive(Clone, Copy)]
struct ResizeDrag {
    handle: egui::Id,
    origin: egui::Pos2,
    size: Vec2,
    direction: Vec2,
}

// Resolve the captured handle before laying out the area, including the release frame.
fn resize(ctx: &egui::Context, preferred: Option<Vec2>, limit: Vec2) -> (Vec2, bool) {
    let fit = |size: Vec2| size.max(vec2(440., 340.)).min(limit);
    // Settings is a full masking page over the workspace, not a small
    // floating dialog: default to nearly the whole available area.
    let automatic = (limit * 0.96).min(vec2(1240., 860.));
    let idle = (fit(preferred.unwrap_or(automatic)), false);
    let Some(drag) = ctx.data(|data| data.get_temp::<ResizeDrag>(overlay_id())) else {
        return idle;
    };
    let (down, released, pointer) = ctx.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.pointer.interact_pos(),
        )
    });
    // Move and release can arrive together before egui has emitted a drag-start event.
    let captured = ctx
        .read_response(drag.handle)
        .is_some_and(|r| released || (down && r.is_pointer_button_down_on()));
    if !captured || released {
        ctx.data_mut(|data| data.remove::<ResizeDrag>(overlay_id()));
    }
    let Some(pointer) = pointer.filter(|_| captured) else {
        return idle;
    };

    // Both sides move around the fixed center. Never accumulate clamped frame deltas.
    let delta = (pointer - drag.origin) * drag.direction * 2.;
    let size = fit(drag.size + delta);
    if released && size != drag.size {
        let mut saved = preferred.unwrap_or(drag.size);
        if drag.direction.x != 0. {
            saved.x = size.x;
        }
        if drag.direction.y != 0. {
            saved.y = size.y;
        }
        restore_size(ctx, saved.into());
    }
    (size, true)
}

fn resize_handles(ui: &Ui, outer: Rect) {
    let id = overlay_id();
    let corner = (ui.max_rect().left() - outer.left()).min(18.);
    let span = |lo: f32, hi: f32, side: i8, diagonal: bool| {
        let reach = if diagonal { corner } else { 8. };
        match side {
            -1 => (lo - 2.)..=(lo + reach),
            1 => (hi - reach)..=(hi + 2.),
            _ => (lo + corner)..=(hi - corner),
        }
    };
    for (x, y) in [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ] {
        let (cursor, name) = match (x, y) {
            (_, 0) => (
                CursorIcon::ResizeHorizontal,
                tr!("Resize width", "调整宽度"),
            ),
            (0, _) => (CursorIcon::ResizeVertical, tr!("Resize height", "调整高度")),
            _ => {
                let cursor = if x == y {
                    CursorIcon::ResizeNwSe
                } else {
                    CursorIcon::ResizeNeSw
                };
                (cursor, tr!("Resize settings", "调整设置窗口大小"))
            }
        };
        let rect = Rect::from_x_y_ranges(
            span(outer.left(), outer.right(), x, y != 0),
            span(outer.top(), outer.bottom(), y, x != 0),
        );
        let handle = id.with(("resize", x, y));
        let response = ui
            .interact(rect, handle, Sense::CLICK | Sense::DRAG)
            .accessible_name(name)
            .on_hover_and_drag_cursor(cursor);
        if response.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_pressed())
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            let drag = ResizeDrag {
                handle,
                origin,
                size: outer.size(),
                direction: vec2(f32::from(x), f32::from(y)),
            };
            ui.ctx().data_mut(|data| data.insert_temp(id, drag));
        }
        if (x, y) == (1, 1) {
            let color = if response.hovered() || response.dragged() {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().weak_text_color()
            };
            let tip = outer.max - vec2(5., 5.);
            let grip = corner - 5.;
            for length in [grip * 0.5, grip] {
                ui.painter().line_segment(
                    [tip - vec2(length, 0.), tip - vec2(0., length)],
                    Stroke::new(1.5, color),
                );
            }
        }
    }
}

/// The host owns the backdrop and dismissal. Closing never commits a draft.
pub(crate) fn overlay(ctx: &egui::Context, body: impl FnOnce(&mut Ui)) -> bool {
    let viewport = ctx.content_rect();
    let mut bounds = viewport.shrink(12.);
    bounds.min.y += 44.; // The native title buttons remain above every modal.
    let preferred = saved_size(ctx).map(Vec2::from);
    let (size, resizing) = resize(ctx, preferred, bounds.size().max(Vec2::ZERO));
    let compact = size.x < 800. || size.y < 480.;
    let style = ctx.global_style();
    let frame = Frame::popup(&style)
        .corner_radius(12)
        .inner_margin(if compact { 12 } else { 18 })
        .stroke(style.visuals.window_stroke);
    let inner = (size - frame.total_margin().sum()).max(Vec2::ZERO);
    let id = overlay_id();
    // A center anchor would position this pass using the previous pass's size.
    let area = egui::Modal::default_area(id)
        .anchor(
            Align2::LEFT_TOP,
            bounds.center() - viewport.min - size * 0.5,
        )
        .constrain(false)
        .default_size(size);
    let modal = egui::Modal::new(id)
        .area(area)
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(if style.visuals.dark_mode {
            165
        } else {
            105
        }))
        .show(ctx, |ui| {
            ui.set_min_size(inner);
            ui.set_max_size(inner);
            let outer = frame.widget_rect(ui.max_rect());
            let close = ui
                .horizontal(|ui| {
                    ui.label(kit::emphasis(tr!("Settings", "设置"), 19.));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close =
                            kit::tool(ui, icons::X, tr!("Close settings", "关闭设置")).clicked();
                        if preferred.is_some()
                            && kit::tool(
                                ui,
                                icons::ARROW_COUNTER_CLOCKWISE,
                                tr!("Reset settings size", "恢复设置窗口大小"),
                            )
                            .clicked()
                        {
                            reset_size(ctx);
                        }
                        close
                    })
                    .inner
                })
                .inner;
            if !compact {
                ui.add_space(6.);
            }
            ui.separator();
            ui.add_space(if compact { 4. } else { 8. });
            // Keep the header and handles fixed even if a page's own controls cannot shrink.
            ScrollArea::both()
                .id_salt("settings-body")
                .auto_shrink([false, false])
                .min_scrolled_height(0.)
                .show(ui, body);
            resize_handles(ui, outer);
            close
        });
    !resizing && (modal.inner || (!modal.any_popup_open && modal.should_close()))
}

/// Holds transient page and form state. Keep the instance across tab or page switches.
#[derive(Default)]
pub struct Panel {
    page: Page,
    appearance_error: Option<String>,
    keyboard: keyboard::Keyboard,
}

impl Panel {
    /// Route directly to a category without discarding any pending edits.
    pub fn select(&mut self, page: Page) {
        if self.page != page {
            self.cancel_recording();
        }
        self.page = page;
    }

    pub(crate) fn cancel_recording(&mut self) {
        self.keyboard.cancel();
    }

    /// Settings owns the close-tab chord while open, except during recording or a menu.
    pub(crate) fn close_requested(&self, ctx: &egui::Context) -> bool {
        if self.keyboard.recording.is_some()
            || ctx.any_popup_open()
            || ctx.memory(|m| {
                m.top_modal_layer()
                    .is_some_and(|layer| layer.id != overlay_id())
            })
        {
            return false;
        }
        let close = Keymap::active(ctx).binding(Shortcut::CloseTab);
        shortcuts::take(ctx, |chord| {
            (Some(chord) == close || chord == Chord::new(egui::Key::Escape, egui::Modifiers::NONE))
                .then_some(())
        })
        .is_some()
    }

    /// Current settings category.
    pub fn page(&self) -> Page {
        self.page
    }

    /// Report the result of an immediate change. On failure the host keeps its prior values.
    pub fn finish_save(&mut self, result: Result<(), String>) {
        if self.page == Page::Keyboard {
            self.keyboard.error = result.err();
        } else {
            self.appearance_error = result.err();
        }
    }

    /// Emit a preference change on selection. The host reports the result via `finish_save`.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        appearance: Appearance,
        models: impl FnOnce(&mut Ui, Page),
    ) -> Option<Change> {
        let nav_height = (33. + ui.spacing().item_spacing.y) * Page::ALL.len() as f32 + 34.;
        if ui.available_width() >= 780. && ui.available_height() >= nav_height {
            let row = egui::UiBuilder::new()
                .max_rect(ui.available_rect_before_wrap())
                .layout(Layout::left_to_right(Align::Min));
            ui.scope_builder(row, |ui| {
                let spacing = ui.spacing().item_spacing.x;
                ui.spacing_mut().item_spacing.x = 18.;
                Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(8)
                    .inner_margin(Margin::same(7))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            ui.set_width(158.);
                            ui.set_min_height(ui.available_height());
                            for page in Page::ALL {
                                if page == Page::Keyboard {
                                    ui.add_space(3.);
                                    ui.separator();
                                    ui.add_space(3.);
                                }
                                self.nav_item(ui, page);
                            }
                        });
                    });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.x = spacing;
                    ui.set_width(ui.available_width());
                    ui.add_space(8.);
                    self.show_page(ui, appearance, models)
                })
                .inner
            })
            .inner
        } else {
            if ui.available_width() < 360. || ui.available_height() < 300. {
                kit::combo("settings-page")
                    .width(ui.available_width())
                    .selected_text(self.page.label())
                    .show_ui(ui, |ui| {
                        for page in Page::ALL {
                            self.nav_item(ui, page);
                        }
                    })
                    .response
                    .accessible_name(tr!("Settings category", "设置分类"));
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4., 3.);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    for page in Page::ALL {
                        let item = Button::selectable(self.page == page, page.label())
                            .min_size(vec2(0., 30.));
                        if ui.add(item).clicked() {
                            self.select(page);
                        }
                    }
                });
            }
            ui.add_space(6.);
            self.show_page(ui, appearance, models)
        }
    }

    fn nav_item(&mut self, ui: &mut Ui, page: Page) {
        if kit::nav_row(ui, self.page == page, page.icon(), page.label(), None).clicked() {
            self.select(page);
        }
    }

    fn show_page(
        &mut self,
        ui: &mut Ui,
        appearance: Appearance,
        models: impl FnOnce(&mut Ui, Page),
    ) -> Option<Change> {
        match self.page {
            Page::Appearance => {
                ScrollArea::vertical()
                    .id_salt("settings-appearance")
                    .auto_shrink([false, true])
                    .min_scrolled_height(0.)
                    .show(ui, |ui| {
                        let change = self.show_appearance(ui, appearance);
                        models(ui, Page::Appearance);
                        change
                    })
                    .inner
            }
            Page::Keyboard => self.keyboard.show(ui),
            Page::About => {
                ScrollArea::vertical()
                    .id_salt("settings-about")
                    .auto_shrink([false, true])
                    .min_scrolled_height(0.)
                    .show(ui, |ui| models(ui, Page::About));
                None
            }
            Page::Translation
            | Page::Models
            | Page::Library
            | Page::Privacy
            | Page::Output
            | Page::ProjectFolders
            | Page::Providers
            | Page::Extensions => {
                models(ui, self.page);
                None
            }
        }
    }

    fn show_appearance(&mut self, ui: &mut Ui, current: Appearance) -> Option<Change> {
        let mut draft = current;
        page_title(ui, Page::Appearance.label());
        if let Some(error) = self.appearance_error.as_deref() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.label(kit::emphasis(tr!("Theme", "主题"), 15.));
        ui.add_space(3.);
        let origin = theme_choices(ui, &mut draft.theme);
        ui.add_space(12.);
        let language = tr!("Display language", "界面语言");
        preference_row(ui, language, |ui| {
            kit::combo("settings-language")
                .width(148.)
                .selected_text(match draft.language {
                    Language::English => "English",
                    Language::SimplifiedChinese => "简体中文",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut draft.language, Language::English, "English");
                    ui.selectable_value(
                        &mut draft.language,
                        Language::SimplifiedChinese,
                        "简体中文",
                    );
                })
                .response
                .accessible_name(language);
        });
        if let Some(scale) = &mut draft.font_scale {
            let zoom = tr!("Interface scale", "界面缩放");
            preference_row(ui, zoom, |ui| {
                kit::combo("settings-scale")
                    .width(148.)
                    .selected_text(format!("{:.0}%", *scale * 100.))
                    .show_ui(ui, |ui| {
                        for (factor, label) in [
                            (0.8, "80%"),
                            (0.9, "90%"),
                            (1.0, "100%"),
                            (1.1, "110%"),
                            (1.25, "125%"),
                            (1.5, "150%"),
                            (1.75, "175%"),
                        ] {
                            ui.selectable_value(scale, factor, label);
                        }
                    })
                    .response
                    .accessible_name(zoom);
            });
        }
        text_preferences(ui, &mut draft);
        ui.add_space(12.);
        ui.checkbox(&mut draft.reduced_motion, tr!("Reduce motion", "减弱动效"))
            .on_hover_text(tr!(
                "Keep controls and page changes still.",
                "关闭切页、焦点和滚动过渡效果。"
            ));
        (draft != current).then_some(Change::Appearance(draft, origin))
    }
}

fn text_preferences(ui: &mut Ui, draft: &mut Appearance) {
    ui.add_space(12.);
    ui.label(kit::emphasis(tr!("Typography", "字体与阅读"), 15.));
    let family = tr!("Font family", "界面字体");
    let face = if draft.face.available(ui.ctx()) {
        draft.face
    } else {
        Face::Windows
    };
    preference_row(ui, family, |ui| {
        kit::combo("settings-face")
            .width(148.)
            .selected_text(face.label())
            .show_ui(ui, |ui| {
                for choice in Face::ALL {
                    if choice.available(ui.ctx()) {
                        ui.selectable_value(&mut draft.face, choice, choice.label());
                    }
                }
            })
            .response
            .accessible_name(family);
    });
    if face != draft.face {
        kit::muted(
            ui,
            tr!(
                "The saved font is unavailable. Using Windows fonts.",
                "原字体不可用，当前使用 Windows 系统字体。"
            ),
        );
    }
    let size = tr!("Reading size", "阅读字号");
    preference_row(ui, size, |ui| {
        let label = |size: Reading| match size {
            Reading::Compact => tr!("15 · Compact", "15 · 紧凑"),
            Reading::Standard => tr!("16 · Standard", "16 · 标准"),
            Reading::Large => tr!("18 · Large", "18 · 大号"),
            Reading::ExtraLarge => tr!("20 · Extra large", "20 · 加大"),
        };
        kit::combo("settings-reading")
            .width(148.)
            .selected_text(label(draft.reading))
            .show_ui(ui, |ui| {
                for choice in Reading::ALL {
                    ui.selectable_value(&mut draft.reading, choice, label(choice));
                }
            })
            .response
            .accessible_name(size);
    });
    ui.add_space(6.);
    let ink = ui.visuals().text_color();
    let size = draft.reading;
    let mut sample = egui::text::LayoutJob::default();
    let text = tr!(
        "Research notes · HNSW\nCompare recall and latency under the same workload.",
        "研究记录 · HNSW\n在相同负载下，比较召回率与查询延迟。"
    );
    sample.append(
        text,
        0.,
        egui::TextFormat {
            font_id: FontId::proportional(size.size()),
            line_height: Some(size.line()),
            color: ink,
            ..Default::default()
        },
    );
    sample.append(
        "\nRecall@10   p95   0 O   1 l I",
        0.,
        egui::TextFormat {
            font_id: FontId::monospace(size.code()),
            line_height: Some(size.line()),
            color: ink,
            ..Default::default()
        },
    );
    Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(sample).wrap().selectable(true));
        });
    kit::muted(
        ui,
        tr!(
            "Reading size changes discussions and research documents independently of interface scale.",
            "阅读字号只调整对话与研究文档，不放大侧栏和工具条。"
        ),
    );
    ui.add_space(8.);
}

fn page_title(ui: &mut Ui, title: &str) {
    ui.label(kit::emphasis(title, 18.));
    ui.add_space(10.);
}

fn preference_row(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.separator();
    ui.add_space(6.);
    let text = kit::emphasis(label, 14.);
    if ui.available_width() < kit::text_width(ui, text.clone()) + 164. {
        ui.label(text);
        control(ui);
    } else {
        ui.horizontal(|ui| {
            ui.label(text);
            ui.with_layout(Layout::right_to_left(Align::Center), control);
        });
    }
    ui.add_space(6.);
}

fn theme_choices(ui: &mut Ui, choice: &mut ThemePreference) -> Option<egui::Pos2> {
    let options = [
        (ThemePreference::System, tr!("System", "跟随系统")),
        (ThemePreference::Light, tr!("Light", "浅色")),
        (ThemePreference::Dark, tr!("Dark", "深色")),
    ];
    ui.columns(3, |cells| {
        let mut origin = None;
        for (cell, (theme, label)) in cells.iter_mut().zip(options) {
            let selected = *choice == theme;
            let accent = cell.visuals().hyperlink_color;
            let edge = cell.visuals().window_stroke;
            let height = (cell.available_width() * 0.42).clamp(46., 92.);
            let mut button = Button::selectable(selected, "")
                .min_size(vec2(cell.available_width(), height + 42.))
                .frame_when_inactive(true)
                .fill(if selected {
                    cell.visuals().selection.bg_fill
                } else {
                    cell.visuals().window_fill
                })
                .corner_radius(8);
            button = button.stroke(if selected {
                Stroke::new(1., accent)
            } else {
                edge
            });
            let response = cell.add(button).accessible_name(label);
            let rect = response.rect;
            let mut preview = rect.shrink(7.);
            preview.set_height(height);
            paint_preview(cell, preview, theme);
            let painter = cell.painter();
            if !selected && (response.has_focus() || response.hovered()) {
                painter.rect_stroke(rect, 8, Stroke::new(1., accent), StrokeKind::Inside);
            }
            let color = if selected {
                accent
            } else {
                cell.visuals().text_color()
            };
            painter.text(
                pos2(rect.center().x, rect.bottom() - 18.),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(14.),
                color,
            );
            if selected {
                let dot = preview.right_top() + vec2(-13., 13.);
                painter.circle_filled(dot, 9., accent);
                let tick = Stroke::new(1.7, cell.visuals().window_fill);
                let joint = dot + vec2(-1., 3.);
                painter.line_segment([dot + vec2(-4., 0.), joint], tick);
                painter.line_segment([joint, dot + vec2(4., -3.)], tick);
            }
            if !selected && response.clicked() {
                *choice = theme;
                let pointer = cell.input(|i| {
                    if i.pointer.primary_released() {
                        i.pointer.interact_pos()
                    } else {
                        None
                    }
                });
                origin = Some(pointer.unwrap_or_else(|| rect.center()));
            }
        }
        origin
    })
}

// Draw one miniature workspace, clipping the two palettes at the midpoint for System.
fn paint_preview(ui: &Ui, rect: Rect, theme: ThemePreference) {
    for dark in [false, true] {
        let mut clip = rect;
        match theme {
            ThemePreference::System if dark => clip.min.x = rect.center().x,
            ThemePreference::System => clip.max.x = rect.center().x,
            ThemePreference::Light if dark => continue,
            ThemePreference::Dark if !dark => continue,
            _ => {}
        }
        let painter = ui.painter_at(clip);
        let gray = |day, night| Color32::from_gray(if dark { night } else { day });
        let block = |x: f32, y: f32, w: f32, h: f32, color| {
            let origin = rect.min + vec2(x * rect.width(), y * rect.height());
            let size = vec2(w * rect.width(), h * rect.height());
            painter.rect_filled(Rect::from_min_size(origin, size), 2, color);
        };
        painter.rect_filled(rect, 6, gray(231, 45));
        block(0.27, 0.15, 0.66, 0.71, gray(255, 68));
        block(0.06, 0.23, 0.15, 0.08, gray(151, 176));
        block(0.06, 0.41, 0.12, 0.05, gray(191, 107));
        block(0.06, 0.56, 0.14, 0.05, gray(191, 107));
        block(0.33, 0.28, 0.26, 0.08, gray(95, 226));
        for (y, width) in [(0.49, 0.53), (0.60, 0.48), (0.71, 0.31)] {
            block(0.33, y, width, 0.04, gray(202, 144));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};

    struct View {
        bounds: Rect,
        cursor: egui::CursorIcon,
        closed: bool,
    }

    fn draw(ctx: &Context, size: egui::Vec2, events: Vec<Event>) -> View {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut closed = false;
        let output = ctx.run_ui(input, |ui| {
            let behind = ui.put(screen, Button::new("Library"));
            assert!(!behind.is_pointer_button_down_on() && !behind.clicked());
            closed = overlay(ui.ctx(), |ui| {
                // Long settings must not grow the frame past its handles.
                ScrollArea::vertical().show(ui, |ui| ui.set_min_height(1500.));
            });
        });
        let cursor = output.platform_output.cursor_icon;
        output.drop_without_applying_deltas();
        let bounds = ctx.memory(|m| m.area_rect(overlay_id())).unwrap();
        View {
            bounds,
            cursor,
            closed,
        }
    }

    fn pointer(pos: egui::Pos2, pressed: Option<bool>) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            });
        }
        events
    }

    #[test]
    fn backdrop_dismisses_without_clicking_through_or_closing_inside() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let outside = pos2(18., 120.);
        let inside = pos2(650., 390.);
        let run = |pos, pressed| draw(&ctx, vec2(1100., 780.), pointer(pos, pressed)).closed;
        for _ in 0..2 {
            assert!(!run(inside, None));
        }
        assert!(!run(inside, Some(true)));
        assert!(!run(inside, Some(false)));
        assert!(!run(outside, Some(true)));
        assert!(run(outside, Some(false)));
    }

    #[test]
    fn corner_tracks_the_press_through_release_and_reopens_at_the_chosen_size() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let screen = vec2(1600., 1080.);
        let drag = |pos, pressed| {
            let view = draw(&ctx, screen, pointer(pos, pressed));
            assert!(!view.closed, "resizing dismissed settings");
            view
        };
        draw(&ctx, screen, vec![]);
        let initial = draw(&ctx, screen, vec![]).bounds;
        let grip = initial.max - vec2(10., 10.);
        assert_eq!(drag(grip, None).cursor, egui::CursorIcon::ResizeNwSe);
        drag(grip, Some(true));
        let delta = vec2(60., 48.);
        assert_eq!(drag(grip + delta, None).bounds, initial.expand2(delta));
        assert_eq!(saved_size(&ctx), None);
        let final_delta = vec2(45., 40.);
        let resized = drag(grip + final_delta, Some(false)).bounds;
        assert_eq!(resized, initial.expand2(final_delta));
        assert_eq!(saved_size(&ctx), Some(resized.size().into()));

        let escape = Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert!(draw(&ctx, screen, vec![escape]).closed);
        ctx.run_ui(RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        assert_eq!(draw(&ctx, screen, vec![]).bounds, resized);
        reset_size(&ctx);
        assert_eq!(draw(&ctx, screen, vec![]).bounds, initial);
        assert_eq!(saved_size(&ctx), None);
    }

    #[test]
    fn edge_capture_clamps_without_drift_or_overwriting_a_larger_preference() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        restore_size(&ctx, [900., 600.]);
        let screen = vec2(1280., 840.);
        let drag = |pos, pressed| {
            let view = draw(&ctx, screen, pointer(pos, pressed));
            assert!(!view.closed, "edge release dismissed settings");
            view
        };
        draw(&ctx, screen, vec![]);
        let initial = draw(&ctx, screen, vec![]).bounds;
        assert_eq!(initial.size(), vec2(900., 600.));
        let right = initial.right_center() - vec2(2., 0.);
        assert_eq!(drag(right, None).cursor, egui::CursorIcon::ResizeHorizontal);
        drag(right, Some(true));
        let smallest = drag(initial.center() - vec2(10., 10.), None).bounds;
        assert!(smallest.width() >= 400. && smallest.width() < initial.width());
        assert_eq!(smallest.height(), initial.height());
        let back = right - vec2(80., 100.);
        drag(back, None);
        let narrow = drag(back, Some(false)).bounds;
        assert_eq!(narrow.size(), vec2(740., 600.));

        let bottom = narrow.center_bottom() - vec2(0., 2.);
        assert_eq!(drag(bottom, None).cursor, egui::CursorIcon::ResizeVertical);
        drag(bottom, Some(true));
        let outside = pos2(120., screen.y - 1.);
        drag(outside, None);
        let tall = drag(outside, Some(false)).bounds;
        assert_eq!(tall.width(), narrow.width());
        assert!(tall.height() > narrow.height() && tall.top() >= 44. && tall.bottom() < screen.y);
        let saved = saved_size(&ctx).unwrap();
        let small = draw(&ctx, vec2(380., 310.), vec![]).bounds;
        assert!(small.top() >= 44. && small.bottom() < 310.);
        assert!(small.left() > 0. && small.right() < 380.);
        assert_eq!(saved_size(&ctx), Some(saved));
        assert_eq!(draw(&ctx, screen, vec![]).bounds, tall);

        // A quick drag may deliver its only move with the release.
        let left = tall.left_center() + vec2(2., 0.);
        drag(left, Some(true));
        let wider = drag(left - vec2(20., 0.), Some(false)).bounds;
        assert_eq!(wider, tall.expand2(vec2(20., 0.)));
    }

    #[test]
    fn settings_categories_stay_readable_without_a_wide_sidebar() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = Panel::default();
        let appearance = Appearance {
            language: Language::current(),
            theme: ThemePreference::System,
            font_scale: Some(1.),
            face: Face::Windows,
            reading: Reading::Standard,
            reduced_motion: false,
        };
        for width in [450., 900.] {
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| {
                panel.show(ui, appearance, |_, _| {});
            });
            for page in Page::ALL {
                scene.full_text(page.label());
            }
        }
    }

    #[test]
    fn model_pages_keep_scroll_space_and_do_not_apply_appearance_edits() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let current = Appearance {
            language: Language::English,
            theme: ThemePreference::System,
            font_scale: Some(1.75),
            face: Face::Windows,
            reading: Reading::Standard,
            reduced_motion: false,
        };
        let mut panel = Panel::default();
        for (size, page) in [
            (vec2(1280., 800.), Page::Translation),
            (vec2(480., 340.), Page::Models),
            (vec2(480., 340.), Page::Translation),
            (vec2(340., 340.), Page::Models),
            (vec2(340., 340.), Page::Output),
        ] {
            panel.select(page);
            let mut pane = None;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |root| {
                overlay(root.ctx(), |ui| {
                    let change = panel.show(ui, current, |ui, actual| {
                        pane = Some((actual, ui.available_size()));
                    });
                    assert!(change.is_none());
                });
            });
            output.drop_without_applying_deltas();
            let (actual, available) = pane.expect("missing model page");
            assert_eq!(actual, page);
            assert!(available.x >= size.x.min(880.) - 220.);
            assert!(available.x < size.x && available.y > size.y * 0.4);
        }
    }

    #[test]
    fn theme_click_emits_once_at_pointer_and_failed_save_requires_a_new_click() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let current = Appearance {
            language: Language::English,
            theme: ThemePreference::Light,
            font_scale: Some(1.25),
            face: Face::Windows,
            reading: Reading::Standard,
            reduced_motion: false,
        };
        let dark = Appearance {
            theme: ThemePreference::Dark,
            ..current
        };
        let mut panel = Panel::default();
        let frame = |panel: &mut Panel, saved, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 480.))),
                events,
                ..Default::default()
            };
            let mut change = None;
            ctx.run_ui(input, |ui| {
                if let Some(event) = panel.show_page(ui, saved, |_, _| {}) {
                    assert!(change.replace(event).is_none());
                }
            })
            .drop_without_applying_deltas();
            change
        };
        assert!(frame(&mut panel, current, vec![]).is_none());
        // Off-center in the third theme card.
        let at = pos2(546., 136.);
        let click = |panel: &mut Panel, saved| {
            assert!(frame(panel, saved, pointer(at, Some(true))).is_none());
            frame(panel, saved, pointer(at, Some(false)))
        };
        let Some(Change::Appearance(next, origin)) = click(&mut panel, current) else {
            panic!("expected an appearance preference");
        };
        assert_eq!(next, dark);
        assert_eq!(origin, Some(at));
        panel.finish_save(Err("Access denied".into()));
        for page in [
            Page::Appearance,
            Page::Translation,
            Page::Models,
            Page::Appearance,
        ] {
            panel.select(page);
            assert!(frame(&mut panel, current, vec![]).is_none());
        }
        assert_eq!(panel.appearance_error.as_deref(), Some("Access denied"));
        let Some(Change::Appearance(retry, _)) = click(&mut panel, current) else {
            panic!("expected a fresh appearance preference");
        };
        assert_eq!(retry, dark);
        panel.finish_save(Ok(()));
        assert!(panel.appearance_error.is_none());
        assert!(frame(&mut panel, dark, vec![]).is_none());
        assert!(click(&mut panel, dark).is_none());
    }
}
