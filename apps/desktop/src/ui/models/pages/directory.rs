//! Presentation-only indexing. A row always points back to the original, unmodified catalog.
use crate::ui::{brand, kit::{self, icons}, model_menu};
use egui::{Atom, Button, Id, RichText, ScrollArea, TextEdit, Ui};
use rd_core::{tr, trf};
use std::{borrow::Cow, collections::{BTreeMap, HashMap}, fmt::Display};

#[cfg(test)]
mod tests;

/// Keep the mark inside the control so clicking it activates the same named widget.
pub(crate) fn logo(id: &str) -> Atom<'_> {
    Atom::paint(egui::vec2(18., 18.), move |ui, args| brand::paint(ui, args.rect, id))
}

// Only duplicate display names need a tag. Break even a tag collision by ID, not list order.
pub(super) fn compact_account<'a>(
    name: &'a str, id: impl Display, mut twins: impl Iterator<Item = String>,
) -> Cow<'a, str> {
    let Some(first) = twins.next() else { return Cow::Borrowed(name) };
    let id = id.to_string();
    let tag = &id[id.len().saturating_sub(6)..];
    let earlier = std::iter::once(first).chain(twins)
        .filter(|other| other.ends_with(tag) && other < &id).count();
    if earlier == 0 {
        format!("{name} · {tag}").into()
    } else {
        format!("{name} · {tag}-{}", earlier + 1).into()
    }
}

pub(super) fn contains(text: &str, needle: &str) -> bool {
    needle.is_empty() || text.as_bytes().windows(needle.len())
        .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
}

fn search_input(ui: &mut Ui, query: &mut String, hint: &str) -> bool {
    ui.horizontal(|ui| {
        let clear = !query.is_empty();
        let width = ui.available_width() - if clear { 36. } else { 0. };
        let edit = ui.add(TextEdit::singleline(query).desired_width(width.max(24.)).hint_text(hint))
            .accessible_name(hint);
        if clear && kit::tool(ui, icons::X, tr!("Clear search", "清空搜索")).clicked() {
            query.clear();
            edit.request_focus();
            return true;
        }
        edit.changed()
    }).inner
}

pub(super) fn search(ui: &mut Ui, hint: &str) -> (String, bool) {
    let id = ui.make_persistent_id("directory-search");
    let mut query = ui.data(|data| data.get_temp::<String>(id)).unwrap_or_default();
    let changed = search_input(ui, &mut query, hint);
    if changed {
        ui.data_mut(|data| data.insert_temp(id, query.clone()));
    }
    (query, changed)
}

/// Keep filters outside the virtualized area, including when embedded in Settings' main scroller.
pub(super) fn rows(ui: &mut Ui, count: usize, limit: usize, reset: bool, mut row: impl FnMut(&mut Ui, usize)) {
    let height = ui.spacing().interact_size.y.max(30.);
    let stride = height + ui.spacing().item_spacing.y;
    let mut scroll = ScrollArea::vertical().id_salt("directory-rows")
        .max_height(stride * limit as f32).min_scrolled_height(stride * limit.min(4) as f32)
        .auto_shrink([false, true]);
    if reset { scroll = scroll.vertical_scroll_offset(0.); }
    scroll.show_rows(ui, height, count, |ui, range| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        if count > limit { ui.set_max_width((ui.available_width() - 9.).max(1.)); }
        for index in range {
            ui.horizontal(|ui| {
                ui.set_min_height(height);
                row(ui, index);
            });
        }
    });
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Supplier(usize),
    Publisher(&'static str),
}

