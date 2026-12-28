//! Parse model output as untrusted data; a valid action is inert until reviewed by the user.
use crate::{protect_secrets, replace_selection, Context, Item, NoteKind, Origin};
use rd_core::{Change, DeskError, Document, Result, Revision, Source};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::HashSet, sync::LazyLock};

/// Optional, unverified protocol descriptions. No file, program or execution authority.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraints: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seeds: Vec<u32>,
}

impl ExperimentDraft {
    /// Text disclosed by the draft, in review order, excluding absent values.
    pub fn fields(&self) -> impl Iterator<Item = &str> {
        [
            self.name.as_deref(),
            self.data_scope.as_deref(),
            self.constraints.as_deref(),
            self.metric.as_deref(),
            self.unit.as_deref(),
            self.direction.as_deref(),
        ]
        .into_iter()
        .flatten()
    }

    fn validate(&self, cited: &HashSet<&str>) -> Result<()> {
        if self
            .direction
            .as_deref()
            .is_some_and(|s| !matches!(s, "higher" | "lower"))
            || self.seeds.len() > 8
            || self
                .seeds
                .iter()
                .enumerate()
                .any(|(i, seed)| self.seeds[..i].contains(seed))
        {
            return Err(invalid());
        }
        for (field, limit, is_unit) in [
            (&self.name, 128, false),
            (&self.data_scope, 512, false),
            (&self.constraints, 512, false),
            (&self.metric, 128, false),
            (&self.unit, 64, true),
        ] {
            let Some(value) = field else { continue };
            if value.len() > limit * 4 || value.chars().count() > limit {
                return Err(invalid());
            }
            check_text(value, cited)?;
            protect_secrets(value)?;
            // Single-line scientific labels, not paths, shell syntax or environment records.
            static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^[\p{L}\p{M}\p{N} ._@%+(),=≤≥±×，、。；（）～·–—-]+$")
                    .expect("protocol label")
            });
            static RATE: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^[\p{L}\p{N}]+/(?:s|sec|ms|min|h|op|query|request|item)$")
                    .expect("rate unit")
            });
            static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(concat!(
                    r"(?i:\.(?:exe|bat|cmd|com|ps1|sh|py|env|key|pem)\b|\b(?:cmd|powershell|pwsh|bash|sh|python)\s+-|",
                    r"\b(?:path|home|token|credential|api[_-]?key|password|secret|private[_-]?key)\s*=)|",
                    r"\b[A-Z][A-Z0-9]*_[A-Z0-9_]+\s*=|%[A-Za-z_][A-Za-z0-9_]*%|\.\.|--"
                )).expect("unsafe protocol text")
            });
            if !(PLAIN.is_match(value) || is_unit && RATE.is_match(value)) || UNSAFE.is_match(value)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

/// One typed suggestion. Tokens refer to this turn only, never to a path chosen by a model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Search {
        query: String,
    },
    Note {
        kind: NoteKind,
        body: String,
    },
    Hypothesis {
        hypothesis: String,
        criterion: String,
    },
    Replace {
        file: String,
        base: Revision,
        original: String,
        replacement: String,
    },
    Experiment {
        parent: Option<String>,
        variable: String,
        program: Option<String>,
        argv: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<Box<ExperimentDraft>>,
    },
    Draft {
        chapter: String,
        body: String,
    },
}

fn explicit_action<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Action>, D::Error> {
    Option::<Action>::deserialize(d)
}

/// Structured text and exact references. A missing `action` field is not an explicit null.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub text: String,
    pub sources: Vec<String>,
    #[serde(deserialize_with = "explicit_action")]
    pub action: Option<Action>,
}

fn invalid() -> DeskError {
    DeskError::Protocol(rd_core::tr!("The reply contains unauthorized citations, ambiguous passages or invalid formatting. Shown as text for review only.", "回复含未授权引用、歧义片段或格式错误，仅作待核对文本显示").into())
}

fn check_text(text: &str, cited: &HashSet<&str>) -> Result<()> {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[^A-Za-z0-9_])(S[0-9]+)\b").expect("source token"));
    if text.trim().is_empty()
        || text.contains('\0')
        || text.contains("rd:v")
        || TOKEN
            .captures_iter(text)
            .any(|cap| !cited.contains(&cap[1]))
    {
        return Err(invalid());
    }
    Ok(())
}

