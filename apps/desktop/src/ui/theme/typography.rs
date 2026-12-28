//! Window-local text preferences over an immutable catalog of installed system faces.

mod system;
#[cfg(test)]
mod tests;

use std::{
    path::Path,
    sync::{Arc, LazyLock},
};

use egui::{Context, FontDefinitions, FontFamily, FontId, Id, TextStyle};
use serde::{Deserialize, Serialize};
use system::system_fonts;

/// Requested UI family. An unavailable request resolves to the Windows stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Face {
    #[default]
    Windows,
    MiSans,
    Inter,
}

impl Face {
    /// Settings display order, including unavailable choices.
    pub const ALL: [Self; 3] = [Self::Windows, Self::MiSans, Self::Inter];

    /// Family name for settings, independent of the current fallback.
    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => rd_core::tr!("Windows default", "Windows 默认"),
            Self::MiSans => "MiSans",
            Self::Inter => "Inter",
        }
    }

    /// Whether this context can use the selected stack without substituting another one.
    pub fn available(self, ctx: &Context) -> bool {
        self == Self::Windows || installed(ctx).is_some_and(|fonts| self.is_installed(&fonts))
    }

    fn is_installed(self, fonts: &FontDefinitions) -> bool {
        match self {
            Self::Windows => true,
            Self::MiSans => fonts.font_data.contains_key("MiSans"),
            Self::Inter => fonts.font_data.contains_key("Inter"),
        }
    }
}

/// Content size, independent of the application zoom and the size of controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reading {
    Compact,
    #[default]
    Standard,
    Large,
    ExtraLarge,
}

impl Reading {
    /// Presets in increasing order of text size.
    pub const ALL: [Self; 4] = [Self::Compact, Self::Standard, Self::Large, Self::ExtraLarge];

    /// Prose font size in logical points.
    pub fn size(self) -> f32 {
        match self {
            Self::Compact => 15.,
            Self::Standard => 16.,
            Self::Large => 18.,
            Self::ExtraLarge => 20.,
        }
    }

    /// Prose line height in logical points.
    pub fn line(self) -> f32 {
        match self {
            Self::Compact => 23.,
            Self::Standard => 26.,
            Self::Large => 30.,
            Self::ExtraLarge => 34.,
        }
    }

    /// Monospace text size in logical points.
    pub fn code(self) -> f32 {
        match self {
            Self::Compact | Self::Standard => 14.,
            Self::Large => 16.,
            Self::ExtraLarge => 17.,
        }
    }
}

/// The current content preset, including in contexts without a saved appearance.
pub fn reading(ctx: &Context) -> Reading {
    ctx.data(|data| data.get_temp(Id::NULL)).unwrap_or_default()
}

/// The effective family after checking local availability, not the saved request.
pub fn active_face(ctx: &Context) -> Face {
    ctx.data(|data| data.get_temp(Id::NULL)).unwrap_or_default()
}

fn installed(ctx: &Context) -> Option<Arc<FontDefinitions>> {
    ctx.data(|data| data.get_temp(Id::unique("native-font-catalog")))
}

/// Apply text changes to both palettes without resizing controls or changing zoom.
pub fn apply(ctx: &Context, face: Face, reading: Reading) {
    let (current, previous) = (active_face(ctx), self::reading(ctx));
    let mut effective = current;
    if face != current
        && let Some(base) = installed(ctx)
    {
        effective = if face.is_installed(&base) {
            face
        } else {
            Face::Windows
        };
        if effective != current {
            ctx.set_fonts(for_face(&base, effective));
        }
    }
    if effective == current && previous == reading {
        return;
    }
    if previous.code() != reading.code() {
        ctx.all_styles_mut(|style| {
            style
                .text_styles
                .insert(TextStyle::Monospace, FontId::monospace(reading.code()));
        });
    }
    ctx.data_mut(|data| {
        data.insert_temp(Id::NULL, effective);
        data.insert_temp(Id::NULL, reading);
    });
    ctx.request_repaint();
}

