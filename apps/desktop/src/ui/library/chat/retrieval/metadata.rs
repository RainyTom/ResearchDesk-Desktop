//! Metadata-only ranking for the library chat pool. The catalog stays the
//! authority for scope; the shared evidence index only reorders identities.
#[cfg(test)]
mod tests;

use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};

/// Ranked catalog identities plus short match cues. Snippets from the index
/// are deliberately not carried: a detached fragment is not evidence here.
pub(super) struct MetadataPick {
    pub(super) papers: Vec<Snapshot>,
    pub(super) reasons: Vec<(PaperId, String)>,
    pub(super) matches: usize,
    pub(super) total: usize,
    /// Papers supplied by the evidence index, before catalog supplementation.
    pub(super) indexed: usize,
}

fn cue(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(160).collect()
}

/// Rank included papers by the evidence index first, then supplement only a
/// partial or cold index from the catalog scan. `allowed`, project and the
/// focus filter gate both channels before any per-request cap is applied.
pub(super) fn ranked_metadata(
    catalog: &[Paper],
    titles: &HashMap<PaperId, String>,
    index: Option<&rd_library::EvidenceIndex>,
    question: &str,
    allowed: Option<&HashSet<PaperId>>,
    project: Option<ProjectId>,
    filter: &crate::flow::focus::Filter,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<MetadataPick> {
    let includes = |p: &Paper| {
        allowed.is_none_or(|ids| ids.contains(&p.id))
            && project.is_none_or(|id| p.projects.contains(&id))
            && filter.paper(p)
    };
    let positions: HashMap<PaperId, usize> = catalog
        .iter()
        .enumerate()
        .filter(|(_, p)| includes(p))
        .map(|(i, p)| (p.id, i))
        .collect();
    let total = positions.len();
    let snapshot = |id: PaperId| Snapshot::of(&catalog[positions[&id]], titles.get(&id));

    let mut ordered: Vec<PaperId> = Vec::new();
    let mut reasons: Vec<(PaperId, String)> = Vec::new();
    let mut indexed = 0usize;
    if let Some(index) = index {
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        let mut query = rd_library::LibraryQuery {
            text: question.to_owned(),
            project,
            retrieval: rd_library::RetrievalMode::Reranked,
            ..Default::default()
        };
        if filter.active() {
            query.status = filter.status;
            query.venue.clone_from(&filter.venue);
            query.tag.clone_from(&filter.tag);
            query.folder.clone_from(&filter.folder);
            query.has_pdf = filter.pdf_only;
            if !filter.start.is_empty() && filter.start == filter.end {
                query.year.clone_from(&filter.start);
            }
        }
        // The exact intersected subset (explicit mentions, project and every
        // focus facet, including title terms and year ranges the query cannot
        // express) gates the index before its top-k, so no post-filter can
        // shrink the result below the cap and no over-request is needed.
        let scoped: HashSet<PaperId> = positions.keys().copied().collect();
        for hit in index.search(&query, Some(&scoped), limit) {
            if cancel.is_cancelled() {
                return Err(DeskError::Cancelled);
            }
            // The index snippet is ignored on purpose; only the identity and
            // its short reason cue cross into the chat pool.
            if positions.contains_key(&hit.id) && !ordered.contains(&hit.id) {
                ordered.push(hit.id);
                indexed += 1;
                if !hit.reason.trim().is_empty() {
                    reasons.push((hit.id, cue(&hit.reason)));
                }
            }
        }
        ordered.truncate(limit);
        reasons.retain(|(id, _)| ordered.contains(id));
    }

    let mut matches = indexed;
    if ordered.len() < limit {
        // Cold or partial index: supplement from the authoritative catalog.
        // Papers the index already supplied keep their rank and are not
        // counted twice.
        let probe = passages::MetadataQuery::new(question);
        let mut best = BinaryHeap::new();
        let mut fields = String::new();
        for (i, p) in catalog.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(DeskError::Cancelled);
            }
            if !positions.contains_key(&p.id) || ordered.contains(&p.id) {
                continue;
            }
            fields.clear();
            for value in [
                &p.meta.title,
                &p.meta.authors,
                &p.meta.venue,
                &p.meta.year,
                &p.meta.doi,
                &p.meta.arxiv,
            ]
            .into_iter()
            .chain(titles.get(&p.id))
            .chain(&p.tags)
            .chain(&p.folders)
            {
                if !value.is_empty() {
                    fields.push_str(value);
                    fields.push(' ');
                }
            }
            if let Some(score) = probe.score(&fields) {
                matches += 1;
                best.push(Reverse((score, Reverse(i))));
                if best.len() > limit - ordered.len() {
                    best.pop();
                }
            }
        }
        for Reverse((_, Reverse(i))) in best.into_sorted_vec() {
            ordered.push(catalog[i].id);
        }
    }

    Ok(MetadataPick {
        papers: ordered.iter().map(|&id| snapshot(id)).collect(),
        reasons,
        matches,
        total,
        indexed,
    })
}
