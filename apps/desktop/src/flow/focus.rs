//! Metadata predicates for an already authorized catalog, independent of search and ranking.
use rd_core::{tr, trf, PaperId};
use rd_library::{Candidate, LibraryQuery, Note, Paper, ReadState, VenueKind, NOTE_DIRS};
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

/// A section selects Markdown. A virtual folder or a linked PDF selects paper records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filter {
    pub(crate) title: String,
    pub(crate) tag: String,
    pub(crate) start: String,
    pub(crate) end: String,
    pub(crate) venue: String,
    /// Stored CCF rank facet (`A`/`B`/`C`); empty means unrestricted.
    pub(crate) ccf: String,
    /// Stored venue-kind facet; `None` means unrestricted.
    pub(crate) venue_kind: Option<VenueKind>,
    pub(crate) status: Option<ReadState>,
    pub(crate) folder: String,
    pub(crate) pdf_only: bool,
    /// Explicit paper scope handed off from the library query. `Some`, even
    /// empty or holding only stale ids, restricts membership to the set;
    /// `None` imposes no constellation restriction.
    pub(crate) constellation: Option<BTreeSet<PaperId>>,
    pub(crate) section: Option<&'static str>,
    budget: Option<usize>,
}

impl Filter {
    /// Copy only bibliographic facets, never the library's project, search terms or ordering.
    /// The Has PDF facet becomes `pdf_only` and an explicit constellation
    /// scope is preserved as-is; the retrieval mode is a ranking strategy of
    /// the library search, not a membership facet, so it is not imported.
    /// Project authorization stays with the caller and is never copied.
    pub(crate) fn from_query(q: &LibraryQuery) -> Self {
        let mut filter = Self {
            tag: q.tag.clone(),
            venue: q.venue.clone(),
            ccf: q.ccf.clone(),
            venue_kind: q.venue_kind,
            folder: q.folder.clone(),
            status: q.status,
            pdf_only: q.has_pdf,
            constellation: q.constellation.clone(),
            ..Self::default()
        };
        filter.set_year(&q.year);
        filter
    }

    /// Set both inclusive endpoints; an empty string removes both bounds.
    pub(crate) fn set_year(&mut self, year: &str) {
        self.start = year.trim().to_owned();
        self.end.clone_from(&self.start);
    }

    /// Only the offered excerpt budgets are valid. Keep equality canonical at the default.
    pub(crate) fn set_limit(&mut self, n: usize) {
        match n {
            3 | 12 => self.budget = Some(n),
            6 => self.budget = None,
            _ => {}
        }
    }

    /// Maximum number of evidence excerpts, not a cap on candidates examined.
    pub(crate) fn limit(&self) -> usize {
        self.budget.unwrap_or(6)
    }

    fn publication_fields(&self) -> bool {
        self.status.is_some()
            || !self.venue.is_empty()
            || !self.ccf.is_empty()
            || self.venue_kind.is_some()
            || !self.start.is_empty()
            || !self.end.is_empty()
    }

    /// Whether candidate membership is restricted, irrespective of the excerpt budget.
    pub(crate) fn active(&self) -> bool {
        self.publication_fields()
            || self.constellation.is_some()
            || self.pdf_only
            || !self.folder.is_empty()
            || self.section.is_some()
            || !self.tag.is_empty()
            || !self.title.trim().is_empty()
    }

    /// Whether this search differs from the default source and budget settings.
    pub(crate) fn constrained(&self) -> bool {
        self.budget.is_some() || self.active()
    }

    /// Both bounds are optional four-digit years. A backwards interval is never widened.
    pub(crate) fn valid_years(&self) -> bool {
        (self.start.is_empty() || year(&self.start))
            && (self.end.is_empty() || year(&self.end))
            && (self.end.is_empty() || self.start <= self.end)
    }

