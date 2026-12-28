use super::*;
use image::{ImageEncoder, codecs::png::PngEncoder};
use rd_platform::{Permit, Roots};
use std::{fs::File, io::Write};
use tempfile::TempDir;

pub(crate) struct Review {
    pub effect: Effect,
    action: Approved,
}

enum Approved {
    Translate {
        jobs: Vec<TranslationJob>,
        route: RouteSnapshot,
        pages: PageSet,
    },
    Ocr {
        dir: TempDir,
        file: SourceFile,
        page: u32,
        width: u32,
        height: u32,
        digest: Revision,
    },
    Export {
        dir: TempDir,
        file: SourceFile,
        target: PathBuf,
    },
}

impl Review {
    pub fn ocr_page(&self) -> Option<u32> {
        match &self.action {
            Approved::Ocr { page, .. } => Some(*page),
            _ => None,
        }
    }

    pub fn valid(&self, cx: &Desk, terms: &Glossary, target: TargetLanguage) -> bool {
        match &self.action {
            Approved::Translate {
                route,
                pages,
                ..
            } => {
                *terms == pages.terms
                    && pages.cache.language() == target
                    && resolve(cx).is_ok_and(|r| r == *route)
            }
            _ => true,
        }
    }

    pub fn count(&self) -> usize {
        match &self.action {
            Approved::Translate { jobs, .. } => jobs.len(),
            _ => 1,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ExportFormat {
    BilingualMarkdown,
    TranslatedPdf,
}

fn typeset_pdf(job: &Job, pages: &PageSet, output: &mut impl Write) -> Result<String> {
    let target = pages.cache.language();
    let font = reflow::Typeface::load()?;
    let worker = &pages.file.worker;
    let sha = pages.file.doc.sha;
    let mut sheets = Vec::with_capacity(pages.file.doc.pages as usize);
    let partial = std::cell::Cell::new(false);
    for n in 1..=pages.file.doc.pages {
        job.live()?;
        let layout = pages.layout(n)?;
        let aspect = worker.aspect(sha, n, BASE_WIDTH)?;
        sheets.extend(reflow::compose(&layout, aspect, font, |block| {
            let text = pages.translated(block).map(|record| record.text.as_str());
            if text.is_none() && block.translatable() {
                partial.set(true);
            }
            text
        }));
    }
    if !sheets.iter().flat_map(|s| &s.lines).any(|line| line.translated) {
        return Err(DeskError::Missing(tr!(
            "Translate the paper before exporting a translated PDF.",
            "请先翻译论文，再导出译文 PDF。"
        ).into()));
    }
    job.live()?;
    chinese_pdf::write_pdf(output, &sheets, font, target, |n| {
        job.live()?;
        worker.render_page(sha, n, BASE_WIDTH)
    })?;
    job.live()?;
    Ok(target.filename(partial.get()))
}

pub(crate) struct Batch {
    pub current: u32,
    pub selected: Option<BlockId>,
    pub extent: Extent,
    pub force: bool,
}

impl Job {
    pub fn prepare_translation(&self, engine: Engine, mut pages: PageSet, batch: Batch) {
        self.blocking(move |job| {
            let route = pages.route.clone().ok_or_else(||DeskError::Missing(tr!("Set up a translation model first.", "请先设置翻译模型").into()))?;
            let file = &pages.file;
            file.verify()?;
            translation::refresh(
                &file.translation_commits, &mut pages.cache, &file.store, &file.private,
            )?;
            let mut jobs = Vec::new();
            let mut used = Vec::new();
            let current = batch.current;
            let full = batch.extent == Extent::Document;
            let mut empty = TranslationCache::default();
            let target = pages.cache.language();
            empty.set_language(target);
            let cache = if batch.force { &empty } else { &pages.cache };
            let mut has_text = false;
            // One approval, one bounded queue. Visiting the visible page first only changes priority.
            let rest = (1..=if full { file.doc.pages } else { 0 }).filter(|&n| n != current);
            for (i, n) in std::iter::once(current).chain(rest).enumerate() {
                job.live()?;
                let page = pages.layout(n)?;
                has_text |= page.blocks.iter().any(Block::translatable);
                let ready = plan_translation(Selection {
                    pages: std::slice::from_ref(&page), current: n,
                    selected: batch.selected, extent: batch.extent, cache,
                }, &route, &pages.terms);
                if !ready.is_empty() {
                    used.push(n.to_string());
                    jobs.extend(ready);
                }
                if full { job.publish(Event::Prepared(i as u32 + 1, file.doc.pages))?; }
            }
            if jobs.is_empty() {
                return Ok(if has_text { Event::AlreadyTranslated } else {
                    Event::Done(tr!("No translatable text. Run OCR or mark a source region first.", "没有可译正文，请先识别扫描页或框选原文。").into())
                });
            }
            if let Some(id) = *job.promote.lock().expect("translation priority") {
                jobs.sort_by_key(|j| j.request.id!=id);
            }
            let requests = jobs.iter().map(|j|engine.translation_request(&route,&j.request,&j.terms)).collect();
            let description = trf!(
                "{} → {} · {} · {} pages in PDF {} · Pending pages: {}. Only the {} listed passages and matching glossary entries will be sent, not the file, paths, notes or chats.",
                "{} → {} · {} · 全文 {} 页 · PDF {} · 待译页：{}。仅发送以下 {} 段已保护原文及命中术语，不发送文件、路径、批注或聊天。",
                if full { tr!("Entire paper", "整篇翻译") } else { tr!("Selected passage", "选段") },
                target.label(), engine.label(&route), file.doc.pages, file.doc.sha,
                used.join(tr!(", ", "、")), jobs.len()
            );
            let effect = Effect::Send(Disclosure { route:route.clone(),requests,description });
            Ok(Event::Review(Box::new(Review { effect,action:Approved::Translate {
                jobs, route, pages,
            }})))
        });
    }

    pub fn prepare_ocr(&self, file: SourceFile, page: u32, exe: PathBuf) {
        self.blocking(move |_| {
            file.verify()?;
            let frame = file.worker.render_page(file.doc.sha, page, 2048)?;
            let dir = scratch(&file)?;
            let png = dir.path().join("page.png");
            let mut out = File::create_new(&png)?;
            PngEncoder::new(&mut out)
                .write_image(
                    &frame.rgba,
                    frame.width,
                    frame.height,
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|_| DeskError::Unavailable(tr!("Could not render the page for OCR.", "无法生成 OCR 用的单页图像").into()))?;
            out.sync_all()?;
            drop(out);
            let digest = Revision::file(&png)?;
            let effect = Effect::Run(Launch {
                exe,
                args: vec![
                    png.to_string_lossy().into_owned(),
                    "-".into(),
                    "-l".into(),
                    "eng".into(),
                    "tsv".into(),
                ],
                cwd: dir.path().to_owned(),
                env: Default::default(),
                timeout_s: 120,
            });
            Ok(Event::Review(Box::new(Review {
                effect,
                action: Approved::Ocr {
                    dir,
                    file,
                    page,
                    width: frame.width,
                    height: frame.height,
                    digest,
                },
            })))
        });
    }

    pub fn prepare_export(&self, pages: PageSet, target: PathBuf, format: ExportFormat) {
        self.blocking(move |job| {
            pages.file.verify()?;
            let dir = scratch(&pages.file)?;
            let path = dir.path().join("document");
            let mut output = std::io::BufWriter::new(File::create_new(&path)?);
            let name = match format {
                ExportFormat::TranslatedPdf => typeset_pdf(job, &pages, &mut output)?,
                ExportFormat::BilingualMarkdown => {
                    job.markdown(&pages, &mut output)?;
                    "对照阅读.md".into()
                }
            };
            output.flush()?;
            drop(output);
            job.live()?;
            let digest = Revision::file(&path)?;
            let effect = Effect::Materialize(FileManifest {
                target: target.clone(),
                files: vec![(RelPath::new(name)?, path, digest)],
            });
            Ok(Event::Review(Box::new(Review {
                effect,
                action: Approved::Export { dir, file: pages.file, target },
            })))
        });
    }

    fn markdown(&self, pages: &PageSet, mut output: impl Write) -> Result<()> {
            writeln!(
                output,
                "# 对照阅读 · {}\n\nPDF SHA-256：`{}`\n",
                pages.cache.language().label(), pages.file.doc.sha
            )?;
            if let Some(route) = &pages.route {
                writeln!(
                    output,
                    "模型：{} · 配置版本 {}\n",
                    route.model_id, route.revision
                )?;
            }
            for n in 1..=pages.file.doc.pages {
                self.live()?;
                let layout = pages.layout(n)?;
                writeln!(output, "## 第 {n} 页\n")?;
                if layout.blocks.is_empty() {
                    writeln!(output, "扫描页 · 未识别文字\n")?;
                }
                for block in &layout.blocks {
                    let label = match block.kind {
                        BlockKind::Ocr => "OCR 待核",
                        BlockKind::Manual => "手录",
                        _ => "原文",
                    };
                    writeln!(output, "**{label}**\n\n{}\n", block.text)?;
                    if block.translatable() {
                        if let Some(record) = pages.translated(block) {
                            let version = if record.manual_version > 0 {
                                format!(" · 人工校译 v{}", record.manual_version)
                            } else {
                                String::new()
                            };
                            writeln!(output, "**译文{version}**\n\n{}\n", record.text)?;
                        } else {
                            writeln!(output, "未译或需核对\n")?;
                        }
                    }
                }
            }
            Ok(())
    }

    /// Only a user-started, nonempty managed translation can reach this path. The
    /// preflight profile deliberately has no server endpoint: the lease supplies it.
    pub fn execute_local(&self, review: Review, engine: Engine, gate: Arc<rd_platform::Gate>) {
        let job = self.clone();
        self.runtime.spawn(async move {
            let result = job.run_local(review, engine, &gate).await;
            job.send(result).await;
        });
    }

    async fn run_local(&self, review: Review, engine: Engine, gate: &rd_platform::Gate) -> Result<Event> {
        let Approved::Translate { mut jobs, route, mut pages } = review.action else {
            return Err(DeskError::Cancelled);
        };
        let Effect::Send(mut batch) = review.effect else { return Err(DeskError::Cancelled) };
        if jobs.is_empty() || jobs.len() != batch.requests.len() || route != batch.route
            || route.kind != ProviderKind::ManagedGguf || route.weights.is_none()
            || !pages.file.authorizes(&self.scope, &pages.file.path, pages.file.doc.sha)
            || engine.translation_profile()? != route
        {
            return Err(DeskError::Cancelled);
        }
        self.live()?;
        let lease = engine.acquire_translation(&route, gate, self.scope.clone(), self.cancel.clone()).await?;
        let result = async {
            self.live()?;
            let live = lease.route();
            let mut bound = route.clone();
            bound.base_url.clone_from(&live.base_url);
            if &bound != live || engine.translation_profile()? != route { return Err(DeskError::Cancelled); }
            batch.route = bound.clone();
            pages.route = Some(bound.clone());
            for item in &mut jobs { item.key.route.clone_from(&bound); }
            let effect = Effect::Send(batch);
            let proposal = gate.stage(self.scope.clone(), effect.clone());
            let permit = gate.decide(proposal, Decision::Approve)?.ok_or(DeskError::Cancelled)?;
            self.send(Ok(Event::ModelReady)).await;
            translation::run_translation(self, permit, effect, Some(engine), jobs, pages).await
        }.await;
        lease.release().await;
        result
    }
    pub fn execute(&self, review: Review, permit: Permit, roots: Roots, engine: Option<Engine>) {
        match review.action {
            Approved::Translate {
                jobs,
                pages,
                ..
            } => {
                let job = self.clone();
                self.runtime.spawn(async move {
                    let result = translation::run_translation(
                        &job, permit, review.effect, engine, jobs, pages,
                    ).await;
                    job.send(result).await;
                });
            }
            Approved::Ocr {
                dir,
                file,
                page,
                width,
                height,
                digest,
            } => {
                let job = self.clone();
                self.runtime.spawn(async move {
                    let result =
                        run_ocr(&job, permit, dir, file, page, [width, height], digest).await;
                    job.send(result).await;
                });
            }
            Approved::Export { dir, file, target } => {
                self.blocking(move |_| {
                    file.verify()?;
                    roots.materialize(permit)?;
                    drop(dir);
                    Ok(Event::Done(trf!("Exported to {}", "已导出至 {}", target.display())))
                });
            }
        }
    }
}

fn scratch(file: &SourceFile) -> Result<TempDir> {
    Ok(tempfile::Builder::new()
        .prefix("Reader-")
        .tempdir_in(file.store.root())?)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| DeskError::Unavailable(tr!("Reader task interrupted. Try again.", "阅读后台任务中断，请重新提交").into()))?
}

mod translation;
#[cfg(test)]
mod manuscript;

async fn run_ocr(
    job: &Job,
    permit: Permit,
    dir: TempDir,
    file: SourceFile,
    page: u32,
    [width, height]: [u32; 2],
    digest: Revision,
) -> Result<Event> {
    let image = dir.path().join("page.png");
    let source = file.clone();
    blocking(move || {
        source.verify()?;
        if Revision::file(&image)? != digest {
            return Err(DeskError::Conflict(tr!("OCR input changed. Review it again.", "OCR 输入已变化，请重新确认").into()));
        }
        Ok(())
    })
    .await?;
    let (tx, mut rx) = mpsc::channel(32);
    let cancel = job.cancel.clone();
    let process = rd_platform::spawn_approved(permit, cancel.clone(), tx);
    let drain = async move {
        let mut data = Vec::new();
        while let Some(event) = rx.recv().await {
            if event.stream == Stream::Stdout {
                if data.len() + event.bytes.len() > 32 * 1024 * 1024 {
                    cancel.cancel();
                    return Err(DeskError::Invalid(tr!("OCR stopped because the output was too large.", "OCR 输出异常过大，已停止程序").into()));
                }
                data.extend_from_slice(&event.bytes);
            }
        }
        Ok(data)
    };
    let (exit, data) = tokio::join!(process, drain);
    let data = data?;
    if exit? != 0 {
        return Err(DeskError::Unavailable(
            tr!("OCR failed. Check Tesseract and the eng language pack.", "OCR 失败，请核对 Tesseract 与 eng 语言包").into(),
        ));
    }
    job.live()?;
    drop(dir);
    blocking(move || {
        let tsv = std::str::from_utf8(&data)
            .map_err(|_| DeskError::Protocol(tr!("OCR did not return UTF-8 text.", "OCR 未返回 UTF-8 文本").into()))?;
        let layout = parse_tsv(file.doc.sha, page, width, height, tsv)?;
        file.save_layout(&layout)?;
        Ok(Event::Edited(Arc::new(layout)))
    })
    .await
}
