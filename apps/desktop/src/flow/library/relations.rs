// Sparse computed bibliography relations from postings only (no all-pairs comparisons).
use rd_core::{tr, trf, DocumentId, PaperId, ProjectId};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Weak},
};

#[cfg(test)]
mod graph_tests;
mod reports;
mod similarity;

/// One undirected pair of positions in the catalog used to build this index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Connection {
    pub a: usize,
    pub b: usize,
    pub signals: Vec<Signal>,
}

/// Report direction identifies the linking document, not a citation or ancestry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Signal {
    Report { from: usize, note: DocumentId },
    Tag(String),
    Category(String),
    Author(String),
    Term(String),
}

type Pairs = BTreeMap<(usize, usize), Vec<Signal>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub id: PaperId,
    pub reasons: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Topic {
    pub name: String,
    pub tag: bool,
    pub count: usize,
}
#[derive(Default)]
struct Posting {
    display: String,
    papers: Vec<usize>,
    representative: usize,
}

impl Posting {
    fn add(&mut self, display: String, pos: usize, order: &[(bool, PaperId)]) {
        // Prefer a shared spelling even if a private paper occurred first in the catalog.
        if self.papers.is_empty() || order[pos] < order[self.representative] {
            self.representative = pos;
            self.display = display;
        }
        self.papers.push(pos);
    }
}
#[derive(Default)]
pub(crate) struct Index {
    ids: Vec<PaperId>,
    tags_by_paper: Vec<Vec<String>>,
    folders_by_paper: Vec<Vec<String>>,
    authors_by_paper: Vec<Vec<String>>,
    projects_by_paper: Vec<Vec<ProjectId>>,
    tag_postings: HashMap<String, Posting>,
    folder_postings: HashMap<String, Posting>,
    author_postings: HashMap<String, Posting>,
    project_postings: HashMap<ProjectId, Vec<usize>>,
    pos_by_id: HashMap<PaperId, usize>,
    topics: Vec<Topic>,
    years: Vec<(String, usize)>,
    connections: Vec<Connection>,
}

fn display_name(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn valid_year(raw: &str) -> Option<String> {
    let year = raw.trim();
    (year.len() == 4 && year != "0000" && year.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| year.to_string())
}
fn add_names(
    names: &[String],
    pos: usize,
    order: &[(bool, PaperId)],
    postings: &mut HashMap<String, Posting>,
) -> Vec<String> {
    let mut keys = Vec::new();
    for raw in names {
        let display = display_name(raw);
        if display.is_empty() {
            continue;
        }
        let key = display.to_lowercase();
        let posting = postings.entry(key.clone()).or_default();
        if posting.papers.last() != Some(&pos) {
            posting.add(display, pos, order);
            keys.push(key);
        }
    }
    keys
}

fn split_ci(text: &str, needle: &str) -> Vec<String> {
    let haystack = text.to_ascii_lowercase();
    let mut parts = Vec::new();
    let mut start = 0;
    while let Some(relative) = haystack[start..].find(needle) {
        let at = start + relative;
        parts.push(text[start..at].to_string());
        start = at + needle.len();
    }
    parts.push(text[start..].to_string());
    parts
}

fn add_author(raw: &str, out: &mut Vec<(String, String)>, seen: &mut HashSet<String>) {
    let mut tokens: Vec<String> = raw
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|token| !token.is_empty())
        .collect();
    if !tokens.is_empty() && tokens[0] == "and" {
        tokens.remove(0);
    }
    let joined = tokens.join(" ");
    // Single-token and initials-only entries are incomplete identities, not authors.
    if tokens.len() < 2
        || tokens.iter().all(|token| token.chars().count() == 1)
        || matches!(
            joined.as_str(),
            "et al" | "others" | "unknown" | "anonymous" | "anon"
        )
    {
        return;
    }
    let mut sorted = tokens;
    sorted.sort();
    let key = sorted.join(" ");
    if seen.insert(key.clone()) {
        out.push((key, display_name(raw)));
    }
}

