use super::*;
use crate::flow::models::{self, Outcome};
use rd_core::{Result, Scope};
use rd_platform::Gate;
use tokio_util::sync::CancellationToken;

async fn run(engine: Option<Engine>, operation: Operation) -> Result<Outcome> {
    models::run(engine, operation, CancellationToken::new(), |_| {}).await
}

async fn load(store: &rd_store::Store) -> Result<Engine> {
    let Outcome::Ready(engine) = run(None, Operation::Load(store.clone())).await? else {
        panic!("expected a loaded registry");
    };
    Ok(engine)
}

async fn opt_in(engine: &Engine, provider: Provider) -> Result<()> {
    let gate = Gate::default();
    let proposal = gate.stage(Scope::default(), Effect::Send(provider.catalog_disclosure()?));
    let permit = gate.decide(proposal, Decision::Approve)?.unwrap();
    // Register consent without ticking the network scheduler.
    run(Some(engine.clone()), Operation::Enable(provider, None, permit)).await?;
    Ok(())
}

#[tokio::test]
async fn debounce_keeps_the_new_key_private_and_navigation_commits_only_valid_fields() -> anyhow::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-endpoint-edit-").tempdir()?;
    let store = rd_store::Store::open(dir.path())?;
    let cx = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    let engine = load(&store).await?;
    let mut panel = Panel::default();
    let mut draft = Service::Custom.draft()?;
    draft.base_url = "https://chat.example/v1/".into();
    let id = draft.id;
    panel.select_provider(draft);
    let now = Instant::now();
    let change = |panel: &mut Panel, at| {
        panel.service_edits.change(&engine, &engine.registry(), panel.draft.as_ref().unwrap(), at);
    };
    change(&mut panel, now);
    panel.draft.as_mut().unwrap().label = "Final label".into();
    change(&mut panel, now + EDIT_DELAY / 2);
    panel.secret = "unbound input".into();
    let ctx = egui::Context::default();
    panel.tick_service_edits(&ctx, now + EDIT_DELAY);
    assert!(engine.registry().provider(id).is_err());
    panel.tick_service_edits(&ctx, now + EDIT_DELAY * 2);
    assert_eq!(panel.secret, "unbound input");
    let saved = engine.registry().provider(id)?.clone();
    assert_eq!(saved.label, "Final label");
    assert_eq!(saved.base_url, "https://chat.example/v1");
    assert_eq!(panel.draft.as_ref().unwrap().base_url, "https://chat.example/v1/");
    assert!(!saved.key_bound());
    assert_eq!(saved.catalog_revision(), None);

    panel.draft.as_mut().unwrap().base_url = "https://user:pw@chat.example".into();
    change(&mut panel, now);
    panel.leave_page(&cx);
    assert!(panel.service_edits.error.is_some());
    assert_eq!(engine.registry().provider(id)?, &saved);
    panel.draft.as_mut().unwrap().base_url = "https://other.example/v1".into();
    change(&mut panel, now);
    panel.select_provider(Service::Local.draft()?);
    assert_eq!(engine.registry().provider(id)?.base_url, "https://other.example/v1");
    panel.select_provider(engine.registry().provider(id)?.clone());
    panel.draft.as_mut().unwrap().translation_only = true;
    change(&mut panel, now);
    panel.leave_page(&cx);
    let reopened = load(&store).await?;
    let registry = reopened.registry();
    let final_provider = registry.provider(id)?;
    assert!(final_provider.translation_only);
    assert_eq!(final_provider.base_url, "https://other.example/v1");
    assert!(!final_provider.key_bound());
    assert_eq!(final_provider.catalog_revision(), None);
    Ok(())
}

#[tokio::test]
async fn same_grant_refresh_preserves_live_selections_but_cannot_revive_a_revoked_catalog() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = load(&rd_store::Store::open(dir.path())?).await?;
    let mut service = Service::Local.draft()?;
    let id = service.id;
    service.set_model_enabled("old", true);
    opt_in(&engine, service).await?;
    let before = engine.registry();
    let mut draft = before.provider(id)?.clone();
    draft.label = "Renamed".into();
    let mut refreshed = before.provider(id)?.reconciled_catalog(&[]).unwrap();
    refreshed.set_model_enabled("new", true);
    run(Some(engine.clone()), Operation::Save(refreshed)).await?;
    let saved = engine.save_service(&before, &draft)?;
    assert_eq!(saved.label, "Renamed");
    assert_eq!(saved.models, ["new"]);
    assert_eq!(saved.suspended_models(), ["old"]);
    let superseded = engine.registry();
    opt_in(&engine, saved.clone()).await?;
    let original = engine.registry();
    assert!(engine.save_service(&superseded, &saved).is_err());
    let mut moved = original.provider(id)?.clone();
    moved.base_url = "http://127.0.0.1:8081/v1".into();
    let moved = engine.save_service(&original, &moved)?;
    assert!(moved.models.is_empty() && moved.suspended_models().is_empty());
    assert_eq!(moved.catalog_revision(), None);
    opt_in(&engine, moved).await?;
    let fresh = engine.registry();
    assert!(engine.save_service(&original, original.provider(id)?).is_err());
    assert_eq!(engine.registry().provider(id)?, fresh.provider(id)?);
    Ok(())
}
