use rd_core::*;
use rd_platform::{RootKind, Roots};
use rd_writing::*;
use std::{fs, path::PathBuf};

const FIRST: &str =
    "@article{A2018, title={Vector indexing}, author={Kim, Lin}, year={2018}, journal={Data}}";
const OTHER: &str =
    "@article{A2018, title={Other study}, author={Lin, Kim}, year={2018}, journal={Data}}";

struct Draft {
    _temp: tempfile::TempDir,
    roots: Roots,
    data: PathBuf,
    vault: PathBuf,
    ms: Manuscript,
}

impl Draft {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("RdProjection")
            .tempdir()
            .unwrap();
        let vault = temp.path().join("知识库");
        let data = temp.path().join("应用数据");
        fs::create_dir_all(vault.join("论文写作/召回/图件")).unwrap();
        fs::create_dir_all(&data).unwrap();
        let mut roots = Roots::default().with_data_dir(&data).unwrap();
        let root = RootId::new();
        roots.register(root, &vault, RootKind::Vault).unwrap();
        let mut ms = Manuscript::new(ProjectId::new(), Mode::Markdown);
        for name in ["方法", "实验"] {
            let path = RelPath::new(format!("论文写作/召回/{name}.md")).unwrap();
            fs::write(vault.join(&path), format!("# {name}\n")).unwrap();
            ms.add(FileRef { root, path }).unwrap();
        }
        Self {
            _temp: temp,
            roots,
            data,
            vault,
            ms,
        }
    }

    fn write_first(&self, text: &str) {
        fs::write(self.vault.join("论文写作/召回/方法.md"), text).unwrap();
    }

    fn project(&self, papers: &[Reference<'_>]) -> BuildInput {
        project_manuscript(
            &self.ms,
            Revisions {
                roots: &self.roots,
                data_root: &self.data,
                expected: &[],
                papers,
            },
        )
        .unwrap()
    }
}

