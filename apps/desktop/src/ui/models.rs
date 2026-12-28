//! Native model center. The panel never stores secrets in persistence, history or approval state.
mod harnesses;
mod pages;
mod translation;

use crate::{
    desk::{Desk, Intent},
    flow::models::{self, Engine, ModelRoute, Operation, Outcome},
    ui::kit::{self, icons},
};
use egui::{Context, Ui};
use rd_core::{
    Decision, DeskError, Effect, ProposalId, ProviderId, ProviderKind, Purpose, Result, Scope, tr,
};
use rd_models::{PendingStart, Provider, catalog::Progress};
use translation::{Follow, Translation};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Harnesses,
    Loopback,
    Cloud,
    Routes,
}

impl Page {
    fn for_provider(kind: ProviderKind) -> Option<Self> {
        match kind {
            ProviderKind::ManagedGguf => None,
            ProviderKind::LocalEndpoint => Some(Self::Loopback),
            ProviderKind::OpenAiChat | ProviderKind::AnthropicMessages => Some(Self::Cloud),
        }
    }
}

struct Work {
    scope: Scope,
    generation: u64,
    title: fn() -> &'static str,
    cancellable: bool,
    downloading: Option<rd_models::catalog::TranslationPreset>,
    follow: Follow,
    loading: bool,
    cancel: CancellationToken,
    progress: watch::Receiver<Progress>,
    finished: oneshot::Receiver<Result<Outcome>>,
}

struct Review {
    scope: Scope,
    proposal: ProposalId,
    pending: PendingStart,
    model: String,
    cpu_only: bool,
}

fn general_confirmation(ui: &mut Ui, model: &str, cpu_only: bool) -> Option<Decision> {
    let height = (ui.available_height() - 40.).max(0.);
    egui::ScrollArea::vertical()
        .min_scrolled_height(0.)
        .max_height(height)
        .show(ui, |ui| {
            ui.add(egui::Label::new(kit::emphasis(model, 18.)).wrap());
            ui.label(tr!("Start this local model for chat and other AI roles?", "为对话等通用 AI 用途启动此本地模型？"));
            ui.label(if cpu_only {
                tr!("Local engine · CPU only", "本地引擎 · 仅 CPU")
            } else {
                tr!("Local engine · GPU preferred, CPU if unavailable", "本地引擎 · 优先使用 GPU，不可用时使用 CPU")
            });
            ui.label(tr!(
                "The model uses memory and a temporary port on this computer only. Stopping the model frees both.",
                "模型会占用内存，并临时使用一个仅本机可访问的端口。停止模型后会释放这些资源。"
            ));
        });
    ui.add_space(4.);
    ui.horizontal(|ui| {
        if kit::primary(ui, icons::PLAY, tr!("Start", "启动")).clicked() {
            Some(Decision::Approve)
        } else if kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked() {
            Some(Decision::Reject)
        } else {
            None
        }
    }).inner
}

/// Shared shell panel. Background tasks use bounded, single-result channels and coalesced progress.
#[derive(Default)]
pub struct Panel {
    page: Page,
    reveal_default: bool,
    harness_browser: harnesses::Browser,
    engine: Option<Engine>,
    generation: u64,
    work: Option<Work>,
    review: Option<Review>,
    load_failed: bool,
    service_edits: pages::ServiceEdits,
    notice: String,
    error: bool,
    draft: Option<Provider>,
    catalogs: pages::Catalogs,
    model_input: String,
    secret: String,
    removing_key: bool,
    translation: Translation,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(work) = &self.work {
            work.cancel.cancel();
        }
    }
}

fn status(operation: &Operation) -> fn() -> &'static str {
    match operation {
        Operation::Load(_) => || tr!("Loading model settings…", "正在载入模型设置"),
        Operation::Save(_) | Operation::Enable(..) | Operation::SetModel(..) | Operation::Select(..) => || tr!("Saving settings…", "正在保存设置"),
        Operation::ChangeKey(..) => || tr!("Waiting for requests to finish before updating Windows credentials…", "正在等待已有请求完成并更新 Windows 凭据"),
        Operation::ImportTranslation => || tr!("Reading local model…", "正在读取本地模型"),
        Operation::DownloadTranslation(..) => || tr!("Downloading…", "正在下载"),
        Operation::PrepareGeneral(_) => || tr!("Checking the local AI model…", "正在检查通用 AI 模型"),
        Operation::StartGeneral(..) => || tr!("Starting the local AI model…", "正在启动通用 AI 模型"),
        Operation::StopGeneral(_) => || tr!("Stopping after the current request…", "等待当前请求完成后停止通用 AI 模型"),
    }
}

