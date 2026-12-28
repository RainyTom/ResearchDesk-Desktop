use super::*;
use crate::flow::models::{self, Outcome};
use rd_core::{Revision, trf};
use rd_models::Weights;

fn local(preset: TranslationPreset, path: std::path::PathBuf) -> Provider {
    let item = preset.item();
    Provider::managed(Weights {
        path, bytes: item.bytes, sha: item.sha256.parse().unwrap(),
    }, true).unwrap()
}

fn add(registry: &mut Registry, preset: TranslationPreset, name: &str) -> Provider {
    registry.register(local(preset, std::env::temp_dir().join(name))).unwrap()
}

#[test]
fn an_import_with_a_preset_filename_but_different_bytes_is_not_the_download() {
    let preset = TranslationPreset::Index;
    let mut registry = Registry::default();
    let p = registry
        .register(
            Provider::managed(
                Weights {
                    path: std::env::temp_dir().join(preset.item().file),
                    bytes: preset.item().bytes,
                    sha: Revision::of(b"an unrelated quantization"),
                },
                true,
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(preset_for(&p), None);
    assert!(installed(&registry, preset, Some(p.id)).is_none());
}

#[test]
fn an_assigned_duplicate_of_the_same_model_keeps_its_real_provider_identity() {
    let mut registry = Registry::default();
    let preset = TranslationPreset::Index;
    let a = add(&mut registry, preset, "a.gguf");
    let b = add(&mut registry, preset, "b.gguf");
    for assigned in [a.id, b.id] {
        assert_eq!(installed(&registry, preset, Some(assigned)).unwrap().id, assigned);
    }
}

#[test]
fn previewing_another_preset_does_not_change_the_global_translator() {
    let mut registry = Registry::default();
    let a = add(&mut registry, TranslationPreset::Index, "index.gguf");
    registry
        .choose(
            Purpose::Translate,
            None,
            Some(ModelRoute {
                provider_id: a.id,
                model_id: a.models[0].clone(),
            }),
        )
        .unwrap();
    let mut state = Translation::default();
    assert_eq!(state.selected(&registry), Pick::Local(a.id));
    state.pick = Some(Pick::Preset(TranslationPreset::HyMt3));
    assert_eq!(state.selected(&registry), Pick::Preset(TranslationPreset::HyMt3));
    let b = add(&mut registry, TranslationPreset::HyMt3, "hy.gguf");
    assert_eq!(state.selected(&registry), Pick::Local(b.id));
    state.pick = None;
    assert_eq!(state.selected(&registry), Pick::Local(a.id));
}

async fn loaded_desk(dir: &tempfile::TempDir) -> anyhow::Result<Desk> {
    let store = rd_store::Store::open(dir.path())?;
    let mut cx = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    let Outcome::Ready(engine) = models::run(
        None, Operation::Load(store), tokio_util::sync::CancellationToken::new(), |_| {},
    ).await? else { panic!("failed to load local model settings") };
    cx.engine = Some(engine);
    cx.models_visible = true;
    Ok(cx)
}

type Visible = Vec<(String, egui::Rect)>;

fn draw(
    ctx: &Context,
    panel: &mut Panel,
    cx: &mut Desk,
    size: egui::Vec2,
    click: Option<(egui::Pos2, bool)>,
) -> Visible {
    use crate::ui::settings;
    let mut settings = settings::Panel::default();
    settings.select(settings::Page::Translation);
    let appearance = settings::Appearance {
        language: rd_core::Language::current(),
        theme: egui::ThemePreference::System,
        font_scale: None,
        face: Default::default(),
        reading: Default::default(),
        reduced_motion: false,
    };
    frame(ctx, size, click, |root| {
        settings::overlay(root.ctx(), |ui| {
            let _ = settings.show(ui, appearance, |ui, _| panel.show_translation(ui, cx));
        });
    })
}

fn frame(
    ctx: &Context,
    size: egui::Vec2,
    click: Option<(egui::Pos2, bool)>,
    body: impl FnMut(&mut Ui),
) -> Visible {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
    if let Some((pos, pressed)) = click {
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        });
    }
    let output = ctx.run_ui(input, body);
    let visible = output.shapes.iter().filter_map(|shape| {
        let egui::epaint::Shape::Text(text) = &shape.shape else { return None };
        let bounds = text.galley.rect.translate(text.pos.to_vec2());
        (!text.galley.elided && screen.intersect(shape.clip_rect).expand(1.).contains_rect(bounds))
            .then(|| (text.galley.text().to_owned(), bounds))
    }).collect();
    output.drop_without_applying_deltas();
    visible
}

