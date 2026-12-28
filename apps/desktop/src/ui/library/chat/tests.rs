use super::*;
use rd_library::Catalog;

fn fixture() -> Result<(tempfile::TempDir, Desk, Context)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-chat-tests-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    Ok((dir, cx, Context::default()))
}

fn test_paper(title: &str, arxiv: &str, venue: &str, doi: &str) -> Paper {
    Paper {
        id: PaperId::new(),
        meta: Candidate {
            title: title.to_owned(),
            authors: "Test Author".to_owned(),
            arxiv: arxiv.to_owned(),
            doi: doi.to_owned(),
            venue: venue.to_owned(),
            year: "2024".to_owned(),
            ..Default::default()
        },
        tags: vec!["topic".to_owned()],
        folders: vec!["Inbox".to_owned()],
        ..Default::default()
    }
}

fn panel_with(papers: Vec<Paper>) -> Panel {
    let mut panel = Panel::default();
    panel.catalog_ready = true;
    panel.query_sent = Some(panel.view.query.clone());
    panel.rows = papers
        .iter()
        .enumerate()
        .map(|(index, paper)| (paper.id, index))
        .collect();
    panel.catalog = Arc::new(Catalog {
        papers,
        ..Default::default()
    });
    panel
}

fn verify_panel() -> (Panel, PaperId, PaperId) {
    let preprint = test_paper("Preprint study", "2401.00001", "arXiv", "");
    let published = test_paper(
        "Published study",
        "",
        "Journal of Testing",
        "10.1000/testing.1",
    );
    let preprint_id = preprint.id;
    let published_id = published.id;
    let mut panel = panel_with(vec![preprint, published]);
    panel.selection.insert(preprint_id);
    panel.selection.insert(published_id);
    (panel, preprint_id, published_id)
}

fn submit_verify(panel: &mut Panel, cx: &Desk, ctx: &Context) {
    panel.chat.query = "/verify".to_owned();
    panel.chat.range = Range::Selection;
    let mut chat = std::mem::take(&mut panel.chat);
    let submitted = chat.submit(panel, cx, ctx);
    panel.chat = chat;
    submitted.expect("submitting /verify should create a preview round");
}

fn scope_ids(panel: &Panel, range: Range) -> Vec<PaperId> {
    panel
        .scope_papers(range)
        .expect("scope should resolve against the ready catalog")
        .iter()
        .map(|snapshot| snapshot.id)
        .collect()
}

#[tokio::test]
async fn graph_report_comparison_uses_both_named_notes_not_the_unrelated_table_selection()
-> Result<()> {
    let (dir, mut cx, ctx) = fixture()?;
    let vault = dir.path().join("records");
    let reports = vault.join("论文精读");
    std::fs::create_dir_all(&reports)?;
    for name in ["Oak", "Birch"] {
        std::fs::write(
            reports.join(format!("{name}.md")),
            format!("---\ntitle: {name}\n---\n{name} builds an index."),
        )?;
    }
    cx.bind_vault(&vault)?;
    default_chat_model(&mut cx).await?;
    let notes = rd_library::scan(&vault)?.notes;
    let mut papers = vec![test_paper("Unrelated", "", "", "")];
    for n in &notes {
        let mut p = test_paper(&n.title, "", "", "");
        p.reports.push(n.id);
        papers.push(p);
    }
    let mut panel = panel_with(papers);
    Arc::make_mut(&mut panel.catalog).notes = notes;
    cx.note_catalog = Some(panel.catalog.clone());
    panel.selection.insert(panel.catalog.papers[0].id);
    let ids = [panel.catalog.papers[1].id, panel.catalog.papers[2].id];
    panel.discuss_graph(&mut cx, &ids);
    let mut chat = std::mem::take(&mut panel.chat);
    chat.query = "How are these papers related?".into();
    chat.submit(&panel, &cx, &ctx)?;
    let round = chat.round.as_mut().unwrap();
    assert!(round.grant.is_none());
    let result = (&mut round.worker.as_mut().unwrap().result)
        .await
        .unwrap()?;
    let Step::Ranked(pick, batches) = result else {
        panic!("expected a named pair")
    };
    assert!(pick.papers.is_empty());
    assert_eq!(pick.evidence.len(), 2);
    for name in ["Oak", "Birch"] {
        assert!(pick.evidence.iter().any(|p| p.text.starts_with(name)));
    }
    let rd_core::Effect::Send(plan) = &batches[0].effect else {
        panic!("expected a model preview")
    };
    assert!(
        !plan.requests[0]
            .messages
            .last()
            .unwrap()
            .content
            .contains("Unrelated")
    );
    Ok(())
}

#[tokio::test]
async fn network_comparison_binds_both_papers_without_stealing_a_draft_or_starting_a_request()
-> Result<()> {
    let (_dir, mut cx, _) = fixture()?;
    let mut panel = panel_with(vec![
        test_paper("Alpha", "", "", ""),
        test_paper("Beta", "", "", ""),
        test_paper("Gamma", "", "", ""),
    ]);
    for p in &panel.catalog.papers {
        cx.papers.push(crate::desk::PaperInfo {
            id: p.id,
            title: p.meta.title.clone(),
            key: p.meta.title.clone(),
            pdf: None,
            report: None,
            bibtex: String::new(),
            projects: vec![],
            sha: None,
        });
    }
    let ids = [cx.papers[1].id, cx.papers[0].id];
    let unrelated = cx.papers[2].id;
    panel.selection.insert(unrelated);
    panel.page = super::super::Page::Map;
    panel.chat.query = "Already editing a question".into();
    panel.discuss_graph(&mut cx, &ids);
    assert_eq!(panel.recent_chats[0].query, "Already editing a question");
    assert!(panel.page == super::super::Page::Map && panel.chat.open);
    assert_eq!(panel.chat.mentions, ids);
    assert!(!panel.chat.use_pdf && panel.chat.idle() && cx.queue.is_empty());
    assert_eq!(
        panel
            .chat
            .sources(&panel, &cx)?
            .iter()
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(panel.selection.len(), 1);
    assert!(panel.selection.contains(&unrelated));
    cx.library_focus.set_year("2018");
    assert!(panel.chat.sources(&panel, &cx).is_err());
    let old = panel.chat.thread;
    panel.chat.round = Some(Round::default());
    panel.discuss_graph(&mut cx, &[unrelated]);
    assert_eq!(panel.chat.thread, old);
    assert!(panel.chat.round.is_some());
    Ok(())
}

#[test]
fn natural_paper_actions_require_one_complete_request_and_preserve_the_question() -> Result<()> {
    for request in [
        "Please organize these papers by topic.",
        "Could you group the selected papers by research area?",
        "Tag these papers",
        "Suggest categories and tags for these papers",
        "请帮我按主题整理这些文献。",
        "把这几篇论文按方向分类并打标签",
        "给选中的文献打标签",
        "整理文献",
        "帮我整理一下这些论文，按主题分类并打标签",
        "按主题对这些文献分类",
        "Organize papers and suggest tags",
        "Suggest categories and tags",
        "建议分类与标签",
    ] {
        let (action, query) = parse(request)?;
        assert!(action == Action::Organize, "{request}");
        assert_eq!(query, request);
    }
    for request in [
        "Check preprints",
        "Have these preprints been published?",
        "Please check whether the selected papers have been published.",
        "Could you verify the DOI for this preprint?",
        "Find venues and DOIs for these papers",
        "核实发表状态",
        "请帮我查一下这些预印本是否正式发表了？",
        "这篇论文发表了吗？",
        "核对选中文献的 DOI",
        "查查这些预印本的正式发表信息",
        "这些预印本有哪些已经正式发表了？",
        "帮我查下预印本是否已经正式发表",
        "Which preprints have been published?",
        "Check if these preprints have been published yet",
    ] {
        assert!(parse(request)?.0 == Action::Verify, "{request}");
    }
    for question in [
        "Do not check these preprints.",
        "How do I organize papers?",
        "Organize these papers and compare their methods",
        "Verify the DOI concept",
        "Explain how to check publication status.",
        "What is a DOI?",
        "Check preprints and summarize the results",
        "Compare methods for organizing papers",
        "不要整理文献",
        "如何核实这些预印本是否发表？",
        "比较这些论文的方法并整理成表",
        "核实发表状态并比较实验",
        "整理这些论文的结论",
        "DOI 是什么？",
        "核对这些预印本的实验结果",
        "这些论文已发表。",
        "比较论文结论",
        "Which methods should I use to classify papers?",
    ] {
        let (action, query) = parse(question)?;
        assert!(action == Action::Question, "{question}");
        assert_eq!(query, question);
    }
    Ok(())
}

#[tokio::test]
async fn natural_check_binds_current_selection_and_denies_stale_or_unrelated_sources() -> Result<()>
{
    let (_dir, mut cx, ctx) = fixture()?;
    let chosen = test_paper("Chosen", "2401.00001", "arXiv", "");
    let other = test_paper("Other", "2401.00002", "arXiv", "");
    let id = chosen.id;
    let mut panel = panel_with(vec![chosen, other]);
    panel.selection.insert(id);
    let mut chat = Chat {
        query: "核实选中论文的发表状态".into(),
        ..Default::default()
    };
    chat.submit(&panel, &cx, &ctx)?;
    let review = chat.round.as_ref().unwrap();
    assert!(review.checking && review.worker.is_none() && review.grant.is_none());
    assert_eq!(review.papers.iter().map(|p| p.id).collect::<Vec<_>>(), [id]);
    chat.query = "不要核实发表状态".into();
    assert!(chat.start_check(&panel, &cx, &ctx).is_err());
    assert!(chat.round.take().unwrap().worker.is_none());
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.idle());
    chat.query = "Check preprints".into();
    chat.range = Range::Selection;
    chat.submit(&panel, &cx, &ctx)?;
    cx.library_focus.set_year("2020");
    assert!(chat.start_check(&panel, &cx, &ctx).is_err());
    assert!(chat.round.take().unwrap().worker.is_none());
    cx.library_focus = Default::default();
    for range in [Range::General, Range::Notes(None), Range::Knowledge] {
        chat.range = range;
        assert!(chat.submit(&panel, &cx, &ctx).is_err());
        assert!(chat.idle());
    }
    chat.range = Range::Paper(id);
    chat.excerpt = Some(Passage {
        paper: Some(id),
        text: "Only the excerpt".into(),
        source: Source::Pdf {
            sha: Revision::of(b"v1"),
            page: 1,
            boxes: vec![],
        },
    });
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.idle() && chat.excerpt.is_some() && cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn exact_title_can_prepare_a_single_status_check_without_a_doi_or_an_automatic_lookup()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let title = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs";
    let original = test_paper(title, "", "", "");
    let mut panel = panel_with(vec![original.clone()]);
    Arc::make_mut(&mut panel.display_titles).insert(original.id, "Local alias".into());
    let mut chat = Chat {
        query: "核实发表状态".into(),
        ..Default::default()
    };
    chat.submit(&panel, &cx, &ctx)?;
    let review = chat.round.as_ref().unwrap();
    assert!(review.checking && review.worker.is_none() && review.grant.is_none());
    assert_eq!(review.papers.len(), 1);
    assert_eq!(review.papers[0].before.title, title);
    let mut rendered = String::new();
    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
        chat.show(ui, &mut panel, &mut cx, false)
    });
    for shape in &output.shapes {
        if let egui::Shape::Text(t) = &shape.shape {
            rendered.push_str(t.galley.text());
        }
    }
    output.drop_without_applying_deltas();
    assert!(
        rendered.contains(title)
            && rendered.contains("Crossref")
            && !rendered.contains("Local alias")
    );
    assert!(chat.round.take().unwrap().worker.is_none() && cx.queue.is_empty());
    for query in ["/verify", "Check preprints", "核实 DOI：10.1000/other"] {
        chat.query = query.into();
        assert!(chat.submit(&panel, &cx, &ctx).is_err() && chat.round.is_none());
    }
    let mut panel = panel_with(vec![
        original.clone(),
        test_paper("Another study", "", "", ""),
    ]);
    chat.query = "核实发表状态".into();
    assert!(chat.submit(&panel, &cx, &ctx).is_err() && chat.round.is_none());
    panel.selection.insert(original.id);
    chat.range = Range::Selection;
    chat.submit(&panel, &cx, &ctx)?;
    assert_eq!(chat.round.take().unwrap().papers[0].id, original.id);
    chat.range = Range::All;
    for hidden in ["", r"C:\private\notes.md", "api_key=private"] {
        let panel = panel_with(vec![test_paper(hidden, "", "", "")]);
        assert!(chat.submit(&panel, &cx, &ctx).is_err() && chat.round.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn editing_after_an_unmatched_publication_check_retires_the_old_warning() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let mut panel = panel_with(vec![test_paper("A paper", "", "", "")]);
    let mut chat = Chat {
        query: "核实预印本".into(),
        focus: true,
        ..Default::default()
    };
    chat.error = chat.submit(&panel, &cx, &ctx).unwrap_err().to_string();
    let initial = chat.query.clone();
    let mut frame = |events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| chat.show(ui, &mut panel, &mut cx, false),
        )
        .drop_without_applying_deltas();
    };
    frame(vec![]);
    frame(vec![egui::Event::Text("与正式版有什么区别？".into())]);
    assert_ne!(initial, chat.query);
    assert!(chat.error.is_empty() && chat.round.is_none());
    Ok(())
}

