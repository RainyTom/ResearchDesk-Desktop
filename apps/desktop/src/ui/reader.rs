//! One visible native PDF tab. The panes share source anchors, not line breaks or transforms.
use crate::{
    desk::{Desk, Intent},
    flow::reader::*,
    ui::kit::{self, icons},
};
use egui::{Context, ScrollArea, TextEdit, Ui};
use rd_core::{
    tr, trf,
    Decision, DeskError, Effect, ProposalId, Rect10000, Result, Revision, RouteSnapshot, TaskId,
};
use rd_reader::{
    Annotation, Block, BlockKind, Extent, MarkStyle, PageLayout, ProofreadDraft, SelectionReview,
    TargetLanguage, parse_glossary,
};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

mod canvas;
mod chapters;
mod controls;
mod discussions;
mod inspect;
mod lifecycle;
#[cfg(test)]
mod lifecycle_tests;
use canvas::{Canvas, Tool};

/// Shell-facing reader surface. Native state never crosses a workspace or project change.
pub struct Panel {
    tx: mpsc::Sender<Message>,
    rx: mpsc::Receiver<Message>,
    bound: Option<(rd_core::WorkspaceId, rd_core::ProjectId)>,
    // Restoring a previous screen never rewinds the allocator for new opens.
    generation: u64,
    parked: BTreeMap<u64, Screen>,
    index: Option<(Job, Revision)>,
    queue: VecDeque<(Revision, PathBuf)>,
    request: Option<Open>,
    opening: Option<Job>,
    error: Option<String>,
    password: String,
    active: Option<Screen>,
}

impl Default for Panel {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(48);
        Self {
            tx,
            rx,
            bound: None,
            generation: 1,
            parked: BTreeMap::new(),
            index: None,
            queue: VecDeque::new(),
            request: None,
            opening: None,
            error: None,
            password: String::new(),
            active: None,
        }
    }
}

impl Panel {
    /// Resolve only the exact source of the live reader, not an arbitrary filesystem path.
    pub(crate) fn open_source_file(&self, path: &Path, sha: Revision) -> Option<&SourceFile> {
        let file = &self.active.as_ref()?.book.file;
        (file.path == path && file.doc.sha == sha).then_some(file)
    }
    /// Revision of the live reader document, if one is open.
    pub(crate) fn active_revision(&self) -> Option<Revision> {
        self.active.as_ref().map(|screen| screen.book.file.doc.sha)
    }

    /// Accepts a versioned open/jump, or an independent low-priority library index request.
    pub fn receive(&mut self, msg: Intent, cx: &mut Desk) {
        self.bind(cx);
        match msg {
            Intent::Changed => self.deactivate(cx),
            Intent::OpenPdf {
                path,
                sha,
                page,
                boxes,
            } => {
                self.open(cx, Open { path, expected: sha, page, boxes });
            }
            Intent::IndexPdf { sha, path } => {
                if !self.index.as_ref().is_some_and(|(_, s)| *s == sha)
                    && !self.queue.iter().any(|(s, _)| *s == sha)
                {
                    self.queue.push_back((sha, path));
                }
            }
            Intent::Save => {
                if let Some(screen) = &mut self.active {
                    screen.persist(cx);
                }
            }
            _ => {}
        }
    }

