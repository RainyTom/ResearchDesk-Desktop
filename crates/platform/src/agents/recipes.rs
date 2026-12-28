//! Explicit, read-only discovery of local role and skill definitions. No profile settings,
//! referenced files, scripts or nested workspaces participate in discovery or loading.
use crate::{
    paths::{file_identity, missing, open_pinned, read_leaf, Access, Dir, Identity, Root},
    RootKind, Roots,
};
use rd_core::{DeskError, RelPath, Result, Revision};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

mod metadata;
use metadata::Format;
#[cfg(test)]
mod tests;

const MAX_BYTES: u64 = 256 * 1024;
const MAX_LISTING: usize = 2048;
const MAX_CANDIDATES: usize = 1024;
const MAX_ENTRIES: usize = 512;

const COMMON: &[(&str, Format)] = &[
    (".agents/skills", Format::Skill),
    (".claude/agents", Format::Markdown),
    (".claude/skills", Format::Skill),
    (".codex/agents", Format::Codex),
    (".codex/skills", Format::Skill),
    (".opencode/agents", Format::OpenCode),
    (".opencode/skills", Format::Skill),
    (".omp/agents", Format::Markdown),
    (".omp/skills", Format::Skill),
    (".pi/agents", Format::Markdown),
    (".pi/skills", Format::Skill),
    (".gemini/agents", Format::Markdown),
    (".gemini/skills", Format::Skill),
    (".dsh/agents", Format::Markdown),
    (".dsh/skills", Format::Skill),
    (".antigravity/skills", Format::Skill),
];
const PERSONAL: &[(&str, Format)] = &[
    (".omp/agent/agents", Format::Markdown),
    (".omp/agent/skills", Format::Skill),
    (".omp/agent/managed-skills", Format::Skill),
    (".pi/agent/agents", Format::Markdown),
    (".pi/agent/skills", Format::Skill),
    (".config/opencode/agents", Format::OpenCode),
    (".config/opencode/skills", Format::Skill),
    (".gemini/antigravity/skills", Format::Skill),
    (".gemini/antigravity-cli/skills", Format::Skill),
];

/// How to present a definition, not authorization to run a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Skill,
}

#[derive(Debug, PartialEq, Eq)]
struct Source {
    project: Option<Root>,
    home: Option<Root>,
    directory: Root,
    format: Format,
}

/// Catalog metadata and a private binding to the exact file. Contains no instructions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub origin: String,
    source: Arc<Source>,
    child: OsString,
    identity: Identity,
    revision: Revision,
}

/// Entries remain separate even if they share a name. `skipped` counts rejected candidates
/// and inaccessible or over-budget directories, not unrelated files or absent integrations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    pub entries: Vec<Entry>,
    pub skipped: usize,
}

fn changed() -> DeskError {
    DeskError::Conflict(
        rd_core::tr!(
            "The definition or its location changed. Refresh agents and skills.",
            "定义或所在目录已变化，请刷新 Agent 和技能列表。"
        )
        .into(),
    )
}

/// Inspect only the saved project location and, when requested, known personal directories.
/// Run on a worker. An unsafe project is an error, not permission to try another location.
/// Cancellation stops enumeration and subsequent file reads; no partial catalog is returned.
pub fn discover(
    roots: &Roots,
    project: Option<&Path>,
    personal: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Inventory> {
    let home = std::env::var_os("USERPROFILE")
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    discover_in(roots, project, personal, home.as_deref(), cancelled)
}

fn discover_in(
    roots: &Roots,
    project: Option<&Path>,
    personal: bool,
    home: Option<&Path>,
    cancelled: impl Fn() -> bool,
) -> Result<Inventory> {
    let check = || {
        if cancelled() {
            Err(DeskError::Cancelled)
        } else {
            Ok(())
        }
    };
    check()?;
    let mut inventory = Inventory::default();
    let project_dir = project
        .map(|p| Dir::open(p, Access::Material))
        .transpose()?;
    let project_root = if let Some(dir) = &project_dir {
        roots.validate_project_location(&dir.path)?;
        // Selecting the entire profile as a project must not bypass the personal opt-in.
        if home.and_then(Path::to_str).is_some_and(|raw| {
            let h = Path::new(raw.strip_prefix(r"\\?\").unwrap_or(raw));
            h == dir.path || h.as_os_str().eq_ignore_ascii_case(dir.path.as_os_str())
        }) {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Choose a project folder distinct from your home folder.",
                    "请为课题选择独立目录，不要使用个人主目录。"
                )
                .into(),
            ));
        }
        Some(dir.root(RootKind::Project)?)
    } else {
        None
    };
    if project_root.is_some() {
        inventory.collect(roots, project_root.as_ref(), None, &check)?;
    }
    if personal {
        check()?;
        match home.and_then(|path| Dir::open(path, Access::Material).ok()) {
            Some(dir) => {
                let home = dir.root(RootKind::Data)?;
                inventory.collect(roots, project_root.as_ref(), Some(&home), &check)?;
            }
            None => inventory.skipped += 1,
        }
    }
    check()?;
    inventory.entries.sort_unstable_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.source.home.is_some().cmp(&b.source.home.is_some()))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(inventory)
}

