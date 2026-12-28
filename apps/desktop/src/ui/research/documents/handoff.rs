//! Draft-only handoffs. Document text never grants access to the material it mentions.
use super::*;
use crate::flow::research::chronicle::{Citation, Text};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::Write as _,
    sync::LazyLock,
};

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(S[0-9]+)\]").unwrap());

pub(super) fn validate_tokens(text: &Text, citations: &[Citation]) -> Result<()> {
    for value in [
        &text.title,
        &text.body,
        &text.motivation,
        &text.trigger,
        &text.reason,
    ] {
        if TOKEN
            .captures_iter(value)
            .any(|group| !citations.iter().any(|c| c.token == group[1]))
        {
            return Err(DeskError::Invalid(
                tr!(
                    "A source marker has no matching anchor. Choose the original source again.",
                    "文档中有找不到出处的来源编号，请重新选取对应材料。"
                )
                .into(),
            ));
        }
    }
    Ok(())
}

/// Preserve exact current-turn numbering; missing, private or derived run sources never become
/// ordinary prose in a publishable note. The standard note preview re-verifies every original.
pub(super) fn manuscript(cx: &Desk, turn: &flow::agent::Exchange) -> Result<Draft> {
    if turn.private.is_some() || turn.context.project_id != cx.project_id || turn.action.is_some() {
        return Err(stale());
    }
    rd_research::protect_secrets(&turn.answer)?;
    let mut draft = Draft::empty(cx);
    draft.input.kind = NoteKind::Chapter;
    let title = flow::chronicle::automatic::first_clause(&turn.answer);
    let slug: String = title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(30)
        .collect();
    draft.input.name = if slug.is_empty() {
        "课题文稿".into()
    } else {
        format!("文稿-{slug}")
    };
    let mut remap = HashMap::new();
    for cap in TOKEN.captures_iter(&turn.answer) {
        let name = &cap[1];
        if remap.contains_key(name) {
            continue;
        }
        let item = turn.context.get(name)?;
        if item
            .derived_runs
            .as_ref()
            .is_none_or(|runs| !runs.is_empty())
        {
            return Err(stale());
        }
        let evidence = &item.evidence;
        if matches!(evidence.source, Source::Run { .. })
            && (!evidence.verified || !cx.evidence.contains(evidence))
        {
            return Err(DeskError::Missing(
                tr!(
                    "Save the verified run row in Experiments before drafting.",
                    "请先在实验中核验并保存引用的日志行。"
                )
                .into(),
            ));
        }
        draft.add(cx, evidence.clone());
        let n = draft
            .sources
            .iter()
            .position(|e| e.source == evidence.source && e.excerpt == evidence.excerpt)
            .ok_or_else(stale)?;
        remap.insert(name.to_owned(), format!("[S{}]", n + 1));
    }
    if turn.context.needs_run_consent()
        && !draft
            .sources
            .iter()
            .any(|e| matches!(e.source, Source::Run { .. }))
    {
        return Err(DeskError::Missing(
            tr!(
                "The result needs an exact run citation.",
                "结果段落需要能定位到原始日志的引用。"
            )
            .into(),
        ));
    }
    draft.input.body = TOKEN
        .replace_all(&turn.answer, |c: &regex::Captures<'_>| {
            remap[&c[1]].as_str()
        })
        .into_owned();
    Ok(draft)
}

