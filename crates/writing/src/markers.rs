use crate::{insert_citation, Mode};
use pulldown_cmark::{Event, Options, Parser, Tag};
use rd_core::{
    encode_marker, parse_marker, try_encode_marker, DeskError, Evidence, EvidenceId, FileRef,
    LineSpan, PortableAnchor, Result, Revision, RunId, Source, Stream,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{ops::Range, sync::LazyLock};

/// Full-line anchor with a fingerprint of its claim. The fingerprint is local, not portable trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub anchor: PortableAnchor,
    pub line: u32,
    pub paragraph: Revision,
    pub(crate) range: Range<usize>,
}

impl Marker {
    /// Prepare one explicitly confirmed, undoable remapping. The range is in UTF-8 bytes.
    /// Ambiguous, literal or edited citations require manual correction instead.
    pub fn remap(&self, text: &str, mode: Mode, new_key: &str) -> Result<(Range<usize>, String)> {
        let reject = || {
            DeskError::Conflict(
                rd_core::tr!("The paragraph or source changed, or there is no unique inline citation. Check the citation and marker manually.", "本段或出处已改变，或没有唯一的普通引文。请手动核对引用与标记").into(),
            )
        };
        let mut anchor = self.anchor.clone();
        let PortableAnchor::Pdf { key, .. } = &mut anchor else {
            return Err(reject());
        };
        let old = insert_citation(key, mode)?;
        let new = insert_citation(new_key, mode)?;
        *key = new_key.to_owned();
        try_encode_marker(&anchor)?;
        let line = text.get(self.range.clone()).ok_or_else(reject)?;
        if parse_marker(line)? != self.anchor {
            return Err(reject());
        }
        let mut prefix = text[..self.range.start].trim_end();
        while let Some((previous, last)) = prefix.rsplit_once('\n') {
            if parse_marker(last).is_err() {
                break;
            }
            prefix = previous.trim_end();
        }
        let body = prefix.rsplit_once("\n\n").map_or(prefix, |(_, p)| p).trim();
        if Revision::of(body.as_bytes()) != self.paragraph {
            return Err(reject());
        }
        let mut positions = body.match_indices(&old);
        let (index, _) = positions.next().ok_or_else(reject)?;
        let start = prefix.len() - body.len() + index;
        if positions.next().is_some() || covered(&protected(text, mode), start) {
            return Err(reject());
        }
        let mut replacement = new;
        replacement.push_str(&text[start + old.len()..self.range.start]);
        replacement.push_str(&marker_line(&anchor, mode));
        if line.ends_with('\n') {
            replacement.push('\n');
        }
        Ok((start..self.range.end, replacement))
    }

    /// A statement edited or newly imported since local review needs another check.
    pub fn needs_review(&self, reviewed: &[Self]) -> bool {
        self.paragraph == Revision::of(b"")
            || !reviewed
                .iter()
                .any(|old| old.anchor == self.anchor && old.paragraph == self.paragraph)
    }
}

/// Valid markers and one-based lines with damaged or unsupported marker candidates.
#[derive(Debug, Default)]
pub struct MarkerScan {
    pub markers: Vec<Marker>,
    pub issues: Vec<u32>,
}

/// Drop workstation-specific locations. PDF keys must come from the matched library version.
pub fn portable(source: &Source, key: Option<&str>) -> Result<PortableAnchor> {
    let anchor = match source {
        Source::Pdf { sha, page, boxes } => PortableAnchor::Pdf {
            key: key
                .ok_or_else(|| {
                    DeskError::Missing(
                        rd_core::tr!(
                            "Link a citation key to this version first.",
                            "请先为此版本关联文献引用键"
                        )
                        .into(),
                    )
                })?
                .to_owned(),
            sha: *sha,
            page: *page,
            boxes: boxes.clone(),
        },
        Source::Text { file, sha, lines } => PortableAnchor::Text {
            name: file
                .path
                .as_path()
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| {
                    DeskError::Invalid(
                        rd_core::tr!("Invalid note file name.", "笔记文件名无效").into(),
                    )
                })?
                .to_owned(),
            sha: *sha,
            lines: *lines,
        },
        Source::Run {
            id,
            stream,
            sha,
            lines,
        } => PortableAnchor::Run {
            id: *id,
            stream: stream.clone(),
            sha: *sha,
            lines: *lines,
        },
    };
    try_encode_marker(&anchor)?;
    Ok(anchor)
}

