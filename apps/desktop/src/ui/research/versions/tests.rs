use super::*;
use uuid::Uuid;

fn loaded(nodes: &[Commit], adopted: Option<Uuid>) -> Versions {
    let history = serde_json::from_value(serde_json::json!({
        "key": "test", "nodes": nodes, "adopted": adopted,
    }))
    .unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(tx.send(Ok(Update::Loaded(history))).is_ok());
    let mut versions = Versions {
        pending: Some(rx),
        ..Versions::default()
    };
    versions.poll();
    versions
}

#[tokio::test]
async fn rebinding_discards_the_previous_scope_even_with_history_in_flight() -> rd_core::Result<()>
{
    let dir = tempfile::Builder::new()
        .prefix("rd-version-switch-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let a = cx.add_project("First".into());
    let b = cx.add_project("Second".into());
    cx.change_project(a);
    let ctx = egui::Context::default();
    let Update::Loaded(history) = flow::load(&cx, &ctx).await.unwrap()? else {
        panic!("expected a history");
    };
    let mut draft = Plan::new(Status::Baseline, vec![]);
    draft.message = "First project only".into();
    let receipt = Uuid::new_v4();
    draft.submitted = Some(receipt);
    let Update::Saved(history) = flow::append(&cx, &ctx, Arc::new(history), draft)
        .await
        .unwrap()?
    else {
        panic!("expected a saved version");
    };
    let id = history.nodes()[0].id;
    assert_eq!(id, receipt);
    assert!(history.nodes()[0].plan.submitted.is_none());
    let mut view = Versions {
        binding: Some((cx.workspace_id, a)),
        history: Some(Arc::new(history)),
        ..Versions::default()
    };
    let source = Uuid::new_v4();
    view.draft_with_reason(
        source,
        "First project's branch",
        "Compare methods",
        flow::Outcome::Undecided,
        "Awaiting observations",
    )?;
    view.refresh(&cx, &ctx);
    let parked = view.take_draft().unwrap();
    assert!(view.snapshot().is_none());
    cx.change_project(b);
    view.sync(&cx, &ctx);
    assert!(view.focus_node(id).is_err());
    assert!(
        view.snapshot()
            .is_none_or(|(h, current)| h.nodes().is_empty() && current.is_none())
    );
    assert!(
        view.draft
            .is_none_or(|p| p.message.is_empty() && p.parents.is_empty())
    );
    let Update::Loaded(other) = flow::load(&cx, &ctx).await.unwrap()? else {
        panic!("expected a history");
    };
    assert!(other.nodes().is_empty());
    assert!(
        flow::adopt(&cx, &ctx, Arc::new(other), id)
            .await
            .unwrap()
            .is_err()
    );
    cx.change_project(a);
    let Update::Loaded(returned) = flow::load(&cx, &ctx).await.unwrap()? else {
        panic!("expected a history");
    };
    assert_eq!(returned.nodes()[0].id, id);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut restored = Versions {
        pending: Some(rx),
        ..Default::default()
    };
    restored.restore_draft(parked);
    assert!(tx.send(Ok(Update::Loaded(returned))).is_ok());
    restored.poll();
    let plan = restored.take_draft().unwrap();
    assert_eq!(plan.parents, [id]);
    assert_eq!(plan.document, Some(source));
    assert_eq!(plan.message, "First project's branch");
    assert_eq!(plan.motivation, "Compare methods");
    assert_eq!(plan.reason, "Awaiting observations");
    Ok(())
}

#[test]
fn home_draft_prefers_adoption_over_selection_and_skips_dead_ends_without_adoption() {
    let mut nodes = [Status::Baseline, Status::Exploring, Status::DeadEnd].map(|status| Commit {
        id: Uuid::new_v4(),
        unix_seconds: 0,
        plan: Plan::new(status, vec![]),
    });
    for i in 0..nodes.len() {
        nodes[i].plan.message = format!("Method {i}");
        if i > 0 {
            nodes[i].plan.parents = vec![nodes[0].id];
        }
    }
    for (adopted, parent) in [(Some(0usize), 0), (None, 1)] {
        let mut view = loaded(&nodes, adopted.map(|i| nodes[i].id));
        view.selected = 2;
        view.draft_from_current("New idea").unwrap();
        let draft = view.draft.as_ref().unwrap();
        assert_eq!(draft.parents, [nodes[parent].id]);
        assert_eq!(draft.status, Status::Proposed);
        assert_eq!(view.snapshot().unwrap().1, adopted);
        view.focus_node(nodes[2].id).unwrap();
        assert_eq!(view.selected, 2);
        assert!(view.focus_node(Uuid::nil()).is_err());
        assert_eq!(view.selected, 2);
        assert_eq!(view.draft.as_ref().unwrap().parents, [nodes[parent].id]);
        assert_eq!(view.snapshot().unwrap().1, adopted);
        assert!(view.draft_from_current("Other").is_err());
        assert_eq!(view.draft.unwrap().message, "New idea");
    }
}

#[test]
fn returning_after_a_save_only_consumes_its_own_unmodified_receipt() {
    let mut empty = loaded(&[], None);
    assert!(empty.take_draft().is_none());
    let mut plan = Plan::new(Status::Baseline, vec![]);
    plan.message = "Original".into();
    let node = Commit {
        id: Uuid::from_u128(7),
        unix_seconds: 0,
        plan: plan.clone(),
    };
    let mut view = loaded(std::slice::from_ref(&node), None);
    plan.submitted = Some(node.id);
    view.restore_draft(plan.clone());
    assert!(view.take_draft().is_none());
    plan.message = "My newer wording".into();
    let mut changed = loaded(std::slice::from_ref(&node), None);
    changed.restore_draft(plan);
    let changed = changed.take_draft().unwrap();
    assert_eq!(changed.message, "My newer wording");
    assert!(changed.parents.is_empty());
    let mut similar = loaded(std::slice::from_ref(&node), None);
    similar.restore_draft(node.plan);
    assert_eq!(similar.take_draft().unwrap().message, "Original");
}

#[test]
fn a_missing_parent_cannot_turn_a_parked_branch_into_a_new_root_or_another_branch() {
    let mut plan = Plan::new(Status::Proposed, vec![Uuid::from_u128(1)]);
    plan.message = "Preserve these edits".into();
    let mut empty = loaded(&[], None);
    empty.restore_draft(plan);
    let parked = empty.take_draft().unwrap();
    assert_eq!(parked.status, Status::Proposed);
    let replacement = Commit {
        id: Uuid::from_u128(2),
        unix_seconds: 0,
        plan: Plan::new(Status::Baseline, vec![]),
    };
    let mut changed = loaded(&[replacement], None);
    changed.restore_draft(parked);
    let recovered = changed.take_draft().unwrap();
    assert_eq!(recovered.message, "Preserve these edits");
    assert!(recovered.parents.is_empty());
}

#[test]
fn fresh_history_does_not_open_a_form_or_replace_an_explicit_correction() {
    let mut view = loaded(&[], None);
    assert!(view.draft.is_none());
    view.draft_from_current("").unwrap();
    assert!(view.take_draft().is_none());
    let mut view = loaded(&[], None);
    view.draft_from_current("").unwrap();
    view.draft.as_mut().unwrap().motivation = "Original notes".into();
    assert!(
        view.draft_with_reason(
            Uuid::new_v4(),
            "Replacement",
            "",
            flow::Outcome::Undecided,
            ""
        )
        .is_err()
    );
    assert_eq!(view.take_draft().unwrap().motivation, "Original notes");
}

#[test]
fn document_review_opens_the_exact_source_and_can_save_without_editing() {
    use crate::ui::kit::geometry;
    use egui::{Event, PointerButton};
    use inspector::Action;

    let source = Uuid::from_u128(13);
    let mut view = loaded(&[], None);
    view.draft_with_reason(
        source,
        "Try sampling",
        "Reduce cost",
        flow::Outcome::Failed,
        "Sampling bias",
    )
    .unwrap();
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let frame = |events| {
        let mut action = None;
        let scene = geometry::draw(&ctx, 360., events, |ui| {
            action = inspector::review(ui, view.draft.as_ref().unwrap(), &[]);
        });
        (scene, action)
    };
    let (scene, action) = frame(vec![]);
    assert!(action.is_none());
    scene.full_text("Reduce cost");
    scene.full_text("Sampling bias");
    let click = |label: &str| {
        let pos = frame(vec![]).0.full_text(label).center();
        let events = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        assert!(frame(events(true)).1.is_none());
        frame(events(false)).1
    };
    assert!(
        matches!(click(tr!("Source document", "来源文档")), Some(Action::Document(id)) if id == source)
    );
    assert!(matches!(click(tr!("Edit", "编辑")), Some(Action::Edit)));
    assert!(matches!(
        click(tr!("Save version", "保存版本")),
        Some(Action::Save)
    ));
}

#[test]
fn reasoning_handoff_is_editable_but_never_overwrites_or_saves_a_draft() {
    let mut view = loaded(&[], None);
    let source = Uuid::new_v4();
    view.draft_with_reason(
        source,
        "Tweak",
        "Check memory",
        flow::Outcome::Failed,
        "Overshot",
    )
    .unwrap();
    assert!(
        view.draft_with_reason(Uuid::new_v4(), "Replace", "", flow::Outcome::Succeeded, "")
            .is_err()
    );
    let plan = view.draft.as_ref().unwrap();
    assert_eq!(plan.document, Some(source));
    assert_eq!(plan.message, "Tweak");
    assert_eq!(plan.motivation, "Check memory");
    assert_eq!(plan.outcome, flow::Outcome::Failed);
    assert_eq!(plan.reason, "Overshot");
    assert!(!view.editing);
    assert!(plan.submitted.is_none());
    assert!(view.snapshot().unwrap().0.nodes().is_empty());
}

#[tokio::test]
async fn failed_version_offers_caution_beside_adopted_and_keeps_unrelated_drafts()
-> rd_core::Result<()> {
    use crate::ui::kit::geometry;
    use egui::{Event, PointerButton};
    use inspector::Action;

    let make = |id: u128, status: Status, parents: &[u128], message: &str| {
        let mut plan = Plan::new(
            status,
            parents.iter().map(|&p| Uuid::from_u128(p)).collect(),
        );
        plan.message = message.to_owned();
        Commit {
            id: Uuid::from_u128(id),
            unix_seconds: 1,
            plan,
        }
    };
    let mut failed = make(3, Status::DeadEnd, &[1], "Bootstrap widening");
    failed.plan.outcome = flow::Outcome::Failed;
    failed.plan.reason = "Variance exploded when the queue widened".into();
    let nodes = [
        make(1, Status::Baseline, &[], "Common procedure"),
        make(2, Status::Proposed, &[1], "Stratified sampling"),
        failed,
    ];
    let dir = tempfile::Builder::new()
        .prefix("rd-version-caution-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let graph = Graph::new(&nodes);
    let mut view = loaded(&nodes, Some(Uuid::from_u128(2)));
    view.draft_from_current("Keep my unrelated draft").unwrap();
    let frame = |cx: &mut Desk, selected: usize, draft_open: bool, events: Vec<Event>| {
        let mut action = None;
        let scene = geometry::draw(&ctx, 720., events, |ui| {
            action = inspector::view(ui, cx, &nodes, selected, Some(1), draft_open, &graph);
        });
        (scene, action)
    };
    let click = |cx: &mut Desk, selected: usize, draft_open: bool, label: &str| {
        let pos = frame(cx, selected, draft_open, vec![])
            .0
            .full_text(label)
            .center();
        let events = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        assert!(frame(cx, selected, draft_open, events(true)).1.is_none());
        frame(cx, selected, draft_open, events(false)).1
    };

    // Failed version: caution is the only handoff; adoption and branching are absent.
    let (scene, _) = frame(&mut cx, 2, false, vec![]);
    assert_eq!(
        scene.buttons(tr!("Use as caution", "作为失败参照")).len(),
        1
    );
    assert!(
        scene
            .buttons(&trf!("Branch from V2", "从 V2 分支"))
            .is_empty()
    );
    assert!(scene.buttons(&trf!("Adopt V2", "采用 V2")).is_empty());
    assert!(
        scene
            .buttons(tr!("Plan experiment with AI", "让 AI 规划实验"))
            .is_empty()
    );
    assert!(frame(&mut cx, 2, true, vec![]).1.is_none());
    click(&mut cx, 2, true, tr!("Use as caution", "作为失败参照"));
    let Some(crate::desk::Intent::Ask { query, sources }) = cx.queue.pop_front() else {
        panic!("caution must seed a chat draft");
    };
    assert!(sources.is_empty());
    assert!(query.contains("V2") && query.contains("Bootstrap widening"));
    assert!(query.contains("Variance exploded when the queue widened"));
    assert!(
        !query.contains(&Uuid::from_u128(3).to_string()),
        "raw uuid leaked: {query}"
    );
    assert!(query.contains("V1") && query.contains("Stratified sampling"));
    assert!(query.contains(tr!("Next verification", "下一步核验")));
    assert!(cx.queue.is_empty());
    let draft = view.draft.as_ref().unwrap();
    assert_eq!(draft.message, "Keep my unrelated draft");
    assert_eq!(draft.parents, [Uuid::from_u128(2)]);

    // Current solution: ordinary branch editing stays, and the failed fork is linked.
    let (scene, _) = frame(&mut cx, 1, false, vec![]);
    assert_eq!(
        scene.buttons(tr!("Use as caution", "作为失败参照")).len(),
        0
    );
    assert_eq!(
        scene.buttons(&trf!("Branch from V1", "从 V1 分支")).len(),
        1
    );
    let sibling = format!(
        "V2 · {} · Bootstrap widening",
        status_label(Status::DeadEnd)
    );
    scene.full_text(&sibling);
    assert!(matches!(
        click(&mut cx, 1, false, &sibling),
        Some(Action::View(2))
    ));
    Ok(())
}

#[tokio::test]
async fn only_recorded_failures_become_cautions() -> rd_core::Result<()> {
    use crate::ui::kit::geometry;

    let make = |id: u128, status: Status, parents: &[u128], message: &str| {
        let mut plan = Plan::new(
            status,
            parents.iter().map(|&p| Uuid::from_u128(p)).collect(),
        );
        plan.message = message.to_owned();
        Commit {
            id: Uuid::from_u128(id),
            unix_seconds: 1,
            plan,
        }
    };
    let mut failed = make(3, Status::Proposed, &[1], "Failed proposed");
    failed.plan.outcome = flow::Outcome::Failed;
    let nodes = [
        make(1, Status::Baseline, &[], "Common procedure"),
        make(2, Status::DeadEnd, &[1], "Dead without recorded outcome"),
        failed,
        make(4, Status::Proposed, &[1], "Open proposed"),
    ];
    let dir = tempfile::Builder::new()
        .prefix("rd-version-predicate-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let graph = Graph::new(&nodes);
    let mut scene_for = |selected: usize| {
        geometry::draw(&ctx, 720., vec![], |ui| {
            let _ = inspector::view(ui, &mut cx, &nodes, selected, Some(0), false, &graph);
        })
    };
    for selected in [1usize, 2] {
        let scene = scene_for(selected);
        assert_eq!(
            scene.buttons(tr!("Use as caution", "作为失败参照")).len(),
            1,
            "V{selected} must offer caution"
        );
        assert!(
            scene
                .buttons(&trf!("Branch from V{selected}", "从 V{selected} 分支"))
                .is_empty(),
            "V{selected} must not offer branching"
        );
    }
    let scene = scene_for(3);
    assert_eq!(
        scene.buttons(tr!("Use as caution", "作为失败参照")).len(),
        0
    );
    assert_eq!(
        scene.buttons(&trf!("Branch from V3", "从 V3 分支")).len(),
        1
    );
    Ok(())
}

#[test]
fn initial_draft_preserves_user_changes_and_limits_multiline_summaries() {
    let mut view = loaded(&[], None);
    let text = format!(" \tFirst\r\n{}", "文".repeat(flow::MESSAGE_LIMIT));
    view.draft_from_current(&text).unwrap();
    let plan = view.draft.as_ref().unwrap();
    assert_eq!(plan.status, Status::Baseline);
    assert!(plan.parents.is_empty());
    assert!(plan.message.starts_with("First 文"));
    assert_eq!(plan.message.chars().count(), flow::MESSAGE_LIMIT);
    assert!(view.draft_from_current("Replacement").is_err());
    let draft = view.draft.as_mut().unwrap();
    draft.message.clear();
    draft.motivation = "Keep my reasoning".into();
    assert!(view.draft_from_current("Replacement").is_err());
    let draft = view.draft.as_mut().unwrap();
    draft.motivation.clear();
    draft.folders.insert(flow::Folder::Writing, "review".into());
    assert!(view.draft_from_current("Replacement").is_err());
    assert!(
        view.draft
            .unwrap()
            .folders
            .contains_key(&flow::Folder::Writing)
    );
    assert!(
        Versions::default()
            .draft_from_current("No project")
            .is_err()
    );
}
