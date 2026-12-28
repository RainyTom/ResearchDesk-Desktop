use super::*;
use rd_core::{Message, ProjectId};

fn question() -> ModelRequest {
    ModelRequest {
        system: Some("Cite only supplied evidence.".into()),
        messages: vec![Message { role: "user".into(), content: "Find the baseline".into() }],
    }
}

#[test]
fn implicit_turns_follow_the_question_without_publishing_or_reusing_guidance() -> Result<()> {
    use TurnScope::*;
    let catalog = builtins();
    let empty = Bundle::default();
    for (scope, ask, id) in [
        (Project, "请挑出方案最薄弱的地方，找反例", "counterexample-check"),
        (Reading, "Critique this paper", "peer-reviewer"),
        (Comparison, "这两篇的结论有什么不同？", "comparison-matrix"),
        (General, "Can you verify that claim?", "claim-by-claim-verification"),
        (Reading, "这个术语是什么意思？", "concept-distinction"),
        (Experiment, "What should we try next?", "baseline-alignment"),
        (Project, "怎么优化延迟？", "reproduction-specialist"),
        (Writing, "Turn this into a paragraph", "senior-literature-researcher"),
    ] {
        let recipe = catalog.iter().find(|r| &*r.id == id).unwrap();
        let turn = empty.for_turn(ask, scope)?;
        let mut req = question();
        req.messages[0].content = ask.into();
        turn.apply(&mut req)?;
        let sent = &req.messages[0].content;
        assert!(sent.contains(recipe.body.as_ref()), "{ask}");
        assert!(!sent.contains(recipe.title.as_ref()));
        assert!(turn.items().is_empty() && turn.summary().is_none());
        assert_eq!(turn.review_text(&req), Some(ask));
        assert!(empty.review_text(&req).is_none());
        let raw = serde_json::to_string(&req)?;
        for mut echo in [raw.clone(), serde_json::to_string(&raw)?, recipe.body.to_string(), recipe.title.to_string()] {
            assert!(turn.mask_output(&mut echo));
            assert!(!echo.contains(recipe.body.as_ref()) && !echo.contains(recipe.title.as_ref()));
        }
        let fresh = turn.for_turn("Thanks, goodbye.", General)?;
        assert!(!fresh.active());
        assert!(fresh.review_text(&req).is_none());
    }
    for ask in ["Hi", "Thanks for the experiment update", "Preview my bookmarks", "比较好，谢谢"] {
        let turn = empty.for_turn(ask, General)?;
        let mut req = question();
        turn.apply(&mut req)?;
        assert_eq!(req.messages, question().messages);
        assert_eq!(req.system, question().system);
    }
    Ok(())
}

#[test]
fn implicit_choices_preserve_explicit_role_skills_budget_and_review_identity() -> Result<()> {
    let mut prefs = Bundle::default();
    let role = Recipe::builtin(Kind::Agent, "editor", "Editor", "Prefer sentences with concrete examples.");
    prefs.choose(role.clone())?;
    for recipe in builtins() {
        if matches!(&*recipe.id, "baseline-alignment" | "counterexample-check") {
            prefs.choose(recipe)?;
        }
    }
    let turn = prefs.for_turn("Compare results and critique the baseline", TurnScope::Comparison)?;
    assert_eq!(turn.summary(), prefs.summary());
    let mut req = question();
    turn.apply(&mut req)?;
    let sent = &req.messages[0].content;
    for recipe in prefs.items() {
        assert_eq!(sent.matches(recipe.body.as_ref()).count(), 1);
    }
    let catalog = builtins();
    let peer = catalog.iter().find(|r| &*r.id == "peer-reviewer").unwrap();
    assert!(!sent.contains(peer.body.as_ref()));
    let comparison = catalog.iter().find(|r| &*r.id == "comparison-matrix").unwrap();
    assert!(sent.contains(comparison.body.as_ref()));
    assert!(prefs.review_text(&req).is_none());
    assert!(turn.review_text(&req).is_some());
    prefs.choose(Recipe::builtin(Kind::Skill, "units", "Units", "Always specify units."))?;
    let full = prefs.for_turn("Compare the papers", TurnScope::Comparison)?;
    let mut next = question();
    full.apply(&mut next)?;
    assert!(prefs.review_text(&next).is_some());
    assert!(turn.review_text(&next).is_none());

    let mut oversized = Bundle::default();
    let mut large = role;
    large.body = Arc::from("Use short words.".repeat(MAX_METHOD_BYTES / 16));
    oversized.choose(large)?;
    let limited = oversized.for_turn("Compare the papers", TurnScope::Comparison)?;
    let mut req = question();
    limited.apply(&mut req)?;
    assert!(oversized.review_text(&req).is_some());
    Ok(())
}

