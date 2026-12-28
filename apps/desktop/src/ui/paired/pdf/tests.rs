use super::*;
use crate::flow::discussions::{Anchor, Origin};
use rd_reader::PdfWorker;

fn discussion(target: &Target) -> Discussion {
    Discussion {
        id: TaskId::new(),
        workspace: target.workspace,
        project: target.project,
        origin: Origin::Library,
        query: "What does Figure 1 show?".into(),
        answer: "An illustration.".into(),
        model: "local".into(),
        anchors: vec![Anchor {
            ordinal: Some(1),
            source: Source::Pdf {
                sha: target.sha,
                page: target.page,
                boxes: target.boxes.clone(),
            },
            excerpt: target.excerpt.clone(),
        }],
    }
}

fn caption(path: PathBuf, sha: Revision, page: u32, prefix: &str) -> anyhow::Result<Target> {
    let worker = PdfWorker::new()?;
    let doc = worker.open(&path, Some(sha), None)?;
    let layout = worker.layout(doc.sha, page)?;
    let line = layout
        .blocks
        .iter()
        .flat_map(|b| &b.lines)
        .find(|l| {
            l.text.trim().starts_with(prefix) && rd_reader::reflow::caption_label(&l.text).is_some()
        })
        .expect("native caption");
    Ok(Target {
        workspace: WorkspaceId::new(),
        project: Some(ProjectId::new()),
        path,
        sha,
        page,
        boxes: vec![line.bounds],
        excerpt: line.text.trim().into(),
    })
}

fn load(target: &Target, rows: Vec<Discussion>) -> rd_core::Result<Loaded> {
    load::page(
        target,
        None,
        target.page,
        1024,
        4096,
        load::Links::New(Arc::new(rows)),
        || false,
    )
}

#[test]
fn native_figure_links_only_exact_in_scope_turns_and_offers_all_overlapping_answers(
) -> anyhow::Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-paired-pdf-")
        .tempdir()?;
    let path = dir.path().join("original.pdf");
    let bytes = xtask::fixtures::paper_pdf();
    std::fs::write(&path, &bytes)?;
    let mut target = caption(path, Revision::of(&bytes), 1, "Figure 1.")?;
    let a = discussion(&target);
    let b = discussion(&target);
    let mut other = discussion(&target);
    other.project = Some(ProjectId::new());
    let mut stale = discussion(&target);
    stale.anchors[0].excerpt.push('!');
    let mut foreign = discussion(&target);
    foreign.workspace = WorkspaceId::new();
    let loaded = load(&target, vec![other, a.clone(), stale, b.clone(), foreign])?;
    assert_eq!(loaded.doc.pages, 3);
    assert_eq!(loaded.image.resolution()[0], 1024);
    assert!(loaded.image.resolution()[1] > 1300);
    let marks = &loaded.marks;
    assert_eq!(marks.items.len(), 1);
    let graphic = pos2(0.25, 0.60);
    let caption = marks.items[0].lines[0].center();
    for at in [graphic, caption] {
        let ids: Vec<_> = marks.hit(at).iter().map(|link| marks.rows[link.row].id).collect();
        assert_eq!(ids, [a.id, b.id]);
    }
    assert!(marks.hit(pos2(0.75, 0.60)).is_empty());
    let viewport = vec2(480., 240.);
    let sheet = vec2(960., 1242.);
    let offset = marks.initial_offset(sheet, viewport);
    assert!((caption.y * sheet.y - offset.y - viewport.y / 2.).abs() < 2.);
    assert!(offset.x < 80.);

    target.excerpt.push('!');
    assert!(load(&target, vec![]).is_err());
    target.excerpt.pop();
    target.boxes[0].0[0] -= 1;
    assert!(
        load(&target, vec![]).is_err(),
        "covering the same text is not a native box"
    );
    target.excerpt.clear();
    assert!(load(&target, vec![a.clone()])?.marks.items.is_empty());
    target.excerpt = "page reference".into();
    target.boxes.clear();
    assert!(load(&target, vec![a])?.marks.items.is_empty());
    target.sha = Revision::of(b"a different edition");
    assert!(load(&target, vec![]).is_err());
    Ok(())
}

