//! Induced local trail edges from the already-built sparse Sky network.
//! This read never runs layout, mutates the graph, or opens the global page.
use super::network::Pair;
use super::*;
use crate::flow::library::bibliography::Passage;
use crate::flow::library::relations::{Index, Signal};
use std::collections::{BTreeMap, HashSet};

fn kind_of(kind: insights::Kind) -> crate::flow::trail::Kind {
    match kind {
        insights::Kind::Extends => crate::flow::trail::Kind::Extension,
        insights::Kind::Adapts => crate::flow::trail::Kind::Adaptation,
        insights::Kind::Compares => crate::flow::trail::Kind::Comparison,
        insights::Kind::Challenges => crate::flow::trail::Kind::Challenge,
        insights::Kind::Motivation => crate::flow::trail::Kind::Motivation,
        insights::Kind::Related => crate::flow::trail::Kind::Related,
    }
}

fn kind_tag(kind: crate::flow::trail::Kind) -> u8 {
    match kind {
        crate::flow::trail::Kind::Extension => 0,
        crate::flow::trail::Kind::Adaptation => 1,
        crate::flow::trail::Kind::Comparison => 2,
        crate::flow::trail::Kind::Challenge => 3,
        crate::flow::trail::Kind::Motivation => 4,
        crate::flow::trail::Kind::Related => 5,
    }
}

/// Classify an explicit method/motivation passage by its own wording. A
/// citation used only to motivate the problem (ACORN citing KD-tree or NSG)
/// is `Motivation`, never scheme inheritance; only wording that reuses or
/// changes the cited scheme earns `Extension`.
fn classify_quote(quote: &str) -> crate::flow::trail::Kind {
    use crate::flow::trail::Kind;
    let text = quote.to_lowercase();
    let has = |cues: &[&str]| cues.iter().any(|cue| text.contains(cue));
    if has(&[
        "compared with",
        "compared to",
        "comparison with",
        "outperform",
        "baseline",
        "versus",
    ]) {
        Kind::Comparison
    } else if has(&[
        "motivated by",
        "inspired by",
        "background",
        "to address",
        "limitation of",
        "limitations of",
        "suffer",
        "curse of dimensionality",
        "problem of",
    ]) {
        Kind::Motivation
    } else if has(&[
        "based on",
        "building on",
        "builds on",
        "built on",
        "extend",
        "modify",
        "modified",
        "adapt",
        "adopt",
        "follow the idea",
        "inherited from",
    ]) {
        Kind::Extension
    } else {
        Kind::Related
    }
}

fn id(book: &Catalog, row: usize) -> PaperId {
    book.papers[row].id
}

fn work_title(paper: &Paper) -> &str {
    let title = paper.meta.title.trim();
    if title.is_empty() {
        label(paper)
    } else {
        title
    }
}

/// Short bilingual kind word painted on canvas edges and chat trail strips.
pub(in crate::ui::library) fn kind_word(kind: crate::flow::trail::Kind) -> &'static str {
    use crate::flow::trail::Kind;
    match kind {
        Kind::Extension => tr!("Extension", "扩展"),
        Kind::Adaptation => tr!("Adaptation", "适配"),
        Kind::Comparison => tr!("Comparison", "对比"),
        Kind::Challenge => tr!("Challenge", "质疑"),
        Kind::Motivation => tr!("Motivation", "动机"),
        Kind::Related => tr!("Related", "关联"),
    }
}

/// Canvas and inspector borrow the same visible proof. Do not materialize
/// both source passages (or reveal a filtered-out layer) on every frame.
pub(super) struct Line<'a> {
    pub(super) label: &'static str,
    pub(super) reason: &'a str,
    pub(super) page: Option<u32>,
}

pub(super) fn line<'a>(index: &'a Index, net: &'a Network, link: &scene::Link) -> Line<'a> {
    let reasons = &net.pairs[link.pair].reasons;
    let mut text = Line {
        label: link.layer.name(),
        reason: "",
        page: None,
    };
    for proof in reasons.iter().filter(|p| p.layer() == link.layer) {
        match proof {
            Proof::Reading { claim, .. } => {
                let kind = kind_of(claim.kind);
                if link.method_change()
                    && !matches!(claim.kind, insights::Kind::Extends | insights::Kind::Adapts)
                {
                    continue;
                }
                text.label = kind_word(kind);
                text.reason = &claim.reason;
                break;
            }
            Proof::Reference(i) => {
                let hit = &net.references[*i];
                if let Some(passage) = &hit.passage {
                    text.label = tr!("Passage", "原文线索");
                    text.page = Some(passage.page);
                    text.reason = &passage.quote;
                    break;
                }
                if text.page.is_none_or(|p| hit.page < p) {
                    text.label = tr!("Citation", "引用");
                    text.reason = &hit.matched;
                    text.page = Some(hit.page);
                }
            }
            Proof::Wiki { .. } => {
                text.label = tr!("Report link", "报告链接");
                break;
            }
            Proof::Similar(i) => {
                if let Some((label, value)) =
                    index.connections()[*i]
                        .signals
                        .iter()
                        .find_map(|s| match s {
                            Signal::Report { .. } => None,
                            Signal::Tag(x) => Some((tr!("Shared tag", "共同标签"), x)),
                            Signal::Category(x) => Some((tr!("Category", "共同分类"), x)),
                            Signal::Author(x) => Some((tr!("Author", "共同作者"), x)),
                            Signal::Term(x) => Some((tr!("Title term", "题名用词"), x)),
                        })
                {
                    text.label = label;
                    text.reason = value;
                }
                break;
            }
        }
    }
    text
}

