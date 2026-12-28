//! Project paths are metadata. Only explicitly selected code and typesetting folders
//! become project bindings, and neither selects materials for the assistant.
use crate::{desk::Desk, flow::lab};
use rd_core::{DeskError, Result, tr, trf};
use rd_store::{Batch, Table};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod links;
pub(crate) use links::{Details, Folder, Link, child, role, suggested_purpose};

/// An empty role is unassigned. Older and automatically discovered projects can lack a root.
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Locations {
    pub root: PathBuf,
    pub code: PathBuf,
    pub writing: PathBuf,
    pub baselines: PathBuf,
    pub datasets: PathBuf,
    pub results: PathBuf,
    pub plots: PathBuf,
    pub details: [Details; 6],
    pub custom: Vec<Link>,
    // A saved project is never itself a reusable grant.
    #[serde(skip)]
    pub(crate) grant_on_create: bool,
}

fn checked_root(cx: &Desk, root: &Path) -> Result<PathBuf> {
    if root.as_os_str().is_empty() {
        return Err(DeskError::Invalid(
            tr!("Choose an existing project folder.", "请选择已有的课题目录").into(),
        ));
    }
    cx.roots.validate_project_location(root)
}

impl Locations {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn checked(&self, cx: &Desk) -> Result<Self> {
        let root = checked_root(cx, &self.root)?;
        let optional = |path: &Path, role: &str| {
            if path.as_os_str().is_empty() {
                return Ok(PathBuf::new());
            }
            cx.roots.validate_project_location(path).map_err(|error| match error {
                DeskError::Io(e) => DeskError::Invalid(trf!(
                    "{role}: choose an accessible existing folder ({e}).",
                    "{role}：请选择可访问的已有目录（{e}）"
                )),
                other => other,
            })
        };
        let checked = Self {
            root,
            code: optional(&self.code, tr!("Code", "代码"))?,
            writing: optional(&self.writing, tr!("Manuscript", "稿件"))?,
            baselines: optional(&self.baselines, tr!("Baselines", "基线"))?,
            datasets: optional(&self.datasets, tr!("Dataset preparation", "数据准备"))?,
            results: optional(&self.results, tr!("Raw results", "原始结果"))?,
            plots: optional(&self.plots, tr!("Plot data", "绘图数据"))?,
            details: self.details.clone(),
            custom: self.custom.clone(),
            grant_on_create: self.grant_on_create,
        };
        checked.validate_links()?;
        for link in &checked.custom {
            let path = checked.root.join(child(&link.relative)?);
            optional(&path, &link.label)?;
        }
        Ok(checked)
    }

    pub(super) fn stage(&self, cx: &Desk, scope: &str, batch: &mut Batch) -> Result<()> {
        if !self.grant_on_create {
            return Ok(());
        }
        for index in 0..2 {
            if !self.path(index).as_os_str().is_empty() {
                self.stage_role(cx, scope, batch, index)?;
            }
        }
        Ok(())
    }

    fn stage_role(&self, cx: &Desk, scope: &str, batch: &mut Batch, index: usize) -> Result<()> {
        let path = self.path(index);
        if self.root.as_os_str().is_empty() || self.root.starts_with(path) {
            return Err(DeskError::Denied(tr!(
                "Choose a code or manuscript folder that does not include the project folder itself.",
                "代码和稿件目录不能是课题根目录或其上级目录"
            ).into()));
        }
        // Include saved registrations from unopened projects. Only exact reattachment
        // reuses the existing ID; no new grant can swallow a different material folder.
        let stored = cx.store.list_descendants::<lab::Binding>(Table::Root, &cx.workspace_key())?;
        let custom = self.custom_paths();
        let mut separate: Vec<&Path> = (0..6).filter(|&i| i != index).map(|i| self.path(i)).collect();
        separate.extend(custom.iter().map(PathBuf::as_path));
        separate.extend(stored.iter().map(|(_, b)| b.path.as_path()).filter(|&p| p != path));
        let id = lab::stage_folder(cx, scope, batch, path, &separate)?;
        if index == 0 {
            batch.put(Table::Session, scope, "lab/active", &id)?;
        }
        Ok(())
    }