#[tokio::test]
async fn natural_doi_check_cannot_expand_a_named_scope_or_scan_the_library_by_default() -> Result<()>
{
    let (_dir, cx, ctx) = fixture()?;
    let (mut panel, preprint, published) = verify_panel();
    panel.selection.clear();
    let mut chat = Chat {
        query: "Verify the DOI".into(),
        ..Default::default()
    };
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.idle());
    chat.query = "请核对 DOI：10.1000/TESTING.1".into();
    chat.submit(&panel, &cx, &ctx)?;
    let round = chat.round.take().unwrap();
    assert_eq!(
        round.papers.iter().map(|p| p.id).collect::<Vec<_>>(),
        [published]
    );
    assert!(round.worker.is_none());
    chat.range = Range::Paper(preprint);
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.idle());
    chat.range = Range::Paper(published);
    chat.query = "Check this paper's DOI".into();
    chat.submit(&panel, &cx, &ctx)?;
    assert_eq!(chat.round.take().unwrap().papers[0].id, published);
    chat.query = "/verify".into();
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.idle());
    Ok(())
}

async fn default_chat_model(cx: &mut Desk) -> Result<()> {
    use crate::flow::models::{self, ModelRoute, Operation, Outcome, Service};
    let Outcome::Ready(engine) = models::run(
        None,
        Operation::Load(cx.store.clone()),
        Default::default(),
        |_| {},
    )
    .await?
    else {
        panic!("expected model registry");
    };
    let mut provider = Service::CustomMessages.draft()?;
    provider.base_url = "https://library.invalid/v1".into();
    provider.models = vec!["global".into()];
    let route = ModelRoute {
        provider_id: provider.id,
        model_id: "global".into(),
    };
    let save = |op| models::run(Some(engine.clone()), op, Default::default(), |_| {});
    save(Operation::Save(provider)).await?;
    save(Operation::Select(
        rd_core::Purpose::Research,
        None,
        Some(route),
    ))
    .await?;
    cx.engine = Some(engine);
    Ok(())
}

#[tokio::test]
async fn natural_scope_words_without_a_source_cannot_start_a_library_turn() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    default_chat_model(&mut cx).await?;
    let (mut panel, _, _) = verify_panel();
    panel.selection.clear();
    for query in [
        "Compare the selected papers",
        "比较选中论文的结论",
        "Organize the attached papers",
        "Check publication status of the attached papers",
        "Compare the attached papers",
        "Explain this paper",
        "解释这篇论文的方法",
        "整理选中的预印本",
        "Don't check the attached preprints",
        "不要核实选中论文的发表状态",
    ] {
        let mut chat = Chat {
            query: query.into(),
            ..Default::default()
        };
        assert!(chat.submit(&panel, &cx, &ctx).is_err(), "{query}");
        assert!(chat.idle() && cx.queue.is_empty(), "{query}");
    }
    Ok(())
}

#[tokio::test]
async fn natural_selected_questions_bind_direct_and_ranked_reviews_to_the_table() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    default_chat_model(&mut cx).await?;
    for (query, count) in [
        ("比较选中论文的结论", 2),
        (
            "Compare the selected papers on HNSW",
            cx.library_focus.limit() + 1,
        ),
    ] {
        let mut papers = vec![test_paper("HNSW outside", "", "Journal", "")];
        papers.extend((0..count).map(|_| test_paper("HNSW inside", "", "Journal", "")));
        let mut panel = panel_with(papers);
        panel
            .selection
            .extend(panel.catalog.papers.iter().skip(1).map(|p| p.id));
        let mut chat = Chat {
            query: query.into(),
            ..Default::default()
        };
        chat.submit(&panel, &cx, &ctx)?;
        let round = chat.round.as_mut().unwrap();
        assert!(round.grant.is_none());
        let step = (&mut round.worker.as_mut().unwrap().result)
            .await
            .unwrap()?;
        let batches = match step {
            Step::Ready(batches, _) if count == 2 => batches,
            Step::Ranked(pick, batches) if count > 2 => {
                assert!(pick.papers.iter().all(|p| panel.selection.contains(&p.id)));
                round.papers = pick.papers;
                batches
            }
            _ => panic!("wrong preparation path for {query}"),
        };
        let rd_core::Effect::Send(plan) = &batches[0].effect else {
            panic!("expected API preview")
        };
        let body = &plan.requests[0].messages[0].content;
        assert!(body.contains("HNSW inside") && !body.contains("HNSW outside"));
        round.validate_request(&panel, &cx, query)?;
        panel.selection.clear();
        panel.source_generation += 1;
        assert!(round.validate_request(&panel, &cx, query).is_err());
        assert!(cx.queue.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn natural_selected_questions_intersect_filtered_rows_and_do_not_capture_unrelated_questions()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    default_chat_model(&mut cx).await?;
    let (mut panel, preprint, published) = verify_panel();
    panel.hits = panel
        .catalog
        .search(&Default::default(), &[])?
        .into_iter()
        .filter(|h| h.paper == preprint)
        .collect();
    let mut chat = Chat {
        query: "Compare the selected papers".into(),
        range: Range::Results,
        ..Default::default()
    };
    chat.submit(&panel, &cx, &ctx)?;
    let round = chat.round.take().unwrap();
    assert_eq!(
        round.papers.iter().map(|p| p.id).collect::<Vec<_>>(),
        [preprint]
    );
    assert!(round.grant.is_none());
    panel.selection.remove(&preprint);
    assert!(round.validate(&panel, &cx).is_err());
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.idle());
    chat.range = Range::All;
    chat.query = "What is the selection bias in this method?".into();
    chat.submit(&panel, &cx, &ctx)?;
    let all = chat.round.take().unwrap();
    assert_eq!(
        all.papers.iter().map(|p| p.id).collect::<Vec<_>>(),
        [preprint, published]
    );
    assert!(all.grant.is_none() && cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn natural_selected_preprint_organization_excludes_journals_and_rejects_empty_subset()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    default_chat_model(&mut cx).await?;
    let (mut panel, preprint, _) = verify_panel();
    for query in [
        "Organize the selected preprints by topic",
        "整理选中的预印本",
    ] {
        let mut chat = Chat {
            query: query.into(),
            ..Default::default()
        };
        chat.submit(&panel, &cx, &ctx)?;
        let round = chat.round.as_mut().unwrap();
        assert_eq!(
            round.papers.iter().map(|p| p.id).collect::<Vec<_>>(),
            [preprint]
        );
        let Step::Ready(batches, _) = (&mut round.worker.as_mut().unwrap().result)
            .await
            .unwrap()?
        else {
            panic!("expected an organization preview");
        };
        let rd_core::Effect::Send(plan) = &batches[0].effect else {
            panic!("expected API preview")
        };
        let body = &plan.requests[0].messages[0].content;
        assert!(body.contains("Preprint study") && !body.contains("Published study"));
        assert!(round.grant.is_none() && cx.queue.is_empty());
    }
    panel.selection.remove(&preprint);
    let mut chat = Chat {
        query: "整理选中的预印本".into(),
        ..Default::default()
    };
    assert!(chat.submit(&panel, &cx, &ctx).is_err() && chat.idle());
    Ok(())
}

#[tokio::test]
async fn natural_organization_prepares_only_selected_records_and_never_sends_on_submit()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    default_chat_model(&mut cx).await?;
    let (mut panel, preprint, _) = verify_panel();
    panel.selection.clear();
    panel.selection.insert(preprint);
    let mut chat = Chat {
        query: "按主题整理选中的论文".into(),
        ..Default::default()
    };
    chat.submit(&panel, &cx, &ctx)?;
    let round = chat.round.as_mut().unwrap();
    assert!(round.grant.is_none() && round.evidence.is_empty());
    let step = (&mut round.worker.as_mut().unwrap().result)
        .await
        .unwrap()?;
    let Step::Ready(batches, evidence) = step else {
        panic!("expected a local review")
    };
    assert!(evidence.is_empty());
    let rd_core::Effect::Send(plan) = &batches[0].effect else {
        panic!("expected an API preview")
    };
    assert_eq!(plan.route.model_id, "global");
    assert!(
        plan.description
            .contains(tr!("Organize library", "整理文献库"))
    );
    let body: serde_json::Value = serde_json::from_str(&plan.requests[0].messages[0].content)?;
    let papers = body["papers"].as_array().unwrap();
    assert_eq!(papers.len(), 1);
    assert_eq!(papers[0]["title"], "Preprint study");
    assert_eq!(body["query"], "按主题整理选中的论文");
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn verify_submit_freezes_a_preprint_only_preview_without_a_worker() {
    let (_dir, cx, ctx) = fixture().expect("ephemeral Desk");
    let (mut panel, preprint_id, _published_id) = verify_panel();

    submit_verify(&mut panel, &cx, &ctx);

    let round = panel.chat.round.as_ref().expect("verify preview round");
    assert!(round.checking);
    // No explicit start was requested, so no publication worker is launched.
    assert!(round.worker.is_none());
    assert!(round.checked.is_empty());
    assert_eq!(round.papers.len(), 1);
    assert_eq!(round.papers[0].id, preprint_id);
    assert_eq!(round.papers[0].title, "Preprint study");
    assert!(rd_library::is_preprint(&round.papers[0].before));
    assert!(
        round
            .papers
            .iter()
            .all(|paper| rd_library::is_preprint(&paper.before))
    );
}

#[tokio::test]
async fn mixed_explicit_records_verify_only_the_preprint_without_inheriting_unselected_notes()
-> Result<()> {
    use crate::flow::library::references::Domain;
    let (_dir, mut cx, ctx) = fixture()?;
    let (mut panel, preprint, published) = verify_panel();
    for id in [preprint, published] {
        let p = panel.catalog.paper(id).unwrap();
        cx.papers.push(crate::desk::PaperInfo {
            id,
            title: p.meta.title.clone(),
            key: "Paper".into(),
            projects: vec![],
            sha: None,
            pdf: None,
            report: None,
            bibtex: String::new(),
        });
        assert!(panel.chat.references.bind_paper(&cx, Domain::Library, id));
        panel.chat.mentions.push(id);
    }
    panel.chat.range = Range::Knowledge;
    assert_eq!(panel.chat.effective_range(), Range::All);
    submit_verify(&mut panel, &cx, &ctx);
    let round = panel.chat.round.as_ref().unwrap();
    assert_eq!(round.papers.len(), 1);
    assert_eq!(round.papers[0].id, preprint);
    round.validate(&panel, &cx)?;
    assert!(round.worker.is_none());
    cx.papers.retain(|p| p.id != preprint);
    assert!(round.validate(&panel, &cx).is_err());
    Ok(())
}

#[tokio::test]
async fn changed_paper_blocks_start_check_without_launching_a_worker() {
    let (_dir, cx, ctx) = fixture().expect("ephemeral Desk");
    let (mut panel, _preprint_id, _published_id) = verify_panel();
    submit_verify(&mut panel, &cx, &ctx);

    let mut changed = panel.catalog.papers[0].clone();
    changed.meta.title = "Changed after preview".to_owned();
    let published = panel.catalog.papers[1].clone();
    panel.catalog = Arc::new(Catalog {
        papers: vec![changed, published],
        ..Default::default()
    });

    let mut chat = std::mem::take(&mut panel.chat);
    let started = chat.start_check(&panel, &cx, &ctx);
    panel.chat = chat;

    let error = started.expect_err("a changed paper must make start_check fail");
    assert!(matches!(error, DeskError::Conflict(_)));

    let round = panel
        .chat
        .round
        .as_ref()
        .expect("frozen verify preview should remain");
    assert_eq!(round.papers[0].title, "Preprint study");
    assert_eq!(round.papers[0].before.title, "Preprint study");
    assert!(round.worker.is_none());
    assert!(round.checked.is_empty());
}

#[test]
fn report_tags_are_protected_while_categories_can_be_added() {
    let mut reported = test_paper(
        "Reported study",
        "",
        "Journal of Testing",
        "10.1000/testing.2",
    );
    reported.tags = vec!["existing-tag".to_owned()];
    reported.folders = vec!["Existing".to_owned()];
    reported.reports = vec![rd_core::DocumentId::new()];
    let reported_id = reported.id;

    let snapshot = Snapshot::of(&reported, None);
    assert!(snapshot.report);

    let patch = snapshot
        .patch(Suggestion {
            id: reported_id,
            categories: vec!["Methods".to_owned()],
            tags: vec!["must-not-be-added".to_owned()],
        })
        .expect("a category addition should still produce a patch");
    assert_eq!(patch.id, reported_id);
    assert_eq!(patch.categories, vec!["Methods".to_owned()]);
    assert!(patch.tags.is_empty());
    assert_eq!(patch.previous_tags, vec!["existing-tag".to_owned()]);
    assert_eq!(patch.previous_categories, vec!["Existing".to_owned()]);
    assert_eq!(patch.before, reported.meta);
    assert!(
        snapshot
            .patch(Suggestion {
                id: reported_id,
                categories: Vec::new(),
                tags: vec!["must-not-be-added".to_owned()],
            })
            .is_none()
    );

    let mut unreported = test_paper(
        "Unreported study",
        "",
        "Journal of Testing",
        "10.1000/testing.3",
    );
    unreported.tags = vec!["existing-tag".to_owned()];
    unreported.folders = vec!["Existing".to_owned()];
    let unreported_id = unreported.id;

    let snapshot = Snapshot::of(&unreported, None);
    assert!(!snapshot.report);
    let patch = snapshot
        .patch(Suggestion {
            id: unreported_id,
            categories: Vec::new(),
            tags: vec!["new-tag".to_owned()],
        })
        .expect("an unreported paper should accept a tag addition");
    assert_eq!(patch.tags, vec!["new-tag".to_owned()]);
    assert!(patch.categories.is_empty());
}

#[test]
fn selection_paper_and_filter_scopes_stay_pinned_when_the_inspector_moves() {
    let selected = test_paper(
        "Selected study",
        "",
        "Journal of Testing",
        "10.1000/testing.4",
    );
    let clicked = test_paper(
        "Clicked study",
        "",
        "Journal of Testing",
        "10.1000/testing.5",
    );
    let other = test_paper("Other study", "", "Journal of Testing", "10.1000/testing.6");
    let selected_id = selected.id;
    let clicked_id = clicked.id;
    let other_id = other.id;

    let mut panel = panel_with(vec![selected, clicked, other]);
    panel.selection.insert(selected_id);
    panel.active_row = Some(1);

    assert_eq!(scope_ids(&panel, Range::Selection), vec![selected_id]);
    assert_eq!(scope_ids(&panel, Range::Results), Vec::<PaperId>::new());

    panel.ask_library(clicked_id);
    assert!(panel.chat.range == Range::Paper(clicked_id));

    panel.selection.clear();
    panel.selection.insert(other_id);
    panel.active_row = Some(2);

    assert_eq!(scope_ids(&panel, panel.chat.range), vec![clicked_id]);
    assert_eq!(scope_ids(&panel, Range::Selection), vec![other_id]);
}

#[tokio::test]
async fn attachments_must_be_in_the_selected_or_filtered_rows_before_search_and_preview()
-> Result<()> {
    let (_dir, cx, _) = fixture()?;
    let a = test_paper("Inside", "", "VLDB", "");
    let b = test_paper("Outside", "", "SIGMOD", "");
    let (inside, outside) = (a.id, b.id);
    let mut panel = panel_with(vec![a, b]);
    panel.selection.insert(inside);
    let mut chat = Chat {
        range: Range::Results,
        ..Default::default()
    };
    assert!(chat.sources(&panel, &cx).is_err());
    chat.range = Range::General;
    assert!(chat.sources(&panel, &cx)?.is_empty());
    panel.hits = panel
        .catalog
        .search(&Default::default(), &[])?
        .into_iter()
        .filter(|hit| hit.paper == inside)
        .collect();
    for range in [Range::Selection, Range::Results, Range::Paper(inside)] {
        chat.range = range;
        chat.mentions = vec![outside];
        assert!(chat.sources(&panel, &cx).is_err());
        assert!(retrieval::Pool::capture(&chat, &panel, &cx, false).is_err());
        chat.mentions = vec![inside];
        assert_eq!(chat.sources(&panel, &cx)?[0].id, inside);
        assert!(retrieval::Pool::capture(&chat, &panel, &cx, false).is_ok());
    }
    chat.range = Range::Results;
    panel.searching = true;
    assert!(chat.sources(&panel, &cx).is_err());
    assert!(retrieval::Pool::capture(&chat, &panel, &cx, false).is_err());
    Ok(())
}

#[tokio::test]
async fn composer_receipt_tracks_the_command_and_the_actual_mentioned_rows() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let a = test_paper("Graph A", "", "VLDB", "");
    let b = test_paper("Graph B", "", "SIGMOD", "");
    let a_id = a.id;
    let mut panel = panel_with(vec![a, b]);
    let hits = panel.catalog.search(&Default::default(), &[])?;
    panel.accept_results(hits);
    let mut chat = Chat {
        range: Range::Selection,
        mentions: vec![a_id],
        ..Default::default()
    };
    let mut counts = |chat: &mut Chat, panel: &mut Panel| {
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(920., 560.),
                )),
                ..Default::default()
            },
            |ui| chat.show(ui, panel, &mut cx, false),
        );
        let labels = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>();
        out.drop_without_applying_deltas();
        labels
    };
    let inside = panel.hits.iter().position(|h| h.paper == a_id).unwrap();
    panel.choose(inside, false, false);
    assert!(
        counts(&mut chat, &mut panel)
            .iter()
            .any(|s| s.contains(tr!("Filter · 1 paper", "筛选 · 1 篇文献")))
    );
    panel.choose(1 - inside, false, false);
    assert!(
        counts(&mut chat, &mut panel)
            .iter()
            .any(|s| s.contains(tr!("Filter · 0 papers", "筛选 · 0 篇文献")))
    );
    chat.range = Range::Results;
    assert!(
        counts(&mut chat, &mut panel)
            .iter()
            .any(|s| s.contains(tr!("Filter · 1 paper", "筛选 · 1 篇文献")))
    );
    panel.searching = true;
    assert!(
        counts(&mut chat, &mut panel)
            .iter()
            .any(|s| s.contains(tr!("Filter · 0 papers", "筛选 · 0 篇文献")))
    );
    chat.mentions.clear();
    chat.query = "HNSW".into();
    chat.range = Range::Notes(None);
    let labels = counts(&mut chat, &mut panel);
    assert!(
        labels
            .iter()
            .any(|s| s.contains(tr!("Filter · 0 notes", "筛选 · 0 篇笔记"))),
        "{labels:?}"
    );
    assert!(labels.iter().any(|s| s == tr!("Notes", "笔记")));
    assert_eq!(
        chat.range,
        Range::Notes(None),
        "preview cannot change the draft scope"
    );
    Ok(())
}

