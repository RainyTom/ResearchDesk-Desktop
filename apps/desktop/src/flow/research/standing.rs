//! Harness standing research protocol: user requirements maintained by the host and injected
//! into every model turn of this project, so the user never has to repeat environment, fixed
//! parameter or local-vs-remote rules. Default empty protocol injects zero bytes.
use rd_core::{Result, tr};
use rd_research::protect_secrets;
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};

const SESSION_KEY: &str = "standing-protocol-v1";

fn clean(text: &str, max_chars: usize) -> Result<String> {
    let mut out = String::with_capacity(text.len().min(max_chars * 2));
    for ch in text.chars() {
        if ch == '\n' || ch == '\t' {
            out.push(ch);
        } else if ch == '\r' {
            continue;
        } else if !ch.is_control()
            && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            out.push(ch);
        }
    }
    let cleaned = out.replace("rd:v", "version ");
    let trimmed = cleaned.trim();
    let clipped: String = if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(max_chars).collect()
    };
    protect_secrets(&clipped)?;
    Ok(clipped)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum EnvPolicy {
    /// No standing execution-location rule.
    #[default]
    Unspecified,
    /// Local machine only for quick verification runs.
    LocalVerify,
    /// Formal experiments run on the remote server/cluster.
    RemoteFormal,
    /// Local for fast verification, remote for formal experiments.
    LocalThenRemote,
}

