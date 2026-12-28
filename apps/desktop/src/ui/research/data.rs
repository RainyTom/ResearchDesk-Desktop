//! Project-local read-only previews. The two destinations retain independent selections;
//! picking, opening and paging are separate worker requests with single-use receivers.
mod database;
mod notebook;
#[cfg(test)]
mod tests;

use crate::{
    desk::{Desk, Intent},
    flow::research::{Project, locations::Locations},
    ui::kit::{self, icons},
};
use database::{Database, Request};
use egui::{Align, Frame, Label, Layout, Ui, vec2};
use notebook::Book;
use rd_core::{DeskError, FileRef, RelPath, Result, Revision, RootId, tr};
use rd_platform::{Roots, open_local_file};
use rd_store::inspect::{Snapshot, private_name};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct Data {
    binding: Option<Binding>,
    notebook: Slot,
    database: Slot,
}

struct Binding {
    key: String,
    locations: Locations,
    grants: Grants,
}

#[derive(Clone, Default)]
struct Grants {
    folders: Vec<PathBuf>,
    checkouts: Vec<(RootId, PathBuf)>,
}

impl Grants {
    fn new(locations: &Locations, checkouts: &[(RootId, PathBuf)]) -> Self {
        let mut folders = Vec::new();
        if !locations.root.as_os_str().is_empty() {
            folders.push(locations.root.clone());
        }
        folders.extend(
            (0..locations.details.len())
                .map(|i| locations.path(i))
                .filter(|path| !path.as_os_str().is_empty())
                .map(Path::to_owned),
        );
        folders.extend(locations.custom_paths().into_iter().filter(|path| !path.as_os_str().is_empty()));
        Self { folders, checkouts: checkouts.to_vec() }
    }

    fn first(&self) -> Option<&PathBuf> {
        self.folders.first().or_else(|| self.checkouts.first().map(|(_, path)| path))
    }

    fn open(&self, roots: &Roots, path: &Path, notebook: bool) -> Result<File> {
        let denied = || DeskError::Denied(tr!(
            "Choose a regular, non-private file in this project's linked folders. Links are not supported.",
            "请在本课题已关联目录内选择普通、非敏感文件，不支持链接。"
        ).into());
        if !path.is_absolute() || !path.extension().and_then(|ext| ext.to_str())
            .is_some_and(|ext| extensions(notebook).iter().any(|s| ext.eq_ignore_ascii_case(s)))
            || path.iter().any(|part| part.to_str().is_none_or(|s| s.starts_with('.') || private_name(s))) {
            return Err(denied());
        }
        if let Some((id, base)) = self.checkouts.iter().find(|(_, base)| !base.as_os_str().is_empty() && path.starts_with(base)) {
            let checked = roots.validate_project_location(base)?;
            let relative = path.strip_prefix(&checked).map_err(|_| denied())?;
            let file = FileRef { root: *id, path: RelPath::new(relative)? };
            if roots.resolve(&file)? != path {
                return Err(denied());
            }
        } else {
            let base = self.folders.iter().find(|base| !base.as_os_str().is_empty() && path.starts_with(base)).ok_or_else(denied)?;
            let checked = roots.validate_project_location(base)?;
            RelPath::new(path.strip_prefix(&checked).map_err(|_| denied())?)?;
        }
        let file = open_local_file(path)?;
        if !notebook {
            // Check existence only. Never open a journal path, even if it is a link.
            for suffix in ["-wal", "-journal", "-shm"] {
                let mut companion = path.as_os_str().to_owned();
                companion.push(suffix);
                match fs::symlink_metadata(companion) {
                    Err(error) if error.kind() == ErrorKind::NotFound => (),
                    _ => return Err(DeskError::Denied(tr!(
                        "Cannot confirm a standalone SQLite image. Close the writer or choose a standalone export.",
                        "无法确认数据库为独立快照，请关闭写入程序或选择单独导出的 SQLite 文件。"
                    ).into())),
                }
            }
        }
        Ok(file)
    }
}

fn extensions(notebook: bool) -> &'static [&'static str] {
    if notebook { &["ipynb"] } else { &["db", "sqlite", "sqlite3"] }
}

fn title(notebook: bool) -> &'static str {
    if notebook { tr!("Notebook", "笔记本") } else { tr!("Database", "数据库") }
}