fn locate(visible: &Visible, title: &str) -> egui::Rect {
    visible.iter().find(|(label, _)| label == title)
        .unwrap_or_else(|| panic!("Missing or clipped: {title}; visible: {visible:?}")).1
}

#[tokio::test]
async fn selecting_an_api_in_a_project_updates_only_the_global_translator() -> anyhow::Result<()> {
    use crate::flow::models::Service;
    let dir = tempfile::Builder::new().prefix("rd-translator-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let project = cx.add_project("Analysis".into());
    cx.change_project(project);
    assert!(cx.has_project());
    let mut service = Service::Local.draft()?;
    service.set_model_enabled("translator", true);
    let route = ModelRoute { provider_id: service.id, model_id: "translator".into() };
    models::run(cx.engine.clone(), Operation::Save(service), Default::default(), |_| {}).await?;
    let mut panel = Panel::default();
    panel.select_translation(&Context::default(), &cx, Some(route.clone()));
    panel.work.take().unwrap().finished.await??;
    let registry = cx.engine.as_ref().unwrap().registry();
    assert_eq!(registry.assigned(Purpose::Translate, None), Some(&route));
    assert!(registry.assigned(Purpose::Translate, Some(project)).is_none());
    Ok(())
}

#[tokio::test]
async fn target_language_follows_the_user_across_projects_and_translator_tabs() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-language-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let first = cx.add_project("Analysis".into());
    let second = cx.add_project("Writing".into());
    cx.change_project(first);
    let engine = cx.engine.clone().unwrap();
    assert_eq!(engine.target_language(), TargetLanguage::SimplifiedChinese);

    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut panel = Panel::default();
    let size = vec2(410., 600.);
    for (current, next, tab, project) in [
        (TargetLanguage::SimplifiedChinese, TargetLanguage::Japanese, tr!("Your API", "自有 API"), second),
        (TargetLanguage::Japanese, TargetLanguage::English, tr!("Local models", "本地模型"), first),
    ] {
        for title in [current.label(), next.label(), tab] {
            draw(&ctx, &mut panel, &mut cx, size, None);
            let visible = draw(&ctx, &mut panel, &mut cx, size, None);
            let pos = locate(&visible, title).center();
            for pressed in [true, false] {
                draw(&ctx, &mut panel, &mut cx, size, Some((pos, pressed)));
            }
            if title == next.label() {
                assert_eq!(engine.target_language(), next);
            }
        }
        cx.change_project(project);
        let visible = draw(&ctx, &mut panel, &mut cx, size, None);
        locate(&visible, next.label());
        locate(&visible, if project == second {
            tr!("Manage services", "管理服务")
        } else {
            tr!("Use CPU only", "仅使用 CPU")
        });
        assert_eq!(cx.engine.as_ref().unwrap().target_language(), next);
        assert!(panel.work.is_none() && panel.review.is_none());
        assert!(engine.registry().assigned(Purpose::Translate, None).is_none());
    }
    Ok(())
}

#[test]
fn target_warning_uses_the_saved_assignment_even_when_idle_not_the_preview() {
    let mut registry = Registry::default();
    let index = add(&mut registry, TranslationPreset::Index, "index.gguf");
    let route = ModelRoute { provider_id: index.id, model_id: index.models[0].clone() };
    let mut choices = Choices {
        registry: &registry, assigned: Some(&route),
        selected: Pick::Preset(TranslationPreset::HyMt3),
    };
    let language = TargetLanguage::TraditionalChinese;
    assert_eq!(choices.unsupported_target(language), Some(TranslationPreset::Index));
    assert_eq!(choices.unsupported_target(TargetLanguage::Japanese), None);
    choices.selected = Pick::Service;
    assert_eq!(choices.unsupported_target(language), Some(TranslationPreset::Index));
    choices.assigned = None;
    assert_eq!(choices.unsupported_target(language), None);
}

