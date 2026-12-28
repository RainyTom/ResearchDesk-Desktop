//! The app-managed data folder (`%DATA%`): a portable alias for the folder
//! holding the managed Markdown library (`base`) and managed project homes
//! (`projects`). It is independent of the private `--data-dir` profile, which
//! keeps SQLite, credentials-bound config and the immutable object cache.
use super::{Desk, Workspace};
use rd_core::{DeskError, RelPath, Result, Revision, WorkspaceId, tr, trf};
use rd_store::{Batch, Store, Table};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

fn display_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_uppercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    display_key(a) == display_key(b)
}

/// Component-wise prefix strip with Windows case-insensitive comparison, so
/// descendants keep their original spelling below the matched managed root.
fn strip_prefix_ci(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for part in prefix.components() {
        match rest.next() {
            Some(actual) if actual.as_os_str().eq_ignore_ascii_case(part.as_os_str()) => {}
            _ => return None,
        }
    }
    let mut relative = PathBuf::new();
    for part in rest {
        match part {
            Component::Normal(name) => relative.push(name),
            _ => return None,
        }
    }
    Some(relative)
}

fn portable_relative(relative: &Path) -> String {
    relative.display().to_string().replace('\\', "/")
}

fn key_overlaps(a: &Path, b: &Path) -> bool {
    let a = display_key(a);
    let b = display_key(b);
    a == b || a.starts_with(&format!("{b}\\")) || b.starts_with(&format!("{a}\\"))
}

/// A stored project path conflicts with a data candidate when they overlap,
/// except descendants of a verified managed home (`projects/<home>/...`,
/// with `<home>` a real directory). Spelling alone never legitimizes a path:
/// the `projects` container itself and unverified homes still conflict.
fn stored_path_conflicts(candidate: &Path, stored: &Path, verified: &mut HashSet<String>) -> bool {
    if stored.as_os_str().is_empty() {
        return false;
    }
    let projects = candidate.join("projects");
    if let Some(relative) = strip_prefix_ci(stored, &projects) {
        let Some(Component::Normal(home)) = relative.components().next() else {
            return true;
        };
        let home_path = projects.join(home);
        let key = display_key(&home_path);
        if verified.contains(&key) {
            return false;
        }
        return match rd_platform::validate_local_dir(&home_path) {
            Ok(checked) => {
                verified.insert(display_key(&checked));
                verified.insert(key);
                false
            }
            Err(_) => true,
        };
    }
    key_overlaps(stored, candidate)
}

impl Desk {
    /// Predictable default data folder: a sibling of the private profile
    /// (`<profile>-data`), never inside it, so the two trees cannot overlap.
    pub(crate) fn default_data_folder_for(store_root: &Path) -> PathBuf {
        match store_root.file_name().and_then(|name| name.to_str()) {
            Some(name) if !name.is_empty() => store_root.with_file_name(format!("{name}-data")),
            _ => store_root.join("ResearchDesk-data"),
        }
    }

    /// The physical managed data folder (`%DATA%`).
    pub(crate) fn data_folder(&self) -> &Path {
        &self.data_folder_path
    }

    pub(crate) fn managed_base_folder(&self) -> PathBuf {
        self.data_folder_path.join("base")
    }

    pub(crate) fn managed_projects_folder(&self) -> PathBuf {
        self.data_folder_path.join("projects")
    }

    pub(crate) fn is_fresh_profile(&self) -> bool {
        self.fresh_profile
    }

    /// Whether the open vault is this data folder's managed library.
    pub(crate) fn is_managed_base_active(&self) -> bool {
        self.vault
            .as_deref()
            .is_some_and(|vault| same_path(vault, &self.managed_base_folder()))
    }

    /// Portable display form: the data folder and managed descendants use the
    /// alias (`%DATA%`, `%DATA%/base/...`, `%DATA%/projects/<name>/...`);
    /// every other path (including the private profile) stays absolute. The
    /// full absolute path remains available to callers for hover text.
    pub(crate) fn display_data_path(&self, path: &Path) -> String {
        if same_path(path, &self.data_folder_path) {
            return "%DATA%".into();
        }
        if let Some(relative) = strip_prefix_ci(path, &self.managed_base_folder()) {
            return if relative.as_os_str().is_empty() {
                "%DATA%/base".into()
            } else {
                format!("%DATA%/base/{}", portable_relative(&relative))
            };
        }
        if let Some(relative) = strip_prefix_ci(path, &self.managed_projects_folder()) {
            return if relative.as_os_str().is_empty() {
                "%DATA%/projects".into()
            } else {
                format!("%DATA%/projects/{}", portable_relative(&relative))
            };
        }
        path.display().to_string()
    }

