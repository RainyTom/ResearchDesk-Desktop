use super::{apply, Projection};
use crate::{
    assets,
    markers::{covered, protected, scan_visible, tex_comment},
    preview::LineMap,
    Mode,
};
use rd_core::{DeskError, Document, FileRef, Result};
use regex::Regex;
use std::{collections::BTreeSet, path::Path, sync::LazyLock};

pub(super) fn relative(main: &FileRef, file: &FileRef) -> Result<String> {
    let dir = main.path.as_path().parent().unwrap_or(Path::new(""));
    let path = file.path.as_path().strip_prefix(dir).map_err(|_| {
        DeskError::Denied(rd_core::trf!(
            "{} is outside the main file’s folder. Select the typesetting dependency again.",
            "{} 不在主文件目录内，请重新选择排版依赖",
            file.path
        ))
    })?;
    if path.as_os_str().is_empty() || file.root != main.root {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Invalid relative path for a typesetting dependency.",
                "排版依赖的相对位置无效"
            )
            .into(),
        ));
    }
    Ok(path.to_string_lossy().replace('\\', "/"))
}

fn with_comments(
    text: &str,
    mut ranges: Vec<std::ops::Range<usize>>,
) -> Vec<std::ops::Range<usize>> {
    let mut start = 0;
    let mut comments = Vec::new();
    for line in text.split_inclusive('\n') {
        let mut pos = 0;
        while let Some(offset) = tex_comment(&line[pos..]) {
            pos += offset;
            if !covered(&ranges, start + pos) {
                comments.push(start + pos..start + line.len());
                break;
            }
            pos += 1;
        }
        start += line.len();
    }
    ranges.extend(comments);
    ranges.sort_unstable_by_key(|r| r.start);
    ranges
}

fn active(text: &str, ranges: &[std::ops::Range<usize>], pos: usize) -> bool {
    !covered(ranges, pos)
        && text.as_bytes()[..pos]
            .iter()
            .rev()
            .take_while(|b| **b == b'\\')
            .count()
            % 2
            == 0
}

#[derive(Default)]
struct Boundaries {
    begin: Option<usize>,
    end: Option<usize>,
    style: Option<usize>,
    database: Option<usize>,
}

fn boundaries(text: &str) -> Boundaries {
    static BOUNDARY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(begin|end|bibliographystyle|bibliography)\s*\{([^{}]*)\}").unwrap()
    });
    let ignore = with_comments(text, protected(text, Mode::Latex));
    let mut result = Boundaries::default();
    for caps in BOUNDARY.captures_iter(text) {
        let pos = caps.get(0).unwrap().start();
        if !active(text, &ignore, pos) {
            continue;
        }
        match (&caps[1], caps[2].trim()) {
            ("begin", "document") => result.begin = Some(pos),
            ("end", "document") if result.begin.is_some() => {
                result.end = Some(pos);
                break;
            }
            ("bibliography", _) => result.database = Some(pos),
            ("bibliographystyle", _) => result.style = Some(pos),
            _ => {}
        }
    }
    result
}