impl Inventory {
    fn collect(
        &mut self,
        roots: &Roots,
        project: Option<&Root>,
        home: Option<&Root>,
        check: &impl Fn() -> Result<()>,
    ) -> Result<()> {
        let Some(base) = home.or(project) else {
            return Ok(());
        };
        let (label, extra) = if home.is_some() {
            (rd_core::tr!("Personal", "个人"), PERSONAL)
        } else {
            (rd_core::tr!("Project", "课题"), &[][..])
        };
        // Separate budgets prevent a large project tree from hiding every personal choice.
        let mut remaining = MAX_CANDIDATES;
        let limit = self.entries.len() + MAX_ENTRIES;
        for &(relative, format) in extra.iter().chain(COMMON) {
            check()?;
            let path = base.path.join(relative);
            if home.is_some() && roots.require_outside(&path).is_err() {
                self.skipped += 1;
                continue;
            }
            let dir = match Dir::open(&path, Access::Harness) {
                Err(e) if missing(&e) => continue,
                Err(_) => {
                    self.skipped += 1;
                    continue;
                }
                Ok(dir) => dir,
            };
            let Ok(directory) = dir.root(RootKind::Data) else {
                self.skipped += 1;
                continue;
            };
            let children = match listing(&dir, format, check) {
                Ok(children) => children,
                Err(DeskError::Cancelled) => return Err(DeskError::Cancelled),
                Err(_) => {
                    self.skipped += 1;
                    continue;
                }
            };
            if children.is_empty() {
                continue;
            }
            let source = Arc::new(Source {
                project: project.cloned(),
                home: home.cloned(),
                directory,
                format,
            });
            for child in children {
                if remaining == 0 || self.entries.len() == limit {
                    self.skipped += 1;
                    return Ok(());
                }
                remaining -= 1;
                let path = source.path(&child);
                check()?;
                let Ok(Definition {
                    text,
                    identity,
                    revision,
                    ..
                }) = source.read(&path, None)
                else {
                    self.skipped += 1;
                    continue;
                };
                let Some((name, description)) =
                    format.parse(&path, &text, |n, d, _| (n.to_owned(), d.to_owned()))
                else {
                    self.skipped += 1;
                    continue;
                };
                self.entries.push(Entry {
                    kind: format.kind(),
                    name,
                    description,
                    path,
                    origin: format!("{label} · {relative}/{}", child.to_string_lossy()),
                    source: source.clone(),
                    child,
                    identity,
                    revision,
                });
            }
        }
        Ok(())
    }
}

