//! Source and manuscript editing. Saving and draft persistence belong to the owner.

use std::ops::Range;

use egui::{
    pos2,
    text::{CCursor, CCursorRange},
    Align, Align2, Button, FontId, Frame, Id, Key, Margin, Modifiers, RichText, ScrollArea,
    TextBuffer, TextEdit, TextStyle, Ui, ViewportCommand,
};
use egui_extras::syntax_highlighting::{highlight, CodeTheme};
use rd_core::{tr, Document, DocumentId, FileRef};

/// Explain an unsupported source without decoding invalid bytes with replacements.
pub fn read_only_reason(bytes: &[u8]) -> Option<&'static str> {
    if bytes.contains(&0) {
        Some(tr!("Read-only: This file contains binary data and cannot be edited as text. Open it in a compatible viewer.", "只读：文件含二进制内容，不能作为文本编辑。请用对应的查看器打开。"))
    } else if std::str::from_utf8(bytes).is_err() {
        Some(tr!("Read-only: This file is not valid UTF-8. Save it as UTF-8 in an external editor first.", "只读：文件不是有效的 UTF-8。请先在外部编辑器中另存为 UTF-8。"))
    } else {
        None
    }
}

/// A tab's last disk snapshot, live LF-normalized text and transient editor state.
/// Keep the same instance while the tab is open, including while it is hidden.
pub struct EditorBuffer {
    pub document: Document,
    pub text: String,
    pub dirty: bool,
    generation: u64,
    id: Id,
    cursor: CCursorRange,
    reveal: bool,
    undo_point: Option<(CCursorRange, String)>,
    read_only: Option<&'static str>,
    search: Search,
    jump: u32,
}

#[derive(Default)]
struct Search {
    visible: bool,
    needle: String,
    replacement: String,
    missing: bool,
}

impl EditorBuffer {
    /// Take ownership of the baseline; each opening gets fresh undo and scroll state.
    pub fn new(document: Document) -> Self {
        let read_only = read_only_reason(document.text.as_bytes());
        Self {
            text: document.text.clone(),
            dirty: Self::is_dirty(&document, &document.text),
            document,
            generation: 0,
            id: Id::unique(("editor", DocumentId::new())),
            cursor: CCursorRange::default(),
            reveal: false,
            undo_point: None,
            read_only,
            search: Search::default(),
            jump: 1,
        }
    }

    /// Local edit counter for debouncing drafts and previews. Use `insert` for
    /// programmatic edits; direct assignment to `text` bypasses this notification.
    pub fn edit_generation(&self) -> u64 {
        self.generation
    }

    fn is_dirty(document: &Document, text: &str) -> bool {
        // A prefilled draft is not a disk snapshot, even after undo to its initial text.
        (document.revision.is_none() && !text.is_empty()) || text != document.text
    }

    fn changed(&mut self) {
        self.dirty = Self::is_dirty(&self.document, &self.text);
        self.generation += 1;
    }

    /// Anchor and moving head, counted in Unicode scalars from zero, not bytes.
    pub fn cursor(&self) -> (usize, usize) {
        (self.cursor.secondary.index.0, self.cursor.primary.index.0)
    }

    /// Restore or set a half-open selection; backwards selections retain direction.
    pub fn select_chars(&mut self, anchor: usize, head: usize) {
        let len = self.text.chars().count();
        self.set_range(CCursor::new(anchor.min(len)), CCursor::new(head.min(len)));
    }

    fn set_range(&mut self, anchor: CCursor, head: CCursor) {
        self.cursor = CCursorRange::two(anchor, head);
        self.reveal = true;
    }

    /// Sorted UTF-8 byte boundaries for code patches and evidence extraction.
    pub fn selection_bytes(&self) -> Range<usize> {
        let range = self.cursor.as_sorted_char_range();
        let start = self.text.byte_index_from_char_index(range.start).0;
        let end = if range.is_empty() {
            start
        } else {
            self.text.byte_index_from_char_index(range.end).0
        };
        start..end
    }

    /// Return the selected source, including any line separators inside the selection.
    pub fn selection(&self) -> String {
        self.text[self.selection_bytes()].to_owned()
    }

    /// Replace the selection and collapse at the inserted text's end. Never writes disk.
    pub fn insert(&mut self, text: &str) {
        if self.read_only.is_some() || text.contains('\0') {
            return;
        }
        let normalized = text.contains("\r\n").then(|| text.replace("\r\n", "\n"));
        let text = normalized.as_deref().unwrap_or(text);
        let range = self.selection_bytes();
        let next = self.cursor.as_sorted_char_range().start + text.chars().count();
        if &self.text[range.clone()] != text {
            // egui records keyboard edits itself. A citation or patch may arrive
            // with the field unfocused, between two frames of that undo history.
            if self.undo_point.is_none() {
                self.undo_point = Some((self.cursor, self.text.clone()));
            }
            self.text.replace_range(range, text);
            self.changed();
        }
        let next = CCursor::new(next);
        self.set_range(next, next);
    }

