//! Shared isolated harness for real Workbench UI proof tests.
//!
//! Test-only: scenes drive the production `eframe::App` implementation with
//! synthetic egui events in a private process. The app-data profile lives in
//! an owned temporary directory; the public fixture is only ever read through
//! the explicit `RD_PUBLIC_REVIEW` vault. Screenshots go to the explicit
//! authorized `RD_UI_PROOF` directory and nowhere else.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod evidence;
mod managed;
mod painter;
mod palette_evidence;
mod research_flow;

/// One visible piece of painted text from the most recent frame.
struct LabelEntry {
    text: String,
    /// Text bounds already intersected with the clip rect and the screen.
    rect: egui::Rect,
    /// Whether the unclipped text bounds lie wholly inside clip and screen.
    fully_visible: bool,
    galley: std::sync::Arc<egui::Galley>,
    pos: egui::Pos2,
    angle: f32,
}

/// Drives one real [`crate::app::Workbench`] through synthetic egui frames.
pub(super) struct Harness {
    pub(super) app: crate::app::Workbench,
    pub(super) ctx: egui::Context,
    painter: painter::Painter,
    /// Owns the isolated app-data profile (and the managed data folder that
    /// is its sibling); dropped and deleted with the harness.
    pub(super) _tmp: tempfile::TempDir,
    width: u32,
    height: u32,
    dark: bool,
    time: f64,
    framed: bool,
    entries: Vec<LabelEntry>,
}

