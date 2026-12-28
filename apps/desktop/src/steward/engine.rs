//! Background resolution, confirmation recheck and approved execution.
//!
//! `prepare` runs on a blocking worker: it scans the vault read-only, applies
//! the stewardship visibility rules, and freezes a `Review` for writes.
//! `recheck` proves the frozen preview is still exact. `apply_approved` is
//! the only place a permit is consumed.

use super::Action;
use super::model::*;
use rd_core::{
    DeskError, FileRef, ProjectId, RelPath, Result, Revision, RootId, WorkspaceId,
};
use rd_library::{Inventory, Note};
use rd_platform::{Permit, Roots};
use rd_store::{Store, Table};
use std::path::PathBuf;

/// Owned inputs frozen on the UI thread before a worker starts.
pub(crate) struct ResolveInput {
    pub store: Store,
    pub roots: Roots,
    pub vault: Option<PathBuf>,
    pub vault_id: RootId,
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub project_name: Option<String>,
    pub papers: Vec<PaperMeta>,
}

#[derive(Clone)]
pub(crate) struct PaperMeta {
    pub title: String,
    pub key: String,
}

fn records_scope(workspace_id: WorkspaceId) -> String {
    format!("steward-notes/{workspace_id}")
}

pub(crate) fn load_records(store: &Store, workspace_id: WorkspaceId) -> Result<Vec<NoteRecord>> {
    store.list(Table::Session, &records_scope(workspace_id))
}

pub(crate) fn save_record(
    store: &Store,
    workspace_id: WorkspaceId,
    record: &NoteRecord,
) -> Result<()> {
    store.put(
        Table::Session,
        &records_scope(workspace_id),
        &NoteRecord::key(&record.file),
        record,
    )
}

/// Borrowed scan row: candidates never clone note bodies out of the inventory.
struct Candidate<'a> {
    note: &'a Note,
    text: &'a str,
    access: AccessKind,
    links: Vec<String>,
}

fn classify(
    note: &Note,
    text: &str,
    records: &[NoteRecord],
    project_name: Option<&str>,
) -> Option<(AccessKind, Vec<String>)> {
    let links = rd_research::project_links(text).ok()?;
    // A library-path file that gained a project field is a project note, not
    // a public library note, whatever marker or stale record it carries.
    let recorded_library = records.iter().any(|record| {
        same_rel_path(&record.file.path, &note.path)
            && matches!(record.owner, RecordOwner::Library)
            && matches!(record.state, RecordState::Active { .. })
    });
    if is_library_path(&note.path)
        && links.is_empty()
        && recorded_library
        && rd_scope(text).as_deref() == Some("library")
    {
        return Some((AccessKind::Library, links));
    }
    if note.report {
        if links.is_empty() {
            return Some((AccessKind::Report, links));
        }
        return project_name
            .is_some_and(|name| links.iter().any(|link| link == name))
            .then_some(AccessKind::Report)
            .map(|access| (access, links));
    }
    project_name
        .is_some_and(|name| links.iter().any(|link| link == name))
        .then_some(AccessKind::Project)
        .map(|access| (access, links))
}

/// Whether a present file's YAML still proves the record's owner. Adoption
/// after an interrupted move requires this in addition to the SHA match.
/// A shared paper report proves library ownership by its report membership
/// and empty project links — it carries no `rd_scope` marker and must never
/// be reclassified as a library note.
fn yaml_owner_ok(input: &ResolveInput, owner: RecordOwner, is_report: bool, text: &str) -> bool {
    let Ok(links) = rd_research::project_links(text) else {
        return false;
    };
    match owner {
        RecordOwner::Library => {
            links.is_empty() && (is_report || rd_scope(text).as_deref() == Some("library"))
        }
        RecordOwner::Project(id) => {
            input.project_id == id
                && input
                    .project_name
                    .as_ref()
                    .is_some_and(|name| links.iter().any(|link| link == name))
        }
    }
}

/// Whether the scoped archive for this item is definitively gone. Only a
/// real `DeskError::Missing` retires the handle: tamper, conflict or other
/// I/O errors keep every pending row exactly as it is.
fn archive_absent(
    input: &ResolveInput,
    record: &NoteRecord,
    item: rd_core::TaskId,
    revision: Revision,
) -> bool {
    matches!(
        input
            .roots
            .trashed_note(input.workspace_id, &record.file, item, revision),
        Err(DeskError::Missing(_))
    )
}