fn parse_authors(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let semicolon = raw.contains(';');
    let mut chunks = Vec::new();
    for piece in raw.split(';') {
        chunks.extend(split_ci(piece, " and "));
    }
    let strong = semicolon || chunks.len() > 1;
    for chunk in &chunks {
        for segment in chunk.split('&') {
            let segment = segment.trim();
            if segment.is_empty() {
                continue;
            }
            let parts: Vec<&str> = segment
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() < 2 {
                add_author(segment, &mut out, &mut seen);
            } else if strong && parts.len() == 2 && parts[0].split_whitespace().count() == 1 {
                add_author(segment, &mut out, &mut seen);
            }
            // Last, First
            else if parts.len() % 2 == 0
                && parts
                    .iter()
                    .all(|part| part.split_whitespace().count() == 1)
            {
                for pair in parts.chunks(2) {
                    add_author(&format!("{}, {}", pair[0], pair[1]), &mut out, &mut seen);
                }
            } else {
                for part in parts {
                    add_author(part, &mut out, &mut seen);
                }
            }
        }
    }
    out
}

impl Index {
    pub(crate) fn build(catalog: &rd_library::Catalog) -> Self {
        let mut index = Index::default();
        let mut year_map: HashMap<String, usize> = HashMap::new();
        let mut pairs = Pairs::new();
        let shared = reports::collect(catalog, &mut pairs);
        let order: Vec<_> = catalog
            .papers
            .iter()
            .zip(&shared)
            .map(|(paper, &allowed)| (!allowed, paper.id))
            .collect();
        for (pos, paper) in catalog.papers.iter().enumerate() {
            index.ids.push(paper.id);
            index.pos_by_id.entry(paper.id).or_insert(pos);
            index
                .tags_by_paper
                .push(add_names(&paper.tags, pos, &order, &mut index.tag_postings));
            index.folders_by_paper.push(add_names(
                &paper.folders,
                pos,
                &order,
                &mut index.folder_postings,
            ));
            let mut author_keys = Vec::new();
            for (key, display) in parse_authors(&paper.meta.authors) {
                author_keys.push(key.clone());
                index
                    .author_postings
                    .entry(key)
                    .or_default()
                    .add(display, pos, &order);
            }
            index.authors_by_paper.push(author_keys);
            let mut projects: Vec<ProjectId> = Vec::new();
            for project in &paper.projects {
                if projects.contains(project) {
                    continue;
                }
                projects.push(*project);
                index
                    .project_postings
                    .entry(*project)
                    .or_default()
                    .push(pos);
            }
            index.projects_by_paper.push(projects);
            if let Some(year) = valid_year(&paper.meta.year) {
                *year_map.entry(year).or_insert(0) += 1;
            }
        }
        let mut topics = Vec::new();
        for posting in index.tag_postings.values() {
            topics.push(Topic {
                name: posting.display.clone(),
                tag: true,
                count: posting.papers.len(),
            });
        }
        for posting in index.folder_postings.values() {
            topics.push(Topic {
                name: posting.display.clone(),
                tag: false,
                count: posting.papers.len(),
            });
        }
        topics.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.tag.cmp(&b.tag))
                .then_with(|| a.name.cmp(&b.name))
        });
        index.topics = topics;
        let mut years: Vec<(String, usize)> = year_map.into_iter().collect();
        years.sort_by(|a, b| a.0.cmp(&b.0));
        index.years = years;
        similarity::connect(catalog, &index, &shared, &mut pairs);
        index.connections = pairs
            .into_iter()
            .map(|((a, b), signals)| Connection { a, b, signals })
            .collect();
        index
    }

    /// Borrow the snapshot's resolved report links and bounded similarity neighborhoods.
    pub(crate) fn connections(&self) -> &[Connection] {
        &self.connections
    }
    /// The inspector displays six results. Score postings before allocating any translated labels.
    pub(crate) fn neighbors(&self, id: PaperId) -> Vec<Neighbor> {
        let Some(&pos) = self.pos_by_id.get(&id) else {
            return Vec::new();
        };
        let tags = self.tags_by_paper[pos]
            .iter()
            .map(|k| &self.tag_postings[k]);
        let folders = self.folders_by_paper[pos]
            .iter()
            .map(|k| &self.folder_postings[k]);
        let authors = self.authors_by_paper[pos]
            .iter()
            .map(|k| &self.author_postings[k]);
        let projects = self.projects_by_paper[pos]
            .iter()
            .map(|id| &self.project_postings[id]);
        let named = tags.clone().chain(folders.clone()).chain(authors.clone());
        if !named.clone().any(|p| p.papers.len() > 1) && !projects.clone().any(|p| p.len() > 1) {
            return Vec::new();
        }

        // Project overlap contributes one reason even if both papers belong to several projects.
        let mut scores = vec![0u32; self.ids.len()];
        for &i in projects.clone().flatten() {
            scores[i] = 1;
        }
        for posting in named {
            for &i in &posting.papers {
                scores[i] += 1;
            }
        }
        scores[pos] = 0;
        let mut best = Vec::with_capacity(6);
        for (i, score) in scores.into_iter().enumerate() {
            if score == 0 {
                continue;
            }
            let key = (std::cmp::Reverse(score), i);
            let slot = best.partition_point(|other| *other < key);
            if slot < 6 {
                best.truncate(5);
                best.insert(slot, key);
            }
        }
        best.into_iter()
            .map(|(_, i)| {
                let mut reasons = Vec::new();
                for p in tags.clone().filter(|p| p.papers.binary_search(&i).is_ok()) {
                    reasons.push(trf!("Shares tag {}", "共享标签：{}", p.display));
                }
                for p in folders
                    .clone()
                    .filter(|p| p.papers.binary_search(&i).is_ok())
                {
                    reasons.push(trf!("Shares category: {}", "共同分类：{}", p.display));
                }
                if projects.clone().any(|p| p.binary_search(&i).is_ok()) {
                    reasons.push(
                        tr!(
                            "In the same project (metadata clue only)",
                            "同一课题（仅元数据线索）"
                        )
                        .to_owned(),
                    );
                }
                for p in authors
                    .clone()
                    .filter(|p| p.papers.binary_search(&i).is_ok())
                {
                    reasons.push(trf!("Shared author: {}", "共同作者：{}", p.display));
                }
                Neighbor {
                    id: self.ids[i],
                    reasons,
                }
            })
            .collect()
    }

    pub(crate) fn topics(&self) -> &[Topic] {
        &self.topics
    }
    pub(crate) fn year_counts(&self) -> &[(String, usize)] {
        &self.years
    }
}

