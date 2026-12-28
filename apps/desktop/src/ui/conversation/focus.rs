//! One staged source filter shared by the conversation toolbars.
use crate::{
    flow::focus::{section_label, Filter},
    ui::kit::{self, icons},
};
use egui::{
    vec2, Align, Button, Id, Layout, Margin, Popup, PopupCloseBehavior, RectAlign, RichText,
    ScrollArea, TextEdit, Ui,
};
use rd_core::{tr, trf, ProjectId};
use rd_library::{Catalog, LibraryQuery, Note, Paper, ReadState, VenueKind, NOTE_DIRS};
use std::{
    collections::{BTreeSet, HashSet},
    sync::{Arc, Weak},
};

mod fields;
#[cfg(test)]
mod tests;

/// A view may further narrow the catalog to explicit mentions, one note, or current table rows.
#[derive(Clone, Default)]
pub(crate) struct Subset {
    pub(crate) ids: Option<HashSet<rd_core::PaperId>>,
    pub(crate) note: Option<rd_core::DocumentId>,
    pub(crate) pdf_only: bool,
    pub(crate) references: crate::flow::library::references::References,
}

struct Scope<'a> {
    catalog: &'a Arc<Catalog>,
    project: Option<ProjectId>,
    subset: &'a Subset,
    papers: bool,
    notes: bool,
}

impl Scope<'_> {
    fn papers(&self) -> impl Iterator<Item = &Paper> {
        let papers = if self.papers {
            self.catalog.papers.as_slice()
        } else {
            &[]
        };
        papers.iter().filter(move |p| {
            (self.project.is_none_or(|id| p.projects.contains(&id))
                || self.subset.references.allows(p.id, p.meta.sha))
                && (!self.subset.pdf_only || p.meta.sha.is_some())
                && self
                    .subset
                    .ids
                    .as_ref()
                    .is_none_or(|ids| ids.contains(&p.id))
        })
    }

    fn notes(&self) -> impl Iterator<Item = &Note> {
        // The catalog already scopes notes. An all-papers view may still have project notes.
        let notes = if self.notes {
            self.catalog.notes.as_slice()
        } else {
            &[]
        };
        notes.iter().filter(move |n| {
            self.subset.note.is_none_or(|id| n.id == id)
                && (!self.subset.references.has_notes()
                    || self.subset.references.contains_note(n.id))
                && (self.project.is_some() || n.project.is_none())
                && crate::flow::library::noted::visible(n, self.project.is_some())
        })
    }

    fn count(&self, filter: &Filter) -> Counts {
        Counts {
            papers: self
                .papers
                .then(|| self.papers().filter(|p| filter.paper(p)).count()),
            notes: self
                .notes
                .then(|| self.notes().filter(|n| filter.note(n)).count()),
        }
    }

    // Build the list lazily, only for the exact-value field the user opens.
    fn choices(&self, field: Field) -> Vec<String> {
        let mut names = BTreeSet::<&String>::new();
        for p in self.papers() {
            match field {
                Field::Tag => names.extend(&p.tags),
                Field::Folder => names.extend(&p.folders),
                Field::Venue => {
                    names.insert(&p.meta.venue);
                }
            }
        }
        if field != Field::Folder {
            for n in self.notes() {
                match field {
                    Field::Tag => names.extend(&n.metadata.tags),
                    Field::Venue if n.report => {
                        names.insert(&n.metadata.candidate.venue);
                    }
                    _ => {}
                }
            }
        }
        names
            .into_iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy, Default)]
struct Counts {
    papers: Option<usize>,
    notes: Option<usize>,
}

fn papers_label(n: usize) -> String {
    if n == 1 {
        trf!("{n} paper", "{n} 篇文献")
    } else {
        trf!("{n} papers", "{n} 篇文献")
    }
}

fn notes_label(n: usize) -> String {
    if n == 1 {
        trf!("{n} note", "{n} 篇笔记")
    } else {
        trf!("{n} notes", "{n} 篇笔记")
    }
}

fn items_label(n: usize) -> String {
    if n == 1 {
        trf!("{n} item", "{n} 项")
    } else {
        trf!("{n} items", "{n} 项")
    }
}

