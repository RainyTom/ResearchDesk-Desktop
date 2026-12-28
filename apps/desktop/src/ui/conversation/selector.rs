//! Composers follow the configured default; a picker changes only the open chat.
use super::studio;
use crate::{
    desk::{Desk, Intent},
    flow::{
        agents::{Choice, MUSE},
        models::{Engine, ModelRoute},
        research::agent::Route,
    },
    ui::{kit::{self, icons}, model_menu},
};
use egui::{Popup, PopupCloseBehavior, Ui};
use rd_core::{tr, trf, DeskError, ProjectId, ProviderKind, Purpose, ReasoningEffort, Result, RouteSnapshot};
use rd_platform::agents::{Harness, Program};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(crate) enum Selection {
    Ready,
    Blocked,
    Changed,
}

enum Active<'a> {
    Cli(&'a Choice),
    Api(&'a Engine, ModelRoute, Option<String>),
}

impl<'a> Active<'a> {
    fn resolve(cx: &'a Desk, chat: Option<&Route>, library: bool) -> Result<Self> {
        let native = match chat {
            Some(route) if library => route.library_native(cx)?,
            Some(route) => route.native(cx)?,
            None => cx.agents.resolve()?,
        };
        if let Some(choice) = native {
            return Ok(Self::Cli(choice));
        }
        let engine = cx.engine.as_ref().ok_or_else(|| {
            DeskError::Unavailable(tr!("Set a default model in Settings.", "请在设置中指定默认模型。").into())
        })?;
        let project = if library { ProjectId(uuid::Uuid::nil()) } else { cx.project_id };
        let api = engine.resolve(Purpose::Research, project, chat.and_then(Route::api).cloned())?;
        let registry = engine.registry();
        let provider = registry.check(&api)?;
        rd_research::protect_secrets(&api.model_id)?;
        rd_research::protect_secrets(&provider.label)?;
        let local = provider.weights.is_some().then(|| provider.label.clone());
        Ok(Self::Api(engine, ModelRoute { provider_id: api.provider_id, model_id: api.model_id }, local))
    }

    fn model(&self) -> &str {
        match self {
            Self::Cli(c) if c.model.is_empty() => c.installation.kind.name(),
            Self::Cli(c) => &c.model,
            Self::Api(_, route, local) => local.as_deref().unwrap_or(&route.model_id),
        }
    }

    fn effort(&self, cx: &Desk) -> (ReasoningEffort, &'static [ReasoningEffort]) {
        match self {
            Self::Cli(c) => (cx.agents.effort(c), cx.agents.efforts(c)),
            Self::Api(engine, route, _) => (engine.effort(route), engine.efforts(route)),
        }
    }
}

/// Public identity of the route a turn was dispatched on, frozen once at send time.
/// It holds no credentials, disclosures or request text: the API arm is the public
/// `RouteSnapshot` the permit re-check compares, plus its reasoning effort.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum RouteStamp {
    Cli {
        model: String,
        kind: Harness,
        program: Program,
        profile: BTreeMap<String, String>,
        default_model: Option<String>,
        effort: ReasoningEffort,
    },
    Api {
        route: RouteSnapshot,
        effort: ReasoningEffort,
    },
}

impl RouteStamp {
    /// `same_cli` identity plus effort, against a borrowed current choice.
    fn cli_matches(&self, choice: &Choice, effort: ReasoningEffort) -> bool {
        let Self::Cli { model, kind, program, profile, default_model, effort: frozen } = self else {
            return false;
        };
        effort == *frozen
            && choice.model == *model
            && choice.installation.kind == *kind
            && choice.installation.program == *program
            && choice.installation.profile == *profile
            && (!choice.model.is_empty() || choice.installation.default_model == *default_model)
    }
}

fn native_choice<'a>(cx: &'a Desk, route: &Route, library: bool) -> Result<Option<&'a Choice>> {
    if library { route.library_native(cx) } else { route.native(cx) }
}

