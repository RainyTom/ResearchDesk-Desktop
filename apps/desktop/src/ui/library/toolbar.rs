use super::{Panel, columns, selection_tint};
use crate::{
    desk::Desk,
    flow::library::Layout,
    ui::kit::{self, icons},
};
use egui::{Align, Button, Frame, Label, Margin, RichText, Stroke, TextEdit, Ui, vec2};
use rd_core::{tr, trf};
use rd_library::{LibraryQuery, RetrievalMode, SearchArea};

pub(super) fn retrieval_label(mode: RetrievalMode) -> &'static str {
    match mode {
        RetrievalMode::Literal => tr!("Exact", "精确"),
        RetrievalMode::Hybrid => tr!("Hybrid", "混合"),
        RetrievalMode::Reranked => tr!("Reranked", "重排"),
    }
}

pub(super) fn area_name(area: SearchArea) -> &'static str {
    match area {
        SearchArea::All => tr!("Full text", "全文"),
        SearchArea::Metadata => tr!("Title & metadata", "题名与元数据"),
        SearchArea::Notes => tr!("Notes & reports", "笔记与报告"),
        SearchArea::Original => tr!("PDF text", "PDF 原文"),
        SearchArea::Translation => tr!("Translations", "译文"),
    }
}

fn layout_label(layout: Layout) -> (&'static str, &'static str) {
    match layout {
        Layout::List => (icons::LIST_BULLETS, tr!("List", "列表")),
        Layout::Table => (icons::TABLE, tr!("Table", "表格")),
        Layout::Preview => (icons::ROWS, tr!("Preview", "预览表格")),
    }
}

pub(super) fn filtered(q: &LibraryQuery) -> bool {
    q.project.is_some() || q.status.is_some()
        || !q.tag.is_empty() || !q.folder.is_empty() || !q.year.is_empty() || !q.venue.is_empty()
        || q.has_pdf || q.retrieval != RetrievalMode::Literal
        || q.constellation.is_some()
}

