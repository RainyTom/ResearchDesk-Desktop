use super::*;
use crate::flow::library::{
    bibliography::{Passage, Reference},
    relations::Index,
};
use egui::{Context, Event, Modifiers, PointerButton, RawInput, Rect, Vec2, pos2, vec2};
use rd_library::{Catalog, Paper};

fn article(name: &str, year: &str) -> Paper {
    let mut p = Paper::default();
    p.id = PaperId::new();
    p.meta.title = name.to_string();
    p.meta.year = year.to_string();
    p
}

fn bookshelf() -> Arc<Catalog> {
    Arc::new(Catalog {
        papers: vec![
            article("Alpha", "2016"),
            article("Beta", "2018"),
            article("Gamma", "2021"),
            article("Delta", ""),
            article("Isolated", "2003"),
        ],
        ..Default::default()
    })
}

fn network(book: &Arc<Catalog>) -> Network {
    let references = [(1, 0), (2, 1), (3, 2)]
        .into_iter()
        .map(|(citing, cited)| Reference {
            citing,
            cited,
            page: 4,
            matched: "Bibliography entry".into(),
            passage: None,
        })
        .collect();
    Network::new(
        book,
        &Index::build(book),
        Arc::new(references),
        Arc::default(),
        rd_core::RootId::new(),
    )
}

#[test]
#[ignore = "Set RD_GRAPH_PUBLIC to a folder containing the public HNSW and ACORN PDFs; uses bundled PDFium"]
fn original_acorn_references_resolve_hnsw_on_the_printed_page() -> anyhow::Result<()> {
    use crate::flow::library::bibliography;
    use tokio_util::sync::CancellationToken;
    let root =
        std::path::PathBuf::from(std::env::var_os("RD_GRAPH_PUBLIC").expect("select public PDFs"));
    let mut hnsw = article(
        "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs",
        "2016",
    );
    hnsw.meta.arxiv = "1603.09320".into();
    hnsw.meta.scheme_name = "HNSW".into();
    let mut acorn = article(
        "ACORN: Performant and Predicate-Agnostic Search Over Vector Embeddings and Structured Data",
        "2024",
    );
    acorn.meta.arxiv = "2403.04871".into();
    acorn.meta.scheme_name = "ACORN".into();
    let dir = tempfile::tempdir()?;
    let store = rd_store::Store::open(dir.path())?;
    let worker = rd_reader::PdfWorker::new()?;
    let scope = "public/library/search-v2";
    for (p, name, sha) in [
        (
            &mut hnsw,
            "HNSW.pdf",
            "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8",
        ),
        (
            &mut acorn,
            "ACORN.pdf",
            "bb438a891f1e4e522215c0d40d079ad72eb97eaa162b925db542cd5538a40f1d",
        ),
    ] {
        let doc = worker.open(&root.join(name), Some(sha.parse()?), None)?;
        p.attach(doc.sha, "", None);
        for page in 1..=doc.pages {
            let text = worker.text(doc.sha, page)?;
            store.index(scope, &rd_library::page_key(doc.sha, page, false), &text)?;
        }
    }
    let book = Catalog {
        papers: vec![hnsw, acorn],
        ..Default::default()
    };
    let hits = bibliography::scan(&store, scope, &book, &CancellationToken::new())?;
    assert_eq!(
        hits.iter()
            .map(|r| (r.citing, r.cited, r.page))
            .collect::<Vec<_>>(),
        [(1, 0, 15)],
        "the p.15 bibliography match remains"
    );
    let passage = hits[0]
        .passage
        .as_ref()
        .expect("ACORN states the method change on p.2");
    assert_eq!(passage.page, 2);
    assert!(
        passage.quote.contains("alters HNSW") && passage.quote.contains("denser graph"),
        "explicit p.2 method text: {}",
        passage.quote
    );
    let net = Network::new(
        &book,
        &Index::build(&book),
        Arc::new(hits),
        Arc::default(),
        rd_core::RootId::new(),
    );
    let scene = Scene::new(&book, &net, Some(0), 1, &Filters::default());
    assert!(scene.links[0].directed && scene.positions[1].x > scene.positions[0].x);
    Ok(())
}

#[test]
fn pdf_plus_report_only_connect_distinct_current_works() -> anyhow::Result<()> {
    use crate::flow::discussions::{Anchor, Discussion, Origin};
    use rd_core::{FileRef, LineSpan, Rect10000, RootId, Source, TaskId, WorkspaceId};
    let dir = tempfile::Builder::new().prefix("rd-sky-mixed-").tempdir()?;
    let reports = dir.path().join("论文精读");
    std::fs::create_dir(&reports)?;
    std::fs::write(
        reports.join("Birch.md"),
        "---\ntitle: Birch\n---\nBirch adds pruning.",
    )?;
    let vault = RootId::new();
    let note = rd_library::scan(dir.path())?.notes.remove(0);
    let a = Revision::of(b"Oak");
    let mut p = article("Oak", "2019");
    p.attach(a, "", None);
    let mut q = article("Birch", "2024");
    q.reports.push(note.id);
    let anchors = vec![
        Anchor {
            ordinal: Some(4),
            excerpt: "Oak uses a graph".into(),
            source: Source::Pdf {
                sha: a,
                page: 2,
                boxes: vec![Rect10000([0, 0, 80, 120])],
            },
        },
        Anchor {
            ordinal: Some(6),
            excerpt: "Birch adds pruning".into(),
            source: Source::Text {
                file: FileRef {
                    root: vault,
                    path: note.path.clone(),
                },
                sha: note.revision,
                lines: LineSpan { start: 4, end: 4 },
            },
        },
    ];
    let turn = Discussion {
        id: TaskId::new(),
        workspace: WorkspaceId::new(),
        project: None,
        origin: Origin::Library,
        query: "Compare".into(),
        answer: "Extension: The Birch report describes adding pruning to Oak [E4] [E6].".into(),
        model: "reviewed".into(),
        anchors,
    };
    let turns = Arc::new(vec![Arc::new(turn)]);
    let mut book = Catalog {
        papers: vec![p, q],
        notes: vec![note],
    };
    let project = |book: &Catalog| {
        Network::new(
            book,
            &Index::default(),
            Arc::default(),
            turns.clone(),
            vault,
        )
    };
    let graph = project(&book);
    assert_eq!(graph.pairs.len(), 1);
    assert_eq!(graph.by_turn[&turns[0].id], vec![(0, 1)]);
    assert_eq!(
        graph.style(&graph.pairs[0], &Filters::default()),
        Some((Layer::Model, Some(0)))
    );
    let note_id = book.papers[1].reports.pop().unwrap();
    book.papers[0].reports.push(note_id);
    assert!(
        project(&book).pairs.is_empty(),
        "one work cannot derive from itself"
    );
    assert!(project(&book).by_turn.is_empty());
    book.papers[0].reports.clear();
    book.papers[1].reports.push(note_id);
    book.papers[0].meta.sha = Some(Revision::of(b"different edition"));
    assert!(project(&book).pairs.is_empty());
    book.papers[0].meta.sha = Some(a);
    book.notes[0].project = Some("Private".into());
    assert!(project(&book).pairs.is_empty());
    Ok(())
}

