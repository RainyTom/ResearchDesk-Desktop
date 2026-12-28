//! Paper-trail pane: explicit hops beside the conversation, or stacked with a
//! back action on narrow screens. Opening or browsing never sends a request.
use crate::{
    desk::{Desk, Intent},
    flow::trail::{
        Basis, Edge, Kind, Paper,
        direction::{Direction, Mark},
    },
    ui::{
        kit::{self, icons},
        source,
        theme::motion,
    },
};
use egui::{
    Align, Button, Color32, Layout, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, vec2,
};
use rd_core::{PaperId, ProjectId, TaskId, WorkspaceId, tr, trf};
use std::collections::{HashMap, HashSet};

mod graph;
mod inspection;
mod review;
mod session;
#[cfg(test)]
mod tests;

pub(crate) use graph::Node;
pub(crate) use inspection::anchors_current as sources_current;
use review::Review;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Trace,
    Turn(usize),
    Current,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Node(usize),
    Edge(usize),
}

/// A selection is an identity, not a position that can change after declining a branch.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Item {
    Paper(PaperId),
    Relation(Edge),
}

impl Item {
    fn locate<N: Node>(&self, papers: &[N], edges: &[Edge]) -> Option<Pick> {
        match self {
            Self::Paper(id) => papers.iter().position(|p| p.id() == *id).map(Pick::Node),
            Self::Relation(edge) => edges.iter().position(|e| e == edge).map(Pick::Edge),
        }
    }
}

pub(crate) enum Visit {
    Full,
    Inspect(Item),
}

#[derive(Clone, Copy)]
pub(crate) struct Pairing<'a> {
    pub(crate) turn: Option<TaskId>,
    pub(crate) thread: TaskId,
    pub(crate) references: Option<&'a crate::flow::library::references::References>,
}

#[derive(Clone, Copy)]
struct Bound {
    workspace: WorkspaceId,
    project_id: ProjectId,
    thread: TaskId,
    project_flag: bool,
    active_project: bool,
    origin: Origin,
    open: bool,
}

/// Relationship pane owned by one chat. Data is frozen at `open`; the pane
/// invalidates itself when workspace, project, thread or a paper version changes.
#[derive(Default)]
pub(crate) struct Pane {
    bound: Option<Bound>,
    papers: Vec<Paper>,
    edges: Vec<Edge>,
    review: Review,
    selected: Option<Item>,
    preview_graph: bool,
    suspended: bool,
    loaded: bool,
    notice: String,
    editing: Option<inspection::Edit>,
    confirm_close: bool,
    trail_width: Option<f32>,
    closing: bool,
}

const MAX_PAPERS: usize = 64;
const MAX_EDGES: usize = 128;
const GAP: f32 = 7.0;
const STACKED_BELOW: f32 = 680.0;

/// Only an excerpt-anchored extension or adaptation may read as directional advance.
fn directional(edge: &Edge) -> bool {
    matches!(edge.basis, Basis::Reading { .. })
        && matches!(edge.kind, Kind::Extension | Kind::Adaptation)
}

/// Strength order, applied before any cap: Reading > Passage > Report >
/// Record > Reference > Similarity.
fn group_rank(basis: &Basis) -> usize {
    match basis {
        Basis::Reading { .. } => 0,
        Basis::Passage { .. } => 1,
        Basis::Report => 2,
        Basis::Record => 3,
        Basis::Reference { .. } => 4,
        Basis::Similarity => 5,
    }
}

fn group_heading(rank: usize) -> &'static str {
    match rank {
        0 => tr!("Statements with excerpt anchors", "带摘录锚点的陈述"),
        1 => tr!("Method-context passages", "方法上下文段落"),
        2 => tr!("Links from reading reports", "精读报告中的关联"),
        3 => tr!("Tentative record leads", "暂定题录线索"),
        4 => tr!("Reference clues", "参考文献线索"),
        _ => tr!("Similarity clues", "相似性线索"),
    }
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Extension => tr!("Extension", "扩展"),
        Kind::Adaptation => tr!("Adaptation", "适配"),
        Kind::Comparison => tr!("Comparison", "对比"),
        Kind::Challenge => tr!("Challenge", "挑战"),
        Kind::Motivation => tr!("Motivation", "动机来源"),
        Kind::Related => tr!("Related", "关联"),
    }
}

