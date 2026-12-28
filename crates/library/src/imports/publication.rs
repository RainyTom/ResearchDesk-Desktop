//! Publication evidence is independent of metadata enrichment and never mutates the preprint.
use super::{
    arxiv_id, checked_query, client, lookup_url, lookup_work, normalize_doi, parse_lookup,
    scrape::{sanitize, title_key, Edition, Record, Source},
    Candidate, Lookup, Result, Url,
};
use rd_core::{tr, trf};
use regex::Regex;
use std::sync::LazyLock;

#[cfg(test)]
mod tests;

/// A failed or empty search never establishes that a paper is unpublished.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationStatus {
    Published,
    Ambiguous,
    Unverified,
}

/// Only a unique, independently matched publication carries a candidate and canonical URL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Publication {
    pub status: PublicationStatus,
    pub candidate: Option<Candidate>,
    pub source: String,
    pub url: String,
    pub reason: String,
}

fn unresolved(status: PublicationStatus, source: impl Into<String>, reason: &str) -> Publication {
    Publication {
        status,
        source: source.into(),
        reason: reason.into(),
        candidate: None,
        url: String::new(),
    }
}

fn preprint_doi(doi: &str) -> bool {
    [
        "10.48550/arxiv.",
        "10.1101/",
        "10.21203/rs.",
        "10.2139/ssrn.",
        "10.20944/preprints",
        "10.1590/scielopreprints.",
        "10.36227/techrxiv.",
        "10.26434/chemrxiv",
        "10.31219/osf.io/",
        "10.31234/osf.io/",
        "10.31235/osf.io/",
    ]
    .iter()
    .any(|prefix| doi.starts_with(prefix))
}

fn preprint_venue(venue: &str) -> bool {
    static PREPRINT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:arxiv|biorxiv|medrxiv|chemrxiv|techrxiv|chinaxiv|corr|ssrn|",
            r"pre[ -]?prints?|posted-content|research square)\b|预印本"
        ))
        .unwrap()
    });
    PREPRINT.is_match(venue)
}

/// Identify records with an explicit preprint identifier or venue, not merely missing metadata.
pub fn is_preprint(item: &Candidate) -> bool {
    arxiv_id(&item.arxiv).is_some()
        || normalize_doi(&item.doi).is_some_and(|doi| preprint_doi(&doi))
        || preprint_venue(&item.venue)
}

// Restrict both outbound identifiers and displayed links. Never follow metadata URLs.
fn safe_doi(doi: &str) -> bool {
    doi.len() <= 256
        && doi.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._;()/:".contains(&b))
        && !doi.contains("/10.")
        && doi.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn dblp_url(key: &str) -> Option<String> {
    let mut parts = key.split('/');
    if key.len() > 256 || !matches!(parts.next(), Some("conf" | "journals")) {
        return None;
    }
    let mut count = 0;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
            return None;
        }
        count += 1;
    }
    (count >= 2).then(|| format!("https://dblp.org/rec/{key}"))
}

#[derive(PartialEq, Eq)]
enum Byline {
    Match,
    Missing,
    Conflict,
}

// Accept BibTeX family-first names, initials and DBLP's numeric disambiguators.
fn names(raw: &str) -> impl Iterator<Item = (&str, &str)> {
    static SEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+and\s+|[;；、]").unwrap());
    SEP.split(raw.trim()).filter_map(|name| {
        let name = name.trim();
        let name = match name.rsplit_once(' ') {
            Some((name, suffix)) if suffix.len() == 4 && suffix.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => name,
        };
        let (family, given) = name.split_once(',').unwrap_or_else(|| {
            name.rsplit_once(' ').map_or((name, ""), |(given, family)| (family, given))
        });
        let first = given.split_whitespace().next().unwrap_or_default();
        (!family.trim().is_empty()).then_some((family.trim(), first))
    })
}

fn byline(left: &str, right: &str) -> Byline {
    let mut left = names(left);
    let mut right = names(right);
    let mut matched = false;
    let mut incomplete = false;
    loop {
        let ((a, first), (b, other)) = match (left.next(), right.next()) {
            (Some(a), Some(b)) => (a, b),
            (None, None) if matched && !incomplete => return Byline::Match,
            _ => return Byline::Missing,
        };
        if !a.eq_ignore_ascii_case(b) {
            return Byline::Conflict;
        }
        let short = |given: &str, full: &str| {
            let prefix = given.split('.').next().unwrap_or_default();
            (prefix.len() == 1 || given.contains('.')) && !prefix.is_empty()
                && full.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        };
        if first.is_empty() || other.is_empty() {
            incomplete |= a.is_ascii();
        } else if !first.eq_ignore_ascii_case(other) && !short(first, other) && !short(other, first) {
            return Byline::Conflict;
        }
        matched = true;
    }
}

