//! One composition surface for the library, the split pane, and the paper reader.
use super::*;
use crate::ui::conversation::{self, starter, studio};
use egui::{Align, Layout, RichText, ScrollArea};

impl Chat {
    /// Whether the paper-trail pane is genuinely open (a pending receipt
    /// does not count), so surrounding layout can widen for the split.
    pub(in crate::ui::library) fn trail_open(&self) -> bool {
        self.trail.is_open()
    }

    pub(super) fn show(&mut self, ui: &mut Ui, panel: &mut Panel, cx: &mut Desk, reader: bool) {
        self.poll_trail(panel, cx, ui.ctx());
        if self.round.is_some() {
            ScrollArea::vertical()
                .id_salt("library-chat-review")
                .auto_shrink([false, false])
                .show(ui, |ui| self.review(ui, panel, cx));
            return;
        }
        let mut side = if panel.catalog_ready && !panel.loading {
            self.trail.split(ui, cx, self.thread)
        } else {
            None
        };
        let ui = side.as_mut().unwrap_or(ui);
        self.show_inner(ui, panel, cx, reader);
    }

    fn show_inner(&mut self, ui: &mut Ui, panel: &mut Panel, cx: &mut Desk, reader: bool) {
        if let Some(id) = self.auto_source.take() {
            cx.follow_discussion(ui.ctx(), id);
        }
        ui.set_width(ui.available_width());
        let empty = self.replies.is_empty();
        // The calm centered hero is only for a genuinely fresh chat. Any
        // draft, attachment or excerpt composes immediately: no tall logo
        // pushing the editor and its actions below the viewport.
        let draft = !self.query.trim().is_empty()
            || !self.mentions.is_empty()
            || self.references.active()
            || self.excerpt.is_some();
        let centered = !reader && !self.open && empty && !draft && starter::launch_fits(ui);
        if self.open || reader || matches!(self.range, Range::Paper(_)) || !empty {
            let mut dismiss = false;
            // Sides offers only one line of vertical space to its horizontal children.
            let title_rows = (ui.available_height() / 88.).clamp(2., 8.) as usize;
            egui::Sides::new().shrink_left().show(
                ui,
                |ui| {
                    if let Range::Paper(id) = self.range {
                        let title = panel
                            .display_titles
                            .get(&id)
                            .map(String::as_str)
                            .or_else(|| panel.catalog.paper(id).map(|p| p.meta.title.as_str()))
                            .or_else(|| {
                                cx.papers
                                    .iter()
                                    .find(|p| p.id == id)
                                    .map(|p| p.title.as_str())
                            })
                            .unwrap_or(tr!("Attached paper", "已选论文"));
                        let text = kit::caption(
                            ui,
                            kit::emphasis(title, 14.),
                            ui.available_width(),
                            title_rows,
                        );
                        ui.add(egui::Label::new(text)).on_hover_text(title);
                    } else if self.open {
                        ui.label(kit::emphasis(tr!("Assistant", "研究助手"), 15.));
                    } else if let Some(first) = self.replies.first() {
                        let title = first.query.lines().next().unwrap_or("");
                        let text =
                            kit::caption(ui, kit::emphasis(title, 15.), ui.available_width(), 2);
                        ui.add(egui::Label::new(text)).on_hover_text(title);
                    }
                },
                |ui| {
                    dismiss = self.open && kit::tool(ui, icons::X, tr!("Close", "关闭")).clicked();
                },
            );
            if dismiss {
                self.open = false;
                return;
            }
            if reader || self.open {
                ui.add_space(4.);
                ui.separator();
            }
        }
        let editor = ui.make_persistent_id(("library-chat-query", self.thread, reader));
        let height = ui.available_height();
        if centered {
            let (title, subtitle) = self.headline(panel);
            starter::launch(ui, title, subtitle, |ui| {
                self.composer(ui, panel, cx, reader, editor, height);
                if !self.query.trim().is_empty() {
                    starter::draft_hint(ui);
                }
            });
            return;
        }
        if empty && draft && !reader && !self.open {
            // Draft-first empty canvas (e.g. several attached papers): the
            // composer sits at the top with editor and actions in view, even
            // beside an open trail split. The bounded scroll area keeps a
            // very tall draft reachable without pushing the toolbar away;
            // chips and the editor keep their own nested caps inside it.
            ScrollArea::vertical()
                .id_salt(("library-chat-draft", editor))
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.composer(ui, panel, cx, reader, editor, height);
                });
            return;
        }
        studio::dock(ui, "library-chat-dock", |ui| {
            self.composer(ui, panel, cx, reader, editor, height)
        });
        let room = if reader || self.open {
            0.
        } else {
            ui.available_height()
        };
        ScrollArea::vertical()
            .id_salt(("chat-thread", editor, empty))
            .auto_shrink([false, false])
            .min_scrolled_height(0.)
            .stick_to_bottom(!empty && cx.paired.is_none())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if empty {
                    // A draft already owns the docked composer; the hero is
                    // only for an untouched canvas.
                    if !draft {
                        let (title, subtitle) = self.headline(panel);
                        starter::hero(ui, title, subtitle, room);
                    }
                } else {
                    self.transcript(ui, panel, cx);
                }
            });
    }

    fn composer(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        cx: &mut Desk,
        reader: bool,
        editor: egui::Id,
        height: f32,
    ) {
        let compact = ui.available_width() < 465.;
        let focused = ui.memory(|m| m.has_focus(editor));
        let enter = conversation::review_key(ui, editor, &mut self.composing);
        if !self.error.is_empty() || !self.info.is_empty() {
            ScrollArea::vertical()
                .id_salt("chat-notice")
                .max_height(74.)
                .show(ui, |ui| {
                    if !self.error.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, &self.error);
                    }
                    if !self.info.is_empty() {
                        ui.label(&self.info);
                    }
                });
        }
        self.context_bar(ui, panel, cx, reader);
        studio::input_frame(ui, focused).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.excerpt_chip(ui);
            let before = self.mentions.len();
            let had_notes = self.references.has_notes();
            let range = self.range;
            let showing = conversation::mentions(
                ui,
                cx,
                conversation::Composer {
                    query: &mut self.query,
                    papers: &mut self.mentions,
                    references: &mut self.references,
                    focus: &mut self.focus,
                    editor,
                    composing: self.composing,
                    enter,
                    project: range.scope(cx),
                    filter: &cx.library_focus,
                },
                || Self::base_ids(range, panel),
            );
            if self.mentions.len() > before {
                if matches!(self.range, Range::General | Range::Notes(_)) {
                    self.range = Range::All;
                }
                self.excerpt = None;
                self.use_pdf = conversation::next_pdf_mode(
                    before,
                    self.use_pdf,
                    &self.mentions,
                    &cx.papers,
                    true,
                );
                self.focus = true;
            }
            if self.references.has_notes() {
                self.excerpt = None;
            }
            if self.mentions.len() != before || had_notes != self.references.has_notes() {
                self.error.clear();
                self.prompt_start = self.replies.len();
                if !reader && !self.references.has_notes() && self.mentions.is_empty() {
                    self.range = Range::General;
                    self.use_pdf = false;
                }
            }
            let hint = if compact {
                tr!("Ask, or type @…", "提问，或用 @ 引用资料")
            } else if reader {
                tr!(
                    "Ask about this paper, or type @ to attach a source",
                    "就这篇论文提问，或用 @ 引用其他资料"
                )
            } else {
                tr!(
                    "Ask a question, or type @ to attach a source",
                    "输入问题，用 @ 引用论文或笔记"
                )
            };
            if studio::editor(ui, editor, &mut self.query, &mut self.focus, hint, height) {
                self.error.clear();
            }
            ui.add_space(6.);
            self.toolbar(ui, panel, cx, enter, showing);
            conversation::steward::hint(ui, &self.query);
        });
    }

    fn headline(&self, panel: &Panel) -> (&'static str, &'static str) {
        let title = if self.excerpt.is_some() {
            tr!("Selected passage", "已选原文片段")
        } else if self.references.active() || !self.mentions.is_empty() {
            tr!("Attached sources", "已引用的资料")
        } else {
            match self.range {
                Range::Paper(_) => tr!("Current paper", "当前论文"),
                Range::Selection => tr!("Selected papers", "所选论文"),
                Range::Results => tr!("Filtered papers", "筛选出的论文"),
                Range::Project => tr!("Project papers", "课题文献"),
                Range::Notes(_) => tr!("Notes", "笔记"),
                Range::Knowledge => tr!("Papers and notes", "论文与笔记"),
                Range::All | Range::General => tr!("What are you researching?", "今天想研究什么？"),
            }
        };
        let subtitle = if self.references.active()
            || !self.mentions.is_empty()
            || self.excerpt.is_some()
        {
            ""
        } else if self.range == Range::General {
            tr!("No sources attached", "未附带资料")
        } else if self.range == Range::All && panel.catalog_ready && panel.catalog.papers.is_empty()
        {
            tr!("Your library is empty", "文献库暂无论文")
        } else {
            ""
        };
        (title, subtitle)
    }

    fn context_bar(&mut self, ui: &mut Ui, panel: &mut Panel, cx: &mut Desk, reader: bool) {
        let mut trace = false;
        let tight = ui.available_width() < 560.;
        ui.horizontal(|ui| {
            studio::quiet(ui);
            self.scope_picker(ui, panel, cx);
            let range = self.effective_range();
            let project = range.scope(cx);
            let notes = range.notes();
            let papers =
                !matches!(range, Range::General | Range::Notes(_)) || !self.mentions.is_empty();
            if papers || notes {
                let inherited = &panel.view.query;
                let use_view = !inherited.year.is_empty()
                    || !inherited.venue.is_empty()
                    || !inherited.tag.is_empty()
                    || !inherited.folder.is_empty()
                    || inherited.status.is_some()
                    || inherited.has_pdf
                    || inherited.constellation.is_some();
                let pdf_only = papers
                    && (self.use_pdf || (range == Range::Knowledge && !self.references.active()));
                let subset = || {
                    // A stale or out-of-scope mention invalidates the selection, not just that row.
                    let ids = if papers {
                        self.allowed(panel).unwrap_or_else(|_| Some(HashSet::new()))
                    } else {
                        None
                    };
                    let note = if let Range::Notes(id) = range {
                        id
                    } else {
                        None
                    };
                    conversation::focus::Subset {
                        ids,
                        note,
                        pdf_only,
                        references: self.references.clone(),
                    }
                };
                let rows = matches!(range, Range::Results | Range::Selection)
                    .then(|| (panel.source_generation, panel.waiting_for_results()));
                let generation =
                    egui::Id::unique((range, &self.mentions, &self.references, rows, pdf_only));
                let project = if notes && self.references.has_project() {
                    Some(cx.project_id)
                } else {
                    project
                };
                if conversation::focus::picker(
                    ui,
                    &mut cx.library_focus,
                    &panel.catalog,
                    project,
                    papers,
                    notes,
                    use_view.then_some(inherited),
                    generation,
                    subset,
                ) {
                    let _ = cx.record_preference("limit", &cx.library_focus.limit().to_string());
                    self.error.clear();
                    self.prompt_start = self.replies.len();
                }
            }
            if !reader {
                let label = tr!("Trace field evolution", "追溯领域演进");
                let clicked = if tight {
                    kit::tool(ui, icons::GRAPH, label).clicked()
                } else {
                    kit::action(ui, icons::GRAPH, label).clicked()
                };
                if clicked {
                    trace = true;
                }
            }
        });
        if trace {
            self.open_local_trail(panel, cx, ui.ctx());
        }
        if !matches!(self.effective_range(), Range::General) || !self.mentions.is_empty() {
            if conversation::focus::applied(ui, &mut cx.library_focus) {
                self.prompt_start = self.replies.len();
                self.error.clear();
            }
        }
    }

    fn scope_picker(&mut self, ui: &mut Ui, panel: &Panel, cx: &Desk) {
        if self.references.active() || !self.mentions.is_empty() {
            ui.label(RichText::new(tr!("Attached", "已引用")).weak());
            return;
        }
        let selected = trf!("Selected ({})", "已选（{}）", panel.selection.len());
        let filtered = trf!("Filtered ({})", "筛选结果（{}）", panel.hits.len());
        let label = match self.range {
            Range::All => tr!("All papers", "全部文献"),
            Range::Selection => &selected,
            Range::Results => &filtered,
            Range::Project => tr!("Attached", "已引用"),
            Range::Notes(Some(id)) => panel
                .catalog
                .note(id)
                .map_or(tr!("Selected note", "所选笔记"), |n| n.title.as_str()),
            Range::Notes(None) => tr!("Notes", "笔记"),
            Range::Knowledge => tr!("Papers & notes", "论文与笔记"),
            Range::General => tr!("No sources", "不附材料"),
            Range::Paper(_) => return,
        };
        let glyph = if self.range.notes() {
            icons::NOTEBOOK
        } else {
            icons::BOOKS
        };
        let limit = (ui.available_width()
            - if ui.available_width() > 384. {
                204.
            } else {
                150.
            })
        .max(30.);
        let trigger = studio::chooser(ui, label, glyph, limit);
        egui::Popup::menu(&trigger).show(|ui| {
            ui.set_width(234.);
            kit::section(ui, tr!("Search scope", "资料范围"));
            for (range, text, icon) in [
                (Range::All, tr!("All papers", "全部文献"), icons::BOOKS),
                (Range::Notes(None), tr!("Notes", "笔记"), icons::NOTEBOOK),
                (
                    Range::Knowledge,
                    tr!("Papers & notes", "论文与笔记"),
                    icons::STACK,
                ),
                (Range::Selection, selected.as_str(), icons::CHECK_CIRCLE),
                (Range::Results, tr!("Filtered", "筛选结果"), icons::FUNNEL),
                (
                    Range::General,
                    tr!("No sources", "不附材料"),
                    icons::CHAT_CIRCLE_TEXT,
                ),
            ] {
                if range.notes() && cx.vault.is_none() {
                    continue;
                }
                if kit::menu_option(ui, self.range == range, icon, text, "").clicked() {
                    if range != self.range {
                        self.close_trail();
                        self.range = range;
                        self.mentions.clear();
                        self.excerpt = None;
                        self.prompt_start = self.replies.len();
                        self.error.clear();
                    }
                    ui.close();
                }
            }
        });
    }

    fn excerpt_chip(&mut self, ui: &mut Ui) {
        let Some(item) = self.excerpt.as_ref() else {
            return;
        };
        let remove = ui
            .horizontal(|ui| {
                if let Source::Pdf { page, .. } = &item.source {
                    ui.label(
                        kit::emphasis(trf!("p. {page}", "第 {page} 页"), 12.)
                            .color(ui.visuals().hyperlink_color),
                    );
                }
                let w = (ui.available_width() - 39.).max(18.);
                ui.add_sized(
                    [w, 24.],
                    egui::Label::new(RichText::new(&item.text).small()).truncate(),
                )
                .on_hover_text(&item.text);
                kit::tool(ui, icons::X, tr!("Remove excerpt", "移除片段")).clicked()
            })
            .inner;
        if remove {
            self.excerpt = None;
            self.error.clear();
        }
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        cx: &mut Desk,
        enter: bool,
        showing: bool,
    ) {
        let mut submit = false;
        ui.horizontal(|ui| {
            studio::quiet(ui);
            let add = studio::add_button(ui);
            if add.clicked() {
                studio::request_mention(&mut self.query, &mut self.focus);
            }
            let action = request::action(self.query.trim());
            let normal = action == Action::Question;
            if normal
                && !self.range.notes()
                && (!self.mentions.is_empty()
                    || self.range != Range::General && !panel.catalog.papers.is_empty())
            {
                let label = tr!("Use PDF passages", "使用 PDF 原文");
                let active = self.use_pdf;
                let color = if active {
                    ui.visuals().hyperlink_color
                } else {
                    ui.visuals().weak_text_color()
                };
                let icon = kit::icon(icons::FILE_PDF).size(17.).color(color);
                let button = egui::Button::selectable(
                    active,
                    (icon, RichText::new("PDF").size(13.).color(color)),
                )
                .gap(4.);
                let tip = if active {
                    tr!(
                        "PDF text included · Switch to metadata",
                        "已选择原文 · 点击改为仅题录"
                    )
                } else {
                    tr!("Metadata only · Add PDF passages", "仅题录 · 点击加入原文")
                };
                if ui
                    .add(button.corner_radius(9))
                    .accessible_name(label)
                    .on_hover_text(tip)
                    .clicked()
                {
                    self.use_pdf = !active;
                    self.error.clear();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let verify = action == Action::Verify;
                let command = conversation::steward::is_command_text(&self.query);
                let local_command = command
                    && (conversation::steward::is_slash_command_text(&self.query)
                        || !conversation::selector::available(cx, &self.route, true));
                let available =
                    verify || command || conversation::selector::available(cx, &self.route, true);
                let can_send = available
                    && self.round.is_none()
                    && !self.query.trim().is_empty()
                    && !self.composing
                    && !showing
                    && !ui.ctx().any_popup_open();
                let hint = if !available {
                    tr!("Set a default model first.", "请先设置默认模型。")
                } else if showing {
                    tr!(
                        "Choose a reference or press Esc.",
                        "请先选择引用，或按 Esc 取消。"
                    )
                } else {
                    tr!("Type a question first.", "请先输入问题。")
                };
                let send = studio::send(
                    ui,
                    can_send,
                    if verify {
                        tr!("Review records", "核对题录")
                    } else if local_command {
                        tr!("Review action", "核对操作")
                    } else {
                        tr!("Ask", "提问")
                    },
                )
                .on_disabled_hover_text(hint);
                submit = can_send && (send.clicked() || enter);
                if verify {
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr!("Publication check", "核实发表")).weak(),
                        )
                        .truncate(),
                    );
                } else {
                    use conversation::selector::{self, Selection};
                    let state =
                        selector::show_library(ui, cx, &mut self.route, submit && !local_command);
                    if matches!(state, Selection::Changed) {
                        self.prompt_start = self.replies.len();
                    }
                    if !local_command {
                        submit &= matches!(state, Selection::Ready);
                    }
                }
            });
        });
        if submit {
            match self.steward_command(cx) {
                Ok(true) => {}
                Ok(false) => {
                    if let Err(error) = self.submit(panel, cx, ui.ctx()) {
                        self.error = error.to_string();
                    }
                }
                Err(error) => self.error = error.to_string(),
            }
        }
    }

    fn transcript(&mut self, ui: &mut Ui, panel: &mut Panel, cx: &mut Desk) {
        let mut trail_click = None;
        let mut review_click = None;
        for (i, turn) in self.replies.iter().enumerate() {
            if self.jump == Some(i) {
                ui.scroll_to_cursor(Some(Align::Min));
                self.jump = None;
            }
            ui.push_id(i, |ui| {
                ui.add_space(16.);
                crate::ui::theme::motion::enter(ui, (self.thread, i));
                studio::user_message(ui, &turn.query);
                if studio::response_heading(
                    ui,
                    &turn.model,
                    Some(tr!("Copy evidence card", "复制证据卡")),
                ) {
                    citations::copy_card(ui, turn, panel);
                }
                conversation::output::show(ui, cx, &turn.details, Some(&turn.coverage));
                let active = cx.paired.as_ref().and_then(|(id, source, excerpt)| {
                    (*id == turn.discussion)
                        .then(|| {
                            citations::paired_position(
                                turn.evidence.iter().map(|p| (&p.source, p.text.as_str())),
                                source,
                                excerpt,
                            )
                        })
                        .flatten()
                });
                if let Some(cite) = citations::show(ui, turn, active)
                    && let Some(item) = turn.evidence.get(cite)
                {
                    if super::current_source(cx, item) {
                        cx.pair_source(item.source.clone(), &item.text, turn.discussion, false);
                    } else {
                        cx.status(stale().to_string());
                    }
                }
                if !turn.trail.edges.is_empty() {
                    if trail::turn_current(panel, cx, self.thread, &turn.trail) {
                        let pairing = conversation::trail::Pairing {
                            turn: turn.discussion,
                            thread: self.thread,
                            references: None,
                        };
                        if let Some(visit) = self.trail.inline(
                            ui,
                            cx,
                            i,
                            &turn.trail.papers,
                            &turn.trail.edges,
                            pairing,
                        ) {
                            trail_click = Some((i, visit));
                        }
                    } else {
                        ui.weak(tr!(
                            "Trail sources changed. Reselect them to review this graph.",
                            "轨迹来源已变化，请重新选择后再核对。"
                        ));
                    }
                }
                if let Some(proposal) = self.proposals.get(&i).cloned()
                    && conversation::steward::proposal_bar(ui, &proposal.call)
                {
                    review_click = Some(i);
                }
                if turn.trail.papers.len() >= 2
                    && (turn.local || !turn.trail.edges.is_empty())
                    && kit::action(ui, icons::GRAPH, tr!("Paper trail", "论文轨迹")).clicked()
                {
                    trail_click = Some((i, conversation::trail::Visit::Full));
                }
                if (!turn.papers.is_empty() || !turn.evidence.is_empty())
                    && kit::action(
                        ui,
                        icons::COPY,
                        tr!("Copy review Markdown", "复制综述 Markdown"),
                    )
                    .clicked()
                {
                    review_handoff::copy_markdown(ui, turn, panel);
                }
                if !turn.local && self.history_project.is_none() && i >= self.history_start {
                    if let Some(id) = turn.discussion {
                        panel.graph_receipt(ui, cx, id);
                    }
                    self.activity.team.show(
                        ui,
                        cx,
                        conversation::team::Subject {
                            turn: i,
                            question: &turn.query,
                            answer: &turn.answer,
                            project: false,
                            route: &self.route,
                        },
                        i + 1 == self.replies.len() && !self.references.has_project(),
                    );
                }
                ui.add_space(13.);
            });
        }
        if let Some((index, visit)) = trail_click {
            match visit {
                conversation::trail::Visit::Full => {
                    self.open_turn_trail(panel, cx, ui.ctx(), index)
                }
                _ => self.visit_turn_trail(panel, cx, ui.ctx(), index, visit),
            }
        }
        if let Some(index) = review_click {
            self.review_proposal(cx, index);
        }
    }
}
