use pdfium_render::prelude::*;
use rd_core::{DeskError, Rect10000, Result, Revision};
use std::{
    collections::{HashMap, VecDeque},
    io::Read,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
};

use crate::{BlockKind, Glyph, PageLayout};

const CACHE_BYTES: usize = 192 * 1024 * 1024;
const MAX_DIMENSION: u32 = 100_000;

type Work = Box<dyn for<'a> FnOnce(&mut Worker<'a>) + Send>;
static SENDER: Mutex<Option<mpsc::Sender<Work>>> = Mutex::new(None);

/// Synchronous handle to the process's single PDFium owner. Call from a blocking task, not paint.
#[derive(Clone)]
pub struct PdfWorker {
    tx: mpsc::Sender<Work>,
}

/// Cloning shares the native document. Dropping the last handle releases the open PDF and password.
#[derive(Clone)]
pub struct DocumentInfo {
    pub sha: Revision,
    pub pages: u32,
    pub outline: Arc<[(String, u32)]>,
    _lease: Arc<Lease>,
}

struct Lease {
    sha: Revision,
    tx: mpsc::Sender<Work>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let sha = self.sha;
        let _ = self.tx.send(Box::new(move |worker| worker.close(sha)));
    }
}

/// Immutable straight RGBA8 frame. All geometry is in physical pixels, page numbers start at one.
#[derive(Clone)]
pub struct PageFrame {
    pub sha: Revision,
    pub page: u32,
    pub width: u32,
    pub height: u32,
    pub full_width: u32,
    pub full_height: u32,
    pub left: u32,
    pub top: u32,
    pub rgba: Arc<[u8]>,
    pub layout: Arc<PageLayout>,
}

fn stopped() -> DeskError {
    DeskError::Unavailable(rd_core::tr!("The PDF engine stopped. Restart ResearchDesk.", "PDF 引擎已停止，请重新启动工作台").into())
}
fn bad_page() -> DeskError {
    DeskError::Invalid(rd_core::tr!("Could not read this page. Check the page number and PDF integrity.", "无法读取这一页，请检查页码和 PDF 是否损坏").into())
}

impl PdfWorker {
    /// Binds only the verified application runtime. No current-directory or system-library fallback.
    pub fn new() -> Result<Self> {
        let mut slot = SENDER.lock().map_err(|_| stopped())?;
        if let Some(tx) = slot.as_ref() {
            return Ok(Self { tx: tx.clone() });
        }
        let (tx, rx) = mpsc::channel::<Work>();
        let (ready, startup) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("researchdesk-pdfium".into())
            .spawn(move || {
                let binding = rd_platform::verified_pdfium().and_then(|path| {
                    Pdfium::bind_to_library(path).map_err(|_| {
                        DeskError::Unavailable(rd_core::tr!("Could not load PDFium. Check the bundled runtime.", "无法载入 PDFium，请检查随包运行时").into())
                    })
                });
                let pdfium = match binding {
                    Ok(binding) => Pdfium::new(binding),
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let mut state = Worker {
                    pdfium: &pdfium,
                    docs: HashMap::new(),
                    cache: VecDeque::new(),
                    bytes: 0,
                    layouts: VecDeque::new(),
                };
                if ready.send(Ok(())).is_err() {
                    return;
                }
                for task in rx {
                    task(&mut state);
                }
            })?;
        startup.recv().map_err(|_| stopped())??;
        *slot = Some(tx.clone());
        Ok(Self { tx })
    }

    fn call<T: Send + 'static>(
        &self,
        job: impl for<'a> FnOnce(&mut Worker<'a>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx
            .send(Box::new(move |w| {
                let _ = tx.send(job(w));
            }))
            .map_err(|_| stopped())?;
        rx.recv().map_err(|_| stopped())?
    }

