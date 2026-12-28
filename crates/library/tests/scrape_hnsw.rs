use rd_library::{scrape, Lookup};

#[test]
#[ignore = "contacts public metadata services with a known title and DOI"]
fn scrape_hnsw() {
    const TITLE: &str = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs";
    const DOI: &str = "10.1109/TPAMI.2018.2889473";
    for (kind, query) in [(Lookup::Title, TITLE), (Lookup::Doi, DOI)] {
        let result = scrape(kind, query).unwrap();
        let best = result
            .hits
            .first()
            .unwrap_or_else(|| panic!("{kind:?}: {:?}", result.warnings));
        assert!(
            best.exact && best.candidate.doi.eq_ignore_ascii_case(DOI),
            "{result:?}"
        );
        assert!(best.candidate.authors.contains("Malkov"), "{best:?}");
        assert!(!best.candidate.venue.is_empty(), "{best:?}");
        if kind == Lookup::Doi {
            assert_eq!(result.hits.len(), 1);
            assert_eq!(best.source, "Crossref");
        }
    }
}