fn reconcile(
    store: &Store,
    input: &ResolveInput,
    records: &mut Vec<NoteRecord>,
    inventory: &Inventory,
) {
    let mut removals: Vec<String> = Vec::new();
    for record in records.iter_mut() {
        let present = inventory
            .notes
            .iter()
            .find(|note| note.online && same_rel_path(&note.path, &record.file.path));
        let present_text = present.and_then(|note| inventory.text.get(&note.path));
        // Adopt a restored/created file only when its bytes match the recorded
        // SHA-256, its YAML still proves the record owner, and (for restores)
        // the archive copy is gone. Anything else is kept, never adopted.
        let adoptable = |expected: Revision| {
            matches!((present, present_text), (Some(note), Some(text))
                if note.revision == expected
                    && yaml_owner_ok(input, record.owner, note.report, text))
        };
        let mut changed = false;
        match &record.state {
            RecordState::Active { revision } => {
                if let Some(note) = present
                    && note.revision != *revision
                {
                    record.state = RecordState::Active {
                        revision: note.revision,
                    };
                    changed = true;
                }
            }
            RecordState::PendingCreate { revision } => {
                let expected = *revision;
                if adoptable(expected) {
                    record.state = RecordState::Active { revision: expected };
                    changed = true;
                } else if present.is_none() {
                    // The create never landed; drop the reservation so the
                    // destination is free again. A present file with other
                    // bytes is foreign and is never adopted.
                    removals.push(NoteRecord::key(&record.file));
                }
            }
            RecordState::PendingTrash { item, revision } => {
                let already = *item;
                let expected = *revision;
                // The archive identity wins: if the move landed and a new file
                // later appeared at the path, the row stays Trashed (and
                // restorable) instead of silently adopting the new file.
                match input
                    .roots
                    .trashed_note(input.workspace_id, &record.file, already, expected)
                {
                    Ok(doc) if doc.revision == Some(expected) => {
                        record.state = RecordState::Trashed {
                            item: already,
                            revision: expected,
                        };
                        changed = true;
                    }
                    Err(DeskError::Missing(_)) => {
                        // Archive definitively gone: the move never landed,
                        // a present file is the original.
                        if let Some(note) = present {
                            record.state = RecordState::Active {
                                revision: note.revision,
                            };
                            changed = true;
                        }
                    }
                    // Readable-but-wrong (tampered) or unreadable (conflict
                    // or I/O) archive: keep PendingTrash even when a file is
                    // present at the destination. Only Missing retires it.
                    _ => {}
                }
            }
            RecordState::Trashed { item, revision } => {
                let (already, expected) = (*item, *revision);
                if adoptable(expected) && archive_absent(input, record, already, expected) {
                    // The physical restore landed but its receipt write was
                    // interrupted; the bytes and owner check out, adopt Active.
                    record.state = RecordState::Active { revision: expected };
                    changed = true;
                }
            }
            RecordState::PendingRestore { item, revision } => {
                let (already, expected) = (*item, *revision);
                if adoptable(expected) && archive_absent(input, record, already, expected) {
                    record.state = RecordState::Active { revision: expected };
                    changed = true;
                }
                // Otherwise keep the pending row: restore_review can retry it
                // by identity, and a foreign file at the path is never adopted.
            }
        }
        if changed {
            let _ = save_record(store, input.workspace_id, record);
        }
    }
    if !removals.is_empty() {
        for key in &removals {
            let _ = store.remove(Table::Session, &records_scope(input.workspace_id), key);
        }
        records.retain(|record| {
            !removals
                .iter()
                .any(|key| key == &NoteRecord::key(&record.file))
        });
    }
}

/// Exact title or stem only. Raw paths are never accepted as titles: a
/// separator in the key can only be a path, so it matches nothing.
fn title_matches(note: &Note, key: &str) -> bool {
    if key.contains('/') {
        return false;
    }
    let stem = note
        .path
        .as_path()
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    key == match_key(&stem) || key == match_key(&note.title)
}

