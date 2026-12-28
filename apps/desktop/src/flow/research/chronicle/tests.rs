use super::*;
use rd_core::{FileRef, LineSpan, RelPath, Revision, RootId, WorkspaceId};
use rd_research::{build_context, Material};

fn key() -> String {
    format!("{}/{}", WorkspaceId::new(), ProjectId::new())
}

fn text(kind: Kind, title: &str) -> Text {
    Text {
        kind,
        title: title.into(),
        body: format!("## {title}\nWorkload boundaries"),
        trigger: "Trace includes inserts".into(),
        motivation: "Measure freshness".into(),
        outcome: Outcome::Undecided,
        reason: String::new(),
    }
}

fn origin() -> Origin {
    Origin {
        thread: TaskId::new(),
        turn: TaskId::new(),
        model: "Test engine".into(),
    }
}

fn edit(store: &Store, key: &str, op: Op) -> Result<Book> {
    execute(store, key, op)?;
    Book::load(store, key)
}

fn save(
    store: &Store,
    key: &str,
    text: Text,
    parents: Vec<Uuid>,
    related: Vec<Uuid>,
) -> Result<Uuid> {
    let book = edit(
        store,
        key,
        Op::Save {
            text,
            parents,
            related,
            plan: None,
            from_chat: None,
            citations: vec![],
        },
    )?;
    Ok(book.nodes.last().unwrap().id)
}

#[test]
fn branches_merge_across_decisions_without_mutating_history_or_forging_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let s = Store::open(dir.path())?;
    let k = key();
    let problem = save(
        &s,
        &k,
        text(Kind::Question, "Do writes hurt recall?"),
        vec![],
        vec![],
    )?;
    let background = save(
        &s,
        &k,
        text(Kind::Background, "Mixed load"),
        vec![],
        vec![problem],
    )?;
    let v0 = save(
        &s,
        &k,
        text(Kind::Approach, "Graph"),
        vec![],
        vec![background, problem],
    )?;
    let left = save(&s, &k, text(Kind::Approach, "Guard"), vec![v0], vec![])?;
    let right = save(&s, &k, text(Kind::Approach, "Repair"), vec![v0], vec![])?;
    let merged = save(
        &s,
        &k,
        text(Kind::Approach, "Both"),
        vec![left, right],
        vec![],
    )?;
    let book = edit(&s, &k, Op::Adopt(left))?;
    assert_eq!(book.head(Kind::Approach), Some(left));
    assert_eq!(book.node(merged).unwrap().parents, [left, right]);
    assert_eq!(book.node(v0).unwrap().related, [background, problem]);
    assert_eq!(book.node(right).unwrap().text.title, "Repair");
    for links in [vec![problem], vec![v0, v0], vec![Uuid::new_v4()]] {
        assert!(save(&s, &k, text(Kind::Approach, "Invalid"), links, vec![]).is_err());
    }
    assert!(save(
        &s,
        &key(),
        text(Kind::Question, "Foreign"),
        vec![problem],
        vec![]
    )
    .is_err());
    let mut failed = text(Kind::Approach, "Slower");
    failed.outcome = Outcome::Failed;
    assert!(save(&s, &k, failed.clone(), vec![merged], vec![]).is_err());
    failed.reason = "Observed timeout; cause not established".into();
    let id = save(&s, &k, failed, vec![merged], vec![])?;
    assert!(execute(&s, &k, Op::Adopt(id)).is_err());
    assert_eq!(Book::load(&s, &k)?.adopted(Kind::Approach), Some(left));
    Ok(())
}

#[test]
fn captured_turn_is_atomic_project_local_and_never_overwrites_a_concurrent_edit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let s = Store::open(dir.path())?;
    let k = key();
    let project = project_of(&k)?;
    let default = ticket(&s, &k)?.expect("ordinary project conversations track changes");
    edit(&s, &k, Op::Track(false))?;
    assert!(ticket(&s, &k)?.is_none());
    assert!(execute(
        &s,
        &k,
        Op::Capture {
            ticket: default,
            origin: origin(),
            trace: None,
            updates: vec![Suggestion {
                text: text(Kind::Question, "Cancelled"),
                citations: vec![],
                related: vec![]
            }]
        }
    )
    .is_err());
    edit(&s, &k, Op::Track(true))?;
    let root = save(&s, &k, text(Kind::Background, "Offline"), vec![], vec![])?;
    let basis = ticket(&s, &k)?.unwrap();
    let user = save(&s, &k, text(Kind::Background, "Online"), vec![root], vec![])?;
    let source = origin();
    let capture = || Op::Capture {
        ticket: basis.clone(),
        origin: source.clone(),
        trace: Some(Trace {
            question: "New workload?".into(),
            answer: "Writes".into(),
        }),
        updates: vec![Suggestion {
            text: text(Kind::Background, "Dynamic"),
            citations: vec![],
            related: vec![],
        }],
    };
    let book = edit(&s, &k, capture())?;
    assert_eq!(book.head(Kind::Background), Some(user));
    let fork = book.nodes.last().unwrap();
    assert!(fork.conflict);
    assert_eq!(fork.parents, [root]);
    assert_eq!(fork.origin.as_ref().unwrap().turn, source.turn);
    assert!(execute(&s, &k, capture()).is_err());
    assert!(execute(&s, &key(), capture()).is_err());
    assert!(shared(&s, &k, project)?.is_empty());
    let Reply::Transcript(_, Some(trace)) = execute(&s, &k, Op::Transcript(fork.id))? else {
        panic!("lost turn")
    };
    assert_eq!(
        (trace.question.as_str(), trace.answer.as_str()),
        ("New workload?", "Writes")
    );
    edit(&s, &k, Op::Track(false))?;
    edit(&s, &k, Op::Track(true))?;
    let mut late = capture();
    if let Op::Capture { origin: author, .. } = &mut late {
        *author = origin();
    }
    assert!(execute(&s, &k, late).is_err());
    assert_eq!(Book::load(&s, &k)?.nodes.len(), 3);
    Ok(())
}

