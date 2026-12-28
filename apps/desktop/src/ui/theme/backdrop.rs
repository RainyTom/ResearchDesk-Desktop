mod decode;

use super::palette::{Accent, Paper};
use std::path::PathBuf;

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
struct Settings {
    accent: Accent,
    paper: Paper,
    // Legacy carrier only: read solely to migrate the pre-SavedAppearance toggle
    // (see `legacy_reduced_motion`). Never shown and never applied from here;
    // accent/paper writes below preserve it until an appearance save supersedes it.
    reduced_motion: bool,
    photo: Option<PathBuf>,
    opacity: u8,
}

/// The old studio-appearance opt-in, consulted only when the saved appearance
/// record predates its own `reduced_motion` field. Unreadable records read as off.
pub(crate) fn legacy_reduced_motion(store: &rd_store::Store) -> bool {
    store
        .get::<Settings>(rd_store::Table::Session, "desktop", KEY)
        .ok()
        .flatten()
        .is_some_and(|saved| saved.reduced_motion)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            accent: Accent::default(),
            paper: Paper::default(),
            reduced_motion: false,
            photo: None,
            opacity: 10,
        }
    }
}

type Photo = (PathBuf, egui::ColorImage);
type Decoded = rd_core::Result<Option<Photo>>;
const KEY: &str = "studio-appearance-v1";

pub(crate) struct Backdrop {
    settings: Settings,
    current: Option<(egui::TextureHandle, egui::Vec2)>,
    pending: Option<std::sync::mpsc::Receiver<Decoded>>,
    error: Option<String>,
}

impl Backdrop {
    pub(crate) fn load(store: &rd_store::Store, ctx: &egui::Context) -> Self {
        let (mut settings, error) =
            match store.get::<Settings>(rd_store::Table::Session, "desktop", KEY) {
                Ok(saved) => (saved.unwrap_or_default(), None),
                Err(e) => (Settings::default(), Some(e.to_string())),
            };
        settings.opacity = settings.opacity.clamp(4, 24);
        let mut view = Self {
            settings,
            current: None,
            pending: None,
            error,
        };
        view.apply(ctx);
        if let Some(path) = view.settings.photo.clone() {
            view.launch(ctx, Some(path));
        }
        view
    }

    fn apply(&self, ctx: &egui::Context) {
        let s = &self.settings;
        // Colors only: reapplying accent/paper must never resurrect motion timing
        // or scroll/kinetic behavior the saved appearance preference turned off.
        ctx.all_styles_mut(|style| super::palette::apply(style, s.accent, s.paper));
    }

