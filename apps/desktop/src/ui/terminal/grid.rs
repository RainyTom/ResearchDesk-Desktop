//! VT output stays in a bounded, non-serialized screen. OSC titles are plain, untrusted text.
use super::input::unsafe_char;
use crate::ui::shell;
use egui::{vec2, Color32, Context, EventFilter, FontId, Id, PointerButton, Rect, Sense, StrokeKind, Ui, Vec2};
use rd_core::tr;
use vt100::{Color, Parser, Screen};

const BACKGROUND: Color32 = Color32::from_rgb(22, 26, 34);
const FOREGROUND: Color32 = Color32::from_rgb(221, 228, 238);
const CARET: Color32 = Color32::from_rgb(126, 197, 255);
const PADDING: Vec2 = vec2(9., 5.);

#[derive(Default)]
pub(super) struct Title(pub String);

impl vt100::Callbacks for Title {
    fn set_window_title(&mut self, _: &mut Screen, bytes: &[u8]) {
        self.0 = String::from_utf8_lossy(bytes)
            .chars()
            .filter(|&c| !unsafe_char(c))
            .take(120)
            .collect();
    }
}

pub(super) struct Grid {
    pub id: Id,
    armed: bool,
    pub parser: Parser<Title>,
    pub preedit: String,
    pub review: Option<String>,
    pub warning: Option<&'static str>,
    pub zoom: i8,
    wheel: f32,
    selection: Option<Box<Selection>>,
}

type Cell = (u16, u16);

// Freeze just the viewport while selecting. The live parser keeps draining output;
// cloning its entire scrollback for each drag would also copy thousands of old rows.
struct Selection {
    view: Parser,
    anchor: Cell,
    first: Cell,
    last: Cell,
}

impl Selection {
    fn update(&mut self, cursor: Cell) {
        let screen = self.view.screen();
        self.first = self.anchor.min(cursor);
        self.last = self.anchor.max(cursor);
        if screen.cell(self.first.0, self.first.1).is_some_and(|c| c.is_wide_continuation()) {
            self.first.1 = self.first.1.saturating_sub(1);
        }
        if screen.cell(self.last.0, self.last.1).is_some_and(|c| c.is_wide()) {
            self.last.1 += 1;
        }
    }
}

struct Metrics {
    font: FontId,
    cell: Vec2,
}

impl Metrics {
    fn new(ui: &Ui, zoom: i8) -> Self {
        let mut font = egui::TextStyle::Monospace.resolve(ui.style());
        font.size = (font.size + f32::from(zoom)).clamp(10., 36.);
        let cell = ui.fonts_mut(|f| {
            vec2(
                f.glyph_width(&font, 'M').ceil(),
                f.row_height(&font).ceil() + 2.,
            )
        });
        Self { font, cell }
    }

    fn size(&self, available: Vec2) -> (u16, u16) {
        let inner = available - PADDING * 2.;
        (
            ((inner.y / self.cell.y) as u16).clamp(2, 300),
            ((inner.x / self.cell.x) as u16).clamp(4, 640),
        )
    }
}

impl Grid {
    pub fn new((rows, cols): (u16, u16)) -> Self {
        Self {
            id: Id::unique(("terminal-grid", rd_core::TaskId::new())),
            armed: false,
            parser: Parser::new_with_callbacks(rows, cols, 2000, Title::default()),
            preedit: String::new(),
            review: None,
            warning: None,
            zoom: 0,
            wheel: 0.,
            selection: None,
        }
    }

    pub fn initial_size(ui: &Ui) -> (u16, u16) {
        Metrics::new(ui, 0).size(ui.available_size())
    }

    pub fn focus(&mut self, ctx: &Context) {
        self.armed = true;
        ctx.memory_mut(|m| m.request_focus(self.id));
    }

    pub fn focused(&self, ctx: &Context) -> bool {
        self.armed && ctx.input(|i| i.focused) && ctx.memory(|m| m.has_focus(self.id))
    }

    pub fn blur(&mut self, ctx: &Context) {
        self.armed = false;
        self.preedit.clear();
        ctx.memory_mut(|m| m.surrender_focus(self.id));
    }

    pub fn selected(&self) -> bool { self.selection.is_some() }

    pub fn clear_selection(&mut self) { self.selection = None; }

    pub fn select(&mut self, anchor: Cell, cursor: Cell) {
        if let Some(selection) = self.selection.as_mut() {
            selection.anchor = anchor;
            selection.update(cursor);
            return;
        }
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let mut view = Parser::new(rows, cols, 0);
        view.process(&screen.contents_formatted());
        let mut selection = Selection { view, anchor, first: anchor, last: anchor };
        selection.update(cursor);
        self.selection = Some(Box::new(selection));
    }

