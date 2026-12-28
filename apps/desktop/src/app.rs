//! Desktop layout and lifecycle. Remote calls and file mutations are never dispatched by paint alone.
mod open_with;
pub(crate) mod updates;
use crate::{
    desk::{Desk, Intent, Recovery},
    dispatch::{Panels, Surface},
    flow::{
        agents,
        research::{Sources, agent::PatchSources},
        tools,
    },
    tabs::Tabs,
    ui::{
        approval,
        kit::{self, icons},
        settings::{self, Change as SettingsChange},
        shell::{Section, commands, shortcuts::Keymap, window},
        theme,
    },
};
use egui::{Context, Panel, RichText, ScrollArea, ThemePreference, Ui, ViewportCommand};
use rd_core::{Change, Decision, Effect, Language, ProjectId, ProposalId, Scope, tr, trf};
use rd_store::Table;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReaderDock {
    Chat,
    Outline,
    Selection,
    Discussions,
}

#[derive(Clone)]
pub(crate) enum CloseTarget {
    Tab(usize),
    Vault(PathBuf),
    DataFolder(PathBuf),
    Standalone,
    Project(ProjectId),
    LeaveProject,
    Quit,
}
pub(crate) enum Popup {
    Commands(commands::Palette),
    OpenWith(Box<open_with::AppPicker>),
    Find {
        cite: bool,
        query: String,
        focus: bool,
    },
    Discard(CloseTarget, Surface, Change),
    LiveJobs,
    LeaveTerminal(CloseTarget),
    Recovery,
}
pub(crate) struct Pending {
    pub id: ProposalId,
    pub action: Confirmation,
}
pub(crate) enum Confirmation {
    Save {
        before: String,
        effect: Effect,
        then_close: Option<CloseTarget>,
        chat: Option<PatchSources>,
    },
    Handoff(Box<tools::Handoff>, tools::OpenApp),
    Console(Box<rd_platform::HarnessSession>, Scope),
}

fn confirm_handoff(
    ui: &mut Ui,
    request: &tools::Handoff,
    project: &str,
    change_app: &mut bool,
) -> Option<Decision> {
    let open = request.launch.description();
    let launch = open.launch.as_ref();
    ui.heading(trf!("Confirm handoff · {project}", "确认交接 · {project}"));
    if launch.is_some() || open.association.is_some() {
        ui.label(tr!("Open this target once without sending drafts. The external app runs with your permissions, can edit files or use the network, and stays open independently.", "仅打开以下目标一次，不提交研舟草稿。外部程序以当前用户权限运行，可能修改文件或联网；研舟不会关闭它。"));
    } else {
        ui.label(tr!(
            "Select this file in Explorer without opening it.",
            "仅在资源管理器中选中文件，不打开文件。"
        ));
    }
    ScrollArea::vertical()
        .max_height(ui.ctx().content_rect().height() * 0.55)
        .show(ui, |ui| {
            ui.strong(tr!("Target", "目标"));
            ui.monospace(request.plan.path().display().to_string());
            if let Some(sha) = open.revision {
                ui.monospace(format!("SHA-256  {sha}"));
            }
            ui.separator();
            if let Some(launch) = launch {
                ui.label(tr!("Local app", "本机程序"));
                ui.monospace(launch.exe.display().to_string());
                if open.new_console {
                    ui.label(tr!("Open in a separate console", "在独立控制台打开"));
                }
                ui.label(tr!("Working directory", "工作目录"));
                ui.monospace(launch.cwd.display().to_string());
                ui.label(tr!("Arguments (one per line)", "参数（每行一项）"));
                for arg in &launch.args {
                    ui.add(
                        egui::Label::new(RichText::new(arg).monospace())
                            .wrap()
                            .selectable(true),
                    );
                }
            } else {
                ui.strong(request.launch.label());
                if let Some(class) = &open.association {
                    ui.weak(trf!(
                        "Windows association: {class}. No extra arguments.",
                        "Windows 关联类型：{class}。不附加参数。"
                    ));
                }
            }
        });
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr!("Reject", "拒绝")).clicked() {
            return Some(Decision::Reject);
        }
        if !matches!(request.plan.target(), tools::ToolTarget::Reveal(_))
            && ui.button(tr!("Change app", "更换应用")).clicked()
        {
            *change_app = true;
            return None;
        }
        ui.button(tr!("Allow once", "仅批准本次打开"))
            .clicked()
            .then_some(Decision::Approve)
    })
    .inner
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedAppearance {
    language: Language,
    theme: ThemeChoice,
    zoom: Option<f32>,
    face: theme::typography::Face,
    reading: theme::typography::Reading,
    // `None` only in records written before this field existed; `load` resolves
    // those from the legacy studio record. Once a save writes `Some(..)`, even
    // `Some(false)`, that explicit choice is the only authority.
    reduced_motion: Option<bool>,
}

impl SavedAppearance {
    fn reduced(self) -> bool {
        self.reduced_motion.unwrap_or(false)
    }

    /// Activate the language before mounting a workspace generates its first messages.
    pub fn load(store: &rd_store::Store) -> rd_core::Result<Self> {
        let mut saved = store
            .get::<Self>(Table::Session, "desktop", "appearance")?
            .unwrap_or_default();
        if saved.reduced_motion.is_none() {
            saved.reduced_motion = Some(theme::backdrop::legacy_reduced_motion(store));
        }
        saved.language.activate();
        Ok(saved)
    }
    fn zoom(self) -> f32 {
        self.zoom
            .filter(|scale| (0.75..=2.0).contains(scale))
            .unwrap_or(1.0)
    }

    fn preview(self) -> settings::Appearance {
        settings::Appearance {
            language: self.language,
            theme: match self.theme {
                ThemeChoice::System => ThemePreference::System,
                ThemeChoice::Light => ThemePreference::Light,
                ThemeChoice::Dark => ThemePreference::Dark,
            },
            font_scale: Some(self.zoom()),
            face: self.face,
            reading: self.reading,
            reduced_motion: self.reduced(),
        }
    }

    fn apply(self, ctx: &Context) {
        ctx.set_theme(self.preview().theme);
        ctx.set_zoom_factor(self.zoom());
        theme::typography::apply(ctx, self.face, self.reading);
        theme::motion::configure(ctx, self.reduced());
    }
}

#[cfg(test)]
mod type_settings {
    use super::*;
    use theme::typography::{Face, Reading};

