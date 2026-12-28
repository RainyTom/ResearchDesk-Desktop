//! Lossless selection edits and typed, create-only knowledge notes. This module performs no I/O.
use rd_core::{
    try_encode_marker, Change, DeskError, Document, Evidence, FileRef, LineSpan, PortableAnchor,
    RelPath, Result, Revision, RootId, Source,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap, fmt::Write, str::FromStr, sync::LazyLock};

/// A new note's destination and initial status. Existing notes use selected edits instead.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    Report,
    #[default]
    Concept,
    Idea,
    Experiment,
    Chapter,
}

/// Unchecked is intentionally different from a completed check with no discussion.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub enum Community {
    #[default]
    Unchecked,
    NoDiscussion,
    Discussion(String),
}

/// User-confirmed report metadata and optional text for the five sections after the overview.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReportFields {
    pub title: String,
    pub domain: String,
    pub scheme_name: String,
    pub authors: Vec<String>,
    pub year: String,
    pub venue: String,
    pub alphaxiv_url: String,
    pub domain_tags: Vec<String>,
    pub core_problem_type: String,
    pub has_code: Option<bool>,
    pub doi: String,
    pub doi_confirmed: bool,
    pub community: Community,
    pub figure: String,
    pub sections: [String; 5],
}

/// Draft values can be stored outside the vault, even when they are incomplete.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NoteInput {
    pub vault: RootId,
    pub project: String,
    pub kind: NoteKind,
    pub name: String,
    pub body: String,
    pub next_action: String,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub report: ReportFields,
    pub pdf_keys: BTreeMap<Revision, String>,
}

fn invalid(reason: &str) -> DeskError {
    DeskError::Invalid(reason.into())
}

fn header(text: &str) -> Result<Option<(&str, u32)>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = text.split_inclusive('\n');
    let Some(first) = rows.next() else {
        return Ok(None);
    };
    if first.trim_end() != "---" {
        return Ok(None);
    }
    let mut offset = first.len();
    for (i, row) in rows.enumerate() {
        if matches!(row.trim_end(), "---" | "...") {
            return Ok(Some((&text[first.len()..offset], i as u32 + 2)));
        }
        offset += row.len();
    }
    Err(invalid(rd_core::tr!(
        "The YAML header is not closed. Fix it first.",
        "文档属性未闭合，请先修复 YAML"
    )))
}

/// Parse only top-level project/projects fields. A missing or empty project grants no access.
pub fn project_links(text: &str) -> Result<Vec<String>> {
    let Some((yaml, _)) = header(text)? else {
        return Ok(Vec::new());
    };
    if yaml.trim().is_empty() {
        return Ok(Vec::new());
    }
    let malformed = || {
        invalid(rd_core::tr!(
            "Could not parse project metadata. Check project or projects in the YAML header.",
            "课题属性无法解析，请核对 YAML 中的 project 或 projects"
        ))
    };
    let doc = yaml_edit::Document::from_str(yaml).map_err(|_| malformed())?;
    let mapping = doc.as_mapping().ok_or_else(malformed)?;
    let mut links = Vec::new();
    let mut add = |value: String| -> Result<()> {
        let raw = value.trim();
        let raw = raw
            .strip_prefix("[[")
            .and_then(|s| s.strip_suffix("]]"))
            .map(|s| s.split('|').next().unwrap_or("").trim())
            .unwrap_or(raw);
        if !raw.is_empty() {
            if raw.contains(['\n', '\r', '[', ']']) {
                return Err(malformed());
            }
            if !links.iter().any(|s| s == raw) {
                links.push(raw.to_owned());
            }
        }
        Ok(())
    };
    for field in ["project", "projects"] {
        if mapping
            .keys()
            .filter(|k| k.as_scalar().is_some_and(|s| s.as_string() == field))
            .count()
            > 1
        {
            return Err(malformed());
        }
        let Some(value) = mapping.get(field) else {
            continue;
        };
        if let Some(scalar) = value.as_scalar() {
            if scalar.is_quoted() || !scalar.is_null() {
                add(scalar.as_string())?;
            }
        } else if let Some(seq) = value.as_sequence() {
            for element in seq.values() {
                if let Some(s) = element.as_scalar() {
                    if s.is_quoted() || !s.is_null() {
                        add(s.as_string())?;
                    }
                } else if let Some(single) = element.as_sequence().filter(|v| v.len() == 1) {
                    // An unquoted Obsidian [[name]] parses as a nested sequence.
                    let v = single.get(0).ok_or_else(malformed)?;
                    add(v.as_scalar().ok_or_else(malformed)?.as_string())?;
                } else {
                    return Err(malformed());
                }
            }
        } else {
            return Err(malformed());
        }
    }
    Ok(links)
}

