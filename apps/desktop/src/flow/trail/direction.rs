//! A project direction is a local, revisable reading of the graph, never a grant.
use super::{Basis, Edge, Paper, distinct, source_ok};
use rd_core::{DeskError, PaperId, Result, Source, tr};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Mark {
    #[default]
    Normal,
    Pinned,
    Excluded,
}

/// Keep the original paper and relationship order. Human annotations are
/// separate from the claims they qualify, including after a second reading.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Direction {
    pub(crate) papers: Vec<Paper>,
    pub(crate) edges: Vec<Edge>,
    pub(crate) nodes: Vec<Mark>,
    pub(crate) links: Vec<Mark>,
    pub(crate) comments: Vec<String>,
    pub(crate) focus: String,
    pub(crate) revision: u64,
}

fn invalid() -> DeskError {
    DeskError::Invalid(
        tr!(
            "Check the paper identities, evidence and annotations before applying this direction.",
            "请核对论文、证据和批注后再应用研究方向。"
        )
        .into(),
    )
}

fn limits(papers: usize, edges: usize) -> Result<()> {
    if papers > 64 || edges > 128 {
        return Err(DeskError::Invalid(
            tr!(
                "Narrow the direction to 64 papers and 128 connections before applying.",
                "请将研究方向缩小到 64 篇论文、128 条关系以内。"
            )
            .into(),
        ));
    }
    Ok(())
}

fn check_edge(works: &HashMap<PaperId, &Paper>, edge: &Edge) -> Result<()> {
    let a = works.get(&edge.from).ok_or_else(invalid)?;
    let b = works.get(&edge.to).ok_or_else(invalid)?;
    if a.id == b.id || edge.reason.trim().is_empty() {
        return Err(invalid());
    }
    let valid = match &edge.basis {
        Basis::Reading { first, second } => {
            let anchored = |paper: &Paper, (src, text): &(Source, String)| {
                !text.trim().is_empty()
                    && source_ok(src)
                    && !matches!(src, Source::Pdf { sha, .. } if Some(*sha) != paper.sha)
            };
            anchored(a, first) && anchored(b, second) && distinct(&a.id, &first.0, &b.id, &second.0)
        }
        Basis::Passage { page, quote } => *page > 0 && !quote.trim().is_empty(),
        Basis::Reference { page } => *page > 0,
        Basis::Record | Basis::Report | Basis::Similarity => true,
    };
    if valid { Ok(()) } else { Err(invalid()) }
}

impl Direction {
    #[cfg(test)]
    pub(crate) fn new(papers: &[Paper], edges: &[Edge]) -> Self {
        Self {
            papers: papers.to_vec(),
            edges: edges.to_vec(),
            nodes: vec![Mark::Normal; papers.len()],
            links: vec![Mark::Normal; edges.len()],
            comments: vec![String::new(); edges.len()],
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.papers.is_empty()
    }

    pub(crate) fn validate(&self) -> Result<()> {
        limits(self.papers.len(), self.edges.len())?;
        if self.nodes.len() != self.papers.len()
            || self.links.len() != self.edges.len()
            || self.comments.len() != self.edges.len()
            || self.focus.chars().count() > 1000
            || self.comments.iter().any(|text| text.chars().count() > 500)
        {
            return Err(invalid());
        }
        let works: HashMap<_, _> = self.papers.iter().map(|p| (p.id, p)).collect();
        if works.len() != self.papers.len() {
            return Err(invalid());
        }
        self.edges
            .iter()
            .try_for_each(|edge| check_edge(&works, edge))
    }

    /// Stage a new reading without changing any previous assertion or decision.
    /// Validate all additions first: a stale endpoint must not leave half a draft.
    pub(crate) fn merge(&mut self, papers: &[Paper], edges: &[Edge]) -> Result<usize> {
        self.validate()?;
        let mut works: HashMap<_, _> = self.papers.iter().map(|p| (p.id, p)).collect();
        let mut added = Vec::new();
        for p in papers {
            if let Some(known) = works.insert(p.id, p) {
                if known != p {
                    return Err(DeskError::Conflict(tr!(
                        "A paper changed. Review the current version before combining the trails.",
                        "论文版本或题录已变化，请核对后再合并脉络。"
                    ).into()));
                }
            } else {
                added.push(p);
            }
        }
        let mut proposals = Vec::new();
        for edge in edges {
            if self.edges.contains(edge) || proposals.contains(&edge) {
                continue;
            }
            check_edge(&works, edge)?;
            proposals.push(edge);
        }
        limits(works.len(), self.edges.len() + proposals.len())?;
        self.papers.extend(added.into_iter().cloned());
        self.nodes.resize(self.papers.len(), Mark::Normal);
        let count = proposals.len();
        for edge in proposals {
            // A rephrased hypothesis must not silently restore a dismissed branch.
            // It stays visible and can be promoted independently after review.
            let dismissed = self.edges.iter().zip(&self.links).any(|(old, &mark)| {
                mark == Mark::Excluded
                    && ((old.from, old.to) == (edge.from, edge.to)
                        || (old.from, old.to) == (edge.to, edge.from))
            });
            self.edges.push(edge.clone());
            self.links.push(if dismissed {
                Mark::Excluded
            } else {
                Mark::Normal
            });
            self.comments.push(String::new());
        }
        Ok(count)
    }

    pub(crate) fn set_node(&mut self, index: usize, mark: Mark) {
        self.nodes[index] = mark;
    }

    fn blocked(&self, index: usize) -> bool {
        let edge = &self.edges[index];
        self.papers
            .iter()
            .zip(&self.nodes)
            .any(|(p, &m)| m == Mark::Excluded && (p.id == edge.from || p.id == edge.to))
    }

    pub(crate) fn set_edge(&mut self, index: usize, mark: Mark) {
        if mark != Mark::Pinned || !self.blocked(index) {
            self.links[index] = mark;
        }
    }

    /// Excluding a node temporarily masks its incident links. Restoring the
    /// node brings back the earlier decision on each link, including a pin.
    pub(crate) fn edge_mark(&self, index: usize) -> Mark {
        if self.blocked(index) {
            Mark::Excluded
        } else {
            self.links[index]
        }
    }

    /// Chronology is a separate projection; attachment indices never move.
    pub(crate) fn timeline(&self) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.papers.len()).collect();
        indices.sort_by_key(|&i| {
            self.papers[i]
                .year
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|year| (1000..=9999).contains(year))
                .unwrap_or(u16::MAX)
        });
        indices
    }
}
