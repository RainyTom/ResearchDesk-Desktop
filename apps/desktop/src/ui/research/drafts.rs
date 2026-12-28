//! Local drafting works without a model. Only the approved, selected diff is passed to Roots.
use super::*;
use crate::ui::source;
use rd_research::{Community, ReportFields, protect_secrets};

fn field(ui: &mut Ui, label: &str, text: &mut String) -> bool {
    ui.label(kit::emphasis(label, 14.));
    ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY))
        .accessible_name(label).changed()
}

fn kind_picker(ui: &mut Ui, current: &mut NoteKind) -> bool {
    let title = tr!("Note type", "笔记类型");
    let selected = note_kinds().into_iter().find(|(kind, _, _)| kind == current)
        .map_or(title, |(_, _, label)| label);
    let mut changed = false;
    kit::combo("draft-kind")
        .width(ui.available_width().min(174.))
        .selected_text(selected)
        .show_ui(ui, |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 48.).clamp(144., 248.));
            for (kind, glyph, label) in note_kinds() {
                if kit::menu_option(ui, *current == kind, glyph, label, "").clicked() {
                    changed = *current != kind;
                    *current = kind;
                    ui.close();
                }
            }
        }).response.accessible_name(title);
    changed
}

fn values(ui: &mut Ui, name: &str, list: &mut Vec<String>) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(name);
        if kit::tool(ui, icons::PLUS, tr!("Add item", "添加一项")).clicked() {
            list.push(String::new());
            changed = true;
        }
    });
    let mut remove = None;
    for (i, item) in list.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            if kit::tool(ui, icons::X, tr!("Remove item", "移除这一项")).clicked() {
                remove = Some(i);
            }
            changed |= ui
                .add(TextEdit::singleline(item).desired_width(f32::INFINITY))
                .changed();
        });
    }
    if let Some(i) = remove {
        list.remove(i);
        changed = true;
    }
    changed
}

fn report_fields(ui: &mut Ui, report: &mut ReportFields) -> bool {
    let mut changed = field(ui, tr!("Paper title", "论文题名"), &mut report.title);
    changed |= field(ui, tr!("Research area in Chinese (subfolders allowed)", "中文问题域（可含子目录）"), &mut report.domain);
    changed |= field(ui, tr!("Full method name", "方案全称"), &mut report.scheme_name);
    if ui.available_width() >= 350.0 {
        ui.columns(2, |cols| {
            changed |= field(&mut cols[0], tr!("Year", "年份"), &mut report.year);
            changed |= field(&mut cols[1], tr!("Venue abbreviation", "会议或期刊缩写"), &mut report.venue);
        });
    } else {
        changed |= field(ui, tr!("Year", "年份"), &mut report.year);
        changed |= field(ui, tr!("Venue abbreviation", "会议或期刊缩写"), &mut report.venue);
    }
    changed |= values(ui, tr!("Authors", "作者"), &mut report.authors);
    changed |= values(ui, tr!("Topic tags", "领域标签"), &mut report.domain_tags);
    changed |= field(ui, tr!("Core problem type", "核心问题类型"), &mut report.core_problem_type);
    changed |= field(ui, tr!("alphaXiv URL (optional)", "alphaXiv 链接（可空）"), &mut report.alphaxiv_url);
    if field(ui, tr!("DOI (saved only after verification)", "DOI（核对后才写入）"), &mut report.doi) {
        changed = true;
        report.doi_confirmed = false;
    }
    changed |= ui
        .checkbox(&mut report.doi_confirmed, tr!("I verified this DOI", "已核对该 DOI"))
        .changed();
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("Code availability", "代码情况"));
        for (value, label) in [
            (None, tr!("Unknown", "未核实")),
            (Some(true), tr!("Available", "提供代码")),
            (Some(false), tr!("Not provided", "未提供代码")),
        ] {
            changed |= ui
                .selectable_value(&mut report.has_code, value, label)
                .changed();
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("Community discussion", "社区讨论"));
        for (i, label) in [tr!("Not checked", "未查阅"), tr!("None relevant", "查无有效讨论"), tr!("Reviewed", "已查阅")].into_iter().enumerate() {
            let selected = matches!(
                (&report.community, i),
                (Community::Unchecked, 0)
                    | (Community::NoDiscussion, 1)
                    | (Community::Discussion(_), 2)
            );
            if ui.selectable_label(selected, label).clicked() && !selected {
                report.community = match i {
                    0 => Community::Unchecked,
                    1 => Community::NoDiscussion,
                    _ => Community::Discussion(String::new()),
                };
                changed = true;
            }
        }
    });
    if let Community::Discussion(body) = &mut report.community {
        changed |= field(ui, tr!("Discussion highlights and sources", "讨论要点与出处"), body);
    }
    changed |= field(
        ui,
        tr!("Original figure or table number (keep Fig./Table if unavailable)", "原文图表编号（未取图时保留 Fig./Table）"),
        &mut report.figure,
    );
    changed
}