impl Panel {
    fn tell(&mut self, text: impl Into<String>, error: bool) {
        self.notice = text.into();
        self.error = error;
    }

    fn reset_entry(&mut self) {
        self.secret = String::new();
        self.removing_key = false;
        self.model_input.clear();
    }

    fn select_provider(&mut self, provider: Provider) {
        self.flush_service();
        self.service_edits = Default::default();
        self.reset_entry();
        self.page = Page::for_provider(provider.kind).expect("API service");
        self.draft = Some(provider);
    }

    fn begin(&mut self, op: Operation, ctx: &Context, cx: &Desk) {
        self.begin_then(op, Follow::None, ctx, cx);
    }

    fn begin_then(&mut self, op: Operation, follow: Follow, ctx: &Context, cx: &Desk) {
        if self.work.is_some() || self.review.is_some() {
            return;
        }
        let scope = match &op {
            Operation::StartGeneral(_, permit) | Operation::Enable(_, _, permit) => permit.scope().clone(),
            _ => cx.scope(),
        };
        let (done, finished) = oneshot::channel();
        let (meter, progress) = watch::channel(Progress::default());
        let cancel = CancellationToken::new();
        self.work = Some(Work {
            scope,
            generation: self.generation,
            title: status(&op),
            cancellable: matches!(
                &op,
                Operation::ImportTranslation
                    | Operation::DownloadTranslation(..)
                    | Operation::PrepareGeneral(_)
                    | Operation::StartGeneral(..)
            ),
            loading: matches!(&op, Operation::Load(_)),
            downloading: match &op {
                Operation::DownloadTranslation(preset, _) => Some(*preset),
                _ => None,
            },
            follow,
            cancel: cancel.clone(),
            progress,
            finished,
        });
        let engine = cx.engine.clone();
        let ctx = ctx.clone();
        let repaint = ctx.clone();
        let report = move |p: Progress| {
            if meter.send_if_modified(|last| {
                if last.total != p.total
                    || last.verifying != p.verifying
                    || p.bytes == p.total
                    || p.bytes.abs_diff(last.bytes) >= 2 * 1024 * 1024
                {
                    *last = p;
                    true
                } else {
                    false
                }
            }) {
                repaint.request_repaint();
            }
        };
        cx.runtime.spawn(async move {
            let result = models::run(engine, op, cancel, report).await;
            let _ = done.send(result);
            ctx.request_repaint();
        });
        self.notice.clear();
    }

    fn review(&mut self, ui: &mut Ui, cx: &Desk) {
        let Some(review) = &self.review else { return };
        let decision = ui.push_id(review.proposal, |ui| {
            general_confirmation(ui, &review.model, review.cpu_only)
        }).inner;
        let Some(decision) = decision else { return };
        let review = self.review.take().expect("visible proposal");
        match cx.gate.decide(review.proposal, decision) {
            Ok(Some(permit)) => {
                self.begin(Operation::StartGeneral(review.pending, permit), ui.ctx(), cx);
            }
            Ok(None) => self.notice.clear(),
            Err(err) => self.tell(err.to_string(), true),
        }
    }

    fn cancel_review(&mut self, cx: &Desk) {
        if let Some(review) = self.review.take() {
            cx.gate.cancel(review.scope.task_id);
        }
    }

    /// A background download may finish after navigation, but cannot change the translator.
    /// General AI launch approvals also belong to the page that requested them.
    pub(crate) fn leave_page(&mut self, cx: &Desk) {
        self.reveal_default = true;
        self.flush_service();
        self.cancel_review(cx);
        self.translation.pick = None;
        self.removing_key = false;
        self.secret = String::new();
        if let Some(work) = &mut self.work {
            work.follow.detach();
        }
        if !self.load_failed {
            self.notice.clear();
        }
    }

