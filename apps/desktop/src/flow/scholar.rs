//! Scholarly provider accounts: OpenAlex, Semantic Scholar and Zotero Web API v3.
//!
//! Keys are dedicated API keys from each provider's account page. They are not
//! passwords, browser cookies or OAuth logins, and there is no unregistered
//! OAuth pretence. Secrets live only in `rd_platform::Credentials` (Windows
//! Credential Manager, with a clearly reported session-only fallback); this
//! module never stores a secret in the database, JSON, URLs, headers debug
//! output, logs or errors. All network calls use fixed official HTTPS origins
//! only, never follow redirects, and carry strict timeout and body-size caps.
//!
//! `local-only discovery` is the consent gate for this module: while it is on
//! (the default for a fresh profile) `connect`, `test` and `search` refuse to
//! touch the network. Nothing here runs on startup, on window open, or per
//! frame: `status` reads only cached live state. The blocking operations
//! (`connect`, `test`, `search`) must be scheduled by the caller away from
//! the UI thread (for example `tokio::task::spawn_blocking`).
//!
//! Honest capability labels: `Status::connected` means a key is configured
//! (saved), `Status::verified` means the configured key was accepted by a
//! validation request that distinguishes authentication. Zotero validates
//! distinctly via `/keys/current`; OpenAlex via the key-scoped `/rate-limit`
//! endpoint. Semantic Scholar has no distinct validation endpoint (a public
//! 200 proves nothing), so a Semantic Scholar key is saved after its probe is
//! accepted but `verified` stays `false`. A guest (no-key) search is allowed
//! only for OpenAlex and Semantic Scholar when online discovery is allowed;
//! it never marks any account verified, and a configured key that is
//! rejected never silently downgrades to guest.

mod accounts;
mod client;
mod parse;

#[cfg(test)]
mod tests;

pub(crate) use accounts::Accounts;

/// One fixed official scholarly discovery provider. No arbitrary endpoints.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Platform {
    OpenAlex,
    SemanticScholar,
    Zotero,
}

impl Platform {
    /// Every supported provider, in settings display order.
    pub const ALL: [Self; 3] = [Self::OpenAlex, Self::SemanticScholar, Self::Zotero];

    /// Short display name.
    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAlex => "OpenAlex",
            Self::SemanticScholar => "Semantic Scholar",
            Self::Zotero => "Zotero",
        }
    }

    /// API host only (no scheme, no path).
    pub fn host(self) -> &'static str {
        match self {
            Self::OpenAlex => "api.openalex.org",
            Self::SemanticScholar => "api.semanticscholar.org",
            Self::Zotero => "api.zotero.org",
        }
    }

    /// Fixed official HTTPS page where the user creates or manages the key.
    pub fn account_url(self) -> &'static str {
        match self {
            Self::OpenAlex => "https://openalex.org/settings/api",
            Self::SemanticScholar => "https://www.semanticscholar.org/product/api#api-key-form",
            Self::Zotero => "https://www.zotero.org/settings/keys",
        }
    }

    /// Fixed HTTPS origin used for every request and as the credential
    /// endpoint purpose. Requests are built only under this origin.
    pub(crate) fn origin(self) -> &'static str {
        match self {
            Self::OpenAlex => "https://api.openalex.org",
            Self::SemanticScholar => "https://api.semanticscholar.org",
            Self::Zotero => "https://api.zotero.org",
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::OpenAlex => 0,
            Self::SemanticScholar => 1,
            Self::Zotero => 2,
        }
    }
}

/// Cached, secret-free account state for one provider.
///
/// `connected` means a key is configured; it does not claim the key is valid.
/// `verified` means the configured key was accepted by that provider's
/// distinct validation request during this app session (Semantic Scholar
/// never reports `verified`; see the module docs). `session_only` means the
/// key exists only in this process's memory because the Windows credential
/// store was unavailable when it was saved. `account` is a non-secret
/// display handle (Zotero username or user ID) when the provider reports one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Status {
    pub connected: bool,
    pub verified: bool,
    pub session_only: bool,
    pub account: Option<String>,
}
