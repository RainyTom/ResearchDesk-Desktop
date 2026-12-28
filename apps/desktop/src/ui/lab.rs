//! Source handoffs and experiments scoped to the active research project.
mod code;
mod experiments;
mod trials;

use crate::{
    desk::{Desk, Intent},
    flow::{
        lab::{Approval, Binding, Campaign, Form, Jobs, Message, Proposal, TrialReview, Work},
        tools::ExplorerTarget,
    },
    ui::{
        approval,
        kit::{self, icons},
        shell::Section,
    },
};
use code::Code;
use egui::{Context, ScrollArea, Ui};
use experiments::Experiments;
use rd_core::{Decision, DeskError, FileRef, ProposalId, Result, RootId, RunId, Source, TaskId, tr};
use rd_lab::{CommitControl, DirectoryCommit, Preparation, Run};
use std::sync::Arc;

fn folder_menu(row: &egui::Response, cx: &mut Desk, root: RootId, path: Option<&rd_core::RelPath>) {
    row.context_menu(|ui| {
        if ui.button(tr!("Open in Explorer", "在资源管理器中打开")).clicked() {
            cx.emit(Intent::Explorer(ExplorerTarget::Folder(root, path.cloned())));
            ui.close();
        }
    });
}

/// Per-window lab state, retained while another tab is visible.
#[derive(Default)]
pub struct Panel {
    jobs: Jobs,
    state: State,
}

#[derive(Default)]
struct State {
    work: Option<Work>,
    loading: Option<TaskId>,
    deferred: Option<Intent>,
    preparing_paper: Option<(TaskId, crate::flow::baselines::Baseline)>,
    roots: Vec<Binding>,
    active: Option<RootId>,
    new_root: String,
    runs: Vec<Arc<Run>>,
    draft_files: Vec<FileRef>,
    code: Code,
    experiments: Experiments,
    waiting: Preparation,
    commit: Option<(TaskId, CommitControl)>,
    approval: Option<(ProposalId, Proposal)>,
    trial_review: Option<TrialReview>,
    trials: Option<Campaign>,
    notice: String,
}

impl Panel {
    /// Report pending jobs across projects before closing the application.
    pub fn busy(&self) -> bool {
        self.jobs.busy() || self.state.trials.is_some()
    }

    /// Freeze exactly the requested draft, or prefer the current one when closing the workspace.
    pub fn pending_edit(&self, file: Option<&FileRef>) -> Option<rd_core::Change> {
        self.state.code.pending_edit(file)
    }

    /// Discard only the named draft, including a never-saved file, without writing the project.
    pub fn discard_file(&mut self, file: &FileRef, cx: &mut Desk) {
        self.state.discard_file(file, cx);
    }

    /// Revoke an unstarted existing-folder bind before the controller changes ownership.
    pub(crate) fn revoke_binding(&mut self) {
        self.jobs.revoke_binding();
        self.state.trial_review = None;
        self.state.trials = None;
    }

