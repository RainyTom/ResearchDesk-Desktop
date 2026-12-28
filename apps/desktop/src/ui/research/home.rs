//! A project has many possible next actions, not a prescribed research sequence.
mod decision;
#[cfg(test)]
mod decision_tests;
mod surfaces;

use super::{iteration::Next, *};
use crate::desk::PaperInfo;
use crate::flow::research::chronicle::Kind;
use decision::Aim;
use rd_lab::Run;

// Keep a rejected paste local to the editor. A later save of unrelated settings must not
// carry the invalid value into the project journal or into a request draft.
pub(super) struct Brief {
    scenario: String,
    question: String,
    metric: String,
}

impl Brief {
    fn from_project(project: &Project) -> Self {
        Self {
            scenario: project.scenario.clone(),
            question: project.question.clone(),
            metric: project.metric.clone(),
        }
    }

    fn publish(&self, project: &mut Project) -> Result<()> {
        for field in [&self.scenario, &self.question, &self.metric] {
            rd_research::protect_secrets(field)?;
        }
        project.scenario.clone_from(&self.scenario);
        project.question.clone_from(&self.question);
        project.metric.clone_from(&self.metric);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_brief_does_not_enter_a_later_project_update() {
        let mut project = Project {
            question: "Original".into(),
            ..Default::default()
        };
        let mut draft = Brief::from_project(&project);
        draft.question = "Changed".into();
        draft.scenario = "api_key=not-a-real-key".into();
        assert!(draft.publish(&mut project).is_err());
        project.local = true;
        assert!(project.check_brief().is_ok());
        assert_eq!(project.question, "Original");
        assert!(project.scenario.is_empty());
    }
}

impl Panel {
    pub(crate) fn observe_trials(
        &mut self,
        cx: &Desk,
        runs: &[Arc<Run>],
        progress: Option<(usize, usize, bool)>,
    ) {
        if self.binding != Some((cx.workspace_id, cx.project_id)) {
            return;
        }
        if self.iteration.observe(cx, runs, progress) {
            self.followup = None;
        }
        if self.iteration.armed() && self.followup.is_none() {
            self.followup = self.iteration.pending(cx);
        }
    }

    pub(super) fn new_discussion(
        &mut self,
        cx: &mut Desk,
        query: String,
        sources: Vec<Evidence>,
    ) -> Result<()> {
        if !cx.has_project() || self.binding != Some((cx.workspace_id, cx.project_id)) {
            return Err(stale());
        }
        if self.chats.active.awaiting_decision() {
            return Err(DeskError::Conflict(
                tr!(
                    "Review or cancel the open chat request first.",
                    "请先处理待核对的对话请求。"
                )
                .into(),
            ));
        }
        self.chats.new_chat(cx);
        self.chats.active.seed(query, sources);
        self.open(cx, Page::Chat);
        Ok(())
    }

    fn review_papers(&mut self, cx: &mut Desk, ids: Vec<PaperId>) -> Result<()> {
        if ids.is_empty()
            || ids.iter().any(|id| {
                !cx.papers
                    .iter()
                    .any(|p| p.id == *id && p.projects.contains(&cx.project_id))
            })
        {
            return Err(stale());
        }
        let query = if ids.len() == 1 {
            tr!(
                "Which claim in this paper is worth testing for our project? Distinguish what the publication record says from what needs checking in the paper.",
                "这篇论文里的哪条判断值得在本课题中验证？请区分题录能说明的内容和仍需核对原文的地方。"
            )
        } else {
            tr!(
                "Where do these papers agree or differ, and which comparison should we test first? Distinguish concrete evidence from publication metadata.",
                "这些论文的结论有哪些异同？最值得先做哪个对照？请区分原文证据与题录线索。"
            )
        };
        self.new_discussion(cx, query.into(), vec![])?;
        self.chats.active.attach_papers(ids);
        Ok(())
    }

