use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum List {
    Values(Field),
    Section,
    Status,
    VenueKind,
    Ccf,
}

fn facet<R>(ui: &mut Ui, label: &str, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let width = if ui.available_width() < 330. {
        70.
    } else {
        90.
    };
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(width, 30.),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(width);
                ui.label(label);
            },
        );
        draw(ui)
    })
    .inner
}

fn input(ui: &mut Ui, value: &mut String, width: f32, label: &str, hint: &str) -> bool {
    ui.add(
        TextEdit::singleline(value)
            .margin(Margin::symmetric(8, 5))
            .min_size(vec2(0., 30.))
            .desired_width(width)
            .hint_text(hint)
            .background_color(ui.visuals().panel_fill),
    )
    .accessible_name(label)
    .changed()
}

fn years(ui: &mut Ui, filter: &mut Filter) -> bool {
    facet(ui, tr!("Year", "年份"), |ui| {
        let dash = RichText::new("–").weak();
        let width = (ui.available_width()
            - kit::text_width(ui, dash.clone())
            - 2. * ui.spacing().item_spacing.x)
            * 0.5;
        let start = tr!("From", "起始年");
        let end = tr!("Through", "截至年");
        let changed = input(ui, &mut filter.start, width, start, start);
        ui.label(dash);
        input(ui, &mut filter.end, width, end, end) || changed
    })
}

fn chip(ui: &mut Ui, width: f32, text: &str, selected: bool) -> egui::Response {
    let mut button = Button::new(text).selected(selected);
    if selected {
        button = button
            .fill(ui.visuals().selection.bg_fill)
            .stroke(egui::Stroke::new(1., ui.visuals().hyperlink_color));
    }
    ui.add_sized([width, 30.], button)
}

pub(super) fn budget(ui: &mut Ui, filter: &mut Filter) {
    facet(ui, tr!("Excerpts", "引用片段"), |ui| {
        let width = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
        for (n, text) in [(3, "3"), (6, "6"), (12, "12")] {
            if chip(ui, width, text, filter.limit() == n)
                .on_hover_text(trf!(
                    "Use up to {n} matching excerpts in this answer",
                    "本次回答最多引用 {n} 条匹配片段"
                ))
                .clicked()
            {
                filter.set_limit(n);
            }
        }
    });
}

fn suggestions(ui: &mut Ui, choices: &[String], value: &mut String) -> bool {
    if choices.is_empty() {
        ui.weak(tr!("No values in this scope", "此范围没有可选值"));
        return false;
    }
    let mut changed = false;
    let height = (ui.ctx().content_rect().height() - 52.).clamp(30., 220.);
    ScrollArea::vertical()
        .max_height(height)
        .show_rows(ui, 30., choices.len(), |ui, range| {
            for item in &choices[range] {
                let selected = value == item;
                if ui
                    .add_sized(
                        [ui.available_width(), 30.],
                        Button::selectable(selected, item).truncate(),
                    )
                    .accessible_name(item)
                    .on_hover_text(item)
                    .clicked()
                {
                    if selected {
                        value.clear();
                    } else {
                        value.clone_from(item);
                    }
                    changed = true;
                }
            }
        });
    changed
}

// Keep the parent's memory popup alive. Only the currently open list owns pointer input.
fn list(
    open: &mut Option<List>,
    kind: List,
    anchor: &egui::Response,
    width: f32,
    draw: impl FnOnce(&mut Ui) -> bool,
) -> bool {
    if anchor.clicked() {
        *open = Some(kind);
    }
    if *open != Some(kind) {
        return false;
    }
    let mut visible = true;
    let chosen = Popup::from_response(anchor)
        .open_bool(&mut visible)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(RectAlign::BOTTOM_END)
        .gap(3.)
        .width(width)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().interact_size.y = 30.;
            ui.spacing_mut().item_spacing.y = 2.;
            draw(ui)
        })
        .is_some_and(|response| response.inner);
    if chosen || !visible {
        *open = None;
        anchor.ctx.request_repaint();
    }
    chosen
}

