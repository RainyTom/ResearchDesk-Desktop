//! A Markdown paragraph stays one horizontal text flow. Only its explicit citation
//! tokens become native buttons; source text and code are never reinterpreted.
use super::*;
use egui::{Button, Color32, Label, RichText, text::LayoutJob};
use std::{borrow::Cow, ops::Range};

#[derive(Clone, Copy)]
pub(super) enum Sources<'a> {
    Library(&'a Exchange),
    Project(&'a [rd_research::Item]),
    Saved(&'a crate::flow::discussions::Discussion),
}

struct Target<'a> {
    idx: usize,
    title: &'a str,
    source: &'a Source,
    excerpt: &'a str,
}

fn index(token: &str) -> Option<usize> {
    let digits = token.get(1..)?;
    if digits.starts_with('0') {
        return None;
    }
    digits.parse::<usize>().ok()?.checked_sub(1)
}

impl<'a> Sources<'a> {
    fn resolve(self, token: &str) -> Option<Target<'a>> {
        let idx = index(token)?;
        match self {
            Self::Library(turn) if token.starts_with('E') => {
                let passage = turn.evidence.get(idx)?;
                Some(Target {
                    idx,
                    title: title(turn, passage)?,
                    source: &passage.source,
                    excerpt: &passage.text,
                })
            }
            Self::Saved(turn) => {
                let project = matches!(turn.origin, Origin::Project(_));
                if !token.starts_with(if project { 'S' } else { 'E' }) {
                    return None;
                }
                let (idx, a) = turn
                    .anchors
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.ordinal.map(usize::from) == Some(idx + 1))?;
                let title = match &a.source {
                    Source::Text { file, .. } => stem(file),
                    Source::Pdf { .. } => tr!("Paper", "论文"),
                    Source::Run { .. } => return None,
                };
                Some(Target {
                    idx,
                    title,
                    source: &a.source,
                    excerpt: &a.excerpt,
                })
            }
            Self::Project(items) if token.starts_with('S') => {
                let item = items.get(idx).filter(|item| item.token == token)?;
                let evidence = &item.evidence;
                let title = match &evidence.source {
                    Source::Pdf { page, boxes, .. }
                        if *page > 0
                            && boxes
                                .iter()
                                .all(|b| rd_core::Rect10000::try_from(b.0).is_ok()) =>
                    {
                        tr!("Paper", "论文")
                    }
                    Source::Text { file, lines, .. }
                        if lines.start > 0 && lines.end >= lines.start =>
                    {
                        stem(file)
                    }
                    Source::Run { lines, .. } if lines.start > 0 && lines.end >= lines.start => {
                        tr!("Run output", "运行输出")
                    }
                    _ => return None,
                };
                (!evidence.excerpt.trim().is_empty()).then_some(Target {
                    idx,
                    title,
                    source: &evidence.source,
                    excerpt: &evidence.excerpt,
                })
            }
            _ => None,
        }
    }
}

/// Only IDs that actually occur in prose can qualify for a backlink. A literal
/// copy in code, math, an escaped bracket or an HTML entity confers no authority.
pub(super) fn claims(paragraph: &rich::Paragraph, project: bool) -> Cow<'_, str> {
    let text = &paragraph.job.text;
    let mut projected = Cow::Borrowed(text.as_str());
    // A Markdown soft wrap is a space for reading but a claim boundary for validation.
    for &pos in &paragraph.soft_breaks {
        projected.to_mut().replace_range(pos..pos + 1, "\n");
    }
    for (range, anchor) in anchors(text) {
        let literal = paragraph
            .markers
            .binary_search_by_key(&range.start, |r| r.start)
            .is_ok();
        if project && literal && text[range.clone()].starts_with("[S") {
            projected
                .to_mut()
                .replace_range(range.start + 1..range.start + 2, "E");
        } else if anchor.is_some() && (!literal || project) {
            let blanks = " ".repeat(range.len());
            projected.to_mut().replace_range(range, &blanks);
        }
    }
    projected
}

pub(crate) fn button(ui: &mut Ui, label: &str, title: &str, excerpt: &str, active: bool) -> bool {
    let accent = ui.visuals().hyperlink_color;
    let size = typography::reading(ui.ctx()).size() - 2.;
    let button = Button::new(RichText::new(label).size(size).color(accent))
        .small()
        .selected(active)
        .corner_radius(5)
        .wrap();
    let response = ui.add(button).accessible_name(label);
    if active {
        reveal_once(ui, &response, "paired-visible-citation");
    }
    response
        .on_hover_ui(|ui| {
            ui.set_max_width(360.);
            ui.label(kit::emphasis(title, 14.));
            if check_text(excerpt).is_ok() {
                ui.add(Label::new(rich::prose(ui, excerpt)).wrap());
            } else {
                ui.weak(tr!("Private excerpt withheld.", "已隐藏敏感摘录。"));
            }
            ui.weak(tr!(
                "Compare in split view. A citation is not verification.",
                "在分屏中对照原文。引用不代表已核实。"
            ));
        })
        .clicked()
}

