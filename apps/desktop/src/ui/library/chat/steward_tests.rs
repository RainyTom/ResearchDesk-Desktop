use super::*;
use crate::flow::{
    discussions::Origin,
    library::assistant::protocol::steward::NoteAction,
    models::{ModelRoute, Operation, Outcome, Service},
};
use crate::ui::conversation::selector;
use rd_core::{ProviderId, Purpose};
use rd_models::Provider;

fn fixture() -> Result<(tempfile::TempDir, Desk)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-chat-steward-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    Ok((dir, cx))
}

/// A configured desk whose global research default is provider A / shared-model.
async fn configured() -> Result<(tempfile::TempDir, Desk, ProviderId, ProviderId)> {
    let (dir, mut cx) = fixture()?;
    let store = cx.store.clone();
    let Outcome::Ready(engine) = crate::flow::models::run(
        None,
        Operation::Load(store.clone()),
        Default::default(),
        |_| {},
    )
    .await?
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
    Ok((dir, cx, a_id, b_id))
}

async fn select(cx: &Desk, provider_id: ProviderId) -> Result<()> {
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
async fn composer_command_emits_without_a_configured_model_and_keeps_the_draft() -> Result<()> {
    let (_dir, mut cx) = fixture()?;
    assert!(cx.engine.is_none(), "fixture must stay unconfigured");
    let scope = cx.scope();
    let mut chat = Chat {
        query: "/note find Graph Atlas".into(),
        ..Default::default()
    };
    assert!(chat.steward_command(&mut cx)?);
    assert_eq!(
        chat.query, "/note find Graph Atlas",
        "the draft is preserved"
    );
    assert!(chat.round.is_none(), "no model round may start");
    assert_eq!(cx.queue.len(), 1);
    let Intent::Knowledge(request) = &cx.queue[0] else {
        panic!("expected a knowledge request, got {:?}", cx.queue[0]);
    };
    assert_eq!(request.scope.workspace_id, scope.workspace_id);
    assert_eq!(request.scope.project_id, scope.project_id);
    assert!(matches!(
        &request.action,
        crate::steward::Action::Find { query } if query == "Graph Atlas"
    ));
    Ok(())
}

#[tokio::test]
async fn natural_project_command_emits_a_scoped_proposal_without_switching_scope() -> Result<()> {
    let (_dir, mut cx) = fixture()?;
    let scope = cx.scope();
    let project = cx.project_id;
    for text in ["Create a project called Graph Atlas", "新建课题 图研究"] {
        cx.queue.clear();
        let mut chat = Chat {
            query: text.into(),
            ..Default::default()
        };
        assert!(chat.steward_command(&mut cx)?, "{text}");
        assert_eq!(cx.project_id, project, "{text} must not switch project");
        let Intent::ProposeProject {
            scope: queued,
            name,
            ..
        } = &cx.queue[0]
        else {
            panic!("expected a project proposal for {text}");
        };
        assert_eq!(queued.workspace_id, scope.workspace_id);
        assert_eq!(queued.project_id, scope.project_id);
        let expected = if text.starts_with("Create") {
            "Graph Atlas"
        } else {
            "图研究"
        };
        assert_eq!(name, expected);
    }
    Ok(())
}

#[tokio::test]
async fn natural_command_goes_to_a_configured_model_but_slash_stays_local() -> Result<()> {
    let (_dir, mut cx, _a, _b) = configured().await?;
    let mut chat = Chat {
        query: "Create a project called Graph Atlas".into(),
        ..Default::default()
    };
    assert!(
        !chat.steward_command(&mut cx)?,
        "a configured model must receive natural requests so its suggestion can be reviewed"
    );
    assert!(cx.queue.is_empty());

    let mut chat = Chat {
        query: "/project Graph Atlas".into(),
        ..Default::default()
    };
    assert!(
        chat.steward_command(&mut cx)?,
        "slash forms never wait for a model"
    );
    assert!(matches!(cx.queue[0], Intent::ProposeProject { .. }));
    Ok(())
}

#[tokio::test]
async fn malformed_and_ordinary_text_enqueue_nothing() -> Result<()> {
    let (_dir, mut cx) = fixture()?;
    for text in [
        "/note edit Title | only-one-part",
        "/note frobnicate X",
        "/project ../escape",
    ] {
        let mut chat = Chat {
            query: text.into(),
            ..Default::default()
        };
        assert!(chat.steward_command(&mut cx).is_err(), "{text}");
        assert_eq!(chat.query, text, "{text} draft kept for correction");
        assert!(cx.queue.is_empty(), "{text}");
    }
    let mut chat = Chat {
        query: "What is HNSW?".into(),
        ..Default::default()
    };
    assert!(
        !chat.steward_command(&mut cx)?,
        "ordinary chat stays on the model path"
    );
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn received_ai_suggestion_reviews_to_knowledge_and_route_switch_invalidates_it() -> Result<()>
{
    let (_dir, mut cx, _a, b_id) = configured().await?;
    let panel = Panel::default();
    let ctx = Context::default();
    // A valid user turn, then the model's answer carrying its linked marker.
    let mut chat = Chat {
        query: "Find a note about Graph Atlas".into(),
        ..Default::default()
    };
    let mut round = Round::pending(&chat, &panel, &cx, Range::General);
    // Exactly what approve() freezes before dispatch.
    round.steward_stamp = selector::freeze_stamp(&cx, &chat.route, true);
    chat.round = Some(round);
    // The validated call travels out-of-band (Reply::Proposed), never in text.
    chat.steward_call = Some(crate::ui::conversation::steward::StewardCall::Note(
        NoteAction::Find {
            query: "Graph Atlas".into(),
        },
    ));
    chat.finish(
        &ctx,
        &mut cx,
        Origin::Library,
        Some("Here is what I found.".into()),
        Default::default(),
    );
    assert_eq!(chat.replies.len(), 1);
    assert_eq!(
        chat.replies[0].answer, "Here is what I found.",
        "marker stays out of the stored answer"
    );
    assert!(
        !chat
            .history(None, "", &[])
            .iter()
            .any(|m| m.content.contains("rd-propose"))
    );
    assert!(
        chat.proposals.contains_key(&0),
        "suggestion frozen on its own turn"
    );

    // Clicking Review emits exactly the scoped knowledge request.
    chat.review_proposal(&mut cx, 0);
    assert_eq!(cx.queue.len(), 1);
    let Intent::Knowledge(request) = &cx.queue[0] else {
        panic!("expected a knowledge request, got {:?}", cx.queue[0]);
    };
    assert!(matches!(
        &request.action,
        crate::steward::Action::Find { query } if query == "Graph Atlas"
    ));

    // Switching the default route makes the frozen stamp stale: inert now.
    cx.queue.clear();
    select(&cx, b_id).await?;
    chat.review_proposal(&mut cx, 0);
    assert!(
        cx.queue.is_empty(),
        "a changed route must not reuse the suggestion"
    );
    Ok(())
}

#[tokio::test]
async fn wrong_scope_or_missing_stamp_is_inert_at_review() -> Result<()> {
    let (_dir, mut cx) = fixture()?;
    let call = crate::ui::conversation::steward::StewardCall::Note(NoteAction::Find {
        query: "Graph Atlas".into(),
    });
    let mut chat = Chat::default();
    chat.proposals.insert(
        0,
        steward::Proposal {
            call: call.clone(),
            workspace: rd_core::WorkspaceId::new(),
            project: cx.project_id,
            stamp: selector::freeze_stamp(&cx, &crate::flow::research::agent::Route::Default, true),
        },
    );
    chat.review_proposal(&mut cx, 0);
    assert!(cx.queue.is_empty(), "wrong workspace");

    chat.proposals.insert(
        0,
        steward::Proposal {
            call,
            workspace: cx.workspace_id,
            project: rd_core::ProjectId::new(),
            stamp: None,
        },
    );
    chat.review_proposal(&mut cx, 0);
    assert!(cx.queue.is_empty(), "wrong project / unfrozen stamp");
    Ok(())
}

#[tokio::test]
async fn submit_still_rejects_unknown_slash_commands_as_before() -> Result<()> {
    let (_dir, cx) = fixture()?;
    let panel = Panel::default();
    let ctx = Context::default();
    let mut chat = Chat {
        query: "/frobnicate".into(),
        ..Default::default()
    };
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(cx.queue.is_empty());
    Ok(())
}
