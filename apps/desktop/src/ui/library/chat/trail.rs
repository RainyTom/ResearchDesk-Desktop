//! Paper trails for library chat: a model-free local trace from the current
//! scope, plus reopening the relationships of one exact approved turn.
//! Opening or browsing a trail never sends a request and never approves one.
use super::*;
use crate::flow::library::assistant::protocol::valid_excerpt;
use crate::flow::library::references::Domain;
use crate::ui::conversation::trail::{Node, Visit};

impl Node for TrailPaper {
    fn id(&self) -> PaperId {
        self.id
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn year(&self) -> &str {
        &self.year
    }
}

pub(super) const MAX_LOCAL_PAPERS: usize = 12;
pub(super) const MAX_TRAIL_EDGES: usize = 48;
const MAX_LOCAL_EDGES: usize = 24;
const MAX_TOPIC_TERMS: usize = 16;
const MAX_DRAFT_BYTES: usize = 16 * 1024;

/// Cheap fingerprint of the scope a local trace was built from. Any change
/// (draft, range, mentions, selection, hits, filter, binding) invalidates it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LocalScope {
    pub(super) query: String,
    pub(super) range: Range,
    pub(super) mentions: Vec<PaperId>,
    pub(super) selection: Vec<PaperId>,
    pub(super) source_generation: u64,
    pub(super) hits_len: usize,
    pub(super) hits_first: Option<PaperId>,
    pub(super) hits_last: Option<PaperId>,
    pub(super) filter: crate::flow::focus::Filter,
    pub(super) bound: Option<(rd_core::RootId, ProjectId)>,
    pub(super) project: Option<ProjectId>,
}

/// Identity frozen when a trail is opened. Papers are rechecked against the
/// current Desk and catalog records on every display; project trails stay
/// bound to their original project, including explicitly picked papers.
#[derive(Clone, Debug)]
pub(super) struct TrailCapture {
    pub(super) workspace: rd_core::WorkspaceId,
    pub(super) thread: rd_core::TaskId,
    pub(super) project: Option<ProjectId>,
    pub(super) papers: Vec<TrailPaper>,
    pub(super) local: Option<LocalScope>,
}

#[derive(Clone, Debug)]
pub(super) struct TrailState {
    pub(super) capture: TrailCapture,
    pub(super) edges: Vec<crate::flow::trail::Edge>,
}

impl TrailPaper {
    pub(super) fn of(snapshot: &Snapshot, project_pick: bool) -> Self {
        Self {
            id: snapshot.id,
            sha: snapshot.before.sha,
            key: snapshot.key.clone(),
            title: snapshot.before.title.clone(),
            year: snapshot.before.year.clone(),
            project_pick,
        }
    }
}

/// Current Desk papers for a capture, in capture order, or `None` when any
/// identity (id, key, digest, title, year, project) no longer matches.
/// With a panel, the catalog record must match too; without one (at finish
/// time, inside the approved round) the Desk records are the authority.
pub(super) fn flow_papers(
    panel: Option<&Panel>,
    cx: &Desk,
    capture: &TrailCapture,
) -> Option<Vec<crate::flow::trail::Paper>> {
    (capture.workspace == cx.workspace_id
        && records_current(panel, cx, capture.project, &capture.papers))
    .then(|| {
        capture
            .papers
            .iter()
            .map(|p| crate::flow::trail::Paper {
                id: p.id,
                sha: p.sha,
                title: p.title.clone(),
                year: p.year.clone(),
            })
            .collect()
    })
}

fn records_current(
    panel: Option<&Panel>,
    cx: &Desk,
    project: Option<ProjectId>,
    papers: &[TrailPaper],
) -> bool {
    if project.is_some_and(|id| !cx.has_project() || cx.project_id != id) {
        return false;
    }
    papers.iter().all(|frozen| {
        let allowed = |members: &[ProjectId]| {
            project.is_none_or(|id| frozen.project_pick || members.contains(&id))
        };
        cx.papers
            .iter()
            .find(|p| p.id == frozen.id)
            .is_some_and(|p| {
                p.sha == frozen.sha
                    && p.key == frozen.key
                    && p.title == frozen.title
                    && allowed(&p.projects)
            })
            && panel.is_none_or(|panel| {
                panel
                    .rows
                    .get(&frozen.id)
                    .and_then(|&i| panel.catalog.papers.get(i))
                    .is_some_and(|p| {
                        p.id == frozen.id
                            && p.meta.sha == frozen.sha
                            && p.key == frozen.key
                            && p.meta.title == frozen.title
                            && p.meta.year == frozen.year
                            && allowed(&p.projects)
                            && (!cx.library_focus.active() || cx.library_focus.paper(p))
                    })
            })
    })
}

