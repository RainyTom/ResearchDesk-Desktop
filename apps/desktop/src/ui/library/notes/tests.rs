use super::*;
use crate::flow::tools::ToolTarget;
use egui::{Context, Event, PointerButton, RawInput, Shape};
use std::sync::Arc;

fn document(text: &str) -> Document {
    Document {
        file: FileRef { root: rd_core::RootId::new(), path: RelPath::new("收件箱/线索.md").unwrap() },
        revision: Some(Revision::of(text.as_bytes())), text: text.into(), bom: false, crlf: false,
    }
}

#[test]
fn quotes_only_the_visible_utf8_body_or_pinned_lines_and_never_retargets() {
    let header = "---\nproject: 甲\n...\n\n";
    let body = "开头\n证据甲\n证据乙\n";
    let text = format!("{header}{body}{}", "长".repeat(2000));
    let doc = document(&text);
    let sha = doc.revision.unwrap();
    let asset = Asset::read(doc.clone(), None, None, false);
    let Command::Quote { range, ask: false, .. } = asset.quote(false).unwrap() else { panic!() };
    assert_eq!(range.start, header.len());
    assert!(text[range].chars().count() <= 600);
    let focus = Some((sha, LineSpan { start: 6, end: 7 }));
    let mut asset = Asset::read(doc.clone(), None, focus, false);
    let Command::Quote { range, revision, ask: true, .. } = asset.quote(true).unwrap() else { panic!() };
    assert_eq!(&text[range], "证据甲\n证据乙");
    assert_eq!(revision, sha);
    assert_eq!(asset.excerpt.as_ref().unwrap().lines, LineSpan { start: 6, end: 7 });
    asset.update(Document { file: doc.file, ..document("替代版本") });
    assert!(asset.quote(true).is_none());
}

#[tokio::test]
async fn clean_report_is_read_only_and_handoff_pins_the_displayed_revision() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-note-dispatch-").tempdir()?;
    let vault = dir.path().join("知识库");
    std::fs::create_dir_all(vault.join("论文精读"))?;
    std::fs::create_dir_all(vault.join("收件箱"))?;
    let text = "---\ntitle: 论文\nproject: 甲\n---\n正文 [[私有]]";
    std::fs::write(vault.join("论文精读/报告.md"), text)?;
    std::fs::write(vault.join("收件箱/私有.md"), "[[报告]]")?;
    let mut cx = Desk::new(rd_store::Store::open(&dir.path().join("数据"))?, tokio::runtime::Handle::current())?;
    cx.bind_vault(&vault)?;
    let mut book = Catalog::default();
    book.reconcile(&mut rd_library::scan(&vault)?)?;
    let report = book.notes.iter().find(|n| n.report).unwrap();
    let id = report.id;
    let file = FileRef { root: cx.vault_id, path: report.path.clone() };
    let doc = cx.roots.read_text(&file)?;
    let mut panel = Panel::default();
    panel.bound = Some((cx.vault_id, cx.project_id));
    panel.notes.active = Some(id);
    panel.notes.assets.insert(id, Asset::read(doc.clone(), None, None, false));
    panel.catalog = Arc::new(book);
    assert!(panel.visible_editor(&cx).is_none());
    panel.set_report_mode(true);
    assert_eq!(panel.visible_editor(&cx), Some(id));
    cx.queue.clear();
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut frame = |events| {
        let out = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| panel.show_notes(ui, &mut cx));
        let locate = |name: &str| out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == name => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        }).expect("visible control");
        let points = (locate("正文 [[私有]]"), locate(tr!("Open externally", "在外部打开")));
        out.drop_without_applying_deltas();
        points
    };
    let (body, open) = frame(vec![]);
    for pos in [body, open] {
        for pressed in [true, false] {
            frame(vec![Event::PointerMoved(pos), Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: egui::Modifiers::NONE }]);
        }
        if pos == body { frame(vec![Event::Paste("改写".into())]); }
    }
    assert!(panel.pending_edit(None).is_none());
    assert!(panel.notes.inbound.is_empty() && panel.notes.outbound.is_empty());
    assert_eq!(panel.notes.paper, Some(panel.catalog.papers[0].id));
    assert!(matches!(cx.queue.pop_front(), Some(Intent::Handoff { target: ToolTarget::Note(target), scope })
        if target == file && scope.revisions == vec![(file.clone(), doc.revision.unwrap())]));
    panel.receive(Intent::Save, &mut cx);
    assert!(cx.queue.is_empty());
    let draft = Draft { id, base: doc.clone(), text: "恢复内容".into(), cursor: (0, 0) };
    panel.notes.assets.insert(id, Asset::read(doc.clone(), Some(draft), None, false));
    panel.receive(Intent::Save, &mut cx);
    assert!(matches!(cx.queue.pop_front(), Some(Intent::Propose(change)) if change == doc.change("恢复内容")));
    let mut other = doc.clone();
    other.text = "外部版本".into();
    other.revision = Some(Revision::of(other.text.as_bytes()));
    panel.receive(Intent::Saved(other), &mut cx);
    panel.receive(Intent::Save, &mut cx);
    assert!(cx.queue.is_empty());
    assert_eq!(panel.pending_edit(Some(&file)), Some(doc.change("恢复内容")));
    assert_eq!(std::fs::read_to_string(vault.join(file.path.as_path()))?, text);
    Ok(())
}

#[tokio::test]
async fn discarding_one_recovery_preserves_new_drafts_and_original_encoding() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-note-dispatch-").tempdir()?;
    let mut cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
    let mut panel = Panel::default();
    let mut base = document("初稿\n");
    base.file.root = cx.vault_id;
    base.bom = true;
    base.crlf = true;
    base.revision = Some(Revision::of("\u{feff}初稿\r\n".as_bytes()));
    let id = DocumentId::new();
    let draft = Draft { id, base: base.clone(), text: "改稿\n".into(), cursor: (0, 0) };
    panel.notes.assets.insert(id, Asset::read(base.clone(), Some(draft), None, false));
    let new = Document { file: FileRef { root: cx.vault_id, path: RelPath::new("收件箱/乙.md")? },
        text: String::new(), revision: None, bom: false, crlf: false };
    panel.notes.recover_new(vec![Draft { id: DocumentId::new(), base: new.clone(), text: "未保存".into(), cursor: (0, 0) }]);
    assert_eq!(panel.pending_edit(Some(&base.file)).unwrap().after, "\u{feff}改稿\r\n");
    panel.discard_file(&base.file, &mut cx);
    assert_eq!(panel.pending_edit(None), Some(new.change("未保存")));
    panel.discard_file(&new.file, &mut cx);
    assert!(panel.pending_edit(None).is_none());
    assert!(!dir.path().join(new.file.path.as_path()).exists());
    Ok(())
}
