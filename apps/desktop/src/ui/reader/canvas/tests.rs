use super::{pagination::*, translated::*};
use egui::{pos2, vec2, Rect};
use rd_core::{ProviderId, ProviderKind, Rect10000, Revision, RouteSnapshot};
use rd_reader::{
    reflow::{Figure, Sheet, TextLine},
    Block, BlockKind, Glossary, Glyph, Line, PageLayout, SelectMode, TranslationCache,
    TranslationJob, Viewport,
};
use std::sync::Arc;

fn fixture() -> (Arc<PageLayout>, RouteSnapshot) {
    let text = "Fish swim. Fish swim. Birds fly.";
    let glyphs = text
        .chars()
        .enumerate()
        .map(|(i, ch)| {
            let x = 500 + i as u16 * 100;
            Glyph {
                ch,
                bounds: Rect10000([x, 400, x + 90, 520]),
                baseline: 510,
                size_pt: 11.,
            }
        })
        .collect();
    let block = Block {
        id: Revision::of(text.as_bytes()),
        text: text.into(),
        kind: BlockKind::Body,
        lines: vec![Line {
            text: text.into(),
            glyphs,
            bounds: Rect10000([500, 400, 3690, 520]),
        }],
    };
    let layout = PageLayout {
        sha: Revision::of(b"source"),
        page: 7,
        blocks: vec![block],
        obstacles: vec![],
    };
    let route = RouteSnapshot {
        provider_id: ProviderId::new(),
        kind: ProviderKind::LocalEndpoint,
        base_url: "http://127.0.0.1:8000".into(),
        revision: 1,
        model_id: "test".into(),
        weights: None,
        workspace: None,
    };
    (Arc::new(layout), route)
}

#[test]
fn second_occurrence_starts_mid_line_and_continues_on_next_sheet() {
    let (layout, route) = fixture();
    let block = &layout.blocks[0];
    let terms = Glossary::new();
    let target = "鱼会游泳。鱼会游泳。鸟会飞。";
    let job = TranslationJob::new(block, 7, &route, &terms);
    // A manual correction has no model-supplied sentence markers.
    let mut cache = TranslationCache::default();
    cache.insert(job.correct(target, &cache).unwrap());
    let mut sources = Sources::default();
    sources.update(&layout, &cache, Some(&route), &terms);
    let sheets = [0..9, 9..21, 21..42].map(|range| {
        let text = &target[range.clone()];
        Sheet {
            source_page: 7,
            columns: 2,
            images: vec![],
            lines: vec![TextLine {
                block: block.id,
                text: text.into(),
                range,
                x: 350.,
                y: 700.,
                size: 11.,
                width: 11. * text.chars().count() as f32,
                translated: true,
            }],
        }
    });
    let mut anchor = layout
        .select([1645, 460], [2545, 460], SelectMode::Text)
        .unwrap();
    assert_eq!(anchor.excerpt, "Fish swim.");
    let spans = sources.locate(&cache, &sheets, &anchor);
    assert_eq!(spans.first_sheet(), Some(2));
    assert_eq!(spans.lines.len(), 2);
    assert_eq!(spans.lines[0].bytes, 6..12);
    assert_eq!(spans.lines[1].sheet, 3);
    assert_eq!(spans.lines[1].bytes, 0..9);
    let second = &sheets[1];
    let hit = pick(second, pos2(383., 705.)).unwrap();
    assert_eq!(
        hit.anchor(second, &layout).unwrap(),
        layout.paragraph(block)
    );
    assert!(pick(second, pos2(55., 38.)).is_none());
    anchor.page = 8;
    assert_eq!(sources.locate(&cache, &sheets, &anchor).first_sheet(), None);
    anchor.page = 7;
    anchor.sha = Revision::of(b"different version");
    assert_eq!(sources.locate(&cache, &sheets, &anchor).first_sheet(), None);
}

