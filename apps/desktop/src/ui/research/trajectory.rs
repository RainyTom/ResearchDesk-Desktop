//! Agent research trajectory page: research points projected from real project artifacts,
//! AI cause analysis per point, and human stage interventions steering the next AI turn.
use super::agent::{GuidanceOutcome, GuidanceTarget};
use super::*;
use crate::flow::research::agent::GuidancePayload;
use crate::flow::research::trajectory as flow;
use egui::{Frame, Margin, ScrollArea, Stroke, TextEdit};
use flow::{Point, PointKind, PointStatus, SteerMode};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct UiState {
    filter: Option<PointStatus>,
    selected: Option<String>,
    expanded: HashSet<String>,
    collapsed: HashSet<String>,
    modes: HashMap<String, SteerMode>,
}

fn status_glyph(status: PointStatus) -> &'static str {
    match status {
        PointStatus::Succeeded => icons::CHECK_CIRCLE,
        PointStatus::Failed => icons::WARNING,
        PointStatus::Active => icons::FLOW_ARROW,
        PointStatus::Awaiting => icons::SIGNPOST,
        PointStatus::Draft => icons::LIGHTBULB,
    }
}

fn status_color(ui: &Ui, status: PointStatus) -> egui::Color32 {
    match status {
        PointStatus::Succeeded => ui.visuals().hyperlink_color,
        PointStatus::Failed => ui.visuals().error_fg_color,
        PointStatus::Active => ui.visuals().hyperlink_color,
        PointStatus::Awaiting => ui.visuals().warn_fg_color,
        PointStatus::Draft => ui.visuals().weak_text_color(),
    }
}

fn kind_glyph(kind: PointKind) -> &'static str {
    match kind {
        PointKind::WarmStart => icons::SPARKLE,
        PointKind::Plan => icons::GIT_BRANCH,
        PointKind::Task => icons::KANBAN,
        PointKind::Document => icons::FILE_TEXT,
    }
}

impl Panel {
    pub(super) fn trajectory_points(&self, cx: &Desk) -> Vec<Point> {
        if !cx.has_project() {
            return Vec::new();
        }
        let commits = self
            .versions
            .snapshot()
            .map(|(h, _)| h.nodes())
            .unwrap_or(&[]);
        let mut points = flow::project_points(
            cx.project_id,
            &self.warm_start,
            commits,
            &self.board.records,
            &self.documents.book,
        );
        if let Some(key) = &self.trajectory_ui.selected {
            if let Some(id_text) = key.strip_prefix("doc:") {
                if !points.iter().any(|p| &p.key == key) {
                    if let Ok(id) = uuid::Uuid::parse_str(id_text) {
                        if let Some(node) = self.documents.book.node(id) {
                            points.push(flow::point_from_node(node));
                        }
                    }
                }
            }
        }
        points
    }

    pub(super) fn open_trajectory_point(&mut self, cx: &mut Desk, key: String) {
        self.trajectory_ui.filter = None;
        self.trajectory_ui.selected = Some(key.clone());
        self.trajectory_ui.expanded.insert(key);
        self.open(cx, Page::Trajectory);
    }

    pub(super) fn open_trajectory_workspace(&mut self, cx: &mut Desk) {
        self.open(cx, Page::Trajectory);
    }

    pub(super) fn start_trajectory_analysis(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        point_key: &str,
    ) -> Result<(), String> {
        let point = self
            .trajectory_points(cx)
            .into_iter()
            .find(|p| p.key == point_key)
            .ok_or_else(|| tr!("Research point not found.", "未找到该研究点。").to_string())?;
        if self.chats.active.busy() || self.chats.active.awaiting_decision() {
            return Err(tr!(
                "Another model turn is still active; finish or stop it first.",
                "当前仍有进行中的模型回合，请先完成或停止。"
            )
            .into());
        }
        if !self.chats.active.model_available(cx) {
            return Err(tr!(
                "Configure an available model first, or record your intervention locally.",
                "请先配置可用模型，或先把人工干预记录到本节点。"
            )
            .into());
        }
        let prompt = flow::analysis_prompt(&point, self.trajectory_ledger.overlays.get(point_key));
        self.chats.new_chat(cx);
        self.chats.active.start_guidance(
            ctx,
            cx,
            GuidanceTarget::Trajectory {
                point_key: point_key.to_owned(),
                intervention_id: None,
            },
            prompt,
            true,
        );
        if !self.chats.active.guidance_staged() {
            let err = self.chats.active.error_text().to_owned();
            self.open(cx, Page::Trajectory);
            return Err(if err.is_empty() {
                tr!(
                    "Could not prepare the analysis request.",
                    "未能准备归因请求。"
                )
                .into()
            } else {
                err
            });
        }
        self.trajectory_ui.expanded.insert(point_key.to_owned());
        self.trajectory_ui.selected = Some(point_key.to_owned());
        self.open(cx, Page::Chat);
        cx.status(tr!(
            "Review model and material scope, then send. AI analysis will return to this point.",
            "请核对模型与材料范围后发送，AI 归因会自动写回本研究点。"
        ));
        Ok(())
    }