fn source_draft(cx: &Desk, node: &Node) -> Result<Draft> {
    let mut draft = Draft::empty(cx);
    draft.input.kind = if node.text.kind == Kind::Background {
        NoteKind::Concept
    } else {
        NoteKind::Idea
    };
    let mut map = HashMap::new();
    for citation in &node.citations {
        let Some(original) = cx.evidence.iter().find(|e| e.source == citation.source) else {
            if matches!(citation.source, Source::Run { .. }) {
                return Err(DeskError::Missing(
                    tr!(
                        "Verify and save the cited log line in Experiments before writing.",
                        "写作前请在实验页核验并保存引用的日志行。"
                    )
                    .into(),
                ));
            }
            continue;
        };
        if matches!(original.source, Source::Run { .. }) && !original.verified {
            return Err(stale());
        }
        draft.add(cx, original.clone());
        let position = draft
            .sources
            .iter()
            .position(|e| e.source == original.source)
            .ok_or_else(stale)?;
        map.insert(citation.token.as_str(), format!("[S{}]", position + 1));
    }
    let text = &node.text;
    let mut body = format!(
        "# {}\n\n{}\n\n{} · {}\n\n{} · {}",
        text.title,
        text.body,
        tr!("Trigger", "触发原因"),
        text.trigger,
        tr!("Motivation", "修改动机"),
        text.motivation
    );
    if !text.reason.trim().is_empty() {
        body.push_str(&format!(
            "\n\n{} · {}",
            tr!("Recorded explanation", "原因记录"),
            text.reason
        ));
    }
    // A token from the original turn must not resolve to a different selection in a later draft.
    draft.input.body = TOKEN
        .replace_all(&body, |c: &regex::Captures<'_>| {
            map.get(&c[1])
                .cloned()
                .unwrap_or_else(|| tr!("[source needed]", "[待补出处]").into())
        })
        .into_owned();
    Ok(draft)
}

fn excerpt(value: &str, max: usize) -> std::borrow::Cow<'_, str> {
    let text = flow::chronicle::protocol::historical(value);
    if text.len() <= max {
        return text;
    }
    let end = text.floor_char_boundary(max);
    format!("{}{}", &text[..end], tr!(" … [excerpt]", "…（节选）")).into()
}

pub(super) fn continuation(node: &Node) -> String {
    if node
        .citations
        .iter()
        .any(|e| matches!(e.source, Source::Run { .. }))
    {
        return tr!("Let's revisit this experiment. I will select its verified log lines separately. What evidence distinguishes possible causes?",
            "想重新检查这次实验，我会单独选取核验过的日志行。哪些证据能区分不同原因？").into();
    }
    let t = &node.text;
    let outcome = match t.outcome {
        flow::versions::Outcome::Failed => tr!("Failed", "失败"),
        flow::versions::Outcome::Succeeded => tr!("Succeeded", "成功"),
        flow::versions::Outcome::Undecided => tr!("Open", "待验证"),
    };
    // Reserve room for all fields, bilingual labels, and a follow-up inside the 16 KiB request.
    trf!(
        "Continue from this earlier document, not a verified result.\n{}: {}\nRecorded outcome: {outcome}\nTrigger: {}\nMotivation: {}\nPrevious explanation: {}\n{}\n\nWhat should we revisit?",
        "从这份历史文档继续讨论，不把它当作已核实的结论。\n{}：{}\n当时的判断：{outcome}\n触发原因：{}\n修改动机：{}\n当时的解释：{}\n{}\n\n哪些判断值得重新检查？",
        t.kind.label(),
        excerpt(&t.title, 640),
        excerpt(&t.trigger, 2400),
        excerpt(&t.motivation, 2400),
        excerpt(&t.reason, 2400),
        excerpt(&t.body, 5500)
    )
}

fn looks_like_path(value: &str) -> bool {
    value.match_indices(['/', '\\']).any(|(index, slash)| {
        let previous = value[..index].chars().next_back();
        !(previous == Some('<') && slash == "/") && !previous.is_some_and(char::is_alphanumeric)
    })
}

fn safe_field(value: &str, max: usize) -> String {
    if rd_research::protect_secrets(value).is_err() || looks_like_path(value) {
        return tr!("[Private reference omitted]", "[已省略私有引用]").into();
    }
    excerpt(value, max).into_owned()
}

