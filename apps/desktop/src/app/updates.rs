//! App-wide release notifications. The HTTP worker receives no Desk, store or workspace data.
use rd_core::trf;
use rd_store::{Store, Table};
use reqwest::{StatusCode, header};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::BTreeSet,
    fmt,
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{runtime::Handle, sync::oneshot};

const LATEST_API: &str =
    "https://api.github.com/repos/RainyTom/ResearchDesk-Desktop/releases/latest";
const MAX_BODY: usize = 256 * 1024;
const DAY: u64 = 24 * 60 * 60;
const KEY: &str = "release-notifications-v1";

/// Only numeric components enter UI text, saved dismissals and release links.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(crate) struct Version([u64; 3]);

static INSTALLED: LazyLock<Version> = LazyLock::new(|| {
    Version::from_tag(concat!(
        "v",
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR"),
        ".",
        env!("CARGO_PKG_VERSION_PATCH")
    ))
    .expect("Cargo supplies canonical numeric version components")
});

impl Version {
    fn from_tag(tag: &str) -> Option<Self> {
        let mut parts = tag.strip_prefix('v')?.split('.');
        let mut version = [0; 3];
        for part in &mut version {
            let text = parts.next()?;
            if text.is_empty()
                || (text.len() > 1 && text.starts_with('0'))
                || !text.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            *part = text.parse().ok()?;
        }
        parts.next().is_none().then_some(Self(version))
    }

    pub(crate) fn newer_than_installed(self) -> bool {
        self > *INSTALLED || (self == *INSTALLED && !env!("CARGO_PKG_VERSION_PRE").is_empty())
    }

    /// Browser destination for an explicit click; never use a URL from the response.
    pub(crate) fn release_url(self) -> String {
        format!("https://github.com/RainyTom/ResearchDesk-Desktop/releases/tag/{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "v{major}.{minor}.{patch}")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) enum Outcome {
    Release(Version),
    NotFound,
    NotStable,
    RateLimited,
    Http(u16),
    Network,
    TimedOut,
    TooLarge,
    Invalid,
    Interrupted,
}

fn latest_request() -> Result<reqwest::RequestBuilder, reqwest::Error> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(10))
        .build()?;
    Ok(client
        .get(LATEST_API)
        .header(header::ACCEPT, "application/vnd.github+json")
        .header(header::USER_AGENT, "ResearchDesk-Desktop"))
}

fn http_outcome(code: StatusCode, headers: &header::HeaderMap) -> Option<Outcome> {
    match code {
        StatusCode::OK => None,
        StatusCode::NOT_FOUND => Some(Outcome::NotFound),
        StatusCode::TOO_MANY_REQUESTS => Some(Outcome::RateLimited),
        StatusCode::FORBIDDEN
            if headers.contains_key(header::RETRY_AFTER)
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|value| value.as_bytes() == b"0") =>
        {
            Some(Outcome::RateLimited)
        }
        other => Some(Outcome::Http(other.as_u16())),
    }
}

fn append_chunk(body: &mut Vec<u8>, chunk: &[u8]) -> bool {
    if chunk.len() > MAX_BODY - body.len() {
        return false;
    }
    body.extend_from_slice(chunk);
    true
}

fn decode_release(body: &[u8]) -> Outcome {
    #[derive(Deserialize)]
    struct Release<'a> {
        #[serde(borrow)]
        tag_name: Cow<'a, str>,
        draft: bool,
        prerelease: bool,
    }
    let Ok(release) = serde_json::from_slice::<Release<'_>>(body) else {
        return Outcome::Invalid;
    };
    if release.draft || release.prerelease {
        return Outcome::NotStable;
    }
    Version::from_tag(&release.tag_name).map_or(Outcome::Invalid, Outcome::Release)
}

