//! Real tempdir stewardship tests: temp vault + temp store, every operation
//! driven through `prepare`, gate approval, recheck and execution.

use super::{engine, model::*, *};
use crate::desk::{Desk, PaperInfo};
use rd_core::{Decision, DeskError, Scope, TaskId};
use rd_store::Store;
use std::{fs, path::PathBuf};
use tempfile::TempDir;
use tokio::runtime::Handle;

struct Fixture {
    _root: TempDir,
    cx: Desk,
    vault: PathBuf,
}

fn fixture(project: Option<&str>) -> rd_core::Result<Fixture> {
    // Builder prefix keeps the temp root non-hidden: TempDir::new() creates
    // a dotted ".tmpXXXX" directory that vault path validation rejects.
    let root = tempfile::Builder::new().prefix("rd-steward-").tempdir()?;
    let vault = root.path().join("知识库");
    for dir in rd_library::NOTE_DIRS {
        fs::create_dir_all(vault.join(dir))?;
    }
    let mut cx = Desk::new(
        Store::open(&root.path().join("应用数据"))?,
        Handle::current(),
    )?;
    cx.bind_vault(&vault)?;
    if let Some(name) = project {
        let id = cx.add_project(name.to_owned());
        cx.change_project(id);
    }
    Ok(Fixture {
        _root: root,
        cx,
        vault,
    })
}

fn input(cx: &Desk) -> engine::ResolveInput {
    engine::ResolveInput {
        store: cx.store.clone(),
        roots: cx.roots.clone(),
        vault: cx.vault.clone(),
        vault_id: cx.vault_id,
        workspace_id: cx.workspace_id,
        project_id: cx.project_id,
        project_name: cx.has_project().then(|| cx.project_name.clone()),
        papers: cx
            .papers
            .iter()
            .map(|paper| engine::PaperMeta {
                title: paper.title.clone(),
                key: paper.key.clone(),
            })
            .collect(),
    }
}

fn prepare_review(cx: &Desk, action: &Action) -> rd_core::Result<Box<Review>> {
    match engine::prepare(&input(cx), action)? {
        Resolution::Review(review) => Ok(review),
        Resolution::Message(message) => Err(DeskError::Invalid(message)),
        other => Err(DeskError::Invalid(format!(
            "expected review, got {other:?}"
        ))),
    }
}

/// The same pipeline the panel runs: stage, recheck, decide, apply, record.
fn run_review(cx: &mut Desk, review: &Review) -> rd_core::Result<ExecOutcome> {
    if review.workspace_id != cx.workspace_id || review.project_id != cx.project_id {
        return Err(DeskError::Denied("stale scope".into()));
    }
    let scope = Scope {
        workspace_id: review.workspace_id,
        project_id: review.project_id,
        task_id: TaskId::new(),
        revisions: Vec::new(),
    };
    let staged = cx.gate.stage(scope, effect_for(review)?);
    engine::recheck(&cx.roots, cx.workspace_id, review)?;
    match review.kind {
        ReviewKind::Trash => engine::persist_pending_trash(&cx.store, cx.workspace_id, review)?,
        ReviewKind::Restore => engine::persist_pending_restore(&cx.store, cx.workspace_id, review)?,
        ReviewKind::Create => engine::persist_pending_create(&cx.store, cx.workspace_id, review)?,
        ReviewKind::Edit => {}
    }
    let permit = cx
        .gate
        .decide(staged, Decision::Approve)?
        .ok_or(DeskError::Cancelled)?;
    let outcome = engine::apply_approved(&cx.roots, cx.workspace_id, review, permit)?;
    engine::finish_record(&cx.store, cx.workspace_id, review, &outcome)?;
    Ok(outcome)
}

fn write_note(vault: &PathBuf, rel: &str, text: &str) -> rd_core::Result<PathBuf> {
    let path = vault.join(rel);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, text)?;
    Ok(path)
}

#[tokio::test]
async fn library_note_full_round_trip_without_project() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    assert!(!fx.cx.has_project());

    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "图索引计划".into(),
            body: "第一版正文，包含唯一片段。".into(),
        },
    )?;
    assert!(matches!(create.kind, ReviewKind::Create));
    run_review(&mut fx.cx, &create)?;
    let file = fx.vault.join("收件箱/ResearchDesk/图索引计划.md");
    let created = fs::read_to_string(&file)?;
    assert!(created.contains("rd_scope: library"), "{created}");

    let found = engine::prepare(
        &input(&fx.cx),
        &Action::Find {
            query: "唯一片段".into(),
        },
    )?;
    match found {
        Resolution::Find(hits) => {
            assert!(
                hits.iter().any(|hit| hit.title.contains("图索引计划")),
                "{hits:?}"
            );
        }
        other => panic!("expected find hits, got {other:?}"),
    }

    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "图索引计划".into(),
        },
    )?;
    assert!(matches!(read, Resolution::Read { .. }), "{read:?}");

    let edit = prepare_review(
        &fx.cx,
        &Action::Edit {
            title: "图索引计划".into(),
            find: "唯一片段".into(),
            replace: "修订片段".into(),
        },
    )?;
    run_review(&mut fx.cx, &edit)?;
    let edited = fs::read_to_string(&file)?;
    assert!(edited.contains("修订片段"), "{edited}");
    assert!(edited.contains("rd_scope: library"), "{edited}");

    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "图索引计划".into(),
        },
    )?;
    run_review(&mut fx.cx, &trash)?;
    assert!(!file.exists());

    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    match listed {
        Resolution::ListTrash(entries) => {
            assert!(
                entries.iter().any(|e| e.title.contains("图索引计划")),
                "{entries:?}"
            );
        }
        other => panic!("expected trash list, got {other:?}"),
    }

    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "图索引计划".into(),
        },
    )?;
    run_review(&mut fx.cx, &restore)?;
    assert_eq!(fs::read_to_string(&file)?, edited);
    Ok(())
}