#[tokio::test]
async fn translation_controls_fit_without_scope_or_trial_actions_and_apply_immediately() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-translator-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let project = cx.add_project("Analysis".into());
    cx.change_project(project);
    let engine = cx.engine.clone().unwrap();
    engine.set_parallelism(1)?;
    engine.set_temperature(0)?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut panel = Panel::default();
    for size in [vec2(410., 600.), vec2(980., 740.)] {
        for _ in 0..2 { draw(&ctx, &mut panel, &mut cx, size, None); }
        let visible = draw(&ctx, &mut panel, &mut cx, size, None);
        let forbidden = [
            tr!("User default", "用户默认"), tr!("This project", "当前课题"),
            tr!("Advanced", "高级设置"), tr!("Test translation", "试译"),
        ];
        assert!(!visible.iter().any(|(s, _)| forbidden.contains(&s.as_str())));
        let labels = [
            tr!("Target language", "目标语言"), TargetLanguage::SimplifiedChinese.label(),
            tr!("Use CPU only", "仅使用 CPU"), tr!("Parallel paragraphs", "并行段落数"),
            "1", "2", "3", "4", tr!("Temperature", "温度"),
        ];
        for (i, label) in labels.iter().enumerate() {
            let rect = locate(&visible, label);
            for other in &labels[..i] {
                assert!(!rect.intersects(locate(&visible, other)), "{label} overlaps {other}");
            }
        }
        if engine.parallelism() == 1 {
            let four = locate(&visible, "4").center();
            let temperature = locate(&visible, tr!("Temperature", "温度"));
            let value = locate(&visible, "0.0");
            let midpoint = egui::pos2((temperature.right() + value.left()) / 2., value.center().y);
            let cpu = engine.cpu_only();
            for pos in [four, midpoint, locate(&visible, tr!("Use CPU only", "仅使用 CPU")).center()] {
                for pressed in [true, false] {
                    draw(&ctx, &mut panel, &mut cx, size, Some((pos, pressed)));
                }
            }
            assert_eq!(engine.parallelism(), 4);
            assert_eq!(engine.cpu_only(), !cpu);
            assert!((4..=6).contains(&engine.temperature()));
            assert!(panel.work.is_none() && panel.review.is_none());
        }
    }
    Ok(())
}

#[test]
fn general_ai_confirmation_waits_for_an_explicit_choice() {
    use rd_core::Decision;
    for (cpu, button) in [(false, tr!("Cancel", "取消")), (true, tr!("Start", "启动"))] {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let render = |click| {
            let mut decision = None;
            let visible = frame(&ctx, vec2(340., 300.), click, |ui| {
                decision = super::super::general_confirmation(ui, "Example-Q4", cpu);
            });
            (visible, decision)
        };
        let (visible, decision) = render(None);
        assert!(decision.is_none());
        let pos = locate(&visible, button).center();
        locate(&visible, "Example-Q4");
        assert!(visible.iter().any(|(s, _)| s.contains(if cpu { "CPU" } else { "GPU" })));
        for word in [tr!("memory", "内存"), tr!("port", "端口")] {
            assert!(visible.iter().any(|(s, _)| s.contains(word)));
        }
        for word in ["Run program", "运行程序", "argv", "llama-server", "--host"] {
            assert!(!visible.iter().any(|(s, _)| s.contains(word)));
        }
        assert!(render(Some((pos, true))).1.is_none());
        let (_, decision) = render(Some((pos, false)));
        assert!(matches!((cpu, decision), (true, Some(Decision::Approve)) | (false, Some(Decision::Reject))));
    }
}

async fn finish_selection(panel: &mut Panel, ctx: &Context, cx: &mut Desk) -> anyhow::Result<()> {
    let work = panel.work.take().expect("selection must be saved");
    let outcome = work.finished.await??;
    assert!(matches!(outcome, Outcome::Updated(None, _)));
    panel.apply(outcome, work.follow, ctx, cx);
    assert!(panel.work.is_none() && panel.review.is_none());
    Ok(())
}