#[tokio::test]
async fn project_mentions_do_not_widen_the_scope_to_the_entire_library() -> Result<()> {
    let (_dir, mut cx, _) = fixture()?;
    let first = cx.add_project("Graph search".into());
    let second = cx.add_project("Quantization".into());
    let mut a = test_paper("HNSW", "1603.09320", "", "");
    let mut b = test_paper("GPU search", "1702.08734", "", "");
    a.projects.push(first);
    b.projects.push(second);
    let (one, two) = (a.id, b.id);
    let mut panel = panel_with(vec![a, b]);
    cx.change_project(first);
    panel.chat.range = Range::Project;
    let source_ids = |p: &Panel, cx: &Desk| -> Result<Vec<_>> {
        Ok(p.chat.sources(p, cx)?.iter().map(|s| s.id).collect())
    };
    assert_eq!(source_ids(&panel, &cx)?, vec![one]);
    panel.chat.mentions = vec![one, two];
    assert!(source_ids(&panel, &cx).is_err());
    panel.chat.mentions = vec![one];
    assert_eq!(source_ids(&panel, &cx)?, vec![one]);
    cx.change_project(second);
    assert!(source_ids(&panel, &cx).is_err());
    panel.chat.range = Range::All;
    assert_eq!(source_ids(&panel, &cx)?, vec![one]);
    panel.chat.mentions.clear();
    assert_eq!(source_ids(&panel, &cx)?, vec![one, two]);
    Ok(())
}
#[tokio::test]
async fn library_launch_has_one_visible_composer_without_presets_across_scopes() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let mut panel = panel_with(vec![test_paper("HNSW", "1603.09320", "", "")]);
    let paper = panel.catalog.papers[0].id;
    for (width, range, reader) in [
        (712., Range::All, false),
        (320., Range::All, false),
        (768., Range::Notes(None), false),
        (270., Range::Paper(paper), true),
        (712., Range::General, false),
    ] {
        let mut chat = Chat {
            range,
            ..Default::default()
        };
        let size = egui::vec2(width, 720.);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let frame = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(frame(), |ui| chat.show(ui, &mut panel, &mut cx, reader))
            .drop_without_applying_deltas();
        let output = ctx.run_ui(frame(), |ui| chat.show(ui, &mut panel, &mut cx, reader));
        let mut send = 0;
        let mut presets = vec![];
        for shape in &output.shapes {
            let egui::Shape::Text(t) = &shape.shape else {
                continue;
            };
            let rect = t.galley.mesh_bounds.translate(t.pos.to_vec2());
            let label = t.galley.text();
            if label == icons::ARROW_UP
                && shape
                    .clip_rect
                    .intersect(screen)
                    .expand(2.)
                    .contains_rect(rect)
            {
                send += 1;
            }
            if [
                tr!("Organize papers", "整理文献"),
                tr!("Check preprints", "核实发表状态"),
                tr!("Compare findings", "比较论文结论"),
                tr!("Summarize notes", "归纳笔记"),
                tr!("Explain method", "解释方法"),
                tr!("Frame a question", "梳理研究问题"),
                tr!("Skills", "技能"),
                tr!("Agent", "智能体"),
            ]
            .contains(&label)
            {
                presets.push(label.to_owned());
            }
        }
        output.drop_without_applying_deltas();
        assert_eq!(send, 1, "{width}, {range:?}");
        assert!(presets.is_empty(), "{presets:?}");
        assert!(chat.round.is_none() && cx.queue.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn natural_preprint_check_click_opens_only_consent_without_a_model() -> Result<()> {
    use egui::{Event, Modifiers, PointerButton};
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let (mut panel, id, _) = verify_panel();
    let mut chat = Chat {
        range: Range::Selection,
        query: "Have these preprints been published?".into(),
        ..Default::default()
    };
    let mut draw = |events| {
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760., 720.),
                )),
                events,
                ..Default::default()
            },
            |ui| chat.show(ui, &mut panel, &mut cx, false),
        );
        let labels = out
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                Some((
                    t.galley.text().to_owned(),
                    t.galley.mesh_bounds.translate(t.pos.to_vec2()).center(),
                ))
            })
            .collect::<Vec<_>>();
        out.drop_without_applying_deltas();
        labels
    };
    draw(vec![]);
    let pos = draw(vec![])
        .into_iter()
        .find(|(s, _)| s == icons::ARROW_UP)
        .unwrap()
        .1;
    for pressed in [true, false] {
        draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    let labels = draw(vec![]);
    assert!(
        labels.iter().any(|(s, _)| s.contains("Crossref")),
        "{labels:?}"
    );
    assert!(labels.iter().any(|(s, _)| s == "Preprint study"));
    assert!(!labels.iter().any(|(s, _)| s == "Published study"));
    let review = chat.round.as_ref().unwrap();
    assert_eq!(review.papers[0].id, id);
    assert!(review.worker.is_none() && review.checked.is_empty() && cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn new_conversation_from_a_linked_answer_closes_the_split_and_restores_the_composer()
-> Result<()> {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let mut panel = panel_with(vec![test_paper("HNSW", "1603.09320", "", "")]);
    let id = rd_core::TaskId::new();
    let source = Source::Pdf {
        sha: Revision::of(b"graph"),
        page: 8,
        boxes: vec![],
    };
    cx.paired = Some((Some(id), source, String::new()));
    let mut chat = Chat {
        range: Range::Knowledge,
        query: "Follow-up".into(),
        ..Default::default()
    };
    chat.replies.push(Exchange {
        trail: Default::default(),
        query: "Estimate memory".into(),
        answer: "Read the paragraph.".into(),
        model: "Reader".into(),
        local: false,
        lines: vec![],
        discussion: Some(id),
        evidence: vec![],
        papers: vec![],
        coverage: String::new(),
        details: Default::default(),
    });
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(686., 690.));
    panel.chat = chat;
    panel.page = super::super::Page::Papers;
    let mut render = |events| {
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            ui.set_max_width(245.);
            panel.sidebar(ui, &mut cx);
        });
        let pos = output.shapes.iter().find_map(|shape| {
            let egui::Shape::Text(t) = &shape.shape else {
                return None;
            };
            (t.galley.text() == tr!("New chat", "新建会话"))
                .then(|| t.galley.mesh_bounds.translate(t.pos.to_vec2()).center())
        });
        output.drop_without_applying_deltas();
        pos
    };
    let pos = render(vec![]).expect("new conversation in permanent navigation");
    for pressed in [true, false] {
        render(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    assert!(panel.central_chat() && panel.chat.replies.is_empty() && panel.chat.query.is_empty());
    assert!(matches!(cx.queue.pop_front(), Some(Intent::LibraryCenter)));
    assert!(panel.locate_discussion(None, id));
    assert_eq!(panel.chat.query, "Follow-up");
    assert_eq!(panel.chat.replies[0].answer, "Read the paragraph.");
    Ok(())
}

#[tokio::test]
async fn library_navigation_is_stationary_and_private_project_names_never_enter_it() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let project = cx.add_project("Hidden experiment".into());
    cx.change_project(project);
    cx.section = crate::ui::shell::Section::Library;
    crate::ui::theme::install(&ctx);
    let mut paper = test_paper("A library paper", "", "Science", "");
    paper.projects.push(project);
    let mut panel = panel_with(vec![paper]);
    let mut layouts = Vec::new();
    for page in [
        super::super::Page::Home,
        super::super::Page::Papers,
        super::super::Page::Map,
    ] {
        panel.page = page;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(270.);
            panel.sidebar(ui, &mut cx);
        });
        let labels = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                    Some((t.galley.text().to_owned(), t.pos.y.round() as i32))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(labels.iter().any(|(s, _)| s == tr!("New chat", "新建会话")));
        assert!(!labels.iter().any(|(s, _)| s.contains("Hidden experiment") || s == tr!("This project", "本课题")));
        layouts.push(labels);
        out.drop_without_applying_deltas();
    }
    assert_eq!(layouts[0], layouts[1]);
    assert_eq!(layouts[0], layouts[2]);
    Ok(())
}

