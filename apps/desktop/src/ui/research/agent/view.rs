//! One bounded canvas for the project and the narrower reader assistant.
use super::*;
use crate::ui::conversation::{starter, studio};
use egui::{Align, Layout, Rect, Sense, UiBuilder, vec2};

impl Chat {
    pub(in crate::ui::research) fn show(&mut self, ui: &mut Ui, cx: &mut Desk, question: &str) {
        if !cx.has_project() || self.binding != Some((cx.workspace_id, cx.project_id)) {
            return;
        }
        if let Some(id) = self.auto_source.take().filter(|_| !self.trail.is_open())
            && !self.local.as_ref().is_some_and(|tray| {
                tray.id == id && tray.preview_reference(cx, &self.input, self.thread)
            })
        {
            cx.follow_discussion(ui.ctx(), id);
        }
        let size = ui.available_size().min(ui.clip_rect().size());
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        let mut column = Rect::from_center_size(
            area.center(),
            vec2(area.width().min(studio::COLUMN), area.height()),
        );
        if column.height() > 370. {
            column.max.y -= 10.;
        }
        let mut canvas = ui.new_child(
            UiBuilder::new()
                .id_salt(("chat", self.thread))
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
        );
        canvas.shrink_clip_rect(column);
        if self.pending.is_some() {
            self.approval(&mut canvas, cx);
            return;
        }
        // Showing rechecks the open turn's authority every frame: membership,
        // pins, titles, shas, keys and active scope must still hold.
        if self.trail.has_preview() {
            let authorized = self.trail.current_view()
                || self
                    .trail
                    .active_turn()
                    .and_then(|i| self.turns.get(&i))
                    .is_some_and(|mark| {
                        mark.trail
                            .as_ref()
                            .is_some_and(|snapshot| snapshot.still_authorized(cx))
                            && self.trail.is_turn_graph(&mark.trail_edges)
                            && crate::ui::conversation::trail::sources_current(
                                cx,
                                &mark.trail_edges,
                            )
                    });
            self.trail.authorize(cx, self.thread, authorized);
        }
        let mut side = self.trail.split(&mut canvas, cx, self.thread);
        let mut canvas = side.as_mut().unwrap_or(&mut canvas);
        let empty_start = self.history.is_empty()
            && self.queued.is_empty()
            && self.local.is_none()
            && self.worker.is_none()
            && self.proposal.is_none();
        if empty_start && starter::launch_fits(&canvas) {
            let caption = question
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("");
            starter::launch(
                &mut canvas,
                tr!("What should we explore?", "这次想研究什么？"),
                caption,
                |ui| {
                    self.composer(ui, cx, column.height());
                    if !self.error.is_empty() {
                        ui.colored_label(ui.visuals().warn_fg_color, &self.error);
                    }
                    if self.has_draft() {
                        starter::draft_hint(ui);
                    }
                },
            );
            return;
        }
        if self.worker.is_some() || self.proposal.is_none() {
            studio::dock(&mut canvas, "project-composer", |ui| {
                if self.worker.is_some() {
                    studio::input_frame(ui, false).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            ui.label(if self.task.is_some() {
                                tr!("Waiting for reply…", "等待回复…")
                            } else {
                                tr!("Preparing sources…", "正在整理材料…")
                            });
                            if kit::action(ui, icons::STOP, tr!("Stop", "停止")).clicked() {
                                self.stop(cx);
                            }
                        });
                    });
                } else {
                    self.composer(ui, cx, column.height());
                }
            });
        }
        let fixed_lookup =
            self.local.is_some() && !self.busy() && canvas.available_height() >= 175.;
        if fixed_lookup {
            self.lookup_header(&mut canvas, cx);
        }
        let room = canvas.available_height();
        ScrollArea::vertical()
            .id_salt(("dialogue", self.thread, empty_start))
            .stick_to_bottom(
                !empty_start
                    && self.local.is_none()
                    && (cx.paired.is_none() || self.worker.is_some()),
            )
            .min_scrolled_height(0.)
            .auto_shrink([false, false])
            .show(&mut canvas, |ui| {
                if empty_start {
                    let subtitle = if !question.trim().is_empty() && !self.has_draft() {
                        question.lines().next().unwrap_or("")
                    } else {
                        ""
                    };
                    let title = if ui.available_width() < 410. {
                        tr!("Project chat", "课题对话")
                    } else {
                        tr!("What should we explore?", "这次想研究什么？")
                    };
                    starter::hero(ui, title, subtitle, room);
                } else {
                    self.transcript(ui, cx);
                    if self.local.is_some() && !self.busy() {
                        if !fixed_lookup {
                            self.lookup_header(ui, cx);
                        }
                        self.lookup_view(ui, cx);
                    }
                    if self.worker.is_some() && !self.input.query.is_empty() {
                        studio::user_message(ui, &self.input.query);
                    }
                    if self.busy() {
                        self.waiting_questions(ui);
                    }
                }
                if !self.error.is_empty() {
                    ui.colored_label(ui.visuals().warn_fg_color, &self.error);
                }
                ui.add_space(15.);
            });
    }

    fn approval(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(pending) = &self.pending else {
            return;
        };
        // A long question or CLI manifest must not put cancellation below the fold.
        let back = if self.local.is_some() {
            tr!("Adjust sources", "调整参考资料")
        } else {
            tr!("Cancel request", "取消请求")
        };
        let cancel = kit::action(ui, icons::ARROW_LEFT, back).clicked();
        if !self.queued.is_empty() {
            let n = self.queued.len();
            ui.strong(trf!(
                "Reviewing the earlier request · {n} queued",
                "正在核对先前的请求 · 另有 {n} 条待提问"
            ));
        }
        let decision = if cancel {
            Some(Decision::Reject)
        } else {
            ScrollArea::vertical()
                .id_salt(("review-chat", pending.id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.push_id(pending.id, |ui| pending.show(ui, cx)).inner
                })
                .inner
        };
        if let Some(choice) = decision
            && let Err(error) = self.decide(ui.ctx(), cx, choice)
        {
            self.stop(cx);
            self.error = error.to_string();
        }
    }
}
