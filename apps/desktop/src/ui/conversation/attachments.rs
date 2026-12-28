//! Namespaced mentions only bind an explicitly selected row. Draft text is not a grant.
use super::*;
use crate::{desk::Desk, flow::{focus::Filter, library::references::References}};
use egui::{Key, Modifiers, Ui};
use rd_core::{DocumentId, PaperId, ProjectId, tr};
use rd_library::Note;
use std::collections::HashSet;

#[derive(Clone, Copy)]
enum Item<'a> { Paper(&'a PaperInfo), Note(&'a Note) }

fn note_candidates<'a>(book: &'a rd_library::Catalog, term: &str, eligible: impl Fn(&Note) -> bool) -> Vec<&'a Note> {
    let mut best = Vec::with_capacity(5);
    let term = term.trim().as_bytes();
    let rank = |name: &str| {
        let name = name.as_bytes();
        if term.is_empty() { Some(3) }
        else if name.eq_ignore_ascii_case(term) { Some(0) }
        else if name.get(..term.len()).is_some_and(|s| s.eq_ignore_ascii_case(term)) { Some(1) }
        else { name.windows(term.len()).any(|s| s.eq_ignore_ascii_case(term)).then_some(2) }
    };
    for note in book.notes.iter().filter(|n| eligible(n)) {
        let stem = note.path.as_path().file_stem().and_then(|n| n.to_str());
        let Some(score) = rank(&note.title).into_iter().chain(stem.and_then(rank)).min() else { continue; };
        let at = best.partition_point(|(n, _)| *n <= score);
        if at < 5 {
            best.truncate(4);
            best.insert(at, (score, note));
        }
        if best.len() == 5 && (term.is_empty() || best[4].0 == 0) { break; }
    }
    best.into_iter().map(|(_, n)| n).collect()
}

fn note_name(note: &Note) -> &str {
    if !note.title.trim().is_empty() { &note.title }
    else { note.path.as_path().file_stem().and_then(|n| n.to_str()).unwrap_or(tr!("Note", "笔记")) }
}

fn chips(ui: &mut Ui, cx: &Desk, papers: &mut Vec<PaperId>, refs: &mut References) {
    if papers.is_empty() && !refs.has_notes() { return; }
    egui::ScrollArea::vertical().id_salt("selected-sources")
        .min_scrolled_height(0.).max_height((ui.ctx().content_rect().height() * 0.21).clamp(66., 167.))
        .auto_shrink([false, true]).show(ui, |ui| {
            papers.retain(|id| {
                let item = cx.papers.iter().find(|p| p.id == *id);
                let icon = if item.is_some_and(|p| p.sha.is_some()) { icons::FILE_PDF } else { icons::BOOKS };
                let name = item.map_or(tr!("Unavailable paper", "文献已失效"), |p| if p.title.is_empty() { &p.key } else { &p.title });
                let tagged;
                let label = if let Some(domain) = refs.domain(*id) {
                    tagged = format!("{}{name}", domain.tag());
                    tagged.as_str()
                } else { name };
                let pill = ui.scope(|ui| studio::compact_pill(ui, ui.make_persistent_id(id), icon, label));
                if let Some(p) = item {
                    pill.response.on_hover_ui(|ui| {
                        ui.label(cx.paper_lookup.display_name(p).unwrap_or(&p.key));
                    });
                }
                !pill.inner
            });
            refs.retain_papers(papers);
            refs.retain_notes(|domain, id: DocumentId| {
                let note = cx.note_catalog.as_ref().and_then(|c| c.note(id)).filter(|n| domain.includes(n, cx));
                let name = note.map_or(tr!("Unavailable note", "笔记已失效"), note_name);
                let pill = ui.scope(|ui| studio::compact_pill(ui, ui.make_persistent_id(id), icons::NOTEBOOK, &format!("{}{name}", domain.tag())));
                if let Some(n) = note { pill.response.on_hover_ui(|ui| { ui.label(n.path.to_string()); }); }
                !pill.inner
            });
        });
}

fn select_key(ui: &mut Ui, key: egui::Id, count: usize, enabled: bool) -> (usize, bool) {
    let mut position = ui.data(|d| d.get_temp::<usize>(key)).unwrap_or_default().min(count.saturating_sub(1));
    let mut moved = false;
    if enabled && count > 0 {
        ui.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                position = (position + 1) % count;
                moved = true;
            } else if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                position = (position + count - 1) % count;
                moved = true;
            }
        });
    }
    if moved { ui.data_mut(|d| d.insert_temp(key, position)); }
    (position, moved)
}

pub(crate) struct Composer<'a> {
    pub query: &'a mut String,
    pub papers: &'a mut Vec<PaperId>,
    pub references: &'a mut References,
    pub focus: &'a mut bool,
    pub editor: egui::Id,
    pub composing: bool,
    pub enter: bool,
    pub project: Option<ProjectId>,
    pub filter: &'a Filter,
}