/// Replace exactly one original occurrence within the authorized one-based, inclusive line span.
/// Preserve all other text, including unknown YAML, comments, BOM and newline style.
pub fn replace_selection(
    doc: &Document,
    lines: LineSpan,
    original: &str,
    replacement: &str,
) -> Result<Change> {
    change_range(doc, lines, original, replacement, &[])
}

fn change_range(
    doc: &Document,
    lines: LineSpan,
    original: &str,
    replacement: &str,
    generated: &[String],
) -> Result<Change> {
    let conflict = || {
        DeskError::Conflict(rd_core::tr!("The passage is outside the selection, duplicated or changed. Select a unique passage again.", "片段不在选区内、重复或已变化，请重新选择唯一原文").into())
    };
    if original.is_empty()
        || doc.revision.is_none()
        || lines.start == 0
        || lines.end < lines.start
        || replacement.contains('\0')
    {
        return Err(conflict());
    }
    let start = doc.text.find(original).ok_or_else(conflict)?;
    let end = start + original.len();
    let next = start + original.chars().next().ok_or_else(conflict)?.len_utf8();
    let first = doc.text[..start].bytes().filter(|&b| b == b'\n').count() as u32 + 1;
    let last = first
        + original
            .strip_suffix('\n')
            .unwrap_or(original)
            .bytes()
            .filter(|&b| b == b'\n')
            .count() as u32;
    if first < lines.start
        || last > lines.end
        || doc.text[next..].contains(original)
        || (lines.end as usize) > doc.text.lines().count()
    {
        return Err(conflict());
    }
    if doc
        .file
        .path
        .as_path()
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        && header(&doc.text)?.is_some_and(|(_, n)| first <= n)
    {
        return Err(DeskError::Denied(
            rd_core::tr!("Text replacements cannot change metadata or reading status. Edit them separately in Library.", "正文替换不得改动文档属性或阅读状态，请在文献页单独编辑").into(),
        ));
    }
    let text = crate::provenance::splice(&doc.text, start, end, replacement, generated)?;
    Ok(doc.change(&text))
}

fn chinese(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}'))
}

fn component(name: &str) -> Result<&str> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.contains(['/', '\\', '[', ']', '#', '|'])
    {
        return Err(invalid(rd_core::tr!(
            "Enter a single file or folder name without paths, links or heading markers.",
            "请填写单个文件名或目录名，不含路径、链接或标题标记"
        )));
    }
    RelPath::new(name)?;
    Ok(name)
}

fn report_header(input: &NoteInput, yaml: &mut String) -> Result<String> {
    let r = &input.report;
    let code = r.has_code.ok_or_else(|| {
        invalid(rd_core::tr!(
            "Confirm whether code is available. You can keep the draft outside the vault.",
            "请先核实是否提供代码，草稿可保留在库外"
        ))
    })?;
    if r.year.len() != 4
        || !r.year.bytes().all(|b| b.is_ascii_digit())
        || r.year.starts_with('0')
        || !chinese(&r.domain)
        || r.title.trim().is_empty()
        || r.core_problem_type.trim().is_empty()
        || !r.authors.iter().any(|s| !s.trim().is_empty())
        || !r.domain_tags.iter().any(|s| !s.trim().is_empty())
    {
        return Err(invalid(
            rd_core::tr!("Enter the problem domain in Chinese, four-digit year, title, authors, domain tags and core problem type.", "请补全中文问题域、四位年份、题名、作者、领域标签和核心问题类型"),
        ));
    }
    let file = format!(
        "论文精读/{}/{}-{}-{}.md",
        r.domain,
        r.year,
        component(&r.venue)?,
        component(&r.scheme_name)?
    );
    writeln!(yaml, "title: {}\nscheme_name: {}\nauthors: {}\nyear: {}\nvenue: {}\nalphaxiv_url: {}\ndomain_tags: {}\ncore_problem_type: {}\nhas_code: {code}\nstatus: 待精读",
        serde_json::to_string(&r.title)?, serde_json::to_string(&r.scheme_name)?, serde_json::to_string(&r.authors)?, r.year,
        serde_json::to_string(&r.venue)?, serde_json::to_string(&r.alphaxiv_url)?, serde_json::to_string(&r.domain_tags)?, serde_json::to_string(&r.core_problem_type)?).unwrap();
    if r.doi_confirmed {
        if !r.doi.starts_with("10.")
            || !r
                .doi
                .split_once('/')
                .is_some_and(|(_, suffix)| !suffix.is_empty())
            || r.doi.chars().any(char::is_whitespace)
        {
            return Err(invalid(rd_core::tr!(
                "Verify the DOI. Leave it unchecked if unconfirmed.",
                "请核对 DOI，未确认时不要勾选"
            )));
        }
        writeln!(yaml, "doi: {}", serde_json::to_string(&r.doi)?).unwrap();
    }
    Ok(file)
}

