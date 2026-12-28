use super::{apply, load, previous};
use crate::{
    desk::{Desk, PaperInfo},
    flow::{
        models::{self, ModelRoute, Operation, Outcome, Service},
        research::{
            Choices, Destination, Event, Sources,
            agent::{Preview, Route},
            disclose,
            environment::tests::fixture,
            steering::{Guide, Phase},
        },
        trail::{
            Basis, Edge, Kind, Paper,
            direction::{Direction, Mark},
        },
    },
};
use rd_core::*;
use rd_research::{Context, Goal, Material, build_context, model_request};
use rd_store::Table;
use serde_json::{Value, json};

/// Use the catalog writer's actual record shapes, explicit links and immutable objects.
pub(in crate::flow::research) fn example(
    cx: &mut Desk,
    dir: &tempfile::TempDir,
) -> Result<(Direction, Vec<Evidence>)> {
    let library = format!("{}/library", cx.workspace_id);
    let mut papers = Vec::new();
    let mut evidence = Vec::new();
    let mut book = rd_library::Catalog::default();
    for (title, year, text) in [
        (
            "Birch",
            "2018",
            "A local reordering was tested on the later sample.",
        ),
        (
            "Alder",
            "2014",
            "The initial comparison fixed the traversal order.",
        ),
        ("Cedar", "", "A separate cohort measured the same endpoint."),
    ] {
        let path = dir.path().join(format!("{title}.pdf"));
        std::fs::write(&path, text)?;
        let sha = cx.store.put_object(&path)?;
        let row = rd_library::Paper {
            id: PaperId::new(),
            key: format!("{title}Key"),
            meta: rd_library::Candidate {
                title: title.into(),
                year: year.into(),
                sha: Some(sha),
                ..Default::default()
            },
            projects: vec![cx.project_id],
            ..Default::default()
        };
        cx.store
            .put(Table::Paper, &library, &row.id.to_string(), &row)?;
        cx.store.put(
            Table::ProjectPaper,
            &library,
            &format!("{}:{}", cx.project_id, row.id),
            &(cx.project_id, row.id),
        )?;
        cx.papers.push(PaperInfo {
            id: row.id,
            title: title.into(),
            key: row.key.clone(),
            sha: Some(sha),
            projects: row.projects.clone(),
            pdf: Some(path),
            report: None,
            bibtex: String::new(),
        });
        papers.push(Paper {
            id: row.id,
            sha: Some(sha),
            title: title.into(),
            year: year.into(),
        });
        evidence.push(Evidence {
            id: EvidenceId::new(),
            source: Source::Pdf {
                sha,
                page: 2,
                boxes: vec![Rect10000([10, 100, 750, 300])],
            },
            excerpt: text.into(),
            verified: false,
        });
        book.papers.push(row);
    }
    cx.note_catalog = Some(std::sync::Arc::new(book));
    let anchor = |i: usize| (evidence[i].source.clone(), evidence[i].excerpt.clone());
    let mut draft = Direction::new(
        &papers,
        &[
            Edge {
                from: papers[1].id,
                to: papers[0].id,
                kind: Kind::Adaptation,
                reason: "The later method changes traversal order".into(),
                basis: Basis::Reading {
                    first: anchor(1),
                    second: anchor(0),
                },
            },
            Edge {
                from: papers[0].id,
                to: papers[2].id,
                kind: Kind::Related,
                reason: "Old response [E89] omitted".into(),
                basis: Basis::Record,
            },
        ],
    );
    draft.set_node(1, Mark::Pinned);
    draft.comments[0] = "Control for the different cohorts".into();
    draft.focus = "Separate selection bias from the ordering effect".into();
    Ok((draft, evidence))
}

fn scoped(cx: &Desk, evidence: &[Evidence]) -> Result<Context> {
    let material: Vec<_> = evidence
        .iter()
        .map(|e| Material::selection(cx.project_id, e.clone()))
        .collect();
    let mut context = build_context(cx.project_id, &material, "What should we check next?")?;
    context.papers = cx
        .papers
        .iter()
        .take(2)
        .map(|p| (p.key.clone(), p.title.clone()))
        .collect();
    Ok(context)
}

fn data(cx: &Desk, context: &Context) -> Result<Value> {
    let guide = Guide::project(&Sources::from_desk(cx))?;
    let mut req = model_request(context, Goal::Ask, false)?;
    guide.research(&mut req, context, Phase::Research(Goal::Ask))?;
    Ok(serde_json::from_str(&req.messages.last().unwrap().content)?)
}