struct Identity<'a> {
    title: &'a str,
    authors: &'a str,
    publisher_doi: Option<String>,
}

impl<'a> Identity<'a> {
    // An identifier response can fill gaps but cannot override conflicting local metadata.
    fn supplement(&mut self, item: &'a Candidate) -> bool {
        if !self.title.is_empty() && title_key(self.title) != title_key(&item.title)
            || byline(self.authors, &item.authors) == Byline::Conflict
        {
            return false;
        }
        if self.title.is_empty() {
            self.title = &item.title;
        }
        if self.authors.is_empty() {
            self.authors = &item.authors;
        }
        true
    }

    fn decide(
        &self,
        source: Source,
        records: impl AsRef<[Record]> + IntoIterator<Item = Record>,
        posted: &mut Vec<String>,
    ) -> Option<Publication> {
        // A posted DOI cannot become evidence via a duplicate result or a second index.
        for record in records.as_ref() {
            if (record.edition == Edition::Preprint || preprint_venue(&record.candidate.venue))
                && let Some(doi) = normalize_doi(&record.candidate.doi)
            {
                posted.push(doi);
            }
        }
        let wanted = title_key(self.title);
        let ambiguous = |reason| unresolved(PublicationStatus::Ambiguous, source.name(), reason);
        let mut found: Option<Publication> = None;
        for Record { edition, candidate: mut paper, dblp_key } in records {
            if !matches!(edition, Edition::CrossrefPublication | Edition::DblpPublication)
                || paper.venue.is_empty() || preprint_venue(&paper.venue)
            {
                continue;
            }
            sanitize(&mut paper);
            let doi = &paper.doi;
            let linked = self.publisher_doi.as_ref() == Some(doi);
            let exact = !wanted.is_empty() && title_key(&paper.title) == wanted;
            if !exact && !linked {
                continue;
            }
            let url = if !doi.is_empty() && safe_doi(doi) && !preprint_doi(doi) && !posted.contains(doi) {
                format!("https://doi.org/{doi}")
            } else if let Some(url) = dblp_key.as_deref().and_then(dblp_url) {
                url
            } else {
                continue;
            };
            let authors = byline(self.authors, &paper.authors);
            if (!exact && !wanted.is_empty())
                || (self.publisher_doi.is_some() && !linked)
                || authors == Byline::Conflict
            {
                return Some(ambiguous(tr!(
                    "The indexed title, authors or DOI conflict. Check the publication manually.",
                    "收录记录与题名、作者或 DOI 有冲突，请手动核对出版版本。"
                )));
            }
            if !(linked && exact) && authors != Byline::Match {
                return Some(ambiguous(tr!(
                    "A single matching field is not enough. Check the title, authors and publisher DOI.",
                    "仅一项信息相符，尚不能确认。请核对题名、作者和出版 DOI。"
                )));
            }
            if let Some(previous) = &found {
                if previous.url != url {
                    return Some(ambiguous(tr!(
                        "Multiple publication records match. Check the edition and DOI.",
                        "有多个匹配的出版记录，请核对版本与 DOI。"
                    )));
                }
                continue;
            }
            let basis = if !exact {
                tr!("authors and DOI", "作者与 DOI")
            } else if linked {
                tr!("title and DOI", "题名与 DOI")
            } else {
                tr!("title and authors", "题名与作者")
            };
            let reason = trf!(
                "The {basis} match a journal or proceedings paper indexed in {}.",
                "已收录于期刊或会议论文集《{}》，{basis}一致。",
                paper.venue
            );
            found = Some(Publication {
                status: PublicationStatus::Published,
                candidate: Some(paper),
                source: source.name().into(),
                url,
                reason,
            });
        }
        found
    }
}

struct Search<F> {
    fetch: F,
    sources: Vec<&'static str>,
    incomplete: bool,
}

impl<F: FnMut(Source, Url) -> Result<String>> Search<F> {
    fn read<T>(&mut self, source: Source, url: Url, parse: impl FnOnce(&str) -> Result<T>) -> Option<T> {
        if !self.sources.contains(&source.name()) {
            self.sources.push(source.name());
        }
        match (self.fetch)(source, url).and_then(|body| parse(&body)) {
            Ok(value) => Some(value),
            Err(_) => {
                self.incomplete = true;
                None
            }
        }
    }
}