    /// Move to the start of a one-based logical line, or EOF past the last line.
    pub fn goto_line(&mut self, line: u32) {
        let start = if line <= 1 {
            0
        } else {
            self.text
                .match_indices('\n')
                .nth((line - 2) as usize)
                .map_or(self.text.len(), |(offset, _)| offset + 1)
        };
        let cursor = CCursor::new(self.text[..start].chars().count());
        self.set_range(cursor, cursor);
    }

    /// Select the next literal match, wrapping once; a miss leaves the cursor alone.
    pub fn find_next(&mut self, needle: &str) -> bool {
        if needle.is_empty() {
            return false;
        }
        let from = self.selection_bytes().end;
        let Some(start) = self.text[from..]
            .find(needle)
            .map(|i| from + i)
            .or_else(|| self.text.find(needle))
        else {
            return false;
        };
        let anchor = CCursor::new(self.text[..start].chars().count());
        self.set_range(anchor, anchor + needle.chars().count());
        true
    }

    /// Advance the baseline from an acknowledged save of this file only.
    /// Edits made after submission remain dirty and are never replaced by the receipt.
    pub fn apply_saved(&mut self, saved: Document) -> bool {
        if self.document.file != saved.file || saved.revision.is_none() {
            return false;
        }
        self.dirty = Self::is_dirty(&saved, &self.text);
        self.document = saved;
        true
    }

    /// Render toolbar, wrapped line numbers, native editing and syntax highlighting.
    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(reason) = self.read_only {
            ui.colored_label(ui.visuals().warn_fg_color, reason);
            return;
        }
        let id = self.id;
        ui.push_id(id, |ui| {
            self.toolbar(ui);
            self.sync_cursor(ui);
            ScrollArea::vertical()
                .id_salt("source-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| self.edit_area(ui));
        });
    }

