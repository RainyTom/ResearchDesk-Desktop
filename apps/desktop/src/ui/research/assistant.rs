//! Assistant composer shared by the full workspace and the narrow inspector.
use super::*;
use crate::{flow::research::model::LocalInference, ui::source};
use rd_platform::{Permit, agents::{Harness, Installation}};
use rd_research::protect_secrets;

#[cfg(test)]
#[test]
fn task_menu_shows_the_last_goal_and_changes_only_the_task() {
    use crate::ui::kit::geometry;
    use egui::{Event, Modifiers, PointerButton};
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    panel.choices.query = "Where is the evidence?".into();
    let mut draw = |events| geometry::draw(&ctx, 420., events, |ui| panel.goal_picker(ui));
    let initial = draw(vec![]);
    let trigger = initial.full_text(flow::goal_label(Goal::Ask)).center();
    let click = |pos, pressed| vec![
        Event::PointerMoved(pos),
        Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE },
    ];
    draw(click(trigger, true));
    draw(click(trigger, false));
    let menu = draw(vec![]);
    let last = flow::goal_label(Goal::Writing);
    assert!(menu.button(last).contains_rect(menu.full_text(last)));
    let pos = menu.button(last).center();
    draw(click(pos, true));
    draw(click(pos, false));
    assert!(panel.choices.goal == Goal::Writing);
    assert_eq!(panel.choices.query, "Where is the evidence?");
    assert!(panel.job.is_none() && panel.pending.is_none());
}

fn enabled_omp(cx: &Desk) -> Option<&Installation> {
    cx.agents.installations().iter().find(|i| {
        i.kind == Harness::Omp && i.program.script.is_none() && cx.agents.enabled(i)
    })
}

/// A pending console launch must still refer to the enabled native installation.
pub(super) fn check_omp(cx: &Desk, launch: &Launch) -> Result<()> {
    if !enabled_omp(cx).is_some_and(|i| i.program.exe == launch.exe && i.profile == launch.env) {
        return Err(stale());
    }
    Ok(())
}

/// Display the exact stdin paired with the launch below, not a reconstruction from the editor.
pub(super) fn cli_manifest(ui: &mut Ui, id: TaskId, plan: &LocalInference) {
    let (done, total) = plan.progress();
    ui.strong(&plan.label);
    if plan.is_paged() {
        let segment = |index: usize| {
            let item = &plan.context.items[index];
            let mut title = format!("{} · {}", index + 1, item.token);
            if let Source::Pdf { page, sha, .. } = &item.evidence.source {
                title.push_str(&trf!(" · Page {page} · {}", " · 第 {page} 页 · {}", &sha.to_string()[..8]));
            }
            title
        };
        ui.label(trf!("Request {} of {total}", "第 {} 次请求，共 {total} 次", done + 1));
        ui.strong(segment(done));
        ui.weak(tr!(
            "Approval covers only this segment. Review each request separately. Reject to stop.",
            "本次只批准当前片段。后续片段需逐次确认，拒绝即停止。"
        ));
        ui.label(plan.context.coverage_label());
        ui.collapsing(tr!("Request list", "请求清单"), |ui| {
            ScrollArea::vertical().id_salt(("cli-list", id)).max_height(144.0)
                .show_rows(ui, 22.0, total, |ui, rows| {
                    for index in rows {
                        let title = egui::RichText::new(segment(index));
                        let title = if index == done { title.strong() } else { title };
                        ui.add(egui::Label::new(title).truncate())
                            .on_hover_text(&plan.context.items[index].evidence.excerpt);
                    }
                });
        });
    } else if plan.context.needs_run_consent() {
        ui.label(tr!(
            "Includes the selected run excerpts, metrics or derived text for this request only.",
            "仅本次请求包含所选的运行片段、指标或衍生摘录。"
        ));
    }
}

