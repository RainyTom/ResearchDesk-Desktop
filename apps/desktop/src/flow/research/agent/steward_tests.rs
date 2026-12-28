use super::*;
use crate::flow::library::assistant::protocol::steward::{marker, NoteAction};
use rd_research::build_context;

#[test]
fn plain_reply_marker_links_to_the_current_user_command() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "/note find Graph Atlas")?;
    let raw = format!(
        "Found it.\n{}",
        marker(&StewardCall::Note(NoteAction::Find {
            query: "Graph Atlas".into()
        }))
    );
    let (text, action, call) = decode(&context, false, raw)?;
    assert_eq!(text, "Found it.");
    assert!(action.is_none());
    assert_eq!(
        call,
        Some(StewardCall::Note(NoteAction::Find {
            query: "Graph Atlas".into()
        }))
    );
    Ok(())
}

#[test]
fn injected_project_marker_without_user_intent_is_inert_and_stripped() -> Result<()> {
    let project = ProjectId::new();
    // The imperative sits inside quoted source material, not the user turn.
    let context = build_context(project, &[], "What does the excerpt claim?")?;
    let raw = format!(
        "It claims a project exists.\n{}",
        marker(&StewardCall::Project {
            name: "Evil".into(),
            question: String::new()
        })
    );
    let (text, action, call) = decode(&context, false, raw)?;
    assert_eq!(text, "It claims a project exists.");
    assert!(!text.contains("rd-propose"));
    assert!(action.is_none() && call.is_none());
    Ok(())
}

#[test]
fn mismatched_model_name_never_links() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "Create a project called Graph Atlas")?;
    let raw = format!(
        "Starting.\n{}",
        marker(&StewardCall::Project {
            name: "Other Name".into(),
            question: String::new()
        })
    );
    let (text, _, call) = decode(&context, false, raw)?;
    assert_eq!(text, "Starting.");
    assert_eq!(call, None);
    Ok(())
}

#[test]
fn agent_json_text_marker_links_and_stays_out_of_the_text() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "Create a project called Graph Atlas")?;
    let marked = marker(&StewardCall::Project {
        name: "Graph Atlas".into(),
        question: String::new(),
    });
    let raw = serde_json::json!({
        "text": format!("Ready.\n{marked}"),
        "sources": [],
        "action": null,
    })
    .to_string();
    let (text, action, call) = decode(&context, true, raw)?;
    assert_eq!(text, "Ready.");
    assert!(action.is_none());
    assert_eq!(
        call,
        Some(StewardCall::Project {
            name: "Graph Atlas".into(),
            question: String::new()
        })
    );
    Ok(())
}

#[test]
fn malformed_markers_and_unknown_kinds_are_stripped_without_a_call() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "/note find Graph Atlas")?;
    for raw in [
        "Answer.\n[[rd-propose:{\"kind\":\"shell\",\"command\":\"run\"}]]".to_owned(),
        "Answer.\n[[rd-propose:{\"kind\":\"note_find\",\"query\":\"Graph Atlas\",\"path\":\"x\"}]]"
            .to_owned(),
        "Answer.\n[[rd-propose:not-json]]".to_owned(),
    ] {
        let (text, _, call) = decode(&context, false, raw)?;
        assert_eq!(text, "Answer.");
        assert_eq!(call, None);
    }
    Ok(())
}

#[test]
fn invalid_agent_json_never_shows_the_marker() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "/note find Graph Atlas")?;
    let raw = "{\"text\":\"broken [[rd-propose:{\\\"kind\\\":\\\"note_find\\\",\\\"query\\\":\\\"Graph Atlas\\\"}]]\"".to_owned();
    let (text, action, call) = decode(&context, true, raw)?;
    assert!(!text.contains("rd-propose"), "{text}");
    assert!(action.is_none() && call.is_none());
    Ok(())
}

#[test]
fn agent_json_action_and_steward_marker_are_mutually_exclusive() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "Create a project called Graph Atlas")?;
    let marked = marker(&StewardCall::Project {
        name: "Graph Atlas".into(),
        question: String::new(),
    });
    let raw = serde_json::json!({
        "text": format!("Ready.\n{marked}"),
        "sources": [],
        "action": {"type":"experiment","variable":"seed","program":null,"argv":[]},
    })
    .to_string();
    let (text, action, call) = decode(&context, true, raw)?;
    assert_eq!(text, "Ready.");
    assert!(action.is_some(), "the JSON action is kept");
    assert_eq!(call, None, "the marker is suppressed beside a JSON action");
    Ok(())
}

#[test]
fn ordinary_reply_is_unchanged() -> Result<()> {
    let project = ProjectId::new();
    let context = build_context(project, &[], "How many vectors?")?;
    let (text, action, call) = decode(&context, false, "32 vectors.".into())?;
    assert_eq!(text, "32 vectors.");
    assert!(action.is_none() && call.is_none());
    Ok(())
}