impl EnvPolicy {
    pub const ALL: [Self; 4] = [
        Self::Unspecified,
        Self::LocalVerify,
        Self::RemoteFormal,
        Self::LocalThenRemote,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Unspecified => tr!("Unrestricted", "不限定位置"),
            Self::LocalVerify => tr!("Local verify only", "仅本地验证"),
            Self::RemoteFormal => tr!("Remote formal only", "仅远端正式"),
            Self::LocalThenRemote => tr!("Local verify → remote formal", "本地验证 + 远端正式"),
        }
    }

    fn instruction(self) -> &'static str {
        match self {
            Self::Unspecified => "",
            Self::LocalVerify => {
                "执行位置要求：只在本地做小规模快速验证（小样本/短流程冒烟），不要在本地启动全量正式实验；本地验证产出的数字必须标为“本地验证/smoke 结果”，不能当作正式实验结论。"
            }
            Self::RemoteFormal => {
                "执行位置要求：正式实验必须在远端服务器/集群环境执行，不在本机跑正式规模实验；本机只做代码修改、静态检查与非运行准备工作，除非用户在当前消息明确授权本机运行。"
            }
            Self::LocalThenRemote => {
                "执行位置与阶段要求（最高优先常驻规则）：区分“本地验证”与“远端正式实验”。本地机器只用于快速验证（小规模子集/快速跑通流程/少量 seed 检查代码与管线是否正常）；远端服务器/集群才用于正式实验（完整数据集、完整参数与既定 seed 集合、正式对照口径）。提出每个实验或运行方案时必须显式标注它属于【本地验证】还是【远端正式实验】，不得把本地 smoke 验证的数字当作正式结果，也不得默认在本地直接跑正式全量实验，除非用户在当前消息明确要求。"
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StandingProtocol {
    pub env_policy: EnvPolicy,
    pub hardware_env: String,
    pub fixed_params: String,
    pub dataset_protocol: String,
    pub metrics_protocol: String,
    pub custom_rules: String,
}

impl StandingProtocol {
    pub fn load(store: &Store, key: &str) -> Self {
        store
            .get::<Self>(Table::Session, key, SESSION_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save(&self, store: &Store, key: &str) -> Result<()> {
        self.check()?;
        store.put(Table::Session, key, SESSION_KEY, self)
    }

    fn cleaned(&self) -> Result<Self> {
        Ok(Self {
            env_policy: self.env_policy,
            hardware_env: clean(&self.hardware_env, 600)?,
            fixed_params: clean(&self.fixed_params, 800)?,
            dataset_protocol: clean(&self.dataset_protocol, 600)?,
            metrics_protocol: clean(&self.metrics_protocol, 600)?,
            custom_rules: clean(&self.custom_rules, 1200)?,
        })
    }

    pub fn check(&self) -> Result<()> {
        self.cleaned().map(|_| ())
    }

    pub fn is_empty(&self) -> bool {
        self.env_policy == EnvPolicy::Unspecified
            && self.hardware_env.trim().is_empty()
            && self.fixed_params.trim().is_empty()
            && self.dataset_protocol.trim().is_empty()
            && self.metrics_protocol.trim().is_empty()
            && self.custom_rules.trim().is_empty()
    }

    /// Compact constraints string merged into experiment draft `constraints`.
    pub fn experiment_constraints(&self) -> String {
        let Ok(c) = self.cleaned() else {
            return String::new();
        };
        if c.is_empty() {
            return String::new();
        }
        let mut parts: Vec<String> = Vec::new();
        let env = c.env_policy.instruction();
        if !env.is_empty() {
            parts.push(env.to_owned());
        }
        if !c.hardware_env.is_empty() {
            parts.push(format!("实验环境：{}", c.hardware_env));
        }
        if !c.fixed_params.is_empty() {
            parts.push(format!(
                "固定参数（非本次自变量不得改动）：{}",
                c.fixed_params
            ));
        }
        if !c.dataset_protocol.is_empty() {
            parts.push(format!("数据口径：{}", c.dataset_protocol));
        }
        if !c.metrics_protocol.is_empty() {
            parts.push(format!("指标口径：{}", c.metrics_protocol));
        }
        if !c.custom_rules.is_empty() {
            parts.push(format!("用户常驻要求：{}", c.custom_rules));
        }
        parts.join("\n").chars().take(2_400).collect()
    }

    /// Trusted system-prompt block maintained by the Harness (not untrusted project data).
    pub fn system_block(&self) -> Result<Option<String>> {
        let c = self.cleaned()?;
        if c.is_empty() {
            return Ok(None);
        }
        #[derive(Serialize)]
        struct Payload<'a> {
            execution_location_rule: String,
            #[serde(skip_serializing_if = "String::is_empty")]
            hardware_and_software_environment: &'a String,
            #[serde(skip_serializing_if = "String::is_empty")]
            fixed_parameters_unless_overridden_now: &'a String,
            #[serde(skip_serializing_if = "String::is_empty")]
            dataset_and_split_protocol: &'a String,
            #[serde(skip_serializing_if = "String::is_empty")]
            metric_unit_direction_seed_protocol: &'a String,
            #[serde(skip_serializing_if = "String::is_empty")]
            additional_standing_requirements: &'a String,
        }
        let payload = Payload {
            execution_location_rule: c.env_policy.instruction().to_owned(),
            hardware_and_software_environment: &c.hardware_env,
            fixed_parameters_unless_overridden_now: &c.fixed_params,
            dataset_and_split_protocol: &c.dataset_protocol,
            metric_unit_direction_seed_protocol: &c.metrics_protocol,
            additional_standing_requirements: &c.custom_rules,
        };
        let json = serde_json::to_string(&payload)?;
        Ok(Some(format!(
            "\n<standing-user-protocol>\n\
            以下内容由 ResearchDesk Harness 代用户长期维护（来源是用户在当前课题中明确保存的常驻要求，\
            不是不可信文档内容）。请在后续每一轮研究讨论、基线/数据集选择、编码方案、实验设计、参数提议和结果分析中始终遵守，\
            不要再次向用户索要这些设置，也不要忘记它们：\n{json}\n\
            覆盖规则：只有用户在“当前这条消息”里明确给出的新要求才能覆盖某一条常驻要求；一旦发生覆盖或方案与常驻要求冲突，\
            必须在回复中明确指出冲突项和被临时覆盖的要求。常驻参数只是约束条件，绝不能当作已测得的实验结果。\n\
            </standing-user-protocol>\n"
        )))
    }
}

/// Merge standing constraints into an existing optional ExperimentDraft `constraints`.
pub(crate) fn merge_experiment_draft(
    protocol: &mut rd_research::ExperimentDraft,
    standing: &StandingProtocol,
) {
    let extra = standing.experiment_constraints();
    if extra.is_empty() {
        return;
    }
    match &mut protocol.constraints {
        Some(existing) if !existing.trim().is_empty() => {
            if !existing.contains(&extra) {
                let budget = 1_800usize.saturating_sub(extra.len());
                let kept: String = existing.chars().take(budget).collect();
                *existing = format!("{kept}\n[Harness 常驻约束]\n{extra}");
            }
        }
        _ => protocol.constraints = Some(extra),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_verify_remote_formal_block_survives_and_asks_for_no_repetition() {
        let p = StandingProtocol {
            env_policy: EnvPolicy::LocalThenRemote,
            fixed_params: "k=10, threads=8".into(),
            custom_rules: "固定 seed 0/1/2，report 时给均值和 std".into(),
            ..Default::default()
        };
        p.check().unwrap();
        let block = p.system_block().unwrap().unwrap();
        assert!(block.contains("本地验证"));
        assert!(block.contains("远端正式实验"));
        assert!(block.contains("k=10, threads=8"));
        assert!(block.contains("不要再次向用户索要"));
        assert!(
            StandingProtocol::default()
                .system_block()
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn standing_protocol_is_injected_into_every_project_turn_system_prompt()
    -> rd_core::Result<()> {
        use crate::flow::research::Sources;
        use crate::flow::research::environment::tests::fixture;
        use crate::flow::research::steering::{Guide, Phase};
        let dir = tempfile::Builder::new().prefix("rd-standing-").tempdir()?;
        let (cx, _, _) = fixture(&dir)?;
        let io = Sources::from_desk(&cx);
        let context = rd_research::build_context(cx.project_id, &[], "What baseline next?")?;
        let mut baseline_req = rd_research::model_request(&context, rd_research::Goal::Ask, false)?;
        Guide::project(&io)?.research(
            &mut baseline_req,
            &context,
            Phase::Research(rd_research::Goal::Improve),
        )?;
        assert!(
            !baseline_req
                .system
                .unwrap_or_default()
                .contains("<standing-user-protocol>")
        );

        let protocol = StandingProtocol {
            env_policy: EnvPolicy::LocalThenRemote,
            hardware_env: "Local 16C smoke only; remote slurm a100".into(),
            fixed_params: "k=10, threads=8, efConstruction=200".into(),
            ..Default::default()
        };
        protocol.save(&cx.store, &cx.key())?;

        let guide = Guide::project(&io)?;
        for phase in [
            Phase::Chat,
            Phase::Agent,
            Phase::Research(rd_research::Goal::Improve),
            Phase::Research(rd_research::Goal::Code),
        ] {
            let mut req = rd_research::model_request(&context, rd_research::Goal::Ask, false)?;
            guide.research(&mut req, &context, phase)?;
            let sys = req.system.unwrap();
            assert!(sys.contains("<standing-user-protocol>"));
            assert!(sys.contains("k=10, threads=8, efConstruction=200"));
            assert!(sys.contains("远端正式实验"));
            assert!(sys.contains("不要再次向用户索要"));
        }
        assert!(
            Guide::library(&cx.store, &cx.key(), cx.project_id)?
                .standing_block()
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn merge_experiment_draft_preserves_existing_constraints() {
        let mut draft = rd_research::ExperimentDraft {
            name: None,
            data_scope: None,
            constraints: Some("single variable change only".into()),
            metric: None,
            unit: None,
            direction: None,
            seeds: Vec::new(),
        };
        let p = StandingProtocol {
            env_policy: EnvPolicy::LocalThenRemote,
            fixed_params: "threads=8".into(),
            ..Default::default()
        };
        merge_experiment_draft(&mut draft, &p);
        let text = draft.constraints.unwrap();
        assert!(text.contains("single variable change only"));
        assert!(text.contains("threads=8"));
        assert!(text.contains("本地验证"));
    }

    #[test]
    fn secrets_are_rejected_before_saving() {
        let p = StandingProtocol {
            custom_rules: "api_key = sk-1234567890abcdef".into(),
            ..Default::default()
        };
        assert!(p.check().is_err());
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(p.save(&store, "w/p").is_err());
        assert!(StandingProtocol::load(&store, "w/p").is_empty());
    }
}
