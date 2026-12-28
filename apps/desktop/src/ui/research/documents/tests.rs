use super::*;
use crate::flow::research::{
    self,
    chronicle::{self, Text, protocol},
    versions::Outcome,
};
use crate::ui::{kit::geometry, theme};
use egui::{Event as Input, PointerButton};

fn fixture() -> Result<(tempfile::TempDir, Desk, egui::Context, Panel)> {
    let dir = tempfile::Builder::new().prefix("rd-document-").tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("Graph search".into());
    cx.change_project(project);
    cx.queue.clear();
    cx.section = Section::Projects;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut panel = Panel::default();
    panel.reset(&cx);
    panel.loaded = true;
    panel.journal = Some(Journal::start(&cx, &ctx));
    Ok((dir, cx, ctx, panel))
}

async fn settle(panel: &mut Panel, cx: &mut Desk) -> Result<()> {
    while let Some(request) = panel.documents.pending.pop_front() {
        let ack = request.rx.await.unwrap()?;
        panel.document_receipt(cx, request.editing, ack)?;
    }
    Ok(())
}

fn revision(kind: Kind, label: &str) -> Text {
    Text {
        kind,
        title: label.into(),
        body: format!("# {label}\n\nCheck before adopting."),
        motivation: "Separate search cost from build cost".into(),
        trigger: "Workload changed".into(),
        outcome: Outcome::Undecided,
        reason: String::new(),
    }
}

#[tokio::test]
async fn real_journal_reopens_a_conversation_and_can_continue_from_the_original_parent()
-> Result<()> {
    let (_dir, mut cx, _ctx, mut panel) = fixture()?;
    panel.tick_documents(&mut cx);
    panel.queue_document(&mut cx, Op::Track(true));
    settle(&mut panel, &mut cx).await?;
    let thread = panel.active_thread();
    let first = TaskId::new();
    let mut raw = String::from(
        "Compare search costs.\n<rd-documents>[{\"kind\":\"problem\",\"title\":\"Query cost\",\"body\":\"Use the same workload\",\"trigger\":\"Scope changed\",\"motivation\":\"Fix confounds\",\"outcome\":\"open\",\"reason\":\"\",\"sources\":[],\"related\":[]}]</rd-documents>",
    );
    let c = rd_research::build_context(cx.project_id, &[], "How to compare?")?;
    let basis = chronicle::ticket(&cx.store, &cx.key())?;
    let protocol::Report::Documents {
        ticket, updates, ..
    } = protocol::extract(
        &mut raw,
        &c,
        false,
        basis,
        true,
        &crate::flow::methods::Bundle::default(),
    )?
    else {
        panic!("update was lost")
    };
    panel.queue_document(
        &mut cx,
        Op::Capture {
            ticket,
            updates,
            origin: chronicle::Origin {
                thread,
                turn: first,
                model: "Research".into(),
            },
            trace: Some(Trace {
                question: c.query,
                answer: raw,
            }),
        },
    );
    settle(&mut panel, &mut cx).await?;
    let original = panel.documents.book.nodes[0].id;
    panel.document_action(&mut cx, Action::Branch(original))?;
    let Some(EditorState::Document(edit)) = &mut panel.documents.editor else {
        panic!("missing editor")
    };
    edit.text = revision(Kind::Question, "Updated problem");
    let op = edit.save()?;
    panel.queue_document(&mut cx, op);
    settle(&mut panel, &mut cx).await?;
    panel.documents = Documents::default();
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;
    assert_ne!(panel.documents.book.head(Kind::Question), Some(original));
    panel.document_action(&mut cx, Action::Conversation(original))?;
    settle(&mut panel, &mut cx).await?;
    assert_eq!(
        panel.documents.trace.as_ref().unwrap().1.answer,
        "Compare search costs."
    );
    panel.chats.active.seed("Preserve me".into(), vec![]);
    panel.document_action(&mut cx, Action::Continue(original))?;
    assert_eq!(panel.chats.active.branch, Some((Kind::Question, original)));
    assert_ne!(thread, panel.active_thread());
    assert!(panel.chat_visible() && !panel.chats.active.busy());
    assert!(matches!(
        cx.queue.pop_front(),
        Some(Intent::Navigate(Section::Projects))
    ));
    assert!(cx.queue.is_empty());
    let mut ticket = chronicle::ticket(&cx.store, &cx.key())?.unwrap();
    ticket.branch(Kind::Question, original);
    let origin = chronicle::Origin {
        thread: panel.active_thread(),
        turn: TaskId::new(),
        model: "Research".into(),
    };
    panel.queue_document(
        &mut cx,
        Op::Capture {
            ticket,
            origin,
            trace: None,
            updates: vec![chronicle::Suggestion {
                text: revision(Kind::Question, "Revisit original"),
                citations: vec![],
                related: vec![],
            }],
        },
    );
    settle(&mut panel, &mut cx).await?;
    let fork = panel.documents.book.nodes.last().unwrap();
    assert_eq!(fork.parents, [original]);
    assert!(fork.conflict);
    Ok(())
}

