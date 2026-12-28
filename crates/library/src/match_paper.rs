use rd_core::{PaperId, Revision};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

static DOI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^10\.[0-9]{4,9}/[^\s\x00-\x1F]+$").unwrap());
static ARXIV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([0-9]{4}\.[0-9]{4,5}|[a-z][a-z0-9.-]*/[0-9]{7})(v[1-9][0-9]*)?$").unwrap()
});

/// Untrusted bibliographic fields. A PDF digest always describes the exact version, not a work.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub title: String,
    pub scheme_name: String,
    pub authors: String,
    pub year: String,
    pub venue: String,
    /// Recognized at import from `venue`; stored so filters never recompute it.
    #[serde(default)]
    pub venue_kind: crate::VenueKind,
    /// CCF rank letter (`A`/`B`/`C`) from the venue table; empty when unlisted.
    #[serde(default)]
    pub ccf_rank: String,
    pub doi: String,
    pub arxiv: String,
    pub key: String,
    pub sha: Option<Revision>,
}

/// Bibliographic fields that may be taken from an explicitly reviewed candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Title,
    Scheme,
    Authors,
    Year,
    Venue,
    Doi,
    Arxiv,
}

impl Field {
    /// Ordered list shared by import review and manual metadata editing.
    pub const ALL: [Self; 7] = [
        Self::Title,
        Self::Scheme,
        Self::Authors,
        Self::Year,
        Self::Venue,
        Self::Doi,
        Self::Arxiv,
    ];

    /// Vault front-matter field name, never supplied by a network response.
    pub fn name(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Scheme => "scheme_name",
            Self::Authors => "authors",
            Self::Year => "year",
            Self::Venue => "venue",
            Self::Doi => "doi",
            Self::Arxiv => "arxiv",
        }
    }

    /// Borrow only this field of the candidate.
    pub fn get(self, c: &Candidate) -> &str {
        match self {
            Self::Title => &c.title,
            Self::Scheme => &c.scheme_name,
            Self::Authors => &c.authors,
            Self::Year => &c.year,
            Self::Venue => &c.venue,
            Self::Doi => &c.doi,
            Self::Arxiv => &c.arxiv,
        }
    }

    /// Editing never exposes control over a PDF digest or an existing citation key.
    pub fn edit(self, c: &mut Candidate) -> &mut String {
        match self {
            Self::Title => &mut c.title,
            Self::Scheme => &mut c.scheme_name,
            Self::Authors => &mut c.authors,
            Self::Year => &mut c.year,
            Self::Venue => &mut c.venue,
            Self::Doi => &mut c.doi,
            Self::Arxiv => &mut c.arxiv,
        }
    }
}

impl Candidate {
    /// Refresh the stored venue kind and CCF rank from the current venue string.
    pub fn recognize_venue(&mut self) {
        let (kind, rank) = crate::venue::recognize(&self.venue);
        self.venue_kind = kind;
        self.ccf_rank = rank.to_owned();
    }
}

/// Invalid and empty values are not identifiers, even against identical strings.
pub fn normalize_doi(raw: &str) -> Option<String> {
    let normalized = raw.trim().to_ascii_lowercase();
    let doi = [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
    ]
    .iter()
    .find_map(|p| normalized.strip_prefix(p))
    .unwrap_or(&normalized)
    .trim();
    DOI.is_match(doi).then(|| doi.to_string())
}

/// Parse an arXiv identifier or known resolver URL, retaining its version suffix.
pub fn arxiv_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let id = [
        "https://arxiv.org/abs/",
        "http://arxiv.org/abs/",
        "https://arxiv.org/pdf/",
        "https://alphaxiv.org/abs/",
        "https://www.alphaxiv.org/abs/",
        "arxiv:",
        "10.48550/arxiv.",
    ]
    .iter()
    .find_map(|p| lower.starts_with(p).then(|| &raw[p.len()..]))
    .unwrap_or(raw);
    let id = id.strip_suffix(".pdf").unwrap_or(id);
    ARXIV.is_match(id).then(|| id.to_owned())
}

fn stem(id: &str) -> Option<String> {
    Some(ARXIV.captures(id)?[1].to_ascii_lowercase())
}