/// Follow the first matching occurrence on selection or reflow, not on every scroll.
pub(super) fn reveal_once(ui: &Ui, response: &egui::Response, slot: &'static str) {
    let pass = ui.ctx().cumulative_pass_nr();
    let size = ui.clip_rect().size();
    let key = egui::Id::unique((slot, typography::reading(ui.ctx())));
    let reveal = ui.data_mut(|data| {
        let previous = data.get_temp::<(u64, egui::Id, egui::Vec2)>(key);
        if previous.is_some_and(|(seen, _, _)| seen == pass) {
            return false;
        }
        data.insert_temp(key, (pass, response.id, size));
        previous.is_none_or(|(seen, id, bounds)| {
            seen + 1 != pass || id != response.id || size != bounds
        })
    });
    if reveal && !ui.clip_rect().contains_rect(response.rect) {
        let align = if response.rect.height() > size.y {
            egui::Align::Min
        } else {
            egui::Align::Center
        };
        response.scroll_to_me(Some(align));
    }
}

fn text_range(ui: &mut Ui, job: &LayoutJob, range: Range<usize>, highlight: Option<usize>) {
    if job.text[range.clone()].trim().is_empty() {
        return;
    }
    let mut part = LayoutJob::default();
    let start = job
        .sections
        .partition_point(|s| s.byte_range.end.0 <= range.start);
    for section in &job.sections[start..] {
        if section.byte_range.start.0 >= range.end {
            break;
        }
        let mut format = section.format.clone();
        let start = range.start.max(section.byte_range.start.0);
        let end = range.end.min(section.byte_range.end.0);
        let cut = highlight.unwrap_or(end).clamp(start, end);
        if cut < end && format.background == Color32::TRANSPARENT {
            if start < cut {
                part.append(&job.text[start..cut], 0., format.clone());
            }
            format.background = ui.visuals().hyperlink_color.linear_multiply(0.14);
            part.append(&job.text[cut..end], 0., format);
        } else {
            part.append(&job.text[start..end], 0., format);
        }
    }
    ui.add(Label::new(part).wrap().selectable(true));
}

fn token<'a>(text: &'a str, range: &Range<usize>) -> &'a str {
    &text[range.start + 1..range.end - 1]
}

fn marker(ui: &mut Ui, sources: Sources<'_>, raw: &str, active: Option<usize>) -> Option<usize> {
    let id = &raw[1..raw.len() - 1];
    if let Some(target) = sources.resolve(id) {
        let label = source_label(id, target.source, target.excerpt);
        return button(
            ui,
            &label,
            target.title,
            target.excerpt,
            Some(target.idx) == active,
        )
        .then_some(target.idx);
    }
    if let Sources::Library(turn) = sources
        && id.starts_with('P')
        && let Some((_, _, name)) = index(id).and_then(|idx| turn.papers.get(idx))
    {
        let metadata = trf!("{id} · record only", "{id} · 仅题录");
        let size = typography::reading(ui.ctx()).size() - 2.;
        ui.label(RichText::new(metadata).size(size).weak())
            .on_hover_text(safe_title(name));
    } else {
        ui.add(Label::new(rich::prose(ui, raw).color(ui.visuals().warn_fg_color)).wrap())
            .on_hover_text(tr!("Invalid or missing reference.", "引用无效或缺失。"));
    }
    None
}

/// Markdown soft wraps are rendered as spaces. Preserve their source boundaries when
/// accenting a claim so changing text size never visually endorses a previous sentence.
pub(super) fn claim_start(text: &str, marker: usize) -> usize {
    let line_start = text[..marker].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[marker..].find('\n').map_or(text.len(), |i| marker + i);
    let mut start = marker;
    sentences(&text[line_start..line_end], |claim| {
        let at = claim.as_ptr() as usize - text.as_ptr() as usize;
        if (at..at + claim.len()).contains(&marker) {
            start = at;
        }
    });
    start
}