async fn review_route(cx: &mut Desk) -> Result<ModelRoute> {
    let Outcome::Ready(engine) = models::run(
        None,
        Operation::Load(cx.store.clone()),
        Default::default(),
        |_| {},
    )
    .await?
    else {
        panic!("registry")
    };
    let mut service = Service::CustomMessages.draft()?;
    service.base_url = "https://review.invalid/v1".into();
    service.models = vec!["reader".into()];
    let selected = ModelRoute {
        provider_id: service.id,
        model_id: "reader".into(),
    };
    models::run(
        Some(engine.clone()),
        Operation::Save(service),
        Default::default(),
        |_| {},
    )
    .await?;
    cx.engine = Some(engine);
    Ok(selected)
}

#[tokio::test]
async fn direction_plain_followup_keeps_reviewed_interpretations_without_borrowing_their_sources()
-> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, evidence) = example(&mut cx, &dir)?;
    draft.edges[1].reason = "Cohort selection could explain a similar result".into();
    let mut copied = draft.edges[0].clone();
    copied.reason = "The reason was that initial comparison fixed the traversal order but this is a new statement".into();
    let mut excluded = draft.edges[0].clone();
    excluded.reason = "Explicitly excluded interpretation".into();
    let mut hidden = draft.edges[1].clone();
    hidden.reason = "This was stated in [E89]".into();
    draft.merge(&[], &[copied.clone(), excluded.clone(), hidden.clone()])?;
    draft.set_edge(3, Mark::Excluded);
    apply(&cx, &mut draft)?;
    let selected = review_route(&mut cx).await?;
    let route = Route::Api(Some(selected.clone()));
    let choices = Choices {
        query: "What next?".into(),
        ..Default::default()
    };
    let io = Sources::from_desk(&cx);
    let chat = Preview::prepare(
        io.clone(),
        cx.engine.clone(),
        route.target_for_draft(&cx, &choices)?,
        choices,
        vec![],
        false,
        false,
        Default::default(),
    )?;
    let Effect::Send(send) = chat.review.effect() else {
        panic!("chat review")
    };
    let req = &send.requests[0];
    let shown: Value = serde_json::from_str(chat.methods().review_text(req).unwrap())?;
    let sent = serde_json::Deserializer::from_str(&req.messages.last().unwrap().content)
        .into_iter::<Value>()
        .next()
        .unwrap()?;
    assert_eq!(sent, shown);
    let brief = &sent["research_direction"];
    assert_eq!(
        brief["relations"][0]["prior_interpretation"],
        draft.edges[0].reason
    );
    assert_eq!(brief["relations"][0]["basis"], "missing_paired_excerpts");
    assert_eq!(
        brief["relations"][0]["researcher_comment"],
        draft.comments[0]
    );
    assert_eq!(
        brief["relations"][1]["prior_interpretation"],
        draft.edges[1].reason
    );
    assert_eq!(brief["relations"][1]["basis"], "record_only");
    for link in brief["relations"].as_array().unwrap() {
        assert_eq!(link["sources"], json!([]));
    }
    for node in brief["timeline"].as_array().unwrap() {
        assert!(node.get("record").is_none());
    }
    let wire = brief.to_string();
    for secret in [
        &evidence[0].excerpt,
        &evidence[1].excerpt,
        &copied.reason,
        &excluded.reason,
        &hidden.reason,
    ] {
        assert!(!wire.contains(secret));
    }
    let dest = Destination::resolve(&cx, Goal::Hypothesis, Some(selected))?;
    let Event::Disclosure(task) = disclose(io, chat.context(), &dest, false)? else {
        panic!("task review")
    };
    let Effect::Send(send) = task.effect() else {
        panic!("task call")
    };
    let body: Value = serde_json::from_str(&send.requests[0].messages[0].content)?;
    assert_eq!(&body["research_direction"], brief);
    assert_eq!(body["materials"], json!([]));
    Ok(())
}