#[tokio::test]
async fn clicking_an_idle_installed_card_selects_it_globally_without_launching() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-translator-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let project = cx.add_project("Analysis".into());
    cx.change_project(project);
    let preset = TranslationPreset::HyMt3;
    let provider = local(preset, dir.path().join("installed.gguf"));
    let route = ModelRoute { provider_id: provider.id, model_id: provider.models[0].clone() };
    models::run(cx.engine.clone(), Operation::Save(provider), Default::default(), |_| {}).await?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut panel = Panel::default();
    let size = vec2(760., 640.);
    for _ in 0..2 { draw(&ctx, &mut panel, &mut cx, size, None); }
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let card = locate(&visible, preset.name()).center();
    locate(&visible, tr!("Installed", "已安装"));
    assert!(!visible.iter().any(|(s, _)| s == tr!("Selected", "已选用")));
    for pressed in [true, false] {
        draw(&ctx, &mut panel, &mut cx, size, Some((card, pressed)));
        assert_eq!(panel.work.is_some(), !pressed);
    }
    finish_selection(&mut panel, &ctx, &mut cx).await?;
    let registry = cx.engine.as_ref().unwrap().registry();
    assert_eq!(registry.assigned(Purpose::Translate, None), Some(&route));
    assert!(registry.assigned(Purpose::Translate, Some(project)).is_none());
    let selected = draw(&ctx, &mut panel, &mut cx, size, None);
    locate(&selected, tr!("Selected", "已选用"));
    locate(&selected, tr!("Installed", "已安装"));
    let forbidden = [
        tr!("Start", "启动"), tr!("Stop", "停止"), tr!("Enable", "启用"),
        tr!("Running", "运行中"), tr!("Test translation", "试译"),
        tr!("Stop current & switch", "停止当前模型并切换"),
    ];
    assert!(!selected.iter().any(|(s, _)| forbidden.contains(&s.as_str())));
    let short = vec2(354., 340.);
    draw(&ctx, &mut panel, &mut cx, short, None);
    let visible = draw(&ctx, &mut panel, &mut cx, short, None);
    assert!(locate(&visible, tr!("Selected for translation", "已选为翻译模型")).bottom() < short.y - 12.);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn explicit_download_selects_the_verified_installation_without_a_launch() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-download-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    let preset = TranslationPreset::HyMt3;
    let size = vec2(354., 340.);
    for _ in 0..2 { draw(&ctx, &mut panel, &mut cx, size, None); }
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let install = locate(&visible, tr!("Download & install · 1.35 GB", "下载并安装 · 1.35 GB")).center();
    for pressed in [true, false] {
        draw(&ctx, &mut panel, &mut cx, size, Some((install, pressed)));
    }
    // The current-thread executor has not yielded yet. Cancel the transport before it
    // can connect, then feed the registered installation through the same completion path.
    let work = panel.work.as_mut().unwrap();
    assert_eq!(work.downloading, Some(preset));
    std::mem::take(&mut work.cancel).cancel();
    let (done, result) = tokio::sync::oneshot::channel();
    work.finished = result;
    let provider = local(preset, dir.path().join(preset.item().file));
    let route = ModelRoute { provider_id: provider.id, model_id: provider.models[0].clone() };
    models::run(cx.engine.clone(), Operation::Save(provider), Default::default(), |_| {}).await?;
    assert!(cx.engine.as_ref().unwrap().registry().assigned(Purpose::Translate, None).is_none());
    assert!(done.send(Ok(Outcome::Acquired(route.provider_id))).is_ok());
    panel.tick(&ctx, &mut cx);
    finish_selection(&mut panel, &ctx, &mut cx).await?;
    assert_eq!(cx.engine.as_ref().unwrap().registry().assigned(Purpose::Translate, None), Some(&route));

    // A late completion must not replace a newer default even if the page is still visible.
    let late = local(TranslationPreset::Index, dir.path().join("late.gguf"));
    let late_id = late.id;
    models::run(cx.engine.clone(), Operation::Save(late), Default::default(), |_| {}).await?;
    panel.translation.pick = Some(Pick::Preset(TranslationPreset::Index));
    panel.apply(Outcome::Acquired(late_id), Follow::Download(None), &ctx, &mut cx);
    assert!(panel.work.is_none());
    assert_eq!(cx.engine.as_ref().unwrap().registry().assigned(Purpose::Translate, None), Some(&route));
    Ok(())
}

