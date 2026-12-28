//! Project-scoped research turns, inert model suggestions and Markdown change plans.
#![forbid(unsafe_code)]

mod actions;
mod context;
mod notes;
mod orchestrator;
mod provenance;

pub use actions::{Action, Answer, ExperimentDraft, parse_reply, replacement};
pub use context::{
    Context, EXPERIMENT_GUIDE, Item, Material, Origin, TRAJECTORY_GUIDE, build_context,
    disclosed_excerpt, model_request, protect_secrets,
};
pub use notes::{
    Community, NoteInput, NoteKind, ReportFields, chapter_change, draft_note, project_links,
    replace_selection,
};
pub use orchestrator::{Goal, NextStep, ResearchEvent, ResearchTask, Stage, TaskState, advance};
pub use provenance::validate_markers;
