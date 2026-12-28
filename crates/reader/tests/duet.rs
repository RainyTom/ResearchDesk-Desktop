use std::{fs, sync::Arc};

use rd_core::{Rect10000, Revision};
use rd_reader::*;

fn ink(frame: &PageFrame, Rect10000([l, t, r, b]): Rect10000) -> bool {
    let x = |n| u32::from(n) * frame.width / 10_000;
    let y = |n| u32::from(n) * frame.height / 10_000;
    (y(t)..=y(b).min(frame.height - 1)).any(|j| {
        (x(l)..=x(r).min(frame.width - 1))
            .any(|i| frame.rgba[((j * frame.width + i) * 4) as usize] < 160)
    })
}

#[test]
fn background_fill_does_not_disable_translation_or_remove_graphic_protection() -> rd_core::Result<()>
{
    use std::io::Write;
    let tmp = tempfile::Builder::new().prefix("rd-layers-").tempdir()?;
    let path = tmp.path().join("背景与图表.pdf");
    let stream = "q 1 g 0 0 612 792 re f Q\n\
                  BT /F1 13 Tf 54 710 Td (Translate the body paragraph.) Tj ET\n\
                  q 0.5 0.75 1 rg 50 425 220 108 re f Q\n\
                  BT /F1 13 Tf 66 480 Td (Chart legend) Tj ET";
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for object in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        &format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
    ] {
        offsets.push(bytes.len());
        writeln!(bytes, "{} 0 obj\n{object}\nendobj", offsets.len())?;
    }
    let xref = bytes.len();
    writeln!(bytes, "xref\n0 6\n0000000000 65535 f ")?;
    for offset in offsets {
        writeln!(bytes, "{offset:010} 00000 n ")?;
    }
    writeln!(
        bytes,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )?;
    fs::write(&path, bytes)?;
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    let layout = worker.layout(doc.sha, 1)?;
    let body = layout
        .blocks
        .iter()
        .find(|b| b.text.contains("Translate the body"))
        .unwrap();
    let legend = layout
        .blocks
        .iter()
        .find(|b| b.text.contains("Chart legend"))
        .unwrap();
    assert!(body.can_overlay(&layout.obstacles));
    assert!(!legend.can_overlay(&layout.obstacles));
    let route = rd_core::RouteSnapshot {
        provider_id: rd_core::ProviderId::new(),
        kind: rd_core::ProviderKind::LocalEndpoint,
        base_url: "http://127.0.0.1:1234/v1".into(),
        revision: 1,
        model_id: "test".into(),
        weights: None,
        workspace: None,
    };
    let requests = queue_translation(
        Selection {
            pages: std::slice::from_ref(&layout),
            current: 1,
            selected: None,
            extent: Extent::Document,
            cache: &TranslationCache::default(),
        },
        route,
        Glossary::default(),
    );
    assert_eq!(
        requests.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        ["Translate the body paragraph."]
    );
    Ok(())
}