impl Harness {
    /// Create a real Workbench on a fresh temporary profile.
    ///
    /// `public` binds the explicit `RD_PUBLIC_REVIEW` vault instead of the
    /// newly managed base. English presentation is activated explicitly, so
    /// a process-global language left by another test cannot leak in.
    pub(super) fn new(public: bool, width: u32, height: u32, dark: bool) -> anyhow::Result<Self> {
        anyhow::ensure!(
            width > 0 && height > 0,
            "proof window size must be positive"
        );
        rd_core::Language::English.activate();
        let public_root = if public {
            let raw = std::env::var("RD_PUBLIC_REVIEW")
                .map_err(|_| anyhow::anyhow!("RD_PUBLIC_REVIEW is not set"))?;
            let path = PathBuf::from(raw);
            anyhow::ensure!(
                path.is_absolute() && path.is_dir(),
                "RD_PUBLIC_REVIEW does not name an existing directory"
            );
            Some(path)
        } else {
            None
        };
        let tmp = tempfile::Builder::new().prefix("rd74-proof-").tempdir()?;
        // `profile-data` (the managed data folder) lands beside `profile`,
        // i.e. inside this one temporary root, so cleanup removes both.
        let profile = tmp.path().join("profile");
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| anyhow::anyhow!("proof harness requires a tokio runtime"))?;
        let store = rd_store::Store::open(&profile)?;
        let mut desk = crate::desk::Desk::new(store, runtime)?;
        if let Some(root) = &public_root {
            desk.bind_vault(root)?;
        } else {
            desk.open_fresh_managed_base()?;
        }
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let appearance = super::SavedAppearance {
            language: rd_core::Language::English,
            theme: if dark {
                super::ThemeChoice::Dark
            } else {
                super::ThemeChoice::Light
            },
            ..super::SavedAppearance::default()
        };
        let app = crate::app::Workbench::new(&cc, desk, Ok(appearance));
        ctx.set_theme(if dark {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        let mut harness = Self {
            app,
            ctx,
            painter: painter::Painter::default(),
            _tmp: tmp,
            width,
            height,
            dark,
            time: 0.0,
            framed: false,
            entries: Vec::new(),
        };
        harness.settle();
        Ok(harness)
    }

    /// Resize the synthetic window and repaint at the new size.
    pub(super) fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.width = width;
        self.height = height;
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    /// Drive several event-free frames so queued intents drain and layout
    /// settles. Async results are awaited with [`wait`](Self::wait), not here.
    pub(super) fn settle(&mut self) {
        for _ in 0..6 {
            self.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Drive a bounded run of event-free frames before a screenshot.
    ///
    /// Each frame advances egui time by exactly 1/60s, so 18 frames add
    /// 0.30s of bounded clock — enough for the production 0.15s fade and
    /// entrance transitions (and the saved frame of a just-opened dialog)
    /// to reach full opacity. Purely synthetic frames: no display involved.
    fn stabilize(&mut self) {
        if !self.framed {
            self.frame(Vec::new());
        }
        for _ in 0..18 {
            self.frame(Vec::new());
        }
    }

    /// Wait until `label` stays visible for two consecutive frames.
    ///
    /// Notifications and routed intents can interleave for a single frame;
    /// requiring the result text in two frames in a row keeps callers from
    /// acting on that transient paint. The deadline is bounded and the
    /// failure lists only a bounded, path-redacted set of visible labels.
    pub(super) fn wait(&mut self, label: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut stable = 0;
        loop {
            self.frame(Vec::new());
            if self.seen(label) {
                stable += 1;
                if stable >= 2 {
                    return Ok(());
                }
            } else {
                stable = 0;
            }
            if Instant::now() >= deadline {
                anyhow::bail!(
                    "timed out waiting for {label:?}; visible labels: {}",
                    self.bounded_labels()
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether the current frame paints `needle` as a substring of any
    /// visible text (case-sensitive).
    pub(super) fn seen(&self, needle: &str) -> bool {
        self.entries.iter().any(|entry| entry.text.contains(needle))
    }

    /// Whether some visible text run is exactly `label`, tolerating a
    /// leading icon glyph — for action labels, where `seen` (substring)
    /// also matches descriptive prose mentioning the same words.
    pub(super) fn seen_exact(&self, label: &str) -> bool {
        let plain = plain_label(label);
        self.entries
            .iter()
            .any(|entry| plain_label(&entry.text) == plain)
    }

    /// Whether `needle` is painted and its full text bounds lie inside
    /// both the clip rect and the screen (not cut by a scroll area).
    pub(super) fn seen_fully(&self, needle: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.fully_visible && entry.text.contains(needle))
    }

    /// Every visible painted text run of the current frame, in paint order.
    pub(super) fn labels(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| entry.text.clone())
            .collect()
    }

    /// Click the control painted with `label`: pointer move, press and
    /// release in successive frames, then settle. Exact matches win, then
    /// icon-prefix-stripped matches (last painted, i.e. topmost, first),
    /// then a substring match only when it is unambiguous.
    pub(super) fn click(&mut self, label: &str) -> anyhow::Result<()> {
        if !self.framed {
            self.frame(Vec::new());
        }
        let point = self.find_point(label)?;
        self.click_at(point);
        Ok(())
    }

    /// Click like [`click`](Self::click) but only on an exact (or
    /// icon-prefix-stripped) label match — never on prose that merely
    /// contains `label`. Fails listing the visible labels otherwise.
    pub(super) fn click_exact(&mut self, label: &str) -> anyhow::Result<()> {
        if !self.framed {
            self.frame(Vec::new());
        }
        let plain = plain_label(label);
        let index = self
            .entries
            .iter()
            .rposition(|entry| entry.text == label)
            .or_else(|| {
                self.entries
                    .iter()
                    .rposition(|entry| plain_label(&entry.text) == plain)
            });
        let Some(index) = index else {
            anyhow::bail!(
                "exact label {label:?} not visible; visible labels: {}",
                self.bounded_labels()
            );
        };
        let point = hit_point(&self.entries[index], label);
        self.click_at(point);
        Ok(())
    }

    /// Replace the focused text entry's contents: select all with Ctrl+A,
    /// then emit a replacement text event. `command` mirrors `ctrl` (as a
    /// real Windows integration reports it) because egui's select-all
    /// matches on `command`, not on `ctrl` alone.
    pub(super) fn input(&mut self, text: &str) {
        let select_all = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        self.frame(vec![
            egui::Event::ModifiersChanged(select_all),
            key_event(egui::Key::A, true, select_all),
        ]);
        self.frame(vec![
            key_event(egui::Key::A, false, select_all),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ]);
        self.frame(vec![egui::Event::Text(text.to_owned())]);
        self.settle();
    }

    /// Write the real current frame as a PNG under `RD_UI_PROOF` (an existing
    /// directory under the system temp folder). `name` is a bare file label;
    /// `.png` is appended when missing.
    pub(super) fn save(&mut self, name: &str) -> anyhow::Result<()> {
        let dir = proof_output_dir()?;
        let path = dir.join(image_file_name(name)?);
        self.stabilize();
        self.painter
            .save(&self.ctx, self.width, self.height, &path)?;
        Ok(())
    }

    /// Click already-known widget geometry: move, press and release in
    /// successive frames, then settle.
    pub(super) fn click_at(&mut self, point: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(point)]);
        self.frame(vec![egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        self.frame(vec![egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        self.settle();
    }

    fn screen_rect(&self) -> egui::Rect {
        egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(self.width as f32, self.height as f32),
        )
    }

    /// Run one real frame: production `logic` then `ui` over the retained
    /// context, collect visible text, then hand the output to the painter.
    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 1.0 / 60.0;
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(self.screen_rect());
        input.time = Some(self.time);
        input.predicted_dt = 1.0 / 60.0;
        input.focused = true;
        input.system_theme = Some(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        if let Some(viewport) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            viewport.native_pixels_per_point = Some(1.0);
        }
        input.events = events;
        let ctx = self.ctx.clone();
        let output = ctx.run_ui(input, |ui| {
            let ui_ctx = ui.ctx().clone();
            let mut frame = eframe::Frame::_new_kittest();
            eframe::App::logic(&mut self.app, &ui_ctx, &mut frame);
            eframe::App::ui(&mut self.app, ui, &mut frame);
        });
        self.entries = collect_labels(&output.shapes, self.screen_rect());
        self.framed = true;
        self.painter.frame(&self.ctx, output);
    }

    fn find_point(&self, label: &str) -> anyhow::Result<egui::Pos2> {
        if let Some(index) = self.entries.iter().rposition(|e| e.text == label) {
            return Ok(hit_point(&self.entries[index], label));
        }
        let plain = plain_label(label);
        if let Some(index) = self
            .entries
            .iter()
            .rposition(|e| plain_label(&e.text) == plain)
        {
            return Ok(hit_point(&self.entries[index], label));
        }
        let candidates: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.text.contains(label) || plain_label(&e.text).contains(plain))
            .map(|(index, _)| index)
            .collect();
        match candidates.as_slice() {
            [index] => Ok(hit_point(&self.entries[*index], label)),
            [] => anyhow::bail!(
                "control {label:?} not visible; visible labels: {}",
                self.bounded_labels()
            ),
            many => {
                let matches: Vec<String> = many
                    .iter()
                    .map(|&index| sanitize_label(&self.entries[index].text))
                    .collect();
                anyhow::bail!(
                    "label {label:?} is ambiguous; matches: {}",
                    matches.join(" | ")
                )
            }
        }
    }

    /// Bounded, de-duplicated diagnostic list with any absolute path cut.
    fn bounded_labels(&self) -> String {
        let mut seen: Vec<String> = Vec::new();
        let mut parts: Vec<String> = Vec::new();
        for entry in &self.entries {
            let label = sanitize_label(&entry.text);
            if label.is_empty() || seen.contains(&label) {
                continue;
            }
            seen.push(label.clone());
            parts.push(label);
            if parts.len() >= 20 {
                break;
            }
        }
        let joined = parts.join(" | ");
        joined.chars().take(800).collect()
    }
}

fn key_event(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

/// Strip a leading icon glyph (and following space) from a painted label.
fn plain_label(text: &str) -> &str {
    let mut rest = text.trim_start();
    while let Some(ch) = rest.chars().next() {
        if ch.is_alphanumeric() {
            break;
        }
        rest = &rest[ch.len_utf8()..];
    }
    rest.trim_start()
}

/// Collapse whitespace, truncate, and cut any Windows path so diagnostics
/// never carry a private profile or fixture location.
fn sanitize_label(text: &str) -> String {
    let mut flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(at) = flat.find(":\\").or_else(|| flat.find(":/")) {
        let cut = flat[..at].rfind(' ').map_or(0, |i| i + 1);
        flat.truncate(cut);
        flat.push_str("<path>");
    }
    flat.chars().take(80).collect()
}

/// Center of the painted row carrying the label, or of the whole visible
/// text bounds when no single row matches.
fn hit_point(entry: &LabelEntry, label: &str) -> egui::Pos2 {
    if entry.angle == 0.0 {
        let plain = plain_label(label);
        for row in &entry.galley.rows {
            let row_text = row.text();
            if row_text.contains(label) || plain_label(&row_text).contains(plain) {
                let rect = row
                    .rect()
                    .translate(entry.pos.to_vec2())
                    .intersect(entry.rect);
                if rect.width() > 0.0 && rect.height() > 0.0 {
                    return rect.center();
                }
            }
        }
    }
    entry.rect.center()
}

fn collect_labels(shapes: &[egui::epaint::ClippedShape], screen: egui::Rect) -> Vec<LabelEntry> {
    let mut entries = Vec::new();
    for clipped in shapes {
        collect_shape(&clipped.shape, clipped.clip_rect, screen, &mut entries);
    }
    entries
}

fn collect_shape(
    shape: &egui::Shape,
    clip: egui::Rect,
    screen: egui::Rect,
    entries: &mut Vec<LabelEntry>,
) {
    match shape {
        egui::Shape::Vec(items) => {
            for item in items {
                collect_shape(item, clip, screen, entries);
            }
        }
        egui::Shape::Text(text) => {
            let full = text.visual_bounding_rect();
            let visible = full.intersect(clip).intersect(screen);
            let fully_visible = full.min.x >= clip.min.x
                && full.min.y >= clip.min.y
                && full.max.x <= clip.max.x
                && full.max.y <= clip.max.y
                && full.min.x >= screen.min.x
                && full.min.y >= screen.min.y
                && full.max.x <= screen.max.x
                && full.max.y <= screen.max.y;
            if visible.width() > 0.0
                && visible.height() > 0.0
                && !text.galley.text().trim().is_empty()
            {
                entries.push(LabelEntry {
                    text: text.galley.text().to_owned(),
                    rect: visible,
                    fully_visible,
                    galley: text.galley.clone(),
                    pos: text.pos,
                    angle: text.angle,
                });
            }
        }
        _ => {}
    }
}

/// The authorized screenshot directory: `RD_UI_PROOF` must name an existing
/// directory under the system temp folder. Paths are never echoed back.
fn proof_output_dir() -> anyhow::Result<PathBuf> {
    let raw =
        std::env::var("RD_UI_PROOF").map_err(|_| anyhow::anyhow!("RD_UI_PROOF is not set"))?;
    let path = PathBuf::from(raw);
    anyhow::ensure!(path.is_absolute(), "RD_UI_PROOF must be an absolute path");
    let canonical = path
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("RD_UI_PROOF does not name an existing directory"))?;
    anyhow::ensure!(canonical.is_dir(), "RD_UI_PROOF does not name a directory");
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    anyhow::ensure!(
        canonical.starts_with(&temp),
        "RD_UI_PROOF must be under the system temp directory"
    );
    Ok(canonical)
}

fn image_file_name(name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    anyhow::ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.contains(['/', '\\', '<', '>', ':', '"', '|', '?', '*'])
            && !name.chars().any(|ch| ch.is_control()),
        "screenshot name must be a bare file label"
    );
    let stem = match name
        .strip_suffix(".png")
        .or_else(|| name.strip_suffix(".PNG"))
    {
        Some(stem) => stem,
        None => name,
    };
    anyhow::ensure!(
        Path::new(stem).file_name().is_some_and(|f| f == stem),
        "screenshot name must be a bare file label"
    );
    Ok(format!("{stem}.png"))
}
