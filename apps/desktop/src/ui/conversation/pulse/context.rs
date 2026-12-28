//! Draw the measured window separately from estimated shares of the reviewed prompt.
use super::*;
use crate::flow::meter;

pub(super) struct Reading {
    pub used: Option<u64>,
    pub capacity: Option<u64>,
    pub estimated: bool,
    parts: ContextParts,
    input: Option<u64>,
    output: Option<u64>,
    preview: bool,
}
impl Reading {
    pub(super) fn new(metrics: Option<&TurnMetrics>, preview: Option<ContextParts>) -> Self {
        let parts = preview
            .or_else(|| metrics.map(|m| m.composition))
            .unwrap_or_default();
        let input = metrics.and_then(|m| m.input);
        let output = metrics.and_then(|m| m.output);
        let exact = metrics.and_then(|m| m.context_used);
        let total = meter::total(parts);
        let used = exact.or_else(|| match (input, output) {
            (Some(i), Some(o)) => i.checked_add(o),
            (Some(i), None) => Some(i),
            _ => (total > 0).then_some(total),
        });
        Self {
            used,
            capacity: metrics.and_then(|m| m.context_window).filter(|n| *n > 0),
            estimated: exact.is_none(),
            parts,
            input,
            output,
            preview: preview.is_some(),
        }
    }
    fn fraction(&self) -> Option<f32> {
        Some(self.used? as f32 / self.capacity? as f32)
    }
    pub(super) fn high(&self) -> bool {
        self.fraction().is_some_and(|f| f >= 0.85)
    }
    pub(super) fn summary(&self) -> String {
        let prefix = if self.estimated { "~" } else { "" };
        if let Some(f) = self.fraction() {
            return format!("{prefix}{:.0}%", f * 100.);
        }
        if let Some(n) = self.used {
            return format!("{prefix}{} tok", compact(n));
        }
        tr!("Context", "上下文").to_string()
    }
    pub(super) fn line(&self, ui: &Ui, r: &egui::Response) {
        if let Some(used) = self.fraction() {
            let (x, y) = (r.rect.left() + 5., r.rect.bottom() - 1.);
            let w = (r.rect.width() - 10.).max(1.);
            let fill = if self.high() {
                ui.visuals().warn_fg_color
            } else {
                ui.visuals().hyperlink_color
            };
            let a = egui::pos2(x, y);
            ui.painter()
                .line_segment([a, a + vec2(w, 0.)], (2., ui.visuals().window_stroke.color));
            ui.painter()
                .line_segment([a, a + vec2(w * used.min(1.), 0.)], (2., fill));
        }
    }
}

fn tone(index: usize, dark: bool) -> Color32 {
    let base = if dark {
        [
            [182, 147, 255],
            [135, 179, 250],
            [85, 207, 200],
            [134, 202, 150],
            [249, 186, 103],
            [228, 144, 180],
            [140, 151, 178],
        ]
    } else {
        [
            [133, 95, 197],
            [59, 112, 195],
            [21, 135, 139],
            [55, 133, 85],
            [179, 104, 30],
            [174, 77, 130],
            [101, 116, 137],
        ]
    };
    let [r, g, b] = base[index];
    Color32::from_rgb(r, g, b)
}

