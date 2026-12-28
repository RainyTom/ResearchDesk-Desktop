use super::*;
use crate::ui::{
    conversation::{
        self,
        selector::{self, Selection},
        studio,
    },
    diff, source,
};
use rd_research::Action;

impl Chat {
    pub(super) fn waiting_questions(&mut self, ui: &mut Ui) {
        let Some(next) = self.queued.front().map(|d| &d.input) else {
            return;
        };
        let n = self.queued.len();
        let mut open = false;
        let mut remove = false;
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(trf!("Queued ({n})", "待提问（{n}）"));
                if !self.busy() {
                    let label = if self.has_draft() {
                        tr!("Keep draft & switch", "保留草稿并切换")
                    } else {
                        tr!("Open next", "打开下一条")
                    };
                    open = kit::action(ui, icons::ARROW_SQUARE_OUT, label).clicked();
                }
                remove = kit::tool(
                    ui,
                    icons::X,
                    tr!("Discard queued question", "丢弃这条待提问内容"),
                )
                .clicked();
            });
            ui.add(egui::Label::new(&next.query).truncate())
                .on_hover_text(&next.query);
            if let Some(item) = next.evidence.first() {
                ui.add(egui::Label::new(&item.excerpt).truncate())
                    .on_hover_text(&item.excerpt);
            }
            if self.busy() {
                kit::muted(
                    ui,
                    tr!("Finish the current request first.", "请先处理当前请求。"),
                );
            }
        });
        if remove {
            self.queued.pop_front();
        } else if open {
            self.open_next();
        }
    }

    fn context_controls(&mut self, ui: &mut Ui, cx: &mut Desk) {
        self.waiting_questions(ui);
        if self.first < self.history.len() && self.local.is_some() {
            ui.weak(tr!(
                "Using reviewed excerpts without earlier turns.",
                "本轮按勾选的片段提问，不带历史问答。"
            ));
        } else if self.first < self.history.len() && self.uses_library() && cx.focus.constrained() {
            ui.weak(tr!(
                "Earlier turns are excluded from this filtered search.",
                "已筛选资料，本次不携带历史问答。"
            ));
        } else if self.first < self.history.len() {
            let mut include = !self.omit_history;
            let n = self.history.len() - self.first;
            if ui
                .checkbox(
                    &mut include,
                    trf!("Include previous turns ({n})", "带上此前 {n} 轮问答"),
                )
                .changed()
            {
                self.omit_history = !include;
                self.allow_runs = false;
            }
        }
        if !self.input.files.is_empty() {
            self.files(ui);
        }
        self.evidence(ui, cx);
        if !self.input.evidence.is_empty()
            || !self.input.files.is_empty()
            || (!self.omit_history
                && self.history[self.first..]
                    .iter()
                    .any(|t| t.context.needs_run_consent()))
        {
            ui.checkbox(
                &mut self.allow_runs,
                tr!(
                    "Allow run data this turn if included",
                    "仅本轮允许发送所含运行数据"
                ),
            );
        }
    }

    fn source_picker(&mut self, ui: &mut Ui, cx: &Desk) -> bool {
        if self.input.references.active() || !self.input.papers.is_empty() {
            ui.weak(tr!("Attached", "已引用"));
            return false;
        }
        let lookup = (self.input.search_pdfs, self.input.search_notes);
        let options = [
            (
                (false, false),
                tr!("No sources", "不附材料"),
                icons::CHAT_CIRCLE_TEXT,
            ),
            ((true, false), tr!("Papers", "课题论文"), icons::FILE_PDF),
            ((false, true), tr!("Notes", "课题笔记"), icons::NOTEBOOK),
            (
                (true, true),
                tr!("Papers & notes", "论文与笔记"),
                icons::STACK,
            ),
        ];
        let (_, label, icon) = options.iter().find(|o| o.0 == lookup).unwrap();
        let width = (ui.available_width()
            - if ui.available_width() >= 395. {
                215.
            } else {
                150.
            })
        .max(30.);
        let menu = studio::chooser(ui, label, icon, width);
        let mut updated = false;
        egui::Popup::menu(&menu).show(|ui| {
            ui.set_width(272_f32.min(ui.ctx().content_rect().width() - 42.));
            kit::section(ui, tr!("Project sources", "课题资料范围"));
            for ((pdf, notes), title, glyph) in options {
                let allow = !notes || cx.vault.is_some();
                if ui
                    .add_enabled_ui(allow, |ui| {
                        kit::menu_option(ui, lookup == (pdf, notes), glyph, title, "")
                    })
                    .inner
                    .on_disabled_hover_text(tr!(
                        "Open a vault to include notes.",
                        "请先打开笔记所在目录。"
                    ))
                    .clicked()
                {
                    self.input.search_pdfs = pdf;
                    self.input.search_notes = notes;
                    updated = lookup != (pdf, notes);
                    ui.close();
                }
            }
        });
        updated
    }

    fn sources_bar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut updated = false;
        let mut trace = false;
        let tight = ui.available_width() < 560.;
        ui.horizontal_wrapped(|ui| {
            studio::quiet(ui);
            updated |= self.source_picker(ui, cx);
            if let Some(catalog) = &cx.note_catalog && self.uses_library() {
                let committed = conversation::focus::picker(ui, &mut cx.focus, catalog, Some(cx.project_id),
                    self.input.search_pdfs || !self.input.papers.is_empty(), self.input.search_notes, None,
                    egui::Id::unique((&self.input.papers, &self.input.references, self.input.search_pdfs)), || conversation::focus::Subset {
                        ids: (!self.input.papers.is_empty()).then(|| self.input.papers.iter().copied().collect()),
                        note: None, pdf_only: self.input.search_pdfs, references: self.input.references.clone(),
                    });
                if committed {
                    let _ = cx.record_preference("limit", &cx.focus.limit().to_string());
                }
                updated |= committed;
            }
            if kit::action(ui, icons::GRAPH, tr!("Research direction", "研究方向")).clicked() {
                self.trail.open_current(cx, self.thread);
            }
            if !self.busy() && self.trail_eligible(cx) {
                let label = tr!("Trace field evolution", "追踪领域演进");
                let tip = tr!(
                    "Queue a reviewable question over the scoped project papers. Nothing is sent until you review and ask.",
                    "按当前课题论文范围排入一条可核对的问题；经你核对并提问前不发送任何内容。"
                );
                trace = if tight {
                    kit::command(
                        ui,
                        egui::Button::new(kit::icon(icons::GIT_BRANCH))
                            .frame_when_inactive(false)
                            .min_size(egui::vec2(30., 28.)),
                        0.,
                    )
                    .accessible_name(label)
                    .on_hover_text(tip)
                    .clicked()
                } else {
                    kit::action(ui, icons::GIT_BRANCH, label).on_hover_text(tip).clicked()
                };
            }
        });
        if self.uses_library() {
            updated |= conversation::focus::applied(ui, &mut cx.focus);
        }
        if trace {
            self.trace_evolution(cx);
        }
        if updated {
            self.allow_runs = false;
            self.omit_history = !self.history.is_empty();
            self.error.clear();
        }
    }

    pub(super) fn composer(&mut self, ui: &mut Ui, cx: &mut Desk, height: f32) {
        let tight = ui.available_width() < 465.;
        let details = !self.queued.is_empty()
            || !self.input.files.is_empty()
            || !self.input.evidence.is_empty()
            || self.first < self.history.len();
        if details {
            ScrollArea::vertical()
                .id_salt(("chat-context", self.thread))
                .min_scrolled_height(20.)
                .max_height((height * 0.23).clamp(42., 138.))
                .auto_shrink([false, true])
                .show(ui, |ui| self.context_controls(ui, cx));
        }
        let editor = egui::Id::unique(("agent-prompt", self.editor));
        let focused = ui.memory(|m| m.has_focus(editor));
        let enter = conversation::review_key(ui, editor, &mut self.composing);
        self.sources_bar(ui, cx);
        studio::input_frame(ui, focused).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let previous = self.input.papers.len();
            let had_notes = self.input.references.has_notes();
            let choosing = conversation::mentions(ui, cx, conversation::Composer {
                query: &mut self.input.query, papers: &mut self.input.papers,
                references: &mut self.input.references, focus: &mut self.focus, editor,
                composing: self.composing, enter, project: Some(cx.project_id), filter: &cx.focus,
            }, || None);
            let has_notes = self.input.references.has_notes();
            if self.input.papers.len() != previous {
                self.input.search_pdfs = conversation::next_pdf_mode(
                    previous, self.input.search_pdfs, &self.input.papers, &cx.papers, self.input.references.active(),
                );
                if !has_notes { self.input.search_notes = false; }
                self.allow_runs = false;
            }
            if has_notes {
                self.input.search_notes = true;
                if self.input.papers.is_empty() { self.input.search_pdfs = false; }
            } else if had_notes {
                self.input.search_notes = false;
                self.allow_runs = false;
            }
            if !self.input.papers.is_empty() {
                let label = if tight {
                    tr!("Include PDF passages", "包含 PDF 原文")
                } else {
                    tr!("Include passages from attached PDFs", "检索所附论文的原文片段")
                };
                ui.checkbox(&mut self.input.search_pdfs, label).on_hover_text(tr!(
                    "Only matching excerpts enter the review. A paper mention by itself includes title and key only.",
                    "只将选出的片段放入发送预览。仅 @ 论文时使用题名和标识。"
                ));
            }
            if self.input.query.trim_end().ends_with('@') && self.worker.is_none() && !cx.project_roots.is_empty() {
                let mut pick = None;
                ui.horizontal_wrapped(|ui| {
                    for (root,path) in &cx.project_roots {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if kit::action(ui,icons::FOLDER,&name).clicked() { pick = Some(*root); }
                    }
                });
                if let Some(root) = pick {
                    self.input.query.truncate(self.input.query.trim_end().len() - 1);
                    self.pick_file(ui, cx, root);
                }
            }
            let hint = if tight {
                tr!("Ask, or type @…", "提问，或用 @ 引用资料")
            } else {
                match self.input.goal {
                    rd_research::Goal::Writing => tr!("What should this section say? Attach sources with @.", "想写哪一段？用 @ 引用资料。"),
                    rd_research::Goal::Improve => tr!("Describe the results you want to compare…", "想比较什么？直接说目标和已知条件。"),
                    _ => tr!("Ask a question, or type @ to attach a source", "输入问题，用 @ 引用论文或笔记"),
                }
            };
            if studio::editor(ui, editor, &mut self.input.query, &mut self.focus, hint, height) {
                self.error.clear();
            }
            ui.add_space(6.);
            self.toolbar(ui, cx, enter, choosing);
            conversation::steward::hint(ui, &self.input.query);
        });
    }

    fn pick_file(&mut self, ui: &Ui, cx: &Desk, root: RootId) {
        self.error.clear();
        self.allow_runs = false;
        self.worker = Some(Worker::local(ui.ctx(), cx, move |io, _| {
            io.pick(root).map(Event::Picked)
        }));
    }

    fn material_menu(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let add = studio::add_button(ui);
        egui::Popup::menu(&add)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(298_f32.min(ui.ctx().content_rect().width() - 48.));
                if kit::nav_row(
                    ui,
                    false,
                    icons::BOOKS,
                    tr!("Attach paper or note", "引用论文或笔记"),
                    Some("@"),
                )
                .clicked()
                {
                    studio::request_mention(&mut self.input.query, &mut self.focus);
                    ui.close();
                }
                if cx.project_roots.is_empty() {
                    if kit::action(ui, icons::FOLDER_OPEN, tr!("Link code folder", "关联工程"))
                        .clicked()
                    {
                        cx.emit(Intent::AttachProject);
                        ui.close();
                    }
                } else {
                    kit::section(ui, tr!("Attach project file", "引用工程文件"));
                    let mut pick = None;
                    for (root, path) in &cx.project_roots {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if kit::nav_row(ui, false, icons::PAPERCLIP, &name, None)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            pick = Some(*root);
                        }
                    }
                    if let Some(root) = pick {
                        self.pick_file(ui, cx, root);
                        ui.close();
                    }
                }
                if !cx.evidence.is_empty() {
                    ui.separator();
                    kit::section(ui, tr!("Project evidence", "课题证据"));
                    ScrollArea::vertical().max_height(190.).show(ui, |ui| {
                        for item in &cx.evidence {
                            let checked = self.input.evidence.iter().any(|e| e.id == item.id);
                            let icon = if checked {
                                icons::CHECK_CIRCLE
                            } else {
                                icons::QUOTES
                            };
                            let row = ui
                                .push_id(item.id, |ui| {
                                    kit::nav_row(ui, checked, icon, &item.excerpt, None)
                                })
                                .inner;
                            if row.on_hover_text(&item.excerpt).clicked() {
                                self.allow_runs = false;
                                if checked {
                                    self.input.evidence.retain(|e| e.id != item.id);
                                } else {
                                    self.input.evidence.push(item.clone());
                                }
                            }
                        }
                    });
                }
            });
    }

    fn toolbar(&mut self, ui: &mut Ui, cx: &mut Desk, enter: bool, choosing: bool) {
        let mut submit = false;
        let mut collect = false;
        let mut review_next = false;
        let mut command_pressed = false;
        ui.horizontal(|ui| {
            studio::quiet(ui);
            self.material_menu(ui, cx);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let needs_sources =
                    (self.input.search_pdfs || self.input.search_notes) && self.local.is_none();
                let command = conversation::steward::is_command_text(&self.input.query);
                let local_command = command
                    && (conversation::steward::is_slash_command_text(&self.input.query)
                        || !selector::available(cx, &self.route, false));
                let can_continue =
                    needs_sources || command || selector::available(cx, &self.route, false);
                let ready = !choosing
                    && !self.input.query.trim().is_empty()
                    && !self.busy()
                    && self.local.as_ref().is_none_or(|t| t.ready(cx, &self.input))
                    && !self.composing
                    && !ui.ctx().any_popup_open()
                    && can_continue;
                let hint = if !can_continue {
                    tr!("Set a default model first.", "请先设置默认模型。")
                } else if choosing {
                    tr!(
                        "Choose a reference or press Esc.",
                        "请先选择引用，或按 Esc 取消。"
                    )
                } else if self.input.query.trim().is_empty() {
                    tr!("Type a question first.", "请先输入问题。")
                } else {
                    tr!("Review the selected sources.", "请检查引用范围和所选片段。")
                };
                let button = studio::send(
                    ui,
                    ready,
                    if local_command {
                        tr!("Review action", "核对操作")
                    } else {
                        tr!("Ask", "提问")
                    },
                )
                .on_disabled_hover_text(hint);
                let pressed = ready && (button.clicked() || enter);
                let state = selector::show(
                    ui,
                    cx,
                    Some(&mut self.route),
                    pressed && !needs_sources && !local_command,
                );
                if matches!(state, Selection::Changed) {
                    self.allow_runs = false;
                }
                command_pressed = pressed && command;
                review_next = matches!(state, Selection::Ready);
                collect = pressed && needs_sources && !matches!(state, Selection::Changed);
                submit = pressed && !needs_sources && review_next;
            });
        });
        if command_pressed {
            match self.steward_command(cx) {
                Some(Ok(())) => return,
                Some(Err(error)) => {
                    self.error = error.to_string();
                    return;
                }
                None => {}
            }
        }
        if collect {
            match self.lookup(ui.ctx(), cx) {
                Ok(()) => self.review_after_retrieval = review_next,
                Err(error) => self.error = error.to_string(),
            }
        } else if submit {
            match self.route.target_for_draft(cx, &self.input) {
                Ok(target) => self.prepare(ui.ctx(), cx, target),
                Err(error) => self.error = error.to_string(),
            }
        }
    }

    fn files(&mut self, ui: &mut Ui) {
        let mut changed = false;
        self.input.files.retain_mut(|range| {
            ui.push_id(range.file.clone(), |ui| {
                let keep = ui
                    .horizontal(|ui| {
                        let remove =
                            kit::tool(ui, icons::X, tr!("Remove file", "移除文件")).clicked();
                        ui.add(egui::Label::new(range.label()).truncate())
                            .on_hover_text(range.label());
                        !remove
                    })
                    .inner;
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr!("Lines", "行号"));
                    changed |= ui
                        .add(egui::DragValue::new(&mut range.start).range(1..=u32::MAX))
                        .changed();
                    ui.label("–");
                    changed |= ui
                        .add(egui::DragValue::new(&mut range.end).range(0..=u32::MAX))
                        .changed();
                    kit::muted(ui, tr!("0 = end", "0 到文末"));
                    changed |= ui
                        .checkbox(
                            &mut range.editable,
                            tr!("Allow edit proposals", "允许提议修改"),
                        )
                        .changed();
                });
                changed |= !keep;
                keep
            })
            .inner
        });
        if changed {
            self.allow_runs = false;
        }
    }

    fn evidence(&mut self, ui: &mut Ui, cx: &mut Desk) {
        self.input.evidence.retain(|e| {
            ui.push_id(("included", e.id), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let remove =
                        kit::tool(ui, icons::X, tr!("Remove evidence", "移除证据")).clicked();
                    if remove {
                        self.allow_runs = false;
                    }
                    if source::link(ui, &e.source) {
                        cx.open_source(e.source.clone());
                    }
                    !remove
                })
                .inner
            })
            .inner
        });
    }

    pub(super) fn transcript(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.history.is_empty() {
            return;
        }
        let mut steward_click = None;
        for (i, turn) in self.history.iter().enumerate() {
            if self.jump == Some(i) {
                ui.scroll_to_cursor(Some(egui::Align::Min));
                self.jump = None;
            }
            ui.push_id(i, |ui| {
                ui.add_space(14.);
                crate::ui::theme::motion::enter(ui, (self.thread,i));
                studio::user_message(ui,&turn.context.query);
                let copy = turn.private.is_none().then_some(tr!("Copy reply", "复制回答"));
                if studio::response_heading(ui,&turn.label,copy) {
                    ui.ctx().copy_text(turn.answer.clone());
                }
                if turn.private.is_some() {
                    ui.add(egui::Label::new(conversation::rich::prose(ui, &turn.answer)).wrap().selectable(false));
                } else {
                    conversation::output::show(ui, cx, &turn.details, None);
                    let linked = self.linked.get(&i).map(|(id, _)| *id);
                    let active = cx.paired.as_ref().filter(|(id, _, _)| *id == linked).and_then(|(_, source, excerpt)|
                        crate::ui::library::paired_position(
                            turn.context.items.iter().map(|item| (&item.evidence.source, item.evidence.excerpt.as_str())),
                            source,
                            excerpt,
                        ));
                    if let Some(index) = crate::ui::library::attributed(ui, &turn.answer, &turn.context.items, active)
                        && let Some(item) = turn.context.items.get(index)
                    {
                        if let Some(refs) = self.cited.get(&i) {
                            cx.pair_reference(item.evidence.source.clone(), &item.evidence.excerpt, linked, self.thread, refs);
                        } else {
                            cx.pair_source(item.evidence.source.clone(), &item.evidence.excerpt, linked, false);
                        }
                    }
                    if let Some(steward) = self.turns.get(&i).and_then(|mark| mark.steward.clone())
                        && conversation::steward::proposal_bar(ui, &steward.call)
                    {
                        steward_click = Some(i);
                    }
                    if let Some(mark) = self.turns.get(&i).filter(|mark| !mark.trail_edges.is_empty()) {
                        let mut visit = None;
                        if let Some(snapshot) = mark.trail.as_ref().filter(|s| s.still_authorized(cx))
                            && conversation::trail::sources_current(cx, &mark.trail_edges) {
                            let pairing = conversation::trail::Pairing { turn: linked, thread: self.thread,
                                references: self.cited.get(&i) };
                            visit = self.trail.inline(ui, cx, i, &snapshot.papers, &mark.trail_edges, pairing);
                        }
                        if kit::action(ui, icons::GIT_BRANCH, tr!("Paper trail", "论文轨迹")).clicked() {
                            visit = Some(conversation::trail::Visit::Full);
                        }
                        if let Some(visit) = visit
                            && !mark.open_trail(cx, self.thread, i, &mut self.trail, visit)
                            && !self.trail.keeps_edits() {
                            self.error = tr!(
                                "These papers no longer match the current project or filter. Check your sources.",
                                "这些论文已不符合当前课题或筛选范围，请检查所选资料。"
                            ).to_string();
                        }
                    }
                    if let Some(mark) = self.turns.get(&i) {
                        if mark.manuscript && kit::action(ui,icons::PENCIL_LINE,tr!("Review manuscript", "查看文稿草稿")).clicked() {
                            self.manuscript=Some(Arc::clone(turn));
                        }
                        if !mark.archived.is_empty() && kit::action(ui, icons::GIT_BRANCH,
                            &trf!("Recorded · {}", "已记入历程 · {}",mark.archived.iter().map(|k| k.label()).collect::<Vec<_>>().join(" / "))).clicked() {
                            self.record = Some((super::chronicle::Origin {
                                thread:self.thread, turn:mark.id, model:turn.label.clone(),
                            },Arc::clone(turn),mark.branch));
                        } else if mark.archived.is_empty() && mark.portable {
                            // A manual correction is optional and stays out of the normal conversation flow.
                            ui.menu_button(kit::icon(icons::PENCIL_LINE), |ui| {
                                if ui.button(tr!("Add a correction to history", "补充修订记录")).clicked() {
                                    self.record = Some((super::chronicle::Origin {
                                        thread:self.thread, turn:mark.id, model:turn.label.clone(),
                                    },Arc::clone(turn),mark.branch));
                                    ui.close();
                                }
                            }).response.accessible_name(tr!("Correct history", "修正记录"));
                        }
                        self.activity.team.show(ui,cx,conversation::team::Subject {
                            turn:i, question:&turn.context.query, answer:&turn.answer, project:true, route:&self.route,
                        },mark.portable && i+1==self.history.len() && self.worker.is_none() && self.proposal.is_none());
                    }
                }
            });
        }
        if let Some(index) = steward_click {
            self.review_steward(cx, index);
        }
        if self.proposal.is_none() {
            return;
        }
        let Some(turn) = self.history.last() else {
            return;
        };
        let mut reject = false;
        let mut submit = false;
        ui.group(|ui| {
            let review = match &turn.action {
                Some(Action::Replace {
                    file,
                    original,
                    replacement,
                    ..
                }) => {
                    let Ok(item) = turn.context.get(file) else {
                        return;
                    };
                    let Source::Text { file, lines, .. } = &item.evidence.source else {
                        return;
                    };
                    ui.strong(format!("{}:{}–{}", file.path, lines.start, lines.end));
                    diff::preview(ui, original, replacement);
                    tr!("Review file change", "核对文件修改")
                }
                Some(Action::Experiment {
                    variable,
                    program,
                    argv,
                    protocol,
                    ..
                }) => {
                    if let Some(protocol) = protocol {
                        super::super::tasks::experiment_summary(ui, protocol);
                    }
                    ui.strong(trf!("Experiment · {variable}", "实验 · {variable}"));
                    if let Some(name) = program {
                        ui.label(trf!("Suggested program: {name}", "程序候选：{name}"));
                    }
                    for (i, arg) in argv.iter().enumerate() {
                        ui.monospace(format!("argv[{}] {arg:?}", i + 1));
                    }
                    kit::muted(
                        ui,
                        tr!(
                            "A draft only. Programs and runs require separate approval.",
                            "这是实验草稿。选择执行程序、批准运行仍由你决定。"
                        ),
                    );
                    tr!("Review experiment draft", "查看实验草稿")
                }
                _ => return,
            };
            ui.add_enabled_ui(self.worker.is_none() && !self.submitting(cx), |ui| {
                ui.horizontal_wrapped(|ui| {
                    reject = kit::action(ui, icons::X, tr!("Reject", "拒绝")).clicked();
                    submit = kit::primary(ui, icons::SHIELD_CHECK, review).clicked();
                });
            });
        });
        if reject {
            self.proposal_accepted();
        } else if submit && let Err(err) = self.review(ui.ctx(), cx) {
            self.error = err.to_string();
        }
    }
}