/// The working revision a caution sits beside: adopted or head when it is not the failure
/// itself, else the nearest non-failed ancestor, else the latest non-failed sibling.
fn baseline<'a>(book: &'a Book, node: &Node) -> Option<&'a Node> {
    let kind = node.text.kind;
    for id in [book.adopted(kind), book.head(kind)] {
        if let Some(candidate) = id
            .filter(|id| *id != node.id)
            .and_then(|id| book.node(id))
            .filter(|candidate| {
                candidate.text.kind == kind
                    && candidate.text.outcome != flow::versions::Outcome::Failed
            })
        {
            return Some(candidate);
        }
    }
    let mut seen: HashSet<uuid::Uuid> = HashSet::new();
    let mut queue: VecDeque<uuid::Uuid> = node.parents.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        let Some(parent) = book.node(id) else {
            continue;
        };
        if parent.text.kind == kind && parent.text.outcome != flow::versions::Outcome::Failed {
            return Some(parent);
        }
        queue.extend(parent.parents.iter().copied());
    }
    book.nodes.iter().rev().find(|entry| {
        entry.text.kind == kind
            && entry.id != node.id
            && entry.text.outcome != flow::versions::Outcome::Failed
    })
}

fn serial(book: &Book, node: &Node) -> usize {
    book.nodes
        .iter()
        .position(|entry| entry.id == node.id)
        .map_or(1, |i| i + 1)
}

/// Draft-only handoff for a failed revision. Carries the identifiable failure, its recorded
/// reason and the current working revision as baseline; withholds citations, run logs,
/// metrics, paths and secrets. It never becomes a branch parent.
pub(super) fn caution(book: &Book, node: &Node) -> String {
    let text = &node.text;
    let number = serial(book, node);
    // Run-derived notes stay out of the draft: only the recorded reason of a run-free
    // revision is carried, and trigger/motivation text is never copied into it.
    let run_linked = node
        .citations
        .iter()
        .any(|citation| matches!(citation.source, Source::Run { .. }));
    let reason: String = if run_linked {
        tr!(
            "recorded from a linked run — not included here; select verified log lines separately",
            "源自关联运行 — 此处不含；请单独选取已核验日志行",
        )
        .into()
    } else {
        let reason = safe_field(&text.reason, 800);
        if reason.trim().is_empty() {
            tr!("no reason recorded", "未记录原因").into()
        } else {
            reason
        }
    };
    // Run-linked titles are raw run-derived text: keep only the stable visible label.
    let title: String = if run_linked {
        tr!("(run-linked revision)", "（关联运行的修订）").into()
    } else {
        safe_field(&text.title, 300)
    };
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}",
        tr!(
            "Use a failed revision as a caution — draft only, do not execute or send automatically.",
            "以失败修订为参照 — 仅起草，不要自动执行或发送。",
        )
    );
    let _ = writeln!(
        out,
        "{}",
        trf!(
            "Failed revision #{} · {} · {} — recorded as failed: {}",
            "失败修订 #{} · {} · {} — 记录为失败：{}",
            number,
            text.kind.label(),
            title,
            reason,
        )
    );
    match baseline(book, node) {
        Some(current) => {
            let current_title: String = if current
                .citations
                .iter()
                .any(|citation| matches!(citation.source, Source::Run { .. }))
            {
                tr!("(run-linked revision)", "（关联运行的修订）").into()
            } else {
                safe_field(&current.text.title, 300)
            };
            let _ = writeln!(
                out,
                "{}",
                trf!(
                    "Current work #{} · {} · {}",
                    "当前工作 #{} · {} · {}",
                    serial(book, current),
                    current.text.kind.label(),
                    current_title,
                )
            );
        }
        None => {
            let _ = writeln!(
                out,
                "{}",
                tr!(
                    "Current work: none recorded yet for this kind — keep the failed revision as history only.",
                    "当前工作：此类型尚未记录 — 仅把失败修订保留为历史。",
                )
            );
        }
    }
    let _ = writeln!(
        out,
        "{}",
        trf!(
            "Next verification: name the smallest observation that separates that failure reason from the leading alternative, and what result would retire this caution. Start from the current work; do not continue from, branch from, adopt or rewind to #{}",
            "下一步核验：写明能区分该失败原因与首要替代解释的最小观察，以及足以撤回此参照的结果。从当前工作出发；不要从 #{} 继续、分支、采用或回退",
            number,
        )
    );
    out
}

