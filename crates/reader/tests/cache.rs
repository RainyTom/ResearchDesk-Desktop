use rd_core::{ProjectId, ProviderId, ProviderKind, Rect10000, Revision, RouteSnapshot};
use rd_reader::*;
use std::{collections::BTreeMap, sync::Arc};

fn route() -> RouteSnapshot {
    RouteSnapshot {
        provider_id: ProviderId::new(),
        kind: ProviderKind::LocalEndpoint,
        base_url: "http://127.0.0.1:7890/v1".into(),
        revision: 7,
        model_id: "translation".into(),
        weights: None,
        workspace: None,
    }
}

fn page(version: &str, n: u32) -> Arc<PageLayout> {
    let glyphs: Vec<_> = "Index 32 has $x_2$ [12] and https://example.org/q1"
        .chars()
        .enumerate()
        .map(|(i, ch)| {
            let left = 500 + i as u16 * 80;
            Glyph {
                ch,
                bounds: Rect10000([left, 900, left + 76, 1000]),
                baseline: 990,
                size_pt: 10.0,
            }
        })
        .collect();
    Arc::new(PageLayout::new(
        Revision::of(version.as_bytes()),
        n,
        &glyphs,
        vec![],
    ))
}

#[test]
fn verification_cannot_follow_selection_within_the_same_paragraph() {
    let p = page("paragraph", 1);
    let first = p.select([520, 950], [850, 950], SelectMode::Text).unwrap();
    let second = p
        .select([1000, 950], [1100, 950], SelectMode::Text)
        .unwrap();
    assert_eq!(first.block, second.block);
    let mut review = SelectionReview::default();
    review.confirm(&first, true);
    assert!(review.evidence(&first).verified);
    assert!(!review.evidence(&second).verified);
    review.selection_changed(Some(&second));
    assert!(!review.evidence(&first).verified);
}

#[test]
fn proofread_draft_rejects_another_paragraph_model_and_glossary() {
    let mut p = (*page("article", 1)).clone();
    let first = p.blocks[0].id;
    p.designate(Rect10000([500, 2000, 3500, 2200]), "Another paragraph.")
        .unwrap();
    let a = p.blocks.iter().find(|b| b.id == first).unwrap();
    let b = p.blocks.iter().find(|b| b.id != first).unwrap();
    let route = route();
    let glossary = Glossary::default();
    let cache = TranslationCache::default();
    let mut draft = ProofreadDraft::open(a, 1, &route, &glossary, &cache);
    draft.text = "译文 32".into();
    assert!(draft.save(b, 1, &route, &glossary, &cache).is_err());
    let mut newer = route.clone();
    newer.revision += 1;
    assert!(draft.save(a, 1, &newer, &glossary, &cache).is_err());
    let changed = Glossary::from([("Index".into(), "索引".into())]);
    assert!(draft.save(a, 1, &route, &changed, &cache).is_err());
    assert_eq!(
        draft
            .save(a, 1, &route, &glossary, &cache)
            .unwrap()
            .key
            .block,
        first
    );
}

#[test]
fn replacing_pdf_before_first_reply_revokes_the_next_same_page_call() -> rd_core::Result<()> {
    use rd_core::{Decision, Disclosure, Effect, Message, ModelRequest, Scope};
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
    };
    let tmp = tempfile::Builder::new().prefix("rd-calls-").tempdir()?;
    let path = tmp.path().join("approved.pdf");
    let original = xtask::fixtures::paper_pdf();
    fs::write(&path, &original)?;
    let sha = Revision::of(&original);
    let mut layout = PageLayout::new(sha, 1, &[], vec![]);
    layout.designate(Rect10000([100, 100, 400, 140]), "Second paragraph")?;
    layout.designate(Rect10000([100, 200, 400, 240]), "First paragraph")?;
    let server = TcpListener::bind(("127.0.0.1", 0))?;
    let mut route = route();
    route.base_url = format!("http://{}", server.local_addr()?);
    let jobs: Vec<_> = layout
        .blocks
        .iter()
        .map(|b| TranslationJob::new(b, 1, &route, &Glossary::default()))
        .collect();
    let requests = jobs
        .iter()
        .map(|j| ModelRequest {
            system: None,
            messages: vec![Message {
                role: "user".into(),
                content: j.request.text.clone(),
            }],
        })
        .collect();
    let gate = rd_platform::Gate::default();
    let proposal = gate.stage(
        Scope::default(),
        Effect::Send(Disclosure {
            route,
            requests,
            description: "two paragraphs".into(),
        }),
    );
    let permit = gate.decide(proposal, Decision::Approve)?.unwrap();
    let mut batch = ApprovedBatch::new(permit, jobs, path.clone(), sha)?;
    let mut client = TcpStream::connect(server.local_addr()?)?;
    let (peer, _) = server.accept()?;
    let mut rows = BufReader::new(peer).lines();
    let (_, first) = batch.take_next(None)?;
    let (_, request) = first.try_into_parts()?;
    writeln!(client, "{}", request.messages[0].content)?;
    assert_eq!(rows.next().unwrap()?, "First paragraph");
    fs::write(&path, b"another version before first reply")?;
    let second = batch.take_next(None);
    if let Ok((_, ticket)) = second.as_ref() {
        panic!("unexpected second ticket for {}", ticket.route().model_id);
    }
    assert!(matches!(second, Err(rd_core::DeskError::Conflict(_))));
    fs::write(&path, &original)?;
    assert!(batch.take_next(None).is_err());
    drop(client);
    assert!(rows.next().is_none());
    Ok(())
}

