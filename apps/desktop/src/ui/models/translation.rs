//! Installed cards set the global translator. Catalog previews never start a transfer.
use super::{
    Context, Desk, Engine, Intent, ModelRoute, Operation, Page, Panel, Provider,
    ProviderId, Purpose, Ui, icons, kit,
};
use crate::ui::model_menu;
use egui::{Align, Layout, vec2};
use rd_core::tr;
use rd_models::{Registry, catalog::TranslationPreset};
use rd_reader::TargetLanguage;

mod actions;
mod card;
#[cfg(test)]
mod tests;

/// A download may replace only the assignment that was current at the click.
pub(super) enum Follow {
    None,
    Download(Option<ModelRoute>),
    Use,
    Detached,
}

impl Follow {
    pub(super) fn detach(&mut self) {
        *self = Self::Detached;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Pick {
    Preset(TranslationPreset),
    Local(ProviderId),
    Service,
}

#[derive(Default)]
pub(super) struct Translation {
    pub(super) pick: Option<Pick>,
    pub(super) paused: [bool; TranslationPreset::ALL.len()],
}

fn preset_for(provider: &Provider) -> Option<TranslationPreset> {
    let weights = provider.weights.as_ref()?;
    TranslationPreset::ALL.into_iter().find(|p| p.matches(weights))
}

/// Prefer the assigned file when the same bytes were imported twice.
fn installed(registry: &Registry, preset: TranslationPreset, preferred: Option<ProviderId>) -> Option<&Provider> {
    let matching = |p: &&Provider| p.weights.as_ref().is_some_and(|w| preset.matches(w));
    preferred.and_then(|id| registry.provider(id).ok()).filter(matching)
        .or_else(|| registry.providers().find(matching))
}

impl Translation {
    fn selected(&self, registry: &Registry) -> Pick {
        let assigned = registry.assigned(Purpose::Translate, None);
        match self.pick {
            Some(Pick::Preset(preset)) => {
                return installed(registry, preset, assigned.map(|r| r.provider_id))
                    .map_or(Pick::Preset(preset), |provider| Pick::Local(provider.id));
            }
            Some(Pick::Local(id)) if !registry.provider(id).is_ok_and(|p| p.weights.is_some()) => {}
            Some(pick) => return pick,
            None => {}
        }
        if let Some(route) = assigned
            && let Ok(provider) = registry.provider(route.provider_id)
        {
            return if provider.weights.is_some() { Pick::Local(provider.id) } else { Pick::Service };
        }
        first_local(registry)
    }
}

pub(super) fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 { format!("{:.2} GB", bytes as f64 / 1e9) }
    else { format!("{:.1} MB", bytes as f64 / 1e6) }
}

fn first_local(registry: &Registry) -> Pick {
    registry.providers().find(|p| p.weights.is_some())
        .map_or(Pick::Preset(TranslationPreset::HyMt3), |p| Pick::Local(p.id))
}

// One snapshot for the cards and the pinned command. Never infer an assignment from a highlight.
struct Choices<'a> {
    registry: &'a Registry,
    assigned: Option<&'a ModelRoute>,
    selected: Pick,
}