fn unique_candidate<'a>(
    candidates: &'a [Candidate<'a>],
    title: &str,
) -> Result<Option<&'a Candidate<'a>>> {
    let key = match_key(title);
    let mut found: Vec<&'a Candidate<'a>> = candidates
        .iter()
        .filter(|candidate| title_matches(&candidate.note, &key))
        .collect();
    match found.len() {
        0 => Ok(None),
        1 => Ok(Some(found.remove(0))),
        _ => {
            let paths = found
                .iter()
                .map(|candidate| candidate.note.path.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Err(conflict(rd_core::trf!(
                "Several notes match that title: {}. Open the exact note in Library and try again.",
                "有多篇笔记与该标题相符：{}。请在文献库打开确切笔记后重试。",
                paths
            )))
        }
    }
}

/// Masked outcome for anything outside the current scope: never confirm that
/// a note exists elsewhere. Global paper metadata remains distinguishable.
fn outside_message(title: &str, papers: &[PaperMeta]) -> String {
    let key = match_key(title);
    if papers
        .iter()
        .any(|paper| match_key(&paper.title) == key || match_key(&paper.key) == key)
    {
        return rd_core::tr!(
            "That is paper metadata only. No accessible note body is attached to it in the current scope.",
            "该条目只有文献元数据；当前范围内没有可打开的笔记正文"
        )
        .into();
    }
    rd_core::tr!(
        "No note with that title is available in the current scope.",
        "当前范围内没有该标题的笔记"
    )
    .into()
}

fn read_fresh(input: &ResolveInput, path: &RelPath) -> Result<rd_core::Document> {
    input.roots.read_text(&FileRef {
        root: input.vault_id,
        path: path.clone(),
    })
}

/// Re-read a classified candidate and prove the bytes are still the classified
/// ones: same SHA-256 revision and same YAML ownership. A swapped file is a
/// conflict, never silently displayed or edited.
fn verified_fresh(
    input: &ResolveInput,
    candidate: &Candidate<'_>,
    records: &[NoteRecord],
) -> Result<rd_core::Document> {
    let doc = read_fresh(input, &candidate.note.path)?;
    let changed = || {
        conflict(rd_core::tr!(
            "The note changed since it was indexed. Review it again before editing.",
            "笔记自索引后已变化，请重新核对后再编辑"
        ))
    };
    if doc.revision != Some(candidate.note.revision) {
        return Err(changed());
    }
    let classified = classify(
        candidate.note,
        &doc.text,
        records,
        input.project_name.as_deref(),
    );
    if classified != Some((candidate.access, candidate.links.clone())) {
        return Err(changed());
    }
    Ok(doc)
}

fn snippet(text: &str, needle_lower: &str) -> String {
    for line in text.lines() {
        if line.to_lowercase().contains(needle_lower) {
            let trimmed = line.trim();
            let mut snippet: String = trimmed.chars().take(180).collect();
            if trimmed.chars().count() > 180 {
                snippet.push('…');
            }
            return snippet;
        }
    }
    String::new()
}

/// Resolve one steward request against a fresh read-only scan.
pub(crate) fn prepare(input: &ResolveInput, action: &Action) -> Result<Resolution> {
    let mut records = load_records(&input.store, input.workspace_id)?;
    let Some(vault) = &input.vault else {
        return match action {
            Action::Find { query } => find_papers(input, query),
            _ => Err(DeskError::Unavailable(
                rd_core::tr!(
                    "Open a data folder or knowledge library first, then try again.",
                    "请先打开数据文件夹或知识库，再重试"
                )
                .into(),
            )),
        };
    };
    let inventory = rd_library::scan_registered(vault, &input.roots, input.vault_id)?;
    reconcile(&input.store, input, &mut records, &inventory);
    let project_name = input.project_name.as_deref();
    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    for note in &inventory.notes {
        if !note.online {
            continue;
        }
        let Some(text) = inventory.text.get(&note.path) else {
            continue;
        };
        if let Some((access, links)) = classify(note, text, &records, project_name) {
            candidates.push(Candidate {
                note,
                text,
                access,
                links,
            });
        }
    }
    match action {
        Action::Find { query } => find_notes(input, &candidates, query),
        Action::ListTrash => Ok(Resolution::ListTrash(trash_entries(input, &records))),
        Action::Read { title } => {
            let Some(candidate) = unique_candidate(&candidates, title)? else {
                return Ok(Resolution::Message(outside_message(title, &input.papers)));
            };
            // Display exactly the classified scan bytes; no second read can
            // swap different content under this title.
            Ok(Resolution::Read {
                title: candidate.note.title.clone(),
                path: candidate.note.path.clone(),
                access: candidate.access,
                text: candidate.text.to_owned(),
            })
        }
        Action::Create { title, body } => create_review(input, &inventory, &records, title, body),
        Action::Edit {
            title,
            find,
            replace,
        } => {
            let Some(candidate) = unique_candidate(&candidates, title)? else {
                return Ok(Resolution::Message(outside_message(title, &input.papers)));
            };
            let doc = verified_fresh(input, candidate, &records)?;
            let revision = doc.revision;
            let (change, after_text) = literal_edit(&doc, find, replace)?;
            Ok(Resolution::Review(Box::new(Review {
                kind: ReviewKind::Edit,
                file: doc.file.clone(),
                title: candidate.note.title.clone(),
                access: candidate.access,
                workspace_id: input.workspace_id,
                project_id: input.project_id,
                change: Some(change),
                before_text: doc.text,
                after_text,
                expected_revision: revision,
                item: None,
                find: Some(find.clone()),
                replace: Some(replace.clone()),
                record_owner: None,
                expected_links: candidate.links.clone(),
            })))
        }
        Action::Trash { title } => {
            let Some(candidate) = unique_candidate(&candidates, title)? else {
                return Ok(Resolution::Message(outside_message(title, &input.papers)));
            };
            // Trashing is a reversible move, never a deletion. Shared and
            // solely-owned reports may move; a note linked to several
            // projects stays put so no other project loses its material.
            let owner = match candidate.access {
                AccessKind::Library => RecordOwner::Library,
                _ if candidate.links.is_empty() => RecordOwner::Library,
                _ if candidate.links.len() == 1 => RecordOwner::Project(input.project_id),
                _ => {
                    return Ok(Resolution::Message(rd_core::tr!(
                        "This note is linked to several projects. It cannot be moved to trash from here.",
                        "该笔记关联多个课题，不能在此移入回收站"
                    )
                    .into()));
                }
            };
            Ok(Resolution::Review(Box::new(Review {
                kind: ReviewKind::Trash,
                file: FileRef {
                    root: input.vault_id,
                    path: candidate.note.path.clone(),
                },
                title: candidate.note.title.clone(),
                access: candidate.access,
                workspace_id: input.workspace_id,
                project_id: input.project_id,
                change: None,
                // Bounded preview of the actual note being moved (the view
                // truncates); the approval is over this exact content.
                before_text: candidate.text.to_owned(),
                after_text: String::new(),
                expected_revision: Some(candidate.note.revision),
                item: Some(rd_core::TaskId::new()),
                find: None,
                replace: None,
                record_owner: Some(owner),
                expected_links: candidate.links.clone(),
            })))
        }
        Action::Restore { title } => restore_review(input, &records, &inventory, title),
    }
}

fn find_papers(input: &ResolveInput, query: &str) -> Result<Resolution> {
    let query = validated_query(query)?;
    let needle = query.to_lowercase();
    let mut hits: Vec<FindHit> = input
        .papers
        .iter()
        .filter(|paper| {
            paper.title.to_lowercase().contains(&needle)
                || paper.key.to_lowercase().contains(&needle)
        })
        .map(|paper| FindHit {
            title: paper.title.clone(),
            path: None,
            access: None,
            paper: true,
            snippet: paper.key.clone(),
        })
        .collect();
    hits.truncate(20);
    Ok(Resolution::Find(hits))
}

fn validated_query(query: &str) -> Result<String> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 200 {
        return Err(invalid(rd_core::tr!(
            "Enter a short search phrase.",
            "请输入简短的搜索词"
        )));
    }
    Ok(query.to_owned())
}