pub(super) fn turn_current(
    panel: &Panel,
    cx: &Desk,
    thread: rd_core::TaskId,
    turn: &TurnTrail,
) -> bool {
    panel.catalog_ready
        && !panel.loading
        && turn.workspace == Some(cx.workspace_id)
        && turn.thread == Some(thread)
        && records_current(Some(panel), cx, turn.project, &turn.papers)
        && edges_current(panel, cx, turn.project, &turn.papers, &turn.edges)
}

fn edges_current(
    panel: &Panel,
    cx: &Desk,
    project: Option<ProjectId>,
    papers: &[TrailPaper],
    edges: &[crate::flow::trail::Edge],
) -> bool {
    crate::ui::conversation::trail::sources_current(cx, edges)
        && edges.iter().all(|e| match &e.basis {
            crate::flow::trail::Basis::Reading { first, second } => {
                [(e.from, &first.0), (e.to, &second.0)]
                    .into_iter()
                    .all(|(id, source)| {
                        let Source::Text { file, sha, .. } = source else {
                            return true;
                        };
                        note_owner(Some(panel), cx, papers, file, *sha) == Some(id)
                            && panel.catalog.notes.iter().any(|note| {
                                note.path == file.path
                                    && note.revision == *sha
                                    && if project.is_some() {
                                        noted::visible(note, cx.has_project())
                                    } else {
                                        Domain::Library.includes(note, cx)
                                    }
                            })
                    })
            }
            _ => true,
        })
}

/// Attribute each excerpt to a captured paper, keeping its exact E slot.
/// A hole stays a hole: indices are never compacted, and a note excerpt is
/// attributed only through its unique current report owner in scope.
pub(super) fn evidence_for(
    panel: Option<&Panel>,
    cx: &Desk,
    capture_project: Option<ProjectId>,
    papers: &[TrailPaper],
    evidence: &[Passage],
) -> Vec<Option<(PaperId, Source, String)>> {
    evidence
        .iter()
        .map(|passage| {
            if !valid_excerpt(passage) || !super::current_source(cx, passage) {
                return None;
            }
            match &passage.source {
                Source::Pdf { sha, .. } => passage.paper.and_then(|id| {
                    papers
                        .iter()
                        .find(|frozen| frozen.id == id && frozen.sha == Some(*sha))
                        .map(|frozen| (frozen.id, passage.source.clone(), passage.text.clone()))
                }),
                Source::Text { file, sha, .. } => {
                    let owner = note_owner(panel, cx, papers, file, *sha)?;
                    let in_scope = match panel {
                        Some(panel) => {
                            let note = panel
                                .catalog
                                .notes
                                .iter()
                                .find(|note| note.path == file.path && note.revision == *sha)?;
                            if capture_project.is_some() {
                                noted::visible(note, cx.has_project())
                            } else {
                                Domain::Library.includes(note, cx)
                            }
                        }
                        None => true,
                    };
                    in_scope.then(|| (owner, passage.source.clone(), passage.text.clone()))
                }
                Source::Run { .. } => None,
            }
        })
        .collect()
}

