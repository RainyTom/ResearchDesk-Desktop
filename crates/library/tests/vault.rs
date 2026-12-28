use rd_core::{PaperId, Revision};
use rd_library::*;
use rd_store::Store;
use std::fs;
use tempfile::Builder;

#[test]
fn scan_only_notes_and_reconcile_unambiguous_renames() {
    let root = Builder::new().prefix("rd-vault-").tempdir().unwrap();
    let vault = root.path();
    for dir in [
        "论文精读/向量/图",
        "论文原文/向量/图",
        "研究想法",
        "论文写作",
        "实验与基准",
        "附件",
        "收件箱/.trash",
    ] {
        fs::create_dir_all(vault.join(dir)).unwrap();
    }
    let first = vault.join("论文精读/向量/图/2018-TPAMI-HNSW.md");
    fs::write(&first, "---\ntitle: Graph index\nscheme_name: HNSW\nstatus: 已精读\ndoi: 10.48550/arXiv.1603.09320\ndomain_tags: [向量, 图索引]\n---\n[[假设|问题]]").unwrap();
    fs::write(
        vault.join("论文原文/向量/图/2018-TPAMI-HNSW.pdf"),
        b"damaged",
    )
    .unwrap();
    fs::write(
        vault.join("论文精读/向量/图/DiskANN.md"),
        "---\ntitle: DiskANN\nalphaxiv_url: \"\"\nstatus: 已略读\n---\n",
    )
    .unwrap();
    fs::write(
        vault.join("研究想法/假设.md"),
        "---\nproject: \"\"\n---\n图索引",
    )
    .unwrap();
    fs::write(
        vault.join("实验与基准/假设.md"),
        "---\nstatus: proposed\nproject: forest\n---\n",
    )
    .unwrap();
    fs::write(vault.join("论文写作/稿.md"), "---\nproject:\n---\n").unwrap();
    fs::write(vault.join("附件/忽略.md"), "not a note").unwrap();
    fs::write(vault.join("收件箱/.trash/忽略.md"), "hidden").unwrap();
    let mut inv = scan(vault).unwrap();
    assert_eq!(inv.notes.len(), 5);
    assert_eq!(inv.notes.iter().filter(|n| n.report).count(), 2);
    assert_eq!(
        inv.notes
            .iter()
            .filter_map(|n| n.project.as_deref())
            .collect::<Vec<_>>(),
        ["forest"]
    );
    let hnsw = inv.notes.iter().find(|n| n.title == "Graph index").unwrap();
    assert_eq!(hnsw.metadata.status, Some(ReadState::Read));
    assert_eq!(hnsw.metadata.tags, ["向量", "图索引"]);
    assert_eq!(hnsw.links, ["假设"]);
    assert_eq!(inv.targets("假设").len(), 2);
    assert!(hnsw.paired.is_some());
    let old_id = hnsw.id;
    let mut catalog = Catalog::default();
    catalog.reconcile(&mut inv).unwrap();
    let paper = catalog
        .papers
        .iter()
        .find(|p| p.meta.scheme_name == "HNSW")
        .unwrap()
        .id;
    fs::rename(first, vault.join("论文精读/已改名.md")).unwrap();
    fs::remove_file(vault.join("论文精读/向量/图/DiskANN.md")).unwrap();
    let mut updated = scan(vault).unwrap();
    catalog.reconcile(&mut updated).unwrap();
    let renamed = catalog.note(old_id).unwrap();
    assert_eq!(
        renamed.path.as_path(),
        std::path::Path::new("论文精读/已改名.md")
    );
    assert!(catalog.paper(paper).unwrap().reports.contains(&old_id));
    assert!(catalog
        .notes
        .iter()
        .any(|n| n.title == "DiskANN" && !n.online));
    assert!(!vault.join("研究概念").exists());
}

#[test]
fn external_identifier_removal_stops_matching_but_keeps_the_stored_key() {
    let root = Builder::new().prefix("rd-revision-").tempdir().unwrap();
    fs::create_dir(root.path().join("论文精读")).unwrap();
    let file = root.path().join("论文精读/甲.md");
    fs::write(
        &file,
        "---\ntitle: Alpha\ndoi: 10.1234/old\nyear: 2018\n---\n",
    )
    .unwrap();
    let mut book = Catalog::default();
    book.reconcile(&mut scan(root.path()).unwrap()).unwrap();
    let key = book.papers[0].key.clone();
    fs::write(&file, "---\ntitle: Beta\ndoi: \"\"\nyear: 2025\n---\n").unwrap();
    book.reconcile(&mut scan(root.path()).unwrap()).unwrap();
    let old = Candidate {
        doi: "10.1234/old".into(),
        ..Default::default()
    };
    assert_eq!(identify(&old, &book.matches()), MatchDecision::New);
    assert_eq!(book.papers[0].key, key);
    assert_eq!(book.papers[0].meta.title, "Beta");
}

