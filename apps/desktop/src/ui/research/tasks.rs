//! Inspectable checkpoints and inert suggestions. Only explicit buttons leave the research surface.
mod board;
pub(super) use board::Kanban;
use super::{assistant::source_line, *};
use rd_research::Answer;
use std::borrow::Cow;

// Task rows retain their original audit text. Translate only known application messages.
pub(super) fn note(record: &Record) -> Cow<'_, str> {
    let raw = record.note.as_str();
    if Language::current() == Language::SimplifiedChinese {
        return raw.into();
    }
    match raw {
        "已取消；再次操作需要重新确认" => "Cancelled. Confirm again before retrying.",
        "本地材料已就绪，尚未发送" => "Local materials ready. Nothing sent.",
        "待确认打开独立 omp 会话，不附带材料" => "Confirm opening a separate omp session without materials.",
        "待确认模型与材料范围" => "Review the model and material scope.",
        "已交接 · 仅启动 omp，未传材料。由你选择服务、发送与回传。" => "omp opened without materials. Choose the service, send and return the reply manually.",
        "已请求复制本轮选段。请核对剪贴板和接收方，再自行粘贴。" => "Copy requested. Check the clipboard and recipient before pasting.",
        "已交给实验页配置，尚未运行。请单独批准并核验结果。" => "Sent to Experiments for setup only. Approve the run separately and verify the results.",
        "待逐块核对；尚未写入" => "Review each block. No changes written.",
        "已关联手动选择的 JSON，提供方与内容待核验；未执行提案" => "Selected JSON linked. Verify the provider and content. No proposal executed.",
        "含待核对文本，不会触发工具" => "Text needs review. No tools will run.",
        "有一项建议待处理" => "One suggestion needs review.",
        "已收到回复" => "Reply received.",
        "已拒绝；本次批准作废" => "Rejected. Approval invalidated.",
        "正在核对程序并打开空白会话" => "Checking the executable and opening a blank session…",
        "模型处理中" => "Waiting for the model…",
        "正在复核版本并写入" => "Checking versions and writing…",
        "已拒绝建议，原文未改动" => "Suggestion rejected. Original unchanged.",
        "正在本地提取并核对材料" => "Extracting and checking materials locally…",
        "已拒绝提案，未写入或运行" => "Proposal rejected. Nothing written or run.",
        "仅保留回答" => "Kept only the answer.",
        "已交给文献库，联网查询仍须手动确认" => "Sent to Library. Online search still requires confirmation.",
        "已用于筛选课题论文，未联网" => "Filtered project papers. No network request.",
        "已回到材料检查点，旧授权失效" => "Returned to material selection. Previous approval expired.",
        "本轮已归档" => "Round archived.",
        "已中断，旧批准失效。请从材料选择重新开始。" => "Interrupted. Previous approval expired. Start again from material selection.",
        _ => {
            if let Some(path) = raw.strip_prefix("已保存 · ") {
                return format!("Saved · {path}").into();
            }
            raw
        }
    }.into()
}

// Only local draft reviews use generated titles; questions are always shown verbatim.
pub(super) fn title(record: &Record) -> Cow<'_, str> {
    let raw = record.query.as_str();
    if Language::current() == Language::English && record.rounds.is_empty()
        && matches!(record.task.goal, Goal::Notes | Goal::Writing)
        && !record.task.trace.iter().any(|step| step.stage == Stage::Collect && step.state == TaskState::Working)
    {
        if let Some(name) = raw.strip_prefix("草稿：") {
            return format!("Draft: {name}").into();
        }
        if let Some(name) = raw.strip_prefix("精读报告：") {
            return format!("Reading report: {name}").into();
        }
        if let Some(text) = raw.strip_prefix("编辑选段：") {
            return format!("Edit selection: {text}").into();
        }
    }
    raw.into()
}

pub(super) fn state(s: TaskState) -> &'static str {
    match s {
        TaskState::Ready => tr!("Ready", "就绪"),
        TaskState::Working => tr!("Working", "处理中"),
        TaskState::AwaitingUser => tr!("Pending", "待确认"),
        TaskState::Completed => tr!("Completed", "已完成"),
        TaskState::Failed => tr!("Failed", "失败"),
        TaskState::Cancelled => tr!("Cancelled", "已取消"),
        TaskState::Interrupted => tr!("Interrupted", "已中断"),
    }
}