fn note_owner(
    panel: Option<&Panel>,
    cx: &Desk,
    papers: &[TrailPaper],
    file: &rd_core::FileRef,
    sha: Revision,
) -> Option<PaperId> {
    let mut owner: Option<PaperId> = None;
    for frozen in papers {
        let linked = match panel {
            Some(panel) => {
                let note = panel
                    .catalog
                    .notes
                    .iter()
                    .find(|note| note.path == file.path && note.revision == sha)?;
                let row = *panel.rows.get(&frozen.id)?;
                panel.catalog.papers[row].reports.contains(&note.id)
            }
            None => cx
                .papers
                .iter()
                .find(|paper| paper.id == frozen.id)
                .and_then(|paper| paper.report.as_ref())
                .is_some_and(|report| report.root == file.root && report.path == file.path),
        };
        if linked {
            if owner.is_some() {
                return None;
            }
            owner = Some(frozen.id);
        }
    }
    owner
}

/// Proof strength of an edge basis, strongest first. A passage excerpt
/// outranks a bare reference mention but never an excerpt-backed reading.
fn basis_rank(basis: &crate::flow::trail::Basis) -> u8 {
    match basis {
        crate::flow::trail::Basis::Reading { .. } => 0,
        crate::flow::trail::Basis::Passage { .. } => 1,
        crate::flow::trail::Basis::Record => 2,
        crate::flow::trail::Basis::Reference { .. } => 3,
        crate::flow::trail::Basis::Report => 4,
        crate::flow::trail::Basis::Similarity => 5,
    }
}

/// Keep only endpoints inside the capture, drop empty reasons and repeats,
/// and cap deterministically. Stronger proof is promoted before the cap so
/// weak clues from an unordered source cannot crowd out excerpt-backed
/// links; the stable sort otherwise preserves the supplied order.
pub(super) fn induced(
    mut edges: Vec<crate::flow::trail::Edge>,
    papers: &[TrailPaper],
    cap: usize,
) -> Vec<crate::flow::trail::Edge> {
    edges.sort_by_key(|edge| {
        (
            basis_rank(&edge.basis),
            edge.kind == crate::flow::trail::Kind::Related,
        )
    });
    let ids: HashSet<PaperId> = papers.iter().map(|paper| paper.id).collect();
    let mut kept: Vec<crate::flow::trail::Edge> = Vec::new();
    for edge in edges {
        if kept.len() >= cap {
            break;
        }
        if edge.from == edge.to
            || !ids.contains(&edge.from)
            || !ids.contains(&edge.to)
            || edge.reason.trim().is_empty()
            || kept.contains(&edge)
        {
            continue;
        }
        kept.push(edge);
    }
    kept
}

/// Whether two excerpt-backed directional links form one chain through
/// three distinct works. Short-circuiting existence test only: no path
/// enumeration on dense untrusted graphs. Mere mentions, references,
/// similarity and authored passage clues never count as a causal hop:
/// a true inheritance assertion needs paired excerpt readings on both
/// hops. The explicit requested flow in the caller is separate.
pub(super) fn has_two_hop_chain(edges: &[crate::flow::trail::Edge]) -> bool {
    fn causal(edge: &crate::flow::trail::Edge) -> bool {
        edge.from != edge.to
            && matches!(
                edge.kind,
                crate::flow::trail::Kind::Extension
                    | crate::flow::trail::Kind::Adaptation
                    | crate::flow::trail::Kind::Challenge
            )
            && matches!(edge.basis, crate::flow::trail::Basis::Reading { .. })
    }
    let mut seconds: HashMap<PaperId, Vec<PaperId>> = HashMap::new();
    for edge in edges.iter().filter(|edge| causal(edge)) {
        seconds.entry(edge.from).or_default().push(edge.to);
    }
    edges.iter().filter(|edge| causal(edge)).any(|first| {
        seconds
            .get(&first.to)
            .is_some_and(|tos| tos.iter().any(|&to| to != first.from && to != first.to))
    })
}

