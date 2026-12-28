//! Explicit, versioned model routing and permit-bound, non-streaming inference.
#![forbid(unsafe_code)]

pub mod anthropic;
pub mod catalog;
mod client;
mod managed;
pub mod openai;
mod route;

pub use catalog::Weights;
pub use client::{headers, parse_models, prepare_translation, translation_request, Gateway};
pub use managed::{ActiveModel, PendingStart};
pub use rd_core::{ProviderKind, Purpose};
pub use route::{Assignments, ModelRoute, Provider, Registry};
