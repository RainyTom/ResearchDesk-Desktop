//! Reader use cases. Native calls and full-text work run off the paint thread.
use crate::{desk::Desk, flow::models::Engine};
use rd_core::*;
use rd_reader::*;
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{runtime::Handle, sync::mpsc};
use tokio_util::sync::CancellationToken;

mod actions;
#[cfg(test)]
mod export_tests;
pub(crate) use actions::*;

pub(crate) fn typeface() -> Option<&'static reflow::Typeface> {
    reflow::Typeface::loaded()
}

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Original,
    Translation,
    Duet,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Session {
    pub view: Viewport,
    #[serde(default)]
    pub translation_view: Viewport,
    // Reopen at the last source position, never in an old proof or split view.
    #[serde(skip)]
    pub mode: Mode,
    #[serde(default)]
    pub language: TargetLanguage,
    pub selection: Option<Anchor>,
}

/// Reading-mode typography for the translation pane (Settings are stored
/// per workspace+project reader preferences).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ReadingFont {
    #[default]
    Follow,
    Serif,
    Sans,
    Kai,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ReadingPaper {
    White,
    #[default]
    Cream,
    Gray,
}

fn default_scale() -> f32 {
    1.
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct ReadingPrefs {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default)]
    pub font: ReadingFont,
    #[serde(default = "default_scale")]
    pub line_spacing: f32,
    #[serde(default)]
    pub paper: ReadingPaper,
}