fn topic_terms(query: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "how",
        "did",
        "does",
        "do",
        "what",
        "evolve",
        "evolved",
        "evolution",
        "evolving",
        "develop",
        "developed",
        "development",
        "history",
        "field",
        "fields",
        "method",
        "methods",
        "paper",
        "papers",
        "the",
        "a",
        "an",
        "of",
        "from",
        "to",
        "through",
        "over",
        "between",
        "and",
        "or",
        "is",
        "were",
        "was",
        "are",
        "in",
        "on",
        "for",
        "with",
        "why",
        "when",
        "which",
        "this",
        "that",
        "these",
        "those",
        "tell",
        "me",
        "about",
        "trace",
        "change",
        "changed",
        "advance",
        "advances",
        "progress",
        "origin",
        "origins",
        "ancestry",
        "lineage",
        "roots",
        "led",
        "lead",
        "leading",
    ];
    const STOP_BIGRAMS: &[&str] = &[
        "如何", "演进", "发展", "演变", "历程", "起源", "谱系", "哪些", "什么", "论文", "领域",
        "方法", "怎样", "怎么",
    ];
    let mut terms: Vec<String> = Vec::new();
    let push = |term: String, terms: &mut Vec<String>| {
        if !term.is_empty() && !terms.contains(&term) && terms.len() < MAX_TOPIC_TERMS {
            terms.push(term);
        }
    };
    // Keep named schemes intact even in unspaced questions such as
    // “从HNSW到ACORN”. Reserve their slots before considering topic cues.
    for run in query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.len() >= 2)
    {
        let term = run.to_ascii_lowercase();
        if !STOP.contains(&term.as_str()) {
            push(term, &mut terms);
        }
    }
    for run in query
        .split(|c: char| c.is_ascii() || !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        // The catalog is often English even when its research question is Chinese.
        // Use the library's bounded bilingual mates, never extra catalog rows.
        for mate in rd_library::expansion_terms(run) {
            if mate.is_ascii() && mate.len() >= 2 && !STOP.contains(&mate.as_str()) {
                push(mate, &mut terms);
            }
        }
        let lower = run.to_lowercase();
        let chars: Vec<char> = lower.chars().collect();
        if chars.len() <= 8 && !STOP_BIGRAMS.contains(&lower.as_str()) {
            push(lower, &mut terms);
        }
        for pair in chars.windows(2) {
            let term: String = pair.iter().collect();
            if !STOP_BIGRAMS.contains(&term.as_str()) {
                push(term, &mut terms);
            }
        }
    }
    terms
}

struct TopicFields {
    title: String,
    title_tokens: Vec<String>,
    key: String,
    key_tokens: Vec<String>,
    tags: String,
    tag_tokens: Vec<String>,
    folders: String,
}

fn topic_tokens(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}

fn topic_fields(snapshot: &Snapshot) -> TopicFields {
    let title = format!("{} {}", snapshot.before.title, snapshot.title);
    let key = format!(
        "{} {} {}",
        snapshot.key, snapshot.before.key, snapshot.before.scheme_name
    );
    let tags = snapshot.tags.join(" ");
    TopicFields {
        title_tokens: topic_tokens(&title),
        key_tokens: topic_tokens(&key),
        tag_tokens: topic_tokens(&tags),
        title: title.to_lowercase(),
        key: key.to_lowercase(),
        tags: tags.to_lowercase(),
        folders: snapshot.categories.join(" ").to_lowercase(),
    }
}

/// Exact-token matches in a title or a paper's key/scheme outrank substring
/// mentions, so a named method's own paper (whose title may not spell the
/// acronym) is not buried under later papers merely mentioning it.
fn term_score(fields: &TopicFields, term: &str) -> usize {
    if fields.title_tokens.iter().any(|token| token == term)
        || fields.key_tokens.iter().any(|token| token == term)
    {
        4
    } else if fields.title.contains(term) {
        3
    } else if fields.tag_tokens.iter().any(|token| token == term) {
        3
    } else if fields.key.contains(term) || fields.tags.contains(term) {
        2
    } else if fields.folders.contains(term) {
        1
    } else {
        0
    }
}

struct ScoredPaper {
    index: usize,
    year: u32,
    total: usize,
    per_term: Vec<usize>,
    named: Vec<bool>,
    snapshot: Option<Snapshot>,
}

impl Chat {
    pub(super) fn close_trail(&mut self) {
        self.trail.pause();
        if !self.trail.has_preview() {
            self.trail_capture = None;
        }
        self.trail_pending = None;
        self.trail_auto = None;
    }