pub(super) fn install(ctx: &Context) {
    static SYSTEM: LazyLock<Arc<FontDefinitions>> = LazyLock::new(|| {
        Arc::new(catalog(
            system_fonts().as_deref(),
            system::user_fonts().as_deref(),
        ))
    });
    install_catalog(ctx, Arc::clone(&SYSTEM));
}

fn install_catalog(ctx: &Context, fonts: Arc<FontDefinitions>) {
    ctx.set_fonts((*fonts).clone());
    ctx.data_mut(|data| {
        data.insert_temp(Id::unique("native-font-catalog"), fonts);
        data.insert_temp(Id::NULL, Face::Windows);
        data.insert_temp(Id::NULL, Reading::Standard);
    });
    ctx.all_styles_mut(|style| {
        style.text_styles.extend([
            (TextStyle::Small, FontId::proportional(13.)),
            (TextStyle::Body, FontId::proportional(14.)),
            (TextStyle::Button, FontId::proportional(14.)),
            (TextStyle::Heading, FontId::new(18., named("semibold"))),
            (
                TextStyle::Monospace,
                FontId::monospace(Reading::Standard.code()),
            ),
        ]);
    });
}

fn named(name: &'static str) -> FontFamily {
    FontFamily::Name(name.into())
}

fn catalog(system_dir: Option<&Path>, user_dir: Option<&Path>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // Keep the dedicated icon family ahead of Windows private-use glyphs.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    system::register(&mut fonts, system_dir, user_dir);
    let chain = |names: &[&str], fallback: &FontFamily| -> Vec<String> {
        names
            .iter()
            .filter(|&&name| fonts.font_data.contains_key(name))
            .map(|&name| name.to_owned())
            .chain(fonts.families[fallback].iter().cloned())
            .collect()
    };
    let normal = FontFamily::Proportional;
    let body = chain(&["Segoe UI", "Chinese", "Cambria Math"], &normal);
    let emphasis = chain(
        &[
            "Segoe UI Semibold",
            "Chinese Bold",
            "Segoe UI",
            "Chinese",
            "Cambria Math",
        ],
        &normal,
    );
    let translation = chain(
        &[
            "Segoe UI",
            "Chinese",
            "Cambria Math",
            "Japanese",
            "Korean",
            "Traditional Chinese",
        ],
        &normal,
    );
    let reading_serif = chain(&["Reading Serif", "Chinese"], &normal);
    let reading_sans = chain(&["Reading Sans", "Chinese"], &normal);
    let reading_kai = chain(&["Reading Kai", "Reading Serif", "Chinese"], &normal);
    drop(chain);
    // The built-in mono face must still own ASCII when no Windows mono is present.
    let mut mono = fonts
        .families
        .remove(&FontFamily::Monospace)
        .unwrap_or_default();
    let text_end = mono.len().min(1);
    for name in ["Cambria Math", "Chinese"] {
        if fonts.font_data.contains_key(name) {
            mono.insert(text_end, name.into());
        }
    }
    if fonts.font_data.contains_key("Code") {
        mono.insert(0, "Code".into());
    }
    fonts.families.extend([
        (normal, body),
        (FontFamily::Monospace, mono),
        (named("semibold"), emphasis),
        (named("translation"), translation),
        (named("reading-serif"), reading_serif),
        (named("reading-sans"), reading_sans),
        (named("reading-kai"), reading_kai),
    ]);
    fonts
}

// Cloning definitions only shares the font blobs. Start from Windows on every
// switch, so selecting a previous family cannot accumulate stale fallbacks.
fn for_face(base: &FontDefinitions, face: Face) -> FontDefinitions {
    let mut fonts = base.clone();
    let (regular, emphasis) = match face {
        Face::Windows => return fonts,
        Face::MiSans => ("MiSans", "MiSans Semibold"),
        Face::Inter => ("Inter", "Inter Semibold"),
    };
    for family in [FontFamily::Proportional, named("translation")] {
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, regular.into());
    }
    if fonts.font_data.contains_key(emphasis) {
        fonts
            .families
            .entry(named("semibold"))
            .or_default()
            .insert(0, emphasis.into());
    }
    fonts
}
