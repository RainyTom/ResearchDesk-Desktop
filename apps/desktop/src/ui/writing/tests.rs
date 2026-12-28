use super::*;
use crate::flow::tools::{self, ToolTarget};
use rd_store::Store;
use std::fs;

fn fixture() -> Result<(tempfile::TempDir, Desk, Panel, FileRef)> {
    let dir = tempfile::Builder::new().prefix("rd-manuscript-").tempdir()?;
    let vault = dir.path().join("知识库");
    fs::create_dir_all(vault.join("论文写作"))?;
    let mut cx = Desk::new(Store::open(&dir.path().join("data"))?, tokio::runtime::Handle::current())?;
    cx.bind_vault(&vault)?;
    let project = cx.add_project("甲".into());
    cx.change_project(project);
    cx.project_roots_ready = true;
    cx.queue.clear();
    let file = FileRef { root: cx.vault_id, path: RelPath::new("论文写作/章节.md")? };
    fs::write(vault.join(&file.path), "---\nproject: 甲\n---\n原稿")?;
    let mut panel = Panel::default();
    panel.reload(&mut cx);
    Ok((dir, cx, panel, file))
}

#[tokio::test]
async fn manuscript_title_wraps_without_hiding_handoff_actions() -> Result<()> {
    let (_dir, mut cx, mut panel, mut file) = fixture()?;
    let title = "Experimental protocol and evidence for the cross-project replication study.md";
    file.path = RelPath::new(format!("论文写作/{title}"))?;
    fs::write(cx.vault.as_ref().unwrap().join(&file.path), "---\nproject: 甲\n---\nDraft")?;
    let opened = flow::load(&cx.roots, file, None)?;
    panel.opened(&mut cx, opened)?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    for width in [290., 450., 900.] {
        let scene = crate::ui::kit::geometry::draw(&ctx, width, vec![], |ui| panel.show(ui, &mut cx));
        let bounds = scene.full_text(title);
        let ask = scene.full_text(tr!("Ask project AI", "问课题 AI"));
        assert!(bounds.bottom() < ask.top());
        scene.full_text(tr!("Add existing files", "添加已有文件"));
        scene.full_text(tr!("Copy citation", "复制引文"));
    }
    Ok(())
}

#[tokio::test]
async fn manuscript_surface_hands_off_only_the_selected_revision() -> Result<()> {
    let (dir, mut cx, mut panel, _) = fixture()?;
    let base = dir.path().join("排版");
    fs::create_dir(&base)?;
    let root = RootId::new();
    cx.roots.register(root, &base, rd_platform::RootKind::Project)?;
    cx.project_roots.push((root, base.clone()));
    let roots = cx.roots.clone();
    for name in ["part.tex", "refs.bib", "main.tex"] {
        fs::write(base.join(name), "not rendered\nsource line")?;
        let file = flow::chosen_file(&cx, &base.join(name))?;
        panel.opened(&mut cx, flow::load(&roots, file, None)?)?;
    }
    let file = panel.session.active.clone().unwrap();
    panel.list_action(&mut cx, view::ListAction::Main)?;
    panel.list_action(&mut cx, view::ListAction::Move(1, 0))?;
    let ms = &panel.session.book().unwrap().manuscript;
    assert_eq!(ms.main.as_ref(), Some(&file));
    assert_eq!(ms.chapters.first(), Some(&file));
    assert_eq!(ms.dependencies[0].path, RelPath::new("refs.bib")?);
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let output = ctx.run_ui(Default::default(), |ui| panel.show(ui, &mut cx));
    let labels = output.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) => Some(t.galley.text()), _ => None,
    }).collect::<Vec<_>>();
    assert!(labels.contains(&tr!("Ask project AI", "问课题 AI")));
    assert!(!labels.iter().any(|s| s.contains("not rendered")));
    output.drop_without_applying_deltas();
    panel.handoff(&mut cx)?;
    let Some(Intent::Handoff { target, scope }) = cx.queue.pop_front() else { panic!() };
    assert!(matches!(&target, ToolTarget::CodeLocation { file: f, .. } if f == &file));
    assert_eq!(tools::plan(&cx, target.clone(), scope.clone())?.path(), base.join("main.tex"));
    let evidence = panel.support(&cx)?;
    assert_eq!(evidence.excerpt, "not rendered\nsource line");
    assert!(matches!(&evidence.source, Source::Text { file: f, lines: LineSpan { start: 1, end: 2 }, .. } if f == &file));
    let text = panel.clipboard_text(&cx, &Intent::InsertEvidence(evidence))?;
    assert!(text.contains("% rd:v1 text"));
    assert!(!text.contains(&base.display().to_string()));
    assert!(panel.pending_edit(None).is_none());
    fs::write(base.join("main.tex"), "updated")?;
    assert!(tools::plan(&cx, target, scope).is_err());
    assert!(panel.support(&cx).is_err());
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn project_ownership_selected_chapter_does_not_bypass_current_frontmatter() -> Result<()> {
    let (_dir, mut cx, mut panel, file) = fixture()?;
    let roots = cx.roots.clone();
    panel.opened(&mut cx, flow::load(&roots, file.clone(), None)?)?;
    assert!(panel.allows_chapter(&cx, &file));
    panel.handoff(&mut cx)?;
    let Some(Intent::Handoff { target, scope }) = cx.queue.pop_front() else { panic!() };
    assert!(matches!(&target, ToolTarget::Note(f) if f == &file));
    tools::plan(&cx, target, scope)?;
    let path = cx.vault.as_ref().unwrap().join(&file.path);
    fs::write(&path, "---\nproject: 乙\n---\n新正文")?;
    assert!(!panel.allows_chapter(&cx, &file));
    assert!(panel.support(&cx).is_err());
    assert!(panel.opened(&mut cx, flow::load(&roots, file.clone(), None)?).is_err());
    assert!(panel.handoff(&mut cx).is_err());
    fs::write(&path, "旧章已经取消项目标签")?;
    assert!(panel.allows_chapter(&cx, &file));
    panel.opened(&mut cx, flow::load(&roots, file, None)?)?;
    assert!(panel.support(&cx).is_err());
    Ok(())
}