#[tokio::test]
async fn project_notes_are_scoped_and_unassigned_notes_stay_hidden() -> rd_core::Result<()> {
    let mut fx = fixture(Some("甲"))?;
    write_note(
        &fx.vault,
        "研究想法/甲笔记.md",
        "---\nproject: 甲\n---\n甲正文唯一词在此。\n",
    )?;
    let foreign = write_note(
        &fx.vault,
        "研究想法/乙笔记.md",
        "---\nproject: 乙\n---\n乙正文不应可见。\n",
    )?;
    write_note(&fx.vault, "研究想法/未归属.md", "未归属正文词不应命中。\n")?;

    // Another project's note: intelligible refusal, bytes untouched.
    let refused = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "乙笔记".into(),
        },
    )?;
    assert!(matches!(refused, Resolution::Message(_)), "{refused:?}");
    assert!(fs::read_to_string(&foreign)?.contains("乙正文不应可见"));

    // Unassigned legacy notes are never auto-exposed by search.
    let found = engine::prepare(
        &input(&fx.cx),
        &Action::Find {
            query: "未归属正文词".into(),
        },
    )?;
    match found {
        Resolution::Find(hits) => assert!(hits.is_empty(), "{hits:?}"),
        other => panic!("expected empty find, got {other:?}"),
    }

    // Project create carries the project YAML and lands in the concept folder.
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "课题新概念".into(),
            body: "新概念正文。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let created = fs::read_to_string(fx.vault.join("研究概念/课题新概念.md"))?;
    assert!(created.contains("project: \"甲\""), "{created}");

    // Own-project edit works by stem.
    let edit = prepare_review(
        &fx.cx,
        &Action::Edit {
            title: "甲笔记".into(),
            find: "甲正文唯一词".into(),
            replace: "甲正文新词".into(),
        },
    )?;
    run_review(&mut fx.cx, &edit)?;
    assert!(fs::read_to_string(fx.vault.join("研究想法/甲笔记.md"))?.contains("甲正文新词"));
    Ok(())
}

#[tokio::test]
async fn duplicate_titles_and_header_edits_write_nothing() -> rd_core::Result<()> {
    let fx = fixture(Some("甲"))?;
    let first = write_note(
        &fx.vault,
        "研究概念/同名.md",
        "---\nproject: 甲\ntitle: 标题字段\n---\n正文重复词。再次重复词。\n<!-- rd:v1 pdf key=K sha=abc -->\n",
    )?;
    let second = write_note(
        &fx.vault,
        "研究想法/同名.md",
        "---\nproject: 甲\n---\n另一正文。\n",
    )?;
    let before_first = fs::read_to_string(&first)?;
    let before_second = fs::read_to_string(&second)?;

    // Ambiguous stem: conflict, no preview, no write.
    assert!(matches!(
        engine::prepare(
            &input(&fx.cx),
            &Action::Edit {
                title: "同名".into(),
                find: "正文重复词".into(),
                replace: "x".into(),
            },
        ),
        Err(DeskError::Conflict(_))
    ));
    // Header text is not body-editable.
    assert!(
        engine::prepare(
            &input(&fx.cx),
            &Action::Edit {
                title: "标题字段".into(),
                find: "title: 标题字段".into(),
                replace: "x".into(),
            },
        )
        .is_err()
    );
    // Duplicated body text is not unique.
    assert!(
        engine::prepare(
            &input(&fx.cx),
            &Action::Edit {
                title: "标题字段".into(),
                find: "重复词".into(),
                replace: "x".into(),
            },
        )
        .is_err()
    );
    // Evidence marker contents are protected.
    assert!(
        engine::prepare(
            &input(&fx.cx),
            &Action::Edit {
                title: "标题字段".into(),
                find: "key=K".into(),
                replace: "x".into(),
            },
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&first)?, before_first);
    assert_eq!(fs::read_to_string(&second)?, before_second);
    Ok(())
}

