//! A single radio hit target per model. Decorative marks and meters never intercept input.
use super::{size, TranslationPreset};
use crate::ui::{brand, kit::icons};
use egui::{pos2, vec2, Align2, Color32, FontFamily, FontId, Rect, Stroke, StrokeKind, Ui};
use rd_core::{tr, trf};

pub(super) struct Card<'a> {
    pub name: &'a str,
    pub preset: Option<TranslationPreset>,
    pub bytes: u64,
    pub availability: Option<&'static str>,
    pub assigned: bool,
    pub preview: bool,
}

impl Card<'_> {
    pub fn show(&self, ui: &mut Ui) -> bool {
        let width = ui.available_width();
        let compact = width < 410.;
        let extra = compact && self.assigned;
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, if extra { 103. } else { 82. }),
            egui::Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::RadioButton,
                ui.is_enabled(),
                self.assigned,
                self.name,
            )
        });
        if !ui.is_rect_visible(rect) {
            return response.clicked();
        }
        let visuals = ui.visuals();
        let dark = visuals.dark_mode;
        let accent = if dark {
            Color32::from_rgb(120, 180, 255)
        } else {
            Color32::from_rgb(13, 105, 222)
        };
        let green = if dark {
            Color32::from_rgb(115, 220, 172)
        } else {
            Color32::from_rgb(14, 119, 77)
        };
        let muted = visuals.weak_text_color();
        let fill = if self.assigned {
            if dark {
                Color32::from_rgb(31, 49, 71)
            } else {
                Color32::from_rgb(232, 242, 255)
            }
        } else if response.hovered() {
            visuals.faint_bg_color
        } else {
            visuals.panel_fill
        };
        let stroke = if self.preview || response.has_focus() {
            Stroke::new(1.5, accent)
        } else {
            visuals.window_stroke
        };
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect(rect, 11., fill, stroke, StrokeKind::Inside);
        let radio = rect.min + vec2(20., 20.);
        if self.assigned {
            painter.circle_filled(radio, 8.5, accent);
            painter.text(
                radio,
                Align2::CENTER_CENTER,
                icons::CHECK,
                FontId::new(13., FontFamily::Name("phosphor".into())),
                fill,
            );
        } else {
            painter.circle_stroke(radio, 7., Stroke::new(1., muted));
        }
        let logo = Rect::from_center_size(radio + vec2(24., 0.), vec2(20., 20.));
        let quantizer = self.preset.and_then(|preset| match preset {
            TranslationPreset::Lmt4 | TranslationPreset::Lmt06 | TranslationPreset::Gemma4 => {
                preset.item().repo.split_once('/').map(|(owner, _)| owner)
            }
            _ => None,
        });
        // Community quantizations are not official releases by the base model's author.
        brand::paint(ui, logo, quantizer.unwrap_or(self.name));
        let right = rect.right() - 14.;
        let title_x = rect.left() + 62.;
        let detail_x = if compact { rect.left() + 36. } else { title_x };
        let title = pos2(title_x, radio.y);
        let detail = pos2(detail_x, radio.y + 21.);
        let flag = match self.preset {
            Some(TranslationPreset::HyMt3) => Some((tr!("Recommended", "推荐"), accent)),
            Some(preset) if preset.experimental() => {
                Some((tr!("Experimental", "实验性"), visuals.warn_fg_color))
            }
            _ => None,
        };
        let state = self.availability.map(|label| (label, green));
        let assignment = self.assigned.then(|| (tr!("Selected", "已选用"), accent));
        let info = match (self.preset, quantizer) {
            (Some(preset), Some(owner)) => trf!(
                "{}  ·  {} by {owner}  ·  {}",
                "{}  ·  {owner} 量化 · {}  ·  {}",
                preset.publisher(),
                preset.quantization(),
                preset.item().license
            ),
            (Some(preset), None) => format!(
                "{}  ·  {}  ·  {}",
                preset.publisher(),
                preset.quantization(),
                preset.item().license
            ),
            (None, _) => tr!("Local file  ·  GGUF", "本地文件  ·  GGUF").to_owned(),
        };
        line(
            &painter,
            title,
            right,
            self.name,
            FontId::new(14.5, FontFamily::Name("semibold".into())),
            visuals.text_color(),
            [flag, None],
        );
        line(
            &painter,
            detail,
            right,
            &info,
            FontId::proportional(13.),
            muted,
            if extra {
                [None, None]
            } else {
                [state, assignment]
            },
        );
        if extra {
            line(
                &painter,
                detail + vec2(0., 21.),
                right,
                "",
                FontId::proportional(12.),
                muted,
                [state, assignment],
            );
        }
        let bytes = size(self.bytes);
        let y = rect.bottom() - 19.;
        let label = tr!("Est. compute", "预计计算压力");
        let font = FontId::proportional(12.5);
        let start = painter
            .text(
                pos2(detail_x, y),
                Align2::LEFT_CENTER,
                label,
                font.clone(),
                muted,
            )
            .right()
            + 10.;
        let end = (right - 70.).min(start + 126.);
        let gap = 3.;
        let segment = ((end - start - 4. * gap) / 5.).max(0.);
        let load = estimate(self.bytes);
        let orange = if dark {
            Color32::from_rgb(255, 185, 82)
        } else {
            Color32::from_rgb(238, 148, 24)
        };
        if segment > 0. {
            for i in 0..5 {
                let x = start + i as f32 * (segment + gap);
                let r = Rect::from_min_size(pos2(x, y - 3.), vec2(segment, 6.));
                painter.rect_filled(
                    r,
                    3.,
                    if i < load {
                        orange
                    } else {
                        visuals.selection.bg_fill
                    },
                );
            }
        }
        painter.text(pos2(end + 12., y), Align2::LEFT_CENTER, &bytes, font, muted);
        response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
            ui.strong(self.name);
            ui.label(format!("{info}  ·  {bytes}"));
            if let Some(preset) = self.preset {
                let item = preset.item();
                ui.label(format!("Hugging Face  ·  {}", item.repo));
            }
            ui.weak(trf!(
                "Estimated load: {load}/5 based on file size relative to the largest download. Not a speed or memory measurement.",
                "预计计算压力：{load}/5，按文件大小相对目录中最大模型估算，不代表实测速度或内存占用。"
            ));
        }).clicked()
    }
}