/// Freeze the currently selected route. Resolution runs once, at dispatch, mirroring
/// `Active::resolve` but keeping the snapshot it discards; a route that cannot be
/// resolved freezes nothing instead of borrowing an older turn's identity.
pub(crate) fn freeze_stamp(cx: &Desk, route: &Route, library: bool) -> Option<RouteStamp> {
    if let Some(choice) = native_choice(cx, route, library).ok()? {
        return Some(RouteStamp::Cli {
            model: choice.model.clone(),
            kind: choice.installation.kind,
            program: choice.installation.program.clone(),
            profile: choice.installation.profile.clone(),
            default_model: choice.installation.default_model.clone(),
            effort: cx.agents.effort(choice),
        });
    }
    let engine = cx.engine.as_ref()?;
    let project = if library { ProjectId(uuid::Uuid::nil()) } else { cx.project_id };
    let snapshot = engine.resolve(Purpose::Research, project, route.api().cloned()).ok()?;
    let registry = engine.registry();
    let provider = registry.check(&snapshot).ok()?;
    rd_research::protect_secrets(&snapshot.model_id).ok()?;
    rd_research::protect_secrets(&provider.label).ok()?;
    let effort = engine.reviewed_effort(&snapshot).ok()?;
    Some(RouteStamp::Api { route: snapshot, effort })
}

/// Whether a frozen identity is still the route this chat would dispatch on now.
/// The live selection is compared field by field as borrowed: no snapshot, label or
/// menu is built and no service is probed, so this is safe to ask once per frame.
pub(crate) fn stamp_current(cx: &Desk, route: &Route, library: bool, stamp: &RouteStamp) -> bool {
    let native = native_choice(cx, route, library);
    match stamp {
        RouteStamp::Cli { .. } => match native {
            Ok(Some(choice)) => stamp.cli_matches(choice, cx.agents.effort(choice)),
            _ => false,
        },
        RouteStamp::Api { route: snapshot, effort } => {
            if !matches!(native, Ok(None)) {
                return false;
            }
            let Some(engine) = cx.engine.as_ref() else { return false; };
            let project = if library { ProjectId(uuid::Uuid::nil()) } else { cx.project_id };
            let registry = engine.registry();
            let Some(choice) = route
                .api()
                .or_else(|| registry.assigned(Purpose::Research, Some(project)))
                .or_else(|| registry.assigned(Purpose::Research, None))
            else {
                return false;
            };
            if choice.provider_id != snapshot.provider_id || choice.model_id != snapshot.model_id {
                return false;
            }
            let Ok(provider) = registry.provider(choice.provider_id) else { return false; };
            if rd_research::protect_secrets(&snapshot.model_id).is_err()
                || rd_research::protect_secrets(&provider.label).is_err()
                || provider.kind != snapshot.kind
                || provider.revision != snapshot.revision
                || !provider.models.contains(&snapshot.model_id)
                || !provider.allows(Purpose::Research, &snapshot.model_id)
                || provider.workspace != snapshot.workspace
                || provider.weights.as_ref().map(|w| w.sha) != snapshot.weights
            {
                return false;
            }
            if snapshot.kind == ProviderKind::ManagedGguf {
                let live = engine.activity();
                let current = live.borrow();
                if !matches!(&*current, Some(m) if m.provider_id == snapshot.provider_id && Some(m.sha) == snapshot.weights) {
                    return false;
                }
            } else if provider.base_url != snapshot.base_url {
                return false;
            }
            registry.effort(snapshot.provider_id, &snapshot.model_id) == *effort
        }
    }
}

fn setup(ui: &mut Ui, cx: &mut Desk, submit: bool, error: &DeskError) -> Selection {
    let full = tr!("Set default model", "设置默认模型");
    let short = tr!("Set model", "设置模型");
    let width = ui.available_width();
    let label = [full, short].into_iter().find(|s| {
        kit::text_width(ui, egui::RichText::new(*s).size(13.)) + 2. * ui.spacing().button_padding.x + 2. <= width
    });
    let response = if let Some(label) = label {
        ui.add(egui::Button::new(egui::RichText::new(label).size(13.).color(ui.visuals().hyperlink_color))
            .min_size(egui::vec2(0., 30.)).frame_when_inactive(false)).accessible_name(full)
    } else {
        kit::tool(ui, icons::GEAR, full)
    };
    if response.on_hover_ui(|ui| { ui.label(error.to_string()); }).clicked() {
        cx.emit(Intent::OpenModels);
        return Selection::Changed;
    }
    if submit { cx.status(error.to_string()); }
    Selection::Blocked
}

