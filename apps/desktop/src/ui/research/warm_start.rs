//! Warm Start card above project chat. AI prepares the research draft; only explicit
//! Apply writes project brief/history. Machine JSON blocks never write by themselves.
use super::agent::GuidanceTarget;
use super::*;
use crate::flow::research::agent::GuidancePayload;
use crate::flow::research::chronicle::Op;
use crate::flow::research::warm_start::{ManualDraft, Plan};
use egui::{Frame, Margin, ScrollArea, Stroke, TextEdit};

impl Panel {
    pub(super) fn queue_warm_start_after_create(
        &mut self,
        cx: &Desk,
        project: ProjectId,
        seed: String,
    ) {
        self.pending_warm_start = Some((cx.workspace_id, project, seed));
    }

    fn warm_prompt(&self, cx: &Desk, seed: &str) -> String {
        let stored = cx
            .store
            .get::<Project>(rd_store::Table::Session, &cx.key(), "research")
            .ok()
            .flatten();
        let prefs = stored.unwrap_or_else(|| self.board.prefs.clone());
        let folders = prefs.locations.guidance();
        crate::flow::research::warm_start::opening_prompt(&cx.project_name, seed, &folders)
    }

    /// Open a fresh guided project chat for Warm Start. First AI request starts on next tick
    /// when a model is configured, otherwise the card offers manual entry or Models settings.
    pub(super) fn begin_warm_start(&mut self, ctx: &egui::Context, cx: &mut Desk, seed: String) {
        self.chats.new_chat(cx);
        self.warm_start = crate::flow::research::warm_start::Session {
            active: true,
            applied: false,
            expanded: true,
            seed,
            ..Default::default()
        };
        self.warm_start.save(&cx.store, &cx.key());
        self.open(cx, Page::Chat);
        self.warm_start.auto_started = false;
        let _ = ctx;
    }

    pub(super) fn start_warm_ai_turn(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        prompt: Option<String>,
    ) {
        let prompt = prompt.unwrap_or_else(|| self.warm_prompt(cx, &self.warm_start.seed.clone()));
        self.warm_start.active = true;
        self.warm_start.auto_started = true;
        self.open(cx, Page::Chat);
        self.chats
            .active
            .start_guidance(ctx, cx, GuidanceTarget::WarmStart, prompt, true);
    }

    pub(super) fn tick_warm_start(&mut self, ctx: &egui::Context, cx: &mut Desk) {
        if let Some((ws, pid, seed)) = self.pending_warm_start.clone() {
            if ws != cx.workspace_id
                || (cx.has_project()
                    && cx.project_id != pid
                    && self.pending_warm_start.is_some()
                    && !cx.projects.iter().any(|p| p.id == pid))
            {
                self.pending_warm_start = None;
            } else if cx.project_id == pid && cx.has_project() && self.binding == Some((ws, pid)) {
                self.pending_warm_start = None;
                self.begin_warm_start(ctx, cx, seed);
            }
        }
        if let Some(outcome) = self.chats.active.guidance_result.take() {
            match outcome.target {
                GuidanceTarget::WarmStart => {
                    let mut received = false;
                    if let Some(GuidancePayload::WarmStart(plan)) = outcome.payload {
                        self.warm_start.plan = Some(plan);
                        received = true;
                    }
                    if received {
                        self.warm_start.applied = false;
                        self.warm_start.expanded = true;
                        self.warm_start.save(&cx.store, &cx.key());
                        cx.status(tr!(
                            "Warm Start draft ready — review and apply to project.",
                            "Warm Start 方案草案已生成，请核对后采纳到课题。"
                        ));
                    } else {
                        cx.status(tr!("AI answered in chat without a structured card; you can format or edit it manually.", "AI 已在对话中给出文字建议但未附结构化清单，可整理为卡片或手动填写。"));
                    }
                }
                GuidanceTarget::Trajectory { .. } => {
                    self.accept_trajectory_outcome(cx, outcome);
                }
            }
        }
        if self.warm_start.active
            && !self.warm_start.applied
            && self.warm_start.plan.is_none()
            && !self.warm_start.auto_started
            && !self.chats.active.busy()
            && !self.chats.active.awaiting_decision()
            && self.chats.active.model_available(cx)
        {
            self.start_warm_ai_turn(ctx, cx, None);
        }
    }