fn excerpts_label(n: usize) -> String {
    if n == 1 {
        trf!("{n} excerpt", "{n} 条片段")
    } else {
        trf!("{n} excerpts", "{n} 条片段")
    }
}

impl Counts {
    fn empty(self) -> bool {
        self.papers.unwrap_or_default() == 0 && self.notes.unwrap_or_default() == 0
    }

    fn total(self) -> usize {
        self.papers.unwrap_or_default() + self.notes.unwrap_or_default()
    }

    fn show(self, ui: &mut Ui) {
        if let Some(p) = self.papers {
            ui.label(trf!("Papers: {p}", "{p} 篇文献"));
        }
        if let Some(n) = self.notes {
            ui.label(trf!("Notes: {n}", "{n} 篇笔记"));
        }
        if self.empty() {
            ui.colored_label(ui.visuals().warn_fg_color, tr!("No matches", "无匹配"))
                .on_hover_text(tr!("Search stays in this scope.", "不会扩大检索范围。"));
        }
    }

    /// Named breakdown: both kinds stay named when a mixed scope matches both,
    /// and an all-zero mixed scope names both kinds at zero.
    fn breakdown(self) -> String {
        match (self.papers, self.notes) {
            (Some(p), Some(n)) if p > 0 && n > 0 => {
                format!("{} · {}", papers_label(p), notes_label(n))
            }
            (Some(p), Some(n)) if p == 0 && n == 0 => {
                format!("{} · {}", papers_label(p), notes_label(n))
            }
            (Some(0), Some(n)) => notes_label(n),
            (Some(p), _) => papers_label(p),
            (None, Some(n)) => notes_label(n),
            (None, None) => items_label(self.total()),
        }
    }

    /// One-unit total for the compact tiers: mixed matches read as items,
    /// a single-kind scope keeps its paper or note unit.
    fn compact(self) -> String {
        match (self.papers, self.notes) {
            (Some(p), Some(n)) if p > 0 && n > 0 => items_label(p + n),
            (Some(0), Some(0)) => items_label(0),
            (Some(0), Some(n)) => notes_label(n),
            (Some(p), _) => papers_label(p),
            (None, Some(n)) => notes_label(n),
            (None, None) => items_label(self.total()),
        }
    }

    fn trigger(self, ui: &mut Ui, filter: &Filter, label: &str) -> egui::Response {
        let room = ui.available_width();
        let width = (room - if room >= 260. { 132. } else { 40. }).max(30.);
        let limit = filter.limit();
        let padding = 2. * ui.spacing().button_padding.x + 23.;
        let fits = |s: &str| kit::text_width(ui, RichText::new(s).size(13.)) + padding <= width;
        // Narrow tiers keep an explicit unit; only the icon is left when even
        // the unit alone cannot fit. The accessible name stays "Filter sources".
        let mut text = format!(
            "{} · {} · {}",
            tr!("Filter", "筛选"),
            self.breakdown(),
            excerpts_label(limit)
        );
        if !fits(&text) {
            text = format!("{} · {}", tr!("Filter", "筛选"), self.compact());
        }
        if !fits(&text) {
            text = self.compact();
        }
        let mut icon = kit::icon(icons::FUNNEL).size(16.);
        if self.empty() {
            icon = icon.color(ui.visuals().warn_fg_color);
        }
        let button = if fits(&text) {
            Button::selectable(filter.constrained(), (icon, RichText::new(text).size(13.))).gap(5.)
        } else {
            Button::selectable(filter.constrained(), icon)
        };
        ui.add(
            button
                .min_size(vec2(30., 30.))
                .frame_when_inactive(false)
                .truncate(),
        )
        .accessible_name(label)
        .on_hover_ui(|ui| {
            ui.strong(label);
            ui.horizontal(|ui| self.show(ui));
            ui.label(filter.summary());
        })
    }
}

// Keep one snapshot per composer, not one entry per selection or keystroke.
// A weak reference prevents address reuse without pinning an obsolete catalog.
#[derive(Clone)]
struct Preview {
    catalog: Weak<Catalog>,
    generation: Id,
    subset: Arc<Subset>,
    filter: Filter,
    counts: Counts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Tag,
    Venue,
    Folder,
}

