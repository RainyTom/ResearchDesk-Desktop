use super::*;
use std::fs;

fn fixture(root: &Path, relative: &str, contents: &str) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, contents).unwrap();
    path
}

#[test]
fn native_and_npm_layouts_never_trust_wrapper_text() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let base = temp.path();
    let node = fixture(base, "node.exe", "runtime");
    let bun = fixture(base, "bun.exe", "runtime");
    let dirs = [base.to_path_buf()];
    for (kind, entry, runtime) in [
        (
            Harness::Claude,
            "@anthropic-ai/claude-code/bin/claude.exe",
            None,
        ),
        (Harness::Codex, "@openai/codex/bin/codex.js", Some(&node)),
        (
            Harness::Pi,
            "@earendil-works/pi-coding-agent/dist/bundle/cli.js",
            Some(&node),
        ),
        (Harness::Dsh, "@deepseek-ai/dsh/lib/bin.js", Some(&node)),
        (
            Harness::Omp,
            "@oh-my-pi/pi-coding-agent/src/cli.ts",
            Some(&bun),
        ),
        (
            Harness::OpenCode,
            "opencode-windows-x64/bin/opencode.exe",
            None,
        ),
    ] {
        let shim = fixture(
            base,
            &format!("{}.cmd", kind.command()),
            "start injected.exe",
        );
        assert!(resolve(kind, &shim, &dirs).is_none());
        let target = fixture(base, &format!("node_modules/{entry}"), "entrypoint");
        let found = resolve(kind, &shim, &dirs).unwrap();
        assert_eq!(&found.exe, runtime.unwrap_or(&target));
        assert_eq!(found.script.as_ref(), runtime.map(|_| &target));
        validate_program(kind, &found).unwrap();
        assert!(validate_program(Harness::Antigravity, &found).is_err());
    }
    let ps = fixture(base, "codex.ps1", "invoke-expression $args");
    let mut forged = resolve(Harness::Codex, &ps, &dirs).unwrap();
    forged.script = Some(fixture(base, "unrelated/bin/codex.js", "not the package"));
    assert!(validate_program(Harness::Codex, &forged).is_err());
    assert!(resolve(Harness::Codex, Path::new("codex.cmd"), &dirs).is_none());
}

#[test]
fn nvm_shims_freeze_the_version_and_only_allow_the_native_package_link() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let home = temp.path().join("nvm");
    let alias = temp.path().join("nodejs");
    let version = home.join("v22.20.0");
    let binary = fixture(
        &version,
        "node_modules/@anthropic-ai/claude-code/bin/claude.exe",
        "native",
    );
    let other = version.join("claude.exe");
    fs::hard_link(&binary, &other).unwrap();
    fixture(&version, "claude.cmd", "never run");
    let node = fixture(&version, "node.exe", "runtime");
    let script = fixture(
        &version,
        "node_modules/@openai/codex/bin/codex.js",
        "script",
    );
    fixture(&version, "codex.ps1", "never run");
    let mapping = Some((alias.clone(), nvm_target(&home, &version).unwrap()));
    let dirs = [remap_nvm(&alias, &mapping)];
    let found = find(&dirs);
    assert_eq!(
        found[&Harness::Claude],
        [Program {
            exe: binary,
            script: None
        }]
    );
    assert_eq!(
        found[&Harness::Codex],
        [Program {
            exe: node,
            script: Some(script)
        }]
    );
    assert_eq!(
        remap_nvm(&alias.join("codex.ps1"), &mapping),
        version.join("codex.ps1")
    );
    assert!(nvm_target(temp.path(), &version).is_none());
    std::fs::create_dir(home.join("current")).unwrap();
    assert!(nvm_target(&home, &home.join("current")).is_none());
}
#[test]
fn windows_default_directories_include_both_omp_channels_and_agy() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let home = temp.path();
    let agy = fixture(home, "agy/bin/agy.exe", "cli");
    let tern = fixture(home, "Tern/omp/bin/omp.exe", "cli");
    let standalone = fixture(home, "omp/omp.exe", "cli");
    let dirs = search_dirs(|key| (key == "LOCALAPPDATA").then(|| home.to_owned()));
    let found = find(&dirs);
    assert_eq!(found[&Harness::Antigravity][0].exe, agy);
    let omp = &found[&Harness::Omp];
    assert_eq!(omp.len(), 2);
    assert!(omp.iter().any(|p| p.exe == standalone));
    assert!(omp.iter().any(|p| p.exe == tern));
}

