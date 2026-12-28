mod inline;
pub(crate) use inline::button as excerpt_link;
mod local;
mod measurements;
#[cfg(test)]
mod rendering_tests;

use super::*;
use crate::flow::library::assistant::protocol::{Anchor, anchors, check_text, valid_excerpt};
use crate::ui::{conversation::rich, theme::typography};
use rd_core::{FileRef, LineSpan};
use regex::Regex;
use std::{cell::OnceCell, sync::LazyLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cite {
    pub(super) idx: usize,
    pub(super) paper: bool,
    pub(super) label: String,
}
#[derive(Clone, Debug)]
pub(super) struct Line {
    pub(super) text: String,
    pub(super) refs: Vec<Cite>,
    pub(super) warnings: Vec<String>,
}

static LIST_MARK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[0-9]+(?:[.)]\s+|、\s*)").unwrap());
static CAPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:(?-u:\b)(?:fig(?:ure)?s?|tab(?:le)?s?)\.?[ \t]{0,3}",
        r"(?:[a-z]?[0-9]+(?:[.-][0-9]+)*[a-z]?|[ivxlcdm]+)(?-u:\b)|",
        r"[图表](?:注|[ \t]{0,3}[a-z]?[0-9]+(?:[.-][0-9]+)*[a-z]?))"
    ))
    .unwrap()
});
static ABSTENTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^\s*(?:(?:the |these )?(?:provided |supplied |available |given |current )?",
        r"(?:excerpts?|passages?|evidence|sources?|materials?) (?:do(?:es)? not |cannot |is insufficient|are insufficient|is not enough)|",
        r"(?:there is |there isn't )?(?:insufficient|not enough|no) (?:evidence|information|data)|",
        r"i (?:cannot|can't|could not|can't reliably) (?:determine|verify|confirm|answer)|",
        r"(?:根据|依据|仅凭|从)?(?:当前|本轮|现有|所给|所提供的|提供的|这些|可用的)?",
        r"(?:PDF\s*)?(?:摘录|材料|片段|证据|信息|数据|原文)(?:中|里)?(?:，|,)?(?:不足|有限|无法|不能|未|没有|不包含)|",
        r"(?:无法|不能)(?:确定|判断|回答|核实|确认)|没有足够(?:的)?(?:证据|信息))"
    )).unwrap()
});

static UNCERTAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:unverified|uncertain|inference|unsupported|speculation|possibly|probably|might|perhaps)\b|",
        r"未验证|未核实|待核对|不确定|推测|推断|猜测|可能|尚需确认"
    )).unwrap()
});

pub(super) fn caption(text: &str) -> Option<&str> {
    CAPTION.find(text).map(|m| m.as_str())
}

fn safe_title(title: &str) -> &str {
    if check_text(title).is_ok() {
        title
    } else {
        tr!("Title withheld", "标题已隐藏")
    }
}

fn stem(file: &FileRef) -> &str {
    file.path
        .as_path()
        .file_stem()
        .and_then(|s| s.to_str())
        .map(safe_title)
        .unwrap_or(tr!("Note", "笔记"))
}

fn location(lines: LineSpan) -> String {
    if lines.start == lines.end {
        format!("L{}", lines.start)
    } else {
        format!("L{}–{}", lines.start, lines.end)
    }
}

fn source_label(id: &str, source: &Source, text: &str) -> String {
    match source {
        Source::Pdf { page, .. } => {
            let mut label = format!("{id} · p. {page}");
            if let Some(name) = caption(text) {
                label.push_str(" · ");
                label.push_str(name);
            }
            label
        }
        Source::Text { file, lines, .. } => {
            let title = stem(file);
            let line = location(*lines);
            format!("{id} · {title} · {line}")
        }
        Source::Run { lines, stream, .. } => {
            let name = match stream {
                rd_core::Stream::Stdout => "stdout",
                rd_core::Stream::Stderr => "stderr",
                rd_core::Stream::Artifact(_) => tr!("Artifact", "产物"),
            };
            format!("{id} · {name} · {}", location(*lines))
        }
    }
}

/// Zero-based index in the current turn, never a persistent catalog identifier.
pub(crate) fn excerpt_label(idx: usize, passage: &Passage) -> String {
    source_label(&format!("E{}", idx + 1), &passage.source, &passage.text)
}

