use super::*;

#[test]
fn delegation_requires_an_explicit_request_and_never_matches_background_prose() {
    for q in [
        "普通问答",
        "子代理是什么？",
        "不要让子代理去研究",
        "An example: ask a subagent to check",
        "How do I use subagents?",
        "请不要调用子代理复核",
    ] {
        assert_eq!(requested(q), 0, "{q}");
    }
    for q in ["请让子代理复核这个方案", "Ask a subagent to review this", "用子智能体检查证据"]
    {
        assert_eq!(requested(q), 1, "{q}");
    }
    assert_eq!(requested("让两个子代理分别查证这个设想"), 2);
    assert_eq!(requested("Please use two subagents to cross-check"), 2);
}

#[test]
fn independent_review_packet_cannot_carry_paths_local_tokens_or_an_unbounded_answer() {
    let review =
        Role::Audit.packet("What follows?", "According to the draft [S7], re-check [E3] and [P1].").unwrap();
    assert!(
        review.evidence.is_empty()
            && review.papers.is_empty()
            && review.history.is_empty()
            && !review.organize
    );
    assert!(
        !review.query.contains("[S7]") && !review.query.contains("[E3]") && !review.query.contains("[P1]")
    );
    assert!(review.query.contains("According to the draft"));
    for answer in [r"C:\private\note.md", "api_key=secret", &"a".repeat(17000)] {
        assert!(Role::Audit.packet("Review", answer).is_err());
    }
}

#[tokio::test]
async fn child_stops_at_review_and_cannot_be_submitted_after_its_conversation_changes() -> anyhow::Result<()>
{
    use crate::flow::models::{self, ModelRoute, Operation, Outcome, Service};
    let temp = tempfile::Builder::new().prefix("rd-crew-test-").tempdir()?;
    let store = rd_store::Store::open(temp.path())?;
    let mut cx = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    let home = cx.add_project("Home".into());
    cx.change_project(home);
    let Outcome::Ready(engine) =
        models::run(None, Operation::Load(store), Default::default(), |_| {}).await?
    else {
        panic!()
    };
    let mut p = Service::CustomMessages.draft()?;
    p.base_url = "https://example.invalid/v1".into();
    p.models = vec!["reviewer".into()];
    let route = ModelRoute { provider_id: p.id, model_id: "reviewer".into() };
    let op = |operation| models::run(Some(engine.clone()), operation, Default::default(), |_| {});
    op(Operation::Save(p)).await?;
    op(Operation::Select(rd_core::Purpose::Research, None, Some(route))).await?;
    cx.engine = Some(engine);
    let mut crew = Crew::default();
    let ctx = egui::Context::default();
    let sample = Subject {
        turn: 2,
        question: "Check P",
        answer: "The reported average may hide variation.",
        project: false,
        route: &Route::Default,
    };
    crew.start(&ctx, &cx, sample, Role::Audit);
    crew.start(&ctx, &cx, sample, Role::Counter);
    assert_eq!(crew.len(), 2);
    for job in &mut crew.jobs {
        let State::Preparing(handle) = &mut job.state else { panic!("not queued") };
        let packet = (&mut *handle).await??;
        assert!(matches!(packet.effect, rd_core::Effect::Send(_)));
        job.state = State::Review(packet);
    }
    assert_eq!(crew.waiting(), 2);
    let before = crew.jobs[0].id;
    crew.cancel(before);
    assert_eq!(crew.waiting(), 1);
    assert!(matches!(crew.jobs[0].state, State::Cancelled));
    let other = cx.add_project("Other".into());
    cx.change_project(other);
    crew.tick(&ctx, &cx, &Route::Default);
    // The parked approval is cancelled, never polled into a result in the
    // other project, and its terminal receipt is hidden under its owner.
    assert_eq!(crew.len(), 0);
    assert_eq!(crew.waiting(), 0);
    assert_eq!(crew.parked[&(cx.workspace_id, home)].len(), 2);
    cx.change_project(home);
    crew.tick(&ctx, &cx, &Route::Default);
    assert_eq!(crew.len(), 2);
    assert!(crew.jobs.iter().all(|job| matches!(job.state, State::Cancelled)));
    Ok(())
}

fn child(turn: usize, state: State) -> Child {
    Child {
        turn,
        role: Role::Audit,
        id: TaskId::new(),
        model: "reviewer".into(),
        project: true,
        state,
        since: Instant::now(),
        elapsed: None,
    }
}

