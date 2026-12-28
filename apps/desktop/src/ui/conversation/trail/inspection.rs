//! Evidence links open their own frozen anchors. Researcher edits are a separate, reversible layer.
use super::*;
use rd_core::Source;

pub(super) struct Edit {
    item: Option<Edge>,
    text: String,
}

fn mark_name(mark: Mark) -> &'static str {
    match mark {
        Mark::Normal => tr!("Normal", "常规"),
        Mark::Pinned => tr!("Pinned", "已固定"),
        Mark::Excluded => tr!("Excluded", "已排除"),
    }
}

fn anchor_current(cx: &Desk, id: PaperId, source: &Source) -> bool {
    let Some(paper) = cx.papers.iter().find(|p| p.id == id) else {
        return false;
    };
    match source {
        Source::Pdf { sha, page, .. } => paper.sha == Some(*sha) && *page > 0,
        Source::Text { file, sha, .. } => {
            file.root == cx.vault_id
                && cx.note_catalog.as_ref().is_some_and(|book| {
                    book.notes.iter().any(|n| {
                        n.path == file.path
                            && n.revision == *sha
                            && crate::flow::library::noted::visible(n, cx.has_project())
                            && book.paper(id).is_some_and(|p| p.reports.contains(&n.id))
                    })
                })
        }
        Source::Run { .. } => false,
    }
}

pub(crate) fn anchors_current(cx: &Desk, edges: &[Edge]) -> bool {
    edges.iter().all(|e| match &e.basis {
        Basis::Reading { first, second } => {
            anchor_current(cx, e.from, &first.0) && anchor_current(cx, e.to, &second.0)
        }
        _ => true,
    })
}

fn excerpt(
    ui: &mut Ui,
    cx: &mut Desk,
    id: PaperId,
    anchor: &(Source, String),
    pairing: Option<Pairing<'_>>,
) {
    let valid = anchor_current(cx, id, &anchor.0);
    if ui
        .add_enabled_ui(valid, |ui| source::link(ui, &anchor.0))
        .inner
    {
        match pairing {
            Some(Pairing {
                turn,
                thread,
                references: Some(refs),
            }) => cx.pair_reference(anchor.0.clone(), &anchor.1, turn, thread, refs),
            Some(Pairing { turn, .. }) => cx.pair_source(anchor.0.clone(), &anchor.1, turn, false),
            None => cx.open_source(anchor.0.clone()),
        }
    }
    if valid {
        ui.label(RichText::new(anchor.1.trim()).weak().size(12.5));
    } else {
        ui.weak(tr!(
            "Source changed · reselect the excerpt.",
            "来源已变化 · 请重新选择摘录。"
        ));
    }
}

fn evidence(ui: &mut Ui, cx: &mut Desk, edge: &Edge, citing: &Paper, pairing: Option<Pairing<'_>>) {
    match &edge.basis {
        Basis::Reading { first, second } => {
            ui.weak(tr!(
                "Model interpretation · compare both excerpts",
                "模型解读 · 请对照两处原文"
            ));
            excerpt(ui, cx, edge.from, first, pairing);
            excerpt(ui, cx, edge.to, second, pairing);
        }
        Basis::Passage { page, quote } => {
            let title = &citing.title;
            ui.weak(trf!(
                "Method passage · p. {page} · {title}",
                "方法段落 · 第 {page} 页 · {title}"
            ));
            ui.label(quote.trim());
            ui.weak(tr!(
                "Author statement · check the original",
                "作者原文 · 请核对原文"
            ));
            page_button(ui, cx, citing, *page);
        }
        Basis::Reference { page } => {
            ui.weak(trf!(
                "Mentioned on page {page} of the citing paper",
                "在引用它的论文第 {page} 页提及"
            ));
            page_button(ui, cx, citing, *page);
        }
        Basis::Record => {
            ui.weak(tr!(
                "Metadata only — not verified descent",
                "仅题录信息 — 未验证承继关系"
            ));
        }
        Basis::Report => {
            ui.weak(tr!("Linked in a reading report", "已在精读报告中关联"));
        }
        Basis::Similarity => {
            ui.weak(tr!(
                "Shared topics only — no descent shown",
                "仅主题相似 — 未显示承继"
            ));
        }
    }
}

fn page_button(ui: &mut Ui, cx: &mut Desk, paper: &Paper, page: u32) {
    if page > 0
        && paper.sha.is_some()
        && kit::action(
            ui,
            icons::FILE_PDF,
            &trf!("Open page {page}", "打开第 {page} 页"),
        )
        .clicked()
    {
        Pane::open_paper(cx, paper, Some(page));
    }
}