    /// Preflight only. The normal scoped lab job owns registration and preserves prior bindings.
    pub(crate) fn binding_target(&self, cx: &Desk, index: usize) -> Result<PathBuf> {
        let key = cx.key();
        if !cx.has_project() || index >= 2 || self.path(index).as_os_str().is_empty()
            || !cx.store.get::<super::Project>(Table::Session, &key, "research")?
                .is_some_and(|saved| saved.locations == *self)
        {
            return Err(DeskError::Conflict(tr!(
                "Save this project’s code or manuscript link first.",
                "请先保存当前课题的代码或文稿目录关联。"
            ).into()));
        }
        self.validate_links()?;
        checked_root(cx, &self.root)?;
        let target = cx.roots.validate_project_location(self.path(index))?;
        self.stage_role(cx, &key, &mut Batch::default(), index)?;
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::{Desk, DeskError, Locations, PathBuf, Result};
    use crate::{
        desk::ProjectInfo,
        flow::{
            lab,
            research::{Board, Draft, Project, create_project},
            writing,
        },
    };
    use rd_core::{FileRef, RelPath, RootId};
    use rd_platform::RootKind;
    use rd_store::{Store, Table};
    use std::fs;
    use tokio::runtime::Handle;

    #[test]
    fn legacy_preferences_keep_their_question_without_granting_folders() -> Result<()> {
        let old = serde_json::json!({
            "question": "原问题", "metric": "", "local": true, "online": false,
            "notes": [], "roots": []
        });
        let prefs: Project = serde_json::from_value(old.clone())?;
        assert_eq!(prefs.question, "原问题");
        assert_eq!(prefs.locations, Locations::default());
        // Desk also compares the serialized defaults when identifying its old placeholder.
        assert_eq!(serde_json::to_value(prefs)?, old);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_project_can_link_children_without_granting_or_relocating_them() -> Result<()> {
        use super::{Folder, Link};
        let temp = tempfile::Builder::new().prefix("rd-project-context-").tempdir()?;
        let mut cx = Desk::new(Store::open(&temp.path().join("app"))?, Handle::current())?;
        let old = cx.add_project("old".into());
        let other = cx.add_project("other".into());
        cx.change_project(old);
        let root = temp.path().join("research");
        fs::create_dir_all(root.join("field/notes"))?;
        fs::create_dir_all(root.join("src"))?;
        let mut paths = Locations::default();
        paths.set_root(&cx.roots, &root)?;
        let mut item = Link {
            label: "访谈".into(), relative: "field/notes".into(), purpose: "核对访谈编码".into(),
        };
        paths.update(&cx.roots, Folder::New, item.clone())?;
        assert_eq!(
            paths.guidance(),
            [("field/notes".into(), "访谈".into(), "核对访谈编码".into())]
        );
        assert!(paths.set_root(&cx.roots, &temp.path().join("research/field")).is_err());
        item.purpose = r"private D:\people\raw".into();
        assert!(paths.update(&cx.roots, Folder::Custom(0), item.clone()).is_err());
        item.purpose = "按主题编码".into();
        item.label = "分析".into();
        paths.update(&cx.roots, Folder::Custom(0), item)?;
        assert_eq!(paths.custom_paths(), [root.join("field/notes")]);
        paths.update(&cx.roots, Folder::Role(0), Link {
            relative: "src".into(), ..Default::default()
        })?;
        let prefs = Project { locations: paths.clone(), ..Default::default() };
        cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
        assert!(cx.store.list::<lab::Binding>(Table::Root, &cx.key())?.is_empty());
        assert_eq!(paths.binding_target(&cx, 0)?, root.join("src"));
        assert!(paths.binding_target(&cx, 2).is_err());
        cx.change_project(other);
        assert!(paths.binding_target(&cx, 0).is_err());
        cx.change_project(old);
        let mut loaded = Board::load(&cx.store, &cx.key(), old, Draft::empty(&cx))?.prefs.locations;
        assert_eq!(
            loaded.guidance().last(),
            Some(&("field/notes".into(), "分析".into(), "按主题编码".into()))
        );
        loaded.unlink(Folder::Custom(0));
        assert!(loaded.custom_paths().is_empty());
        assert!(root.join("field/notes").is_dir());
        Ok(())
    }

    #[tokio::test]
    async fn reopen_restores_only_explicit_lab_and_latex_bindings() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-qa-project-").tempdir()?;
        let data = temp.path().join("app");
        let mut cx = Desk::new(Store::open(&data)?, Handle::current())?;
        let previous = cx.add_project("other".into());
        cx.change_project(previous);
        let root = temp.path().join("课题 A");
        fs::create_dir(&root)?;
        let locations = Locations {
            code: root.join("codes"),
            writing: root.join("manuscript"),
            baselines: root.join("基线"),
            datasets: temp.path().join("external data"),
            results: root.join("raw"),
            plots: root.join("plots"),
            root,
            grant_on_create: true,
            ..Default::default()
        };
        for path in [&locations.code, &locations.writing, &locations.baselines,
                     &locations.datasets, &locations.results, &locations.plots] {
            fs::create_dir(path)?;
        }
        let mut prefs = Project {
            metric: "recall".into(),
            notes: vec![FileRef { root: cx.vault_id, path: RelPath::new("研究想法/旧.md")? }],
            roots: vec![RootId::new()],
            locations,
            ..Default::default()
        };
        let id = create_project(&mut cx, " 课题 A ", &prefs)?;
        assert_eq!(cx.project_id, previous);
        assert!(cx.project_roots.is_empty());
        assert!(matches!(create_project(&mut cx, "课题 A", &prefs), Err(DeskError::Conflict(_))));
        cx.change_project(id);
        drop(cx);

        let mut cx = Desk::new(Store::open(&data)?, Handle::current())?;
        assert_eq!(cx.project_id, id);
        assert_eq!(cx.project_name, "课题 A");
        let loaded = Board::load(&cx.store, &cx.key(), id, Draft::empty(&cx))?.prefs;
        prefs.locations.grant_on_create = false;
        assert_eq!(loaded.locations, prefs.locations);
        assert_eq!(loaded.question, "");
        assert_eq!(loaded.metric, "recall");
        assert!(loaded.roots.is_empty() && loaded.notes.is_empty());
        // Before the first lab load, the live registry is empty but the saved grant still exists.
        let mut nested = Project::default();
        nested.locations.root = prefs.locations.root.clone();
        nested.locations.grant_on_create = true;
        nested.locations.code = prefs.locations.code.join("nested");
        fs::create_dir(&nested.locations.code)?;
        assert!(create_project(&mut cx, "nested grant", &nested).is_err());
        let lab::Message::Loaded(session) = lab::Work::new(&cx)?.load()? else { unreachable!() };
        assert!(session.warnings.is_empty());
        assert_eq!(session.roots.len(), 2);
        let code = session.roots.iter().find(|b| b.path == prefs.locations.code).unwrap().id;
        assert_eq!(session.active, Some(code));
        cx.project_roots = session.roots.into_iter().map(|b| (b.id, b.path)).collect();
        cx.project_roots_ready = true;
        let chapter = writing::chosen_file(&cx, &prefs.locations.writing.join("main.tex"))?;
        assert_ne!(chapter.root, code);
        assert_eq!(writing::allowed_path(&cx, &chapter)?, rd_writing::Mode::Latex);
        assert!(writing::chosen_file(&cx, &prefs.locations.results.join("raw.csv")).is_err());

        // A new project can explicitly share a path by identity, never by copying the old scope.
        prefs.locations.grant_on_create = true;
        let other = create_project(&mut cx, "other study", &prefs)?;
        cx.change_project(other);
        assert!(!cx.project_roots_ready && cx.project_roots.is_empty());
        let lab::Message::Loaded(session) = lab::Work::new(&cx)?.load()? else { unreachable!() };
        assert!(session.warnings.is_empty());
        assert_eq!(session.active, Some(code));
        cx.change_project(previous);
        assert!(writing::allowed_path(&cx, &chapter).is_err());
        assert!(cx.store.list::<lab::Binding>(Table::Root, &cx.key())?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn rejected_paths_and_inputs_leave_no_project_or_live_grant() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-qa-reject-").tempdir()?;
        let data = temp.path().join("app");
        let mut cx = Desk::new(Store::open(&data)?, Handle::current())?;
        let vault = temp.path().join("vault");
        let root = temp.path().join("project");
        let code = root.join("code");
        let nested = code.join("sub");
        fs::create_dir(&vault)?;
        fs::create_dir_all(&nested)?;
        cx.bind_vault(&vault)?;
        let mut prefs = Project::default();
        assert!(create_project(&mut cx, "study", &prefs).is_err());
        prefs.locations.root = root.clone();
        prefs.locations.code = code.clone();
        prefs.locations.grant_on_create = true;
        for name in ["  ", "bad\nname"] {
            assert!(create_project(&mut cx, name, &prefs).is_err());
        }
        prefs.question = "password=not-a-real-secret".into();
        assert!(matches!(create_project(&mut cx, "study", &prefs), Err(DeskError::Denied(_))));
        prefs.question.clear();
        let missing = root.join("missing");
        for bad in [missing.clone(), PathBuf::from("relative"), vault.clone(), data.join("runs"),
                    temp.path().to_owned(), code.clone(), nested.clone()] {
            prefs.locations.writing = bad;
            assert!(create_project(&mut cx, "study", &prefs).is_err());
        }
        prefs.locations.writing.clear();
        prefs.locations.datasets = nested;
        assert!(create_project(&mut cx, "study", &prefs).is_err());
        prefs.locations.datasets.clear();
        prefs.locations.plots = missing.clone();
        assert!(create_project(&mut cx, "study", &prefs).is_err());
        assert!(!missing.exists());
        assert!(cx.projects.is_empty());
        assert!(cx.store.list::<ProjectInfo>(Table::Project, &cx.workspace_key())?.is_empty());
        assert!(cx.store.list::<RootId>(Table::Root, &format!("lab/{}", cx.workspace_id))?.is_empty());
        assert!(cx.store.list_descendants::<lab::Binding>(Table::Root, &cx.workspace_key())?.is_empty());
        // An independent registration must still be possible after a late validation failure.
        cx.roots.register(RootId::new(), &code, RootKind::Project)?;
        prefs.locations.plots.clear();
        prefs.locations.code = code.join("sub");
        assert!(create_project(&mut cx, "study", &prefs).is_err());
        assert!(cx.projects.is_empty());
        Ok(())
    }

}
