//! Preserve explicit research decisions even with a plain-text provider. Only a direct
//! instruction or a validated experiment draft can supply this fallback; routine replies do not.
use super::*;
use rd_research::{Action, Context};
use regex::Regex;
use std::sync::LazyLock;

pub(crate) fn first_clause(text: &str) -> &str {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.starts_with('#') && line.chars().any(char::is_alphanumeric))
        .unwrap_or("");
    for (at, ch) in line.char_indices() {
        let end = at + ch.len_utf8();
        if matches!(ch, '。' | '！' | '？' | '；')
            || (matches!(ch, '.' | '!' | '?') && line[end..].starts_with(char::is_whitespace))
        {
            return line[..end].trim();
        }
    }
    line
}

fn explicit_kind(query: &str) -> Option<Kind> {
    static CHANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?i)^(?:(?:请|帮我|麻烦|把|将|我们|现在|给我|这次|咱们|一下|重新|先|的|这个|课题|研究|项目|\s)){0,12}",
        r"(?:(?:更新|改写|调整|记录|修改|整理|梳理|改为|改成|确定|明确|收窄|补充|形成|拟定|提出)(?:一下|这个|我们的|当前|新的|的|课题|研究|项目|本次|这份|这条|初步|一个|基础|优化|改进|实验|对照|检索|\s){0,8}(背景|场景|问题|方案|思路)|",
        r"(?:把|将)?(?:研究|课题)?(背景|场景|问题|方案|思路)(?:改为|改成|调整为|更新为|收窄到|是|：|:))|",
        r"(?i)^\s*(?:please\s+)?(?:update|define|revise|change|document|record|rewrite|narrow)\s+(?:our\s+|the\s+|this\s+|research\s+|project\s+){0,4}(background|problem|question|design|approach|solution)\b"
    )).expect("explicit revision")
    });
    let found = CHANGE.captures(query.trim())?;
    let subject = found
        .iter()
        .skip(1)
        .flatten()
        .next()?
        .as_str()
        .to_ascii_lowercase();
    match subject.as_str() {
        "背景" | "场景" | "background" => Some(Kind::Background),
        "问题" | "problem" | "question" => Some(Kind::Question),
        _ => Some(Kind::Approach),
    }
}

fn clipped(text: &str, limit: usize) -> String {
    let end = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(i, _)| i);
    text[..end].trim().to_owned()
}

fn experiment_text(variable: &str, protocol: Option<&rd_research::ExperimentDraft>) -> String {
    use std::fmt::Write;
    let mut body = format!(
        "{}\n\n- {}: {variable}",
        tr!("Proposed experiment · not run", "实验提案 · 尚未运行"),
        tr!("Variable", "自变量")
    );
    if let Some(plan) = protocol {
        for (key, value) in [
            (tr!("Protocol", "评测协议"), &plan.name),
            (tr!("Data", "数据范围"), &plan.data_scope),
            (tr!("Controls", "固定条件"), &plan.constraints),
            (tr!("Metric", "主指标"), &plan.metric),
            (tr!("Unit", "单位"), &plan.unit),
            (tr!("Direction", "指标方向"), &plan.direction),
        ] {
            if let Some(value) = value {
                let _ = write!(body, "\n- {key}: {value}");
            }
        }
        if !plan.seeds.is_empty() {
            let _ = write!(body, "\n- {}: {:?}", tr!("Seeds", "种子"), plan.seeds);
        }
    }
    body
}

