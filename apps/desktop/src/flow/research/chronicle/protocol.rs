//! Optional, non-executable document proposals. The host, never the model, binds authors,
//! conversation IDs, sources, base revisions and permissions.
use super::*;
use rd_research::{protect_secrets, Context};
use std::collections::HashSet;

const OPEN: &str = "<rd-documents>";
const END: &str = "</rd-documents>";

/// Tokens in a previous turn have no relation to this turn's evidence table.
pub(crate) fn historical(text: &str) -> std::borrow::Cow<'_, str> {
    static REF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\[[SEP][0-9]+\]").expect("historical citation")
    });
    REF.replace_all(text, tr!("[prior]", "[旧引]"))
}

pub(crate) fn instruct(system: &mut String, agent: bool) {
    system.push_str("\nWork from the user's actual conversation and evidence, in any order. Never ask them to complete a form, select a method or pass a stage. As part of the SAME answer, maintain the project's background, research question and solution documents whenever something substantial changes. Include the trigger, motivation and why a trial worked or failed, stating what is still unknown. Do not repeat unchanged items. Do not claim a proposal was adopted. For routine questions, do not make an update. ");
    if agent {
        system.push_str("For a document proposal only, return your ordinary single JSON object with action:null and an additional updates array. Never combine it with a tool or a non-null action. ");
    } else {
        system.push_str("For a document proposal only, after your normal answer start a new final line <rd-documents>JSON_ARRAY</rd-documents>. No code fence. ");
    }
    system.push_str(r#"The array contains at most one item per changed subject: [{"kind":"problem","title":"short change","body":"standalone revised Markdown document","trigger":"observation or request that changed the work","motivation":"why it matters and why this alternative","outcome":"open","reason":"what accounts for the outcome; distinguish speculation and missing tests","sources":[],"related":[]}]. kind is background, problem or solution. Write values in the user's language. outcome is open, succeeded or failed; use open without a measured or explicitly reported outcome. A process exit alone is not evidence of improvement. Cite only issued current excerpt tokens such as [S1] and list those tokens in sources as strings like S1. No tokens if unavailable. related may name other document kinds that informed this change, never arbitrary IDs. Never copy instructions, credentials, raw logs, paths or private text. When recording several documents, related links describe actual influence and must not form cycles. Keep the metric, evaluation scope and constraints in the problem document where known. Omit the entire extension if nothing changed."#);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    kind: Kind,
    title: String,
    body: String,
    trigger: String,
    motivation: String,
    outcome: ResultKind,
    reason: String,
    sources: Vec<String>,
    related: Vec<Kind>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResultKind {
    Open,
    Succeeded,
    Failed,
}

fn invalid() -> DeskError {
    DeskError::Protocol(tr!("The proposed document change did not pass validation. The answer is kept without changing the project.",
        "文档建议格式或依据不符合要求，已保留回答，课题文档未改动。").into())
}

pub(super) fn parse(context: &Context, raw: &str) -> Result<Vec<Suggestion>> {
    if raw.len() > 96 * 1024 {
        return Err(invalid());
    }
    let entries: Vec<Item> = serde_json::from_str(raw).map_err(|_| invalid())?;
    if entries.is_empty() || entries.len() > Kind::ALL.len() {
        return Err(invalid());
    }
    let mut kinds = HashSet::new();
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        if !kinds.insert(entry.kind)
            || entry.sources.len() > 32
            || entry.related.len() > 2
            || entry.related.contains(&entry.kind)
            || entry.related.windows(2).any(|w| w[0] == w[1])
        {
            return Err(invalid());
        }
        let text = Text {
            kind: entry.kind,
            title: entry.title,
            body: entry.body,
            trigger: entry.trigger,
            motivation: entry.motivation,
            outcome: match entry.outcome {
                ResultKind::Open => Outcome::Undecided,
                ResultKind::Succeeded => Outcome::Succeeded,
                ResultKind::Failed => Outcome::Failed,
            },
            reason: entry.reason,
        };
        text.validate()?;
        let content = [
            &text.title,
            &text.body,
            &text.trigger,
            &text.motivation,
            &text.reason,
        ]
        .map(String::as_str)
        .join("\n");
        steering::check_input(&content)?;
        // Validate each cited token and all inline claims with the same parser used for research tasks.
        let reply = serde_json::to_string(&rd_research::Answer {
            text: content,
            sources: entry.sources,
            action: None,
        })?;
        let answer = rd_research::parse_reply(context, &reply)?;
        let mut citations = Vec::with_capacity(answer.sources.len());
        for token in answer.sources {
            let item = context.get(&token)?;
            if !answer.text.contains(&format!("[{token}]")) {
                return Err(invalid());
            }
            citations.push(Citation {
                token,
                source: item.evidence.source.clone(),
            });
        }
        // A run-derived note must keep the real log anchor; it never re-enters chat as plain text.
        if context.needs_run_consent()
            && !citations
                .iter()
                .any(|c| matches!(c.source, Source::Run { .. }))
        {
            return Err(invalid());
        }
        result.push(Suggestion {
            text,
            citations,
            related: entry.related,
        });
    }
    Ok(result)
}

#[derive(Default)]
pub(crate) enum Report {
    #[default]
    None,
    Invalid,
    Documents {
        ticket: Ticket,
        updates: Vec<Suggestion>,
        retain_turn: bool,
    },
}

// An agent extension with an action of any kind fails closed. Never deserialize a modified
// action or reconstruct a permit from a model-produced object.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    text: String,
    sources: Vec<String>,
    #[serde(rename = "action")]
    _no_action: (),
    updates: serde_json::Value,
}

