use super::*;
use rd_library::{Candidate, Paper, page_key};
use rd_store::Batch;

const SCOPE: &str = "sample/library/search-v2";

fn paper(title: &str, doi: &str, arxiv: &str) -> Paper {
    Paper {
        meta: Candidate {
            title: title.into(),
            doi: doi.into(),
            arxiv: arxiv.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn indexed(papers: Vec<Paper>, batch: Batch) -> Result<Vec<Reference>> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.put_batch(batch)?;
    let book = Catalog {
        papers,
        ..Default::default()
    };
    scan(&store, SCOPE, &book, &CancellationToken::new())
}

#[test]
fn directed_matches_keep_the_first_native_page_and_literal_evidence() -> Result<()> {
    let a = Revision::of(b"first PDF");
    let b = Revision::of(b"second PDF");
    let mut first = paper("First", "https://doi.org/10.1234/ABC", "");
    let mut second = paper("Second", "10.48550/arXiv.2403.01234", "");
    first.attach(a, "", None);
    second.attach(b, "2403.01234v2", None);
    let third = paper(
        "Efficient, Reliable Sampling for Sparse Graph Networks",
        "",
        "",
    );
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(a, 10, false),
        "References\n[8] arXiv:2403.01234.",
    );
    batch.index(
        SCOPE,
        page_key(a, 2, false),
        "Footer.\r\n7. REFERENCES\r\n[1] D. Reed. arXiv:2403.01234v1.\r\n\
         [2] M. Lee. Efficient reliable sampling for\r\nsparse graph networks. 2022.\r\n\
         [3] DOI:10.1234/abc.",
    );
    batch.index(
        SCOPE,
        page_key(b, 9, false),
        "[16] J. Doe. First. 2019. https://doi.org/10.1234/AbC.\n",
    );
    let matches = indexed(vec![third, first, second], batch)?;
    let evidence: Vec<_> = matches
        .iter()
        .map(|r| (r.citing, r.cited, r.page, r.matched.as_str()))
        .collect();
    assert_eq!(
        evidence,
        [
            (
                1,
                0,
                2,
                "Efficient reliable sampling for\r\nsparse graph networks"
            ),
            (1, 2, 2, "2403.01234v1"),
            (2, 1, 9, "10.1234/AbC"),
        ]
    );
    Ok(())
}

#[test]
fn only_unique_current_originals_in_the_exact_scope_can_supply_evidence() -> Result<()> {
    let current = Revision::of(b"current");
    let old = Revision::of(b"previous");
    let shared = Revision::of(b"two owners");
    let detached = Revision::of(b"missing version");
    let mut source = Paper::default();
    source.attach(old, "", None);
    source.attach(shared, "", None);
    source.attach(current, "", None);
    let mut alias = Paper::default();
    alias.attach(shared, "", None);
    let mut orphan = Paper::default();
    orphan.meta.sha = Some(detached);
    let target = paper("Target", "10.1234/target", "");
    let mut batch = Batch::default();
    let text = "Bibliography\n[1] DOI:10.1234/target";
    for sha in [old, shared, detached, Revision::of(b"removed")] {
        batch.index(SCOPE, page_key(sha, 3, false), text);
    }
    batch.index("other/library/search-v2", page_key(current, 1, false), text);
    batch.index(SCOPE, page_key(current, 2, true), text);
    batch.index(SCOPE, format!("paper:{}:note", source.id), text);
    for suffix in [
        "0:original",
        "03:original",
        "4:original:extra",
        "4294967296:original",
    ] {
        batch.index(SCOPE, format!("page:{current}:{suffix}"), text);
    }
    batch.index(SCOPE, page_key(current, 7, false), text);
    let found = indexed(vec![source, alias, orphan, target], batch)?;
    assert_eq!(
        found
            .iter()
            .map(|r| (r.citing, r.cited, r.page))
            .collect::<Vec<_>>(),
        [(0, 3, 7)]
    );
    Ok(())
}

#[test]
fn body_mentions_appendices_and_inexact_tokens_never_become_references() -> Result<()> {
    let sha = Revision::of(b"body");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 1, false),
        "References to earlier work include doi:10.1234/paper.\n\
         [2] shows the opposite in arXiv:2307.01234.\n\
         A Long Analysis of Embedded Data Retrieval.\n\
         References\n[1] doi:10.1234/paper-extra\n[2] arXiv:2307.01234v0\n\
         [3] https://example.org/10.1234/paper\n[4] 2307.01234\n[5] doi:10.1234/paper?key=ignored\n\
         [6] Fast Search.\n[7] A Long Analysis of Embedded Data Retrieval in Practice.\n\
         [8] arXiv:2307.012345\n[9] DOI:10.12/bad.\n\
         Appendix A: More results\nSee also doi:10.1234/paper.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 2, false),
        "We compare with [1] arXiv:2307.01234 here.",
    );
    let found = indexed(
        vec![
            source,
            paper("Fast Search", "10.1234/paper", "2307.01234"),
            paper(
                "A Long Analysis of Embedded Data Retrieval",
                "10.12/bad",
                "",
            ),
        ],
        batch,
    )?;
    assert!(found.is_empty(), "{found:?}");
    Ok(())
}

