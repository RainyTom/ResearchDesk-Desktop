//! Only completed, explicitly attributed excerpts may appear on the original page.
use super::*;
use crate::flow::library::assistant::protocol::valid_excerpt;

/// Native text is data. Never scan a printed marker such as [E3] for additional links.
fn extracts(passages: &[Passage]) -> (String, Vec<citations::Line>) {
    let mut answer = String::new();
    let mut lines = Vec::with_capacity(passages.len());
    for (idx, passage) in passages.iter().enumerate() {
        if !valid_excerpt(passage) {
            continue;
        }
        let label = citations::excerpt_label(idx, passage);
        if !answer.is_empty() {
            answer.push_str("\n\n");
        }
        answer.push_str(&label);
        answer.push('\n');
        answer.push_str(&passage.text);
        lines.push(citations::Line {
            text: passage.text.clone(),
            refs: vec![citations::Cite {
                idx,
                paper: false,
                label,
            }],
            warnings: vec![],
        });
    }
    (answer, lines)
}

impl Chat {
    pub(super) fn finish(
        &mut self,
        ctx: &Context,
        cx: &mut Desk,
        origin: Origin,
        reply: Option<String>,
        details: rd_core::OutputDetails,
    ) {
        // Set by poll for this one turn only; taken even on stale exits.
        let steward_call = self.steward_call.take();
        let Some(mut round) = self.round.take() else {
            return;
        };
        let evidence = std::mem::take(&mut round.evidence);
        if round
            .owner
            .is_some_and(|key| key != (cx.workspace_id, cx.project_id))
            || evidence.iter().any(|p| {
                if let Source::Text { file, sha, .. } = &p.source {
                    return file.root != cx.vault_id
                        || !cx.note_catalog.as_ref().is_some_and(|book| {
                            book.notes.iter().any(|n| {
                                n.path == file.path
                                    && n.revision == *sha
                                    && noted::visible(n, cx.has_project())
                            })
                        });
                }
                let Source::Pdf { sha, .. } = p.source else {
                    return true;
                };
                !cx.papers.iter().any(|paper| {
                    Some(paper.id) == p.paper
                        && paper.sha == Some(sha)
                        && round.project.is_none_or(|project| {
                            paper.projects.contains(&project)
                                || round.references.allows(paper.id, paper.sha)
                        })
                })
            })
        {
            self.error = stale().to_string();
            return;
        }
        let local = reply.is_none();
        let (answer, lines) = match reply {
            Some(text) => {
                let lines = citations::parse(&text, &evidence);
                (text, lines)
            }
            None => extracts(&evidence),
        };
        if answer.trim().is_empty() {
            self.error = tr!(
                "No verifiable passages were found.",
                "没有可核对的原文片段。"
            )
            .into();
            return;
        }
        let query = std::mem::take(&mut self.query);
        let ids = if local {
            (0..evidence.len()).collect()
        } else {
            citations::linked_indices(&lines)
        };
        let anchors: Vec<_> = ids
            .into_iter()
            .filter_map(|i| {
                evidence.get(i).map(|p| Anchor {
                    ordinal: u16::try_from(i + 1).ok(),
                    source: p.source.clone(),
                    excerpt: p.text.clone(),
                })
            })
            .collect();
        let discussion = if !anchors.is_empty() {
            // An open project does not own a comparison made entirely in the public library.
            // Check all inputs, including excerpts omitted from the final answer.
            let library = !local
                && origin == Origin::Library
                && round.project.is_none()
                && !round.references.has_project()
                && evidence.iter().all(|p| match &p.source {
                    Source::Pdf { .. } => p.paper.is_some(),
                    Source::Text { file, sha, .. } => {
                        cx.note_catalog.as_ref().is_some_and(|book| {
                            book.notes.iter().any(|n| {
                                n.path == file.path
                                    && n.revision == *sha
                                    && crate::flow::library::references::Domain::Library
                                        .includes(n, cx)
                            })
                        })
                    }
                    Source::Run { .. } => false,
                });
            let id = rd_core::TaskId::new();
            cx.remember_discussion(
                ctx,
                Discussion {
                    id,
                    workspace: cx.workspace_id,
                    project: (!library && cx.has_project()).then_some(cx.project_id),
                    origin,
                    query: query.clone(),
                    answer: answer.clone(),
                    model: round.model.clone(),
                    anchors,
                },
            );
            Some(id)
        } else {
            None
        };
        if self.replies.is_empty() || self.history_project != round.project {
            self.history_start = self.replies.len();
            self.history_project = round.project;
        }
        self.auto_source = discussion;
        if let Some(call) = steward_call {
            self.proposals.insert(
                self.replies.len(),
                steward::Proposal {
                    call,
                    workspace: cx.workspace_id,
                    project: cx.project_id,
                    stamp: round.steward_stamp.clone(),
                },
            );
        }
        // Freeze this turn's paper identities and its model-stated links.
        // A P record stays a tentative record; only excerpt-backed pairs
        // become readings, and neither is promoted by a later scope.
        let trail_papers: Vec<TrailPaper> = round
            .papers
            .iter()
            .map(|paper| {
                TrailPaper::of(
                    paper,
                    round.project.is_some() && round.references.allows(paper.id, paper.before.sha),
                )
            })
            .collect();
        let trail_capture = trail::TrailCapture {
            workspace: cx.workspace_id,
            thread: self.thread,
            project: round.project,
            papers: trail_papers.clone(),
            local: None,
        };
        let trail_edges = if local {
            Vec::new()
        } else {
            match trail::flow_papers(None, cx, &trail_capture) {
                Some(flow) => trail::induced(
                    crate::flow::trail::annotated(
                        &answer,
                        &query,
                        &flow,
                        &trail::evidence_for(None, cx, round.project, &trail_papers, &evidence),
                        'E',
                    ),
                    &trail_papers,
                    trail::MAX_TRAIL_EDGES,
                ),
                None => Vec::new(),
            }
        };
        let trail_eligible = !local
            && !trail_edges.is_empty()
            && (crate::flow::trail::requested(&query) || trail::has_two_hop_chain(&trail_edges));
        let turn_trail = TurnTrail {
            workspace: Some(cx.workspace_id),
            thread: Some(self.thread),
            project: round.project,
            papers: trail_papers,
            edges: trail_edges.clone(),
        };
        if trail_eligible {
            self.trail_auto = Some(trail::TrailState {
                capture: trail_capture,
                edges: trail_edges,
            });
        }
        // Put the best match in view rather than scrolling to the weakest passage.
        self.jump =
            (local || discussion.is_some() || cx.paired.is_some()).then_some(self.replies.len());
        self.replies.push(Exchange {
            trail: turn_trail,
            details,
            query,
            model: std::mem::take(&mut round.model),
            answer,
            lines,
            evidence,
            discussion,
            local,
            coverage: std::mem::take(&mut round.coverage),
            papers: std::mem::take(&mut round.papers)
                .into_iter()
                .map(|p| (p.id, p.before.sha, p.title))
                .collect(),
        });
        self.focus = true;
    }
}

