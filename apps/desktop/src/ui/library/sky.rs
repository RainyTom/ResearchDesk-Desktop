//! One native paper canvas for the whole library and for individual paper neighborhoods.
mod canvas;
mod citations;
mod controls;
mod inspector;
mod labels;
mod layout;
mod network;
mod scene;
#[cfg(test)]
mod tests;
pub(super) mod trail;
mod work;

use super::{Page, Panel, chat::insights};
use crate::{
    desk::{Desk, Intent},
    ui::kit::{self, icons},
};
use egui::{Context, Rect, Ui};
use network::{Layer, Network, Proof};
use rd_core::{PaperId, Revision, tr, trf};
use rd_library::{Catalog, Paper};
use scene::{Camera, Filters, Scene};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

pub(super) fn name() -> &'static str {
    tr!("Paper universe", "论文宇宙")
}
pub(crate) fn evolution_title() -> &'static str {
    tr!("Evolution network", "演进网络")
}

fn title<'a>(paper: &'a Paper, titles: &'a HashMap<PaperId, String>) -> &'a str {
    titles.get(&paper.id).unwrap_or(&paper.meta.title).trim()
}

fn label(paper: &Paper) -> &str {
    let m = &paper.meta;
    let scheme = m.scheme_name.trim();
    if !scheme.is_empty() && scheme.chars().count() <= 28 {
        return scheme;
    }
    let title = m.title.trim();
    if let Some((prefix, _)) = title.split_once([':', '：'])
        && prefix.chars().count() <= 25
        && !prefix.trim().is_empty()
    {
        return prefix.trim();
    }
    if !title.is_empty() {
        return title;
    }
    if !scheme.is_empty() {
        return scheme;
    }
    if !paper.key.is_empty() {
        return &paper.key;
    }
    tr!("Untitled paper", "未命名论文")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Node(PaperId),
    Pair(PaperId, PaperId),
}

impl Pick {
    fn includes(self, id: PaperId) -> bool {
        match self {
            Self::Node(a) => a == id,
            Self::Pair(a, b) => a == id || b == id,
        }
    }
}

enum Action {
    Select(Pick),
    Locate(PaperId),
    Citations(PaperId),
    PreviousCitation,
    BackToGraph,
    EnableReferences,
    Focus(PaperId),
    Open(PaperId),
    Discuss(Pick),
    Review(Pick),
    SearchFocused,
    SearchPair(PaperId, PaperId),
    Clear,
    Back,
    Global,
}

struct View {
    focus: Option<PaperId>,
    selected: Option<Pick>,
    depth: u8,
    filters: Filters,
    scene: Option<Scene>,
    // The catalog version the scene indices were built from. A scope is
    // only taken while this still is the panel's current catalog.
    scene_catalog: Option<Arc<Catalog>>,
    arranging: Option<work::Job<Scene>>,
    failed: Option<String>,
    area: Rect,
    camera: Camera,
    query: String,
    hits: Vec<usize>,
    current_hit: usize,
    drag: Option<usize>,
    pending_click: Option<(PaperId, f64)>,
    ink: canvas::Ink,
    fit: bool,
    enter: Option<f64>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            focus: None,
            selected: None,
            depth: 1,
            filters: Filters::default(),
            scene: None,
            scene_catalog: None,
            arranging: None,
            failed: None,
            area: Rect::NOTHING,
            camera: Camera::default(),
            query: String::new(),
            hits: Vec::new(),
            current_hit: 0,
            drag: None,
            pending_click: None,
            ink: Default::default(),
            fit: true,
            enter: None,
        }
    }
}

impl View {
    fn redraw(&mut self) {
        self.drag = None;
        self.pending_click = None;
        self.scene = None;
        self.scene_catalog = None;
        self.arranging = None;
        self.failed = None;
        self.hits.clear();
        self.current_hit = 0;
        self.enter = None;
        self.fit = true;
    }

