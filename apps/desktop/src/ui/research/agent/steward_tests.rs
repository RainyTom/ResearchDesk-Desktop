use super::*;
use crate::{
    flow::{
        library::assistant::protocol::steward::{NoteAction, marker},
        models::{ModelRoute, Operation, Outcome, Service},
        research::agent::decode,
    },
    ui::conversation::{selector, steward::StewardCall},
};
use rd_core::{ProviderId, Purpose};
use rd_models::Provider;
use rd_research::build_context;

fn fixture() -> Result<(tempfile::TempDir, Desk, Chat)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-agent-steward-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("data"))?,
        tokio::runtime::Handle::current(),
    )?;
    let id = cx.add_project("Chat".into());
    cx.change_project(id);
    cx.queue.clear();
    let mut chat = Chat::default();
    chat.bind(cx.workspace_id, id);
    Ok((dir, cx, chat))
}

/// A configured desk whose global research default is provider A / shared-model.
async fn configured() -> Result<(tempfile::TempDir, Desk, Chat, ProviderId)> {
    let (dir, mut cx, mut chat) = fixture()?;
    let store = cx.store.clone();
    let Outcome::Ready(engine) =
        crate::flow::models::run(None, Operation::Load(store), Default::default(), |_| {}).await?
    else {
        panic!("expected a loaded model registry");
    };
    let provider = |base: &str, models: &[&str]| -> Result<Provider> {
        let mut service = Service::CustomMessages.draft()?;
        service.base_url = base.into();
        service.models = models.iter().map(|m| (*m).to_owned()).collect();
        Ok(service)
    };
    let a = provider(
        "https://stamp-a.invalid/v1",
        &["shared-model", "other-model"],
    )?;
    let b = provider("https://stamp-b.invalid/v1", &["shared-model"])?;
    let (a_id, b_id) = (a.id, b.id);
    let save = |operation| {
        crate::flow::models::run(Some(engine.clone()), operation, Default::default(), |_| {})
    };
    save(Operation::Save(a)).await?;
    save(Operation::Save(b)).await?;
    save(Operation::Select(
        Purpose::Research,
        None,
        Some(ModelRoute {
            provider_id: a_id,
            model_id: "shared-model".into(),
        }),
    ))
    .await?;
    cx.engine = Some(engine);
    cx.queue.clear();
    chat.route = Route::Default;
    Ok((dir, cx, chat, b_id))
}

