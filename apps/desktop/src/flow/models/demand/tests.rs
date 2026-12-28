use super::*;
use crate::flow::models::{Operation, Outcome, Service, run};
use rd_core::{ProjectId, Revision};
use rd_models::{ModelRoute, Weights};
use rd_reader::{Block, BlockKind, Glossary, TranslationCache, TranslationJob};
use rd_store::Store;
use std::{pin::pin, task::{Context, Waker}};

fn local() -> Result<(tempfile::TempDir, Engine, ModelRoute)> {
    let dir = tempfile::Builder::new().prefix("rd-demand-").tempdir()?;
    let engine = Engine::load(Store::open(&dir.path().join("data"))?)?;
    let path = dir.path().join("local.gguf");
    let mut header = [0u8; 24];
    header[..4].copy_from_slice(b"GGUF");
    header[4] = 3;
    header[8] = 1;
    std::fs::write(&path, header)?;
    let weights = Weights::inspect(&path)?;
    let Outcome::Acquired(id) = engine.register_translation_weights(weights.clone())? else {
        panic!("expected a registered model");
    };
    assert!(matches!(engine.register_translation_weights(weights)?, Outcome::Acquired(other) if id == other));
    let route = ModelRoute {
        provider_id: id,
        model_id: engine.registry().provider(id)?.models[0].clone(),
    };
    Ok((dir, engine, route))
}

#[tokio::test]
async fn stopped_selection_reopens_cached_work_without_a_runtime_or_weights() -> Result<()> {
    let (dir, engine, pick) = local()?;
    let project = ProjectId::new();
    let mut service = Service::Local.draft()?;
    service.models.push("legacy".into());
    let legacy = ModelRoute { provider_id: engine.save(service)?.id, model_id: "legacy".into() };
    engine.select(Purpose::Translate, Some(project), Some(legacy.clone()))?;
    run(
        Some(engine.clone()),
        Operation::Select(Purpose::Translate, None, Some(pick.clone())),
        CancellationToken::new(),
        |_| {},
    ).await?;
    let profile = engine.translation_profile()?;
    assert!(profile.base_url.is_empty());
    assert_eq!(profile.provider_id, pick.provider_id);
    assert_eq!(profile.weights, Some(Revision::file(&dir.path().join("local.gguf"))?));
    assert!(engine.resolve(Purpose::Translate, project, Some(legacy.clone())).is_err());
    assert!(engine.active().is_none());

    let block = Block {
        id: Revision::of(b"paper paragraph"),
        text: "Search the index.".into(),
        kind: BlockKind::Body,
        lines: vec![],
    };
    let glossary = Glossary::default();
    let mut prior = profile.clone();
    prior.base_url = "http://127.0.0.1:43129/v1".into();
    let mut cache = TranslationCache::default();
    cache.insert(TranslationJob::new(&block, 1, &prior, &glossary).finish("搜索索引。"));
    std::fs::rename(dir.path().join("local.gguf"), dir.path().join("moved.gguf"))?;
    let reopened = Engine::load(engine.0.store.clone())?;
    assert_eq!(reopened.registry().assigned(Purpose::Translate, Some(project)), Some(&legacy));
    let offline = reopened.translation_profile()?;
    assert_eq!(offline, profile);
    assert_eq!(cache.current(&block, &offline, &glossary).unwrap().text, "搜索索引。");
    assert!(reopened.acquire_translation(&offline, &Gate::default(), Scope::default(), CancellationToken::new()).await.is_err());
    assert_eq!(reopened.translation_profile()?, profile);
    assert!(reopened.active().is_none());
    Ok(())
}