#[test]
fn npm_shims_share_one_program_but_a_second_install_remains_selectable() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    let node = fixture(root, "node.exe", "runtime");
    let scripts = ["first", "second"].map(|dir| {
        let prefix = root.join(dir);
        fixture(&prefix, "codex.cmd", "ignored");
        fixture(&prefix, "codex.ps1", "ignored");
        fixture(&prefix, "node_modules/@openai/codex/bin/codex.js", "entry")
    });
    let dirs = [
        root.join("first"),
        root.join("second"),
        root.to_owned(),
        root.join("first"),
    ];
    let found = find(&dirs);
    assert_eq!(
        found[&Harness::Codex],
        scripts.map(|script| Program {
            exe: node.clone(),
            script: Some(script)
        })
    );
}

#[test]
fn best_program_prefers_the_exact_saved_entry_then_native_then_path_order() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-choice-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    let saved = Program {
        exe: fixture(root, "node.exe", "runtime"),
        script: Some(fixture(
            root,
            "node_modules/@openai/codex/bin/codex.js",
            "entry",
        )),
    };
    let native = Program {
        exe: fixture(root, "native/codex.exe", "native"),
        script: None,
    };
    let later = Program {
        exe: fixture(root, "other/codex.exe", "native"),
        script: None,
    };
    let programs = vec![saved.clone(), native.clone(), later];
    assert_eq!(
        best_program(Harness::Codex, programs.clone(), None),
        Some(native.clone())
    );
    assert_eq!(
        best_program(Harness::Codex, programs, Some(&saved)),
        Some(saved.clone())
    );
    // Recover valid selections outside PATH without looking at a shell shim.
    assert_eq!(
        best_program(Harness::Codex, vec![], Some(&saved)),
        Some(saved)
    );
    let missing = Program {
        exe: root.join("missing/codex.exe"),
        script: None,
    };
    assert_eq!(
        best_program(Harness::Codex, vec![native.clone()], Some(&missing)),
        Some(native)
    );
}

#[test]
fn refreshed_metadata_honors_provider_limits_and_never_expands_credentials() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-cache-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(
        root,
        ".config/opencode/opencode.json",
        r#"{
        "model":"team/main",
        "disabled_providers":["disabled"],
        "provider":{
            "team":{"blacklist":["hidden"],"options":{"apiKey":"{env:PRIVATE}"}},
            "limited":{"whitelist":["yes"]},
            "disabled":{"models":{"private":{}}}
        }
    }"#,
    );
    fixture(
        root,
        ".local/state/opencode/model.json",
        r#"{
        "recent":[{"providerID":"disabled","modelID":"old"},{"providerID":"team","modelID":"hidden"}]
    }"#,
    );
    let cache = ".cache/opencode/models.json";
    fixture(
        root,
        cache,
        r#"{
        "team":{"models":{"fast":{},"hidden":{},"sk-secret":{}}},
        "limited":{"models":{"no":{},"yes":{}}},
        "unconfigured":{"models":{"private":{}}}
    }"#,
    );
    let read = || {
        metadata::read(Harness::OpenCode, |key| match key {
            "USERPROFILE" => Some(root.to_owned()),
            "HOME"
            | "OPENCODE_CONFIG_DIR"
            | "OPENCODE_CONFIG"
            | "XDG_CONFIG_HOME"
            | "XDG_STATE_HOME"
            | "XDG_CACHE_HOME" => None,
            _ => panic!("unexpected environment lookup: {key}"),
        })
    };
    assert_eq!(read().models, ["limited/yes", "team/fast", "team/main"]);
    fixture(root, cache, r#"{"team":{"models":{"replacement":{}}}}"#);
    assert_eq!(read().models, ["team/main", "team/replacement"]);
}

