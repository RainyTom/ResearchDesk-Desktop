//! Per-delivery measurements. Never serialize these into a request or saved history.
use std::fmt;

/// One completed turn. Input includes cached reads and writes; missing is not zero.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TurnMetrics {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    /// Reported context occupancy in tokens, never an input-plus-output estimate.
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub decode_ms: Option<u64>,
    pub plan: Option<&'static str>,
    pub limits: Vec<RateWindow>,
    pub composition: ContextParts,
    reported: Option<String>,
}

impl fmt::Debug for TurnMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnMetrics").finish_non_exhaustive()
    }
}

impl TurnMetrics {
    /// Borrow the public identifier, never the endpoint, launch alias or account.
    pub fn reported(&self) -> Option<&str> {
        self.reported.as_deref()
    }

    /// Replace the display ID. Invalid input clears rather than retaining a stale model.
    pub fn set_reported(&mut self, id: &str) {
        self.reported = (!id.contains(':') && public_id(id)).then(|| id.to_owned());
    }

    /// Remove an echoed identifier without losing the independent measurements.
    pub fn clear_reported(&mut self) {
        self.reported = None;
    }

    /// Accept only a protocol plan field and retain only its canonical local spelling.
    pub fn set_plan(&mut self, name: &str) {
        self.plan = [
            "free",
            "plus",
            "pro",
            "pro_lite",
            "team",
            "business",
            "edu",
            "enterprise",
            "go",
            "max",
        ]
        .into_iter()
        .find(|plan| name.eq_ignore_ascii_case(plan));
    }

    /// Output tokens per second. True denotes decoder time, false end-to-end latency.
    pub fn rate(&self) -> Option<(f64, bool)> {
        let decode = self.decode_ms.filter(|&ms| ms > 0);
        let ms = decode.or(self.elapsed_ms).filter(|&ms| ms > 0)?;
        Some((self.output? as f64 * 1000.0 / ms as f64, decode.is_some()))
    }

    /// Fraction of all input tokens read from cache, or unknown for inconsistent counts.
    pub fn cache_ratio(&self) -> Option<f64> {
        let (read, total) = (self.cache_read?, self.input?);
        (total > 0 && read <= total).then(|| read as f64 / total as f64)
    }
}

impl super::ModelReply {
    /// Preserve a public version-tagged identity for history, not the status strip.
    /// The caller must check the original wire ID against any route and credential.
    pub fn set_reported_model(&mut self, id: &str) {
        // Exclude drive-relative paths and multiple tags.
        let tag = id.split_once(':');
        let allowed = tag.is_none_or(|(base, tag)| base.len() > 1 && !tag.contains(':'));
        self.reported_model = (allowed && public_id(id)).then(|| id.to_owned());
        self.details.metrics_mut().reported = self
            .reported_model
            .as_ref()
            .filter(|_| tag.is_none())
            .cloned();
    }
}

// Deliberately narrower than routing IDs: no paths, opaque keys, account names or URLs.
// The transport also checks the actual credential and launch alias before publishing.
fn public_id(id: &str) -> bool {
    if id.len() > 96 || !id.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return false;
    }
    id.split(['-', '_', '.', ':']).all(|part| {
        !part.is_empty()
            && part.len() <= 16
            && part.bytes().all(|b| b.is_ascii_alphanumeric())
            && ![
                "rd",
                "sk",
                "key",
                "apikey",
                "bearer",
                "token",
                "password",
                "secret",
                "credential",
                "ghp",
                "gho",
                "ghs",
                "ghu",
                "ghr",
                "pat",
                "hf",
                "xoxb",
                "xoxp",
            ]
            .iter()
            .any(|blocked| part.eq_ignore_ascii_case(blocked))
            && !["eyJ", "AKIA", "ASIA", "AIza"]
                .iter()
                .any(|prefix| part.starts_with(prefix))
    })
}

/// Unit shared by the remaining and maximum allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitUnit {
    Percent,
    Requests,
    Tokens,
    InputTokens,
    OutputTokens,
}

/// Provider-reported allowance. Reset is an absolute Unix timestamp in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateWindow {
    pub unit: LimitUnit,
    pub remaining: u64,
    pub limit: u64,
    pub minutes: Option<u32>,
    pub resets_at: Option<u64>,
}

/// Relative text weights for the approved input, not measured token counts.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ContextParts {
    pub system: u64,
    pub guidance: u64,
    pub history_user: u64,
    pub history_assistant: u64,
    pub question: u64,
    pub sources: u64,
    pub other: u64,
}
