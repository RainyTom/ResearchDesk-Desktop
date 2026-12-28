//! One account-aware picker for the reader, translation settings, and project assistants.
use super::{brand, kit};
use crate::{
    desk::Desk,
    flow::{agents::{Choice, MUSE}, models::{Engine, ModelRoute}, research::agent::Route},
};
use egui::{Button, ScrollArea, TextEdit, Ui, vec2};
use rd_core::{Purpose, tr};
use std::{collections::BTreeMap, fmt::Debug, hash::Hash};

pub(crate) struct Entry<'a> {
    pub account: &'a str,
    pub model: &'a str,
    pub selected: bool,
}

pub(crate) fn account<'a>(label: &'a str, route: &ModelRoute) -> &'a str {
    label.strip_suffix(&route.model_id).and_then(|s| s.strip_suffix(" · ")).unwrap_or(label)
}

fn matches(text: &str, query: &str) -> bool {
    query.is_empty() || text.as_bytes().windows(query.len()).any(|s| s.eq_ignore_ascii_case(query.as_bytes()))
}

/// Return indices into the unfiltered input, so a filtered duplicate ID never switches account.
fn groups<'a>(entries: &[Entry<'a>], query: &str) -> BTreeMap<&'a str, Vec<usize>> {
    let mut result = BTreeMap::<_, Vec<_>>::new();
    for (i, item) in entries.iter().enumerate() {
        if matches(item.account, query) || matches(item.model, query)
            || (item.model == crate::flow::agents::MUSE && matches("MUSE Ember 1.1", query))
            || brand::vendor(item.model).is_some_and(|vendor| matches(vendor, query))
        {
            result.entry(item.account).or_default().push(i);
        }
    }
    result
}

/// Only enumerate enabled accounts while the popup is open. No catalog reads or grants here.
pub(crate) fn enabled_route(
    ui: &mut Ui,
    cx: &Desk,
    active: Option<&Choice>,
    api: Option<&ModelRoute>,
) -> Option<Route> {
    let choices = cx.agents.choices();
    let registry = cx.engine.as_ref().map(Engine::registry);
    let providers = registry.iter().flat_map(|r| r.providers())
        .filter(|p| !p.translation_only && rd_research::protect_secrets(&p.label).is_ok())
        .map(|p| (p, p.caption()))
        .collect::<Vec<_>>();
    let mut entries = Vec::with_capacity(choices.len());
    for choice in choices {
        entries.push(Entry {
            account: choice.installation.kind.name(),
            model: &choice.model,
            selected: Some(choice) == active,
        });
    }
    let mut routes = Vec::new();
    for (provider, caption) in &providers {
        for model in &provider.models {
            if !provider.allows(Purpose::Research, model) || rd_research::protect_secrets(model).is_err() {
                continue;
            }
            entries.push(Entry {
                account: caption,
                model: if provider.weights.is_some() { &provider.label } else { model },
                selected: api.is_some_and(|r| r.provider_id == provider.id && r.model_id == *model),
            });
            routes.push((provider.id, model));
        }
    }
    if entries.is_empty() {
        kit::muted(ui, tr!("Enable a model in Models & API first.", "请先在“模型与 API”中启用模型。"));
        return None;
    }
    let suggested = if !cx.agents.requested() && active.is_none() && api.is_none()
        && registry.as_ref().is_some_and(|r| !r.assignments().has_assignment(Purpose::Research))
    {
        choices.iter().position(|c| c.installation.kind == rd_platform::agents::Harness::Omp && c.model == MUSE)
    } else {
        None
    };
    let index = catalog(ui, &entries, suggested)?;
    ui.close();
    if let Some(choice) = choices.get(index) {
        return Some(Route::Native(choice.clone()));
    }
    let (provider_id, model) = routes[index - choices.len()];
    Some(Route::Api(Some(ModelRoute { provider_id, model_id: model.clone() })))
}