#[tokio::test]
async fn direction_reviewed_agent_and_task_keep_order_and_bind_only_current_excerpts() -> Result<()>
{
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, evidence) = example(&mut cx, &dir)?;
    apply(&cx, &mut draft)?;
    let selected = review_route(&mut cx).await?;
    let route = Route::Api(Some(selected.clone()));
    let choices = Choices {
        query: "What should we check next?".into(),
        evidence: evidence[..2].to_vec(),
        papers: cx.papers.iter().take(2).map(|p| p.id).collect(),
        ..Default::default()
    };
    let io = Sources::from_desk(&cx);
    let preview = Preview::prepare(
        io.clone(),
        cx.engine.clone(),
        route.target_for_draft(&cx, &choices)?,
        choices,
        vec![],
        true,
        false,
        Default::default(),
    )?;
    let permit = cx
        .gate
        .decide(
            preview
                .review
                .stage(&cx.gate, preview.scope(&cx, TaskId::new(), &route)?)?,
            Decision::Approve,
        )?
        .unwrap();
    let Effect::Send(send) = permit.effect() else {
        panic!("approved agent call")
    };
    let agent = &send.requests[0];
    // Parse the structured object in the actual Gate payload, before any separately
    // labeled method appendix. The disclosure must expose that same object.
    let body = serde_json::Deserializer::from_str(&agent.messages.last().unwrap().content)
        .into_iter::<Value>()
        .next()
        .unwrap()?;
    let shown: Value = serde_json::from_str(preview.methods().review_text(agent).unwrap())?;
    assert_eq!(body, shown);
    assert_eq!(
        body["papers"],
        json!([["BirchKey", "Birch"], ["AlderKey", "Alder"]])
    );
    assert_eq!(body["materials"][0]["text"], evidence[0].excerpt);
    assert_eq!(body["materials"][1]["text"], evidence[1].excerpt);
    let brief = &body["research_direction"];
    let timeline = brief["timeline"].as_array().unwrap();
    let years: Vec<_> = timeline.iter().map(|p| p["year"].as_u64()).collect();
    assert_eq!(years, [Some(2014), Some(2018), None]);
    assert_eq!(timeline[0]["record"], "P2");
    assert_eq!(timeline[0]["priority"], "pinned");
    assert_eq!(brief["relations"][0]["sources"], json!(["S2", "S1"]));
    assert_eq!(
        brief["relations"][0]["researcher_comment"],
        draft.comments[0]
    );
    assert_eq!(brief["relations"][1]["sources"], json!([]));
    let outbound = brief.to_string();
    for private in [
        &draft.papers[0].id.to_string(),
        &evidence[0].excerpt,
        &evidence[1].excerpt,
        &draft.papers[0].sha.unwrap().to_string(),
        "E89",
    ] {
        assert!(!outbound.contains(private));
    }
    assert!(!agent.system.as_ref().unwrap().contains(&draft.focus));
    assert!(agent.system.as_ref().unwrap().contains("standalone"));
    // A reply to this ordinary follow-up can actually become a new annotated proposal.
    let snapshot = preview.trail_snapshot(&cx).unwrap();
    let proposals = snapshot.edges(
        "Comparison: The two designs change the unit of evaluation [S2] [S1]",
        &preview.context().query,
    );
    assert!(matches!(
        proposals.as_slice(),
        [Edge {
            kind: Kind::Comparison,
            basis: Basis::Reading { .. },
            ..
        }]
    ));
    assert_eq!(load(&cx)?, draft);
    let dest = Destination::resolve(&cx, Goal::Hypothesis, Some(selected))?;
    let Event::Disclosure(task) = disclose(io, preview.context(), &dest, false)? else {
        panic!("task review")
    };
    let Effect::Send(send) = task.effect() else {
        panic!("task call")
    };
    let task_body: Value = serde_json::from_str(&send.requests[0].messages[0].content)?;
    assert_eq!(&task_body["research_direction"], brief);
    let mut changed = preview.context().clone();
    changed.items[1].evidence.excerpt = "A different selection on the same page.".into();
    let fresh = data(&cx, &changed)?;
    assert_eq!(
        fresh["research_direction"]["relations"][0]["sources"],
        json!([])
    );
    assert!(!fresh.to_string().contains(&evidence[1].excerpt));
    let mismatched = crate::flow::research::agent::Exchange {
        context: changed,
        label: "Review".into(),
        answer: "Comparison: The two designs change the unit of evaluation [S2] [S1]".into(),
        details: Default::default(),
        action: None,
        private: None,
    };
    assert!(crate::flow::research::agent::trail_for_turn(&mismatched, Some(snapshot)).is_none());
    Ok(())
}