fn marker(keys: &BTreeMap<Revision, String>, e: &Evidence) -> Result<String> {
    let a = match &e.source {
        Source::Pdf { sha, page, boxes } => PortableAnchor::Pdf {
            key: keys
                .get(sha)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .ok_or_else(|| {
                    invalid(rd_core::tr!(
                        "Select or enter the citation key for this PDF.",
                        "请为这份 PDF 选择或填写对应的文献引用键"
                    ))
                })?,
            sha: *sha,
            page: *page,
            boxes: boxes.clone(),
        },
        Source::Run {
            id,
            stream,
            sha,
            lines,
        } => {
            if !e.verified {
                return Err(DeskError::Denied(
                    rd_core::tr!(
                        "Verify the corresponding log lines in Experiments first.",
                        "请先在实验页核验日志对应行"
                    )
                    .into(),
                ));
            }
            PortableAnchor::Run {
                id: *id,
                stream: stream.clone(),
                sha: *sha,
                lines: *lines,
            }
        }
        Source::Text { file, sha, lines } => PortableAnchor::Text {
            name: file
                .path
                .as_path()
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| {
                    invalid(rd_core::tr!("Invalid source file name.", "来源文件名无效"))
                })?
                .to_owned(),
            sha: *sha,
            lines: *lines,
        },
    };
    try_encode_marker(&a)
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[-+]?\d+(?:\.\d+)?(?:[Ee][-+]?\d+)?%?").expect("number expression")
});
static REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[S([0-9]+)\]").expect("evidence reference"));

fn annotated(text: &str, sources: &[Evidence], markers: &[String]) -> Result<String> {
    render_paragraphs(text, false, |n| {
        let e = sources.get(n - 1).ok_or_else(|| {
            invalid(rd_core::tr!(
                "The source number in the text is not in this draft. Select the source again.",
                "正文中的来源编号不在这份草稿内，请重新选择出处"
            ))
        })?;
        Ok((e, Cow::Borrowed(markers[n - 1].as_str())))
    })
    .map(|(body, _)| body)
}

// Both create-only notes and chapter proposals ground each number in this paragraph's citations.
fn render_paragraphs<'a>(
    text: &str,
    remove_tokens: bool,
    resolve: impl Fn(usize) -> Result<(&'a Evidence, Cow<'a, str>)>,
) -> Result<(String, Vec<String>)> {
    if crate::provenance::protected(text) || text.contains('\0') {
        return Err(invalid(rd_core::tr!(
            "Use the source picker instead of embedding ResearchDesk markers in the text.",
            "请用来源选择器加入出处，不要在正文中嵌入工作台标记"
        )));
    }
    let mut out = String::new();
    let mut generated = Vec::new();
    for paragraph in text.trim().split("\n\n") {
        let mut refs = BTreeMap::new();
        for cap in REF.captures_iter(paragraph) {
            let n = cap[1]
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| invalid(rd_core::tr!("The source number in the text is not in this draft. Select the source again.", "正文中的来源编号不在这份草稿内，请重新选择出处")))?;
            if let std::collections::btree_map::Entry::Vacant(entry) = refs.entry(n) {
                entry.insert(resolve(n)?);
            }
        }
        let clean = REF.replace_all(paragraph, "");
        if remove_tokens && crate::provenance::protected(&clean) {
            return Err(invalid(rd_core::tr!("Source markers remain after removing source numbers. Use the source picker instead.", "移除来源编号后正文含出处标记，请改用来源选择器")));
        }
        let unsupported = NUMBER.find_iter(&clean).any(|number| {
            !refs.values().any(|(s, _)| {
                s.verified
                    && matches!(s.source, Source::Pdf { .. } | Source::Run { .. })
                    && NUMBER
                        .find_iter(&s.excerpt)
                        .any(|n| n.as_str() == number.as_str())
            })
        });
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        if unsupported && !paragraph.starts_with("[未验证]") {
            out.push_str("[未验证] ");
        }
        out.push_str(if remove_tokens {
            clean.trim_end()
        } else {
            paragraph
        });
        for (_, mark) in refs.into_values() {
            out.push('\n');
            out.push_str(&mark);
            if remove_tokens {
                // Authorize only records emitted by the evidence encoder, never parsed prose.
                generated.push(mark.into_owned());
            }
        }
    }
    Ok((out, generated))
}

