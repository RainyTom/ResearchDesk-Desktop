use super::*;
use crate::ui::{
    settings::{self, Appearance, Page, Panel},
    shell::{Shell, ShellAction},
    theme,
};
use egui::{Context, Modifiers, PointerButton, Pos2, RawInput, ThemePreference};

fn key(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            pressed,
            modifiers,
            physical_key: None,
            repeat: false,
        })
        .into()
}

fn click(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        },
    ]
}

struct Dialog {
    ctx: Context,
    panel: Panel,
}

impl Dialog {
    fn new() -> Self {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut panel = Panel::default();
        panel.select(Page::Keyboard);
        let mut dialog = Self { ctx, panel };
        dialog.frame(vec![]);
        dialog
    }

    fn frame(&mut self, events: Vec<Event>) -> (Option<Keymap>, Vec<(String, Pos2)>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 720.))),
            events,
            ..Default::default()
        };
        let mut change = None;
        let output = self.ctx.run_ui(input, |root| {
            assert!(!self.panel.close_requested(root.ctx()));
            let closed = settings::overlay(root.ctx(), |ui| {
                let appearance = Appearance {
                    language: rd_core::Language::current(),
                    theme: ThemePreference::System,
                    font_scale: None,
                    face: Default::default(),
                    reading: Default::default(),
                    reduced_motion: false,
                };
                if let Some(Change::Keyboard(value)) = self.panel.show(ui, appearance, |_, _| {}) {
                    assert!(change.replace(value).is_none());
                }
            });
            assert!(!closed, "recording must not dismiss Settings");
        });
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                shape
                    .clip_rect
                    .expand(1.)
                    .contains_rect(rect)
                    .then(|| (text.galley.text().to_owned(), rect.center()))
            })
            .collect();
        output.drop_without_applying_deltas();
        (change, labels)
    }

    fn record(&mut self, name: &str) {
        let (_, labels) = self.frame(vec![]);
        let pos = labels
            .iter()
            .find(|(label, _)| label == name)
            .unwrap_or_else(|| panic!("missing visible command: {name}; {labels:?}"))
            .1;
        for pressed in [true, false] {
            assert!(self.frame(click(pos, pressed)).0.is_none());
        }
    }
}

fn dispatch(ctx: &Context, events: Vec<Event>) -> Option<ShellAction> {
    let mut action = None;
    ctx.run_ui(
        RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            let tabs = ["First".into(), "Second".into()];
            ui.horizontal(|ui| {
                action = Shell::default()
                    .top(ui, &tabs, Some(0), false, true, None, None)
                    .or(action);
            });
        },
    )
    .drop_without_applying_deltas();
    action
}

#[test]
fn recorded_chord_replaces_the_old_trigger_and_survives_reopen() -> rd_core::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = rd_store::Store::open(dir.path())?;
    let mut dialog = Dialog::new();
    dialog.record(tr!("Command palette", "命令面板"));
    assert!(dialog
        .frame(key(Key::ControlLeft, Modifiers::CTRL))
        .0
        .is_none());
    let next = dialog
        .frame(key(Key::J, Modifiers::CTRL | Modifiers::SHIFT))
        .0
        .unwrap();
    next.save(&store, &dialog.ctx)?;
    dialog
        .ctx
        .run_ui(RawInput::default(), |_| {})
        .drop_without_applying_deltas();
    let new = || key(Key::J, Modifiers::COMMAND | Modifiers::SHIFT);
    let old = || key(Key::P, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(dispatch(&dialog.ctx, old()), None);
    assert_eq!(dispatch(&dialog.ctx, new()), Some(ShellAction::Commands));
    drop(store);
    let ctx = Context::default();
    theme::install(&ctx);
    Keymap::restore(&rd_store::Store::open(dir.path())?, &ctx)?;
    assert_eq!(dispatch(&ctx, old()), None);
    assert_eq!(dispatch(&ctx, new()), Some(ShellAction::Commands));
    assert_eq!(
        dispatch(&ctx, key(Key::K, Modifiers::COMMAND)),
        Some(ShellAction::Search)
    );
    Ok(())
}