    pub(super) fn local_scope(&self, panel: &Panel, cx: &Desk) -> LocalScope {
        // Explicit @-mentions freeze the pool itself: an unrelated scan
        // that bumps the source generation or reshapes the hit list must
        // not discard a pending receipt for papers the user pinned.
        // Selection, generation and hits only define the pool when no
        // explicit mention does (Selection/Results ranges), so they are
        // fingerprinted only then. Draft, range, mentions, filter,
        // binding and project — plus the per-paper identity recheck in
        // `flow_papers` — still invalidate a stale capture.
        let explicit = !self.mentions.is_empty();
        LocalScope {
            query: self.query.clone(),
            range: self.effective_range(),
            mentions: self.mentions.clone(),
            selection: if explicit {
                Vec::new()
            } else {
                panel.selection.iter().copied().collect()
            },
            source_generation: if explicit { 0 } else { panel.source_generation },
            hits_len: if explicit { 0 } else { panel.hits.len() },
            hits_first: if explicit {
                None
            } else {
                panel.hits.first().map(|hit| hit.paper)
            },
            hits_last: if explicit {
                None
            } else {
                panel.hits.last().map(|hit| hit.paper)
            },
            filter: cx.library_focus.clone(),
            bound: panel.bound,
            project: self.bound_project(cx),
        }
    }

    fn capture_current(&self, panel: &Panel, cx: &Desk, capture: &TrailCapture) -> bool {
        capture.workspace == cx.workspace_id
            && capture.thread == self.thread
            && panel.catalog_ready
            && !panel.loading
            && capture
                .local
                .as_ref()
                .is_none_or(|scope| scope == &self.local_scope(panel, cx))
            && records_current(Some(panel), cx, capture.project, &capture.papers)
    }