    pub(super) fn literature(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if let Some(ids) = self.watch.show(
            ui,
            cx,
            self.documents.book.topic(&self.board.prefs.question),
        ) && let Err(error) = self.review_papers(cx, ids)
        {
            self.issue(cx, error);
        }
    }

    fn handoff_result(&mut self, cx: &mut Desk, next: Next) {
        match next {
            Next::View(id) | Next::Improve { parent: id, .. } => {
                let objective = match next {
                    Next::Improve { objective, .. } => Some(objective),
                    _ => None,
                };
                cx.emit(Intent::ResearchRun {
                    workspace: cx.workspace_id,
                    project: cx.project_id,
                    id,
                    objective,
                });
            }
            Next::Review { query, sources } => {
                if self.chats.active.awaiting_decision() {
                    self.followup = Some(Next::Review { query, sources });
                    cx.status(tr!(
                        "Finish the open chat review first. This result is waiting in Overview.",
                        "请先处理待核对的对话请求，复盘已保留在课题总览。"
                    ));
                } else if let Err(error) = self.new_discussion(cx, query, sources) {
                    self.issue(cx, error);
                }
            }
            Next::Write(evidence) => {
                if evidence.is_empty()
                    || evidence.iter().any(|e| {
                        !e.verified
                            || !matches!(e.source, Source::Run { .. })
                            || !cx.evidence.contains(e)
                    })
                {
                    self.issue(cx, stale());
                    return;
                }
                let query = tr!(
                    "Draft a results paragraph grounded only in these verified lines. Cite the exact current source tokens. State the protocol and uncertainties; avoid cross-protocol gains.",
                    "仅根据所选已核验的日志行起草结果段落，逐项引用本轮出处，说明评测口径与证据缺口。不可比时不写提升幅度。"
                );
                if let Err(error) = self.new_discussion(cx, query.into(), evidence) {
                    self.issue(cx, error);
                } else {
                    self.chats.active.start_for(Goal::Writing);
                }
            }
        }
    }

    pub(super) fn ready_review(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.followup.is_some()
            && kit::action(ui, icons::FLASK, tr!("Review result", "查看复盘草稿")).clicked()
            && let Some(next) = self.followup.take()
        {
            self.handoff_result(cx, next);
        }
    }

    pub(super) fn home(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let papers = ProjectPapers::from_desk(cx);
        let unread = self.watch.unread();
        let aim = self.next_move(papers.count, unread, cx.focus.limit());
        let mut go = None;
        ui.push_id(("project-overview", cx.workspace_id, cx.project_id), |ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            self.masthead(ui, cx, &mut go);
            ui.add_space(10.);
            surfaces::pair(ui, |ui, first| {
                if first {
                    self.decision_card(ui, cx, &papers, unread, aim, &mut go);
                } else {
                    self.trail_card(ui, cx, &papers, aim, &mut go);
                }
            });
            ui.add_space(8.);
            self.comparisons(ui, cx, &mut go);
            self.workspace_links(ui, papers.count, unread, cx.focus.limit(), aim, &mut go);
        });
        if let Some(go) = go {
            self.go_home_link(ui.ctx(), cx, aim, go);
            return;
        }
        if let Some(next) = self.iteration.show(ui, cx) {
            self.handoff_result(cx, next);
        }
        ui.add_space(12.);
    }

    fn go_home_link(&mut self, ctx: &egui::Context, cx: &mut Desk, aim: Aim, go: Go) {
        match go {
            Go::Next => self.take_next(ctx, cx, aim),
            Go::Page(Page::Trajectory) => self.open_trajectory_workspace(cx),
            Go::Page(page) => self.open(cx, page),
            Go::Graph { solutions } => {
                self.documents.solutions = solutions;
                self.open(cx, Page::Versions);
            }
            Go::Revision(id) => self.open_revision(cx, id),
            Go::Version(id) => {
                if let Err(error) = self.versions.focus_node(id) {
                    self.issue(cx, error);
                    return;
                }
                self.documents.solutions = true;
                self.open(cx, Page::Versions);
            }
            Go::Source(source) => cx.open_source(source),
            Go::DiscussUpdates => self.take_next(ctx, cx, Aim::Updates),
            Go::Workspace(section) => cx.emit(Intent::Navigate(section)),
        }
    }