fn done(text: &str) -> State {
    State::Done(text.into(), Default::default())
}

#[tokio::test]
async fn scope_switch_cancels_in_flight_but_completed_opinion_survives_return() -> anyhow::Result<()>
{
    let temp = tempfile::Builder::new().prefix("rd-crew-scope-").tempdir()?;
    let store = rd_store::Store::open(temp.path())?;
    let mut cx = Desk::new(store, tokio::runtime::Handle::current())?;
    let home = cx.add_project("Home".into());
    cx.change_project(home);
    let other = cx.add_project("Other".into());
    let (prep_tx, prep_rx) = oneshot::channel();
    let (run_tx, run_rx) = oneshot::channel();
    let cancel = CancellationToken::new();
    let mut crew = Crew {
        owner: Some((cx.workspace_id, home)),
        parked: Default::default(),
        jobs: vec![
            child(0, done("completed opinion")),
            child(1, State::Failed("receipt".into())),
            child(2, State::Preparing(prep_rx)),
            child(
                3,
                State::Running(Running {
                    cancelled: cancel.clone(),
                    gate: cx.gate.clone(),
                    task: TaskId::new(),
                    reply: run_rx,
                }),
            ),
        ],
    };
    let ctx = egui::Context::default();
    cx.change_project(other);
    crew.tick(&ctx, &cx, &Route::Default);
    assert!(cancel.is_cancelled(), "running child must be cancelled on scope change");
    assert!(prep_tx.is_closed(), "preparing child must be dropped on scope change");
    assert!(
        run_tx.send(Err(DeskError::Cancelled)).is_err(),
        "parked child cannot deliver a result into another scope"
    );
    // Nothing of the owning scope is visible or countable here, and the
    // parked receipts keep their states for the return.
    assert_eq!(crew.len(), 0);
    let parked = &crew.parked[&(cx.workspace_id, home)];
    assert_eq!(parked.len(), 4);
    assert!(matches!(&parked[0].state, State::Done(text, _) if text == "completed opinion"));
    assert!(matches!(&parked[1].state, State::Failed(message) if message == "receipt"));
    assert!(matches!(parked[2].state, State::Cancelled));
    assert!(matches!(parked[3].state, State::Cancelled));
    assert!(!crew.live() && crew.waiting() == 0);
    cx.change_project(home);
    crew.tick(&ctx, &cx, &Route::Default);
    assert!(matches!(&crew.jobs[0].state, State::Done(text, _) if text == "completed opinion"));
    assert_eq!(crew.len(), 4);
    Ok(())
}

#[test]
fn trimming_parent_turns_discards_their_receipts_and_reindexes_survivors() {
    let (prep_tx, prep_rx) = oneshot::channel();
    let mut crew = Crew::default();
    crew.jobs = vec![
        child(0, done("dropped opinion")),
        child(1, State::Preparing(prep_rx)),
        child(2, done("kept opinion")),
        child(3, State::Failed("kept failure".into())),
    ];
    crew.trim(2, 2);
    assert!(prep_tx.is_closed(), "dropped preparing job must be released");
    assert_eq!(crew.len(), 2);
    assert_eq!(crew.jobs[0].turn, 0);
    assert!(matches!(&crew.jobs[0].state, State::Done(text, _) if text == "kept opinion"));
    assert_eq!(crew.jobs[1].turn, 1);
    assert!(matches!(&crew.jobs[1].state, State::Failed(message) if message == "kept failure"));
    crew.trim(2, 0);
    assert!(crew.jobs.is_empty(), "clearing the parent drops every receipt");
    // A receipt parked under its owner is trimmed too: it must not
    // resurrect attached to whichever turn later occupies its index.
    let owner = (WorkspaceId::new(), ProjectId::new());
    let mut parked_crew = Crew {
        owner: Some(owner),
        parked: Default::default(),
        jobs: vec![child(0, done("parked dropped")), child(1, done("parked kept"))],
    };
    parked_crew.suspend();
    assert_eq!(parked_crew.len(), 0);
    parked_crew.trim(1, 1);
    let parked = &parked_crew.parked[&owner];
    assert_eq!(parked.len(), 1);
    assert_eq!(parked[0].turn, 0);
    assert!(matches!(&parked[0].state, State::Done(text, _) if text == "parked kept"));
}
