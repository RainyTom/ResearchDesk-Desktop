//! Persist an applied project direction, not the graph currently open for editing.
mod prompt;
#[cfg(test)]
pub(super) mod tests;

use super::{
    stale,
    steering::{ActiveWorkspace, active_workspace},
};
use crate::{
    desk::{Desk, ProjectInfo},
    flow::{
        focus::Filter,
        trail::{
            Basis, Paper,
            direction::{Direction, Mark},
        },
    },
};
use rd_core::{
    DeskError, DocumentId, FileRef, PaperId, ProjectId, RelPath, Result, Revision, Source, tr,
};
use rd_store::{Batch, Store, Table};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Mutex;

const ROW: &str = "research-direction-v1";
const PREVIOUS: &str = "previous-research-direction-v1";

fn stale_material() -> DeskError {
    DeskError::Conflict(tr!(
        "A direction paper or report changed, is outside this scope, or is no longer linked to this project. Relink or reselect the current materials, or clear the direction.",
        "研究方向中的文献或报告已变更、不在当前范围或未关联本课题。请重新关联或选择当前材料，也可以清空方向。"
    ).into())
}

fn current_project(
    store: &Store,
    workspace: &ActiveWorkspace,
    project: ProjectId,
) -> Result<ProjectInfo> {
    store
        .get::<ProjectInfo>(
            Table::Project,
            &workspace.id.to_string(),
            &project.to_string(),
        )?
        .filter(|p| p.id == project)
        .ok_or_else(stale)
}

fn stored(store: &Store, key: &str) -> Result<Direction> {
    Ok(store.get(Table::Session, key, ROW)?.unwrap_or_default())
}

/// Load only the active project's saved draft, even when its materials can no longer be used.
pub(crate) fn load(cx: &Desk) -> Result<Direction> {
    if !cx.has_project() {
        return Err(stale());
    }
    let key = cx.key();
    let active = active_workspace(&cx.store, &key, cx.project_id)?;
    let project = current_project(&cx.store, &active, cx.project_id)?;
    let mut direction = stored(&cx.store, &key)?;
    direction.validate()?;
    if !direction.is_empty() {
        match identities(&cx.store, &active, &project, &direction, Some(&cx.focus)) {
            Ok(_) => {}
            // Keep the identities and revision for inspection/clear; do not return source bodies
            // or text derived from them after their catalog grant or version has disappeared.
            Err(DeskError::Conflict(_)) => {
                direction.edges.clear();
                direction.links.clear();
                direction.comments.clear();
                direction.focus.clear();
            }
            Err(error) => return Err(error),
        }
    }
    Ok(direction)
}

fn visible_members(cx: &Desk, draft: &Direction) -> bool {
    draft.papers.iter().all(|paper| {
        cx.papers.iter().any(|p| {
            p.id == paper.id
                && p.sha == paper.sha
                && p.title == paper.title
                && p.projects.contains(&cx.project_id)
        })
    })
}

/// Stage the previous applied choices against the current revision. Never publish or disclose them.
pub(crate) fn previous(cx: &Desk) -> Result<Option<Direction>> {
    if !cx.has_project() {
        return Err(stale());
    }
    let key = cx.key();
    let active = active_workspace(&cx.store, &key, cx.project_id)?;
    let project = current_project(&cx.store, &active, cx.project_id)?;
    let Some(prior) = cx.store.get::<Direction>(Table::Session, &key, PREVIOUS)? else {
        return Ok(None);
    };
    prior.validate()?;
    if !prior.is_empty() {
        // A newly opened desk may still be loading its in-memory papers: the durable catalog
        // remains authoritative. When the live view exists it may already have withdrawn a grant.
        if !cx.papers.is_empty() && !visible_members(cx, &prior) {
            return Err(stale_material());
        }
        if cx.note_catalog.is_some()
            && prior.edges.iter().any(|edge| match &edge.basis {
                Basis::Reading { first, second } => [(edge.from, &first.0), (edge.to, &second.0)]
                    .into_iter()
                    .any(|(id, source)| {
                        matches!(source, Source::Text { .. })
                            && super::agent::trail_owner(cx, &Default::default(), source)
                                .is_none_or(|p| p.id != id)
                    }),
                _ => false,
            })
        {
            return Err(stale_material());
        }
        identities(&cx.store, &active, &project, &prior, Some(&cx.focus))?;
    }
    Ok(Some(prior))
}

/// Save only the version the researcher reviewed. Clearing needs no remaining material grant.
pub(crate) fn apply(cx: &Desk, draft: &mut Direction) -> Result<()> {
    // The store leases its directory to one process. Serialize the read/compare/write across
    // editors of this row; normal readers always see one committed version or the other.
    static EDIT: Mutex<()> = Mutex::new(());
    if !cx.has_project() {
        return Err(stale());
    }
    let _edit = EDIT.lock().map_err(|_| stale())?;
    let key = cx.key();
    let active = active_workspace(&cx.store, &key, cx.project_id)?;
    let project = current_project(&cx.store, &active, cx.project_id)?;
    let mut prior = stored(&cx.store, &key)?;
    let base = prior.revision;
    if draft.revision != base {
        return Err(DeskError::Conflict(
            tr!(
                "The project direction has a newer edit. Reload it and review your changes again.",
                "课题方向已有更新，请重新载入后核对本次修改。"
            )
            .into(),
        ));
    }
    draft.validate()?;
    prompt::check_text(draft)?;
    if !draft.is_empty() {
        // Intersect the UI's current view with the persisted library. A library pin or a stale
        // Desk cache does not confer project membership; no paper is attached by this write.
        if !visible_members(cx, draft) {
            return Err(stale_material());
        }
        identities(&cx.store, &active, &project, draft, Some(&cx.focus))?;
    }
    let next = base.checked_add(1).ok_or_else(stale)?;
    // Store the previous choices with the exact edit base of their successor. One atomic
    // batch prevents readers from ever pairing the wrong undo target with a newer revision.
    prior.revision = next;
    let mut batch = Batch::default();
    batch.put(Table::Session, &key, PREVIOUS, &prior)?;
    draft.revision = next;
    if let Err(error) = batch
        .put(Table::Session, &key, ROW, &*draft)
        .and_then(|()| cx.store.put_batch(batch))
    {
        draft.revision = base;
        return Err(error);
    }
    Ok(())
}