#[tokio::test]
async fn automatic_history_changes_the_local_topic_but_never_shares_or_replaces_project_settings()
-> Result<()> {
    let (_dir, mut cx, ctx, mut panel) = fixture()?;
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;
    let query = "请更新研究问题，评估增量写入。";
    let reply = "评估增量写入对召回率的影响。\n动机：原先只有静态数据。\n不应归档的附带讨论。";
    let context = rd_research::build_context(cx.project_id, &[], query)?;
    let basis = chronicle::ticket(&cx.store, &cx.key())?.expect("local tracking is automatic");
    let protocol::Report::Documents {
        ticket, updates, ..
    } = chronicle::automatic::from_answer(basis, &context, reply, None, true)
    else {
        panic!("missed explicit question revision")
    };
    let origin = chronicle::Origin {
        thread: panel.active_thread(),
        turn: TaskId::new(),
        model: "Reader".into(),
    };
    panel.queue_document(
        &mut cx,
        Op::Capture {
            ticket,
            updates,
            origin,
            trace: Some(Trace {
                question: query.into(),
                answer: reply.into(),
            }),
        },
    );
    settle(&mut panel, &mut cx).await?;
    let book = &panel.documents.book;
    let id = book.head(Kind::Question).unwrap();
    assert_eq!(book.topic("Old topic"), "评估增量写入对召回率的影响。");
    let Reply::Opened(restored) = chronicle::execute(&cx.store, &cx.key(), Op::Open)? else {
        panic!("no book")
    };
    let stored = serde_json::to_string(restored.node(id).unwrap())?;
    assert!(!stored.contains(query) && !stored.contains("不应归档的附带讨论"));
    assert!(book.adopted(Kind::Question).is_none());
    assert!(matches!(
        chronicle::execute(&cx.store, &cx.key(), Op::Transcript(id))?,
        Reply::Transcript(_, None)
    ));
    assert!(research::pilot_context(&cx.store, &cx.key(), cx.project_id)?.is_empty());
    assert!(panel.board.prefs.question.is_empty());
    let scene = geometry::draw(&ctx, 970., vec![], |ui| panel.home(ui, &mut cx));
    scene.full_text("原先只有静态数据。");
    assert!(scene.buttons(tr!("Record revision", "记录版本")).is_empty());
    assert!(
        scene
            .buttons(tr!("Track document updates", "跟记文档更新"))
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_validated_experiment_draft_leaves_the_decision_but_no_command_or_run_authority()
-> Result<()> {
    let (_dir, mut cx, _, mut panel) = fixture()?;
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;
    let context = rd_research::build_context(cx.project_id, &[], "请起草一份实验方案，限定验证集")?;
    let answer = rd_research::parse_reply(
        &context,
        r#"{"text":"建议对照。","sources":[],"action":{"type":"experiment","variable":"缓存策略","program":null,"argv":[],"protocol":{"name":"缓存对照","data_scope":"验证集","constraints":"k=10","metric":"latency_ms","unit":"ms","direction":"lower","seeds":[7,0]}}}"#,
    )?;
    let basis = chronicle::ticket(&cx.store, &cx.key())?.unwrap();
    let protocol::Report::Documents {
        ticket, updates, ..
    } = chronicle::automatic::from_answer(
        basis,
        &context,
        &answer.text,
        answer.action.as_ref(),
        false,
    )
    else {
        panic!("proposal not recorded")
    };
    panel.queue_document(
        &mut cx,
        Op::Capture {
            ticket,
            updates,
            trace: None,
            origin: chronicle::Origin {
                thread: TaskId::new(),
                turn: TaskId::new(),
                model: "Research".into(),
            },
        },
    );
    settle(&mut panel, &mut cx).await?;
    let Reply::Opened(book) = chronicle::execute(&cx.store, &cx.key(), Op::Open)? else {
        panic!("no book")
    };
    let record = &book.node(book.head(Kind::Approach).unwrap()).unwrap().text;
    for field in [
        "缓存策略",
        "缓存对照",
        "验证集",
        "k=10",
        "latency_ms",
        "ms",
        "lower",
        "[7, 0]",
    ] {
        assert!(record.body.contains(field), "{field}");
    }
    assert_eq!(record.outcome, Outcome::Undecided);
    assert!(cx.queue.is_empty() && book.adopted(Kind::Approach).is_none());
    Ok(())
}

#[tokio::test]
async fn writing_from_chat_preserves_attached_rows_and_blocks_unknown_or_unselected_log_tokens()
-> Result<()> {
    let (_dir, mut cx, _ctx, mut panel) = fixture()?;
    let row = Evidence {
        id: EvidenceId::new(),
        verified: true,
        excerpt: "score = 12".into(),
        source: Source::Run {
            id: RunId::new(),
            stream: Stream::Stdout,
            sha: Revision::of(b"score = 12"),
            lines: LineSpan { start: 1, end: 1 },
        },
    };
    let context = rd_research::build_context(
        cx.project_id,
        &[rd_research::Material::selection(cx.project_id, row.clone())],
        "撰写结果段落",
    )?;
    let mut turn = flow::agent::Exchange {
        context,
        label: "Study".into(),
        answer: "结果为 12 [S1]。".into(),
        action: None,
        details: Default::default(),
        private: None,
    };
    assert!(handoff::manuscript(&cx, &turn).is_err());
    cx.remember(row.clone());
    let draft = handoff::manuscript(&cx, &turn)?;
    assert_eq!(draft.sources, [row]);
    assert_eq!(draft.input.kind, NoteKind::Chapter);
    assert!(!draft.input.name.is_empty() && draft.input.body.contains("12 [S1]"));
    turn.answer = "结果为 12 [S2]。".into();
    assert!(handoff::manuscript(&cx, &turn).is_err());
    turn.answer = "Unattributed result".into();
    assert!(handoff::manuscript(&cx, &turn).is_err());
    panel.receive(Intent::DiscussProject(Goal::Writing), &mut cx);
    assert!(panel.chat_visible() && !panel.awaiting_decision() && panel.job.is_none());
    Ok(())
}

#[tokio::test]
async fn opening_the_overview_assistant_does_not_send_or_persist_any_material() -> Result<()> {
    let (_dir, mut cx, ctx, mut panel) = fixture()?;
    for width in [340., 960.] {
        panel.page = Page::Hub;
        let mut frame = |events| geometry::draw(&ctx, width, events, |ui| panel.home(ui, &mut cx));
        frame(vec![]);
        let at = frame(vec![])
            .button(tr!("Research assistant", "研究助手"))
            .center();
        for pressed in [true, false] {
            frame(vec![
                Input::PointerMoved(at),
                Input::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        assert_eq!(panel.page, Page::Assistant);
        assert_eq!(panel.material_count(), 0);
        assert!(panel.job.is_none() && panel.pending.is_none() && panel.board.records.is_empty());
        assert!(matches!(
            cx.queue.pop_front(),
            Some(Intent::Navigate(Section::Projects))
        ));
        assert!(cx.queue.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn a_switched_project_never_inherits_an_editor_or_a_staged_experiment() -> Result<()> {
    let (_dir, mut cx, _ctx, mut panel) = fixture()?;
    let project = cx.project_id;
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;
    panel.edit_subject(&mut cx, Kind::Background, "Internal workload");
    panel.followup = Some(iteration::Next::Review {
        query: "Previous result".into(),
        sources: vec![],
    });
    let other = cx.add_project("New question".into());
    cx.change_project(other);
    panel.receive(Intent::Changed, &mut cx);
    assert!(panel.documents.editor.is_none() && panel.followup.is_none());
    cx.change_project(project);
    panel.receive(Intent::Changed, &mut cx);
    let Some(EditorState::Document(edit)) = &panel.documents.editor else {
        panic!("unsaved revision lost")
    };
    assert_eq!(edit.text.body, "Internal workload");
    assert!(panel.followup.is_none() && !panel.iteration.armed());
    assert!(research::pilot_context(&cx.store, &cx.key(), project)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn conflicting_source_numbers_in_a_merge_stay_distinct_and_log_consent_survives() -> Result<()>
{
    use chronicle::Citation;
    let (_dir, mut cx, _ctx, mut panel) = fixture()?;
    panel.tick_documents(&mut cx);
    let source = Source::Run {
        id: RunId::new(),
        stream: Stream::Stdout,
        sha: Revision::of(b"run"),
        lines: LineSpan { start: 1, end: 1 },
    };
    let paper = Source::Pdf {
        sha: Revision::of(b"original"),
        page: 3,
        boxes: vec![],
    };
    for (title, anchor) in [
        ("Design [S1]", paper.clone()),
        ("Run result 37.6 [S1]", source.clone()),
    ] {
        let mut text = revision(Kind::Approach, title);
        text.body = format!("Data: {title}");
        panel.queue_document(
            &mut cx,
            Op::Save {
                text,
                parents: vec![],
                related: vec![],
                plan: None,
                from_chat: None,
                citations: vec![Citation {
                    token: "S1".into(),
                    source: anchor,
                }],
            },
        );
    }
    settle(&mut panel, &mut cx).await?;
    let nodes = &panel.documents.book.nodes;
    let (a, b) = (nodes[0].id, nodes[1].id);
    panel.document_action(&mut cx, Action::Merge(a, b))?;
    let Some(EditorState::Document(edit)) = &mut panel.documents.editor else {
        panic!("no merge")
    };
    assert_eq!(edit.citations[0].source, paper);
    assert_eq!(edit.citations[1].source, source);
    assert!(edit.text.body.contains("Design [S1]") && edit.text.body.contains("37.6 [S2]"));
    assert!(edit.text.trigger.contains("37.6 [S2]"));
    edit.text.title = "Compare designs".into();
    edit.text.motivation = "Check raw results".into();
    let op = edit.save()?;
    panel.queue_document(&mut cx, op);
    settle(&mut panel, &mut cx).await?;
    let merged = panel.documents.book.nodes.last().unwrap();
    let id = merged.id;
    assert!(!handoff::continuation(merged).contains("37.6"));
    panel.document_action(&mut cx, Action::Adopt(id))?;
    settle(&mut panel, &mut cx).await?;
    assert!(panel.document_action(&mut cx, Action::Share(id)).is_err());
    assert!(chronicle::execute(&cx.store, &cx.key(), Op::Share(id, "37.6".into())).is_err());
    Ok(())
}

#[tokio::test]
async fn old_branch_is_kept_when_recording_a_plain_reply_and_continuation_includes_the_outcome()
-> Result<()> {
    let (_dir, mut cx, _ctx, mut panel) = fixture()?;
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;
    for title in ["First", "Second"] {
        let mut text = revision(Kind::Question, title);
        text.trigger = "源".repeat(2000);
        text.motivation = "验".repeat(2000);
        text.outcome = Outcome::Failed;
        text.reason = "试".repeat(2000);
        text.body = "研究".repeat(10000);
        let parents = panel
            .documents
            .book
            .head(Kind::Question)
            .into_iter()
            .collect();
        panel.queue_document(
            &mut cx,
            Op::Save {
                text,
                parents,
                related: vec![],
                plan: None,
                citations: vec![],
                from_chat: None,
            },
        );
        settle(&mut panel, &mut cx).await?;
    }
    let first = &panel.documents.book.nodes[0];
    let prompt = handoff::continuation(first);
    assert!(prompt.len() < 16 * 1024 && prompt.contains(tr!("Failed", "失败")));
    let first = first.id;
    let second = panel.documents.book.nodes[1].id;
    // Failed historical revisions reject continuation/branching in the handler itself.
    assert!(
        panel
            .document_action(&mut cx, Action::Continue(first))
            .is_err()
    );
    assert!(
        panel
            .document_action(&mut cx, Action::Branch(first))
            .is_err()
    );
    assert!(
        panel
            .document_action(&mut cx, Action::Merge(second, first))
            .is_err()
    );
    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Question, "Third"),
        vec![second],
        vec![],
    )
    .await?;
    let third = panel
        .documents
        .book
        .head(Kind::Question)
        .expect("third revision");
    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Question, "Fourth"),
        vec![third],
        vec![],
    )
    .await?;
    let head = panel.documents.book.head(Kind::Question);
    panel.document_action(&mut cx, Action::Continue(third))?;
    let origin = chronicle::Origin {
        thread: panel.active_thread(),
        turn: TaskId::new(),
        model: "Research".into(),
    };
    let reply = flow::agent::Exchange {
        context: rd_research::build_context(cx.project_id, &[], "Why a branch?")?,
        label: "Research".into(),
        answer: "Check the workload".into(),
        details: Default::default(),
        action: None,
        private: None,
    };
    panel.chats.active.record = Some((origin, Arc::new(reply), panel.chats.active.branch));
    panel.tick_documents(&mut cx);
    let Some(EditorState::Document(edit)) = &mut panel.documents.editor else {
        panic!("no edit")
    };
    assert_eq!(edit.text.kind, Kind::Question);
    assert_eq!(edit.parents, [third]);
    edit.text.motivation = "Return to original scope".into();
    let op = edit.save()?;
    panel.queue_document(&mut cx, op);
    settle(&mut panel, &mut cx).await?;
    assert_eq!(panel.documents.book.head(Kind::Question), head);
    assert_eq!(panel.documents.book.nodes.last().unwrap().parents, [third]);
    Ok(())
}

async fn save_revision(
    panel: &mut Panel,
    cx: &mut Desk,
    text: Text,
    parents: Vec<Uuid>,
    citations: Vec<chronicle::Citation>,
) -> Result<()> {
    panel.queue_document(
        cx,
        Op::Save {
            text,
            parents,
            related: vec![],
            plan: None,
            from_chat: None,
            citations,
        },
    );
    settle(panel, cx).await
}

fn failed_approach() -> Text {
    let mut text = revision(Kind::Approach, "Bootstrap approach");
    text.body = "Recall 37.6 on the bursty workload".into();
    text.trigger = "Workload shifted to bursty queries".into();
    text.motivation = "Cut build cost".into();
    text.outcome = Outcome::Failed;
    text.reason = "Sampling bias hid the tail latency".into();
    text
}

#[test]
fn caution_omits_run_derived_reason_trigger_and_uuids() {
    use chronicle::{Citation, Node};
    let run_id = RunId::new();
    let entry = |id: u128,
                 title: &str,
                 outcome: Outcome,
                 reason: &str,
                 trigger: &str,
                 citations: Vec<Citation>| Node {
        id: Uuid::from_u128(id),
        parents: vec![],
        related: vec![],
        text: Text {
            kind: Kind::Approach,
            title: title.into(),
            body: "body".into(),
            trigger: trigger.into(),
            motivation: "motivation must not be copied".into(),
            outcome,
            reason: reason.into(),
        },
        origin: None,
        citations,
        unix_seconds: 1,
        plan: None,
        conflict: false,
    };
    let mut book = Book::default();
    let run_citation = |lines: u32| Citation {
        token: "S1".into(),
        source: Source::Run {
            id: run_id,
            stream: Stream::Stdout,
            sha: Revision::of(b"linked run"),
            lines: LineSpan {
                start: lines,
                end: lines,
            },
        },
    };
    book.nodes = vec![
        entry(
            1,
            "Reference approach",
            Outcome::Undecided,
            "",
            "",
            vec![run_citation(1)],
        ),
        entry(2, "Stratified approach", Outcome::Undecided, "", "", vec![]),
        entry(
            3,
            "Bootstrap approach",
            Outcome::Failed,
            "recall fell to 37.6",
            "k=32 widened the queue",
            vec![run_citation(7)],
        ),
    ];
    book.nodes[2].parents = vec![Uuid::from_u128(1)];
    let text = handoff::caution(&book, &book.nodes[2]);
    // Run-linked titles are redacted to the stable visible label on both sides.
    assert!(
        text.contains("#3") && !text.contains("Bootstrap approach"),
        "{text}"
    );
    assert!(
        text.contains("#1") && !text.contains("Reference approach"),
        "baseline redacted: {text}"
    );
    assert!(
        text.contains(tr!("(run-linked revision)", "（关联运行的修订）")),
        "{text}"
    );
    assert!(
        !text.contains("Stratified approach"),
        "non-ancestor sibling must not win: {text}"
    );
    assert!(text.contains(tr!(
        "recorded from a linked run — not included here; select verified log lines separately",
        "源自关联运行 — 此处不含；请单独选取已核验日志行"
    )));
    for leaked in ["37.6", "k=32", "motivation must not be copied"] {
        assert!(!text.contains(leaked), "{leaked} leaked: {text}");
    }
    assert!(!text.contains(&run_id.to_string()), "run id leaked: {text}");
    assert!(
        !text.contains(&Uuid::from_u128(3).to_string()),
        "raw uuid leaked: {text}"
    );
}

#[tokio::test]
async fn failed_revision_caution_keeps_current_work_and_unrelated_drafts() -> Result<()> {
    let (_dir, mut cx, ctx, mut panel) = fixture()?;
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;
    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Approach, "Reference approach"),
        vec![],
        vec![],
    )
    .await?;
    let base = panel
        .documents
        .book
        .head(Kind::Approach)
        .expect("base approach");
    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Approach, "Stratified approach"),
        vec![base],
        vec![],
    )
    .await?;
    let current = panel
        .documents
        .book
        .head(Kind::Approach)
        .expect("current approach");
    panel.document_action(&mut cx, Action::Adopt(current))?;
    settle(&mut panel, &mut cx).await?;
    save_revision(&mut panel, &mut cx, failed_approach(), vec![base], vec![]).await?;
    let failed = panel
        .documents
        .book
        .nodes
        .iter()
        .find(|node| node.text.title == "Bootstrap approach")
        .map(|node| node.id)
        .expect("failed fork");
    assert_eq!(panel.documents.book.head(Kind::Approach), Some(current));
    assert_eq!(panel.documents.book.adopted(Kind::Approach), Some(current));

    let text = {
        let book = &panel.documents.book;
        let node = book.node(failed).expect("failed node");
        handoff::caution(book, node)
    };
    assert!(text.contains("Bootstrap approach") && text.contains("#3"));
    assert!(
        !text.contains(&failed.to_string()),
        "raw uuid leaked: {text}"
    );
    assert!(text.contains("Sampling bias hid the tail latency"));
    assert!(text.contains("Stratified approach"), "baseline: {text}");
    assert!(text.contains(tr!("Next verification", "下一步核验")));
    assert!(!text.contains("37.6"), "run metric leaked: {text}");

    panel.documents.show_node(failed);
    let scene = geometry::draw(&ctx, 1250., vec![], |ui| {
        panel.history_workspace(ui, &mut cx)
    });
    scene.full_text(tr!("Use as caution", "作为失败参照"));
    assert!(
        scene
            .buttons(tr!("Continue from here", "从这里继续"))
            .is_empty()
    );
    assert!(scene.buttons(tr!("Branch", "新建分支")).is_empty());

    panel.document_action(&mut cx, Action::Branch(current))?;
    let Some(EditorState::Document(edit)) = &mut panel.documents.editor else {
        panic!("missing editor")
    };
    edit.text.body = "Unrelated draft body".into();

    panel.document_action(&mut cx, Action::Caution(failed))?;
    assert_eq!(panel.chats.active.branch, None);
    assert!(panel.chat_visible() && !panel.chats.active.busy());
    assert_eq!(panel.documents.book.head(Kind::Approach), Some(current));
    assert_eq!(panel.documents.book.adopted(Kind::Approach), Some(current));
    let kept = panel
        .documents
        .book
        .node(failed)
        .expect("failed stays inspectable");
    assert_eq!(kept.text.outcome, Outcome::Failed);
    assert_eq!(kept.text.reason, "Sampling bias hid the tail latency");
    assert!(
        matches!(&panel.documents.editor, Some(EditorState::Document(edit)) if edit.text.body == "Unrelated draft body"),
        "unrelated editor draft must be retained"
    );

    // Handler-level gates: failed sources/targets reject branch, merge and continue,
    // and a rejected branch must not clobber the unrelated editor draft.
    assert!(
        panel
            .document_action(&mut cx, Action::Branch(failed))
            .is_err()
    );
    assert!(
        panel
            .document_action(&mut cx, Action::Merge(current, failed))
            .is_err()
    );
    assert!(
        panel
            .document_action(&mut cx, Action::Merge(failed, current))
            .is_err()
    );
    assert!(
        panel
            .document_action(&mut cx, Action::Continue(failed))
            .is_err()
    );
    assert!(
        matches!(&panel.documents.editor, Some(EditorState::Document(edit)) if edit.text.body == "Unrelated draft body"),
        "rejected branch clobbered the editor draft"
    );

    panel.document_action(&mut cx, Action::Continue(current))?;
    assert_eq!(panel.chats.active.branch, Some((Kind::Approach, current)));
    assert!(
        panel
            .document_action(&mut cx, Action::Caution(current))
            .is_err()
    );
    assert_eq!(panel.chats.active.branch, Some((Kind::Approach, current)));
    Ok(())
}

/// Opt-in QA profile: builds a real journal profile (temp store + app-data child) with an
/// adopted current approach/solution and one documented failed fork in each history.
/// Run: RESEARCHDESK_LINEAGE_QA_PROFILE=1 cargo test -p research-desk --lib \
///   qa_profile_failed_fork_beside_current_work -- --ignored --nocapture
/// Prints the retained root; open that app-data dir in the desktop app to inspect manually.
#[tokio::test]
#[ignore = "opt-in QA profile builder; set RESEARCHDESK_LINEAGE_QA_PROFILE=1"]
async fn qa_profile_failed_fork_beside_current_work() -> Result<()> {
    use crate::flow::research::versions::{Plan, Status, Update, adopt, append, load};
    if std::env::var("RESEARCHDESK_LINEAGE_QA_PROFILE")
        .ok()
        .as_deref()
        != Some("1")
    {
        println!("QA profile skipped: set RESEARCHDESK_LINEAGE_QA_PROFILE=1");
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("rd-note-pair-").tempdir()?;
    let app_data = dir.path().join("app-data");
    std::fs::create_dir_all(&app_data)?;
    let mut cx = Desk::new(
        rd_store::Store::open(&app_data)?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("Graph search quality assurance".into());
    cx.change_project(project);
    cx.queue.clear();
    cx.section = Section::Projects;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut panel = Panel::default();
    panel.reset(&cx);
    panel.loaded = true;
    panel.journal = Some(Journal::start(&cx, &ctx));
    panel.tick_documents(&mut cx);
    settle(&mut panel, &mut cx).await?;

    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Background, "Background: build versus query cost"),
        vec![],
        vec![],
    )
    .await?;
    save_revision(
        &mut panel,
        &mut cx,
        revision(
            Kind::Question,
            "Question: can stratification cut tail latency?",
        ),
        vec![],
        vec![],
    )
    .await?;
    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Approach, "Base approach: exact scan"),
        vec![],
        vec![],
    )
    .await?;
    let base = panel
        .documents
        .book
        .head(Kind::Approach)
        .expect("base approach");
    save_revision(
        &mut panel,
        &mut cx,
        revision(Kind::Approach, "Current approach: stratified sampling"),
        vec![base],
        vec![],
    )
    .await?;
    let current = panel
        .documents
        .book
        .head(Kind::Approach)
        .expect("current approach");
    panel.document_action(&mut cx, Action::Adopt(current))?;
    settle(&mut panel, &mut cx).await?;
    let mut failed_doc = failed_approach();
    failed_doc.title = "Failed fork: bootstrap widening".into();
    failed_doc.body = "Bootstrap widening was tried against the bursty workload.".into();
    save_revision(&mut panel, &mut cx, failed_doc, vec![base], vec![]).await?;
    let failed_id = panel
        .documents
        .book
        .nodes
        .iter()
        .find(|node| node.text.title == "Failed fork: bootstrap widening")
        .map(|node| node.id)
        .expect("failed fork document");
    assert_eq!(panel.documents.book.head(Kind::Approach), Some(current));
    assert_eq!(panel.documents.book.adopted(Kind::Approach), Some(current));

    let Update::Loaded(loaded) = load(&cx, &ctx).await.unwrap()? else {
        panic!("expected history")
    };
    let mut history = Arc::new(loaded);
    let mut base_plan = Plan::new(Status::Baseline, vec![]);
    base_plan.message = "Baseline: exact scan procedure".into();
    let Update::Saved(saved) = append(&cx, &ctx, Arc::clone(&history), base_plan)
        .await
        .unwrap()?
    else {
        panic!("expected saved baseline")
    };
    history = Arc::new(saved);
    let v0 = history.nodes()[0].id;
    let mut current_plan = Plan::new(Status::Proposed, vec![v0]);
    current_plan.message = "Current solution: stratified sampling".into();
    current_plan.motivation = "Keep the working path unchanged".into();
    let Update::Saved(saved) = append(&cx, &ctx, Arc::clone(&history), current_plan)
        .await
        .unwrap()?
    else {
        panic!("expected saved current")
    };
    history = Arc::new(saved);
    let v1 = history.nodes()[1].id;
    let mut failed_plan = Plan::new(Status::DeadEnd, vec![v0]);
    failed_plan.message = "Failed fork: bootstrap widening".into();
    failed_plan.outcome = crate::flow::research::versions::Outcome::Failed;
    failed_plan.reason = "Variance exploded when the queue widened".into();
    let Update::Saved(saved) = append(&cx, &ctx, Arc::clone(&history), failed_plan)
        .await
        .unwrap()?
    else {
        panic!("expected saved failed fork")
    };
    history = Arc::new(saved);
    let v2 = history.nodes()[2].id;
    let Update::Adopted(adopted) = adopt(&cx, &ctx, Arc::clone(&history), v1).await.unwrap()?
    else {
        panic!("expected adoption")
    };
    assert_eq!(adopted.adopted_index(), Some(1));

    panel.documents.show_node(failed_id);
    let scene = geometry::draw(&ctx, 1250., vec![], |ui| {
        panel.history_workspace(ui, &mut cx)
    });
    scene.full_text(tr!("Use as caution", "作为失败参照"));
    assert!(
        scene
            .buttons(tr!("Continue from here", "从这里继续"))
            .is_empty()
    );

    for _ in 0..100 {
        panel.versions.sync(&cx, &ctx);
        if panel.versions.snapshot().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        panel.versions.snapshot().is_some(),
        "solution history never loaded"
    );
    panel.versions.focus_node(v2)?;
    panel.documents.solutions = true;
    let scene = geometry::draw(&ctx, 1250., vec![], |ui| {
        panel.history_workspace(ui, &mut cx)
    });
    assert_eq!(
        scene.buttons(tr!("Use as caution", "作为失败参照")).len(),
        1
    );
    assert!(
        scene
            .buttons(&trf!("Branch from V2", "从 V2 分支"))
            .is_empty()
    );

    let root = dir.path().to_path_buf();
    println!("RD_LINEAGE_QA_PROFILE_ROOT={}", root.display());
    println!("RD_LINEAGE_QA_PROFILE_APP_DATA={}", app_data.display());
    println!(
        "Open: research-desk --data-dir \"{}\" → project \"Graph search quality assurance\" → History → Documents → \"Failed fork: bootstrap widening\" → Use as caution; History → Solution versions → V2 dead end → Use as caution.",
        app_data.display()
    );
    std::mem::forget(dir);
    Ok(())
}
