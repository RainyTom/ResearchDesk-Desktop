use crate::{desk::Desk, flow::reader::Book, ui::kit};
use egui::{Button, RichText, Ui};
use rd_core::{tr, trf, Rect10000, Revision, Scope};
use rd_reader::{
    outline::{bookmarks, Chapter, Detector},
    PageLayout, Viewport,
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct Chapters {
    source: Option<(Scope, Revision)>,
    edits: Arc<BTreeMap<u32, Arc<PageLayout>>>,
    pending: Option<oneshot::Receiver<Outline>>,
    progress: Arc<AtomicU32>,
    outline: Outline,
    picked: Option<usize>,
}

#[derive(Default)]
struct Outline {
    entries: Vec<Chapter>,
    embedded: bool,
    failed: u32,
    has_text: bool,
}

impl Chapters {
    fn start(&mut self, ui: &Ui, scope: Scope, cx: &Desk, book: &Book) {
        // Replacing or dropping the receiver cancels its scan at the next page boundary.
        let (tx, rx) = oneshot::channel();
        let doc = book.file.doc.clone();
        *self = Self {
            source: Some((scope, doc.sha)),
            edits: Arc::new(book.edits.clone()),
            pending: Some(rx),
            ..Self::default()
        };
        let edits = self.edits.clone();
        let progress = self.progress.clone();
        let worker = book.file.worker.clone();
        let ctx = ui.ctx().clone();
        cx.runtime.spawn_blocking(move || {
            if tx.is_closed() {
                return;
            }
            let entries = bookmarks(&doc.outline, doc.pages);
            let mut result = Outline {
                embedded: !entries.is_empty(),
                entries,
                ..Outline::default()
            };
            if !result.embedded {
                let mut detector = Detector::default();
                for page in 1..=doc.pages {
                    if tx.is_closed() {
                        return;
                    }
                    let layout = edits
                        .get(&page)
                        .map_or_else(|| worker.layout(doc.sha, page), |layout| Ok(layout.clone()));
                    match layout {
                        Ok(layout) if layout.sha == doc.sha && layout.page == page => {
                            result.has_text |=
                                layout.blocks.iter().any(|b| !b.text.trim().is_empty());
                            detector.push(&layout);
                        }
                        _ => result.failed += 1,
                    }
                    progress.store(page, Ordering::Relaxed);
                }
                if tx.is_closed() {
                    return;
                }
                result.entries = detector.finish();
            }
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &Desk,
        book: &Book,
    ) -> Option<(u32, Vec<Rect10000>)> {
        ui.label(kit::emphasis(tr!("Outline", "文档目录"), 14.));
        let file = &book.file;
        let pages = file.doc.pages;
        let same = self.source.as_ref().is_some_and(|(scope, sha)| {
            scope.workspace_id == cx.workspace_id
                && scope.project_id == cx.project_id
                && file.authorizes(scope, &file.path, *sha)
        });
        if !same {
            let scope = cx.scope();
            if !file.authorizes(&scope, &file.path, file.doc.sha) {
                *self = Self::default();
                return None;
            }
            self.start(ui, scope, cx, book);
        } else if !self.outline.embedded
            && (self.edits.len() != book.edits.len()
                || !self
                    .edits
                    .iter()
                    .zip(&book.edits)
                    .all(|((a, x), (b, y))| a == b && Arc::ptr_eq(x, y)))
        {
            self.start(ui, cx.scope(), cx, book);
        }
        if let Some(rx) = &mut self.pending {
            match rx.try_recv() {
                Ok(result) => {
                    self.outline = result;
                    if self.outline.embedded {
                        self.edits = Arc::default();
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    let n = self.progress.load(Ordering::Relaxed);
                    ui.weak(trf!(
                        "Finding headings · {n}/{pages}",
                        "正在识别标题 · {n}/{pages}"
                    ));
                    ui.ctx().request_repaint_after(Duration::from_millis(150));
                    return None;
                }
                Err(oneshot::error::TryRecvError::Closed) => self.outline.failed = pages,
            }
            self.pending = None;
        }
        let failed = self.outline.failed;
        if failed > 0 {
            ui.weak(trf!("Unreadable pages: {failed}", "未能读取 {failed} 页"));
            if ui.button(tr!("Retry", "重试")).clicked() {
                self.start(ui, cx.scope(), cx, book);
                ui.ctx().request_repaint();
                return None;
            }
        }
        let entries = &self.outline.entries;
        if entries.is_empty() {
            if failed == 0 {
                ui.weak(if self.outline.has_text {
                    tr!("No headings found. Search the text or use the page number in the toolbar.",
                        "未识别到章节标题。可查找正文，或用工具栏页码跳转。")
                } else {
                    tr!("No readable text or bookmarks. Try OCR on a scanned page or enter a page number.",
                        "没有可读文字或可用书签。可对扫描页执行 OCR，或输入页码跳转。")
                });
            }
            return None;
        }
        let view = book.session.view;
        self.picked = self.picked.filter(|&i| entries[i].page == view.page);
        let active = current(entries, view, self.picked);
        let mut jump = None;
        egui::ScrollArea::vertical()
            .id_salt(("reader-chapters", file.doc.sha))
            .auto_shrink([false, true])
            .min_scrolled_height(64.)
            .show_rows(ui, CHAPTER_HEIGHT, entries.len(), |ui, rows| {
                for i in rows {
                    let chapter = &entries[i];
                    if chapter_row(ui, chapter, active == Some(i)).clicked() {
                        self.picked = Some(i);
                        jump = Some((chapter.page, chapter.boxes.clone()));
                    }
                }
            });
        jump
    }
}

const CHAPTER_HEIGHT: f32 = 46.;

fn chapter_row(ui: &mut Ui, chapter: &Chapter, selected: bool) -> egui::Response {
    let indent = (f32::from(chapter.level.min(5)) * 9.).min(ui.available_width() * 0.2);
    let title = if chapter.level == 0 || selected {
        kit::emphasis(&chapter.title, 14.)
    } else {
        RichText::new(&chapter.title).size(14.)
    };
    let page = kit::caption(
        ui,
        RichText::new(chapter.page.to_string()).weak().size(13.),
        f32::INFINITY,
        1,
    );
    let width = ui.available_width() - indent;
    let budget = width - 2. * ui.spacing().button_padding.x - page.size().x.ceil() - 12.;
    let title = kit::caption(ui, title, budget, 2);
    let elided = title.elided;
    let row = Button::selectable(selected, (title, egui::Atom::grow(), page))
        .gap(5.)
        .min_size(egui::vec2(width, CHAPTER_HEIGHT));
    let response = ui
        .horizontal(|ui| {
            ui.add_space(indent);
            ui.add(row).accessible_name(chapter.title.as_str())
        })
        .inner;
    if elided {
        response.on_hover_text(&chapter.title)
    } else {
        response
    }
}

fn current(entries: &[Chapter], view: Viewport, picked: Option<usize>) -> Option<usize> {
    let mut active = None;
    let mut best = None;
    for (i, entry) in entries.iter().enumerate() {
        if entry.page > view.page {
            continue;
        }
        let mut target = Viewport::default();
        if let Some(rect) = entry.boxes.first() {
            target.reveal(rect.0);
        }
        let key = (entry.page, target.y_fraction, picked == Some(i));
        if (entry.page < view.page || target.y_fraction <= view.y_fraction)
            && best.is_none_or(|previous| key > previous)
        {
            best = Some(key);
            active = Some(i);
        }
    }
    active
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_wraps_a_long_section_without_losing_its_page_number() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let chapter = Chapter {
            title: "Independent retrieval experiments".into(),
            page: 132,
            level: 1,
            boxes: vec![],
        };
        let scene = kit::geometry::draw(&ctx, 228., vec![], |ui| {
            chapter_row(ui, &chapter, true);
        });
        let title = scene.text(&chapter.title, 2, false);
        let page = scene.full_text("132");
        assert!(title.right() < page.left());
    }

    #[test]
    fn same_page_sections_follow_reveal_and_bookmark_choice() {
        let mut chapters = [
            Chapter {
                title: "Introduction".into(),
                page: 2,
                level: 0,
                boxes: vec![],
            },
            Chapter {
                title: "Motivation".into(),
                page: 2,
                level: 1,
                boxes: vec![],
            },
            Chapter {
                title: "Methods".into(),
                page: 5,
                level: 0,
                boxes: vec![],
            },
        ];
        let mut view = Viewport::default();
        assert_eq!(current(&chapters, view, None), None);
        view.goto(2, 5);
        assert_eq!(current(&chapters, view, None), Some(0));
        assert_eq!(current(&chapters, view, Some(1)), Some(1));
        chapters[1].boxes.push(Rect10000([350, 6500, 2500, 6700]));
        view.reveal(chapters[1].boxes[0].0);
        assert_eq!(current(&chapters, view, None), Some(1));
        view.goto(3, 5);
        assert_eq!(current(&chapters, view, None), Some(1));
        view.goto(5, 5);
        assert_eq!(current(&chapters, view, Some(1)), Some(2));
    }

    #[test]
    fn page_labels_and_invalid_destinations_do_not_suppress_detection() {
        let mut records = vec![("Page 1".into(), 1), ("Results".into(), 8)];
        assert!(bookmarks(&records, 4).is_empty());
        records.push(("2 Methods".into(), 3));
        let chapters = bookmarks(&records, 4);
        assert_eq!(chapters.iter().map(|c| c.page).collect::<Vec<_>>(), [3]);
    }
}
