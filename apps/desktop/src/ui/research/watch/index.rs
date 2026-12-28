//! Compare the library's immutable public fields, never reports, reading history or local paths.
use rd_core::{DeskError, PaperId, ProjectId, Result, Revision};
use rd_library::{Candidate, Catalog, Field, Paper};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{cmp::Reverse, collections::HashMap};

pub(super) const TOPICS: &str = "literature-watch-topics-v1";

pub(super) fn review_scope(project: &str) -> String {
    format!("{project}/literature-watch-v1")
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Stamp {
    metadata: Revision,
    pdf: Revision,
}

fn field(hash: &mut Sha256, value: &str) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

impl Stamp {
    fn of(paper: &Paper) -> Self {
        let mut metadata = Sha256::new();
        for item in Field::ALL {
            field(&mut metadata, item.get(&paper.meta));
        }
        let mut pdf = Sha256::new();
        if let Some(sha) = paper.meta.sha {
            pdf.update(sha.0);
        }
        // The store may return historical versions in a different order after reopening.
        let mut versions: Vec<_> = paper.versions.iter().map(|v| (v.sha, &v.arxiv)).collect();
        versions.sort_unstable();
        pdf.update((versions.len() as u64).to_le_bytes());
        for (sha, arxiv) in versions {
            pdf.update(sha.0);
            field(&mut pdf, arxiv);
        }
        Self {
            metadata: Revision(metadata.finalize().into()),
            pdf: Revision(pdf.finalize().into()),
        }
    }

    fn change(self, last: Option<&Self>) -> Change {
        let Some(last) = last else { return Change::New };
        match (self.metadata != last.metadata, self.pdf != last.pdf) {
            (false, false) => Change::Seen,
            (true, false) => Change::Metadata,
            (false, true) => Change::Pdf,
            (true, true) => Change::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    New,
    Metadata,
    Pdf,
    Both,
    Seen,
}

pub(super) struct Row {
    pub id: PaperId,
    pub index: usize,
    pub change: Change,
    pub matched: Option<usize>,
    stamp: Stamp,
}

impl Row {
    pub(super) fn acknowledge(
        &mut self,
        store: &Store,
        project: &str,
        discovery: bool,
    ) -> Result<()> {
        // Seeing a suggestion is not the same as reviewing a newly linked project paper.
        store.put(
            Table::Session,
            &review_scope(project),
            &format!("{discovery}:{}", self.id),
            &((discovery, self.id), self.stamp),
        )?;
        self.change = Change::Seen;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Feed {
    pub linked: Vec<Row>,
    pub discovery: Vec<Row>,
    pub unread: Vec<PaperId>,
    pub terms: Vec<String>,
    pub custom: Option<String>,
}

impl Feed {
    pub(super) fn rows(&self, discovery: bool) -> &[Row] {
        if discovery {
            &self.discovery
        } else {
            &self.linked
        }
    }

    pub(super) fn load(
        store: &Store,
        scope: &str,
        project: ProjectId,
        catalog: &Catalog,
        question: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self> {
        let custom = store
            .get::<Option<String>>(Table::Session, scope, TOPICS)?
            .flatten();
        let terms = match &custom {
            Some(input) => input
                .split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | '、'))
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase)
                .collect(),
            None => question_terms(question),
        };
        let seen: HashMap<_, _> = store
            .list::<((bool, PaperId), Stamp)>(Table::Session, &review_scope(scope))?
            .into_iter()
            .collect();
        let mut feed = Self {
            terms,
            custom,
            ..Self::default()
        };
        for (index, paper) in catalog.papers.iter().enumerate() {
            if cancelled() {
                return Err(DeskError::Cancelled);
            }
            let linked = paper.projects.contains(&project);
            let matched = if linked {
                None
            } else {
                let Some(hit) = topic_hit(&paper.meta, &feed.terms) else {
                    continue;
                };
                Some(hit)
            };
            let stamp = Stamp::of(paper);
            let change = stamp.change(seen.get(&(!linked, paper.id)));
            let row = Row {
                id: paper.id,
                index,
                change,
                matched,
                stamp,
            };
            if linked {
                feed.linked.push(row);
            } else {
                feed.discovery.push(row);
            }
        }
        for rows in [&mut feed.linked, &mut feed.discovery] {
            rows.sort_unstable_by_key(|row| {
                let meta = &catalog.papers[row.index].meta;
                (
                    row.change == Change::Seen,
                    Reverse(&meta.year),
                    &meta.title,
                    row.id,
                )
            });
        }
        feed.unread = feed
            .linked
            .iter()
            .take_while(|row| row.change != Change::Seen)
            .map(|row| row.id)
            .collect();
        Ok(feed)
    }
}

fn topic_hit(meta: &Candidate, terms: &[String]) -> Option<usize> {
    if terms.is_empty() {
        return None;
    }
    for item in Field::ALL {
        let text = item.get(meta).to_lowercase();
        if let Some(hit) = terms.iter().position(|term| text.contains(term.as_str())) {
            return Some(hit);
        }
    }
    None
}

// Split mixed-script questions at script boundaries. A long, unsegmented Chinese question
// seldom appears verbatim in a title; use short adjacent pairs as editable starting terms.
fn question_terms(question: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut word = String::new();
    let mut han = false;
    for c in question.chars().chain([' ']) {
        let next_han = matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{3134f}');
        if !word.is_empty() && (!c.is_alphanumeric() || han != next_han) {
            if han && word.chars().count() > 4 {
                for (a, b) in word.chars().zip(word.chars().skip(1)) {
                    add_term(&mut terms, format!("{a}{b}"));
                    if terms.len() == 24 {
                        return terms;
                    }
                }
            } else {
                add_term(&mut terms, word.to_lowercase());
                if terms.len() == 24 {
                    return terms;
                }
            }
            word.clear();
        }
        if c.is_alphanumeric() {
            han = next_han;
            word.push(c);
        }
    }
    terms
}

fn add_term(terms: &mut Vec<String>, term: String) {
    if term.chars().count() < 2
        || !term.chars().any(char::is_alphabetic)
        || matches!(
            term.as_str(),
            "the"
                | "and"
                | "are"
                | "can"
                | "do"
                | "does"
                | "for"
                | "from"
                | "how"
                | "in"
                | "is"
                | "of"
                | "on"
                | "or"
                | "to"
                | "we"
                | "what"
                | "which"
                | "with"
                | "why"
                | "如何"
                | "怎么"
                | "哪些"
                | "可以"
                | "能否"
                | "是否"
                | "中的"
                | "研究"
                | "问题"
                | "提升"
                | "提高"
                | "改进"
                | "方法"
        )
        || terms.contains(&term)
    {
        return;
    }
    terms.push(term);
}