    /// Per-frame lifecycle, called once from `show`: revalidate the open
    /// trail, offer a finished answer's trail exactly once, then advance a
    /// pending read. Ordering is the race guard: a submitted model round
    /// supersedes a not-yet-displayed local trace, a newer turn's auto
    /// trail wins over any older pending result, and closing a stale pane
    /// never discards that newer auto state. Nothing here sends, approves,
    /// resolves a model, or touches the draft.
    pub(super) fn poll_trail(&mut self, panel: &mut Panel, cx: &mut Desk, ctx: &Context) {
        if let Some(capture) = &self.trail_capture {
            let authorized = self.capture_current(panel, cx, capture)
                && self.trail.active_turn().is_none_or(|i| {
                    self.replies.get(i).is_some_and(|answer| {
                        answer.trail.project == capture.project
                            && answer.trail.papers == capture.papers
                            && answer.trail.workspace == Some(capture.workspace)
                            && answer.trail.thread == Some(capture.thread)
                            && edges_current(
                                panel,
                                cx,
                                capture.project,
                                &capture.papers,
                                &answer.trail.edges,
                            )
                            && self.trail.is_turn_graph(&answer.trail.edges)
                    })
                });
            self.trail.authorize(cx, self.thread, authorized);
        }
        if !self.trail.has_preview() {
            self.trail_capture = None;
        }
        if !panel.catalog_ready || panel.loading {
            return;
        }
        // Round start: a pending local-only trace was never displayed and
        // is superseded by the submitted turn. A turn-origin pending or an
        // already-open user-chosen pane is independent and preserved.
        if self.round.is_some()
            && self
                .trail_pending
                .as_ref()
                .is_some_and(|pending| pending.capture.local.is_some())
        {
            self.trail_pending = None;
            if self.info == tr!("Building the paper trail…", "正在生成论文轨迹…") {
                self.info.clear();
            }
        }
        let mut auto_opened = false;
        if self.round.is_none() {
            if let Some(state) = self.trail_auto.take()
                && cx.paired.is_none()
                && !self.trail.has_preview()
                && state.capture.thread == self.thread
                && {
                    let turn = self.replies.iter().rposition(|turn| {
                        turn.trail.workspace == Some(state.capture.workspace)
                            && turn.trail.thread == Some(state.capture.thread)
                            && turn.trail.project == state.capture.project
                            && turn.trail.papers == state.capture.papers
                            && turn.trail.edges == state.edges
                    });
                    self.present_trail(
                        cx,
                        panel,
                        state.edges,
                        state.capture,
                        turn.map(|i| (i, Visit::Full)),
                    )
                }
            {
                self.auto_source = None;
                auto_opened = true;
            }
        }
        // Move (never clone) the pending state. Frames here are wakeups:
        // the bibliography reader requests a repaint when its async read
        // finishes, so polling inside `show` follows real completion, not a
        // frame count. A slow read stays pending and keeps its latest
        // progressive edges until the finished read replaces them.
        if let Some(mut pending) = self.trail_pending.take() {
            if self.round.is_some() {
                // Turn-origin pending parks until the round ends; local
                // pending was already cleared above as superseded.
                self.trail_pending = Some(pending);
            } else if auto_opened {
                // The newer model turn opened its trail this poll; an older
                // pending result must not clobber it.
                if self.info == tr!("Building the paper trail…", "正在生成论文轨迹…") {
                    self.info.clear();
                }
            } else if !self.capture_current(panel, cx, &pending.capture) {
                if self.error.is_empty() {
                    self.info = tr!(
                        "Paper trail scope changed. Trace it again from the current scope.",
                        "论文轨迹的范围已变化，请按当前范围重新追溯。"
                    )
                    .into();
                }
            } else {
                let ids: Vec<PaperId> = pending
                    .capture
                    .papers
                    .iter()
                    .map(|paper| paper.id)
                    .collect();
                let (edges, still_pending) = panel.trail_edges(ctx, cx, &ids);
                pending.edges = induced(edges, &pending.capture.papers, MAX_LOCAL_EDGES);
                if still_pending {
                    self.trail_pending = Some(pending);
                } else {
                    let drafted = pending.capture.local.is_some();
                    let shown = pending.capture.papers.len();
                    let opened = self.open_trail(cx, panel, pending.edges, pending.capture);
                    if self.info == tr!("Building the paper trail…", "正在生成论文轨迹…")
                    {
                        self.info.clear();
                    }
                    if opened
                        && drafted
                        && let Ok(pool) = self.sources(panel, cx)
                        && pool.len() > shown
                    {
                        // Restore the pool note now that the pane is really
                        // open; while pending, the status only said that
                        // the trail was still building.
                        self.info = trf!(
                            "Paper trail uses {} of {} papers in scope; weaker links may be missing.",
                            "论文轨迹采用范围内 {} / {} 篇论文，部分弱关联可能缺失。",
                            shown,
                            pool.len()
                        );
                    }
                }
            }
        }
    }

    fn open_trail(
        &mut self,
        cx: &mut Desk,
        panel: &Panel,
        edges: Vec<crate::flow::trail::Edge>,
        capture: TrailCapture,
    ) -> bool {
        self.present_trail(cx, panel, edges, capture, None)
    }

    fn present_trail(
        &mut self,
        cx: &mut Desk,
        panel: &Panel,
        edges: Vec<crate::flow::trail::Edge>,
        capture: TrailCapture,
        visit: Option<(usize, Visit)>,
    ) -> bool {
        if capture.thread != self.thread
            || !panel.catalog_ready
            || panel.loading
            || !edges_current(panel, cx, capture.project, &capture.papers, &edges)
        {
            self.error = stale().to_string();
            return false;
        }
        let Some(papers) = flow_papers(Some(panel), cx, &capture) else {
            self.error = stale().to_string();
            return false;
        };
        let opened = match visit {
            Some((i, visit)) => self.trail.open_turn(
                cx,
                self.thread,
                capture.project.is_some(),
                i,
                papers,
                edges,
                visit,
            ),
            None => self
                .trail
                .open(cx, self.thread, capture.project.is_some(), papers, edges),
        };
        if !opened {
            return false;
        }
        self.trail_capture = Some(capture);
        self.trail_pending = None;
        true
    }

