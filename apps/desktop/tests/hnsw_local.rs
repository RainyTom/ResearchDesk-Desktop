//! Operator-only local acceptance. No discovery, installation, remote endpoint or cached answers.
use anyhow::{Context, Result, ensure};
use rd_core::{Decision, Disclosure, Effect, ModelReply, ProviderKind, Purpose, Revision, Scope};
use rd_models::{
    Gateway, ModelRoute, Provider, Registry, Weights, catalog::TranslationPreset, prepare_translation,
};
use rd_platform::{CallPermit, Credentials, Gate, ManagedLaunch};
use rd_reader::{
    Block, BlockKind, Extent, Glossary, PageLayout, PdfWorker, SelectMode, Selection,
    TranslationCache, TranslationJob, align::record_ranges, center, plan_translation,
};
use serde_json::json;
use std::{path::PathBuf, time::Instant};
use tokio_util::sync::CancellationToken;

const PAPER: &str = "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8";
const CASES: [&str; 3] = ["title", "abstract", "introduction"];

fn selected(name: &str) -> Result<PathBuf> {
    let path = PathBuf::from(std::env::var_os(name).with_context(|| format!("Set {name}"))?);
    ensure!(path.is_absolute(), "{name} must be absolute");
    Ok(path)
}

// Select before launching inference, in reading order, independently of model responses.
fn passages(page: &PageLayout, native: &str) -> Result<[Block; 3]> {
    let mut blocks = page.blocks.iter().filter(|b| b.translatable());
    let title = blocks.find(|b| b.text.starts_with("Efficient and robust")).context("missing title")?;
    ensure!(title.lines.len() == 3 && title.text == "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs", "incomplete title");
    let abstract_block = blocks.find(|b| b.text.starts_with("Abstract")).context("missing abstract")?;
    // Compare to independent PDFium text, ignoring line-wrap hyphens and spacing.
    let compact = |s: &str| s.chars().filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase()).collect::<String>();
    let raw = compact(native);
    let (_, body) = raw.split_once("abstract").context("missing native abstract heading")?;
    let end = ["indexterms", "keywords", "iintroduction", "1introduction"]
        .iter().filter_map(|heading| body.find(*heading)).min()
        .context("missing native abstract end heading")?;
    let body = &body[..end];
    ensure!(
        !body.is_empty() && abstract_block.text.len() <= 4000
            && compact(&abstract_block.text).strip_prefix("abstract") == Some(body),
        "incomplete or merged abstract"
    );
    let intro = blocks.find(|b| b.text.starts_with("Constantly")).context("missing introduction")?;
    let cited = std::iter::once(intro).chain(blocks).find_map(|block| {
        block.text.split_inclusive(". ").map(str::trim).find_map(|sentence| {
            if !(40..=600).contains(&sentence.len()) || !sentence.ends_with('.')
                || !sentence.starts_with(|c: char| c.is_ascii_uppercase())
                || !sentence.contains(|c: char| c.is_ascii_digit())
            {
                return None;
            }
            // A sentence is not a whole-block cache entry. Bind it to its actual parent and text.
            let mut identity = block.id.0.to_vec();
            identity.extend_from_slice(sentence.as_bytes());
            Some(Block {
                id: Revision::of(&identity),
                text: sentence.into(),
                kind: BlockKind::Manual,
                lines: Vec::new(),
            })
        })
    }).context("no short number-bearing introduction sentence on page 1")?;
    let cases = [title.clone(), abstract_block.clone(), cited];
    ensure!(cases.iter().all(|b| !b.text.contains('@')), "unexpected contact information");
    Ok(cases)
}

async fn translate(gateway: &Gateway, ticket: CallPermit) -> (u128, rd_core::Result<ModelReply>) {
    let start = Instant::now();
    let result = gateway.complete_translation(ticket, CancellationToken::new(), 0).await;
    (start.elapsed().as_millis(), result)
}

