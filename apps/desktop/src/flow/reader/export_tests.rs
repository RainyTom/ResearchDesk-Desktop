//! Synthetic two-column PDF through the actual reader, approval and independent PDF pipeline.
use super::*;
use rd_reader::align::{line_ranges, target_ranges};

#[tokio::test]
async fn selection_follows_a_continuation_and_published_text_is_selectable() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-duet-release-").tempdir()?;
    let fixture = xtask::fixtures::write_fixture(&dir.path().join("fixture"))?;
    let mut desk = Desk::new(Store::open(&dir.path().join("data"))?, Handle::current())?;
    desk.bind_vault(&fixture.vault)?;
    let (tx, mut rx) = mpsc::channel(8);
    let job = Job::new(&desk, &egui::Context::default(), tx, 0);
    let sha = Revision::file(&fixture.pdf)?;
    let request = |page| Open { path: fixture.pdf.clone(), expected: Some(sha), page, boxes: vec![] };
    job.open(desk.store.clone(), request(Some(2)), None);
    let Event::Opened(mut previous) = rx.recv().await.unwrap().result? else { panic!("missing previous document") };
    assert_eq!(previous.session.mode, Mode::Original);
    previous.session.mode = Mode::Duet;
    previous.session.language = TargetLanguage::Japanese;
    previous.file.save_session(&previous.session)?;
    job.open(desk.store.clone(), request(None), None);
    let Event::Opened(resumed) = rx.recv().await.unwrap().result? else { panic!("missing resumed document") };
    assert_eq!(resumed.session.view.page, 2);
    assert_eq!(resumed.session.mode, Mode::Original);
    assert_eq!(resumed.cache.language(), TargetLanguage::Japanese);
    let mut saved = resumed.session.clone();
    saved.language = TargetLanguage::default();
    resumed.file.save_session(&saved)?;
    job.open(desk.store.clone(), request(Some(1)), None);
    let Event::Opened(mut book) = rx.recv().await.unwrap().result? else { panic!("missing book") };
    assert_eq!(book.session.view.page, 1, "An explicit first-page hit overrides the saved position");
    let layout = book.file.worker.layout(sha, 1)?;
    let block = layout.blocks.iter().find(|block| block.text.contains("The index contains 32 vectors.")).unwrap();
    let second = block.lines.iter().find(|line| line.text.contains("We keep the query")).unwrap();
    let selected = layout.select(center(second.glyphs.first().unwrap().bounds), center(second.glyphs.last().unwrap().bounds), SelectMode::Text).unwrap();
    let sentence = "查询和真值集保持不变。";
    let translated = format!("索引包含32个向量{}。{sentence}短列表便于检查命中项。前四个位置决定结果。后续命中不影响得分。", "并保留每个条目的原始次序".repeat(420));
    let route = RouteSnapshot {
        provider_id: ProviderId::new(), kind: ProviderKind::LocalEndpoint,
        base_url: "http://127.0.0.1:8080/v1".into(), revision: 1, model_id: "fixture".into(),
        weights: None, workspace: None,
    };
    let record = TranslationJob::new(block, 1, &route, &book.terms).correct(&translated, &book.cache)?;
    Arc::make_mut(&mut book.cache).insert(record);
    let pages = book.pages(Some(route));
    let font = typeface().expect("Chinese font required for the desktop acceptance test");
    let sheets = reflow::compose(&layout, book.file.worker.aspect(sha, 1, BASE_WIDTH)?, font, |b| pages.translated(b).map(|r| r.text.as_str()));
    assert!(sheets.len() > 1 && sheets.iter().all(|sheet| sheet.columns == 2));
    let visible_selection = |anchor: &Anchor, start| {
        let spans = target_ranges(block, &translated, anchor);
        let mut hit = String::new();
        for line in sheets.iter().skip(start).flat_map(|sheet| &sheet.lines).filter(|l| l.block == block.id) {
            for range in line_ranges(line, &spans) { hit.push_str(&line.text[range]); }
        }
        hit
    };
    assert_eq!(visible_selection(&selected, 1), sentence);
    assert_eq!(visible_selection(&layout.paragraph(block), 0), translated);
    let out = dir.path().join("published");
    job.prepare_export(pages.clone(), out.clone(), ExportFormat::TranslatedPdf);
    let Event::Review(review) = rx.recv().await.unwrap().result? else { panic!("missing approval") };
    let Effect::Materialize(manifest) = &review.effect else { panic!("missing file") };
    let pdf = out.join(manifest.files[0].0.as_path());
    assert!(!pdf.exists());
    let approval = desk.gate.stage(job.scope.clone(), review.effect.clone());
    let permit = desk.gate.decide(approval, Decision::Approve)?.unwrap();
    job.execute(*review, permit, desk.roots.clone(), None);
    let Event::Done(_) = rx.recv().await.unwrap().result? else { panic!("publisher did not complete") };
    let published = book.file.worker.open(&pdf, None, None)?;
    assert!(published.pages > book.file.doc.pages);
    let mut text = String::new();
    for p in 1..=published.pages {
        text.extend(book.file.worker.text(published.sha, p)?.chars().filter(|ch| !ch.is_whitespace()));
    }
    assert_eq!(text.matches(sentence).count(), 1);
    assert_eq!(text.matches("原始次序").count(), 420);
    assert_eq!(Revision::file(&fixture.pdf)?, sha);
    job.prepare_export(pages, dir.path().join("markdown"), ExportFormat::BilingualMarkdown);
    let Event::Review(md) = rx.recv().await.unwrap().result? else { panic!("missing Markdown") };
    let Effect::Materialize(files) = &md.effect else { panic!("not a document") };
    assert!(std::fs::read_to_string(&files.files[0].1)?.contains(sentence));
    Ok(())
}
