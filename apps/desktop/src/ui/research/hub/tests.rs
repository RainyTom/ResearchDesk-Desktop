use super::*;
use egui::{Context, Event, ImeEvent, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
use std::fs;

fn fixture() -> Result<(tempfile::TempDir, Desk, Context)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-entry-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    Ok((dir, cx, ctx))
}

fn frame(
    ctx: &Context,
    width: f32,
    events: Vec<Event>,
    view: impl FnMut(&mut Ui),
) -> HashMap<String, Rect> {
    frame_at_size(ctx, width, 1400., events, view)
}

fn frame_at_size(
    ctx: &Context,
    width: f32,
    height: f32,
    events: Vec<Event>,
    view: impl FnMut(&mut Ui),
) -> HashMap<String, Rect> {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
    let input = RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let output = ctx.run_ui(input, view);
    let visible = output
        .shapes
        .iter()
        .filter_map(|shape| {
            let Shape::Text(text) = &shape.shape else {
                return None;
            };
            // A wrapped link's layout rectangle includes indentation from the previous label.
            // Aim at the painted glyphs so the press lands inside the real link hitbox.
            let bounds = text.galley.mesh_bounds.translate(text.pos.to_vec2());
            (!text.galley.elided
                && screen
                    .intersect(shape.clip_rect)
                    .expand(1.)
                    .contains_rect(bounds))
            .then(|| (text.galley.text().to_owned(), bounds))
        })
        .collect();
    output.drop_without_applying_deltas();
    visible
}

fn click(ctx: &Context, label: &str, button: PointerButton, view: impl FnMut(&mut Ui)) {
    click_at_width(ctx, 800., label, button, view);
}

fn click_at_width(
    ctx: &Context,
    width: f32,
    label: &str,
    button: PointerButton,
    mut view: impl FnMut(&mut Ui),
) {
    let labels = frame(ctx, width, vec![], &mut view);
    let Some(rect) = labels.get(label) else {
        let mut available: Vec<_> = labels.keys().collect();
        available.sort();
        panic!("Not fully visible at {width}: {label}; visible: {available:?}");
    };
    let pos = rect.center();
    for pressed in [true, false] {
        let event = Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, width, vec![Event::PointerMoved(pos), event], &mut view);
    }
}

fn press_key_at_width(ctx: &Context, width: f32, key: egui::Key, mut view: impl FnMut(&mut Ui)) {
    for pressed in [true, false] {
        let event = Event::Key {
            key,
            pressed,
            modifiers: egui::Modifiers::NONE,
            physical_key: None,
            repeat: false,
        };
        frame(ctx, width, vec![event], &mut view);
    }
}

fn click_at_size(
    ctx: &Context,
    size: (f32, f32),
    label: &str,
    button: PointerButton,
    mut view: impl FnMut(&mut Ui),
) {
    let labels = frame_at_size(ctx, size.0, size.1, vec![], &mut view);
    let Some(rect) = labels.get(label) else {
        let mut available: Vec<_> = labels.keys().collect();
        available.sort();
        panic!(
            "Not fully visible at {}x{}: {label}; visible: {available:?}",
            size.0, size.1
        );
    };
    let pos = rect.center();
    for pressed in [true, false] {
        let event = Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: egui::Modifiers::NONE,
        };
        frame_at_size(
            ctx,
            size.0,
            size.1,
            vec![Event::PointerMoved(pos), event],
            &mut view,
        );
    }
}

fn rail(ui: &mut Ui, panel: &mut Panel, cx: &mut Desk) {
    ui.set_width(292.);
    ui.spacing_mut().item_spacing.y = 0.;
    ScrollArea::vertical()
        .max_height(700.)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            panel.sidebar(ui, cx);
        });
    ui.allocate_ui(vec2(ui.available_width(), 56.), |ui| {
        panel.project_switcher(ui, cx)
    });
}