fn mark_choices(
    ui: &mut Ui,
    current: Mark,
    blocked: bool,
    heading: &str,
    hint: &str,
) -> Option<Mark> {
    let mut choice = None;
    ui.horizontal_wrapped(|ui| {
        ui.strong(heading).on_hover_text(hint);
        for (mark, label) in [
            (Mark::Normal, tr!("Use normally", "恢复常规")),
            (Mark::Pinned, tr!("Pin", "固定")),
            (Mark::Excluded, tr!("Exclude", "排除")),
        ] {
            if ui
                .add_enabled(
                    !(blocked && mark == Mark::Pinned),
                    Button::new(label).selected(current == mark),
                )
                .on_disabled_hover_text(tr!(
                    "Restore the excluded endpoint first.",
                    "请先恢复已排除的端点。"
                ))
                .clicked()
                && mark != current
            {
                choice = Some(mark);
            }
        }
    });
    choice
}

impl Pane {
    fn source_paper(&self, id: PaperId) -> Option<&Paper> {
        // Never open a reference page on a newer edition of the same paper ID.
        let (shown, other) = if self.preview_graph {
            (&self.review.draft.papers, &self.papers)
        } else {
            (&self.papers, &self.review.draft.papers)
        };
        shown.iter().chain(other).find(|p| p.id == id)
    }

    fn can_open(&self, cx: &Desk, paper: &Paper) -> bool {
        current_paper(cx, paper)
            .is_some_and(|p| self.papers.contains(paper) || p.projects.contains(&cx.project_id))
    }

    fn locate(&self, item: &Item, direction: &Direction) -> Option<Pick> {
        let same = |id| {
            self.source_paper(id)
                .is_some_and(|paper| direction.papers.contains(paper))
        };
        match item {
            Item::Paper(id) if !same(*id) => None,
            Item::Relation(e) if !same(e.from) || !same(e.to) => None,
            _ => item.locate(&direction.papers, &direction.edges),
        }
    }

    /// Place the selected object's reversible decisions directly below the diagram,
    /// before project operations, explanatory copy, or potentially long source text.
    pub(super) fn branch_controls(&mut self, ui: &mut Ui) {
        let Some(item) = self.selected.as_ref() else {
            return;
        };
        let draft = &self.review.draft;
        let Some(pick) = self.locate(item, draft) else {
            return;
        };
        let effective = |d: &Direction, pick| match pick {
            Pick::Node(i) => d.nodes[i],
            Pick::Edge(i) => d.edge_mark(i),
        };
        let old = self
            .locate(item, &self.review.saved)
            .map(|p| mark_name(effective(&self.review.saved, p)))
            .unwrap_or(tr!("Not in saved direction", "未加入已保存方向"));
        let (own, blocked, choice) = match pick {
            Pick::Node(i) => {
                let p = &draft.papers[i];
                let choice = mark_choices(
                    ui,
                    draft.nodes[i],
                    false,
                    tr!("Selected paper", "所选论文"),
                    &p.title,
                );
                (draft.nodes[i], false, choice)
            }
            Pick::Edge(i) => {
                let edge = &draft.edges[i];
                let blocked =
                    draft.papers.iter().zip(&draft.nodes).any(|(p, m)| {
                        (p.id == edge.from || p.id == edge.to) && *m == Mark::Excluded
                    });
                let shown = if self.preview_graph {
                    &draft.edges
                } else {
                    &self.edges
                };
                let heading = shown.iter().position(|e| e == edge).map_or_else(
                    || tr!("Selected relation", "所选关系").to_owned(),
                    |n| format!("R{}", n + 1),
                );
                let choice = mark_choices(ui, draft.links[i], blocked, &heading, &edge.reason);
                (draft.links[i], blocked, choice)
            }
        };
        if let Some(mark) = choice {
            self.review.mark(pick, mark);
            self.notice.clear();
        }
        let now = mark_name(if blocked {
            Mark::Excluded
        } else {
            choice.unwrap_or(own)
        });
        ui.weak(trf!(
            "Saved: {old} · Preview: {now}",
            "已保存：{old} · 预览：{now}"
        ));
        if blocked {
            ui.weak(tr!(
                "Restore the excluded endpoint to activate this relation.",
                "恢复已排除的端点即可启用此关系。"
            ));
        }
    }