fn find_notes(input: &ResolveInput, candidates: &[Candidate], query: &str) -> Result<Resolution> {
    let query = validated_query(query)?;
    let needle = query.to_lowercase();
    let mut scored: Vec<(u8, FindHit)> = Vec::new();
    for candidate in candidates {
        let stem = candidate
            .note
            .path
            .as_path()
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title_lower = candidate.note.title.to_lowercase();
        let stem_lower = stem.to_lowercase();
        let path_lower = candidate.note.path.to_string().to_lowercase();
        let rank = if title_lower == needle || stem_lower == needle {
            Some(0)
        } else if title_lower.contains(&needle) || stem_lower.contains(&needle) {
            Some(1)
        } else if path_lower.contains(&needle) {
            Some(2)
        } else if candidate.text.to_lowercase().contains(&needle) {
            Some(3)
        } else {
            None
        };
        if let Some(rank) = rank {
            scored.push((
                rank,
                FindHit {
                    title: candidate.note.title.clone(),
                    path: Some(candidate.note.path.clone()),
                    access: Some(candidate.access),
                    paper: false,
                    snippet: snippet(&candidate.text, &needle),
                },
            ));
        }
    }
    for paper in &input.papers {
        if paper.title.to_lowercase().contains(&needle)
            || paper.key.to_lowercase().contains(&needle)
        {
            scored.push((
                1,
                FindHit {
                    title: paper.title.clone(),
                    path: None,
                    access: None,
                    paper: true,
                    snippet: paper.key.clone(),
                },
            ));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.title.cmp(&b.1.title)));
    scored.truncate(20);
    Ok(Resolution::Find(
        scored.into_iter().map(|(_, hit)| hit).collect(),
    ))
}

