//! Account state for scholarly providers: cached status, consent gate,
//! credential commit/rotation and generation-guarded blocking operations.
//!
//! Persistence split is strict: secrets live only in
//! `rd_platform::Credentials`; the store keeps only the non-secret profile
//! record (local-only consent, whether a keyring-saved key exists, the Zotero
//! display handle and user ID). `verified` is live-session state and is never
//! persisted, so a restart never resurrects a stale "verified" claim.

use super::{Platform, Status, client};
use rd_core::{DeskError, ProviderId, Result, Revision, tr, trf};
use rd_platform::Credentials;
use rd_store::Table;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PREFS_SCOPE: &str = "desktop";
const PREFS_KEY: &str = "scholar-accounts-v1";

/// Non-secret persisted record. `saved` is true only when the key reached
/// the Windows credential store (a session-only key is not "saved" across
/// restarts). No secret, ever.
#[derive(Clone, Default, Deserialize, Serialize)]
struct PlatformPrefs {
    #[serde(default)]
    saved: bool,
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
}

fn default_local_only() -> bool {
    true
}

#[derive(Clone, Deserialize, Serialize)]
struct Prefs {
    #[serde(default = "default_local_only")]
    local_only: bool,
    #[serde(default)]
    platforms: [PlatformPrefs; 3],
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            local_only: true,
            platforms: Default::default(),
        }
    }
}

/// Live per-provider state. Identity fields mirror the persisted non-secret
/// record; `verified`/`session_only` are session facts.
#[derive(Clone, Default)]
struct Live {
    configured: bool,
    verified: bool,
    session_only: bool,
    account: Option<String>,
    user_id: Option<String>,
}

impl Live {
    fn status(&self) -> Status {
        Status {
            connected: self.configured,
            verified: self.verified,
            session_only: self.session_only,
            account: self.account.clone(),
        }
    }
}

struct State {
    local_only: bool,
    live: [Live; 3],
    prefs: [PlatformPrefs; 3],
}

struct Inner {
    store: rd_store::Store,
    credentials: Credentials,
    generation: AtomicU64,
    state: Mutex<State>,
    /// Serializes every credential/consent mutation (connect commit,
    /// disconnect removal, local-only change) at the backend, regardless of
    /// caller discipline. Probes never take it; they recheck `generation`.
    /// Lock order is always mutation → state, and neither lock is held
    /// across network I/O (the state lock is never held across OS I/O).
    mutation: Mutex<()>,
}

/// Scholarly provider accounts bound to one store profile. Clones share the
/// same live state, generation counter and credential session fallback.
///
/// `new` performs no network access and no key lookup; it loads only the
/// non-secret profile record and is safe when that record is missing or
/// unreadable (defaults: local-only on, nothing connected). `status`,
/// `local_only` and `revision` read only cached memory and are safe to call
/// per frame. `connect`, `test` and `search` block on the credential store
/// and/or network and must be scheduled off the UI thread; each is an
/// explicit user action and each refuses to run while local-only discovery
/// is on.
#[derive(Clone)]
pub(crate) struct Accounts {
    inner: Arc<Inner>,
}

/// Stable per-profile + origin credential purpose: the same data directory
/// always derives the same purpose for a provider, a different profile
/// never does. The purpose itself is not secret.
fn derive_provider_id(store_root: &Path, platform: Platform) -> ProviderId {
    let mut seed = store_root.to_string_lossy().into_owned().into_bytes();
    seed.extend_from_slice(platform.host().as_bytes());
    let digest = Revision::of(&seed);
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest.0[..16]);
    ProviderId(Uuid::from_bytes(bytes))
}

/// Detached copy of the non-secret profile record, built under the state
/// lock so the caller can persist it after releasing that lock.
fn prefs_snapshot(state: &State) -> Prefs {
    Prefs {
        local_only: state.local_only,
        platforms: state.prefs.clone(),
    }
}

