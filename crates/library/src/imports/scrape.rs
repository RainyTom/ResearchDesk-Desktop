use super::{
    arxiv_throttle, arxiv_url, checked_query, clean, client, crossref_item, get, lookup_url,
    normalize_doi, parse_atom, parse_lookup, read_metadata, Candidate, DeskError, Lookup, Result,
    Url,
};
use rd_core::tr;
use serde_json::Value;
use std::{cmp::Reverse, collections::HashSet};

#[cfg(test)]
mod tests;

/// Ranked, independent records and diagnostics for sources that did not respond successfully.
#[derive(Debug, Default)]
pub struct ScrapeResult {
    pub hits: Vec<ScrapeHit>,
    pub warnings: Vec<String>,
}

/// One source's metadata. Exact means a matching identifier or a normalized full title.
#[derive(Debug)]
pub struct ScrapeHit {
    pub source: &'static str,
    pub candidate: Candidate,
    pub exact: bool,
}

pub(super) fn sanitize(candidate: &mut Candidate) {
    // A resolver URL is not a link to store or follow. Retain only a valid identifier.
    if !candidate.doi.is_empty() {
        candidate.doi = normalize_doi(&candidate.doi).unwrap_or_default();
    }
    if candidate.year.len() != 4 || !candidate.year.bytes().all(|b| b.is_ascii_digit()) {
        candidate.year.clear();
    }
}

