use super::*;
use rd_research::{Material, build_context};

#[tokio::test(flavor = "current_thread")]
async fn pin_question_from_sidebar_restores_only_question_text() -> Result<()> {
    fn frame(
        ctx: &egui::Context,
        threads: &mut Threads,
        cx: &mut Desk,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 800.),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                ui.set_max_width(250.);
                let _ = threads.sidebar(ui, cx, true);
            },
        )
    }
    fn at(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            (text.galley.text() == label)
                .then(|| text.galley.rect.translate(text.pos.to_vec2()).center())
        })
    }
    fn count(out: &egui::FullOutput, label: &str) -> usize {
        out.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)).count()
    }
    fn quiet(ctx: &egui::Context, threads: &mut Threads, cx: &mut Desk) -> egui::FullOutput {
        frame(ctx, threads, cx, vec![]).drop_without_applying_deltas();
        frame(ctx, threads, cx, vec![])
    }
    fn click(
        ctx: &egui::Context,
        threads: &mut Threads,
        cx: &mut Desk,
        pos: egui::Pos2,
        button: egui::PointerButton,
    ) {
        for pressed in [true, false] {
            frame(
                ctx,
                threads,
                cx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        pressed,
                        button,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
    }

    const QUESTION: &str = "Question about efConstruction";
    let dir = tempfile::Builder::new()
        .prefix("researchdesk-pins-")
        .tempdir()?;
    let (mut cx, fixture_chat, _root) = patch_fixture(&dir)?;
    let project = cx.project_id;
    let mut threads = Threads::default();
    threads.active = fixture_chat;
    threads.active.input.query = QUESTION.into();
    threads.active.input.papers.push(rd_core::PaperId::new());
    threads.active.allow_runs = true;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    cx.queue.clear();

    let out = quiet(&ctx, &mut threads, &mut cx);
    let row = at(&out, QUESTION).expect("unsent question row");
    out.drop_without_applying_deltas();
    click(
        &ctx,
        &mut threads,
        &mut cx,
        row,
        egui::PointerButton::Secondary,
    );
    let out = quiet(&ctx, &mut threads, &mut cx);
    let pin = at(&out, tr!("Pin question", "固定问题")).expect("Pin question action");
    out.drop_without_applying_deltas();
    click(
        &ctx,
        &mut threads,
        &mut cx,
        pin,
        egui::PointerButton::Primary,
    );
    quiet(&ctx, &mut threads, &mut cx).drop_without_applying_deltas();
    assert!(cx.queue.is_empty());

    let other = cx.add_project("Other project".into());
    cx.change_project(other);
    let mut other_threads = Threads::default();
    other_threads.active.bind(cx.workspace_id, other);
    let out = quiet(&ctx, &mut other_threads, &mut cx);
    assert!(at(&out, QUESTION).is_none());
    out.drop_without_applying_deltas();
    cx.change_project(project);
    cx.queue.clear();

    let mut restored = Threads::default();
    restored.active.bind(cx.workspace_id, project);
    let out = quiet(&ctx, &mut restored, &mut cx);
    let saved = at(&out, QUESTION).expect("saved pin");
    out.drop_without_applying_deltas();
    click(
        &ctx,
        &mut restored,
        &mut cx,
        saved,
        egui::PointerButton::Primary,
    );
    let out = quiet(&ctx, &mut restored, &mut cx);
    let occurrences = count(&out, QUESTION);
    out.drop_without_applying_deltas();

    assert_eq!(restored.active.input.query, QUESTION);
    assert!(restored.active.proposal.is_none());
    assert!(restored.active.history.is_empty() && restored.active.queued.is_empty());
    assert!(
        restored.active.worker.is_none()
            && restored.active.pending.is_none()
            && restored.active.proposal.is_none()
    );
    assert!(!restored.active.busy() && cx.queue.is_empty());
    assert!(occurrences >= 1);
    assert!(
        restored.active.input.papers.is_empty()
            && restored.active.input.files.is_empty()
            && !restored.active.allow_runs
    );
    Ok(())
}
#[test]
fn ask_preserves_the_draft_history_and_separate_material_boundary() {
    let mut chat = Chat::default();
    let project = ProjectId::new();
    chat.bind(WorkspaceId::new(), project);
    chat.history.push(Arc::new(Exchange {
        context: build_context(project, &[], "earlier question").unwrap(),
        answer: "private answer".into(),
        label: "original model".into(),
        action: None,
        private: None,
        details: Default::default(),
    }));
    chat.input.query = "unsent draft".into();
    chat.allow_runs = true;
    let editor = chat.editor;
    chat.seed("first selection".into(), vec![]);
    chat.seed("second selection".into(), vec![]);
    assert_eq!(chat.input.query, "unsent draft");
    assert_eq!(chat.editor, editor);
    assert!(chat.allow_runs);
    chat.open_next();
    assert_eq!(chat.input.query, "first selection");
    assert!(chat.omit_history && !chat.allow_runs);
    assert_eq!(chat.history[0].answer, "private answer");
    chat.open_next();
    assert_eq!(chat.input.query, "second selection");
    chat.open_next();
    assert_eq!(chat.input.query, "unsent draft");
    assert!(!chat.allow_runs);
    chat.bind(WorkspaceId::new(), project);
    assert!(chat.queued.is_empty() && chat.history.is_empty());
}

#[test]
fn paper_only_draft_survives_an_incoming_question() {
    let mut chat = Chat::default();
    let paper = rd_core::PaperId::new();
    chat.input.papers.push(paper);
    chat.seed("Review v4".into(), vec![]);
    assert_eq!(chat.input.papers, [paper]);
    assert!(chat.input.query.is_empty());
    chat.open_next();
    assert_eq!(chat.input.query, "Review v4");
    assert!(chat.input.papers.is_empty());
    chat.open_next();
    assert_eq!(chat.input.papers, [paper]);
}

#[test]
fn ask_during_work_cannot_replace_or_cancel_the_active_turn() {
    let cancel = CancellationToken::new();
    let (_tx, rx) = oneshot::channel();
    let mut chat = Chat {
        worker: Some(Worker {
            cancel: cancel.clone(),
            rx,
        }),
        ..Chat::default()
    };
    chat.seed("queued selection".into(), vec![]);
    assert!(chat.busy() && !cancel.is_cancelled());
    assert!(chat.input.query.is_empty());
    chat.worker = None;
    chat.open_next();
    assert_eq!(chat.input.query, "queued selection");
    assert!(chat.proposal.is_none());
}

#[tokio::test]
async fn suspend_drops_live_grants_but_keeps_history_and_completed_peer_receipts() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-agent-suspend-")
        .tempdir()?;
    let (cx, mut chat, _root) = patch_fixture(&dir)?;
    chat.activity.team.resume(&cx);
    chat.history.push(Arc::new(Exchange {
        context: build_context(cx.project_id, &[], "earlier question")?,
        answer: "answer".into(),
        label: "model".into(),
        action: None,
        private: None,
        details: Default::default(),
    }));
    chat.activity.team.seed_completed(0, "completed opinion");
    let cancel = CancellationToken::new();
    let (_tx, rx) = oneshot::channel();
    chat.worker = Some(Worker {
        cancel: cancel.clone(),
        rx,
    });
    chat.task = Some(TaskId::new());
    chat.proposal = Some(Scope::new(cx.workspace_id, cx.project_id));
    let mut threads = Threads::default();
    threads.active = chat;
    assert!(threads.suspend(&cx));
    assert!(
        cancel.is_cancelled(),
        "live worker must be cancelled on suspend"
    );
    assert!(threads.active.worker.is_none() && threads.active.task.is_none());
    assert!(threads.active.proposal.is_none());
    assert_eq!(threads.active.history.len(), 1);
    assert_eq!(
        threads.active.activity.team.len(),
        0,
        "completed opinion is parked under its owner while suspended"
    );
    threads.active.activity.team.resume(&cx);
    assert_eq!(
        threads.active.activity.team.len(),
        1,
        "completed opinion must be restored in its owning scope"
    );
    Ok(())
}

fn patch_fixture(dir: &tempfile::TempDir) -> Result<(Desk, Chat, RootId)> {
    let root = RootId::new();
    let project = dir.path().join("project");
    std::fs::create_dir(&project)?;
    std::fs::write(project.join("main.rs"), "let n = 1;")?;
    std::fs::write(project.join("spec.md"), "Set n to 2.")?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("data"))?,
        tokio::runtime::Handle::current(),
    )?;
    let id = cx.add_project("Chat".into());
    cx.change_project(id);
    cx.roots
        .register(root, &project, rd_platform::RootKind::Project)?;
    cx.project_roots.push((root, project));
    let mut chat = Chat::default();
    chat.bind(cx.workspace_id, id);
    Ok((cx, chat, root))
}

