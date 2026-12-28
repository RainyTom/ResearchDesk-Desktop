//! The existing research journal is the sole writer. Append rows, their source turn and the
//! document cursors in one transaction; opening a project is the only full read.
use super::*;
use rd_store::Batch;
use std::collections::HashSet;
use time::OffsetDateTime;

const INDEX: &str = "project-documents-v1";

#[derive(Serialize, Deserialize)]
struct Row<T> {
    owner: String,
    order: usize,
    value: T,
}

#[derive(Serialize, Deserialize)]
struct Turn {
    key: String,
    thread: TaskId,
    id: TaskId,
    trace: Option<Trace>,
}

fn scope(key: &str) -> String {
    format!("{key}/{INDEX}")
}
fn turns(key: &str) -> String {
    format!("{key}/{INDEX}/turns")
}

fn index(store: &Store, key: &str) -> Result<Index> {
    let project = project_of(key)?;
    let Some(index) = store.get::<Index>(Table::Session, key, INDEX)? else {
        return Ok(Index {
            key: key.into(),
            // Stable per owner until the user explicitly pauses. The initial generation
            // records document proposals, not copies of the underlying chat messages.
            tracking: Some(project.0),
            ..Default::default()
        });
    };
    if index.key != key {
        return Err(stale());
    }
    Ok(index)
}

fn lookup(store: &Store, index: &Index, id: Uuid) -> Result<Node> {
    let row = store
        .get::<Row<Node>>(Table::Journal, &scope(&index.key), &id.to_string())?
        .ok_or_else(stale)?;
    if row.owner != index.key || row.value.id != id || row.order >= index.count {
        return Err(stale());
    }
    Ok(row.value)
}

pub(in crate::flow::research) fn check_origin(store: &Store, key: &str, id: Uuid) -> Result<()> {
    lookup(store, &index(store, key)?, id).map(|_| ())
}

pub(crate) fn ticket(store: &Store, key: &str) -> Result<Option<Ticket>> {
    let state = index(store, key)?;
    Ok(state.tracking.map(|tracking| Ticket {
        key: state.key,
        tracking,
        bases: state.documents.map(|cursor| cursor.head),
    }))
}

pub(crate) fn shared(
    store: &Store,
    key: &str,
    project: ProjectId,
) -> Result<Vec<(String, String)>> {
    if project_of(key)? != project {
        return Err(stale());
    }
    let state = index(store, key)?;
    for kind in Kind::ALL {
        let cursor = &state.documents[kind as usize];
        if cursor.summary.is_empty() {
            continue;
        }
        let revision = lookup(store, &state, cursor.adopted.ok_or_else(stale)?)?;
        if revision.text.kind != kind || !revision.can_adopt() {
            return Err(stale());
        }
    }
    state.public_context()
}

fn validate_links(node: &Node, mut find: impl FnMut(Uuid) -> Result<Kind>) -> Result<()> {
    node.text.validate()?;
    if node.id.is_nil()
        || node.parents.len() > 2
        || node.related.len() > 8
        || node.citations.len() > 32
        || node.plan.is_some_and(|id| id.is_nil())
        || node.citations.iter().any(|c| !valid_token(&c.token))
        || OffsetDateTime::from_unix_timestamp(node.unix_seconds).is_err()
    {
        return Err(stale());
    }
    let mut seen = HashSet::new();
    for &id in &node.parents {
        if !seen.insert(id) || find(id)? != node.text.kind {
            return Err(stale());
        }
    }
    for &id in &node.related {
        if !seen.insert(id) {
            return Err(stale());
        }
        find(id)?;
    }
    Ok(())
}

fn valid_token(token: &str) -> bool {
    token
        .strip_prefix('S')
        .and_then(|s| s.parse::<u16>().ok())
        .is_some_and(|n| n > 0)
}

