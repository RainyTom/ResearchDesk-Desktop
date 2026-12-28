use super::{Projection, apply};
use crate::{
    Mode, assets,
    markers::{covered, markdown, protected, scan_visible},
    preview::{LineMap, WIKI},
};
use pulldown_cmark::{Event, Tag};
use rd_core::{Document, FileRef};
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

fn image(
    ctx: &mut Projection<'_>,
    file: &FileRef,
    line: u32,
    path: &str,
    label: &str,
    width: Option<u32>,
) -> String {
    match ctx.stage_figure(file, path) {
        Ok(name) => {
            let size = width
                .map(|w| format!("{{width={w}px}}"))
                .unwrap_or_default();
            let alt = label.replace(['[', ']', '\n', '\r'], " ");
            format!("![{alt}]({name}){size}")
        }
        Err(error) => {
            ctx.issue(file, line, rd_core::trf!("Figure {path}: {error}", "图件 {path}：{error}"));
            "（图件待关联）".to_owned()
        }
    }
}

fn wiki_link(ctx: &Projection<'_>, raw: &str) -> String {
    let (target, label) = raw.split_once('|').unwrap_or((raw, raw));
    let name = target
        .split('#')
        .next()
        .unwrap_or_default()
        .trim_end_matches(".md");
    let mut matches = ctx
        .manuscript
        .chapters
        .iter()
        .enumerate()
        .filter(|(_, file)| {
            let path = file.path.as_path().with_extension("");
            path.ends_with(name)
        });
    let label = label.replace(['[', ']'], "");
    if let Some((index, _)) = matches.next()
        && matches.next().is_none()
    {
        format!("[{label}](#chapter-{})", index + 1)
    } else {
        label
    }
}

fn merge(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    ranges.dedup_by(|next, old| {
        if next.start <= old.end {
            old.end = old.end.max(next.end);
            true
        } else {
            false
        }
    });
}

fn chapter(ctx: &mut Projection<'_>, doc: &Document) -> String {
    static CITATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)(?:^|[^\p{L}\p{N}_\\])@([A-Za-z0-9_][A-Za-z0-9_:.+/\-]*)").unwrap()
    });
    let text = doc.text.as_str();
    let lines = LineMap::new(text);
    let mut ignored = protected(text, Mode::Markdown);
    let scan = scan_visible(text, Mode::Markdown, &ignored);
    let mut edits = Vec::new();
    for mark in scan.markers {
        if ctx.marker(&doc.file, &mark) {
            edits.push((mark.range, String::new()));
        }
    }
    for line in scan.issues {
        ctx.issue(&doc.file, line, rd_core::tr!("The source marker is damaged or uses an unknown version. It was kept in the draft.", "未知版本或受损的出处标记，已保留在草稿中"));
    }
    for (event, span) in markdown(text) {
        match event {
            Event::Start(Tag::MetadataBlock(_)) => edits.push((span, String::new())),
            Event::Start(Tag::Image { dest_url, .. }) => {
                let label = text[span.clone()]
                    .strip_prefix("![")
                    .and_then(|s| s.split_once(']'))
                    .map_or("", |(s, _)| s);
                let (alt, width) = assets::split_size(label);
                let new = image(
                    ctx,
                    &doc.file,
                    lines.line(span.start),
                    &dest_url,
                    alt,
                    width,
                );
                ignored.push(span.clone());
                edits.push((span, new));
            }
            Event::Start(Tag::Link { .. }) => ignored.push(span),
            Event::Html(_) | Event::InlineHtml(_) => {
                let raw = text[span.clone()].trim();
                if !raw.starts_with("<!-- rd:") {
                    edits.push((span.clone(), String::new()));
                }
                ignored.push(span);
            }
            _ => {}
        }
    }
    merge(&mut ignored);
    let mut wiki = Vec::new();
    for capture in WIKI.captures_iter(text) {
        let span = capture.get(0).unwrap().range();
        if covered(&ignored, span.start) {
            continue;
        }
        let replacement = if &capture[1] == "!" {
            let (path, width) = assets::split_size(&capture[2]);
            image(ctx, &doc.file, lines.line(span.start), path, "", width)
        } else {
            wiki_link(ctx, &capture[2])
        };
        wiki.push(span.clone());
        edits.push((span, replacement));
    }
    for cap in CITATION.captures_iter(text) {
        let item = cap.get(1).unwrap();
        if covered(&ignored, item.start()) || covered(&wiki, item.start()) {
            continue;
        }
        ctx.cite(
            item.as_str().trim_end_matches(['.', ':']),
            &doc.file,
            lines.line(item.start()),
        );
    }
    apply(text, edits)
}

pub(super) fn combine(ctx: &mut Projection<'_>, docs: &[Document]) -> String {
    let mut body = String::new();
    for (i, doc) in docs.iter().enumerate() {
        if i > 0 {
            body.push_str("\n\n");
        }
        body.push_str(&format!("[]{{#chapter-{}}}\n\n", i + 1));
        body.push_str(&chapter(ctx, doc));
    }
    body
}
