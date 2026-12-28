use super::*;
use egui::{Context, Pos2, RawInput, Rect, vec2};
use rd_core::Rect10000;

#[test]
fn split_direction_reserves_space_for_both_reading_and_typing() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    for (w, h, mode, horizontal) in [(1130., 780., None, true), (610., 760., None, false), (1150., 850., Some(false), false), (720., 470., Some(true), true)] {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
        let mut pair = Rect::NOTHING;
        let mut talk = Rect::NOTHING;
        let active = columns(mode, screen.size());
        assert_eq!(active, horizontal);
        ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            reserve(ui, active, |ui| {
                pair = ui.max_rect();
                strip::header(ui, "A scientific paper with a long name", false, active, true, true);
            });
            talk = ui.available_rect_before_wrap();
        }).drop_without_applying_deltas();
        for rect in [talk, pair] {
            assert!(screen.expand(1.).contains_rect(rect) && rect.width() >= 230. && rect.height() > 165., "{rect:?} outside {screen:?}");
        }
        if active { assert!(talk.right() <= pair.left()); } else { assert!(talk.bottom() <= pair.top()); }
    }
}

#[test]
fn both_dividers_follow_pointer_drags_and_keep_their_size_while_loading() {
    use egui::{Event, Modifiers, PointerButton};
    for horizontal in [true, false] {
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1150., 844.));
        let frame = |events: Vec<Event>| {
            let mut free = Rect::NOTHING;
            ctx.run_ui(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                reserve(ui, horizontal, |ui| { ui.spinner(); });
                free = ui.available_rect_before_wrap();
                egui::CentralPanel::default().show(ui, |ui| { ui.label("Conversation"); });
            }).drop_without_applying_deltas();
            if horizontal { free.right_center() } else { free.center_bottom() }
        };
        let start = frame(vec![]);
        let axis = if horizontal { 0 } else { 1 };
        let available = screen.size()[axis];
        assert!(start[axis] >= available * 0.45 && start[axis] <= available * 0.65, "{start:?}");
        let mut end = start;
        end[axis] -= 80.;
        let button = |pos, pressed| Event::PointerButton {
            pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(start)]);
        frame(vec![button(start, true)]);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![button(end, false)]);
        let retained = frame(vec![]);
        assert!((retained[axis] - end[axis]).abs() < 2., "wanted {end:?}, got {retained:?}");
    }
}

#[tokio::test]
async fn source_history_never_replaces_a_document_tab_or_crosses_projects() -> rd_core::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-paired-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&tmp.path().join("state"))?, tokio::runtime::Handle::current())?;
    let first = cx.add_project("Origin".into());
    let second = cx.add_project("Other".into());
    cx.change_project(first);
    cx.queue.clear();
    let rev = Revision::of(b"pdf");
    let src = |page| Source::Pdf { sha:rev, page, boxes:vec![Rect10000([10, 10, 510, 82])] };
    let mut view = Workspace::default();
    for n in 1..=2 {
        cx.pair_source(src(n), "example", None, false);
        let Some(Intent::PairSource(request)) = cx.queue.pop_front() else { panic!("navigated away from chat"); };
        view.open(&mut cx, Host::Library, *request);
    }
    assert_eq!(view.current().unwrap().source, src(2));
    view.select(&mut cx, 0);
    assert_eq!(view.current().unwrap().source, src(1));
    assert!(cx.queue.is_empty());
    assert!(!view.visible(&cx, Some(Host::Project(TaskId::new()))));
    cx.change_project(second);
    assert!(!view.visible(&cx, Some(Host::Library)));
    assert!(cx.paired.is_none());
    Ok(())
}

#[tokio::test]
async fn one_library_mention_can_open_only_its_exact_version_in_the_originating_thread() -> rd_core::Result<()> {
    use crate::flow::library::references::{Domain, References};
    let temp = tempfile::Builder::new().prefix("rd-mention-pair-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(&temp.path().join("data"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Lab".into());
    cx.change_project(project);
    cx.queue.clear();
    let sha = Revision::of(b"one edition");
    let id = rd_core::PaperId::new();
    cx.papers.push(crate::desk::PaperInfo {
        id, title: "Shared paper".into(), key: "Shared".into(), projects: vec![], sha: Some(sha),
        pdf: None, report: None, bibtex: String::new(),
    });
    let thread = TaskId::new();
    let mut refs = References::default();
    assert!(refs.bind_paper(&cx, Domain::Library, id));
    let source = Source::Pdf { sha, page: 1, boxes: vec![] };
    cx.pair_reference(source, "excerpt", None, thread, &refs);
    let Some(Intent::PairSource(r)) = cx.queue.pop_front() else { panic!("no paired source") };
    let mut view = Workspace::default();
    view.open(&mut cx, Host::Project(TaskId::new()), *r.clone());
    assert!(view.current().is_none());
    view.open(&mut cx, Host::Project(thread), *r);
    assert!(view.visible(&cx, Some(Host::Project(thread))));
    assert!(cx.papers[0].projects.is_empty());
    cx.papers[0].sha = Some(Revision::of(b"new edition"));
    assert!(!view.visible(&cx, Some(Host::Project(thread))));
    Ok(())
}

#[test]
fn an_outdated_markdown_span_is_not_retargeted_by_text() {
    let text = "# Intro\r\nSecond line\r\nThird line\r\n";
    let lines = LineSpan { start: 2, end: 3 };
    assert!(note::excerpt_matches(text, lines, "Second line\nThird line"));
    assert!(!note::excerpt_matches(text, LineSpan { start: 1, end: 2 }, "Second line\nThird line"));
    assert!(!note::excerpt_matches(text, lines, "Second line"));
    assert!(!note::excerpt_matches(text, LineSpan { start: 2, end: 8 }, "Second line\nThird line"));
}
