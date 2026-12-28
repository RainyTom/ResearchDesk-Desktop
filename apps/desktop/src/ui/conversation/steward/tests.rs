use super::*;
use crate::flow::library::assistant::protocol::steward::NoteAction;

fn desk() -> Result<(tempfile::TempDir, Desk)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-steward-ui-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    Ok((dir, cx))
}

#[tokio::test]
async fn project_command_emits_only_a_scoped_proposal() -> Result<()> {
    let (_dir, mut cx) = desk()?;
    let (workspace, project) = (cx.workspace_id, cx.project_id);
    let call = parse("Create a project called Graph Atlas")?.expect("project call");
    emit(&mut cx, &call);
    assert_eq!(cx.project_id, project, "emitting must not switch scope");
    assert_eq!(cx.queue.len(), 1);
    let Intent::ProposeProject {
        scope: queued,
        name,
        question,
    } = &cx.queue[0]
    else {
        panic!("expected a project proposal, got {:?}", cx.queue[0]);
    };
    // Scope identity is workspace/project; its task id is a fresh one-time
    // stamp per emission, never equal to an independently generated scope.
    assert_eq!(queued.workspace_id, workspace);
    assert_eq!(queued.project_id, project);
    assert_ne!(
        queued.task_id,
        rd_core::TaskId(uuid::Uuid::nil()),
        "each emission carries a fresh task id"
    );
    assert_eq!(name, "Graph Atlas");
    assert_eq!(question, "");
    Ok(())
}

#[tokio::test]
async fn note_command_emits_only_a_scoped_knowledge_request() -> Result<()> {
    let (_dir, mut cx) = desk()?;
    let (workspace, project) = (cx.workspace_id, cx.project_id);
    let call = parse("新建笔记 图谱：第一条内容")?.expect("note call");
    emit(&mut cx, &call);
    assert_eq!(cx.queue.len(), 1);
    let Intent::Knowledge(request) = &cx.queue[0] else {
        panic!("expected a knowledge request, got {:?}", cx.queue[0]);
    };
    assert_eq!(request.scope.workspace_id, workspace);
    assert_eq!(request.scope.project_id, project);
    assert_ne!(
        request.scope.task_id,
        rd_core::TaskId(uuid::Uuid::nil()),
        "each emission carries a fresh task id"
    );
    assert!(matches!(
        &request.action,
        crate::steward::Action::Create { title, body } if title == "图谱" && body == "第一条内容"
    ));
    Ok(())
}

#[tokio::test]
async fn trash_without_a_title_lists_trash_and_unknown_targets_stay_inert() -> Result<()> {
    let (_dir, mut cx) = desk()?;
    let call = parse("/note trash")?.expect("list trash call");
    assert_eq!(call, StewardCall::Note(NoteAction::ListTrash));
    emit(&mut cx, &call);
    let Intent::Knowledge(request) = &cx.queue[0] else {
        panic!("expected a knowledge request");
    };
    assert!(matches!(request.action, crate::steward::Action::ListTrash));

    // Unknown or malformed actions never enqueue anything.
    cx.queue.clear();
    assert!(parse("/note frobnicate Graph Atlas").is_err());
    assert_eq!(parse("What is HNSW?")?, None);
    assert!(cx.queue.is_empty());
    Ok(())
}

#[test]
fn command_text_detection_covers_slash_attempts_only() {
    assert!(is_command_text("/note find graph"));
    assert!(is_command_text("/note bogus x"));
    assert!(is_command_text("/project Graph Atlas"));
    assert!(is_command_text("Create a project called Graph Atlas"));
    assert!(is_command_text("新建课题 图研究"));
    assert!(!is_command_text("What is HNSW?"));
    assert!(is_slash_command_text("/note find graph"));
    assert!(is_slash_command_text("/project Graph Atlas"));
    assert!(is_slash_command_text("/project"));
    assert!(!is_slash_command_text("/projectile launch"));
    assert!(!is_slash_command_text("Create a project called Graph Atlas"));
    assert!(!is_slash_command_text("新建课题 图研究"));
}

#[test]
fn slash_discovery_hint_shows_only_before_arguments() {
    assert_eq!(hint_text(""), None);
    assert_eq!(hint_text("What is HNSW?"), None);
    assert_eq!(hint_text("Create a project called Graph Atlas"), None);
    assert_eq!(hint_text("/projectile launch"), None);
    assert_eq!(hint_text("/project Graph Atlas"), None);
    assert_eq!(hint_text("/note create Title | Body"), None);
    assert_eq!(hint_text("/note trash Graph Atlas"), None);

    let general = hint_text("/").expect("bare slash discovers both commands");
    assert!(general.contains("/project"), "{general}");
    assert!(general.contains("trash"), "{general}");
    assert!(general.contains("restore"), "{general}");
    assert!(hint_text("/pr").is_some(), "partial command word still discovers");

    let project = hint_text("/project").expect("bare /project shows its syntax");
    assert!(project.contains("/project"), "{project}");
    assert!(hint_text("/project ").is_some());

    let verbs = hint_text("/note").expect("bare /note lists its verbs");
    assert!(verbs.contains("create"), "{verbs}");
    assert!(verbs.contains("trash"), "{verbs}");
    assert!(verbs.contains("restore"), "{verbs}");
    assert!(
        hint_text("/note tr").is_some_and(|t| t.contains("trash")),
        "a partial verb still discovers trash and restore"
    );

    for verb in ["create", "find", "read", "edit", "trash", "restore"] {
        let text = hint_text(&format!("/note {verb}")).expect("verb shows its syntax");
        assert!(text.contains(&format!("/note {verb}")), "{text}");
    }
    assert!(hint_text("  /note find").is_some());
}

fn hint_labels(width: f32, height: f32, query: &str) -> Vec<(String, egui::Rect)> {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        },
        |ui| hint(ui, query),
    );
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => {
                Some((t.galley.text().to_owned(), t.galley.rect.translate(t.pos.to_vec2())))
            }
            _ => None,
        })
        .collect();
    output.drop_without_applying_deltas();
    labels
}

#[test]
fn empty_and_normal_drafts_stay_quiet_in_a_narrow_pane() {
    assert!(hint_labels(300., 800., "").is_empty());
    assert!(hint_labels(300., 800., "What is HNSW?").is_empty());
    let labels = hint_labels(300., 800., "/note");
    assert!(
        labels.iter().any(|(t, _)| t.contains("restore")),
        "{labels:?}"
    );
    for (_, rect) in &labels {
        assert!(
            rect.left() >= -1. && rect.right() <= 301.,
            "hint must stay inside the narrow pane: {rect:?}"
        );
    }
}

#[test]
fn very_short_window_keeps_the_slash_hint_off_the_composer() {
    assert!(
        hint_labels(300., 480., "/note").is_empty(),
        "a 720x480-class window keeps the composer quiet"
    );
    assert!(
        !hint_labels(300., 800., "/note trash").is_empty(),
        "the same discovery hint appears once the window is tall enough"
    );
}