fn sections(ui: &mut Ui, report: &mut ReportFields) -> bool {
    let mut changed = false;
    for (name, part) in [
        tr!("1. Background and example", "1. 问题背景与直观场景"),
        tr!("2. From standard solutions to the authors’ approach", "2. 从一般解法到作者思路的演进推导"),
        tr!("3. Method and end-to-end workflow", "3. 方案完整细节与端到端流程"),
        tr!("4. Experimental setup and key results", "4. 实验设置与核心结果图解"),
        tr!("5. Critical analysis and research implications", "5. 临界分析与科研启发"),
    ]
    .into_iter()
    .zip(&mut report.sections)
    {
        ui.collapsing(name, |ui| {
            changed |= ui
                .add(
                    TextEdit::multiline(part)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr!("Keep [未验证] where source evidence is missing", "缺少原文证据的部分保留 [未验证]")),
                )
                .changed();
        });
    }
    kit::muted(
        ui,
        tr!("Section 6 summarizes the paper, problem, method, use cases and results. Unknown code availability is not recorded as unavailable.", "第 6 节归并身份、问题、方案、场景和实验结论。未核实的代码情况不会写成否。"),
    );
    changed
}

fn source_picker(ui: &mut Ui, cx: &mut Desk, draft: &mut Draft) -> bool {
    let mut changed = false;
    kit::muted(
        ui,
        tr!("Cite sources as [S1] in the relevant paragraph. Remove only the last source to keep references aligned.", "在对应段落写 [S1] 等编号。只能从末尾移除，避免出处错位。"),
    );
    let mut discard = false;
    for (i, e) in draft.sources.iter().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("[S{}]", i + 1));
                if source::link(ui, &e.source) {
                    cx.open_source(e.source.clone());
                }
                if kit::tool(ui, icons::PLUS, tr!("Append reference to text", "将编号加到正文")).clicked() {
                    draft.input.body.push_str(&format!("[S{}]", i + 1));
                    changed = true;
                }
                if i + 1 == draft.sources.len() && kit::tool(ui, icons::X, tr!("Remove last source", "移除末条出处")).clicked()
                {
                    discard = true;
                }
            });
            ui.add(egui::Label::new(&e.excerpt).truncate())
                .on_hover_text(&e.excerpt);
            if let Source::Pdf { sha, .. } = &e.source {
                let key = draft.input.pdf_keys.entry(*sha).or_default();
                changed |= field(ui, tr!("Citation key for this PDF version", "本版 PDF 对应的引用键"), key);
            }
        });
    }
    if discard {
        draft.sources.pop();
        changed = true;
    }
    ui.collapsing(tr!("Add project evidence", "加入本课题证据"), |ui| {
        for e in &cx.evidence {
            if matches!(e.source, Source::Run { .. }) && !e.verified {
                continue;
            }
            if draft.sources.iter().any(|s| s.id == e.id) {
                continue;
            }
            ui.push_id(e.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if kit::tool(ui, icons::PLUS, tr!("Add this evidence", "加入这条证据")).clicked() {
                        draft.add(cx, e.clone());
                        changed = true;
                    }
                    ui.add(egui::Label::new(&e.excerpt).truncate())
                        .on_hover_text(&e.excerpt);
                })
            });
        }
    });
    changed
}

impl Panel {
    pub(super) fn persist_draft(&mut self, cx: &mut Desk) {
        if let Err(e) = protect_secrets(&self.board.draft.input.body) {
            self.issue(cx, e);
            return;
        }
        let snapshot = Box::new(self.board.draft.clone());
        self.store(cx, Persist::Draft(snapshot));
    }

    pub(super) fn offer_draft(&mut self, cx: &mut Desk, draft: Draft) {
        let current = &self.board.draft;
        if current.target.is_some()
            || !current.input.body.is_empty()
            || !current.input.name.is_empty()
            || !current.input.report.title.is_empty()
            || !current.sources.is_empty()
        {
            self.incoming = Some(Box::new(draft));
        } else {
            self.board.draft = draft;
            self.persist_draft(cx);
        }
        self.open(cx, Page::Draft);
    }