impl Book {
    pub(super) fn load(store: &Store, key: &str) -> Result<Self> {
        let index = index(store, key)?;
        let mut rows = store.list::<Row<Node>>(Table::Journal, &scope(key))?;
        if index.count != rows.len() {
            return Err(stale());
        }
        rows.sort_unstable_by_key(|row| row.order);
        let mut book = Book {
            by_id: HashMap::with_capacity(rows.len()),
            nodes: Vec::with_capacity(rows.len()),
            index,
        };
        for (i, row) in rows.into_iter().enumerate() {
            if row.order != i || row.owner != key {
                return Err(stale());
            }
            let node = row.value;
            // Parents and influence links must already exist; even a self-cycle is rejected.
            validate_links(&node, |id| {
                book.node(id).map(|n| n.text.kind).ok_or_else(stale)
            })?;
            if book.by_id.insert(node.id, i).is_some() {
                return Err(stale());
            }
            book.nodes.push(node);
        }
        for kind in Kind::ALL {
            for id in [book.head(kind), book.adopted(kind)].into_iter().flatten() {
                let node = book.node(id).ok_or_else(stale)?;
                if node.text.kind != kind || (book.adopted(kind) == Some(id) && !node.can_adopt()) {
                    return Err(stale());
                }
            }
        }
        book.index.public_context()?;
        Ok(book)
    }
}

fn transcript(store: &Store, index: &Index, id: Uuid) -> Result<Reply> {
    let origin = lookup(store, index, id)?.origin.ok_or_else(stale)?;
    let row = store
        .get::<Turn>(Table::Journal, &turns(&index.key), &origin.turn.to_string())?
        .ok_or_else(stale)?;
    if row.key != index.key || row.id != origin.turn || row.thread != origin.thread {
        return Err(stale());
    }
    Ok(Reply::Transcript(id, row.trace))
}

fn conflict() -> DeskError {
    DeskError::Conflict(
        tr!(
            "Document tracking was paused or the conversation changed. No update was applied.",
            "记录已暂停或对话已变化，未应用本次更新。"
        )
        .into(),
    )
}

fn stage_turn(
    store: &Store,
    key: &str,
    batch: &mut Batch,
    origin: &Origin,
    trace: Option<Trace>,
) -> Result<()> {
    if origin.turn.0.is_nil()
        || origin.thread.0.is_nil()
        || origin.model.trim().is_empty()
        || origin.model.len() > 1024
        || store
            .get::<Turn>(Table::Journal, &turns(key), &origin.turn.to_string())?
            .is_some()
    {
        return Err(conflict());
    }
    rd_research::protect_secrets(&origin.model)?;
    if let Some(trace) = &trace {
        if trace.question.len() + trace.answer.len() > 64 * 1024 {
            return Err(stale());
        }
        rd_research::protect_secrets(&trace.question)?;
        rd_research::protect_secrets(&trace.answer)?;
    }
    let turn = Turn {
        key: key.into(),
        thread: origin.thread,
        id: origin.turn,
        trace,
    };
    batch.put(Table::Journal, &turns(key), &origin.turn.to_string(), &turn)
}

