use super::*;
use crate::{
    desk::{Intent, PaperInfo},
    flow::trail::Paper,
    ui::kit::geometry,
};
use egui::{Context, Event, Modifiers, PointerButton, Pos2};
use rd_core::{Rect10000, Revision, Source};
use rd_store::Store;
use tokio::runtime::Handle;

const OAK_TITLE: &str = "Oak Graph Search";
const BIRCH_TITLE: &str = "Birch Graph Search";
const DRAFT: &str = "Conversation draft text";

fn paper_info(dir: &std::path::Path, name: &str, title: &str, seed: u8) -> PaperInfo {
    let pdf = dir.join(format!("{name}.pdf"));
    std::fs::write(&pdf, b"%PDF-fake").unwrap();
    PaperInfo {
        id: rd_core::PaperId(uuid::Uuid::from_u128(7000 + u128::from(seed))),
        title: title.into(),
        key: String::new(),
        bibtex: String::new(),
        report: None,
        pdf: Some(pdf),
        sha: Some(Revision::of(name.as_bytes())),
        projects: Vec::new(),
    }
}

fn flow_paper(info: &PaperInfo, year: &str) -> Paper {
    Paper {
        id: info.id.clone(),
        sha: info.sha,
        title: info.title.clone(),
        year: year.into(),
    }
}

async fn setup(project: bool) -> (tempfile::TempDir, Desk, PaperInfo, PaperInfo, TaskId) {
    let dir = tempfile::Builder::new()
        .prefix("rd-trail-")
        .tempdir()
        .unwrap();
    let mut cx = Desk::new(Store::open(dir.path()).unwrap(), Handle::current()).unwrap();
    if project {
        let project_id = cx.add_project("课题一".into());
        cx.change_project(project_id);
    }
    let oak = paper_info(dir.path(), "oak", OAK_TITLE, 1);
    let birch = paper_info(dir.path(), "birch", BIRCH_TITLE, 2);
    cx.papers = vec![oak.clone(), birch.clone()];
    cx.queue.clear();
    (dir, cx, oak, birch, TaskId::new())
}

fn reading_edge(oak: &PaperInfo, birch: &PaperInfo) -> Edge {
    Edge {
        from: oak.id.clone(),
        to: birch.id.clone(),
        kind: Kind::Extension,
        reason: "Birch adds pruning to Oak's search".into(),
        basis: Basis::Reading {
            first: (
                Source::Pdf {
                    sha: oak.sha.unwrap(),
                    page: 3,
                    boxes: vec![Rect10000([10, 20, 100, 200])],
                },
                "Oak searches a graph.".into(),
            ),
            second: (
                Source::Pdf {
                    sha: birch.sha.unwrap(),
                    page: 5,
                    boxes: vec![Rect10000([30, 40, 150, 220])],
                },
                "Birch adds pruning.".into(),
            ),
        },
    }
}

fn draw(
    ctx: &Context,
    width: f32,
    pane: &mut Pane,
    cx: &mut Desk,
    thread: TaskId,
    events: Vec<Event>,
) -> (geometry::Scene, bool) {
    let mut split_seen = false;
    let scene = geometry::draw(ctx, width, events, |ui| {
        let mut side = pane.split(ui, cx, thread);
        split_seen = side.is_some();
        let ui = side.as_mut().unwrap_or(ui);
        ui.label(DRAFT);
    });
    (scene, split_seen)
}