#[tokio::test]
async fn project_note_search_uses_current_filter_in_the_actual_evidence_review() -> Result<()> {
    use crate::flow::library::project_note_search_scope;
    let dir = tempfile::Builder::new()
        .prefix("rd-project-notes-")
        .tempdir()?;
    let vault = dir.path().join("Vault");
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("data"))?,
        tokio::runtime::Handle::current(),
    )?;
    for (name, text) in [
        ("研究想法", "HNSW hypothesis"),
        ("研究概念", "HNSW confirmed definition"),
    ] {
        std::fs::create_dir_all(vault.join(name))?;
        std::fs::write(
            vault.join(name).join("HNSW.md"),
            format!("---\nproject: Chat\n---\n{text}"),
        )?;
    }
    cx.bind_vault(&vault)?;
    let id = cx.add_project("Chat".into());
    cx.change_project(id);
    let scan = rd_library::scan(&vault)?;
    for note in &scan.notes {
        cx.store.index(
            &project_note_search_scope(&cx.key()),
            &format!("note:{}", note.id),
            &scan.text[&note.path],
        )?;
    }
    cx.note_catalog = Some(Arc::new(rd_library::Catalog {
        notes: scan.notes,
        ..Default::default()
    }));
    let mut work = Choices {
        query: "HNSW".into(),
        search_notes: true,
        ..Default::default()
    };
    cx.focus.section = Some("研究概念");
    let selection = grounding::Search::capture(&cx, &work)?.collect(
        &cx.store,
        &mut work,
        &CancellationToken::new(),
    )?;
    selection.check(&cx)?;
    assert_eq!(work.evidence.len(), 1);
    assert_eq!(work.evidence[0].excerpt, "HNSW confirmed definition");
    let context = Sources::from_desk(&cx).collect(
        &Default::default(),
        &work,
        &[],
        &CancellationToken::new(),
    )?;
    assert_eq!(context.items[0].token, "S1");
    assert_eq!(context.items[0].evidence.source, work.evidence[0].source);
    let projected = rd_research::model_request(&context, rd_research::Goal::Ask, false)?;
    let message = &projected.messages.last().unwrap().content;
    assert!(message.contains("confirmed definition") && !message.contains("hypothesis"));
    cx.focus.section = Some("研究想法");
    assert!(selection.check(&cx).is_err());
    Ok(())
}

#[tokio::test]
async fn project_search_intersects_pdf_filters_and_rechecks_membership_before_delivery()
-> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-filter-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let mut catalog = rd_library::Catalog::default();
    for (year, project) in [
        ("2021", cx.project_id),
        ("2025", cx.project_id),
        ("2025", ProjectId::new()),
    ] {
        let sha = Revision::of(year.as_bytes());
        let mut paper = rd_library::Paper::default();
        paper.meta.year = year.into();
        paper.attach(sha, "", None);
        paper.projects.push(project);
        cx.papers.push(crate::desk::PaperInfo {
            id: paper.id,
            key: "index".into(),
            title: "Graph".into(),
            sha: Some(sha),
            projects: vec![project],
            report: None,
            pdf: None,
            bibtex: String::new(),
        });
        catalog.papers.push(paper);
    }
    cx.note_catalog = Some(Arc::new(catalog));
    cx.focus.set_year("2025");
    chat.input.search_pdfs = true;
    let docs = grounding::documents(&cx, &chat.input)?;
    assert_eq!(
        docs.iter().map(|p| p.id).collect::<Vec<_>>(),
        [cx.papers[1].id]
    );
    chat.input.papers = vec![cx.papers[0].id];
    assert!(grounding::documents(&cx, &chat.input).is_err());
    chat.input.search_pdfs = false;
    assert!(grounding::documents(&cx, &chat.input).is_err());
    cx.focus.set_year("");
    cx.focus.set_limit(3);
    chat.input.papers = (0..4).map(|_| PaperId::new()).collect();
    assert!(
        grounding::documents(&cx, &chat.input)?.is_empty(),
        "metadata does not consume excerpt slots"
    );
    chat.input.papers.clear();
    chat.input.search_pdfs = true;
    cx.focus.set_year("1900");
    assert!(grounding::documents(&cx, &chat.input).is_err());
    Ok(())
}

#[tokio::test]
async fn only_explicit_pdf_mode_uses_project_versions_and_only_cited_text_links_back() -> Result<()>
{
    let dir = tempfile::Builder::new()
        .prefix("rd-project-paper-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let sha = Revision::of(b"version");
    let id = PaperId::new();
    cx.papers.push(crate::desk::PaperInfo {
        id,
        key: "paper".into(),
        title: "Graph search".into(),
        sha: Some(sha),
        projects: vec![cx.project_id],
        pdf: None,
        report: None,
        bibtex: String::new(),
    });
    chat.input.papers.push(id);
    assert!(grounding::documents(&cx, &chat.input)?.is_empty());
    chat.input.search_pdfs = true;
    assert_eq!(grounding::documents(&cx, &chat.input)?[0].sha, sha);
    let mut items = vec![];
    for page in [1, 2] {
        items.push(Material::selection(
            cx.project_id,
            Evidence {
                id: EvidenceId::new(),
                source: Source::Pdf {
                    sha,
                    page,
                    boxes: vec![Rect10000([10, 10, 800, 65])],
                },
                excerpt: "Search uses a graph containing 16 edges.".into(),
                verified: false,
            },
        ));
    }
    let mut turn = Exchange {
        context: build_context(cx.project_id, &items, "What does search use?")?,
        label: "Reader".into(),
        answer: "Search uses a graph [S2].".into(),
        action: None,
        private: None,
        details: Default::default(),
    };
    assert_eq!(crate::ui::library::project_links(&cx, &turn), vec![1]);
    turn.answer = "Search uses a graph [S2].\n\n```text\n[E1] and [S1] are examples.\n```".into();
    assert_eq!(crate::ui::library::project_links(&cx, &turn), vec![1]);
    turn.answer = "This graph has 9000 edges [S2].".into();
    assert!(crate::ui::library::project_links(&cx, &turn).is_empty());
    turn.answer = "Search uses a graph [S2].".into();
    cx.papers[0].projects.clear();
    assert!(grounding::documents(&cx, &chat.input).is_err());
    assert!(crate::ui::library::project_links(&cx, &turn).is_empty());
    Ok(())
}

fn answer_with_patch(cx: &mut Desk, chat: &mut Chat, root: RootId) -> Result<()> {
    let id = cx.project_id;
    let io = Sources::from_desk(cx);
    let (doc, code) = io.selection(&Range::new(FileRef {
        root,
        path: RelPath::new("main.rs")?,
    }))?;
    let (spec_doc, spec) = io.selection(&Range::new(FileRef {
        root,
        path: RelPath::new("spec.md")?,
    }))?;
    let approved = scope(cx, TaskId::new(), [&code, &spec])?;
    let context = build_context(
        id,
        &[
            Material::editable(id, code).in_document(&doc)?,
            Material::selection(id, spec).in_document(&spec_doc)?,
        ],
        "follow the spec",
    )?;
    let raw = serde_json::json!({
        "text": "Update [S1] per [S2]", "sources": ["S1", "S2"],
        "action": {"type":"replace", "file":"S1", "base":doc.revision,
                   "original":"let n = 1;", "replacement":"let n = 2;"}
    });
    let (answer, action, _) = agent::decode(&context, true, raw.to_string())?;
    chat.apply(
        cx,
        Event::Answered(
            Arc::new(Exchange {
                context,
                label: "selected".into(),
                answer,
                action,
                private: None,
                details: Default::default(),
            }),
            approved,
            if chat.omit_history {
                chat.history.len()
            } else {
                chat.first
            },
            Report::None,
            None,
            None,
        ),
    )
}

async fn offer_patch(cx: &mut Desk, chat: &mut Chat) -> Result<()> {
    let ctx = egui::Context::default();
    chat.review(&ctx, cx)?;
    let mut worker = chat.worker.take().unwrap();
    let event = (&mut worker.rx).await.unwrap()?;
    chat.apply(cx, event)?;
    assert!(chat.submitting(cx));
    assert!(chat.review(&ctx, cx).is_err());
    Ok(())
}

async fn stage_patch(cx: &mut Desk, chat: &mut Chat) -> Result<(agent::PatchSources, ProposalId)> {
    offer_patch(cx, chat).await?;
    let Some(Intent::ProposeChat { change, scope }) = cx.queue.pop_back() else {
        panic!("missing scoped patch");
    };
    let sources = chat.patch_sources(&scope).unwrap();
    let proposal = cx.gate.stage(scope, Effect::Save(change));
    chat.proposal_accepted();
    Ok((sources, proposal))
}

#[tokio::test]
async fn patch_is_retriable_and_the_final_save_rechecks_its_other_source() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-chat-review-")
        .tempdir()?;
    let (mut cx, mut chat, root) = patch_fixture(&dir)?;
    let project = dir.path().join("project");
    answer_with_patch(&mut cx, &mut chat, root)?;
    chat.seed("later question".into(), vec![]);
    assert!(chat.input.query.is_empty() && chat.busy());

    offer_patch(&mut cx, &mut chat).await?;
    chat.revoke_pending(&mut cx);
    assert!(!chat.submitting(&cx) && chat.proposal.is_some());
    offer_patch(&mut cx, &mut chat).await?;
    let Some(Intent::ProposeChat { mut scope, .. }) = cx.queue.pop_back() else {
        panic!("missing scoped patch");
    };
    assert!(chat.patch_sources(&scope).is_some());
    scope.task_id = TaskId::new();
    assert!(chat.patch_sources(&scope).is_none());
    assert!(!chat.submitting(&cx) && chat.proposal.is_some());

    let (sources, proposal) = stage_patch(&mut cx, &mut chat).await?;
    assert_eq!(chat.input.query, "later question");
    assert!(chat.proposal.is_none() && chat.omit_history);
    std::fs::write(project.join("spec.md"), "Keep n = 1.")?;
    let permit = cx.gate.decide(proposal, Decision::Approve)?.unwrap();
    assert!(matches!(
        sources.save(Sources::from_desk(&cx), permit),
        Err(DeskError::Conflict(_))
    ));
    assert_eq!(
        std::fs::read_to_string(project.join("main.rs"))?,
        "let n = 1;"
    );
    Ok(())
}

