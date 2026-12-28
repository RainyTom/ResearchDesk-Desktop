//! API accounts and model roles. The translation library and its assignment live in Translation.
mod accounts;
mod catalogs;
pub(super) mod directory;
#[cfg(test)]
mod tests;
pub(super) use catalogs::Catalogs;
use super::{Desk, Engine, ModelRoute, Operation, Page, Panel, Provider, ProviderKind, Purpose};
use crate::{
    flow::{models::{ModelChange, Service}, research::agent::Route},
    ui::{brand, kit::{self, icons}, model_menu},
};
use egui::{Label, RichText, ScrollArea, TextEdit, Ui};
use rd_core::{Decision, Effect, ProjectId, ProviderId, tr, trf};
use rd_models::Registry;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const EDIT_DELAY: Duration = Duration::from_millis(400);

struct PendingService {
    due: Instant,
    engine: Engine,
    before: Arc<Registry>,
}

#[derive(Default)]
pub(super) struct ServiceEdits {
    pending: Option<PendingService>,
    error: Option<String>,
}

impl ServiceEdits {
    fn change(&mut self, engine: &Engine, registry: &Arc<Registry>, draft: &Provider, now: Instant) {
        self.error = None;
        if registry.provider(draft.id).ok() == Some(draft) {
            self.pending = None;
            return;
        }
        let due = now + EDIT_DELAY;
        if let Some(edit) = &mut self.pending {
            edit.due = due;
        } else {
            self.pending = Some(PendingService {
                due,
                engine: engine.clone(),
                before: registry.clone(),
            });
        }
    }

