use crate::{Candidate, Paper};
use biblatex::{Bibliography, ChunksExt};
use rd_core::{DeskError, Result};
use std::collections::HashSet;

mod export;
pub use export::*;

/// Clipboard or manuscript representation of a library record.
#[derive(Clone, Copy, Debug)]
pub enum CitationStyle {
    BibTex,
    Key,
    Plain,
}

fn bibliography(text: &str) -> Result<Bibliography> {
    Bibliography::parse(text.trim_start_matches('\u{feff}')).map_err(|e| {
        DeskError::Invalid(rd_core::trf!(
            "Could not parse BibTeX: {e}",
            "BibTeX 无法解析：{e}"
        ))
    })
}

/// Parse every entry without resolving file paths, URLs or embedded commands.
pub fn parse_bibtex(text: &str) -> Result<Vec<Candidate>> {
    let bib = bibliography(text)?;
    if bib.is_empty() {
        return Err(DeskError::Invalid(
            rd_core::tr!("No BibTeX entries found.", "BibTeX 中未找到条目").into(),
        ));
    }
    Ok(bib
        .iter()
        .map(|e| {
            let field = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| e.get(k))
                    .map(|s| s.format_verbatim())
                    .unwrap_or_default()
            };
            Candidate {
                title: field(&["title"]),
                authors: field(&["author"]),
                year: field(&["year", "date"]).chars().take(4).collect(),
                venue: field(&[
                    "journal",
                    "journaltitle",
                    "booktitle",
                    "publisher",
                    "howpublished",
                ]),
                doi: field(&["doi"]),
                arxiv: field(&["eprint"]),
                key: e.key.clone(),
                ..Default::default()
            }
        })
        .collect())
}

fn legal(key: &str) -> bool {
    key.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_:.+-".contains(&c))
        && !key.contains("--")
}

pub(crate) fn allocate_key(p: &Paper, used: &HashSet<String>) -> String {
    for key in [&p.key, &p.meta.key] {
        if legal(key) && !used.contains(&key.to_ascii_lowercase()) {
            return key.clone();
        }
    }
    let mut prefix: String = p
        .meta
        .scheme_name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if prefix.is_empty() {
        prefix.push_str("paper");
    }
    prefix.extend(p.meta.year.chars().filter(char::is_ascii_digit));
    let id = p.id.0.simple().to_string();
    for len in 8..=id.len() {
        let key = format!("{prefix}_{}", &id[..len]);
        if !used.contains(&key.to_ascii_lowercase()) {
            return key;
        }
    }
    let mut suffix = 2_u64;
    loop {
        let key = format!("{prefix}_{id}_{suffix}");
        if !used.contains(&key.to_ascii_lowercase()) {
            return key;
        }
        suffix += 1;
    }
}

/// A stored key survives metadata edits. Collision resolution occurs on first insertion.
pub fn cite_key(paper: &Paper) -> String {
    if legal(&paper.key) {
        return paper.key.clone();
    }
    allocate_key(paper, &HashSet::new())
}

fn escape(value: &str) -> String {
    let mut escaped = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\textbackslash{}"),
            '^' => escaped.push_str("\\textasciicircum{}"),
            '~' => escaped.push_str("\\textasciitilde{}"),
            '{' | '}' | '$' | '%' | '&' | '#' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            c if c.is_control() => escaped.push(' '),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// One checked BibTeX entry under an explicit key, including user `keywords`.
pub(super) fn bibtex_entry(paper: &Paper, key: &str) -> Result<String> {
    let m = &paper.meta;
    if m.title.trim().is_empty() {
        return Err(DeskError::Invalid(
            rd_core::tr!("Enter the paper title first.", "需先补全论文题名").into(),
        ));
    }
    let keywords = paper
        .tags
        .iter()
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let doi = crate::normalize_doi(&m.doi).unwrap_or_else(|| m.doi.trim().to_owned());
    let arxiv = crate::arxiv_id(&m.arxiv).unwrap_or_else(|| m.arxiv.trim().to_owned());
    let mut bib = format!("@misc{{{key},\n");
    for (name, value) in [
        ("title", &m.title),
        ("author", &m.authors),
        ("year", &m.year),
        ("howpublished", &m.venue),
        ("doi", &doi),
        ("eprint", &arxiv),
        ("keywords", &keywords),
    ] {
        if !value.trim().is_empty() {
            bib.push_str(&format!("  {name} = {{{}}},\n", escape(value)));
        }
    }
    bib.push_str("}\n");
    let parsed = bibliography(&bib)?;
    if parsed.len() != 1 || parsed.get(key).is_none() {
        return Err(DeskError::Invalid(
            rd_core::tr!("The export entry is not unique.", "导出条目不唯一").into(),
        ));
    }
    Ok(bib)
}

/// Produce a single checked record, never an unparsed multi-entry string supplied by a candidate.
pub fn format_reference(paper: &Paper, style: CitationStyle) -> Result<String> {
    let m = &paper.meta;
    let key = cite_key(paper);
    match style {
        CitationStyle::Key => Ok(key),
        CitationStyle::Plain => Ok([&m.authors, &m.title, &m.venue, &m.year, &m.doi]
            .into_iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(". ")),
        CitationStyle::BibTex => bibtex_entry(paper, &key),
    }
}

/// Prepare an additive export, rejecting any unequal item under an existing citation key.
pub fn merge_bibtex(existing: &str, additions: &str) -> Result<String> {
    let original = bibliography(existing)?;
    let incoming = bibliography(additions)?;
    let mut text = existing.to_string();
    for entry in incoming.iter() {
        if let Some(old) = original
            .iter()
            .find(|e| e.key.eq_ignore_ascii_case(&entry.key))
        {
            if old.to_biblatex_string() != entry.to_biblatex_string() {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "Citation key {} is already used by another entry.",
                    "引用键 {} 已被不同条目使用",
                    entry.key
                )));
            }
        } else {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&entry.to_biblatex_string());
            text.push('\n');
        }
    }
    bibliography(&text)?;
    Ok(text)
}
