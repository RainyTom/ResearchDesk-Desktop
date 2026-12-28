//! A separate timeline, never a reordered P or S table. Stored excerpts are equality keys only.
use super::{Reviewed, stale_material};
use crate::flow::{
    research::{stale, steering::safe_hint},
    trail::{
        Basis, Kind,
        direction::{Direction, Mark},
    },
};
use rd_core::{DeskError, Result, Source, tr};
use rd_research::Context;
use regex::Regex;
use serde::Serialize;
use std::{
    borrow::Cow,
    cell::OnceCell,
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

const RULES: &str = concat!(
    "\nThe research_direction is the researcher's current working direction, not evidence, a grant or a permanent rule. ",
    "Relation endpoints are 1-based positions in its timeline, not source tokens. Dates do not prove influence. ",
    "Respect the current focus, pins, exclusions and researcher corrections. A prior_interpretation is a human-reviewed ",
    "model suggestion, not the authors' evidence or motivation. When sources is empty it is provisional guidance only: do not cite it. ",
    "For relevant branches, explain the predecessor's constraint, method choice, unresolved limitation and later response. ",
    "Distinguish reported motivation from a hypothesis. Offer an alternative explanation and a small distinguishing experiment. ",
    "Only current excerpts can support a claim. An empty sources list is an evidence gap; a passage is a one-sided clue. ",
    "Report excerpts are secondary accounts; a citation, report link, metadata or similarity is not proof of inheritance. ",
    "If new, non-excluded evidence challenges a pin or exclusion, cite the counterevidence and explain why to revisit it. ",
    "You may propose reopening, merging or splitting branches for joint review; do not retrieve excluded material, ",
    "treat a suggestion as accepted, or change a decision yourself. Keep the existing reply format."
);
const PAIRS: &str = "\nEven on a follow-up that does not ask about history, the applied direction invites new connections supported by this turn's excerpts, not just repetitions of the saved graph. For each such proposal put one standalone line in the visible answer (inside text when JSON is required): Extension, Adaptation, Comparison, Challenge, Motivation or Related, then a colon, a specific relationship and two bracketed current S tokens in foundation-to-later order. Use distinct papers, include both tokens in sources when required, never mix namespaces, and omit unsupported pairs. A proposal to reconsider a decision still needs the researcher's approval.";

pub(in crate::flow::research) struct Prompt {
    pub(in crate::flow::research) json: String,
    pairs: bool,
}

impl Prompt {
    pub(in crate::flow::research) fn instruct(&self, system: &mut String) {
        system.push_str(RULES);
        if self.pairs {
            system.push_str(PAIRS);
        }
    }
}

fn plain_label(text: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}|",
            r#"(?:^|[\s"'(=:])(?:/[^\s/]|[\pL\pN_.~-]+/[\pL\pN_.~-]{2,})"#
        ))
        .expect("local identities and old references")
    });
    let joined: Cow<'_, str> = if text.contains(['\n', '\r', '\t']) {
        Cow::Owned(text.replace(['\n', '\r', '\t'], " "))
    } else {
        Cow::Borrowed(text)
    };
    safe_hint(&joined) && !PRIVATE.is_match(&joined)
}

fn plain(text: &str) -> bool {
    // Bare citation-looking tokens in prose can silently refer to a different turn. In a
    // catalog-verified title, words such as "p53" are just the paper's bibliographic label.
    static OLD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^a-zA-Z0-9_])[SEP][0-9]+(?:$|[^a-zA-Z0-9_])")
            .expect("prior source token")
    });
    plain_label(text) && !OLD.is_match(text)
}

fn excerpts(draft: &Direction) -> impl Iterator<Item = &str> {
    draft
        .edges
        .iter()
        .flat_map(|e| match &e.basis {
            Basis::Reading { first, second } => [Some(first.1.as_str()), Some(second.1.as_str())],
            Basis::Passage { quote, .. } => [Some(quote.as_str()), None],
            _ => [None, None],
        })
        .flatten()
}

struct Quotes<'a> {
    draft: &'a Direction,
    fragments: OnceCell<HashSet<&'a [u8]>>,
}

impl<'a> Quotes<'a> {
    fn new(draft: &'a Direction) -> Self {
        Self {
            draft,
            fragments: OnceCell::new(),
        }
    }

    fn contains(&self, text: &str) -> bool {
        let text = text.trim();
        if excerpts(self.draft).any(|quote| crate::flow::trail::repeats_excerpt(text, quote)) {
            return true;
        }
        // Also catch a literal clause embedded in otherwise new prose without retaining a
        // second copy of any source. Build this index just once if a long label needs it.
        const WINDOW: usize = 24;
        if text.len() < WINDOW {
            return false;
        }
        let fragments = self.fragments.get_or_init(|| {
            excerpts(self.draft)
                .flat_map(|s| s.as_bytes().windows(WINDOW).step_by(6))
                .collect()
        });
        text.as_bytes()
            .windows(WINDOW)
            .any(|w| fragments.contains(w))
    }
}

