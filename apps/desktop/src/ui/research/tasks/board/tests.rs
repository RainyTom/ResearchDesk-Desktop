use super::*;
use rd_store::{Store, Table};

#[test]
fn move_edit_and_archive_preserve_the_card_and_its_link_on_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("board");
    let store = Store::open(&data)?;
    let key = "workspace/first";
    let mut card = Card::new(Lane::Next);
    let id = card.id;
    let link = Link::Evidence(EvidenceId::new());
    assert!(storage::apply(&store, key, ChangeCard::Create(card.clone())).is_err());
    card.title = "  Review the baseline  ".into();
    card.link = Some(link);
    let mut saved = storage::apply(&store, key, ChangeCard::Create(card))?;
    assert_eq!(saved[0].title, "Review the baseline");
    let mut edit = saved.remove(0);
    edit.notes = "Check the measurement protocol".into();
    storage::apply(&store, key, ChangeCard::Edit(edit))?;
    storage::apply(&store, key, ChangeCard::Move(id, Lane::Review))?;
    storage::apply(&store, key, ChangeCard::Archive(id, true))?;
    drop(store);
    let store = Store::open(&data)?;
    let cards = storage::apply(&store, key, ChangeCard::Load)?;
    assert!(cards[0].archived);
    assert!(storage::apply(&store, key, ChangeCard::Move(id, Lane::Done)).is_err());
    let restored = storage::apply(&store, key, ChangeCard::Archive(id, false))?;
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].id, id);
    assert_eq!(restored[0].lane, Lane::Review);
    assert!(!restored[0].archived);
    assert_eq!(restored[0].notes, "Check the measurement protocol");
    assert_eq!(restored[0].link, Some(link));
    Ok(())
}

#[test]
fn a_foreign_card_or_session_cannot_become_a_local_task() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("data"))?;
    let mut card = Card::new(Lane::Active);
    card.title = "private".into();
    let id = card.id;
    storage::apply(&store, "w/p", ChangeCard::Create(card))?;
    for other in ["w/q", "other/p"] {
        assert!(storage::apply(&store, other, ChangeCard::Load)?.is_empty());
        assert!(storage::apply(&store, other, ChangeCard::Move(id, Lane::Done)).is_err());
        let copied = store.get::<serde_json::Value>(Table::Session, "w/p", storage::KEY)?.unwrap();
        store.put(Table::Session, other, storage::KEY, &copied)?;
        assert!(storage::apply(&store, other, ChangeCard::Load).is_err());
    }
    assert_eq!(storage::apply(&store, "w/p", ChangeCard::Load)?[0].lane, Lane::Active);
    Ok(())
}

#[test]
fn manual_moves_cannot_approve_disclosure_or_mark_failure_complete() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("data"))?;
    let mut record = Record::new(1, ProjectId::new(), Goal::Ask, "Approval".into());
    record.step(Step::Prepared, "Prepared")?;
    assert_eq!(record.task.stage, Stage::Disclosure);
    assert_eq!(Lane::for_record(&record), Lane::Review);
    let key = "w/p/research";
    let id = record.task.id;
    store.put(Table::Task, key, &id.to_string(), &record)?;
    assert!(storage::apply(&store, "w/p", ChangeCard::Move(id.0, Lane::Done)).is_err());
    let saved = store.get::<Record>(Table::Task, key, &id.to_string())?.unwrap();
    assert_eq!(saved.task.state, TaskState::AwaitingUser);
    assert_eq!(saved.task.stage, Stage::Disclosure);
    for state in [TaskState::Failed, TaskState::Interrupted, TaskState::Cancelled] {
        record.task.state = state;
        assert_ne!(Lane::for_record(&record), Lane::Done);
    }
    Ok(())
}

#[tokio::test]
async fn only_the_explicit_current_project_link_enters_the_chat_draft() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-board-scope-").tempdir()?;
    let mut cx = Desk::new(Store::open(&dir.path().join("data"))?, tokio::runtime::Handle::current())?;
    let first = cx.add_project("One".into());
    let other = cx.add_project("Two".into());
    cx.change_project(first);
    let mut card = Card::new(Lane::Next);
    card.title = "Why?".into();
    card.notes = "Check the methods".into();
    for page in [1, 2] {
        cx.remember(Evidence {
            id: EvidenceId::new(),
            excerpt: format!("excerpt {page}"),
            source: Source::Pdf { sha: Revision::of(b"paper"), page, boxes: vec![] },
            verified: false,
        });
    }
    card.link = Some(Link::Evidence(cx.evidence[1].id));
    let Some(Intent::Ask { query, sources }) = card.question(&cx) else { panic!("no draft") };
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].excerpt, "excerpt 2");
    assert!(query.contains("Check the methods"));
    cx.change_project(other);
    assert!(card.question(&cx).is_none());
    Ok(())
}

#[tokio::test]
async fn dropping_a_receipt_during_a_project_switch_does_not_reorder_writes() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-board-scope-").tempdir()?;
    let mut cx = Desk::new(Store::open(&dir.path().join("db"))?, tokio::runtime::Handle::current())?;
    let first = cx.add_project("A".into());
    let second = cx.add_project("B".into());
    cx.change_project(first);
    let ctx = egui::Context::default();
    let mut board = Kanban { binding: Some((cx.workspace_id, first)), ..Default::default() };
    let mut card = Card::new(Lane::Next);
    card.title = "Only in A".into();
    board.request(&ctx, &cx, ChangeCard::Create(card));
    board = board.reset();
    cx.change_project(second);
    board.poll(&ctx, &cx);
    let writer = board.writer.as_ref().unwrap();
    let other = writer.send(cx.key(), ChangeCard::Load)?;
    cx.change_project(first);
    let original = writer.send(cx.key(), ChangeCard::Load)?;
    assert!(other.await.unwrap()?.is_empty());
    assert_eq!(original.await.unwrap()?[0].title, "Only in A");
    Ok(())
}