    pub fn copy_text(&self) -> String {
        if let Some(s) = &self.selection {
            s.view.screen().contents_between(s.first.0, s.first.1, s.last.0, s.last.1 + 1)
        } else {
            self.parser.screen().contents()
        }
    }

    pub fn latest(&mut self) {
        self.clear_selection();
        self.parser.screen_mut().set_scrollback(0);
        self.wheel = 0.;
    }

    pub fn clear_screen(&mut self) {
        self.latest();
        // Erase the display locally, without injecting bytes into a partial PTY escape
        // sequence or resetting the application's cursor, input modes or scrollback.
        let mut erase = Parser::new(1, 1, 0);
        std::mem::swap(self.parser.screen_mut(), erase.screen_mut());
        erase.process(b"\x1b[2J");
        std::mem::swap(self.parser.screen_mut(), erase.screen_mut());
    }

    pub fn zoom_by(&mut self, delta: i8) {
        self.zoom = (self.zoom + delta).clamp(-6, 16);
    }

    pub fn scroll(&mut self, delta: isize) {
        self.clear_selection();
        let screen = self.parser.screen_mut();
        screen.set_scrollback(screen.scrollback().saturating_add_signed(delta));
    }

    pub fn show(&mut self, ui: &mut Ui, live: bool) -> Vec<u8> {
        let (.., rect) = ui.allocate_space(ui.available_size());
        let response = ui
            .interact(
                rect,
                self.id,
                Sense::click_and_drag(),
            )
            .accessible_name(tr!("Terminal screen", "终端屏幕"));
        let metrics = Metrics::new(ui, self.zoom);
        let interactive = self.review.is_none() && ui.is_rect_visible(rect) && shell::shortcuts_allowed(ui);
        let active = live && interactive;
        let area = rect.shrink2(PADDING);
        if live && ui.is_rect_visible(rect) {
            let (rows, cols) = metrics.size(rect.size());
            if self.parser.screen().size() != (rows, cols) {
                self.parser.screen_mut().set_size(rows, cols);
            }
        }
        if interactive && response.hovered() {
            self.wheel += ui.input(|i| i.smooth_scroll_delta().y) / metrics.cell.y;
            let rows = self.wheel.trunc() as isize;
            self.wheel -= rows as f32;
            if rows != 0 {
                self.scroll(rows);
            }
            ui.set_cursor_icon(egui::CursorIcon::Text);
        }
        if interactive {
            let button = PointerButton::Primary;
            let hit = |pos: egui::Pos2, (rows, cols): Cell| {
                let offset = pos - area.min;
                (((offset.y / metrics.cell.y) as u16).min(rows - 1),
                 ((offset.x / metrics.cell.x) as u16).min(cols - 1))
            };
            if response.drag_started_by(button)
                && let Some(pos) = ui.input(|i| i.pointer.press_origin())
            {
                let view = self.selection.as_ref().map_or_else(|| self.parser.screen(), |s| s.view.screen());
                let anchor = hit(pos, view.size());
                self.select(anchor, anchor);
                self.focus(ui.ctx());
            } else if response.clicked_by(button) {
                self.clear_selection();
                if active { self.focus(ui.ctx()); }
            }
            if (response.dragged_by(button) || response.drag_stopped_by(button))
                && let Some(selection) = self.selection.as_mut()
                && let Some(pos) = response.interact_pointer_pos()
            {
                selection.update(hit(pos, selection.view.screen().size()));
            }
        }
        // Keyboard traversal can land on a screen, but only an explicit focus action arms stdin.
        let focused = active && self.focused(ui.ctx()) && !response.clicked_elsewhere();
        let mut bytes = Vec::new();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    self.id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            if ui.memory(|m| m.had_focus_last_frame(self.id)) && !response.clicked_by(PointerButton::Primary) {
                bytes = self.read_keys(ui);
            }
        } else if interactive && self.selected() && response.has_focus() && !response.clicked_elsewhere() {
            // Completed sessions remain selectable, but never feed keys or paste to the PTY.
            let copy = ui.input_mut(|i| {
                let n = i.events.len();
                i.events.retain(|e| !matches!(e, egui::Event::Copy));
                n != i.events.len()
            });
            if copy { ui.ctx().copy_text(self.copy_text()); }
        } else {
            self.blur(ui.ctx());
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 5, BACKGROUND);
        if focused {
            painter.rect_stroke(rect, 5, (1., CARET), StrokeKind::Inside);
        }
        let selection = self.selection.as_deref();
        let view = selection.map_or_else(|| self.parser.screen(), |s| s.view.screen());
        let cursor = draw(&painter, area, view, &metrics, selection);
        if live && selection.is_none() && view.scrollback() == 0 && !view.hide_cursor() {
            if focused {
                painter.vline(cursor.left(), cursor.y_range(), (2., CARET));
            } else {
                painter.rect_stroke(cursor, 1, (1., FOREGROUND), StrokeKind::Inside);
            }
        }
        if focused && ui.memory(|m| m.owns_ime_events(self.id)) {
            let global = ui
                .ctx()
                .layer_transform_to_global(ui.layer_id())
                .unwrap_or_default();
            ui.output_mut(|out| {
                out.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect: global * area,
                    cursor_rect: global * cursor,
                    should_interrupt_composition: false,
                })
            });
            if !self.preedit.is_empty() {
                let galley = painter.layout_no_wrap(self.preedit.clone(), metrics.font, BACKGROUND);
                let mut pos = cursor.min;
                pos.x = pos.x.min(area.right() - galley.size().x).max(area.left());
                painter.rect_filled(Rect::from_min_size(pos, galley.size()), 1, CARET);
                painter.galley(pos, galley, BACKGROUND);
            }
        }
        bytes
    }
}