#[tokio::test]
async fn project_rail_keeps_four_destinations_and_unsent_chats_accessible_outside_chat()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let active = cx.add_project("Graph retrieval".into());
    cx.change_project(active);
    cx.section = Section::Projects;
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    panel.chats.active.seed("Unsent draft".into(), vec![]);
    let thread = panel.active_thread();
    let destinations = [
        (tr!("Overview", "课题总览"), Page::Hub),
        (tr!("Conversations", "课题对话"), Page::Chat),
        (tr!("Materials", "资料"), Page::Papers),
        (tr!("Workspace", "工作区"), Page::Versions),
    ];
    let scene = kit::geometry::draw(&ctx, 292., vec![], |ui| panel.sidebar(ui, &mut cx));
    let mut bottom = 0.;
    for (label, page) in destinations {
        let rows = scene.buttons(label);
        assert_eq!(rows.len(), 1, "{label}");
        assert!(rows[0].top() >= bottom);
        bottom = rows[0].bottom();
        click(&ctx, label, PointerButton::Primary, |ui| {
            rail(ui, &mut panel, &mut cx)
        });
        assert_eq!(panel.page, page);
        assert_eq!(panel.active_thread(), thread);
        assert!(matches!(
            cx.queue.pop_front(),
            Some(Intent::Navigate(Section::Projects))
        ));
        assert!(cx.queue.is_empty());
    }
    assert!(scene.button(tr!("New chat", "新建会话")).top() >= bottom);
    cx.section = Section::Writing;
    let shown = frame(&ctx, 292., vec![], |ui| rail(ui, &mut panel, &mut cx));
    assert!(shown["Graph retrieval"].top() > shown["Unsent draft"].bottom());
    assert!(shown["Graph retrieval"].center().y >= 700.);
    for hidden in [
        tr!("More", "更多"),
        tr!("Project sources", "课题资料"),
        Section::Library.label(),
        tr!("Papers", "论文"),
        tr!("Updates", "文献动态"),
        tr!("Select material", "选取材料"),
        tr!("History", "研究历程"),
        tr!("Solution history", "方案历史"),
        tr!("Board", "看板"),
        tr!("Draft note", "草拟笔记"),
        tr!("Research assistant", "研究助手"),
        Section::Notes.label(),
        Section::Experiments.label(),
        Section::Code.label(),
        Section::Writing.label(),
        tr!("New project", "新建课题"),
    ] {
        assert!(
            !shown.contains_key(hidden),
            "Unexpected rail entry: {hidden}"
        );
    }
    click(
        &ctx,
        tr!("New chat", "新建会话"),
        PointerButton::Primary,
        |ui| rail(ui, &mut panel, &mut cx),
    );
    assert!(matches!(
        cx.queue.pop_front(),
        Some(Intent::Navigate(Section::Projects))
    ));
    assert_ne!(panel.active_thread(), thread);
    cx.section = Section::Projects;
    click(
        &ctx,
        tr!("Materials", "资料"),
        PointerButton::Primary,
        |ui| rail(ui, &mut panel, &mut cx),
    );
    assert_eq!(panel.page, Page::Papers);
    assert!(matches!(
        cx.queue.pop_front(),
        Some(Intent::Navigate(Section::Projects))
    ));
    click(&ctx, "Unsent draft", PointerButton::Primary, |ui| {
        rail(ui, &mut panel, &mut cx)
    });
    assert_eq!(panel.page, Page::Chat);
    assert_eq!(panel.active_thread(), thread);
    assert!(matches!(
        cx.queue.pop_front(),
        Some(Intent::Navigate(Section::Projects))
    ));
    assert!(cx.queue.is_empty() && cx.project_id == active);
    Ok(())
}

