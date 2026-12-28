//! Hybrid evidence search: metadata ranking fused with scoped literal hits.
//! The metadata index lock is held only to copy owned results; database and
//! file rechecks below never run under it, so UI `try_read` cannot stall here.

use super::Service;
use crate::flow::library::project_note_search_scope;
use rd_core::{DeskError, DocumentId, FileRef, PaperId, Result, Revision, tr, trf};
use rd_library::{Hit, HitField, LibraryQuery, Paper, SearchArea, expansion_terms};
use std::collections::{HashMap, HashSet};

/// Final paper cap, applied only after facets, scope and dedup (never before).
pub(super) const MAX_PAPERS: usize = 200;
const META_POOL: usize = 512;
const FTS_EXACT_LIMIT: usize = 1024;
const FTS_TOKEN_LIMIT: usize = 512;
/// Hard bound for saturated-pass expansion; hitting it sets `capped`.
const BACKFILL_HARD_LIMIT: usize = 8192;
const EXPANSION_CAP: usize = 24;
const META_ORDER_BASE: usize = 1_000_000;

pub(super) struct HybridOutcome {
    pub(super) hits: Vec<Hit>,
    pub(super) notes: HashMap<DocumentId, String>,
    pub(super) stale_notes: bool,
    pub(super) reasons: HashMap<PaperId, String>,
    pub(super) capped: bool,
    pub(super) weak: bool,
}

#[derive(Clone)]
struct EvidenceHit {
    hit: Hit,
    exact: bool,
    from_fts: bool,
    strong: bool,
    order: usize,
}

#[derive(Default)]
struct Candidate {
    meta_rank: Option<usize>,
    meta_reason: String,
    evidences: Vec<EvidenceHit>,
}

struct Scored {
    id: PaperId,
    cand: Candidate,
    best: EvidenceHit,
    tier: u8,
    fusion: f64,
    rerank: f64,
}

fn field_area(field: HitField) -> SearchArea {
    match field {
        HitField::Title | HitField::Authors | HitField::Metadata => SearchArea::Metadata,
        HitField::Notes | HitField::Report => SearchArea::Notes,
        HitField::Original => SearchArea::Original,
        HitField::Translation => SearchArea::Translation,
        HitField::Unfiltered => SearchArea::All,
    }
}

fn area_allows(area: SearchArea, field: HitField) -> bool {
    area == SearchArea::All || area == field_area(field)
}

fn field_priority(field: HitField) -> u8 {
    match field {
        HitField::Title => 0,
        HitField::Authors => 1,
        HitField::Metadata => 2,
        HitField::Report => 3,
        HitField::Original => 4,
        HitField::Translation => 5,
        HitField::Notes => 6,
        HitField::Unfiltered => 7,
    }
}

fn field_bonus(field: HitField) -> f64 {
    match field {
        HitField::Title => 0.30,
        HitField::Authors => 0.20,
        HitField::Metadata => 0.15,
        HitField::Report => 0.10,
        HitField::Original => 0.08,
        HitField::Translation => 0.06,
        HitField::Notes => 0.05,
        HitField::Unfiltered => 0.0,
    }
}

/// The paper's currently selected version, only when still in its version list.
fn current_sha(paper: &Paper) -> Option<Revision> {
    paper
        .meta
        .sha
        .filter(|sha| paper.versions.iter().any(|v| v.sha == *sha))
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    !needle.is_empty() && haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn strip_version(value: &str) -> &str {
    if let Some(pos) = value.rfind('v') {
        let suffix = &value[pos + 1..];
        if !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit())
            && value[..pos].contains('.')
        {
            return &value[..pos];
        }
    }
    value
}

fn exact_identifier(paper: &Paper, needle: &str) -> bool {
    let raw = needle.trim();
    if raw.is_empty() {
        return false;
    }
    let lower = raw.to_lowercase();
    let stripped = lower
        .strip_prefix("https://doi.org/")
        .or_else(|| lower.strip_prefix("http://doi.org/"))
        .or_else(|| lower.strip_prefix("doi:"))
        .unwrap_or(&lower)
        .trim();
    let mut values = vec![
        paper.meta.doi.to_lowercase(),
        paper.meta.arxiv.to_lowercase(),
        paper.key.to_lowercase(),
        paper.meta.key.to_lowercase(),
        paper.meta.scheme_name.to_lowercase(),
        paper.meta.title.to_lowercase(),
    ];
    if let Some(sha) = paper.meta.sha {
        values.push(sha.to_string());
    }
    values.iter().any(|value| {
        !value.is_empty()
            && (value == &lower
                || value == stripped
                || strip_version(value) == strip_version(stripped))
    })
}