#[tokio::test]
async fn reader_with_vertical_room_uses_the_entire_paper_heading() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let title = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs";
    let paper = test_paper(title, "", "", "");
    let mut chat = Chat {
        range: Range::Paper(paper.id),
        ..Default::default()
    };
    let mut panel = panel_with(vec![paper]);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(232., 795.));
    let mut draw = || {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| chat.show(ui, &mut panel, &mut cx, true),
        )
    };
    draw().drop_without_applying_deltas();
    let out = draw();
    let visible = |name: &str| {
        out.shapes.iter().find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else {
                return None;
            };
            let bounds = t.galley.mesh_bounds.translate(t.pos.to_vec2());
            (t.galley.text() == name
                && !t.galley.elided
                && s.clip_rect
                    .intersect(screen)
                    .expand(1.)
                    .contains_rect(bounds))
            .then_some(bounds)
        })
    };
    let bottom = visible(title).expect("reader heading clipped").bottom();
    assert!(bottom < visible(icons::ARROW_UP).expect("ask control clipped").top());
    out.drop_without_applying_deltas();
    Ok(())
}

#[tokio::test]
async fn side_chat_keeps_the_draft_and_review_above_the_lower_edge() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let mut panel = panel_with(vec![test_paper(
        "Graph search with a long title",
        "1603.09320",
        "",
        "",
    )]);
    let mut chat = Chat {
        query: "Compare with the baseline.".into(),
        open: true,
        ..Default::default()
    };
    for (width, height) in [(264., 410.), (320., 720.), (760., 770.)] {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let frame = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(frame(), |ui| chat.show(ui, &mut panel, &mut cx, false))
            .drop_without_applying_deltas();
        let output = ctx.run_ui(frame(), |ui| chat.show(ui, &mut panel, &mut cx, false));
        let visible = |label: &str| {
            output.shapes.iter().find_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                (text.galley.text() == label
                    && shape
                        .clip_rect
                        .intersect(screen)
                        .expand(2.)
                        .contains_rect(rect))
                .then_some(rect)
            })
        };
        let draft = visible(&chat.query);
        let send = visible(icons::ARROW_UP);
        output.drop_without_applying_deltas();
        let send = send.expect("action clipped by sidebar");
        assert!(draft.expect("draft outside the viewport").bottom() < send.top());
        assert!(
            send.center().y > height * 0.75 && send.center().x > width * 0.65,
            "send button must remain in the bottom end of the document dock: {width}×{height} {send:?}"
        );
    }
    assert!(chat.round.is_none() && cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn large_library_shortlist_is_determined_by_the_question_and_allowed_set() -> Result<()> {
    let (_dir, mut cx, _) = fixture()?;
    let a = cx.add_project("Graph retrieval".into());
    let b = cx.add_project("Another study".into());
    cx.change_project(a);
    let mut papers = Vec::new();
    for i in 0..320 {
        let mut p = test_paper("HNSW graph search", "", "", "");
        p.projects.push(if i % 2 == 0 { a } else { b });
        papers.push(p);
    }
    let mut winner = test_paper("HNSW graph search: efConstruction ablation", "", "", "");
    winner.projects.push(a);
    let id = winner.id;
    papers.push(winner);
    let panel = panel_with(papers);
    let chat = Chat {
        range: Range::Project,
        ..Default::default()
    };
    let run = |q: &str| {
        retrieval::Pool::capture(&chat, &panel, &cx, false)?.find(q, &CancellationToken::new())
    };
    let pick = run("efConstruction")?;
    assert_eq!(pick.papers.iter().map(|p| p.id).collect::<Vec<_>>(), [id]);
    assert!(pick.coverage.contains("161"));
    assert!(run("outofcorpusabc").is_err());
    let pick = run("HNSW")?;
    assert!(!pick.papers.is_empty() && pick.papers.len() <= 12);
    assert!(pick.papers.iter().all(|s| {
        panel.catalog.papers[panel.rows[&s.id]]
            .projects
            .contains(&a)
    }));
    assert!(pick.evidence.is_empty());
    Ok(())
}

#[tokio::test]
async fn source_filters_precede_top_k_and_zero_candidates_do_not_send_an_unfiltered_query()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let a = cx.add_project("Selected".into());
    let b = cx.add_project("Outside".into());
    cx.change_project(a);
    let papers = (0..34)
        .map(|i| {
            let mut p = test_paper("HNSW comparison", "", "Journal", "");
            p.meta.year = if i < 30 { "2022" } else { "2025" }.into();
            p.projects.push(if i == 33 { b } else { a });
            p
        })
        .collect();
    let panel = panel_with(papers);
    let mut chat = Chat {
        range: Range::Project,
        query: "HNSW".into(),
        ..Default::default()
    };
    let candidates = |desk: &Desk| {
        retrieval::Pool::capture(&chat, &panel, desk, false)?
            .find("HNSW", &CancellationToken::new())
    };
    let unfiltered = candidates(&cx)?;
    assert!(unfiltered.papers.iter().all(|s| s.before.year == "2022"));
    cx.library_focus.set_year("2025");
    let selected = candidates(&cx)?;
    assert_eq!(selected.papers.len(), 3);
    assert!(
        selected
            .papers
            .iter()
            .all(|s| s.before.year == "2025" && s.id != panel.catalog.papers[33].id)
    );
    let count = |pick: &retrieval::Pick| {
        pick.papers
            .iter()
            .filter(|s| s.before.year == "2025")
            .count()
    };
    let size = |pick: &retrieval::Pick| {
        let input = Input {
            query: "HNSW".into(),
            organize: false,
            papers: pick.papers.iter().map(Snapshot::record).collect(),
            evidence: vec![],
            history: vec![],
        };
        input.request_bytes()
    };
    println!(
        "fixed HNSW fixture: matching 2025 papers {}/{} -> {}/{}; serialized request bytes {} -> {}",
        count(&unfiltered),
        unfiltered.papers.len(),
        count(&selected),
        selected.papers.len(),
        size(&unfiltered)?,
        size(&selected)?
    );
    assert!(size(&selected)? < size(&unfiltered)?);
    cx.library_focus.set_year("1999");
    assert!(candidates(&cx).is_err());
    assert!(chat.submit(&panel, &cx, &ctx).is_err());
    assert!(chat.round.is_none());
    assert_eq!(chat.query, "HNSW");
    cx.change_project(b);
    assert!(!cx.library_focus.constrained());
    Ok(())
}

#[tokio::test]
async fn project_note_mention_is_explicit_while_global_questions_use_only_public_reports()
-> Result<()> {
    use crate::flow::library::{project_note_search_scope, references::Domain};
    let (dir, mut cx, _) = fixture()?;
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(vault.join("研究想法"))?;
    std::fs::write(
        vault.join("研究想法/Test.md"),
        "---\nproject: Lab\n---\nHNSW private idea",
    )?;
    cx.bind_vault(&vault)?;
    let project = cx.add_project("Lab".into());
    cx.change_project(project);
    let mut panel = panel_with(vec![]);
    let scan = rd_library::scan(&vault)?;
    let note = &scan.notes[0];
    let key = note.id;
    cx.store.index(
        &project_note_search_scope(&cx.key()),
        &format!("note:{}", note.id),
        &scan.text[&note.path],
    )?;
    panel.catalog = Arc::new(Catalog {
        notes: scan.notes,
        ..Default::default()
    });
    cx.note_catalog = Some(panel.catalog.clone());
    let mut chat = Chat {
        query: "Explain HNSW".into(),
        range: Range::Notes(None),
        ..Default::default()
    };
    let find = |c: &Chat, panel: &Panel, cx: &Desk| {
        retrieval::Pool::capture(c, panel, cx, true)?.find("HNSW", &CancellationToken::new())
    };
    assert!(
        find(&chat, &panel, &cx).is_err(),
        "a global question cannot read an open project's private notes"
    );
    chat.range = Range::All;
    assert!(chat.references.bind_note(&cx, Domain::Project, key));
    assert_eq!(
        find(&chat, &panel, &cx)?.evidence[0].text,
        "HNSW private idea"
    );
    assert_eq!(chat.bound_project(&cx), Some(project));
    panel.bound = Some((cx.vault_id, project));
    panel.chat = chat;
    panel.chat.query.clear();
    panel.query_results(&mut cx);
    assert_eq!(panel.chat.effective_range(), Range::Notes(None));
    assert!(cx.status_line.contains(tr!("existing draft", "已有草稿")));
    let other = cx.add_project("Another".into());
    let original_thread = panel.chat.thread;
    let original_catalog = panel.catalog.clone();
    cx.change_project(other);
    panel.receive(Intent::Changed, &mut cx);
    assert_ne!(panel.chat.thread, original_thread);
    assert!(
        panel
            .recent_chats
            .iter()
            .all(|item| item.thread != original_thread)
    );
    cx.change_project(project);
    panel.receive(Intent::Changed, &mut cx);
    cx.note_catalog = Some(original_catalog.clone());
    panel.catalog = original_catalog;
    panel.loading = false;
    panel.catalog_ready = true;
    assert_eq!(panel.chat.thread, original_thread);
    assert!(panel.chat.round.is_none() && panel.chat.references.contains_note(key));
    let mut chat = std::mem::take(&mut panel.chat);
    cx.leave_project();
    assert!(find(&chat, &panel, &cx).is_err());
    assert!(!chat.can_retain(&cx));
    Ok(())
}

#[tokio::test]
async fn a_filter_conflict_with_a_named_attachment_does_not_expand_the_search() -> Result<()> {
    let (_dir, mut cx, _) = fixture()?;
    let paper = test_paper("Named paper", "", "Journal", "");
    let id = paper.id;
    let panel = panel_with(vec![paper]);
    let chat = Chat {
        mentions: vec![id],
        ..Default::default()
    };
    cx.library_focus.set_year("1999");
    assert!(chat.sources(&panel, &cx).is_err());
    assert!(retrieval::Pool::capture(&chat, &panel, &cx, true).is_err());
    Ok(())
}

