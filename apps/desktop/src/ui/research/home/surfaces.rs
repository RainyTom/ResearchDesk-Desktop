use super::*;
use crate::flow::research::versions::{Commit, papers::Role};
use egui::{Align, Color32, Frame, Layout, Margin, RichText, Stroke, vec2};

pub(super) fn frame(ui: &Ui, fill: Color32, padding: i8) -> Frame {
    Frame::NONE
        .fill(fill)
        .corner_radius(13)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .inner_margin(Margin::same(padding))
}

pub(super) fn stamp(ui: &mut Ui, icon: &'static str, ink: Color32, side: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(side, side), egui::Sense::hover());
    ui.painter().rect_filled(
        rect,
        side * 0.27,
        ui.visuals().panel_fill.lerp_to_gamma(ink, 0.13),
    );
    kit::paint_icon(ui, icon, rect.center(), ink);
}

pub(super) fn caption(ui: &mut Ui, full: &str, text: RichText, rows: usize) {
    let galley = kit::caption(ui, text, ui.available_width(), rows);
    let clipped = galley.elided;
    let response = ui.label(galley);
    if clipped {
        response.on_hover_text(full);
    }
}

/// Allow a long, wrapped title to grow downward without borrowing width from its neighbor.
pub(super) fn pair(ui: &mut Ui, mut body: impl FnMut(&mut Ui, bool)) {
    let width = ui.available_width();
    const GAP: f32 = 12.;
    let right = ((width - GAP) * 0.40).round();
    if right < 260. {
        body(ui, true);
        ui.add_space(5.);
        body(ui, false);
        return;
    }
    ui.horizontal_top(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = GAP;
        for (first, w) in [(true, width - GAP - right), (false, right)] {
            ui.allocate_ui_with_layout(vec2(w, 0.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing.x = spacing;
                body(ui, first);
            });
        }
    });
}

