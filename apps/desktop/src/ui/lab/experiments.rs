//! Baseline and branch design, queued tasks, log navigation and guarded evidence capture.
mod design;
mod empty;
mod trace;

use super::{Jobs, Message, State};
use crate::{
    desk::{Desk, Intent},
    flow::{
        lab::{Form, Mode},
        tools::ToolTarget,
    },
    ui::{
        kit::{self, icons},
        shell::Section,
    },
};
use egui::{RichText, ScrollArea, Ui};
use egui_extras::{Column, TableBuilder};
use rd_core::{ExperimentId, FileRef, LineSpan, Result, RunId, Source, Stream, TaskId, tr, trf};
use rd_lab::{Comparison, Direction, LogPage, Run, RunStatus};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum View {
    #[default]
    History,
    Design,
    Detail,
    Compare,
}

#[derive(Default)]
pub(super) struct Experiments {
    view: View,
    selected: Option<RunId>,
    pub(super) form: Form,
    submitted_form: Option<Form>,
    measured_seeds: HashMap<ExperimentId, BTreeSet<u32>>,
    live: HashMap<RunId, String>,
    page: Option<LogPage>,
    focus: Option<LineSpan>,
    page_job: Option<TaskId>,
    line: u32,
    missing: Option<Source>,
    baseline: BTreeSet<RunId>,
    candidate: BTreeSet<RunId>,
    comparison: Option<Result<Comparison>>,
    compare_job: Option<TaskId>,
    question: String,
}

impl Experiments {
    // Only local observations from the original series count. A standalone
    // replay may reuse the experiment ID but must not fill a stopped series.
    pub(super) fn record_series(&mut self, run: &Run) {
        let seed = run.experiment.protocol.seed;
        if run.series_seeds.contains(&seed) && rd_lab::final_sample(run).is_ok() {
            self.measured_seeds
                .entry(run.experiment.id)
                .or_default()
                .insert(seed);
        }
    }

    pub(super) fn partial_series(&self, run: &Run) -> Option<usize> {
        if run.series_seeds.is_empty() || run.linked.is_some() {
            return None;
        }
        let measured = self.measured_seeds.get(&run.experiment.id);
        let done = run
            .series_seeds
            .iter()
            .filter(|&seed| measured.is_some_and(|set| set.contains(seed)))
            .count();
        (done < run.series_seeds.len()).then_some(done)
    }

    pub(super) fn choose(&mut self, id: RunId) {
        self.view = View::Detail;
        self.selected = Some(id);
        self.missing = None;
        self.page_job = None;
        self.page = None;
        self.focus = None;
        self.line = 1;
    }
    pub(super) fn switch_root(&mut self) {
        self.selected = None;
        self.page = None;
        self.focus = None;
        self.page_job = None;
        if self.view != View::Design || !matches!(self.form.mode, Mode::Baseline) {
            self.view = View::History;
            self.form = Form::default();
            self.submitted_form = None;
        }
    }
    pub(super) fn edit(&mut self, form: Form) {
        self.form = form;
        self.submitted_form = None;
        self.selected = None;
        self.view = View::Design;
    }

    pub(super) fn submitted(&mut self) {
        if self.view == View::Design {
            self.submitted_form = Some(self.form.clone());
        }
    }

    pub(super) fn dirty(&self) -> bool {
        self.submitted_form
            .as_ref()
            .map_or_else(|| self.form != Form::default(), |saved| &self.form != saved)
    }

    pub(super) fn following(&self, id: RunId) -> bool {
        self.selected == Some(id) && self.view == View::Detail
    }
    pub(super) fn failed(&mut self, task: TaskId) {
        if self.page_job == Some(task) {
            self.page_job = None;
        }
        if self.compare_job == Some(task) {
            self.compare_job = None;
        }
    }
    fn row_source(&self) -> Option<Source> {
        let page = self.page.as_ref()?;
        Some(Source::Run {
            id: self.selected?,
            stream: page.stream.clone(),
            sha: page.sha,
            lines: self.focus?,
        })
    }
}

fn label(state: RunStatus) -> &'static str {
    match state {
        RunStatus::Queued => tr!("Queued", "等待"),
        RunStatus::Running => tr!("Running", "运行中"),
        RunStatus::Succeeded => tr!("Succeeded", "成功"),
        RunStatus::Failed => tr!("Failed", "失败"),
        RunStatus::Cancelled => tr!("Cancelled", "已取消"),
        RunStatus::TimedOut => tr!("Timed out", "超时"),
        RunStatus::Interrupted => tr!("Interrupted", "中断"),
    }
}

fn status(ui: &mut Ui, run: &Run) {
    let text = if run.linked.is_some() {
        tr!("Linked", "已关联")
    } else {
        label(run.status)
    };
    let color = match run.status {
        _ if run.linked.is_some() => ui.visuals().text_color(),
        RunStatus::Failed | RunStatus::TimedOut | RunStatus::Interrupted => {
            ui.visuals().warn_fg_color
        }
        RunStatus::Running => ui.visuals().hyperlink_color,
        RunStatus::Cancelled | RunStatus::Queued => ui.visuals().weak_text_color(),
        RunStatus::Succeeded => ui.visuals().text_color(),
    };
    ui.label(RichText::new(text).color(color));
}

fn active(run: &Run) -> bool {
    matches!(run.status, RunStatus::Queued | RunStatus::Running)
}
fn short(id: RunId) -> String {
    id.to_string()[..8].to_owned()
}
fn value_text(run: &Run) -> String {
    if run.status != RunStatus::Succeeded {
        return "—".into();
    }
    match run.observations.as_slice() {
        [] => tr!("Missing", "缺失").into(),
        [point] => point.value.map_or_else(
            || tr!("Missing", "缺失").into(),
            |v| format!("{v} {}", point.unit),
        ),
        rows => trf!("{} rows · Details", "{} 行 · 查看明细", rows.len()),
    }
}
fn stream_name(stream: &Stream) -> String {
    match stream {
        Stream::Stdout => tr!("Standard output", "标准输出").into(),
        Stream::Stderr => tr!("Standard error", "标准错误").into(),
        Stream::Artifact(path) => path.to_string(),
    }
}

