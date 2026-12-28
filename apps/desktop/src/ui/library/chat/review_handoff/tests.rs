use super::*;
use rd_core::{Rect10000, Result};
use rd_library::{Candidate, Catalog, Paper};
use std::sync::Arc;

fn paper(title: &str, sha: Option<Revision>) -> Paper {
    Paper {
        id: PaperId::new(),
        meta: Candidate {
            title: title.to_owned(),
            authors: "Test Author".to_owned(),
            year: "2024".to_owned(),
            venue: "Journal of Testing".to_owned(),
            doi: "10.1000/testing.1".to_owned(),
            sha,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn panel_with(papers: Vec<Paper>) -> Panel {
    let mut panel = Panel::default();
    panel.rows = papers.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    panel.catalog = Arc::new(Catalog {
        papers,
        ..Default::default()
    });
    panel
}

fn turn(
    papers: &[(PaperId, Option<Revision>, String)],
    evidence: Vec<Passage>,
    answer: &str,
) -> Exchange {
    Exchange {
        trail: Default::default(),
        details: Default::default(),
        discussion: None,
        local: false,
        coverage: String::new(),
        query: "Compare the mechanisms.".into(),
        answer: answer.into(),
        model: "test-model".into(),
        lines: crate::ui::library::chat::citations::parse(answer, &evidence),
        evidence,
        papers: papers.to_vec(),
    }
}

#[test]
fn handoff_keeps_answer_as_markdown_and_separates_warned_claims() -> Result<()> {
    let sha = Revision::of(b"paper");
    let kept = paper("Alpha graphs", Some(sha));
    let lead = paper("Beta records", None);
    let panel = panel_with(vec![kept.clone(), lead.clone()]);
    let evidence = vec![Passage {
        paper: Some(kept.id),
        source: Source::Pdf {
            sha,
            page: 3,
            boxes: vec![Rect10000([0, 0, 10, 10])],
        },
        text: "Alpha builds a layered graph index.".into(),
    }];
    let answer = "Alpha uses layers [E1].\n\nThis claim has no source.";
    let exchange = turn(
        &[
            (kept.id, Some(sha), kept.meta.title.clone()),
            (lead.id, None, lead.meta.title.clone()),
        ],
        evidence,
        answer,
    );
    let md = review_markdown(&exchange, &panel);
    // The answer itself is editable Markdown, not fenced plain text.
    assert!(md.contains("Alpha uses layers [E1]."));
    assert!(!md.contains("```text\nAlpha uses layers"));
    // Warned claims are listed under the citation check, not dropped.
    assert!(md.contains("Citation check") || md.contains("引文核对"));
    assert!(md.contains("This claim has no source."));
    // Identifiers survive only for the version-matched kept paper.
    assert!(md.contains("10.1000/testing.1"));
    // The excerpt-less paper is a lead, separated from verified evidence.
    assert!(md.contains("Beta records"));
    assert!(md.contains("lead") || md.contains("线索"));
    assert!(md.contains("p. 3") || md.contains("第 3 页"));
    Ok(())
}

#[test]
fn metadata_only_turn_fabricates_no_anchor() -> Result<()> {
    let lead = paper("Beta records", None);
    let panel = panel_with(vec![lead.clone()]);
    let exchange = turn(
        &[(lead.id, None, lead.meta.title.clone())],
        vec![],
        "Beta looks related by title alone.",
    );
    let md = review_markdown(&exchange, &panel);
    assert!(md.contains("Beta looks related by title alone."));
    assert!(md.contains("No evidence excerpts") || md.contains("没有证据摘录"));
    assert!(md.contains("lead") || md.contains("线索"));
    assert!(!md.contains("[E1]"));
    assert!(!md.contains("p. "));
    Ok(())
}

#[test]
fn drifted_record_loses_its_identifiers_in_the_handoff() -> Result<()> {
    let sha = Revision::of(b"old-version");
    let then = paper("Alpha graphs", Some(sha));
    let mut now = then.clone();
    now.meta.title = "Alpha graphs, revised".into();
    let panel = panel_with(vec![now]);
    let exchange = turn(
        &[(then.id, Some(sha), then.meta.title.clone())],
        vec![],
        "Alpha answer.",
    );
    let md = review_markdown(&exchange, &panel);
    assert!(!md.contains("10.1000/testing.1"));
    assert!(md.contains("identifiers omitted") || md.contains("标识已省略"));
    Ok(())
}

#[test]
fn changed_doi_is_current_at_export_never_turn_evidence() -> Result<()> {
    // Identical title and PDF digest; only the mutable DOI was corrected
    // after the turn. The new DOI may appear only under the explicit
    // current-at-export label, never as a frozen turn fact.
    let sha = Revision::of(b"same-pdf");
    let frozen = paper("Alpha graphs", Some(sha));
    let mut corrected = frozen.clone();
    corrected.meta.doi = "10.1000/changed-doi".into();
    let panel = panel_with(vec![corrected]);
    let exchange = turn(
        &[(frozen.id, Some(sha), frozen.meta.title.clone())],
        vec![],
        "Alpha answer.",
    );
    let md = review_markdown(&exchange, &panel);
    let label = md
        .find("Current library record at export")
        .or_else(|| md.find("导出时当前文献库记录"))
        .expect("mutable facts must carry the current-at-export label");
    let doi = md.find("10.1000/changed-doi").expect("corrected DOI shown");
    assert!(doi > label, "{md}");
    // The frozen digest line precedes the mutable-facts line.
    let digest = md.find(&sha.to_string()).expect("frozen digest shown");
    assert!(digest < label, "{md}");
    assert!(!md.contains("10.1000/testing.1"));
    Ok(())
}
