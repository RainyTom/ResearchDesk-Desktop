//! Choose an answer format from the user's own words and current selection. This never grants
//! material access, selects a file, approves a model request or schedules a process.
use super::Choices;
use crate::flow::methods::TurnScope;
use rd_core::Source;
use rd_research::Goal;
use regex::Regex;
use std::sync::LazyLock;

pub(crate) fn wants_experiment(query: &str) -> bool {
    static DIRECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?ix)(?:设计|拟定|创建|发起|安排|准备|配置|跑一?(?:组|轮|次|下)?|规划|生成|做一?(?:组|轮|次)?|改成|补一?(?:组|轮))[^。！？；\n]{0,24}(?:实验|对照组|消融|评测|基准测试)|",
        r"(?:实验|消融|评测)(?:协议|配置|设计|草案|计划|方案)(?:$|[。！：:，,\s])|",
        r"\b(?:design|set\s+up|prepare|draft|create|run|plan|propose|schedule)\b[^.?!;\n]{0,55}\b(?:experiments?|evaluation|benchmarks?|ablation|trials?|controlled\s+tests?)\b"
    )).unwrap()
    });
    static STOP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?i)(?:(?:先)?不(?:要|需|必|用|做|跑)|别|禁止|避免|无需|只(?:想|需|解释|分析|看|讨论)|如何|怎样|怎么|为什么|有没有|什么是|例如|举例|翻译|润色|引用|讲解|解释|总结|复述|回顾)|",
        r"\b(?:do\s+not|don['’]t|no|avoid|without|only|whether|explain|describe|why|how|what|translate|summari[sz]e|previous|example)\b"
    )).unwrap()
    });
    !query.trim().is_empty() && DIRECT.is_match(query) && !STOP.is_match(query)
}

pub(crate) fn goal(input: &Choices) -> Goal {
    // Explicit material operations (e.g. page extraction) keep their original protocol.
    if input.goal != Goal::Ask {
        return input.goal;
    }
    if input.pages {
        return Goal::Notes;
    }
    if input.files.iter().any(|f| f.editable) {
        return Goal::Code;
    }
    if wants_experiment(&input.query) {
        return Goal::Improve;
    }
    let q = input.query.to_ascii_lowercase();
    let any = |words: &[&str]| words.iter().any(|word| q.contains(word));
    if any(&[
        "起草",
        "撰写",
        "润色",
        "写一段",
        "写进论文",
        "写成",
        "draft a section",
        "write a paragraph",
        "manuscript",
        "rewrite this",
    ]) {
        Goal::Writing
    } else if input
        .evidence
        .iter()
        .any(|e| matches!(e.source, Source::Run { .. }))
    {
        Goal::Analyse
    } else if any(&[
        "笔记",
        "精读报告",
        "整理成文档",
        "reading note",
        "take notes",
    ]) {
        Goal::Notes
    } else if any(&["复现", "修改代码", "reproduce", "implementation change"]) {
        Goal::Code
    } else if any(&[
        "对比",
        "比较",
        "对照",
        "异同",
        "compare",
        "contrast",
        "differences between",
    ]) {
        Goal::Compare
    } else if any(&[
        "优化",
        "改进",
        "瓶颈",
        "退化",
        "improve",
        "optimize",
        "regression",
        "bottleneck",
    ]) {
        Goal::Improve
    } else {
        Goal::Ask
    }
}

pub(super) fn lens(choices: &Choices) -> TurnScope {
    match goal(choices) {
        Goal::Writing => TurnScope::Writing,
        Goal::Compare => TurnScope::Comparison,
        Goal::Code | Goal::Improve | Goal::Analyse => TurnScope::Experiment,
        Goal::Notes => TurnScope::Reading,
        _ if choices.papers.len() > 1 => TurnScope::Comparison,
        _ if !choices.papers.is_empty() || !choices.evidence.is_empty() => TurnScope::Reading,
        _ => TurnScope::Project,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_direct_user_request_uses_the_experiment_proposal_protocol() {
        for query in [
            "为 HNSW 设计一组消融实验，固定召回率",
            "请帮我安排一次延迟对照实验",
            "Prepare a controlled experiment for the cache",
            "Set up an ablation",
            "请起草一份实验方案",
        ] {
            assert!(wants_experiment(query), "{query}");
        }
        for query in [
            "只解释论文为什么做消融实验",
            "他们怎么设计实验？",
            "不要运行实验，只给我分析",
            "请总结这份实验设计",
            "How did they design the experiment?",
            "Don't run experiments",
            "What makes a controlled trial?",
            "The experiments failed.",
        ] {
            assert!(!wants_experiment(query), "{query}");
        }
        let mut draft = Choices {
            query: "比较这两篇论文的评估方法".into(),
            ..Default::default()
        };
        assert_eq!(goal(&draft), Goal::Compare);
        draft.query = "请据此撰写实验结果段落".into();
        assert_eq!(goal(&draft), Goal::Writing);
        draft.query = "请起草一份实验方案".into();
        assert_eq!(goal(&draft), Goal::Improve);
        draft.query = "准备一组对照实验".into();
        assert_eq!(goal(&draft), Goal::Improve);
        assert!(
            draft.evidence.is_empty()
                && draft.papers.is_empty()
                && draft.files.is_empty()
                && draft.goal == Goal::Ask
        );
    }
}
