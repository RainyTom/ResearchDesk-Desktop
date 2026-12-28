//! Keep graph controls in the center pane. The library rail is shared with papers and chat.
use super::*;
use egui::{Align, Key, Label, Layout, RichText, TextEdit, vec2};

impl Panel {
    pub(in crate::ui::library) fn graph_bar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let width = ui.available_width();
        let mut action = None;
        if self.sky.citations.current().is_some() {
            ui.label(kit::emphasis(name(), 18.));
        } else if let Some(row) = self.sky.view().focus.and_then(|id| self.rows.get(&id)) {
            if kit::tool(ui, icons::ARROW_LEFT, tr!("Previous view", "上一视图")).clicked() {
                action = Some(Action::Back);
            }
            if ui.link(name()).clicked() {
                action = Some(Action::Global);
            }
            ui.weak("/");
            let paper = &self.catalog.papers[*row];
            if width > 620. {
                ui.weak(evolution_title());
                ui.weak("/");
            }
            let w = (ui.available_width() - if width > 570. { 244. } else { 85. }).max(46.);
            ui.add(Label::new(kit::caption(
                ui,
                kit::emphasis(label(paper), 17.),
                w,
                1,
            )))
            .on_hover_text(title(paper, &self.display_titles));
        } else {
            ui.label(kit::emphasis(name(), 18.));
        }
        if width > 565.
            && self.sky.citations.current().is_none()
            && let Some(scene) = &self.sky.view().scene
        {
            ui.add_space(6.);
            let arrows = scene
                .links
                .iter()
                .filter(|link| link.method_change())
                .count();
            if arrows > 0 {
                kit::muted(
                    ui,
                    &trf!(
                        "{} papers · {} links · {} method-change arrows",
                        "{} 篇论文 · {} 条关联 · {} 条方法演进箭头",
                        scene.nodes.len(),
                        scene.links.len(),
                        arrows
                    ),
                );
            } else {
                kit::muted(
                    ui,
                    &trf!(
                        "{} papers · {} links",
                        "{} 篇论文 · {} 条关联",
                        scene.nodes.len(),
                        scene.links.len()
                    ),
                );
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.catalog.papers.is_empty() {
                if self.catalog_ready {
                    self.import_menu(ui, width < 460., cx);
                }
                return;
            }
            let chat = self.chat_open();
            let label = if chat {
                tr!("Back to graph details", "返回关系详情")
            } else {
                tr!("Open library chat", "打开知识库对话")
            };
            if kit::tool(
                ui,
                if chat {
                    icons::GRAPH
                } else {
                    icons::CHAT_CIRCLE_TEXT
                },
                label,
            )
            .clicked()
            {
                self.open_chat(!chat);
            }
            if self.sky.bibliography.pending() {
                ui.spinner()
                    .on_hover_text(tr!("Matching local reference lists", "正在匹配本地文献表"));
            }
            if let Some(error) = self.sky.bibliography.error.as_ref() {
                ui.colored_label(ui.visuals().warn_fg_color, "!")
                    .on_hover_text(error);
            }
        });
        if let Some(action) = action {
            self.graph_action(action, cx);
        }
    }
}

