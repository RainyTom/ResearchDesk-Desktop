use super::{Panel, reading_badge, selection_tint};
use crate::{
    desk::{Desk, Intent},
    flow::library::{Command, Edit, GroupKind, Organize},
    ui::kit::{self, icons},
};
use egui::{Align, Button, Label, Layout, RichText, ScrollArea, TextEdit, Ui, vec2};
use rd_core::{DocumentId, FileRef, PaperId, Revision, tr, trf};
use rd_library::{Candidate, Catalog, CitationStyle, Field, Note, Paper, ReadState, format_reference};


pub(super) fn field_name(field: Field) -> &'static str {
    match field {
        Field::Title => tr!("Title", "题名"),
        Field::Scheme => tr!("Method", "方案名"),
        Field::Authors => tr!("Authors", "作者"),
        Field::Year => tr!("Year", "年份"),
        Field::Venue => tr!("Venue", "会议 / 期刊"),
        Field::Doi => "DOI",
        Field::Arxiv => "arXiv",
    }
}

fn field_widths(left: Field, width: f32) -> Option<[f32; 2]> {
    match left {
        Field::Year if width >= 264. => Some([104., width - 104.]),
        Field::Authors | Field::Doi if width >= 424. => {
            let left_width = (width * 0.58).round();
            Some([left_width, width - left_width])
        }
        _ => None,
    }
}

pub(super) fn metadata_pairs(ui: &mut Ui, mut render: impl FnMut(&mut Ui, Field)) {
    let width = ui.available_width() - ui.spacing().item_spacing.x;
    for fields in [[Field::Authors, Field::Scheme], [Field::Year, Field::Venue], [Field::Doi, Field::Arxiv]] {
        if let Some(widths) = field_widths(fields[0], width) {
            ui.horizontal_top(|ui| {
                for (field, width) in fields.into_iter().zip(widths) {
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        render(ui, field);
                    });
                }
            });
        } else {
            for field in fields { render(ui, field); }
        }
    }
}

struct Form {
    base: Candidate,
    edited: Candidate,
    base_state: ReadState,
    state: ReadState,
    report: Option<(DocumentId, Revision)>,
    base_tags: Vec<String>,
    tags: String,
}

impl Form {
    fn new(p: &Paper, report: Option<&Note>) -> Self {
        Self {
            base: p.meta.clone(),
            edited: p.meta.clone(),
            base_state: p.status,
            state: p.status,
            report: report.map(|n| (n.id, n.revision)),
            base_tags: p.tags.clone(),
            tags: p.tags.join(", "),
        }
    }

    fn tags(&self) -> Vec<String> {
        self.tags.split([',', '，']).map(str::trim).filter(|s| !s.is_empty())
            .map(str::to_owned).collect()
    }

    fn edited(&self) -> bool {
        self.base != self.edited || self.base_state != self.state || self.tags() != self.base_tags
    }

    fn stale(&self, paper: &Paper, report: Option<&Note>) -> bool {
        self.report != report.map(|n| (n.id, n.revision)) || self.base != paper.meta
            || self.base_state != paper.status || self.base_tags != paper.tags
    }
}

#[derive(Default)]
pub(super) struct Details {
    folder: String,
    editor: Option<(PaperId, Form)>,
    note: Option<(PaperId, String, String)>,
}

fn cite_menu(ui: &mut Ui, cx: &mut Desk, p: &Paper) {
    let button = ui.add(Button::new((
        kit::icon(icons::QUOTES), tr!("Cite", "引用"), kit::icon(icons::CARET_DOWN).size(12.),
    )).gap(4.).frame_when_inactive(false))
        .accessible_name(tr!("Copy citation", "复制引用"));
    egui::Popup::menu(&button).show(|ui| {
        ui.set_width(244.);
        ui.add(Label::new(RichText::new(&p.key).monospace().small()).wrap().selectable(true));
        ui.separator();
        for (label, style) in [
            (tr!("Copy key", "复制引用键"), CitationStyle::Key),
            (tr!("Copy BibTeX", "复制 BibTeX"), CitationStyle::BibTex),
            (tr!("Copy plain text", "复制纯文本"), CitationStyle::Plain),
        ] {
            if kit::action(ui, icons::COPY, label).clicked() {
                match format_reference(p, style) {
                    Ok(text) => {
                        ui.ctx().copy_text(text);
                        cx.status(tr!("Citation copied", "已复制引用"));
                    }
                    Err(e) => cx.status(e.to_string()),
                }
                ui.close();
            }
        }
    });
}

