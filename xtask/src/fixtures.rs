//! Small, original, deterministic inputs. Nothing here is loaded by the desktop at startup.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};

/// Absolute paths in a newly created, caller-owned acceptance workspace.
#[derive(Debug)]
pub struct Fixture {
    /// Markdown vault, independent of the application data directory.
    pub vault: PathBuf,
    /// Source tree and working directory of the evaluation program.
    pub project: PathBuf,
    /// Standalone TeX project.
    pub typeset: PathBuf,
    /// Declared external input directory, outside the project snapshot.
    pub inputs: PathBuf,
    /// First report, paired by relative path with `pdf`.
    pub report: PathBuf,
    /// Second report, intentionally without a paired PDF.
    pub other_report: PathBuf,
    /// Three-page synthetic paper, identical to `paper_pdf()`.
    pub pdf: PathBuf,
    /// Markdown source with a relative illustration and a citation.
    pub chapter: PathBuf,
    /// SVG referenced by `chapter`.
    pub image: PathBuf,
    /// Shared bibliography containing one cited and one uncited entry.
    pub bib: PathBuf,
    /// XeLaTeX entry point in `typeset`.
    pub tex: PathBuf,
    /// Single absolute argument to pass to the compiled experiment.
    pub truth: PathBuf,
    /// Baseline configuration and the only variable for the child experiment.
    pub candidates: PathBuf,
    /// Standalone Rust source for the evaluation program.
    pub evaluator: PathBuf,
}

/// Creates a new absolute directory under an existing parent. Refuses reuse and never
/// overwrites a file. All errors, including incomplete writes, are returned to the caller.
pub fn write_fixture(root: &Path) -> Result<Fixture> {
    ensure!(root.is_absolute(), "夹具目录必须是绝对路径");
    fs::create_dir(root).with_context(|| format!("请指定全新的夹具目录：{}", root.display()))?;
    let vault = root.join("知识库");
    let project = root.join("工程");
    let typeset = root.join("排版");
    let inputs = root.join("输入");
    let files = Fixture {
        report: vault.join("论文精读/向量检索/2026-Fixture-VectorProbe.md"),
        other_report: vault.join("论文精读/向量检索/2026-Fixture-CandidateOrder.md"),
        pdf: vault.join("论文原文/向量检索/2026-Fixture-VectorProbe.pdf"),
        chapter: vault.join("论文写作/召回核验/方法.md"),
        image: vault.join("论文写作/召回核验/图件/流程.svg"),
        bib: typeset.join("references.bib"),
        tex: typeset.join("main.tex"),
        truth: inputs.join("truth.txt"),
        candidates: project.join("candidates.txt"),
        evaluator: project.join("evaluate.rs"),
        vault,
        project,
        typeset,
        inputs,
    };
    for (path, content) in [
        (&files.report, REPORT),
        (&files.other_report, OTHER_REPORT),
        (&files.chapter, CHAPTER),
        (&files.image, SVG),
        (&files.bib, BIB),
        (&files.tex, TEX),
        (&files.truth, "1 2 3 4\n"),
        (&files.candidates, "1 2 3 9\n"),
        (
            &files.evaluator,
            include_str!("../../apps/desktop/tests/fixtures/evaluate.rs"),
        ),
    ] {
        create_file(path, content.as_bytes())?;
    }
    create_file(&files.pdf, &paper_pdf())?;
    Ok(files)
}

fn create_file(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    File::create_new(path)?.write_all(bytes)?;
    Ok(())
}

const REPORT: &str = r#"---
title: Measuring recall in a small vector index
scheme_name: VectorProbe
authors: [Avery Quartz]
year: 2026
venue: Synthetic Retrieval Studies
cite_key: VectorProbe2026
alphaxiv_url: ""
domain_tags: [向量检索]
core_problem_type: 召回率核验
has_code: true
status: 已精读
project: recall-check
---
# 小型向量索引中的召回率

本报告和同名原文均为合成验收材料。比较时固定真值集合，逐项核对候选序列的前四个位置。

另见 [[2026-Fixture-CandidateOrder]]。
"#;