#[test]
fn ambiguous_or_conflicting_entries_cannot_select_a_catalog_neighbor() -> Result<()> {
    let sha = Revision::of(b"bibliography");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 7, false),
        "参考文献\n[1] DOI:10.1234/duplicate.\n[2] arXiv:2102.01234v3.\n\
         [3] Duplicate Titles for Large Scale Graphs.\n\
         [4] A Unique Title About Efficient Systems. DOI:10.1234/other.\n\
         [5] DOI:10.48550/arXiv.2102.01234.",
    );
    let found = indexed(
        vec![
            source,
            paper(
                "Duplicate Titles for Large-Scale Graphs",
                "10.1234/DUPLICATE",
                "",
            ),
            paper(
                "Duplicate titles for large scale graphs",
                "doi:10.1234/duplicate",
                "",
            ),
            paper("Preprint", "10.48550/arXiv.2102.01234", ""),
            paper("Another", "", "2102.01234v1"),
            paper("A Unique Title About Efficient Systems", "", ""),
            paper("Other", "10.1234/other", ""),
        ],
        batch,
    )?;
    assert!(found.is_empty(), "{found:?}");
    Ok(())
}

#[test]
fn multilingual_entries_do_not_match_a_body_author_or_nested_resolver() -> Result<()> {
    let sha = Revision::of(b"multilingual PDF");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 4, false),
        "[3] A. Smith compares the results with arXiv:hep-th/9901123.\n\
         References\n[1] arXiv:arXiv:hep-th/9901123.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 6, false),
        "参考文献：\n[2] 《面向多语言检索的分层图索引方法研究》。\n\
         [3] https://arxiv.org/abs/hep-th/9901123v3.",
    );
    let found = indexed(
        vec![
            source,
            paper("面向多语言检索的分层图索引方法研究", "", ""),
            paper("Study", "", "hep-th/9901123"),
        ],
        batch,
    )?;
    let evidence: Vec<_> = found
        .iter()
        .map(|r| (r.cited, r.page, r.matched.as_str()))
        .collect();
    assert_eq!(
        evidence,
        [
            (1, 6, "面向多语言检索的分层图索引方法研究"),
            (2, 6, "hep-th/9901123v3"),
        ]
    );
    Ok(())
}

#[test]
fn continuation_lists_recover_wrapped_titles_and_preserve_the_printed_span() -> Result<()> {
    let sha = Revision::of(b"continuation");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    let first = "Approximate nearest neighbor algorithm based on navigable small world\r\ngraphs";
    let second = "Efﬁcient and robust approximate nearest neigh-\r\nbor search using Hierarchical Navigable Small World graphs";
    batch.index(
        SCOPE,
        page_key(sha, 15, false),
        format!(
            "Proceedings, 2024\r\n[47] Yury Malkov, Alexander Ponomarenko, and Vladimir Krylov.\r\n\
             2014. {first}. Information Systems.\r\n\
             [48] Yu A. Malkov and D. A. Yashunin. 2018. {second}. IEEE Transactions."
        ),
    );
    let found = indexed(
        vec![
            source,
            paper(
                "Approximate nearest neighbor algorithm based on navigable small world graphs",
                "",
                "",
            ),
            paper(
                "Efficient and robust approximate nearest neighbor search using hierarchical navigable small world graphs",
                "",
                "",
            ),
        ],
        batch,
    )?;
    let evidence: Vec<_> = found
        .iter()
        .map(|r| (r.citing, r.cited, r.page, r.matched.as_str()))
        .collect();
    assert_eq!(evidence, [(0, 1, 15, first), (0, 2, 15, second)]);
    Ok(())
}