#[tokio::test]
async fn center_tabs_route_across_sections_without_losing_material_or_draft() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let active = cx.add_project("Graph retrieval".into());
    cx.change_project(active);
    cx.section = Section::Projects;
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    panel.board.draft.input.body = "Keep this paragraph".into();
    panel.material_view = MaterialView::Notes;
    panel.filter = "unsaved filter".into();
    panel.choices.query = "Which paper?".into();
    let mut awaiting = Record::new(1, active, Goal::Ask, "Pending".into());
    awaiting.task.state = TaskState::AwaitingUser;
    let pending = awaiting.task.id;
    panel.board.records.push(awaiting);
    let other = panel.append(&mut cx, Goal::Ask, "Unrelated".into());
    for width in [860., 330.] {
        for (entry, steps) in [
            (
                Page::Papers,
                [
                    (tr!("Updates", "文献动态"), Section::Projects, Page::Watch),
                    (Section::Notes.label(), Section::Notes, Page::Watch),
                    (
                        tr!("Select material", "选取材料"),
                        Section::Projects,
                        Page::Materials,
                    ),
                    (
                        tr!("Draft note", "草拟笔记"),
                        Section::Projects,
                        Page::Draft,
                    ),
                    (tr!("Papers", "论文"), Section::Projects, Page::Papers),
                ],
            ),
            (
                Page::Versions,
                [
                    (
                        Section::Experiments.label(),
                        Section::Experiments,
                        Page::Versions,
                    ),
                    (Section::Code.label(), Section::Code, Page::Versions),
                    (Section::Writing.label(), Section::Writing, Page::Versions),
                    (tr!("Board", "看板"), Section::Projects, Page::Tasks),
                    (
                        tr!("History", "研究历程"),
                        Section::Projects,
                        Page::Versions,
                    ),
                ],
            ),
        ] {
            panel.page = entry;
            panel.select_task(other);
            for (label, target, page) in steps {
                click_at_width(&ctx, width, label, PointerButton::Primary, |ui| {
                    panel.workspace_bar(ui, &mut cx);
                });
                assert!(matches!(cx.queue.pop_front(), Some(Intent::Navigate(s)) if s == target));
                assert!(cx.queue.is_empty());
                cx.section = target;
                assert_eq!(panel.page, page);
                if page == Page::Tasks {
                    assert_eq!(panel.selected, Some(pending));
                }
            }
            assert_eq!(panel.board.draft.input.body, "Keep this paragraph");
            assert!(panel.material_view == MaterialView::Notes);
            assert_eq!(panel.filter, "unsaved filter");
            assert_eq!(panel.choices.query, "Which paper?");
        }
        for page in [Page::Setup, Page::Assistant] {
            panel.page = page;
            click_at_width(
                &ctx,
                width,
                tr!("Back to overview", "返回总览"),
                PointerButton::Primary,
                |ui| {
                    panel.workspace_bar(ui, &mut cx);
                },
            );
            assert_eq!(panel.page, Page::Hub);
            assert!(matches!(
                cx.queue.pop_front(),
                Some(Intent::Navigate(Section::Projects))
            ));
        }
        panel.page = Page::Assistant;
        click_at_width(
            &ctx,
            width,
            tr!("Select material", "选取材料"),
            PointerButton::Primary,
            |ui| {
                panel.workspace_bar(ui, &mut cx);
            },
        );
        assert_eq!(panel.page, Page::Materials);
        assert!(matches!(
            cx.queue.pop_front(),
            Some(Intent::Navigate(Section::Projects))
        ));
        assert!(cx.queue.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn navigation_does_not_overlay_chat_home_reader_or_another_projects_history() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let first = cx.add_project("First".into());
    let second = cx.add_project("Second".into());
    cx.change_project(first);
    cx.section = Section::Projects;
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    panel.chats.active.seed("Private question".into(), vec![]);
    for page in [Page::Hub, Page::Chat] {
        panel.page = page;
        assert!(frame(&ctx, 330., vec![], |ui| panel.workspace_bar(ui, &mut cx)).is_empty());
    }
    panel.page = Page::Papers;
    cx.reading = true;
    assert!(frame(&ctx, 330., vec![], |ui| panel.workspace_bar(ui, &mut cx)).is_empty());
    cx.reading = false;
    cx.change_project(second);
    cx.queue.clear();
    assert!(frame(&ctx, 330., vec![], |ui| panel.workspace_bar(ui, &mut cx)).is_empty());
    let rail = frame(&ctx, 292., vec![], |ui| panel.sidebar(ui, &mut cx));
    assert!(!rail.contains_key("Private question"));
    assert!(cx.queue.is_empty());

    cx.leave_project();
    cx.queue.clear();
    let mut picker = |ui: &mut Ui| panel.sidebar(ui, &mut cx);
    let shown = frame(&ctx, 292., vec![], &mut picker);
    assert!(!shown.contains_key("Private question"));
    assert!(!shown.contains_key(tr!("New chat", "新建会话")));
    click(
        &ctx,
        tr!("New project", "新建课题"),
        PointerButton::Primary,
        &mut picker,
    );
    click(&ctx, "First", PointerButton::Primary, &mut picker);
    assert!(matches!(cx.queue.pop_front(), Some(Intent::NewProject)));
    assert!(matches!(cx.queue.pop_front(), Some(Intent::SwitchProject(id)) if id == first));
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn project_switcher_opens_above_long_lists_and_keeps_commands_in_reach() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let active = cx.add_project("Current".into());
    let other = cx.add_project("Another".into());
    cx.projects
        .extend((0..40).map(|index| crate::desk::ProjectInfo {
            id: ProjectId::new(),
            name: format!("Study {index}"),
        }));
    cx.change_project(active);
    cx.section = Section::Projects;
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    let mut view = |ui: &mut Ui| rail(ui, &mut panel, &mut cx);
    let footer = frame(&ctx, 292., vec![], &mut view)["Current"];
    click(&ctx, "Current", PointerButton::Primary, &mut view);
    frame(&ctx, 292., vec![], &mut view);
    let popup = frame(&ctx, 292., vec![], &mut view);
    for label in [
        "Another",
        tr!("New project", "新建课题"),
        tr!("Open in File Explorer", "在资源管理器中打开"),
        tr!("Close project", "关闭课题"),
    ] {
        assert!(
            popup[label].bottom() < footer.top(),
            "Inaccessible picker row: {label}"
        );
    }
    let escape = [true, false].map(|pressed| Event::Key {
        key: egui::Key::Escape,
        pressed,
        modifiers: egui::Modifiers::NONE,
        physical_key: None,
        repeat: false,
    });
    frame(&ctx, 292., escape.into(), &mut view);
    assert!(!frame(&ctx, 292., vec![], &mut view).contains_key("Another"));
    click(&ctx, "Current", PointerButton::Primary, &mut view);
    click(&ctx, "Another", PointerButton::Primary, &mut view);
    assert!(matches!(cx.queue.pop_front(), Some(Intent::SwitchProject(id)) if id == other));
    assert!(cx.queue.is_empty() && cx.project_id == active);
    Ok(())
}

#[tokio::test]
async fn project_picker_does_not_block_a_keyboard_focused_composer() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let active = cx.add_project("First project".into());
    cx.add_project("Other project".into());
    cx.change_project(active);
    cx.section = Section::Projects;
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    let id = egui::Id::unique("isolated-composer");
    let mut prompt = String::new();
    let mut view = |ui: &mut Ui| {
        rail(ui, &mut panel, &mut cx);
        ui.add(TextEdit::singleline(&mut prompt).id(id));
    };
    click(&ctx, "First project", PointerButton::Primary, &mut view);
    frame(&ctx, 800., vec![], &mut view);
    assert!(frame(&ctx, 800., vec![], &mut view).contains_key("Other project"));
    ctx.memory_mut(|m| m.request_focus(id));
    frame(&ctx, 800., vec![], &mut view);
    assert!(!frame(&ctx, 800., vec![], &mut view).contains_key("Other project"));
    assert!(!ctx.any_popup_open());
    Ok(())
}

