//! Display hints for raw PDF imports predating title extraction. Never update the paper itself.
use super::{Catalog, Field, Paper, PaperId, Result, Revision, Service, Table};
use crate::flow::library::ingest::original_title;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

const PROBES_PER_SCAN: usize = 4;

#[derive(Serialize, Deserialize)]
enum TitleRecord {
    Reviewed,
    Original { sha: Revision, title: Option<String> },
}

fn short_name(name: &str) -> bool {
    (3..=24).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_alphanumeric())
}

// Old managed versions lost their source filename. Only a bare, single-PDF
// record can plausibly be an automatic stem; reports and bibliographies win.
fn legacy_source(paper: &Paper, already_inferred: bool) -> Option<Revision> {
    let [version] = paper.versions.as_slice() else {
        return None;
    };
    (paper.reports.is_empty()
        && version.legacy.is_none()
        && version.arxiv.is_empty()
        && paper.meta.sha == Some(version.sha)
        && paper.meta.key.is_empty()
        && short_name(&paper.meta.title)
        && (already_inferred || Field::ALL.into_iter().all(|field| {
            field == Field::Title || field.get(&paper.meta).is_empty()
        })))
    .then_some(version.sha)
}

// Require either an explicit acronym in the title or consecutive word initials.
fn corroborates(alias: &str, title: &str) -> bool {
    let mut initials = Vec::new();
    for word in title.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if word.eq_ignore_ascii_case(alias) && word.bytes().filter(u8::is_ascii_uppercase).count() >= 2 {
            return true;
        }
        initials.push(word.as_bytes()[0]);
    }
    initials.windows(alias.len()).any(|part| part.eq_ignore_ascii_case(alias.as_bytes()))
}

impl Service {
    fn title_scope(&self) -> String {
        format!("{}/pdf-titles/v1", self.db.workspace)
    }

    /// Cache both positive and negative readings by version. Never retry a broken
    /// object on each watcher refresh, or let it starve the next batch of papers.
    pub(super) fn recover_titles(&mut self, book: &Catalog) -> Result<()> {
        let scope = self.title_scope();
        let mut cached: HashMap<_, _> = self.db.store
            .list::<(PaperId, TitleRecord)>(Table::Session, &scope)?
            .into_iter().collect();
        let mut display = HashMap::new();
        let mut remaining = PROBES_PER_SCAN;
        for paper in &book.papers {
            // Filling author/year must not turn a recovered title back into the file stem.
            let inferred = matches!(cached.get(&paper.id), Some(TitleRecord::Original { sha, title: Some(_) }) if Some(*sha) == paper.meta.sha);
            let Some(sha) = legacy_source(paper, inferred) else { continue };
            let Some(path) = self.files.get(&sha) else { continue };
            let record = match cached.remove(&paper.id) {
                Some(TitleRecord::Reviewed) => continue,
                Some(record @ TitleRecord::Original { sha: old, .. }) if old == sha => record,
                _ => {
                    if remaining == 0 || self.failed_titles.contains(&sha) {
                        continue;
                    }
                    remaining -= 1;
                    let Ok(title) = original_title(path, sha) else {
                        self.failed_titles.insert(sha);
                        continue;
                    };
                    let entry = (paper.id, TitleRecord::Original { sha, title });
                    self.db.store.put(Table::Session, &scope, &paper.id.to_string(), &entry)?;
                    entry.1
                }
            };
            if let TitleRecord::Original { title: Some(title), .. } = record
                && corroborates(&paper.meta.title, &title)
            {
                display.insert(paper.id, title);
            }
        }
        self.display_titles = Arc::new(display);
        self.mark_evidence_dirty();
        Ok(())
    }

    /// Keep an explicitly accepted short title authoritative even after reopening.
    pub(super) fn record_title_choice(&mut self, id: PaperId, reviewed: bool) -> Result<()> {
        let paper = self.book.paper(id).unwrap();
        if reviewed && short_name(&paper.meta.title) {
            self.db.store.put(
                Table::Session,
                &self.title_scope(),
                &id.to_string(),
                &(id, TitleRecord::Reviewed),
            )?;
        }
        if self.display_titles.contains_key(&id) && (reviewed || legacy_source(paper, true).is_none()) {
            Arc::make_mut(&mut self.display_titles).remove(&id);
            self.mark_evidence_dirty();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_title_requires_acronym_evidence_not_just_a_short_label() {
        assert!(corroborates("DiskANN", "DiskANN: Fast search on a single node"));
        assert!(corroborates("NSW", "An index of navigable small worlds"));
        assert!(!corroborates("THE", "The art of search"));
        assert!(!corroborates("Alias", "Measuring recall in a small vector index"));
    }
}