    fn prepare(&mut self, net: &Arc<Network>, panel: &Panel, cx: &Desk, ctx: &Context) {
        if self.scene.is_some() || self.failed.is_some() {
            return;
        }
        if let Some(worker) = &mut self.arranging {
            let Some(result) = worker.take() else {
                return;
            };
            self.arranging = None;
            match result {
                Ok(scene) => self.scene = Some(scene),
                Err(e) => {
                    self.scene_catalog = None;
                    self.failed = Some(e.to_string());
                    return;
                }
            }
        } else {
            let focus = self.focus.map(|id| panel.rows[&id]);
            let (depth, filters) = (self.depth, self.filters);
            // Do not stall the native surface while repacking a large collection.
            if panel.catalog.papers.len() > 320 {
                let net = net.clone();
                let catalog = panel.catalog.clone();
                self.scene_catalog = Some(catalog.clone());
                self.arranging = Some(work::Job::start(cx, ctx, move |_| {
                    Ok(Scene::new(&catalog, &net, focus, depth, &filters))
                }));
                return;
            }
            self.scene = Some(Scene::new(&panel.catalog, net, focus, depth, &filters));
            self.scene_catalog = Some(Arc::clone(&panel.catalog));
        }
        let scene = self.scene.as_ref().unwrap();
        let visible = |id| panel.rows.get(&id).and_then(|&i| scene.index(i)).is_some();
        if let Some(pick) = self.selected
            && !match pick {
                Pick::Node(id) => visible(id),
                Pick::Pair(a, b) => visible(a) && visible(b),
            }
        {
            self.selected = None;
        }
        self.refresh_search(panel);
    }

    fn scene_matches_catalog(&self, panel: &Panel) -> bool {
        self.scene.is_some()
            && self
                .scene_catalog
                .as_ref()
                .is_some_and(|catalog| Arc::ptr_eq(catalog, &panel.catalog))
    }

    /// Whether the focused search action may be shown. This is an O(1)
    /// gate for per-frame rendering; the membership set itself is only
    /// built when the action is taken.
    pub(super) fn can_search_focus(&self, panel: &Panel) -> bool {
        let Some(focus) = self.focus else {
            return false;
        };
        let Some(scene) = &self.scene else {
            return false;
        };
        if !self.scene_matches_catalog(panel) {
            return false;
        }
        let Some(&row) = panel.rows.get(&focus) else {
            return false;
        };
        scene
            .focus
            .is_some_and(|dense| scene.nodes.get(dense) == Some(&row))
    }

    /// The ids of exactly the currently rendered nodes, rechecked against
    /// the current catalog and row map. Only a membership snapshot is
    /// taken: no relation or heuristic name is derived or stored.
    fn rendered_scope(&self, panel: &Panel) -> Option<BTreeSet<PaperId>> {
        let scene = self.scene.as_ref()?;
        if scene.nodes.is_empty() || !self.scene_matches_catalog(panel) {
            return None;
        }
        let mut ids = BTreeSet::new();
        for &row in &scene.nodes {
            let paper = panel.catalog.papers.get(row)?;
            if panel.rows.get(&paper.id) != Some(&row) {
                return None;
            }
            ids.insert(paper.id);
        }
        (ids.len() == scene.nodes.len()).then_some(ids)
    }

    /// Membership of the focused neighborhood as rendered under the
    /// current depth and layer filters. The global view has no scope, so
    /// an empty or global selection can never broaden into all papers.
    pub(super) fn focused_scope(&self, panel: &Panel) -> Option<BTreeSet<PaperId>> {
        self.can_search_focus(panel)
            .then(|| self.rendered_scope(panel))
            .flatten()
    }

    /// Whether `a` and `b` are joined by a link in the rendered scene.
    /// Layer filters, depth and the year cutoff have already decided
    /// which links are rendered, so this never invents an edge.
    pub(super) fn pair_is_rendered(&self, panel: &Panel, a: PaperId, b: PaperId) -> bool {
        if a == b || !self.scene_matches_catalog(panel) {
            return false;
        }
        let Some(scene) = &self.scene else {
            return false;
        };
        let (Some(&row_a), Some(&row_b)) = (panel.rows.get(&a), panel.rows.get(&b)) else {
            return false;
        };
        let (Some(ia), Some(ib)) = (scene.index(row_a), scene.index(row_b)) else {
            return false;
        };
        scene.near.get(ia).is_some_and(|near| {
            near.iter().any(|&k| {
                let link = &scene.links[k];
                (link.a == ia && link.b == ib) || (link.a == ib && link.b == ia)
            })
        })
    }

    pub(super) fn pair_scope(
        &self,
        panel: &Panel,
        a: PaperId,
        b: PaperId,
    ) -> Option<BTreeSet<PaperId>> {
        self.pair_is_rendered(panel, a, b)
            .then(|| [a, b].into_iter().collect())
    }
}

#[derive(Default)]
pub(super) struct Sky {
    global: View,
    local: Option<View>,
    trail: Vec<PaperId>,
    citations: citations::Browser,
    graph: Option<Arc<Network>>,
    bibliography: work::Bibliography,
    review: Option<(rd_core::TaskId, crate::ui::conversation::trail::Pane)>,
}