pub(super) fn context_details(ui: &mut Ui, current: &Reading) {
    ui.label(kit::emphasis(tr!("Context", "上下文"), 16.));
    let dark = ui.visuals().dark_mode;
    let size = ui.available_width();
    let used = current.used.map(number).unwrap_or_else(|| unknown().into());
    let capacity = current
        .capacity
        .map(number)
        .unwrap_or_else(|| unknown().into());
    let name = if current.preview {
        tr!("Current input · estimated", "当前请求 · 输入估算")
    } else if current.estimated {
        tr!("Last request · estimated usage", "上一轮 · 用量估算")
    } else {
        tr!("Reported context", "服务商上报")
    };
    if current.used.is_some() {
        measurement(
            ui,
            name,
            if current.capacity.is_some() {
                format!("{used} / {capacity} tokens · {}", current.summary())
            } else {
                format!("{used} tokens")
            },
        );
    } else {
        kit::muted(
            ui,
            tr!("No request measured yet.", "本会话尚无可用的请求统计。"),
        );
    }
    if let Some(limit) = current.capacity {
        if let Some(n) = current.used {
            let left = number(limit.abs_diff(n));
            measurement(
                ui,
                if n > limit {
                    tr!("Above capacity", "超出容量")
                } else {
                    tr!("Available", "剩余空间")
                },
                format!("{left} tokens"),
            );
        } else {
            measurement(ui, tr!("Context limit", "上下文容量"), capacity);
        }
        if let Some(f) = current.fraction() {
            let (bar, _) = ui.allocate_exact_size(vec2(size, 8.), egui::Sense::hover());
            ui.painter()
                .rect_filled(bar, 4., ui.visuals().window_stroke.color);
            let width = bar.width() * f.clamp(0., 1.);
            let mut part = bar;
            part.set_width(width);
            if width > 0. {
                ui.painter().rect_filled(
                    part,
                    4.,
                    if current.high() {
                        ui.visuals().warn_fg_color
                    } else {
                        ui.visuals().hyperlink_color
                    },
                );
            }
        }
    } else {
        kit::muted(
            ui,
            tr!(
                "The provider has not reported a context limit.",
                "服务未上报上下文容量，不推算剩余比例。"
            ),
        );
    }
    if let Some(n) = current.input {
        measurement(ui, tr!("Input", "实际输入"), number(n));
    }
    if let Some(n) = current.output {
        measurement(ui, tr!("Output", "实际输出"), number(n));
    }
    let p = current.parts;
    let total = meter::total(p);
    if total == 0 {
        return;
    }
    let rows = [
        (tr!("System rules", "系统指令"), p.system),
        (tr!("Assistant guidance", "辅助指引"), p.guidance),
        (tr!("Earlier questions", "历史提问"), p.history_user),
        (tr!("Earlier replies", "历史回复"), p.history_assistant),
        (tr!("Question", "当前问题"), p.question),
        (tr!("Source material", "参考资料"), p.sources),
        (tr!("Other messages", "其他消息"), p.other),
    ];
    ui.add_space(6.);
    ui.separator();
    ui.label(kit::emphasis(
        tr!("Input breakdown · estimate", "输入构成 · 估算"),
        14.,
    ));
    let (bar, _) = ui.allocate_exact_size(vec2(size, 10.), egui::Sense::hover());
    let mut left = bar.left();
    let counts = current.input.unwrap_or(total);
    for (i, (name, n)) in rows.into_iter().enumerate() {
        if n == 0 {
            continue;
        }
        let share = n as f64 / total as f64;
        let color = tone(i, dark);
        let right = (left + share as f32 * bar.width()).min(bar.right());
        if right - left > 0.6 {
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(left, bar.top()),
                    egui::pos2(right - 0.5, bar.bottom()),
                ),
                1.,
                color,
            );
        }
        left = right;
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(vec2(8., 8.), egui::Sense::hover());
            ui.painter().circle_filled(badge.center(), 3.5, color);
            ui.label(RichText::new(name).size(13.));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let count = compact((counts as f64 * share).round() as u64);
                let text = format!("~{count}  ·  {:.1}%", share * 100.);
                ui.label(RichText::new(text).monospace().size(12.5));
            });
        });
    }
    ui.add_space(4.);
    kit::muted(
        ui,
        tr!(
            "Shares use text weights from this request, scaled to measured input when available. They are not billing counts. Source material includes structured fields and shared project context.",
            "按本次请求的文本权重估算占比，有输入用量时按实测总数折算。参考资料含结构化字段和共享课题信息。分项不作计费依据。"
        ),
    );
}
