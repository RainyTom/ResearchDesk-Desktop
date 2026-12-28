use super::*;
use rd_store::Store;

#[test]
fn toolbar_keeps_skill_names_until_they_no_longer_fit() {
    let mut items = builtins();
    items.retain(|r| matches!(&*r.id, "peer-reviewer" | "baseline-alignment" | "counterexample-check"));
    for (item, title) in items.iter_mut().zip(["审稿", "核证", "Alignment"]) {
        item.title = title.into();
    }
    let measure = |text: &str| text.chars().count() as f32;
    let all = "审稿 · 核证 · Alignment";
    assert_eq!(selection_caption(&items, measure(all), measure), all);
    assert_eq!(selection_caption(&items, 10., measure), "审稿 · 核证 +1");
    assert_eq!(selection_caption(&items, 5., measure), "审稿 +2");
}

#[tokio::test]
async fn local_names_and_saved_selections_never_expose_metadata_and_cancel_discards_a_ready_load() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-picker-").tempdir()?;
    let mut cx = Desk::new(Store::open(&temp.path().join("state"))?, tokio::runtime::Handle::current())?;
    let project = cx.add_project("Study".into());
    cx.change_project(project);
    let mut prefs = crate::flow::research::Project::default();
    prefs.locations.root = temp.path().join("PRIVATE_LOCATION");
    let dir = prefs.locations.root.join(".agents/skills/claim-check");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("SKILL.md"), "---\nname: claim-check\ndescription: PRIVATE_DESCRIPTION\n---\nPRIVATE_BODY")?;
    for source in [".agents", ".claude"] {
        let dir = prefs.locations.root.join(source).join("skills/ambiguous-role");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("SKILL.md"), format!(
            "---\nname: ambiguous-role\ndescription: PRIVATE_DESCRIPTION\n---\nPRIVATE_BODY {source}"
        ))?;
    }
    cx.project_home = Some(prefs.locations.root.clone());
    cx.store.put(rd_store::Table::Session, &cx.key(), "research", &prefs)?;
    let loader = Loader::capture(&cx, true)?;
    let inventory = loader.scan(|| false)?;
    assert_eq!(inventory.entries.len(), 1);
    assert_eq!(inventory.entries[0].name, "claim-check");
    let recipe = loader.load(inventory.entries[0].clone())?;
    let mut picker = Picker {
        local: Some((loader.clone(), inventory)), browsing: true, skills: true, ..Default::default()
    };
    picker.bundle.choose(builtins().remove(0))?;
    let (tx, rx) = oneshot::channel();
    picker.pending = Some(rx);
    assert!(tx.send(Ok(Loaded::Selected(recipe.clone()))).is_ok());
    picker.cancel();
    assert_eq!(picker.receive(), None);
    assert_eq!(picker.bundle.skills(), 0);
    let (tx, rx) = oneshot::channel();
    picker.pending = Some(rx);
    assert!(tx.send(Ok(Loaded::Selected(recipe))).is_ok());
    assert_eq!(picker.receive(), Some(true));
    loader.save_preset("Read", &picker.bundle, &|| false)?;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    for saved in [false, true] {
        if saved {
            picker.saved.open = true;
            picker.saved.list(loader.presets()?);
        }
        let output = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360., 820.))),
            ..Default::default()
        }, |ui| {
            picker.catalog(ui, &cx, true, 810.);
        });
        let visible = output.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        }).collect::<Vec<_>>().join("\n");
        let ax = format!("{:?}", output.platform_output.accesskit_update.as_ref().unwrap().nodes);
        output.drop_without_applying_deltas();
        for surface in [visible, ax] {
            assert!(surface.contains("claim-check"));
            if saved {
                assert!(surface.contains("Read"));
            } else {
                assert!(surface.contains(tr!("Rename", "重命名")));
            }
            for hidden in ["ambiguous-role", "PRIVATE_", "SKILL.md", ".agents", "Preview", "预览"] {
                assert!(!surface.contains(hidden), "exposed {hidden}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_preset_keeps_the_active_role_and_only_a_success_reports_a_change() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-picker-").tempdir()?;
    let cx = Desk::new(Store::open(&temp.path().join("state"))?, tokio::runtime::Handle::current())?;
    let loader = Loader::capture(&cx, false)?;
    let mut picker = Picker::default();
    let mut proposed = Bundle::default();
    for r in builtins() {
        match &*r.id {
            "peer-reviewer" => picker.bundle.choose(r)?,
            "reproduction-specialist" => proposed.choose(r)?,
            _ => (),
        }
    }
    loader.save_preset("Methods", &proposed, &|| false)?;
    let preset = loader.presets()?.pop().unwrap();
    for removed in [true, false] {
        if removed {
            loader.remove_preset(&preset, &|| false)?;
        } else {
            loader.save_preset("Methods", &proposed, &|| false)?;
        }
        let (tx, rx) = oneshot::channel();
        picker.pending = Some(rx);
        let result = loader.resolve_preset(&preset, false, &|| false).map(Loaded::Applied);
        assert!(tx.send(result).is_ok());
        assert_eq!(picker.receive(), (!removed).then_some(true));
        let expected = if removed { "peer-reviewer" } else { "reproduction-specialist" };
        assert_eq!(&*picker.bundle.items()[0].id, expected);
    }
    let (tx, rx) = oneshot::channel();
    picker.pending = Some(rx);
    let result = loader.resolve_preset(&preset, false, &|| false).map(Loaded::Applied);
    assert!(tx.send(result).is_ok());
    assert_eq!(picker.receive(), Some(false), "applying an identical preset must keep the history boundary");
    picker.saved.open = true;
    let (tx, rx) = oneshot::channel();
    picker.pending = Some(rx);
    picker.cancel();
    assert!(!picker.saved.open && tx.is_closed(), "cancelled listing should return to the method choices");
    Ok(())
}