#[test]
fn global_includes_isolates_and_local_depth_follows_visible_edges_only() {
    let book = bookshelf();
    let net = network(&book);
    let make = |focus, depth, filters: &Filters| Scene::new(&book, &net, focus, depth, filters);
    let mut filter = Filters::default();
    let all = make(None, 1, &filter);
    assert_eq!(all.nodes, vec![0, 1, 2, 3, 4]);
    assert_eq!(all.links.len(), 3);
    assert_eq!(make(Some(1), 1, &filter).nodes, vec![0, 1, 2]);
    assert_eq!(make(Some(0), 2, &filter).nodes, vec![0, 1, 2]);
    assert_eq!(make(Some(0), 3, &filter).nodes, vec![0, 1, 2, 3]);
    filter.orphans = false;
    assert_eq!(make(None, 1, &filter).nodes, vec![0, 1, 2, 3]);
    assert_eq!(make(Some(4), 2, &filter).nodes, vec![4]);
    filter.through = Some(2018);
    assert_eq!(make(Some(1), 3, &filter).nodes, vec![0, 1]);
    filter.reference = false;
    assert_eq!(make(Some(1), 3, &filter).nodes, vec![1]);
    assert!(make(None, 3, &filter).nodes.is_empty());
}

#[test]
fn reference_direction_is_not_inferred_from_year_and_reciprocal_links_share_one_edge() {
    let mut catalog = bookshelf();
    let papers = &mut Arc::make_mut(&mut catalog).papers;
    papers[0].tags = vec!["Small worlds".into()];
    papers[1].tags = papers[0].tags.clone();
    let index = Index::build(&catalog);
    let make = |pairs: &[(usize, usize)]| {
        let list = pairs
            .iter()
            .map(|&(citing, cited)| Reference {
                citing,
                cited,
                page: 7,
                matched: "Named reference".into(),
                passage: None,
            })
            .collect();
        let net = Network::new(
            &catalog,
            &index,
            Arc::new(list),
            Arc::default(),
            rd_core::RootId::new(),
        );
        Scene::new(&catalog, &net, None, 1, &Filters::default())
    };
    let soft = make(&[]);
    assert_eq!(soft.links.len(), 1);
    assert!(!soft.links[0].directed);
    let cites = make(&[(0, 1)]);
    assert_eq!(cites.links.len(), 1);
    assert_eq!((cites.links[0].a, cites.links[0].b), (1, 0));
    assert!(cites.links[0].directed);
    let both = make(&[(0, 1), (1, 0)]);
    assert_eq!(both.links.len(), 1);
    assert!(!both.links[0].directed);
}