#[test]
fn rescanning_conflicting_legacy_pdf_keeps_the_digest_with_its_original_paper() {
    let root = Builder::new().prefix("rd-versions-").tempdir().unwrap();
    for folder in ["论文精读", "论文原文"] {
        fs::create_dir(root.path().join(folder)).unwrap();
    }
    for name in ["A", "B"] {
        fs::write(
            root.path().join(format!("论文精读/{name}.md")),
            format!("---\ntitle: {name}\ndoi: 10.1234/{name}\n---\n"),
        )
        .unwrap();
        fs::write(root.path().join(format!("论文原文/{name}.pdf")), name).unwrap();
    }
    let load = || {
        let mut inventory = scan(root.path()).unwrap();
        for n in &mut inventory.notes {
            let path = root.path().join(n.paired.as_ref().unwrap().as_path());
            n.metadata.candidate.sha = Some(Revision::file(&path).unwrap());
        }
        inventory
    };
    let mut book = Catalog::default();
    book.reconcile(&mut load()).unwrap();
    let a = book.papers.iter().find(|p| p.meta.title == "A").unwrap().id;
    let b = book.papers.iter().find(|p| p.meta.title == "B").unwrap().id;
    fs::copy(
        root.path().join("论文原文/B.pdf"),
        root.path().join("论文原文/A.pdf"),
    )
    .unwrap();
    let mut next = load();
    book.reconcile(&mut next).unwrap();
    let sha = Revision::of(b"B");
    assert_eq!(book.paper(a).unwrap().meta.sha, Some(Revision::of(b"A")));
    assert_eq!(
        book.papers
            .iter()
            .filter(|p| p.versions.iter().any(|v| v.sha == sha))
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        [b]
    );
    assert!(next.issues.iter().any(|s| s.contains("A.md")));
    let query = LibraryQuery {
        text: "match".into(),
        ..Default::default()
    };
    let hits = book
        .search(&query, &[(page_key(sha, 1, false), "match".into())])
        .unwrap();
    assert_eq!(hits.iter().map(|h| h.paper).collect::<Vec<_>>(), [b]);

    fs::write(
        root.path().join("论文精读/A.md"),
        "---\ntitle: A\ndoi: 10.1234/B\n---\n",
    )
    .unwrap();
    fs::write(root.path().join("论文原文/A.pdf"), "other").unwrap();
    let mut conflicting = load();
    book.reconcile(&mut conflicting).unwrap();
    assert_eq!(book.paper(a).unwrap().meta.doi, "10.1234/A");
    assert_eq!(book.paper(a).unwrap().meta.sha, Some(Revision::of(b"A")));
}

#[test]
fn edit_yaml_value_only_and_refuse_invalid_headers() {
    let raw = "\u{feff}---\r\n# 保留\r\nunknown: [A, B]\r\nstatus: 待精读  # old\r\n---\r\n[[待精读]] ![[图.png]]\r\n";
    let changed = set_field(raw, "status", "已精读").unwrap();
    assert_eq!(changed, raw.replacen("待精读", "已精读", 1));
    let updated = set_field(&changed, "title", "A: #论文").unwrap();
    assert_eq!(metadata(&updated).unwrap().candidate.title, "A: #论文");
    for raw in [
        "---\ntitle: [broken\n---\n正文",
        "---\nx: 1\n",
        "---\nx: 1\nx: 2\n---\n",
    ] {
        assert!(set_field(raw, "status", "已精读").is_err());
    }
}

#[test]
fn empty_doi_and_titles_never_auto_merge_and_versions_stay_separate() {
    let mut catalog = Catalog::default();
    let first = Candidate {
        title: "HNSW".into(),
        arxiv: "1603.09320v1".into(),
        sha: Some(Revision::of(b"first")),
        ..Default::default()
    };
    let id = catalog
        .import(&first, ImportChoice::New, &Field::ALL)
        .unwrap()
        .unwrap();
    let known = catalog.matches();
    assert_eq!(
        identify(
            &Candidate {
                title: "DiskANN".into(),
                ..Default::default()
            },
            &known
        ),
        MatchDecision::New
    );
    assert_eq!(
        identify(
            &Candidate {
                title: "hnsw".into(),
                ..Default::default()
            },
            &known
        ),
        MatchDecision::Suggest(vec![id])
    );
    let second = Candidate {
        title: "HNSW".into(),
        doi: "https://doi.org/10.48550/arXiv.1603.09320v2".into(),
        sha: Some(Revision::of(b"second")),
        ..Default::default()
    };
    assert_eq!(identify(&second, &known), MatchDecision::Reuse(id));
    catalog
        .import(&second, ImportChoice::Use(id), &Field::ALL)
        .unwrap();
    let versions = &catalog.paper(id).unwrap().versions;
    assert_eq!(
        versions
            .iter()
            .map(|v| (v.sha, v.arxiv.as_str()))
            .collect::<Vec<_>>(),
        [
            (Revision::of(b"first"), "1603.09320v1"),
            (Revision::of(b"second"), "1603.09320v2")
        ]
    );
    let conflict = Candidate {
        arxiv: "1701.11111".into(),
        ..second
    };
    assert!(matches!(
        identify(&conflict, &catalog.matches()),
        MatchDecision::Suggest(_)
    ));
}

