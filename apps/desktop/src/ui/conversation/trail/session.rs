//! Scope and presentation for both chat surfaces and the project direction entry point.
use super::*;
use crate::flow::research::direction as project;

impl Pane {
    /// Open an authorized local trace; project only labels its source, not the write scope.
    pub(crate) fn open(
        &mut self,
        cx: &Desk,
        thread: TaskId,
        project: bool,
        papers: Vec<Paper>,
        edges: Vec<Edge>,
    ) -> bool {
        self.begin(
            cx,
            thread,
            project,
            Origin::Trace,
            papers,
            edges,
            Visit::Full,
        )
    }

    pub(crate) fn open_turn(
        &mut self,
        cx: &Desk,
        thread: TaskId,
        project: bool,
        turn: usize,
        mut papers: Vec<Paper>,
        edges: Vec<Edge>,
        visit: Visit,
    ) -> bool {
        // P/S attribution used the entire authorized snapshot. The answer diagram and its
        // proposals include only endpoints of relations that actually occurred in that answer.
        papers.retain(|p| edges.iter().any(|e| e.from == p.id || e.to == p.id));
        if let Visit::Inspect(item) = &visit
            && item.locate(&papers, &edges).is_none()
        {
            return false;
        }
        self.begin(
            cx,
            thread,
            project,
            Origin::Turn(turn),
            papers,
            edges,
            visit,
        )
    }

    pub(crate) fn open_current(&mut self, cx: &Desk, thread: TaskId) -> bool {
        cx.has_project()
            && self.begin(
                cx,
                thread,
                true,
                Origin::Current,
                vec![],
                vec![],
                Visit::Full,
            )
    }

    pub(crate) fn current_view(&self) -> bool {
        self.bound.is_some_and(|b| b.origin == Origin::Current)
    }

    pub(crate) fn active_turn(&self) -> Option<usize> {
        self.bound.and_then(|b| match b.origin {
            Origin::Turn(i) => Some(i),
            _ => None,
        })
    }

    /// An old turn index is not authority if the transcript has since been trimmed.
    pub(crate) fn is_turn_graph(&self, edges: &[Edge]) -> bool {
        self.edges == edges
    }

    pub(crate) fn has_preview(&self) -> bool {
        self.bound.is_some()
    }

    fn begin(
        &mut self,
        cx: &Desk,
        thread: TaskId,
        project: bool,
        origin: Origin,
        papers: Vec<Paper>,
        edges: Vec<Edge>,
        visit: Visit,
    ) -> bool {
        if let Some(bound) = self.bound.filter(|b| b.matches(cx, thread)) {
            let same = bound.origin == origin
                && self.papers.len() == papers.len()
                && self.edges.len() == edges.len()
                && papers.iter().all(|p| self.papers.contains(p))
                && edges.iter().all(|e| self.edges.contains(e));
            if same {
                // Equal endpoints alone do not reauthorize a different query, filter or thread.
                // Only authorize() on the original capture may release a held draft.
                if self.suspended {
                    return false;
                }
                match visit {
                    Visit::Full => self.bound.as_mut().unwrap().open = true,
                    Visit::Inspect(item) => self.select(item),
                }
                return true;
            }
            if self.keeps_edits() {
                self.bound.as_mut().unwrap().open = true;
                self.notice = tr!(
                    "Apply or reload your current preview before changing trails.",
                    "先应用当前调整，或重新载入已保存方向，再切换轨迹。"
                )
                .into();
                return false;
            }
        }
        self.close();
        self.bound = Some(Bound {
            workspace: cx.workspace_id,
            project_id: cx.project_id,
            active_project: cx.has_project(),
            thread,
            project_flag: project,
            origin,
            open: matches!(visit, Visit::Full),
        });
        if matches!(origin, Origin::Turn(_)) {
            // These relations were already frozen at answer time. Their R ordinals, provenance
            // and endpoint identity must match the inline graph even when evidence ranks differ.
            self.papers = papers;
            self.edges = edges;
        } else {
            self.freeze(papers, edges);
        }
        self.reload(cx);
        self.preview_graph = origin == Origin::Current;
        if !self.preview_graph
            && let Err(error) = self.review.offer(&self.papers, &self.edges)
        {
            self.notice = error.to_string();
        }
        match visit {
            Visit::Inspect(item) => self.select(item),
            Visit::Full => self.select_first(),
        }
        true
    }