fn verify_with(item: &Candidate, fetch: impl FnMut(Source, Url) -> Result<String>) -> Result<Publication> {
    let mut search = Search { fetch, sources: Vec::new(), incomplete: false };
    let doi = normalize_doi(&item.doi).filter(|doi| safe_doi(doi));
    let conflict = |source| unresolved(PublicationStatus::Ambiguous, source, tr!(
        "The preprint identifiers, title or authors disagree. Check the original record.",
        "预印本标识、题名或作者不一致，请核对原记录。"
    ));
    // Preserve an explicit version from either spelling. Two different versions conflict.
    let version_of = |long: &str, short: &str| {
        long.rsplit_once(['v', 'V']).is_some_and(|(base, _)| base.eq_ignore_ascii_case(short))
    };
    let id = match (arxiv_id(&item.arxiv), doi.as_deref().and_then(arxiv_id)) {
        (Some(a), Some(b)) if a.eq_ignore_ascii_case(&b) || version_of(&a, &b) => Some(a),
        (Some(a), Some(b)) if version_of(&b, &a) => Some(b),
        (Some(_), Some(_)) => return Ok(conflict("arXiv")),
        (a, b) => a.or(b),
    }
    .filter(|id| id.len() <= 256);
    let (publisher_doi, preprint_id) = match doi {
        Some(doi) if preprint_doi(&doi) => (None, Some(doi)),
        other => (other, None),
    };
    let mut identity = Identity {
        title: item.title.trim(),
        authors: item.authors.trim(),
        publisher_doi,
    };
    let arxiv = id.as_deref().and_then(|id| {
        search.read(Source::Arxiv, lookup_url(Lookup::Arxiv, id), |body| {
            parse_lookup(Lookup::Arxiv, id, body)
        })?.into_iter().next()
    });
    if let Some(row) = &arxiv {
        if !identity.supplement(row) {
            return Ok(conflict("arXiv"));
        }
        if let Some(linked) = normalize_doi(&row.doi).filter(|d| safe_doi(d) && !preprint_doi(d)) {
            if identity.publisher_doi.as_ref().is_some_and(|d| d != &linked) {
                return Ok(conflict("arXiv"));
            }
            identity.publisher_doi = Some(linked);
        }
    }

    // A known preprint DOI only needs an extra lookup if its public metadata is missing.
    let lookup = identity.publisher_doi.as_ref().or_else(|| {
        preprint_id.as_ref().filter(|_| {
            id.is_none() && (identity.title.is_empty() || identity.authors.is_empty())
        })
    });
    let work = lookup.and_then(|doi| {
        search.read(Source::Crossref, lookup_url(Lookup::Doi, doi), |body| lookup_work(doi, body))
    });
    let mut posted = Vec::new();
    let preprint;
    if let Some(record) = work {
        if record.edition == Edition::Preprint || is_preprint(&record.candidate) {
            preprint = record.candidate;
            if !identity.supplement(&preprint) {
                return Ok(conflict("Crossref"));
            }
            if let Some(doi) = identity.publisher_doi.take() {
                posted.push(doi);
            }
        } else if let Some(answer) = identity.decide(Source::Crossref, [record], &mut posted) {
            return Ok(answer);
        }
    }
    match checked_query(Lookup::Title, identity.title) {
        Ok(title) => {
            for source in [Source::Crossref, Source::Dblp] {
                if let Some(records) = search.read(source, source.title_url(&title), |body| source.records(body))
                    && let Some(answer) = identity.decide(source, records, &mut posted)
                {
                    return Ok(answer);
                }
            }
        }
        Err(error) if search.sources.is_empty() => return Err(error),
        Err(_) => {}
    }
    let reason = if search.incomplete {
        tr!(
            "Some sources could not be checked. Publication remains unverified; try again later.",
            "部分来源查询失败，暂时无法核实出版状态，请稍后重试。"
        )
    } else {
        tr!(
            "No matching journal or proceedings record was verified. Publication status is unknown.",
            "未核实到匹配的期刊或会议论文集记录，出版状态仍不确定。"
        )
    };
    Ok(unresolved(PublicationStatus::Unverified, search.sources.join(" · "), reason))
}

/// Blocking, after approval for the public identifiers and exact-title fallback only.
/// Returns an error for invalid input or HTTPS setup; source outages leave status unverified.
pub fn verify_publication(item: &Candidate) -> Result<Publication> {
    let http = client()?;
    verify_with(item, |source, url| source.fetch(&http, url))
}
