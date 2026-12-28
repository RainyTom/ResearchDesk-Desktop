use rd_library::{Candidate, Catalog, Field, ImportChoice, LibraryQuery, Paper, VenueKind};

fn imported(venue: &str) -> Paper {
    let mut catalog = Catalog::default();
    let item = Candidate {
        title: "A paper".into(),
        venue: venue.into(),
        ..Default::default()
    };
    let id = catalog
        .import(&item, ImportChoice::New, &[Field::Title, Field::Venue])
        .unwrap()
        .unwrap();
    catalog.paper(id).unwrap().clone()
}

#[test]
fn tpami_import_records_journal_and_ccf_a() {
    let paper = imported("IEEE Transactions on Pattern Analysis and Machine Intelligence");
    assert_eq!(paper.meta.venue_kind, VenueKind::Journal);
    assert_eq!(paper.meta.ccf_rank, "A");
}

#[test]
fn neurips_import_records_conference_and_ccf_a() {
    let paper = imported("Advances in Neural Information Processing Systems 35 (NeurIPS 2022)");
    assert_eq!(paper.meta.venue_kind, VenueKind::Conference);
    assert_eq!(paper.meta.ccf_rank, "A");
}

#[test]
fn arxiv_import_records_preprint_without_ccf() {
    let paper = imported("arXiv preprint arXiv:1603.09320");
    assert_eq!(paper.meta.venue_kind, VenueKind::Preprint);
    assert_eq!(paper.meta.ccf_rank, "");
}

#[test]
fn unknown_journal_keeps_kind_without_inventing_ccf() {
    let paper = imported("Journal of an Obscure Topic");
    assert_eq!(paper.meta.venue_kind, VenueKind::Journal);
    assert_eq!(paper.meta.ccf_rank, "");
}

#[test]
fn stored_ccf_and_kind_drive_query_facets() {
    let journal = imported("IEEE Transactions on Knowledge and Data Engineering");
    assert_eq!(journal.meta.ccf_rank, "A");
    let conf = imported("Proceedings of the VLDB Endowment");
    let query = LibraryQuery {
        ccf: "A".into(),
        ..Default::default()
    };
    assert!(query.includes(&journal));
    assert!(query.includes(&conf));
    let only_journals = LibraryQuery {
        venue_kind: Some(VenueKind::Journal),
        ..Default::default()
    };
    assert!(only_journals.includes(&journal));
    assert!(!only_journals.includes(&conf));
    let b_only = LibraryQuery {
        ccf: "B".into(),
        ..Default::default()
    };
    assert!(!b_only.includes(&journal));
}