impl Panel {
    pub(super) fn masthead(&self, ui: &mut Ui, cx: &Desk, go: &mut Option<Go>) {
        let wide = ui.available_width() >= 620.;
        let assistant = tr!("Research assistant", "研究助手");
        let gap = ui.spacing().item_spacing.x;
        let tools = 3. * (ui.spacing().button_padding.x * 2. + 20.).max(30.)
            + 2. * gap
            + if wide {
                kit::text_width(ui, assistant.into()) + 6.
            } else {
                0.
            };
        let heading = |ui: &mut Ui, width: f32| {
            ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(Align::Min), |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.;
                ui.label(
                    egui::RichText::new(tr!("Project overview", "课题总览"))
                        .size(12.)
                        .weak(),
                );
                caption(
                    ui,
                    &cx.project_name,
                    kit::emphasis(&cx.project_name, 27.),
                    2,
                );
            });
        };
        let mut buttons = |ui: &mut Ui| {
            if kit::tool(ui, icons::SLIDERS, tr!("Project settings", "课题设置")).clicked() {
                *go = Some(Go::Page(Page::Setup));
            }
            let research = if wide {
                kit::action(ui, icons::CHAT, assistant)
            } else {
                kit::tool(ui, icons::CHAT, assistant)
            };
            if research.clicked() {
                *go = Some(Go::Page(Page::Assistant));
            }
            if kit::tool(
                ui,
                icons::CHAT_CIRCLE_TEXT,
                tr!("Continue chat", "继续对话"),
            )
            .clicked()
            {
                *go = Some(Go::Page(Page::Chat));
            }
        };
        let inline = ui.available_width() > tools + 150.;
        ui.horizontal(|ui| {
            stamp(ui, icons::FOLDER_OPEN, ui.visuals().hyperlink_color, 42.);
            let width = ui.available_width() - if inline { tools + gap } else { 0. };
            heading(ui, width.max(1.));
            if inline {
                ui.with_layout(Layout::right_to_left(Align::Center), &mut buttons);
            }
        });
        if !inline {
            ui.horizontal_wrapped(buttons);
        }
        let topic = self.documents.book.topic(&self.board.prefs.question).trim();
        let scenario = self.board.prefs.scenario.trim();
        let context = if topic.is_empty() { scenario } else { topic };
        if !context.is_empty() && context != cx.project_name.trim() {
            caption(ui, context, RichText::new(context).size(15.), 2);
        }
        let metric = self.board.prefs.metric.trim();
        if !metric.is_empty() {
            ui.horizontal_top(|ui| {
                ui.label(kit::icon(icons::SLIDERS).size(15.).weak());
                let label = trf!("Metric · {metric}", "指标 · {metric}");
                caption(ui, &label, RichText::new(&label).size(13.).weak(), 2);
            });
        }
    }

    pub(super) fn comparisons(&self, ui: &mut Ui, cx: &Desk, go: &mut Option<Go>) {
        if let Some(error) = self.versions.issue_text() {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        let Some((history, adopted)) = self.versions.snapshot() else {
            return;
        };
        let nodes = history.nodes();
        let Some(initial) = nodes.first() else { return };
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::emphasis(
                tr!("Comparisons and designs", "对照与方案"),
                17.,
            ));
            if kit::action(ui, icons::GIT_BRANCH, tr!("Solution versions", "方案版本")).clicked()
            {
                *go = Some(Go::Graph { solutions: true });
            }
        });
        let initial_label = if adopted == Some(0) {
            tr!("Initial solution · adopted", "基础方案 · 当前采用")
        } else {
            tr!("Initial solution", "基础方案")
        };
        let adopted = adopted
            .filter(|&i| i != 0)
            .and_then(|i| nodes.get(i).map(|node| (i, node)));
        if let Some((i, node)) = adopted {
            if ui.available_width() >= 500. {
                ui.columns(2, |cols| {
                    version_tile(&mut cols[0], 0, initial, initial_label, go);
                    version_tile(&mut cols[1], i, node, tr!("Adopted", "当前采用"), go);
                });
            } else {
                version_tile(ui, 0, initial, initial_label, go);
                version_tile(ui, i, node, tr!("Adopted", "当前采用"), go);
            }
        } else {
            version_tile(ui, 0, initial, initial_label, go);
        }
        if let Some(link) = nodes
            .iter()
            .rev()
            .flat_map(|n| &n.plan.papers)
            .find(|p| p.role == Role::Baseline)
        {
            let name = cx
                .papers
                .iter()
                .find(|p| p.sha == Some(link.sha) && p.projects.contains(&cx.project_id))
                .map_or(tr!("Original reference", "对照文献"), |p| {
                    p.title.as_str()
                });
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::icon(icons::BOOK_OPEN).size(16.).weak());
                ui.weak(tr!("External baseline", "外部基线"));
                if let Some(evidence) = link.resolve(&cx.evidence) {
                    if ui
                        .link(trf!("{name} · p. {}", "{name} · 第 {} 页", link.page))
                        .clicked()
                    {
                        *go = Some(Go::Source(evidence.source.clone()));
                    }
                } else {
                    ui.label(trf!("{name} · check source", "{name} · 出处待核对"));
                }
            });
        }
        ui.add_space(5.);
    }

    pub(super) fn workspace_links(
        &self,
        ui: &mut Ui,
        linked: usize,
        unread: usize,
        limit: usize,
        aim: Aim,
        go: &mut Option<Go>,
    ) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::FLASK, Section::Experiments.label()).clicked() {
                *go = Some(Go::Workspace(Section::Experiments));
            }
            if kit::action(ui, icons::PENCIL_LINE, Section::Writing.label()).clicked() {
                *go = Some(Go::Workspace(Section::Writing));
            }
            let more = kit::tool(
                ui,
                icons::DOTS_THREE,
                tr!("More project tools", "更多课题工具"),
            );
            egui::Popup::menu(&more).show(|ui| {
                let papers = if linked == 0 {
                    tr!("Project papers", "课题论文").into()
                } else {
                    trf!("Project papers · {linked}", "课题论文 · {linked}")
                };
                if kit::action(ui, icons::BOOKS, &papers).clicked() {
                    *go = Some(Go::Page(Page::Papers));
                    ui.close();
                }
                if kit::action(ui, icons::BELL, tr!("Literature updates", "文献动态")).clicked()
                {
                    *go = Some(Go::Page(Page::Watch));
                    ui.close();
                }
                if unread > 0
                    && unread <= limit
                    && aim != Aim::Updates
                    && kit::action(
                        ui,
                        icons::CHAT_CIRCLE_TEXT,
                        tr!("Discuss updates", "讨论新文献"),
                    )
                    .clicked()
                {
                    *go = Some(Go::DiscussUpdates);
                    ui.close();
                }
                if kit::action(ui, icons::GIT_BRANCH, tr!("Solution versions", "方案版本"))
                    .clicked()
                {
                    *go = Some(Go::Graph { solutions: true });
                    ui.close();
                }
            });
            if !self.watch.ready() && self.watch.issue_text().is_none() {
                ui.spinner();
            }
        });
        if let Some(error) = self.watch.issue_text() {
            ui.colored_label(ui.visuals().warn_fg_color, error);
            if ui
                .link(tr!("Open literature updates", "查看文献动态"))
                .clicked()
            {
                *go = Some(Go::Page(Page::Watch));
            }
        }
    }
}