    fn reload(&mut self, cx: &Desk) {
        self.editing = None;
        self.loaded = false;
        if !cx.has_project() {
            self.review = Review::default();
            self.notice.clear();
            return;
        }
        match project::load(cx) {
            Ok(saved) => {
                self.review = Review::from_saved(saved);
                self.loaded = true;
                self.notice.clear();
            }
            Err(error) => self.notice = error.to_string(),
        }
    }

    pub(crate) fn keeps_edits(&self) -> bool {
        self.review.dirty && self.review.touched || self.editing.is_some()
    }

    pub(super) fn can_leave_edit(&mut self) -> bool {
        if self.editing.is_none() {
            return true;
        }
        self.notice = tr!(
            "Keep or cancel your text edit before changing this preview.",
            "先保留或取消当前文字修改，再调整预览。"
        )
        .into();
        false
    }

    fn select(&mut self, item: Item) {
        if self.selected.as_ref() != Some(&item) && self.can_leave_edit() {
            self.selected = Some(item);
        }
    }

    fn select_first(&mut self) {
        let (papers, edges) = if self.preview_graph {
            (&self.review.draft.papers, &self.review.draft.edges)
        } else {
            (&self.papers, &self.edges)
        };
        self.selected = edges
            .first()
            .cloned()
            .map(Item::Relation)
            .or_else(|| papers.first().map(|p| Item::Paper(p.id)));
        self.editing = None;
    }

