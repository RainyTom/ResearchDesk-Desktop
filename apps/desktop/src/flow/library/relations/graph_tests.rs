use super::{Index, Signal};
use rd_core::{DocumentId, PaperId, ProjectId, RelPath, Revision};
use rd_library::{Catalog, Note, Paper};
use std::collections::BTreeSet;

fn catalog(count: usize) -> Catalog {
    Catalog {
        papers: (1..=count)
            .map(|n| Paper {
                id: PaperId(uuid::Uuid::from_u128(n as u128)),
                ..Paper::default()
            })
            .collect(),
        ..Catalog::default()
    }
}

fn report(book: &mut Catalog, owner: usize, name: &str, links: &[&str]) -> DocumentId {
    let id = DocumentId(uuid::Uuid::from_u128(book.notes.len() as u128 + 1));
    book.papers[owner].reports.push(id);
    book.notes.push(Note {
        id,
        path: RelPath::new(format!("论文精读/{name}.md")).unwrap(),
        revision: Revision::of(name.as_bytes()),
        report: true,
        online: true,
        title: name.into(),
        project: None,
        metadata: Default::default(),
        paired: None,
        links: links.iter().map(|s| (*s).to_owned()).collect(),
        preview: String::new(),
        diagnostic: None,
    });
    id
}

#[test]
fn wiki_links_require_a_unique_target_and_preserve_each_source() {
    let mut book = catalog(4);
    let source = report(
        &mut book,
        2,
        "Origin",
        &["origin", "Base", "right\\base.md", "Right/Base"],
    );
    let other = report(&mut book, 2, "More", &["论文精读/Right/Base.md"]);
    let back = report(&mut book, 0, "Right/Base", &["Origin"]);
    report(&mut book, 1, "Left/Base", &[]);
    report(&mut book, 3, "Elsewhere/论文精读/Right/Base", &[]);
    // The full path wins over a suffix, but short ambiguous names must not guess.
    book.notes[0].links.push("论文精读/Right/Base".into());
    let index = Index::build(&book);
    let [edge] = index.connections() else {
        panic!("expected just the resolved pair")
    };
    assert_eq!((edge.a, edge.b), (0, 2));
    let mut links = edge
        .signals
        .iter()
        .map(|signal| match signal {
            Signal::Report { from, note } => (*from, *note),
            _ => panic!("unexpected inferred relationship"),
        })
        .collect::<Vec<_>>();
    links.sort_unstable();
    assert_eq!(links, [(0, back), (2, source), (2, other)]);
    book.notes.pop();
    book.notes[0].links.truncate(3);
    let fresh = Index::build(&book);
    assert_eq!(fresh.connections()[0].signals.len(), 3);
}

#[test]
fn inaccessible_or_multiply_owned_reports_cannot_explain_a_connection() {
    let mut book = catalog(7);
    report(
        &mut book,
        0,
        "Root",
        &["Private", "Gone", "Invalid", "Wrong", "Orphan", "Conflict"],
    );
    for (slot, name) in ["Private", "Gone", "Invalid", "Wrong", "Orphan", "Conflict"]
        .into_iter()
        .enumerate()
    {
        report(&mut book, slot + 1, name, &["Root"]);
    }
    book.notes[1].project = Some("restricted".into());
    book.notes[2].online = false;
    book.notes[3].diagnostic = Some("broken header".into());
    book.notes[4].report = false;
    book.papers[5].reports.clear();
    book.papers[4].reports.push(book.notes[6].id);
    // A private report's cached fields can remain on its paper after scoping.
    for paper in &mut book.papers[..2] {
        paper.tags.push("private-tag".into());
        paper.meta.authors = "Jane Smith".into();
        paper.meta.title = "Lattice Quantization".into();
    }
    assert!(Index::build(&book).connections().is_empty());
    book.notes.remove(1);
    assert!(Index::build(&book).connections().is_empty());
}

#[test]
fn independent_signals_coalesce_without_fabricating_lineage() {
    let mut book = catalog(3);
    let note = report(&mut book, 0, "New", &["Old"]);
    report(&mut book, 1, "Old", &[]);
    book.papers[0].meta.authors = "Jane Smith; et al.".into();
    book.papers[1].meta.authors = "Smith, Jane".into();
    book.papers[0].tags = vec!["HNSW".into(), "hnsw".into()];
    book.papers[1].tags.push("hnsw".into());
    for paper in &mut book.papers[..2] {
        paper.folders.push("向量索引".into());
    }
    let index = Index::build(&book);
    let [edge] = index.connections() else {
        panic!("one edge per pair")
    };
    assert_eq!((edge.a, edge.b), (0, 1));
    assert_eq!(edge.signals.len(), 4);
    assert!(edge.signals.contains(&Signal::Report { from: 0, note }));
    assert!(edge.signals.contains(&Signal::Tag("HNSW".into())));
    assert!(edge.signals.contains(&Signal::Author("Jane Smith".into())));
    assert!(edge.signals.contains(&Signal::Category("向量索引".into())));
}