fn title<'a>(turn: &'a Exchange, passage: &'a Passage) -> Option<&'a str> {
    match &passage.source {
        Source::Pdf { .. } => proof::verified_title(&turn.papers, passage).map(safe_title),
        Source::Text { file, .. } if valid_excerpt(passage) => Some(stem(file)),
        _ => None,
    }
}

fn abbreviation(before: &str, after: &str) -> bool {
    if after.starts_with(|c: char| c.is_ascii_digit()) {
        return true;
    }
    let tail = &before[before.ceil_char_boundary(before.len().saturating_sub(12))..];
    let word = tail
        .rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.')
        .next()
        .unwrap_or("");
    (word.len() == 1 && word.as_bytes()[0].is_ascii_uppercase())
        || [
            "e", "i", "p", "fig", "figs", "tab", "eq", "eqs", "al", "sec", "ref", "refs", "alg",
            "no", "vs", "cf", "pp", "e.g", "i.e", "approx", "dr", "prof",
        ]
        .iter()
        .any(|abbr| word.eq_ignore_ascii_case(abbr))
}

// Delay emitting a sentence until its trailing citations have been consumed ("… . [E1]").
// A comma after a citation also closes its clause; an ordinary comma in a result does not.
fn sentences<'a>(raw: &'a str, mut emit: impl FnMut(&'a str)) {
    let mut tokens = anchors(raw).peekable();
    let mut start = 0;
    let mut through = 0;
    let mut boundary = false;
    let mut after_id = false;
    let list = LIST_MARK.find(raw).map_or(0, |m| m.end());
    for (i, c) in raw.char_indices() {
        if i < through {
            continue;
        }
        if tokens.peek().is_some_and(|(span, _)| span.start == i) {
            through = tokens.next().unwrap().0.end;
            after_id = true;
            continue;
        }
        if c.is_whitespace() || matches!(c, '"' | '”' | '’' | ')' | '）') {
            continue;
        }
        if matches!(c, '。' | '！' | '？' | '；' | '!' | '?' | ';')
            || (after_id && matches!(c, ',' | '，'))
            || (c == '.' && i >= list && !abbreviation(&raw[start..i], &raw[i + 1..]))
        {
            boundary = true;
            continue;
        }
        if after_id
            && tokens.peek().is_some()
            && [
                "and ",
                "but ",
                "vs. ",
                "while ",
                "whereas ",
                "而",
                "但是",
                "相比之下",
            ]
            .iter()
            .any(|join| raw[i..].starts_with(*join))
        {
            boundary = true;
        }
        if boundary {
            emit(raw[start..i].trim());
            start = i;
            boundary = false;
        }
        after_id = false;
    }
    emit(raw[start..].trim());
}

