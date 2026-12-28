//! Fixed-protocol response parsing for the three scholarly providers.
//!
//! Only the documented fields are read, each defensively: provider JSON is
//! untrusted input, so wrong types yield empty fields or skipped items, never
//! panics and never fabricated metadata. Items without a title are skipped.
//! No PDF downloads and no follow-up of provider-supplied URLs happen here.

use rd_library::{arxiv_id, normalize_doi, Candidate};
use serde_json::Value;

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

fn year_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => {
            // S2 documents year as a string, but tolerate a numeric year.
            number
                .as_i64()
                .map_or_else(String::new, |year| year.to_string())
        }
        _ => String::new(),
    }
}

/// First 4-digit run in a Zotero date string ("2016-03-01", "March 2016").
fn zotero_year(date: &str) -> String {
    let bytes = date.as_bytes();
    bytes
        .windows(4)
        .find(|run| run.iter().all(u8::is_ascii_digit))
        .map_or_else(String::new, |run| String::from_utf8_lossy(run).into_owned())
}

fn candidate() -> Candidate {
    Candidate {
        title: String::new(),
        scheme_name: String::new(),
        authors: String::new(),
        year: String::new(),
        venue: String::new(),
        venue_kind: rd_library::VenueKind::Unknown,
        ccf_rank: String::new(),
        doi: String::new(),
        arxiv: String::new(),
        key: String::new(),
        sha: None,
    }
}

/// OpenAlex: `GET /works` returns `{ "results": [ { id, doi, display_name,
/// publication_year, authorships, primary_location } ] }`.
pub(super) fn parse_openalex(value: &Value) -> Vec<Candidate> {
    let Some(items) = value.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let title = text(item, "display_name").trim();
        if title.is_empty() {
            continue;
        }
        let mut candidate = candidate();
        candidate.title = title.to_owned();
        let doi_raw = text(item, "doi");
        candidate.doi = normalize_doi(doi_raw).unwrap_or_default();
        candidate.arxiv = arxiv_id(doi_raw)
            .or_else(|| arxiv_id(&candidate.doi))
            .unwrap_or_default();
        candidate.year = item
            .get("publication_year")
            .map_or_else(String::new, year_of);
        candidate.authors = item
            .get("authorships")
            .and_then(Value::as_array)
            .map_or_else(String::new, |list| {
                list.iter()
                    .filter_map(|entry| {
                        entry
                            .get("author")
                            .and_then(|author| author.get("display_name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        candidate.venue = item
            .get("primary_location")
            .and_then(|location| location.get("source"))
            .and_then(|source| source.get("display_name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        out.push(candidate);
    }
    out
}

/// Semantic Scholar: `GET /graph/v1/paper/search` returns
/// `{ total, offset, data: [ { paperId, title, year, venue, authors,
/// externalIds } ] }`.
pub(super) fn parse_semantic_scholar(value: &Value) -> Vec<Candidate> {
    let Some(items) = value.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let title = text(item, "title").trim();
        if title.is_empty() {
            continue;
        }
        let mut candidate = candidate();
        candidate.title = title.to_owned();
        candidate.year = item.get("year").map_or_else(String::new, year_of);
        candidate.venue = text(item, "venue").trim().to_owned();
        candidate.authors =
            item.get("authors")
                .and_then(Value::as_array)
                .map_or_else(String::new, |list| {
                    list.iter()
                        .filter_map(|entry| entry.get("name").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                });
        external_ids(item, &mut candidate);
        out.push(candidate);
    }
    out
}

fn external_ids(item: &Value, candidate: &mut Candidate) {
    let ids = item.get("externalIds");
    candidate.doi = ids
        .and_then(|ids| ids.get("DOI"))
        .and_then(Value::as_str)
        .and_then(normalize_doi)
        .unwrap_or_default();
    candidate.arxiv = ids
        .and_then(|ids| ids.get("ArXiv"))
        .and_then(Value::as_str)
        .and_then(arxiv_id)
        .unwrap_or_default();
}

/// Zotero `GET /keys/current`: `{ userID, username, access: { user: { library } } }`.
/// Returns `(user_id, username, library_access)`.
pub(super) fn parse_zotero_key(value: &Value) -> Option<(String, Option<String>, bool)> {
    let user_id = match value.get("userID") {
        Some(Value::Number(number)) => number.as_u64().map(|id| id.to_string())?,
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().to_owned(),
        _ => return None,
    };
    let username = value
        .get("username")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned);
    let library = value
        .get("access")
        .and_then(|access| access.get("user"))
        .and_then(|user| user.get("library"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some((user_id, username, library))
}

fn zotero_authors(data: &Value) -> String {
    let Some(creators) = data.get("creators").and_then(Value::as_array) else {
        return String::new();
    };
    let name_of = |creator: &Value| {
        let direct = creator
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if !direct.is_empty() {
            return direct.to_owned();
        }
        let first = creator
            .get("firstName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let last = creator
            .get("lastName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        format!("{first} {last}").trim().to_owned()
    };
    let mut authors: Vec<String> = creators
        .iter()
        .filter(|c| c.get("creatorType").and_then(Value::as_str) == Some("author"))
        .map(name_of)
        .filter(|name| !name.is_empty())
        .collect();
    if authors.is_empty() {
        authors = creators
            .iter()
            .map(name_of)
            .filter(|name| !name.is_empty())
            .collect();
    }
    authors.join(", ")
}

/// Zotero `GET /users/{id}/items/top` returns an array of items; each item's
/// bibliographic fields live under `data`. Attachments, notes and annotations
/// are never surfaced (top-level items exclude children, and any such type
/// that does appear is skipped here as defence in depth).
pub(super) fn parse_zotero_items(value: &Value) -> Vec<Candidate> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let data = item.get("data").unwrap_or(item);
        if matches!(text(data, "itemType"), "attachment" | "note" | "annotation") {
            continue;
        }
        let title = text(data, "title").trim();
        if title.is_empty() {
            continue;
        }
        let mut candidate = candidate();
        candidate.title = title.to_owned();
        candidate.authors = zotero_authors(data);
        candidate.year = zotero_year(text(data, "date"));
        candidate.venue = [
            "publicationTitle",
            "proceedingsTitle",
            "journalAbbreviation",
        ]
        .iter()
        .map(|field| text(data, field).trim())
        .find(|venue| !venue.is_empty())
        .unwrap_or_default()
        .to_owned();
        candidate.doi = normalize_doi(text(data, "DOI")).unwrap_or_default();
        out.push(candidate);
    }
    out
}
