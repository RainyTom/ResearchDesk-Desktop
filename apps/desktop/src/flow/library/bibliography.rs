//! Local reference-list candidates, never verified citations or evidence of lineage.
mod entries;
mod passage;
#[cfg(test)]
mod tests;

use rd_core::{DeskError, Result, Revision};
use rd_library::{Catalog, arxiv_id, normalize_doi};
use rd_store::Store;
use std::collections::{BTreeMap, HashMap, HashSet};
use tokio_util::sync::CancellationToken;

/// An explicit method-change statement in the citing work, gathered in
/// the same native-page pass. A clue for the cited pair, never verified
/// causal inheritance on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Passage {
    /// One-based page in the citing PDF where the statement appears.
    pub page: u32,
    /// The exact native sentence as extracted from the citing page.
    pub quote: String,
}

/// Positions belong to the caller's catalog snapshot. Page is one-based in the citing PDF.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reference {
    pub citing: usize,
    pub cited: usize,
    pub page: u32,
    pub matched: String,
    pub passage: Option<Passage>,
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Doi(String),
    Arxiv(String),
    Title(String),
}

impl Key {
    fn arxiv(value: &str) -> Option<Self> {
        if value.len() > 256 {
            return None;
        }
        let mut id = arxiv_id(value)?;
        id.make_ascii_lowercase();
        if let Some((base, version)) = id.rsplit_once('v')
            && version.bytes().all(|b| b.is_ascii_digit())
        {
            id.truncate(base.len());
        }
        Some(Self::Arxiv(id))
    }

    fn doi(value: &str) -> Option<Self> {
        let doi = normalize_doi(value)?;
        if doi.starts_with("10.48550/arxiv.") {
            return Self::arxiv(&doi);
        }
        if doi.len() > 256
            || doi.contains("//")
            || doi.contains("/10.")
            || !doi
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._;()/:".contains(&b))
            || !doi
                .split_once('/')?
                .1
                .bytes()
                .any(|b| b.is_ascii_alphanumeric())
        {
            return None;
        }
        Some(Self::Doi(doi))
    }

    // Whole title fields only. Never index a bag of keywords or probe all titles per page.
    fn title(value: &str) -> Option<Self> {
        if value.len() < 24 || value.chars().nth(240).is_some() {
            return None;
        }
        let mut title = String::with_capacity(value.len());
        let mut letters = 0;
        let mut han = 0;
        let mut words = 0;
        let mut chars = value.chars();
        let mut boundary = true;
        while let Some(c) = chars.next() {
            // Fold PDF typesetting only in the lookup key. Keep the native span
            // (including ligatures and CRLF) intact for the page recheck.
            if matches!(c, '-' | '‐' | '\u{ad}')
                && !boundary
                && chars.as_str().starts_with(['\r', '\n'])
                && chars.as_str().trim_start().starts_with(char::is_lowercase)
            {
                chars = chars.as_str().trim_start().chars();
                continue;
            }
            if !c.is_alphanumeric() {
                boundary = true;
                continue;
            }
            if boundary {
                if words > 0 {
                    title.push(' ');
                }
                words += 1;
                boundary = false;
            }
            if ('\u{fb00}'..='\u{fb06}').contains(&c) {
                let expansion = ["ff", "fi", "fl", "ffi", "ffl", "st", "st"][c as usize - 0xfb00];
                title.push_str(expansion);
                letters += expansion.len();
            } else {
                letters += usize::from(c.is_alphabetic());
                han += usize::from(('\u{3400}'..='\u{9fff}').contains(&c));
                title.extend(c.to_lowercase());
            }
        }
        (han >= 12 || (words >= 4 && letters >= 24)).then_some(Self::Title(title))
    }
}

#[derive(Default)]
struct Index {
    keys: HashMap<Key, Option<usize>>,
    sources: HashMap<Revision, usize>,
    ambiguous: HashSet<usize>,
}