pub(super) fn stage(s: Stage) -> &'static str {
    match s {
        Stage::Collect => tr!("Finding relevant passages", "匹配相关段落"),
        Stage::Disclosure => tr!("Material approval", "材料授权"),
        Stage::Inference => tr!("Model request", "模型请求"),
        Stage::Proposal => tr!("Proposal review", "审阅提案"),
        Stage::Change => tr!("Write approval", "写入确认"),
        Stage::Saving => tr!("Writing", "写入"),
        Stage::Lab => tr!("Experiments and verification", "实验与核验"),
        Stage::End => tr!("Result", "结果"),
    }
}

fn show_round(ui: &mut Ui, cx: &mut Desk, round: &Round, compact: bool) {
    let context = &round.context;
    kit::section(ui, flow::goal_label(round.goal));
    ui.strong(&context.query);
    if let Some(handoff) = &round.harness {
        kit::muted(ui, tr!("omp · External session. ResearchDesk did not send materials automatically.", "omp · 外部会话，研舟未自动发送材料"));
        ui.collapsing(tr!("Handoff · Verify service and content", "交接记录 · 服务与内容待核验"), |ui| {
            ui.label(trf!("Handoff ID: {}", "交接编号：{}", handoff.id()));
            ui.label(trf!("Executable SHA-256: {}", "程序 SHA-256：{}", handoff.executable));
            if let Some(sha) = handoff.result {
                ui.label(trf!("Reply JSON SHA-256: {sha}", "回传 JSON SHA-256：{sha}"));
            } else {
                kit::muted(ui, tr!("No valid reply linked", "未关联有效回复"));
            }
        });
    } else if let Some(route) = &round.route {
        ui.weak(format!("{} · v{}", round.label, route.revision))
            .on_hover_text(&route.base_url);
    } else if !round.label.is_empty() {
        ui.weak(&round.label);
    } else {
        kit::muted(ui, tr!("Prepared locally · Not sent", "本地整理 · 未发送"));
    }
    let coverage = context.coverage_label();
    if !coverage.is_empty() {
        ui.label(coverage);
    }
    egui::CollapsingHeader::new(trf!(
        "Sources: {} · Paper records: {}",
        "输入 · {} 条来源 · {} 篇题录",
        context.items.len(),
        context.papers.len()
    ))
    .id_salt("task-inputs")
    .default_open(!compact && round.output.is_none())
    .show(ui, |ui| {
        for (key, title) in &context.papers {
            kit::muted(ui, &trf!("{key} · {title} (metadata only)", "{key} · {title}（题录线索）"));
        }
        for s in &context.items {
            let origin = match s.origin {
                Origin::Selection => tr!("Selection", "用户选段"),
                Origin::Hit => tr!("Project search", "课题检索"),
                Origin::Page => tr!("Extracted evidence", "原文提证"),
                Origin::Editable => tr!("Replacement proposals allowed", "允许提议替换"),
            };
            ui.push_id(&s.token, |ui| {
                ui.strong(format!("{} · {origin}", s.token));
                source_line(ui, cx, &s.evidence, true);
                if let Some(runs) = &s.derived_runs
                    && !runs.is_empty()
                {
                    kit::muted(ui, tr!("The document cites runs. Approval covers derived excerpts, not raw logs.", "原文档含运行出处，按衍生摘录授权，不附加原始日志。"));
                    for run in runs {
                        if crate::ui::source::link(ui, run) {
                            cx.open_source(run.clone());
                        }
                    }
                }
                if s.truncated {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        trf!(
                            "Truncated after {} characters. Remaining text excluded.",
                            "截于第 {} 字，未包含后文",
                            s.evidence.excerpt.chars().count()
                        ),
                    );
                }
            });
        }
    });
    let Some(out) = &round.output else {
        return;
    };
    for model in &out.reported_models {
        kit::muted(ui, &trf!("Provider reports: {model}", "服务报告：{model}"));
    }
    // Rendering is the only consumer of private advice. No proposal, draft or follow-up controls.
    let display = if let Some(local) = &out.local {
        kit::muted(ui, if local.answer.is_some() {
            tr!("Local advice · Not saved or shared", "本机建议 · 不保存、不共享")
        } else {
            tr!("This local reply was not saved.", "此轮本机回复未保存。")
        });
        local.answer.as_ref()
    } else {
        out.answer.as_ref()
    };
    if let Some(answer) = display {
        // Page extraction stores a coverage header with the answer for draft reuse.
        // The localized coverage is already shown above the inputs.
        let body = if context.items.iter().any(|item| item.origin == Origin::Page) {
            answer.text.strip_prefix("本轮提证范围：")
                .and_then(|text| text.split_once("\n\n"))
                .map_or(answer.text.as_str(), |(_, body)| body)
        } else {
            answer.text.as_str()
        };
        ui.add(egui::Label::new(body).wrap().selectable(true));
        ui.horizontal_wrapped(|ui| {
            for token in &answer.sources {
                if let Ok(item) = context.get(token)
                    && ui
                        .link(token)
                        .on_hover_text(&item.evidence.excerpt)
                        .clicked()
                {
                    cx.open_source(item.evidence.source.clone());
                }
            }
        });
        if answer.sources.is_empty() {
            kit::muted(ui, tr!("No traceable evidence attached. This result is unverified.", "未附可定位证据，不作为核验结果。"));
        }
    }
    for text in &out.unchecked {
        ui.colored_label(ui.visuals().warn_fg_color, tr!("Needs review · No executable proposal", "待核对文本 · 无可执行提案"));
        let display = match text.as_str() {
            "回复疑似含凭据，未显示或保存原文。" => tr!("Possible credentials detected. The original reply was neither displayed nor saved.", "回复疑似含凭据，未显示或保存原文。"),
            other => other,
        };
        ui.add(egui::Label::new(display).wrap().selectable(true));
    }
}