async fn select_default(cx: &Desk, provider_id: ProviderId) -> Result<()> {
    let engine = cx.engine.as_ref().expect("configured engine");
    crate::flow::models::run(
        Some(engine.clone()),
        Operation::Select(
            Purpose::Research,
            None,
            Some(ModelRoute {
                provider_id,
                model_id: "shared-model".into(),
            }),
        ),
        Default::default(),
        |_| {},
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn project_natural_command_emits_without_model_and_preserves_draft_and_scope() -> Result<()> {
    let (_dir, mut cx, mut chat) = fixture()?;
    assert!(cx.engine.is_none(), "fixture must stay unconfigured");
    let (workspace, project) = (cx.workspace_id, cx.project_id);
    for text in [
        "/project Graph Atlas",
        "Create a project called Graph Atlas",
        "新建课题 图研究",
    ] {
        cx.queue.clear();
        chat.input.query = text.into();
        let handled = chat.steward_command(&mut cx).expect("command handled");
        handled?;
        assert_eq!(chat.input.query, text, "draft preserved for {text}");
        assert_eq!(cx.workspace_id, workspace, "scope preserved for {text}");
        assert_eq!(cx.project_id, project, "scope preserved for {text}");
        assert!(
            chat.worker.is_none() && chat.pending.is_none(),
            "no model work for {text}"
        );
        let Intent::ProposeProject {
            scope: queued,
            name,
            ..
        } = &cx.queue[0]
        else {
            panic!(
                "expected a project proposal for {text}, got {:?}",
                cx.queue[0]
            );
        };
        assert_eq!(queued.workspace_id, workspace);
        assert_eq!(queued.project_id, project);
        let expected = if text.contains("图研究") {
            "图研究"
        } else {
            "Graph Atlas"
        };
        assert_eq!(name, expected);
    }
    Ok(())
}

#[tokio::test]
async fn note_commands_emit_scoped_knowledge_requests() -> Result<()> {
    let (_dir, mut cx, mut chat) = fixture()?;
    chat.input.query = "/note edit Graph Atlas | old word | new word".into();
    chat.steward_command(&mut cx).expect("handled")?;
    let Intent::Knowledge(request) = &cx.queue[0] else {
        panic!("expected a knowledge request, got {:?}", cx.queue[0]);
    };
    assert!(matches!(
        &request.action,
        crate::steward::Action::Edit { title, find, replace }
            if title == "Graph Atlas" && find == "old word" && replace == "new word"
    ));

    cx.queue.clear();
    chat.input.query = "/note trash".into();
    chat.steward_command(&mut cx).expect("handled")?;
    let Intent::Knowledge(request) = &cx.queue[0] else {
        panic!("expected a knowledge request");
    };
    assert!(matches!(request.action, crate::steward::Action::ListTrash));
    Ok(())
}

#[tokio::test]
async fn natural_command_goes_to_a_configured_model_but_slash_stays_local() -> Result<()> {
    let (_dir, mut cx, mut chat, _b) = configured().await?;
    chat.input.query = "Create a project called Graph Atlas".into();
    assert!(
        chat.steward_command(&mut cx).is_none(),
        "a configured model must receive natural requests"
    );
    assert!(cx.queue.is_empty());

    chat.input.query = "/project Graph Atlas".into();
    chat.steward_command(&mut cx).expect("slash handled")?;
    assert!(matches!(cx.queue[0], Intent::ProposeProject { .. }));
    Ok(())
}

#[tokio::test]
async fn malformed_and_ordinary_text_stay_inert() -> Result<()> {
    let (_dir, mut cx, mut chat) = fixture()?;
    chat.input.query = "/note bogus Graph Atlas".into();
    let handled = chat.steward_command(&mut cx).expect("attempt handled");
    assert!(handled.is_err());
    assert_eq!(chat.input.query, "/note bogus Graph Atlas");
    assert!(cx.queue.is_empty());

    chat.input.query = "What is the recall of this method?".into();
    assert!(
        chat.steward_command(&mut cx).is_none(),
        "ordinary chat continues"
    );
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn received_ai_suggestion_reviews_to_project_and_route_or_scope_switch_invalidates()
-> Result<()> {
    let (_dir, mut cx, mut chat, b_id) = configured().await?;
    // A valid natural user turn; the configured model's reply carries its
    // linked marker, which decode validates and strips.
    let context = build_context(cx.project_id, &[], "Create a project called Graph Atlas")?;
    let marked = format!(
        "Ready.\n{}",
        marker(&StewardCall::Project {
            name: "Graph Atlas".into(),
            question: String::new()
        })
    );
    let (answer, action, call) = decode(&context, false, marked)?;
    assert_eq!(answer, "Ready.");
    assert!(action.is_none());
    let call = call.expect("linked suggestion");
    // Freeze the route exactly as dispatch does, then apply the answer.
    chat.sending_stamp = selector::freeze_stamp(&cx, &chat.route, false);
    assert!(chat.sending_stamp.is_some());
    let turn = Arc::new(Exchange {
        context,
        label: "model".into(),
        answer,
        action: None,
        private: None,
        details: Default::default(),
    });
    let approved = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(turn, approved, 0, Report::None, Some(call), None),
    )?;
    assert_eq!(chat.history.len(), 1);
    assert!(
        !chat.history[0].answer.contains("rd-propose"),
        "marker never enters history"
    );
    assert_eq!(
        chat.turns[&0].steward.as_ref().map(|s| &s.call),
        Some(&StewardCall::Project {
            name: "Graph Atlas".into(),
            question: String::new()
        })
    );

    // Clicking Review emits the scoped project proposal.
    chat.review_steward(&mut cx, 0);
    assert_eq!(cx.queue.len(), 1);
    let Intent::ProposeProject { scope, name, .. } = &cx.queue[0] else {
        panic!("expected a project proposal, got {:?}", cx.queue[0]);
    };
    assert_eq!(scope.workspace_id, cx.workspace_id);
    assert_eq!(scope.project_id, cx.project_id);
    assert_eq!(name, "Graph Atlas");

    // A route switch invalidates the frozen stamp.
    cx.queue.clear();
    select_default(&cx, b_id).await?;
    chat.review_steward(&mut cx, 0);
    assert!(
        cx.queue.is_empty(),
        "a changed route must not reuse the suggestion"
    );

    // A scope switch invalidates it too (checked before the route stamp).
    // Switching projects emits an unrelated lifecycle Intent::Changed;
    // that is harmless as long as no authorization intent is queued.
    let other = cx.add_project("Other".into());
    cx.change_project(other);
    chat.review_steward(&mut cx, 0);
    assert!(
        !cx.queue
            .iter()
            .any(|intent| matches!(intent, Intent::ProposeProject { .. } | Intent::Knowledge(_))),
        "a foreign project must not reuse the suggestion: {:?}",
        cx.queue
    );
    Ok(())
}

#[tokio::test]
async fn ordinary_model_reply_stores_no_suggestion() -> Result<()> {
    let (_dir, mut cx, mut chat) = fixture()?;
    let context = build_context(cx.project_id, &[], "How many vectors are indexed?")?;
    let (answer, _, call) = decode(&context, false, "32 vectors.".into())?;
    assert_eq!(
        call, None,
        "no marker, no suggestion, no template instruction effect"
    );
    let turn = Arc::new(Exchange {
        context,
        label: "model".into(),
        answer,
        action: None,
        private: None,
        details: Default::default(),
    });
    let approved = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(turn, approved, 0, Report::None, None, None),
    )?;
    assert!(chat.turns[&0].steward.is_none());
    chat.review_steward(&mut cx, 0);
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn binding_change_drops_steward_proposals_with_the_thread() -> Result<()> {
    let (_dir, mut cx, mut chat) = fixture()?;
    let other = cx.add_project("Other".into());
    chat.turns.insert(
        0,
        TurnMark {
            id: TaskId::new(),
            portable: true,
            manuscript: false,
            archived: vec![],
            branch: None,
            trail: None,
            trail_edges: vec![],
            steward: Some(steward::StewardTurn {
                call: StewardCall::Note(NoteAction::ListTrash),
                workspace: cx.workspace_id,
                stamp: None,
            }),
        },
    );
    chat.bind(cx.workspace_id, other);
    assert!(
        chat.turns.is_empty(),
        "a foreign binding starts a fresh thread"
    );
    Ok(())
}