async fn fetch_latest() -> Result<Outcome, reqwest::Error> {
    let mut response = latest_request()?.send().await?;
    if let Some(outcome) = http_outcome(response.status(), response.headers()) {
        return Ok(outcome);
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Ok(Outcome::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if !append_chunk(&mut body, &chunk) {
            return Ok(Outcome::TooLarge);
        }
    }
    Ok(decode_release(&body))
}

fn background(runtime: &Handle, ctx: &egui::Context) -> oneshot::Receiver<Outcome> {
    let (mut send, receive) = oneshot::channel();
    let ctx = ctx.clone();
    runtime.spawn(async move {
        // Dropping the receiver (opt-out or exit) drops even an in-flight HTTP future.
        tokio::select! {
            biased;
            _ = send.closed() => {},
            result = fetch_latest() => {
                let outcome = result.unwrap_or_else(|e| if e.is_timeout() { Outcome::TimedOut } else { Outcome::Network });
                if send.send(outcome).is_ok() { ctx.request_repaint(); }
            },
        }
    });
    receive
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    daily: bool,
    last_attempt: Option<u64>, // Unix seconds; reserve the slot before sending, even on failure.
    last_result: Option<Outcome>, // Last completed check, not necessarily today's.
    dismissed: BTreeSet<Version>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    Manual,
    Scheduled,
}

#[derive(Default)]
pub(crate) struct Updates {
    saved: Saved,
    flight: Option<oneshot::Receiver<Outcome>>,
    pub(crate) storage_issue: Option<String>,
}

impl Updates {
    pub(super) fn load(store: &Store) -> Self {
        match store.get::<Saved>(Table::Session, "desktop", KEY) {
            Ok(saved) => Self {
                saved: saved.unwrap_or_default(),
                ..Self::default()
            },
            Err(error) => Self {
                storage_issue: Some(trf!(
                    "Could not read update settings. Daily checks are off: {error}",
                    "未能读取更新设置，已关闭每日检查：{error}"
                )),
                ..Self::default()
            },
        }
    }

    fn save(&mut self, store: &Store) -> bool {
        self.storage_issue = store
            .put(Table::Session, "desktop", KEY, &self.saved)
            .err()
            .map(|error| {
                trf!(
                    "Update settings could not be saved and may change on restart: {error}",
                    "未能保存更新设置，重启后可能恢复先前设置：{error}"
                )
            });
        self.storage_issue.is_none()
    }

    pub(crate) fn daily(&self) -> bool {
        self.saved.daily
    }
    pub(crate) fn checking(&self) -> bool {
        self.flight.is_some()
    }
    pub(crate) fn last_check(&self) -> Option<Outcome> {
        self.saved
            .last_result
            .or(self.saved.last_attempt.map(|_| Outcome::Interrupted))
    }

    pub(super) fn set_daily(&mut self, enabled: bool, store: &Store) {
        if !enabled {
            self.flight = None;
        }
        self.saved.daily = enabled;
        if !self.save(store) {
            self.saved.daily = false;
        }
    }

    pub(super) fn notification(&self) -> Option<Version> {
        if self.saved.daily
            && let Some(Outcome::Release(v)) = self.saved.last_result
            && v.newer_than_installed()
            && !self.saved.dismissed.contains(&v)
        {
            Some(v)
        } else {
            None
        }
    }

    pub(super) fn dismiss(&mut self, version: Version, store: &Store) {
        if self.saved.dismissed.insert(version) {
            self.save(store);
        }
    }

    fn delay(&self, now: u64) -> Option<Duration> {
        self.saved.daily.then(|| {
            Duration::from_secs(
                self.saved
                    .last_attempt
                    .map_or(0, |last| DAY.saturating_sub(now.saturating_sub(last))),
            )
        })
    }

    fn advance(
        &mut self,
        check: Check,
        now: u64,
        store: &Store,
        start: impl FnOnce() -> oneshot::Receiver<Outcome>,
    ) {
        let mut changed = false;
        if let Some(flight) = &mut self.flight {
            let outcome = match flight.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(oneshot::error::TryRecvError::Closed) => Outcome::Interrupted,
            };
            self.flight = None;
            self.saved.last_result = Some(outcome);
            changed = true;
        }
        if check == Check::Scheduled {
            // After a wall-clock rollback, wait one corrected day rather than checking
            // twice or waiting until a distant, previously observed date.
            if self.daily() && self.saved.last_attempt.is_some_and(|last| last > now) {
                self.saved.last_attempt = Some(now);
                changed = true;
            }
            if self.delay(now) != Some(Duration::ZERO) {
                if changed {
                    self.save(store);
                }
                return;
            }
        }
        self.saved.last_attempt = Some(now);
        // Do not repeat unattended checks across restarts if the reservation cannot be saved.
        if self.save(store) || check == Check::Manual {
            self.flight = Some(start());
        }
    }

    /// Drive from app logic, not from the About page. A worker or the next due time wakes egui.
    pub(super) fn check(
        &mut self,
        check: Check,
        ctx: &egui::Context,
        runtime: &Handle,
        store: &Store,
    ) {
        if check == Check::Scheduled && !self.daily() && !self.checking() {
            return;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.advance(check, now, store, || background(runtime, ctx));
        if !self.checking()
            && let Some(delay) = self.delay(now)
        {
            ctx.request_repaint_after(delay);
        }
    }
}

#[cfg(test)]
mod tests;
