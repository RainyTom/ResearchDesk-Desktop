//! Fold lookup fields once on the catalog worker, outside the UI's input loop.
use crate::desk::PaperInfo;

/// Fold keys on the catalog worker. Original PDF names stay out of model input and citations.
#[derive(Default)]
pub(crate) struct Lookup {
    entries: Vec<LookupEntry>,
    filenames: std::collections::HashMap<rd_core::PaperId, Box<str>>,
}

struct LookupEntry {
    key: Box<str>,
    title: Box<str>,
    file: Box<str>,
}

fn pdf_name(raw: &str) -> Option<&str> {
    if raw.len() < 5
        || !raw
            .get(raw.len() - 4..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".pdf"))
    {
        return None;
    }
    let stem = &raw[..raw.len() - 4];
    if stem == "."
        || stem == ".."
        || raw
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
    {
        return None;
    }
    Some(raw)
}

fn chosen_name<'a>(
    paper: &'a PaperInfo,
    version: Option<&'a rd_library::Version>,
) -> Option<&'a str> {
    if let Some(version) = version {
        if let Some(name) = version.original_name.as_deref().and_then(pdf_name) {
            return Some(name);
        }
        if let Some(name) = version
            .legacy
            .as_ref()
            .and_then(|p| p.as_path().file_name())
            .and_then(|n| n.to_str())
            .and_then(pdf_name)
        {
            return Some(name);
        }
    }
    // Managed objects have a digest, not a filename. Never expose the object key as a label.
    paper
        .pdf
        .as_deref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .and_then(pdf_name)
}

impl Lookup {
    pub(crate) fn build(papers: &[PaperInfo], catalog: &[rd_library::Paper]) -> Self {
        let mut entries = Vec::with_capacity(papers.len());
        let mut filenames = std::collections::HashMap::new();
        for (index, paper) in papers.iter().enumerate() {
            let version = catalog
                .get(index)
                .filter(|cat| cat.id == paper.id)
                .and_then(|cat| {
                    paper
                        .sha
                        .and_then(|sha| cat.versions.iter().find(|v| v.sha == sha))
                });
            let file = if let Some(name) = chosen_name(paper, version) {
                filenames.insert(paper.id, Box::<str>::from(name));
                name.to_lowercase().into_boxed_str()
            } else {
                Box::<str>::default()
            };
            entries.push(LookupEntry {
                key: paper.key.to_lowercase().into_boxed_str(),
                title: paper.title.to_lowercase().into_boxed_str(),
                file,
            });
        }
        Self { entries, filenames }
    }

    pub(crate) fn display_name(&self, paper: &PaperInfo) -> Option<&str> {
        self.filenames.get(&paper.id).map(AsRef::as_ref)
    }
}

fn rank(entry: &LookupEntry, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        Some(9)
    } else if &*entry.key == needle || &*entry.file == needle {
        Some(0)
    } else if entry.key.contains(needle) {
        Some(1)
    } else if entry.title.starts_with(needle) {
        Some(2)
    } else if entry.title.contains(needle) {
        Some(3)
    } else if entry.file.contains(needle) {
        Some(4)
    } else {
        None
    }
}

pub(crate) fn candidates<'a>(
    lookup: &Lookup,
    papers: &'a [PaperInfo],
    project: Option<&rd_core::ProjectId>,
    query: &str,
    attached: &[rd_core::PaperId],
    eligible: impl Fn(usize, rd_core::PaperId) -> bool,
) -> Vec<&'a PaperInfo> {
    let needle = query.to_lowercase();
    let mut top: Vec<(u8, &'a PaperInfo)> = Vec::with_capacity(6);
    for (index, (entry, paper)) in lookup.entries.iter().zip(papers).enumerate() {
        if project.is_some_and(|id| !paper.projects.contains(id))
            || attached.contains(&paper.id)
            || !eligible(index, paper.id)
        {
            continue;
        }
        let Some(score) = rank(entry, &needle) else {
            continue;
        };
        let at = top.partition_point(|(rank, _)| *rank <= score);
        if at == 6 || top.iter().any(|(_, p)| p.id == paper.id) {
            continue;
        }
        top.truncate(5);
        top.insert(at, (score, paper));
        if top.len() == 6 && (needle.is_empty() || top[5].0 == 0) {
            break;
        }
    }
    top.into_iter().map(|(_, paper)| paper).collect()
}