enum Command {
    Cancel,
    Reject,
    Finish,
    Resume,
    Continue,
    Search(String),
    ToDraft(NoteKind, String, String),
    Review,
    Handoff,
    Analyse(Evidence),
    NextRound,
}

fn propose(ui: &mut Ui, answer: &Answer, goal: Goal, cmd: &mut Option<Command>) {
    let Some(action) = &answer.action else {
        return;
    };
    ui.separator();
    kit::section(ui, tr!("Proposal for review", "待审阅提案"));
    match action {
        Action::Search { query } => {
            ui.label(trf!("Search: {query}", "检索词：{query}"));
            if kit::primary(ui, icons::BOOKS, tr!("Filter project papers", "筛选课题论文")).clicked() {
                *cmd = Some(Command::Search(query.clone()));
            }
        }
        Action::Note { body, kind } => {
            ui.label(body);
            if kit::primary(ui, icons::NOTE_PENCIL, tr!("Move to draft", "转入草稿")).clicked() {
                *cmd = Some(Command::ToDraft(*kind, body.clone(), String::new()));
            }
        }
        Action::Hypothesis {
            hypothesis,
            criterion,
        } => {
            ui.label(trf!("[Inference] {hypothesis}\nFalsification criterion: {criterion}", "[推断] {hypothesis}\n证伪判据：{criterion}"));
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                for (kind, glyph, name) in [
                    (NoteKind::Idea, icons::LIGHTBULB, tr!("Keep as idea", "保留为想法")),
                    (NoteKind::Experiment, icons::FLASK, tr!("Draft experiment plan", "拟定实验方案")),
                ] {
                    if kit::action(ui, glyph, name).clicked() {
                        *cmd = Some(Command::ToDraft(kind, hypothesis.clone(), criterion.clone()));
                    }
                }
                if goal != Goal::Analyse
                    && kit::action(ui, icons::FLASK, tr!("Set up without running", "配置实验，不运行")).clicked()
                {
                    *cmd = Some(Command::Handoff);
                }
            });
        }
        Action::Replace {
            file,
            base,
            original,
            replacement,
        } => {
            ui.label(trf!("Edit only {file} · Base {}", "仅修改 {file} · 基准 {}", &base.to_string()[..12]));
            ui.collapsing(tr!("Proposed replacement", "拟替换片段"), |ui| {
                kit::section(ui, tr!("Original", "原片段"));
                ui.code(original);
                kit::section(ui, tr!("Suggested", "建议片段"));
                ui.code(replacement);
            });
            if kit::primary(ui, icons::GIT_DIFF, tr!("Review original and patch", "核对原件与补丁")).clicked() {
                *cmd = Some(Command::Review);
            }
        }
        Action::Draft { chapter, body } => {
            kit::muted(ui, &trf!("Chapter selection {chapter}", "章节选区 {chapter}"));
            ui.label(body);
            if kit::primary(ui, icons::GIT_DIFF, tr!("Compare with chapter", "与选定章节比较")).clicked() {
                *cmd = Some(Command::Review);
            }
        }
        Action::Experiment {
            variable,
            parent,
            program,
            argv,
            protocol,
        } => {
            if let Some(protocol) = protocol { experiment_summary(ui,protocol); }
            ui.label(trf!("Variable: {variable}", "自变量：{variable}"));
            if let Some(parent) = parent {
                ui.label(trf!("Parent run: {parent}. Choose its node in Experiments.", "父运行来源：{parent}，请在实验页选择相应父节点"));
            }
            if let Some(program) = program {
                ui.label(trf!("Proposed program: {program}", "候选程序：{program}"));
            }
            for (n, arg) in argv.iter().enumerate() {
                ui.monospace(trf!("Argument {}: {arg:?}", "参数 {}：{arg:?}", n + 1));
            }
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if kit::action(ui, icons::NOTE_PENCIL, tr!("Draft experiment plan", "拟实验方案")).clicked() {
                    *cmd = Some(Command::ToDraft(
                        NoteKind::Experiment,
                        answer.text.clone(),
                        format!("自变量：{variable}"),
                    ));
                }
                if goal != Goal::Analyse
                    && kit::action(ui, icons::FLASK, tr!("Set up without running", "配置实验，不运行")).clicked()
                {
                    *cmd = Some(Command::Handoff);
                }
            });
        }
    }
}