impl ScrapeHit {
    fn new(source: Source, mut candidate: Candidate, exact: bool) -> Self {
        sanitize(&mut candidate);
        Self {
            source: source.name(),
            candidate,
            exact,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Crossref,
    Dblp,
    Arxiv,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Edition {
    Preprint,
    Other,
    DblpPublication,
    CrossrefPublication,
}

// Keep the source's edition through verification, separate from user-editable fields.
pub(super) struct Record {
    pub(super) edition: Edition,
    pub(super) candidate: Candidate,
    pub(super) dblp_key: Option<String>,
}

impl Record {
    pub(super) fn crossref(item: &Value) -> Result<Self> {
        let edition = match item["type"].as_str() {
            _ if item["subtype"] == "preprint" => Edition::Preprint,
            Some("journal-article" | "proceedings-article") => Edition::CrossrefPublication,
            Some("posted-content") => Edition::Preprint,
            _ => Edition::Other,
        };
        Ok(Self {
            edition,
            candidate: crossref_item(item)?,
            dblp_key: None,
        })
    }

    fn arxiv(candidate: Candidate) -> Self {
        Self {
            edition: Edition::Preprint,
            candidate,
            dblp_key: None,
        }
    }
}

impl Source {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Crossref => "Crossref",
            Self::Dblp => "DBLP",
            Self::Arxiv => "arXiv",
        }
    }

    pub(super) fn title_url(self, query: &str) -> Url {
        match self {
            Self::Crossref => {
                let mut url = Url::parse("https://api.crossref.org/works").unwrap();
                url.query_pairs_mut()
                    .append_pair("query.bibliographic", query)
                    .append_pair("rows", "10");
                url
            }
            Self::Dblp => {
                let mut url = Url::parse("https://dblp.org/search/publ/api").unwrap();
                url.query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("format", "json")
                    .append_pair("h", "10");
                url
            }
            Self::Arxiv => arxiv_url(
                "search_query",
                &format!("ti:\"{}\"", query.replace('"', " ")),
            ),
        }
    }

    pub(super) fn fetch(self, http: &reqwest::blocking::Client, url: Url) -> Result<String> {
        let _slot = (self == Self::Arxiv)
            .then(|| arxiv_throttle(false))
            .transpose()?;
        let seconds = match self {
            // Crossref bibliographic searches can take longer than a direct DOI lookup.
            Self::Crossref => 24,
            Self::Dblp => 6,
            Self::Arxiv => 10,
        };
        read_metadata(get(http, url, seconds)?)
    }

    pub(super) fn records(self, body: &str) -> Result<Vec<Record>> {
        if self == Self::Arxiv {
            return Ok(parse_atom(body)?.into_iter().map(Record::arxiv).collect());
        }
        let invalid = || DeskError::Protocol(tr!("Invalid metadata.", "元数据格式无效").into());
        if self == Self::Dblp && body.trim_start().starts_with('<') {
            return Err(DeskError::Protocol(
                tr!("HTML instead of JSON.", "返回了网页而非 JSON").into(),
            ));
        }
        let json: Value = serde_json::from_str(body).map_err(|_| invalid())?;
        if self == Self::Crossref {
            let items = json["message"]["items"].as_array().ok_or_else(invalid)?;
            return Ok(items
                .iter()
                .take(10)
                .filter_map(|item| Record::crossref(item).ok())
                .collect());
        }
        let hits = json["result"]["hits"].as_object().ok_or_else(invalid)?;
        let Some(items) = hits.get("hit") else {
            return Ok(Vec::new());
        };
        Ok(values(items)
            .iter()
            .take(10)
            .filter_map(|hit| dblp_item(&hit["info"]))
            .collect())
    }
}

// DBLP represents single authors as an object or a string rather than an array.
fn values(value: &Value) -> &[Value] {
    match value {
        Value::Array(items) => items,
        Value::Null => &[],
        _ => std::slice::from_ref(value),
    }
}

fn dblp_item(info: &Value) -> Option<Record> {
    let title = clean(info["title"].as_str()?);
    if title.is_empty() {
        return None;
    }
    let authors = values(&info["authors"]["author"])
        .iter()
        .filter_map(|a| a.as_str().or_else(|| a["text"].as_str()))
        .map(clean)
        .collect::<Vec<_>>()
        .join(" and ");
    let venue = values(&info["venue"])
        .iter()
        .filter_map(Value::as_str)
        .map(clean)
        .collect::<Vec<_>>()
        .join(", ");
    let key = info["key"].as_str().unwrap_or_default();
    let edition = match info["type"].as_str() {
        _ if venue.eq_ignore_ascii_case("CoRR") || key.starts_with("journals/corr/") => {
            Edition::Preprint
        }
        Some("Journal Articles" | "Conference and Workshop Papers") => Edition::DblpPublication,
        _ => Edition::Other,
    };
    let candidate = Candidate {
        title,
        authors,
        venue,
        year: info["year"].as_str().unwrap_or_default().to_owned(),
        doi: info["doi"].as_str().unwrap_or_default().to_owned(),
        ..Default::default()
    };
    let dblp_key = (candidate.doi.is_empty() && !key.is_empty()).then(|| key.to_owned());
    Some(Record {
        edition,
        candidate,
        dblp_key,
    })
}

pub(super) fn title_key(title: &str) -> String {
    title
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

// Exact titles ignore case and punctuation, including hyphens inside a word. A phrase or
// significant two-way word overlap can suggest an alternative but cannot make it exact.
fn score(query: &str, wanted: &HashSet<&str>, title: &str) -> Option<usize> {
    let title = title_key(title);
    if query
        .split_whitespace()
        .flat_map(str::chars)
        .eq(title.split_whitespace().flat_map(str::chars))
    {
        return Some(100);
    }
    let found: HashSet<_> = title.split_whitespace().collect();
    let common = wanted.intersection(&found).count();
    let similarity = 200 * common / (wanted.len() + found.len());
    let phrase = common == wanted.len()
        && title.contains(query)
        && (wanted.len() >= 2 || query.chars().count() >= 4);
    (phrase || (common >= 3 && similarity >= 75)).then_some(similarity.min(99))
}

fn titles(
    query: &str,
    responses: impl IntoIterator<Item = (Source, Result<String>)>,
) -> Result<ScrapeResult> {
    let query = title_key(query);
    let wanted = query.split_whitespace().collect();
    let mut result = ScrapeResult::default();
    let mut ranked = Vec::new();
    let mut answered = false;
    for (source, response) in responses {
        let records = match response.and_then(|body| source.records(&body)) {
            Ok(records) => records,
            Err(error) => {
                let reason = match error {
                    DeskError::Unavailable(msg) | DeskError::Protocol(msg) => msg,
                    _ => tr!("Could not read metadata.", "无法读取元数据").into(),
                };
                result.warnings.push(format!("{}: {reason}", source.name()));
                continue;
            }
        };
        answered = true;
        let mut complete = false;
        for Record {
            edition, candidate, ..
        } in records
        {
            let Some(score) = score(&query, &wanted, &candidate.title) else {
                continue;
            };
            let hit = ScrapeHit::new(source, candidate, score == 100);
            complete |= hit.exact
                && edition == Edition::CrossrefPublication
                && !hit.candidate.authors.is_empty()
                && !hit.candidate.year.is_empty()
                && !hit.candidate.venue.is_empty();
            ranked.push((score, edition, hit));
        }
        if complete {
            break;
        }
    }
    if !answered {
        return Err(DeskError::Unavailable(result.warnings.join("; ")));
    }
    ranked.sort_by_key(|(score, edition, _)| Reverse((*score, *edition)));
    for (_, _, hit) in ranked {
        let c = &hit.candidate;
        // An arXiv entry may cite the publisher DOI. It is still a separate version.
        let duplicate = result.hits.iter().any(|other| {
            let previous = &other.candidate;
            if !c.arxiv.is_empty() {
                c.arxiv.eq_ignore_ascii_case(&previous.arxiv)
            } else {
                previous.arxiv.is_empty() && !c.doi.is_empty() && c.doi == previous.doi
            }
        });
        if !duplicate {
            result.hits.push(hit);
            if result.hits.len() == 20 {
                break;
            }
        }
    }
    Ok(result)
}

/// Run on a blocking worker only after the user approves the displayed title or identifier.
/// Invalid input or failure of all queried sources returns an error. No document is fetched.
pub fn scrape(kind: Lookup, query: &str) -> Result<ScrapeResult> {
    let query = checked_query(kind, query)?;
    let http = client()?;
    let source = match kind {
        Lookup::Doi => Source::Crossref,
        Lookup::Arxiv => Source::Arxiv,
        Lookup::Title => {
            // Lazy requests avoid sending a complete publication match to extra services.
            let sources = [Source::Crossref, Source::Dblp, Source::Arxiv];
            return titles(
                &query,
                sources
                    .into_iter()
                    .map(|source| (source, source.fetch(&http, source.title_url(&query)))),
            );
        }
    };
    let body = source.fetch(&http, lookup_url(kind, &query))?;
    let hits = parse_lookup(kind, &query, &body)?
        .into_iter()
        .map(|candidate| ScrapeHit::new(source, candidate, true))
        .collect();
    Ok(ScrapeResult {
        hits,
        warnings: Vec::new(),
    })
}
