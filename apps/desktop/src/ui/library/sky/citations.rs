//! One paper's local bibliography matches. Graph layout, lineage claims and chat scopes stay separate.
use super::*;
use crate::flow::library::bibliography::Reference;
use egui::{Button, Frame, Label, Margin, RichText, ScrollArea, Stroke, vec2};
use rd_core::Source;
use std::cmp::Reverse;

pub(super) fn name() -> &'static str {
    tr!("Citations", "引用链")
}

pub(super) struct Neighbor {
    pub(super) row: usize,
    pub(super) hits: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Lanes {
    pub(super) references: Vec<Neighbor>,
    pub(super) cited_by: Vec<Neighbor>,
}

impl Lanes {
    pub(super) fn new(book: &Catalog, net: &Network, focus: usize, through: Option<i32>) -> Self {
        let mut lanes = Self::default();
        for &k in &net.near[focus] {
            let pair = &net.pairs[k];
            let row = pair.other(focus);
            if through.is_some_and(|limit| scene::year(&book.papers[row]).is_none_or(|y| y > limit))
            {
                continue;
            }
            let (mut outgoing, mut incoming) = (Vec::new(), Vec::new());
            for proof in &pair.reasons {
                let Proof::Reference(i) = *proof else {
                    continue;
                };
                let hit = &net.references[i];
                if hit.page == 0 {
                    continue;
                }
                if (hit.citing, hit.cited) == (focus, row) {
                    outgoing.push(i);
                } else if (hit.citing, hit.cited) == (row, focus) {
                    incoming.push(i);
                }
            }
            for (mut hits, lane) in [
                (outgoing, &mut lanes.references),
                (incoming, &mut lanes.cited_by),
            ] {
                if !hits.is_empty() {
                    hits.sort_unstable_by_key(|&i| {
                        let hit = &net.references[i];
                        (hit.page, hit.matched.as_str())
                    });
                    lane.push(Neighbor { row, hits });
                }
            }
        }
        for lane in [&mut lanes.references, &mut lanes.cited_by] {
            lane.sort_unstable_by_key(|n| {
                let p = &book.papers[n.row];
                (Reverse(scene::year(p)), label(p), p.id)
            });
        }
        lanes
    }
}

/// Navigation uses durable paper IDs. Only the projection contains snapshot-relative row indices.
#[derive(Default)]
pub(super) struct Browser {
    path: Vec<PaperId>,
    automatic: Option<PaperId>,
    projection: Option<(Option<i32>, Lanes)>,
}

impl Browser {
    pub(super) fn current(&self) -> Option<PaperId> {
        self.path.last().copied()
    }

    pub(super) fn invalidate(&mut self) {
        self.projection = None;
    }

    pub(super) fn close(&mut self) {
        self.path.clear();
        self.automatic = None;
        self.invalidate();
    }

    pub(super) fn back(&mut self) {
        self.path.pop();
        self.invalidate();
    }

    pub(super) fn open(&mut self, id: PaperId) {
        self.automatic = None;
        if self.current() != Some(id) {
            self.path.push(id);
            self.invalidate();
        }
    }

    pub(super) fn reveal_if_matched(&mut self, id: PaperId) {
        self.automatic = Some(id);
    }

