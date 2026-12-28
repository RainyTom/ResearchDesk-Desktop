use super::*;
use crate::desk::PaperInfo;
use rd_core::{LineSpan, PaperId, RelPath, RunId, Stream};
use tokio::runtime::Handle;

fn paper(sha: Revision, projects: Vec<ProjectId>) -> PaperInfo {
    PaperInfo {
        id: PaperId::new(),
        title: "Native source".into(),
        key: "source".into(),
        bibtex: String::new(),
        report: None,
        pdf: None,
        sha: Some(sha),
        projects,
    }
}

fn anchor(sha: Revision) -> Anchor {
    Anchor {
        source: Source::Pdf {
            sha,
            page: 3,
            boxes: vec![Rect10000([10, 20, 210, 120])],
        },
        excerpt: "Table 1. Twelve subjects participated.".into(),
        ordinal: None,
    }
}

fn turn(cx: &Desk, sha: Revision) -> Discussion {
    Discussion {
        id: TaskId::new(),
        workspace: cx.workspace_id,
        project: cx.has_project().then_some(cx.project_id),
        origin: Origin::Reader(sha),
        query: "How many participants?".into(),
        answer: "Twelve participants. [E1]".into(),
        model: "Reviewed model".into(),
        anchors: vec![anchor(sha)],
    }
}

async fn settle(cx: &mut Desk) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !cx.discussions.pending.is_empty() {
            tokio::task::yield_now().await;
            cx.poll_discussions();
        }
    })
    .await
    .expect("discussion worker did not finish");
}

#[tokio::test]
async fn reopen_preserves_the_exact_turn_and_confirmed_unlink_only_removes_that_turn() -> Result<()>
{
    let dir = tempfile::Builder::new().prefix("rd-links-").tempdir()?;
    let ctx = egui::Context::default();
    let sha = Revision::of(b"version one");
    let other = Revision::of(b"another paper");
    let open = || -> Result<Desk> {
        let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
        cx.papers = vec![paper(sha, vec![]), paper(other, vec![])];
        Ok(cx)
    };
    let mut cx = open()?;
    let first = turn(&cx, sha);
    let mut comparison = turn(&cx, sha);
    comparison.origin = Origin::Library;
    comparison.anchors.push(anchor(other));
    cx.remember_discussion(&ctx, first.clone());
    cx.remember_discussion(&ctx, comparison.clone());
    cx.remember_discussion(&ctx, comparison.clone());
    assert_eq!(
        &*cx.paper_discussions(&ctx, sha),
        &[comparison.clone(), first.clone()]
    );
    settle(&mut cx).await;
    drop(cx);

    let mut cx = open()?;
    cx.paper_discussions(&ctx, other);
    settle(&mut cx).await;
    let rows = cx.paper_discussions(&ctx, other);
    assert_eq!(rows.as_slice(), std::slice::from_ref(&comparison));
    assert!(Arc::ptr_eq(&rows, &cx.paper_discussions(&ctx, other)));
    let mut forged = comparison.clone();
    forged.answer = "A different answer".into();
    assert!(!cx.discussion_is_current(&forged, other));
    cx.remove_discussion(&ctx, other, first.id);
    assert!(cx.discussion_is_current(&first, sha));
    cx.remove_discussion(&ctx, other, comparison.id);
    assert!(!cx.discussion_is_current(&comparison, sha));
    assert!(cx.paper_discussions(&ctx, other).is_empty());
    settle(&mut cx).await;
    drop(cx);

    let mut cx = open()?;
    cx.paper_discussions(&ctx, sha);
    settle(&mut cx).await;
    assert_eq!(cx.paper_discussions(&ctx, sha).as_slice(), &[first]);
    assert!(cx.paper_discussions(&ctx, other).is_empty());
    Ok(())
}