fn report(case: &str, job: &TranslationJob, (ms, reply): (u128, rd_core::Result<ModelReply>)) -> bool {
    let reply = match reply {
        Ok(reply) => reply,
        Err(error) => {
            println!("{}", json!({"case":case, "elapsed_ms":ms, "error":error.to_string()}));
            return false;
        }
    };
    let record = job.finish(&reply.text);
    let spans = &job.request.protected_spans;
    let boundaries = spans.iter().filter(|s| s.is_empty()).count();
    let required: Vec<_> = spans.iter().filter(|s| !s.is_empty()).collect();
    let protected = record.complete() && required.iter().all(|s| record.text.contains(s.as_str()));
    let han = record.text.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count();
    let refusal = ["无法翻译", "不能翻译", "无法提供", "抱歉", "<think>", "</think>"]
        .into_iter().find(|term| reply.text.contains(*term));
    let source = job.original.to_ascii_lowercase();
    let terms: Vec<_> = [("nearest neighbor", "近邻"), ("hierarchical", "层"),
        ("small world", "小世界"), ("graph", "图"), ("search", "搜索")]
        .into_iter().filter(|(en, _)| source.contains(*en))
        .map(|(en, zh)| (en, zh, record.text.contains(zh))).collect();
    let safe = !reply.text.contains('@');
    println!("{}", json!({
        "case":case, "page":job.page, "elapsed_ms":ms, "usage":reply.usage,
        "source":job.original, "raw":safe.then_some(&reply.text), "restored":safe.then_some(&record.text),
        "complete":record.complete(), "needs_review":record.needs_review, "refusal":refusal,
        "protected":required, "protected_ok":protected, "han_chars":han,
        "expected_internal_boundaries":boundaries, "mapped_internal_boundaries":record.sentence_boundaries.len(),
        "term_indicators":terms
    }));
    safe && protected && han > 0 && refusal.is_none() && !record.text.contains('⟦')
}

#[tokio::test]
#[ignore = "Requires explicit approval for RD_HNSW_PDF and local execution of RD_HYMT3_GGUF"]
async fn hnsw_local_translation() -> Result<()> {
    run(false).await
}

#[tokio::test]
#[ignore = "Same local model and original HNSW abstract with one matching glossary entry"]
async fn hnsw_glossary_comparison() -> Result<()> {
    run(true).await
}