#[tokio::test]
async fn paper_membership_filters_other_projects_without_duplicating_the_library() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let a = cx.add_project("Alpha".into());
    let b = cx.add_project("Beta".into());
    for (title, id) in [("Visible HNSW", a), ("Other paper", b)] {
        cx.papers.push(crate::desk::PaperInfo {
            id: PaperId::new(),
            title: title.into(),
            key: title.into(),
            bibtex: String::new(),
            report: None,
            pdf: None,
            sha: None,
            projects: vec![id],
        });
    }
    let mut papers = super::super::papers::ProjectPapers::default();
    for (project, visible, absent) in [
        (a, "Visible HNSW", "Other paper"),
        (b, "Other paper", "Visible HNSW"),
    ] {
        cx.change_project(project);
        let shown = frame(&ctx, 870., vec![], |ui| papers.show(ui, &mut cx));
        assert!(shown.contains_key(visible) && !shown.contains_key(absent));
        let mut panel = Panel {
            page: Page::Materials,
            ..Default::default()
        };
        let sources = frame(&ctx, 870., vec![], |ui| panel.materials(ui, &mut cx));
        assert!(sources.contains_key(visible) && !sources.contains_key(absent));
        assert!(!panel.needs_inspector(&cx));
    }
    Ok(())
}
#[tokio::test]
async fn new_project_form_defaults_to_warm_start_and_managed_preview() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(Intent::NewProject, &mut cx);
    let new = panel.creating.as_mut().unwrap();
    new.name = "Trial".into();
    assert!(new.warm_start, "Warm Start is on by default");
    for width in [800., 310.] {
        let visible = frame(&ctx, width, vec![], |ui| panel.hub(ui, &mut cx));
        for expected in [
            tr!("New project", "新建课题"),
            "%DATA%/projects/Trial",
            tr!("Warm Start", "Warm Start"),
            tr!("Existing folder", "已有文件夹"),
            tr!("Data folder", "数据文件夹"),
            tr!("Create project", "创建课题"),
            tr!("Cancel", "取消"),
        ] {
            assert!(
                visible.contains_key(expected),
                "Missing {expected} at {width}: {:?}",
                visible.keys().collect::<Vec<_>>()
            );
        }
        assert!(!visible.contains_key(tr!("Research question (optional)", "研究问题（可选）")));
        let name_label = visible[tr!("Project name", "课题名称")];
        let preview = visible["%DATA%/projects/Trial"];
        let warm_label = visible[tr!("Warm Start", "Warm Start")];
        let create = visible[tr!("Create project", "创建课题")];
        assert!(
            preview.top() >= name_label.bottom()
                && warm_label.top() >= preview.bottom()
                && create.top() > warm_label.bottom(),
            "fields out of order at {width}"
        );
        for hidden in [
            tr!("Project folder", "课题目录"),
            tr!("Create and open", "创建并打开"),
            tr!("Success metric", "成功标准"),
            tr!("Browse", "浏览"),
        ] {
            assert!(
                !visible.contains_key(hidden),
                "Unexpected default field: {hidden}"
            );
        }
    }
    click(
        &ctx,
        tr!("AI-guided setup", "AI 引导初始化"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(
        !panel.creating.as_ref().unwrap().warm_start,
        "checkbox disables Warm Start"
    );
    assert!(cx.projects.is_empty() && cx.queue.is_empty());
    assert!(
        !cx.data_folder().join("projects").join("Trial").exists(),
        "typing a name must not create the managed folder"
    );
    Ok(())
}

#[tokio::test]
async fn proposed_project_from_chat_waits_for_create_and_creates_once() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "Which index fits?".into(),
        },
        &mut cx,
    );
    let new = panel.creating.as_ref().unwrap();
    assert_eq!(new.name, "Graph Atlas");
    assert_eq!(new.question, "Which index fits?");
    assert!(new.proposal.is_some());
    assert_eq!(new.mode, ProjectMode::Managed);
    let shown = frame(&ctx, 800., vec![], |ui| panel.hub(ui, &mut cx));
    assert!(shown.contains_key(tr!(
        "Proposed by assistant — review, then create.",
        "由助手提议——请确认后再创建。"
    )));
    assert!(shown.contains_key("%DATA%/projects/Graph Atlas"));
    assert!(cx.projects.is_empty());
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .exists()
    );
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    assert_eq!(cx.projects[0].name, "Graph Atlas");
    assert!(matches!(cx.queue.back(), Some(Intent::SwitchProject(id)) if *id == cx.projects[0].id));
    assert!(
        cx.queue
            .iter()
            .all(|intent| matches!(intent, Intent::SwitchProject(_)))
    );
    assert!(
        cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .is_dir()
    );
    let scope = format!("{}/{}", cx.workspace_id, cx.projects[0].id);
    let prefs = cx
        .store
        .get::<Project>(rd_store::Table::Session, &scope, "research")?
        .unwrap();
    assert_eq!(prefs.question, "Which index fits?");
    assert_eq!(
        cx.display_data_path(&prefs.locations.root),
        "%DATA%/projects/Graph Atlas"
    );
    let _ = frame(&ctx, 800., vec![], |ui| panel.hub(ui, &mut cx));
    assert_eq!(
        cx.projects.len(),
        1,
        "the submitted form must not create twice"
    );
    Ok(())
}

