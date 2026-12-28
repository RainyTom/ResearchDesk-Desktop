//! Only extract known selectors. Config contents, errors, URLs and credentials never leave this module.
use super::{Access, Harness, Path, PathBuf, open_pinned};
use serde_json::Value;
use std::{collections::{BTreeMap, BTreeSet}, io::Read};
use yaml_rust::{Yaml, YamlLoader};

mod catalog;

const MAX_MODELS: usize = 512;

#[derive(Default)]
pub(super) struct Info {
    pub(super) models: Vec<String>,
    pub(super) default_model: Option<String>,
    pub(super) config: Option<PathBuf>,
    pub(super) environment: Vec<String>,
    pub(super) sources: Vec<&'static str>,
    entries: BTreeMap<String, &'static str>,
    source: &'static str,
}

// Never enumerate the environment, query credential variables or expand config references.
pub(super) const CLAUDE_SELECTORS: &[&str] = &[
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
];

pub(super) fn read(kind: Harness, get: impl Fn(&str) -> Option<PathBuf>) -> Info {
    let home = get("USERPROFILE").or_else(|| get("HOME"));
    let under = |name: &str| home.as_ref().map(|h| h.join(name));
    let dir = match kind {
        Harness::Claude => get("CLAUDE_CONFIG_DIR").or_else(|| under(".claude")),
        Harness::Codex => get("CODEX_HOME").or_else(|| under(".codex")),
        Harness::Pi => get("PI_CODING_AGENT_DIR").or_else(|| under(".pi/agent")),
        Harness::Omp => get("PI_CODING_AGENT_DIR").or_else(|| {
            get("PI_CONFIG_DIR").or_else(|| under(".omp")).map(|base| base.join("agent"))
        }),
        Harness::Dsh => get("DSH_HOME").or_else(|| under(".dsh")),
        Harness::Antigravity => under(".gemini/antigravity-cli"),
        Harness::OpenCode => get("OPENCODE_CONFIG_DIR").or_else(|| {
            get("XDG_CONFIG_HOME").or_else(|| under(".config")).map(|p| p.join("opencode"))
        }).or_else(|| {
            get("OPENCODE_CONFIG").and_then(|file| file.parent().map(Path::to_owned))
        }),
    };
    let mut info = Info::default();
    if kind == Harness::Claude {
        for &name in CLAUDE_SELECTORS {
            if let Some(value) = get(name)
                && let Some(id) = value.to_str()
                && valid(id, false)
            {
                info.source = name;
                info.add(id, primary_selector(name, &info), false);
                info.environment.push(name.into());
            }
        }
    }
    let Some(dir) = dir else { return info.finish() };
    match kind {
        Harness::OpenCode => {
            let config = if let Some(path) = get("OPENCODE_CONFIG") {
                if !matches!(path.file_name().and_then(|s| s.to_str()), Some("opencode.json" | "opencode.jsonc")) {
                    return info;
                }
                let Some(config) = json(&path) else { return info };
                info.config = Some(path);
                config
            } else {
                ["opencode.jsonc", "opencode.json"].into_iter().find_map(|name| {
                    let path = dir.join(name);
                    let config = json(&path)?;
                    info.config = Some(path);
                    Some(config)
                }).unwrap_or(Value::Null)
            };
            let state = get("XDG_STATE_HOME").or_else(|| under(".local/state"));
            let cache = get("XDG_CACHE_HOME").or_else(|| under(".cache"));
            info.open_code(&config, state.as_deref(), cache.as_deref());
        }
        Harness::Codex => info.codex(&dir),
        Harness::Pi => info.pi(&dir),
        Harness::Omp => info.omp(&dir),
        Harness::Dsh => info.dsh(&dir),
        Harness::Claude | Harness::Antigravity => {
            let path = dir.join("settings.json");
            if let Some(config) = json(&path) {
                info.config = Some(path);
                info.source = "settings.json";
                if let Some(model) = config["model"].as_str() {
                    info.add(model, true, kind == Harness::Antigravity);
                }
                if kind == Harness::Claude {
                    for &name in CLAUDE_SELECTORS {
                        if let Some(model) = config["env"][name].as_str() {
                            info.add(model, primary_selector(name, &info), false);
                        }
                    }
                    info.list(&config["availableModels"]);
                    let allow = &config["availableModels"];
                    let deny = &config["deniedModels"];
                    let exact = config["availableModelsMatch"] == "exact";
                    info.entries.retain(|id, _| {
                        let matches = |value: &Value| value.as_str().is_some_and(|prefix| {
                            id == prefix || (!exact && !prefix.is_empty() && id.starts_with(prefix))
                        });
                        !array(deny).iter().any(matches)
                            && (allow.is_null() || array(allow).iter().any(matches))
                    });
                }
            }
        }
    }
    info.finish()
}

