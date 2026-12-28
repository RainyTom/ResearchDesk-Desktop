use super::*;
use crate::{
    flow::lab::{self, Opened, Work},
    ui::lab::Panel,
};
use egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
use rd_core::RootId;
use rd_store::{Batch, Store, Table};

fn frame(
    ctx: &Context,
    panel: &mut Panel,
    cx: &mut Desk,
    events: Vec<Event>,
) -> HashMap<String, Rect> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 640.))),
        events,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| panel.show(ui, cx));
    let labels = output
        .shapes
        .iter()
        .filter_map(|s| {
            let Shape::Text(text) = &s.shape else {
                return None;
            };
            Some((
                text.galley.text().to_owned(),
                text.galley.rect.translate(text.pos.to_vec2()),
            ))
        })
        .collect();
    output.drop_without_applying_deltas();
    labels
}

#[tokio::test]
async fn first_run_and_folder_actions_fit_the_project_pane() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-lab-layout-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Experiment layout".into());
    cx.change_project(project);
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    for width in [290., 450., 900.] {
        cx.section = Section::Code;
        let scene = kit::geometry::draw(&ctx, width, vec![], |ui| panel.show(ui, &mut cx));
        let link = scene.full_text(tr!("Link code folder", "挂接已有工程"));
        let git = scene.full_text(tr!("Clone from Git…", "从 Git 导入…"));
        assert!(!link.intersects(git));
        cx.section = Section::Experiments;
        let scene = kit::geometry::draw(&ctx, width, vec![], |ui| panel.show(ui, &mut cx));
        let new = scene.full_text(tr!("Manual setup", "手动配置"));
        let import = scene.full_text(tr!("Link existing run…", "关联已有运行…"));
        assert!(!new.intersects(import));
        scene.full_text(tr!("Open project papers", "打开课题论文"));
        scene.full_text(tr!("Open code", "打开工程"));
    }
    Ok(())
}

