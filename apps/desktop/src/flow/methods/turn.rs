//! Turn-local analytical guidance. Never inspect attachments, prior messages or local catalogs.
use super::{builtins::Builtin, Bundle, Kind, MAX_METHOD_BYTES, MAX_SKILLS};
use rd_core::Result;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnScope {
    General,
    Reading,
    Comparison,
    Project,
    Experiment,
    Writing,
}

// English cues must not match inside identifiers or other words (e.g. review in preview).
fn has_phrase(text: &str, phrase: &str) -> bool {
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let bytes = text.as_bytes();
    text.match_indices(phrase).any(|(at, _)| {
        (!phrase.as_bytes().first().is_some_and(word) || at == 0 || !word(&bytes[at - 1]))
            && (!phrase.as_bytes().last().is_some_and(word)
                || !bytes.get(at + phrase.len()).is_some_and(word))
    })
}

impl Bundle {
    /// Derive a fresh turn from explicit preferences only. These hints cannot select a tool,
    /// model, permission, source or output schema, even when several intents overlap.
    pub(crate) fn for_turn(&self, query: &str, scope: TurnScope) -> Result<Bundle> {
        let mut turn = Self {
            items: self.items.clone(),
            ..Self::default()
        };
        let query = query.trim();
        if query.is_empty() {
            return Ok(turn);
        }
        let lower;
        let text = if query.bytes().any(|b| b.is_ascii_uppercase()) {
            lower = query.to_ascii_lowercase();
            &lower[..]
        } else {
            query
        };
        let asks = |cues: &[&str]| cues.iter().any(|cue| has_phrase(text, cue));
        let reading = matches!(scope, TurnScope::Reading | TurnScope::Comparison);
        let critique = asks(&[
            "critique",
            "peer review",
            "weaknesses",
            "counterexample",
            "counterexamples",
            "what's wrong",
            "审稿",
            "评审",
            "挑错",
            "反驳",
            "反例",
            "薄弱",
            "漏洞",
            "局限",
            "缺陷",
        ]) || ((reading || scope == TurnScope::Project)
            && asks(&[
                "review",
                "limitations",
                "why did it fail",
                "问题在哪",
                "不足",
                "为什么失败",
            ]));
        let verify = asks(&[
            "verify",
            "fact check",
            "fact-check",
            "check the evidence",
            "supported by",
            "is it true",
            "核实",
            "核对",
            "核查",
            "核验",
            "验证",
            "查证",
            "有依据",
            "有证据",
            "靠谱吗",
            "成立吗",
        ]);
        let compare = asks(&[
            "compare",
            "contrast",
            "comparison",
            "differences",
            "difference between",
            "vs",
            "versus",
            "which is better",
            "对比",
            "比较一下",
            "比较这",
            "比较两",
            "异同",
            "差异",
            "区别",
            "有什么不同",
            "哪个更",
        ]) || (scope == TurnScope::Comparison
            && asks(&[
                "both",
                "agree",
                "disagree",
                "which",
                "两篇",
                "各自",
                "一致吗",
                "比较",
            ]));
        let explain = asks(&[
            "explain",
            "define",
            "distinguish",
            "what does",
            "how does",
            "what is meant",
            "解释",
            "辨析",
            "怎么理解",
            "什么意思",
            "如何理解",
            "什么是",
            "原理",
            "怎么工作",
        ]) || (reading && asks(&["what is", "how do", "指的是", "是什么"]));
        let experiment = scope == TurnScope::Experiment
            || asks(&[
                "optimize",
                "optimise",
                "reproduce",
                "replicate",
                "ablation",
                "design an experiment",
                "design a trial",
                "propose a trial",
                "run an experiment",
                "propose an experiment",
                "next experiment",
                "run a trial",
                "speed up",
                "优化",
                "复现",
                "消融",
                "设计实验",
                "设计一个实验",
                "实验设计",
                "实验方案",
                "做实验",
                "跑实验",
                "怎么验证",
                "如何验证",
            ])
            || (scope == TurnScope::Project
                && asks(&[
                    "try next",
                    "test this",
                    "benchmark",
                    "下一组实验",
                    "怎么测",
                    "下一步试",
                ]));
        let writing = scope == TurnScope::Writing
            || asks(&[
                "draft",
                "rewrite",
                "polish",
                "write a section",
                "write an abstract",
                "into a paragraph",
                "起草",
                "改写",
                "润色",
                "写一段",
                "撰写",
                "写成",
                "写摘要",
                "写引言",
            ]);

        // Prefer the requested operation over incidental context. A paper selection alone
        // is not a comparison, and mentioning a topic does not start a workflow.
        let role = if critique {
            Some(Builtin::Reviewer)
        } else if experiment {
            Some(Builtin::Reproduction)
        } else if writing
            || (reading
                && asks(&[
                    "summarize",
                    "summarise",
                    "summary",
                    "main idea",
                    "why",
                    "概括",
                    "总结",
                    "精读",
                    "为什么",
                    "讲了什么",
                ]))
        {
            Some(Builtin::Literature)
        } else {
            None
        };
        let aligned = experiment
            || (compare
                && asks(&[
                    "baseline",
                    "metrics",
                    "performance",
                    "improvement",
                    "faster",
                    "基线",
                    "指标",
                    "性能",
                    "提升",
                    "更快",
                ]));
        let candidates = [
            role,
            compare.then_some(Builtin::Comparison),
            verify.then_some(Builtin::Verification),
            explain.then_some(Builtin::Concept),
            critique.then_some(Builtin::Counterexample),
            aligned.then_some(Builtin::Baseline),
        ];
        let mut slots = MAX_SKILLS - self.skills();
        let mut bytes = MAX_METHOD_BYTES - self.bytes();
        for hint in candidates.into_iter().flatten() {
            let recipe = hint.recipe();
            if (recipe.kind == Kind::Skill && slots == 0)
                || recipe.body.len() > bytes
                || turn.all().any(|r| {
                    r.id == recipe.id
                        || r.body.trim() == recipe.body.as_ref()
                        || (r.kind == recipe.kind
                            && (r.kind == Kind::Agent
                                || r.title.eq_ignore_ascii_case(&recipe.title)))
                })
            {
                continue;
            }
            recipe.validate()?;
            if recipe.kind == Kind::Skill {
                slots -= 1;
            }
            bytes -= recipe.body.len();
            turn.implicit.push(recipe);
            if turn.implicit.len() == 2 {
                break;
            }
        }
        Ok(turn)
    }
}