    /// A managed project name is one safe Windows component: spaces and
    /// Unicode are welcome, but path separators, drive or alternate-stream
    /// markers, hidden or device names, traversal, trailing dots or spaces
    /// and control characters are rejected. Existence and case-alias
    /// collisions are checked at creation time.
    pub(crate) fn validate_managed_project_name(name: &str) -> Result<()> {
        if name.is_empty() || name.trim() != name {
            return Err(DeskError::Invalid(
                tr!(
                    "Enter a project name without leading or trailing spaces.",
                    "课题名称首尾不能有空格"
                )
                .into(),
            ));
        }
        if name.len() > 255 {
            return Err(DeskError::Invalid(
                tr!("Project name is too long.", "课题名称太长").into(),
            ));
        }
        if name.contains(['/', '\\', ':']) {
            return Err(DeskError::Denied(
                tr!(
                    "Project name cannot contain path separators or a drive marker.",
                    "课题名称不能包含路径分隔符或盘符"
                )
                .into(),
            ));
        }
        if name.chars().any(|c| c.is_control()) {
            return Err(DeskError::Invalid(
                tr!(
                    "Project name cannot contain control characters.",
                    "课题名称不能包含控制字符"
                )
                .into(),
            ));
        }
        let relative = RelPath::new(name)?;
        if relative.as_path().components().count() != 1
            || !matches!(
                relative.as_path().components().next(),
                Some(Component::Normal(_))
            )
        {
            return Err(DeskError::Denied(
                tr!(
                    "Project name must be a single folder name.",
                    "课题名称必须是单个文件夹名称"
                )
                .into(),
            ));
        }
        Ok(())
    }

    /// Create `%DATA%/projects/<name>` under the validated data folder. The
    /// folder's ancestors are pinned and rechecked; an existing entry under
    /// any letter case is a conflict. No project record or grant is created.
    pub(crate) fn create_managed_project_dir(&self, name: &str) -> Result<PathBuf> {
        Self::validate_managed_project_name(name)?;
        let checked = self.validate_data_folder_candidate(&self.data_folder_path)?;
        let data = self.roots.ensure_managed_data_folder(&checked)?;
        self.roots.create_managed_project_home(&data, name)
    }

    pub(crate) fn stored_overlap_error() -> DeskError {
        DeskError::Denied(
            tr!(
                "Data folder overlaps a saved project folder. Choose a data folder in Settings > Projects.",
                "数据文件夹与已保存的课题目录重叠，请在“设置 > 项目”中重新选择"
            )
            .into(),
        )
    }

    /// Project paths saved for this workspace, including projects that are
    /// not currently open: lab bindings plus research location preferences.
    /// This is a store query performed at validation moments only, never a
    /// directory scan and never per frame.
    fn stored_project_paths(store: &Store, workspace: WorkspaceId) -> Result<Vec<PathBuf>> {
        let scope = workspace.to_string();
        let mut paths = Vec::new();
        for (_, binding) in
            store.list_descendants::<crate::flow::lab::Binding>(Table::Root, &scope)?
        {
            if !binding.path.as_os_str().is_empty() {
                paths.push(binding.path);
            }
        }
        for project in store.list::<super::ProjectInfo>(Table::Project, &scope)? {
            let key = format!("{scope}/{}", project.id);
            let Some(prefs) =
                store.get::<crate::flow::research::Project>(Table::Session, &key, "research")?
            else {
                continue;
            };
            let locations = &prefs.locations;
            for path in [
                &locations.root,
                &locations.code,
                &locations.writing,
                &locations.baselines,
                &locations.datasets,
                &locations.results,
                &locations.plots,
            ] {
                if !path.as_os_str().is_empty() {
                    paths.push(path.clone());
                }
            }
            for link in &locations.custom {
                // `Link.relative` is a relative-path string; resolve it the
                // same way Locations does and skip malformed stored values.
                if let Ok(relative) = crate::flow::research::locations::child(&link.relative) {
                    paths.push(locations.root.join(relative.as_path()));
                }
            }
        }
        Ok(paths)
    }