fn parse_claim<'a>(
    raw: &str,
    row_label: &str,
    evidence: &'a [Passage],
    rows: &[OnceCell<measurements::Rows<'a>>],
) -> Line {
    let mut refs: Vec<Cite> = Vec::new();
    let mut warnings = Vec::new();
    let mut text = String::with_capacity(raw.len());
    let mut end = 0;
    let mut invalid = false;
    for (span, anchor) in anchors(raw) {
        let (idx, paper, label) = match anchor {
            Some(Anchor::Paper(idx)) => (idx, true, format!("P{}", idx + 1)),
            Some(Anchor::Excerpt(idx)) => {
                let Some(passage) = evidence.get(idx).filter(|p| valid_excerpt(p)) else {
                    invalid = true;
                    continue;
                };
                (idx, false, excerpt_label(idx, passage))
            }
            None => {
                invalid = true;
                continue;
            }
        };
        text.push_str(&raw[end..span.start]);
        end = span.end;
        if !refs.iter().any(|r| r.idx == idx && r.paper == paper) {
            refs.push(Cite { idx, paper, label });
        }
    }
    text.push_str(raw[end..].trim_end());
    text.truncate(text.trim_end().len());
    let body = LIST_MARK.replace(&text, "");
    let cited = refs.iter().any(|r| !r.paper);
    let abstains = ABSTENTION.is_match(&body);
    if invalid {
        warnings.push(
            tr!(
                "Unknown or malformed reference. Check the IDs in this turn.",
                "引用编号无效，请对照本轮材料核查。"
            )
            .into(),
        );
    } else if !cited && !abstains && !evidence.is_empty() && body.chars().any(char::is_alphanumeric)
    {
        warnings.push(
            tr!(
                "Missing excerpt. Ask for an [E…] citation; a title is not evidence.",
                "本句未引原文。题录不能作证据，请追问对应的 [E…] 编号。"
            )
            .into(),
        );
    } else if cited && let Some(claim) = measurements::Claim::new(&body, row_label) {
        for cite in refs.iter().filter(|r| !r.paper) {
            let source =
                rows[cite.idx].get_or_init(|| measurements::Rows::new(&evidence[cite.idx].text));
            if !source.supports(&claim) {
                let id = cite.idx + 1;
                warnings.push(trf!(
                    "Check E{id}: values and units do not match a single row. Compare the conditions in the source.",
                    "请核对 E{id}：数值与单位未在同一行匹配。请对照原文检查实验条件。"
                ));
            }
        }
    }
    if cited && !abstains && UNCERTAIN.is_match(&body) {
        warnings.push(
            tr!(
                "Uncertain claim. Check the cited text before using it as a finding.",
                "此句含推断或不确定表述，请核对摘录后再引用。"
            )
            .into(),
        );
    }
    Line {
        text,
        refs,
        warnings,
    }
}

pub(super) fn parse(answer: &str, evidence: &[Passage]) -> Vec<Line> {
    parse_tokens(answer, evidence, false)
}

pub(super) fn parse_tokens(answer: &str, evidence: &[Passage], project: bool) -> Vec<Line> {
    let rows: Vec<_> = evidence.iter().map(|_| OnceCell::new()).collect();
    let mut lines = Vec::new();
    let mut consume = |p: &rich::Paragraph| {
        let raw = inline::claims(p, project);
        let label = p.row_label.as_deref().unwrap_or_default();
        for line in raw.lines() {
            sentences(line, |claim| {
                lines.push(parse_claim(claim, label, evidence, &rows))
            });
        }
    };
    // Claim boundaries and marker offsets are independent of display preferences.
    for paragraph in rich::build(answer, false, typography::Reading::Standard) {
        if let Some(cells) = paragraph.claim_cells() {
            cells.for_each(&mut consume);
        } else if !paragraph.inert {
            consume(&paragraph);
        }
    }
    lines
}

/// For automatic backlinks only. Warned claims are still inspectable by hand.
pub(super) fn linked_indices(lines: &[Line]) -> Vec<usize> {
    let mut indices = Vec::new();
    for line in lines {
        if !line.warnings.is_empty()
            || !line.text.chars().any(char::is_alphanumeric)
            || ABSTENTION.is_match(&LIST_MARK.replace(&line.text, ""))
        {
            continue;
        }
        for cite in &line.refs {
            if !cite.paper && !indices.contains(&cite.idx) {
                indices.push(cite.idx);
            }
        }
    }
    indices
}

fn card_plain_block(out: &mut String, text: &str) {
    let text = if check_text(text).is_ok() {
        text
    } else {
        tr!("[Private content withheld]", "[已隐藏敏感内容]")
    };
    out.push_str("```text\n");
    if text.contains("```") {
        out.push_str(&text.replace("```", "``\u{200b}`"));
    } else {
        out.push_str(text);
    }
    if !text.is_empty() && !text.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("```\n");
}

fn card_single_line(out: &mut String, text: &str) {
    for ch in text.chars() {
        out.push(if matches!(ch, '\n' | '\r') { ' ' } else { ch });
    }
}