fn dropdown<T: Copy + PartialEq>(
    ui: &mut Ui,
    open: &mut Option<List>,
    kind: List,
    selected: &mut Option<T>,
    all: &str,
    options: &[T],
    label: impl Fn(T) -> &'static str,
) -> bool {
    let current = selected.map(&label).unwrap_or(all);
    let width = ui.available_width();
    let anchor = ui
        .add_sized(
            [width, 30.],
            Button::new(kit::row_text(current))
                .right_text(kit::icon(icons::CARET_DOWN).size(13.))
                .truncate(),
        )
        .on_hover_text(current);
    list(open, kind, &anchor, width, |ui| {
        let height = (ui.ctx().content_rect().height() - 52.).clamp(30., 250.);
        ScrollArea::vertical()
            .max_height(height)
            .show(ui, |ui| {
                let mut changed = ui.selectable_value(selected, None, all).clicked();
                for &option in options {
                    changed |= ui
                        .selectable_value(selected, Some(option), label(option))
                        .clicked();
                }
                changed
            })
            .inner
    })
}

impl Draft {
    fn exact(&mut self, ui: &mut Ui, scope: &Scope<'_>, field: Field) -> bool {
        let (label, browse, value) = match field {
            Field::Tag => (
                tr!("Tag", "标签"),
                tr!("Browse tags", "选择标签"),
                &mut self.filter.tag,
            ),
            Field::Venue => (
                tr!("Venue", "刊会"),
                tr!("Browse venues", "选择刊会"),
                &mut self.filter.venue,
            ),
            Field::Folder => (
                tr!("Folder", "文献夹"),
                tr!("Browse folders", "选择文献夹"),
                &mut self.filter.folder,
            ),
        };
        facet(ui, label, |ui| {
            let width = ui.available_width();
            let edited = input(
                ui,
                value,
                width - 32. - ui.spacing().item_spacing.x,
                label,
                tr!("Exact match", "输入或选择，精确匹配"),
            );
            let anchor = ui
                .add_sized(
                    [32., 30.],
                    Button::new(kit::icon(icons::CARET_DOWN).size(14.)),
                )
                .accessible_name(browse)
                .on_hover_text(browse);
            let picked = list(&mut self.open, List::Values(field), &anchor, width, |ui| {
                if self
                    .choices
                    .as_ref()
                    .is_none_or(|(current, _)| *current != field)
                {
                    self.choices = Some((field, scope.choices(field)));
                }
                suggestions(ui, &self.choices.as_ref().unwrap().1, value)
            });
            edited || picked
        })
    }

    fn status(&mut self, ui: &mut Ui) -> bool {
        const STATES: [ReadState; 3] = [ReadState::Unread, ReadState::Paused, ReadState::Read];
        facet(ui, tr!("Status", "阅读状态"), |ui| {
            let any = tr!("Any", "不限");
            let width = (ui.available_width() - 3. * ui.spacing().item_spacing.x) / 4.;
            if width < 68. {
                return dropdown(
                    ui,
                    &mut self.open,
                    List::Status,
                    &mut self.filter.status,
                    any,
                    &STATES,
                    ReadState::label,
                );
            }
            let mut changed = false;
            for option in [None, Some(STATES[0]), Some(STATES[1]), Some(STATES[2])] {
                let selected = self.filter.status == option;
                let text = option.map_or(any, ReadState::label);
                if chip(ui, width, text, selected).clicked() && !selected {
                    self.filter.status = option;
                    changed = true;
                }
            }
            changed
        })
    }

