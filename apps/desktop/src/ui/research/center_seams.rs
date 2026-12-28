//! Exercise real approvals, background writes and journal reloads without a window or provider.
use super::*;
use rd_research::{Material, build_context, parse_reply};
use std::fs;

struct Fixture {
    panel: Panel,
    cx: Desk,
    ctx: egui::Context,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("rd-draft-").tempdir()?;
        let vault = dir.path().join("测试库");
        fs::create_dir_all(vault.join("研究概念"))?;
        let mut cx = Desk::new(
            rd_store::Store::open(&dir.path().join("缓存"))?,
            tokio::runtime::Handle::current(),
        )?;
        cx.bind_vault(&vault)?;
        let project = cx.add_project("核验课题".into());
        cx.change_project(project);
        let ctx = egui::Context::default();
        let mut panel = Panel::default();
        panel.reset(&cx);
        panel.journal = Some(Journal::start(&cx, &ctx));
        panel.board.draft = Draft::empty(&cx);
        Ok(Self {
            panel,
            cx,
            ctx,
            dir,
        })
    }

    async fn finish(&mut self) -> Result<()> {
        if let Some(job) = self.panel.approved_save.as_mut() {
            let event = flow::test_support::finish(job).await;
            assert!(self.panel.saving_approved_change());
            self.panel.finish_approved_save(&mut self.cx, event)?;
        }
        if let Some(receipt) = &mut self.panel.save_receipt {
            let result = (&mut receipt.ack).await.expect("journal dropped save acknowledgement");
            return self.panel.finish_save_receipt(&mut self.cx, result);
        }
        let mut job = self.panel.job.take().expect("expected a research job");
        let id = job.task;
        let event = flow::test_support::finish(&mut job).await?;
        self.panel.apply(&self.ctx, &mut self.cx, id, event)
    }

    fn stage(&mut self) -> Result<Pending> {
        let (task, review) = self.panel.preview.take().expect("expected a review");
        Pending::save(&self.cx, task, review)
    }

    async fn stage_note(&mut self) -> Result<Pending> {
        let input = &mut self.panel.board.draft.input;
        input.name = "核验笔记".into();
        input.body = "已审阅的正文".into();
        input.links.push(String::new()); // Removed only in the rendered change.
        self.panel.plan_note(&self.ctx, &mut self.cx);
        self.finish().await?;
        self.stage()
    }

    async fn reload(&mut self) -> Result<Board> {
        let original = self.cx.project_id;
        let other = self.cx.add_project("其他课题".into());
        self.cx.change_project(other);
        self.panel.receive(Intent::Changed, &mut self.cx);
        self.cx.change_project(original);
        self.panel.receive(Intent::Changed, &mut self.cx);
        let load = Persist::Load(original, Box::new(Draft::empty(&self.cx)));
        self.panel.store(&mut self.cx, load);
        flow::test_support::loaded(self.panel.journal.as_mut().unwrap()).await
    }
}

