use super::*;

/// Match a frozen bibliography title, rejecting stale PDF sources by digest or page.
pub(super) fn verified_title<'a>(
    papers: &'a [(PaperId, Option<Revision>, String)],
    passage: &'a Passage,
) -> Option<&'a str> {
    let paper = passage.paper?;
    let entry = papers.iter().find(|entry| entry.0 == paper)?;
    let Source::Pdf { sha, .. } = &passage.source else {
        return None;
    };
    if !crate::flow::library::assistant::protocol::valid_excerpt(passage)
        || entry.1.as_ref() != Some(sha)
    {
        return None;
    }
    Some(if entry.2.trim().is_empty() {
        tr!("Untitled paper", "未命名文献")
    } else {
        entry.2.as_str()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passage(sha: &[u8], page: u32) -> Passage {
        Passage {
            paper: Some(PaperId(uuid::Uuid::nil())),
            source: Source::Pdf {
                sha: Revision::of(sha),
                page,
                boxes: vec![],
            },
            text: "Evidence".to_owned(),
        }
    }

    #[test]
    fn unverified_pdf_excerpts_are_rejected() {
        let papers = vec![(
            PaperId(uuid::Uuid::nil()),
            Some(Revision::of(b"recorded")),
            "A title".to_owned(),
        )];
        assert_eq!(verified_title(&papers, &passage(b"other", 1)), None);
        assert_eq!(verified_title(&papers, &passage(b"recorded", 0)), None);
        assert_eq!(
            verified_title(&papers, &passage(b"recorded", 2)),
            Some("A title")
        );
    }

    #[test]
    fn a_pdf_without_a_paper_is_not_a_note_or_a_valid_paper_reference() {
        let mut excerpt = passage(b"recorded", 1);
        excerpt.paper = None;
        let papers = [(PaperId::new(), Some(Revision::of(b"recorded")), "A".into())];
        assert!(verified_title(&papers, &excerpt).is_none());
    }
}
