//! Passive discovery. In particular, a shell shim is a location hint, never source code.
use super::{Harness, Installation, Program};
use crate::paths::{absolute, open_pinned, Access, Dir};
use rd_core::{DeskError, Result};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

mod metadata;
#[cfg(test)]
mod tests;

fn location(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Find distinct installations in local PATH order within each CLI family.
pub fn discover() -> Vec<Installation> {
    let mut installations = Vec::new();
    for (kind, programs) in find(&search_dirs(location)) {
        let mut programs = programs.into_iter();
        let Some(first) = programs.next() else {
            continue;
        };
        // Variants share the same user profile. Never substitute defaults for a rejected override.
        let Ok(first) = describe(kind, first) else {
            continue;
        };
        let index = installations.len();
        installations.push(first);
        for program in programs {
            let source = &installations[index];
            installations.push(Installation {
                kind,
                program,
                models: source.models.clone(),
                default_model: source.default_model.clone(),
                config: source.config.clone(),
                environment: source.environment.clone(),
                profile: source.profile.clone(),
            });
        }
    }
    installations
}

impl Installation {
    /// Pick one locally validated program per family. No model files are read here.
    /// An existing opt-in outranks a native executable, then PATH order breaks ties.
    pub fn candidates(preferred: &BTreeMap<Harness, Program>) -> Vec<Self> {
        let mut found = find(&search_dirs(location));
        Harness::ALL.into_iter().filter_map(|kind| {
            let programs = found.remove(&kind).unwrap_or_default();
            let program = best_program(kind, programs, preferred.get(&kind))?;
            candidate(kind, program).ok()
        }).collect()
    }

    /// Replace the local snapshot and return one source filename or selector name per ID.
    /// This reads bounded profile and catalog files only; it never starts a CLI.
    pub fn refresh_models(&mut self) -> Vec<&'static str> {
        let info = metadata::read(self.kind, |name| match name {
            "USERPROFILE" | "HOME" => location(name),
            _ if metadata::CLAUDE_SELECTORS.contains(&name) => location(name),
            _ => self.profile.get(name).map(PathBuf::from),
        });
        self.models = info.models;
        self.default_model = info.default_model;
        self.config = info.config;
        self.environment = info.environment;
        self.environment.extend(self.profile.keys().cloned());
        info.sources
    }
}

fn best_program(kind: Harness, programs: Vec<Program>, preferred: Option<&Program>) -> Option<Program> {
    if let Some(saved) = preferred
        && (programs.contains(saved) || validate_program(kind, saved).is_ok())
    {
        return Some(saved.clone());
    }
    programs.into_iter().min_by_key(|p| p.script.is_some())
}

/// Resolve an explicitly selected local CLI or npm shim without starting it.
pub fn inspect(kind: Harness, path: &Path) -> Result<Installation> {
    let version = nvm_version(location);
    let resolved = remap_nvm(path, &version);
    let program = resolve(kind, &resolved, &search_dirs(location)).ok_or_else(invalid)?;
    describe(kind, program)
}

fn describe(kind: Harness, program: Program) -> Result<Installation> {
    let mut item = candidate(kind, program)?;
    let _ = item.refresh_models();
    Ok(item)
}

fn candidate(kind: Harness, program: Program) -> Result<Installation> {
    Ok(Installation {
        kind,
        program,
        models: Vec::new(),
        default_model: None,
        config: None,
        environment: Vec::new(),
        profile: super::profile(kind)?,
    })
}

fn invalid() -> DeskError {
    DeskError::Denied(rd_core::tr!(
        "Choose the installed local CLI executable or its standard npm launcher. Linked paths are not supported.",
        "请选择本机已安装的 CLI 程序或标准 npm 启动器，不支持链接路径。"
    ).into())
}

// nvm-windows publishes a version alias. Keep only the physical version path in the
// program and approval, never execute through a link that `nvm use` can retarget.
fn nvm_version(get: impl Fn(&str) -> Option<PathBuf>) -> Option<(PathBuf, PathBuf)> {
    let alias = absolute(&get("NVM_SYMLINK")?, Access::Harness).ok()?;
    let home = absolute(&get("NVM_HOME")?, Access::Harness).ok()?;
    let _parent = Dir::open(alias.parent()?, Access::Harness).ok()?;
    let link = std::fs::read_link(&alias).ok()?;
    let target = nvm_target(&home, &link)?;
    Some((alias, target))
}