#[test]
fn pi_reads_only_configured_provider_rows_from_the_dynamic_store() {
    let temp = tempfile::Builder::new()
        .prefix("rd-pi-catalog-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(
        root,
        ".pi/agent/settings.json",
        r#"{"defaultProvider":"team","defaultModel":"selected","enabledModels":["team/*","beta/quick*"]}"#,
    );
    fixture(
        root,
        ".pi/agent/models-store.json",
        r#"{
        "team":{"models":[{"id":"new","provider":"team"},{"id":"stale","provider":"other"},{"id":"sk-private"}]},
        "beta":{"models":[{"id":"quick-main"},{"id":"slow"}]},
        "unused":{"models":[{"id":"unconfigured"}]}
    }"#,
    );
    let info = metadata::read(Harness::Pi, |key| {
        (key == "USERPROFILE").then(|| root.to_owned())
    });
    assert_eq!(
        info.models,
        ["beta/quick-main", "team/new", "team/selected"]
    );
    assert_eq!(
        info.sources,
        ["models-store.json", "models-store.json", "settings.json"]
    );
}

#[test]
fn omp_loads_the_framed_public_catalog_without_mixing_providers_or_requiring_login() {
    let temp = tempfile::Builder::new()
        .prefix("rd-omp-catalog-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(root, ".omp/agent/config.yml",
        "modelRoles:\n  default: opencode-go/chosen\n  fast: blocked/hidden\ndisabledProviders: [blocked]");
    fixture(
        root,
        ".omp/agent/models.yml",
        "providers:\n  opencode-zen:\n    models: []",
    );
    let catalog = r#"{
        "opencode-go":{"models":{"new":{"tool_call":true},"image":{"kind":"image"},"chosen":{"tool_call":true}}},
        "opencode":{"models":{"new":{"tool_call":true},"old":{"status":"deprecated"}}},
        "unconfigured":{"models":{"other":{"tool_call":true}}},
        "blocked":{"models":{"hidden":{"tool_call":true}}}
    }"#;
    let file = fixture(
        root,
        ".omp/agent/cache/models-catalog.bin",
        &format!("etag\n{catalog}"),
    );
    let read = || {
        metadata::read(Harness::Omp, |key| {
            (key == "USERPROFILE").then(|| root.to_owned())
        })
    };
    let expected = ["opencode-go/chosen", "opencode-go/new", "opencode-zen/new"];
    let plain = read();
    assert_eq!(plain.models, expected);
    assert_eq!(
        plain.sources,
        ["config.yml", "models-catalog.bin", "models-catalog.bin"]
    );
    let mut bytes = b"etag\n".to_vec();
    bytes.extend(zstd::stream::encode_all(catalog.as_bytes(), 1).unwrap());
    fs::write(&file, &bytes).unwrap();
    assert_eq!(read().models, expected);
    fs::write(&file, &bytes[..12]).unwrap();
    assert_eq!(read().models, ["opencode-go/chosen"]);
}

#[test]
fn malformed_or_unexpected_profile_files_never_replace_a_declared_model() {
    let temp = tempfile::Builder::new()
        .prefix("rd-omp-guard-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(
        root,
        ".omp/agent/config.yml",
        "modelRoles:\n  default: team/model",
    );
    fixture(
        root,
        ".omp/agent/auth.json",
        r#"{"providers":{"team":{"models":[{"id":"private"}]}}}"#,
    );
    fixture(
        root,
        ".omp/agent/cache/models-catalog.bin",
        r#"{"team":{"models":{"unframed":{}}}}"#,
    );
    let info = metadata::read(Harness::Omp, |key| {
        (key == "USERPROFILE").then(|| root.to_owned())
    });
    assert_eq!(info.models, ["team/model"]);
}

