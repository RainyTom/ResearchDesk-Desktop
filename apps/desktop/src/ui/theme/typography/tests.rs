use super::*;
use egui::Theme;
use std::fs;

#[test]
fn missing_or_invalid_optional_faces_keep_windows_and_the_reading_choice() {
    let empty = tempfile::tempdir().unwrap();
    fs::write(empty.path().join("Inter-Regular.ttf"), b"\0\x01\0\0broken").unwrap();
    fs::write(empty.path().join("MiSans-Regular.otf"), b"OTTOtruncated").unwrap();
    let ctx = Context::default();
    install_catalog(&ctx, Arc::new(catalog(None, Some(empty.path()))));
    for face in [Face::Inter, Face::MiSans] {
        assert!(!face.available(&ctx));
        apply(&ctx, face, Reading::Large);
        assert_eq!(active_face(&ctx), Face::Windows);
        assert_eq!(reading(&ctx), Reading::Large);
    }
    ctx.run_pass(Default::default(), |ctx| {
        ctx.fonts_mut(|fonts| {
            for name in ["semibold", "translation"] {
                assert!(fonts.has_glyphs(&FontId::new(14., named(name)), "Paper 42"));
            }
            assert!(fonts.has_glyphs(
                &FontId::new(14., named("phosphor")),
                egui_phosphor::regular::BOOK
            ));
            let mono = FontId::monospace(14.);
            assert_eq!(fonts.glyph_width(&mono, 'i'), fonts.glyph_width(&mono, 'W'));
        });
    })
    .drop_without_applying_deltas();
}

#[test]
fn reading_size_and_reset_keep_both_palettes_and_zoom_independent() {
    let ctx = Context::default();
    install_catalog(&ctx, Arc::new(catalog(None, None)));
    ctx.set_zoom_factor(1.25);
    ctx.run_pass(Default::default(), |ctx| {
        let zoom = ctx.zoom_factor();
        for (preset, size, line, code) in [
            (Reading::Compact, 15., 23., 14.),
            (Reading::ExtraLarge, 20., 34., 17.),
            (Reading::Standard, 16., 26., 14.),
        ] {
            apply(ctx, Face::Windows, preset);
            let current = reading(ctx);
            assert_eq!((current.size(), current.line()), (size, line));
            assert_eq!(ctx.zoom_factor(), zoom);
            for theme in [Theme::Light, Theme::Dark] {
                let style = ctx.style_of(theme);
                assert_eq!(
                    style.text_styles[&TextStyle::Monospace],
                    FontId::monospace(code)
                );
                assert_eq!(style.text_styles[&TextStyle::Button].size, 14.);
                assert_eq!(style.visuals.dark_mode, theme == Theme::Dark);
            }
        }
    })
    .drop_without_applying_deltas();
}

#[cfg(windows)]
#[test]
fn per_user_directory_only_supplies_optional_families() {
    // Reuse the installed files read-only as a secondary root. No links,
    // copying, registry changes, or process-wide environment overrides.
    let dir = system_fonts().unwrap();
    let secondary = catalog(None, Some(&dir));
    for key in [
        "Segoe UI",
        "Chinese",
        "Chinese Bold",
        "Code",
        "Cambria Math",
    ] {
        assert!(!secondary.font_data.contains_key(key));
    }
    if dir.join("MiSans-Regular.otf").is_file() {
        let ctx = Context::default();
        install_catalog(&ctx, Arc::new(secondary));
        assert!(Face::MiSans.available(&ctx));
        apply(&ctx, Face::MiSans, Reading::Standard);
        ctx.run_pass(Default::default(), |ctx| {
            ctx.fonts_mut(|fonts| {
                assert!(fonts.has_glyphs(&FontId::proportional(14.), "研舟Aa19"));
            });
        })
        .drop_without_applying_deltas();
    }
}

#[cfg(windows)]
#[test]
fn installed_faces_render_mixed_text_and_switch_back_to_windows() {
    let dir = system_fonts().unwrap();
    let ctx = Context::default();
    install(&ctx);
    let has_yahei = dir.join("msyh.ttc").is_file();
    let has_bold = dir.join("msyhbd.ttc").is_file();
    let has_math = dir.join("cambria.ttc").is_file();
    let mut windows_width = None;
    for face in [Face::Windows, Face::MiSans, Face::Inter, Face::Windows] {
        if !face.available(&ctx) {
            continue;
        }
        apply(&ctx, face, Reading::Standard);
        ctx.run_pass(Default::default(), |ctx| {
            assert_eq!(active_face(ctx), face);
            ctx.fonts_mut(|fonts| {
                let body = FontId::proportional(14.);
                let mono = FontId::monospace(14.);
                assert_eq!(fonts.glyph_width(&mono, 'W'), fonts.glyph_width(&mono, '0'));
                assert_eq!(fonts.glyph_width(&mono, 'i'), fonts.glyph_width(&mono, '0'));
                assert_ne!(fonts.glyph_width(&body, 'i'), fonts.glyph_width(&body, 'W'));
                let width = fonts.glyph_width(&body, 'W');
                if face == Face::Windows {
                    assert_eq!(*windows_width.get_or_insert(width), width);
                } else {
                    assert_eq!(fonts.definitions().families[&body.family][0], face.label());
                }
                if has_math {
                    assert!(fonts.has_glyphs(&body, "∇⊗ℝ"));
                }
                if has_yahei {
                    if has_bold && face == Face::Windows {
                        let normal =
                            fonts.layout_no_wrap("研".into(), body.clone(), egui::Color32::WHITE);
                        let bold = fonts.layout_no_wrap(
                            "研".into(),
                            FontId::new(14., named("semibold")),
                            egui::Color32::WHITE,
                        );
                        assert_ne!(
                            normal.rows[0].glyphs[0].uv_rect.min,
                            bold.rows[0].glyphs[0].uv_rect.min
                        );
                    }
                    for id in [
                        body,
                        mono,
                        FontId::new(14., named("semibold")),
                        FontId::new(14., named("translation")),
                    ] {
                        let mixed = "研舟中文检索HNSW42";
                        assert!(fonts.has_glyphs(&id, mixed));
                        let row = fonts.layout_no_wrap(mixed.into(), id, egui::Color32::WHITE);
                        assert!(row.rows[0].glyphs.iter().all(|g| !g.uv_rect.is_nothing()));
                    }
                }
            });
        })
        .drop_without_applying_deltas();
    }
}