    pub(super) fn apply_warm_start(&mut self, cx: &mut Desk) {
        if !self.loaded || self.journal.is_none() {
            cx.status(tr!(
                "Project data is still loading; try again in a moment.",
                "课题数据仍在载入，请稍候再试。"
            ));
            return;
        }
        let plan = if self.warm_start.editing {
            match Plan::from_manual(&self.warm_start.manual) {
                Ok(plan) => plan,
                Err(e) => {
                    self.issue(cx, e);
                    return;
                }
            }
        } else {
            match self.warm_start.plan.clone() {
                Some(plan) => plan,
                None => return,
            }
        };
        if let Err(e) = plan.validate() {
            self.issue(cx, e);
            return;
        }
        let mut prefs = cx
            .store
            .get::<Project>(rd_store::Table::Session, &cx.key(), "research")
            .ok()
            .flatten()
            .unwrap_or_else(|| self.board.prefs.clone());
        if let Err(e) = plan.apply_to_prefs(&mut prefs) {
            self.issue(cx, e);
            return;
        }
        self.brief = None;
        self.board.prefs = prefs.clone();
        self.store(cx, Persist::Project(prefs));
        for text in plan.history_texts() {
            let parents = self.documents.book.head(text.kind).into_iter().collect();
            self.queue_document(
                cx,
                Op::Save {
                    text,
                    parents,
                    related: Vec::new(),
                    plan: None,
                    from_chat: None,
                    citations: Vec::new(),
                },
            );
        }
        self.warm_start.plan = Some(plan);
        self.warm_start.applied = true;
        self.warm_start.editing = false;
        self.warm_start.save(&cx.store, &cx.key());
        cx.status(tr!(
            "Warm Start applied to project brief and history (no project files modified).",
            "Warm Start 方案已写入课题概况与研究历程（未改动工程文件）。"
        ));
    }

