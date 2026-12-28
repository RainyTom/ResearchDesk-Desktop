//! Startup-only discovery. Neither rendering nor switching a preference touches disk.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use egui::{
    Color32, FontData, FontDefinitions, FontFamily, FontId,
    epaint::text::{Fonts, HintingTarget, SmoothHinting},
};
use resvg::usvg::fontdb;

pub(super) fn system_fonts() -> Option<PathBuf> {
    let root = PathBuf::from(env::var_os("SystemRoot")?);
    root.is_absolute().then(|| root.join("Fonts"))
}

pub(super) fn user_fonts() -> Option<PathBuf> {
    let root = PathBuf::from(env::var_os("LOCALAPPDATA")?);
    root.is_absolute()
        .then(|| root.join("Microsoft/Windows/Fonts"))
}

pub(super) fn register(
    fonts: &mut FontDefinitions,
    system_dir: Option<&Path>,
    user_dir: Option<&Path>,
) {
    let mut add = |key: &str, candidates: &[(&str, u32)], sample: &str| {
        // Exhaust system candidates before trying any per-user filename.
        let optional = matches!(
            key,
            "MiSans" | "MiSans Semibold" | "Inter" | "Inter Semibold"
        );
        let mut roots = system_dir.into_iter().chain(user_dir.filter(|_| optional));
        let Some(data) = roots.find_map(|dir| {
            candidates
                .iter()
                .find_map(|&(file, index)| load(&dir.join(file), index, key, sample))
        }) else {
            return false;
        };
        fonts.font_data.insert(key.into(), data);
        true
    };
    add("Segoe UI", &[("segoeui.ttf", 0)], "Aa19");
    add(
        "Segoe UI Semibold",
        &[("seguisb.ttf", 0), ("segoeuib.ttf", 0)],
        "Aa19",
    );
    add(
        "Chinese",
        &[
            ("msyh.ttc", 1),
            ("msyh.ttf", 0),
            ("simhei.ttf", 0),
            ("simsun.ttc", 0),
        ],
        "研舟检索",
    );
    add(
        "Chinese Bold",
        &[("msyhbd.ttc", 1), ("msyhbd.ttf", 0)],
        "研舟检索",
    );
    add(
        "Code",
        &[("CascadiaMono.ttf", 0), ("consola.ttf", 0)],
        "iW09",
    );
    add("Cambria Math", &[("cambria.ttc", 1)], "∇⊗ℝ");
    add(
        "Reading Serif",
        &[("simsun.ttc", 0), ("simsun.ttf", 0), ("STSONG.TTF", 0)],
        "研舟检索",
    );
    add(
        "Reading Sans",
        &[("msyh.ttc", 1), ("msyh.ttf", 0), ("simhei.ttf", 0)],
        "研舟检索",
    );
    add(
        "Reading Kai",
        &[("simkai.ttf", 0), ("STKAITI.TTF", 0), ("stkaiti.ttf", 0)],
        "研舟检索",
    );
    add(
        "Japanese",
        &[
            ("YuGothM.ttc", 0),
            ("YuGothR.ttc", 0),
            ("meiryo.ttc", 0),
            ("msgothic.ttc", 0),
        ],
        "あア",
    );
    add("Korean", &[("malgun.ttf", 0), ("gulim.ttc", 0)], "한글");
    add(
        "Traditional Chinese",
        &[("msjh.ttc", 0), ("mingliu.ttc", 0)],
        "論證",
    );
    if add(
        "MiSans",
        &[("MiSans-Regular.otf", 0), ("MiSans-Regular.ttf", 0)],
        "研舟Aa19",
    ) {
        add(
            "MiSans Semibold",
            &[
                ("MiSans-Semibold.otf", 0),
                ("MiSans-Medium.otf", 0),
                ("MiSans-Semibold.ttf", 0),
            ],
            "研舟Aa19",
        );
    }
    if add(
        "Inter",
        &[
            ("Inter-Regular.ttf", 0),
            ("Inter-Regular.otf", 0),
            ("InterVariable.ttf", 0),
            ("Inter-VariableFont_opsz,wght.ttf", 0),
            ("Inter_18pt-Regular.ttf", 0),
        ],
        "Aa19",
    ) {
        add(
            "Inter Semibold",
            &[
                ("Inter-SemiBold.ttf", 0),
                ("Inter-SemiBold.otf", 0),
                ("Inter_18pt-SemiBold.ttf", 0),
            ],
            "Aa19",
        );
    }
}

fn load(path: &Path, index: u32, key: &str, sample: &str) -> Option<Arc<FontData>> {
    let bytes = fs::read(path).ok()?;
    // fontdb reserves one entry per declared face before parsing the TTC offsets.
    if bytes.starts_with(b"ttcf") {
        let count = u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?);
        if count as usize > (bytes.len() - 12) / 4 {
            return None;
        }
    }
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    let mut db = fontdb::Database::new();
    db.load_font_source(fontdb::Source::Binary(Arc::clone(&data.font)));
    let face = db.faces().find(|face| face.index == index)?;
    let family = |name: &str| {
        face.families
            .iter()
            .any(|(f, _)| f.eq_ignore_ascii_case(name))
    };
    if face.style != fontdb::Style::Normal {
        return None;
    }
    match key {
        "MiSans" | "MiSans Semibold" if !family("MiSans") => return None,
        "Inter" | "Inter Semibold"
            if !(family("Inter") || family("Inter Variable") || family("Inter 18pt")) =>
        {
            return None;
        }
        "Code" if !face.monospaced => return None,
        "Chinese" | "Chinese Bold" if index == 1 => {
            if !family("Microsoft YaHei UI") {
                return None;
            }
            // Both UI faces ship TrueType instructions for fitting stems to the pixel grid.
            data.tweak.hinting_target = HintingTarget::Smooth(SmoothHinting {
                symmetric_rendering: false,
                preserve_linear_metrics: false,
                ..Default::default()
            });
        }
        _ => {}
    }
    let data = Arc::new(data);
    renders(&data, sample).then_some(data)
}

// A valid name table or cmap alone doesn't prove that the outline renderer can
// draw this face. Check it in isolation, with no fallback that could mask a bad
// CFF/TrueType outline. epaint's Family::new panics on malformed font data.
fn renders(data: &Arc<FontData>, sample: &str) -> bool {
    let mut definitions = FontDefinitions::empty();
    definitions
        .font_data
        .insert("probe".into(), Arc::clone(data));
    definitions
        .families
        .insert(FontFamily::Proportional, vec!["probe".into()]);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut fonts = Fonts::new(Default::default(), definitions);
        let id = FontId::proportional(14.);
        if !fonts.has_glyphs(&id, sample) {
            return false;
        }
        let galley =
            fonts
                .with_pixels_per_point(1.)
                .layout_no_wrap(sample.into(), id, Color32::WHITE);
        galley.rows.first().is_some_and(|row| {
            !row.glyphs.is_empty() && row.glyphs.iter().all(|g| !g.uv_rect.is_nothing())
        })
    }))
    .unwrap_or(false)
}