    /// Whether any stored path of this workspace conflicts with the
    /// candidate, beyond the live registry checks in the platform layer.
    pub(crate) fn stored_data_conflict(
        store: &Store,
        workspace: WorkspaceId,
        candidate: &Path,
    ) -> Result<bool> {
        let mut verified = HashSet::new();
        Ok(Self::stored_project_paths(store, workspace)?
            .iter()
            .any(|path| stored_path_conflicts(candidate, path, &mut verified)))
    }

    /// Full candidate validation used before selecting, switching, creating
    /// or restoring a data folder: platform registry overlap first, then
    /// stored paths of unopened projects in the current workspace.
    pub(crate) fn validate_data_folder_candidate(&self, path: &Path) -> Result<PathBuf> {
        let checked = self.roots.validate_managed_data_folder(path)?;
        if Self::stored_data_conflict(&self.store, self.workspace_id, &checked)? {
            return Err(Self::stored_overlap_error());
        }
        Ok(checked)
    }

    /// Persist a reviewed data folder choice. The candidate is revalidated
    /// against the live registry and stored project paths before anything
    /// is stored; a rejected candidate changes nothing.
    pub(crate) fn persist_data_folder(&mut self, path: &Path) -> Result<()> {
        let checked = self.validate_data_folder_candidate(path)?;
        self.store
            .put(Table::Session, "desktop", "data-folder", &checked)?;
        self.data_folder_path = checked;
        Ok(())
    }

    /// Switch the managed library to a reviewed data folder. The folder is
    /// validated (including stored paths of unopened projects) and ensured,
    /// the new workspace is mounted without publishing, and only then are
    /// the vault switch (`last`) and the data-folder setting published in
    /// one store batch. A failed switch therefore saves nothing under the
    /// new folder and restarts with the previous, consistent pair. The
    /// previous library folder and its projects are left exactly where they
    /// were and stay available through the ordinary vault picker.
    pub(crate) fn switch_data_folder(&mut self, path: &Path) -> Result<()> {
        let checked = self.validate_data_folder_candidate(path)?;
        let data = self.roots.ensure_managed_data_folder(&checked)?;
        let base = rd_platform::validate_local_dir(&data.join("base"))?;
        let identity = base.to_string_lossy().to_lowercase();
        let key = Revision::of(identity.as_bytes()).to_string();
        let workspace = self
            .store
            .get::<Workspace>(Table::Workspace, "roots", &key)?
            .unwrap_or_else(|| Workspace::new(Some(base.clone())));
        let mut next = Self::mount(
            self.store.clone(),
            self.runtime.clone(),
            workspace.clone(),
            false,
            false,
        )?;
        next.data_folder_path = data.clone();
        next.status_line.clear();
        let mut batch = Batch::default();
        batch.put(Table::Workspace, "roots", &key, &workspace)?;
        batch.put(Table::Session, "desktop", "last", &workspace)?;
        batch.put(Table::Session, "desktop", "data-folder", &data)?;
        self.store.put_batch(batch)?;
        next.discussions = std::mem::take(&mut self.discussions);
        next.scholars = self.scholars.clone();
        *self = next;
        Ok(())
    }