#[test]
fn selector_environment_is_allowlisted_and_survives_missing_settings() {
    let info = metadata::read(Harness::Claude, |name| match name {
        "ANTHROPIC_MODEL" => Some("team-main".into()),
        "ANTHROPIC_DEFAULT_OPUS_MODEL" => Some("team-reasoning".into()),
        "ANTHROPIC_DEFAULT_SONNET_MODEL" => Some("sk-proj-123456789".into()),
        "ANTHROPIC_DEFAULT_HAIKU_MODEL"
        | "ANTHROPIC_DEFAULT_FABLE_MODEL"
        | "ANTHROPIC_DEFAULT_MODEL"
        | "USERPROFILE"
        | "HOME"
        | "CLAUDE_CONFIG_DIR" => None,
        _ => panic!("unexpected environment lookup: {name}"),
    });
    assert_eq!(info.models, ["team-main", "team-reasoning"]);
    assert_eq!(info.default_model.as_deref(), Some("team-main"));
    assert!(metadata::read(Harness::Codex, |_| None).models.is_empty());
}

#[test]
fn explicit_overrides_replace_defaults_and_invalid_config_never_falls_back() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(
        root,
        ".config/opencode/opencode.json",
        r#"{"model":"wrong/home"}"#,
    );
    let custom = fixture(root, "custom/opencode.json", r#"{"model":"local/main"}"#);
    fixture(
        root,
        "state/opencode/model.json",
        r#"{"recent":[{"providerID":"local","modelID":"cached"}]}"#,
    );
    let info = metadata::read(Harness::OpenCode, |name| match name {
        "USERPROFILE" => Some(root.to_owned()),
        "OPENCODE_CONFIG" => Some(custom.clone()),
        "XDG_STATE_HOME" => Some(root.join("state")),
        _ => None,
    });
    assert_eq!(info.models, ["local/cached", "local/main"]);
    let info = metadata::read(Harness::OpenCode, |name| match name {
        "USERPROFILE" => Some(root.to_owned()),
        "OPENCODE_CONFIG" => Some(root.join("custom/unapproved.json")),
        _ => None,
    });
    assert!(info.config.is_none());
    assert!(info.models.is_empty());
    fixture(
        root,
        "custom/agent/config.yml",
        "modelRoles:\n  default: local/answer",
    );
    let info = metadata::read(Harness::Omp, |name| {
        (name == "PI_CONFIG_DIR").then(|| root.join("custom"))
    });
    assert_eq!(info.default_model.as_deref(), Some("local/answer"));
}

#[test]
fn named_selectors_retain_their_provider_and_variant() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-roles-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(root, ".omp/agent/config.yml",
        "modelRoles:\n  default:\n    provider: team\n    model: main\n  quick: team/fast\n  other:\n    apiKey: private");
    fixture(
        root,
        ".config/opencode/opencode.json",
        r#"{"model":"team/main#high","small_model":"disabled/wrong","enabled_providers":["team"]}"#,
    );
    let read = |kind| metadata::read(kind, |key| (key == "USERPROFILE").then(|| root.to_owned()));
    assert_eq!(read(Harness::Omp).models, ["team/fast", "team/main"]);
    assert_eq!(read(Harness::OpenCode).models, ["team/main#high"]);
}