fn caption(notebook: bool) -> &'static str {
    if notebook {
        tr!("Jupyter v4 · .ipynb · Up to 8 MiB. Source only; no kernel, output or HTML rendering.", "Jupyter v4 · .ipynb · 上限 8 MiB。只读单元源码，不启动内核、不加载输出或渲染 HTML。")
    } else {
        tr!("SQLite · .db / .sqlite / .sqlite3 · Standalone files up to 64 MiB. No WAL or live queries.", "SQLite · .db / .sqlite / .sqlite3 · 独立文件上限 64 MiB。不读取 WAL 或执行实时查询。")
    }
}

#[derive(Default)]
struct Slot {
    item: Option<(PathBuf, Revision, Preview)>,
    pending: Option<Receiver<Result<Outcome>>>,
    error: Option<String>,
}

enum Preview {
    Book(Book),
    Database(Database),
}

enum Outcome {
    Picked(Option<PathBuf>),
    Opened(PathBuf, Revision, Preview),
}

impl Slot {
    fn start(&mut self, ui: &Ui, cx: &Desk, job: impl FnOnce() -> Result<Outcome> + Send + 'static) {
        let (tx, rx) = mpsc::sync_channel(1);
        self.pending = Some(rx);
        self.error = None;
        let ctx = ui.ctx().clone();
        cx.runtime.spawn_blocking(move || {
            if tx.send(job()).is_ok() { ctx.request_repaint(); }
        });
    }

    fn pick(&mut self, ui: &Ui, cx: &Desk, base: PathBuf, notebook: bool) {
        let roots = cx.roots.clone();
        self.start(ui, cx, move || {
            let mut dialog = rfd::FileDialog::new().set_title(title(notebook)).add_filter(title(notebook), extensions(notebook));
            if let Ok(checked) = roots.validate_project_location(&base) {
                dialog = dialog.set_directory(checked);
            }
            Ok(Outcome::Picked(dialog.pick_file()))
        });
    }

    fn load(&mut self, ui: &Ui, cx: &Desk, grants: &Grants, path: PathBuf, notebook: bool) {
        let roots = cx.roots.clone();
        let grants = grants.clone();
        self.item = None;
        self.start(ui, cx, move || {
            let file = grants.open(&roots, &path, notebook)?;
            let (preview, sha) = if notebook {
                let (book, sha) = Book::read(file)?;
                (Preview::Book(book), sha)
            } else {
                let snapshot = Snapshot::open(file)?;
                let sha = snapshot.revision();
                (Preview::Database(Database::new(snapshot)), sha)
            };
            Ok(Outcome::Opened(path, sha, preview))
        });
    }

    fn poll(&mut self, ui: &Ui, cx: &Desk, grants: &Grants, notebook: bool) {
        let Some(rx) = &self.pending else { return; };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(DeskError::Unavailable(tr!("Preview stopped. Choose the file again.", "预览已中断，请重新选择文件。").into())),
            Ok(result) => result,
        };
        self.pending = None;
        match result {
            Ok(Outcome::Picked(Some(path))) => self.load(ui, cx, grants, path, notebook),
            Ok(Outcome::Picked(None)) => (),
            Ok(Outcome::Opened(path, sha, preview)) => self.item = Some((path, sha, preview)),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut Desk, grants: &Grants, notebook: bool) {
        self.poll(ui, cx, grants, notebook);
        let busy = self.pending.is_some();
        let glyph = if notebook { icons::NOTEBOOK } else { icons::TABLE };
        if self.item.is_none() {
            let heading = if notebook { tr!("Preview a notebook", "预览笔记本") }
                else { tr!("Browse a database", "浏览数据库") };
            kit::workspace_start(ui, glyph, heading, caption(notebook), |ui| {
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if busy {
                    ui.horizontal(|ui| { ui.spinner(); ui.label(tr!("Opening…", "正在打开…")); });
                } else if let Some(base) = grants.first() {
                    if kit::primary(ui, icons::FOLDER_OPEN, tr!("Choose file", "选择文件")).clicked() {
                        self.pick(ui, cx, base.clone(), notebook);
                    }
                    ui.add_space(6.);
                    ui.separator();
                    kit::section(ui, tr!("Starting folder", "起始目录"));
                    ui.add(Label::new(base.display().to_string()).wrap().selectable(true));
                } else if kit::primary(ui, icons::FOLDER_PLUS, tr!("Link a project folder", "关联工程目录")).clicked() {
                    cx.emit(Intent::AttachProject);
                }
            });
            return;
        }
        let narrow = ui.available_width() < 560.;
        let mut reload = None;
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::icon(glyph).size(21.).color(ui.visuals().hyperlink_color));
            ui.label(kit::emphasis(title(notebook), 18.));
            if busy {
                ui.spinner();
                kit::muted(ui, tr!("Opening…", "正在打开…"));
                return;
            }
            if let Some(base) = grants.first() {
                let label = tr!("Choose file", "选择文件");
                let choose = if narrow { kit::tool(ui, icons::FOLDER_OPEN, label) }
                    else { kit::action(ui, icons::FOLDER_OPEN, label) };
                if choose.clicked() { self.pick(ui, cx, base.clone(), notebook); }
            }
            if let Some((path, sha, _)) = &self.item {
                if kit::tool(ui, icons::ARROW_CLOCKWISE, tr!("Reload from disk", "从磁盘重新读取")).clicked() {
                    reload = Some(path.clone());
                }
                let label = tr!("Open externally", "在外部工具中打开");
                let open = if narrow { kit::tool(ui, icons::ARROW_SQUARE_OUT, label) } else { kit::action(ui, icons::ARROW_SQUARE_OUT, label) };
                if open.clicked() { cx.emit(Intent::OpenStudyAsset(path.clone(), *sha)); }
                close = kit::tool(ui, icons::X, tr!("Close preview", "关闭预览")).clicked();
            }
        });
        if close { *self = Self::default(); }
        if let Some(path) = reload { self.load(ui, cx, grants, path, notebook); }
        ui.add_space(8.);
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some((path, _, preview)) = &mut self.item else { return; };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        ui.add(Label::new(kit::emphasis(name.as_ref(), 14.)).wrap()).on_hover_text(path.display().to_string());
        kit::muted(ui, if notebook { tr!("Read-only source · Outputs hidden · No kernel", "只读源码 · 不加载输出 · 不启动内核") }
            else { tr!("Read-only snapshot · Long values shortened · Reload to see changes", "只读快照 · 长内容缩略显示 · 重新读取可查看变更") });
        ui.add_space(8.);
        let mut query = None;
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            ui.push_id(path.as_path(), |ui| panes(ui, preview, &mut query));
        });
        if let Some(request) = query && let Some((path, sha, Preview::Database(mut db))) = self.item.take() {
            self.start(ui, cx, move || {
                db.load(request);
                Ok(Outcome::Opened(path, sha, Preview::Database(db)))
            });
        }
    }
}

