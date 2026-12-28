use super::*;
use rd_core::{Disclosure, ProviderKind};
use rd_models::{Registry, catalog::TranslationPreset};

pub(super) fn model_name<'a>(route: &'a RouteSnapshot, registry: Option<&'a Registry>) -> &'a str {
    if route.kind != ProviderKind::ManagedGguf {
        return &route.model_id;
    }
    if let Some(preset) = TranslationPreset::for_route(route) {
        return preset.name();
    }
    // Imported weights have an internal, digest-based model ID. Only use an exact provider match.
    registry
        .and_then(|r| r.check(route).ok())
        .map_or(tr!("Local model", "本机模型"), |provider| {
            provider.label.as_str()
        })
}

pub(super) fn correction_batch(
    block: &Block,
    record: Option<&rd_reader::Translation>,
) -> Option<Batch> {
    let record = record.filter(|r| r.complete() && block.translatable())?;
    Some(Batch {
        current: record.page,
        selected: Some(block.id),
        extent: Extent::Selection,
        force: true,
    })
}

fn scan_page(layout: Option<&PageLayout>, busy: bool) -> std::result::Result<u32, &'static str> {
    let page = layout.ok_or_else(|| {
        tr!(
            "The page is not ready for OCR.",
            "当前页尚未就绪，暂时无法识别。"
        )
    })?;
    if !page.blocks.is_empty() {
        return Err(tr!(
            "This page already has text or marked regions. OCR is only available on scans without text.",
            "本页已有文字或手工标记的区域。仅无文字的扫描页可用 OCR。"
        ));
    }
    if busy {
        return Err(tr!(
            "Finish or cancel the current task before using OCR.",
            "请先完成或取消当前任务，再识别扫描页。"
        ));
    }
    Ok(page.page)
}

fn local_program(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && rd_platform::open_local_file(path).is_ok()
}

pub(super) fn managed_disclosure(effect: &Effect) -> Option<&Disclosure> {
    match effect {
        Effect::Send(d) if d.route.kind == ProviderKind::ManagedGguf && !d.requests.is_empty() => {
            Some(d)
        }
        _ => None,
    }
}

fn confirm_local(
    ui: &mut Ui,
    icon: &'static str,
    title: &str,
    approve: &str,
    details: impl FnOnce(&mut Ui),
) -> Option<Decision> {
    kit::heading(ui, icon, title);
    ScrollArea::vertical()
        .id_salt("reader-local-review")
        .max_height(ui.ctx().content_rect().height() * 0.5)
        .show(ui, details);
    ui.add_space(8.);
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr!("Cancel", "取消")).clicked() {
            Some(Decision::Reject)
        } else if kit::primary(ui, icon, approve).clicked() {
            Some(Decision::Approve)
        } else {
            None
        }
    })
    .inner
}

#[derive(PartialEq, Eq)]
enum SearchAction {
    None,
    Reset,
    Find,
}

fn search_field(ui: &mut Ui, query: &mut String, searching: bool) -> SearchAction {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.;
        ui.spacing_mut().button_padding.x = 5.;
        let hint = tr!("Find in both", "双语查找");
        let width = (ui.available_width() - 68.).max(36.);
        let edit = ui
            .add_sized(
                [width, 31.],
                TextEdit::singleline(query)
                    .hint_text(hint)
                    .desired_width(width)
                    .align(egui::Align2::LEFT_CENTER),
            )
            .accessible_name(tr!("Find in either language", "查找原文或译文"));
        let submit = edit.lost_focus()
            && !crate::ui::shell::ime_busy(ui)
            && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let action = if searching && !edit.changed() {
            if kit::tool(ui, icons::STOP, tr!("Stop search", "停止查找")).clicked() {
                SearchAction::Reset
            } else {
                SearchAction::None
            }
        } else {
            let enabled = !query.trim().is_empty();
            let button = ui
                .add_enabled_ui(enabled, |ui| kit::tool(ui, icons::MAGNIFYING_GLASS, hint))
                .inner;
            if enabled && (submit || button.clicked()) {
                SearchAction::Find
            } else if edit.changed() {
                SearchAction::Reset
            } else {
                SearchAction::None
            }
        };
        if ui
            .add_enabled_ui(!query.is_empty(), |ui| {
                kit::tool(ui, icons::X, tr!("Clear search", "清空查找"))
            })
            .inner
            .clicked()
        {
            query.clear();
            edit.request_focus();
            SearchAction::Reset
        } else {
            action
        }
    })
    .inner
}