#[tokio::test]
async fn direction_conflicting_drafts_are_isolated_and_stale_catalog_can_be_cleared() -> Result<()>
{
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, _) = example(&mut cx, &dir)?;
    let mut losing_edit = draft.clone();
    apply(&cx, &mut draft)?;
    losing_edit.focus = "Other edit".into();
    assert!(apply(&cx, &mut losing_edit).is_err());
    assert_eq!(losing_edit.revision, 0);
    assert_eq!(load(&cx)?, draft);
    let home = cx.project_id;
    let elsewhere = cx.add_project("Other project".into());
    cx.change_project(elsewhere);
    assert!(load(&cx)?.is_empty());
    assert!(
        data(&cx, &scoped(&cx, &[])?)?
            .get("research_direction")
            .is_none()
    );
    assert!(apply(&cx, &mut losing_edit).is_err());
    cx.change_project(home);
    let reopened = Desk::new(cx.store.clone(), cx.runtime.clone())?;
    assert_eq!(load(&reopened)?, draft);
    // The cached desk still claims the old identity: the store must win.
    let library = format!("{}/library", cx.workspace_id);
    cx.store.remove(
        Table::ProjectPaper,
        &library,
        &format!("{home}:{}", draft.papers[0].id),
    )?;
    assert!(apply(&cx, &mut draft).is_err());
    assert!(Guide::project(&Sources::from_desk(&cx)).is_err());
    let stale = load(&cx)?;
    assert!(!stale.papers.is_empty() && stale.edges.is_empty() && stale.comments.is_empty());
    let mut clear = Direction {
        revision: stale.revision,
        ..Default::default()
    };
    apply(&cx, &mut clear)?;
    assert!(clear.revision > draft.revision);
    assert_eq!(load(&cx)?, clear);
    assert!(
        data(&cx, &scoped(&cx, &[])?)?
            .get("research_direction")
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn direction_exclusions_block_conflicting_material_not_other_branches_and_can_be_lifted()
-> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, evidence) = example(&mut cx, &dir)?;
    draft.set_edge(0, Mark::Excluded);
    apply(&cx, &mut draft)?;
    let c = scoped(&cx, &evidence)?;
    let b = data(&cx, &c)?;
    let brief = &b["research_direction"];
    assert_eq!(brief["relations"].as_array().unwrap().len(), 1);
    assert_eq!(brief["excluded_relations"].as_array().unwrap().len(), 1);
    assert!(!brief.to_string().contains(&draft.edges[0].reason));
    assert_eq!(b["materials"].as_array().unwrap().len(), 3);
    draft.set_node(0, Mark::Excluded);
    apply(&cx, &mut draft)?;
    assert!(data(&cx, &c).is_err());
    let mut excerpts_only = c.clone();
    excerpts_only.papers.clear();
    assert!(data(&cx, &excerpts_only).is_err());
    let old_sha = Revision::of(b"previous edition of Birch");
    let hidden_id = draft.papers[0].id;
    let library = format!("{}/library", cx.workspace_id);
    cx.store.put(
        Table::PaperVersion,
        &library,
        &format!("{hidden_id}:{old_sha}"),
        &(
            hidden_id,
            rd_library::Version {
                sha: old_sha,
                arxiv: String::new(),
                legacy: None,
                original_name: None,
            },
        ),
    )?;
    let mut historical = excerpts_only.clone();
    historical.items.truncate(1);
    if let Source::Pdf { sha, .. } = &mut historical.items[0].evidence.source {
        *sha = old_sha;
    }
    assert!(
        data(&cx, &historical).is_err(),
        "exclusion is for the work, not just the selected edition"
    );
    let mut records_only = c.clone();
    records_only.items.clear();
    assert!(data(&cx, &records_only).is_err());
    excerpts_only.items.remove(0);
    let b = data(&cx, &excerpts_only)?;
    assert_eq!(b["research_direction"]["excluded_papers"], json!(["Birch"]));
    assert_eq!(b["research_direction"]["relations"], json!([]));
    draft.set_node(0, Mark::Pinned);
    draft.set_edge(0, Mark::Normal);
    apply(&cx, &mut draft)?;
    assert_eq!(
        data(&cx, &c)?["research_direction"]["relations"][0]["sources"],
        json!(["S2", "S1"])
    );
    Ok(())
}

