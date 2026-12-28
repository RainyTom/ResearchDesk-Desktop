use super::{Pairs, Signal};
use crate::flow::library::noted;
use rd_library::Catalog;
use std::collections::{HashMap, HashSet};

/// Collect explicit links and mark papers safe to use for aggregate metadata matches.
pub(super) fn collect(book: &Catalog, pairs: &mut Pairs) -> Vec<bool> {
    let mut owners = HashMap::new();
    for (pos, paper) in book.papers.iter().enumerate() {
        for &id in &paper.reports {
            let owner = owners.entry(id).or_insert(Some(pos));
            if *owner != Some(pos) {
                *owner = None;
            }
        }
    }

    let mut seen = HashSet::new();
    let mut reports = Vec::new();
    for note in &book.notes {
        if !seen.insert(note.id) || note.project.is_some() || !noted::visible(note, false) {
            owners.remove(&note.id);
            continue;
        }
        let path = note
            .path
            .as_path()
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase();
        reports.push((note, path));
    }
    // The global Paper row can retain fields copied from an unavailable report.
    // Raw imports have no reports; mixed-visibility papers still keep their explicit public links.
    let shared = book
        .papers
        .iter()
        .enumerate()
        .map(|(pos, paper)| {
            paper
                .reports
                .iter()
                .all(|id| seen.contains(id) && owners.get(id) == Some(&Some(pos)))
        })
        .collect();
    reports.sort_unstable_by_key(|(note, _)| note.id);

    // Same component boundaries and case folding as Note::is_target. Borrow suffixes
    // from the normalized paths; even an unbound duplicate must prevent a guess.
    let mut exact = HashMap::new();
    let mut suffix = HashMap::new();
    for (note, path) in &reports {
        let owner = owners.get(&note.id).copied().flatten();
        exact
            .entry(path.as_str())
            .and_modify(|slot| *slot = None)
            .or_insert(owner);
        for (slash, _) in path.match_indices('/') {
            suffix
                .entry(&path[slash + 1..])
                .and_modify(|slot| *slot = None)
                .or_insert(owner);
        }
    }
    for (note, _) in &reports {
        let Some(&Some(from)) = owners.get(&note.id) else {
            continue;
        };
        for link in &note.links {
            let key = link
                .strip_suffix(".md")
                .unwrap_or(link)
                .replace('\\', "/")
                .to_lowercase();
            let Some(&Some(to)) = exact.get(key.as_str()).or_else(|| suffix.get(key.as_str()))
            else {
                continue;
            };
            if from == to {
                continue;
            }
            let signals = pairs.entry((from.min(to), from.max(to))).or_default();
            let signal = Signal::Report {
                from,
                note: note.id,
            };
            if signals.last() != Some(&signal) {
                signals.push(signal);
            }
        }
    }
    shared
}
