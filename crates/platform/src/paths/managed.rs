//! App-managed research content folder (`%DATA%`) with `base` and `projects` children.
//!
//! This root is deliberately separate from the private bootstrap profile bound by
//! [`super::Roots::with_data_dir`]: the two trees may never overlap, so a fresh
//! default sibling of the profile stays disjoint from the profile itself.
use super::{absolute, denied, overlaps, same_path, unavailable, Access, Dir, RootKind, Roots};
use rd_core::{DeskError, RelPath, Result};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn data_overlap_denied() -> DeskError {
    DeskError::Denied(
        rd_core::tr!(
            "Choose a data folder separate from the app data folder, vault and project folders.",
            "请选择与应用数据、知识库和课题目录互不包含的数据文件夹"
        )
        .into(),
    )
}

/// A managed project home is a direct child of `projects`, never deeper and
/// never the `projects` folder itself.
fn is_direct_child(path: &Path, parent: &Path) -> bool {
    !same_path(path, parent)
        && path
            .parent()
            .is_some_and(|actual| same_path(actual, parent))
}

/// Open `path`, creating any missing tail components inside the deepest existing
/// ancestor. Every component is entered through [`Dir`] checks, so junctions,
/// reparse points, hidden folders and short-name aliases are rejected.
fn open_chain(path: &Path, create: bool) -> Result<Dir> {
    let validated = absolute(path, Access::Material)?;
    let mut tail: Vec<OsString> = Vec::new();
    let mut ancestor = validated.as_path();
    loop {
        match Dir::open(ancestor, Access::Material) {
            Ok(mut dir) => {
                for part in tail.iter().rev() {
                    dir.enter(part, create, None)?;
                }
                return Ok(dir);
            }
            Err(error) => match fs::symlink_metadata(ancestor) {
                Ok(_) => return Err(error),
                Err(_) => {
                    tail.push(ancestor.file_name().ok_or_else(denied)?.to_os_string());
                    ancestor = ancestor.parent().ok_or_else(denied)?;
                }
            },
        }
    }
}

impl Roots {
    /// Reject a managed data candidate overlapping the private profile, a bound
    /// vault, or a bound project root. The managed `base` vault itself and
    /// project roots inside `projects` are the only permitted exceptions.
    fn check_managed_candidate(&self, data: &Path, base: &Path, projects: &Path) -> Result<()> {
        let bindings = self.registry.bindings.read().map_err(|_| unavailable())?;
        if let Some(private) = &bindings.data_dir
            && (overlaps(data, &private.path)
                || overlaps(base, &private.path)
                || overlaps(projects, &private.path))
        {
            return Err(data_overlap_denied());
        }
        for root in bindings.roots.values() {
            // Only the managed library vault itself may coincide with `base`.
            if root.kind == RootKind::Vault && same_path(&root.path, base) {
                continue;
            }
            // Only true managed project homes (direct `projects` children
            // bound as project roots) may live inside the data folder.
            if root.kind == RootKind::Project && is_direct_child(&root.path, projects) {
                continue;
            }
            if overlaps(&root.path, data)
                || overlaps(&root.path, base)
                || overlaps(&root.path, projects)
            {
                return Err(data_overlap_denied());
            }
        }
        Ok(())
    }

