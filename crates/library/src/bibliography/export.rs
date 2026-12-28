//! Bulk reference transfer formats built only from stored bibliographic fields.
//!
//! Every formatter deduplicates by paper ID in input order, resolves citation
//! keys deterministically for the frozen set, and never invents a venue type:
//! BibTeX uses `@misc`, CSL-JSON uses `document`, and RIS uses `GEN`, with the
//! venue kept as a generic container. User tags are preserved in each format.

use super::{allocate_key, bibtex_entry, bibliography, cite_key};
use crate::{Catalog, Note, Paper, arxiv_id, normalize_doi};
use rd_core::{DeskError, Result};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Collapse whitespace and drop control characters so one value stays on one
/// output line in RIS and Markdown and cannot forge a new record or link.
fn one_line(value: &str) -> String {
    let kept: String = value.chars().filter(|c| !c.is_control()).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unique_papers(papers: &[Paper]) -> Vec<&Paper> {
    let mut seen = HashSet::new();
    papers.iter().filter(|p| seen.insert(p.id)).collect()
}

/// Resolve one key per paper for a single frozen export, in input order.
fn resolved_keys(papers: &[&Paper]) -> Vec<String> {
    let mut used = HashSet::new();
    papers
        .iter()
        .map(|p| {
            let base = cite_key(p);
            let key = if used.contains(&base.to_ascii_lowercase()) {
                allocate_key(p, &used)
            } else {
                base
            };
            used.insert(key.to_ascii_lowercase());
            key
        })
        .collect()
}

fn clean_tags(paper: &Paper) -> Vec<String> {
    // Keep tag text verbatim apart from trimming and control removal, which
    // line-oriented formats require; never lowercase or rewrite a tag.
    let mut tags = Vec::new();
    for tag in &paper.tags {
        let tag: String = tag.chars().filter(|c| !c.is_control()).collect();
        let tag = tag.trim();
        if !tag.is_empty() && !tags.iter().any(|seen| seen == tag) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'!'
            | b'$' | b'&' | b'\'' | b'+' | b',' | b';' | b'=' | b':' | b'@' | b'/' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Canonical DOI resolver URL, or `None` when the stored DOI is invalid or is
/// itself an arXiv DOI (use [`canonical_arxiv_link`] for that work instead).
pub fn canonical_doi_link(paper: &Paper) -> Option<String> {
    let doi = normalize_doi(&paper.meta.doi)?;
    if arxiv_id(&doi).is_some() {
        return None;
    }
    Some(format!("https://doi.org/{}", percent_encode(&doi)))
}

/// Canonical arXiv abstract URL for the stored version, if a valid ID exists.
pub fn canonical_arxiv_link(paper: &Paper) -> Option<String> {
    let id = paper.meta.version_id()?;
    Some(format!("https://arxiv.org/abs/{}", percent_encode(&id)))
}

fn primary_link(paper: &Paper) -> Option<String> {
    canonical_doi_link(paper).or_else(|| canonical_arxiv_link(paper))
}

/// Export a frozen set as BibTeX entries with unique keys and `keywords`.
/// Fails without partial output when any paper has no title.
pub fn bibtex_export(papers: &[Paper]) -> Result<String> {
    let papers = unique_papers(papers);
    if papers.is_empty() {
        return Ok(String::new());
    }
    for paper in &papers {
        if paper.meta.title.trim().is_empty() {
            return Err(DeskError::Invalid(rd_core::trf!(
                "Paper {} has no title; give it a title before BibTeX export.",
                "文献 {} 缺少题名，请先补全题名后再导出 BibTeX",
                cite_key(paper)
            )));
        }
    }
    let keys = resolved_keys(&papers);
    let mut entries = Vec::with_capacity(papers.len());
    for (paper, key) in papers.iter().zip(&keys) {
        entries.push(bibtex_entry(paper, key)?);
    }
    let text = entries.join("\n");
    if bibliography(&text)?.len() != papers.len() {
        return Err(DeskError::Protocol(
            rd_core::tr!("The BibTeX export is not unique.", "导出的 BibTeX 条目不唯一").into(),
        ));
    }
    Ok(text)
}

/// Split an author string on explicit separators only.
///
/// The stored canonical form joins names with ` and ` (see the importers),
/// and a BibTeX/Zotero round trip may carry `Family, Given and Family, Given`.
/// A comma is therefore part of one name, never a separator: `Malkov, Yury`
/// is one person. Semicolons are explicit separators too, including when
/// mixed with comma-form names. Anything else — a corporate literal such as
/// `World Health Organization` — stays a single name, verbatim.
fn author_names(authors: &str) -> Vec<String> {
    let text = one_line(authors);
    if text.is_empty() {
        return Vec::new();
    }
    let text = text.replace([';', '；'], " and ");
    text.split(" and ")
        .map(one_line)
        .filter(|name| !name.is_empty())
        .collect()
}

fn csl_author(name: &str) -> Value {
    let mut author = Map::new();
    if let Some((family, given)) = name.split_once(',') {
        let (family, given) = (one_line(family), one_line(given));
        if !family.is_empty() {
            author.insert("family".into(), Value::String(family));
        }
        if !given.is_empty() {
            author.insert("given".into(), Value::String(given));
        }
        if author.is_empty() {
            author.insert("literal".into(), Value::String(name.to_owned()));
        }
    } else if let Some((given, family)) = name.rsplit_once(' ') {
        author.insert("given".into(), Value::String(given.to_owned()));
        author.insert("family".into(), Value::String(family.to_owned()));
    } else {
        author.insert("literal".into(), Value::String(name.to_owned()));
    }
    Value::Object(author)
}

fn issued_year(year: &str) -> Option<i64> {
    let head = year.trim().get(..4)?;
    if !head.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    head.parse().ok()
}

fn csl_item(paper: &Paper, key: &str) -> Value {
    let m = &paper.meta;
    let mut item = Map::new();
    item.insert("id".into(), Value::String(key.to_owned()));
    item.insert("type".into(), Value::String("document".into()));
    let title = one_line(&m.title);
    if !title.is_empty() {
        item.insert("title".into(), Value::String(title));
    }
    let authors: Vec<Value> = author_names(&m.authors).iter().map(|n| csl_author(n)).collect();
    if !authors.is_empty() {
        item.insert("author".into(), Value::Array(authors));
    }
    if let Some(year) = issued_year(&m.year) {
        item.insert(
            "issued".into(),
            serde_json::json!({ "date-parts": [[year]] }),
        );
    }
    let venue = one_line(&m.venue);
    if !venue.is_empty() {
        item.insert("container-title".into(), Value::String(venue));
    }
    if let Some(doi) = normalize_doi(&m.doi) {
        item.insert("DOI".into(), Value::String(doi));
    }
    if let Some(url) = primary_link(paper) {
        item.insert("URL".into(), Value::String(url));
    }
    if let Some(id) = m.version_id() {
        item.insert("archive".into(), Value::String("arXiv".into()));
        item.insert("archive_location".into(), Value::String(id));
    }
    let tags = clean_tags(paper);
    if !tags.is_empty() {
        item.insert("keyword".into(), Value::String(tags.join(", ")));
    }
    let scheme = one_line(&m.scheme_name);
    if !scheme.is_empty() {
        item.insert("note".into(), Value::String(scheme));
    }
    Value::Object(item)
}

/// Export a frozen set as a CSL-JSON array for Zotero, Word and Pandoc citeproc.
pub fn csl_json_export(papers: &[Paper]) -> Result<String> {
    let papers = unique_papers(papers);
    let keys = resolved_keys(&papers);
    let items: Vec<Value> = papers
        .iter()
        .zip(&keys)
        .map(|(paper, key)| csl_item(paper, key))
        .collect();
    Ok(format!("{}\n", serde_json::to_string_pretty(&items)?))
}

/// Export a frozen set as RIS records (`TY  - GEN`) for EndNote and JabRef.
pub fn ris_export(papers: &[Paper]) -> Result<String> {
    let papers = unique_papers(papers);
    let keys = resolved_keys(&papers);
    let mut out = String::new();
    for (paper, key) in papers.iter().zip(&keys) {
        let m = &paper.meta;
        out.push_str("TY  - GEN\n");
        out.push_str(&format!("ID  - {}\n", one_line(key)));
        let title = one_line(&m.title);
        if !title.is_empty() {
            out.push_str(&format!("TI  - {title}\n"));
        }
        for author in author_names(&m.authors) {
            out.push_str(&format!("AU  - {author}\n"));
        }
        if let Some(year) = issued_year(&m.year) {
            out.push_str(&format!("PY  - {year}\n"));
        }
        let venue = one_line(&m.venue);
        if !venue.is_empty() {
            out.push_str(&format!("T2  - {venue}\n"));
        }
        for tag in clean_tags(paper) {
            out.push_str(&format!("KW  - {tag}\n"));
        }
        if let Some(doi) = normalize_doi(&m.doi) {
            out.push_str(&format!("DO  - {doi}\n"));
        }
        if let Some(url) = primary_link(paper) {
            out.push_str(&format!("UR  - {url}\n"));
        }
        let scheme = one_line(&m.scheme_name);
        if !scheme.is_empty() {
            out.push_str(&format!("N1  - Scheme: {scheme}\n"));
        }
        out.push_str("ER  - \n");
    }
    Ok(out)
}

fn stem_of(note: &Note) -> Option<&str> {
    note.path.as_path().file_stem().and_then(|s| s.to_str())
}

/// Obsidian wikilink for the paper's single online report, only when its file
/// stem is unambiguous across the catalog. Never exposes a local path.
fn report_wikilink(paper: &Paper, catalog: &Catalog) -> Option<String> {
    let mut candidates = paper
        .reports
        .iter()
        .filter_map(|id| catalog.note(*id))
        .filter(|note| note.online && note.report);
    let note = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    let stem = stem_of(note)?;
    if stem.is_empty()
        || stem
            .chars()
            .any(|c| c.is_control() || ['[', ']', '|', '#', '^'].contains(&c))
    {
        return None;
    }
    let unambiguous = catalog
        .notes
        .iter()
        .filter(|other| {
            other.online
                && stem_of(other).is_some_and(|value| value.eq_ignore_ascii_case(stem))
        })
        .count()
        == 1;
    unambiguous.then(|| format!("[[{stem}]]"))
}

/// Escape user text for a Markdown link label or plain segment. Link targets
/// are built only from validated identifiers, so no raw HTML or URL can leak.
fn md_escape(value: &str) -> String {
    let mut escaped = String::new();
    for ch in one_line(value).chars() {
        if matches!(ch, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '~') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Export a frozen set as a Markdown citation list. Titles link to the
/// canonical DOI or arXiv page; a linked report appears as an Obsidian
/// wikilink. Tags are listed as plain escaped text.
pub fn markdown_export(papers: &[Paper], catalog: &Catalog) -> String {
    let papers = unique_papers(papers);
    let keys = resolved_keys(&papers);
    let mut lines = Vec::new();
    for (paper, key) in papers.iter().zip(&keys) {
        let paper = *paper;
        let m = &paper.meta;
        let label = if m.title.trim().is_empty() {
            md_escape(key)
        } else {
            md_escape(&m.title)
        };
        let mut line = match primary_link(paper) {
            Some(url) => format!("- [{label}]({url})"),
            None => format!("- {label}"),
        };
        let segment = |text: String, line: &mut String| {
            let text = text.trim_end_matches('.');
            if !text.is_empty() {
                line.push_str(". ");
                line.push_str(&text);
            }
        };
        let authors = md_escape(&m.authors);
        if !authors.is_empty() {
            segment(authors, &mut line);
        }
        let venue = md_escape(&m.venue);
        let year = md_escape(&m.year);
        let place = match (venue.is_empty(), year.is_empty()) {
            (false, false) => format!("{venue}, {year}"),
            (false, true) => venue,
            (true, false) => year,
            (true, true) => String::new(),
        };
        if !place.is_empty() {
            segment(place, &mut line);
        }
        if canonical_doi_link(paper).is_some()
            && let Some(id) = m.version_id()
        {
            let url = canonical_arxiv_link(paper).unwrap_or_default();
            segment(format!("arXiv:[{}]({url})", md_escape(&id)), &mut line);
        }
        if let Some(link) = report_wikilink(paper, catalog) {
            segment(link, &mut line);
        }
        let tags = clean_tags(paper);
        if !tags.is_empty() {
            let listed = tags.iter().map(|t| md_escape(t)).collect::<Vec<_>>().join(", ");
            segment(format!("Tags: {listed}"), &mut line);
        }
        line.push('.');
        lines.push(line);
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metadata, parse_bibtex};
    use rd_core::{DocumentId, RelPath, Revision};

    fn paper(key: &str, title: &str) -> Paper {
        let mut p = Paper::default();
        p.key = key.into();
        p.meta.title = title.into();
        p
    }

    fn rich() -> Paper {
        let mut p = paper("HNSW2018", "Efficient [Graph] Search & Retrieval {v2}");
        p.meta.authors = "Ming Li and Wei Wang".into();
        p.meta.year = "2018".into();
        p.meta.venue = "SIGIR".into();
        p.meta.doi = "https://doi.org/10.1234/ABC(def)".into();
        p.meta.arxiv = "1603.09320v2".into();
        p.meta.scheme_name = "HNSW".into();
        p.tags = vec!["graph search".into(), "图索引".into()];
        p
    }

    fn note(path: &str, online: bool) -> Note {
        Note {
            id: DocumentId::new(),
            path: RelPath::new(path).unwrap(),
            revision: Revision::of(b"report"),
            online,
            report: true,
            title: "Report".into(),
            project: None,
            metadata: Metadata::default(),
            paired: None,
            links: Vec::new(),
            preview: String::new(),
            diagnostic: None,
        }
    }

    #[test]
    fn bibtex_export_round_trips_with_unique_keys_and_preserved_tags() {
        let first = rich();
        let mut second = paper("HNSW2018", "Another graph method");
        second.meta.year = "2019".into();
        let text = bibtex_export(&[first.clone(), second, first]).unwrap();
        let rows = parse_bibtex(&text).unwrap();
        assert_eq!(rows.len(), 2, "repeated paper must be deduplicated: {text}");
        assert_eq!(rows[0].key, "HNSW2018");
        assert_ne!(rows[1].key.to_ascii_lowercase(), "hnsw2018");
        assert!(text.contains("Graph") && text.contains("图索引"), "{text}");
        assert!(text.contains("keywords"), "{text}");
        assert!(rows[0].doi.contains("10.1234/abc"), "{text}");
        assert_eq!(crate::merge_bibtex(&text, &text).unwrap(), text, "re-import must be idempotent");
    }

    #[test]
    fn bibtex_export_rejects_a_missing_title_without_partial_output() {
        let mut untitled = paper("X2020", "");
        untitled.meta.year = "2020".into();
        assert!(bibtex_export(&[rich(), untitled]).is_err());
    }

    #[test]
    fn csl_json_carries_authors_year_identifiers_and_tags() {
        let mut single = paper("Solo2021", "Single author work");
        single.meta.authors = "张三 and 李四".into();
        single.meta.year = "2021".into();
        let text = csl_json_export(&[rich(), single]).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let items = value.as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "HNSW2018");
        assert_eq!(items[0]["type"], "document");
        assert_eq!(items[0]["author"][0]["family"], "Li");
        assert_eq!(items[0]["author"][0]["given"], "Ming");
        assert_eq!(items[0]["author"][1]["family"], "Wang");
        assert_eq!(items[0]["issued"]["date-parts"][0][0], 2018);
        assert_eq!(items[0]["DOI"], "10.1234/abc(def)");
        assert_eq!(items[0]["URL"], "https://doi.org/10.1234/abc%28def%29");
        assert!(items[0]["keyword"].as_str().unwrap().contains("图索引"));
        assert_eq!(items[1]["author"][0]["literal"], "张三");
    }

    #[test]
    fn comma_authors_keep_their_count_and_spelling_in_csl_and_ris() {
        let au_lines = |text: &str| text.lines().filter(|line| line.starts_with("AU  - ")).count();
        let authors_of = |text: &str| serde_json::from_str::<Value>(text).unwrap()[0]["author"].clone();

        // BibTeX canonical form: the comma belongs to one person.
        let mut single = paper("Malkov2018", "Approximate nearest neighbors");
        single.meta.authors = "Malkov, Yury".into();
        let csl = csl_json_export(&[single.clone()]).unwrap();
        let ris = ris_export(&[single]).unwrap();
        assert_eq!(authors_of(&csl).as_array().unwrap().len(), 1, "{csl}");
        assert_eq!(authors_of(&csl)[0]["family"], "Malkov");
        assert_eq!(authors_of(&csl)[0]["given"], "Yury");
        assert_eq!(au_lines(&ris), 1, "{ris}");
        assert!(ris.contains("AU  - Malkov, Yury\n"), "{ris}");

        // Explicit `and` still separates comma-form names.
        let mut pair = paper("Malkov2018", "Approximate nearest neighbors");
        pair.meta.authors = "Malkov, Yury and Yashunin, Dmitry".into();
        let csl = csl_json_export(&[pair.clone()]).unwrap();
        let ris = ris_export(&[pair]).unwrap();
        assert_eq!(authors_of(&csl).as_array().unwrap().len(), 2, "{csl}");
        assert_eq!(authors_of(&csl)[1]["family"], "Yashunin");
        assert_eq!(au_lines(&ris), 2, "{ris}");

        // Semicolons separate even when names use commas; tags stay verbatim.
        let mut mixed = paper("Mixed2020", "Mixed separators");
        mixed.meta.authors = "Malkov, Yury; Yashunin, Dmitry；王小明".into();
        mixed.tags = vec!["graph  search".into()];
        let csl = csl_json_export(&[mixed.clone()]).unwrap();
        let ris = ris_export(&[mixed]).unwrap();
        assert_eq!(authors_of(&csl).as_array().unwrap().len(), 3, "{csl}");
        assert_eq!(authors_of(&csl)[0]["family"], "Malkov");
        assert_eq!(authors_of(&csl)[2]["literal"], "王小明");
        assert_eq!(au_lines(&ris), 3, "{ris}");
        assert!(ris.contains("AU  - Yashunin, Dmitry\n"), "{ris}");
        assert!(ris.contains("KW  - graph  search\n"), "{ris}");

        // An unseparated corporate literal is one author, never guessed apart.
        let mut corporate = paper("WHO2021", "Guidance");
        corporate.meta.authors = "World Health Organization".into();
        corporate.tags = vec!["graph  search".into()];
        let csl = csl_json_export(&[corporate.clone()]).unwrap();
        let ris = ris_export(&[corporate]).unwrap();
        assert_eq!(authors_of(&csl).as_array().unwrap().len(), 1, "{csl}");
        assert_eq!(au_lines(&ris), 1, "{ris}");
        assert!(ris.contains("AU  - World Health Organization\n"), "{ris}");
        assert!(csl.contains("graph  search"), "{csl}");
    }

    #[test]
    fn ris_export_is_one_well_formed_record_per_paper() {
        let mut attack = paper("A2022", "Title\nER  - forged");
        attack.meta.authors = "Ming Li and Wei Wang".into();
        attack.meta.year = "2022".into();
        attack.meta.doi = "10.1234/XYZ".into();
        attack.tags = vec!["retrieval".into()];
        let text = ris_export(&[attack.clone(), rich()]).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for line in &lines {
            // Canonical RIS prefix: 2-char tag, then "  - ", then the value
            // ("ER  - " carries an empty value and is exactly 6 bytes).
            let bytes = line.as_bytes();
            assert!(
                bytes.len() >= 6
                    && bytes[0].is_ascii_uppercase()
                    && (bytes[1].is_ascii_uppercase() || bytes[1].is_ascii_digit())
                    && &bytes[2..6] == b"  - ",
                "malformed RIS line: {line:?}"
            );
        }
        assert!(lines.iter().all(|line| !line.starts_with("TY") || *line == "TY  - GEN"));
        // Exact field sequence per record, TY first and ER last.
        let tags: Vec<&str> = lines.iter().map(|line| &line[..2]).collect();
        let expected: [&[&str]; 2] = [
            &["TY", "ID", "TI", "AU", "AU", "PY", "KW", "DO", "UR", "ER"],
            &[
                "TY", "ID", "TI", "AU", "AU", "PY", "T2", "KW", "KW", "DO", "UR", "N1", "ER",
            ],
        ];
        let mut start = 0;
        for record in expected {
            let end = tags[start..]
                .iter()
                .position(|tag| *tag == "ER")
                .map(|offset| start + offset)
                .expect("record without ER terminator");
            assert_eq!(&tags[start..=end], record, "RIS field sequence in {text}");
            start = end + 1;
        }
        assert_eq!(start, tags.len(), "trailing lines after final ER in {text}");
        assert_eq!(text.matches("TY  - GEN").count(), 2);
        assert_eq!(text.matches("ER  - ").count(), 2);
        assert!(text.contains("AU  - Ming Li") && text.contains("KW  - retrieval"));
        assert!(text.contains("DO  - 10.1234/xyz"));
        assert!(!text.contains("forged\nER"));
    }

    #[test]
    fn markdown_links_ids_and_only_an_unambiguous_online_report() {
        let mut p = rich();
        p.meta.title = "Graph [x](https://evil.example) <script>alert(1)</script>".into();
        let linked = note("论文精读/图索引/2018-SIGIR-HNSW.md", true);
        p.reports = vec![linked.id];
        let catalog = Catalog {
            papers: vec![p.clone()],
            notes: vec![linked],
        };
        let text = markdown_export(&[p], &catalog);
        assert!(text.contains("https://doi.org/10.1234/abc%28def%29"), "{text}");
        assert!(text.contains("https://arxiv.org/abs/1603.09320v2"), "{text}");
        assert!(text.contains("[[2018-SIGIR-HNSW]]"), "{text}");
        assert!(text.contains("Tags: graph search, 图索引"), "{text}");
        assert!(!text.contains("<script>"), "{text}");
        assert!(text.contains("\\[x\\]"), "{text}");
        assert!(!text.contains("[x](https://evil.example)"), "{text}");

        let mut ambiguous_paper = rich();
        let first = note("论文精读/甲/2018-SIGIR-HNSW.md", true);
        let second_note = note("论文精读/乙/2018-SIGIR-HNSW.md", true);
        ambiguous_paper.reports = vec![first.id];
        let ambiguous = Catalog {
            papers: vec![ambiguous_paper.clone()],
            notes: vec![first, second_note],
        };
        assert!(!markdown_export(&[ambiguous_paper.clone()], &ambiguous).contains("[["), "ambiguous stem must not link");

        let offline = note("论文精读/图索引/2018-SIGIR-HNSW.md", false);
        ambiguous_paper.reports = vec![offline.id];
        let offline_catalog = Catalog {
            papers: vec![ambiguous_paper.clone()],
            notes: vec![offline],
        };
        assert!(!markdown_export(&[ambiguous_paper], &offline_catalog).contains("[["), "offline report must not link");
    }

    #[test]
    fn markdown_prefers_the_arxiv_page_for_an_arxiv_doi() {
        let mut p = paper("X2018", "Old preprint");
        p.meta.doi = "10.48550/arXiv.1603.09320".into();
        let text = markdown_export(&[p], &Catalog::default());
        assert!(text.contains("https://arxiv.org/abs/1603.09320"), "{text}");
        assert!(!text.contains("doi.org/10.48550"), "{text}");
    }

    #[test]
    fn empty_exports_are_empty_not_an_unfiltered_fallback() {
        assert_eq!(bibtex_export(&[]).unwrap(), "");
        assert_eq!(serde_json::from_str::<Value>(&csl_json_export(&[]).unwrap()).unwrap(), Value::Array(vec![]));
        assert_eq!(ris_export(&[]).unwrap(), "");
        assert_eq!(markdown_export(&[], &Catalog::default()), "");
    }

    /// Opt-in proof against a real local Pandoc: each export format is fed on
    /// stdin and read back as CSL-JSON. Gated by the absolute `RD_PANDOC`
    /// path; run explicitly with `--ignored`. Offline, public facts only.
    #[test]
    #[ignore = "requires RD_PANDOC set to an absolute pandoc executable path"]
    fn pandoc_interop_formats() {
        use std::io::Write as _;
        use std::path::Path;
        use std::process::{Command, Stdio};

        let exe = std::env::var_os("RD_PANDOC")
            .expect("set RD_PANDOC to the absolute pandoc executable path");
        assert!(
            Path::new(&exe).is_absolute(),
            "RD_PANDOC must be an absolute path: {exe:?}"
        );

        // Public records, cited: HNSW title/DOI in
        // crates/library/tests/scrape_hnsw.rs:6-7 and
        // https://doi.org/10.1109/TPAMI.2018.2889473 (Yu A. Malkov,
        // D. A. Yashunin; TPAMI publication year 2020). Authors use the
        // canonical BibTeX/RIS `Family, Given` form so every reader splits
        // family from given unambiguously.
        let mut hnsw = paper(
            "Malkov2020",
            "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs",
        );
        hnsw.meta.authors = "Malkov, Yu A. and Yashunin, D. A.".into();
        hnsw.meta.year = "2020".into();
        hnsw.meta.venue = "IEEE Transactions on Pattern Analysis and Machine Intelligence".into();
        hnsw.meta.doi = "10.1109/TPAMI.2018.2889473".into();
        hnsw.meta.arxiv = "1603.09320".into();
        hnsw.meta.scheme_name = "HNSW".into();
        hnsw.tags = vec!["图索引".into()];

        // Public record: Crossref https://doi.org/10.14778/3303753.3303754
        // (PVLDB 2019; Cong Fu, Chao Xiang, Changxu Wang, Deng Cai).
        let mut nsg = paper(
            "Fu2019",
            "Fast approximate nearest neighbor search with the navigating spreading-out graph",
        );
        nsg.meta.authors = "Fu, Cong and Xiang, Chao and Wang, Changxu and Cai, Deng".into();
        nsg.meta.year = "2019".into();
        nsg.meta.venue = "PVLDB".into();
        nsg.meta.doi = "10.14778/3303753.3303754".into();
        nsg.meta.scheme_name = "NSG".into();
        nsg.tags = vec!["navigable small world graph".into()];

        let papers = [hnsw, nsg];
        let expected: [(&str, &str, &[&str]); 2] = [
            (
                "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs",
                "10.1109/TPAMI.2018.2889473",
                &["Malkov", "Yashunin"],
            ),
            (
                "Fast approximate nearest neighbor search with the navigating spreading-out graph",
                "10.14778/3303753.3303754",
                &["Fu", "Xiang", "Wang", "Cai"],
            ),
        ];
        // BibTeX readers may normalize title capitalization; compare the
        // same words ignoring case and spacing only.
        let same_title = |left: &str, right: &str| {
            left.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .eq_ignore_ascii_case(&right.split_whitespace().collect::<Vec<_>>().join(" "))
        };

        let run = |from: &str, input: &str| -> String {
            let mut child = Command::new(&exe)
                .args(["--from", from, "--to", "csljson"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap_or_else(|error| panic!("could not start pandoc ({from}): {error}"));
            child
                .stdin
                .take()
                .expect("pandoc stdin")
                .write_all(input.as_bytes())
                .expect("write to pandoc stdin");
            let output = child.wait_with_output().expect("wait for pandoc");
            assert!(
                output.status.success(),
                "pandoc --from {from} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).expect("pandoc output must be UTF-8")
        };

        for (from, input) in [
            ("bibtex", bibtex_export(&papers).unwrap()),
            ("csljson", csl_json_export(&papers).unwrap()),
            ("ris", ris_export(&papers).unwrap()),
        ] {
            let text = run(from, &input);
            let value: Value = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("pandoc --from {from} output is not JSON: {error}: {text}"));
            let items = value
                .as_array()
                .unwrap_or_else(|| panic!("pandoc --from {from} output is not an array: {text}"));
            assert_eq!(items.len(), 2, "pandoc --from {from}: {text}");

            // Field uniqueness across the record set: a duplicated DOI, title
            // or id field in either record would raise these raw counts.
            let lower = text.to_lowercase();
            for field in ["\"doi\"", "\"title\"", "\"id\""] {
                assert_eq!(lower.matches(field).count(), 2, "field {field} from {from}: {text}");
            }
            let ids: std::collections::HashSet<&str> = items
                .iter()
                .filter_map(|item| item["id"].as_str())
                .filter(|id| !id.is_empty())
                .collect();
            assert_eq!(ids.len(), 2, "records must be identifiable from {from}: {text}");

            for (title, doi, families) in expected {
                let record = items
                    .iter()
                    .find(|item| {
                        item["DOI"]
                            .as_str()
                            .is_some_and(|found| found.eq_ignore_ascii_case(doi))
                    })
                    .unwrap_or_else(|| panic!("no {doi} record from {from}: {text}"));
                assert!(
                    record["title"]
                        .as_str()
                        .is_some_and(|found| same_title(found, title)),
                    "title via {from}: expected {title:?}, got {record}"
                );
                let found: Vec<&str> = record["author"]
                    .as_array()
                    .unwrap_or_else(|| panic!("author array via {from}: {record}"))
                    .iter()
                    .filter_map(|author| author["family"].as_str())
                    .collect();
                assert_eq!(found.len(), families.len(), "author count via {from}: {record}");
                for family in families {
                    assert!(found.contains(family), "missing author {family} via {from}: {record}");
                }
            }

            if from != "bibtex" {
                assert!(text.contains("图索引"), "unicode tag via {from}: {text}");
            }
        }
    }
}
