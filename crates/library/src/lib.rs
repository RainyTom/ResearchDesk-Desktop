//! Local Markdown inventory and version-aware publication catalog. No database or UI handles.
#![forbid(unsafe_code)]

mod bibliography;
mod catalog;
mod imports;
mod match_paper;
mod metadata;
mod search;
mod vault;
mod venue;

pub use bibliography::*;
pub use catalog::*;
pub use imports::*;
pub use match_paper::*;
pub use metadata::*;
pub use search::*;
pub use vault::*;
pub use venue::*;