impl View {
    pub(super) fn refresh_search(&mut self, panel: &Panel) {
        self.hits.clear();
        self.current_hit = 0;
        let needle = self.query.trim().to_lowercase();
        if needle.is_empty() {
            return;
        }
        let Some(scene) = &self.scene else {
            return;
        };
        let mut text = String::new();
        for (i, &row) in scene.nodes.iter().enumerate() {
            let paper = &panel.catalog.papers[row];
            let m = &paper.meta;
            let mut fields = [
                title(paper, &panel.display_titles),
                &m.title,
                &m.scheme_name,
                &m.authors,
                &m.year,
                &m.venue,
                &m.doi,
                &m.arxiv,
            ]
            .into_iter()
            .chain(paper.tags.iter().chain(&paper.folders).map(String::as_str));
            if fields.any(|field| {
                text.clear();
                text.extend(field.chars().flat_map(char::to_lowercase));
                text.contains(&needle)
            }) {
                self.hits.push(i);
            }
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, panel: &Panel) -> Option<Action> {
        let width = ui.available_width();
        let mut action = None;
        let mut changed = false;
        let mut go = false;
        let mut next = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4., 4.);
            let hint = tr!("Find a paper, author or tag", "查找论文、作者或标签");
            let extra = if self.focus.is_some() && width >= 610. { 192. } else { 0. };
            let w = (width - 175. - extra).clamp(92., 330.);
            let search = ui
                .add(
                    TextEdit::singleline(&mut self.query)
                        .desired_width(w)
                        .margin(egui::Margin::symmetric(9, 6))
                        .hint_text(hint),
                )
                .accessible_name(hint);
            let enter = search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if search.changed() {
                self.refresh_search(panel);
            }
            if !self.query.is_empty() {
                if kit::tool(ui, icons::X, tr!("Clear search", "清除搜索")).clicked() {
                    self.query.clear();
                    self.refresh_search(panel);
                    self.camera.manual = false;
                    self.fit = true;
                } else if self.hits.is_empty() {
                    kit::muted(ui, tr!("No match", "无匹配"));
                } else {
                    let position = trf!("{} of {}", "{} / {}", self.current_hit + 1, self.hits.len());
                    if ui
                        .button(position)
                        .on_hover_text(tr!("Locate result · Enter", "定位结果 · Enter"))
                        .clicked()
                        || enter
                    {
                        go = true;
                    }
                    if self.hits.len() > 1 {
                        next = kit::tool(ui, icons::CARET_RIGHT, tr!("Next match", "下一个匹配")).clicked();
                    }
                }
            }
            if self.focus.is_some() {
                ui.add_space(6.);
                ui.weak(tr!("Depth", "层数"));
                for d in 1..=3 {
                    if ui.selectable_value(&mut self.depth, d, d.to_string()).changed() {
                        changed = true;
                    }
                }
                if self.can_search_focus(panel)
                    && kit::action(
                        ui,
                        icons::MAGNIFYING_GLASS,
                        tr!("Search these papers", "搜索这些论文"),
                    )
                    .clicked()
                {
                    action = Some(Action::SearchFocused);
                }
            }
            let paper = match self.selected {
                Some(Pick::Node(id)) => Some(id),
                Some(Pick::Pair(..)) => None,
                None => self.focus,
            };
            let citations = ui.add_enabled_ui(paper.is_some(), |ui| {
                kit::action(ui, icons::QUOTES, citations::name())
            }).inner;
            if citations.on_disabled_hover_text(tr!(
                "Select a paper to see its citations.", "选中一篇论文即可查看引用链。"
            )).clicked() && let Some(id) = paper {
                action = Some(Action::Citations(id));
            }
            let settings = kit::tool(ui, icons::SLIDERS_HORIZONTAL, tr!("Graph filters", "图谱筛选"));
            let old = self.filters;
            let layer_counts: Vec<usize> = [
                Layer::Model,
                Layer::Reference,
                Layer::Wiki,
                Layer::Similar,
            ]
            .iter()
            .map(|layer| {
                self.scene.as_ref().map_or(0, |scene| {
                    scene.links.iter().filter(|link| link.layer == *layer).count()
                })
            })
            .collect();
            egui::Popup::menu(&settings).show(|ui| {
                ui.set_width(238.);
                kit::section(ui, tr!("Connections", "关联来源"));
                for (slot, layer) in
                    [Layer::Model, Layer::Reference, Layer::Wiki, Layer::Similar].iter().enumerate()
                {
                    let layer = *layer;
                    let mut enabled = self.filters.has(layer);
                    let label = format!("{} · {}", layer.name(), layer_counts[slot]);
                    if ui.checkbox(&mut enabled, label).changed() {
                        self.filters.toggle(layer);
                    }
                }
                kit::muted(
                    ui,
                    tr!(
                        "Arrows only for paired-excerpt extension/adaptation. Dashed lines are reference mentions.",
                        "箭头仅用于成对摘录的扩展/适配主张。虚线表示文献表提及。"
                    ),
                );
                ui.horizontal(|ui| {
                    kit::muted(ui, tr!("Neighbourhood dots", "邻近圆点"));
                    for group in 0..6 {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(10., 10.),
                            egui::Sense::hover(),
                        );
                        ui.painter_at(rect).circle_filled(
                            rect.center(),
                            3.2,
                            canvas::community(group, ui.visuals().dark_mode),
                        );
                    }
                });
                kit::muted(
                    ui,
                    tr!(
                        "Dot colours group nearby papers, including the orange group; they are not evidence types. Line colours and arrows show evidence.",
                        "圆点颜色按邻近关系分组，包括橙色组，不表示证据类型。线条颜色和箭头才表示证据。"
                    ),
                );
                if self.focus.is_none() {
                    ui.checkbox(&mut self.filters.orphans, tr!("Unconnected papers", "显示孤立论文"));
                }
                let years = panel.relations.year_counts();
                if !years.is_empty() {
                    ui.separator();
                    kit::section(ui, tr!("Published through", "发表时间截至"));
                    ui.weak(tr!(
                        "Undated papers are hidden with a cutoff.",
                        "限定年份时不含年份未知的论文。"
                    ));
                    let current = self
                        .filters
                        .through
                        .map(|y| y.to_string())
                        .unwrap_or_else(|| tr!("All years", "全部年份").into());
                    kit::combo("sky-through").width(180.).selected_text(current).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.filters.through, None, tr!("All years", "全部年份"));
                        for (year, _) in years.iter().rev() {
                            if let Ok(y) = year.parse() {
                                ui.selectable_value(&mut self.filters.through, Some(y), year);
                            }
                        }
                    });
                }
                ui.separator();
                if kit::action(ui, icons::ARROW_COUNTER_CLOCKWISE, tr!("Reset filters", "重置筛选")).clicked()
                {
                    self.filters = Filters::default();
                    ui.close();
                }
            });
            changed |= self.filters != old;
            if self.filters != Filters::default() {
                let label = self.filters.through.map_or_else(
                    || tr!("Filtered", "已筛选").to_string(),
                    |y| trf!("Through {y}", "截至 {y} 年"),
                );
                if ui.link(label).on_hover_text(tr!("Reset filters", "重置筛选")).clicked() {
                    self.filters = Filters::default();
                    changed = true;
                }
            }
        });
        if changed {
            self.redraw();
            self.selected = None;
            self.camera.manual = false;
            ui.ctx().request_repaint();
        } else if (go || next)
            && !self.hits.is_empty()
            && let Some(scene) = &self.scene
        {
            if next {
                self.current_hit = (self.current_hit + 1) % self.hits.len();
            }
            let i = self.hits[self.current_hit];
            self.camera.center = scene.positions[i].to_vec2();
            self.camera.zoom = self.camera.zoom.max(1.15);
            self.camera.manual = true;
            action = Some(Action::Locate(panel.catalog.papers[scene.nodes[i]].id));
        }
        action
    }

    fn footer(&mut self, ui: &mut Ui, panel: &Panel) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            let wide = ui.available_width() > 510.;
            if let Some(pick) = self.selected {
                if kit::tool(ui, icons::X, tr!("Clear selection", "清除选择")).clicked() {
                    action = Some(Action::Clear);
                }
                let button = |ui: &mut Ui, icon, text| {
                    if wide { kit::action(ui, icon, text) } else { kit::tool(ui, icon, text) }
                };
                if let Pick::Node(id) = pick {
                    if self.focus != Some(id) && button(ui, icons::GRAPH, evolution_title()).clicked() {
                        action = Some(Action::Focus(id));
                    }
                    if button(ui, icons::BOOK_OPEN, tr!("Open paper", "打开论文")).clicked() {
                        action = Some(Action::Open(id));
                    }
                }
                let text = if matches!(pick, Pick::Pair(..)) {
                    tr!("Compare papers", "对比两篇")
                } else {
                    tr!("Ask", "提问")
                };
                if button(ui, icons::CHAT_CIRCLE_TEXT, text).clicked() {
                    action = Some(Action::Discuss(pick));
                }
            } else if let Some(id) = self.focus {
                if kit::tool(ui, icons::BOOK_OPEN, tr!("Open paper", "打开论文")).clicked() {
                    action = Some(Action::Open(id));
                }
                if wide && let Some(scene) = &self.scene {
                    if scene.nodes.len() == 1 {
                        kit::muted(ui, tr!("No visible connections yet", "当前范围内还没有关联"));
                    } else if scene.links.iter().any(|e| e.method_change()) {
                        kit::muted(
                            ui,
                            tr!(
                                "→ Extension/adaptation claim from paired excerpts",
                                "→ 基于成对摘录的扩展/适配主张"
                            ),
                        );
                    } else if scene
                        .links
                        .iter()
                        .any(|e| e.layer == Layer::Reference && e.directed)
                    {
                        kit::muted(
                            ui,
                            tr!(
                                "Dashed clue: listed work → paper that lists it",
                                "虚线线索：被列出工作 → 列出它的论文"
                            ),
                        );
                    } else {
                        kit::muted(
                            ui,
                            tr!("Related work · no direction established", "相关工作 · 尚无演进方向依据"),
                        );
                    }
                }
            } else if ui.available_width() > 800. {
                // These are source filters with visible-link counts. Match their colors to the edges.
                let layer_counts: Vec<usize> = [
                    Layer::Model,
                    Layer::Reference,
                    Layer::Wiki,
                    Layer::Similar,
                ]
                .iter()
                .map(|layer| {
                    self.scene.as_ref().map_or(0, |scene| {
                        scene.links.iter().filter(|link| link.layer == *layer).count()
                    })
                })
                .collect();
                for (slot, layer) in
                    [Layer::Model, Layer::Reference, Layer::Wiki, Layer::Similar].iter().enumerate()
                {
                    let layer = *layer;
                    let on = self.filters.has(layer);
                    let color =
                        if on { layer.color(ui.visuals().dark_mode) } else { ui.visuals().weak_text_color() };
                    let text =
                        RichText::new(format!("{} · {}", layer.name(), layer_counts[slot]))
                            .size(12.5)
                            .color(color);
                    let text = if on { text } else { text.strikethrough() };
                    let (rect, swatch) =
                        ui.allocate_exact_size(egui::vec2(20., 12.), egui::Sense::click());
                    {
                        let painter = ui.painter_at(rect);
                        let y = rect.center().y;
                        let start = egui::pos2(rect.left() + 1., y);
                        let stop = egui::pos2(rect.right() - 1., y);
                        let swatch_color = if layer == Layer::Similar {
                            color.gamma_multiply(0.35)
                        } else {
                            color
                        };
                        let stroke = egui::Stroke::new(
                            match layer {
                                Layer::Model => 1.15,
                                Layer::Reference => 0.9,
                                Layer::Wiki => 1.2,
                                Layer::Similar => 0.85,
                            },
                            swatch_color,
                        );
                        if layer == Layer::Reference || layer == Layer::Model {
                            let (dash, step) = if layer == Layer::Reference {
                                (3.5, 6.5)
                            } else {
                                (6.7, 10.)
                            };
                            let mut x = start.x;
                            while x < stop.x {
                                let end = (x + dash).min(stop.x);
                                painter.line_segment(
                                    [egui::pos2(x, y), egui::pos2(end, y)],
                                    stroke,
                                );
                                x += step;
                            }
                        } else {
                            painter.line_segment([start, stop], stroke);
                        }
                    }
                    if swatch.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let mut arrow_clicked = false;
                    if layer == Layer::Model {
                        let (rect, arrow_swatch) = ui.allocate_exact_size(
                            egui::vec2(20., 12.),
                            egui::Sense::click(),
                        );
                        {
                            let painter = ui.painter_at(rect);
                            let y = rect.center().y;
                            let start = egui::pos2(rect.left() + 1., y);
                            let stop = egui::pos2(rect.right() - 1., y);
                            painter.line_segment(
                                [start, stop],
                                egui::Stroke::new(1.5, color),
                            );
                            let base = egui::pos2(stop.x - 5., y);
                            let wing = egui::vec2(0., 2.2);
                            painter.add(egui::Shape::convex_polygon(
                                vec![stop, base + wing, base - wing],
                                color,
                                egui::Stroke::NONE,
                            ));
                        }
                        if arrow_swatch.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        arrow_clicked = arrow_swatch
                            .on_hover_text(tr!(
                                "Solid arrow: paired-excerpt extension/adaptation claim",
                                "实线箭头：基于成对摘录的扩展/适配主张"
                            ))
                            .clicked();
                    }
                    let button = ui.add(egui::Button::new(text).frame_when_inactive(false));
                    let tip = match layer {
                        Layer::Model => tr!(
                            "Solid arrows are paired-excerpt extension/adaptation claims. Dashed lines are other AI readings. Check both sources.",
                            "实线箭头是基于成对摘录的扩展/适配主张。虚线是其他无方向的 AI 解读，可回查双方出处。"
                        ),
                        Layer::Reference => tr!(
                            "Thin dashed clue from a listed work to the paper that lists it. A mention alone is not a method change.",
                            "细虚线线索：从被列出工作指向列出它的论文。仅凭提及不能判定方法演进。"
                        ),
                        Layer::Wiki => tr!(
                            "Explicit links between reading reports.",
                            "精读报告之间的双链，不一定是论文引用。"
                        ),
                        Layer::Similar => tr!(
                            "Faintest lines: shared terms, authors or topics; not citations.",
                            "最淡的线：共同作者、题名用词或主题，不代表引用。"
                        ),
                    };
                    let swatch = swatch.on_hover_text(tip);
                    if arrow_clicked || swatch.clicked() || button.on_hover_text(tip).clicked() {
                        self.filters.toggle(layer);
                        self.redraw();
                        self.camera.manual = false;
                        ui.ctx().request_repaint();
                    }
                }
            } else if wide {
                let text = if panel.catalog.papers.len() == 1 {
                    tr!("Only one paper in this library", "知识库中只有一篇论文")
                } else {
                    tr!("Double-click to explore · Drag to move", "双击论文查看演进 · 拖动画布移动")
                };
                kit::muted(ui, text);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if kit::tool(ui, icons::CROSSHAIR, tr!("Fit network", "适应画布")).clicked() {
                    self.camera.manual = false;
                    self.fit = true;
                    ui.ctx().request_repaint();
                }
                if kit::tool(ui, icons::MAGNIFYING_GLASS_PLUS, tr!("Zoom in", "放大")).clicked() {
                    self.camera.zoom_at(self.area, self.area.center(), 1.25);
                }
                if wide {
                    ui.label(RichText::new(format!("{:.0}%", self.camera.zoom * 100.)).size(12.).weak());
                }
                if kit::tool(ui, icons::MAGNIFYING_GLASS_MINUS, tr!("Zoom out", "缩小")).clicked() {
                    self.camera.zoom_at(self.area, self.area.center(), 0.8);
                }
            });
        });
        action
    }
}

