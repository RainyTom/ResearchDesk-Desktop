use super::{paper_info, Change, Desk, Feed, Row, Watch};
use crate::ui::kit::{self, icons};
use egui::{ScrollArea, TextEdit, Ui};
use rd_core::{tr, trf};
use rd_library::Paper;
use std::collections::BTreeSet;

pub(super) enum Action {
    Refresh,
    Apply(Option<String>),
    Seen,
    Link,
    Open,
    Review,
}

impl Change {
    fn label(self) -> &'static str {
        match self {
            Self::New => tr!("New", "新增"),
            Self::Metadata => tr!("Metadata", "题录更新"),
            Self::Pdf => tr!("PDF changed", "版本更新"),
            Self::Both => tr!("PDF + metadata", "版本与题录更新"),
            Self::Seen => tr!("Seen", "已查看"),
        }
    }
}

impl Watch {
    pub(super) fn view(&mut self, ui: &mut Ui, cx: &Desk) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.label(kit::emphasis(tr!("Literature watch", "文献观察"), 20.));
            if kit::action(
                ui,
                icons::ARROW_CLOCKWISE,
                tr!("Refresh local library", "刷新本地文献库"),
            )
            .on_hover_text(tr!(
                "Recheck local sources only. No online search.",
                "只重新检查本地材料，不联网检索。"
            ))
            .clicked()
            {
                action = Some(Action::Refresh);
            }
        });
        if let Some(issue) = self.issue_text() {
            ui.colored_label(ui.visuals().error_fg_color, issue);
        }
        let (Some(feed), Some(catalog)) = (&self.feed, &self.catalog) else {
            if self.issue.is_none() {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    kit::muted(ui, tr!("Checking local library…", "正在核对本地文献…"));
                });
            }
            return action;
        };
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let pending = feed.unread.len();
            let label = trf!("Project · {pending} unseen", "本课题 · {pending} 条未查看");
            for (discovery, glyph, title) in [
                (false, icons::BOOKS, label.as_str()),
                (
                    true,
                    icons::MAGNIFYING_GLASS,
                    tr!("Discover in library", "在库中发现"),
                ),
            ] {
                if kit::choice(ui, self.discovery == discovery, glyph, title).clicked()
                    && self.discovery != discovery
                {
                    self.discovery = discovery;
                    self.selected = 0;
                    self.chosen.clear();
                }
            }
        });
        if self.discovery {
            kit::muted(ui, tr!(
                "Not linked · Matches public bibliographic fields only. Separate terms with spaces or commas.",
                "尚未加入课题 · 仅匹配公开题录，多个关注词用空格或逗号分隔。"
            ));
            if let Some(apply) = topics(ui, feed, &mut self.draft) {
                action = Some(apply);
            }
        }
        ui.separator();
        let rows = feed.rows(self.discovery);
        if rows.is_empty() {
            let text = if !self.discovery {
                tr!(
                    "No linked papers. Open Discover in library to choose papers.",
                    "课题还没有论文。打开“在库中发现”选择论文。"
                )
            } else if feed.terms.is_empty() {
                tr!(
                    "Add a topic or use the research question.",
                    "请填写关注词，或使用研究问题中的词。"
                )
            } else {
                tr!(
                    "No matching papers outside this project.",
                    "课题之外暂无匹配的论文。"
                )
            };
            kit::muted(ui, text);
            return action;
        }
        let discovery = self.discovery;
        let list =
            |ui: &mut Ui, height: f32, selected: &mut usize, chosen: &mut BTreeSet<usize>| {
                let area = ScrollArea::vertical()
                    .id_salt(("papers", discovery))
                    .max_height(height)
                    .auto_shrink([false, false]);
                kit::source_list(ui, area, rows.len(), |ui, i, render| {
                    let row = &rows[i];
                    let paper = &catalog.papers[row.index];
                    let title = title(paper);
                    ui.push_id((discovery, row.id), |ui| {
                        ui.horizontal(|ui| {
                            if !discovery {
                                let mut checked = chosen.contains(&i);
                                if ui
                                    .checkbox(&mut checked, "")
                                    .accessible_name(trf!(
                                        "Select for review: {title}",
                                        "选入研读：{title}"
                                    ))
                                    .on_hover_text(tr!("Select for AI review", "选入 AI 研读"))
                                    .changed()
                                {
                                    if checked {
                                        chosen.insert(i);
                                    } else {
                                        chosen.remove(&i);
                                    }
                                }
                            }
                            let icon = if row.change == Change::Seen {
                                icons::CHECK_CIRCLE
                            } else {
                                icons::BOOK_OPEN
                            };
                            if render(ui, *selected == i, icon, title, Some(row.change.label()))
                                .clicked()
                            {
                                *selected = i;
                            }
                        });
                    });
                });
            };
        let height = ui.available_height();
        if ui.available_width() >= 680. {
            ui.columns(2, |cols| {
                list(&mut cols[0], height, &mut self.selected, &mut self.chosen);
                let row = &rows[self.selected];
                if let Some(next) = detail(&mut cols[1], cx, feed, row, discovery, &self.chosen) {
                    action = Some(next);
                }
            });
        } else {
            list(ui, height * 0.4, &mut self.selected, &mut self.chosen);
            ui.separator();
            let row = &rows[self.selected];
            if let Some(next) = detail(ui, cx, feed, row, discovery, &self.chosen) {
                action = Some(next);
            }
        }
        action
    }
}