fn draw(painter: &egui::Painter, area: Rect, screen: &Screen, metrics: &Metrics, selection: Option<&Selection>) -> Rect {
    let (rows, cols) = screen.size();
    let cell = metrics.cell;
    let origin = |r: u16, c: u16| area.min + vec2(f32::from(c) * cell.x, f32::from(r) * cell.y);
    // Each cluster has its own cell origin, even when fallback CJK fonts are not monospaced.
    let mut ascii: [Option<std::sync::Arc<egui::Galley>>; 128] = std::array::from_fn(|_| None);
    for row in 0..rows {
        if origin(row, 0).y >= area.bottom() {
            break;
        }
        for col in 0..cols {
            let Some(ch) = screen.cell(row, col) else {
                continue;
            };
            if ch.is_wide_continuation() {
                continue;
            }
            let mut fg = color(ch.fgcolor(), FOREGROUND);
            let mut bg = color(ch.bgcolor(), BACKGROUND);
            if ch.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if ch.dim() {
                fg = fg.gamma_multiply(0.65);
            }
            if selection.is_some_and(|s| s.first <= (row, col) && (row, col) <= s.last) {
                bg = Color32::from_rgb(42, 84, 140);
                fg = Color32::WHITE;
            }
            let width = if ch.is_wide() { cell.x * 2. } else { cell.x };
            let rect = Rect::from_min_size(origin(row, col), vec2(width, cell.y));
            if bg != BACKGROUND {
                painter.rect_filled(rect, 0, bg);
            }
            if ch.underline() {
                painter.hline(rect.x_range(), rect.bottom() - 1., (1., fg));
            }
            let text = ch.contents();
            if text.is_empty() || text == " " {
                continue;
            }
            let layout =
                || painter.layout_no_wrap(text.into(), metrics.font.clone(), Color32::PLACEHOLDER);
            let galley = if text.len() == 1 {
                ascii[text.as_bytes()[0] as usize]
                    .get_or_insert_with(layout)
                    .clone()
            } else {
                layout()
            };
            let pos = rect.center() - galley.size() * 0.5;
            if ch.bold() {
                painter.galley(pos + vec2(0.6, 0.), galley.clone(), fg);
            }
            painter.galley(pos, galley, fg);
        }
    }
    let (row, col) = screen.cursor_position();
    Rect::from_min_size(origin(row.min(rows - 1), col.min(cols - 1)), cell)
}

fn color(value: Color, default: Color32) -> Color32 {
    const ANSI: [[u8; 3]; 16] = [
        [25, 29, 39],
        [236, 108, 119],
        [128, 202, 144],
        [226, 193, 114],
        [103, 154, 245],
        [193, 137, 229],
        [99, 199, 205],
        [207, 214, 226],
        [119, 132, 155],
        [255, 143, 146],
        [161, 235, 168],
        [255, 218, 141],
        [142, 190, 255],
        [216, 174, 253],
        [139, 231, 227],
        [255, 255, 255],
    ];
    match value {
        Color::Default => default,
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Idx(i @ 0..=15) => {
            let [r, g, b] = ANSI[usize::from(i)];
            Color32::from_rgb(r, g, b)
        }
        Color::Idx(i @ 16..=231) => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            let n = i - 16;
            Color32::from_rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        Color::Idx(i) => Color32::from_gray(8 + (i - 232) * 10),
    }
}