pub(super) fn visible_edges(
    book: &Catalog,
    index: &Index,
    net: &Network,
    link: &scene::Link,
    out: &mut Vec<crate::flow::trail::Edge>,
) {
    pair_edges(
        book,
        index,
        net,
        &net.pairs[link.pair],
        Some(link.layer),
        out,
    );
}

/// Strongest proof per pair wins: paired readings, then an explicit
/// method-change passage corroborated by a reference-list match, then
/// the plain reference match, then an explicit report link, then shared
/// metadata. Weaker proofs for the same pair are dropped so they cannot
/// obscure the stronger claim, and exact duplicates collapse to one edge.
fn pair_edges(
    book: &Catalog,
    index: &Index,
    net: &Network,
    pair: &Pair,
    layer: Option<Layer>,
    out: &mut Vec<crate::flow::trail::Edge>,
) {
    let visible = || {
        pair.reasons
            .iter()
            .filter(|p| layer.is_none_or(|l| p.layer() == l))
    };
    // Tier 1: saved paired-excerpt readings with their real anchors.
    let mut seen = HashSet::new();
    let mut readings = Vec::new();
    for proof in visible() {
        let Proof::Reading { turn, claim, from } = proof else {
            continue;
        };
        let Some(reply) = net.turns.get(*turn) else {
            continue;
        };
        let (Some(first), Some(second)) =
            (reply.anchors.get(claim.from), reply.anchors.get(claim.to))
        else {
            continue;
        };
        if first.excerpt.trim().is_empty() || second.excerpt.trim().is_empty() {
            continue;
        }
        let reason = claim.reason.trim();
        if reason.is_empty() || !reason.chars().any(char::is_alphabetic) {
            continue;
        }
        let to = pair.other(*from);
        let kind = kind_of(claim.kind);
        let key = (
            *from,
            to,
            kind_tag(kind),
            reason.to_owned(),
            first.source.clone(),
            first.excerpt.clone(),
            second.source.clone(),
            second.excerpt.clone(),
        );
        if !seen.insert(key) {
            continue;
        }
        readings.push(crate::flow::trail::Edge {
            from: id(book, *from),
            to: id(book, to),
            kind,
            reason: reason.to_owned(),
            basis: crate::flow::trail::Basis::Reading {
                first: (first.source.clone(), first.excerpt.clone()),
                second: (second.source.clone(), second.excerpt.clone()),
            },
        });
    }
    if !readings.is_empty() {
        out.extend(readings);
        return;
    }

    // Tier 2: reference-list match. `from` is the listed work, `to` the
    // citing paper, and the reference page is the real page in the citing
    // paper. A corroborating method-change passage in the citing work
    // replaces the plain mention with the stronger Passage clue; its
    // page is also in `to`. Neither is verified causal inheritance.
    let mut references: BTreeMap<(usize, usize), (u32, String, Option<Passage>)> = BTreeMap::new();
    for proof in visible() {
        let Proof::Reference(i) = proof else {
            continue;
        };
        let Some(hit) = net.references.get(*i) else {
            continue;
        };
        if hit.page == 0 || hit.citing == hit.cited {
            continue;
        }
        let slot = references
            .entry((hit.cited, hit.citing))
            .or_insert_with(|| (hit.page, hit.matched.clone(), hit.passage.clone()));
        if hit.page < slot.0 {
            slot.0 = hit.page;
            slot.1.clone_from(&hit.matched);
        }
        if let Some(passage) = &hit.passage {
            let stronger = match &slot.2 {
                None => true,
                Some(current) => {
                    (passage.page, passage.quote.as_str()) < (current.page, current.quote.as_str())
                }
            };
            if stronger {
                slot.2 = Some(passage.clone());
            }
        }
    }
    if !references.is_empty() {
        for ((cited, citing), (page, matched, passage)) in references {
            let citing_label = label(&book.papers[citing]);
            let cited_label = label(&book.papers[cited]);
            if let Some(passage) = &passage {
                out.push(crate::flow::trail::Edge {
                    from: id(book, cited),
                    to: id(book, citing),
                    kind: classify_quote(&passage.quote),
                    reason: trf!(
                        "Reference list of {} (p. {}) matches {}; explicit method passage on p. {}",
                        "在 {} 的文献表中（第 {} 页）匹配到 {}；原文第 {} 页有明确方法表述",
                        work_title(&book.papers[citing]),
                        page,
                        cited_label,
                        passage.page
                    ),
                    basis: crate::flow::trail::Basis::Passage {
                        page: passage.page,
                        quote: passage.quote.clone(),
                    },
                });
            } else {
                out.push(crate::flow::trail::Edge {
                    from: id(book, cited),
                    to: id(book, citing),
                    kind: crate::flow::trail::Kind::Related,
                    reason: trf!(
                        "Reference list of {} (p. {}) matches {}: {}; mention only, no relation type established",
                        "在 {} 的文献表中（第 {} 页）匹配到 {}：{}；仅为提及，关系类型未确立",
                        citing_label,
                        page,
                        cited_label,
                        matched
                    ),
                    basis: crate::flow::trail::Basis::Reference { page },
                });
            }
        }
        return;
    }

    // Tier 3: explicit link in a public report. `from` owns the linking
    // report; a report link is not a citation direction.
    let mut reports: BTreeMap<(usize, usize), rd_core::DocumentId> = BTreeMap::new();
    for proof in visible() {
        let Proof::Wiki { from, note } = proof else {
            continue;
        };
        let Some(doc) = book.note(*note) else {
            continue;
        };
        if doc.project.is_some() || !doc.online || doc.diagnostic.is_some() {
            continue;
        }
        reports.entry((*from, pair.other(*from))).or_insert(*note);
    }
    if !reports.is_empty() {
        for (from, to) in reports.keys() {
            out.push(crate::flow::trail::Edge {
                from: id(book, *from),
                to: id(book, *to),
                kind: crate::flow::trail::Kind::Related,
                reason: trf!(
                    "The public report on {} links to {}.",
                    "{} 的公开精读报告链接到 {}。",
                    label(&book.papers[*from]),
                    label(&book.papers[*to])
                ),
                basis: crate::flow::trail::Basis::Report,
            });
        }
        return;
    }

    // Tier 4: shared metadata, named signal by signal. Tag and folder
    // names are supplied values and are never translated.
    for proof in visible() {
        let Proof::Similar(i) = proof else {
            continue;
        };
        let Some(connection) = index.connections().get(*i) else {
            continue;
        };
        if (connection.a, connection.b) != (pair.a, pair.b) {
            continue;
        }
        let mut seen = HashSet::new();
        let mut texts = Vec::new();
        for signal in &connection.signals {
            let text = match signal {
                Signal::Report { .. } => continue,
                Signal::Tag(name) => trf!("Shared tag: {}", "共同标签：{}", name),
                Signal::Category(name) => {
                    trf!("Shared category: {}", "共同分类：{}", name)
                }
                Signal::Author(name) => {
                    trf!("Shared author: {}", "共同作者：{}", name)
                }
                Signal::Term(name) => {
                    trf!("Shared title term: {}", "题名共同用词：{}", name)
                }
            };
            if seen.insert(text.clone()) {
                texts.push(text);
            }
        }
        if texts.is_empty() {
            continue;
        }
        out.push(crate::flow::trail::Edge {
            from: id(book, pair.a),
            to: id(book, pair.b),
            kind: crate::flow::trail::Kind::Related,
            reason: texts.join(" · "),
            basis: crate::flow::trail::Basis::Similarity,
        });
        break;
    }
}