fn kind_color(ui: &Ui, kind: Kind) -> Color32 {
    let visuals = ui.visuals();
    match kind {
        Kind::Extension | Kind::Adaptation => visuals.hyperlink_color,
        Kind::Comparison => visuals.text_color(),
        Kind::Challenge => visuals.warn_fg_color,
        Kind::Motivation | Kind::Related => visuals.weak_text_color(),
    }
}

/// Order papers so cited foundations come first; cycles keep supplied order.
fn order_rank(papers: &[Paper], edges: &[Edge]) -> HashMap<PaperId, usize> {
    let mut remaining: Vec<PaperId> = papers.iter().map(|p| p.id.clone()).collect();
    let mut order = Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        let pick = remaining
            .iter()
            .position(|id| {
                !edges.iter().any(|edge| {
                    // Comparisons and related pairs never create ancestry order.
                    directional(edge) && edge.to == *id && remaining.contains(&edge.from)
                })
            })
            .unwrap_or(0);
        order.push(remaining.remove(pick));
    }
    order
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect()
}

impl Pane {
    fn freeze(&mut self, papers: Vec<Paper>, edges: Vec<Edge>) {
        let mut seen_papers = HashSet::new();
        let mut frozen: Vec<Paper> = Vec::new();
        for paper in papers {
            if seen_papers.insert(paper.id.clone()) {
                frozen.push(paper);
            }
        }
        let known: HashSet<PaperId> = frozen.iter().map(|p| p.id.clone()).collect();
        let mut valid: Vec<Edge> = Vec::new();
        for edge in edges {
            if edge.from == edge.to
                || !known.contains(&edge.from)
                || !known.contains(&edge.to)
                || matches!(&edge.basis, Basis::Passage { page, quote } if *page == 0 || quote.trim().is_empty())
                || valid.contains(&edge)
            {
                continue;
            }
            valid.push(edge);
        }
        let rank = order_rank(&frozen, &valid);
        let mut indexed: Vec<(usize, Edge)> = valid.into_iter().enumerate().collect();
        indexed.sort_by_key(|(index, edge)| {
            // Only directional kinds inherit ancestry order; comparisons and
            // related pairs keep their supplied order and never chain.
            let directed = directional(edge);
            (
                group_rank(&edge.basis),
                if directed {
                    rank.get(&edge.from).copied().unwrap_or(usize::MAX)
                } else {
                    0
                },
                *index,
            )
        });
        // Strength wins the cap: sort first, then truncate, so the strongest
        // edges survive even when they were supplied late.
        indexed.truncate(MAX_EDGES);
        let kept: Vec<Edge> = indexed.into_iter().map(|(_, edge)| edge).collect();
        // Preserve the strongest endpoints within the paper cap.
        let mut by_strength: Vec<usize> = (0..frozen.len()).collect();
        by_strength.sort_by_key(|&index| {
            let id = &frozen[index].id;
            let best = kept
                .iter()
                .filter(|edge| &edge.from == id || &edge.to == id)
                .map(|edge| group_rank(&edge.basis))
                .min()
                .unwrap_or(usize::MAX);
            (best, index)
        });
        let selected: HashSet<PaperId> = by_strength
            .into_iter()
            .take(MAX_PAPERS)
            .map(|index| frozen[index].id.clone())
            .collect();
        self.papers = frozen
            .into_iter()
            .filter(|paper| selected.contains(&paper.id))
            .collect();
        self.edges = kept
            .into_iter()
            .filter(|edge| selected.contains(&edge.from) && selected.contains(&edge.to))
            .collect();
    }

    pub(crate) fn close(&mut self) {
        let width = self.trail_width;
        *self = Self {
            trail_width: width,
            ..Self::default()
        };
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.suspended && self.bound.is_some_and(|bound| bound.open)
    }

    /// Withdraw the view immediately. Keep only a researcher-edited draft, isolated in its chat.
    pub(crate) fn pause(&mut self) {
        // Declining the last new relation can make the draft equal to saved; the rejection
        // is still a human decision within this turn's unsent preview.
        if self.review.touched || self.editing.is_some() {
            self.suspended = true;
        } else {
            self.close();
        }
    }