#[test]
fn cancelling_then_reopening_only_queues_missing_matching_profile() {
    let first = page("article", 1);
    let pages = [first.clone(), page("article", 2), first];
    let profile = route();
    let glossary = BTreeMap::from([("Index".into(), "索引".into())]);
    let jobs = |cache: &TranslationCache, route: &RouteSnapshot, glossary: &Glossary| {
        plan_translation(
            Selection {
                pages: &pages,
                current: 2,
                selected: None,
                extent: Extent::Document,
                cache,
            },
            route,
            glossary,
        )
    };
    let mut cache = TranslationCache::default();
    let all = jobs(&cache, &profile, &glossary);
    assert_eq!(all.iter().map(|job| job.page).collect::<Vec<_>>(), [2, 1]);
    let first = &all[0];
    assert_eq!(
        first.request.protected_spans,
        ["32", "$x_2$", "[12]", "https://example.org/q1"]
    );
    let reply = first.request.text.replace("Index", "索引");
    let record = first.finish(&reply);
    assert!(record.complete());
    assert_eq!(
        record.text,
        "索引 32 has $x_2$ [12] and https://example.org/q1"
    );
    cache.insert(record);
    let saved = serde_json::to_vec(&cache).unwrap();
    let cache: TranslationCache = serde_json::from_slice(&saved).unwrap();
    let missing = jobs(&cache, &profile, &glossary);
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].page, 1);
    let mut changed = profile.clone();
    changed.revision += 1;
    assert_eq!(jobs(&cache, &changed, &glossary).len(), 2);
    changed = profile.clone();
    changed.model_id = "new".into();
    assert_eq!(jobs(&cache, &changed, &glossary).len(), 2);
    let mut terms = glossary.clone();
    terms.insert("missing".into(), "无关".into());
    assert_eq!(jobs(&cache, &profile, &terms).len(), 1);
    terms.insert("Index".into(), "下标".into());
    assert_eq!(jobs(&cache, &profile, &terms).len(), 2);
    assert_ne!(page("revised", 2).blocks[0].id, first.request.id);
}

#[test]
fn resume_and_late_replies_stay_with_the_requested_language() {
    let pages = [page("languages", 1)];
    let block = &pages[0].blocks[0];
    let mut profile = route();
    profile.kind = ProviderKind::ManagedGguf;
    profile.weights = Some(Revision::of(b"translator"));
    let glossary = Glossary::new();
    let jobs = |cache: &TranslationCache| {
        plan_translation(
            Selection {
                pages: &pages,
                current: 1,
                selected: None,
                extent: Extent::Document,
                cache,
            },
            &profile,
            &glossary,
        )
    };
    let mut cache = TranslationCache::default();
    let zh = TranslationJob::new(block, 1, &profile, &glossary);
    cache.set_language(TargetLanguage::French);
    cache.insert(zh.finish(&zh.request.text.replace("Index", "索引")));
    assert!(cache.current(block, &profile, &glossary).is_none());
    let fr = jobs(&cache).pop().unwrap();
    assert_eq!(fr.request.target_language, "法语");
    assert_eq!(fr.key.target_language, "法语");
    assert_eq!(fr.request.protected_spans, zh.request.protected_spans);
    let mut reply = fr.finish(&fr.request.text.replace("Index", "Indice"));
    reply.reported_model = Some("translator-fr".into());
    cache.insert(reply);
    assert!(jobs(&cache).is_empty());

    let bytes = serde_json::to_vec(&cache).unwrap();
    let mut restored: TranslationCache = serde_json::from_slice(&bytes).unwrap();
    let original = restored.current(block, &profile, &glossary).unwrap();
    assert!(original.text.starts_with("索引"));
    restored.set_language(TargetLanguage::French);
    let mut restarted = profile.clone();
    restarted.base_url = "http://127.0.0.1:8888/v1".into();
    let record = restored.current(block, &restarted, &glossary).unwrap();
    assert!(record.text.starts_with("Indice"));
    assert_eq!(record.reported_model.as_deref(), Some("translator-fr"));
    restored.set_language(TargetLanguage::TraditionalChinese);
    assert_eq!(jobs(&restored)[0].request.target_language, "繁体中文");
    assert_eq!(restored.versions(block.id).count(), 2);
    assert_eq!(serde_json::to_vec(&restored).unwrap(), bytes);
}