/// Only direct edges whose endpoints are both in `ids` and still in the
/// catalog. Sparse `near` lists keep this proportional to the induced
/// subgraph, never an all-pairs scan or a layout pass.
pub(super) fn edges(
    book: &Catalog,
    index: &Index,
    net: &Network,
    ids: &[PaperId],
) -> Vec<crate::flow::trail::Edge> {
    let mut wanted = HashSet::new();
    let mut seen_ids = HashSet::new();
    for id in ids {
        if !seen_ids.insert(*id) {
            continue;
        }
        if let Some(row) = book.papers.iter().position(|paper| paper.id == *id) {
            wanted.insert(row);
        }
    }
    if wanted.len() < 2 {
        return Vec::new();
    }
    let mut pair_ids = Vec::new();
    let mut seen_pairs = HashSet::new();
    for &row in &wanted {
        for &pair in &net.near[row] {
            if seen_pairs.insert(pair) {
                pair_ids.push(pair);
            }
        }
    }
    pair_ids.sort_unstable();
    let mut out = Vec::new();
    for pair in pair_ids {
        let pair = &net.pairs[pair];
        if wanted.contains(&pair.a) && wanted.contains(&pair.b) {
            pair_edges(book, index, net, pair, None, &mut out);
        }
    }
    out
}