    /// Drains bounded worker messages even when another section is active.
    pub fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        self.bind(cx);
        self.check_routes(cx);
        if self.active.is_none()
            && self.opening.is_none()
            && self.error.is_none()
            && let Some(open) = &self.request
        {
            let job = Job::new(cx, ctx, self.tx.clone(), self.generation);
            let password = (!self.password.is_empty()).then(|| std::mem::take(&mut self.password));
            job.open(cx.store.clone(), open.clone(), password);
            self.opening = Some(job);
        }
        if self.index.is_none()
            && let Some((sha, path)) = self.queue.pop_front()
        {
            let job = Job::new(cx, ctx, self.tx.clone(), self.generation);
            job.index(sha, path);
            self.index = Some((job, sha));
        }
        while let Ok(msg) = self.rx.try_recv() {
            if msg.scope.workspace_id != cx.workspace_id || msg.scope.project_id != cx.project_id {
                continue;
            }
            let id = msg.scope.task_id;
            if self
                .index
                .as_ref()
                .is_some_and(|(j, _)| j.scope.task_id == id)
            {
                match msg.result {
                    Ok(Event::Indexed(sha, page, original, translation)) => {
                        cx.emit(Intent::IndexPage {
                            sha,
                            page,
                            original,
                            translation,
                        })
                    }
                    result => {
                        if let Err(e) = result {
                            cx.status(trf!("PDF indexing incomplete: {e}", "PDF 索引未完成：{e}"));
                        }
                        self.index = None;
                        if !self.queue.is_empty() {
                            ctx.request_repaint();
                        }
                    }
                }
                continue;
            }
            if let Some(screen) = self.parked.get_mut(&msg.generation) {
                if screen.busy.as_ref().is_some_and(|a| a.job.scope.task_id == id) {
                    screen.event(cx, id, msg.result);
                    if !screen.keep_background(cx) {
                        self.parked.remove(&msg.generation);
                    }
                }
                continue;
            }
            if self.opening.as_ref().is_some_and(|job| {
                job.generation == msg.generation && job.scope.task_id == id
            })
            {
                self.opening = None;
                match msg.result {
                    Ok(Event::Opened(book)) => {
                        if let Some(font) = typeface() {
                            ctx.add_font(egui::FontInsert::new(
                                "research-translation",
                                egui::FontData::from_static(font.bytes()),
                                vec![egui::InsertFontFamily {
                                    family: egui::FontFamily::Name("translation".into()),
                                    priority: egui::FontPriority::Highest,
                                }],
                            ));
                        }
                        let link = Link::new(&self.tx, ctx, self.generation);
                        let mut screen = Screen::new(*book, link, cx);
                        screen.sync_target(cx);
                        screen.load(cx, true);
                        self.active = Some(screen);
                        self.request = None;
                        // Apply the document font before the first translated sheet is painted.
                        ctx.request_repaint();
                        break;
                    }
                    Err(e) => {
                        self.error = Some(e.to_string());
                        cx.status(e.to_string());
                    }
                    _ => {}
                }
            } else if let Some(screen) = &mut self.active
                && screen.link.generation == msg.generation
            {
                screen.event(cx, id, msg.result);
            }
        }
        if let Some(screen) = &mut self.active
            && screen.save_at.is_some_and(|at| Instant::now() >= at)
        {
            screen.persist(cx);
        }
    }

    pub(crate) fn awaiting_decision(&self) -> bool {
        self.active.as_ref().is_some_and(|s| s.pending_translation.is_some()
            || s.busy.as_ref().is_some_and(|job| job.review.is_some()))
    }

    pub(crate) fn confirm(&mut self, ctx: &Context, cx: &mut Desk) {
        if let Some(screen) = &mut self.active {
            // The host only calls this after the settings overlay has closed.
            if !cx.queue.iter().any(|i| matches!(i, Intent::OpenTranslationModels))
                && let Some(force) = screen.pending_translation.take()
            {
                screen.update_route(cx, resolve(cx).ok().as_ref());
                if screen.route.is_some() { screen.translate_document(cx, force); }
            }
            screen.approval(ctx, cx);
        }
    }

    /// Displays either a complete dual-page reader or an actionable local open error.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if let Some(screen) = &mut self.active {
            screen.show(ui, cx);
            return;
        }
        ui.add_space(26.0);
        ui.vertical_centered(|ui| {
            if let Some(error) = &self.error {
                ui.label(kit::icon(icons::FILE_PDF).size(28.0));
                ui.strong(tr!("Could not open the PDF", "原件未打开"));
                ui.label(error);
                ui.add_space(8.0);
                ui.add(
                    TextEdit::singleline(&mut self.password)
                        .password(true)
                        .hint_text(tr!("PDF password for this session only", "加密文件密码，仅用于本次打开")),
                );
                if kit::primary(ui, icons::ARROW_CLOCKWISE, tr!("Retry", "重新打开")).clicked() {
                    self.error = None;
                    ui.ctx().request_repaint();
                }
                if kit::action(ui, icons::FOLDER_OPEN, tr!("Choose another PDF", "另选原件")).clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("PDF", &["pdf"])
                        .pick_file()
                {
                    let request = self.request.as_ref();
                    cx.emit(Intent::OpenPdf {
                        path,
                        sha: request.and_then(|r| r.expected),
                        page: request.and_then(|r| r.page),
                        boxes: request.map_or_else(Vec::new, |r| r.boxes.clone()),
                    });
                }
            } else if self.request.is_some() {
                ui.spinner();
                ui.label(tr!("Checking the PDF version and opening the file…", "正在校验 PDF 版本并打开原件…"));
                if self.opening.is_none() {
                    ui.ctx().request_repaint();
                }
            } else {
                ui.label(kit::icon(icons::FILE_PDF).size(28.0));
                kit::muted(ui, tr!("Open a PDF from the Library.", "从文献库打开 PDF"));
            }
        });
    }

    /// Native sidebar for the same page outline and bilingual search as the compact toolbar.
    pub fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if let Some(screen) = &mut self.active {
            if ui.available_height() < 240. {
                ScrollArea::vertical()
                    .id_salt("reader-sidebar")
                    .show(ui, |ui| screen.navigation(ui, cx));
            } else {
                screen.navigation(ui, cx);
            }
        } else {
            kit::muted(ui, tr!("No PDF open", "尚未打开原件"));
        }
    }

    /// Selection and notes remain accessible when the shell's inspector is explicitly expanded.
    pub fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if let Some(screen) = &mut self.active {
            screen.inspector(ui, cx);
        } else {
            kit::muted(ui, tr!("No passage selected", "尚未选择段落"));
        }
    }
}