fn create_review(
    input: &ResolveInput,
    inventory: &Inventory,
    records: &[NoteRecord],
    title: &str,
    body: &str,
) -> Result<Resolution> {
    let stem = note_stem(title)?;
    let (access, path, project_name) = match &input.project_name {
        Some(project) => (
            AccessKind::Project,
            rd_library::new_note_path("研究概念", &stem)?,
            Some(project.clone()),
        ),
        None => (AccessKind::Library, library_note_path(&stem)?, None),
    };
    let target_lower = path
        .as_path()
        .to_string_lossy()
        .to_lowercase()
        .replace('\\', "/");
    let exists = inventory.notes.iter().any(|note| {
        note.path
            .as_path()
            .to_string_lossy()
            .to_lowercase()
            .replace('\\', "/")
            == target_lower
    }) || read_fresh(input, &path).is_ok()
        // A trashed note still owns its destination until restored; never
        // recreate over a live archive handle.
        || records.iter().any(|record| {
            same_rel_path(&record.file.path, &path) && record.state.reserves_destination()
        });
    if exists {
        return Ok(Resolution::Message(rd_core::tr!(
            "A note with this title already exists. Choose another title; nothing was overwritten.",
            "该标题的笔记已存在，请另选标题；未覆盖任何文件"
        )
        .into()));
    }
    let record_owner = match access {
        AccessKind::Library => RecordOwner::Library,
        _ => RecordOwner::Project(input.project_id),
    };
    let expected_links = match &project_name {
        Some(name) => vec![name.clone()],
        None => Vec::new(),
    };
    let text = new_note_text(access, &stem, project_name.as_deref(), body)?;
    let file = FileRef {
        root: input.vault_id,
        path,
    };
    Ok(Resolution::Review(Box::new(Review {
        kind: ReviewKind::Create,
        title: stem,
        access,
        workspace_id: input.workspace_id,
        project_id: input.project_id,
        change: Some(rd_core::Change {
            file: file.clone(),
            before: None,
            after: text.clone(),
        }),
        file,
        before_text: String::new(),
        after_text: text,
        expected_revision: None,
        item: None,
        find: None,
        replace: None,
        record_owner: Some(record_owner),
        expected_links,
    })))
}

fn trash_entries(input: &ResolveInput, records: &[NoteRecord]) -> Vec<TrashEntry> {
    let mut entries = Vec::new();
    for record in records {
        if !record.owner.visible_in(input.project_id) {
            continue;
        }
        // Pending moves stay listed under their archive identity so an
        // interrupted restore remains actionable instead of disappearing.
        let Some(item) = record.item() else {
            continue;
        };
        let revision = record.revision();
        let available = input
            .roots
            .trashed_note(input.workspace_id, &record.file, item, revision)
            .is_ok_and(|doc| doc.revision == Some(revision));
        let title = record
            .file
            .path
            .as_path()
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| record.title.clone());
        entries.push(TrashEntry {
            title: if record.title.is_empty() {
                title
            } else {
                record.title.clone()
            },
            path: record.file.path.clone(),
            revision,
            available,
            item,
        });
    }
    entries.sort_by(|a, b| {
        a.title
            .cmp(&b.title)
            .then_with(|| a.path.to_string().cmp(&b.path.to_string()))
    });
    entries
}

fn restore_review(
    input: &ResolveInput,
    records: &[NoteRecord],
    inventory: &Inventory,
    title: &str,
) -> Result<Resolution> {
    let key = match_key(title);
    let mut matches: Vec<&NoteRecord> = records
        .iter()
        .filter(|record| {
            !key.contains('/')
                && record.owner.visible_in(input.project_id)
                && matches!(
                    record.state,
                    RecordState::Trashed { .. } | RecordState::PendingRestore { .. }
                )
                && (match_key(&record.title) == key
                    || record
                        .file
                        .path
                        .as_path()
                        .file_stem()
                        .is_some_and(|stem| match_key(&stem.to_string_lossy()) == key))
        })
        .collect();
    let record = match matches.len() {
        0 => {
            return Ok(Resolution::Message(
                rd_core::tr!(
                    "No trashed note with that title is available to restore.",
                    "回收站中没有该标题可恢复的笔记"
                )
                .into(),
            ));
        }
        1 => matches.remove(0),
        _ => {
            // Not a dead end: the Trash list restores the exact entry by its
            // internal archive identity.
            return Ok(Resolution::Message(rd_core::tr!(
                "Several trashed notes share that title. Open Trash and restore the exact entry.",
                "回收站中有多篇该标题笔记，请打开回收站恢复确切条目"
            )
            .into()));
        }
    };
    restore_from_record(input, record, inventory)
}

