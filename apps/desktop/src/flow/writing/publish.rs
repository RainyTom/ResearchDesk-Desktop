//! Outbound manuscript actions. Only the shell may approve a file launch or send a request.
use super::{allowed_path, source_key, Opened, Owners};
use crate::{
    desk::{Desk, Intent},
    flow::{
        research::{Range, Sources},
        tools::ToolTarget,
    },
};
use rd_core::*;
use rd_writing::Mode;

pub(crate) fn clipboard_text(
    cx: &Desk,
    msg: &Intent,
    owners: &Owners,
    mode: Mode,
) -> Result<String> {
    match msg {
        Intent::InsertCitation(id) => {
            let paper = cx.papers.iter().find(|p| p.id == *id).ok_or_else(|| {
                DeskError::Missing(tr!("Citation key not found.", "未找到文献引用键。 ").into())
            })?;
            rd_writing::insert_citation(&paper.key, mode)
        }
        Intent::InsertEvidence(item) => {
            rd_writing::evidence_paragraph(item, source_key(cx, owners, &item.source), mode)
        }
        _ => Err(DeskError::Invalid(
            tr!("Select a citation or evidence.", "请选择引文或证据。").into(),
        )),
    }
}

fn version(opened: &Opened) -> Result<Revision> {
    opened.document.revision.ok_or_else(|| {
        DeskError::Missing(tr!("Select a saved file.", "请选择已保存的文件。").into())
    })
}

pub(crate) fn handoff(cx: &mut Desk, opened: &Opened) -> Result<()> {
    let file = &opened.document.file;
    let sha = version(opened)?;
    match allowed_path(cx, file)? {
        Mode::Markdown => cx.handoff_note(file.clone(), sha),
        Mode::Latex => {
            let mut scope = cx.scope();
            scope.revisions.push((file.clone(), sha));
            cx.handoff(
                ToolTarget::CodeLocation {
                    file: file.clone(),
                    sha,
                    lines: opened.jump.unwrap_or(LineSpan { start: 1, end: 1 }),
                },
                scope,
            );
        }
    }
    Ok(())
}

/// Local list membership does not grant AI access. Use the chat's own read-only selector.
pub(crate) fn support(cx: &Desk, opened: &Opened) -> Result<Evidence> {
    allowed_path(cx, &opened.document.file)?;
    let mut range = Range::new(opened.document.file.clone());
    if let Some(lines) = opened.jump {
        range.start = lines.start;
        range.end = lines.end;
    }
    let (doc, item) = Sources::from_desk(cx).selection(&range)?;
    if doc.revision != Some(version(opened)?) {
        return Err(DeskError::Conflict(
            tr!(
                "File changed. Refresh before asking.",
                "文件已变更，请刷新后再提问。"
            )
            .into(),
        ));
    }
    if item.excerpt.trim().is_empty() {
        return Err(DeskError::Missing(
            tr!("No text to attach.", "没有可附加的文本。").into(),
        ));
    }
    Ok(item)
}