    pub(super) fn details(&mut self, ui: &mut Ui, cx: &mut Desk, pairing: Option<Pairing<'_>>) {
        if self.suspended || !self.review_visible(cx) {
            return;
        }
        let Some(item) = self.selected.as_ref() else {
            return;
        };
        let draft = &self.review.draft;
        let saved = &self.review.saved;
        let pick = self.locate(item, draft);
        let before = self.locate(item, saved);
        let mut decline = None;
        let mut accept = false;
        let mut edit = None;
        let mut revisit = None;
        ui.separator();
        match item {
            Item::Paper(id) => {
                let Some(paper) = self.source_paper(*id) else {
                    return;
                };
                ui.strong(&paper.title);
                if !paper.year.is_empty() {
                    ui.weak(&paper.year);
                }
                if self.can_open(cx, paper) {
                    ui.horizontal_wrapped(|ui| {
                        if paper.sha.is_some()
                            && kit::action(ui, icons::FILE_PDF, tr!("Open PDF", "打开原文 PDF"))
                                .clicked()
                        {
                            Self::open_paper(cx, paper, None);
                        }
                        if let Some(file) = current_paper(cx, paper).and_then(|p| p.report.as_ref())
                            && kit::action(
                                ui,
                                icons::NOTE_PENCIL,
                                tr!("Reading report", "精读报告"),
                            )
                            .clicked()
                        {
                            cx.emit(Intent::OpenFile(file.clone()));
                        }
                    });
                } else {
                    ui.weak(tr!(
                        "This paper changed or left the project. Reselect it to open its sources.",
                        "这篇论文已变化或移出课题。请重新选择后再打开来源。"
                    ));
                }
            }
            Item::Relation(edge) => {
                let (Some(from), Some(to)) =
                    (self.source_paper(edge.from), self.source_paper(edge.to))
                else {
                    return;
                };
                ui.weak(format!(
                    "{}  {}  {}",
                    from.title,
                    if directional(edge) { "→" } else { "·" },
                    to.title
                ));
                ui.strong(&edge.reason);
            }
        }
        if cx.has_project() {
            if let Some(pick) = pick {
                if let Pick::Edge(i) = pick {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr!("Edit interpretation", "修改解读")).clicked() {
                            edit = Some(Edit {
                                item: Some(draft.edges[i].clone()),
                                text: draft.comments[i].clone(),
                            });
                        }
                        if before.is_none()
                            && ui
                                .button(tr!("Decline suggestion", "不采纳此建议"))
                                .clicked()
                        {
                            decline = Some(i);
                        }
                    });
                    if let Some(Pick::Edge(j)) = before
                        && saved.comments[j] != draft.comments[i]
                    {
                        ui.weak(trf!(
                            "Saved interpretation: {}",
                            "原解读：{}",
                            saved.comments[j]
                        ));
                    }
                    if !draft.comments[i].is_empty() {
                        ui.label(trf!(
                            "Your interpretation: {}",
                            "你的解读：{}",
                            draft.comments[i]
                        ));
                    }
                }
            } else {
                ui.weak(tr!("Not included in the preview.", "尚未加入本次预览。"));
                accept = ui.button(tr!("Accept suggestion", "采纳到预览")).clicked();
            }
        }
        if let Item::Relation(edge) = item {
            if let Some(to) = self.source_paper(edge.to)
                && self.can_open(cx, to)
                && self
                    .source_paper(edge.from)
                    .is_some_and(|p| self.can_open(cx, p))
            {
                // An earlier project reading is not an anchor of this answer.
                let paired = pairing.filter(|_| !self.preview_graph && self.edges.contains(edge));
                evidence(ui, cx, edge, to, paired);
            } else {
                ui.weak(tr!(
                    "Relink the papers to inspect this evidence.",
                    "请先重新关联论文，再核对依据。"
                ));
            }
            for (i, old) in saved.edges.iter().enumerate().filter(|(_, e)| {
                *e != edge
                    && ((e.from == edge.from && e.to == edge.to)
                        || (e.to == edge.from && e.from == edge.to))
            }) {
                let state = mark_name(saved.edge_mark(i));
                ui.weak(trf!("Earlier reading · {state}", "此前解读 · {state}"));
                if ui
                    .link(&old.reason)
                    .on_hover_text(tr!(
                        "Inspect this earlier relation and its sources",
                        "查看该条旧解读及其依据"
                    ))
                    .clicked()
                {
                    revisit = Some(Item::Relation(old.clone()));
                }
                if !saved.comments[i].is_empty() {
                    ui.label(&saved.comments[i]);
                }
            }
        }
        if let Item::Paper(id) = item
            && self.source_paper(*id).is_some_and(|p| self.can_open(cx, p))
        {
            let edges = if self.preview_graph {
                &draft.edges
            } else {
                &self.edges
            };
            let anchors = || {
                edges
                    .iter()
                    .enumerate()
                    .filter_map(move |(i, e)| match &e.basis {
                        Basis::Reading { first, .. } if e.from == *id => Some((i, first)),
                        Basis::Reading { second, .. } if e.to == *id => Some((i, second)),
                        _ => None,
                    })
            };
            if anchors().next().is_some() {
                ui.collapsing(
                    tr!("Cited passages on this paper", "这篇论文被引的具体段落"),
                    |ui| {
                        for (i, anchor) in anchors() {
                            ui.weak(format!("R{} · {}", i + 1, kind_label(edges[i].kind)));
                            excerpt(ui, cx, *id, anchor, pairing.filter(|_| !self.preview_graph));
                        }
                    },
                );
            }
        }
        if accept {
            let mut papers = Vec::new();
            let edges = match item {
                Item::Relation(e) => {
                    if let Some(p) = self.source_paper(e.from) {
                        papers.push(p.clone());
                    }
                    if let Some(p) = self.source_paper(e.to) {
                        papers.push(p.clone());
                    }
                    std::slice::from_ref(e)
                }
                Item::Paper(id) => {
                    if let Some(p) = self.source_paper(*id) {
                        papers.push(p.clone());
                    }
                    &[]
                }
            };
            match self.review.offer(&papers, edges) {
                Ok(()) => {
                    self.review.touched = true;
                    self.notice.clear();
                }
                Err(e) => self.notice = e.to_string(),
            }
        }
        if let Some(i) = decline
            && self.can_leave_edit()
        {
            self.review.decline(i);
            self.notice.clear();
        }
        if let Some(edit) = edit
            && self.can_leave_edit()
        {
            self.editing = Some(edit);
        }
        if let Some(item) = revisit
            && self.can_leave_edit()
        {
            self.preview_graph = true;
            self.selected = Some(item);
        }
        self.text_editor(ui, false);
    }

    pub(super) fn focus_control(&mut self, ui: &mut Ui) {
        if self.review.saved.focus != self.review.draft.focus && !self.review.saved.focus.is_empty()
        {
            ui.weak(trf!(
                "Saved focus: {}",
                "原研究重点：{}",
                self.review.saved.focus
            ));
        }
        if !self.review.draft.focus.is_empty() {
            ui.label(trf!("Focus: {}", "研究重点：{}", self.review.draft.focus));
        }
        if ui
            .add_enabled(
                !self.review.draft.is_empty(),
                Button::new(tr!("Edit focus", "修改研究重点")),
            )
            .clicked()
            && self.can_leave_edit()
        {
            self.editing = Some(Edit {
                item: None,
                text: self.review.draft.focus.clone(),
            });
        }
        self.text_editor(ui, true);
    }

    fn text_editor(&mut self, ui: &mut Ui, focus: bool) {
        let Some(edit) = self.editing.as_mut().filter(|e| e.item.is_none() == focus) else {
            return;
        };
        let hint = if focus {
            tr!(
                "What should AI Research investigate next?",
                "接下来要让 AI Research 研究什么？"
            )
        } else {
            tr!(
                "Your interpretation or correction (not source evidence)",
                "你的解读或修正（不是原文证据）"
            )
        };
        ui.add(
            egui::TextEdit::multiline(&mut edit.text)
                .hint_text(hint)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .char_limit(if focus { 1000 } else { 500 }),
        );
        let (keep, cancel) = ui
            .horizontal(|ui| {
                (
                    ui.button(tr!("Keep edit in preview", "将修改保留在预览"))
                        .clicked(),
                    ui.button(tr!("Cancel edit", "取消修改")).clicked(),
                )
            })
            .inner;
        if keep && let Some(edit) = self.editing.take() {
            let index = edit.item.as_ref().and_then(|e| {
                self.review
                    .draft
                    .edges
                    .iter()
                    .position(|existing| existing == e)
            });
            if focus || index.is_some() {
                self.review.text(index, edit.text);
                self.notice.clear();
            }
        } else if cancel {
            self.editing = None;
        }
    }
}