const OTHER_REPORT: &str = r#"---
title: Candidate ordering for a fixed query
scheme_name: CandidateOrder
authors: [Ellis Reed]
year: 2026
venue: Synthetic Retrieval Studies
cite_key: CandidateOrder2026
alphaxiv_url: ""
domain_tags: [向量检索]
core_problem_type: 候选排序
has_code: false
status: 待精读
project: recall-check
---
# 固定查询下的候选排序

这是没有配对原文的合成验收笔记。若命中的候选落在截断位置之外，结果会怎样变化？
"#;

const CHAPTER: &str = r#"---
type: writing
status: draft
project: recall-check
---
# 召回率核验

在同一真值集合上比较候选次序 [@VectorProbe2026]。记前四项组成的集合为 $C_4$，真值集合为 $T$，核验值为 $|C_4 \cap T|/4$。

![检索流程](图件/流程.svg)

改变一个候选项后，重新核对运行日志。
"#;

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 480 108" width="480" height="108">
<rect width="480" height="108" fill="white"/>
<g stroke="#224560" stroke-width="3" fill="#deedf7">
<rect x="8" y="14" width="104" height="80" rx="8"/>
<path d="M26 34H94M26 54H94M26 74H94"/>
<path d="M174 15H306L259 63V91H221V63Z"/>
<rect x="368" y="14" width="104" height="80" rx="8"/>
<path d="M386 34H454M386 54H454M386 74H414"/>
</g>
<path fill="#224560" d="M122 50H146V42L162 54L146 66V58H122ZM316 50H340V42L356 54L340 66V58H316Z"/>
</svg>
"##;

const BIB: &str = r#"@article{VectorProbe2026,
  author = {Quartz, Avery},
  title = {Measuring recall in a small vector index},
  journal = {Synthetic Retrieval Studies},
  year = {2026},
  volume = {1},
  pages = {1--3}
}
@article{CandidateOrder2026,
  author = {Reed, Ellis},
  title = {Candidate ordering for a fixed query},
  journal = {Synthetic Retrieval Studies},
  year = {2026},
  volume = {1},
  pages = {4--5}
}
"#;

const TEX: &str = r#"\documentclass{ctexart}
\begin{document}
\section{召回率核验}
固定真值集合，比较前四个候选项\cite{VectorProbe2026}。
\[R_4 = |C_4 \cap T|/4\]
\begin{figure}[ht]
\centering
\fbox{候选序列} $\longrightarrow$ \fbox{截断} $\longrightarrow$ \fbox{核对真值}
\caption{检索流程}
\end{figure}
\bibliographystyle{plain}
\bibliography{references}
\end{document}
"#;

/// Returns an owned PDF 1.4 document in memory. Pages are 612 by 792 points before
/// rotation: two columns with a table, formula and image; a 90-degree page; image only.
pub fn paper_pdf() -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    let mut object = |dict: &str, stream: Option<&[u8]>| {
        offsets.push(pdf.len());
        write!(pdf, "{} 0 obj\n<< {dict}", offsets.len()).unwrap();
        if let Some(bytes) = stream {
            write!(pdf, " /Length {} >>\nstream\n", bytes.len()).unwrap();
            pdf.extend_from_slice(bytes);
            pdf.extend_from_slice(b"\nendstream\n");
        } else {
            pdf.extend_from_slice(b" >>\n");
        }
        pdf.extend_from_slice(b"endobj\n");
    };
    object("/Type /Catalog /Pages 2 0 R", None);
    object(
        "/Type /Pages /Count 3 /Kids [3 0 R 4 0 R 5 0 R] /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 6 0 R /F2 7 0 R >> /XObject << /Im1 8 0 R >> >>",
        None,
    );
    object("/Type /Page /Parent 2 0 R /Contents 9 0 R", None);
    object(
        "/Type /Page /Parent 2 0 R /Rotate 90 /Contents 10 0 R",
        None,
    );
    object("/Type /Page /Parent 2 0 R /Contents 11 0 R", None);
    object("/Type /Font /Subtype /Type1 /BaseFont /Helvetica", None);
    object(
        "/Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold",
        None,
    );
    object(
        "/Type /XObject /Subtype /Image /Width 120 /Height 72 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        Some(&chart()),
    );
    object("", Some(FIRST_PAGE));
    object("", Some(ROTATED_PAGE));
    object("", Some(b"q 516 0 0 309.6 48 241 cm /Im1 Do Q"));

    let xref = pdf.len();
    let count = offsets.len() + 1;
    write!(pdf, "xref\n0 {count}\n0000000000 65535 f \n").unwrap();
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .unwrap();
    pdf
}

