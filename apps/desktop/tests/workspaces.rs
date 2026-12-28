use rd_core::*;
use rd_store::{Store, Table};
use research_desk::desk::{Desk, ProjectInfo};
use research_desk::ui::shell::Section;
use serde_json::json;
use std::fs;

#[tokio::test]
async fn unset_selection_does_not_enter_a_real_project_on_reopen() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let runtime = tokio::runtime::Handle::current();
    let mut desk = Desk::new(store.clone(), runtime.clone())?;
    assert!(desk.projects.is_empty());
    assert!(desk.project_id.0.is_nil());
    let project = desk.add_project("个人研究".into());
    let reopened = Desk::new(store, runtime)?;
    assert!(reopened.project_id.0.is_nil());
    assert_eq!(reopened.projects[0].id, project);
    Ok(())
}

fn legacy_project(store: &Store, selected: bool) -> anyhow::Result<(String, ProjectId)> {
    legacy_project_at(store, selected, None)
}

fn legacy_project_at(
    store: &Store,
    selected: bool,
    vault: Option<&std::path::Path>,
) -> anyhow::Result<(String, ProjectId)> {
    let workspace = WorkspaceId::new();
    let project = ProjectId::new();
    let scope = workspace.to_string();
    let data = json!({
        "id": workspace, "vault_id": RootId::new(), "directory": vault, "first_project": project,
    });
    store.put(Table::Session, "desktop", "last", &data)?;
    store.put(
        Table::Project,
        &scope,
        &project.to_string(),
        &ProjectInfo {
            id: project,
            name: "个人研究".into(),
        },
    )?;
    if selected {
        store.put(Table::Session, &scope, "project", &project)?;
    }
    Ok((scope, project))
}

#[tokio::test]
async fn legacy_default_is_hidden_without_deleting_its_row() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let (scope, project) = legacy_project(&store, true)?;
    let key = format!("{scope}/{project}");
    store.put(Table::Draft, &key, "lab/index", &json!([]))?;
    store.put(
        Table::Session,
        &key,
        "research",
        &json!({"question":"","metric":"","local":false,"online":false,"notes":[],"roots":[]}),
    )?;
    store.put(
        Table::Manuscript,
        &key,
        "writing",
        &json!({"books":[],"current":0,"active":null,"links":[],"positions":[],"reviews":[]}),
    )?;
    let desk = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    assert!(desk.project_id.0.is_nil());
    assert!(desk.projects.is_empty());
    assert!(
        store
            .get::<ProjectInfo>(Table::Project, &scope, &project.to_string())?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn a_legacy_project_with_only_a_model_assignment_remains_selectable() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-legacy-model-").tempdir()?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let (_, id) = legacy_project(&store, true)?;
    let assignments = json!({
        "defaults": {},
        "projects": {(id.to_string()): {
            "Translate": {"provider_id":ProviderId::new(),"model_id":"fixture-translate"}
        }}
    });
    store.put(Table::ModelRoute, "model-center/v1", "assignments", &assignments)?;
    let desk = Desk::new(store, tokio::runtime::Handle::current())?;
    assert_eq!(desk.project_id, id);
    assert!(desk.has_project());
    Ok(())
}

#[tokio::test]
async fn creating_with_the_hidden_legacy_name_reuses_its_id_across_restart() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let vault = temp.path().join("知识库");
    let notes = vault.join("研究想法");
    fs::create_dir_all(&notes)?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let handle = tokio::runtime::Handle::current();
    let (scope, legacy) = legacy_project_at(&store, false, Some(&vault))?;
    let mut desk = Desk::new(store.clone(), handle.clone())?;
    assert!(desk.projects.is_empty());

    let created = desk.add_project("个人研究".into());
    assert_eq!(created, legacy);
    desk.change_project(created);
    drop(desk);
    // The explicit claim survives a restart even before the first note is created.
    let desk = Desk::new(store.clone(), handle.clone())?;
    assert_eq!(desk.project_id, legacy);
    fs::write(
        notes.join("问题.md"),
        "---\nproject: 个人研究\n---\n# 研究问题\n",
    )?;
    drop(desk);
    let reopened = Desk::new(store.clone(), handle)?;
    assert_eq!(reopened.projects.len(), 1);
    assert_eq!(reopened.project_id, legacy);
    assert_eq!(store.list::<ProjectInfo>(Table::Project, &scope)?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn cached_plural_project_links_preserve_legacy_project_without_the_note() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let vault = temp.path().join("知识库");
    let notes = vault.join("研究想法");
    fs::create_dir_all(&notes)?;
    let file = notes.join("问题.md");
    fs::write(&file, "---\nprojects: [另一个课题, 个人研究]\n---\n")?;
    let mut inventory = rd_library::scan(&vault)?;
    let mut note = inventory.notes.pop().unwrap();
    note.online = false;
    fs::rename(&file, temp.path().join("offline.md"))?;

    let store = Store::open(&temp.path().join("缓存"))?;
    let (scope, legacy) = legacy_project_at(&store, true, Some(&vault))?;
    store.put(
        Table::Document,
        &format!("{scope}/library"),
        &note.id.to_string(),
        &note,
    )?;
    let desk = Desk::new(store, tokio::runtime::Handle::current())?;
    assert_eq!(desk.project_id, legacy);
    Ok(())
}

