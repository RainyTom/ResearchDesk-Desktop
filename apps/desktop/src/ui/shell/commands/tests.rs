use super::{Choice, EvidenceRefusal, Palette};
use crate::{
    desk::{Desk, Intent, PaperInfo},
    ui::{approval, kit::icons, shell::{self, window, Shell, ShellAction}, theme},
};
use egui::{vec2, Context, Event, ImeEvent, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Ui, Vec2};
use rd_core::tr;

type Labels = Vec<(String, Rect)>;

fn draw<T>(
    ctx: &Context,
    size: Vec2,
    events: Vec<Event>,
    mut render: impl FnMut(&mut Ui) -> Option<T>,
) -> (Option<T>, Labels) {
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    let input = RawInput { screen_rect: Some(screen), events, ..Default::default() };
    let mut choice = None;
    let output = ctx.run_ui(input, |ui| choice = render(ui).or(choice.take()));
    let labels = output.shapes.iter().filter_map(|shape| {
        let egui::Shape::Text(text) = &shape.shape else { return None };
        let bounds = text.galley.rect.translate(text.pos.to_vec2());
        (!text.galley.elided && screen.intersect(shape.clip_rect).expand(1.).contains_rect(bounds))
            .then(|| (text.galley.text().to_owned(), bounds))
    }).collect();
    output.drop_without_applying_deltas();
    (choice, labels)
}

fn center(labels: &Labels, name: &str) -> Pos2 {
    labels.iter().find(|(s, _)| s == name)
        .unwrap_or_else(|| panic!("Missing or clipped: {name}; {labels:?}")).1.center()
}

fn click(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![Event::PointerMoved(pos), Event::PointerButton {
        pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
    }]
}

fn key(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key {
        key, pressed, modifiers, physical_key: None, repeat: false,
    }).into()
}

#[test]
fn shortcut_respects_composition_modal_and_the_old_picker() {
    let ctx = Context::default();
    let chord = || key(Key::P, Modifiers::COMMAND | Modifiers::SHIFT);
    let run = |events, modal| draw(&ctx, vec2(720., 480.), events, |ui| {
        let action = shell::keyboard(ui, 0, None);
        if modal {
            egui::Modal::new(egui::Id::unique("review")).show(ui.ctx(), |ui| ui.label("Review"));
        }
        action
    }).0;
    assert_eq!(run(chord(), false), Some(ShellAction::Commands));
    assert_eq!(run(key(Key::P, Modifiers::COMMAND), false), None);
    assert_eq!(run(key(Key::K, Modifiers::COMMAND), false), Some(ShellAction::Search));
    let mut events = chord();
    events.insert(0, Event::Ime(ImeEvent::Commit("文".into())));
    assert_eq!(run(events, false), None);
    run(vec![], true);
    assert_eq!(run(chord(), true), None);
}

#[test]
fn terminal_focus_keeps_session_input_except_the_configured_new_tab_chord() {
    let ctx = Context::default();
    theme::install(&ctx);
    let run = |events| draw(&ctx, vec2(960., 560.), events, |ui| {
        let mut shell = Shell::default();
        shell.terminal_focused = true;
        shell.top(ui, &[], None, true, false, None, Some(shell::StudyTool::Terminal))
    }).0;
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    assert_eq!(run(key(Key::T, ctrl_shift)), Some(ShellAction::NewTerminal));
    for chord in [key(Key::P, ctrl_shift), key(Key::C, Modifiers::CTRL), key(Key::Tab, ctrl_shift), key(Key::PageUp, Modifiers::CTRL)] {
        assert_eq!(run(chord), None);
    }
    shell::shortcuts::Keymap::default().updated(shell::Shortcut::NewTerminal, None).unwrap().install(&ctx);
    assert_eq!(run(key(Key::T, ctrl_shift)), None);
}

fn activity_bar_draw(
    ctx: &Context,
    shell: &mut Shell,
    events: Vec<Event>,
) -> (Option<ShellAction>, Labels) {
    draw(ctx, vec2(820., 510.), events, |ui| {
        window::title_bar(ui, |ui| { shell.top(ui, &[], None, true, false, None, None); });
        egui::Panel::left("activity-bar").exact_size(48.).show(ui, |ui| {
            shell.activity_bar(ui, false)
        }).inner
    })
}