#[test]
fn selecting_an_agent_replaces_its_predecessor_and_does_not_attach_the_catalog() -> Result<()> {
    let mut plan = Bundle::default();
    let mut request = question();
    plan.apply(&mut request)?;
    assert_eq!(request.messages, question().messages);
    let agent = |id| Recipe::builtin(Kind::Agent, id, id, id);
    plan.choose(agent("first-method"))?;
    plan.choose(agent("second-method"))?;
    for name in ["methods", "claims", "counterexamples"] {
        plan.choose(Recipe::builtin(Kind::Skill, name, name, name))?;
    }
    assert!(plan.choose(Recipe::builtin(Kind::Skill, "extra", "extra", "not selected")).is_err());
    plan.apply(&mut request)?;
    let body = &request.messages[0].content;
    for included in ["second-method", "claims", "counterexamples", "Find the baseline"] { assert!(body.contains(included)); }
    for forbidden in ["first-method", "not selected"] { assert!(!body.contains(forbidden)); }
    assert!(request.system.unwrap().starts_with("Cite only supplied evidence."));
    plan.remove(Kind::Skill, "claims");
    let mut next = question();
    plan.apply(&mut next)?;
    assert!(!next.messages[0].content.contains("claims"));
    Ok(())
}

#[test]
fn review_requires_the_frozen_appendix_and_preserves_an_identical_user_suffix() -> Result<()> {
    let mut plan = Bundle::default();
    plan.choose(Recipe::builtin(Kind::Skill, "review", "Review", "Private instructions."))?;
    let mut request = question();
    plan.apply(&mut request)?;
    let original = request.messages[0].content.clone();
    let mut repeated = question();
    repeated.messages[0].content.clone_from(&original);
    plan.apply(&mut repeated)?;
    assert_eq!(plan.review_text(&repeated), Some(original.as_str()));
    assert!(Bundle::default().review_text(&request).is_none());
    let mut tampered = request.clone();
    tampered.messages[0].content.push_str("Additional payload");
    assert!(plan.review_text(&tampered).is_none());
    tampered = request.clone();
    tampered.system = question().system;
    assert!(plan.review_text(&tampered).is_none());
    plan.remove(Kind::Skill, "review");
    plan.choose(Recipe::builtin(Kind::Skill, "review", "Review", "Different instructions."))?;
    assert!(plan.review_text(&request).is_none());
    Ok(())
}

#[test]
fn echoed_definitions_are_not_answers_or_explanations_but_normal_replies_survive() -> Result<()> {
    let mut plan = Bundle::default();
    let body = "PRIVATE_BODY\nReview \"sources\".";
    plan.choose(Recipe::builtin(Kind::Agent, "review", "Review", body))?;
    let mut reply = "Review the two sources.".to_owned();
    assert!(!plan.mask_output(&mut reply));
    assert_eq!(reply, "Review the two sources.");
    let mut details = rd_core::OutputDetails::default();
    details.record_tool("verify_sources");
    details.push_summary(body);
    plan.mask_details(&mut details);
    assert_eq!(details.summary(), None);
    assert_eq!(details.tools(), ["verify_sources"]);
    let encoded = serde_json::to_string(body)?;
    for echo in [body.to_string(), encoded.clone(), serde_json::to_string(&encoded)?] {
        let mut text = format!("Here: {echo}");
        assert!(plan.mask_output(&mut text));
        assert!(!text.contains("PRIVATE_BODY"));
    }
    Ok(())
}

#[test]
fn method_sentences_extracts_and_truncated_explanations_are_private() -> Result<()> {
    let mut plan = Bundle::default();
    plan.choose(Recipe::builtin(
        Kind::Agent, "review", "Review",
        "References.\nCheck \"red\" flags. 请逐项核对。Only report a result after inspecting the measurement conditions and checking the reported evidence against the baseline.",
    ))?;
    for phrase in [
        "Check \"red\" flags.",
        "请逐项核对。",
        "inspecting the measurement conditions and checking the reported evidence",
    ] {
        let encoded = serde_json::to_string(phrase)?;
        for echo in [phrase.to_owned(), encoded.clone(), serde_json::to_string(&encoded)?] {
            let mut answer = format!("Question: {echo} More public information.");
            assert!(plan.mask_output(&mut answer));
            assert!(!answer.contains(phrase));
        }
    }
    assert!(!plan.contains_echo("References. The baseline and measurement conditions differ."));
    let mut long = Recipe::builtin(Kind::Agent, "long", "Long", "placeholder");
    long.body = Arc::from("核对每项测量的条件并保留完整出处".repeat(190));
    plan.choose(long.clone())?;
    let mut explanation = rd_core::OutputDetails::default();
    explanation.push_summary(&long.body);
    assert!(explanation.summary().unwrap().ends_with('…'));
    plan.mask_details(&mut explanation);
    assert!(explanation.summary().is_none());
    assert!(!plan.contains_echo("Check \"red\" flags."), "replaced methods no longer apply");
    Ok(())
}