fn report_buttons(ui: &mut Ui, cx: &mut Desk, p: &Paper, book: &Catalog, primary: Option<DocumentId>) {
    for note in p.reports.iter().filter_map(|id| book.note(*id)) {
        let label = if note.online { tr!("View report", "查看报告") } else { tr!("Report offline", "报告离线") };
        if p.reports.len() > 1 {
            let filename = note.path.as_path().file_name().and_then(|s| s.to_str()).unwrap_or(&note.title);
            ui.add(Label::new(filename).wrap()).on_hover_text(note.path.to_string());
        }
        ui.horizontal_wrapped(|ui| {
            let button = if primary == Some(note.id) {
                kit::primary(ui, icons::EYE, label)
            } else {
                ui.add_enabled_ui(note.online, |ui| kit::action(ui, icons::EYE, label)).inner
            };
            if button.on_hover_text(note.path.to_string()).clicked() {
                cx.emit(Intent::OpenFile(FileRef { root: cx.vault_id, path: note.path.clone() }));
            }
            if note.online && kit::tool(ui, icons::ARROW_SQUARE_OUT, tr!("Open report externally", "外部打开报告"))
                .on_hover_text(note.path.to_string()).clicked()
            {
                cx.handoff_note(FileRef { root: cx.vault_id, path: note.path.clone() }, note.revision);
            }
        });
    }
}

impl Panel {
    fn organize_controls(&mut self, ui: &mut Ui) {
        kit::section(ui, tr!("Category", "文献分类"));
        ui.horizontal(|ui| {
            let button = (17. + 2. * ui.spacing().button_padding.x).max(30.);
            let width = (ui.available_width() - button - ui.spacing().item_spacing.x).max(1.);
            ui.add_sized(
                [width, 26.],
                TextEdit::singleline(&mut self.details.folder).hint_text(tr!("Category name", "输入分类名称")),
            ).accessible_name(tr!("Category", "文献分类"));
            let name = self.details.folder.trim();
            if ui
                .add_enabled_ui(!name.is_empty(), |ui| {
                    kit::tool(
                        ui,
                        icons::FOLDER_PLUS,
                        tr!("Add to category without moving files", "加入分类，不移动原件"),
                    )
                })
                .inner
                .clicked()
            {
                self.flow.send(Command::Group(GroupKind::Category, name.to_owned(),
                    self.selection.iter().copied().collect(), true));
                self.details.folder.clear();
            }
        });
    }