    pub(super) fn submit_trajectory_intervention(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        point_key: &str,
        mode: SteerMode,
        instruction: &str,
        auto: bool,
    ) -> Result<(), String> {
        let point = self
            .trajectory_points(cx)
            .into_iter()
            .find(|p| p.key == point_key)
            .ok_or_else(|| tr!("Research point not found.", "未找到该研究点。").to_string())?;
        if auto {
            if !self.chats.active.model_available(cx) {
                return Err(tr!(
                    "No available model configured. Use \"Record only\" or set up a model first.",
                    "未配置可用模型：请选择“仅记录”，或先到模型中心配置模型。"
                )
                .into());
            }
            if self.chats.active.busy() || self.chats.active.awaiting_decision() {
                return Err(tr!(
                    "Another model turn is still active; finish or stop it first.",
                    "当前仍有进行中的模型回合，请先完成或停止。"
                )
                .into());
            }
        }
        let prompt = flow::intervention_prompt(
            &point,
            self.trajectory_ledger.overlays.get(point_key),
            mode,
            instruction,
        );
        let iid = self
            .trajectory_ledger
            .record_intervention(point_key, mode, instruction)?;
        self.trajectory_ledger.save(&cx.store, &cx.key());
        self.trajectory_ui.expanded.insert(point_key.to_owned());
        self.trajectory_ui.selected = Some(point_key.to_owned());
        if !auto {
            self.open(cx, Page::Trajectory);
            cx.status(tr!(
                "Intervention recorded on this research point (not sent).",
                "已把人工干预记录到该研究点（未发送给模型）。"
            ));
            return Ok(());
        }
        self.chats.new_chat(cx);
        self.chats.active.start_guidance(
            ctx,
            cx,
            GuidanceTarget::Trajectory {
                point_key: point_key.to_owned(),
                intervention_id: Some(iid),
            },
            prompt,
            true,
        );
        if !self.chats.active.guidance_staged() {
            let err = self.chats.active.error_text().to_owned();
            self.open(cx, Page::Trajectory);
            return Err(if err.is_empty() {
                tr!(
                    "Intervention saved locally; could not stage model request.",
                    "干预已保存在本机；未能准备模型请求。"
                )
                .into()
            } else {
                err
            });
        }
        self.open(cx, Page::Chat);
        cx.status(tr!(
            "Intervention recorded. Approve the model request to run it.",
            "干预已记录，核对模型与材料范围后即可发送。"
        ));
        Ok(())
    }

    pub(super) fn accept_trajectory_outcome(&mut self, cx: &mut Desk, outcome: GuidanceOutcome) {
        let GuidanceTarget::Trajectory {
            point_key,
            intervention_id,
        } = outcome.target
        else {
            return;
        };
        let payload = match outcome.payload {
            Some(GuidancePayload::Trajectory(p)) => p,
            _ => flow::OutcomePayload {
                analysis: outcome.answer.clone(),
                verdict: String::new(),
                next_step: String::new(),
                hypothesis: String::new(),
                criterion: String::new(),
            },
        };
        self.trajectory_ledger
            .attach_analysis(&point_key, &payload, &outcome.model);
        if let Some(iid) = intervention_id {
            self.trajectory_ledger
                .complete_intervention(&point_key, iid, &outcome.answer);
        }
        self.trajectory_ledger.save(&cx.store, &cx.key());
        self.trajectory_ui.expanded.insert(point_key.clone());
        self.trajectory_ui.selected = Some(point_key);
        if self.page == Page::Chat {
            self.open(cx, Page::Trajectory);
        }
    }