#[tokio::test]
async fn changed_disk_content_blocks_confirmation() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "冲突笔记".into(),
            body: "原始片段在此。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let edit = prepare_review(
        &fx.cx,
        &Action::Edit {
            title: "冲突笔记".into(),
            find: "原始片段".into(),
            replace: "替换片段".into(),
        },
    )?;
    let file = fx.vault.join("收件箱/ResearchDesk/冲突笔记.md");
    let external = "外部改写后的正文，原始片段仍在其中。\n";
    fs::write(&file, external)?;
    assert!(matches!(
        engine::recheck(&fx.cx.roots, fx.cx.workspace_id, &edit),
        Err(DeskError::Conflict(_))
    ));
    assert!(run_review(&mut fx.cx, &edit).is_err());
    assert_eq!(fs::read_to_string(&file)?, external);
    Ok(())
}

#[tokio::test]
async fn rejection_and_stale_scope_write_nothing() -> rd_core::Result<()> {
    let mut fx = fixture(Some("甲"))?;
    let other = fx.cx.add_project("乙".into());

    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "不应落盘".into(),
            body: "正文。".into(),
        },
    )?;
    let staged = fx.cx.gate.stage(
        Scope {
            workspace_id: fx.cx.workspace_id,
            project_id: fx.cx.project_id,
            task_id: TaskId::new(),
            revisions: Vec::new(),
        },
        effect_for(&create)?,
    );
    assert!(matches!(fx.cx.gate.decide(staged, Decision::Reject)?, None));
    assert!(!fx.vault.join("研究概念/不应落盘.md").exists());

    // A preview frozen in 甲 cannot apply after switching to 乙.
    let stale = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "过期范围".into(),
            body: "正文。".into(),
        },
    )?;
    fx.cx.change_project(other);
    assert!(run_review(&mut fx.cx, &stale).is_err());
    assert!(!fx.vault.join("研究概念/过期范围.md").exists());
    Ok(())
}

#[tokio::test]
async fn create_collision_and_bare_paper_metadata_are_distinguished() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    fx.cx.papers.push(PaperInfo {
        id: rd_core::PaperId::new(),
        title: "Graph Index Search".into(),
        key: "GraphIndex2024".into(),
        bibtex: String::new(),
        report: None,
        pdf: None,
        sha: None,
        projects: Vec::new(),
    });

    let found = engine::prepare(
        &input(&fx.cx),
        &Action::Find {
            query: "Graph Index".into(),
        },
    )?;
    match found {
        Resolution::Find(hits) => {
            assert!(hits.iter().any(|hit| hit.paper), "{hits:?}");
        }
        other => panic!("expected paper hit, got {other:?}"),
    }
    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "Graph Index Search".into(),
        },
    )?;
    assert!(matches!(read, Resolution::Message(_)), "{read:?}");

    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "重名笔记".into(),
            body: "第一版。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let file = fx.vault.join("收件箱/ResearchDesk/重名笔记.md");
    let before = fs::read_to_string(&file)?;
    let refused = engine::prepare(
        &input(&fx.cx),
        &Action::Create {
            title: "重名笔记".into(),
            body: "第二版不应覆盖。".into(),
        },
    )?;
    assert!(matches!(refused, Resolution::Message(_)), "{refused:?}");
    assert_eq!(fs::read_to_string(&file)?, before);
    Ok(())
}

#[tokio::test]
async fn panel_start_rejects_stale_scope_and_cancel_dismisses() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let mut panel = Panel::default();

    let stale = Request {
        scope: Scope::new(rd_core::WorkspaceId::new(), fx.cx.project_id),
        action: Action::Find {
            query: "任意".into(),
        },
    };
    panel.start(&mut fx.cx, Box::new(stale));
    assert!(panel.active());
    assert!(matches!(
        panel.state.as_ref().map(|state| &state.phase),
        Some(Phase::Finished { ok: false, .. })
    ));

    let scope = fx.cx.scope();
    panel.start(
        &mut fx.cx,
        Box::new(Request {
            scope,
            action: Action::Create {
                title: "取消的笔记".into(),
                body: "正文。".into(),
            },
        }),
    );
    assert!(panel.active());
    panel.cancel(&mut fx.cx);
    assert!(!panel.active());
    assert!(!panel.saving());
    assert!(!fx.vault.join("收件箱/ResearchDesk/取消的笔记.md").exists());
    Ok(())
}

