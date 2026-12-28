use super::*;
use rd_core::DeskError;
use PublicationStatus::{Ambiguous, Published, Unverified};
use Source::{Arxiv, Crossref, Dblp};

fn preprint() -> Candidate {
    Candidate {
        title: "Indexing large-scale graphs".into(),
        authors: "Li, Alice and B. Wu".into(),
        venue: "CoRR".into(),
        scheme_name: "private label".into(),
        ..Default::default()
    }
}

const ARTICLE: &str = r#"{"type":"journal-article","title":["Indexing Large Scale Graphs."],
    "DOI":"10.1234/GRAPH","container-title":["Graph Journal"],"issued":{"date-parts":[[2024]]},
    "author":[{"given":"Alice","family":"Li"},{"given":"Bing","family":"Wu"}],
    "URL":"https://untrusted.invalid/paper.pdf"}"#;

#[test]
fn detects_preprint_identifiers_and_venues_without_guessing_from_missing_fields() {
    for doi in [
        "https://doi.org/10.48550/arXiv.1603.09320v4",
        "10.1101/2022.04.01",
        "10.1590/SciELOPreprints.123",
        "10.21203/rs.3.rs-123/v1",
    ] {
        assert!(is_preprint(&Candidate {
            doi: doi.into(),
            ..Default::default()
        }));
    }
    for venue in [
        "CoRR",
        "arXiv preprint arXiv:1603.09320",
        "bioRxiv",
        "预印本",
    ] {
        assert!(is_preprint(&Candidate {
            venue: venue.into(),
            ..Default::default()
        }));
    }
    assert!(!is_preprint(&Candidate::default()));
    assert!(!is_preprint(&Candidate {
        venue: "Corrosion Science".into(),
        doi: "10.1234/article".into(),
        ..Default::default()
    }));
}

#[test]
fn exact_arxiv_version_and_linked_doi_need_an_independent_typed_record() {
    let item = Candidate {
        arxiv: "1603.09320v2".into(),
        ..Default::default()
    };
    let atom = r#"<feed xmlns:arxiv="http://arxiv.org/schemas/atom"><entry>
        <id>http://arxiv.org/abs/1603.09320v2</id><title>Indexing large-scale graphs</title>
        <arxiv:doi>10.1234/graph</arxiv:doi><arxiv:journal_ref>Unverified venue</arxiv:journal_ref>
        <link href="https://untrusted.invalid/file.pdf"/></entry></feed>"#;
    let result = verify_with(&item, |source, url| match source {
        Arxiv => {
            assert!(url
                .query_pairs()
                .any(|(k, v)| k == "id_list" && v == "1603.09320v2"));
            Ok(atom.into())
        }
        Crossref => {
            assert!(url.query().is_none());
            assert!(url.path().to_lowercase().ends_with("10.1234%2fgraph"));
            Ok(format!(r#"{{"message":{ARTICLE}}}"#))
        }
        Dblp => panic!("unnecessary third-party request"),
    })
    .unwrap();
    assert_eq!(result.status, Published);
    assert_eq!(result.url, "https://doi.org/10.1234/graph");
    assert!(result.source.contains("Crossref"));
    let published = result.candidate.unwrap();
    assert_eq!(published.venue, "Graph Journal");
    assert_eq!(published.year, "2024");
    assert!(published.arxiv.is_empty());
}

fn title_lookup(item: &Candidate, items: &str) -> Publication {
    verify_with(item, |source, url| {
        let key = match source {
            Crossref => "query.bibliographic",
            Dblp => "q",
            Arxiv => panic!("arXiv title search cannot confirm publication"),
        };
        assert!(url.query_pairs().any(|(k, v)| k == key && v == item.title));
        assert!(!url.as_str().contains("private") && !url.as_str().contains("Alice"));
        match source {
            Crossref => Ok(format!(r#"{{"message":{{"items":[{items}]}}}}"#)),
            Dblp => Ok(r#"{"result":{"hits":{}}}"#.into()),
            Arxiv => unreachable!(),
        }
    })
    .unwrap()
}

#[test]
fn byline_conflicts_and_missing_authors_cannot_confirm_a_title_match() {
    let mut item = preprint();
    assert_eq!(title_lookup(&item, ARTICLE).status, Published);
    for authors in [
        "",
        "Albert Li and Bing Wu",
        "Alice Li and Charles Wu",
        "A. Xu",
    ] {
        item.authors = authors.into();
        let result = title_lookup(&item, ARTICLE);
        assert_eq!(result.status, Ambiguous, "{authors}");
        assert!(result.candidate.is_none());
    }
}

#[test]
fn distinct_matching_editions_remain_ambiguous_but_duplicate_dois_do_not() {
    let item = preprint();
    let second = ARTICLE.replace("10.1234/GRAPH", "10.5678/other");
    let result = title_lookup(&item, &format!("{ARTICLE},{second}"));
    assert_eq!(result.status, Ambiguous);
    assert!(result.candidate.is_none() && result.url.is_empty());
    assert_eq!(
        title_lookup(&item, &format!("{ARTICLE},{ARTICLE}")).status,
        Published
    );
}

#[test]
fn preprint_or_unknown_type_and_unsafe_dois_are_not_publications() {
    let item = preprint();
    for invalid in [
        ARTICLE.replace("journal-article", "posted-content"),
        ARTICLE.replace("journal-article", "book-chapter"),
        ARTICLE.replace("Graph Journal", "CoRR"),
        ARTICLE.replace("10.1234/GRAPH", "10.48550/arXiv.1603.09320"),
        ARTICLE.replace("10.1234/GRAPH", "10.1590/SciELOPreprints.456"),
        ARTICLE.replace("10.1234/GRAPH", "10.1234/a?token=secret"),
        ARTICLE.replace(
            "Indexing Large Scale Graphs",
            "Indexing Large Scale Graphs: A Survey",
        ),
    ] {
        let result = title_lookup(&item, &invalid);
        assert_eq!(result.status, Unverified);
        assert!(result.url.is_empty() && result.candidate.is_none());
    }
}

#[test]
fn dblp_proceedings_require_a_canonical_key_or_doi_not_a_supplied_link() {
    let dblp = r#"{"result":{"hits":{"hit":{"info":{"title":"Indexing Large-Scale Graphs.",
        "authors":{"author":["A. Li 0001", "B. Wu"]},"venue":"GraphConf","year":"2025",
        "type":"Conference and Workshop Papers","key":"conf/graphs/LiW25",
        "url":"https://untrusted.invalid/file.pdf"}}}}}"#;
    for (response, status, url) in [
        (
            dblp.to_string(),
            Published,
            "https://dblp.org/rec/conf/graphs/LiW25",
        ),
        (dblp.replace("GraphConf", "CoRR"), Unverified, ""),
        (dblp.replace("graphs/LiW25", "../unsafe"), Unverified, ""),
    ] {
        let result = verify_with(&preprint(), |source, _| match source {
            Crossref => Err(DeskError::Unavailable("offline".into())),
            Dblp => Ok(response.clone()),
            Arxiv => unreachable!(),
        })
        .unwrap();
        assert_eq!(result.status, status);
        assert_eq!(result.url, url);
    }
}