    fn begin_local_trail(
        &mut self,
        panel: &mut Panel,
        cx: &mut Desk,
        ctx: &Context,
        capture: TrailCapture,
    ) -> bool {
        let ids: Vec<PaperId> = capture.papers.iter().map(|paper| paper.id).collect();
        let (edges, pending) = panel.trail_edges(ctx, cx, &ids);
        let edges = induced(edges, &capture.papers, MAX_LOCAL_EDGES);
        if pending {
            if !self.trail.keeps_edits() {
                self.trail.close();
                self.trail_capture = None;
            }
            self.trail_pending = Some(TrailState { capture, edges });
            if self.info.is_empty() {
                self.info = tr!("Building the paper trail…", "正在生成论文轨迹…").into();
            }
            false
        } else {
            self.open_trail(cx, panel, edges, capture)
        }
    }

    /// Papers of the current chat scope, narrowed by the draft's topic terms.
    /// Only scoped papers matching a term are kept — the scope is never
    /// broadened to neighbors. Deterministic within the cap: each named
    /// method's own paper (exact scheme match) is reserved first, then the
    /// best papers per term, then the best overall; ties break by year and
    /// scope order. The pool size is reported so gaps stay visible instead
    /// of a fabricated chain.
    pub(super) fn local_trail_papers(
        &self,
        panel: &Panel,
        cx: &Desk,
    ) -> Result<(Vec<Snapshot>, usize)> {
        if self.query.len() > MAX_DRAFT_BYTES || self.query.contains('\0') {
            return Err(invalid(tr!(
                "Enter a shorter, nonempty search question.",
                "请填写非空、长度合适的检索问题。"
            )));
        }
        let pool = self.sources(panel, cx)?;
        if pool.is_empty() {
            return Err(support::excluded());
        }
        let total = pool.len();
        let terms = topic_terms(&self.query);
        let mut scored: Vec<ScoredPaper> = Vec::new();
        for (index, snapshot) in pool.into_iter().enumerate() {
            let fields = topic_fields(&snapshot);
            let per_term: Vec<usize> = terms.iter().map(|term| term_score(&fields, term)).collect();
            let matched = terms.is_empty() || per_term.iter().any(|score| *score > 0);
            if !matched {
                continue;
            }
            let named = terms
                .iter()
                .zip(&per_term)
                .map(|(term, score)| {
                    *score > 0
                        && snapshot
                            .before
                            .scheme_name
                            .trim()
                            .eq_ignore_ascii_case(term)
                })
                .collect();
            scored.push(ScoredPaper {
                index,
                year: snapshot.before.year.parse().unwrap_or(u32::MAX),
                total: per_term.iter().sum(),
                per_term,
                named,
                snapshot: Some(snapshot),
            });
        }
        if scored.is_empty() {
            return Err(DeskError::Missing(
                tr!(
                    "No papers in this scope match the draft topic. Change the scope or the wording.",
                    "当前范围内没有与输入主题匹配的论文，请调整范围或表述。"
                )
                .into(),
            ));
        }
        let by_term = |a: usize, b: usize, term: usize, scored: &[ScoredPaper]| {
            scored[b].per_term[term]
                .cmp(&scored[a].per_term[term])
                .then(scored[a].year.cmp(&scored[b].year))
                .then(scored[a].index.cmp(&scored[b].index))
        };
        let mut chosen: Vec<usize> = Vec::new();
        let choose = |position: usize, chosen: &mut Vec<usize>| {
            if chosen.len() < MAX_LOCAL_PAPERS && !chosen.contains(&position) {
                chosen.push(position);
            }
        };
        for term in 0..terms.len() {
            let mut ranked: Vec<usize> = scored
                .iter()
                .enumerate()
                .filter(|(_, paper)| paper.named[term])
                .map(|(position, _)| position)
                .collect();
            ranked.sort_by(|&a, &b| by_term(a, b, term, &scored));
            if let Some(&best) = ranked.first() {
                choose(best, &mut chosen);
            }
        }
        for term in 0..terms.len() {
            let mut ranked: Vec<usize> = (0..scored.len()).collect();
            ranked.sort_by(|&a, &b| by_term(a, b, term, &scored));
            for &position in ranked.iter().take(2) {
                if scored[position].per_term[term] > 0 {
                    choose(position, &mut chosen);
                }
            }
        }
        let mut ranked: Vec<usize> = (0..scored.len()).collect();
        ranked.sort_by(|&a, &b| {
            scored[b]
                .total
                .cmp(&scored[a].total)
                .then(scored[a].year.cmp(&scored[b].year))
                .then(scored[a].index.cmp(&scored[b].index))
        });
        for position in ranked {
            if chosen.len() >= MAX_LOCAL_PAPERS {
                break;
            }
            choose(position, &mut chosen);
        }
        chosen.sort_by(|&a, &b| {
            scored[b]
                .total
                .cmp(&scored[a].total)
                .then(scored[a].year.cmp(&scored[b].year))
                .then(scored[a].index.cmp(&scored[b].index))
        });
        let papers = chosen
            .into_iter()
            .map(|position| scored[position].snapshot.take().expect("chosen paper"))
            .collect();
        Ok((papers, total))
    }

