//! Local memory: user preferences learned from explicit choices, stored
//! either in the built-in SQLite profile or in an external Qdrant
//! collection (OMP-style choice). Nothing is inferred from paper content;
//! only the four preference kinds below are ever recorded.
use super::reader::Mode;
use rd_core::{DeskError, Result};
use rd_library::RetrievalMode;
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::Duration;

/// Which memory backend the user selected in Settings > Privacy & data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MemoryKind {
    Off,
    #[default]
    Builtin,
    External,
}

/// Persisted backend choice plus external endpoint settings. The API key is
/// deliberately not persisted here; it lives only in session memory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MemoryBackend {
    #[serde(default)]
    pub kind: MemoryKind,
    #[serde(default = "default_endpoint")]
    pub endpoint: String,
    #[serde(default = "default_collection")]
    pub collection: String,
}

fn default_endpoint() -> String {
    "http://127.0.0.1:6333".into()
}

fn default_collection() -> String {
    "researchdesk-memory".into()
}

impl Default for MemoryBackend {
    fn default() -> Self {
        Self {
            kind: MemoryKind::Builtin,
            endpoint: default_endpoint(),
            collection: default_collection(),
        }
    }
}

/// Preferences learned from explicit user choices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LocalMemory {
    pub last_template: Option<String>,
    pub excerpt_limit: Option<usize>,
    pub retrieval: Option<String>,
    pub reader_mode: Option<String>,
    /// Reserved for future keyword learning; kept empty today so stored
    /// shapes stay forward compatible.
    pub keywords: BTreeMap<String, u32>,
}

impl LocalMemory {
    /// Apply one `(kind, value)` preference pair from any backend.
    pub(crate) fn apply_pair(&mut self, kind: &str, value: &str) {
        match kind {
            "template" => self.last_template = Some(value.trim().to_owned()),
            "limit" => {
                if let Some(n) = value
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|n| matches!(n, 3 | 6 | 12))
                {
                    self.excerpt_limit = Some(n);
                }
            }
            "retrieval" => self.retrieval = Some(value.trim().to_owned()),
            "reader_mode" => self.reader_mode = Some(value.trim().to_owned()),
            _ => {}
        }
    }

    pub(crate) fn retrieval_mode(&self) -> Option<RetrievalMode> {
        parse_retrieval(self.retrieval.as_deref()?)
    }

    pub(crate) fn reader_mode_value(&self) -> Option<Mode> {
        match self.reader_mode.as_deref() {
            Some("duet") => Some(Mode::Duet),
            Some("translation") => Some(Mode::Translation),
            Some("original") => Some(Mode::Original),
            _ => None,
        }
    }
}

pub(crate) fn retrieval_token(mode: RetrievalMode) -> &'static str {
    match mode {
        RetrievalMode::Literal => "literal",
        RetrievalMode::Hybrid => "hybrid",
        RetrievalMode::Reranked => "reranked",
    }
}

pub(crate) fn parse_retrieval(token: &str) -> Option<RetrievalMode> {
    match token.trim().to_ascii_lowercase().as_str() {
        "literal" => Some(RetrievalMode::Literal),
        "hybrid" => Some(RetrievalMode::Hybrid),
        "reranked" => Some(RetrievalMode::Reranked),
        _ => None,
    }
}

pub(crate) fn reader_mode_token(mode: Mode) -> &'static str {
    match mode {
        Mode::Duet => "duet",
        Mode::Translation => "translation",
        Mode::Original => "original",
    }
}

const BACKEND_KEY: (&str, &str) = ("desktop", "memory-backend");
const MEMORY_KEY: (&str, &str) = ("desktop", "local-memory");

