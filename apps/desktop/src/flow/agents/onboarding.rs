use super::*;

fn omp(dir: &std::path::Path, profile: &str, models: &[&str]) -> Installation {
    Installation {
        kind: Harness::Omp,
        program: Program {
            exe: dir.join("omp.exe"),
            script: None,
        },
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        config: None,
        default_model: models.first().map(|m| (*m).to_string()),
        profile: BTreeMap::from([("OMP_PROFILE".to_owned(), profile.to_owned())]),
        environment: Vec::new(),
    }
}

fn pristine(dir: &std::path::Path, store: &Store) -> Result<Catalog> {
    Ok(Catalog {
        started: true,
        prefs: Preferences::load(store)?,
        installed: vec![omp(dir, "profile-a", &[])],
        ..Default::default()
    })
}

fn inject(
    catalog: &mut Catalog,
    runtime: &tokio::runtime::Handle,
    store: &Store,
    item: Installation,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    catalog.rx = Some(rx);
    catalog.queued = false;
    tx.send(Scan {
        installed: vec![item],
        origins: Origins::new(),
        tools: Vec::new(),
        invalid: Vec::new(),
    })
    .unwrap();
    catalog.tick(&egui::Context::default(), runtime, store, &mut Vec::new());
}

mod picker {
    use super::*;
    use crate::{
        desk::{Desk, Intent},
        flow::{models::{self, Operation, Outcome, Service}, research::agent::Route},
        ui::{conversation::{selector, studio}, kit::{self, icons}, models::Panel},
    };
    use egui::{Align, Context, Event, Layout, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
    use rd_core::{ProjectId, Purpose, ReasoningEffort};
    use std::collections::HashMap;

    struct Composer {
        cx: Desk,
        ctx: Context,
        width: f32,
        clock: f64,
        route: Route,
        project: bool,
        settings: Option<Panel>,
        submitted: usize,
        _dir: tempfile::TempDir,
    }

    impl Composer {
        fn new(width: f32, models: &[&str]) -> Result<Self> {
            let dir = tempfile::Builder::new().prefix("rd-agent-onboarding-ui-").tempdir()?;
            let store = Store::open(&dir.path().join("store"))?;
            let mut agents = pristine(dir.path(), &store)?;
            agents.installed = vec![omp(dir.path(), "profile-a", models)];
            let mut cx = Desk::new(store, tokio::runtime::Handle::current())?;
            cx.agents = agents;
            cx.queue.clear();
            let ctx = Context::default();
            crate::ui::theme::install(&ctx);
            ctx.all_styles_mut(|style| style.animation_time = 0.);
            Ok(Self {
                cx, ctx, width, clock: 0., route: Route::Default, project: false,
                settings: None, submitted: 0, _dir: dir,
            })
        }

        async fn load_api(&mut self) -> Result<()> {
            let Outcome::Ready(engine) = models::run(
                None, Operation::Load(self.cx.store.clone()), Default::default(), |_| {},
            ).await? else { panic!("model registry") };
            self.cx.engine = Some(engine);
            Ok(())
        }

        fn opt_in(&mut self, models: &[&str]) -> Result<()> {
            let cx = &mut self.cx;
            cx.agents.set_agent(Harness::Omp, true, &cx.store)?;
            inject(&mut cx.agents, &tokio::runtime::Handle::current(), &cx.store,
                omp(self._dir.path(), "profile-a", models));
            assert!(cx.agents.choices().is_empty() && cx.agents.resolve()?.is_none());
            for model in models {
                cx.agents.set_model(Harness::Omp, model, true, &cx.store)?;
            }
            assert!(cx.agents.resolve()?.is_none());
            Ok(())
        }

        fn settings(&mut self) {
            self.settings = Some(Panel::default());
            self.visible();
        }

        fn draw(&mut self, events: Vec<Event>) -> HashMap<String, Rect> {
            self.clock += 0.016;
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(self.width, 520.));
            let input = RawInput { screen_rect: Some(screen), time: Some(self.clock), events, ..Default::default() };
            let mut submitted = false;
            let output = self.ctx.run_ui(input, |ui| {
                if let Some(panel) = &mut self.settings {
                    panel.show(ui, &mut self.cx);
                    return;
                }
                studio::input_frame(ui, false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        studio::quiet(ui);
                        studio::add_button(ui);
                        let _ = ui.button(kit::icon(icons::FILE_PDF));
                        kit::tool(ui, icons::MAGNIFYING_GLASS, "Search PDF text locally");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let send = studio::send(ui, true, "Send").clicked();
                            let state = if self.project {
                                selector::show(ui, &mut self.cx, Some(&mut self.route), send)
                            } else {
                                selector::show_library(ui, &mut self.cx, &mut self.route, send)
                            };
                            submitted |= send && matches!(state, selector::Selection::Ready);
                        });
                    });
                });
            });
            let visible = output.shapes.iter().filter_map(|shape| {
                let Shape::Text(text) = &shape.shape else { return None };
                let bounds = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                (!text.galley.elided && screen.intersect(shape.clip_rect).expand(2.).contains_rect(bounds))
                    .then(|| (text.galley.text().to_owned(), bounds))
            }).collect();
            output.drop_without_applying_deltas();
            self.submitted += usize::from(submitted);
            visible
        }

        fn visible(&mut self) -> HashMap<String, Rect> {
            // Allow the egui popup to measure and position itself.
            self.draw(vec![]);
            self.draw(vec![]);
            self.draw(vec![])
        }

        fn tap(&mut self, label: &str) {
            let labels = self.visible();
            let pos = labels.get(label)
                .unwrap_or_else(|| panic!("Not visible: {label}; visible: {:?}", labels.keys())).center();
            self.clock += 0.6;
            for pressed in [true, false] {
                let button = Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: egui::Modifiers::NONE };
                self.draw(vec![Event::PointerMoved(pos), button]);
            }
        }
    }

    #[tokio::test]
    async fn unconfigured_sidebar_only_opens_settings_on_deliberate_click() -> Result<()> {
        let mut page = Composer::new(292., &[])?;
        assert!(!selector::available(&page.cx, &page.route, true));
        let visible = page.visible();
        let setup = tr!("Set default model", "设置默认模型");
        assert!(visible[icons::MAGNIFYING_GLASS].right() < visible[setup].left());
        assert!(visible[setup].right() < visible[icons::ARROW_UP].left());
        assert!(!visible.contains_key(icons::SLIDERS_HORIZONTAL));
        for _ in 0..2 {
            page.tap(icons::ARROW_UP);
            assert!(!page.ctx.any_popup_open());
        }
        assert_eq!(page.submitted, 0);
        assert!(page.cx.queue.is_empty() && !page.cx.agents.busy());
        page.tap(setup);
        assert_eq!(page.cx.queue.len(), 1);
        assert!(matches!(page.cx.queue.front(), Some(Intent::OpenModels)));
        Ok(())
    }

    #[tokio::test]
    async fn setup_requires_tool_opt_in_model_enable_and_a_deliberate_default() -> Result<()> {
        let mut page = Composer::new(700., &[])?;
        page.load_api().await?;
        let setup = tr!("Set default model", "设置默认模型");
        page.tap(setup);
        assert!(matches!(page.cx.queue.pop_front(), Some(Intent::OpenModels)));
        page.settings();
        page.tap(setup);
        assert!(!page.ctx.any_popup_open());
        page.tap(Harness::Omp.name());
        assert!(page.cx.agents.busy());
        inject(&mut page.cx.agents, &tokio::runtime::Handle::current(), &page.cx.store,
            omp(page._dir.path(), "profile-a", &[MUSE]));
        assert!(page.cx.agents.choices().is_empty());
        page.tap("muse-ember-1.1");
        assert_eq!(page.cx.agents.choices()[0].model, MUSE);
        assert!(!selector::available(&page.cx, &page.route, true));
        page.tap(setup);
        page.tap("MUSE Ember 1.1");
        page.settings = None;
        assert!(selector::available(&page.cx, &page.route, true));
        assert_eq!(page.submitted, 0);
        page.width = 292.;
        page.tap(icons::SLIDERS_HORIZONTAL);
        let visible = page.visible();
        let hint = tr!("Applies to all chats using this model, even after restart.", "适用于此模型的所有对话，重启后保留。");
        assert!(visible[hint].bottom() < visible[ReasoningEffort::High.label()].top());
        Ok(())
    }

    #[tokio::test]
    async fn settings_default_serves_repeated_chat_and_reader_sends_and_survives_restart() -> Result<()> {
        let mut page = Composer::new(700., &[])?;
        page.load_api().await?;
        page.opt_in(&["other-model", MUSE])?;
        page.settings();
        page.tap(tr!("Set default model", "设置默认模型"));
        page.tap("MUSE Ember 1.1");
        assert_eq!(page.cx.agents.resolve()?.unwrap().model, MUSE);
        page.settings = None;
        page.tap(icons::SLIDERS_HORIZONTAL);
        page.tap(ReasoningEffort::High.label());
        assert_eq!(page.submitted, 0);
        for project in [true, false, false] {
            page.project = project;
            page.tap(icons::ARROW_UP);
            assert!(!page.ctx.any_popup_open());
        }
        assert_eq!(page.submitted, 3);
        page.tap("MUSE Ember 1.1");
        page.tap("other-model");
        assert_eq!(page.route.library_native(&page.cx)?.unwrap().model, "other-model");
        assert_eq!(Route::Default.native(&page.cx)?.unwrap().model, MUSE);
        assert_eq!(page.submitted, 3);
        let Composer { _dir: dir, cx, .. } = page;
        drop(cx);
        let store = Store::open(&dir.path().join("store"))?;
        let mut reopened = pristine(dir.path(), &store)?;
        inject(&mut reopened, &tokio::runtime::Handle::current(), &store,
            omp(dir.path(), "profile-a", &[MUSE, "other-model"]));
        let choice = reopened.resolve()?.unwrap();
        assert_eq!(choice.model, MUSE);
        assert_eq!(reopened.effort(choice), ReasoningEffort::High);
        inject(&mut reopened, &tokio::runtime::Handle::current(), &store,
            omp(dir.path(), "profile-b", &[MUSE]));
        assert!(reopened.resolve().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn disabled_cli_default_blocks_an_existing_api_until_the_user_switches() -> Result<()> {
        let mut page = Composer::new(700., &[])?;
        page.load_api().await?;
        let mut service = Service::CustomMessages.draft()?;
        service.base_url = "https://choice.invalid/v1".into();
        service.models = vec!["api-small".into()];
        let provider = service.id;
        models::run(page.cx.engine.clone(), Operation::Save(service), Default::default(), |_| {}).await?;
        page.settings();
        page.tap(tr!("Set default model", "设置默认模型"));
        page.tap("api-small");
        page.opt_in(&[MUSE])?;
        page.cx.agents.choose(Some(page.cx.agents.choices()[0].clone()), &page.cx.store)?;
        page.cx.agents.set_agent(Harness::Omp, false, &page.cx.store)?;
        page.settings = None;
        page.tap(icons::ARROW_UP);
        assert!(page.route.library_native(&page.cx).is_err());
        assert!(!selector::available(&page.cx, &page.route, true));
        assert!(!selector::available(&page.cx, &page.route, false));
        assert_eq!(page.submitted, 0);
        assert!(!page.ctx.any_popup_open());
        let project = page.cx.add_project("Scoped API".into());
        page.cx.change_project(project);
        let engine = page.cx.engine.as_ref().unwrap();
        let assigned = engine.registry().assigned(Purpose::Research, None).cloned();
        engine.select(Purpose::Research, Some(page.cx.project_id), assigned)?;
        assert!(selector::available(&page.cx, &page.route, false));
        assert!(!selector::available(&page.cx, &page.route, true));
        page.settings();
        page.tap(tr!("Unavailable · choose another model", "模型不可用，请重新选择"));
        page.tap("api-small");
        assert!(page.cx.agents.resolve()?.is_none());
        let saved = page.cx.engine.as_ref().unwrap().resolve(Purpose::Research, ProjectId(uuid::Uuid::nil()), None)?;
        assert_eq!(saved.provider_id, provider);
        Ok(())
    }

    #[tokio::test]
    async fn library_override_never_replaces_persisted_api_or_project_choice() -> Result<()> {
        let mut page = Composer::new(700., &[])?;
        page.load_api().await?;
        let mut service = Service::CustomMessages.draft()?;
        service.base_url = "https://menu.invalid/v1".into();
        service.models = vec!["api-small".into(), "api-large".into()];
        let provider = service.id;
        models::run(page.cx.engine.clone(), Operation::Save(service), Default::default(), |_| {}).await?;
        page.settings();
        page.tap(tr!("Set default model", "设置默认模型"));
        page.tap("api-small");
        page.settings = None;
        page.tap("api-small");
        page.tap("api-large");
        assert!(selector::available(&page.cx, &page.route, true));
        let picked = page.route.api().unwrap();
        assert_eq!(picked.provider_id, provider);
        assert_eq!(picked.model_id, "api-large");
        let global = ProjectId(uuid::Uuid::nil());
        assert_eq!(page.cx.engine.as_ref().unwrap().resolve(Purpose::Research, global, None)?.model_id, "api-small");
        page.tap("api-large");
        page.tap(tr!("Use default", "沿用默认模型"));
        assert!(matches!(page.route, Route::Default));
        page.tap(icons::ARROW_UP);
        assert_eq!(page.submitted, 1);
        let Composer { _dir: dir, cx, .. } = page;
        drop(cx);
        let store = Store::open(&dir.path().join("store"))?;
        let Outcome::Ready(engine) = models::run(
            None, Operation::Load(store), Default::default(), |_| {},
        ).await? else { panic!("model registry") };
        let saved = engine.resolve(Purpose::Research, global, None)?;
        assert_eq!((saved.provider_id, saved.model_id.as_str()), (provider, "api-small"));
        Ok(())
    }
}