    /// Opens an immutable snapshot of a selected local file. A stale expected hash prevents access.
    pub fn open(
        &self,
        path: &Path,
        expected: Option<Revision>,
        password: Option<&str>,
    ) -> Result<DocumentInfo> {
        let mut file = rd_platform::open_local_file(path)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let sha = Revision::of(&bytes);
        if expected.is_some_and(|e| e != sha) {
            return Err(DeskError::Conflict(
                rd_core::tr!("The PDF version changed. Choose the original that matches the source hash.", "PDF 已换版。请选择与出处摘要一致的原件").into(),
            ));
        }
        let password = password.map(str::to_owned);
        if password.as_ref().is_some_and(|p| p.contains('\0')) {
            return Err(DeskError::Invalid(rd_core::tr!("The password contains invalid characters.", "密码含无效字符").into()));
        }
        let (pages, outline) = self.call(move |w| w.open(sha, bytes, password.as_deref()))?;
        Ok(DocumentInfo {
            sha,
            pages,
            outline,
            _lease: Arc::new(Lease {
                sha,
                tx: self.tx.clone(),
            }),
        })
    }

    /// Retrieves native text for indexing a single page without allocating a bitmap.
    pub fn text(&self, sha: Revision, page: u32) -> Result<String> {
        self.call(move |w| {
            let p = w.page(sha, page)?;
            let text = p.text().map_err(|_| bad_page())?;
            Ok(text.all())
        })
    }

    /// Extracts source geometry independently of raster resolution, for searching and translation.
    pub fn layout(&self, sha: Revision, page: u32) -> Result<Arc<PageLayout>> {
        self.call(move |w| w.layout(sha, page))
    }

    /// Match a reader raster's height/width rounding without rendering a full page for text export.
    pub fn aspect(&self, sha: Revision, page: u32, width_px: u32) -> Result<f32> {
        self.call(move |w| {
            let p = w.page(sha, page)?;
            Ok(page_height(&p, width_px)? as f32 / width_px as f32)
        })
    }

    /// Renders one page at the requested physical width; oversized full frames require tiles.
    pub fn render_page(&self, sha: Revision, page: u32, width_px: u32) -> Result<PageFrame> {
        self.call(move |w| w.render(sha, page, width_px, None))
    }

    /// Renders a visible [left, top, width, height] subrectangle only, clipping at the page edge.
    pub fn render_tile(
        &self,
        sha: Revision,
        page: u32,
        width_px: u32,
        tile: [u32; 4],
    ) -> Result<PageFrame> {
        self.call(move |w| w.render(sha, page, width_px, Some(tile)))
    }
}

struct OpenDocument<'a> {
    doc: PdfDocument<'a>,
    owners: usize,
}
struct Worker<'a> {
    pdfium: &'a Pdfium,
    docs: HashMap<Revision, OpenDocument<'a>>,
    cache: VecDeque<PageFrame>,
    bytes: usize,
    layouts: VecDeque<Arc<PageLayout>>,
}

impl<'a> Worker<'a> {
    fn open(
        &mut self,
        sha: Revision,
        bytes: Vec<u8>,
        password: Option<&str>,
    ) -> Result<(u32, Arc<[(String, u32)]>)> {
        // Authenticate every open even if another reader already holds a lease for these bytes.
        let pdfium: &'a Pdfium = self.pdfium;
        let doc = pdfium
            .load_pdf_from_byte_vec(bytes, password)
            .map_err(|_| DeskError::Invalid(rd_core::tr!("Could not open the PDF. Check the password or choose an intact file.", "无法打开 PDF，请检查密码或选择完好的文件").into()))?;
        let pages = u32::try_from(doc.pages().len()).map_err(|_| bad_page())?;
        if pages == 0 {
            return Err(bad_page());
        }
        let outline: Vec<_> = doc
            .bookmarks()
            .iter()
            .take(4096)
            .filter_map(|bookmark| {
                let page = u32::try_from(bookmark.destination()?.page_index().ok()?)
                    .ok()?
                    .checked_add(1)?;
                if page > pages {
                    return None;
                }
                Some((bookmark.title()?, page))
            })
            .collect();
        self.docs
            .entry(sha)
            .or_insert(OpenDocument { doc, owners: 0 })
            .owners += 1;
        Ok((pages, outline.into()))
    }

    fn close(&mut self, sha: Revision) {
        let Some(handle) = self.docs.get_mut(&sha) else {
            return;
        };
        handle.owners -= 1;
        if handle.owners > 0 {
            return;
        }
        self.docs.remove(&sha);
        self.layouts.retain(|l| l.sha != sha);
        self.cache.retain(|f| f.sha != sha);
        self.bytes = self.cache.iter().map(|f| f.rgba.len()).sum();
    }