#[test]
fn title_only_imports_need_specific_overlap_in_either_language() {
    let mut book = catalog(6);
    for (paper, title) in book.papers.iter_mut().zip([
        "Efficient Lattice Quantization for Images",
        "LATTICE quantization in audio",
        "面向搜索的向量量化方法",
        "向量量化压缩与训练",
        "A New Method for Data Analysis",
        "A New Method for Data Mining",
    ]) {
        paper.meta.title = title.into();
    }
    let index = Index::build(&book);
    let edges: Vec<_> = index.connections().iter().map(|e| (e.a, e.b)).collect();
    assert_eq!(edges, [(0, 1), (2, 3)]);
    for edge in index.connections() {
        assert!(edge.signals.iter().all(|s| matches!(s, Signal::Term(_))));
    }
}

#[test]
fn generic_labels_years_projects_and_outliers_do_not_connect_papers() {
    let mut book = catalog(2);
    let project = ProjectId(uuid::Uuid::from_u128(9));
    for paper in &mut book.papers {
        paper.meta.authors = "Anonymous; et al.; A. B.".into();
        paper.meta.year = "2020".into();
        paper.projects.push(project);
        paper.tags = vec!["paper".into(), "未读".into(), "!".into(), "x".repeat(1024)];
        paper.folders = vec!["General".into(), "未分类".into(), "论文精读".into()];
    }
    let index = Index::build(&book);
    assert!(index.connections().is_empty());
    assert_eq!(index.year_counts(), &[("2020".to_owned(), 2)]);
}

#[test]
fn broad_postings_leave_isolates_but_explicit_links_have_no_weak_limit() {
    let mut book = catalog(4096);
    for paper in &mut book.papers {
        paper.tags.push("Retrieval".into());
        paper.folders.push("Search Systems".into());
        paper.meta.title = "Automatic Retrieval Engines".into();
        paper.meta.authors = "Team Example".into();
        paper.meta.year = "2024".into();
    }
    report(&mut book, 0, "Root", &[]);
    for i in 1..=24 {
        report(&mut book, i, &format!("Linked{i}"), &["Root"]);
    }
    book.papers[30].tags.push("chirplets".into());
    book.papers[1200].tags.push("chirplets".into());
    let index = Index::build(&book);
    assert_eq!(index.connections().len(), 25);
    for (i, edge) in index.connections()[..24].iter().enumerate() {
        assert_eq!((edge.a, edge.b), (0, i + 1));
        assert!(matches!(edge.signals.as_slice(), [Signal::Report { .. }]));
    }
    let rare = &index.connections()[24];
    assert_eq!((rare.a, rare.b), (30, 1200));
    assert_eq!(rare.signals, [Signal::Tag("chirplets".into())]);
    assert_eq!(index.year_counts(), &[("2024".to_owned(), 4096)]);
}

#[test]
fn weak_degree_is_bounded_on_both_ends_and_ties_follow_paper_identity() {
    let mut book = catalog(25);
    for i in 1..25 {
        let tag = format!("specialty-{i}");
        book.papers[i].tags.push(tag.clone());
        book.papers[0].tags.push(tag);
    }
    book.papers[0].meta.authors = "Jane Smith".into();
    book.papers[24].meta.authors = "Jane Smith".into();
    let pairs = |book: &Catalog| {
        Index::build(book)
            .connections()
            .iter()
            .map(|edge| {
                let a = book.papers[edge.a].id;
                let b = book.papers[edge.b].id;
                (a.min(b), a.max(b))
            })
            .collect::<BTreeSet<_>>()
    };
    let chosen = pairs(&book);
    assert!(chosen.len() <= 8);
    assert!(chosen.contains(&(book.papers[0].id, book.papers[24].id)));
    assert!(chosen.contains(&(book.papers[0].id, book.papers[1].id)));
    book.papers.reverse();
    assert_eq!(chosen, pairs(&book));
}