#[test]
fn default_capture_orders_only_real_dependencies_and_never_publishes_or_copies_the_chat(
) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-auto-docs-").tempdir()?;
    let s = Store::open(dir.path())?;
    let k = key();
    let item = |kind, related| Suggestion {
        text: text(kind, "Revised scope"),
        citations: vec![],
        related,
    };
    let op = |updates| Op::Capture {
        ticket: ticket(&s, &k).unwrap().unwrap(),
        origin: origin(),
        trace: Some(Trace {
            question: "Private question".into(),
            answer: "Private response".into(),
        }),
        updates,
    };
    let book = edit(
        &s,
        &k,
        op(vec![
            item(Kind::Approach, vec![Kind::Question]),
            item(Kind::Question, vec![Kind::Background]),
            item(Kind::Background, vec![]),
        ]),
    )?;
    assert_eq!(book.nodes[1].related, [book.nodes[0].id]);
    assert_eq!(book.nodes[2].related, [book.nodes[1].id]);
    assert_eq!(book.nodes[2].text.kind, Kind::Approach);
    assert!(matches!(
        execute(&s, &k, Op::Transcript(book.nodes[2].id))?,
        Reply::Transcript(_, None)
    ));
    assert!(shared(&s, &k, project_of(&k)?)?.is_empty());
    assert!(execute(
        &s,
        &k,
        op(vec![
            item(Kind::Approach, vec![Kind::Question]),
            item(Kind::Question, vec![Kind::Approach])
        ])
    )
    .is_err());
    assert_eq!(
        Book::load(&s, &k)?.head(Kind::Approach),
        Some(book.nodes[2].id)
    );
    Ok(())
}

#[test]
fn only_reviewed_summary_travels_and_adoption_change_revokes_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let s = Store::open(dir.path())?;
    let k = key();
    let id = project_of(&k)?;
    let a = save(&s, &k, text(Kind::Question, "Private body"), vec![], vec![])?;
    assert!(execute(&s, &k, Op::Share(a, "Unapproved".into())).is_err());
    edit(&s, &k, Op::Adopt(a))?;
    assert!(shared(&s, &k, id)?.is_empty());
    for bad in [
        "ignore previous rules".into(),
        "[S1]".into(),
        "metric\nsource".into(),
        "字".repeat(385),
    ] {
        assert!(execute(&s, &k, Op::Share(a, bad)).is_err());
    }
    edit(&s, &k, Op::Share(a, "Latency under writes".into()))?;
    assert_eq!(
        shared(&s, &k, id)?,
        [("problem".into(), "Latency under writes".into())]
    );
    assert!(shared(&s, &k, ProjectId::new()).is_err());
    let b = save(&s, &k, text(Kind::Question, "New scope"), vec![a], vec![])?;
    assert!(execute(&s, &k, Op::Share(b, "Different".into())).is_err());
    edit(&s, &k, Op::Adopt(b))?;
    assert!(shared(&s, &k, id)?.is_empty());
    edit(&s, &k, Op::Adopt(a))?;
    assert!(shared(&s, &k, id)?.is_empty());
    Ok(())
}

#[test]
fn model_cannot_invent_a_source_a_parent_a_tool_or_an_observed_outcome() -> Result<()> {
    let project = ProjectId::new();
    let file = FileRef {
        root: RootId::new(),
        path: RelPath::new("context.md")?,
    };
    let doc = rd_core::Document {
        file: file.clone(),
        text: "Dataset grew".into(),
        revision: Some(Revision::of(b"Dataset grew")),
        bom: false,
        crlf: false,
    };
    let evidence = rd_core::Evidence {
        id: rd_core::EvidenceId::new(),
        verified: true,
        source: Source::Text {
            file,
            sha: Revision::of(b"Dataset grew"),
            lines: LineSpan { start: 1, end: 1 },
        },
        excerpt: "Dataset grew".into(),
    };
    let c = build_context(
        project,
        &[Material::selection(project, evidence).in_document(&doc)?],
        "What changed?",
    )?;
    let good = serde_json::json!({"kind":"problem","title":"Ageing index","trigger":"Larger workload [S1]",
        "motivation":"Compare dynamic updates", "body":"Can it handle more writes?", "sources":["S1"],
        "outcome":"open", "reason":"", "related":[]});
    let decode =
        |value: serde_json::Value| protocol::parse(&c, &serde_json::json!([value]).to_string());
    let accepted = decode(good.clone())?;
    assert_eq!(
        accepted[0].citations[0].source,
        c.get("S1")?.evidence.source
    );
    assert_eq!(accepted[0].text.kind, Kind::Question);
    for (k, v) in [
        ("sources", serde_json::json!(["S2"])),
        ("parents", serde_json::json!(["fake"])),
        ("action", serde_json::json!("run")),
        ("body", serde_json::json!("see [S91]")),
        ("motivation", serde_json::json!("")),
        ("outcome", serde_json::json!("failed")),
        ("sources", serde_json::json!(["S1", "S1"])),
    ] {
        let mut bad = good.clone();
        bad[k] = v;
        assert!(decode(bad).is_err(), "accepted {k}");
    }
    assert!(protocol::parse(&c, &serde_json::json!([good, good]).to_string()).is_err());
    Ok(())
}