/// Service owns the mutable Arc<Catalog>. Weak tracks its identity without forcing a deep copy.
/// Arc::make_mut detaches the weak identity on in-place changes, even after the UI dropped an old snapshot.
#[derive(Default)]
pub(super) struct Cache {
    catalog: Weak<rd_library::Catalog>,
    index: Arc<Index>,
}

impl Cache {
    pub(super) fn for_snapshot(&mut self, catalog: &Arc<rd_library::Catalog>) -> Arc<Index> {
        if self
            .catalog
            .upgrade()
            .is_none_or(|known| !Arc::ptr_eq(&known, catalog))
        {
            self.index = Arc::new(Index::build(catalog));
            self.catalog = Arc::downgrade(catalog);
        }
        Arc::clone(&self.index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_snapshot_reuses_postings_but_in_place_tag_edit_rebuilds() {
        let mut data = Arc::new(rd_library::Catalog {
            papers: vec![rd_library::Paper::default()],
            ..Default::default()
        });
        let mut cache = Cache::default();
        let first = cache.for_snapshot(&data);
        assert!(Arc::ptr_eq(&first, &cache.for_snapshot(&data)));
        Arc::make_mut(&mut data).papers[0]
            .tags
            .push("Graph".to_owned());
        let updated = cache.for_snapshot(&data);
        assert!(first.topics().is_empty());
        assert_eq!(updated.topics()[0].name, "Graph");
        assert!(!Arc::ptr_eq(&first, &updated));
    }
}
