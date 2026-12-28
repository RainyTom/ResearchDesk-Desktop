//! Local harness integration. Discovery never executes a program. A Turn binds input and
//! executable bytes to a single approval; interactive handoff carries no material.
mod discovery;
mod protocol;
pub mod recipes;
mod turn;

pub(crate) use discovery::validate_program;
pub use discovery::{discover, inspect};
pub use protocol::Protocol;
pub use turn::Turn;

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Harness {
    OpenCode,
    Claude,
    Codex,
    Antigravity,
    Pi,
    Omp,
    Dsh,
}

impl Harness {
    pub const ALL: [Self; 7] = [
        Self::OpenCode,
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Pi,
        Self::Omp,
        Self::Dsh,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenCode => "OpenCode",
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Pi => "Pi",
            Self::Omp => "oh-my-pi",
            Self::Dsh => "DeepSeek Harness",
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::OpenCode => "opencode",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Pi => "pi",
            Self::Omp => "omp",
            Self::Dsh => "dsh",
        }
    }
}

/// For npm clients, the native executable and the package entry must both match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub exe: PathBuf,
    pub script: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub kind: Harness,
    pub program: Program,
    pub models: Vec<String>,
    pub default_model: Option<String>,
    pub config: Option<PathBuf>,
    /// Only explicit non-secret directory and configuration-file overrides.
    pub profile: BTreeMap<String, String>,
    /// Presence only. No values or reusable credentials are stored here.
    pub environment: Vec<String>,
}

pub struct LaunchSpec {
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

pub(super) fn profile_keys(kind: Harness) -> &'static [&'static str] {
    match kind {
        Harness::Claude => &["CLAUDE_CONFIG_DIR"],
        Harness::Codex => &["CODEX_HOME"],
        Harness::Omp => &["PI_CODING_AGENT_DIR", "PI_CONFIG_DIR"],
        Harness::Pi => &["PI_CODING_AGENT_DIR"],
        Harness::Dsh => &["DSH_HOME"],
        Harness::Antigravity => &[],
        Harness::OpenCode => &[
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
        ],
    }
}

fn changed() -> rd_core::DeskError {
    rd_core::DeskError::Conflict(
        rd_core::tr!(
            "Local profile unavailable or changed. Refresh Harnesses.",
            "本机配置目录不可用或已变化，请刷新本地工具。"
        )
        .into(),
    )
}

pub(crate) fn profile(kind: Harness) -> rd_core::Result<BTreeMap<String, String>> {
    use crate::paths::{open_pinned, Access, Dir};
    let mut profile = BTreeMap::new();
    for &key in profile_keys(kind) {
        let Some(raw) = std::env::var_os(key).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mut path = PathBuf::from(raw);
        if key == "PI_CONFIG_DIR" && !path.is_absolute() {
            path = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(changed)?).join(path);
        }
        let path = if key == "OPENCODE_CONFIG" {
            let file = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(changed)?;
            if !matches!(file, "opencode.json" | "opencode.jsonc") {
                return Err(changed());
            }
            let (dir, _) = open_pinned(&path, Access::Harness)?;
            dir.path.join(file)
        } else {
            Dir::open(&path, Access::Harness)?.path
        };
        profile.insert(
            key.to_owned(),
            path.into_os_string().into_string().map_err(|_| changed())?,
        );
    }
    Ok(profile)
}

pub(crate) fn check_overrides(
    kind: Harness,
    frozen: &BTreeMap<String, String>,
    roots: &crate::Roots,
) -> rd_core::Result<()> {
    let current = profile(kind)?;
    for &key in profile_keys(kind) {
        if frozen.get(key) != current.get(key) {
            return Err(changed());
        }
        if let Some(path) = current.get(key) {
            roots.require_outside(std::path::Path::new(path))?;
        }
    }
    Ok(())
}

pub(crate) fn verify_profile(item: &Installation, roots: &crate::Roots) -> rd_core::Result<()> {
    if item
        .profile
        .keys()
        .any(|key| !profile_keys(item.kind).contains(&key.as_str()))
    {
        return Err(changed());
    }
    check_overrides(item.kind, &item.profile, roots)
}