fn render_evidence_card(
    turn: &Exchange,
    identifiers: &[Option<(Option<&str>, Option<&str>)>],
) -> String {
    let mut out = String::new();
    out.push_str("# Research evidence card\n\n");
    out.push_str("> UNVERIFIED AI output: the answer below is untrusted AI-generated text. Verify it against the cited sources before use.\n\n");
    out.push_str("## User query\n\n");
    card_plain_block(&mut out, &turn.query);
    out.push('\n');
    out.push_str("## Answer — UNVERIFIED AI output\n\n");
    card_plain_block(&mut out, &turn.answer);
    out.push('\n');
    out.push_str(tr!(
        "> [P…] identifies a record only. [E…] refers to PDF or note text, not an image or a verified finding.\n\n",
        "> [P…] 仅为题录；[E…] 指向 PDF 或笔记文字，不代表已读取图像或核实结论。\n\n"
    ));
    for line in turn.lines.iter().filter(|line| !line.warnings.is_empty()) {
        card_plain_block(&mut out, &line.text);
        for warning in &line.warnings {
            out.push_str("> ");
            out.push_str(warning);
            out.push('\n');
        }
        out.push('\n');
    }
    out.push_str("## Target papers\n\n");
    if turn.papers.is_empty() {
        out.push_str("- No target papers were recorded for this turn.\n");
    }
    for (idx, (_, target_sha, title)) in turn.papers.iter().enumerate() {
        out.push_str(&format!("### [P{}] ", idx + 1));
        card_single_line(&mut out, safe_title(title));
        out.push('\n');
        match target_sha {
            Some(sha) => out.push_str(&format!("- Target PDF digest: {}\n", sha)),
            None => out.push_str("- Target PDF digest: unavailable\n"),
        }
        if let Some((doi, arxiv)) = identifiers.get(idx).copied().flatten() {
            if let Some(doi) = doi.filter(|s| check_text(s).is_ok() && !s.contains(['\r', '\n'])) {
                out.push_str(&format!("- DOI: {doi}\n"));
            }
            if let Some(arxiv) =
                arxiv.filter(|s| check_text(s).is_ok() && !s.contains(['\r', '\n']))
            {
                out.push_str(&format!("- arXiv: {arxiv}\n"));
            }
        } else {
            out.push_str("- Identifiers omitted: the current paper does not match the target paper ID and PDF digest.\n");
        }
        out.push('\n');
    }
    out.push_str("## Evidence sources\n\n");
    if turn.evidence.is_empty() {
        out.push_str("- No evidence sources were recorded for this turn.\n");
    }
    for (idx, passage) in turn.evidence.iter().enumerate() {
        out.push_str(&format!("### [E{}]\n", idx + 1));
        match &passage.source {
            Source::Pdf { sha, page, .. } => {
                match turn
                    .papers
                    .iter()
                    .position(|(id, _, _)| Some(*id) == passage.paper)
                {
                    Some(i) if proof::verified_title(&turn.papers, passage).is_some() => {
                        out.push_str(&format!("- Target paper: [P{}]\n", i + 1));
                    }
                    Some(_) => {
                        out.push_str("- Target paper: unknown; check the PDF version and page.\n")
                    }
                    None => out.push_str(
                        "- Target paper: unknown; this source is not among the target papers.\n",
                    ),
                }
                out.push_str(&format!("- PDF digest: {sha}\n- Page: p. {page}\n"));
                if let Some(name) = caption(&passage.text) {
                    out.push_str(&trf!(
                        "- PDF text mentions: {name}\n",
                        "- PDF 文字提及：{name}\n"
                    ));
                }
            }
            Source::Text { file, sha, lines } if valid_excerpt(passage) => {
                out.push_str("- Note: ");
                card_single_line(&mut out, stem(file));
                out.push_str(&format!(" · {}\n- Text digest: {sha}\n", location(*lines)));
            }
            _ => out.push_str("- Source: invalid or missing.\n"),
        }
        out.push_str("\nExcerpt:\n\n");
        card_plain_block(&mut out, &passage.text);
        out.push('\n');
    }
    out
}

pub(super) fn card_text(turn: &Exchange, panel: &Panel) -> String {
    // Identifiers come from the live catalog only when both the paper ID and
    // the PDF digest still match the frozen target; otherwise they are
    // omitted instead of being attributed to the wrong paper or version.
    let identifiers: Vec<Option<(Option<&str>, Option<&str>)>> = turn
        .papers
        .iter()
        .map(|(paper_id, target_sha, _)| {
            let current = panel
                .rows
                .get(paper_id)
                .and_then(|&row| panel.catalog.papers.get(row))
                .filter(|paper| {
                    paper.id == *paper_id
                        && paper.meta.sha.is_some()
                        && paper.meta.sha == *target_sha
                });
            current.map(|paper| {
                (
                    (!paper.meta.doi.is_empty()).then_some(paper.meta.doi.as_str()),
                    (!paper.meta.arxiv.is_empty()).then_some(paper.meta.arxiv.as_str()),
                )
            })
        })
        .collect();
    render_evidence_card(turn, &identifiers)
}