#[tokio::test]
async fn proposal_for_another_scope_or_over_a_typed_draft_changes_nothing() -> Result<()> {
    let (_dir, mut cx, _ctx) = fixture()?;
    let a = cx.add_project("Alpha".into());
    let b = cx.add_project("Beta".into());
    cx.change_project(a);
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    panel.receive(Intent::NewProject, &mut cx);
    panel.creating.as_mut().unwrap().name = "Typed draft".into();
    panel.receive(
        Intent::ProposeProject {
            scope: Scope::new(cx.workspace_id, b),
            name: "Graph Atlas".into(),
            question: "q".into(),
        },
        &mut cx,
    );
    let new = panel.creating.as_ref().unwrap();
    assert_eq!(new.name, "Typed draft");
    assert!(new.proposal.is_none());
    assert!(!cx.status_line.is_empty());
    panel.receive(
        Intent::ProposeProject {
            scope: Scope::new(WorkspaceId::new(), a),
            name: "Graph Atlas".into(),
            question: "q".into(),
        },
        &mut cx,
    );
    assert_eq!(panel.creating.as_ref().unwrap().name, "Typed draft");
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "q".into(),
        },
        &mut cx,
    );
    let new = panel.creating.as_ref().unwrap();
    assert_eq!(new.name, "Typed draft");
    assert!(new.question.is_empty() && new.proposal.is_none());
    assert_eq!(cx.projects.len(), 2);
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn proposal_fills_only_a_pristine_draft_and_cancel_creates_nothing() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(Intent::NewProject, &mut cx);
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "Which index fits?".into(),
        },
        &mut cx,
    );
    let new = panel.creating.as_ref().unwrap();
    assert_eq!(new.name, "Graph Atlas");
    assert!(new.proposal.is_some());
    click(&ctx, tr!("Cancel", "取消"), PointerButton::Primary, |ui| {
        panel.hub(ui, &mut cx)
    });
    assert!(panel.creating.is_none());
    assert!(cx.projects.is_empty() && cx.queue.is_empty());
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn managed_create_never_reuses_an_existing_managed_folder() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let managed = cx.data_folder().join("projects").join("Graph Atlas");
    fs::create_dir_all(&managed)?;
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: String::new(),
        },
        &mut cx,
    );
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(
        panel.creating.is_some(),
        "the form must stay open with the error"
    );
    assert!(!panel.creating.as_ref().unwrap().error.is_empty());
    assert!(!panel.message.is_empty());
    assert!(cx.projects.is_empty() && cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn create_rejects_a_case_variant_duplicate_before_touching_disk() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    cx.add_project("Graph Atlas".into());
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "graph atlas".into(),
            question: String::new(),
        },
        &mut cx,
    );
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_some());
    assert!(!panel.creating.as_ref().unwrap().error.is_empty());
    assert_eq!(cx.projects.len(), 1);
    assert!(cx.queue.is_empty());
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("graph atlas")
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn existing_folder_mode_uses_the_chosen_root_but_not_a_managed_one() -> Result<()> {
    let (dir, mut cx, ctx) = fixture()?;
    let root = dir.path().join("chosen-root");
    fs::create_dir_all(&root)?;
    let mut panel = Panel::default();
    panel.receive(Intent::NewProject, &mut cx);
    click(
        &ctx,
        tr!("Existing folder", "已有文件夹"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    let shown = frame(&ctx, 800., vec![], |ui| panel.hub(ui, &mut cx));
    assert!(shown.contains_key(tr!("Browse", "浏览")));
    {
        let new = panel.creating.as_mut().unwrap();
        assert_eq!(new.mode, ProjectMode::Existing);
        new.name = "Chosen Study".into();
        new.existing_text = root.to_string_lossy().into_owned();
    }
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    let scope = format!("{}/{}", cx.workspace_id, cx.projects[0].id);
    let prefs = cx
        .store
        .get::<Project>(rd_store::Table::Session, &scope, "research")?
        .unwrap();
    assert_eq!(prefs.locations.root.canonicalize()?, root.canonicalize()?);
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("Chosen Study")
            .exists()
    );
    cx.queue.clear();
    let managed = cx.data_folder().join("projects").join("Other Study");
    fs::create_dir_all(&managed)?;
    panel.receive(Intent::NewProject, &mut cx);
    {
        let new = panel.creating.as_mut().unwrap();
        new.mode = ProjectMode::Existing;
        new.name = "Other Study".into();
        new.existing_text = managed.to_string_lossy().into_owned();
    }
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_some());
    assert!(!panel.creating.as_ref().unwrap().error.is_empty());
    assert_eq!(cx.projects.len(), 1);
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn stale_proposal_scope_at_create_time_creates_nothing() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let a = cx.add_project("Alpha".into());
    let b = cx.add_project("Beta".into());
    cx.change_project(a);
    cx.queue.clear();
    let mut panel = Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "q".into(),
        },
        &mut cx,
    );
    assert!(panel.creating.as_ref().unwrap().proposal.is_some());
    cx.change_project(b);
    cx.queue.clear();
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none());
    assert!(!panel.message.is_empty());
    assert_eq!(cx.projects.len(), 2);
    assert!(cx.projects.iter().all(|p| p.name != "Graph Atlas"));
    assert!(cx.queue.is_empty());
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn invalid_proposal_question_rejects_before_creating_the_managed_folder() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "api_key = sk-1234567890abcdef".into(),
        },
        &mut cx,
    );
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(
        panel.creating.is_some(),
        "the form must stay open for correction"
    );
    assert!(!panel.creating.as_ref().unwrap().error.is_empty());
    assert!(cx.projects.is_empty() && cx.queue.is_empty());
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .exists(),
        "validation must run before the managed folder is created"
    );
    panel.creating.as_mut().unwrap().question = "Which index fits?".into();
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    assert!(
        cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .is_dir()
    );
    Ok(())
}

