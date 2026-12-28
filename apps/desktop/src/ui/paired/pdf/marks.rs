use super::*;
use egui::{emath::RectTransform, Pos2, StrokeKind};

/// Geometry in unit page coordinates. A graphic is a navigation hint, never extra quoted text.
pub(super) struct Mark {
    pub lines: Vec<Rect>,
    pub graphic: Option<Rect>,
    pub primary: bool,
    pub turns: Vec<Backlink>,
}

pub(super) struct Marks {
    pub rows: Arc<Vec<Discussion>>,
    pub items: Vec<Mark>,
}

impl Mark {
    fn contains(&self, point: Pos2) -> bool {
        self.graphic.is_some_and(|r| r.contains(point))
            || self.lines.iter().any(|r| r.contains(point))
    }
}

impl Marks {
    pub(super) fn initial_offset(&self, sheet: Vec2, pane: Vec2) -> Vec2 {
        let Some(mark) = self.items.first().filter(|m| m.primary) else {
            return Vec2::ZERO;
        };
        let text = mark
            .lines
            .iter()
            .copied()
            .reduce(Rect::union)
            .expect("verified text boxes");
        let mut center = text.center().to_vec2() * sheet;
        // For a passage taller than the pane, put its opening line in view first.
        if text.height() * sheet.y > pane.y {
            center.y = text.top() * sheet.y + 0.4 * pane.y;
        }
        (center - pane * 0.5).clamp(Vec2::ZERO, (sheet - pane).max(Vec2::ZERO))
    }

    pub(super) fn hit(&self, point: Pos2) -> Vec<Backlink> {
        let mut rows: Vec<_> = self
            .items
            .iter()
            .filter(|m| m.contains(point))
            .flat_map(|m| m.turns.iter().copied())
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows
    }

    pub(super) fn paint(
        &self,
        ui: &Ui,
        sheet: Rect,
        response: egui::Response,
        choices: &mut Vec<Backlink>,
    ) -> Option<Backlink> {
        let transform =
            RectTransform::from_to(Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), sheet);
        let pointer = response.hover_pos().map(|p| transform.inverse() * p);
        let painter = ui.painter();
        let mut over = false;
        for mark in self.items.iter().rev() {
            let hot = !mark.turns.is_empty() && pointer.is_some_and(|p| mark.contains(p));
            over |= hot;
            let (ink, border) = if mark.primary {
                (
                    Color32::from_rgba_unmultiplied(255, 206, 30, if hot { 145 } else { 100 }),
                    Color32::from_rgb(202, 127, 0),
                )
            } else {
                (
                    Color32::from_rgba_unmultiplied(0, 150, 136, if hot { 83 } else { 40 }),
                    Color32::from_rgb(0, 121, 112),
                )
            };
            for &line in &mark.lines {
                let rect = transform.transform_rect(line);
                if ui.is_rect_visible(rect) {
                    painter.rect_filled(rect, 0.5, ink);
                }
            }
            if let Some(area) = mark.graphic {
                painter.rect_stroke(
                    transform.transform_rect(area),
                    1.,
                    (if hot { 2.5 } else { 1.5 }, border),
                    StrokeKind::Inside,
                );
            }
        }
        if over {
            let clicked = response.clicked();
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr!("Go to the linked discussion", "查看关联讨论"));
            if clicked {
                *choices = self.hit(pointer?);
                ui.ctx().request_repaint();
                return single(choices);
            }
        }
        None
    }

    pub(super) fn tag(&self, ui: &mut Ui, choices: &mut Vec<Backlink>) -> Option<Backlink> {
        let primary = self
            .items
            .first()
            .filter(|m| m.primary && !m.turns.is_empty())?;
        let count = primary.turns.len();
        let label = trf!("Discussions · {count}", "关联讨论 · {count}");
        if kit::action(ui, icons::CHAT_CIRCLE_TEXT, &label).clicked() {
            choices.clone_from(&primary.turns);
            return single(choices);
        }
        None
    }

    pub(super) fn choose(&self, ui: &mut Ui, choices: &mut Vec<Backlink>) -> Option<Backlink> {
        if choices.is_empty() {
            return None;
        }
        let mut result = None;
        ui.horizontal(|ui| {
            ui.weak(tr!("Choose a discussion", "选择关联讨论"));
            if kit::tool(ui, icons::X, tr!("Close", "关闭")).clicked() {
                choices.clear();
            }
        });
        ScrollArea::vertical()
            .id_salt("paired-turns")
            .max_height((ui.available_height() * 0.35).min(155.))
            .show(ui, |ui| {
                for (rank, &link) in choices.iter().enumerate() {
                    let turn = &self.rows[link.row];
                    let question = &turn.query;
                    let title = match turn.anchors[link.anchor].ordinal {
                        Some(n) => format!(
                            "{} · {}{n} · {question}",
                            turn.model,
                            crate::ui::library::saved_prefix(turn)
                        ),
                        None => format!("{} · {question}", turn.model),
                    };
                    if ui
                        .push_id((turn.id, link.anchor), |ui| {
                            ui.add(egui::Button::new(kit::caption(
                                ui,
                                egui::RichText::new(format!("{}. {title}", rank + 1)),
                                ui.available_width() - 2. * ui.spacing().button_padding.x,
                                2,
                            )))
                            .on_hover_text(question)
                            .clicked()
                        })
                        .inner
                    {
                        result = Some(link);
                    }
                }
            });
        if result.is_some() {
            choices.clear();
        }
        result
    }
}

fn single(choices: &mut Vec<Backlink>) -> Option<Backlink> {
    if choices.len() == 1 {
        choices.pop()
    } else {
        None
    }
}