#[test]
fn continuation_entries_accept_full_names_and_dotted_initials_with_late_years() -> Result<()> {
    let sha = Revision::of(b"full names");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    let title = "Efficient\nand robust approximate nearest neighbor search\nusing hierarchical navigable small world graphs";
    batch.index(
        SCOPE,
        page_key(sha, 13, false),
        format!(
            "[55] Yu A Malkov and Dmitry A Yashunin. {title}.\n\
                 IEEE transactions, 2018.\n[56] Julieta Martinez, et al. Compression. 2019."
        ),
    );
    batch.index(
        SCOPE,
        page_key(sha, 18, false),
        "[33] R. Smith. A survey. 2015.\r\n\
         [34] Y. A. Malkov and D. A. Yashunin. An earlier study.\r\n\
         arXiv:1603.09320, 2016.",
    );
    let found = indexed(
        vec![
            source,
            paper(
                "Efficient and robust approximate nearest neighbor search using hierarchical navigable small world graphs",
                "",
                "",
            ),
            paper("Another version", "", "1603.09320"),
        ],
        batch,
    )?;
    let evidence: Vec<_> = found
        .iter()
        .map(|r| (r.cited, r.page, r.matched.as_str()))
        .collect();
    assert_eq!(evidence, [(1, 13, title), (2, 18, "1603.09320")]);
    Ok(())
}

#[test]
fn numbered_prose_and_disconnected_markers_are_not_continuation_lists() -> Result<()> {
    let sha = Revision::of(b"numbered prose");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 6, false),
        "[41] In 2018, we compared two methods.\r\n\
         Efficient and robust approximate nearest neighbor search.\r\n\
         [42] Yury Malkov describes the method in 2016.\r\narXiv:1603.09320.\r\n\
         [43] We also compare with doi:10.1234/paper.\r\n\
         [44] Related Work. We compare to doi:10.1234/paper from 2018.\r\n\
         [52] Yu A Malkov and Dmitry A Yashunin. 2018.\r\n\
         Efficient and robust approximate nearest neighbor search.\r\n\
         [50] Refer to arXiv:1603.09320 for details.",
    );
    let found = indexed(
        vec![
            source,
            paper(
                "Efficient and robust approximate nearest neighbor search",
                "10.1234/paper",
                "1603.09320",
            ),
        ],
        batch,
    )?;
    assert!(found.is_empty(), "{found:?}");
    Ok(())
}

#[test]
fn a_numbered_author_prefix_and_a_doi_do_not_make_prose_a_reference() -> Result<()> {
    let sha = Revision::of(b"author prefix");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 2, false),
        "[7] Alice Brown and Bob Smith disagree with doi:10.1234/paper.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 3, false),
        "[8] Alice Brown and Bob Smith disagree with doi:10.1234/paper in 2018.\r\n\
         [9] J. Doe. We disagree with doi:10.1234/paper.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 7, false),
        "[16] J. Doe. First. 2019. https://doi.org/10.1234/paper.",
    );
    let found = indexed(vec![source, paper("First", "10.1234/paper", "")], batch)?;
    assert_eq!(
        found.iter().map(|r| (r.cited, r.page)).collect::<Vec<_>>(),
        [(1, 7)]
    );
    Ok(())
}

#[test]
fn unnumbered_title_and_doi_must_agree_across_native_lines() -> Result<()> {
    let sha = Revision::of(b"unnumbered references");
    let mut source = Paper::default();
    source.attach(sha, "", None);
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 3, false),
        "References\nJ. Doe. A Unique Title About Efficient Systems.\nDOI:10.1234/other.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 6, false),
        "References\r\nJ. Doe. A Unique Title About Efficient Systems.\r\n\
         DOI:10.1234/unique.\r\nR. Roe. A Different Approach to Reliable Computing.\r\n\
         DOI:10.1234/other.",
    );
    let found = indexed(
        vec![
            source,
            paper(
                "A Unique Title About Efficient Systems",
                "10.1234/unique",
                "",
            ),
            paper(
                "A Different Approach to Reliable Computing",
                "10.1234/other",
                "",
            ),
        ],
        batch,
    )?;
    let evidence: Vec<_> = found
        .iter()
        .map(|r| (r.cited, r.page, r.matched.as_str()))
        .collect();
    assert_eq!(
        evidence,
        [(1, 6, "10.1234/unique"), (2, 6, "10.1234/other")]
    );
    Ok(())
}

#[test]
fn cancellation_does_not_publish_an_empty_scan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        scan(&store, SCOPE, &Catalog::default(), &token),
        Err(DeskError::Cancelled)
    ));
    Ok(())
}

fn passage_scan(body: &str) -> Result<Vec<Reference>> {
    let sha = Revision::of(b"ACORN pdf");
    let mut citing = paper(
        "ACORN: Performant and Predicate-Agnostic Search Over Vector Embeddings and Structured Data",
        "10.1234/acorn",
        "2403.04871",
    );
    citing.meta.scheme_name = "ACORN".into();
    citing.attach(sha, "", None);
    let mut cited = paper(
        "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs",
        "10.1234/hnsw",
        "",
    );
    cited.meta.scheme_name = "HNSW".into();
    let mut batch = Batch::default();
    batch.index(SCOPE, page_key(sha, 2, false), body);
    batch.index(
        SCOPE,
        page_key(sha, 15, false),
        "References\n[15] DOI:10.1234/hnsw.",
    );
    indexed(vec![citing, cited], batch)
}