/// Restore one exact archive entry by internal identity (the Trash list
/// action). The identity comes from the steward catalog, never from a
/// model- or user-supplied path, and the full preview/recheck protection
/// applies exactly as for a title-based restore.
pub(crate) fn prepare_restore_item(
    input: &ResolveInput,
    item: rd_core::TaskId,
) -> Result<Resolution> {
    let mut records = load_records(&input.store, input.workspace_id)?;
    let Some(vault) = &input.vault else {
        return Err(DeskError::Unavailable(
            rd_core::tr!(
                "Open a data folder or knowledge library first, then try again.",
                "请先打开数据文件夹或知识库，再重试"
            )
            .into(),
        ));
    };
    let inventory = rd_library::scan_registered(vault, &input.roots, input.vault_id)?;
    reconcile(&input.store, input, &mut records, &inventory);
    let Some(record) = records
        .iter()
        .find(|record| record.item() == Some(item) && record.owner.visible_in(input.project_id))
    else {
        return Ok(Resolution::Message(
            rd_core::tr!(
                "No trashed note with that entry is available to restore.",
                "回收站中没有该条目可恢复的笔记"
            )
            .into(),
        ));
    };
    restore_from_record(input, record, &inventory)
}

fn restore_from_record(
    input: &ResolveInput,
    record: &NoteRecord,
    inventory: &Inventory,
) -> Result<Resolution> {
    let item = record.item().ok_or_else(|| invalid("Missing trash item"))?;
    let revision = record.revision();
    let access = match record.owner {
        RecordOwner::Library => AccessKind::Library,
        RecordOwner::Project(_) => AccessKind::Project,
    };
    let doc = input
        .roots
        .trashed_note(input.workspace_id, &record.file, item, revision)
        .map_err(|_| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "The trashed copy is unavailable. The original path was not overwritten.",
                    "回收站副本不可用；未覆盖原路径"
                )
                .into(),
            )
        })?;
    if doc.revision != Some(revision) {
        return Err(conflict(rd_core::tr!(
            "The trashed copy changed. Review it again before restoring.",
            "回收站副本已变化，请重新核对后再恢复"
        )));
    }
    let expected_links = rd_research::project_links(&doc.text).map_err(|_| {
        DeskError::Unavailable(
            rd_core::tr!(
                "The trashed copy is unavailable. The original path was not overwritten.",
                "回收站副本不可用；未覆盖原路径"
            )
            .into(),
        )
    })?;
    let occupied = inventory
        .notes
        .iter()
        .any(|note| same_rel_path(&note.path, &record.file.path))
        || read_fresh(input, &record.file.path).is_ok();
    if occupied {
        return Ok(Resolution::Message(rd_core::tr!(
            "A file now exists at the original path. Restore was not attempted; nothing was overwritten.",
            "原路径已有文件，未尝试恢复；未覆盖任何文件"
        )
        .into()));
    }
    Ok(Resolution::Review(Box::new(Review {
        kind: ReviewKind::Restore,
        file: record.file.clone(),
        title: record.title.clone(),
        access,
        workspace_id: input.workspace_id,
        project_id: input.project_id,
        change: None,
        before_text: doc.text,
        after_text: String::new(),
        expected_revision: Some(revision),
        item: Some(item),
        find: None,
        replace: None,
        record_owner: Some(record.owner),
        expected_links,
    })))
}

fn review_owner(review: &Review) -> RecordOwner {
    review.record_owner.unwrap_or(match review.access {
        AccessKind::Project => RecordOwner::Project(review.project_id),
        AccessKind::Library | AccessKind::Report => RecordOwner::Library,
    })
}

fn owner_gate(review: &Review) -> Result<()> {
    match review.record_owner {
        Some(RecordOwner::Project(owner)) if owner != review.project_id || owner.0.is_nil() => {
            Err(DeskError::Denied(
                rd_core::tr!(
                    "This operation is outside the current scope. Nothing was changed.",
                    "本次操作不在当前范围内，未作修改"
                )
                .into(),
            ))
        }
        _ => Ok(()),
    }
}