impl Candidate {
    /// Explicit version takes precedence over a version-less resolver DOI.
    pub fn version_id(&self) -> Option<String> {
        arxiv_id(&self.arxiv).or_else(|| arxiv_id(&normalize_doi(&self.doi)?))
    }
}

/// Normalized identity for matching many incoming candidates against a catalog.
#[derive(Clone, Debug)]
pub struct PaperMatch {
    pub id: PaperId,
    pub hashes: Vec<Revision>,
    identity: Identity,
}

#[derive(Clone, Debug)]
struct Identity {
    doi: Option<String>,
    arxiv: Option<String>,
    title: String,
    inconsistent: bool,
}

impl PaperMatch {
    /// Collect every known file digest, not just the currently displayed PDF.
    pub fn new(id: PaperId, meta: &Candidate, hashes: Vec<Revision>) -> Self {
        Self {
            id,
            hashes,
            identity: Identity::from(meta),
        }
    }
}

impl From<&Candidate> for Identity {
    fn from(meta: &Candidate) -> Self {
        let doi = normalize_doi(&meta.doi);
        let from_doi = doi.as_deref().and_then(arxiv_id).and_then(|s| stem(&s));
        let explicit = arxiv_id(&meta.arxiv).and_then(|s| stem(&s));
        let inconsistent = differs(&from_doi, &explicit);
        Self {
            doi: doi.filter(|_| from_doi.is_none()),
            arxiv: explicit.or(from_doi),
            title: meta
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase(),
            inconsistent,
        }
    }
}

/// Suggestions require an explicit decision. A title alone cannot force a merge.
#[derive(Debug, PartialEq, Eq)]
pub enum MatchDecision {
    New,
    Reuse(PaperId),
    Suggest(Vec<PaperId>),
}

fn differs(left: &Option<String>, right: &Option<String>) -> bool {
    matches!((left, right), (Some(a), Some(b)) if a != b)
}

/// Digest ownership is never negotiable, including during an explicit merge.
pub(crate) fn owns_digest(
    known: &[PaperMatch],
    target: Option<PaperId>,
    sha: Option<Revision>,
) -> bool {
    sha.is_none_or(|sha| {
        !known
            .iter()
            .any(|p| Some(p.id) != target && p.hashes.contains(&sha))
    })
}

/// A path match or a stable note ID does not authorize a new DOI, arXiv ID or binary owner.
pub fn scan_conflict(item: &Candidate, known: &[PaperMatch], target: Option<PaperId>) -> bool {
    if !owns_digest(known, target, item.sha) {
        return true;
    }
    let probe = Identity::from(item);
    probe.inconsistent
        || known.iter().any(|entry| {
            let other = &entry.identity;
            if Some(entry.id) == target {
                other.inconsistent
                    || differs(&probe.doi, &other.doi)
                    || differs(&probe.arxiv, &other.arxiv)
            } else {
                (probe.doi.is_some() && probe.doi == other.doi)
                    || (probe.arxiv.is_some() && probe.arxiv == other.arxiv)
            }
        })
}

/// Resolve only unambiguous, non-conflicting strong identifiers.
pub fn identify(input: &Candidate, known: &[PaperMatch]) -> MatchDecision {
    let probe = Identity::from(input);
    let mut strong = Vec::new();
    let mut titles = Vec::new();
    let mut conflict = probe.inconsistent;
    for PaperMatch {
        id,
        hashes,
        identity: p,
    } in known
    {
        if input.sha.is_some_and(|sha| hashes.contains(&sha))
            || (probe.doi.is_some() && p.doi == probe.doi)
            || (probe.arxiv.is_some() && p.arxiv == probe.arxiv)
        {
            conflict |=
                p.inconsistent || differs(&probe.doi, &p.doi) || differs(&probe.arxiv, &p.arxiv);
            if !strong.contains(id) {
                strong.push(*id);
            }
        } else if !probe.title.is_empty() && p.title == probe.title {
            titles.push(*id);
        }
    }
    match strong.as_slice() {
        [id] if !conflict => MatchDecision::Reuse(*id),
        [] if titles.is_empty() => MatchDecision::New,
        [] => MatchDecision::Suggest(titles),
        _ => MatchDecision::Suggest(strong),
    }
}