fn click_at(
    ctx: &Context,
    width: f32,
    pane: &mut Pane,
    cx: &mut Desk,
    thread: TaskId,
    pos: Pos2,
) -> geometry::Scene {
    let mut last = None;
    for pressed in [true, false] {
        let (scene, _) = draw(
            ctx,
            width,
            pane,
            cx,
            thread,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        last = Some(scene);
    }
    last.unwrap()
}

#[tokio::test]
async fn trail_branch_click_exclude_restore_and_undo_do_not_change_its_sibling() {
    let (dir, mut cx, oak, birch, thread) = setup(true).await;
    let cedar = paper_info(dir.path(), "cedar", "Cedar Graph Search", 3);
    cx.papers.push(cedar.clone());
    let members = cx.project_id;
    for paper in &mut cx.papers {
        paper.projects.push(members);
    }
    let papers = vec![
        flow_paper(&oak, "2018"),
        flow_paper(&birch, "2021"),
        flow_paper(&cedar, "2021"),
    ];
    let mut sibling = reading_edge(&oak, &cedar);
    sibling.kind = Kind::Comparison;
    sibling.reason = "Cedar compares another search path".into();
    assert!(!directional(&sibling));
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        true,
        papers,
        vec![reading_edge(&oak, &birch), sibling],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let press = |pane: &mut Pane, cx: &mut Desk, name: &str| {
        let (scene, _) = draw(&ctx, 1150., pane, cx, thread, vec![]);
        click_at(&ctx, 1150., pane, cx, thread, scene.button(name).center());
    };
    let (scene, _) = draw(&ctx, 1150., &mut pane, &mut cx, thread, vec![]);
    assert_eq!(
        scene.buttons(OAK_TITLE).len(),
        1,
        "a branch has one shared root"
    );
    // A narrow side-by-side pane still exposes the selected branch controls before
    // the project-wide actions; wrapping must not overlap the adjacent hit targets.
    let (compact, _) = draw(&ctx, 740., &mut pane, &mut cx, thread, vec![]);
    let pin = compact.button("Pin");
    let exclude = compact.button("Exclude");
    assert!(!pin.intersects(exclude));
    assert!(exclude.bottom() <= compact.button("Undo").top());
    press(&mut pane, &mut cx, "R1");
    press(&mut pane, &mut cx, "Exclude");
    assert_eq!(pane.review.draft.edge_mark(0), Mark::Excluded);
    assert_eq!(pane.review.draft.edge_mark(1), Mark::Normal);
    assert!(pane.review.saved.is_empty(), "a preview is not applied");
    press(&mut pane, &mut cx, "Pin");
    assert_eq!(pane.review.draft.edge_mark(0), Mark::Pinned);
    press(&mut pane, &mut cx, "Undo");
    assert_eq!(pane.review.draft.edge_mark(0), Mark::Excluded);
    press(&mut pane, &mut cx, OAK_TITLE);
    press(&mut pane, &mut cx, "Exclude");
    assert_eq!(pane.review.draft.edge_mark(1), Mark::Excluded);
    press(&mut pane, &mut cx, "Use normally");
    assert_eq!(pane.review.draft.edge_mark(1), Mark::Normal);
    assert!(
        cx.queue.is_empty(),
        "none of these choices opens or sends sources"
    );
}

#[tokio::test]
async fn trail_new_reason_can_be_declined_without_changing_an_applied_decision() {
    let (_dir, _cx, oak, birch, _thread) = setup(false).await;
    let papers = vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")];
    let original = reading_edge(&oak, &birch);
    let mut saved = Direction::new(&papers, std::slice::from_ref(&original));
    saved.set_edge(0, Mark::Excluded);
    saved.comments[0] = "Keep as a counterexample".into();
    saved.focus = "Test the competing explanation".into();
    saved.revision = 7;
    let mut next = original;
    next.reason = "Birch changes the pruning threshold".into();
    let mut review = Review::from_saved(saved.clone());
    review.offer(&papers, &[next]).unwrap();
    assert_eq!(review.draft.edges.len(), 2);
    assert_eq!(review.draft.edge_mark(1), Mark::Excluded);
    review.mark(Pick::Edge(1), Mark::Pinned);
    assert_eq!(
        review.draft.edge_mark(0),
        Mark::Excluded,
        "only the chosen interpretation changes"
    );
    assert_eq!(review.draft.comments[0], "Keep as a counterexample");
    review.decline(1);
    assert_eq!(review.draft, saved);
    review.undo();
    assert_eq!(
        review.draft.edges[1].reason,
        "Birch changes the pruning threshold"
    );
    assert_eq!(review.saved, saved);
    review.clear();
    assert!(review.draft.is_empty());
    assert_eq!(
        review.draft.revision, 7,
        "clear must compare against the saved revision"
    );
    review.undo();
    assert_eq!(review.draft.comments[0], "Keep as a counterexample");
}
fn open_pdf_intent(cx: &Desk) -> Option<(Option<u32>, Vec<Rect10000>, Revision)> {
    cx.queue.iter().find_map(|intent| match intent {
        Intent::OpenPdf {
            sha, page, boxes, ..
        } => Some((*page, boxes.clone(), (*sha).unwrap())),
        _ => None,
    })
}

#[tokio::test]
async fn wide_split_shows_the_explicit_hop_beside_the_conversation() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(split);
    assert!(pane.is_open());
    let from = scene.button(OAK_TITLE);
    let to = scene.button(BIRCH_TITLE);
    let hop = scene.button("R1");
    assert!(from.bottom() < hop.center().y && hop.center().y < to.top());
    assert!(
        scene
            .full_text("Birch adds pruning to Oak's search")
            .height()
            > 0.
    );
    assert!(directional(&pane.edges[0]));
    let draft = scene.full_text(DRAFT);
    let heading = scene.text("Paper trail", 1, false);
    assert!(
        draft.right() < heading.left(),
        "conversation stays left of the trail"
    );
}