pub(super) fn manifest(ui: &mut Ui, run: &Run) {
    let exp = &run.experiment;
    let spec = &exp.protocol;
    let manifest = &exp.source_manifest;
    if let Some(origin) = &run.paper_origin {
        ui.label(trf!("Paper baseline · {}", "基线论文 · {}", origin.paper));
        if !origin.repository.is_empty() {
            ui.label(&origin.repository);
        }
        if !origin.revision.is_empty() {
            ui.label(trf!(
                "Pinned revision: {}",
                "基线固定版本：{}",
                origin.revision
            ));
        }
        if let Some(pdf) = origin.pdf {
            ui.label(format!("PDF · {pdf}"));
        }
    }
    ui.label(trf!(
        "Protocol: {}  ·  Seed {}",
        "协议：{}  ·  随机种子 {}",
        spec.name,
        spec.seed
    ));
    ui.label(trf!(
        "Data: {}  ·  Constraints: {}",
        "数据：{}  ·  约束：{}",
        spec.data_scope,
        spec.constraints
    ));
    ui.label(trf!(
        "Primary metric: {} [{}] · {}",
        "主指标：{} [{}] · {}",
        spec.metric.column,
        spec.metric.unit,
        if spec.metric.direction == Direction::Higher {
            tr!("Higher is better", "越大越好")
        } else {
            tr!("Lower is better", "越小越好")
        }
    ));
    if let Some(step) = &spec.metric.step {
        ui.label(trf!("Step column: {step}", "步号列：{step}"));
    }
    for (k, v) in &spec.metric.filters {
        ui.label(trf!("Filter: {k}={v}", "筛选：{k}={v}"));
    }
    if let Some(path) = &spec.evaluator {
        ui.label(trf!("Evaluation script: {path}", "评价脚本：{path}"));
    }
    if let Some(path) = &spec.variable {
        ui.label(trf!("Single variable: {path}", "唯一自变量：{path}"));
    }
    if let Some(head) = &manifest.git_head {
        ui.label(trf!("Git HEAD: {head}", "Git HEAD：{head}"));
    }
    let bytes: u64 = manifest.files.iter().map(|f| f.bytes).sum();
    ui.collapsing(
        trf!(
            "Source, configuration and lockfiles · {} files · {bytes} bytes",
            "源码 / 配置 / 锁文件 · {} 个 · {bytes} 字节",
            manifest.files.len()
        ),
        |ui| {
            for file in &manifest.files {
                ui.monospace(trf!(
                    "{} · {} bytes\n{}",
                    "{} · {} 字节\n{}",
                    file.path,
                    file.bytes,
                    file.sha
                ));
            }
        },
    );
    ui.collapsing(
        trf!(
            "Excluded from snapshot · {}",
            "未纳入快照 · {} 项",
            manifest.excluded.len()
        ),
        |ui| {
            for path in &manifest.excluded {
                ui.label(path.display().to_string());
            }
        },
    );
    if manifest.inputs.is_empty() {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            tr!("External inputs not declared. Comparison and reruns under the same conditions are unavailable.", "外部输入未声明，不作原条件重跑或同口径比较。"),
        );
    } else {
        for input in &manifest.inputs {
            ui.collapsing(
                trf!(
                    "Input · {} · {} files",
                    "输入 · {} · {} 个文件",
                    input.path.display(),
                    input.files.len()
                ),
                |ui| {
                    for f in &input.files {
                        ui.monospace(trf!(
                            "{}  ·  {} bytes\n{}",
                            "{}  ·  {} 字节\n{}",
                            f.path,
                            f.bytes,
                            f.sha
                        ));
                    }
                },
            );
        }
    }
    for (i, sha) in run.tools.iter().enumerate() {
        ui.label(trf!("Build tool {}: {sha}", "构建工具 {}：{sha}", i + 1));
    }
    if let Some(sha) = run.executable_sha {
        ui.label(trf!("Executable digest: {sha}", "程序摘要：{sha}"));
    } else if !spec.build.is_empty() {
        ui.weak(tr!("This build produces the final executable. Its digest will be checked and recorded before launch.", "最终程序由本次构建生成，在启动前核对并记录摘要。"));
    }
}

impl super::Panel {
    pub(crate) fn paper_runs(
        &mut self,
        ui: &mut egui::Ui,
        cx: &mut crate::desk::Desk,
        paper: rd_core::PaperId,
    ) {
        if !cx
            .papers
            .iter()
            .any(|p| p.id == paper && p.projects.contains(&cx.project_id))
        {
            return;
        }
        // Loaded history is newest first. Active project rows retain their place on completion.
        let mut next = None;
        for (i, run) in self
            .state
            .runs
            .iter()
            .filter(|run| {
                run.experiment.project_id == cx.project_id
                    && run
                        .paper_origin
                        .as_ref()
                        .is_some_and(|origin| origin.paper == paper)
            })
            .take(4)
            .enumerate()
        {
            if i == 0 {
                ui.separator();
                kit::section(ui, tr!("Runs in this project", "本课题运行记录"));
            }
            let spec = &run.experiment.protocol;
            let status = label(run.status);
            let desc = format!("{status} · {}", run.experiment.hypothesis);
            let row = ui
                .push_id(run.id, |ui| {
                    kit::nav_row(ui, false, icons::CLOCK_COUNTER_CLOCKWISE, &desc, None)
                })
                .inner;
            if row.on_hover_text(&desc).clicked() {
                next = Some(Arc::clone(run));
            }
            let head = run
                .experiment
                .source_manifest
                .git_head
                .as_deref()
                .unwrap_or("—");
            kit::muted(
                ui,
                &trf!(
                    "{}: {} · Seed {} · {:.8}",
                    "{}：{} · 随机种子 {} · {:.8}",
                    spec.metric.column,
                    value_text(run),
                    spec.seed,
                    head
                ),
            );
        }
        if let Some(run) = next {
            if self.state.busy() {
                cx.status(tr!(
                    "Finish the pending action first.",
                    "请先完成待处理的操作。"
                ));
                return;
            }
            self.state.open_run(&self.jobs, cx, run);
            cx.emit(Intent::Navigate(Section::Experiments));
        }
    }
}

