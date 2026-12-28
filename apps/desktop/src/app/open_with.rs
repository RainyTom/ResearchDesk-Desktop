//! Choosing or remembering an app is not permission to launch it.
use super::{Confirmation, Pending, Popup, Workbench};
use crate::{
    desk::Desk,
    flow::tools::{self, OpenAdapter, OpenApp, ToolPlan, ToolTarget},
};
use egui::{Button, ScrollArea, Ui};
use rd_core::{DeskError, Result, tr, trf};
use rd_platform::ToolLaunch;
use rd_store::{Store, Table};
use std::sync::mpsc::{self, Receiver};

#[cfg(test)]
mod tests;

/// PDFs can be extensionless objects. A folder is never the type of a file inside it.
fn preference_type(target: &ToolTarget) -> Result<(String, String)> {
    let extension = match target {
        ToolTarget::Pdf { .. } => Some("pdf"),
        ToolTarget::Note(_) => Some("md"),
        ToolTarget::ProjectFile(file) | ToolTarget::CodeLocation { file, .. } => {
            file.path.as_path().extension().and_then(|ext| ext.to_str())
        }
        ToolTarget::CodeProject(_) => {
            return Ok((
                "open-with/folder".into(),
                tr!("Project folders", "工程目录").into(),
            ));
        }
        ToolTarget::Reveal(_) => {
            return Err(DeskError::Denied(
                tr!(
                    "Explorer selection does not use an application preference.",
                    "资源管理器定位不使用打开方式偏好。"
                )
                .into(),
            ));
        }
    };
    match extension {
        Some(ext) => {
            let ext = rd_platform::normalize_open_extension(ext)?;
            let mut key = String::from("open-with/ext/");
            key.extend(url::form_urlencoded::byte_serialize(ext.as_bytes()));
            Ok((key, format!(".{ext}")))
        }
        None => Ok((
            "open-with/extensionless".into(),
            tr!("Files without an extension", "无扩展名文件").into(),
        )),
    }
}

pub(crate) struct AppPicker {
    plan: ToolPlan,
    reader_origin: bool,
    key: String,
    kind: String,
    saved: Option<OpenApp>,
    selected: Option<OpenApp>,
    review: Option<ToolLaunch>,
    picking: Option<Receiver<Option<OpenApp>>>,
    error: String,
}

pub(super) enum PickerAction {
    Stay,
    Cancel,
    Review,
}

impl AppPicker {
    fn new(
        store: &Store,
        plan: ToolPlan,
        explicit: Option<OpenApp>,
        reader_origin: bool,
    ) -> Result<Self> {
        let (key, kind) = preference_type(plan.target())?;
        let saved = store.get::<OpenApp>(Table::Session, "desktop", &key)?;
        let initial = explicit.or_else(|| saved.clone()).or_else(|| {
            plan.target()
                .offers_system_open()
                .then_some(OpenApp::System)
        });
        let mut picker = Self {
            plan,
            reader_origin,
            key,
            kind,
            saved,
            selected: None,
            review: None,
            picking: None,
            error: String::new(),
        };
        if let Some(app) = initial {
            picker.choose(app);
        }
        Ok(picker)
    }

    fn choose(&mut self, app: OpenApp) {
        // Drop the previous pinned program even when the replacement is missing or invalid.
        self.review = None;
        self.error.clear();
        if app == OpenApp::System && !self.plan.target().offers_system_open() {
            self.error = tr!(
                "Windows cannot activate this file type. Choose a reader or editor.",
                "不能用 Windows 默认动作打开此类型，请选择阅读器或编辑器。"
            )
            .into();
        } else {
            match self.plan.bind(&app) {
                Ok(launch) => self.review = Some(launch),
                Err(error) => self.error = error.to_string(),
            }
        }
        self.selected = Some(app);
    }

    fn remember(&mut self, store: &Store) -> Result<()> {
        let app = self
            .selected
            .as_ref()
            .filter(|_| self.review.is_some())
            .ok_or_else(|| {
                DeskError::Invalid(
                    tr!(
                        "Choose a compatible installed application first.",
                        "请先选择兼容的已安装应用。"
                    )
                    .into(),
                )
            })?;
        store.put(Table::Session, "desktop", &self.key, app)?;
        self.saved = Some(app.clone());
        Ok(())
    }

