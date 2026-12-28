//! Local, read-only retrieval from the selected catalog versions. No edited reader
//! layout, project annotation, translated page or model-generated text is a source.
mod caption;
mod expansion;
mod rank;
#[cfg(test)]
mod tests;

#[cfg(test)]
use rank::compact;
use rank::{Query, Rank};
use rd_core::{tr, trf, DeskError, PaperId, Result, Revision, Source, WorkspaceId};
use rd_reader::{DocumentInfo, PageLayout, PdfWorker};
use std::{collections::HashMap, path::PathBuf};
use tokio_util::sync::CancellationToken;

const MAX_PASSAGES: usize = 12;
const MAX_CHARS: usize = 7000 / MAX_PASSAGES;

/// A catalog selection authorized by the caller. The path never becomes evidence.
pub(crate) struct Document {
    pub id: PaperId,
    pub path: PathBuf,
    pub sha: Revision,
}

/// An original PDF excerpt or a versioned Markdown span. Notes have no synthetic paper ID.
#[derive(Clone)]
pub(crate) struct Passage {
    pub paper: Option<PaperId>,
    pub source: Source,
    pub text: String,
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(DeskError::Cancelled)
    } else {
        Ok(())
    }
}

/// A local lexical filter for a caller-selected metadata scope. It does not read PDFs.
pub(crate) struct MetadataQuery {
    query: Query,
    pub(super) terms: Vec<String>,
}

impl MetadataQuery {
    pub(crate) fn new(question: &str) -> Self {
        let mut query = Query::new(question);
        // Exact terms gate relevance; cues only re-score gated text.
        let terms = query.index_terms(question);
        expansion::cue(&mut query, question);
        Self { query, terms }
    }

    /// Higher scores indicate stronger matches. No title or position fallback.
    pub(crate) fn score(&self, text: &str) -> Option<i64> {
        self.query
            .relevant(text, &self.terms)
            .then(|| self.query.rank(text, 1, 1).metadata_score())
    }
}

/// Only verified native passages leave the local retrieval layer.
pub(crate) struct Retrieval {
    pub passages: Vec<Passage>,
    /// Distinct authorized revisions with at least one native indexed page.
    pub indexed: usize,
    /// Distinct lexical matches before shortlisting and native layout verification.
    pub candidates: usize,
    /// Number of shortlisted page hits considered for layout verification.
    pub pages: usize,
}