pub(super) fn experiment_summary(ui:&mut Ui, draft:&rd_research::ExperimentDraft) {
    for (label, field) in [(tr!("Study", "实验"), &draft.name), (tr!("Data", "数据范围"), &draft.data_scope),
        (tr!("Controls", "固定条件"), &draft.constraints), (tr!("Metric", "指标"), &draft.metric),
        (tr!("Unit", "单位"), &draft.unit), (tr!("Direction", "方向"), &draft.direction)] {
        if let Some(value) = field { ui.label(format!("{label} · {value}")); }
    }
    if !draft.seeds.is_empty() { ui.label(trf!("Seeds · {:?}", "种子 · {:?}", draft.seeds)); }
}

fn options(ui: &mut Ui, cx: &mut Desk, record: &Record, idle: bool) -> Option<Command> {
    let task = &record.task;
    let mut cmd = None;
    ui.add_enabled_ui(idle, |ui| {
        let answer = record
            .rounds
            .last()
            .and_then(|r| r.output.as_deref())
            .and_then(|o| o.answer.as_ref());
        if let Some(answer) = answer {
            let proposed = task.state == TaskState::AwaitingUser
                && task.stage == Stage::Proposal
                && answer.action.is_some();
            if proposed {
                propose(ui, answer, task.goal, &mut cmd);
            }
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if proposed {
                    if kit::action(ui, icons::X, tr!("Reject proposal", "拒绝提案")).clicked() {
                        cmd = Some(Command::Reject);
                    }
                    if kit::action(ui, icons::CHECK, tr!("Keep answer only", "仅保留回答")).clicked() {
                        cmd = Some(Command::Finish);
                    }
                }
                if kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Follow up", "追问"))
                    .on_hover_text(tr!("Ask another question using these sources", "沿用本轮来源继续提问"))
                    .clicked()
                {
                    cmd = Some(Command::Continue);
                }
                if proposed && task.goal == Goal::Analyse
                    && kit::action(ui, icons::ARROW_RIGHT, tr!("Choose next materials", "下一轮选材")).clicked()
                {
                    cmd = Some(Command::NextRound);
                }
                if matches!(task.state, TaskState::AwaitingUser | TaskState::Ready)
                    && kit::action(ui, icons::STOP, tr!("Cancel task", "取消任务")).clicked()
                {
                    cmd = Some(Command::Cancel);
                }
            });
            let label = tr!("Turn answer into", "回答转为");
            let kinds = note_kinds();
            let needed = kit::text_width(ui, label.into()) + kinds.iter().map(|(_, glyph, name)| {
                kit::text_width(ui, kit::icon(glyph)) + kit::text_width(ui, (*name).into())
                    + 2. * ui.spacing().button_padding.x + ui.spacing().item_spacing.x + 7.
            }).sum::<f32>();
            let inline = needed <= ui.available_width();
            let mut kinds_ui = |ui: &mut Ui| {
                for (kind, glyph, name) in kinds {
                    if kit::action(ui, glyph, name).clicked() {
                        cmd = Some(Command::ToDraft(kind, answer.text.clone(), String::new()));
                        if !inline { ui.close(); }
                    }
                }
            };
            if inline {
                ui.horizontal(|ui| {
                    kit::muted(ui, label);
                    kinds_ui(ui);
                });
            } else {
                ui.menu_button((label, kit::icon(icons::CARET_DOWN)), kinds_ui);
            }
        }
        if task.state == TaskState::AwaitingUser && task.stage == Stage::Lab {
            kit::section(ui, tr!("Waiting for run evidence", "等待真实运行证据"));
            kit::muted(
                ui,
                tr!("Approve and verify the run in Experiments, then select one piece of evidence. Nothing runs or uploads automatically.", "在实验页单独批准并核验，再为本轮选择一条证据。不会自动运行或上传。"),
            );
            if kit::action(ui, icons::FLASK, tr!("Open Experiments", "打开实验页")).clicked() {
                cx.emit(Intent::Navigate(Section::Experiments));
            }
            for e in cx
                .evidence
                .iter()
                .filter(|e| e.verified && matches!(e.source, Source::Run { .. }))
            {
                ui.push_id(e.id, |ui| {
                    ui.label(&e.excerpt);
                    if kit::action(ui, icons::FILE_MAGNIFYING_GLASS, tr!("Check logs and prepare analysis", "核对日志并准备分析")).clicked()
                    {
                        cmd = Some(Command::Analyse(e.clone()));
                    }
                });
            }
        }
        if let Some(file) = &record.saved {
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if kit::action(ui, icons::FILE_TEXT, tr!("Open file", "打开文件")).clicked() {
                    cx.emit(Intent::OpenFile(file.clone()));
                }
                if kit::action(ui, icons::FLASK, tr!("Create experiment", "继续建实验")).clicked() {
                    cx.emit(Intent::NewExperiment {
                        protocol: None,
                        from: crate::desk::ExperimentFrom::Note(record.task.id),
                        hypothesis: record.query.clone(),
                        program: None,
                        args: vec![],
                    });
                }
                if let Some(e) = &record.saved_excerpt
                    && kit::action(ui, icons::COPY, tr!("Copy excerpt with source", "带出处复制摘录")).clicked()
                {
                    cx.emit(Intent::InsertEvidence(e.clone()));
                }
            });
        }
        match task.state {
            TaskState::Interrupted | TaskState::Cancelled | TaskState::Failed => {
                if kit::action(ui, icons::ARROW_COUNTER_CLOCKWISE, tr!("Resume from checkpoint", "从检查点继续"))
                    .on_hover_text(tr!("Previous approval expired. Confirm further actions again.", "旧授权失效，后续操作须重新确认"))
                    .clicked()
                {
                    cmd = Some(Command::Resume);
                }
            }
            TaskState::AwaitingUser | TaskState::Ready if answer.is_none() => {
                if kit::action(ui, icons::STOP, tr!("Cancel task", "取消任务")).clicked() {
                    cmd = Some(Command::Cancel);
                }
            }
            _ => {}
        }
    });
    cmd
}