#[tokio::test]
async fn only_the_current_managed_default_can_request_a_local_process() -> Result<()> {
    let (_dir, engine, pick) = local()?;
    engine.select(Purpose::Translate, None, Some(pick.clone()))?;
    let old = engine.translation_profile()?;
    let gate = Gate::default();
    let mut forged = old.clone();
    forged.base_url = "http://127.0.0.1:4444/v1".into();
    assert!(matches!(engine.acquire_translation(&forged, &gate, Scope::default(), CancellationToken::new()).await, Err(DeskError::Conflict(_))));
    assert!(matches!(run(Some(engine.clone()), Operation::PrepareGeneral(pick.provider_id), CancellationToken::new(), |_| {}).await, Err(DeskError::Denied(_))));
    let mut service = Service::Local.draft()?;
    service.base_url = "http://127.0.0.1:48123/v1/".into();
    service.models.push("external".into());
    let mut saved = engine.save(service)?;
    engine.select(Purpose::Translate, None, Some(ModelRoute { provider_id: saved.id, model_id: "external".into() }))?;
    let external = engine.translation_profile()?;
    assert_eq!(external.base_url, "http://127.0.0.1:48123/v1");
    assert!(matches!(engine.acquire_translation(&external, &gate, Scope::default(), CancellationToken::new()).await, Err(DeskError::Denied(_))));
    assert!(matches!(engine.acquire_translation(&old, &gate, Scope::default(), CancellationToken::new()).await, Err(DeskError::Conflict(_))));
    saved.disable_catalog();
    engine.save(saved)?;
    assert!(engine.translation_profile().is_err());
    assert!(engine.active().is_none());
    Ok(())
}

#[tokio::test]
async fn cancelling_one_waiter_preserves_the_other_but_exit_interrupts_startup() -> Result<()> {
    let (_dir, engine, pick) = local()?;
    engine.select(Purpose::Translate, None, Some(pick))?;
    let profile = engine.translation_profile()?;
    let gate = Gate::default();
    // Hold the real transition barrier so neither request can touch a runtime.
    let barrier = engine.0.demand.turn.lock().await;
    let mut cx = Context::from_waker(Waker::noop());
    let cancel = CancellationToken::new();
    let mut first = pin!(engine.acquire_translation(&profile, &gate, Scope::default(), cancel.clone()));
    let mut second = pin!(engine.acquire_translation(&profile, &gate, Scope::default(), CancellationToken::new()));
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert!(second.as_mut().poll(&mut cx).is_pending());
    cancel.cancel();
    assert!(matches!(first.await, Err(DeskError::Cancelled)));
    assert!(second.as_mut().poll(&mut cx).is_pending());
    let mut close = pin!(engine.shutdown_translation());
    assert!(close.as_mut().poll(&mut cx).is_pending());
    assert!(matches!(second.await, Err(DeskError::Cancelled)));
    drop(barrier);
    close.await;
    assert!(matches!(engine.acquire_translation(&profile, &gate, Scope::default(), CancellationToken::new()).await, Err(DeskError::Cancelled)));
    assert!(engine.active().is_none());
    Ok(())
}

#[test]
fn stale_startup_cannot_revive_or_retire_a_replacement_after_reselection() -> Result<()> {
    let (_dir, engine, pick) = local()?;
    engine.select(Purpose::Translate, None, Some(pick.clone()))?;
    let profile = engine.translation_profile()?;
    let old = engine.claim_translation(&profile)?;
    engine.select(Purpose::Translate, None, None)?;
    engine.select(Purpose::Translate, None, Some(pick))?;
    assert!(old.stop.is_cancelled());
    let first = engine.claim_translation(&profile)?;
    let second = engine.claim_translation(&profile)?;
    assert!(Arc::ptr_eq(&first, &second));
    let stop = first.stop.clone();
    drop(old);
    drop(first);
    assert!(!stop.is_cancelled());
    drop(second);
    assert!(stop.is_cancelled());
    Ok(())
}

#[test]
fn a_provider_edit_invalidates_pending_work_even_when_the_model_id_is_unchanged() -> Result<()> {
    let (_dir, engine, pick) = local()?;
    engine.select(Purpose::Translate, None, Some(pick.clone()))?;
    let profile = engine.translation_profile()?;
    let old = engine.claim_translation(&profile)?;
    let mut provider = engine.registry().provider(pick.provider_id)?.clone();
    provider.translation_only = false;
    engine.save(provider)?;
    assert!(old.stop.is_cancelled());
    assert!(matches!(engine.claim_translation(&profile), Err(DeskError::Conflict(_))));
    assert_ne!(engine.translation_profile()?.revision, profile.revision);
    assert!(!engine.can_stop_general(pick.provider_id));
    Ok(())
}
