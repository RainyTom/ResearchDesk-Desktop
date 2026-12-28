use super::*;
use Source::{Arxiv, Crossref, Dblp};

const TITLE: &str = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs";

#[test]
fn title_requests_keep_the_entire_query_in_one_search_field() {
    let title = "Graph search & indexing? #1";
    for (source, host, path, key, value) in [
        (
            Crossref,
            "api.crossref.org",
            "/works",
            "query.bibliographic",
            title,
        ),
        (Dblp, "dblp.org", "/search/publ/api", "q", title),
        (
            Arxiv,
            "export.arxiv.org",
            "/api/query",
            "search_query",
            "ti:\"Graph search & indexing? #1\"",
        ),
    ] {
        let url = source.title_url(title);
        assert_eq!(
            (url.scheme(), url.host_str(), url.path()),
            ("https", Some(host), path)
        );
        assert!(url.query_pairs().any(|(k, v)| k == key && v == value));
        assert!(url.fragment().is_none());
    }
}

#[test]
fn scrape_hnsw_ranks_publication_ahead_of_preprint_and_filters_noise() {
    let json = r#"{"message":{"items":[
        {"title":["Approximate nearest neighbor search with hashing"],"DOI":"10.1234/unrelated"},
        {"title":["Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs: an overview"],"DOI":"10.1234/overview","type":"journal-article"},
        {"title":["Efficient and robust approximate nearest neighbor search using hierarchical navigable small world graphs"],"DOI":"10.1234/preprint","type":"posted-content","author":[{"name":"Preprint Author"}]},
        {"title":["Efficient and Robust <i>Approximate</i> Nearest-Neighbor Search Using Hierarchical Navigable Small World Graphs."],"DOI":"10.1109/TPAMI.2018.2889473","type":"journal-article","author":[{"given":"Yu. A.","family":"Malkov"}],"container-title":["<jats:italic>TPAMI</jats:italic>"],"issued":{"date-parts":[[2020]]}},
        {"title":["Missing DOI"]}
    ]}}"#;
    let results = titles(TITLE, [(Crossref, Ok(json.into()))]).unwrap();
    let [paper, preprint, related] = results.hits.as_slice() else {
        panic!("{results:?}")
    };
    assert!(paper.exact && preprint.exact && !related.exact);
    assert_eq!(paper.source, "Crossref");
    assert!(paper
        .candidate
        .doi
        .eq_ignore_ascii_case("10.1109/TPAMI.2018.2889473"));
    assert!(!paper.candidate.title.contains('<'));
    assert_eq!(paper.candidate.authors, "Yu. A. Malkov");
    assert_eq!(paper.candidate.venue, "TPAMI");
    assert_eq!(preprint.candidate.authors, "Preprint Author");
    assert!(preprint.candidate.venue.is_empty());
    assert_eq!(related.candidate.doi, "10.1234/overview");
}

#[test]
fn a_dblp_challenge_cannot_hide_an_arxiv_hit_or_inject_a_url() {
    let atom = r#"<feed xmlns:arxiv="http://arxiv.org/schemas/atom"><entry>
        <id>https://arxiv.org/abs/1603.09320v2</id><title>Fast graph search</title>
        <arxiv:doi>https://untrusted.invalid/proxy</arxiv:doi>
        <link href="https://untrusted.invalid/file.pdf"/><published>2016-03-30</published>
    </entry></feed>"#;
    let results = titles(
        "Fast graph search",
        [
            (Crossref, Err(DeskError::Unavailable("timeout".into()))),
            (
                Dblp,
                Ok("<html>not a bot? https://untrusted.invalid/</html>".into()),
            ),
            (Arxiv, Ok(atom.into())),
        ],
    )
    .unwrap();
    assert_eq!(results.hits[0].source, "arXiv");
    assert_eq!(results.hits[0].candidate.arxiv, "1603.09320v2");
    assert!(results.hits[0].candidate.doi.is_empty());
    let warnings = results.warnings.join(" ");
    assert!(warnings.contains("Crossref") && warnings.contains("DBLP"));
    assert!(!warnings.contains("untrusted"));
}

#[test]
fn dblp_authors_and_preprint_metadata_stay_in_separate_records() {
    let dblp = r#"{"result":{"hits":{"hit":[
        {"info":{"title":"Fast <b>graph</b> search.","authors":{"author":[{"text":"A. Li"},"B. Wu"]},"year":"2024","venue":"VLDB","doi":"10.1234/GRAPH","type":"Conference and Workshop Papers","ee":"https://untrusted.invalid/file.pdf"}},
        {"info":{"title":"Fast graph search for sparse data","authors":{"author":{"text":"C. Hu"}},"year":"2025","venue":"SIGIR"}}
    ]}}}"#;
    let atom = r#"<feed xmlns:arxiv="http://arxiv.org/schemas/atom"><entry>
        <id>http://arxiv.org/abs/2301.12345v1</id><title>Fast graph search</title>
        <author><name>D. Kim</name></author><arxiv:doi>10.1234/graph</arxiv:doi>
    </entry></feed>"#;
    let results = titles(
        "Fast graph search",
        [(Dblp, Ok(dblp.into())), (Arxiv, Ok(atom.into()))],
    )
    .unwrap();
    let [paper, preprint, related] = results.hits.as_slice() else {
        panic!("{results:?}")
    };
    assert_eq!(paper.source, "DBLP");
    assert_eq!(paper.candidate.authors, "A. Li and B. Wu");
    assert_eq!(paper.candidate.year, "2024");
    assert_eq!(paper.candidate.venue, "VLDB");
    assert!(paper.candidate.arxiv.is_empty());
    assert_eq!(preprint.candidate.authors, "D. Kim");
    assert_eq!(preprint.candidate.arxiv, "2301.12345v1");
    assert!(!related.exact);
    assert_eq!(related.candidate.authors, "C. Hu");
}

#[test]
fn identifiers_never_accept_a_different_work_or_version() {
    let query = checked_query(Lookup::Arxiv, "https://arxiv.org/pdf/1603.09320v2.pdf").unwrap();
    let url = lookup_url(Lookup::Arxiv, &query);
    assert!(url
        .query_pairs()
        .any(|(key, id)| key == "id_list" && id == "1603.09320v2"));
    let atom = r#"<feed><entry><id>http://arxiv.org/abs/1603.09320v3</id><title>New</title></entry></feed>"#;
    assert!(parse_lookup(Lookup::Arxiv, &query, atom).is_err());
    assert!(parse_lookup(Lookup::Arxiv, "1603.09321", atom).is_err());
    assert_eq!(
        parse_lookup(Lookup::Arxiv, "1603.09320", atom).unwrap()[0].arxiv,
        "1603.09320v3"
    );
    let work = r#"{"message":{"title":["Other work"],"DOI":"10.1234/other"}}"#;
    assert!(parse_lookup(Lookup::Doi, "10.1234/requested", work).is_err());
    assert!(checked_query(Lookup::Arxiv, "1603.09320v2&extra=data").is_err());
}