#[test]
fn real_pdf_preserves_visible_columns_ink_and_rotation() -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-duet-").tempdir()?;
    let path = tmp.path().join("精读 样张.pdf");
    fs::write(&path, xtask::fixtures::paper_pdf())?;
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    assert_eq!(doc.pages, 3);
    assert!(worker
        .open(&path, Some(Revision::of(b"other")), None)
        .is_err());
    assert!(worker.render_page(doc.sha, 0, 612).is_err());
    let frame = worker.render_page(doc.sha, 1, 1224)?;
    assert_eq!((frame.width, frame.height), (1224, 1584));
    assert_eq!(frame.rgba.len(), 1224 * 1584 * 4);
    let layout = &frame.layout;
    assert!(!layout.obstacles.is_empty());
    let blocks = &layout.blocks;
    let left = blocks
        .iter()
        .position(|b| b.text.contains("The index contains 32 vectors."))
        .unwrap();
    let right = blocks
        .iter()
        .position(|b| b.text.contains("Each query returns four candidates."))
        .unwrap();
    assert!(
        blocks[0].text.contains("Measuring recall"),
        "Unexpected title or reading order: {:?}",
        blocks
            .iter()
            .map(|b| (&b.text, b.kind, b.boxes()))
            .collect::<Vec<_>>()
    );
    assert!(0 < left && left < right);
    assert!(blocks[left].lines.iter().all(|l| l.bounds.0[2] < 5200));
    assert!(blocks[right].lines.iter().all(|l| l.bounds.0[0] > 4800));
    let row = &blocks[left].lines[0];
    assert!(ink(&frame, row.bounds));
    let start = center(row.glyphs.first().unwrap().bounds);
    let end = center(row.glyphs[2].bounds);
    assert_eq!(layout.hit(start).unwrap().id, blocks[left].id);
    let anchor = layout.select(start, end, SelectMode::Text).unwrap();
    assert_eq!(anchor.excerpt, "The");
    assert_eq!(anchor.boxes.len(), 3);
    let mirror = layout.select(start, end, SelectMode::Translated).unwrap();
    assert_eq!(mirror.excerpt, blocks[left].text);
    let protocol = blocks
        .iter()
        .find(|b| b.text.contains("Let T be the set"))
        .unwrap();
    assert!(
        protocol.can_overlay(&layout.obstacles),
        "Body line next to a table was protected: {protocol:?}"
    );
    for label in ["Baseline", "Recall@4"] {
        let original = blocks.iter().find(|b| b.text.contains(label)).unwrap();
        assert!(
            !original.translatable(),
            "Table or formula must retain its original ink: {label}"
        );
    }
    let other = worker.render_page(doc.sha, 1, 612)?;
    assert_eq!(other.layout.blocks[left].id, blocks[left].id);
    let again = worker.render_page(doc.sha, 1, 1224)?;
    assert!(Arc::ptr_eq(&frame.rgba, &again.rgba));
    let tile = worker.render_tile(doc.sha, 1, 1224, [40, 64, 560, 350])?;
    assert_eq!((tile.width, tile.height), (560, 350));
    let sample = (1..349)
        .find(|&y| (1..559).any(|x| frame.rgba[((y + 64) * 1224 + x + 40) * 4] < 100))
        .unwrap();
    let offset = ((sample + 64) * 1224 + 40) * 4;
    let crop = &frame.rgba[offset..offset + 560 * 4];
    let actual = &tile.rgba[sample * 560 * 4..(sample + 1) * 560 * 4];
    assert!(
        crop.iter()
            .zip(actual)
            .filter(|(a, b)| a.abs_diff(**b) > 8)
            .count()
            < 32
    );
    let rotated = worker.render_page(doc.sha, 2, 792)?;
    assert_eq!((rotated.width, rotated.height), (792, 612));
    assert!(worker.text(doc.sha, 2)?.contains("Rotated page"));
    let first = &rotated.layout.blocks[0].lines[0];
    assert!(ink(&rotated, first.bounds));
    assert!(rotated.layout.hit(center(first.bounds)).is_some());
    let scan = worker.render_page(doc.sha, 3, 612)?;
    assert!(scan.layout.blocks.is_empty());
    assert!(!scan.layout.obstacles.is_empty());
    let region = scan
        .layout
        .select([35, 12], [490, 763], SelectMode::Region)
        .unwrap();
    assert!(region.excerpt.is_empty());
    assert_eq!(region.boxes, [Rect10000([35, 12, 490, 763])]);
    Ok(())
}

#[test]
#[ignore = "Set RD_HNSW_PDF to the selected 13-page arXiv manuscript for end-to-end acceptance"]
fn published_two_column_manuscript_keeps_title_drop_cap_and_column_order() -> rd_core::Result<()> {
    let path = std::path::PathBuf::from(std::env::var_os("RD_HNSW_PDF").expect("select HNSW PDF"));
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, None, None)?;
    assert_eq!(doc.pages, 13);
    let page = worker.layout(doc.sha, 1)?;
    for block in &page.blocks {
        let sample = block.text.chars().take(62).collect::<String>();
        eprintln!(
            "p1 {:?} {:?} lines={} {}",
            block.kind,
            block.lines[0].bounds,
            block.lines.len(),
            sample
        );
    }
    let title = page
        .blocks
        .iter()
        .find(|b| b.text.starts_with("Efficient and robust"))
        .unwrap();
    assert_eq!(title.text, "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs");
    assert!(title.translatable());
    let intro = page
        .blocks
        .iter()
        .find(|b| b.text.starts_with("Constantly"))
        .expect("drop cap joins the opening word");
    assert!(intro
        .text
        .starts_with("Constantly growing amount of the available information resources"));
    assert!(intro.translatable());
    let first = &intro.lines[0].glyphs[0];
    let last = intro.lines[1].glyphs.iter().find(|g| g.ch == 's').unwrap();
    let anchor = page
        .select(center(first.bounds), center(last.bounds), SelectMode::Text)
        .unwrap();
    assert!(anchor
        .excerpt
        .starts_with("Constantly growing amount of the available information"));
    let text = page.text();
    assert!(!text.contains("Cmation") && !text.contains("infor mation"));
    assert!(text.find("Constantly").unwrap() < text.find("errors. The quality").unwrap());
    let font = reflow::Typeface::load()?;
    let sheets = reflow::compose(&page, worker.aspect(doc.sha, 1, 1440)?, font, |_| None);
    assert!(sheets.iter().all(|s| s.columns == 2));
    let heading = sheets[0]
        .lines
        .iter()
        .find(|l| l.block == title.id)
        .unwrap();
    assert!(heading.size > 16. && heading.width > reflow::WIDTH * 0.5);
    let body = worker.layout(doc.sha, 2)?;
    let next = reflow::compose(&body, worker.aspect(doc.sha, 2, 1440)?, font, |_| None);
    assert!(next.iter().all(|s| s.columns == 2));
    for n in 1..=doc.pages {
        let layout = worker.layout(doc.sha, n)?;
        let sheets = reflow::compose(&layout, worker.aspect(doc.sha, n, 1440)?, font, |_| None);
        eprintln!(
            "source_page={n} blocks={} sheets={} columns={}",
            layout.blocks.len(),
            sheets.len(),
            sheets[0].columns
        );
        for sheet in sheets {
            assert!(sheet.lines.iter().all(|line| line.x >= 0.
                && line.y >= 0.
                && line.x + line.width <= reflow::WIDTH
                && line.y + line.size <= reflow::HEIGHT));
        }
    }
    Ok(())
}