#[test]
fn only_declared_model_fields_leave_settings() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    for (kind, path, text, expected) in [
        (Harness::Claude, ".claude/settings.json", r#"{"model":"sonnet","env":{"ANTHROPIC_AUTH_TOKEN":"private","ANTHROPIC_DEFAULT_OPUS_MODEL":"opus"}}"#, "sonnet"),
        (Harness::Antigravity, ".gemini/antigravity-cli/settings.json", r#"{"model":"Gemini 3 Pro (High)","editor":"private"}"#, "Gemini 3 Pro (High)"),
        (Harness::OpenCode, ".config/opencode/opencode.jsonc", "{// safe\n\"model\":\"acme/main\",\"provider\":{\"acme\":{\"models\":{\"fast\":{}},\"options\":{\"apiKey\":\"private\"}}},}", "acme/main"),
        (Harness::Codex, ".codex/config.toml", "model = 'gpt-test'\n[other]\nmodel = 'private'", "gpt-test"),
        (Harness::Pi, ".pi/agent/settings.json", r#"{"defaultProvider":"local","defaultModel":"text","other":"private"}"#, "local/text"),
        (Harness::Omp, ".omp/agent/config.yml", "modelRoles:\n  default: local/answer\nother: private", "local/answer"),
    ] {
        let config = fixture(root, path, text);
        fixture(root, ".codex/models_cache.json", r#"{"models":[{"slug":"gpt-fast"},{"slug":"private","visibility":"hide"},{"slug":"--bad"}]}"#);
        fixture(root, ".omp/agent/models.yml", "providers:\n  acme:\n    apiKey: private\n    models:\n      - id: fast");
        fixture(root, ".pi/agent/models.json", r#"{"providers":{"acme":{"models":[{"id":"fast"}],"apiKey":"private"}}}"#);
        let result = metadata::read(kind, |key| (key == "USERPROFILE").then(|| root.to_owned()));
        assert_eq!(result.config.as_ref(), Some(&config));
        assert_eq!(result.default_model.as_deref(), Some(expected));
        assert!(result.models.iter().all(|s| !s.contains("private") && !s.starts_with('-')));
        let extra = match kind {
            Harness::Codex => "gpt-fast",
            Harness::Claude => "opus",
            Harness::Antigravity => expected,
            _ => "acme/fast",
        };
        assert!(result.models.iter().any(|s| s == extra));
    }
}

#[test]
fn dsh_only_reads_the_headless_profile_and_shared_providers() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(root, "profiles/headless/cordis.patch.yml", "- id: llm-pi-ai\n  config:\n    providers:\n      acme:\n        models:\n          - id: text");
    fixture(root, "profiles/web/cordis.patch.yml", "- id: llm-pi-ai\n  config:\n    providers:\n      acme:\n        models:\n          - id: wrong");
    fixture(root, "cordis.patch.yml", "- insert:\n    - name: '@deepseek-ai/dsh-llm-pi-ai/provider'\n      config:\n        provider: team\n        models:\n          - id: chat");
    let result = metadata::read(Harness::Dsh, |key| {
        (key == "DSH_HOME").then(|| root.to_owned())
    });
    assert_eq!(result.models, ["acme/text", "team/chat"]);
}

#[test]
fn configured_home_is_exclusive_and_unsafe_sources_are_skipped() {
    let temp = tempfile::Builder::new()
        .prefix("rd-cli-discovery-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    fixture(root, ".codex/config.toml", "model='wrong-home'");
    fixture(root, "custom/config.toml", "model='sk-proj-123456789'");
    let cache = fixture(
        root,
        "custom/models_cache.json",
        r#"{"models":[{"slug":"oversized"}]}"#,
    );
    fs::OpenOptions::new()
        .write(true)
        .open(cache)
        .unwrap()
        .set_len(16 << 20)
        .unwrap();
    let result = metadata::read(Harness::Codex, |key| match key {
        "USERPROFILE" => Some(root.to_owned()),
        "CODEX_HOME" => Some(root.join("custom")),
        _ => None,
    });
    assert!(result.models.is_empty());
    assert!(result.default_model.is_none());
    let dir = root.join("alias");
    junction::create(root.join(".codex"), &dir).unwrap();
    let result = metadata::read(Harness::Codex, |key| {
        (key == "CODEX_HOME").then(|| dir.clone())
    });
    junction::delete(&dir).unwrap();
    assert!(result.config.is_none());
}