impl Sky {
    fn view(&self) -> &View {
        self.local.as_ref().unwrap_or(&self.global)
    }
    fn view_mut(&mut self) -> &mut View {
        self.local.as_mut().unwrap_or(&mut self.global)
    }
    fn pick(&self) -> Option<Pick> {
        self.citations
            .current()
            .map(Pick::Node)
            .or(self.view().selected)
    }
    pub(super) fn inspecting(&self) -> bool {
        self.pick().is_some()
    }
    pub(super) fn invalidate(&mut self) {
        self.citations.invalidate();
        self.review = None;
        self.bibliography = Default::default();
        self.graph = None;
        self.global.redraw();
        if let Some(local) = &mut self.local {
            local.redraw();
        }
    }
    pub(super) fn page_indexed(&mut self, ctx: &Context) {
        self.bibliography.dirty(ctx);
    }
    pub(super) fn return_to_library(&mut self) {
        self.citations.close();
        self.review = None;
        self.trail.clear();
        self.local = None;
    }
    fn focus(&mut self, id: PaperId) {
        self.citations.close();
        self.review = None;
        if self.view().focus == Some(id) {
            return;
        }
        if let Some(previous) = self.view().focus {
            if let Some(i) = self.trail.iter().position(|&p| p == id) {
                self.trail.truncate(i);
            } else {
                self.trail.push(previous);
            }
        }
        self.local = Some(View {
            focus: Some(id),
            ..Default::default()
        });
    }
    fn back(&mut self) {
        self.citations.close();
        self.local = self.trail.pop().map(|id| View {
            focus: Some(id),
            ..Default::default()
        });
    }
    fn reconcile(
        &mut self,
        catalog: &Catalog,
        index: &crate::flow::library::relations::Index,
        turns: network::Turns,
        vault: rd_core::RootId,
    ) {
        if self.graph.as_ref().is_none_or(|net| {
            !Arc::ptr_eq(&turns, &net.turns)
                || !Arc::ptr_eq(&net.references, &self.bibliography.rows)
        }) {
            self.graph = Some(Arc::new(Network::new(
                catalog,
                index,
                self.bibliography.rows.clone(),
                turns,
                vault,
            )));
            self.citations.invalidate();
            self.global.redraw();
            if let Some(local) = &mut self.local {
                local.redraw();
            }
        }
    }

    fn sync(&mut self, panel: &Panel, cx: &mut Desk, ctx: &Context) {
        if self
            .view()
            .focus
            .is_some_and(|id| !panel.rows.contains_key(&id))
        {
            self.return_to_library();
        }
        self.trail.retain(|id| panel.rows.contains_key(id));
        self.bibliography.update(cx, ctx, &panel.catalog);
        self.reconcile(
            &panel.catalog,
            &panel.relations,
            cx.graph_discussions(ctx),
            cx.vault_id,
        );
        let Some(graph) = self.graph.as_ref() else {
            return;
        };
        let view = self.local.as_mut().unwrap_or(&mut self.global);
        view.prepare(graph, panel, cx, ctx);
        self.citations.sync(panel, view, graph, &self.bibliography);
    }
}

