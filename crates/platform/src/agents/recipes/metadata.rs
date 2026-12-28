//! Parse inert metadata, never tool permissions, references or configuration directives.
use super::Kind;
use std::{collections::BTreeSet, path::Path};
use yaml_rust::{
    scanner::{Scanner, TokenType::*},
    Yaml, YamlLoader,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Skill,
    Markdown,
    OpenCode,
    Codex,
}

impl Format {
    pub(super) fn kind(self) -> Kind {
        if self == Self::Skill {
            Kind::Skill
        } else {
            Kind::Agent
        }
    }

    pub(super) fn candidate(self, name: &Path) -> bool {
        if self == Self::Skill {
            return name.to_str().is_some_and(skill_name);
        }
        let ext = if self == Self::Codex { "toml" } else { "md" };
        name.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case(std::ffi::OsStr::new(ext)))
            && name
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| {
                    let base = stem.split('.').next().unwrap_or_default();
                    ![
                        "readme",
                        "agents",
                        "claude",
                        "skill",
                        "license",
                        "changelog",
                        "config",
                        "settings",
                        "hooks",
                        "auth",
                        "credentials",
                        "secret",
                        "secrets",
                        "token",
                        "tokens",
                        "password",
                        "passwords",
                    ]
                    .iter()
                    .any(|reserved| base.eq_ignore_ascii_case(reserved))
                })
    }

    // Keep borrowed fields inside the parser. Discovery copies only the two labels;
    // a later explicit selection copies only the body from the verified document.
    pub(super) fn parse<T>(
        self,
        path: &Path,
        raw: &str,
        select: impl FnOnce(&str, &str, &str) -> T,
    ) -> Option<T> {
        if raw.contains('\0') {
            return None;
        }
        let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let toml;
        let yaml;
        let (name, description, body) = if self == Self::Codex {
            toml = text.parse::<toml_edit::DocumentMut>().ok()?;
            (
                toml.get("name")?.as_str()?,
                toml.get("description")?.as_str()?,
                toml.get("developer_instructions")?.as_str()?,
            )
        } else {
            let (header, body) = frontmatter(text)?;
            yaml = mapping(header)?;
            let name = match yaml.as_hash()?.get(&Yaml::String("name".into())) {
                Some(field) => field.as_str()?,
                None if self == Self::OpenCode => path.file_stem()?.to_str()?,
                None => return None,
            };
            if self == Self::Skill
                && (path.parent()?.file_name()?.to_str()? != name || !skill_name(name))
            {
                return None;
            }
            (name, yaml["description"].as_str()?, body)
        };
        let description = description.trim();
        let body = body.trim_matches(['\r', '\n']);
        if name.is_empty()
            || name != name.trim()
            || name.chars().count() > 128
            || name
                .chars()
                .any(|c| c.is_control() || directional_override(c))
            || description.is_empty()
            || description.chars().count() > 1024
            || description
                .chars()
                .any(|c| directional_override(c) || forbidden_control(c))
            || body.trim().is_empty()
            || body.chars().any(forbidden_control)
        {
            return None;
        }
        Some(select(name, description, body))
    }
}

fn skill_name(name: &str) -> bool {
    (1..=64).contains(&name.chars().count())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c == '-' || (c.is_alphanumeric() && !c.is_uppercase()))
}

fn directional_override(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn forbidden_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\r' | '\n' | '\t')
}

fn frontmatter(text: &str) -> Option<(&str, &str)> {
    let (marker, tail) = text.split_once('\n')?;
    if marker.trim_end() != "---" {
        return None;
    }
    let mut bytes = 0;
    for line in tail.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&tail[..bytes], &tail[bytes + line.len()..]));
        }
        bytes += line.len();
        if bytes > 16 * 1024 {
            return None;
        }
    }
    None
}

fn mapping(header: &str) -> Option<Yaml> {
    // Preflight before YamlLoader can expand aliases or overwrite a duplicate root key.
    let mut depth = 0usize;
    let mut keys = BTreeSet::new();
    let mut key = false;
    for (i, token) in Scanner::new(header.chars()).enumerate() {
        if i >= 2048 {
            return None;
        }
        if key {
            let Scalar(_, name) = token.1 else {
                return None;
            };
            if !keys.insert(name) {
                return None;
            }
            key = false;
            continue;
        }
        match token.1 {
            Alias(_) | Anchor(_) | Tag(_, _) | TagDirective(_, _) => return None,
            BlockSequenceStart | BlockMappingStart | FlowSequenceStart | FlowMappingStart => {
                depth += 1;
                if depth > 24 {
                    return None;
                }
            }
            BlockEnd | FlowSequenceEnd | FlowMappingEnd => depth = depth.checked_sub(1)?,
            Key if depth == 1 => key = true,
            _ => (),
        }
    }
    if depth != 0 || key {
        return None;
    }
    let mut docs = YamlLoader::load_from_str(header).ok()?;
    if docs.len() != 1 {
        return None;
    }
    docs.pop()
}
