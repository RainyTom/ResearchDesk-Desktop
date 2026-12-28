use super::*;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Aim {
    ChatReview,
    Task(usize),
    Result,
    WarmReview,
    BlockedRun,
    ChatIssue,
    Updates,
    PickUpdates,
    Papers,
    PickPapers,
    Continue,
    Question,
    WarmStart,
}

struct Prompt<'a> {
    heading: &'static str,
    subject: Cow<'a, str>,
    icon: &'static str,
    action: &'static str,
}

impl Panel {
    pub(super) fn next_move(&self, linked: usize, unread: usize, limit: usize) -> Aim {
        if self.chats.active.awaiting_decision() {
            return Aim::ChatReview;
        }
        if let Some(i) = self
            .board
            .records
            .iter()
            .rposition(|r| r.awaiting_import() || r.task.state == TaskState::AwaitingUser)
        {
            return Aim::Task(i);
        }
        if self.followup.is_some() {
            return Aim::Result;
        }
        if self.warm_start.active
            && !self.warm_start.applied
            && (self.warm_start.plan.is_some() || self.warm_start.editing)
        {
            return Aim::WarmReview;
        }
        // A past failure is history once a newer task exists. An outstanding approval is not.
        if let Some((i, r)) = self.board.records.iter().enumerate().next_back()
            && matches!(r.task.state, TaskState::Failed | TaskState::Interrupted)
        {
            return Aim::Task(i);
        }
        if self.iteration.blocked_result() {
            return Aim::BlockedRun;
        }
        if !self.chats.active.error_text().is_empty() {
            return Aim::ChatIssue;
        }
        if self.chats.active.busy() {
            return Aim::Continue;
        }
        if unread > 0 {
            return if unread <= limit {
                Aim::Updates
            } else {
                Aim::PickUpdates
            };
        }
        if self.chats.active.has_draft_public() {
            return Aim::Continue;
        }
        if linked > 0 {
            return if linked <= limit {
                Aim::Papers
            } else {
                Aim::PickPapers
            };
        }
        if let Some((i, r)) = self.board.records.iter().enumerate().next_back()
            && matches!(r.task.state, TaskState::Ready | TaskState::Working)
        {
            return Aim::Task(i);
        }
        if self.warm_start.active || self.chats.active.last_answer_text().is_some() {
            Aim::Continue
        } else if !self
            .documents
            .book
            .topic(&self.board.prefs.question)
            .trim()
            .is_empty()
        {
            Aim::Question
        } else {
            Aim::WarmStart
        }
    }

