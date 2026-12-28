use crate::{Candidate, arxiv_id, normalize_doi};
use rd_core::{DeskError, Result, Revision};
use rd_platform::open_local_file;
use regex::Regex;
use serde::Deserialize;
use std::{
    borrow::Cow,
    io::{Read, Seek},
    path::Path,
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tempfile::TempPath;
use url::Url;

mod publication;
mod scrape;
mod zotero;
pub use publication::{Publication, PublicationStatus, is_preprint, verify_publication};
pub use scrape::{ScrapeHit, ScrapeResult, scrape};
pub use zotero::zotero_bibliography;

/// Immutable PDF identity, with the number of pages available for background extraction.
#[derive(Debug, Clone, Copy)]
pub struct PdfInfo {
    pub sha: Revision,
    pub pages: u32,
}

/// Validate the header and page tree and hash the same platform-checked file handle.
pub fn inspect_pdf(path: &Path) -> Result<PdfInfo> {
    inspect(path, |_| ()).map(|(info, ())| info)
}

/// Validate a selected PDF and return its optional, untrusted Info title from the same bytes.
/// Missing or malformed title metadata does not invalidate an otherwise readable PDF.
pub fn inspect_pdf_with_title(path: &Path) -> Result<(PdfInfo, Option<String>)> {
    inspect(path, info_title)
}

fn info_title(doc: &lopdf::Document) -> Option<String> {
    let info = doc.trailer.get_deref(b"Info", doc).ok()?.as_dict().ok()?;
    let title = info.get_deref(b"Title", doc).ok()?;
    if title.as_str().ok()?.len() > 2048 {
        return None;
    }
    lopdf::decode_text_string(title).ok()
}

fn inspect<T>(path: &Path, read: impl FnOnce(&lopdf::Document) -> T) -> Result<(PdfInfo, T)> {
    let mut file = open_local_file(path)?;
    let mut signature = [0; 5];
    file.read_exact(&mut signature)?;
    if signature != *b"%PDF-" {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Not a PDF. Check the file header.",
                "原文不是 PDF，请检查文件头"
            )
            .into(),
        ));
    }
    file.rewind()?;
    let doc = lopdf::Document::load_from(&mut file).map_err(|_| {
        DeskError::Invalid(
            rd_core::tr!(
                "Could not parse the PDF. Check its integrity or password.",
                "PDF 无法解析，请检查完整性或密码"
            )
            .into(),
        )
    })?;
    let pages = doc.get_pages().len() as u32;
    if pages == 0 {
        return Err(DeskError::Invalid(
            rd_core::tr!("The PDF has no readable pages.", "PDF 不含可读页面").into(),
        ));
    }
    let extra = read(&doc);
    drop(doc);
    file.rewind()?;
    let sha = Revision::reader(file)?;
    Ok((PdfInfo { sha, pages }, extra))
}

#[derive(Deserialize)]
struct Feed {
    #[serde(default)]
    entry: Vec<Entry>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Entry {
    id: String,
    title: String,
    published: String,
    author: Vec<Author>,
    doi: String,
    journal_ref: String,
}
#[derive(Deserialize)]
struct Author {
    name: String,
}

fn clean(text: &str) -> String {
    static TAGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"</?[A-Za-z][A-Za-z0-9:_.-]*(?:\s+[^<>]*)?/?>").unwrap());
    let text = quick_xml::escape::unescape(text).unwrap_or(Cow::Borrowed(text));
    TAGS.replace_all(&text, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Read arXiv Atom metadata. Delivery URLs in the feed have no authority.
pub fn parse_atom(xml: &str) -> Result<Vec<Candidate>> {
    let feed: Feed = quick_xml::de::from_str(xml).map_err(|_| {
        DeskError::Protocol(
            rd_core::tr!(
                "Could not parse the Atom feed from arXiv.",
                "arXiv 返回的 Atom 数据无法解析"
            )
            .into(),
        )
    })?;
    feed.entry
        .into_iter()
        .take(20)
        .map(|e| {
            let arxiv = arxiv_id(&e.id).ok_or_else(|| {
                DeskError::Protocol(
                    rd_core::tr!("Invalid arXiv entry ID.", "arXiv 条目标识无效").into(),
                )
            })?;
            let title = clean(&e.title);
            if title.is_empty() {
                return Err(DeskError::Protocol(
                    rd_core::tr!("The arXiv entry has no title.", "arXiv 条目缺少题名").into(),
                ));
            }
            Ok(Candidate {
                title,
                authors: e
                    .author
                    .iter()
                    .map(|a| clean(&a.name))
                    .collect::<Vec<_>>()
                    .join(" and "),
                arxiv,
                doi: e.doi,
                year: e.published.chars().take(4).collect(),
                venue: clean(&e.journal_ref),
                ..Default::default()
            })
        })
        .collect()
}

/// Read Crossref's single-work envelope; no links or alternative download locations are followed.
pub fn parse_crossref(json: &str) -> Result<Candidate> {
    Ok(crossref_work(json)?.candidate)
}

fn crossref_work(json: &str) -> Result<scrape::Record> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|_| {
        DeskError::Protocol(
            rd_core::tr!(
                "Could not parse the JSON from Crossref.",
                "Crossref 返回的 JSON 无法解析"
            )
            .into(),
        )
    })?;
    scrape::Record::crossref(&value["message"])
}

