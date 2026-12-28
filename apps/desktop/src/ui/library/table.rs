mod groups;
#[cfg(test)]
mod group_tests;

use super::{Panel, columns::Columns, grid::byline, reading_badge, reading_icon, report_excerpt, toolbar::filtered};
use crate::{
    desk::Desk,
    flow::library::{Command, Flow, GroupKind},
    ui::{kit::{self, icons}, shell::Section},
};
use egui::{Button, Key, Label, TextEdit, Ui, vec2};
use rd_core::{Revision, tr, trf};
use rd_library::{Catalog, LibraryQuery, ReadState};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Default)]
pub(super) struct Thumbnails {
    textures: HashMap<Revision, Result<egui::TextureHandle, String>>,
    pending: HashSet<Revision>,
    order: VecDeque<Revision>,
}

impl Thumbnails {
    pub(super) fn accept(
        &mut self,
        ctx: &egui::Context,
        sha: Revision,
        image: rd_core::Result<egui::ColorImage>,
    ) {
        self.pending.remove(&sha);
        if self.order.len() >= 64
            && let Some(old) = self.order.pop_front()
        {
            self.textures.remove(&old);
        }
        self.order.push_back(sha);
        self.textures.insert(
            sha,
            image
                .map(|img| ctx.load_texture(sha.to_string(), img, egui::TextureOptions::LINEAR))
                .map_err(|e| e.to_string()),
        );
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        sha: Revision,
        bounds: egui::Vec2,
    ) -> Option<egui::Response> {
        match self.textures.get(&sha) {
            Some(Ok(texture)) => {
                let size = texture.resolution_vec2();
                let scale = (bounds.x / size.x).min(bounds.y / size.y);
                return Some(ui.image((texture.id(), size * scale)));
            }
            Some(Err(error)) => {
                ui.add(Label::new(kit::icon(icons::FILE_PDF).weak()).selectable(false))
                    .accessible_name(tr!("Preview unavailable", "预览不可用"))
                    .on_hover_text(error);
            }
            None => {
                if self.pending.len() < 2 && self.pending.insert(sha) {
                    flow.send(Command::Thumbnail(sha));
                }
                ui.spinner();
            }
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Facets {
    years: BTreeSet<String>,
    venues: BTreeSet<String>,
    ccfs: BTreeSet<String>,
    categories: groups::List,
    tags: groups::List,
    reading: [usize; 3],
    name: Option<String>,
}

impl Facets {
    pub(super) fn update(&mut self, book: &Catalog, categories: &[String], tags: &[String]) {
        self.years.clear();
        self.venues.clear();
        self.categories.rows = counts(book.papers.iter().map(|p| p.folders.as_slice()), categories);
        self.tags.rows = counts(book.papers.iter().map(|p| p.tags.as_slice()), tags);
        self.reading.fill(0);
        for p in &book.papers {
            if !p.meta.year.is_empty() {
                self.years.insert(p.meta.year.clone());
            }
            if !p.meta.venue.is_empty() {
                self.venues.insert(p.meta.venue.clone());
            }
            if !p.meta.ccf_rank.is_empty() {
                self.ccfs.insert(p.meta.ccf_rank.clone());
            }
            self.reading[p.status as usize] += 1;
        }
    }
}

// A repeated tag in a report still represents one paper, not two hits.
fn counts<'a>(groups: impl Iterator<Item = &'a [String]>, saved: &'a [String]) -> Vec<(String, usize)> {
    let mut totals: HashMap<&str, (usize, Option<usize>)> = HashMap::new();
    for name in saved.iter().filter(|s| !s.trim().is_empty()) {
        totals.entry(name).or_default();
    }
    for (paper, names) in groups.enumerate() {
        for name in names.iter().filter(|s| !s.trim().is_empty()) {
            let (count, last) = totals.entry(name).or_default();
            if last.replace(paper) != Some(paper) {
                *count += 1;
            }
        }
    }
    let mut rows: Vec<_> = totals
        .into_iter()
        .map(|(key, (n, _))| (key.to_owned(), n))
        .collect();
    rows.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
    rows
}

fn group(ui: &mut Ui, name: &str) {
    ui.add_space(9.);
    ui.horizontal(|ui| {
        ui.add_space(8.);
        ui.label(kit::emphasis(name, 13.).color(ui.visuals().weak_text_color()));
    });
}

fn facet(ui: &mut Ui, active: bool, glyph: &'static str, name: &str, count: usize) -> bool {
    kit::nav_row(ui, active, glyph, name, Some(&count.to_string())).on_hover_text(name).clicked()
}

fn choice<'a>(
    ui: &mut Ui,
    glyph: &'static str,
    all: &str,
    current: &mut String,
    options: impl ExactSizeIterator<Item = &'a String>,
) -> bool {
    let width = ui.available_width();
    let mut changed = false;
    let response = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !current.is_empty() {
                let clear = trf!("Remove filter: {}", "取消筛选：{}", current);
                if kit::tool(ui, icons::X, &clear).clicked() {
                    current.clear();
                    changed = true;
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let active = !current.is_empty();
                let caption = if active { current.as_str() } else { all };
                let button = Button::selectable(active, (
                    kit::icon(glyph).size(16.).weak(), kit::row_text(caption), egui::Atom::grow(),
                    kit::icon(icons::CARET_DOWN).size(13.).weak(),
                )).gap(5.).min_size(vec2(ui.available_width(), 32.))
                    .stroke(egui::Stroke::NONE).truncate();
                ui.add_enabled(options.len() > 0 || active, button)
                    .accessible_name(caption).on_hover_text(caption)
            }).inner
        }).inner
    }).inner;
    egui::Popup::menu(&response).show(|ui| {
        ui.set_width(width.clamp(270., 400.).min((ui.ctx().content_rect().width() - 32.).max(1.)));
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        if ui.selectable_label(current.is_empty(), all).clicked() {
            current.clear();
            changed = true;
            ui.close();
        }
        egui::ScrollArea::vertical().max_height(258.).show(ui, |ui| {
            for name in options {
                if ui.selectable_label(name == current, name).on_hover_text(name).clicked() {
                    current.clone_from(name);
                    changed = true;
                    ui.close();
                }
            }
        });
    });
    changed
}