pub(super) fn copy_card(ui: &mut Ui, turn: &Exchange, panel: &Panel) {
    ui.ctx().copy_text(card_text(turn, panel));
}

pub(super) fn show(ui: &mut Ui, turn: &Exchange, active: Option<usize>) -> Option<usize> {
    if turn.local {
        return local::results(ui, turn, active);
    }
    let selected = inline::answer(ui, &turn.answer, inline::Sources::Library(turn), active);
    inline::warnings(ui, &turn.lines);
    selected
}

pub(super) fn is_local(turn: &Discussion) -> bool {
    local::archived(turn).is_some()
}

/// Local matches have stable E ranks. Only model turns in a project use S tokens.
pub(crate) fn saved_prefix(turn: &Discussion) -> char {
    if matches!(turn.origin, Origin::Project(_)) && !is_local(turn) {
        'S'
    } else {
        'E'
    }
}

/// Reverse lookup for a paired source. The exact excerpt wins; a lone
/// same-source passage still resolves when its stored excerpt drifted, but
/// an ambiguous source never aliases to the first passage.
pub(crate) fn paired_position<'a>(
    items: impl Iterator<Item = (&'a Source, &'a str)>,
    source: &Source,
    excerpt: &str,
) -> Option<usize> {
    let mut only = None;
    let mut ambiguous = false;
    for (index, (candidate, text)) in items.enumerate() {
        if candidate == source {
            if text == excerpt {
                return Some(index);
            }
            ambiguous |= only.is_some();
            only = only.or(Some(index));
        }
    }
    (!ambiguous).then_some(only).flatten()
}

/// Older records have no reliable ordinal. Present their actual stored anchors by
/// location instead of inferring a token mapping from the answer text.
pub(crate) fn saved(
    ui: &mut Ui,
    turn: &Discussion,
    source: &Source,
    excerpt: &str,
) -> Option<usize> {
    let active = paired_position(
        turn.anchors.iter().map(|a| (&a.source, a.excerpt.as_str())),
        source,
        excerpt,
    );
    if let Some(hits) = local::archived(turn) {
        return local::display(ui, hits.into_iter(), active);
    }
    let mut picked = None;
    if turn.anchors.iter().all(|a| a.ordinal.is_some()) {
        picked = inline::answer(ui, &turn.answer, inline::Sources::Saved(turn), active);
    } else {
        rich::answer(ui, &turn.answer);
        for (i, anchor) in turn.anchors.iter().enumerate() {
            let label = source_label(tr!("Source", "原文"), &anchor.source, &anchor.excerpt);
            ui.horizontal_wrapped(|ui| {
                if inline::button(ui, &label, "", &anchor.excerpt, active == Some(i)) {
                    picked = Some(i);
                }
                ui.add(
                    egui::Label::new(rich::prose(ui, &anchor.excerpt))
                        .wrap()
                        .selectable(true),
                );
            });
            ui.add_space(6.);
        }
    }
    picked
}

