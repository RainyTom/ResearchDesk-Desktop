//! Scalable metadata-only evidence index over a [`Catalog`].
//!
//! Field-aware BM25 over token postings is fused (reciprocal rank) with a
//! sparse TF-IDF cosine ranking; `Reranked` adds a bounded second stage using
//! term coverage, exact-phrase, acronym and length signals. Exact DOI/arXiv
//! identifiers always rank first. Only bibliographic metadata and the paper
//! note are indexed here — never PDF body text, so a rank here is a lead,
//! not full-text proof. Updates are per paper: changed or removed papers
//! detach and reattach only their own postings and facet entries.

use super::lex;
use super::{HitField, LibraryQuery, Order, RetrievalMode, SearchArea};
use crate::{Catalog, Paper, ReadState, arxiv_id, normalize_doi};
use rd_core::{PaperId, ProjectId};
use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

/// Field slots: 0 title, 1 authors, 2 metadata (scheme/ids/venue/tags), 3 note.
const F_TITLE: usize = 0;
const F_METADATA: usize = 2;
const FIELD_WEIGHTS: [f64; 4] = [3.0, 1.5, 2.0, 1.0];
const MAX_CANDIDATES: usize = 1000;
const FIELD_PRIORITY: [usize; 4] = [F_TITLE, F_METADATA, 1, 3];

fn hit_field(field: usize) -> HitField {
    match field {
        F_TITLE => HitField::Title,
        1 => HitField::Authors,
        F_METADATA => HitField::Metadata,
        _ => HitField::Notes,
    }
}

fn area_fields(area: SearchArea) -> [bool; 4] {
    match area {
        SearchArea::All => [true, true, true, true],
        SearchArea::Metadata => [true, true, true, false],
        SearchArea::Notes => [false, false, false, true],
        SearchArea::Original | SearchArea::Translation => [false, false, false, false],
    }
}

/// Measurable result of one [`EvidenceIndex::sync`]: newly indexed papers,
/// papers whose indexed content changed, and papers removed from the catalog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub indexed: usize,
    pub changed: usize,
    pub removed: usize,
}

/// One metadata-ranked paper. `reason` is a short explanation of the match,
/// never an excerpt; `snippet` is a short excerpt of the matched field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedPaper {
    pub id: PaperId,
    pub field: HitField,
    pub snippet: String,
    pub reason: String,
}

/// Bounded lexical expansion of a query for other search stages. See
/// `lex::expansion_terms`; at most 48 terms, deterministic order.
pub fn expansion_terms(query: &str) -> Vec<String> {
    lex::expansion_terms(query)
}

struct Doc {
    fingerprint: u64,
    id: PaperId,
    fields: [String; 4],
    lower: [String; 4],
    tokens: HashMap<String, [u32; 4]>,
    doc_len: [u32; 4],
    ids: HashSet<String>,
    status: ReadState,
    projects: HashSet<ProjectId>,
    year: String,
    venue_key: String,
    tags_set: HashSet<String>,
    folders: HashSet<String>,
    has_pdf: bool,
    sort_title: String,
    sort_authors: String,
    sort_venue: String,
    sort_tags: Vec<String>,
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bump(tokens: &mut HashMap<String, [u32; 4]>, token: &str, field: usize) {
    let entry = tokens.entry(token.to_string()).or_default();
    entry[field] = entry[field].saturating_add(1);
}

fn hash_str(hash: &mut u64, text: &str) {
    const PRIME: u64 = 1_099_511_628_211;
    for byte in (text.len() as u64)
        .to_le_bytes()
        .iter()
        .chain(text.as_bytes())
    {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(PRIME);
    }
}

fn build_doc(paper: &Paper, titles: &HashMap<PaperId, String>) -> Doc {
    let m = &paper.meta;
    let effective: String = titles
        .get(&paper.id)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| m.title.clone());
    let title_field = if effective != m.title && !m.title.is_empty() {
        format!("{effective} {}", m.title)
    } else {
        effective.clone()
    };
    let mut meta_parts: Vec<&str> = [
        m.scheme_name.as_str(),
        m.year.as_str(),
        m.venue.as_str(),
        m.doi.as_str(),
        m.arxiv.as_str(),
        m.key.as_str(),
        paper.key.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    let tags_text = paper.tags.join(" ");
    if !tags_text.is_empty() {
        meta_parts.push(&tags_text);
    }
    let version_ids: Vec<&str> = paper
        .versions
        .iter()
        .map(|v| v.arxiv.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    let versions_text = version_ids.join(" ");
    if !versions_text.is_empty() {
        meta_parts.push(&versions_text);
    }
    let meta_text = meta_parts.join(" ");
    let fields: [String; 4] = [
        title_field,
        m.authors.clone(),
        meta_text,
        paper.note.clone(),
    ];
    let lower: [String; 4] = fields
        .iter()
        .map(|f| collapse_ws(&f.to_lowercase()))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();

    let mut tokens: HashMap<String, [u32; 4]> = HashMap::new();
    for (field, text) in fields.iter().enumerate() {
        let surfaces = lex::tokenize(text);
        for token in &surfaces {
            bump(&mut tokens, token, field);
            let stemmed = lex::stem(token);
            if stemmed != *token {
                bump(&mut tokens, &stemmed, field);
            }
        }
        for token in &surfaces {
            for tri in lex::char_trigrams(token) {
                bump(&mut tokens, &tri, field);
            }
        }
        for ac in lex::acronyms(text) {
            bump(&mut tokens, &ac, field);
        }
    }
    let mut doc_len = [0u32; 4];
    for tfs in tokens.values() {
        for field in 0..4 {
            doc_len[field] += tfs[field];
        }
    }

    let mut ids: HashSet<String> = HashSet::new();
    let add_arxiv = |raw: &str, ids: &mut HashSet<String>| {
        if let Some(id) = arxiv_id(raw) {
            ids.insert(format!("arxiv:{}", lex::arxiv_stem(&id)));
            ids.insert(format!("arxiv:{}", id.to_ascii_lowercase()));
        }
    };
    if let Some(doi) = normalize_doi(&m.doi) {
        ids.insert(format!("doi:{doi}"));
        add_arxiv(&doi, &mut ids);
    }
    add_arxiv(&m.arxiv, &mut ids);
    for version in &paper.versions {
        add_arxiv(&version.arxiv, &mut ids);
        ids.insert(format!("sha:{}", version.sha));
    }
    if let Some(sha) = m.sha {
        ids.insert(format!("sha:{sha}"));
    }
    for key in [&paper.key, &m.key] {
        let key = key.trim().to_lowercase();
        if !key.is_empty() {
            ids.insert(format!("key:{key}"));
        }
    }

    let mut fingerprint = 0xcbf2_9ce4_8422_2325u64;
    for field_text in &fields {
        hash_str(&mut fingerprint, field_text);
    }
    hash_str(&mut fingerprint, &effective);
    hash_str(
        &mut fingerprint,
        m.sha.map(|s| s.to_string()).as_deref().unwrap_or(""),
    );
    fingerprint ^= u64::from(paper.status as u8) << 56;
    fingerprint ^= u64::from(m.sha.is_some()) << 57;
    let mut sorted: Vec<String> = paper.projects.iter().map(|p| p.to_string()).collect();
    sorted.sort();
    for value in &sorted {
        hash_str(&mut fingerprint, value);
    }
    let mut sorted: Vec<&str> = paper.tags.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    for value in sorted {
        hash_str(&mut fingerprint, value);
    }
    let mut sorted: Vec<&str> = paper.folders.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    for value in sorted {
        hash_str(&mut fingerprint, value);
    }
    let mut sorted: Vec<&String> = ids.iter().collect();
    sorted.sort();
    for value in sorted {
        hash_str(&mut fingerprint, value);
    }

    Doc {
        fingerprint,
        id: paper.id,
        fields,
        lower,
        tokens,
        doc_len,
        ids,
        status: paper.status,
        projects: paper.projects.iter().copied().collect(),
        year: m.year.clone(),
        venue_key: m.venue.to_ascii_lowercase(),
        tags_set: paper.tags.iter().cloned().collect(),
        folders: paper.folders.iter().cloned().collect(),
        has_pdf: m.sha.is_some(),
        sort_title: effective,
        sort_authors: m.authors.clone(),
        sort_venue: m.venue.clone(),
        sort_tags: paper.tags.clone(),
    }
}

fn facet_add(map: &mut HashMap<String, HashSet<u32>>, key: &str, slot: u32) {
    map.entry(key.to_string()).or_default().insert(slot);
}

fn facet_remove(map: &mut HashMap<String, HashSet<u32>>, key: &str, slot: u32) {
    if let Some(set) = map.get_mut(key) {
        set.remove(&slot);
    }
}

/// Incremental inverted index over catalog metadata. `sync` attaches only
/// new/changed papers and detaches removed ones; unchanged papers cost one
/// fingerprint comparison, and a repeated sync reports zero changes.
#[derive(Default)]
pub struct EvidenceIndex {
    docs: Vec<Option<Doc>>,
    free: Vec<u32>,
    by_id: HashMap<PaperId, u32>,
    postings: HashMap<String, Vec<(u32, [u32; 4])>>,
    by_id_key: HashMap<String, HashSet<u32>>,
    by_status: [HashSet<u32>; 3],
    by_project: HashMap<ProjectId, HashSet<u32>>,
    by_year: HashMap<String, HashSet<u32>>,
    by_venue: HashMap<String, HashSet<u32>>,
    by_tag: HashMap<String, HashSet<u32>>,
    by_folder: HashMap<String, HashSet<u32>>,
    has_pdf_slots: HashSet<u32>,
    total_len: [u64; 4],
    alive: usize,
}

impl std::fmt::Debug for EvidenceIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvidenceIndex")
            .field("indexed", &self.alive)
            .field("vocabulary", &self.postings.len())
            .finish()
    }
}