    /// Switch scopes and route navigations without implicitly authorizing a launch or write.
    pub fn receive(&mut self, msg: Intent, cx: &mut Desk) {
        if matches!(msg, Intent::Changed) {
            self.state.revoke(cx);
            let work = Work::new(cx).ok();
            let loading = self.jobs.attach(cx);
            self.state = State {
                loading,
                work,
                ..State::default()
            };
            cx.project_roots.clear();
            cx.project_roots_ready = loading.is_none();
            return;
        }
        if !cx.has_project() {
            return;
        }
        if self.state.loading.is_some()
            && matches!(
                msg,
                Intent::OpenFile(_)
                    | Intent::JumpText { .. }
                    | Intent::JumpRun { .. }
                    | Intent::AttachProject
                    | Intent::AttachCheckout(_)
                    | Intent::ReproducePaper(_)
            )
        {
            self.state.deferred = Some(msg);
            return;
        }
        let state = &mut self.state;
        match msg {
            Intent::AttachProject => state.attach(&self.jobs, cx),
            Intent::AttachCheckout(path) => {
                match crate::flow::baselines::check_folder(cx,&path) {
                    Ok(path) => { self.jobs.bind(cx, Binding::selected(path)); }
                    Err(e) => state.warn(cx,e.to_string()),
                }
            }
            Intent::ReproducePaper(id) => {
                if state.busy() || state.trials.is_some() || state.experiments.dirty() { cx.status(tr!("Finish the current setup first.","请先完成当前配置。")); return; }
                let result = crate::flow::baselines::baselines(cx).and_then(|available|available.into_iter().find(|b|b.paper==id)
                    .ok_or_else(||DeskError::Conflict(tr!("Select this project’s baseline again.","请重新选择本课题的基线论文。").into())));
                let baseline = match result {Ok(b)=>b,Err(e)=>{state.warn(cx,e.to_string());return;}};
                let Some(folder) = baseline.implementation.checkout.as_ref() else {
                    cx.emit(Intent::ImportGit(Some(id)));
                    return;
                };
                let folder=match crate::flow::baselines::check_folder(cx,folder){Ok(path)=>path,Err(e)=>{state.warn(cx,e.to_string());return;}};
                if let Some(root)=state.roots.iter().find(|r|r.path==folder).map(|r|r.id){
                    state.activate(root,&self.jobs,cx);
                    state.reproduction_form(cx,baseline);
                } else {
                    let task = self.jobs.bind(cx, Binding::selected(folder));
                    state.preparing_paper = Some((task, baseline));
                }
            }
            Intent::OpenFile(file) => state.open(&self.jobs, cx, file, None),
            Intent::JumpText { file, lines, sha } => {
                state.open(&self.jobs, cx, file, Some((sha, lines)))
            }
            Intent::Save if cx.section == Section::Code => state.save(cx),
            Intent::Saved(document) => state.saved(document, &self.jobs, cx),
            Intent::JumpRun {
                id,
                stream,
                sha,
                lines,
            } => state.jump(
                &self.jobs,
                cx,
                Source::Run {
                    id,
                    stream,
                    sha,
                    lines,
                },
            ),
            _ => (),
        }
    }