#[tokio::test]
async fn clean_resource_dispatches_only_the_selected_version_and_lines() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-code-dispatch-")
        .tempdir()?;
    let mut cx = Desk::new(
        Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("Source".into());
    cx.change_project(project);
    cx.section = Section::Code;
    let folder = dir.path().join("工程");
    std::fs::create_dir(&folder)?;
    std::fs::write(
        folder.join("main.rs"),
        "private_first\r\n选区\r\nthird\r\nprivate_last\r\n",
    )?;
    let mut batch = Batch::default();
    let root = lab::stage_folder(&cx, &cx.key(), &mut batch, &folder, &[])?;
    cx.store.put_batch(batch)?;
    let mut panel = Panel::default();
    let loaded = Work::new(&cx)?.load()?;
    panel
        .state
        .handle(&mut panel.jobs, &mut cx, TaskId::new(), loaded);
    let file = FileRef {
        root,
        path: RelPath::new("main.rs")?,
    };
    let sha = cx.roots.read_text(&file)?.revision.unwrap();
    let lines = LineSpan { start: 2, end: 3 };
    cx.queue.clear();
    panel.receive(
        Intent::JumpText {
            file: file.clone(),
            lines,
            sha,
        },
        &mut cx,
    );
    let task = panel.state.code.opening.unwrap();
    let opened = Work::new(&cx)?.open(file.clone(), Some(2), Some((sha, lines)))?;
    panel.state.code_event(&mut cx, task, opened);
    panel.receive(Intent::Save, &mut cx);
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let labels = frame(&ctx, &mut panel, &mut cx, vec![]);
    assert!(!labels.contains_key(tr!("New file", "新建文件")));
    assert!(!labels.contains_key(tr!("Save", "保存")));
    assert!(!labels.keys().any(|s| s.contains("private_first")));
    assert!(cx.queue.is_empty() && panel.pending_edit(None).is_none());
    for label in [
        tr!("Open with…", "打开方式…"),
        tr!("Ask project chat", "询问课题 AI"),
        tr!("Show in Explorer", "在资源管理器中显示"),
    ] {
        let pos = labels[label].center();
        for pressed in [true, false] {
            let click = Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                &ctx,
                &mut panel,
                &mut cx,
                vec![Event::PointerMoved(pos), click],
            );
        }
    }
    let Some(Intent::Handoff { target, scope }) = cx.queue.pop_front() else {
        panic!("expected handoff")
    };
    assert!(
        matches!(&target, ToolTarget::CodeLocation { file: f, lines: span, sha: rev } if *f == file && *span == lines && *rev == sha)
    );
    crate::flow::tools::plan(&cx, target, scope)?;
    let Some(Intent::Ask { sources, .. }) = cx.queue.pop_front() else {
        panic!("expected chat draft")
    };
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].excerpt, "选区\nthird");
    assert_eq!(
        sources[0].source,
        Source::Text {
            file: file.clone(),
            sha,
            lines
        }
    );
    assert!(
        matches!(cx.queue.pop_front(), Some(Intent::Explorer(ExplorerTarget::File(f))) if f == file)
    );
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn recovery_preserves_other_roots_and_never_rebases_on_a_conflicting_save() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-code-dispatch-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("工程草稿验收".into());
    cx.change_project(project);
    cx.section = Section::Code;
    let mut original = Work::create_file(RootId::new(), "src/main.rs")?;
    original.text = "原文\n".into();
    original.bom = true;
    original.revision = Some(Revision::of("\u{feff}原文\r\n".as_bytes()));
    let file = original.file.clone();
    let new = Work::create_file(RootId::new(), "src/main.rs")?;
    let work = Work::new(&cx)?;
    let mut index = vec![];
    work.draft(&original, Some("改后\n"), &mut index)?;
    work.draft(&new, Some(""), &mut index)?;
    let mut panel = Panel::default();
    panel.state.work = Some(work.clone());
    panel
        .state
        .handle(&mut panel.jobs, &mut cx, TaskId::new(), work.load()?);
    let creation = panel.pending_edit(Some(&new.file)).unwrap();
    assert_eq!(creation.before, None);
    let task = TaskId::new();
    panel.state.code.current = Some(file.clone());
    panel.state.code.opening = Some(task);
    panel.state.code_event(
        &mut cx,
        task,
        Message::Opened(Opened {
            document: original.clone(),
            draft: None,
            line: None,
            exact: false,
        }),
    );
    let change = panel.pending_edit(None).unwrap();
    assert_eq!(change.before, original.revision);
    assert_eq!(change.after, "\u{feff}改后\r\n");
    cx.queue.clear();
    panel.receive(Intent::Save, &mut cx);
    assert!(matches!(cx.queue.pop_front(), Some(Intent::Propose(c)) if c == change));
    original.text = "外部版本".into();
    original.revision = Some(Revision::of(original.text.as_bytes()));
    panel.receive(Intent::Saved(original), &mut cx);
    panel.receive(Intent::Save, &mut cx);
    assert!(cx.queue.is_empty());
    assert_eq!(panel.pending_edit(Some(&file)), Some(change));
    panel.discard_file(&file, &mut cx);
    assert_eq!(panel.pending_edit(None), Some(creation));
    assert_eq!(
        cx.store
            .get::<Vec<FileRef>>(Table::Draft, &cx.key(), "lab/index")?,
        Some(vec![new.file.clone()])
    );
    panel.discard_file(&new.file, &mut cx);
    assert!(panel.pending_edit(None).is_none());
    assert!(
        cx.store
            .get::<Vec<FileRef>>(Table::Draft, &cx.key(), "lab/index")?
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn open_with_refuses_a_late_draft_and_its_folder_without_writing_either() -> Result<()> {
    use crate::app::{Confirmation, Workbench};
    use crate::flow::tools::{self, OpenAdapter, OpenApp};
    use rd_core::Decision;
    let temp = tempfile::Builder::new()
        .prefix("rd-dirty-handoff-")
        .tempdir()?;
    let mut cx = Desk::new(
        Store::open(&temp.path().join("settings"))?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("Source".into());
    cx.change_project(project);
    let folder = temp.path().join("work");
    std::fs::create_dir(&folder)?;
    let root = RootId::new();
    cx.roots
        .register(root, &folder, rd_platform::RootKind::Project)?;
    cx.project_roots.push((root, folder.clone()));
    let file = FileRef {
        root,
        path: RelPath::new("main.rs")?,
    };
    std::fs::write(folder.join(&file.path), b"disk")?;
    let original = cx.roots.read_text(&file)?;
    let exe = temp.path().join("Local editor.exe");
    std::fs::write(&exe, b"intentionally not runnable")?;
    let ctx = Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut bench = Workbench::new(&cc, cx, Ok(Default::default()));

    let plan = tools::plan(
        &bench.cx,
        ToolTarget::ProjectFile(file.clone()),
        bench.cx.scope(),
    )?;
    bench.offer_tool(
        plan,
        &OpenApp::Program {
            exe: exe.clone(),
            adapter: OpenAdapter::File,
        },
        false,
    );
    let staged = bench.pending.take().expect("clean file can be reviewed");
    let Confirmation::Handoff(request, _) = staged.action else {
        panic!("wrong operation")
    };
    bench.panels.lab.state.code.restore_draft(Draft {
        original,
        text: "unsaved research".into(),
    });
    let permit = bench.cx.gate.decide(staged.id, Decision::Approve)?.unwrap();
    assert!(matches!(
        bench.start_handoff(*request, &ctx, permit),
        Err(DeskError::Conflict(_))
    ));
    let plan = tools::plan(&bench.cx, ToolTarget::CodeProject(root), bench.cx.scope())?;
    bench.offer_tool(
        plan,
        &OpenApp::Program {
            exe,
            adapter: OpenAdapter::Folder,
        },
        false,
    );
    assert!(bench.pending.is_none());
    assert_eq!(
        bench.panels.lab.pending_edit(Some(&file)).unwrap().after,
        "unsaved research"
    );
    assert_eq!(std::fs::read(folder.join(&file.path))?, b"disk");
    Ok(())
}

#[tokio::test]
async fn open_with_delayed_file_hash_cannot_survive_a_root_switch_with_no_active_editor()
-> Result<()> {
    use crate::app::{Popup, Workbench};
    let temp = tempfile::Builder::new()
        .prefix("rd-tree-activation-")
        .tempdir()?;
    let mut cx = Desk::new(
        Store::open(&temp.path().join("settings"))?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("Source".into());
    cx.change_project(project);
    cx.section = Section::Code;
    let a = lab::Binding::selected(temp.path().join("A"));
    let b = lab::Binding::selected(temp.path().join("B"));
    for linked in [&a, &b] {
        std::fs::create_dir(&linked.path)?;
        cx.roots
            .register(linked.id, &linked.path, rd_platform::RootKind::Project)?;
        cx.project_roots.push((linked.id, linked.path.clone()));
    }
    let file = FileRef {
        root: a.id,
        path: RelPath::new("unopened.bin")?,
    };
    std::fs::write(a.path.join(&file.path), [0xff, 0])?;
    let ctx = Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut bench = Workbench::new(&cc, cx, Ok(Default::default()));
    let (first, second) = (a.id, b.id);
    bench.panels.lab.state.roots = vec![a, b];
    let activate = |bench: &mut Workbench, id| {
        let panel = &mut bench.panels.lab;
        panel.state.activate(id, &panel.jobs, &mut bench.cx);
        assert!(panel.current_file().is_none());
    };
    let prepare = |bench: &mut Workbench| -> Result<_> {
        bench.route(
            &ctx,
            Intent::Handoff {
                target: ToolTarget::ProjectFile(file.clone()),
                scope: bench.cx.scope(),
            },
        );
        let job = bench
            .tree_file_request
            .take()
            .expect("background request for context-menu file");
        let plan = job.reply.recv().expect("hash worker finished")?;
        Ok((job, plan))
    };
    activate(&mut bench, first);
    let (job, plan) = prepare(&mut bench)?;
    bench.finish_tree_file(job, Ok(plan));
    assert!(
        matches!(bench.popup.take(), Some(Popup::OpenWith(_))),
        "right-click does not need an active editor"
    );

    for return_to_first in [false, true] {
        activate(&mut bench, first);
        let (job, plan) = prepare(&mut bench)?;
        activate(&mut bench, second);
        if return_to_first {
            activate(&mut bench, first);
        }
        bench.finish_tree_file(job, Ok(plan));
        assert!(bench.popup.is_none() && bench.pending.is_none());
    }
    Ok(())
}

#[test]
fn stale_search_hit_cannot_be_redirected_to_the_trailing_newline() -> Result<()> {
    let mut doc = Work::create_file(RootId::new(), "main.rs")?;
    doc.text = "only one line\n".into();
    doc.revision = Some(Revision::of(doc.text.as_bytes()));
    assert!(matches!(
        Resource::new(doc, Some(LineSpan { start: 2, end: 2 })),
        Err(DeskError::Conflict(_))
    ));
    Ok(())
}

#[test]
fn failed_reload_retains_identity_but_not_old_context() -> Result<()> {
    let mut panel = Panel::default();
    let mut doc = Work::create_file(RootId::new(), "sample.zip")?;
    doc.text = "old contents".into();
    doc.revision = Some(Revision::of(doc.text.as_bytes()));
    let file = doc.file.clone();
    let task = TaskId::new();
    let code = &mut panel.state.code;
    code.current = Some(file.clone());
    code.source = Some(Resource::new(doc, None)?);
    code.opening = Some(task);
    code.failed(TaskId::new());
    assert!(code.source.is_some());
    code.failed(task);
    assert!(code.source.is_none());
    assert_eq!(panel.current_file(), Some(&file));
    panel.state.code.switch_root();
    assert!(panel.current_file().is_none());
    Ok(())
}