#[tokio::test]
async fn project_trash_is_invisible_to_other_scopes() -> rd_core::Result<()> {
    let mut fx = fixture(Some("甲"))?;
    let home = fx.cx.project_id;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "项目机密".into(),
            body: "项目正文词。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "项目机密".into(),
        },
    )?;
    run_review(&mut fx.cx, &trash)?;

    let other = fx.cx.add_project("乙".into());
    fx.cx.change_project(other);
    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    match listed {
        Resolution::ListTrash(entries) => assert!(entries.is_empty(), "{entries:?}"),
        other => panic!("expected empty trash, got {other:?}"),
    }
    let restore = engine::prepare(
        &input(&fx.cx),
        &Action::Restore {
            title: "项目机密".into(),
        },
    )?;
    assert!(matches!(restore, Resolution::Message(_)), "{restore:?}");

    fx.cx.change_project(home);
    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    match listed {
        Resolution::ListTrash(entries) => {
            assert!(
                entries.iter().any(|e| e.title.contains("项目机密")),
                "{entries:?}"
            );
        }
        other => panic!("expected trash entry, got {other:?}"),
    }
    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "项目机密".into(),
        },
    )?;
    run_review(&mut fx.cx, &restore)?;
    assert!(
        fx.vault
            .join("研究概念/项目机密.md")
            .try_exists()
            .unwrap_or(false)
    );
    Ok(())
}

#[tokio::test]
async fn library_note_with_project_field_stops_being_public() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "混合笔记".into(),
            body: "混合正文词。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let file = fx.vault.join("收件箱/ResearchDesk/混合笔记.md");
    fs::write(
        &file,
        "---\nrd_scope: library\nproject: 乙\n---\n混合正文词。\n",
    )?;
    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "混合笔记".into(),
        },
    )?;
    assert!(matches!(read, Resolution::Message(_)), "{read:?}");
    let found = engine::prepare(
        &input(&fx.cx),
        &Action::Find {
            query: "混合正文词".into(),
        },
    )?;
    match found {
        Resolution::Find(hits) => assert!(hits.is_empty(), "{hits:?}"),
        other => panic!("expected empty find, got {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn shared_and_sole_owner_reports_can_be_trashed_and_restored() -> rd_core::Result<()> {
    let mut fx = fixture(Some("甲"))?;
    let shared = write_note(
        &fx.vault,
        "论文精读/共享报告.md",
        "---\ntitle: 共享报告\n---\n报告正文词。\n",
    )?;
    let shared_before = fs::read_to_string(&shared)?;
    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "共享报告".into(),
        },
    )?;
    assert!(matches!(trash.access, AccessKind::Report));
    run_review(&mut fx.cx, &trash)?;
    assert!(!shared.exists());
    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "共享报告".into(),
        },
    )?;
    run_review(&mut fx.cx, &restore)?;
    assert_eq!(fs::read_to_string(&shared)?, shared_before);

    // A report linked to several projects cannot be trashed from one of them.
    let multi = write_note(
        &fx.vault,
        "论文精读/多方报告.md",
        "---\ntitle: 多方报告\nprojects: [甲, 乙]\n---\n多方正文。\n",
    )?;
    let refused = engine::prepare(
        &input(&fx.cx),
        &Action::Trash {
            title: "多方报告".into(),
        },
    )?;
    assert!(matches!(refused, Resolution::Message(_)), "{refused:?}");
    assert!(multi.exists());
    Ok(())
}

#[tokio::test]
async fn recreate_after_trash_is_blocked_and_archive_survives_new_file() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "归档笔记".into(),
            body: "归档正文词。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let file = fx.vault.join("收件箱/ResearchDesk/归档笔记.md");
    let original = fs::read_to_string(&file)?;
    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "归档笔记".into(),
        },
    )?;
    run_review(&mut fx.cx, &trash)?;
    assert!(!file.exists());

    let again = engine::prepare(
        &input(&fx.cx),
        &Action::Create {
            title: "归档笔记".into(),
            body: "不应覆盖归档。".into(),
        },
    )?;
    assert!(matches!(again, Resolution::Message(_)), "{again:?}");
    assert!(!file.exists());

    // An unrelated new file at the path does not steal the archive identity.
    fs::write(&file, "外部新文件\n")?;
    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    match listed {
        Resolution::ListTrash(entries) => {
            assert!(
                entries.iter().any(|e| e.title.contains("归档笔记")),
                "{entries:?}"
            );
        }
        other => panic!("expected trash entry, got {other:?}"),
    }
    let blocked = engine::prepare(
        &input(&fx.cx),
        &Action::Restore {
            title: "归档笔记".into(),
        },
    )?;
    assert!(matches!(blocked, Resolution::Message(_)), "{blocked:?}");
    fs::remove_file(&file)?;
    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "归档笔记".into(),
        },
    )?;
    run_review(&mut fx.cx, &restore)?;
    assert_eq!(fs::read_to_string(&file)?, original);
    Ok(())
}

#[tokio::test]
async fn raw_path_is_not_accepted_as_title() -> rd_core::Result<()> {
    let fx = fixture(Some("甲"))?;
    write_note(
        &fx.vault,
        "研究想法/甲笔记.md",
        "---\nproject: 甲\n---\n甲正文。\n",
    )?;
    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "研究想法/甲笔记".into(),
        },
    )?;
    assert!(matches!(read, Resolution::Message(_)), "{read:?}");
    let edit = engine::prepare(
        &input(&fx.cx),
        &Action::Edit {
            title: "研究想法/甲笔记".into(),
            find: "甲正文".into(),
            replace: "x".into(),
        },
    )?;
    assert!(matches!(edit, Resolution::Message(_)), "{edit:?}");
    assert!(fs::read_to_string(fx.vault.join("研究想法/甲笔记.md"))?.contains("甲正文"));
    Ok(())
}