fn nvm_target(home: &Path, link: &Path) -> Option<PathBuf> {
    let path = absolute(link, Access::Harness).ok()?;
    if !path
        .parent()?
        .as_os_str()
        .eq_ignore_ascii_case(home.as_os_str())
    {
        return None;
    }
    let mut parts = path.file_name()?.to_str()?.strip_prefix('v')?.split('.');
    for _ in 0..3 {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some(Dir::open(&path, Access::Harness).ok()?.path)
}

fn remap_nvm(path: &Path, version: &Option<(PathBuf, PathBuf)>) -> PathBuf {
    if let Some((alias, target)) = version {
        if path.as_os_str().eq_ignore_ascii_case(alias.as_os_str()) {
            return target.clone();
        }
        if let Ok(rest) = path.strip_prefix(alias) {
            return target.join(rest);
        }
    }
    path.to_owned()
}

fn search_dirs(get: impl Fn(&str) -> Option<PathBuf>) -> Vec<PathBuf> {
    let version = nvm_version(&get);
    let mut dirs = Vec::new();
    let mut add = |mut path: PathBuf| {
        if version.is_some() {
            path = remap_nvm(&path, &version);
        }
        if path.is_absolute() && path.parent().is_some() && !dirs.contains(&path) {
            dirs.push(path);
        }
    };
    if let Some(path) = get("PATH") {
        for dir in env::split_paths(&path).take(256) {
            add(dir);
        }
    }
    for (name, suffixes) in [
        ("NPM_CONFIG_PREFIX", &[""][..]),
        ("APPDATA", &["npm"]),
        (
            "LOCALAPPDATA",
            &[
                "omp",
                "Tern/omp/bin",
                "agy/bin",
                "Programs/nodejs",
                "Programs/claude",
                "Programs/OpenCode",
                "Programs/OpenCode/bin",
                "Programs/Antigravity/bin",
                "Microsoft/WinGet/Links",
            ],
        ),
        (
            "USERPROFILE",
            &[
                ".local/bin",
                ".antigravitycli/bin",
                ".bun/bin",
                ".opencode/bin",
                ".cargo/bin",
                ".npm-global",
                "scoop/shims",
            ],
        ),
        ("ProgramFiles", &["nodejs"]),
        ("BUN_INSTALL", &["bin"]),
        ("PI_INSTALL_DIR", &[""]),
    ] {
        if let Some(base) = get(name) {
            for dir in suffixes {
                add(base.join(dir));
            }
        }
    }
    dirs
}

fn find(dirs: &[PathBuf]) -> BTreeMap<Harness, Vec<Program>> {
    let names = Harness::ALL.map(|kind| {
        (
            kind,
            ["exe", "cmd", "ps1"].map(|ext| format!("{}.{ext}", kind.command())),
        )
    });
    let mut found = BTreeMap::<Harness, Vec<Program>>::new();
    for dir in dirs {
        // One pinned traversal per search directory, not one per vendor or missing leaf.
        let Ok(parent) = Dir::open(dir, Access::Harness) else {
            continue;
        };
        for (kind, candidates) in &names {
            for name in candidates {
                let path = parent.path.join(name);
                if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    continue;
                }
                let Some(program) = resolve(*kind, &path, dirs) else {
                    continue;
                };
                let variants = found.entry(*kind).or_default();
                if !variants.contains(&program) {
                    variants.push(program);
                }
                // Both shell shims point at the same fixed package layout.
                if name.ends_with(".cmd") {
                    break;
                }
            }
        }
    }
    found
}