    fn publication(&self, meta: &Candidate, status: Option<ReadState>) -> bool {
        (self.status.is_none() || self.status == status)
            && (self.venue.is_empty() || self.venue.eq_ignore_ascii_case(&meta.venue))
            && (self.ccf.is_empty() || self.ccf.eq_ignore_ascii_case(&meta.ccf_rank))
            && self.venue_kind.is_none_or(|kind| kind == meta.venue_kind)
            && ((self.start.is_empty() && self.end.is_empty())
                || (year(&meta.year)
                    && self.valid_years()
                    && self.start <= meta.year
                    && (self.end.is_empty() || meta.year <= self.end)))
    }

    fn common(&self, title: &str, tags: &[String]) -> bool {
        (self.tag.is_empty() || tags.contains(&self.tag))
            && self.title.split_whitespace().all(|term| {
                title
                    .as_bytes()
                    .windows(term.len())
                    .any(|part| part.eq_ignore_ascii_case(term.as_bytes()))
            })
    }

    /// Match just the paper's own metadata; the caller intersects with scope and membership.
    pub(crate) fn paper(&self, p: &Paper) -> bool {
        self.section.is_none()
            && self
                .constellation
                .as_ref()
                .is_none_or(|set| set.contains(&p.id))
            && (!self.pdf_only || p.meta.sha.is_some())
            && (self.folder.is_empty() || p.folders.contains(&self.folder))
            && self.publication(&p.meta, Some(p.status))
            && self.common(&p.meta.title, &p.tags)
    }

    /// Only a reading report carries publication metadata, never a similarly tagged private note.
    pub(crate) fn note(&self, n: &Note) -> bool {
        // Notes carry no paper linkage here, so under an explicit
        // constellation scope none of them is eligible.
        self.constellation.is_none()
            && !self.pdf_only
            && self.folder.is_empty()
            && self.section.is_none_or(|s| s == n.section())
            && (!self.publication_fields()
                || (n.report
                    && n.section() == NOTE_DIRS[0]
                    && self.publication(&n.metadata.candidate, n.metadata.status)))
            && self.common(&n.title, &n.metadata.tags)
    }

    /// Localized description for the source preview, not model instructions.
    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        for (label, value) in [
            (tr!("Title", "标题"), self.title.trim()),
            (tr!("Tag", "标签"), self.tag.as_str()),
            (tr!("Venue", "刊会"), self.venue.as_str()),
            (tr!("Folder", "文献夹"), self.folder.as_str()),
        ] {
            if !value.is_empty() {
                parts.push(trf!("{label}: {value}", "{label}：{value}"));
            }
        }
        match (self.start.as_str(), self.end.as_str()) {
            ("", "") => {}
            (from, "") => parts.push(format!("≥ {from}")),
            ("", to) => parts.push(format!("≤ {to}")),
            (from, to) if from == to => parts.push(from.into()),
            (from, to) => parts.push(format!("{from}–{to}")),
        }
        if let Some(status) = self.status {
            parts.push(status.label().to_owned());
        }
        if self.pdf_only {
            parts.push(tr!("With PDF", "有 PDF").to_owned());
        }
        if !self.ccf.is_empty() {
            parts.push(trf!("CCF {}", "CCF {}", self.ccf));
        }
        if let Some(kind) = self.venue_kind {
            parts.push(kind.label().to_owned());
        }
        if let Some(set) = &self.constellation {
            parts.push(trf!(
                "Paper universe · {} papers",
                "论文宇宙 · {} 篇",
                set.len()
            ));
        }
        if let Some(section) = self.section {
            parts.push(section_label(section).to_owned());
        }
        parts.push(trf!("Up to {} excerpts", "最多 {} 条片段", self.limit()));
        parts.join(" · ")
    }
}

fn year(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())
}

/// Keep canonical section names independent of the presentation language.
pub(crate) fn section_label(section: &str) -> &str {
    match section {
        "论文精读" => tr!("Reading reports", "精读报告"),
        "研究概念" => tr!("Concepts", "研究概念"),
        "研究想法" => tr!("Ideas", "研究想法"),
        "实验与基准" => tr!("Experiments & benchmarks", "实验与基准"),
        "论文写作" => tr!("Manuscripts", "稿件"),
        "收件箱" => tr!("Inbox", "收件箱"),
        _ => section,
    }
}