    fn launch(&mut self, ctx: &egui::Context, path: Option<PathBuf>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let wake = ctx.clone();
        let label = rd_core::tr!("Choose chat background", "选择对话背景图");
        let run = std::thread::Builder::new()
            .name("chat-wallpaper".into())
            .spawn(move || {
                let selected = path.or_else(|| {
                    rfd::FileDialog::new()
                        .set_title(label)
                        .add_filter("PNG / JPEG", &["png", "jpg", "jpeg"])
                        .pick_file()
                });
                let result = selected
                    .map(|p| decode::decode(&p).map(|image| (p, image)))
                    .transpose();
                if tx.send(result).is_ok() {
                    wake.request_repaint();
                }
            });
        match run {
            Ok(_) => self.pending = Some(rx),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn persist(&mut self, store: &rd_store::Store, next: Settings) -> bool {
        match store.put(rd_store::Table::Session, "desktop", KEY, &next) {
            Ok(()) => {
                self.settings = next;
                self.error = None;
                true
            }
            Err(e) => {
                self.error = Some(e.to_string());
                false
            }
        }
    }

    pub(crate) fn tick(&mut self, ctx: &egui::Context, store: &rd_store::Store) {
        let Some(rx) = self.pending.as_ref() else {
            return;
        };
        let result = rx.try_recv();
        if matches!(result, Err(std::sync::mpsc::TryRecvError::Empty)) {
            return;
        }
        self.pending = None;
        match result {
            Ok(Ok(Some((path, image)))) => {
                if self.settings.photo.as_ref() != Some(&path) {
                    let next = Settings {
                        photo: Some(path),
                        ..self.settings.clone()
                    };
                    if !self.persist(store, next) {
                        return;
                    }
                }
                let [w, h] = image.resolution();
                self.current = Some((
                    ctx.load_texture("chat-background", image, egui::TextureOptions::LINEAR),
                    egui::vec2(w as f32, h as f32),
                ));
                self.error = None;
            }
            Ok(Ok(None)) => (),
            _ => {
                self.error = Some(
                    rd_core::tr!(
                    "Cannot load this local image. Choose a PNG or JPEG under 16 MiB and 20 MP.",
                    "图片不可用。请选择不超过 16 MiB、2000 万像素的本机 PNG 或 JPEG 文件。"
                )
                    .to_owned(),
                )
            }
        }
    }

    pub(crate) fn preferences(&mut self, ui: &mut egui::Ui, store: &rd_store::Store) {
        use rd_core::tr;
        ui.separator();
        ui.add_space(8.);
        let mut accent = self.settings.accent;
        let mut paper = self.settings.paper;
        let mut opacity = self.settings.opacity;
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Accent", "强调色"));
            for value in Accent::ALL {
                let dot = egui::RichText::new("●")
                    .color(value.color(ui.visuals().dark_mode))
                    .size(23.);
                if ui
                    .add(
                        egui::Button::selectable(accent == value, dot)
                            .min_size(egui::vec2(35., 32.)),
                    )
                    .accessible_name(value.label())
                    .on_hover_text(value.label())
                    .clicked()
                {
                    accent = value;
                }
            }
        });
        ui.add_space(6.);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Workspace", "工作区色调"));
            for value in Paper::ALL {
                ui.selectable_value(&mut paper, value, value.label());
            }
        });
        ui.add_space(6.);
        ui.separator();
        ui.add_space(8.);
        ui.strong(tr!("Chat background", "对话背景"));
        if let Some((_, size)) = &self.current {
            let width = ui.available_width().min(360.);
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(width, (width * 0.25).min(size.y)),
                egui::Sense::hover(),
            );
            ui.painter().rect_filled(rect, 6., ui.visuals().panel_fill);
            self.paint(ui, rect);
            ui.add(
                egui::Slider::new(&mut opacity, 4..=24)
                    .suffix("%")
                    .text(tr!("Opacity", "不透明度")),
            );
        }
        let mut remove = false;
        ui.horizontal_wrapped(|ui| {
            if self.pending.is_some() {
                ui.spinner();
            } else {
                if ui.button(tr!("Choose image…", "选择图片…")).clicked() {
                    self.launch(ui.ctx(), None);
                }
                if self.settings.photo.is_some() {
                    remove = ui.button(tr!("Remove background", "移除背景")).clicked();
                }
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let style_changed = (accent, paper) != (self.settings.accent, self.settings.paper);
        if style_changed || opacity != self.settings.opacity || remove {
            let photo = if remove {
                None
            } else {
                self.settings.photo.clone()
            };
            let next = Settings {
                accent,
                paper,
                photo,
                opacity,
                // Preserve the not-yet-migrated legacy opt-in verbatim.
                reduced_motion: self.settings.reduced_motion,
            };
            if self.persist(store, next) {
                if remove {
                    self.current = None;
                }
                if style_changed {
                    self.apply(ui.ctx());
                }
                ui.ctx().request_repaint();
            }
        }
    }

    pub(crate) fn paint(&self, ui: &egui::Ui, rect: egui::Rect) {
        let Some((texture, size)) = &self.current else {
            return;
        };
        if !rect.is_positive() {
            return;
        }
        let tint = egui::Color32::from_white_alpha(opacity_alpha(self.settings.opacity));
        ui.painter()
            .image(texture.id(), rect, cover_uv(*size, rect), tint);
    }
}

fn cover_uv(source: egui::Vec2, dest: egui::Rect) -> egui::Rect {
    if source.x <= 0.0
        || source.y <= 0.0
        || dest.width() <= 0.0
        || dest.height() <= 0.0
        || !source.x.is_finite()
        || !source.y.is_finite()
        || !dest.width().is_finite()
        || !dest.height().is_finite()
    {
        return egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0));
    }
    let source_aspect = source.x / source.y;
    let dest_aspect = dest.width() / dest.height();
    let visible_width = (dest_aspect / source_aspect).clamp(0.0, 1.0);
    let visible_height = (source_aspect / dest_aspect).clamp(0.0, 1.0);
    egui::Rect::from_min_max(
        egui::Pos2::new((1.0 - visible_width) * 0.5, (1.0 - visible_height) * 0.5),
        egui::Pos2::new((1.0 + visible_width) * 0.5, (1.0 + visible_height) * 0.5),
    )
}

