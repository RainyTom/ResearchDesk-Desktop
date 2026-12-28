//! Dedicated model catalogs only. Never inspect an account database, run a CLI, or fetch a URL.
use super::{open_pinned, valid, Access, BTreeMap, BTreeSet, Harness, Path};
use serde::{
    de::{IgnoredAny, MapAccess, Visitor},
    Deserialize, Deserializer,
};
use std::{
    fmt,
    io::{BufRead, BufReader, Read},
};

const MAX_FILE: u64 = 16 << 20;
const MAX_JSON: u64 = 24 << 20;

fn body(path: &Path, framed: bool) -> Option<Vec<u8>> {
    let (_parent, file) = open_pinned(path, Access::Harness).ok()?;
    if file.metadata().ok()?.len() > MAX_FILE {
        return None;
    }
    let mut reader = BufReader::new(file);
    if framed {
        // oh-my-pi/packages/catalog/src/provider-models/catalog-copy.ts: ETag + LF + body.
        let end = reader
            .fill_buf()
            .ok()?
            .iter()
            .take(1024)
            .position(|&b| b == b'\n')?;
        if end == 0 {
            return None;
        }
        reader.consume(end + 1);
    }
    let mut bytes = Vec::new();
    if framed
        && reader
            .fill_buf()
            .ok()?
            .starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
    {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(reader).ok()?;
        decoder.window_log_max(24).ok()?;
        decoder.take(MAX_JSON + 1).read_to_end(&mut bytes).ok()?;
    } else {
        reader.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    }
    (bytes.len() as u64 <= MAX_JSON).then_some(bytes)
}

/// Only configured providers participate; skip other payloads without constructing a JSON tree.
pub(super) fn read(
    path: &Path,
    kind: Harness,
    providers: &BTreeSet<String>,
    allow: impl Fn(&str, &str) -> bool,
) -> Vec<(String, String)> {
    if providers.is_empty() {
        return Vec::new();
    }
    let Some(bytes) = body(path, kind == Harness::Omp) else {
        return Vec::new();
    };
    let mut json =
        serde_json::Deserializer::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes));
    let Ok(rows) = json.deserialize_map(Providers {
        kind,
        providers,
        allow: &allow,
    }) else {
        return Vec::new();
    };
    if json.end().is_err() {
        return Vec::new();
    }
    rows
}

struct Providers<'a> {
    kind: Harness,
    providers: &'a BTreeSet<String>,
    allow: &'a dyn Fn(&str, &str) -> bool,
}

#[derive(Deserialize)]
struct PublicModels {
    #[serde(default)]
    models: BTreeMap<String, PublicModel>,
}

#[derive(Deserialize)]
struct PublicModel {
    kind: Option<String>,
    status: Option<String>,
    tool_call: Option<bool>,
}

#[derive(Deserialize)]
struct StoredModels {
    models: Vec<StoredModel>,
}

#[derive(Deserialize)]
struct StoredModel {
    id: String,
    provider: Option<String>,
}

impl<'de> Visitor<'de> for Providers<'_> {
    type Value = Vec<(String, String)>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a provider catalog")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut rows = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            // The public models.dev key for OMP's Zen provider is `opencode`, not `opencode-go`.
            let provider = if self.kind == Harness::Omp && key == "opencode" {
                "opencode-zen"
            } else {
                &key
            };
            if rows.len() >= super::MAX_MODELS || !self.providers.contains(provider) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            let mut add = |id: String| {
                if rows.len() < super::MAX_MODELS
                    && valid(&id, false)
                    && (self.allow)(provider, &id)
                {
                    rows.push((provider.to_owned(), id));
                }
            };
            if self.kind == Harness::Pi {
                // pi/packages/coding-agent/src/core/models-store.ts: provider -> { models: [...] }.
                for model in map.next_value::<StoredModels>()?.models {
                    if model.provider.as_deref().is_none_or(|p| p == provider) {
                        add(model.id);
                    }
                }
            } else {
                for (id, row) in map.next_value::<PublicModels>()?.models {
                    if row.kind.as_deref().is_some_and(|k| k != "chat")
                        || matches!(row.status.as_deref(), Some("deprecated" | "retired"))
                        || (self.kind == Harness::Omp && row.tool_call == Some(false))
                    {
                        continue;
                    }
                    add(id);
                }
            }
        }
        Ok(rows)
    }
}
