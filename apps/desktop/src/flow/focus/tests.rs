use super::*;
use rd_core::{DocumentId, PaperId, ProjectId, Revision};
use rd_library::{Order, RetrievalMode, SearchArea};
use std::collections::BTreeSet;

fn report() -> Note {
    let text = "---\ntitle: 图检索\nyear: 2024\nvenue: SIGIR\nstatus: 已精读\ntags: [ANN]\n---\n";
    Note {
        id: DocumentId::new(),
        path: rd_library::new_note_path("论文精读", "图检索").unwrap(),
        revision: Revision::of(text.as_bytes()),
        online: true,
        report: true,
        title: "图检索".into(),
        project: None,
        metadata: rd_library::metadata(text).unwrap(),
        paired: None,
        links: vec![],
        preview: text.into(),
        diagnostic: None,
    }
}

#[test]
fn library_facets_intersect_without_importing_scope_or_search_terms() {
    let query = LibraryQuery {
        ccf: String::new(),
        venue_kind: None,
        project: Some(ProjectId::new()),
        area: SearchArea::Translation,
        text: "not in this title".into(),
        retrieval: RetrievalMode::Hybrid,
        has_pdf: true,
        constellation: Some(std::collections::BTreeSet::from([PaperId::new()])),
        order: Order::Authors,
        reverse: true,
        year: "2024".into(),
        venue: "sigir".into(),
        folder: "Reading list".into(),
        tag: "ANN".into(),
        status: Some(ReadState::Read),
    };
    // A saved query keeps the non-default retrieval mode and Has PDF facet
    // across serialization, exactly as stored library filters do.
    let restored: LibraryQuery =
        serde_json::from_str(&serde_json::to_string(&query).unwrap()).unwrap();
    assert_eq!(restored, query);
    assert_eq!(restored.retrieval, RetrievalMode::Hybrid);
    assert!(restored.has_pdf);
    assert_eq!(restored.constellation, query.constellation);
    let mut filter = Filter::from_query(&query);
    // Has PDF is a membership facet and hands off; the retrieval mode is a
    // ranking strategy and must not become a focus condition.
    assert!(filter.pdf_only);
    assert!(filter.title.is_empty(), "search terms are not imported");
    let mut paper = Paper {
        meta: report().metadata.candidate,
        tags: vec!["ANN".into()],
        folders: vec!["Reading list".into()],
        status: ReadState::Read,
        ..Default::default()
    };
    assert!(
        !filter.paper(&paper),
        "every facet matches but the handed-off Has PDF facet requires a version"
    );
    let sha = Revision::of(b"publication");
    paper.attach(sha, "", None);
    // The preserved constellation intersects membership: every other facet
    // matches, but this paper is outside the set handed off from the query.
    assert!(!filter.paper(&paper));
    filter.constellation.as_mut().unwrap().insert(paper.id);
    assert!(filter.paper(&paper));
    // Has PDF means a current version, exactly as in LibraryQuery: historical
    // versions alone must not widen membership past the library facet.
    paper.meta.sha = None;
    assert!(!paper.versions.is_empty());
    assert!(
        !filter.paper(&paper),
        "versions without a current sha do not satisfy the handed-off Has PDF facet"
    );
    paper.meta.sha = Some(sha);
    assert!(filter.paper(&paper));
    assert!(
        !filter.note(&report()),
        "virtual folders cannot match Markdown"
    );
    paper.tags[0] = "ANN-graph".into();
    assert!(!filter.paper(&paper));
    paper.tags[0] = "ANN".into();
    paper.status = ReadState::Paused;
    assert!(!filter.paper(&paper));
    paper.status = ReadState::Read;
    paper.meta.year = "2023".into();
    assert!(!filter.paper(&paper));
    filter.set_year("2023");
    assert!(filter.paper(&paper));
    filter.pdf_only = false;
    assert!(
        filter.paper(&paper),
        "clearing the facet widens the same paper"
    );
    // Some(empty) is an explicit no-results scope: preserved, active, and
    // named in the summary; it never falls back to the whole catalog.
    filter.constellation = Some(BTreeSet::new());
    assert!(filter.active());
    assert!(!filter.paper(&paper));
    assert!(!filter.note(&report()));
    assert!(filter.summary().contains("Paper universe · 0 papers"));
}

#[test]
fn constellation_scope_excludes_notes_until_cleared() {
    let mut filter = Filter::default();
    assert!(filter.note(&report()));
    filter.constellation = Some(BTreeSet::from([PaperId::new()]));
    assert!(filter.active());
    assert!(
        !filter.note(&report()),
        "notes carry no paper linkage, so none is eligible under a constellation"
    );
    assert!(!filter.paper(&Paper::default()));
    filter.constellation = None;
    assert!(!filter.active());
    assert!(filter.note(&report()));
}

#[test]
fn range_includes_both_ends_and_all_title_terms_are_required() {
    let mut filter = Filter::default();
    filter.start = "2021".into();
    filter.end = "2024".into();
    filter.title = "  INDEX   中文 ".into();
    let mut paper = Paper::default();
    paper.meta.title = "中文 Vector Indexes".into();
    for (year, matches) in [
        ("", false),
        ("2020", false),
        ("2021", true),
        ("2024", true),
        ("2024a", false),
        ("2025", false),
    ] {
        paper.meta.year = year.into();
        assert_eq!(filter.paper(&paper), matches, "{year}");
    }
    filter.end.clear();
    assert!(filter.paper(&paper));
    paper.meta.title = "Vector Indexes".into();
    assert!(!filter.paper(&paper));
    filter.end = "2019".into();
    assert!(!filter.valid_years());
}

#[test]
fn matching_yaml_is_not_publication_metadata_outside_reports() {
    let mut note = report();
    let mut filter = Filter::from_query(&LibraryQuery {
        year: "2024".into(),
        status: Some(ReadState::Read),
        venue: "SIGIR".into(),
        tag: "ANN".into(),
        ..Default::default()
    });
    assert!(filter.note(&note));
    note.report = false;
    note.path = rd_library::new_note_path("研究想法", "图检索").unwrap();
    assert!(!filter.note(&note));
    filter.set_year("");
    filter.venue.clear();
    filter.status = None;
    filter.section = Some("研究概念");
    assert!(!filter.note(&note));
    filter.section = Some("研究想法");
    assert!(filter.note(&note));
    filter.tag = "AN".into();
    assert!(!filter.note(&note));
    filter.tag.clear();
    assert!(!filter.paper(&Paper::default()));
}

#[test]
fn evidence_budget_controls_retrieval_without_narrowing_the_catalog() {
    let mut filter = Filter::default();
    filter.set_limit(3);
    filter.set_limit(100);
    assert_eq!(filter.limit(), 3);
    assert!(filter.constrained());
    assert!(!filter.active());
    assert!(filter.paper(&Paper::default()));
    filter.set_limit(6);
    assert!(!filter.constrained());
    assert_eq!(filter, Filter::default());
}