/// Render an authorized chapter proposal using issued source numbers, then splice only its
/// selected lines. Model text can never directly construct a Markdown or TeX source record.
pub fn chapter_change(
    doc: &Document,
    context: &crate::Context,
    answer: &crate::Answer,
    pdf_keys: &BTreeMap<Revision, String>,
) -> Result<Change> {
    let (chapter, body, part) = match &answer.action {
        Some(crate::Action::Draft { chapter, body }) => (chapter, body, None),
        Some(crate::Action::Replace {
            file,
            base,
            original,
            replacement,
        }) => {
            if doc.revision != Some(*base) || original.trim().is_empty() {
                return Err(invalid(rd_core::tr!(
                    "Recheck the original chapter and base version.",
                    "请重新核实原始章节和基准版本"
                )));
            }
            (file, replacement, Some(original.as_str()))
        }
        _ => {
            return Err(invalid(rd_core::tr!(
                "This is not a chapter proposal.",
                "不是章节提案"
            )))
        }
    };
    let target = context.get(chapter)?;
    let Source::Text { file, sha, lines } = &target.evidence.source else {
        return Err(invalid(rd_core::tr!(
            "No chapter passage selected.",
            "缺少章节选区"
        )));
    };
    let tex = file
        .path
        .as_path()
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"));
    if doc.file != *file
        || doc.revision != Some(*sha)
        || target.truncated
        || target.origin != crate::Origin::Editable
        || !answer.sources.contains(chapter)
        || !target.is_chapter()
    {
        return Err(DeskError::Conflict(
            rd_core::tr!(
                "The chapter version or approved selection changed. Submit a new proposal.",
                "章节版本或授权选区已变化，请重新提案"
            )
            .into(),
        ));
    }
    let (content, generated) = render_paragraphs(body, true, |n| {
        let token = format!("S{n}");
        if &token == chapter || !answer.sources.contains(&token) {
            return Err(invalid(rd_core::tr!(
                "The chapter itself cannot support new conclusions. Check the source numbers.",
                "章节本身不能作为新增结论的依据，请核对来源编号"
            )));
        }
        let e = &context.get(&token)?.evidence;
        let canonical = marker(pdf_keys, e)?;
        let mark = if tex {
            let payload = canonical
                .strip_prefix("<!-- ")
                .and_then(|s| s.strip_suffix(" -->"))
                .ok_or_else(|| {
                    invalid(rd_core::tr!(
                        "Could not generate a TeX source marker.",
                        "无法生成 TeX 出处"
                    ))
                })?;
            format!("% {payload}")
        } else {
            canonical
        };
        Ok((e, Cow::Owned(mark)))
    })?;
    let original = part.unwrap_or(&target.evidence.excerpt);
    if !target.evidence.excerpt.contains(original) {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "The replacement extends beyond the chapter selection.",
                "替换片段超出所选章节范围"
            )
            .into(),
        ));
    }
    change_range(doc, *lines, original, &content, &generated)
}

fn report_body(
    input: &NoteInput,
    sources: &[Evidence],
    markers: &[String],
    body: &str,
) -> Result<String> {
    let r = &input.report;
    let community = match &r.community {
        Community::Unchecked => "[未验证]".to_owned(),
        Community::NoDiscussion => "暂无有效社区讨论".to_owned(),
        Community::Discussion(s) if !s.trim().is_empty() => annotated(s, sources, markers)?,
        Community::Discussion(_) => {
            return Err(invalid(rd_core::tr!(
                "Enter the community discussion you reviewed or select Not checked.",
                "请填写已查阅的社区讨论，或选择未查阅"
            )))
        }
    };
    let mut text = format!(
        "# {}\n\n## 0. 速览与 alphaxiv 社区视角\n\n{body}\n\n社区视角：{community}\n",
        r.title
    );
    let headings = [
        "问题背景与直观场景",
        "从一般解法到作者思路的演进推导",
        "方案完整细节与端到端流程",
        "实验设置与核心结果图解",
        "临界分析与科研启发",
    ];
    let mut fields = Vec::new();
    for (i, (heading, section)) in headings.iter().zip(&r.sections).enumerate() {
        let part = if section.trim().is_empty() {
            "[未验证]".into()
        } else {
            annotated(section, sources, markers)?
        };
        writeln!(text, "\n## {}. {heading}\n\n{part}", i + 1).unwrap();
        if i == 3 {
            let figure = if r.figure.trim().is_empty() {
                "原文 Fig./Table 编号 [未验证]"
            } else {
                r.figure.trim()
            };
            writeln!(text, "\n未取图 · {figure}").unwrap();
        }
        fields.push(part);
    }
    writeln!(text, "\n## 6. VikingDB 多视角检索摘要区\n\n- 身份与出处：{}，{}，{}\n- 核心问题画像：{}\n- 核心方案与创新点：{}\n- 适用场景与工程边界：{}\n- 关键实验结论：{}", r.scheme_name, r.venue, r.year, r.core_problem_type, fields[2], fields[4], fields[3]).unwrap();
    Ok(text)
}

