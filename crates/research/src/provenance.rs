//! Inspect source records on complete, immutable documents before trimming excerpts or merging edits.
use rd_core::{parse_marker, DeskError, PortableAnchor, Result, Source};

pub(crate) fn protected(line: &str) -> bool {
    line.contains("<!-- rd:") || line.contains("% rd:") || line.contains("rd:v")
}

/// A note can repeat a result in its overview, frontmatter and summary, while only one paragraph
/// carries the marker. Track the document's run dependencies conservatively, never their log text.
/// An unrecognized record cannot be treated as authorization for original-text-only disclosure.
pub(crate) fn run_links(text: &str) -> Option<Vec<Source>> {
    let mut runs = Vec::new();
    for line in text.lines().filter(|line| protected(line)) {
        let anchor = parse_marker(line.trim_start_matches('\u{feff}')).ok()?;
        if let PortableAnchor::Run {
            id,
            stream,
            sha,
            lines,
        } = anchor
        {
            let source = Source::Run {
                id,
                stream,
                sha,
                lines,
            };
            if !runs.contains(&source) {
                runs.push(source);
            }
        }
    }
    Some(runs)
}

fn records(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|s| protected(s))
}

fn denied() -> DeskError {
    DeskError::Denied(rd_core::tr!("Text edits cannot change, split or join source markers. Relink them in the source picker.", "普通正文改动不能修改、拆分或拼接出处标记；请在来源选择器中重新绑定").into())
}

fn includes_in_order(available: &str, required: &str) -> bool {
    let mut remaining = records(available);
    records(required).all(|needed| remaining.any(|record| record == needed))
}

/// The line-hunk merge must retain all original records, but may omit generated records
/// from rejected hunks. Order and multiplicity must be consistent with the validated proposal.
pub fn validate_markers(before: &str, proposal: &str, merged: &str) -> Result<()> {
    if includes_in_order(merged, before) && includes_in_order(proposal, merged) {
        Ok(())
    } else {
        Err(denied())
    }
}

/// Any overlap with an existing marker line is forbidden, even a one-character numeric edit.
/// A generated chapter may add only records constructed by our own annotation writer.
pub(crate) fn splice(
    doc: &str,
    start: usize,
    end: usize,
    replacement: &str,
    generated: &[String],
) -> Result<String> {
    let mut offset = 0;
    for line in doc.split_inclusive('\n') {
        let next = offset + line.len();
        if start < next && end > offset && protected(line) {
            return Err(denied());
        }
        offset = next;
        if offset >= end {
            break;
        }
    }
    let prefix = &doc[..start];
    let suffix = &doc[end..];
    let mut text = String::with_capacity(prefix.len() + replacement.len() + suffix.len());
    text.push_str(prefix);
    text.push_str(replacement);
    text.push_str(suffix);
    if !records(prefix)
        .chain(generated.iter().map(String::as_str))
        .chain(records(suffix))
        .eq(records(&text))
    {
        return Err(denied());
    }
    Ok(text)
}