fn merge(edit: &mut Edit, first: &Node, second: &Node) -> Result<()> {
    if first.id == second.id || first.text.kind != second.text.kind {
        return Err(stale());
    }
    // Source numbers are local to one revision. Normalize every imported reference in one pass.
    let mut renamed = HashMap::new();
    for cite in &second.citations {
        let token = if let Some(found) = edit.citations.iter().find(|c| c.source == cite.source) {
            found.token.clone()
        } else {
            let n = (1..=32)
                .find(|i| {
                    !edit.citations.iter().any(|c| {
                        c.token
                            .strip_prefix('S')
                            .and_then(|s| s.parse::<usize>().ok())
                            == Some(*i)
                    })
                })
                .ok_or_else(|| {
                    DeskError::Invalid(
                        tr!(
                            "These branches have over 32 different sources. Keep them separate.",
                            "分支包含超过 32 个不同出处，请保留为独立版本。"
                        )
                        .into(),
                    )
                })?;
            let token = format!("S{n}");
            edit.citations.push(Citation {
                token: token.clone(),
                source: cite.source.clone(),
            });
            token
        };
        renamed.insert(cite.token.as_str(), format!("[{token}]"));
    }
    let rename = |text: &str| {
        TOKEN
            .replace_all(text, |cap: &regex::Captures<'_>| {
                renamed
                    .get(&cap[1])
                    .cloned()
                    .unwrap_or_else(|| tr!("[source needed]", "[待补出处]").into())
            })
            .into_owned()
    };
    let title = rename(&second.text.title);
    edit.parents.push(second.id);
    edit.text.trigger = trf!(
        "Reconcile two branches: {} and {title}",
        "合并两条分支：{}、{title}",
        first.text.title
    );
    edit.text
        .body
        .push_str(&format!("\n\n### {title}\n\n{}", rename(&second.text.body)));
    Ok(())
}

impl Panel {
    pub(in crate::ui::research) fn open_revision(&mut self, cx: &mut Desk, id: Uuid) {
        self.documents.show_node(id);
        self.open(cx, Page::Versions);
    }

    pub(in crate::ui::research) fn edit_subject(&mut self, cx: &mut Desk, kind: Kind, body: &str) {
        if self.documents.editor.is_none() {
            let mut edit = Edit::new(&self.documents.book, kind);
            edit.text.body = body.to_owned();
            self.documents.editor = Some(EditorState::Document(Box::new(edit)));
        } else {
            cx.status(tr!(
                "Finish or cancel the existing document draft first.",
                "请先完成或取消已有的文档草稿。"
            ));
        }
        self.documents.solutions = false;
        self.open(cx, Page::Versions);
    }

