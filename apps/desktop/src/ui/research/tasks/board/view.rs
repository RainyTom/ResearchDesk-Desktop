use super::*;
use egui::{
    pos2, vec2, Align, Color32, CursorIcon, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect,
    Sense, Stroke, StrokeKind, UiBuilder,
};

impl Lane {
    fn color(self, ui: &Ui) -> Color32 {
        match self {
            Self::Next => ui.visuals().weak_text_color(),
            Self::Active => ui.visuals().hyperlink_color,
            Self::Review => ui.visuals().warn_fg_color,
            Self::Done if ui.visuals().dark_mode => Color32::from_rgb(102, 206, 160),
            Self::Done => Color32::from_rgb(26, 125, 89),
        }
    }
}

pub(super) struct Grid {
    pub(super) event: Option<Interaction>,
    pub(super) zones: [Rect; 4],
    strip: [Rect; 4],
    dragging: Option<Uuid>,
    locked: bool,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            event: None,
            zones: [Rect::NOTHING; 4],
            strip: [Rect::NOTHING; 4],
            dragging: None,
            locked: false,
        }
    }
}

fn lane_columns(available: f32, gap: f32) -> usize {
    let min_column_width: f32 = 210.0;
    if available >= 4.0 * min_column_width + 3.0 * gap {
        4
    } else if available >= 2.0 * min_column_width + gap {
        2
    } else {
        1
    }
}