#[test]
fn collision_and_reserved_input_keep_recording_and_escape_only_cancels_it() {
    let mut dialog = Dialog::new();
    dialog.record(tr!("Search workspace", "搜索工作区"));
    let (change, labels) = dialog.frame(key(Key::W, Modifiers::COMMAND));
    assert!(change.is_none());
    assert!(labels
        .iter()
        .any(|(s, _)| s.contains(Shortcut::CloseTab.label()) && s.contains("Ctrl+W")));
    for events in [
        key(Key::X, Modifiers::NONE),
        key(Key::A, Modifiers::CTRL),
        key(Key::F10, Modifiers::SHIFT),
        vec![Event::Paste("private".into())],
    ] {
        let (change, labels) = dialog.frame(events);
        assert!(change.is_none());
        assert!(dialog.panel.keyboard.recording.is_some());
        assert!(dialog.panel.keyboard.error.is_some());
        assert!(!labels.iter().any(|(s, _)| s.contains("private")));
    }
    assert!(dialog.frame(key(Key::Escape, Modifiers::NONE)).0.is_none());
    assert!(dialog.frame(key(Key::J, Modifiers::CTRL)).0.is_none());
    assert!(dialog.panel.keyboard.recording.is_none());
    let mut close = false;
    dialog
        .ctx
        .run_ui(
            RawInput {
                events: key(Key::Escape, Modifiers::NONE),
                ..Default::default()
            },
            |ui| close |= dialog.panel.close_requested(ui.ctx()),
        )
        .drop_without_applying_deltas();
    assert!(close);
}

#[test]
fn older_settings_keep_their_custom_terminal_chord_owner_on_upgrade() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-keys-").tempdir()?;
    let store = rd_store::Store::open(dir.path())?;
    let bound = Shortcut::NewTerminal.default_key();
    store.put(
        rd_store::Table::Session,
        "desktop",
        "keyboard",
        &[(Shortcut::Search, bound)],
    )?;
    let ctx = Context::default();
    theme::install(&ctx);
    Keymap::restore(&store, &ctx)?;
    assert_eq!(
        dispatch(&ctx, key(Key::T, Modifiers::CTRL | Modifiers::SHIFT)),
        Some(ShellAction::Search)
    );
    assert_eq!(Keymap::active(&ctx).binding(Shortcut::NewTerminal), None);
    Ok(())
}

#[test]
fn unbind_and_reset_check_the_current_owner_and_apply_to_settings_close() {
    let ctx = Context::default();
    theme::install(&ctx);
    let map = Keymap::default().updated(Shortcut::CloseTab, None).unwrap();
    let reassigned = map
        .updated(Shortcut::Settings, Shortcut::CloseTab.default_key())
        .unwrap();
    assert!(reassigned
        .updated(Shortcut::CloseTab, Shortcut::CloseTab.default_key())
        .is_err());
    reassigned.install(&ctx);
    assert_eq!(
        dispatch(&ctx, key(Key::W, Modifiers::COMMAND)),
        Some(ShellAction::ModelCenter)
    );
    let mut closes = false;
    ctx.run_ui(
        RawInput {
            events: key(Key::W, Modifiers::COMMAND),
            ..Default::default()
        },
        |ui| {
            closes |= Panel::default().close_requested(ui.ctx());
        },
    )
    .drop_without_applying_deltas();
    assert!(!closes);
    Keymap::default().install(&ctx);
    assert_eq!(
        dispatch(&ctx, key(Key::W, Modifiers::COMMAND)),
        Some(ShellAction::Close(0))
    );
    assert_eq!(
        dispatch(&ctx, key(Key::Tab, Modifiers::COMMAND)),
        Some(ShellAction::Select(1))
    );
}

#[test]
fn normal_typing_select_all_and_paste_reach_the_focused_editor() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut text = String::new();
    let mut frame = |events| {
        ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                ui.horizontal(|ui| {
                    assert_eq!(
                        Shell::default().top(ui, &[], None, false, true, None, None),
                        None
                    );
                });
                ui.text_edit_singleline(&mut text).request_focus();
            },
        )
        .drop_without_applying_deltas();
    };
    frame(vec![]);
    frame(vec![Event::Text("existing".into())]);
    frame(key(Key::A, Modifiers::COMMAND | Modifiers::CTRL));
    frame(vec![Event::Paste("替换".into())]);
    let mut events = key(Key::P, Modifiers::SHIFT);
    events.push(Event::Text("P".into()));
    frame(events);
    assert_eq!(text, "替换P");
}
