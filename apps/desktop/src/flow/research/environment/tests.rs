use super::*;
use crate::desk::Desk;
use std::{fs, path::PathBuf};

pub(in crate::flow::research) const CONFIG: &str = r#"{"machines":[{"alias":"atlas-lab","os":"Linux 6.8","gpu":"RTX 4090","cpu":"Ryzen 7950X","memory_gib":96,"driver":"560.44","runtime":"CUDA 12.6","work_dir":"src/lab","data_dir":"inputs/small"}]}"#;

pub(in crate::flow::research) fn fixture(dir: &tempfile::TempDir) -> Result<(Desk, PathBuf, RouteSnapshot)> {
    let mut cx = Desk::new(
        rd_store::Store::open(&dir.path().join("app"))?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("project A".into());
    cx.change_project(project);
    let path = cx.store.root().join("project-machines").join(cx.workspace_key())
        .join(format!("{project}.json"));
    fs::create_dir_all(path.parent().unwrap())?;
    let route = RouteSnapshot {
        provider_id: ProviderId::new(), kind: ProviderKind::ManagedGguf,
        base_url: "http://127.0.0.1:47123/v1".into(), revision: 7, model_id: "offline".into(),
        weights: Some(Revision::of(b"fixture weights")), workspace: None,
    };
    Ok((cx, path, route))
}

#[tokio::test]
async fn only_the_bound_project_can_read_its_machine_file() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-machine-scope-").tempdir()?;
    let (mut cx, path, route) = fixture(&dir)?;
    let load = |cx: &Desk| Profile::load(&Sources::from_desk(cx), &route, Purpose::Research);
    assert!(load(&cx)?.is_none());
    fs::write(&path, CONFIG)?;
    let profile = load(&cx)?.unwrap();
    let other = cx.add_project("project B".into());
    cx.change_project(other);
    assert!(load(&cx)?.is_none());
    assert!(profile.check_scope(&cx.scope()).is_err());
    cx.leave_project();
    fs::write(path.with_file_name(format!("{}.json", cx.project_id)), CONFIG)?;
    assert!(load(&cx)?.is_none());
    Ok(())
}

#[tokio::test]
async fn external_routes_and_other_roles_do_not_even_parse_local_configuration() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-machine-routes-").tempdir()?;
    let (cx, path, managed) = fixture(&dir)?;
    fs::write(&path, "not JSON")?;
    let io = Sources::from_desk(&cx);
    assert!(Profile::load(&io, &managed, Purpose::Research).is_err());
    for kind in [ProviderKind::OpenAiChat, ProviderKind::AnthropicMessages, ProviderKind::LocalEndpoint] {
        let route = RouteSnapshot { kind, ..managed.clone() };
        assert!(Profile::load(&io, &route, Purpose::Research)?.is_none());
    }
    for role in [Purpose::Translate, Purpose::Notes, Purpose::Code, Purpose::Writing] {
        assert!(Profile::load(&io, &managed, role)?.is_none());
    }
    for route in [
        RouteSnapshot { weights: None, ..managed.clone() },
        RouteSnapshot { base_url: "https://example.invalid/v1".into(), ..managed.clone() },
        RouteSnapshot { base_url: "http://127.0.0.1:123@elsewhere.invalid/v1".into(), ..managed },
    ] {
        assert!(Profile::load(&io, &route, Purpose::Research)?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn invalid_values_oversized_input_and_links_are_rejected_without_echoing_values() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-machine-reject-").tempdir()?;
    let (cx, path, route) = fixture(&dir)?;
    let io = Sources::from_desk(&cx);
    let reject = || {
        let error = Profile::load(&io, &route, Purpose::Research).err().expect("unsafe file accepted");
        assert!(!error.to_string().contains("atlas-lab"));
        assert!(!error.to_string().contains("sensitive"));
        assert!(!error.to_string().contains(&cx.project_id.to_string()));
    };
    for invalid in [
        CONFIG.replace("\"os\"", "\"sensitive\""),
        CONFIG.replace("Linux 6.8", "ssh sensitive"),
        CONFIG.replace("Linux 6.8", "sk-sensitiveabcdef123456"),
        CONFIG.replace("Linux 6.8", r"Linux\ncommands"),
        CONFIG.replace("src/lab", "../sensitive"),
        CONFIG.replace("src/lab", "C:/sensitive"),
        CONFIG.replace("src/lab", "//sensitive/share"),
        CONFIG.replace("96", "0"),
        CONFIG.replace("atlas-lab", &"a".repeat(128)),
        format!("{CONFIG}{}", " ".repeat(4096)),
    ] {
        fs::write(&path, invalid)?;
        reject();
    }
    let target = dir.path().join("sensitive.json");
    fs::write(&target, CONFIG)?;
    fs::remove_file(&path)?;
    fs::hard_link(&target, &path)?;
    reject();
    let parent = path.parent().unwrap();
    let moved = dir.path().join("untrusted");
    fs::rename(parent, &moved)?;
    fs::remove_file(moved.join(path.file_name().unwrap()))?;
    fs::write(moved.join(path.file_name().unwrap()), CONFIG)?;
    junction::create(&moved, parent)?;
    reject();
    Ok(())
}

#[tokio::test]
async fn raw_and_reformatted_machine_details_do_not_reach_the_transcript() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-machine-answer-").tempdir()?;
    let (cx, path, route) = fixture(&dir)?;
    fs::write(&path, CONFIG)?;
    let profile = Profile::load(&Sources::from_desk(&cx), &route, Purpose::Research)?.unwrap();
    for text in [CONFIG, "ATLAS lab", "RTX-4090", "96 GiB", r"inputs\small", "Ryzen 7950X"] {
        assert!(profile.check_answer(text).is_err());
    }
    profile.check_answer("Start with a smaller batch and measure peak memory.")?;
    Ok(())
}
