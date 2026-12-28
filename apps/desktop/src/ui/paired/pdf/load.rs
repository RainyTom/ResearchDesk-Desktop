//! No file access, PDFium calls, text reconstruction or bitmap conversion in paint.
use super::*;
use rd_reader::{PageLayout, PdfWorker, reflow};
use std::collections::{HashMap, HashSet};

pub(super) struct Loaded {
    pub doc: DocumentInfo,
    pub image: egui::ColorImage,
    pub marks: Arc<Marks>,
}

pub(super) enum Links {
    New(Arc<Vec<Discussion>>),
    Verified(Arc<Marks>),
}

pub(super) fn page(
    target: &Target,
    doc: Option<DocumentInfo>,
    page: u32,
    width: u32,
    max_side: u32,
    links: Links,
    cancelled: impl Fn() -> bool,
) -> rd_core::Result<Loaded> {
    if cancelled() { return Err(DeskError::Cancelled); }
    let worker = PdfWorker::new()?;
    let doc = match doc {
        Some(doc) => doc,
        None => worker.open(&target.path, Some(target.sha), None)?,
    };
    if cancelled() { return Err(DeskError::Cancelled); }
    let marks = match links {
        Links::Verified(marks) => marks,
        Links::New(rows) => {
            let layout = worker.layout(doc.sha, page)?;
            Arc::new(verified(&layout, target, rows, &cancelled)?)
        }
    };
    if cancelled() { return Err(DeskError::Cancelled); }
    // Respect both dimensions of the device texture limit, including unusually tall pages.
    let aspect = worker.aspect(doc.sha, page, width)?;
    let pixels = width.min((max_side as f32 / aspect).floor() as u32).max(1);
    let frame = worker.render_page(doc.sha, page, pixels)?;
    if cancelled() { return Err(DeskError::Cancelled); }
    if frame.height > max_side || frame.width > max_side {
        return Err(DeskError::Invalid(tr!("This page exceeds the display limit. Open it in Reader.", "此页超出显示尺寸限制，请在阅读器中打开。").into()));
    }
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [frame.width as usize, frame.height as usize], &frame.rgba,
    );
    Ok(Loaded { doc, image, marks })
}

fn verified(
    layout: &PageLayout,
    target: &Target,
    rows: Arc<Vec<Discussion>>,
    cancelled: impl Fn() -> bool,
) -> rd_core::Result<Marks> {
    let mut items = Vec::<Mark>::new();
    if !target.precise() {
        return Ok(Marks { rows, items });
    }
    let mut native = None;
    let mut regions = None;
    let mut seen: HashMap<Vec<Rect10000>, (usize, String)> = HashMap::new();
    let mut add = |boxes: &[Rect10000], text: &str, row: Option<Backlink>| {
        if boxes.is_empty() || text.trim().is_empty() { return false; }
        if let Some(&(index, ref original)) = seen.get(boxes) {
            if original != text { return false; }
            if let Some(i) = row { items[index].turns.push(i); }
            return true;
        }
        // at_boxes alone would also accept a fabricated rectangle around the same text.
        let native = native.get_or_insert_with(|| {
            layout.blocks.iter().flat_map(|b| &b.lines).filter(|l| !l.glyphs.is_empty())
                .flat_map(|line| std::iter::once(line.bounds).chain(line.glyphs.iter().map(|g| g.bounds)))
                .collect::<HashSet<_>>()
        });
        if boxes.iter().any(|b| !native.contains(b)) { return false; }
        let Some(original) = layout.at_boxes(boxes.to_vec()) else { return false; };
        if original.needs_review || original.excerpt != text { return false; }
        let graphic = reflow::caption_label(text).and_then(|_| {
            regions.get_or_insert_with(|| reflow::caption_regions(layout)).iter()
                .find_map(|&(line, area)| rd_reader::intersects(boxes[0], line).then(|| unit(area)))
        });
        seen.insert(original.boxes, (items.len(), original.excerpt));
        items.push(Mark {
            lines: boxes.iter().copied().map(unit).collect(),
            graphic,
            primary: row.is_none(),
            turns: row.into_iter().collect(),
        });
        true
    };
    if layout.page == target.page && !add(&target.boxes, &target.excerpt, None) {
        return Err(DeskError::Conflict(tr!(
            "The quoted text and the original PDF selection do not match. Check the source in Reader.",
            "引文与原文选区不一致，请到阅读器核对出处。"
        ).into()));
    }
    for (i, row) in rows.iter().enumerate() {
        if row.workspace != target.workspace || row.project != target.project { continue; }
        for (index, anchor) in row.anchors.iter().enumerate() {
            if cancelled() { return Err(DeskError::Cancelled); }
            if let Source::Pdf { sha, page, boxes } = &anchor.source
                && *sha == target.sha && *page == layout.page
            {
                add(boxes, &anchor.excerpt, Some(Backlink { row: i, anchor: index }));
            }
        }
    }
    Ok(Marks { rows, items })
}

fn unit(Rect10000([l, t, r, b]): Rect10000) -> Rect {
    Rect::from_min_max(
        pos2(l as f32, t as f32) / 10000.,
        pos2(r as f32, b as f32) / 10000.,
    )
}