    pub(super) fn paper_inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.selection.is_empty() {
            if !self.catalog.papers.is_empty() && !self.waiting_for_results() {
                kit::heading(ui, icons::BOOK_OPEN, tr!("Paper details", "文献详情"));
                kit::muted(ui, tr!("Select a paper, or use Ctrl or Shift to select several.", "选择一篇文献，或用 Ctrl 多选、Shift 连选。"));
            }
            return;
        }
        if self.selection.len() > 1 {
            kit::heading(
                ui,
                icons::STACK,
                &trf!("{} selected", "已选 {} 篇", self.selection.len()),
            );
            if kit::nav_row(ui, false, icons::CHAT_CIRCLE_TEXT, tr!("Compare selection", "比较所选文献"), None)
                .on_hover_text(tr!("Compare the selected papers in Library chat", "在文献库聊天中比较所选文献"))
                .clicked()
            {
                self.ask_selection();
            }
            if kit::nav_row(ui, false, icons::GLOBE, tr!("Fetch selected metadata…", "批量拉取元数据…"), None).clicked() {
                self.fetch_selection();
            }
            let organize = kit::nav_row(ui, false, icons::FOLDER_PLUS, tr!("Organize selection", "整理选中文献"), None);
            egui::Popup::menu(&organize).show(|ui| {
                ui.set_width(248.);
                self.organize_controls(ui);
            });
            if kit::nav_row(ui, false, icons::COPY, tr!("Copy selected BibTeX", "复制所选 BibTeX"), None).clicked() {
                let bib: rd_core::Result<Vec<_>> = self
                    .selection
                    .iter()
                    .filter_map(|id| self.rows.get(id))
                    .map(|&i| format_reference(&self.catalog.papers[i], CitationStyle::BibTex))
                    .collect();
                match bib {
                    Ok(rows) => {
                        ui.ctx().copy_text(rows.join("\n"));
                        cx.status(tr!("Selected references copied", "已复制所选书目"));
                    }
                    Err(e) => cx.status(e.to_string()),
                }
            }
            ui.separator();
            for id in &self.selection {
                if let Some(&index) = self.rows.get(id) {
                    let title = self.display_titles.get(id).unwrap_or(&self.catalog.papers[index].meta.title);
                    ui.add(Label::new(kit::emphasis(title, 14.)).wrap().selectable(true));
                    ui.add_space(4.);
                }
            }
            return;
        }
        let Some(id) = self.view.current else {
            return;
        };
        let catalog = self.catalog.clone();
        let Some(&index) = self.rows.get(&id) else { return };
        let p = &catalog.papers[index];
        let report = online_report(&catalog, p);
        ui.horizontal(|ui| {
            kit::section(ui, tr!("Paper details", "文献详情"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = tr!("Edit metadata", "编辑元数据");
                let required = kit::text_width(ui, RichText::new(label)) + 25. + ui.spacing().button_padding.x * 2.;
                let edit = if ui.available_width() >= required {
                    kit::action(ui, icons::PENCIL_LINE, label)
                } else {
                    kit::tool(ui, icons::PENCIL_LINE, label)
                };
                if edit.clicked() { self.open_metadata(p); }
            });
        });
        ui.add_space(6.);
        let title = self.display_titles.get(&id).unwrap_or(&p.meta.title);
        ui.add(Label::new(kit::emphasis(title, 17.)).wrap().selectable(true));
        if !p.meta.authors.is_empty() {
            ui.add(Label::new(&p.meta.authors).wrap().selectable(true));
        }
        if !p.meta.venue.is_empty() || !p.meta.year.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if !p.meta.year.is_empty() {
                    ui.weak(&p.meta.year);
                }
                if !p.meta.year.is_empty() && !p.meta.venue.is_empty() {
                    kit::muted(ui, "·");
                }
                if !p.meta.venue.is_empty() {
                    ui.add(Label::new(RichText::new(&p.meta.venue).weak()).wrap().selectable(true));
                }
            });
        }
        if p.meta.venue_kind != rd_library::VenueKind::Unknown || !p.meta.ccf_rank.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if p.meta.venue_kind != rd_library::VenueKind::Unknown {
                    kit::muted(ui, p.meta.venue_kind.label());
                }
                if !p.meta.ccf_rank.is_empty() {
                    if p.meta.venue_kind != rd_library::VenueKind::Unknown {
                        kit::muted(ui, "·");
                    }
                    ui.label(RichText::new(format!("CCF {}", p.meta.ccf_rank)).strong());
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            reading_badge(ui, p.status, false);
            cite_menu(ui, cx, p);
            if kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Ask", "提问"))
                .on_hover_text(tr!("Open Library chat with this paper", "在文献库对话中选用本篇")).clicked()
            {
                self.ask_library(id);
            }
            if kit::action(ui, icons::GRAPH, crate::ui::library::evolution_title()).clicked() {
                self.open_evolution(id, cx);
            }
        });

        if let Some(index) = self.active_row
            && let Some(hit) = self.hits.get(index)
            && hit.paper == id && !hit.snippet.is_empty()
        {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                kit::muted(ui, hit.field.label());
                if let Some((_, page)) = hit.page {
                    kit::muted(ui, &trf!("p. {page}", "第 {page} 页"));
                }

            });
            ui.label(&hit.snippet);
        }

        if p.versions.is_empty() {
            ui.separator();
            if kit::action(ui, icons::PAPERCLIP, tr!("Attach PDF", "关联原文")).clicked() {
                self.pick(Some(id));
            }
        } else {
            self.pdf_versions(ui, cx, p);
        }
        if !p.reports.is_empty() {
            report_buttons(ui, cx, p, &catalog, report.map(|n| n.id));
        }
        if let Some(n) = report {
            if let Some(reason) = &n.diagnostic {
                ui.colored_label(ui.visuals().warn_fg_color, reason);
            }
            // No report preview in details: the report opens from its button
            // above; remaining space goes to metadata and related work.
        }
        ui.separator();
        if kit::nav_row(ui, false, icons::GLOBE, tr!("Fetch metadata…", "拉取元数据…"), None).clicked() {
            self.fetch_papers([p.id]);
        }
        for field in [Field::Scheme, Field::Doi, Field::Arxiv] {
            let value = field.get(&p.meta);
            if !value.is_empty() {
                kit::section(ui, field_name(field));
                super::links::show(ui, field, value);
            }
        }
        if !p.tags.is_empty() {
            kit::section(ui, tr!("Tags", "标签"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 23.;
                ui.spacing_mut().button_padding = vec2(6., 2.);
                let tint = selection_tint(ui);
                ui.visuals_mut().selection.bg_fill = tint;
                for tag in &p.tags {
                    let active = self.view.query.tag == *tag;
                    let button = Button::selectable(active, (
                        kit::icon(icons::TAG).size(14.), kit::row_text(RichText::new(tag).size(13.5)),
                    )).gap(4.).wrap();
                    if ui.add(button).accessible_name(tag)
                        .on_hover_text(trf!("Filter by tag: {tag}", "按标签筛选：{tag}")).clicked()
                    {
                        if active {
                            self.view.query.tag.clear();
                        } else {
                            self.view.query.tag.clone_from(tag);
                        }
                    }
                }
            });
        }
        if !p.folders.is_empty() {
            kit::section(ui, tr!("Categories", "文献分类"));
            for folder in &p.folders {
                ui.add(Label::new(folder).wrap());
            }
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::NOTE_PENCIL, tr!("Quick note", "文献速记")).clicked() {
                self.details.note = Some((p.id, p.note.clone(), p.note.clone()));
            }
            let manage = kit::action(ui, icons::FOLDER_PLUS, tr!("Organize", "整理"));
            egui::Popup::menu(&manage).show(|ui| {
                ui.set_width(240.);
                self.organize_controls(ui);
            });
        });
        if !p.note.is_empty() {
            ui.add(Label::new(&p.note).wrap().selectable(true));
        }
        crate::ui::baseline::paper(ui, cx, p.id, false);
        ui.separator();
        self.related(ui);
    }

    fn pdf_versions(&mut self, ui: &mut Ui, cx: &mut Desk, p: &Paper) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            kit::section(ui, &trf!("PDF versions · {}", "原文版本 · {}", p.versions.len()));
            if kit::tool(ui, icons::PAPERCLIP, tr!("Attach PDF", "关联原文")).clicked() {
                self.pick(Some(p.id));
            }
        });
        for (index, v) in p.versions.iter().enumerate() {
            let current = p.meta.sha == Some(v.sha);
            let path = self.versions.get(&v.sha);
            let filename = v.original_name.as_deref().or_else(|| {
                v.legacy.as_ref()?.as_path().file_name()?.to_str()
            });
            let title = if !v.arxiv.is_empty() {
                v.arxiv.clone()
            } else if let Some(name) = filename {
                name.to_owned()
            } else {
                trf!("Version {}", "版本 {}", index + 1)
            };
            let action = if path.is_none() {
                tr!("Offline", "离线")
            } else if current {
                tr!("Open", "打开")
            } else {
                tr!("Switch", "切换")
            };
            let button = Button::selectable(current, (
                kit::icon(icons::FILE_PDF), kit::row_text(title.as_str()), egui::Atom::grow(),
                RichText::new(action).size(13.),
            )).min_size(vec2(ui.available_width(), 32.)).gap(5.).wrap();
            let row = ui.add_enabled(path.is_some(), button)
                .accessible_name(format!("{action} · {title}"))
                .on_hover_ui(|ui| {
                    if current { ui.strong(tr!("Current version", "当前版本")); }
                    if let Some(name) = filename { ui.add(Label::new(name).wrap()); }
                    ui.add(Label::new(v.sha.to_string()).wrap());
                });
            if row.clicked() && let Some(path) = path {
                if current {
                    cx.emit(Intent::OpenPdf {
                        path: path.clone(), sha: Some(v.sha), page: None, boxes: vec![],
                    });
                } else {
                    self.flow.send(Command::Organize(vec![p.id], Organize::Version(v.sha)));
                }
            }
        }
        if p.versions.len() > 1 {
            kit::muted(ui, tr!("Annotations stay with their original version.", "切换版本不会移动其他版本的批注。"));
        }
    }

    pub(super) fn open_metadata(&mut self, paper: &Paper) {
        let report = online_report(&self.catalog, paper);
        self.details.editor = Some((paper.id, Form::new(paper, report)));
    }

    pub(super) fn metadata_dialog(&mut self, ctx: &egui::Context, cx: &mut Desk) {
        use crate::ui::approval::{content_width, modal};
        if let Some((id, before, text)) = self.details.note.as_mut() {
            let Some(paper) = self.catalog.paper(*id) else { self.details.note = None; return };
            let stale = before.as_str() != paper.note;
            let mut close = false;
            let response = modal(ctx, egui::Id::unique(("quick-note", *id)), false).show(ctx, |ui| {
                ui.set_width(content_width(ctx, false));
                kit::heading(ui, icons::NOTE_PENCIL, tr!("Quick note", "文献速记"));
                ui.add_space(8.);
                ScrollArea::vertical().max_height((ctx.content_rect().height() - 224.).max(54.)).show(ui, |ui| {
                    ui.add(TextEdit::multiline(text).desired_width(f32::INFINITY).desired_rows(6))
                        .accessible_name(tr!("Quick note", "文献速记"));
                });
                if stale {
                    ui.colored_label(ui.visuals().warn_fg_color, tr!("The note has changed. Reopen to review it.", "速记已变化，请重新打开核对。"));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled_ui(!stale && before != text, |ui| {
                        kit::primary(ui, icons::CHECK, tr!("Save quick note", "保存速记"))
                    }).inner.clicked() {
                        self.flow.send(Command::Organize(vec![*id], Organize::Note(std::mem::take(text))));
                        close = true;
                    }
                    close |= kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked();
                });
            });
            if close || response.should_close() { self.details.note = None; }
            return;
        }
        let Some((id, form)) = self.details.editor.as_mut() else { return };
        let Some(paper) = self.catalog.paper(*id) else { self.details.editor = None; return };
        let report = online_report(&self.catalog, paper);
        let local = paper.reports.is_empty();
        let stale = form.stale(paper, report);
        let mut close = false;
        let modal_id = egui::Id::unique(("paper-metadata", self.bound, *id));
        let response = modal(ctx, modal_id, false).show(ctx, |ui| {
            let width = content_width(ctx, false);
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 7.;
            ui.horizontal(|ui| {
                ui.label(kit::emphasis(tr!("Edit metadata", "编辑元数据"), 19.));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = kit::tool(ui, icons::X, tr!("Close", "关闭")).clicked();
                });
            });
            ui.separator();
            ScrollArea::vertical().id_salt(("metadata-body", *id))
                .max_height((ctx.content_rect().height() - 202.).max(70.))
                .auto_shrink([false, true]).show(ui, |ui| {
                if !local && report.is_none() {
                    ui.colored_label(ui.visuals().warn_fg_color, tr!("The report is offline. Restore it first.", "报告离线，请先恢复原文。"));
                } else if let Some(note) = report {
                    kit::muted(ui, &trf!("Changes to {} require your review.", "将预览对 {} 的改动，确认后才写入。", note.path));
                }
                let title = field_name(Field::Title);
                kit::section(ui, title);
                ui.add(TextEdit::multiline(&mut form.edited.title).desired_rows(2).desired_width(f32::INFINITY))
                    .accessible_name(title);
                if let Some(inferred) = self.display_titles.get(id)
                    && *inferred != form.edited.title
                    && ui.link(tr!("Use the PDF title", "采用 PDF 首页题名")).on_hover_text(inferred).clicked()
                {
                    form.edited.title.clone_from(inferred);
                }
                metadata_pairs(ui, |ui, field| metadata_field(ui, field, &mut form.edited));
                if local {
                    let label = tr!("Tags", "标签");
                    kit::section(ui, label);
                    ui.add(TextEdit::singleline(&mut form.tags).desired_width(f32::INFINITY)
                        .hint_text(tr!("Comma-separated tags", "标签，逗号分隔"))).accessible_name(label);
                }
                kit::section(ui, tr!("Reading status", "阅读状态"));
                ui.horizontal_wrapped(|ui| {
                    for state in [ReadState::Unread, ReadState::Paused, ReadState::Read] {
                        ui.selectable_value(&mut form.state, state, state.label());
                    }
                });
                if stale {
                    ui.colored_label(ui.visuals().warn_fg_color, tr!("This paper changed. Reload to edit the latest version.", "条目已变化，请重新读取最新版本再编辑。"));
                } else if form.edited.title.trim().is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, tr!("Enter a paper title.", "请填写论文题名。"));
                }
            });
            ui.separator();
            let label = if local { tr!("Save metadata", "保存元数据") } else { tr!("Preview changes", "预览报告修改") };
            let can_apply = (local || report.is_some()) && !stale && form.edited() && !form.edited.title.trim().is_empty();
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled_ui(can_apply, |ui| kit::primary(ui, icons::CHECK, label)).inner.clicked() {
                    self.flow.send(Command::Edit(Edit {
                        id: *id,
                        before: form.base.clone(), after: form.edited.clone(),
                        previous_status: form.base_state, status: form.state,
                        tags: local.then(|| (form.base_tags.clone(), form.tags())),
                        report: report.map(|n| (FileRef { root: cx.vault_id, path: n.path.clone() }, n.revision)),
                    }));
                    close = true;
                }
                close |= kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked();
                if stale && kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Reload", "重新读取")).clicked() {
                    *form = Form::new(paper, report);
                }
            });
        });
        if close || response.should_close() { self.details.editor = None; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Shape};

    #[test]
    fn venue_keeps_the_year_on_its_left_before_long_identifiers_split() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut item = Candidate::default();
        for width in [290., 450., 900.] {
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| {
                metadata_pairs(ui, |ui, field| metadata_field(ui, field, &mut item));
            });
            let year = scene.full_text(field_name(Field::Year));
            let venue = scene.full_text(field_name(Field::Venue));
            let doi = scene.full_text("DOI");
            let arxiv = scene.full_text("arXiv");
            assert!(year.right() < venue.left() && (year.top() - venue.top()).abs() <= 1.);
            if width < 400. {
                assert!(doi.bottom() < arxiv.top());
            } else {
                assert!(doi.right() < arxiv.left() && (doi.top() - arxiv.top()).abs() <= 1.);
            }
        }
    }

    #[tokio::test]
    async fn current_version_opens_its_pdf_not_the_search_hit_edition() -> anyhow::Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-versions-").tempdir()?;
        let mut desk = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
        desk.queue.clear();
        let mut panel = Panel::default();
        let mut paper = Paper::default();
        let current = Revision::of(b"current");
        let older = Revision::of(b"previous");
        paper.attach(older, "2401.01234v1", None);
        paper.attach(current, "2401.01234v2", None);
        paper.meta.sha = Some(current);
        let pdf = dir.path().join("current.pdf");
        panel.versions.insert(current, pdf.clone());
        panel.versions.insert(older, dir.path().join("older.pdf"));
        panel.hits.push(rd_library::Hit {
            paper: paper.id, note: None, page: Some((older, 5)),
            field: rd_library::HitField::Original, snippet: String::new(),
        });
        panel.active_row = Some(0);
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut target = None;
        for pressed in [None, Some(true), Some(false)] {
            let mut input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(220., 280.))),
                ..Default::default()
            };
            if let Some(pressed) = pressed {
                let pos = target.expect("current version label fits");
                input.events = vec![Event::PointerMoved(pos), Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                }];
            }
            let output = ctx.run_ui(input, |ui| panel.pdf_versions(ui, &mut desk, &paper));
            if pressed.is_none() {
                target = output.shapes.iter().find_map(|shape| match &shape.shape {
                    Shape::Text(t) if t.galley.text() == "2401.01234v2" && !t.galley.elided =>
                        Some(t.pos + t.galley.size() * 0.5),
                    _ => None,
                });
            }
            output.drop_without_applying_deltas();
        }
        assert!(matches!(desk.queue.pop_front(), Some(Intent::OpenPdf {
            path, sha: Some(sha), page: None, ..
        }) if path == pdf && sha == current));
        Ok(())
    }
}

fn online_report<'a>(catalog: &'a Catalog, paper: &Paper) -> Option<&'a Note> {
    paper.reports.iter().filter_map(|id| catalog.note(*id)).find(|n| n.report && n.online)
}

fn metadata_field(ui: &mut Ui, field: Field, candidate: &mut Candidate) {
    let label = field_name(field);
    kit::section(ui, label);
    ui.add(TextEdit::singleline(field.edit(candidate)).desired_width(f32::INFINITY)
        .margin(egui::Margin::symmetric(8, 5))).accessible_name(label);
}