#[test]
fn passage_gathered_for_explicit_alteration_in_the_citing_work() -> Result<()> {
    let found = passage_scan(
        "ACORN also serves wide-ranging predicate sets by employing a predicate-agnostic construction that\nalters HNSW’s algorithm to create a denser graph.",
    )?;
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].citing, found[0].cited, found[0].page), (0, 1, 15));
    let passage = found[0]
        .passage
        .as_ref()
        .expect("explicit statement on page 2");
    assert_eq!(passage.page, 2);
    assert_eq!(
        passage.quote,
        "ACORN also serves wide-ranging predicate sets by employing a predicate-agnostic construction that\nalters HNSW’s algorithm to create a denser graph.",
        "the quote is the unmodified native passage"
    );
    Ok(())
}

#[test]
fn passage_gathered_for_first_person_adaptation_in_the_citing_work() -> Result<()> {
    let found = passage_scan(
        "In this work, we build on HNSW, a graph-based index for approximate search, and we adapt it to support hybrid search.",
    )?;
    assert_eq!(found.len(), 1);
    let passage = found[0]
        .passage
        .as_ref()
        .expect("explicit statement on page 2");
    assert_eq!(passage.page, 2);
    assert!(
        passage
            .quote
            .contains("we adapt it to support hybrid search"),
        "{}",
        passage.quote
    );
    Ok(())
}

#[test]
fn passage_rejects_mention_only_third_party_negated_conditional_and_hedged_claims() -> Result<()> {
    for body in [
        "ACORN is faster than HNSW on these workloads.",
        "A recent survey describes how Meridian adapts HNSW to support hybrid search.",
        "ACORN does not adapt HNSW to support hybrid search.",
        "If ACORN were to adapt HNSW to support hybrid search, it would need a new graph layout.",
        "ACORN may adapt HNSW to support hybrid search.",
        "It adapts HNSW to support hybrid search.",
        "ACORN's current edition adapts HNSW to support hybrid search.",
    ] {
        let found = passage_scan(body)?;
        assert_eq!(found.len(), 1, "bibliography match remains for: {body}");
        assert!(found[0].passage.is_none(), "no passage clue for: {body}");
    }
    Ok(())
}

#[test]
fn passage_ignores_statements_inside_the_reference_list() -> Result<()> {
    let sha = Revision::of(b"ACORN pdf");
    let mut citing = paper("ACORN systems quarters", "10.1234/acorn", "");
    citing.meta.scheme_name = "ACORN".into();
    citing.attach(sha, "", None);
    let mut cited = paper(
        "Hierarchical Navigable Small World graphs",
        "10.1234/hnsw",
        "",
    );
    cited.meta.scheme_name = "HNSW".into();
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 2, false),
        "ACORN is evaluated on several search workloads.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 15, false),
        "References\n[15] ACORN adapts HNSW to support hybrid search. DOI:10.1234/hnsw.",
    );
    let found = indexed(vec![citing, cited], batch)?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].page, 15);
    assert!(
        found[0].passage.is_none(),
        "bibliography text is not method evidence"
    );
    Ok(())
}

#[test]
fn passage_requires_a_unique_scheme_alias() -> Result<()> {
    let sha = Revision::of(b"ACORN pdf");
    let mut citing = paper("ACORN systems quarters", "10.1234/acorn", "");
    citing.meta.scheme_name = "ACORN".into();
    citing.attach(sha, "", None);
    let make_cited = |doi: &str| {
        let mut cited = paper("Hierarchical Navigable Small World graphs", doi, "");
        cited.meta.scheme_name = "HNSW".into();
        cited
    };
    let mut batch = Batch::default();
    batch.index(
        SCOPE,
        page_key(sha, 2, false),
        "ACORN also serves wide-ranging predicate sets by employing a predicate-agnostic construction that alters HNSW’s algorithm to create a denser graph.",
    );
    batch.index(
        SCOPE,
        page_key(sha, 15, false),
        "References\n[15] DOI:10.1234/hnsw-a.",
    );
    let found = indexed(
        vec![
            citing,
            make_cited("10.1234/hnsw-a"),
            make_cited("10.1234/hnsw-b"),
        ],
        batch,
    )?;
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].cited, 1,
        "the DOI still selects one bibliography match"
    );
    assert!(
        found[0].passage.is_none(),
        "an ambiguous HNSW alias proves nothing"
    );
    Ok(())
}