#[tokio::test]
async fn direction_report_membership_and_secondary_excerpts_follow_the_live_catalog() -> Result<()>
{
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, evidence) = example(&mut cx, &dir)?;
    let library = format!("{}/library", cx.workspace_id);
    let owner = draft.papers[1].id;
    let file = FileRef {
        root: cx.vault_id,
        path: RelPath::new("论文精读/树/Alder.md")?,
    };
    let text = "The reading report questions the choice of cohort.";
    let marker = encode_marker(&PortableAnchor::Pdf {
        key: "AlderKey".into(),
        sha: draft.papers[1].sha.unwrap(),
        page: 2,
        boxes: vec![Rect10000([100, 100, 900, 450])],
    });
    let raw = format!("{text}\n{marker}");
    let mut note = rd_library::Note {
        id: DocumentId::new(),
        path: file.path.clone(),
        revision: Revision::of(raw.as_bytes()),
        online: true,
        report: true,
        title: "Methods".into(),
        project: Some(cx.project_name.clone()),
        metadata: Default::default(),
        paired: None,
        links: vec![],
        preview: String::new(),
        diagnostic: None,
    };
    let mut row = cx
        .store
        .get::<rd_library::Paper>(Table::Paper, &library, &owner.to_string())?
        .unwrap();
    row.reports.push(note.id);
    cx.store
        .put(Table::Paper, &library, &owner.to_string(), &row)?;
    cx.store
        .put(Table::Document, &library, &note.id.to_string(), &note)?;
    cx.store.remove(
        Table::ProjectPaper,
        &library,
        &format!("{}:{owner}", cx.project_id),
    )?;
    let book = std::sync::Arc::make_mut(cx.note_catalog.as_mut().unwrap());
    book.papers
        .iter_mut()
        .find(|p| p.id == owner)
        .unwrap()
        .reports
        .push(note.id);
    book.notes.push(note.clone());
    let source = Source::Text {
        file: file.clone(),
        sha: note.revision,
        lines: LineSpan { start: 1, end: 2 },
    };
    let document = Document {
        file,
        revision: Some(note.revision),
        text: raw.clone(),
        crlf: false,
        bom: false,
    };
    let report = Material::selection(
        cx.project_id,
        Evidence {
            id: EvidenceId::new(),
            source: source.clone(),
            excerpt: raw,
            verified: false,
        },
    )
    .in_document(&document)?;
    let mut c = build_context(
        cx.project_id,
        &[
            Material::selection(cx.project_id, evidence[0].clone()),
            report,
        ],
        "Compare cohorts",
    )?;
    c.papers = cx
        .papers
        .iter()
        .take(2)
        .map(|p| (p.key.clone(), p.title.clone()))
        .collect();
    let snap = crate::flow::research::agent::capture_trail(
        &cx,
        &[draft.papers[0].id, owner],
        &Default::default(),
        &c,
    )
    .unwrap();
    let bound = snap.evidence[1].as_ref().unwrap();
    assert_eq!(
        (&bound.0, &bound.1, bound.2.as_str()),
        (&owner, &source, text)
    );
    let turn = crate::flow::research::agent::Exchange {
        context: c.clone(),
        label: "Review".into(),
        answer: "Comparison: The studies use different cohorts [S2] [S1]".into(),
        details: Default::default(),
        action: None,
        private: None,
    };
    let (_, edges) =
        crate::flow::research::agent::trail_for_turn(&turn, Some(snap.clone())).unwrap();
    draft.edges[0] = edges.into_iter().next().unwrap();
    apply(&cx, &mut draft)?;
    let reviewed = data(&cx, &c)?;
    assert_eq!(reviewed["materials"][1]["text"], text);
    assert!(!reviewed.to_string().contains("rd:v1"));
    let relation = &reviewed["research_direction"]["relations"][0];
    assert_eq!(relation["basis"], "paired_with_report");
    assert_eq!(relation["sources"], json!(["S2", "S1"]));
    c.items[1].evidence.excerpt = format!("A different body\n{marker}");
    assert_eq!(
        data(&cx, &c)?["research_direction"]["relations"][0]["sources"],
        json!([])
    );
    let old = Guide::project(&Sources::from_desk(&cx))?.binding;
    note.revision = Revision::of(b"revised report");
    std::sync::Arc::make_mut(cx.note_catalog.as_mut().unwrap()).notes[0].revision = note.revision;
    assert!(!snap.still_authorized(&cx));
    cx.store
        .put(Table::Document, &library, &note.id.to_string(), &note)?;
    assert!(old.check(&cx.store).is_err());
    note.revision = document.revision.unwrap();
    note.project = Some("Elsewhere".into());
    cx.store
        .put(Table::Document, &library, &note.id.to_string(), &note)?;
    assert!(apply(&cx, &mut draft).is_err());
    Ok(())
}