    fn apply(&mut self, outcome: Outcome, follow: Follow, ctx: &Context, cx: &mut Desk) {
        match outcome {
            Outcome::Ready(engine) => {
                let mut activity = engine.activity();
                let ctx = ctx.clone();
                cx.runtime.spawn(async move {
                    while activity.changed().await.is_ok() {
                        ctx.request_repaint();
                    }
                });
                self.engine = Some(engine.clone());
                cx.engine = Some(engine);
                self.load_failed = false;
            }
            Outcome::Updated(selected, text) => match follow {
                Follow::Use => {
                    // Rebuild the preview from the saved global assignment.
                    self.translation.pick = None;
                    self.notice.clear();
                }
                _ => {
                    if let (Some(id), Some(engine)) = (selected, &cx.engine)
                        && let Ok(p) = engine.registry().provider(id)
                        && p.weights.is_none()
                    {
                        if self.draft.as_ref().is_some_and(|d| {
                            d.id == id && d.base_url == p.base_url && d.workspace == p.workspace
                        }) {
                            self.draft = Some(p.clone());
                            self.model_input.clear();
                            self.removing_key = false;
                        } else if !matches!(follow, Follow::Detached) {
                            self.select_provider(p.clone());
                        }
                    }
                    if !matches!(follow, Follow::Detached) {
                        self.tell(text, false);
                    }
                }
            },
            Outcome::Acquired(id) => self.acquired(id, follow, ctx, cx),
            Outcome::GeneralPrepared(id, pending) => {
                if cx.models_visible && self.page == Page::Routes && matches!(follow, Follow::None)
                    && let Some(engine) = &cx.engine
                {
                    let registry = engine.registry();
                    let model = match registry.provider(id) {
                        Ok(p) if pages::shared_general(p) => p.label.clone(),
                        Ok(_) => return,
                        Err(error) => return self.tell(error.to_string(), true),
                    };
                    let scope = cx.scope();
                    let proposal = cx.gate.stage(scope.clone(), Effect::Run(pending.launch().clone()));
                    self.review = Some(Review {
                        scope, proposal, pending, model, cpu_only: engine.cpu_only(),
                    });
                }
            }
        }
    }

    /// Cancel private work and clear drafts and approvals on a scope change.
    pub fn receive(&mut self, msg: Intent, cx: &mut Desk) {
        if !matches!(msg, Intent::Changed) {
            return;
        }
        self.flush_service();
        self.generation = self.generation.wrapping_add(1);
        self.cancel_review(cx);
        if let Some(work) = &self.work {
            work.cancel.cancel();
            cx.gate.cancel(work.scope.task_id);
        }
        self.reset_entry();
        self.translation = Translation::default();
        self.draft = None;
        self.notice.clear();
        self.service_edits = Default::default();
        self.load_failed = false;
        if self.engine.as_ref().is_some_and(|e| e.shares_store(&cx.store)) {
            cx.engine = self.engine.clone();
        } else {
            self.engine = None;
            self.catalogs = Default::default();
            cx.engine = None;
        }
    }