#[tokio::test]
async fn stale_pdf_between_preview_and_dispatch_is_not_sent() -> Result<()> {
    let (dir, mut cx, _) = fixture()?;
    let bytes = b"Original revision";
    let path = dir.path().join("paper.pdf");
    std::fs::write(&path, bytes)?;
    let sha = Revision::of(bytes);
    let id = PaperId::new();
    cx.papers.push(crate::desk::PaperInfo {
        id,
        title: "Current".into(),
        key: String::new(),
        bibtex: String::new(),
        report: None,
        pdf: Some(path.clone()),
        sha: Some(sha),
        projects: vec![],
    });
    let passage = Passage {
        paper: Some(id),
        text: "Original".into(),
        source: Source::Pdf {
            sha,
            page: 1,
            boxes: vec![rd_core::Rect10000([0, 0, 50, 50])],
        },
    };
    let pins = retrieval::versions(&cx, &[passage])?;
    std::fs::write(&path, b"replaced")?;
    assert!(matches!(retrieval::pin(pins), Err(DeskError::Conflict(_))));
    Ok(())
}

#[tokio::test]
async fn a_grounded_comparison_connects_the_two_originals_but_never_a_private_project_turn()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let project = cx.add_project("Research".into());
    cx.change_project(project);
    let mut docs = vec![
        test_paper("Oak", "", "", ""),
        test_paper("Birch", "", "", ""),
    ];
    for p in &mut docs {
        p.attach(Revision::of(p.meta.title.as_bytes()), "", None);
        cx.papers.push(crate::desk::PaperInfo {
            id: p.id,
            title: p.meta.title.clone(),
            key: p.meta.title.clone(),
            projects: vec![project],
            pdf: None,
            report: None,
            bibtex: String::new(),
            sha: p.meta.sha,
        });
    }
    let compare = |scope: Option<ProjectId>| {
        let mut round = Round::default();
        round.project = scope;
        round.model = "Reviewed model".into();
        for paper in &docs {
            round.papers.push(Snapshot::of(paper, None));
            round.evidence.push(Passage {
                paper: Some(paper.id),
                text: if paper.meta.title == "Oak" {
                    "Oak uses graphs."
                } else {
                    "Birch extends Oak with pruning."
                }
                .into(),
                source: Source::Pdf {
                    sha: paper.meta.sha.unwrap(),
                    page: 2,
                    boxes: vec![rd_core::Rect10000([10, 20, 300, 400])],
                },
            });
        }
        Chat {
            query: "Compare the two approaches".into(),
            round: Some(round),
            ..Default::default()
        }
    };
    let answer = "Extension: Birch adds pruning to Oak [E1] [E2].";
    let mut private = compare(Some(project));
    private.finish(
        &ctx,
        &mut cx,
        Origin::Library,
        Some(answer.into()),
        Default::default(),
    );
    assert!(cx.graph_discussions(&ctx).is_empty());
    let mut public = compare(None);
    public.finish(
        &ctx,
        &mut cx,
        Origin::Library,
        Some(answer.into()),
        Default::default(),
    );
    let turns = cx.graph_discussions(&ctx);
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].id, public.replies[0].discussion.unwrap());
    let claims = insights::claims(&turns[0]);
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].kind, insights::Kind::Extends);
    let pair = &turns[0].anchors;
    assert!(
        matches!(pair[claims[0].from].source, Source::Pdf { sha, .. } if Some(sha)==docs[0].meta.sha)
    );
    cx.unlink_discussion(&ctx, turns[0].id);
    assert!(cx.graph_discussions(&ctx).is_empty());
    assert!(
        cx.discussion_for(&ctx, private.replies[0].discussion.unwrap())
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn local_search_links_only_snapshot_text_and_cannot_join_model_history() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let mut p = test_paper("Graph search", "1603.09320", "", "");
    let id = p.id;
    let sha = Revision::of(b"native");
    p.meta.sha = Some(sha);
    cx.papers.push(crate::desk::PaperInfo {
        id,
        title: "Graph search".into(),
        key: String::new(),
        bibtex: String::new(),
        report: None,
        sha: Some(sha),
        pdf: None,
        projects: vec![],
    });
    let passage = Passage {
        paper: Some(id),
        text: "Native graph passage [E77] is data.".into(),
        source: Source::Pdf {
            sha,
            page: 3,
            boxes: vec![rd_core::Rect10000([20, 12, 80, 70])],
        },
    };
    let mut round = Round::default();
    round.model = "Local PDF search".into();
    round.papers = vec![Snapshot::of(&p, None)];
    round.evidence = vec![passage];
    let mut chat = Chat {
        query: "graph".into(),
        round: Some(round),
        ..Default::default()
    };
    chat.finish(&ctx, &mut cx, Origin::Reader(sha), None, Default::default());
    let turn = &chat.replies[0];
    assert!(turn.local && turn.discussion.is_some());
    assert_eq!(chat.auto_source, turn.discussion);
    let linked = cx.paper_discussions(&ctx, sha);
    assert_eq!(linked.len(), 1);
    assert_eq!(Some(linked[0].id), turn.discussion);
    assert_eq!(linked[0].anchors[0].source, turn.evidence[0].source);
    assert_eq!(turn.lines.len(), 1);
    assert_eq!(
        turn.lines[0].refs.iter().map(|c| c.idx).collect::<Vec<_>>(),
        [0]
    );
    assert!(
        chat.history(None, &turn.model, &[Snapshot::of(&p, None)])
            .is_empty()
    );
    assert!(cx.queue.is_empty() && chat.round.is_none());
    Ok(())
}

#[tokio::test]
async fn stale_cross_scope_round_cannot_start_or_be_approved() {
    let (_dir, cx, ctx) = fixture().expect("ephemeral Desk");
    let (mut panel, preprint_id, published_id) = verify_panel();
    submit_verify(&mut panel, &cx, &ctx);

    // The live panel scope now contains only the published paper. The frozen
    // round still names only the preprint from the previous scope.
    let published = panel.catalog.papers[1].clone();
    panel.catalog = Arc::new(Catalog {
        papers: vec![published],
        ..Default::default()
    });
    panel.rows.clear();
    panel.rows.insert(published_id, 0);
    panel.selection.clear();
    panel.selection.insert(published_id);

    let mut chat = std::mem::take(&mut panel.chat);
    let started = chat.start_check(&panel, &cx, &ctx);
    let approved = chat.approve(&panel, &cx, &ctx);
    panel.chat = chat;

    assert!(matches!(
        started.expect_err("stale cross-scope data must not start verification"),
        DeskError::Conflict(_)
    ));
    assert!(matches!(
        approved.expect_err("stale cross-scope data must not be approved or sent"),
        DeskError::Conflict(_)
    ));

    let round = panel
        .chat
        .round
        .as_ref()
        .expect("the pre-existing round should remain");
    assert_eq!(round.papers.len(), 1);
    assert_eq!(round.papers[0].id, preprint_id);
    assert!(round.worker.is_none());
    assert!(round.checked.is_empty());
    assert!(round.batches.is_empty());
}

#[tokio::test]
async fn can_retain_drops_live_grant_and_reindexes_completed_receipts() -> Result<()> {
    let (_dir, mut cx, _ctx) = fixture()?;
    let project = cx.add_project("First".into());
    cx.change_project(project);
    let other = cx.add_project("Other".into());
    let turn = |answer: &str| Exchange {
        trail: Default::default(),
        details: Default::default(),
        discussion: None,
        local: false,
        coverage: String::new(),
        query: "What next?".into(),
        answer: answer.into(),
        model: "same".into(),
        papers: vec![],
        evidence: vec![],
        lines: vec![],
    };
    let mut chat = Chat {
        replies: vec![turn("global segment"), turn("kept segment")],
        history_start: 1,
        ..Default::default()
    };
    chat.activity.team.seed_completed(0, "dropped opinion");
    chat.activity.team.seed_completed(1, "surviving opinion");
    let cancel = CancellationToken::new();
    let (_tx, rx) = oneshot::channel();
    let mut round = Round::default();
    round.grant = Some((cx.gate.clone(), rd_core::TaskId::new()));
    round.worker = Some(Worker {
        cancel: cancel.clone(),
        result: rx,
        status: "test",
    });
    chat.round = Some(round);
    cx.change_project(other);
    assert!(
        chat.can_retain(&cx),
        "the independent segment above the trim survives"
    );
    assert!(
        chat.round.is_none(),
        "live round and its grant must be dropped"
    );
    assert!(
        cancel.is_cancelled(),
        "live worker must be cancelled on retain"
    );
    assert_eq!(chat.replies.len(), 1);
    assert_eq!(chat.replies[0].answer, "kept segment");
    assert_eq!(
        chat.activity.team.len(),
        1,
        "only the surviving turn's completed opinion remains, reindexed to it"
    );
    Ok(())
}

#[tokio::test]
async fn cancelling_an_active_review_retires_its_timer_but_keeps_the_previous_receipt() -> Result<()>
{
    use egui::{Event, Modifiers, PointerButton};
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let mut panel = panel_with(vec![test_paper("A paper", "", "", "")]);
    let mut chat = Chat::default();
    chat.activity.team.seed_completed(0, "previous opinion");
    chat.activity.last_batch = Some(("previous model".into(), Default::default()));
    let cancel = CancellationToken::new();
    let (_tx, rx) = oneshot::channel();
    let mut round = Round::default();
    round.grant = Some((cx.gate.clone(), rd_core::TaskId::new()));
    round.worker = Some(Worker {
        cancel: cancel.clone(),
        result: rx,
        status: "Waiting for reply…",
    });
    chat.round = Some(round);
    chat.activity.sending = Some(super::activity::Delivery {
        start: std::time::Instant::now(),
        composition: Default::default(),
    });
    chat.activity.freeze(&cx, &chat.route);
    let mut draw = |events| {
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760., 720.),
                )),
                events,
                ..Default::default()
            },
            |ui| chat.show(ui, &mut panel, &mut cx, false),
        );
        let labels = out
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                Some((
                    t.galley.text().to_owned(),
                    t.galley.mesh_bounds.translate(t.pos.to_vec2()).center(),
                ))
            })
            .collect::<Vec<_>>();
        out.drop_without_applying_deltas();
        labels
    };
    draw(vec![]);
    let pos = draw(vec![])
        .into_iter()
        .find(|(s, _)| s == tr!("Cancel", "取消"))
        .unwrap()
        .1;
    for pressed in [true, false] {
        draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    assert!(chat.round.is_none(), "cancelled round must be gone");
    assert!(cancel.is_cancelled(), "live worker must be cancelled");
    assert!(
        chat.activity.sending.is_none(),
        "live timer must be retired immediately"
    );
    assert_eq!(
        chat.activity.team.len(),
        1,
        "previous completed opinion must be kept"
    );
    assert!(
        chat.activity.last_batch.is_some(),
        "previous completed receipt must be kept"
    );
    Ok(())
}

fn trail_docs() -> Vec<Paper> {
    let make = |title: &str, year: &str, key: &str, author: &str| {
        let mut paper = test_paper(title, "", "", "");
        paper.meta.year = year.to_owned();
        paper.key = key.to_owned();
        paper.meta.key = key.to_owned();
        paper.meta.authors = author.to_owned();
        paper.tags = vec!["graph-search".to_owned()];
        paper.folders = vec!["Vectors".to_owned()];
        paper.attach(Revision::of(format!("pdf-{title}").as_bytes()), "", None);
        paper
    };
    let mut cooking = make("Cooking Methods", "2020", "Cook2020", "Carol Cook");
    cooking.tags = vec!["cooking".to_owned()];
    cooking.folders = vec!["Food".to_owned()];
    vec![
        make(
            "Graph Search Indexing",
            "2018",
            "Oak2018",
            "Ada Lovelace and Bob Smith",
        ),
        make(
            "Graph Search with Pruning",
            "2021",
            "Birch2021",
            "Ada Lovelace and Bob Smith",
        ),
        make(
            "Streaming Graph Search",
            "2024",
            "Cedar2024",
            "Ada Lovelace and Bob Smith",
        ),
        cooking,
    ]
}

fn trail_desk(cx: &mut Desk, papers: &[Paper]) {
    for paper in papers {
        cx.papers.push(crate::desk::PaperInfo {
            id: paper.id,
            title: paper.meta.title.clone(),
            key: paper.key.clone(),
            bibtex: String::new(),
            report: None,
            pdf: None,
            projects: vec![],
            sha: paper.meta.sha,
        });
    }
}

async fn open_local_until_open(chat: &mut Chat, panel: &mut Panel, cx: &mut Desk, ctx: &Context) {
    use std::time::Duration;
    chat.open_local_trail(panel, cx, ctx);
    tokio::time::timeout(Duration::from_secs(4), async {
        while !chat.trail.is_open() && chat.trail_pending.is_some() {
            tokio::time::sleep(Duration::from_millis(3)).await;
            chat.poll_trail(panel, cx, ctx);
        }
    })
    .await
    .expect("the local bibliography read did not finish");
    assert!(
        chat.trail.is_open(),
        "trace did not open: {} {}",
        chat.error,
        chat.info
    );
}