impl Panel {
    pub(super) fn trail_card(
        &self,
        ui: &mut Ui,
        _cx: &Desk,
        papers: &ProjectPapers<'_>,
        _aim: Aim,
        go: &mut Option<Go>,
    ) {
        let fill = ui.visuals().faint_bg_color;
        Frame::NONE
            .fill(fill)
            .corner_radius(13)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.label(
                        kit::emphasis(tr!("Research trail", "研究脉络"), 16.)
                            .color(ui.visuals().hyperlink_color),
                    );
                    let open = kit::tool(
                        ui,
                        icons::ARROW_UP_RIGHT,
                        tr!("Open full research map", "打开完整研究图谱"),
                    );
                    if open.clicked() {
                        *go = Some(Go::Graph { solutions: false });
                    }
                });
                ui.add_space(6.);
                if let Some(paper) = papers.first {
                    ui.add_space(2.);
                    if ui.link(paper.title.as_str()).clicked() {
                        *go = Some(Go::Page(Page::Papers));
                    }
                } else {
                    ui.label(
                        egui::RichText::new(tr!("No paper linked yet", "尚未关联论文")).size(15.),
                    );
                    if ui
                        .link(tr!("Open project materials", "打开课题资料"))
                        .clicked()
                    {
                        *go = Some(Go::Page(Page::Papers));
                    }
                }
                if let Some((history, adopted)) = self.versions.snapshot() {
                    let nodes = history.nodes();
                    if !nodes.is_empty() {
                        ui.add_space(10.);
                        ui.horizontal(|ui| {
                            ui.label(
                                kit::icon(icons::GIT_BRANCH)
                                    .size(15.)
                                    .color(ui.visuals().hyperlink_color),
                            );
                            ui.label(kit::emphasis(tr!("Solution branches", "方案分支"), 13.));
                        });
                        for (index, node) in nodes.iter().enumerate().take(5) {
                            ui.add_space(4.);
                            ui.horizontal_top(|ui| {
                                let ink = ui.visuals().hyperlink_color;
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(11., 11.),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(
                                    rect.center(),
                                    4.,
                                    if adopted == Some(index) {
                                        ink
                                    } else {
                                        ink.gamma_multiply(0.45)
                                    },
                                );
                                let label =
                                    trf!("V{index} · {}", "V{index} · {}", node.plan.message);
                                if ui.link(&label).clicked() {
                                    *go = Some(Go::Version(node.id));
                                }
                                if adopted == Some(index) {
                                    ui.weak(tr!("Adopted", "当前采用"));
                                }
                            });
                        }
                        if nodes.len() > 5 {
                            ui.weak(trf!("+{} more branches", "另有 {} 个分支", nodes.len() - 5));
                        }
                    }
                }
                if let Some(latest) = self.documents.book.nodes.last() {
                    ui.add_space(8.);
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(tr!("Latest revision", "最近更新"));
                        if ui.link(&latest.text.title).clicked() {
                            *go = Some(Go::Revision(latest.id));
                        }
                    });
                    let motivation = latest.text.motivation.trim();
                    if !motivation.is_empty() {
                        caption(
                            ui,
                            motivation,
                            RichText::new(motivation).size(13.).weak(),
                            2,
                        );
                    }
                }
                ui.add_space(8.);
                if kit::action(
                    ui,
                    icons::FLOW_ARROW,
                    tr!("Research trajectory", "研究轨迹"),
                )
                .clicked()
                {
                    *go = Some(Go::Page(Page::Trajectory));
                }
            });
    }
}

fn version_tile(ui: &mut Ui, index: usize, node: &Commit, role: &str, go: &mut Option<Go>) {
    let fill = ui.visuals().faint_bg_color;
    Frame::NONE
        .fill(fill)
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let ink = ui.visuals().hyperlink_color;
                Frame::NONE
                    .stroke(Stroke::new(1., fill.lerp_to_gamma(ink, 0.32)))
                    .corner_radius(4)
                    .inner_margin(Margin::symmetric(4, 1))
                    .show(ui, |ui| {
                        ui.label(kit::emphasis(format!("V{index}"), 12.).color(ink));
                    });
                ui.small(role);
            });
            if ui.link(&node.plan.message).clicked() {
                *go = Some(Go::Version(node.id));
            }
        });
}