    #[test]
    fn old_zoom_and_independent_reading_style_round_trip_without_geometry_changes() {
        let legacy: SavedAppearance = serde_json::from_str(r#"{"zoom":1.25}"#).unwrap();
        assert_eq!(
            (legacy.face, legacy.reading),
            (Face::Windows, Reading::Standard)
        );
        let changed = SavedAppearance {
            face: Face::MiSans,
            reading: Reading::Large,
            reduced_motion: Some(true),
            ..legacy
        };
        let restored: SavedAppearance =
            serde_json::from_slice(&serde_json::to_vec(&changed).unwrap()).unwrap();
        assert_eq!(restored.preview().font_scale, Some(1.25));
        assert_eq!(restored.preview().face, Face::MiSans);
        assert_eq!(restored.preview().reading, Reading::Large);
        assert!(
            legacy.reduced_motion.is_none()
                && !legacy.reduced()
                && restored.preview().reduced_motion
        );
    }

    #[test]
    fn legacy_studio_opt_in_is_honored_until_an_explicit_appearance_choice_replaces_it() {
        let dir = tempfile::Builder::new()
            .prefix("rd-motion-legacy-")
            .tempdir()
            .unwrap();
        let store = rd_store::Store::open(dir.path()).unwrap();
        // Shipping-build record: the old studio toggle is on, the appearance
        // record predates the field entirely.
        store
            .put(
                Table::Session,
                "desktop",
                "studio-appearance-v1",
                &serde_json::json!({ "reduced_motion": true }),
            )
            .unwrap();
        store
            .put(
                Table::Session,
                "desktop",
                "appearance",
                &serde_json::json!({ "zoom": 1.25 }),
            )
            .unwrap();
        let loaded = SavedAppearance::load(&store).unwrap();
        assert!(loaded.reduced() && loaded.preview().reduced_motion);
        // The user turns the one Settings checkbox off. That explicit false is
        // persisted and must win on reopen even though the legacy record is untouched.
        let off: SavedAppearance = serde_json::from_str(r#"{"reduced_motion":false}"#).unwrap();
        store
            .put(Table::Session, "desktop", "appearance", &off)
            .unwrap();
        let reopened = SavedAppearance::load(&store).unwrap();
        assert_eq!(reopened.reduced_motion, Some(false));
        assert!(!reopened.reduced() && !reopened.preview().reduced_motion);
    }
}

impl Keymap {
    pub(crate) fn restore(store: &rd_store::Store, ctx: &Context) -> rd_core::Result<()> {
        let mut map = store
            .get::<Self>(Table::Session, "desktop", "keyboard")?
            .unwrap_or_default();
        map.preserve_bindings();
        map.validate().map_err(rd_core::DeskError::Invalid)?;
        map.install(ctx);
        Ok(())
    }

    pub(crate) fn save(self, store: &rd_store::Store, ctx: &Context) -> rd_core::Result<()> {
        if self.customized() {
            store.put(Table::Session, "desktop", "keyboard", &self)?;
        } else {
            store.remove(Table::Session, "desktop", "keyboard")?;
        }
        self.install(ctx);
        Ok(())
    }
}

/// Real workspace context for the shared footer while no conversation is on
/// screen. Counts come from the already-loaded catalog and project records;
/// a missing catalog (`papers: None`) contributes no count at all.
fn footer_workspace_line(
    section: Section,
    project: Option<&str>,
    papers: Option<usize>,
    projects: usize,
    evidence: usize,
) -> String {
    let mut parts = vec![section.label().to_string()];
    let project = project.filter(|name| !name.is_empty());
    if let Some(name) = project {
        parts.push(name.to_string());
    }
    if let Some(papers) = papers {
        parts.push(trf!("{papers} papers", "{papers} 篇论文"));
    }
    if project.is_some() {
        parts.push(trf!("{evidence} evidence", "{evidence} 条证据"));
    } else if section == Section::Projects {
        parts.push(trf!("{projects} projects", "{projects} 个课题"));
    }
    parts.join(" · ")
}

/// Default inspector width. A chat held in the inspector (graph chat or the
/// assistant) gets a working surface instead of the narrow details width;
/// below 960px that surface is a sheet taking most of the window.
fn inspector_width(window: f32, chat: bool) -> f32 {
    if chat && window >= 1200. {
        (window * 0.42).clamp(400., 620.)
    } else if chat && window < 960. {
        (window * 0.66).clamp(300., 460.)
    } else if window < 960. {
        296.
    } else {
        320.
    }
}

fn inspector_max_width(window: f32, chat: bool) -> f32 {
    if chat && window < 960. {
        (window * 0.72).clamp(340., 520.)
    } else {
        (window * 0.44).max(296.)
    }
}

/// Re-seed the inspector panel's stored outer width once, when the panel
/// switches between details and chat duty. Dragging afterwards is preserved
/// because the stored size is only replaced on that switch.
fn store_inspector_width(ctx: &Context, ui: &Ui, width: f32) {
    let available = ui.available_rect_before_wrap();
    let outer = egui::Rect::from_min_max(
        egui::pos2(available.right() - width, available.top()),
        egui::pos2(available.right(), available.bottom()),
    );
    let id = ui.scope_id().with("inspector");
    ctx.data_mut(|data| data.insert_persisted(id, egui::PanelState { outer_rect: outer }));
}

#[cfg(test)]
mod shell_footer_tests {
    use super::*;

    #[test]
    fn wide_graph_chat_gets_about_two_fifths_of_the_window() {
        let width = inspector_width(1440., true);
        assert!((576.0..=648.0).contains(&width), "{width}");
        assert_eq!(inspector_width(1440., false), 320.);
    }

    #[test]
    fn narrow_chat_is_a_usable_sheet_and_regular_details_stay_compact() {
        let sheet = inspector_width(720., true);
        assert!(
            sheet >= 400. && sheet <= inspector_max_width(720., true),
            "{sheet}"
        );
        assert!(sheet > inspector_width(720., false));
        assert!(inspector_width(720., false) < 320.);
    }

    #[test]
    fn workspace_line_uses_real_counts_only() {
        let line = footer_workspace_line(Section::Library, Some("Graph search"), Some(32), 4, 2);
        assert!(
            line.contains("Graph search") && line.contains("32") && line.contains("2"),
            "{line}"
        );
        assert!(!line.contains("tok/s"), "{line}");
        let pending = footer_workspace_line(Section::Library, None, None, 4, 0);
        assert!(!pending.contains("32"), "{pending}");
        let creating = footer_workspace_line(Section::Projects, None, Some(0), 3, 0);
        assert!(
            creating.contains(Section::Projects.label()) && creating.contains('3'),
            "{creating}"
        );
    }
}

pub struct Workbench {
    pub(crate) cx: Desk,
    pub(crate) panels: Panels,
    pub(crate) tabs: Tabs,
    pub(crate) tab_bar: crate::tabs::VisibleTabs,
    pub(crate) session_key: String,
    pub(crate) panes_before_reader: Option<(bool, bool)>,
    pub(crate) assistant: bool,
    pub(crate) narrow_inspector: bool,
    /// Inspector duty on the previous frame (details vs chat), so its width
    /// is re-seeded only when that duty actually switches.
    inspector_chat: bool,
    chat_drawer: bool,
    pub(crate) focus_chat: bool,
    pub(crate) paired: crate::ui::paired::Workspace,
    pub(crate) terminal: crate::ui::terminal::Dock,
    pub(crate) terminal_open: bool,
    ending_terminal: Option<CloseTarget>,
    pub(crate) popup: Option<Popup>,
    pub(crate) pending: Option<Pending>,
    pub(crate) handoff_result: Option<Receiver<rd_core::Result<String>>>,
    pub(crate) chat_save: Option<Receiver<rd_core::Result<rd_core::Document>>>,
    pub(crate) native_request: Option<agents::NativeRequest>,
    pub(crate) tree_file_request: Option<tools::TreeFileRequest>,
    pub(crate) git_import: crate::ui::git_import::Dialog,
    pub(crate) settings_open: bool,
    settings_drop_refused: bool,
    settings_size: Option<[f32; 2]>,
    pub(crate) settings: settings::Panel,
    providers_ui: settings::providers::State,
    updates: updates::Updates,
    pub(crate) steward: crate::steward::Panel,
    appearance: SavedAppearance,
    transition: theme::transition::Transition,
    backdrop: theme::backdrop::Backdrop,
    pub(crate) picker_tx: Sender<(Scope, PathBuf)>,
    picker_rx: Receiver<(Scope, PathBuf)>,
    pub(crate) vault_pick: Option<Scope>,
    pub(crate) next_section: Option<Section>,
    pub(crate) waiting_note: Option<Intent>,
    pub(crate) exiting: bool,
    splash_start: Option<f64>,
    splash_on: bool,
    autoimport_at: Option<std::time::Instant>,
}
impl Workbench {
    /// Install both palettes and load the active session on the first event pass.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        mut cx: Desk,
        saved: rd_core::Result<SavedAppearance>,
    ) -> Self {
        theme::install(&cc.egui_ctx);
        let appearance = match saved {
            Ok(value) => value,
            Err(error) => {
                cx.status(trf!(
                    "Could not load appearance settings: {error}",
                    "未载入外观设置：{error}"
                ));
                SavedAppearance::default()
            }
        };
        appearance.apply(&cc.egui_ctx);
        let backdrop = theme::backdrop::Backdrop::load(&cx.store, &cc.egui_ctx);
        if let Err(error) = Keymap::restore(&cx.store, &cc.egui_ctx) {
            cx.status(trf!(
                "Could not load keyboard shortcuts: {error}",
                "未载入快捷键：{error}"
            ));
        }
        let settings_size =
            match cx
                .store
                .get::<[f32; 2]>(Table::Session, "desktop", "settings-size")
            {
                Ok(size) => size.filter(|v| v.iter().all(|value| value.is_finite() && *value > 0.)),
                Err(error) => {
                    cx.status(error.to_string());
                    None
                }
            };
        if let Some(size) = settings_size {
            settings::restore_size(&cc.egui_ctx, size);
        }
        let (picker_tx, picker_rx) = mpsc::channel();
        let paired = crate::ui::paired::Workspace::load(&cx);
        let updates = updates::Updates::load(&cx.store);
        // Offscreen proof runs keep clean screenshots without a splash.
        let splash_on = std::env::var_os("RD_UI_PROOF").is_none()
            && std::env::var_os("RD_DISABLE_SPLASH").is_none();
        Self {
            cx,
            paired,
            terminal: Default::default(),
            terminal_open: false,
            ending_terminal: None,
            panels: Panels::default(),
            tabs: Tabs::default(),
            tab_bar: Default::default(),
            session_key: String::new(),
            panes_before_reader: None,
            assistant: false,
            narrow_inspector: false,
            inspector_chat: false,
            chat_drawer: false,
            focus_chat: false,
            popup: None,
            pending: None,
            handoff_result: None,
            chat_save: None,
            native_request: None,
            tree_file_request: None,
            git_import: Default::default(),
            settings_open: false,
            settings_drop_refused: false,
            settings_size,
            settings: settings::Panel::default(),
            providers_ui: Default::default(),
            updates,
            steward: Default::default(),
            appearance,
            transition: Default::default(),
            backdrop,
            picker_tx,
            picker_rx,
            vault_pick: None,
            next_section: None,
            waiting_note: None,
            exiting: false,
            splash_start: None,
            splash_on,
            autoimport_at: None,
        }
    }
    /// Startup splash lifecycle: paint until the duration elapses or the
    /// user presses anything. Never consumes input — the press that skips
    /// the splash still reaches the workspace controls underneath.
    fn splash(&mut self, ctx: &egui::Context) {
        if !self.splash_on {
            return;
        }
        let now = ctx.input(|i| i.time);
        let start = *self.splash_start.get_or_insert(now);
        let skipped = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::Key { pressed: true, .. }
                ) || i.pointer.any_pressed()
            })
        });
        if skipped || now - start >= crate::ui::splash::DURATION {
            self.splash_on = false;
            self.splash_start = None;
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
        crate::ui::splash::paint(ctx, now - start);
    }

    /// Discover new PDFs in Settings > Library auto-import folders (at most
    /// every 30s) and hand them to the normal import review flow.
    fn auto_import_tick(&mut self) {
        let folders = self.cx.auto_import_folders();
        if folders.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        if self
            .autoimport_at
            .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(30))
        {
            return;
        }
        self.autoimport_at = Some(now);
        fn walk(dir: &std::path::Path, depth: u32, out: &mut Vec<std::path::PathBuf>) {
            if depth > 3 || out.len() >= 200 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let hidden = path
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'));
                    if !hidden {
                        walk(&path, depth + 1, out);
                    }
                } else if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                {
                    out.push(path);
                }
            }
        }
        let mut found = Vec::new();
        for folder in &folders {
            walk(folder, 0, &mut found);
        }
        let mut seen: Vec<String> = self
            .cx
            .store
            .get(rd_store::Table::Session, "desktop", "auto-import-seen")
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut fresh = Vec::new();
        for path in found {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            let fingerprint = format!("{}|{}|{}", path.display(), meta.len(), mtime);
            if !seen.iter().any(|s| s == &fingerprint) {
                seen.push(fingerprint);
                fresh.push(path);
            }
        }
        if seen.len() > 4096 {
            seen.drain(..seen.len() - 4096);
        }
        let _ = self.cx.store.put(
            rd_store::Table::Session,
            "desktop",
            "auto-import-seen",
            &seen,
        );
        if !fresh.is_empty() {
            let count = fresh.len();
            self.cx.status(rd_core::trf!(
                "Found {count} new PDF(s) in auto-import folders.",
                "在自动导入文件夹中发现 {count} 篇新 PDF。"
            ));
            self.cx.emit(Intent::DropFiles(fresh));
        }
    }

    pub(crate) fn open_settings(&mut self, section: Option<settings::Page>) {
        if let Some(section) = section
            && section != self.settings.page()
        {
            if self.settings.page() == settings::Page::Providers {
                self.providers_ui.leave_page();
            }
            self.panels.models.leave_page(&self.cx);
            self.settings.select(section);
        }
        self.settings_open = true;
        self.cx.models_visible = matches!(
            self.settings.page(),
            settings::Page::Models | settings::Page::Translation
        );
    }

    /// Apply a reviewed data folder choice from Settings > Projects. Saving
    /// only stores the path; opening the managed library is a separate
    /// deliberate action. Either way a vault switch goes through the ordinary
    /// unsaved-work and terminal checks, and an external or standalone vault
    /// is never replaced behind the user.
    pub(crate) fn confirm_data_folder(
        &mut self,
        choice: crate::ui::settings::folders::DataFolderChoice,
        ctx: &Context,
    ) {
        use crate::ui::settings::folders::DataFolderChoice;
        if self.steward.saving() {
            self.cx.status(tr!(
                "Wait for the note update to finish first.",
                "请先等笔记更新完成"
            ));
            return;
        }
        let (path, open_managed) = match choice {
            DataFolderChoice::Save(path) => (path, false),
            DataFolderChoice::OpenManaged(path) => (path, true),
        };
        let canonical = match self.cx.roots.validate_managed_data_folder(&path) {
            Ok(checked) => checked,
            Err(error) => {
                self.cx.status(trf!(
                    "Data folder not changed: {error}",
                    "数据文件夹未更改：{error}"
                ));
                return;
            }
        };
        let switch_managed = open_managed
            || self.cx.is_managed_base_active()
            || (self.cx.vault.is_none() && self.cx.is_fresh_profile());
        self.close_settings();
        if switch_managed {
            self.request_close(CloseTarget::DataFolder(canonical), ctx);
        } else if let Err(error) = self.cx.persist_data_folder(&canonical) {
            self.cx.status(error.to_string());
        } else {
            self.cx.status(tr!(
                "Data folder saved. Your current vault stays open.",
                "数据文件夹已保存，当前知识库保持打开"
            ));
        }
    }

    pub(crate) fn close_settings(&mut self) {
        if self.settings_open {
            self.settings.cancel_recording();
            self.providers_ui.leave_page();
            self.native_request = None;
            self.panels.models.leave_page(&self.cx);
        }
        self.settings_open = false;
        self.settings_drop_refused = false;
        self.cx.models_visible = false;
    }

    fn settings_pane(&mut self, ui: &mut Ui) {
        if self.settings_drop_refused {
            let tip = if self.settings.page() == settings::Page::Translation {
                tr!(
                    "Select a GGUF file to add it.",
                    "请通过文件选择器添加 GGUF。"
                )
            } else {
                tr!("Import files in Library.", "请在文献库导入文件。")
            };
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, tip);
                if kit::tool(ui, icons::X, tr!("Dismiss", "关闭提示")).clicked() {
                    self.settings_drop_refused = false;
                }
            });
        }
        let appearance = self.appearance.preview();
        let previous = self.settings.page();
        // Deferred until `show` returns, so the settings render never borrows
        // all of `self` while also applying a vault switch.
        let mut data_choice = None;
        let mut nav_page = None;
        let mut update_action = None;
        let result = self.settings.show(ui, appearance, |ui, page| {
            if previous != page {
                self.panels.models.leave_page(&self.cx);
            }
            if page == settings::Page::Appearance {
                self.backdrop.preferences(ui, &self.cx.store);
            } else if page == settings::Page::Output {
                settings::output::show(ui, &mut self.cx, |ui, cx| {
                    if cx.section == Section::Library || !cx.has_project() {
                        self.panels.library.method_preferences(ui, cx);
                    } else {
                        self.panels.research.method_preferences(ui, cx);
                    }
                });
            } else if page == settings::Page::Translation {
                self.panels.models.show_translation(ui, &mut self.cx);
            } else if page == settings::Page::ProjectFolders {
                if let Some(choice) = crate::ui::settings::folders::show(ui, &mut self.cx) {
                    data_choice = Some(choice);
                }
            } else if page == settings::Page::Providers {
                settings::providers::show(ui, &mut self.cx, &mut self.providers_ui);
            } else if page == settings::Page::Extensions {
                crate::ui::extensions::settings(ui, &mut self.cx);
            } else if page == settings::Page::Library {
                nav_page = settings::library_page::show(ui, &mut self.cx);
            } else if page == settings::Page::Privacy {
                settings::privacy::show(ui, &mut self.cx);
            } else if page == settings::Page::About {
                (nav_page, update_action) = settings::about::show(ui, &self.updates);
            } else {
                self.panels.models.show(ui, &mut self.cx);
            }
        });
        if let Some(page) = nav_page {
            self.settings.select(page);
        }
        if let Some(action) = update_action {
            match action {
                settings::about::UpdateAction::Check => self.updates.check(
                    updates::Check::Manual,
                    ui.ctx(),
                    &self.cx.runtime,
                    &self.cx.store,
                ),
                settings::about::UpdateAction::Daily(enabled) => {
                    self.updates.set_daily(enabled, &self.cx.store)
                }
            }
            ui.ctx().request_repaint();
        }
        self.cx.models_visible = matches!(
            self.settings.page(),
            settings::Page::Models | settings::Page::Translation
        );
        if previous == settings::Page::Providers
            && self.settings.page() != settings::Page::Providers
        {
            self.providers_ui.leave_page();
        }
        if previous != self.settings.page() {
            self.native_request = None;
        }
        if !self.cx.models_visible && previous != self.settings.page() {
            self.panels.models.leave_page(&self.cx);
        }
        if let Some(choice) = data_choice {
            self.confirm_data_folder(choice, ui.ctx());
        }
        if let Some(change) = result {
            let saved = self.save_preference(change, ui.ctx());
            self.settings.finish_save(saved.map_err(|e| e.to_string()));
        }
    }

    fn save_preference(&mut self, change: SettingsChange, ctx: &Context) -> rd_core::Result<()> {
        let (value, origin) = match change {
            SettingsChange::Keyboard(map) => return map.save(&self.cx.store, ctx),
            SettingsChange::Appearance(value, origin) => (value, origin),
        };
        if value
            .font_scale
            .is_some_and(|scale| !(0.75..=2.0).contains(&scale))
        {
            return Err(rd_core::DeskError::Invalid(
                tr!(
                    "Zoom must be between 75% and 200%",
                    "界面缩放必须在 75%–200% 之间"
                )
                .into(),
            ));
        }
        let next = SavedAppearance {
            language: value.language,
            theme: match value.theme {
                ThemePreference::System => ThemeChoice::System,
                ThemePreference::Light => ThemeChoice::Light,
                ThemePreference::Dark => ThemeChoice::Dark,
            },
            zoom: value.font_scale,
            face: value.face,
            reading: value.reading,
            reduced_motion: Some(value.reduced_motion),
        };
        self.cx
            .store
            .put(Table::Session, "desktop", "appearance", &next)?;
        if next.language != self.appearance.language {
            next.language.activate();
            ctx.send_viewport_cmd(ViewportCommand::Title(
                tr!("ResearchDesk", "研舟 · ResearchDesk").into(),
            ));
            ctx.request_discard("language changed");
        }
        if next.reduced() != self.appearance.reduced() {
            theme::motion::configure(ctx, next.reduced());
            if next.reduced() {
                self.transition = Default::default();
                ctx.set_theme(value.theme);
            }
        }
        if value.theme != self.appearance.preview().theme {
            let origin = origin.unwrap_or_else(|| ctx.content_rect().center());
            self.transition.request(ctx, value.theme, origin);
        }
        if next.zoom() != self.appearance.zoom() {
            ctx.set_zoom_factor(next.zoom());
        }
        if (next.face, next.reading) != (self.appearance.face, self.appearance.reading) {
            theme::typography::apply(ctx, next.face, next.reading);
        }
        self.appearance = next;
        ctx.request_repaint();
        Ok(())
    }

    fn unsaved(&self, target: &CloseTarget) -> Option<(Surface, Change)> {
        let filter = match target {
            CloseTarget::Tab(index) => match self.tabs.items.get(*index)? {
                crate::tabs::Target::File(file) => Some(file),
                crate::tabs::Target::Pdf { .. } => return None,
            },
            _ => None,
        };
        let lookup = |surface| match surface {
            Surface::Library => self.panels.library.pending_edit(filter),
            Surface::Writing => self.panels.writing.pending_edit(filter),
            Surface::Lab => self.panels.lab.pending_edit(filter),
            _ => None,
        };
        let current = self.current();
        std::iter::once(current)
            .chain(
                [Surface::Library, Surface::Writing, Surface::Lab]
                    .into_iter()
                    .filter(|s| *s != current),
            )
            .find_map(|s| lookup(s).map(|draft| (s, draft)))
    }
    pub(crate) fn request_close(&mut self, target: CloseTarget, ctx: &Context) {
        if !matches!(target, CloseTarget::Tab(_)) && self.steward.saving() {
            self.cx.status(tr!(
                "Wait for the note update to finish before switching or exiting.",
                "请等笔记更新完成再切换或退出"
            ));
            return;
        }
        if !matches!(target, CloseTarget::Tab(_)) && self.research_save_blocks_transition() {
            return;
        }
        // Both the custom caption and Alt+F4 must retire any pending approval
        // before displaying the exit prompt. Never approve or write on close.
        if matches!(target, CloseTarget::Quit) {
            self.close_settings();
            self.tree_file_request = None;
            self.native_request = None;
            self.panels.research.revoke_chat_approval(&mut self.cx);
            self.steward.cancel(&mut self.cx);
            if let Some(pending) = self.pending.take() {
                let _ = self.cx.gate.decide(pending.id, Decision::Reject);
            }
        }
        if let Some((surface, draft)) = self.unsaved(&target) {
            self.popup = Some(Popup::Discard(target, surface, draft));
        } else {
            self.close_target(target, ctx);
        }
    }
    pub(crate) fn research_save_blocks_transition(&mut self) -> bool {
        if self.chat_save.is_some() || self.panels.research.saving_approved_change() {
            self.cx.status(tr!("Wait for the assistant to finish saving the approved change before switching or exiting.", "研究助手正在保存已批准的改动，请等写入完成再切换"));
            true
        } else {
            false
        }
    }

    pub(crate) fn start_handoff(
        &self,
        request: tools::Handoff,
        ctx: &Context,
        permit: rd_platform::Permit,
    ) -> rd_core::Result<Receiver<rd_core::Result<String>>> {
        self.check_handoff_drafts(request.plan.target())?;
        if let tools::ToolTarget::Note(file) = request.plan.target()
            && !self.allows_external_note(file)
        {
            return Err(rd_core::DeskError::Denied(
                tr!(
                    "This document no longer belongs to the active library or project.",
                    "此文档已不在当前文献库或课题的授权内"
                )
                .into(),
            ));
        }
        let live = match request.plan.target() {
            tools::ToolTarget::Pdf { path, sha } if self.current() == Surface::Reader => {
                self.panels.reader.open_source_file(path, *sha)
            }
            _ => None,
        };
        request.start(&self.cx, ctx, permit, live)
    }

    pub(crate) fn handoff_busy(&mut self) -> bool {
        let busy = self.pending.is_some()
            || self.popup.is_some()
            || self.native_request.is_some()
            || self.tree_file_request.is_some()
            || self.handoff_result.is_some();
        if busy {
            self.cx.status(tr!(
                "Finish the current review or handoff first.",
                "请先完成当前审核或交接。"
            ));
        }
        busy
    }

    pub(crate) fn prepare_console(&mut self, choice: agents::Choice, ctx: &Context) {
        if !self.settings_open
            || self.settings.page() != settings::Page::Models
            || self.handoff_busy()
            || !self.cx.agents.enabled(&choice.installation)
            || !self
                .cx
                .agents
                .installations()
                .contains(&choice.installation)
        {
            return;
        }
        self.native_request = Some(agents::NativeRequest::console(&self.cx, ctx, choice));
    }

    pub(crate) fn find_ide(&mut self, root: rd_core::RootId, ctx: &Context) {
        if self.cx.has_project()
            && self.cx.project_roots.iter().any(|(id, _)| *id == root)
            && !self.handoff_busy()
        {
            self.native_request = Some(agents::NativeRequest::ide(&self.cx, ctx, root));
        }
    }

    /// Enforce the originating tree selection before a completed hash can enter an open review.
    pub(crate) fn finish_tree_file(
        &mut self,
        job: tools::TreeFileRequest,
        reply: rd_core::Result<tools::ToolPlan>,
    ) {
        match reply.and_then(|plan| {
            tools::check_attachment(&self.cx, &plan)?;
            let current = self.panels.lab.current_file();
            if self.current() != Surface::Lab
                || self.cx.section != Section::Code
                || self.panels.lab.tree_activation() != job.activation
                || current != job.selection.as_ref()
                || matches!(plan.target(), tools::ToolTarget::Reveal(f) if current != Some(f))
            {
                return Err(rd_core::DeskError::Conflict(
                    tr!(
                        "The selection changed. Choose the file again.",
                        "当前选项已变更，请重新选择文件。"
                    )
                    .into(),
                ));
            }
            self.check_handoff_drafts(plan.target())?;
            Ok(plan)
        }) {
            Ok(plan) if !self.handoff_busy() => {
                if matches!(plan.target(), tools::ToolTarget::Reveal(_)) {
                    self.offer_tool(plan, &tools::OpenApp::System, false);
                } else {
                    self.choose_tool(plan, None, false);
                }
            }
            Ok(_) | Err(rd_core::DeskError::Cancelled) => {}
            Err(error) => self.cx.status(error.to_string()),
        }
    }

    fn tick_native(&mut self, ctx: &Context) {
        self.cx
            .agents
            .tick(ctx, &self.cx.runtime, &self.cx.store, &mut self.cx.ides);
        if let Some(job) = &self.tree_file_request {
            let reply = match job.reply.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(rd_core::DeskError::Cancelled),
            };
            let job = self.tree_file_request.take().unwrap();
            self.finish_tree_file(job, reply);
        }
        let Some(job) = &self.native_request else {
            return;
        };
        let result = match job.reply.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(rd_core::DeskError::Cancelled),
            Ok(reply) => reply,
        };
        let scope = job.scope.clone();
        self.native_request = None;
        if (scope.workspace_id, scope.project_id) != (self.cx.workspace_id, self.cx.project_id)
            || self.handoff_busy()
        {
            return;
        }
        match result {
            Ok(agents::Prepared::Console(session)) => {
                if !self.settings_open || self.settings.page() != settings::Page::Models {
                    return;
                }
                let id = self
                    .cx
                    .gate
                    .stage(scope.clone(), Effect::Run(session.launch().clone()));
                self.pending = Some(Pending {
                    id,
                    action: Confirmation::Console(Box::new(session), scope),
                });
            }
            Ok(agents::Prepared::Ide(root, ide)) => {
                let app = ide.app.clone();
                self.cx
                    .ides
                    .retain(|existing| existing.app.adapter() != app.adapter());
                self.cx.ides.push(ide);
                self.cx.emit(Intent::OpenIde { root, app });
            }
            Err(rd_core::DeskError::Cancelled) => {}
            Err(error) => self.cx.status(error.to_string()),
        }
    }

    fn navigation(&mut self, ui: &mut Ui) {
        ui.set_max_width(ui.available_width());
        ui.spacing_mut().combo_width = ui.available_width().min(144.);
        ui.spacing_mut().text_edit_width = ui.available_width().min(142.);
        let library = self.cx.section == Section::Library;
        ui.add_space(5.);
        let footer = !library && self.cx.has_project();
        let available = (ui.available_height()
            - if footer {
                56. + ui.spacing().item_spacing.y
            } else {
                0.
            })
        .max(1.);
        let key = ("navigation-body", self.cx.workspace_id, library);
        ScrollArea::vertical()
            .id_salt(key)
            .min_scrolled_height(1.)
            .max_height(available)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.recovery_entry(ui);
                if library {
                    self.panels.library.sidebar(ui, &mut self.cx);
                } else {
                    self.panels.research.sidebar(ui, &mut self.cx);
                    let surface = Surface::from(self.cx.section);
                    if surface != Surface::Research && self.cx.has_project() {
                        ui.separator();
                        ui.push_id(("project-tools", self.cx.section), |ui| {
                            self.panels.view(surface).sidebar(ui, &mut self.cx);
                        });
                    }
                }
            });
        if footer {
            let width = ui.available_width();
            ui.allocate_ui(egui::vec2(width, 56.), |ui| {
                let r = ui.available_rect_before_wrap();
                let edge = [r.left_top(), r.right_top()];
                ui.painter()
                    .line_segment(edge, ui.visuals().widgets.noninteractive.bg_stroke);
                self.panels.research.project_switcher(ui, &mut self.cx);
            });
        }
    }

    fn recovery_entry(&mut self, ui: &mut Ui) -> bool {
        if !self.cx.recovery.is_empty()
            && ui
                .button(tr!("Review recovery files", "查看待恢复文件"))
                .clicked()
        {
            self.popup = Some(Popup::Recovery);
            return true;
        }
        false
    }

    /// The one footer shared by every surface: conversation counters while a
    /// chat is on screen, otherwise the real workspace context. A pending
    /// status message takes a marked segment of this same bar instead of
    /// stacking a second one underneath it.
    fn shell_footer(&mut self, ui: &mut Ui, surface: Surface, central: bool, paired: bool) {
        let library = surface == Surface::Library
            && self.cx.section == Section::Library
            && (central || self.panels.library.chat_open());
        let project = surface == Surface::Research && central && self.cx.has_project();
        let reader = self.panels.reader.active_revision().filter(|sha| {
            if surface != Surface::Reader
                || self.assistant
                || !self.panels.library.reader_status_ready(*sha)
            {
                return false;
            }
            let visible = if ui.ctx().content_rect().width() < 1200. {
                self.narrow_inspector
            } else {
                self.tabs.shell.right_open
            };
            let id = egui::Id::unique(("reader-dock-ai", *sha));
            paired
                || (visible
                    && ui
                        .ctx()
                        .data(|d| d.get_temp::<ReaderDock>(id))
                        .unwrap_or(ReaderDock::Chat)
                        == ReaderDock::Chat)
        });
        let translation = self.panels.reader.background_status();
        // Taken out so the panels below can borrow `cx` mutably; restored
        // after painting unless dismissed or replaced during this frame.
        let status = std::mem::take(&mut self.cx.status_line);
        let blocked = self.popup.is_some()
            || self.pending.is_some()
            || self.settings_open
            || self.git_import.active()
            || self.steward.active();
        let frame = egui::Frame::NONE
            .fill(ui.visuals().panel_fill)
            .inner_margin(egui::Margin::symmetric(12, 3));
        Panel::bottom("conversation-status")
            .exact_size(33.)
            .frame(frame)
            .show_separator_line(false)
            .show(ui, |ui| {
                let rect = ui.max_rect().expand2(egui::vec2(12., 3.));
                ui.painter().line_segment(
                    [rect.left_top(), rect.right_top()],
                    ui.visuals().window_stroke,
                );
                if blocked {
                    ui.disable();
                }
                let mut dismissed = false;
                ui.horizontal(|ui| {
                    ui.set_min_height(26.);
                    if central && !paired {
                        let label = if self.focus_chat {
                            tr!("Exit focus", "退出专注")
                        } else {
                            tr!("Focus on chat", "专注对话")
                        };
                        let glyph = if self.focus_chat {
                            icons::ARROWS_IN_SIMPLE
                        } else {
                            icons::ARROWS_OUT_SIMPLE
                        };
                        let pressed = if ui.available_width() > 460. {
                            kit::action(ui, glyph, label)
                        } else {
                            kit::tool(ui, glyph, label)
                        };
                        if pressed.clicked() {
                            self.focus_chat = !self.focus_chat;
                            ui.ctx().request_repaint();
                        }
                    }
                    if !status.is_empty() {
                        let room = ui.available_width();
                        let segment = if translation.is_some() {
                            (room * 0.42).clamp(140., 420.)
                        } else {
                            (room * 0.55).clamp(140., 520.)
                        };
                        ui.scope(|ui| {
                            ui.set_width(segment);
                            ui.horizontal(|ui| {
                                ui.label(
                                    kit::icon(icons::WARNING).color(ui.visuals().warn_fg_color),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&status)
                                            .strong()
                                            .color(ui.visuals().warn_fg_color),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&status);
                            });
                        });
                        if kit::tool(ui, icons::X, tr!("Dismiss", "关闭提示")).clicked() {
                            dismissed = true;
                        }
                    }
                    if let Some(text) = &translation {
                        let segment = (ui.available_width() * 0.30).clamp(90., 300.);
                        ui.scope(|ui| {
                            ui.set_width(segment);
                            ui.add(egui::Label::new(RichText::new(text).small().weak()).truncate())
                                .on_hover_text(text);
                        });
                    }
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        if project {
                            self.panels.research.show_chat_status(ui, &mut self.cx);
                        } else if library || reader.is_some() {
                            self.panels
                                .library
                                .show_chat_status(ui, &mut self.cx, reader);
                        } else {
                            let papers = self
                                .panels
                                .library
                                .catalog_ready()
                                .then_some(self.cx.papers.len());
                            let project_name = self
                                .cx
                                .has_project()
                                .then_some(self.cx.project_name.as_str());
                            let line = footer_workspace_line(
                                self.cx.section,
                                project_name,
                                papers,
                                self.cx.projects.len(),
                                self.cx.evidence.len(),
                            );
                            ui.add(
                                egui::Label::new(RichText::new(&line).small().weak()).truncate(),
                            )
                            .on_hover_text(line);
                        }
                    });
                });
                if !dismissed && self.cx.status_line.is_empty() {
                    self.cx.status_line = status;
                }
            });
    }

    pub(crate) fn chat_drawer_for_library(&mut self) {
        self.assistant = false;
        self.narrow_inspector = false;
        self.panels.library.open_chat(false);
    }

    fn inspector(&mut self, ui: &mut Ui) {
        let active = self.current();
        if self.assistant {
            ui.horizontal(|ui| {
                kit::heading(ui, icons::CHAT_CIRCLE_TEXT, tr!("Assistant", "研究助手"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::tool(ui, icons::X, tr!("Back to details", "返回详情")).clicked() {
                        self.assistant = false;
                    }
                });
            });
            ui.separator();
        }
        if self.assistant {
            self.panels
                .research
                .assistant_pane(ui, &mut self.cx, active == Surface::Research);
        } else if active == Surface::Research {
            self.panels
                .research
                .details(ui, &mut self.cx, &mut self.panels.lab);
        } else if active == Surface::Reader && !self.assistant {
            if let Some(sha) = self.panels.reader.active_revision() {
                let id = egui::Id::unique(("reader-dock-ai", sha));
                let mut page = ui
                    .ctx()
                    .data(|d| d.get_temp::<ReaderDock>(id))
                    .unwrap_or(ReaderDock::Chat);
                ui.horizontal(|ui| {
                    let compact = ui.available_width() < 337.;
                    ui.spacing_mut().item_spacing.x = 3.;
                    for (tab, icon, label) in [
                        (
                            ReaderDock::Chat,
                            icons::CHAT_CIRCLE_TEXT,
                            tr!("AI chat", "AI 对话"),
                        ),
                        (ReaderDock::Outline, icons::LIST, tr!("Outline", "目录")),
                        (
                            ReaderDock::Selection,
                            icons::BOOKMARK_SIMPLE,
                            tr!("Selection", "选区"),
                        ),
                        (
                            ReaderDock::Discussions,
                            icons::QUOTES,
                            tr!("Discussions", "关联讨论"),
                        ),
                    ] {
                        let button = if compact && tab != page {
                            kit::tool(ui, icon, label)
                        } else {
                            kit::choice(ui, page == tab, icon, label)
                        };
                        if button.clicked() {
                            page = tab;
                        }
                    }
                });
                ui.ctx().data_mut(|data| data.insert_temp(id, page));
                match page {
                    ReaderDock::Chat => {
                        self.panels.library.reader_chat_panel(ui, &mut self.cx, sha)
                    }
                    ReaderDock::Outline => self.panels.reader.sidebar(ui, &mut self.cx),
                    ReaderDock::Selection => self.panels.reader.inspector(ui, &mut self.cx),
                    ReaderDock::Discussions => self.panels.reader.discussions(ui, &mut self.cx),
                }
            } else {
                self.panels.view(active).inspector(ui, &mut self.cx);
            }
        } else {
            self.panels.view(active).inspector(ui, &mut self.cx);
        }
    }
    fn dialogs(&mut self, ctx: &Context) {
        if let Some(pending) = &self.pending {
            let wide = !matches!(pending.action, Confirmation::Handoff(..));
            let mut change_app = false;
            let modal = approval::modal(ctx, egui::Id::unique(("gate", pending.id)), wide).show(ctx, |ui| {
                ui.set_width(approval::content_width(ctx, wide));
                let (effect, before) = match &pending.action {
                    Confirmation::Handoff(request, _) => {
                        return confirm_handoff(ui, request, &self.cx.project_name, &mut change_app);
                    }
                    Confirmation::Console(session, _) => {
                        ui.label(tr!("Open a separate CLI session in an empty folder. No project material is passed.", "在空目录中打开独立会话，不传入课题材料。"));
                        ui.monospace(format!("SHA-256  {}", session.revision()));
                        return approval::show(ui, &Effect::Run(session.launch().clone()), "");
                    }
                    Confirmation::Save { effect, before, .. } => (effect, before),
                };
                if let Effect::Save(change) = effect {
                    let root = if change.file.root == self.cx.vault_id {
                        self.cx.vault.as_ref()
                    } else {
                        self.cx
                            .project_roots
                            .iter()
                            .find(|(id, _)| *id == change.file.root)
                            .map(|(_, p)| p)
                    };
                    if let Some(base) = root {
                        return approval::show_in(ui, effect, before, Some((&self.cx.project_name, base)));
                    }
                }
                approval::show(ui, effect, before)
            });
            if change_app {
                let pending = self.pending.take().unwrap();
                if let Confirmation::Handoff(request, app) = pending.action {
                    match self.cx.gate.decide(pending.id, Decision::Reject) {
                        Ok(_) => self.choose_tool(request.plan, Some(app), request.reader_origin),
                        Err(error) => self.cx.status(error.to_string()),
                    }
                }
                return;
            }
            if let Some(answer) = modal
                .inner
                .or_else(|| modal.should_close().then_some(Decision::Reject))
            {
                let grant = self.cx.gate.decide(pending.id, answer);
                let continuation = match self.pending.take().unwrap().action {
                    Confirmation::Save {
                        chat: Some(sources),
                        ..
                    } => {
                        match grant {
                            Ok(Some(permit))
                                if permit.scope().workspace_id == self.cx.workspace_id
                                    && permit.scope().project_id == self.cx.project_id =>
                            {
                                let io = Sources::from_desk(&self.cx);
                                let (tx, rx) = mpsc::sync_channel(1);
                                self.chat_save = Some(rx);
                                let ctx = ctx.clone();
                                self.cx.runtime.spawn_blocking(move || {
                                    let _ = tx.send(sources.save(io, permit));
                                    ctx.request_repaint();
                                });
                            }
                            Ok(Some(_)) => {
                                self.cx.status(tr!("The project changed.", "课题已变更。"))
                            }
                            Ok(None) => {}
                            Err(error) => self.cx.status(error.to_string()),
                        }
                        return;
                    }
                    Confirmation::Save { then_close, .. } => then_close,
                    Confirmation::Console(session, scope) => {
                        match grant {
                            Ok(Some(permit))
                                if *permit.scope() == scope
                                    && scope.workspace_id == self.cx.workspace_id
                                    && scope.project_id == self.cx.project_id =>
                            {
                                self.handoff_result =
                                    Some(agents::open_console(*session, &self.cx, ctx, permit));
                            }
                            Ok(Some(_)) => {
                                self.cx.status(tr!("The project changed.", "课题已变更。"))
                            }
                            Ok(None) => {}
                            Err(e) => self.cx.status(e.to_string()),
                        }
                        return;
                    }
                    Confirmation::Handoff(request, _) => {
                        match grant.and_then(|p| {
                            p.map(|permit| self.start_handoff(*request, ctx, permit))
                                .transpose()
                        }) {
                            Ok(Some(rx)) => {
                                self.handoff_result = Some(rx);
                                self.cx.status(tr!(
                                    "Checking the handoff target…",
                                    "正在核对交接目标…"
                                ));
                            }
                            Ok(None) => self.cx.status(tr!(
                                "Rejected. No external app was opened.",
                                "已拒绝，未打开外部程序"
                            )),
                            Err(e) => self.cx.status(e.to_string()),
                        }
                        return;
                    }
                };
                match grant.and_then(|p| p.map(|p| self.cx.roots.save(p)).transpose()) {
                    Ok(Some(doc)) => {
                        self.route(ctx, Intent::Saved(doc));
                        if let Some(target) = continuation {
                            self.request_close(target, ctx);
                        }
                    }
                    Ok(None) => self.cx.status(tr!(
                        "Rejected. The original file is unchanged.",
                        "已拒绝，原文件未变"
                    )),
                    Err(e) => self.cx.status(e.to_string()),
                }
            }
            return;
        }
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let mut done = false;
        let mut command = None;
        let mut review_open = false;
        let palette = matches!(popup, Popup::Commands(_));
        let modal = approval::modal(ctx, egui::Id::unique(("workbench-popup", palette)), palette).show(ctx, |ui| {
            ui.set_width(approval::content_width(ctx, palette));
            match &mut popup {
                Popup::OpenWith(picker) => match picker.show(ui, &self.cx) {
                    open_with::PickerAction::Cancel => done = true,
                    open_with::PickerAction::Review => review_open = true,
                    open_with::PickerAction::Stay => {}
                },
                Popup::Commands(state) => {
                    command = state.show(ui, &self.cx, &self.tab_bar.labels, self.tab_bar.selected(self.tabs.selected));
                }
                Popup::Find { cite, query, focus } => {
                    ui.heading(if *cite {
                        tr!("Copy citation", "复制文献引用")
                    } else {
                        tr!("Search workspace", "搜索工作区")
                    });
                    let response = ui.add(
                        egui::TextEdit::singleline(query)
                            .desired_width(f32::INFINITY)
                            .hint_text(tr!("Title, citation key or keywords", "标题、引用键或关键词")),
                    );
                    if *focus {
                        response.request_focus();
                        *focus = false;
                    }
                    let needle = query.trim().to_lowercase();
                    let mut choice = None;
                    ScrollArea::vertical().max_height(360.).show(ui, |ui| {
                        for p in self
                            .cx
                            .papers
                            .iter()
                            .filter(|p| {
                                needle.is_empty()
                                    || p.title.to_lowercase().contains(&needle)
                                    || p.key.to_lowercase().contains(&needle)
                            })
                            .take(40)
                        {
                            let row = ui.add_sized(
                                [ui.available_width(), 30.],
                                egui::Button::new(format!("{}    {}", p.key, p.title))
                                    .truncate()
                                    .frame(false),
                            );
                            if row.on_hover_text(&p.title).clicked() {
                                choice = Some(p.clone());
                            }
                        }
                    });
                    if let Some(p) = choice {
                        if *cite {
                            self.cx.emit(Intent::InsertCitation(p.id));
                        } else if let Some(path) = p.pdf {
                            self.cx.emit(Intent::OpenPdf {
                                path,
                                sha: p.sha,
                                page: None,
                                boxes: vec![],
                            });
                        } else if let Some(file) = p.report {
                            self.cx.emit(Intent::OpenFile(file));
                        } else {
                            self.cx.emit(Intent::Search(p.title));
                        }
                        done = true;
                    }
                    if !*cite
                        && (ui.button(tr!("Search full text and notes", "搜索全文与笔记")).clicked()
                            || response.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        self.cx.emit(Intent::Search(std::mem::take(query)));
                        done = true;
                    }
                    if self.cx.papers.is_empty() {
                        ui.weak(tr!("Open a vault or import a PDF or BibTeX file to start your library.", "还没有文献，先打开知识库或导入 PDF / BibTeX。"));
                    }
                }
                Popup::Discard(target, surface, draft) => {
                    ui.heading(tr!("Unsaved changes", "还有未保存的编辑"));
                    ui.monospace(draft.file.path.to_string());
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr!("Save", "保存")).clicked() {
                            self.offer(draft.clone(), Some(target.clone()));
                            done = true;
                        }
                        if ui.button(tr!("Discard changes to this file", "放弃此文件的修改")).clicked() {
                            match surface {
                                Surface::Library => {
                                    self.panels.library.discard_file(&draft.file, &mut self.cx)
                                }
                                Surface::Lab => {
                                    self.panels.lab.discard_file(&draft.file, &mut self.cx)
                                }
                                Surface::Writing => {
                                    self.panels.writing.discard_file(&draft.file, &mut self.cx)
                                }
                                _ => unreachable!("only editor surfaces supply a draft"),
                            }
                            self.request_close(target.clone(), ctx);
                            done = true;
                        }
                        if ui.button(tr!("Keep editing", "返回编辑")).clicked() {
                            done = true;
                        }
                    });
                }
                Popup::LeaveTerminal(target) => {
                    ui.heading(tr!("End all terminal sessions in this project?", "结束当前课题的所有终端会话？"));
                    ui.label(tr!("Switching projects stops every terminal tab and its child processes, including hidden sessions.", "切换课题会停止所有终端标签及其子进程，包括已收起的会话。"));
                    ui.horizontal(|ui| {
                        if ui.button(tr!("Stay", "留在当前课题")).clicked() { done = true; }
                        if ui.button(tr!("End terminal and switch", "结束终端并切换")).clicked() {
                            self.terminal.stop();
                            self.ending_terminal = Some(target.clone());
                            ctx.request_repaint();
                            done = true;
                        }
                    });
                }
                Popup::LiveJobs => {
                    ui.heading(tr!("Managed processes are still running", "仍有运行中的程序"));
                    ui.label(tr!("Quitting stops managed experiments and all terminal sessions. External editors and readers stay open.", "退出会结束研舟管理的实验与所有内置终端会话，外部编辑器和阅读器不受影响。"));
                    ui.horizontal(|ui| {
                        if ui.button(tr!("Stay", "留在工作台")).clicked() {done=true;}
                        if ui.button(tr!("Stop managed processes and quit", "停止受管程序并退出")).clicked() {
                            if self.terminal.running() {
                                self.terminal.stop();
                                self.ending_terminal = Some(CloseTarget::Quit);
                                ctx.request_repaint();
                            } else {
                                self.persist();
                                self.exiting = true;
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                            done=true;
                        }
                    });
                }
                Popup::Recovery => {
                    ui.heading(tr!("Files to review", "待核对的文件"));
                    ui.label(tr!("The previous write was interrupted. Compare the files below. ResearchDesk will not repeat the write automatically.", "上次写入没有完整结束。请比较下列文件；不会自动重放写入。"));
                    ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.55).show(ui, |ui| {
                        for item in &self.cx.recovery {
                            match item {
                                Recovery::Target(path) => {
                                    ui.label(tr!("Restore or export incomplete. Check the folder:", "恢复或导出未完成，请核对目录："));
                                    ui.monospace(path.display().to_string());
                                }
                                Recovery::Write(path, stage) => {
                                    ui.monospace(path.to_string());
                                    ui.label(tr!("Compare the file on disk with this staged file:", "需核对磁盘内容与暂存文件："));
                                    ui.monospace(stage.display().to_string());
                                }
                            }
                        }
                    });
                    done = ui.button(tr!("Back", "返回")).clicked();
                }
            }
        });
        if review_open && let Popup::OpenWith(picker) = popup {
            self.review_picker(*picker);
        } else if let Some(choice) = command {
            let mut keep_palette = false;
            match choice {
                commands::Choice::Shell(action) => self.action(action, ctx),
                commands::Choice::Intent(intent) => self.cx.emit(intent),
                commands::Choice::Evidence(query) => {
                    if self
                        .panels
                        .library
                        .begin_evidence_search(&mut self.cx, Some(query), None)
                    {
                        self.cx.emit(Intent::LibraryCenter);
                    } else {
                        // The switch was refused with no mutation and the
                        // reason is already on the status line. Keep this
                        // same invocation (query intact) and show the reason
                        // inline; the consumed choice is never re-submitted.
                        keep_palette = true;
                        let reason = self.panels.library.evidence_refusal(&self.cx);
                        if let (Some(reason), Popup::Commands(state)) = (reason, &mut popup) {
                            state.refuse_evidence(reason);
                        }
                    }
                }
                commands::Choice::Cancel => (),
            }
            ctx.request_repaint();
            if keep_palette {
                self.popup = Some(popup);
            }
        } else if !done && !modal.should_close() {
            self.popup = Some(popup);
        }
    }
}
impl eframe::App for Workbench {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.transition.tick(ctx);
        if self.ending_terminal.is_some() {
            self.terminal.tick(ctx, &mut self.cx);
            if self.terminal.running() {
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
            if let Some(target) = self.ending_terminal.take() {
                self.hide_terminal(ctx);
                self.terminal = Default::default();
                if matches!(target, CloseTarget::Quit) {
                    self.persist();
                    self.exiting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
                self.close_target(target, ctx);
            }
        }
        self.backdrop.tick(ctx, &self.cx.store);
        self.git_import.tick(ctx, &mut self.cx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.exiting {
            self.request_close(CloseTarget::Quit, ctx);
            if !self.exiting {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
        if !self.exiting {
            self.updates.check(
                updates::Check::Scheduled,
                ctx,
                &self.cx.runtime,
                &self.cx.store,
            );
        }
        self.tick_native(ctx);
        if let Some(rx) = &self.chat_save {
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(rd_core::DeskError::Unavailable(
                        tr!(
                            "The save was interrupted. Check the file.",
                            "写入被中断，请核对文件。"
                        )
                        .into(),
                    )))
                }
            };
            if let Some(result) = result {
                self.chat_save = None;
                match result {
                    Ok(doc) => self.route(ctx, Intent::Saved(doc)),
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
        }
        while let Ok((scope, path)) = self.picker_rx.try_recv() {
            if self.vault_pick.as_ref() != Some(&scope) {
                continue;
            }
            self.vault_pick = None;
            if (scope.workspace_id, scope.project_id) != (self.cx.workspace_id, self.cx.project_id)
            {
                continue;
            }
            if self.pending.is_some() || self.popup.is_some() {
                self.cx.status(tr!(
                    "Finish the current action, then select the vault again.",
                    "请完成当前操作，再重新选择知识库"
                ));
                continue;
            }
            self.request_close(CloseTarget::Vault(path), ctx);
        }
        let files = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_owned())
                .collect::<Vec<_>>()
        });
        if !files.is_empty() {
            if self.settings_open {
                self.settings_drop_refused = true;
                ctx.request_repaint();
            } else {
                self.cx.emit(Intent::DropFiles(files));
            }
        }
        for _ in 0..64 {
            let Some(msg) = self.cx.queue.pop_front() else {
                break;
            };
            self.route(ctx, msg);
        }
        if let Some(rx) = &self.handoff_result {
            let message = match rx.try_recv() {
                Ok(Ok(message)) => Some(message),
                Ok(Err(e)) => Some(e.to_string()),
                Err(mpsc::TryRecvError::Disconnected) => Some(
                    tr!(
                        "Handoff interrupted. Check the external app.",
                        "交接中断，请核对外部程序"
                    )
                    .into(),
                ),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(message) = message {
                self.handoff_result = None;
                self.cx.status(message);
            }
        }
        let loading_catalog = !self.panels.library.catalog_ready();
        self.panels.tick(ctx, &mut self.cx);
        self.panels.research.observe_trials(
            &self.cx,
            self.panels.lab.research_runs(),
            self.panels.lab.trial_progress(),
        );
        self.terminal.tick(ctx, &mut self.cx);
        self.cx.poll_discussions();
        if loading_catalog && self.panels.library.catalog_ready() && !self.tabs.items.is_empty() {
            self.refresh_tab_titles();
        }
        if self.panels.library.catalog_ready()
            && let Some(intent) = self.waiting_note.take()
        {
            self.route(ctx, intent);
        }
        if !self.cx.queue.is_empty() {
            ctx.request_repaint();
        }
    }
    fn on_exit(&mut self) {
        self.panels.reader.deactivate(&mut self.cx);
        self.cx.gate.clear();
        if let Some(engine) = &self.cx.engine {
            self.cx.runtime.block_on(async {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    engine.shutdown_translation(),
                )
                .await;
            });
        }
        self.persist();
    }
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let width = ui.available_width();
        let background = ui.visuals().faint_bg_color;
        ui.painter().rect_filled(ui.max_rect(), 0, background);
        // The steward modal owns this frame: a click already in flight when
        // it appeared must not land on the panels painted underneath it.
        // Its own modal layer is shown from the context at the end of `ui`.
        if self.steward.active() {
            ui.disable();
        }
        if self.ending_terminal.is_some() {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!(
                        "Waiting for terminal sessions and their child processes to stop…",
                        "正在等待所有终端及其子进程退出…"
                    ));
                });
            });
            return;
        }
        let surface = self.current();
        self.auto_import_tick();
        self.cx.reading = surface == Surface::Reader;
        let project_chrome = self.cx.section != Section::Library && self.cx.has_project();
        if self.terminal_open && !project_chrome {
            self.hide_terminal(&ctx);
        }
        if surface == Surface::Reader
            && self.panels.reader.take_discussion_request()
            && let Some(sha) = self.panels.reader.active_revision()
        {
            self.assistant = false;
            self.tabs.shell.right_open = true;
            self.narrow_inspector = true;
            if width < 960. {
                self.tabs.shell.compact_open = false;
            }
            ctx.data_mut(|d| {
                d.insert_temp(
                    egui::Id::unique(("reader-dock-ai", sha)),
                    ReaderDock::Discussions,
                )
            });
        }
        let central_chat = (surface == Surface::Library
            && self.cx.section == Section::Library
            && self.panels.library.central_chat())
            || (surface == Surface::Research && self.panels.research.chat_visible());
        if surface == Surface::Library && self.panels.library.take_dock_request() {
            if central_chat {
                self.chat_drawer = true;
            } else {
                self.tabs.shell.right_open = true;
                self.narrow_inspector = true;
            }
            if width < 960. {
                self.tabs.shell.compact_open = false;
            }
        }
        let paired = self.paired.visible(&self.cx, self.pair_host());
        let terminal_blocked = self.settings_open
            || self.popup.is_some()
            || self.pending.is_some()
            || self.git_import.active()
            || self.steward.active()
            || (surface == Surface::Reader && self.panels.reader.awaiting_decision())
            || (surface == Surface::Research && self.panels.research.awaiting_decision())
            || (surface == Surface::Library && self.panels.library.awaiting_decision());
        let active_tool = match surface {
            _ if self.terminal_open => Some(crate::ui::shell::StudyTool::Terminal),
            Surface::Research => self.panels.research.active_tool(),
            Surface::Library if self.cx.section == Section::Notes => {
                Some(crate::ui::shell::StudyTool::Notes)
            }
            Surface::Lab if self.cx.section == Section::Experiments => {
                Some(crate::ui::shell::StudyTool::Experiments)
            }
            _ => None,
        };
        let prev_panes = (self.tabs.shell.left_open, self.tabs.shell.right_open);
        let compact_was_open = self.tabs.shell.compact_open;
        let landing = match self.current() {
            Surface::Library => {
                self.cx.section == Section::Library && self.panels.library.landing()
            }
            Surface::Research => !self.cx.has_project(),
            _ => false,
        };
        if surface == Surface::Research && self.panels.research.chat_visible() {
            self.assistant = false;
        }
        if !central_chat || paired || self.terminal_open {
            self.focus_chat = false;
        }
        let show_details = !paired
            && !self.focus_chat
            && match surface {
                Surface::Research => {
                    self.cx.has_project()
                        && (self.assistant || self.panels.research.needs_inspector(&self.cx))
                }
                Surface::Library if self.cx.section == Section::Notes => {
                    self.assistant || self.panels.library.visible_editor(&self.cx).is_some()
                }
                Surface::Library => self.assistant || self.panels.library.show_library_details(),
                Surface::Lab if self.cx.section == Section::Code => {
                    self.assistant || self.panels.lab.current_file().is_some()
                }
                Surface::Writing => self.assistant || self.panels.writing.needs_inspector(&self.cx),
                _ => true,
            };
        let close_settings = self.settings_open
            && self.pending.is_none()
            && self.popup.is_none()
            && self.settings.close_requested(&ctx);
        self.tabs.shell.terminal_focused = self.terminal_open && self.terminal.focused(&ctx);
        let close_window = window::title_bar(ui, |ui| {
            if let Some(action) = self.tabs.shell.top(
                ui,
                &self.tab_bar.labels,
                self.tab_bar.selected(self.tabs.selected),
                project_chrome,
                show_details,
                central_chat.then_some(&mut self.chat_drawer),
                active_tool,
            ) && !self.git_import.active()
                && !self.settings_open
                && self.pending.is_none()
                && !self.steward.active()
                && self.popup.is_none()
                && !(terminal_blocked && action == crate::ui::shell::ShellAction::NewTerminal)
            {
                self.action(action, &ctx);
            }
        });
        if close_window {
            self.request_close(CloseTarget::Quit, &ctx);
        }
        if self.focus_chat
            && (self.tabs.shell.left_open != prev_panes.0
                || self.tabs.shell.compact_open != compact_was_open)
        {
            self.tabs.shell.left_open = true;
            self.focus_chat = false;
        }
        if self.tabs.shell.right_open != prev_panes.1 && width < 1200. {
            self.narrow_inspector = self.tabs.shell.right_open;
        }
        if width < 960. && self.tabs.shell.compact_open {
            if !compact_was_open {
                self.narrow_inspector = false;
                self.chat_drawer = false;
            } else if show_details
                && (if central_chat {
                    self.chat_drawer
                } else {
                    self.narrow_inspector
                })
            {
                self.tabs.shell.compact_open = false;
            }
        }
        if prev_panes != (self.tabs.shell.left_open, self.tabs.shell.right_open) {
            self.persist();
        }
        let inset = if width < 960. { 10 } else { 20 };
        let workspace = egui::Frame::NONE
            .fill(ui.visuals().panel_fill)
            .corner_radius(egui::CornerRadius {
                nw: 12,
                ne: 0,
                sw: 12,
                se: 0,
            })
            .inner_margin(egui::Margin::symmetric(
                inset,
                if width < 960. { 8 } else { 16 },
            ));
        if !terminal_blocked
            && !self.settings_open
            && self.popup.is_none()
            && self.pending.is_none()
            && let Some(version) = self.updates.notification()
        {
            Panel::top("release-notification")
                .resizable(false)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(trf!(
                            "ResearchDesk {version} is available",
                            "ResearchDesk {version} 已发布"
                        ));
                        ui.hyperlink_to(
                            tr!("View release on GitHub", "查看 GitHub 发布页"),
                            version.release_url(),
                        );
                        if ui
                            .small_button(tr!("Dismiss this version", "不再提醒此版本"))
                            .clicked()
                        {
                            self.updates.dismiss(version, &self.cx.store);
                            if let Some(issue) = &self.updates.storage_issue {
                                self.cx.status(issue.clone());
                            }
                        }
                    });
                });
        }
        self.shell_footer(ui, surface, central_chat, paired);
        let layout = self.tabs.shell.layout(width);
        if !self.focus_chat {
            let mut bar_action = None;
            Panel::left("activity-bar")
                .exact_size(48.)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    egui::Frame::NONE
                        .fill(background)
                        .inner_margin(egui::Margin::symmetric(4, 6)),
                )
                .show(ui, |ui| {
                    bar_action = self.tabs.shell.activity_bar(ui, self.assistant);
                });
            if let Some(action) = bar_action {
                match action {
                    crate::ui::shell::ShellAction::Navigate(Section::Projects)
                        if self.cx.section == Section::Library && self.cx.has_project() =>
                    {
                        self.cx.emit(Intent::OpenAgentChat);
                    }
                    other => self.action(other, ui.ctx()),
                }
            }
        }
        if !self.focus_chat && width >= 960. {
            let left_max = (width * 0.27).clamp(250., 380.);
            let mut left_open = self.tabs.shell.left_open;
            let prev_left_open = left_open;
            Panel::left("navigation")
                .drag_to_open(false)
                .resizable(true)
                .default_size(layout.left_width.clamp(240., left_max))
                .size_range(204.0..=left_max)
                .show_separator_line(false)
                .frame(
                    egui::Frame::NONE
                        .fill(background)
                        .inner_margin(egui::Margin::symmetric(10, 6)),
                )
                .show_collapsible(ui, &mut left_open, |ui| self.navigation(ui));
            if left_open != prev_left_open {
                self.tabs.shell.left_open = left_open;
                self.persist();
            }
        } else if !self.focus_chat && !layout.compact_left {
            // A menu owns the viewport's popup slot, so it cannot host our two pickers.
            Panel::left("compact-navigation")
                .exact_size(layout.left_width)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    egui::Frame::NONE
                        .fill(background)
                        .inner_margin(egui::Margin::symmetric(8, 6)),
                )
                .show(ui, |ui| self.navigation(ui));
        }
        if self.terminal_open && self.cx.has_project() {
            let available = ui.available_height();
            let limit = (available * 0.73).min((available - 120.).max(80.));
            // An action in the title bar can also have opened a modal on this frame.
            let blocked = terminal_blocked
                || self.popup.is_some()
                || self.settings_open
                || self.pending.is_some();
            Panel::bottom("embedded-terminal")
                .resizable(true)
                .drag_to_open(false)
                .size_range(155_f32.min(limit)..=limit)
                .default_size((available * 0.37).max(264.).min(limit))
                .frame(
                    egui::Frame::NONE
                        .fill(ui.visuals().panel_fill)
                        .inner_margin(egui::Margin::symmetric(11, 6)),
                )
                .show(ui, |ui| {
                    ui.set_min_height(ui.available_height());
                    if blocked {
                        ui.disable();
                    }
                    if let Some(prefs) = self.panels.research.loaded_project(&self.cx) {
                        if self.terminal.show(ui, &mut self.cx, prefs) {
                            self.hide_terminal(&ctx);
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!(
                                "Waiting for the saved project folder…",
                                "正在读取已保存的课题目录…"
                            ));
                            if kit::tool(ui, icons::X, tr!("Hide terminal", "收起终端")).clicked()
                            {
                                self.hide_terminal(&ctx);
                            }
                        });
                    }
                });
        }
        if paired {
            self.paired.render(ui, &mut self.cx);
        }
        if show_details {
            let mut right_open = if central_chat {
                self.chat_drawer
            } else if width < 1200. {
                self.narrow_inspector
            } else {
                self.tabs.shell.right_open
            };
            if !right_open && self.current() == Surface::Library && self.panels.library.chat_open()
            {
                self.panels.library.open_chat(false);
            }
            let prev_right_open = right_open;
            let inspector_chat = self.assistant
                || (surface == Surface::Library
                    && self.cx.section == Section::Library
                    && !central_chat
                    && self.panels.library.chat_open());
            if inspector_chat != self.inspector_chat {
                self.inspector_chat = inspector_chat;
                store_inspector_width(&ctx, ui, inspector_width(width, inspector_chat));
            }
            let right_max = inspector_max_width(width, inspector_chat);
            Panel::right("inspector")
                .drag_to_open(false)
                .resizable(true)
                .default_size(inspector_width(width, inspector_chat))
                .size_range(264.0..=right_max)
                .frame(
                    egui::Frame::NONE
                        .fill(ui.visuals().panel_fill)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show_collapsible(ui, &mut right_open, |ui| {
                    self.inspector(ui);
                });
            if central_chat {
                self.chat_drawer = right_open;
            } else if right_open != prev_right_open {
                self.tabs.shell.right_open = right_open;
                if width < 1200. {
                    self.narrow_inspector = right_open;
                }
                if right_open && width < 960. {
                    self.tabs.shell.compact_open = false;
                }
                self.persist();
            }
        }
        egui::CentralPanel::default()
            .frame(workspace)
            .show(ui, |ui| {
                if (landing && layout.compact_left)
                    || (show_details && !central_chat && width < 1200.0)
                {
                    ui.horizontal(|ui| {
                        if landing && layout.compact_left {
                            self.recovery_entry(ui);
                        }
                        if show_details && !central_chat && width < 1200.0 {
                            let details_label = if self.narrow_inspector {
                                tr!("Hide details", "收起详情")
                            } else {
                                tr!("Details", "详情")
                            };
                            if ui.small_button(details_label).clicked() {
                                self.narrow_inspector = !self.narrow_inspector;
                                self.tabs.shell.right_open = self.narrow_inspector;
                                if self.narrow_inspector && width < 960. {
                                    self.tabs.shell.compact_open = false;
                                }
                                self.persist();
                            }
                        }
                    });
                }
                let active = self.current();
                if (active == Surface::Library
                    && self.cx.section == Section::Library
                    && self.panels.library.central_chat())
                    || (active == Surface::Research && self.panels.research.chat_visible())
                {
                    self.backdrop.paint(ui, ui.available_rect_before_wrap());
                }
                ui.push_id(
                    (
                        self.cx.workspace_id,
                        self.cx.project_id,
                        self.cx.section,
                        self.tabs.selected,
                    ),
                    |ui| {
                        if paired && self.paired.saved_answer(ui, &mut self.cx) {
                            return;
                        }
                        if paired
                            && let Some(crate::ui::paired::Host::Reader(sha)) = self.paired.host
                        {
                            self.panels.library.reader_chat_panel(ui, &mut self.cx, sha);
                        } else if paired
                            && self.panels.library.chat_open()
                            && active == Surface::Library
                            && !self.panels.library.central_chat()
                        {
                            self.panels.library.chat_panel(ui, &mut self.cx);
                        } else {
                            if project_chrome && !self.cx.reading && !paired && !self.settings_open
                            {
                                self.panels.research.workspace_bar(ui, &mut self.cx);
                            }
                            theme::motion::enter(
                                ui,
                                (
                                    self.cx.workspace_id,
                                    self.cx.project_id,
                                    self.cx.section,
                                    self.tabs.selected,
                                ),
                            );
                            self.panels.view(active).show(ui, &mut self.cx);
                        }
                    },
                );
            });
        // One foreground owner per frame. A result that arrives while Settings is open
        // remains pending; dismissing Settings must never also dismiss or approve it.
        if self.steward.active() {
            self.steward.show(&ctx, &mut self.cx, &self.panels.library);
        } else if self.pending.is_some() || self.popup.is_some() {
            self.settings.cancel_recording();
            self.dialogs(&ctx);
        } else if self.git_import.active() {
            self.git_import.show(&ctx, &mut self.cx);
        } else if self.settings_open {
            let dismiss = close_settings || settings::overlay(&ctx, |ui| self.settings_pane(ui));
            let size = settings::saved_size(&ctx);
            if self.settings_size != size && !ctx.input(|i| i.pointer.any_down()) {
                self.settings_size = size;
                let saved = match size {
                    Some(size) => {
                        self.cx
                            .store
                            .put(Table::Session, "desktop", "settings-size", &size)
                    }
                    None => self
                        .cx
                        .store
                        .remove(Table::Session, "desktop", "settings-size"),
                };
                if let Err(error) = saved {
                    self.cx.status(error.to_string());
                }
            }
            if dismiss {
                self.close_settings();
                ctx.request_repaint();
            }
        } else {
            match self.current() {
                Surface::Reader => self.panels.reader.confirm(&ctx, &mut self.cx),
                Surface::Research => self.panels.research.asset_dialog(&ctx, &mut self.cx),
                _ => {}
            }
        }
        window::resize_edges(ui);
        self.transition.paint(&ctx);
        self.splash(&ctx);
        if !self.cx.queue.is_empty() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod proof;