fn pickers(ui: &mut Ui, model: &str, level: &str, hint: &str) -> (Option<egui::Response>, egui::Response) {
    let name = if model == MUSE { "MUSE Ember 1.1" } else { model };
    let room = ui.available_width() - ui.spacing().item_spacing.x;
    let model_width = studio::picker_width(ui, name);
    let chevron = studio::chevron_width(ui);
    let effort = (!level.is_empty()).then(|| {
        let effort_width = studio::picker_width(ui, level);
        // Drop chevrons before either value, then show the reasoning icon instead of a fragment.
        let limit = if room >= model_width + effort_width {
            effort_width
        } else if room >= model_width + effort_width - 2. * chevron {
            effort_width - chevron
        } else if room < model_width - chevron + 30. && room >= effort_width + 140. {
            effort_width
        } else {
            30.
        };
        studio::picker(ui, level, hint, kit::icon(icons::SLIDERS_HORIZONTAL).size(16.).into(), limit)
    });
    let remaining = ui.available_width();
    let short = name.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(name);
    let visible = if remaining + chevron >= model_width { name } else { short };
    (effort, studio::model_button(ui, visible, model, remaining))
}

/// Resolve only configured labels. Meter popovers must never launch discovery or read a secret.
pub(crate) fn status_label(cx:&Desk, route:&Route, library:bool)->String {
    match Active::resolve(cx,Some(route),library) {
        Ok(Active::Cli(choice))=>choice.label(),
        Ok(Active::Api(engine,selected,local))=>{
            if let Some(name)=local {return name;}
            let registry=engine.registry();
            match registry.provider(selected.provider_id) {
                Ok(p)=>format!("{} · {}", p.label, selected.model_id),
                Err(_)=>String::new(),
            }
        }
        Err(_)=>String::new(),
    }
}

/// Check just the selected delivery, without building the menu or probing any service.
/// Library/reader chats pass `true` to exclude project assignments.
pub(crate) fn available(cx: &Desk, route: &Route, library: bool) -> bool {
    Active::resolve(cx, Some(route), library).is_ok()
}

fn reasoning_menu(ui: &mut Ui, current: ReasoningEffort, levels: &[ReasoningEffort]) -> Option<ReasoningEffort> {
    ui.set_width(menu_width(ui, 280.));
    ui.spacing_mut().item_spacing.y = 4.;
    ui.label(kit::emphasis(tr!("Reasoning effort", "推理强度"), 15.));
    ui.add(egui::Label::new(egui::RichText::new(tr!(
        "Applies to all chats using this model, even after restart.",
        "适用于此模型的所有对话，重启后保留。"
    )).weak().size(13.)).wrap());
    ui.separator();
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().content_rect().height() - 140.).clamp(48., 280.))
        .min_scrolled_height(0.)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for &level in levels {
                let button = egui::Button::selectable(current == level, (level.label(), egui::Atom::grow()))
                    .min_size(egui::vec2(ui.available_width(), 30.)).corner_radius(8);
                if ui.add(button).clicked() {
                    chosen = Some(level);
                    ui.close();
                }
            }
        });
    chosen
}

/// Project chats honor a project assignment. No route means the read-only global default.
pub(crate) fn show(ui: &mut Ui, cx: &mut Desk, chat: Option<&mut Route>, submit: bool) -> Selection {
    let library = chat.is_none();
    controls(ui, cx, chat, library, submit)
}

/// Library and reader chats never inherit a project assignment, even with a project open.
pub(crate) fn show_library(ui: &mut Ui, cx: &mut Desk, route: &mut Route, submit: bool) -> Selection {
    controls(ui, cx, Some(route), true, submit)
}

