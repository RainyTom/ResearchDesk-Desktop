//! Manuscript originals, portable citations, local projection and approved typesetting.
#![forbid(unsafe_code)]

mod assets;
mod build;
mod manuscript;
mod markers;
mod preview;
mod projection;

pub use build::CompiledPdf;
pub use manuscript::{insert_citation, new_document, Manuscript, Mode};
pub use markers::{
    bind, evidence_paragraph, marker_line, portable, scan_markers, Candidate, Marker, MarkerScan,
};
pub use preview::{outline, preview_document, PreviewBlock, PreviewKind};
pub use projection::{project_manuscript, BuildInput, Issue, Reference, Revisions};