/// Return true while the mention owns Enter, including a no-match or just-committed frame.
pub(crate) fn mentions(ui: &mut Ui, cx: &Desk, input: Composer<'_>, subset: impl FnOnce() -> Option<HashSet<PaperId>>) -> bool {
    let Composer { query, papers, references, focus, editor, composing, enter, project, filter } = input;
    chips(ui, cx, papers, references);
    let Some((start, token)) = trailing_mention(query) else { return false; };
    let keyboard = ui.memory(|m| m.has_focus(editor)) && !composing && !ui.ctx().any_popup_open();
    let scope = qualified(token);
    let domain = scope.map(|(d, _)| d).unwrap_or(if project.is_some() { Domain::Project } else { Domain::Library });
    let needle = scope.map_or(token, |(_, name)| name).trim();
    let project = match domain { Domain::Library => None, Domain::Project => Some(cx.project_id) };
    let allowed = subset();
    let blocked = domain == Domain::Project && !cx.has_project();
    let mut options = Vec::with_capacity(11);
    if !blocked {
        let rows = candidates(&cx.paper_lookup, &cx.papers, project.as_ref(), needle, papers, |index, id| {
            allowed.as_ref().is_none_or(|ids| ids.contains(&id))
                && (!filter.active() || cx.note_catalog.as_ref().and_then(|c| c.papers.get(index))
                    .is_some_and(|p| p.id == id && filter.paper(p)))
        });
        let notes = if let Some(book) = &cx.note_catalog && allowed.is_none() {
            note_candidates(book, needle, |n| domain.includes(n, cx) && !references.contains_note(n.id) && filter.note(n))
        } else { vec![] };
        let mut papers = rows.into_iter();
        let mut notes = notes.into_iter();
        loop {
            let (paper, note) = (papers.next(), notes.next());
            if paper.is_none() && note.is_none() { break; }
            if let Some(p) = paper { options.push(Item::Paper(p)); }
            if let Some(n) = note { options.push(Item::Note(n)); }
        }
    }
    if scope.is_none() && options.is_empty() && !token.is_empty() { return false; }
    let key = editor.with(("mention", start, token));
    let (cursor, moved) = select_key(ui, key, options.len(), keyboard);
    let mut choose = (enter && keyboard).then_some(cursor);
    let mut prefix = None;
    let mut cancel = keyboard && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    egui::Frame::NONE.fill(ui.visuals().faint_bg_color).corner_radius(9).inner_margin(7).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            for (which, glyph) in [(Domain::Project, icons::FOLDER), (Domain::Library, icons::BOOKS)] {
                if kit::choice(ui, domain == which, glyph, which.tag()).clicked() { prefix = Some(which); }
            }
            cancel |= kit::tool(ui, icons::X, tr!("Cancel reference", "取消引用")).clicked();
        });
        if options.is_empty() {
            ui.weak(if blocked { tr!("Open a project to reference its sources.", "打开课题后可引用其中的资料。") }
                else { tr!("No matching items. Change the name or filter.", "没有匹配条目，请修改名称或筛选条件。") });
            return;
        }
        let filename_query = needle.to_lowercase();
        egui::ScrollArea::vertical().id_salt(key).auto_shrink([false,true]).min_scrolled_height(24.)
            .max_height((ui.ctx().content_rect().height() * 0.22).clamp(84., 185.)).show(ui, |ui| {
                for (i, item) in options.iter().enumerate() {
                    let (label, glyph, detail) = match item {
                        Item::Paper(p) => {
                            let file = cx.paper_lookup.display_name(p).unwrap_or_default();
                            let name = if !filename_query.is_empty() && file.to_lowercase().contains(&filename_query) { file }
                                else if p.title.is_empty() { &p.key } else { &p.title };
                            (name, if p.sha.is_some() { icons::FILE_PDF } else { icons::BOOKS }, tr!("Paper", "论文"))
                        }
                        Item::Note(n) => (note_name(n), icons::NOTEBOOK, tr!("Note", "笔记")),
                    };
                    let duplicate = options.iter().enumerate().any(|(j, other)| j != i && match (item, other) {
                        (Item::Paper(p), Item::Paper(q)) => p.title == q.title,
                        (Item::Note(n), Item::Note(m)) => note_name(n) == note_name(m),
                        _ => false,
                    });
                    let distinct;
                    let shown = if duplicate {
                        distinct = match item {
                            Item::Paper(p) => format!("{}  ·  {label}", p.key),
                            Item::Note(n) => format!("{}  ·  {label}", n.path),
                        };
                        distinct.as_str()
                    } else { label };
                    let response = ui.push_id(i, |ui| kit::document_row(ui, i == cursor, glyph, shown, Some(detail))).inner;
                    if moved && i == cursor { response.scroll_to_me(None); }
                    if response.on_hover_ui(|ui| {
                        match item {
                            Item::Paper(p) => {
                                ui.label(&p.title);
                                ui.weak(cx.paper_lookup.display_name(p).unwrap_or(&p.key));
                            }
                            Item::Note(n) => { ui.label(n.path.to_string()); }
                        }
                    }).clicked() { choose = Some(i); }
                }
            });
    });
    if cancel {
        query.truncate(start);
        *focus = true;
    } else if let Some(domain) = prefix {
        let term = needle.to_owned();
        query.truncate(start);
        query.push_str(domain.tag());
        query.push_str(&term);
        *focus = true;
    } else if let Some(item) = choose.and_then(|i| options.get(i)) {
        let applied = match item {
            Item::Paper(p) => {
                if scope.is_some() && !references.bind_paper(cx, domain, p.id) { false }
                else { apply_choice(query, &cx.papers, project.as_ref(), papers, &p.id) }
            }
            Item::Note(n) => {
                let valid = references.bind_note(cx, domain, n.id);
                if valid { query.truncate(start); }
                valid
            }
        };
        if applied {
            *focus = true;
            ui.data_mut(|d| d.remove::<usize>(key));
        }
    }
    true
}