    fn sync_cursor(&mut self, ui: &Ui) {
        if !self.reveal && self.undo_point.is_none() {
            return;
        }
        let mut state = TextEdit::load_state(ui.ctx(), self.id).unwrap_or_default();
        if let Some(point) = self.undo_point.take() {
            let mut history = state.undoer();
            history.add_undo(&point);
            state.set_undoer(history);
        }
        state.cursor.set_char_range(Some(self.cursor));
        state.store(ui.ctx(), self.id);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let id = self.id;
        let find_id = id.with("find");
        let replace_id = id.with("replace");
        let owns_focus = ui.memory(|m| {
            m.is_above_modal_layer(ui.layer_id())
                && m.focused()
                    .is_some_and(|focused| [id, find_id, replace_id].contains(&focused))
        });
        let mut focus_search = false;
        let mut next = false;
        if owns_focus && ui.is_enabled() && !ui.ctx().any_popup_open() {
            ui.input_mut(|input| {
                focus_search = input.consume_key(Modifiers::COMMAND, Key::F)
                    || input.consume_key(Modifiers::COMMAND, Key::H);
                next = input.consume_key(Modifiers::NONE, Key::F3);
            });
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.search.visible, tr!("Find and replace", "查找与替换"))
                .on_hover_text("Ctrl+F / Ctrl+H")
                .clicked()
            {
                self.search.visible = !self.search.visible;
                focus_search = self.search.visible;
            }
            if ui
                .button(tr!("Undo", "撤销"))
                .on_hover_text("Ctrl+Z")
                .clicked()
            {
                self.undo(ui, false);
            }
            if ui
                .button(tr!("Redo", "重做"))
                .on_hover_text("Ctrl+Y")
                .clicked()
            {
                self.undo(ui, true);
            }
            ui.separator();
            ui.add(
                egui::DragValue::new(&mut self.jump)
                    .range(1..=u32::MAX)
                    .prefix(tr!("Line ", ""))
                    .suffix(tr!("", " 行")),
            )
            .on_hover_text(tr!(
                "Click to enter a line number or drag horizontally",
                "单击输入行号，或左右拖动"
            ));
            if ui.button(tr!("Go to", "转到")).clicked() {
                self.goto_line(self.jump);
                ui.memory_mut(|m| m.request_focus(id));
            }
            if self.dirty {
                ui.label(
                    RichText::new(tr!("Unsaved", "未保存"))
                        .small()
                        .color(ui.visuals().warn_fg_color),
                );
            }
        });
        if focus_search {
            self.search.visible = true;
            if !self.cursor.is_empty() {
                self.search.needle = self.selection();
            }
        }
        if !self.search.visible {
            return;
        }
        let mut search = std::mem::take(&mut self.search);
        ui.horizontal_wrapped(|ui| {
            let find = ui.add(
                TextEdit::singleline(&mut search.needle)
                    .id(find_id)
                    .hint_text(tr!("Find", "查找内容"))
                    .desired_width(145.0),
            );
            if focus_search {
                find.request_focus();
            }
            if find.changed() {
                search.missing = false;
            }
            let valid = !search.needle.is_empty();
            if ui
                .add_enabled(valid, Button::new(tr!("Next", "下一处")))
                .on_hover_text("F3")
                .clicked()
                || (next && valid)
            {
                search.missing = !self.find_next(&search.needle);
                if !search.missing {
                    ui.memory_mut(|m| m.request_focus(id));
                }
            }
            ui.add(
                TextEdit::singleline(&mut search.replacement)
                    .id(replace_id)
                    .hint_text(tr!("Replace with", "替换为"))
                    .desired_width(145.0),
            );
            if ui
                .add_enabled(valid, Button::new(tr!("Replace", "替换")))
                .clicked()
            {
                let selected = &self.text[self.selection_bytes()] == search.needle.as_str();
                search.missing = !selected && !self.find_next(&search.needle);
                if !search.missing {
                    self.insert(&search.replacement);
                    ui.memory_mut(|m| m.request_focus(id));
                }
            }
            if ui
                .add_enabled(valid, Button::new(tr!("Replace all", "全部替换")))
                .clicked()
            {
                search.missing = !self.text.contains(&search.needle);
                if !search.missing {
                    let replaced = self.text.replace(&search.needle, &search.replacement);
                    self.cursor = CCursorRange::select_all_str(&self.text);
                    self.insert(&replaced);
                    ui.memory_mut(|m| m.request_focus(id));
                }
            }
            if search.missing {
                ui.weak(tr!("No matches", "无匹配"));
            }
        });
        self.search = search;
    }

    fn undo(&mut self, ui: &Ui, redo: bool) {
        self.sync_cursor(ui);
        let Some(mut state) = TextEdit::load_state(ui.ctx(), self.id) else {
            return;
        };
        let mut history = state.undoer();
        let current = (self.cursor, std::mem::take(&mut self.text));
        let point = if redo {
            history.redo(&current)
        } else {
            history.undo(&current)
        };
        self.text = current.1;
        if let Some((cursor, text)) = point {
            self.cursor = *cursor;
            if self.text != *text {
                self.text.clone_from(text);
                self.changed();
            }
            self.reveal = true;
            state.set_undoer(history);
            state.store(ui.ctx(), self.id);
            ui.memory_mut(|m| m.request_focus(self.id));
        }
    }

    fn edit_area(&mut self, ui: &mut Ui) {
        let language = self
            .document
            .file
            .path
            .as_path()
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("txt");
        let theme = CodeTheme::from_memory(ui.ctx(), ui.style());
        let mut layouter = |ui: &Ui, buffer: &dyn TextBuffer, width: f32| {
            let mut job = highlight(ui.ctx(), ui.style(), &theme, buffer.as_str(), language);
            job.wrap.max_width = width;
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let gutter = 18 + 8 * (self.text.len().max(100).ilog10() as i8 + 1);
        let output = TextEdit::multiline(&mut self.text)
            .id(self.id)
            .code_editor()
            .font(TextStyle::Monospace)
            .cursor_at_end(false)
            .desired_width(f32::INFINITY)
            .desired_rows(12)
            .frame(
                Frame::NONE
                    .fill(ui.visuals().panel_fill)
                    .corner_radius(8)
                    .inner_margin(Margin {
                        left: gutter,
                        right: 12,
                        top: 10,
                        bottom: 10,
                    }),
            )
            .layouter(&mut layouter)
            .show(ui);
        let response = output
            .response
            .response
            .accessible_name(tr!("Text editor", "正文编辑器"));
        if response.changed() {
            self.changed();
        }
        if let Some(range) = output.cursor_range {
            self.cursor = range;
        }
        let origin = output.galley_pos;
        if self.reveal {
            let target = output
                .galley
                .pos_from_cursor(self.cursor.primary)
                .translate(origin.to_vec2());
            ui.scroll_to_rect(target, Some(Align::Center));
            self.reveal = false;
        }
        let clip = ui.clip_rect();
        let mut line = 1;
        let mut first_row = true;
        let ink = ui.visuals().weak_text_color();
        for row in &output.galley.rows {
            let y = origin.y + row.rect().center().y;
            if y > clip.bottom() + row.size.y {
                break;
            }
            if first_row && y >= clip.top() - row.size.y {
                ui.painter().text(
                    pos2(origin.x - 13.0, y),
                    Align2::RIGHT_CENTER,
                    line,
                    FontId::monospace(12.0),
                    ink,
                );
            }
            first_row = row.ends_with_newline;
            if first_row {
                line += 1;
            }
        }
        response.context_menu(|ui| {
            let selected = !self.cursor.is_empty();
            for (title, command, enabled) in [
                (tr!("Cut", "剪切"), ViewportCommand::RequestCut, selected),
                (tr!("Copy", "复制"), ViewportCommand::RequestCopy, selected),
                (tr!("Paste", "粘贴"), ViewportCommand::RequestPaste, true),
            ] {
                if ui.add_enabled(enabled, Button::new(title)).clicked() {
                    ui.close();
                    ui.memory_mut(|m| m.request_focus(self.id));
                    self.reveal = true;
                    ui.ctx().send_viewport_cmd(command);
                }
            }
        });
    }
}

