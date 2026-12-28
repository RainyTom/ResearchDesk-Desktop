#![forbid(unsafe_code)]
//! Build-time packaging and deterministic acceptance fixtures; no desktop dependency.

use std::path::Path;

mod archive;
mod licenses;

/// Pinned runtime acquisition, constrained extraction and digest verification.
pub mod assets;
/// Release packaging for Windows x64.
pub mod bundle;
/// Synthetic assets shared by the reader, writing and desktop integration tests.
pub mod fixtures;

/// Returns the absolute workspace root, independent of the caller's working directory.
pub fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is a direct child of the workspace")
}