    fn forget(&mut self, store: &Store) -> Result<()> {
        store.remove(Table::Session, "desktop", &self.key)?;
        if self.selected == self.saved {
            self.selected = None;
            self.review = None;
            self.error.clear();
        }
        self.saved = None;
        Ok(())
    }

    fn browse(&mut self, adapter: OpenAdapter, cx: &Desk, ctx: &egui::Context) {
        let (send, recv) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            let choice = rfd::FileDialog::new()
                .set_title(tr!("Choose an installed application", "选择本机已安装应用"))
                .add_filter(tr!("Windows applications", "Windows 应用"), &["exe"])
                .pick_file()
                .map(|exe| OpenApp::Program { exe, adapter });
            if send.send(choice).is_ok() {
                repaint.request_repaint();
            }
        });
        self.picking = Some(recv);
    }

    pub(super) fn show(&mut self, ui: &mut Ui, cx: &Desk) -> PickerAction {
        if let Some(picking) = &self.picking {
            match picking.try_recv() {
                Ok(choice) => {
                    self.picking = None;
                    if let Some(app) = choice {
                        self.choose(app);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.picking = None;
                    self.error = tr!(
                        "The app picker closed unexpectedly. Choose again.",
                        "应用选择器已中断，请重新选择。"
                    )
                    .into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        ui.heading(tr!("Choose an application", "选择打开方式"));
        let folder = matches!(self.plan.target(), ToolTarget::CodeProject(_));
        ui.label(if folder {
            tr!("Open this linked project folder", "打开此已关联的工程目录")
        } else {
            tr!("Open this file on disk", "打开此磁盘文件")
        });
        ui.add(
            egui::Label::new(
                egui::RichText::new(self.plan.path().display().to_string()).monospace(),
            )
            .wrap()
            .selectable(true),
        );
        ui.separator();
        ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.5).show(ui, |ui| {
            ui.add_enabled_ui(self.picking.is_none(), |ui| {
                let mut next = None;
                if self.plan.target().offers_system_open() {
                    if ui.radio(self.selected.as_ref() == Some(&OpenApp::System), tr!("Windows default", "Windows 默认")).clicked() {
                        next = Some(OpenApp::System);
                    }
                } else {
                    ui.weak(tr!("Windows default is unavailable for this file type. Choose an editor or viewer.", "此文件类型不使用 Windows 默认动作。请选择编辑器或查看器。"));
                }
                for ide in &cx.ides {
                    if self.plan.target().allowed_adapters().contains(&ide.app.adapter())
                        && ui.radio(self.selected.as_ref() == Some(&ide.app), ide.name).clicked() {
                        next = Some(ide.app.clone());
                    }
                }
                let mut browse = None;
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr!("Browse for an app…", "浏览本机应用…")).on_hover_text(tr!("Choose a local .exe. It receives only the target path.", "手选本机 .exe，仅传入当前目标路径。")).clicked() {
                        browse = Some(if folder { OpenAdapter::Folder } else { OpenAdapter::File });
                    }
                    let adapters = self.plan.target().allowed_adapters();
                    if adapters.iter().any(|a| adapter_name(*a).is_some()) {
                        ui.menu_button(tr!("Editor adapters", "编辑器适配"), |ui| {
                            for &adapter in adapters {
                                if let Some(name) = adapter_name(adapter) && ui.button(name).clicked() {
                                    browse = Some(adapter);
                                    ui.close();
                                }
                            }
                        });
                    }
                });
                if let Some(app) = next { self.choose(app); }
                if let Some(adapter) = browse { self.browse(adapter, cx, ui.ctx()); }
                if let Some(OpenApp::Program { exe, adapter }) = &self.selected {
                    ui.label(adapter_name(*adapter).unwrap_or(tr!("Selected app · single path argument", "所选应用 · 单个路径参数")));
                    ui.add(egui::Label::new(egui::RichText::new(exe.display().to_string()).monospace()).wrap().selectable(true));
                }
                ui.separator();
                ui.strong(trf!("Local preference · {}", "本机偏好 · {}", self.kind));
                if let Some(saved) = &self.saved {
                    let label = trf!("Remembered: {}", "已记住：{}", saved.label());
                    if ui.selectable_label(self.selected.as_ref() == Some(saved), label).clicked() {
                        self.choose(saved.clone());
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    let label = if self.saved.is_some() { tr!("Replace remembered app", "替换已记住的应用") }
                        else { tr!("Remember for this type", "记住此类型的打开方式") };
                    if ui.add_enabled(self.review.is_some() && self.saved != self.selected, Button::new(label)).clicked()
                        && let Err(error) = self.remember(&cx.store) { self.error = error.to_string(); }
                    if self.saved.is_some() && ui.button(tr!("Forget", "清除偏好")).clicked()
                        && let Err(error) = self.forget(&cx.store) { self.error = error.to_string(); }
                });
                ui.weak(tr!("Only in ResearchDesk. Every open still needs approval.", "仅在研舟生效。每次交接仍需确认。"));
            });
            if !self.error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, &self.error); }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr!("Cancel", "取消")).clicked() {
                return PickerAction::Cancel;
            }
            if ui
                .add_enabled(
                    self.review.is_some() && self.picking.is_none(),
                    Button::new(tr!("Review opening", "核对打开请求")),
                )
                .clicked()
            {
                PickerAction::Review
            } else {
                PickerAction::Stay
            }
        })
        .inner
    }
}