#[test]
fn citation_lanes_keep_both_directions_and_all_matched_entries_on_a_mixed_pair() {
    let hit = |citing, cited, page, entry: &str| Reference {
        citing,
        cited,
        page,
        matched: entry.into(),
        passage: None,
    };
    let (book, _, net, _, _) = mixed_trail(
        true,
        false,
        vec![
            hit(1, 0, 3, "Birch lists Oak"),
            hit(0, 1, 9, "Oak lists Birch again"),
            hit(0, 1, 4, "Second entry"),
            hit(0, 1, 4, "First entry"),
        ],
    );
    let lanes = citations::Lanes::new(&book, &net, 0, None);
    let evidence = |groups: &[citations::Neighbor]| {
        groups
            .iter()
            .map(|group| {
                let pages = group
                    .hits
                    .iter()
                    .map(|&i| {
                        let hit = &net.references[i];
                        (hit.page, hit.matched.as_str())
                    })
                    .collect::<Vec<_>>();
                (group.row, pages)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        evidence(&lanes.references),
        [(
            1,
            vec![
                (4, "First entry"),
                (4, "Second entry"),
                (9, "Oak lists Birch again")
            ]
        )]
    );
    assert_eq!(
        evidence(&lanes.cited_by),
        [(1, vec![(3, "Birch lists Oak")])]
    );
    let cut = citations::Lanes::new(&book, &net, 0, Some(2020));
    assert!(cut.references.is_empty() && cut.cited_by.is_empty());

    let (book, _, net, _, _) = mixed_trail(true, false, Vec::new());
    assert!(
        net.pairs[0]
            .reasons
            .iter()
            .any(|p| matches!(p, Proof::Reading { .. }))
    );
    let noncitations = citations::Lanes::new(&book, &net, 0, None);
    assert!(noncitations.references.is_empty() && noncitations.cited_by.is_empty());
}

#[test]
fn citation_page_source_never_opens_the_listed_paper_or_an_unbound_edition() {
    let mut book = bookshelf();
    let citing = Revision::of(b"citing edition");
    let cited = Revision::of(b"listed edition");
    let papers = &mut Arc::make_mut(&mut book).papers;
    papers[0].attach(cited, "", None);
    papers[1].attach(citing, "", None);
    let mut panel = panel_for(&book);
    panel.versions.insert(cited, "listed.pdf".into());
    let mut hit = Reference {
        citing: 1,
        cited: 0,
        page: 8,
        matched: "Exact entry".into(),
        passage: None,
    };
    assert!(citations::page_source(&panel, &hit).is_none());
    panel.versions.insert(citing, "citing.pdf".into());
    assert_eq!(
        citations::page_source(&panel, &hit),
        Some(rd_core::Source::Pdf {
            sha: citing,
            page: 8,
            boxes: vec![],
        })
    );
    hit.page = 0;
    assert!(citations::page_source(&panel, &hit).is_none());
}

#[tokio::test]
async fn citation_neighbors_back_and_refresh_preserve_the_original_graph() -> anyhow::Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-citation-").tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(tmp.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let book = bookshelf();
    let mut panel = graph_panel(&book);
    let draw = |panel: &mut Panel, cx: &mut Desk| {
        crate::ui::kit::geometry::draw(&ctx, 900., vec![], |ui| panel.map(ui, cx))
    };
    draw(&mut panel, &mut cx);
    let (beta, gamma) = (book.papers[1].id, book.papers[2].id);
    panel.sky.global.camera.manual = true;
    panel.sky.global.camera.center = vec2(21., -12.);
    panel.sky.global.query = "Beta".into();
    panel.view.query.constellation = Some([book.papers[4].id].into_iter().collect());
    panel.graph_action(Action::Select(Pick::Node(beta)), &mut cx);
    let page = draw(&mut panel, &mut cx);
    click_at(&ctx, 900., page.button("Gamma").center(), &mut |ui| {
        panel.map(ui, &mut cx)
    });
    assert_eq!(panel.sky.citations.current(), Some(gamma));
    let page = draw(&mut panel, &mut cx);
    click_at(
        &ctx,
        900.,
        page.button(tr!("Previous paper", "上一篇论文")).center(),
        &mut |ui| panel.map(ui, &mut cx),
    );
    assert_eq!(panel.sky.citations.current(), Some(beta));
    panel.sky.bibliography.rows = Arc::default();
    let refreshed = draw(&mut panel, &mut cx);
    assert!(refreshed.buttons("Alpha").is_empty() && refreshed.buttons("Gamma").is_empty());
    click_at(
        &ctx,
        900.,
        refreshed.button(tr!("Back to graph", "返回图谱")).center(),
        &mut |ui| panel.map(ui, &mut cx),
    );
    assert!(panel.sky.citations.current().is_none());
    assert_eq!(panel.sky.view().selected, Some(Pick::Node(beta)));
    assert_eq!(panel.sky.view().camera.center, vec2(21., -12.));
    assert_eq!(panel.sky.view().query, "Beta");
    assert_eq!(
        panel.view.query.constellation,
        Some([book.papers[4].id].into_iter().collect())
    );
    Ok(())
}

#[test]
fn zoom_stays_under_the_pointer_and_focus_keeps_the_previous_global_camera() {
    let screen = Rect::from_min_size(pos2(40., 64.), vec2(900., 640.));
    let pointer = pos2(750., 243.);
    let mut sky = Sky::default();
    let global = &mut sky.global;
    global.camera.center = vec2(-16., 37.);
    let world = global.camera.world(screen, pointer);
    global.camera.zoom_at(screen, pointer, 1.5);
    assert!(global.camera.screen(screen, world).distance(pointer) < 0.01);
    let before = global.camera.center;
    let id = PaperId::new();
    sky.focus(id);
    assert_eq!(sky.view().focus, Some(id));
    assert_eq!(sky.view().camera.center, Vec2::ZERO);
    sky.view_mut().camera.center = vec2(17., 31.);
    sky.return_to_library();
    assert_eq!(sky.view().camera.center, before);
    assert_eq!(sky.view().camera.zoom, 1.5);
}

#[tokio::test]
async fn a_paper_on_the_canvas_opens_its_network_without_changing_the_table_selection()
-> anyhow::Result<()> {
    exercise_double_click(false)?;
    exercise_double_click(true)
}

fn exercise_double_click(coalesced: bool) -> anyhow::Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-sky-gesture-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    cx.section = crate::ui::shell::Section::Library;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    panel.catalog = bookshelf();
    panel.rows = panel
        .catalog
        .papers
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    panel.relations = Arc::new(Index::build(&panel.catalog));
    panel.page = Page::Map;
    panel.catalog_ready = true;
    let old = panel.catalog.papers[4].id;
    let target = panel.catalog.papers[1].id;
    panel.selection.insert(old);
    panel.view.current = Some(old);
    let mut draw = |panel: &mut Panel, width: f32, events| {
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(width, 540.));
        let result = ctx.run_ui(
            RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ui| panel.show(ui, &mut cx),
        );
        result.drop_without_applying_deltas();
    };
    draw(&mut panel, 880., vec![]);
    let view = panel.sky.view();
    let scene = view.scene.as_ref().unwrap();
    let pos = view.camera.screen(view.area, scene.positions[1]);
    assert!(view.area.contains(pos));
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for click in 0..2 {
        if click == 1 {
            assert!(
                !panel.show_library_details() && !panel.take_dock_request(),
                "the first click must not resize the canvas underneath the second click"
            );
        }
        if coalesced {
            draw(
                &mut panel,
                880.,
                vec![Event::PointerMoved(pos), button(true), button(false)],
            );
        } else {
            for pressed in [true, false] {
                draw(
                    &mut panel,
                    880.,
                    vec![Event::PointerMoved(pos), button(pressed)],
                );
            }
        }
    }
    draw(&mut panel, 340., vec![]);
    assert_eq!(panel.sky.view().focus, Some(target));
    assert_eq!(panel.view.current, Some(old));
    assert_eq!(
        panel.selection.iter().copied().collect::<Vec<_>>(),
        vec![old]
    );
    let view = panel.sky.view();
    assert!(view.area.width() > 260. && view.area.height() > 240.);
    assert!(
        view.area.contains(
            view.camera
                .screen(view.area, view.scene.as_ref().unwrap().positions[0])
        )
    );
    assert!(panel.graph_escape());
    assert!(panel.sky.view().focus.is_none() && !panel.show_library_details());
    assert!(!panel.graph_escape());
    Ok(())
}

fn trail_note(id: u128, name: &str, links: &[&str]) -> rd_library::Note {
    rd_library::Note {
        id: rd_core::DocumentId(uuid::Uuid::from_u128(id)),
        path: rd_core::RelPath::new(format!("论文精读/{name}.md")).unwrap(),
        revision: Revision::of(name.as_bytes()),
        online: true,
        report: true,
        title: name.into(),
        project: None,
        metadata: Default::default(),
        paired: None,
        links: links.iter().map(|link| (*link).to_owned()).collect(),
        preview: String::new(),
        diagnostic: None,
    }
}

