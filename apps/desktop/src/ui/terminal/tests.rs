use super::*;
use crate::flow::lab::Binding;
use rd_store::Table;
use egui::{Event, ImeEvent, Key, Modifiers, RawInput};

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, modifiers, physical_key: None, pressed: true, repeat: false }
}

fn frame(ctx: &egui::Context, grid: &mut Grid, events: Vec<Event>, active: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640., 200.))),
        events,
        ..Default::default()
    };
    let out = ctx.run_ui(input, |ui| {
        bytes.extend(grid.show(ui, active));
    });
    out.drop_without_applying_deltas();
    bytes
}

#[test]
fn terminal_only_routes_keys_to_the_focused_live_grid() {
    let ctx = egui::Context::default();
    let mut grid = Grid::new((8, 70));
    let text = || Event::Text("echo 图".into());
    assert!(frame(&ctx, &mut grid, vec![text()], true).is_empty());
    grid.focus(&ctx);
    frame(&ctx, &mut grid, vec![], true);
    assert_eq!(frame(&ctx, &mut grid, vec![text(), key(Key::ArrowLeft, Modifiers::NONE),
        key(Key::Backspace, Modifiers::NONE), key(Key::Enter, Modifiers::NONE), Event::Copy,
        key(Key::D, Modifiers::CTRL)], true), "echo 图\x1b[D\x7f\r\x03\x04".as_bytes());
    assert!(frame(&ctx, &mut grid, vec![text(), Event::Paste("bad".into())], false).is_empty());
    ctx.memory_mut(|m| m.request_focus(egui::Id::unique("other-editor")));
    assert!(frame(&ctx, &mut grid, vec![text()], true).is_empty());
}

#[test]
fn traversing_to_a_terminal_never_arms_stdin_and_ctrl_tab_is_not_a_shell_tab() {
    let ctx = Context::default();
    let mut grid = Grid::new((8, 70));
    ctx.memory_mut(|m| m.request_focus(grid.id));
    frame(&ctx, &mut grid, vec![], true);
    assert!(frame(&ctx, &mut grid, vec![Event::Text("stray".into())], true).is_empty());
    grid.focus(&ctx);
    frame(&ctx, &mut grid, vec![], true);
    let switch = vec![key(Key::Tab, Modifiers::CTRL), Event::Paste("not a command".into())];
    assert!(frame(&ctx, &mut grid, switch, true).is_empty());
    assert!(!grid.focused(&ctx));
    assert!(frame(&ctx, &mut grid, vec![key(Key::Enter, Modifiers::NONE)], true).is_empty());
}

#[test]
fn copying_a_reverse_drag_preserves_wide_cells_and_never_interrupts_moving_output() {
    let ctx = Context::default();
    let mut grid = Grid::new((8, 70));
    grid.focus(&ctx);
    frame(&ctx, &mut grid, vec![], true);
    grid.parser.process("x图a\r\n123".as_bytes());
    grid.select((1, 1), (0, 2));
    grid.parser.process(b"\x1b[2J");
    assert_eq!(grid.copy_text(), "图a\n12");
    assert!(frame(&ctx, &mut grid, vec![Event::Copy, key(Key::C, Modifiers::CTRL)], true).is_empty());
    assert!(frame(&ctx, &mut grid, vec![key(Key::Escape, Modifiers::NONE)], true).is_empty());
    assert_eq!(frame(&ctx, &mut grid, vec![Event::Copy], true), vec![3]);
}

#[test]
fn clearing_the_view_releases_frozen_text_without_resetting_terminal_input_modes() {
    let mut grid = Grid::new((4, 24));
    grid.parser.process(b"\x1b[?2004h\x1b[?1hfirst visible");
    grid.select((0, 0), (0, 4));
    grid.clear_screen();
    assert!(!grid.selected() && grid.copy_text().trim().is_empty());
    assert!(grid.parser.screen().bracketed_paste());
    assert!(grid.parser.screen().application_cursor());
    grid.parser.process(b"\rnext");
    assert_eq!(grid.copy_text().trim(), "next");
}

#[test]
fn reselecting_frozen_output_does_not_copy_a_later_redraw() {
    let mut grid = Grid::new((4, 24));
    grid.parser.process(b"first visible");
    grid.select((0, 0), (0, 4));
    assert_eq!(grid.copy_text(), "first");
    grid.parser.process(b"\rnewer content");
    grid.select((0, 12), (0, 6));
    assert_eq!(grid.copy_text(), "visible");
    grid.clear_selection();
    grid.select((0, 6), (0, 12));
    assert_eq!(grid.copy_text(), "content");
}