fn scope_menu(ui: &mut Ui, area: &mut SearchArea, compact: bool) {
    let name = tr!("Search scope", "检索范围");
    let scope = area_name(*area);
    let caret = kit::icon(icons::CARET_DOWN).size(13.);
    let button = if compact {
        Button::new((kit::icon(icons::FUNNEL).size(15.), caret))
    } else {
        Button::new((RichText::new(scope).size(13.), caret))
    };
    let button = ui.add(button.frame_when_inactive(false).gap(4.))
        .accessible_name(name)
        .on_hover_text(trf!("Search scope: {scope}", "检索范围：{scope}"));
    egui::Popup::menu(&button).show(|ui| {
        ui.set_width(218_f32.min(ui.ctx().content_rect().width() - 42.));
        kit::section(ui, name);
        for (option, icon) in [
            (SearchArea::All, icons::MAGNIFYING_GLASS), (SearchArea::Metadata, icons::LIST),
            (SearchArea::Notes, icons::NOTEBOOK), (SearchArea::Original, icons::FILE_PDF),
            (SearchArea::Translation, icons::GLOBE),
        ] {
            if kit::menu_option(ui, *area == option, icon, area_name(option), "").clicked() {
                *area = option;
                ui.close();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton};

    #[test]
    fn expanded_controls_share_the_search_row_only_when_they_fit() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = Panel::default();
        panel.view.query.area = SearchArea::Translation;
        panel.view.layout = Layout::Table;
        for width in [290., 450., 900.] {
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| panel.toolbar(ui));
            let view = scene.button(tr!("View and sort", "视图与排序"));
            let columns = scene.button(tr!("Columns", "显示列"));
            let scope = scene.button(tr!("Search scope", "检索范围"));
            assert!(columns.right() <= view.left());
            if width == 900. {
                assert!(scope.right() <= columns.left());
                scene.full_text(tr!("Table", "表格"));
                scene.full_text(tr!("Translations", "译文"));
            } else {
                assert!(scope.top() >= view.bottom());
            }
        }
    }

    #[tokio::test]
    async fn import_buttons_open_the_chooser_directly_without_a_picker_or_menu() -> anyhow::Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-import-open-").tempdir()?;
        let desk = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = Panel::default();
        for (compact, label, width) in [
            (false, tr!("Import", "导入论文"), 900.),
            (true, tr!("Import papers", "导入论文"), 320.),
        ] {
            panel.imports.open = false;
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| {
                panel.import_menu(ui, compact, &desk)
            });
            let button = scene.button(label);
            for pressed in [true, false] {
                let pos = button.center();
                let events = vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    },
                ];
                kit::geometry::draw(&ctx, width, events, |ui| {
                    panel.import_menu(ui, compact, &desk)
                });
            }
            assert!(
                panel.imports.open && !panel.imports.busy && !panel.imports.has_pending(),
                "ordinary Import must reveal the chooser, not start a picker"
            );
            panel.imports.open = false;
        }
        Ok(())
    }

    #[tokio::test]
    async fn welcome_import_button_opens_the_chooser_directly() -> anyhow::Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-welcome-import-").tempdir()?;
        let mut desk = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = Panel::default();
        let scene = kit::geometry::draw(&ctx, 900., vec![], |ui| {
            panel.empty_library(ui, &mut desk)
        });
        let button = scene.button(tr!("Import papers", "导入论文"));
        for pressed in [true, false] {
            let pos = button.center();
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ];
            kit::geometry::draw(&ctx, 900., events, |ui| {
                panel.empty_library(ui, &mut desk)
            });
        }
        assert!(
            panel.imports.open && !panel.imports.busy && !panel.imports.has_pending(),
            "welcome Import papers must reveal the chooser, not a menu or picker"
        );
        Ok(())
    }

    #[test]
    fn long_filter_keeps_a_clickable_remove_button_without_clearing_other_filters() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut query = LibraryQuery {
            tag: "graph".into(),
            venue: "International Conference on Very Large Scientific Collections".into(),
            ..Default::default()
        };
        let scene = kit::geometry::draw(&ctx, 290., vec![], |ui| applied_filters(ui, &mut query, false));
        let name = trf!("Venue: {}", "会议 / 期刊: {}", query.venue);
        let remove = scene.button(&trf!("Remove filter: {name}", "取消筛选：{name}"));
        for pressed in [true, false] {
            let pos = remove.center();
            let events = vec![Event::PointerMoved(pos), Event::PointerButton {
                pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }];
            kit::geometry::draw(&ctx, 290., events, |ui| applied_filters(ui, &mut query, false));
        }
        assert!(query.venue.is_empty());
        assert_eq!(query.tag, "graph");
    }

    #[test]
    fn evidence_filters_count_as_filters_and_their_chips_clear_only_themselves() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut query = LibraryQuery {
            tag: "graph".into(),
            has_pdf: true,
            retrieval: RetrievalMode::Hybrid,
            ..Default::default()
        };
        assert!(filtered(&query));
        let scene = kit::geometry::draw(&ctx, 290., vec![], |ui| applied_filters(ui, &mut query, false));
        let mode_remove = scene.button(&trf!(
            "Remove filter: {}",
            "取消筛选：{}",
            retrieval_label(RetrievalMode::Hybrid)
        ));
        let pdf_remove = scene.button(&trf!(
            "Remove filter: {}",
            "取消筛选：{}",
            tr!("Has PDF", "有原文 PDF")
        ));
        click(&ctx, mode_remove.center(), &mut query);
        assert_eq!(query.retrieval, RetrievalMode::Literal);
        assert!(query.has_pdf, "mode chip must not clear the PDF facet");
        click(&ctx, pdf_remove.center(), &mut query);
        assert!(!query.has_pdf);
        assert_eq!(query.tag, "graph", "mode chips must not clear other facets");
        assert!(!filtered(&LibraryQuery {
            retrieval: RetrievalMode::Literal,
            ..Default::default()
        }));
        // With the evidence bar visible its single row owns mode/PDF; other
        // scope tags stay, and no duplicate chip switches appear.
        let mut scoped = LibraryQuery {
            tag: "graph".into(),
            has_pdf: true,
            retrieval: RetrievalMode::Hybrid,
            ..Default::default()
        };
        let scene = kit::geometry::draw(&ctx, 290., vec![], |ui| applied_filters(ui, &mut scoped, true));
        assert!(scene.buttons(&trf!(
            "Remove filter: {}",
            "取消筛选：{}",
            retrieval_label(RetrievalMode::Hybrid)
        )).is_empty());
        assert!(scene.buttons(&trf!(
            "Remove filter: {}",
            "取消筛选：{}",
            tr!("Has PDF", "有原文 PDF")
        )).is_empty());
        scene.button(&trf!("Remove filter: {}", "取消筛选：{}", "Tag: graph"));
        assert!(scoped.has_pdf && scoped.retrieval == RetrievalMode::Hybrid);
    }

    #[test]
    fn constellation_chip_counts_scope_even_when_empty_and_clears_only_itself() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut query = LibraryQuery {
            tag: "graph".into(),
            constellation: Some([rd_core::PaperId::new(), rd_core::PaperId::new()]
                .into_iter()
                .collect()),
            ..Default::default()
        };
        assert_eq!(query.retrieval, RetrievalMode::Literal, "chip shows even in Exact");
        assert!(filtered(&query));
        let scene = kit::geometry::draw(&ctx, 290., vec![], |ui| applied_filters(ui, &mut query, false));
        let remove = scene.button(&trf!(
            "Remove filter: {}",
            "取消筛选：{}",
            trf!("Paper universe · 2 papers", "论文宇宙 · 2 篇")
        ));
        click(&ctx, remove.center(), &mut query);
        assert!(query.constellation.is_none());
        assert_eq!(query.tag, "graph", "removing the scope keeps other facets");
        // Some(empty) is a real no-results scope: still filtered, still a chip.
        let mut empty = LibraryQuery {
            constellation: Some(Default::default()),
            ..Default::default()
        };
        assert!(filtered(&empty));
        let scene = kit::geometry::draw(&ctx, 290., vec![], |ui| applied_filters(ui, &mut empty, false));
        scene.button(&trf!(
            "Remove filter: {}",
            "取消筛选：{}",
            trf!("Paper universe · 0 papers", "论文宇宙 · 0 篇")
        ));
        assert!(empty.constellation.is_some(), "rendering never broadens the scope");
    }

    fn click(ctx: &egui::Context, pos: egui::Pos2, query: &mut LibraryQuery) {
        for pressed in [true, false] {
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ];
            kit::geometry::draw(ctx, 290., events, |ui| applied_filters(ui, query, false));
        }
    }
}