fn finished_trail_chat(
    cx: &mut Desk,
    ctx: &Context,
    docs: &[Paper],
    query: &str,
    answer: &str,
) -> Chat {
    let mut round = Round::default();
    round.model = "Reviewed model".into();
    for (index, paper) in docs.iter().enumerate() {
        round.papers.push(Snapshot::of(paper, None));
        round.evidence.push(Passage {
            paper: Some(paper.id),
            text: format!(
                "{} passage {} builds on graph search.",
                paper.meta.title,
                index + 1
            ),
            source: Source::Pdf {
                sha: paper.meta.sha.unwrap(),
                page: 2,
                boxes: vec![rd_core::Rect10000([10, 20, 300, 400])],
            },
        });
    }
    let mut chat = Chat {
        query: query.to_owned(),
        round: Some(round),
        ..Default::default()
    };
    chat.finish(
        ctx,
        cx,
        crate::flow::discussions::Origin::Library,
        Some(answer.to_owned()),
        Default::default(),
    );
    chat
}

#[tokio::test]
async fn local_trace_from_english_draft_opens_on_unconfigured_public_library_without_sending()
-> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let docs = trail_docs();
    let (oak, birch) = (docs[0].id, docs[1].id);
    // This single-step scenario's panel is Oak, Birch and the unrelated
    // cooking paper. Cedar also legitimately matches the graph-search
    // topic and belongs to the evolution-chain fixture, not this panel.
    let mut subset = vec![docs[0].clone(), docs[1].clone(), docs[3].clone()];
    // No PDF originals are needed for the shared-metadata connection, and
    // leaving digests detached keeps the bibliography read deterministic:
    // no async reference scan is started, so one trail_edges call settles.
    for paper in &mut subset {
        paper.meta.sha = None;
        paper.versions.clear();
    }
    trail_desk(&mut cx, &subset);
    let mut panel = panel_with(subset);
    // The live binding Panel::snapshot normally establishes for this panel.
    panel.relations = Arc::new(crate::flow::library::relations::Index::build(
        &panel.catalog,
    ));
    panel.bound = Some((cx.vault_id, cx.project_id));
    cx.note_catalog = Some(panel.catalog.clone());
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        ..Default::default()
    };
    open_local_until_open(&mut chat, &mut panel, &mut cx, &ctx).await;
    assert!(
        chat.trail.is_open(),
        "single-step local trace must open with no model configured: {}",
        chat.error
    );
    assert_eq!(
        chat.query, "How did graph search evolve?",
        "the draft must be kept"
    );
    assert!(
        chat.round.is_none() && cx.queue.is_empty(),
        "local trace must not send or queue a request"
    );
    let capture = chat
        .trail_capture
        .as_ref()
        .expect("open trail keeps its capture");
    assert_eq!(
        capture
            .papers
            .iter()
            .map(|paper| paper.id)
            .collect::<Vec<_>>(),
        [oak, birch]
    );
    assert!(
        capture.project.is_none(),
        "public library trace stays public"
    );
    // The sparse ground connection behind the one step, through the shared read.
    let (edges, pending) = panel.trail_edges(&ctx, &mut cx, &[oak, birch]);
    assert!(
        !pending,
        "with no PDF originals attached, the local read settles in one call"
    );
    assert!(
        edges
            .iter()
            .any(|edge| (edge.from == oak && edge.to == birch)
                || (edge.from == birch && edge.to == oak)),
        "expected a real sparse connection between the scoped graph papers, got {edges:?}"
    );
    // Clickable in the real split surface: painting the chat keeps the trail open.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(980., 720.));
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| chat.show(ui, &mut panel, &mut cx, false),
    )
    .drop_without_applying_deltas();
    assert!(
        chat.trail.is_open(),
        "painting the split must keep the local trail usable"
    );
    Ok(())
}

#[tokio::test]
async fn trail_reopening_does_not_promote_a_secondary_report_into_the_frozen_answer() -> Result<()>
{
    use crate::flow::{discussions::Origin, research::direction};
    use crate::ui::kit::geometry;
    use rd_store::Table;
    let (dir, mut cx, ctx) = fixture()?;
    let vault = dir.path().join("vault");
    let root = vault.join("论文精读");
    std::fs::create_dir_all(&root)?;
    for name in ["Primary", "Secondary"] {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\ntitle: {name}\n---\nThe review describes another pruning rule."),
        )?;
    }
    cx.bind_vault(&vault)?;
    let project = cx.add_project("Branch study".into());
    cx.change_project(project);
    let mut docs = trail_docs()[..2].to_vec();
    let notes = rd_library::scan(&vault)?.notes;
    let primary = notes.iter().find(|n| n.title == "Primary").unwrap();
    let secondary = notes.iter().find(|n| n.title == "Secondary").unwrap();
    let file = |note: &rd_library::Note| rd_core::FileRef {
        root: cx.vault_id,
        path: note.path.clone(),
    };
    let primary_file = file(primary);
    let report = Passage {
        paper: None,
        text: "The review describes another pruning rule.".into(),
        source: Source::Text {
            file: file(secondary),
            sha: secondary.revision,
            lines: rd_core::LineSpan { start: 4, end: 4 },
        },
    };
    docs[1].reports = vec![primary.id, secondary.id];
    let scope = format!("{}/library", cx.workspace_id);
    for p in &mut docs {
        p.projects.push(project);
        cx.store.put(Table::Paper, &scope, &p.id.to_string(), p)?;
        cx.store.put(
            Table::ProjectPaper,
            &scope,
            &format!("{project}:{}", p.id),
            &(project, p.id),
        )?;
    }
    trail_desk(&mut cx, &docs);
    for p in &mut cx.papers {
        p.projects.push(project);
    }
    cx.papers[1].report = Some(primary_file);
    let mut panel = panel_with(docs.clone());
    Arc::make_mut(&mut panel.catalog).notes = notes;
    cx.note_catalog = Some(panel.catalog.clone());
    let mut round = Round::default();
    for p in &docs {
        round.papers.push(Snapshot::of(p, None));
        round.evidence.push(Passage {
            paper: Some(p.id),
            text: format!("{} explains traversal.", p.meta.title),
            source: Source::Pdf {
                sha: p.meta.sha.unwrap(),
                page: 2,
                boxes: vec![rd_core::Rect10000([10, 20, 300, 400])],
            },
        });
    }
    round.evidence.push(report);
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        round: Some(round),
        ..Default::default()
    };
    chat.finish(&ctx, &mut cx, Origin::Library, Some("Extension: Birch adds pruning to Oak [E1] [E2].\nComparison: The secondary report compares two traversals [E1] [E3].".into()), Default::default());
    let frozen = chat.replies[0].trail.edges.clone();
    assert_eq!(
        frozen.len(),
        1,
        "only the primary report could be attributed at answer time"
    );
    chat.open_turn_trail(&mut panel, &mut cx, &ctx, 0);
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(chat.trail.is_open() && chat.trail.is_turn_graph(&frozen));
    crate::ui::theme::install(&ctx);
    let mut frame = |events| {
        geometry::draw(&ctx, 1150., events, |ui| {
            chat.trail.split(ui, &mut cx, chat.thread);
        })
    };
    let pos = frame(vec![]).button("Apply to AI Research").center();
    for pressed in [true, false] {
        frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    assert_eq!(direction::load(&cx)?.edges, frozen);
    Ok(())
}

#[tokio::test]
async fn local_trail_scope_change_closes_the_trail() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let docs = trail_docs();
    trail_desk(&mut cx, &docs);
    let unrelated = docs[3].id;
    let mut panel = panel_with(docs);
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        ..Default::default()
    };
    open_local_until_open(&mut chat, &mut panel, &mut cx, &ctx).await;
    assert!(chat.trail.is_open());
    panel.selection.insert(unrelated);
    chat.range = Range::Selection;
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(
        !chat.trail.is_open() && chat.trail_capture.is_none(),
        "a scope change must not keep showing the old chain"
    );
    Ok(())
}

#[tokio::test]
async fn named_evolution_query_retrieves_both_named_papers_from_a_large_catalog_without_broadening()
-> Result<()> {
    let (_dir, cx, _ctx) = fixture()?;
    let named = |title: &str, year: &str, key: &str, scheme: &str| {
        let mut paper = test_paper(title, "", "", "");
        paper.meta.year = year.to_owned();
        paper.key = key.to_owned();
        paper.meta.key = key.to_owned();
        paper.meta.scheme_name = scheme.to_owned();
        paper.tags = vec!["vector-search".to_owned()];
        paper.folders = vec!["Vectors".to_owned()];
        paper
    };
    // Canonical papers sit last in catalog order; many later papers merely
    // mention HNSW or ACORN in their titles and must not bury them.
    let mut docs: Vec<Paper> = Vec::new();
    for i in 0..12 {
        docs.push(named(
            &format!("Improvements to HNSW indexing {i}"),
            "2020",
            &format!("FillerH{i}"),
            "Other",
        ));
    }
    for i in 0..6 {
        docs.push(named(
            &format!("Extending ACORN retrieval {i}"),
            "2025",
            &format!("FillerA{i}"),
            "Other",
        ));
    }
    for i in 0..12 {
        docs.push(named(
            &format!("Graph algorithms survey {i}"),
            "2022",
            &format!("FillerG{i}"),
            "Other",
        ));
    }
    let hnsw = named(
        "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs",
        "2018",
        "HNSW2018",
        "HNSW",
    );
    let acorn = named(
        "ACORN: Adaptive Cost-aware Approximate Nearest Neighbor Search over Graphs",
        "2024",
        "ACORN2024",
        "ACORN",
    );
    let (hnsw_id, acorn_id) = (hnsw.id, acorn.id);
    docs.push(hnsw);
    docs.push(acorn);
    assert_eq!(docs.len(), 32);
    let panel = panel_with(docs);
    let chat = Chat {
        query: "How did HNSW and ACORN evolve?".into(),
        ..Default::default()
    };
    let (papers, total) = chat.local_trail_papers(&panel, &cx)?;
    let ids: Vec<PaperId> = papers.iter().map(|paper| paper.id).collect();
    assert_eq!(
        total, 32,
        "the whole current scope is the pool, with no broadening"
    );
    assert!(
        ids.contains(&hnsw_id),
        "HNSW's own paper must be retrieved: {ids:?}"
    );
    assert!(
        ids.contains(&acorn_id),
        "ACORN's own paper must be retrieved: {ids:?}"
    );
    assert!(
        papers.len() <= 12,
        "selection stays capped: {}",
        papers.len()
    );
    assert!(chat.round.is_none());
    Ok(())
}

#[tokio::test]
async fn local_trail_matches_a_chinese_vector_search_question_against_english_papers() -> Result<()>
{
    let (_dir, cx, _) = fixture()?;
    let docs = trail_docs();
    let expected = docs[..3].iter().map(|p| p.id).collect::<Vec<_>>();
    let panel = panel_with(docs);
    let chat = Chat {
        query: "向量搜索的发展脉络".into(),
        ..Default::default()
    };
    let (papers, _) = chat.local_trail_papers(&panel, &cx)?;
    let ids = papers.iter().map(|p| p.id).collect::<Vec<_>>();
    assert_eq!(ids, expected, "do not include the unrelated cooking paper");
    Ok(())
}

#[tokio::test]
async fn eligible_ai_answer_opens_the_trail_once_and_changed_metadata_closes_it() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let docs = trail_docs();
    let graph = docs[..3].to_vec();
    trail_desk(&mut cx, &graph);
    // The panel catalog holds the same objects the snapshots were frozen from.
    let mut panel = panel_with(graph.clone());
    let answer = "Extension: Birch adds pruning to Oak [E1] [E2].\nExtension: Cedar adds streaming to Birch [E2] [E3].";
    let mut chat = finished_trail_chat(
        &mut cx,
        &ctx,
        &graph,
        "How did graph search evolve?",
        answer,
    );
    assert_eq!(chat.replies.len(), 1, "{}", chat.error);
    assert_eq!(
        chat.replies[0].trail.edges.len(),
        2,
        "both excerpt-backed links must be captured"
    );
    assert!(
        chat.trail_auto.is_some(),
        "an evolving chain must be eligible for automatic split"
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(980., 720.));
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| chat.show(ui, &mut panel, &mut cx, false),
    )
    .drop_without_applying_deltas();
    assert!(
        chat.trail.is_open(),
        "eligible answer must auto-open its trail"
    );
    assert!(
        chat.auto_source.is_none() && cx.paired.is_none(),
        "the trail replaces the initial source split"
    );
    assert!(
        chat.trail_auto.is_none(),
        "auto-open must happen once, not every frame"
    );
    cx.papers[0].sha = Some(Revision::of(b"a different version"));
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(
        !chat.trail.is_open(),
        "changed metadata must invalidate, never alias to the new version"
    );
    Ok(())
}

