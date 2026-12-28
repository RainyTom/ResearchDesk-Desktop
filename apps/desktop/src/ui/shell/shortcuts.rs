//! One app-wide map, independent of the active workspace and its serialized tabs.
use super::ShellAction;
use egui::{Context, Event, Id, Key, Modifiers, Ui};
use rd_core::{tr, trf};
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub(crate) enum Shortcut {
    Commands,
    Search,
    Settings,
    Import,
    Save,
    Cite,
    CloseTab,
    NextTab,
    PreviousTab,
    NewTerminal,
}

impl Shortcut {
    pub(crate) const GROUPS: [&[Self]; 3] = [
        &[Self::Commands, Self::Search, Self::Settings],
        &[Self::Import, Self::Save, Self::Cite],
        &[
            Self::CloseTab,
            Self::NextTab,
            Self::PreviousTab,
            Self::NewTerminal,
        ],
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Commands => tr!("Command palette", "命令面板"),
            Self::Search => tr!("Search workspace", "搜索工作区"),
            Self::Settings => tr!("Settings", "设置"),
            Self::Import => tr!("Import papers", "导入论文"),
            Self::Save => tr!("Save draft", "保存草稿"),
            Self::Cite => tr!("Copy citation", "复制引用"),
            Self::CloseTab => tr!("Close tab", "关闭标签"),
            Self::NextTab => tr!("Next tab", "下一个标签"),
            Self::PreviousTab => tr!("Previous tab", "上一个标签"),
            Self::NewTerminal => tr!("New terminal tab", "新建终端标签"),
        }
    }

    pub(crate) fn default_key(self) -> Option<Chord> {
        let (key, shift) = match self {
            Self::Commands => (Key::P, true),
            Self::Search => (Key::K, false),
            Self::Import => (Key::O, false),
            Self::Save => (Key::S, false),
            Self::Cite => (Key::I, true),
            Self::CloseTab => (Key::W, false),
            Self::NextTab => (Key::Tab, false),
            Self::PreviousTab => (Key::Tab, true),
            Self::NewTerminal => (Key::T, true),
            Self::Settings => return None,
        };
        Some(Chord {
            key,
            ctrl: true,
            shift,
            alt: false,
        })
    }

    pub(super) fn action(self, count: usize, selected: Option<usize>) -> Option<ShellAction> {
        Some(match self {
            Self::Commands => ShellAction::Commands,
            Self::Search => ShellAction::Search,
            Self::Settings => ShellAction::ModelCenter,
            Self::Import => ShellAction::Import,
            Self::Save => ShellAction::Save,
            Self::Cite => ShellAction::Cite,
            Self::CloseTab => ShellAction::Close(selected?),
            Self::NewTerminal => ShellAction::NewTerminal,
            Self::NextTab | Self::PreviousTab => {
                if count < 2 {
                    return None;
                }
                let step = if self == Self::NextTab { 1 } else { count - 1 };
                ShellAction::Select((selected? + step) % count)
            }
        })
    }

    /// Localized tooltip with the active chord, or just the action when unbound.
    pub(crate) fn tip(self, ui: &Ui, label: &str) -> String {
        match Keymap::active(ui.ctx()).binding(self) {
            Some(chord) => format!("{label}  {chord}"),
            None => label.to_owned(),
        }
    }
}

// egui's serde feature is optional. Persist stable key names, not enum ordinals or glyphs.
mod key_name {
    use egui::Key;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(key: &Key, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(key.name())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Key, D::Error> {
        Key::from_name(&String::deserialize(deserializer)?)
            .ok_or_else(|| serde::de::Error::custom(rd_core::tr!("Unknown key", "未知按键")))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Chord {
    #[serde(with = "key_name")]
    key: Key,
    ctrl: bool,
    alt: bool,
    shift: bool,
}

impl Chord {
    pub(crate) fn new(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key,
            ctrl: modifiers.command || modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
        }
    }

    pub(crate) fn parts(self) -> impl DoubleEndedIterator<Item = &'static str> {
        [
            self.ctrl.then_some("Ctrl"),
            self.alt.then_some("Alt"),
            self.shift.then_some("Shift"),
            Some(self.key.symbol_or_name()),
        ]
        .into_iter()
        .flatten()
    }

    fn check(self) -> Result<(), String> {
        use Key::*;
        let function = (F1..=F24).contains(&self.key);
        if !function && !self.ctrl && !self.alt {
            return Err(tr!(
                "Add Ctrl or Alt, or use a function key.",
                "请搭配 Ctrl 或 Alt，或使用功能键。"
            )
            .into());
        }
        let printable = (Colon..=Z).contains(&self.key);
        let tab = self.key == Tab && self.ctrl && !self.alt;
        if !(printable || tab || function)
            || self.ctrl
                && matches!(
                    self.key,
                    A | C | V | X | Y | Z | F | H | U | Plus | Minus | Equals | Num0
                )
            || matches!(self.key, F3 | F10)
            || self.alt && self.key == F4
        {
            return Err(trf!(
                "{self} is reserved for editing, navigation or Windows.",
                "{self} 已保留给文本编辑、导航或 Windows。"
            ));
        }
        Ok(())
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, part) in self.parts().enumerate() {
            if i > 0 {
                f.write_str("+")?;
            }
            f.write_str(part)?;
        }
        Ok(())
    }
}

