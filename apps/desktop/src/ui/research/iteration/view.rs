use super::{Desk, Issue, Iteration, Next, Purpose, active, logs};
use crate::ui::kit::{self, icons};
use egui::Ui;
use rd_core::{tr, trf};

impl Iteration {
    pub(super) fn panel(&mut self, ui: &mut Ui, cx: &Desk) -> Option<Next> {
        if !self.bound(cx) {
            return None;
        }
        if self.assessment.is_none()
            && self.progress.is_none()
            && self.follow.is_none()
            && self.check.is_none()
            && self.issue.is_none()
        {
            return None;
        }
        // Manual requests are collected only on this page. Only the opt-in path
        // may be consumed by the assistant's independent pending() poll.
        if self.follow.is_none()
            && let Some(next) = self.finish(cx)
        {
            return Some(next);
        }
        if self.eligible()
            && !self.measured()
            && self.follow.is_none()
            && self.check.is_none()
            && !matches!(self.issue, Some(Issue::Log | Issue::Stopped))
        {
            self.start(cx, ui.ctx(), Purpose::Inspect);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::icon(icons::FLASK));
            ui.label(kit::emphasis(tr!("Experiment results", "实验结果"), 16.));
            if let Some((done, total, paused)) = self.progress {
                let state = if paused {
                    tr!("Series paused", "批次已暂停")
                } else {
                    tr!("Series", "批次进度")
                };
                ui.weak(trf!("{state} · {done}/{total}", "{state} · {done}/{total}"));
            }
        });
        if let Some(a) = &self.assessment {
            if self.progress.is_some() {
                kit::muted(
                    ui,
                    tr!(
                        "Waiting for the complete series before comparing.",
                        "本批次尚未结束，暂不比较。"
                    ),
                );
            } else if self.measured()
                || (!self.eligible() && !matches!(self.issue, Some(Issue::Incomplete)))
            {
                ui.strong(&a.summary);
                kit::muted(ui, &a.reason);
            }
            if let Some(next) = self.actions(ui) {
                return Some(next);
            }
        } else {
            kit::muted(
                ui,
                tr!(
                    "No local runs yet. You can follow the next result without starting a run.",
                    "还没有本地运行。可以关注下次结果，不会启动实验。"
                ),
            );
        }
        if let Some(issue) = self.issue {
            ui.label(match issue {
                Issue::Log => tr!("A source row could not be verified. Check the logs for all seeds before comparing.", "无法核对全部指标行，请检查各个种子的日志后再比较。"),
                Issue::Stopped => tr!("Log check cancelled.", "已取消日志核对。"),
                Issue::Replaced => tr!("The run set changed. Select a result again.", "运行记录已变化，请重新选择结果。"),
                Issue::Incomplete => tr!("The series ended early. Review stopped; check the run logs.", "批次提前结束，已停止跟进。请检查运行日志。"),
            });
        }
        if self.check.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(tr!("Checking original log rows…", "正在核对原始日志行…"));
                if self.follow.is_none()
                    && kit::action(ui, icons::X, tr!("Cancel check", "取消核对")).clicked()
                {
                    self.stop();
                }
            });
        } else if self.follow.is_none() && self.measured() {
            self.handoff(ui, cx);
        } else if self.follow.is_none()
            && self.eligible()
            && kit::action(
                ui,
                icons::ARROW_COUNTER_CLOCKWISE,
                tr!("Recheck logs", "重新核对日志"),
            )
            .clicked()
        {
            self.start(cx, ui.ctx(), Purpose::Inspect);
        }
        self.follow_controls(ui);
        None
    }

    fn actions(&self, ui: &mut Ui) -> Option<Next> {
        let a = self.assessment.as_ref()?;
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::TERMINAL, tr!("Current log", "本次日志")).clicked() {
                return Some(Next::View(a.latest));
            }
            if let Some(parent) = a.parent
                && kit::action(ui, icons::TERMINAL, tr!("Parent log", "父实验日志")).clicked()
            {
                return Some(Next::View(parent));
            }
            if self.check.is_none() {
                for rollback in [false, true] {
                    let Some(id) = self.origin(rollback) else { continue };
                    let (glyph, label) = match (rollback, a.recommended == Some(id)) {
                        (true, true) => (icons::ARROW_COUNTER_CLOCKWISE, tr!("Branch from parent · suggested", "回到父实验分支 · 建议")),
                        (true, false) => (icons::ARROW_COUNTER_CLOCKWISE, tr!("Branch from parent", "回到父实验分支")),
                        (false, true) => (icons::GIT_BRANCH, tr!("Branch here · suggested", "从本次分支 · 建议")),
                        (false, false) => (icons::GIT_BRANCH, tr!("Branch here", "从本次分支")),
                    };
                    if kit::action(ui, glyph, label).on_hover_text(tr!(
                        "Open an editable child with this protocol. No files are restored and nothing runs.",
                        "继承该次协议，打开可编辑的子实验。不还原文件，也不启动运行。"
                    )).clicked() {
                        return self.branch(rollback);
                    }
                }
            }
            None
        }).inner
    }

    fn handoff(&mut self, ui: &mut Ui, cx: &Desk) {
        let Some(a) = &self.assessment else { return };
        let reviewed = self.reviewed.contains(&a.latest);
        let paired = a.parent.is_some();
        let mut selected = self.selected;
        let mut missing = false;
        ui.horizontal_wrapped(|ui| {
            for (index, source) in self.rows().into_iter().enumerate() {
                let Some(source) = source else { continue };
                let label = logs::label(source, index == 0);
                if let Some(item) = cx
                    .evidence
                    .iter()
                    .find(|e| e.verified && &e.source == source && !e.excerpt.trim().is_empty())
                {
                    let mut checked = selected[index] == Some(item.id);
                    ui.checkbox(&mut checked, trf!("{label} · cite", "{label} · 引用"));
                    selected[index] = checked.then_some(item.id);
                } else {
                    selected[index] = None;
                    ui.weak(trf!("{label} · unverified", "{label} · 待核验"));
                    missing = true;
                }
            }
        });
        self.selected = selected;
        if missing {
            kit::muted(
                ui,
                tr!(
                    "To cite a row, select it in the log and save it as verified evidence.",
                    "引用前，请在日志中选中指标行，核对后存为实测证据。"
                ),
            );
        }
        ui.horizontal_wrapped(|ui| {
            if reviewed {
                ui.weak(tr!("Review prepared", "已准备复盘"));
            } else {
                let label = if paired {
                    tr!("Review final pair", "复盘父子指标行")
                } else {
                    tr!("Review final row", "复盘最终指标行")
                };
                if kit::action(ui, icons::CHAT_CIRCLE_TEXT, label).clicked() {
                    self.start(cx, ui.ctx(), Purpose::Review);
                }
            }
            if selected.iter().any(Option::is_some)
                && kit::action(
                    ui,
                    icons::PENCIL_LINE,
                    tr!("Write with selection", "用勾选证据写作"),
                )
                .clicked()
            {
                self.start(cx, ui.ctx(), Purpose::Write);
            }
        });
    }

    fn follow_controls(&mut self, ui: &mut Ui) {
        if let Some(follow) = &self.follow {
            let paused = follow.paused;
            let waiting = follow.target.is_none();
            ui.horizontal_wrapped(|ui| {
                if paused {
                    ui.label(tr!("Review paused", "跟进已暂停"));
                    if kit::action(ui, icons::PLAY, tr!("Resume review", "继续跟进")).clicked()
                    {
                        self.resume();
                    }
                } else {
                    ui.label(if waiting {
                        tr!("Following the next result", "等待下次结果")
                    } else {
                        tr!("Following this run set", "跟进本组运行")
                    });
                    if kit::action(ui, icons::PAUSE, tr!("Pause review", "暂停跟进")).clicked()
                    {
                        self.pause();
                    }
                }
                if kit::action(ui, icons::STOP, tr!("Stop following", "取消跟进")).clicked() {
                    self.stop();
                }
            });
        } else if self.check.is_none() {
            let label = if self.progress.is_some() || self.latest().is_some_and(active) {
                tr!("Prepare one review when finished", "本组结束后准备一次复盘")
            } else {
                tr!(
                    "Prepare one review for the next result",
                    "下次出结果时准备一次复盘"
                )
            };
            let mut opt_in = false;
            if ui.checkbox(&mut opt_in, label).changed() && opt_in {
                self.follow_once(ui.ctx());
            }
        }
        if self.check.is_none() || self.follow.is_some() {
            kit::muted(
                ui,
                tr!(
                    "Review checks only the final row and its matched parent locally. Sending requires separate approval.",
                    "复盘只在本机核对最终指标行和匹配的父实验行。发送仍需另行确认。"
                ),
            );
        }
    }
}