#[test]
fn zoom_and_follow_are_local_and_a_blocked_grid_cannot_send_input() {
    let ctx = Context::default();
    let mut grid = Grid::new((8, 70));
    grid.focus(&ctx);
    frame(&ctx, &mut grid, vec![], true);
    grid.parser.process(b"line\r\n".repeat(30).as_slice());
    let keys = vec![key(Key::Plus, Modifiers::CTRL), key(Key::PageUp, Modifiers::SHIFT)];
    assert!(frame(&ctx, &mut grid, keys, true).is_empty());
    assert!(grid.zoom > 0 && grid.parser.screen().scrollback() > 0);
    let keys = vec![key(Key::Num0, Modifiers::CTRL), key(Key::End, Modifiers::SHIFT)];
    assert!(frame(&ctx, &mut grid, keys, true).is_empty());
    assert_eq!((grid.zoom, grid.parser.screen().scrollback()), (0, 0));
    let input = RawInput {
        events: vec![Event::Paste("echo blocked\n".into()), Event::Copy],
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        ui.disable();
        assert!(grid.show(ui, true).is_empty());
    }).drop_without_applying_deltas();
    assert!(grid.review.is_none() && !ctx.memory(|m| m.has_focus(grid.id)));
}

#[test]
fn modal_blocks_keyboard_paste_even_when_terminal_was_focused() {
    let ctx = Context::default();
    let mut grid = Grid::new((8, 70));
    grid.focus(&ctx);
    frame(&ctx, &mut grid, vec![], true);
    for events in [vec![], vec![Event::Paste("echo blocked\n".into()), key(Key::Enter, Modifiers::NONE)]] {
        ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
            egui::Modal::new(egui::Id::unique("blocking-approval")).show(ui.ctx(), |ui| { ui.label("Review"); });
            assert!(grid.show(ui, true).is_empty());
        }).drop_without_applying_deltas();
    }
    assert!(grid.review.is_none());
}

fn installation() -> Installation {
    Installation {
        kind: Harness::Omp,
        program: rd_platform::agents::Program { exe: r"C:\qa\omp.exe".into(), script: None },
        models: vec!["first".into()],
        default_model: None,
        config: None,
        profile: Default::default(),
        environment: vec![],
    }
}

#[test]
fn terminal_profile_tolerates_model_refresh_but_not_retargeting() {
    let mut item = installation();
    let profile = Profile::local(item.clone());
    item.models.push("another".into());
    item.default_model = Some("another".into());
    assert!(profile.matches_item(&item));
    item.profile.insert("PI_CONFIG_DIR".into(), "other".into());
    assert!(!profile.matches_item(&item));
    item.profile.clear();
    item.program.script = Some(r"C:\qa\other.js".into());
    assert!(!profile.matches_item(&item));
    item.program.script = None;
    item.kind = Harness::Dsh;
    assert!(!profile.matches_item(&item));
}

#[test]
fn composition_enter_does_not_run_the_command_and_multiline_paste_waits_for_review() {
    let ctx = egui::Context::default();
    let mut grid = Grid::new((8, 70));
    grid.focus(&ctx);
    frame(&ctx, &mut grid, vec![], true);
    let enter = || key(Key::Enter, Modifiers::NONE);
    let preedit = ImeEvent::Preedit { text: "shi".into(), active_range_chars: None };
    assert!(frame(&ctx, &mut grid, vec![Event::Ime(preedit), enter()], true).is_empty());
    let commit = Event::Ime(ImeEvent::Commit("试".into()));
    assert_eq!(frame(&ctx, &mut grid, vec![commit, enter()], true), "试".as_bytes());
    grid.parser.process(b"\x1b[?2004h");
    let paste = |s: &str| Event::Paste(s.into());
    assert_eq!(frame(&ctx, &mut grid, vec![paste("dir")], true), b"\x1b[200~dir\x1b[201~");
    assert!(frame(&ctx, &mut grid, vec![paste("echo ok\r\necho two\n"), enter()], true).is_empty());
    assert_eq!(grid.review.as_deref(), Some("echo ok\necho two\n"));
    assert!(frame(&ctx, &mut grid, vec![enter()], true).is_empty());
    assert_eq!(grid.approve_paste(), b"\x1b[200~echo ok\recho two\r\x1b[201~");
    assert!(grid.review.is_none());
    assert!(frame(&ctx, &mut grid, vec![paste("bad\x1b[201~")], true).is_empty());
    assert!(grid.review.is_none());
}