    /// Drain bounded updates even when the model center is not the selected page.
    pub fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        if !cx.models_visible {
            self.cancel_review(cx);
            self.removing_key = false;
            if !self.secret.is_empty() {
                self.secret = String::new();
            }
        }
        let finished = self
            .work
            .as_mut()
            .and_then(|work| match work.finished.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Empty) => None,
                Err(oneshot::error::TryRecvError::Closed) => Some(Err(DeskError::Unavailable(
                    tr!("Model task interrupted. Try again.", "模型后台任务中断，请重试").into(),
                ))),
            });
        if let Some(result) = finished {
            let mut work = self.work.take().expect("pending job");
            if work.generation == self.generation
                && work.scope.workspace_id == cx.workspace_id
                && work.scope.project_id == cx.project_id
            {
                if work.cancel.is_cancelled() {
                    work.follow.detach();
                }
                if let Some(preset) = work.downloading {
                    self.translation.paused[preset as usize] = matches!(result, Err(DeskError::Cancelled));
                }
                match result {
                    Ok(outcome) => self.apply(outcome, work.follow, ctx, cx),
                    Err(DeskError::Cancelled) => {}
                    Err(error) => {
                        self.load_failed = work.loading;
                        self.tell(error.to_string(), true);
                        if !cx.models_visible {
                            cx.status(&self.notice);
                        }
                    }
                }
            }
        }
        if cx.engine.is_none() && self.work.is_none() && !self.load_failed {
            self.begin(Operation::Load(cx.store.clone()), ctx, cx);
        }
        self.tick_service_edits(ctx, std::time::Instant::now());
        self.tick_catalogs(ctx, cx);
    }

    fn feedback(&mut self, ui: &mut Ui, cx: &Desk) {
        if let Some(work) = &mut self.work {
            let progress = *work.progress.borrow();
            // Reserve the cancel control first, even when the operation title has to elide.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 28.),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                if work.cancellable {
                    let (glyph, verb) = if work.downloading.is_some() {
                        (icons::PAUSE, tr!("Pause", "暂停"))
                    } else {
                        (icons::X, tr!("Cancel", "取消"))
                    };
                    if ui
                        .add_enabled_ui(!work.cancel.is_cancelled(), |ui| {
                            kit::action(ui, glyph, verb)
                        })
                        .inner
                        .clicked()
                    {
                        work.follow.detach();
                        work.cancel.cancel();
                        cx.gate.cancel(work.scope.task_id);
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spinner();
                    let status = if progress.verifying {
                        tr!("Verifying the model file…", "正在校验模型文件")
                    } else {
                        (work.title)()
                    };
                    let caption = match work.downloading {
                        Some(preset) => format!("{} · {status}", preset.name()),
                        None => status.to_owned(),
                    };
                    ui.add(egui::Label::new(caption).truncate());
                });
            });
            if progress.total > 0 {
                let fraction = progress.bytes as f32 / progress.total as f32;
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(ui.available_width()).desired_height(19.)
                        .text(format!("{:.1}%   ·   {} / {}", fraction * 100., translation::size(progress.bytes), translation::size(progress.total))),
                );
            }
        } else if !self.notice.is_empty() {
            if self.error {
                ui.colored_label(ui.visuals().error_fg_color, &self.notice);
            } else {
                ui.label(&self.notice);
            }
        }
    }

    fn ready(&mut self, ui: &mut Ui, cx: &Desk, title: &str) -> Option<Engine> {
        let Some(engine) = cx.engine.clone() else {
            kit::heading(ui, icons::CPU, title);
            self.feedback(ui, cx);
            if self.load_failed
                && kit::action(ui, icons::ARROWS_CLOCKWISE, tr!("Reload settings", "重新载入设置")).clicked()
            {
                self.load_failed = false;
                self.begin(Operation::Load(cx.store.clone()), ui.ctx(), cx);
            }
            return None;
        };
        Some(engine)
    }

    /// Translation is a global preference, edited only on this settings page.
    pub fn show_translation(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(engine) = self.ready(ui, cx, tr!("Translation", "翻译")) else { return };
        self.translation(ui, cx, &engine);
    }

    pub(crate) fn manage_harnesses(&mut self) {
        if self.page != Page::Harnesses {
            self.flush_service();
            self.page = Page::Harnesses;
        }
    }

    /// Central page includes every action, so a collapsed side panel cannot hide a required step.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        // If the header wraps on a short pane, keep setup and all account actions reachable.
        let reveal = std::mem::take(&mut self.reveal_default);
        if self.review.is_none() && (ui.available_height() < 410. || ui.available_width() < 480.) {
            let mut scroll = egui::ScrollArea::vertical().id_salt(("model-center-compact", self.page))
                .min_scrolled_height(0.).auto_shrink([false, true]);
            if reveal { scroll = scroll.vertical_scroll_offset(0.); }
            scroll.show(ui, |ui| self.contents(ui, cx, true));
        } else {
            self.contents(ui, cx, false);
        }
    }

    fn contents(&mut self, ui: &mut Ui, cx: &mut Desk, compact: bool) {
        let title = tr!("Models & API", "模型与 API");
        ui.label(kit::emphasis(title, 19.));
        ui.add_space(8.);
        if self.review.is_some() {
            self.review(ui, cx);
            return;
        }
        ui.add_enabled_ui(self.work.is_none(), |ui| {
            self.assistant_default(ui, cx);
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| {
                for (page, glyph, label) in [
                    (Page::Harnesses, icons::TERMINAL, tr!("Local tools", "本机工具")),
                    (Page::Cloud, icons::CLOUD, tr!("Providers", "上游服务")),
                    (Page::Loopback, icons::PLUG, tr!("Local API", "本机接口")),
                    (Page::Routes, icons::SLIDERS_HORIZONTAL, tr!("Model roles", "用途与课题")),
                ] {
                    if kit::choice(ui, self.page == page, glyph, label).clicked() && self.page != page {
                        self.flush_service();
                        self.page = page;
                    }
                }
            });
        });
        ui.separator();
        if self
            .draft
            .as_ref()
            .is_none_or(|p| Page::for_provider(p.kind) != Some(self.page))
        {
            self.secret = String::new();
            self.removing_key = false;
        }
        let engine = if self.page == Page::Harnesses {
            if self.load_failed && cx.engine.is_none() {
                let _ = self.ready(ui, cx, title);
            } else if self.error {
                self.feedback(ui, cx);
            }
            None
        } else {
            let Some(engine) = self.ready(ui, cx, title) else { return };
            self.feedback(ui, cx);
            Some(engine)
        };
        let scroll = egui::ScrollArea::vertical().id_salt(("model-center", self.page));
        let mut body = |ui: &mut Ui| {
            if let Some(engine) = &engine {
                ui.add_enabled_ui(self.work.is_none(), |ui| match self.page {
                    Page::Loopback | Page::Cloud => self.services(ui, cx, engine),
                    Page::Routes => self.routes(ui, cx, engine),
                    Page::Harnesses => unreachable!(),
                });
            } else {
                self.harnesses(ui, cx);
            }
        };
        if compact { body(ui); } else { scroll.show(ui, body); }
    }
}