fn panel(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    Frame::new().stroke(ui.visuals().widgets.noninteractive.bg_stroke).corner_radius(10).inner_margin(12).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        contents(ui);
    });
}

fn panes(ui: &mut Ui, preview: &mut Preview, query: &mut Option<Request>) {
    let size = ui.available_size();
    let wide = size.x >= 620.;
    let layout = if wide { Layout::left_to_right(Align::Min) } else { Layout::top_down(Align::Min) };
    ui.with_layout(layout, |ui| {
        ui.spacing_mut().item_spacing = vec2(12., 8.);
        let rail = if !wide {
            vec2(size.x, (size.y * 0.32).clamp(92., 170.))
        } else if matches!(preview, Preview::Book(_)) {
            vec2((size.x * 0.24).clamp(210., 230.), size.y)
        } else {
            vec2((size.x * 0.28).clamp(184., 280.), size.y)
        };
        ui.allocate_ui_with_layout(rail, Layout::top_down(Align::Min), |ui| {
            match preview {
                Preview::Book(book) => book.outline(ui),
                Preview::Database(db) => panel(ui, |ui| db.outline(ui, query)),
            }
        });
        ui.allocate_ui_with_layout(ui.available_size(), Layout::top_down(Align::Min), |ui| {
            match preview {
                Preview::Book(book) => book.detail(ui),
                Preview::Database(db) => panel(ui, |ui| db.detail(ui, query)),
            }
        });
    });
}

impl Data {
    fn bind(&mut self, key: String, locations: &Locations, checkouts: &[(RootId, PathBuf)]) {
        if self.binding.as_ref().is_none_or(|b| {
            b.key != key || &b.locations != locations || b.grants.checkouts != checkouts
        }) {
            // Dropping the receivers invalidates all old picker, file and page completions.
            *self = Self {
                binding: Some(Binding {
                    key,
                    locations: locations.clone(),
                    grants: Grants::new(locations, checkouts),
                }),
                ..Self::default()
            };
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, prefs: &Project, notebook: bool) {
        if !cx.has_project() {
            *self = Self::default();
            ui.label(tr!("Open a project first.", "请先打开课题。"));
            return;
        }
        self.bind(cx.key(), &prefs.locations, &cx.project_roots);
        let binding = self.binding.as_ref().unwrap();
        let slot = if notebook { &mut self.notebook } else { &mut self.database };
        ui.push_id(("project-data", &binding.key, notebook), |ui| {
            slot.show(ui, cx, &binding.grants, notebook);
        });
    }
}