/// Blocking. Rank within the authorized PDF versions before opening any files.
/// Partial coverage is reported; no match is never replaced by an unrelated sample.
pub(crate) fn indexed(
    store: &rd_store::Store,
    workspace: WorkspaceId,
    documents: Vec<Document>,
    query: &str,
    cancel: &CancellationToken,
) -> Result<Retrieval> {
    check(cancel)?;
    let question = query.trim();
    if documents.is_empty() || question.is_empty() || question.contains('\0') {
        return Err(DeskError::Invalid(
            tr!(
                "Enter a question and select a scope containing PDFs.",
                "请输入问题，并选择包含 PDF 原文的范围。"
            )
            .into(),
        ));
    }
    let mut query = Query::new(question);
    let terms = query.index_terms(question);
    expansion::cue(&mut query, question);
    if terms.is_empty() {
        return Err(DeskError::Invalid(
            tr!(
                "Include a specific term, method name or figure/table number from the PDF.",
                "请给出原文中的关键词、方法名或图表编号。"
            )
            .into(),
        ));
    }
    let mut papers = HashMap::with_capacity(documents.len());
    for document in documents {
        check(cancel)?;
        papers.entry(document.sha).or_insert(document);
    }
    let allowed: Vec<_> = papers.keys().copied().collect();
    let scope = super::search_scope(&format!("{workspace}/library"));
    let search = |words: &[String]| {
        let token = cancel.clone();
        store.native_pages(
            &scope,
            &allowed,
            words,
            MAX_PASSAGES,
            MAX_PASSAGES.div_ceil(allowed.len()).max(3),
            move || token.is_cancelled(),
        )
    };
    // Keep expanded English searches on the trigram fast path. Only if that
    // finds nothing, look up literal two-character terms from the question.
    let (long, short): (Vec<_>, Vec<_>) =
        terms.into_iter().partition(|s| s.chars().nth(2).is_some());
    // Owned last-searched terms: the fallback partitions below are scoped
    // to this block and moved in, so no pre-sized empty vectors are needed.
    let mut searched: Vec<String> = if long.is_empty() {
        short.clone()
    } else {
        long.clone()
    };
    let mut hits = search(&searched)?;
    if hits.indexed != 0 && hits.candidates == 0 && !long.is_empty() && !short.is_empty() {
        searched = short.clone();
        hits = search(&searched)?;
    }
    // Exact terms keep priority. Only a zero-hit exact search widens to the
    // bounded corpus cues; opened pages are still verified against native text.
    if hits.indexed != 0 && hits.candidates == 0 {
        let tried: Vec<String> = long.iter().chain(&short).cloned().collect();
        let cues = expansion::fallback_terms(question, &tried);
        let (cue_long, cue_short): (Vec<_>, Vec<_>) =
            cues.into_iter().partition(|s| s.chars().nth(2).is_some());
        if !cue_long.is_empty() {
            searched = cue_long;
            hits = search(&searched)?;
        }
        if hits.candidates == 0 && !cue_short.is_empty() {
            searched = cue_short;
            hits = search(&searched)?;
        }
    }
    // Distinctive mechanism terms that identifier-led exact terms dropped
    // get a second, bounded shortlist pass. `searched` stays the relevance
    // gate at layout verification, so supplement pages must still contain
    // an exact term; the merge caps additions per document and distinct
    // documents, keeping PDF opens and layouts bounded as before.
    if hits.candidates > 0 {
        let base_all: Vec<String> = long.iter().chain(&short).cloned().collect();
        let mechanism = query.mechanism_terms(question, &base_all);
        if !mechanism.is_empty() {
            check(cancel)?;
            let (mech_long, mech_short): (Vec<_>, Vec<_>) = mechanism
                .into_iter()
                .partition(|s| s.chars().nth(2).is_some());
            let mut supplement: Vec<(Revision, u32)> = Vec::new();
            if !mech_long.is_empty() {
                supplement.extend(search(&mech_long)?.pages);
            }
            if !mech_short.is_empty() {
                supplement.extend(search(&mech_short)?.pages);
            }
            if !supplement.is_empty() {
                hits.pages = rank::merge_pages(&hits.pages, &supplement, MAX_PASSAGES);
            }
        }
    }
    check(cancel)?;
    if hits.indexed == 0 {
        return Err(DeskError::Missing(tr!(
            "No native PDF text indexed in this scope yet. Wait for indexing or choose a text-based PDF.",
            "此范围暂未索引到 PDF 原文文字，请等待索引或选择含文字的 PDF。"
        ).into()));
    }
    let missing = || {
        DeskError::Missing(trf!(
        "No matching, citable text found on indexed native pages ({}/{} PDFs have text indexed). Try an original term or wait for indexing.",
        "已索引的原文页中未找到匹配且可定位的文字（{} / {} 份 PDF 已有文字索引）。请换用原文术语或等待索引。",
        hits.indexed, allowed.len()
    ))
    };
    if hits.pages.is_empty() {
        return Err(missing());
    }

    let worker = PdfWorker::new()?;
    let mut groups = Vec::new();
    for pages in hits.pages.chunk_by(|a, b| a.0 == b.0) {
        check(cancel)?;
        let paper = &papers[&pages[0].0];
        // Always hash the current file, even if the reader already has a cached layout.
        let doc = worker.open(&paper.path, Some(paper.sha), None)?;
        let mut pool = Vec::new();
        for &(_, n) in pages {
            check(cancel)?;
            if n > doc.pages {
                continue;
            }
            let layout = worker.layout(doc.sha, n)?;
            check(cancel)?;
            collect(&mut pool, paper.id, &layout, doc.pages, &query);
        }
        pool.retain(|(_, p)| query.relevant(&p.text, &searched));
        if !pool.is_empty() {
            groups.push(rank::top_passages(pool));
        }
    }
    check(cancel)?;
    if groups.is_empty() {
        return Err(missing());
    }
    Ok(Retrieval {
        passages: interleave(groups),
        indexed: hits.indexed,
        candidates: hits.candidates,
        pages: hits.pages.len(),
    })
}

