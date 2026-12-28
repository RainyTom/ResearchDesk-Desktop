//! The same evidence pane is used for global links and local neighborhoods.
use super::*;
use crate::flow::library::relations::Signal;
use egui::{Label, RichText};
use rd_core::{FileRef, Source};

fn heading(kind: insights::Kind) -> &'static str {
    match kind {
        insights::Kind::Extends => tr!("Extension", "扩展与改进"),
        insights::Kind::Adapts => tr!("Adaptation", "方法迁移"),
        insights::Kind::Compares => tr!("Comparison", "对比"),
        insights::Kind::Challenges => tr!("Challenge", "质疑"),
        insights::Kind::Motivation => tr!("Motivation", "动机来源"),
        insights::Kind::Related => tr!("Discussed together", "共同讨论"),
    }
}

fn signal(ui: &mut Ui, value: &Signal) {
    let line = match value {
        Signal::Report { .. } => return,
        Signal::Tag(name) => trf!("Tag: {name}", "共同标签：{name}"),
        Signal::Category(name) => trf!("Category: {name}", "共同分类：{name}"),
        Signal::Author(name) => trf!("Author: {name}", "共同作者：{name}"),
        Signal::Term(name) => trf!("Title: {name}", "题名用词：{name}"),
    };
    ui.label(line);
}

fn endpoint(ui: &mut Ui, panel: &Panel, row: usize, action: &mut Option<Action>) {
    let p = &panel.catalog.papers[row];
    let heading = title(p, &panel.display_titles);
    if kit::nav_row(ui, false, icons::BOOK_OPEN, heading, Some(&p.meta.year))
        .on_hover_text(heading)
        .clicked()
    {
        *action = Some(Action::Select(Pick::Node(p.id)));
    }
}

