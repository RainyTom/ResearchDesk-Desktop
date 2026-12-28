use crate::{
    assets,
    markers::{covered, markdown, protected},
    Mode,
};
use image::RgbaImage;
use pulldown_cmark::{Event, Tag, TagEnd};
use rd_core::FileRef;
use rd_platform::Roots;
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};

/// A locally rendered block whose source can be reached by clicking its one-based line number.
pub struct PreviewBlock {
    pub line: u32,
    pub kind: PreviewKind,
}

/// Plain style information and owned straight-alpha pixels. No HTML or URLs are executed.
pub enum PreviewKind {
    Heading(String),
    Text(String),
    Code(String),
    Image(RgbaImage, Option<u32>),
    Problem(String),
}

pub(crate) static WIKI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(!?)\[\[([^\[\]\r\n]+)\]\]").unwrap());

pub(crate) struct LineMap(Vec<usize>);
impl LineMap {
    pub fn new(text: &str) -> Self {
        Self(text.match_indices('\n').map(|(i, _)| i).collect())
    }
    pub fn line(&self, pos: usize) -> u32 {
        self.0.partition_point(|i| *i < pos) as u32 + 1
    }
}

/// Heading text and one-based source positions; examples inside code blocks are ignored.
pub fn outline(text: &str, mode: Mode) -> Vec<(u32, String)> {
    let lines = LineMap::new(text);
    if mode == Mode::Markdown {
        return markdown(text)
            .filter_map(|(event, span)| match event {
                Event::Start(Tag::Heading { .. }) => Some((
                    lines.line(span.start),
                    text[span]
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .trim_matches([' ', '#'])
                        .to_owned(),
                )),
                _ => None,
            })
            .collect();
    }
    static SECTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\s*\\(?:chapter|(?:sub){0,2}section|title)\*?\{([^}\n]*)\}").unwrap()
    });
    let ignored = protected(text, mode);
    SECTION
        .captures_iter(text)
        .filter_map(|caps| {
            let title = caps.get(1)?;
            (!covered(&ignored, title.start()))
                .then(|| (lines.line(title.start()), title.as_str().to_owned()))
        })
        .collect()
}

fn expand_wiki(text: &str) -> Cow<'_, str> {
    if !text.contains("[[") {
        return Cow::Borrowed(text);
    }
    let ignored = protected(text, Mode::Markdown);
    WIKI.replace_all(text, |caps: &regex::Captures<'_>| {
        if covered(&ignored, caps.get(0).unwrap().start()) {
            return caps[0].to_owned();
        }
        if &caps[1] == "!" {
            let (path, size) = assets::split_size(&caps[2]);
            let size = size.map(|w| format!("|{w}")).unwrap_or_default();
            rd_core::trf!(
                "![Figure{size}](<{}>)",
                "![图件{size}](<{}>)",
                path.replace(['<', '>'], "")
            )
        } else {
            caps[2]
                .split('|')
                .next_back()
                .unwrap_or_default()
                .to_owned()
        }
    })
}

/// Build an offline preview on a blocking worker. Math remains literal until typesetting.
pub fn preview_document(
    roots: &Roots,
    file: &FileRef,
    text: &str,
    mode: Mode,
) -> Vec<PreviewBlock> {
    if mode == Mode::Latex {
        return vec![PreviewBlock {
            line: 1,
            kind: PreviewKind::Code(text.to_owned()),
        }];
    }
    let text = expand_wiki(text);
    let lines = LineMap::new(&text);
    let mut result = Vec::new();
    let mut paragraph = String::new();
    let mut first = 1;
    let mut in_heading = false;
    let mut in_code = false;
    let mut skip = false;
    let flush =
        |out: &mut Vec<PreviewBlock>, buffer: &mut String, line: u32, heading: bool, code: bool| {
            if buffer.trim().is_empty() {
                buffer.clear();
                return;
            }
            let content = std::mem::take(buffer);
            let kind = if heading {
                PreviewKind::Heading(content)
            } else if code {
                PreviewKind::Code(content)
            } else {
                PreviewKind::Text(content)
            };
            out.push(PreviewBlock { line, kind });
        };
    for (event, span) in markdown(&text) {
        let line = lines.line(span.start);
        if paragraph.is_empty() {
            first = line;
        }
        match event {
            Event::Start(Tag::MetadataBlock(_)) => skip = true,
            Event::End(TagEnd::MetadataBlock(_) | TagEnd::Image) => skip = false,
            _ if skip => continue,
            Event::Start(Tag::Heading { .. }) => in_heading = true,
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::Start(Tag::Item) => paragraph.push_str("• "),
            Event::Start(Tag::Image { dest_url, .. }) => {
                flush(&mut result, &mut paragraph, first, in_heading, in_code);
                let label = text[span].split(']').next().unwrap_or_default();
                let (_, width) = assets::split_size(label);
                let kind = match assets::figure_ref(file, &dest_url)
                    .and_then(|img| assets::load(roots, &img))
                {
                    Ok((_, pixels)) => PreviewKind::Image(pixels, width),
                    Err(err) => PreviewKind::Problem(err.to_string()),
                };
                result.push(PreviewBlock { line, kind });
                skip = true;
            }
            Event::End(
                TagEnd::Heading(_)
                | TagEnd::Paragraph
                | TagEnd::CodeBlock
                | TagEnd::Item
                | TagEnd::TableRow,
            ) => {
                flush(&mut result, &mut paragraph, first, in_heading, in_code);
                in_heading = false;
                in_code = false;
            }
            Event::End(TagEnd::TableCell) => paragraph.push_str("    "),
            Event::Text(s) | Event::Code(s) => paragraph.push_str(&s),
            Event::InlineMath(_) | Event::DisplayMath(_) => paragraph.push_str(&text[span]),
            Event::HardBreak | Event::SoftBreak => paragraph.push('\n'),
            _ => {}
        }
    }
    flush(&mut result, &mut paragraph, first, in_heading, in_code);
    result
}