impl<'a> Choices<'a> {
    fn provider(&self) -> Option<&'a Provider> {
        match self.selected {
            Pick::Local(id) => self.registry.provider(id).ok(),
            _ => None,
        }
    }

    fn preset(&self) -> Option<TranslationPreset> {
        match self.selected {
            Pick::Preset(preset) => Some(preset),
            _ => self.provider().and_then(preset_for),
        }
    }

    fn api(&self) -> Option<&'a ModelRoute> {
        self.assigned.filter(|route| self.registry.provider(route.provider_id).is_ok_and(|p| p.weights.is_none()))
    }

    fn assigned_to(&self, provider: &Provider) -> bool {
        self.assigned.is_some_and(|r| r.provider_id == provider.id && provider.models.contains(&r.model_id))
    }

    fn unsupported_target(&self, language: TargetLanguage) -> Option<TranslationPreset> {
        let provider = self.registry.provider(self.assigned?.provider_id).ok()?;
        preset_for(provider).filter(|p| self.assigned_to(provider) && !p.supports_target(language.tag()))
    }

    fn cards(&self, ui: &mut Ui, state: &Translation, downloading: Option<TranslationPreset>) -> Option<Pick> {
        let mut clicked = None;
        let preferred = self.assigned.map(|r| r.provider_id).or_else(|| self.provider().map(|p| p.id));
        let mut matched = [None; TranslationPreset::ALL.len()];
        for preset in TranslationPreset::ALL {
            let provider = installed(self.registry, preset, preferred);
            let id = provider.map(|p| p.id);
            matched[preset as usize] = id;
            let pick = id.map_or(Pick::Preset(preset), Pick::Local);
            let card = card::Card {
                name: preset.name(),
                preset: Some(preset),
                bytes: preset.item().bytes,
                availability: if downloading == Some(preset) { Some(tr!("Downloading", "下载中")) }
                    else if id.is_some() { Some(tr!("Installed", "已安装")) }
                    else if state.paused[preset as usize] { Some(tr!("Paused", "已暂停")) }
                    else { None },
                assigned: provider.is_some_and(|p| self.assigned_to(p)),
                preview: self.selected == pick,
            };
            if ui.push_id(preset, |ui| card.show(ui)).inner { clicked = Some(pick); }
        }
        // If the same bytes were imported twice, keep both providers addressable.
        for provider in self.registry.providers() {
            let Some(weights) = &provider.weights else { continue };
            if matched.contains(&Some(provider.id)) { continue; }
            let pick = Pick::Local(provider.id);
            let card = card::Card {
                name: &provider.label, bytes: weights.bytes, preset: None,
                availability: Some(tr!("Installed", "已安装")),
                assigned: self.assigned_to(provider),
                preview: self.selected == pick,
            };
            if ui.push_id(provider.id, |ui| card.show(ui)).inner { clicked = Some(pick); }
        }
        clicked
    }
}

fn parallel_paragraphs(ui: &mut Ui, value: &mut u8) {
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("Parallel paragraphs", "并行段落数")).on_hover_text(tr!(
            "More parallel paragraphs use more memory.",
            "并行段落越多，占用的内存越多。"
        ));
        egui::Frame::NONE.fill(ui.visuals().faint_bg_color).inner_margin(2).corner_radius(8)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.;
                for (n, label) in [(1, "1"), (2, "2"), (3, "3"), (4, "4")] {
                    let button = egui::Button::selectable(*value == n, label)
                        .min_size(vec2(29., 26.)).corner_radius(6);
                    if ui.add(button).clicked() {
                        *value = n;
                    }
                }
            });
    });
}

fn temperature_slider(ui: &mut Ui, value: &mut f64) {
    ui.horizontal_wrapped(|ui| {
        let label = tr!("Temperature", "温度");
        ui.label(label).on_hover_text(tr!(
            "Lower values give more consistent wording. Applies to new translations.",
            "温度越低，措辞越稳定。仅影响新的翻译任务。"
        ));
        ui.spacing_mut().slider_width = (ui.available_width() - 76.).clamp(72., 176.);
        ui.add(egui::Slider::new(value, 0.0..=1.0).step_by(0.1).fixed_decimals(1).trailing_fill(true))
            .accessible_name(label);
    });
}

impl Panel {
    pub(super) fn acquired(&mut self, id: ProviderId, follow: Follow, ctx: &Context, cx: &Desk) {
        if !cx.models_visible { return; }
        match follow {
            Follow::None => self.translation.pick = Some(Pick::Local(id)),
            Follow::Download(previous) => {
                let Some(Pick::Preset(requested)) = self.translation.pick else { return };
                let Some(engine) = &cx.engine else { return };
                let registry = engine.registry();
                if registry.assigned(Purpose::Translate, None) == previous.as_ref()
                    && let Ok(provider) = registry.provider(id)
                    && preset_for(provider) == Some(requested)
                {
                    self.select_local(ctx, cx, provider);
                }
            }
            Follow::Detached | Follow::Use => {}
        }
    }

    fn select_local(&mut self, ctx: &Context, cx: &Desk, provider: &Provider) {
        self.select_translation(ctx, cx, Some(ModelRoute {
            provider_id: provider.id, model_id: provider.models[0].clone(),
        }));
    }