impl Screen {
    pub(super) fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let popup_open = egui::Popup::is_any_open(ui.ctx());
        let bar = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(5, 4));
        bar.show(ui, |ui| {
            self.title_row(ui, cx);
            self.toolbar(ui, cx);
        });
        ui.separator();
        // Keep the page origin stable while dragging or double-clicking a passage.
        if self.book.session.selection.is_some() {
            egui::Panel::bottom("reader-selection")
                .resizable(false)
                .frame(bar.fill(ui.visuals().faint_bg_color).corner_radius(7))
                .show(ui, |ui| self.quick_actions(ui, cx));
        }
        if let Some(activity) = &self.busy {
            let width = (ui.available_width() * 0.24).clamp(80., 220.);
            let cancel = ui.horizontal_wrapped(|ui| {
                if activity.paused() {
                    ui.label(kit::icon(icons::PAUSE_CIRCLE));
                    ui.label(tr!("Paused · finishing active passages", "已暂停派发，正在处理的段落仍会保存"));
                } else if activity.review.is_some() {
                    ui.label(tr!("Awaiting review", "等待核对"));
                } else {
                    ui.spinner();
                    ui.label((activity.label)());
                }
                if let Some(p) = activity.progress {
                    ui.add(egui::ProgressBar::new(p.done as f32 / p.total as f32)
                        .desired_width(width).desired_height(8.));
                    ui.label(p.summary()).on_hover_text(tr!(
                        "Only saved translations that passed validation count toward this approved batch.",
                        "按本次批准的全部段落统计，仅计入已保存且通过校验的译文。"
                    ));
                } else if let Some((done, total)) = activity.prepared {
                    ui.label(trf!("{done}/{total} pages scanned", "已整理 {done}/{total} 页"));
                }
                !activity.translation.is_some_and(|(scope, _)| scope == Extent::Document)
                    && kit::action(ui, icons::STOP, tr!("Cancel", "取消")).clicked()
            }).inner;
            if cancel {
                self.interrupted(cx, DeskError::Cancelled);
            }
        } else if !self.notice.is_empty()
            && self.page_error.as_ref() != Some(&self.notice)
            && !matches!(self.drawer, Some(Drawer::Scan | Drawer::Glossary))
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(&self.notice);
                if kit::tool(ui, icons::X, tr!("Dismiss", "收起提示")).clicked() {
                    self.notice.clear();
                }
            });
        } else if (self.book.session.mode != Mode::Original
            || !self.book.cache.history().is_empty())
            && let Some(canvas) = &mut self.canvas
        {
            let p = canvas.coverage(&self.book, self.route.as_ref());
            if p.total > p.done
                && (self.book.session.mode != Mode::Original || p.done + p.flagged > 0)
            {
                ui.horizontal_wrapped(|ui| {
                    if p.done + p.flagged == 0 {
                        ui.label(tr!(
                            "No translation for this page with the current settings.",
                            "本页暂无当前配置的译文。"
                        ));
                    } else {
                        ui.label(trf!(
                            "Saved on this page · {}",
                            "本页缓存 · {}",
                            p.summary()
                        ));
                    }
                    if p.flagged != 0 {
                        let hint = if self.book.session.mode == Mode::Original {
                            tr!(
                                "Switch to Side by side to review.",
                                "切换到“对照”核对标记段落。"
                            )
                        } else {
                            tr!(
                                "Select orange underlines to review.",
                                "点击橙色下划线段落核对。"
                            )
                        };
                        ui.colored_label(ui.visuals().warn_fg_color, hint);
                    }
                });
            }
        }
        if !popup_open
            && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()))
            && !ui.ctx().egui_wants_keyboard_input()
            && self.drawer.is_none()
            && self.busy.as_ref().is_none_or(|b| b.review.is_none())
        {
            if ui.input(|i| i.key_pressed(egui::Key::PageDown)) {
                self.turn(cx, 1);
            } else if ui.input(|i| i.key_pressed(egui::Key::PageUp)) {
                self.turn(cx, -1);
            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.book.session.selection = None;
                self.source_checked.selection_changed(None);
                self.dirty();
            }
        }
        if let Some(canvas) = &mut self.canvas {
            let location = |a: &rd_reader::Anchor| {
                (
                    a.block,
                    a.boxes.first().copied(),
                    a.boxes.last().copied(),
                    a.boxes.len(),
                )
            };
            let before = self.book.session.selection.as_ref().map(location);
            let turns = discussions::Turns::load(ui.ctx(), cx, &self.book);
            let interaction =
                canvas.show(ui, &mut self.book, self.tool, self.route.as_ref(), &turns);
            if !interaction.discussions.is_empty() {
                self.links.focus(interaction.discussions);
                ui.ctx().request_repaint();
            }
            if interaction.changed {
                self.dirty();
                self.source_checked
                    .selection_changed(self.book.session.selection.as_ref());
                if self.book.session.selection.as_ref().map(location) != before {
                    self.note.clear();
                    self.prompt.clear();
                    self.correction = None;
                    if matches!(self.drawer, Some(Drawer::Proofread | Drawer::Layout)) {
                        self.drawer = None;
                    }
                }
            }
            if let Some(tile) = interaction.detail {
                self.link.job(cx).tile(self.book.file.clone(), tile);
            }
            if interaction.turn != 0 {
                self.turn(cx, interaction.turn);
            }
            if interaction.expand {
                self.drawer = Some(Drawer::Details);
            }
            if let Some(id) = interaction.promote {
                if let Some(activity) = &self.busy
                    && activity.translation.is_some()
                {
                    *activity.job.promote.lock().expect("translation priority") = Some(id);
                    cx.status(tr!(
                        "This passage will be next if it is in the approved scope.",
                        "如该段在已批准的范围内，将排在下一位"
                    ));
                } else {
                    self.drawer = Some(Drawer::Details);
                }
            }
        } else if let Some(error) = &self.page_error {
            ui.label(error);
            if kit::action(
                ui,
                icons::ARROW_CLOCKWISE,
                tr!("Reload page", "重新读取这一页"),
            )
            .clicked()
            {
                self.load(cx, true);
            }
        } else {
            ui.spinner();
            ui.label(tr!("Rendering page…", "正在绘制原页…"));
        }
        self.window(ui.ctx(), cx);
    }

    /// Slim top cluster: outline, side-by-side toggle, back home, then the
    /// paper title (the tab strip already owns the window-level chrome).
    fn title_row(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2., 4.);
            if kit::tool(ui, icons::BOOKS, tr!("Outline & find", "目录与查找")).clicked() {
                cx.emit(crate::desk::Intent::ToggleOutline);
            }
            let duet_ready =
                self.book.session.mode != Mode::Original || !self.book.cache.history().is_empty();
            let duet = ui
                .add_enabled_ui(duet_ready, |ui| {
                    kit::tool(ui, icons::COLUMNS, tr!("Side by side", "对照"))
                })
                .inner
                .on_hover_text(if duet_ready {
                    tr!(
                        "Show original and translation side by side",
                        "左右对照原文与译文"
                    )
                } else {
                    tr!(
                        "Translate a passage first, then compare side by side",
                        "先翻译至少一段，再左右对照"
                    )
                });
            if duet.clicked() && self.book.session.mode != Mode::Duet {
                self.book.session.mode = Mode::Duet;
                self.dirty();
                let _ = cx.record_preference("reader_mode", "duet");
            }
            if kit::tool(ui, icons::HOUSE, tr!("Back to library", "返回文献库")).clicked() {
                cx.emit(crate::desk::Intent::Navigate(
                    crate::ui::shell::Section::Library,
                ));
            }
            ui.add_space(6.);
            let title = self.title.clone();
            ui.add(
                egui::Label::new(kit::emphasis(title.clone(), 14.))
                    .truncate()
                    .selectable(false),
            )
            .on_hover_text(title);
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let width = ui.available_width();
        let zoom = self.book.session.mode != Mode::Translation;
        let separate_zoom = zoom && width < 390.;
        let inline = width >= if zoom { 745. } else { 580. };
        let compact = width < 535. || (inline && width < 980.);
        ui.spacing_mut().item_spacing = egui::vec2(4., 4.);
        ui.spacing_mut().button_padding.x = 5.;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.horizontal_wrapped(|ui| {
            self.page_controls(ui, cx, compact);
            if zoom && !separate_zoom {
                ui.add_space(8.);
                self.zoom_controls(ui, compact);
            }
            if inline {
                ui.add_space(8.);
                self.reading_controls(ui, cx);
            }
        });
        if separate_zoom {
            ui.horizontal_wrapped(|ui| self.zoom_controls(ui, false));
        }
        if !inline {
            ui.horizontal_wrapped(|ui| self.reading_controls(ui, cx));
        }
    }

    fn page_controls(&mut self, ui: &mut Ui, cx: &mut Desk, compact: bool) {
        let count = self.book.file.doc.pages;
        let current = self.book.session.view.page;
        let contents = if compact {
            kit::tool(
                ui,
                icons::LIST_MAGNIFYING_GLASS,
                tr!("Outline and bilingual search", "目录与双语查找"),
            )
        } else {
            kit::action(
                ui,
                icons::LIST_MAGNIFYING_GLASS,
                tr!("Outline & find", "目录与查找"),
            )
            .on_hover_text(tr!("Outline and bilingual search", "目录与双语查找"))
        };
        if contents.clicked() {
            cx.emit(crate::desk::Intent::ToggleOutline);
        }
        if ui
            .add_enabled_ui(current > 1, |ui| {
                kit::tool(ui, icons::CARET_LEFT, tr!("Previous page", "上一页"))
            })
            .inner
            .clicked()
        {
            self.turn(cx, -1);
        }
        let page = ui
            .add(
                egui::DragValue::new(&mut self.page_input)
                    .range(1..=count)
                    .speed(0.2),
            )
            .accessible_name(tr!("Page number", "页码"))
            .on_hover_text(tr!(
                "Drag to turn pages or enter a page number and press Enter.",
                "拖动翻页，或输入页码后按 Enter"
            ));
        ui.weak(trf!("/ {count}", "/ {count} 页"));
        if (self.page_input != current
            && kit::tool(
                ui,
                icons::ARROW_BEND_DOWN_RIGHT,
                tr!("Go to page", "跳转到输入页码"),
            )
            .clicked())
            || page.drag_stopped()
            || (page.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            self.goto(cx, self.page_input, vec![]);
        }
        if ui
            .add_enabled_ui(current < count, |ui| {
                kit::tool(ui, icons::CARET_RIGHT, tr!("Next page", "下一页"))
            })
            .inner
            .clicked()
        {
            self.turn(cx, 1);
        }
    }

    fn zoom_controls(&mut self, ui: &mut Ui, compact: bool) {
        if kit::tool(ui, icons::MAGNIFYING_GLASS_MINUS, tr!("Zoom out", "缩小")).clicked() {
            self.zoom(1.0 / 1.2);
        }
        if !compact {
            let mut zoom = self.book.session.view.zoom;
            let slider = ui
                .add_sized(
                    [104., 28.],
                    egui::Slider::new(&mut zoom, 0.4..=4.0).show_value(false),
                )
                .accessible_name(tr!("Zoom", "缩放"));
            if slider.changed() && zoom > 0. {
                let factor = zoom / self.book.session.view.zoom;
                self.zoom(factor);
            }
        }
        ui.add_sized(
            [46., 28.],
            egui::Label::new(kit::emphasis(
                format!("{:.0}%", self.book.session.view.zoom * 100.),
                14.,
            )),
        );
        if kit::tool(ui, icons::MAGNIFYING_GLASS_PLUS, tr!("Zoom in", "放大")).clicked() {
            self.zoom(1.2);
        }
        let fit = if compact {
            kit::tool(
                ui,
                icons::ARROWS_OUT_LINE_HORIZONTAL,
                tr!("Fit width", "适宽"),
            )
        } else {
            kit::action(
                ui,
                icons::ARROWS_OUT_LINE_HORIZONTAL,
                tr!("Fit width", "适宽"),
            )
        };
        if fit.clicked() {
            self.book.session.view.zoom = 1.0;
            self.book.session.view.x_fraction = 0.0;
            self.dirty();
        }
    }

    fn translation_button(&mut self, ui: &mut Ui, cx: &mut Desk, target: TargetLanguage) {
        let activity = self.busy.as_ref().filter(|a| {
            a.translation
                .is_some_and(|(extent, _)| extent == Extent::Document)
        });
        let paused = activity.is_some_and(Activity::paused);
        let running = activity.is_some();
        let (icon, label) = if paused {
            (icons::PLAY, tr!("Resume", "继续翻译"))
        } else if running {
            (icons::PAUSE, tr!("Pause", "暂停翻译"))
        } else {
            (icons::TRANSLATE, tr!("Translate", "翻译"))
        };
        let tip = if paused {
            tr!(
                "Continue the current translation queue.",
                "继续当前整篇翻译队列。"
            )
            .to_owned()
        } else if running {
            tr!(
                "Pause after the passages currently in progress.",
                "完成正在处理的段落后暂停，不再派发新段落。"
            )
            .to_owned()
        } else {
            trf!(
                "Translate all {} pages into {}. Completed passages are reused.",
                "将全文 {} 页译为{}，自动跳过已完成的段落。",
                self.book.file.doc.pages,
                target.label()
            )
        };
        let enabled = self.busy.is_none() || running;
        if ui
            .add_enabled_ui(enabled, |ui| kit::primary(ui, icon, label))
            .inner
            .on_hover_text(tip)
            .clicked()
        {
            if let Some(tx) = activity.and_then(|a| a.job.pause.as_ref()) {
                tx.send_replace(!paused);
                ui.ctx().request_repaint();
            } else {
                self.translate_document(cx, false);
            }
        }
        if running || (!self.book.cache.history().is_empty() && self.busy.is_none()) {
            let more = kit::tool(
                ui,
                icons::CARET_DOWN,
                tr!("Translation actions", "翻译操作"),
            );
            egui::Popup::menu(&more).show(|ui| {
                if running
                    && kit::action(ui, icons::STOP, tr!("Stop translation", "终止翻译")).clicked()
                {
                    ui.close();
                    self.interrupted(cx, DeskError::Cancelled);
                }
                if kit::action(
                    ui,
                    icons::ARROWS_CLOCKWISE,
                    tr!("Retranslate entire paper", "重新翻译全文"),
                )
                .on_hover_text(tr!(
                    "Keep previous versions in history and request every passage again.",
                    "保留历史版本，重新翻译每一段。"
                ))
                .clicked()
                {
                    ui.close();
                    self.stop(cx);
                    self.translate_document(cx, true);
                }
            });
        }
    }

    fn reading_controls(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let current_mode = self.book.session.mode;
        let remaining = ui.available_size_before_wrap().x;
        let mode_label = |mode| match mode {
            Mode::Original => tr!("Original", "原文"),
            Mode::Duet => tr!("Side by side", "对照"),
            Mode::Translation => tr!("Translation", "译文"),
        };
        let target = self.book.cache.language();
        let show_modes = current_mode != Mode::Original || !self.book.cache.history().is_empty();
        let inline_modes = show_modes && remaining > 410. && {
            let width: f32 = [Mode::Original, Mode::Duet, Mode::Translation]
                .into_iter()
                .map(|mode| kit::text_width(ui, egui::RichText::new(mode_label(mode))) + 38.)
                .sum();
            remaining >= width + 255.
        };
        let mut modes = |ui: &mut Ui| {
            for (mode, glyph) in [
                (Mode::Original, icons::FILE_TEXT),
                (Mode::Duet, icons::COLUMNS),
                (Mode::Translation, icons::GLOBE),
            ] {
                let active = current_mode == mode;
                if kit::choice(ui, active, glyph, mode_label(mode)).clicked() && !active {
                    self.book.session.mode = mode;
                    self.dirty();
                    let _ = cx.record_preference(
                        "reader_mode",
                        crate::flow::memory::reader_mode_token(mode),
                    );
                }
            }
        };
        if show_modes {
            if !inline_modes {
                kit::combo("reader-mode")
                    .width(108.)
                    .selected_text(mode_label(current_mode))
                    .show_ui(ui, modes);
            } else {
                modes(ui);
            }
            ui.add_space(4.0);
        }
        self.translation_button(ui, cx, target);
        let space = ui.available_size_before_wrap().x;
        let show_tools = space >= 230.;
        let show_reference = space >= 340.;
        let show_model = space >= 130.;
        if show_tools {
            ui.add_space(6.);
            self.selection_tools(ui, false);
        }
        if show_reference {
            self.reference_tools(ui, false);
        }
        {
            use crate::flow::reader::{ReadingFont, ReadingPaper};
            let mut prefs = self.book.settings.reading;
            let mut changed = false;
            let aa = kit::tool(ui, icons::TEXT_AA, tr!("Reading settings", "阅读设置"));
            egui::Popup::menu(&aa).show(|ui| {
                ui.set_width(330.);
                ui.spacing_mut().item_spacing.y = 6.;
                ui.horizontal(|ui| {
                    for (on, label, glyph) in [
                        (false, tr!("Original layout", "原版式"), icons::FILE_TEXT),
                        (true, tr!("Reading mode", "阅读模式"), icons::BOOK_OPEN),
                    ] {
                        let active = prefs.enabled == on;
                        if kit::choice(ui, active, glyph, label).clicked() && !active {
                            prefs.enabled = on;
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(tr!("Text size", "字号"));
                    let mut scale = prefs.scale;
                    if ui
                        .add(egui::Slider::new(&mut scale, 0.8..=1.4).show_value(false))
                        .changed()
                    {
                        prefs.scale = scale;
                        changed = true;
                    }
                    ui.label(egui::RichText::new(tr!("Standard", "标准")).small().weak());
                });
                ui.horizontal(|ui| {
                    for (font, sample, label) in [
                        (
                            ReadingFont::Follow,
                            "Aa",
                            tr!("Follow original", "跟随原版"),
                        ),
                        (ReadingFont::Serif, "永", tr!("Songti", "宋体")),
                        (ReadingFont::Sans, "永", tr!("Heiti", "黑体")),
                        (ReadingFont::Kai, "永", tr!("Kaiti", "楷体")),
                    ] {
                        ui.vertical(|ui| {
                            let active = prefs.font == font;
                            if ui
                                .add_sized(
                                    [68., 38.],
                                    egui::Button::selectable(
                                        active,
                                        egui::RichText::new(sample).size(19.),
                                    ),
                                )
                                .clicked()
                                && !active
                            {
                                prefs.font = font;
                                changed = true;
                            }
                            ui.label(egui::RichText::new(label).size(11.));
                        });
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(tr!("Line spacing", "行距"));
                    for (value, label) in [
                        (0.9, tr!("Compact", "紧凑")),
                        (1.15, tr!("Standard", "标准")),
                        (1.45, tr!("Loose", "宽松")),
                    ] {
                        let active = (prefs.line_spacing - value).abs() < 0.01;
                        if kit::choice(ui, active, icons::LIST, label).clicked() && !active {
                            prefs.line_spacing = value;
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(tr!("Paper", "纸张"));
                    for (paper, color, label) in [
                        (
                            ReadingPaper::White,
                            egui::Color32::WHITE,
                            tr!("White", "白色"),
                        ),
                        (
                            ReadingPaper::Cream,
                            egui::Color32::from_rgb(247, 241, 227),
                            tr!("Cream", "米色"),
                        ),
                        (
                            ReadingPaper::Gray,
                            egui::Color32::from_rgb(232, 232, 232),
                            tr!("Gray", "灰色"),
                        ),
                    ] {
                        let active = prefs.paper == paper;
                        let stroke = if active {
                            egui::Stroke::new(2., ui.visuals().hyperlink_color)
                        } else {
                            ui.visuals().widgets.noninteractive.bg_stroke
                        };
                        if ui
                            .add_sized(
                                [30., 30.],
                                egui::Button::new("")
                                    .fill(color)
                                    .stroke(stroke)
                                    .corner_radius(15.),
                            )
                            .clicked()
                            && !active
                        {
                            prefs.paper = paper;
                            changed = true;
                        }
                        let _ = label;
                    }
                });
                if changed {
                    self.book.settings.reading = prefs;
                    let _ = self.book.file.save_settings(&self.book.settings);
                    self.dirty();
                }
            });
        }
        let document = if ui.available_size_before_wrap().x >= 235. {
            kit::action(ui, icons::FILE_PDF, tr!("Document", "文档"))
        } else {
            kit::tool(ui, icons::FILE_PDF, tr!("Document tools", "文档工具"))
        };
        egui::Popup::menu(&document).show(|ui| {
            if kit::action(ui, icons::GRAPH, crate::ui::library::evolution_title()).clicked() {
                ui.close();
                cx.emit(Intent::PaperEvolution(self.book.file.doc.sha));
            }
            if !show_model {
                ui.horizontal(|ui| self.model_status(ui, cx, 240.));
                ui.separator();
            }
            if !show_tools {
                self.selection_tools(ui, true);
                ui.separator();
            }
            if !show_reference {
                self.reference_tools(ui, true);
                ui.separator();
            }
            let export = if target == TargetLanguage::SimplifiedChinese {
                tr!("Export Chinese PDF…", "导出中文 PDF…").to_owned()
            } else {
                trf!("Export {} PDF…", "导出{} PDF…", target.label())
            };
            if kit::action(ui, icons::EXPORT, &export).clicked() {
                ui.close();
                self.export(cx, ExportFormat::TranslatedPdf);
            }
            if kit::action(
                ui,
                icons::EXPORT,
                tr!("Export bilingual Markdown…", "导出对照 Markdown…"),
            )
            .clicked()
            {
                ui.close();
                self.export(cx, ExportFormat::BilingualMarkdown);
            }
            if cx.has_project()
                && let Some(paper) = cx.papers.iter().find(|p| {
                    p.sha == Some(self.book.file.doc.sha)
                        || p.pdf.as_ref() == Some(&self.book.file.path)
                })
            {
                let paper_id = paper.id;
                if kit::action(
                    ui,
                    icons::FOLDER_PLUS,
                    tr!("Add to current project", "加入当前课题"),
                )
                .clicked()
                {
                    ui.close();
                    cx.emit(Intent::LinkPapers(vec![paper_id]));
                }
            }
            ui.separator();
            if kit::action(
                ui,
                icons::ARROW_SQUARE_OUT,
                tr!("Open PDF externally", "外部打开 PDF"),
            )
            .on_hover_text(tr!(
                "Choose a reader for this PDF version.",
                "为当前版本的 PDF 选择阅读器。"
            ))
            .clicked()
            {
                ui.close();
                cx.handoff(
                    crate::flow::tools::ToolTarget::Pdf {
                        path: self.book.file.path.clone(),
                        sha: self.book.file.doc.sha,
                    },
                    cx.scope(),
                );
            }
            ui.menu_button(tr!("PDF details", "原件信息"), |ui| {
                ui.set_max_width(300.0);
                ui.add(egui::Label::new(&self.title).wrap());
                let sha = self.book.file.doc.sha.to_string();
                ui.add(egui::Label::new(egui::RichText::new(sha).small().weak()).wrap());
            });
        });
        if show_model {
            let width = ui.available_size_before_wrap().x;
            self.model_status(ui, cx, width);
        }
        match &self.canvas {
            Some(c) if c.layout.blocks.is_empty() => {
                ui.weak(tr!("Scanned", "扫描页")).on_hover_text(tr!(
                    "Select a region to annotate or recognize the page with OCR.",
                    "可框选图像加注，或使用 OCR 识别本页"
                ));
            }
            Some(c) if c.layout.blocks.iter().any(|b| b.kind == BlockKind::Ocr) => {
                ui.colored_label(ui.visuals().warn_fg_color, tr!("Review OCR", "OCR 待核"));
            }
            _ => {}
        }
    }

    fn model_status(&self, ui: &mut Ui, cx: &Desk, width: f32) {
        let registry = cx.engine.as_ref().map(|engine| engine.registry());
        let model = self
            .route
            .as_ref()
            .map_or(tr!("No active model", "未启用模型"), |route| {
                model_name(route, registry.as_deref())
            });
        if self.route.is_some() {
            crate::ui::brand::mark(ui, model, 18.);
        } else {
            ui.label(kit::icon(icons::CPU).weak());
        }
        let label = kit::caption(ui, egui::RichText::new(model).size(13.5), width - 32., 1);
        ui.add(egui::Label::new(label)).on_hover_text(model);
    }

    fn selection_tools(&mut self, ui: &mut Ui, menu: bool) {
        for (tool, glyph, label) in [
            (Tool::Text, icons::TEXT_T, tr!("Select text", "选字")),
            (Tool::Region, icons::SELECTION, tr!("Select region", "框选")),
            (Tool::Pan, icons::HAND, tr!("Pan", "平移")),
        ] {
            let active = self.tool == tool;
            let response = if menu {
                kit::choice(ui, active, glyph, label)
            } else {
                ui.add(
                    egui::Button::selectable(active, kit::icon(glyph))
                        .min_size(egui::vec2(30., 28.)),
                )
                .accessible_name(label)
                .on_hover_text(label)
            };
            if response.clicked() {
                self.tool = tool;
                if menu {
                    ui.close();
                }
            }
        }
        let label = tr!("Document annotations", "本篇批注");
        let marks = if menu {
            kit::action(ui, icons::NOTE_PENCIL, label)
        } else {
            kit::tool(ui, icons::NOTE_PENCIL, label)
        };
        if marks.clicked() {
            self.drawer = Some(Drawer::Marks);
            if menu {
                ui.close();
            }
        }
    }

    fn reference_tools(&mut self, ui: &mut Ui, menu: bool) {
        for (drawer, glyph, label) in [
            (
                Drawer::Glossary,
                icons::BOOK_OPEN,
                tr!("Glossary", "术语表"),
            ),
            (
                Drawer::History,
                icons::CLOCK_COUNTER_CLOCKWISE,
                tr!("Translation history", "译文历史"),
            ),
            (
                Drawer::Scan,
                icons::SCAN,
                tr!("Scanned page OCR…", "扫描页识别（OCR）…"),
            ),
        ] {
            let button = if menu {
                kit::action(ui, glyph, label)
            } else {
                kit::tool(ui, glyph, label)
            };
            if button.clicked() {
                if menu {
                    ui.close();
                }
                if drawer == Drawer::Scan {
                    self.open_scan();
                } else {
                    self.drawer = Some(drawer);
                }
            }
        }
    }

    fn zoom(&mut self, factor: f32) {
        if let Some(c) = &self.canvas {
            let view = &mut self.book.session.view;
            view.zoom_at(
                view.zoom * factor,
                c.area.map(|a| a * 0.5),
                c.area,
                c.aspect(),
            );
            self.dirty();
        }
    }

    fn window(&mut self, ctx: &Context, cx: &mut Desk) {
        let Some(drawer) = self.drawer else {
            return;
        };
        let title = match drawer {
            Drawer::Details => tr!("Selection and source", "选段与出处"),
            Drawer::Glossary => tr!("Glossary", "术语表"),
            Drawer::Scan => tr!("Scanned page OCR", "扫描页识别（OCR）"),
            Drawer::Marks => tr!("Document annotations", "本篇批注"),
            Drawer::Layout => tr!("Edit text regions", "编辑识别区域"),
            Drawer::Proofread => tr!("Revise translation", "人工校译"),
            Drawer::History => tr!("Translation history", "译文历史"),
        };
        let mut open = true;
        let rect = ctx.content_rect();
        egui::Window::new(title)
            .id(egui::Id::unique(("reader-popup", drawer as u8)))
            .open(&mut open)
            .collapsible(false)
            .default_width(480.0_f32.min(rect.width() * 0.8))
            .default_pos(rect.center_top() + egui::vec2(22.0, 104.0))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .max_height(rect.height() * 0.66)
                    .id_salt(drawer as u8)
                    .show(ui, |ui| match drawer {
                        Drawer::Details => self.details(ui, cx),
                        Drawer::Glossary => self.glossary(ui, cx),
                        Drawer::Scan => self.scan(ui, cx),
                        Drawer::Marks => self.marks(ui, cx),
                        Drawer::Layout => self.layout_editor(ui, cx),
                        Drawer::Proofread => self.proofread(ui, cx),
                        Drawer::History => self.history(ui, cx),
                    });
            });
        if !open
            || (!ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)))
        {
            self.drawer = None;
        }
    }

    pub(super) fn approval(&mut self, ctx: &Context, cx: &mut Desk) {
        let Some(activity) = &self.busy else { return };
        let Some((id, review)) = &activity.review else {
            return;
        };
        let wide = matches!(review.effect, Effect::Send(_));
        let modal = crate::ui::approval::modal(ctx, egui::Id::unique(("reader-disclosure", *id)), wide)
            .show(ctx, |ui| {
                ui.set_width(crate::ui::approval::content_width(ctx, wide));
                if cx.has_project() {
                    ui.label(trf!("Project: {}", "课题：{}", cx.project_name));
                }
                if let (Some(page), Effect::Run(launch)) = (review.ocr_page(), &review.effect) {
                    confirm_local(ui, icons::SCAN, tr!("Recognize text on this page?", "识别此页文字？"),
                        tr!("Recognize text", "确认识别"), |ui| {
                            ui.label(trf!(
                                "Only a temporary PNG of page {page} of {} will be passed to this program for English OCR.",
                                "仅将《{}》第 {page} 页的临时 PNG 图像交给以下程序识别英文。",
                                self.book.file.path.file_name().unwrap_or_default().to_string_lossy()
                            ));
                            ui.add(egui::Label::new(launch.exe.display().to_string()).wrap().selectable(true));
                            ui.weak(tr!(
                                "This local program runs with your permissions and can access files and the network.",
                                "本机程序将以你的权限执行，可以访问文件和网络。"
                            ));
                        })
                } else {
                    crate::ui::approval::show(ui, &review.effect, "")
                }
            });
        let Some(decision) = modal
            .inner
            .or_else(|| modal.should_close().then_some(Decision::Reject))
        else {
            return;
        };
        if decision == Decision::Approve
            && !review.valid(cx, &self.book.terms, self.book.cache.language())
        {
            self.stop(cx);
            self.notice = tr!(
                "Materials or translation model changed. Request approval again.",
                "材料或翻译模型已变化，请重新申请"
            )
            .into();
            return;
        }
        let decision = cx.gate.decide(*id, decision);
        match decision {
            Ok(Some(permit)) => {
                if let Some(a) = &mut self.busy
                    && let Some(review) = a.begin_approved()
                {
                    if a.translation.is_some() {
                        self.book.session.mode = Mode::Duet;
                    }
                    a.job
                        .execute(*review, permit, cx.roots.clone(), cx.engine.clone());
                }
            }
            Ok(None) => {
                self.busy = None;
                self.notice = tr!("Declined. No action taken.", "已拒绝，本次操作未执行").into();
            }
            Err(e) => {
                self.stop(cx);
                self.notice = e.to_string();
            }
        }
    }

    pub(super) fn sync_target(&mut self, cx: &Desk) -> bool {
        let Some(engine) = &cx.engine else {
            return true;
        };
        let target = engine.target_language();
        if target == self.book.cache.language() {
            return true;
        }
        let text = self.book.settings.glossary(target);
        let terms = match parse_glossary(text) {
            Ok(terms) => terms,
            Err(error) => {
                self.notice = error.to_string();
                return false;
            }
        };
        self.terms = text.to_owned();
        self.glossary_error = None;
        self.book.terms = terms;
        self.book.session.language = target;
        self.book.session.mode = Mode::Original;
        self.book.session.translation_view = Default::default();
        Arc::make_mut(&mut self.book.cache).set_language(target);
        self.correction = None;
        self.reset_search();
        self.dirty();
        true
    }

    pub(super) fn translate_document(&mut self, cx: &mut Desk, force: bool) {
        if self.busy.is_some() || !self.sync_target(cx) {
            return;
        }
        let batch = Batch {
            current: self.book.session.view.page,
            selected: self.book.session.selection.as_ref().and_then(|a| a.block),
            extent: Extent::Document,
            force,
        };
        self.translate(cx, batch);
    }

    pub(super) fn translate(&mut self, cx: &mut Desk, batch: Batch) {
        if self.busy.is_some() {
            cx.status(tr!(
                "Finish or cancel the current task first.",
                "请先完成或取消当前任务"
            ));
            return;
        }
        let (Some(engine), Some(route)) = (&cx.engine, &self.route) else {
            if batch.extent == Extent::Document {
                self.pending_translation = Some(batch.force);
                self.drawer = None;
                self.notice.clear();
                cx.emit(Intent::OpenTranslationModels);
            }
            return;
        };
        if self.glossary_error.is_some() {
            self.drawer = Some(Drawer::Glossary);
            return;
        }
        if let Some(preset) = TranslationPreset::for_route(route) {
            let language = self.book.cache.language();
            if !preset.supports_target(language.tag()) {
                self.notice = trf!(
                    "{} cannot translate into {}. Choose a different language or model.",
                    "{} 不支持译为{}，请更换语言或模型。",
                    preset.name(),
                    language.label()
                );
                return;
            }
            if !preset.supports_glossary() && !self.book.terms.is_empty() {
                self.drawer = Some(Drawer::Glossary);
                return;
            }
        }
        self.drawer = None;
        let pages = self.book.pages(Some(route.clone()));
        let job = self.start(
            cx,
            || tr!("Preparing passages", "整理待译段"),
            Some(batch.extent),
        );
        job.prepare_translation(engine.clone(), pages, batch);
    }

    fn export(&mut self, cx: &mut Desk, format: ExportFormat) {
        if self.busy.is_some() {
            cx.status(tr!(
                "Finish or cancel the current task first.",
                "请先完成或取消当前任务"
            ));
            return;
        }
        if let Some(target) = rfd::FileDialog::new()
            .set_title(tr!(
                "Choose a new empty folder outside the vault",
                "选择知识库外的新空文件夹"
            ))
            .pick_folder()
        {
            let job = self.start(cx, || tr!("Preparing export", "正在排版导出"), None);
            job.prepare_export(self.book.pages(self.route.clone()), target, format);
        }
    }

    pub(super) fn navigation(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let title = kit::caption(ui, kit::emphasis(&self.title, 15.), ui.available_width(), 3);
        ui.add(egui::Label::new(title)).on_hover_text(&self.title);
        ui.add_space(6.);
        let action = search_field(ui, &mut self.query, self.search_job.is_some());
        if action != SearchAction::None {
            self.reset_search();
            if action == SearchAction::Find {
                let job = self.link.job(cx);
                job.search(self.book.pages(self.route.clone()), self.query.clone());
                self.search_job = Some(job);
            }
        }
        ui.add_space(6.);
        ui.separator();
        ui.add_space(4.);
        let mut jump = None;
        if self.searched {
            let count = self.hits.len();
            ui.label(kit::emphasis(
                trf!("Matching passages · {count}", "匹配段落 · {count}"),
                14.,
            ));
            ScrollArea::vertical()
                .id_salt(("reader-matches", self.book.file.doc.sha, &self.query))
                .auto_shrink([false, true])
                .min_scrolled_height(64.)
                .show_rows(ui, 68., count, |ui, rows| {
                    for i in rows {
                        let h = &self.hits[i];
                        let side = if h.mirror {
                            tr!("Translation", "译文")
                        } else {
                            tr!("Original", "原文")
                        };
                        let text = trf!(
                            "p. {} · {side}\n{}",
                            "第 {} 页 · {side}\n{}",
                            h.page,
                            h.text
                        );
                        let width = ui.available_width();
                        let label =
                            kit::caption(ui, egui::RichText::new(&text).size(14.), width - 18., 3);
                        let row = egui::Button::selectable(false, (label, egui::Atom::grow()))
                            .gap(0.)
                            .min_size(egui::vec2(width, 68.));
                        if ui
                            .add(row)
                            .accessible_name(&text)
                            .on_hover_text(&h.text)
                            .clicked()
                        {
                            jump = Some((h.page, h.boxes.clone()));
                        }
                    }
                });
        } else {
            if self.search_job.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(tr!("Searching…", "正在查找…"));
                });
            }
            jump = self.chapters.show(ui, cx, &self.book);
        }
        if let Some((n, boxes)) = jump {
            self.goto(cx, n, boxes);
        }
    }

    fn save_glossary(&mut self, cx: &Desk) -> Result<()> {
        let terms = parse_glossary(&self.terms)?;
        let mut settings = self.book.settings.clone();
        settings.set_glossary(self.book.cache.language(), &self.terms);
        self.book.file.save_settings(&settings)?;
        if self.busy.as_ref().is_some_and(|a| a.translation.is_some()) {
            self.stop(cx);
        }
        self.book.settings = settings;
        self.book.terms = terms;
        self.reset_search();
        Ok(())
    }

    fn glossary(&mut self, ui: &mut Ui, cx: &Desk) {
        let glossary = if cx.has_project() {
            tr!("Project glossary", "课题术语表")
        } else {
            tr!("Reader glossary", "阅读术语表")
        };
        kit::section(
            ui,
            &format!("{glossary} · {}", self.book.cache.language().label()),
        );
        kit::muted(
            ui,
            tr!(
                "One term=translation per line. Only matching entries are sent and only affected passages are translated again.",
                "每行一项：原词=译法。仅发送命中项，仅重译受影响的段落。"
            ),
        );
        let edit = ui.add(
            TextEdit::multiline(&mut self.terms)
                .desired_width(f32::INFINITY)
                .desired_rows(6),
        );
        if edit.changed() {
            self.glossary_error = self.save_glossary(cx).err().map(|e| e.to_string());
        }
        if let Some(error) = &self.glossary_error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        } else {
            kit::muted(
                ui,
                tr!("Changes are saved automatically.", "修改会自动保存。"),
            );
        }
        if !self.book.terms.is_empty()
            && let Some(preset) = self.route.as_ref().and_then(TranslationPreset::for_route)
            && !preset.supports_glossary()
        {
            ui.colored_label(ui.visuals().warn_fg_color, trf!(
                "{} does not support a glossary. Clear it or change the translation model in Settings.",
                "{} 不支持术语表。请清空术语表，或在设置中更换翻译模型。", preset.name()
            ));
        }
    }

    fn open_scan(&mut self) {
        self.scan_error = None;
        self.scan_exe = match self.book.settings.tesseract.as_deref() {
            Some(exe) => local_program(exe).then(|| exe.to_owned()),
            // Probe only fixed installation paths, once on explicit open. Never search PATH or the PDF folder.
            None => [
                r"C:\Program Files\Tesseract-OCR\tesseract.exe",
                r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe",
            ]
            .into_iter()
            .map(Path::new)
            .find(|path| local_program(path))
            .map(Path::to_owned),
        };
        self.drawer = Some(Drawer::Scan);
    }

    fn scan(&mut self, ui: &mut Ui, cx: &Desk) {
        let page = scan_page(
            self.canvas.as_ref().map(|c| c.layout.as_ref()),
            self.busy.is_some(),
        );
        match page {
            Ok(n) => {
                ui.strong(trf!("Page {n} · English text", "第 {n} 页 · 英文识别"));
                kit::muted(
                    ui,
                    tr!(
                        "OCR keeps word positions. Check the recognized text against the scan.",
                        "识别结果会保留词框，请对照扫描页核对文字。"
                    ),
                );
            }
            Err(reason) => {
                ui.label(reason);
            }
        }
        ui.separator();
        kit::section(ui, tr!("Local Tesseract program", "本机 Tesseract 程序"));
        if let Some(exe) = &self.scan_exe {
            ui.add(egui::Label::new(exe.display().to_string()).wrap());
        } else if let Some(error) = &self.scan_error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        } else if self.book.settings.tesseract.is_some() {
            ui.label(tr!(
                "The saved program is unavailable. Choose it again.",
                "已保存的程序不可用，请重新选择。"
            ));
        } else {
            kit::muted(
                ui,
                tr!(
                    "Choose tesseract.exe with the English language pack installed.",
                    "请选择已安装英文语言包的 tesseract.exe。"
                ),
            );
        }
        if kit::action(
            ui,
            icons::FOLDER_OPEN,
            tr!("Choose Tesseract…", "选择 Tesseract…"),
        )
        .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("Tesseract", &["exe"])
                .pick_file()
        {
            if local_program(&path) {
                let previous = self.book.settings.tesseract.replace(path.clone());
                match self.book.file.save_settings(&self.book.settings) {
                    Ok(()) => {
                        self.scan_exe = Some(path);
                        self.scan_error = None;
                    }
                    Err(error) => {
                        self.book.settings.tesseract = previous;
                        self.scan_exe = None;
                        self.scan_error = Some(error.to_string());
                    }
                }
            } else {
                self.scan_exe = None;
                self.scan_error = Some(
                    tr!(
                        "Choose the original executable in a local folder.",
                        "请选择本机文件夹中的可执行文件原件。"
                    )
                    .into(),
                );
            }
        }
        if ui
            .add_enabled_ui(page.is_ok() && self.scan_exe.is_some(), |ui| {
                kit::primary(ui, icons::SCAN, tr!("Recognize this page…", "识别本页…"))
            })
            .inner
            .clicked()
            && let Ok(page) = page
            && let Some(exe) = self.scan_exe.take()
        {
            self.drawer = None;
            let job = self.start(cx, || tr!("Preparing page image", "正在准备页面图像"), None);
            job.prepare_ocr(self.book.file.clone(), page, exe);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_search_keeps_both_actions_beside_the_input_in_a_narrow_outline() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        for active in [false, true] {
            let mut query = "Index".to_owned();
            let scene = kit::geometry::draw(&ctx, 198., vec![], |ui| {
                search_field(ui, &mut query, active);
            });
            let action = scene.button(if active {
                tr!("Stop search", "停止查找")
            } else {
                tr!("Find in both", "双语查找")
            });
            let clear = scene.button(tr!("Clear search", "清空查找"));
            assert!(scene.full_text("Index").right() < action.left());
            assert!(action.right() <= clear.left());
        }
    }

    fn route(kind: rd_core::ProviderKind) -> RouteSnapshot {
        RouteSnapshot {
            provider_id: rd_core::ProviderId::new(),
            kind,
            base_url: "http://127.0.0.1:8080".into(),
            revision: 1,
            model_id: "local".into(),
            weights: (kind == rd_core::ProviderKind::ManagedGguf).then(|| Revision::of(b"weights")),
            workspace: None,
        }
    }

    #[test]
    fn an_external_loopback_service_still_requires_full_disclosure() {
        use rd_core::ProviderKind::{AnthropicMessages, LocalEndpoint, ManagedGguf, OpenAiChat};

        let request = rd_core::ModelRequest {
            system: None,
            messages: vec![rd_core::Message {
                role: "user".into(),
                content: "Translate this.".into(),
            }],
        };
        let send = |kind, requests| {
            Effect::Send(rd_core::Disclosure {
                route: route(kind),
                requests,
                description: "Selected paragraph".into(),
            })
        };
        for kind in [LocalEndpoint, OpenAiChat, AnthropicMessages] {
            assert!(managed_disclosure(&send(kind, vec![request.clone()])).is_none());
        }
        assert!(managed_disclosure(&send(ManagedGguf, vec![])).is_none());
        let local = send(ManagedGguf, vec![request.clone()]);
        assert_eq!(managed_disclosure(&local).unwrap().requests, [request]);
    }

    #[test]
    fn scan_targets_only_a_loaded_page_without_existing_regions() {
        let mut page = PageLayout::new(Revision::of(b"scan"), 7, &[], vec![]);
        assert!(scan_page(None, false).is_err());
        assert_eq!(scan_page(Some(&page), false), Ok(7));
        assert!(scan_page(Some(&page), true).is_err());

        page.designate(Rect10000([100, 100, 800, 400]), "Verified text")
            .unwrap();
        for kind in [
            BlockKind::Manual,
            BlockKind::Body,
            BlockKind::Ocr,
            BlockKind::Protected,
        ] {
            page.blocks[0].kind = kind;
            assert!(scan_page(Some(&page), false).is_err());
        }
    }

    #[test]
    fn only_completed_translations_can_be_replaced_one_paragraph_at_a_time() {
        let mut page = PageLayout::new(Revision::of(b"paper"), 3, &[], vec![]);
        let id = page
            .designate(Rect10000([100, 100, 800, 400]), "32 vectors")
            .unwrap();
        let block = &mut page.blocks[0];
        let route = route(rd_core::ProviderKind::LocalEndpoint);
        let job = rd_reader::TranslationJob::new(block, page.page, &route, &Default::default());
        assert!(correction_batch(block, None).is_none());
        assert!(correction_batch(block, Some(&job.finish("向量"))).is_none());

        let translated = job.finish(&job.request.text.replace("vectors", "个向量"));
        let batch = correction_batch(block, Some(&translated)).unwrap();
        assert_eq!(batch.extent, Extent::Selection);
        assert_eq!(batch.selected, Some(id));
        assert_eq!(batch.current, 3);
        assert!(batch.force);

        block.kind = BlockKind::Original;
        assert!(correction_batch(block, Some(&translated)).is_none());
    }
}