#[tokio::test]
async fn chapter_refresh_keeps_latest_revision_and_never_replaces_old_drafts() -> Result<()> {
    let (_dir, mut cx, mut panel, file) = fixture()?;
    let roots = cx.roots.clone();
    let original = roots.read_text(&file)?;
    let pending = original.change("未保存");
    let new = rd_writing::new_document(cx.vault_id, "甲", "新稿", Mode::Markdown, false)?;
    fs::create_dir(cx.vault.as_ref().unwrap().join("论文写作/甲"))?;
    let text = "---\nproject: 甲\n---\n新内容";
    let other = new.change(text);
    let path = cx.vault.as_ref().unwrap().join(&file.path);
    let key = cx.key();
    Session::save_drafts(&cx.store, &key, &[
        Draft { original, text: "未保存".into(), cursor: (1, 2) },
        Draft { original: new, text: text.into(), cursor: (0, 0) },
    ])?;
    panel.reload(&mut cx);
    panel.opened(&mut cx, flow::load(&roots, file.clone(), None)?)?;
    assert!(panel.handoff(&mut cx).is_err());
    assert!(panel.support(&cx).is_err());
    fs::write(&path, "B")?;
    panel.refresh_chapter(&cx, |_| Some(Revision::of(b"B")));
    fs::write(&path, "C")?;
    panel.refresh_chapter(&cx, |_| Some(Revision::of(b"C")));
    assert_eq!(panel.request.as_ref().unwrap().expected, Some(Revision::of(b"C")));
    panel.receive(Intent::Saved(roots.read_text(&file)?), &mut cx);
    panel.reload(&mut cx);
    assert_eq!(panel.pending_edit(Some(&file)), Some(pending));
    assert_eq!(panel.pending_edit(Some(&other.file)), Some(other.clone()));
    assert_eq!(fs::read_to_string(path)?, "C");
    panel.discard_file(&file, &mut cx);
    panel.reload(&mut cx);
    assert_eq!(panel.pending_edit(None), Some(other.clone()));
    panel.propose(&mut cx, &other.file)?;
    assert!(matches!(cx.queue.pop_front(), Some(Intent::Propose(change)) if change == other));
    assert_eq!(panel.pending_edit(None), Some(other));
    Ok(())
}