    /// Validate a managed data folder without creating anything. A missing tail
    /// is canonicalized against its deepest existing ancestor, existing `base`
    /// or `projects` children must be real directories, and the candidate must
    /// not overlap the private profile or any bound root.
    pub fn validate_managed_data_folder(&self, path: &Path) -> Result<PathBuf> {
        let validated = absolute(path, Access::Material)?;
        if validated.parent().is_none() {
            return Err(denied());
        }
        let mut tail: Vec<OsString> = Vec::new();
        let mut ancestor = validated.as_path();
        let canonical_ancestor = loop {
            match Dir::open(ancestor, Access::Material) {
                Ok(dir) => break dir.path,
                Err(error) => match fs::symlink_metadata(ancestor) {
                    Ok(_) => return Err(error),
                    Err(_) => {
                        tail.push(ancestor.file_name().ok_or_else(denied)?.to_os_string());
                        ancestor = ancestor.parent().ok_or_else(denied)?;
                    }
                },
            }
        };
        let mut canonical = canonical_ancestor;
        for part in tail.iter().rev() {
            canonical.push(part);
        }
        let base = canonical.join("base");
        let projects = canonical.join("projects");
        self.check_managed_candidate(&canonical, &base, &projects)?;
        for child in [&base, &projects] {
            match fs::symlink_metadata(child) {
                Ok(_) => {
                    Dir::open(child, Access::Material)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(canonical)
    }

    /// Create the data folder plus its `base` and `projects` children when
    /// missing, after the same non-overlap validation as
    /// [`Self::validate_managed_data_folder`]. Returns the canonical data path.
    pub fn ensure_managed_data_folder(&self, path: &Path) -> Result<PathBuf> {
        let canonical = self.validate_managed_data_folder(path)?;
        let mut dir = open_chain(&canonical, true)?;
        let data = dir.path.clone();
        dir.enter(OsStr::new("base"), true, None)?;
        let mut projects = Dir::open(&data, Access::Material)?;
        projects.enter(OsStr::new("projects"), true, None)?;
        self.check_managed_candidate(&data, &data.join("base"), &data.join("projects"))?;
        Ok(data)
    }

    /// Create one managed project home under `<data>/projects`. The name must
    /// be a single safe component; an existing entry with the same name in any
    /// letter case (file, folder or link) is a conflict and nothing is created.
    pub fn create_managed_project_home(&self, data_folder: &Path, name: &str) -> Result<PathBuf> {
        if name.is_empty()
            || name.trim() != name
            || name.len() > 255
            || name.contains(['/', '\\'])
            || RelPath::new(name)?.as_path().components().count() != 1
        {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Enter a project folder name without path separators.",
                    "课题文件夹名称不能包含路径分隔符"
                )
                .into(),
            ));
        }
        let canonical = self.validate_managed_data_folder(data_folder)?;
        let projects_path = canonical.join("projects");
        let mut projects = Dir::open(&projects_path, Access::Material)?;
        for entry in fs::read_dir(&projects_path)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return Err(DeskError::Conflict(
                    rd_core::trf!(
                        "A managed project folder named {} already exists.",
                        "已存在同名受管课题文件夹：{}",
                        name
                    ),
                ));
            }
        }
        match projects.create_child(name) {
            Ok(()) => Ok(projects.path.clone()),
            Err(DeskError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(DeskError::Conflict(
                    rd_core::trf!(
                        "A managed project folder named {} already exists.",
                        "已存在同名受管课题文件夹：{}",
                        name
                    ),
                ))
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::RootId;

    fn test_roots(private: &Path) -> Roots {
        fs::create_dir_all(private).unwrap();
        Roots::default().with_data_dir(private).unwrap()
    }

    #[test]
    fn managed_validate_creates_nothing_and_ensure_creates_base_and_projects() {
        let temp = tempfile::Builder::new().prefix("rd-managed-").tempdir().unwrap();
        let private = temp.path().join("ResearchDesk");
        let roots = test_roots(&private);
        let data = temp.path().join("ResearchDesk-data");
        let checked = roots.validate_managed_data_folder(&data).unwrap();
        assert_eq!(checked, data);
        assert!(!data.exists(), "validation must not create directories");
        let ensured = roots.ensure_managed_data_folder(&data).unwrap();
        assert_eq!(ensured, data);
        assert!(data.join("base").is_dir());
        assert!(data.join("projects").is_dir());
        // Re-ensuring an existing managed layout is stable.
        assert_eq!(roots.ensure_managed_data_folder(&data).unwrap(), data);
    }

    #[test]
    fn managed_data_folder_cannot_overlap_private_profile() {
        let temp = tempfile::Builder::new().prefix("rd-managed-overlap-").tempdir().unwrap();
        let private = temp.path().join("ResearchDesk");
        let roots = test_roots(&private);
        assert!(roots.validate_managed_data_folder(&private).is_err());
        assert!(roots.validate_managed_data_folder(&private.join("inner")).is_err());
        assert!(roots.validate_managed_data_folder(temp.path()).is_err());
        assert!(!private.join("inner").exists(), "rejected candidates are not created");
    }

    #[test]
    fn managed_base_vault_is_the_only_root_overlap_allowed() {
        let temp = tempfile::Builder::new().prefix("rd-managed-vault-").tempdir().unwrap();
        let private = temp.path().join("ResearchDesk");
        let mut roots = test_roots(&private);
        let data = temp.path().join("ResearchDesk-data");
        roots.ensure_managed_data_folder(&data).unwrap();
        roots
            .register(RootId::new(), &data.join("base"), RootKind::Vault)
            .unwrap();
        // The bound managed library vault does not block revalidation.
        roots.validate_managed_data_folder(&data).unwrap();
        // A project home inside projects is likewise permitted.
        let home = roots.create_managed_project_home(&data, "Graph Atlas").unwrap();
        roots.register(RootId::new(), &home, RootKind::Project).unwrap();
        roots.validate_managed_data_folder(&data).unwrap();
        // Any other bound root inside the data folder is rejected.
        let mut other = test_roots(&temp.path().join("other-profile"));
        other
            .register(RootId::new(), &data.join("projects"), RootKind::Vault)
            .unwrap();
        assert!(other.validate_managed_data_folder(&data).is_err());
        // A project root coinciding with `base` is not the library vault.
        let mut impostor = test_roots(&temp.path().join("impostor-profile"));
        impostor
            .register(RootId::new(), &data.join("base"), RootKind::Project)
            .unwrap();
        assert!(impostor.validate_managed_data_folder(&data).is_err());
        // A project root nested below a managed home is not a managed root.
        let nested = home.join("subfolder");
        fs::create_dir_all(&nested).unwrap();
        let mut deep = test_roots(&temp.path().join("deep-profile"));
        deep.register(RootId::new(), &nested, RootKind::Project).unwrap();
        assert!(deep.validate_managed_data_folder(&data).is_err());
    }

    #[test]
    fn managed_project_home_rejects_case_variants_and_existing_files() {
        let temp = tempfile::Builder::new().prefix("rd-managed-home-").tempdir().unwrap();
        let roots = test_roots(&temp.path().join("ResearchDesk"));
        let data = temp.path().join("ResearchDesk-data");
        roots.ensure_managed_data_folder(&data).unwrap();
        let home = roots.create_managed_project_home(&data, "Graph Atlas").unwrap();
        assert_eq!(home, data.join("projects").join("Graph Atlas"));
        assert!(home.is_dir());
        assert!(roots.create_managed_project_home(&data, "Graph Atlas").is_err());
        assert!(roots.create_managed_project_home(&data, "graph atlas").is_err());
        fs::write(data.join("projects").join("Manual Notes"), "keep").unwrap();
        assert!(roots.create_managed_project_home(&data, "manual notes").is_err());
        assert_eq!(
            fs::read_to_string(data.join("projects").join("Manual Notes")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn managed_data_folder_rejects_a_junction_base() {
        let temp = tempfile::Builder::new().prefix("rd-managed-junction-").tempdir().unwrap();
        let roots = test_roots(&temp.path().join("ResearchDesk"));
        let data = temp.path().join("ResearchDesk-data");
        roots.ensure_managed_data_folder(&data).unwrap();
        fs::remove_dir(data.join("base")).unwrap();
        let target = temp.path().join("junction-target");
        fs::create_dir_all(&target).unwrap();
        junction::create(&target, &data.join("base")).unwrap();
        assert!(roots.validate_managed_data_folder(&data).is_err());
        assert!(roots.ensure_managed_data_folder(&data).is_err());
        assert!(!target.join("projects").exists());
        junction::delete(&data.join("base")).unwrap();
    }
}