    /// The owning surface rechecks its frozen turn/filter before restoring any hidden content.
    pub(crate) fn authorize(&mut self, cx: &Desk, thread: TaskId, allowed: bool) {
        let Some(bound) = self.bound else {
            return;
        };
        if !bound.matches(cx, thread) {
            self.close();
        } else if allowed && self.still_bound(cx, thread) {
            self.suspended = false;
        } else {
            self.pause();
        }
    }

    fn still_bound(&self, cx: &Desk, thread: TaskId) -> bool {
        let Some(bound) = self.bound else {
            return false;
        };
        bound.matches(cx, thread)
            && (bound.origin == Origin::Current
                || (self
                    .papers
                    .iter()
                    .all(|paper| current_paper(cx, paper).is_some())
                    && sources_current(cx, &self.edges)))
    }

    /// Allocate the bounded split and return the chat child, or `None` when closed.
    pub(crate) fn split(&mut self, ui: &mut Ui, cx: &mut Desk, thread: TaskId) -> Option<Ui> {
        let bound = self.bound?;
        if !bound.matches(cx, thread) {
            self.close();
            return None;
        }
        if !self.still_bound(cx, thread) {
            self.pause();
        }
        if self.suspended {
            // The original labels, excerpts, comments and focus must not appear in the new scope.
            ui.horizontal_wrapped(|ui| {
                ui.weak(tr!(
                    "A trail draft is held for its original source selection.",
                    "已为原资料范围保留轨迹草稿。"
                ));
                if ui
                    .button(tr!("Discard held preview", "放弃暂存的预览"))
                    .clicked()
                {
                    self.close();
                }
            });
            return None;
        }
        if !self.is_open() {
            return None;
        }
        self.closing = false;
        let rect = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        if rect.width() < 220. || rect.height() < 150. {
            return None;
        }
        let stacked = rect.width() < STACKED_BELOW;
        let (side_rect, chat_rect, lane_rect, side_width) = if stacked {
            let max_top = (rect.height() - GAP - 150.).max(120.);
            let top_h = (rect.height() * 0.40).clamp(120., max_top);
            let side = egui::Rect::from_min_size(rect.min, vec2(rect.width(), top_h));
            let lane = egui::Rect::from_min_size(
                egui::pos2(rect.min.x, side.max.y),
                vec2(rect.width(), GAP),
            );
            let chat = egui::Rect::from_min_max(egui::pos2(rect.min.x, lane.max.y), rect.max);
            (side, chat, Some(lane), rect.width())
        } else {
            let desired = self
                .trail_width
                .unwrap_or((rect.width() * 0.45).clamp(280., 620.));
            let max_side = (rect.width() - GAP - 300.).max(240.);
            let side_w = desired.clamp(240., max_side.max(240.));
            let chat_w = rect.width() - GAP - side_w;
            let chat = egui::Rect::from_min_size(rect.min, vec2(chat_w, rect.height()));
            let lane = egui::Rect::from_min_size(
                egui::pos2(chat.max.x, rect.min.y),
                vec2(GAP, rect.height()),
            );
            let side = egui::Rect::from_min_max(egui::pos2(lane.max.x, rect.min.y), rect.max);
            (side, chat, Some(lane), side_w)
        };
        ui.allocate_exact_size(rect.size(), Sense::hover());
        let mut side_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(("rd-trail-side", thread))
                .max_rect(side_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        side_ui.set_clip_rect(side_rect);
        self.paint(&mut side_ui, cx, stacked);
        if let Some(lane) = lane_rect {
            let lane_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(("rd-trail-lane", thread))
                    .max_rect(lane)
                    .layout(Layout::top_down(Align::Min)),
            );
            let response = lane_ui.interact(
                lane,
                lane_ui.make_persistent_id(("rd-trail-drag", thread)),
                Sense::drag(),
            );
            let stroke = Stroke::new(
                1.,
                if response.hovered() || response.dragged() {
                    lane_ui.visuals().hyperlink_color
                } else {
                    lane_ui.visuals().weak_text_color()
                },
            );
            if stacked {
                lane_ui.painter().line_segment(
                    [
                        egui::pos2(lane.min.x + 4., lane.center().y),
                        egui::pos2(lane.max.x - 4., lane.center().y),
                    ],
                    stroke,
                );
            } else {
                lane_ui.painter().line_segment(
                    [
                        egui::pos2(lane.center().x, lane.min.y + 4.),
                        egui::pos2(lane.center().x, lane.max.y - 4.),
                    ],
                    stroke,
                );
                if response.hovered() || response.dragged() {
                    lane_ui
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                let delta = response.drag_delta().x;
                if response.dragged() && delta != 0. {
                    let current = self.trail_width.unwrap_or(side_width);
                    self.trail_width = Some((current - delta).clamp(240., 760.));
                    lane_ui.ctx().request_repaint();
                }
            }
        }
        let mut chat = ui.new_child(
            UiBuilder::new()
                .id_salt(("rd-trail-chat", thread))
                .max_rect(chat_rect)
                .layout(ui.layout().clone()),
        );
        chat.set_clip_rect(chat_rect);
        if self.closing {
            self.close();
        }
        Some(chat)
    }

    fn paint(&mut self, ui: &mut Ui, cx: &mut Desk, stacked: bool) {
        let Some(bound) = self.bound else {
            return;
        };
        motion::enter(
            ui,
            ("rd-trail", bound.workspace, bound.project_id, bound.thread),
        );
        ui.horizontal(|ui| {
            if stacked
                && kit::action(
                    ui,
                    icons::ARROW_LEFT,
                    tr!("Back to conversation", "返回对话"),
                )
                .clicked()
            {
                self.closing = true;
            }
            ui.label(
                RichText::new(tr!("Paper trail", "论文轨迹"))
                    .strong()
                    .size(15.),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if kit::tool(ui, icons::X, tr!("Close paper trail", "关闭论文轨迹")).clicked()
                {
                    self.closing = true;
                }
            });
        });
        ui.label(
            RichText::new(if bound.project_flag {
                tr!("Project papers", "课题文献")
            } else {
                tr!("Library papers", "文献库文献")
            })
            .weak()
            .size(12.5),
        );
        if self.closing && self.keeps_edits() {
            self.closing = false;
            self.confirm_close = true;
        }
        if self.confirm_close {
            ui.label(tr!(
                "Discard your unapplied preview?",
                "要放弃尚未应用的预览吗？"
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr!("Discard preview", "放弃预览")).clicked() {
                    self.closing = true;
                }
                if ui.button(tr!("Keep editing", "继续调整")).clicked() {
                    self.confirm_close = false;
                }
            });
        }
        ScrollArea::vertical()
            .id_salt(("rd-trail-scroll", bound.thread))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.workspace(ui, cx, bound);
            });
    }

    /// Open the frozen version or its exact citing page, never a replacement PDF.
    fn open_paper(cx: &mut Desk, paper: &Paper, page: Option<u32>) {
        let current = current_paper(cx, paper);
        let Some(sha) = paper.sha.filter(|_| current.is_some()) else {
            cx.status(tr!(
                "No PDF version is linked to this paper yet.",
                "这篇论文尚未关联原文版本。"
            ));
            return;
        };
        let archived = cx.store.object_path(sha);
        let Some(path) = archived
            .is_file()
            .then_some(archived)
            .or_else(|| current.and_then(|item| item.pdf.clone()))
        else {
            cx.status(tr!(
                "PDF version not found. Check the original in Library.",
                "找不到此 PDF 版本，请在文献库核对原件"
            ));
            return;
        };
        cx.emit(Intent::OpenPdf {
            path,
            sha: Some(sha),
            page,
            boxes: vec![],
        });
    }
}

impl Bound {
    fn matches(self, cx: &Desk, thread: TaskId) -> bool {
        self.workspace == cx.workspace_id
            && self.project_id == cx.project_id
            && self.active_project == cx.has_project()
            && self.thread == thread
    }
}

fn current_paper<'a>(cx: &'a Desk, paper: &Paper) -> Option<&'a crate::desk::PaperInfo> {
    cx.papers
        .iter()
        .find(|p| p.id == paper.id && p.sha == paper.sha && p.title == paper.title)
}
