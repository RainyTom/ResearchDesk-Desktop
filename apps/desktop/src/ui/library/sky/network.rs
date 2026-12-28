//! Merge independent evidence for the same paper pair. Positions never survive a new catalog.
use super::*;
use crate::flow::discussions::Discussion;
use crate::flow::library::{
    bibliography::Reference,
    relations::{Index, Signal},
};
use rd_core::{DocumentId, RootId, Source};
use std::collections::hash_map::Entry;
use std::hash::Hash;

pub(super) type Turns = Arc<Vec<Arc<Discussion>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layer {
    Similar,
    Wiki,
    Reference,
    Model,
}

impl Layer {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Similar => tr!("Similarity", "相近线索"),
            Self::Wiki => tr!("Report links", "报告双链"),
            Self::Reference => tr!("Reference matches", "文献表匹配"),
            Self::Model => tr!("AI readings", "AI 解读"),
        }
    }
}

pub(super) enum Proof {
    // Index in the cached catalog projection; do not copy the labels into each scene.
    Similar(usize),
    Wiki { from: usize, note: DocumentId },
    Reference(usize),
    Reading { turn: usize, claim: insights::Claim, from: usize },
}

impl Proof {
    pub(super) fn layer(&self) -> Layer {
        match self {
            Self::Similar(_) => Layer::Similar,
            Self::Wiki { .. } => Layer::Wiki,
            Self::Reference(_) => Layer::Reference,
            Self::Reading { .. } => Layer::Model,
        }
    }
}

pub(super) struct Pair {
    pub a: usize,
    pub b: usize,
    pub reasons: Vec<Proof>,
}

impl Pair {
    pub(super) fn other(&self, i: usize) -> usize {
        if self.a == i { self.b } else { self.a }
    }
}

#[derive(Default)]
pub(super) struct Network {
    pub pairs: Vec<Pair>,
    pub near: Vec<Vec<usize>>,
    pub references: Arc<Vec<Reference>>,
    pub turns: Turns,
    pub by_turn: HashMap<rd_core::TaskId,Vec<(usize,usize)>>,
}

// Repeated references to the same work are fine. Two possible owners are not.
fn register<K: Eq + Hash>(map: &mut HashMap<K, Option<usize>>, key: K, row: usize) {
    let slot = map.entry(key).or_insert(Some(row));
    if *slot != Some(row) {
        *slot = None;
    }
}

impl Network {
    pub(super) fn new(
        book: &Catalog,
        index: &Index,
        references: Arc<Vec<Reference>>,
        turns: Turns,
        vault: RootId,
    ) -> Self {
        let mut pairs = Vec::<Pair>::new();
        let mut by_turn: HashMap<_,Vec<(usize,usize)>> = HashMap::new();
        let mut near = vec![Vec::new(); book.papers.len()];
        let mut by_pair = HashMap::with_capacity(index.connections().len());
        let mut add = |left: usize, right: usize, reason: Proof| {
            let (a, b) = (left.min(right), left.max(right));
            if a == b {
                return;
            }
            let key = match by_pair.entry((a, b)) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => {
                    let id = pairs.len();
                    near[a].push(id);
                    near[b].push(id);
                    pairs.push(Pair { a, b, reasons: Vec::new() });
                    *e.insert(id)
                }
            };
            pairs[key].reasons.push(reason);
        };
        for (i, edge) in index.connections().iter().enumerate() {
            let mut common = false;
            for signal in &edge.signals {
                if let Signal::Report { from, note } = *signal {
                    add(edge.a, edge.b, Proof::Wiki { from, note });
                } else {
                    common = true;
                }
            }
            if common {
                add(edge.a, edge.b, Proof::Similar(i));
            }
        }
        for (i, item) in references.iter().enumerate() {
            add(item.cited, item.citing, Proof::Reference(i));
        }
        if !turns.is_empty() {
            let mut versions = HashMap::new();
            let mut reports = HashMap::new();
            for (row, paper) in book.papers.iter().enumerate() {
                for sha in paper.versions.iter().map(|v| v.sha).chain(paper.meta.sha) {
                    register(&mut versions, sha, row);
                }
                for &id in &paper.reports {
                    register(&mut reports, id, row);
                }
            }
            let mut paths = HashMap::new();
            for note in &book.notes {
                if note.report
                    && note.project.is_none()
                    && note.online
                    && note.diagnostic.is_none()
                    && let Some(&Some(row)) = reports.get(&note.id)
                {
                    register(&mut paths, (&note.path, note.revision), row);
                }
            }
            let resolve = |source: &Source| -> Option<usize> {
                match source {
                    Source::Pdf { sha, .. } => {
                        let row = versions.get(sha).copied().flatten()?;
                        (book.papers[row].meta.sha == Some(*sha)).then_some(row)
                    }
                    Source::Text { file, sha, .. } if file.root == vault => {
                        paths.get(&(&file.path, *sha)).copied().flatten()
                    }
                    _ => None,
                }
            };
            for (turn, reply) in turns.iter().enumerate() {
                for claim in insights::claims(reply) {
                    if let Some(from) = resolve(&reply.anchors[claim.from].source)
                        && let Some(to) = resolve(&reply.anchors[claim.to].source)
                    {
                        if from == to {continue;}
                        let endpoints=by_turn.entry(reply.id).or_default();
                        if !endpoints.contains(&(from,to)) && !endpoints.contains(&(to,from)) {
                            endpoints.push((from,to));
                        }
                        add(from, to, Proof::Reading { turn, claim, from });
                    }
                }
            }
        }
        Self { pairs, near, references, turns, by_turn }
    }

    pub(super) fn pair(&self, a: usize, b: usize) -> Option<usize> {
        self.near[a].iter().copied().find(|&k| self.pairs[k].other(a) == b)
    }

    // Draw one edge. A report link never implies a research predecessor. A reference
    // match points from the listed work to the one whose reference list contains it.
    pub(super) fn style(&self, pair: &Pair, filters: &Filters) -> Option<(Layer, Option<usize>)> {
        let mut layer = None;
        let mut direction = None;
        let mut conflict = false;
        for reason in &pair.reasons {
            let kind = reason.layer();
            if !filters.has(kind) {
                continue;
            }
            if layer.is_none_or(|prev| (prev as u8) < kind as u8) {
                layer = Some(kind);
            }
            let from = match reason {
                Proof::Reading { from, claim, .. }
                    if matches!(claim.kind, insights::Kind::Extends | insights::Kind::Adapts) =>
                {
                    *from
                }
                Proof::Reference(i) => self.references[*i].cited,
                _ => continue,
            };
            conflict |= direction.is_some_and(|old| old != from);
            direction = Some(from);
        }
        let layer = layer?;
        // Comparisons may coexist with a bibliography hit. Never label such an arrow as an AI lineage.
        if conflict || (layer == Layer::Model && !pair.reasons.iter().any(|reason| matches!(reason,
            Proof::Reading { claim, .. } if matches!(claim.kind, insights::Kind::Extends | insights::Kind::Adapts)))) {
            direction = None;
        }
        Some((layer, direction))
    }
}