fn crossref_item(item: &serde_json::Value) -> Result<Candidate> {
    let title = clean(item["title"][0].as_str().unwrap_or_default());
    let doi = item["DOI"].as_str().unwrap_or_default();
    if title.is_empty() || normalize_doi(doi).is_none() {
        return Err(DeskError::Protocol(
            rd_core::tr!(
                "Crossref did not return a valid title and DOI.",
                "Crossref 未返回有效的题名和 DOI"
            )
            .into(),
        ));
    }
    let authors = item["author"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let name = [a["given"].as_str(), a["family"].as_str()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            if name.is_empty() {
                a["name"].as_str().unwrap_or_default().to_string()
            } else {
                name
            }
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" and ");
    let year = ["issued", "published", "published-print", "published-online"]
        .iter()
        .find_map(|name| item[*name]["date-parts"][0][0].as_u64())
        .map(|y| y.to_string())
        .unwrap_or_default();
    Ok(Candidate {
        title,
        authors: clean(&authors),
        year,
        doi: doi.to_owned(),
        venue: item["container-title"][0]
            .as_str()
            .map(clean)
            .unwrap_or_default(),
        ..Default::default()
    })
}

/// Query terms are displayed before calling `lookup`; no document text is appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lookup {
    #[default]
    Title,
    Arxiv,
    Doi,
}

fn client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("ResearchDesk/0.1 (literature lookup)")
        .build()
        .map_err(|_| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "Could not initialize HTTPS. Check your network settings.",
                    "无法建立 HTTPS 客户端，请检查网络配置"
                )
                .into(),
            )
        })
}

fn get(
    client: &reqwest::blocking::Client,
    url: Url,
    timeout: u64,
) -> Result<reqwest::blocking::Response> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(timeout))
        .send()
        .map_err(|error| {
            let reason = if error.is_timeout() {
                rd_core::tr!("Request timed out.", "请求超时")
            } else {
                rd_core::tr!(
                    "Could not connect. Check the network.",
                    "连接失败，请检查网络"
                )
            };
            DeskError::Unavailable(reason.into())
        })?;
    if !response.status().is_success() {
        return Err(DeskError::Protocol(format!(
            "HTTP {}",
            response.status().as_u16()
        )));
    }
    Ok(response)
}

// Hold the slot through the response body. A scrape must not queue behind a long PDF transfer.
fn arxiv_throttle(queue: bool) -> Result<MutexGuard<'static, Option<Instant>>> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = if queue {
        LAST.lock().ok()
    } else {
        LAST.try_lock().ok()
    }
    .ok_or_else(|| {
        DeskError::Unavailable(
            rd_core::tr!("arXiv is busy. Try again later.", "arXiv 忙，请稍后再试").into(),
        )
    })?;
    if let Some(t) = *last {
        std::thread::sleep(Duration::from_secs(3).saturating_sub(t.elapsed()));
    }
    *last = Some(Instant::now());
    Ok(last)
}