#[tokio::test]
async fn disconnected_receipt_releases_approval() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let review = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "断线笔记".into(),
            body: "正文。".into(),
        },
    )?;
    let staged = fx.cx.gate.stage(
        Scope {
            workspace_id: fx.cx.workspace_id,
            project_id: fx.cx.project_id,
            task_id: TaskId::new(),
            revisions: Vec::new(),
        },
        effect_for(&review)?,
    );
    let (tx, rx) = std::sync::mpsc::channel();
    drop(tx);
    let mut panel = Panel::default();
    panel.state = Some(StewardState {
        generation: panel.generation,
        task: TaskId::new(),
        workspace_id: fx.cx.workspace_id,
        project_id: fx.cx.project_id,
        phase: Phase::Review { review, staged },
        receipts: Some(rx),
    });
    let library = crate::ui::library::Panel::default();
    panel.poll(&mut fx.cx, &library);
    assert!(matches!(
        panel.state.as_ref().map(|state| &state.phase),
        Some(Phase::Finished { ok: false, .. })
    ));
    // The staged approval was released, not left dangling.
    assert!(fx.cx.gate.decide(staged, Decision::Reject).is_err());
    assert!(!fx.vault.join("收件箱/ResearchDesk/断线笔记.md").exists());
    Ok(())
}

/// Execute an approved review without writing its catalog receipt, simulating
/// a crash between the physical move/save and finish_record.
fn apply_without_receipt(cx: &mut Desk, review: &Review) -> rd_core::Result<ExecOutcome> {
    let staged = cx.gate.stage(
        Scope {
            workspace_id: review.workspace_id,
            project_id: review.project_id,
            task_id: TaskId::new(),
            revisions: Vec::new(),
        },
        effect_for(review)?,
    );
    let permit = cx
        .gate
        .decide(staged, Decision::Approve)?
        .ok_or(DeskError::Cancelled)?;
    engine::apply_approved(&cx.roots, cx.workspace_id, review, permit)
}

#[tokio::test]
async fn case_variant_create_after_trash_cannot_steal_archive() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "CaseNote".into(),
            body: "大小写正文。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "CaseNote".into(),
        },
    )?;
    // The approval preview carries the actual content being moved.
    assert!(
        trash.before_text.contains("大小写正文"),
        "{}",
        trash.before_text
    );
    run_review(&mut fx.cx, &trash)?;

    let variant = engine::prepare(
        &input(&fx.cx),
        &Action::Create {
            title: "casenote".into(),
            body: "不应覆盖归档。".into(),
        },
    )?;
    assert!(matches!(variant, Resolution::Message(_)), "{variant:?}");
    assert!(!fx.vault.join("收件箱/ResearchDesk/CaseNote.md").exists());
    assert!(!fx.vault.join("收件箱/ResearchDesk/casenote.md").exists());

    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    match listed {
        Resolution::ListTrash(entries) => {
            assert!(
                entries.iter().any(|e| e.title.contains("CaseNote")),
                "{entries:?}"
            );
        }
        other => panic!("expected trash entry, got {other:?}"),
    }
    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "CaseNote".into(),
        },
    )?;
    run_review(&mut fx.cx, &restore)?;
    assert!(
        fs::read_to_string(fx.vault.join("收件箱/ResearchDesk/CaseNote.md"))?
            .contains("大小写正文")
    );
    Ok(())
}