#[derive(Clone)]
struct Group {
    name: String,
    models: Vec<(usize, Option<&'static str>)>,
    open: bool,
}

#[derive(Clone, Copy)]
enum Row {
    Heading(usize, usize),
    Model(usize),
}

#[derive(Clone, Default)]
struct Directory {
    source: Option<Id>,
    groups: Vec<Group>,
    publishers: BTreeMap<&'static str, usize>,
    query: String,
    filter: Filter,
    rows: Vec<Row>,
    matches: usize,
}

impl Directory {
    // Keep first-seen order (including recent/favorite models). Cache only derived metadata,
    // never the enable state, source paths, or a second copy of the offered model IDs.
    fn sync(&mut self, ids: &[String]) -> bool {
        let other = tr!("Other", "其他");
        let source = Id::unique((ids, other));
        if self.source == Some(source) { return false; }
        self.source = Some(source);
        let previous = match self.filter {
            Filter::Supplier(i) => Some(std::mem::take(&mut self.groups[i].name)),
            _ => None,
        };
        self.groups.clear();
        self.publishers.clear();
        let mut positions = HashMap::new();
        let mut mixed = false;
        for (index, id) in ids.iter().enumerate() {
            let publisher = brand::vendor(id);
            let prefix = id.split_once('/').map(|(prefix, _)| prefix).filter(|s| !s.is_empty());
            let name = prefix.or(publisher).unwrap_or(other);
            let group = *positions.entry(name).or_insert_with(|| {
                self.groups.push(Group { name: name.to_owned(), models: Vec::new(), open: true });
                self.groups.len() - 1
            });
            self.groups[group].models.push((index, publisher));
            if let Some(brand) = publisher {
                *self.publishers.entry(brand).or_default() += 1;
                mixed |= !brand.eq_ignore_ascii_case(name);
            }
        }
        if !mixed { self.publishers.clear(); }
        if self.groups.len() > 3 && ids.len() > 12 {
            for group in &mut self.groups[1..] { group.open = false; }
        }
        if let Some(previous) = previous {
            self.filter = positions.get(previous.as_str()).copied().map_or(Filter::All, Filter::Supplier);
        } else if let Filter::Publisher(name) = self.filter && !self.publishers.contains_key(name) {
            self.filter = Filter::All;
        }
        self.project(ids);
        true
    }

    fn browsing(&self) -> bool {
        self.filter == Filter::All && self.query.trim().is_empty()
    }

    fn project(&mut self, ids: &[String]) {
        self.rows.clear();
        self.matches = 0;
        let browsing = self.browsing();
        let query = self.query.trim();
        for (i, group) in self.groups.iter().enumerate() {
            if let Filter::Supplier(selected) = self.filter && i != selected { continue; }
            let heading = self.rows.len();
            self.rows.push(Row::Heading(i, 0));
            let mut count = 0;
            let supplier_match = contains(&group.name, query);
            for &(index, publisher) in &group.models {
                if let Filter::Publisher(selected) = self.filter && publisher != Some(selected) { continue; }
                if !supplier_match && !contains(&ids[index], query)
                    && !publisher.is_some_and(|name| contains(name, query)) { continue; }
                count += 1;
                if !browsing || group.open { self.rows.push(Row::Model(index)); }
            }
            if count == 0 {
                self.rows.pop();
            } else {
                self.matches += count;
                self.rows[heading] = Row::Heading(i, count);
            }
        }
    }

