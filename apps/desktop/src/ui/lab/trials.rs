//! Explicit review and session-only control of a finite seed series.
use super::{experiments, Campaign, Desk, Form, Jobs, Message, Panel, State};
use crate::{
    flow::lab::TrialPlan,
    ui::kit::{self, icons},
};
use egui::{Label, RichText, ScrollArea, Ui};
use rd_core::{tr, trf, Decision, DeskError, Effect, Launch, Result, RunId, TaskId};
use rd_lab::{Run, RunStatus};
use std::sync::Arc;

#[cfg(all(test, windows))]
mod tests;

impl Panel {
    /// Reject a handoff in place. The caller keeps the exact outstanding proposal on error.
    pub(crate) fn receive_proposal(
        &mut self,
        cx: &mut Desk,
        hypothesis: String,
        program: Option<std::path::PathBuf>,
        args: Vec<String>,
        protocol: Option<Box<rd_research::ExperimentDraft>>,
    ) -> Result<()> {
        let state = &mut self.state;
        if !cx.has_project()
            || state.work.as_ref().is_none_or(|w| {
                (w.scope.workspace_id, w.scope.project_id) != (cx.workspace_id, cx.project_id)
            })
            || state.busy()
            || state.trials.is_some()
            || state.experiments.dirty()
        {
            return Err(unfinished());
        }
        state
            .experiments
            .edit(Form::suggested(hypothesis, program, args, protocol));
        cx.status(tr!(
            "Draft ready. Review the program, parent and protocol before running.",
            "已填入实验草稿，请核对程序、父实验与协议。尚未运行。"
        ));
        Ok(())
    }

    /// Borrow the active project's loaded history, including partial and failed runs.
    pub(crate) fn research_runs(&self) -> &[Arc<Run>] {
        &self.state.runs
    }

    /// Finished, total and whether the next seed is paused. No persistent authority.
    pub(crate) fn trial_progress(&self) -> Option<(usize, usize, bool)> {
        self.state.trials.as_ref().map(Campaign::progress)
    }

    fn research_run(&self, cx: &Desk, id: RunId) -> Result<Arc<Run>> {
        let state = &self.state;
        if state.busy()
            || !cx.has_project()
            || state.work.as_ref().is_none_or(|w| {
                w.scope.workspace_id != cx.workspace_id || w.scope.project_id != cx.project_id
            })
        {
            return Err(DeskError::Conflict(
                tr!(
                    "Finish the current setup or wait for the project to load.",
                    "请先完成当前配置或等待课题加载。"
                )
                .into(),
            ));
        }
        let run = state
            .run(id)
            .filter(|run| {
                let exp = &run.experiment;
                exp.project_id == cx.project_id
                    && run.linked.is_none()
                    && state.roots.iter().any(|root| {
                        root.id == exp.root_id && root.path == exp.source_manifest.selection.root
                    })
            })
            .ok_or_else(|| {
                DeskError::Missing(
                    tr!(
                        "This run or its original code folder is unavailable in this project.",
                        "当前课题中找不到该次运行或它的原始工程。"
                    )
                    .into(),
                )
            })?;
        if state.active != Some(run.experiment.root_id)
            && (state.trials.is_some() || state.experiments.dirty())
        {
            return Err(unfinished());
        }
        Ok(run)
    }

    /// Select this exact local run and its bound root. The caller owns navigation.
    pub(crate) fn view_research_run(&mut self, cx: &mut Desk, id: RunId) -> Result<()> {
        let run = self.research_run(cx, id)?;
        self.state.activate(run.experiment.root_id, &self.jobs, cx);
        self.state.open_run(&self.jobs, cx, run);
        Ok(())
    }

    /// Inherit an editable child, without replacing a draft, approving or running it.
    pub(crate) fn improve_run(&mut self, cx: &mut Desk, id: RunId, objective: &str) -> Result<()> {
        let run = self.research_run(cx, id)?;
        if self.state.trials.is_some()
            || self.state.experiments.dirty()
            || matches!(run.status, RunStatus::Running | RunStatus::Queued)
        {
            return Err(unfinished());
        }
        self.state.activate(run.experiment.root_id, &self.jobs, cx);
        let mut form = Form::inherit(run, false);
        form.hypothesis = objective.trim().to_owned();
        self.state.experiments.edit(form);
        Ok(())
    }
}