    pub(super) fn plan_note(&mut self, ctx: &egui::Context, cx: &mut Desk) {
        if self.busy() || self.incoming.is_some() {
            return;
        }
        let draft = &self.board.draft;
        if draft.input.vault != cx.vault_id || draft.input.project != cx.project_name {
            self.issue(cx, stale());
            return;
        }
        if draft.target.is_none() && cx.vault.is_none() {
            cx.emit(Intent::OpenVault);
            return;
        }
        if let Err(error) = protect_secrets(&draft.input.body) {
            self.issue(cx, error);
            return;
        }
        let old = draft.origin.and_then(|id| self.board.find(id).ok());
        let context = old.and_then(|r| r.rounds.last()).map(|r| r.context.clone());
        let reuse = old
            .filter(|r| r.task.state == TaskState::AwaitingUser && r.task.stage == Stage::Proposal)
            .map(|r| r.task.id);
        let id = if let Some(id) = reuse {
            id
        } else {
            let goal = if draft.input.kind == NoteKind::Chapter {
                Goal::Writing
            } else {
                Goal::Notes
            };
            let label = if let Some(t) = &draft.target {
                format!(
                    "编辑选段：{}",
                    t.excerpt.chars().take(32).collect::<String>()
                )
            } else if draft.input.kind == NoteKind::Report {
                format!("精读报告：{}", draft.input.report.title)
            } else {
                format!("草稿：{}", draft.input.name)
            };
            self.append(cx, goal, label)
        };
        self.board.draft.origin = Some(id);
        self.persist_draft(cx);
        self.message.clear();
        let draft = self.board.draft.clone();
        self.job = Some(Job::local(ctx, cx, Some(id), move |io, _| {
            let mut review = draft.plan(&io)?;
            if let Some(c) = context {
                io.verify(c.items.iter().map(|i| &i.evidence))?;
                for item in &c.items {
                    if !review
                        .sources
                        .iter()
                        .any(|s| s.source == item.evidence.source)
                    {
                        review.sources.push(item.evidence.clone());
                    }
                }
            }
            Ok(Event::Review(review))
        }));
    }