    fn page(&self, sha: Revision, page: u32) -> Result<PdfPage<'_>> {
        let doc = &self
            .docs
            .get(&sha)
            .ok_or_else(|| DeskError::Missing(rd_core::tr!("The original was closed. Reopen the PDF.", "原件已关闭，请重新打开 PDF").into()))?
            .doc;
        let index =
            i32::try_from(page.checked_sub(1).ok_or_else(bad_page)?).map_err(|_| bad_page())?;
        doc.pages().get(index).map_err(|_| bad_page())
    }

    fn layout(&mut self, sha: Revision, page: u32) -> Result<Arc<PageLayout>> {
        if let Some(layout) = self.layouts.iter().find(|p| p.sha == sha && p.page == page) {
            return Ok(layout.clone());
        }
        if let Some(frame) = self.cache.iter().find(|p| p.sha == sha && p.page == page) {
            return Ok(frame.layout.clone());
        }
        let layout = Arc::new(extract(&self.page(sha, page)?, sha, page)?);
        if self.layouts.len() >= 12 {
            self.layouts.pop_front();
        }
        self.layouts.push_back(layout.clone());
        Ok(layout)
    }

    fn render(
        &mut self,
        sha: Revision,
        page: u32,
        width: u32,
        region: Option<[u32; 4]>,
    ) -> Result<PageFrame> {
        if let Some(index) = self.cache.iter().position(|p| {
            if p.sha != sha || p.page != page || p.full_width != width {
                return false;
            }
            let [x, y, w, h] = region.unwrap_or([0, 0, width, p.full_height]);
            p.left == x
                && p.top == y
                && p.width == w.min(width - x)
                && p.height == h.min(p.full_height - y)
        }) {
            let frame = self
                .cache
                .remove(index)
                .expect("frame index came from the deque");
            self.cache.push_back(frame.clone());
            return Ok(frame);
        }
        let layout = self.layout(sha, page)?;
        let frame = {
            let p = self.page(sha, page)?;
            let height = page_height(&p, width)?;
            let [left, top, w, h] = region.unwrap_or([0, 0, width, height]);
            let w = w.min(width.saturating_sub(left));
            let h = h.min(height.saturating_sub(top));
            if w == 0 || h == 0 || (w as usize * h as usize) > CACHE_BYTES / 4 {
                return Err(DeskError::Invalid(
                    rd_core::tr!("The view is too large. Use tiled zoom.", "显示区域超出限制，请使用分块缩放").into(),
                ));
            }
            let config = config(width, height).set_origin(-(left as i32), -(top as i32));
            let mut bitmap = PdfBitmap::empty(w as i32, h as i32, PdfBitmapFormat::BGRA)
                .map_err(|_| bad_page())?;
            p.render_into_bitmap_with_config(&mut bitmap, &config)
                .map_err(|_| bad_page())?;
            PageFrame {
                sha,
                page,
                width: w,
                height: h,
                full_width: width,
                full_height: height,
                left,
                top,
                rgba: bitmap.as_rgba_bytes().into(),
                layout,
            }
        };
        while self.bytes + frame.rgba.len() > CACHE_BYTES {
            if let Some(old) = self.cache.pop_front() {
                self.bytes -= old.rgba.len();
            } else {
                break;
            }
        }
        self.bytes += frame.rgba.len();
        self.cache.push_back(frame.clone());
        Ok(frame)
    }
}

fn page_height(page: &PdfPage<'_>, width: u32) -> Result<u32> {
    let h = (width as f32 * page.height().value / page.width().value).round() as u32;
    if !(1..=MAX_DIMENSION).contains(&width) || !(1..=MAX_DIMENSION).contains(&h) {
        return Err(bad_page());
    }
    Ok(h)
}

fn config(width: u32, height: u32) -> PdfRenderConfig {
    PdfRenderConfig::new().set_fixed_size(width as i32, height as i32)
}

