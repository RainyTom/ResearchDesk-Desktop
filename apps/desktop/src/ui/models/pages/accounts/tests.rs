use super::*;
use rd_core::{ProviderKind, Result};

#[test]
fn equal_names_and_identical_model_ids_stay_bound_to_distinct_accounts() -> Result<()> {
    let mut registry = Registry::default();
    let mut first = Provider::remote(ProviderKind::OpenAiChat, "研究组", "https://one.invalid/v1")?;
    first.set_model_enabled("proxy/model-x", true);
    first.set_model_enabled("proxy/removed", true);
    first.disable_catalog();
    first.set_model_enabled("proxy/model-x", true);
    let mut second =
        Provider::remote(ProviderKind::OpenAiChat, "研究组", "https://two.invalid/v1")?;
    second.translation_only = true;
    second.set_model_enabled("proxy/model-x", true);
    let first = registry.register(first)?;
    let second = registry.register(second)?;
    assert_ne!(name(&registry, &first), name(&registry, &second));
    let routes = |purpose, query: &str| {
        let mut result: Vec<_> = role_items(&registry, purpose, query)
            .into_iter()
            .filter_map(|item| match item {
                RoleItem::Heading(..) => None,
                RoleItem::Model(p, id) => Some((p.id, id)),
            })
            .collect();
        result.sort_unstable();
        result
    };
    let mut both = [(first.id, "proxy/model-x"), (second.id, "proxy/model-x")];
    both.sort_unstable();
    assert_eq!(routes(Purpose::Translate, "研究"), both);
    assert_eq!(
        routes(Purpose::Translate, "TWO.INVALID"),
        [(second.id, "proxy/model-x")]
    );
    assert_eq!(
        routes(Purpose::Research, "MODEL-X"),
        [(first.id, "proxy/model-x")]
    );
    assert!(routes(Purpose::Translate, "removed").is_empty());
    Ok(())
}