impl Grid {
    pub(super) fn toolbar(
        &mut self,
        ui: &mut Ui,
        cards: &[Card],
        archive: &mut bool,
        ready: bool,
        pending: bool,
        dragging: bool,
    ) {
        self.locked = !ready;
        if dragging {
            // The strip stays reachable even if a destination lane is scrolled off screen.
            ui.columns(4, |columns| {
                for (lane, col) in Lane::ALL.into_iter().zip(columns) {
                    let name = if lane == Lane::Active {
                        tr!("Active", "进行中")
                    } else {
                        lane.label()
                    };
                    let color = lane.color(col);
                    let response = col.add(
                        Button::new(egui::RichText::new(name).size(12.))
                            .min_size(vec2(col.available_width(), 30.))
                            .fill(color.gamma_multiply(0.09))
                            .truncate(),
                    );
                    self.strip[lane as usize] = response.rect;
                }
            });
        } else {
            let count = cards.iter().filter(|c| c.archived).count();
            let archive_name = trf!("Archive · {count}", "归档 · {count}");
            let new = tr!("New card", "新建卡片");
            let ask = tr!("Prepare task", "准备研究任务");
            ui.horizontal(|ui| {
                ui.label(kit::emphasis(
                    if *archive {
                        tr!("Archive", "已归档")
                    } else {
                        tr!("Board", "看板")
                    },
                    20.,
                ));
                if pending {
                    ui.spinner();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if *archive {
                        if kit::action(ui, icons::ARROW_LEFT, tr!("Back to board", "返回看板"))
                            .clicked()
                        {
                            *archive = false;
                        }
                        return;
                    }
                    ui.add_enabled_ui(ready, |ui| {
                        if kit::primary(ui, icons::PLUS, new).clicked() {
                            self.event = Some(Interaction::New(Lane::Next));
                        }
                    });
                    let command = |ui: &mut Ui, glyph, name: &str, reserve: f32| {
                        let width = kit::text_width(ui, kit::icon(glyph))
                            + kit::text_width(ui, name.into())
                            + ui.spacing().button_padding.x * 2.
                            + 7.;
                        if ui.available_width() >= width + reserve {
                            kit::action(ui, glyph, name)
                        } else {
                            kit::tool(ui, glyph, name)
                        }
                    };
                    let reserve = 30. + ui.spacing().item_spacing.x;
                    if command(ui, icons::ARCHIVE, &archive_name, reserve).clicked() {
                        *archive = true;
                    }
                    if command(ui, icons::LIST_CHECKS, ask, 0.).clicked() {
                        self.event = Some(Interaction::Question);
                    }
                });
            });
        }
        ui.add_space(8.);
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cards: &[Card],
        records: &[Record],
        selected: Option<TaskId>,
    ) {
        const GAP: f32 = 12.;
        let columns = lane_columns(ui.available_width(), GAP);
        let rows = (Lane::ALL.len() / columns) as f32;
        let height = ((ui.available_height() - (rows - 1.) * GAP) / rows).floor();
        // A short inspector split must not shrink a lane below its header and first card.
        let mut layout = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            for row in Lane::ALL.chunks(columns) {
                let (bounds, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height.max(160.)),
                    Sense::hover(),
                );
                let width = (bounds.width() + GAP) / columns as f32 - GAP;
                for (index, &lane) in row.iter().enumerate() {
                    let rect = Rect::from_min_size(
                        bounds.min + vec2(index as f32 * (width + GAP), 0.),
                        vec2(width, bounds.height()),
                    );
                    self.zones[lane as usize] = rect.intersect(ui.clip_rect());
                    ui.painter()
                        .rect_filled(rect, 6., ui.visuals().faint_bg_color);
                    let mut col = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("board-lane", lane as usize))
                            .max_rect(rect.shrink(8.))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    col.set_clip_rect(rect.intersect(ui.clip_rect()));
                    self.lane(&mut col, lane, cards, records, selected);
                }
            }
        };
        if height < 160. {
            ScrollArea::vertical()
                .id_salt("board-rows")
                .auto_shrink([false, false])
                .show(ui, layout);
        } else {
            layout(ui);
        }
    }

    fn lane(
        &mut self,
        ui: &mut Ui,
        lane: Lane,
        cards: &[Card],
        records: &[Record],
        selected: Option<TaskId>,
    ) {
        ui.spacing_mut().item_spacing = vec2(6., 8.);
        let manual = cards.iter().rev().filter(|c| !c.archived && c.lane == lane);
        let tasks = records.iter().rev().filter(|r| Lane::for_record(r) == lane);
        let count = manual.clone().count() + tasks.clone().count();
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(10., 12.), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4., lane.color(ui));
            ui.label(kit::emphasis(lane.label(), 15.));
            kit::muted(ui, &count.to_string());
            if count > 0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!self.locked, |ui| {
                        if kit::tool(ui, icons::PLUS, tr!("Add card here", "在此添加卡片"))
                            .clicked()
                        {
                            self.event = Some(Interaction::New(lane));
                        }
                    });
                });
            }
        });
        if count == 0 {
            let button = Button::new((
                kit::icon(icons::PLUS).weak(),
                kit::row_text(egui::RichText::new(tr!("Add card", "添加卡片")).weak()),
            ))
            .min_size(vec2(ui.available_width(), 40.))
            .corner_radius(8)
            .truncate()
            .frame_when_inactive(false);
            if ui.add_enabled(!self.locked, button).clicked() {
                self.event = Some(Interaction::New(lane));
            }
            return;
        }
        ScrollArea::vertical()
            .id_salt("cards")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for record in tasks {
                    self.task(ui, record, selected == Some(record.task.id));
                }
                for card in manual {
                    self.manual(ui, card);
                }
            });
    }

    pub(super) fn archive(&mut self, ui: &mut Ui, cards: &[Card]) {
        let mut empty = true;
        for card in cards.iter().rev().filter(|c| c.archived) {
            empty = false;
            ui.push_id(card.id, |ui| {
                ui.add(egui::Label::new(kit::emphasis(&card.title, 15.)).wrap());
                ui.horizontal(|ui| {
                    kit::muted(ui, card.lane.label());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled_ui(!self.locked, |ui| {
                                kit::action(
                                    ui,
                                    icons::ARROW_COUNTER_CLOCKWISE,
                                    tr!("Restore", "恢复"),
                                )
                            })
                            .inner
                            .clicked()
                        {
                            self.event = Some(Interaction::Archive(card.id, false));
                        }
                    });
                });
                ui.separator();
            });
        }
        if empty {
            kit::muted(
                ui,
                tr!(
                    "Archived cards will appear here. Restore them to their previous stage.",
                    "归档卡片会显示在这里，恢复时将返回原来的阶段。"
                ),
            );
        }
    }

    fn task(&mut self, ui: &mut Ui, record: &Record, selected: bool) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 102.), Sense::hover());
        let id = ui.make_persistent_id(("research", record.task.id));
        let response = ui
            .interact(rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.clicked() {
            self.event = Some(Interaction::Inspect(record.task.id));
        }
        if !ui.is_rect_visible(rect) {
            return;
        }
        let title = title(record);
        let label = if record.awaiting_import() {
            tr!("Awaiting reply", "待回传")
        } else {
            state(record.task.state)
        };
        let heading = format!("{} · {label}", flow::goal_label(record.task.goal));
        let hint = tr!(
            "Open task details. Only the research workflow can change its status.",
            "打开任务详情。状态仅由研究流程更新。"
        );
        let response = response
            .accessible_name(title.as_ref())
            .on_hover_text(format!("{title}\n{hint}"));
        surface(ui, &response, selected);
        let color = if matches!(
            record.task.state,
            TaskState::Failed | TaskState::Interrupted
        ) {
            ui.visuals().warn_fg_color
        } else {
            ui.visuals().weak_text_color()
        };
        caption(ui, rect, icons::CHAT_CIRCLE_TEXT, &heading, color);
        card_title(ui, rect, &title, 28.);
        line(
            ui,
            rect,
            84.,
            stage(record.task.stage),
            ui.visuals().weak_text_color(),
        );
    }

    fn manual(&mut self, ui: &mut Ui, card: &Card) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 92.), Sense::hover());
        let id = ui.make_persistent_id(("manual", card.id));
        let response = ui
            .interact(rect, id, Sense::click_and_drag())
            .on_hover_and_drag_cursor(CursorIcon::Grab);
        if response.dragged() {
            self.dragging = Some(card.id);
        }
        if response.clicked() {
            self.event = Some(Interaction::Edit(card.id));
        }
        if response.has_focus() {
            let next = ui.input_mut(|i| {
                if i.consume_key(Modifiers::ALT, Key::ArrowRight) {
                    Lane::ALL.get(card.lane as usize + 1).copied()
                } else if i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
                    (card.lane as usize).checked_sub(1).map(|n| Lane::ALL[n])
                } else {
                    None
                }
            });
            if let Some(lane) = next {
                self.event = Some(Interaction::Move(card.id, lane));
            }
        }
        if !ui.is_rect_visible(rect) {
            return;
        }
        let help = tr!(
            "Click to edit · Drag or Alt+Left/Right to move",
            "单击编辑 · 拖动或按 Alt+左/右键移动"
        );
        let response = response
            .accessible_name(&card.title)
            .on_hover_text(format!("{}\n{help}", card.title));
        surface(ui, &response, response.dragged());
        card_title(ui, rect, &card.title, 11.);
        let note = card.notes.trim().lines().next().unwrap_or_default();
        let muted = ui.visuals().weak_text_color();
        let footer = Rect::from_min_max(rect.min + vec2(0., 56.), rect.max - vec2(100., 0.));
        if let Some(link) = card.link {
            let (glyph, kind) = match link {
                Link::Evidence(_) => (icons::BOOKMARK, tr!("Evidence", "已关联证据")),
                Link::Paper(_) => (icons::BOOKS, tr!("Paper", "已关联论文")),
            };
            caption(
                ui,
                footer,
                glyph,
                if note.is_empty() { kind } else { note },
                muted,
            );
        } else if !note.is_empty() {
            line(ui, footer, 16., note, muted);
        }
        let tools = Rect::from_min_size(rect.right_bottom() - vec2(100., 34.), vec2(96., 28.));
        let mut bar = ui.new_child(
            UiBuilder::new()
                .id_salt(id)
                .max_rect(tools)
                .layout(Layout::left_to_right(Align::Center)),
        );
        bar.spacing_mut().item_spacing.x = 2.;
        bar.add_enabled_ui(!self.locked, |ui| {
            if kit::tool(
                ui,
                icons::CHAT_CIRCLE_TEXT,
                tr!("Use in chat · Draft only", "带到对话 · 仅填入草稿"),
            )
            .clicked()
            {
                self.event = Some(Interaction::Ask(card.id));
            }
            let move_to = kit::tool(ui, icons::ARROW_RIGHT, tr!("Move to", "移动到"));
            egui::Popup::menu(&move_to).show(|ui| {
                ui.set_width(176.);
                for lane in Lane::ALL {
                    if lane != card.lane
                        && kit::action(ui, icons::ARROW_RIGHT, lane.label()).clicked()
                    {
                        self.event = Some(Interaction::Move(card.id, lane));
                        ui.close();
                    }
                }
            });
            if kit::tool(ui, icons::ARCHIVE, tr!("Archive", "归档")).clicked() {
                self.event = Some(Interaction::Archive(card.id, true));
            }
        });
    }

    pub(super) fn target(&self, pos: Pos2) -> Option<Lane> {
        Lane::ALL.into_iter().find(|&lane| {
            self.strip[lane as usize].contains(pos) || self.zones[lane as usize].contains(pos)
        })
    }

    pub(super) fn drop_card(&mut self, ui: &mut Ui, drag: &mut Option<Uuid>, cards: &[Card]) {
        let (down, released, pos, escape) = ui.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
                i.key_pressed(Key::Escape),
            )
        });
        if escape || (!down && !released) {
            *drag = None;
            return;
        }
        if down {
            *drag = self.dragging;
        }
        let Some(id) = *drag else { return };
        if released {
            *drag = None;
        }
        let Some(lane) = pos.and_then(|p| self.target(p)) else {
            return;
        };
        let Some(card) = cards.iter().find(|c| c.id == id && !c.archived) else {
            return;
        };
        if lane == card.lane {
            return;
        }
        if released {
            self.event = Some(Interaction::Move(id, lane));
        } else {
            for rect in [self.zones[lane as usize], self.strip[lane as usize]] {
                if rect.is_positive() {
                    let color = lane.color(ui);
                    ui.painter().rect(
                        rect,
                        9.,
                        color.gamma_multiply(0.08),
                        Stroke::new(1.5, color),
                        StrokeKind::Inside,
                    );
                }
            }
        }
    }
}