fn clean(
    ctx: &mut Projection<'_>,
    doc: &Document,
    main: &FileRef,
    linked: &mut BTreeSet<FileRef>,
) -> String {
    static CMD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(cite[a-zA-Z]*|nocite|input|include|includegraphics|bibliography)\*?(?:\s*\[[^\]]*\]){0,2}\s*\{([^{}]*)\}").unwrap()
    });
    let text = doc.text.as_str();
    let ignore = protected(text, Mode::Latex);
    let scan = scan_visible(text, Mode::Latex, &ignore);
    let mut edits = Vec::new();
    for marker in scan.markers {
        if ctx.marker(&doc.file, &marker) {
            edits.push((marker.range, String::new()));
        }
    }
    for line in scan.issues {
        ctx.issue(&doc.file, line, rd_core::tr!("The source marker is damaged or uses an unknown version. It was kept in the draft.", "未知版本或损坏的出处标记，已保留在草稿中"));
    }
    let ignore = with_comments(text, ignore);
    let lines = LineMap::new(text);
    let parent = main.path.as_path().parent().unwrap_or(Path::new(""));
    for caps in CMD.captures_iter(text) {
        let pos = caps.get(0).unwrap().start();
        if !active(text, &ignore, pos) {
            continue;
        }
        let line = lines.line(pos);
        let arg = caps.get(2).unwrap();
        let raw = arg.as_str().trim();
        match &caps[1] {
            "includegraphics" => match ctx.stage_figure(&doc.file, raw) {
                Ok(name) => edits.push((arg.range(), name)),
                Err(err) => ctx.issue(
                    &doc.file,
                    line,
                    rd_core::trf!("Figure {raw}: {err}", "图件 {raw}：{err}"),
                ),
            },
            "input" | "include" => {
                let target = if raw.ends_with(".tex") {
                    raw.to_owned()
                } else {
                    format!("{raw}.tex")
                };
                let dep = assets::resolve_relative(parent, &target).map(|path| FileRef {
                    root: main.root,
                    path,
                });
                match dep {
                    Ok(file) if file != *main && ctx.manuscript.chapters.contains(&file) => {
                        linked.insert(file);
                    }
                    _ => ctx.issue(
                        &doc.file,
                        line,
                        rd_core::trf!(
                            "Add the TeX dependency explicitly: {target}",
                            "请明确加入 TeX 依赖：{target}"
                        ),
                    ),
                }
            }
            "bibliography" => {
                for db in raw.split(',').map(str::trim) {
                    let name = db.trim_end_matches(".bib");
                    if name != "references"
                        && !ctx.manuscript.dependencies.iter().any(|file| {
                            relative(main, file).is_ok_and(|p| p == format!("{name}.bib"))
                        })
                    {
                        ctx.issue(
                            &doc.file,
                            line,
                            rd_core::trf!("Add the original bibliography {name}.bib to avoid conflicts with Library citation keys.", "请加入原文献表 {name}.bib，避免与文献库引用键冲突"),
                        );
                    }
                }
                edits.push((arg.range(), "references".into()));
            }
            _ => {
                for key in raw.split(',').map(str::trim) {
                    if key.is_empty() || key == "*" {
                        ctx.issue(
                            &doc.file,
                            line,
                            rd_core::tr!("Specify a citation key.", "请指定具体引文键"),
                        );
                    } else {
                        ctx.cite(key, &doc.file, line);
                    }
                }
            }
        }
    }
    apply(text, edits)
}

pub(super) fn combine(
    ctx: &mut Projection<'_>,
    docs: &[Document],
    main: &FileRef,
) -> Result<String> {
    let mut linked = BTreeSet::new();
    let mut entry = String::new();
    for doc in docs {
        let body = clean(ctx, doc, main, &mut linked);
        if doc.file == *main {
            entry = body;
        } else {
            ctx.output
                .write(&relative(main, &doc.file)?, body.as_bytes())?;
        }
    }
    let mut extra = String::new();
    for doc in docs {
        if doc.file == *main || linked.contains(&doc.file) {
            continue;
        }
        let path = relative(main, &doc.file)?;
        if path.contains(['{', '}', '%', '#', '$', '^', '~']) {
            ctx.issue(
                &doc.file,
                1,
                rd_core::tr!("The dependency file name contains TeX control characters. Rename it and select it again.", "依赖文件名含 TeX 控制字符，请重命名后重新选择"),
            );
        } else {
            extra.push_str(&format!("\\input{{{path}}}\n"));
        }
    }
    let mut visible = boundaries(&entry);
    if visible.begin.is_none() {
        entry = format!(
            "\\documentclass{{ctexart}}\n\\usepackage{{graphicx}}\n\\begin{{document}}\n{entry}\n\\end{{document}}\n"
        );
        visible = boundaries(&entry);
    }
    if let (Some(begin), Some(end)) = (visible.begin, visible.end) {
        let boundary = [visible.style, visible.database]
            .into_iter()
            .flatten()
            .filter(|idx| *idx > begin)
            .min()
            .unwrap_or(end);
        if !ctx.citations.is_empty() {
            if visible.style.is_none() {
                extra.push_str("\\bibliographystyle{plain}\n");
            }
            if visible.database.is_none() {
                extra.push_str("\\bibliography{references}\n");
            }
        }
        if !extra.is_empty() {
            if !entry[..boundary].ends_with('\n') {
                extra.insert(0, '\n');
            }
            entry.insert_str(boundary, &extra);
        }
    } else {
        ctx.issue(
            main,
            1,
            rd_core::tr!(
                "The main file is missing \\end{document}.",
                "主文件缺少 \\end{document}"
            ),
        );
    }
    Ok(entry)
}
