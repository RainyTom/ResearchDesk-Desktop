use crate::{Catalog, Paper, ReadState};
use rd_core::{DocumentId, PaperId, ProjectId, Result, Revision};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod evidence;
mod lex;

pub use evidence::{expansion_terms, EvidenceIndex, IndexStats, RankedPaper};

/// Search partitions distinguish ordinary metadata from document and page text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchArea {
    #[default]
    All,
    Metadata,
    Notes,
    Original,
    Translation,
}

/// Sort keys shared by all three library layouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Order {
    #[default]
    #[serde(alias = "Rating")]
    Title,
    Authors,
    Venue,
    Tags,
    Year,
    Status,
}

/// How text ranks: exact literal match, hybrid sparse fusion, or reranked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RetrievalMode {
    #[default]
    Literal,
    Hybrid,
    Reranked,
}

/// Literal text plus conjunctive facets. Empty fields mean no restriction.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryQuery {
    pub text: String,
    pub area: SearchArea,
    pub status: Option<ReadState>,
    pub year: String,
    pub venue: String,
    /// Stored CCF rank facet; empty means unrestricted.
    #[serde(default)]
    pub ccf: String,
    /// Stored venue-kind facet; `None` means unrestricted.
    #[serde(default)]
    pub venue_kind: Option<crate::VenueKind>,
    pub project: Option<ProjectId>,
    pub tag: String,
    pub folder: String,
    pub order: Order,
    /// Reverse the column's natural direction without changing any search facets.
    #[serde(default)]
    pub reverse: bool,
    /// Ranking mode for text queries. Older drafts without this field are literal.
    #[serde(default)]
    pub retrieval: RetrievalMode,
    /// Restrict to papers with an attached PDF present (`meta.sha` set).
    #[serde(default)]
    pub has_pdf: bool,
    /// Frozen paper set (e.g. a saved constellation). `None` is unrestricted;
    /// `Some(empty)` matches nothing. IDs are frozen, never text queries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constellation: Option<std::collections::BTreeSet<rd_core::PaperId>>,
}

impl LibraryQuery {
    /// Years start newest first; all other fields start in ascending order.
    pub fn descending(&self) -> bool {
        (self.order == Order::Year) != self.reverse
    }
    /// Conjunctive facet test shared by catalog search and the evidence index.
    pub fn includes(&self, paper: &Paper) -> bool {
        self.status.is_none_or(|s| s == paper.status)
            && self.project.is_none_or(|id| paper.projects.contains(&id))
            && (self.year.is_empty() || paper.meta.year == self.year)
            && (self.venue.is_empty() || paper.meta.venue.eq_ignore_ascii_case(&self.venue))
            && (self.ccf.is_empty() || paper.meta.ccf_rank.eq_ignore_ascii_case(&self.ccf))
            && self
                .venue_kind
                .is_none_or(|kind| kind == paper.meta.venue_kind)
            && (self.tag.is_empty() || paper.tags.contains(&self.tag))
            && (self.folder.is_empty() || paper.folders.contains(&self.folder))
            && (!self.has_pdf || paper.meta.sha.is_some())
            && self
                .constellation
                .as_ref()
                .is_none_or(|set| set.contains(&paper.id))
    }
}

/// A search may remain on screen across locale changes. Store the field, not its caption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HitField {
    Unfiltered,
    Title,
    Authors,
    Metadata,
    Notes,
    Report,
    Original,
    Translation,
}

impl HitField {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unfiltered => "",
            Self::Title => rd_core::tr!("Title", "题名"),
            Self::Authors => rd_core::tr!("Authors", "作者"),
            Self::Metadata => rd_core::tr!("Metadata", "元数据"),
            Self::Notes => rd_core::tr!("Notes", "笔记"),
            Self::Report => rd_core::tr!("Report", "报告"),
            Self::Original => rd_core::tr!("Original", "原文"),
            Self::Translation => rd_core::tr!("Translation", "译文"),
        }
    }
}

/// A search hit carries its exact original version and one-based page where applicable.
#[derive(Debug, Clone)]
pub struct Hit {
    pub paper: PaperId,
    pub note: Option<DocumentId>,
    pub page: Option<(Revision, u32)>,
    pub field: HitField,
    pub snippet: String,
}

/// Stable FTS key. Translations must be written to the project-specific scope.
pub fn page_key(sha: Revision, page: u32, translation: bool) -> String {
    let part = if translation {
        "translation"
    } else {
        "original"
    };
    format!("page:{sha}:{page}:{part}")
}