impl Accounts {
    /// Load cached account state from the store profile. No network, no key
    /// lookup, no panic on a missing or corrupt record.
    pub fn new(store: &rd_store::Store) -> Self {
        let prefs: Prefs = store
            .get::<Prefs>(Table::Session, PREFS_SCOPE, PREFS_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        let live = std::array::from_fn(|index| Live {
            configured: prefs.platforms[index].saved,
            verified: false,
            session_only: false,
            account: prefs.platforms[index].account.clone(),
            user_id: prefs.platforms[index].user_id.clone(),
        });
        Self {
            inner: Arc::new(Inner {
                store: store.clone(),
                credentials: Credentials::default(),
                generation: AtomicU64::new(0),
                mutation: Mutex::new(()),
                state: Mutex::new(State {
                    local_only: prefs.local_only,
                    live,
                    prefs: prefs.platforms,
                }),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .expect("scholar accounts lock poisoned")
    }

    fn provider_id(&self, platform: Platform) -> ProviderId {
        derive_provider_id(self.inner.store.root(), platform)
    }

    fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    fn bump(&self) {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn check_current(&self, generation: u64) -> Result<()> {
        if self.generation() == generation {
            Ok(())
        } else {
            Err(DeskError::Cancelled)
        }
    }

    fn mutation_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.inner
            .mutation
            .lock()
            .expect("scholar accounts mutation lock poisoned")
    }

    /// Best-effort write of a non-secret profile snapshot. Callers build the
    /// snapshot under the state lock and call this after releasing it, so no
    /// lock is held across the database write. A failed write never fakes a
    /// connection change and never loses a saved key (the credential store
    /// is the secret's home).
    fn persist(&self, prefs: &Prefs) {
        let _ = self
            .inner
            .store
            .put(Table::Session, PREFS_SCOPE, PREFS_KEY, prefs);
    }

    /// Whether online discovery is not consented. Default for a fresh
    /// profile is `true` (local-only): no provider network traffic at all.
    pub fn local_only(&self) -> bool {
        self.lock().local_only
    }

    /// Set the local-only consent gate. Persisted before the live value
    /// changes; setting the current value is a no-op. A real change bumps
    /// `revision`, invalidating any in-flight operation.
    pub fn set_local_only(&self, value: bool) -> Result<()> {
        // Serialized with credential commits/removals at the backend.
        let _guard = self.mutation_guard();
        let prefs = {
            let state = self.lock();
            if state.local_only == value {
                return Ok(());
            }
            Prefs {
                local_only: value,
                platforms: state.prefs.clone(),
            }
        };
        // Persisted before the live value changes; no lock held across I/O.
        self.inner
            .store
            .put(Table::Session, PREFS_SCOPE, PREFS_KEY, &prefs)?;
        self.lock().local_only = value;
        self.bump();
        Ok(())
    }

    /// Monotonic counter that changes only on real credential or consent
    /// changes: a `set_local_only` value change, a successful `connect`
    /// commit, and `disconnect`. Probe operations (`test`, `search`) never
    /// bump it — not on success, not on rejection, not when they discover a
    /// saved key has vanished — so a frontend can capture the revision
    /// before spawning a probe and apply that probe's own outcome on
    /// receipt, while a mismatch still means an unrelated consent or
    /// credential change happened during flight and the receipt must be
    /// dropped. `verified`/`session_only` flips therefore do not move this
    /// counter; read `status` for those.
    pub fn revision(&self) -> u64 {
        self.generation()
    }

    /// Cached secret-free status. No disk or key reads; safe per frame.
    pub fn status(&self, platform: Platform) -> Status {
        self.lock().live[platform.index()].status()
    }

    fn require_online(&self, platform: Platform) -> Result<()> {
        let _ = platform;
        if self.local_only() {
            return Err(DeskError::Denied(
                tr!(
                    "Local-only discovery is on, so no provider request was sent. Turn it off in Settings > Data providers to allow this request.",
                    "仅本地发现已开启，未发送任何服务请求；如需此请求，请在设置 > 数据服务中关闭该开关"
                )
                .into(),
            ));
        }
        Ok(())
    }

    /// A saved key was rejected: it stays configured but is no longer
    /// verified. Deliberately does not bump `revision`: rejection is this
    /// probe's own outcome, which the caller must be able to apply.
    fn mark_rejected(&self, platform: Platform) {
        self.lock().live[platform.index()].verified = false;
    }

    /// Forget a provider locally: live state and the persisted non-secret
    /// record are cleared. Does not bump `revision`; `disconnect` bumps
    /// explicitly, while probe-side discovery (a saved key that vanished)
    /// must not invalidate its own receipt.
    fn clear_saved(&self, platform: Platform) {
        let prefs = {
            let mut state = self.lock();
            let index = platform.index();
            state.live[index] = Live::default();
            state.prefs[index] = PlatformPrefs::default();
            prefs_snapshot(&state)
        };
        self.persist(&prefs);
    }

    /// Read the saved key for an explicit operation. A profile that believes
    /// a key is saved but whose store returns none clears the stale flag and
    /// errors; callers never fall through to guest mode from here.
    fn saved_secret(&self, platform: Platform) -> Result<String> {
        let id = self.provider_id(platform);
        let stored = self.inner.credentials.get(id, platform.origin())?;
        match stored {
            Some(secret) if !secret.trim().is_empty() => Ok(secret),
            _ => {
                self.clear_saved(platform);
                Err(DeskError::Missing(
                    tr!(
                        "The saved key for this provider is no longer available. Paste it again to reconnect.",
                        "此服务的已保存密钥不可用，请重新粘贴以连接"
                    )
                    .into(),
                ))
            }
        }
    }

    /// Verify `secret` against the provider's fixed test endpoint and, only
    /// on acceptance, save it to the Windows credential store (or the
    /// clearly reported session-only fallback). An invalid or rejected key
    /// is never persisted. The commit is serialized at the backend against
    /// `disconnect`/`set_local_only` and rechecks generation immediately
    /// before mutating the credential store; a superseded commit aborts as
    /// `Cancelled` with nothing persisted and no retry. Updates live state
    /// and bumps `revision`.
    ///
    /// The validation request is sent to the provider's fixed origin with
    /// the candidate key in its documented header and no user material;
    /// Settings discloses this before the user clicks. Semantic Scholar
    /// acceptance proves only that the key was not rejected (its public
    /// endpoints answer guests too), so the returned status keeps
    /// `verified: false` for that provider.
    pub fn connect(&self, platform: Platform, secret: String) -> Result<Status> {
        let secret = validate_secret(&secret)?;
        self.require_online(platform)?;
        let generation = self.generation();
        let client = client::blocking_client()?;
        let probe = client::validate(&client, platform, &secret)?;
        // Serialize the commit at the backend and recheck generation
        // immediately before mutating any credential store: a disconnect or
        // consent change that landed during validation (even via a caller
        // bug that skipped UI disabling) aborts the commit with nothing
        // persisted. No retry follows a Cancelled outcome.
        let _guard = self.mutation_guard();
        self.check_current(generation)?;
        self.require_online(platform)?;
        let id = self.provider_id(platform);
        let origin = platform.origin();
        self.inner.credentials.set(id, origin, &secret)?;
        let session_only = self.inner.credentials.session_only(id, origin);
        // Past this point the credential is committed under the mutation
        // lock, so no disconnect can interleave; live state converges to it.
        let (status, prefs) = {
            let mut state = self.lock();
            let index = platform.index();
            state.live[index] = Live {
                configured: true,
                verified: probe.verified,
                session_only,
                account: probe.account.clone(),
                user_id: probe.user_id.clone(),
            };
            state.prefs[index] = PlatformPrefs {
                saved: !session_only,
                account: if session_only { None } else { probe.account },
                user_id: if session_only { None } else { probe.user_id },
            };
            (state.live[index].status(), prefs_snapshot(&state))
        };
        self.persist(&prefs);
        self.bump();
        Ok(status)
    }

    /// Re-validate the saved key for `platform`. With no key saved this is
    /// an error, never a guest probe dressed up as account verification. A
    /// rejected key keeps `connected` but loses `verified`; a key the store
    /// can no longer supply clears the stale configured flag. Semantic
    /// Scholar success still reports `verified: false`.
    ///
    /// This is a pure probe: it may update `verified`, `session_only`,
    /// `account` and (only in the vanished-key case) `connected`, but it
    /// never bumps `revision` — see `revision()`. If consent or the
    /// credential set changes during flight it returns `Cancelled` instead
    /// of a status derived from the superseded key.
    pub fn test(&self, platform: Platform) -> Result<Status> {
        self.require_online(platform)?;
        if !self.status(platform).connected {
            let name = platform.name();
            return Err(DeskError::Missing(trf!(
                "No key is saved for {name}. Paste a key and choose Verify & connect first.",
                "{name} 尚未保存密钥，请先粘贴密钥并选择验证并连接"
            )));
        }
        let generation = self.generation();
        let secret = self.saved_secret(platform)?;
        // Final authority recheck immediately before the send: consent,
        // generation and the secret just read must still be current.
        self.require_online(platform)?;
        self.check_current(generation)?;
        let client = client::blocking_client()?;
        let probe = match client::validate(&client, platform, &secret) {
            Ok(probe) => probe,
            Err(error) => {
                if matches!(error, DeskError::Denied(_)) {
                    self.mark_rejected(platform);
                }
                return Err(error);
            }
        };
        self.check_current(generation)?;
        let id = self.provider_id(platform);
        let session_only = self.inner.credentials.session_only(id, platform.origin());
        let (status, prefs) = {
            let mut state = self.lock();
            let index = platform.index();
            let live = &mut state.live[index];
            live.verified = probe.verified;
            live.session_only = session_only;
            if probe.account.is_some() {
                live.account = probe.account.clone();
            }
            if probe.user_id.is_some() {
                live.user_id = probe.user_id.clone();
            }
            if !session_only {
                state.prefs[index].saved = true;
                if state.prefs[index].account.is_none() {
                    state.prefs[index].account = probe.account.clone();
                }
                if state.prefs[index].user_id.is_none() {
                    state.prefs[index].user_id = probe.user_id.clone();
                }
            }
            (state.live[index].status(), prefs_snapshot(&state))
        };
        self.persist(&prefs);
        // No bump: `test` is a probe. Its outcome (including a `verified`
        // flip in either direction) must stay applicable by a frontend that
        // captured `revision` before spawning it. See `revision()`.
        Ok(status)
    }

    /// Remove the locally saved key for `platform`. The caller confirms with
    /// the user first; this deletes only the local credential copy and never
    /// touches the provider account. Live state is cleared even if the OS
    /// store cannot confirm deletion; that failure is still returned. A real
    /// credential change, so this bumps `revision`.
    pub fn disconnect(&self, platform: Platform) -> Result<()> {
        // The sole revocation authority: serialized against connect commits
        // at the backend. After this returns, any in-flight probe/search
        // either observes the bumped generation / vanished secret at its
        // final recheck and aborts without sending, or has already sent.
        // Callers must not retry a Cancelled outcome without a fresh
        // explicit user action.
        let _guard = self.mutation_guard();
        let id = self.provider_id(platform);
        let result = self.inner.credentials.remove(id, platform.origin());
        self.clear_saved(platform);
        self.bump();
        result
    }

    /// One explicit metadata search against `platform`.
    ///
    /// Key resolution is exact: a configured key that the credential store
    /// can no longer supply is an error (the stale flag is cleared), never a
    /// silent guest downgrade; a key the provider rejects likewise errors
    /// with no retry and no downgrade. With no configured key, OpenAlex and
    /// Semantic Scholar may run as guests (only reachable with local-only
    /// off); Zotero always requires a connected key. Results are capped at
    /// 20 and carry no PDF digest. If consent, the connection set or the
    /// cancellation token changes mid-flight, the result is discarded as
    /// `Cancelled`.
    pub fn search(
        &self,
        platform: Platform,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<rd_library::Candidate>> {
        let query = validate_query(query)?;
        let limit = clamp_limit(limit)?;
        self.require_online(platform)?;
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        let generation = self.generation();
        let configured = self.status(platform).connected;
        let secret: Option<String> = if configured {
            Some(self.saved_secret(platform)?)
        } else {
            None
        };
        if platform == Platform::Zotero && secret.is_none() {
            return Err(DeskError::Missing(
                tr!(
                    "Connect Zotero in Settings > Data providers to search your own library.",
                    "请在设置 > 数据服务中连接 Zotero 后再搜索自己的文献库"
                )
                .into(),
            ));
        }
        // Zotero scope is the owned top-level library only. The user ID
        // comes from validated state; if a restored profile somehow lacks
        // it, re-probe /keys/current with the saved key first.
        let mut zotero_user_id: Option<String> = None;
        if platform == Platform::Zotero {
            zotero_user_id = self.lock().live[platform.index()].user_id.clone();
            if zotero_user_id.is_none() {
                let secret_ref = secret.as_deref().unwrap_or_default();
                let client = client::blocking_client()?;
                let probe = client::validate(&client, platform, secret_ref)?;
                self.check_current(generation)?;
                zotero_user_id = probe.user_id.clone();
                let prefs = {
                    let mut state = self.lock();
                    let index = platform.index();
                    state.live[index].user_id = probe.user_id.clone();
                    state.live[index].verified = probe.verified;
                    if probe.account.is_some() {
                        state.live[index].account = probe.account.clone();
                    }
                    state.prefs[index].user_id = probe.user_id.clone();
                    if state.prefs[index].account.is_none() {
                        state.prefs[index].account = probe.account.clone();
                    }
                    prefs_snapshot(&state)
                };
                self.persist(&prefs);
            }
        }
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        // Final authority recheck immediately before the actual send —
        // this closes the window for a request enqueued before a
        // revocation (disconnect), a consent change, or a key rotation:
        // consent and generation must still match, and a configured key
        // must still be the exact secret read at the start. A vanished
        // secret invalidates the stale configured flag instead of sending;
        // a rotated one aborts as Cancelled. Nothing is sent after this
        // point on any of these failures, and nothing retries.
        self.require_online(platform)?;
        self.check_current(generation)?;
        if configured {
            let id = self.provider_id(platform);
            let fresh = self.inner.credentials.get(id, platform.origin())?;
            match fresh {
                Some(fresh) if secret.as_deref() == Some(fresh.as_str()) => {}
                Some(_) => return Err(DeskError::Cancelled),
                None => {
                    self.clear_saved(platform);
                    return Err(DeskError::Missing(
                        tr!(
                            "The saved key for this provider is no longer available. Paste it again to reconnect.",
                            "此服务的已保存密钥不可用，请重新粘贴以连接"
                        )
                        .into(),
                    ));
                }
            }
        }
        let client = client::blocking_client()?;
        let found = match client::search(
            &client,
            platform,
            &query,
            limit,
            secret.as_deref(),
            zotero_user_id.as_deref(),
        ) {
            Ok(found) => found,
            Err(error) => {
                if configured && matches!(error, DeskError::Denied(_)) {
                    self.mark_rejected(platform);
                }
                return Err(error);
            }
        };
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        self.check_current(generation)?;
        Ok(found)
    }
}

fn validate_secret(secret: &str) -> Result<String> {
    let secret = secret.trim();
    if secret.is_empty()
        || secret.len() > 4096
        || secret.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(DeskError::Invalid(
            tr!(
                "Paste a single-line API key from the provider account page.",
                "请粘贴服务账户页面中的单行 API 密钥"
            )
            .into(),
        ));
    }
    Ok(secret.to_owned())
}

fn validate_query(query: &str) -> Result<String> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 512 || query.chars().any(char::is_control) {
        return Err(DeskError::Invalid(
            tr!(
                "Enter brief search terms without control characters.",
                "请输入简短检索词，不要含控制字符"
            )
            .into(),
        ));
    }
    Ok(query.to_owned())
}

fn clamp_limit(limit: usize) -> Result<usize> {
    if limit == 0 {
        return Err(DeskError::Invalid(
            tr!("Choose at least one result.", "请选择至少一条结果").into(),
        ));
    }
    Ok(limit.min(super::client::MAX_RESULTS))
}