#[test]
fn two_character_fts_matches_specific_pages_and_respects_filters() {
    let dir = Builder::new().prefix("rd-index-").tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let id = PaperId::new();
    let sha = Revision::of(b"original");
    let mut catalog = Catalog::default();
    let mut paper = Paper {
        id,
        status: ReadState::Paused,
        ..Default::default()
    };
    paper.attach(sha, "", None);
    catalog.papers.push(paper);
    let query = LibraryQuery {
        text: "图索".into(),
        status: Some(ReadState::Paused),
        ..Default::default()
    };
    store
        .index("library", &page_key(sha, 3, false), "双层图索引")
        .unwrap();
    store
        .index(
            "library",
            &page_key(Revision::of(b"other"), 1, false),
            "图索引",
        )
        .unwrap();
    let matches = store.search("library", &query.text, 100).unwrap();
    let hits = catalog.search(&query, &matches).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].paper, hits[0].page), (id, Some((sha, 3))));
    assert!(hits[0].snippet.contains("图索"));
    let other = LibraryQuery {
        year: "2024".into(),
        ..query
    };
    assert!(catalog.search(&other, &matches).unwrap().is_empty());
}

#[test]
fn legacy_library_preferences_keep_reading_filters_without_retired_restrictions() {
    let query: LibraryQuery = serde_json::from_str(
        r#"{
        "area":"All","text":"","project":null,"status":"Unread",
        "year":"","venue":"","tag":"","folder":"","order":"Rating",
        "flagged":true,"min_rating":5
    }"#,
    )
    .unwrap();
    let unread = Paper {
        id: PaperId::new(),
        ..Default::default()
    };
    let id = unread.id;
    let mut catalog = Catalog::default();
    catalog.papers.push(unread);
    catalog.papers.push(Paper {
        id: PaperId::new(),
        status: ReadState::Read,
        ..Default::default()
    });
    let hits = catalog.search(&query, &[]).unwrap();
    assert_eq!(hits.iter().map(|h| h.paper).collect::<Vec<_>>(), [id]);
    assert_eq!(query.order, Order::Title);
    let saved = serde_json::to_value(query).unwrap();
    assert!(saved.get("min_rating").is_none() && saved.get("flagged").is_none());
}

#[test]
fn projected_title_and_column_sort_preserve_project_scope_and_matching_pages() {
    let project = rd_core::ProjectId::new();
    let mut catalog = Catalog::default();
    let mut indexed = Vec::new();
    for (title, authors, year, status, tag) in [
        ("A", "Zhao", "2021", ReadState::Read, "a"),
        ("B", "Adams", "2025", ReadState::Unread, "b"),
        ("Other", "Other", "2020", ReadState::Paused, "c"),
    ] {
        let mut paper = Paper {
            id: PaperId::new(),
            status,
            ..Default::default()
        };
        paper.meta.title = title.into();
        paper.meta.authors = authors.into();
        paper.meta.year = year.into();
        paper.tags.push(tag.into());
        if title != "Other" {
            paper.projects.push(project);
        }
        let sha = Revision::of(title.as_bytes());
        paper.attach(sha, "", None);
        for page in [4, 2] {
            indexed.push((page_key(sha, page, false), "match".into()));
        }
        catalog.papers.push(paper);
    }
    let a = catalog.papers[0].id;
    let b = catalog.papers[1].id;
    let titles = std::collections::HashMap::from([(a, "Zooming in".to_owned())]);
    for (order, reverse, first, last) in [
        (Order::Title, false, b, a),
        (Order::Title, true, a, b),
        (Order::Authors, false, b, a),
        (Order::Year, false, b, a),
        (Order::Year, true, a, b),
        (Order::Status, false, b, a),
        (Order::Tags, false, a, b),
    ] {
        let query = LibraryQuery {
            project: Some(project),
            area: SearchArea::Original,
            text: "match".into(),
            order,
            reverse,
            ..Default::default()
        };
        let hits = catalog
            .search_with_titles(&query, &indexed, &titles)
            .unwrap();
        let pages: Vec<_> = hits.iter().map(|h| (h.paper, h.page.unwrap().1)).collect();
        assert_eq!(pages, [(first, 2), (first, 4), (last, 2), (last, 4)]);
    }
}