fn unfinished() -> DeskError {
    DeskError::Conflict(
        tr!(
            "Finish the current experiment or resolve the draft in Setup first.",
            "请先结束当前实验，或在“配置实验”中处理未提交的草稿。"
        )
        .into(),
    )
}

impl State {
    pub(super) fn review_trials(&mut self, ui: &mut Ui, jobs: &mut Jobs, cx: &mut Desk) {
        let review = self.trial_review.as_ref().unwrap();
        let plan = review.plan();
        let first = &plan.rows()[0];
        let count = plan.rows().len();
        ui.label(kit::emphasis(
            trf!(
                "Review {count} runs · {} s total step budget",
                "核对 {count} 次运行 · 各步合计上限 {} 秒",
                plan.budget_s
            ),
            17.,
        ));
        let decision = ui
            .push_id(first.scope.task_id, |ui| {
                let footer = if ui.available_width() < 330. {
                    100.
                } else {
                    54.
                };
                ScrollArea::vertical()
                    .id_salt("trial-review")
                    .max_height((ui.available_height() - footer).max(60.))
                    .auto_shrink([false, false])
                    .show(ui, |ui| review_body(ui, plan));
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if kit::action(ui, icons::X, tr!("Reject", "拒绝")).clicked() {
                        return Some(Decision::Reject);
                    }
                    let approve = trf!("Approve {count} runs", "批准这 {count} 次运行");
                    kit::primary(ui, icons::PLAY, &approve)
                        .clicked()
                        .then_some(Decision::Approve)
                })
                .inner
            })
            .inner;
        if let Some(decision) = decision {
            self.decide_trials(jobs, cx, decision);
        }
    }

    fn decide_trials(&mut self, jobs: &mut Jobs, cx: &mut Desk, decision: Decision) {
        let Some(review) = self.trial_review.take() else {
            return;
        };
        match review.decide(cx, decision) {
            Ok(Some(campaign)) => {
                self.trials = Some(campaign);
                self.drive_trials(jobs, cx);
            }
            Ok(None) => cx.status(tr!(
                "Series rejected. Nothing ran.",
                "已拒绝批次，没有运行。"
            )),
            Err(error) => self.warn(cx, error.to_string()),
        }
    }

    pub(super) fn drive_trials(&mut self, jobs: &mut Jobs, cx: &mut Desk) {
        let Some(campaign) = &mut self.trials else {
            return;
        };
        let (done, total, _) = campaign.progress();
        if done == total {
            self.trials = None;
            cx.status(trf!(
                "Series finished · {total} runs",
                "批次完成 · 共 {total} 次运行"
            ));
            return;
        }
        match campaign.advance(jobs, cx, self.active) {
            Ok(Some(run)) => {
                if done == 0 {
                    self.experiments.submitted();
                }
                if done == 0
                    || self
                        .runs
                        .first()
                        .is_some_and(|r| self.experiments.following(r.id))
                {
                    self.experiments.choose(run.id);
                }
                self.runs.insert(0, run);
            }
            Ok(None) => (),
            Err(error) => {
                self.trials = None;
                self.warn(cx, error.to_string());
            }
        }
    }

    pub(super) fn trial_event(&mut self, cx: &mut Desk, task: TaskId, result: &Result<Message>) {
        let Some(campaign) = self.trials.as_mut().filter(|t| t.waiting_for(task)) else {
            return;
        };
        match result {
            Ok(Message::Finished(run)) => {
                if let Err(error) = campaign.complete(run) {
                    self.trials = None;
                    self.warn(cx, error.to_string());
                }
            }
            Err(_) => self.trials = None,
            _ => (),
        }
    }

    pub(super) fn stop_trials(&mut self, cx: &mut Desk) {
        self.trials = None;
        cx.status(tr!(
            "Stop requested. The remaining seeds will not run.",
            "已请求停止，剩余种子不会启动。"
        ));
    }

    pub(super) fn trial_controls(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(campaign) = &mut self.trials else {
            return;
        };
        let (done, total, paused) = campaign.progress();
        let running = campaign.current().is_some();
        let stop = ui
            .horizontal_wrapped(|ui| {
                ui.strong(trf!(
                    "Seed series · {done}/{total} finished",
                    "种子批次 · 已完成 {done}/{total}"
                ));
                if paused {
                    ui.weak(if running {
                        tr!("Pausing after this run", "本次结束后暂停")
                    } else {
                        tr!("Paused", "已暂停")
                    });
                    if kit::action(ui, icons::PLAY, tr!("Resume", "继续")).clicked() {
                        campaign.pause(false);
                        ui.ctx().request_repaint();
                    }
                } else if done + 1 < total
                    && kit::action(ui, icons::PAUSE, tr!("Pause after run", "本次完成后暂停"))
                        .clicked()
                {
                    campaign.pause(true);
                }
                kit::action(ui, icons::STOP, tr!("Stop series", "停止批次")).clicked()
            })
            .inner;
        if stop {
            self.stop_trials(cx);
        }
        ui.separator();
    }
}