fn adapter_name(adapter: OpenAdapter) -> Option<&'static str> {
    match adapter {
        OpenAdapter::VsCode => Some("VS Code"),
        OpenAdapter::Idea => Some("IntelliJ IDEA"),
        OpenAdapter::PyCharm => Some("PyCharm"),
        OpenAdapter::Neovim => Some("Neovim"),
        OpenAdapter::Obsidian => Some("Obsidian"),
        OpenAdapter::System | OpenAdapter::File | OpenAdapter::Folder => None,
    }
}

impl Workbench {
    pub(crate) fn check_handoff_drafts(&self, target: &ToolTarget) -> Result<()> {
        let dirty = match target {
            ToolTarget::CodeProject(root) => {
                self.panels.lab.has_draft_in(*root) || self.panels.writing.has_draft_in(*root)
            }
            _ => target.file().is_some_and(|file| {
                self.panels.library.pending_edit(Some(file)).is_some()
                    || self.panels.writing.pending_edit(Some(file)).is_some()
                    || self.panels.lab.pending_edit(Some(file)).is_some()
            }),
        };
        if dirty {
            Err(DeskError::Conflict(tr!("Review the unsaved draft before opening this target externally. Nothing was saved or opened.", "此目标有未保存的草稿，请先核对。未保存文件，也未打开外部应用。").into()))
        } else {
            Ok(())
        }
    }

    pub(crate) fn choose_tool(
        &mut self,
        plan: ToolPlan,
        explicit: Option<OpenApp>,
        reader_origin: bool,
    ) {
        match self
            .check_handoff_drafts(plan.target())
            .and_then(|()| AppPicker::new(&self.cx.store, plan, explicit, reader_origin))
        {
            Ok(picker) => self.popup = Some(Popup::OpenWith(Box::new(picker))),
            Err(error) => self.cx.status(error.to_string()),
        }
    }

    pub(super) fn review_picker(&mut self, picker: AppPicker) {
        if let (Some(launch), Some(app)) = (picker.review, picker.selected) {
            self.stage_tool(picker.plan, launch, app, picker.reader_origin);
        }
    }

    pub(crate) fn stage_tool(
        &mut self,
        plan: ToolPlan,
        launch: ToolLaunch,
        app: OpenApp,
        reader_origin: bool,
    ) {
        if let Err(error) = self.check_handoff_drafts(plan.target()) {
            self.cx.status(error.to_string());
            return;
        }
        let id = self
            .cx
            .gate
            .stage(plan.scope().clone(), launch.effect().clone());
        self.pending = Some(Pending {
            id,
            action: Confirmation::Handoff(
                Box::new(tools::Handoff {
                    plan,
                    launch,
                    reader_origin,
                }),
                app,
            ),
        });
    }
}