#[test]
fn compact_activity_bar_navigates_without_closing_the_sidebar() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut shell = Shell {
        section: shell::Section::Projects,
        compact_open: true,
        ..Default::default()
    };
    let (_, initial) = activity_bar_draw(&ctx, &mut shell, vec![]);
    let library = center(&initial, shell::Section::Library.glyph());
    activity_bar_draw(&ctx, &mut shell, click(library, true));
    assert_eq!(
        activity_bar_draw(&ctx, &mut shell, click(library, false)).0,
        Some(ShellAction::Navigate(shell::Section::Library))
    );
    assert!(!shell.layout(820.).compact_left, "navigation keeps the sidebar open");
    let (_, labels) = activity_bar_draw(&ctx, &mut shell, vec![]);
    let current = center(&labels, shell::Section::Projects.glyph());
    activity_bar_draw(&ctx, &mut shell, click(current, true));
    activity_bar_draw(&ctx, &mut shell, click(current, false));
    assert!(shell.layout(820.).compact_left, "current icon toggles the sidebar closed");
}

#[test]
fn caption_trigger_keeps_its_own_hit_target_beside_overflowing_tabs() {
    for width in [720., 1440.] {
        let ctx = Context::default();
        theme::install(&ctx);
        let tabs: Vec<_> = (0..15).map(|i| format!("Tab {i}")).collect();
        let run = |events| draw(&ctx, vec2(width, 480.), events, |ui| {
            let mut action = None;
            assert!(!window::title_bar(ui, |ui| {
                action = Shell::default().top(ui, &tabs, Some(0), true, true, None, None);
            }));
            window::resize_edges(ui);
            action
        });
        let (_, labels) = run(vec![]);
        let mut trigger = center(&labels, icons::MAGNIFYING_GLASS);
        if width > 1000. {
            assert!(trigger.x < width / 2. && center(&labels, "Ctrl+Shift+P").x > width / 2.);
            trigger.x = width / 2.;
        }
        for (pos, expected) in [(trigger, ShellAction::Commands), (center(&labels, "Tab 0"), ShellAction::Select(0))] {
            assert_eq!(run(click(pos, true)).0, None);
            let (result, latest) = run(click(pos, false));
            assert_eq!(result, Some(expected), "width {width}, position {pos:?}, current labels {latest:?}");
        }
    }
}

#[test]
fn project_toolstrip_opens_the_clicked_destination_without_moving_the_command_target() {
    use crate::ui::shell::StudyTool;
    let ctx = Context::default();
    theme::install(&ctx);
    let render = |events| draw(&ctx, vec2(1440., 810.), events, |ui| {
        let mut action = None;
        window::title_bar(ui, |ui| {
            let mut open = false;
            action = Shell::default().top(ui, &[], None, true, true, Some(&mut open), Some(StudyTool::Board));
        });
        action
    });
    let (_, labels) = render(vec![]);
    for tool in StudyTool::ALL {
        let pos = center(&labels, tool.icon());
        assert!(pos.x > 720., "the dock must not overlap search");
        assert_eq!(render(click(pos, true)).0, None);
        assert_eq!(render(click(pos, false)).0, Some(ShellAction::Study(tool)));
    }
}

fn dialog(ctx: &Context, palette: &mut Palette, cx: &Desk, tabs: &[String], events: Vec<Event>) -> (Option<Choice>, Labels) {
    draw(ctx, vec2(496., 376.), events, |ui| {
        let outer = approval::modal(ui.ctx(), egui::Id::unique("commands"), true).show(ui.ctx(), |ui| {
            ui.set_width(approval::content_width(ctx, true));
            palette.show(ui, cx, tabs, Some(0))
        });
        let close = outer.should_close();
        outer.inner.or_else(|| close.then_some(Choice::Cancel))
    })
}