fn chart() -> Vec<u8> {
    let mut rgb = Vec::with_capacity(120 * 72 * 3);
    for y in 0..72 {
        for x in 0..120 {
            let pixel = match (x, y) {
                (12, 6..=62) | (12..=110, 62) => [30, 60, 90],
                (25..=53, 23..=61) => [43, 102, 155],
                (69..=97, 10..=61) => [51, 152, 131],
                _ => [235, 243, 248],
            };
            rgb.extend_from_slice(&pixel);
        }
    }
    rgb
}

const FIRST_PAGE: &[u8] = br#"0.09 0.22 0.34 rg
BT /F2 23 Tf 68 722 Td (Measuring recall in a small vector index) Tj ET
0.23 0.42 0.60 RG 1 w 48 699 m 564 699 l S
0 g
BT /F1 11 Tf 14 TL 48 664 Td
(The index contains 32 vectors.) Tj T*
(We keep the query and the truth set fixed.) Tj T*
(A short list makes every hit easy to inspect.) Tj T*
(The first four positions define the result.) Tj T*
(A later match does not change this score.) Tj ET
BT /F1 11 Tf 14 TL 322 664 Td
(Each query returns four candidates.) Tj T*
(We compare each distinct identifier once.) Tj T*
(The order matters at the cutoff boundary.) Tj T*
(Changing one item tests that boundary.) Tj T*
(The source log records the observed count.) Tj ET
BT /F2 14 Tf 48 555 Td (Protocol) Tj ET
BT /F1 11 Tf 14 TL 48 529 Td
(Let C be the first four candidate identifiers.) Tj T*
(Let T be the set of relevant identifiers.) Tj ET
BT /F2 14 Tf 62 474 Td (Recall@4 = |C & T| / 4) Tj ET
BT /F2 14 Tf 322 555 Td (Example counts) Tj ET
0.4 G 0.75 w 322 435 242 96 re S
322 507 m 564 507 l 322 483 m 564 483 l 322 459 m 564 459 l S
421 435 m 421 531 l 486 435 m 486 531 l S
BT /F2 10 Tf 333 516 Td (List) Tj 101 0 Td (Hits) Tj 64 0 Td (Recall) Tj ET
BT /F1 10 Tf 333 492 Td (Short) Tj 101 0 Td (2) Tj 64 0 Td (0.50) Tj ET
BT /F1 10 Tf 333 468 Td (Baseline) Tj 101 0 Td (3) Tj 64 0 Td (0.75) Tj ET
BT /F1 10 Tf 333 444 Td (Child) Tj 101 0 Td (4) Tj 64 0 Td (1.00) Tj ET
q 240 0 0 144 48 247 cm /Im1 Do Q
BT /F1 10 Tf 48 226 Td (Figure 1. Illustrative hit counts for two lists.) Tj ET
BT /F1 11 Tf 14 TL 322 384 Td
(The example is synthetic.) Tj T*
(It illustrates how to trace an observation) Tj T*
(back to its original evidence. These values) Tj T*
(are not measurements of a published index.) Tj ET
BT /F1 9 Tf 48 56 Td (ResearchDesk   /   Synthetic retrieval study) Tj 508 0 Td (1) Tj ET"#;

const ROTATED_PAGE: &[u8] = br#"q 0 1 -1 0 612 0 cm
BT /F2 24 Tf 56 535 Td (Rotated page) Tj ET
BT /F1 13 Tf 17 TL 56 480 Td
(Only the page orientation changes. Identifiers and the scoring rule stay fixed.) Tj T*
(The same selection must remain aligned after a zoom or a page change.) Tj ET
q 360 0 0 216 56 170 cm /Im1 Do Q
Q"#;
