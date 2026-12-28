//! Native desktop composition root. The executable only owns process and window lifetime.
#![forbid(unsafe_code)]
pub mod app;
pub mod desk;
mod dispatch;
pub mod flow;
pub mod steward;
mod tabs;
pub mod ui;