    /// Drain completed work even when the project panel is hidden.
    pub fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        while let Some((task, result)) = self.jobs.next(ctx, cx) {
            if let Ok(Message::Trials(plan)) = result {
                if let Some(review) = plan.stage(&mut self.state.waiting, task, cx) {
                    self.state.trial_review = Some(review);
                }
                continue;
            }
            self.state.trial_event(cx, task, &result);
            if let Ok(Message::Preview(proposal)) = result {
                if let Some(id) =
                    self.state
                        .waiting
                        .stage(&cx.gate, task, &proposal.scope, &proposal.effect)
                {
                    self.state.approval = Some((id, proposal));
                }
                continue;
            }
            if self
                .state
                .commit
                .as_ref()
                .is_some_and(|(worker, _)| *worker == task)
            {
                self.state.commit = None;
            }
            let requested = self.state.waiting.finish(task);
            if !requested
                && matches!(
                    &result,
                    Ok(Message::Field(..) | Message::Chosen(_) | Message::Imported(..))
                )
            {
                continue;
            }
            if let Ok(Message::Imported(run, _)) = &result
                && let Some(work) = &self.state.work
                && let Err(e) = work.persist(run)
            {
                self.state.warn(cx, e.to_string());
                continue;
            }
            match result {
                Ok(message) => self.state.handle(&mut self.jobs, cx, task, message),
                Err(error) => {
                    if self.state.loading == Some(task) {
                        self.state.loading = None;
                        cx.project_roots_ready = true;
                    }
                    if self.state.preparing_paper.as_ref().is_some_and(|(waiting, _)| *waiting == task) {
                        self.state.preparing_paper = None;
                    }
                    self.state.code.failed(task);
                    self.state.experiments.failed(task);
                    if !matches!(error, DeskError::Cancelled) {
                        self.state.warn(cx, error.to_string());
                    }
                }
            }
        }
        self.state.drive_trials(&mut self.jobs, cx);
        if self.state.loading.is_none()
            && let Some(intent) = self.state.deferred.take()
        {
            self.receive(intent, cx);
        }
    }

    /// Render workspace, command approval or run history in the main content region.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !cx.has_project() {
            return;
        }
        let state = &mut self.state;
        if state.loading.is_some() {
            ui.spinner();
            ui.label(tr!("Opening code folders and run history…", "正在打开工程与运行记录…"));
            return;
        }
        if state.trial_review.is_some() {
            state.review_trials(ui, &mut self.jobs, cx);
            return;
        }
        state.trial_controls(ui, cx);
        if !state.notice.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if kit::tool(ui, icons::X, tr!("Dismiss", "收起提示")).clicked() {
                    state.notice.clear();
                }
                ui.colored_label(ui.visuals().warn_fg_color, &state.notice);
            });
        }
        if state.approval.is_some() {
            state.review(ui, &mut self.jobs, cx);
            return;
        }
        if let Some((_, control)) = &state.commit {
            let cancelled = ui
                .horizontal_wrapped(|ui| {
                    ui.spinner();
                    if control.queued() {
                        ui.label(tr!("Approved. Waiting to write to a separate folder…", "已批准，等待写入独立目录…"));
                        kit::action(ui, icons::X, tr!("Cancel queued write", "取消排队写入")).clicked() && control.cancel()
                    } else {
                        ui.label(tr!("Writing folder contents. Please wait…", "正在提交目录，请等待写入结束…"));
                        false
                    }
                })
                .inner;
            if cancelled {
                state.commit = None;
                cx.status(tr!("Cancelled before writing", "已取消，未开始写入"));
            }
            return;
        }
        if state.waiting.pending() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(tr!("Preparing files and permissions…", "正在准备文件与授权范围…"));
                if kit::action(ui, icons::X, tr!("Cancel", "取消准备")).clicked() {
                    state.revoke(cx);
                }
            });
            return;
        }
        if cx.section == Section::Experiments {
            state.experiments_body(ui, &self.jobs, cx);
        } else {
            state.code_body(ui, &self.jobs, cx);
        }
    }

    /// Render lazy file navigation or experiment lineage below the shared shell.
    pub fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !cx.has_project() {
            return;
        }
        let state = &mut self.state;
        if cx.section == Section::Experiments && state.runs.is_empty() {
            if let Some(root) = state.binding() {
                kit::section(ui, tr!("Active checkout", "当前代码目录"));
                let row = kit::nav_row(ui, false, icons::FOLDER, root.title(), None)
                    .on_hover_text(root.path.display().to_string());
                folder_menu(&row, cx, root.id, None);
                if row.clicked() { cx.emit(Intent::Navigate(Section::Code)); }
            }
            return;
        }
        ui.add_enabled_ui(!state.busy(), |ui| {
            let mut selected = state.active;
            if !state.roots.is_empty() {
                kit::section(ui, tr!("Code folder", "当前工程"));
                let combo = kit::combo("lab-binding")
                    .width(ui.available_width())
                    .wrap()
                    .selected_text(state.binding().map_or(tr!("Select a folder", "请选择"), Binding::title))
                    .show_ui(ui, |ui| {
                        for root in &state.roots {
                            let row = ui.selectable_value(&mut selected, Some(root.id), root.title())
                                .on_hover_text(root.path.display().to_string());
                            folder_menu(&row, cx, root.id, None);
                        }
                    });
                if let Some(root) = state.active {
                    folder_menu(&combo.response, cx, root, None);
                }
                if selected != state.active
                    && let Some(id) = selected
                {
                    state.activate(id, &self.jobs, cx);
                }
            }
            if cx.section == Section::Code && state.active.is_some() {
                state.project_controls(ui, &self.jobs, cx);
            }
            if !state.roots.is_empty() { ui.separator(); }
            if cx.section == Section::Experiments {
                state.experiment_tree(ui, &self.jobs, cx);
            } else {
                state.code_tree(ui, &self.jobs, cx);
            }
        });
    }

    /// Render source provenance or selected run details and review controls.
    pub fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !cx.has_project() {
            return;
        }
        let state = &mut self.state;
        ScrollArea::vertical()
            .id_salt("lab-details")
            .show(ui, |ui| {
                ui.add_enabled_ui(!state.busy(), |ui| {
                    if cx.section == Section::Experiments {
                        state.run_inspector(ui, &self.jobs, cx);
                    } else {
                        state.code_inspector(ui, &self.jobs, cx);
                    }
                });
            });
    }
}

impl State {
    fn reproduction_form(&mut self,cx:&Desk,base:crate::flow::baselines::Baseline) {
        let Some(p)=cx.papers.iter().find(|p|p.id==base.paper && p.projects.contains(&cx.project_id)) else{return};
        let mut form=Form::default();
        form.hypothesis=rd_core::trf!("Reproduce: {}","复现：{}",p.title);
        form.name=p.key.clone();
        form.baseline=Some(base);
        self.experiments.edit(form);
    }