#[tokio::test]
async fn a_general_import_requires_opt_in_before_chat_and_never_replaces_translation() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-translator-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let engine = cx.engine.clone().unwrap();
    let general = Provider::managed(Weights {
        path: dir.path().join("General.gguf"), bytes: 1024, sha: Revision::of(b"general"),
    }, true)?;
    let id = general.id;
    crate::flow::models::run(cx.engine.clone(), Operation::Save(general), Default::default(), |_| {}).await?;
    assert!(engine.registry().choices(Purpose::Research).is_empty());
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    panel.apply(Outcome::Acquired(id), Follow::None, &ctx, &mut cx);
    assert!(panel.work.is_none());
    let roles = Context::default();
    crate::ui::theme::install(&roles);
    panel.page = Page::Routes;
    let visible = frame(&roles, vec2(840., 960.), None, |ui| panel.show(ui, &mut cx));
    assert!(!visible.iter().any(|(s, _)| s == tr!("Start", "启动")));
    let size = vec2(760., 640.);
    for _ in 0..2 { draw(&ctx, &mut panel, &mut cx, size, None); }
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    assert!(!visible.iter().any(|(s, _)| s == tr!("Start", "启动")));
    let opt_in = locate(&visible, tr!("Allow this model for chat and other roles", "允许此模型用于对话等其他用途")).center();
    for pressed in [true, false] {
        draw(&ctx, &mut panel, &mut cx, size, Some((opt_in, pressed)));
    }
    panel.work.take().unwrap().finished.await??;
    let registry = engine.registry();
    assert!(registry.choices(Purpose::Research).iter().any(|(_, route)| route.provider_id == id));
    assert!(registry.assigned(Purpose::Translate, None).is_none());
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    assert!(!visible.iter().any(|(s, _)| s == tr!("Start", "启动")));
    let visible = frame(&roles, vec2(840., 960.), None, |ui| panel.show(ui, &mut cx));
    locate(&visible, tr!("Start", "启动"));
    Ok(())
}

#[tokio::test]
async fn generic_roles_keep_project_choices_but_not_a_second_translator() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-translator-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let project = cx.add_project("Analysis".into());
    cx.change_project(project);
    let mut service = crate::flow::models::Service::Local.draft()?;
    service.set_model_enabled("general", true);
    crate::flow::models::run(cx.engine.clone(), Operation::Save(service), Default::default(), |_| {}).await?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let mut panel = Panel::default();
    panel.page = Page::Routes;
    let visible = frame(&ctx, vec2(840., 960.), None, |ui| panel.show(ui, &mut cx));
    locate(&visible, tr!("Assistant", "研究助手"));
    locate(&visible, tr!("This project", "本课题"));
    locate(&visible, tr!("User default", "用户默认"));
    assert!(!visible.iter().any(|(s, _)| s == "GGUF" || s == tr!("Paper translation", "论文翻译")));
    Ok(())
}

#[tokio::test]
async fn short_dark_settings_keep_the_download_and_pause_controls_above_the_resize_edge() -> anyhow::Result<()> {
    use rd_models::catalog::Progress;
    let dir = tempfile::Builder::new().prefix("rd-install-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut panel = Panel::default();
    let preset = TranslationPreset::HyMt3;
    panel.translation.pick = Some(Pick::Preset(preset));
    panel.tell("Long network error. ".repeat(60), true);
    let size = vec2(354., 340.);
    for _ in 0..2 {
        draw(&ctx, &mut panel, &mut cx, size, None);
    }
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let install = locate(&visible, tr!("Download & install · 1.35 GB", "下载并安装 · 1.35 GB"));
    assert!(install.bottom() < size.y - 12.);
    assert!(panel.work.is_none());

    let gemma = TranslationPreset::Gemma4;
    panel.translation.pick = Some(Pick::Preset(gemma));
    panel.translation.paused[gemma as usize] = true;
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let restrictions = locate(&visible, tr!("Usage policy", "禁止用途政策"));
    let resume = locate(&visible, &trf!("Resume · {}", "继续下载 · {}", super::size(gemma.item().bytes)));
    assert!(restrictions.bottom() < resume.top() && resume.bottom() < size.y - 12.);
    panel.translation.pick = Some(Pick::Preset(preset));

    let total = preset.item().bytes;
    let cancel = tokio_util::sync::CancellationToken::new();
    let (_finish, finished) = tokio::sync::oneshot::channel();
    panel.notice.clear();
    panel.work = Some(super::super::Work {
        scope: cx.scope(), generation: 0, title: || tr!("Downloading…", "正在下载"),
        cancellable: true, downloading: Some(preset), follow: Follow::Download(None),
        loading: false, cancel: cancel.clone(),
        progress: tokio::sync::watch::channel(Progress {
            bytes: total / 2, total, verifying: false,
        }).1,
        finished,
    });
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let pause = locate(&visible, tr!("Pause", "暂停")).center();
    assert!(visible.iter().any(|(text, _)| text.contains("50.0%")));
    for pressed in [true, false] {
        draw(&ctx, &mut panel, &mut cx, size, Some((pause, pressed)));
        assert_eq!(cancel.is_cancelled(), !pressed);
    }
    assert!(matches!(panel.work.as_ref().unwrap().follow, Follow::Detached));
    Ok(())
}

#[tokio::test]
async fn selecting_a_card_updates_the_pinned_cost_without_starting_a_download() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-cost-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    ctx.set_theme(egui::ThemePreference::Light);
    let size = vec2(724., 590.);
    let mut panel = Panel::default();
    for _ in 0..2 {
        draw(&ctx, &mut panel, &mut cx, size, None);
    }
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let card = locate(&visible, TranslationPreset::Index.name()).center();
    for pressed in [true, false] {
        draw(&ctx, &mut panel, &mut cx, size, Some((card, pressed)));
    }
    let visible = draw(&ctx, &mut panel, &mut cx, size, None);
    let install = locate(&visible, tr!("Download & install · 2.08 GB", "下载并安装 · 2.08 GB"));
    assert!(install.top() > card.y);
    assert!(panel.work.is_none() && panel.review.is_none());
    assert!(cx.engine.as_ref().unwrap().registry().assigned(Purpose::Translate, None).is_none());
    Ok(())
}