#[tokio::test]
async fn oversized_proposal_question_rejects_without_creating_a_folder() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "x".repeat(1001),
        },
        &mut cx,
    );
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_some());
    assert!(panel.creating.as_ref().unwrap().error.contains("1000"));
    assert!(cx.projects.is_empty() && cx.queue.is_empty());
    assert!(
        !cx.data_folder()
            .join("projects")
            .join("Graph Atlas")
            .exists()
    );
    Ok(())
}

#[tokio::test]
async fn enter_confirms_a_proposal_only_after_explicit_confirmation_not_on_open() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "Which index fits?".into(),
        },
        &mut cx,
    );
    let _ = frame(&ctx, 800., vec![], |ui| panel.hub(ui, &mut cx));
    assert!(
        panel.creating.is_some() && cx.projects.is_empty(),
        "merely opening and focusing must not approve"
    );
    press_key_at_width(&ctx, 800., egui::Key::Enter, |ui| panel.hub(ui, &mut cx));
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    assert_eq!(cx.projects[0].name, "Graph Atlas");
    assert!(matches!(cx.queue.back(), Some(Intent::SwitchProject(_))));
    Ok(())
}

#[tokio::test]
async fn ime_commit_enter_does_not_create_the_proposed_project() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Graph Atlas".into(),
            question: "Which index fits?".into(),
        },
        &mut cx,
    );
    let _ = frame(&ctx, 800., vec![], |ui| panel.hub(ui, &mut cx));
    let composing = Event::Ime(ImeEvent::Preedit {
        text: "图".into(),
        active_range_chars: None,
    });
    let enter_down = Event::Key {
        key: egui::Key::Enter,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
        physical_key: None,
        repeat: false,
    };
    let _ = frame(&ctx, 800., vec![composing, enter_down], |ui| {
        panel.hub(ui, &mut cx)
    });
    assert!(
        panel.creating.is_some() && cx.projects.is_empty(),
        "Enter during IME composition must not confirm"
    );
    let enter_up = Event::Key {
        key: egui::Key::Enter,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
        physical_key: None,
        repeat: false,
    };
    let commit = Event::Ime(ImeEvent::Commit("图索引".into()));
    let _ = frame(&ctx, 800., vec![commit, enter_up], |ui| {
        panel.hub(ui, &mut cx)
    });
    assert!(
        panel.creating.is_some() && cx.projects.is_empty(),
        "the IME commit frame must not confirm either"
    );
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    Ok(())
}

