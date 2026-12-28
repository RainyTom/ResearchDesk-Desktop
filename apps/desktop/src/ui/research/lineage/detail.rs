use super::{Action, Book, Desk, Node, Outcome, Projection, graph, icons, kit, outcome};
use crate::ui::{conversation::rich, diff, source};
use egui::{Frame, Label, RichText, Ui};
use rd_core::{tr, trf};
use time::OffsetDateTime;

#[derive(Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Document,
    Changes,
    Links,
}

#[derive(Default)]
pub(super) struct Detail {
    tab: Tab,
    compare: usize,
    merging: bool,
    markdown: bool,
}

impl Detail {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        book: &Book,
        graph: &Projection,
        jump: &mut Option<usize>,
    ) -> Option<Action> {
        let index = graph.current();
        let node = &book.nodes[index];
        heading(ui, book, node, index);
        if node.text.outcome != Outcome::Failed {
            let offshoots = graph::failed_offshoots(book, node);
            if !offshoots.is_empty() {
                kit::muted(
                    ui,
                    tr!(
                        "Failed branches kept as cautions, not on the current path:",
                        "失败分支保留为参照，不在当前路径上：",
                    ),
                );
                ui.horizontal_wrapped(|ui| {
                    for &offshoot in &offshoots {
                        if revision_link(ui, book, offshoot) {
                            *jump = Some(offshoot);
                        }
                    }
                });
            }
        }
        let mut command = self.actions(ui, book, graph, node);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Document, tr!("Document", "文档"));
            if !node.parents.is_empty() {
                ui.selectable_value(&mut self.tab, Tab::Changes, tr!("Changes", "版本差异"));
            }
            ui.selectable_value(&mut self.tab, Tab::Links, tr!("Links", "关联与出处"));
            if self.tab == Tab::Document {
                ui.checkbox(&mut self.markdown, tr!("Markdown source", "Markdown 源文"));
            }
        });
        ui.add_space(4.);
        match self.tab {
            Tab::Document => document(ui, node, self.markdown),
            Tab::Changes => self.changes(ui, book, graph, node, jump),
            Tab::Links => {
                if let Some(action) = links(ui, cx, book, graph, node, jump) {
                    command = Some(action);
                }
            }
        }
        ui.add_space(12.);
        command
    }

    fn actions(
        &mut self,
        ui: &mut Ui,
        book: &Book,
        graph: &Projection,
        node: &Node,
    ) -> Option<Action> {
        let mut command = None;
        let kind = node.text.kind;
        let adopted = book.adopted(kind) == Some(node.id);
        let working = book.head(kind) == Some(node.id);
        let failed = node.text.outcome == Outcome::Failed;
        if failed {
            // A stale toggle must never surface merge targets for a failed revision.
            self.merging = false;
        }
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            if failed {
                // A failure is a caution beside current work, never a continuation point.
                if kit::primary(ui, icons::WARNING, tr!("Use as caution", "作为失败参照"))
                    .on_hover_text(tr!(
                        "Fill a chat draft that keeps this failure beside the current work. Nothing is sent, adopted, branched or rerun.",
                        "把这次失败带入对话草稿，置于当前工作之旁；不发送、不采用、不分支、不重跑。",
                    ))
                    .clicked()
                {
                    command = Some(Action::Caution(node.id));
                }
            } else {
                if kit::primary(ui, icons::CHAT_CIRCLE_TEXT, tr!("Continue from here", "从这里继续"))
                    .on_hover_text(tr!("Prepare a new chat draft without sending.", "带入新的对话草稿，不自动发送。"))
                    .clicked()
                {
                    command = Some(Action::Continue(node.id));
                }
                if kit::action(ui, icons::GIT_BRANCH, tr!("Branch", "新建分支")).clicked() {
                    command = Some(Action::Branch(node.id));
                }
            }
            if kit::action(ui, icons::SIGNPOST, tr!("Steer on trajectory", "在轨迹中分析/干预"))
                .on_hover_text(tr!(
                    "Open this research point in the Agent research trajectory to analyze causes or steer the AI.",
                    "在研究轨迹中打开该研究点，分析成败原因或给 AI 下达环节干预。",
                ))
                .clicked()
            {
                command = Some(Action::Steer(node.id));
            }
            if !failed
                && !graph.candidates.is_empty()
                && kit::action(ui, icons::ARROWS_MERGE, tr!("Merge…", "合并分支…")).clicked()
            {
                self.merging = !self.merging;
            }
            if !failed && node.can_adopt() && !(adopted && working) {
                let label = if adopted { tr!("Restore as working", "恢复为工作版") } else { tr!("Adopt", "采用此版") };
                if kit::action(ui, icons::CHECK, label)
                    .on_hover_text(tr!("Use this revision as both working and adopted. Later revisions remain in history.", "将工作版和采用版切换到此版本，保留后续历史。"))
                    .clicked()
                {
                    command = Some(Action::Adopt(node.id));
                }
            }
            if adopted && !failed {
                let label = if book.summary(kind).is_empty() {
                    tr!("Share summary…", "共享摘要…")
                } else {
                    tr!("Manage sharing…", "管理共享…")
                };
                if kit::action(ui, icons::LINK, label).clicked() {
                    command = Some(Action::Share(node.id));
                }
            }
        });
        if failed {
            kit::muted(
                ui,
                tr!(
                    "This revision is recorded as failed and stays inspectable here. Continue from the current working revision instead of branching from or rewinding to it.",
                    "此修订已记录为失败，仅在此保留查阅。请从当前工作修订继续，不要在此分支或回退到此版本。",
                ),
            );
        }
        if !failed && self.merging && !graph.candidates.is_empty() {
            kit::section(
                ui,
                tr!(
                    "Choose another branch tip for the draft",
                    "选择要合并到草稿的另一条分支末端"
                ),
            );
            for &other in &graph.candidates {
                if revision_link(ui, book, other) {
                    command = Some(Action::Merge(node.id, book.nodes[other].id));
                    self.merging = false;
                }
            }
        }
        command
    }

    fn changes(
        &mut self,
        ui: &mut Ui,
        book: &Book,
        graph: &Projection,
        node: &Node,
        jump: &mut Option<usize>,
    ) {
        if node.parents.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (i, id) in node.parents.iter().enumerate() {
                    let serial = graph.index[id] + 1;
                    ui.selectable_value(
                        &mut self.compare,
                        i,
                        trf!("Parent #{serial}", "父版本 #{serial}"),
                    );
                }
            });
        }
        let parent = graph.index[&node.parents[self.compare]];
        if revision_link(ui, book, parent) {
            *jump = Some(parent);
        }
        let before = &book.nodes[parent].text;
        let after = &node.text;
        kit::muted(
            ui,
            tr!("− Parent    + This revision", "− 父版本    + 此版本"),
        );
        // Reuse the shared exact-line FrameCache and its selectable, wrapped hunks.
        // Stacking avoids using the proposal editor's Current/Proposed column labels.
        ui.push_id(node.parents[self.compare], |ui| {
            ui.set_max_width(ui.available_width().min(468.));
            diff::preview(ui, &before.body, &after.body);
            for (label, old, new) in [
                (
                    tr!("Title", "标题"),
                    before.title.as_str(),
                    after.title.as_str(),
                ),
                (tr!("Trigger", "触发因素"), &before.trigger, &after.trigger),
                (
                    tr!("Motivation", "动机"),
                    &before.motivation,
                    &after.motivation,
                ),
                (
                    tr!("Recorded judgment", "记录的判断"),
                    outcome(before.outcome),
                    outcome(after.outcome),
                ),
                (tr!("Reason", "判断理由"), &before.reason, &after.reason),
            ] {
                if old != new {
                    kit::section(ui, label);
                    ui.push_id(label, |ui| diff::preview(ui, old, new));
                }
            }
        });
    }
}

