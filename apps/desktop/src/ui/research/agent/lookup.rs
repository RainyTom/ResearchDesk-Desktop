//! Local matches belong to the draft, not to model history or the library composer.
use super::*;
use crate::flow::{
    discussions::{Anchor, Discussion, Origin},
    focus::Filter,
    library::{
        assistant::protocol::{check_text, valid_excerpt},
        passages::Passage,
        selection,
    },
};
use crate::ui::library;
use egui::RichText;
use grounding::{Plan, Search, Selection};

struct Criteria {
    owner: (WorkspaceId, ProjectId),
    catalog: Option<std::sync::Weak<rd_library::Catalog>>,
    vault: Option<RootId>,
    query: String,
    pdf: bool,
    notes: bool,
    papers: Vec<PaperId>,
    references: crate::flow::library::references::References,
    filter: Filter,
}

impl Criteria {
    fn capture(cx: &Desk, input: &Choices) -> Self {
        Self {
            owner: (cx.workspace_id, cx.project_id),
            catalog: cx.note_catalog.as_ref().map(Arc::downgrade),
            vault: input.search_notes.then_some(cx.vault_id),
            query: input.query.trim().to_owned(),
            pdf: input.search_pdfs,
            notes: input.search_notes,
            papers: input.papers.clone(),
            references: input.references.clone(),
            filter: cx.focus.clone(),
        }
    }

    fn same_scope(&self, cx: &Desk, input: &Choices) -> bool {
        cx.has_project()
            && self.owner == (cx.workspace_id, cx.project_id)
            && self.catalog.as_ref().map(std::sync::Weak::as_ptr)
                == cx.note_catalog.as_ref().map(Arc::as_ptr)
            && self.pdf == input.search_pdfs
            && self.notes == input.search_notes
            && (!self.notes || (cx.vault.is_some() && self.vault == Some(cx.vault_id)))
            && self.papers == input.papers
            && self.references == input.references
            && self.filter == cx.focus
    }

    fn current(&self, cx: &Desk, input: &Choices) -> bool {
        self.same_scope(cx, input) && self.query == input.query.trim()
    }
}

struct Hit {
    passage: Passage,
    title: String,
    label: String,
    chars: usize,
    chosen: bool,
    paper_row: Option<usize>,
}