fn controls(ui: &mut Ui, cx: &mut Desk, chat: Option<&mut Route>, library: bool, submit: bool) -> Selection {
    let resolved = Active::resolve(cx, chat.as_deref(), library);
    let follows_default = matches!(chat.as_deref(), None | Some(Route::Default));
    if let Err(error) = &resolved && follows_default {
        return setup(ui, cx, submit, error);
    }
    let active = resolved.as_ref().ok();
    let (current, levels) = active.map(|a| a.effort(cx)).unwrap_or_default();
    let level = match (levels.len(), current) {
        (0 | 1, _) => "",
        (_, ReasoningEffort::Default) => tr!("Reasoning", "推理强度"),
        _ => current.label(),
    };
    let hint = if level.is_empty() { String::new() } else {
        trf!("Reasoning effort: {}", "推理强度：{}", current.label())
    };
    let model = active.map_or(tr!("Unavailable", "模型不可用"), Active::model);
    let (effort, button) = pickers(ui, model, level, &hint);
    let button = button.on_hover_ui(|ui| match active {
        Some(Active::Cli(c)) => { ui.label(c.installation.kind.name()); }
        Some(Active::Api(engine, route, _)) => {
            if let Ok(provider) = engine.registry().provider(route.provider_id) {
                ui.label(provider.caption());
            }
        }
        None => {}
    });
    let frame = egui::Frame::popup(ui.style()).corner_radius(10).inner_margin(10);
    let mut chosen = None;
    if let Some(effort) = effort {
        Popup::menu(&effort).frame(frame).show(|ui| {
            chosen = reasoning_menu(ui, current, levels);
        });
    }
    let mut next = None;
    let mut settings = false;
    let popup = Popup::menu(&button).frame(frame).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_width(menu_width(ui, 352.));
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.spacing_mut().item_spacing.y = 3.;
        if chat.is_some() {
            ui.label(kit::emphasis(tr!("Chat model", "对话模型"), 15.));
            if !follows_default {
                if kit::action(ui, icons::ARROWS_CLOCKWISE, tr!("Use default", "沿用默认模型")).clicked() {
                    next = Some(Route::Default);
                    ui.close();
                }
                if let Err(error) = &resolved {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                }
            } else {
                kit::muted(ui, tr!("Choosing another model affects this chat only.", "切换模型仅对本次对话生效。"));
            }
            let (cli, api) = match active {
                Some(Active::Cli(c)) => (Some(*c), None),
                Some(Active::Api(_, route, _)) => (None, Some(route)),
                None => (None, None),
            };
            if let Some(route) = model_menu::enabled_route(ui, cx, cli, api) { next = Some(route); }
            ui.separator();
        }
        if kit::action(ui, icons::GEAR, tr!("Models & API", "模型与 API")).clicked() {
            settings = true;
            ui.close();
        }
    });
    if let Some(level) = chosen {
        let outcome = match resolved {
            Ok(Active::Cli(choice)) => {
                let choice = choice.clone();
                cx.agents.set_effort(&choice, level, &cx.store)
            }
            Ok(Active::Api(engine, route, _)) => engine.set_effort(&route, level),
            Err(error) => Err(error),
        };
        if let Err(error) = outcome { cx.status(error.to_string()); }
    } else if settings {
        cx.emit(Intent::OpenModels);
    } else if let (Some(chat), Some(route)) = (chat, next) {
        *chat = route;
    } else if popup.is_some() || ui.ctx().any_popup_open() {
        return Selection::Blocked;
    } else if let Err(error) = resolved {
        if submit { cx.status(error.to_string()); }
        return Selection::Blocked;
    } else {
        return Selection::Ready;
    }
    ui.ctx().request_repaint();
    Selection::Changed
}

fn menu_width(ui: &Ui, requested: f32) -> f32 {
    requested.min((ui.ctx().content_rect().width() - 36.).max(100.))
}

#[test]
fn toolbar_spends_available_width_on_the_full_model_and_keeps_both_pickers() {
    use crate::ui::{kit::geometry, theme};
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let model = "provider/large-scientific-question-answering-model-2026";
    let level = "Extra high";
    let draw = |width| geometry::draw(&ctx, width, vec![], |ui| {
        studio::quiet(ui);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                studio::send(ui, true, "Submit");
                pickers(ui, model, level, "Reasoning level");
            });
        });
    });
    let scene = draw(640.);
    scene.text(model, 1, false);
    scene.text(level, 1, false);
    for scene in [scene, draw(244.), draw(114.)] {
        let model = scene.button(model);
        let effort = scene.button("Reasoning level");
        let send = scene.button("Submit");
        assert!(model.width() >= 30. && effort.width() >= 30.);
        assert!(model.right() < effort.left() && effort.right() < send.left());
    }
}

#[test]
fn cli_stamp_uses_same_cli_identity_plus_effort() {
    use rd_platform::agents::{Harness, Program};
    fn choice(model: &str) -> Choice {
        use rd_platform::agents::{Harness, Installation, Program};
        Choice {
            installation: Installation {
                kind: Harness::Codex,
                program: Program { exe: "codex.exe".into(), script: None },
                default_model: Some("cli-default".into()),
                models: vec![],
                profile: Default::default(),
                config: None,
                environment: vec![],
            },
            model: model.into(),
        }
    }
    let stamp = RouteStamp::Cli {
        model: "first".into(),
        kind: Harness::Codex,
        program: Program { exe: "codex.exe".into(), script: None },
        profile: Default::default(),
        default_model: Some("cli-default".into()),
        effort: ReasoningEffort::Default,
    };
    assert!(stamp.cli_matches(&choice("first"), ReasoningEffort::Default));
    assert!(!stamp.cli_matches(&choice("second"), ReasoningEffort::Default));
    assert!(!stamp.cli_matches(&choice("first"), ReasoningEffort::High));
    let mut other_program = choice("first");
    other_program.installation.program.exe = "other.exe".into();
    assert!(!stamp.cli_matches(&other_program, ReasoningEffort::Default));
    // With the CLI's own default model, a changed catalog default is a changed route.
    let mut empty = stamp.clone();
    if let RouteStamp::Cli { model, .. } = &mut empty {
        model.clear();
    }
    assert!(empty.cli_matches(&choice(""), ReasoningEffort::Default));
    let mut changed_default = choice("");
    changed_default.installation.default_model = Some("other-default".into());
    assert!(!empty.cli_matches(&changed_default, ReasoningEffort::Default));
}