/// The only DOI form accepted for the explicit Crossref lookup: one bare,
/// `doi:`-prefixed or doi.org-resolver identifier, returned lowercase-normalized
/// so the preview, the request path and the verified reply all name the same ID.
/// Inputs carrying free text, a URL query/fragment, credentials or a second
/// token are rejected rather than searched for or partly sent.
pub fn checked_doi(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > 2048 || raw.chars().any(char::is_control) {
        return None;
    }
    let lowered = raw.to_ascii_lowercase();
    let candidate = [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
    ]
    .iter()
    .find_map(|prefix| lowered.strip_prefix(prefix))
    .or_else(|| lowered.strip_prefix("doi:").map(str::trim_start))
    .unwrap_or(&lowered);
    if candidate.is_empty()
        || candidate
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || candidate.contains(['?', '#', '\\', '\u{fffd}'])
        || candidate.contains("//")
        || candidate.ends_with('/')
    {
        return None;
    }
    normalize_doi(candidate)
}

fn checked_query(kind: Lookup, query: &str) -> Result<Cow<'_, str>> {
    let query = query.trim();
    if query.len() > 2048
        || query.chars().any(char::is_control)
        || !query.chars().any(char::is_alphanumeric)
    {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Enter a valid title or identifier.",
                "请输入有效的题名或标识"
            )
            .into(),
        ));
    }
    match kind {
        Lookup::Title => Ok(Cow::Borrowed(query)),
        Lookup::Doi => checked_doi(query).map(Cow::Owned).ok_or_else(|| {
            DeskError::Invalid(rd_core::tr!("Invalid DOI format.", "DOI 格式不正确").into())
        }),
        Lookup::Arxiv => arxiv_id(query).map(Cow::Owned).ok_or_else(|| {
            DeskError::Invalid(
                rd_core::tr!("Invalid arXiv ID format.", "arXiv ID 格式不正确").into(),
            )
        }),
    }
}

fn arxiv_url(key: &str, value: &str) -> Url {
    let mut url = Url::parse("https://export.arxiv.org/api/query").unwrap();
    url.query_pairs_mut()
        .append_pair(key, value)
        .append_pair("max_results", "20");
    url
}

fn lookup_url(kind: Lookup, query: &str) -> Url {
    match kind {
        Lookup::Doi => {
            let mut url = Url::parse("https://api.crossref.org/works").unwrap();
            url.path_segments_mut().unwrap().push(query);
            url
        }
        Lookup::Arxiv => arxiv_url("id_list", query),
        Lookup::Title => arxiv_url("search_query", &format!("all:{query}")),
    }
}

fn read_metadata(response: impl Read) -> Result<String> {
    let mut body = String::new();
    const LIMIT: u64 = 4 * 1024 * 1024;
    response.take(LIMIT + 1).read_to_string(&mut body)?;
    if body.len() > LIMIT as usize {
        return Err(DeskError::Protocol(
            rd_core::tr!(
                "Online metadata exceeds the size limit.",
                "在线元数据超过大小限制"
            )
            .into(),
        ));
    }
    Ok(body)
}

fn lookup_work(query: &str, body: &str) -> Result<scrape::Record> {
    let mut work = crossref_work(body)?;
    if normalize_doi(&work.candidate.doi).as_deref() != Some(query) {
        return Err(DeskError::Protocol(
            rd_core::tr!(
                "Crossref returned a different DOI.",
                "Crossref 返回了不同的 DOI"
            )
            .into(),
        ));
    }
    work.candidate.doi = query.to_owned();
    Ok(work)
}

fn parse_lookup(kind: Lookup, query: &str, body: &str) -> Result<Vec<Candidate>> {
    if kind == Lookup::Doi {
        return Ok(vec![lookup_work(query, body)?.candidate]);
    }
    let mut rows = parse_atom(body)?;
    if kind == Lookup::Arxiv && !rows.is_empty() {
        rows.retain(|row| {
            row.arxiv.eq_ignore_ascii_case(query)
                || row
                    .arxiv
                    .rsplit_once(['v', 'V'])
                    .is_some_and(|(base, _)| base.eq_ignore_ascii_case(query))
        });
        if rows.is_empty() {
            return Err(DeskError::Protocol(
                rd_core::tr!(
                    "arXiv returned a different ID or version.",
                    "arXiv 返回的标识或版本不匹配"
                )
                .into(),
            ));
        }
    }
    Ok(rows)
}