async fn run(glossary_only: bool) -> Result<()> {
    let total = Instant::now();
    let pdf = selected("RD_HNSW_PDF")?;
    let model = selected("RD_HYMT3_GGUF")?;
    let worker = PdfWorker::new()?;
    let doc = worker.open(&pdf, Some(PAPER.parse()?), None)?;
    let page = worker.layout(doc.sha, 1)?;
    let cases = passages(&page, &worker.text(doc.sha, 1)?)?;
    let weights = Weights::inspect(&model)?;
    ensure!(TranslationPreset::HyMt3.matches(&weights), "not the pinned Tencent Hy-MT3 Q4_K_M release");
    let digest = weights.sha;
    let scope = Scope::default();
    let mut registry = Registry::default();
    let provider = registry.register(Provider::managed(weights, false)?)?;
    ensure!(provider.translation_only, "not a translation-only provider");
    registry.choose(Purpose::Translate, Some(scope.project_id), Some(ModelRoute {
        provider_id: provider.id,
        model_id: provider.models[0].clone(),
    }))?;
    let gateway = Gateway::new(registry, Credentials::default())?;
    let gate = Gate::default();
    let startup = Instant::now();
    let device = if std::env::var_os("RD_HNSW_CPU_ONLY").is_some() {
        rd_platform::InferenceDevice::CpuOnly
    } else {
        rd_platform::InferenceDevice::default()
    };
    let pending = gateway.prepare(provider.id, device, ManagedLaunch::DEFAULT_SLOTS)?;
    println!("{}", json!({"requested_device":format!("{device:?}")}));
    let launch = gate.stage(scope.clone(), Effect::Run(pending.launch().clone()));
    let permit = gate.decide(launch, Decision::Approve)?.context("launch refused")?;
    gateway.start(pending, permit, CancellationToken::new()).await?;
    let result: Result<_> = async {
        let route = gateway.resolve(Purpose::Translate, scope.project_id, None)?;
        ensure!(route.kind == ProviderKind::ManagedGguf && route.weights == Some(digest)
            && route.provider_id == provider.id && route.base_url.starts_with("http://127.0.0.1:"),
            "unverified local route");
        println!("{}", json!({"startup_ms":startup.elapsed().as_millis(), "paper_sha256":PAPER,
            "weights_sha256":TranslationPreset::HyMt3.item().sha256, "model":route.model_id}));
        if !glossary_only {
            let pages = (1..=doc.pages).map(|n| worker.layout(doc.sha, n)).collect::<rd_core::Result<Vec<_>>>()?;
            let cache = TranslationCache::default();
            let jobs = plan_translation(Selection {
                pages: &pages, current: 3, selected: None, extent: Extent::Document, cache: &cache,
            }, &route, &Glossary::new());
            let counts: Vec<_> = pages.iter().map(|page| jobs.iter().filter(|job| job.page == page.page).count()).collect();
            ensure!(doc.pages == 13 && jobs.first().is_some_and(|job| job.page == 3), "missing visible-page priority");
            for (layout, &n) in pages.iter().zip(&counts) {
                ensure!(n == layout.blocks.iter().filter(|b| b.translatable()).count(), "missing text on page {}", layout.page);
            }
            println!("{}", json!({"whole_document_passages":jobs.len(), "pages":counts, "inference_scope":"three samples"}));
        }
        if glossary_only {
            let glossary = Glossary::from([("approximate K-nearest neighbor search".into(), "近似 K 近邻搜索".into())]);
            let job = TranslationJob::new(&cases[1], 1, &route, &glossary);
            ensure!(job.terms.len() == 1, "glossary does not match the full abstract");
            let request = prepare_translation(&route, &job.request, &job.terms);
            let proposal = gate.stage(scope, Effect::Send(Disclosure {
                route, requests: vec![request], description: "HNSW p. 1: abstract + one glossary entry".into(),
            }));
            let calls = gate.decide(proposal, Decision::Approve)?.context("declined")?.into_calls()?;
            let [mut call]: [CallPermit; 1] = calls.try_into().map_err(|_| anyhow::anyhow!("expected one request"))?;
            CallPermit::pin_source(&pdf, doc.sha, [&mut call])?;
            let inference = Instant::now();
            let reply = translate(&gateway, call).await;
            if let Ok(text) = &reply.1 {
                let normalized = text.text.split_whitespace().collect::<String>();
                println!("{}", json!({"exact_glossary_match":normalized.contains("近似K近邻搜索")}));
            }
            return Ok((vec![job], vec![reply], inference.elapsed()));
        }
        let jobs = cases.each_ref().map(|block| TranslationJob::new(block, 1, &route, &Glossary::new()));
        ensure!(jobs[2].request.protected_spans.iter().any(|s| s.contains(|c: char| c.is_ascii_digit())),
            "numeric passage was not masked");
        let requests = jobs.iter().map(|job| prepare_translation(&route, &job.request, &job.terms)).collect();
        let disclosure = Effect::Send(Disclosure {
            route, requests, description: "HNSW p. 1: title, abstract and one introduction sentence".into(),
        });
        let rejected = gate.stage(scope.clone(), disclosure.clone());
        ensure!(gate.decide(rejected, Decision::Reject)?.is_none(), "refusal issued a permit");
        match gate.decide(rejected, Decision::Approve) {
            Err(error @ rd_core::DeskError::Denied(_)) => {
                println!("{}", json!({"refused_replay":error.to_string()}));
            }
            _ => anyhow::bail!("rejected disclosure did not deny replay"),
        }
        let send = gate.stage(scope, disclosure);
        let calls = gate.decide(send, Decision::Approve)?.context("disclosure refused")?.into_calls()?;
        let [mut title, mut full, mut sentence]: [CallPermit; 3] = calls.try_into()
            .map_err(|_| anyhow::anyhow!("missing or extra disclosure ticket"))?;
        let inference = Instant::now();
        CallPermit::pin_source(&pdf, doc.sha, [&mut title, &mut full])?;
        let (a, b) = tokio::join!(translate(&gateway, title), translate(&gateway, full));
        let preflight = Instant::now();
        let c = match CallPermit::pin_source(&pdf, doc.sha, [&mut sentence]) {
            Ok(()) => translate(&gateway, sentence).await,
            Err(error) => (preflight.elapsed().as_millis(), Err(error)),
        };
        Ok((Vec::from(jobs), vec![a, b, c], inference.elapsed()))
    }.await;
    let stopped = gateway.stop(provider.id).await;
    let (jobs, replies, elapsed) = result?;
    let mut passed = 0;
    let i = usize::from(!glossary_only);
    if let Ok(reply) = &replies[i].1 {
        let record = jobs[i].finish(&reply.text);
        let block = &cases[1];
        let para = record_ranges(block, &record, &page.paragraph(block));
        ensure!(para == [0..record.text.trim_end().len()], "incomplete paragraph selection");
        let glyphs = &block.lines[0].glyphs;
        let selected = page.select(center(glyphs[0].bounds), center(glyphs[4].bounds), SelectMode::Text)
            .context("abstract selection failed")?;
        let ranges = record_ranges(block, &record, &selected);
        ensure!(ranges.len() == 1 && ranges[0].start == 0 && ranges[0].end < record.text.len(), "sentence and paragraph ranges are identical");
        println!("{}", json!({"selected_translation":&record.text[ranges[0].clone()], "selected_paragraph_bytes":para[0].len()}));
    }
    let labels = if glossary_only { &["abstract_glossary"][..] } else { &CASES[..] };
    for ((case, job), reply) in labels.iter().zip(&jobs).zip(replies) {
        passed += usize::from(report(case, job, reply));
    }
    println!("{}", json!({"accepted":passed, "requests":labels.len(), "batch_ms":elapsed.as_millis(),
        "total_ms":total.elapsed().as_millis(), "stopped":gateway.active().is_none()}));
    stopped?;
    ensure!(gateway.active().is_none(), "managed server still active");
    ensure!(passed == labels.len(), "one or more real replies failed acceptance; see per-case results");
    Ok(())
}
