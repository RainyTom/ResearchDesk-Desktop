use rd_core::Revision;
use rd_library::*;

#[test]
fn atom_and_crossref_only_export_identifiers_not_embedded_download_urls() {
    let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom"><entry><id>http://arxiv.org/abs/2204.12345v3</id><title>A &amp; B
 Search</title><published>2022-04-09T00:00:00Z</published><author><name>Han</name></author><author><name>Lee</name></author><arxiv:doi>10.1234/ABC</arxiv:doi><link rel="related" href="http://evil.example/pdf"/></entry></feed>"#;
    let rows = parse_atom(xml).unwrap();
    assert_eq!(rows[0].title, "A & B Search");
    assert_eq!(rows[0].authors, "Han and Lee");
    assert_eq!(rows[0].doi, "10.1234/ABC");
    assert_eq!(
        pdf_url(&rows[0].arxiv).unwrap(),
        "https://arxiv.org/pdf/2204.12345v3"
    );
    for bad in [
        "../../admin",
        "https://evil.example/abs/2204.12345v3",
        "2204.12345v3?query",
        "2204.12345v3/../bad",
        "",
    ] {
        assert!(pdf_url(bad).is_err());
    }
    let json = r#"{"message":{"title":["Indexing"],"DOI":"10.1234/Q","author":[{"given":"M.","family":"Li"}],"issued":{"date-parts":[[2021,1,1]]},"container-title":["SIGIR"]}}"#;
    let row = parse_crossref(json).unwrap();
    assert_eq!(
        (
            row.title.as_str(),
            row.authors.as_str(),
            row.year.as_str(),
            row.venue.as_str()
        ),
        ("Indexing", "M. Li", "2021", "SIGIR")
    );
    assert_eq!(
        normalize_doi(" DOI:10.1234/Q ").as_deref(),
        Some("10.1234/q")
    );
    assert!(parse_atom("<feed>").is_err());
    assert!(parse_crossref("{}").is_err());
}

#[test]
fn doi_import_accepts_only_a_single_normalized_identifier() {
    for (raw, expected) in [
        ("10.1234/ABC", "10.1234/abc"),
        (" DOI:10.1234/Q ", "10.1234/q"),
        ("doi: 10.1234/Q", "10.1234/q"),
        (
            "https://doi.org/10.1109/TPAMI.2018.2889473",
            "10.1109/tpami.2018.2889473",
        ),
        ("http://dx.doi.org/10.1234/Q", "10.1234/q"),
    ] {
        assert_eq!(checked_doi(raw).as_deref(), Some(expected), "{raw}");
    }
    for bad in [
        "",
        "not a doi",
        "10.1234/Q extra",
        "see https://doi.org/10.1234/Q",
        "https://doi.org/10.1234/Q?key=secret",
        "https://doi.org/10.1234/Q#page=3",
        "10.1234/Q?key=secret",
        "https://user:pass@doi.org/10.1234/Q",
        "https://doi.org@evil.example/10.1234/Q",
        "https://evil.example/10.1234/Q",
        "doi:10.1234/Q 10.5678/R",
        "10.1234/",
        "10.123/Q",
        "10.1234//Q",
        "10.1234/Q/",
        "10.1234/Q\u{7f}",
        "10.1234/Q\n10.5678/R",
    ] {
        assert_eq!(checked_doi(bad), None, "{bad}");
    }
}

#[test]
fn bibtex_round_trip_rejects_conflicting_keys_and_freezes_the_chosen_key() {
    let input = "@article{A2018, title={A}, author={Li, Ming}, year={2018}, doi={10.1234/one}}\n@inproceedings{B2019, title={B}, booktitle={Conf}, year={2019}}";
    let rows = parse_bibtex(input).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].venue, "Conf");
    let mut cat = Catalog::default();
    let id = cat
        .import(&rows[0], ImportChoice::New, &Field::ALL)
        .unwrap()
        .unwrap();
    cat.papers[0].meta.title = "改名 & 检索".into();
    let p = cat.paper(id).unwrap();
    assert_eq!(cite_key(p), "A2018");
    let bib = format_reference(p, CitationStyle::BibTex).unwrap();
    assert_eq!(parse_bibtex(&bib).unwrap()[0].key, "A2018");
    assert!(merge_bibtex(input, &bib).is_err());
    let other = Candidate {
        key: "A2018".into(),
        scheme_name: "图 B+".into(),
        ..rows[1].clone()
    };
    let second = cat
        .import(&other, ImportChoice::New, &Field::ALL)
        .unwrap()
        .unwrap();
    assert!(cite_key(cat.paper(second).unwrap()).starts_with("B2019_"));
}

#[test]
fn duplicate_pdf_or_doi_never_duplicates_papers_and_rejection_keeps_user_data() {
    let mut catalog = Catalog::default();
    let item = Candidate {
        title: "Local".into(),
        doi: "10.1234/ONE".into(),
        sha: Some(Revision::of(b"v1")),
        ..Default::default()
    };
    let id = catalog
        .import(&item, ImportChoice::New, &Field::ALL)
        .unwrap()
        .unwrap();
    catalog.papers[0].flagged = true;
    catalog.papers[0].note = "private".into();
    let patch = Candidate {
        title: "Remote".into(),
        venue: "SIGIR".into(),
        ..item
    };
    assert_eq!(
        identify(&patch, &catalog.matches()),
        MatchDecision::Reuse(id)
    );
    assert_eq!(
        catalog
            .import(&patch, ImportChoice::Reject, &Field::ALL)
            .unwrap(),
        None
    );
    assert_eq!(catalog.papers[0].meta.venue, "");
    assert!(catalog
        .import(&patch, ImportChoice::New, &Field::ALL)
        .is_err());
    catalog
        .import(&patch, ImportChoice::Use(id), &[Field::Venue])
        .unwrap();
    assert_eq!(catalog.papers.len(), 1);
    let paper = catalog.paper(id).unwrap();
    assert_eq!(paper.versions.len(), 1);
    assert_eq!(paper.meta.title, "Local");
    assert_eq!(paper.meta.venue, "SIGIR");
    assert_eq!(paper.note, "private");
    assert!(paper.flagged);
}

#[test]
fn invalid_pdf_header_or_body_never_becomes_a_candidate() {
    let dir = tempfile::Builder::new()
        .prefix("rd-import-")
        .tempdir()
        .unwrap();
    let file = dir.path().join("bad.pdf");
    for bytes in [
        b"<html>error</html>".as_slice(),
        b"%PDF-1.7\nnot a document\n%%EOF",
    ] {
        std::fs::write(&file, bytes).unwrap();
        assert!(inspect_pdf(&file).is_err());
    }
}