fn primary_selector(name: &str, info: &Info) -> bool {
    name == "ANTHROPIC_MODEL" || (name == "ANTHROPIC_DEFAULT_MODEL" && info.default_model.is_none())
}

fn valid(id: &str, label: bool) -> bool {
    (1..=160).contains(&id.len()) && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.trim_end() == id && !id.contains("..") && !id.contains("//")
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./:+[]#".contains(&b) || (label && b" ()".contains(&b)))
        && id.split(['/', ':', '#']).all(|part| {
            !part.is_empty() && !part.starts_with('-')
                && !["sk-", "sk_", "ghp_", "ghs_", "github_pat_", "AIza", "eyJ", "AKIA", "xoxb-", "glpat-", "hf_", "npm_"]
                    .iter().any(|prefix| part.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix)))
        })
}

impl Info {
    fn finish(mut self) -> Self {
        self.default_model = self.default_model.filter(|id| self.entries.contains_key(id));
        (self.models, self.sources) = std::mem::take(&mut self.entries).into_iter().unzip();
        self
    }

    fn add(&mut self, id: &str, primary: bool, label: bool) {
        if (primary || self.entries.len() < MAX_MODELS) && valid(id, label) {
            if primary {
                self.default_model = Some(id.to_owned());
                self.entries.insert(id.to_owned(), self.source);
            } else {
                self.entries.entry(id.to_owned()).or_insert(self.source);
            }
        }
    }

    fn pair(&mut self, provider: Option<&str>, model: Option<&str>, primary: bool) {
        if let (Some(p), Some(m)) = (provider, model)
            && valid_provider(p) && valid(m, false) {
            self.add(&format!("{p}/{m}"), primary, false);
        }
    }

    fn list(&mut self, list: &Value) {
        for id in array(list).iter().filter_map(Value::as_str) { self.add(id, false, false); }
    }

    fn codex(&mut self, dir: &Path) {
        self.source = "config.toml";
        let path = dir.join("config.toml");
        if let Some(text) = contents(&path)
            && let Ok(config) = text.parse::<toml_edit::DocumentMut>() {
            self.config = Some(path);
            if let Some(model) = config.get("model").and_then(|m| m.as_str()) {
                self.add(model, true, false);
            }
            if let Some(profiles) = config.get("profiles").and_then(|v| v.as_table()) {
                let selected = config.get("profile").and_then(|p| p.as_str());
                for (name, profile) in profiles.iter() {
                    if let Some(model) = profile.get("model").and_then(|m| m.as_str()) {
                        self.add(model, selected == Some(name), false);
                    }
                }
            }
        }
        self.source = "models_cache.json";
        if let Some(cache) = json(&dir.join("models_cache.json")) {
            for item in array(&cache["models"]) {
                if matches!(item["visibility"].as_str(), None | Some("list"))
                    && let Some(id) = item["slug"].as_str() {
                    self.add(id, false, false);
                }
            }
        }
    }

    fn open_code(&mut self, config: &Value, state: Option<&Path>, cache: Option<&Path>) {
        self.source = if self.config.as_ref().is_some_and(|p| p.ends_with("opencode.jsonc")) {
            "opencode.jsonc"
        } else {
            "opencode.json"
        };
        let mut providers = BTreeSet::new();
        let configured = config["provider"].as_object();
        let allowed = |name: &str, id: &str| {
            let options = &config["provider"][name];
            let model = id.split_once('#').map_or(id, |(base, _)| base);
            provider_allowed(config, name)
                && !listed(&options["blacklist"], model)
                && (options["whitelist"].is_null() || listed(&options["whitelist"], model))
        };
        for key in ["model", "small_model"] {
            if let Some((name, id)) = config[key].as_str().and_then(|s| s.split_once('/'))
                && allowed(name, id)
            {
                self.pair(Some(name), Some(id), key == "model");
                providers.insert(name.to_owned());
            }
        }
        if let Some(entries) = configured {
            for (name, options) in entries {
                if !provider_allowed(config, name) { continue; }
                providers.insert(name.clone());
                if let Some(models) = options["models"].as_object() {
                    for id in models.keys().filter(|id| allowed(name, id)) {
                        self.pair(Some(name), Some(id), false);
                    }
                }
            }
        }
        self.source = "model.json";
        if let Some(state) = state.and_then(|dir| json(&dir.join("opencode/model.json"))) {
            for list in ["favorite", "recent"] {
                for entry in array(&state[list]) {
                    if let (Some(name), Some(id)) = (entry["providerID"].as_str(), entry["modelID"].as_str())
                        && allowed(name, id)
                    {
                        self.pair(Some(name), Some(id), false);
                    }
                }
            }
        }
        for name in array(&config["enabled_providers"]).iter().filter_map(Value::as_str) {
            if provider_allowed(config, name) { providers.insert(name.to_owned()); }
        }
        // A recent or favorite selector alone does not opt in its entire public provider.
        if let Some(dir) = cache {
            self.source = "models.json";
            for (provider, id) in catalog::read(&dir.join("opencode/models.json"), Harness::OpenCode, &providers, allowed) {
                self.pair(Some(&provider), Some(&id), false);
            }
        }
    }

