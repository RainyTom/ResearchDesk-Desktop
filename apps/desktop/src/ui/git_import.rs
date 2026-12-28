use crate::desk::Desk;
use egui::{Context, TextEdit};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct Dialog {
    visible: bool,
    paper: Option<rd_core::PaperId>,
    scope_key: String,
    repo: String,
    folder: String,
    prepared: Option<crate::flow::git_import::Import>,
    pending: Option<tokio::sync::oneshot::Receiver<rd_core::Result<String>>>,
    cancel: Option<tokio_util::sync::CancellationToken>,
    cancelling: bool,
    error: Option<String>,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }
}

impl Dialog {
    pub(crate) fn open(&mut self, cx: &mut Desk, paper: Option<rd_core::PaperId>) {
        if self.pending.is_some() {
            return;
        }
        self.stop_pending(false);
        self.error = None;
        self.paper = paper;
        self.scope_key = cx.key();
        self.visible = true;
        self.repo.clear();
        self.folder.clear();
        if let Some(id) = paper {
            match crate::flow::baselines::code(cx, id) {
                Ok(Some(existing)) => self.repo = existing.repo,
                Ok(None) => {}
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.visible
    }
    fn stop_pending(&mut self, keep_prepared: bool) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        self.pending = None;
        self.cancel = None;
        self.cancelling = false;
        if !keep_prepared {
            self.prepared = None;
        }
    }
    fn invalidate_scope(&mut self, cx: &Desk) -> bool {
        if self.scope_key.is_empty() || self.scope_key == cx.key() {
            return false;
        }
        self.stop_pending(false);
        self.scope_key.clear();
        self.visible = false;
        self.paper = None;
        self.repo.clear();
        self.folder.clear();
        self.error = Some(
            rd_core::tr!(
                "Workspace or project changed; inspect again.",
                "工作区或项目已变更，请重新检查。"
            )
            .to_owned(),
        );
        true
    }
    fn inspect(&mut self, cx: &mut Desk) {
        if self.invalidate_scope(cx) {
            return;
        }
        self.error = None;
        self.prepared = None;
        let repo = self.repo.trim().to_owned();
        let target = PathBuf::from(self.folder.trim());
        if repo.is_empty() || target.as_os_str().is_empty() {
            self.error = Some(
                rd_core::tr!(
                    "Enter a repository URL and a local folder.",
                    "请输入仓库 URL 和本地文件夹。"
                )
                .to_owned(),
            );
            return;
        }
        self.repo.clone_from(&repo);
        self.folder = target.display().to_string();
        match crate::flow::git_import::prepare(cx, &repo, &target) {
            Ok(prepared) => {
                self.repo = prepared.repo.clone();
                self.prepared = Some(prepared);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
    fn start_clone(&mut self, cx: &mut Desk, ctx: &Context) {
        if self.pending.is_some() || self.invalidate_scope(cx) {
            return;
        }
        let matches = self.prepared.as_ref().is_some_and(|prepared| {
            prepared.repo == self.repo.trim()
                && prepared
                    .target
                    .parent()
                    .is_some_and(|parent| parent == std::path::Path::new(self.folder.trim()))
        });
        if !matches {
            self.prepared = None;
            return;
        }
        self.error = None;
        self.cancelling = false;
        let cancel = tokio_util::sync::CancellationToken::new();
        self.cancel = Some(cancel.clone());
        let result = if let Some(prepared) = self.prepared.as_mut() {
            prepared.start(cx, ctx, cancel)
        } else {
            self.cancel = None;
            return;
        };
        match result {
            Ok(receiver) => self.pending = Some(receiver),
            Err(error) => {
                self.cancel = None;
                self.error = Some(error.to_string());
            }
        }
    }
    pub(crate) fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        if !self.visible {
            return;
        }
        if self.invalidate_scope(cx) {
            return;
        }
        let Some(receiver) = self.pending.as_mut() else {
            return;
        };
        enum Outcome {
            Pending,
            Done(String),
            Failed(String),
            Disconnected,
        }
        let outcome = match receiver.try_recv() {
            Ok(Ok(sha)) => Outcome::Done(sha),
            Ok(Err(error)) => Outcome::Failed(error.to_string()),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Outcome::Pending,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Outcome::Disconnected,
        };
        match outcome {
            Outcome::Pending => return,
            Outcome::Failed(message) => {
                self.pending = None;
                self.cancel = None;
                self.cancelling = false;
                self.error = Some(message);
            }
            Outcome::Disconnected => {
                let message = if self.cancelling {
                    rd_core::tr!("Clone cancelled.", "克隆已取消。")
                } else {
                    rd_core::tr!("Clone task ended without a result.", "克隆任务未返回结果。")
                };
                self.pending = None;
                self.cancel = None;
                self.cancelling = false;
                self.error = Some(message.to_owned());
            }
            Outcome::Done(sha) => {
                self.pending = None;
                self.cancel = None;
                self.cancelling = false;
                let Some(prepared) = self.prepared.take() else {
                    self.error = Some(
                        rd_core::tr!(
                            "No inspected repository is available.",
                            "没有可用的已检查仓库。"
                        )
                        .to_owned(),
                    );
                    return;
                };
                let target = prepared.target.clone();
                let target_text = target.display().to_string();
                match self.paper {
                    Some(id) => {
                        let repo = prepared.repo.clone();
                        let implementation = crate::flow::baselines::Implementation {
                            repo,
                            revision: sha,
                            checkout: Some(target),
                        };
                        match crate::flow::baselines::set_code(cx, id, &implementation) {
                            Ok(_) => {
                                cx.status(rd_core::trf!(
                                    "Repository cloned to {} and linked to the paper.",
                                    "仓库已克隆到 {} 并关联到论文。",
                                    target_text
                                ));
                                crate::ui::baseline::invalidate(ctx, cx, id);
                                self.visible = false;
                            }
                            Err(error) => {
                                self.error = Some(error.to_string());
                            }
                        }
                    }
                    None => {
                        cx.emit(crate::desk::Intent::AttachCheckout(target.clone()));
                        cx.status(rd_core::trf!(
                            "Repository cloned to {}. Linking it to the project…",
                            "仓库已下载到 {}，正在关联课题。",
                            target.display()
                        ));
                        self.visible = false;
                    }
                }
            }
        }
    }
    pub(crate) fn show(&mut self, ctx: &Context, cx: &mut Desk) {
        if !self.visible {
            return;
        }
        if self.invalidate_scope(cx) {
            return;
        }
        if self.pending.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop_pending(false);
            self.visible = false;
            return;
        }
        let width = crate::ui::approval::content_width(ctx, false);
        let workspace = cx.workspace_id.to_string();
        let project = cx.project_id.to_string();
        let pending = self.pending.is_some();
        let paper_label = match &self.paper {
            Some(id) => cx
                .papers
                .iter()
                .find(|p| p.id == *id)
                .map(|p| p.title.clone())
                .unwrap_or_default(),
            None => rd_core::tr!(
                "No paper selected; the checkout will be attached to the current project.",
                "未选择论文；检出目录将附加到当前项目。"
            )
            .to_owned(),
        };
        let destination = self.prepared.as_ref().map_or_else(
            || self.folder.clone(),
            |prepared| prepared.target.display().to_string(),
        );
        let busy_text = if self.cancelling {
            rd_core::tr!("Cancelling clone...", "正在取消克隆...").to_owned()
        } else {
            rd_core::trf!(
                "Cloning repository into {}...",
                "正在将仓库克隆到 {}...",
                destination
            )
        };
        let mut inspect = false;
        let mut clone = false;
        let mut browse = false;
        let mut cancel_clone = false;
        let mut close = false;
        let modal_response = crate::ui::approval::modal(
            ctx,
            egui::Id::unique(("git-import", workspace, project)),
            false,
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            crate::ui::kit::heading(
                ui,
                crate::ui::kit::icons::GIT_BRANCH,
                rd_core::tr!("Import Git repository", "导入 Git 仓库"),
            );
            ui.label(rd_core::tr!(
                "Public HTTPS repositories only. A new subfolder will be created.",
                "仅限公开 HTTPS 仓库，将创建新的子目录。"
            ));
            if let Some(error) = &self.error {
                ui.label(egui::RichText::new(error.as_str()).color(ui.visuals().error_fg_color));
            }
            ui.label(paper_label.as_str());
            ui.separator();
            ui.label(rd_core::tr!("Repository URL", "仓库 URL"));
            let repo_response = ui.add_enabled(
                !pending,
                TextEdit::singleline(&mut self.repo)
                    .hint_text(rd_core::tr!("Repository URL", "仓库 URL"))
                    .desired_width(width),
            );
            if repo_response.changed() {
                self.prepared = None;
            }
            ui.label(rd_core::tr!("Local folder", "本地文件夹"));
            let folder_response = ui.add_enabled(
                !pending,
                TextEdit::singleline(&mut self.folder)
                    .hint_text(rd_core::tr!("Local folder path", "本地文件夹路径"))
                    .desired_width(width),
            );
            if folder_response.changed() {
                self.prepared = None;
            }
            let browse_response = ui
                .add_enabled_ui(!pending, |ui| {
                    crate::ui::kit::action(
                        ui,
                        crate::ui::kit::icons::FOLDER_OPEN,
                        rd_core::tr!("Browse", "浏览"),
                    )
                })
                .inner;
            if browse_response.clicked() {
                browse = true;
            }
            let can_inspect =
                !pending && !self.repo.trim().is_empty() && !self.folder.trim().is_empty();
            let inspect_response = ui
                .add_enabled_ui(can_inspect, |ui| {
                    crate::ui::kit::action(
                        ui,
                        crate::ui::kit::icons::MAGNIFYING_GLASS,
                        rd_core::tr!("Inspect", "检查"),
                    )
                })
                .inner;
            if inspect_response.clicked() {
                inspect = true;
            }
            if let Some(prepared) = &self.prepared {
                ui.label(rd_core::trf!(
                    "Destination: {}",
                    "目标位置：{}",
                    prepared.target.display()
                ));
                if self.paper.is_some() {
                    ui.label(rd_core::tr!(
                        "The paper's code link will use the downloaded commit. Existing project baselines stay pinned.",
                        "论文的代码关联将指向下载的提交。已固定的课题基线不变。"
                    ));
                }
                ui.label(rd_core::tr!(
                    "Downloads the current revision. No installation, submodules or scripts.",
                    "仅下载当前版本，不安装依赖、不拉取子模块、不执行仓库脚本。"
                ));
            }
            if pending {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(busy_text.as_str());
                });
            } else if self.prepared.is_some() {
                let clone_response = crate::ui::kit::primary(
                    ui,
                    crate::ui::kit::icons::GIT_BRANCH,
                    rd_core::tr!("Clone repository", "克隆仓库"),
                );
                if clone_response.clicked() {
                    clone = true;
                }
            }
            ui.separator();
            if pending {
                if crate::ui::kit::action(
                    ui,
                    crate::ui::kit::icons::X,
                    rd_core::tr!("Cancel clone", "取消克隆"),
                )
                .clicked()
                {
                    cancel_clone = true;
                }
            } else if crate::ui::kit::action(
                ui,
                crate::ui::kit::icons::X,
                rd_core::tr!("Close", "关闭"),
            )
            .clicked()
            {
                close = true;
            }
        });
        if !pending && modal_response.should_close() {
            close = true;
        }
        if close {
            self.stop_pending(false);
            self.visible = false;
            return;
        }
        if cancel_clone {
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
            self.cancelling = true;
        }
        if browse && !pending {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                let text = path.display().to_string();
                if text != self.folder {
                    self.folder = text;
                    self.prepared = None;
                }
            }
        }
        if inspect {
            self.inspect(cx);
        }
        if clone {
            self.start_clone(cx, ctx);
        }
    }
}