#[tokio::test]
async fn existing_folder_overlapping_managed_data_is_rejected_in_both_directions() -> Result<()> {
    let (dir, mut cx, ctx) = fixture()?;
    let data = cx.data_folder().to_path_buf();
    let container = data.join("projects");
    let other_home = container.join("Other Study");
    let deep = other_home.join("inner").join("deeper");
    fs::create_dir_all(container.join("Overlap Study"))?;
    fs::create_dir_all(&deep)?;
    let mut panel = Panel::default();
    panel.receive(Intent::NewProject, &mut cx);
    {
        let new = panel.creating.as_mut().unwrap();
        new.mode = ProjectMode::Existing;
    }
    let ancestor = data.parent().unwrap().to_path_buf();
    let mut candidates = vec![
        container.join("Overlap Study"),
        container.clone(),
        other_home,
        deep,
        data.clone(),
        ancestor,
    ];
    candidates.push(data.join("PROJECTS").join("OTHER STUDY"));
    for candidate in candidates {
        {
            let new = panel.creating.as_mut().unwrap();
            new.name = "Overlap Study".into();
            new.existing_text = candidate.to_string_lossy().into_owned();
        }
        click(
            &ctx,
            tr!("Create project", "创建课题"),
            PointerButton::Primary,
            |ui| panel.hub(ui, &mut cx),
        );
        assert!(
            panel.creating.is_some(),
            "overlap must be rejected: {}",
            candidate.display()
        );
        assert!(
            !panel.creating.as_ref().unwrap().error.is_empty(),
            "{}",
            candidate.display()
        );
        assert!(
            cx.projects.is_empty() && cx.queue.is_empty(),
            "{}",
            candidate.display()
        );
    }
    #[cfg(windows)]
    {
        let alias = dir.path().join("alias-to-managed");
        junction::create(&container.join("Other Study"), &alias)?;
        {
            let new = panel.creating.as_mut().unwrap();
            new.name = "Overlap Study".into();
            new.existing_text = alias.to_string_lossy().into_owned();
        }
        click(
            &ctx,
            tr!("Create project", "创建课题"),
            PointerButton::Primary,
            |ui| panel.hub(ui, &mut cx),
        );
        assert!(
            panel.creating.is_some(),
            "a junction alias into managed data must be rejected"
        );
        assert!(cx.projects.is_empty() && cx.queue.is_empty());
        junction::delete(&alias)?;
    }
    let unrelated = dir.path().join("elsewhere");
    fs::create_dir_all(&unrelated)?;
    {
        let new = panel.creating.as_mut().unwrap();
        new.name = "Overlap Study".into();
        new.existing_text = unrelated.to_string_lossy().into_owned();
    }
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    let scope = format!("{}/{}", cx.workspace_id, cx.projects[0].id);
    let prefs = cx
        .store
        .get::<Project>(rd_store::Table::Session, &scope, "research")?
        .unwrap();
    assert_eq!(
        prefs.locations.root.canonicalize()?,
        unrelated.canonicalize()?
    );
    Ok(())
}

#[tokio::test]
async fn proposal_actions_stay_in_first_viewport_at_720x480() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut panel = Panel::default();
    panel.receive(
        Intent::ProposeProject {
            scope: cx.scope(),
            name: "Managed Proof Atlas".into(),
            question: "Which proof scenes validate managed creation?".into(),
        },
        &mut cx,
    );
    let shown = frame_at_size(&ctx, 720., 480., vec![], |ui| panel.hub(ui, &mut cx));
    for expected in [
        tr!(
            "Proposed by assistant — review, then create.",
            "由助手提议——请确认后再创建。"
        ),
        tr!("New project", "新建课题"),
        "Managed Proof Atlas",
        "%DATA%/projects/Managed Proof Atlas",
        tr!("Warm Start", "Warm Start"),
        tr!("Existing folder", "已有文件夹"),
        tr!("Create project", "创建课题"),
        tr!("Cancel", "取消"),
    ] {
        assert!(
            shown.contains_key(expected),
            "Missing {expected} at 720x480: {:?}",
            shown.keys().collect::<Vec<_>>()
        );
    }
    let create = shown[tr!("Create project", "创建课题")];
    let cancel = shown[tr!("Cancel", "取消")];
    assert!(create.bottom() <= 480. && cancel.bottom() <= 480.);
    assert!(
        (create.center().y - cancel.center().y).abs() < 24.,
        "actions must share the sticky footer row"
    );
    click_at_size(
        &ctx,
        (720., 480.),
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert_eq!(cx.projects.len(), 1);
    Ok(())
}

