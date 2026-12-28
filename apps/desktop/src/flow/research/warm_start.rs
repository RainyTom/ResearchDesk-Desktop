//! AI-guided Warm Start initialization. Plans are drafts until the user clicks Apply:
//! parsing never writes project prefs, project documents or files on its own.
use super::Project;
use super::chronicle::{Kind, Text};
use super::locations::Locations;
use super::steering::clean_hint;
use super::versions::Outcome;
use rd_core::{DeskError, Result, tr};
use rd_research::protect_secrets;
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};

pub(crate) const OPEN: &str = "<rd-warm-start>";
pub(crate) const END: &str = "</rd-warm-start>";
const SESSION_KEY: &str = "warm-start";

const fn default_true() -> bool {
    true
}

fn clean_body(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars * 2));
    for ch in text.chars() {
        if ch == '\n' || ch == '\t' {
            out.push(ch);
        } else if !ch.is_control()
            && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            out.push(ch);
        }
    }
    let cleaned = out.replace("rd:v", "version ");
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(max_chars).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Item {
    pub name: String,
    pub rationale: String,
    pub chosen: bool,
}

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Name(String),
            Full {
                name: String,
                #[serde(default)]
                rationale: String,
                #[serde(default = "default_true")]
                chosen: bool,
            },
        }
        Ok(match Repr::deserialize(d)? {
            Repr::Name(name) => Self {
                name,
                rationale: String::new(),
                chosen: true,
            },
            Repr::Full {
                name,
                rationale,
                chosen,
            } => Self {
                name,
                rationale,
                chosen,
            },
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Coding {
    pub stack: String,
    pub strategy: String,
    pub modules: String,
    pub evaluator: String,
    pub milestone: String,
}

impl Coding {
    fn from_untagged(repr: CodingRepr) -> Self {
        match repr {
            CodingRepr::Text(text) => Self {
                strategy: text,
                ..Self::default()
            },
            CodingRepr::Full(fields) => fields,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CodingRepr {
    Text(String),
    Full(Coding),
}

#[derive(Deserialize)]
#[serde(default)]
struct RawPlan {
    #[serde(alias = "question")]
    problem: String,
    #[serde(alias = "context")]
    scenario: String,
    #[serde(alias = "primary_metric")]
    metric: String,
    baselines: Vec<Item>,
    datasets: Vec<Item>,
    coding: Option<CodingRepr>,
}

impl Default for RawPlan {
    fn default() -> Self {
        Self {
            problem: String::new(),
            scenario: String::new(),
            metric: String::new(),
            baselines: Vec::new(),
            datasets: Vec::new(),
            coding: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Plan {
    pub problem: String,
    pub scenario: String,
    pub metric: String,
    pub baselines: Vec<Item>,
    pub datasets: Vec<Item>,
    pub coding: Coding,
}

fn clean_items(items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .map(|item| Item {
            name: clean_body(&item.name, 120),
            rationale: clean_body(&item.rationale, 600),
            chosen: item.chosen,
        })
        .filter(|item| !item.name.trim().is_empty())
        .take(8)
        .collect()
}

impl Plan {
    fn from_raw(raw: RawPlan) -> Result<Self> {
        let coding = raw.coding.map(Coding::from_untagged).unwrap_or_default();
        let plan = Self {
            problem: clean_body(&raw.problem, 600),
            scenario: clean_body(&raw.scenario, 800),
            metric: clean_body(&raw.metric, 240),
            baselines: clean_items(raw.baselines),
            datasets: clean_items(raw.datasets),
            coding: Coding {
                stack: clean_body(&coding.stack, 600),
                strategy: clean_body(&coding.strategy, 1200),
                modules: clean_body(&coding.modules, 1200),
                evaluator: clean_body(&coding.evaluator, 1200),
                milestone: clean_body(&coding.milestone, 800),
            },
        };
        plan.validate()?;
        Ok(plan)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.problem.trim().is_empty() || self.baselines.len() > 8 || self.datasets.len() > 8 {
            return Err(DeskError::Invalid(
                tr!(
                    "A Warm Start plan needs a problem statement and at most 8 items per list.",
                    "Warm Start 方案需要明确的研究定位，且每类列表不超过 8 项。"
                )
                .into(),
            ));
        }
        let mut fields = vec![
            self.problem.as_str(),
            self.scenario.as_str(),
            self.metric.as_str(),
            self.coding.stack.as_str(),
            self.coding.strategy.as_str(),
            self.coding.modules.as_str(),
            self.coding.evaluator.as_str(),
            self.coding.milestone.as_str(),
        ];
        for item in self.baselines.iter().chain(&self.datasets) {
            fields.push(&item.name);
            fields.push(&item.rationale);
        }
        for field in fields {
            protect_secrets(field)?;
        }
        Ok(())
    }

    pub fn to_manual(&self) -> ManualDraft {
        let lines = |items: &[Item]| {
            items
                .iter()
                .map(|item| {
                    if item.rationale.trim().is_empty() {
                        item.name.clone()
                    } else {
                        format!("{} | {}", item.name, item.rationale)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        ManualDraft {
            problem: self.problem.clone(),
            scenario: self.scenario.clone(),
            metric: self.metric.clone(),
            baselines: lines(&self.baselines),
            datasets: lines(&self.datasets),
            stack: self.coding.stack.clone(),
            strategy: self.coding.strategy.clone(),
            modules: self.coding.modules.clone(),
            evaluator: self.coding.evaluator.clone(),
            milestone: self.coding.milestone.clone(),
        }
    }

    pub fn from_manual(draft: &ManualDraft) -> Result<Self> {
        let parse_items = |text: &str| -> Vec<Item> {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| {
                    let (name, rationale) = line
                        .split_once('|')
                        .or_else(|| line.split_once("—"))
                        .map_or((line, ""), |(a, b)| (a.trim(), b.trim()));
                    Item {
                        name: name.to_owned(),
                        rationale: rationale.to_owned(),
                        chosen: true,
                    }
                })
                .collect()
        };
        Self::from_raw(RawPlan {
            problem: draft.problem.clone(),
            scenario: draft.scenario.clone(),
            metric: draft.metric.clone(),
            baselines: parse_items(&draft.baselines),
            datasets: parse_items(&draft.datasets),
            coding: Some(CodingRepr::Full(Coding {
                stack: draft.stack.clone(),
                strategy: draft.strategy.clone(),
                modules: draft.modules.clone(),
                evaluator: draft.evaluator.clone(),
                milestone: draft.milestone.clone(),
            })),
        })
    }

    fn chosen_names(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .filter(|i| i.chosen)
            .map(|i| i.name.trim().to_owned())
            .collect()
    }

    fn clean_purpose(text: &str, limit: usize) -> String {
        clean_hint(text, limit)
            .chars()
            .filter(|c| !matches!(c, '/' | '\\') && !c.is_control())
            .take(limit)
            .collect::<String>()
            .trim()
            .to_owned()
    }

    /// Merge the user-approved draft into project brief and folder guidance.
    pub(crate) fn apply_to_prefs(&self, prefs: &mut Project) -> Result<()> {
        self.validate()?;
        let question = clean_hint(&self.problem, 384);
        prefs.question = question;
        if !self.scenario.trim().is_empty() {
            prefs.scenario = clean_body(&self.scenario, 400);
        }
        if !self.metric.trim().is_empty() {
            prefs.metric = clean_hint(&self.metric, 96);
        }
        let strategy = Self::clean_purpose(&self.coding.strategy, 80);
        let baselines = Self::clean_purpose(&Self::chosen_names(&self.baselines).join("、"), 96);
        let datasets = Self::clean_purpose(&Self::chosen_names(&self.datasets).join("、"), 96);
        if !strategy.is_empty() {
            let base = Locations::purpose(&prefs.locations, 0).to_owned();
            prefs.locations.details[0].purpose =
                Self::clean_purpose(&format!("{base}；实现路线：{strategy}"), 240);
        }
        if !baselines.is_empty() {
            let base = Locations::purpose(&prefs.locations, 2).to_owned();
            prefs.locations.details[2].purpose =
                Self::clean_purpose(&format!("{base}；已选基线：{baselines}"), 240);
        }
        if !datasets.is_empty() {
            let base = Locations::purpose(&prefs.locations, 3).to_owned();
            prefs.locations.details[3].purpose =
                Self::clean_purpose(&format!("{base}；已选数据集：{datasets}"), 240);
        }
        prefs.check_brief()?;
        prefs.locations.validate_links()?;
        Ok(())
    }

    /// Project-local history documents saved only after explicit Apply. No vault files touched.
    pub(crate) fn history_texts(&self) -> Vec<Text> {
        let chosen_block = |title: &str, items: &[Item]| -> String {
            let chosen = items.iter().filter(|i| i.chosen);
            let mut body = format!("### {title}\n\n");
            let mut count = 0;
            for item in chosen {
                count += 1;
                body.push_str(&format!("- **{}**：{}\n", item.name, item.rationale));
            }
            if count == 0 {
                body.push_str("- （未勾选）\n");
            }
            body
        };
        let question_body = format!(
            "# 研究定位\n\n{}\n\n## 场景与资源边界\n\n{}\n\n## 主指标\n\n{}",
            self.problem, self.scenario, self.metric
        );
        let approach_body = format!(
            "# Warm Start 准备方案\n\n{}\n{}\n### 编码方案\n\n- 技术栈：{}\n- 实现策略：{}\n- 模块划分：{}\n- 评测契约：{}\n- 首个里程碑：{}\n",
            chosen_block("基线", &self.baselines),
            chosen_block("数据集", &self.datasets),
            self.coding.stack,
            self.coding.strategy,
            self.coding.modules,
            self.coding.evaluator,
            self.coding.milestone,
        );
        let background_body = format!(
            "# 课题背景与边界\n\n{}\n\n## 主指标与约束\n\n{}",
            self.scenario, self.metric
        );
        let clip = |text: &str, n: usize| -> String { text.chars().take(n).collect() };
        let make = |kind: Kind, title: String, body: String| Text {
            kind,
            title: clip(&title, 100),
            body,
            trigger: "Warm Start 初始化引导，用户在准备卡片中确认采纳".into(),
            motivation:
                "在课题启动阶段明确研究定位、基线、数据集与编码方案，作为后续对照与实验设计的起点。"
                    .into(),
            outcome: Outcome::Undecided,
            reason: String::new(),
        };
        vec![
            make(
                Kind::Background,
                "Warm Start · 场景与约束".into(),
                background_body,
            ),
            make(
                Kind::Question,
                clip(&self.problem.replace('\n', " "), 60),
                question_body,
            ),
            make(
                Kind::Approach,
                "Warm Start · 基线、数据与编码方案".into(),
                approach_body,
            ),
        ]
    }
}

/// Extract and strip the last complete `<rd-warm-start>` block from a model answer.
/// Only pure data validation happens here; nothing is written or applied.
pub(crate) fn extract(raw: &mut String) -> Option<Plan> {
    let start = raw.rfind(OPEN)?;
    let after_open = start + OPEN.len();
    let rel_end = raw.get(after_open..)?.find(END)?;
    let end = after_open + rel_end;
    let inner = raw.get(after_open..end)?.trim().to_owned();
    raw.replace_range(start..end + END.len(), "");
    while raw.ends_with("\n\n\n") {
        raw.pop();
    }
    let trimmed_end = raw.trim_end().len();
    raw.truncate(trimmed_end);
    let parse_raw = |text: &str| serde_json::from_str::<RawPlan>(text).ok();
    let raw_plan = parse_raw(&inner).or_else(|| {
        let first = inner.find('{')?;
        let last = inner.rfind('}')?;
        (last > first)
            .then(|| parse_raw(&inner[first..=last]))
            .flatten()
    })?;
    Plan::from_raw(raw_plan).ok()
}

pub(crate) const SYSTEM_RULES: &str = "\n[Warm Start mode] This session guides the initialization of a new or unframed research project. Ignore any earlier rule saying not to turn questions into a research plan: here a concrete research preparation plan IS the requested deliverable. Never ask the user to fill a form or pass stages. Give an opinionated, concrete draft now based on the project name, template folders and anything the user said, using real well-known methods and datasets (never invent method or dataset names; mark recalled numbers as unverified). Write in Chinese, keeping method/dataset/tool names in original form. Structure the Markdown answer with four sections: 1) 研究定位与场景 (problem, scope, one primary metric with direction); 2) 基线 (3-5 concrete methods: strong modern reference, classical/simple reference, ablation anchors, with rationale); 3) 数据集与评测 (2-4 concrete datasets with scale, split/query protocol and fit); 4) 编码方案 (language and libraries, adapt official baseline repo vs clean modular rewrite, module layout mapped to the template folders, evaluator CLI contract with args, JSONL stdout carrying step and metric values and fixed seed, and the smallest first reproducible milestone). End with at most 3 high-leverage questions for the user explaining what each answer changes. Do NOT output <rd-documents>, rd-propose markers or tool/action JSON. End the whole reply with a new line <rd-warm-start> followed by ONE JSON object (no code fence) and </rd-warm-start>. The JSON object keys are: problem (string, <=160 chars, plain text), scenario (string, <=240 chars), metric (string, e.g. recall@10 越大越好), baselines (array of {\"name\":\"...\",\"rationale\":\"...\"}), datasets (array of {\"name\":\"...\",\"rationale\":\"...\"}), coding (object with string keys \"stack\",\"strategy\",\"modules\",\"evaluator\",\"milestone\"). JSON strings must not contain <, >, backticks, http URLs or absolute local paths. On follow-up turns, revise the plan per the user's feedback and always emit the complete updated <rd-warm-start> JSON block again.";

pub(crate) fn opening_prompt(
    project_name: &str,
    seed: &str,
    folders: &[(String, String, String)],
) -> String {
    let mut prompt = format!(
        "请为课题「{project_name}」做一次 Warm Start 初始化引导，帮我做好充足的研究准备：用什么基线、什么数据集、什么编码方案。"
    );
    let seed = seed.trim();
    if !seed.is_empty() {
        prompt.push_str(&format!("\n\n我已给出的初始方向：{seed}"));
    } else {
        prompt.push_str("\n\n我还没有写死研究问题。请先根据课题名称和领域常识给出最合理的切入定位草案，再在末尾问我真正会影响选择的 2-3 个关键问题。");
    }
    if !folders.is_empty() {
        let list = folders
            .iter()
            .take(8)
            .map(|(name, label, purpose)| format!("{name}（{label}：{purpose}）"))
            .collect::<Vec<_>>()
            .join("、");
        prompt.push_str(&format!(
            "\n\n课题模板已规划的目录职责（编码方案请映射到这些目录）：{list}"
        ));
    }
    prompt.push_str("\n\n请直接给出具体、可落地的准备草案（基线、数据集、指标口径、编码与评测方案、首个最小可复现里程碑），不要只给空泛清单，并附上约定格式的结构化方案块。");
    prompt
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ManualDraft {
    pub problem: String,
    pub scenario: String,
    pub metric: String,
    pub baselines: String,
    pub datasets: String,
    pub stack: String,
    pub strategy: String,
    pub modules: String,
    pub evaluator: String,
    pub milestone: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Session {
    pub active: bool,
    pub applied: bool,
    pub expanded: bool,
    pub seed: String,
    pub plan: Option<Plan>,
    #[serde(skip)]
    pub editing: bool,
    #[serde(skip)]
    pub manual: ManualDraft,
    #[serde(skip)]
    pub auto_started: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            active: false,
            applied: false,
            expanded: true,
            seed: String::new(),
            plan: None,
            editing: false,
            manual: ManualDraft::default(),
            auto_started: false,
        }
    }
}

impl Session {
    pub fn load(store: &Store, key: &str) -> Self {
        store
            .get::<Self>(Table::Session, key, SESSION_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save(&self, store: &Store, key: &str) {
        let _ = store.put(Table::Session, key, SESSION_KEY, self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::research::steering::clean_hint;

    #[test]
    fn extracts_block_and_leaves_document_tag_last_for_protocol_extract() {
        let mut raw = "这是准备草案正文。\n<rd-warm-start>\n{\"problem\":\"图检索延迟与召回权衡\",\"metric\":\"recall@10 越大越好\",\"baselines\":[\"HNSW\",{\"name\":\"IVF-PQ\",\"rationale\":\"经典量化基线\"}],\"datasets\":[\"SIFT1M\"],\"coding\":\"Rust 模块化实现\"}\n</rd-warm-start>".to_owned();
        let plan = extract(&mut raw).expect("valid plan");
        assert_eq!(raw, "这是准备草案正文。");
        assert_eq!(plan.problem, "图检索延迟与召回权衡");
        assert_eq!(plan.baselines.len(), 2);
        assert!(plan.baselines[0].chosen && plan.baselines[0].rationale.is_empty());
        assert_eq!(plan.baselines[1].name, "IVF-PQ");
        assert_eq!(plan.coding.strategy, "Rust 模块化实现");
    }

    #[test]
    fn malformed_or_injection_blocks_never_produce_a_plan_and_are_stripped() {
        let mut bad = "正文保留\n<rd-warm-start>{not json}</rd-warm-start>".to_owned();
        assert!(extract(&mut bad).is_none());
        assert_eq!(bad, "正文保留");

        let mut secret = r#"正文
<rd-warm-start>{"problem":"api_key = sk-1234567890abcdef","metric":"qps"}</rd-warm-start>"#
            .to_owned();
        assert!(extract(&mut secret).is_none());
        assert_eq!(secret, "正文");
    }

    #[test]
    fn apply_to_prefs_produces_brief_hints_and_folder_purposes_that_pass_steering() {
        let plan = Plan::from_manual(&ManualDraft {
            problem: "在 C:/data 下比较 `HNSW` 与 IVF 的召回延迟（见 https://example.com [S1]）"
                .into(),
            scenario: "单机内存受限场景".into(),
            metric: "recall@10（越大越好）与 QPS".into(),
            baselines: "HNSW | 强图基线\nIVF-PQ | 量化基线".into(),
            datasets: "SIFT1M | 百万级向量".into(),
            stack: "Rust".into(),
            strategy: "基于现有 code/src 模块适配".into(),
            modules: "index、search、eval".into(),
            evaluator: "JSONL 输出 step 与 recall".into(),
            milestone: "跑通 HNSW 基线".into(),
        })
        .unwrap();
        let mut prefs = Project::default();
        plan.apply_to_prefs(&mut prefs).unwrap();
        assert!(!prefs.question.contains("https"));
        assert!(!prefs.question.contains('`'));
        assert!(!prefs.metric.is_empty());
        // steering::project_data must keep the question, metric and folder descriptions.
        for i in [0, 2, 3] {
            let purpose = prefs.locations.purpose(i);
            assert!(!purpose.contains(['/', '\\']));
            assert!(purpose.chars().count() <= 240);
        }
        let clean_q = clean_hint(&prefs.question, 384);
        assert!(!clean_q.is_empty());
        let texts = plan.history_texts();
        for text in &texts {
            text.validate().unwrap();
        }
        assert_eq!(texts.len(), 3);
    }

    #[test]
    fn session_roundtrips_plan_without_transient_editor_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut session = Session {
            active: true,
            expanded: false,
            ..Default::default()
        };
        session.plan = Plan::from_manual(&ManualDraft {
            problem: "对比不同索引的延迟".into(),
            metric: "p99 越小越好".into(),
            ..Default::default()
        })
        .ok();
        session.editing = true;
        session.save(&store, "ws/p");
        let loaded = Session::load(&store, "ws/p");
        assert!(loaded.active && !loaded.expanded);
        assert!(!loaded.editing);
        assert_eq!(loaded.plan.unwrap().problem, "对比不同索引的延迟");
    }
}