#[tokio::test]
async fn repeated_project_lookups_reuse_only_the_exact_thread_and_ranked_sources() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-project-results-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let project = cx.add_project("Lab".into());
    cx.change_project(project);
    let sha = Revision::of(b"version");
    cx.papers.push(paper(sha, vec![project]));
    let mut first = turn(&cx, sha);
    first.origin = Origin::Project(TaskId::new());
    first.model = "Local search".into();
    first.answer = format!("E1 · p. 3\n{}", first.anchors[0].excerpt);
    first.anchors[0].ordinal = Some(1);
    let original = cx.remember_project_lookup(&ctx, first.clone());
    let mut changed = first.clone();
    changed.id = TaskId::new();
    changed.origin = Origin::Project(TaskId::new());
    assert_ne!(cx.remember_project_lookup(&ctx, changed), original);
    let mut moved = first.clone();
    moved.id = TaskId::new();
    if let Source::Pdf { boxes, .. } = &mut moved.anchors[0].source {
        boxes[0] = Rect10000([15, 20, 215, 120]);
    }
    assert_ne!(cx.remember_project_lookup(&ctx, moved), original);
    let mut again = first.clone();
    again.id = TaskId::new();
    assert_eq!(cx.remember_project_lookup(&ctx, again.clone()), original);
    assert_eq!(cx.paper_discussions(&ctx, sha).len(), 3);
    cx.unlink_discussion(&ctx, original);
    assert_eq!(cx.remember_project_lookup(&ctx, again.clone()), again.id);
    settle(&mut cx).await;
    assert!(cx.discussion_for(&ctx, original).is_none());
    assert_eq!(cx.paper_discussions(&ctx, sha).len(), 3);
    Ok(())
}

#[tokio::test]
async fn scope_switch_and_in_place_version_or_membership_change_invalidate_the_whole_comparison()
-> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-link-scope-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let a = cx.add_project("A".into());
    let b = cx.add_project("B".into());
    let sha = Revision::of(b"p");
    let other = Revision::of(b"q");
    cx.papers = vec![paper(sha, vec![a, b]), paper(other, vec![a])];
    cx.change_project(a);
    let mut discussion = turn(&cx, sha);
    discussion.origin = Origin::Project(TaskId::new());
    discussion.anchors.push(anchor(other));
    cx.remember_discussion(&ctx, discussion.clone());
    cx.change_project(b);
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    settle(&mut cx).await;
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    assert!(!cx.discussion_is_current(&discussion, sha));
    cx.change_project(a);
    cx.paper_discussions(&ctx, sha);
    settle(&mut cx).await;
    assert_eq!(
        cx.paper_discussions(&ctx, sha).as_slice(),
        std::slice::from_ref(&discussion)
    );
    cx.papers[1].sha = Some(Revision::of(b"new q"));
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    cx.papers[1].sha = Some(other);
    assert!(cx.discussion_is_current(&discussion, sha));
    assert_eq!(
        cx.discussion_for(&ctx, discussion.id).as_deref(),
        Some(&discussion)
    );
    cx.papers[1].projects.clear();
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    assert!(!cx.discussion_is_current(&discussion, sha));
    cx.papers.clear();
    assert!(cx.paper_discussions(&ctx, other).is_empty());
    Ok(())
}

