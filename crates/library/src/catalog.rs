use crate::{
    Candidate, Field, Inventory, MatchDecision, Note, PaperMatch, ReadState,
    bibliography::allocate_key, identify,
};
use rd_core::{DeskError, DocumentId, PaperId, ProjectId, RelPath, Result, Revision};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// One immutable binary. A legacy path may disappear; never retarget it to different bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub sha: Revision,
    pub arxiv: String,
    pub legacy: Option<RelPath>,
    /// Local lookup only. Persist a basename, never a user directory or managed-object path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
}

/// One global record. Reports and project memberships are references, not copies of Markdown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paper {
    pub id: PaperId,
    pub meta: Candidate,
    pub key: String,
    pub reports: Vec<DocumentId>,
    // These relations have dedicated record families; projects also include live Markdown links.
    #[serde(skip)]
    pub versions: Vec<Version>,
    #[serde(skip)]
    pub projects: Vec<ProjectId>,
    pub status: ReadState,
    pub flagged: bool,
    pub rating: u8,
    pub tags: Vec<String>,
    pub folders: Vec<String>,
    pub note: String,
}

impl Paper {
    /// Select a specific version and remember previous versions, including their raw arXiv IDs.
    pub fn attach(&mut self, sha: Revision, arxiv: &str, legacy: Option<RelPath>) {
        if let Some(version) = self.versions.iter_mut().find(|v| v.sha == sha) {
            if version.arxiv.is_empty() {
                version.arxiv = arxiv.to_owned();
            }
            if version.legacy.is_some() {
                version.legacy = legacy;
            }
        } else {
            self.versions.push(Version {
                sha,
                arxiv: arxiv.to_owned(),
                legacy,
                original_name: None,
            });
        }
        self.meta.sha = Some(sha);
    }

    /// All historical binaries participate in exact matching.
    pub fn identity(&self) -> PaperMatch {
        PaperMatch::new(
            self.id,
            &self.meta,
            self.versions.iter().map(|v| v.sha).collect(),
        )
    }

    fn apply(&mut self, item: &Candidate, fields: &[Field], protect: bool) {
        for &field in fields {
            let value = field.get(item).trim();
            if !value.is_empty() && (!protect || field.get(&self.meta).is_empty()) {
                *field.edit(&mut self.meta) = value.to_owned();
            }
        }
        // Storage-time recognition: the persisted record carries the kind and
        // CCF rank derived from the venue actually stored above.
        self.meta.recognize_venue();
    }
}

/// Catalog loaded by a workspace-bound worker. It never owns file or database handles.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub papers: Vec<Paper>,
    pub notes: Vec<Note>,
}

/// A review decision applies to one frozen candidate only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportChoice {
    Reject,
    New,
    Use(PaperId),
}