struct DocFacets {
    tokens: Vec<(String, [u32; 4])>,
    ids: Vec<String>,
    doc_len: [u32; 4],
    status: ReadState,
    projects: Vec<ProjectId>,
    year: String,
    venue_key: String,
    tags: Vec<String>,
    folders: Vec<String>,
    has_pdf: bool,
}

fn doc_facets(doc: &Doc) -> DocFacets {
    DocFacets {
        tokens: doc.tokens.iter().map(|(k, v)| (k.clone(), *v)).collect(),
        ids: doc.ids.iter().cloned().collect(),
        doc_len: doc.doc_len,
        status: doc.status,
        projects: doc.projects.iter().copied().collect(),
        year: doc.year.clone(),
        venue_key: doc.venue_key.clone(),
        tags: doc.tags_set.iter().cloned().collect(),
        folders: doc.folders.iter().cloned().collect(),
        has_pdf: doc.has_pdf,
    }
}

impl EvidenceIndex {
    /// Bounded lexical expansion of a query; see the free [`expansion_terms`].
    pub fn expansion_terms(query: &str) -> Vec<String> {
        lex::expansion_terms(query)
    }

    /// Attach new papers, refresh changed ones and detach removed ones.
    /// Display titles join the title field and the title sort key.
    pub fn sync(&mut self, book: &Catalog, titles: &HashMap<PaperId, String>) -> IndexStats {
        let mut stats = IndexStats::default();
        let mut seen: HashSet<PaperId> = HashSet::with_capacity(book.papers.len());
        for paper in &book.papers {
            seen.insert(paper.id);
            let doc = build_doc(paper, titles);
            match self.by_id.get(&paper.id).copied() {
                Some(slot) => {
                    let unchanged = self.docs[slot as usize]
                        .as_ref()
                        .is_some_and(|d| d.fingerprint == doc.fingerprint);
                    if unchanged {
                        continue;
                    }
                    self.detach(slot);
                    self.docs[slot as usize] = Some(doc);
                    self.attach(slot);
                    stats.changed += 1;
                }
                None => {
                    let slot = if let Some(slot) = self.free.pop() {
                        slot
                    } else {
                        self.docs.push(None);
                        (self.docs.len() - 1) as u32
                    };
                    self.by_id.insert(paper.id, slot);
                    self.docs[slot as usize] = Some(doc);
                    self.attach(slot);
                    stats.indexed += 1;
                }
            }
        }
        let stale: Vec<PaperId> = self
            .by_id
            .keys()
            .filter(|id| !seen.contains(id))
            .copied()
            .collect();
        for id in stale {
            let slot = self.by_id.remove(&id).unwrap();
            self.detach(slot);
            self.docs[slot as usize] = None;
            self.free.push(slot);
            stats.removed += 1;
        }
        stats
    }