#[tokio::test]
async fn paper_endpoint_opens_the_whole_paper_without_invented_highlight() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.button(BIRCH_TITLE).center(),
    );
    assert!(
        cx.queue.is_empty(),
        "selecting a node is not a file-open command"
    );
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("Open PDF").center(),
    );
    let (page, boxes, sha) = open_pdf_intent(&cx).expect("the node's PDF opens");
    assert_eq!(page, None);
    assert!(boxes.is_empty());
    assert_eq!(sha, birch.sha.unwrap());
}

#[tokio::test]
async fn excerpt_links_open_the_exact_cited_pages() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    let target = scene.text("Original · Page 5", 1, false);
    click_at(&ctx, 1000., &mut pane, &mut cx, thread, target.center());
    let (page, boxes, sha) = open_pdf_intent(&cx).expect("excerpt click opens the cited page");
    assert_eq!(page, Some(5));
    assert_eq!(boxes, vec![Rect10000([30, 40, 150, 220])]);
    assert_eq!(sha, birch.sha.unwrap());
}

#[tokio::test]
async fn trail_distinguishes_two_readings_with_the_same_words_but_different_boxes() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let first = reading_edge(&oak, &birch);
    let mut second = first.clone();
    let Basis::Reading {
        second: (Source::Pdf { boxes, .. }, _),
        ..
    } = &mut second.basis
    else {
        unreachable!()
    };
    *boxes = vec![Rect10000([600, 240, 800, 320])];
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![first, second],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("R2").center(),
    );
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.full_text("Original · Page 5").center(),
    );
    assert_eq!(
        open_pdf_intent(&cx),
        Some((
            Some(5),
            vec![Rect10000([600, 240, 800, 320])],
            birch.sha.unwrap()
        ))
    );
}