#[tokio::test]
async fn frozen_api_stamp_rejects_provider_model_settings_and_scope_switches() -> Result<()> {
    use crate::flow::models::{ModelRoute, Operation, Outcome, Service};
    use rd_core::ProviderId;
    let dir = tempfile::Builder::new().prefix("rd-route-stamp-").tempdir()?;
    let store = rd_store::Store::open(dir.path())?;
    let mut cx = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    let project = cx.add_project("Stamp".into());
    cx.change_project(project);
    let Outcome::Ready(engine) =
        crate::flow::models::run(None, Operation::Load(store), Default::default(), |_| {}).await?
    else {
        panic!("expected a loaded model registry");
    };
    let mut a = Service::CustomMessages.draft()?;
    a.base_url = "https://stamp-a.invalid/v1".into();
    a.models = vec!["shared-model".into(), "other-model".into()];
    let a_id = a.id;
    let mut b = Service::CustomMessages.draft()?;
    b.base_url = "https://stamp-b.invalid/v1".into();
    b.models = vec!["shared-model".into()];
    let b_id = b.id;
    let save = |operation| crate::flow::models::run(Some(engine.clone()), operation, Default::default(), |_| {});
    save(Operation::Save(a)).await?;
    save(Operation::Save(b)).await?;
    let route = |provider_id: ProviderId, model: &str| {
        Route::Api(Some(ModelRoute { provider_id, model_id: model.into() }))
    };
    let select = |scope: Option<ProjectId>, provider_id: ProviderId, model: &str| {
        save(Operation::Select(Purpose::Research, scope, Some(ModelRoute { provider_id, model_id: model.into() })))
    };
    select(None, a_id, "shared-model").await?;
    cx.engine = Some(engine.clone());
    let a_shared = route(a_id, "shared-model");
    let stamp = freeze_stamp(&cx, &a_shared, false).expect("api route should freeze");
    assert!(stamp_current(&cx, &a_shared, false, &stamp));
    // The identical model id on another provider is a different route.
    assert!(!stamp_current(&cx, &route(b_id, "shared-model"), false, &stamp));
    // Another model on the same provider is a different route.
    assert!(!stamp_current(&cx, &route(a_id, "other-model"), false, &stamp));
    // An unknown provider is unavailable, never a fallback.
    assert!(!stamp_current(&cx, &route(ProviderId::new(), "shared-model"), false, &stamp));
    // A settings switch of the global default invalidates the default-following stamp.
    let default_stamp = freeze_stamp(&cx, &Route::Default, false).expect("default should freeze");
    assert!(stamp_current(&cx, &Route::Default, false, &default_stamp));
    select(None, b_id, "shared-model").await?;
    assert!(!stamp_current(&cx, &Route::Default, false, &default_stamp));
    select(None, a_id, "shared-model").await?;
    // A stamp is only current in the scope it was frozen in: library stamps resolve
    // globally, project stamps honor the project assignment.
    select(Some(project), a_id, "other-model").await?;
    let library_stamp = freeze_stamp(&cx, &Route::Default, true).expect("library default should freeze");
    assert!(stamp_current(&cx, &Route::Default, true, &library_stamp));
    assert!(!stamp_current(&cx, &Route::Default, false, &library_stamp));
    let project_stamp = freeze_stamp(&cx, &Route::Default, false).expect("project default should freeze");
    assert!(stamp_current(&cx, &Route::Default, false, &project_stamp));
    assert!(!stamp_current(&cx, &Route::Default, true, &project_stamp));
    // Without an engine nothing freezes and nothing stays current.
    let engine = cx.engine.take();
    assert!(freeze_stamp(&cx, &a_shared, false).is_none());
    assert!(!stamp_current(&cx, &a_shared, false, &stamp));
    cx.engine = engine;
    Ok(())
}
