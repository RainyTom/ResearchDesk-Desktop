//! Native project-tool surfaces. No file probing, command execution or auto-refresh while painting.
use crate::{
    desk::{Desk, Intent},
    flow::{bridge::{self, Job, Reply, Review, Snapshot}, research::Project},
    ui::{approval, extensions::tern, kit::{self, icons}},
};
use egui::{Context, Frame, Label, RichText, ScrollArea, Ui};
use rd_core::{Decision, Result, tr, trf};
use std::path::{Path, PathBuf};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Page {
    #[default]
    Git,
    Asset,
}

#[derive(Default)]
pub(super) struct Bridge {
    key: String,
    page: Page,
    selected: Option<PathBuf>,
    asset: Option<(PathBuf, rd_core::Revision)>,
    pending: Option<Job>,
    review: Option<Box<Review>>,
    git_review: Option<bridge::GitReview>,
    snapshot: Option<Snapshot>,
    changes: bool,
    error: Option<String>,
}

impl Bridge {
    pub(super) fn reviewing_asset(&self) -> bool {
        self.page == Page::Asset && (self.asset.is_some() || self.pending.is_some() || self.review.is_some() || self.error.is_some())
    }

    pub(super) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project) {
        let page = Page::Git;
        let key = cx.key();
        if self.page != page || self.key != key {
            let selected = (self.key == key).then(|| self.selected.take()).flatten();
            *self = Self { key, page, selected, ..Default::default() };
        }
        self.poll(cx);
        let mut action = None;
        let paths = bridge::checkouts(cx, prefs);
        if !self.selected.as_deref().is_some_and(|p| paths.contains(&p)) {
            self.select(paths.first().copied());
        }
        ScrollArea::vertical().id_salt(("project-git", cx.workspace_id, cx.project_id)).auto_shrink([false, false]).show(ui, |ui| {
            Frame::NONE.inner_margin(if ui.available_width() < 440. { 8 } else { 16 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.;
                kit::heading(ui, icons::GIT_BRANCH, tr!("Local repository", "本地仓库"));
                ui.add(Label::new(RichText::new(&cx.project_name).weak()).wrap());
                ui.add_space(4.);
                if !cx.has_project() {
                    ui.label(tr!("Choose a project to use local tools.", "请选择课题后再使用本地工具。"));
                    return;
                }
                let wide = ui.available_width() >= 710.;
                if wide {
                    let rail = (ui.available_width() * 0.32).clamp(214., 300.);
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| { ui.set_width(rail); self.folders(ui, prefs, &paths); });
                        ui.add_space(12.);
                        ui.vertical(|ui| { ui.set_width(ui.available_width()); action = self.content(ui, cx, prefs); });
                    });
                } else {
                    self.folders(ui, prefs, &paths);
                    ui.add_space(4.);
                    action = self.content(ui, cx, prefs);
                }
            });
        });
        if let Some(intent) = action { cx.emit(intent); }
    }

    fn select(&mut self, path: Option<&Path>) {
        self.selected = path.map(Path::to_owned);
        self.pending = None;
        self.review = None;
        self.git_review = None;
        self.error = None;
        self.snapshot = None;
        self.changes = false;
    }

    fn folders(&mut self, ui: &mut Ui, prefs: &Project, paths: &[&Path]) {
        kit::section(ui, tr!("Working folder", "工作目录"));
        if paths.is_empty() {
            ui.label(tr!("Set a project folder or link an existing checkout.", "请设置课题目录，或挂接已有工程。"));
        }
        for &path in paths {
            let role = if path == prefs.locations.root { tr!("Project", "课题") }
                else if path == prefs.locations.code { tr!("Code", "代码") }
                else { tr!("Linked", "已挂接") };
            let active = Some(path) == self.selected.as_deref();
            let label = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            let response = kit::nav_row(ui, active, if active { icons::FOLDER_OPEN } else { icons::FOLDER }, &label, Some(role));
            if response.on_hover_text(path.display().to_string()).clicked() && !active { self.select(Some(path)); }
        }
    }

    fn content(&mut self, ui: &mut Ui, cx: &Desk, prefs: &Project) -> Option<Intent> {
        let mut action = None;
        Frame::NONE.inner_margin(14).corner_radius(10).stroke(egui::Stroke::new(1., ui.visuals().widgets.noninteractive.bg_stroke.color))
            .fill(ui.visuals().faint_bg_color).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::icon(icons::GIT_BRANCH));
                    ui.label(kit::emphasis(tr!("Git · Read only", "Git · 只读"), 15.));
                });
                if let Some(path) = &self.selected {
                    ui.add(Label::new(RichText::new(path.display().to_string()).monospace()).wrap().selectable(true));
                }
                ui.label(tr!("Read local HEAD, recent commits and changed paths. No network, checkout or index update.", "读取本地 HEAD、近期提交和变更路径。不联网、不切换分支、不更新索引。"));
                    if let Some(review) = &self.git_review {
                        ui.separator();
                        ui.label(kit::emphasis(tr!("Verify your Git installation", "核对 Git 安装位置"), 14.));
                        ui.add(Label::new(RichText::new(review.executable().display().to_string()).monospace()).wrap().selectable(true));
                        ui.add(Label::new(RichText::new(format!("SHA-256  {}", review.digest())).monospace().small()).wrap().selectable(true));
                        ui.label(tr!("Only continue if you trust this installation. Runs local git status and git log once.", "仅在信任此安装时继续。只执行一次本地 git status 和 git log。"));
                    }
                ui.add_space(4.);
                ui.horizontal_wrapped(|ui| {
                    if let Some(folder) = self.selected.as_deref() && self.pending.is_none() && self.review.is_none() {
                        if self.git_review.is_some() {
                            if kit::primary(ui, icons::GIT_BRANCH, tr!("Trust and inspect once", "信任并检查一次")).clicked() {
                                let review = self.git_review.take().expect("visible Git review");
                                self.begin(review.approve(cx, prefs, folder, ui.ctx()));
                            } else if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
                                self.git_review = None;
                            }
                        } else {
                            let label = if self.snapshot.is_some() { tr!("Refresh", "刷新") } else { tr!("Inspect checkout", "检查仓库") };
                            if kit::primary(ui, icons::ARROWS_CLOCKWISE, label).clicked() {
                                self.begin(bridge::inspect(cx, prefs, folder, ui.ctx()));
                            }
                        }
                    }
                    if self.pending.is_some() {
                        ui.spinner();
                        ui.label(tr!("Checking local Git…", "正在检查本地 Git…"));
                        if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() { self.pending = None; }
                    }
                    if kit::action(ui, icons::GIT_BRANCH, tr!("Import Git…", "从 Git 导入…")).clicked() {
                        action = Some(Intent::ImportGit(None));
                    }
                });
            });
        if self.selected.is_none() && kit::action(ui, icons::LINK, tr!("Link code folder", "挂接已有工程")).clicked() {
            action = Some(Intent::AttachProject);
        }
        if let Some(error) = &self.error { ui.colored_label(ui.visuals().error_fg_color, error); }
        if let Some(snapshot) = &self.snapshot { repository(ui, snapshot, &mut self.changes); }
        action
    }

    fn begin(&mut self, result: Result<Job>) {
        self.error = None;
        self.snapshot = None;
        match result {
            Ok(job) => self.pending = Some(job),
            Err(error) => self.error = Some(error.to_string()),
        }
    }


    fn poll(&mut self, cx: &mut Desk) {
        let Some(reply) = self.pending.as_mut().and_then(Job::poll) else { return };
        self.pending = None;
        match reply {
            Ok(Reply::Review(review)) => self.review = Some(review),
            Ok(Reply::GitReview(review)) => self.git_review = Some(review),
            Ok(Reply::Inspected(report)) => self.snapshot = Some(report),
            Ok(Reply::Dispatched) => {
                cx.status(tr!("Launch request sent to Tern.", "已向 Tern 发出启动请求。"));
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// The file picker owns selection. Only the current project data page can present this request.
    pub(super) fn asset(&mut self, cx: &mut Desk, path: PathBuf, sha: rd_core::Revision) {
        *self = Self { key: cx.key(), page: Page::Asset, asset: Some((path, sha)), ..Default::default() };
    }

    pub(super) fn overlay(&mut self, ctx: &Context, cx: &mut Desk, prefs: &Project) {
        if self.page != Page::Asset { return; }
        if self.key != cx.key() || !cx.has_project() { *self = Self::default(); return; }
        if let Some(asset) = self.asset.take() {
            self.begin(tern::project_pin(cx).and_then(|pin| bridge::prepare(cx, prefs, asset, pin, ctx)));
        }
        self.poll(cx);
        if self.review.is_some() {
            self.confirm(ctx, cx, prefs);
        } else if self.pending.is_some() || self.error.is_some() {
            let result = approval::modal(ctx, egui::Id::unique(("study-asset-progress", &self.key)), false).show(ctx, |ui| {
                ui.set_width(approval::content_width(ctx, false));
                kit::heading(ui, icons::ARROW_SQUARE_OUT, tr!("Open in Tern", "在 Tern 中打开"));
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    if kit::action(ui, icons::SLIDERS_HORIZONTAL, tr!("Set up Tern", "配置 Tern")).clicked() {
                        cx.emit(Intent::OpenExtensions);
                        return true;
                    }
                } else {
                    ui.horizontal_wrapped(|ui| { ui.spinner(); ui.label(tr!("Checking file and application…", "正在核对文件和程序…")); });
                }
                kit::action(ui, icons::X, if self.pending.is_some() { tr!("Cancel", "取消") } else { tr!("Close", "关闭") }).clicked()
            });
            if result.inner || result.should_close() { *self = Self::default(); }
        }
    }

    fn confirm(&mut self, ctx: &Context, cx: &Desk, prefs: &Project) {
        let Some(review) = self.review.as_ref() else { return; };
        let id = egui::Id::unique(("study-handoff", review.plan.scope().task_id));
        let modal = approval::modal(ctx, id, false).show(ctx, |ui| {
            ui.set_width(approval::content_width(ctx, false));
            if self.page == Page::Asset {
                ui.label(tr!("Open a file tab in Tern. No cells or SQL will be submitted. External tools have their own permissions.", "在 Tern 打开文件标签页。不提交单元格或 SQL；外部工具具有独立权限。"));
            }
            approval::show(ui, review.plan.effect(), "")
        });
        match modal.inner.or_else(|| modal.should_close().then_some(Decision::Reject)) {
            Some(Decision::Approve) => {
                let review = self.review.take().expect("visible review");
                self.begin(tern::project_pin(cx).and_then(|pin| review.approve(cx, prefs, pin, ctx)));
            }
            Some(Decision::Reject) => self.review = None,
            None => {}
        }
    }
}

fn repository(ui: &mut Ui, snapshot: &Snapshot, changes: &mut bool) {
    ui.add_space(8.);
    ui.horizontal_wrapped(|ui| {
        ui.label(kit::icon(icons::GIT_BRANCH));
        ui.label(kit::emphasis(&snapshot.branch, 16.));
        if let Some(id) = &snapshot.head {
            ui.monospace(&id[..12]).on_hover_text(id);
            if kit::tool(ui, icons::COPY, tr!("Copy HEAD", "复制 HEAD")).clicked() { ui.ctx().copy_text(id.clone()); }
        } else { ui.weak(tr!("No commits yet", "尚无提交")); }
    });
    ui.horizontal_wrapped(|ui| {
        if kit::choice(ui, !*changes, icons::CLOCK_COUNTER_CLOCKWISE, &trf!("History · {}", "提交记录 · {}", snapshot.commits.len())).clicked() { *changes = false; }
        if kit::choice(ui, *changes, icons::FILE_TEXT, &trf!("Changes · {}", "变更 · {}", snapshot.total)).clicked() { *changes = true; }
    });
    ui.separator();
    if *changes {
        kit::muted(ui, tr!("Index / worktree · M modified, A added, D removed, U conflict, ?? untracked. Submodules excluded.", "索引 / 工作区 · M 修改、A 新增、D 删除、U 冲突、?? 未跟踪。不含子模块。"));
        if snapshot.total == 0 { ui.label(tr!("No changed paths in this snapshot.", "本次检查未发现变更路径。")); }
        if snapshot.total > snapshot.changes.len() { ui.label(tr!("Showing the first 500 paths.", "仅显示前 500 条路径。")); }
        for change in &snapshot.changes {
            ui.horizontal(|ui| {
                ui.monospace(&change.status);
                if let Some(path) = change.path.as_deref() {
                    if kit::tool(ui, icons::COPY, tr!("Copy relative path", "复制相对路径")).clicked() {
                        ui.ctx().copy_text(path.to_owned());
                    }
                    ui.add(Label::new(path).truncate()).on_hover_text(path);
                } else {
                    ui.weak(tr!("[private path hidden]", "[已隐藏隐私路径]"));
                }
            });
        }
    } else {
        kit::muted(ui, tr!("Up to 24 local commits · Copy a hash to reference a revision.", "最近 24 条本地提交 · 复制哈希以引用对应版本。"));
        for commit in &snapshot.commits {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(&commit.id[..10]).on_hover_text(&commit.id);
                ui.weak(&commit.date);
                if kit::tool(ui, icons::COPY, tr!("Copy commit hash", "复制提交哈希")).clicked() { ui.ctx().copy_text(commit.id.clone()); }
            });
            ui.add(Label::new(&commit.subject).wrap().selectable(true));
            ui.separator();
        }
    }
}