#[tokio::test]
async fn a_legacy_default_with_linked_material_keeps_explicit_selection() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let (scope, project) = legacy_project(&store, true)?;
    let paper = PaperId::new();
    store.put(
        Table::ProjectPaper,
        &format!("{scope}/library"),
        "link",
        &(project, paper),
    )?;
    let desk = Desk::new(store, tokio::runtime::Handle::current())?;
    assert_eq!(desk.project_id, project);
    assert_eq!(desk.projects[0].id, project);
    Ok(())
}

#[tokio::test]
async fn a_legacy_default_with_a_private_pdf_annotation_remains_selectable() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let (scope, project) = legacy_project(&store, false)?;
    let sha = Revision::of(b"synthetic PDF");
    let annotation = rd_reader::Annotation::new(
        project,
        rd_reader::Anchor {
            sha,
            page: 1,
            boxes: vec![],
            excerpt: "Research question".into(),
            block: None,
            needs_review: false,
        },
        rd_reader::MarkStyle::Note,
        "需要复查".into(),
    );
    store.put(
        Table::Annotation,
        &format!("{scope}/reader/{sha}"),
        &annotation.id.to_string(),
        &annotation,
    )?;
    let mut desk = Desk::new(store, tokio::runtime::Handle::current())?;
    assert!(!desk.has_project());
    desk.change_project(project);
    assert!(desk.has_project());
    Ok(())
}

#[tokio::test]
async fn leaving_revokes_old_approvals_and_prevents_unowned_evidence_writes() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-project-").tempdir()?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let runtime = tokio::runtime::Handle::current();
    let mut desk = Desk::new(store.clone(), runtime.clone())?;
    let vault = temp.path().join("知识库");
    fs::create_dir_all(vault.join("论文精读"))?;
    let original = vault.join("论文精读/图.md");
    fs::write(&original, "text")?;
    desk.bind_vault(&vault)?;
    let project = desk.add_project("课题甲".into());
    desk.change_project(project);
    assert!(desk.has_project());
    let file = FileRef {
        root: desk.vault_id,
        path: RelPath::new("论文精读/图.md")?,
    };
    let evidence = Evidence {
        id: EvidenceId::new(),
        source: Source::Text {
            file: file.clone(),
            sha: Revision::of(b"text"),
            lines: LineSpan { start: 1, end: 1 },
        },
        excerpt: "仅课题甲可见".into(),
        verified: false,
    };
    desk.remember(evidence.clone());
    let stage = |desk: &Desk| {
        desk.gate.stage(
            desk.scope(),
            Effect::Save(Change {
                file: file.clone(),
                before: Some(Revision::of(b"text")),
                after: "changed".into(),
            }),
        )
    };
    let staged = stage(&desk);
    let permit = desk.gate.decide(stage(&desk), Decision::Approve)?.unwrap();
    desk.section = Section::Projects;
    desk.leave_project();
    assert!(!desk.has_project());
    assert!(matches!(desk.section, Section::Library));
    assert!(desk.evidence.is_empty());
    assert!(desk.gate.decide(staged, Decision::Approve).is_err());
    assert!(desk.roots.save(permit).is_err());
    assert_eq!(fs::read_to_string(original)?, "text");
    desk.remember(evidence.clone());
    assert!(
        store
            .get::<Evidence>(Table::Evidence, &desk.key(), &evidence.id.to_string())?
            .is_none()
    );

    let mut reopened = Desk::new(store, runtime)?;
    assert!(!reopened.has_project());
    reopened.change_project(project);
    assert_eq!(reopened.evidence[0].excerpt, evidence.excerpt);
    Ok(())
}