#[tokio::test]
async fn interrupted_restore_recovers_active_by_identity() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "恢复笔记".into(),
            body: "恢复正文词。".into(),
        },
    )?;
    run_review(&mut fx.cx, &create)?;
    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "恢复笔记".into(),
        },
    )?;
    run_review(&mut fx.cx, &trash)?;

    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "恢复笔记".into(),
        },
    )?;
    engine::persist_pending_restore(&fx.cx.store, fx.cx.workspace_id, &restore)?;
    // Physical restore lands; the receipt write is "interrupted".
    apply_without_receipt(&mut fx.cx, &restore)?;
    let file = fx.vault.join("收件箱/ResearchDesk/恢复笔记.md");
    assert!(file.exists());

    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "恢复笔记".into(),
        },
    )?;
    match read {
        Resolution::Read { text, .. } => assert!(text.contains("恢复正文词"), "{text}"),
        other => panic!("expected adopted read, got {other:?}"),
    }
    let records = engine::load_records(&fx.cx.store, fx.cx.workspace_id)?;
    assert!(
        records
            .iter()
            .any(|r| matches!(r.state, RecordState::Active { .. })),
        "{records:?}"
    );
    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    match listed {
        Resolution::ListTrash(entries) => assert!(entries.is_empty(), "{entries:?}"),
        other => panic!("expected empty trash, got {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn interrupted_create_recovers_active_by_sha() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let create = prepare_review(
        &fx.cx,
        &Action::Create {
            title: "断线创建".into(),
            body: "创建正文词。".into(),
        },
    )?;
    engine::persist_pending_create(&fx.cx.store, fx.cx.workspace_id, &create)?;
    apply_without_receipt(&mut fx.cx, &create)?;
    let records = engine::load_records(&fx.cx.store, fx.cx.workspace_id)?;
    assert!(
        records
            .iter()
            .any(|r| matches!(r.state, RecordState::PendingCreate { .. })),
        "{records:?}"
    );

    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "断线创建".into(),
        },
    )?;
    match read {
        Resolution::Read { text, .. } => assert!(text.contains("创建正文词"), "{text}"),
        other => panic!("expected adopted read, got {other:?}"),
    }
    let records = engine::load_records(&fx.cx.store, fx.cx.workspace_id)?;
    assert!(
        records
            .iter()
            .any(|r| matches!(r.state, RecordState::Active { .. })),
        "{records:?}"
    );
    Ok(())
}

#[tokio::test]
async fn duplicate_trash_titles_restore_by_entry_identity() -> rd_core::Result<()> {
    let mut fx = fixture(Some("甲"))?;
    write_note(
        &fx.vault,
        "研究概念/同名.md",
        "---\nproject: 甲\n---\n第一份正文。\n",
    )?;
    let first_trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "同名".into(),
        },
    )?;
    run_review(&mut fx.cx, &first_trash)?;
    write_note(
        &fx.vault,
        "研究想法/同名.md",
        "---\nproject: 甲\n---\n第二份正文。\n",
    )?;
    let second_trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "同名".into(),
        },
    )?;
    run_review(&mut fx.cx, &second_trash)?;

    // Title-based restore is ambiguous but no longer a dead end.
    let by_title = engine::prepare(
        &input(&fx.cx),
        &Action::Restore {
            title: "同名".into(),
        },
    )?;
    assert!(matches!(by_title, Resolution::Message(_)), "{by_title:?}");

    let listed = engine::prepare(&input(&fx.cx), &Action::ListTrash)?;
    let Resolution::ListTrash(entries) = listed else {
        panic!("expected trash list");
    };
    assert_eq!(entries.len(), 2, "{entries:?}");
    let mut restored = Vec::new();
    for entry in &entries {
        let review = match engine::prepare_restore_item(&input(&fx.cx), entry.item)? {
            Resolution::Review(review) => review,
            other => panic!("expected restore review, got {other:?}"),
        };
        run_review(&mut fx.cx, &review)?;
        restored.push(fs::read_to_string(
            fx.vault.join(review.file.path.as_path()),
        )?);
    }
    assert!(
        restored.iter().any(|text| text.contains("第一份正文")),
        "{restored:?}"
    );
    assert!(
        restored.iter().any(|text| text.contains("第二份正文")),
        "{restored:?}"
    );
    Ok(())
}

#[tokio::test]
async fn interrupted_shared_report_restore_recovers_as_report() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    // A public shared report: no rd_scope marker, no project links.
    let file = write_note(
        &fx.vault,
        "论文精读/共享报告.md",
        "---\ntitle: 共享报告\n---\n报告正文词。\n",
    )?;
    let trash = prepare_review(
        &fx.cx,
        &Action::Trash {
            title: "共享报告".into(),
        },
    )?;
    run_review(&mut fx.cx, &trash)?;
    assert!(!file.exists());

    let restore = prepare_review(
        &fx.cx,
        &Action::Restore {
            title: "共享报告".into(),
        },
    )?;
    engine::persist_pending_restore(&fx.cx.store, fx.cx.workspace_id, &restore)?;
    apply_without_receipt(&mut fx.cx, &restore)?;
    assert!(file.exists());

    // Adoption recovers the original report membership, not a library note.
    let read = engine::prepare(
        &input(&fx.cx),
        &Action::Read {
            title: "共享报告".into(),
        },
    )?;
    match read {
        Resolution::Read { access, text, .. } => {
            assert!(matches!(access, AccessKind::Report), "{access:?}");
            assert!(text.contains("报告正文词"), "{text}");
        }
        other => panic!("expected recovered report read, got {other:?}"),
    }
    let records = engine::load_records(&fx.cx.store, fx.cx.workspace_id)?;
    assert!(
        records
            .iter()
            .any(|r| matches!(r.state, RecordState::Active { .. })),
        "{records:?}"
    );
    Ok(())
}