    fn attach(&mut self, slot: u32) {
        let facets = doc_facets(self.docs[slot as usize].as_ref().unwrap());
        for (token, tfs) in &facets.tokens {
            match self.postings.entry(token.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(vec![(slot, *tfs)]);
                }
                Entry::Occupied(mut entry) => {
                    let list = entry.get_mut();
                    match list.binary_search_by_key(&slot, |posting| posting.0) {
                        Ok(pos) => list[pos].1 = *tfs,
                        Err(pos) => list.insert(pos, (slot, *tfs)),
                    }
                }
            }
        }
        for key in &facets.ids {
            self.by_id_key.entry(key.clone()).or_default().insert(slot);
        }
        self.by_status[facets.status as usize].insert(slot);
        for project in &facets.projects {
            self.by_project.entry(*project).or_default().insert(slot);
        }
        facet_add(&mut self.by_year, &facets.year, slot);
        facet_add(&mut self.by_venue, &facets.venue_key, slot);
        for tag in &facets.tags {
            facet_add(&mut self.by_tag, tag, slot);
        }
        for folder in &facets.folders {
            facet_add(&mut self.by_folder, folder, slot);
        }
        if facets.has_pdf {
            self.has_pdf_slots.insert(slot);
        }
        for field in 0..4 {
            self.total_len[field] += u64::from(facets.doc_len[field]);
        }
        self.alive += 1;
    }

    fn detach(&mut self, slot: u32) {
        let facets = doc_facets(self.docs[slot as usize].as_ref().unwrap());
        for (token, _) in &facets.tokens {
            let mut emptied = false;
            if let Some(list) = self.postings.get_mut(token) {
                if let Ok(pos) = list.binary_search_by_key(&slot, |posting| posting.0) {
                    list.remove(pos);
                }
                emptied = list.is_empty();
            }
            if emptied {
                self.postings.remove(token);
            }
        }
        for key in &facets.ids {
            if let Some(set) = self.by_id_key.get_mut(key) {
                set.remove(&slot);
            }
        }
        self.by_status[facets.status as usize].remove(&slot);
        for project in &facets.projects {
            if let Some(set) = self.by_project.get_mut(project) {
                set.remove(&slot);
            }
        }
        facet_remove(&mut self.by_year, &facets.year, slot);
        facet_remove(&mut self.by_venue, &facets.venue_key, slot);
        for tag in &facets.tags {
            facet_remove(&mut self.by_tag, tag, slot);
        }
        for folder in &facets.folders {
            facet_remove(&mut self.by_folder, folder, slot);
        }
        self.has_pdf_slots.remove(&slot);
        for field in 0..4 {
            self.total_len[field] -= u64::from(facets.doc_len[field]);
        }
        self.alive -= 1;
    }

    fn doc(&self, slot: u32) -> &Doc {
        self.docs[slot as usize].as_ref().expect("live slot")
    }

    /// Total BM25 order for candidate selection: quantized score descending,
    /// then `PaperId`. Unique ids make it strict, so unstable selection and
    /// sorting yield the same survivors after any index rebuild.
    fn cand_bm25_order(&self, acc: &HashMap<u32, CandAcc>, a: u32, b: u32) -> Ordering {
        score_cmp(acc[&b].bm25, acc[&a].bm25).then_with(|| self.doc(a).id.cmp(&self.doc(b).id))
    }

    fn avgdl(&self, field: usize) -> f64 {
        if self.alive == 0 || self.total_len[field] == 0 {
            1.0
        } else {
            self.total_len[field] as f64 / self.alive as f64
        }
    }

    fn idf(&self, df: usize) -> f64 {
        let n = self.alive as f64;
        let df = df as f64;
        ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
    }

    fn doc_passes(doc: &Doc, query: &LibraryQuery, venue_lower: &str) -> bool {
        query.status.is_none_or(|s| s == doc.status)
            && query.project.is_none_or(|id| doc.projects.contains(&id))
            && (query.year.is_empty() || doc.year == query.year)
            && (query.venue.is_empty() || doc.venue_key == venue_lower)
            && (query.tag.is_empty() || doc.tags_set.contains(&query.tag))
            && (query.folder.is_empty() || doc.folders.contains(&query.folder))
            && (!query.has_pdf || doc.has_pdf)
    }

    fn scoped_slots(&self, query: &LibraryQuery) -> Vec<u32> {
        let venue_lower = query.venue.to_ascii_lowercase();
        if let Some(constellation) = &query.constellation {
            if constellation.is_empty() {
                return Vec::new();
            }
            // Small frozen set: resolve IDs directly to slots instead of
            // scanning facet postings or the whole catalog. Unknown or
            // deleted IDs simply contribute no slot; every other facet
            // still applies before any ranking or top-k cut.
            return constellation
                .iter()
                .filter_map(|id| self.by_id.get(id).copied())
                .filter(|&slot| {
                    self.docs[slot as usize]
                        .as_ref()
                        .is_some_and(|doc| Self::doc_passes(doc, query, &venue_lower))
                })
                .collect();
        }
        let mut sets: Vec<&HashSet<u32>> = Vec::new();
        if let Some(status) = query.status {
            sets.push(&self.by_status[status as usize]);
        }
        if query.has_pdf {
            sets.push(&self.has_pdf_slots);
        }
        if let Some(project) = query.project {
            match self.by_project.get(&project) {
                Some(set) => sets.push(set),
                None => return Vec::new(),
            }
        }
        if !query.year.is_empty() {
            match self.by_year.get(&query.year) {
                Some(set) => sets.push(set),
                None => return Vec::new(),
            }
        }
        if !query.venue.is_empty() {
            match self.by_venue.get(&venue_lower) {
                Some(set) => sets.push(set),
                None => return Vec::new(),
            }
        }
        if !query.tag.is_empty() {
            match self.by_tag.get(&query.tag) {
                Some(set) => sets.push(set),
                None => return Vec::new(),
            }
        }
        if !query.folder.is_empty() {
            match self.by_folder.get(&query.folder) {
                Some(set) => sets.push(set),
                None => return Vec::new(),
            }
        }
        match sets.iter().min_by_key(|set| set.len()) {
            None => self
                .docs
                .iter()
                .enumerate()
                .filter_map(|(slot, doc)| doc.as_ref().map(|_| slot as u32))
                .collect(),
            Some(smallest) => smallest
                .iter()
                .copied()
                .filter(|&slot| {
                    self.docs[slot as usize]
                        .as_ref()
                        .is_some_and(|doc| Self::doc_passes(doc, query, &venue_lower))
                })
                .collect(),
        }
    }

    /// Papers passing every facet of `query` (status, project, year, venue,
    /// tag, folder, PDF presence, frozen constellation set), intersected
    /// smallest-posting-first — or by direct ID-to-slot lookup for a small
    /// constellation — so a typed query never rescans or resorts the whole
    /// catalog. Deterministic `PaperId` order.
    pub fn scope(&self, query: &LibraryQuery) -> Vec<PaperId> {
        let mut ids: Vec<PaperId> = self
            .scoped_slots(query)
            .into_iter()
            .map(|slot| self.doc(slot).id)
            .collect();
        ids.sort_unstable();
        ids
    }

    fn cmp_order(&self, a: u32, b: u32, query: &LibraryQuery) -> Ordering {
        let (da, db) = (self.doc(a), self.doc(b));
        let primary = match query.order {
            Order::Title => da.sort_title.cmp(&db.sort_title),
            Order::Authors => da.sort_authors.cmp(&db.sort_authors),
            Order::Venue => da.sort_venue.cmp(&db.sort_venue),
            Order::Tags => da.sort_tags.cmp(&db.sort_tags),
            Order::Year => da.year.cmp(&db.year),
            Order::Status => (da.status as u8).cmp(&(db.status as u8)),
        };
        let primary = if query.descending() {
            primary.reverse()
        } else {
            primary
        };
        primary.then_with(|| da.id.cmp(&db.id))
    }

    /// Metadata ranking. Facets and the explicit `allowed` set are applied
    /// before any top-k limit; `None` adds no restriction and `Some(empty)`
    /// always returns nothing. `Literal` keeps whole-phrase substring
    /// semantics in query order; `Hybrid`/`Reranked` rank by fused sparse
    /// scores with exact identifiers first. Empty text returns the scoped
    /// set in query order. A nonempty query with no signal returns nothing.
    pub fn search(
        &self,
        query: &LibraryQuery,
        allowed: Option<&HashSet<PaperId>>,
        limit: usize,
    ) -> Vec<RankedPaper> {
        if limit == 0 || self.alive == 0 {
            return Vec::new();
        }
        let mut slots = self.scoped_slots(query);
        if let Some(allowed) = allowed {
            slots.retain(|&slot| allowed.contains(&self.doc(slot).id));
        }
        if slots.is_empty() {
            return Vec::new();
        }
        if query.text.trim().is_empty() {
            slots.sort_unstable_by(|&a, &b| self.cmp_order(a, b, query));
            slots.truncate(limit);
            return slots
                .into_iter()
                .map(|slot| RankedPaper {
                    id: self.doc(slot).id,
                    field: HitField::Unfiltered,
                    snippet: String::new(),
                    reason: String::new(),
                })
                .collect();
        }
        match query.retrieval {
            RetrievalMode::Literal => self.search_literal(&slots, query, limit),
            RetrievalMode::Hybrid => self.search_ranked(&slots, query, limit, false),
            RetrievalMode::Reranked => self.search_ranked(&slots, query, limit, true),
        }
    }

    fn search_literal(
        &self,
        slots: &[u32],
        query: &LibraryQuery,
        limit: usize,
    ) -> Vec<RankedPaper> {
        let text = query.text.trim();
        let needle = text.to_lowercase();
        let fields = area_fields(query.area);
        let ids = query_id_keys(text);
        let mut hits: Vec<(u32, usize)> = Vec::new();
        for &slot in slots {
            let doc = self.doc(slot);
            let exact = fields[F_METADATA] && doc.ids.iter().any(|id| ids.contains(id));
            let mut chosen: Option<usize> = None;
            for field in FIELD_PRIORITY {
                if fields[field] && doc.lower[field].contains(&needle) {
                    chosen = Some(field);
                    break;
                }
            }
            if chosen.is_none() && exact {
                chosen = Some(F_METADATA);
            }
            if let Some(field) = chosen {
                hits.push((slot, field));
            }
        }
        hits.sort_by(|&(a, _), &(b, _)| self.cmp_order(a, b, query));
        hits.truncate(limit);
        hits.into_iter()
            .map(|(slot, field)| {
                let doc = self.doc(slot);
                RankedPaper {
                    id: doc.id,
                    field: hit_field(field),
                    snippet: excerpt(&doc.fields[field], &needle),
                    reason: rd_core::trf!(
                        "Literal match in {}",
                        "「{}」中字面匹配",
                        hit_field(field).label()
                    ),
                }
            })
            .collect()
    }

    fn search_ranked(
        &self,
        slots: &[u32],
        query: &LibraryQuery,
        limit: usize,
        rerank: bool,
    ) -> Vec<RankedPaper> {
        let fields = area_fields(query.area);
        if fields.iter().all(|allowed| !allowed) {
            return Vec::new();
        }
        let parsed = self.parse_query(query.text.trim());
        if parsed.terms.is_empty() && parsed.ids.is_empty() {
            return Vec::new();
        }
        let allowed_slots: HashSet<u32> = slots.iter().copied().collect();
        let mut acc: HashMap<u32, CandAcc> = HashMap::new();
        // Character-ngram terms are deferred: a lone shared gram must not
        // create a hit. Their gains count only when the overlapping-gram
        // fraction for that query word is meaningful (see below).
        let mut gram_gain: HashMap<(u32, String), f64> = HashMap::new();
        let mut gram_hits: HashMap<(u32, String), usize> = HashMap::new();
        for term in &parsed.terms {
            let Some(postings) = self.postings.get(&term.text) else {
                continue;
            };
            let idf = self.idf(postings.len());
            let is_gram = term.text.starts_with("g:");
            let is_cjk_unigram =
                term.text.chars().count() == 1 && term.text.chars().next().is_some_and(lex::is_cjk);
            for &(slot, tfs) in postings {
                if !allowed_slots.contains(&slot) {
                    continue;
                }
                let doc = self.doc(slot);
                let mut gain = 0.0;
                let mut hit = false;
                for field in 0..4 {
                    if !fields[field] || tfs[field] == 0 {
                        continue;
                    }
                    hit = true;
                    let tf = f64::from(tfs[field]);
                    let dl = f64::from(doc.doc_len[field]);
                    let denom = tf + 1.2 * (0.25 + 0.75 * dl / self.avgdl(field));
                    gain += FIELD_WEIGHTS[field] * idf * (tf * 2.2) / denom;
                }
                if hit {
                    if is_gram {
                        let key = (slot, term.base.clone());
                        *gram_hits.entry(key.clone()).or_default() += 1;
                        *gram_gain.entry(key).or_default() += term.weight * gain;
                    } else {
                        let entry = acc.entry(slot).or_default();
                        entry.bm25 += term.weight * gain;
                        entry.matched.insert(term.base.clone());
                        if !is_cjk_unigram {
                            entry.strong.insert(term.base.clone());
                        }
                    }
                }
            }
        }
        let gram_keys: Vec<(u32, String)> = gram_hits.keys().cloned().collect();
        for (slot, base) in gram_keys {
            let hits = gram_hits[&(slot, base.clone())];
            let total = parsed.gram_totals.get(&base).copied().unwrap_or(0);
            if total > 0 && hits * 2 >= total && (total < 4 || hits >= 2) {
                let gain = gram_gain[&(slot, base.clone())];
                let entry = acc.entry(slot).or_default();
                entry.bm25 += gain;
                entry.matched.insert(base);
            }
        }
        let mut exact: HashSet<u32> = HashSet::new();
        if fields[F_METADATA] {
            for key in &parsed.ids {
                if let Some(set) = self.by_id_key.get(key) {
                    for &slot in set {
                        if allowed_slots.contains(&slot) {
                            exact.insert(slot);
                            acc.entry(slot).or_default();
                        }
                    }
                }
            }
        }
        if acc.is_empty() {
            return Vec::new();
        }
        // Confidence gate: drop candidates whose only signal is weak
        // fragments on a multi-word query (exact identifiers bypass).
        acc.retain(|slot, entry| exact.contains(slot) || passes_confidence(entry, &parsed));
        if acc.is_empty() {
            return Vec::new();
        }
        // Partition exact identifiers before any candidate cap so a
        // low-BM25 exact target cannot be discarded by look-alike
        // distractors. The rest is cut with select_nth and only the bounded
        // survivors are sorted; the comparator is total, so the selected
        // set is deterministic despite unstable selection.
        let mut exact_slots: Vec<u32> = exact.iter().copied().collect();
        let keep_rest = MAX_CANDIDATES.saturating_sub(exact_slots.len());
        let mut rest: Vec<u32> = acc
            .keys()
            .copied()
            .filter(|slot| !exact.contains(slot))
            .collect();
        if rest.len() > keep_rest {
            if keep_rest > 0 {
                rest.select_nth_unstable_by(keep_rest, |&a, &b| self.cand_bm25_order(&acc, a, b));
            }
            rest.truncate(keep_rest);
        }
        rest.sort_by(|&a, &b| self.cand_bm25_order(&acc, a, b));
        exact_slots.sort_by(|&a, &b| self.cand_bm25_order(&acc, a, b));
        exact_slots.truncate(MAX_CANDIDATES);
        let mut candidates: Vec<u32> = exact_slots;
        candidates.extend(rest);

        let cosine = self.cosine_candidates(&candidates, &parsed, &fields);
        let mut bm_ranked = candidates.clone();
        bm_ranked.sort_by(|&a, &b| self.cand_bm25_order(&acc, a, b));
        let bm_rank: HashMap<u32, usize> = bm_ranked
            .iter()
            .enumerate()
            .map(|(rank, &slot)| (slot, rank + 1))
            .collect();
        let mut cos_ranked = candidates.clone();
        cos_ranked.sort_by(|&a, &b| {
            score_cmp(cosine[&b], cosine[&a]).then_with(|| self.doc(a).id.cmp(&self.doc(b).id))
        });
        let cos_rank: HashMap<u32, usize> = cos_ranked
            .iter()
            .enumerate()
            .map(|(rank, &slot)| (slot, rank + 1))
            .collect();

        struct Scored {
            slot: u32,
            exact: bool,
            score: f64,
            field: usize,
            phrase: bool,
            acronym: bool,
            matched: usize,
        }
        let mut scored: Vec<Scored> = Vec::with_capacity(candidates.len());
        for &slot in &candidates {
            let doc = self.doc(slot);
            let fused =
                1.0 / (60.0 + bm_rank[&slot] as f64) + 1.0 / (60.0 + cos_rank[&slot] as f64);
            let matched = acc[&slot]
                .matched
                .iter()
                .filter(|base| parsed.base_set.contains(*base))
                .count();
            let (field, phrase) = self.best_field(doc, &parsed, &fields);
            let acronym = parsed.acronyms.iter().any(|ac| {
                doc.tokens
                    .get(ac)
                    .is_some_and(|tfs| tfs.iter().enumerate().any(|(f, tf)| fields[f] && *tf > 0))
            });
            let score = if rerank {
                let coverage = if parsed.base_set.is_empty() {
                    0.0
                } else {
                    matched as f64 / parsed.base_set.len() as f64
                };
                let phrase_bonus = if phrase {
                    2.0 * FIELD_WEIGHTS[field] / 3.0 + 1.0
                } else {
                    0.0
                };
                let acronym_bonus = if acronym { 0.75 } else { 0.0 };
                let total_len: u32 = (0..4).filter(|&f| fields[f]).map(|f| doc.doc_len[f]).sum();
                let length_penalty = 0.02 * (f64::from(total_len) / 50.0).ln_1p();
                fused * 100.0 + coverage * 2.0 + phrase_bonus + acronym_bonus - length_penalty
            } else {
                fused
            };
            scored.push(Scored {
                slot,
                exact: exact.contains(&slot),
                score,
                field,
                phrase,
                acronym,
                matched,
            });
        }
        scored.sort_by(|a, b| {
            b.exact
                .cmp(&a.exact)
                .then_with(|| score_cmp(b.score, a.score))
                .then_with(|| self.doc(a.slot).id.cmp(&self.doc(b.slot).id))
        });
        scored.truncate(limit);
        scored
            .into_iter()
            .map(|item| {
                let doc = self.doc(item.slot);
                RankedPaper {
                    id: doc.id,
                    field: hit_field(item.field),
                    snippet: best_excerpt(doc, item.field, &parsed),
                    reason: build_reason(
                        item.exact,
                        item.phrase,
                        item.acronym,
                        item.field,
                        item.matched,
                        parsed.base_set.len(),
                    ),
                }
            })
            .collect()
    }

    fn best_field(&self, doc: &Doc, parsed: &ParsedQuery, fields: &[bool; 4]) -> (usize, bool) {
        let phrase = !parsed.phrase.is_empty()
            && parsed.phrase.chars().count() >= 3
            && (0..4).any(|f| fields[f] && doc.lower[f].contains(&parsed.phrase));
        for field in FIELD_PRIORITY {
            if !fields[field] {
                continue;
            }
            if phrase && doc.lower[field].contains(&parsed.phrase) {
                return (field, true);
            }
            let surface_hit = parsed
                .surface
                .iter()
                .any(|term| doc.tokens.get(term).is_some_and(|tfs| tfs[field] > 0));
            if surface_hit {
                return (field, phrase);
            }
        }
        // Synonym/fuzzy-only matches: field with the largest matched mass.
        let mut best = FIELD_PRIORITY
            .into_iter()
            .find(|&f| fields[f])
            .unwrap_or(F_TITLE);
        let mut best_mass = 0u32;
        for field in 0..4 {
            if !fields[field] {
                continue;
            }
            let mass: u32 = parsed
                .terms
                .iter()
                .filter_map(|term| doc.tokens.get(&term.text))
                .map(|tfs| tfs[field])
                .sum();
            if mass > best_mass {
                best_mass = mass;
                best = field;
            }
        }
        (best, phrase)
    }

    fn cosine_candidates(
        &self,
        candidates: &[u32],
        parsed: &ParsedQuery,
        fields: &[bool; 4],
    ) -> HashMap<u32, f64> {
        let mut qvec: Vec<(String, f64)> = Vec::new();
        let mut qnorm_sq = 0.0;
        for term in &parsed.terms {
            if let Some(postings) = self.postings.get(&term.text) {
                let value = term.weight * self.idf(postings.len());
                qnorm_sq += value * value;
                qvec.push((term.text.clone(), value));
            }
        }
        let qnorm = qnorm_sq.sqrt();
        let mut out: HashMap<u32, f64> = HashMap::with_capacity(candidates.len());
        if qnorm == 0.0 {
            for &slot in candidates {
                out.insert(slot, 0.0);
            }
            return out;
        }
        for &slot in candidates {
            let doc = self.doc(slot);
            let mut dot = 0.0;
            for (token, qvalue) in &qvec {
                if let Some(tfs) = doc.tokens.get(token) {
                    let tfw: f64 = (0..4)
                        .filter(|&f| fields[f])
                        .map(|f| FIELD_WEIGHTS[f] * f64::from(tfs[f]))
                        .sum();
                    if tfw > 0.0 {
                        let idf = self.idf(self.postings[token].len());
                        dot += qvalue * tfw * idf;
                    }
                }
            }
            let mut norm_sq = 0.0;
            for (token, tfs) in &doc.tokens {
                let tfw: f64 = (0..4)
                    .filter(|&f| fields[f])
                    .map(|f| FIELD_WEIGHTS[f] * f64::from(tfs[f]))
                    .sum();
                if tfw > 0.0 {
                    let value = tfw * self.idf(self.postings[token].len());
                    norm_sq += value * value;
                }
            }
            out.insert(
                slot,
                if norm_sq > 0.0 {
                    dot / (norm_sq.sqrt() * qnorm)
                } else {
                    0.0
                },
            );
        }
        out
    }

    fn parse_query(&self, text: &str) -> ParsedQuery {
        let mut terms: Vec<QTerm> = Vec::new();
        let mut term_index: HashMap<String, usize> = HashMap::new();
        let surface: Vec<String> = {
            let mut seen: HashSet<String> = HashSet::new();
            lex::tokenize(text)
                .into_iter()
                .filter(|token| seen.insert(token.clone()))
                .collect()
        };
        let base_set: HashSet<String> = surface.iter().cloned().collect();
        let words: Vec<Vec<String>> = lex::word_runs(text)
            .into_iter()
            .filter(|word| !word.is_empty())
            .collect();
        for token in &surface {
            add_term(&mut terms, &mut term_index, token.clone(), 1.0, token, 64);
            let stemmed = lex::stem(token);
            if stemmed != *token {
                add_term(&mut terms, &mut term_index, stemmed, 0.6, token, 64);
            }
        }
        let mut acronym_list = lex::uppercase_terms(text);
        acronym_list.sort();
        acronym_list.dedup();
        let acronyms: HashSet<String> = acronym_list.iter().cloned().collect();
        for ac in &acronym_list {
            add_term(&mut terms, &mut term_index, ac.clone(), 1.6, ac, 64);
        }
        for token in &surface {
            for mate in lex::alias_mates(token) {
                if mate != token {
                    add_term(
                        &mut terms,
                        &mut term_index,
                        mate.to_string(),
                        0.6,
                        token,
                        64,
                    );
                    let stemmed = lex::stem(mate);
                    if stemmed != *mate {
                        add_term(&mut terms, &mut term_index, stemmed, 0.5, token, 64);
                    }
                }
            }
        }
        for (mate, origin) in lex::cross_lingual(&text.to_lowercase(), &surface) {
            for token in lex::tokenize(&mate) {
                add_term(&mut terms, &mut term_index, token, 0.6, &origin, 64);
            }
            add_term(&mut terms, &mut term_index, mate.clone(), 0.6, &origin, 64);
        }
        // Typo tolerance: vocabulary terms within a small edit distance,
        // only for surface terms absent from the corpus.
        for token in &surface {
            if lex::is_latin_word(token)
                && token.len() >= 4
                && !self.postings.contains_key(token)
                && !self.postings.contains_key(&lex::stem(token))
            {
                for cand in self.fuzzy_candidates(token) {
                    add_term(&mut terms, &mut term_index, cand, 0.75, token, 80);
                }
            }
        }
        let mut gram_totals: HashMap<String, usize> = HashMap::new();
        for token in &surface {
            let tris = lex::char_trigrams(token);
            if !tris.is_empty() {
                gram_totals.insert(token.clone(), tris.len());
            }
            for tri in tris {
                add_term(&mut terms, &mut term_index, tri, 0.2, token, 160);
            }
        }
        ParsedQuery {
            terms,
            ids: query_id_keys(text),
            base_set,
            surface,
            phrase: collapse_ws(&text.to_lowercase()),
            acronyms,
            gram_totals,
            words,
        }
    }

    fn fuzzy_candidates(&self, term: &str) -> Vec<String> {
        let needle: Vec<char> = term.chars().collect();
        let threshold = if needle.len() >= 8 { 2 } else { 1 };
        let tris: HashSet<String> = lex::char_trigrams(term).into_iter().collect();
        let prefix3 = &term[..term.len().min(3)];
        let mut scored: Vec<(usize, String)> = Vec::new();
        for key in self.postings.keys() {
            if !lex::is_latin_word(key) {
                continue;
            }
            if key.len().abs_diff(term.len()) > threshold {
                continue;
            }
            let shares = lex::char_trigrams(key).iter().any(|tri| tris.contains(tri));
            if !shares && !key.starts_with(prefix3) {
                continue;
            }
            let dist = edit_distance(&needle, &key.chars().collect::<Vec<_>>());
            if dist <= threshold {
                scored.push((dist, key.clone()));
            }
        }
        scored.sort();
        scored.dedup();
        scored.truncate(6);
        scored.into_iter().map(|(_, key)| key).collect()
    }
}