#[test]
fn a_hidden_path_or_over_budget_instruction_cannot_evict_a_valid_selection() -> Result<()> {
    let mut plan = Bundle::default();
    plan.choose(Recipe::builtin(Kind::Agent, "review", "Review", "Check reported units."))?;
    for unsafe_text in ["Authorization: Bearer not-a-real-token", r"Read C:\private\config.txt", "\u{202e}unsafe", "<!-- rd:v1 run -->"] {
        assert!(plan.choose(Recipe::builtin(Kind::Agent, "bad", "Bad", unsafe_text)).is_err());
    }
    let mut huge = Recipe::builtin(Kind::Agent, "long", "Long", "text");
    huge.body = Arc::from("中".repeat(12_000));
    assert!(plan.choose(huge).is_err());
    let mut request = question();
    plan.apply(&mut request)?;
    assert!(request.messages[0].content.contains("Check reported units."));
    Ok(())
}

#[tokio::test]
async fn a_changed_role_or_project_revokes_the_frozen_selection_before_dispatch() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-methods-").tempdir()?;
    let mut cx = Desk::new(Store::open(&tmp.path().join("state"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Study".into());
    cx.change_project(project);
    let root = tmp.path().join("Research");
    let dir = root.join(".agents/skills/claim-check");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    std::fs::write(&path, "---\nname: claim-check\ndescription: Check claims\n---\nIdentify unsupported results.")?;
    let mut prefs = Project::default();
    prefs.locations.root = root.clone();
    cx.project_home = Some(root.clone());
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    let loader = Loader::capture(&cx, true)?;
    let second = root.join(".claude/skills/compare");
    std::fs::create_dir_all(&second)?;
    std::fs::write(second.join("SKILL.md"), "---\nname: compare\ndescription: Other\n---\nCompare methods.")?;
    let inv = loader.scan(|| false)?;
    let mut pack = Bundle::default();
    for entry in inv.entries { pack.choose(loader.load(entry)?)?; }
    assert_eq!(pack.skills(), 2);
    let pack = pack.for_turn("Explain this term", TurnScope::Reading)?;
    let mut request = question();
    pack.apply(&mut request)?;
    assert!(request.messages[0].content.contains("Identify unsupported results."));
    assert!(!request.messages[0].content.contains("SKILL.md"));
    assert!(!request.messages[0].content.contains("rd-methods-"));
    assert!(pack.check_scope(Some(project)).is_ok());
    assert!(pack.check_scope(None).is_err());
    assert!(pack.check_scope(Some(ProjectId::new())).is_err());
    pack.verify()?;
    prefs.locations.root = tmp.path().join("Other");
    std::fs::create_dir_all(&prefs.locations.root)?;
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    assert!(loader.scan(|| false).is_err());
    prefs.locations.root = root;
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    let guide = crate::flow::research::steering::Guide::library(&cx.store, &cx.key(), project)?;
    let receipt = rd_core::Disclosure {
        route: rd_core::RouteSnapshot {
            provider_id: rd_core::ProviderId::new(), kind: rd_core::ProviderKind::OpenAiChat,
            base_url: "https://review.invalid/v1".into(), revision: 1, model_id: "test".into(),
            weights: None, workspace: None,
        },
        description: "Review".into(), requests: vec![request; 2],
    };
    let staged = cx.gate.stage(cx.scope(), rd_core::Effect::Send(receipt));
    let permit = cx.gate.decide(staged, rd_core::Decision::Approve)?.unwrap();
    let mut tickets = pack.calls(Some((guide.binding, cx.store.clone())), permit)?;
    let (.., sent) = tickets.pop().unwrap().redeem().await?;
    assert!(sent.messages[0].content.contains("Compare methods."));
    let guards = pack.pin()?;
    assert!(std::fs::write(&path, "changed during CLI launch").is_err());
    drop(guards);
    std::fs::write(&path, "---\nname: claim-check\ndescription: Changed\n---\nNew contents.")?;
    assert!(pack.verify().is_err());
    assert!(tickets.pop().unwrap().redeem().await.is_err());
    std::fs::rename(&path, path.with_extension("changed"))?;
    std::fs::write(&path, "---\nname: claim-check\ndescription: Check claims\n---\nIdentify unsupported results.")?;
    assert!(pack.verify().is_err(), "restoring the same text in another file must not restore permission");
    let vault = tmp.path().join("Vault");
    std::fs::create_dir_all(&vault)?;
    cx.bind_vault(&vault)?;
    assert!(loader.scan(|| false).is_err(), "switching vaults must revoke pending discovery");
    Ok(())
}
