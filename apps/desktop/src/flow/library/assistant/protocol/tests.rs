use super::*;
use crate::flow::library::passages::Passage;
use rd_core::{FileRef, LineSpan, RelPath, Revision, RootId};

#[test]
fn two_reading_reports_use_one_masked_request_and_the_normal_answer_validator() -> Result<()> {
    let root = RootId::new();
    let report = |name: &str| -> Result<Passage> {
        Ok(Passage {
            paper: None,
            source: Source::Text {
                file: FileRef {
                    root,
                    path: RelPath::new(format!("论文精读/{name}.md"))?,
                },
                sha: Revision::of(name.as_bytes()),
                lines: LineSpan { start: 1, end: 1 },
            },
            text: "The report describes graph search.".into(),
        })
    };
    let mut input = Input {
        query: "Compare their approaches".into(),
        organize: false,
        history: vec![],
        papers: vec![],
        evidence: vec![report("private-name-a")?, report("private-name-b")?],
    };
    let mut calls = input.clone().batches()?;
    assert_eq!(calls.len(), 1);
    let (request, expected) = calls.pop().unwrap();
    let payload = serde_json::to_string(&request)?;
    assert!(!payload.contains("private-name") && !payload.contains(&root.to_string()));
    let answer = "Comparison: Both reports describe graph search [E1] [E2].";
    assert!(matches!(expected.decode(answer.into())?, Reply::Answer(text) if text == answer));
    assert!(expected
        .decode("Comparison: Both use graphs [E1] [E3].".into())
        .is_err());
    input.evidence[1] = input.evidence[0].clone();
    let (single, _) = input.clone().batches()?.pop().unwrap();
    assert_ne!(request.system, single.system);

    let id = PaperId::new();
    input.papers.push(Record {
        id,
        title: "Graph search".into(),
        authors: String::new(),
        year: String::new(),
        venue: String::new(),
        categories: vec![],
        tags: vec![],
    });
    input.evidence[1] = Passage {
        paper: Some(id),
        source: Source::Pdf {
            sha: Revision::of(b"native"),
            page: 3,
            boxes: vec![rd_core::Rect10000([10, 20, 100, 200])],
        },
        text: "We use graph search.".into(),
    };
    let (mixed, _) = input.batches()?.pop().unwrap();
    assert_eq!(request.system, mixed.system);
    let payload = serde_json::to_string(&mixed)?;
    assert!(!payload.contains("private-name") && !payload.contains(&id.to_string()));
    Ok(())
}

#[test]
fn evolution_questions_carry_the_trail_instruction_but_ordinary_questions_do_not() -> Result<()> {
    let record = Record {
        id: PaperId::new(),
        title: "Graph search".into(),
        authors: String::new(),
        year: String::new(),
        venue: String::new(),
        categories: vec![],
        tags: vec![],
    };
    let second = Record {
        id: rd_core::PaperId::new(),
        title: "Streaming graph search".into(),
        ..record.clone()
    };
    for (query, papers, expected) in [
        (
            "How did graph search evolve?",
            vec![record.clone(), second.clone()],
            true,
        ),
        ("How did graph search evolve?", vec![record.clone()], false),
        (
            "What page defines pruning in P1?",
            vec![record.clone(), second.clone()],
            false,
        ),
        (
            "Summarize P1 in one sentence.",
            vec![record.clone(), second],
            false,
        ),
    ] {
        let input = Input {
            query: query.into(),
            organize: false,
            history: vec![],
            papers,
            evidence: vec![],
        };
        let (request, _) = input.batches()?.pop().unwrap();
        let system = request.system.as_deref().unwrap_or_default();
        assert_eq!(
            system.contains(crate::flow::trail::INSTRUCTION),
            expected,
            "{query}"
        );
    }
    Ok(())
}
