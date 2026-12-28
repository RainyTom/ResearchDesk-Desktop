use super::*;
use crate::desk::PaperInfo;
use rd_core::{Evidence, Rect10000, Revision, Source};
use rd_store::Store;

fn idea(text: &str) -> Content {
    Content::Idea(text.to_owned())
}

#[tokio::test]
async fn switching_back_loads_the_last_queued_snapshot_even_when_receipts_were_dropped() {
    let dir = tempfile::Builder::new().prefix("rd-canvas-scope-").tempdir().unwrap();
    let store = Store::open(&dir.path().join("canvas")).unwrap();
    let cx = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
    let queue = Journal::start(&cx, &egui::Context::default());
    let mut a = Book::new("workspace/a");
    let id = a.insert(idea("first"), [0., 0.]);
    drop(queue.push(Request::Save(a.clone())).unwrap());
    a.edit(id, "second".into());
    drop(queue.push(Request::Save(a)).unwrap());
    let b = queue.push(Request::Load("workspace/b".into())).unwrap();
    let back = queue.push(Request::Load("workspace/a".into())).unwrap();
    assert!(b.await.unwrap().unwrap().unwrap().map.cards.is_empty());
    let restored = back.await.unwrap().unwrap().unwrap();
    assert_eq!(restored.map.cards[&id].content.text(), "second");
}

#[test]
fn links_are_undirected_and_removing_a_card_never_retargets_an_edge() {
    let mut book = Book::new("w/p");
    let a = book.insert(idea("a"), [0., 0.]);
    let b = book.insert(idea("b"), [260., 0.]);
    let c = book.insert(idea("c"), [520., 0.]);
    book.toggle(a, a);
    book.toggle(a, 999);
    assert!(book.map.links.is_empty());
    book.toggle(b, a);
    assert!(book.map.connected(a, b));
    book.toggle(a, b);
    assert!(book.map.links.is_empty());
    book.toggle(a, b);
    book.toggle(b, c);
    book.toggle(a, c);
    book.remove(b);
    assert_eq!(book.map.links.iter().copied().collect::<Vec<_>>(), [(a, c)]);
    book.swap_previous();
    assert_eq!(book.map.cards[&b].content.text(), "b");
    assert!(book.map.connected(b, a) && book.map.connected(c, b));
}

#[test]
fn reload_preserves_exact_boxes_and_previous_text_but_never_adopts_another_scope() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("canvas")).unwrap();
    let mut book = Book::new("w/a");
    let source = Source::Pdf {
        sha: Revision::of(b"first edition"),
        page: 7,
        boxes: vec![Rect10000([123, 345, 456, 678])],
    };
    let pin = book.insert(
        Content::Evidence(Evidence {
            id: Default::default(),
            source: source.clone(),
            excerpt: "r = 5".into(),
            verified: false,
        }),
        [40., -12.],
    );
    let note = book.insert(idea("before"), [-300., 80.]);
    book.toggle(note, pin);
    book.edit(note, "after".into());
    book.save(&store).unwrap();
    let mut restored = Book::load(&store, "w/a").unwrap();
    assert_eq!(restored.map.cards[&pin].content.anchor(), Some(source));
    assert_eq!(restored.map.cards[&pin].at, [40., -12.]);
    assert!(restored.map.connected(pin, note));
    assert_eq!(restored.map.cards[&note].content.text(), "after");
    restored.swap_previous();
    assert_eq!(restored.map.cards[&note].content.text(), "before");
    assert!(Book::load(&store, "w/b").unwrap().map.cards.is_empty());
    store
        .put(rd_store::Table::Session, "w/b", session::KEY, &book)
        .unwrap();
    assert!(Book::load(&store, "w/b").is_err());
}

#[test]
fn paper_picker_filters_by_membership_and_pins_the_chosen_revision() {
    let p = ProjectId::new();
    let q = ProjectId::new();
    let sha = Revision::of(b"pinned");
    let mut paper = PaperInfo {
        id: Default::default(),
        title: "图检索".into(),
        key: String::new(),
        bibtex: String::new(),
        report: None,
        pdf: None,
        sha: Some(sha),
        projects: vec![q],
    };
    assert!(Content::paper(&paper, p).is_none());
    paper.projects.push(p);
    let saved = Content::paper(&paper, p).unwrap();
    paper.sha = Some(Revision::of(b"different edition"));
    assert_eq!(
        saved.anchor(),
        Some(Source::Pdf {
            sha,
            page: 1,
            boxes: vec![]
        })
    );
    paper.sha = None;
    assert_eq!(Content::paper(&paper, p).unwrap().anchor(), None);
}

#[tokio::test]
async fn wide_source_picker_preserves_the_end_of_a_narrow_excerpt() {
    let dir = tempfile::Builder::new().prefix("rd-canvas-picker-").tempdir().unwrap();
    let store = Store::open(&dir.path().join("canvas")).unwrap();
    let mut cx = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
    let source = Source::Pdf { sha: Revision::of(b"test"), page: 1, boxes: vec![] };
    let excerpt = format!("{} end", "i".repeat(150));
    let label = format!("{}  ·  {excerpt}", model::location(&source));
    cx.evidence.push(Evidence { id: Default::default(), source, excerpt, verified: false });
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let mut picker = Picker::default();
    let scene = kit::geometry::draw(&ctx, 900., vec![], |ui| {
        picker.show(ui, &cx);
    });
    scene.full_text(&label);
}

#[test]
fn zoom_keeps_the_world_point_under_the_cursor_and_fit_includes_every_card() {
    let mut view = View::default();
    let area = Rect::from_min_size(egui::pos2(12., 40.), vec2(320., 320.));
    let cursor = egui::pos2(110., 85.);
    let at = view.world(area, cursor);
    view.zoom_at(area, cursor, 1.5);
    assert!(view.screen(area, at).distance(cursor) < 0.01);
    let mut book = Book::new("w/p");
    book.insert(idea("left"), [-1200., 0.]);
    book.insert(idea("right"), [1500., 1000.]);
    view.fit(area, &book.map);
    for node in book.map.cards.values() {
        assert!(area.contains_rect(view.rect(area, node.at)));
    }
}