#[tokio::test]
async fn final_patch_checks_the_pdf_of_an_included_turn_but_not_omitted_history() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-chat-review-")
        .tempdir()?;
    let (mut cx, mut chat, root) = patch_fixture(&dir)?;
    let path = dir.path().join("paper.pdf");
    let bytes = xtask::fixtures::paper_pdf();
    std::fs::write(&path, &bytes)?;
    let sha = Revision::of(&bytes);
    cx.papers.push(crate::desk::PaperInfo {
        id: PaperId::new(),
        title: "Paper".into(),
        key: "paper".into(),
        bibtex: String::new(),
        report: None,
        pdf: Some(path.clone()),
        sha: Some(sha),
        projects: vec![cx.project_id],
    });
    let pdf = Evidence {
        id: EvidenceId::new(),
        excerpt: "32 vectors".into(),
        verified: false,
        source: Source::Pdf {
            sha,
            page: 1,
            boxes: vec![Rect10000([0, 0, 10000, 10000])],
        },
    };
    let context = build_context(
        cx.project_id,
        &[Material::selection(cx.project_id, pdf)],
        "What is indexed?",
    )?;
    let previous = Arc::new(Exchange {
        context,
        label: "selected".into(),
        answer: "32 vectors".into(),
        action: None,
        private: None,
        details: Default::default(),
    });
    let prior_scope = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(previous, prior_scope, 0, Report::None, None, None),
    )?;

    answer_with_patch(&mut cx, &mut chat, root)?;
    let (sources, proposal) = stage_patch(&mut cx, &mut chat).await?;
    std::fs::write(&path, b"changed paper")?;
    let permit = cx.gate.decide(proposal, Decision::Approve)?.unwrap();
    assert!(matches!(
        sources.save(Sources::from_desk(&cx), permit),
        Err(DeskError::Conflict(_))
    ));
    let target = dir.path().join("project/main.rs");
    assert_eq!(std::fs::read_to_string(&target)?, "let n = 1;");

    chat.omit_history = true;
    answer_with_patch(&mut cx, &mut chat, root)?;
    let (sources, proposal) = stage_patch(&mut cx, &mut chat).await?;
    let permit = cx.gate.decide(proposal, Decision::Approve)?.unwrap();
    sources.save(Sources::from_desk(&cx), permit)?;
    assert_eq!(std::fs::read_to_string(target)?, "let n = 2;");
    Ok(())
}

#[test]
fn project_switch_cancels_work_and_forgets_agent_authority() {
    let workspace = WorkspaceId::new();
    let mut chat = Chat::default();
    chat.bind(workspace, ProjectId::new());
    chat.input.query = "private draft".into();
    let old_editor = chat.editor;
    let cancel = CancellationToken::new();
    let (tx, rx) = oneshot::channel();
    chat.worker = Some(Worker {
        cancel: cancel.clone(),
        rx,
    });
    chat.bind(workspace, ProjectId::new());
    assert!(cancel.is_cancelled());
    assert!(tx.send(Err(stale())).is_err());
    assert!(!chat.busy() && chat.input.query.is_empty());
    assert_ne!(chat.editor, old_editor);
}

#[tokio::test]
async fn project_chats_restore_only_the_matching_workspace_project_and_draft() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-chat-")
        .tempdir()?;
    let (mut cx, _, root) = patch_fixture(&dir)?;
    let mut panel = super::super::Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    let first = cx.project_id;
    let workspace = cx.workspace_id;
    let chat = &mut panel.chats.active;
    answer_with_patch(&mut cx, chat, root)?;
    offer_patch(&mut cx, chat).await?;
    let scope = chat.proposal.clone().unwrap();
    panel.chats.new_chat(&mut cx);
    assert!(
        !cx.queue
            .iter()
            .any(|msg| matches!(msg, Intent::ProposeChat { .. }))
    );
    assert!(panel.chat_sources(&scope).is_none());
    assert!(panel.chats.active.history.is_empty() && !panel.chats.active.busy());
    panel.receive(
        Intent::Ask {
            query: "unsent".into(),
            sources: vec![],
        },
        &mut cx,
    );
    panel.receive(
        Intent::Ask {
            query: "queued".into(),
            sources: vec![],
        },
        &mut cx,
    );
    panel.chats.active.allow_runs = true;
    let other = cx.add_project("Other project".into());
    cx.change_project(other);
    panel.receive(Intent::Changed, &mut cx);
    assert!(panel.chat_visible());
    assert!(panel.chats.recent.is_empty() && !panel.chats.active.has_draft());
    panel.chats.active.input.query = "other project".into();
    cx.change_project(first);
    panel.receive(Intent::Changed, &mut cx);
    assert_eq!(panel.chats.active.input.query, "unsent");
    assert_eq!(panel.chats.active.queued[0].input.query, "queued");
    assert!(!panel.chats.active.allow_runs && !panel.chats.active.busy());
    panel.chats.select(0, &mut cx);
    assert_eq!(panel.chats.active.history[0].answer, "Update [S1] per [S2]");
    assert!(panel.chat_sources(&scope).is_none());
    // Reuse a project ID deliberately; a project-only cache would disclose the first workspace.
    cx.workspace_id = WorkspaceId::new();
    panel.receive(Intent::Changed, &mut cx);
    assert!(panel.chats.recent.is_empty() && panel.chats.active.history.is_empty());
    assert!(!panel.chats.active.has_draft() && !panel.chats.active.busy());
    cx.workspace_id = workspace;
    panel.receive(Intent::Changed, &mut cx);
    assert_eq!(
        panel.chats.active.history[0].context.query,
        "follow the spec"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("project/main.rs"))?,
        "let n = 1;"
    );
    Ok(())
}

#[tokio::test]
async fn later_filter_changes_do_not_remove_approved_history_from_a_returning_turn() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-late-filter-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let id = cx.project_id;
    let message = |q| -> Result<Arc<Exchange>> {
        Ok(Arc::new(Exchange {
            context: build_context(id, &[], q)?,
            label: "Reader".into(),
            answer: "See prior discussion.".into(),
            action: None,
            private: None,
            details: Default::default(),
        }))
    };
    chat.history.push(message("First question")?);
    chat.input.search_pdfs = true;
    cx.focus.set_year("2025");
    let approved = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(
            message("Included prior question")?,
            approved,
            0,
            Report::None,
            None,
            None,
        ),
    )?;
    assert_eq!(chat.history[chat.first].context.query, "First question");
    cx.focus = Default::default();
    let approved = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(
            message("New filtered question")?,
            approved,
            2,
            Report::None,
            None,
            None,
        ),
    )?;
    assert_eq!(
        chat.history[chat.first].context.query,
        "New filtered question"
    );
    Ok(())
}

