use super::*;

impl Panel {
    pub(super) fn library_bar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let compact = ui.available_width() < 530.;
        ui.horizontal(|ui| {
            ui.set_min_height(38.);
            ui.spacing_mut().item_spacing.x = 4.;
            let title = match self.page {
                Page::Home => tr!("Chat", "对话"),
                Page::Papers if self.evidence_mode() => tr!("Evidence Search", "证据检索"),
                Page::Papers => tr!("Papers", "论文"),
                Page::Map => {
                    self.graph_bar(ui, cx);
                    return;
                }
            };
            if self.page != Page::Home {
                ui.label(kit::emphasis(title, 18.));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.landing() {
                    self.import_menu(ui, compact, cx);
                }
                if self.page != Page::Home && !self.landing() {
                    let label = if self.chat_open() {
                        tr!("Back to details", "返回详情")
                    } else {
                        tr!("Open AI pane", "打开 AI 面板")
                    };
                    let glyph = if self.chat_open() {
                        icons::BOOK_OPEN
                    } else {
                        icons::CHAT_CIRCLE_TEXT
                    };
                    if kit::tool(ui, glyph, label).clicked() {
                        self.open_chat(!self.chat_open());
                    }
                }
            });
        });
        ui.add_space(4.);
    }

    pub(super) fn home_chat(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let size = ui.available_size().min(ui.clip_rect().size());
        // The paper trail is a split-pane surface, not a composer column:
        // only a genuinely open trail gets the full available width; the
        // normal chat keeps the studio column cap.
        let width = if self.chat.trail_open() {
            size.x
        } else {
            size.x.min(crate::ui::conversation::studio::COLUMN)
        };
        let (mut rect, _) = ui.allocate_exact_size(egui::vec2(width, size.y), egui::Sense::hover());
        rect.min.x += (size.x - width) / 2.;
        rect.max.x = rect.min.x + width;
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.shrink_clip_rect(rect);
        self.chat_panel(&mut child, cx);
    }

    pub(super) fn knowledge_nav(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if kit::nav_row(
            ui,
            false,
            icons::NOTE_PENCIL,
            tr!("New chat", "新建会话"),
            None,
        )
        .clicked()
        {
            self.switch_chat(None, cx);
        }
        for (page, icon, label) in [
            (Page::Home, icons::CHAT_CIRCLE_TEXT, tr!("Chat", "对话")),
            (Page::Map, icons::GRAPH, super::sky::name()),
        ] {
            if kit::nav_row(
                ui,
                self.page == page && !self.report_mode && !cx.reading,
                icon,
                label,
                None,
            )
            .clicked()
            {
                if page == Page::Map && self.page == Page::Map && !cx.reading && !self.report_mode {
                    self.sky.return_to_library();
                }
                self.page = page;
                cx.emit(Intent::LibraryCenter);
            }
        }
        // Evidence Search is the ranked route into the same Papers surface:
        // it only retunes the query, never a separate page or data path.
        let evidence_active =
            self.page == Page::Papers && self.evidence_mode() && !self.report_mode && !cx.reading;
        if kit::nav_row(
            ui,
            evidence_active,
            icons::MAGNIFYING_GLASS,
            tr!("Evidence Search", "证据检索"),
            None,
        )
        .on_hover_text(tr!(
            "Search papers by ranked evidence",
            "按相关证据排序检索文献"
        ))
        .clicked()
            && self.begin_evidence_search(cx, None, None)
        {
            cx.emit(Intent::LibraryCenter);
        }
    }

    pub(super) fn context_overview(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.catalog.papers.is_empty() {
            return;
        }
        kit::heading(ui, icons::BOOKS, tr!("Library context", "文献库资料"));
        kit::section(ui, tr!("Recent papers", "最近论文"));
        ui.add_space(5.);
        for paper in cx.papers.iter().rev().take(5) {
            let glyph = if paper.pdf.is_some() {
                icons::FILE_PDF
            } else {
                icons::FILE_TEXT
            };
            if kit::nav_row(ui, false, glyph, &paper.title, None)
                .on_hover_text(&paper.title)
                .clicked()
            {
                self.ask_library(paper.id);
            }
        }
        let top = self.relations.topics();
        if !top.is_empty() {
            ui.add_space(12.);
            kit::section(ui, tr!("Top topics", "热门主题"));
        }
        let mut picked = None;
        for topic in top.iter().take(5) {
            let glyph = if topic.tag { icons::TAG } else { icons::FOLDER };
            if kit::nav_row(
                ui,
                false,
                glyph,
                &topic.name,
                Some(&topic.count.to_string()),
            )
            .clicked()
            {
                picked = Some((topic.name.clone(), topic.tag));
            }
        }
        if let Some((name, tag)) = picked {
            let mut query = LibraryQuery::default();
            if tag {
                query.tag = name;
            } else {
                query.folder = name;
            }
            self.field_filter(query);
        }
        self.related(ui);
    }

    fn field_filter(&mut self, query: LibraryQuery) {
        self.view.query = query;
        self.query_override = true;
        self.search_at = Some(Instant::now());
        self.page = Page::Papers;
    }
}