/// Reciprocal-rank fusion of the metadata rank and the first scoped FTS hit.
fn fusion_score(meta_rank: Option<usize>, fts_order: Option<usize>) -> f64 {
    let meta = meta_rank.map_or(0.0, |rank| 1.0 / (61.0 + rank as f64));
    let fts = fts_order.map_or(0.0, |order| 1.0 / (61.0 + order as f64));
    meta + fts
}

fn tier_for(cand: &Candidate, paper: &Paper, needle: &str) -> u8 {
    if exact_identifier(paper, needle) {
        return 0;
    }
    if cand.evidences.iter().any(|e| {
        e.from_fts
            && e.exact
            && matches!(
                e.hit.field,
                HitField::Title | HitField::Authors | HitField::Metadata
            )
    }) {
        return 0;
    }
    if cand.evidences.iter().any(|e| e.exact) {
        1
    } else {
        2
    }
}

const COVERAGE_THRESHOLD: f64 = 0.5;
const STOPWORDS: &[&str] = &[
    "a", "an", "the", "of", "in", "on", "at", "for", "to", "and", "or", "by", "with", "is", "are",
    "was", "were", "be", "via", "from", "as", "it", "its", "this", "that", "these", "those", "how",
    "does", "do", "what", "which", "when", "why", "can", "could",
];

/// Query units for literal coverage: ASCII words minus stopwords; non-ASCII
/// runs contribute character bigrams (a lone character contributes itself).
fn content_units(query: &str) -> Vec<String> {
    let mut units: Vec<String> = Vec::new();
    for run in query.split(|c: char| !c.is_alphanumeric()) {
        if run.is_empty() {
            continue;
        }
        if run.is_ascii() {
            let word = run.to_lowercase();
            if !STOPWORDS.contains(&word.as_str()) && !units.contains(&word) {
                units.push(word);
            }
        } else {
            let chars: Vec<char> = run.chars().collect();
            if chars.len() == 1 {
                let unit = chars[0].to_string();
                if !units.contains(&unit) {
                    units.push(unit);
                }
            } else {
                for pair in chars.windows(2) {
                    let unit: String = pair.iter().collect::<String>().to_lowercase();
                    if !units.contains(&unit) {
                        units.push(unit);
                    }
                }
            }
        }
    }
    units
}

fn literal_coverage(units: &[String], text: &str) -> f64 {
    if units.is_empty() {
        return 0.0;
    }
    let haystack = text.to_lowercase();
    let covered = units
        .iter()
        .filter(|unit| haystack.contains(&unit.to_lowercase()))
        .count();
    covered as f64 / units.len() as f64
}

fn metadata_haystack(paper: &Paper) -> String {
    let mut haystack = String::new();
    for (_, value) in paper.index_fields() {
        haystack.push_str(&value);
        haystack.push(' ');
    }
    haystack.push_str(&paper.tags.join(" "));
    haystack
}

/// Weak means every returned hit is expansion-only: none exact, none strong.
fn results_weak<'a>(bests: impl Iterator<Item = &'a EvidenceHit>) -> bool {
    let mut any = false;
    for best in bests {
        any = true;
        if best.strong || best.exact {
            return false;
        }
    }
    any
}

fn term_coverage(paper: &Paper, terms: &[String]) -> f64 {
    literal_coverage(terms, &metadata_haystack(paper))
}

fn push_evidence(candidates: &mut HashMap<PaperId, Candidate>, id: PaperId, evidence: EvidenceHit) {
    candidates.entry(id).or_default().evidences.push(evidence);
}