    fn venue_ccf(&mut self, ui: &mut Ui) -> bool {
        facet(ui, tr!("Rating", "评级"), |ui| {
            let any = tr!("Any", "不限");
            let total = ui.available_width();
            let half = ((total - ui.spacing().item_spacing.x) / 2.).max(60.);
            let mut changed = false;
            ui.allocate_ui_with_layout(
                vec2(half, 30.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(half);
                    changed |= dropdown(
                        ui,
                        &mut self.open,
                        List::VenueKind,
                        &mut self.filter.venue_kind,
                        any,
                        &[
                            VenueKind::Journal,
                            VenueKind::Conference,
                            VenueKind::Workshop,
                            VenueKind::Preprint,
                        ],
                        VenueKind::label,
                    );
                },
            );
            ui.allocate_ui_with_layout(
                vec2(half, 30.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(half);
                    let current = if self.filter.ccf.is_empty() {
                        any.to_owned()
                    } else {
                        format!("CCF {}", self.filter.ccf)
                    };
                    let anchor = ui
                        .add_sized(
                            [half, 30.],
                            Button::new(kit::row_text(current.clone()))
                                .right_text(kit::icon(icons::CARET_DOWN).size(13.))
                                .truncate(),
                        )
                        .accessible_name(tr!("CCF rating", "CCF 评级"))
                        .on_hover_text(current);
                    let picked = list(&mut self.open, List::Ccf, &anchor, half, |ui| {
                        let mut picked_any = false;
                        if ui
                            .selectable_label(self.filter.ccf.is_empty(), any)
                            .clicked()
                        {
                            self.filter.ccf.clear();
                            picked_any = true;
                        }
                        for rank in ["A", "B", "C"] {
                            if ui.selectable_label(self.filter.ccf == rank, rank).clicked() {
                                self.filter.ccf = rank.to_owned();
                                picked_any = true;
                            }
                        }
                        picked_any
                    });
                    changed |= picked;
                },
            );
            changed
        })
    }

    pub(super) fn fields(
        &mut self,
        ui: &mut Ui,
        scope: &Scope<'_>,
        inherited: Option<&LibraryQuery>,
    ) -> bool {
        // Dense filter rows: 4pt rhythm keeps every facet reachable without
        // scrolling at common heights (the scroll area caps the rest).
        ui.spacing_mut().item_spacing.y = 4.;
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(kit::emphasis(tr!("Match", "匹配条件"), 15.));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let limit = self.filter.limit();
                if ui
                    .add_enabled(
                        self.filter.active(),
                        Button::new(tr!("Clear", "清空")).frame_when_inactive(false),
                    )
                    .on_hover_text(tr!(
                        "Clear conditions, keep the excerpt limit",
                        "清空条件，保留片段数量"
                    ))
                    .clicked()
                {
                    self.filter = Filter::default();
                    self.filter.set_limit(limit);
                    changed = true;
                }
                if let Some(query) = inherited
                    && ui
                        .add(
                            Button::new(tr!("Use library filters", "沿用文献库筛选"))
                                .frame_when_inactive(false),
                        )
                        .clicked()
                {
                    self.filter = Filter::from_query(query);
                    self.filter.set_limit(limit);
                    changed = true;
                }
            });
        });
        let title = tr!("Title", "标题");
        changed |= facet(ui, title, |ui| {
            input(
                ui,
                &mut self.filter.title,
                ui.available_width(),
                title,
                tr!(
                    "All keywords, separated by spaces",
                    "空格分隔，包含全部关键词"
                ),
            )
        });
        changed |= self.exact(ui, scope, Field::Tag);
        if scope.notes || self.filter.section.is_some() {
            changed |= facet(ui, tr!("Section", "笔记分区"), |ui| {
                dropdown(
                    ui,
                    &mut self.open,
                    List::Section,
                    &mut self.filter.section,
                    tr!("All sections", "全部分区"),
                    &NOTE_DIRS,
                    section_label,
                )
            });
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(kit::emphasis(tr!("Publication", "发表信息"), 15.));
            if scope.notes {
                ui.label(
                    RichText::new(if scope.papers {
                        tr!("Papers and reports only", "仅文献和精读报告")
                    } else {
                        tr!("Reading reports only", "仅精读报告")
                    })
                    .small()
                    .weak(),
                );
            }
        });
        changed |= years(ui, &mut self.filter);
        changed |= self.exact(ui, scope, Field::Venue);
        changed |= self.venue_ccf(ui);
        changed |= self.status(ui);
        if scope.papers || !self.filter.folder.is_empty() || self.filter.pdf_only {
            ui.separator();
            ui.label(kit::emphasis(tr!("Paper records", "文献记录"), 15.));
            changed |= self.exact(ui, scope, Field::Folder);
            changed |= facet(ui, tr!("File", "原文"), |ui| {
                ui.checkbox(&mut self.filter.pdf_only, tr!("With PDF", "已关联 PDF"))
                    .changed()
            });
        }
        changed
    }
}