fn topics(ui: &mut Ui, feed: &Feed, draft: &mut Option<String>) -> Option<Action> {
    let text =
        draft.get_or_insert_with(|| feed.custom.clone().unwrap_or_else(|| feed.terms.join(" ")));
    let label = tr!("Topics", "关注词");
    ui.add(
        TextEdit::singleline(text)
            .desired_width(f32::INFINITY)
            .char_limit(512)
            .hint_text(label),
    )
    .accessible_name(label);
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        if kit::action(ui, icons::CHECK, tr!("Apply topics", "应用关注词")).clicked() {
            return Some(Action::Apply(Some(text.trim().to_owned())));
        }
        if kit::action(
            ui,
            icons::ARROW_COUNTER_CLOCKWISE,
            tr!("Use research question", "使用研究问题"),
        )
        .clicked()
        {
            return Some(Action::Apply(None));
        }
        None
    })
    .inner
}

fn title(paper: &Paper) -> &str {
    if !paper.meta.title.trim().is_empty() {
        &paper.meta.title
    } else if !paper.meta.scheme_name.trim().is_empty() {
        &paper.meta.scheme_name
    } else {
        tr!("Untitled paper", "题名缺失")
    }
}

fn detail(
    ui: &mut Ui,
    cx: &Desk,
    feed: &Feed,
    row: &Row,
    discovery: bool,
    chosen: &BTreeSet<usize>,
) -> Option<Action> {
    let info = paper_info(cx, row, discovery)?;
    let paper = &cx.note_catalog.as_ref()?.papers[row.index];
    let mut action = None;
    ScrollArea::vertical().id_salt(("detail", discovery, row.id)).show(ui, |ui| {
        kit::form_column(ui, 640., |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if discovery {
                    if kit::primary(ui, icons::PLUS, tr!("Add to project", "加入课题")).clicked() {
                        action = Some(Action::Link);
                    }
                } else {
                    let count = chosen.len();
                    let text = if count == 0 {
                        tr!("Review this with AI", "交给 AI 研读").to_owned()
                    } else {
                        trf!("Review selection ({count})", "AI 研读所选（{count}）")
                    };
                    if kit::primary(ui, icons::CHAT_CIRCLE_TEXT, &text)
                        .on_hover_text(tr!("Prepare a review in chat. Nothing is sent.", "在对话中准备研读材料，不会直接发送。"))
                        .clicked()
                    {
                        action = Some(Action::Review);
                    }
                    if info.sha.is_some() && info.pdf.is_some()
                        && kit::action(ui, icons::FILE_PDF, tr!("Open PDF", "打开 PDF")).clicked()
                    {
                        action = Some(Action::Open);
                    }
                }
                if row.change != Change::Seen
                    && kit::action(ui, icons::CHECK, tr!("Mark seen", "标为已查看"))
                        .on_hover_text(tr!("Only this revision in this watch. Library reading status is unchanged.", "仅确认此处的当前版本，不改文献库阅读状态。"))
                        .clicked()
                {
                    action = Some(Action::Seen);
                }
            });
            let source = if discovery { tr!("Library · Not linked", "文献库 · 未加入课题") }
                else { tr!("Project paper", "课题论文") };
            ui.weak(format!("{source} · {}", row.change.label()));
            ui.add(egui::Label::new(kit::emphasis(title(paper), 17.)).wrap());
            if let Some(hit) = row.matched {
                ui.label(trf!("Matched: {}", "匹配词：{}", feed.terms[hit]));
            }
            let m = &paper.meta;
            for (name, value) in [
                (tr!("Method", "方案"), &m.scheme_name),
                (tr!("Authors", "作者"), &m.authors),
                (tr!("Venue", "出处"), &m.venue),
                (tr!("Year", "年份"), &m.year),
                ("DOI", &m.doi),
                ("arXiv", &m.arxiv),
            ] {
                if !value.trim().is_empty() {
                    ui.add(egui::Label::new(format!("{name} · {value}")).wrap());
                }
            }
            if !discovery {
                if let Some(sha) = info.sha {
                    if info.pdf.is_none() {
                        kit::muted(ui, tr!("Selected PDF unavailable locally.", "当前 PDF 版本在本地不可用。"));
                    }
                    let count = paper.versions.len();
                    ui.weak(trf!("PDF versions: {count} · {}", "PDF 版本数：{count} · {}", &sha.to_string()[..12]))
                        .on_hover_text(sha.to_string());
                } else {
                    kit::muted(ui, tr!("No current PDF · Metadata only", "未关联当前 PDF · 仅有题录"));
                }
            }
        });
    });
    action
}