impl Panel {
    pub(super) fn select_task(&mut self, id: TaskId) {
        self.copy_preview = None;
        self.selected = Some(id);
        self.allow_run = false;
        self.model = None;
    }

    pub(super) fn active_task(&self) -> Option<TaskId> {
        self.selected
            .or_else(|| self.board.records.last().map(|r| r.task.id))
    }

    pub(super) fn tasks(&mut self, ui: &mut Ui, cx: &mut Desk) {
        self.kanban.poll(ui.ctx(), cx);
        let selected = self.selected.filter(|&id| self.board.find(id).is_ok());
        let inspecting = self.kanban.inspecting(selected);
        if inspecting.is_none() || !self.kanban.expanded {
            let mut size = ui.available_size();
            if inspecting.is_some() {
                size.y *= 0.48;
            }
            let selection = ui.allocate_ui_with_layout(
                size,
                egui::Layout::top_down(egui::Align::Min),
                |ui| self.kanban.show(ui, cx, &self.board.records, selected),
            ).inner;
            match selection {
                Some(board::Selection::Question) => {
                    self.selected = None;
                    self.page = Page::Assistant;
                    return;
                }
                Some(board::Selection::Task(id)) => {
                    self.select_task(id);
                    ui.ctx().request_repaint();
                    return;
                }
                None => {}
            }
        }
        let Some(id) = inspecting else { return };
        if !self.kanban.expanded {
            ui.separator();
        }
        ui.horizontal(|ui| {
            if kit::tool(ui, icons::X, tr!("Close details", "收起详情")).clicked() {
                self.kanban.collapsed = Some(id);
                self.kanban.expanded = false;
            }
            let (glyph, label) = if self.kanban.expanded {
                (icons::CARET_DOWN, tr!("Show board", "显示看板"))
            } else {
                (icons::CARET_UP, tr!("Expand details", "展开详情"))
            };
            if kit::tool(ui, glyph, label).clicked() {
                self.kanban.expanded = !self.kanban.expanded;
            }
            if let Ok(record) = self.board.find(id) {
                let caption = title(record);
                let text = kit::caption(ui, kit::emphasis(caption.as_ref(), 16.), ui.available_width(), 2);
                ui.add(egui::Label::new(text)).on_hover_text(caption.as_ref());
            }
        });
        ScrollArea::vertical()
            .id_salt(("board-detail", id))
            .auto_shrink([false, false])
            .show(ui, |ui| self.detail(ui, cx, id, false));
    }