    fn prompt<'a>(
        &'a self,
        cx: &'a Desk,
        papers: &ProjectPapers<'a>,
        unread: usize,
        aim: Aim,
    ) -> Prompt<'a> {
        let topic = self.documents.book.topic(&self.board.prefs.question).trim();
        let subject = if topic.is_empty() {
            cx.project_name.as_str()
        } else {
            topic
        };
        let (heading, subject, icon, action) = match aim {
            Aim::Task(i) => {
                let task = &self.board.records[i];
                let (heading, action) = if task.awaiting_import() {
                    (
                        tr!("Check the returned reply", "核对外部会话的回传"),
                        tr!("Review import", "核对回传"),
                    )
                } else {
                    match task.task.state {
                        TaskState::Failed | TaskState::Interrupted => (
                            tr!("Find where this task stopped", "查看任务停在哪一步"),
                            tr!("Inspect task", "查看受阻任务"),
                        ),
                        TaskState::AwaitingUser => (
                            tr!("Decide how this task proceeds", "决定这项任务如何继续"),
                            tr!("Review task", "审阅任务"),
                        ),
                        _ => (
                            tr!("Pick up the current task", "跟进当前任务"),
                            tr!("Open task", "打开任务"),
                        ),
                    }
                };
                (heading, tasks::title(task), icons::KANBAN, action)
            }
            Aim::ChatReview => (
                tr!("Review the open chat request", "核对待处理的对话请求"),
                subject.into(),
                icons::CHAT_CIRCLE_TEXT,
                tr!("Review request", "审阅请求"),
            ),
            Aim::ChatIssue => (
                tr!("Check the interrupted chat", "查看未完成的对话"),
                self.chats.active.error_text().into(),
                icons::WARNING,
                tr!("Inspect chat", "查看对话"),
            ),
            Aim::Result | Aim::BlockedRun => {
                let run = self
                    .iteration
                    .latest()
                    .map_or(subject, |r| r.experiment.hypothesis.as_str());
                if aim == Aim::Result {
                    (
                        tr!("Review the experiment result", "复盘本次实验结果"),
                        run.into(),
                        icons::FLASK,
                        tr!("Review result", "查看复盘草稿"),
                    )
                } else {
                    (
                        tr!("Inspect the run before comparing", "先核对运行，再比较结果"),
                        run.into(),
                        icons::TERMINAL,
                        tr!("Inspect run", "检查运行"),
                    )
                }
            }
            Aim::WarmReview => (
                tr!("Review the proposed research plan", "核对课题启动方案"),
                self.warm_start
                    .plan
                    .as_ref()
                    .map_or(subject, |p| p.problem.as_str())
                    .into(),
                icons::SPARKLE,
                tr!("Review Warm Start", "查看启动草案"),
            ),
            Aim::Papers | Aim::Updates | Aim::PickPapers | Aim::PickUpdates => {
                let updates = matches!(aim, Aim::Updates | Aim::PickUpdates);
                let count = if updates { unread } else { papers.count };
                let first = if !updates || count == papers.count {
                    papers.first
                } else if count == 1 {
                    // The sole unread title need not be the first linked paper.
                    self.watch.linked_updates().first().and_then(|id| {
                        cx.papers
                            .iter()
                            .find(|p| p.id == *id && p.projects.contains(&cx.project_id))
                    })
                } else {
                    None
                };
                let reference = match first {
                    Some(p) if count == 1 => Cow::Borrowed(p.title.as_str()),
                    Some(p) => Cow::Owned(trf!(
                        "{}  ·  +{} more",
                        "{}  ·  另 {} 篇",
                        p.title,
                        count - 1
                    )),
                    None => Cow::Owned(trf!(
                        "{count} literature updates · {subject}",
                        "{count} 条文献动态 · {subject}"
                    )),
                };
                let (heading, action) = match aim {
                    Aim::PickPapers | Aim::PickUpdates => (
                        tr!(
                            "Choose papers for a focused comparison",
                            "选几篇论文，做一次有针对性的对照"
                        ),
                        tr!("Choose papers", "选择讨论范围"),
                    ),
                    Aim::Updates if count == 1 => (
                        tr!(
                            "Which claim is worth testing?",
                            "这篇论文里，哪条判断值得验证？"
                        ),
                        tr!("Discuss updates", "讨论新文献"),
                    ),
                    Aim::Updates => (
                        tr!(
                            "What changes across these papers?",
                            "这些文献会改变哪个判断？"
                        ),
                        tr!("Discuss updates", "讨论新文献"),
                    ),
                    _ if count == 1 => (
                        tr!(
                            "Which claim is worth testing?",
                            "这篇论文里，哪条判断值得验证？"
                        ),
                        tr!("Discuss paper", "讨论论文"),
                    ),
                    _ => (
                        tr!(
                            "Where do these papers disagree?",
                            "这些论文在哪个问题上有分歧？"
                        ),
                        tr!("Compare papers", "比较文献"),
                    ),
                };
                (heading, reference, icons::BOOK_OPEN, action)
            }
            Aim::Continue => (
                tr!("Continue the current discussion", "接着讨论当前问题"),
                subject.into(),
                icons::CHAT_CIRCLE_TEXT,
                tr!("Continue chat", "继续对话"),
            ),
            Aim::Question => (
                tr!("How could we test this question?", "怎样验证这个研究问题？"),
                subject.into(),
                icons::LIGHTBULB,
                tr!("Discuss question", "讨论研究问题"),
            ),
            Aim::WarmStart => (
                tr!("Set a question to investigate", "确定要研究的第一个问题"),
                subject.into(),
                icons::SPARKLE,
                tr!("Warm Start", "Warm Start 引导"),
            ),
        };
        Prompt {
            heading,
            subject,
            icon,
            action,
        }
    }

    pub(super) fn decision_card(
        &self,
        ui: &mut Ui,
        cx: &Desk,
        papers: &ProjectPapers<'_>,
        unread: usize,
        aim: Aim,
        go: &mut Option<Go>,
    ) {
        let prompt = self.prompt(cx, papers, unread, aim);
        let accent = if matches!(aim, Aim::ChatReview | Aim::ChatIssue | Aim::BlockedRun)
            || matches!(aim, Aim::Task(i) if matches!(self.board.records[i].task.state, TaskState::AwaitingUser | TaskState::Failed | TaskState::Interrupted) || self.board.records[i].awaiting_import())
        {
            ui.visuals().warn_fg_color
        } else {
            ui.visuals().hyperlink_color
        };
        let fill = ui
            .visuals()
            .panel_fill
            .lerp_to_gamma(accent, if ui.visuals().dark_mode { 0.09 } else { 0.055 });
        let frame = surfaces::frame(ui, fill, 18);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                surfaces::stamp(ui, icons::SIGNPOST, accent, 26.);
                ui.label(kit::emphasis(tr!("Next decision", "下一步决策"), 13.).color(accent));
            });
            ui.add_space(9.);
            ui.add(egui::Label::new(kit::emphasis(prompt.heading, 24.)).wrap());
            ui.add_space(4.);
            let subject = prompt.subject.as_ref();
            ui.horizontal_top(|ui| {
                ui.label(kit::icon(prompt.icon).size(17.).color(accent));
                surfaces::caption(ui, subject, egui::RichText::new(subject).size(15.), 3);
            });
            ui.add_space(11.);
            if kit::primary(ui, icons::ARROW_RIGHT, prompt.action).clicked() {
                *go = Some(Go::Next);
            }
        });
    }

    pub(super) fn take_next(&mut self, ctx: &egui::Context, cx: &mut Desk, aim: Aim) {
        match aim {
            Aim::Task(i) => {
                self.select_task(self.board.records[i].task.id);
                self.open(cx, Page::Tasks);
            }
            Aim::Result => {
                if let Some(next) = self.followup.take() {
                    self.handoff_result(cx, next);
                }
            }
            Aim::BlockedRun => {
                if let Some(run) = self.iteration.latest() {
                    self.handoff_result(cx, Next::View(run.id));
                }
            }
            Aim::WarmReview => {
                self.warm_start.expanded = true;
                self.open(cx, Page::Chat);
            }
            Aim::WarmStart => self.begin_warm_start(ctx, cx, String::new()),
            Aim::ChatReview | Aim::ChatIssue | Aim::Continue => self.open(cx, Page::Chat),
            Aim::Question => {
                let question = self
                    .documents
                    .book
                    .topic(&self.board.prefs.question)
                    .to_owned();
                if let Err(error) = self.new_discussion(cx, question, Vec::new()) {
                    self.issue(cx, error);
                }
            }
            Aim::PickUpdates | Aim::PickPapers => self.open(cx, Page::Watch),
            Aim::Updates | Aim::Papers => {
                let ids = if aim == Aim::Updates {
                    self.watch.linked_updates()
                } else {
                    cx.papers
                        .iter()
                        .filter(|p| p.projects.contains(&cx.project_id))
                        .map(|p| p.id)
                        .collect()
                };
                if let Err(error) = self.review_papers(cx, ids) {
                    self.issue(cx, error);
                }
            }
        }
    }
}
