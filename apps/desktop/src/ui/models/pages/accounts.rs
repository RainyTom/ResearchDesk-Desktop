//! Compact presentation of saved accounts, never a substitute for their IDs or route grants.
use super::{directory, kind, literal, ModelRoute, Page, ProjectId, Provider, Purpose, Registry};
use crate::ui::{brand, kit, model_menu};
use egui::{Atom, Button, Response, RichText, Ui};
use rd_core::{tr, trf};
use std::borrow::Cow;

#[cfg(test)]
mod tests;

pub(super) fn name<'a>(registry: &Registry, provider: &'a Provider) -> Cow<'a, str> {
    let twins = registry
        .providers()
        .filter(|p| p.id != provider.id && p.label.eq_ignore_ascii_case(&provider.label))
        .map(|p| p.id.to_string());
    directory::compact_account(&provider.label, provider.id, twins)
}

pub(super) fn matches(provider: &Provider, query: &str) -> bool {
    directory::contains(&provider.label, query)
        || directory::contains(&provider.base_url, query)
        || directory::contains(&provider.id.to_string(), query)
}

fn details(ui: &mut Ui, provider: &Provider) {
    ui.strong(&provider.label);
    ui.label(kind(provider.kind));
    literal(ui, provider.id.to_string());
    if let Some(weights) = &provider.weights {
        literal(ui, weights.path.display().to_string());
    } else {
        literal(ui, &provider.base_url);
    }
}

pub(super) fn row(
    ui: &mut Ui,
    registry: &Registry,
    provider: &Provider,
    current: bool,
) -> Response {
    let title = name(registry, provider);
    let mut atoms = egui::Atoms::new((
        directory::logo(&provider.label),
        title.as_ref(),
        Atom::grow(),
    ));
    if ui.available_width() > 240. {
        atoms.push_right(
            RichText::new(trf!("{} enabled", "已启用 {} 个", provider.models.len()))
                .small()
                .weak(),
        );
    }
    ui.push_id(provider.id, |ui| {
        ui.add(
            Button::selectable(current, atoms)
                .gap(8.)
                .truncate()
                .min_size(egui::vec2(ui.available_width(), 28.)),
        )
        .accessible_name(title.as_ref())
        .on_hover_ui(|ui| details(ui, provider))
    })
    .inner
}

fn menu_width(ui: &mut Ui, anchor: f32) {
    let limit = (ui.ctx().content_rect().width() - 36.).max(96.);
    ui.set_width((anchor - 18.).max(308.).min(limit));
}

fn sorted(registry: &Registry) -> Vec<&Provider> {
    let mut providers: Vec<_> = registry.providers().collect();
    providers.sort_unstable_by_key(|p| (&p.label, p.id));
    providers
}

pub(super) fn picker<'a>(
    ui: &mut Ui,
    page: Page,
    registry: &'a Registry,
    selected: Option<&Provider>,
) -> Option<&'a Provider> {
    if !registry
        .providers()
        .any(|p| Page::for_provider(p.kind) == Some(page))
    {
        return None;
    }
    let title = selected.map_or_else(
        || Cow::Borrowed(tr!("Choose a saved service", "选择已保存的服务")),
        |p| name(registry, p),
    );
    let mut chosen = None;
    let width = ui.available_width();
    let response = model_menu::combo(
        ("model-provider", page),
        width,
        &title,
        selected.map(|p| p.label.as_str()),
    )
    .height(404.)
    .show_ui(ui, |ui| {
        menu_width(ui, width);
        let (query, reset) = directory::search(ui, tr!("Search services", "搜索服务"));
        let mut accounts = sorted(registry);
        accounts.retain(|p| Page::for_provider(p.kind) == Some(page) && matches(p, query.trim()));
        if accounts.is_empty() {
            kit::muted(ui, tr!("No matching services", "没有匹配的服务"));
            return;
        }
        directory::rows(ui, accounts.len(), 8, reset, |ui, i| {
            let provider = accounts[i];
            let current = selected.is_some_and(|p| p.id == provider.id);
            if row(ui, registry, provider, current).clicked() {
                if !current {
                    chosen = Some(provider);
                }
                ui.close();
            }
        });
    })
    .response
    .accessible_name(title.as_ref());
    if let Some(p) = selected {
        response.on_hover_ui(|ui| details(ui, p));
    }
    chosen
}

// Managed routes use opaque digests as IDs; the file label carries the model identity.
pub(super) fn model_mark<'a>(provider: &'a Provider, id: &'a str) -> &'a str {
    if provider.weights.is_some() {
        &provider.label
    } else {
        id
    }
}