fn paragraph(
    ui: &mut Ui,
    paragraph: &rich::Paragraph,
    sources: Sources<'_>,
    active: Option<usize>,
) -> Option<usize> {
    let job = &paragraph.job;
    if paragraph.markers.is_empty() {
        ui.add(Label::new(Arc::clone(job)).wrap().selectable(true));
        return None;
    }
    let projected = active.map(|_| claims(paragraph, matches!(sources, Sources::Project(_))
        || matches!(sources, Sources::Saved(turn) if matches!(turn.origin, Origin::Project(_)))));
    let mut clicked = None;
    let contents = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2., 1.);
        ui.spacing_mut().button_padding = egui::vec2(4., 2.);
        let mut start = 0;
        let mut marks = paragraph.markers.iter().peekable();
        while let Some(first) = marks.next() {
            let mut end = first.end;
            let mut group = 1;
            let mut selected = active.is_some_and(|idx| {
                sources
                    .resolve(token(&job.text, first))
                    .is_some_and(|target| target.idx == idx)
            });
            while let Some(next) = marks.next_if(|next| job.text[end..next.start].trim().is_empty())
            {
                end = next.end;
                group += 1;
                selected |= active.is_some_and(|idx| {
                    sources
                        .resolve(token(&job.text, next))
                        .is_some_and(|target| target.idx == idx)
                });
            }
            let highlight = projected
                .as_deref()
                .filter(|_| selected)
                .map(|text| claim_start(text, first.start));
            text_range(ui, job, start..first.start, highlight);
            let offset = paragraph.markers.len() - marks.len();
            for mark in &paragraph.markers[offset - group..offset] {
                clicked = marker(ui, sources, &job.text[mark.clone()], active).or(clicked);
            }
            start = end;
        }
        text_range(ui, job, start..job.text.len(), None);
    };
    if ui.layout().horizontal_align() == egui::Align::Max {
        // Right-aligned data stays on its own line above the source, never in RTL order.
        ui.scope(contents);
    } else {
        ui.horizontal_wrapped(contents);
    }
    clicked
}

fn project_checks(ui: &mut Ui, p: &rich::Paragraph, sources: Sources<'_>) {
    if p.markers.is_empty() {
        return;
    }
    let plain = claims(p, true);
    for line in plain.lines() {
        sentences(line, |sentence| {
            project_sentence(
                ui,
                sources,
                sentence,
                p.row_label.as_deref().unwrap_or_default(),
            )
        });
    }
}

fn project_sentence(ui: &mut Ui, sources: Sources<'_>, sentence: &str, row_label: &str) {
    let mut body = String::new();
    let mut end = 0;
    let mut targets = Vec::new();
    for (range, anchor) in anchors(sentence) {
        if let Some(Anchor::Excerpt(idx)) = anchor
            && let Some(target) = sources.resolve(&format!("S{}", idx + 1))
        {
            targets.push(target);
            body.push_str(&sentence[end..range.start]);
            end = range.end;
        }
    }
    if targets.is_empty() {
        return;
    }
    body.push_str(&sentence[end..]);
    let body = LIST_MARK.replace(&body, "");
    if !body.bytes().any(|b| b.is_ascii_digit()) {
        return;
    }
    for target in targets {
        let mismatch = ui.memory_mut(|m| {
            *m.caches
                .cache::<egui::cache::FrameCache<bool, Mismatch>>()
                .get((body.as_ref(), row_label, target.excerpt))
        });
        if mismatch {
            let id = target.idx + 1;
            warning(
                ui,
                &trf!(
                    "Check S{id}: values and units do not match a single row.",
                    "请核对 S{id}：数值与单位未在同一行匹配。"
                ),
            );
        }
    }
}

#[derive(Default)]
struct Mismatch;

impl egui::cache::ComputerMut<(&str, &str, &str), bool> for Mismatch {
    fn compute(&mut self, (claim, row_label, excerpt): (&str, &str, &str)) -> bool {
        measurements::Claim::new(claim, row_label)
            .is_some_and(|claim| !measurements::Rows::new(excerpt).supports(&claim))
    }
}

fn warning(ui: &mut Ui, message: &str) -> egui::Response {
    ui.add(
        Label::new(
            RichText::new(message)
                .small()
                .color(ui.visuals().warn_fg_color),
        )
        .wrap(),
    )
}

pub(super) fn warnings(ui: &mut Ui, lines: &[Line]) {
    let mut seen = HashSet::new();
    for line in lines {
        for message in &line.warnings {
            if seen.insert(message) {
                warning(ui, message).on_hover_ui(|ui| {
                    ui.set_max_width(360.);
                    for claim in lines.iter().filter(|line| line.warnings.contains(message)) {
                        if check_text(&claim.text).is_ok() {
                            ui.add(Label::new(rich::prose(ui, &claim.text)).wrap());
                        }
                    }
                });
            }
        }
    }
}

pub(super) fn answer(
    ui: &mut Ui,
    answer: &str,
    sources: Sources<'_>,
    active: Option<usize>,
) -> Option<usize> {
    let mut clicked = None;
    rich::render(ui, answer, |ui, p| {
        clicked = paragraph(ui, p, sources, active).or(clicked);
        if matches!(sources, Sources::Project(_)) {
            project_checks(ui, p, sources);
        }
    });
    clicked
}