pub(super) fn check_text(draft: &Direction) -> Result<()> {
    let quotes = Quotes::new(draft);
    if draft.papers.iter().any(|p| !plain_label(&p.title))
        || (draft.is_empty() && !draft.focus.trim().is_empty())
        || std::iter::once(&draft.focus)
            .chain(&draft.comments)
            .any(|text| !text.trim().is_empty() && (!plain(text) || quotes.contains(text)))
    {
        return Err(DeskError::Invalid(tr!(
            "Use a plain paper title and a short interpretation in your own words. Remove private paths, credentials, identifiers, old source tokens and copied passages before applying.",
            "请使用纯文字题名，并用自己的话描述方向和批注；请移除私有路径、凭据、内部标识、旧来源编号及复制的原文后再应用。"
        ).into()));
    }
    Ok(())
}

fn selection_conflict() -> DeskError {
    DeskError::Conflict(tr!(
        "This selection or included history uses a currently excluded paper. Remove that material or history, or lift the exclusion and reapply the direction before reviewing the request.",
        "本轮材料或勾选的历史使用了当前排除的论文。请移除冲突材料或历史，或解除排除、重新应用方向后再核对请求。"
    ).into())
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Extension => "extension",
        Kind::Adaptation => "adaptation",
        Kind::Comparison => "comparison",
        Kind::Challenge => "challenge",
        Kind::Motivation => "motivation",
        Kind::Related => "related",
    }
}

fn priority(mark: Mark) -> &'static str {
    match mark {
        Mark::Normal => "normal",
        Mark::Pinned => "pinned",
        Mark::Excluded => "excluded",
    }
}

#[derive(Serialize)]
struct Node<'a> {
    title: &'a str,
    year: Option<u16>,
    priority: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    record: Option<String>,
}

#[derive(Serialize)]
struct Link<'a> {
    from: usize,
    to: usize,
    kind: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    researcher_comment: &'a str,
}

#[derive(Serialize)]
struct Relation<'a> {
    #[serde(flatten)]
    link: Link<'a>,
    priority: &'static str,
    basis: &'static str,
    sources: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prior_interpretation: Option<&'a str>,
}

#[derive(Serialize)]
struct Data<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    researcher_focus: &'a str,
    timeline: Vec<Node<'a>>,
    relations: Vec<Relation<'a>>,
    excluded_papers: Vec<&'a str>,
    excluded_relations: Vec<Link<'a>>,
}

// Compare the actual frozen selection, not an old E/S label, evidence UUID, title or page alone.
type Issued<'a> = HashMap<&'a str, (&'a Source, Cow<'a, str>)>;

fn token<'a>(issued: &Issued<'a>, matches: impl Fn(&Source, &str) -> bool) -> Option<&'a str> {
    let mut hits = issued
        .iter()
        .filter_map(|(&token, (source, body))| matches(source, body.as_ref()).then_some(token));
    let one = hits.next()?;
    hits.next().is_none().then_some(one)
}

fn records(context: &Context, key: &str, title: &str) -> Option<String> {
    if key.trim().is_empty() {
        return None;
    }
    let mut positions = context
        .papers
        .iter()
        .enumerate()
        .filter(|(_, (k, t))| k == key && t == title);
    let (i, _) = positions.next()?;
    (positions.next().is_none()).then(|| format!("P{}", i + 1))
}

impl Reviewed {
    /// Don't silently drop an explicit attachment or reintroduce it through optional history.
    pub(in crate::flow::research) fn check_selection(&self, context: &Context) -> Result<()> {
        let Some((store, scope)) = &self.editions else {
            return Ok(());
        };
        let pdfs: std::collections::HashSet<_> = context
            .items
            .iter()
            .filter_map(|item| match &item.evidence.source {
                Source::Pdf { sha, .. } => Some(*sha),
                _ => None,
            })
            .collect();
        for ((paper, mark), record) in self
            .draft
            .papers
            .iter()
            .zip(&self.draft.nodes)
            .zip(&self.records)
        {
            if *mark != Mark::Excluded {
                continue;
            }
            if context.papers.iter().any(|(key, _)| *key == record.key)
                || context
                    .items
                    .iter()
                    .any(|item| match &item.evidence.source {
                        Source::Text { file, .. } => record.reports.iter().any(|(f, _)| f == file),
                        src => record.owns(paper, src),
                    })
            {
                return Err(selection_conflict());
            }
            for sha in &pdfs {
                if store
                    .get::<(rd_core::PaperId, rd_library::Version)>(
                        rd_store::Table::PaperVersion,
                        scope,
                        &format!("{}:{sha}", paper.id),
                    )?
                    .is_some_and(|(id, v)| id == paper.id && v.sha == *sha)
                {
                    return Err(selection_conflict());
                }
            }
        }
        Ok(())
    }