// Compare file sizes only. Neither model names nor parameter counts imply a quality score.
fn estimate(bytes: u64) -> u64 {
    let largest = TranslationPreset::ALL
        .into_iter()
        .map(|p| p.item().bytes)
        .max()
        .expect("catalog");
    (bytes.min(largest) * 5).div_ceil(largest)
}

fn line(
    painter: &egui::Painter,
    at: egui::Pos2,
    right: f32,
    text: &str,
    font: FontId,
    color: Color32,
    badges: [Option<(&str, Color32)>; 2],
) {
    let badges = badges.map(|badge| {
        badge.map(|(label, ink)| {
            (
                painter.layout_no_wrap(label.into(), FontId::proportional(11.5), ink),
                ink,
            )
        })
    });
    let reserved: f32 = badges
        .iter()
        .flatten()
        .map(|(text, _)| text.size().x + 19.)
        .sum();
    let mut x = at.x;
    if !text.is_empty() {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((right - x - reserved).max(1.));
        let label = painter.layout_job(job);
        let size = label.size();
        painter.galley(pos2(x, at.y - size.y / 2.), label, color);
        x += size.x + 7.;
    }
    for (label, ink) in badges.into_iter().flatten() {
        let rect = Rect::from_min_size(pos2(x, at.y - 9.), vec2(label.size().x + 12., 18.));
        painter.rect_filled(rect, 5., ink.linear_multiply(0.12));
        painter.galley(pos2(x + 6., at.y - label.size().y / 2.), label, ink);
        x = rect.right() + 7.;
    }
}