fn checked_edit<'a>(
    c: &'a Context,
    file: &str,
    base: Revision,
    original: &str,
) -> Result<&'a Item> {
    let item = c.get(file)?;
    let Source::Text { sha, .. } = &item.evidence.source else {
        return Err(invalid());
    };
    if item.origin != Origin::Editable
        || item.truncated
        || *sha != base
        || original.trim().is_empty()
        || item.evidence.excerpt.match_indices(original).count() != 1
    {
        return Err(invalid());
    }
    Ok(item)
}

/// Reject unknown fields, forged citations, unissued edit grants and ambiguous or stale proposals.
pub fn parse_reply(context: &Context, text: &str) -> Result<Answer> {
    protect_secrets(text)?;
    let answer: Answer = serde_json::from_str(text).map_err(|_| invalid())?;
    let mut cited = HashSet::new();
    for token in &answer.sources {
        context.get(token)?;
        if !cited.insert(token.as_str()) {
            return Err(invalid());
        }
    }
    check_text(&answer.text, &cited)?;
    let require = |token: &str| {
        if cited.contains(token) {
            Ok(())
        } else {
            Err(invalid())
        }
    };
    match &answer.action {
        Some(Action::Search { query }) => {
            check_text(query, &cited)?;
            if query.contains(['\n', '\r']) || query.contains("://") {
                return Err(invalid());
            }
        }
        Some(Action::Note { body, .. }) => check_text(body, &cited)?,
        Some(Action::Hypothesis {
            hypothesis,
            criterion,
        }) => {
            check_text(hypothesis, &cited)?;
            check_text(criterion, &cited)?;
        }
        Some(Action::Replace {
            file,
            base,
            original,
            replacement,
        }) => {
            require(file)?;
            checked_edit(context, file, *base, original)?;
            if replacement == original {
                return Err(invalid());
            }
            if !replacement.is_empty() {
                check_text(replacement, &cited)?;
            }
        }
        Some(Action::Draft { chapter, body }) => {
            require(chapter)?;
            let item = context.get(chapter)?;
            if item.origin != Origin::Editable || !item.is_chapter() {
                return Err(invalid());
            }
            check_text(body, &cited)?;
        }
        Some(Action::Experiment {
            parent,
            variable,
            program,
            argv,
            protocol,
        }) => {
            if let Some(token) = parent {
                require(token)?;
                if !matches!(context.get(token)?.evidence.source, Source::Run { .. }) {
                    return Err(invalid());
                }
            }
            check_text(variable, &cited)?;
            protect_secrets(variable)?;
            if let Some(draft) = protocol {
                if program.is_some() {
                    return Err(invalid());
                }
                draft.validate(&cited)?;
            }
            if let Some(name) = program {
                protect_secrets(name)?;
                if name.trim().is_empty()
                    || name.contains(['\0', '\n', '\r'])
                    || name.contains("://")
                {
                    return Err(invalid());
                }
            }
            for arg in argv {
                protect_secrets(arg)?;
                if arg.contains(['\0', '\n', '\r']) {
                    return Err(invalid());
                }
            }
        }
        None => {}
    }
    Ok(answer)
}

/// Recheck identity, revision and actual range against a fresh local document before presenting a diff.
pub fn replacement(doc: &Document, context: &Context, action: &Action) -> Result<Change> {
    let Action::Replace {
        file,
        base,
        original,
        replacement,
    } = action
    else {
        return Err(invalid());
    };
    let item = checked_edit(context, file, *base, original)?;
    if item.is_chapter() {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Review chapter replacements together with citations and figures.",
                "章节替换须连同引证与数值一起核对"
            )
            .into(),
        ));
    }
    let Source::Text { file, lines, .. } = &item.evidence.source else {
        return Err(invalid());
    };
    if doc.file != *file || doc.revision != Some(*base) {
        return Err(DeskError::Conflict(
            rd_core::tr!(
                "The file changed. Select the passage again and compare.",
                "所选文件已更改，请重新选择片段并比较"
            )
            .into(),
        ));
    }
    replace_selection(doc, *lines, original, replacement)
}