impl Hit {
    fn paper_key(&self) -> Option<(PaperId, Revision)> {
        match self.passage.source {
            Source::Pdf { sha, .. } => Some((self.passage.paper?, sha)),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Tray {
    pub(super) id: TaskId,
    pub(super) reveal: bool,
    // A manual search without a completed snapshot may be retried or dismissed,
    // but must never become an automatic model lookup on Enter.
    criteria: Option<Criteria>,
    hits: Vec<Hit>,
    pub(super) selected_only: bool,
}

#[derive(Default)]
struct Stats {
    count: usize,
    pdf: usize,
    chars: usize,
    bytes: usize,
}

impl Stats {
    fn from_hits(hits: &[Hit]) -> Self {
        let mut stats = Self::default();
        for hit in hits.iter().filter(|hit| hit.chosen) {
            stats.count += 1;
            stats.pdf += usize::from(matches!(hit.passage.source, Source::Pdf { .. }));
            stats.chars += hit.chars;
            stats.bytes += hit.passage.text.len();
        }
        stats
    }

    fn summary(&self, total: usize) -> String {
        let pdf = self.pdf;
        let notes = self.count - pdf;
        let chars = self.chars;
        trf!(
            "Selected {}/{total} · PDF {pdf} · Notes {notes} · {chars} characters",
            "已选 {}/{total} · 原文 {pdf} · 笔记 {notes} · {chars} 字符",
            self.count
        )
    }
}

impl Tray {
    fn new(criteria: Criteria, passages: Vec<Passage>) -> Result<Self> {
        let mut hits: Vec<Hit> = Vec::with_capacity(passages.len());
        for passage in passages {
            if !valid_excerpt(&passage) {
                return Err(stale());
            }
            check_text(&passage.text)?;
            if hits.iter().any(|h| h.passage.source == passage.source) {
                continue;
            }
            let label = library::excerpt_label(hits.len(), &passage);
            let chars = passage.text.chars().count();
            hits.push(Hit {
                passage,
                title: String::new(),
                label,
                chars,
                chosen: true,
                paper_row: None,
            });
        }
        if hits.is_empty() {
            return Err(selection::excluded());
        }
        Ok(Self {
            id: TaskId::new(),
            criteria: Some(criteria),
            hits,
            reveal: true,
            selected_only: false,
        })
    }

    /// Keep the true retrieval rank. A note or another paper version ends a title run.
    fn visible_rows(&mut self) -> impl Iterator<Item = (usize, bool, &mut Hit)> {
        let selected_only = self.selected_only;
        let mut previous = None;
        self.hits
            .iter_mut()
            .enumerate()
            .filter_map(move |(index, hit)| {
                if selected_only && !hit.chosen {
                    return None;
                }
                let key = hit.paper_key();
                let heading = key.is_some() && previous != key;
                previous = key;
                Some((index, heading, hit))
            })
    }

    fn inherit_selection(&mut self, previous: &Self) {
        if previous.hits.iter().all(|hit| hit.chosen) {
            return;
        }
        for hit in &mut self.hits {
            hit.chosen = previous.hits.iter().any(|old| {
                old.chosen
                    && old.passage.source == hit.passage.source
                    && old.passage.text == hit.passage.text
            });
        }
    }

    fn same_scope(&self, cx: &Desk, input: &Choices) -> bool {
        self.criteria.as_ref().is_some_and(|c| c.same_scope(cx, input))
            && self.hits.iter().all(|hit| hit.paper_row.is_none_or(|row| {
                cx.papers.get(row).is_some_and(|paper| Some(paper.id) == hit.passage.paper
                    && (paper.projects.contains(&cx.project_id) || input.references.allows(paper.id, paper.sha))
                    && matches!(hit.passage.source, Source::Pdf { sha, .. } if paper.sha == Some(sha)))
            }))
    }

    fn current(&self, cx: &Desk, input: &Choices) -> bool {
        self.same_scope(cx, input)
            && self
                .criteria
                .as_ref()
                .is_some_and(|c| c.query == input.query.trim())
    }

    /// A reply can arrive after a filter or project change. Check before displaying or linking it.
    pub(super) fn bind(
        &mut self,
        cx: &Desk,
        input: &Choices,
        previous: Option<&Self>,
    ) -> Result<()> {
        let criteria = self.criteria.as_ref().ok_or_else(stale)?;
        if !criteria.current(cx, input) {
            return Err(stale());
        }
        let mut snapshot = Selection::new(input, &criteria.filter);
        for hit in &mut self.hits {
            snapshot.record(&hit.passage)?;
            if let Some(id) = hit.passage.paper {
                let (row, paper) = cx
                    .papers
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.id == id)
                    .ok_or_else(stale)?;
                hit.paper_row = Some(row);
                if check_text(&paper.title).is_ok() {
                    hit.title.clone_from(&paper.title);
                }
            }
        }
        snapshot.check(cx)?;
        if let Some(old) = previous {
            self.inherit_selection(old);
        }
        Ok(())
    }

    pub(super) fn preview_reference(&self, cx: &mut Desk, input: &Choices, thread: TaskId) -> bool {
        if !self.current(cx, input)
            || !self.hits.iter().any(|h| {
                h.paper_row
                    .is_some_and(|i| !cx.papers[i].projects.contains(&cx.project_id))
            })
        {
            return false;
        }
        let first = &self.hits[0].passage;
        cx.pair_reference(
            first.source.clone(),
            &first.text,
            Some(self.id),
            thread,
            &input.references,
        );
        true
    }

    pub(super) fn ready(&self, cx: &Desk, input: &Choices) -> bool {
        self.current(cx, input) && self.hits.iter().any(|hit| hit.chosen)
    }

    /// Archive the original local result, not the user's later selection or a model reply.
    pub(super) fn remember(&mut self, ctx: &egui::Context, cx: &mut Desk, thread: TaskId) {
        let Some(criteria) = &self.criteria else {
            return;
        };
        // A cross-workspace paper is not a durable project grant. Only the current
        // thread may open its exact version for the lifetime of this selection.
        if self.hits.iter().any(|hit| {
            hit.paper_row
                .is_some_and(|i| !cx.papers[i].projects.contains(&cx.project_id))
        }) {
            return;
        }
        let mut answer = String::new();
        let mut anchors = Vec::with_capacity(self.hits.len());
        for (index, hit) in self.hits.iter().enumerate() {
            if index > 0 {
                answer.push_str("\n\n");
            }
            answer.push_str(&hit.label);
            answer.push('\n');
            answer.push_str(&hit.passage.text);
            anchors.push(Anchor {
                ordinal: u16::try_from(index + 1).ok(),
                source: hit.passage.source.clone(),
                excerpt: hit.passage.text.clone(),
            });
        }
        self.id = cx.remember_project_lookup(
            ctx,
            Discussion {
                id: self.id,
                workspace: cx.workspace_id,
                project: Some(cx.project_id),
                origin: Origin::Project(thread),
                query: criteria.query.clone(),
                answer,
                model: tr!("Sources", "参考资料").into(),
                anchors,
            },
        );
    }
}

impl Chat {
    pub(super) fn lookup(&mut self, ctx: &egui::Context, cx: &Desk) -> Result<()> {
        if self.busy() || !(self.input.search_pdfs || self.input.search_notes) {
            return Err(stale());
        }
        if self.input.query.trim().is_empty() {
            self.focus = true;
            return Err(DeskError::Invalid(
                tr!(
                    "Enter a question or keyword to search.",
                    "请输入问题或关键词。"
                )
                .into(),
            ));
        }
        self.auto_source = None;
        let local = self.local.get_or_insert_default();
        local.criteria = None;
        local.reveal = true;
        self.allow_runs = false;
        let search = Search::capture(cx, &self.input)?;
        let criteria = Criteria::capture(cx, &self.input);
        self.error.clear();
        self.worker = Some(Worker::local(ctx, cx, move |io, cancel| {
            let matches = search.ranked(&io.store, &criteria.query, &cancel)?;
            Ok(Event::Found(Box::new(Tray::new(criteria, matches)?)))
        }));
        Ok(())
    }

    /// Only the explicit dismissal action restores an unreviewed draft. Empty or changed
    /// selections cannot fall through to automatic retrieval when the user presses Enter.
    pub(super) fn reviewed_input(&self, cx: &Desk) -> Result<(Choices, Plan)> {
        let Some(tray) = &self.local else {
            let search = Search::capture(cx, &self.input)?;
            return Ok((self.input.clone(), Plan::Automatic(search)));
        };
        if !tray.ready(cx, &self.input) {
            return Err(stale());
        }
        let mut input = self.input.clone();
        let mut chosen = Selection::new(&input, &cx.focus);
        chosen.include(
            &mut input,
            tray.hits
                .iter()
                .filter(|h| h.chosen)
                .map(|h| h.passage.clone()),
        )?;
        chosen.check(cx)?;
        chosen.coverage = Stats::from_hits(&tray.hits).summary(tray.hits.len());
        Ok((input, Plan::Selected(chosen)))
    }

    pub(super) fn lookup_header(&mut self, ui: &mut Ui, cx: &Desk) {
        let Some(tray) = &mut self.local else {
            return;
        };
        let current = tray.current(cx, &self.input);
        let mut close = false;
        let mut refresh = false;
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong(tr!("Sources", "参考资料"));
            if current {
                let stats = Stats::from_hits(&tray.hits);
                let bytes = stats.bytes;
                ui.label(stats.summary(tray.hits.len())).on_hover_text(trf!(
                    "Selected excerpt text only: {bytes} UTF-8 bytes. Attachments and instructions are separate.",
                    "仅统计勾选的片段正文：{bytes} 字节（UTF-8）。手动附件和指令另计。"
                ));
            }
            close = kit::tool(ui, icons::X, tr!("Remove suggested passages", "移除推荐片段")).clicked();
        });
        if !current {
            ui.horizontal_wrapped(|ui| {
                if tray.criteria.is_none() {
                    ui.weak(tr!(
                        "Sources not ready. Retry or dismiss.",
                        "暂时无法整理参考资料，请重试或移除。"
                    ));
                } else if tray.same_scope(cx, &self.input) {
                    ui.weak(tr!(
                        "Question edited. Use the same excerpts?",
                        "问题已修改，是否沿用已选片段？"
                    ));
                    if !self.input.query.trim().is_empty()
                        && ui.button(tr!("Keep selection", "沿用已选片段")).clicked()
                        && let Some(criteria) = &mut tray.criteria
                    {
                        criteria.query = self.input.query.trim().to_owned();
                        changed = true;
                    }
                } else {
                    ui.weak(tr!(
                        "Your sources changed. Refresh or remove these excerpts.",
                        "资料范围已变化，请更新或移除片段。"
                    ));
                }
                if self.input.search_pdfs || self.input.search_notes {
                    refresh = ui.button(tr!("Refresh sources", "更新参考资料")).clicked();
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                let all = tray.hits.iter().all(|h| h.chosen);
                let label = if all {
                    tr!("Deselect all", "取消全选")
                } else {
                    tr!("Select all", "全选")
                };
                if ui.link(label).clicked() {
                    for hit in &mut tray.hits {
                        hit.chosen = !all;
                    }
                    tray.selected_only = false;
                    changed = true;
                }
                if tray.hits.iter().any(|h| h.chosen) {
                    if !all {
                        let toggle = if tray.selected_only {
                            tr!("Show all", "显示全部")
                        } else {
                            tr!("Selected only", "只看已选")
                        };
                        if ui.selectable_label(tray.selected_only, toggle).clicked() {
                            tray.selected_only = !tray.selected_only;
                            tray.reveal = true;
                        }
                    }
                    ui.weak(tr!(
                        "Checked excerpts only · Not sent",
                        "仅附勾选片段 · 未发送"
                    ));
                } else {
                    ui.weak(tr!(
                        "Choose an excerpt or remove the results.",
                        "请勾选片段，或移除检索结果。"
                    ));
                }
            });
        }
        if close {
            self.local = None;
            self.input.search_notes = false;
            self.input.search_pdfs = false;
            changed = true;
        } else if refresh && let Err(error) = self.lookup(ui.ctx(), cx) {
            self.error = error.to_string();
        }
        if changed {
            self.allow_runs = false;
            self.error.clear();
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn lookup_view(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(tray) = &mut self.local else {
            return;
        };
        if std::mem::take(&mut tray.reveal) {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        if !tray.current(cx, &self.input) {
            return;
        }
        let id = tray.id;
        let mut only = None;
        let mut changed = false;
        let paired_index = cx
            .paired
            .as_ref()
            .and_then(|(turn, source, excerpt)| {
                (*turn == Some(id)).then(|| {
                    crate::ui::library::paired_position(
                        tray.hits
                            .iter()
                            .map(|hit| (&hit.passage.source, hit.passage.text.as_str())),
                        source,
                        excerpt,
                    )
                })
            })
            .flatten();
        for (index, heading, hit) in tray.visible_rows() {
            let active = paired_index == Some(index);
            ui.add_space(7.);
            let action = ui
                .push_id((id, index), |ui| row(ui, index, hit, heading, active))
                .inner;
            if action.open || (action.only && !active) {
                cx.pair_reference(
                    hit.passage.source.clone(),
                    &hit.passage.text,
                    Some(id),
                    self.thread,
                    &self.input.references,
                );
            }
            if action.only {
                only = Some(index);
            }
            changed |= action.changed;
        }
        if let Some(selected) = only {
            for (i, hit) in tray.hits.iter_mut().enumerate() {
                hit.chosen = i == selected;
            }
            changed = true;
        }
        if changed {
            if !tray.hits.iter().any(|hit| hit.chosen) {
                tray.selected_only = false;
            }
            self.allow_runs = false;
            self.error.clear();
            ui.ctx().request_repaint();
        }
    }
}

#[derive(Default)]
struct RowAction {
    open: bool,
    only: bool,
    changed: bool,
}

fn row(ui: &mut Ui, index: usize, hit: &mut Hit, heading: bool, active: bool) -> RowAction {
    let mut action = RowAction::default();
    let n = index + 1;
    if heading && !hit.title.is_empty() {
        ui.add(
            egui::Label::new(kit::emphasis(&hit.title, 15.))
                .wrap()
                .selectable(true),
        );
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4., 2.);
        action.changed = ui
            .checkbox(&mut hit.chosen, "")
            .accessible_name(trf!("Include excerpt {n}", "纳入片段 {n}"))
            .changed();
        action.open = library::excerpt_link(ui, &hit.label, &hit.title, &hit.passage.text, active);
        action.only = ui.small_button(tr!("Only this", "只选这条")).clicked();
    });
    let mut text = RichText::new(&hit.passage.text).size(14.5);
    if active {
        text = text.background_color(ui.visuals().hyperlink_color.linear_multiply(0.13));
    }
    if !hit.chosen {
        text = text.weak();
    }
    ui.add(egui::Label::new(text).wrap().selectable(true));
    action
}

#[test]
fn visible_pdf_headers_follow_identity_not_title_and_preserve_evidence_ranks() {
    let mut tray = Tray::default();
    let (a, b) = (PaperId::new(), PaperId::new());
    let (v1, v2) = (Revision::of(b"v1"), Revision::of(b"v2"));
    for (paper, sha, chosen) in [
        (a, v1, false),
        (a, v1, true),
        (a, v2, true),
        (b, v2, false),
        (a, v2, true),
    ] {
        let page = tray.hits.len() as u32 + 1;
        let passage = Passage {
            paper: Some(paper),
            source: Source::Pdf {
                sha,
                page,
                boxes: vec![],
            },
            text: "example".into(),
        };
        tray.hits.push(Hit {
            label: library::excerpt_label(tray.hits.len(), &passage),
            passage,
            title: "Same title".into(),
            chars: 7,
            chosen,
            paper_row: None,
        });
    }
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut paint = |selected_only| {
        tray.selected_only = selected_only;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for (index, heading, hit) in tray.visible_rows() {
                ui.push_id(index, |ui| row(ui, index, hit, heading, false));
            }
        });
        let labels = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if t.galley.text() == "Same title" || t.galley.text().starts_with('E') =>
                {
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        out.drop_without_applying_deltas();
        labels
    };
    assert_eq!(
        paint(false),
        [
            "Same title",
            "E1 · p. 1",
            "E2 · p. 2",
            "Same title",
            "E3 · p. 3",
            "Same title",
            "E4 · p. 4",
            "Same title",
            "E5 · p. 5"
        ]
    );
    assert_eq!(
        paint(true),
        [
            "Same title",
            "E2 · p. 2",
            "Same title",
            "E3 · p. 3",
            "E5 · p. 5"
        ]
    );
}