    pub(super) fn draft(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.incoming.is_some() {
            kit::heading(ui, icons::NOTE_PENCIL, tr!("Choose a draft", "选择草稿"));
            ui.label(tr!("Switching replaces the current local draft. Vault files stay unchanged.", "改用新草稿会替换当前库外草稿，不修改知识库文件。"));
            ui.horizontal_wrapped(|ui| {
                if kit::primary(ui, icons::CHECK, tr!("Keep current draft", "保留当前草稿")).clicked() {
                    self.incoming = None;
                }
                if kit::action(ui, icons::SWAP, tr!("Use new draft", "改用新草稿")).clicked()
                    && let Some(next) = self.incoming.take()
                {
                    self.board.draft = *next;
                    self.persist_draft(cx);
                }
            });
            return;
        }
        ui.add_space(10.);
        let idle = !self.busy();
        ui.add_enabled_ui(idle, |ui| {
            ui.set_width(ui.available_width());
            let draft = &mut self.board.draft;
            let mut changed = false;
            let heading = if draft.target.is_some() { tr!("Edit selection", "编辑选段") }
                else { tr!("Draft note", "草拟笔记") };
            let header = |ui: &mut Ui| { ui.label(kit::emphasis(heading, 23.)); };
            let missing = if draft.target.is_some() {
                None
            } else if draft.input.kind != NoteKind::Report && draft.input.name.trim().is_empty() {
                Some(tr!("Enter a file name first.", "请先填写文件名。"))
            } else if draft.input.body.trim().is_empty() {
                Some(tr!("Write the note text before previewing.", "请先填写正文。"))
            } else { None };
            let actions = |ui: &mut Ui| {
                let preview = ui.add_enabled_ui(missing.is_none(), |ui| {
                    kit::primary(ui, icons::GIT_DIFF, tr!("Preview changes", "预览改动"))
                }).inner.on_disabled_hover_text(missing.unwrap_or_default()).clicked();
                let keep = kit::action(ui, icons::ARCHIVE, tr!("Save draft", "保存草稿"))
                    .on_hover_text(tr!("Keep outside the vault.", "只保存草稿，不写入笔记文件。")).clicked();
                let fresh = kit::action(ui, icons::FILE_PLUS, tr!("New draft", "另起草稿")).clicked();
                (preview, keep, fresh)
            };
            let (preview, keep, fresh) = if ui.available_width() >= 544. {
                ui.horizontal(|ui| {
                    header(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions).inner
                }).inner
            } else {
                header(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    actions(ui)
                }).inner
            };
            kit::muted(ui, tr!("Drafts autosave separately. Review changes before writing the file.", "草稿自动保存，预览并确认后才写入文件。"));
            ui.add_space(4.);
            ui.separator();
            ui.add_space(4.);
            if draft.target.is_none() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::emphasis(tr!("Note type", "笔记类型"), 14.));
                    changed |= kind_picker(ui, &mut draft.input.kind);
                    if draft.input.kind == NoteKind::Idea
                        && kit::action(ui, icons::FLASK, tr!("Turn into experiment plan", "转为实验方案草稿")).clicked() {
                        draft.input.kind = NoteKind::Experiment;
                        changed = true;
                    }
                });
            }
            if let Some(original) = &draft.target {
                ui.label(tr!("Only the selection changes. Other edits stay intact.", "仅修改已选正文，其他手改内容保持不变。"));
                if source::link(ui, &original.source) {
                    cx.open_source(original.source.clone());
                }
                ui.collapsing(tr!("Original excerpt", "原片段"), |ui| {
                    ui.label(&original.excerpt);
                });
            } else if draft.input.kind == NoteKind::Report {
                ui.collapsing(tr!("Paper details and verification", "论文信息与核验"), |ui| {
                    changed |= report_fields(ui, &mut draft.input.report);
                });
                kit::section(ui, tr!("0. Overview", "0. 速览"));
            } else {
                let label = tr!("File name", "文件名");
                ui.label(kit::emphasis(label, 14.));
                changed |= ui.add(TextEdit::singleline(&mut draft.input.name)
                    .id_salt("draft-name")
                    .font(egui::FontId::proportional(16.))
                    .margin(egui::Margin::symmetric(12, 9))
                    .hint_text(tr!("Chinese name without a path", "中文名称，无需填写路径"))
                    .desired_width(f32::INFINITY)).accessible_name(label).changed();
            }
            let body = tr!("Note body", "正文");
            if draft.target.is_some() || draft.input.kind != NoteKind::Report {
                ui.label(kit::emphasis(body, 14.));
            }
            let rows = (ui.ctx().content_rect().height() / 76.).clamp(6., 15.) as usize;
            changed |= ui.add(TextEdit::multiline(&mut draft.input.body)
                .id_salt("draft-body")
                .font(egui::FontId::proportional(16.))
                .margin(egui::Margin::symmetric(14, 12))
                .desired_rows(rows)
                .desired_width(f32::INFINITY)
                .hint_text(tr!("Write your note or revise a suggestion…", "写下观察、论据或想法…")))
                .accessible_name(body).changed();
            if draft.target.is_none() {
                if draft.input.kind == NoteKind::Report {
                    changed |= sections(ui, &mut draft.input.report);
                } else {
                    let label = tr!("Next step", "下一步");
                    ui.label(kit::emphasis(label, 14.));
                    changed |= ui.add(TextEdit::singleline(&mut draft.input.next_action)
                        .hint_text(tr!("What would confirm or disprove this?", "下一步如何验证？什么结果会推翻判断？"))
                        .desired_width(f32::INFINITY)).accessible_name(label).changed();
                }
                ui.separator();
                egui::CollapsingHeader::new(trf!("Paragraph sources · {}", "段落出处 · {}", draft.sources.len()))
                    .id_salt("draft-sources")
                    .show(ui, |ui| changed |= source_picker(ui, cx, draft));
                ui.collapsing(tr!("Linked notes and tags", "关联笔记与标签"), |ui| {
                    if draft.input.kind != NoteKind::Report {
                        changed |= values(ui, tr!("Tags", "标签"), &mut draft.input.tags);
                    }
                    changed |= values(ui, tr!("Linked notes (file names only)", "关联笔记（无路径文件名）"), &mut draft.input.links);
                });
            }
            if changed || keep {
                self.persist_draft(cx);
            }
            if fresh {
                self.offer_draft(cx, Draft::empty(cx));
            } else if preview {
                self.plan_note(ui.ctx(), cx);
            }
        });
    }
}