#[test]
fn double_columns_separate_after_title_and_protect_symbols_and_images() {
    let mut glyphs = Vec::new();
    for (x, y, text) in [
        (500, 200, "Overview"),
        (500, 500, "Left"),
        (5600, 500, "Right"),
        (500, 640, "below"),
        (5600, 640, "second"),
        (500, 1000, "x=2+3"),
        (500, 1300, "Graph"),
    ] {
        for (i, ch) in text.chars().enumerate() {
            let l = x + i as u16 * if y == 200 { 1050 } else { 80 };
            let w = if y == 200 { 1020 } else { 78 };
            glyphs.push(Glyph {
                ch,
                bounds: Rect10000([l, y, l + w, y + 100]),
                baseline: y + 95,
                size_pt: 11.0,
            });
        }
    }
    let layout = PageLayout::new(
        Revision::of(b"two"),
        1,
        &glyphs,
        vec![Rect10000([490, 1250, 1100, 1450])],
    );
    let text: Vec<_> = layout.blocks.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(
        text,
        ["Overview", "Left below", "Right second", "x=2+3", "Graph"]
    );
    assert!(!layout.blocks[3].translatable());
    assert!(!layout.blocks[4].translatable());
    let mut edited = layout.clone();
    let left = edited.blocks[1].id;
    edited.split(left, 1).unwrap();
    assert_eq!(edited.blocks[2].text, "below");
    edited.merge_next(edited.blocks[1].id).unwrap();
    assert_eq!(edited.blocks[1].id, left);
}

#[test]
fn zoom_anchor_is_shared_and_overlay_never_truncates_the_full_translation() {
    let mut view = Viewport::default();
    view.goto(2, 3);
    let area = [480.0, 390.0];
    let point = [240.0, 147.0];
    let before = view.map(area, 1.4).page_point(point).unwrap();
    view.zoom_at(2.25, point, area, 1.4);
    let map = view.map(area, 1.4);
    let after = map.page_point(point).unwrap();
    assert!(before[0].abs_diff(after[0]) <= 1 && before[1].abs_diff(after[1]) <= 1);
    assert!((map.screen_point(before)[1] - point[1]).abs() < 0.2);
    view.pan([0.0, -90.0], area, 1.4);
    assert!(view.map(area, 1.4).page_point(point).unwrap()[1] > after[1]);
    view.goto(9, 3);
    assert_eq!((view.page, view.y_fraction), (3, 0.0));
    let full = "短行也能读完整。".repeat(100);
    let preview = fit_lines(&full, &[5.0, 4.0], |s| s.chars().count() as f32);
    assert_eq!(preview.visible, ["短行也能读", "完整。短"]);
    assert!(preview.overflow);
    assert_eq!(preview.full, full);
}

#[test]
fn recognized_words_keep_page_coordinates_and_require_review() {
    let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1\t1\t1\t1\t1\t10\t20\t60\t10\t88.1\trecall\n";
    let page = parse_tsv(Revision::of(b"scan"), 3, 100, 200, tsv).unwrap();
    let block = page.hit([2500, 1200]).unwrap();
    assert_eq!(block.text, "recall");
    assert_eq!(block.kind, BlockKind::Ocr);
    assert_eq!(block.lines[0].bounds, Rect10000([1000, 1000, 7000, 1500]));
    assert!(
        !page
            .select([2500, 1200], [2500, 1200], SelectMode::Text)
            .unwrap()
            .evidence()
            .verified
    );
}