/// Order by the score of the chosen mode over every scored candidate.
/// No fusion pre-truncate: rerank scores are already computed for all.
fn sort_scored(scored: &mut [Scored], reranked: bool) {
    scored.sort_by(|a, b| {
        let by_score = if reranked {
            b.rerank.partial_cmp(&a.rerank)
        } else {
            b.fusion.partial_cmp(&a.fusion)
        };
        a.tier
            .cmp(&b.tier)
            .then_with(|| by_score.unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn page_of(hit: &Hit) -> u32 {
    hit.page.map_or(0, |(_, page)| page)
}

fn reason_for(cand: &Candidate, best: &EvidenceHit) -> String {
    let label = best.hit.field.label();
    if best.from_fts && best.exact {
        return match best.hit.field {
            HitField::Original => trf!(
                "Exact phrase on original page {}",
                "原文第 {} 页精确匹配",
                page_of(&best.hit)
            ),
            HitField::Translation => trf!(
                "Exact phrase in translation on page {}",
                "译文第 {} 页精确匹配",
                page_of(&best.hit)
            ),
            HitField::Report => tr!("Exact phrase in report", "报告正文精确匹配").to_owned(),
            _ => trf!("Exact phrase in {}", "精确匹配于{}", label),
        };
    }
    let meta = cand.meta_reason.trim();
    if !meta.is_empty() {
        return meta.to_owned();
    }
    match best.hit.field {
        HitField::Original => trf!(
            "Matched original page {}",
            "原文第 {} 页命中关键词",
            page_of(&best.hit)
        ),
        HitField::Translation => trf!(
            "Matched translation page {}",
            "译文第 {} 页命中关键词",
            page_of(&best.hit)
        ),
        _ => trf!("Matched by search terms in {}", "在{}中命中关键词", label),
    }
}

impl Service {
    /// Validate one scoped FTS row against the frozen catalog and live note
    /// revisions. Returns true when the row produced a hit or a notes entry.
    #[allow(clippy::too_many_arguments)]
    fn process_hybrid_row(
        &self,
        query: &LibraryQuery,
        scoped: &HashSet<PaperId>,
        report_owner: &HashMap<DocumentId, PaperId>,
        version_owner: &HashMap<Revision, Option<PaperId>>,
        candidates: &mut HashMap<PaperId, Candidate>,
        notes: &mut HashMap<DocumentId, String>,
        stale_notes: &mut bool,
        note_state: &mut HashMap<DocumentId, (bool, bool)>,
        needle: &str,
        units: &[String],
        coverage_cache: &mut HashMap<PaperId, f64>,
        exact: bool,
        key: &str,
        snippet: String,
        order: usize,
    ) -> bool {
        let mut parts = key.split(':');
        match parts.next() {
            Some("paper") => {
                let (Some(id_text), Some(field_text), None) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    return false;
                };
                let Ok(id) = id_text.parse::<PaperId>() else {
                    return false;
                };
                if !scoped.contains(&id) {
                    return false;
                }
                let Some(paper) = self.paper_by_id(id) else {
                    return false;
                };
                if !query.includes(paper) {
                    return false;
                }
                let field = match field_text {
                    "title" => HitField::Title,
                    "authors" => HitField::Authors,
                    "metadata" => HitField::Metadata,
                    "note" => HitField::Notes,
                    _ => return false,
                };
                if !area_allows(query.area, field) {
                    return false;
                }
                // Expansion-only metadata rows need the ranker's approval, an
                // exact identifier, or meaningful literal coverage. Exact
                // phrase rows already passed all three by construction.
                if !exact
                    && !candidates
                        .get(&id)
                        .is_some_and(|cand| cand.meta_rank.is_some())
                {
                    let coverage = *coverage_cache
                        .entry(id)
                        .or_insert_with(|| literal_coverage(units, &metadata_haystack(paper)));
                    if coverage < COVERAGE_THRESHOLD && !exact_identifier(paper, needle) {
                        return false;
                    }
                }
                push_evidence(
                    candidates,
                    id,
                    EvidenceHit {
                        hit: Hit {
                            paper: id,
                            note: None,
                            page: None,
                            field,
                            snippet,
                        },
                        exact,
                        from_fts: true,
                        strong: true,
                        order,
                    },
                );
                true
            }
            Some("note") => {
                let (Some(id_text), None) = (parts.next(), parts.next()) else {
                    return false;
                };
                let Ok(id) = id_text.parse::<DocumentId>() else {
                    return false;
                };
                let Some(note) = self.note_by_id(id).filter(|n| n.online) else {
                    return false;
                };
                let (current, belongs) = *note_state.entry(id).or_insert_with(|| {
                    match self.document(&FileRef {
                        root: self.db.root,
                        path: note.path.clone(),
                    }) {
                        Ok(doc) => (doc.revision == Some(note.revision), self.belongs(&doc.text)),
                        Err(_) => (false, false),
                    }
                });
                if !current {
                    *stale_notes = true;
                    return false;
                }
                if note.report {
                    if !area_allows(query.area, HitField::Report) {
                        return false;
                    }
                    let Some(&owner) = report_owner.get(&id) else {
                        return false;
                    };
                    if !scoped.contains(&owner) {
                        return false;
                    }
                    let Some(paper) = self.paper_by_id(owner) else {
                        return false;
                    };
                    if !query.includes(paper) {
                        return false;
                    }
                    let strong = exact || literal_coverage(units, &snippet) >= COVERAGE_THRESHOLD;
                    push_evidence(
                        candidates,
                        owner,
                        EvidenceHit {
                            hit: Hit {
                                paper: owner,
                                note: Some(id),
                                page: None,
                                field: HitField::Report,
                                snippet,
                            },
                            exact,
                            from_fts: true,
                            strong,
                            order,
                        },
                    );
                    true
                } else if belongs
                    && area_allows(query.area, HitField::Notes)
                    && query.project.is_none_or(|pid| pid == self.db.project_id)
                    && query.constellation.is_none()
                    && (exact || literal_coverage(units, &snippet) >= COVERAGE_THRESHOLD)
                {
                    notes.entry(id).or_insert(snippet);
                    true
                } else {
                    false
                }
            }
            Some("page") => {
                let (Some(sha_text), Some(page_text), Some(part), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return false;
                };
                let (Ok(sha), Ok(page)) = (sha_text.parse::<Revision>(), page_text.parse::<u32>())
                else {
                    return false;
                };
                if page == 0 {
                    return false;
                }
                let Some(&Some(owner)) = version_owner.get(&sha) else {
                    return false;
                };
                if !scoped.contains(&owner) {
                    return false;
                }
                let Some(paper) = self.paper_by_id(owner) else {
                    return false;
                };
                if !query.includes(paper) || current_sha(paper) != Some(sha) {
                    return false;
                }
                let field = match part {
                    "original" => HitField::Original,
                    "translation" => HitField::Translation,
                    _ => return false,
                };
                if !area_allows(query.area, field) {
                    return false;
                }
                let strong = exact || literal_coverage(units, &snippet) >= COVERAGE_THRESHOLD;
                push_evidence(
                    candidates,
                    owner,
                    EvidenceHit {
                        hit: Hit {
                            paper: owner,
                            note: None,
                            page: Some((sha, page)),
                            field,
                            snippet,
                        },
                        exact,
                        from_fts: true,
                        strong,
                        order,
                    },
                );
                true
            }
            _ => false,
        }
    }

    pub(super) fn results_hybrid(&self, query: LibraryQuery) -> Result<HybridOutcome> {
        let needle = query.text.trim().to_owned();
        if needle.contains('\0') {
            return Err(DeskError::Invalid(
                tr!(
                    "Remove null characters from the search term and try again.",
                    "检索词含空字符，请移除后重试。"
                )
                .into(),
            ));
        }
        self.ensure_evidence();

        // Facet scope comes from the metadata index, then is rechecked exactly
        // against the frozen catalog. The read lock ends before any FTS or
        // file work, so a UI reader is never blocked behind this search.
        let scoped_from_index = {
            let guard = self
                .evidence_index
                .read()
                .unwrap_or_else(|e| e.into_inner());
            guard.scope(&query)
        };
        let mut scoped: HashSet<PaperId> = HashSet::new();
        let mut scoped_ids: Vec<PaperId> = Vec::new();
        for id in scoped_from_index {
            if scoped.contains(&id) {
                continue;
            }
            // Insert into the scoped set only after the exact facet recheck.
            let Some(paper) = self.paper_by_id(id) else {
                continue;
            };
            if !query.includes(paper) {
                continue;
            }
            scoped.insert(id);
            scoped_ids.push(id);
        }
        if scoped.is_empty() {
            // Index lag guard only: the same exact facets over the frozen
            // catalog. Zero allowable papers still yields no fallback hits.
            for paper in &self.book.papers {
                if query.includes(paper) {
                    scoped.insert(paper.id);
                    scoped_ids.push(paper.id);
                }
            }
        }

        // Original/Translation ranked fields are gated out below, so a
        // metadata search cannot contribute there; scoped FTS is authority.
        let ranked = if scoped.is_empty()
            || matches!(query.area, SearchArea::Original | SearchArea::Translation)
        {
            Vec::new()
        } else {
            let guard = self
                .evidence_index
                .read()
                .unwrap_or_else(|e| e.into_inner());
            guard.search(&query, Some(&scoped), META_POOL)
        };
        let mut budget_truncated = ranked.len() >= META_POOL;

        let needs_pages = matches!(
            query.area,
            SearchArea::All | SearchArea::Original | SearchArea::Translation
        );
        let needs_reports = matches!(query.area, SearchArea::All | SearchArea::Notes);
        let mut report_owner: HashMap<DocumentId, PaperId> = HashMap::new();
        let mut version_owner: HashMap<Revision, Option<PaperId>> = HashMap::new();
        if needs_pages || needs_reports {
            for paper in &self.book.papers {
                if needs_reports {
                    for id in &paper.reports {
                        report_owner.insert(*id, paper.id);
                    }
                }
                if needs_pages && let Some(sha) = current_sha(paper) {
                    version_owner
                        .entry(sha)
                        .and_modify(|owner| {
                            if *owner != Some(paper.id) {
                                *owner = None;
                            }
                        })
                        .or_insert(Some(paper.id));
                }
            }
        }

        let mut candidates: HashMap<PaperId, Candidate> = HashMap::new();
        let mut notes: HashMap<DocumentId, String> = HashMap::new();
        let mut stale_notes = false;

        for (rank, item) in ranked.iter().enumerate() {
            if !scoped.contains(&item.id) || !area_allows(query.area, item.field) {
                continue;
            }
            let cand = candidates.entry(item.id).or_default();
            cand.meta_rank = Some(rank);
            cand.meta_reason.clone_from(&item.reason);
            // Only paper-level fields can become a hit without a scoped row;
            // page and report anchors must come from validated FTS keys.
            if matches!(
                item.field,
                HitField::Title | HitField::Authors | HitField::Metadata | HitField::Notes
            ) {
                cand.evidences.push(EvidenceHit {
                    exact: contains_ci(&item.snippet, &needle),
                    hit: Hit {
                        paper: item.id,
                        note: None,
                        page: None,
                        field: item.field,
                        snippet: item.snippet.clone(),
                    },
                    from_fts: false,
                    strong: true,
                    order: META_ORDER_BASE + rank,
                });
            }
        }

        let mut token_terms: Vec<String> = Vec::new();
        for term in expansion_terms(&needle) {
            let term = term.trim().to_owned();
            if term.is_empty()
                || term.contains('\0')
                || term.eq_ignore_ascii_case(&needle)
                || token_terms.iter().any(|t| t.eq_ignore_ascii_case(&term))
            {
                continue;
            }
            token_terms.push(term);
            if token_terms.len() >= EXPANSION_CAP {
                break;
            }
        }
        // The query's own words stay recallable even when expansion only
        // offers synonyms that the scoped bodies do not contain.
        for term in needle.split(|c: char| !c.is_alphanumeric()) {
            if token_terms.len() >= EXPANSION_CAP + 8 {
                break;
            }
            let term = term.trim().to_owned();
            if !term.is_empty()
                && !term.contains('\0')
                && !token_terms.iter().any(|t| t.eq_ignore_ascii_case(&term))
            {
                token_terms.push(term);
            }
        }

        // Only currently selected, unambiguous versions of scoped papers may
        // consume FTS budget. Historical versions stay reachable in Literal.
        let mut shas: Vec<Revision> = Vec::new();
        if needs_pages {
            let mut seen_sha: HashSet<Revision> = HashSet::new();
            for id in &scoped_ids {
                let Some(paper) = self.paper_by_id(*id) else {
                    continue;
                };
                if let Some(sha) = current_sha(paper)
                    && version_owner.get(&sha) == Some(&Some(*id))
                    && seen_sha.insert(sha)
                {
                    shas.push(sha);
                }
            }
        }

        // SearchArea selects whole document types. Out-of-area rows are never
        // offered to a scoped pass, so they cannot starve an in-scope hit
        // behind a per-pass limit.
        let paper_fields: &[&str] = match query.area {
            SearchArea::Metadata => &["title", "authors", "metadata"],
            SearchArea::Notes => &["note"],
            SearchArea::All => &["title", "authors", "metadata", "note"],
            SearchArea::Original | SearchArea::Translation => &[],
        };
        let mut global_keys: Vec<String> = Vec::new();
        for id in &scoped_ids {
            for field in paper_fields {
                global_keys.push(format!("paper:{id}:{field}"));
            }
        }
        if matches!(query.area, SearchArea::All | SearchArea::Original) {
            for sha in &shas {
                global_keys.push(format!("page:{sha}:original"));
            }
        }

        // Notes follow the scan partitions: shared reports live in the global
        // scope, everything else visible lives in the project-note scope.
        // Reports are offered only for scoped owners; other visible notes
        // keep the legacy notes-map reach in Notes/All areas.
        let mut global_note_keys: Vec<String> = Vec::new();
        let mut project_note_keys: Vec<String> = Vec::new();
        if matches!(query.area, SearchArea::All | SearchArea::Notes) {
            let scoped_report_ids: HashSet<DocumentId> = scoped_ids
                .iter()
                .filter_map(|id| self.paper_by_id(*id))
                .flat_map(|paper| paper.reports.iter().copied())
                .collect();
            for note in self.book.notes.iter().filter(|note| note.online) {
                if note.report {
                    if !scoped_report_ids.contains(&note.id) {
                        continue;
                    }
                    if note.project.is_none() {
                        global_note_keys.push(format!("note:{}", note.id));
                    } else if self.db.project_name.is_some() {
                        project_note_keys.push(format!("note:{}", note.id));
                    }
                } else if self.db.project_name.is_some()
                    && query.project.is_none_or(|pid| pid == self.db.project_id)
                    && query.constellation.is_none()
                {
                    // Plain notes are unowned: a constellation facet selects
                    // papers, so it never exposes them.
                    project_note_keys.push(format!("note:{}", note.id));
                }
            }
        }
        global_keys.extend(global_note_keys);

        let mut partitions: Vec<(String, Vec<String>)> = Vec::new();
        if !global_keys.is_empty() {
            partitions.push((self.db.search_scope.clone(), global_keys));
        }
        if matches!(query.area, SearchArea::All | SearchArea::Translation) && !shas.is_empty() {
            let keys = shas
                .iter()
                .map(|sha| format!("page:{sha}:translation"))
                .collect();
            partitions.push((format!("{}/library", self.db.project), keys));
        }
        if !project_note_keys.is_empty() {
            partitions.push((
                project_note_search_scope(&self.db.project),
                project_note_keys,
            ));
        }

        // Exact phrase first, then batched expansion terms per partition.
        // Scope and allowed keys are enforced by the store before its limit.
        // A saturated pass expands only when invalid rows or duplicates
        // starve its viable survivor count below the current bound; a full
        // valid pool is never re-fetched. Final saturation marks `capped`.
        let mut passes: Vec<(usize, bool)> = Vec::new();
        for partition in 0..partitions.len() {
            passes.push((partition, true));
        }
        if !token_terms.is_empty() {
            for partition in 0..partitions.len() {
                passes.push((partition, false));
            }
        }
        let mut limits: Vec<usize> = passes
            .iter()
            .map(|&(_, exact)| {
                if exact {
                    FTS_EXACT_LIMIT
                } else {
                    FTS_TOKEN_LIMIT
                }
            })
            .collect();
        let mut survivors: Vec<usize> = vec![0; passes.len()];
        let mut saturated: Vec<bool> = vec![false; passes.len()];
        let mut seen: HashSet<String> = HashSet::new();
        let mut note_state: HashMap<DocumentId, (bool, bool)> = HashMap::new();
        let units = content_units(&needle);
        let mut coverage_cache: HashMap<PaperId, f64> = HashMap::new();
        let mut order = 0usize;
        for round in 0..4 {
            let mut expanded = false;
            for (pass_index, &(partition, exact)) in passes.iter().enumerate() {
                if round > 0 {
                    if !(saturated[pass_index]
                        && survivors[pass_index] < limits[pass_index]
                        && limits[pass_index] < BACKFILL_HARD_LIMIT)
                    {
                        continue;
                    }
                    limits[pass_index] = (limits[pass_index] * 4).min(BACKFILL_HARD_LIMIT);
                    expanded = true;
                }
                let (scope, keys) = &partitions[partition];
                let terms: &[String] = if exact {
                    std::slice::from_ref(&needle)
                } else {
                    &token_terms
                };
                let fetched = self
                    .db
                    .store
                    .scoped_hits(scope, keys, terms, limits[pass_index])?;
                saturated[pass_index] = fetched.len() >= limits[pass_index];
                for (key, snippet) in fetched {
                    if !seen.insert(key.clone()) {
                        continue;
                    }
                    if self.process_hybrid_row(
                        &query,
                        &scoped,
                        &report_owner,
                        &version_owner,
                        &mut candidates,
                        &mut notes,
                        &mut stale_notes,
                        &mut note_state,
                        &needle,
                        &units,
                        &mut coverage_cache,
                        exact,
                        &key,
                        snippet,
                        order,
                    ) {
                        survivors[pass_index] += 1;
                    }
                    order += 1;
                }
            }
            if round > 0 && !expanded {
                break;
            }
        }
        budget_truncated |= saturated.iter().any(|s| *s);

        let mut scored: Vec<Scored> = Vec::new();
        for (id, cand) in candidates {
            if cand.evidences.is_empty() {
                continue;
            }
            let Some(paper) = self.paper_by_id(id) else {
                continue;
            };
            let best_index = cand
                .evidences
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| {
                    (
                        std::cmp::Reverse(e.exact),
                        field_priority(e.hit.field),
                        e.order,
                    )
                })
                .map(|(index, _)| index)
                .unwrap_or_default();
            let best = cand.evidences[best_index].clone();
            let fts_order = cand
                .evidences
                .iter()
                .filter(|e| e.from_fts)
                .map(|e| e.order)
                .min();
            let fusion = fusion_score(cand.meta_rank, fts_order);
            let coverage = term_coverage(paper, &token_terms);
            let exact_bonus = if best.exact || exact_identifier(paper, &needle) {
                0.5
            } else {
                0.0
            };
            let length_penalty = best.hit.snippet.chars().count().min(500) as f64 / 500.0 * 0.05;
            let rerank =
                fusion * (1.0 + field_bonus(best.hit.field)) + exact_bonus + 0.25 * coverage
                    - length_penalty;
            scored.push(Scored {
                tier: tier_for(&cand, paper, &needle),
                id,
                cand,
                best,
                fusion,
                rerank,
            });
        }

        let reranked = query.retrieval == rd_library::RetrievalMode::Reranked;
        sort_scored(&mut scored, reranked);
        let capped = scored.len() > MAX_PAPERS || budget_truncated;
        let weak = results_weak(scored.iter().take(MAX_PAPERS).map(|item| &item.best));

        let mut hits = Vec::new();
        let mut reasons = HashMap::new();
        for item in scored.into_iter().take(MAX_PAPERS) {
            reasons.insert(item.id, reason_for(&item.cand, &item.best));
            hits.push(item.best.hit);
        }
        Ok(HybridOutcome {
            hits,
            notes,
            stale_notes,
            reasons,
            capped,
            weak,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_gate_preserves_selected_fulltext_areas() {
        assert!(area_allows(SearchArea::All, HitField::Original));
        assert!(area_allows(SearchArea::Original, HitField::Original));
        assert!(!area_allows(SearchArea::Original, HitField::Title));
        assert!(area_allows(SearchArea::Metadata, HitField::Metadata));
        assert!(!area_allows(SearchArea::Metadata, HitField::Report));
        assert!(area_allows(SearchArea::Notes, HitField::Report));
        assert!(area_allows(SearchArea::Translation, HitField::Translation));
        assert!(!area_allows(SearchArea::Translation, HitField::Original));
    }

    #[test]
    fn exact_identifier_accepts_doi_prefix_and_arxiv_version() {
        let mut paper = Paper::default();
        paper.meta.doi = "10.48550/arXiv.1603.09320".into();
        paper.meta.arxiv = "1603.09320".into();
        assert!(exact_identifier(&paper, "doi:10.48550/arXiv.1603.09320"));
        assert!(exact_identifier(
            &paper,
            "https://doi.org/10.48550/arXiv.1603.09320"
        ));
        assert!(exact_identifier(&paper, "1603.09320v2"));
        assert!(!exact_identifier(&paper, "1603.0932"));
        assert!(!exact_identifier(&paper, "unrelated terms here"));
    }

    #[test]
    fn reranked_sort_considers_every_candidate_without_fusion_truncate() {
        let mut scored = Vec::new();
        let mut winner = PaperId::new();
        for i in 0..450 {
            let id = PaperId::new();
            let fusion = 1.0 / (i as f64 + 1.0);
            let rerank = if i == 449 {
                winner = id;
                10.0
            } else {
                fusion
            };
            scored.push(Scored {
                id,
                cand: Candidate::default(),
                best: EvidenceHit {
                    hit: Hit {
                        paper: id,
                        note: None,
                        page: None,
                        field: HitField::Title,
                        snippet: String::new(),
                    },
                    exact: false,
                    from_fts: false,
                    strong: false,
                    order: i,
                },
                tier: 0,
                fusion,
                rerank,
            });
        }
        sort_scored(&mut scored, false);
        assert_ne!(scored[0].id, winner);
        sort_scored(&mut scored, true);
        assert_eq!(scored[0].id, winner);
    }

    #[test]
    fn content_units_drop_en_stopwords_and_use_cjk_bigrams() {
        assert_eq!(
            content_units("the Vector index for recall"),
            vec!["vector", "index", "recall"]
        );
        assert_eq!(content_units("向量检索"), vec!["向量", "量检", "检索"]);
        assert_eq!(content_units("向量 检索"), vec!["向量", "检索"]);
        let units = content_units("zeta quokka vesper");
        assert!(literal_coverage(&units, "only zeta here") < COVERAGE_THRESHOLD);
        assert!(literal_coverage(&units, "vesper quokka zeta together") >= COVERAGE_THRESHOLD);
        let zh_units = content_units("向量 检索 延迟");
        assert!(literal_coverage(&zh_units, "延迟影响向量检索性能") >= COVERAGE_THRESHOLD);
        assert!(literal_coverage(&zh_units, "存储技术手册") < COVERAGE_THRESHOLD);
    }

    #[test]
    fn weak_only_when_every_returned_hit_is_expansion_only() {
        let hit = |strong: bool, exact: bool| EvidenceHit {
            hit: Hit {
                paper: PaperId::new(),
                note: None,
                page: None,
                field: HitField::Title,
                snippet: String::new(),
            },
            exact,
            from_fts: true,
            strong,
            order: 0,
        };
        assert!(!results_weak([].iter()));
        assert!(results_weak([hit(false, false), hit(false, false)].iter()));
        assert!(!results_weak([hit(false, false), hit(true, false)].iter()));
        assert!(!results_weak([hit(false, true)].iter()));
    }

    #[test]
    fn fusion_prefers_earlier_ranks_and_contains_is_case_insensitive() {
        assert!(contains_ci("Graph Search", "graph"));
        assert!(!contains_ci("Graph Search", ""));
        assert!(fusion_score(Some(0), None) > fusion_score(Some(9), None));
        assert!(fusion_score(None, Some(0)) > fusion_score(None, Some(9)));
        assert!(fusion_score(Some(0), Some(0)) > fusion_score(Some(0), None));
        assert_eq!(field_priority(HitField::Title), 0);
        assert!(field_priority(HitField::Title) < field_priority(HitField::Original));
    }
}
