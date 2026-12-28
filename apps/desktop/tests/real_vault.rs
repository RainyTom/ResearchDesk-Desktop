//! Opt in explicitly to verify a pre-existing, read-only Obsidian collection.
use rd_library::{scan, ReadState};
use rd_reader::PdfWorker;
use std::path::{Path, PathBuf};

#[test]
#[ignore = "requires RD_ACCEPTANCE_VAULT, never probes arbitrary folders"]
fn existing_research_collection() -> anyhow::Result<()> {
    let vault = PathBuf::from(std::env::var_os("RD_ACCEPTANCE_VAULT").expect("select a vault"));
    let inv = scan(&vault)?;
    let by_name = |stem: &str| {
        inv.notes
            .iter()
            .find(|n| n.path.as_path().file_stem() == Some(std::ffi::OsStr::new(stem)))
            .unwrap_or_else(|| panic!("missing: {stem}"))
    };
    let graph = by_name("2018-TPAMI-HNSW");
    assert_eq!(graph.metadata.status, Some(ReadState::Read));
    let disk = by_name("2019-NeurIPS-DiskANN");
    assert!(disk.report && disk.online);
    assert!(disk.paired.is_none());
    let pdf = graph.paired.as_ref().expect("original must remain paired");
    assert_eq!(
        pdf.as_path(),
        Path::new("论文原文/向量检索/基础/图索引/2018-TPAMI-HNSW.pdf")
    );
    let worker = PdfWorker::new()?;
    let doc = worker.open(&vault.join(pdf), None, None)?;
    let frame = worker.render_page(doc.sha, 1, 780)?;
    assert!(frame
        .layout
        .blocks
        .iter()
        .any(|b| b.text.to_lowercase().contains("search")));
    let project = inv
        .notes
        .iter()
        .filter(|n| n.project.as_deref() == Some("vector-index-frontier"))
        .collect::<Vec<_>>();
    for section in ["实验与基准", "论文写作"] {
        assert!(project.iter().any(|n| n.section() == section));
    }
    println!("{} reports, {} project files, {} HNSW pages, {} blocks on first page; DiskANN available without PDF",inv.notes.iter().filter(|n|n.report).count(),project.len(),doc.pages,frame.layout.blocks.len());
    Ok(())
}