/// Tab closure never silently discards an unsaved buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseOutcome {
    Closed,
    NeedsDecision,
    Missing,
}

/// Explicit choice in a pending closure; saving still requires a successful receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseChoice {
    Save,
    Discard,
    Cancel,
}

/// Draw inside the owner's modal. No selection is implied by dismissal or focus loss.
pub fn close_prompt(ui: &mut Ui, file: &FileRef) -> Option<CloseChoice> {
    ui.heading(tr!("Save changes?", "保存未完成的修改？"));
    ui.label(file.path.as_path().display().to_string());
    ui.weak(tr!(
        "Discarding closes this draft without changing the file on disk.",
        "放弃后将关闭这份草稿，磁盘文件不会改变。"
    ));
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr!("Keep editing", "返回编辑")).clicked() {
            Some(CloseChoice::Cancel)
        } else if ui.button(tr!("Discard changes", "放弃修改")).clicked() {
            Some(CloseChoice::Discard)
        } else if ui.button(tr!("Save and close", "保存并关闭")).clicked() {
            Some(CloseChoice::Save)
        } else {
            None
        }
    })
    .inner
}

/// One project's open editors. Match tabs by rooted file, never by caption or row number.
#[derive(Default)]
pub struct EditorTabs {
    buffers: Vec<EditorBuffer>,
    selected: Option<usize>,
}

impl EditorTabs {
    /// Reuse a live draft or open the supplied snapshot and return its tab index.
    pub fn open(&mut self, document: Document) -> usize {
        let index = self
            .buffers
            .iter()
            .position(|b| b.document.file == document.file)
            .unwrap_or_else(|| {
                self.buffers.push(EditorBuffer::new(document));
                self.buffers.len() - 1
            });
        self.selected = Some(index);
        index
    }

    /// Select a zero-based tab if still present.
    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.buffers.len() {
            return false;
        }
        self.selected = Some(index);
        true
    }

    /// Visible tab index, or none when no editor is open.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// All live buffers in tab order, including hidden drafts.
    pub fn buffers(&self) -> &[EditorBuffer] {
        &self.buffers
    }

    /// Borrow the currently visible draft.
    pub fn active(&self) -> Option<&EditorBuffer> {
        self.buffers.get(self.selected?)
    }

    /// Edit the currently visible draft.
    pub fn active_mut(&mut self) -> Option<&mut EditorBuffer> {
        self.buffers.get_mut(self.selected?)
    }

    /// Resolve a receipt or a pending close independently of the active tab.
    pub fn get_mut(&mut self, file: &FileRef) -> Option<&mut EditorBuffer> {
        self.buffers.iter_mut().find(|b| b.document.file == *file)
    }

    /// Close a clean tab immediately or leave it untouched for `close_prompt`.
    pub fn request_close(&mut self, file: &FileRef) -> CloseOutcome {
        let Some(index) = self.buffers.iter().position(|b| b.document.file == *file) else {
            return CloseOutcome::Missing;
        };
        if self.buffers[index].dirty {
            return CloseOutcome::NeedsDecision;
        }
        self.remove(index);
        CloseOutcome::Closed
    }

    /// Drop the targeted draft after an explicit discard, not a save request.
    pub fn discard(&mut self, file: &FileRef) -> bool {
        let Some(index) = self.buffers.iter().position(|b| b.document.file == *file) else {
            return false;
        };
        self.remove(index);
        true
    }

    fn remove(&mut self, index: usize) {
        self.buffers.remove(index);
        self.selected = match self.selected {
            _ if self.buffers.is_empty() => None,
            Some(i) if i > index => Some(i - 1),
            Some(i) => Some(i.min(self.buffers.len() - 1)),
            None => None,
        };
    }
}
