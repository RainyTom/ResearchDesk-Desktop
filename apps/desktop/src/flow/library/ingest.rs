use crate::flow::scholar::{Accounts, Platform};
use rd_core::{DeskError, PaperId, Result, Revision, tr, trf};
use rd_library::{
    Candidate, Lookup, checked_doi, download_arxiv, inspect_pdf_with_title, lookup, parse_bibtex,
};
use rd_platform::open_local_file;
use rd_reader::{Block, BlockKind, PageLayout, PdfWorker};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempPath;
use tokio_util::sync::CancellationToken;

mod identifiers;

pub(crate) enum Intake {
    Pick(Option<PaperId>),
    PickPdf,
    PickBib,
    Drop(Vec<PathBuf>),
    Find(Lookup, String),
    Download(Candidate, Option<PaperId>),
    Zotero,
    /// One explicit, user-confirmed provider search. `generation` echoes back
    /// on the batch so the dialog can discard receipts from a request that a
    /// close, scope change or account change has since superseded.
    Discover {
        accounts: Accounts,
        platform: Platform,
        query: String,
        generation: u64,
        cancel: CancellationToken,
    },
}

pub(crate) enum Origin {
    Manual,
    Bib(PathBuf),
    Pdf(PathBuf),
    Arxiv,
    Crossref,
    Downloaded(TempPath),
    Zotero,
    OpenAlex,
    SemanticScholar,
    ZoteroWeb,
}

/// The review origin a discover provider's results are staged under.
pub(crate) fn origin_for(platform: Platform) -> Origin {
    match platform {
        Platform::OpenAlex => Origin::OpenAlex,
        Platform::SemanticScholar => Origin::SemanticScholar,
        Platform::Zotero => Origin::ZoteroWeb,
    }
}

impl Origin {
    pub fn label(&self) -> String {
        match self {
            Self::Manual => tr!("Manual entry", "手动录入").into(),
            Self::Arxiv => "arXiv · Atom".into(),
            Self::Crossref => "Crossref · DOI".into(),
            Self::Downloaded(_) => tr!("arXiv · PDF verified", "arXiv · 原文已校验").into(),
            Self::Zotero => tr!("Zotero", "Zotero").into(),
            Self::OpenAlex => "OpenAlex".into(),
            Self::SemanticScholar => "Semantic Scholar".into(),
            Self::ZoteroWeb => tr!("Zotero Web", "Zotero Web").into(),
            Self::Bib(path) | Self::Pdf(path) => path.display().to_string(),
        }
    }

    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::Pdf(path) => Some(path),
            Self::Downloaded(path) => Some(path),
            _ => None,
        }
    }
}

pub(crate) struct Input {
    pub item: Candidate,
    pub origin: Origin,
    pub target: Option<PaperId>,
    pub pages: u32,
}