    fn binding(&self) -> Option<&Binding> {
        self.roots.iter().find(|root| Some(root.id) == self.active)
    }
    fn run(&self, id: RunId) -> Option<Arc<Run>> {
        self.runs.iter().find(|run| run.id == id).cloned()
    }
    fn busy(&self) -> bool {
        self.loading.is_some()
            || self.approval.is_some()
            || self.trial_review.is_some()
            || self.preparing_paper.is_some()
            || self.waiting.pending()
            || self.commit.is_some()
    }
    fn warn(&mut self, cx: &mut Desk, text: String) {
        cx.status(&text);
        self.notice = text;
    }
    fn attach(&mut self, jobs: &Jobs, cx: &mut Desk) {
        self.request(jobs, cx, Work::attach);
    }
    fn request(
        &mut self,
        jobs: &Jobs,
        cx: &Desk,
        job: impl FnOnce(Work) -> Result<Message> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        if self.trials.is_some() {
            self.notice = tr!(
                "Finish or stop the active series before starting a new setup.",
                "请先完成或停止当前批次，再发起新的配置。"
            ).into();
            return;
        }
        self.notice.clear();
        self.waiting.start(jobs.submit(cx, job));
    }
    fn revoke(&mut self, cx: &Desk) {
        self.waiting.cancel();
        self.trial_review = None;
        self.trials = None;
        if let Some((_, control)) = &self.commit {
            control.cancel();
        }
        if let Some((id, _)) = self.approval.take() {
            let _ = cx.gate.decide(id, Decision::Reject);
        }
    }
    fn activate(&mut self, id: RootId, jobs: &Jobs, cx: &mut Desk) {
        if self.active == Some(id) {
            return;
        }
        let Some(binding) = self.roots.iter().find(|b| b.id == id).cloned() else {
            return;
        };
        self.revoke(cx);
        self.code.switch_root();
        self.experiments.switch_root();
        self.active = Some(id);
        if let Some(work) = &self.work
            && let Err(e) = work.active(id)
        {
            cx.status(e.to_string());
        }
        jobs.submit(cx, move |work| work.expand(binding, None));
    }
    fn publish_roots(&self, cx: &mut Desk) {
        cx.project_roots = self.roots.iter().map(|b| (b.id, b.path.clone())).collect();
    }
    fn handle(&mut self, jobs: &mut Jobs, cx: &mut Desk, task: TaskId, message: Message) {
        match message {
            Message::Loaded(session) => {
                self.loading = None;
                self.roots = session.roots;
                self.runs = session.runs;
                for run in &self.runs {
                    self.experiments.record_series(run);
                }
                self.draft_files.reserve(session.drafts.len());
                for draft in session.drafts {
                    self.draft_files.push(draft.original.file.clone());
                    self.code.restore_draft(draft);
                }
                self.notice = session.warnings.join(tr!("; ", "；"));
                self.publish_roots(cx);
                cx.project_roots_ready = true;
                let target = session
                    .active
                    .filter(|id| self.roots.iter().any(|b| b.id == *id))
                    .or_else(|| self.roots.first().map(|r| r.id));
                if let Some(id) = target {
                    self.activate(id, jobs, cx);
                }
            }
            Message::Attached(root) => {
                let id = root.id;
                let restored = root.restored.is_some();
                self.roots.retain(|b| b.id != id);
                self.roots.push(root);
                self.publish_roots(cx);
                self.activate(id, jobs, cx);
                self.new_root.clear();
                if let Some((_, base)) = self.preparing_paper.take_if(|(waiting, _)| *waiting == task)
                    && self.binding().is_some_and(|b| base.implementation.checkout.as_ref() == Some(&b.path))
                {
                    self.reproduction_form(cx, base);
                }
                cx.status(if restored {
                    tr!("Restored a separate source copy. Check data and tools separately. Nothing has run.", "已恢复独立源码副本；数据与工具链需另行核对，尚未运行")
                } else {
                    tr!("Code folder linked to this project", "工程已关联到当前课题")
                });
            }
            Message::Chosen(binding) => { jobs.bind(cx, binding); }
            Message::Entries(..)
            | Message::Found(..)
            | Message::Opened(..)
            | Message::CompareFile(..) => self.code_event(cx, task, message),
            _ => self.experiment_event(jobs, cx, task, message),
        }
    }
    fn project_controls(&mut self, ui: &mut Ui, jobs: &Jobs, cx: &mut Desk) {
        ui.horizontal_wrapped(|ui| {
            let open = if self.active.is_none() {
                kit::primary(ui, icons::FOLDER_OPEN, tr!("Link code folder", "挂接已有工程"))
            } else {
                kit::action(ui, icons::FOLDER_OPEN, tr!("Link code folder", "挂接已有工程"))
            };
            if open.on_hover_text(tr!("Links the folder without moving files or initializing Git.", "只建立关联，不移动文件、不初始化 Git。")).clicked() {
                self.attach(jobs, cx);
            }
            if kit::action(ui, icons::GIT_BRANCH, tr!("Clone from Git…", "从 Git 导入…")).clicked() {
                cx.emit(Intent::ImportGit(None));
            }
        });
        if self.active.is_none() {
            ui.add_space(8.);
            ui.separator();
        }
        kit::section(ui, tr!("New code folder", "新建工程"));
        ui.vertical(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_root)
                    .hint_text(tr!("Folder name", "新工程目录名"))
                    .desired_width(ui.available_width().min(360.)),
            );
            let create = ui.add_enabled_ui(!self.new_root.trim().is_empty(), |ui| {
                kit::action(ui, icons::FOLDER_PLUS, tr!("Choose parent folder", "选择父目录并新建"))
            }).inner;
            if create.on_disabled_hover_text(tr!("Enter a folder name first.", "请先输入工程目录名。")).clicked() {
                let name = self.new_root.clone();
                self.request(jobs, cx, move |w| w.create(name));
            }
        });
    }
    fn review(&mut self, ui: &mut Ui, jobs: &mut Jobs, cx: &mut Desk) {
        let Some((_, proposal)) = &self.approval else {
            return;
        };
        match &proposal.action {
            Approval::Execute { run, changes } => {
                ui.heading(&run.experiment.hypothesis);
                ui.label(
                    tr!("Runs the saved version on disk with your user permissions. The program may change files or access the network on its own.", "将基于已保存的磁盘版本执行。程序以当前用户权限运行，可能改写文件或自行联网。"),
                );
                ScrollArea::vertical()
                    .max_height((ui.available_height() * 0.35).max(72.))
                    .id_salt("snapshot-review")
                    .show(ui, |ui| {
                        for change in changes {
                            ui.colored_label(ui.visuals().warn_fg_color, change);
                        }
                        experiments::manifest(ui, run);
                    });
            }
            Approval::Directory { restored: Some(_) } => {
                ui.strong(tr!("Restore only source, configuration and lockfiles to a separate empty folder. No data will be copied or programs run.", "仅恢复源码、配置与锁文件到独立空目录，不复制数据或运行程序。"));
            }
            Approval::Directory { .. } => {
                ui.strong(tr!("Create and link an empty code folder only.", "只新建空目录并挂接工程。"));
            }
        }
        let Some(decision) = approval::show(ui, &proposal.effect, "") else {
            return;
        };
        let (id, proposal) = self.approval.take().unwrap();
        match cx.gate.decide(id, decision) {
            Ok(Some(permit)) => match proposal.action {
                Approval::Execute { run, .. } => match jobs.enqueue(cx, run.clone(), permit) {
                    Ok(()) => {
                        self.experiments.submitted();
                        self.experiments.choose(run.id);
                        self.runs.insert(0, run);
                        cx.status(tr!("Run approved. It will start in queue order for this code folder.", "已确认运行，按工程队列顺序启动"));
                    }
                    Err(e) => self.warn(cx, e.to_string()),
                },
                Approval::Directory { restored } => {
                    let (commit, control) = DirectoryCommit::queue(permit);
                    let task = jobs.submit(cx, move |work| work.materialize(commit, restored));
                    self.commit = Some((task, control));
                }
            },
            Ok(None) => cx.status(tr!("Rejected. No action taken.", "已拒绝，没有执行该操作")),
            Err(e) => self.warn(cx, e.to_string()),
        }
    }
}