fn search(ui: &mut Ui, query: &mut LibraryQuery, id: egui::Id) {
    let focused = ui.memory(|memory| memory.focused() == Some(id));
    let state = if focused { egui::widget_style::WidgetState::Active } else { egui::widget_style::WidgetState::Inactive };
    let width = ui.available_width();
    crate::ui::theme::fields::frame(ui.visuals(), state)
        .inner_margin(Margin::symmetric(8, 2)).show(ui, |ui| {
            ui.spacing_mut().button_padding = vec2(4., 1.);
            ui.spacing_mut().item_spacing.x = 5.;
            ui.spacing_mut().interact_size.y = 28.;
            let scope_width = kit::text_width(ui, RichText::new(area_name(query.area)).size(13.));
            let compact = width < scope_width + 226.;
            ui.horizontal(|ui| {
                if width >= 240. {
                    ui.add(Label::new(kit::icon(icons::MAGNIFYING_GLASS).weak()).selectable(false));
                }
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    scope_menu(ui, &mut query.area, compact);
                    if !compact {
                        ui.separator();
                    }
                    if !query.text.is_empty() && kit::tool(ui, icons::X, tr!("Clear search", "清空搜索")).clicked() {
                        query.text.clear();
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                    ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                        let label = tr!("Search papers", "搜索文献");
                        let hint = if compact && query.area != SearchArea::All {
                            area_name(query.area)
                        } else if ui.available_width() >= 218. && query.area == SearchArea::All {
                            tr!("Search titles, authors or text", "搜索题名、作者或正文")
                        } else {
                            label
                        };
                        ui.add_sized([ui.available_width(), 28.], TextEdit::singleline(&mut query.text)
                            .id(id).frame(Frame::NONE).margin(Margin::ZERO)
                            .align(egui::Align2::LEFT_CENTER).hint_text(hint)).accessible_name(label);
                    });
                });
            });
        });
}

