//! Apply metadata before retrieval; only ranked, verified passages compete for the final budget.
use super::{noted, passages::Passage};
use crate::{desk::Desk, flow::focus::Filter};
use rd_core::{tr, trf, DeskError, Result, Source};
use rd_library::Catalog;
use std::sync::Arc;

pub(crate) fn excluded() -> DeskError {
    DeskError::Missing(
        tr!(
        "No matching sources. Change the filter or remove an attachment outside the current scope.",
        "当前范围内没有匹配资料。请调整筛选，或移除范围外的附件。"
    )
        .into(),
    )
}

pub(crate) fn over_budget(limit: usize) -> DeskError {
    DeskError::Invalid(trf!(
        "The selected papers require more than {limit} excerpts. Raise the limit or choose fewer papers.",
        "所选论文需要超过 {limit} 条片段。请调高上限或减少所选论文。"
    ))
}

pub(crate) fn note_scope(
    cx: &Desk,
    catalog: &Arc<Catalog>,
    filter: &Filter,
) -> Result<noted::Scope> {
    let scope = noted::Scope::capture(cx, Arc::clone(catalog))?;
    if !filter.active() {
        return Ok(scope);
    }
    let allowed = catalog
        .notes
        .iter()
        .filter(|n| filter.note(n))
        .map(|n| n.id)
        .collect();
    Ok(scope.restrict(Arc::new(allowed)))
}

/// Take a prefix of each ranked channel. Reserve at least one PDF excerpt per explicitly
/// attached paper. Unused slots always go back to the other channel, without a second query.
pub(crate) fn combine(
    mut pdf: Vec<Passage>,
    mut notes: Vec<Passage>,
    limit: usize,
    attached: usize,
) -> Result<Vec<Passage>> {
    if attached > limit {
        return Err(over_budget(limit));
    }
    let keep_pdf = pdf.len().min(
        limit
            .saturating_sub(notes.len())
            .max(limit.div_ceil(2))
            .max(attached),
    );
    pdf.truncate(keep_pdf);
    notes.truncate(limit - keep_pdf);
    if notes.is_empty() {
        return Ok(pdf);
    }
    if pdf.is_empty() {
        return Ok(notes);
    }
    let mut selected = Vec::with_capacity(pdf.len() + notes.len());
    let mut notes = notes.into_iter();
    for passage in pdf {
        selected.push(passage);
        if let Some(note) = notes.next() {
            selected.push(note);
        }
    }
    selected.extend(notes);
    Ok(selected)
}

pub(crate) fn receipt(items: &[Passage], limit: usize) -> String {
    let pdf = items
        .iter()
        .filter(|p| matches!(p.source, Source::Pdf { .. }))
        .count();
    let notes = items.len() - pdf;
    let chars = items.iter().map(|p| p.text.chars().count()).sum::<usize>();
    trf!(
        "Excerpts: {} / {limit} · PDF {pdf} · Notes {notes} · {chars} characters",
        "片段 {} / {limit} · 原文 {pdf} · 笔记 {notes} · {chars} 字符",
        items.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::{FileRef, LineSpan, RelPath, Revision, RootId};

    #[test]
    fn mixed_results_keep_both_channels_within_the_same_cap() {
        let sha = Revision::of(b"test");
        let pdf = Passage {
            paper: Some(rd_core::PaperId::new()),
            source: Source::Pdf {
                sha,
                page: 1,
                boxes: vec![],
            },
            text: "paper".into(),
        };
        let note = Passage {
            paper: None,
            source: Source::Text {
                file: FileRef {
                    root: RootId::new(),
                    path: RelPath::new("研究概念/memory.md").unwrap(),
                },
                sha,
                lines: LineSpan { start: 1, end: 1 },
            },
            text: "note".into(),
        };
        let run = |p, n, explicit| {
            combine(vec![pdf.clone(); p], vec![note.clone(); n], 3, explicit)
                .map(|v| v.into_iter().map(|p| p.text).collect::<Vec<_>>())
        };
        assert_eq!(run(9, 7, 0).unwrap(), ["paper", "note", "paper"]);
        assert_eq!(run(1, 7, 0).unwrap(), ["paper", "note", "note"]);
        assert_eq!(run(5, 0, 0).unwrap(), ["paper"; 3]);
        assert_eq!(run(3, 9, 3).unwrap(), ["paper"; 3]);
        assert!(run(4, 9, 4).is_err());
    }
}