    fn pi(&mut self, dir: &Path) {
        let mut scope = ProviderScope::default();
        let path = dir.join("settings.json");
        if let Some(config) = json(&path) {
            self.source = "settings.json";
            self.config = Some(path);
            let provider = config["defaultProvider"].as_str();
            if let Some(name) = provider { scope.include(name); }
            if let Some(model) = config["defaultModel"].as_str() {
                if provider.is_some() {
                    self.pair(provider, Some(model), true);
                } else { self.add(model, true, false); }
            }
            for id in array(&config["enabledModels"]).iter().filter_map(Value::as_str) {
                scope.pattern(id);
                self.add(id, false, false);
            }
        }
        if let Some(models) = json(&dir.join("models.json"))
            && let Some(providers) = models["providers"].as_object() {
            self.source = "models.json";
            for (name, options) in providers {
                scope.include(name);
                for entry in array(&options["models"]) {
                    self.pair(Some(name), entry["id"].as_str(), false);
                }
            }
        }
        self.source = "models-store.json";
        self.supplement(&dir.join(self.source), Harness::Pi, scope);
    }

    fn omp(&mut self, dir: &Path) {
        let mut scope = ProviderScope::default();
        let path = dir.join("config.yml");
        if let Some(config) = yaml(&path) {
            self.source = "config.yml";
            self.config = Some(path);
            if let Some(blocked) = config["disabledProviders"].as_vec() {
                scope.disabled.extend(blocked.iter().filter_map(Yaml::as_str).map(str::to_owned));
            }
            if let Some(patterns) = config["enabledModels"].as_vec() {
                for id in patterns.iter().filter_map(Yaml::as_str) {
                    scope.pattern(id);
                    self.add(id, false, false);
                }
            }
            if let Some(roles) = config["modelRoles"].as_hash() {
                for (role, selection) in roles {
                    let primary = role.as_str() == Some("default");
                    if let Some(id) = selection.as_str() {
                        self.add(id, primary, false);
                    } else if let Some(id) = selection["model"].as_str() {
                        if let Some(provider) = selection["provider"].as_str() {
                            self.pair(Some(provider), Some(id), primary);
                        } else {
                            self.add(id, primary, false);
                        }
                    }
                }
            }
        }
        if let Some(models) = yaml(&dir.join("models.yml")) {
            self.source = "models.yml";
            if let Some(providers) = models["providers"].as_hash() {
                for name in providers.keys().filter_map(Yaml::as_str) { scope.include(name); }
            }
            self.providers(&models);
        }
        self.source = "models-catalog.bin";
        self.supplement(&dir.join("cache/models-catalog.bin"), Harness::Omp, scope);
    }

    fn supplement(&mut self, path: &Path, kind: Harness, mut scope: ProviderScope) {
        self.entries.retain(|selector, _| {
            let Some((name, _)) = selector.split_once('/') else { return true };
            scope.include(name);
            !scope.disabled.contains(name)
        });
        scope.names.retain(|name| !scope.disabled.contains(name));
        for (name, id) in catalog::read(path, kind, &scope.names, |p, m| scope.allows(p, m)) {
            self.pair(Some(&name), Some(&id), false);
        }
    }

    fn providers(&mut self, config: &Yaml) {
        if let Some(providers) = config["providers"].as_hash() {
            for (provider, options) in providers {
                self.yaml_models(provider.as_str(), options);
            }
        }
    }

    fn yaml_models(&mut self, provider: Option<&str>, options: &Yaml) {
        if let Some(models) = options["models"].as_vec() {
            for entry in models { self.pair(provider, entry["id"].as_str(), false); }
        }
    }