#[test]
fn switching_target_reprojects_existing_history_without_new_results() {
    use rd_reader::TargetLanguage::{French, Japanese, SimplifiedChinese};

    let (layout, route) = fixture();
    let terms = Glossary::new();
    let block = &layout.blocks[0];
    let mut cache = TranslationCache::default();
    for (language, text) in [
        (SimplifiedChinese, "鱼会游泳。"),
        (French, "Les poissons nagent."),
    ] {
        cache.set_language(language);
        let job = TranslationJob::for_language(block, layout.page, &route, &terms, language);
        cache.insert(job.correct(text, &cache).unwrap());
    }
    let mut sources = Sources::default();
    for (language, expected) in [
        (French, Some("Les poissons nagent.")),
        (SimplifiedChinese, Some("鱼会游泳。")),
        (Japanese, None),
        (French, Some("Les poissons nagent.")),
    ] {
        cache.set_language(language);
        assert!(sources.update(&layout, &cache, Some(&route), &terms));
        assert_eq!(sources.translation(&cache, block.id), expected);
        assert!(!sources.update(&layout, &cache, Some(&route), &terms));
    }
}

#[test]
fn page_coverage_excludes_originals_and_never_counts_a_flagged_reply_as_translated() {
    let (mut layout, mut route) = fixture();
    let terms = Glossary::new();
    let page = Arc::make_mut(&mut layout);
    for (n, text) in ["32 vectors", "Remaining passage", "Original only"]
        .into_iter()
        .enumerate()
    {
        let mut block = page.blocks[0].clone();
        block.id = Revision::of(text.as_bytes());
        block.text = text.into();
        if n == 2 {
            block.kind = BlockKind::Original;
        }
        page.blocks.push(block);
    }
    let mut cache = TranslationCache::default();
    let first = TranslationJob::new(&page.blocks[0], 7, &route, &terms);
    cache.insert(first.correct("鱼会游。", &cache).unwrap());
    let second = TranslationJob::new(&page.blocks[1], 7, &route, &terms);
    cache.insert(second.finish("向量"));
    let mut sources = Sources::default();
    sources.update(&layout, &cache, Some(&route), &terms);
    let p = sources.coverage;
    assert_eq!((p.done, p.flagged, p.total), (1, 1, 3));
    route.revision += 1;
    sources.update(&layout, &cache, Some(&route), &terms);
    let p = sources.coverage;
    assert_eq!((p.done, p.flagged, p.total), (0, 0, 3));
}

#[test]
fn cached_pagination_tracks_proofreading_route_glossary_and_layout_not_unrelated_results() {
    let (mut layout, mut route) = fixture();
    let mut terms = Glossary::new();
    let id = layout.blocks[0].id;
    let job = TranslationJob::new(&layout.blocks[0], 7, &route, &terms);
    let mut cache = TranslationCache::default();
    cache.insert(job.correct("鱼会游。", &cache).unwrap());
    let mut sources = Sources::default();
    assert!(sources.update(&layout, &cache, Some(&route), &terms));
    assert_eq!(sources.translation(&cache, id), Some("鱼会游。"));
    assert!(!sources.update(&layout, &cache, Some(&route), &terms));
    let mut other = layout.blocks[0].clone();
    other.id = Revision::of(b"page 8");
    let unrelated = TranslationJob::new(&other, 8, &route, &terms);
    cache.insert(unrelated.correct("另一页。", &cache).unwrap());
    assert!(!sources.update(&layout, &cache, Some(&route), &terms));
    cache.insert(job.correct("鱼会游泳。", &cache).unwrap());
    assert!(sources.update(&layout, &cache, Some(&route), &terms));
    assert_eq!(sources.translation(&cache, id), Some("鱼会游泳。"));
    route.revision += 1;
    assert!(sources.update(&layout, &cache, Some(&route), &terms));
    assert!(sources.translation(&cache, id).is_none());
    route.revision -= 1;
    terms.insert("Fish".into(), "鱼类".into());
    sources.update(&layout, &cache, Some(&route), &terms);
    assert!(sources.translation(&cache, id).is_none());
    terms.clear();
    sources.update(&layout, &cache, Some(&route), &terms);
    Arc::make_mut(&mut layout).blocks[0].kind = BlockKind::Original;
    assert!(sources.update(&layout, &cache, Some(&route), &terms));
    assert!(sources.translation(&cache, id).is_none());
}