pub(crate) fn from_answer(
    ticket: Ticket,
    context: &Context,
    answer: &str,
    action: Option<&Action>,
    retain_turn: bool,
) -> protocol::Report {
    // Never turn a file suggestion, JSON fallback or raw log into a document.
    let answer = answer.trim();
    if answer.is_empty()
        || answer.len() > 64 * 1024
        || answer.starts_with(['{', '['])
            && serde_json::from_str::<serde_json::Value>(answer).is_ok()
        || answer.contains("<rd-documents>")
        || context.needs_run_consent()
        || !context
            .items
            .iter()
            .all(|i| matches!(i.evidence.source, Source::Pdf { .. }))
    {
        return protocol::Report::None;
    }
    let kind = match action {
        Some(Action::Experiment { .. }) => Kind::Approach,
        Some(_) => return protocol::Report::None,
        None => match explicit_kind(&context.query) {
            Some(kind) => kind,
            None => return protocol::Report::None,
        },
    };
    let brief = first_clause(answer);
    if brief.is_empty()
        || steering::check_input(answer).is_err()
        || steering::check_input(&context.query).is_err()
    {
        return protocol::Report::None;
    }
    let (title, body, trigger) = match action {
        Some(Action::Experiment {
            variable, protocol, ..
        }) => {
            let name = protocol
                .as_ref()
                .and_then(|p| p.name.as_deref())
                .unwrap_or(variable);
            (
                clipped(name, 120),
                experiment_text(variable, protocol.as_deref()),
                tr!(
                    "A controlled experiment was proposed in this conversation.",
                    "本轮对话提出了新的对照实验。"
                )
                .to_owned(),
            )
        }
        _ => {
            // Do not duplicate an unstructured conversation in a document. Keep only a distinct
            // decision clause and specifically labeled rationale, never the original question.
            if brief == answer || brief == context.query.trim() || brief.chars().count() > 384 {
                return protocol::Report::None;
            }
            let subject = kind.label();
            let trigger = rd_core::trf!(
                "Requested a revision to {subject} in this conversation.",
                "本轮对话要求修订{subject}。"
            );
            (clipped(brief, 120), brief.to_owned(), trigger)
        }
    };
    // Quote the actual reason if given, rather than inventing a cause or a verification result.
    let rationale = answer.lines().map(str::trim).find_map(|s| {
        let s = s.trim_start_matches(['#', '*', '-', ' ']);
        [
            "动机：",
            "修改动机：",
            "理由：",
            "原因：",
            "Motivation:",
            "Rationale:",
            "Reason:",
        ]
        .into_iter()
        .find_map(|p| s.strip_prefix(p))
        .map(|s| s.trim_start_matches(['*', ' ']))
        .filter(|s| !s.is_empty())
    });
    let motivation = rationale
        .map(|s| clipped(first_clause(s), 384))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            tr!(
                "The response did not state a separate motivation.",
                "本轮回答未单独说明动机。"
            )
            .into()
        });
    let sources: Vec<_> = context
        .items
        .iter()
        .filter(|item| {
            let marker = format!("[{}]", item.token);
            body.contains(&marker) || title.contains(&marker) || motivation.contains(&marker)
        })
        .map(|item| item.token.as_str())
        .collect();
    let proposed = serde_json::json!([{"kind":kind,"title":title,"trigger":trigger,"motivation":motivation,
        "body":body,"reason":"","outcome":"open","sources":sources,"related":[]}]);
    match protocol::parse(context, &proposed.to_string()) {
        Ok(updates) => protocol::Report::Documents {
            ticket,
            updates,
            retain_turn,
        },
        Err(_) => protocol::Report::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordinary_questions_never_become_revisions_and_explicit_decisions_exclude_the_transcript(
    ) -> Result<()> {
        let id = ProjectId::new();
        let ticket = || Ticket {
            key: String::new(),
            tracking: id.0,
            bases: [None; 3],
        };
        let answer = "将应用场景限定在有增量写入的近邻图。\n动机：纯只读负载无法观察更新成本。";
        for question in [
            "为什么更新背景？",
            "不要更新问题",
            "解释什么是搜索参数",
            "How to update the problem?",
        ] {
            let c = rd_research::build_context(id, &[], question)?;
            assert!(matches!(
                from_answer(ticket(), &c, answer, None, false),
                protocol::Report::None
            ));
        }
        for (question, kind) in [
            ("更新课题背景，考虑增量写入。", Kind::Background),
            ("请把研究问题改成检索延迟", Kind::Question),
            ("Revise our approach to indexing", Kind::Approach),
        ] {
            let c = rd_research::build_context(id, &[], question)?;
            let protocol::Report::Documents { updates, .. } =
                from_answer(ticket(), &c, answer, None, false)
            else {
                panic!("{question}")
            };
            let note = &updates[0].text;
            assert_eq!(note.kind, kind);
            assert_eq!(note.body, first_clause(answer));
            assert_ne!(note.trigger, question);
            assert_ne!(note.body, answer);
            assert_eq!(note.motivation, "纯只读负载无法观察更新成本。");
            assert_eq!(note.outcome, Outcome::Undecided);
        }
        assert_eq!(
            first_clause("# Summary\n\nCheck 1.25 ms. Next"),
            "Check 1.25 ms."
        );
        Ok(())
    }
}
