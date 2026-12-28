use super::super::*;
use egui::{Event, Key, Modifiers, RawInput};
use rd_store::Table;
use std::time::Duration;

struct Pair {
    dock: Dock,
    ctx: Context,
    cx: Desk,
    prefs: Project,
    _root: tempfile::TempDir,
}

impl Pair {
    fn starting() -> rd_core::Result<Self> {
        let root = tempfile::Builder::new().prefix("rd-terminal-pair-").tempdir()?;
        let mut cx = Desk::new(rd_store::Store::open(&root.path().join("store"))?, tokio::runtime::Handle::current())?;
        let project = cx.add_project("Pair".into());
        cx.change_project(project);
        let mut prefs = Project::default();
        prefs.locations.root = root.path().join("checkout");
        let folder = &prefs.locations.root;
        std::fs::create_dir(folder)?;
        cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
        let ctx = Context::default();
        let mut dock = Dock::default();
        dock.tick(&ctx, &mut cx);
        for i in 0..2 {
            if i == 1 { dock.new_tab(&ctx, &cx)?; }
            let plan = TerminalPlan::prepare_checked(&cx.roots, cx.scope(), folder, None)?;
            let tab = dock.current_mut();
            tab.folder.clone_from(folder);
            tab.state = launch::start(&cx, &prefs, folder, &Profile::Cmd, plan, (16, 100), &ctx)?;
        }
        Ok(Self { dock, ctx, cx, prefs, _root: root })
    }

    async fn until(&mut self, ready: impl Fn(&Dock) -> bool) {
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                self.dock.tick(&self.ctx, &mut self.cx);
                if ready(&self.dock) { break; }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.expect("terminal launch, output or stop receipt timed out");
    }

    async fn started(&mut self) {
        self.until(|dock| dock.tabs.iter().all(|tab| !matches!(tab.state, State::Working(_)))).await;
        for tab in &self.dock.tabs { assert!(tab.running(), "{:?}", tab.error); }
    }

    fn frame(&mut self, events: Vec<Event>, blocked: bool) {
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560., 320.))),
            events,
            ..Default::default()
        };
        self.ctx.run_ui(input, |ui| {
            if blocked { ui.disable(); }
            assert!(!self.dock.show(ui, &mut self.cx, &self.prefs));
        }).drop_without_applying_deltas();
    }
}

fn session(tab: &Tab) -> &Session {
    let State::Session(s) = &tab.state else { panic!("missing session: {:?}", tab.error) };
    s
}

fn page_down() -> Event {
    Event::Key { key: Key::PageDown, modifiers: Modifiers::CTRL, physical_key: None, pressed: true, repeat: false }
}

#[tokio::test]
async fn hidden_cmd_tabs_drain_distinct_output_and_switch_without_forwarding_keys_or_paste() -> rd_core::Result<()> {
    let mut pair = Pair::starting()?;
    pair.started().await;
    for (tab, value) in pair.dock.tabs.iter().zip(["first", "second"]) {
        let cmd = format!("set RD_TAB={value}\recho isolated-%RD_TAB%\r");
        session(tab).terminal.as_ref().unwrap().write(cmd.into_bytes())?;
    }
    pair.dock.blur(&pair.ctx);
    pair.until(|dock| dock.tabs.iter().zip(["isolated-first", "isolated-second"]).all(|(tab, marker)| {
        session(tab).grid.copy_text().contains(marker)
    })).await;
    assert!(!session(&pair.dock.tabs[0]).grid.copy_text().contains("isolated-second"));
    assert!(!session(&pair.dock.tabs[1]).grid.copy_text().contains("isolated-first"));
    pair.frame(vec![], false);
    assert!(!pair.dock.focused(&pair.ctx));
    let State::Session(second) = &mut pair.dock.current_mut().state else { unreachable!() };
    second.grid.focus(&pair.ctx);
    second.grid.select((0, 0), (0, 2));
    pair.frame(vec![], false);
    assert!(pair.dock.focused(&pair.ctx));
    let spill = || vec![page_down(), Event::Paste("echo leaked\r".into()), Event::Text("stray".into())];
    pair.frame(spill(), false);
    assert_eq!(pair.dock.current().id, pair.dock.tabs[0].id);
    assert!(!session(&pair.dock.tabs[1]).grid.selected());
    assert!(!pair.dock.focused(&pair.ctx));
    pair.frame(vec![], false);
    assert!(!pair.dock.focused(&pair.ctx));
    let State::Session(first) = &mut pair.dock.current_mut().state else { unreachable!() };
    first.grid.focus(&pair.ctx);
    pair.frame(vec![], false);
    pair.frame(vec![Event::Paste("echo review\r".into())], false);
    assert!(session(pair.dock.current()).grid.review.is_some());
    pair.dock.blur(&pair.ctx);
    assert!(session(pair.dock.current()).grid.review.is_none());
    assert!(!pair.dock.focused(&pair.ctx));
    pair.frame(spill(), true);
    assert_eq!(pair.dock.current().id, pair.dock.tabs[0].id);
    for tab in &pair.dock.tabs {
        session(tab).terminal.as_ref().unwrap().write(b"echo done-%RD_TAB%\r".to_vec())?;
    }
    pair.until(|dock| dock.tabs.iter().zip(["done-first", "done-second"]).all(|(tab, marker)| {
        session(tab).grid.copy_text().contains(marker)
    })).await;
    for tab in &pair.dock.tabs {
        let text = session(tab).grid.copy_text();
        assert!(!text.contains("leaked") && !text.contains("stray") && !text.contains("review"));
    }
    pair.dock.stop();
    assert!(pair.dock.running() && pair.dock.tabs.iter().all(|tab| tab.stopping.is_some()));
    pair.until(|dock| !dock.running()).await;
    assert!(pair.dock.tabs.iter().all(|tab| !session(tab).live()));
    Ok(())
}