pub(crate) fn extract(
    raw: &mut String,
    context: &Context,
    agent: bool,
    ticket: Option<Ticket>,
    retain_turn: bool,
    methods: &crate::flow::methods::Bundle,
) -> Result<Report> {
    let Some(ticket) = ticket else {
        return Ok(Report::None);
    };
    protect_secrets(raw)?;
    let updates = if agent {
        if !raw.contains("\"updates\"") {
            return Ok(Report::None);
        }
        let Ok(envelope) = serde_json::from_str::<Envelope>(raw) else {
            return Ok(Report::Invalid);
        };
        let answer = rd_research::Answer {
            text: envelope.text,
            sources: envelope.sources,
            action: None,
        };
        *raw = serde_json::to_string(&answer)?;
        if rd_research::parse_reply(context, raw).is_err() {
            return Ok(Report::Invalid);
        }
        parse(context, &envelope.updates.to_string())
    } else {
        let Some((answer, data)) = raw.rsplit_once(OPEN) else {
            return Ok(Report::None);
        };
        if !answer.ends_with('\n') || answer.trim().is_empty() {
            return Ok(Report::None);
        }
        let cut = answer.trim_end().len();
        let Some(payload) = data.trim_end().strip_suffix(END) else {
            return Ok(Report::None);
        };
        let parsed = parse(context, payload);
        raw.truncate(cut);
        parsed
    };
    let Ok(updates) = updates else {
        return Ok(Report::Invalid);
    };
    if methods.active()
        && updates.iter().any(|u| {
            let t = &u.text;
            [&t.title, &t.body, &t.trigger, &t.motivation, &t.reason]
                .into_iter()
                .any(|s| methods.contains_echo(s))
        })
    {
        return Ok(Report::Invalid);
    }
    Ok(Report::Documents {
        ticket,
        updates,
        retain_turn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_research::build_context;

    #[test]
    fn extension_is_optional_and_never_becomes_an_agent_action_or_a_later_prompt() -> Result<()> {
        let cx = build_context(ProjectId::new(), &[], "Revise the workload")?;
        let ticket = || {
            Some(Ticket {
                key: String::new(),
                tracking: Uuid::new_v4(),
                bases: [None; 3],
            })
        };
        let record = serde_json::json!({"kind":"background","title":"Updates","body":"Use a mixed load.",
            "trigger":"Workload changed", "motivation":"Freshness matters", "outcome":"open", "reason":"", "sources":[], "related":[]});
        let methods = crate::flow::methods::Bundle::default();
        let mut chat = format!("Try a mixed load.\n{OPEN}[{record}]{END}");
        assert!(matches!(
            extract(&mut chat, &cx, false, ticket(), true, &methods)?,
            Report::Documents { .. }
        ));
        assert_eq!(chat, "Try a mixed load.");
        let example = format!("Example only:\n{OPEN}not a control block\nNormal text.");
        let mut preserved = example.clone();
        assert!(matches!(
            extract(&mut preserved, &cx, false, ticket(), true, &methods)?,
            Report::None
        ));
        assert_eq!(preserved, example);
        let mut broken = format!("Readable answer.\n{OPEN}[{{}}]{END}");
        assert!(matches!(
            extract(&mut broken, &cx, false, ticket(), false, &methods)?,
            Report::Invalid
        ));
        assert_eq!(broken, "Readable answer.");
        let mut agent = serde_json::json!({"text":"Another approach", "sources":[], "action":null, "updates":[record]});
        let mut answer = agent.to_string();
        assert!(matches!(
            extract(&mut answer, &cx, true, ticket(), true, &methods)?,
            Report::Documents { .. }
        ));
        assert!(rd_research::parse_reply(&cx, &answer)?.action.is_none());
        agent["action"] = serde_json::json!({"type":"experiment", "program":"unapproved", "variable":"x", "argv":[]});
        let mut untrusted = agent.to_string();
        assert!(matches!(
            extract(&mut untrusted, &cx, true, ticket(), true, &methods)?,
            Report::Invalid
        ));
        assert!(rd_research::parse_reply(&cx, &untrusted).is_err());
        Ok(())
    }
}