fn review_body(ui: &mut Ui, plan: &TrialPlan) {
    let first = &plan.rows()[0];
    ui.strong(&first.run.experiment.hypothesis);
    ui.colored_label(ui.visuals().warn_fg_color, tr!(
        "Runs saved files with your permissions. Programs can change files or access the network. Stopping does not undo earlier steps.",
        "按磁盘版本、以当前用户权限执行。程序可改写文件或自行联网；停止不会撤销已执行的步骤。"
    ));
    ui.label(tr!(
        "Only the listed runs, in order. An error, changed inputs or expired approval stops the series. Pausing does not extend the 30-minute approval window.",
        "仅依次运行下列清单。出错、输入变化或授权过期将停止批次。暂停不会延长 30 分钟的授权期限。"
    ));
    ui.label(trf!(
        "Workspace {} · Project {} · Code folder {:?}",
        "工作区 {} · 课题 {} · 工程 {:?}",
        first.scope.workspace_id,
        first.scope.project_id,
        first.run.experiment.source_manifest.selection.root
    ));
    kit::section(
        ui,
        tr!("Shared snapshot and evaluation", "共用快照与评价条件"),
    );
    for change in &plan.changes {
        ui.add(Label::new(RichText::new(change).color(ui.visuals().warn_fg_color)).wrap());
    }
    experiments::manifest(ui, &first.run);
    ui.label(trf!(
        "Metric input: {:?}",
        "指标来源：{:?}",
        first.run.experiment.protocol.metric.input
    ));
    if !first.run.tools.is_empty() {
        ui.weak(tr!(
            "Each seed rebuilds the target. The previous build output must still match its recorded digest.",
            "每个种子都重新构建目标；上一轮的构建产物必须仍与记录的摘要一致。"
        ));
    }
    for (index, row) in plan.rows().iter().enumerate() {
        ui.separator();
        ui.label(kit::emphasis(
            trf!(
                "Run {} · Seed {}",
                "第 {} 次运行 · 种子 {}",
                index + 1,
                row.run.experiment.protocol.seed
            ),
            16.,
        ));
        ui.label(trf!(
            "Task {} · Run {}",
            "任务 {} · 运行 {}",
            row.scope.task_id,
            row.run.id
        ));
        let launches = match &row.effect {
            Effect::Run(step) => std::slice::from_ref(step),
            Effect::Build(steps) => steps.as_slice(),
            _ => unreachable!("Run::effect yields only process steps"),
        };
        for (step, launch) in launches.iter().enumerate() {
            let title = if step + 1 == launches.len() {
                tr!("Evaluation", "评价")
            } else {
                tr!("Build", "构建")
            };
            ui.strong(trf!(
                "Step {} · {title} · {} s",
                "步骤 {} · {title} · {} 秒",
                step + 1,
                launch.timeout_s
            ));
            command(ui, launch);
        }
    }
}

fn command(ui: &mut Ui, step: &Launch) {
    let mut line = |value: String| {
        ui.add(
            Label::new(RichText::new(value).monospace())
                .wrap()
                .selectable(true),
        );
    };
    line(trf!("Program: {:?}", "程序：{:?}", step.exe));
    line(trf!("Working directory: {:?}", "工作目录：{:?}", step.cwd));
    line(trf!("Arguments: {}", "参数：{} 项", step.args.len()));
    for (index, arg) in step.args.iter().enumerate() {
        line(format!("argv[{}] = {arg:?}", index + 1));
    }
    line(tr!("Explicit environment changes", "显式环境变更").into());
    for (key, value) in &step.env {
        line(format!("{key:?} = {value:?}"));
    }
}