impl Panel {
    pub(in crate::ui::library) fn graph_inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.catalog_ready || self.loading {
            ui.spinner();
            return;
        }
        let mut sky = std::mem::take(&mut self.sky);
        sky.sync(self, cx, ui.ctx());
        // A bibliography refresh or the removal of a linked discussion can invalidate a pick.
        let mut action = None;
        let view = sky.view();
        let in_citations = sky.citations.current().is_some();
        if let (Some(pick), Some(net), Some(scene)) =
            (sky.pick(), sky.graph.as_deref(), view.scene.as_ref())
        {
            let filters = &view.filters;
            let caption = match pick {
                Pick::Node(_) if in_citations => tr!("Paper details", "论文详情"),
                Pick::Node(_) => tr!("Paper connections", "论文关系"),
                Pick::Pair(..) => tr!("Why connected", "关联依据"),
            };
            ui.horizontal(|ui| {
                kit::section(ui, caption);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::tool(ui, icons::X, tr!("Clear selection", "清除选择")).clicked() {
                        action = Some(Action::Clear);
                    }
                });
            });
            match pick {
                Pick::Node(id) => {
                    let row = self.rows[&id];
                    let p = &self.catalog.papers[row];
                    ui.add(
                        Label::new(kit::emphasis(title(p, &self.display_titles), 17.))
                            .wrap()
                            .selectable(true),
                    );
                    if !p.meta.authors.is_empty() {
                        ui.add(Label::new(&p.meta.authors).wrap().selectable(true));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if !p.meta.year.is_empty() {
                            ui.weak(&p.meta.year);
                        }
                        if !p.meta.venue.is_empty() {
                            ui.weak(&p.meta.venue);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if !in_citations
                            && kit::action(ui, icons::QUOTES, citations::name()).clicked()
                        {
                            action = Some(Action::Citations(id));
                        }
                        if view.focus != Some(id)
                            && kit::action(ui, icons::GRAPH, evolution_title()).clicked()
                        {
                            action = Some(Action::Focus(id));
                        }
                        if p.meta
                            .sha
                            .is_some_and(|sha| self.versions.contains_key(&sha))
                            && kit::action(ui, icons::FILE_PDF, tr!("Open PDF", "打开 PDF"))
                                .clicked()
                        {
                            action = Some(Action::Open(id));
                        }
                        if let Some(note) = public_report(&self.catalog, p)
                            && kit::action(ui, icons::NOTEBOOK, tr!("Report", "精读报告")).clicked()
                        {
                            cx.emit(Intent::OpenFile(FileRef {
                                root: cx.vault_id,
                                path: note.path.clone(),
                            }));
                        }
                        if kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Ask", "提问")).clicked()
                        {
                            action = Some(Action::Discuss(pick));
                        }
                        if !in_citations
                            && scene.index(row).is_some_and(|i| !scene.near[i].is_empty())
                            && kit::action(ui, icons::GRAPH, tr!("Review branches", "审阅研究分支"))
                                .clicked()
                        {
                            action = Some(Action::Review(pick));
                        }
                    });
                    if !in_citations && let Some(i) = scene.index(row) {
                        ui.separator();
                        let mut count = 0;
                        for layer in [Layer::Model, Layer::Reference, Layer::Wiki, Layer::Similar] {
                            let mut section = false;
                            for &k in &scene.near[i] {
                                let e = &scene.links[k];
                                if e.layer != layer {
                                    continue;
                                }
                                count += 1;
                                if !section {
                                    ui.add_space(5.);
                                    let total = scene.near[i]
                                        .iter()
                                        .filter(|&&k| scene.links[k].layer == layer)
                                        .count();
                                    ui.colored_label(
                                        layer.color(ui.visuals().dark_mode),
                                        format!("{} · {}", layer.name(), total),
                                    );
                                    section = true;
                                }
                                let other = net.pairs[e.pair].other(row);
                                let paper = &self.catalog.papers[other];
                                let arrow = if !e.method_change() {
                                    "·"
                                } else if e.a == i {
                                    "→"
                                } else {
                                    "←"
                                };
                                let direction = match (layer, e.directed, e.a == i) {
                                    (Layer::Reference, true, true) => {
                                        tr!("Lists this paper", "文献表提到本文")
                                    }
                                    (Layer::Reference, true, false) => {
                                        tr!("Listed by this paper", "本文文献表中出现")
                                    }
                                    _ => "",
                                };
                                let text = format!("#{}  {arrow}  {}", k + 1, label(paper));
                                let hint = title(paper, &self.display_titles);
                                let row = kit::nav_row(
                                    ui,
                                    false,
                                    icons::BOOK_OPEN,
                                    &text,
                                    Some(&paper.meta.year),
                                );
                                if row.on_hover_text(hint).clicked() {
                                    action = Some(Action::Select(Pick::Pair(id, paper.id)));
                                }
                                let note = trail::line(&self.relations, net, e);
                                let summary = match note.page {
                                    Some(page) => {
                                        trf!("{} · p. {page}", "{} · 第 {page} 页", note.label)
                                    }
                                    None if note.reason.is_empty() => note.label.to_owned(),
                                    None => format!("{} · {}", note.label, note.reason),
                                };
                                ui.add(
                                    Label::new(RichText::new(&summary).weak().size(12.5))
                                        .truncate(),
                                )
                                .on_hover_text(summary);
                                if !direction.is_empty() {
                                    kit::muted(ui, direction);
                                }
                            }
                        }
                        if count == 0 {
                            kit::muted(
                                ui,
                                tr!(
                                    "No connections in this view. Ctrl-click another paper to compare.",
                                    "当前视图中还没有关联。按住 Ctrl 再选一篇，可以一起比较。"
                                ),
                            );
                        }
                    }
                }
                Pick::Pair(first, second) => {
                    let (a, b) = (self.rows[&first], self.rows[&second]);
                    endpoint(ui, self, a, &mut action);
                    endpoint(ui, self, b, &mut action);
                    if kit::action(
                        ui,
                        icons::CHAT_CIRCLE_TEXT,
                        tr!("Compare papers", "对比两篇"),
                    )
                    .clicked()
                    {
                        action = Some(Action::Discuss(pick));
                    }
                    if view.pair_is_rendered(self, first, second)
                        && kit::action(
                            ui,
                            icons::MAGNIFYING_GLASS,
                            tr!("Search this pair", "搜索这两篇"),
                        )
                        .clicked()
                    {
                        action = Some(Action::SearchPair(first, second));
                    }
                    if view.pair_is_rendered(self, first, second)
                        && kit::action(ui, icons::GRAPH, tr!("Review branch", "审阅研究分支"))
                            .clicked()
                    {
                        action = Some(Action::Review(pick));
                    }
                    let mut any = false;
                    if let Some(index) = net.pair(a, b) {
                        let pair = &net.pairs[index];
                        for layer in [Layer::Model, Layer::Reference, Layer::Wiki, Layer::Similar] {
                            if !filters.has(layer) {
                                continue;
                            }
                            for info in pair.reasons.iter().filter(|r| r.layer() == layer) {
                                any = true;
                                ui.separator();
                                ui.colored_label(layer.color(ui.visuals().dark_mode), layer.name());
                                match info {
                                    Proof::Reading { turn, claim, from } => {
                                        let reply = &net.turns[*turn];
                                        let before = label(&self.catalog.papers[*from]);
                                        let after = label(&self.catalog.papers[pair.other(*from)]);
                                        ui.strong(heading(claim.kind));
                                        if matches!(
                                            claim.kind,
                                            insights::Kind::Extends | insights::Kind::Adapts
                                        ) {
                                            ui.label(format!("{before} → {after}"));
                                        }
                                        ui.add(Label::new(&claim.reason).wrap().selectable(true));
                                        kit::muted(
                                            ui,
                                            &trf!(
                                                "{} · AI interpretation, check the sources",
                                                "{} · AI 判断，需核对出处",
                                                reply.model
                                            ),
                                        );
                                        for (name, index) in
                                            [(before, claim.from), (after, claim.to)]
                                        {
                                            let anchor = &reply.anchors[index];
                                            let location = match &anchor.source {
                                                Source::Pdf { page, .. } => {
                                                    trf!("p. {page}", "第 {page} 页")
                                                }
                                                Source::Text { lines, .. } => trf!(
                                                    "Report · L{}–{}",
                                                    "报告 · 第 {}–{} 行",
                                                    lines.start,
                                                    lines.end
                                                ),
                                                _ => continue,
                                            };
                                            let label = format!("{name} · {location}");
                                            if ui.link(&label).clicked() {
                                                cx.open_source(anchor.source.clone());
                                            }
                                            ui.add(
                                                Label::new(
                                                    RichText::new(anchor.excerpt.trim()).weak(),
                                                )
                                                .wrap()
                                                .selectable(true),
                                            );
                                        }
                                        if ui.link(tr!("View discussion", "回看对话")).clicked()
                                        {
                                            cx.emit(Intent::PairDiscussion(reply.id));
                                        }
                                    }
                                    Proof::Reference(i) => {
                                        let hit = &net.references[*i];
                                        let source = &self.catalog.papers[hit.citing];
                                        let target = label(&self.catalog.papers[hit.cited]);
                                        let name = label(source);
                                        ui.label(trf!(
                                            "The reference list of {name} matches {target}.",
                                            "在 {name} 的文献表中匹配到 {target}。"
                                        ));
                                        ui.add(
                                            Label::new(RichText::new(&hit.matched).weak())
                                                .wrap()
                                                .selectable(true),
                                        );
                                        if let Some(sha) = source.meta.sha
                                            && ui
                                                .link(trf!(
                                                    "Check original · p. {}",
                                                    "回到原文 · 第 {} 页",
                                                    hit.page
                                                ))
                                                .clicked()
                                        {
                                            cx.open_source(Source::Pdf {
                                                sha,
                                                page: hit.page,
                                                boxes: vec![],
                                            });
                                        }
                                        if let Some(passage) = &hit.passage {
                                            ui.add(
                                                Label::new(RichText::new(&passage.quote).weak())
                                                    .wrap()
                                                    .selectable(true),
                                            );
                                            if let Some(sha) = source.meta.sha
                                                && ui
                                                    .link(trf!(
                                                        "Check passage · p. {}",
                                                        "回到原文段落 · 第 {} 页",
                                                        passage.page
                                                    ))
                                                    .clicked()
                                            {
                                                cx.open_source(Source::Pdf {
                                                    sha,
                                                    page: passage.page,
                                                    boxes: vec![],
                                                });
                                            }
                                            kit::muted(
                                                ui,
                                                tr!(
                                                    "The citing work states a method change here; a passage alone is not verified inheritance.",
                                                    "引用论文在此写明方法变更；仅凭这段话不能核实继承关系。"
                                                ),
                                            );
                                        }
                                        kit::muted(
                                            ui,
                                            tr!(
                                                "A reference alone does not establish an extension.",
                                                "仅凭引用不能判定方法继承。"
                                            ),
                                        );
                                    }
                                    Proof::Wiki { from, note } => {
                                        if let Some(doc) = self.catalog.note(*note) {
                                            let paper = label(&self.catalog.papers[*from]);
                                            let target =
                                                label(&self.catalog.papers[pair.other(*from)]);
                                            ui.label(trf!(
                                                "The report on {paper} links to {target}.",
                                                "{paper} 的精读报告链接到 {target}。"
                                            ));
                                            if ui
                                                .link(tr!("Open linking report", "打开来源报告"))
                                                .clicked()
                                            {
                                                cx.emit(Intent::OpenFile(FileRef {
                                                    root: cx.vault_id,
                                                    path: doc.path.clone(),
                                                }));
                                            }
                                        }
                                    }
                                    Proof::Similar(i) => {
                                        for item in &self.relations.connections()[*i].signals {
                                            signal(ui, item);
                                        }
                                        kit::muted(
                                            ui,
                                            tr!(
                                                "Shared metadata is not a citation.",
                                                "共同题录信息不代表论文之间有引用。"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if !any {
                        kit::muted(
                            ui,
                            tr!(
                                "No link is visible between these papers.",
                                "当前没有显示这两篇论文之间的直接关联。"
                            ),
                        );
                    }
                }
            }
        }
        self.sky = sky;
        if let Some(action) = action {
            self.graph_action(action, cx);
        }
    }
}