impl Input {
    pub fn manual() -> Self {
        Self {
            item: Candidate::default(),
            origin: Origin::Manual,
            target: None,
            pages: 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct Batch {
    pub items: Vec<Input>,
    pub errors: Vec<String>,
    /// Echo of the discover generation that produced this batch; 0 for every
    /// other intake. The import dialog ignores a discover batch whose
    /// generation is no longer pending.
    pub generation: u64,
}

/// Validate and normalize one explicit discover query. The result is exactly
/// what will be sent — never seeded from notes, expanded or rewritten.
pub(crate) fn discover_query(raw: &str) -> Option<String> {
    let query = raw.trim();
    if query.is_empty()
        || query.chars().count() > 256
        || query.chars().any(|c| c.is_control())
    {
        return None;
    }
    Some(query.to_owned())
}

/// Hard cap on one discover request, matching the provider protocol limit.
pub(crate) const DISCOVER_LIMIT: usize = 20;

fn trusted_title(raw: &str) -> Option<String> {
    if raw.len() > 2048
        || raw.contains(['@', '\\', '\u{fffd}', '\u{200b}'])
        || raw.contains("://")
        || raw.chars().any(|c| {
            (c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    let title = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().filter(|c| c.is_alphabetic()).take(5).count() < 5
        || (title.is_ascii() && !title.contains(' '))
    {
        return None;
    }
    let lower = title.to_ascii_lowercase();
    if ["abstract", "arxiv:", "doi:", "microsoft ", "untitled", "preprint submitted"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || [".pdf", ".doc", ".docx", ".tex", ".pptx"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
    {
        return None;
    }
    Some(title)
}

// A heading spans the central gutter near the top. Score the smallest line so
// a drop cap or a single large glyph cannot promote a body paragraph.
fn heading_size(block: &Block) -> Option<f32> {
    if block.kind != BlockKind::Body
        || block.lines.len() > 5
        || block.lines.first()?.bounds.0[1] > 2800
        || !block.lines.iter().any(|line| {
            let [left, _, right, _] = line.bounds.0;
            left < 4000 && right > 6000
        })
    {
        return None;
    }
    let mut size = f32::INFINITY;
    for line in &block.lines {
        let mut total = 0.;
        let mut count = 0;
        for glyph in &line.glyphs {
            if glyph.ch.is_alphabetic() {
                total += glyph.size_pt;
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let average = total / count as f32;
        if !(14.0..=72.0).contains(&average) {
            return None;
        }
        size = size.min(average);
    }
    Some(size)
}

fn first_page(path: &Path, sha: Revision) -> Result<Arc<PageLayout>> {
    let worker = PdfWorker::new()?;
    let doc = worker.open(path, Some(sha), None)?;
    worker.layout(doc.sha, 1)
}

/// Use only immutable native page-one blocks, never saved reader edits, OCR or translations.
pub(super) fn original_title(path: &Path, sha: Revision) -> Result<Option<String>> {
    Ok(printed_heading(&first_page(path, sha)?.blocks))
}

fn printed_heading(blocks: &[Block]) -> Option<String> {
    let mut best = None;
    let mut largest = 0.;
    for block in blocks {
        if let Some(size) = heading_size(block)
            && size > largest
            && let Some(title) = trusted_title(&block.text)
        {
            best = Some(title);
            largest = size;
        }
    }
    best
}

fn load(path: PathBuf, target: Option<PaperId>) -> Result<Vec<Input>> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if extension.eq_ignore_ascii_case("pdf") {
        let (info, metadata) = inspect_pdf_with_title(&path)?;
        let page = match first_page(&path, info.sha) {
            Ok(page) => Some(page),
            Err(DeskError::Unavailable(_)) => None,
            Err(error) => return Err(error),
        };
        let blocks = page.as_ref().map_or(&[][..], |page| page.blocks.as_slice());
        let (doi, arxiv) = identifiers::extract(
            metadata.as_deref(),
            path.file_stem().and_then(|stem| stem.to_str()),
            blocks.iter().flat_map(|block| &block.lines),
        );
        let title = printed_heading(blocks)
            .or_else(|| metadata.as_deref().and_then(trusted_title))
            .unwrap_or_default();
        return Ok(vec![Input {
            origin: Origin::Pdf(path),
            target,
            pages: info.pages,
            item: Candidate {
                title,
                doi,
                arxiv,
                sha: Some(info.sha),
                ..Default::default()
            },
        }]);
    }
    if target.is_none() && extension.eq_ignore_ascii_case("bib") {
        let mut text = String::new();
        open_local_file(&path)?.read_to_string(&mut text)?;
        return Ok(parse_bibtex(&text)?
            .into_iter()
            .map(|item| Input {
                item,
                origin: Origin::Bib(path.clone()),
                target: None,
                pages: 0,
            })
            .collect());
    }
    Err(DeskError::Invalid(
        tr!("Select a PDF or BibTeX file.", "请选择 PDF 或 BibTeX 文件").into(),
    ))
}

fn choose_files(multiple: bool, filters: &[(&'static str, &[&str])]) -> Vec<PathBuf> {
    let dialog = filters
        .iter()
        .fold(rfd::FileDialog::new(), |dialog, (label, extensions)| {
            dialog.add_filter(*label, extensions)
        });
    if multiple {
        dialog.pick_files().unwrap_or_default()
    } else {
        dialog.pick_file().into_iter().collect()
    }
}

pub(crate) fn run(action: Intake) -> Result<Batch> {
    let mut batch = Batch::default();
    let (paths, target) = match action {
        Intake::Pick(target) => {
            let paths = if target.is_some() {
                choose_files(false, &[(tr!("Attach PDF", "关联原文"), &["pdf"])])
            } else {
                choose_files(
                    true,
                    &[(
                        tr!("Papers and bibliographies", "文献与书目"),
                        &["pdf", "bib"],
                    )],
                )
            };
            (paths, target)
        }
        Intake::PickPdf => (
            choose_files(
                true,
                &[(tr!("Papers (PDF)", "文献（PDF）"), &["pdf"])],
            ),
            None,
        ),
        Intake::PickBib => (
            choose_files(
                true,
                &[(
                    tr!("Bibliographies (BibTeX)", "书目（BibTeX）"),
                    &["bib"],
                )],
            ),
            None,
        ),
        Intake::Drop(paths) => (paths, None),
        Intake::Find(kind, query) => {
            let query = if kind == Lookup::Doi {
                match checked_doi(&query) {
                    Some(doi) => doi,
                    None => {
                        batch.errors.push(
                            tr!(
                                "Enter a valid DOI, such as 10.1234/example.",
                                "请输入有效的 DOI，如 10.1234/example。"
                            )
                            .into(),
                        );
                        return Ok(batch);
                    }
                }
            } else {
                query
            };
            let rows = lookup(kind, &query)?;
            batch.items = rows
                .into_iter()
                .map(|item| Input {
                    item,
                    target: None,
                    pages: 0,
                    origin: if kind == Lookup::Doi {
                        Origin::Crossref
                    } else {
                        Origin::Arxiv
                    },
                })
                .collect();
            if batch.items.is_empty() {
                batch.errors.push(
                    tr!(
                        "No matches. Try another identifier or enter the details manually.",
                        "未找到候选，可换用其他标识或手动填写。"
                    )
                    .into(),
                );
            }
            return Ok(batch);
        }
        Intake::Zotero => {
            let rows = rd_library::zotero_bibliography()?;
            batch.items = rows
                .into_iter()
                .map(|item| Input {
                    item,
                    origin: Origin::Zotero,
                    target: None,
                    pages: 0,
                })
                .collect();
            if batch.items.is_empty() {
                batch.errors.push(
                    tr!(
                        "No records found in Zotero. Add references in Zotero and try again, or enter the details manually.",
                        "未在 Zotero 中找到记录。请先在 Zotero 中添加文献后重试，或手动录入。"
                    )
                    .into(),
                );
            }
            return Ok(batch);
        }
        Intake::Discover {
            accounts,
            platform,
            query,
            generation,
            cancel,
        } => {
            batch.generation = generation;
            let Some(query) = discover_query(&query) else {
                batch.errors.push(
                    tr!(
                        "Enter a short search query first. Nothing was sent.",
                        "请先填写简短的查询内容，未发送任何内容。"
                    )
                    .into(),
                );
                return Ok(batch);
            };
            // A cancelled receipt stages nothing and never reaches the
            // provider; the dialog drops it by generation either way.
            if cancel.is_cancelled() {
                return Ok(batch);
            }
            // The provider search is a blocking call; this worker only ever
            // runs on a blocking thread (spawn_blocking), never on an async
            // worker, so calling it directly cannot deadlock the runtime.
            let rows = accounts.search(platform, &query, DISCOVER_LIMIT, &cancel);
            // Cancellation cannot recall a request already sent (the blocking
            // transport runs to its own timeout), but it truthfully stops
            // staging: a cancelled completion returns an empty batch that
            // still carries the generation, so the dialog's drain always
            // terminates. Every arm above also returns Ok(batch) — this
            // worker has no silent terminal path.
            match rows {
                Ok(rows) if !cancel.is_cancelled() => {
                    batch.items = rows
                        .into_iter()
                        .map(|item| Input {
                            item,
                            origin: origin_for(platform),
                            target: None,
                            pages: 0,
                        })
                        .collect();
                }
                Ok(_) => {}
                // Surface every other provider error (expired key, 429, …)
                // verbatim. There is no cross-service fallback.
                Err(error) if !cancel.is_cancelled() => {
                    batch.errors.push(error.to_string());
                }
                Err(_) => {}
            }
            if batch.items.is_empty() && batch.errors.is_empty() && !cancel.is_cancelled() {
                batch.errors.push(
                    tr!(
                        "No matches. Try another query or enter the details manually.",
                        "未找到候选，可换用其他查询或手动填写。"
                    )
                    .into(),
                );
            }
            return Ok(batch);
        }
        Intake::Download(mut item, target) => {
            let (file, info) = download_arxiv(&item.arxiv, &std::env::temp_dir())?;
            item.sha = Some(info.sha);
            batch.items.push(Input {
                item,
                origin: Origin::Downloaded(file),
                target,
                pages: info.pages,
            });
            return Ok(batch);
        }
    };
    for path in paths {
        let name = path.display().to_string();
        match load(path, target) {
            Ok(items) => batch.items.extend(items),
            Err(e) => batch.errors.push(trf!("{name}: {e}", "{name}：{e}")),
        }
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_title_prefers_the_printed_heading_and_rejects_a_bad_file() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-title-").tempdir()?;
        let path = dir.path().join("SVI.pdf");
        std::fs::write(&path, xtask::fixtures::paper_pdf())?;
        let item = load(path.clone(), None)?.pop().unwrap();
        assert_eq!(item.item.title, "Measuring recall in a small vector index");
        std::fs::write(&path, b"%PDF-1.7\nnot a document\n%%EOF")?;
        assert!(load(path, None).is_err());
        Ok(())
    }

    #[test]
    fn pdf_intake_keeps_an_exact_versioned_stem_without_replacing_the_heading() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-paper-id-").tempdir()?;
        let path = dir.path().join("2301.12345v2.pdf");
        std::fs::write(&path, xtask::fixtures::paper_pdf())?;
        let item = load(path, None)?.pop().unwrap().item;
        assert_eq!(item.arxiv, "2301.12345v2");
        assert_eq!(item.title, "Measuring recall in a small vector index");
        Ok(())
    }

    #[test]
    fn pdf_intake_indexes_the_exact_local_file_fingerprint_and_pages() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-pdf-index-").tempdir()?;
        let bytes = xtask::fixtures::paper_pdf();
        let path = dir.path().join("2301.12345v2.pdf");
        std::fs::write(&path, &bytes)?;
        let item = load(path, None)?.pop().unwrap();
        assert_eq!(item.pages, 3);
        assert_eq!(item.item.sha, Some(Revision::of(&bytes)));
        assert_eq!(item.item.arxiv, "2301.12345v2");
        Ok(())
    }

    #[test]
    fn doi_intake_rejects_anything_but_a_single_doi_before_any_lookup() {
        for query in [
            "https://doi.org/10.1234/Q?download=secret",
            "10.1234/Q and more",
            "https://user:pass@doi.org/10.1234/Q",
            "not-a-doi",
        ] {
            let batch = run(Intake::Find(Lookup::Doi, query.into())).unwrap();
            assert!(
                batch.items.is_empty() && !batch.errors.is_empty(),
                "{query}: {batch:?}",
                batch = batch.errors
            );
        }
    }

    #[test]
    fn discover_query_is_exact_short_and_locally_validated() {
        assert_eq!(
            discover_query("  vector index recall  ").as_deref(),
            Some("vector index recall")
        );
        assert_eq!(discover_query(""), None);
        assert_eq!(discover_query("   "), None);
        assert_eq!(discover_query("first line\nsecond"), None);
        assert_eq!(discover_query(&"词".repeat(257)), None);
        assert!(discover_query(&"词".repeat(256)).is_some());
    }

    #[test]
    fn discover_origins_stay_distinct_from_the_desktop_zotero_source() {
        assert_eq!(origin_for(Platform::OpenAlex).label(), "OpenAlex");
        assert_eq!(
            origin_for(Platform::SemanticScholar).label(),
            "Semantic Scholar"
        );
        let web = origin_for(Platform::Zotero).label();
        assert_eq!(web, "Zotero Web");
        assert_ne!(web, Origin::Zotero.label());
    }

    fn discover_intake(dir: &tempfile::TempDir, query: &str, cancelled: bool) -> Intake {
        let store = rd_store::Store::open(dir.path()).unwrap();
        let cancel = CancellationToken::new();
        if cancelled {
            cancel.cancel();
        }
        Intake::Discover {
            accounts: Accounts::new(&store),
            platform: Platform::OpenAlex,
            query: query.into(),
            generation: 7,
            cancel,
        }
    }

    #[test]
    fn discover_cancelled_before_send_stages_nothing_without_egress() {
        let dir = tempfile::Builder::new()
            .prefix("rd-discover-cancel-")
            .tempdir()
            .unwrap();
        let batch = run(discover_intake(&dir, "vector index", true)).unwrap();
        assert_eq!(batch.generation, 7);
        assert!(batch.items.is_empty() && batch.errors.is_empty());
    }

    #[test]
    fn discover_invalid_query_is_rejected_before_any_send() {
        let dir = tempfile::Builder::new()
            .prefix("rd-discover-invalid-")
            .tempdir()
            .unwrap();
        let batch = run(discover_intake(&dir, "  ", false)).unwrap();
        assert_eq!(batch.generation, 7);
        assert!(batch.items.is_empty() && !batch.errors.is_empty());
    }

    #[test]
    fn pdf_title_filters_metadata_before_using_it_as_a_fallback() {
        assert_eq!(
            trusted_title("  图索引方法\n与实验  ").as_deref(),
            Some("图索引方法 与实验")
        );
        for invalid in [
            "Untitled",
            "Microsoft Word - Conference Paper.docx",
            "arXiv:2204.12345v2 [cs.IR]",
            "https://example.org/a paper",
            "Abstract — This is a section, not the title.",
            "Author Name <author@example.org>",
            "A title with \u{202e}hidden controls",
            "Broken title\u{0}suffix",
        ] {
            assert_eq!(trusted_title(invalid), None);
        }
        assert!(trusted_title(&"Long title ".repeat(500)).is_none());
    }
}