/// Synchronous, user-initiated lookup for a blocking worker. The origin and request size are fixed.
pub fn lookup(kind: Lookup, query: &str) -> Result<Vec<Candidate>> {
    let query = checked_query(kind, query)?;
    let url = lookup_url(kind, &query);
    let _slot = (kind != Lookup::Doi)
        .then(|| arxiv_throttle(true))
        .transpose()?;
    let body = read_metadata(get(&client()?, url, 30)?)?;
    parse_lookup(kind, &query, &body)
}

/// Only canonical arXiv identifiers can be used for an explicit PDF download.
pub fn pdf_url(id: &str) -> Result<String> {
    let id = arxiv_id(id).ok_or_else(|| {
        DeskError::Invalid(
            rd_core::tr!("Select a valid arXiv entry.", "请选择有效的 arXiv 条目").into(),
        )
    })?;
    Ok(format!("https://arxiv.org/pdf/{id}"))
}

/// Download only after a dedicated user click. The owned temporary is deleted on rejection or failure.
pub fn download_arxiv(id: &str, private_dir: &Path) -> Result<(TempPath, PdfInfo)> {
    let url = Url::parse(&pdf_url(id)?).map_err(|_| {
        DeskError::Invalid(
            rd_core::tr!("Invalid arXiv PDF identifier.", "arXiv PDF 标识无效").into(),
        )
    })?;
    let slot = arxiv_throttle(true)?;
    let response = get(&client()?, url, 120)?;
    const LIMIT: u64 = 256 * 1024 * 1024;
    let expected = response.content_length();
    let mut file = tempfile::Builder::new()
        .prefix("arxiv-")
        .suffix(".pdf")
        .tempfile_in(private_dir)?;
    let bytes = std::io::copy(&mut response.take(LIMIT + 1), file.as_file_mut())?;
    drop(slot);
    if bytes > LIMIT || expected.is_some_and(|len| len != bytes) {
        return Err(DeskError::Protocol(
            rd_core::tr!(
                "The PDF download is incomplete or exceeds the size limit.",
                "PDF 下载不完整或超过大小限制"
            )
            .into(),
        ));
    }
    let path = file.into_temp_path();
    let info = inspect_pdf(&path)?;
    Ok((path, info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Document, Object, dictionary};

    #[test]
    fn pdf_title_decodes_the_info_entry_but_not_arbitrary_objects() {
        let mut doc = Document::new();
        let info = doc.add_object(dictionary! {
            "Title" => Object::string_literal("A study of nearest neighbors"),
        });
        doc.trailer.set("Info", info);
        assert_eq!(
            info_title(&doc).as_deref(),
            Some("A study of nearest neighbors")
        );
        doc.trailer.set(
            "Info",
            dictionary! {
                "Title" => dictionary! { "URI" => Object::string_literal("https://example.org") },
            },
        );
        assert_eq!(info_title(&doc), None);
    }

    #[test]
    fn doi_lookup_uses_only_the_normalized_id_and_rejects_a_different_reply() {
        let query = checked_query(Lookup::Doi, " https://doi.org/10.1234/ABC ").unwrap();
        assert_eq!(query, "10.1234/abc");
        let url = lookup_url(Lookup::Doi, &query);
        assert_eq!(url.host_str(), Some("api.crossref.org"));
        assert!(url.query().is_none() && url.fragment().is_none());
        assert!(url.path().contains("10.1234"));
        let matching = r#"{"message":{"title":["Work"],"DOI":"10.1234/ABC"}}"#;
        let rows = parse_lookup(Lookup::Doi, &query, matching).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].doi, "10.1234/abc");
        let different = r#"{"message":{"title":["Other work"],"DOI":"10.1234/other"}}"#;
        assert!(parse_lookup(Lookup::Doi, &query, different).is_err());
        let untitled = r#"{"message":{"title":[""],"DOI":"10.1234/abc"}}"#;
        assert!(parse_lookup(Lookup::Doi, &query, untitled).is_err());
    }
}