#[test]
fn zoom_and_repaint_reuse_the_same_chinese_sheets() -> rd_core::Result<()> {
    use rd_reader::reflow::{compose, Typeface};
    use std::{hint::black_box, time::Instant};
    let (layout, route) = fixture();
    let terms = Glossary::new();
    let mut cache = TranslationCache::default();
    let block = &layout.blocks[0];
    let job = TranslationJob::new(block, 7, &route, &terms);
    let translation = "改变视口宽度时，段落仍按纸面上的固定栏宽换行。".repeat(64);
    cache.insert(job.correct(&translation, &cache)?);
    let face = Typeface::load()?;
    let render = |cached: bool| {
        let mut sources = Sources::default();
        let mut sheets = Vec::new();
        let mut compositions = 0;
        let start = Instant::now();
        for frame in 0..12 {
            if !cached {
                sources = Sources::default();
            }
            if sources.update(&layout, &cache, Some(&route), &terms) {
                sheets = compose(&layout, 1.4, face, |b| sources.translation(&cache, b.id));
                compositions += 1;
            }
            let view = Viewport {
                zoom: 1. + frame as f32 * 0.1,
                ..Default::default()
            };
            let rect = sheet_rect(Rect::from_min_size(pos2(0., 0.), vec2(530., 740.)), view);
            for line in &sheets[0].lines {
                black_box(to_screen(rect, line_rect(line)));
            }
        }
        let elapsed = start.elapsed();
        let text = sheets
            .iter()
            .flat_map(|s| &s.lines)
            .map(|l| l.text.as_str())
            .collect::<String>();
        assert_eq!(text, translation);
        (compositions, elapsed)
    };
    let (cold, without) = render(false);
    let (warm, with) = render(true);
    assert_eq!((cold, warm), (12, 1));
    eprintln!(
        "reflow: chars={} rectangles only, 12 zoom frames; forced={without:?} cached={with:?}",
        translation.chars().count()
    );
    Ok(())
}

#[test]
fn reflowed_figure_region_roundtrips_to_source_even_on_a_continuation() {
    let (layout, _) = fixture();
    let sheet = Sheet {
        source_page: 7,
        columns: 2,
        lines: vec![],
        images: vec![Figure {
            source: Rect10000([1000, 3000, 5000, 7000]),
            x: 310.,
            y: 40.,
            width: 200.,
            height: 100.,
        }],
    };
    let start = pick(&sheet, pos2(360., 65.)).unwrap();
    let selection = start.drag(&sheet, &layout, pos2(460., 115.)).unwrap();
    assert_eq!(selection.boxes, vec![Rect10000([2000, 4000, 4000, 6000])]);
    assert_eq!(selection.page, 7);
    assert_eq!(selection.sha, layout.sha);
    let mut sources = Sources::default();
    let cache = TranslationCache::default();
    sources.update(&layout, &cache, None, &Glossary::new());
    let spans = sources.locate(&cache, &[sheet], &selection);
    assert_eq!(
        spans.crops[0].rect,
        Rect::from_min_max(pos2(360., 65.), pos2(460., 115.))
    );
}

#[test]
fn zoomed_follow_reveals_the_selected_column_without_resetting_a_visible_view() {
    let mut view = Viewport {
        page: 2,
        zoom: 3.,
        ..Default::default()
    };
    let area = [360., 420.];
    let target = Rect::from_min_size(pos2(414., 740.), vec2(44., 11.));
    reveal(&mut view, area, target);
    let page = sheet_rect(Rect::from_min_size(pos2(0., 0.), vec2(360., 420.)), view);
    let highlighted = to_screen(page, target);
    assert!(highlighted.left() > 0. && highlighted.right() <= 360.);
    assert!(highlighted.top() > 0. && highlighted.bottom() <= 420.);
    let before = view;
    reveal(&mut view, area, target);
    assert_eq!(view, before);
}