#[tokio::test]
async fn trail_saved_direction_can_be_reopened_and_cleared_after_a_source_changes() {
    use crate::flow::research::direction as project;
    use rd_store::Table;
    let (_dir, mut cx, oak, birch, thread) = setup(true).await;
    let papers = vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")];
    let library = format!("{}/library", cx.workspace_id);
    for (info, paper) in cx.papers.iter_mut().zip(&papers) {
        info.projects.push(cx.project_id);
        let row = rd_library::Paper {
            id: paper.id,
            key: paper.title.replace(' ', ""),
            meta: rd_library::Candidate {
                title: paper.title.clone(),
                year: paper.year.clone(),
                sha: paper.sha,
                ..Default::default()
            },
            ..Default::default()
        };
        cx.store
            .put(Table::Paper, &library, &row.id.to_string(), &row)
            .unwrap();
        cx.store
            .put(
                Table::ProjectPaper,
                &library,
                &format!("{}:{}", cx.project_id, row.id),
                &(cx.project_id, row.id),
            )
            .unwrap();
    }
    let mut saved = Direction::new(&papers, &[reading_edge(&oak, &birch)]);
    saved.set_node(1, Mark::Pinned);
    saved.comments[0] = "Compare candidate budgets".into();
    saved.focus = "Find a competing explanation".into();
    project::apply(&cx, &mut saved).unwrap();
    cx.papers[1].sha = Some(Revision::of(b"replacement version"));
    let mut pane = Pane::default();
    assert!(pane.open_current(&cx, thread));
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, _) = draw(&ctx, 1150., &mut pane, &mut cx, thread, vec![]);
    click_at(
        &ctx,
        1150.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("Clear direction").center(),
    );
    assert_eq!(project::load(&cx).unwrap(), saved);
    let (scene, _) = draw(&ctx, 1150., &mut pane, &mut cx, thread, vec![]);
    click_at(
        &ctx,
        1150.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("Apply to AI Research").center(),
    );
    let cleared = project::load(&cx).unwrap();
    assert!(cleared.is_empty() && cleared.revision > saved.revision);
    // No in-memory undo survives the end of the original conversation.
    drop(pane);
    let mut reopened = Pane::default();
    let new_thread = TaskId::new();
    assert!(reopened.open_current(&cx, new_thread));
    let press = |pane: &mut Pane, cx: &mut Desk, label: &str| {
        let (scene, _) = draw(&ctx, 1150., pane, cx, new_thread, vec![]);
        click_at(
            &ctx,
            1150.,
            pane,
            cx,
            new_thread,
            scene.button(label).center(),
        );
    };
    press(&mut reopened, &mut cx, "Undo");
    assert!(
        reopened.review.draft.is_empty(),
        "an inaccessible old edition must not reappear"
    );
    cx.papers[1].sha = birch.sha;
    press(&mut reopened, &mut cx, "Undo");
    assert_eq!(reopened.review.draft.nodes[1], Mark::Pinned);
    assert_eq!(
        reopened.review.draft.comments[0],
        "Compare candidate budgets"
    );
    assert_eq!(reopened.review.draft.focus, "Find a competing explanation");
    assert_eq!(reopened.review.draft.revision, cleared.revision);
    assert_eq!(
        project::load(&cx).unwrap(),
        cleared,
        "Undo previews, not publishes"
    );
    press(&mut reopened, &mut cx, "Apply to AI Research");
    let restored = project::load(&cx).unwrap();
    assert!(restored.revision > cleared.revision);
    saved.revision = restored.revision;
    assert_eq!(restored, saved);
    assert!(cx.queue.is_empty());
}

#[tokio::test]
async fn reference_edge_opens_the_real_citing_page() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    let edge = Edge {
        from: oak.id.clone(),
        to: birch.id.clone(),
        kind: Kind::Related,
        reason: "Oak is mentioned in Birch's evaluation setup".into(),
        basis: Basis::Reference { page: 7 },
    };
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![edge],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(
        scene
            .full_text("Mentioned on page 7 of the citing paper")
            .height()
            > 0.
    );
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("Open page 7").center(),
    );
    let (page, boxes, sha) = open_pdf_intent(&cx).expect("reference click opens the citing page");
    assert_eq!(page, Some(7));
    assert!(boxes.is_empty());
    assert_eq!(sha, birch.sha.unwrap());
}

#[tokio::test]
async fn narrow_split_stacks_above_the_conversation_with_an_explicit_back() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, split) = draw(&ctx, 520., &mut pane, &mut cx, thread, vec![]);
    assert!(split);
    let heading = scene.text("Paper trail", 1, false);
    let draft = scene.full_text(DRAFT);
    assert!(
        heading.top() < draft.top(),
        "trail stays above the conversation"
    );
    assert!(
        draft.top() > 120.,
        "conversation starts below the compact trail"
    );
    click_at(
        &ctx,
        520.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("Back to conversation").center(),
    );
    assert!(!pane.is_open(), "back closes the trail");
    let (scene, split) = draw(&ctx, 520., &mut pane, &mut cx, thread, vec![]);
    assert!(!split);
    assert!(
        scene.full_text(DRAFT).height() > 0.,
        "the draft survives close"
    );
    // Reopening restores the same trail beside the same draft.
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let (scene, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(split && pane.is_open());
    assert!(scene.button(OAK_TITLE).height() > 0.);
    assert!(scene.full_text(DRAFT).height() > 0.);
}

#[tokio::test]
async fn resizing_the_window_keeps_the_trail_open_and_the_draft_visible() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (wide, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    let wide_left = wide.text("Paper trail", 1, false).left();
    let (narrower, split) = draw(&ctx, 760., &mut pane, &mut cx, thread, vec![]);
    assert!(split && pane.is_open());
    assert!(narrower.text("Paper trail", 1, false).left() < wide_left);
    assert!(narrower.button(BIRCH_TITLE).height() > 0.);
    assert!(narrower.full_text(DRAFT).height() > 0.);
    let (stacked, split) = draw(&ctx, 520., &mut pane, &mut cx, thread, vec![]);
    assert!(split && pane.is_open());
    assert!(stacked.button(OAK_TITLE).height() > 0.);
    assert!(stacked.full_text(DRAFT).height() > 0.);
}