/// Only overrides are saved. An explicit `None` is distinct from using the default.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Keymap(Vec<(Shortcut, Option<Chord>)>);

impl Keymap {
    fn id() -> Id {
        Id::unique("desktop-keyboard")
    }

    pub(crate) fn active(ctx: &Context) -> Arc<Self> {
        ctx.data_mut(|d| Arc::clone(d.get_temp_mut_or_default::<Arc<Self>>(Self::id())))
    }

    pub(crate) fn install(self, ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(Self::id(), Arc::new(self)));
        ctx.request_repaint();
    }

    pub(crate) fn customized(&self) -> bool {
        !self.0.is_empty()
    }

    pub(crate) fn binding(&self, id: Shortcut) -> Option<Chord> {
        self.0
            .iter()
            .find(|(command, _)| *command == id)
            .map_or_else(|| id.default_key(), |(_, value)| *value)
    }

    pub(crate) fn hint(&self, id: Shortcut) -> String {
        self.binding(id)
            .map_or_else(String::new, |key| key.to_string())
    }

    fn commands() -> impl Iterator<Item = Shortcut> {
        Shortcut::GROUPS.into_iter().flatten().copied()
    }

    pub(crate) fn unbound() -> Self {
        Self(
            Self::commands()
                .filter(|id| id.default_key().is_some())
                .map(|id| (id, None))
                .collect(),
        )
    }

    pub(super) fn command(&self, key: Chord) -> Option<Shortcut> {
        Self::commands().find(|&command| self.binding(command) == Some(key))
    }

    fn check(&self, id: Shortcut, value: Option<Chord>) -> Result<(), String> {
        let Some(key) = value else { return Ok(()) };
        key.check()?;
        if let Some(other) = Self::commands().find(|&c| c != id && self.binding(c) == Some(key)) {
            let name = other.label();
            return Err(trf!(
                "{key} is assigned to “{name}”. Unbind it first.",
                "{key} 已分配给“{name}”，请先解除绑定。"
            ));
        }
        Ok(())
    }

    /// Older maps could explicitly bind the new default to any other command.
    pub(crate) fn preserve_bindings(&mut self) {
        let new = Shortcut::NewTerminal;
        if !self.0.iter().any(|(id, _)| *id == new)
            && self.0.iter().any(|(_, chord)| *chord == new.default_key())
        {
            self.0.push((new, None));
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        for (index, &(id, value)) in self.0.iter().enumerate() {
            if !Self::commands().any(|c| c == id) || self.0[..index].iter().any(|(c, _)| *c == id) {
                return Err(tr!("Invalid keyboard shortcut list", "快捷键列表无效").into());
            }
            self.check(id, value)?;
        }
        Ok(())
    }

    pub(crate) fn updated(&self, id: Shortcut, value: Option<Chord>) -> Result<Self, String> {
        self.check(id, value)?;
        let mut next = self.clone();
        next.0.retain(|(command, _)| *command != id);
        if id.default_key() != value {
            next.0.push((id, value));
        }
        Ok(next)
    }
}

/// Even when opening another tab is refused, a held shortcut must not become PTY input.
pub(super) fn terminal_tab(ctx: &Context) -> Option<ShellAction> {
    let binding = Keymap::active(ctx).binding(Shortcut::NewTerminal)?;
    ctx.input_mut(|i| {
        let mut fire = false;
        let mut pos = 0;
        while pos < i.events.len() {
            if let Event::Key { key, modifiers, pressed: true, repeat, .. } = i.events[pos]
                && Chord::new(key, modifiers) == binding
            {
                let text = binding.alt && matches!(i.events.get(pos + 1), Some(Event::Text(_)));
                if !(text && binding.ctrl) {
                    fire |= !repeat;
                    i.events.drain(pos..pos + 1 + usize::from(text));
                    continue;
                }
            }
            pos += 1;
        }
        fire.then_some(ShellAction::NewTerminal)
    })
}

/// Consume only a resolved, non-repeating key press. The matching release and unrelated
/// editor events remain available. winit can emit accompanying text for Alt shortcuts.
pub(crate) fn take<T>(ctx: &Context, resolve: impl Fn(Chord) -> Option<T>) -> Option<T> {
    ctx.input_mut(|input| {
        let (index, value, chord) =
            input.events.iter().enumerate().find_map(|(index, event)| {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    ..
                } = event
                else {
                    return None;
                };
                let chord = Chord::new(*key, *modifiers);
                Some((index, resolve(chord)?, chord))
            })?;
        if chord.alt && matches!(input.events.get(index + 1), Some(Event::Text(_))) {
            if chord.ctrl {
                return None;
            } // AltGr text belongs to the editor.
            input.events.remove(index + 1);
        }
        input.events.remove(index);
        Some(value)
    })
}