// The library recomputes Paper.projects after loading: explicit ProjectPaper rows PLUS
// online reports named for the project. The transient Paper.projects field is not persisted.
#[derive(Deserialize)]
struct Report {
    id: DocumentId,
    path: RelPath,
    revision: Revision,
    online: bool,
    report: bool,
    project: Option<String>,
    diagnostic: Option<serde::de::IgnoredAny>,
}

#[derive(Serialize)]
struct Identity {
    key: String,
    reports: Vec<(FileRef, Revision)>,
    // Remains local. A queued callback without a live UI filter still sees every mutable
    // catalog field used by Filter::paper (title, year, identity and SHA are in Direction).
    filter_fields: Revision,
}

impl Identity {
    fn owns(&self, paper: &Paper, source: &Source) -> bool {
        match source {
            Source::Pdf { sha, .. } => paper.sha == Some(*sha),
            Source::Text { file, sha, .. } => {
                self.reports.iter().any(|(f, rev)| f == file && rev == sha)
            }
            Source::Run { .. } => false,
        }
    }
}

fn identities(
    store: &Store,
    workspace: &ActiveWorkspace,
    project: &ProjectInfo,
    draft: &Direction,
    focus: Option<&Filter>,
) -> Result<Vec<Identity>> {
    let scope = format!("{}/library", workspace.id);
    let mut records = Vec::with_capacity(draft.papers.len());
    for paper in &draft.papers {
        let id = paper.id.to_string();
        let current = store
            .get::<rd_library::Paper>(Table::Paper, &scope, &id)?
            .filter(|p| {
                p.id == paper.id
                    && p.meta.title == paper.title
                    && p.meta.sha == paper.sha
                    && p.meta.year == paper.year
                    && focus.is_none_or(|f| f.paper(p))
            })
            .ok_or_else(stale_material)?;
        let expected = (project.id, paper.id);
        let explicit = store.get::<(ProjectId, PaperId)>(
            Table::ProjectPaper,
            &scope,
            &format!("{}:{id}", project.id),
        )?;
        let mut linked = explicit == Some(expected);
        let mut reports = Vec::new();
        for note_id in current.reports {
            let Some(note) = store.get::<Report>(Table::Document, &scope, &note_id.to_string())?
            else {
                continue;
            };
            if note.id != note_id || !note.online || !note.report || note.diagnostic.is_some() {
                continue;
            }
            let named = note.project.as_deref() == Some(project.name.as_str());
            linked |= named;
            if named || note.project.is_none() {
                reports.push((
                    FileRef {
                        root: workspace.vault_id,
                        path: note.path,
                    },
                    note.revision,
                ));
            }
        }
        if !linked {
            return Err(stale_material());
        }
        let mut facets = Sha256::new();
        serde_json::to_writer(
            &mut facets,
            &(
                &current.tags,
                &current.folders,
                current.status,
                &current.meta.venue,
                &current.meta.ccf_rank,
                current.meta.venue_kind,
            ),
        )?;
        records.push(Identity {
            key: current.key,
            reports,
            filter_fields: Revision(facets.finalize().into()),
        });
    }
    for edge in &draft.edges {
        if let Basis::Reading { first, second } = &edge.basis {
            for (id, source) in [(edge.from, &first.0), (edge.to, &second.0)] {
                let mut owners = draft
                    .papers
                    .iter()
                    .zip(&records)
                    .filter(|(p, r)| r.owns(p, source));
                if owners.next().is_none_or(|(p, _)| p.id != id) || owners.next().is_some() {
                    return Err(stale_material());
                }
            }
        }
    }
    Ok(records)
}

/// Local snapshot. Only `prompt`, never this type or its fingerprint, crosses the disclosure boundary.
#[derive(Default)]
pub(super) struct Reviewed {
    draft: Direction,
    records: Vec<Identity>,
    // Only a node exclusion needs historical edition lookups. Probe the exact supplied hash
    // and work; do not scan or materialize the library's unrelated versions.
    editions: Option<(Store, String)>,
}

impl Reviewed {
    pub(super) fn load(
        store: &Store,
        key: &str,
        active: &ActiveWorkspace,
        project: ProjectId,
        focus: Option<&Filter>,
    ) -> Result<Self> {
        let draft = stored(store, key)?;
        draft.validate()?;
        prompt::check_text(&draft)?;
        let records = if draft.is_empty() {
            vec![]
        } else {
            identities(
                store,
                active,
                &current_project(store, active, project)?,
                &draft,
                focus,
            )?
        };
        let editions = draft
            .nodes
            .contains(&Mark::Excluded)
            .then(|| (store.clone(), format!("{}/library", active.id)));
        Ok(Self {
            draft,
            records,
            editions,
        })
    }

    pub(super) fn bind(&self, hash: &mut sha2::Sha256) -> Result<()> {
        if self.draft.revision != 0 || !self.draft.is_empty() {
            // Include complete decisions and local token-mapping identities, including a clear's
            // monotonically increasing revision. No old permit revives after undo or clear.
            serde_json::to_writer(hash, &(&self.draft, &self.records))?;
        }
        Ok(())
    }
}