pub(super) fn model_name(registry: &Registry, provider: &Provider, id: &str) -> String {
    let service = name(registry, provider);
    if provider.weights.is_some() {
        service.into_owned()
    } else {
        format!("{service} · {id}")
    }
}

enum RoleItem<'a> {
    Heading(&'a Provider, usize),
    Model(&'a Provider, &'a str),
}

// Only enumerate enabled routes while a menu is open. Never coalesce accounts by display name.
fn role_items<'a>(registry: &'a Registry, purpose: Purpose, query: &str) -> Vec<RoleItem<'a>> {
    let mut items = Vec::new();
    for provider in sorted(registry) {
        let account = matches(provider, query);
        let heading = items.len();
        for id in &provider.models {
            if !provider.allows(purpose, id) {
                continue;
            }
            if !account
                && !directory::contains(id, query)
                && !brand::vendor(id).is_some_and(|brand| directory::contains(brand, query))
            {
                continue;
            }
            if heading == items.len() {
                items.push(RoleItem::Heading(provider, 0));
            }
            items.push(RoleItem::Model(provider, id));
        }
        if heading < items.len() {
            items[heading] = RoleItem::Heading(provider, items.len() - heading - 1);
        }
    }
    items
}

pub(super) fn role_picker(
    ui: &mut Ui,
    registry: &Registry,
    project: Option<ProjectId>,
    purpose: Purpose,
) -> Option<Option<ModelRoute>> {
    let current = registry.assigned(purpose, project);
    let clear = if project.is_none() {
        tr!("Not set", "未设置")
    } else {
        tr!("Use user default", "沿用用户默认")
    };
    let selected = current.and_then(|route| {
        let provider = registry.provider(route.provider_id).ok()?;
        (provider.models.contains(&route.model_id) && provider.allows(purpose, &route.model_id))
            .then_some((provider, route.model_id.as_str()))
    });
    let title = match selected {
        Some((provider, id)) => Cow::Owned(model_name(registry, provider, id)),
        None if current.is_some() => Cow::Borrowed(tr!(
            "Unavailable. Choose another model.",
            "原配置不可用，请重选"
        )),
        None => Cow::Borrowed(clear),
    };
    let mark = selected.map(|(provider, id)| model_mark(provider, id));
    let mut changed = None;
    let width = ui.available_width();
    let response = model_menu::combo(("model-purpose", project, purpose), width, &title, mark)
        .height(404.)
        .show_ui(ui, |ui| {
            menu_width(ui, width);
            if ui.selectable_label(current.is_none(), clear).clicked() {
                if current.is_some() {
                    changed = Some(None);
                }
                ui.close();
            }
            let (query, reset) =
                directory::search(ui, tr!("Search providers and models", "搜索供应商和模型"));
            let items = role_items(registry, purpose, query.trim());
            if items.is_empty() {
                kit::muted(ui, tr!("No matching models", "没有匹配的模型"));
            }
            directory::rows(ui, items.len(), 7, reset, |ui, i| match items[i] {
                RoleItem::Heading(provider, count) => {
                    brand::mark(ui, &provider.label, 18.);
                    ui.label(kit::emphasis(
                        format!("{} · {count}", name(registry, provider)),
                        13.,
                    ))
                    .on_hover_ui(|ui| details(ui, provider));
                }
                RoleItem::Model(provider, id) => {
                    let checked =
                        current.is_some_and(|r| r.provider_id == provider.id && r.model_id == id);
                    let label = model_mark(provider, id);
                    let button =
                        Button::selectable(checked, (directory::logo(label), label, Atom::grow()))
                            .truncate()
                            .min_size(egui::vec2(ui.available_width(), 28.));
                    let response = ui
                        .push_id((provider.id, id), |ui| ui.add(button))
                        .inner
                        .accessible_name(model_name(registry, provider, id))
                        .on_hover_ui(|ui| {
                            literal(ui, id);
                            details(ui, provider);
                        });
                    if response.clicked() {
                        if !checked {
                            changed = Some(Some(ModelRoute {
                                provider_id: provider.id,
                                model_id: id.to_owned(),
                            }));
                        }
                        ui.close();
                    }
                }
            });
        })
        .response
        .accessible_name(title.as_ref());
    response.on_hover_ui(|ui| {
        if let Some(route) = current {
            literal(ui, &route.model_id);
            if let Ok(provider) = registry.provider(route.provider_id) {
                details(ui, provider);
            } else {
                literal(ui, route.provider_id.to_string());
            }
        } else {
            ui.label(clear);
        }
    });
    changed
}
