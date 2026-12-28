//! Identities, immutable revisions and validated paths relative to registered roots.
use crate::{DeskError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    str::FromStr,
};
use uuid::Uuid;

macro_rules! ids {
    ($($id:ident),+ $(,)?) => { $(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $id(pub Uuid);
        impl $id {
            /// Allocate a fresh, non-sequential identity.
            pub fn new() -> Self { Self(Uuid::new_v4()) }
        }
        impl Default for $id { fn default() -> Self { Self::new() } }
        impl fmt::Display for $id {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(f) }
        }
        impl FromStr for $id {
            type Err = DeskError;
            fn from_str(s: &str) -> Result<Self> { Uuid::parse_str(s).map(Self).map_err(|_| DeskError::Invalid(crate::tr!("Invalid identifier", "标识符无效").into())) }
        }
    )+ };
}
ids!(
    WorkspaceId,
    ProjectId,
    RootId,
    PaperId,
    RunId,
    ExperimentId,
    TaskId,
    ProviderId,
    ProposalId,
    EvidenceId,
    AnnotationId,
    ManuscriptId,
    DocumentId
);

/// SHA-256 of the exact original bytes, always hex in persistent formats.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Revision(pub [u8; 32]);
pub type BlockId = Revision;
impl Revision {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
    /// Hash without materializing a dataset or PDF in memory.
    pub fn reader(mut reader: impl Read) -> Result<Self> {
        let mut h = Sha256::new();
        io::copy(&mut reader, &mut h)?;
        Ok(Self(h.finalize().into()))
    }
    pub fn file(path: &Path) -> Result<Self> {
        Self::reader(File::open(path)?)
    }
}
impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}
impl FromStr for Revision {
    type Err = DeskError;
    fn from_str(s: &str) -> Result<Self> {
        let mut buf = [0; 32];
        hex::decode_to_slice(s, &mut buf).map_err(|_| {
            DeskError::Invalid(
                crate::tr!("Expected a SHA-256 source digest", "来源摘要不是 SHA-256").into(),
            )
        })?;
        Ok(Self(buf))
    }
}
impl TryFrom<String> for Revision {
    type Error = DeskError;
    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}
impl From<Revision> for String {
    fn from(r: Revision) -> String {
        r.to_string()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "PathBuf")]
pub struct RelPath(PathBuf);
impl RelPath {
    /// Reject Win32 aliases before path normalization could hide them. Physical links are checked at I/O.
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = path.to_str().ok_or_else(|| {
            DeskError::Invalid(crate::tr!("Invalid path encoding", "路径不是有效文本").into())
        })?;
        let mut normalized = PathBuf::new();
        for part in text.split(['/', '\\']) {
            let name = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            let device = matches!(
                name.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || name
                .strip_prefix("COM")
                .or_else(|| name.strip_prefix("LPT"))
                .is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                });
            if part.is_empty()
                || part.starts_with('.')
                || part.ends_with([' ', '.'])
                || device
                || part
                    .chars()
                    .any(|c| c.is_control() || "<>:\"|?*".contains(c))
            {
                return Err(DeskError::Denied(
                    crate::tr!(
                        "Use a valid, non-hidden relative path within the working directory",
                        "请使用工作目录内非隐藏、合法的相对路径"
                    )
                    .into(),
                ));
            }
            normalized.push(part);
        }
        Ok(Self(normalized))
    }
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}
impl AsRef<Path> for RelPath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}
impl TryFrom<PathBuf> for RelPath {
    type Error = DeskError;
    fn try_from(p: PathBuf) -> Result<Self> {
        Self::new(p)
    }
}
impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct FileRef {
    pub root: RootId,
    pub path: RelPath,
}
