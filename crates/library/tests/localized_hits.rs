use rd_core::{Language, PaperId};
use rd_library::{Catalog, LibraryQuery, Paper};

#[test]
fn switching_language_relabels_cached_notes_but_not_their_text() {
    let id = PaperId::new();
    let mut catalog = Catalog::default();
    catalog.papers.push(Paper {
        id,
        ..Default::default()
    });
    let query = LibraryQuery {
        text: "索引".into(),
        ..Default::default()
    };
    let hits = catalog
        .search(
            &query,
            &[(format!("paper:{id}:note"), "索引 · Notes".into())],
        )
        .unwrap();
    let hit = &hits[0];
    assert_eq!(hit.field.label(), "Notes");
    Language::SimplifiedChinese.activate();
    assert_eq!(hit.field.label(), "笔记");
    assert_eq!(hit.snippet, "索引 · Notes");
}