#[tokio::test]
async fn ordinary_answer_keeps_the_existing_source_flow_without_a_trail() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    let docs = trail_docs();
    let graph = docs[..1].to_vec();
    trail_desk(&mut cx, &graph);
    let mut panel = panel_with(graph.clone());
    let mut chat = finished_trail_chat(
        &mut cx,
        &ctx,
        &graph,
        "What does Oak describe about pruning?",
        "Oak describes pruning in the cited passage [E1].",
    );
    assert_eq!(chat.replies.len(), 1, "{}", chat.error);
    assert!(chat.replies[0].trail.edges.is_empty());
    assert!(
        chat.trail_auto.is_none(),
        "an ordinary factual answer must not auto-open a trail"
    );
    assert!(
        chat.auto_source.is_some(),
        "the existing discussion source must be preserved"
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(980., 720.));
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| chat.show(ui, &mut panel, &mut cx, false),
    )
    .drop_without_applying_deltas();
    assert!(
        !chat.trail.is_open(),
        "ordinary answers keep the unsplit conversation"
    );
    assert!(
        cx.paired.is_some()
            || cx
                .queue
                .iter()
                .any(|intent| matches!(intent, Intent::PairSource(_))),
        "the ordinary source split must still be offered"
    );
    Ok(())
}

fn trail_reading(sha: &[u8]) -> crate::flow::trail::Basis {
    crate::flow::trail::Basis::Reading {
        first: (
            Source::Pdf {
                sha: Revision::of(sha),
                page: 1,
                boxes: vec![],
            },
            "first excerpt".into(),
        ),
        second: (
            Source::Pdf {
                sha: Revision::of(sha),
                page: 2,
                boxes: vec![],
            },
            "second excerpt".into(),
        ),
    }
}

#[test]
fn two_hop_chain_requires_distinct_works_and_excerpt_backed_directional_links() {
    use crate::flow::trail::{Basis, Edge, Kind};
    let edge = |from, to, kind, basis| Edge {
        from,
        to,
        kind,
        reason: "specific reuse and change".into(),
        basis,
    };
    let (a, b, c) = (PaperId::new(), PaperId::new(), PaperId::new());
    assert!(trail::has_two_hop_chain(&[
        edge(a, b, Kind::Extension, trail_reading(b"a")),
        edge(b, c, Kind::Extension, trail_reading(b"b")),
    ]));
    assert!(
        !trail::has_two_hop_chain(&[
            edge(
                a,
                b,
                Kind::Adaptation,
                Basis::Passage {
                    page: 3,
                    quote: "We build on the navigable small-world graph by adding pruning.".into(),
                },
            ),
            edge(
                b,
                c,
                Kind::Challenge,
                Basis::Passage {
                    page: 4,
                    quote: "We adapted the pruned graph index for streaming batches.".into(),
                },
            ),
        ]),
        "authored passage clues alone never prove an unprompted method lineage; paired readings are required"
    );
    assert!(
        !trail::has_two_hop_chain(&[
            edge(a, b, Kind::Extension, trail_reading(b"a")),
            edge(b, a, Kind::Extension, trail_reading(b"b")),
        ]),
        "a cycle back to the first work is not a three-work chain"
    );
    assert!(!trail::has_two_hop_chain(&[
        edge(a, b, Kind::Related, trail_reading(b"a")),
        edge(b, c, Kind::Related, trail_reading(b"b")),
    ]));
    assert!(!trail::has_two_hop_chain(&[
        edge(a, b, Kind::Extension, Basis::Reference { page: 2 }),
        edge(b, c, Kind::Extension, Basis::Reference { page: 3 }),
    ]));
    assert!(!trail::has_two_hop_chain(&[
        edge(a, b, Kind::Extension, Basis::Similarity),
        edge(b, c, Kind::Extension, Basis::Similarity),
    ]));
    assert!(
        !trail::has_two_hop_chain(&[
            edge(a, b, Kind::Extension, Basis::Record),
            edge(b, c, Kind::Extension, Basis::Record),
        ]),
        "tentative records alone are not an excerpt-backed chain; the requested flow handles them"
    );
    assert!(!trail::has_two_hop_chain(&[edge(
        a,
        b,
        Kind::Extension,
        trail_reading(b"a")
    )]));
}

#[test]
fn induced_promotes_strong_proof_before_the_cap_regardless_of_supplied_order() {
    use crate::flow::trail::{Basis, Edge, Kind};
    let frozen = |id: PaperId| TrailPaper {
        id,
        sha: None,
        key: String::new(),
        title: String::new(),
        year: String::new(),
        project_pick: false,
    };
    let (a, b, c) = (PaperId::new(), PaperId::new(), PaperId::new());
    let papers = vec![frozen(a), frozen(b), frozen(c)];
    let weak = |from: PaperId, to: PaperId| Edge {
        from,
        to,
        kind: Kind::Related,
        reason: "shared tag".into(),
        basis: Basis::Similarity,
    };
    let strong = Edge {
        from: a,
        to: b,
        kind: Kind::Extension,
        reason: "reuses the index and changes pruning".into(),
        basis: trail_reading(b"strong"),
    };
    let kept = trail::induced(vec![weak(a, b), weak(b, c), weak(a, c), strong], &papers, 1);
    assert_eq!(kept.len(), 1);
    assert!(
        matches!(kept[0].basis, Basis::Reading { .. }),
        "the excerpt-backed link must survive the cap, got {:?}",
        kept[0].basis
    );
    assert_eq!((kept[0].from, kept[0].to), (a, b));
}

fn sidebar_labels(
    ctx: &Context,
    panel: &mut Panel,
    cx: &mut Desk,
    screen: egui::Rect,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| {
        ui.set_max_width(245.);
        panel.sidebar(ui, cx);
    });
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::Shape::Text(t) = &shape.shape else {
                return None;
            };
            let bounds = t.galley.mesh_bounds.translate(t.pos.to_vec2());
            (!t.galley.elided
                && screen
                    .intersect(shape.clip_rect)
                    .expand(1.)
                    .contains_rect(bounds))
            .then(|| (t.galley.text().to_owned(), bounds))
        })
        .collect();
    output.drop_without_applying_deltas();
    labels
}

fn click_sidebar_text(
    ctx: &Context,
    panel: &mut Panel,
    cx: &mut Desk,
    screen: egui::Rect,
    text: &str,
) -> Vec<(String, egui::Rect)> {
    use egui::{Event, Modifiers, PointerButton};
    let labels = sidebar_labels(ctx, panel, cx, screen, vec![]);
    let pos = labels
        .iter()
        .find(|(seen, _)| seen == text)
        .map(|(_, bounds)| bounds.center())
        .unwrap_or_else(|| panic!("Missing sidebar label {text}; {labels:?}"));
    let mut latest = labels;
    for pressed in [true, false] {
        latest = sidebar_labels(
            ctx,
            panel,
            cx,
            screen,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    latest
}

fn sidebar_rect<'a>(labels: &'a [(String, egui::Rect)], text: &str) -> Option<&'a egui::Rect> {
    labels
        .iter()
        .find(|(seen, _)| seen == text)
        .map(|(_, bounds)| bounds)
}

#[tokio::test]
async fn recent_chats_sit_close_to_chat_before_filters_and_expand_on_demand() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let mut panel = panel_with(vec![]);
    panel.chat = Chat {
        thread: rd_core::TaskId::new(),
        query: "Active thread".into(),
        ..Default::default()
    };
    for n in 1..=6 {
        panel.recent_chats.push(Chat {
            thread: rd_core::TaskId::new(),
            query: format!("Thread {n}"),
            ..Default::default()
        });
    }
    // The smallest supported window: the bounded history must leave the
    // filters reachable instead of reserving the whole rail height.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720., 480.));
    let labels = sidebar_labels(&ctx, &mut panel, &mut cx, screen, vec![]);
    let chat_nav = sidebar_rect(&labels, tr!("Chat", "对话")).expect("chat destination");
    let recent = sidebar_rect(&labels, tr!("Recent chats", "最近会话")).expect("recent section");
    let browse = sidebar_rect(&labels, tr!("Browse", "浏览")).expect("filters after history");
    assert!(
        chat_nav.center().y < recent.center().y && recent.center().y < browse.center().y,
        "history belongs between Chat and the filters: {labels:?}"
    );
    assert!(
        browse.center().y - recent.center().y < 240.,
        "inline history must stay bounded: {labels:?}"
    );
    for title in ["Active thread", "Thread 6", "Thread 5", "Thread 4"] {
        assert!(
            sidebar_rect(&labels, title).is_some(),
            "missing {title}: {labels:?}"
        );
    }
    for title in ["Thread 3", "Thread 2", "Thread 1"] {
        assert!(
            sidebar_rect(&labels, title).is_none(),
            "inline row {title} overflows the cap"
        );
    }
    let show_all = trf!("Show all {} chats", "显示全部 {} 个会话", 6);
    assert!(
        sidebar_rect(&labels, &show_all).is_some(),
        "all history must stay discoverable"
    );

    click_sidebar_text(&ctx, &mut panel, &mut cx, screen, &show_all);
    assert_eq!(
        panel.chat.query, "Active thread",
        "expanding must not switch threads"
    );
    // The expanded rows land on the frame after the toggle click.
    let labels = sidebar_labels(&ctx, &mut panel, &mut cx, screen, vec![]);
    for title in ["Thread 3", "Thread 2", "Thread 1"] {
        assert!(
            sidebar_rect(&labels, title).is_some(),
            "expanded row {title} missing"
        );
    }
    assert!(sidebar_rect(&labels, tr!("Show fewer chats", "收起会话")).is_some());

    click_sidebar_text(&ctx, &mut panel, &mut cx, screen, "Thread 1");
    assert_eq!(panel.chat.query, "Thread 1");
    assert!(
        panel.chat.round.is_none(),
        "selecting a thread never submits it"
    );
    assert!(
        panel
            .recent_chats
            .iter()
            .any(|chat| chat.query == "Active thread"),
        "the previous draft/thread is parked, not dropped or sent"
    );
    assert!(
        cx.queue
            .iter()
            .all(|intent| matches!(intent, Intent::LibraryCenter))
    );
    Ok(())
}

#[tokio::test]
async fn empty_history_reserves_no_section_in_the_library_rail() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720., 480.));
    let mut panel = panel_with(vec![]);
    let labels = sidebar_labels(&ctx, &mut panel, &mut cx, screen, vec![]);
    assert!(sidebar_rect(&labels, tr!("Recent chats", "最近会话")).is_none());
    let browse = sidebar_rect(&labels, tr!("Browse", "浏览")).expect("filters");
    assert!(
        browse.center().y < 180.,
        "no phantom history gap: {labels:?}"
    );

    let mut panel = panel_with(vec![]);
    panel.chat = Chat {
        query: "Only thread".into(),
        ..Default::default()
    };
    let labels = sidebar_labels(&ctx, &mut panel, &mut cx, screen, vec![]);
    assert!(sidebar_rect(&labels, tr!("Recent chats", "最近会话")).is_some());
    assert!(sidebar_rect(&labels, "Only thread").is_some());
    assert!(
        labels
            .iter()
            .all(|(text, _)| !text.contains("Show all") && !text.contains("显示全部")),
        "a short history needs no expansion row: {labels:?}"
    );
    let browse = sidebar_rect(&labels, tr!("Browse", "浏览")).expect("filters");
    let only = sidebar_rect(&labels, "Only thread").expect("active thread");
    assert!(
        browse.center().y - only.center().y < 90.,
        "filters follow immediately: {labels:?}"
    );
    Ok(())
}

fn race_capture(
    cx: &Desk,
    chat: &Chat,
    panel: &Panel,
    papers: &[Paper],
    local: bool,
) -> trail::TrailCapture {
    trail::TrailCapture {
        workspace: cx.workspace_id,
        thread: chat.thread,
        project: None,
        papers: papers
            .iter()
            .map(|paper| TrailPaper {
                id: paper.id,
                sha: paper.meta.sha,
                key: paper.key.clone(),
                title: paper.meta.title.clone(),
                year: paper.meta.year.clone(),
                project_pick: false,
            })
            .collect(),
        local: local.then(|| chat.local_scope(panel, cx)),
    }
}

