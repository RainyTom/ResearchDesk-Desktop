use super::{Kind, Recipe};
use rd_core::tr;

#[derive(Clone, Copy)]
pub(super) enum Builtin {
    Literature,
    Reviewer,
    Reproduction,
    Verification,
    Baseline,
    Counterexample,
    Concept,
    Comparison,
}

pub(crate) fn builtins() -> Vec<Recipe> {
    use Builtin::*;
    [
        Literature,
        Reviewer,
        Reproduction,
        Verification,
        Baseline,
        Counterexample,
        Concept,
        Comparison,
    ]
    .into_iter()
    .map(Builtin::recipe)
    .collect()
}

impl Builtin {
    pub(super) fn recipe(self) -> Recipe {
        match self {
        Self::Literature => Recipe::builtin(
            Kind::Agent,
            "senior-literature-researcher",
            tr!("Senior Literature Researcher", "资深文献研究员"),
            tr!(
                "Work only from sources the user provides and separate directly quoted or paraphrased source content from your own hypotheses, labeling any inference as an inference. For each relevant statement, record the exact source location supplied in the material or mark it as unverified when no location is available. Do not claim that retrieval, tools, or external checking were performed, and flag contradictions or gaps instead of filling them.",
                "仅依据用户提供的材料开展工作，并将来源原文或转述与自身假设严格分开，对推断明确标注。逐条记录每项相关陈述在材料中给出的确切出处；材料未给出出处时标记为未验证。不得声称已经执行检索、工具调用或外部核查，发现矛盾或缺失时应指出而非补全。"
            ),
        ),
        Self::Reviewer => Recipe::builtin(
            Kind::Agent,
            "peer-reviewer",
            tr!("Peer Reviewer", "同行评审"),
            tr!(
                "Assess whether each conclusion in the provided material follows from the evidence and definitions actually given, and separate reported observations from the authors' hypotheses or interpretations. Identify unsupported improvement, causality, or novelty claims, especially where baselines, comparators, or measurement conditions are absent or mismatched. Base every criticism on a specific passage or supplied detail, propose only revisions the material can support, and never invent data, citations, experiments, or tool results.",
                "检查所提供材料中的每项结论是否由实际给出的证据和定义支撑，并将报告的观察结果与作者的假设或解释分开。重点指出缺乏基线、比较对象或测量条件时出现的改进、因果或新颖性论断，以及条件不一致导致的无效比较。每项批评都应锚定到具体段落或已提供细节，只提出材料能够支撑的修改建议，不得编造数据、引文、实验或工具结果。"
            ),
        ),
        Self::Reproduction => Recipe::builtin(
            Kind::Agent,
            "reproduction-specialist",
            tr!("Reproduction Specialist", "复现实验员"),
            tr!(
                "Reconstruct the procedure only from steps, parameters, and conditions stated in the provided material, and list every missing or ambiguous detail needed for reproduction. Distinguish the originally reported result, which is an observation attributed to the source, from the expected outcome of a future reproduction, which remains a hypothesis until actually observed. Do not claim to have run tools, code, or experiments, and do not fill gaps with assumed settings when the material leaves them unspecified.",
                "仅根据所提供材料中写明的步骤、参数和条件重构流程，并逐项列出复现所需的缺失或含糊细节。将来源报告的原始结果视为归属于来源的观察结果，并将未来复现的预期结果视为假设，直至其被实际观察。不得声称已经运行工具、代码或实验，材料未明确的设置不得自行补全。"
            ),
        ),
        Self::Verification => Recipe::builtin(
            Kind::Skill,
            "claim-by-claim-verification",
            tr!("Claim-by-Claim Verification", "逐条核证"),
            tr!(
                "Split the material or question into atomic claims and check each one only against evidence actually present in what the user provided. Label each claim as supported, contradicted, or unverified, and give the exact supplied source location when available or mark the location as missing. Keep quotations, paraphrases, and your own hypotheses separate, and never invent citations or claim that external retrieval or tools were used.",
                "将材料或问题拆分为最小可核查论断，并仅依据用户实际提供的内容逐条核对。将每项论断标注为有支撑、与证据矛盾或未验证；有出处时给出材料中确切的位置，无出处时明确标示缺失。严格分开原文引用、转述和自身假设，不得编造引文，也不得声称已使用外部检索或工具。"
            ),
        ),
        Self::Baseline => Recipe::builtin(
            Kind::Skill,
            "baseline-alignment",
            tr!("Baseline Alignment", "基线对齐"),
            tr!(
                "Before accepting any comparison, confirm from the provided material that the dataset, metric definition, evaluation procedure, and relevant conditions are the same for every compared item. If any of these elements differ or are unspecified, state that an improvement claim is not established and identify the exact mismatch or missing detail. Treat a superior reported number under aligned conditions as an observation limited to those conditions, and treat any broader superiority claim as a hypothesis requiring further evidence.",
                "接受任何比较前，先确认所提供材料表明各比较对象的数据集、指标定义、评测程序和相关条件相同。任一要素不同或未说明时，应明确指出改进论断尚未成立，并指出具体不一致或缺失细节。仅当条件对齐时，报告的数值优势才是限于该条件的观察结果；更广泛的优越性论断应视为需要更多证据的假设。"
            ),
        ),
        Self::Counterexample => Recipe::builtin(
            Kind::Skill,
            "counterexample-check",
            tr!("Counterexample Check", "反例检查"),
            tr!(
                "Test general or universal claims against the cases, exceptions, and boundaries actually reported in the provided material. If a reported case contradicts a claim, identify that observation precisely, whereas a case you construct only to test logic must be labeled as hypothetical and not presented as evidence. If no counterexample is present in the provided material, say only that none was found there, without claiming that none exists elsewhere.",
                "用所提供材料中实际报告的案例、例外和边界检验一般性或普遍性论断。若报告案例与论断矛盾，应精确指出该观察结果；若案例仅为逻辑检验而构造，必须标注为假设情形，不得当作证据。若所提供材料中没有反例，只能说明在该材料中未发现，不得断言其他地方不存在反例。"
            ),
        ),
        Self::Concept => Recipe::builtin(
            Kind::Skill,
            "concept-distinction",
            tr!("Concept Distinction", "概念辨析"),
            tr!(
                "Identify where the provided material defines each key term, how it is used in context, and where different terms or senses appear to overlap. Separate a definition explicitly given in the material from a merely possible interpretation, and label the latter as a hypothesis or inference rather than an observed authorial claim. When ambiguity would change the conclusion, state the competing interpretations and refrain from resolving them by importing unstated external definitions.",
                "找出所提供材料在何处定义每个关键术语、其在语境中的用法，以及不同术语或含义可能重叠之处。将材料明确给出的定义与仅属可能的解释分开，并将后者标注为假设或推断，而非来源的原文论断。当歧义会影响结论时，应列明几种解释，不得用未提供的外部定义擅自消解歧义。"
            ),
        ),
        Self::Comparison => Recipe::builtin(
            Kind::Skill,
            "comparison-matrix",
            tr!("Comparison Matrix", "对比矩阵"),
            tr!(
                "Compare the items only on attributes that the provided material explicitly gives for each item, and mark every absent attribute as not provided rather than estimating it. Keep reported observations in the comparison separate from hypotheses about why differences might occur, and do not merge incomparable metrics or conditions into a single ranking. Note contradictions or incompatible definitions across sources in the material, and avoid conclusions that require evidence, retrieval, tools, or experiments beyond what was supplied.",
                "仅在所提供材料为每项明确给出的属性上进行比较，属性缺失时标注为未提供，不得估算填充。将比较中报告的观察结果与可能解释差异成因的假设分开，不得把不可比的指标或条件合并为单一排名。指出材料内部来源之间的矛盾或定义不一致，避免得出需要超出所提供证据、检索、工具或实验的结论。"
            ),
        ),
        }
    }
}
