//! Opt-in field test. No API, discovery, credentials, network download or pre-populated answers.
use super::*;
use crate::flow::models::{self, ModelRoute, Operation, Outcome};
use anyhow::{Context, ensure};
use rd_models::catalog::TranslationPreset;
use std::{collections::BTreeSet, time::Instant};

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "Requires operator-approved HNSW manuscript, Hy-MT3 GGUF, local compute and a fresh output directory"]
async fn hnsw_entire_document_one_approval() -> anyhow::Result<()> {
    let selected = |name| -> anyhow::Result<PathBuf> {
        let path = PathBuf::from(std::env::var_os(name).context("missing acceptance input")?);
        ensure!(path.is_absolute());
        Ok(path)
    };
    let pdf = selected("RD_HNSW_PDF")?;
    let weights = selected("RD_HYMT3_GGUF")?;
    let out = selected("RD_HNSW_OUT")?;
    ensure!(!out.exists(), "choose an unused output directory");
    let sha: Revision = "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8".parse()?;
    ensure!(Revision::file(&pdf)? == sha);
    let dir = tempfile::Builder::new().prefix("rd-whole-paper-").tempdir()?;
    let store = Store::open(&dir.path().join("data"))?;
    let mut desk = Desk::new(store.clone(), Handle::current())?;
    let preset = TranslationPreset::HyMt3;
    let cached = desk.roots.model_directory()?.join(preset.item().file);
    ensure!(std::fs::copy(weights, &cached)? == preset.item().bytes);
    let run = |engine: Option<Engine>, op| models::run(engine, op, CancellationToken::new(), |_| {});
    let Outcome::Ready(engine) = run(None, Operation::Load(store.clone())).await? else { unreachable!() };
    desk.engine = Some(engine.clone());
    let execute = |op| run(Some(engine.clone()), op);
    let Outcome::Acquired(provider) = execute(Operation::DownloadTranslation(preset, desk.roots.clone())).await? else { unreachable!() };
    let model_id = engine.registry().provider(provider)?.models[0].clone();
    execute(Operation::Select(Purpose::Translate, None, Some(ModelRoute { provider_id: provider, model_id }))).await?;
    ensure!(engine.active().is_none(), "selecting weights launched an idle process");
    let result: anyhow::Result<()> = async {
        let route = resolve(&desk)?;
        ensure!(TranslationPreset::for_route(&route) == Some(preset));
        let (tx, mut rx) = mpsc::channel(32);
        let job = Job::new(&desk, &egui::Context::default(), tx, 1);
        job.open(store.clone(), Open { path: pdf, expected: Some(sha), page: Some(1), boxes: vec![] }, None);
        let Event::Opened(mut book) = rx.recv().await.unwrap().result? else { unreachable!() };
        ensure!(book.session.mode == Mode::Original && book.file.doc.pages == 13);
        book.terms = parse_glossary("approximate K-nearest neighbor search=近似 K 近邻搜索")?;
        let batch = || Batch { current: 1, selected: None, extent: Extent::Document, force: false };
        job.prepare_translation(engine.clone(), book.pages(Some(route.clone())), batch());
        let review = loop {
            match rx.recv().await.unwrap().result? {
                Event::Prepared(..) => (),
                Event::Review(review) => break review,
                _ => anyhow::bail!("missing translation review"),
            }
        };
        ensure!(review.valid(&desk, &book.terms, TargetLanguage::SimplifiedChinese));
        ensure!(!review.valid(&desk, &book.terms, TargetLanguage::Japanese));
        let Approved::Translate { jobs, .. } = &review.action else { unreachable!() };
        let expected: BTreeSet<_> = jobs.iter().map(|j| j.page).collect();
        ensure!(expected == (1..=13).collect());
        let total = jobs.len();
        ensure!(engine.active().is_none(), "cache scan launched inference");
        let start = Instant::now();
        println!("whole-paper: approved={total}, source_pages={}, model={}", expected.len(), route.model_id);
        job.execute_local(*review, engine.clone(), desk.gate.clone());
        let mut loaded = false;
        let mut delivered = BTreeSet::new();
        let mut flagged = 0;
        loop {
            match rx.recv().await.unwrap().result? {
                Event::ModelReady => {
                    ensure!(engine.active().is_some_and(|m| m.provider_id == provider) && !loaded);
                    loaded = true;
                    println!("on-demand load_ms={}", start.elapsed().as_millis());
                }
                Event::Translated(row) => {
                    delivered.insert(row.page);
                    flagged += usize::from(!row.complete());
                    let cache = Arc::make_mut(&mut book.cache);
                    cache.insert(row);
                    if cache.history().len() % 50 == 0 {
                        println!("translated={} flagged={flagged} elapsed_s={}", cache.history().len(), start.elapsed().as_secs());
                    }
                }
                Event::Indexed(..) => (),
                Event::Done(message) => { println!("{message} · elapsed_ms={}", start.elapsed().as_millis()); break; }
                _ => anyhow::bail!("unexpected second approval during translation"),
            }
        }
        ensure!(loaded && engine.active().is_none(), "managed process still active at completion");
        ensure!(delivered == expected && book.cache.history().len() == total);
        let pages = book.pages(Some(route));
        let first = pages.layout(1)?;
        let heading = first.blocks.iter().find(|b| b.text.starts_with("Efficient and robust")).context("title missing")?;
        let heading = pages.translated(heading).context("no translated title")?.text.clone();
        job.prepare_translation(engine.clone(), pages.clone(), batch());
        loop {
            match rx.recv().await.unwrap().result? {
                Event::Prepared(..) => (),
                Event::Review(r) if flagged != 0 => { ensure!(r.count() == flagged); break; }
                Event::AlreadyTranslated if flagged == 0 => break,
                _ => anyhow::bail!("resume requested successfully translated text"),
            }
        }
        job.prepare_export(pages, out.clone(), ExportFormat::TranslatedPdf);
        let Event::Review(export) = rx.recv().await.unwrap().result? else { unreachable!() };
        let Effect::Materialize(manifest) = &export.effect else { unreachable!() };
        let path = out.join(manifest.files[0].0.as_path());
        let id = desk.gate.stage(job.scope.clone(), export.effect.clone());
        let grant = desk.gate.decide(id, Decision::Approve)?.context("export refused")?;
        job.execute(*export, grant, desk.roots.clone(), None);
        ensure!(matches!(rx.recv().await.unwrap().result?, Event::Done(_)));
        let proof = book.file.worker.open(&path, None, None)?;
        let squash = |s: &str| s.chars().filter(|ch| !ch.is_whitespace()).collect::<String>();
        ensure!(proof.pages >= 13 && squash(&book.file.worker.text(proof.sha, 1)?).contains(&squash(&heading)));
        println!("total={total} flagged={flagged} resume={flagged} pages={} proof={} title={heading}", proof.pages, path.display());
        Ok(())
    }.await;
    engine.shutdown_translation().await;
    result?;
    ensure!(engine.active().is_none());
    Ok(())
}
