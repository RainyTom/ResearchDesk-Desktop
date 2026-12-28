use super::{kit, outcome, Book, Kind, Layout, Node, Outcome};
use egui::{pos2, Color32, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui};
use rd_core::{tr, trf};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Geometry uses dense, filtered indices. Links and displayed revision numbers always
/// use book indices, even when a related document is outside the current projection.
pub(super) struct Projection {
    filter: Option<Kind>,
    last: Option<Uuid>,
    pub(super) index: HashMap<Uuid, usize>,
    pub(super) rows: Vec<usize>,
    positions: Vec<Option<usize>>,
    tips: Vec<bool>,
    layout: Option<Layout>,
    selected: Option<usize>,
    pub(super) path: Vec<bool>,
    pub(super) candidates: Vec<usize>,
}

impl Projection {
    pub(super) fn new(book: &Book, filter: Option<Kind>) -> Self {
        let mut index = HashMap::with_capacity(book.nodes.len());
        let mut rows = Vec::new();
        let mut positions = vec![None; book.nodes.len()];
        let mut tips = vec![true; book.nodes.len()];
        for (i, node) in book.nodes.iter().enumerate() {
            index.insert(node.id, i);
            if filter.is_none_or(|kind| kind == node.text.kind) {
                positions[i] = Some(rows.len());
                rows.push(i);
            }
            // Influences are traceable edges, not edits that close a branch.
            for parent in &node.parents {
                tips[index[parent]] = false;
            }
        }
        let layout = (!rows.is_empty()).then(|| {
            Layout::layout(
                rows.iter()
                    .map(|&i| {
                        let node = &book.nodes[i];
                        node.parents
                            .iter()
                            .chain(&node.related)
                            .filter_map(|id| positions[index[id]])
                            .collect()
                    })
                    .collect(),
            )
        });
        Self {
            filter,
            last: book.nodes.last().map(|node| node.id),
            index,
            path: vec![false; rows.len()],
            rows,
            positions,
            tips,
            layout,
            selected: None,
            candidates: Vec::new(),
        }
    }

    pub(super) fn matches(&self, book: &Book, filter: Option<Kind>) -> bool {
        // The book is append-only; adoption/sharing can change without moving nodes.
        self.filter == filter
            && self.index.len() == book.nodes.len()
            && self.last == book.nodes.last().map(|node| node.id)
    }

    pub(super) fn contains(&self, id: Uuid) -> bool {
        self.index
            .get(&id)
            .is_some_and(|&i| self.positions[i].is_some())
    }

    pub(super) fn current(&self) -> usize {
        self.rows[self.selected.expect("nonempty projection has a selection")]
    }

    pub(super) fn select(&mut self, book: &Book, id: Uuid) {
        let index = self.index[&id];
        let selected = self.positions[index].expect("selected node is visible");
        if self.selected == Some(selected) {
            return;
        }
        self.selected = Some(selected);
        self.path.fill(false);
        self.path[selected] = true;
        // Reverse topological order visits both sides of a merge without a stack.
        for i in (0..=selected).rev() {
            if self.path[i] {
                let node = &book.nodes[self.rows[i]];
                for id in node.parents.iter().chain(&node.related) {
                    if let Some(parent) = self.positions[self.index[id]] {
                        self.path[parent] = true;
                    }
                }
            }
        }
        self.candidates.clear();
        if self.tips[index] {
            let kind = book.nodes[index].text.kind;
            // A failed tip is kept for inspection, never offered as a merge parent.
            self.candidates.extend(
                self.rows.iter().rev().copied().filter(|&i| {
                    i != index
                        && self.tips[i]
                        && book.nodes[i].text.kind == kind
                        && book.nodes[i].text.outcome != Outcome::Failed
                }),
            );
        }
    }

    pub(super) fn active_edge(&self, from: usize, to: usize) -> bool {
        self.path[from] && self.path[to]
    }

    pub(super) fn show(&self, ui: &mut Ui, book: &Book, reveal: bool) -> Option<usize> {
        let selected = self.selected?;
        self.layout
            .as_ref()?
            .show_custom(
                ui,
                selected,
                reveal,
                |from, to| self.active_edge(from, to),
                |ui, i, rect| card(ui, book, self.rows[i], rect, i == selected, self.path[i]),
            )
            .map(|i| self.rows[i])
    }
}