pub(crate) fn execute(store: &Store, key: &str, op: Op) -> Result<Reply> {
    if matches!(op, Op::Open) {
        return Book::load(store, key).map(Reply::Opened);
    }
    let mut state = index(store, key)?;
    let mut batch = Batch::default();
    let mut additions = Vec::new();
    let now = OffsetDateTime::now_utc().unix_timestamp();
    match op {
        Op::Open => unreachable!(),
        Op::Transcript(id) => return transcript(store, &state, id),
        Op::Track(on) => state.tracking = on.then(Uuid::new_v4),
        Op::Adopt(id) => {
            let node = lookup(store, &state, id)?;
            if !node.can_adopt() {
                return Err(DeskError::Denied(
                    tr!(
                    "A failed solution cannot be adopted; keep it as a caution beside the current work.",
                    "失败的方案不能采用；请将其作为当前工作旁的参照保留。"
                    )
                    .into(),
                ));
            }
            let cursor = &mut state.documents[node.text.kind as usize];
            if cursor.adopted != Some(id) {
                cursor.summary.clear();
            }
            cursor.adopted = Some(id);
            cursor.head = Some(id);
        }
        Op::Share(id, summary) => {
            let node = lookup(store, &state, id)?;
            let cursor = &mut state.documents[node.text.kind as usize];
            if cursor.adopted != Some(id) || !node.can_adopt() {
                return Err(stale());
            }
            if !summary.trim().is_empty()
                && node
                    .citations
                    .iter()
                    .any(|c| matches!(c.source, Source::Run { .. }))
            {
                return Err(DeskError::Denied(
                    tr!(
                        "Run-derived material requires separate approval for each request.",
                        "含运行依据的文档须每次单独授权，不能作为常驻摘要。"
                    )
                    .into(),
                ));
            }
            cursor.summary = summary.trim().to_owned();
            state.public_context()?;
        }
        Op::Save {
            text,
            parents,
            related,
            plan,
            citations,
            from_chat,
        } => {
            let origin = if let Some((origin, trace)) = from_chat {
                stage_turn(store, key, &mut batch, &origin, trace)?;
                Some(origin)
            } else {
                None
            };
            if let Some(id) = plan {
                super::super::versions::check_revision(store, key, project_of(key)?, id)?;
            }
            let head = state.documents[text.kind as usize].head;
            let conflict = head.is_some_and(|h| !parents.contains(&h));
            additions.push(Node {
                id: Uuid::new_v4(),
                text,
                parents,
                related,
                origin,
                plan,
                citations,
                unix_seconds: now,
                conflict,
            });
        }
        Op::Capture {
            ticket,
            origin,
            trace,
            updates,
        } => {
            if ticket.key != key
                || state.tracking != Some(ticket.tracking)
                || updates.is_empty()
                || updates.len() > Kind::ALL.len()
            {
                return Err(conflict());
            }
            let trace = if ticket.tracking == project_of(key)?.0 {
                None
            } else {
                trace
            };
            stage_turn(store, key, &mut batch, &origin, trace)?;
            let mut pending = updates;
            let mut current = ticket.bases;
            let mut seen = HashSet::new();
            // A reply may change several kinds, in any order. Prefer the newly authored
            // version of an influence. A mutual dependency is never turned into a cycle.
            while !pending.is_empty() {
                let next = pending
                    .iter()
                    .position(|item| {
                        !item
                            .related
                            .iter()
                            .any(|kind| pending.iter().any(|other| other.text.kind == *kind))
                    })
                    .ok_or_else(|| {
                        DeskError::Conflict(
                            tr!(
                                "The proposed revisions form a cycle. No updates were saved.",
                                "这轮建议的关联形成了环，未保存本轮修订。"
                            )
                            .into(),
                        )
                    })?;
                let suggestion = pending.remove(next);
                let kind = suggestion.text.kind;
                if !seen.insert(kind) {
                    return Err(stale());
                }
                let base = ticket.bases[kind as usize];
                let related = suggestion
                    .related
                    .into_iter()
                    .filter_map(|k| current[k as usize])
                    .collect();
                let conflict = state.documents[kind as usize].head != base;
                let id = Uuid::new_v4();
                current[kind as usize] = Some(id);
                additions.push(Node {
                    id,
                    text: suggestion.text,
                    parents: base.into_iter().collect(),
                    related,
                    origin: Some(origin.clone()),
                    citations: suggestion.citations,
                    unix_seconds: now,
                    plan: None,
                    conflict,
                });
            }
        }
    }
    for (position, node) in additions.iter().enumerate() {
        validate_links(node, |id| {
            if let Some(prior) = additions[..position].iter().find(|n| n.id == id) {
                return Ok(prior.text.kind);
            }
            lookup(store, &state, id).map(|node| node.text.kind)
        })?;
        // A late response is preserved as a sibling; it cannot take the current draft away.
        if !node.conflict {
            state.documents[node.text.kind as usize].head = Some(node.id);
        }
        let row = Row {
            owner: key.to_owned(),
            order: state.count.checked_add(position).ok_or_else(stale)?,
            value: node,
        };
        batch.put(Table::Journal, &scope(key), &node.id.to_string(), &row)?;
    }
    state.count = state.count.checked_add(additions.len()).ok_or_else(stale)?;
    state.version = state.version.checked_add(1).ok_or_else(stale)?;
    batch.put(Table::Session, key, INDEX, &state)?;
    store.put_batch(batch)?;
    Ok(Reply::Changed(state, additions))
}