impl State {
    pub(super) fn experiment_event(
        &mut self,
        jobs: &Jobs,
        cx: &mut Desk,
        task: TaskId,
        message: Message,
    ) {
        match message {
            Message::Field(root, field, value) if self.active == Some(root) => {
                self.experiments.form.assign(field, value)
            }
            Message::Running(id) => {
                if let Some(run) = self.runs.iter_mut().find(|run| run.id == id) {
                    Arc::make_mut(run).status = RunStatus::Running;
                }
                cx.status(trf!("Running · {}", "运行中 · {}", short(id)));
            }
            Message::Live(id, chunk) => {
                let log = self.experiments.live.entry(id).or_default();
                log.push_str(&chunk);
                if log.len() > 64 * 1024 {
                    let cut = log.ceil_char_boundary(log.len() - 48 * 1024);
                    log.drain(..cut);
                }
            }
            Message::Finished(run) => {
                self.experiments.live.remove(&run.id);
                self.experiments.record_series(&run);
                if let Some(slot) = self.runs.iter_mut().find(|r| r.id == run.id) {
                    *slot = run.clone();
                } else {
                    self.runs.insert(0, run.clone());
                }
                cx.status(format!(
                    "{} · {}  {}",
                    short(run.id),
                    label(run.status),
                    run.detail
                ));
                if self.experiments.selected == Some(run.id)
                    && self.experiments.view == View::Detail
                {
                    self.open_run(jobs, cx, run);
                }
            }
            Message::Imported(run, source) => {
                self.runs.retain(|r| r.id != run.id);
                self.runs.insert(0, run.clone());
                if let Some(source) = source {
                    self.jump(jobs, cx, source);
                } else {
                    self.open_run(jobs, cx, run);
                }
                cx.status(tr!(
                    "Verified run ID and log digests. Linked history only; no commands ran.",
                    "已核对运行 ID 和日志摘要，仅关联历史，未执行命令"
                ));
            }
            Message::Page(id, page, focus)
                if self.experiments.selected == Some(id)
                    && self.experiments.page_job == Some(task) =>
            {
                self.experiments.page_job = None;
                self.experiments.line = focus.map_or(page.first, |l| l.start);
                self.experiments.page = Some(page);
                self.experiments.focus = focus;
            }
            Message::Verified(mut evidence) => {
                if let Some(known) = cx.evidence.iter().find(|e| e.source == evidence.source) {
                    evidence.id = known.id;
                }
                cx.remember(evidence);
            }
            Message::Compared(result) if self.experiments.compare_job == Some(task) => {
                self.experiments.comparison = Some(result);
                self.experiments.compare_job = None;
            }
            _ => (),
        }
    }

    fn page(
        &mut self,
        jobs: &Jobs,
        cx: &Desk,
        run: Arc<Run>,
        stream: Stream,
        first: u32,
        focus: Option<LineSpan>,
    ) {
        self.experiments.page = None;
        self.experiments.focus = None;
        self.experiments.page_job =
            Some(jobs.submit(cx, move |work| work.page(run, stream, first, focus, None)));
    }

    pub(super) fn jump(&mut self, jobs: &Jobs, cx: &mut Desk, source: Source) {
        let Source::Run {
            id,
            ref stream,
            sha,
            lines,
        } = source
        else {
            return;
        };
        let Some(run) = self.run(id) else {
            self.experiments.missing = Some(source);
            self.experiments.view = View::History;
            cx.status(tr!(
                "Original run not linked. Select its run folder.",
                "原运行尚未关联，请选择对应的运行目录"
            ));
            return;
        };
        if run.linked.is_none() {
            self.activate(run.experiment.root_id, jobs, cx);
        }
        self.experiments.choose(id);
        let stream = stream.clone();
        self.experiments.page_job = Some(jobs.submit(cx, move |w| {
            w.page(
                run,
                stream,
                lines.start.saturating_sub(4),
                Some(lines),
                Some(sha),
            )
        }));
    }

    pub(super) fn open_run(&mut self, jobs: &Jobs, cx: &mut Desk, run: Arc<Run>) {
        if run.linked.is_none() && self.binding().is_none_or(|r| r.restored != Some(run.id)) {
            self.activate(run.experiment.root_id, jobs, cx);
        }
        self.experiments.choose(run.id);
        if run.stdout.is_some() {
            let stream = if run.status == RunStatus::Failed {
                Stream::Stderr
            } else {
                Stream::Stdout
            };
            self.page(jobs, cx, run, stream, 1, None);
        }
    }

    fn selected_run(&self) -> Option<Arc<Run>> {
        self.experiments.selected.and_then(|id| self.run(id))
    }