/// Re-prove a frozen preview against current disk bytes. Runs off the paint
/// loop; the caller must not consume the permit when this fails.
pub(crate) fn recheck(roots: &Roots, workspace_id: WorkspaceId, review: &Review) -> Result<()> {
    owner_gate(review)?;
    let changed = || {
        conflict(rd_core::tr!(
            "The note changed since the preview. Review the new text before approving.",
            "预览生成后笔记已变化，请重新核对新内容后再批准"
        ))
    };
    match review.kind {
        ReviewKind::Create => {
            if roots.read_text(&review.file).is_ok() {
                return Err(conflict(rd_core::tr!(
                    "A file now exists at the target. Nothing was overwritten; choose another title.",
                    "目标位置已有文件；未覆盖任何内容，请另选标题"
                )));
            }
            Ok(())
        }
        ReviewKind::Edit => {
            let doc = roots.read_text(&review.file)?;
            if doc.revision != review.expected_revision {
                return Err(changed());
            }
            let (change, _) = literal_edit(
                &doc,
                review.find.as_deref().unwrap_or_default(),
                review.replace.as_deref().unwrap_or_default(),
            )?;
            if review.change.as_ref() != Some(&change) {
                return Err(changed());
            }
            Ok(())
        }
        ReviewKind::Trash => {
            let doc = roots.read_text(&review.file)?;
            if doc.revision != review.expected_revision {
                return Err(changed());
            }
            let links = rd_research::project_links(&doc.text).map_err(|_| changed())?;
            if links != review.expected_links {
                return Err(changed());
            }
            Ok(())
        }
        ReviewKind::Restore => {
            let item = review.item.ok_or_else(|| invalid("Missing trash item"))?;
            let revision = review
                .expected_revision
                .ok_or_else(|| invalid("Missing trashed revision"))?;
            let doc = roots.trashed_note(workspace_id, &review.file, item, revision)?;
            if doc.revision != Some(revision) {
                return Err(changed());
            }
            let links = rd_research::project_links(&doc.text).map_err(|_| changed())?;
            if links != review.expected_links {
                return Err(changed());
            }
            if roots.read_text(&review.file).is_ok() {
                return Err(conflict(rd_core::tr!(
                    "A file now exists at the original path. Restore was not attempted.",
                    "原路径已有文件，未尝试恢复"
                )));
            }
            Ok(())
        }
    }
}

/// Consume one approved permit. This is the only execution path for writes.
pub(crate) fn apply_approved(
    roots: &Roots,
    workspace_id: WorkspaceId,
    review: &Review,
    permit: Permit,
) -> Result<ExecOutcome> {
    let _ = workspace_id;
    match review.kind {
        ReviewKind::Create | ReviewKind::Edit => Ok(ExecOutcome::Saved(roots.save(permit)?)),
        ReviewKind::Trash => {
            let item = review.item.ok_or_else(|| invalid("Missing trash item"))?;
            let revision = review
                .expected_revision
                .ok_or_else(|| invalid("Missing source revision"))?;
            roots.transfer_note(permit)?;
            Ok(ExecOutcome::Trashed { item, revision })
        }
        ReviewKind::Restore => {
            roots.transfer_note(permit)?;
            let doc = roots.read_text(&review.file)?;
            Ok(ExecOutcome::Restored(doc))
        }
    }
}

/// Persist the pending-trash receipt. Call before the move executes.
pub(crate) fn persist_pending_trash(
    store: &Store,
    workspace_id: WorkspaceId,
    review: &Review,
) -> Result<()> {
    let item = review.item.ok_or_else(|| invalid("Missing trash item"))?;
    let revision = review
        .expected_revision
        .ok_or_else(|| invalid("Missing source revision"))?;
    // Never overwrite a live archive handle with a new pending move.
    let existing = load_records(store, workspace_id)?
        .into_iter()
        .find(|record| record.matches_file(&review.file));
    if let Some(record) = &existing
        && record.state.reserves_destination()
        && record.item() != Some(item)
    {
        return Err(conflict(rd_core::tr!(
            "A trashed copy still uses this path. Restore it before moving this note.",
            "该路径仍有回收站副本，请先恢复再移入回收站"
        )));
    }
    save_record(
        store,
        workspace_id,
        &NoteRecord {
            file: review.file.clone(),
            title: review.title.clone(),
            owner: review_owner(review),
            state: RecordState::PendingTrash { item, revision },
        },
    )
}