    fn commit(&mut self, draft: &mut Provider, catalogs: &Catalogs, typing: bool) {
        let Some(edit) = self.pending.take() else { return };
        match edit.engine.save_service(&edit.before, draft) {
            Ok(mut saved) => {
                if draft.catalog_revision().is_some() && saved.catalog_revision().is_none() {
                    catalogs.cancel(draft.id);
                }
                if typing {
                    // Normalization must not eat a space or slash before the next keystroke.
                    std::mem::swap(&mut saved.label, &mut draft.label);
                    std::mem::swap(&mut saved.base_url, &mut draft.base_url);
                    std::mem::swap(&mut saved.workspace, &mut draft.workspace);
                }
                *draft = saved;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

fn model_row(ui: &mut Ui, provider: &Provider, id: &str) -> Option<ModelChange> {
    let mut checked = provider.models.iter().any(|model| model == id);
    ui.checkbox(&mut checked, (directory::logo(id), id))
        .accessible_name(id)
        .on_hover_text(id)
        .changed()
        .then_some(if checked { ModelChange::Listed } else { ModelChange::Disable })
}

pub(super) fn shared_general(provider: &Provider) -> bool {
    provider.weights.is_some() && provider.allows(Purpose::Research, &provider.models[0])
}

fn purposes() -> [(Purpose, &'static str); 4] {
    [
        (Purpose::Notes, tr!("Q&A and notes", "问答与笔记")),
        (Purpose::Research, tr!("Assistant", "研究助手")),
        (Purpose::Code, tr!("Code and experiments", "代码与实验")),
        (Purpose::Writing, tr!("Writing", "写作")),
    ]
}

fn kind(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::ManagedGguf => tr!("Managed GGUF", "托管本地 GGUF"),
        ProviderKind::LocalEndpoint => tr!("Local · OpenAI Chat Completions", "本机 · OpenAI Chat Completions"),
        ProviderKind::OpenAiChat => "OpenAI Chat Completions",
        ProviderKind::AnthropicMessages => "Anthropic Messages",
    }
}

fn provider_icon(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::ManagedGguf => icons::CPU,
        ProviderKind::LocalEndpoint => icons::PLUG,
        _ => icons::CLOUD,
    }
}

fn service_logo(service: &Service) -> egui::Atom<'static> {
    match service {
        Service::OpenAi => directory::logo("OpenAI"),
        Service::DeepSeek => directory::logo("DeepSeek"),
        Service::Anthropic => directory::logo("Anthropic"),
        _ => kit::icon(icons::CLOUD).into(),
    }
}

fn destination(ui: &mut Ui, registry: &Registry, route: &rd_core::RouteSnapshot) {
    let (mark, label) = match registry.check(route) {
        Ok(p) => (accounts::model_mark(p, &route.model_id), accounts::model_name(registry, p, &route.model_id)),
        Err(_) => (route.model_id.as_str(), route.model_id.clone()),
    };
    brand::mark(ui, mark, 18.);
    ui.label(label).on_hover_ui(|ui| {
        ui.label(kind(route.kind));
        literal(ui, &route.model_id);
        literal(ui, route.provider_id.to_string());
        literal(ui, &route.base_url);
    });
    kit::muted(ui, &route.base_url);
}

fn literal(ui: &mut Ui, text: impl Into<String>) {
    ui.add(
        Label::new(RichText::new(text.into()).monospace())
            .wrap()
            .selectable(true),
    );
}

fn privacy(ui: &mut Ui, provider: &Provider) {
    match provider.kind {
        ProviderKind::LocalEndpoint => {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("A local service may forward data to the cloud. Confirm each transfer before sending material.", "环回服务仍可能转发至云端。每次发送材料前均须确认。"),
            );
        }
        _ => {
            ui.weak(tr!("This external service may charge for requests. Review the model and material before sending.", "这是外部服务。发送材料前可核对范围和模型，服务商可能计费。"));
        }
    }
}

impl Panel {
    pub(super) fn assistant_default(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let registry = cx.engine.as_ref().map(Engine::registry);
        let cli = cx.agents.selected();
        let api = registry.as_deref().filter(|_| !cx.agents.requested())
            .and_then(|r| r.assigned(Purpose::Research, None));
        let selected = api.and_then(|route| {
            let registry = registry.as_deref()?;
            let provider = registry.provider(route.provider_id).ok()?;
            let id = route.model_id.as_str();
            if !provider.models.contains(&route.model_id) || !provider.allows(Purpose::Research, id)
                || rd_research::protect_secrets(&provider.label).is_err()
                || rd_research::protect_secrets(id).is_err()
            {
                return None;
            }
            Some((accounts::model_name(registry, provider, id), accounts::model_mark(provider, id)))
        });
        let (title, mark) = if let Some(choice) = cli {
            (choice.label(), Some(choice.model.as_str()))
        } else if let Some((title, mark)) = selected {
            (title, Some(mark))
        } else if cx.agents.requested() || api.is_some() {
            (tr!("Unavailable · choose another model", "模型不可用，请重新选择").to_owned(), None)
        } else {
            (tr!("Set default model", "设置默认模型").to_owned(), None)
        };
        let enabled = !cx.agents.choices().is_empty() || registry.as_ref().is_some_and(|registry| {
            registry.providers().any(|p| {
                !p.translation_only && !p.models.is_empty() && rd_research::protect_secrets(&p.label).is_ok()
                    && p.models.iter().any(|id| p.allows(Purpose::Research, id) && rd_research::protect_secrets(id).is_ok())
            })
        });
        let help = tr!(
            "Enable a model under Local tools, Providers or Local API first.",
            "请先在本机工具、上游服务或本机接口中启用模型。"
        );
        let mut picked = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::emphasis(tr!("Default chat model", "默认对话模型"), 15.));
            let width = if ui.available_width() >= 242. {
                ui.available_width().min(420.)
            } else {
                ui.max_rect().width().min(420.)
            };
            ui.add_enabled_ui(enabled, |ui| {
                model_menu::combo("assistant-default", width, &title, mark).show_ui(ui, |ui| {
                    ui.set_width(width.max(320.).min((ui.ctx().content_rect().width() - 36.).max(100.)));
                    picked = model_menu::enabled_route(ui, cx, cli, api);
                }).response.accessible_name(&title).on_hover_text(&title).on_disabled_hover_text(help);
            });
        });
        kit::muted(ui, if enabled {
            tr!("Used in the library, reader and project chats unless overridden.",
                "文献库、阅读器和课题对话共用此模型。课题或对话单独指定时优先。")
        } else { help });
        let Some(route) = picked else { return };
        let saved = match route {
            Route::Native(choice) => cx.agents.choose(Some(choice), &cx.store),
            Route::Api(Some(route)) => {
                let Some(engine) = &cx.engine else { return };
                engine.select(Purpose::Research, None, Some(route)).and_then(|()| {
                    if cx.agents.requested() { cx.agents.choose(None, &cx.store)?; }
                    Ok(())
                })
            }
            Route::Default | Route::Api(None) => unreachable!("only explicit enabled models are listed"),
        };
        match saved {
            Ok(()) => {
                self.notice.clear();
                ui.ctx().request_repaint();
            }
            Err(error) => self.tell(error.to_string(), true),
        }
    }

    pub(super) fn flush_service(&mut self) {
        if let Some(draft) = &mut self.draft {
            self.service_edits.commit(draft, &self.catalogs, false);
        }
    }

    pub(super) fn tick_service_edits(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(edit) = &self.service_edits.pending else { return };
        if edit.due > now {
            ctx.request_repaint_after(edit.due - now);
        } else if let Some(draft) = &mut self.draft {
            self.service_edits.commit(draft, &self.catalogs, true);
        }
    }

    // Inspecting a provider never assigns a route, launches a model or calls a service.
    fn selected<'a>(&self, page: Page, registry: &'a Registry) -> Option<&'a Provider> {
        self.draft.as_ref()
            .and_then(|p| registry.provider(p.id).ok())
            .filter(|p| Page::for_provider(p.kind) == Some(page))
    }

    /// Navigate saved providers without repeating the page actions.
    pub fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(engine) = cx.engine.as_ref() else {
            return;
        };
        let registry = engine.registry();
        let selected = self.selected(self.page, &registry).map(|p| p.id);
        ui.add_enabled_ui(self.work.is_none() && self.review.is_none(), |ui| {
            let services = registry.providers().filter(|p| p.weights.is_none()).take(7).count();
            if services == 0 {
                kit::muted(ui, tr!("No services yet.", "尚未添加服务"));
                return;
            }
            let (query, reset) = if services > 6 {
                directory::search(ui, tr!("Search services", "搜索服务"))
            } else { (String::new(), false) };
            enum Entry<'a> { Section(&'static str), Account(&'a Provider) }
            let mut entries = Vec::new();
            for (page, title) in [
                (Page::Loopback, tr!("Local services", "本机服务")),
                (Page::Cloud, tr!("Cloud services", "云端服务")),
            ] {
                let mut providers = registry.providers()
                    .filter(|p| Page::for_provider(p.kind) == Some(page) && accounts::matches(p, query.trim()))
                    .peekable();
                if providers.peek().is_none() { continue; }
                entries.push(Entry::Section(title));
                entries.extend(providers.map(Entry::Account));
            }
            if entries.is_empty() { kit::muted(ui, tr!("No matching services", "没有匹配的服务")); }
            let limit = (ui.available_height() / ui.spacing().interact_size.y.max(30.)).ceil().max(1.) as usize;
            directory::rows(ui, entries.len(), limit, reset, |ui, i| match entries[i] {
                Entry::Section(label) => kit::section(ui, label),
                Entry::Account(p) => {
                    if accounts::row(ui, &registry, p, selected == Some(p.id)).clicked()
                        && selected != Some(p.id)
                    {
                        self.select_provider(p.clone());
                    }
                }
            });
        });
    }

    /// Show the selected saved configuration and actual current project destinations.
    pub fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(engine) = cx.engine.as_ref() else {
            return;
        };
        let registry = engine.registry();
        ScrollArea::vertical()
            .id_salt("model-inspector")
            .show(ui, |ui| {
                if let Some(provider) = self.selected(self.page, &registry) {
                    kit::heading(ui, provider_icon(provider.kind), kind(provider.kind));
                    ui.horizontal_wrapped(|ui| {
                        brand::mark(ui, &provider.label, 18.);
                        ui.strong(accounts::name(&registry, provider).as_ref())
                            .on_hover_text(provider.id.to_string());
                    });
                    kit::muted(
                        ui,
                        &trf!(
                            "Saved v{} · Models: {}", "已保存 v{} · {} 个模型",
                            provider.revision,
                            provider.models.len()
                        ),
                    );
                    literal(ui, &provider.base_url);
                    privacy(ui, provider);
                    ui.separator();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.strong(tr!("Data destinations", "材料去向"));
                    if ui
                        .add_enabled_ui(self.work.is_none() && self.review.is_none(), |ui| {
                            kit::tool(ui, icons::SLIDERS_HORIZONTAL, tr!("Edit roles", "调整用途"))
                        })
                        .inner
                        .clicked()
                    {
                        self.flush_service();
                        self.page = Page::Routes;
                    }
                });
                if cx.has_project() {
                    ui.label(&cx.project_name);
                    kit::muted(ui, tr!("One-time choices override project settings, then user defaults. No automatic switch on failure.", "单次选择优先，其次为本课题、用户默认。失败不自动切换。"));
                } else {
                    kit::muted(ui, tr!("No project selected. User defaults apply. No automatic switch on failure.", "当前未选课题；使用用户默认。失败不自动切换。"));
                }
                for (purpose, label) in purposes() {
                    if purpose == Purpose::Research && cx.agents.requested()
                        && registry.assigned(purpose, Some(cx.project_id)).is_none()
                    {
                        kit::section(ui, label);
                        Self::route_status(ui, cx, engine, &registry, purpose);
                        continue;
                    }
                    match engine.resolve(purpose, cx.project_id, None) {
                        Ok(route) => {
                            kit::section(ui, label);
                            ui.horizontal_wrapped(|ui| destination(ui, &registry, &route));
                        }
                        Err(rd_core::DeskError::Missing(_)) => {}
                        Err(error) => {
                            kit::section(ui, label);
                            kit::muted(ui, &error.to_string());
                        }
                    }
                }
            });
    }

    // The central selector stays available when the navigation pane is collapsed.
    fn provider_picker(&mut self, ui: &mut Ui, registry: &Registry) {
        let selected = self.selected(self.page, registry);
        if let Some(provider) = accounts::picker(ui, self.page, registry, selected) {
            self.select_provider(provider.clone());
        }
    }

    pub(super) fn services(&mut self, ui: &mut Ui, cx: &Desk, engine: &Engine) {
        let registry = engine.registry();
        let mut create = None;
        let cloud = [
            (Service::OpenAi, "OpenAI"),
            (Service::DeepSeek, "DeepSeek"),
            (Service::Anthropic, "Anthropic"),
            (Service::Custom, tr!("Custom · OpenAI Chat Completions", "自定义 · OpenAI Chat Completions")),
            (Service::CustomMessages, tr!("Custom · Anthropic Messages", "自定义 · Anthropic Messages")),
        ];
        if self.page == Page::Loopback {
            if kit::action(ui, icons::PLUS, tr!("Add local service", "添加本机服务")).clicked() {
                create = Some(Service::Local);
            }
        } else if !registry.providers().any(|p| Page::for_provider(p.kind) == Some(Page::Cloud))
            && self.draft.as_ref().is_none_or(|p| Page::for_provider(p.kind) != Some(Page::Cloud))
        {
            ui.add_space(10.);
            ui.label(kit::emphasis(tr!("Add a provider", "添加服务商"), 15.));
            ui.add_space(4.);
            for (service, label) in cloud {
                let row = egui::Button::new((service_logo(&service), label, egui::Atom::grow(), kit::icon(icons::CARET_RIGHT).weak()))
                    .gap(10.).corner_radius(9).min_size(egui::vec2(ui.available_width(), 44.));
                if ui.add(row).accessible_name(label).clicked() {
                    create = Some(service);
                }
                ui.add_space(3.);
            }
        } else {
            ui.menu_button(tr!("Add cloud service", "添加云端服务"), |ui| {
                for (service, label) in cloud {
                    let button = egui::Button::new((service_logo(&service), label))
                        .gap(8.).min_size(egui::vec2(0., 28.)).frame_when_inactive(false);
                    if ui.add(button).accessible_name(label).clicked() {
                        create = Some(service);
                        ui.close();
                    }
                }
            });
        }
        if let Some(service) = create {
            match service.draft() {
                Ok(draft) => {
                    self.select_provider(draft);
                    let draft = self.draft.as_ref().expect("new service");
                    if !draft.base_url.is_empty() {
                        self.service_edits.change(engine, &registry, draft, Instant::now());
                        self.flush_service();
                    }
                }
                Err(error) => self.tell(error.to_string(), true),
            }
        }
        self.provider_picker(ui, &registry);
        if self
            .draft
            .as_ref()
            .is_none_or(|p| Page::for_provider(p.kind) != Some(self.page))
        {
            return;
        }
        ui.separator();
        let mut draft = self.draft.take().expect("selected service");
        ui.push_id(draft.id, |ui| {
            self.service_form(ui, cx, engine, &registry, &mut draft);
        });
        self.draft = Some(draft);
    }

    fn service_form(
        &mut self,
        ui: &mut Ui,
        cx: &Desk,
        engine: &Engine,
        registry: &Arc<Registry>,
        draft: &mut Provider,
    ) {
        ui.horizontal_wrapped(|ui| {
            brand::mark(ui, &draft.label, 18.);
            ui.label(kit::emphasis(kind(draft.kind), 16.));
        });
        privacy(ui, draft);
        let width = ui.available_width();
        kit::section(ui, tr!("Service name", "服务名称"));
        let name = ui.add(TextEdit::singleline(&mut draft.label).desired_width(width));
        kit::section(ui, tr!("Base URL", "接口根地址"));
        let address = ui.add(
            TextEdit::singleline(&mut draft.base_url)
                .desired_width(width)
                .hint_text(if draft.kind == ProviderKind::LocalEndpoint {
                    tr!("Base URL on 127.0.0.1 or [::1]", "127.0.0.1 或 [::1] 上的服务根地址")
                } else {
                    tr!("HTTPS URL without keys or parameters", "HTTPS 根地址，不含密钥或参数")
                }),
        )
        .on_hover_text(tr!("Omit /models, /messages and /chat/completions", "不含 /models、/messages 或 /chat/completions"));
        let mut destination_changed = address.changed();
        let mut lost_focus = name.lost_focus() || address.lost_focus();
        let mut editing = name.has_focus() || address.has_focus();
        let mut restriction_changed = false;
        ui.collapsing(tr!("Service options", "服务选项"), |ui| {
            if draft.kind == ProviderKind::AnthropicMessages {
                let mut workspace = draft.workspace.take().unwrap_or_default();
                let response = ui.add(
                    TextEdit::singleline(&mut workspace)
                        .desired_width(ui.available_width())
                        .hint_text(tr!("Anthropic workspace ID (optional)", "Anthropic 工作区 ID（可选）")),
                );
                destination_changed |= response.changed();
                lost_focus |= response.lost_focus();
                editing |= response.has_focus();
                if !workspace.is_empty() {
                    draft.workspace = Some(workspace);
                }
            }
            restriction_changed = ui.checkbox(
                &mut draft.translation_only,
                tr!("Use this service for translation only", "此服务仅用于翻译"),
            ).changed();
        });
        if destination_changed {
            self.reset_entry();
        }
        if name.changed() || destination_changed || restriction_changed {
            self.removing_key = false;
            self.service_edits.change(engine, registry, draft, Instant::now());
            if !lost_focus && !restriction_changed {
                ui.ctx().request_repaint_after(EDIT_DELAY);
            }
        }
        if lost_focus || restriction_changed {
            self.service_edits.commit(draft, &self.catalogs, false);
        }

        let registry = engine.registry();
        let previous = registry.provider(draft.id).ok();
        if !editing && self.service_edits.pending.is_none() && self.service_edits.error.is_none()
            && let Some(p) = previous
            && p.revision == draft.revision
        {
            if p.label != draft.label {
                draft.label.clone_from(&p.label);
            }
            if p.base_url != draft.base_url {
                draft.base_url.clone_from(&p.base_url);
            }
            if p.workspace != draft.workspace {
                draft.workspace.clone_from(&p.workspace);
            }
        }
        if let Some(error) = &self.service_edits.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if let Some(p) = previous
                && kit::action(ui, icons::ARROW_U_UP_LEFT, tr!("Discard changes", "撤销表单改动")).clicked()
            {
                if p.base_url != draft.base_url || p.workspace != draft.workspace {
                    self.reset_entry();
                }
                *draft = p.clone();
                self.service_edits.error = None;
            }
        }
        let same_address = previous.is_some_and(|p| p.base_url == draft.base_url);
        if !same_address && draft.key_bound() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("Changing the URL does not transfer the key.", "更换地址不会迁移旧密钥。"),
            );
        }
        let saved = previous == Some(&*draft);
        let same_target = same_address && previous.is_some_and(|p| p.workspace == draft.workspace);
        ui.separator();
        self.credentials(ui, cx, draft, &accounts::name(&registry, draft), same_address && draft.key_bound(), saved);
        ui.add_space(4.);
        kit::muted(ui, tr!(
            "While enabled, GET /models runs automatically with this endpoint’s key, if set. No prompts or project data.",
            "启用后自动 GET /models，使用此端点绑定的密钥（如有）。不发送提示词或课题材料。"
        ));
        let mut enabled = same_target && draft.catalog_revision().is_some();
        let manual = same_target && !enabled && !draft.models.is_empty();
        let caption = if !enabled && !self.secret.is_empty() {
            tr!("Bind key and enable provider", "绑定密钥并启用服务")
        } else if manual {
            tr!("Enable automatic model listing", "启用自动模型列表")
        } else {
            tr!("Enable provider", "启用服务")
        };
        let changed = ui.add_enabled_ui(saved && !self.removing_key && self.work.is_none(), |ui| {
            ui.checkbox(&mut enabled, caption).changed()
        }).inner;
        if changed && enabled {
            self.enable_provider(ui, cx, draft);
        } else if changed {
            self.catalogs.cancel(draft.id);
            let mut disabled = draft.clone();
            disabled.disable_catalog();
            self.begin(Operation::Save(disabled), ui.ctx(), cx);
        }
        if manual {
            kit::muted(ui, tr!(
                "Previously selected models remain active. No automatic connection.",
                "已选模型仍可用，当前不会自动连接。"
            ));
        }
        if same_target && (draft.catalog_revision().is_some() || !draft.models.is_empty()) {
            ui.separator();
            ui.add_enabled_ui(saved && self.work.is_none(), |ui| self.remote_models(ui, cx, draft));
        }
    }

    fn enable_provider(&mut self, ui: &Ui, cx: &Desk, provider: &Provider) {
        // The labeled enable switch is the user decision, not an automatic approval on load.
        let approval = provider.catalog_disclosure().and_then(|disclosure| {
            let proposal = cx.gate.stage(cx.scope(), Effect::Send(disclosure));
            cx.gate.decide(proposal, Decision::Approve)
        });
        match approval {
            Ok(Some(permit)) => {
                self.catalogs.cancel(provider.id);
                let secret = (!self.secret.is_empty()).then(|| std::mem::take(&mut self.secret));
                self.begin(Operation::Enable(provider.clone(), secret, permit), ui.ctx(), cx);
            }
            Ok(None) => {}
            Err(error) => self.tell(error.to_string(), true),
        }
    }

    fn credentials(&mut self, ui: &mut Ui, cx: &Desk, provider: &Provider, name: &str, bound: bool, saved: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::icon(icons::KEY));
            ui.strong(trf!("API key · {name}", "访问密钥 · {name}")).on_hover_text(provider.id.to_string());
            ui.weak(if !bound {
                tr!("No key bound. Keyless APIs are supported.", "未绑定；可使用免密接口")
            } else if provider.session_only() {
                tr!("Session only. Bind again after restart.", "仅限会话，重开后请重新绑定")
            } else {
                tr!("Bound to this endpoint", "已绑定当前端点")
            });
        });
        kit::muted(ui, tr!("Keys are stored in Windows Credential Manager. If unavailable, they last only for this session.", "密钥存入 Windows 凭据管理器；无法保存时仅限本次会话。"));
        ui.horizontal_wrapped(|ui| {
            let mut output = TextEdit::singleline(&mut self.secret)
                .id_salt("service-key")
                .password(true)
                .hint_text(tr!("New key (saved keys stay hidden)", "新密钥（不会回显已存值）"))
                .desired_width(ui.available_width().min(280.0))
                .show(ui);
            output.state.clear_undoer();
            output.state.store(ui.ctx(), output.response.id);
            if saved {
                let caption = if bound {
                    tr!("Replace key", "替换绑定")
                } else {
                    tr!("Bind key", "绑定密钥")
                };
                if ui.add_enabled_ui(!self.secret.is_empty(), |ui| {
                    kit::action(ui, icons::KEY, caption)
                }).inner.clicked() {
                    self.catalogs.cancel(provider.id);
                    let value = std::mem::take(&mut self.secret);
                    self.begin(Operation::ChangeKey(provider.id, provider.revision, Some(value)), ui.ctx(), cx);
                }
            }
            if saved && bound && kit::tool(ui, icons::TRASH, tr!("Remove key", "移除密钥")).clicked() {
                self.removing_key = true;
            }
        });
        if saved && bound && self.removing_key {
            ui.horizontal_wrapped(|ui| {
                ui.label(trf!(
                    "Remove the key for {} ({}) from Windows and this session?",
                    "确认从 Windows 和当前会话移除 {}（{}）的密钥？",
                    format!("{} · {}", provider.label, provider.id),
                    provider.base_url
                ));
                if kit::action(ui, icons::TRASH, tr!("Remove key", "确认移除")).clicked() {
                    self.removing_key = false;
                    self.catalogs.cancel(provider.id);
                    self.begin(Operation::ChangeKey(provider.id, provider.revision, None), ui.ctx(), cx);
                }
                if kit::action(ui, icons::X, tr!("Keep key", "保留")).clicked() {
                    self.removing_key = false;
                }
            });
        }
    }

    fn remote_models(&mut self, ui: &mut Ui, cx: &Desk, provider: &Provider) {
        let mut ids = provider.models.as_slice();
        let mut fallback = false;
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(tr!("Models", "模型"));
            ui.weak(trf!("{} enabled", "已启用 {} 个", provider.models.len()));
        });
        if provider.catalog_revision().is_some() {
            let Some(catalog) = self.catalogs.current(provider) else {
                ui.spinner();
                return;
            };
            if catalog.loading() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(tr!("Checking model list…", "正在获取模型列表…"));
                });
            }
            if let Some(Err(error)) = &catalog.result {
                fallback = matches!(error, rd_core::DeskError::Protocol(_));
                ui.colored_label(ui.visuals().warn_fg_color, error.to_string());
                if !catalog.loading()
                    && kit::action(ui, icons::ARROWS_CLOCKWISE, tr!("Retry", "重试")).clicked()
                {
                    catalog.retry();
                    ui.ctx().request_repaint();
                }
            }
            if let Some(Ok(list)) = &catalog.result {
                ids = list.as_slice();
                if ids.is_empty() {
                    ui.weak(tr!("No models are available for this account.", "当前账号暂无可用模型。"));
                }
            }
        }
        if !ids.is_empty() {
            ui.push_id(("offered-ids", provider.catalog_revision()), |ui| {
                directory::models(ui, ids, |ui, _, id| {
                    if let Some(choice) = model_row(ui, provider, id) {
                        action = Some((id.to_owned(), choice));
                    }
                });
            });
        }
        if !provider.suspended_models().is_empty() {
            ui.collapsing(tr!("Unavailable selections", "暂不可用的所选模型"), |ui| {
                directory::models(ui, provider.suspended_models(), |ui, _, id| {
                    brand::mark(ui, id, 18.);
                    ui.scope(|ui| {
                        ui.set_width((ui.available_width() - if fallback { 82. } else { 42. }).max(24.));
                        ui.add(Label::new(id).truncate()).on_hover_text(id);
                    });
                    if fallback && kit::tool(ui, icons::CHECK, tr!("Enable model", "启用模型")).clicked() {
                        action = Some((id.to_owned(), ModelChange::Manual));
                    }
                    if kit::tool(ui, icons::X, tr!("Forget selection", "取消选择")).clicked() {
                        action = Some((id.to_owned(), ModelChange::Disable));
                    }
                });
            });
        }
        if fallback {
            ui.collapsing(tr!("Enter a model ID", "手动填写模型 ID"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(TextEdit::singleline(&mut self.model_input)
                        .hint_text(tr!("Model ID", "模型 ID"))
                        .desired_width(ui.available_width().min(280.)));
                    let id = self.model_input.trim();
                    if ui.add_enabled_ui(!id.is_empty(), |ui| {
                        kit::action(ui, icons::PLUS, tr!("Enable model", "启用模型"))
                    }).inner.clicked() {
                        action = Some((id.to_owned(), ModelChange::Manual));
                    }
                });
            });
        }
        if let Some((id, change)) = action {
            let target = provider.catalog_revision().unwrap_or(provider.revision);
            self.begin(Operation::SetModel(provider.id, target, id, change), ui.ctx(), cx);
        }
    }

    fn route_status(ui: &mut Ui, cx: &Desk, engine: &Engine, registry: &Registry, purpose: Purpose) {
        if purpose == Purpose::Research && cx.agents.requested()
            && registry.assigned(purpose, Some(cx.project_id)).is_none()
        {
            match cx.agents.resolve() {
                Ok(Some(choice)) => kit::muted(ui, &choice.label()),
                Err(error) => kit::muted(ui, &error.to_string()),
                Ok(None) => {}
            }
            return;
        }
        match engine.resolve(purpose, cx.project_id, None) {
            Ok(route) => destination(ui, registry, &route),
            Err(rd_core::DeskError::Missing(_)) => kit::muted(ui, tr!("Not selected", "未选择")),
            Err(error) => kit::muted(ui, &error.to_string()),
        };
    }

    fn route_scopes(&mut self, ui: &mut Ui, cx: &Desk, registry: &Registry, purpose: Purpose) {
        if purpose == Purpose::Research && !cx.has_project() { return; }
        if !registry.providers().any(|p| p.models.iter().any(|id| p.allows(purpose, id))) {
            if purpose == Purpose::Research {
                kit::muted(ui, tr!("Enable an API model to override this project.", "启用 API 模型后可单独指定本课题的模型。"));
            } else {
                kit::muted(ui, tr!("No eligible models yet.", "暂无可选模型。"));
            }
            if registry.assigned(purpose, None).is_none()
                && registry.assigned(purpose, Some(cx.project_id)).is_none()
            {
                return;
            }
        }
        let mut picker = |ui: &mut Ui, project, label| {
            kit::section(ui, label);
            if let Some(choice) = accounts::role_picker(ui, registry, project, purpose) {
                self.begin(Operation::Select(purpose, project, choice), ui.ctx(), cx);
            }
        };
        let default = tr!("User default", "用户默认");
        let project = tr!("This project", "本课题");
        if purpose == Purpose::Research {
            // Its global selector also understands CLI accounts; do not offer a second API default.
            picker(ui, Some(cx.project_id), project);
        } else if cx.has_project() && ui.available_width() >= 480.0 {
            ui.columns(2, |columns| {
                picker(&mut columns[0], None, default);
                picker(&mut columns[1], Some(cx.project_id), project);
            });
        } else {
            picker(ui, None, default);
            if cx.has_project() {
                picker(ui, Some(cx.project_id), project);
            }
        }
    }

    pub(super) fn general_sharing(&mut self, ui: &mut Ui, cx: &Desk, engine: &Engine, provider: &Provider) {
        if provider.forced_translation() { return; }
        let mut shared = !provider.translation_only;
        let in_use = shared && engine.active().is_some_and(|active| active.provider_id == provider.id);
        let toggle = ui.push_id(("shared-roles", provider.id), |ui| {
            ui.add_enabled(!in_use, egui::Checkbox::new(&mut shared, tr!(
                "Allow this model for chat and other roles", "允许此模型用于对话等其他用途"
            ))).on_hover_text(tr!(
                "Choose it in Model roles. Sharing does not change your translator.",
                "可在“用途与课题”中选择此模型。共享不会更改翻译模型。"
            )).on_disabled_hover_text(tr!(
                "Change sharing when this model is no longer in use.",
                "模型使用结束后可更改共享设置。"
            ))
        });
        if toggle.inner.changed() {
            let mut changed = provider.clone();
            changed.translation_only = !shared;
            self.begin(Operation::Save(changed), ui.ctx(), cx);
        }
    }

    fn general_models(&mut self, ui: &mut Ui, cx: &Desk, engine: &Engine, registry: &Registry) {
        let mut shared = registry.providers().filter(|p| shared_general(p)).peekable();
        if shared.peek().is_none() { return; }
        ui.separator();
        kit::section(ui, tr!("Shared local AI models", "通用本地 AI 模型"));
        let active = engine.active().map(|model| model.provider_id);
        for provider in shared {
            ui.push_id(("general-model", provider.id), |ui| {
                ui.horizontal(|ui| {
                    if active == Some(provider.id) {
                        if engine.can_stop_general(provider.id) {
                            if kit::action(ui, icons::STOP, tr!("Stop", "停止")).clicked() {
                                self.begin(Operation::StopGeneral(provider.id), ui.ctx(), cx);
                            }
                        } else {
                            ui.weak(tr!("In use", "使用中"));
                        }
                    } else if ui.add_enabled_ui(active.is_none(), |ui| {
                        kit::action(ui, icons::PLAY, tr!("Start", "启动"))
                    }).inner.clicked() {
                        self.begin(Operation::PrepareGeneral(provider.id), ui.ctx(), cx);
                    }
                    let name = accounts::name(registry, provider);
                    ui.add(Label::new(name.as_ref()).truncate()).on_hover_ui(|ui| {
                        if let Some(weights) = &provider.weights {
                            literal(ui, weights.path.display().to_string());
                        }
                    });
                });
            });
        }
    }

    pub(super) fn routes(&mut self, ui: &mut Ui, cx: &Desk, engine: &Engine) {
        let title = if cx.has_project() {
            cx.project_name.as_str()
        } else {
            tr!("Default model roles", "用户默认用途")
        };
        kit::heading(ui, icons::SLIDERS_HORIZONTAL, title);
        kit::muted(ui, tr!("Changes save immediately.", "选择后立即保存。"));
        let registry = engine.registry();
        self.general_models(ui, cx, engine, &registry);
        for (purpose, label) in purposes() {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::emphasis(label, 15.));
                Self::route_status(ui, cx, engine, &registry, purpose);
            });
            self.route_scopes(ui, cx, &registry, purpose);
        }
    }
}