#[tokio::test]
async fn narrow_dialog_filters_tabs_reveals_keyboard_selection_and_opens_the_right_tab() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-tabs-").tempdir()?;
    let cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let tabs: Vec<_> = (0..25).map(|i| format!("Document {i}")).collect();
    let mut run = |events| dialog(&ctx, &mut palette, &cx, &tabs, events);
    run(vec![]);
    let (_, labels) = run(vec![]);
    center(&labels, "Esc");
    let group = center(&labels, tr!("Open tabs", "打开的标签"));
    run(click(group, true));
    run(click(group, false));
    let (_, labels) = run(key(Key::ArrowUp, Modifiers::NONE));
    center(&labels, "Document 24");
    run(vec![Event::Text("document 1".into())]);
    run(key(Key::ArrowDown, Modifiers::NONE));
    assert!(matches!(run(key(Key::Enter, Modifiers::NONE)).0, Some(Choice::Shell(ShellAction::Select(10)))));
    Ok(())
}

#[tokio::test]
async fn changing_candidates_and_ime_commit_cannot_submit_an_unseen_paper() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-paper-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    for title in ["Original", "Replacement"] {
        cx.papers.push(PaperInfo {
            id: rd_core::PaperId::new(), title: title.into(), key: "Graph_9".into(),
            bibtex: String::new(), report: None, pdf: None, sha: None, projects: vec![],
        });
    }
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |cx: &Desk, events| dialog(&ctx, &mut palette, cx, &[], events);
    run(&cx, vec![]);
    run(&cx, vec![]);
    run(&cx, vec![Event::Text("graph_9".into())]);
    cx.papers.remove(0);
    assert!(run(&cx, key(Key::Enter, Modifiers::NONE)).0.is_none());
    let mut events = key(Key::Enter, Modifiers::NONE);
    events.insert(0, Event::Ime(ImeEvent::Commit(String::new())));
    assert!(run(&cx, events).0.is_none());
    let item = center(&run(&cx, vec![]).1, "Replacement");
    run(&cx, click(item, true));
    assert!(matches!(run(&cx, click(item, false)).0, Some(Choice::Intent(Intent::Search(s))) if s == "Replacement"));
    assert!(matches!(run(&cx, key(Key::Escape, Modifiers::NONE)).0, Some(Choice::Cancel)));
    Ok(())
}

#[tokio::test]
async fn evidence_search_opens_on_ctrl_enter_without_hits_but_not_plain_enter_or_ime() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-").tempdir()?;
    let cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |events| dialog(&ctx, &mut palette, &cx, &[], events);
    run(vec![]);
    run(vec![]);
    run(vec![Event::Text("  unseen [a+b].*  ".into())]);
    let (_, labels) = run(vec![]);
    center(&labels, "Search evidence");
    center(&labels, "Ctrl+Enter");
    assert!(run(key(Key::Enter, Modifiers::NONE)).0.is_none());
    let mut events = key(Key::Enter, Modifiers::CTRL);
    events.insert(0, Event::Ime(ImeEvent::Commit(String::new())));
    assert!(run(events).0.is_none());
    assert!(matches!(
        run(key(Key::Enter, Modifiers::CTRL)).0,
        Some(Choice::Evidence(query)) if query == "unseen [a+b].*"
    ));
    Ok(())
}

#[tokio::test]
async fn evidence_row_click_opens_the_trimmed_literal_query() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-click-").tempdir()?;
    let cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |events| dialog(&ctx, &mut palette, &cx, &[], events);
    run(vec![]);
    run(vec![]);
    run(vec![Event::Text("  needle phrase ".into())]);
    let item = center(&run(vec![]).1, "Search evidence");
    run(click(item, true));
    assert!(matches!(
        run(click(item, false)).0,
        Some(Choice::Evidence(query)) if query == "needle phrase"
    ));
    Ok(())
}