/// Blocking. Return at least one grounded excerpt per selected paper or fail
/// the entire selection, including when any PDF no longer matches its digest.
pub(crate) fn retrieve(
    papers: Vec<Document>,
    query: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Passage>> {
    check(cancel)?;
    if query.trim().is_empty()
        || !(1..=MAX_PASSAGES).contains(&papers.len())
        || papers
            .iter()
            .enumerate()
            .any(|(i, p)| papers[..i].iter().any(|other| other.id == p.id))
    {
        return Err(DeskError::Invalid(trf!(
            "Enter a question and select 1–{} distinct papers with PDFs.",
            "请输入问题，并选择 1 至 {} 篇不同的有原文论文。",
            MAX_PASSAGES
        )));
    }
    let task = query;
    let mut query = Query::new(task);
    expansion::cue(&mut query, task);
    let worker = PdfWorker::new()?;
    let layout_limit = 3 + MAX_PASSAGES.div_ceil(papers.len());
    let mut groups = Vec::with_capacity(papers.len());
    for (i, paper) in papers.into_iter().enumerate() {
        check(cancel)?;
        let doc = worker.open(&paper.path, Some(paper.sha), None)?;
        let mut pool = Vec::new();
        for n in pages(&worker, &doc, &query, layout_limit, cancel)? {
            check(cancel)?;
            let layout = worker.layout(doc.sha, n)?;
            check(cancel)?;
            collect(&mut pool, paper.id, &layout, doc.pages, &query);
        }
        check(cancel)?;
        groups.push(ranked(pool, i + 1)?);
    }
    check(cancel)?;
    Ok(interleave(groups))
}

// Native text is cheap compared with glyph geometry. On long documents scan
// evenly across the entire page range and request geometry only for finalists.
fn pages(
    worker: &PdfWorker,
    doc: &DocumentInfo,
    query: &Query,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u32>> {
    if doc.pages as usize <= limit {
        return Ok((1..=doc.pages).collect());
    }
    let count = doc.pages.min(limit as u32 * 8);
    let mut pool = Vec::with_capacity(count as usize);
    for i in 0..count {
        check(cancel)?;
        let n = 1 + (u64::from(i) * u64::from(doc.pages - 1) / u64::from(count - 1)) as u32;
        let text = worker.text(doc.sha, n)?;
        if text.chars().any(char::is_alphabetic) {
            pool.push((query.rank(&text, n, doc.pages), n));
        }
    }
    let mut selected = rank::select(pool, limit, |a, b| a == b);
    selected.sort_unstable();
    Ok(selected)
}

fn collect(
    pool: &mut Vec<(Rank, Passage)>,
    paper: PaperId,
    layout: &PageLayout,
    pages: u32,
    query: &Query,
) {
    for run in rd_reader::reflow::evidence_lines(layout) {
        if run[0]
            .text
            .strip_prefix('[')
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        {
            continue;
        }
        let mut rest = run.as_slice();
        while !rest.is_empty() {
            // Split long paragraphs on complete lines, never prefix-truncate an
            // entire block and leave the unrelated tail highlighted.
            let mut chars = 0;
            let mut count = 0;
            let mut sentence_end = 0;
            for line in rest {
                if count != 0 && query.captions.boundary(&line.text) {
                    break;
                }
                let len = line.glyphs.len() + usize::from(count != 0);
                if chars + len > MAX_CHARS {
                    break;
                }
                chars += len;
                count += 1;
                if line
                    .text
                    .trim_end()
                    .ends_with(['.', '!', '?', '。', '！', '？'])
                {
                    sentence_end = count;
                }
            }
            if count < rest.len() && sentence_end > 0 {
                count = sentence_end;
            }
            if count == 0 {
                // A single oversized line still has exact native glyph geometry.
                for part in rest[0].glyphs.chunks(MAX_CHARS) {
                    let boxes = part.iter().map(|g| g.bounds).collect();
                    add(pool, paper, layout, pages, query, boxes);
                }
                rest = &rest[1..];
            } else {
                let (lines, tail) = rest.split_at(count);
                rest = tail;
                let boxes = lines.iter().map(|line| line.bounds).collect();
                add(pool, paper, layout, pages, query, boxes);
            }
        }
    }
}

fn add(
    pool: &mut Vec<(Rank, Passage)>,
    paper: PaperId,
    layout: &PageLayout,
    pages: u32,
    query: &Query,
    boxes: Vec<rd_core::Rect10000>,
) {
    // Use exactly the reader's source-jump text, including discretionary hyphens.
    let Some(anchor) = layout.at_boxes(boxes) else {
        return;
    };
    let text = anchor.excerpt;
    if anchor.needs_review
        || text.chars().count() > MAX_CHARS
        || (text.chars().filter(|c| c.is_alphabetic()).nth(9).is_none()
            && !query.captions.matches(&text))
    {
        return;
    }
    // Keyword lists are bibliographic clues. They are not native passage evidence.
    if ["Index Terms", "Key words", "Keywords", "关键词", "关键字"]
        .iter()
        .any(|prefix| {
            text.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                && text[prefix.len()..]
                    .trim_start()
                    .starts_with([':', '：', '—', '–', '-'])
        })
    {
        return;
    }
    let score = query.rank(&text, layout.page, pages);
    let source = Source::Pdf {
        sha: layout.sha,
        page: layout.page,
        boxes: anchor.boxes,
    };
    pool.push((
        score,
        Passage {
            paper: Some(paper),
            source,
            text,
        },
    ));
}

fn ranked(pool: Vec<(Rank, Passage)>, number: usize) -> Result<Vec<Passage>> {
    if pool.is_empty() {
        return Err(DeskError::Missing(trf!(
            "No citable text on the sampled pages of PDF #{}. Select a text-based PDF or remove it.",
            "第 {} 篇 PDF 的抽样页中没有可定位的文字，请选择含文字的原件或取消选择该篇。", number
        )));
    }
    Ok(rank::top_passages(pool))
}

fn interleave(groups: Vec<Vec<Passage>>) -> Vec<Passage> {
    let mut groups: Vec<_> = groups.into_iter().map(Vec::into_iter).collect();
    let mut out = Vec::with_capacity(MAX_PASSAGES);
    while out.len() < MAX_PASSAGES {
        let before = out.len();
        out.extend(
            groups
                .iter_mut()
                .filter_map(Iterator::next)
                .take(MAX_PASSAGES - before),
        );
        if out.len() == before {
            break;
        }
    }
    out
}
