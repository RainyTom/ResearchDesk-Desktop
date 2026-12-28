//! An edit always creates a new snapshot. The original parents stay frozen while typing.
use super::*;
use crate::flow::research::{
    agent::Exchange,
    chronicle::{Citation, Origin, Text},
    versions::Outcome,
};
use crate::ui::theme::typography;

fn title(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(120));
    let mut count = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.bytes().all(|b| b == b'#') {
            continue;
        }
        let rest = trimmed.trim_start_matches('#').trim_start();
        let mut pending_space = false;
        for ch in rest.chars() {
            if ch.is_whitespace() {
                pending_space = true;
                continue;
            }
            let add_space = pending_space && !out.is_empty();
            if count + usize::from(add_space) + 1 > 120 {
                return out;
            }
            if add_space {
                out.push(' ');
                count += 1;
            }
            pending_space = false;
            out.push(ch);
            count += 1;
        }
        break;
    }
    out
}

pub(in crate::ui::research) struct Edit {
    pub(super) text: Text,
    pub(super) parents: Vec<Uuid>,
    related: Vec<Uuid>,
    pub(super) plan: Option<Uuid>,
    pub(super) citations: Vec<Citation>,
    from_chat: Option<(Origin, Option<Trace>)>,
    branch: Option<(Kind, Uuid)>,
}

impl Edit {
    pub(super) fn new(book: &Book, kind: Kind) -> Self {
        Self {
            text: Text::blank(kind),
            parents: book.head(kind).into_iter().collect(),
            related: vec![],
            plan: None,
            citations: vec![],
            from_chat: None,
            branch: None,
        }
    }

    pub(super) fn branch(node: &Node) -> Self {
        let mut text = Text::blank(node.text.kind);
        text.body.clone_from(&node.text.body);
        Self {
            text,
            parents: vec![node.id],
            related: vec![],
            plan: node.plan,
            citations: node.citations.clone(),
            from_chat: None,
            branch: None,
        }
    }

    pub(super) fn conversation(
        book: &Book,
        author: Origin,
        turn: &Exchange,
        branch: Option<(Kind, Uuid)>,
    ) -> Self {
        let mut edit = Self::new(book, branch.map_or(Kind::Approach, |(kind, _)| kind));
        edit.branch = branch;
        edit.bind_parent(book);
        edit.text.body.clone_from(&turn.answer);
        edit.text.title = title(&turn.answer);
        edit.text.trigger = turn.context.query.chars().take(2000).collect();
        let keep = turn.context.query.len() + turn.answer.len() <= 64 * 1024
            && turn
                .context
                .items
                .iter()
                .all(|item| matches!(item.evidence.source, Source::Pdf { .. }));
        edit.from_chat = Some((
            author,
            keep.then(|| Trace {
                question: turn.context.query.clone(),
                answer: turn.answer.clone(),
            }),
        ));
        for item in &turn.context.items {
            if turn.answer.contains(&format!("[{}]", item.token)) {
                edit.citations.push(Citation {
                    token: item.token.clone(),
                    source: item.evidence.source.clone(),
                });
            }
        }
        edit
    }

    fn bind_parent(&mut self, book: &Book) {
        let kind = self.text.kind;
        let base = self
            .branch
            .filter(|(k, _)| *k == kind)
            .map(|(_, id)| id)
            .or_else(|| book.head(kind));
        self.parents = base.into_iter().collect();
        self.related.retain(|id| !self.parents.contains(id));
    }

    pub(super) fn save(&self) -> Result<Op> {
        self.text.validate()?;
        handoff::validate_tokens(&self.text, &self.citations)?;
        Ok(Op::Save {
            text: self.text.clone(),
            parents: self.parents.clone(),
            related: self.related.clone(),
            plan: self.plan,
            citations: self.citations.clone(),
            from_chat: self.from_chat.clone(),
        })
    }

