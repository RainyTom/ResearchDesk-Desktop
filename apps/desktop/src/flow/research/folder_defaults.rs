//! Named project templates: each template is an ordered folder list whose
//! `name` / `display_name` / `description` triples travel into AI guidance.
//! Templates only resolve existing safe descendants; they never create dirs.
use super::locations::{Details, Link, Locations, child, role};
use rd_core::{DeskError, Result, tr};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(crate) const ROLES: [(&str, &str); 6] = [
    ("Code", "代码"), ("Manuscript", "文稿"),
    ("Baselines", "基线"), ("Datasets", "数据集"),
    ("Raw results", "原始结果"), ("Plot data", "绘图数据"),
];

const SCOPE: &str = "desktop";
const KEY: &str = "project-templates-v1";
const LEGACY_KEY: &str = "folder-defaults-v1";

/// One folder entry in a template. Present in the list means included when a
/// project is created from this template; there is no per-folder toggle.
/// `role` binds core folders to their internal slot so a renamed core folder
/// (for example `code` -> `src`) keeps its meaning; UI never shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TemplateFolder {
    pub role: Option<usize>,
    pub name: String,
    pub display_name: String,
    pub description: String,
}

impl TemplateFolder {
    /// Display name after fallback (role label, then the folder name).
    pub(crate) fn effective_display(&self) -> String {
        if !self.display_name.trim().is_empty() {
            self.display_name.clone()
        } else if let Some(i) = self.role {
            role(i).to_owned()
        } else {
            self.name.clone()
        }
    }
}

/// A user-named template project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProjectTemplate {
    pub id: String,
    pub name: String,
    pub folders: Vec<TemplateFolder>,
    pub auto_bind: bool,
}

impl ProjectTemplate {
    pub(crate) fn standard() -> Self {
        Self {
            id: "standard".into(),
            name: "Standard research".into(),
            folders: (0..6)
                .map(|i| TemplateFolder {
                    role: Some(i),
                    name: ["code", "writing", "baselines", "datasets", "results", "plots"][i].into(),
                    display_name: String::new(),
                    description: String::new(),
                })
                .collect(),
            auto_bind: false,
        }
    }

    pub(crate) fn blank() -> Self {
        Self {
            id: "blank".into(),
            name: "Blank".into(),
            folders: Vec::new(),
            auto_bind: false,
        }
    }

    fn validate(&self) -> Result<()> {
        if self.id.trim().is_empty()
            || self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.contains(['/', '\\'])
            || self.name.chars().any(|c| c.is_control())
        {
            return Err(DeskError::Invalid(tr!(
                "Name the template (1–64 characters, no paths).",
                "请填写模板名称（1–64 字，不能包含路径）。"
            )
            .into()));
        }
        let mut names = std::collections::HashSet::new();
        let mut displays = std::collections::HashSet::new();
        for folder in &self.folders {
            child(&folder.name)?;
            if !names.insert(folder.name.replace('\\', "/").to_lowercase()) {
                return Err(DeskError::Conflict(tr!(
                    "Each folder name can appear once in a template.",
                    "同一模板中文件夹名不能重复。"
                )
                .into()));
            }
            if folder.role.is_none()
                && (folder.display_name.trim().is_empty() || folder.description.trim().is_empty())
            {
                return Err(DeskError::Invalid(tr!(
                    "Custom folders need a display name and a description.",
                    "自定义文件夹需要填写显示名称和描述。"
                )
                .into()));
            }
            if rd_research::protect_secrets(&folder.display_name).is_err()
                || rd_research::protect_secrets(&folder.description).is_err()
            {
                return Err(DeskError::Invalid(tr!(
                    "Folder names and descriptions must not contain secrets.",
                    "文件夹名称和描述不能包含秘密信息。"
                )
                .into()));
            }
            if !displays.insert(folder.effective_display().to_lowercase()) {
                return Err(DeskError::Conflict(tr!(
                    "Each display name can appear once in a template.",
                    "同一模板中显示名称不能重复。"
                )
                .into()));
            }
        }
        Ok(())
    }
}

/// The stored set of template projects plus the one picked by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProjectTemplates {
    pub templates: Vec<ProjectTemplate>,
    pub default_id: String,
}