#[tokio::test]
async fn closing_setup_keeps_the_external_service_draft_and_prevents_late_assignment() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-quick-").tempdir()?;
    let mut cx = loaded_desk(&dir).await?;
    let ctx = Context::default();
    let mut panel = Panel::default();
    let draft = models::Service::DeepSeek.draft()?;
    let draft_id = draft.id;
    panel.select_provider(draft);
    let provider = local(TranslationPreset::HyMt3, dir.path().join("late.gguf"));
    let id = provider.id;
    models::run(cx.engine.clone(), Operation::Save(provider), Default::default(), |_| {}).await?;
    let finished = |outcome, preset, cancelled| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(outcome);
        let cancel = tokio_util::sync::CancellationToken::new();
        if cancelled { cancel.cancel(); }
        super::super::Work {
            scope: cx.scope(), generation: 0, title: || "Downloading", cancellable: true,
            downloading: Some(preset), follow: Follow::Download(None), loading: false,
            cancel, progress: tokio::sync::watch::channel(Default::default()).1, finished: rx,
        }
    };
    let mut late = finished(Ok(Outcome::Acquired(id)), TranslationPreset::HyMt3, true);
    let first = finished(Err(rd_core::DeskError::Cancelled), TranslationPreset::Index, true);
    let second = finished(Err(rd_core::DeskError::Cancelled), TranslationPreset::HyMt2, true);
    panel.work = Some(finished(Ok(Outcome::Acquired(id)), TranslationPreset::HyMt3, false));
    panel.leave_page(&cx);
    panel.translation.pick = Some(Pick::Preset(TranslationPreset::HyMt3));
    panel.tick(&ctx, &mut cx);
    assert_eq!(panel.translation.pick, Some(Pick::Preset(TranslationPreset::HyMt3)));
    assert!(panel.work.is_none() && panel.review.is_none());
    for work in [first, second] {
        panel.work = Some(work);
        panel.tick(&ctx, &mut cx);
    }
    assert!(panel.translation.paused[TranslationPreset::Index as usize]);
    assert!(panel.translation.paused[TranslationPreset::HyMt2 as usize]);
    // Success can have been queued immediately before a cancel click.
    late.scope = cx.scope();
    panel.work = Some(late);
    panel.tick(&ctx, &mut cx);
    assert!(panel.work.is_none() && panel.review.is_none());
    assert_eq!(panel.translation.pick, Some(Pick::Preset(TranslationPreset::HyMt3)));
    assert!(cx.engine.as_ref().unwrap().registry().assigned(Purpose::Translate, None).is_none());
    panel.apply(Outcome::Acquired(id), Follow::None, &ctx, &mut cx);
    assert_eq!(panel.translation.pick, Some(Pick::Local(id)));
    assert_eq!(panel.draft.as_ref().unwrap().id, draft_id);
    assert!(panel.work.is_none());
    Ok(())
}