    pub(super) fn trajectory_view(&mut self, ui: &mut Ui, cx: &mut Desk) {
        self.versions.sync(cx, ui.ctx());
        let ctx = ui.ctx().clone();
        let points = self.trajectory_points(cx);
        let mut want_filter: Option<Option<PointStatus>> = None;
        let mut want_chat = false;
        let mut want_versions = false;
        let mut focus_key: Option<String> = None;
        let mut point_actions: Vec<PointAction> = Vec::new();

        let mut drawn_indices: Vec<usize> = Vec::new();
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::icon(icons::FLOW_ARROW).size(20.).color(ui.visuals().hyperlink_color));
                ui.label(kit::emphasis(tr!("Agent research trajectory", "Agent 研究轨迹"), 18.));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::action(ui, icons::GIT_BRANCH, tr!("Workspace", "方案与工作区")).clicked() {
                        want_versions = true;
                    }
                    if kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Project chat", "课题对话")).clicked() {
                        want_chat = true;
                    }
                });
            });
            ui.add(egui::Label::new(egui::RichText::new(tr!(
                "AI drives research points; you steer at stages. Each point exposes observed facts, cause analysis and a stage intervention console. Nothing is applied or run from here without your approval.",
                "AI 主导推进各个研究点，你在关键环节干预：每个研究点展示观测事实、成败归因与干预台，可让 AI 分析原因或直接给 AI 下达下一步引导。未经确认不会写入或运行。",
            )).small().weak()).wrap());

            ui.add_space(4.);
            let filters = [
                (None, tr!("All", "全部")),
                (Some(PointStatus::Awaiting), tr!("Needs your call", "待你干预")),
                (Some(PointStatus::Failed), tr!("Failed", "失败/受阻")),
                (Some(PointStatus::Succeeded), tr!("Succeeded", "成功/完成")),
                (Some(PointStatus::Active), tr!("In progress", "推进中")),
            ];
            ui.horizontal_wrapped(|ui| {
                for (f, label) in filters {
                    let count = points.iter().filter(|p| f.is_none_or(|status| p.status == status)).count();
                    if kit::choice(ui, self.trajectory_ui.filter == f, icons::SIGNPOST, &format!("{label} {count}")).clicked() {
                        want_filter = Some(f);
                    }
                }
            });
            if self.chats.active.model_available(cx) == false {
                kit::muted(ui, tr!("No model configured — you can still record interventions locally and inspect local facts.", "尚未配置模型——仍可本地记录人工干预并查看本地观测事实。"));
            } else if self.chats.active.busy() {
                ui.horizontal_wrapped(|ui| {
                    kit::muted(ui, tr!("A model turn is currently active.", "有模型回合正在处理中。"));
                });
            }
            ui.separator();

            let filtered: Vec<usize> = points
                .iter()
                .enumerate()
                .filter(|(_, p)| self.trajectory_ui.filter.is_none_or(|f| p.status == f))
                .map(|(i, _)| i)
                .collect();
            if filtered.is_empty() {
                kit::muted(ui, tr!("No research points in this filter yet. Run Warm Start, create a plan version or ask the project agent to start building the trajectory.", "该筛选下暂无研究点。可通过 Warm Start 生成准备方案、新建方案版本或发起课题研究会话，轨迹会自动汇集。"));
            }
            drawn_indices.extend_from_slice(&filtered);
        });

        ScrollArea::vertical()
            .id_salt(("trajectory-stream", cx.project_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width().min(920.);
                for idx in &drawn_indices {
                    let point = &points[*idx];
                    let explicitly = self.trajectory_ui.expanded.contains(&point.key)
                        || self.trajectory_ui.selected.as_deref() == Some(point.key.as_str());
                    let default_open =
                        matches!(point.status, PointStatus::Failed | PointStatus::Awaiting);
                    let is_expanded = !self.trajectory_ui.collapsed.contains(&point.key)
                        && (explicitly || default_open);
                    ui.push_id(("traj-card", &point.key), |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(((ui.available_width() - width).max(0.)) / 2.);
                            ui.vertical(|ui| {
                                ui.set_width(width);
                                self.trajectory_card(
                                    ui,
                                    cx,
                                    point,
                                    is_expanded,
                                    &mut want_filter,
                                    &mut focus_key,
                                    &mut point_actions,
                                );
                            });
                        });
                    });
                }
            });

        if let Some(f) = want_filter {
            self.trajectory_ui.filter = f;
        }
        if want_chat {
            self.open(cx, Page::Chat);
        }
        if want_versions {
            self.documents.solutions = false;
            self.open(cx, Page::Versions);
        }
        if let Some(key) = focus_key {
            self.open_trajectory_point(cx, key);
        }
        for action in point_actions {
            let action_key = key_from_action(&action);
            let res = match action {
                PointAction::Analyze(key) => self.start_trajectory_analysis(&ctx, cx, &key),
                PointAction::Steer {
                    key,
                    mode,
                    text,
                    auto,
                } => self.submit_trajectory_intervention(&ctx, cx, &key, mode, &text, auto),
                PointAction::Prefill { key, text } => {
                    self.chats.new_chat(cx);
                    self.chats.active.start_guidance(
                        &ctx,
                        cx,
                        GuidanceTarget::Trajectory {
                            point_key: key.clone(),
                            intervention_id: None,
                        },
                        text,
                        false,
                    );
                    self.open(cx, Page::Chat);
                    Ok(())
                }
                PointAction::JumpTask(id) => {
                    self.select_task(id);
                    self.open(cx, Page::Tasks);
                    continue;
                }
                PointAction::JumpPlan(id) => {
                    if let Err(e) = self.versions.focus_node(id) {
                        cx.status(e.to_string());
                    }
                    self.documents.solutions = true;
                    self.open(cx, Page::Versions);
                    continue;
                }
            };
            if let Err(e) = res {
                self.trajectory_ui.expanded.insert(action_key);
                self.issue(cx, DeskError::Invalid(e.into()));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn trajectory_card(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        point: &Point,
        expanded: bool,
        _want_filter: &mut Option<Option<PointStatus>>,
        focus_key: &mut Option<String>,
        actions: &mut Vec<PointAction>,
    ) {
        let key = point.key.clone();
        let mut overlay = self
            .trajectory_ledger
            .overlays
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let mut note_changed = false;
        let mut draft_string = self.trajectory_ledger.draft(&key).to_owned();
        let default_mode = if point.status == PointStatus::Failed {
            SteerMode::Retry
        } else {
            SteerMode::Continue
        };
        let mode = self
            .trajectory_ui
            .modes
            .get(&key)
            .copied()
            .unwrap_or(default_mode);
        let mut toggle_card = false;
        let mut chosen_mode: Option<SteerMode> = None;

        Frame::NONE
            .fill(if expanded { ui.visuals().faint_bg_color } else { ui.visuals().panel_fill })
            .stroke(Stroke::new(1., ui.visuals().widgets.noninteractive.bg_stroke.color))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::icon(status_glyph(point.status)).size(16.).color(status_color(ui, point.status)));
                    ui.label(egui::RichText::new(point.status.label()).size(12.).color(status_color(ui, point.status)));
                    ui.label(kit::icon(kind_glyph(point.kind)).size(14.).weak());
                    kit::muted(ui, point.kind.label());
                    if ui.add(egui::Label::new(egui::RichText::new(&point.title).strong().size(14.5)).wrap().sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        toggle_card = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::tool(ui, if expanded { icons::CARET_UP } else { icons::CARET_DOWN }, tr!("Expand/Collapse", "展开/收起")).clicked() {
                            toggle_card = true;
                        }
                    });
                });
                if !point.subtitle.trim().is_empty() {
                    kit::muted(ui, &point.subtitle);
                }
                if !point.facts.trim().is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(&point.facts).small()).wrap());
                }

                if !expanded {
                    return;
                }
                ui.separator();
                // Stage context (collapsible detail).
                egui::CollapsingHeader::new(tr!("Research context", "研究点上下文与依据"))
                    .id_salt(("ctx", &key))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(&point.context).small()).wrap().selectable(true));
                        ui.horizontal_wrapped(|ui| {
                            for parent in &point.parents {
                                if kit::action(ui, icons::ARROW_UP, tr!("Jump to parent point", "查看父研究点")).clicked() {
                                    *focus_key = Some(parent.clone());
                                }
                            }
                            if let Some(rest) = key.strip_prefix("task:") {
                                if let Ok(id) = rest.parse::<TaskId>() {
                                    if kit::action(
                                        ui,
                                        icons::KANBAN,
                                        tr!("Open in Board", "在任务看板打开"),
                                    )
                                    .clicked()
                                    {
                                        actions.push(PointAction::JumpTask(id));
                                    }
                                }
                            }
                            if let Some(rest) = key.strip_prefix("plan:") {
                                if let Ok(id) = uuid::Uuid::parse_str(rest) {
                                    if kit::action(ui, icons::GIT_BRANCH, tr!("Open version detail", "打开方案版本详情")).clicked() {
                                        actions.push(PointAction::JumpPlan(id));
                                    }
                                }
                            }
                        });
                    });

                // Cause analysis section.
                kit::section(ui, tr!("Cause analysis (why it succeeded or failed)", "成败原因分析"));
                if let Some(analysis) = &overlay.analysis {
                    ui.add(egui::Label::new(egui::RichText::new(&analysis.summary).size(13.)).wrap().selectable(true));
                    if !analysis.next_step.trim().is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(format!("{}：{}", tr!("Suggested next step", "建议下一步"), analysis.next_step)).small()).wrap());
                    }
                    if !analysis.hypothesis.trim().is_empty() {
                        kit::muted(ui, &format!("{}：{}", tr!("Next hypothesis", "下一假设"), analysis.hypothesis));
                    }
                    if !analysis.criterion.trim().is_empty() {
                        kit::muted(ui, &format!("{}：{}", tr!("Criterion", "判据"), analysis.criterion));
                    }
                    kit::muted(ui, &format!("{} · {}", analysis.model, if analysis.unix_seconds > 0 { time::OffsetDateTime::from_unix_timestamp(analysis.unix_seconds).map(|t| t.date().to_string()).unwrap_or_default() } else { String::new() }));
                } else {
                    kit::muted(ui, tr!("No AI cause analysis recorded yet. Local observations above are deterministic; click below to ask AI for root-cause analysis.", "尚未生成 AI 深度归因。上方本地观测事实为确定性结论；点击下方向 AI 发起根因分析。"));
                }
                let model_ok = self.chats.active.model_available(cx) && !self.chats.active.busy() && !self.chats.active.awaiting_decision();
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(model_ok, egui::Button::new((
                        kit::icon(icons::SPARKLE).size(14.),
                        egui::RichText::new(if overlay.analysis.is_some() { tr!("Re-analyze with AI", "重新让 AI 分析") } else { tr!("Analyze cause with AI", "让 AI 分析成败原因") }),
                    ))).clicked()
                    {
                        actions.push(PointAction::Analyze(key.clone()));
                    }
                    if !model_ok {
                        kit::muted(ui, tr!("(model unavailable or busy)", "（模型不可用或正忙）"));
                    }
                });

                // Existing interventions timeline.
                if !overlay.interventions.is_empty() {
                    ui.add_space(4.);
                    kit::section(ui, tr!("Stage interventions on this point", "本研究点的环节干预记录"));
                    ScrollArea::vertical().id_salt(("iv-list", &key)).max_height(220.).show(ui, |ui| {
                        for (i, item) in overlay.interventions.iter().enumerate() {
                            ui.push_id(("iv", item.id), |ui| {
                                ui.label(egui::RichText::new(format!(
                                    "#{} · {} · {}",
                                    i + 1,
                                    item.mode.label(),
                                    if item.answered { tr!("AI answered", "AI 已回应") } else { tr!("Recorded locally / not yet answered", "已本地记录，待 AI 回应") }
                                )).small().strong());
                                ui.add(egui::Label::new(egui::RichText::new(&item.instruction).size(12.5)).wrap().selectable(true));
                                if item.answered && !item.result.trim().is_empty() {
                                    egui::CollapsingHeader::new(tr!("View AI response", "查看 AI 干预回应"))
                                        .id_salt(("iv-ans", item.id))
                                        .default_open(i + 1 == overlay.interventions.len())
                                        .show(ui, |ui| {
                                            ui.add(egui::Label::new(egui::RichText::new(&item.result).size(12.)).wrap().selectable(true));
                                        });
                                }
                                ui.add_space(3.);
                            });
                        }
                    });
                }

                // Human note.
                ui.add_space(2.);
                ui.label(egui::RichText::new(tr!("Human note on this point (local only)", "人工备注（仅保存在本课题）")).size(12.));
                if ui.add(TextEdit::multiline(&mut overlay.note).desired_rows(1).desired_width(f32::INFINITY)).changed() {
                    note_changed = true;
                }

                // Stage intervention composer.
                ui.add_space(4.);
                ui.label(egui::RichText::new(tr!("Stage intervention · guide the AI from here", "环节干预 · 给 AI 下达本节点的引导")).size(13.5).strong());
                ui.horizontal_wrapped(|ui| {
                    for m in [SteerMode::Continue, SteerMode::Redirect, SteerMode::Retry] {
                        if kit::choice(ui, mode == m, icons::SIGNPOST, m.label()).clicked() {
                            chosen_mode = Some(m);
                        }
                    }
                });
                if point.status == PointStatus::Failed {
                    kit::muted(ui, tr!("This point failed — you can still steer the AI to retry it on a revised branch with a specific hypothesis.", "失败研究点同样可以由人引导 AI 换假设、换条件重试，不必搁置。"));
                }
                if ui.add(TextEdit::multiline(&mut draft_string)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr!("Example: drop parameter tuning on ef, test vector normalization first; or accept the diagnosed cause and run the next ablation…", "例如：别再调 ef 参数，先排查向量归一化；或认可上述归因，沿改进方向做下一轮对照消融…")))
                    .accessible_name(tr!("Stage intervention instruction", "环节干预指令"))
                    .changed()
                {
                    self.trajectory_ledger.set_draft(&key, draft_string.clone());
                }
                ui.add_space(4.);
                let text = draft_string.trim().to_owned();
                let prompt_preview = flow::intervention_prompt(point, Some(&overlay), mode, &text);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!text.is_empty() && model_ok, egui::Button::new((
                        kit::icon(icons::FLOW_ARROW).size(14.),
                        egui::RichText::new(tr!("Steer AI from here", "引导 AI 在此推进")).strong(),
                    ))).clicked()
                    {
                        actions.push(PointAction::Steer { key: key.clone(), mode, text: text.clone(), auto: true });
                    }
                    if ui.add_enabled(!text.is_empty(), egui::Button::new(tr!("Record only (no model)", "仅记录干预（不调模型）"))).clicked() {
                        actions.push(PointAction::Steer { key: key.clone(), mode, text: text.clone(), auto: false });
                    }
                    if !text.is_empty() && kit::action(ui, icons::PENCIL_LINE, tr!("Edit prompt in chat", "带入对话修改提示词")).clicked() {
                        actions.push(PointAction::Prefill { key: key.clone(), text: prompt_preview });
                    }
                });
            });

        if toggle_card {
            if expanded {
                self.trajectory_ui.expanded.remove(&key);
                self.trajectory_ui.collapsed.insert(key.clone());
            } else {
                self.trajectory_ui.collapsed.remove(&key);
                self.trajectory_ui.expanded.insert(key.clone());
            }
        }
        if let Some(m) = chosen_mode {
            self.trajectory_ui.modes.insert(key.clone(), m);
        }
        if note_changed {
            self.trajectory_ledger.overlay_mut(&key).note = overlay.note;
            self.trajectory_ledger.save(&cx.store, &cx.key());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, Desk, egui::Context, Panel, TaskId)> {
        let dir = tempfile::Builder::new().prefix("rd-traj-ui-").tempdir()?;
        let mut cx = Desk::new(
            rd_store::Store::open(&dir.path().join("app"))?,
            tokio::runtime::Handle::current(),
        )?;
        let pid = cx.add_project("TrajectoryDemo".into());
        cx.change_project(pid);
        cx.queue.clear();
        cx.section = Section::Projects;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        ctx.all_styles_mut(|s| s.animation_time = 0.);
        let mut panel = Panel::default();
        panel.reset(&cx);
        panel.loaded = true;

        let mut record = Record::new(1, pid, Goal::Improve, "验证 ef 参数调整能否提升召回".into());
        record.task.apply(rd_research::ResearchEvent::Failed)?;
        record.note = "运行非零退出，指标不可采信".into();
        let tid = record.task.id;
        panel.board.records.push(record);
        Ok((dir, cx, ctx, panel, tid))
    }

    #[tokio::test]
    async fn failed_research_point_accepts_human_intervention_and_records_ai_analysis() -> Result<()>
    {
        let (_dir, mut cx, ctx, mut panel, tid) = fixture()?;
        let key = format!("task:{tid}");
        let points = panel.trajectory_points(&cx);
        let point = points
            .iter()
            .find(|p| p.key == key)
            .expect("failed task point projected");
        assert_eq!(point.status, PointStatus::Failed);
        assert!(point.facts.contains("非零退出"));

        // Human steers on the failed point (no model needed to record).
        panel
            .submit_trajectory_intervention(
                &ctx,
                &mut cx,
                &key,
                SteerMode::Retry,
                "固定 ef=200 只改 M 参数做对照重试",
                false,
            )
            .map_err(|e| DeskError::Invalid(e.into()))?;
        let iid = {
            let overlay = panel
                .trajectory_ledger
                .overlays
                .get(&key)
                .expect("overlay saved");
            assert_eq!(overlay.interventions.len(), 1);
            assert!(!overlay.interventions[0].sent && !overlay.interventions[0].answered);
            overlay.interventions[0].id
        };
        assert!(panel.trajectory_ledger.draft(&key).is_empty());
        assert!(
            !cx.queue
                .iter()
                .any(|m| matches!(m, Intent::ProposeChat { .. } | Intent::NewExperiment { .. }))
        );

        // Reload from store proves local persistence.
        let reloaded = flow::Ledger::load(&cx.store, &cx.key());
        assert_eq!(
            reloaded.overlays.get(&key).map(|o| o.interventions.len()),
            Some(1)
        );

        // Simulate approved AI trajectory turn returning analysis + full reply.
        panel.accept_trajectory_outcome(
            &mut cx,
            GuidanceOutcome {
                target: GuidanceTarget::Trajectory {
                    point_key: key.clone(),
                    intervention_id: Some(iid),
                },
                payload: Some(GuidancePayload::Trajectory(flow::OutcomePayload {
                    analysis: "上次失败源于把程序崩溃退出后的数字当成了指标，且自变量不唯一。"
                        .into(),
                    verdict: "失败".into(),
                    next_step: "固定 ef=200 仅调整 M，先跑本地小规模验证".into(),
                    hypothesis: "固定 ef 后 M 提升才真实改善连通性".into(),
                    criterion: "recall@10 提升且退出码为 0".into(),
                })),
                answer: "完整回应：先固定评测协议，再验证参数。".into(),
                model: "test-model".into(),
            },
        );
        let after = flow::Ledger::load(&cx.store, &cx.key());
        let overlay = after.overlays.get(&key).unwrap();
        let analysis = overlay.analysis.as_ref().unwrap();
        assert!(analysis.summary.contains("自变量不唯一"));
        assert_eq!(overlay.interventions[0].answered, true);
        assert!(overlay.interventions[0].result.contains("完整回应"));
        Ok(())
    }

    #[tokio::test]
    async fn trajectory_page_renders_research_points_and_stage_console() -> Result<()> {
        let (_dir, mut cx, ctx, mut panel, tid) = fixture()?;
        panel.open_trajectory_point(&mut cx, format!("task:{tid}"));
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200., 1100.),
            )),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| panel.show(ui, &mut cx));
        let mut texts = String::new();
        for shape in &out.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                if !t.galley.elided {
                    texts.push_str(t.galley.text());
                    texts.push('\n');
                }
            }
        }
        assert!(
            texts.contains(tr!("Agent research trajectory", "Agent 研究轨迹")),
            "missing heading: {texts}"
        );
        assert!(texts.contains("验证 ef 参数调整能否提升召回"));
        assert!(texts.contains(tr!(
            "Stage intervention · guide the AI from here",
            "环节干预 · 给 AI 下达本节点的引导"
        )));
        out.drop_without_applying_deltas();
        assert_eq!(panel.page, Page::Trajectory);
        Ok(())
    }
}

enum PointAction {
    Analyze(String),
    Steer {
        key: String,
        mode: SteerMode,
        text: String,
        auto: bool,
    },
    Prefill {
        key: String,
        text: String,
    },
    JumpTask(TaskId),
    JumpPlan(uuid::Uuid),
}

fn key_from_action(action: &PointAction) -> String {
    match action {
        PointAction::Analyze(k) | PointAction::Prefill { key: k, .. } => k.clone(),
        PointAction::Steer { key, .. } => key.clone(),
        _ => String::new(),
    }
}