/// Failed revisions of the same kind that are not ancestors of `node`: offshoots of the
/// current path, kept inspectable as cautions rather than merged into it.
pub(super) fn failed_offshoots(book: &Book, node: &Node) -> Vec<usize> {
    let mut ancestors: HashSet<Uuid> = HashSet::new();
    let mut stack: Vec<Uuid> = node.parents.clone();
    while let Some(id) = stack.pop() {
        if ancestors.insert(id)
            && let Some(parent) = book.node(id)
        {
            stack.extend(parent.parents.iter().copied());
        }
    }
    ancestors.insert(node.id);
    book.nodes
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            entry.text.kind == node.text.kind
                && entry.text.outcome == Outcome::Failed
                && !ancestors.contains(&entry.id)
        })
        .map(|(index, _)| index)
        .collect()
}

fn dashed_rect(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let bounds = rect.shrink(1.);
    let edge = |from: Pos2, to: Pos2| {
        let length = from.distance(to);
        if length <= 0. {
            return;
        }
        let direction = (to - from) / length;
        let mut at = 0.;
        while at < length {
            let end = (at + 7.).min(length);
            painter.line_segment([from + direction * at, from + direction * end], stroke);
            at += 11.;
        }
    };
    edge(bounds.left_top(), bounds.right_top());
    edge(bounds.right_top(), bounds.right_bottom());
    edge(bounds.right_bottom(), bounds.left_bottom());
    edge(bounds.left_bottom(), bounds.left_top());
}

pub(super) fn judgment(node: &Node) -> String {
    trf!(
        "Recorded judgment: {}",
        "记录的判断：{}",
        outcome(node.text.outcome)
    )
}

pub(super) fn state(book: &Book, node: &Node) -> &'static str {
    let kind = node.text.kind;
    match (
        book.head(kind) == Some(node.id),
        book.adopted(kind) == Some(node.id),
    ) {
        (true, true) => tr!("Working · Adopted", "工作版 · 已采用"),
        (true, false) => tr!("Working", "工作版"),
        (false, true) => tr!("Adopted", "已采用"),
        (false, false) => "",
    }
}

fn card(ui: &mut Ui, book: &Book, index: usize, rect: Rect, selected: bool, active: bool) -> bool {
    let node = &book.nodes[index];
    let serial = index + 1;
    let kind = node.text.kind.label();
    let title = &node.text.title;
    let badge = state(book, node);
    let failed = node.text.outcome == Outcome::Failed;
    let meta = if badge.is_empty() {
        format!("#{serial} · {kind}")
    } else {
        format!("#{serial} · {kind} · {badge}")
    };
    let meta = if failed && !active {
        format!("{meta} · {}", tr!("Failed branch", "失败分支"))
    } else {
        meta
    };
    let verdict = judgment(node);
    let footer = if node.conflict {
        trf!("Fork · {verdict}", "分叉 · {verdict}")
    } else {
        verdict
    };
    let response = ui
        .interact(
            rect,
            ui.make_persistent_id(("document", node.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            ui.weak(&meta);
            ui.strong(title);
            ui.label(&footer);
        });
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            format!("{meta} · {title} · {footer}"),
        )
    });
    let visuals = ui.visuals();
    let painter = ui.painter();
    let accent = visuals.hyperlink_color;
    let hover = response.hovered() || response.has_focus();
    let stroke = if selected || response.has_focus() {
        Stroke::new(2., accent)
    } else if active || hover {
        Stroke::new(1., accent.gamma_multiply(0.7))
    } else {
        visuals.window_stroke
    };
    painter.rect(rect, 9., visuals.panel_fill, stroke, StrokeKind::Inside);
    // Off-path failures stay visually separate from the active path.
    if failed && !active && !selected {
        dashed_rect(painter, rect, visuals.warn_fg_color);
    }
    if selected || hover {
        painter.rect_filled(
            rect.shrink(2.),
            7.,
            accent.gamma_multiply(if selected { 0.10 } else { 0.04 }),
        );
    }
    let weak = visuals.weak_text_color();
    let ink = if active { accent } else { weak };
    let x = rect.left() + 12.;
    let width = rect.width() - 24.;
    let header = kit::caption(ui, RichText::new(meta).size(13.).color(ink), width, 1);
    painter.galley(pos2(x, rect.top() + 8.), header, ink);
    let name = kit::caption(ui, kit::emphasis(title, 16.), width, 1);
    painter.galley(
        pos2(x, rect.center().y - name.size().y * 0.5),
        name,
        visuals.text_color(),
    );
    let tone = if node.conflict || node.text.outcome == Outcome::Failed {
        visuals.warn_fg_color
    } else if node.text.outcome == Outcome::Succeeded {
        accent
    } else {
        weak
    };
    let y = rect.bottom() - 16.;
    painter.circle_filled(pos2(x + 3., y), 3., tone);
    let caption = kit::caption(
        ui,
        RichText::new(footer).size(12.5).color(tone),
        width - 12.,
        1,
    );
    painter.galley(pos2(x + 12., y - caption.size().y * 0.5), caption, tone);
    response.clicked()
}