    fn relationships(&mut self, ui: &mut Ui, book: &Book, versions: &versions::Versions) {
        for &id in &self.parents {
            if let Some(node) = book.node(id) {
                ui.push_id(id, |ui| {
                    let label = trf!("Based on · {}", "父版本 · {}", node.text.title);
                    ui.collapsing(label, |ui| {
                        crate::ui::conversation::rich::answer(ui, &node.text.body);
                    });
                });
            }
        }
        if self.parents.len() == 2 {
            kit::muted(ui,tr!("Both documents and their source anchors are included. Reconcile the text before saving.",
                "已合入两份正文并统一出处编号，请在保存前核对和整理。"));
        }
        if !book.nodes.is_empty() {
            let count = self.related.len();
            egui::CollapsingHeader::new(trf!(
                "Influences · {count}",
                "促成这次修改的其他版本 · {count}"
            ))
            .id_salt("influences")
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .max_height(164.)
                    .id_salt("related-list")
                    .show(ui, |ui| {
                        for node in book
                            .nodes
                            .iter()
                            .rev()
                            .filter(|n| !self.parents.contains(&n.id))
                        {
                            let mut on = self.related.contains(&node.id);
                            let label = format!("{} · {}", node.text.kind.label(), node.text.title);
                            if ui
                                .push_id(node.id, |ui| {
                                    ui.add_enabled(
                                        on || self.related.len() < 8,
                                        egui::Checkbox::new(&mut on, label),
                                    )
                                })
                                .inner
                                .changed()
                            {
                                if on {
                                    self.related.push(node.id);
                                } else {
                                    self.related.retain(|id| *id != node.id);
                                }
                            }
                        }
                    });
            });
        }
        if let Some((history, _)) = versions
            .snapshot()
            .filter(|(history, _)| !history.nodes().is_empty())
        {
            let pretty = |id: Option<Uuid>| {
                history
                    .nodes()
                    .iter()
                    .enumerate()
                    .find(|(_, n)| Some(n.id) == id)
                    .map_or_else(
                        || tr!("No linked solution", "不关联方案版本").to_owned(),
                        |(i, n)| format!("V{i} · {}", n.plan.message),
                    )
            };
            kit::combo("related-plan")
                .width(ui.available_width())
                .selected_text(pretty(self.plan))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.plan, None, pretty(None));
                    for (i, node) in history.nodes().iter().enumerate().rev() {
                        ui.selectable_value(
                            &mut self.plan,
                            Some(node.id),
                            format!("V{i} · {}", node.plan.message),
                        );
                    }
                })
                .response
                .accessible_name(tr!("Linked solution", "关联方案版本"));
        }
    }

    fn form(&mut self, ui: &mut Ui, cx: &Desk, book: &Book, versions: &versions::Versions) {
        let kind = self.text.kind;
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::emphasis(tr!("New revision", "新建版本"), 20.));
            if self.from_chat.is_some() {
                for option in Kind::ALL {
                    ui.selectable_value(&mut self.text.kind, option, option.label());
                }
            } else {
                ui.weak(kind.label());
            }
        });
        if self.text.kind != kind {
            self.bind_parent(book);
        }
        if let Some((origin, trace)) = &self.from_chat {
            let note = if trace.is_some() {
                tr!(
                    "Save this question and answer with the revision",
                    "保存版本时留存本轮问答"
                )
            } else {
                tr!(
                    "Keep the source link, not a copy of the conversation",
                    "只留对话定位，不另存原问答"
                )
            };
            kit::muted(ui, &format!("{} · {note}", origin.model));
        }
        self.relationships(ui, book, versions);
        ui.add_space(5.);
        let title_label = tr!("What changed?", "这次改了什么？");
        ui.add(
            TextEdit::singleline(&mut self.text.title)
                .desired_width(f32::INFINITY)
                .hint_text(title_label)
                .char_limit(120),
        )
        .accessible_name(title_label);
        let row = |ui: &mut Ui, label: &str, value: &mut String, hint: &str| {
            ui.label(kit::emphasis(label, 14.));
            ui.add(
                TextEdit::multiline(value)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2)
                    .char_limit(2000)
                    .hint_text(hint),
            )
            .accessible_name(label);
        };
        let reason = |ui: &mut Ui, value: &mut String| {
            row(
                ui,
                tr!("Trigger", "触发原因"),
                value,
                tr!(
                    "Which observation, result or question changed your view?",
                    "哪条观察、结果或提问改变了判断？"
                ),
            )
        };
        let motivation = |ui: &mut Ui, value: &mut String| {
            row(
                ui,
                tr!("Motivation", "修改动机"),
                value,
                tr!("Why is this change worth making?", "为什么值得这样改？"),
            )
        };
        if ui.available_width() >= 590. {
            ui.columns(2, |cols| {
                reason(&mut cols[0], &mut self.text.trigger);
                motivation(&mut cols[1], &mut self.text.motivation);
            });
        } else {
            reason(ui, &mut self.text.trigger);
            motivation(ui, &mut self.text.motivation);
        }
        ui.add_space(4.);
        let body = tr!("Document · Markdown", "文档正文 · Markdown");
        ui.label(kit::emphasis(body, 14.));
        let size = typography::reading(ui.ctx()).size();
        ui.add(
            TextEdit::multiline(&mut self.text.body)
                .font(egui::FontId::proportional(size))
                .desired_width(f32::INFINITY)
                .desired_rows(6),
        )
        .accessible_name(body);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Recorded outcome", "结果判断"));
            for (status, label) in [
                (Outcome::Undecided, tr!("Open", "待验证")),
                (Outcome::Succeeded, tr!("Succeeded", "成功")),
                (Outcome::Failed, tr!("Failed", "失败")),
            ] {
                ui.selectable_value(&mut self.text.outcome, status, label);
            }
        });
        row(
            ui,
            tr!("Explanation and limits", "成败原因与依据"),
            &mut self.text.reason,
            tr!(
                "What was observed? Separate a plausible explanation from verified causes.",
                "实际观察到了什么？把已验证原因和待验证解释分开。"
            ),
        );
        self.sources(ui, cx);
    }

    fn sources(&mut self, ui: &mut Ui, cx: &Desk) {
        if self.citations.is_empty() && cx.evidence.is_empty() {
            return;
        }
        let count = self.citations.len();
        egui::CollapsingHeader::new(trf!("Source anchors · {count}", "出处定位 · {count}"))
            .id_salt("doc-citations")
            .show(ui, |ui| {
                for citation in &self.citations {
                    let hint = cx
                        .evidence
                        .iter()
                        .find(|e| e.source == citation.source)
                        .map(|e| e.excerpt.as_str())
                        .unwrap_or(tr!("Original location retained", "已保留原始位置"));
                    ui.label(format!("[{}] {hint}", citation.token));
                }
                for item in &cx.evidence {
                    if matches!(item.source, Source::Run { .. }) && !item.verified {
                        continue;
                    }
                    if self.citations.iter().any(|c| c.source == item.source) {
                        continue;
                    }
                    ui.push_id(item.id, |ui| {
                        if ui
                            .add_enabled(
                                self.citations.len() < 32,
                                Button::new((
                                    kit::icon(icons::PLUS),
                                    egui::RichText::new(&item.excerpt),
                                ))
                                .wrap(),
                            )
                            .clicked()
                        {
                            let number = (1..)
                                .find(|i| {
                                    !self.citations.iter().any(|c| c.token == format!("S{i}"))
                                })
                                .unwrap();
                            let token = format!("S{number}");
                            self.text.body.push_str(&format!(" [{token}]"));
                            self.citations.push(Citation {
                                token,
                                source: item.source.clone(),
                            });
                        }
                    });
                }
            });
    }
}