#[test]
fn rotating_a_fitted_page_tracks_the_quote_but_not_after_scrolling_away() {
    let text = Rect::from_min_max(pos2(0.06, 0.12), pos2(0.48, 0.22));
    let marks = Marks {
        rows: Arc::new(vec![]),
        items: vec![Mark { lines: vec![text], graphic: None, primary: true, turns: vec![] }],
    };
    let sheet = vec2(1120., 1450.);
    let pane = vec2(1120., 320.);
    let fitted = Position { sheet: vec2(560., 725.), pane: vec2(560., 754.), offset: Vec2::ZERO };
    let offset = fitted.reflow(&marks, sheet, pane);
    let visible = Rect::from_min_size(offset.to_pos2(), pane);
    for p in [text.min, text.max] {
        assert!(visible.contains((p.to_vec2() * sheet).to_pos2()));
    }
    let manual = Position { sheet, pane, offset: vec2(0., 900.) };
    let after = manual.reflow(&marks, sheet, vec2(1120., 370.));
    assert!((after.y - 875.).abs() < 1., "a manual scroll must not snap back to the quote");
}

#[tokio::test]
async fn replacing_a_pending_open_keeps_the_new_page_and_rejects_a_removed_version() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-paired-view-").tempdir()?;
    let bytes = xtask::fixtures::paper_pdf();
    let path = dir.path().join("original.pdf");
    std::fs::write(&path, &bytes)?;
    let sha = Revision::of(&bytes);
    let mut cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    cx.papers.push(crate::desk::PaperInfo {
        id: rd_core::PaperId::new(),
        title: "Recall".into(),
        key: "recall".into(),
        bibtex: String::new(),
        report: None,
        pdf: Some(path),
        sha: Some(sha),
        projects: vec![],
    });
    let mut viewer = Viewer::default();
    let ctx = egui::Context::default();
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
    let draw = |viewer: &mut Viewer, cx: &mut Desk, page| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(490., 340.))),
            ..Default::default()
        };
        let source = Source::Pdf { sha, page, boxes: vec![] };
        ctx.run_ui(input, |ui| {
            assert!(viewer.show(ui, cx, &source, "").is_none());
        }).drop_without_applying_deltas();
    };
    draw(&mut viewer, &mut cx, 1);
    draw(&mut viewer, &mut cx, 2);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let view = viewer.view.as_ref().unwrap();
            assert!(view.error.is_none(), "{:?}", view.error);
            if let Some(sheet) = &view.sheet {
                let [w, h] = sheet.texture.resolution();
                assert!(w > h, "only page two is landscape");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            draw(&mut viewer, &mut cx, 2);
        }
    }).await?;
    viewer.view.as_mut().unwrap().zoom = 1.25;
    draw(&mut viewer, &mut cx, 2);
    assert!(viewer.view.as_ref().unwrap().position.as_ref().unwrap().sheet.x > 550.);
    cx.papers.clear();
    draw(&mut viewer, &mut cx, 2);
    assert!(viewer.view.is_none(), "a removed catalog version must not keep its texture");
    Ok(())
}

#[test]
#[ignore = "Opt-in: RD_HNSW_PDF must point to the public HNSW manuscript; needs bundled PDFium"]
fn hnsw_native_figure_and_table_open_on_the_cited_column() -> anyhow::Result<()> {
    let path = PathBuf::from(std::env::var("RD_HNSW_PDF")?);
    anyhow::ensure!(path.is_absolute());
    let sha = "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8".parse()?;
    let figure = caption(path.clone(), sha, 3, "Fig")?;
    let mut table = caption(path, sha, 10, "TABLE 3")?;
    table.workspace = figure.workspace;
    table.project = figure.project;
    let mut turn = discussion(&figure);
    let mut second = discussion(&table).anchors.pop().unwrap();
    second.ordinal = Some(2);
    turn.anchors.push(second);
    for (anchor, target) in [&figure, &table].into_iter().enumerate() {
        let loaded = load(target, vec![turn.clone()])?;
        let mark = &loaded.marks.items[0];
        let region = mark.graphic.expect("unambiguous native caption region");
        assert!(region.right() < 0.505);
        assert_eq!(loaded.marks.hit(region.center()), [Backlink { row: 0, anchor }]);
        assert_eq!(loaded.marks.rows[0].id, turn.id);
    }
    Ok(())
}