// An opaque, page-sized rectangular underlay is paper, not an illustration. Restrict this
// exemption to simple filled paths behind the text, never images, strokes, forms or later masks.
fn paper_fill(obj: &PdfPageObject<'_>, Rect10000([l, t, r, b]): Rect10000) -> bool {
    if l > 2 || t > 2 || r < 9998 || b < 9998 {
        return false;
    }
    let Some(path) = obj.as_path_object() else {
        return false;
    };
    if !matches!(path.is_stroked(), Ok(false))
        || !path
            .fill_mode()
            .is_ok_and(|mode| !matches!(mode, PdfPathFillMode::None))
        || !obj.fill_color().is_ok_and(|color| color.alpha() == 255)
    {
        return false;
    }
    let segments = path.segments();
    if !(4..=5).contains(&segments.len()) {
        return false;
    }
    let mut corners = [(0.0_f32, 0.0_f32); 5];
    for (i, segment) in segments.iter().enumerate() {
        if !matches!(
            (i, segment.segment_type()),
            (0, PdfPathSegmentType::MoveTo) | (1.., PdfPathSegmentType::LineTo)
        ) {
            return false;
        }
        let (x, y) = segment.point();
        corners[i] = (x.value, y.value);
    }
    if segments.len() == 5 && corners[4] != corners[0] {
        return false;
    }
    (0..4).all(|i| {
        let (x, y) = corners[i];
        let (u, v) = corners[(i + 1) % 4];
        (x == u) != (y == v) && !corners[..i].contains(&(x, y))
    })
}

fn extract(page: &PdfPage<'_>, sha: Revision, number: u32) -> Result<PageLayout> {
    // Use the same render settings at a fixed canonical resolution so layout IDs never drift on zoom.
    let height = page_height(page, 10_000)?;
    let config = config(10_000, height);
    let project = |x: PdfPoints, y: PdfPoints| -> Option<[u16; 2]> {
        let (x, y) = page.points_to_pixels(x, y, &config).ok()?;
        Some([
            x.clamp(0, 10_000) as u16,
            (y.clamp(0, height as i32) as f32 * 10_000.0 / height as f32).round() as u16,
        ])
    };
    let rect = |r: PdfRect| -> Option<Rect10000> {
        let mut b = [10_000, 10_000, 0, 0];
        for x in [r.left(), r.right()] {
            for y in [r.bottom(), r.top()] {
                let [x, y] = project(x, y)?;
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            }
        }
        (b[2] > b[0] && b[3] > b[1]).then_some(Rect10000(b))
    };
    let mut obstacles = Vec::new();
    let mut seen_text = false;
    for obj in page.objects().iter() {
        if obj.as_text_object().is_some() {
            seen_text = true;
            continue;
        }
        if let Ok(quad) = obj.bounds()
            && let Some(b) = rect(quad.to_rect())
        {
            if !seen_text && paper_fill(&obj, b) {
                continue;
            }
            obstacles.push(b);
        }
    }
    let mut glyphs: Vec<Glyph> = Vec::new();
    if let Ok(text) = page.text() {
        for ch in text.chars().iter() {
            let value = match ch.unicode_char() {
                // PDFium's discretionary line-end hyphen. Preserve technical initials.
                Some('\u{2}') if glyphs.last().is_some_and(|g| g.ch.is_ascii_uppercase()) => '-',
                Some('\u{2}') => '\u{ad}',
                Some(c) if !c.is_control() => c,
                _ => continue,
            };
            let origin = ch.origin().ok().and_then(|(x, y)| project(x, y));
            let bounds = ch
                .tight_bounds()
                .ok()
                .and_then(rect)
                .or_else(|| ch.loose_bounds().ok().and_then(rect))
                .or_else(|| {
                    // PDFium can report a zero-area word space next to an explicit one.
                    if !value.is_whitespace() { return None; }
                    let [x, y] = origin?;
                    let prev = glyphs.last()?;
                    if prev.ch.is_whitespace() || prev.baseline.abs_diff(y) > 2 || x >= 10_000 {
                        return None;
                    }
                    Some(Rect10000([x, prev.bounds.0[1], x + 1, prev.bounds.0[3]]))
                });
            let Some(bounds) = bounds else { continue };
            let baseline = origin.map_or(bounds.0[3], |p| p[1]);
            glyphs.push(Glyph {
                ch: value,
                bounds,
                baseline,
                size_pt: ch.scaled_font_size().value,
            });
        }
    }
    let mut layout = PageLayout::new(sha, number, &glyphs, obstacles);
    if matches!(
        page.rotation(),
        Ok(PdfPageRenderRotation::Degrees90 | PdfPageRenderRotation::Degrees270)
    ) {
        for b in &mut layout.blocks {
            b.kind = BlockKind::Protected;
        }
    }
    Ok(layout)
}