/// Format one standalone comment in the document's syntax, reusing the core codec.
pub fn marker_line(anchor: &PortableAnchor, mode: Mode) -> String {
    let line = encode_marker(anchor);
    match mode {
        Mode::Markdown => line,
        Mode::Latex => format!("% {}", &line["<!-- ".len()..line.len() - " -->".len()]),
    }
}

fn literal(text: &str, mode: Mode) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match (mode, ch) {
            (_, '\r' | '\n' | '\t') => out.push(' '),
            (Mode::Markdown, c) if "\\`*_{}[]<>!#$~|".contains(c) => {
                out.push('\\');
                out.push(c);
            }
            (Mode::Latex, '\\') => out.push_str("\\textbackslash{}"),
            (Mode::Latex, '^') => out.push_str("\\textasciicircum{}"),
            (Mode::Latex, '~') => out.push_str("\\textasciitilde{}"),
            (Mode::Latex, c) if "{}$&#%_".contains(c) => {
                out.push('\\');
                out.push(c);
            }
            (_, c) if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

/// Insert a quoted excerpt, its ordinary citation when applicable, and an exact locator.
pub fn evidence_paragraph(evidence: &Evidence, key: Option<&str>, mode: Mode) -> Result<String> {
    if matches!(&evidence.source, Source::Run { .. }) && !evidence.verified {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Verify the original log in Experiments before citing a metric.",
                "请在实验页核对原始日志后再引用指标"
            )
            .into(),
        ));
    }
    if evidence.excerpt.trim().is_empty() {
        return Err(DeskError::Missing(
            rd_core::tr!("Select the original text to cite.", "请选中要引用的原文").into(),
        ));
    }
    let anchor = portable(&evidence.source, key)?;
    let cite = if let PortableAnchor::Pdf { key, .. } = &anchor {
        format!(" {}", insert_citation(key, mode)?)
    } else {
        String::new()
    };
    Ok(format!(
        "\n\n{}{cite}\n{}\n\n",
        literal(evidence.excerpt.trim(), mode),
        marker_line(&anchor, mode)
    ))
}

/// Candidate supplied by the trusted reader or by a fresh read of the complete source bytes.
pub enum Candidate<'a> {
    Pdf {
        sha: Revision,
        pages: u32,
    },
    Run {
        id: RunId,
        stream: &'a Stream,
        bytes: &'a [u8],
    },
    Text {
        file: &'a FileRef,
        bytes: &'a [u8],
    },
}

fn mismatch() -> DeskError {
    DeskError::Conflict(rd_core::tr!("The version, page, run ID, log stream or line number does not match. Select the original specified by the marker.", "原件版本、页码、运行标识、日志流或行号不符，请选择标记对应的原件").into())
}

fn excerpt(bytes: &[u8], sha: Revision, lines: LineSpan) -> Result<String> {
    if Revision::of(bytes) != sha || lines.start == 0 || lines.start > lines.end {
        return Err(mismatch());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| {
        DeskError::Invalid(
            rd_core::tr!("The source is not UTF-8 text.", "来源不是 UTF-8 文本").into(),
        )
    })?;
    let mut source = text
        .trim_start_matches('\u{feff}')
        .lines()
        .skip(lines.start as usize - 1);
    let mut result = String::new();
    for n in lines.start..=lines.end {
        if n != lines.start {
            result.push('\n');
        }
        result.push_str(source.next().ok_or_else(mismatch)?);
    }
    Ok(result)
}

/// Rebind without importing verification authority. All pages/lines are one-based and inclusive.
pub fn bind(anchor: &PortableAnchor, candidate: Candidate<'_>) -> Result<Evidence> {
    try_encode_marker(anchor)?;
    let (source, excerpt) = match (anchor, candidate) {
        (
            PortableAnchor::Pdf {
                sha, page, boxes, ..
            },
            Candidate::Pdf { sha: actual, pages },
        ) if *sha == actual && *page <= pages => (
            Source::Pdf {
                sha: *sha,
                page: *page,
                boxes: boxes.clone(),
            },
            String::new(),
        ),
        (
            PortableAnchor::Run {
                id,
                stream,
                sha,
                lines,
            },
            Candidate::Run {
                id: actual,
                stream: channel,
                bytes,
            },
        ) if *id == actual && stream == channel => (
            Source::Run {
                id: *id,
                stream: stream.clone(),
                sha: *sha,
                lines: *lines,
            },
            excerpt(bytes, *sha, *lines)?,
        ),
        (PortableAnchor::Text { sha, lines, .. }, Candidate::Text { file, bytes }) => (
            Source::Text {
                file: file.clone(),
                sha: *sha,
                lines: *lines,
            },
            excerpt(bytes, *sha, *lines)?,
        ),
        _ => return Err(mismatch()),
    };
    Ok(Evidence {
        id: EvidenceId::new(),
        source,
        excerpt,
        verified: false,
    })
}