#[tokio::test]
async fn pending_local_trace_is_cleared_when_a_model_round_starts() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let docs = trail_docs()[..2].to_vec();
    trail_desk(&mut cx, &docs);
    let mut panel = panel_with(docs.clone());
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        ..Default::default()
    };
    chat.trail_pending = Some(trail::TrailState {
        capture: race_capture(&cx, &chat, &panel, &docs, true),
        edges: vec![],
    });
    // Phase transition: the same question is submitted for model review.
    chat.round = Some(Round::default());
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(
        chat.trail_pending.is_none(),
        "pending local result must not complete during approval"
    );
    assert!(
        !chat.trail.is_open(),
        "superseded local trace must not open"
    );
    assert_eq!(
        chat.query, "How did graph search evolve?",
        "the draft is preserved"
    );
    assert!(
        chat.round.is_some(),
        "polling must not drop the pending round"
    );
    // A turn-origin pending is independent: it parks, it is not discarded.
    chat.trail_pending = Some(trail::TrailState {
        capture: race_capture(&cx, &chat, &panel, &docs, false),
        edges: vec![],
    });
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(
        chat.trail_pending.is_some(),
        "turn-origin pending parks until the round ends"
    );
    assert!(!chat.trail.is_open());
    Ok(())
}

#[tokio::test]
async fn stale_local_pane_close_cannot_discard_newer_auto_trail() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let graph = trail_docs()[..3].to_vec();
    trail_desk(&mut cx, &graph);
    let mut panel = panel_with(graph.clone());
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        ..Default::default()
    };
    let local = race_capture(&cx, &chat, &panel, &graph[..2], true);
    let flow = trail::flow_papers(Some(&panel), &cx, &local).expect("local papers validate");
    chat.trail.open(&cx, chat.thread, false, flow, vec![]);
    chat.trail_capture = Some(local);
    chat.trail_auto = Some(trail::TrailState {
        capture: race_capture(&cx, &chat, &panel, &graph, false),
        edges: vec![],
    });
    // Phase transition: the model reply finished and cleared the draft,
    // which stales the local fingerprint captured before submission.
    chat.query.clear();
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(chat.trail.is_open(), "the newer auto trail must open");
    let opened = chat.trail_capture.as_ref().expect("auto capture kept");
    assert_eq!(
        opened
            .papers
            .iter()
            .map(|paper| paper.id)
            .collect::<Vec<_>>(),
        graph.iter().map(|paper| paper.id).collect::<Vec<_>>(),
        "opened pane is the newer turn's trail, not the stale local one"
    );
    assert!(chat.trail_auto.is_none());
    Ok(())
}

#[tokio::test]
async fn pending_local_completion_never_clobbers_newer_auto_trail() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let graph = trail_docs()[..3].to_vec();
    trail_desk(&mut cx, &graph);
    let mut panel = panel_with(graph.clone());
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        ..Default::default()
    };
    chat.trail_pending = Some(trail::TrailState {
        capture: race_capture(&cx, &chat, &panel, &graph[..2], true),
        edges: vec![],
    });
    chat.trail_auto = Some(trail::TrailState {
        capture: race_capture(&cx, &chat, &panel, &graph, false),
        edges: vec![],
    });
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(chat.trail.is_open());
    assert!(
        chat.trail_pending.is_none(),
        "older pending result is superseded"
    );
    let opened = chat.trail_capture.as_ref().expect("auto capture kept");
    assert_eq!(
        opened
            .papers
            .iter()
            .map(|paper| paper.id)
            .collect::<Vec<_>>(),
        graph.iter().map(|paper| paper.id).collect::<Vec<_>>()
    );
    assert_eq!(
        chat.query, "How did graph search evolve?",
        "the draft is preserved"
    );
    Ok(())
}

#[tokio::test]
async fn round_start_preserves_an_already_open_user_trail_and_draft() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let docs = trail_docs()[..2].to_vec();
    trail_desk(&mut cx, &docs);
    let mut panel = panel_with(docs.clone());
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        ..Default::default()
    };
    let local = race_capture(&cx, &chat, &panel, &docs, true);
    let flow = trail::flow_papers(Some(&panel), &cx, &local).expect("local papers validate");
    chat.trail.open(&cx, chat.thread, false, flow, vec![]);
    chat.trail_capture = Some(local);
    chat.round = Some(Round::default());
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(
        chat.trail.is_open(),
        "an already-displayed user-chosen pane is preserved"
    );
    assert_eq!(
        chat.trail_capture
            .as_ref()
            .expect("capture kept")
            .papers
            .iter()
            .map(|paper| paper.id)
            .collect::<Vec<_>>(),
        docs.iter().map(|paper| paper.id).collect::<Vec<_>>()
    );
    assert_eq!(
        chat.query, "How did graph search evolve?",
        "the draft is preserved"
    );
    Ok(())
}

#[tokio::test]
async fn explicit_mentions_pending_trail_survives_unrelated_scan_churn() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    let docs = trail_docs();
    let mut subset = vec![docs[0].clone(), docs[1].clone()];
    // Detached digests keep the bibliography read settled in one call, so
    // the pending receipt lands on the next poll (see the local-trace test).
    for paper in &mut subset {
        paper.meta.sha = None;
        paper.versions.clear();
    }
    trail_desk(&mut cx, &subset);
    let mut panel = panel_with(subset.clone());
    panel.relations = Arc::new(crate::flow::library::relations::Index::build(
        &panel.catalog,
    ));
    panel.bound = Some((cx.vault_id, cx.project_id));
    let ids: Vec<PaperId> = subset.iter().map(|paper| paper.id).collect();
    let mut chat = Chat {
        query: "How did graph search evolve?".into(),
        mentions: ids.clone(),
        range: Range::All,
        ..Default::default()
    };
    chat.trail_pending = Some(trail::TrailState {
        capture: race_capture(&cx, &chat, &panel, &subset, true),
        edges: vec![],
    });
    // Unrelated scan churn only: a new source generation, a reshaped hit
    // list and a selection change. The explicitly pinned mentions — the
    // actual trail pool — did not move, so the receipt must still land in
    // the split instead of being discarded as a scope change.
    panel.source_generation = panel.source_generation.wrapping_add(1);
    panel.hits = subset
        .iter()
        .map(|paper| rd_library::Hit {
            paper: paper.id,
            note: None,
            page: None,
            field: rd_library::HitField::Unfiltered,
            snippet: String::new(),
        })
        .collect();
    panel.selection.insert(docs[3].id);
    chat.poll_trail(&mut panel, &mut cx, &ctx);
    assert!(
        chat.trail.is_open() && chat.trail_open(),
        "pending receipt for explicit mentions must open despite scan churn: {} / {}",
        chat.error,
        chat.info
    );
    assert!(chat.trail_pending.is_none(), "the receipt is consumed once");
    assert!(chat.error.is_empty(), "no scope-change error may be posted");
    let capture = chat
        .trail_capture
        .as_ref()
        .expect("opened trail keeps its capture");
    assert_eq!(
        capture
            .papers
            .iter()
            .map(|paper| paper.id)
            .collect::<Vec<_>>(),
        ids,
        "the opened pane shows exactly the pinned mentions"
    );
    assert_eq!(
        chat.query, "How did graph search evolve?",
        "the draft is preserved"
    );
    Ok(())
}

#[tokio::test]
async fn multi_attachment_draft_composes_at_top_without_hero_or_clipped_toolbar() -> Result<()> {
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let mut docs = trail_docs();
    while docs.len() < 6 {
        let n = docs.len();
        docs.push(test_paper(&format!("Extra Topic Paper {n}"), "", "", ""));
    }
    trail_desk(&mut cx, &docs);
    let mut panel = panel_with(docs.clone());
    cx.note_catalog = Some(panel.catalog.clone());
    let first_line = "Compare the attached papers mechanism by mechanism.";
    let mut chat = Chat {
        query: format!(
            "{first_line}\nDifferences and assumptions for each side.\nReported results only where supported."
        ),
        mentions: docs.iter().map(|paper| paper.id).collect(),
        ..Default::default()
    };
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440., 900.));
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| chat.show(ui, &mut panel, &mut cx, false),
    );
    let labels: Vec<(String, egui::Rect)> = output
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::Shape::Text(t) = &shape.shape else {
                return None;
            };
            let bounds = t.galley.mesh_bounds.translate(t.pos.to_vec2());
            (!t.galley.elided
                && screen
                    .intersect(shape.clip_rect)
                    .expand(1.)
                    .contains_rect(bounds))
            .then(|| (t.galley.text().to_owned(), bounds))
        })
        .collect();
    output.drop_without_applying_deltas();
    assert!(
        labels
            .iter()
            .all(|(text, _)| text.as_str() != tr!("Attached sources", "已引用的资料")),
        "a draft with attachments must not sit behind the empty-state hero: {labels:?}"
    );
    let draft = labels
        .iter()
        .find(|(text, _)| text.contains(first_line))
        .expect("the draft editor text must be painted inside the viewport");
    assert!(
        draft.1.top() < 400.,
        "the editor must compose near the top, not behind the hero: {:?}",
        draft.1
    );
    assert!(
        labels.iter().any(|(text, _)| text.contains("PDF")),
        "the composer toolbar (PDF toggle beside send) must stay in view: {labels:?}"
    );
    Ok(())
}

#[tokio::test]
async fn clicking_the_second_same_source_citation_highlights_its_own_claim() -> Result<()> {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
    let (_dir, mut cx, ctx) = fixture()?;
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|s| s.animation_time = 0.);
    let paper = test_paper("Graph search", "1603.09320", "", "");
    let id = paper.id;
    let sha = Revision::of(b"graph");
    cx.papers.push(crate::desk::PaperInfo {
        id,
        title: paper.meta.title.clone(),
        key: "Graph".into(),
        projects: vec![],
        sha: Some(sha),
        pdf: None,
        report: None,
        bibtex: String::new(),
    });
    let mut panel = panel_with(vec![paper]);
    let source = Source::Pdf {
        sha,
        page: 3,
        boxes: vec![],
    };
    let passage = |text: &str| Passage {
        paper: Some(id),
        source: source.clone(),
        text: text.to_owned(),
    };
    let mut chat = Chat {
        replies: vec![Exchange {
            trail: Default::default(),
            details: Default::default(),
            query: "Compare".into(),
            model: "Reader".into(),
            local: false,
            coverage: String::new(),
            lines: vec![],
            papers: vec![(id, Some(sha), "Graph search".into())],
            evidence: vec![passage("first passage"), passage("second passage")],
            answer: "First claim [E1]. Second claim [E2].".into(),
            discussion: Some(rd_core::TaskId::new()),
        }],
        ..Default::default()
    };
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(980., 720.));
    let mut render = |cx: &mut Desk, chat: &mut Chat, events: Vec<Event>| {
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| chat.show(ui, &mut panel, cx, false),
        );
        let labels: Vec<(String, Rect, bool)> = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                let bounds = t.galley.mesh_bounds.translate(t.pos.to_vec2());
                (!t.galley.elided
                    && screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(bounds))
                .then(|| {
                    (
                        t.galley.text().to_owned(),
                        bounds,
                        t.galley
                            .job
                            .sections
                            .iter()
                            .any(|s| s.format.background != egui::Color32::TRANSPARENT),
                    )
                })
            })
            .collect();
        output.drop_without_applying_deltas();
        labels
    };
    let labels = render(&mut cx, &mut chat, vec![]);
    let marker = labels
        .iter()
        .find(|(text, _, _)| text.starts_with("E2 ·"))
        .expect("E2 marker must be painted")
        .1
        .center();
    for pressed in [true, false] {
        render(
            &mut cx,
            &mut chat,
            vec![
                Event::PointerMoved(marker),
                Event::PointerButton {
                    pos: marker,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    let Some(request) = cx.queue.iter().find_map(|intent| {
        if let Intent::PairSource(request) = intent {
            Some((**request).clone())
        } else {
            None
        }
    }) else {
        panic!("clicking E2 must pair its source: {:?}", cx.queue)
    };
    let mut paired = crate::ui::paired::Workspace::default();
    paired.open(&mut cx, crate::ui::paired::Host::Library, request);
    assert!(
        cx.paired.is_some(),
        "opening the source must set paired state"
    );
    let labels = render(&mut cx, &mut chat, vec![]);
    let highlighted: Vec<&str> = labels
        .iter()
        .filter(|(_, _, marked)| *marked)
        .map(|(text, _, _)| text.as_str())
        .collect();
    assert!(
        highlighted.iter().any(|text| text.contains("Second claim")),
        "the clicked E2 claim must be highlighted on the way back: {highlighted:?}"
    );
    assert!(
        !highlighted.iter().any(|text| text.contains("First claim")),
        "the E1 claim must not steal the E2 highlight: {highlighted:?}"
    );
    Ok(())
}