fn mixed_trail(
    readings: bool,
    duplicate_reading: bool,
    references: Vec<Reference>,
) -> (Catalog, Index, Network, PaperId, PaperId) {
    use crate::flow::discussions::{Anchor, Discussion, Origin};
    use rd_core::{FileRef, LineSpan, Rect10000, RootId, Source, TaskId, WorkspaceId};
    let vault = RootId::new();
    let oak_sha = Revision::of(b"Oak");
    let mut oak = article("Oak", "2019");
    oak.attach(oak_sha, "", None);
    oak.tags = vec!["Graph pruning".into()];
    let mut birch = article("Birch", "2024");
    birch.tags = vec!["Graph pruning".into()];
    let oak_note = trail_note(901, "Oak", &[]);
    let birch_note = trail_note(902, "Birch", &["Oak"]);
    oak.reports.push(oak_note.id);
    birch.reports.push(birch_note.id);
    let ids = (oak.id, birch.id);
    let mut turns = Vec::new();
    if readings {
        let make = |id: TaskId| Discussion {
            id,
            workspace: WorkspaceId::new(),
            project: None,
            origin: Origin::Library,
            query: "Compare".into(),
            answer: "Extension: The Birch report describes adding pruning to Oak [E4] [E6].".into(),
            model: "reviewed".into(),
            anchors: vec![
                Anchor {
                    ordinal: Some(4),
                    excerpt: "Oak uses a graph".into(),
                    source: Source::Pdf {
                        sha: oak_sha,
                        page: 2,
                        boxes: vec![Rect10000([0, 0, 80, 120])],
                    },
                },
                Anchor {
                    ordinal: Some(6),
                    excerpt: "Birch adds pruning".into(),
                    source: Source::Text {
                        file: FileRef {
                            root: vault,
                            path: birch_note.path.clone(),
                        },
                        sha: birch_note.revision,
                        lines: LineSpan { start: 4, end: 4 },
                    },
                },
            ],
        };
        turns.push(Arc::new(make(TaskId::new())));
        if duplicate_reading {
            turns.push(Arc::new(make(TaskId::new())));
        }
    }
    let book = Catalog {
        papers: vec![oak, birch],
        notes: vec![oak_note, birch_note],
    };
    let index = Index::build(&book);
    let net = Network::new(&book, &index, Arc::new(references), Arc::new(turns), vault);
    (book, index, net, ids.0, ids.1)
}

#[test]
fn trail_mixed_proof_prefers_paired_reading_and_maps_precise_citations() {
    use crate::flow::trail::{Basis, Kind};
    use rd_core::Source;
    let (book, index, net, oak, birch) = mixed_trail(
        true,
        false,
        vec![Reference {
            citing: 1,
            cited: 0,
            page: 9,
            matched: "Oak et al. Graph pruning entry".into(),
            passage: None,
        }],
    );
    assert_eq!(
        net.pairs.len(),
        1,
        "report, similarity, reference and reading share one pair"
    );
    let edges = trail::edges(&book, &index, &net, &[birch, oak]);
    assert_eq!(
        edges.len(),
        1,
        "weaker proofs must not obscure the paired reading"
    );
    let edge = &edges[0];
    assert_eq!(
        (edge.from, edge.to),
        (oak, birch),
        "foundation to follow-up"
    );
    assert_eq!(edge.kind, Kind::Extension);
    assert!(
        edge.reason.contains("adding pruning"),
        "reason: {}",
        edge.reason
    );
    match &edge.basis {
        Basis::Reading { first, second } => {
            assert_eq!(first.1, "Oak uses a graph");
            assert!(matches!(first.0, Source::Pdf { page: 2, .. }));
            assert_eq!(second.1, "Birch adds pruning");
            assert!(matches!(
                second.0,
                Source::Text {
                    lines: rd_core::LineSpan { start: 4, end: 4 },
                    ..
                }
            ));
        }
        other => panic!("expected paired reading, got {other:?}"),
    }
    let scene = Scene::new(&book, &net, None, 1, &Filters::default());
    assert_eq!(scene.links.len(), 1);
    assert!(
        scene.links[0].method_change(),
        "only this pair earns an arrow"
    );
}

#[test]
fn trail_canvas_and_review_use_only_the_visible_relationship_layer() {
    use crate::flow::trail::Basis;
    let (book, index, net, _, _) = mixed_trail(
        true,
        false,
        vec![Reference {
            citing: 1,
            cited: 0,
            page: 9,
            matched: "Oak entry".into(),
            passage: None,
        }],
    );
    let mut filters = Filters::default();
    let model = Scene::new(&book, &net, None, 1, &filters);
    assert!(
        trail::line(&index, &net, &model.links[0])
            .reason
            .contains("adding pruning")
    );
    filters.model = false;
    let references = Scene::new(&book, &net, None, 1, &filters);
    let line = trail::line(&index, &net, &references.links[0]);
    assert_eq!(line.page, Some(9));
    assert!(!line.reason.contains("pruning"));
    let mut review = vec![];
    trail::visible_edges(&book, &index, &net, &references.links[0], &mut review);
    assert!(matches!(
        review.as_slice(),
        [crate::flow::trail::Edge {
            basis: Basis::Reference { page: 9 },
            ..
        }]
    ));
    filters.reference = false;
    filters.wiki = false;
    let similar = Scene::new(&book, &net, None, 1, &filters);
    let line = trail::line(&index, &net, &similar.links[0]);
    assert_eq!(line.reason, "Graph pruning");
    assert_eq!(line.page, None);
}

