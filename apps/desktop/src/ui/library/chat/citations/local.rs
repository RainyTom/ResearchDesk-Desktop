//! Native excerpts are literal text, not assistant Markdown. Preserve retrieval rank
//! and group by the original document identity rather than its display name.
use super::*;
use egui::{CollapsingHeader, Label};

pub(super) struct Hit<'a> {
    index: usize,
    label: &'a str,
    source: &'a Source,
    text: &'a str,
    title: &'a str,
}

fn same_document(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::Pdf { sha: a, .. }, Source::Pdf { sha: b, .. }) => a == b,
        (
            Source::Text {
                file: a, sha: sa, ..
            },
            Source::Text {
                file: b, sha: sb, ..
            },
        ) => a == b && sa == sb,
        _ => false,
    }
}

fn excerpt(ui: &mut Ui, hit: &Hit<'_>, active: Option<usize>, lead: bool) -> Option<usize> {
    let selected = active == Some(hit.index);
    let mut clicked = false;
    let body = if check_text(hit.text).is_ok() {
        hit.text
    } else {
        tr!(
            "Private excerpt withheld. Review the source in split view.",
            "已隐藏敏感摘录，请在分屏中查看原文。"
        )
    };
    let show_body = |ui: &mut Ui| {
        let mut text = rich::prose(ui, body);
        if selected {
            text = text.background_color(ui.visuals().hyperlink_color.linear_multiply(0.13));
        }
        let response = ui.add(Label::new(text).wrap().selectable(true));
        if selected && lead {
            inline::reveal_once(ui, &response, "paired-visible-excerpt");
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4., 2.);
        if !lead {
            show_body(ui);
        } else if !matches!(hit.source, Source::Text { .. }) {
            ui.add(
                Label::new(kit::emphasis(
                    hit.title,
                    typography::reading(ui.ctx()).size() + 2.,
                ))
                .wrap()
                .selectable(true),
            );
        }
        clicked = inline::button(ui, hit.label, hit.title, hit.text, selected);
    });
    if lead {
        ui.add_space(2.);
        show_body(ui);
    }
    clicked.then_some(hit.index)
}

pub(super) fn results(ui: &mut Ui, turn: &Exchange, active: Option<usize>) -> Option<usize> {
    let hits = turn.lines.iter().filter_map(|line| {
        let cite = line.refs.first().filter(|cite| !cite.paper)?;
        let passage = turn.evidence.get(cite.idx)?;
        Some(Hit {
            index: cite.idx,
            label: &cite.label,
            source: &passage.source,
            text: &passage.text,
            title: title(turn, passage)?,
        })
    });
    display(ui, hits, active)
}

/// Only a complete local transcript may be reduced to excerpts. A model can quote
/// a passage verbatim and still add a conclusion that must remain visible.
pub(super) fn archived(turn: &Discussion) -> Option<Vec<Hit<'_>>> {
    // Both workspaces use E labels for literal local matches. The complete body
    // must match the anchors below; a project model's S citations never qualify.
    if !turn.answer.starts_with('E') {
        return None;
    }
    let mut remaining = turn.answer.as_str();
    let mut hits = Vec::with_capacity(turn.anchors.len());
    for (index, a) in turn.anchors.iter().enumerate() {
        if index > 0 {
            remaining = remaining.strip_prefix("\n\n")?;
        }
        let (label, rest) = remaining.split_once('\n')?;
        let number = a.ordinal.map(usize::from).unwrap_or(index + 1);
        if label != source_label(&format!("E{number}"), &a.source, &a.excerpt) {
            // Older transcripts stored a fourteen-character display stem. Only accept
            // that exact archived label, never interpret literal markers inside the excerpt.
            let Source::Text { file, lines, .. } = &a.source else {
                return None;
            };
            let name = stem(file);
            let (end, _) = name.char_indices().nth(14)?;
            if label != format!("E{number} · {}… · {}", &name[..end], location(*lines)) {
                return None;
            }
        }
        remaining = rest.strip_prefix(&a.excerpt)?;
        let title = match &a.source {
            Source::Text { file, .. } => stem(file),
            Source::Pdf { .. } => tr!("Paper", "论文"),
            Source::Run { .. } => return None,
        };
        hits.push(Hit {
            index,
            label,
            source: &a.source,
            text: &a.excerpt,
            title,
        });
    }
    remaining.is_empty().then_some(hits)
}

pub(super) fn display<'a>(
    ui: &mut Ui,
    mut hits: impl Iterator<Item = Hit<'a>>,
    active: Option<usize>,
) -> Option<usize> {
    let Some(lead) = hits.next() else {
        ui.weak(tr!(
            "No matching source is available. Search again.",
            "未找到可核对的出处，请重新检索。"
        ));
        return None;
    };
    let mut clicked = excerpt(ui, &lead, active, true);
    let mut groups: Vec<Vec<Hit<'_>>> = Vec::new();
    for hit in hits {
        if let Some(group) = groups
            .iter_mut()
            .find(|group| same_document(group[0].source, hit.source))
        {
            group.push(hit);
        } else {
            groups.push(vec![hit]);
        }
    }
    if groups.is_empty() {
        return clicked;
    }
    ui.add_space(9.);
    kit::section(ui, tr!("Other matches", "其他匹配"));
    let key = ui.make_persistent_id("last-linked-match");
    let changed = ui.data_mut(|data| {
        let old = data.get_temp::<Option<usize>>(key);
        data.insert_temp(key, active);
        old != Some(active)
    });
    for group in groups {
        let first = &group[0];
        let count = group.len();
        let name = if same_document(lead.source, first.source) {
            tr!("In this document", "同一文档")
        } else {
            first.title
        };
        CollapsingHeader::new(format!("{name} · {count}"))
            .id_salt(("matches", first.index))
            .open((changed && group.iter().any(|hit| active == Some(hit.index))).then_some(true))
            .show(ui, |ui| {
                for hit in &group {
                    clicked = excerpt(ui, hit, active, false).or(clicked);
                    ui.add_space(5.);
                }
            });
    }
    clicked
}