    /// Local, model-free trace near the composer. Keeps the draft untouched
    /// and never resolves a model route, so it works with no model configured.
    pub(super) fn open_local_trail(&mut self, panel: &mut Panel, cx: &mut Desk, ctx: &Context) {
        if self.round.is_some() {
            return;
        }
        let scope = self.local_scope(panel, cx);
        if self
            .trail_capture
            .as_ref()
            .is_some_and(|capture| capture.local.as_ref() == Some(&scope) && self.trail.is_open())
        {
            return;
        }
        match self.local_trail_papers(panel, cx) {
            Err(error) => self.error = error.to_string(),
            Ok((snapshots, total)) => {
                self.error.clear();
                self.info.clear();
                let project = self.bound_project(cx);
                let papers: Vec<TrailPaper> = snapshots
                    .iter()
                    .map(|snapshot| {
                        TrailPaper::of(
                            snapshot,
                            project.is_some()
                                && self.references.allows(snapshot.id, snapshot.before.sha),
                        )
                    })
                    .collect();
                let pool_note = if total > papers.len() {
                    trf!(
                        "Paper trail uses {} of {} papers in scope; weaker links may be missing.",
                        "论文轨迹采用范围内 {} / {} 篇论文，部分弱关联可能缺失。",
                        papers.len(),
                        total
                    )
                } else {
                    String::new()
                };
                let capture = TrailCapture {
                    workspace: cx.workspace_id,
                    thread: self.thread,
                    project,
                    papers,
                    local: Some(scope),
                };
                // The pool note is posted only once the pane is actually
                // open; a pending receipt shows the building status
                // instead of a note that reads like a finished trail.
                if self.begin_local_trail(panel, cx, ctx, capture) {
                    self.info = pool_note;
                }
            }
        }
    }

    /// Reopen one exact reply's trail. Identity comes from that exchange's
    /// own capture, never from a row index, the live selection, or history.
    pub(super) fn open_turn_trail(
        &mut self,
        panel: &mut Panel,
        cx: &mut Desk,
        ctx: &Context,
        index: usize,
    ) {
        self.visit_turn_trail(panel, cx, ctx, index, Visit::Full);
    }

    pub(super) fn visit_turn_trail(
        &mut self,
        panel: &mut Panel,
        cx: &mut Desk,
        ctx: &Context,
        index: usize,
        visit: Visit,
    ) {
        let Some(turn) = self.replies.get(index) else {
            return;
        };
        if turn.trail.papers.len() < 2 || !turn_current(panel, cx, self.thread, &turn.trail) {
            self.error = stale().to_string();
            return;
        }
        let capture = TrailCapture {
            workspace: cx.workspace_id,
            thread: self.thread,
            project: turn.trail.project,
            papers: turn.trail.papers.clone(),
            local: None,
        };
        if turn.local {
            self.begin_local_trail(panel, cx, ctx, capture);
            return;
        }
        // A later catalog can invalidate a frozen reading, never discover new readings in an old answer.
        if turn.trail.edges.is_empty() {
            self.info = tr!(
                "No supported paper trail in this reply.",
                "该回复中尚无可核对的论文轨迹。"
            )
            .into();
            return;
        }
        self.present_trail(
            cx,
            panel,
            turn.trail.edges.clone(),
            capture,
            Some((index, visit)),
        );
    }
}