impl Sky {
    pub(super) fn display(&mut self, ui: &mut Ui, panel: &Panel, cx: &mut Desk) -> Option<Action> {
        if panel.loading || !panel.catalog_ready {
            ui.spinner();
            return None;
        }
        if panel.catalog.papers.is_empty() {
            ui.add_space((ui.available_height() * 0.37).max(0.));
            ui.vertical_centered(|ui| {
                ui.label(
                    kit::icon(icons::GRAPH)
                        .size(38.)
                        .color(ui.visuals().hyperlink_color),
                );
                ui.label(kit::emphasis(tr!("No papers yet", "还没有论文"), 18.));
                ui.label(tr!(
                    "Import a paper to start your paper universe.",
                    "导入论文后，就能在这里查看它们之间的联系。"
                ));
            });
            return None;
        }
        self.sync(panel, cx, ui.ctx());
        if let Some(id) = self.citations.current() {
            return self.citations.show(
                ui,
                panel,
                cx,
                id,
                &self.view().filters,
                &self.bibliography,
                self.graph.as_deref()?,
            );
        }
        let mut graph = self
            .review
            .as_mut()
            .and_then(|(thread, pane)| pane.split(ui, cx, *thread));
        if self
            .review
            .as_ref()
            .is_some_and(|(_, pane)| !pane.is_open())
        {
            self.review = None;
        }
        let ui = graph.as_mut().unwrap_or(ui);
        let view = self.local.as_mut().unwrap_or(&mut self.global);
        let mut action = view.toolbar(ui, panel);
        ui.add_space(6.);
        if let Some(err) = &view.failed {
            ui.colored_label(ui.visuals().error_fg_color, err);
            return action;
        }
        if view.scene.is_none() {
            ui.spinner();
            return action;
        }
        if view.scene.as_ref().is_some_and(|s| s.nodes.is_empty()) {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.34);
                ui.label(tr!(
                    "No papers match these filters",
                    "没有符合筛选条件的论文"
                ));
                if ui.button(tr!("Reset filters", "重置筛选")).clicked() {
                    view.filters = Filters::default();
                    view.redraw();
                }
            });
            return action;
        }
        if let Some(a) = view.canvas(ui, panel, self.graph.as_ref().unwrap()) {
            action = Some(a);
        }
        ui.add_space(3.);
        if let Some(a) = view.footer(ui, panel) {
            action = Some(a);
        }
        action
    }
}