#[derive(Clone)]
struct QTerm {
    text: String,
    weight: f64,
    base: String,
}

struct ParsedQuery {
    terms: Vec<QTerm>,
    ids: HashSet<String>,
    base_set: HashSet<String>,
    surface: Vec<String>,
    phrase: String,
    acronyms: HashSet<String>,
    /// Character-trigram count per surface word, for overlap gating.
    gram_totals: HashMap<String, usize>,
    /// Per-run surface tokens, for the candidate confidence gate.
    words: Vec<Vec<String>>,
}

fn add_term(
    terms: &mut Vec<QTerm>,
    index: &mut HashMap<String, usize>,
    text: String,
    weight: f64,
    base: &str,
    cap: usize,
) {
    if let Some(&pos) = index.get(&text) {
        if weight > terms[pos].weight {
            terms[pos].weight = weight;
        }
        return;
    }
    if terms.len() >= cap {
        return;
    }
    index.insert(text.clone(), terms.len());
    terms.push(QTerm {
        text,
        weight,
        base: base.to_string(),
    });
}

/// Candidate exact-identifier keys of a query: normalized DOI/arXiv forms,
/// citation-key and SHA-256 spellings of its surface terms.
fn query_id_keys(text: &str) -> HashSet<String> {
    let mut ids: HashSet<String> = lex::identifiers_in(text).into_iter().collect();
    for token in lex::tokenize(text) {
        ids.insert(format!("key:{token}"));
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            ids.insert(format!("sha:{token}"));
        }
    }
    let whole = text.trim().to_lowercase();
    if !whole.is_empty() && !whole.chars().any(char::is_whitespace) {
        ids.insert(format!("key:{whole}"));
    }
    ids
}