    pub(super) fn sync(
        &mut self,
        panel: &Panel,
        view: &View,
        net: &Network,
        scan: &work::Bibliography,
    ) {
        while self
            .current()
            .is_some_and(|id| !panel.rows.contains_key(&id))
        {
            self.back();
        }
        let Some(id) = self.current().or(self.automatic) else {
            return;
        };
        if self.automatic.is_some() && view.selected != Some(Pick::Node(id)) {
            self.close();
            return;
        }
        let Some(&row) = panel.rows.get(&id) else {
            return;
        };
        if !view.filters.reference || scan.pending() || scan.error.is_some() {
            return;
        }
        let through = view.filters.through;
        if self
            .projection
            .as_ref()
            .is_none_or(|(cutoff, _)| *cutoff != through)
        {
            self.projection = Some((through, Lanes::new(&panel.catalog, net, row, through)));
        }
        if self.automatic.is_some()
            && self.projection.as_ref().is_some_and(|(_, lanes)| {
                !lanes.references.is_empty() || !lanes.cited_by.is_empty()
            })
        {
            self.automatic = None;
            self.path.push(id);
        }
    }
}

fn bound_pdf(panel: &Panel, p: &Paper) -> Option<Revision> {
    let sha = p.meta.sha?;
    (panel.versions.contains_key(&sha) && p.versions.iter().any(|v| v.sha == sha)).then_some(sha)
}

pub(super) fn page_source(panel: &Panel, hit: &Reference) -> Option<Source> {
    let sha = bound_pdf(panel, panel.catalog.papers.get(hit.citing)?)?;
    if hit.page == 0
        || panel
            .progress
            .get(&sha)
            .is_some_and(|p| p.total > 0 && hit.page > p.total)
    {
        return None;
    }
    Some(Source::Pdf {
        sha,
        page: hit.page,
        boxes: Vec::new(),
    })
}

impl Browser {
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        panel: &Panel,
        cx: &mut Desk,
        id: PaperId,
        filters: &Filters,
        scan: &work::Bibliography,
        net: &Network,
    ) -> Option<Action> {
        let Some(&row) = panel.rows.get(&id) else {
            return None;
        };
        let focus = &panel.catalog.papers[row];
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::ARROW_LEFT, tr!("Back to graph", "返回图谱")).clicked() {
                action = Some(Action::BackToGraph);
            }
            if self.path.len() > 1
                && kit::action(
                    ui,
                    icons::ARROW_U_UP_LEFT,
                    tr!("Previous paper", "上一篇论文"),
                )
                .clicked()
            {
                action = Some(Action::PreviousCitation);
            }
        });
        ui.add_space(7.);
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::emphasis(name(), 23.));
            kit::muted(ui, tr!("Local bibliography matches", "本地文献表匹配"));
            if let Some(year) = filters.through {
                kit::muted(ui, &trf!("Through {year}", "截至 {year} 年"));
            }
        });
        let lanes = if !filters.reference {
            ui.horizontal_wrapped(|ui| {
                ui.weak(tr!("Reference matches are off.", "文献表匹配层已关闭。"));
                if ui
                    .button(tr!("Enable reference matches", "启用文献表匹配"))
                    .clicked()
                {
                    action = Some(Action::EnableReferences);
                }
            });
            None
        } else if scan.pending() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(tr!(
                    "Matching local reference lists…",
                    "正在匹配本地文献表…"
                ));
            });
            None
        } else if let Some(error) = &scan.error {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("Reference scan unavailable", "无法读取文献表匹配"),
            )
            .on_hover_text(error);
            None
        } else {
            self.projection.as_ref().map(|(_, lanes)| lanes)
        };
        ui.add_space(10.);
        let mut page = PageLayout {
            panel,
            net,
            focus,
            lanes,
            cx,
            action,
        };
        ScrollArea::vertical()
            .id_salt(("sky-citations", id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(10., 6.);
                if ui.available_width() >= 610. {
                    ui.columns(3, |cols| {
                        page.lane(&mut cols[0], Side::References);
                        page.anchor(&mut cols[1]);
                        page.lane(&mut cols[2], Side::CitedBy);
                    });
                } else {
                    page.anchor(ui);
                    ui.add_space(6.);
                    page.lane(ui, Side::References);
                    ui.add_space(6.);
                    page.lane(ui, Side::CitedBy);
                }
            });
        page.action
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Side {
    References,
    CitedBy,
}

struct PageLayout<'a> {
    panel: &'a Panel,
    net: &'a Network,
    focus: &'a Paper,
    lanes: Option<&'a Lanes>,
    cx: &'a mut Desk,
    action: Option<Action>,
}