    pub(super) fn project_brief(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::emphasis(tr!("Project brief", "课题概况"), 17.));
            if kit::action(ui, icons::SPARKLE, tr!("Warm Start", "Warm Start 引导")).clicked() {
                self.begin_warm_start(ui.ctx(), cx, String::new());
            }
            if kit::action(ui, icons::SLIDERS, tr!("Research Context", "研究上下文")).clicked()
            {
                self.open_standing_editor(cx);
            }
            if kit::action(
                ui,
                icons::FLOW_ARROW,
                tr!("Research trajectory", "研究轨迹"),
            )
            .clicked()
            {
                self.open_trajectory_workspace(cx);
            }
        });
        let mut changed = false;
        let mut revise = None;
        let ready = self.documents.book.ready();
        let mut field = |ui: &mut Ui, kind: Kind, value: &mut String, hint: &str| {
            let label = kind.label();
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::emphasis(label, 14.));
                if ready
                    && !value.trim().is_empty()
                    && ui
                        .small_button(tr!("Record revision", "记录版本"))
                        .clicked()
                {
                    revise = Some((kind, value.clone()));
                }
            });
            changed |= ui
                .add(
                    TextEdit::multiline(value)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint),
                )
                .accessible_name(label)
                .changed();
        };
        let prefs = self
            .brief
            .get_or_insert_with(|| Brief::from_project(&self.board.prefs));
        let background = tr!(
            "Workload, users and practical limits",
            "业务场景、负载和资源边界，保存在本机"
        );
        let question = tr!("Which uncertainty matters right now?", "当前最想弄清的事");
        if ui.available_width() >= 640. {
            ui.columns(2, |cols| {
                field(
                    &mut cols[0],
                    Kind::Background,
                    &mut prefs.scenario,
                    background,
                );
                field(&mut cols[1], Kind::Question, &mut prefs.question, question);
            });
        } else {
            field(ui, Kind::Background, &mut prefs.scenario, background);
            field(ui, Kind::Question, &mut prefs.question, question);
        }
        let metric = tr!("Primary metric and constraints", "主指标与约束");
        ui.label(kit::emphasis(metric, 14.));
        changed |= ui
            .add(
                TextEdit::singleline(&mut prefs.metric)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr!(
                        "Metric, unit, direction and comparison protocol",
                        "指标、单位、方向、数据范围与评测口径"
                    )),
            )
            .accessible_name(metric)
            .changed();
        if changed {
            let safe = prefs.publish(&mut self.board.prefs);
            if let Err(error) = safe {
                self.issue(cx, error);
            } else {
                let snapshot = self.board.prefs.clone();
                self.store(cx, Persist::Project(snapshot));
            }
        }
        if let Some((kind, body)) = revise {
            if let Err(e) = rd_research::protect_secrets(&body) {
                self.issue(cx, e);
            } else {
                self.edit_subject(cx, kind, &body);
            }
        }
    }
}

/// Only the first title is needed to draw the board. Collect IDs only on a discussion click.
struct ProjectPapers<'a> {
    first: Option<&'a PaperInfo>,
    count: usize,
}

impl<'a> ProjectPapers<'a> {
    fn from_desk(cx: &'a Desk) -> Self {
        let mut linked = cx
            .papers
            .iter()
            .filter(|p| p.projects.contains(&cx.project_id));
        let first = linked.next();
        Self {
            first,
            count: usize::from(first.is_some()) + linked.count(),
        }
    }
}

enum Go {
    Next,
    Page(Page),
    Graph { solutions: bool },
    Revision(uuid::Uuid),
    Version(uuid::Uuid),
    Source(Source),
    DiscussUpdates,
    Workspace(Section),
}