fn surface(ui: &Ui, response: &egui::Response, selected: bool) {
    let v = ui.visuals();
    let over = response.hovered() || response.has_focus();
    let stroke = if selected || response.has_focus() {
        Stroke::new(1., v.hyperlink_color)
    } else {
        v.window_stroke
    };
    ui.painter()
        .rect(response.rect, 7., v.panel_fill, stroke, StrokeKind::Inside);
    if selected || over {
        ui.painter().rect_filled(
            response.rect.shrink(1.),
            6.,
            v.hyperlink_color
                .gamma_multiply(if selected { 0.10 } else { 0.05 }),
        );
    }
}

fn caption(ui: &Ui, rect: Rect, icon: &'static str, text: &str, color: Color32) {
    let bounds = Rect::from_min_size(
        rect.min + vec2(10., 5.),
        vec2((rect.width() - 20.).max(1.), 22.),
    );
    let painter = ui.painter().with_clip_rect(bounds);
    let icon_font = FontId::new(15., FontFamily::Name("phosphor".into()));
    painter.text(
        bounds.left_center(),
        egui::Align2::LEFT_CENTER,
        icon,
        icon_font,
        color,
    );
    let mut job =
        egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(13.), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((bounds.width() - 20.).max(1.));
    let galley = painter.layout_job(job);
    painter.galley(
        bounds.left_center() + vec2(20., -galley.size().y * 0.5),
        galley,
        color,
    );
}

