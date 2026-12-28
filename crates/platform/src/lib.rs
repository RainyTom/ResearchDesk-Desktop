//! Windows I/O, credentials and single-use capabilities for ResearchDesk.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod agents;
mod credentials;
mod files;
mod gate;
mod handoff;
mod harness_session;
pub mod ides;
mod paths;
mod process;
mod publication;
mod runtime;
pub mod study_tools;
pub mod terminal;

pub use credentials::Credentials;
pub use files::WriteJournal;
pub use gate::{CallPermit, Gate, Permit};
pub use handoff::{
    normalize_open_extension, ExplorerItem, ExplorerPlan, OpenAdapter, OpenApp, ToolLaunch,
    ToolPlan, ToolTarget,
};
pub use harness_session::{HarnessConsole, HarnessSession};
pub use paths::{open_local_file, validate_local_dir, RootKind, Roots};
pub use process::{spawn_approved, spawn_checked, ProcessEvent};
pub use publication::backup_path;
pub use runtime::{
    verified_pdfium, verified_pdfium_in, InferenceDevice, ManagedChild, ManagedLaunch,
};