#[test]
fn an_arxiv_journal_reference_and_outages_leave_publication_unknown() {
    let item = Candidate {
        doi: "10.48550/arXiv.1603.09320".into(),
        ..Default::default()
    };
    let result = verify_with(&item, |source, _| match source {
        Arxiv => Ok(r#"<feed xmlns:arxiv="http://arxiv.org/schemas/atom"><entry>
            <id>http://arxiv.org/abs/1603.09320v4</id><title>Indexing large-scale graphs</title>
            <arxiv:journal_ref>Graph Journal 2024</arxiv:journal_ref></entry></feed>"#
            .into()),
        _ => Err(DeskError::Unavailable("private diagnostic".into())),
    })
    .unwrap();
    assert_eq!(result.status, Unverified);
    assert!(result.candidate.is_none() && !result.reason.contains("private"));
}

#[test]
fn conflicting_arxiv_versions_never_send_a_guess() {
    let item = Candidate {
        arxiv: "1603.09320v2".into(),
        doi: "10.48550/arXiv.1603.09320v4".into(),
        ..preprint()
    };
    let result = verify_with(&item, |_, _| panic!("conflicting versions")).unwrap();
    assert_eq!(result.status, Ambiguous);
    assert!(result.candidate.is_none());
}

#[test]
fn a_posted_doi_cannot_be_promoted_by_a_second_index() {
    let item = Candidate {
        doi: "10.1234/graph".into(),
        ..preprint()
    };
    let posted = ARTICLE.replace("journal-article", "posted-content");
    let result = verify_with(&item, |source, url| match source {
        Crossref if url.query().is_none() => Ok(format!(r#"{{"message":{posted}}}"#)),
        Crossref => Ok(r#"{"message":{"items":[]}}"#.into()),
        Dblp => Ok(
            r#"{"result":{"hits":{"hit":{"info":{"title":"Indexing Large Scale Graphs",
            "authors":{"author":["Alice Li","Bing Wu"]},"venue":"GraphConf","year":"2025",
            "type":"Conference and Workshop Papers","doi":"10.1234/GRAPH"}}}}}"#
                .into(),
        ),
        Arxiv => unreachable!(),
    })
    .unwrap();
    assert_eq!(result.status, Unverified);
    assert!(result.candidate.is_none() && result.url.is_empty());
}

#[test]
fn a_linked_doi_does_not_override_a_conflicting_coauthor() {
    let item = Candidate {
        doi: "10.1234/graph".into(),
        authors: "Li and C. Wu".into(),
        ..preprint()
    };
    let result = verify_with(&item, |_, _| Ok(format!(r#"{{"message":{ARTICLE}}}"#))).unwrap();
    assert_eq!(result.status, Ambiguous);
    assert!(result.candidate.is_none());
}

#[test]
#[ignore = "Sends only public HNSW identifiers or the title to bibliographic services"]
fn verify_real_hnsw_publication() {
    let item = Candidate {
        arxiv: "1603.09320".into(),
        title: "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs".into(),
        authors: "Yu. A. Malkov and D. A. Yashunin".into(),
        ..Default::default()
    };
    let result = verify_publication(&item).unwrap();
    println!("{} · {} · {}", result.source, result.url, result.reason);
    assert_eq!(result.status, Published);
    assert_eq!(result.candidate.unwrap().doi, "10.1109/tpami.2018.2889473");
}
