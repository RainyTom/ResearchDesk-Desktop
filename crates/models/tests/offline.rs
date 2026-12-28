//! Explicit operator-only acceptance: no model discovery, installation or network egress.
use rd_core::{BlockRequest, Decision, Disclosure, Effect, Purpose, Revision, Scope};
use rd_models::{Gateway, ModelRoute, Provider, Registry, Weights, prepare_translation};
use rd_platform::{Credentials, Gate, ManagedLaunch};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires explicit selection of a real Index Translate GGUF and local launch approval"]
async fn index_translate_real() -> rd_core::Result<()> {
    let path = PathBuf::from(
        std::env::var_os("RD_INDEX_TRANSLATE_GGUF")
            .expect("set RD_INDEX_TRANSLATE_GGUF to the operator-selected absolute file path"),
    );
    let mut registry = Registry::default();
    let provider = registry.register(Provider::managed(Weights::inspect(&path)?, false)?)?;
    assert!(provider.translation_only);
    assert!(provider.models[0].starts_with("Index-Translate-2B-"));
    let scope = Scope::default();
    registry.choose(
        Purpose::Translate,
        Some(scope.project_id),
        Some(ModelRoute {
            provider_id: provider.id,
            model_id: provider.models[0].clone(),
        }),
    )?;
    let gateway = Gateway::new(registry, Credentials::default())?;
    let gate = Gate::default();
    let pending = gateway.prepare(provider.id, Default::default(), ManagedLaunch::DEFAULT_SLOTS)?;
    let command = pending.launch().clone();
    println!("{:?} {:?}", command.exe, command.args);
    let start = gate.stage(scope.clone(), Effect::Run(command));
    gateway
        .start(
            pending,
            gate.decide(start, Decision::Approve)?.expect("launch"),
            CancellationToken::new(),
        )
        .await?;
    let result = async {
        let route = gateway.resolve(Purpose::Translate, scope.project_id, None)?;
        let text = "The index contains 32 vectors.";
        let block = BlockRequest {
            id: Revision::of(text.as_bytes()),
            text: text.into(),
            protected_spans: Vec::new(),
            target_language: "简体中文".into(),
        };
        let request = prepare_translation(&route, &block, &[]);
        println!(
            "{} / {} / {:?}",
            route.model_id, route.base_url, route.weights
        );
        let send = gate.stage(
            scope,
            Effect::Send(Disclosure {
                route,
                requests: vec![request],
                description: "Index Translate 单句离线验收".into(),
            }),
        );
        let ticket = gate
            .decide(send, Decision::Approve)?
            .expect("send")
            .into_calls()?
            .pop()
            .expect("one ticket");
        gateway.complete_translation(ticket, CancellationToken::new(), 0).await
    }
    .await;
    gateway.stop(provider.id).await?;
    let reply = result?;
    println!("译文：{}\n用量：{:?}", reply.text, reply.usage);
    assert!(reply.text.contains("32"));
    assert!(
        reply
            .text
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    );
    assert!(!reply.text.contains("<think>"));
    assert!(gateway.active().is_none());
    Ok(())
}