    /// Open the managed base on a fresh profile. An unavailable data folder
    /// leaves the standalone library open with a status warning instead of
    /// failing startup. A non-fresh profile is left untouched.
    pub fn open_fresh_managed_base(&mut self) -> Result<()> {
        if !self.fresh_profile {
            return Ok(());
        }
        let data = match self
            .validate_data_folder_candidate(&self.data_folder_path)
            .and_then(|checked| self.roots.ensure_managed_data_folder(&checked))
        {
            Ok(data) => data,
            Err(error) => {
                self.status(trf!(
                    "Managed data folder unavailable: {}. Choose a data folder in Settings > Projects.",
                    "受管数据文件夹不可用：{}。请在“设置 > 项目”中重新选择。",
                    error
                ));
                return Ok(());
            }
        };
        self.bind_vault(&data.join("base"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_store::Store;
    use std::fs;

    fn overlaps(a: &Path, b: &Path) -> bool {
        a.starts_with(b) || b.starts_with(a)
    }

    fn fresh_desk(profile: &Path) -> (Store, Desk) {
        let store = Store::open(profile).unwrap();
        let desk = Desk::new(store.clone(), tokio::runtime::Handle::current()).unwrap();
        (store, desk)
    }

    #[tokio::test]
    async fn fresh_default_opens_managed_base_without_overlapping_private_profile() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-fresh-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, mut cx) = fresh_desk(&profile);
        assert!(cx.is_fresh_profile());
        assert!(
            !cx.data_folder().exists(),
            "startup validation creates nothing"
        );
        cx.open_fresh_managed_base().unwrap();
        let data = cx.data_folder().to_owned();
        assert_eq!(data.file_name().unwrap(), "ResearchDesk-data");
        assert_eq!(data.parent().unwrap(), temp.path());
        assert_eq!(cx.display_data_path(&data), "%DATA%");
        assert_eq!(cx.vault.as_deref(), Some(data.join("base").as_path()));
        assert!(data.join("base").is_dir());
        assert!(data.join("projects").is_dir());
        // The private profile keeps the database; the data folder never does.
        assert!(profile.join("desk.sqlite3").is_file());
        assert!(!data.join("desk.sqlite3").exists());
        // %DATA%, %DATA%/base and %DATA%/projects are disjoint from --data-dir.
        for candidate in [data.clone(), data.join("base"), data.join("projects")] {
            assert!(!overlaps(&candidate, &profile), "{candidate:?}");
        }
        // Reopen restores the same managed vault and data folder.
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert!(!reopened.is_fresh_profile());
        assert_eq!(reopened.display_data_path(reopened.data_folder()), "%DATA%");
        assert_eq!(
            reopened.vault.as_deref(),
            Some(reopened.managed_base_folder().as_path())
        );
        assert!(reopened.is_managed_base_active());
    }

    #[tokio::test]
    async fn explicit_vault_wins_and_creates_no_managed_directories() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-explicit-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let vault = temp.path().join("MyVault");
        fs::create_dir_all(&vault).unwrap();
        fs::write(vault.join("keep.md"), "mine").unwrap();
        let (store, mut cx) = fresh_desk(&profile);
        cx.bind_vault(&vault).unwrap();
        assert_eq!(cx.vault.as_deref(), Some(vault.as_path()));
        assert!(
            !cx.data_folder().exists(),
            "external --vault creates no data folder"
        );
        assert_eq!(fs::read_to_string(vault.join("keep.md")).unwrap(), "mine");
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert_eq!(reopened.vault.as_deref(), Some(vault.as_path()));
        assert!(!reopened.data_folder().exists());
    }