    pub(super) fn document_action(&mut self, cx: &mut Desk, action: Action) -> Result<()> {
        if self.binding != Some((cx.workspace_id, cx.project_id)) || !cx.has_project() {
            return Err(stale());
        }
        let book = &self.documents.book;
        let get = |id| book.node(id).ok_or_else(stale);
        match action {
            Action::New(kind) => {
                // A failed head is never a manual-correction parent; start unparented instead.
                let head = book
                    .head(kind)
                    .and_then(|id| book.node(id))
                    .filter(|node| node.text.outcome != flow::versions::Outcome::Failed);
                let mut edit = head
                    .map(Edit::branch)
                    .unwrap_or_else(|| Edit::new(book, kind));
                if head.is_none() {
                    edit.parents.clear();
                }
                self.documents.editor = Some(EditorState::Document(Box::new(edit)));
            }
            Action::Branch(id) | Action::Merge(id, _) => {
                // Failed sources and targets are inspectable cautions, never branch parents.
                let first = get(id)?;
                if first.text.outcome == flow::versions::Outcome::Failed {
                    return Err(stale());
                }
                if let Action::Merge(_, other) = action
                    && get(other)?.text.outcome == flow::versions::Outcome::Failed
                {
                    return Err(stale());
                }
                let mut edit = Edit::branch(first);
                if let Action::Merge(_, other) = action {
                    merge(&mut edit, first, get(other)?)?;
                }
                self.documents.editor = Some(EditorState::Document(Box::new(edit)));
            }
            Action::Adopt(id) => {
                if !get(id)?.can_adopt() {
                    return Err(stale());
                }
                self.queue_document(cx, Op::Adopt(id));
            }
            Action::Share(id) => {
                let node = get(id)?;
                if book.adopted(node.text.kind) != Some(id) {
                    return Err(stale());
                }
                if node
                    .citations
                    .iter()
                    .any(|c| matches!(c.source, Source::Run { .. }))
                {
                    return Err(DeskError::Denied(
                        tr!(
                            "Select and approve run data separately in each conversation.",
                            "运行依据须逐次选取并授权，不能作为常驻摘要。"
                        )
                        .into(),
                    ));
                }
                let existing = book.summary(node.text.kind);
                let summary = if existing.is_empty() {
                    let proposed = flow::chronicle::automatic::first_clause(&node.text.body);
                    let proposed = if proposed.is_empty() {
                        node.text.title.as_str()
                    } else {
                        proposed
                    };
                    let excerpt = flow::chronicle::protocol::historical(proposed);
                    let short: String = excerpt.chars().take(384).collect();
                    if flow::steering::check_pilot_context(&[("summary".into(), short.clone())])
                        .is_ok()
                    {
                        short
                    } else {
                        node.text.title.clone()
                    }
                } else {
                    existing.to_owned()
                };
                self.documents.editor = Some(EditorState::Sharing { id, summary });
            }
            Action::Caution(id) => {
                let node = get(id)?;
                if node.text.outcome != flow::versions::Outcome::Failed {
                    return Err(stale());
                }
                // Non-branch route: the new chat keeps no branch parent, so later captures
                // still attach to the current head. Head, adoption and drafts are untouched.
                let query = caution(book, node);
                self.new_discussion(cx, query, vec![])?;
            }
            Action::Steer(id) => {
                get(id)?;
                self.open_trajectory_point(cx, format!("doc:{id}"));
            }
            Action::Continue(id) => {
                let node = get(id)?;
                if node.text.outcome == flow::versions::Outcome::Failed {
                    return Err(stale());
                }
                let mut sources = Vec::new();
                for citation in &node.citations {
                    if matches!(citation.source, Source::Run { .. })
                        && let Some(e) = cx
                            .evidence
                            .iter()
                            .find(|e| e.verified && e.source == citation.source)
                    {
                        sources.push(e.clone());
                    }
                }
                let query = continuation(node);
                let branch = (node.text.kind, id);
                self.new_discussion(cx, query, sources)?;
                self.chats.active.branch = Some(branch);
            }
            Action::Conversation(id) => {
                let origin = get(id)?.origin.as_ref().ok_or_else(stale)?;
                let (thread, turn) = (origin.thread, origin.turn);
                if !self.locate_discussion(cx, thread, turn) {
                    self.queue_document(cx, Op::Transcript(id));
                }
            }
            Action::Plan(id) => {
                self.versions.focus_node(get(id)?.plan.ok_or_else(stale)?)?;
                self.documents.solutions = true;
            }
            Action::ToPlan(id) => {
                let node = get(id)?;
                let t = &node.text;
                if node
                    .citations
                    .iter()
                    .any(|c| matches!(c.source, Source::Run { .. }))
                {
                    self.versions.draft_with_reason(
                        id,
                        tr!("Review experiment evidence", "复核实验依据"),
                        "",
                        flow::versions::Outcome::Undecided,
                        "",
                    )?;
                    cx.status(tr!("Linked the document. Select the verified run in the version editor separately.","已关联文档，请在版本编辑器内单独选取核验过的运行。"));
                } else {
                    self.versions.draft_with_reason(
                        id,
                        &t.title,
                        &t.motivation,
                        t.outcome,
                        &t.reason,
                    )?;
                }
                self.documents.solutions = true;
            }
            Action::ToNote(id) => {
                let draft = source_draft(cx, get(id)?)?;
                self.offer_draft(cx, draft);
            }
        }
        Ok(())
    }
}
