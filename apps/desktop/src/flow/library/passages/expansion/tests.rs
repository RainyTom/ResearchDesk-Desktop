use super::*;

#[test]
fn merge_drops_tried_blank_and_duplicate_cues_and_stays_bounded() {
    let base = vec!["HNSW".to_owned(), "memory".to_owned()];
    let extra = vec![
        "hnsw".to_owned(),
        " Graph ".to_owned(),
        String::new(),
        "graph".to_owned(),
        "bad\0term".to_owned(),
        "embedding".to_owned(),
    ];
    assert_eq!(merge_terms(&base, &extra, 16), ["graph", "embedding"]);
    let many: Vec<String> = (0..40).map(|i| format!("cue{i}")).collect();
    assert_eq!(merge_terms(&[], &many, 3).len(), 3);
    assert!(merge_terms(&base, &base, 16).is_empty());
}

#[test]
fn fallback_cues_never_repeat_terms_an_exact_search_already_tried() {
    // Property holds for any corpus-derived cue set the ranker returns.
    let tried = vec!["vector".to_owned(), "search".to_owned()];
    let cues = fallback_terms("vector search recall", &tried);
    assert!(cues.len() <= 16);
    assert!(cues
        .iter()
        .all(|c| !tried.iter().any(|t| t.eq_ignore_ascii_case(c))));
    assert!(cues
        .iter()
        .all(|c| !c.trim().is_empty() && !c.contains('\0')));
}