/// Research chat uses S tokens. Translate only its exact current tokens to the shared
/// citation checker, not arbitrary text or a reply containing a second ID namespace.
pub(crate) fn project_links(
    cx: &Desk,
    turn: &crate::flow::research::agent::Exchange,
) -> Vec<usize> {
    use std::sync::LazyLock;
    static SOURCE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\[S([1-9][0-9]*)\]").unwrap());
    if turn.private.is_some()
        || turn.context.items.is_empty()
        || turn.context.project_id != cx.project_id
        || turn.context.needs_run_consent()
        || !SOURCE.is_match(&turn.answer)
    {
        return vec![];
    }
    let mut items = Vec::with_capacity(turn.context.items.len());
    for (i, item) in turn.context.items.iter().enumerate() {
        if item.token != format!("S{}", i + 1) {
            return vec![];
        }
        let paper = match &item.evidence.source {
            Source::Pdf { sha, .. } => {
                let Some(p) = cx
                    .papers
                    .iter()
                    .find(|p| p.sha == Some(*sha) && p.projects.contains(&cx.project_id))
                else {
                    return vec![];
                };
                Some(p.id)
            }
            Source::Text { file, sha, .. }
                if file.root == cx.vault_id
                    && cx.note_catalog.as_ref().is_some_and(|book| {
                        book.notes.iter().any(|n| {
                            n.path == file.path
                                && n.revision == *sha
                                && noted::visible(n, cx.has_project())
                        })
                    }) =>
            {
                None
            }
            _ => return vec![],
        };
        items.push(Passage {
            paper,
            source: item.evidence.source.clone(),
            text: item.evidence.excerpt.clone(),
        });
    }
    citations::linked_indices(&citations::parse_tokens(&turn.answer, &items, true))
}