    #[tokio::test]
    async fn previous_standalone_wins_over_fresh_managed_base() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-standalone-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, cx) = fresh_desk(&profile);
        drop(cx);
        let mut reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert!(!reopened.is_fresh_profile());
        reopened.open_fresh_managed_base().unwrap();
        assert!(reopened.vault.is_none());
        assert!(!reopened.data_folder().exists());
    }

    #[tokio::test]
    async fn managed_project_names_creation_and_portable_display() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-names-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, mut cx) = fresh_desk(&profile);
        cx.open_fresh_managed_base().unwrap();
        for ok in ["Graph Atlas", "图 索引", "a..b", "Vector Search (2026)"] {
            Desk::validate_managed_project_name(ok).unwrap();
        }
        for bad in [
            "",
            " leading",
            "trailing ",
            "a/b",
            "a\\b",
            "..",
            ".hidden",
            "CON",
            "con.txt",
            "C:drive",
            "a:b",
            "a|b",
            "name.",
            "na\u{1}me",
        ] {
            assert!(
                Desk::validate_managed_project_name(bad).is_err(),
                "must reject {bad:?}"
            );
        }
        let home = cx.create_managed_project_dir("Graph Atlas").unwrap();
        assert_eq!(home, cx.managed_projects_folder().join("Graph Atlas"));
        assert!(home.is_dir());
        assert_eq!(cx.display_data_path(&home), "%DATA%/projects/Graph Atlas");
        assert!(cx.create_managed_project_dir("Graph Atlas").is_err());
        assert!(cx.create_managed_project_dir("graph atlas").is_err());
        fs::write(cx.managed_projects_folder().join("Manual Notes"), "keep").unwrap();
        assert!(cx.create_managed_project_dir("manual notes").is_err());
        // Managed descendants abbreviate; everything else stays absolute.
        assert_eq!(cx.display_data_path(cx.data_folder()), "%DATA%");
        assert_eq!(
            cx.display_data_path(&cx.managed_base_folder()),
            "%DATA%/base"
        );
        assert_eq!(
            cx.display_data_path(&cx.managed_projects_folder()),
            "%DATA%/projects"
        );
        let deep = cx.managed_base_folder().join("论文精读").join("x.md");
        assert_eq!(cx.display_data_path(&deep), "%DATA%/base/论文精读/x.md");
        let nested = home.join("subfolder").join("deep.txt");
        assert_eq!(
            cx.display_data_path(&nested),
            "%DATA%/projects/Graph Atlas/subfolder/deep.txt"
        );
        let unmanaged = cx.data_folder().join("other").join("x.txt");
        assert_eq!(
            cx.display_data_path(&unmanaged),
            unmanaged.display().to_string()
        );
        assert_eq!(
            cx.display_data_path(store.root()),
            store.root().display().to_string()
        );
    }

    #[tokio::test]
    async fn data_folder_switch_persists_and_keeps_previous_library() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-switch-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, mut cx) = fresh_desk(&profile);
        cx.open_fresh_managed_base().unwrap();
        let old_data = cx.data_folder().to_owned();
        fs::write(old_data.join("base").join("keep.txt"), "old library").unwrap();
        cx.create_managed_project_dir("Old Project").unwrap();
        let new_data = temp.path().join("elsewhere").join("ResearchHome");
        cx.switch_data_folder(&new_data).unwrap();
        assert_eq!(cx.display_data_path(cx.data_folder()), "%DATA%");
        assert_eq!(
            cx.vault.as_deref(),
            Some(cx.managed_base_folder().as_path())
        );
        assert!(cx.managed_base_folder().is_dir());
        // Nothing from the previous data folder was moved or deleted.
        assert_eq!(
            fs::read_to_string(old_data.join("base").join("keep.txt")).unwrap(),
            "old library"
        );
        assert!(old_data.join("projects").join("Old Project").is_dir());
        cx.create_managed_project_dir("New Project").unwrap();
        assert!(cx.managed_projects_folder().join("New Project").is_dir());
        // Rejected settings leave the persisted choice untouched.
        let kept = cx.data_folder().to_owned();
        assert!(cx.persist_data_folder(store.root()).is_err());
        assert!(cx.persist_data_folder(&profile.join("inner")).is_err());
        assert!(
            cx.persist_data_folder(&cx.managed_base_folder().join("inner"))
                .is_err()
        );
        assert_eq!(cx.data_folder(), kept.as_path());
        // Reopen restores the new selection and its library.
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert_eq!(reopened.data_folder(), kept.as_path());
        assert_eq!(
            reopened.vault.as_deref(),
            Some(reopened.managed_base_folder().as_path())
        );
    }

    #[tokio::test]
    async fn external_vault_opens_managed_library_only_on_explicit_switch() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-external-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let vault = temp.path().join("MyVault");
        fs::create_dir_all(&vault).unwrap();
        fs::write(vault.join("keep.md"), "external").unwrap();
        let (store, mut cx) = fresh_desk(&profile);
        cx.bind_vault(&vault).unwrap();
        assert!(!cx.is_managed_base_active());
        assert!(
            !cx.data_folder().exists(),
            "no managed dirs before the explicit open"
        );
        let data = cx.data_folder().to_path_buf();
        cx.switch_data_folder(&data).unwrap();
        assert!(cx.is_managed_base_active());
        assert_eq!(
            cx.vault.as_deref(),
            Some(cx.managed_base_folder().as_path())
        );
        assert!(cx.managed_projects_folder().is_dir());
        assert_eq!(
            fs::read_to_string(vault.join("keep.md")).unwrap(),
            "external"
        );
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert!(reopened.is_managed_base_active());
    }

    #[tokio::test]
    async fn failed_data_folder_switch_persists_nothing_and_keeps_vault() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-failed-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, mut cx) = fresh_desk(&profile);
        cx.open_fresh_managed_base().unwrap();
        let kept_data = cx.data_folder().to_owned();
        let kept_vault = cx.vault.clone();
        // A candidate whose `base` is a plain file can never mount.
        let bad_data = temp.path().join("bad-home");
        fs::create_dir_all(&bad_data).unwrap();
        fs::write(bad_data.join("base"), "not a folder").unwrap();
        assert!(cx.switch_data_folder(&bad_data).is_err());
        assert_eq!(cx.data_folder(), kept_data.as_path());
        assert_eq!(cx.vault, kept_vault);
        assert!(kept_vault.is_some());
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert_eq!(reopened.data_folder(), kept_data.as_path());
        assert_eq!(reopened.vault, kept_vault);
    }

    fn put_stored_binding(
        cx: &Desk,
        project: rd_core::ProjectId,
        path: PathBuf,
    ) -> rd_core::RootId {
        let scope = format!("{}/{}", cx.workspace_id, project);
        let binding = crate::flow::lab::Binding::selected(path);
        cx.store
            .put(Table::Root, &scope, &binding.id.to_string(), &binding)
            .unwrap();
        binding.id
    }

    fn remove_stored_binding(cx: &Desk, project: rd_core::ProjectId, id: rd_core::RootId) {
        let scope = format!("{}/{}", cx.workspace_id, project);
        cx.store
            .remove(Table::Root, &scope, &id.to_string())
            .unwrap();
    }

    fn put_stored_locations(cx: &Desk, project: rd_core::ProjectId, root: PathBuf, code: PathBuf) {
        let scope = format!("{}/{}", cx.workspace_id, project);
        let mut prefs = crate::flow::research::Project::default();
        prefs.locations.root = root;
        prefs.locations.code = code;
        cx.store
            .put(Table::Session, &scope, "research", &prefs)
            .unwrap();
    }

    #[tokio::test]
    async fn stored_unopened_project_overlap_blocks_data_candidate() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-stored-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (_store, mut cx) = fresh_desk(&profile);
        cx.open_fresh_managed_base().unwrap();
        let data = cx.data_folder().to_path_buf();
        let dormant = cx.add_project("Dormant".into());
        // A sibling stored root never blocks the candidate.
        let sibling = temp.path().join("P-root");
        fs::create_dir_all(&sibling).unwrap();
        put_stored_binding(&cx, dormant, sibling);
        assert!(cx.validate_data_folder_candidate(&data).is_ok());
        // A stored root inside the library tree blocks it.
        let inside = data.join("base").join("inside");
        fs::create_dir_all(&inside).unwrap();
        let inside_id = put_stored_binding(&cx, dormant, inside);
        assert!(cx.validate_data_folder_candidate(&data).is_err());
        remove_stored_binding(&cx, dormant, inside_id);
        // A candidate inside a stored preferences root blocks it.
        let prefs_root = temp.path().join("P-code");
        fs::create_dir_all(&prefs_root).unwrap();
        put_stored_locations(&cx, dormant, prefs_root.clone(), PathBuf::new());
        assert!(
            cx.validate_data_folder_candidate(&prefs_root.join("data-home"))
                .is_err()
        );
        let scope = format!("{}/{}", cx.workspace_id, dormant);
        cx.store.remove(Table::Session, &scope, "research").unwrap();
        // The projects container itself as a stored root blocks it.
        let container_id = put_stored_binding(&cx, dormant, data.join("projects"));
        assert!(cx.validate_data_folder_candidate(&data).is_err());
        remove_stored_binding(&cx, dormant, container_id);
        // Merely spelling `projects/<home>/code` is not enough: the home
        // must be a real directory before descendants are legitimate.
        let ghost_code = data.join("projects").join("GhostHome").join("code");
        let ghost_id = put_stored_binding(&cx, dormant, ghost_code.clone());
        assert!(cx.validate_data_folder_candidate(&data).is_err());
        fs::create_dir_all(&ghost_code).unwrap();
        assert!(cx.validate_data_folder_candidate(&data).is_ok());
        remove_stored_binding(&cx, dormant, ghost_id);
    }

    #[tokio::test]
    async fn stored_paths_under_verified_managed_home_remain_valid() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-verified-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, mut cx) = fresh_desk(&profile);
        cx.open_fresh_managed_base().unwrap();
        let data = cx.data_folder().to_path_buf();
        let home = cx.create_managed_project_dir("Graph Atlas").unwrap();
        let code = home.join("code");
        let manuscript = home.join("manuscript");
        fs::create_dir_all(&code).unwrap();
        fs::create_dir_all(&manuscript).unwrap();
        let project = cx.add_project("Graph Atlas".into());
        put_stored_binding(&cx, project, home.clone());
        put_stored_binding(&cx, project, code.clone());
        put_stored_locations(&cx, project, home.clone(), code.clone());
        assert!(cx.validate_data_folder_candidate(&data).is_ok());
        cx.persist_data_folder(&data).unwrap();
        assert!(cx.create_managed_project_dir("Second Home").is_ok());
        let new_data = temp.path().join("elsewhere").join("ResearchHome");
        cx.switch_data_folder(&new_data).unwrap();
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert!(reopened.is_managed_base_active());
        assert_eq!(reopened.display_data_path(reopened.data_folder()), "%DATA%");
    }

    #[tokio::test]
    async fn data_folder_switch_publishes_last_and_setting_together() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-atomic-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, mut cx) = fresh_desk(&profile);
        cx.open_fresh_managed_base().unwrap();
        let old_data = cx.data_folder().to_path_buf();
        assert_eq!(
            store
                .get::<PathBuf>(Table::Session, "desktop", "data-folder")
                .unwrap(),
            None
        );
        let bad_data = temp.path().join("bad-home");
        fs::create_dir_all(&bad_data).unwrap();
        fs::write(bad_data.join("base"), "not a folder").unwrap();
        assert!(cx.switch_data_folder(&bad_data).is_err());
        assert_eq!(
            store
                .get::<PathBuf>(Table::Session, "desktop", "data-folder")
                .unwrap(),
            None
        );
        let last = store
            .get::<Workspace>(Table::Session, "desktop", "last")
            .unwrap()
            .unwrap();
        assert_eq!(
            last.directory.as_deref().map(display_key),
            Some(display_key(&old_data.join("base")))
        );
        let new_data = temp.path().join("elsewhere").join("ResearchHome");
        cx.switch_data_folder(&new_data).unwrap();
        assert_eq!(
            store
                .get::<PathBuf>(Table::Session, "desktop", "data-folder")
                .unwrap()
                .as_deref(),
            Some(cx.data_folder())
        );
        let last = store
            .get::<Workspace>(Table::Session, "desktop", "last")
            .unwrap()
            .unwrap();
        assert_eq!(
            last.directory.as_deref().map(display_key),
            Some(display_key(&cx.managed_base_folder()))
        );
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert!(reopened.is_managed_base_active());
        assert_eq!(reopened.data_folder(), cx.data_folder());
        assert!(reopened.status_line.is_empty());
    }

    #[tokio::test]
    async fn unavailable_saved_data_folder_does_not_block_startup() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-unavailable-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (store, cx) = fresh_desk(&profile);
        drop(cx);
        let file = temp.path().join("not-a-folder");
        fs::write(&file, "x").unwrap();
        store
            .put(Table::Session, "desktop", "data-folder", &file)
            .unwrap();
        let reopened = Desk::new(store, tokio::runtime::Handle::current()).unwrap();
        assert!(reopened.vault.is_none());
        assert!(reopened.status_line.contains("Data folder unavailable"));
        assert_eq!(reopened.data_folder(), file.as_path());
    }

    #[tokio::test]
    async fn managed_candidate_validation_creates_no_directories() {
        let temp = tempfile::Builder::new()
            .prefix("rd-data-validate-")
            .tempdir()
            .unwrap();
        let profile = temp.path().join("ResearchDesk");
        let (_store, cx) = fresh_desk(&profile);
        let candidate = temp.path().join("not-created").join("data");
        let checked = cx.roots.validate_managed_data_folder(&candidate).unwrap();
        assert_eq!(checked, candidate);
        assert!(!candidate.exists());
        assert!(!temp.path().join("not-created").exists());
    }
}