    pub(super) fn experiment_tree(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        ui.horizontal_wrapped(|ui| {
            kit::section(ui, tr!("Experiment tree", "实验树"));
            if kit::tool(ui, icons::PLUS, tr!("New baseline", "新建基线")).clicked() {
                self.experiments.edit(Form::default());
            }
        });
        let mut children: BTreeMap<Option<ExperimentId>, Vec<&Arc<Run>>> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut selected = None;
        for run in self
            .runs
            .iter()
            .filter(|r| r.linked.is_none() && Some(r.experiment.root_id) == self.active)
        {
            if self.experiments.selected == Some(run.id) {
                selected = Some(run.experiment.id);
            }
            if seen.insert(run.experiment.id) {
                children
                    .entry(run.experiment.parent_id)
                    .or_default()
                    .push(run);
            }
        }
        let mut clicked = None;
        let mut stack: Vec<_> = children
            .iter()
            .filter(|(id, _)| id.is_none_or(|p| !seen.contains(&p)))
            .flat_map(|(_, runs)| runs.iter().rev().map(|&r| (0usize, r)))
            .collect();
        while let Some((level, run)) = stack.pop() {
            ui.horizontal(|ui| {
                ui.add_space((level.min(5) * 10) as f32);
                let (glyph, kind) = if run.experiment.parent_id.is_some() {
                    (icons::GIT_BRANCH, tr!("Child experiment", "子实验"))
                } else {
                    (icons::FLASK, tr!("Baseline", "基线"))
                };
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                    let active = selected == Some(run.experiment.id);
                    if kit::nav_row(ui, active, glyph, &run.experiment.hypothesis, None)
                        .on_hover_ui(|ui| {
                            ui.label(&run.experiment.hypothesis);
                            ui.label(format!(
                                "{kind} · {} · {}",
                                label(run.status),
                                short(run.id)
                            ));
                            ui.label(format!(
                                "{} · {}",
                                run.experiment.protocol.metric.column,
                                value_text(run)
                            ));
                        })
                        .clicked()
                    {
                        clicked = Some(run.clone());
                    }
                });
            });
            if let Some(list) = children.get(&Some(run.experiment.id)) {
                stack.extend(list.iter().rev().map(|&r| (level + 1, r)));
            }
        }
        if let Some(run) = clicked {
            self.open_run(jobs, cx, run);
        }
        if seen.is_empty() {
            kit::muted(ui, tr!("No approved experiments yet", "还没有已批准的实验"));
        }
        if let Some(run_id) = self.binding().and_then(|b| b.restored)
            && kit::action(
                ui,
                icons::CLOCK_COUNTER_CLOCKWISE,
                tr!("Check restore source", "核对恢复来源"),
            )
            .clicked()
            && let Some(run) = self.run(run_id)
        {
            self.open_run(jobs, cx, run);
        }
    }

    pub(super) fn experiments_body(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        if self.runs.is_empty()
            && self.experiments.view == View::History
            && self.experiments.missing.is_none()
        {
            let pins = crate::ui::baseline::pins(ui, cx);
            if let Some(action) = empty::dashboard(ui, cx, &pins) {
                match action {
                    empty::Action::New => self.experiments.edit(Form::default()),
                    empty::Action::LinkRun => self.request(jobs, cx, |work| work.import(None)),
                    empty::Action::Papers => cx.emit(Intent::ProjectPapers),
                    empty::Action::Git => cx.emit(Intent::ImportGit(None)),
                    empty::Action::Code => cx.emit(Intent::Navigate(Section::Code)),
                    empty::Action::Reproduce(id) => cx.emit(Intent::ReproducePaper(id)),
                }
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (view, glyph, title) in [
                (
                    View::History,
                    icons::CLOCK_COUNTER_CLOCKWISE,
                    tr!("Runs", "运行历史"),
                ),
                (
                    View::Design,
                    icons::SLIDERS_HORIZONTAL,
                    tr!("Setup", "配置实验"),
                ),
                (
                    View::Detail,
                    icons::TERMINAL,
                    tr!("Logs & metrics", "日志与指标"),
                ),
                (View::Compare, icons::CHART_BAR, tr!("Compare", "对照分析")),
            ] {
                if (view == View::Detail && self.experiments.selected.is_none())
                    || (view == View::Compare && self.runs.is_empty())
                {
                    continue;
                }
                if kit::choice(ui, self.experiments.view == view, glyph, title).clicked() {
                    self.experiments.view = view;
                }
            }
            if kit::action(ui, icons::LINK, tr!("Link run…", "关联历史运行…")).clicked() {
                self.request(jobs, cx, |work| work.import(None));
            }
        });
        if let Some(Source::Run { id, .. }) = &self.experiments.missing {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                trf!("Run {id} is not linked. Choose the folder containing the original manifest and logs.", "待关联：运行 {id}。请指定原清单和原始日志所在目录。"),
            );
            if kit::action(
                ui,
                icons::FOLDER_OPEN,
                tr!("Choose original run folder…", "为此出处选择原运行目录…"),
            )
            .clicked()
            {
                let source = self.experiments.missing.clone();
                self.request(jobs, cx, move |work| work.import(source));
            }
        }
        ui.separator();
        match self.experiments.view {
            View::History | View::Compare => self.history(ui, jobs, cx),
            View::Design => self.design(ui, jobs, cx),
            View::Detail => {
                if let Some(run) = self.selected_run() {
                    self.details(ui, jobs, cx, run);
                }
            }
        }
    }

    fn design(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        let Some(root) = self.binding().cloned() else {
            ScrollArea::vertical()
                .id_salt("unbound-protocol")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.experiments.form.draft.is_some() {
                        design::detached(ui, &mut self.experiments.form);
                        ui.separator();
                        ui.weak(tr!(
                            "Link a code folder when you want to preview or run this experiment.",
                            "需要预览快照或运行时，再挂接工程。"
                        ));
                    }
                    self.project_controls(ui, jobs, cx);
                });
            return;
        };
        let parents: Vec<_> = self
            .runs
            .iter()
            .filter(|r| r.experiment.root_id == root.id && r.linked.is_none() && !active(r))
            .cloned()
            .collect();
        let title = match &self.experiments.form.mode {
            Mode::Baseline => tr!("New baseline", "新建基线"),
            Mode::Branch(_) => tr!(
                "Child experiment · Inherits parent protocol",
                "子实验 · 继承父协议"
            ),
            Mode::Repair(_) => tr!(
                "Repair failed experiment · Original run retained",
                "修复失败节点 · 原运行保留"
            ),
        };
        ui.horizontal_wrapped(|ui| {
            let preview = ui
                .add_enabled_ui(self.trials.is_none(), |ui| {
                    kit::primary(
                        ui,
                        icons::EYE,
                        tr!("Preview snapshot & run", "预览快照与运行"),
                    )
                })
                .inner;
            if preview.clicked() {
                let form = self.experiments.form.clone();
                let root = root.clone();
                self.request(jobs, cx, move |work| work.preview(root, form));
            }
            ui.label(kit::emphasis(title, 16.));
        });
        if !self.draft_files.is_empty() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Unsaved drafts are excluded. The snapshot and run use only files on disk.",
                    "有未保存草稿，本次快照与运行只读取磁盘内容。"
                ),
            );
        }
        let picker = ScrollArea::vertical()
            .id_salt("protocol")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let folder = ui
                    .add(
                        egui::Label::new(RichText::new(root.title()).weak())
                            .wrap()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(root.path.display().to_string());
                super::folder_menu(&folder, cx, root.id, None);
                if let Some(base) = &self.experiments.form.baseline {
                    kit::section(ui, tr!("Paper baseline", "基线论文"));
                    if let Some(p) = cx.papers.iter().find(|p| p.id == base.paper) {
                        ui.label(kit::emphasis(&p.title, 14.));
                    }
                    ui.add(egui::Label::new(&base.implementation.repo).wrap());
                    if !base.implementation.revision.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&base.implementation.revision).monospace(),
                            )
                            .wrap(),
                        );
                    }
                }
                ui.add_space(6.);
                ui.spacing_mut().item_spacing.y = 7.;
                design::fields(ui, &mut self.experiments.form, &parents)
            })
            .inner;
        if let Some(field) = picker {
            self.request(jobs, cx, move |work| work.field(root, field));
        }
    }

    fn history(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        let comparing = self.experiments.view == View::Compare;
        if comparing {
            kit::muted(
                ui,
                tr!(
                    "Select two groups using the same protocol, one run per seed in each. Differences appear after log verification.",
                    "选择同协议的两组运行，每个 seed 各一条。核对原始日志后显示差值。"
                ),
            );
            ui.horizontal_wrapped(|ui| {
                if kit::primary(
                    ui,
                    icons::CHART_BAR,
                    tr!("Verify and compare", "核对并比较"),
                )
                .clicked()
                {
                    let a = self
                        .experiments
                        .baseline
                        .iter()
                        .filter_map(|id| self.run(*id))
                        .collect();
                    let b = self
                        .experiments
                        .candidate
                        .iter()
                        .filter_map(|id| self.run(*id))
                        .collect();
                    self.experiments.compare_job = Some(jobs.submit(cx, move |w| w.compare(a, b)));
                    self.experiments.comparison = None;
                }
                if self.experiments.compare_job.is_some() {
                    ui.spinner();
                }
                if kit::action(ui, icons::X, tr!("Clear selection", "清除选择")).clicked() {
                    self.experiments.baseline.clear();
                    self.experiments.candidate.clear();
                    self.experiments.comparison = None;
                    self.experiments.compare_job = None;
                }
            });
            if let Some(result) = &self.experiments.comparison {
                match result {
                    Ok(result) => {
                        for (name, arm) in [
                            (tr!("Baseline", "基线"), result.baseline),
                            (tr!("Candidate", "子项"), result.candidate),
                        ] {
                            let sd = arm
                                .sample_stddev
                                .map(|value| {
                                    trf!(" · Sample SD {value:.6}", " · 样本标准差 {value:.6}")
                                })
                                .unwrap_or_default();
                            ui.label(trf!(
                                "{name} · n={} · Mean {:.6}{sd}",
                                "{name} · n={} · 均值 {:.6}{sd}",
                                arm.samples,
                                arm.mean
                            ));
                        }
                        let unit = self
                            .experiments
                            .baseline
                            .first()
                            .and_then(|id| self.run(*id))
                            .map(|r| r.experiment.protocol.metric.unit.clone())
                            .unwrap_or_default();
                        ui.strong(trf!(
                            "Difference (candidate − baseline)  {:+.6} {unit}",
                            "绝对差（子项 − 基线）  {:+.6} {unit}",
                            result.delta
                        ));
                    }
                    Err(e) => {
                        ui.colored_label(ui.visuals().warn_fg_color, e.to_string());
                    }
                }
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                if kit::primary(ui, icons::PLUS, tr!("New baseline", "新建基线")).clicked() {
                    self.experiments.edit(Form::default());
                }
                if kit::action(ui, icons::FOLDER_OPEN, tr!("Open Code", "打开工程")).clicked() {
                    cx.emit(Intent::Navigate(Section::Code));
                }
            });
        }
        if self.runs.is_empty() {
            kit::muted(
                ui,
                tr!(
                    "No runs yet. Create a baseline or link an existing run folder.",
                    "还没有运行记录。建立基线，或关联已有运行目录。"
                ),
            );
            return;
        }
        let mut open = None;
        let mut stop_series = false;
        let width = ui.available_width();
        ScrollArea::horizontal()
            .id_salt("run-history")
            .show(ui, |ui| {
                let arm_width = if comparing {
                    [tr!("Baseline", "基线"), tr!("Candidate", "子项")]
                        .into_iter()
                        .map(|name| kit::text_width(ui, RichText::new(name).strong()) + 8.)
                        .fold(0., f32::max)
                } else {
                    0.
                };
                ui.set_min_width(width.max(if comparing {
                    550. + 2. * arm_width
                } else {
                    500.
                }));
                let height = ui.spacing().interact_size.y.max(33.);
                let mut table = TableBuilder::new(ui)
                    .id_salt(("run-rows", comparing))
                    .striped(false)
                    .min_scrolled_height(0.)
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
                if comparing {
                    table = table.columns(Column::exact(arm_width), 2);
                }
                table = table
                    .column(Column::auto())
                    .column(Column::remainder().at_least(105.).clip(true))
                    .column(Column::auto());
                table = table.column(
                    Column::initial(64.)
                        .at_least(36.)
                        .clip(true)
                        .resizable(true),
                );
                table
                    .column(
                        Column::initial(78.)
                            .at_least(52.)
                            .clip(true)
                            .resizable(true),
                    )
                    .column(Column::auto())
                    .column(Column::exact(30.))
                    .header(height, |mut header| {
                        if comparing {
                            header.col(|ui| {
                                ui.strong(tr!("Baseline", "基线"));
                            });
                            header.col(|ui| {
                                ui.strong(tr!("Candidate", "子项"));
                            });
                        }
                        for title in [
                            tr!("Run", "运行"),
                            tr!("Experiment", "实验"),
                            tr!("Status", "状态"),
                        ] {
                            header.col(|ui| {
                                ui.strong(title);
                            });
                        }
                        header.col(|ui| {
                            ui.strong(tr!("Seed", "种子"));
                        });
                        for title in [tr!("Metric", "主指标"), tr!("Value", "观测值")] {
                            header.col(|ui| {
                                ui.strong(title);
                            });
                        }
                        header.col(|_| {});
                    })
                    .body(|body| {
                        body.rows(height, self.runs.len(), |mut row| {
                            let run = &self.runs[row.index()];
                            let id = run.id;
                            row.set_selected(self.experiments.selected == Some(id));
                            if comparing {
                                let mut a = self.experiments.baseline.contains(&id);
                                let mut b = self.experiments.candidate.contains(&id);
                                let mut changed_a = false;
                                let mut changed_b = false;
                                row.col(|ui| {
                                    changed_a = ui
                                        .checkbox(&mut a, "")
                                        .accessible_name(tr!("Baseline", "基线"))
                                        .changed();
                                });
                                row.col(|ui| {
                                    changed_b = ui
                                        .checkbox(&mut b, "")
                                        .accessible_name(tr!("Candidate", "子项"))
                                        .changed();
                                });
                                if changed_a || changed_b {
                                    self.experiments.baseline.remove(&id);
                                    self.experiments.candidate.remove(&id);
                                    if changed_a && a {
                                        self.experiments.baseline.insert(id);
                                    }
                                    if changed_b && b {
                                        self.experiments.candidate.insert(id);
                                    }
                                    self.experiments.comparison = None;
                                    self.experiments.compare_job = None;
                                }
                            }
                            row.col(|ui| {
                                if ui
                                    .link(short(id))
                                    .on_hover_ui(|ui| {
                                        ui.monospace(id.to_string());
                                        ui.label(trf!(
                                            "Seed {}",
                                            "随机种子 {}",
                                            run.experiment.protocol.seed
                                        ));
                                    })
                                    .clicked()
                                {
                                    open = Some(run.clone());
                                }
                            });
                            row.col(|ui| {
                                let title = run.experiment.hypothesis.as_str();
                                if ui
                                    .add(egui::Button::selectable(false, title).truncate())
                                    .on_hover_text(title)
                                    .clicked()
                                {
                                    open = Some(run.clone());
                                }
                            });
                            row.col(|ui| {
                                status(ui, run);
                                if let Some(done) = self.experiments.partial_series(run) {
                                    let total = run.series_seeds.len();
                                    ui.colored_label(
                                        ui.visuals().warn_fg_color,
                                        trf!(
                                            "Incomplete series {done}/{total}",
                                            "批次未完成 {done}/{total}"
                                        ),
                                    )
                                    .on_hover_text(trf!(
                                        "Planned seeds: {:?} · Only valid measurements count.",
                                        "计划种子：{:?} · 只计有效测量。",
                                        run.series_seeds
                                    ));
                                }
                            });
                            row.col(|ui| {
                                let seed = run.experiment.protocol.seed.to_string();
                                ui.add(
                                    egui::Label::new(RichText::new(&seed).monospace()).truncate(),
                                )
                                .on_hover_text(seed);
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(&run.experiment.protocol.metric.column)
                                        .truncate(),
                                );
                            });
                            row.col(|ui| {
                                if ui.link(value_text(run)).clicked() {
                                    if let [observation] = run.observations.as_slice() {
                                        cx.open_source(observation.source.clone());
                                    } else {
                                        open = Some(run.clone());
                                    }
                                }
                            });
                            row.col(|ui| {
                                if active(run)
                                    && kit::tool(ui, icons::STOP, tr!("Stop", "停止")).clicked()
                                {
                                    if self.trials.as_ref().and_then(|t| t.current()) == Some(id) {
                                        stop_series = true;
                                    } else {
                                        jobs.cancel(id);
                                    }
                                }
                            });
                        });
                    });
            });
        if stop_series {
            self.stop_trials(cx);
        }
        if let Some(run) = open {
            self.open_run(jobs, cx, run);
        }
    }

    fn run_actions(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk, run: &Arc<Run>) {
        if active(run) {
            if kit::action(ui, icons::STOP, tr!("Stop run", "停止本次运行")).clicked() {
                if self.trials.as_ref().and_then(|t| t.current()) == Some(run.id) {
                    self.stop_trials(cx);
                } else {
                    jobs.cancel(run.id);
                }
                cx.status(tr!(
                    "Requested stop for the entire process tree",
                    "已请求停止作业树"
                ));
            }
            return;
        }
        if run.linked.is_some() {
            kit::muted(
                ui,
                tr!(
                    "Linked history is read-only. Logs verified. Programs in the original manifest will not run.",
                    "外部历史只读。已校验日志，不运行原清单中的程序。"
                ),
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if kit::primary(
                ui,
                icons::GIT_BRANCH,
                tr!("Create child experiment", "创建子实验"),
            )
            .clicked()
            {
                self.activate(run.experiment.root_id, jobs, cx);
                self.experiments.edit(Form::inherit(run.clone(), false));
            }
            if run.status == RunStatus::Succeeded {
                if kit::action(
                    ui,
                    icons::ARROW_CLOCKWISE,
                    tr!("Rerun with same conditions…", "原条件重跑…"),
                )
                .clicked()
                    && let Some(binding) = self.binding().cloned()
                {
                    let previous = run.clone();
                    self.request(jobs, cx, move |w| w.replay(binding, previous));
                }
            } else if kit::action(ui, icons::WRENCH, tr!("Repair and retry", "修复并再试"))
                .clicked()
            {
                self.activate(run.experiment.root_id, jobs, cx);
                self.experiments.edit(Form::inherit(run.clone(), true));
            }
            if kit::action(
                ui,
                icons::FOLDER_PLUS,
                tr!("Restore to empty folder…", "恢复到空目录…"),
            )
            .clicked()
            {
                let run = run.clone();
                self.request(jobs, cx, move |w| w.restore(run));
            }
            let experiment = &run.experiment;
            if experiment.project_id == cx.project_id
                && cx
                    .project_roots
                    .iter()
                    .any(|(root, _)| *root == experiment.root_id)
                && let Some(path) = &experiment.protocol.evaluator
                && let Some(original) = experiment
                    .source_manifest
                    .files
                    .iter()
                    .find(|f| &f.path == path)
                && kit::action(
                    ui,
                    icons::ARROW_SQUARE_OUT,
                    tr!("Evaluation script · Open with…", "评价脚本 · 打开方式…"),
                )
                .on_hover_text(path.to_string())
                .clicked()
            {
                cx.emit(Intent::Handoff {
                    target: ToolTarget::CodeLocation {
                        file: FileRef {
                            root: experiment.root_id,
                            path: path.clone(),
                        },
                        lines: LineSpan { start: 1, end: 1 },
                        sha: original.sha,
                    },
                    scope: cx.scope(),
                });
            }
        });
    }

    fn details(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk, run: Arc<Run>) {
        let height = ui.available_height().max(0.);
        ScrollArea::vertical()
            .id_salt(("run-detail", run.id))
            .auto_shrink([false, false])
            .show(ui, |ui| self.run_content(ui, jobs, cx, run, height));
    }

    fn run_content(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk, run: Arc<Run>, height: f32) {
        ui.add(egui::Label::new(kit::emphasis(&run.experiment.hypothesis, 17.)).wrap());
        ui.horizontal_wrapped(|ui| {
            ui.monospace(short(run.id));
            ui.label(label(run.status));
            kit::muted(
                ui,
                &trf!("Seed {}", "随机种子 {}", run.experiment.protocol.seed),
            );
        });
        if let Some(done) = self.experiments.partial_series(&run) {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                trf!(
                    "Incomplete series · {done}/{} valid measurements · Planned seeds: {:?}",
                    "批次未完成 · 有效测量 {done}/{} · 计划种子：{:?}",
                    run.series_seeds.len(),
                    run.series_seeds
                ),
            );
        }
        self.run_actions(ui, jobs, cx, &run);
        if !run.detail.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, &run.detail);
        }
        for change in &run.drift {
            ui.colored_label(ui.visuals().warn_fg_color, change);
        }
        if active(&run) {
            kit::muted(
                ui,
                tr!(
                    "Live output · Showing the latest lines only. Both original streams are saved in the run folder.",
                    "实时输出 · 仅显示末段，原始双流写入运行目录"
                ),
            );
            ScrollArea::vertical()
                .id_salt(("live", run.id))
                .max_height(ui.available_height().max(100.))
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if let Some(text) = self.experiments.live.get(&run.id) {
                        ui.monospace(text);
                    }
                });
            return;
        }
        if !run.observations.is_empty() {
            ScrollArea::vertical()
                .id_salt("metric-rows")
                .max_height((height * 0.25).max(100.))
                .show(ui, |ui| {
                    plot(ui, &run);
                    for observation in &run.observations {
                        let Source::Run { lines, .. } = &observation.source else {
                            continue;
                        };
                        let value = observation
                            .value
                            .map_or_else(|| tr!("Missing", "缺失").to_owned(), |v| v.to_string());
                        let step = observation
                            .step
                            .map(|s| trf!("Step {s}  ·  ", "步号 {s}  ·  "))
                            .unwrap_or_default();
                        if ui
                            .link(trf!(
                                "{step}{}  {value} {}  ·  Source line {}",
                                "{step}{}  {value} {}  ·  原始第 {} 行",
                                run.experiment.protocol.metric.column,
                                observation.unit,
                                lines.start
                            ))
                            .clicked()
                        {
                            cx.open_source(observation.source.clone());
                        }
                    }
                });
        } else if run.status == RunStatus::Succeeded {
            ui.weak(tr!(
                "No primary metric extracted. Automatic comparison is unavailable.",
                "未提取到主指标，不能用于自动比较。"
            ));
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for stream in [Stream::Stdout, Stream::Stderr]
                .into_iter()
                .chain(run.artifacts.keys().cloned().map(Stream::Artifact))
            {
                let selected = self
                    .experiments
                    .page
                    .as_ref()
                    .is_some_and(|p| p.stream == stream);
                let glyph = match &stream {
                    Stream::Stdout => icons::TERMINAL,
                    Stream::Stderr => icons::WARNING_CIRCLE,
                    Stream::Artifact(_) => icons::FILE_TEXT,
                };
                if run.digest(&stream).is_some()
                    && kit::choice(ui, selected, glyph, &stream_name(&stream)).clicked()
                {
                    self.page(jobs, cx, run.clone(), stream, 1, None);
                }
            }
        });
        if self.experiments.page_job.is_some() {
            ui.spinner();
            return;
        }
        if let Some(page) = &self.experiments.page {
            let mut next = None;
            let stream = page.stream.clone();
            ui.horizontal_wrapped(|ui| {
                if page.first > 1
                    && kit::tool(ui, icons::CARET_LEFT, tr!("Previous page", "上一页")).clicked()
                {
                    next = Some(page.first.saturating_sub(200).max(1));
                }
                if page.more
                    && kit::tool(ui, icons::CARET_RIGHT, tr!("Next page", "下一页")).clicked()
                {
                    next = Some(page.first.saturating_add(page.rows.len() as u32));
                }
                ui.add(
                    egui::DragValue::new(&mut self.experiments.line)
                        .range(1..=u32::MAX)
                        .prefix(tr!("Line ", "第 "))
                        .suffix(tr!("", " 行")),
                );
                if kit::action(ui, icons::ARROW_RIGHT, tr!("Go", "跳转")).clicked() {
                    next = Some(self.experiments.line);
                }
            });
            if page.rows.is_empty() {
                ui.weak(tr!("No log lines in this range", "此范围没有日志行"));
            }
            ScrollArea::both()
                .id_salt(("run-lines", run.id, page.first, &page.stream))
                .max_height((ui.available_height() - 82.).max(100.))
                .show(ui, |ui| {
                    for (i, text) in page.rows.iter().enumerate() {
                        let number = page.first + i as u32;
                        let selected = self
                            .experiments
                            .focus
                            .is_some_and(|s| s.start <= number && number <= s.end);
                        if ui
                            .selectable_label(
                                selected,
                                RichText::new(format!("{number:>6}   {text}")).monospace(),
                            )
                            .clicked()
                        {
                            self.experiments.focus = Some(LineSpan {
                                start: number,
                                end: number,
                            });
                        }
                    }
                });
            if let Some(first) = next {
                self.page(jobs, cx, run.clone(), stream, first, None);
            }
        }
        self.evidence_actions(ui, jobs, cx, &run);
    }

    fn evidence_actions(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk, run: &Run) {
        let Some(source) = self.experiments.row_source() else {
            ui.weak(tr!(
                "Select a log line to check the source.",
                "点击原始日志行核对出处。"
            ));
            return;
        };
        if run.status != RunStatus::Succeeded || !run.drift.is_empty() {
            ui.weak(tr!(
                "This run cannot serve as measured evidence.",
                "该运行不能作为实测证据。"
            ));
            return;
        }
        if let Some(evidence) = cx
            .evidence
            .iter()
            .find(|e| e.source == source && e.verified)
            .cloned()
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::icon(icons::CHECK_CIRCLE));
                ui.strong(tr!("Verified", "已核验"));
                if kit::action(
                    ui,
                    icons::COPY,
                    tr!("Copy excerpt with source", "带出处复制摘录"),
                )
                .clicked()
                {
                    cx.emit(Intent::InsertEvidence(evidence.clone()));
                }
                if kit::action(
                    ui,
                    icons::CHAT_CIRCLE,
                    tr!("Analyze selection", "分析所选结果"),
                )
                .clicked()
                {
                    cx.emit(Intent::Ask {
                        query: self.experiments.question.clone(),
                        sources: vec![evidence],
                    });
                }
            });
        } else if kit::action(
            ui,
            icons::CHECK_CIRCLE,
            tr!(
                "I verified this line · Save evidence",
                "已核对原始行，存为实测证据"
            ),
        )
        .clicked()
        {
            jobs.submit(cx, move |work| work.verify(source));
        }
    }

    pub(super) fn run_inspector(&mut self, ui: &mut Ui, _jobs: &Jobs, _cx: &mut Desk) {
        let Some(run) = self.selected_run() else {
            let form = &self.experiments.form;
            kit::heading(ui, icons::LIST_CHECKS, tr!("Experiment inputs", "实验条件"));
            ui.add_space(10.);
            for (title, ready) in [
                (
                    tr!("Linked code folder", "已关联代码目录"),
                    self.binding().is_some(),
                ),
                (tr!("Dataset", "数据集"), !form.data_scope.trim().is_empty()),
                (
                    tr!("Evaluation metric", "评测指标"),
                    !form.metric.trim().is_empty(),
                ),
                (
                    tr!("Evaluation script", "评测脚本"),
                    !form.evaluator.trim().is_empty(),
                ),
                (
                    tr!("Experiment entry point", "实验入口"),
                    !form.program.exe.trim().is_empty(),
                ),
            ] {
                ui.horizontal(|ui| {
                    let glyph = if ready {
                        icons::CHECK_CIRCLE
                    } else {
                        icons::CIRCLE
                    };
                    let ink = if ready {
                        ui.visuals().hyperlink_color
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.label(kit::icon(glyph).color(ink));
                    ui.label(title);
                });
                ui.add_space(5.);
            }
            if self.binding().is_some() {
                kit::muted(
                    ui,
                    tr!(
                        "Checks show filled fields only. Preview verifies the files before you approve a run.",
                        "勾选仅表示已填写。预览时核对实际文件，确认后才会运行。"
                    ),
                );
            }
            if kit::action(
                ui,
                icons::CHAT_CIRCLE_TEXT,
                tr!("Plan with AI", "与 AI 设计实验"),
            )
            .clicked()
            {
                _cx.emit(Intent::DiscussProject(rd_research::Goal::Improve));
            }
            return;
        };
        kit::section(ui, tr!("Run manifest", "运行清单"));
        if let Some(origin) = &run.paper_origin {
            if let Some(paper) = _cx.papers.iter().find(|p| p.id == origin.paper) {
                ui.label(kit::emphasis(&paper.title, 14.));
            }
            ui.add(egui::Label::new(&origin.repository).wrap());
            if !origin.revision.is_empty() {
                ui.monospace(&origin.revision);
            }
        }
        ui.strong(&run.experiment.hypothesis);
        ui.horizontal_wrapped(|ui| {
            ui.monospace(short(run.id));
            ui.label(label(run.status));
            if let Some(code) = run.exit_code {
                kit::muted(ui, &trf!("Exit code {code}", "退出码 {code}"));
            }
        });
        let spec = &run.experiment.protocol;
        kit::section(ui, tr!("Primary metric", "主指标"));
        ui.strong(format!("{} · {}", spec.metric.column, value_text(&run)));
        kit::muted(
            ui,
            &trf!("{} · Seed {}", "{} · 随机种子 {}", spec.name, spec.seed),
        );
        if _cx.has_project()
            && run.experiment.project_id == _cx.project_id
            && kit::action(ui, icons::COPY, tr!("Copy run card", "复制运行卡")).clicked()
        {
            let parent = run
                .experiment
                .parent_id
                .map_or_else(|| "-".to_owned(), |p| p.to_string());
            let git = run
                .experiment
                .source_manifest
                .git_head
                .as_deref()
                .unwrap_or("-");
            let stdout = run
                .stdout
                .as_ref()
                .map_or_else(|| "-".to_owned(), |sha| format!("{sha}"));
            let stderr = run
                .stderr
                .as_ref()
                .map_or_else(|| "-".to_owned(), |sha| format!("{sha}"));
            let mut card = format!(
                "> Run: {}\n> Experiment: {}\n> Parent: {}\n> Git: {}\n> Seed: {}\n> Metric: {} ({})\n> Status: {}\n> Artifacts: {}\n> Drift: {}\n> Stdout: {}\n> Stderr: {}",
                run.id,
                run.experiment.id,
                parent,
                git,
                spec.seed,
                spec.metric.column,
                spec.metric.unit,
                label(run.status),
                run.artifacts.len(),
                run.drift.len(),
                stdout,
                stderr
            );
            if let Some(origin) = &run.paper_origin {
                use std::fmt::Write;
                let _ = write!(card, "\n> Paper: {}", origin.paper);
                if let Some(pdf) = origin.pdf {
                    let _ = write!(card, "\n> PDF: {pdf}");
                }
                if !origin.repository.is_empty() {
                    let _ = write!(card, "\n> Repository: {}", origin.repository);
                }
                if !origin.revision.is_empty() {
                    let _ = write!(card, "\n> Pinned revision: {}", origin.revision);
                }
            }
            ui.ctx().copy_text(card);
        }
        ui.separator();
        trace::trace(ui, _cx, &run);
        kit::section(ui, tr!("Run ID and location", "运行标识与位置"));
        ui.vertical(|ui| {
            ui.monospace(run.id.to_string());
            if let Some(work) = &self.work {
                ui.label(work.history_path(&run));
            }
            if let Some(parent) = run.experiment.parent_id {
                ui.label(trf!("Parent: {parent}", "父节点：{parent}"));
            }
        });
        ui.collapsing(
            tr!("Protocol, snapshot and inputs", "协议、快照与输入"),
            |ui| manifest(ui, &run),
        );
        ui.collapsing(
            tr!("Program, arguments and environment", "程序、参数与环境"),
            |ui| {
                ui.label(trf!(
                    "Root: {}",
                    "根目录：{}",
                    run.experiment.source_manifest.selection.root.display()
                ));
                ui.label(trf!(
                    "Working directory: {}",
                    "工作目录：{}",
                    spec.cwd.as_ref().map_or_else(
                        || tr!("Code folder root", "工程根目录").to_owned(),
                        ToString::to_string
                    )
                ));
                for step in &spec.build {
                    ui.monospace(format!("{}\n{:?}", step.exe.display(), step.args));
                }
                ui.monospace(format!("{}\n{:?}", spec.executable.display(), spec.args));
                ui.label(trf!("Timeout: {} s", "超时：{} 秒", spec.timeout_s));
                for key in spec.env.keys() {
                    ui.monospace(key.as_str());
                }
            },
        );
        ui.separator();
        kit::section(ui, tr!("Question about results", "结果分析问题"));
        ui.vertical(|ui| {
            ui.add(
                egui::TextEdit::multiline(&mut self.experiments.question)
                    .desired_width(f32::INFINITY)
                    .desired_rows(3)
                    .hint_text(tr!(
                        "Use only the verified selection",
                        "仅使用核验后的选中行"
                    )),
            );
            kit::muted(
                ui,
                tr!(
                    "Select Analyze below the log. Sending materials requires separate approval.",
                    "在日志下方选择分析；发送材料仍需单独批准。"
                ),
            );
        });
    }
}