#[test]
fn trail_reference_only_is_related_clue_with_citing_name_and_real_page() {
    use crate::flow::trail::{Basis, Kind};
    let (book, index, net, oak, birch) = mixed_trail(
        false,
        false,
        vec![Reference {
            citing: 1,
            cited: 0,
            page: 9,
            matched: "Oak et al. Graph pruning entry".into(),
            passage: None,
        }],
    );
    let edges = trail::edges(&book, &index, &net, &[oak, birch]);
    assert_eq!(
        edges.len(),
        1,
        "reference suppresses report and similarity noise"
    );
    let edge = &edges[0];
    assert_eq!(
        (edge.from, edge.to),
        (oak, birch),
        "listed work to citing paper"
    );
    assert_eq!(
        edge.kind,
        Kind::Related,
        "a mention is not an improvement claim"
    );
    assert!(matches!(edge.basis, Basis::Reference { page: 9 }));
    assert!(
        edge.reason.contains("Birch"),
        "citing name in reason: {}",
        edge.reason
    );
    assert!(
        edge.reason.contains("(p. 9)"),
        "real page in reason: {}",
        edge.reason
    );
    assert!(edge.reason.contains("Oak et al. Graph pruning entry"));
    let scene = Scene::new(&book, &net, None, 1, &Filters::default());
    assert_eq!(scene.links.len(), 1);
    assert_eq!(scene.links[0].layer, Layer::Reference);
    assert!(scene.links[0].directed && !scene.links[0].method_change());
}

#[test]
fn trail_passage_is_strongest_clue_with_exact_quote_and_page() {
    use crate::flow::trail::{Basis, Kind};
    let quote = "Birch alters Oak's algorithm to create a denser graph.";
    let reference = || {
        vec![Reference {
            citing: 1,
            cited: 0,
            page: 9,
            matched: "Oak et al. Graph pruning entry".into(),
            passage: Some(Passage {
                page: 2,
                quote: quote.into(),
            }),
        }]
    };
    let (book, index, net, oak, birch) = mixed_trail(false, false, reference());
    let edges = trail::edges(&book, &index, &net, &[oak, birch]);
    assert_eq!(edges.len(), 1, "passage replaces the plain reference clue");
    let edge = &edges[0];
    assert_eq!(
        (edge.from, edge.to),
        (oak, birch),
        "listed work to citing paper"
    );
    assert_eq!(
        edge.kind,
        Kind::Related,
        "a passage clue is not verified inheritance"
    );
    assert!(
        matches!(&edge.basis, Basis::Passage { page: 2, quote: actual } if actual.as_str() == "Birch alters Oak's algorithm to create a denser graph."),
        "unmodified quote lives in the basis: {:?}",
        edge.basis
    );
    assert!(
        edge.reason.contains("Birch"),
        "citing title in short reason: {}",
        edge.reason
    );
    assert!(
        edge.reason.contains("(p. 9)"),
        "bibliography page in short reason: {}",
        edge.reason
    );
    assert!(
        edge.reason.contains("p. 2"),
        "passage page in short reason: {}",
        edge.reason
    );
    assert!(
        !edge.reason.contains("alters Oak"),
        "the full quote is not dumped into the reason: {}",
        edge.reason
    );
    let scene = Scene::new(&book, &net, None, 1, &Filters::default());
    assert!(
        !scene.links[0].method_change(),
        "a passage clue must not become a method-change arrow"
    );
    let (book, index, net, oak, birch) = mixed_trail(true, false, reference());
    let edges = trail::edges(&book, &index, &net, &[oak, birch]);
    assert_eq!(edges.len(), 1);
    assert_eq!(
        edges[0].kind,
        Kind::Extension,
        "paired readings still outrank a passage"
    );
    assert!(matches!(edges[0].basis, Basis::Reading { .. }));
}

#[test]
fn trail_report_link_is_related_without_a_reference() {
    use crate::flow::trail::{Basis, Kind};
    let (book, index, net, oak, birch) = mixed_trail(false, false, Vec::new());
    let edges = trail::edges(&book, &index, &net, &[oak, birch]);
    assert_eq!(edges.len(), 1);
    let edge = &edges[0];
    assert_eq!(
        (edge.from, edge.to),
        (birch, oak),
        "linking report owner to linked work"
    );
    assert_eq!(edge.kind, Kind::Related);
    assert!(matches!(edge.basis, Basis::Report));
    assert!(
        edge.reason.contains("Birch") && edge.reason.contains("Oak"),
        "reason: {}",
        edge.reason
    );
}

#[test]
fn trail_similarity_reason_names_actual_common_signals() {
    use crate::flow::trail::{Basis, Kind};
    let mut alpha = article("Alpha", "2016");
    alpha.tags = vec!["Graph pruning".into()];
    alpha.meta.authors = "Jane Smith".into();
    let mut beta = article("Beta", "2018");
    beta.tags = vec!["Graph pruning".into()];
    beta.meta.authors = "Jane Smith".into();
    let ids = (alpha.id, beta.id);
    let book = Catalog {
        papers: vec![alpha, beta],
        ..Default::default()
    };
    let index = Index::build(&book);
    let net = Network::new(
        &book,
        &index,
        Arc::default(),
        Arc::default(),
        rd_core::RootId::new(),
    );
    let edges = trail::edges(&book, &index, &net, &[ids.1, ids.0]);
    assert_eq!(edges.len(), 1);
    let edge = &edges[0];
    assert_eq!((edge.from, edge.to), ids);
    assert_eq!(edge.kind, Kind::Related);
    assert!(matches!(edge.basis, Basis::Similarity));
    assert!(
        edge.reason.contains("Graph pruning"),
        "verbatim tag in reason: {}",
        edge.reason
    );
    assert!(
        edge.reason.contains("Jane Smith"),
        "verbatim author in reason: {}",
        edge.reason
    );
}

