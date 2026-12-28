//! Only the live console consumes these events. Program output never enters this path.
use super::Grid;
use egui::{Event, ImeEvent, Key, Modifiers, Ui};
use rd_core::tr;

fn key_bytes(key: Key, m: Modifiers, application: bool, bytes: &mut Vec<u8>) {
    use Key::*;
    if m.ctrl && !m.alt && (A..=Z).contains(&key) {
        bytes.push(key as u8 - A as u8 + 1);
        return;
    }
    let suffix = match key {
        ArrowUp => b'A',
        ArrowDown => b'B',
        ArrowRight => b'C',
        ArrowLeft => b'D',
        Home => b'H',
        End => b'F',
        _ => {
            bytes.extend_from_slice(match key {
                Enter => b"\r",
                Tab if m.shift => b"\x1b[Z",
                Tab => b"\t",
                Backspace => b"\x7f",
                Escape => b"\x1b",
                Insert => b"\x1b[2~",
                Delete => b"\x1b[3~",
                PageUp => b"\x1b[5~",
                PageDown => b"\x1b[6~",
                F1 => b"\x1bOP",
                F2 => b"\x1bOQ",
                F3 => b"\x1bOR",
                F4 => b"\x1bOS",
                F5 => b"\x1b[15~",
                F6 => b"\x1b[17~",
                F7 => b"\x1b[18~",
                F8 => b"\x1b[19~",
                F9 => b"\x1b[20~",
                F10 => b"\x1b[21~",
                F11 => b"\x1b[23~",
                F12 => b"\x1b[24~",
                _ => return,
            });
            return;
        }
    };
    let modifier = u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    if modifier > 0 {
        bytes.extend_from_slice(b"\x1b[1;");
        bytes.push(b'1' + modifier);
    } else {
        bytes.extend_from_slice(if application { b"\x1bO" } else { b"\x1b[" });
    }
    bytes.push(suffix);
}

pub(super) fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn paste(bytes: &mut Vec<u8>, text: &str, bracketed: bool) {
    if bracketed {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    bytes.extend(text.bytes().map(|b| if b == b'\n' { b'\r' } else { b }));
    if bracketed {
        bytes.extend_from_slice(b"\x1b[201~");
    }
}

impl Grid {
    pub(super) fn approve_paste(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        if let Some(text) = self.review.take() {
            paste(&mut bytes, &text, self.parser.screen().bracketed_paste());
        }
        bytes
    }

    pub(super) fn read_keys(&mut self, ui: &Ui) -> Vec<u8> {
        let mut bytes = Vec::new();
        let owns_ime = ui.memory(|m| m.owns_ime_events(self.id));
        let mut copy = None;
        let mut release_focus = false;
        let mut request_paste = false;
        ui.input_mut(|input| {
            // IME confirmation and the Enter used to choose a candidate may arrive in either order.
            let composing = !self.preedit.is_empty()
                || input.events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Ime(ImeEvent::Commit(_) | ImeEvent::Preedit { .. })
                    )
                });
            let shift = input.modifiers.shift;
            let paste_event = input.events.iter().any(|e| matches!(e, Event::Paste(_)));
            let mut blocked = false;
            input.events.retain(|event| {
                if !matches!(
                    event,
                    Event::Key { .. }
                        | Event::Text(_)
                        | Event::Ime(_)
                        | Event::Paste(_)
                        | Event::Copy
                        | Event::Cut
                ) {
                    return true;
                }
                if blocked {
                    return false;
                }
                match event {
                    Event::Ime(ImeEvent::Preedit { text, .. }) if owns_ime => {
                        self.preedit.clone_from(text)
                    }
                    Event::Ime(ImeEvent::Commit(text)) if owns_ime => {
                        self.preedit.clear();
                        if !text.chars().any(unsafe_char) {
                            bytes.extend_from_slice(text.as_bytes());
                        }
                    }
                    Event::Text(text) if !composing && !text.chars().any(unsafe_char) => {
                        bytes.extend_from_slice(text.as_bytes())
                    }
                    Event::Paste(text) if !composing => {
                        // No embedded ESC (including bracketed-paste terminators), tabs/completion, or bidi overrides.
                        if text.len() > 65_536 - 12
                            || text
                                .chars()
                                .any(|c| !matches!(c, '\r' | '\n') && unsafe_char(c))
                        {
                            self.warning = Some(tr!(
                                "Paste blocked: remove control characters or shorten the text.",
                                "粘贴已阻止，请移除控制字符或缩短文本。"
                            ));
                            blocked = true;
                        } else if text.contains(['\r', '\n']) {
                            self.review = Some(text.replace("\r\n", "\n").replace('\r', "\n"));
                            blocked = true;
                        } else {
                            paste(&mut bytes, text, self.parser.screen().bracketed_paste());
                        }
                    }
                    // egui-winit translates Ctrl+C into Copy. A selection always owns that gesture.
                    Event::Copy if !composing => {
                        if self.selected() || shift {
                            copy = Some(self.copy_text());
                        } else {
                            bytes.push(3);
                        }
                    }
                    Event::Cut if !composing => bytes.push(24),
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if !composing => {
                        if modifiers.ctrl
                            && !modifiers.alt
                            && *key == Key::C
                            && (self.selected() || modifiers.shift)
                        {
                            copy = Some(self.copy_text());
                        } else if modifiers.ctrl && !modifiers.alt && *key == Key::V {
                            request_paste = !paste_event;
                        } else if modifiers.ctrl && *key == Key::Tab {
                            release_focus = true;
                            blocked = true;
                        } else if modifiers.ctrl
                            && !modifiers.alt
                            && matches!(key, Key::Plus | Key::Equals)
                        {
                            self.zoom_by(1);
                        } else if modifiers.ctrl && !modifiers.alt && *key == Key::Minus {
                            self.zoom_by(-1);
                        } else if modifiers.ctrl && !modifiers.alt && *key == Key::Num0 {
                            self.zoom = 0;
                        } else if *key == Key::Escape && self.selected() {
                            self.clear_selection();
                        } else if modifiers.shift && *key == Key::End {
                            self.latest();
                        } else if modifiers.shift && matches!(key, Key::PageUp | Key::PageDown) {
                            let rows = isize::try_from(self.parser.screen().size().0).unwrap_or(1);
                            self.scroll(if *key == Key::PageUp { rows } else { -rows });
                        } else {
                            key_bytes(
                                *key,
                                *modifiers,
                                self.parser.screen().application_cursor(),
                                &mut bytes,
                            );
                        }
                    }
                    _ => {}
                }
                false
            });
        });
        if let Some(text) = copy {
            ui.ctx().copy_text(text);
        }
        if release_focus {
            self.blur(ui.ctx());
        }
        if request_paste && !release_focus {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        if !bytes.is_empty() {
            self.latest();
        }
        bytes
    }
}
