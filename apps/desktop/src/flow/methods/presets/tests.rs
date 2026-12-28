use super::*;
use std::{fs, path::Path};

fn open(path: &Path) -> Result<Desk> {
    Desk::new(Store::open(path)?, tokio::runtime::Handle::current())
}

fn review() -> Result<Bundle> {
    let mut bundle = Bundle::default();
    for recipe in builtins() {
        if matches!(&*recipe.id, "peer-reviewer" | "baseline-alignment") {
            bundle.choose(recipe)?;
        }
    }
    Ok(bundle)
}

#[tokio::test]
async fn presets_survive_restart_without_binding_a_folder_or_sharing_scopes() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-presets-").tempdir()?;
    let data = temp.path().join("state");
    let mut cx = open(&data)?;
    let first = cx.add_project("Study".into());
    cx.change_project(first);
    let review = review()?;
    Loader::capture(&cx, true)?.save_preset("审稿", &review, &|| false)?;
    let global = Loader::capture(&cx, false)?;
    assert!(global.presets()?.is_empty());
    global.save_preset("General", &review, &|| false)?;
    drop(global);
    drop(cx);

    let mut cx = open(&data)?;
    let here = Loader::capture(&cx, true)?;
    let global = Loader::capture(&cx, false)?;
    let preset = here.presets()?.pop().unwrap();
    assert_eq!(preset.name(), "审稿");
    assert_eq!(global.presets()?[0].name(), "General");
    assert!(global.resolve_preset(&preset, false, &|| false).is_err());
    let restored = here.resolve_preset(&preset, false, &|| false)?;
    assert_eq!(&*restored.items()[0].id, "peer-reviewer");
    assert_eq!(&*restored.items()[1].id, "baseline-alignment");
    let other = cx.add_project("Other".into());
    cx.change_project(other);
    let there = Loader::capture(&cx, true)?;
    assert!(there.presets()?.is_empty());
    assert!(there.resolve_preset(&preset, false, &|| false).is_err());
    assert!(here.remove_preset(&preset, &|| false).is_err());
    cx.change_project(first);
    here.remove_preset(&preset, &|| false)?;
    assert!(here.presets()?.is_empty());
    assert!(here.resolve_preset(&preset, false, &|| false).is_err());
    let vault = temp.path().join("Vault");
    fs::create_dir_all(&vault)?;
    cx.bind_vault(&vault)?;
    assert!(Loader::capture(&cx, false)?.presets()?.is_empty());
    assert!(global.presets().is_err());
    Ok(())
}

#[tokio::test]
async fn presets_do_not_overwrite_a_name_or_store_an_unsafe_label_or_partial_selection() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-presets-").tempdir()?;
    let cx = open(&temp.path().join("state"))?;
    let loader = Loader::capture(&cx, false)?;
    let bundle = review()?;
    for unsafe_name in [" ", r"C:\private", "/private", "Authorization: Bearer not-a-real-token"] {
        assert!(loader.save_preset(unsafe_name, &bundle, &|| false).is_err());
    }
    let mut skill_only = bundle.clone();
    skill_only.remove(Kind::Agent, "peer-reviewer");
    assert!(loader.save_preset("No role", &skill_only, &|| false).is_err());
    assert!(loader.save_preset("Cancelled", &bundle, &|| true).is_err());
    loader.save_preset("Review", &bundle, &|| false)?;
    let mut alternate = bundle.clone();
    alternate.remove(Kind::Skill, "baseline-alignment");
    assert!(loader.save_preset(" review ", &alternate, &|| false).is_err());
    let saved = loader.presets()?;
    assert_eq!(saved.len(), 1);
    assert_eq!(loader.resolve_preset(&saved[0], false, &|| false)?.skills(), 1);
    Ok(())
}

#[tokio::test]
async fn presets_require_consent_and_the_exact_file_even_with_identical_names_and_bytes() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-presets-").tempdir()?;
    let mut cx = open(&temp.path().join("state"))?;
    let project = cx.add_project("Study".into());
    cx.change_project(project);
    let root = temp.path().join("Research");
    let mut prefs = Project::default();
    prefs.locations.root = root.clone();
    cx.project_home = Some(root.clone());
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    let text = "---\nname: claims\ndescription: PRIVATE_DESCRIPTION\n---\nPRIVATE_BODY";
    let path = root.join(".agents/skills/claims/SKILL.md");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, text)?;
    let loader = Loader::capture(&cx, true)?;
    let mut bundle = review()?;
    let mut entry = loader.scan(|| false)?.entries.into_iter().find(|e| e.path == path).unwrap();
    entry.origin = "Other locale".into();
    bundle.choose(loader.load(entry)?)?;
    assert!(Loader::capture(&cx, false)?.save_preset("Global", &bundle, &|| false).is_err());
    loader.save_preset("Local", &bundle, &|| false)?;
    let rows = cx.store.list::<serde_json::Value>(Table::Session, &loader.preset_scope())?;
    let json = serde_json::to_string(&rows)?;
    assert!(json.contains("peer-reviewer"));
    for forbidden in ["PRIVATE_", "rd-presets-", ".agents", "SKILL.md", "Other locale", &*bundle.items()[0].body] {
        assert!(!json.contains(forbidden));
    }
    let preset = loader.presets()?.pop().unwrap();
    assert_eq!(preset.scans(), (false, true));
    assert!(loader.resolve_preset(&preset, false, &|| false).is_err());
    assert!(loader.resolve_preset(&preset, true, &|| true).is_err());
    let loaded = loader.resolve_preset(&preset, true, &|| false)?;
    assert_eq!(loaded.items()[2].entry().unwrap().path, path);
    let duplicate = root.join(".claude/skills/claims/SKILL.md");
    fs::create_dir_all(duplicate.parent().unwrap())?;
    for other in [text.to_owned(), text.replace("PRIVATE_BODY", "DIFFERENT_BODY")] {
        fs::write(&duplicate, other)?;
        assert!(loader.resolve_preset(&preset, true, &|| false).is_err());
    }
    fs::rename(&duplicate, duplicate.with_extension("old"))?;
    assert!(loader.resolve_preset(&preset, true, &|| false).is_ok());
    fs::write(&path, text.replace("PRIVATE_DESCRIPTION", "Changed metadata"))?;
    assert!(loader.resolve_preset(&preset, true, &|| false).is_err());
    fs::rename(&path, path.with_extension("old"))?;
    assert!(loader.resolve_preset(&preset, true, &|| false).is_err());
    fs::write(&path, text)?;
    assert!(loader.resolve_preset(&preset, true, &|| false).is_err());
    prefs.locations.root = temp.path().join("Elsewhere");
    cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
    assert!(loader.presets().is_err());
    assert!(loader.resolve_preset(&preset, true, &|| false).is_err());
    Ok(())
}
