//! Accent and paper palettes applied over the baseline theme.

use egui::{Color32, Stroke};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Accent {
    #[default]
    Ocean,
    Teal,
    Iris,
    Rose,
    Amber,
}

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Paper {
    #[default]
    Neutral,
    Parchment,
    Mist,
}

fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl Accent {
    pub(crate) const ALL: [Self; 5] =
        [Self::Ocean, Self::Teal, Self::Iris, Self::Rose, Self::Amber];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ocean => rd_core::tr!("Ocean", "海洋"),
            Self::Teal => rd_core::tr!("Teal", "青绿"),
            Self::Iris => rd_core::tr!("Iris", "鸢尾紫"),
            Self::Rose => rd_core::tr!("Rose", "玫瑰"),
            Self::Amber => rd_core::tr!("Amber", "琥珀"),
        }
    }
    pub(crate) fn color(self, dark: bool) -> Color32 {
        let (light, night) = match self {
            Self::Ocean => (0x285fbd, 0x99c2ff),
            Self::Teal => (0x006b62, 0x74e3d0),
            Self::Iris => (0x5a34d5, 0xc2b2ff),
            Self::Rose => (0xae1f3f, 0xffa8bc),
            Self::Amber => (0x8a5200, 0xffc94d),
        };
        rgb(if dark { night } else { light })
    }
}

impl Paper {
    pub(crate) const ALL: [Self; 3] = [Self::Neutral, Self::Parchment, Self::Mist];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Neutral => rd_core::tr!("Neutral", "中性"),
            Self::Parchment => rd_core::tr!("Parchment", "羊皮纸"),
            Self::Mist => rd_core::tr!("Mist", "薄雾"),
        }
    }
    pub(crate) fn surfaces(self, dark: bool) -> [Color32; 3] {
        let values = match (self, dark) {
            (Self::Neutral, false) => [0xffffff, 0xf5f6f8, 0xf9fafb],
            (Self::Neutral, true) => [0x191b1e, 0x141517, 0x15171b],
            (Self::Parchment, false) => [0xfdf6e9, 0xf5e9d3, 0xfcf3e2],
            (Self::Parchment, true) => [0x262119, 0x1b1712, 0x171410],
            (Self::Mist, false) => [0xf4f8fa, 0xe6eef2, 0xeef3f6],
            (Self::Mist, true) => [0x212a30, 0x171f24, 0x151c20],
        };
        values.map(rgb)
    }

    /// Secondary text color tuned per paper so weak labels keep AA contrast on
    /// that paper's panel, sidebar and field surfaces (and the row washes drawn
    /// over them) without raising the neutral hierarchy everywhere.
    pub(crate) fn weak_text_color(self, dark: bool) -> Color32 {
        let values = match (self, dark) {
            (Self::Neutral, false) => 0x4d5a6d,
            (Self::Neutral, true) => 0xabb7c8,
            (Self::Parchment, false) => 0x47546a,
            (Self::Parchment, true) => 0xb5c3d4,
            (Self::Mist, false) => 0x4a5769,
            (Self::Mist, true) => 0xbccadb,
        };
        rgb(values)
    }
}

/// Paints colors only. Motion timing and scroll behavior belong to
/// `super::motion::configure`, called from the single saved appearance preference.
pub(crate) fn apply(style: &mut egui::Style, accent: Accent, paper: Paper) {
    let dark = style.visuals.dark_mode;
    let accent = accent.color(dark);
    let [fill, sidebar, extreme] = paper.surfaces(dark);
    {
        let v = &mut style.visuals;
        v.window_fill = fill;
        v.panel_fill = fill;
        v.faint_bg_color = sidebar;
        v.extreme_bg_color = extreme;
        v.hyperlink_color = accent;
        v.weak_text_color = Some(paper.weak_text_color(dark));
        v.selection.stroke = Stroke::new(1.0, accent);
        v.widgets.noninteractive.bg_fill = sidebar;
        v.widgets.noninteractive.weak_bg_fill = sidebar;
        v.widgets.active.bg_stroke = Stroke::new(1.0, accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wcag_luminance(color: Color32) -> f32 {
        let linear = [color.r(), color.g(), color.b()].map(|v| {
            let s = f32::from(v) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        });
        linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722
    }
    fn contrast(a: Color32, b: Color32) -> f32 {
        let (x, y) = (wcag_luminance(a), wcag_luminance(b));
        let (hi, lo) = if x >= y { (x, y) } else { (y, x) };
        (hi + 0.05) / (lo + 0.05)
    }
    #[test]
    fn accent_contrast_on_every_surface() {
        for paper in Paper::ALL {
            for dark in [false, true] {
                for background in paper.surfaces(dark) {
                    for accent in Accent::ALL {
                        assert!(
                            contrast(accent.color(dark), background) >= 4.5,
                            "{accent:?} on {paper:?} dark={dark}"
                        );
                    }
                }
            }
        }
    }
}
