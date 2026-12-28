//! Transport-neutral model choices. Credentials never live in these serializable values.
use crate::{BlockId, ProviderId, Revision};
use serde::{Deserialize, Serialize};

mod metrics;
mod output;
pub use metrics::{ContextParts, LimitUnit, RateWindow, TurnMetrics};
pub use output::OutputDetails;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    ManagedGguf,
    LocalEndpoint,
    OpenAiChat,
    AnthropicMessages,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum Purpose {
    Translate,
    Notes,
    Research,
    Code,
    Writing,
}

/// An explicit per-model preference. Default omits the option; Off explicitly disables reasoning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    #[default]
    Default,
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
}

impl ReasoningEffort {
    /// Display name for the selector and frozen review.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => crate::tr!("Default", "默认"),
            Self::Off => crate::tr!("Off", "关闭"),
            Self::Minimal => crate::tr!("Minimal", "极低"),
            Self::Low => crate::tr!("Low", "低"),
            Self::Medium => crate::tr!("Medium", "中"),
            Self::High => crate::tr!("High", "高"),
            Self::XHigh => crate::tr!("Extra high", "极高"),
            Self::Max => crate::tr!("Max", "最高"),
            Self::Ultra => crate::tr!("Ultra", "超高"),
        }
    }

    /// Exact wire value; never fill a provider default on the user's behalf.
    pub fn wire(self) -> Option<&'static str> {
        Some(match self {
            Self::Default => return None,
            Self::Off => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
        })
    }

    /// Only documented Chat Completions destinations; a matching ID on a proxy is insufficient.
    pub fn chat_levels(kind: ProviderKind, url: &str, model: &str) -> &'static [Self] {
        use ReasoningEffort::*;
        if kind != ProviderKind::OpenAiChat {
            return &[Default];
        }
        // https://developers.openai.com/api/docs/guides/reasoning#reasoning-effort
        // https://api-docs.deepseek.com/guides/thinking_mode
        match (url, model) {
            ("https://api.openai.com/v1", "gpt-5.2" | "gpt-5.4" | "gpt-5.5") => {
                &[Default, Off, Low, Medium, High, XHigh]
            }
            (
                "https://api.openai.com/v1",
                "gpt-6-astra" | "gpt-6.1-sol" | "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.3-astra",
            ) => &[Default, Low, Medium, High, XHigh],
            ("https://api.openai.com/v1", "o1" | "o3" | "o3-mini" | "o4-mini") => {
                &[Default, Low, Medium, High]
            }
            ("https://api.openai.com/v1", "gpt-5" | "gpt-5-mini" | "gpt-5-nano") => {
                &[Default, Minimal, Low, Medium, High]
            }
            (
                "https://api.deepseek.com" | "https://api.deepseek.com/v1",
                "deepseek-flash" | "deepseek-v4-pro",
            ) => &[Default, Low, High, Max],
            _ => &[Default],
        }
    }

    /// Preserve existing labels when no override was requested.
    pub fn annotate(self, mut label: String) -> String {
        if self != Self::Default {
            label.push_str(crate::tr!(" · Reasoning: ", " · 推理："));
            label.push_str(self.label());
        }
        label
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RouteSnapshot {
    pub provider_id: ProviderId,
    pub kind: ProviderKind,
    pub base_url: String,
    pub revision: u64,
    pub model_id: String,
    pub weights: Option<Revision>,
    pub workspace: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRequest {
    pub id: BlockId,
    pub text: String,
    pub protected_spans: Vec<String>,
    pub target_language: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelReply {
    pub text: String,
    pub usage: Option<Usage>,
    /// Model identifier returned by the inference service, distinct from a requested alias.
    #[serde(default)]
    pub reported_model: Option<String>,
    /// Display only. Never part of a saved reply, history turn or follow-up request.
    #[serde(skip)]
    pub details: OutputDetails,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}