impl PageLayout<'_> {
    fn anchor(&mut self, ui: &mut Ui) {
        let accent = Layer::Reference.color(ui.visuals().dark_mode);
        let fill = ui.visuals().panel_fill.lerp_to_gamma(accent, 0.08);
        let edge = ui.visuals().panel_fill.lerp_to_gamma(accent, 0.36);
        Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1., edge))
            .corner_radius(9)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(kit::icon(icons::CROSSHAIR).size(16.).color(accent));
                    ui.label(kit::emphasis(tr!("Focus paper", "当前论文"), 15.).color(accent));
                });
                ui.add_space(7.);
                let short = label(self.focus);
                let full = title(self.focus, &self.panel.display_titles);
                let heading = kit::caption(ui, kit::emphasis(short, 21.), ui.available_width(), 4);
                ui.add(Label::new(heading)).on_hover_text(short);
                if !full.is_empty() && full != short {
                    ui.add(Label::new(full).wrap().selectable(true));
                }
                let meta = &self.focus.meta;
                if !meta.year.is_empty() || !meta.venue.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        if !meta.year.is_empty() {
                            ui.strong(meta.year.trim());
                        }
                        if !meta.venue.is_empty() {
                            ui.weak(meta.venue.trim());
                        }
                    });
                }
                ui.add_space(5.);
                if kit::action(ui, icons::GRAPH, evolution_title()).clicked() {
                    self.action = Some(Action::Focus(self.focus.id));
                }
            });
    }

    fn lane(&mut self, ui: &mut Ui, side: Side) {
        let (heading, hint, glyph) = match side {
            Side::References => (
                tr!("References", "参考文献"),
                tr!("Pages in the focus PDF", "页码来自当前论文"),
                icons::BOOK_OPEN,
            ),
            Side::CitedBy => (
                tr!("Cited by", "引用本文"),
                tr!("Pages in the citing PDFs", "页码来自引用本文的论文"),
                icons::QUOTES,
            ),
        };
        let groups = self.lanes.map(|lanes| match side {
            Side::References => &lanes.references,
            Side::CitedBy => &lanes.cited_by,
        });
        Frame::NONE
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(8)
            .inner_margin(Margin::symmetric(10, 9))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::icon(glyph).size(16.));
                    ui.label(kit::emphasis(heading, 16.));
                    if let Some(groups) = groups {
                        ui.weak(groups.len().to_string());
                    }
                });
                kit::muted(ui, hint);
            });
        let Some(groups) = groups else { return };
        if groups.is_empty() {
            ui.add_space(5.);
            let empty = match side {
                Side::CitedBy => tr!(
                    "No matches in indexed bibliographies.",
                    "已索引的文献表中没有匹配。"
                ),
                Side::References if self.focus.meta.sha.is_none() => {
                    tr!("No original PDF attached.", "此论文尚未关联原文 PDF。")
                }
                Side::References if bound_pdf(self.panel, self.focus).is_none() => {
                    tr!("Original PDF unavailable.", "原文 PDF 当前不可用。")
                }
                Side::References => tr!(
                    "No references matched in this library.",
                    "在当前文献库中未匹配到参考文献。"
                ),
            };
            ui.weak(empty);
        }
        for neighbor in groups {
            let p = &self.panel.catalog.papers[neighbor.row];
            ui.push_id((side, p.id), |ui| {
                if kit::nav_row(ui, false, icons::BOOK_OPEN, label(p), Some(&p.meta.year))
                    .on_hover_text(title(p, &self.panel.display_titles))
                    .clicked()
                {
                    self.action = Some(Action::Citations(p.id));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    for hits in neighbor.hits.chunk_by(|&a, &b| {
                        self.net.references[a].page == self.net.references[b].page
                    }) {
                        self.page_button(ui, hits);
                    }
                });
                ui.separator();
            });
        }
    }

    fn page_button(&mut self, ui: &mut Ui, hits: &[usize]) {
        let hit = &self.net.references[hits[0]];
        let citing = label(&self.panel.catalog.papers[hit.citing]);
        let name = trf!("Open {} · p. {}", "打开 {} · 第 {} 页", citing, hit.page);
        let source = page_source(self.panel, hit);
        let text = trf!("PDF · p. {}", "PDF · 第 {} 页", hit.page);
        let chip = ui
            .add_enabled(
                source.is_some(),
                Button::new(RichText::new(text).size(12.5))
                    .min_size(vec2(0., 24.))
                    .corner_radius(5),
            )
            .accessible_name(&name);
        if chip
            .on_disabled_hover_text(tr!(
                "The citing PDF page is unavailable.",
                "引用论文的此页原文不可用。"
            ))
            .on_hover_ui(|ui| {
                ui.strong(&name);
                for &i in hits {
                    ui.add(Label::new(&self.net.references[i].matched).wrap());
                }
            })
            .clicked()
            && let Some(source) = source
        {
            self.cx.open_source(source);
        }
    }
}