#[test]
fn chapter_order_local_assets_and_citations_are_projected_not_written_back() {
    let mut d = Draft::new();
    let marker = encode_marker(&PortableAnchor::Text {
        name: "读书笔记.md".into(),
        sha: Revision::of(b"source"),
        lines: LineSpan { start: 3, end: 4 },
    });
    let text = format!(
        "\u{feff}---\r\nproject: internal-only\r\nstatus: draft\r\n---\r\n# 方法\r\n见[[实验|实验结果]]、[[背景|相关工作]] [@A2018]。\r\n{marker}\r\n\r\n![流程|360](图件/检索.svg)\r\n![[图件/检索.svg|180]]\r\n\r\n```md\r\n[[保留]] [@NotCited]\r\n```\r\n"
    );
    d.write_first(&text);
    let image = d.vault.join("论文写作/召回/图件/检索.svg");
    fs::write(&image, r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="blue"/></svg>"#).unwrap();
    d.ms.move_chapter(1, 0).unwrap();
    let input = d.project(&[
        Reference {
            id: PaperId::new(),
            versions: &[],
            key: "A2018",
            bibtex: FIRST,
        },
        Reference {
            id: PaperId::new(),
            versions: &[],
            key: "NotCited",
            bibtex: "@misc{NotCited,title={Excluded}}",
        },
    ]);
    assert!(input.issues.is_empty(), "{:?}", input.issues);
    let main = fs::read_to_string(input.directory.join("main.md")).unwrap();
    assert!(main.find("# 实验").unwrap() < main.find("# 方法").unwrap());
    assert!(main.contains("实验结果") && main.contains("相关工作"));
    assert!(!main.contains("[[实验") && !main.contains("internal-only") && !main.contains("rd:v1"));
    assert!(main.contains("[[保留]] [@NotCited]"));
    assert!(main.contains("width=360px") && main.contains("width=180px"));
    let bib = fs::read_to_string(input.directory.join("references.bib")).unwrap();
    assert!(bib.contains("A2018") && !bib.contains("NotCited"));
    let manifest = input
        .export_manifest(d.data.parent().unwrap().join("交稿"))
        .unwrap();
    let (_, png, _) = manifest
        .files
        .iter()
        .find(|(p, _, _)| p.as_path().extension().is_some_and(|e| e == "png"))
        .unwrap();
    let (w, h) = image::image_dimensions(png).unwrap();
    assert_eq!(w, 2 * h);
    assert_eq!(
        fs::read(d.vault.join("论文写作/召回/方法.md")).unwrap(),
        text.as_bytes()
    );
    input.revalidate(&d.roots).unwrap();
    fs::write(&image, b"changed externally").unwrap();
    assert!(input.revalidate(&d.roots).is_err());
}

#[test]
fn unresolved_or_conflicting_keys_and_unsafe_assets_leave_a_located_draft() {
    let d = Draft::new();
    d.write_first("# 方法\n冲突 [@A2018]\n空缺 [@unknown]\n![远程](https://example.org/a.png)\n![[../../../私有.png]]\n<!-- rd:v3 mystery -->\n");
    let draft = d.project(&[
        Reference {
            id: PaperId::new(),
            versions: &[],
            key: "A2018",
            bibtex: FIRST,
        },
        Reference {
            id: PaperId::new(),
            versions: &[],
            key: "A2018",
            bibtex: OTHER,
        },
    ]);
    for line in [2, 3, 4, 5, 6] {
        assert!(
            draft
                .issues
                .iter()
                .any(|i| i.file == d.ms.chapters[0] && i.line == line),
            "{:?}",
            draft.issues
        );
    }
    assert!(draft.launches().is_err());
    assert!(draft
        .export_manifest(d.data.parent().unwrap().join("不可作为终稿"))
        .is_err());
    let main = fs::read_to_string(draft.directory.join("main.md")).unwrap();
    assert!(main.contains("<!-- rd:v3 mystery -->"));
    assert!(!main.contains("https://example.org/a.png"));
}

#[test]
fn migrated_pdf_cannot_reuse_another_papers_key_even_if_the_old_version_opens() {
    let d = Draft::new();
    let sha = Revision::of(b"earlier paper version");
    let versions = [Revision::of(b"current version"), sha];
    let other = [Revision::of(b"unrelated paper")];
    let correct = FIRST.replace("A2018", "J");
    let reused = OTHER.replace("A2018", "K");
    let papers = [
        Reference {
            id: PaperId::new(),
            key: "J",
            bibtex: &correct,
            versions: &versions,
        },
        Reference {
            id: PaperId::new(),
            key: "K",
            bibtex: &reused,
            versions: &other,
        },
    ];
    let old = format!("结论 [@K]\n<!-- rd:v1 pdf key=K sha={sha} page=1 boxes=1,1,12,12 -->\n");
    d.write_first(&old);
    let draft = d.project(&papers);
    assert!(draft
        .issues
        .iter()
        .any(|issue| issue.file == d.ms.chapters[0]
            && issue.line == 2
            && issue.message.contains('J')));
    assert!(draft
        .export_manifest(d.data.parent().unwrap().join("禁止导出"))
        .is_err());
    assert!(!fs::read_to_string(draft.directory.join("references.bib"))
        .unwrap()
        .contains("Other study"));
    assert_eq!(
        fs::read_to_string(d.vault.join("论文写作/召回/方法.md")).unwrap(),
        old
    );
    let mark = scan_markers(&old, Mode::Markdown).markers.remove(0);
    let (range, replacement) = mark.remap(&old, Mode::Markdown, "J").unwrap();
    let mut fixed = old.clone();
    fixed.replace_range(range, &replacement);
    assert_eq!(fixed, old.replace("@K", "@J").replace("key=K", "key=J"));
    assert!(mark
        .remap(&old.replace("结论", "猜测"), Mode::Markdown, "J")
        .is_err());
    d.write_first(&fixed);
    let valid = d.project(&papers);
    assert!(valid.issues.is_empty(), "{:?}", valid.issues);
    let changed = [
        Reference {
            id: papers[0].id,
            key: "J",
            bibtex: &correct,
            versions: &versions[..1],
        },
        papers[1],
    ];
    assert!(valid.check_library(&changed).is_err());
    let ambiguous = [
        papers[0],
        Reference {
            versions: &versions,
            ..papers[1]
        },
    ];
    assert!(!d.project(&ambiguous).issues.is_empty());
}

#[test]
fn tex_boundary_ignores_comments_and_literal_document_commands() {
    let mut d = Draft::new();
    let project = d.data.parent().unwrap().join("边界排版");
    fs::create_dir(&project).unwrap();
    let root = RootId::new();
    d.roots.register(root, &project, RootKind::Project).unwrap();
    d.ms = Manuscript::new(ProjectId::new(), Mode::Latex);
    let entry = r"\documentclass{ctexart}
\begin{document}
A
% \end{document}
\begin{verbatim}
\bibliography{example}
\end{document}
\end{verbatim}
B
\end{document}
";
    for (path, text) in [("entry.tex", entry), ("part.tex", "Additional chapter")] {
        fs::write(project.join(path), text).unwrap();
        d.ms.add(FileRef {
            root,
            path: RelPath::new(path).unwrap(),
        })
        .unwrap();
    }
    let input = d.project(&[]);
    assert!(input.issues.is_empty(), "{:?}", input.issues);
    let body = fs::read_to_string(input.directory.join("main.tex")).unwrap();
    assert!(body.contains("A\n% \\end{document}\n\\begin{verbatim}"));
    assert!(
        body.contains("B\n\\input{part.tex}\n\\end{document}"),
        "{body}"
    );
}

#[test]
fn builds_cannot_point_the_private_cache_at_the_vault() {
    let d = Draft::new();
    let bad = Revisions {
        roots: &d.roots,
        data_root: &d.vault,
        expected: &[],
        papers: &[],
    };
    assert!(project_manuscript(&d.ms, bad).is_err());
    assert!(!d.vault.join("exports").exists());
}

#[test]
fn approval_is_invalid_after_an_external_save_or_a_modified_build_copy() {
    let d = Draft::new();
    let input = d.project(&[]);
    let file = d.ms.chapters[0].clone();
    let old = d.roots.read_text(&file).unwrap().revision.unwrap();
    d.write_first("# 外部编辑\n");
    assert!(input.revalidate(&d.roots).is_err());
    assert!(project_manuscript(
        &d.ms,
        Revisions {
            roots: &d.roots,
            data_root: &d.data,
            expected: &[(file, old)],
            papers: &[]
        }
    )
    .is_err());
    let newer = d.project(&[]);
    assert_ne!(input.directory, newer.directory);
    fs::write(newer.directory.join("main.md"), "stale").unwrap();
    assert!(newer.revalidate(&d.roots).is_err());
    assert!(newer.export_manifest(d.vault.clone()).is_err());
}

#[test]
fn tex_entry_preserves_explicit_dependencies_without_overwriting_bibliography() {
    let mut d = Draft::new();
    let project = d.data.parent().unwrap().join("排版");
    fs::create_dir_all(project.join("chapters")).unwrap();
    let root = RootId::new();
    d.roots.register(root, &project, RootKind::Project).unwrap();
    d.ms = Manuscript::new(ProjectId::new(), Mode::Latex);
    for (path, body) in [
        (
            "入口.tex",
            r"\documentclass{ctexart}\begin{document}\input{chapters/part}\bibliographystyle{plain}\bibliography{original}\end{document}",
        ),
        (
            "chapters/part.tex",
            "章节 \\cite{A2018}\n% \\cite{Absent}\n",
        ),
        ("original.bib", FIRST),
    ] {
        fs::write(project.join(path), body).unwrap();
        d.ms.add(FileRef {
            root,
            path: RelPath::new(path).unwrap(),
        })
        .unwrap();
    }
    let input = d.project(&[]);
    assert!(input.issues.is_empty(), "{:?}", input.issues);
    let main = fs::read_to_string(input.directory.join("main.tex")).unwrap();
    assert!(main.contains("\\bibliography{references}"));
    assert_eq!(main.matches("chapters/part").count(), 1);
    assert!(input.directory.join("chapters/part.tex").is_file());
    assert!(fs::read_to_string(input.directory.join("references.bib"))
        .unwrap()
        .contains("A2018"));
    assert_eq!(
        fs::read_to_string(project.join("original.bib")).unwrap(),
        FIRST
    );
}