#[tokio::test]
async fn source_patch_keeps_a_note_derived_from_the_same_task() -> Result<()> {
    let mut f = Fixture::new()?;
    let project = f.dir.path().join("工程");
    fs::create_dir(&project)?;
    let path = project.join("source.rs");
    fs::write(&path, "let n = 4;")?;
    let root = RootId::new();
    f.cx.roots
        .register(root, &project, rd_platform::RootKind::Project)?;
    f.cx.project_roots.push((root, project));
    let io = Sources::from_desk(&f.cx);
    let range = Range::new(FileRef {
        root,
        path: RelPath::new("source.rs")?,
    });
    let (doc, evidence) = io.selection(&range)?;
    let material = Material::editable(f.cx.project_id, evidence).in_document(&doc)?;
    let context = build_context(f.cx.project_id, &[material], "修改参数")?;
    let reply = serde_json::json!({
        "text": "修改建议 [S1]", "sources": ["S1"],
        "action": {
            "type": "replace", "file": "S1", "base": doc.revision,
            "original": "let n = 4;", "replacement": "let n = 5;"
        }
    });
    let answer = parse_reply(&context, &reply.to_string())?;
    let id = f.panel.append(&mut f.cx, Goal::Code, "修改参数".into());
    f.panel.apply(&f.ctx, &mut f.cx, Some(id), Event::Collected(context))?;
    f.panel.update(&mut f.cx, id, |r| r.task.apply(Step::Approve))?;
    let output = flow::Output {
        answer: Some(answer),
        ..Default::default()
    };
    f.panel.answered(&mut f.cx, id, output, None, vec![])?;
    let record = f.panel.board.find(id)?;
    let mut draft = Draft::from_answer(&f.cx, record, NoteKind::Concept, "修改建议 [S1]", "")?;
    draft.input.body = "另行手改的笔记 [S1]".into();
    f.panel.offer_draft(&mut f.cx, draft);
    let review = Review::suggestion(&io, f.panel.board.find(id)?, &Default::default())?;
    f.panel.apply(&f.ctx, &mut f.cx, Some(id), Event::Review(review))?;
    let pending = f.stage()?;
    f.panel.decide(&f.ctx, &mut f.cx, pending, Decision::Approve)?;
    f.finish().await?;
    assert_eq!(fs::read_to_string(path)?, "let n = 5;");
    assert_eq!(f.panel.board.draft.input.body, "另行手改的笔记 [S1]");
    let board = f.reload().await?;
    assert_eq!(board.draft.origin, Some(id));
    assert_eq!(board.draft.input.body, "另行手改的笔记 [S1]");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn edits_after_staging_survive_the_older_save() -> Result<()> {
    for before_approval in [true, false] {
        let mut f = Fixture::new()?;
        let pending = f.stage_note().await?;
        if before_approval {
            f.panel.board.draft.input.body = "尚未批准的新正文".into();
            f.panel.persist_draft(&mut f.cx);
        }
        f.panel.decide(&f.ctx, &mut f.cx, pending, Decision::Approve)?;
        if !before_approval {
            f.panel.board.draft.input.tags.push("写入期间的标签".into());
            f.panel.persist_draft(&mut f.cx);
        }
        f.finish().await?;
        let saved = fs::read_to_string(f.dir.path().join("测试库/研究概念/核验笔记.md"))?;
        assert!(saved.contains("已审阅的正文"));
        assert!(!saved.contains("尚未批准的新正文") && !saved.contains("写入期间的标签"));
        let board = f.reload().await?;
        if before_approval {
            assert_eq!(board.draft.input.body, "尚未批准的新正文");
        } else {
            assert_eq!(board.draft.input.tags, ["写入期间的标签"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn project_ownership_searches_only_selected_exact_shared_revision() -> anyhow::Result<()> {
    let mut f = Fixture::new()?;
    let path = f.dir.path().join("测试库/研究概念/共享.md");
    fs::write(&path, "---\nproject: 核验课题\n---\n唯一检索词和原版正文\n")?;
    let file = FileRef { root: f.cx.vault_id, path: RelPath::new("研究概念/共享.md")? };
    let sha = f.cx.roots.read_text(&file)?.revision.unwrap();
    let receiver = f.cx.add_project("接收课题".into());
    let destination = format!("{}/{receiver}", f.cx.workspace_key());
    Sources::from_desk(&f.cx).share(destination, flow::SharedNote { file: file.clone(), sha })?;
    f.cx.change_project(receiver);
    let io = Sources::from_desk(&f.cx);
    assert_eq!(io.shared_document(&flow::SharedNote { file: file.clone(), sha })?.revision, Some(sha));
    assert!(io.editable_document(&file).is_err());
    let mut prefs = Project { local: true, ..Default::default() };
    let choices = Choices { query: "找选段".into(), term: "唯一检索词".into(), ..Default::default() };
    let token = tokio_util::sync::CancellationToken::new();
    assert!(io.collect(&prefs, &choices, &[], &token).is_err());
    prefs.notes.push(file.clone());

    let found = io.collect(&prefs, &choices, &[], &token)?;
    let [hit] = found.items.as_slice() else { panic!("expected one shared hit"); };
    assert_eq!(hit.evidence.excerpt, "唯一检索词和原版正文");
    assert_eq!(hit.evidence.source, Source::Text { file: file.clone(), sha, lines: LineSpan { start: 4, end: 4 } });

    fs::write(&path, "唯一检索词和未共享的替换正文")?;
    assert!(io.collect(&prefs, &choices, &[], &token).is_err());
    assert!(io.document(&file).is_err());
    assert!(io.shared_document(&flow::SharedNote { file, sha }).is_err());
    Ok(())
}

#[tokio::test]
async fn project_ownership_keeps_save_scope_until_journal_acknowledges_task() -> Result<()> {
    let mut f = Fixture::new()?;
    let pending = f.stage_note().await?;
    assert!(!f.panel.saving_approved_change());
    f.panel.decide(&f.ctx, &mut f.cx, pending, Decision::Reject)?;
    assert!(!f.panel.saving_approved_change());
    assert_eq!(f.panel.board.draft.input.body, "已审阅的正文");
    assert!(!f.dir.path().join("测试库/研究概念/核验笔记.md").exists());
    f.panel.plan_note(&f.ctx, &mut f.cx);
    f.finish().await?;
    let pending = f.stage()?;
    let id = pending.task;
    f.panel.decide(&f.ctx, &mut f.cx, pending, Decision::Approve)?;
    assert!(f.panel.saving_approved_change());
    f.panel.receive(Intent::Changed, &mut f.cx);
    f.panel.cancel(&mut f.cx, id);
    let file_result = flow::test_support::finish(f.panel.approved_save.as_mut().unwrap()).await;
    f.panel.finish_approved_save(&mut f.cx, file_result)?;
    assert!(f.panel.saving_approved_change());
    assert_eq!(f.panel.board.draft.input.body, "已审阅的正文");
    assert_ne!(f.panel.board.find(id)?.task.state, TaskState::Completed);

    let result = (&mut f.panel.save_receipt.as_mut().unwrap().ack)
        .await
        .expect("journal dropped save acknowledgement");
    let stored = f.cx.store.get::<Record>(
        rd_store::Table::Task,
        &format!("{}/research", f.cx.key()),
        &id.to_string(),
    )?.expect("journal acknowledged an absent Task row");
    assert_eq!(stored.task.state, TaskState::Completed);
    assert_eq!(stored.saved.unwrap().path, RelPath::new("研究概念/核验笔记.md")?);
    assert!(f.panel.saving_approved_change());
    f.panel.receive(Intent::Changed, &mut f.cx);
    f.panel.cancel(&mut f.cx, id);
    f.panel.finish_save_receipt(&mut f.cx, result)?;
    assert!(!f.panel.saving_approved_change());
    assert!(f.panel.board.draft.input.body.is_empty());
    let board = f.reload().await?;
    assert_eq!(board.find(id)?.task.state, TaskState::Completed);
    assert!(board.draft.origin.is_none() && board.draft.input.body.is_empty());
    Ok(())
}

#[tokio::test]
async fn project_ownership_keeps_draft_when_written_file_has_no_journal_receipt() -> Result<()> {
    let mut f = Fixture::new()?;
    let pending = f.stage_note().await?;
    let id = pending.task;
    f.panel.decide(&f.ctx, &mut f.cx, pending, Decision::Approve)?;
    let file_result = flow::test_support::finish(f.panel.approved_save.as_mut().unwrap()).await;
    assert!(file_result.is_ok());
    f.panel.journal = None;
    assert!(f.panel.finish_approved_save(&mut f.cx, file_result).is_err());
    assert!(!f.panel.saving_approved_change());
    assert!(f.panel.message.contains(tr!("File written", "文件已写入")));
    assert!(f.panel.message.contains(tr!("receipt", "回执")));
    assert_eq!(f.panel.board.draft.input.body, "已审阅的正文");
    assert_ne!(f.panel.board.find(id)?.task.state, TaskState::Completed);
    assert!(fs::read_to_string(f.dir.path().join("测试库/研究概念/核验笔记.md"))?.contains("已审阅的正文"));
    Ok(())
}