    fn select_translation(&mut self, ctx: &Context, cx: &Desk, route: Option<ModelRoute>) {
        self.begin_then(Operation::Select(Purpose::Translate, None, route), Follow::Use, ctx, cx);
    }

    pub(super) fn translation(&mut self, ui: &mut Ui, cx: &mut Desk, engine: &Engine) {
        let registry = engine.registry();
        let choices = Choices {
            registry: &registry, assigned: registry.assigned(Purpose::Translate, None),
            selected: self.translation.selected(&registry),
        };

        // Keep transfer controls pinned and enabled even while the library is disabled.
        let service = choices.selected == Pick::Service;
        let bar = (!service).then(|| actions::Bar::new(ui, &choices, self));
        if service {
            self.feedback(ui, cx);
        }
        let content_width = ui.available_width();
        let reserved = bar.as_ref().map_or(0., |b| b.height() + ui.spacing().item_spacing.y);
        egui::ScrollArea::vertical()
            .id_salt(("translation-engines", service))
            .min_scrolled_height(0.)
            .max_height((ui.available_height() - reserved).max(0.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_enabled_ui(self.work.is_none(), |ui| self.catalog(ui, cx, engine, &choices));
            });
        if let Some(bar) = bar {
            // A wide slider or localized card must not push the pinned action beyond the modal.
            ui.set_width(content_width);
            bar.show(ui, self, cx, engine, &choices);
        }
    }

    fn target_language(&mut self, ui: &mut Ui, engine: &Engine, choices: &Choices<'_>) {
        let current = engine.target_language();
        let mut target = current;
        ui.horizontal_wrapped(|ui| {
            let label = tr!("Target language", "目标语言");
            ui.label(label);
            kit::combo("translation-target-language")
                .width(180.)
                .selected_text(current.label())
                .show_ui(ui, |ui| {
                    for language in TargetLanguage::ALL {
                        ui.selectable_value(&mut target, language, language.label());
                    }
                })
                .response.accessible_name(label);
        });
        if target != current {
            match engine.set_target_language(target) {
                Ok(()) => ui.ctx().request_repaint(),
                Err(error) => {
                    target = current;
                    self.tell(error.to_string(), true);
                }
            }
        }
        if let Some(preset) = choices.unsupported_target(target) {
            ui.colored_label(ui.visuals().warn_fg_color, rd_core::trf!(
                "{} cannot translate into {}. Choose a different language or model.",
                "{} 不支持译为{}，请更换语言或模型。", preset.name(), target.label()
            ));
        }
    }