/// Persist the pending-restore receipt. Call before the restore move
/// executes; the row transitions Trashed -> PendingRestore under the same
/// archive identity, never to a different item.
pub(crate) fn persist_pending_restore(
    store: &Store,
    workspace_id: WorkspaceId,
    review: &Review,
) -> Result<()> {
    let item = review.item.ok_or_else(|| invalid("Missing trash item"))?;
    let revision = review
        .expected_revision
        .ok_or_else(|| invalid("Missing trashed revision"))?;
    let mut records = load_records(store, workspace_id)?;
    if let Some(record) = records
        .iter_mut()
        .find(|record| record.matches_file(&review.file))
    {
        if record.item() != Some(item) {
            return Err(conflict(rd_core::tr!(
                "A different trashed copy owns this path. Restore that entry first.",
                "该路径归属另一回收站副本，请先恢复该条目"
            )));
        }
        record.state = RecordState::PendingRestore { item, revision };
        save_record(store, workspace_id, record)
    } else {
        save_record(
            store,
            workspace_id,
            &NoteRecord {
                file: review.file.clone(),
                title: review.title.clone(),
                owner: review_owner(review),
                state: RecordState::PendingRestore { item, revision },
            },
        )
    }
}

/// Persist the pending-create receipt carrying the intended after-bytes
/// SHA-256. Call before the save executes so an interrupted receipt write
/// can adopt the landed file only when its bytes match exactly.
pub(crate) fn persist_pending_create(
    store: &Store,
    workspace_id: WorkspaceId,
    review: &Review,
) -> Result<()> {
    let change = review
        .change
        .as_ref()
        .ok_or_else(|| invalid("Missing frozen change"))?;
    let revision = Revision::of(change.after.as_bytes());
    let existing = load_records(store, workspace_id)?
        .into_iter()
        .find(|record| record.matches_file(&review.file));
    if let Some(record) = &existing
        && (record.state.reserves_destination()
            || matches!(record.state, RecordState::Active { .. }))
    {
        return Err(conflict(rd_core::tr!(
            "A note or trashed copy already uses this path. Nothing was overwritten.",
            "该路径已有笔记或回收站副本，未覆盖任何文件"
        )));
    }
    save_record(
        store,
        workspace_id,
        &NoteRecord {
            file: review.file.clone(),
            title: review.title.clone(),
            owner: review_owner(review),
            state: RecordState::PendingCreate { revision },
        },
    )
}

/// Update catalog records after a successful execution.
pub(crate) fn finish_record(
    store: &Store,
    workspace_id: WorkspaceId,
    review: &Review,
    outcome: &ExecOutcome,
) -> Result<()> {
    match outcome {
        ExecOutcome::Saved(doc) => {
            let revision = doc
                .revision
                .ok_or_else(|| invalid("Saved note has no revision"))?;
            let mut records = load_records(store, workspace_id)?;
            if let Some(record) = records
                .iter_mut()
                .find(|record| record.matches_file(&review.file))
            {
                // A live archive handle is never silently dropped by a save.
                // (PendingCreate is the expected predecessor of a create.)
                if record.state.reserves_destination() {
                    return Err(conflict(rd_core::tr!(
                        "A trashed copy still uses this path. Restore it first; nothing was overwritten.",
                        "该路径仍有回收站副本，请先恢复；未覆盖任何文件"
                    )));
                }
                record.state = RecordState::Active { revision };
                save_record(store, workspace_id, record)
            } else if matches!(review.kind, ReviewKind::Create) {
                save_record(
                    store,
                    workspace_id,
                    &NoteRecord {
                        file: review.file.clone(),
                        title: review.title.clone(),
                        owner: review_owner(review),
                        state: RecordState::Active { revision },
                    },
                )
            } else {
                Ok(())
            }
        }
        ExecOutcome::Trashed { item, revision } => save_record(
            store,
            workspace_id,
            &NoteRecord {
                file: review.file.clone(),
                title: review.title.clone(),
                owner: review_owner(review),
                state: RecordState::Trashed {
                    item: *item,
                    revision: *revision,
                },
            },
        ),
        ExecOutcome::Restored(doc) => {
            let revision = doc
                .revision
                .ok_or_else(|| invalid("Restored note has no revision"))?;
            save_record(
                store,
                workspace_id,
                &NoteRecord {
                    file: review.file.clone(),
                    title: review.title.clone(),
                    owner: review_owner(review),
                    state: RecordState::Active { revision },
                },
            )
        }
    }
}