/// Field-independent candidate confidence gate. Exact identifiers bypass
/// (the caller checks them first). Single-word queries keep their prior
/// behavior — a strong match, a gram-gated match, or, for a lone CJK
/// character, a unigram match — except that a longer CJK run needs a
/// matched character bigram. Multi-word queries need at least two strongly
/// matched words covering at least half the query words, so a document
/// whose only signal is weak fragments (gram-only overlap, a fuzzy or
/// acronym coincidence on one word, or a shared CJK character) cannot rank
/// on a multi-term question. Cost is one hash lookup per query token per
/// surviving candidate; no extra postings are scanned.
fn passes_confidence(entry: &CandAcc, parsed: &ParsedQuery) -> bool {
    let words = &parsed.words;
    if words.is_empty() {
        return false;
    }
    let strong_words = words
        .iter()
        .filter(|word| word.iter().any(|token| entry.strong.contains(token)))
        .count();
    if words.len() == 1 {
        let word = &words[0];
        let cjk_run = word.len() > 1
            && word
                .first()
                .is_some_and(|token| token.chars().next().is_some_and(lex::is_cjk));
        if cjk_run {
            return strong_words >= 1;
        }
        return word.iter().any(|token| entry.matched.contains(token));
    }
    strong_words >= 2 && strong_words * 2 >= words.len()
}