impl Default for ReadingPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            scale: 1.,
            font: ReadingFont::Follow,
            line_spacing: 1.,
            paper: ReadingPaper::default(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Settings {
    glossary: String,
    #[serde(default)]
    other_glossaries: BTreeMap<String, String>,
    pub tesseract: Option<PathBuf>,
    #[serde(default)]
    pub reading: ReadingPrefs,
}

impl Settings {
    pub fn glossary(&self, language: TargetLanguage) -> &str {
        if language == TargetLanguage::SimplifiedChinese {
            &self.glossary
        } else {
            self.other_glossaries
                .get(language.tag())
                .map_or("", String::as_str)
        }
    }

    pub fn set_glossary(&mut self, language: TargetLanguage, text: &str) {
        if language == TargetLanguage::SimplifiedChinese {
            text.clone_into(&mut self.glossary);
        } else if text.is_empty() {
            self.other_glossaries.remove(language.tag());
        } else {
            self.other_glossaries
                .insert(language.tag().into(), text.into());
        }
    }
}

#[derive(Clone)]
pub(crate) struct Open {
    pub path: PathBuf,
    pub expected: Option<Revision>,
    pub page: Option<u32>,
    pub boxes: Vec<Rect10000>,
}

#[derive(Clone)]
pub(crate) struct SourceFile {
    pub worker: PdfWorker,
    pub doc: DocumentInfo,
    pub path: PathBuf,
    translation_commits: Arc<std::sync::Mutex<Option<(BlockId, TaskId)>>>,
    store: Store,
    private: String,
    workspace: String,
    preferences: String,
    workspace_id: WorkspaceId,
    pub project: ProjectId,
}

pub(crate) struct Book {
    pub file: SourceFile,
    pub session: Session,
    pub settings: Settings,
    pub terms: Glossary,
    pub cache: Arc<TranslationCache>,
    pub marks: Vec<Annotation>,
    pub edits: BTreeMap<u32, Arc<PageLayout>>,
}

impl SourceFile {
    /// Match only the exact PDF version that this reader opened in the requested scope.
    pub(crate) fn authorizes(&self, scope: &Scope, path: &Path, sha: Revision) -> bool {
        self.workspace_id == scope.workspace_id
            && self.project == scope.project_id
            && self.path == path
            && self.doc.sha == sha
    }

    fn verify(&self) -> Result<()> {
        if Revision::reader(rd_platform::open_local_file(&self.path)?)? != self.doc.sha {
            return Err(DeskError::Conflict(
                tr!(
                    "The PDF changed. Reopen it and check the version.",
                    "原件已变化，请重新打开并核对要使用的版本"
                )
                .into(),
            ));
        }
        Ok(())
    }

    fn pin(&self) -> Result<()> {
        let dest = self.store.object_path(self.doc.sha);
        if dest.is_file() && Revision::file(&dest)? == self.doc.sha {
            return Ok(());
        }
        self.verify()?;
        if self.store.put_object(&self.path)? != self.doc.sha {
            return Err(DeskError::Conflict(
                tr!(
                    "The PDF changed while saving evidence. No citation was created.",
                    "固定证据时 PDF 已换版，未建立引证"
                )
                .into(),
            ));
        }
        Ok(())
    }

    pub fn save_session(&self, state: &Session) -> Result<()> {
        self.store
            .put(Table::Session, &self.private, "position", state)
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.store
            .put(Table::Session, &self.preferences, "settings", settings)
    }

    fn save_translation(&self, record: &Translation) -> Result<()> {
        self.store.put(
            Table::Translation,
            &self.private,
            &record.id.to_string(),
            record,
        )
    }

    fn save_layout(&self, layout: &PageLayout) -> Result<()> {
        self.store.put(
            Table::Session,
            &format!("{}/layout", self.private),
            &layout.page.to_string(),
            layout,
        )
    }
}

#[derive(Clone)]
pub(crate) struct PageSet {
    pub file: SourceFile,
    pub edits: BTreeMap<u32, Arc<PageLayout>>,
    pub terms: Glossary,
    pub cache: Arc<TranslationCache>,
    pub route: Option<RouteSnapshot>,
}

impl PageSet {
    fn layout(&self, n: u32) -> Result<Arc<PageLayout>> {
        if let Some(page) = self.edits.get(&n) {
            return Ok(page.clone());
        }
        self.file.worker.layout(self.file.doc.sha, n)
    }

    fn translated(&self, block: &Block) -> Option<&Translation> {
        self.cache
            .current(block, self.route.as_ref()?, &self.terms)
            .filter(|r| r.complete())
    }

    fn search(&self, q: &str, job: &Job) -> Result<Vec<Hit>> {
        let q = q.to_lowercase();
        let mut hits = Vec::new();
        for n in 1..=self.file.doc.pages {
            job.live()?;
            let page = self.layout(n)?;
            for b in &page.blocks {
                for (mirror, text) in [
                    (false, Some(b.text.as_str())),
                    (true, self.translated(b).map(|r| r.text.as_str())),
                ] {
                    let Some(text) = text else {
                        continue;
                    };
                    if text.to_lowercase().contains(&q) {
                        hits.push(Hit {
                            page: n,
                            boxes: b.boxes(),
                            text: text.chars().take(100).collect(),
                            mirror,
                        });
                    }
                }
            }
        }
        Ok(hits)
    }
}

impl Book {
    pub fn pages(&self, route: Option<RouteSnapshot>) -> PageSet {
        PageSet {
            file: self.file.clone(),
            edits: self.edits.clone(),
            terms: self.terms.clone(),
            cache: self.cache.clone(),
            route,
        }
    }

    pub fn page_index(
        &self,
        page: &PageLayout,
        route: Option<&RouteSnapshot>,
    ) -> (String, Option<String>) {
        private_page_index(page, route, &self.cache, &self.terms)
    }
}

// Only Job::index sends (native PDFium text, None), including for image-only pages.
// A layout is editable: never promote its text to an original, even after a split or merge.
fn private_page_index(
    page: &PageLayout,
    route: Option<&RouteSnapshot>,
    cache: &TranslationCache,
    terms: &Glossary,
) -> (String, Option<String>) {
    let mut lines = Vec::new();
    for block in &page.blocks {
        // Manual and OCR lines retain their word/region boxes but have no PDF glyphs.
        if block.lines.iter().any(|line| line.glyphs.is_empty()) {
            lines.push(block.text.as_str());
        }
        if let Some(route) = route
            && block.translatable()
            && let Some(r) = cache.current(block, route, terms).filter(|r| r.complete())
        {
            lines.push(r.text.as_str());
        }
    }
    (String::new(), Some(lines.join("\n")))
}

pub(crate) struct Hit {
    pub page: u32,
    pub boxes: Vec<Rect10000>,
    pub text: String,
    pub mirror: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) struct Tile {
    pub page: u32,
    pub width: u32,
    pub x: u32,
    pub y: u32,
}

pub(crate) const TILE_SIZE: u32 = 1024;
pub(crate) const BASE_WIDTH: u32 = 1440;

pub(crate) struct Raster {
    pub tile: Tile,
    pub texture: egui::TextureHandle,
    pub full: [u32; 2],
    pub size: [u32; 2],
}

impl Raster {
    fn upload(ctx: &egui::Context, frame: &PageFrame) -> Self {
        let size = [frame.width, frame.height];
        let pixels =
            egui::ColorImage::from_rgba_unmultiplied(size.map(|v| v as usize), &frame.rgba);
        let texture = ctx.load_texture("reader/pdf", pixels, egui::TextureOptions::LINEAR);
        Self {
            tile: Tile {
                page: frame.page,
                width: frame.full_width,
                x: frame.left,
                y: frame.top,
            },
            texture,
            full: [frame.full_width, frame.full_height],
            size,
        }
    }
}

pub(crate) enum Delivery {
    Remember,
    Ask(String),
    Insert,
}

pub(crate) enum Event {
    Opened(Box<Book>),
    Page(Raster, Arc<PageLayout>),
    Detail(Tile, Result<Raster>),
    Indexed(Revision, u32, String, Option<String>),
    IndexDone,
    Found(Vec<Hit>),
    Review(Box<Review>),
    Prepared(u32, u32),
    ModelReady,
    AlreadyTranslated,
    Translated(Translation),
    Edited(Arc<PageLayout>),
    Annotated(Annotation),
    Evidence(Evidence, Delivery),
    Done(String),
}

pub(crate) struct Message {
    pub scope: Scope,
    pub generation: u64,
    pub result: Result<Event>,
}

/// Each background message carries the frozen scope and generation, including non-visible jobs.
#[derive(Clone)]
pub(crate) struct Job {
    pub scope: Scope,
    pub generation: u64,
    pub cancel: CancellationToken,
    pub promote: Arc<std::sync::Mutex<Option<BlockId>>>,
    pub pause: Option<tokio::sync::watch::Sender<bool>>,
    ctx: egui::Context,
    sender: mpsc::Sender<Message>,
    runtime: Handle,
}

impl Job {
    pub fn new(
        cx: &Desk,
        ctx: &egui::Context,
        sender: mpsc::Sender<Message>,
        generation: u64,
    ) -> Self {
        Self {
            scope: cx.scope(),
            generation,
            cancel: CancellationToken::new(),
            promote: Default::default(),
            pause: None,
            ctx: ctx.clone(),
            sender,
            runtime: cx.runtime.clone(),
        }
    }

    fn live(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(DeskError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn message(&self, result: Result<Event>) -> Message {
        Message {
            scope: self.scope.clone(),
            generation: self.generation,
            result,
        }
    }

    fn publish(&self, event: Event) -> Result<()> {
        self.live()?;
        self.sender
            .blocking_send(self.message(Ok(event)))
            .map_err(|_| DeskError::Cancelled)?;
        self.ctx.request_repaint();
        Ok(())
    }

    async fn send(&self, result: Result<Event>) {
        if self.sender.send(self.message(result)).await.is_ok() {
            self.ctx.request_repaint();
        }
    }

    fn blocking(&self, f: impl FnOnce(&Job) -> Result<Event> + Send + 'static) {
        let job = self.clone();
        self.runtime.spawn_blocking(move || {
            let result = job.live().and_then(|_| f(&job));
            if job.sender.blocking_send(job.message(result)).is_ok() {
                job.ctx.request_repaint();
            }
        });
    }

    pub fn open(&self, store: Store, open: Open, password: Option<String>) {
        self.blocking(move |job| {
            let worker = PdfWorker::new()?;
            let doc = worker.open(&open.path, open.expected, password.as_deref())?;
            drop(password);
            // Missing optional Windows fonts must not make the original PDF unreadable.
            let _ = reflow::Typeface::load();
            job.live()?;
            if open.page.is_some_and(|n| !(1..=doc.pages).contains(&n)) {
                return Err(DeskError::Invalid(
                    tr!(
                        "The source page is outside this PDF.",
                        "出处页码超出原件范围"
                    )
                    .into(),
                ));
            }
            let project = job.scope.project_id;
            let workspace_id = job.scope.workspace_id;
            let preferences = format!("{workspace_id}/{project}/reader");
            let private = format!("{preferences}/{}", doc.sha);
            let workspace = format!("{workspace_id}/reader/{}", doc.sha);
            let settings: Settings = store
                .get(Table::Session, &preferences, "settings")?
                .unwrap_or_default();
            let stored_session: Option<Session> =
                store.get(Table::Session, &private, "position")?;
            let mut session = stored_session.clone().unwrap_or_default();
            if stored_session.is_none()
                && let Some(mode) = crate::flow::memory::effective_preferences(&store)
                    .and_then(|prefs| prefs.reader_mode_value())
            {
                session.mode = mode;
            }
            let terms = parse_glossary(settings.glossary(session.language))?;
            let marks = store
                .list::<Annotation>(Table::Annotation, &workspace)?
                .into_iter()
                .filter(|m| {
                    m.visible_to(project, doc.sha)
                        && (m.owner == project || (!m.owner.0.is_nil() && !project.0.is_nil()))
                })
                .collect();
            let mut cache =
                TranslationCache::from(store.list::<Translation>(Table::Translation, &private)?);
            cache.set_language(session.language);
            let cache = Arc::new(cache);
            let edits: BTreeMap<_, _> = store
                .list::<PageLayout>(Table::Session, &format!("{private}/layout"))?
                .into_iter()
                .filter(|p| p.sha == doc.sha && (1..=doc.pages).contains(&p.page))
                .map(|l| (l.page, Arc::new(l)))
                .collect();
            let fallback = (!(1..=doc.pages).contains(&session.view.page)).then_some(1);
            if let Some(page) = open.page.or(fallback) {
                session.view.goto(page, doc.pages);
                session.translation_view = Viewport {
                    zoom: session.translation_view.zoom,
                    ..Default::default()
                };
                session.selection = None;
                if let Some(first) = open.boxes.first() {
                    session.view.reveal(first.0);
                    let layout = match edits.get(&page) {
                        Some(layout) => layout.clone(),
                        None => worker.layout(doc.sha, page)?,
                    };
                    session.selection = layout.at_boxes(open.boxes);
                }
            }
            session.selection = session
                .selection
                .filter(|a| a.sha == doc.sha && a.page == session.view.page);
            let file = SourceFile {
                worker,
                doc,
                path: open.path,
                translation_commits: Default::default(),
                store,
                private,
                workspace,
                preferences,
                workspace_id,
                project,
            };
            Ok(Event::Opened(Box::new(Book {
                file,
                session,
                settings,
                terms,
                cache,
                marks,
                edits,
            })))
        });
    }

    pub fn render(&self, file: SourceFile, page: u32, prefetch: u32) {
        let job = self.clone();
        self.runtime.spawn_blocking(move || {
            let result = job
                .live()
                .and_then(|_| file.worker.render_page(file.doc.sha, page, BASE_WIDTH))
                .and_then(|frame| {
                    job.live()?;
                    Ok(Event::Page(Raster::upload(&job.ctx, &frame), frame.layout))
                });
            let ok = result.is_ok();
            if job.sender.blocking_send(job.message(result)).is_err() {
                return;
            }
            job.ctx.request_repaint();
            if ok && !job.cancel.is_cancelled() && (1..=file.doc.pages).contains(&prefetch) {
                let _ = file.worker.render_page(file.doc.sha, prefetch, BASE_WIDTH);
            }
        });
    }

    pub fn tile(&self, file: SourceFile, tile: Tile) {
        self.blocking(move |job| {
            let frame = file.worker.render_tile(
                file.doc.sha,
                tile.page,
                tile.width,
                [tile.x, tile.y, TILE_SIZE, TILE_SIZE],
            );
            Ok(Event::Detail(
                tile,
                frame.map(|f| Raster::upload(&job.ctx, &f)),
            ))
        });
    }

    pub fn index(&self, sha: Revision, path: PathBuf) {
        self.blocking(move |job| {
            let worker = PdfWorker::new()?;
            let doc = worker.open(&path, Some(sha), None)?;
            for n in 1..=doc.pages {
                job.live()?;
                let text = worker.text(sha, n)?;
                job.publish(Event::Indexed(sha, n, text, None))?;
            }
            Ok(Event::IndexDone)
        });
    }

    pub fn search(&self, pages: PageSet, query: String) {
        self.blocking(move |job| pages.search(query.trim(), job).map(Event::Found));
    }

    pub fn annotate(&self, file: SourceFile, mark: Annotation) {
        self.blocking(move |_| {
            if mark.owner != file.project || mark.anchor.sha != file.doc.sha {
                return Err(DeskError::Denied(
                    tr!(
                        "You can only edit your own annotations in this project.",
                        "只能修改此课题的本人批注"
                    )
                    .into(),
                ));
            }
            file.pin()?;
            file.store.put(
                Table::Annotation,
                &file.workspace,
                &mark.id.to_string(),
                &mark,
            )?;
            Ok(Event::Annotated(mark))
        });
    }

    pub fn evidence(&self, file: SourceFile, evidence: Evidence, delivery: Delivery) {
        self.blocking(move |_| {
            file.pin()?;
            Ok(Event::Evidence(evidence, delivery))
        });
    }

    pub fn edit_layout(&self, file: SourceFile, page: PageLayout) {
        self.blocking(move |_| {
            file.save_layout(&page)?;
            Ok(Event::Edited(Arc::new(page)))
        });
    }

    pub fn correct(&self, file: SourceFile, record: Translation) {
        self.blocking(move |_| {
            file.save_translation(&record)?;
            Ok(Event::Translated(record))
        });
    }
}

pub(crate) fn resolve(cx: &Desk) -> Result<RouteSnapshot> {
    cx.engine
        .as_ref()
        .ok_or_else(|| DeskError::Missing(tr!("Translation settings are unavailable. Open PDF translation settings.", "翻译配置未载入，请打开 PDF 翻译模型设置").into()))?
        .translation_profile()
        .map_err(|error| match error {
            DeskError::Missing(_) => {
                DeskError::Missing(tr!("Choose an available PDF translation model or add existing weights in translation settings.", "请选择可用的 PDF 翻译模型，或从翻译入口添加已有权重").into())
            }
            other => other,
        })
}

pub(crate) fn title(cx: &Desk, path: &Path, sha: Option<Revision>) -> String {
    cx.papers
        .iter()
        .find(|p| (sha.is_some() && p.sha == sha) || p.pdf.as_deref() == Some(path))
        .map(|p| p.title.clone())
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
}
