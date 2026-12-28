//! Named methods are references, never a saved prompt, grant, or auto-start preference.
use super::*;
use rd_core::Revision;
use serde::Deserialize;
use std::sync::Mutex;

#[cfg(test)]
mod tests;

// Both chat surfaces can edit the same names. Serialize the read/check/write pair;
// the Store already excludes another process from this data directory.
static EDIT: Mutex<()> = Mutex::new(());

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Definition {
    Builtin(String),
    File {
        project: bool,
        name: String,
        fingerprint: Revision,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preset {
    workspace: WorkspaceId,
    project: Option<ProjectId>,
    name: String,
    agent: Definition,
    skills: Vec<Definition>,
}

pub(super) fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(DeskError::Invalid(
            tr!(
                "Use a name without paths or control characters.",
                "请填写名称，不要包含路径或控制字符。"
            )
            .into(),
        ));
    }
    check_text(name)
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<()> {
    if cancelled() {
        Err(DeskError::Cancelled)
    } else {
        Ok(())
    }
}

fn unavailable() -> DeskError {
    DeskError::Conflict(
        tr!(
            "A definition is missing, changed or ambiguous. Review it again and save a new preset.",
            "定义已缺失、变更或无法唯一匹配。请重新核对后另存组合。"
        )
        .into(),
    )
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Result<T> {
    let item = matches.next().ok_or_else(unavailable)?;
    if matches.next().is_some() {
        return Err(unavailable());
    }
    Ok(item)
}

impl Definition {
    fn capture(owner: &Loader, recipe: &Recipe, base: &[Recipe]) -> Result<Self> {
        recipe.validate()?;
        if let Some((loader, entry)) = recipe.origin.as_deref() {
            if loader.workspace != owner.workspace
                || (loader.project.is_some()
                    && (loader.project != owner.project || loader.folder != owner.folder))
            {
                return Err(changed());
            }
            check_name(&entry.name)?;
            Ok(Self::File {
                project: loader.project.is_some(),
                name: entry.name.clone(),
                fingerprint: entry.fingerprint(),
            })
        } else {
            let builtin = unique(
                base.iter()
                    .filter(|r| r.kind == recipe.kind && r.id == recipe.id),
            )?;
            Ok(Self::Builtin(builtin.id.to_string()))
        }
    }

    fn title<'a>(&'a self, base: &'a [Recipe]) -> &'a str {
        match self {
            Self::Builtin(slug) => base
                .iter()
                .find(|r| &*r.id == slug)
                .map_or(tr!("Unavailable", "已失效"), |r| r.title.as_ref()),
            Self::File { name, .. } => name,
        }
    }
}

impl Preset {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    fn definitions(&self) -> impl Iterator<Item = (Kind, &Definition)> {
        std::iter::once((Kind::Agent, &self.agent))
            .chain(self.skills.iter().map(|skill| (Kind::Skill, skill)))
    }

    pub(crate) fn summary(&self, base: &[Recipe]) -> String {
        self.definitions()
            .map(|(_, d)| d.title(base))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// Requested scans in (personal, project) order. Listing never opens a definition.
    pub(crate) fn scans(&self) -> (bool, bool) {
        let mut scans = (false, false);
        for (_, d) in self.definitions() {
            if let Definition::File { project, .. } = d {
                if *project {
                    scans.1 = true;
                } else {
                    scans.0 = true;
                }
            }
        }
        scans
    }

    fn validate(&self, loader: &Loader) -> Result<()> {
        if self.workspace != loader.workspace
            || self.project != loader.project
            || self.skills.len() > MAX_SKILLS
            || self.name.trim() != self.name
        {
            return Err(changed());
        }
        check_name(&self.name)?;
        for (_, definition) in self.definitions() {
            if let Definition::File { project, name, .. } = definition {
                if *project && self.project.is_none() {
                    return Err(changed());
                }
                check_name(name)?;
            }
        }
        Ok(())
    }
}

impl Loader {
    fn preset_scope(&self) -> String {
        let project = self
            .project
            .map_or_else(|| "global".into(), |id| id.to_string());
        format!("{}/{project}/method-presets-v1", self.workspace)
    }

    pub(crate) fn presets(&self) -> Result<Vec<Preset>> {
        self.checked_folder()?;
        let rows = self
            .store
            .list::<Preset>(Table::Session, &self.preset_scope())?;
        for row in &rows {
            row.validate(self)?;
        }
        Ok(rows)
    }

    fn check_saved(&self, preset: &Preset) -> Result<()> {
        self.checked_folder()?;
        preset.validate(self)?;
        let current = self.store.get::<Preset>(
            Table::Session,
            &self.preset_scope(),
            &preset.name.to_lowercase(),
        )?;
        if current.as_ref() != Some(preset) {
            return Err(DeskError::Conflict(
                tr!(
                    "This preset changed. Reopen Presets to refresh.",
                    "组合已变化，请重新打开组合列表。"
                )
                .into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn save_preset(
        &self,
        name: &str,
        bundle: &Bundle,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        check_cancelled(cancelled)?;
        let name = name.trim();
        check_name(name)?;
        let Some((agent, skills)) = bundle
            .items()
            .split_first()
            .filter(|(r, _)| r.kind == Kind::Agent)
        else {
            return Err(DeskError::Invalid(
                tr!("Choose an Agent before saving.", "请先选择一个 Agent。").into(),
            ));
        };
        bundle.check_scope(self.project)?;
        let base = builtins();
        let preset = Preset {
            workspace: self.workspace,
            project: self.project,
            name: name.to_owned(),
            agent: Definition::capture(self, agent, &base)?,
            skills: skills
                .iter()
                .map(|r| Definition::capture(self, r, &base))
                .collect::<Result<_>>()?,
        };
        let _pins = bundle.pin()?;
        let _edit = EDIT.lock().map_err(|_| changed())?;
        self.checked_folder()?;
        let scope = self.preset_scope();
        let key = name.to_lowercase();
        if self
            .store
            .get::<Preset>(Table::Session, &scope, &key)?
            .is_some()
        {
            return Err(DeskError::Conflict(
                tr!(
                    "This name is in use. Choose another name.",
                    "组合名称已存在，请换一个名称。"
                )
                .into(),
            ));
        }
        check_cancelled(cancelled)?;
        self.store.put(Table::Session, &scope, &key, &preset)
    }

    pub(crate) fn remove_preset(
        &self,
        preset: &Preset,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let _edit = EDIT.lock().map_err(|_| changed())?;
        self.check_saved(preset)?;
        check_cancelled(cancelled)?;
        self.store.remove(
            Table::Session,
            &self.preset_scope(),
            &preset.name.to_lowercase(),
        )
    }

    /// Resolve into a separate bundle so even a failure on the last skill leaves the chat intact.
    pub(crate) fn resolve_preset(
        &self,
        preset: &Preset,
        confirmed_scan: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Bundle> {
        check_cancelled(cancelled)?;
        self.check_saved(preset)?;
        let (personal, project) = preset.scans();
        if (personal || project) && !confirmed_scan {
            return Err(DeskError::Denied(
                tr!(
                    "Confirm the local scan before using this preset.",
                    "使用此组合前，请先确认扫描本地定义。"
                )
                .into(),
            ));
        }
        let personal = personal
            .then(|| -> Result<_> {
                let mut loader = self.clone();
                loader.project = None;
                loader.folder = None;
                let inventory = loader.scan(cancelled)?;
                Ok((loader, inventory))
            })
            .transpose()?;
        let project = project.then(|| self.scan(cancelled)).transpose()?;
        let base = builtins();
        let mut bundle = Bundle::default();
        for (kind, definition) in preset.definitions() {
            check_cancelled(cancelled)?;
            let recipe = match definition {
                Definition::Builtin(slug) => {
                    unique(base.iter().filter(|r| r.kind == kind && &*r.id == slug))?.clone()
                }
                Definition::File {
                    project: local,
                    name,
                    fingerprint,
                } => {
                    let (loader, inventory) = if *local {
                        (self, project.as_ref().ok_or_else(unavailable)?)
                    } else {
                        let (loader, inventory) = personal.as_ref().ok_or_else(unavailable)?;
                        (loader, inventory)
                    };
                    let entry = unique(inventory.entries.iter().filter(|e| {
                        e.kind == kind && e.name == *name && e.fingerprint() == *fingerprint
                    }))?;
                    loader.load(entry.clone())?
                }
            };
            bundle.choose(recipe)?;
        }
        if bundle.skills() != preset.skills.len() {
            return Err(unavailable());
        }
        let _pins = bundle.pin()?;
        self.check_saved(preset)?;
        check_cancelled(cancelled)?;
        Ok(bundle)
    }
}
