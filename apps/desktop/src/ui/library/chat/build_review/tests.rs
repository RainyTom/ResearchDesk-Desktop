use super::*;
use rd_core::{Result, Revision};
use rd_library::{Candidate, Catalog, Hit, HitField, Paper};
use std::{path::PathBuf, sync::Arc};

fn paper(title: &str) -> Paper {
    Paper {
        id: PaperId::new(),
        meta: Candidate {
            title: title.to_owned(),
            authors: "Test Author".to_owned(),
            year: "2024".to_owned(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn panel_with(papers: Vec<Paper>, hits: &[PaperId]) -> Panel {
    let mut panel = Panel::default();
    panel.catalog_ready = true;
    panel.query_sent = Some(panel.view.query.clone());
    panel.rows = papers
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    panel.catalog = Arc::new(Catalog {
        papers,
        ..Default::default()
    });
    panel.hits = hits
        .iter()
        .map(|&id| Hit {
            paper: id,
            note: None,
            page: None,
            field: HitField::Unfiltered,
            snippet: String::new(),
        })
        .collect();
    panel
}

fn desk(papers: &[Paper]) -> Result<(tempfile::TempDir, Desk)> {
    let dir = tempfile::Builder::new()
        .prefix("rd-build-review-")
        .tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("store"))?,
        tokio::runtime::Handle::current(),
    )?;
    cx.queue.clear();
    for p in papers {
        cx.papers.push(crate::desk::PaperInfo {
            id: p.id,
            title: p.meta.title.clone(),
            key: p.meta.title.clone(),
            pdf: None,
            report: None,
            bibtex: String::new(),
            projects: vec![],
            sha: p.meta.sha,
        });
    }
    Ok((dir, cx))
}

#[test]
fn top_k_ignores_the_placeholder_single_selection() {
    let a = paper("Alpha");
    let b = paper("Beta");
    let c = paper("Gamma");
    let mut panel = panel_with(
        vec![a.clone(), b.clone(), c.clone()],
        &[a.id, b.id, c.id],
    );
    panel.selection.insert(c.id);
    assert_eq!(review_ids(&panel, 2), [a.id, b.id]);
}

#[test]
fn explicit_multi_selection_wins_in_visible_hit_order() {
    let a = paper("Alpha");
    let b = paper("Beta");
    let c = paper("Gamma");
    let mut panel = panel_with(
        vec![a.clone(), b.clone(), c.clone()],
        &[a.id, b.id, c.id],
    );
    panel.selection.insert(c.id);
    panel.selection.insert(a.id);
    assert_eq!(review_ids(&panel, 2), [a.id, c.id]);
    // The user's cap stops even an explicit selection, in hit order.
    assert_eq!(review_ids(&panel, 1), [a.id]);
}

#[test]
fn drifted_multi_selection_is_never_readded_from_the_catalog() {
    let a = paper("Alpha");
    let x = paper("Xray");
    let y = paper("Yankee");
    let mut panel = panel_with(vec![x.clone(), y.clone()], &[a.id]);
    panel.selection.insert(x.id);
    panel.selection.insert(y.id);
    assert!(review_ids(&panel, 6).is_empty());
}

#[test]
fn prompt_separates_original_claims_from_metadata_cues() {
    let prompt = review_prompt(3, 1, "HNSW memory overhead");
    assert!(prompt.contains("Markdown"));
    assert!(prompt.contains("[P1]"));
    assert!(prompt.contains("[P3]"));
    assert!(prompt.contains("[E"));
    assert!(prompt.contains("Unresolved") || prompt.contains("未解决"));
    assert!(prompt.contains("2 attached") || prompt.contains("2 篇"));
    // The active search question is preserved verbatim as quoted focus,
    // explicitly not as source evidence.
    assert!(prompt.contains("> HNSW memory overhead"));
    assert!(
        prompt.contains("Research focus") || prompt.contains("研究焦点"),
        "{prompt}"
    );
    assert!(
        prompt.contains("not source evidence") || prompt.contains("不是来源证据"),
        "{prompt}"
    );
}

#[tokio::test]
async fn build_review_parks_the_prior_draft_and_sends_nothing() -> Result<()> {
    let a = paper("Alpha");
    let b = paper("Beta");
    let papers = vec![a.clone(), b.clone()];
    let (_dir, mut cx) = desk(&papers)?;
    let mut panel = panel_with(papers, &[a.id, b.id]);
    panel.chat.query = "Already editing a question".into();
    panel.build_review_from_hits(&mut cx);
    assert_eq!(panel.recent_chats.len(), 1);
    assert_eq!(panel.recent_chats[0].query, "Already editing a question");
    assert_eq!(panel.chat.mentions, [a.id, b.id]);
    assert!(panel.chat.query.contains("Markdown"));
    assert!(panel.chat.idle());
    assert!(!panel.chat.use_pdf);
    assert!(cx.queue.is_empty());
    assert!(panel.chat.references.active());
    Ok(())
}

#[tokio::test]
async fn build_review_without_hits_or_bindable_papers_keeps_the_current_chat() -> Result<()> {
    let a = paper("Alpha");
    let (_dir, mut cx) = desk(&[a.clone()])?;
    let mut panel = panel_with(vec![a.clone()], &[]);
    panel.chat.query = "keep me".into();
    panel.build_review_from_hits(&mut cx);
    assert_eq!(panel.chat.query, "keep me");
    assert!(panel.chat.mentions.is_empty());
    assert!(panel.recent_chats.is_empty());

    // Selection drift: a hit whose paper is not bound in Desk aborts cleanly.
    let ghost = paper("Ghost");
    let mut drifted = panel_with(vec![a.clone(), ghost.clone()], &[ghost.id]);
    drifted.chat.query = "still mine".into();
    drifted.build_review_from_hits(&mut cx);
    assert_eq!(drifted.chat.query, "still mine");
    assert!(drifted.chat.mentions.is_empty());
    assert!(drifted.recent_chats.is_empty());

    // Multi-selection drifted out of the visible hits blocks the same way:
    // nothing is re-added from the wider catalog.
    let x = paper("Xray");
    let y = paper("Yankee");
    let mut gone = panel_with(vec![x.clone(), y.clone()], &[a.id]);
    gone.selection.insert(x.id);
    gone.selection.insert(y.id);
    gone.chat.query = "keep my draft".into();
    gone.build_review_from_hits(&mut cx);
    assert_eq!(gone.chat.query, "keep my draft");
    assert!(gone.chat.mentions.is_empty());
    assert!(gone.recent_chats.is_empty());
    Ok(())
}

#[tokio::test]
async fn mixed_pdf_draft_keeps_the_search_focus_and_enables_pdf_excerpts() -> Result<()> {
    let sha = Revision::of(b"alpha-pdf");
    let mut with_pdf = paper("Alpha");
    with_pdf.meta.sha = Some(sha);
    let without_pdf = paper("Beta");
    let papers = vec![with_pdf.clone(), without_pdf.clone()];
    let (_dir, mut cx) = desk(&papers)?;
    let mut panel = panel_with(papers, &[with_pdf.id, without_pdf.id]);
    panel.versions.insert(sha, PathBuf::from("alpha.pdf"));
    panel.view.query.text = "Alpha versus Beta mechanisms".into();
    panel.query_sent = Some(panel.view.query.clone());
    panel.build_review_from_hits(&mut cx);
    assert_eq!(panel.chat.mentions, [with_pdf.id, without_pdf.id]);
    // Only one attachment has a PDF: excerpts stay enabled for that subset
    // instead of suppressing PDF use for the whole draft.
    assert!(panel.chat.use_pdf);
    assert!(panel.chat.query.contains("> Alpha versus Beta mechanisms"));
    assert!(panel.chat.query.contains("1 attached") || panel.chat.query.contains("1 篇"));
    assert!(panel.chat.info.contains("PDF"));
    assert!(cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn pdf_documents_prepares_only_the_frozen_pdf_subset() -> Result<()> {
    let sha = Revision::of(b"alpha-pdf");
    let mut with_pdf = paper("Alpha");
    with_pdf.meta.sha = Some(sha);
    let without_pdf = paper("Beta");
    let mut drifted = paper("Gamma");
    drifted.meta.sha = Some(Revision::of(b"gamma-pdf"));
    let papers = vec![with_pdf.clone(), without_pdf.clone(), drifted.clone()];
    let (_dir, mut cx) = desk(&papers)?;
    cx.papers
        .iter_mut()
        .find(|entry| entry.id == drifted.id)
        .expect("drifted entry")
        .sha = Some(Revision::of(b"someone-else"));
    let snapshots: Vec<Snapshot> = papers.iter().map(|p| Snapshot::of(p, None)).collect();
    let (documents, skipped) = pdf_documents(&snapshots, &cx)?;
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].id, with_pdf.id);
    assert_eq!(documents[0].sha, sha);
    assert_eq!(skipped, 2);

    let ghost = paper("Ghost");
    let ghost_snapshots = vec![Snapshot::of(&ghost, None)];
    assert!(pdf_documents(&ghost_snapshots, &cx).is_err());
    Ok(())
}

#[tokio::test]
async fn removing_all_attachments_blocks_paper_refs_in_both_languages() -> Result<()> {
    use crate::ui::library::chat::request;
    let a = paper("Alpha");
    let b = paper("Beta");
    let papers = vec![a.clone(), b.clone()];
    let (_dir, cx) = desk(&papers)?;
    let panel = panel_with(papers, &[a.id, b.id]);
    // Wording-level signal, both languages (locale-independent literals).
    assert!(request::attached("Write a review of the attached papers"));
    assert!(request::attached("请对已附加论文做对比综述"));
    assert!(request::attached("所附加论文中有一篇没有 PDF"));

    let chat = Chat {
        range: Range::General,
        ..Default::default()
    };
    // Chinese wording alone is refused with no attachments.
    assert!(
        chat.turn_selection(&panel, &cx, "请对已附加论文做对比综述")
            .is_err()
    );
    // English wording alone is refused the same way.
    assert!(
        chat.turn_selection(&panel, &cx, "Write a review of the attached papers")
            .is_err()
    );
    // Structural signal: wording edited away, [P…] citations remain, scope
    // is the no-sources General scope left by removing every attachment.
    assert!(
        chat.turn_selection(&panel, &cx, "比较这些论文 [P1] 与 [P2] 的机制")
            .is_err()
    );
    assert!(
        chat.turn_selection(&panel, &cx, "Compare these papers [P1] and [P2]")
            .is_err()
    );
    // Defensible edit: citations edited out, so a general sourceless
    // question is allowed again.
    assert!(matches!(
        chat.turn_selection(&panel, &cx, "总结似然无关推断的一般思路"),
        Ok(None)
    ));
    Ok(())
}

#[tokio::test]
async fn build_review_refuses_while_results_pending_without_touching_draft() -> Result<()> {
    let a = paper("Alpha");
    let papers = vec![a.clone()];
    let (_dir, mut cx) = desk(&papers)?;
    let mut panel = panel_with(papers, &[a.id]);
    panel.chat.query = "keep my draft".into();
    panel.searching = true;
    assert!(panel.waiting_for_results(), "pending re-search");
    panel.build_review_from_hits(&mut cx);
    assert_eq!(panel.chat.query, "keep my draft");
    assert!(panel.chat.mentions.is_empty());
    assert!(panel.recent_chats.is_empty());
    assert!(cx.queue.is_empty());
    Ok(())
}