pub(crate) fn load_backend(store: &Store) -> MemoryBackend {
    store
        .get(Table::Session, BACKEND_KEY.0, BACKEND_KEY.1)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub(crate) fn load_builtin(store: &Store) -> LocalMemory {
    store
        .get(Table::Session, MEMORY_KEY.0, MEMORY_KEY.1)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Preferences a synchronous worker (no network) may apply: built-in only.
pub(crate) fn effective_preferences(store: &Store) -> Option<LocalMemory> {
    match load_backend(store).kind {
        MemoryKind::Builtin => Some(load_builtin(store)),
        MemoryKind::Off | MemoryKind::External => None,
    }
}

/// Deterministic 256-dim signed feature-hashing embedding for Qdrant.
pub(crate) fn embed(text: &str) -> Vec<f32> {
    let mut vector = vec![0f32; 256];
    for token in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
    {
        let digest = Sha256::digest(token.as_bytes());
        let slot = (digest[0] as usize * 256 + digest[1] as usize) % 256;
        vector[slot] += if digest[2] % 2 == 0 { 1. } else { -1. };
        // Character trigrams share buckets across prior tokens loosely.
        for gram in token.as_bytes().windows(3) {
            let d = Sha256::digest(gram);
            let slot = (d[0] as usize * 256 + d[1] as usize) % 256;
            vector[slot] += 0.3;
        }
    }
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
    vector.iter().map(|v| v / norm).collect()
}

fn point_id(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Uuid::from_bytes(bytes).to_string()
}

/// Minimal Qdrant REST client for preference points. Blocking calls are
/// made from worker threads or one-shot UI actions with short timeouts.
pub(crate) struct QdrantMemory {
    client: reqwest::blocking::Client,
    endpoint: String,
    collection: String,
    api_key: Option<String>,
}

impl QdrantMemory {
    pub(crate) fn new(endpoint: &str, collection: &str, api_key: Option<String>) -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_millis(1500))
            .build()
            .map_err(|e| DeskError::Unavailable(e.to_string()))?;
        Ok(Self {
            client,
            endpoint: endpoint.trim_end_matches('/').to_owned(),
            collection: collection.trim().to_owned(),
            api_key: api_key.filter(|k| !k.trim().is_empty()),
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::blocking::RequestBuilder {
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.endpoint));
        if let Some(key) = &self.api_key {
            req = req.header("api-key", key);
        }
        req
    }

    pub(crate) fn ensure_collection(&self) -> Result<()> {
        let url = format!("{}/collections/{}", self.endpoint, self.collection);
        let existing = self
            .request(
                reqwest::Method::GET,
                &format!("/collections/{}", self.collection),
            )
            .send();
        if matches!(existing, Ok(r) if r.status().is_success()) {
            return Ok(());
        }
        let body = serde_json::json!({
            "vectors": {"size": 256, "distance": "Cosine"}
        });
        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/collections/{}", self.collection),
            )
            .json(&body)
            .send()
            .map_err(|e| DeskError::Unavailable(format!("{url}: {e}")))?;
        if resp.status().is_success() || resp.status().as_u16() == 409 {
            Ok(())
        } else {
            Err(DeskError::Unavailable(format!(
                "Qdrant collection setup failed: {}",
                resp.status()
            )))
        }
    }

    pub(crate) fn test(&self) -> Result<String> {
        self.ensure_collection()?;
        Ok(format!("Connected · {}", self.collection))
    }

    pub(crate) fn upsert_preference(&self, kind: &str, value: &str) -> Result<()> {
        self.ensure_collection()?;
        let text = format!("preference {kind} {value}");
        let body = serde_json::json!({
            "points": [{
                "id": point_id(&format!("preference:{kind}")),
                "vector": embed(&text),
                "payload": {"kind": "preference", "key": kind, "value": value}
            }]
        });
        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/collections/{}/points", self.collection),
            )
            .json(&body)
            .send()
            .map_err(|e| DeskError::Unavailable(e.to_string()))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(DeskError::Unavailable(format!(
                "Qdrant upsert failed: {}",
                resp.status()
            )))
        }
    }

    /// Recall preference pairs most similar to `query`.
    pub(crate) fn recall(&self, query: &str, limit: usize) -> Vec<(String, String)> {
        let body = serde_json::json!({
            "vector": embed(&format!("preferences {query}")),
            "limit": limit,
            "with_payload": true,
            "filter": {"must": [{"key": "kind", "match": {"value": "preference"}}]}
        });
        let Ok(resp) = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/search", self.collection),
            )
            .json(&body)
            .send()
        else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(value) = resp.json::<serde_json::Value>() else {
            return Vec::new();
        };
        let Some(points) = value.get("result").and_then(|r| r.as_array()) else {
            return Vec::new();
        };
        points
            .iter()
            .filter_map(|point| {
                let payload = point.get("payload")?;
                let key = payload.get("key")?.as_str()?;
                let val = payload.get("value")?.as_str()?;
                Some((key.to_owned(), val.to_owned()))
            })
            .collect()
    }

    pub(crate) fn clear(&self) -> Result<()> {
        let body = serde_json::json!({
            "filter": {"must": [{"key": "kind", "match": {"value": "preference"}}]}
        });
        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/delete", self.collection),
            )
            .json(&body)
            .send()
            .map_err(|e| DeskError::Unavailable(e.to_string()))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(DeskError::Unavailable(format!(
                "Qdrant clear failed: {}",
                resp.status()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_is_deterministic_and_normalized() {
        let a = embed("template survey");
        let b = embed("template survey");
        assert_eq!(a.len(), 256);
        assert_eq!(a, b);
        let norm = a.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.).abs() < 1e-4, "{norm}");
    }

    #[test]
    fn pairs_apply_only_known_kinds() {
        let mut memory = LocalMemory::default();
        memory.apply_pair("template", "survey");
        memory.apply_pair("limit", "12");
        memory.apply_pair("limit", "99");
        memory.apply_pair("unknown", "x");
        assert_eq!(memory.last_template.as_deref(), Some("survey"));
        assert_eq!(memory.excerpt_limit, Some(12));
        assert_eq!(memory.retrieval_mode(), None);
        memory.apply_pair("retrieval", "hybrid");
        assert_eq!(memory.retrieval_mode(), Some(RetrievalMode::Hybrid));
    }
}