fn remove_chip(ui: &mut Ui, value: &str) -> bool {
    let caption = trf!("Remove filter: {value}", "取消筛选：{value}");
    let width = ui.max_rect().width() - ui.spacing().button_padding.x * 2. - 20.;
    let text = kit::caption(ui, RichText::new(value).size(13.), width, 1);
    let button = Button::new((text, kit::icon(icons::X).size(12.)))
        .gap(5.).fill(selection_tint(ui)).stroke(Stroke::NONE);
    ui.add(button).accessible_name(&caption).on_hover_text(caption).clicked()
}

fn applied_filters(ui: &mut Ui, q: &mut LibraryQuery, evidence_bar_visible: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = 23.;
        ui.spacing_mut().item_spacing.x = 5.;
        if q.project.is_some() && remove_chip(ui, tr!("Linked papers only", "仅已关联文献")) {
            q.project = None;
        }
        // A constellation scope, even an empty one, is an active restriction
        // in every mode; it is removed only by this explicit chip.
        let constellation_count = q.constellation.as_ref().map(|set| set.len());
        if let Some(count) = constellation_count
            && remove_chip(
                ui,
                &trf!("Paper universe · {count} papers", "论文宇宙 · {count} 篇"),
            )
        {
            q.constellation = None;
        }
        // Mode and PDF facets are switched by the evidence bar's single
        // responsive row when it is visible; chips there would duplicate it.
        // Every other active scope tag is preserved either way.
        if !evidence_bar_visible && q.has_pdf && remove_chip(ui, tr!("Has PDF", "有原文 PDF")) {
            q.has_pdf = false;
        }
        if !evidence_bar_visible && q.retrieval != RetrievalMode::Literal
            && remove_chip(ui, retrieval_label(q.retrieval))
        {
            q.retrieval = RetrievalMode::Literal;
        }
        if let Some(status) = q.status && remove_chip(ui, status.label()) {
            q.status = None;
        }
        for (field, name) in [
            (&mut q.tag, tr!("Tag", "标签")), (&mut q.folder, tr!("Folder", "文件夹")),
            (&mut q.year, tr!("Year", "年份")), (&mut q.venue, tr!("Venue", "会议 / 期刊")),
        ] {
            if !field.is_empty() && remove_chip(ui, &format!("{name}: {field}")) {
                field.clear();
            }
        }
    });
}

impl Panel {
    pub(super) fn waiting_for_results(&self) -> bool {
        self.loading || self.searching || self.query_sent.as_ref() != Some(&self.view.query)
    }