impl Catalog {
    /// Find a note by persistent identity including offline notes.
    pub fn note(&self, id: DocumentId) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id)
    }

    /// Find a work, not a particular revision.
    pub fn paper(&self, id: PaperId) -> Option<&Paper> {
        self.papers.iter().find(|p| p.id == id)
    }

    /// Build the small identity projection used by candidate review.
    pub fn matches(&self) -> Vec<PaperMatch> {
        self.papers.iter().map(Paper::identity).collect()
    }

    /// Apply selected metadata only. A strong duplicate cannot be imported as a separate record.
    pub fn import(
        &mut self,
        item: &Candidate,
        choice: ImportChoice,
        fields: &[Field],
    ) -> Result<Option<PaperId>> {
        if choice == ImportChoice::Reject {
            return Ok(None);
        }
        let known = self.matches();
        if let MatchDecision::Reuse(id) = identify(item, &known)
            && choice != ImportChoice::Use(id)
        {
            return Err(DeskError::Conflict(
                rd_core::tr!("This paper already exists. Review and select the existing entry.", "此文献已存在，请核对并选择已有条目").into(),
            ));
        }
        let target = if let ImportChoice::Use(id) = choice {
            Some(id)
        } else {
            None
        };
        if !crate::match_paper::owns_digest(&known, target, item.sha) {
            return Err(DeskError::Conflict(
                rd_core::tr!("This PDF is linked to another paper. Check the identifiers.", "同一 PDF 已关联其他文献，请检查标识").into(),
            ));
        }
        let paper = match choice {
            ImportChoice::Reject => return Ok(None),
            ImportChoice::Use(id) => {
                let p = self
                    .papers
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or_else(|| DeskError::Missing(rd_core::tr!("The target paper changed. Select it again.", "目标文献已变化，请重新选择").into()))?;
                p.apply(item, fields, !p.reports.is_empty());
                p
            }
            ImportChoice::New => {
                let mut p = Paper::default();
                p.apply(item, fields, false);
                if p.meta.title.is_empty() {
                    return Err(DeskError::Invalid(rd_core::tr!("Enter the paper title and select its checkbox.", "请补充并勾选论文题名").into()));
                }
                p.meta.key = item.key.clone();
                p.key = allocate_key(
                    &p,
                    &self
                        .papers
                        .iter()
                        .map(|p| p.key.to_ascii_lowercase())
                        .collect(),
                );
                self.papers.push(p);
                self.papers.last_mut().unwrap()
            }
        };
        if let Some(sha) = item.sha {
            paper.attach(sha, item.version_id().as_deref().unwrap_or_default(), None);
        }
        Ok(Some(paper.id))
    }

    /// Consume newly scanned note rows. Reconnect an external rename only for a one-to-one byte match.
    /// Missing records retain their IDs, memberships and old source revisions as offline entries.
    pub fn reconcile(&mut self, inv: &mut Inventory) -> Result<()> {
        let mut previous = std::mem::take(&mut self.notes);
        let mut incoming = std::mem::take(&mut inv.notes);
        let by_path: HashMap<_, _> = previous
            .iter()
            .map(|n| (n.path.to_string().to_lowercase(), n.id))
            .collect();
        let mut by_hash: HashMap<Revision, Vec<&Note>> = HashMap::new();
        for n in &previous {
            by_hash.entry(n.revision).or_default().push(n);
        }
        let mut counts = HashMap::<Revision, usize>::new();
        let mut present = HashSet::new();
        for n in &incoming {
            *counts.entry(n.revision).or_default() += 1;
            if let Some(id) = by_path.get(&n.path.to_string().to_lowercase()) {
                present.insert(*id);
            }
        }
        for n in &mut incoming {
            if let Some(id) = by_path.get(&n.path.to_string().to_lowercase()) {
                n.id = *id;
            } else if counts[&n.revision] == 1
                && let Some(older) = by_hash.get(&n.revision)
                && let [old] = older.as_slice()
                && old.report == n.report
                && !present.contains(&old.id)
            {
                n.id = old.id;
                present.insert(old.id);
            }
        }
        let old_reports: HashMap<_, _> = previous
            .iter()
            .filter(|n| n.report)
            .map(|n| (n.id, &n.metadata))
            .collect();
        let mut owners = HashMap::new();
        for (index, p) in self.papers.iter().enumerate() {
            for id in &p.reports {
                owners.insert(*id, index);
            }
        }
        let mut known = self.matches();
        let mut used: HashSet<_> = self
            .papers
            .iter()
            .map(|p| p.key.to_ascii_lowercase())
            .collect();
        for n in incoming.iter_mut().filter(|n| n.report) {
            let item = &mut n.metadata.candidate;
            let existing = owners
                .get(&n.id)
                .copied()
                .or_else(|| match identify(item, &known) {
                    MatchDecision::Reuse(id) => self.papers.iter().position(|p| p.id == id),
                    _ => None,
                });
            let target = existing.map(|index| self.papers[index].id);
            if crate::match_paper::scan_conflict(item, &known, target) {
                let warning = rd_core::trf!(
                    "{}: The PDF hash or paper ID conflicts with an existing link. No PDF was linked or switched. Check the entry.",
                    "{}：原文摘要或文献标识与已有归属冲突，未关联或切换原文，请核对",
                    n.path
                );
                inv.issues.push(warning.clone());
                n.diagnostic = Some(warning);
                item.sha = None;
                if existing.is_some() {
                    continue;
                }
            }
            let index = if let Some(index) = existing {
                index
            } else {
                let mut p = Paper {
                    meta: item.clone(),
                    ..Default::default()
                };
                p.key = allocate_key(&p, &used);
                used.insert(p.key.to_ascii_lowercase());
                known.push(p.identity());
                self.papers.push(p);
                self.papers.len() - 1
            };
            let p = &mut self.papers[index];
            if !p.reports.contains(&n.id) {
                p.reports.push(n.id);
            }
            if n.diagnostic.is_none() {
                // A removed Markdown value must stop participating in identity matching.
                // Fields originally supplied only by another source stay untouched.
                if let Some(old) = old_reports.get(&n.id) {
                    for field in Field::ALL {
                        if field.get(item).is_empty()
                            && field.get(&old.candidate) == field.get(&p.meta)
                        {
                            field.edit(&mut p.meta).clear();
                        }
                    }
                    if old.status.is_some() && n.metadata.status.is_none() {
                        p.status = ReadState::Unread;
                    }
                }
                p.apply(item, &Field::ALL, false);
                if let Some(status) = n.metadata.status {
                    p.status = status;
                }
                p.tags.clone_from(&n.metadata.tags);
            }
            if p.meta.title.is_empty() {
                p.meta.title.clone_from(&n.title);
            }
            if let Some(sha) = item.sha {
                let selected = p.meta.sha.filter(|previous| {
                    p.versions
                        .iter()
                        .any(|v| v.sha == *previous && v.legacy.is_none())
                });
                p.attach(
                    sha,
                    item.version_id().as_deref().unwrap_or_default(),
                    n.paired.clone(),
                );
                if let Some(selected) = selected {
                    p.meta.sha = Some(selected);
                }
            }
            known[index] = p.identity();
        }
        previous.retain(|n| !present.contains(&n.id));
        for n in &mut previous {
            n.online = false;
        }
        incoming.extend(previous);
        self.notes = incoming;
        Ok(())
    }
}