impl Paper {
    /// Searchable sections, excluding unrelated project material and source paths.
    pub fn index_fields(&self) -> [(&'static str, String); 4] {
        let m = &self.meta;
        [
            ("title", m.title.clone()),
            ("authors", m.authors.clone()),
            ("note", self.note.clone()),
            (
                "metadata",
                [
                    &m.scheme_name,
                    &m.year,
                    &m.venue,
                    &m.doi,
                    &m.arxiv,
                    &self.key,
                ]
                .map(String::as_str)
                .join(" ")
                    + " "
                    + &self.tags.join(" "),
            ),
        ]
    }
}

impl Catalog {
    /// Join bound FTS results to current records. Detached revisions and offline notes cannot match.
    pub fn search(&self, query: &LibraryQuery, indexed: &[(String, String)]) -> Result<Vec<Hit>> {
        self.search_with_titles(query, indexed, &HashMap::new())
    }

    /// Sort by the displayed titles without treating a display projection as indexed text.
    pub fn search_with_titles(
        &self,
        query: &LibraryQuery,
        indexed: &[(String, String)],
        titles: &HashMap<PaperId, String>,
    ) -> Result<Vec<Hit>> {
        let mut papers: Vec<_> = self.papers.iter().filter(|p| query.includes(p)).collect();
        let descending = query.descending();
        papers.sort_unstable_by(|a, b| {
            let order = match query.order {
                Order::Title => titles
                    .get(&a.id)
                    .unwrap_or(&a.meta.title)
                    .cmp(titles.get(&b.id).unwrap_or(&b.meta.title)),
                Order::Authors => a.meta.authors.cmp(&b.meta.authors),
                Order::Venue => a.meta.venue.cmp(&b.meta.venue),
                Order::Tags => a.tags.cmp(&b.tags),
                Order::Year => a.meta.year.cmp(&b.meta.year),
                Order::Status => (a.status as u8).cmp(&(b.status as u8)),
            };
            let order = if descending { order.reverse() } else { order };
            order.then_with(|| a.id.cmp(&b.id))
        });
        if query.text.trim().is_empty() {
            return Ok(papers
                .into_iter()
                .map(|p| Hit {
                    paper: p.id,
                    note: None,
                    page: None,
                    field: HitField::Unfiltered,
                    snippet: String::new(),
                })
                .collect());
        }
        let mut owners = HashMap::new();
        let mut versions = HashMap::new();
        for p in &self.papers {
            for v in &p.versions {
                versions
                    .entry(v.sha)
                    .and_modify(|owner| {
                        if *owner != Some(p.id) {
                            *owner = None;
                        }
                    })
                    .or_insert(Some(p.id));
            }
        }
        let mut position = HashMap::new();
        for (i, p) in papers.iter().enumerate() {
            position.insert(p.id, i);
            for id in &p.reports {
                owners.insert(*id, p.id);
            }
        }
        for n in &self.notes {
            if !n.online {
                owners.remove(&n.id);
            }
        }
        let mut hits = Vec::new();
        for (key, snippet) in indexed {
            let mut parts = key.split(':');
            let (paper, area, field, note, page) =
                match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some("paper"), Some(id), Some(field), None) => {
                        let Ok(id) = id.parse::<PaperId>() else {
                            continue;
                        };
                        if !position.contains_key(&id) {
                            continue;
                        }
                        let (area, field) = match field {
                            "title" => (SearchArea::Metadata, HitField::Title),
                            "authors" => (SearchArea::Metadata, HitField::Authors),
                            "metadata" => (SearchArea::Metadata, HitField::Metadata),
                            "note" => (SearchArea::Notes, HitField::Notes),
                            _ => continue,
                        };
                        (id, area, field, None, None)
                    }
                    (Some("note"), Some(id), None, None) => {
                        let Ok(id) = id.parse::<DocumentId>() else {
                            continue;
                        };
                        let Some(&paper) = owners.get(&id) else {
                            continue;
                        };
                        (paper, SearchArea::Notes, HitField::Report, Some(id), None)
                    }
                    (Some("page"), Some(sha), Some(page), Some(part)) => {
                        let (Ok(sha), Ok(page)) = (sha.parse::<Revision>(), page.parse::<u32>())
                        else {
                            continue;
                        };
                        let Some(&Some(paper)) = versions.get(&sha) else {
                            continue;
                        };
                        if page == 0 || !position.contains_key(&paper) {
                            continue;
                        }
                        let (area, field) = match part {
                            "original" => (SearchArea::Original, HitField::Original),
                            "translation" => (SearchArea::Translation, HitField::Translation),
                            _ => continue,
                        };
                        (paper, area, field, None, Some((sha, page)))
                    }
                    _ => continue,
                };
            if query.area == SearchArea::All || query.area == area {
                hits.push(Hit {
                    paper,
                    note,
                    page,
                    field,
                    snippet: snippet.clone(),
                });
            }
        }
        hits.sort_by_key(|h| (position[&h.paper], h.page));
        Ok(hits)
    }
}
