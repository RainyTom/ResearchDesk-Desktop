use keyring_core::{api::CredentialStoreApi, Entry, Error};
use rd_core::{DeskError, ProviderId, Result, Revision};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use windows_native_keyring_store::Store;

/// Serializes access across clones. Only unavailable native writes use session memory.
#[derive(Clone, Default)]
pub struct Credentials {
    session: Arc<Mutex<HashMap<String, Option<String>>>>,
}

fn target(id: ProviderId, endpoint: &str) -> String {
    format!("ResearchDesk/{id}/{}", Revision::of(endpoint.as_bytes()))
}

fn entry(id: ProviderId, name: &str) -> keyring_core::Result<Entry> {
    let modifiers = HashMap::from([("target", name), ("persistence", "Local")]);
    Store::new()?.build("ResearchDesk", &id.to_string(), Some(&modifiers))
}

fn unavailable() -> DeskError {
    // Keyring errors can include raw credential bytes. Never format the underlying error.
    DeskError::Unavailable(rd_core::tr!("Windows Credential Manager is unavailable. Check your sign-in session or enter the key again.", "Windows 凭据管理器不可用，请检查登录会话或重新输入密钥").into())
}

impl Credentials {
    /// Read only the selected provider's credential at this exact endpoint.
    pub fn get(&self, id: ProviderId, endpoint: &str) -> Result<Option<String>> {
        let name = target(id, endpoint);
        let session = self.session.lock().map_err(|_| unavailable())?;
        if let Some(secret) = session.get(&name) {
            return Ok(secret.clone());
        }
        match entry(id, &name).and_then(|e| e.get_password()) {
            Ok(secret) => Ok(Some(secret)),
            Err(Error::NoEntry) => Ok(None),
            Err(_) => Err(unavailable()),
        }
    }

    /// Store a local (non-roaming) credential. Call `session_only` to display fallback status.
    pub fn set(&self, id: ProviderId, endpoint: &str, secret: &str) -> Result<()> {
        if endpoint.trim().is_empty()
            || secret.trim().is_empty()
            || secret.contains(['\0', '\r', '\n'])
        {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Enter a valid service URL and a single-line key.",
                    "请填写有效的服务地址和单行密钥"
                )
                .into(),
            ));
        }
        let name = target(id, endpoint);
        let mut session = self.session.lock().map_err(|_| unavailable())?;
        match entry(id, &name).and_then(|e| e.set_password(secret)) {
            Ok(()) => {
                session.remove(&name);
            }
            Err(Error::NoStorageAccess(_) | Error::PlatformFailure(_)) => {
                session.insert(name, Some(secret.to_owned()));
            }
            Err(Error::TooLong(_, _) | Error::Invalid(_, _)) => {
                return Err(DeskError::Invalid(
                    rd_core::tr!(
                        "The key is too long or invalid. Check it and try again.",
                        "密钥过长或格式无效，请检查后重新输入"
                    )
                    .into(),
                ));
            }
            Err(_) => return Err(unavailable()),
        }
        Ok(())
    }

    /// True if a key is usable only until the last clone is dropped.
    pub fn session_only(&self, id: ProviderId, endpoint: &str) -> bool {
        let name = target(id, endpoint);
        self.session
            .lock()
            .is_ok_and(|session| session.get(&name).is_some_and(Option::is_some))
    }

    /// Remove only this endpoint's key. A failed native deletion never reports persistent success.
    pub fn remove(&self, id: ProviderId, endpoint: &str) -> Result<()> {
        let name = target(id, endpoint);
        let mut session = self.session.lock().map_err(|_| unavailable())?;
        match entry(id, &name).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(Error::NoEntry) => {
                session.remove(&name);
                Ok(())
            }
            Err(_) => {
                // Suppress any stale OS value for this session even if the OS cannot remove it.
                session.insert(name, None);
                Err(DeskError::Unavailable(
                    rd_core::tr!("Session key cleared. Check Windows Credential Manager to confirm removal of the saved credential.", "会话密钥已清除，但无法确认系统凭据已移除，请检查 Windows 凭据管理器").into(),
                ))
            }
        }
    }
}