#[test]
fn trail_edges_are_induced_only_and_duplicates_collapse() {
    use crate::flow::trail::{Basis, Kind};
    let book = bookshelf();
    let ids: Vec<PaperId> = book.papers.iter().map(|paper| paper.id).collect();
    let references: Vec<Reference> = [
        (1, 0, 4, "Alpha entry"),
        (1, 0, 12, "Alpha later entry"),
        (1, 0, 4, "Alpha entry"),
        (2, 1, 7, "Beta entry"),
    ]
    .into_iter()
    .map(|(citing, cited, page, matched)| Reference {
        citing,
        cited,
        page,
        matched: matched.into(),
        passage: None,
    })
    .collect();
    let index = Index::build(&book);
    let net = Network::new(
        &book,
        &index,
        Arc::new(references),
        Arc::default(),
        rd_core::RootId::new(),
    );
    let unknown = PaperId::new();
    assert!(
        trail::edges(&book, &index, &net, &[ids[2], ids[0], ids[2], unknown]).is_empty(),
        "no transitive invention through an unrequested paper"
    );
    let edges = trail::edges(
        &book,
        &index,
        &net,
        &[ids[2], ids[0], ids[1], ids[1], unknown],
    );
    assert_eq!(
        edges.len(),
        2,
        "duplicate references collapse per direction"
    );
    assert_eq!((edges[0].from, edges[0].to), (ids[0], ids[1]));
    assert_eq!(edges[0].kind, Kind::Related);
    assert!(
        matches!(edges[0].basis, Basis::Reference { page: 4 }),
        "earliest real page wins"
    );
    assert!(edges[0].reason.contains("Beta") && edges[0].reason.contains("(p. 4)"));
    assert_eq!((edges[1].from, edges[1].to), (ids[1], ids[2]));
    assert!(matches!(edges[1].basis, Basis::Reference { page: 7 }));
    assert!(edges[1].reason.contains("Gamma") && edges[1].reason.contains("(p. 7)"));
}

#[test]
fn trail_duplicate_readings_collapse_to_one_edge() {
    use crate::flow::trail::Kind;
    let (book, index, net, oak, birch) = mixed_trail(true, true, Vec::new());
    let edges = trail::edges(&book, &index, &net, &[oak, birch]);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, Kind::Extension);
    assert_eq!((edges[0].from, edges[0].to), (oak, birch));
}

#[test]
fn trail_edges_cover_thirty_two_public_records_as_a_reference_chain() {
    use crate::flow::trail::{Basis, Kind};
    let papers: Vec<Paper> = (0..32)
        .map(|i| article(&format!("Paper{i:02}"), &format!("{}", 2000 + i)))
        .collect();
    let ids: Vec<PaperId> = papers.iter().map(|paper| paper.id).collect();
    let book = Catalog {
        papers,
        ..Default::default()
    };
    let references: Vec<Reference> = (1..32)
        .map(|i| Reference {
            citing: i,
            cited: i - 1,
            page: (i + 2) as u32,
            matched: format!("Paper{:02} entry", i - 1),
            passage: None,
        })
        .collect();
    let index = Index::build(&book);
    let net = Network::new(
        &book,
        &index,
        Arc::new(references),
        Arc::default(),
        rd_core::RootId::new(),
    );
    let edges = trail::edges(&book, &index, &net, &ids);
    assert_eq!(edges.len(), 31);
    for (step, edge) in edges.iter().enumerate() {
        let citing = step + 1;
        assert_eq!((edge.from, edge.to), (ids[step], ids[citing]));
        assert_eq!(edge.kind, Kind::Related);
        assert!(matches!(edge.basis, Basis::Reference { page } if page == (citing + 2) as u32));
        assert!(
            edge.reason.contains(&format!("(p. {})", citing + 2)),
            "real page in reason: {}",
            edge.reason
        );
        assert!(
            edge.reason.contains(&format!("Paper{citing:02}")),
            "citing name: {}",
            edge.reason
        );
    }
    assert!(trail::edges(&book, &index, &net, &[ids[7], ids[5]]).is_empty());
    let subset = trail::edges(&book, &index, &net, &[ids[7], ids[5], ids[6], ids[6]]);
    assert_eq!(subset.len(), 2);
    assert_eq!((subset[0].from, subset[0].to), (ids[5], ids[6]));
    assert_eq!((subset[1].from, subset[1].to), (ids[6], ids[7]));
}

#[tokio::test]
async fn panel_trail_edges_reads_current_state_without_layout_or_page_change() -> anyhow::Result<()>
{
    use crate::flow::trail::{Basis, Kind};
    let dir = tempfile::Builder::new().prefix("rd-sky-trail-").tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut alpha = article("Alpha", "2016");
    alpha.tags = vec!["Graph pruning".into()];
    let mut beta = article("Beta", "2018");
    beta.tags = vec!["Graph pruning".into()];
    let ids = (alpha.id, beta.id);
    let catalog = Arc::new(Catalog {
        papers: vec![alpha, beta],
        ..Default::default()
    });
    let mut panel = Panel::default();
    panel.catalog = catalog.clone();
    panel.rows = catalog
        .papers
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    panel.relations = Arc::new(Index::build(&catalog));
    panel.catalog_ready = true;
    panel.sky.bibliography.rows = Arc::new(vec![Reference {
        citing: 1,
        cited: 0,
        page: 15,
        matched: "Alpha bibliography entry".into(),
        passage: None,
    }]);
    let (edges, pending) = panel.trail_edges(&ctx, &mut cx, &[ids.1, ids.0, ids.0, PaperId::new()]);
    assert!(
        !pending,
        "no PDF originals means no bibliography read is pending"
    );
    assert_eq!(edges.len(), 1);
    assert_eq!((edges[0].from, edges[0].to), ids);
    assert_eq!(edges[0].kind, Kind::Related);
    assert!(matches!(edges[0].basis, Basis::Reference { page: 15 }));
    assert!(edges[0].reason.contains("Beta") && edges[0].reason.contains("(p. 15)"));
    assert!(edges[0].reason.contains("Alpha bibliography entry"));
    assert!(
        panel.page == Page::Home,
        "a trail read must not open the global page"
    );
    assert!(
        panel.sky.view().scene.is_none(),
        "a trail read must not run layout"
    );
    let (edges, _) = panel.trail_edges(&ctx, &mut cx, &[ids.0]);
    assert!(edges.is_empty(), "a single paper induces no local edge");
    Ok(())
}

fn panel_for(book: &Arc<Catalog>) -> Panel {
    let mut panel = Panel::default();
    panel.catalog = book.clone();
    panel.rows = book
        .papers
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    panel
}

fn view_with_scene(
    book: &Arc<Catalog>,
    focus: Option<usize>,
    depth: u8,
    filters: &Filters,
) -> View {
    let net = network(book);
    View {
        focus: focus.map(|i| book.papers[i].id),
        depth,
        filters: *filters,
        scene_catalog: Some(book.clone()),
        scene: Some(Scene::new(book, &net, focus, depth, filters)),
        ..Default::default()
    }
}