    pub(super) fn detail(&mut self, ui: &mut Ui, cx: &mut Desk, id: TaskId, compact: bool) {
        let Ok(r) = self.board.find(id) else {
            return;
        };
        let disclosure =
            r.task.state == TaskState::AwaitingUser && r.task.stage == Stage::Disclosure;
        let waiting = r.awaiting_import();
        let status = if waiting {
            tr!("Handed off · Awaiting manual reply", "已交接 · 待手动回传").to_owned()
        } else {
            format!("{} · {}", state(r.task.state), stage(r.task.stage))
        };
        ui.add(egui::Label::new(kit::emphasis(status, 15.)).wrap());
        let summary = note(r);
        if !summary.trim().is_empty() {
            kit::muted(ui, &summary);
        }
        if !compact {
            egui::CollapsingHeader::new(tr!("Task history", "任务轨迹"))
                .id_salt(("task-history", id))
                .show(ui, |ui| {
                    for (i, step) in r.task.trace.iter().enumerate() {
                        ui.label(format!(
                            "{}. {} · {} · {}",
                            i + 1,
                            flow::goal_label(step.goal),
                            stage(step.stage),
                            state(step.state)
                        ));
                    }
                });
        }
        let show = |ui: &mut Ui| {
            for (i, round) in r.rounds.iter().enumerate() {
                ui.push_id((id, i), |ui| {
                    if i + 1 == r.rounds.len() {
                        show_round(ui, cx, round, compact);
                    } else {
                        ui.collapsing(flow::goal_label(round.goal), |ui| show_round(ui, cx, round, compact));
                    }
                });
            }
        };
        if compact {
            ScrollArea::vertical()
                .id_salt(("compact-turn", id))
                .max_height(260.0)
                .show(ui, show);
        } else {
            ui.scope(show);
        }
        let cmd = options(ui, cx, r, !self.busy());
        if disclosure {
            self.route_controls(ui, cx, id);
        } else if waiting {
            self.handoff_controls(ui, cx, id);
        }
        if let Some(cmd) = cmd
            && let Err(error) = self.respond(ui.ctx(), cx, id, cmd)
        {
            self.issue(cx, error);
        }
    }