    /// Render only this answer's graph. First activation is returned to the caller for its
    /// thread-specific recheck; the expanded pane and the inline inspector then share one preview.
    pub(crate) fn inline<N: Node>(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        turn: usize,
        papers: &[N],
        edges: &[Edge],
        pairing: Pairing<'_>,
    ) -> Option<Visit> {
        if edges.is_empty() {
            return None;
        }
        let active = !self.suspended
            && self.active_turn() == Some(turn)
            && self.still_bound(cx, pairing.thread);
        ui.add_space(5.);
        kit::section(ui, tr!("Development trail", "发展脉络"));
        let selected = active.then_some(self.selected.as_ref()).flatten();
        let picked = ScrollArea::vertical()
            .id_salt(("answer-branches", pairing.thread, turn))
            .max_height(225.)
            .min_scrolled_height(28.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                graph::show(
                    ui,
                    cx,
                    papers,
                    edges,
                    selected,
                    (active && cx.has_project()).then_some(&self.review),
                    true,
                )
            })
            .inner;
        if let Some(item) = picked {
            if !active {
                return Some(Visit::Inspect(item));
            }
            if self.can_leave_edit() {
                self.preview_graph = false;
                self.select(item);
            }
        }
        if active && !self.is_open() {
            if let Some(bound) = self.bound.filter(|_| cx.has_project()) {
                self.actions(ui, cx, bound);
            }
            self.details(ui, cx, Some(pairing));
            if let Some(bound) = self.bound.filter(|_| !cx.has_project()) {
                self.actions(ui, cx, bound);
            }
        }
        None
    }

    pub(super) fn workspace(&mut self, ui: &mut Ui, cx: &mut Desk, bound: Bound) {
        if bound.origin != Origin::Current && cx.has_project() {
            ui.horizontal_wrapped(|ui| {
                for (preview, label) in [
                    (false, tr!("This trail", "本条轨迹")),
                    (true, tr!("Direction preview", "方向预览")),
                ] {
                    if ui
                        .selectable_label(self.preview_graph == preview, label)
                        .clicked()
                        && self.preview_graph != preview
                        && self.can_leave_edit()
                    {
                        self.preview_graph = preview;
                        self.select_first();
                    }
                }
            });
        }
        if self.preview_graph && !self.review_visible(cx) {
            ui.weak(tr!("Sources changed or are outside this scope. Restore the selection, reload, or clear this direction.", "来源已变化或不在当前范围。请恢复原选择、重新载入或清空方向。"));
            self.actions(ui, cx, bound);
            return;
        }
        let (papers, edges) = if self.preview_graph {
            (&self.review.draft.papers, &self.review.draft.edges)
        } else {
            (&self.papers, &self.edges)
        };
        if papers.is_empty() {
            ui.weak(tr!(
                "No branches selected. Review a paper trail in a conversation to add a direction.",
                "尚未选择分支。在对话中审阅论文轨迹即可加入研究方向。"
            ));
        } else {
            let height = (ui.clip_rect().height() * 0.42).clamp(95., 310.);
            let picked = ScrollArea::vertical()
                .id_salt(("branches", bound.thread, self.preview_graph))
                .max_height(height)
                .min_scrolled_height(32.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    graph::show(
                        ui,
                        cx,
                        papers,
                        edges,
                        self.selected.as_ref(),
                        cx.has_project().then_some(&self.review),
                        false,
                    )
                })
                .inner;
            if let Some(item) = picked {
                self.select(item);
            }
        }
        if cx.has_project() {
            self.actions(ui, cx, bound);
        }
        self.details(ui, cx, None);
        if !cx.has_project() {
            self.actions(ui, cx, bound);
        }
    }

    fn actions(&mut self, ui: &mut Ui, cx: &mut Desk, bound: Bound) {
        if self.suspended || !bound.matches(cx, bound.thread) {
            return;
        }
        if !cx.has_project() {
            if !self.notice.is_empty() {
                ui.colored_label(ui.visuals().warn_fg_color, &self.notice);
            }
            ui.weak(tr!(
                "Open a project to apply choices to AI Research.",
                "打开课题后，才能将选择应用到 AI Research。"
            ));
            return;
        }
        let visible = self.review_visible(cx);
        ui.separator();
        if visible {
            self.branch_controls(ui);
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(tr!("Research direction", "研究方向"));
            if self.review.dirty {
                ui.weak(tr!("Preview · not applied", "预览 · 尚未应用"));
            } else {
                ui.weak(tr!("Current project choices", "当前课题选择"));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let saved_undo = self.loaded
                && !self.review.dirty
                && !self.review.can_undo()
                && self.review.saved.revision > 0;
            if ui
                .add_enabled(
                    self.review.can_undo() || saved_undo,
                    Button::new(tr!("Undo", "撤销")),
                )
                .clicked()
                && self.can_leave_edit()
            {
                if saved_undo {
                    self.previous(cx);
                } else {
                    self.review.undo();
                    self.notice.clear();
                }
            }
            if ui
                .button(tr!("Reload saved", "重新载入已保存方向"))
                .clicked()
                && self.can_leave_edit()
            {
                self.reload(cx);
                if self.loaded {
                    self.preview_graph = true;
                    self.select_first();
                }
            }
            if ui
                .add_enabled(
                    !self.review.draft.is_empty(),
                    Button::new(tr!("Clear direction", "清空方向")),
                )
                .clicked()
                && self.can_leave_edit()
            {
                self.review.clear();
                self.editing = None;
                self.preview_graph = true;
                self.select_first();
                self.notice.clear();
            }
            let can_apply = self.loaded && self.review.dirty && self.editing.is_none();
            if ui
                .add_enabled(
                    can_apply,
                    Button::new(tr!("Apply to AI Research", "应用到 AI Research")),
                )
                .on_hover_text(tr!(
                    "Save this preview for this project. Nothing is sent.",
                    "将此预览保存为本课题的方向，不会发送材料。"
                ))
                .clicked()
            {
                self.apply_preview(cx, bound.thread);
            }
        });
        if self.review.dirty {
            let (old, new) = (self.review.saved.edges.len(), self.review.draft.edges.len());
            ui.weak(trf!(
                "Saved: {old} relations · Preview: {new}",
                "已保存：{old} 条关系 · 预览：{new} 条"
            ));
        }
        ui.weak(tr!(
            "Reviewed AI Research can use direction and comments as guidance, not evidence. Apply sends nothing.",
            "经核对的 AI Research 可将方向与批注作为指导，而非证据。应用不会发送材料。"
        )).on_hover_text(tr!(
            "AI Research can include your focus and short interpretations as guidance, not evidence. Applying does not attach earlier excerpts or send a model request.",
            "AI Research 可使用研究重点和简短解读作为指导，不把它们当作证据。应用不会附带旧摘录或发起模型请求。"
        ));
        if !self.notice.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, &self.notice);
        }
        if self.review_visible(cx) {
            self.focus_control(ui);
        } else if self.editing.is_some()
            && ui
                .button(tr!("Discard held text edit", "放弃暂存的文字修改"))
                .clicked()
        {
            self.editing = None;
        }
    }

    fn material_current(cx: &Desk, paper: &Paper) -> bool {
        current_paper(cx, paper).is_some_and(|row| row.projects.contains(&cx.project_id))
            && (!cx.focus.active()
                || cx
                    .note_catalog
                    .as_ref()
                    .and_then(|book| book.paper(paper.id))
                    .is_some_and(|p| cx.focus.paper(p)))
    }

    pub(super) fn review_visible(&self, cx: &Desk) -> bool {
        let visible = |d: &Direction| {
            d.papers
                .iter()
                .all(|p| self.papers.contains(p) || Self::material_current(cx, p))
                && sources_current(cx, &d.edges)
        };
        visible(&self.review.draft) && visible(&self.review.saved)
    }

    fn previous(&mut self, cx: &Desk) {
        match project::previous(cx) {
            Ok(Some(old))
                if old.revision == self.review.saved.revision
                    && old.papers.iter().all(|p| Self::material_current(cx, p))
                    && sources_current(cx, &old.edges) =>
            {
                self.review.restore(old);
                self.preview_graph = true;
                self.select_first();
                self.notice = tr!(
                    "Previous direction restored to preview. Apply to use it again.",
                    "上一版方向已恢复到预览，再次应用后才会生效。"
                )
                .into();
            }
            Ok(Some(_)) => self.notice = tr!(
                "The direction or its sources changed. Reload and recheck the source selection.",
                "方向或来源已变化。请重新载入并核对资料范围。"
            )
            .into(),
            Ok(None) => {
                self.notice = tr!(
                    "No earlier applied direction is available.",
                    "没有可恢复的上一版方向。"
                )
                .into()
            }
            Err(error) => self.notice = error.to_string(),
        }
    }

    fn apply_preview(&mut self, cx: &Desk, thread: TaskId) {
        if self.suspended || !self.loaded || !cx.has_project() || !self.still_bound(cx, thread) {
            return;
        }
        let draft = &self.review.draft;
        if !draft.papers.iter().all(|p| Self::material_current(cx, p))
            || !sources_current(cx, &draft.edges)
        {
            self.notice = tr!("Some sources have changed or are not linked to this project. Link or reselect them, or clear the direction.", "部分来源已变化或未关联当前课题。请先关联、重选，或清空方向。").into();
            return;
        }
        match project::apply(cx, &mut self.review.draft) {
            Ok(()) => {
                self.review.applied();
                self.notice = tr!(
                    "Applied to this project · no request sent.",
                    "已应用到本课题 · 未发送请求。"
                )
                .into();
            }
            Err(error) => self.notice = error.to_string(),
        }
    }
}