impl Panel {
    /// Return true for explicit filter picks even if they reselect the current value.
    pub(super) fn facets(&mut self, ui: &mut Ui, cx: &mut Desk) -> bool {
        if !self.issues.is_empty() {
            group(ui, &trf!("Index issues · {}", "索引提示 · {}", self.issues.len()));
            egui::ScrollArea::vertical().id_salt("library-issues").max_height(112.).show(ui, |ui| {
                for issue in &self.issues {
                    ui.colored_label(ui.visuals().warn_fg_color, issue);
                }
            });
        }
        // Never offer to edit hidden hits while a new search or project is taking over.
        let browsing = self.page == super::Page::Papers && !cx.reading && !self.report_mode
            && !(self.chat_open() && cx.paired.is_some());
        let selection = (browsing && cx.section == Section::Library && !self.waiting_for_results())
            .then_some(&self.selection)
            .into_iter()
            .flatten()
            .filter_map(|id| self.rows.get(id).map(|&i| &self.catalog.papers[i]));
        ui.add_space(8.);
        let mut applied = false;
        let query = &mut self.view.query;
        ui.horizontal(|ui| {
            ui.add_space(6.);
            ui.label(kit::emphasis(tr!("Browse", "浏览"), 13.).color(ui.visuals().weak_text_color()));
            if filtered(query) || !query.text.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::tool(ui, icons::ERASER, tr!("Clear search and filters", "清空搜索与筛选")).clicked() {
                        *query = LibraryQuery { order: query.order, reverse: query.reverse, area: query.area, ..Default::default() };
                        self.evidence_view = false;
                        applied = true;
                    }
                });
            }
        });
        if facet(
            ui,
            browsing && !filtered(query) && query.text.is_empty(),
            icons::BOOKS,
            tr!("All papers", "全部文献"),
            self.catalog.papers.len(),
        ) {
            *query = LibraryQuery { order: query.order, reverse: query.reverse, area: query.area, ..Default::default() };
            self.evidence_view = false;
            applied = true;
        }
        for (kind, list, current) in [
            (GroupKind::Category, &mut self.filters.categories, &mut query.folder),
            (GroupKind::Tag, &mut self.filters.tags, &mut query.tag),
        ] {
            applied |= ui.push_id(("library-groups", self.bound, kind), |ui| {
                list.show(ui, kind, current, selection.clone(), &mut self.flow)
            }).inner;
        }
        if !self.catalog.papers.is_empty() {
            group(ui, tr!("Reading status", "阅读进度"));
            for state in [ReadState::Unread, ReadState::Paused, ReadState::Read] {
                let selected = query.status == Some(state);
                let count = self.filters.reading[state as usize].to_string();
                let color = super::status_color(ui, state);
                if kit::colored_nav_row(ui, selected, reading_icon(state), state.label(), Some(&count), color)
                    .on_hover_text(state.label()).clicked()
                {
                    query.status = (!selected).then_some(state);
                    applied = true;
                }
            }
            group(ui, tr!("Publication", "出版信息"));
            applied |= choice(ui, icons::CALENDAR, tr!("All years", "全部年份"), &mut query.year, self.filters.years.iter().rev());
            applied |= choice(ui, icons::BOOK_OPEN, tr!("All venues", "全部会议期刊"), &mut query.venue, self.filters.venues.iter());
            applied |= choice(ui, icons::TAG, tr!("All CCF ratings", "全部 CCF 评级"), &mut query.ccf, self.filters.ccfs.iter());
        }
        if !self.view.saved.is_empty() {
            group(ui, tr!("Saved filters", "智能筛选"));
            let mut remove = None;
            for (name, saved) in &self.view.saved {
                ui.horizontal(|ui| {
                    let size = vec2((ui.available_width() - 38.).max(1.), 33.);
                    let selected = ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
                        kit::fixed_nav_row(ui, saved == query, icons::FUNNEL, name, None).on_hover_text(name).clicked()
                    }).inner;
                    if selected {
                        query.clone_from(saved);
                        applied = true;
                    }
                    if kit::tool(ui, icons::X, tr!("Remove filter and keep papers", "移除此筛选，不删除文献")).clicked() {
                        remove = Some(name.clone());
                    }
                });
            }
            if let Some(key) = remove {
                self.view.saved.remove(&key);
            }
        }
        ui.add_space(8.);
        let name_id = ui.make_persistent_id("saved-filter-name");
        if let Some(name) = &mut self.filters.name {
            let label = tr!("Filter name", "筛选名称");
            ui.add(TextEdit::singleline(name).id(name_id)
                .desired_width(f32::INFINITY).hint_text(label)).accessible_name(label);
            let name = name.trim();
            let duplicate = self.view.saved.contains_key(name);
            let close = ui.horizontal(|ui| {
                let save = ui.add_enabled_ui(!name.is_empty() && !duplicate, |ui| {
                    kit::action(ui, icons::CHECK, tr!("Save filter", "保存筛选"))
                }).inner.clicked();
                if save {
                    self.view.saved.insert(name.to_owned(), query.clone());
                }
                save || kit::tool(ui, icons::X, tr!("Cancel", "取消")).clicked()
            }).inner;
            if duplicate {
                kit::muted(ui, tr!("This name is already in use.", "已存在同名筛选。"));
            }
            if close {
                self.filters.name = None;
            }
        } else if kit::nav_row(ui, false, icons::PLUS, tr!("Save current filter", "保存当前筛选"), None).clicked() {
            self.filters.name = Some(String::new());
            ui.memory_mut(|m| m.request_focus(name_id));
            ui.ctx().request_repaint();
        }
        applied
    }

    pub(super) fn choose(&mut self, index: usize, add: bool, range: bool) {
        self.source_generation = self.source_generation.wrapping_add(1);
        let id = self.hits[index].paper;
        if !add {
            self.selection.clear();
        }
        if range && let Some(start) = self.range_origin.or(self.active_row) {
            self.range_origin = Some(start);
            self.selection.extend(
                self.hits[start.min(index)..=start.max(index)]
                    .iter()
                    .map(|h| h.paper),
            );
        } else if !add || !self.selection.remove(&id) {
            self.selection.insert(id);
        }
        self.active_row = if self.selection.contains(&id) {
            Some(index)
        } else {
            self.hits
                .iter()
                .position(|h| self.selection.contains(&h.paper))
        };
        self.view.current = self.active_row.map(|i| self.hits[i].paper);
        if !range {
            self.range_origin = self.active_row;
        }
    }

    fn keyboard(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if self.imports.open
            || !ui.is_enabled()
            || ui.memory(|m| m.focused().is_some() || !m.is_above_modal_layer(ui.layer_id()))
            || ui.ctx().any_popup_open()
        {
            return;
        }
        let (delta, space, enter, shift) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowDown) as isize - i.key_pressed(Key::ArrowUp) as isize,
                i.key_down(Key::Space),
                i.modifiers == egui::Modifiers::NONE && i.key_pressed(Key::Enter),
                i.modifiers.shift,
            )
        });
        if delta != 0 && !self.hits.is_empty() {
            let next = self.active_row.map_or(0, |i| i.saturating_add_signed(delta))
                .min(self.hits.len() - 1);
            self.choose(next, false, shift);
            self.scroll_to = Some(next);
        }
        if enter && !self.waiting_for_results() && let Some(i) = self.active_row {
            self.open_hit(i, cx);
        }
        if space || self.preview {
            self.preview = space;
            if space
                && let Some(id) = self.view.current
                && let Some(p) = self.catalog.paper(id)
            {
                egui::Window::new(tr!("Preview · Release Space to close", "临时预览 · 松开空格关闭"))
                    .default_width(540.)
                    .collapsible(false)
                    .vscroll(true)
                    .show(ui.ctx(), |ui| {
                        let title = self.display_titles.get(&p.id).map_or(p.meta.title.as_str(), String::as_str);
                        ui.add(Label::new(kit::emphasis(title, 18.)).wrap());
                        let info = byline(p, title, &Columns::default(), p.meta.sha.and_then(|sha| self.progress.get(&sha)));
                        if !info.is_empty() {
                            ui.weak(info);
                        }
                        ui.horizontal(|ui| reading_badge(ui, p.status, false));
                        if let Some(hit) = self.active_row.and_then(|i| self.hits.get(i))
                            && !hit.snippet.is_empty()
                        {
                            ui.label(&hit.snippet);
                        }
                        if let Some(text) = p.reports.iter().find_map(|id| self.catalog.note(*id))
                            .map(|n| report_excerpt(&n.preview)).filter(|s| !s.is_empty())
                        {
                            ui.separator();
                            ui.label(text);
                        }
                        if !p.note.is_empty() {
                            ui.label(&p.note);
                        }
                    });
            }
        }
    }

    pub(super) fn show_table(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.loading && self.landing() {
            self.empty_library(ui, cx);
            return;
        }
        self.toolbar(ui);
        if self.evidence_mode() {
            self.evidence_bar(ui, cx);
        } else if !self.hits.is_empty() && !self.waiting_for_results() {
            // Export stays reachable, and scoped to these hits, from the
            // plain Exact table as well; its owner rechecks the set.
            ui.horizontal_wrapped(|ui| self.transfer_menu(ui, cx));
            ui.add_space(4.);
        }
        if self.hits.is_empty() {
            if !self.waiting_for_results() {
                self.no_results(ui);
            }
            return;
        }
        self.keyboard(ui, cx);
        if let Some((index, action)) = self.publications(ui) {
            self.row_action(index, action, ui.ctx(), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::PaperId;

    #[test]
    fn a_long_venue_leaves_the_clear_action_visible_and_clickable() {
        use egui::{Event, Modifiers, PointerButton, RawInput, Rect, Shape};
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let name = "International conference on information retrieval".to_owned();
        let mut current = name.clone();
        let mut clear = None;
        for pressed in [None, Some(true), Some(false)] {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(176., 100.));
            let mut input = RawInput { screen_rect: Some(screen), ..Default::default() };
            if let Some(pressed) = pressed {
                let pos = clear.expect("visible clear button");
                input.events = vec![Event::PointerMoved(pos), Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                }];
            }
            let output = ctx.run_ui(input, |ui| {
                choice(ui, icons::BOOK_OPEN, "All venues", &mut current, std::iter::once(&name));
            });
            if pressed.is_none() {
                clear = output.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == icons::X && !t.galley.elided
                        && screen.intersect(s.clip_rect).contains_rect(t.galley.rect.translate(t.pos.to_vec2())) =>
                        Some(t.pos + t.galley.size() * 0.5),
                    _ => None,
                });
            }
            output.drop_without_applying_deltas();
        }
        assert!(current.is_empty());
        assert!(!ctx.any_popup_open());
    }

    #[test]
    fn shrinking_a_shift_selection_keeps_its_origin_when_direction_changes() {
        let mut panel = Panel::default();
        let papers = [PaperId::new(), PaperId::new(), PaperId::new(), PaperId::new()];
        panel.accept_results(papers.iter().map(|&paper| rd_library::Hit {
            paper,
            note: None,
            page: None,
            field: rd_library::HitField::Unfiltered,
            snippet: String::new(),
        }).collect());
        panel.choose(1, false, false);
        panel.choose(3, false, true);
        panel.choose(2, false, true);
        assert_eq!(panel.selection, BTreeSet::from([papers[1], papers[2]]));
        panel.choose(0, false, true);
        assert_eq!(panel.selection, BTreeSet::from([papers[0], papers[1]]));
        assert_eq!(panel.view.current, Some(papers[0]));
    }
}