impl Panel {
    pub(super) fn document_editor(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut cancel = false;
        let mut op = None;
        let busy = self.documents.pending.iter().any(|p| p.editing);
        let book = &self.documents.book;
        let versions = &self.versions;
        let Some(editor) = &mut self.documents.editor else {
            return;
        };
        ScrollArea::vertical().auto_shrink([false, false]).id_salt(("document-editor",cx.project_id)).show(ui, |ui| {
            kit::form_column(ui, 820., |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    let save = match editor {
                        EditorState::Document(draft) => {
                            draft.form(ui,cx,book,versions);
                            tr!("Save revision", "保存版本")
                        }
                        EditorState::Sharing { id, summary } => {
                            let Some(node) = book.node(*id) else { return; };
                            ui.label(kit::emphasis(tr!("Share a summary with AI", "向 AI 提供摘要"),20.));
                            ui.label(&node.text.title);
                            kit::muted(ui,tr!("Only this summary will appear in future project request reviews. Original documents and source turns stay local. Switching adopted versions revokes sharing.",
                                "只有下方摘要会加入后续课题请求的核对清单。原文和问答留在本机，切换采用版本会撤销共享。"));
                            ui.add(TextEdit::singleline(summary).desired_width(f32::INFINITY).char_limit(384))
                                .accessible_name(tr!("Shared summary", "共享摘要"));
                            if !book.summary(node.text.kind).is_empty() && kit::action(ui, icons::X, tr!("Revoke sharing", "撤销共享")).clicked() {
                                op = Some(Ok(Op::Share(*id, String::new())));
                            }
                            tr!("Confirm summary", "确认共享摘要")
                        }
                    };
                    ui.add_space(6.);
                    ui.horizontal_wrapped(|ui| {
                        if kit::primary(ui,icons::CHECK,save).clicked() {
                            op = Some(match editor {
                                EditorState::Document(draft) => draft.save(),
                                EditorState::Sharing { id, summary } => Ok(Op::Share(*id,summary.clone())),
                            });
                        }
                        cancel = kit::action(ui,icons::X,tr!("Cancel", "取消")).clicked();
                    });
                    ui.add_space(14.);
                });
            });
        });
        if cancel {
            self.documents.editor = None;
            self.documents.error = None;
        }
        match op {
            Some(Ok(op)) => self.queue_document(cx, op),
            Some(Err(e)) => self.documents.error = Some(e.to_string()),
            None => {}
        }
    }
}