    fn caption(&self, ui: &mut Ui) {
        let multiple = self.selection.len() > 1;
        let matches = !self.view.query.text.trim().is_empty();
        let label = if multiple {
            tr!("Selected", "已选")
        } else if matches {
            tr!("Matches", "匹配结果")
        } else if filtered(&self.view.query) {
            tr!("Papers", "文献")
        } else {
            tr!("All papers", "全部文献")
        };
        ui.label(kit::emphasis(label, 19.));
        if self.waiting_for_results() {
            ui.spinner().on_hover_text(tr!("Loading papers and notes", "正在读取文献与笔记"));
            return;
        }
        if self.evidence_mode() && !multiple {
            // The evidence bar's single scope/count line is this mode's
            // only count receipt; a badge here would repeat the number.
            return;
        }
        let n = if multiple { self.selection.len() } else { self.hits.len() };
        Frame::NONE.fill(ui.visuals().faint_bg_color).corner_radius(6)
            .inner_margin(Margin::symmetric(7, 2)).show(ui, |ui| {
                ui.label(RichText::new(n.to_string()).size(13.).weak());
            }).response.on_hover_ui(|ui| {
                if multiple {
                    ui.label(trf!("{} selected", "已选 {} 篇", self.selection.len()));
                }
                let count = match (matches, self.hits.len()) {
                    (true, 1) => tr!("1 match", "1 条匹配").to_owned(),
                    (true, n) => trf!("{n} matches", "{n} 条匹配"),
                    (false, 1) => tr!("1 paper", "1 篇文献").to_owned(),
                    (false, n) => trf!("{n} papers", "{n} 篇文献"),
                };
                ui.label(count);
                ui.label(trf!("Search scope: {}", "检索范围：{}", area_name(self.view.query.area)));
                let indexed: usize = self.progress.values().map(|p| p.indexed).sum();
                let total: usize = self.progress.values().map(|p| p.total as usize).sum();
                if total > 0 {
                    ui.label(trf!("PDF pages indexed: {indexed}/{total}", "原文索引 {indexed}/{total} 页"));
                }
            });
    }