    fn respond(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        id: TaskId,
        cmd: Command,
    ) -> Result<()> {
        match cmd {
            Command::Cancel => self.cancel(cx, id),
            Command::Reject => {
                self.update(cx, id, |r| r.step(Step::Reject, "已拒绝提案，未写入或运行"))?
            }
            Command::Finish => self.update(cx, id, |r| r.step(Step::Finish, "仅保留回答"))?,
            Command::Search(term) => {
                self.update(cx, id, |r| {
                    r.step(Step::Finish, "已用于筛选课题论文，未联网")
                })?;
                self.paper_view.filter_project(term);
                cx.emit(Intent::ProjectPapers);
            }
            Command::Resume => {
                self.update(cx, id, |r| {
                    r.step(Step::Resume, "已回到材料检查点，旧授权失效")
                })?;
                let r = self.board.find(id)?;
                if r.task.stage == Stage::Collect {
                    self.choices = Choices {
                        goal: r.task.goal,
                        query: r.query.clone(),
                        ..Default::default()
                    };
                    self.selected = Some(id);
                    self.model = None;
                    self.allow_run = false;
                    self.open(cx, Page::Assistant);
                }
            }
            Command::Continue | Command::NextRound => {
                let next = matches!(cmd, Command::NextRound);
                if next {
                    self.update(cx, id, |r| r.step(Step::Finish, "本轮已归档"))?;
                }
                let c = &self.board.find(id)?.last()?.context;
                self.choices = Choices {
                    goal: if next { Goal::Improve } else { Goal::Ask },
                    evidence: c
                        .items
                        .iter()
                        .filter(|i| i.origin != Origin::Page)
                        .map(|i| i.evidence.clone())
                        .collect(),
                    papers: cx
                        .papers
                        .iter()
                        .filter(|p| c.papers.iter().any(|(key, _)| key == &p.key))
                        .map(|p| p.id)
                        .collect(),
                    ..Default::default()
                };
                self.selected = None;
                self.model = None;
                self.allow_run = false;
                self.open(cx, Page::Assistant);
            }
            Command::ToDraft(kind, body, criterion) => {
                let draft = Draft::from_answer(cx, self.board.find(id)?, kind, &body, &criterion)?;
                self.offer_draft(cx, draft);
            }
            Command::Review => {
                let r = self.board.find(id)?.clone();
                let mut keys = std::collections::BTreeMap::new();
                for item in &r.last()?.context.items {
                    if let Source::Pdf { sha, .. } = &item.evidence.source
                        && let Some(p) = cx.papers.iter().find(|p| p.sha == Some(*sha))
                    {
                        keys.insert(*sha, p.key.clone());
                    }
                }
                self.job = Some(Job::local(ctx, cx, Some(id), move |io, _| {
                    Review::suggestion(&io, &r, &keys).map(Event::Review)
                }));
            }
            Command::Handoff => {
                let c = self.board.find(id)?.last()?.context.clone();
                self.job = Some(Job::local(ctx, cx, Some(id), move |io, _| {
                    io.verify(c.items.iter().map(|i| &i.evidence))?;
                    Ok(Event::LabReady)
                }));
            }
            Command::Analyse(e) => {
                self.choices = Choices {
                    goal: Goal::Analyse,
                    query: format!(
                        "依据核验过的日志分析本次结果，说明可比条件和下一步。研究问题：{}",
                        self.board.find(id)?.query
                    ),
                    evidence: vec![e],
                    ..Default::default()
                };
                self.collect(ctx, cx, Some(id))?;
            }
        }
        Ok(())
    }
}