#[test]
fn pointer_drag_only_moves_manual_cards_and_leaves_approval_in_place() -> Result<()> {
    use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut card = Card::new(Lane::Next);
    card.title = "Manual".into();
    let mut record = Record::new(1, ProjectId::new(), Goal::Ask, "Question".into());
    record.step(Step::Prepared, "Prepared")?;
    let mut drag = None;
    let mut frame = |events| {
        let mut grid = view::Grid::default();
        ctx.run_ui(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080., 600.))),
            events,
            ..Default::default()
        }, |ui| {
            let cards = std::slice::from_ref(&card);
            grid.show(ui, cards, std::slice::from_ref(&record), None);
            grid.drop_card(ui, &mut drag, cards);
        }).drop_without_applying_deltas();
        grid
    };
    let zones = frame(vec![]).zones;
    let destination = zones[Lane::Done as usize].center_bottom() - vec2(0., 12.);
    let mut drag_from = |lane: Lane| {
        let start = zones[lane as usize].center_top() + vec2(0., 72.);
        let button = |pos, pressed| Event::PointerButton {
            pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(start), button(start, true)]);
        frame(vec![Event::PointerMoved(destination)]);
        frame(vec![button(destination, false)]).event
    };
    assert!(matches!(drag_from(Lane::Next), Some(Interaction::Move(id, Lane::Done)) if id == card.id));
    assert!(!matches!(drag_from(Lane::Review), Some(Interaction::Move(..))));
    assert_eq!(record.task.state, TaskState::AwaitingUser);
    Ok(())
}

#[test]
fn desktop_lanes_fill_the_viewport_and_keep_offscreen_cards_scrollable() {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let cards: Vec<_> = (0..20).map(|n| {
        let mut card = Card::new(Lane::Next);
        card.title = format!("Baseline {n}");
        card
    }).collect();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100., 610.))),
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        let viewport = ui.available_rect_before_wrap();
        let mut grid = view::Grid::default();
        grid.show(ui, &cards, &[], None);
        let mut left = viewport.left();
        for lane in Lane::ALL {
            let zone = grid.zones[lane as usize];
            assert!(zone.width() >= 224.);
            assert!((zone.left() - left).abs() <= 1.);
            assert!((zone.top() - viewport.top()).abs() <= 1.);
            assert!((zone.bottom() - viewport.bottom()).abs() <= 1.);
            assert_eq!(grid.target(zone.center_bottom() - egui::vec2(0., 6.)), Some(lane));
            left = zone.right() + 12.;
        }
        assert!(ui.min_rect().bottom() <= viewport.bottom() + 1.);
    }).drop_without_applying_deltas();
}

#[tokio::test]
async fn card_shortcut_waits_for_ime_commit_and_only_saves_an_enabled_editor() -> Result<()> {
    use egui::{Event, ImeEvent, Key, Modifiers};
    let dir = tempfile::Builder::new().prefix("rd-board-editor-").tempdir()?;
    let cx = Desk::new(Store::open(&dir.path().join("editor"))?, tokio::runtime::Handle::current())?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut editor = Editor { card: Card::new(Lane::Next), new: true, focus_title: true };
    editor.card.title = "Local notes".into();
    let mut frame = |events, enabled| {
        let mut action = None;
        kit::geometry::draw(&ctx, 450., events, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                action = view::editor(ui, &cx, &mut editor).or(action);
            });
        });
        action
    };
    let shortcut = || [true, false].map(|pressed| Event::Key {
        key: Key::Enter, physical_key: None, repeat: false, pressed, modifiers: Modifiers::COMMAND,
    }).to_vec();
    assert_eq!(frame(vec![], true), None);
    let ime = Event::Ime(ImeEvent::Preedit { text: "yi".into(), active_range_chars: None });
    assert_eq!(frame(vec![ime], true), None);
    assert_eq!(frame(shortcut(), true), None);
    let mut commit = shortcut();
    commit.insert(0, Event::Ime(ImeEvent::Commit("一".into())));
    assert_eq!(frame(commit, true), None);
    assert_eq!(frame(shortcut(), true), Some(true));
    assert_eq!(frame(shortcut(), false), None);
    Ok(())
}

#[test]
fn all_lanes_fit_in_one_or_two_rows_when_there_is_room() {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    for (width, columns) in [(290., 1), (450., 2), (900., 4)] {
        let mut board = view::Grid::default();
        kit::geometry::draw(&ctx, width, vec![], |ui| board.show(ui, &[], &[], None));
        let first = board.zones[0];
        assert_eq!(
            board.zones.iter().filter(|zone| zone.top() == first.top()).count(),
            columns,
            "unnecessary vertical scrolling at {width}"
        );
    }
}

#[test]
fn narrow_and_wide_boards_keep_long_titles_and_drop_zones_inside_the_view() {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut manual = Card::new(Lane::Next);
    manual.title = "长标题-without-spaces".repeat(40);
    let records = [Record::new(1, ProjectId::new(), Goal::Ask, "question".repeat(70))];
    for width in [320., 578., 1100.] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 1000.))),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            let right = ui.max_rect().right();
            let mut view = view::Grid::default();
            view.show(ui, std::slice::from_ref(&manual), &records, None);
            assert!(ui.min_rect().right() <= right + 1.);
            for lane in Lane::ALL {
                let target = view.zones[lane as usize];
                assert!(target.width() > 140. && target.right() <= right + 1.);
                assert_eq!(view.target(target.center()), Some(lane));
            }
        }).drop_without_applying_deltas();
    }
}