impl Default for ProjectTemplates {
    fn default() -> Self {
        Self {
            templates: vec![ProjectTemplate::standard()],
            default_id: "standard".into(),
        }
    }
}

/// Pre-template storage, read only to migrate it into named templates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct LegacyDefaults {
    mode: LegacyMode,
    names: [String; 6],
    enabled: [bool; 6],
    details: [Details; 6],
    custom: Vec<Link>,
    auto_bind: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum LegacyMode {
    None,
    #[default]
    Suggested,
    Custom,
}

impl Default for LegacyDefaults {
    fn default() -> Self {
        Self {
            mode: LegacyMode::Suggested,
            names: ["code", "writing", "baselines", "datasets", "results", "plots"].map(String::from),
            enabled: [true; 6],
            details: Default::default(),
            custom: Vec::new(),
            auto_bind: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LegacyStored {
    Current(LegacyDefaults),
    Legacy([String; 6]),
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_owned();
    if out.is_empty() { "template".into() } else { out }
}

impl ProjectTemplates {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.templates.is_empty() {
            return Err(DeskError::Invalid(tr!(
                "Keep at least one template project.",
                "请至少保留一个模板项目。"
            )
            .into()));
        }
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for template in &self.templates {
            template.validate()?;
            if !ids.insert(template.id.clone()) || !names.insert(template.name.to_lowercase()) {
                return Err(DeskError::Conflict(tr!(
                    "Template names must be distinct.",
                    "模板名称不能重复。"
                )
                .into()));
            }
        }
        if !self.templates.iter().any(|t| t.id == self.default_id) {
            return Err(DeskError::Invalid(tr!(
                "The default template no longer exists.",
                "默认模板已不存在。"
            )
            .into()));
        }
        Ok(())
    }

    pub(crate) fn get(&self, id: Option<&str>) -> Option<&ProjectTemplate> {
        let wanted = id.filter(|s| !s.trim().is_empty()).unwrap_or(&self.default_id);
        self.templates
            .iter()
            .find(|t| &t.id == wanted)
            .or_else(|| self.templates.iter().find(|t| t.id == self.default_id))
            .or_else(|| self.templates.first())
    }

    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut ProjectTemplate> {
        self.templates.iter_mut().find(|t| t.id == id)
    }

    /// A fresh unique id for a new template with this display name.
    pub(crate) fn fresh_id(&self, name: &str) -> String {
        let base = slug(name);
        let mut id = base.clone();
        let mut n = 2;
        while self.templates.iter().any(|t| t.id == id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    fn from_legacy(old: LegacyDefaults) -> Self {
        let custom = ProjectTemplate {
            id: "custom".into(),
            name: "My template".into(),
            folders: (0..6)
                .filter(|&i| old.enabled[i])
                .map(|i| TemplateFolder {
                    role: Some(i),
                    name: old.names[i].clone(),
                    display_name: old.details[i].label.clone(),
                    description: old.details[i].purpose.clone(),
                })
                .chain(old.custom.iter().map(|link| TemplateFolder {
                    role: None,
                    name: link.relative.clone(),
                    display_name: link.label.clone(),
                    description: link.purpose.clone(),
                }))
                .collect(),
            auto_bind: old.auto_bind,
        };
        match old.mode {
            LegacyMode::None => Self {
                default_id: "blank".into(),
                templates: vec![ProjectTemplate::blank(), custom],
            },
            LegacyMode::Suggested => Self::default(),
            LegacyMode::Custom => Self {
                default_id: "custom".into(),
                templates: vec![custom, ProjectTemplate::standard()],
            },
        }
    }

    pub(crate) fn load(store: &Store) -> Result<Self> {
        if let Some(stored) = store.get::<ProjectTemplates>(Table::Session, SCOPE, KEY)? {
            stored.validate()?;
            return Ok(stored);
        }
        let legacy = match store.get::<LegacyStored>(Table::Session, SCOPE, LEGACY_KEY)? {
            Some(LegacyStored::Current(current)) => current,
            Some(LegacyStored::Legacy(names)) => LegacyDefaults {
                mode: LegacyMode::Custom,
                names,
                ..Self::legacy_default()
            },
            None => return Ok(Self::default()),
        };
        Ok(Self::from_legacy(legacy))
    }

    fn legacy_default() -> LegacyDefaults {
        LegacyDefaults::default()
    }

    pub(crate) fn save(&self, store: &Store) -> Result<()> {
        self.validate()?;
        store.put(Table::Session, SCOPE, KEY, self)
    }

    /// Resolve template folders against existing descendants of `root`.
    /// Missing folders stay unlinked; the template itself never creates dirs.
    pub(crate) fn resolve(
        &self,
        cx: &crate::desk::Desk,
        root: &Path,
        template_id: Option<&str>,
    ) -> Result<Locations> {
        self.validate()?;
        let root = cx.roots.validate_project_location(root)?;
        let template = self.get(template_id).ok_or_else(|| {
            DeskError::Missing(tr!("No project template exists.", "尚无课题模板。").into())
        })?;
        let mut locations = Locations { root: root.clone(), ..Default::default() };
        let resolve = |relative: &str| {
            let candidate = root.join(child(relative)?);
            match cx.roots.validate_project_location(&candidate) {
                Ok(path) => Ok(Some(path)),
                Err(DeskError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        };
        for folder in &template.folders {
            let Some(path) = resolve(&folder.name)? else {
                continue;
            };
            match folder.role {
                Some(i) if i < 6 => {
                    locations.set_path(i, path);
                    locations.details[i] = Details {
                        label: folder.display_name.clone(),
                        purpose: folder.description.clone(),
                    };
                }
                _ => locations.custom.push(Link {
                    relative: folder.name.clone(),
                    label: folder.display_name.clone(),
                    purpose: folder.description.clone(),
                }),
            }
        }
        locations.grant_on_create = template.auto_bind;
        Ok(locations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn names_and_validation() -> Result<()> {
        assert_eq!(ROLES.map(|role| role.0), ["Code", "Manuscript", "Baselines", "Datasets", "Raw results", "Plot data"]);
        let mut templates = ProjectTemplates::default();
        templates.templates[0].folders[0].name = "src/core".into();
        templates.validate()?;
        for name in ["a//b", "a/../b", "a/.git", ".hidden", "a/ x", "code ", "a/CON", "code.", "", r"C:\tmp", "/tmp", "foo:bar"] {
            templates.templates[0].folders[0].name = name.into();
            assert!(templates.validate().is_err(), "{name}");
        }
        templates.templates[0].folders[0].name = "src/core".into();
        templates.templates[0].folders[1].name = "SRC\\Core".into();
        assert!(templates.validate().is_err());
        templates.templates[0].folders.pop();
        templates.templates[0].folders[0].description = "password=bad".into();
        assert!(templates.validate().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn legacy_modes_migrate_to_named_templates() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-folders-").tempdir()?;
        let store = Store::open(&temp.path().join("app"))?;
        assert_eq!(ProjectTemplates::load(&store)?, ProjectTemplates::default());
        // Legacy plain-name array becomes a Custom template.
        store.put(Table::Session, SCOPE, LEGACY_KEY, &["src", "paper", "base", "data", "out", "figs"])?;
        let migrated = ProjectTemplates::load(&store)?;
        assert_eq!(migrated.default_id, "custom");
        assert_eq!(migrated.templates[0].folders[1].name, "paper");
        assert!(!migrated.templates[0].auto_bind);
        // Legacy mode=None keeps a Blank default plus the preserved custom set.
        let mut legacy = LegacyDefaults { mode: LegacyMode::None, ..LegacyDefaults::default() };
        legacy.enabled[5] = false;
        legacy.custom.push(Link {
            label: "Logbook".into(), relative: "lab/notes".into(), purpose: "Daily observations".into(),
        });
        store.put(Table::Session, SCOPE, LEGACY_KEY, &legacy)?;
        let migrated = ProjectTemplates::load(&store)?;
        assert_eq!(migrated.default_id, "blank");
        assert!(migrated.get(None).unwrap().folders.is_empty());
        let custom = migrated.get(Some("custom")).unwrap();
        assert_eq!(custom.folders.len(), 6);
        assert_eq!(custom.folders[5].name, "lab/notes");
        // Saving writes the new format and round-trips.
        migrated.save(&store)?;
        assert_eq!(ProjectTemplates::load(&store)?, migrated);
        Ok(())
    }

    #[tokio::test]
    async fn blank_and_standard_templates_resolve_without_granting_tree() -> Result<()> {
        use crate::flow::{lab, research::{Project, create_project}};
        let temp = tempfile::Builder::new().prefix("rd-project-context-").tempdir()?;
        let mut cx = crate::desk::Desk::new(Store::open(&temp.path().join("app"))?, tokio::runtime::Handle::current())?;
        let root = temp.path().join("study");
        fs::create_dir_all(root.join("code"))?;
        fs::create_dir_all(root.join("lab/notes"))?;
        let mut templates = ProjectTemplates {
            templates: vec![
                ProjectTemplate::blank(),
                ProjectTemplate {
                    id: "custom".into(),
                    name: "Custom".into(),
                    folders: vec![
                        TemplateFolder { role: Some(0), name: "code".into(), display_name: String::new(), description: String::new() },
                        TemplateFolder { role: None, name: "lab/notes".into(), display_name: "Logbook".into(), description: "Daily observations".into() },
                    ],
                    auto_bind: false,
                },
            ],
            default_id: "blank".into(),
        };
        for (title, id, authorize) in [
            ("empty", Some("blank"), false), ("custom", Some("custom"), false), ("approved", Some("custom"), true),
        ] {
            if authorize {
                templates.get_mut(id.unwrap()).unwrap().auto_bind = true;
            }
            let locations = templates.resolve(&cx, &root, id)?;
            assert_eq!(locations.code.as_os_str().is_empty(), id == Some("blank"));
            assert_eq!(locations.custom_paths().is_empty(), id == Some("blank"));
            let pid = create_project(&mut cx, title, &Project { locations, ..Default::default() })?;
            cx.change_project(pid);
            let bindings = cx.store.list::<lab::Binding>(Table::Root, &cx.key())?;
            assert_eq!(bindings.len(), usize::from(authorize));
            if authorize {
                assert_eq!(bindings[0].path, root.join("code"));
            }
        }
        assert!(!root.join("writing").exists());
        fs::create_dir(root.join("code/private"))?;
        templates.templates[1].folders[1].name = "code/private".into();
        let locations = templates.resolve(&cx, &root, Some("custom"))?;
        assert!(create_project(&mut cx, "overlap", &Project { locations, ..Default::default() }).is_err());
        assert!(cx.projects.iter().all(|p| p.name != "overlap"));
        Ok(())
    }

    #[tokio::test]
    async fn resolve_missing_existing_and_symlink_rejection() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-folders-").tempdir()?;
        let vault = temp.path().join("vault"); fs::create_dir(&vault)?;
        let data = temp.path().join("app");
        let mut cx = crate::desk::Desk::new(Store::open(&data)?, tokio::runtime::Handle::current())?;
        cx.bind_vault(&vault)?;
        let root = temp.path().join("project"); fs::create_dir_all(root.join("code"))?; fs::create_dir_all(root.join("writing"))?;
        let templates = ProjectTemplates::default();
        let locations = templates.resolve(&cx, &root, None)?;
        assert!(locations.code.ends_with("code") && locations.writing.ends_with("writing"));
        assert!(locations.baselines.as_os_str().is_empty() && locations.datasets.as_os_str().is_empty() && locations.results.as_os_str().is_empty() && locations.plots.as_os_str().is_empty());
        fs::write(root.join("baselines"), b"x")?; assert!(templates.resolve(&cx, &root, None).is_err()); fs::remove_file(root.join("baselines"))?;
        let outside = temp.path().join("outside"); fs::create_dir(&outside)?;
        #[cfg(windows)]
        junction::create(&outside, root.join("datasets"))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("datasets"))?;
        assert!(templates.resolve(&cx, &root, None).is_err());
        let mut nested = ProjectTemplates::default();
        nested.templates[0].folders[3].name = "datasets/missing".into();
        assert!(nested.resolve(&cx, &root, None).is_err());
        #[cfg(windows)]
        junction::delete(root.join("datasets"))?;
        Ok(())
    }
}