#[tokio::test]
async fn arrows_and_enter_still_open_existing_papers_before_evidence() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-nav-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    for title in ["Alpha needle", "Beta needle"] {
        cx.papers.push(PaperInfo {
            id: rd_core::PaperId::new(), title: title.into(), key: "Graph_9".into(),
            bibtex: String::new(), report: None, pdf: None, sha: None, projects: vec![],
        });
    }
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |events| dialog(&ctx, &mut palette, &cx, &[], events);
    run(vec![]);
    run(vec![]);
    run(vec![Event::Text("needle".into())]);
    run(key(Key::ArrowDown, Modifiers::NONE));
    assert!(matches!(
        run(key(Key::Enter, Modifiers::NONE)).0,
        Some(Choice::Intent(Intent::Search(title))) if title == "Beta needle"
    ));
    run(key(Key::ArrowDown, Modifiers::NONE));
    assert!(run(key(Key::Enter, Modifiers::NONE)).0.is_none());
    assert!(matches!(
        run(key(Key::Enter, Modifiers::CTRL)).0,
        Some(Choice::Evidence(query)) if query == "needle"
    ));
    Ok(())
}

#[tokio::test]
async fn evidence_search_is_suppressed_for_empty_and_whitespace_queries() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-empty-").tempdir()?;
    let cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |events| dialog(&ctx, &mut palette, &cx, &[], events);
    run(vec![]);
    assert!(run(key(Key::Enter, Modifiers::CTRL)).0.is_none());
    run(vec![Event::Text("   ".into())]);
    let (_, labels) = run(vec![]);
    assert!(!labels.iter().any(|(text, _)| text.as_str() == "Search evidence"));
    assert!(run(key(Key::Enter, Modifiers::CTRL)).0.is_none());
    Ok(())
}

#[tokio::test]
async fn evidence_search_follows_tab_groups_without_tab_submiting_it() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-group-").tempdir()?;
    let cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |events| dialog(&ctx, &mut palette, &cx, &[], events);
    run(vec![]);
    run(vec![]);
    run(vec![Event::Text("needle".into())]);
    let (tabbed, labels) = run(key(Key::Tab, Modifiers::NONE));
    assert!(tabbed.is_none());
    assert!(!labels.iter().any(|(text, _)| text.as_str() == "Search evidence"));
    assert!(run(key(Key::Enter, Modifiers::CTRL)).0.is_none());
    run(key(Key::Tab, Modifiers::NONE));
    center(&run(vec![]).1, "Search evidence");
    assert!(matches!(
        run(key(Key::Enter, Modifiers::CTRL)).0,
        Some(Choice::Evidence(query)) if query == "needle"
    ));
    Ok(())
}

#[tokio::test]
async fn refused_evidence_keeps_the_query_and_notice_until_next_input() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-refused-").tempdir()?;
    let cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let run = |palette: &mut Palette, events| dialog(&ctx, palette, &cx, &[], events);
    run(&mut palette, vec![]);
    run(&mut palette, vec![]);
    run(&mut palette, vec![Event::Text("needle phrase".into())]);
    palette.refuse_evidence(EvidenceRefusal::Review);
    let (_, labels) = run(&mut palette, vec![]);
    assert!(
        labels.iter().any(|(text, _)| text.contains(EvidenceRefusal::Review.message())),
        "inline refusal missing: {labels:?}"
    );
    // The retained query is still the one a retry submits.
    assert!(matches!(
        run(&mut palette, key(Key::Enter, Modifiers::CTRL)).0,
        Some(Choice::Evidence(query)) if query == "needle phrase"
    ));
    // The next input clears the notice; the query survives it too.
    run(&mut palette, vec![Event::Text("x".into())]);
    let (_, labels) = run(&mut palette, vec![]);
    assert!(!labels.iter().any(|(text, _)| text.contains(EvidenceRefusal::Review.message())));
    assert!(matches!(
        run(&mut palette, key(Key::Enter, Modifiers::CTRL)).0,
        Some(Choice::Evidence(query)) if query == "needle phrasex"
    ));
    Ok(())
}

#[tokio::test]
async fn evidence_search_is_cancelled_when_the_scope_changes() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-command-evidence-scope-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let ctx = Context::default();
    theme::install(&ctx);
    let mut palette = Palette::default();
    let mut run = |cx: &Desk, events| dialog(&ctx, &mut palette, cx, &[], events);
    run(&cx, vec![]);
    run(&cx, vec![Event::Text("needle".into())]);
    cx.project_id = rd_core::ProjectId::new();
    assert!(matches!(run(&cx, key(Key::Enter, Modifiers::CTRL)).0, Some(Choice::Cancel)));
    Ok(())
}