// Package names and relative entrypoints are fixed. Never consult package.json, the shim,
// the current directory, or a script path supplied by a model or settings file.
fn packages(kind: Harness) -> &'static [&'static str] {
    match kind {
        Harness::Claude => &[
            "@anthropic-ai/claude-code/bin/claude.exe",
            "@anthropic-ai/claude-code/cli.js",
        ],
        Harness::Codex => &[
            "@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/codex/codex.exe",
            "@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/codex/codex.exe",
            "@openai/codex/vendor/x86_64-pc-windows-msvc/codex/codex.exe",
            "@openai/codex/bin/codex.js",
        ],
        Harness::OpenCode => &[
            "opencode-windows-x64/bin/opencode.exe",
            "opencode-ai/node_modules/opencode-windows-x64/bin/opencode.exe",
            "opencode-windows-x64-baseline/bin/opencode.exe",
            "opencode-ai/node_modules/opencode-windows-x64-baseline/bin/opencode.exe",
        ],
        Harness::Pi => &[
            "@earendil-works/pi-coding-agent/dist/bundle/cli.js",
            "@earendil-works/pi-coding-agent/dist/cli.js",
            "@mariozechner/pi-coding-agent/dist/cli.js",
        ],
        Harness::Omp => &["@oh-my-pi/pi-coding-agent/src/cli.ts"],
        Harness::Dsh => &["@deepseek-ai/dsh/lib/bin.js"],
        Harness::Antigravity => &[],
    }
}

fn runtime(kind: Harness) -> &'static str {
    if kind == Harness::Omp {
        "bun.exe"
    } else {
        "node.exe"
    }
}

fn script_root(kind: Harness, script: &Path) -> Option<PathBuf> {
    packages(kind)
        .iter()
        .filter(|entry| !entry.ends_with(".exe"))
        .find_map(|entry| {
            let suffix = Path::new("node_modules").join(entry);
            if !script.ends_with(&suffix) {
                return None;
            }
            script
                .ancestors()
                .nth(suffix.components().count())
                .map(Path::to_owned)
        })
}

fn resolve(kind: Harness, path: &Path, dirs: &[PathBuf]) -> Option<Program> {
    let path = absolute(path, Access::Harness).ok()?;
    let parent = path.parent()?;
    let stem = path.file_stem()?;
    let ext = path.extension()?;
    if ext.eq_ignore_ascii_case("exe") {
        let program = Program {
            exe: path,
            script: None,
        };
        validate_program(kind, &program).ok()?;
        return Some(program);
    }
    if ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("ps1") {
        if !stem.eq_ignore_ascii_case(kind.command()) {
            return None;
        }
        let _shim = open_pinned(&path, Access::Harness).ok()?;
        let modules = parent.join("node_modules");
        return packages(kind).iter().find_map(|entry| {
            let target = modules.join(entry);
            if entry.ends_with(".exe") {
                resolve(kind, &target, dirs)
            } else {
                resolve_script(kind, &target, parent, dirs)
            }
        });
    }
    resolve_script(kind, &path, &script_root(kind, &path)?, dirs)
}

fn resolve_script(
    kind: Harness,
    script: &Path,
    prefix: &Path,
    dirs: &[PathBuf],
) -> Option<Program> {
    let _script = open_pinned(script, Access::Harness).ok()?;
    let exe = std::iter::once(prefix)
        .chain(dirs.iter().map(PathBuf::as_path))
        .map(|dir| dir.join(runtime(kind)))
        .find_map(|path| {
            let (dir, _file) = open_pinned(&path, Access::Harness).ok()?;
            Some(dir.path.join(runtime(kind)))
        })?;
    Some(Program {
        exe,
        script: Some(script.to_owned()),
    })
}

/// Recheck persisted selections independently of the original picker or PATH.
pub(crate) fn validate_program(kind: Harness, program: &Program) -> Result<()> {
    let name = program.exe.file_name().ok_or_else(invalid)?;
    if let Some(script) = &program.script {
        if !name.eq_ignore_ascii_case(runtime(kind)) || script_root(kind, script).is_none() {
            return Err(invalid());
        }
        open_pinned(script, Access::Harness).map_err(|_| invalid())?;
    } else if !name.eq_ignore_ascii_case(&format!("{}.exe", kind.command())) {
        return Err(invalid());
    }
    open_pinned(&program.exe, Access::Harness).map_err(|_| invalid())?;
    Ok(())
}
