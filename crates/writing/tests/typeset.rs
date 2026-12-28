use rd_core::*;
use rd_platform::{Gate, RootKind, Roots};
use rd_reader::PdfWorker;
use rd_writing::*;
use std::fs;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn pandoc_and_native_xelatex_deliver_readable_pdfs_with_real_references() {
    let temp = tempfile::Builder::new()
        .prefix("RdTypeset")
        .tempdir()
        .unwrap();
    let fixture = xtask::fixtures::write_fixture(&temp.path().join("研舟 合稿")).unwrap();
    let data = temp.path().join("应用数据");
    fs::create_dir(&data).unwrap();
    let vault = RootId::new();
    let project = RootId::new();
    let mut roots = Roots::default().with_data_dir(&data).unwrap();
    roots
        .register(vault, &fixture.vault, RootKind::Vault)
        .unwrap();
    roots
        .register(project, &fixture.typeset, RootKind::Project)
        .unwrap();
    let gate = Gate::with_roots(roots.clone());
    let reader = PdfWorker::new().unwrap();
    let bib = fs::read_to_string(&fixture.bib).unwrap();
    let papers = [Reference {
        id: PaperId::new(),
        key: "VectorProbe2026",
        bibtex: &bib,
        versions: &[],
    }];
    let entry = fixture.typeset.join("native.tex");
    let part = fixture.typeset.join("chapter.tex");
    let native = fs::read_to_string(&fixture.tex).unwrap().replace(
        "\\begin{document}",
        "\\begin{document}\nA\n% \\end{document}\nBodyAfterComment\n",
    );
    fs::write(&entry, native).unwrap();
    fs::write(&part, "ExtraChapter\n").unwrap();
    for mode in [Mode::Markdown, Mode::Latex] {
        let mut ms = Manuscript::new(ProjectId::new(), mode);
        match mode {
            Mode::Markdown => ms
                .add(FileRef {
                    root: vault,
                    path: RelPath::new(fixture.chapter.strip_prefix(&fixture.vault).unwrap())
                        .unwrap(),
                })
                .unwrap(),
            Mode::Latex => {
                for path in [&entry, &fixture.bib, &part] {
                    ms.add(FileRef {
                        root: project,
                        path: RelPath::new(path.strip_prefix(&fixture.typeset).unwrap()).unwrap(),
                    })
                    .unwrap();
                }
            }
        }
        let input = project_manuscript(
            &ms,
            Revisions {
                roots: &roots,
                data_root: &data,
                expected: &[],
                papers: if mode == Mode::Markdown { &papers } else { &[] },
            },
        )
        .unwrap();
        assert!(input.issues.is_empty(), "{:?}", input.issues);
        let mut scope = Scope::new(WorkspaceId::new(), ms.project_id);
        scope.revisions = input.sources.clone();
        let effect = Effect::Build(input.launches().unwrap());
        let id = gate.stage(scope, effect);
        let permit = gate.decide(id, Decision::Approve).unwrap().unwrap();
        let pdf = input
            .compile(&roots, permit, CancellationToken::new())
            .await
            .unwrap();
        let info = reader.open(&pdf.path, Some(pdf.sha), None).unwrap();
        let mut text = String::new();
        for page in 1..=info.pages {
            text.push_str(&reader.text(info.sha, page).unwrap());
        }
        let text = text.split_whitespace().collect::<String>().to_lowercase();
        assert!(
            text.contains("quartz") && text.contains("measuringrecall"),
            "{mode:?}: {text}"
        );
        assert!(!text.contains("rd:v1") && !text.contains("[?]"));
        let preview = reader.render_page(info.sha, 1, 480).unwrap();
        assert_eq!(
            (preview.sha, preview.page, preview.width),
            (pdf.sha, 1, 480)
        );
        if mode == Mode::Latex {
            assert!(
                text.contains("bodyaftercomment") && text.contains("extrachapter"),
                "{text}"
            );
        } else {
            let stored = serde_json::to_string(&pdf).unwrap();
            let restored: CompiledPdf = serde_json::from_str(&stored).unwrap();
            let target = temp.path().join("投稿");
            let export = |book: &Manuscript, records: &[Reference<'_>]| {
                restored.export_manifest(
                    book,
                    Revisions {
                        roots: &roots,
                        data_root: &data,
                        expected: &[],
                        papers: records,
                    },
                    target.clone(),
                )
            };
            let fresh = export(&ms, &papers).unwrap();
            assert_eq!(fresh.files[0].2, pdf.sha);
            assert!(
                restored
                    .sources()
                    .iter()
                    .any(|(file, _)| file.path.as_path().ends_with("流程.svg"))
            );
            let changed = [Reference {
                bibtex: "@misc{VectorProbe2026,title={Edited after compilation}}",
                ..papers[0]
            }];
            assert!(export(&ms, &changed).is_err());
            let mut reordered = ms.clone();
            reordered
                .add(FileRef {
                    root: vault,
                    path: RelPath::new("论文写作/召回核验/增补.md").unwrap(),
                })
                .unwrap();
            reordered.move_chapter(1, 0).unwrap();
            assert!(export(&reordered, &papers).is_err());
            fs::write(&fixture.image, b"externally replaced").unwrap();
            assert!(export(&ms, &papers).is_err());
        }
    }
    assert_eq!(fs::read_to_string(&fixture.bib).unwrap(), bib);
}