#[tokio::test]
async fn mixed_private_and_malformed_turns_never_reach_the_store_or_navigation() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-link-safety-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let sha = Revision::of(b"native");
    cx.papers.push(paper(sha, vec![]));
    let mut mixed = turn(&cx, sha);
    mixed.anchors.push(Anchor {
        source: Source::Run {
            id: RunId::new(),
            stream: Stream::Stdout,
            sha,
            lines: rd_core::LineSpan { start: 1, end: 1 },
        },
        excerpt: "Unapproved log".into(),
        ordinal: None,
    });
    let mut malformed = turn(&cx, sha);
    if let Source::Pdf { boxes, .. } = &mut malformed.anchors[0].source {
        boxes[0] = Rect10000([4, 1, 2, 5]);
    }
    let mut wrong_origin = turn(&cx, sha);
    wrong_origin.origin = Origin::Reader(Revision::of(b"unrelated"));
    let mut private = turn(&cx, sha);
    private.query = r"Open C:\private\file.pdf".into();
    let mut secret = turn(&cx, sha);
    secret.anchors[0].excerpt = "password=not-a-real-secret".into();
    let mut untrusted = turn(&cx, sha);
    untrusted.answer = r#"{"tool_calls":[{}]}"#.into();
    let mut foreign = turn(&cx, sha);
    foreign.workspace = WorkspaceId::new();
    for invalid in [
        mixed,
        malformed,
        wrong_origin,
        private,
        secret,
        untrusted,
        foreign,
    ] {
        cx.remember_discussion(&ctx, invalid);
    }
    settle(&mut cx).await;
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    settle(&mut cx).await;
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    assert!(
        cx.store
            .get::<serde_json::Value>(Table::Session, &Owner::of(&cx).key(), KEY)?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn vault_switch_during_save_does_not_expose_a_shared_pdf_or_drop_the_previous_write()
-> Result<()> {
    let data = tempfile::Builder::new().prefix("rd-link-data-").tempdir()?;
    let vault = tempfile::Builder::new()
        .prefix("rd-link-vault-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(data.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let sha = Revision::of(b"shared PDF");
    cx.papers.push(paper(sha, vec![]));
    let previous = turn(&cx, sha);
    cx.remember_discussion(&ctx, previous.clone());
    cx.bind_vault(vault.path())?;
    cx.papers.push(paper(sha, vec![]));
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    assert!(!cx.discussion_is_current(&previous, sha));
    cx.use_standalone()?;
    cx.papers.push(paper(sha, vec![]));
    cx.paper_discussions(&ctx, sha);
    settle(&mut cx).await;
    assert_eq!(cx.paper_discussions(&ctx, sha).as_slice(), &[previous]);
    Ok(())
}

#[tokio::test]
async fn misplaced_stored_payload_is_not_shown_or_overwritten_on_read_failure() -> Result<()> {
    let data = tempfile::Builder::new()
        .prefix("rd-link-damaged-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(data.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let sha = Revision::of(b"shared PDF");
    cx.papers.push(paper(sha, vec![]));
    let mut misplaced = turn(&cx, sha);
    misplaced.workspace = WorkspaceId::new();
    let key = Owner::of(&cx).key();
    cx.store
        .put(Table::Session, &key, KEY, std::slice::from_ref(&misplaced))?;
    cx.paper_discussions(&ctx, sha);
    settle(&mut cx).await;
    assert!(!cx.status_line.is_empty());
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    let new = turn(&cx, sha);
    cx.remember_discussion(&ctx, new);
    settle(&mut cx).await;
    assert_eq!(
        cx.store.get::<Vec<Discussion>>(Table::Session, &key, KEY)?,
        Some(vec![misplaced])
    );
    Ok(())
}

fn note_anchor(file: &FileRef, sha: Revision, line: u32) -> Anchor {
    Anchor {
        source: Source::Text {
            file: file.clone(),
            sha,
            lines: LineSpan {
                start: line,
                end: line,
            },
        },
        excerpt: "Twelve participants.".into(),
        ordinal: None,
    }
}

#[tokio::test]
async fn mixed_backlinks_follow_the_whole_turn_across_catalog_changes_and_unlink() -> Result<()> {
    let data = tempfile::Builder::new()
        .prefix("rd-mixed-data-")
        .tempdir()?;
    let vault = tempfile::Builder::new()
        .prefix("rd-mixed-vault-")
        .tempdir()?;
    let path = RelPath::new("研究概念/记录.md")?;
    let body = "---\nprojects: [A, B]\n---\nTwelve participants.";
    std::fs::create_dir(vault.path().join("研究概念"))?;
    std::fs::write(vault.path().join(&path), body)?;
    let mut cx = Desk::new(Store::open(data.path())?, Handle::current())?;
    cx.bind_vault(vault.path())?;
    let ctx = egui::Context::default();
    let a = cx.add_project("A".into());
    let b = cx.add_project("B".into());
    cx.change_project(a);
    let file = FileRef {
        root: cx.vault_id,
        path,
    };
    let note_sha = Revision::of(body.as_bytes());
    let pdf = Revision::of(b"paper");
    cx.papers = vec![paper(pdf, vec![a, b])];
    let catalog = Arc::new(rd_library::Catalog {
        notes: rd_library::scan(vault.path())?.notes,
        ..Default::default()
    });
    cx.note_catalog = Some(catalog.clone());
    let mut mixed = turn(&cx, pdf);
    mixed.origin = Origin::Project(TaskId::new());
    mixed.anchors.push(note_anchor(&file, note_sha, 4));
    mixed.anchors.push(note_anchor(&file, note_sha, 4));
    cx.remember_discussion(&ctx, mixed.clone());
    mixed.anchors.pop();
    settle(&mut cx).await;

    let notes = cx.note_discussions(&ctx, &file, note_sha);
    assert_eq!(notes.as_slice(), std::slice::from_ref(&mixed));
    assert_eq!(cx.paper_discussions(&ctx, pdf).as_slice(), notes.as_slice());
    assert_eq!(cx.discussion_for(&ctx, mixed.id).as_deref(), Some(&mixed));
    assert!(Arc::ptr_eq(
        &notes,
        &cx.note_discussions(&ctx, &file, note_sha)
    ));
    cx.papers[0].projects.clear();
    assert!(cx.note_discussions(&ctx, &file, note_sha).is_empty());
    assert!(cx.discussion_for(&ctx, mixed.id).is_none());
    cx.papers[0].projects.push(a);
    assert!(cx.discussion_is_current(&mixed, pdf));
    assert_eq!(cx.paper_discussions(&ctx, pdf).as_slice(), notes.as_slice());

    let changed = Revision::of(b"changed");
    Arc::make_mut(cx.note_catalog.as_mut().unwrap()).notes[0].revision = changed;
    assert!(cx.paper_discussions(&ctx, pdf).is_empty());
    assert!(cx.note_discussions(&ctx, &file, note_sha).is_empty());
    assert!(cx.note_discussions(&ctx, &file, changed).is_empty());
    assert!(cx.discussion_for(&ctx, mixed.id).is_none());
    assert!(!cx.discussion_is_current(&mixed, pdf));
    cx.unlink_discussion(&ctx, mixed.id);
    cx.change_project(b);
    cx.note_catalog = Some(catalog.clone());
    cx.discussion_for(&ctx, mixed.id);
    settle(&mut cx).await;
    assert!(cx.note_discussions(&ctx, &file, note_sha).is_empty());
    assert!(cx.discussion_for(&ctx, mixed.id).is_none());
    cx.change_project(a);
    cx.note_catalog = Some(catalog);
    cx.note_discussions(&ctx, &file, note_sha);
    settle(&mut cx).await;
    assert_eq!(cx.discussion_for(&ctx, mixed.id).as_deref(), Some(&mixed));
    cx.unlink_discussion(&ctx, mixed.id);
    assert!(cx.discussion_for(&ctx, mixed.id).is_none());
    settle(&mut cx).await;
    assert!(
        cx.store
            .get::<Ledger>(Table::Session, &Owner::of(&cx).key(), KEY)?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn reports_are_exact_even_without_a_project_and_private_or_unsafe_notes_are_rejected()
-> Result<()> {
    let data = tempfile::Builder::new()
        .prefix("rd-report-data-")
        .tempdir()?;
    let vault = tempfile::Builder::new()
        .prefix("rd-report-vault-")
        .tempdir()?;
    let body = "Twelve participants.";
    for section in ["论文精读", "研究概念"] {
        let dir = vault.path().join(section);
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("记录.md"), body)?;
    }
    let mut cx = Desk::new(Store::open(data.path())?, Handle::current())?;
    cx.bind_vault(vault.path())?;
    let ctx = egui::Context::default();
    let sha = Revision::of(body.as_bytes());
    let file = FileRef {
        root: cx.vault_id,
        path: RelPath::new("论文精读/记录.md")?,
    };
    let private = FileRef {
        root: cx.vault_id,
        path: RelPath::new("研究概念/记录.md")?,
    };
    let other = FileRef {
        root: rd_core::RootId::new(),
        path: file.path.clone(),
    };
    let mut report = turn(&cx, sha);
    report.origin = Origin::Library;
    report.anchors = vec![note_anchor(&file, sha, 1)];
    cx.note_catalog = Some(Arc::new(rd_library::Catalog {
        notes: rd_library::scan(vault.path())?.notes,
        ..Default::default()
    }));
    let mut secret = note_anchor(&file, sha, 1);
    secret.excerpt = "password=not-a-real-secret".into();
    for anchor in [
        note_anchor(&private, sha, 1),
        note_anchor(&other, sha, 1),
        note_anchor(&file, Revision::of(b"stale"), 1),
        note_anchor(&file, sha, 0),
        secret,
    ] {
        let mut invalid = report.clone();
        invalid.id = TaskId::new();
        invalid.anchors = vec![anchor];
        cx.remember_discussion(&ctx, invalid);
    }
    cx.remember_discussion(&ctx, report.clone());
    settle(&mut cx).await;
    assert_eq!(
        cx.store
            .get::<Vec<Discussion>>(Table::Session, &Owner::of(&cx).key(), KEY)?,
        Some(vec![report.clone()])
    );
    assert_eq!(
        cx.note_discussions(&ctx, &file, sha).as_slice(),
        &[report.clone()]
    );
    assert!(cx.note_discussions(&ctx, &private, sha).is_empty());
    assert!(cx.note_discussions(&ctx, &other, sha).is_empty());
    assert!(cx.paper_discussions(&ctx, sha).is_empty());
    let catalog = Arc::make_mut(cx.note_catalog.as_mut().unwrap());
    catalog.notes.iter_mut().find(|n| n.report).unwrap().online = false;
    assert!(cx.discussion_for(&ctx, report.id).is_none());
    Ok(())
}

#[tokio::test]
async fn sparse_citation_numbers_survive_legacy_rows_and_ambiguous_numbers_are_rejected()
-> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-link-ordinals-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let project = cx.add_project("Citations".into());
    cx.change_project(project);
    let pdf = Revision::of(b"paper");
    let other = Revision::of(b"other");
    cx.papers = vec![paper(pdf, vec![project]), paper(other, vec![project])];
    let key = Owner::of(&cx).key();
    let legacy = turn(&cx, pdf);
    let old = serde_json::to_value(std::slice::from_ref(&legacy)).unwrap();
    assert!(old[0]["anchors"][0].get("ordinal").is_none());
    cx.store.put(Table::Session, &key, KEY, &old)?;

    let mut numbered = turn(&cx, pdf);
    numbered.origin = Origin::Project(TaskId::new());
    numbered.answer = "Twelve participants. [S5]".into();
    numbered.anchors[0].ordinal = Some(5);
    cx.remember_discussion(&ctx, numbered.clone());
    settle(&mut cx).await;
    assert_eq!(
        cx.discussion_for(&ctx, numbered.id).as_deref(),
        Some(&numbered)
    );
    assert_eq!(cx.discussion_for(&ctx, legacy.id).as_deref(), Some(&legacy));

    let mut zero = numbered.clone();
    zero.id = TaskId::new();
    zero.anchors[0].ordinal = Some(0);
    let mut duplicate = numbered.clone();
    duplicate.id = TaskId::new();
    duplicate.anchors.push(Anchor {
        ordinal: Some(5),
        ..anchor(other)
    });
    let mut repeated = numbered.clone();
    repeated.id = TaskId::new();
    repeated.anchors.push(repeated.anchors[0].clone());
    for invalid in [zero, duplicate, repeated] {
        cx.remember_discussion(&ctx, invalid);
    }
    settle(&mut cx).await;
    assert_eq!(
        cx.store.get::<Vec<Discussion>>(Table::Session, &key, KEY)?,
        Some(vec![numbered, legacy])
    );
    Ok(())
}

#[tokio::test]
async fn graph_uses_the_workspace_ledger_even_inside_a_project_and_unlinks_there() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-graph-").tempdir()?;
    let ctx = egui::Context::default();
    let a = Revision::of(b"base");
    let b = Revision::of(b"derivative");
    let open = || -> Result<Desk> {
        let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
        cx.papers = vec![paper(a, vec![]), paper(b, vec![])];
        Ok(cx)
    };
    let mut cx = open()?;
    let first = cx.add_project("First".into());
    let next = cx.add_project("Next".into());
    cx.change_project(first);
    let mut private = turn(&cx, a);
    private.origin = Origin::Library;
    private.anchors = vec![
        Anchor {
            ordinal: Some(1),
            ..anchor(a)
        },
        Anchor {
            ordinal: Some(2),
            ..anchor(b)
        },
    ];
    private.answer = "Comparison: Both studies recruit participants [E1] [E2].".into();
    cx.remember_discussion(&ctx, private.clone());
    let mut public = private.clone();
    public.id = TaskId::new();
    public.project = None;
    cx.remember_discussion(&ctx, public.clone());
    settle(&mut cx).await;
    let visible = cx.graph_discussions(&ctx);
    assert_eq!(
        visible.iter().map(|t| t.id).collect::<Vec<_>>(),
        [public.id]
    );
    assert!(Arc::ptr_eq(&visible, &cx.graph_discussions(&ctx)));
    assert!(cx.discussion_is_current(&public, a));
    assert_eq!(cx.paper_discussions(&ctx, a).len(), 2);
    cx.change_project(next);
    cx.discussion_for(&ctx, private.id);
    settle(&mut cx).await;
    assert!(cx.discussion_for(&ctx, private.id).is_none());
    assert_eq!(cx.discussion_for(&ctx, public.id).as_deref(), Some(&public));
    for catalog in [None, Some(Arc::new(rd_library::Catalog::default()))] {
        cx.note_catalog = catalog;
        assert_eq!(cx.graph_discussions(&ctx)[0].id, public.id);
        cx.papers[1].sha = Some(Revision::of(b"new version"));
        let hidden = cx.graph_discussions(&ctx);
        assert!(hidden.is_empty());
        assert!(Arc::ptr_eq(&hidden, &cx.graph_discussions(&ctx)));
        assert!(cx.discussion_for(&ctx, public.id).is_none());
        cx.papers[1].sha = Some(b);
        let restored = cx.graph_discussions(&ctx);
        assert_eq!(restored[0].id, public.id);
        assert!(Arc::ptr_eq(&restored, &cx.graph_discussions(&ctx)));
        assert_eq!(cx.discussion_for(&ctx, public.id).as_deref(), Some(&public));
    }
    drop(cx);

    let mut cx = open()?;
    cx.change_project(first);
    assert!(cx.graph_discussions(&ctx).is_empty());
    settle(&mut cx).await;
    assert_eq!(cx.graph_discussions(&ctx)[0].id, public.id);
    cx.unlink_discussion(&ctx, public.id);
    settle(&mut cx).await;
    assert!(cx.graph_discussions(&ctx).is_empty());
    assert_eq!(
        cx.discussion_for(&ctx, private.id).as_deref(),
        Some(&private)
    );
    cx.leave_project();
    assert!(cx.discussion_for(&ctx, public.id).is_none());
    Ok(())
}

#[tokio::test]
async fn graph_requires_both_shared_report_revisions_and_never_reads_raw_matches_as_ai()
-> Result<()> {
    let data = tempfile::Builder::new()
        .prefix("rd-graph-reports-")
        .tempdir()?;
    let vault = tempfile::Builder::new()
        .prefix("rd-graph-vault-")
        .tempdir()?;
    let dir = vault.path().join("论文精读");
    std::fs::create_dir(&dir)?;
    let body = "Comparison: Both studies recruit participants [E1] [E2].";
    for name in ["First.md", "Next.md"] {
        std::fs::write(dir.join(name), body)?;
    }
    let mut cx = Desk::new(Store::open(data.path())?, Handle::current())?;
    cx.bind_vault(vault.path())?;
    let ctx = egui::Context::default();
    let project = cx.add_project("Active".into());
    let catalog = Arc::new(rd_library::Catalog {
        notes: rd_library::scan(vault.path())?.notes,
        ..Default::default()
    });
    cx.leave_project();
    let mut comparison = turn(&cx, Revision::of(body.as_bytes()));
    comparison.origin = Origin::Library;
    comparison.answer = "对比：两份报告都记录了参与者招募情况 [E1] [E2]。".into();
    comparison.anchors = catalog
        .notes
        .iter()
        .enumerate()
        .map(|(i, n)| Anchor {
            ordinal: Some((i + 1) as u16),
            excerpt: body.into(),
            ..note_anchor(
                &FileRef {
                    root: cx.vault_id,
                    path: n.path.clone(),
                },
                n.revision,
                1,
            )
        })
        .collect();
    cx.note_catalog = Some(catalog.clone());
    let mut local = comparison.clone();
    local.id = TaskId::new();
    local.answer = format!("E1 · First · L1\n{body}\n\nE2 · Next · L1\n{body}");
    cx.remember_discussion(&ctx, local);
    cx.remember_discussion(&ctx, comparison.clone());
    settle(&mut cx).await;
    cx.change_project(project);
    cx.note_catalog = Some(catalog);
    let links = cx.graph_discussions(&ctx);
    assert_eq!(
        links.iter().map(|t| t.id).collect::<Vec<_>>(),
        [comparison.id]
    );
    Arc::make_mut(cx.note_catalog.as_mut().unwrap()).notes[1].online = false;
    assert!(cx.graph_discussions(&ctx).is_empty());
    let note = &mut Arc::make_mut(cx.note_catalog.as_mut().unwrap()).notes[1];
    note.online = true;
    note.project = Some("Active".into());
    assert!(cx.graph_discussions(&ctx).is_empty());
    assert!(cx.discussion_for(&ctx, comparison.id).is_none());
    settle(&mut cx).await;
    Ok(())
}

#[tokio::test]
async fn retention_evicts_oldest_exact_versions_and_rejects_id_reuse() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-link-bound-")
        .tempdir()?;
    let mut cx = Desk::new(Store::open(dir.path())?, Handle::current())?;
    let ctx = egui::Context::default();
    let sha = Revision::of(b"native");
    cx.papers.push(paper(sha, vec![]));
    let first = turn(&cx, sha);
    cx.remember_discussion(&ctx, first.clone());
    for _ in 0..MAX_TURNS {
        let next = turn(&cx, sha);
        cx.remember_discussion(&ctx, next);
        settle(&mut cx).await;
    }
    let rows = cx.paper_discussions(&ctx, sha);
    assert_eq!(rows.len(), MAX_TURNS);
    assert!(!cx.discussion_is_current(&first, sha));
    let mut reused = rows[0].clone();
    reused.query = "Different question".into();
    cx.remember_discussion(&ctx, reused.clone());
    settle(&mut cx).await;
    assert!(!cx.discussion_is_current(&reused, sha));
    assert!(cx.discussion_is_current(&rows[0], sha));
    Ok(())
}