#[tokio::test]
async fn thread_project_and_version_changes_invalidate_the_pane() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    // A different thread never inherits this pane.
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let (_, split) = draw(&ctx, 1000., &mut pane, &mut cx, TaskId::new(), vec![]);
    assert!(!split && !pane.is_open());
    // A changed paper version invalidates the frozen trail.
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    cx.papers[0].sha = Some(Revision([9; 32]));
    let (_, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(!split && !pane.is_open());
    // Switching project invalidates a project trail.
    let (_dir, mut cx, oak, birch, thread) = setup(true).await;
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        true,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![reading_edge(&oak, &birch)],
    );
    let other = cx.add_project("课题二".into());
    cx.change_project(other);
    let (_, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(!split && !pane.is_open());
}

#[tokio::test]
async fn closed_pane_leaves_the_original_chat_unsplit() {
    let (_dir, mut cx, _oak, _birch, thread) = setup(false).await;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut pane = Pane::default();
    assert!(!pane.is_open());
    let (scene, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(!split);
    assert!(scene.full_text(DRAFT).height() > 0.);
}

#[tokio::test]
async fn cycles_duplicates_and_unknown_endpoints_are_bounded_at_open() {
    let (_dir, cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    let forward = reading_edge(&oak, &birch);
    let mut backward = reading_edge(&birch, &oak);
    backward.reason = "Oak responds to Birch's pruning criticism".into();
    let mut unknown = reading_edge(&oak, &birch);
    unknown.to = rd_core::PaperId(uuid::Uuid::from_u128(9999));
    pane.open(
        &cx,
        thread,
        false,
        vec![
            flow_paper(&oak, "2018"),
            flow_paper(&oak, "2018"),
            flow_paper(&birch, "2021"),
        ],
        vec![forward.clone(), forward, backward, unknown],
    );
    assert_eq!(pane.papers.len(), 2);
    assert_eq!(pane.edges.len(), 2);
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut cx = cx;
    let (scene, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(split);
    assert!(
        scene
            .full_text("Birch adds pruning to Oak's search")
            .height()
            > 0.
    );
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("R2").center(),
    );
    let (scene, _) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(
        scene
            .full_text("Oak responds to Birch's pruning criticism")
            .height()
            > 0.
    );
}

#[tokio::test]
async fn record_hop_uses_a_dotted_connector_and_ends_with_the_target_paper() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    let edge = Edge {
        from: oak.id.clone(),
        to: birch.id.clone(),
        kind: Kind::Extension,
        reason: "Birch extends Oak's graph search with pruning".into(),
        basis: Basis::Record,
    };
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![edge],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(split);
    assert!(!directional(&pane.edges[0]));
    assert_eq!(scene.buttons(BIRCH_TITLE).len(), 1);
    assert!(scene.button("R1").top() < scene.button(BIRCH_TITLE).top());
}

#[tokio::test]
async fn passage_hop_quotes_the_method_page_and_opens_it_without_highlight() {
    let (_dir, mut cx, oak, birch, thread) = setup(false).await;
    let mut pane = Pane::default();
    let edge = Edge {
        from: oak.id.clone(),
        to: birch.id.clone(),
        kind: Kind::Related,
        reason: "Oak's method is described in Birch's background".into(),
        basis: Basis::Passage {
            page: 9,
            quote: "Oak's pruning is used as the starting point for our search.".into(),
        },
    };
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        vec![edge],
    );
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let (scene, split) = draw(&ctx, 1000., &mut pane, &mut cx, thread, vec![]);
    assert!(split);
    assert!(
        scene
            .full_text("Oak's pruning is used as the starting point for our search.")
            .height()
            > 0.
    );
    assert!(
        scene
            .full_text(&format!("Method passage · p. 9 · {BIRCH_TITLE}"))
            .height()
            > 0.
    );
    assert!(
        scene
            .full_text("Author statement · check the original")
            .height()
            > 0.
    );
    assert!(
        !directional(&pane.edges[0]),
        "a citation page is not descent evidence"
    );
    click_at(
        &ctx,
        1000.,
        &mut pane,
        &mut cx,
        thread,
        scene.button("Open page 9").center(),
    );
    let (page, boxes, sha) = open_pdf_intent(&cx).expect("passage click opens the cited page");
    assert_eq!(page, Some(9));
    assert!(boxes.is_empty());
    assert_eq!(sha, birch.sha.unwrap());
}