/// Ctrl+Enter is local to the focused card or revision, never a disclosure or run approval.
pub(super) fn local_save_key(ui: &Ui, fields: &[egui::Id]) -> bool {
    let ime = ui.make_persistent_id(("local-edit-ime", fields));
    let focused = ui.is_enabled()
        && ui.memory(|m| m.is_above_modal_layer(ui.layer_id()) && fields.iter().any(|&id| m.has_focus(id)));
    let previous = ui.data(|data| data.get_temp::<bool>(ime).unwrap_or(false));
    let mut composing = previous && focused;
    let pressed = focused && !ui.ctx().any_popup_open() && ui.input_mut(|input| {
        let mut ime_event = false;
        for event in &input.events {
            if let egui::Event::Ime(event) = event {
                ime_event = true;
                match event {
                    egui::ImeEvent::Preedit { text, .. } => composing = !text.is_empty(),
                    egui::ImeEvent::Commit(_) => composing = false,
                    _ => {}
                }
            }
        }
        input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter) && !ime_event && !composing
    });
    if previous != composing {
        ui.data_mut(|data| data.insert_temp(ime, composing));
    }
    pressed
}

pub(super) fn excerpt_preview(ui: &mut Ui, text: &str) {
    let excerpt = kit::caption(ui, egui::RichText::new(text).size(14.).weak(), ui.available_width(), 2);
    let clipped = excerpt.elided;
    let response = ui.add(egui::Label::new(excerpt));
    if clipped {
        response.on_hover_text(text);
    }
}

pub(super) fn source_line(ui: &mut Ui, cx: &mut Desk, item: &Evidence, include: bool) {
    ui.horizontal_wrapped(|ui| {
        if source::link(ui, &item.source) {
            cx.open_source(item.source.clone());
        }
        kit::muted(
            ui,
            if item.verified {
                tr!("Verified", "已核验")
            } else {
                tr!("Lead only", "仅作线索")
            },
        );
        if include && kit::tool(ui, icons::BOOKMARK, tr!("Save as evidence", "存为证据")).clicked() {
            cx.remember(item.clone());
        }
        if include
            && (!matches!(item.source, Source::Run { .. }) || item.verified)
            && kit::tool(ui, icons::COPY, tr!("Copy excerpt with source", "带出处复制摘录")).clicked()
        {
            cx.emit(Intent::InsertEvidence(item.clone()));
        }
    });
    ui.add(
        egui::Label::new(item.excerpt.as_str())
            .wrap()
            .selectable(true),
    );
}

impl Panel {
    /// The reducer tracks one research round. Every segment still needs a separate GUI permit.
    pub(super) fn run_cli(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        id: TaskId,
        plan: Box<LocalInference>,
        permit: Permit,
    ) -> Result<()> {
        let counts = plan.progress();
        if counts.0 == 0 {
            self.update(cx, id, |r| {
                let round = r.rounds.last_mut().ok_or_else(stale)?;
                round.label.clone_from(&plan.label);
                round.route = None;
                r.step(Step::Approve, "模型处理中")
            })?;
        } else {
            let record = self.board.find(id)?;
            if record.task.stage != Stage::Inference
                || record.task.state != TaskState::Working
                || record.last()?.label != plan.label
            {
                return Err(stale());
            }
        }
        let io = Sources::from_desk(cx);
        self.job = Some(Job::start(ctx, cx, Some(id), move |cancel, progress| {
            progress.send_replace(counts);
            plan.send(io, permit, cancel)
        }));
        Ok(())
    }

    pub(super) fn add_file(&mut self, range: Range) {
        if !self.choices.files.iter().any(|r| r.file == range.file) {
            self.choices.files.push(range);
        }
    }