fn card_title(ui: &Ui, rect: Rect, title: &str, top: f32) {
    let color = ui.visuals().text_color();
    let galley = kit::caption(ui, kit::emphasis(title, 15.), rect.width() - 20., 2);
    ui.painter()
        .with_clip_rect(rect.shrink(6.))
        .galley(rect.min + vec2(10., top), galley, color);
}

fn line(ui: &Ui, rect: Rect, y: f32, text: &str, color: Color32) {
    let mut job =
        egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(13.), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 20.).max(1.));
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(rect.left() + 10., rect.top() + y - galley.size().y * 0.5),
        galley,
        color,
    );
}

pub(super) fn editor(ui: &mut Ui, cx: &Desk, editor: &mut Editor) -> Option<bool> {
    let mut choice = None;
    let card = &mut editor.card;
    ScrollArea::vertical()
        .id_salt(("edit-card", card.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(700.));
            ui.spacing_mut().item_spacing.y = 8.;
            kit::heading(
                ui,
                icons::NOTE_PENCIL,
                if editor.new {
                    tr!("New card", "新建卡片")
                } else {
                    tr!("Edit card", "编辑卡片")
                },
            );
            kit::section(ui, tr!("Title", "标题"));
            let title_id = ui.make_persistent_id(("title", card.id));
            let notes_id = ui.make_persistent_id(("notes", card.id));
            let save_key =
                crate::ui::research::assistant::local_save_key(ui, &[title_id, notes_id]);
            let title = ui.add(
                TextEdit::singleline(&mut card.title)
                    .id(title_id)
                    .hint_text(tr!("What needs to be done?", "要完成什么？"))
                    .desired_width(f32::INFINITY)
                    .char_limit(512),
            );
            if std::mem::take(&mut editor.focus_title) {
                title.request_focus();
            }
            kit::section(ui, tr!("Notes", "说明"));
            ScrollArea::vertical()
                .id_salt(("notes-scroll", card.id))
                .max_height(152.)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut card.notes)
                            .id(notes_id)
                            .hint_text(tr!("Acceptance criteria or context", "完成标准或背景"))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                });
            kit::section(ui, tr!("Stage", "阶段"));
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                for lane in Lane::ALL {
                    ui.selectable_value(&mut card.lane, lane, lane.label());
                }
            });
            kit::section(ui, tr!("Linked material · Optional", "关联材料 · 可选"));
            let mut valid = true;
            if let Some(link) = card.link {
                if let Some(name) = link.label(cx) {
                    let preview =
                        kit::caption(ui, egui::RichText::new(name), ui.available_width(), 3);
                    ui.add(egui::Label::new(preview)).on_hover_text(name);
                } else {
                    valid = false;
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        tr!(
                            "Material unavailable. Unlink it or choose another.",
                            "关联材料已不可用，请移除或重新选择。"
                        ),
                    );
                }
            }
            ui.horizontal_wrapped(|ui| {
                let picker = kit::action(ui, icons::PAPERCLIP, tr!("Link material", "关联材料"));
                egui::Popup::menu(&picker).show(|ui| {
                    ui.set_width((ui.ctx().content_rect().width() - 36.).clamp(140., 440.));
                    ScrollArea::vertical().max_height(255.).show(ui, |ui| {
                        let mut row = |ui: &mut Ui, link: Link, name: &str| {
                            let icon = match link {
                                Link::Paper(_) => icons::BOOKS,
                                Link::Evidence(_) => icons::BOOKMARK,
                            };
                            if kit::nav_row(ui, card.link == Some(link), icon, name, None).clicked()
                            {
                                card.link = Some(link);
                                ui.close();
                            }
                        };
                        kit::section(ui, tr!("Project papers · Title only", "课题论文 · 仅题名"));
                        let mut papers = cx
                            .papers
                            .iter()
                            .filter(|p| {
                                p.projects.contains(&cx.project_id) && !p.title.trim().is_empty()
                            })
                            .peekable();
                        if papers.peek().is_none() {
                            kit::muted(ui, tr!("No linked papers", "尚未关联论文"));
                        }
                        for paper in papers {
                            row(ui, Link::Paper(paper.id), &paper.title);
                        }
                        kit::section(ui, tr!("Saved evidence", "已存证据"));
                        let mut evidence = cx
                            .evidence
                            .iter()
                            .rev()
                            .filter(|e| !e.excerpt.trim().is_empty())
                            .peekable();
                        if evidence.peek().is_none() {
                            kit::muted(ui, tr!("No saved evidence", "尚未保存证据"));
                        }
                        for e in evidence {
                            row(ui, Link::Evidence(e.id), &e.excerpt);
                        }
                    });
                });
                if card.link.is_some()
                    && kit::action(ui, icons::X, tr!("Unlink", "移除关联")).clicked()
                {
                    card.link = None;
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                let ready = valid && !card.title.trim().is_empty();
                let saved = ui
                    .add_enabled_ui(ready, |ui| {
                        kit::primary(ui, icons::CHECK, tr!("Save card", "保存卡片"))
                            .on_hover_text("Ctrl+Enter")
                            .clicked()
                    })
                    .inner;
                if saved || (ready && save_key) {
                    choice = Some(true);
                }
                if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                    choice = Some(false);
                }
            });
        });
    choice
}