/// Descending score comparison quantized so float noise cannot break ties
/// between equally matching papers; callers then fall back to `PaperId`.
fn score_cmp(a: f64, b: f64) -> Ordering {
    let qa = (a * 1e9).round() as i64;
    let qb = (b * 1e9).round() as i64;
    qa.cmp(&qb)
}

/// Damerau-Levenshtein distance (optimal string alignment) over chars.
fn edit_distance(a: &[char], b: &[char]) -> usize {
    let (n, m) = (a.len(), b.len());
    let mut dp: Vec<Vec<usize>> = (0..=n)
        .map(|i| {
            (0..=m)
                .map(|j| {
                    if i == 0 {
                        j
                    } else if j == 0 {
                        i
                    } else {
                        0
                    }
                })
                .collect()
        })
        .collect();
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                dp[i][j] = dp[i][j].min(dp[i - 2][j - 2] + 1);
            }
        }
    }
    dp[n][m]
}

fn truncate_chars(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

/// Per-candidate BM25 accumulation during one ranked search.
#[derive(Default)]
struct CandAcc {
    bm25: f64,
    matched: HashSet<String>,
    /// Bases matched by strong terms (surface, stem, synonym, cross-lingual,
    /// fuzzy, acronym). Gram-passed and CJK-unigram bases stay weak-only.
    strong: HashSet<String>,
}

/// Short excerpt of `field` around the first case-insensitive occurrence of
/// `needle_lower` (empty needle: the field head).
fn excerpt(field: &str, needle_lower: &str) -> String {
    let collapsed = collapse_ws(field);
    if needle_lower.is_empty() {
        return truncate_chars(&collapsed, 120);
    }
    let lower = collapsed.to_lowercase();
    let Some(byte_idx) = lower.find(needle_lower) else {
        return truncate_chars(&collapsed, 120);
    };
    let char_idx = lower[..byte_idx].chars().count();
    let chars: Vec<char> = collapsed.chars().collect();
    let start = char_idx.saturating_sub(40);
    let end = (char_idx + needle_lower.chars().count() + 72).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    collapse_ws(&out)
}

fn best_excerpt(doc: &Doc, field: usize, parsed: &ParsedQuery) -> String {
    let lower = &doc.lower[field];
    if !parsed.phrase.is_empty() && lower.contains(&parsed.phrase) {
        return excerpt(&doc.fields[field], &parsed.phrase);
    }
    let mut best: Option<(usize, String)> = None;
    for term in &parsed.surface {
        if let Some(byte_idx) = lower.find(term) {
            let char_idx = lower[..byte_idx].chars().count();
            if best.as_ref().is_none_or(|(idx, _)| char_idx < *idx) {
                best = Some((char_idx, term.clone()));
            }
        }
    }
    match best {
        Some((_, term)) => excerpt(&doc.fields[field], &term),
        None => excerpt(&doc.fields[field], ""),
    }
}

fn build_reason(
    exact: bool,
    phrase: bool,
    acronym: bool,
    field: usize,
    matched: usize,
    total: usize,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if exact {
        parts.push(rd_core::tr!("Exact identifier", "精确标识符").to_string());
    } else if phrase {
        parts.push(rd_core::tr!("Exact phrase", "短语精确匹配").to_string());
    }
    let label = hit_field(field).label();
    if !label.is_empty() {
        parts.push(label.to_string());
    }
    if acronym {
        parts.push(rd_core::tr!("Acronym", "缩写").to_string());
    }
    if total > 1 && matched > 0 {
        parts.push(rd_core::trf!(
            "{} of {} terms matched",
            "匹配 {} / {} 项",
            matched,
            total
        ));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Candidate, LibraryQuery};
    use rd_core::Revision;

    fn paper(
        title: &str,
        scheme: &str,
        doi: &str,
        arxiv: &str,
        year: &str,
        tags: &[&str],
    ) -> Paper {
        let mut paper = Paper {
            meta: Candidate {
                title: title.to_string(),
                scheme_name: scheme.to_string(),
                doi: doi.to_string(),
                arxiv: arxiv.to_string(),
                year: year.to_string(),
                ..Default::default()
            },
            key: format!("key{}", scheme.to_ascii_lowercase()),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        if scheme == "HNSW" {
            paper.meta.sha = Some(Revision::of(b"hnsw-pdf"));
        }
        paper
    }

    fn index_of(papers: Vec<Paper>) -> (EvidenceIndex, Vec<PaperId>) {
        let ids: Vec<PaperId> = papers.iter().map(|p| p.id).collect();
        let catalog = Catalog {
            papers,
            notes: Vec::new(),
        };
        let mut index = EvidenceIndex::default();
        let stats = index.sync(&catalog, &HashMap::new());
        assert_eq!(stats.indexed, ids.len());
        (index, ids)
    }

    fn query(text: &str, mode: RetrievalMode) -> LibraryQuery {
        LibraryQuery {
            text: text.to_string(),
            retrieval: mode,
            ..Default::default()
        }
    }

    fn top_id(results: &[RankedPaper]) -> Option<PaperId> {
        results.first().map(|r| r.id)
    }

    #[test]
    fn sync_counts_new_changed_removed_and_noops() {
        let first = paper("Graph Retrieval", "GR", "", "", "2018", &[]);
        let second = paper("Vector Search", "VS", "", "", "2019", &[]);
        let catalog = Catalog {
            papers: vec![first.clone(), second.clone()],
            notes: Vec::new(),
        };
        let mut index = EvidenceIndex::default();
        assert_eq!(
            index.sync(&catalog, &HashMap::new()),
            IndexStats {
                indexed: 2,
                changed: 0,
                removed: 0
            }
        );
        assert_eq!(index.sync(&catalog, &HashMap::new()), IndexStats::default());

        let mut changed_first = first.clone();
        changed_first.meta.title = "Graph Retrieval Revisited".to_string();
        let updated = Catalog {
            papers: vec![changed_first, second.clone()],
            notes: Vec::new(),
        };
        assert_eq!(index.sync(&updated, &HashMap::new()).changed, 1);
        let hits = index.search(&query("revisited", RetrievalMode::Hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(first.id));

        let reduced = Catalog {
            papers: vec![second],
            notes: Vec::new(),
        };
        assert_eq!(index.sync(&reduced, &HashMap::new()).removed, 1);
        assert!(
            index
                .search(&query("revisited", RetrievalMode::Hybrid), None, 10)
                .is_empty()
        );
        assert_eq!(index.sync(&reduced, &HashMap::new()), IndexStats::default());
    }

    #[test]
    fn exact_doi_and_arxiv_rank_first() {
        let (index, ids) = index_of(vec![
            paper(
                "Graph Search",
                "A",
                "10.48550/arXiv.1603.09320",
                "",
                "2016",
                &[],
            ),
            paper("1603 Graph Numbers", "B", "", "", "2016", &[]),
        ]);
        for text in [
            "https://doi.org/10.48550/arXiv.1603.09320",
            "10.48550/arXiv.1603.09320",
            "1603.09320",
            "arXiv:1603.09320v1",
        ] {
            let hits = index.search(&query(text, RetrievalMode::Hybrid), None, 10);
            assert_eq!(top_id(&hits), Some(ids[0]), "query: {text}");
            let reason = &hits[0].reason;
            assert!(
                reason.contains("identifier") || reason.contains("标识"),
                "reason: {reason}"
            );
        }
    }

    #[test]
    fn typo_synonym_acronym_and_cjk_matching() {
        let (index, ids) = index_of(vec![
            paper(
                "Approximate Nearest Neighbor Search on Graphs",
                "ANN",
                "",
                "",
                "2020",
                &[],
            ),
            paper(
                "Hierarchical Navigable Small World Graphs",
                "",
                "",
                "",
                "2018",
                &[],
            ),
            paper("向量图索引", "", "", "", "2021", &[]),
            paper("Cooking Recipes for Pasta", "CR", "", "", "2022", &[]),
        ]);
        // Typo: missing letter + transposition.
        let hits = index.search(
            &query("aproximate nearest nieghbor", RetrievalMode::Hybrid),
            None,
            10,
        );
        assert_eq!(top_id(&hits), Some(ids[0]));
        // Synonym: network ~ graph.
        let hits = index.search(&query("network search", RetrievalMode::Hybrid), None, 10);
        assert!(hits.iter().any(|r| r.id == ids[0] || r.id == ids[1]));
        assert_eq!(top_id(&hits), Some(ids[0]));
        // Acronym generated from title initials.
        let hits = index.search(&query("HNSW", RetrievalMode::Hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[1]));
        let hits = index.search(&query("hnsw", RetrievalMode::Hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[1]));
        // CJK whole term and substring bigram.
        for text in ["向量索引", "图索"] {
            let hits = index.search(&query(text, RetrievalMode::Hybrid), None, 10);
            assert_eq!(top_id(&hits), Some(ids[2]), "query: {text}");
        }
        // A Chinese search word matches the English title through its mate;
        // sharing only the 索 character with the CJK title is not signal.
        let hits = index.search(&query("检索", RetrievalMode::Hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[0]));
        let hits = index.search(&query("vector index", RetrievalMode::Hybrid), None, 10);
        assert!(
            hits.iter().any(|r| r.id == ids[2]),
            "cross-lingual misses CJK paper"
        );
    }

    #[test]
    fn facets_scope_allowed_and_has_pdf() {
        let project = ProjectId::new();
        let mut with_pdf = paper("Graph Retrieval", "A", "", "", "2018", &["ann"]);
        with_pdf.meta.sha = Some(Revision::of(b"pdf-a"));
        with_pdf.projects = vec![project];
        with_pdf.status = ReadState::Read;
        let without_pdf = paper("Graph Search", "B", "", "", "2019", &["other"]);
        let (index, ids) = index_of(vec![with_pdf.clone(), without_pdf]);

        let mut scoped = LibraryQuery::default();
        scoped.year = "2018".to_string();
        assert_eq!(index.scope(&scoped), vec![ids[0]]);
        scoped.year.clear();
        scoped.tag = "ann".to_string();
        assert_eq!(index.scope(&scoped), vec![ids[0]]);
        scoped.tag.clear();
        scoped.project = Some(project);
        assert_eq!(index.scope(&scoped), vec![ids[0]]);
        scoped.project = None;
        scoped.status = Some(ReadState::Read);
        assert_eq!(index.scope(&scoped), vec![ids[0]]);
        scoped.status = None;
        scoped.has_pdf = true;
        assert_eq!(index.scope(&scoped), vec![ids[0]]);
        assert!(scoped.includes(&with_pdf));
        // Empty facet value with no postings scopes to nothing.
        scoped.has_pdf = false;
        scoped.year = "1999".to_string();
        assert!(index.scope(&scoped).is_empty());

        let q = query("graph", RetrievalMode::Hybrid);
        assert!(index.search(&q, Some(&HashSet::new()), 10).is_empty());
        let only_second: HashSet<PaperId> = [ids[1]].into_iter().collect();
        let hits = index.search(&q, Some(&only_second), 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, ids[1]);
    }

    #[test]
    fn literal_and_empty_keep_query_order() {
        let (index, ids) = index_of(vec![
            paper("Beta Graph", "B", "", "", "2020", &[]),
            paper("Alpha Graph", "A", "", "", "2019", &[]),
            paper("Gamma Other", "G", "", "", "2021", &[]),
        ]);
        let literal = query("graph", RetrievalMode::Literal);
        let hits = index.search(&literal, None, 10);
        assert_eq!(
            hits.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![ids[1], ids[0]]
        );
        let empty = index.search(&LibraryQuery::default(), None, 10);
        assert_eq!(
            empty.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![ids[1], ids[0], ids[2]]
        );
        assert!(empty.iter().all(|r| r.field == HitField::Unfiltered));
        assert!(index.search(&literal, None, 0).is_empty());
    }

    #[test]
    fn deterministic_ties_and_no_signal() {
        let (index, ids) = index_of(vec![
            paper("Identical Graph Title", "A", "", "", "2020", &[]),
            paper("Identical Graph Title", "B", "", "", "2020", &[]),
        ]);
        let q = query("identical graph title", RetrievalMode::Reranked);
        let first = index.search(&q, None, 10);
        let second = index.search(&q, None, 10);
        assert_eq!(first, second);
        let mut expected = ids.clone();
        expected.sort_unstable();
        assert_eq!(first.iter().map(|r| r.id).collect::<Vec<_>>(), expected);
        assert!(
            index
                .search(
                    &query("zzqqxx nonexistent", RetrievalMode::Hybrid),
                    None,
                    10
                )
                .is_empty()
        );
        // Weak gram-only overlap (3 of 7 query trigrams) is not signal.
        assert!(
            index
                .search(&query("zzidentzz", RetrievalMode::Hybrid), None, 10)
                .is_empty()
        );
        assert!(
            index
                .search(&query("!!! ???", RetrievalMode::Hybrid), None, 10)
                .is_empty()
        );
        assert!(
            index
                .search(&query("!!!", RetrievalMode::Literal), None, 10)
                .is_empty()
        );
    }

    #[test]
    fn reranked_phrase_beats_scattered_terms() {
        let (index, ids) = index_of(vec![
            paper("Nearest Neighbor Search Methods", "A", "", "", "2020", &[]),
            paper("Search Neighbor Nearest Survey", "B", "", "", "2020", &[]),
        ]);
        let q = query("nearest neighbor search", RetrievalMode::Reranked);
        let hits = index.search(&q, None, 10);
        assert_eq!(top_id(&hits), Some(ids[0]));
    }

    #[test]
    fn old_serialized_query_defaults() {
        let old = r#"{"text":"graph","area":"All","status":null,"year":"","venue":"","project":null,"tag":"","folder":"","order":"Title","reverse":false}"#;
        let parsed: LibraryQuery = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.retrieval, RetrievalMode::Literal);
        assert!(!parsed.has_pdf);
        let roundtrip = serde_json::to_string(&query("graph", RetrievalMode::Reranked)).unwrap();
        let back: LibraryQuery = serde_json::from_str(&roundtrip).unwrap();
        assert_eq!(back.retrieval, RetrievalMode::Reranked);
    }

    #[test]
    fn expansion_terms_are_bounded_and_bilingual() {
        let terms = EvidenceIndex::expansion_terms("HNSW vector index 检索");
        assert!(terms.len() <= 48);
        assert!(terms.iter().any(|t| t == "hnsw"));
        assert!(
            terms
                .iter()
                .any(|t| t == "检索" || t == "retrieval" || t == "search")
        );
        assert_eq!(terms, expansion_terms("HNSW vector index 检索"));
        let zh = EvidenceIndex::expansion_terms("HNSW的剪枝机制");
        assert!(
            zh.iter().any(|t| t == "pruning" || t == "prune"),
            "a Chinese pruning question must expand to the English mechanism terms, got {zh:?}"
        );
    }

    #[test]
    fn scale_smoke_large_catalog() {
        let papers: Vec<Paper> = (0..3000)
            .map(|i| {
                paper(
                    &format!("Graph Retrieval Paper tok{i}"),
                    &format!("S{i}"),
                    "",
                    "",
                    "2020",
                    &["scale"],
                )
            })
            .collect();
        let ids: Vec<PaperId> = papers.iter().map(|p| p.id).collect();
        let catalog = Catalog {
            papers,
            notes: Vec::new(),
        };
        let mut index = EvidenceIndex::default();
        assert_eq!(index.sync(&catalog, &HashMap::new()).indexed, 3000);
        assert_eq!(index.sync(&catalog, &HashMap::new()), IndexStats::default());
        let hits = index.search(&query("graph retrieval", RetrievalMode::Hybrid), None, 10);
        assert_eq!(hits.len(), 10);
        let hits = index.search(&query("tok2999", RetrievalMode::Hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[2999]));
        let mut scoped = LibraryQuery::default();
        scoped.tag = "scale".to_string();
        assert_eq!(index.scope(&scoped).len(), 3000);
    }

    #[test]
    fn exact_target_survives_candidate_cap_amid_stem_distractors() {
        // More look-alike distractors than the bounded candidate set. Each
        // repeats every DOI query piece in its title (but carries a distinct
        // arXiv stem, so none is exact), so every distractor outranks the
        // target on raw BM25; only the exact DOI partition can keep it.
        let distractors = super::MAX_CANDIDATES + 25;
        let mut papers: Vec<Paper> = (0..distractors)
            .map(|i| {
                paper(
                    &format!("{}Graph Indexing", "10 48550 arXiv 1603 09320 ".repeat(6)),
                    &format!("S{i}"),
                    "",
                    &format!("1603.{:05}", 10_000 + i),
                    "2020",
                    &[],
                )
            })
            .collect();
        let target = paper(
            "Graph Indexing",
            "TARGET",
            "10.48550/arXiv.1603.09320",
            "",
            "2016",
            &[],
        );
        let target_id = target.id;
        papers.push(target);
        let catalog = Catalog {
            papers,
            notes: Vec::new(),
        };
        let mut index = EvidenceIndex::default();
        assert_eq!(
            index.sync(&catalog, &HashMap::new()).indexed,
            distractors + 1
        );
        // Rebuild into a fresh index: selection must be identical.
        let mut rebuilt = EvidenceIndex::default();
        assert_eq!(
            rebuilt.sync(&catalog, &HashMap::new()).indexed,
            distractors + 1
        );

        let q = query(
            "https://doi.org/10.48550/arXiv.1603.09320",
            RetrievalMode::Hybrid,
        );
        for candidate_index in [&mut index, &mut rebuilt] {
            let hits = candidate_index.search(&q, None, 10);
            assert_eq!(hits.len(), 10);
            assert_eq!(top_id(&hits), Some(target_id));
            let reason = &hits[0].reason;
            assert!(
                reason.contains("identifier") || reason.contains("标识"),
                "reason: {reason}"
            );
            assert_eq!(candidate_index.search(&q, None, 1).len(), 1);
        }
        let first = index.search(&q, None, 10);
        let second = rebuilt.search(&q, None, 10);
        assert_eq!(
            first.iter().map(|r| r.id).collect::<Vec<_>>(),
            second.iter().map(|r| r.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn constellation_saved_set_round_trip_and_stale_ids() {
        let first = paper("Alpha Graph", "A", "", "", "2018", &[]);
        let second = paper("Beta Graph", "B", "", "", "2019", &[]);
        let catalog = Catalog {
            papers: vec![first.clone(), second.clone()],
            notes: Vec::new(),
        };
        let mut index = EvidenceIndex::default();
        index.sync(&catalog, &HashMap::new());

        // Saved-set round trip: frozen IDs survive serialization verbatim,
        // and a draft from before the field existed loads as unrestricted.
        let stale = PaperId::new();
        let mut query = LibraryQuery::default();
        query.constellation = Some([first.id, stale].into_iter().collect());
        let saved = serde_json::to_string(&query).unwrap();
        let loaded: LibraryQuery = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.constellation, query.constellation);
        let old = r#"{"text":"","area":"All","status":null,"year":"","venue":"","project":null,"tag":"","folder":"","order":"Title","reverse":false}"#;
        let parsed: LibraryQuery = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.constellation, None);

        // The stale ID contributes nothing; the frozen member still scopes.
        assert_eq!(index.scope(&query), vec![first.id]);
        assert!(query.includes(&first));
        assert!(!query.includes(&second));

        // After the member is deleted from the catalog the set is inert.
        let reduced = Catalog {
            papers: vec![second],
            notes: Vec::new(),
        };
        index.sync(&reduced, &HashMap::new());
        assert!(index.scope(&query).is_empty());
    }

    #[test]
    fn constellation_restricts_before_topk_and_other_facets() {
        let (index, ids) = index_of(vec![
            paper("Alpha Graph", "A", "", "", "2018", &[]),
            paper("Beta Graph", "B", "", "", "2019", &[]),
            paper("Gamma Graph", "G", "", "", "2020", &[]),
        ]);

        // Hybrid limited to one still returns the frozen member, proving the
        // restriction lands before any top-k cut.
        let mut only_gamma = query("graph", RetrievalMode::Hybrid);
        only_gamma.constellation = Some([ids[2]].into_iter().collect());
        let hits = index.search(&only_gamma, None, 1);
        assert_eq!(hits.iter().map(|r| r.id).collect::<Vec<_>>(), vec![ids[2]]);

        // Literal and empty-text searches honor the same frozen set.
        let mut literal = query("graph", RetrievalMode::Literal);
        literal.constellation = Some([ids[1]].into_iter().collect());
        let hits = index.search(&literal, None, 10);
        assert_eq!(hits.iter().map(|r| r.id).collect::<Vec<_>>(), vec![ids[1]]);
        let mut empty = LibraryQuery::default();
        empty.constellation = Some([ids[1], ids[0]].into_iter().collect());
        let hits = index.search(&empty, None, 10);
        assert_eq!(
            hits.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![ids[0], ids[1]]
        );

        // Other facets still intersect inside the frozen set.
        let mut by_year = LibraryQuery::default();
        by_year.constellation = Some([ids[0], ids[1]].into_iter().collect());
        by_year.year = "2019".to_string();
        assert_eq!(index.scope(&by_year), vec![ids[1]]);

        // Some(empty) matches nothing in every mode, text or no text.
        for mode in [
            RetrievalMode::Literal,
            RetrievalMode::Hybrid,
            RetrievalMode::Reranked,
        ] {
            let mut restricted = query("graph", mode);
            restricted.constellation = Some(std::collections::BTreeSet::new());
            assert!(index.search(&restricted, None, 10).is_empty());
        }
        let mut empty_restricted = LibraryQuery::default();
        empty_restricted.constellation = Some(std::collections::BTreeSet::new());
        assert!(index.search(&empty_restricted, None, 10).is_empty());
        assert!(index.scope(&empty_restricted).is_empty());
    }

    #[test]
    fn confidence_gate_rejects_weak_fragments() {
        let (index, ids) = index_of(vec![
            paper("Graph Indexing Methods", "ANN", "", "", "2020", &[]),
            paper("Vector Quantization", "VQ", "", "", "2022", &[]),
            paper("Identical Graph Title", "A", "", "", "2020", &[]),
        ]);
        let hybrid = RetrievalMode::Hybrid;
        // Unrelated multi-word query: no anchor at all.
        assert!(
            index
                .search(&query("quantum banana hiking", hybrid), None, 10)
                .is_empty()
        );
        // Cross-domain near-spelling: "grape" is one edit from "graph", but
        // one fuzzy anchor on a three-word query is not confidence.
        assert!(
            index
                .search(&query("grape indigo cooking", hybrid), None, 10)
                .is_empty()
        );
        // Fabricated acronym: the title initials generate "igt", but one
        // acronym coincidence beside an unmatched word is not confidence.
        assert!(
            index
                .search(&query("IGT cooking", hybrid), None, 10)
                .is_empty()
        );
        // Weak gram fragment beside one real anchor: "zzidentzz" shares
        // only 3 of 7 trigrams with "identical" and fails the gram gate;
        // "graph" alone cannot carry a two-word query.
        assert!(
            index
                .search(&query("zzidentzz graph", hybrid), None, 10)
                .is_empty()
        );

        // Valid abbreviation: the scheme token itself is a strong anchor.
        let hits = index.search(&query("ANN", hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[0]));
        // Single-edit typos on every word still rescue the right paper.
        let hits = index.search(&query("vectro quantizaton", hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[1]));
        let hits = index.search(&query("identicl", hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(ids[2]));

        // Chinese unigram overlap alone is not signal: the query shares
        // only 索 with this title and no character bigram matches.
        let (cjk_index, cjk_ids) = index_of(vec![
            paper("向量图索引", "", "", "", "2021", &[]),
            paper("Cooking Recipes", "CR", "", "", "2022", &[]),
        ]);
        assert!(
            cjk_index
                .search(&query("检索", hybrid), None, 10)
                .is_empty()
        );
        // A matched character bigram is signal again.
        let hits = cjk_index.search(&query("向量索引", hybrid), None, 10);
        assert_eq!(top_id(&hits), Some(cjk_ids[0]));
    }
}