#[tokio::test]
async fn expanded_existing_folder_and_error_keep_actions_visible_at_720x480() -> Result<()> {
    let (dir, mut cx, ctx) = fixture()?;
    let root = dir.path().join("chosen-root");
    fs::create_dir_all(&root)?;
    let mut panel = Panel::default();
    panel.receive(Intent::NewProject, &mut cx);
    click_at_size(
        &ctx,
        (720., 480.),
        tr!("Existing folder", "已有文件夹"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    {
        let new = panel.creating.as_mut().unwrap();
        new.name = "Chosen Study".into();
        new.existing_text = root.to_string_lossy().into_owned();
        new.error = "That folder overlaps ResearchDesk's managed data folder.".into();
    }
    let shown = frame_at_size(&ctx, 720., 480., vec![], |ui| panel.hub(ui, &mut cx));
    for expected in [
        tr!("Browse", "浏览"),
        tr!("Create project", "创建课题"),
        tr!("Cancel", "取消"),
    ] {
        assert!(
            shown.contains_key(expected),
            "Missing {expected} at 720x480: {:?}",
            shown.keys().collect::<Vec<_>>()
        );
    }
    assert!(shown[tr!("Create project", "创建课题")].bottom() <= 480.);
    click_at_size(
        &ctx,
        (720., 480.),
        tr!("Cancel", "取消"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none());
    assert!(cx.projects.is_empty() && cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn creation_automatically_binds_existing_custom_folders_without_creating_missing_ones()
-> Result<()> {
    let (dir, mut cx, ctx) = fixture()?;
    let root = dir.path().join("trial-root");
    fs::create_dir_all(&root)?;
    for child in [
        "code",
        "codes",
        "writing",
        "manuscript",
        "baselines",
        "baseline",
        "results",
        "原始结果",
    ] {
        fs::create_dir(root.join(child))?;
    }
    let mut templates = crate::flow::research::folder_defaults::ProjectTemplates::default();
    templates.templates[0].folders[0].name = "codes".into();
    templates.templates[0].folders[1].name = "manuscript".into();
    templates.save(&cx.store)?;
    let expected = crate::flow::research::folder_defaults::ProjectTemplates::load(&cx.store)?
        .resolve(&cx, &root, None)?;
    assert!(!expected.code.as_os_str().is_empty());
    assert!(!expected.writing.as_os_str().is_empty());
    assert!(!expected.baselines.as_os_str().is_empty());
    assert!(!expected.results.as_os_str().is_empty());
    assert!(expected.datasets.as_os_str().is_empty() && expected.plots.as_os_str().is_empty());
    let mut panel = Panel::default();
    panel.receive(Intent::NewProject, &mut cx);
    click(
        &ctx,
        tr!("Existing folder", "已有文件夹"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    let new = panel.creating.as_mut().unwrap();
    assert_eq!(new.mode, ProjectMode::Existing);
    new.name = "试验课题".into();
    new.question = "SentinelQuestionXYZ".into();
    new.existing_text = root.to_string_lossy().into_owned();
    click(
        &ctx,
        tr!("Create project", "创建课题"),
        PointerButton::Primary,
        |ui| panel.hub(ui, &mut cx),
    );
    assert!(panel.creating.is_none(), "{}", panel.message);
    assert!(matches!(cx.queue.back(), Some(Intent::SwitchProject(id)) if *id == cx.projects[0].id));
    assert!(
        cx.queue
            .iter()
            .all(|intent| matches!(intent, Intent::SwitchProject(id) if *id == cx.projects[0].id))
    );
    assert!(!root.join("datasets").exists() && !root.join("plots").exists());
    assert_eq!(cx.projects[0].name, "试验课题");
    let scope = format!("{}/{}", cx.workspace_id, cx.projects[0].id);
    let prefs = cx
        .store
        .get::<Project>(rd_store::Table::Session, &scope, "research")?
        .unwrap();
    assert_eq!(prefs.question, "SentinelQuestionXYZ");
    assert!(prefs.metric.is_empty());
    assert!(
        prefs.locations.code.ends_with("codes") && prefs.locations.writing.ends_with("manuscript")
    );
    assert_eq!(prefs.locations.root.canonicalize()?, root.canonicalize()?);
    for (bound, wanted) in [
        (&prefs.locations.code, &expected.code),
        (&prefs.locations.writing, &expected.writing),
        (&prefs.locations.baselines, &expected.baselines),
        (&prefs.locations.results, &expected.results),
    ] {
        assert_eq!(bound.canonicalize()?, wanted.canonicalize()?);
    }
    assert!(prefs.locations.datasets.as_os_str().is_empty());
    assert!(prefs.locations.plots.as_os_str().is_empty());
    let id = cx.projects[0].id;
    cx.change_project(id);
    assert!(cx.has_project());
    assert_eq!(cx.project_id, id);
    assert_eq!(prefs.locations.root.canonicalize()?, root.canonicalize()?);
    Ok(())
}

#[tokio::test]
async fn project_context_menu_targets_the_clicked_project_without_switching() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let active = cx.add_project("Current".into());
    let other = cx.add_project("Other".into());
    cx.change_project(active);
    cx.queue.clear();
    for entry in [false, true] {
        click(&ctx, "Other", PointerButton::Secondary, |ui| {
            Panel::project_list(ui, &mut cx, entry)
        });
        click(
            &ctx,
            tr!("Open in File Explorer", "在资源管理器中打开"),
            PointerButton::Primary,
            |ui| Panel::project_list(ui, &mut cx, entry),
        );
        assert!(
            matches!(cx.queue.pop_front(), Some(Intent::Explorer(ExplorerTarget::Project(id))) if id == other)
        );
        assert!(cx.queue.is_empty() && cx.project_id == active);
    }
    Ok(())
}