fn heading(ui: &mut Ui, book: &Book, node: &Node, index: usize) {
    let kind = node.text.kind.label();
    let serial = index + 1;
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(ui.visuals().hyperlink_color, format!("#{serial} · {kind}"));
        let status = graph::state(book, node);
        if !status.is_empty() {
            ui.strong(status);
        }
        let color = if node.text.outcome == Outcome::Failed {
            ui.visuals().warn_fg_color
        } else {
            ui.visuals().text_color()
        };
        ui.colored_label(color, graph::judgment(node));
    });
    ui.add(
        Label::new(kit::emphasis(&node.text.title, 20.))
            .wrap()
            .selectable(true),
    );
    ui.horizontal_wrapped(|ui| {
        if let Some(origin) = &node.origin {
            kit::muted(ui, &trf!("AI draft · {}", "AI 草稿 · {}", origin.model));
        } else {
            kit::muted(ui, tr!("Written by you", "手动记录"));
        }
        if let Ok(date) = OffsetDateTime::from_unix_timestamp(node.unix_seconds) {
            kit::muted(
                ui,
                &format!(
                    "{} {:02}:{:02}:{:02} UTC",
                    date.date(),
                    date.hour(),
                    date.minute(),
                    date.second()
                ),
            );
        }
    });
    if node.conflict {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            tr!(
                "Forked from an earlier revision because the working document changed.",
                "生成期间工作版发生变化，本次修订从旧版分叉。"
            ),
        );
    }
}