fn graph_panel(book: &Arc<Catalog>) -> Panel {
    let mut panel = panel_for(book);
    panel.relations = Arc::new(Index::build(book));
    panel.catalog_ready = true;
    panel.page = Page::Map;
    panel.sky.bibliography.rows = Arc::new(
        [(1, 0), (2, 1), (3, 2)]
            .into_iter()
            .map(|(citing, cited)| Reference {
                citing,
                cited,
                page: 4,
                matched: "Bibliography entry".into(),
                passage: None,
            })
            .collect(),
    );
    panel
}

fn click_at(ctx: &Context, width: f32, pos: egui::Pos2, render: &mut impl FnMut(&mut egui::Ui)) {
    for pressed in [true, false] {
        let events = vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ];
        crate::ui::kit::geometry::draw(ctx, width, events, &mut *render);
    }
}

#[test]
fn focused_scope_is_exactly_the_rendered_filtered_neighborhood() {
    let book = bookshelf();
    let panel = panel_for(&book);
    let ids: Vec<PaperId> = book.papers.iter().map(|p| p.id).collect();
    let view = view_with_scene(&book, Some(1), 1, &Filters::default());
    assert_eq!(
        view.focused_scope(&panel),
        Some([ids[0], ids[1], ids[2]].into_iter().collect()),
        "depth 1 around Beta renders Alpha, Beta and Gamma only"
    );
    let mut through = Filters::default();
    through.through = Some(2018);
    let view = view_with_scene(&book, Some(1), 3, &through);
    assert_eq!(
        view.focused_scope(&panel),
        Some([ids[0], ids[1]].into_iter().collect()),
        "the active year cutoff is part of the rendered membership"
    );
    let mut no_reference = Filters::default();
    no_reference.reference = false;
    let view = view_with_scene(&book, Some(1), 3, &no_reference);
    assert_eq!(
        view.focused_scope(&panel),
        Some([ids[1]].into_iter().collect()),
        "with the only connecting layer off, exactly the rendered focus remains"
    );
    let global = view_with_scene(&book, None, 1, &Filters::default());
    assert_eq!(
        global.focused_scope(&panel),
        None,
        "the global view must never become an all-papers search scope"
    );
    let beta = view_with_scene(&book, Some(1), 1, &Filters::default());
    let mut stale = panel_for(&book);
    stale.catalog = Arc::new(Catalog {
        papers: book.papers.clone(),
        ..Default::default()
    });
    assert_eq!(
        beta.focused_scope(&stale),
        None,
        "a scene built from a previous catalog version is not searched"
    );
    let mut gone = panel_for(&book);
    gone.rows.remove(&ids[1]);
    assert_eq!(
        beta.focused_scope(&gone),
        None,
        "a disappeared focus paper yields no scope instead of a jump"
    );
}

#[test]
fn pair_scope_requires_a_rendered_link_between_both_papers() {
    let book = bookshelf();
    let panel = panel_for(&book);
    let ids: Vec<PaperId> = book.papers.iter().map(|p| p.id).collect();
    let view = view_with_scene(&book, None, 1, &Filters::default());
    assert_eq!(
        view.pair_scope(&panel, ids[0], ids[1]),
        Some([ids[0], ids[1]].into_iter().collect())
    );
    assert_eq!(
        view.pair_scope(&panel, ids[1], ids[0]),
        view.pair_scope(&panel, ids[0], ids[1])
    );
    assert_eq!(
        view.pair_scope(&panel, ids[0], ids[2]),
        None,
        "Alpha and Gamma have no direct rendered link; no edge is invented"
    );
    assert_eq!(view.pair_scope(&panel, ids[0], ids[0]), None);
    let mut no_reference = Filters::default();
    no_reference.reference = false;
    let filtered = view_with_scene(&book, None, 1, &no_reference);
    assert_eq!(
        filtered.pair_scope(&panel, ids[0], ids[1]),
        None,
        "a link hidden by the active layers is not a rendered edge"
    );
    let mut gone = panel_for(&book);
    gone.rows.remove(&ids[1]);
    assert_eq!(view.pair_scope(&gone, ids[0], ids[1]), None);
}