#[tokio::test]
async fn edit_review_720x480_shows_end_change_and_keeps_buttons_reachable() -> rd_core::Result<()> {
    let fx = fixture(None)?;
    let filler: String = (0..600)
        .map(|i| format!("填充行 {i} The index contains many vectors and pages.\n"))
        .collect();
    let old_tail = "ORIGINAL-TAIL".to_owned();
    let new_tail = format!("NEWTAIL-{}-ENDMARKER", "x".repeat(31_000));
    let before_text = format!("{filler}{old_tail}\n");
    let after_text = format!("{filler}{new_tail}\n");
    assert!(after_text.len() > 30_000);
    let file = rd_core::FileRef {
        root: fx.cx.vault_id,
        path: rd_core::RelPath::new("研究概念/长文.md")?,
    };
    let review = Review {
        kind: ReviewKind::Edit,
        file: file.clone(),
        title: "长文".into(),
        access: AccessKind::Project,
        workspace_id: fx.cx.workspace_id,
        project_id: fx.cx.project_id,
        change: Some(rd_core::Change {
            before: Some(rd_core::Revision::of(before_text.as_bytes())),
            file: file.clone(),
            after: after_text.clone(),
        }),
        expected_revision: Some(rd_core::Revision::of(before_text.as_bytes())),
        before_text,
        after_text,
        item: None,
        find: Some(old_tail),
        replace: Some(new_tail),
        record_owner: None,
        expected_links: Vec::new(),
    };
    let mut state = StewardState {
        generation: 7,
        task: TaskId::new(),
        workspace_id: fx.cx.workspace_id,
        project_id: fx.cx.project_id,
        phase: Phase::Review {
            review: Box::new(review),
            staged: rd_core::ProposalId::new(),
        },
        receipts: None,
    };
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    let render = |state: &mut StewardState, cx: &Desk| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720., 480.),
                )),
                ..Default::default()
            },
            |_ui| {
                let _ = super::view::render(&ctx, state, cx);
            },
        )
    };
    // Dispose the warmup frame explicitly: dropping its FullOutput with the
    // first frame's font texture delta unapplied panics.
    render(&mut state, &fx.cx).drop_without_applying_deltas();
    let output = render(&mut state, &fx.cx);
    let mut labels: Vec<String> = Vec::new();
    // The primary button's galley prepends its phosphor icon glyph to the
    // label text, so match by containment per button, not exact equality.
    let mut save_bottoms: Vec<f32> = Vec::new();
    let mut reject_bottoms: Vec<f32> = Vec::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            let label = text.galley.text().to_owned();
            let rect = text.galley.rect.translate(text.pos.to_vec2());
            if label.contains(rd_core::tr!("Save changes", "保存修改")) {
                save_bottoms.push(rect.max.y);
            }
            if label.contains(rd_core::tr!("Reject", "拒绝")) {
                reject_bottoms.push(rect.max.y);
            }
            labels.push(label);
        }
    }
    output.drop_without_applying_deltas();
    assert!(
        !save_bottoms.is_empty(),
        "approve button rendered: {labels:?}"
    );
    assert!(
        !reject_bottoms.is_empty(),
        "reject button rendered: {labels:?}"
    );
    assert!(
        save_bottoms
            .iter()
            .chain(&reject_bottoms)
            .all(|bottom| *bottom <= 480.),
        "buttons reachable inside 720x480: save={save_bottoms:?} reject={reject_bottoms:?}"
    );
    assert!(
        labels.iter().any(|label| label.contains("ORIGINAL-TAIL")),
        "original changed line visible"
    );
    // Wrap breaks may split the long line across galley rows; flatten them
    // before checking the replacement's start and very end are present.
    let flattened: String = labels.concat().replace('\n', "");
    assert!(
        flattened.contains("NEWTAIL-"),
        "replacement start visible, not truncated"
    );
    assert!(
        flattened.contains("-ENDMARKER"),
        "replacement end visible past 30k chars"
    );
    Ok(())
}