#[tokio::test]
async fn terminal_rechecks_saved_project_and_checkout_before_launch_and_forgets_old_output() -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-terminal-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Project A".into());
    cx.change_project(project);
    let dir = tmp.path().join("代码");
    std::fs::create_dir(&dir)?;
    let membership = |cx: &Desk, prefs: &Project, path: &std::path::Path| {
        launch::Grant::capture(cx, prefs, path)?.verify()
    };
    let mut prefs = Project::default();
    prefs.locations.root = dir.clone();
    assert!(membership(&cx, &prefs, &dir).is_err());
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    membership(&cx, &prefs, &dir)?;
    prefs.locations.root.clear();
    assert!(membership(&cx, &prefs, &dir).is_err());
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    let binding = Binding::selected(dir.clone());
    cx.project_roots.push((binding.id, dir.clone()));
    assert!(membership(&cx, &prefs, &dir).is_err());
    prefs.locations.root = dir.clone();
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    // A saved location with the same path does not authorize a missing or replaced checkout.
    assert!(membership(&cx, &prefs, &dir).is_err());
    cx.store.put(Table::Root, &cx.key(), &binding.id.to_string(), &binding)?;
    membership(&cx, &prefs, &dir)?;
    cx.project_roots.clear();
    assert!(membership(&cx, &prefs, &dir).is_err());
    let ctx = egui::Context::default();
    let mut dock = Dock::default();
    dock.tick(&ctx, &mut cx);
    dock.current_mut().folder = dir;
    dock.current_mut().error = Some("private session message".into());
    let next = cx.add_project("Project B".into());
    cx.change_project(next);
    dock.tick(&ctx, &mut cx);
    assert!(dock.current().folder.as_os_str().is_empty() && dock.current().error.is_none());
    Ok(())
}

#[tokio::test]
async fn a_hidden_terminal_drains_until_explicit_stop_and_rejects_unapproved_profiles() -> rd_core::Result<()> {
    hidden_session(Shutdown::Manual).await
}

#[tokio::test]
async fn revocation_during_launch_keeps_the_worker_until_its_receipt() -> rd_core::Result<()> {
    hidden_session(Shutdown::RevokeLaunch).await
}

#[tokio::test]
async fn revocation_in_a_hidden_session_stops_the_process_and_keeps_its_receipt() -> rd_core::Result<()> {
    hidden_session(Shutdown::RevokeSession).await
}

enum Shutdown { Manual, RevokeLaunch, RevokeSession }

async fn hidden_session(shutdown: Shutdown) -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-terminal-hidden-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Hidden".into());
    cx.change_project(project);
    let mut prefs = Project::default();
    prefs.locations.root = tmp.path().join("checkout");
    let folder = &prefs.locations.root;
    std::fs::create_dir(folder)?;
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    let ctx = Context::default();
    let mut dock = Dock::default();
    dock.tick(&ctx, &mut cx);
    let plan = TerminalPlan::prepare_checked(&cx.roots, cx.scope(), folder, None)?;
    dock.current_mut().state = launch::start(&cx, &prefs, folder, &Profile::Cmd, plan, (8, 80), &ctx)?;
    // The host calls tick, but not show, while the panel is hidden.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        if !matches!(shutdown, Shutdown::RevokeLaunch) {
            while matches!(dock.current().state, State::Working(_)) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                dock.tick(&ctx, &mut cx);
            }
            assert!(dock.running() && !dock.focused(&ctx), "{:?}", dock.current().error);
            assert!(dock.choose_harness(&ctx, &cx, installation()).is_err());
            assert!(dock.running() && dock.current().stopping.is_none());
        }
        if matches!(shutdown, Shutdown::Manual) {
            dock.stop();
        } else {
            // Exercise the lifecycle with a real, isolated system PTY instead of running a user's CLI.
            // Its dock now holds an installation no longer present in the enabled catalog.
            dock.current_mut().profile = Profile::local(installation());
            dock.new_tab(&ctx, &cx).expect("open another setup without replacing the monitored process");
            cx.status_line.clear();
            dock.tick(&ctx, &mut cx);
            assert!(cx.status_line.contains(Harness::Omp.name()));
            assert!(!dock.focused(&ctx));
            if matches!(shutdown, Shutdown::RevokeLaunch) {
                // The current-thread runtime has not yet yielded to the launch worker.
                assert!(dock.tabs[0].stopping.is_some() && dock.running());
            }
        }
        while dock.running() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            dock.tick(&ctx, &mut cx);
        }
        assert!(dock.tabs[0].stopping.is_none());
        match &dock.tabs[0].state {
            State::Session(session) => assert!(!session.accepts_input()),
            State::Idle if matches!(shutdown, Shutdown::RevokeLaunch) => assert!(dock.tabs[0].error.is_some()),
            _ => panic!("lost the terminal shutdown receipt"),
        }
    }).await.expect("hidden terminal failed to start or stop");
    Ok(())
}