#[test]
fn proofreading_cannot_commit_another_language_or_inherit_its_revision() {
    let p = page("proof", 1);
    let block = &p.blocks[0];
    let route = route();
    let glossary = Glossary::new();
    let mut cache = TranslationCache::default();
    let zh = TranslationJob::new(block, 1, &route, &glossary);
    cache.insert(zh.correct("索引 32", &cache).unwrap());
    let draft = ProofreadDraft::open(block, 1, &route, &glossary, &cache);
    cache.set_language(TargetLanguage::Japanese);
    assert!(draft.save(block, 1, &route, &glossary, &cache).is_err());
    assert!(zh.correct("索引 32", &cache).is_err());
    let mut ja = ProofreadDraft::open(block, 1, &route, &glossary, &cache);
    assert!(ja.text.is_empty());
    ja.text = "インデックス 32".into();
    let row = ja.save(block, 1, &route, &glossary, &cache).unwrap();
    assert_eq!(row.manual_version, 1);
    assert_eq!(row.key.target_language, "日语");
    cache.insert(row);
    cache.set_language(TargetLanguage::SimplifiedChinese);
    let original = cache.current(block, &route, &glossary).unwrap();
    assert_eq!(original.text, "索引 32");
}

#[test]
fn review_candidate_is_manual_only_and_preserves_the_flagged_record() {
    let layout = page("protected", 1);
    let block = &layout.blocks[0];
    let route = route();
    let terms = Glossary::default();
    let mut cache = TranslationCache::default();
    let job = TranslationJob::new(block, 1, &route, &terms);
    let reply = "索引 ⟦RD1⟧ 与 ⟦RD0⟧，出处 ⟦RD2⟧ 和 ⟦RD3⟧";
    let row = job.finish(reply);
    assert!(!row.complete());
    cache.insert(row);
    let draft = ProofreadDraft::open(block, 1, &route, &terms, &cache);
    assert_eq!(
        draft.text,
        "索引 $x_2$ 与 32，出处 [12] 和 https://example.org/q1"
    );
    assert_eq!(cache.history()[0].text, reply);
    assert!(!cache.history()[0].complete());
    let revised = draft.save(block, 1, &route, &terms, &cache).unwrap();
    assert!(revised.complete());
    assert_eq!(revised.manual_version, 1);
    cache.insert(job.finish("Missing ⟦RD0⟧"));
    assert!(ProofreadDraft::open(block, 1, &route, &terms, &cache)
        .text
        .is_empty());
}

#[test]
fn corrupted_replies_are_inspectable_but_do_not_resume_as_success() {
    let pages = [page("a", 1)];
    let mut cache = TranslationCache::default();
    let profile = route();
    let id = pages[0].blocks[0].id;
    let jobs = |cache: &TranslationCache| {
        plan_translation(
            Selection {
                pages: &pages,
                current: 1,
                selected: Some(id),
                extent: Extent::Selection,
                cache,
            },
            &profile,
            &Glossary::default(),
        )
    };
    let job = jobs(&cache).pop().unwrap();
    for reply in [
        "索引 33".to_owned(),
        job.request.text.repeat(2),
        format!("{} 44", job.request.text),
    ] {
        let rejected = job.finish(&reply);
        assert!(!rejected.complete());
        cache.insert(rejected);
        assert_eq!(jobs(&cache).len(), 1);
    }
    let corrected = job.correct("人工校译 32", &cache).unwrap();
    assert_eq!(corrected.manual_version, 1);
    cache.insert(corrected);
    assert!(jobs(&cache).is_empty());
    let next = job.correct("第二次人工校译 32", &cache).unwrap();
    assert_eq!(next.manual_version, 2);
}

#[test]
fn both_panes_reference_one_private_original_language_annotation() {
    let page = page("raw", 1);
    let start = [520, 950];
    let original = page.select(start, start, SelectMode::Text).unwrap();
    let mirror = page.select(start, start, SelectMode::Translated).unwrap();
    assert_eq!(original, mirror);
    let owner = ProjectId::new();
    let other = ProjectId::new();
    let mut mark = Annotation::new(
        owner,
        original.clone(),
        MarkStyle::Underline,
        "比较候选".into(),
    );
    assert_eq!(mark.anchor.evidence().source, mirror.evidence().source);
    assert!(mark.visible_to(owner, page.sha));
    assert!(!mark.visible_to(other, page.sha));
    mark.shared = true;
    assert!(mark.visible_to(other, page.sha));
    assert!(!mark.visible_to(owner, Revision::of(b"updated")));
    assert_eq!(mark.anchor.excerpt, page.blocks[0].text);
}