pub(crate) fn markdown(text: &str) -> impl Iterator<Item = (Event<'_>, Range<usize>)> {
    Parser::new_ext(
        text,
        Options::ENABLE_TABLES | Options::ENABLE_MATH | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS,
    )
    .into_offset_iter()
}

pub(crate) fn protected(text: &str, mode: Mode) -> Vec<Range<usize>> {
    if mode == Mode::Markdown {
        return markdown(text)
            .filter_map(|(event, span)| {
                matches!(
                    event,
                    Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_))
                        | Event::Code(_)
                        | Event::InlineMath(_)
                        | Event::DisplayMath(_)
                )
                .then_some(span)
            })
            .collect();
    }
    static BEGIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\\begin\{(verbatim\*?|Verbatim|lstlisting|minted|comment)\}|\\verb\*?([^a-zA-Z\s])",
        )
        .unwrap()
    });
    let mut regions = Vec::new();
    let mut offset = 0;
    while let Some(m) = BEGIN.captures_at(text, offset) {
        let full = m.get(0).unwrap();
        let start = full.start();
        let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
        if tex_comment(&text[line_start..start]).is_some() {
            offset = full.end();
            continue;
        }
        let end = if let Some(name) = m.get(1) {
            let stop = format!("\\end{{{}}}", name.as_str());
            text[full.end()..]
                .find(&stop)
                .map_or(text.len(), |i| full.end() + i + stop.len())
        } else {
            let stop = m.get(2).unwrap().as_str();
            let tail = text[full.end()..].split('\n').next().unwrap_or_default();
            full.end() + tail.find(stop).map_or(tail.len(), |i| i + stop.len())
        };
        regions.push(start..end);
        offset = end;
    }
    regions
}

pub(crate) fn tex_comment(line: &str) -> Option<usize> {
    let mut escaped = false;
    for (index, byte) in line.bytes().enumerate() {
        if byte == b'%' && !escaped {
            return Some(index);
        }
        escaped = byte == b'\\' && !escaped;
    }
    None
}

pub(crate) fn covered(ranges: &[Range<usize>], position: usize) -> bool {
    let next = ranges.partition_point(|range| range.start <= position);
    next > 0 && ranges[next - 1].contains(&position)
}

/// Only accept whole lines outside code and front matter, preserving unknown versions for repair.
pub fn scan_markers(text: &str, mode: Mode) -> MarkerScan {
    let ranges = protected(text, mode);
    scan_visible(text, mode, &ranges)
}

pub(crate) fn scan_visible(text: &str, mode: Mode, ranges: &[Range<usize>]) -> MarkerScan {
    let mut scan = MarkerScan::default();
    let prefix = match mode {
        Mode::Markdown => "<!-- rd:",
        Mode::Latex => "% rd:",
    };
    let mut cursor = 0;
    let mut paragraph = 0..0;
    let mut boundary = true;
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line = i as u32 + 1;
        let start = cursor;
        cursor += raw.len();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            boundary = true;
            continue;
        }
        let pos = start + raw.len() - raw.trim_start().len();
        if trimmed.starts_with(prefix) && !covered(ranges, pos) {
            match parse_marker(trimmed) {
                Ok(anchor) => scan.markers.push(Marker {
                    anchor,
                    line,
                    paragraph: Revision::of(text[paragraph.clone()].trim().as_bytes()),
                    range: start..cursor,
                }),
                Err(_) => scan.issues.push(line),
            }
            boundary = true;
        } else {
            if boundary {
                paragraph.start = start;
            }
            paragraph.end = cursor;
            boundary = false;
        }
    }
    scan
}