impl Panel {
    /// One inline receipt per actual saved relationship. A guessed citation or a private project
    /// reply never creates a button in the library, even if its prose names a paper.
    pub(in crate::ui::library) fn graph_receipt(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        id: rd_core::TaskId,
    ) {
        let turns = cx.graph_discussions(ui.ctx());
        if !turns
            .iter()
            .any(|turn| turn.id == id && turn.anchors.len() >= 2)
        {
            return;
        }
        self.sky
            .reconcile(&self.catalog, &self.relations, turns, cx.vault_id);
        let Some(net) = &self.sky.graph else {
            return;
        };
        let Some(pairs) = net.by_turn.get(&id) else {
            return;
        };
        let mut show = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.label(
                kit::icon(icons::GRAPH)
                    .size(15.)
                    .color(ui.visuals().hyperlink_color),
            );
            kit::muted(ui, tr!("Linked in the paper universe", "已关联到论文宇宙"));
            for &(a, b) in pairs {
                let left = &self.catalog.papers[a];
                let right = &self.catalog.papers[b];
                let pair = format!("{} · {}", label(left), label(right));
                let button = ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(&pair)
                                .size(12.5)
                                .color(ui.visuals().hyperlink_color),
                        )
                        .frame_when_inactive(false)
                        .truncate(),
                    )
                    .accessible_name(&pair);
                if button
                    .on_hover_text(tr!("Inspect the two sources", "查看双方依据"))
                    .clicked()
                {
                    show = Some((left.id, right.id));
                }
            }
        });
        if let Some((a, b)) = show {
            // Keep the global camera and filters intact while opening a new evidence neighborhood.
            self.sky.return_to_library();
            self.open_evolution(a, cx);
            self.graph_action(Action::Select(Pick::Pair(a, b)), cx);
        }
    }

    /// Induced local trail edges among `ids` from the current sparse state.
    ///
    /// Updates any pending bibliography scan first and reports `pending`
    /// only for that read or its coalesced dirty window; a failed scan
    /// leaves `pending` false so callers do not poll again. Reconciling
    /// the network never runs the force-directed layout, and this read
    /// never opens the global page.
    pub(in crate::ui::library) fn trail_edges(
        &mut self,
        ctx: &egui::Context,
        cx: &mut crate::desk::Desk,
        ids: &[rd_core::PaperId],
    ) -> (Vec<crate::flow::trail::Edge>, bool) {
        self.sky.bibliography.update(cx, ctx, &self.catalog);
        let pending = self.sky.bibliography.pending();
        self.sky.reconcile(
            &self.catalog,
            &self.relations,
            cx.graph_discussions(ctx),
            cx.vault_id,
        );
        let Some(net) = self.sky.graph.as_ref() else {
            return (Vec::new(), pending);
        };
        (
            trail::edges(&self.catalog, &self.relations, net, ids),
            pending,
        )
    }

    pub(super) fn open_evolution(&mut self, id: PaperId, cx: &mut Desk) {
        if !self.rows.contains_key(&id) {
            return;
        }
        self.sky.focus(id);
        self.page = Page::Map;
        cx.emit(Intent::LibraryCenter);
    }

    pub(crate) fn reader_evolution(&mut self, sha: Revision, cx: &mut Desk) {
        let mut owners = self.catalog.papers.iter().filter(|paper| {
            paper.meta.sha == Some(sha) || paper.versions.iter().any(|v| v.sha == sha)
        });
        if let Some(id) = owners
            .next()
            .map(|p| p.id)
            .filter(|_| owners.next().is_none())
        {
            self.open_evolution(id, cx);
        } else {
            cx.status(tr!(
                "Identify this PDF in the library before opening its network.",
                "请先在知识库中确认这个 PDF 对应哪篇论文。"
            ));
        }
    }

    /// The window consumes Escape before drawing the central surface.
    pub(crate) fn graph_escape(&mut self) -> bool {
        if self.page != Page::Map || self.report_mode || self.awaiting_decision() {
            return false;
        }
        if self.chat_open() {
            self.open_chat(false);
            return true;
        }
        if self.sky.review.take().is_some() {
            return true;
        }
        if self.sky.citations.current().is_some() {
            self.sky.citations.back();
            return true;
        }
        let view = self.sky.view_mut();
        if view.pending_click.take().is_some() || view.selected.take().is_some() {
            return true;
        }
        if !view.query.is_empty() {
            view.query.clear();
            view.hits.clear();
            view.current_hit = 0;
            view.fit = true;
            view.camera.manual = false;
            return true;
        }
        if view.focus.is_none() {
            return false;
        }
        self.sky.back();
        true
    }

    fn inspect_graph_pick(&mut self, pick: Pick, reveal_citations: bool) {
        self.sky.citations.close();
        self.sky.view_mut().selected = Some(pick);
        if reveal_citations
            && self.sky.local.is_none()
            && let Pick::Node(id) = pick
        {
            self.sky.citations.reveal_if_matched(id);
        }
        if self.chat.idle() {
            self.open_chat(false);
        }
        self.request_dock = true;
    }

    /// A review is a local snapshot of the displayed neighborhood, not
    /// permission to fetch its other neighbors or hidden proof layers.
    fn review_branches(&mut self, pick: Pick, cx: &mut Desk) {
        let view = self.sky.view();
        let (Some(scene), Some(net)) = (&view.scene, &self.sky.graph) else {
            return;
        };
        if !view.scene_matches_catalog(self) {
            return;
        }
        let (id, other) = match pick {
            Pick::Node(id) => (id, None),
            Pick::Pair(id, other) => (id, Some(other)),
        };
        let Some(i) = self.rows.get(&id).and_then(|&row| scene.index(row)) else {
            return;
        };
        let paper = |i: usize| {
            let p = &self.catalog.papers[scene.nodes[i]];
            crate::flow::trail::Paper {
                id: p.id,
                title: p.meta.title.clone(),
                sha: p.meta.sha,
                year: p.meta.year.clone(),
            }
        };
        let mut papers = vec![paper(i)];
        let mut edges = Vec::new();
        for &k in &scene.near[i] {
            let link = &scene.links[k];
            let next = if i == link.a { link.b } else { link.a };
            if other.is_some_and(|id| self.catalog.papers[scene.nodes[next]].id != id) {
                continue;
            }
            let before = edges.len();
            trail::visible_edges(&self.catalog, &self.relations, net, link, &mut edges);
            if edges.len() > before {
                papers.push(paper(next));
            }
        }
        if edges.is_empty() {
            cx.status(tr!(
                "No visible relationship to review.",
                "当前没有可审阅的关联。"
            ));
            return;
        }
        let thread = rd_core::TaskId::new();
        let mut pane = crate::ui::conversation::trail::Pane::default();
        pane.open(cx, thread, false, papers, edges);
        self.sky.review = Some((thread, pane));
    }

    fn graph_action(&mut self, action: Action, cx: &mut Desk) {
        match action {
            Action::Select(pick) => self.inspect_graph_pick(pick, true),
            Action::Locate(id) => self.inspect_graph_pick(Pick::Node(id), false),
            Action::Review(pick) => self.review_branches(pick, cx),
            Action::Citations(id) => {
                if self.rows.contains_key(&id) {
                    self.sky.review = None;
                    self.sky.citations.open(id);
                }
            }
            Action::PreviousCitation => self.sky.citations.back(),
            Action::BackToGraph => self.sky.citations.close(),
            Action::EnableReferences => {
                let view = self.sky.view_mut();
                view.filters.reference = true;
                view.redraw();
            }
            Action::Clear => {
                self.sky.citations.close();
                self.sky.view_mut().selected = None;
            }
            Action::Focus(id) => self.sky.focus(id),
            Action::Global => self.sky.return_to_library(),
            Action::Back => self.sky.back(),
            Action::Discuss(Pick::Node(a)) => self.discuss_graph(cx, &[a]),
            Action::Discuss(Pick::Pair(a, b)) => self.discuss_graph(cx, &[a, b]),
            // The scope is recomputed from the current scene and catalog
            // when the action is taken, so a disappeared source or a stale
            // catalog version refuses instead of jumping or broadening.
            // text stays None: the draft and every other facet survive, and
            // the graph selection, focus and camera are left untouched.
            Action::SearchFocused => {
                let Some(ids) = self.sky.view().focused_scope(self) else {
                    return;
                };
                if !ids.is_empty() && self.begin_evidence_search(cx, None, Some(ids)) {
                    cx.emit(Intent::LibraryCenter);
                }
            }
            Action::SearchPair(a, b) => {
                let Some(ids) = self.sky.view().pair_scope(self, a, b) else {
                    return;
                };
                if self.begin_evidence_search(cx, None, Some(ids)) {
                    cx.emit(Intent::LibraryCenter);
                }
            }
            Action::Open(id) => {
                let Some(p) = self.rows.get(&id).map(|&i| &self.catalog.papers[i]) else {
                    return;
                };
                if let Some(sha) = p.meta.sha
                    && let Some(path) = self.versions.get(&sha)
                {
                    cx.emit(Intent::OpenPdf {
                        path: path.clone(),
                        sha: Some(sha),
                        page: None,
                        boxes: vec![],
                    });
                } else if let Some(note) = public_report(&self.catalog, p) {
                    cx.emit(Intent::OpenFile(rd_core::FileRef {
                        root: cx.vault_id,
                        path: note.path.clone(),
                    }));
                } else {
                    self.graph_action(Action::Select(Pick::Node(id)), cx);
                }
            }
        }
    }

    pub(super) fn map(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut sky = std::mem::take(&mut self.sky);
        let action = sky.display(ui, self, cx);
        self.sky = sky;
        if let Some(action) = action {
            self.graph_action(action, cx);
            ui.ctx().request_repaint();
        }
    }
}

fn public_report<'a>(book: &'a Catalog, p: &Paper) -> Option<&'a rd_library::Note> {
    let mut reports = p
        .reports
        .iter()
        .filter_map(|&id| book.note(id))
        .filter(|n| n.online && n.report && n.project.is_none() && n.diagnostic.is_none());
    let first = reports.next()?;
    reports.next().is_none().then_some(first)
}