#[tokio::test]
async fn a_late_answer_stays_in_its_thread_and_switching_projects_cancels_work() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-chat-")
        .tempdir()?;
    let (mut cx, _, _) = patch_fixture(&dir)?;
    let ctx = egui::Context::default();
    let mut panel = super::super::Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    let scope = cx.scope();
    let (tx, rx) = oneshot::channel();
    panel.chats.active.input.query = "first".into();
    panel.chats.active.task = Some(scope.task_id);
    panel.chats.active.worker = Some(Worker {
        cancel: CancellationToken::new(),
        rx,
    });
    panel.chats.new_chat(&mut cx);
    panel.chats.active.input.query = "second".into();
    let answer = Exchange {
        context: build_context(cx.project_id, &[], "first")?,
        label: "selected".into(),
        answer: "first reply".into(),
        action: None,
        private: None,
        details: Default::default(),
    };
    assert!(
        tx.send(Ok(Event::Answered(
            Arc::new(answer),
            scope,
            0,
            Report::None,
            None,
            None
        )))
        .is_ok()
    );
    panel.chats.tick(&ctx, &mut cx);
    assert_eq!(panel.chats.active.input.query, "second");
    assert!(panel.chats.active.history.is_empty());
    panel.chats.select(0, &mut cx);
    assert_eq!(panel.chats.active.history[0].answer, "first reply");
    let (tx, rx) = oneshot::channel();
    let cancel = CancellationToken::new();
    panel.chats.active.task = Some(TaskId::new());
    panel.chats.active.worker = Some(Worker {
        cancel: cancel.clone(),
        rx,
    });
    panel.chats.new_chat(&mut cx);
    cx.leave_project();
    panel.receive(Intent::Changed, &mut cx);
    assert!(cancel.is_cancelled() && tx.send(Err(stale())).is_err());
    assert!(!panel.chat_visible() && panel.chats.recent.is_empty());
    Ok(())
}

#[tokio::test]
async fn project_sidebar_selects_a_project_and_switches_unsent_chats_without_sending() -> Result<()>
{
    let dir = tempfile::Builder::new()
        .prefix("rd-project-chat-")
        .tempdir()?;
    let (mut cx, _, _) = patch_fixture(&dir)?;
    let project = cx.project_id;
    cx.leave_project();
    cx.queue.clear();
    let mut panel = super::super::Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let click = |panel: &mut super::super::Panel, cx: &mut Desk, label: &str| {
        let mut pos = egui::Pos2::ZERO;
        for pressed in [None, Some(true), Some(false)] {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(218., 820.),
                )),
                ..Default::default()
            };
            if let Some(pressed) = pressed {
                input.events.push(egui::Event::PointerMoved(pos));
                input.events.push(egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let output = ctx.run_ui(input, |ui| panel.sidebar(ui, cx));
            let target = output.shapes.iter().find_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                (text.galley.text() == label)
                    .then(|| text.galley.rect.translate(text.pos.to_vec2()).center())
            });
            output.drop_without_applying_deltas();
            if pressed.is_none() {
                pos = target.unwrap_or_else(|| panic!("missing sidebar action: {label}"));
            }
        }
    };
    click(&mut panel, &mut cx, tr!("New project", "新建课题"));
    assert!(matches!(cx.queue.pop_front(), Some(Intent::NewProject)));
    panel.receive(Intent::NewProject, &mut cx);
    assert!(panel.creating.is_some());
    click(&mut panel, &mut cx, "Chat");
    assert!(matches!(cx.queue.pop_front(), Some(Intent::SwitchProject(id)) if id == project));
    assert!(!cx.has_project());
    cx.change_project(project);
    cx.queue.clear();
    panel.receive(Intent::Changed, &mut cx);
    cx.section = crate::ui::shell::Section::Projects;
    panel.receive(Intent::OpenAgentChat, &mut cx);
    panel.chats.active.input.query = "first draft".into();
    click(&mut panel, &mut cx, tr!("New chat", "新建会话"));
    assert!(panel.chat_visible() && panel.chats.active.input.query.is_empty());
    panel.chats.active.input.query = "second draft".into();
    click(&mut panel, &mut cx, "first draft");
    assert_eq!(panel.chats.active.input.query, "first draft");
    assert!(!panel.chats.active.busy() && cx.queue.is_empty());
    Ok(())
}

fn chat_visible_text(
    out: &egui::FullOutput,
    label: &str,
    screen: egui::Rect,
    min_y: f32,
) -> Option<egui::Rect> {
    out.shapes.iter().find_map(|shape| {
        let egui::Shape::Text(text) = &shape.shape else {
            return None;
        };
        let rect = text.galley.rect.translate(text.pos.to_vec2());
        (text.galley.text().contains(label)
            && rect.center().y > min_y
            && screen
                .intersect(shape.clip_rect)
                .expand(1.)
                .contains_rect(rect))
        .then_some(rect)
    })
}
fn chat_frame(
    ctx: &egui::Context,
    chat: &mut Chat,
    cx: &mut Desk,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ui| chat.show(ui, cx, ""),
    )
}
fn chat_settled(
    ctx: &egui::Context,
    chat: &mut Chat,
    cx: &mut Desk,
    size: egui::Vec2,
) -> egui::FullOutput {
    chat_frame(ctx, chat, cx, size, vec![]).drop_without_applying_deltas();
    chat_frame(ctx, chat, cx, size, vec![])
}
fn chat_click_at(
    ctx: &egui::Context,
    chat: &mut Chat,
    cx: &mut Desk,
    size: egui::Vec2,
    pos: egui::Pos2,
) {
    for pressed in [true, false] {
        chat_frame(
            ctx,
            chat,
            cx,
            size,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        )
        .drop_without_applying_deltas();
    }
}

#[tokio::test]
async fn choosing_knowledge_preserves_the_typed_question_and_never_sends_before_review()
-> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-source-starter-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    cx.queue.clear();
    chat.input.search_pdfs = true;
    chat.input.search_notes = true;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let size = egui::vec2(860., 760.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    chat.input.query = "Compare the paper and my note.".into();
    assert!(chat.input.search_pdfs && chat.input.search_notes && chat.queued.is_empty());
    let output = chat_settled(&ctx, &mut chat, &mut cx, size);
    let lookup = chat_visible_text(&output, icons::ARROW_UP, screen, 0.);
    output.drop_without_applying_deltas();
    let original = chat.input.query.clone();
    chat_click_at(
        &ctx,
        &mut chat,
        &mut cx,
        size,
        lookup.expect("primary action missing").center(),
    );
    // There is no vault in this fixture. A missing scope must not navigate or call a model.
    assert!(!chat.error.is_empty() && cx.queue.is_empty());
    assert_eq!(chat.input.query, original);
    assert!(chat.worker.is_none() && chat.pending.is_none() && chat.history.is_empty());
    Ok(())
}

async fn lookup_fixture() -> Result<(tempfile::TempDir, Desk, Chat, egui::Context)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-inline-search-")
        .tempdir()?;
    let vault = dir.path().join("vault");
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    for (folder, name, body) in [
        ("研究想法", "Width", "HNSW 搜索宽度 efSearch"),
        ("研究想法", "Graph", "HNSW 图结构 navigation"),
        ("研究概念", "Outside", "HNSW excluded definition"),
    ] {
        std::fs::create_dir_all(vault.join(folder))?;
        std::fs::write(
            vault.join(folder).join(format!("{name}.md")),
            format!("---\nproject: Lab\n---\n{body}"),
        )?;
    }
    cx.bind_vault(&vault)?;
    let project = cx.add_project("Lab".into());
    cx.change_project(project);
    let scan = rd_library::scan(&vault)?;
    for note in &scan.notes {
        cx.store.index(
            &crate::flow::library::project_note_search_scope(&cx.key()),
            &format!("note:{}", note.id),
            &scan.text[&note.path],
        )?;
    }
    cx.note_catalog = Some(Arc::new(rd_library::Catalog {
        notes: scan.notes,
        ..Default::default()
    }));
    cx.focus.section = Some("研究想法");
    cx.queue.clear();
    let mut chat = Chat::default();
    chat.bind(cx.workspace_id, project);
    chat.input.search_notes = true;
    chat.input.query = "HNSW".into();
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    Ok((dir, cx, chat, ctx))
}

async fn finish_lookup(ctx: &egui::Context, cx: &mut Desk, chat: &mut Chat) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while chat.worker.is_some() {
            chat.tick(ctx, cx);
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the local search did not finish");
}