struct Link {
    tx: mpsc::Sender<Message>,
    ctx: Context,
    generation: u64,
    writes: HashSet<TaskId>,
}
impl Link {
    fn new(tx: &mpsc::Sender<Message>, ctx: &Context, generation: u64) -> Self {
        Self { tx: tx.clone(), ctx: ctx.clone(), generation, writes: HashSet::new() }
    }

    fn job(&self, cx: &Desk) -> Job {
        Job::new(cx, &self.ctx, self.tx.clone(), self.generation)
    }

    // Independent saves can report errors without making obsolete task errors current.
    fn write_job(&mut self, cx: &Desk) -> Job {
        let job = self.job(cx);
        self.writes.insert(job.scope.task_id);
        job
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Drawer {
    Details,
    Glossary,
    Marks,
    Layout,
    Proofread,
    History,
    Scan,
}

#[derive(Clone, Copy, Default)]
struct Passages {
    total: usize,
    done: usize,
    flagged: usize,
}

impl Passages {
    fn record(&mut self, complete: bool) {
        if complete {
            self.done += 1;
        } else {
            self.flagged += 1;
        }
    }

    fn summary(self) -> String {
        let Self { done, total, flagged } = self;
        if flagged == 0 {
            trf!("{done}/{total} translated", "已译 {done}/{total} 段")
        } else {
            trf!("{done}/{total} translated · {flagged} need review", "已译 {done}/{total} 段 · 需核对 {flagged} 段")
        }
    }
}

struct Activity {
    job: Job,
    label: fn() -> &'static str,
    translation: Option<(Extent, TargetLanguage)>,
    prepared: Option<(u32, u32)>,
    // A translated-passage denominator exists only after the user consumes the review.
    progress: Option<Passages>,
    review: Option<(ProposalId, Box<Review>)>,
}

impl Activity {
    fn begin_approved(&mut self) -> Option<Box<Review>> {
        let (_, review) = self.review.take()?;
        self.prepared = None;
        if self.translation.is_some() {
            self.progress = Some(Passages { total: review.count(), ..Default::default() });
            self.label = || tr!("Translating", "正在翻译");
        } else if review.ocr_page().is_some() {
            self.label = || tr!("Recognizing text", "正在识别文字");
        }
        Some(review)
    }

    fn paused(&self) -> bool {
        self.job.pause.as_ref().is_some_and(|tx| *tx.borrow())
    }

    fn running_document(&self) -> bool {
        matches!(self.translation, Some((Extent::Document, _)))
            && self.progress.is_some()
            && !self.job.cancel.is_cancelled()
    }
}

struct Screen {
    link: Link,
    book: Book,
    title: String,
    tool: Tool,
    canvas: Option<Canvas>,
    page_job: Option<Job>,
    page_error: Option<String>,
    jump: Vec<Rect10000>,
    route: Option<RouteSnapshot>,
    busy: Option<Activity>,
    cancelled_translation: Option<TaskId>,
    pending_translation: Option<bool>,
    chapters: chapters::Chapters,
    links: discussions::Links,
    drawer: Option<Drawer>,
    terms: String,
    glossary_error: Option<String>,
    scan_exe: Option<PathBuf>,
    scan_error: Option<String>,
    note: String,
    prompt: String,
    correction: Option<ProofreadDraft>,
    manual_source: String,
    split_at: usize,
    query: String,
    hits: Vec<Hit>,
    searched: bool,
    search_job: Option<Job>,
    save_at: Option<Instant>,
    notice: String,
    page_input: u32,
    source_checked: SelectionReview,
}

impl Screen {
    fn new(book: Book, link: Link, cx: &Desk) -> Self {
        let title = title(cx, &book.file.path, Some(book.file.doc.sha));
        let terms = book.settings.glossary(book.session.language).to_owned();
        let page_input = book.session.view.page;
        Self {
            link,
            book,
            title,
            tool: Tool::Text,
            canvas: None,
            page_job: None,
            page_error: None,
            jump: vec![],
            route: resolve(cx).ok(),
            busy: None,
            cancelled_translation: None,
            pending_translation: None,
            chapters: Default::default(),
            links: Default::default(),
            drawer: None,
            terms,
            glossary_error: None,
            scan_exe: None,
            scan_error: None,
            note: String::new(),
            prompt: String::new(),
            correction: None,
            manual_source: String::new(),
            split_at: 1,
            query: String::new(),
            hits: vec![],
            searched: false,
            search_job: None,
            save_at: None,
            notice: String::new(),
            page_input,
            source_checked: SelectionReview::default(),
        }
    }

    fn dirty(&mut self) {
        let delay = Duration::from_millis(300);
        self.save_at = Some(Instant::now() + delay);
        self.link.ctx.request_repaint_after(delay);
    }

    fn persist(&mut self, cx: &mut Desk) {
        self.save_at = None;
        if let Err(e) = self.book.file.save_session(&self.book.session) {
            cx.status(e.to_string());
        }
    }

    fn update_route(&mut self, cx: &Desk, active: Option<&RouteSnapshot>) {
        if self.busy.is_none() { self.sync_target(cx); }
        if active != self.route.as_ref() {
            if self.busy.as_ref().is_some_and(|b| b.translation.is_some()) {
                self.stop(cx);
                self.notice = tr!("Settings changed. Previous approval was revoked. Completed translations are in history.", "配置已变更，旧授权已撤销。已完成译段可在历史中查看").into();
            }
            self.route = active.cloned();
            self.reset_search();
        }
    }

    fn reset_search(&mut self) {
        self.hits.clear();
        self.searched = false;
        if let Some(job) = self.search_job.take() {
            job.cancel.cancel();
        }
    }

    fn load(&mut self, cx: &Desk, forward: bool) {
        if let Some(job) = self.page_job.take() {
            job.cancel.cancel();
        }
        self.canvas = None;
        self.page_error = None;
        let job = self.link.job(cx);
        let n = self.book.session.view.page;
        self.page_input = n;
        let prefetch = if forward && n < self.book.file.doc.pages {
            n + 1
        } else {
            n.saturating_sub(1)
        };
        job.render(self.book.file.clone(), n, prefetch);
        self.page_job = Some(job);
    }

    fn goto(&mut self, cx: &Desk, n: u32, boxes: Vec<Rect10000>) {
        let previous = self.book.session.view.page;
        let page = n.clamp(1, self.book.file.doc.pages);
        self.book.session.view.goto(page, self.book.file.doc.pages);
        if previous != page {
            self.links.leave_page();
            let view = &mut self.book.session.translation_view;
            *view = rd_reader::Viewport { zoom: view.zoom, ..Default::default() };
        }
        self.book.session.selection = None;
        self.source_checked.selection_changed(None);
        if matches!(self.drawer, Some(Drawer::Proofread | Drawer::Layout)) {
            self.drawer = None;
        }
        self.note.clear();
        self.prompt.clear();
        self.jump = boxes;
        if let Some(b) = self.jump.first() {
            self.book.session.view.reveal(b.0);
        }
        if page != previous || (self.canvas.is_none() && self.page_job.is_none()) {
            self.load(cx, page >= previous);
        } else if let Some(canvas) = &self.canvas {
            self.book.session.selection = canvas.layout.at_boxes(std::mem::take(&mut self.jump));
        }
        self.dirty();
    }

    fn turn(&mut self, cx: &Desk, direction: i32) {
        let page = self.book.session.view.page.saturating_add_signed(direction);
        if (1..=self.book.file.doc.pages).contains(&page) {
            self.goto(cx, page, vec![]);
            if direction < 0 {
                self.book.session.view.y_fraction = 1.0;
                if self.book.session.mode != Mode::Original {
                    self.book.session.translation_view.page = u32::MAX;
                    self.book.session.translation_view.y_fraction = 1.0;
                }
            }
        }
    }

    fn stop(&mut self, cx: &Desk) {
        if let Some(activity) = self.busy.take() {
            let task = activity.job.scope.task_id;
            if activity.progress.is_some() {
                self.cancelled_translation = Some(task);
            }
            activity.job.cancel.cancel();
            cx.gate.cancel(task);
        }
    }

    fn interrupted(&mut self, cx: &Desk, error: DeskError) {
        let Some(activity) = &self.busy else { return };
        let cancelled = matches!(error, DeskError::Cancelled);
        self.notice = if activity.translation.is_none() {
            if cancelled { tr!("Cancelled.", "已取消。").into() } else { error.to_string() }
        } else {
            let reason = if cancelled {
                tr!("Translation cancelled", "翻译已取消").to_owned()
            } else {
                trf!("Translation failed: {error}", "翻译失败：{error}")
            };
            if let Some(progress) = activity.progress {
                trf!("{reason} · {}. Choose Translate to resume unfinished passages.",
                    "{reason} · {}。可用“翻译”续译未完成的段落。", progress.summary())
            } else {
                reason
            }
        };
        self.stop(cx);
    }

    fn start(&mut self, cx: &Desk, label: fn() -> &'static str, translation: Option<Extent>) -> Job {
        self.stop(cx);
        let mut job = self.link.job(cx);
        if translation == Some(Extent::Document) {
            job.pause = Some(tokio::sync::watch::Sender::new(false));
        }
        self.notice.clear();
        self.busy = Some(Activity {
            job: job.clone(),
            label,
            translation: translation.map(|extent| (extent, self.book.cache.language())),
            prepared: None,
            progress: None,
            review: None,
        });
        job
    }

    fn index_page(&self, cx: &mut Desk) {
        if let Some(c) = &self.canvas {
            let (original, translation) = self.book.page_index(&c.layout, self.route.as_ref());
            cx.emit(Intent::IndexPage {
                sha: c.layout.sha,
                page: c.layout.page,
                original,
                translation,
            });
        }
    }

    fn event(&mut self, cx: &mut Desk, id: TaskId, result: Result<Event>) {
        let is_page = self
            .page_job
            .as_ref()
            .is_some_and(|j| j.scope.task_id == id);
        let is_search = self
            .search_job
            .as_ref()
            .is_some_and(|j| j.scope.task_id == id);
        let current = self
            .busy
            .as_ref()
            .is_some_and(|a| a.job.scope.task_id == id);
        let write = self.link.writes.remove(&id);
        let event = match result {
            Ok(event) => event,
            Err(e) => {
                if current {
                    self.interrupted(cx, e);
                } else if is_page {
                    self.page_error = Some(e.to_string());
                    self.page_job = None;
                } else if is_search || write {
                    if is_search {
                        self.search_job = None;
                    }
                    self.notice = e.to_string();
                }
                return;
            }
        };
        match event {
            Event::Page(raster, layout)
                if is_page && layout.page == self.book.session.view.page =>
            {
                self.page_job = None;
                let mut canvas = Canvas::new(raster, layout);
                if let Some(edited) = self.book.edits.get(&canvas.layout.page) {
                    canvas.layout = Arc::clone(edited);
                }
                if !self.jump.is_empty() {
                    self.book.session.selection = canvas.layout.at_boxes(std::mem::take(&mut self.jump));
                }
                if canvas.layout.blocks.is_empty() {
                    self.tool = Tool::Region;
                }
                self.canvas = Some(canvas);
                self.index_page(cx);
            }
            Event::Detail(tile, result) => {
                if let Some(c) = &mut self.canvas {
                    c.accept_tile(tile, result.ok());
                }
            }
            Event::Found(hits) if is_search => {
                self.search_job = None;
                self.hits = hits;
                self.searched = true;
            }
            Event::Review(review) if current && self.busy.as_ref().is_some_and(|a| {
                a.progress.is_none() && a.review.is_none()
            }) => {
                if !review.valid(cx, &self.book.terms, self.book.cache.language()) {
                    self.stop(cx);
                    self.notice = tr!("Settings changed. Choose Translate again.", "设置已变更，请重新点击翻译。").into();
                    return;
                }
                if let Some(a) = &mut self.busy {
                    if a.translation.is_some() && controls::managed_disclosure(&review.effect).is_some() {
                        let Some(engine) = cx.engine.clone() else { self.interrupted(cx, DeskError::Cancelled); return };
                        a.prepared = None;
                        a.progress = Some(Passages { total: review.count(), ..Default::default() });
                        a.label = || tr!("Loading local model…", "正在加载本地模型…");
                        self.book.session.mode = Mode::Duet;
                        a.job.execute_local(*review, engine, cx.gate.clone());
                        return;
                    }
                    let proposal = cx.gate.stage(a.job.scope.clone(), review.effect.clone());
                    a.prepared = None;
                    a.review = Some((proposal, review));
                }
            }
            Event::AlreadyTranslated if current && self.busy.as_ref().is_some_and(|a| a.progress.is_none()) => {
                self.busy = None;
                self.book.session.mode = Mode::Duet;
                self.notice = tr!("Showing saved translations. No new requests.", "已显示缓存译文，未发起新请求。").into();
            }
            Event::ModelReady if current => {
                if let Some(a) = &mut self.busy { a.label = || tr!("Translating", "正在翻译"); }
            }
            Event::Prepared(done, total) if current => {
                if let Some(a) = &mut self.busy && a.progress.is_none() && a.review.is_none() {
                    a.prepared = Some((done, total));
                }
            }
            Event::Translated(mut record) => {
                let page = record.page;
                let manual = record.manual_version > 0;
                if self.book.cache.versions(record.key.block).any(|r| r.id == record.id) {
                    return;
                }
                if manual {
                    if !write {
                        return;
                    }
                } else {
                    // The authenticated loopback port changes on every on-demand load.
                    if record.key.route.kind == rd_core::ProviderKind::ManagedGguf
                        && self.route.as_ref().is_some_and(|route| route.base_url.is_empty())
                    {
                        record.key.route.base_url.clear();
                    }
                    if Some(&record.key.route) != self.route.as_ref()
                        || record.key.target_language != self.book.cache.language().prompt()
                    {
                        return;
                    }
                    if current && let Some(p) = self.busy.as_mut().and_then(|a| a.progress.as_mut()) {
                        p.record(record.complete());
                    } else if self.cancelled_translation != Some(id) {
                        return;
                    }
                    // A commit queued before cancellation is durable, not progress on a new job.
                }
                Arc::make_mut(&mut self.book.cache).insert(record);
                if manual {
                    self.notice = tr!("Translation revision saved.", "已保存人工校译版本").into();
                }
                if manual && page == self.book.session.view.page {
                    self.index_page(cx);
                }
            }
            Event::Indexed(sha, page, original, translation) if current && sha == self.book.file.doc.sha => {
                cx.emit(Intent::IndexPage {
                    sha,
                    page,
                    original,
                    translation,
                })
            }
            Event::Edited(layout) if current => {
                self.busy = None;
                self.book.edits.insert(layout.page, layout.clone());
                if let Some(c) = &mut self.canvas
                    && c.layout.page == layout.page
                {
                    self.source_checked.selection_changed(None);
                    self.book.session.selection = if layout
                        .blocks
                        .first()
                        .is_some_and(|b| b.kind == BlockKind::Manual)
                    {
                        Some(layout.paragraph(&layout.blocks[0]))
                    } else {
                        None
                    };
                    c.layout = layout;
                    self.tool = Tool::Text;
                    self.index_page(cx);
                    self.dirty();
                }
                self.reset_search();
                self.notice = tr!("Page regions updated. Check OCR and manually entered text against the PDF.", "已更新本页文字区域；OCR 和手录内容须与原件核对").into();
            }
            Event::Annotated(mark) if write => {
                if let Some(prior) = self.book.marks.iter_mut().find(|a| a.id == mark.id) {
                    *prior = mark;
                } else {
                    self.book.marks.push(mark);
                }
                self.notice = tr!("Annotation saved.", "已保存批注").into();
            }
            Event::Evidence(_, delivery) if write && !cx.has_project() && !matches!(&delivery, Delivery::Ask(_)) => {
                self.notice = tr!("Select a project before saving evidence.", "请先选择研究课题，再保存研究证据").into();
            }
            Event::Evidence(evidence, delivery) if write => match delivery {
                Delivery::Remember => {
                    cx.remember(evidence);
                    self.notice = tr!("PDF version pinned and evidence saved to the project.", "已固定原件并存入课题证据").into();
                }
                Delivery::Ask(query) => cx.emit(Intent::Ask {
                    query,
                    sources: vec![evidence],
                }),
                Delivery::Insert => {
                    cx.remember(evidence.clone());
                    cx.emit(Intent::InsertEvidence(evidence));
                }
            },
            Event::Done(message) if current => {
                let activity = self.busy.take().expect("current activity");
                self.notice = if activity.progress.is_some_and(|p| p.flagged != 0) {
                    trf!("{message}. Select an orange passage to review it, or choose Translate to retry.",
                        "{message}。点击橙色下划线段落核对，或用“翻译”重试。")
                } else {
                    message
                };
                if activity.translation.is_none() {
                    self.index_page(cx);
                }
            }
            _ => {}
        }
    }
}