    pub(super) fn ranges(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut remove = None;
        let mut edit = None;
        let mut open = None;
        let idle = !self.busy();
        if !self.choices.files.is_empty() {
            kit::muted(ui, tr!("Use original line numbers. End at 0 to include the rest of the file. Edits apply only to the selection.", "按原文件行号选择。末行 0 表示到文末，修改仅限选区。"));
        }
        for (i, range) in self.choices.files.iter_mut().enumerate() {
            if i > 0 { ui.separator(); }
            let key = ui.scope_id().with(("range", &range.file));
            ui.push_id(key, |ui| {
                ui.horizontal_top(|ui| {
                    if kit::tool(ui, icons::X, tr!("Remove file", "移除文件")).clicked() {
                        remove = Some(i);
                    }
                    if ui.add_enabled_ui(range.shared_revision.is_none() || idle, |ui| {
                        kit::nav_row(ui, false, icons::FILE_TEXT, &range.label(), None)
                    }).inner.clicked() {
                        open = Some((range.file.clone(), range.shared_revision));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.label(tr!("Lines", "起止行"));
                    ui.add(egui::DragValue::new(&mut range.start).range(1..=u32::MAX))
                        .accessible_name(tr!("First line", "起始行"))
                        .on_hover_text(tr!("First line", "起始行"));
                    ui.weak("–");
                    ui.add(egui::DragValue::new(&mut range.end).range(0..=u32::MAX))
                        .accessible_name(tr!("Last line", "末行"))
                        .on_hover_text(tr!("Last line (0 for end of file)", "末行，0 表示到文末"));
                    if range.shared_revision.is_some() {
                        kit::muted(ui, tr!("Shared version · Read-only", "共享版本 · 只读"));
                        return;
                    }
                    ui.checkbox(&mut range.editable, tr!("Allow replacement proposals", "可提议替换"));
                    ui.add_enabled_ui(idle, |ui| {
                        if kit::action(ui, icons::PENCIL_SIMPLE, tr!("Edit selection", "手改选段")).clicked() {
                            let mut r = range.clone();
                            r.editable = true;
                            edit = Some(r);
                        }
                    });
                });
            });
        }
        if let Some(i) = remove {
            self.choices.files.remove(i);
        }
        if let Some((file, revision)) = open {
            self.open_material(ui.ctx(), cx, file, revision);
        }
        if let Some(range) = edit {
            self.job = Some(Job::local(ui.ctx(), cx, None, move |io, _| {
                let (_, selection) = io.selection(&range)?;
                protect_secrets(&selection.excerpt)?;
                Ok(Event::Editing(selection))
            }));
        }
    }

    pub(super) fn evidence_picker(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if cx.evidence.is_empty() {
            kit::muted(ui, tr!("Select text in the reader or verify a run in Experiments to add evidence.", "可在阅读器选段，或在实验页核验后加入证据。"));
            return;
        }
        let mut goto = None;
        ScrollArea::vertical()
            .id_salt("research-evidence")
            .max_height(210.0)
            .show(ui, |ui| {
                for (index, e) in cx.evidence.iter().enumerate() {
                    if index > 0 { ui.separator(); }
                    let mut on = self.choices.evidence.iter().any(|s| s.id == e.id);
                    ui.push_id(e.id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if ui.checkbox(&mut on, tr!("Select", "选择")).changed() {
                                if on {
                                    self.choices.evidence.push(e.clone());
                                } else {
                                    self.choices.evidence.retain(|s| s.id != e.id);
                                }
                            }
                            if source::link(ui, &e.source) {
                                goto = Some(e.source.clone());
                            }
                        });
                        excerpt_preview(ui, &e.excerpt);
                    });
                }
            });
        if let Some(s) = goto {
            cx.open_source(s);
        }
    }

    pub(super) fn material_count(&self) -> usize {
        self.choices.papers.len() + self.choices.files.len() + self.choices.evidence.len()
    }

    pub(super) fn selection_title(&self) -> String {
        let c = &self.choices;
        trf!(
            "{} papers · {} files · {} excerpts",
            "{} 题录 · {} 文件 · {} 证据",
            c.papers.len(),
            c.files.len(),
            c.evidence.len()
        )
    }

    fn selected_materials(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::PAPERCLIP, tr!("Choose materials", "选择材料")).clicked() {
                self.open(cx, Page::Materials);
            }
            let has_materials = !self.choices.evidence.is_empty() || !self.choices.files.is_empty()
                || !self.choices.papers.is_empty() || self.choices.pages || !self.choices.term.is_empty();
            if has_materials && kit::tool(ui, icons::ERASER, tr!("Clear this round’s materials", "清空本轮材料")).clicked() {
                self.choices.evidence.clear();
                self.choices.files.clear();
                self.choices.papers.clear();
                self.choices.pages = false;
                self.choices.term.clear();
            }
        });
        let mut remove = None;
        let mut edit = None;
        for (index, e) in self.choices.evidence.iter().enumerate() {
            ui.push_id(("selected", e.id), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if kit::tool(ui, icons::X, tr!("Remove evidence", "移除证据")).clicked() {
                        remove = Some(index);
                    }
                    if let Source::Text { file, lines, .. } = &e.source
                        && kit::tool(ui, icons::SELECTION_PLUS, tr!("Select these lines for suggested edits", "选择这些行以提议修改")).clicked()
                    {
                        edit = Some(Range {
                            file: file.clone(),
                            start: lines.start,
                            end: lines.end,
                            editable: true,
                            shared_revision: None,
                        });
                    }
                    if source::link(ui, &e.source) {
                        cx.open_source(e.source.clone());
                    }
                });
                excerpt_preview(ui, &e.excerpt);
            });
        }
        if let Some(i) = remove {
            self.choices.evidence.remove(i);
        }
        if let Some(range) = edit {
            if let Some(existing) = self.choices.files.iter_mut().find(|r| r.file == range.file) {
                *existing = range;
            } else {
                self.add_file(range);
            }
        }
        self.choices.papers.retain(|id| {
            let Some(p) = cx.papers.iter().find(|p| p.id == *id) else {
                return true;
            };
            ui.push_id(p.id, |ui| {
                ui.horizontal_top(|ui| {
                    let keep = !kit::tool(ui, icons::X, tr!("Remove paper record", "移除题录")).clicked();
                    ui.add(egui::Label::new(&p.title).wrap());
                    keep
                }).inner
            }).inner
        });
        self.ranges(ui, cx);
        ui.collapsing(tr!("Project evidence", "课题证据"), |ui| self.evidence_picker(ui, cx));
        if self.choices.goal == Goal::Notes {
            ui.checkbox(&mut self.choices.pages, tr!("Full-text notes: extract evidence page by page", "全文笔记：对已选文献按页提证"));
        }
        if self.board.prefs.local && !self.choices.pages {
            kit::section(ui, tr!("Keywords · optional", "关键词 · 可选"));
            ui.add(
                TextEdit::singleline(&mut self.choices.term)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr!("Selected papers and notes", "所选论文与笔记")),
            );
        }
    }

    pub(super) fn collect(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        lab: Option<TaskId>,
    ) -> Result<()> {
        if self.busy() {
            return Err(stale());
        }
        let mut choices = self.choices.clone();
        choices.goal = flow::intent::goal(&choices);
        if choices.query.trim().is_empty() {
            return Err(DeskError::Missing(tr!("Enter a research question.", "请填写研究问题").into()));
        }
        protect_secrets(&choices.query)?;
        choices.references.validate(cx, &choices.papers, &cx.focus)?;
        let papers = choices
            .papers
            .iter()
            .map(|id| {
                cx.papers
                    .iter()
                    .find(|p| p.id == *id && (p.projects.contains(&cx.project_id) || choices.references.allows(*id,p.sha)))
                    .cloned()
                    .ok_or_else(stale)
            })
            .collect::<Result<Vec<_>>>()?;
        let prefs = self.board.prefs.clone();
        let id = if let Some(id) = lab {
            let r = self.board.find(id)?;
            if r.task.stage != Stage::Lab || r.task.state != TaskState::AwaitingUser {
                return Err(stale());
            }
            id
        } else {
            let ready = self.selected.filter(|id| {
                self.board
                    .find(*id)
                    .is_ok_and(|r| r.task.state == TaskState::Ready && r.task.goal == choices.goal)
            });
            let id = ready.unwrap_or_else(|| self.append(cx, choices.goal, choices.query.clone()));
            self.update(cx, id, |r| {
                r.query = choices.query.clone();
                r.step(Step::Collect, "正在本地提取并核对材料")
            })?;
            id
        };
        self.message.clear();
        self.selected = Some(id);
        self.job = Some(Job::local(ctx, cx, Some(id), move |io, cancel| {
            io.collect(&prefs, &choices, &papers, &cancel)
                .map(Event::Collected)
        }));
        Ok(())
    }

    /// Local results remain visible when a route is missing or run data is not authorized.
    pub(super) fn route_controls(&mut self, ui: &mut Ui, cx: &mut Desk, id: TaskId) {
        let Ok(r) = self.board.find(id) else {
            return;
        };
        let Ok(round) = r.last() else {
            return;
        };
        let goal = round.goal;
        if round.context.items.iter().any(|i| i.derived_runs.is_none()) {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("Some sources could not be resolved. Local viewing only until you fix the original markers.", "存在未能解析的出处，仅可本地查阅；请先修订原始标记。"),
            );
            return;
        }
        let context = round.context.clone();
        if cx.agents.requested() {
            match cx.agents.resolve() {
                Ok(Some(choice)) => {
                    let choice = choice.clone();
                    ui.label(kit::emphasis(choice.label(), 15.));
                    if context.needs_run_consent() {
                        ui.checkbox(&mut self.allow_run, tr!("Include selected run data this turn", "本轮包含所选运行数据"));
                    }
                    let ready = !self.busy() && (!context.needs_run_consent() || self.allow_run);
                    ui.add_enabled_ui(ready, |ui| {
                        if kit::primary(ui, icons::SHIELD_CHECK, tr!("Review CLI request", "核对模型请求")).clicked() {
                            let allow = std::mem::take(&mut self.allow_run);
                            self.destination = None;
                            let context = context.clone();
                            self.job = Some(Job::local(ui.ctx(), cx, Some(id), move |io, cancel| {
                                flow::model::LocalInference::prepare(io, &choice, context, goal, allow, cancel)
                                    .map(|plan| Event::LocalPreview(Box::new(plan)))
                            }));
                        }
                    });
                }
                Err(error) => { kit::muted(ui, &error.to_string()); }
                _ => {}
            }
            ui.collapsing(tr!("Choose a direct API instead", "本次改用直连 API"), |ui| {
                self.direct_route(ui, cx, id, goal, context.clone());
            });
        } else {
            self.direct_route(ui, cx, id, goal, context.clone());
        }
        if let Some(installation) = enabled_omp(cx)
            && !context.items.is_empty()
            && context.items.iter().all(|s| matches!(s.origin, Origin::Selection | Origin::Editable))
        {
            let mut open = false;
            ui.collapsing(tr!("Manual omp handoff", "手动交接至 omp"), |ui| {
                ui.add_enabled_ui(!self.busy(), |ui| {
                    open = kit::primary(ui, icons::ARROW_SQUARE_OUT, tr!("Open in omp", "在 omp 打开")).clicked();
                });
                kit::muted(ui, tr!("Opens a separate session only. Preview and copy materials manually. Nothing is sent automatically.", "仅打开独立会话。材料须另行预览并手动复制，不自动发送。"));
            });
            if open {
                match harness::Request::capture(cx, id, goal, context) {
                    Ok(request) => {
                        self.destination = None;
                        self.allow_run = false;
                        self.job = Some(flow::prepare_harness(
                            ui.ctx(), cx, id, request, installation.program.exe.clone(),
                        ));
                    }
                    Err(err) => self.issue(cx, err),
                }
            }
        }
    }

    pub(super) fn handoff_controls(&mut self, ui: &mut Ui, cx: &mut Desk, id: TaskId) {
        let Ok(round) = self.board.find(id).and_then(Record::last) else {
            return;
        };
        let Some(receipt) = round.harness.clone() else { return };
        let context = round.context.clone();
        let goal = round.goal;
        ui.add_enabled_ui(!self.busy(), |ui| {
            if self.copy_preview.as_ref().is_some_and(|preview| preview.task() == id) {
                let preview = self.copy_preview.as_ref().unwrap();
                ui.colored_label(ui.visuals().warn_fg_color,
                    tr!("Clipboard history may be saved or synced. Check the destination window, model and cost before pasting.", "剪贴板可能保留或同步历史。粘贴前请核对接收窗口、模型和费用。"));
                ScrollArea::vertical().id_salt(("omp-copy", id)).max_height(220.0).show(ui, |ui| {
                    ui.add(egui::Label::new(preview.text()).wrap().selectable(false));
                });
                ui.horizontal_wrapped(|ui| {
                    if kit::primary(ui, icons::CHECK, tr!("Copy this content only", "仅复制本次内容")).clicked() {
                        let preview = self.copy_preview.take().unwrap();
                        self.job = Some(Job::blocking(ui.ctx(), cx, None, move || {
                            preview.copy(Decision::Approve).map(Event::Clipboard)
                        }));
                    }
                    if kit::action(ui, icons::X, tr!("Don’t copy", "不复制")).clicked() {
                        self.copy_preview = None;
                    }
                });
                return;
            }
            if context.needs_run_consent() {
                ui.checkbox(&mut self.allow_run, tr!("Allow copying selected run excerpts and derived text this round", "允许复制本轮所选运行片段与衍生摘录"));
            }
            if kit::action(ui, icons::SHIELD_CHECK, tr!("Preview question and excerpts", "预览可复制的提问与选段")).clicked() {
                let allow = std::mem::take(&mut self.allow_run);
                match harness::Request::capture(cx, id, goal, context.clone()) {
                    Ok(request) => {
                        let receipt = receipt.clone();
                        // A failed preview is recoverable; it does not end the manual handoff.
                        self.job = Some(Job::blocking(ui.ctx(), cx, None, move || {
                            request.preview(&receipt, allow).map(Event::CopyPreview)
                        }));
                    }
                    Err(err) => self.issue(cx, err),
                }
            }
            kit::muted(ui, tr!("Save the reply as a separate UTF-8 JSON file, then select it. Only this round’s sources are linked. Suggestions are not executed.", "将回答单独保存为 UTF-8 JSON，再选择该文件。仅关联本轮来源，不执行建议。"));
            ui.collapsing(tr!("JSON format for this round", "本轮 JSON 格式"), |ui| {
                ui.code(format!(r#"{{"handoff":"{}","answer":{{"text":"{} [S1]","sources":["S1"],"action":null}}}}"#, receipt.id(), tr!("Answer", "回答")));
            });
            if kit::primary(ui, icons::FILE_TEXT, tr!("Choose reply JSON", "选择回传 JSON")).clicked() {
                match harness::Request::capture(cx, id, goal, context) {
                    Ok(request) => {
                        self.job = Some(Job::blocking(ui.ctx(), cx, None, move || {
                            let file = rfd::FileDialog::new()
                                .set_title(tr!("Choose this round’s structured reply only, not session history", "选择本轮结构化回答，不读取会话历史"))
                                .add_filter(tr!("JSON reply", "JSON 回答"), &["json"])
                                .pick_file()
                                .ok_or(DeskError::Cancelled)?;
                            request.import(&receipt, &file).map(Event::HarnessReply)
                        }));
                    }
                    Err(err) => self.issue(cx, err),
                }
            }
            if kit::action(ui, icons::X, tr!("Unlink and keep session", "取消关联，保留外部会话")).clicked() {
                self.cancel(cx, id);
            }
        });
    }

    fn direct_route(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        id: TaskId,
        goal: Goal,
        context: Arc<rd_research::Context>,
    ) {
        if context.needs_run_consent() {
            ui.checkbox(
                &mut self.allow_run,
                tr!("Authorize selected run excerpts, metrics and derived text for this round only", "本轮另行授权所选运行片段、指标与衍生摘录"),
            );
        }
        let models = cx
            .engine
            .as_ref()
            .map(|e| e.choices(goal.purpose()))
            .unwrap_or_default();
        let selected = self
            .model
            .as_ref()
            .and_then(|m| models.iter().find(|(_, v)| v == m));
        kit::section(ui, tr!("Model and destination", "本轮模型与数据去向"));
        let mut next = None;
        crate::ui::model_menu::combo(("research-model", id), ui.available_width().min(350.),
            selected.map_or(tr!("Project or default", "按课题或默认设置"), |(s, _)| s.as_str()),
            selected.map(|(_, model)| model.model_id.as_str()))
            .show_ui(ui, |ui| {
                if ui.selectable_label(self.model.is_none(), tr!("Project or default", "按课题或默认设置")).clicked() {
                    next = Some(None);
                    ui.close();
                }
                if let Some(route) = crate::ui::model_menu::choices(ui, ("research-choices", id), &models, self.model.as_ref()) {
                    next = Some(Some(route));
                }
            });
        if let Some(model) = next { self.model = model; }
        let dest = Destination::resolve(cx, goal, self.model.clone());
        match &dest {
            Ok(d) => {
                kit::muted(ui, &format!("{} · {}", d.label, d.route.base_url));
            }
            Err(e) => {
                kit::muted(ui, &e.to_string());
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let ready = !self.busy() && dest.is_ok() && (!context.needs_run_consent() || self.allow_run);
            ui.add_enabled_ui(ready, |ui| {
                if kit::primary(ui, icons::SHIELD_CHECK, tr!("Review before sending", "核对发送清单")).clicked()
                    && let Ok(dest) = dest
                {
                    self.destination = Some(dest.clone());
                    let allow = self.allow_run;
                    self.allow_run = false;
                    self.job = Some(Job::local(ui.ctx(), cx, Some(id), move |io, _| {
                        flow::disclose(io, &context, &dest, allow)
                    }));
                }
            });
            if kit::action(ui, icons::GEAR, tr!("Models", "模型中心")).clicked() {
                cx.emit(Intent::OpenModels);
            }
        });
        kit::muted(ui, tr!("Only listed content is sent, without chat history.", "仅发送清单所列内容，不附带聊天历史。"));
    }

    fn goal_picker(&mut self, ui: &mut Ui) {
        let options = [
            (Goal::Ask, icons::CHAT_CIRCLE_TEXT, tr!("Answer a question from the chosen material", "结合所选材料回答具体问题")),
            (Goal::Compare, icons::SCALES, tr!("Compare methods, evidence and results", "对照方法、实验条件与结论")),
            (Goal::Notes, icons::NOTEBOOK, tr!("Turn the material into a reading note", "根据材料生成阅读笔记")),
            (Goal::Improve, icons::LIGHTBULB, tr!("Find a bottleneck and propose a controlled change", "定位瓶颈，设计能验证改动的对照实验")),
            (Goal::Code, icons::CODE, tr!("Plan a reproduction or a code change", "规划复现步骤或提出代码改动")),
            (Goal::Analyse, icons::FLASK, tr!("Interpret experiment records", "根据运行记录解释实验结果")),
            (Goal::Writing, icons::PENCIL_LINE, tr!("Draft a section with sources", "用所选材料起草有出处的章节")),
        ];
        let height = (ui.ctx().content_rect().height() - 80.).clamp(126., 452.);
        kit::combo("research-goal").width(ui.available_width().min(190.)).height(height)
            .selected_text(flow::goal_label(self.choices.goal))
            .show_ui(ui, |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 46.).clamp(146., 318.));
                for (goal, glyph, detail) in options {
                    if kit::menu_option(ui, self.choices.goal == goal, glyph, flow::goal_label(goal), detail).clicked() {
                        self.choices.goal = goal;
                        ui.close();
                    }
                }
            }).response.accessible_name(tr!("Research task", "研究任务"));
    }

    fn composer(&mut self, ui: &mut Ui, cx: &mut Desk, inspector: bool) {
        ui.add_enabled_ui(!self.busy(), |ui| {
            if self.material_count() == 0 && !self.choices.pages && self.choices.term.is_empty() {
                if inspector && kit::action(ui, icons::PAPERCLIP, tr!("Choose materials", "选择材料")).clicked() {
                    self.open(cx, Page::Materials);
                }
            } else {
                egui::CollapsingHeader::new(self.selection_title())
                    .id_salt("composer-materials")
                    .show(ui, |ui| self.selected_materials(ui, cx));
            }
            ui.collapsing(tr!("Advanced options", "高级选项"),|ui| self.goal_picker(ui));
            // Folding the chooser must not leave a stale scope enabled.
            if self.choices.goal != Goal::Notes {
                self.choices.pages = false;
            }
            if !self.board.prefs.local || self.choices.pages {
                self.choices.term.clear();
            }
            if self.choices.pages {
                kit::muted(
                    ui,
                    tr!("Only indexed text is used. Each page or long-page segment requires one request. Missing pages are listed for review.", "全文提证 · 仅用已索引原文。每页或长页分段各请求一次，确认时列出缺页。"),
                );
            } else if !self.choices.term.is_empty() {
                kit::muted(ui, &trf!("Keywords · {}", "关键词 · {}", self.choices.term));
            }
            ui.add_space(6.0);
            let assistant_id = ui.make_persistent_id(("assistant-query", cx.project_id));
            let focused = ui.memory(|m| m.has_focus(assistant_id));
            let ime_id = assistant_id.with("ime");
            let previous = ui.data(|d| d.get_temp::<bool>(ime_id).unwrap_or_default());
            let mut composing = previous;
            let prepare = ui.is_enabled()
                && crate::ui::conversation::review_key(ui, assistant_id, &mut composing);
            if previous != composing {
                ui.data_mut(|d| d.insert_temp(ime_id, composing));
            }
            let submit = crate::ui::conversation::studio::input_frame(ui, focused).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let hint = tr!("Describe your question or the result you need…", "输入研究问题，或描述需要的结果…");
                ScrollArea::vertical().id_salt("question-scroll").max_height(182.).show(ui, |ui| {
                    ui.add(TextEdit::multiline(&mut self.choices.query)
                        .id(assistant_id)
                        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(4, 3)))
                        .font(egui::FontId::proportional(crate::ui::theme::typography::reading(ui.ctx()).size()))
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint)).accessible_name(tr!("Research question", "研究问题"));
                });
                ui.add_space(6.);
                let ready = !self.choices.query.trim().is_empty() && !composing && !ui.ctx().any_popup_open();
                let review = |ui: &mut Ui| {
                    ui.add_enabled_ui(ready, |ui| {
                        kit::primary(ui, icons::LIST_CHECKS, tr!("Review request", "核对提问内容"))
                            .on_disabled_hover_text(tr!("Type a research question first.", "请先输入研究问题。"))
                            .on_hover_text(tr!("Enter to review · Shift+Enter for a new line", "Enter 核对材料 · Shift+Enter 换行"))
                            .clicked()
                    }).inner
                };
                let clicked = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), review).inner;
                ready && (clicked || prepare)
            }).inner;
            if submit && let Err(e) = self.collect(ui.ctx(), cx, None) {
                self.issue(cx, e);
            }
        });
    }

    pub(super) fn assistant(&mut self, ui: &mut Ui, cx: &mut Desk, inspector: bool) {
        if let Some(id) = self.selected {
            self.detail(ui, cx, id, true);
            ui.separator();
            if self.selected == Some(id) {
                if self
                    .board
                    .find(id)
                    .is_ok_and(|r| r.task.state == TaskState::Ready)
                {
                    self.composer(ui, cx, inspector);
                } else {
                    egui::CollapsingHeader::new(tr!("Ask another question", "另提问题"))
                        .id_salt(("ask-again", id))
                        .show(ui, |ui| self.composer(ui, cx, inspector));
                }
                return;
            }
        }
        ui.add_space(10.);
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.label(kit::emphasis(tr!("Research assistant", "研究助手"), 23.));
            if kit::action(ui, icons::NOTE_PENCIL, tr!("Write a note", "手写笔记")).clicked() {
                self.open(cx, Page::Draft);
            }
        });
        ui.add_space(4.);
        kit::muted(ui, tr!("Describe the result you need. You can check the materials before sending.",
            "直接描述你需要的结果，发送前可以核对材料。"));
        ui.add_space(8.);
        self.composer(ui, cx, inspector);
        if !self.board.records.is_empty() {
            ui.collapsing(tr!("Recent chats and tasks", "最近对话与任务"), |ui| {
                let mut selected = None;
                for r in self.board.records.iter().rev().take(4) {
                    let full_title = tasks::title(r);
                    if kit::nav_row(ui, false, icons::CHAT_CIRCLE_TEXT, &full_title, None).clicked()
                    {
                        selected = Some(r.task.id);
                    }
                }
                if let Some(id) = selected {
                    self.select_task(id);
                }
            });
        }
    }
}