#[tokio::test]
async fn direction_passage_clues_require_the_same_work_page_and_text_without_sending_the_quote()
-> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, evidence) = example(&mut cx, &dir)?;
    draft.edges[0].basis = Basis::Passage {
        page: 2,
        quote: evidence[0].excerpt.clone(),
    };
    apply(&cx, &mut draft)?;
    let mut c = scoped(&cx, &evidence[..1])?;
    let b = data(&cx, &c)?;
    let relation = &b["research_direction"]["relations"][0];
    assert_eq!(relation["basis"], "passage_clue");
    assert_eq!(relation["sources"], json!(["S1"]));
    assert!(!relation.to_string().contains(&evidence[0].excerpt));
    if let Source::Pdf { page, .. } = &mut c.items[0].evidence.source {
        *page += 1;
    }
    assert_eq!(
        data(&cx, &c)?["research_direction"]["relations"][0]["sources"],
        json!([])
    );
    c.items[0].evidence.source = evidence[1].source.clone();
    assert_eq!(
        data(&cx, &c)?["research_direction"]["relations"][0]["sources"],
        json!([])
    );
    for text in [
        r"C:\private\paper.pdf",
        "Recheck [E91]",
        "Try S42 first",
        &draft.papers[0].id.to_string(),
        &evidence[0].excerpt,
    ] {
        draft.comments[0] = text.to_owned();
        assert!(apply(&cx, &mut draft).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn direction_queued_filter_revokes_when_only_a_catalog_tag_changes() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, route) = fixture(&dir)?;
    let (mut graph, _) = example(&mut cx, &dir)?;
    let library = format!("{}/library", cx.workspace_id);
    cx.focus.tag = "in scope".into();
    for frozen in &graph.papers {
        let key = frozen.id.to_string();
        let mut p = cx
            .store
            .get::<rd_library::Paper>(Table::Paper, &library, &key)?
            .unwrap();
        p.tags.push(cx.focus.tag.clone());
        cx.store.put(Table::Paper, &library, &key, &p)?;
    }
    apply(&cx, &mut graph)?;
    let io = Sources::from_desk(&cx);
    let guide = Guide::project(&io)?;
    let c = scoped(&cx, &[])?;
    let mut request = model_request(&c, Goal::Ask, false)?;
    guide.research(&mut request, &c, Phase::Research(Goal::Ask))?;
    let effect = Effect::Send(Disclosure {
        route,
        description: String::new(),
        requests: vec![request],
    });
    let permit = cx
        .gate
        .decide(cx.gate.stage(cx.scope(), effect), Decision::Approve)?
        .unwrap();
    let ticket = guide
        .binding
        .calls(cx.store.clone(), permit)?
        .pop()
        .unwrap();
    let key = graph.papers[0].id.to_string();
    let mut p = cx
        .store
        .get::<rd_library::Paper>(Table::Paper, &library, &key)?
        .unwrap();
    p.tags.clear();
    cx.store.put(Table::Paper, &library, &key, &p)?;
    assert!(Guide::project(&io).is_err());
    assert!(ticket.redeem().await.is_err());
    Ok(())
}

#[tokio::test]
async fn direction_catalog_terms_are_titles_not_previous_source_tokens() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut graph, _) = example(&mut cx, &dir)?;
    let library = format!("{}/library", cx.workspace_id);
    let key = graph.papers[0].id.to_string();
    let mut row = cx
        .store
        .get::<rd_library::Paper>(Table::Paper, &library, &key)?
        .unwrap();
    row.meta.title = "p53 regulates transcription".into();
    cx.papers[0].title.clone_from(&row.meta.title);
    graph.papers[0].title.clone_from(&row.meta.title);
    cx.store.put(Table::Paper, &library, &key, &row)?;
    apply(&cx, &mut graph)?;
    let body = data(&cx, &scoped(&cx, &[])?)?;
    assert_eq!(
        body["research_direction"]["timeline"][1]["title"],
        "p53 regulates transcription"
    );
    graph.comments[0] = "Reinstate the old [S2]".into();
    assert!(apply(&cx, &mut graph).is_err());
    Ok(())
}