#[tokio::test]
async fn local_results_stay_in_the_thread_and_only_chosen_text_reaches_the_model_request()
-> Result<()> {
    let (_dir, mut cx, mut chat, ctx) = lookup_fixture().await?;
    let size = egui::vec2(840., 740.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let button = chat_visible_text(&out, icons::ARROW_UP, screen, 0.).unwrap();
    out.drop_without_applying_deltas();
    chat_click_at(&ctx, &mut chat, &mut cx, size, button.center());
    finish_lookup(&ctx, &mut cx, &mut chat).await;
    assert!(chat.error.is_empty(), "{}", chat.error);
    assert_eq!(chat.input.query, "HNSW");
    assert!(chat.input.evidence.is_empty() && chat.pending.is_none() && chat.history.is_empty());
    assert!(
        cx.queue.is_empty(),
        "the project lookup must not enqueue any library navigation"
    );
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let only = chat_visible_text(&out, tr!("Only this", "只选这条"), screen, 0.)
        .expect("missing selection control");
    out.drop_without_applying_deltas();
    let Some(Intent::PairSource(request)) = cx.queue.pop_front() else {
        panic!("expected paired preview")
    };
    assert!(request.automatic && request.turn.is_some());
    let turn = cx.discussion_for(&ctx, request.turn.unwrap()).unwrap();
    assert_eq!(
        turn.origin,
        crate::flow::discussions::Origin::Project(chat.thread)
    );
    assert_eq!(turn.anchors.len(), 2);
    assert!(turn.anchors.iter().all(|a| !a.excerpt.contains("excluded")));
    let all = chat.reviewed_input(&cx)?.0;
    assert_eq!(all.evidence.len(), 2);
    chat_click_at(&ctx, &mut chat, &mut cx, size, only.center());
    let (chosen, plan) = chat.reviewed_input(&cx)?;
    assert_eq!(chosen.evidence.len(), 1);
    assert_eq!(chosen.evidence[0].source, request.source);
    assert!(matches!(plan, grounding::Plan::Selected(_)));
    let serialized_request = |input: &Choices| -> Result<String> {
        let context = Sources::from_desk(&cx).collect(
            &Default::default(),
            input,
            &[],
            &CancellationToken::new(),
        )?;
        let request = rd_research::model_request(&context, rd_research::Goal::Ask, false)?;
        Ok(serde_json::to_string(&request)?)
    };
    let before = serialized_request(&all)?;
    let after = serialized_request(&chosen)?;
    assert!(before.contains(&all.evidence[1].excerpt) && after.contains(&all.evidence[0].excerpt));
    assert!(!after.contains(&all.evidence[1].excerpt) && !after.contains("excluded"));
    assert!(after.len() < before.len());
    println!(
        "project HNSW fixture, exact same question; all vs one excerpt: {} -> {} serialized request bytes",
        before.len(),
        after.len()
    );
    chat.lookup(&ctx, &cx)?;
    finish_lookup(&ctx, &mut cx, &mut chat).await;
    let repeated = chat.reviewed_input(&cx)?.0;
    assert_eq!(
        repeated.evidence.len(),
        1,
        "refresh must not reselect excluded text"
    );
    assert_eq!(repeated.evidence[0].source, chosen.evidence[0].source);
    let Source::Text { file, sha, .. } = &request.source else {
        panic!("expected a Markdown result")
    };
    let links = cx.note_discussions(&ctx, file, *sha);
    assert_eq!(
        links.len(),
        1,
        "refresh must not manufacture a second answer"
    );
    assert_eq!(Some(links[0].id), request.turn);
    assert_eq!(chat.local.as_ref().unwrap().id, links[0].id);
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let show = chat_visible_text(&out, tr!("Selected only", "只看已选"), screen, 0.).unwrap();
    out.drop_without_applying_deltas();
    chat_click_at(&ctx, &mut chat, &mut cx, size, show.center());
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let reveal = chat_visible_text(&out, tr!("Show all", "显示全部"), screen, 0.).unwrap();
    let visible = chat_visible_text(&out, &chosen.evidence[0].excerpt, screen, 0.).is_some();
    let hidden = chat_visible_text(&out, &all.evidence[1].excerpt, screen, 0.).is_none();
    out.drop_without_applying_deltas();
    assert!(visible && hidden);
    chat_click_at(&ctx, &mut chat, &mut cx, size, reveal.center());
    assert_eq!(chat.reviewed_input(&cx)?.0.evidence.len(), 1);
    chat.seed("Next".into(), vec![]);
    chat.open_next();
    assert!(chat.local.is_none());
    chat.open_next();
    assert_eq!(chat.reviewed_input(&cx)?.0.evidence.len(), 1);
    chat.input.query.push_str(" changed");
    assert!(chat.reviewed_input(&cx).is_err());
    chat.input.query = "HNSW".into();
    cx.focus.section = Some("研究概念");
    assert!(chat.reviewed_input(&cx).is_err());
    assert_eq!(chat.input.query, "HNSW");
    Ok(())
}

#[tokio::test]
async fn cancelling_or_retargeting_local_results_never_arms_an_automatic_search() -> Result<()> {
    let (dir, mut cx, mut chat, ctx) = lookup_fixture().await?;
    chat.lookup(&ctx, &cx)?;
    chat.revoke_pending(&mut cx);
    assert!(chat.worker.is_none() && chat.task.is_none() && chat.reviewed_input(&cx).is_err());
    chat.lookup(&ctx, &cx)?;
    cx.focus.section = None;
    finish_lookup(&ctx, &mut cx, &mut chat).await;
    assert!(!chat.error.is_empty() && chat.reviewed_input(&cx).is_err() && cx.queue.is_empty());
    chat.input.query = "unmatched4567".into();
    chat.lookup(&ctx, &cx)?;
    finish_lookup(&ctx, &mut cx, &mut chat).await;
    assert!(chat.reviewed_input(&cx).is_err());
    chat.input.query = "HNSW".into();
    cx.focus.section = Some("研究想法");
    chat.lookup(&ctx, &cx)?;
    finish_lookup(&ctx, &mut cx, &mut chat).await;
    let size = egui::vec2(690., 660.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let clear = chat_visible_text(&out, tr!("Deselect all", "取消全选"), screen, 0.).unwrap();
    out.drop_without_applying_deltas();
    chat_click_at(&ctx, &mut chat, &mut cx, size, clear.center());
    assert!(chat.reviewed_input(&cx).is_err());
    chat.lookup(&ctx, &cx)?;
    finish_lookup(&ctx, &mut cx, &mut chat).await;
    assert!(
        chat.reviewed_input(&cx).is_err(),
        "a repeated query must not silently check every hit"
    );
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let restore = chat_visible_text(&out, tr!("Select all", "全选"), screen, 0.).unwrap();
    out.drop_without_applying_deltas();
    chat_click_at(&ctx, &mut chat, &mut cx, size, restore.center());
    let (input, _) = chat.reviewed_input(&cx)?;
    assert_eq!(input.evidence.len(), 2);
    std::fs::write(
        dir.path().join("vault/研究想法/Width.md"),
        "changed on disk",
    )?;
    assert!(Sources::from_desk(&cx).verify(&input.evidence).is_err());
    cx.note_catalog = Some(Arc::new(rd_library::Catalog::default()));
    cx.queue.clear();
    let out = chat_settled(&ctx, &mut chat, &mut cx, size);
    let hidden = [
        "efSearch",
        "navigation",
        "E1 ·",
        tr!("Only this", "只选这条"),
    ]
    .iter()
    .all(|text| chat_visible_text(&out, text, screen, 0.).is_none());
    out.drop_without_applying_deltas();
    assert!(hidden && chat.reviewed_input(&cx).is_err() && cx.queue.is_empty());
    let mut threads = Threads {
        active: chat,
        ..Default::default()
    };
    threads.new_chat(&mut cx);
    assert!(threads.active.local.is_none());
    threads.select(0, &mut cx);
    assert!(threads.active.local.is_some());
    threads.active.bind(cx.workspace_id, ProjectId::new());
    assert!(threads.active.local.is_none());
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn first_question_centers_on_desktop_and_stays_docked_in_a_narrow_chat() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-chat-empty-send-")
        .tempdir()?;
    let (mut cx, mut chat, _root) = patch_fixture(&dir)?;
    cx.queue.clear();
    chat.input.query.clear();
    chat.input.papers.clear();
    chat.allow_runs = false;
    let paper_id = rd_core::PaperId::new();
    let paper_title = "Efficient and robust approximate nearest neighbor search";
    cx.papers.push(crate::desk::PaperInfo {
        id: paper_id,
        title: paper_title.into(),
        key: "1603.09320".into(),
        bibtex: String::new(),
        report: None,
        pdf: None,
        sha: None,
        projects: vec![cx.project_id],
    });
    let arrow = icons::ARROW_UP;
    for width in [344., 1180.] {
        let size = egui::vec2(width, 760.);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let output = chat_settled(&ctx, &mut chat, &mut cx, size);
        let send = chat_visible_text(&output, arrow, screen, screen.top());
        let heading = chat_visible_text(
            &output,
            tr!("What should we explore?", "这次想研究什么？"),
            screen,
            screen.top(),
        );
        for label in [
            tr!("Define the problem", "明确问题"),
            tr!("Set up baselines", "确定基线"),
            tr!("Improve design", "优化方案"),
            tr!("Agents & skills", "Agent 与技能"),
            tr!("Proposals", "提案模式"),
        ] {
            assert!(
                chat_visible_text(&output, label, screen, 0.).is_none(),
                "{label}"
            );
        }
        output.drop_without_applying_deltas();
        let send = send.expect("send action clipped");
        assert!(
            chat.history.is_empty()
                && chat.worker.is_none()
                && chat.input.query.is_empty()
                && cx.queue.is_empty()
        );
        if width < 400. {
            assert!(send.center().y > screen.height() * 0.75);
        } else {
            assert!(heading.expect("title clipped").bottom() < send.top());
            chat.input.query = "Which claim is supported by this paper?".into();
            let output = chat_settled(&ctx, &mut chat, &mut cx, size);
            let draft = chat_visible_text(&output, &chat.input.query, screen, screen.top());
            let ready = chat_visible_text(&output, arrow, screen, screen.top());
            output.drop_without_applying_deltas();
            let draft = draft.expect("the question stays in view");
            let ready = ready.expect("send action hidden by the question");
            assert!(
                draft.bottom() < ready.top() && (ready.center().y - send.center().y).abs() < 40.
            );
            assert!(
                chat.input.papers.is_empty()
                    && !chat.allow_runs
                    && !chat.busy()
                    && cx.queue.is_empty()
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn long_narrow_draft_keeps_arrow_send_glyph_inside_the_clip() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-chat-long-draft-")
        .tempdir()?;
    let (mut cx, mut chat, _root) = patch_fixture(&dir)?;
    cx.queue.clear();
    chat.allow_runs = false;
    chat.input.query =
        "Plan reproduction of Attention Is All You Need using its method and evidence. ".repeat(30);
    let draft = chat.input.query.clone();
    let arrow = icons::ARROW_UP;
    let size = egui::vec2(344., 760.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let output = chat_settled(&ctx, &mut chat, &mut cx, size);
    let send = chat_visible_text(&output, arrow, screen, screen.top());
    output.drop_without_applying_deltas();
    let send = send.expect("send glyph must stay inside the clip with a long narrow draft");
    assert!(
        screen.contains_rect(send),
        "send glyph must not overflow the narrow frame"
    );
    assert_eq!(chat.input.query, draft);
    assert!(
        chat.worker.is_none()
            && chat.proposal.is_none()
            && cx.queue.is_empty()
            && !chat.allow_runs
            && !chat.busy()
    );
    Ok(())
}
#[tokio::test]
async fn long_chat_history_does_not_push_the_draft_or_review_action_off_screen() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-chat-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    cx.queue.clear();
    chat.input.query = "Unsent draft".into();
    chat.history.push(Arc::new(Exchange {
        context: build_context(cx.project_id, &[], "Explain the method")?,
        answer: "Long answer · 论文中的证据\n".repeat(90),
        label: "selected".into(),
        action: None,
        private: None,
        details: Default::default(),
    }));
    for size in [egui::vec2(344., 350.), egui::vec2(1240., 770.)] {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let render = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(render(), |ui| chat.show(ui, &mut cx, ""))
            .drop_without_applying_deltas();
        let output = ctx.run_ui(render(), |ui| chat.show(ui, &mut cx, ""));
        let visible = |label: &str| {
            output.shapes.iter().find_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                (text.galley.text() == label
                    && screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(rect))
                .then_some(rect)
            })
        };
        let draft = visible("Unsent draft");
        let review = visible(icons::ARROW_UP);
        output.drop_without_applying_deltas();
        let draft = draft.expect("draft outside the viewport");
        let review = review.expect("review action outside the viewport");
        assert!(draft.bottom() < review.top() && review.top() > screen.center().y);
    }
    assert_eq!(chat.input.query, "Unsent draft");
    assert!(cx.queue.is_empty() && !chat.busy());
    Ok(())
}

#[test]
fn model_text_and_read_only_sources_never_offer_edits() {
    let project = ProjectId::new();
    let sha = Revision::of(b"old");
    let e = Evidence {
        id: EvidenceId::new(),
        verified: false,
        excerpt: "old".into(),
        source: Source::Text {
            file: FileRef {
                root: RootId::new(),
                path: RelPath::new("main.rs").unwrap(),
            },
            sha,
            lines: LineSpan { start: 1, end: 1 },
        },
    };
    let raw = serde_json::json!({"text":"Edit [S1]", "sources":["S1"], "action":{
        "type":"replace", "file":"S1", "base":sha, "original":"old", "replacement":"new"
    }})
    .to_string();
    let read = build_context(project, &[Material::selection(project, e.clone())], "edit").unwrap();
    let edit = build_context(project, &[Material::editable(project, e)], "edit").unwrap();
    assert!(agent::decode(&read, true, raw.clone()).unwrap().1.is_none());
    assert!(
        agent::decode(&edit, false, raw.clone())
            .unwrap()
            .1
            .is_none()
    );
    assert!(agent::decode(&edit, true, raw.clone()).unwrap().1.is_some());
    assert!(
        agent::decode(&edit, true, raw.replace("S1", "S2"))
            .unwrap()
            .1
            .is_none()
    );
}

#[tokio::test]
async fn natural_experiment_drafting_uses_the_real_proposal_preview_not_manuscript_mode()
-> Result<()> {
    use crate::flow::models::{self, Operation, Outcome, Service};
    let dir = tempfile::Builder::new().prefix("rd-intent-").tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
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
    chat.route = Route::Api(Some(crate::flow::models::ModelRoute {
        provider_id: service.id,
        model_id: "reader".into(),
    }));
    models::run(
        Some(engine.clone()),
        Operation::Save(service),
        Default::default(),
        |_| {},
    )
    .await?;
    cx.engine = Some(engine);
    for (query, experiment) in [("请起草一份实验方案", true), ("请起草一段实验结果", false)]
    {
        chat.input.query = query.into();
        let target = chat.route.target_for_draft(&cx, &chat.input)?;
        chat.prepare(&egui::Context::default(), &cx, target);
        let mut worker = chat.worker.take().unwrap();
        let Event::Prepared(plan, _) = (&mut worker.rx).await.unwrap()? else {
            panic!("wrong dispatch")
        };
        let Effect::Send(send) = plan.review.effect() else {
            panic!("expected preview")
        };
        let request = &send.requests[0];
        assert_eq!(
            request
                .system
                .as_deref()
                .unwrap()
                .contains(rd_research::EXPERIMENT_GUIDE),
            experiment
        );
        assert_eq!(chat.preparing_writing, !experiment);
        assert_eq!(plan.methods().review_text(request), Some(query));
        assert!(chat.proposal.is_none() && chat.history.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn rejected_experiment_handoff_preserves_the_proposal_and_unrelated_assistant_draft()
-> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-offer-").tempdir()?;
    let (mut cx, _, _) = patch_fixture(&dir)?;
    let mut panel = super::super::Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    let mut lab = crate::ui::lab::Panel::default();
    let scope = cx.scope();
    let query = "Keep this study design";
    panel.choices.query = query.into();
    panel.chats.active.proposal = Some(scope.clone());
    let intent = Intent::NewExperiment {
        from: crate::desk::ExperimentFrom::Chat(scope.clone()),
        hypothesis: "Compare".into(),
        protocol: None,
        program: None,
        args: vec![],
    };
    panel
        .chats
        .active
        .apply(&mut cx, Event::Review(Box::new(intent.clone())))?;
    assert!(panel.chats.active.submitting(&cx));
    assert!(panel.offer_experiment(&mut cx, &mut lab, intent).is_err());
    assert_eq!(panel.chats.active.proposal, Some(scope));
    panel.revoke_chat_approval(&mut cx);
    assert!(
        !cx.queue
            .iter()
            .any(|m| matches!(m, Intent::NewExperiment { .. }))
    );
    assert_eq!(panel.choices.query, query);
    assert!(lab.research_runs().is_empty() && !lab.busy());
    Ok(())
}

#[tokio::test]
async fn returning_from_another_vault_restores_only_the_matching_drafts_and_no_grants() -> Result<()>
{
    let dir = tempfile::Builder::new().prefix("rd-park-").tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("app"))?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("First".into());
    cx.change_project(project);
    let workspace = cx.workspace_id;
    let mut panel = super::super::Panel::default();
    panel.receive(Intent::Changed, &mut cx);
    panel.choices.query = "Question preserved".into();
    let mut range = Range::new(FileRef {
        root: cx.vault_id,
        path: RelPath::new("paper.md")?,
    });
    range.editable = true;
    panel.choices.files.push(range);
    panel.allow_run = true;
    panel
        .chats
        .active
        .seed("Continue the thread".into(), vec![]);
    panel.chats.active.allow_runs = true;
    panel.edit_subject(&mut cx, chronicle::Kind::Question, "Unfinished revision");
    let vault = dir.path().join("other");
    std::fs::create_dir(&vault)?;
    cx.bind_vault(&vault)?;
    panel.detach_workspace(&mut cx);
    panel.receive(Intent::Changed, &mut cx);
    assert_ne!(workspace, cx.workspace_id);
    assert!(panel.choices.query.is_empty() && panel.chats.active.input.query.is_empty());
    assert!(panel.documents.take_editor().is_none());
    cx.use_standalone()?;
    panel.detach_workspace(&mut cx);
    panel.receive(Intent::Changed, &mut cx);
    assert_eq!(workspace, cx.workspace_id);
    assert_eq!(project, cx.project_id);
    assert_eq!(panel.choices.query, "Question preserved");
    assert_eq!(panel.chats.active.input.query, "Continue the thread");
    assert!(!panel.choices.files[0].editable && !panel.allow_run && !panel.chats.active.allow_runs);
    assert!(panel.documents.take_editor().is_some());
    Ok(())
}

#[test]
fn experiment_suggestions_require_a_separate_local_program_choice() {
    let context = build_context(ProjectId::new(), &[], "experiment").unwrap();
    let raw = r#"{"text":"Check quality","sources":[],"action":{"type":"experiment","parent":null,"variable":"seed","program":"cmd.exe","argv":["/c","echo 1"]}}"#;
    let (_, action, _) = agent::decode(&context, true, raw.into()).unwrap();
    let intent = agent::experiment(
        &context,
        "Check quality",
        &action.unwrap(),
        crate::desk::ExperimentFrom::Task(TaskId::new()),
    )
    .unwrap();
    assert!(matches!(
        intent,
        Intent::NewExperiment { program: None, .. }
    ));
}

fn trail_papers(cx: &mut Desk) -> (PaperId, PaperId) {
    let (a, b) = (PaperId::new(), PaperId::new());
    for (id, title, key, bytes) in [
        (a, "Alpha paper", "Alpha", &b"alpha"[..]),
        (b, "Beta paper", "Beta", &b"beta"[..]),
    ] {
        cx.papers.push(crate::desk::PaperInfo {
            id,
            title: title.into(),
            key: key.into(),
            bibtex: String::new(),
            report: None,
            pdf: None,
            sha: Some(Revision::of(bytes)),
            projects: vec![cx.project_id],
        });
    }
    (a, b)
}

fn trail_snapshot_for(
    cx: &Desk,
    a: PaperId,
    b: PaperId,
) -> Result<(agent::TrailSnapshot, rd_research::Context)> {
    let mut context = build_context(
        cx.project_id,
        &[],
        "How did graph search evolve across these papers?",
    )?;
    context.papers = vec![
        ("Alpha".into(), "Alpha paper".into()),
        ("Beta".into(), "Beta paper".into()),
    ];
    let snapshot = agent::capture_trail(
        cx,
        &[a, b],
        &crate::flow::library::references::References::default(),
        &context,
    )
    .expect("frozen snapshot");
    Ok((snapshot, context))
}

fn trail_exchange(context: rd_research::Context) -> Arc<Exchange> {
    Arc::new(Exchange {
        context,
        label: "Model".into(),
        answer: "Extension: Alpha reuses the graph layer and changes edge selection [P1] [P2]"
            .into(),
        action: None,
        private: None,
        details: Default::default(),
    })
}

#[tokio::test(flavor = "current_thread")]
async fn requested_reply_auto_opens_its_frozen_trail_and_reopens_by_action() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-trail-ui-").tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let (a, b) = trail_papers(&mut cx);
    let (snapshot, context) = trail_snapshot_for(&cx, a, b)?;
    chat.sending_trail = Some(snapshot);
    let approved = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(
            trail_exchange(context),
            approved,
            0,
            Report::None,
            None,
            None,
        ),
    )?;
    assert!(
        chat.trail.is_open(),
        "requested evolution opens its trail once"
    );
    let mark = &chat.turns[&0];
    assert!(mark.trail.is_some());
    assert_eq!(mark.trail_edges.len(), 1);
    assert_eq!((mark.trail_edges[0].from, mark.trail_edges[0].to), (a, b));
    assert_eq!(
        mark.trail_edges[0].kind,
        crate::flow::trail::Kind::Extension
    );
    chat.trail.close();
    assert!(!chat.trail.is_open());
    assert!(
        chat.reopen_trail(&mut cx, 0),
        "per-reply action reopens the same frozen trail"
    );
    assert!(chat.trail.is_open());
    chat.revoke_pending(&mut cx);
    assert!(
        !chat.trail.is_open(),
        "leaving the chat closes the trail safely"
    );
    assert!(chat.reopen_trail(&mut cx, 0));
    chat.bind(WorkspaceId::new(), ProjectId::new());
    assert!(
        !chat.trail.is_open() && chat.turns.is_empty(),
        "a scope switch drops the whole pane"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn trail_never_steals_a_paired_source_and_drift_or_cancel_drop_it() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-trail-ui-guard-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let (a, b) = trail_papers(&mut cx);
    let (snapshot, context) = trail_snapshot_for(&cx, a, b)?;
    cx.paired = Some((
        None,
        Source::Pdf {
            sha: Revision::of(b"alpha"),
            page: 1,
            boxes: vec![Rect10000([10, 10, 800, 65])],
        },
        String::new(),
    ));
    chat.sending_trail = Some(snapshot.clone());
    let approved = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(
            trail_exchange(context),
            approved,
            0,
            Report::None,
            None,
            None,
        ),
    )?;
    assert!(
        !chat.trail.is_open(),
        "a user-controlled source split is never stolen"
    );
    assert_eq!(
        chat.turns[&0].trail_edges.len(),
        1,
        "the trail stays available to reopen"
    );
    assert!(
        chat.reopen_trail(&mut cx, 0),
        "explicit reopen is the user's choice"
    );
    assert!(chat.trail.is_open());
    // Authority drift: losing project membership blocks reopening, and a
    // trail already on screen closes on the next showing.
    chat.trail.close();
    cx.papers
        .iter_mut()
        .find(|p| p.id == a)
        .expect("alpha row")
        .projects
        .clear();
    assert!(
        !chat.reopen_trail(&mut cx, 0),
        "membership loss blocks reopening"
    );
    cx.papers
        .iter_mut()
        .find(|p| p.id == a)
        .expect("alpha row")
        .projects
        .push(cx.project_id);
    assert!(chat.reopen_trail(&mut cx, 0));
    cx.papers
        .iter_mut()
        .find(|p| p.id == a)
        .expect("alpha row")
        .title = "Retitled".into();
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    chat_settled(&ctx, &mut chat, &mut cx, egui::vec2(1000., 800.)).drop_without_applying_deltas();
    assert!(
        !chat.trail.is_open(),
        "showing rechecks authority and closes on drift"
    );

    let dir2 = tempfile::Builder::new()
        .prefix("rd-trail-ui-drift-")
        .tempdir()?;
    let (mut cx2, mut chat2, _) = patch_fixture(&dir2)?;
    let (a2, b2) = trail_papers(&mut cx2);
    let (snapshot2, mut context2) = trail_snapshot_for(&cx2, a2, b2)?;
    context2.papers[0].1 = "Changed after approval".into();
    chat2.sending_trail = Some(snapshot2.clone());
    let approved2 = cx2.scope();
    chat2.apply(
        &mut cx2,
        Event::Answered(
            trail_exchange(context2),
            approved2,
            0,
            Report::None,
            None,
            None,
        ),
    )?;
    assert!(!chat2.trail.is_open());
    assert!(
        chat2.turns[&0].trail.is_none() && chat2.turns[&0].trail_edges.is_empty(),
        "drifted frozen titles drop the trail"
    );
    chat2.sending_trail = Some(snapshot2);
    chat2.stop(&cx2);
    assert!(
        chat2.sending_trail.is_none(),
        "stopping clears the in-flight snapshot"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn trace_evolution_queues_scoped_papers_without_touching_the_draft() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-trail-queue-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let (a, b) = trail_papers(&mut cx);
    chat.input.query = "keep my draft".into();
    chat.trace_evolution(&cx);
    assert_eq!(
        chat.input.query, "keep my draft",
        "the existing draft is untouched"
    );
    assert_eq!(chat.queued.len(), 1);
    assert_eq!(chat.queued[0].input.papers, [a, b]);
    let expected = agent::evolution_scope(&cx, &Choices::default())?.1;
    assert_eq!(chat.queued[0].input.query, expected);
    chat.trace_evolution(&cx);
    assert_eq!(chat.queued.len(), 1, "the same prompt is not queued twice");
    chat.open_next();
    assert_eq!(chat.input.query, expected);
    assert_eq!(chat.input.papers, [a, b]);
    assert!(
        chat.worker.is_none() && chat.pending.is_none() && chat.proposal.is_none(),
        "nothing is sent or granted"
    );
    chat.open_next();
    assert_eq!(
        chat.input.query, "keep my draft",
        "the parked draft comes back intact"
    );
    assert!(chat.input.papers.is_empty());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn trail_unsaved_interpretation_survives_view_buttons_and_a_temporary_project_filter()
-> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-trail-held-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let (a, b) = trail_papers(&mut cx);
    let (snapshot, context) = trail_snapshot_for(&cx, a, b)?;
    chat.sending_trail = Some(snapshot);
    let scope = cx.scope();
    chat.apply(
        &mut cx,
        Event::Answered(trail_exchange(context), scope, 0, Report::None, None, None),
    )?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let size = egui::vec2(1450., 1400.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let press = |chat: &mut Chat, cx: &mut Desk, label: &str| {
        let frame = chat_settled(&ctx, chat, cx, size);
        let pos = chat_visible_text(&frame, label, screen, 0.)
            .unwrap_or_else(|| panic!("missing {label}"))
            .center();
        frame.drop_without_applying_deltas();
        chat_click_at(&ctx, chat, cx, size, pos);
    };
    press(&mut chat, &mut cx, "Exclude");
    press(&mut chat, &mut cx, "Edit interpretation");
    press(
        &mut chat,
        &mut cx,
        "Your interpretation or correction (not source evidence)",
    );
    chat_frame(
        &ctx,
        &mut chat,
        &mut cx,
        size,
        vec![egui::Event::Text("Look for a counterexample".into())],
    )
    .drop_without_applying_deltas();
    press(&mut chat, &mut cx, "Direction preview");
    press(&mut chat, &mut cx, "Edit focus");
    press(&mut chat, &mut cx, "Keep edit in preview");
    cx.focus.set_year("2030");
    let hidden = chat_settled(&ctx, &mut chat, &mut cx, size);
    assert!(!chat.trail.is_open());
    assert!(
        chat_visible_text(
            &hidden,
            "Your interpretation: Look for a counterexample",
            screen,
            0.
        )
        .is_none()
    );
    assert!(chat_visible_text(&hidden, "Apply to AI Research", screen, 0.).is_none());
    hidden.drop_without_applying_deltas();
    cx.focus.set_year("");
    let restored = chat_settled(&ctx, &mut chat, &mut cx, size);
    assert!(chat.trail.is_open());
    assert!(
        chat_visible_text(
            &restored,
            "Your interpretation: Look for a counterexample",
            screen,
            0.
        )
        .is_some()
    );
    assert!(
        chat_visible_text(
            &restored,
            "Saved: Not in saved direction · Preview: Excluded",
            screen,
            0.
        )
        .is_some()
    );
    restored.drop_without_applying_deltas();
    assert!(crate::flow::research::direction::load(&cx)?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn trail_project_direction_opens_without_any_conversation_or_model() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-direction-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let size = egui::vec2(1100., 800.);
    let output = chat_settled(&ctx, &mut chat, &mut cx, size);
    let pos = chat_visible_text(
        &output,
        tr!("Research direction", "研究方向"),
        egui::Rect::from_min_size(egui::Pos2::ZERO, size),
        0.,
    )
    .expect("current project direction")
    .center();
    output.drop_without_applying_deltas();
    chat_click_at(&ctx, &mut chat, &mut cx, size, pos);
    chat_settled(&ctx, &mut chat, &mut cx, size).drop_without_applying_deltas();
    assert!(chat.trail.is_open() && chat.trail.current_view());
    assert!(chat.history.is_empty() && chat.worker.is_none() && chat.pending.is_none());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn paper_trail_action_reopens_the_turn_trail_in_the_transcript() -> Result<()> {
    use crate::flow::trail::{Basis, Edge, Kind};
    let dir = tempfile::Builder::new()
        .prefix("rd-trail-button-")
        .tempdir()?;
    let (mut cx, mut chat, _) = patch_fixture(&dir)?;
    let (a, b) = trail_papers(&mut cx);
    let (snapshot, context) = trail_snapshot_for(&cx, a, b)?;
    chat.history.push(trail_exchange(context));
    chat.turns.insert(
        0,
        TurnMark {
            id: TaskId::new(),
            portable: true,
            manuscript: false,
            archived: vec![],
            branch: None,
            trail: Some(snapshot),
            steward: None,
            trail_edges: vec![Edge {
                from: a,
                to: b,
                kind: Kind::Extension,
                reason: "Alpha reuses the graph layer and changes edge selection".into(),
                basis: Basis::Record,
            }],
        },
    );
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let size = egui::vec2(1000., 800.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let label = tr!("Paper trail", "论文轨迹");
    let output = chat_settled(&ctx, &mut chat, &mut cx, size);
    let action = chat_visible_text(&output, &label, screen, 0.);
    output.drop_without_applying_deltas();
    assert!(!chat.trail.is_open());
    chat_click_at(
        &ctx,
        &mut chat,
        &mut cx,
        size,
        action.expect("Paper trail action missing").center(),
    );
    assert!(
        chat.trail.is_open(),
        "clicking the reply action reopens its trail"
    );

    // Narrowing the presentation filter after the accepted reply must refuse
    // the reopen visibly, without sending anything or changing the scope.
    chat.trail.close();
    cx.focus.set_year("2025");
    let (summary, binding, query, papers) = (
        cx.focus.summary(),
        chat.binding,
        chat.input.query.clone(),
        chat.input.papers.clone(),
    );
    let output = chat_settled(&ctx, &mut chat, &mut cx, size);
    let action = chat_visible_text(&output, &label, screen, 0.);
    output.drop_without_applying_deltas();
    // Desk::new seeds a normal lifecycle Intent::Changed (see patch_fixture);
    // drain it so only intents caused by this click remain.
    cx.queue.clear();
    chat_click_at(
        &ctx,
        &mut chat,
        &mut cx,
        size,
        action.expect("Paper trail action missing").center(),
    );
    assert!(!chat.trail.is_open(), "out-of-scope papers are not shown");
    assert_eq!(
        chat.error,
        tr!(
            "These papers no longer match the current project or filter. Check your sources.",
            "这些论文已不符合当前课题或筛选范围，请检查所选资料。"
        ),
        "the refusal is explained instead of silently ignored"
    );
    assert_eq!(cx.focus.summary(), summary, "the filter scope is unchanged");
    assert_eq!(chat.binding, binding, "the project binding is unchanged");
    assert_eq!(chat.input.query, query);
    assert_eq!(chat.input.papers, papers);
    assert!(
        cx.queue
            .iter()
            .all(|intent| matches!(intent, Intent::Changed)),
        "nothing is sent; only lifecycle Changed may queue: {:?}",
        cx.queue
    );
    assert!(
        chat.worker.is_none() && chat.pending.is_none() && chat.proposal.is_none(),
        "nothing is sent"
    );
    // Clearing the narrowing makes the same frozen trail available again.
    cx.focus.set_year("");
    let output = chat_settled(&ctx, &mut chat, &mut cx, size);
    let action = chat_visible_text(&output, &label, screen, 0.);
    output.drop_without_applying_deltas();
    chat_click_at(
        &ctx,
        &mut chat,
        &mut cx,
        size,
        action.expect("Paper trail action missing").center(),
    );
    assert!(
        chat.trail.is_open(),
        "the refusal did not consume the frozen trail"
    );
    Ok(())
}