    fn dsh(&mut self, dir: &Path) {
        self.source = "cordis.patch.yml";
        let path = dir.join("profiles/headless/cordis.patch.yml");
        if let Some(profile) = yaml(&path) && let Some(rows) = profile.as_vec() {
            self.config = Some(path);
            for row in rows {
                let config = &row["config"];
                match row["id"].as_str() {
                    Some("agent-default-model" | "default-model") => self.pair(config["provider"].as_str(), config["model"].as_str(), true),
                    Some("llm-pi-ai") => self.providers(config),
                    Some("llm-deepseek-api-key") => self.yaml_models(Some("deepseek"), config),
                    _ => (),
                }
            }
        }
        if let Some(shared) = yaml(&dir.join("cordis.patch.yml")) && let Some(rows) = shared.as_vec() {
            for row in rows {
                if let Some(inserts) = row["insert"].as_vec() {
                    for entry in inserts {
                        if entry["name"].as_str() == Some("@deepseek-ai/dsh-llm-pi-ai/provider") {
                            let options = &entry["config"];
                            self.yaml_models(options["provider"].as_str(), options);
                        }
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct ProviderScope {
    names: BTreeSet<String>,
    disabled: BTreeSet<String>,
    patterns: Vec<String>,
}

impl ProviderScope {
    fn include(&mut self, name: &str) {
        if valid_provider(name) { self.names.insert(name.to_owned()); }
    }

    fn pattern(&mut self, selector: &str) {
        if let Some((name, _)) = selector.split_once('/') { self.include(name); }
        if selector.len() <= 160 && self.patterns.len() < MAX_MODELS {
            self.patterns.push(selector.to_owned());
        }
    }

    fn allows(&self, provider: &str, id: &str) -> bool {
        self.patterns.is_empty() || self.patterns.iter().any(|pattern| {
            let pattern = match pattern.split_once('/') {
                Some((name, rest)) if name == provider || name == "*" => rest,
                Some(_) => return false,
                None => pattern.as_str(),
            };
            match pattern.split_once('*') {
                Some((prefix, suffix)) => id.starts_with(prefix) && id.ends_with(suffix),
                None => pattern == id,
            }
        })
    }
}

fn valid_provider(name: &str) -> bool {
    valid(name, false) && !name.contains(['/', ':', '#'])
}

fn array(value: &Value) -> &[Value] { value.as_array().map_or(&[], Vec::as_slice) }

fn listed(list: &Value, name: &str) -> bool {
    array(list).iter().any(|v| v.as_str() == Some(name))
}

fn provider_allowed(config: &Value, name: &str) -> bool {
    valid_provider(name) && !listed(&config["disabled_providers"], name)
        && (config["enabled_providers"].is_null() || listed(&config["enabled_providers"], name))
}

fn contents(path: &Path) -> Option<String> {
    let limit = if path.ends_with("models_cache.json") { 8 << 20 } else { 1 << 20 };
    bounded_text(path, limit)
}

fn bounded_text(path: &Path, limit: u64) -> Option<String> {
    let (_parent, file) = open_pinned(path, Access::Harness).ok()?;
    if file.metadata().ok()?.len() > limit { return None; }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() <= limit as usize).then_some(text)
}

fn yaml(path: &Path) -> Option<Yaml> {
    let text = contents(path)?;
    // Do not expand YAML aliases or allow unbounded recursive documents.
    use yaml_rust::scanner::{Scanner, TokenType::*};
    let mut depth = 0usize;
    for token in Scanner::new(text.chars()) {
        match token.1 {
            Alias(_) | Anchor(_) | Tag(_, _) => return None,
            BlockSequenceStart | BlockMappingStart | FlowSequenceStart | FlowMappingStart => {
                depth += 1;
                if depth > 48 { return None; }
            }
            BlockEnd | FlowSequenceEnd | FlowMappingEnd => depth = depth.checked_sub(1)?,
            _ => (),
        }
    }
    let mut docs = YamlLoader::load_from_str(&text).ok()?;
    if docs.len() != 1 { return None; }
    docs.pop()
}

fn json(path: &Path) -> Option<Value> {
    let text = contents(path)?;
    let input = text.trim_start_matches('\u{feff}');
    if !path.ends_with("opencode.jsonc") { return serde_json::from_str(input).ok(); }
    // JSONC comments and trailing commas are removed only outside quoted strings.
    let mut out = Vec::with_capacity(input.len());
    let mut chars = input.bytes().peekable();
    let mut comma = None;
    while let Some(b) = chars.next() {
        match b {
            b'/' if chars.peek() == Some(&b'/') => {
                chars.by_ref().find(|&c| c == b'\n');
                out.push(b' ');
            }
            b'/' if chars.peek() == Some(&b'*') => {
                chars.next();
                loop {
                    if chars.next()? == b'*' && chars.peek() == Some(&b'/') {
                        chars.next(); break;
                    }
                }
                out.push(b' ');
            }
            b'"' => {
                comma = None;
                out.push(b);
                loop {
                    let ch = chars.next()?;
                    out.push(ch);
                    if ch == b'"' { break; }
                    if ch == b'\\' { out.push(chars.next()?); }
                }
            }
            _ => {
                if !b.is_ascii_whitespace() {
                    if matches!(b, b'}' | b']') && let Some(pos) = comma { out[pos] = b' '; }
                    comma = (b == b',').then_some(out.len());
                }
                out.push(b);
            }
        }
    }
    serde_json::from_slice(&out).ok()
}