impl Index {
    fn build(book: &Catalog, cancel: &CancellationToken) -> Result<Self> {
        let mut index = Self::default();
        let mut owners = HashMap::new();
        let mut ids = HashMap::new();
        for (pos, paper) in book.papers.iter().enumerate() {
            check(cancel)?;
            if let Some(other) = ids.insert(paper.id, pos) {
                index.ambiguous.extend([other, pos]);
            }
            // An old edition claimed by another record still makes ownership ambiguous.
            for sha in paper.versions.iter().map(|v| v.sha).chain(paper.meta.sha) {
                let owner = owners.entry(sha).or_insert(Some(pos));
                if *owner != Some(pos) {
                    *owner = None;
                }
            }
            let doi = Key::doi(&paper.meta.doi);
            let arxiv = Key::arxiv(&paper.meta.arxiv);
            if matches!(doi, Some(Key::Arxiv(_))) && arxiv.is_some() && doi != arxiv {
                index.ambiguous.insert(pos);
            }
            for key in [doi, arxiv, Key::title(&paper.meta.title)]
                .into_iter()
                .flatten()
            {
                let strong = !matches!(key, Key::Title(_));
                let owner = index.keys.entry(key).or_insert(Some(pos));
                if *owner != Some(pos) {
                    if strong {
                        index.ambiguous.extend(*owner);
                        index.ambiguous.insert(pos);
                    }
                    *owner = None;
                }
            }
        }
        for (pos, paper) in book.papers.iter().enumerate() {
            if let Some(sha) = paper.meta.sha
                && !index.ambiguous.contains(&pos)
                && owners.get(&sha) == Some(&Some(pos))
                && paper.versions.iter().any(|v| v.sha == sha)
            {
                index.sources.insert(sha, pos);
            }
        }
        Ok(index)
    }
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(DeskError::Cancelled)
    } else {
        Ok(())
    }
}

/// Blocking worker only. Stream the current originals in the supplied search partition.
/// Cancellation and store errors discard the entire result, including earlier page hits.
pub(crate) fn scan(
    store: &Store,
    scope: &str,
    book: &Catalog,
    cancel: &CancellationToken,
) -> Result<Vec<Reference>> {
    check(cancel)?;
    let index = Index::build(book, cancel)?;
    check(cancel)?;
    if index.sources.is_empty() || index.keys.is_empty() {
        return Ok(Vec::new());
    }
    let allowed: Vec<_> = index.sources.keys().copied().collect();
    let rules = entries::Rules::new();
    let aliases = passage::Aliases::build(book, &index.ambiguous);
    let mut passages: HashMap<(usize, usize), Passage> = HashMap::new();
    let mut pairs = BTreeMap::new();
    let token = cancel.clone();
    store.visit_native_pages(
        scope,
        &allowed,
        move || token.is_cancelled(),
        |sha, page, text| {
            let citing = index.sources[&sha];
            passage::gather(&aliases, citing, page, text, &mut passages);
            rules.visit(text, cancel, |entry| {
                let Some((cited, matched)) = rules.resolve(&index, entry) else {
                    return;
                };
                if citing == cited || index.ambiguous.contains(&cited) {
                    return;
                }
                // SQL streams unsorted rows; prefer the first printed page, then the first entry.
                let best = pairs.entry((citing, cited)).or_insert_with(|| Reference {
                    citing,
                    cited,
                    page,
                    matched: matched.to_owned(),
                    passage: None,
                });
                if page < best.page {
                    best.page = page;
                    matched.clone_into(&mut best.matched);
                }
            })
        },
    )?;
    check(cancel)?;
    // Only pairs corroborated by a bibliography entry keep their passage.
    for (pair, reference) in &mut pairs {
        if let Some(found) = passages.get(pair) {
            reference.passage = Some(found.clone());
        }
    }
    Ok(pairs.into_values().collect())
}
