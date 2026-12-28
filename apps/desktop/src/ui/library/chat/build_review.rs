//! Build a review draft from current search results without sending anything.
//! Authored paper identities (table selection or top-K hits) are carried into
//! the approved chat as immutable attachments; snippet text never is.
#[cfg(test)]
mod tests;

use super::*;
use crate::flow::library::references::Domain;

/// Hard ceiling for attached papers, matching the passage budget.
const REVIEW_MAX: usize = 12;

/// Papers for a review, from visible hits only: an explicit multi-selection
/// wins in hit order, and a single active-row selection is a placeholder
/// and is ignored. Selection drifted out of the hits is never re-added
/// from the catalog; both branches stop at the user's cap.
fn review_ids(panel: &Panel, limit: usize) -> Vec<PaperId> {
    let cap = limit.clamp(1, REVIEW_MAX);
    let mut ids: Vec<PaperId> = Vec::new();
    let explicit = panel.selection.len() > 1;
    for hit in &panel.hits {
        if explicit && !panel.selection.contains(&hit.paper) {
            continue;
        }
        if !ids.contains(&hit.paper) {
            ids.push(hit.paper);
            if ids.len() == cap {
                break;
            }
        }
    }
    ids
}

/// Draft prompt asking for mechanisms, differences and unresolved evidence,
/// with original-paper claims separated from metadata cues. The active
/// search question is quoted as the user's own research focus: visible for
/// editing before sending, never presented as source evidence.
fn review_prompt(count: usize, with_pdf: usize, focus: &str) -> String {
    let first = 1usize;
    let last = count.max(1);
    let mut prompt = trf!(
        "Write a comparative review in Markdown of the attached papers ([P{first}]–[P{last}] in attachment order).\n\n- Mechanisms: describe each paper's mechanism only as supported by PDF excerpts provided in this turn; cite them as [E…]. Points supported only by a paper record are leads, not verified claims.\n- Differences: compare mechanisms, assumptions and reported results, citing the excerpt behind each side of a difference.\n- Unresolved evidence: list what the provided excerpts do not establish, including missing pages, figures or comparisons.\n\nSeparate original-paper claims ([E…]) from cues and inferences ([P…] records only, labelled lead or inference). Do not invent pages, figures, tables or quotations.",
        "请以 Markdown 写一篇对已附加论文的对比综述（附件顺序为 [P{first}]–[P{last}]）。\n\n- 机制：只按本轮提供的 PDF 摘录说明各篇机制，并以 [E…] 引用；仅有题录支持的要点只是线索，不是已核实结论。\n- 差异：比较机制、假设与报告结果；差异的每一侧都要引用对应摘录。\n- 未解决证据：列出摘录尚未证明的内容，包括缺页、图表或对比缺失。\n\n把原文主张（[E…]）与线索、推断（仅 [P…] 题录，须标明线索或推断）分开。不得编造页码、图表或引文。"
    );
    let focus = focus.trim();
    if !focus.is_empty() {
        prompt.push_str(&tr!(
            "\n\nResearch focus (my current search question, quoted for context — not source evidence):",
            "\n\n研究焦点（我当前的检索问题，引文仅供对照——不是来源证据）："
        ));
        for line in focus.lines() {
            prompt.push_str("\n> ");
            prompt.push_str(line);
        }
    }
    if with_pdf < count {
        prompt.push_str(&trf!(
            "\n\n{} attached paper(s) have no PDF copy in this library; treat them as metadata leads unless PDF excerpts are provided in this turn.",
            "\n\n所附加论文中有 {} 篇在本库没有 PDF；除非本轮提供了 PDF 摘录，否则只作题录线索处理。",
            count - with_pdf
        ));
    }
    prompt
}

impl Panel {
    /// Open a new review draft from the best current hits (or an explicit
    /// multi-selection). Prior drafts are parked untouched, nothing is sent,
    /// and any drift between hits, catalog and attachments aborts cleanly.
    pub(crate) fn build_review_from_hits(&mut self, cx: &mut Desk) {
        if !self.chat.idle() {
            cx.status(tr!(
                "Finish or cancel the current request first.",
                "请先完成或取消当前请求。"
            ));
            return;
        }
        if !self.catalog_ready || self.loading || self.waiting_for_results() {
            cx.status(tr!(
                "Wait for the current library search.",
                "请等待文献库检索完成。"
            ));
            return;
        }
        let ids = review_ids(self, cx.library_focus.limit());
        if ids.is_empty() {
            if self.selection.len() > 1 {
                cx.status(stale().to_string());
            } else {
                cx.status(tr!(
                    "No matching papers. Run a search first, then build a review from its results.",
                    "没有匹配文献。请先检索，再从结果生成综述。"
                ));
            }
            return;
        }
        let mut with_pdf = 0usize;
        for id in &ids {
            let Some(&i) = self.rows.get(id) else {
                cx.status(stale().to_string());
                return;
            };
            let paper = &self.catalog.papers[i];
            let Some(entry) = cx.papers.iter().find(|entry| entry.id == *id) else {
                cx.status(stale().to_string());
                return;
            };
            if paper.id != *id
                || (cx.library_focus.active() && !cx.library_focus.paper(paper))
                || entry.sha != paper.meta.sha
            {
                cx.status(stale().to_string());
                return;
            }
            if paper
                .meta
                .sha
                .is_some_and(|sha| self.versions.contains_key(&sha))
            {
                with_pdf += 1;
            }
        }
        let mut next = Chat {
            focus: true,
            ..Default::default()
        };
        for id in &ids {
            if !next.references.bind_paper(cx, Domain::Library, *id) {
                cx.status(stale().to_string());
                return;
            }
            next.mentions.push(*id);
        }
        // PDF excerpts are prepared only for attachments that have a PDF
        // copy; the rest stay metadata leads in the same draft.
        next.use_pdf = with_pdf > 0 && ids.len() <= cx.library_focus.limit();
        next.query = review_prompt(ids.len(), with_pdf, &self.view.query.text);
        next.info = if with_pdf == 0 {
            tr!(
                "Review draft — no attached paper has a PDF copy, so this turn can use records only. Check the attachments, then send when ready; nothing was sent automatically.",
                "综述草稿——所附加论文均无 PDF 副本，本轮只能使用题录。请核对附件后再发送；本操作未自动发送任何内容。"
            )
            .into()
        } else if with_pdf < ids.len() {
            trf!(
                "Review draft — PDF excerpts can be prepared only for the {} attached paper(s) with a PDF copy; the other {} stay metadata leads. Remove an attachment or toggle PDF use before sending if that is not what you want. Nothing was sent automatically.",
                "综述草稿——PDF 摘录只能为有 PDF 副本的 {} 篇附件准备；其余 {} 篇仍为题录线索。如不需要，请在发送前移除附件或关闭 PDF。 本操作未自动发送任何内容。",
                with_pdf,
                ids.len() - with_pdf
            )
        } else {
            tr!(
                "Review draft — attached papers are carried by identity. Check the attachments, then send when ready; nothing was sent automatically.",
                "综述草稿——附加论文按身份携带。请核对附件后再发送；本操作未自动发送任何内容。"
            )
            .into()
        };
        self.activate_chat(next);
        cx.status(tr!(
            "Review draft ready. Nothing was sent automatically.",
            "综述草稿已就绪。本操作未自动发送任何内容。"
        ));
    }
}