fn listing(dir: &Dir, format: Format, check: &impl Fn() -> Result<()>) -> Result<Vec<OsString>> {
    check()?;
    let mut items = fs::read_dir(&dir.path)?.enumerate();
    let mut names = Vec::new();
    // Count raw entries *before* filtering. Reject an oversized directory as a unit rather
    // than making the selected subset depend on the filesystem's enumeration order.
    loop {
        check()?;
        let Some((index, item)) = items.next() else {
            break;
        };
        if index >= MAX_LISTING {
            return Err(changed());
        }
        let item = item?;
        let name = item.file_name();
        if format.candidate(Path::new(&name))
            && RelPath::new(&name).is_ok()
            && (format != Format::Skill || item.file_type()?.is_dir())
        {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

struct Definition {
    text: String,
    identity: Identity,
    revision: Revision,
    file: fs::File,
    skill: Option<Dir>,
}

/// Holds the verified file and its ancestors against replacement through a CLI handshake.
/// Dropping this guard releases the handles; it grants no access to the file contents.
#[must_use]
pub struct Pin {
    _file: fs::File,
    _parent: Dir,
    _project: Option<Dir>,
}

impl Source {
    fn path(&self, child: &std::ffi::OsStr) -> PathBuf {
        let mut path = self.directory.path.join(child);
        if self.format == Format::Skill {
            path.push("SKILL.md");
        }
        path
    }

    // The caller keeps the validated catalog directory pinned through this read.
    fn read(&self, path: &Path, expected: Option<(Identity, Revision)>) -> Result<Definition> {
        let (skill, file) = if self.format == Format::Skill {
            let (parent, file) = open_pinned(path, Access::Harness)?;
            (Some(parent), file)
        } else {
            (None, read_leaf(path, false, false)?)
        };
        let identity = file_identity(&file)?;
        if expected.is_some_and(|(id, _)| id != identity) || file.metadata()?.len() > MAX_BYTES {
            return Err(changed());
        }
        let mut text = String::new();
        (&file).take(MAX_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_BYTES {
            return Err(changed());
        }
        let revision = Revision::of(text.as_bytes());
        if expected.is_some_and(|(_, sha)| sha != revision) {
            return Err(changed());
        }
        Ok(Definition {
            text,
            identity,
            revision,
            file,
            skill,
        })
    }
}

impl Entry {
    /// Opaque preset key, never a capability: restore only from a fresh inventory and
    /// use `load`/`pin` as usual. Localized labels are deliberately outside the binding.
    pub fn fingerprint(&self) -> Revision {
        let mut bytes = Vec::with_capacity(512);
        bytes.extend_from_slice(b"researchdesk-recipe-v1\0");
        for root in [&self.source.project, &self.source.home] {
            bytes.push(u8::from(root.is_some()));
            if let Some(root) = root {
                root.append_binding(&mut bytes);
            }
        }
        self.source.directory.append_binding(&mut bytes);
        bytes.push(match self.source.format {
            Format::Skill => 1,
            Format::Markdown => 2,
            Format::OpenCode => 3,
            Format::Codex => 4,
        });
        bytes.push(match self.kind {
            Kind::Agent => 1,
            Kind::Skill => 2,
        });
        crate::paths::append_path(&mut bytes, &self.child);
        crate::paths::append_path(&mut bytes, self.path.as_os_str());
        self.identity.append_identity(&mut bytes);
        bytes.extend_from_slice(&self.revision.0);
        Revision::of(&bytes)
    }

    /// Reopen under the original project and physical roots. Reject file replacement,
    /// changed bytes or a stale selection before returning just the instruction text.
    pub fn load(&self, roots: &Roots, project: Option<&Path>) -> Result<String> {
        self.verified(roots, project, str::to_owned)
            .map(|(body, _)| body)
    }

    /// Revalidate the selected definition and keep it immutable until the returned guard drops.
    pub fn pin(&self, roots: &Roots, project: Option<&Path>) -> Result<Pin> {
        self.verified(roots, project, |_| ()).map(|(_, pin)| pin)
    }

    fn verified<T>(
        &self,
        roots: &Roots,
        project: Option<&Path>,
        select: impl FnOnce(&str) -> T,
    ) -> Result<(T, Pin)> {
        let source = &self.source;
        let path = source.path(&self.child);
        if self.path.as_os_str() != path.as_os_str() || self.kind != source.format.kind() {
            return Err(changed());
        }
        let project_guard = match (&source.project, project) {
            (None, None) => None,
            (Some(root), Some(current))
                if roots.validate_project_location(current)? == root.path =>
            {
                Some(root.pin()?)
            }
            _ => return Err(changed()),
        };
        let _home = if let Some(home) = &source.home {
            roots.require_outside(&source.directory.path)?;
            Some(home.pin()?)
        } else {
            None
        };
        let dir = Dir::open(&source.directory.path, Access::Harness)?;
        if dir.root(RootKind::Data)? != source.directory {
            return Err(changed());
        }
        let definition = source.read(&path, Some((self.identity, self.revision)))?;
        let result = source
            .format
            .parse(&path, &definition.text, |name, description, body| {
                (name == self.name && description == self.description).then(|| select(body))
            })
            .flatten()
            .ok_or_else(changed)?;
        // Dir owns handles to the full chain. A personal definition also needs the
        // separate project guard; project-local definitions already pin that ancestor.
        let pin = Pin {
            _file: definition.file,
            _parent: definition.skill.unwrap_or(dir),
            _project: project_guard.filter(|_| source.home.is_some()),
        };
        Ok((result, pin))
    }
}
