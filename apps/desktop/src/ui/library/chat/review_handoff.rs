//! Editable Markdown handoff from a completed library reply. Unlike the
//! evidence card, the answer stays Markdown; warned claims are listed
//! separately so citation problems survive the copy.
#[cfg(test)]
mod tests;

use super::*;
use crate::flow::library::assistant::protocol::{check_text, valid_excerpt};

fn single_line(text: &str) -> String {
    if check_text(text).is_err() {
        return tr!("[Private content withheld]", "[已隐藏敏感内容]").into();
    }
    text.chars()
        .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
        .collect()
}

fn blockquote(out: &mut String, text: &str) {
    if check_text(text).is_err() {
        out.push_str(&format!(
            "> {}\n",
            tr!("[Private content withheld]", "[已隐藏敏感内容]")
        ));
        return;
    }
    for line in text.lines() {
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
    }
}

/// Current record only when identity, frozen title and version still agree.
/// Even then its fields are mutable and are labelled current-at-export by
/// the caller — never presented as frozen research-turn evidence, because
/// a metadata correction (same title and PDF digest, new DOI) must not be
/// backdated into the turn that never saw it.
fn current<'a>(
    panel: &'a Panel,
    id: PaperId,
    sha: Option<Revision>,
    title: &str,
) -> Option<&'a Paper> {
    panel
        .rows
        .get(&id)
        .and_then(|&i| panel.catalog.papers.get(i))
        .filter(|paper| {
            paper.id == id
                && paper.meta.sha == sha
                && panel.display_titles.get(&id).unwrap_or(&paper.meta.title) == title
        })
}