    pub(super) fn warm_start_card(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.warm_start.active {
            return;
        }
        let ctx = ui.ctx().clone();
        let body_open = self.warm_start.expanded && !self.chats.active.awaiting_decision();
        let mut want_close = false;
        let mut want_toggle = false;
        let mut want_start_ai = false;
        let mut want_models = false;
        let mut want_manual = false;
        let mut want_save_manual = false;
        let mut want_cancel_manual = false;
        let mut want_apply = false;
        let mut want_edit = false;
        let mut want_focus_chat = false;
        let mut want_format = false;

        Frame::NONE
            .fill(ui.visuals().panel_fill)
            .stroke(Stroke::new(1., ui.visuals().widgets.noninteractive.bg_stroke.color))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(860.));
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::icon(icons::SPARKLE).size(16.).color(ui.visuals().hyperlink_color));
                    ui.label(kit::emphasis(tr!("Warm Start · AI-guided setup", "Warm Start · AI 引导初始化"), 14.));
                    let state_label = if self.warm_start.applied {
                        tr!("Applied", "已写入课题")
                    } else if self.warm_start.plan.is_some() {
                        tr!("Draft ready", "草案待核对")
                    } else {
                        tr!("Preparing", "准备中")
                    };
                    kit::muted(ui, state_label);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::tool(ui, icons::X, tr!("End guidance (keep draft)", "结束引导（保留草案）")).clicked() {
                            want_close = true;
                        }
                        let glyph = if self.warm_start.expanded { icons::CARET_UP } else { icons::CARET_DOWN };
                        if kit::tool(ui, glyph, tr!("Toggle details", "展开/收起详情")).clicked() {
                            want_toggle = true;
                        }
                    });
                });
                ui.add_space(4.);
                // Four readiness chips.
                let has_problem = self.warm_start.plan.as_ref().is_some_and(|p| !p.problem.trim().is_empty());
                let has_coding = self.warm_start.plan.as_ref().is_some_and(|p| {
                    !p.coding.stack.trim().is_empty() || !p.coding.strategy.trim().is_empty()
                });
                let b_count = self.warm_start.plan.as_ref().map(|p| p.baselines.iter().filter(|i| i.chosen).count()).unwrap_or(0);
                let d_count = self.warm_start.plan.as_ref().map(|p| p.datasets.iter().filter(|i| i.chosen).count()).unwrap_or(0);
                let chip = |ui: &mut Ui, ok: bool, text: String| {
                    let color = if ok { ui.visuals().hyperlink_color } else { ui.visuals().weak_text_color() };
                    ui.label(egui::RichText::new(format!("{} {text}", if ok { "✓" } else { "○" })).small().color(color));
                };
                ui.horizontal_wrapped(|ui| {
                    chip(ui, has_problem, tr!("Problem", "研究定位").into());
                    chip(ui, b_count > 0, format!("{} {b_count}", tr!("Baselines", "基线")));
                    chip(ui, d_count > 0, format!("{} {d_count}", tr!("Datasets", "数据集")));
                    chip(ui, has_coding, tr!("Coding scheme", "编码方案").into());
                });

                if !body_open {
                    return;
                }
                ui.add_space(6.);
                if self.warm_start.editing {
                    let m = &mut self.warm_start.manual;
                    manual_fields(ui, m);
                    ui.add_space(6.);
                    ui.horizontal_wrapped(|ui| {
                        if kit::action(ui, icons::CHECK, tr!("Save to card", "保存到方案卡片")).clicked() {
                            want_save_manual = true;
                        }
                        if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                            want_cancel_manual = true;
                        }
                    });
                    return;
                }

                if let Some(plan) = &mut self.warm_start.plan {
                    ui.add(egui::Label::new(egui::RichText::new(&plan.problem).strong()).wrap().selectable(true));
                    if !plan.scenario.trim().is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(&plan.scenario).small().weak()).wrap());
                    }
                    if !plan.metric.trim().is_empty() {
                        ui.label(egui::RichText::new(format!("{}：{}", tr!("Primary metric", "主指标"), plan.metric)).size(12.5).color(ui.visuals().hyperlink_color));
                    }
                    ui.add_space(6.);
                    let two_cols = ui.available_width() >= 680.;
                    let lists = |ui: &mut Ui, plans: &mut Plan| {
                        ScrollArea::vertical().max_height(128.).id_salt("warm-baselines").show(ui, |ui| {
                            for item in &mut plans.baselines {
                                ui.checkbox(&mut item.chosen, egui::RichText::new(&item.name).size(12.5));
                                if !item.rationale.trim().is_empty() {
                                    ui.add(egui::Label::new(egui::RichText::new(&item.rationale).small().weak()).wrap());
                                }
                            }
                        });
                    };
                    let dlists = |ui: &mut Ui, plans: &mut Plan| {
                        ScrollArea::vertical().max_height(128.).id_salt("warm-datasets").show(ui, |ui| {
                            for item in &mut plans.datasets {
                                ui.checkbox(&mut item.chosen, egui::RichText::new(&item.name).size(12.5));
                                if !item.rationale.trim().is_empty() {
                                    ui.add(egui::Label::new(egui::RichText::new(&item.rationale).small().weak()).wrap());
                                }
                            }
                        });
                    };
                    if two_cols {
                        ui.columns(2, |cols| {
                            kit::section(&mut cols[0], tr!("Baselines (pick to adopt)", "基线（勾选要采纳的项）"));
                            lists(&mut cols[0], plan);
                            kit::section(&mut cols[1], tr!("Datasets & benchmarks", "数据集与评测基准"));
                            dlists(&mut cols[1], plan);
                        });
                    } else {
                        kit::section(ui, tr!("Baselines (pick to adopt)", "基线（勾选要采纳的项）"));
                        lists(ui, plan);
                        kit::section(ui, tr!("Datasets & benchmarks", "数据集与评测基准"));
                        dlists(ui, plan);
                    }
                    ui.add_space(4.);
                    kit::section(ui, tr!("Coding scheme", "编码方案"));
                    egui::Grid::new("warm-coding-grid").num_columns(2).spacing([8., 2.]).show(ui, |ui| {
                        for (label, value) in [
                            (tr!("Stack", "技术栈"), &plan.coding.stack),
                            (tr!("Strategy", "实现策略"), &plan.coding.strategy),
                            (tr!("Modules", "模块划分"), &plan.coding.modules),
                            (tr!("Evaluator", "评测契约"), &plan.coding.evaluator),
                            (tr!("Milestone", "首个里程碑"), &plan.coding.milestone),
                        ] {
                            if value.trim().is_empty() { return; }
                            ui.add(egui::Label::new(egui::RichText::new(label).small().strong()).wrap());
                            let w = ui.available_width().max(120.);
                            ui.allocate_ui(egui::vec2(w, 0.), |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                ui.add(egui::Label::new(egui::RichText::new(value).small()).wrap());
                            });
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_enabled_ui(self.loaded && self.journal.is_some(), |ui| {
                            if kit::primary(ui, icons::CHECK, tr!("Apply to project", "采纳到课题")).clicked() {
                                want_apply = true;
                            }
                        });
                        if kit::action(ui, icons::PENCIL_LINE, tr!("Edit manually", "手动修改")).clicked() {
                            want_edit = true;
                        }
                        if self.chats.active.model_available(cx) {
                            if kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Refine in chat", "在对话中调整")).clicked() {
                                want_focus_chat = true;
                            }
                            if kit::action(ui, icons::SPARKLE, tr!("Regenerate", "重新生成")).clicked() {
                                want_start_ai = true;
                            }
                        }
                    });
                    return;
                }

                kit::muted(ui, tr!(
                    "AI will draft research framing, candidate baselines, datasets & metrics, and a coding/evaluation scheme mapped to your template folders. It asks at most 3 key questions and writes nothing until you click Apply.",
                    "AI 会结合课题名称、模板目录与你的补充方向，给出研究定位、候选基线、数据集与指标、编码与评测方案的完整草案，并只追问真正影响选择的关键问题。未经你点击采纳不会写入课题。",
                ));
                ui.add_space(6.);
                let has_model = self.chats.active.model_available(cx);
                let busy = self.chats.active.busy() || self.chats.active.awaiting_decision();
                if has_model {
                    if !busy && kit::primary(ui, icons::SPARKLE, tr!("Generate preparation draft", "生成准备草案")).clicked() {
                        want_start_ai = true;
                    }
                } else {
                    kit::muted(ui, tr!("No model configured: fill manually or configure a model first.", "尚未配置可用模型：可先手动填写，或先配置本地/云端模型。"));
                    if kit::action(ui, icons::CPU, tr!("Open Models", "打开模型中心")).clicked() {
                        want_models = true;
                    }
                }
                if kit::action(ui, icons::PENCIL_LINE, tr!("Fill manually", "手动填写")).clicked() {
                    want_manual = true;
                }
                let last_answer = self.chats.active.last_answer_text().unwrap_or("").trim().to_owned();
                if !last_answer.is_empty() && has_model && !busy {
                    if kit::action(ui, icons::STACK, tr!("Format last reply into card", "把最近回复整理为方案卡片")).clicked() {
                        want_format = true;
                    }
                }
            });

        if want_close {
            self.warm_start.active = false;
            self.warm_start.save(&cx.store, &cx.key());
        }
        if want_toggle {
            self.warm_start.expanded = !self.warm_start.expanded;
            self.warm_start.save(&cx.store, &cx.key());
        }
        if want_start_ai {
            self.start_warm_ai_turn(&ctx, cx, None);
        }
        if want_format {
            if let Some(prev) = self.chats.active.last_answer_text() {
                let excerpt: String = prev.chars().take(2_500).collect();
                let prompt = format!(
                    "请把以下 Warm Start 建议忠实地整理为约定的 <rd-warm-start> JSON 方案块（保留其中的基线、数据集、指标与编码方案要点，不新增未提及的结论），正文给一句简短说明即可：\n\n{excerpt}"
                );
                self.start_warm_ai_turn(&ctx, cx, Some(prompt));
            }
        }
        if want_models {
            cx.emit(Intent::OpenModels);
        }
        if want_manual {
            self.warm_start.manual = self
                .warm_start
                .plan
                .as_ref()
                .map(Plan::to_manual)
                .unwrap_or_default();
            self.warm_start.editing = true;
        }
        if want_save_manual {
            match Plan::from_manual(&self.warm_start.manual) {
                Ok(plan) => {
                    self.warm_start.plan = Some(plan);
                    self.warm_start.editing = false;
                    self.warm_start.applied = false;
                    self.warm_start.expanded = true;
                    self.warm_start.save(&cx.store, &cx.key());
                }
                Err(e) => self.issue(cx, e),
            }
        }
        if want_cancel_manual {
            self.warm_start.editing = false;
        }
        if want_apply {
            self.apply_warm_start(cx);
        }
        if want_edit {
            if let Some(plan) = &self.warm_start.plan {
                self.warm_start.manual = plan.to_manual();
            }
            self.warm_start.editing = true;
        }
        if want_focus_chat {
            if !self.chats.active.has_draft_public() {
                self.chats.active.seed(
                    tr!(
                        "请按我的意见调整 Warm Start 方案：",
                        "请按我的意见调整 Warm Start 方案："
                    )
                    .into(),
                    Vec::new(),
                );
            }
            self.chats.active.focus_composer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::research::chronicle::Kind;

    fn fixture() -> Result<(tempfile::TempDir, Desk, egui::Context, Panel)> {
        let dir = tempfile::Builder::new().prefix("rd-warm-ui-").tempdir()?;
        let mut cx = Desk::new(
            rd_store::Store::open(&dir.path().join("app"))?,
            tokio::runtime::Handle::current(),
        )?;
        cx.queue.clear();
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        ctx.all_styles_mut(|s| s.animation_time = 0.);
        let mut panel = Panel::default();
        panel.receive(Intent::NewProject, &mut cx);
        Ok((dir, cx, ctx, panel))
    }

    #[tokio::test]
    async fn manual_new_project_with_warm_start_needs_no_question_and_enters_guidance() -> Result<()>
    {
        let (_dir, mut cx, ctx, mut panel) = fixture()?;
        panel.creating.as_mut().unwrap().name = "ANNSurvey".into();
        assert!(panel.creating.as_ref().unwrap().question.is_empty());
        assert!(panel.creating.as_ref().unwrap().warm_start);
        panel.submit_new_project(&mut cx);
        assert!(panel.creating.is_none(), "{}", panel.message);
        assert_eq!(cx.projects.len(), 1);
        let pid = cx.projects[0].id;
        assert!(matches!(
            cx.queue.iter().find(|i| matches!(i, Intent::SwitchProject(_))),
            Some(Intent::SwitchProject(id)) if *id == pid
        ));
        cx.change_project(pid);
        cx.queue.clear();
        panel.tick(&ctx, &mut cx);
        panel.tick(&ctx, &mut cx);
        assert_eq!(panel.page, Page::Chat);
        assert!(panel.warm_start.active);
        assert!(
            panel.warm_start.plan.is_none(),
            "no model configured -> no fabricated draft"
        );
        assert!(panel.pending_warm_start.is_none());
        let prefs = cx
            .store
            .get::<Project>(rd_store::Table::Session, &cx.key(), "research")?
            .unwrap();
        assert!(
            prefs.question.is_empty(),
            "project created without Research Question input"
        );

        // Card renders the prepare/manual/model actions cleanly.
        let mut saw_warm = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000., 800.),
            )),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| panel.show(ui, &mut cx));
        for shape in &out.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                if t.galley.text().contains("Warm Start") {
                    saw_warm = true;
                }
            }
        }
        out.drop_without_applying_deltas();
        assert!(saw_warm);
        Ok(())
    }

    #[tokio::test]
    async fn apply_writes_prefs_and_history_documents_only_on_explicit_apply() -> Result<()> {
        let (_dir, mut cx, ctx, mut panel) = fixture()?;
        let pid = cx.add_project("ApplyDemo".into());
        cx.change_project(pid);
        cx.queue.clear();
        panel.reset(&cx);
        panel.journal = Some(Journal::start(&cx, &ctx));
        panel.loaded = true;
        panel.settle_documents_for_test(&mut cx).await?;

        let plan = Plan::from_manual(&ManualDraft {
            problem: "比较图索引在固定参数下的召回延迟".into(),
            scenario: "本地快速验证 + 远端正式实验".into(),
            metric: "recall@10 越大越好".into(),
            baselines: "HNSW | 强图基线\nIVF-PQ | 量化对照".into(),
            datasets: "SIFT1M | 百万级向量".into(),
            stack: "Rust".into(),
            strategy: "模块化重写".into(),
            modules: "index, search, eval".into(),
            evaluator: "JSONL 输出 step 与 recall".into(),
            milestone: "先跑通 HNSW".into(),
        })?;
        panel.warm_start.active = true;
        panel.warm_start.plan = Some(plan);

        let before = cx
            .store
            .get::<Project>(rd_store::Table::Session, &cx.key(), "research")?
            .unwrap_or_default();
        assert!(
            before.question.is_empty(),
            "draft alone never writes project brief"
        );

        panel.apply_warm_start(&mut cx);
        assert!(panel.warm_start.applied);
        let stored = cx
            .store
            .get::<Project>(rd_store::Table::Session, &cx.key(), "research")?
            .unwrap();
        assert!(stored.question.contains("图索引"));
        assert!(stored.metric.contains("recall@10"));
        assert!(panel.board.prefs.question.contains("图索引"));

        panel.settle_documents_for_test(&mut cx).await?;
        assert_eq!(
            panel.documents.book.nodes.len(),
            3,
            "three chronicle snapshots saved"
        );
        let kinds: Vec<Kind> = panel
            .documents
            .book
            .nodes
            .iter()
            .map(|n| n.text.kind)
            .collect();
        assert!(
            kinds.contains(&Kind::Question)
                && kinds.contains(&Kind::Approach)
                && kinds.contains(&Kind::Background)
        );
        Ok(())
    }
}