#[derive(Clone, Default)]
struct Draft {
    filter: Filter,
    counts: Option<Counts>,
    choices: Option<(Field, Vec<String>)>,
    open: Option<fields::List>,
}

/// Show what narrowed retrieval even with tool activity hidden.
pub(crate) fn applied(ui: &mut Ui, filter: &mut Filter) -> bool {
    if !filter.constrained() {
        return false;
    }
    ui.horizontal(|ui| {
        super::studio::quiet(ui);
        let clear = kit::tool(ui, icons::X, tr!("Clear source filters", "清除资料筛选")).clicked();
        let summary = filter.summary();
        let galley = kit::caption(
            ui,
            egui::RichText::new(&summary)
                .size(12.5)
                .color(ui.visuals().hyperlink_color),
            ui.available_width(),
            2,
        );
        ui.add(egui::Label::new(galley)).on_hover_text(summary);
        if clear {
            *filter = Filter::default();
        }
        clear
    })
    .inner
}

/// Return true only on a committed change. Closing the menu never changes the live search.
/// `generation` changes whenever the caller's explicit source membership changes.
pub(crate) fn picker(
    ui: &mut Ui,
    filter: &mut Filter,
    catalog: &Arc<Catalog>,
    project: Option<ProjectId>,
    papers: bool,
    notes: bool,
    inherited: Option<&LibraryQuery>,
    generation: Id,
    subset: impl FnOnce() -> Subset,
) -> bool {
    if !papers && !notes {
        return false;
    }
    let key = ui.make_persistent_id("source-preview");
    let generation = generation.with((project, papers, notes));
    let previous = ui
        .data_mut(|d| d.remove_temp::<Option<Preview>>(key))
        .flatten()
        .filter(|p| p.generation == generation && p.catalog.as_ptr() == Arc::as_ptr(catalog));
    let new_scope = previous.is_none();
    let mut preview = previous.unwrap_or_else(|| Preview {
        catalog: Arc::downgrade(catalog),
        generation,
        subset: Arc::new(subset()),
        filter: filter.clone(),
        counts: Counts::default(),
    });
    let scope = Scope {
        catalog,
        project,
        papers,
        notes,
        subset: &preview.subset,
    };
    if new_scope || preview.filter != *filter {
        preview.counts = scope.count(filter);
        if !new_scope {
            preview.filter.clone_from(filter);
        }
    }
    let label = tr!("Filter sources", "筛选资料");
    let button = ui
        .push_id(("filter-sources", project, papers, notes), |ui| {
            preview.counts.trigger(ui, filter, label)
        })
        .inner;
    let mut popup = Popup::from_toggle_button_response(&button);
    if !button.clicked() && !popup.is_open() {
        ui.data_mut(|d| d.insert_temp(key, Some(preview)));
        return false;
    }
    popup = popup.accessible_name(label);
    let draft_key = popup.get_id().with("draft");
    let mut saved = ui
        .data_mut(|d| d.remove_temp::<Draft>(draft_key))
        .filter(|_| !button.clicked());
    // While a list is open, the first outside click or Escape dismisses only that list.
    let browsing = saved.as_ref().is_some_and(|draft| draft.open.is_some());
    if browsing && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        saved.as_mut().unwrap().open = None;
    }
    popup = popup.close_behavior(if browsing {
        PopupCloseBehavior::IgnoreClicks
    } else {
        PopupCloseBehavior::CloseOnClickOutside
    });
    let viewport = ui.ctx().content_rect().shrink(8.);
    let frame = egui::Frame::popup(ui.style()).inner_margin(Margin::symmetric(16, 12));
    let outer = viewport.width().min(484.);
    let width = (outer - frame.total_margin().sum().x).max(100.);
    let x = button
        .rect
        .left()
        .min(viewport.right() - outer)
        .max(viewport.left());
    let above = button.rect.top() - viewport.top() - 4.;
    let below = viewport.bottom() - button.rect.bottom() - 4.;
    // The composer may be in the middle of a short split pane. Use the viewport, not
    // that pane, and keep the anchor fixed when counts and validation change.
    let (align, y, room) = if above.max(below) < 650. {
        let inset = ((viewport.height() - 650.) * 0.5).max(0.);
        let y = viewport.top() + inset;
        (RectAlign::BOTTOM_START, y, viewport.bottom() - y)
    } else if above >= below {
        (RectAlign::TOP_START, button.rect.top() - 4., above)
    } else {
        (RectAlign::BOTTOM_START, button.rect.bottom() + 4., below)
    };
    let mut committed = false;
    popup
        .frame(frame)
        .width(outer)
        .anchor(egui::pos2(x, y))
        .align(align)
        .align_alternatives(&[])
        .show(|ui| {
            let mut draft = saved.unwrap_or_else(|| Draft {
                filter: filter.clone(),
                ..Default::default()
            });
            if new_scope {
                draft.choices = None;
                draft.counts = None;
                draft.open = None;
            }
            if browsing {
                // Child popups have their own layer. Never let a dismissing click also edit
                // the field underneath, submit the draft or activate a footer action.
                let opacity = ui.opacity();
                ui.disable();
                ui.set_opacity(opacity);
            }
            ui.set_width(width);
            ui.spacing_mut().interact_size.y = 30.;
            ui.spacing_mut().item_spacing = vec2(7., 7.);
            ui.spacing_mut().button_padding = vec2(8., 4.);
            let mut close = false;
            let top = ui.cursor().top();
            ui.horizontal(|ui| {
                ui.label(kit::emphasis(label, 18.));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = kit::tool(ui, icons::X, tr!("Close filters", "关闭筛选")).clicked();
                });
            });
            if room >= 400. {
                ui.add_space(-5.);
                ui.label(
                    RichText::new(tr!(
                        "Search only within matching sources.",
                        "仅在符合条件的资料中检索。"
                    ))
                    .size(13.)
                    .weak(),
                );
            }
            ui.separator();
            let header = ui.cursor().top() - top;
            // Leave room for the divider, three action rows and their spacing.
            let footer = 3. * ui.spacing().interact_size.y + 4. * ui.spacing().item_spacing.y + 14.;
            let height = (room - frame.total_margin().sum().y - header - footer).max(32.);
            ScrollArea::vertical()
                .id_salt("facets")
                .auto_shrink([false, true])
                .min_scrolled_height(32.)
                .max_height(height)
                .show(ui, |ui| {
                    if draft.fields(ui, &scope, inherited) {
                        draft.counts = None;
                    }
                });
            ui.separator();
            fields::budget(ui, &mut draft.filter);
            let valid = draft.filter.valid_years();
            ui.horizontal(|ui| {
                if valid {
                    let counts = *draft.counts.get_or_insert_with(|| {
                        if draft.filter == *filter {
                            preview.counts
                        } else {
                            scope.count(&draft.filter)
                        }
                    });
                    counts.show(ui);
                } else {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        tr!(
                            "Enter four-digit years in order.",
                            "请输入四位年份，起始年不能晚于截至年。"
                        ),
                    );
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .add(Button::new(tr!("Reset", "重置")).frame_when_inactive(false))
                    .on_hover_text(tr!(
                        "Reset all filters and the excerpt limit",
                        "重置所有筛选条件和片段数量"
                    ))
                    .clicked()
                {
                    draft = Draft::default();
                    ui.ctx().request_repaint();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled_ui(valid, |ui| {
                            kit::primary(ui, icons::CHECK, tr!("Apply", "应用"))
                        })
                        .inner
                        .clicked()
                    {
                        close = true;
                        if draft.filter != *filter {
                            *filter = std::mem::take(&mut draft.filter);
                            preview.filter.clone_from(filter);
                            preview.counts = draft.counts.unwrap();
                            committed = true;
                        }
                    }
                    close |= ui.button(tr!("Cancel", "取消")).clicked();
                });
            });
            if close {
                ui.close();
            } else {
                ui.data_mut(|d| d.insert_temp(draft_key, draft));
            }
        });
    ui.data_mut(|d| d.insert_temp(key, Some(preview)));
    committed
}