    fn suppliers(&mut self, ui: &mut Ui, width: f32) -> bool {
        let all = tr!("All providers", "全部供应商");
        let current = match self.filter {
            Filter::All => format!("{all} · {}", self.groups.len()),
            Filter::Supplier(i) => self.groups[i].name.clone(),
            Filter::Publisher(name) => trf!("Brand · {name}", "品牌 · {name}"),
        };
        let mut picked = self.filter;
        model_menu::combo("catalog-provider", width, &current, None).height(400.)
            .show_ui(ui, |ui| {
                ui.set_width(width.max(218.));
                let (query, reset) = if self.groups.len() + self.publishers.len() > 8 {
                    search(ui, tr!("Find a provider or brand", "查找供应商或品牌"))
                } else { (String::new(), false) };
                if ui.selectable_label(self.filter == Filter::All, all).clicked() {
                    picked = Filter::All;
                    ui.close();
                }
                let entries: Vec<_> = self.groups.iter().enumerate()
                    .map(|(i, group)| (Filter::Supplier(i), group.name.as_str(), group.models.len()))
                    .chain(self.publishers.iter().map(|(&name, &count)| (Filter::Publisher(name), name, count)))
                    .filter(|(_, name, _)| contains(name, query.trim())).collect();
                if entries.is_empty() { kit::muted(ui, tr!("No matching providers", "没有匹配的供应商")); }
                rows(ui, entries.len(), 7, reset, |ui, index| {
                    let (filter, name, count) = entries[index];
                    let tag = match filter {
                        Filter::Publisher(_) => trf!("Brand · {count}", "品牌 · {count}"),
                        _ => count.to_string(),
                    };
                    let button = Button::selectable(self.filter == filter,
                        (logo(name), name, Atom::grow(), RichText::new(tag).small().weak()))
                        .truncate().min_size(egui::vec2(ui.available_width(), 28.));
                    if ui.add(button).on_hover_text(name).clicked() {
                        picked = filter;
                        ui.close();
                    }
                });
            }).response.accessible_name(&current).on_hover_text(&current);
        let changed = picked != self.filter;
        self.filter = picked;
        changed
    }

    fn toolbar(&mut self, ui: &mut Ui) -> bool {
        let suppliers = self.groups.len() > 1 || !self.publishers.is_empty();
        let width = ui.available_width();
        let side_by_side = width >= 380.;
        let hint = tr!("Filter models", "筛选模型");
        let mut changed = false;
        if suppliers && !side_by_side { changed = self.suppliers(ui, width); }
        ui.horizontal(|ui| {
            if suppliers && side_by_side {
                let picker = (width * 0.34).clamp(155., 236.);
                changed |= ui.scope(|ui| {
                    ui.set_width(picker);
                    self.suppliers(ui, picker)
                }).inner;
            }
            changed |= search_input(ui, &mut self.query, hint);
        });
        changed
    }
}

/// Supply the untouched catalog index and ID, even when displaying a filtered or folded list.
pub(crate) fn models(ui: &mut Ui, ids: &[String], mut row: impl FnMut(&mut Ui, usize, &str)) {
    let id = ui.make_persistent_id("model-directory");
    let mut directory = ui.data_mut(|data| data.remove_temp::<Directory>(id)).unwrap_or_default();
    let mut reset = directory.sync(ids);
    if (ids.len() > 4 || directory.groups.len() > 1 || !directory.browsing()) && directory.toolbar(ui) {
        directory.project(ids);
        reset = true;
    }
    if directory.matches == 0 {
        kit::muted(ui, tr!("No matching models", "没有匹配的模型"));
    } else {
        let mut toggle = None;
        rows(ui, directory.rows.len(), 8, reset, |ui, pos| match directory.rows[pos] {
            Row::Heading(i, count) => {
                let group = &directory.groups[i];
                let name = &group.name;
                if directory.browsing() && directory.groups.len() > 1 {
                    let caret = if group.open { icons::CARET_DOWN } else { icons::CARET_RIGHT };
                    let button = Button::new((kit::icon(caret).weak(), kit::row_text(kit::emphasis(name, 13.)),
                        RichText::new(count.to_string()).small().weak(), Atom::grow()))
                        .frame_when_inactive(false).gap(7.).truncate()
                        .min_size(egui::vec2(ui.available_width(), 28.));
                    if ui.add(button).accessible_name(format!("{name} · {count}")).on_hover_text(name).clicked() {
                        toggle = Some(i);
                    }
                } else {
                    ui.label(kit::emphasis(format!("{name} · {count}"), 13.)).on_hover_text(name);
                }
            }
            Row::Model(index) => {
                let model = &ids[index];
                ui.push_id(model, |ui| row(ui, index, model));
            }
        });
        if let Some(i) = toggle {
            directory.groups[i].open = !directory.groups[i].open;
            directory.project(ids);
            ui.ctx().request_repaint();
        }
    }
    ui.data_mut(|data| data.insert_temp(id, directory));
}