    fn view_menu(&mut self, ui: &mut Ui, compact: bool) {
        let name = tr!("View and sort", "视图与排序");
        let (glyph, layout) = layout_label(self.view.layout);
        let caret = kit::icon(icons::CARET_DOWN).size(13.);
        let button = if compact {
            Button::new((kit::icon(glyph), caret))
        } else {
            Button::new((kit::icon(glyph), layout, caret))
        };
        let button = ui.add(button.gap(4.).frame_when_inactive(false).min_size(vec2(38., 30.)))
            .accessible_name(name).on_hover_text(format!("{name} · {layout}"));
        egui::Popup::menu(&button).show(|ui| {
            ui.set_width(226.);
            kit::section(ui, tr!("View", "视图"));
            for layout in [Layout::List, Layout::Table, Layout::Preview] {
                let (glyph, label) = layout_label(layout);
                if kit::choice(ui, self.view.layout == layout, glyph, label).clicked() {
                    self.view.layout = layout;
                    self.scroll_to = self.active_row;
                    ui.close();
                }
            }
            ui.separator();
            kit::section(ui, tr!("Sort by", "排序"));
            columns::sorting_menu(ui, &mut self.view.query);
            ui.separator();
            if !self.selection.is_empty()
                && kit::action(ui, icons::GLOBE, tr!("Fetch selected metadata…", "拉取选中项元数据…")).clicked()
            {
                self.fetch_selection();
                ui.close();
            }
            if kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Refresh library", "刷新文献库")).clicked() {
                self.refresh();
                ui.close();
            }
        });
    }

    /// Ordinary Import opens the import chooser directly: its first view leads
    /// with Import PDF and Import DOI. No file picker or menu comes first.
    /// BibTeX, title/arXiv search, manual entry and (when enabled) Zotero stay
    /// one click further inside that dialog; missing-PDF recovery keeps its
    /// own button here because it needs the live vault scope.
    pub(super) fn import_menu(&mut self, ui: &mut Ui, compact: bool, cx: &Desk) {
        if !self.missing.is_empty() {
            let label = trf!("Find missing PDFs ({})…", "找回缺失 PDF（{}）…", self.missing.len());
            let tip = tr!(
                "Search a local folder and subfolders for byte-identical originals. Review before copying.",
                "只读扫描本机目录及子目录，仅匹配内容完全一致的原件，复制前先确认。"
            );
            let clicked = if compact {
                kit::tool(ui, icons::FOLDER_OPEN, &label).on_hover_text(tip).clicked()
            } else {
                kit::action(ui, icons::FOLDER_OPEN, &label).on_hover_text(tip).clicked()
            };
            if clicked {
                self.start_recovery(ui, cx);
            }
        }
        let button = if compact {
            kit::tool(ui, icons::PLUS, tr!("Import papers", "导入论文"))
        } else {
            kit::primary(ui, icons::PLUS, tr!("Import", "导入论文"))
        }.on_hover_text(crate::ui::shell::Shortcut::Import.tip(ui, tr!("Import a PDF or by DOI", "导入 PDF 或按 DOI 导入")));
        if button.clicked() {
            self.imports.open_import();
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui) {
        let search_id = ui.make_persistent_id("paper-search");
        let inline = ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = 32.;
            ui.spacing_mut().item_spacing.x = 6.;
            self.caption(ui);
            let room = ui.available_width();
            let padding = 2. * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
            let fetch = self.selection.len() > 1 && room >= 158.;
            let controls = 64. + padding * 2. + if fetch { 18. + padding } else { 0. };
            let inline = room >= controls + 336.;
            let extra = room - controls - if inline { 336. } else { 0. };
            let columns = kit::text_width(ui, RichText::new(tr!("Columns", "显示列"))) + 6.;
            let layout = kit::text_width(ui, RichText::new(layout_label(self.view.layout).1)) + 4.;
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                self.view_menu(ui, extra < layout);
                self.column_menu(ui, extra < layout + columns);
                if fetch && kit::tool(ui, icons::GLOBE, tr!("Fetch selected metadata…", "批量拉取元数据…")).clicked() {
                    self.fetch_selection();
                }
                if inline {
                    let w = (ui.available_width() - 8.).min(520.);
                    ui.allocate_ui_with_layout(vec2(w, 34.), egui::Layout::left_to_right(Align::Center), |ui| {
                        search(ui, &mut self.view.query, search_id);
                    });
                }
            });
            inline
        }).inner;
        if !inline {
            search(ui, &mut self.view.query, search_id);
        }
        let evidence = self.evidence_mode();
        // In evidence mode the bar owns the mode/PDF switches; when no
        // other scope chip is active the chip row would be an empty dead
        // row, so skip it and its spacing entirely. Standard Papers is
        // unchanged: outside evidence mode every filtered() cause shows
        // a chip here, and retrieval/has_pdf only filter in evidence mode.
        let chip_visible = self.view.query.project.is_some()
            || self.view.query.constellation.is_some()
            || self.view.query.status.is_some()
            || !self.view.query.tag.is_empty()
            || !self.view.query.folder.is_empty()
            || !self.view.query.year.is_empty()
            || !self.view.query.venue.is_empty()
            || (!evidence
                && (self.view.query.has_pdf
                    || self.view.query.retrieval != RetrievalMode::Literal));
        if chip_visible {
            ui.add_space(2.);
            applied_filters(ui, &mut self.view.query, evidence);
        }
        ui.add_space(5.);
    }

    pub(super) fn empty_library(&mut self, ui: &mut Ui, _cx: &mut Desk) {
        use crate::ui::welcome;
        welcome::intro(ui, welcome::Space::Library, |ui| {
            let import = welcome::launch(ui, icons::PLUS, tr!("Import papers", "导入论文"), true);
            if import.clicked() {
                self.imports.open_import();
            }
        });
    }

    pub(super) fn no_results(&mut self, ui: &mut Ui) {
        ui.add_space(((ui.available_height() - 140.) * 0.32).max(0.));
        ui.vertical_centered(|ui| {
            ui.label(kit::icon(icons::MAGNIFYING_GLASS).size(26.).weak());
            ui.label(kit::emphasis(tr!("No matching papers", "没有匹配的文献"), 16.));
            if (filtered(&self.view.query) || !self.view.query.text.is_empty())
                && kit::action(ui, icons::ERASER, tr!("Clear search and filters", "清空搜索与筛选")).clicked()
            {
                self.view.query = LibraryQuery::default();
                self.evidence_view = false;
            }
        });
    }
}