fn plot(ui: &mut Ui, run: &Run) {
    if run.observations.len() < 2 || run.experiment.protocol.metric.step.is_none() {
        return;
    }
    let mut x = (u64::MAX, 0u64);
    let mut y = (f64::INFINITY, f64::NEG_INFINITY);
    for p in &run.observations {
        if let (Some(step), Some(v)) = (p.step, p.value) {
            x = (x.0.min(step), x.1.max(step));
            y = (y.0.min(v), y.1.max(v));
        }
    }
    if x.0 >= x.1 {
        return;
    }
    ui.weak(trf!(
        "Steps {}–{}  ·  {} to {} {}",
        "步号 {}–{}  ·  {} 至 {} {}",
        x.0,
        x.1,
        y.0,
        y.1,
        run.experiment.protocol.metric.unit
    ));
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 76.), egui::Sense::hover());
    let rect = rect.shrink(4.);
    let color = ui.visuals().hyperlink_color;
    let mut previous = None;
    for p in &run.observations {
        let (Some(step), Some(v)) = (p.step, p.value) else {
            previous = None;
            continue;
        };
        let xf = (step - x.0) as f32 / (x.1 - x.0) as f32;
        let yf = if y.1 > y.0 {
            ((v - y.0) / (y.1 - y.0)) as f32
        } else {
            0.5
        };
        let point = egui::pos2(
            rect.left() + xf * rect.width(),
            rect.bottom() - yf * rect.height(),
        );
        if let Some((old, pos)) = previous
            && old < step
        {
            ui.painter()
                .line_segment([pos, point], egui::Stroke::new(1.5, color));
        }
        ui.painter().circle_filled(point, 2.5, color);
        previous = Some((step, point));
    }
}