fn manual_field(ui: &mut Ui, title: &str, value: &mut String, rows: usize) {
    ui.label(egui::RichText::new(title).size(12.5).strong());
    ui.add(
        TextEdit::multiline(value)
            .desired_rows(rows)
            .desired_width(f32::INFINITY),
    )
    .accessible_name(title);
    ui.add_space(4.);
}

fn manual_fields(ui: &mut Ui, m: &mut ManualDraft) {
    manual_field(
        ui,
        tr!("Problem & scope", "研究问题与范围"),
        &mut m.problem,
        2,
    );
    manual_field(
        ui,
        tr!("Scenario & constraints", "场景与资源约束"),
        &mut m.scenario,
        2,
    );
    manual_field(
        ui,
        tr!("Primary metric & direction", "主指标与方向"),
        &mut m.metric,
        1,
    );
    manual_field(
        ui,
        tr!(
            "Baselines (one per line: name | why)",
            "基线（每行一条：名称 | 理由）"
        ),
        &mut m.baselines,
        3,
    );
    manual_field(
        ui,
        tr!(
            "Datasets (one per line: name | why)",
            "数据集（每行一条：名称 | 理由）"
        ),
        &mut m.datasets,
        3,
    );
    manual_field(ui, tr!("Coding stack", "技术栈"), &mut m.stack, 1);
    manual_field(
        ui,
        tr!("Implementation strategy", "实现策略"),
        &mut m.strategy,
        2,
    );
    manual_field(ui, tr!("Module layout", "模块划分"), &mut m.modules, 2);
    manual_field(
        ui,
        tr!("Evaluator contract", "评测脚本契约"),
        &mut m.evaluator,
        2,
    );
    manual_field(
        ui,
        tr!("First milestone", "首个可复现里程碑"),
        &mut m.milestone,
        2,
    );
}