#[tokio::test]
async fn successful_receipt_is_retained_across_frames_and_full_save_path() -> rd_core::Result<()> {
    let mut fx = fixture(None)?;
    let library = crate::ui::library::Panel::default();
    let mut panel = Panel::default();
    let scope = fx.cx.scope();
    panel.start(
        &mut fx.cx,
        Box::new(Request {
            scope,
            action: Action::Create {
                title: "保留成功".into(),
                body: "保留正文。".into(),
            },
        }),
    );
    let phase_is_review = |panel: &Panel| {
        matches!(
            panel.state.as_ref().map(|state| &state.phase),
            Some(Phase::Review { .. })
        )
    };
    let mut reached_review = false;
    for _ in 0..300 {
        panel.poll(&mut fx.cx, &library);
        if phase_is_review(&panel) {
            reached_review = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(reached_review, "background resolve reached Review");
    // The delivered receipt cleared its receiver slot immediately.
    assert!(
        panel
            .state
            .as_ref()
            .is_some_and(|state| state.receipts.is_none())
    );
    // Extra frames must retain the successful Review, not clobber it with a
    // spurious Disconnected.
    for _ in 0..5 {
        panel.poll(&mut fx.cx, &library);
    }
    assert!(phase_is_review(&panel), "Review retained across frames");

    panel.approve(&mut fx.cx, &library);
    assert!(matches!(
        panel.state.as_ref().map(|state| &state.phase),
        Some(Phase::Confirming { .. })
    ));
    let mut finished = false;
    for _ in 0..300 {
        panel.poll(&mut fx.cx, &library);
        if matches!(
            panel.state.as_ref().map(|state| &state.phase),
            Some(Phase::Finished { .. })
        ) {
            finished = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(finished, "confirmation and save reached Finished");
    for _ in 0..5 {
        panel.poll(&mut fx.cx, &library);
    }
    assert!(
        matches!(
            panel.state.as_ref().map(|state| &state.phase),
            Some(Phase::Finished { ok: true, .. })
        ),
        "expected retained successful finish"
    );
    if let Some(Phase::Finished { message, .. }) = panel.state.as_ref().map(|state| &state.phase) {
        assert!(message.contains("Note created"), "{message}");
    }
    let file = fx.vault.join("收件箱/ResearchDesk/保留成功.md");
    assert!(fs::read_to_string(&file)?.contains("保留正文"));
    Ok(())
}

#[tokio::test]
async fn short_note_review_body_fully_visible_at_wide_and_narrow() -> rd_core::Result<()> {
    let fx = fixture(None)?;
    let before_text = "---\nrd_scope: library\ntitle: 短笔记\n---\n\n# 短笔记\n\n第一行正文。\n第二行正文。\nLASTLINE-MARKER 末行。\n";
    let file = rd_core::FileRef {
        root: fx.cx.vault_id,
        path: rd_core::RelPath::new("收件箱/ResearchDesk/短笔记.md")?,
    };
    let review = Review {
        kind: ReviewKind::Trash,
        file: file.clone(),
        title: "短笔记".into(),
        access: AccessKind::Library,
        workspace_id: fx.cx.workspace_id,
        project_id: fx.cx.project_id,
        change: None,
        before_text: before_text.to_owned(),
        after_text: String::new(),
        expected_revision: Some(rd_core::Revision::of(before_text.as_bytes())),
        item: Some(TaskId::new()),
        find: None,
        replace: None,
        record_owner: Some(RecordOwner::Library),
        expected_links: Vec::new(),
    };
    let mut state = StewardState {
        generation: 11,
        task: TaskId::new(),
        workspace_id: fx.cx.workspace_id,
        project_id: fx.cx.project_id,
        phase: Phase::Review {
            review: Box::new(review),
            staged: rd_core::ProposalId::new(),
        },
        receipts: None,
    };
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    for (width, height) in [(720., 480.), (1280., 900.)] {
        let mut render = |ctx: &egui::Context| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, height),
                    )),
                    ..Default::default()
                },
                |_ui| {
                    let _ = super::view::render(ctx, &mut state, &fx.cx);
                },
            )
        };
        // Settle the self-sizing modal over several frames before measuring:
        // its centered position and scroll extent converge only after the
        // first frames.
        for _ in 0..3 {
            render(&ctx).drop_without_applying_deltas();
        }
        let output = render(&ctx);
        let mut marker: Option<(f32, f32)> = None;
        let mut button_bottoms: Vec<f32> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        for clipped in &output.shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                let label = text.galley.text().to_owned();
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                if label.contains("LASTLINE-MARKER") {
                    marker = Some((rect.max.y, clipped.clip_rect.max.y));
                }
                if label.contains(rd_core::tr!("Move to trash", "移入回收站"))
                    || label.contains(rd_core::tr!("Reject", "拒绝"))
                {
                    button_bottoms.push(rect.max.y);
                }
                labels.push(label);
            }
        }
        output.drop_without_applying_deltas();
        let (marker_bottom, clip_bottom) =
            marker.unwrap_or_else(|| panic!("last line rendered at {width}x{height}: {labels:?}"));
        assert!(
            marker_bottom <= height,
            "short note last line inside {width}x{height}: {marker_bottom}"
        );
        assert!(
            marker_bottom <= clip_bottom + 1.,
            "short note last line not clipped away at {width}x{height}: bottom {marker_bottom} clip {clip_bottom}"
        );
        assert!(
            !button_bottoms.is_empty() && button_bottoms.iter().all(|bottom| *bottom <= height),
            "footer reachable at {width}x{height}: {button_bottoms:?}"
        );
    }
    Ok(())
}

#[test]
fn request_debug_never_echoes_note_text() {
    let request = Request {
        scope: Scope::default(),
        action: Action::Create {
            title: "秘密标题".into(),
            body: "秘密正文不应出现在调试输出".into(),
        },
    };
    let rendered = format!("{request:?}");
    assert!(!rendered.contains("秘密标题"));
    assert!(!rendered.contains("秘密正文"));
    assert!(rendered.contains("<redacted>"));
}