pub(super) fn review_markdown(turn: &Exchange, panel: &Panel) -> String {
    let mut out = String::from("# Research review — unverified AI output\n\n");
    out.push_str(&tr!(
        "> The answer below is untrusted AI-generated text. Verify it against the cited excerpts before use. [P…] is a paper record; [E…] is excerpt text.\n\n",
        "> 以下回答是未经核实的 AI 文本，使用前请对照所引摘录核实。[P…] 为论文题录；[E…] 为摘录文字。\n\n"
    ));
    out.push_str(&tr!("## Question\n\n", "## 问题\n\n"));
    blockquote(&mut out, &turn.query);
    out.push('\n');
    out.push_str(&tr!(
        "## Answer (unverified)\n\n",
        "## 回答（未经核实）\n\n"
    ));
    out.push_str(turn.answer.trim());
    out.push_str("\n\n");

    let mut checked: Vec<usize> = Vec::new();
    for line in &turn.lines {
        for cite in &line.refs {
            if !cite.paper && !checked.contains(&cite.idx) {
                checked.push(cite.idx);
            }
        }
    }
    let warned = turn
        .lines
        .iter()
        .filter(|line| !line.warnings.is_empty())
        .count();
    out.push_str(&tr!("## Citation check\n\n", "## 引文核对\n\n"));
    out.push_str(&trf!(
        "{} excerpt citation(s) resolved this turn; {} claim(s) need review below.\n\n",
        "本轮已解析 {} 处摘录引用；以下 {} 句主张需要复核。\n\n",
        checked.len(),
        warned
    ));
    if warned == 0 {
        out.push_str(&tr!(
            "No claim-level warnings were recorded for this turn.\n\n",
            "本轮没有记录到句子级警告。\n\n"
        ));
    }
    for line in turn.lines.iter().filter(|line| !line.warnings.is_empty()) {
        blockquote(&mut out, &line.text);
        for warning in &line.warnings {
            out.push_str(&format!("- {}\n", single_line(warning)));
        }
        out.push('\n');
    }

    out.push_str(&tr!("## Papers\n\n", "## 论文\n\n"));
    if turn.papers.is_empty() {
        out.push_str(&tr!(
            "- No target papers were recorded for this turn.\n\n",
            "- 本轮没有记录目标论文。\n\n"
        ));
    }
    for (idx, (id, sha, title)) in turn.papers.iter().enumerate() {
        // Frozen for this turn: the recorded title and PDF digest only.
        out.push_str(&format!("- [P{}] {}", idx + 1, single_line(title)));
        if let Some(sha) = sha {
            out.push_str(&format!(" · PDF digest: {sha}"));
        }
        out.push('\n');
        if let Some(paper) = current(panel, *id, *sha, title) {
            let mut facts = Vec::new();
            if !paper.meta.authors.is_empty() {
                facts.push(single_line(&paper.meta.authors));
            }
            if !paper.meta.year.is_empty() {
                facts.push(single_line(&paper.meta.year));
            }
            if !paper.meta.venue.is_empty() {
                facts.push(single_line(&paper.meta.venue));
            }
            if let Some(doi) = (!paper.meta.doi.is_empty()).then_some(paper.meta.doi.as_str()) {
                facts.push(format!("DOI: {}", single_line(doi)));
            }
            if let Some(arxiv) = (!paper.meta.arxiv.is_empty()).then_some(paper.meta.arxiv.as_str())
            {
                facts.push(format!("arXiv: {}", single_line(arxiv)));
            }
            if !facts.is_empty() {
                out.push_str(&format!(
                    "  - {}: {}\n",
                    tr!(
                        "Current library record at export (mutable reference only — not research-turn evidence)",
                        "导出时当前文献库记录（仅为可变参考——不是研究轮次的证据）"
                    ),
                    facts.join(" · ")
                ));
            }
        } else {
            out.push_str(&format!(
                "  - {}\n",
                tr!(
                    "Current record unavailable or changed — identifiers omitted.",
                    "当前记录不可用或已变更——标识已省略。"
                )
            ));
        }
    }
    out.push('\n');

    out.push_str(&tr!("## Evidence excerpts\n\n", "## 证据摘录\n\n"));
    if turn.evidence.is_empty() {
        out.push_str(&tr!(
            "- No evidence excerpts this turn.\n\n",
            "- 本轮没有证据摘录。\n\n"
        ));
    }
    for (idx, passage) in turn.evidence.iter().enumerate() {
        out.push_str(&format!("### {}\n\n", excerpt_label(idx, passage)));
        match &passage.source {
            Source::Pdf { sha, page, .. } => {
                match turn
                    .papers
                    .iter()
                    .position(|(id, _, _)| Some(*id) == passage.paper)
                {
                    Some(i) => out.push_str(&trf!(
                        "- Paper: [P{n}] · PDF digest: {sha} · p. {page}\n",
                        "- 论文：[P{n}] · PDF 摘要：{sha} · 第 {page} 页\n",
                        n = i + 1
                    )),
                    None => out.push_str(&tr!(
                        "- Paper: unknown; check the PDF version and page.\n",
                        "- 论文：未知；请核对 PDF 版本与页码。\n"
                    )),
                }
            }
            Source::Text { sha, .. } if valid_excerpt(passage) => {
                out.push_str(&format!("- {} · {}\n", tr!("Text digest", "文本摘要"), sha));
            }
            _ => out.push_str(&tr!(
                "- Source: invalid or missing.\n",
                "- 来源：无效或缺失。\n"
            )),
        }
        out.push('\n');
        blockquote(&mut out, &passage.text);
        out.push('\n');
    }

    let leads: Vec<usize> = turn
        .papers
        .iter()
        .enumerate()
        .filter(|(_, (id, _, _))| !turn.evidence.iter().any(|p| p.paper == Some(*id)))
        .map(|(i, _)| i)
        .collect();
    out.push_str(&tr!("## Metadata-only leads\n\n", "## 仅题录线索\n\n"));
    if leads.is_empty() {
        out.push_str(&tr!(
            "- Every target paper has at least one excerpt this turn.\n",
            "- 本轮每篇目标论文都至少有一处摘录。\n"
        ));
    }
    for idx in leads {
        out.push_str(&trf!(
            "- [P{}] {} — record only this turn, with no excerpt; treat as a lead, not a verified claim.\n",
            "- [P{}] {}——本轮仅有题录、无摘录；只作线索，不是已核实结论。\n",
            idx + 1,
            single_line(&turn.papers[idx].2)
        ));
    }
    out
}

pub(super) fn copy_markdown(ui: &mut Ui, turn: &Exchange, panel: &Panel) {
    ui.ctx().copy_text(review_markdown(turn, panel));
}