#[tokio::test]
async fn search_focused_opens_evidence_search_with_rendered_neighborhood_only() -> anyhow::Result<()>
{
    let dir = tempfile::Builder::new()
        .prefix("rd-sky-focus-search-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    let book = bookshelf();
    let ids: Vec<PaperId> = book.papers.iter().map(|p| p.id).collect();
    let mut panel = graph_panel(&book);
    panel.sky.local = Some(view_with_scene(&book, Some(1), 1, &Filters::default()));
    panel.sky.view_mut().camera.center = vec2(12., -7.);
    panel.sky.view_mut().camera.zoom = 1.4;
    panel.sky.view_mut().camera.manual = true;
    panel.sky.view_mut().selected = Some(Pick::Node(ids[1]));
    panel.selection.insert(ids[4]);
    panel.view.current = Some(ids[4]);
    panel.view.query.text = "draft".into();
    panel.view.query.tag = "Graph".into();
    panel.view.query.constellation = Some([ids[4]].into_iter().collect());
    panel.graph_action(Action::SearchFocused, &mut cx);
    assert_eq!(panel.page, Page::Papers);
    assert_eq!(
        panel.view.query.constellation,
        Some([ids[0], ids[1], ids[2]].into_iter().collect()),
        "the scope is the rendered depth-1 neighborhood, not the prior scope or the library"
    );
    assert_eq!(
        panel.view.query.text, "draft",
        "text=None preserves the draft"
    );
    assert_eq!(panel.view.query.tag, "Graph", "other facets are retained");
    assert!(
        panel.selection.contains(&ids[4]),
        "table selection is preserved"
    );
    assert_eq!(panel.view.current, Some(ids[4]));
    let view = panel.sky.view();
    assert_eq!(
        view.focus,
        Some(ids[1]),
        "the graph focus is preserved on return"
    );
    assert_eq!(
        view.camera.center,
        vec2(12., -7.),
        "the camera is preserved on return"
    );
    assert_eq!(view.camera.zoom, 1.4);
    assert_eq!(view.selected, Some(Pick::Node(ids[1])));
    assert!(
        matches!(
            cx.queue.pop_front(),
            Some(crate::desk::Intent::LibraryCenter)
        ),
        "a successful switch emits LibraryCenter like open_evolution"
    );
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn search_pair_and_disappeared_sources_never_jump_or_broaden_scope() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-sky-pair-search-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let book = bookshelf();
    let ids: Vec<PaperId> = book.papers.iter().map(|p| p.id).collect();
    let sentinel = || Some([ids[4]].into_iter().collect());
    let mut panel = graph_panel(&book);
    panel.sky.global = view_with_scene(&book, None, 1, &Filters::default());
    panel.sky.view_mut().selected = Some(Pick::Pair(ids[0], ids[1]));
    panel.view.query.text = "draft".into();
    panel.view.query.constellation = sentinel();
    cx.queue.clear();
    panel.graph_action(Action::SearchPair(ids[0], ids[1]), &mut cx);
    assert_eq!(panel.page, Page::Papers);
    assert_eq!(
        panel.view.query.constellation,
        Some([ids[0], ids[1]].into_iter().collect())
    );
    assert_eq!(panel.view.query.text, "draft");
    assert_eq!(panel.sky.view().selected, Some(Pick::Pair(ids[0], ids[1])));
    assert!(matches!(
        cx.queue.pop_front(),
        Some(crate::desk::Intent::LibraryCenter)
    ));
    assert!(cx.queue.is_empty());
    // A pair with no rendered link is refused without touching the scope.
    panel.page = Page::Map;
    panel.view.query.constellation = sentinel();
    cx.queue.clear();
    panel.graph_action(Action::SearchPair(ids[0], ids[2]), &mut cx);
    assert_eq!(
        panel.page,
        Page::Map,
        "no jump for a pair without a rendered edge"
    );
    assert_eq!(panel.view.query.constellation, sentinel());
    assert!(cx.queue.is_empty());
    // A disappeared focus refuses instead of jumping or broadening.
    panel.sky.local = Some(view_with_scene(&book, Some(1), 1, &Filters::default()));
    panel.rows.remove(&ids[1]);
    panel.graph_action(Action::SearchFocused, &mut cx);
    assert_eq!(panel.page, Page::Map);
    assert_eq!(panel.view.query.constellation, sentinel());
    assert!(cx.queue.is_empty());
    // A scene from a previous catalog version refuses even if ids still resolve.
    panel.rows.insert(ids[1], 1);
    panel.catalog = Arc::new(Catalog {
        papers: book.papers.clone(),
        ..Default::default()
    });
    panel.graph_action(Action::SearchFocused, &mut cx);
    assert_eq!(panel.page, Page::Map);
    assert_eq!(panel.view.query.constellation, sentinel());
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn search_these_papers_is_reachable_and_clickable_in_focused_toolbar() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-sky-toolbar-search-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let book = bookshelf();
    let ids: Vec<PaperId> = book.papers.iter().map(|p| p.id).collect();
    for width in [360., 1100.] {
        let mut panel = graph_panel(&book);
        panel.sky.focus(ids[1]);
        let scene =
            crate::ui::kit::geometry::draw(&ctx, width, vec![], |ui| panel.map(ui, &mut cx));
        let rect = scene.button(tr!("Search these papers", "搜索这些论文"));
        assert!(
            rect.left() >= 0. && rect.right() <= width + 1. && rect.height() > 0.,
            "the focused search action escapes width {width}: {rect:?}"
        );
        cx.queue.clear();
        click_at(&ctx, width, rect.center(), &mut |ui| panel.map(ui, &mut cx));
        assert_eq!(
            panel.page,
            Page::Papers,
            "click at width {width} opens Evidence Search"
        );
        assert_eq!(
            panel.view.query.constellation,
            Some([ids[0], ids[1], ids[2]].into_iter().collect()),
            "the clicked scope is the rendered neighborhood at width {width}"
        );
        assert!(
            cx.queue
                .iter()
                .any(|intent| matches!(intent, crate::desk::Intent::LibraryCenter))
        );
    }
    Ok(())
}

#[tokio::test]
async fn search_this_pair_is_reachable_in_the_inspector_for_a_rendered_edge() -> anyhow::Result<()>
{
    let dir = tempfile::Builder::new()
        .prefix("rd-sky-pair-inspector-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let book = bookshelf();
    let ids: Vec<PaperId> = book.papers.iter().map(|p| p.id).collect();
    for (pair, reachable) in [((ids[0], ids[1]), true), ((ids[0], ids[2]), false)] {
        let mut panel = graph_panel(&book);
        crate::ui::kit::geometry::draw(&ctx, 900., vec![], |ui| panel.map(ui, &mut cx));
        panel.sky.view_mut().selected = Some(Pick::Pair(pair.0, pair.1));
        panel.sky.view_mut().camera.center = vec2(3., 4.);
        let scene = crate::ui::kit::geometry::draw(&ctx, 300., vec![], |ui| {
            panel.graph_inspector(ui, &mut cx)
        });
        let label = tr!("Search this pair", "搜索这两篇");
        if !reachable {
            assert!(
                scene.buttons(label).is_empty(),
                "no pair search is offered without a rendered edge"
            );
            cx.queue.clear();
            panel.graph_action(Action::SearchPair(pair.0, pair.1), &mut cx);
            assert_eq!(panel.page, Page::Map);
            assert_eq!(panel.view.query.constellation, None);
            assert!(cx.queue.is_empty());
            continue;
        }
        let rect = scene.button(label);
        assert!(
            rect.left() >= 0. && rect.right() <= 301.,
            "pair action escapes the dock: {rect:?}"
        );
        cx.queue.clear();
        click_at(&ctx, 300., rect.center(), &mut |ui| {
            panel.graph_inspector(ui, &mut cx)
        });
        assert_eq!(panel.page, Page::Papers);
        assert_eq!(
            panel.view.query.constellation,
            Some([ids[0], ids[1]].into_iter().collect())
        );
        assert_eq!(panel.sky.view().selected, Some(Pick::Pair(pair.0, pair.1)));
        assert_eq!(panel.sky.view().camera.center, vec2(3., 4.));
        assert!(
            cx.queue
                .iter()
                .any(|intent| matches!(intent, crate::desk::Intent::LibraryCenter))
        );
    }
    Ok(())
}