#[tokio::test]
async fn new_tab_shortcut_moves_navigation_but_not_input_and_repeated_presses_do_not_leak() -> rd_core::Result<()> {
    let mut pair = Pair::starting()?;
    pair.started().await;
    pair.frame(vec![], false);
    let previous = pair.dock.current().id;
    let State::Session(s) = &mut pair.dock.current_mut().state else { unreachable!() };
    s.grid.focus(&pair.ctx);
    pair.frame(vec![], false);
    let shortcut = |repeat| Event::Key {
        key: Key::T, modifiers: Modifiers::CTRL | Modifiers::SHIFT, pressed: true, physical_key: None, repeat,
    };
    let press = |pair: &mut Pair, repeat| {
        let mut action = None;
        let mut remaining = false;
        pair.ctx.run_ui(RawInput { events: vec![shortcut(repeat)], ..Default::default() }, |ui| {
            let mut shell = shell::Shell::default();
            shell.terminal_focused = pair.dock.focused(ui.ctx());
            ui.horizontal(|ui| {
                action = shell.top(ui, &[], None, true, false, None, Some(shell::StudyTool::Terminal)).or(action);
            });
            remaining |= ui.input(|i| i.events.iter().any(|event| matches!(event, Event::Key { key: Key::T, pressed: true, .. })));
        }).drop_without_applying_deltas();
        assert!(!remaining, "a bound terminal shortcut must never be forwarded as input");
        action
    };
    assert_eq!(press(&mut pair, false), Some(shell::ShellAction::NewTerminal));
    pair.dock.new_tab(&pair.ctx, &pair.cx)?;
    pair.frame(vec![], false);
    assert!(!pair.dock.focused(&pair.ctx));
    pair.frame(vec![Event::Key {key: Key::PageUp, modifiers: Modifiers::CTRL, physical_key: None, pressed: true, repeat: false}], false);
    assert_eq!(pair.dock.current().id, previous);
    assert!(!pair.dock.focused(&pair.ctx));
    while pair.dock.tabs.len() < 6 { pair.dock.new_tab(&pair.ctx, &pair.cx)?; }
    pair.dock.select(&pair.ctx, 1);
    pair.frame(vec![], false);
    let State::Session(s) = &mut pair.dock.current_mut().state else { unreachable!() };
    s.grid.focus(&pair.ctx);
    pair.frame(vec![], false);
    assert!(pair.dock.new_tab(&pair.ctx, &pair.cx).is_err());
    assert!(pair.dock.focused(&pair.ctx));
    assert_eq!(press(&mut pair, true), None);
    pair.dock.stop();
    pair.until(|dock| !dock.running()).await;
    Ok(())
}

#[tokio::test]
async fn closing_one_cmd_tab_waits_for_confirmation_and_receipt_without_stealing_sibling_focus() -> rd_core::Result<()> {
    let mut pair = Pair::starting()?;
    pair.started().await;
    let first = pair.dock.tabs[0].id;
    pair.dock.request_close(&pair.ctx);
    assert!(pair.dock.current().confirm.is_some() && pair.dock.current().stopping.is_none());
    pair.dock.select(&pair.ctx, 0);
    assert!(pair.dock.tabs[1].confirm.is_none() && pair.dock.tabs[1].running());
    pair.dock.select(&pair.ctx, 1);
    pair.dock.request_close(&pair.ctx);
    pair.dock.current_mut().confirm_stop();
    assert!(pair.dock.current().running() && pair.dock.tabs.len() == 2);
    pair.dock.select(&pair.ctx, 0);
    pair.frame(vec![], false);
    let State::Session(s) = &mut pair.dock.current_mut().state else { unreachable!() };
    s.grid.focus(&pair.ctx);
    pair.until(|dock| dock.tabs.len() == 1).await;
    assert!(pair.dock.focused(&pair.ctx) && pair.dock.current().id == first);
    pair.dock.stop();
    pair.until(|dock| !dock.running()).await;
    Ok(())
}

#[tokio::test]
async fn switching_projects_during_two_launches_keeps_guard_and_discards_old_state() -> rd_core::Result<()> {
    let mut pair = Pair::starting()?;
    let next = pair.cx.add_project("Other".into());
    pair.cx.change_project(next);
    pair.dock.tick(&pair.ctx, &mut pair.cx);
    assert!(pair.dock.running() && pair.dock.tabs.iter().all(|tab| tab.stopping.is_some()));
    assert!(pair.dock.new_tab(&pair.ctx, &pair.cx).is_err());
    pair.until(|dock| !dock.running()).await;
    assert_eq!(pair.dock.tabs.len(), 1);
    assert!(matches!(pair.dock.current().state, State::Idle));
    assert!(pair.dock.current().folder.as_os_str().is_empty());
    assert!(pair.dock.current().error.is_none());
    Ok(())
}