/// Generate an exact create-only change. Missing inputs stay in the caller's private draft.
pub fn draft_note(input: &NoteInput, sources: &[Evidence]) -> Result<Change> {
    if input.project.trim().is_empty() || input.body.trim().is_empty() {
        return Err(invalid(rd_core::tr!(
            "Select a project and enter the note text first.",
            "请先选择课题并填写正文"
        )));
    }
    let markers = sources
        .iter()
        .map(|s| marker(&input.pdf_keys, s))
        .collect::<Result<Vec<_>>>()?;
    let mut links = Vec::new();
    for value in &input.links {
        let name = value.strip_suffix(".md").unwrap_or(value);
        links.push(format!("[[{}]]", component(name)?));
    }
    let mut yaml = String::from("---\n");
    let path = if input.kind == NoteKind::Report {
        report_header(input, &mut yaml)?
    } else {
        let name = component(input.name.strip_suffix(".md").unwrap_or(&input.name))?;
        if !chinese(name) {
            return Err(invalid(rd_core::tr!(
                "Confirm a file name containing Chinese characters.",
                "请确认含中文的文件名"
            )));
        }
        let (folder, kind, status) = match input.kind {
            NoteKind::Concept => ("研究概念".to_owned(), "concept", "draft"),
            NoteKind::Idea => ("研究想法".to_owned(), "idea", "raw"),
            NoteKind::Experiment => ("实验与基准".to_owned(), "experiment-design", "proposed"),
            NoteKind::Chapter => (
                format!("论文写作/{}", component(&input.project)?),
                "writing",
                "draft",
            ),
            NoteKind::Report => unreachable!(),
        };
        writeln!(yaml, "type: {kind}\nstatus: {status}").unwrap();
        if matches!(input.kind, NoteKind::Idea | NoteKind::Experiment) {
            writeln!(
                yaml,
                "hypothesis: {}\nnext_action: {}",
                serde_json::to_string(&input.body)?,
                serde_json::to_string(&input.next_action)?
            )
            .unwrap();
        }
        writeln!(
            yaml,
            "evidence: {}\ntags: {}",
            serde_json::to_string(&links)?,
            serde_json::to_string(&input.tags)?
        )
        .unwrap();
        format!("{folder}/{name}.md")
    };
    writeln!(
        yaml,
        "project: {}\n---\n",
        serde_json::to_string(&input.project)?
    )
    .unwrap();
    let body = annotated(&input.body, sources, &markers)?;
    if input.kind == NoteKind::Report {
        yaml.push_str(&report_body(input, sources, &markers, &body)?);
    } else {
        writeln!(yaml, "# {}\n", input.name.trim_end_matches(".md")).unwrap();
        if !body.starts_with("[推断]") {
            yaml.push_str("[推断] ");
        }
        writeln!(yaml, "{body}").unwrap();
        if !input.next_action.trim().is_empty() {
            writeln!(
                yaml,
                "\n## 下一步与判据\n\n{}",
                annotated(&input.next_action, sources, &markers)?
            )
            .unwrap();
        }
    }
    if !links.is_empty() {
        writeln!(yaml, "\n关联：{}", links.join("、")).unwrap();
    }
    for (i, m) in markers.iter().enumerate() {
        if !yaml.contains(m) {
            writeln!(yaml, "\n来源 [S{}]\n{m}", i + 1).unwrap();
        }
    }
    Ok(Change {
        file: FileRef {
            root: input.vault,
            path: RelPath::new(path)?,
        },
        before: None,
        after: yaml,
    })
}