#[tokio::test]
async fn stopping_a_launch_keeps_the_close_guard_until_the_worker_finishes() -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-terminal-cancel-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Stopping".into());
    cx.change_project(project);
    let mut prefs = Project::default();
    prefs.locations.root = tmp.path().join("checkout");
    std::fs::create_dir(&prefs.locations.root)?;
    let ctx = Context::default();
    let mut dock = Dock::default();
    dock.tick(&ctx, &mut cx);
    let folder = &prefs.locations.root;
    let plan = TerminalPlan::prepare_checked(&cx.roots, cx.scope(), folder, None)?;
    assert!(dock.choose_harness(&ctx, &cx, installation()).is_err());
    assert!(matches!(dock.current().profile, Profile::Cmd) && !dock.running());
    assert!(launch::start(&cx, &prefs, folder, &Profile::PowerShell, plan, (8, 80), &ctx).is_err());
    let plan = TerminalPlan::prepare_checked(&cx.roots, cx.scope(), folder, None)?;
    // No persisted grant; neither this failed preflight nor cancellation may start a shell.
    let done = std::sync::Arc::new(tokio::sync::Notify::new());
    let wake = done.clone();
    ctx.set_repaint_observer(move |_| wake.notify_one());
    dock.current_mut().state = launch::start(&cx, &prefs, folder, &Profile::Cmd, plan, (8, 80), &ctx)?;
    assert!(dock.choose_harness(&ctx, &cx, installation()).is_err());
    assert!(dock.running() && dock.current().stopping.is_none());
    dock.stop();
    assert!(dock.running() && !dock.focused(&ctx));
    tokio::time::timeout(std::time::Duration::from_secs(3), done.notified()).await.expect("worker did not signal");
    dock.tick(&ctx, &mut cx);
    assert!(!dock.running());
    Ok(())
}

#[tokio::test]
async fn narrow_setup_keeps_launch_and_profile_management_visible() -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-terminal-layout-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Terminal".into());
    cx.change_project(project);
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut dock = Dock::default();
    dock.tick(&ctx, &mut cx);
    dock.current_mut().profile = Profile::PowerShell;
    let prefs = Project::default();
    for width in [290., 450., 900.] {
        let scene = kit::geometry::draw(&ctx, width, vec![], |ui| {
            dock.show(ui, &mut cx, &prefs);
        });
        let start = scene.full_text(tr!("Start terminal", "启动终端"));
        let manage = scene.full_text(tr!("Manage Harnesses", "管理 Harness"));
        assert!(!start.intersects(manage));
        scene.full_text("Windows PowerShell");
    }
    Ok(())
}

#[tokio::test]
async fn terminal_tab_limit_refuses_replacement_and_last_close_resets_setup() -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-terminal-tabs-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    let mut dock = Dock::default();
    let project = cx.add_project("Profiles".into());
    cx.change_project(project);
    dock.tick(&ctx, &mut cx);
    for _ in 1..6 {
        dock.current_mut().profile = Profile::PowerShell;
        dock.new_tab(&ctx, &cx)?;
        assert!(matches!(dock.current().profile, Profile::Cmd));
        assert!(!dock.running());
    }
    let last = dock.current().id;
    assert!(dock.new_tab(&ctx, &cx).is_err());
    assert_eq!(dock.current().id, last);
    dock.request_close(&ctx);
    assert!(matches!(dock.current().profile, Profile::PowerShell));
    dock.new_tab(&ctx, &cx)?;
    assert_ne!(dock.current().id, last);
    for _ in 0..6 { dock.request_close(&ctx); }
    assert_eq!(dock.tabs.len(), 1);
    assert!(matches!(dock.current().profile, Profile::Cmd));
    assert!(dock.current().folder.as_os_str().is_empty());
    Ok(())
}