fn opacity_alpha(opacity: u8) -> u8 {
    ((u16::from(opacity.min(100)) * 255 + 50) / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_crops_wide_and_tall() {
        let wide = cover_uv(
            egui::vec2(400.0, 100.0),
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
        );
        let tall = cover_uv(
            egui::vec2(100.0, 400.0),
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
        );
        assert_eq!(
            wide,
            egui::Rect::from_min_max(egui::Pos2::new(0.375, 0.0), egui::Pos2::new(0.625, 1.0))
        );
        assert_eq!(
            tall,
            egui::Rect::from_min_max(egui::Pos2::new(0.0, 0.375), egui::Pos2::new(1.0, 0.625))
        );
    }
    #[test]
    fn cover_handles_zero_sizes() {
        let full = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0));
        assert_eq!(
            cover_uv(
                egui::vec2(0.0, 0.0),
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0))
            ),
            full
        );
        assert_eq!(
            cover_uv(
                egui::vec2(100.0, 100.0),
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(0.0, 0.0))
            ),
            full
        );
    }
    #[test]
    fn opacity_alpha_clamps_oversized_values() {
        assert_eq!(opacity_alpha(0), 0);
        assert_eq!(opacity_alpha(24), 61);
        assert_eq!(opacity_alpha(100), 255);
        assert_eq!(opacity_alpha(255), 255);
    }

    #[test]
    fn legacy_opt_in_reads_the_old_record_and_defaults_off() {
        let dir = tempfile::Builder::new().prefix("rd-motion-legacy-").tempdir().unwrap();
        let store = rd_store::Store::open(dir.path()).unwrap();
        assert!(!legacy_reduced_motion(&store));
        store
            .put(
                rd_store::Table::Session,
                "desktop",
                KEY,
                &Settings { reduced_motion: true, ..Default::default() },
            )
            .unwrap();
        assert!(legacy_reduced_motion(&store));
    }

    #[test]
    fn palette_reapply_never_undoes_reduced_motion_or_kinetic_scroll() {
        let dir = tempfile::Builder::new().prefix("rd-motion-palette-").tempdir().unwrap();
        let store = rd_store::Store::open(dir.path()).unwrap();
        store
            .put(
                rd_store::Table::Session,
                "desktop",
                KEY,
                &Settings { accent: Accent::Rose, ..Default::default() },
            )
            .unwrap();
        let ctx = egui::Context::default();
        // Startup order: the saved appearance preference configures motion, then
        // the backdrop palette applies. The legacy record says motion is on.
        super::super::motion::configure(&ctx, true);
        let mut view = Backdrop::load(&store, &ctx);
        let reduced = |ctx: &egui::Context| {
            let style = ctx.global_style();
            assert_eq!(style.animation_time, 0.);
            assert_eq!(style.scroll_animation.duration.max, 0.);
            assert_eq!(style.spacing.scroll.kinetic.decay_time, 0.);
            assert!(!style.spacing.scroll.kinetic.rubber_band);
        };
        reduced(&ctx);
        // Changing accent/paper reapplies the palette; it must not resurrect motion.
        view.settings.accent = Accent::Teal;
        view.settings.paper = Paper::Mist;
        view.apply(&ctx);
        reduced(&ctx);
        ctx.set_theme(egui::Theme::Light);
        reduced(&ctx);
    }

    #[test]
    fn appearance_preferences_show_no_second_motion_checkbox() {
        let dir = tempfile::Builder::new().prefix("rd-motion-controls-").tempdir().unwrap();
        let store = rd_store::Store::open(dir.path()).unwrap();
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut view = Backdrop::load(&store, &ctx);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700., 900.))),
                ..Default::default()
            },
            |ui| view.preferences(ui, &store),
        );
        let mut texts = String::new();
        for clipped in &out.shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                texts.push_str(text.galley.text());
            }
        }
        out.drop_without_applying_deltas();
        assert!(texts.contains(rd_core::tr!("Accent", "强调色")), "{texts}");
        assert!(
            !texts.contains(rd_core::tr!("Reduce motion", "减少动画")),
            "duplicate motion checkbox regressed: {texts}"
        );
    }
}