/// Resolve only literal S tokens in the frozen project context. The caller owns navigation.
pub(crate) fn attributed(
    ui: &mut Ui,
    answer: &str,
    items: &[rd_research::Item],
    active: Option<usize>,
) -> Option<usize> {
    inline::answer(ui, answer, inline::Sources::Project(items), active)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passage(page: u32, text: &str) -> Passage {
        Passage {
            paper: Some(PaperId(uuid::Uuid::nil())),
            source: Source::Pdf {
                sha: Revision::of(b"paper"),
                page,
                boxes: vec![],
            },
            text: text.to_owned(),
        }
    }

    #[test]
    fn reflow_at_330_keeps_the_citation_click_on_its_source() {
        use crate::ui::{
            kit::geometry,
            theme,
            theme::typography::{self, Face, Reading},
        };
        use egui::{Event, Modifiers, PointerButton};

        let evidence = vec![passage(3, "Graph search")];
        let answer = "中文 Graph search [E1]。".to_owned();
        let turn = Exchange {
            trail: Default::default(),
            discussion: None,
            details: Default::default(),
            local: false,
            coverage: String::new(),
            query: String::new(),
            model: String::new(),
            lines: parse(&answer, &evidence),
            papers: vec![(
                evidence[0].paper.unwrap(),
                Some(Revision::of(b"paper")),
                "Graph".into(),
            )],
            evidence,
            answer,
        };
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut clicked = None;
        let mut draw = |events| {
            geometry::draw(&ctx, 330., events, |ui| {
                clicked = show(ui, &turn, None).or(clicked);
            })
        };
        let label = "E1 · p. 3";
        let before = draw(vec![]).full_text(label);
        typography::apply(&ctx, Face::Windows, Reading::ExtraLarge);
        let scene = draw(vec![]);
        let button = scene.button(label);
        let text = scene.full_text(label);
        assert!(text.height() > before.height() && button.expand(1.).contains_rect(text));
        let pos = text.center();
        for pressed in [true, false] {
            draw(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(clicked, Some(0));
    }

    #[test]
    fn hallucinated_evidence_ref_warns() {
        let lines = parse("Unsupported claim [E99]", &[passage(1, "Evidence")]);
        assert!(lines[0].refs.is_empty() && !lines[0].warnings.is_empty());
    }

    #[test]
    fn paired_position_prefers_the_exact_excerpt_and_never_aliases_ambiguity() {
        let source = Source::Pdf {
            sha: Revision::of(b"paper"),
            page: 3,
            boxes: vec![],
        };
        let other = Source::Pdf {
            sha: Revision::of(b"paper"),
            page: 4,
            boxes: vec![],
        };
        let items = [
            (&source, "first"),
            (&other, "other page"),
            (&source, "second"),
        ];
        let find = |source: &Source, excerpt: &str| {
            paired_position(items.iter().copied(), source, excerpt)
        };
        assert_eq!(find(&source, "second"), Some(2));
        assert_eq!(find(&source, "first"), Some(0));
        assert_eq!(find(&source, "drifted"), None);
        assert_eq!(find(&other, "drifted"), Some(1));
        assert_eq!(find(&source, ""), None);
    }

    #[test]
    fn uncited_line_warns() {
        let lines = parse("A plain sentence.", &[passage(1, "Evidence 5")]);
        assert!(lines[0].refs.is_empty() && lines[0].warnings.len() == 1);
    }

    #[test]
    fn numeric_mismatch_is_token_based() {
        let bad = parse("1. Value is 5 [E1]", &[passage(3, "Values 50 and 60")]);
        assert_eq!(bad[0].refs[0].label, "E1 · p. 3");
        assert!(!bad[0].warnings.is_empty());
        let ok = parse("1. Value is 50. [E1]", &[passage(3, "Values 50 and 60")]);
        assert!(ok[0].warnings.is_empty());
        let comma = parse("Total 1,000 [E1]", &[passage(1, "Total 1000")]);
        assert!(comma[0].warnings.is_empty());
    }

    #[test]
    fn percent_unit_must_match() {
        let bad = parse("Rate is 50% [E1]", &[passage(1, "Rate 50 units")]);
        assert!(!bad[0].warnings.is_empty());
        let ok = parse("Rate is 50% [E1]", &[passage(1, "Rate 50%")]);
        assert!(ok[0].warnings.is_empty());
    }

    #[test]
    fn unicode_line_resolves() {
        let lines = parse("值为5，文本 [E1]", &[passage(1, "值为5，文本")]);
        assert_eq!(lines[0].refs.len(), 1);
        assert!(lines[0].warnings.is_empty() && lines[0].text.contains("值为5"));
    }

    #[test]
    fn metadata_ref_uses_paper_kind() {
        let lines = parse("Catalogue claim [P1]", &[]);
        assert!(lines[0].refs.first().is_some_and(|r| r.paper && r.idx == 0));
    }

    #[test]
    fn namespaced_refs_stay_distinct() {
        let lines = parse(
            "Catalogue and evidence [P1] [E1]",
            &[passage(2, "Evidence")],
        );
        assert_eq!(lines[0].refs.len(), 2);
        assert!(lines[0].refs[0].paper && lines[0].refs[0].idx == 0);
        assert!(!lines[0].refs[1].paper && lines[0].refs[1].idx == 0);
        assert_eq!(lines[0].refs[0].label, "P1");
        assert_eq!(lines[0].refs[1].label, "E1 · p. 2");
    }

    #[test]
    fn malformed_or_missing_excerpts_never_create_links() {
        for id in [
            "[E01]",
            "[e1]",
            "[E 1]",
            "[E999999999999999999999999999]",
            "[E2]",
        ] {
            let lines = parse(&format!("Claim {id}"), &[passage(1, "Evidence")]);
            assert!(
                lines[0].refs.is_empty() && !lines[0].warnings.is_empty(),
                "{id}"
            );
        }
        for source in [passage(0, "Evidence"), passage(1, "  ")] {
            let lines = parse("Claim [E1]", &[source]);
            assert!(lines[0].refs.is_empty() && !lines[0].warnings.is_empty());
        }
    }

    #[test]
    fn neighbouring_claims_cannot_lend_numbers_or_citations() {
        let sources = [passage(2, "Latency 5 ms"), passage(6, "Latency 25 ms")];
        let lines = parse(
            "延迟 25 ms [E1]。延迟 5 ms [E2]；25 ms 未附证据。",
            &sources,
        );
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| !line.warnings.is_empty()));
        assert!(linked_indices(&lines).is_empty());
        let lines = parse("A 5ms [E1], B 5ms [E2]. B 25ms. [E2] A 5ms [E1].", &sources);
        assert_eq!(lines.len(), 4);
        assert!(lines[0].warnings.is_empty() && !lines[1].warnings.is_empty());
        assert_eq!(linked_indices(&lines), [0, 1]);
        let lines = parse("B 25 ms [E2] and A 5 ms [E1]. B 25 ms [E2].", &sources);
        assert_eq!(linked_indices(&lines), [1, 0]);
    }

    #[test]
    fn units_and_rows_are_not_interchangeable() {
        let sources = [
            passage(1, "HNSW: 5 ms, 98%\nNSW: 32 ms, 50%"),
            passage(2, "50%"),
        ];
        for claim in [
            "5 s [E1]",
            "5µs [E1]",
            "5 [E1]",
            "5 ms, 50% [E1]",
            "5 ms, 50% [E1][E2]",
            "HNSW: 32 ms [E1]",
            "HNSW: 5 ms [P1]",
        ] {
            let lines = parse(claim, &sources);
            assert!(!lines[0].warnings.is_empty(), "{claim}");
            assert!(linked_indices(&lines).is_empty(), "{claim}");
        }
        let lines = parse("HNSW: 5ms, 98% [E1].", &sources);
        assert_eq!(linked_indices(&lines), [0]);
    }

    #[test]
    fn scientific_abbreviations_and_caption_text_survive_sentence_splitting() {
        let sources = [
            passage(7, "Fig. 3: HNSW recall@10 = 0.95"),
            passage(9, "表注：参数 M=16"),
        ];
        let lines = parse(
            "Malkov et al. (e.g. Fig. 3) report recall@10 = 0.95 [E1]. 参数 M=16 [E2]。",
            &sources,
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(linked_indices(&lines), [0, 1]);
        assert!(lines[0].refs[0].label.contains("Fig. 3"));
        assert!(lines[1].refs[0].label.contains("表注"));
    }

    #[test]
    fn explicit_abstention_is_not_a_finding_or_a_missing_citation() {
        for answer in [
            "The supplied excerpts do not establish this.",
            "证据不足，无法判断。",
        ] {
            let lines = parse(answer, &[passage(1, "Evidence")]);
            assert!(lines[0].warnings.is_empty());
            assert!(linked_indices(&lines).is_empty());
        }
        let lines = parse(
            "Insufficient evidence [E1]. Claim [P1].",
            &[passage(1, "Evidence")],
        );
        assert!(linked_indices(&lines).is_empty());
        assert!(!lines[1].warnings.is_empty());
        let lines = parse(
            "［推断］可能使用了分层图 [E1]。",
            &[passage(1, "Hierarchy")],
        );
        assert!(linked_indices(&lines).is_empty());
        assert!(!lines[0].warnings.is_empty());
    }

    #[test]
    fn copy_keeps_warning_with_unsupported_claim_and_original_excerpt() {
        let evidence = vec![passage(2, "Table 3. HNSW: 5 ms")];
        let answer = "Latency is 5 seconds [E1].".to_owned();
        let turn = Exchange {
            trail: Default::default(),
            discussion: None,
            details: Default::default(),
            local: false,
            coverage: String::new(),
            query: "Latency?".to_owned(),
            model: "unused".to_owned(),
            lines: parse(&answer, &evidence),
            papers: vec![(
                evidence[0].paper.unwrap(),
                Some(Revision::of(b"paper")),
                "HNSW".to_owned(),
            )],
            evidence,
            answer,
        };
        let card = render_evidence_card(&turn, &[None]);
        assert!(card.contains(&turn.lines[0].warnings[0]));
        assert!(card.contains(&turn.answer) && card.contains(&turn.evidence[0].text));
        assert!(turn.lines[0].refs[0].label.contains("Table 3"));
    }

    #[test]
    fn evidence_card_markdown_identity() {
        let turn = Exchange {
            trail: Default::default(),
            discussion: None,
            details: Default::default(),
            local: false,
            coverage: String::new(),
            query: "What is the effect size?".to_owned(),
            answer: "The effect is 5 [E1], following the catalogue entry [P1].".to_owned(),
            model: "unused".to_owned(),
            lines: Vec::new(),
            evidence: vec![Passage {
                paper: Some(PaperId(uuid::Uuid::nil())),
                source: Source::Pdf {
                    sha: Revision::of(b"paper"),
                    page: 3,
                    boxes: vec![],
                },
                text: "The effect is 5.".to_owned(),
            }],
            papers: vec![(
                PaperId(uuid::Uuid::nil()),
                Some(Revision::of(b"paper")),
                "Target Paper".to_owned(),
            )],
        };
        let identifiers = [Some((Some("10.1000/example"), Some("2401.00001")))];
        let card = render_evidence_card(&turn, &identifiers);
        assert!(card.contains("[P1] Target Paper") && card.contains("[E1]"));
        assert!(card.contains("10.1000/example") && card.contains("2401.00001"));
        assert!(card.contains(&Revision::of(b"paper").to_string()) && card.contains("p. 3"));
        assert!(card.contains("UNVERIFIED") && card.contains("The effect is 5."));
    }

    #[test]
    fn evidence_card_omits_mismatched_identifiers_for_unknown_target() {
        let turn = Exchange {
            trail: Default::default(),
            discussion: None,
            details: Default::default(),
            local: false,
            coverage: String::new(),
            query: "Q".to_owned(),
            answer: "A [E1] [P1]".to_owned(),
            model: "unused".to_owned(),
            lines: Vec::new(),
            evidence: vec![Passage {
                paper: Some(PaperId(uuid::Uuid::from_u128(1))),
                source: Source::Pdf {
                    sha: Revision::of(b"unknown"),
                    page: 7,
                    boxes: vec![],
                },
                text: "Unknown-source excerpt".to_owned(),
            }],
            papers: vec![(
                PaperId(uuid::Uuid::nil()),
                Some(Revision::of(b"paper")),
                "Matched Paper".to_owned(),
            )],
        };
        let identifiers = [None];
        let card = render_evidence_card(&turn, &identifiers);
        assert!(card.contains("- Identifiers omitted: the current paper does not match the target paper ID and PDF digest."));
        assert!(!card.contains("- DOI:"));
        assert!(!card.contains("- arXiv:"));
        assert!(card.contains("### [P1] Matched Paper"));
        assert!(card.contains("### [E1]"));
        assert!(
            card.contains("- Target paper: unknown; this source is not among the target papers.")
        );
        assert!(card.contains(&Revision::of(b"unknown").to_string()));
        assert!(card.contains("- Page: p. 7"));
        assert!(card.contains("Unknown-source excerpt"));
    }
}