fn pick(ui: &mut Ui, salt: impl Hash + Debug, entries: &[Entry<'_>]) -> Option<usize> {
    if entries.is_empty() { return None; }
    ui.push_id(salt, |ui| {
        ui.set_width(ui.available_width().min(500.));
        let selected = catalog(ui, entries, None);
        if selected.is_some() { ui.close(); }
        selected
    }).inner
}

enum Row<'a> {
    Header(&'a str),
    Model(usize),
}

fn catalog(ui: &mut Ui, entries: &[Entry<'_>], suggested: Option<usize>) -> Option<usize> {
    let filter_id = ui.make_persistent_id("filter");
    let mut filter = String::new();
    let mut changed = false;
    if entries.len() > 7 {
        filter = ui.data(|d| d.get_temp::<String>(filter_id)).unwrap_or_default();
        let hint = tr!("Find model or provider", "查找模型或供应商");
        changed = ui.add(TextEdit::singleline(&mut filter).desired_width(ui.available_width())
            .hint_text(hint)).accessible_name(hint).changed();
        if changed { ui.data_mut(|d| d.insert_temp(filter_id, filter.clone())); }
    }

    let mut grouped = groups(entries, filter.trim());
    let mut rows = Vec::with_capacity(entries.len() + grouped.len());
    if let Some(index) = suggested
        && let Some(items) = grouped.get_mut(entries[index].account)
        && let Some(pos) = items.iter().position(|&id| id == index)
    {
        items.remove(pos);
        rows.push(Row::Header(tr!("Suggested · oh-my-pi", "推荐 · oh-my-pi")));
        rows.push(Row::Model(index));
    }
    for (source, items) in grouped {
        if items.is_empty() { continue; }
        rows.push(Row::Header(source));
        rows.extend(items.into_iter().map(Row::Model));
    }
    if rows.is_empty() {
        kit::muted(ui, tr!("No matching models", "没有匹配的模型"));
        return None;
    }
    let mut picked = None;
    let height = ui.spacing().interact_size.y.max(30.);
    let mut scroll = ScrollArea::vertical().id_salt("model-results")
        .max_height((ui.ctx().content_rect().height() - 235.).clamp(94., 264.))
        .min_scrolled_height(height).auto_shrink([false, true]);
    if changed { scroll = scroll.vertical_scroll_offset(0.); }
    scroll.show_rows(ui, height, rows.len(), |ui, visible| {
        for row in &rows[visible] {
            let width = ui.available_width();
            match *row {
                Row::Header(source) => {
                    let heading = if let Some((number, name)) = source.split_once(" · ")
                        && number.starts_with('#') {
                        format!("{name}  {number}")
                    } else { source.to_owned() };
                    ui.add_sized([width, height], egui::Label::new(kit::emphasis(heading, 13.).weak())
                        .halign(egui::Align::Min).truncate()).on_hover_text(source);
                }
                Row::Model(index) => {
                    let item = &entries[index];
                    let name = match item.model {
                        "" => tr!("Agent default", "工具默认模型"),
                        crate::flow::agents::MUSE => "MUSE Ember 1.1",
                        name => name,
                    };
                    let mark = if item.model.is_empty() { item.account } else { item.model };
                    let icon = egui::Atom::paint(vec2(18., 18.), |ui, args| brand::paint(ui, args.rect, mark));
                    let text = kit::row_text(name);
                    let end = egui::Atom::grow();
                    let button = if item.selected {
                        Button::selectable(true, (icon, text, end, kit::icon(kit::icons::CHECK)))
                    } else {
                        Button::selectable(false, (icon, text, end))
                    };
                    let response = ui.push_id((item.account, item.model), |ui| {
                        ui.add(button.gap(7.).corner_radius(8).min_size(vec2(width, height)).truncate())
                    }).inner.accessible_name(format!("{} · {name}", item.account));
                    if response.on_hover_ui(|ui| {
                        ui.strong(item.account);
                        ui.label(item.model);
                    }).clicked() {
                        picked = Some(index);
                    }
                }
            }
        }
    });
    if picked.is_some() { ui.data_mut(|d| d.remove::<String>(filter_id)); }
    picked
}

pub(crate) fn choices(ui: &mut Ui, salt: impl Hash + Debug, choices: &[(String, ModelRoute)], current: Option<&ModelRoute>) -> Option<ModelRoute> {
    let entries = choices.iter().map(|(label, route)| Entry {
        account: account(label, route), model: &route.model_id, selected: current == Some(route),
    }).collect::<Vec<_>>();
    pick(ui, salt, &entries).map(|index| choices[index].1.clone())
}

pub(crate) fn combo<'a>(id: impl Hash + Debug, width: f32, name: &'a str, model: Option<&'a str>) -> egui::ComboBox<'a> {
    let combo = kit::combo(id).width(width).height(385.).truncate()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if let Some(model) = model.filter(|s| !s.is_empty()) {
        let mark = egui::Atom::paint(vec2(18., 18.), move |ui, args| brand::paint(ui, args.rect, model));
        combo.selected_text((mark, name))
    } else {
        combo.selected_text(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_and_model_search_keep_the_original_account_identity() {
        let items = [
            Entry { account: "#a · Service", model: "qwen-3", selected: false },
            Entry { account: "#b · Service", model: "qwen-3", selected: true },
            Entry { account: "本机", model: "local-small", selected: false },
        ];
        let selected = groups(&items, "QwEn");
        assert_eq!(selected["#a · Service"], [0]);
        assert_eq!(selected["#b · Service"], [1]);
        assert_eq!(groups(&items, "本机")["本机"], [2]);
        assert!(groups(&items, "unlisted").is_empty());
    }
}