#[tokio::test]
async fn standalone_library_and_project_survive_binding_a_vault_and_reopening() -> anyhow::Result<()>
{
    let temp = tempfile::Builder::new().prefix("rd-local-").tempdir()?;
    let vault = temp.path().join("知识库");
    fs::create_dir(&vault)?;
    let store = Store::open(&temp.path().join("缓存"))?;
    let mut cx = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    let standalone = cx.workspace_id;
    let project = cx.add_project("独立实验".into());
    cx.change_project(project);
    let id = PaperId::new();
    let paper = rd_library::Paper {
        id,
        key: "Index2026".into(),
        ..Default::default()
    };
    store.put(
        rd_store::Table::Paper,
        &cx.workspace_key(),
        &id.to_string(),
        &paper,
    )?;
    cx.bind_vault(&vault)?;
    assert_ne!(standalone, cx.workspace_id);
    drop(cx);
    let mut restored = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    restored.use_standalone()?;
    assert_eq!(restored.project_id, project);
    assert_eq!(restored.workspace_id, standalone);
    let recovered = store
        .get::<rd_library::Paper>(
            rd_store::Table::Paper,
            &restored.workspace_key(),
            &id.to_string(),
        )?
        .unwrap();
    assert_eq!(recovered.key, "Index2026");
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn a_replaced_vault_cannot_redirect_or_prevent_startup() -> anyhow::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-mount-").tempdir()?;
    let mount = temp.path().join("资料");
    let outside = temp.path().join("外部");
    fs::create_dir(&mount)?;
    fs::create_dir(&outside)?;
    let store = Store::open(&temp.path().join("应用"))?;
    let mut ui = Desk::new(store.clone(), tokio::runtime::Handle::current())?;
    ui.bind_vault(&mount)?;
    drop(ui);
    fs::rename(&mount, temp.path().join("原件"))?;
    junction::create(&outside, &mount)?;
    let reopened = Desk::new(store, tokio::runtime::Handle::current())?;
    assert!(reopened.vault.is_none());
    assert_eq!(fs::read_dir(&outside)?.count(), 0);
    junction::delete(&mount)?;
    Ok(())
}

#[tokio::test]
async fn reopening_a_vault_recovers_its_project_but_does_not_share_approvals() {
    let tmp = tempfile::Builder::new()
        .prefix("rd-desk-")
        .tempdir()
        .unwrap();
    let first = tmp.path().join("课题甲");
    let second = tmp.path().join("实验室 乙");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let store = Store::open(&tmp.path().join("应用数据")).unwrap();
    let mut cx = Desk::new(store.clone(), tokio::runtime::Handle::current()).unwrap();
    cx.bind_vault(&first).unwrap();
    let id = cx.add_project("vector-index-frontier".into());
    cx.change_project(id);
    let workspace = cx.workspace_id;
    let file = FileRef {
        root: cx.vault_id,
        path: RelPath::new("研究概念/图.md").unwrap(),
    };
    let source = Source::Text {
        file: file.clone(),
        sha: Revision::of(b"hi"),
        lines: LineSpan { start: 1, end: 1 },
    };
    cx.remember(Evidence {
        id: EvidenceId::new(),
        source,
        excerpt: "只与课题甲共享".to_owned(),
        verified: false,
    });
    let staged = cx.gate.stage(
        cx.scope(),
        Effect::Save(Change {
            file,
            before: None,
            after: "not allowed".into(),
        }),
    );
    cx.bind_vault(&second).unwrap();
    assert_ne!(cx.workspace_id, workspace);
    assert!(cx.evidence.is_empty());
    assert!(!cx.projects.iter().any(|p| p.id == id));
    assert!(cx.gate.decide(staged, Decision::Approve).is_err());
    assert!(cx.bind_vault(store.root()).is_err());
    cx.bind_vault(&first).unwrap();
    drop(cx);
    let restored = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
    assert_eq!(restored.workspace_id, workspace);
    assert_eq!(restored.project_id, id);
    assert_eq!(restored.evidence[0].excerpt, "只与课题甲共享");
    assert!(!first.join("研究概念").exists());
}