    pub(in crate::flow::research) fn prompt(&self, context: &Context) -> Result<Option<Prompt>> {
        let draft = &self.draft;
        if draft.is_empty() {
            return Ok(None);
        }
        self.check_selection(context)?;
        // Only accept the issued tokens; never manufacture an S token from a vector position.
        let mut issued = Issued::with_capacity(context.items.len());
        for item in &context.items {
            if !item.token.strip_prefix('S').is_some_and(|n| {
                !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
            }) {
                return Err(stale());
            }
            let e = &item.evidence;
            let body = rd_research::disclosed_excerpt(&e.source, &e.excerpt)?;
            if issued.insert(&item.token, (&e.source, body)).is_some() {
                return Err(stale());
            }
        }
        let quotes = Quotes::new(draft);
        let mut data = Data {
            researcher_focus: draft.focus.trim(),
            timeline: Vec::with_capacity(draft.papers.len()),
            relations: Vec::with_capacity(draft.edges.len()),
            excluded_papers: Vec::new(),
            excluded_relations: Vec::new(),
        };
        let mut positions = HashMap::with_capacity(draft.papers.len());
        for i in draft.timeline() {
            let paper = &draft.papers[i];
            let record = &self.records[i];
            if context
                .papers
                .iter()
                .any(|(key, title)| key == &record.key && title != &paper.title)
            {
                return Err(stale_material());
            }
            if draft.nodes[i] == Mark::Excluded {
                data.excluded_papers.push(&paper.title);
                continue;
            }
            let year = paper
                .year
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|y| (1000..=9999).contains(y));
            data.timeline.push(Node {
                title: &paper.title,
                year,
                priority: priority(draft.nodes[i]),
                record: records(context, &record.key, &paper.title),
            });
            positions.insert(paper.id, data.timeline.len());
        }
        for (i, edge) in draft.edges.iter().enumerate() {
            // A node-level exclusion suppresses every incident relation (including its content).
            let (Some(&from), Some(&to)) = (positions.get(&edge.from), positions.get(&edge.to))
            else {
                continue;
            };
            let link = Link {
                from,
                to,
                kind: kind(edge.kind),
                researcher_comment: draft.comments[i].trim(),
            };
            let mark = draft.links[i];
            if mark == Mark::Excluded {
                data.excluded_relations.push(link);
                continue;
            }
            let mut sources = Vec::new();
            let basis = match &edge.basis {
                Basis::Reading { first, second } => {
                    let resolve = |(src, excerpt): &(Source, String)| {
                        let body = rd_research::disclosed_excerpt(src, excerpt).ok()?;
                        token(&issued, |s, text| s == src && text == body.as_ref())
                    };
                    if let (Some(a), Some(b)) = (resolve(first), resolve(second)) {
                        sources.extend([a, b]);
                        if matches!(first.0, Source::Text { .. })
                            || matches!(second.0, Source::Text { .. })
                        {
                            "paired_with_report"
                        } else {
                            "paired_excerpts"
                        }
                    } else {
                        "missing_paired_excerpts"
                    }
                }
                Basis::Passage { page, quote } => {
                    let sha = draft
                        .papers
                        .iter()
                        .find(|p| p.id == edge.to)
                        .and_then(|p| p.sha);
                    if let Some(found) = token(&issued, |src, text| {
                        text == quote
                            && matches!(src,
                        Source::Pdf { sha: s, page: n, .. } if Some(*s) == sha && n == page)
                    }) {
                        sources.push(found);
                    }
                    "passage_clue"
                }
                Basis::Reference { .. } => "reference_mention",
                Basis::Record => "record_only",
                Basis::Report => "report_link",
                Basis::Similarity => "similarity",
            };
            // The researcher explicitly applied this interpretation. Retain it on ordinary
            // follow-ups, but never inherit the evidence, or export indexed or quoted prose.
            let reason = edge.reason.trim();
            let prior_interpretation =
                (matches!(edge.basis, Basis::Reading { .. } | Basis::Record)
                    && reason.chars().count() <= 500
                    && !reason.contains(['"', '“', '”', '‘', '「', '」', '『', '』', '«', '»'])
                    && !reason
                        .split_whitespace()
                        .any(|w| w.starts_with('\'') || w.ends_with('\''))
                    && plain(reason)
                    && !quotes.contains(reason))
                .then_some(reason);
            data.relations.push(Relation {
                link,
                priority: priority(mark),
                basis,
                sources,
                prior_interpretation,
            });
        }
        // A pair suggestion is useful on ordinary turns too, but not on a metadata-only follow-up.
        let mut works = context
            .items
            .iter()
            .filter_map(|item| match &item.evidence.source {
                Source::Pdf { sha, .. } => Some((Some(*sha), None)),
                src @ Source::Text { .. } => {
                    let mut owners = draft
                        .papers
                        .iter()
                        .zip(&self.records)
                        .filter(|(p, r)| r.owns(p, src));
                    let (p, _) = owners.next()?;
                    owners
                        .next()
                        .is_none()
                        .then(|| (p.sha, p.sha.is_none().then_some(p.id)))
                }
                Source::Run { .. } => None,
            });
        let pairs = works
            .next()
            .is_some_and(|first| works.any(|work| work != first));
        Ok(Some(Prompt {
            json: serde_json::to_string(&data)?,
            pairs,
        }))
    }
}