    fn tuning(&mut self, ui: &mut Ui, engine: &Engine, choices: &Choices<'_>) {
        let cpu_only = engine.cpu_only();
        let mut cpu = cpu_only;
        if choices.selected != Pick::Service {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut cpu, tr!("Use CPU only", "仅使用 CPU")).on_hover_text(tr!(
                    "Use the CPU instead of the GPU for local translation.",
                    "本地翻译只用 CPU，不使用 GPU。"
                ));
                if !cpu {
                    ui.weak(tr!("GPU preferred · CPU fallback", "优先使用 GPU，不可用时使用 CPU"));
                }
            });
        }
        let parallelism = engine.parallelism();
        let mut count = parallelism;
        let tenths = engine.temperature();
        let mut temperature = f64::from(tenths) / 10.;
        if ui.available_width() >= 560. {
            ui.columns(2, |columns| {
                parallel_paragraphs(&mut columns[0], &mut count);
                temperature_slider(&mut columns[1], &mut temperature);
            });
        } else {
            parallel_paragraphs(ui, &mut count);
            temperature_slider(ui, &mut temperature);
        }

        let new_tenths = (temperature * 10.).round() as u8;
        if tenths != new_tenths {
            match engine.set_temperature(new_tenths) {
                Ok(()) => self.notice.clear(),
                Err(error) => self.tell(error.to_string(), true),
            }
        }
        let changed = if cpu != cpu_only {
            engine.set_cpu_only(cpu)
        } else if count != parallelism {
            engine.set_parallelism(count)
        } else {
            return;
        };
        match changed {
            Ok(()) => self.notice.clear(),
            Err(error) => self.tell(error.to_string(), true),
        }
    }

    fn catalog(&mut self, ui: &mut Ui, cx: &mut Desk, engine: &Engine, choices: &Choices<'_>) {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 7.;
        self.target_language(ui, engine, choices);
        let service = choices.selected == Pick::Service;
        ui.horizontal(|ui| {
            let local = ui.selectable_label(!service, tr!("Local models", "本地模型")).clicked();
            let api = ui.selectable_label(service, tr!("Your API", "自有 API")).clicked();
            if (local && service) || (api && !service) {
                self.translation.pick = if api {
                    Some(Pick::Service)
                } else if choices.api().is_some() {
                    Some(first_local(choices.registry))
                } else {
                    None
                };
                self.notice.clear();
                ui.ctx().request_repaint();
            }
            if !service {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let add = tr!("Add GGUF", "添加 GGUF");
                    let response = if ui.available_width() < 118. {
                        kit::tool(ui, icons::FOLDER_OPEN, add)
                    } else {
                        kit::action(ui, icons::FOLDER_OPEN, add)
                    };
                    if response.clicked() {
                        self.begin(Operation::ImportTranslation, ui.ctx(), cx);
                    }
                });
            }
        });
        if service {
            self.service_actions(ui, cx, choices);
            kit::muted(ui, tr!(
                "Sending paper text requires your approval.",
                "发送论文内容前须经你确认。"
            ));
            ui.separator();
        }
        self.tuning(ui, engine, choices);
        if service { return; }

        kit::muted(ui, tr!(
            "Local models load on demand and unload when the last task ends.",
            "本地模型按需加载，最后一个任务结束后立即卸载。"
        ));
        if let Some(provider) = choices.provider() {
            self.general_sharing(ui, cx, engine, provider);
        }
        let download = self.work.as_ref().and_then(|w| w.downloading);
        if let Some(pick) = choices.cards(ui, &self.translation, download) {
            self.translation.pick = Some(pick);
            self.notice.clear();
            if let Pick::Local(id) = pick
                && let Ok(provider) = choices.registry.provider(id)
                && !choices.assigned_to(provider)
            {
                self.select_local(ui.ctx(), cx, provider);
            }
            ui.ctx().request_repaint();
        }
    }

    fn service_actions(&mut self, ui: &mut Ui, cx: &mut Desk, choices: &Choices<'_>) {
        let current = choices.api();
        let registry = choices.registry;
        let available = registry.providers().any(|p| p.weights.is_none() && !p.models.is_empty());
        let mut selected = None;
        let mut clear = false;
        let manage = ui.horizontal(|ui| {
            let edit = tr!("Manage services", "管理服务");
            if !available && current.is_none() {
                return kit::primary(ui, icons::PLUG, edit).clicked();
            }
            let caption = current.and_then(|r| registry.provider(r.provider_id).ok().map(|p| format!("{} · {}", p.label, r.model_id)))
                .unwrap_or_else(|| tr!("Choose a service", "选择服务").into());
            let tools = if current.is_some() { 2. } else { 1. };
            let width = (ui.available_width() - tools * (30. + ui.spacing().item_spacing.x)).max(1.);
            model_menu::combo("translation-service", width, &caption, current.map(|m| m.model_id.as_str()))
                .show_ui(ui, |ui| {
                    let mut options = registry.choices(Purpose::Translate);
                    options.retain(|(_, route)| registry.provider(route.provider_id).is_ok_and(|p| p.weights.is_none()));
                    selected = model_menu::choices(ui, "translation-services", &options, current);
                });
            if current.is_some() {
                clear = kit::tool(ui, icons::X, tr!("Clear translation API", "取消选择此翻译 API")).clicked();
            }
            kit::tool(ui, icons::PLUG, edit).clicked()
        }).inner;
        if clear {
            self.select_translation(ui.ctx(), cx, None);
        } else if let Some(route) = selected.filter(|r| current != Some(r)) {
            self.select_translation(ui.ctx(), cx, Some(route));
        } else if manage {
            self.page = self.draft.as_ref().and_then(|p| Page::for_provider(p.kind)).unwrap_or(Page::Cloud);
            cx.emit(Intent::OpenModels);
        }
        if let Some(route) = current && let Ok(provider) = registry.provider(route.provider_id) {
            ui.add(egui::Label::new(egui::RichText::new(&provider.base_url).small().weak()).truncate());
        }
    }
}