fn document(ui: &mut Ui, node: &Node, markdown: bool) {
    let text = &node.text;
    let fields = [
        (tr!("Trigger", "触发因素"), &text.trigger),
        (tr!("Motivation", "动机"), &text.motivation),
        (
            match text.outcome {
                Outcome::Succeeded => tr!("Why it worked", "成功原因"),
                Outcome::Failed => tr!("Why it failed", "失败原因"),
                Outcome::Undecided => tr!("Reasoning", "判断理由"),
            },
            &text.reason,
        ),
    ];
    if fields.iter().any(|(_, value)| !value.is_empty()) {
        Frame::NONE
            .inner_margin(10)
            .corner_radius(8)
            .fill(ui.visuals().faint_bg_color)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                for (label, value) in fields {
                    if !value.is_empty() {
                        kit::muted(ui, label);
                        ui.add(Label::new(rich::prose(ui, value)).wrap().selectable(true));
                    }
                }
            });
    }
    if node.citations.is_empty() {
        kit::muted(
            ui,
            tr!("No linked evidence · Unverified", "未关联证据 · 未验证"),
        );
    } else {
        kit::muted(
            ui,
            &trf!(
                "{} sources · A judgment is not verification",
                "{} 条出处 · 记录的判断不等于核验结果",
                node.citations.len()
            ),
        );
    }
    ui.add_space(5.);
    if markdown {
        ui.add(
            Label::new(RichText::new(&text.body).monospace())
                .wrap()
                .selectable(true),
        );
    } else {
        rich::answer(ui, &text.body);
    }
}

fn revision_link(ui: &mut Ui, book: &Book, index: usize) -> bool {
    ui.link(format!("#{} · {}", index + 1, book.nodes[index].text.title))
        .clicked()
}

fn links(
    ui: &mut Ui,
    cx: &mut Desk,
    book: &Book,
    graph: &Projection,
    node: &Node,
    jump: &mut Option<usize>,
) -> Option<Action> {
    let mut command = None;
    kit::heading(ui, icons::QUOTES, tr!("Sources", "证据出处"));
    if node.citations.is_empty() {
        kit::muted(
            ui,
            tr!("No linked evidence · Unverified", "未关联证据 · 未验证"),
        );
    } else {
        kit::muted(
            ui,
            tr!(
                "A citation is not verification. Check the original source.",
                "关联出处不代表已经核验，可回到原文核对。"
            ),
        );
        for citation in &node.citations {
            ui.horizontal_top(|ui| {
                ui.strong(&citation.token);
                ui.vertical(|ui| {
                    if source::link(ui, &citation.source) {
                        cx.open_source(citation.source.clone());
                    }
                });
            });
        }
    }
    if node.origin.is_some()
        && kit::action(
            ui,
            icons::CHAT_CIRCLE_TEXT,
            tr!("Original conversation", "回到原对话"),
        )
        .clicked()
    {
        command = Some(Action::Conversation(node.id));
    }
    if node.plan.is_some()
        && kit::action(
            ui,
            icons::GIT_BRANCH,
            tr!("Linked solution", "查看关联方案"),
        )
        .clicked()
    {
        command = Some(Action::Plan(node.id));
    }
    for (label, ids) in [
        (tr!("Previous revisions", "父版本"), &node.parents),
        (tr!("Related documents", "关联文档"), &node.related),
    ] {
        if !ids.is_empty() {
            kit::section(ui, label);
            for id in ids {
                let index = graph.index[id];
                if revision_link(ui, book, index) {
                    *jump = Some(index);
                }
            }
        }
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if kit::action(ui, icons::NOTE_PENCIL, tr!("Draft a note", "草拟笔记")).clicked() {
            command = Some(Action::ToNote(node.id));
        }
        if kit::action(ui, icons::GIT_BRANCH, tr!("Review version", "预览方案版本")).clicked()
        {
            command = Some(Action::ToPlan(node.id));
        }
    });
    command
}