#[tokio::test]
async fn comparisons_keep_supplied_order_instead_of_forming_an_ancestry_chain() {
    let (_dir, cx, oak, birch, thread) = setup(false).await;
    let carol = Paper {
        id: rd_core::PaperId(uuid::Uuid::from_u128(7003)),
        sha: None,
        title: "Carol Graph Search".into(),
        year: "2022".into(),
    };
    let edge = |from: &rd_core::PaperId, to: &rd_core::PaperId, kind: Kind, reason: &str| Edge {
        from: from.clone(),
        to: to.clone(),
        kind,
        reason: reason.into(),
        basis: Basis::Record,
    };
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![
            flow_paper(&oak, "2018"),
            flow_paper(&birch, "2021"),
            carol.clone(),
        ],
        vec![
            edge(&carol.id, &oak.id, Kind::Comparison, "comp-ca"),
            edge(&carol.id, &oak.id, Kind::Extension, "ext-ca"),
            edge(&birch.id, &oak.id, Kind::Comparison, "comp-ba"),
        ],
    );
    let comparisons: Vec<&str> = pane
        .edges
        .iter()
        .filter(|edge| edge.kind == Kind::Comparison)
        .map(|edge| edge.reason.as_str())
        .collect();
    assert_eq!(comparisons, vec!["comp-ca", "comp-ba"]);
}

#[tokio::test]
async fn strongest_edges_survive_the_cap_even_when_supplied_late() {
    let (_dir, cx, oak, birch, thread) = setup(false).await;
    let mut edges: Vec<Edge> = (0..140)
        .map(|i| Edge {
            from: oak.id.clone(),
            to: birch.id.clone(),
            kind: Kind::Related,
            reason: format!("weak lead {i}"),
            basis: Basis::Record,
        })
        .collect();
    edges.push(reading_edge(&oak, &birch));
    let mut pane = Pane::default();
    pane.open(
        &cx,
        thread,
        false,
        vec![flow_paper(&oak, "2018"), flow_paper(&birch, "2021")],
        edges,
    );
    assert_eq!(pane.edges.len(), MAX_EDGES);
    assert!(matches!(pane.edges[0].basis, Basis::Reading { .. }));
    assert_eq!(
        pane.edges
            .iter()
            .filter(|edge| matches!(edge.basis, Basis::Record))
            .count(),
        MAX_EDGES - 1
    );
}

#[tokio::test]
async fn paper_cap_preserves_the_strongest_endpoints() {
    let (_dir, cx, _oak, _birch, thread) = setup(false).await;
    let papers: Vec<Paper> = (0..70)
        .map(|i| Paper {
            id: rd_core::PaperId(uuid::Uuid::from_u128(8000 + i)),
            sha: None,
            title: format!("Paper {i}"),
            year: "2020".into(),
        })
        .collect();
    let mut edges: Vec<Edge> = (0..10)
        .map(|i| Edge {
            from: papers[i].id.clone(),
            to: papers[i + 1].id.clone(),
            kind: Kind::Related,
            reason: format!("weak {i}"),
            basis: Basis::Record,
        })
        .collect();
    edges.push(Edge {
        from: papers[68].id.clone(),
        to: papers[69].id.clone(),
        kind: Kind::Related,
        reason: "method context".into(),
        basis: Basis::Passage {
            page: 3,
            quote: "starting point".into(),
        },
    });
    let mut pane = Pane::default();
    pane.open(&cx, thread, false, papers.clone(), edges);
    assert_eq!(pane.papers.len(), MAX_PAPERS);
    assert!(pane.papers.iter().any(|paper| paper.id == papers[68].id));
    assert!(pane.papers.iter().any(|paper| paper.id == papers[69].id));
    assert!(
        pane.edges
            .iter()
            .any(|edge| matches!(edge.basis, Basis::Passage { .. }))
    );
}