#[tokio::test]
async fn direction_previous_is_one_project_scoped_draft_and_never_overwrites_the_current_turn()
-> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut draft, _) = example(&mut cx, &dir)?;
    assert!(previous(&cx)?.is_none());
    apply(&cx, &mut draft)?;
    assert!(previous(&cx)?.unwrap().is_empty());
    let first_focus = draft.focus.clone();
    draft.focus = "Check an alternative mechanism".into();
    apply(&cx, &mut draft)?;
    let mut older = previous(&cx)?.unwrap();
    assert_eq!(older.revision, draft.revision);
    assert_eq!(older.focus, first_focus);
    let current = data(&cx, &scoped(&cx, &[])?)?.to_string();
    assert!(current.contains(&draft.focus) && !current.contains(&first_focus));
    let mut clear = Direction {
        revision: draft.revision,
        ..Default::default()
    };
    apply(&cx, &mut clear)?;
    assert!(apply(&cx, &mut older).is_err());
    let reopened = Desk::new(cx.store.clone(), cx.runtime.clone())?;
    let mut restore = previous(&reopened)?.unwrap();
    assert_eq!(restore.revision, clear.revision);
    assert_eq!(restore.focus, draft.focus);
    assert!(load(&reopened)?.is_empty());
    assert!(
        data(&cx, &scoped(&cx, &[])?)?
            .get("research_direction")
            .is_none()
    );
    apply(&cx, &mut restore)?;
    assert_eq!(load(&cx)?, restore);
    assert!(previous(&cx)?.unwrap().is_empty());
    let next = cx.add_project("Another".into());
    cx.change_project(next);
    assert!(previous(&cx)?.is_none());
    Ok(())
}

#[tokio::test]
async fn direction_previous_never_exposes_excerpts_from_a_revoked_grant() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, _) = fixture(&dir)?;
    let (mut graph, evidence) = example(&mut cx, &dir)?;
    apply(&cx, &mut graph)?;
    let mut clear = Direction {
        revision: graph.revision,
        ..Default::default()
    };
    apply(&cx, &mut clear)?;
    let mut staged = previous(&cx)?.unwrap();
    cx.store.remove(
        Table::ProjectPaper,
        &format!("{}/library", cx.workspace_id),
        &format!("{}:{}", cx.project_id, graph.papers[0].id),
    )?;
    let err = previous(&cx).unwrap_err();
    assert!(!err.to_string().contains(&evidence[0].excerpt));
    assert!(apply(&cx, &mut staged).is_err());
    assert_eq!(load(&cx)?, clear);
    Ok(())
}

#[tokio::test]
async fn direction_changes_and_replaced_paper_versions_revoke_approved_queued_calls() -> Result<()>
{
    let dir = tempfile::Builder::new().prefix("rd-direction-").tempdir()?;
    let (mut cx, _, route) = fixture(&dir)?;
    let (mut draft, _) = example(&mut cx, &dir)?;
    let c = scoped(&cx, &[])?;
    let io = Sources::from_desk(&cx);
    let review = || -> Result<_> {
        let guide = Guide::project(&io)?;
        let mut request = model_request(&c, Goal::Ask, false)?;
        guide.research(&mut request, &c, Phase::Research(Goal::Ask))?;
        let effect = Effect::Send(Disclosure {
            route: route.clone(),
            description: String::new(),
            requests: vec![request],
        });
        let permit = cx
            .gate
            .decide(cx.gate.stage(cx.scope(), effect), Decision::Approve)?
            .unwrap();
        Ok(guide
            .binding
            .calls(cx.store.clone(), permit)?
            .pop()
            .unwrap())
    };
    let before = review()?;
    let library = Guide::library(&cx.store, &cx.key(), cx.project_id)?;
    apply(&cx, &mut draft)?;
    assert!(before.redeem().await.is_err());
    library.binding.check(&cx.store)?;
    assert!(!library.library_data().contains(&draft.focus));
    let queued = review()?;
    let scope = format!("{}/library", cx.workspace_id);
    let id = draft.papers[0].id.to_string();
    let mut paper = cx
        .store
        .get::<rd_library::Paper>(Table::Paper, &scope, &id)?
        .unwrap();
    paper.meta.sha = Some(Revision::of(b"new edition"));
    cx.store.put(Table::Paper, &scope, &id, &paper)?;
    assert!(queued.redeem().await.is_err());
    assert!(apply(&cx, &mut draft).is_err());
    Ok(())
}
