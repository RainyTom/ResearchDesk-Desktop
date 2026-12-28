//! Metric extraction preserves physical source lines. Comparisons require matched conditions.
use crate::{Run, RunSpec, RunStatus};
use rd_core::{DeskError, LineSpan, RelPath, Result, Revision, RunId, Source, Stream};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Desired direction of a single primary metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Higher,
    Lower,
}

/// CSV paths are relative to the project or the private run artifact directory respectively.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricInput {
    Jsonl,
    ProjectCsv(RelPath),
    ArtifactCsv(RelPath),
}

/// Explicit column, optional step column and exact-match filters. No units are inferred.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricSpec {
    pub input: MetricInput,
    pub column: String,
    pub step: Option<String>,
    pub filters: BTreeMap<String, String>,
    pub unit: String,
    pub direction: Direction,
}
impl MetricSpec {
    /// Start with stdout JSONL and no implicit filter or iteration number.
    pub fn new(column: &str, unit: &str, direction: Direction) -> Self {
        Self {
            input: MetricInput::Jsonl,
            column: column.into(),
            unit: unit.into(),
            direction,
            step: None,
            filters: BTreeMap::new(),
        }
    }
}

/// Borrowed original stream bytes. Truncated streams cannot substantiate a value.
pub struct RunOutput<'a> {
    pub id: RunId,
    pub stream: Stream,
    pub bytes: &'a [u8],
    pub truncated: bool,
}

/// A missing value remains absent. The source points to the physical input row(s).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub step: Option<u64>,
    pub value: Option<f64>,
    pub unit: String,
    pub source: Source,
}

/// Parse JSONL or CSV without combining different filter rows. Malformed headers are errors.
pub fn extract_metrics(input: &RunOutput<'_>, spec: &MetricSpec) -> Result<Vec<Observation>> {
    let mut rows = Vec::new();
    let sha = Revision::of(input.bytes);
    let mut add = |start, end, step: Option<u64>, value: Option<f64>| {
        let value = value.filter(|v| {
            v.is_finite() && !input.truncated && (spec.step.is_none() || step.is_some())
        });
        rows.push(Observation {
            step,
            value,
            unit: spec.unit.clone(),
            source: Source::Run {
                id: input.id,
                stream: input.stream.clone(),
                sha,
                lines: LineSpan { start, end },
            },
        });
    };
    match (&spec.input, &input.stream) {
        (MetricInput::Jsonl, Stream::Stdout) => {
            for (i, bytes) in input.bytes.split(|b| *b == b'\n').enumerate() {
                let bytes = bytes.trim_ascii();
                if bytes.first() != Some(&b'{') {
                    continue;
                }
                let line = i as u32 + 1;
                let Ok(Value::Object(map)) = serde_json::from_slice(bytes) else {
                    if spec.filters.is_empty() {
                        add(line, line, None, None);
                    }
                    continue;
                };
                if !spec.filters.iter().all(|(k, v)| {
                    map.get(k).is_some_and(|field| match field {
                        Value::String(s) => s == v,
                        Value::Number(_) | Value::Bool(_) => field.to_string() == *v,
                        _ => false,
                    })
                }) {
                    continue;
                }
                let step = spec.step.as_ref().and_then(|k| map.get(k)?.as_u64());
                let value = map
                    .get(&spec.column)
                    .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
                add(line, line, step, value);
            }
        }
        (
            MetricInput::ProjectCsv(expected) | MetricInput::ArtifactCsv(expected),
            Stream::Artifact(actual),
        ) if expected == actual => {
            let mut csv = csv::ReaderBuilder::new()
                .trim(csv::Trim::All)
                .flexible(true)
                .from_reader(input.bytes);
            let headers = csv
                .headers()
                .map_err(|_| {
                    DeskError::Invalid(
                        rd_core::tr!("CSV header is not valid UTF-8.", "CSV 表头不是有效 UTF-8")
                            .into(),
                    )
                })?
                .clone();
            let column = |name: &str| -> Result<usize> {
                let mut matches = headers.iter().enumerate().filter(|(_, s)| *s == name);
                let first = matches.next().ok_or_else(|| {
                    DeskError::Missing(rd_core::trf!(
                        "Missing CSV column: {name}",
                        "CSV 缺少列 {name}"
                    ))
                })?;
                if matches.next().is_some() {
                    return Err(DeskError::Conflict(rd_core::trf!(
                        "Duplicate CSV column: {name}",
                        "CSV 列名重复：{name}"
                    )));
                }
                Ok(first.0)
            };
            let value_col = column(&spec.column)?;
            let step_col = spec.step.as_deref().map(column).transpose()?;
            let filters = spec
                .filters
                .iter()
                .map(|(k, v)| Ok((column(k)?, v.as_str())))
                .collect::<Result<Vec<_>>>()?;
            for rec in csv.records() {
                let rec = rec.map_err(|_| {
                    DeskError::Invalid(
                        rd_core::tr!(
                            "Invalid CSV record format or encoding.",
                            "CSV 记录格式或编码无效"
                        )
                        .into(),
                    )
                })?;
                if !filters.iter().all(|(i, v)| rec.get(*i) == Some(*v)) {
                    continue;
                }
                let pos = rec.position().ok_or_else(|| {
                    DeskError::Protocol(
                        rd_core::tr!("Missing CSV line number.", "CSV 缺少行号").into(),
                    )
                })?;
                // The CSV reader can report the offset of a pending LF after a CR or blank rows.
                let skipped = input.bytes[pos.byte() as usize..]
                    .iter()
                    .take_while(|b| **b == b'\r' || **b == b'\n')
                    .filter(|b| **b == b'\n')
                    .count();
                let start = pos.line() as u32 + skipped as u32;
                let end = start
                    + rec
                        .iter()
                        .map(|s| s.matches('\n').count() as u32)
                        .sum::<u32>();
                let step = step_col.and_then(|i| rec.get(i)?.parse().ok());
                let value = if rec.len() == headers.len() {
                    rec.get(value_col).and_then(|s| s.parse().ok())
                } else {
                    None
                };
                add(start, end, step, value);
            }
        }
        _ => {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "Metric source does not match the run manifest.",
                    "指标来源与运行清单不符"
                )
                .into(),
            ))
        }
    }
    Ok(rows)
}

/// Unweighted statistics over independent seeds. Sample standard deviation uses n - 1.
#[derive(Debug, Clone, Copy)]
pub struct Summary {
    pub samples: usize,
    pub mean: f64,
    pub sample_stddev: Option<f64>,
}

/// The signed difference is always candidate minus baseline, in the metric's original unit.
#[derive(Debug, Clone, Copy)]
pub struct Comparison {
    pub baseline: Summary,
    pub candidate: Summary,
    pub delta: f64,
}

fn summarize(values: impl Iterator<Item = f64>) -> Summary {
    let mut samples = 0;
    let (mut mean, mut m2) = (0.0, 0.0);
    for value in values {
        samples += 1;
        let diff = value - mean;
        mean += diff / samples as f64;
        m2 += diff * (value - mean);
    }
    Summary {
        samples,
        mean,
        sample_stddev: (samples > 1).then(|| (m2 / (samples - 1) as f64).sqrt()),
    }
}

fn mismatch(reason: &str) -> DeskError {
    DeskError::Conflict(rd_core::trf!(
        "Raw values only: {reason}",
        "仅展示原值：{reason}"
    ))
}

fn same_protocol(a: &RunSpec, b: &RunSpec) -> Result<()> {
    if a.metric != b.metric {
        return Err(mismatch(rd_core::tr!(
            "primary metric, unit, direction, source or row filter differs",
            "主指标、单位、方向、来源或行筛选不一致"
        )));
    }
    if a.evaluator != b.evaluator {
        return Err(mismatch(rd_core::tr!(
            "evaluation scripts differ",
            "评价脚本不一致"
        )));
    }
    if a.name != b.name || a.data_scope != b.data_scope || a.constraints != b.constraints {
        return Err(mismatch(rd_core::tr!(
            "protocol, data scope or constraints differ",
            "协议、数据范围或约束不一致"
        )));
    }
    if a.variable != b.variable {
        return Err(mismatch(rd_core::tr!(
            "declared independent variables differ",
            "声明的唯一自变量不一致"
        )));
    }
    if a.executable != b.executable
        || a.build != b.build
        || a.args != b.args
        || a.cwd != b.cwd
        || a.env != b.env
        || a.timeout_s != b.timeout_s
        || a.inputs != b.inputs
        || a.extra != b.extra
    {
        return Err(mismatch(rd_core::tr!(
            "program, arguments, environment, timeout, inputs or configuration differ",
            "程序、参数、环境、超时、输入或配置不一致"
        )));
    }
    Ok(())
}

fn compatible(a: &Run, b: &Run, within: bool) -> Result<()> {
    let left = &a.experiment;
    let right = &b.experiment;
    if left.project_id != right.project_id || left.root_id != right.root_id {
        return Err(mismatch(rd_core::tr!(
            "different projects or code folders",
            "课题或工程不同"
        )));
    }
    same_protocol(&left.protocol, &right.protocol)?;
    let (lhs, rhs) = (&left.source_manifest, &right.source_manifest);
    if lhs.inputs.is_empty() || lhs.inputs != rhs.inputs {
        return Err(mismatch(rd_core::tr!(
            "external inputs undeclared or data or weight hashes differ",
            "外部输入未声明或数据、权重指纹不同"
        )));
    }
    if a.tools != b.tools
        || a.executable_sha.is_none()
        || b.executable_sha.is_none()
        || (left.protocol.build.is_empty() && a.executable_sha != b.executable_sha)
    {
        return Err(mismatch(rd_core::tr!(
            "evaluator or toolchain hash missing or changed",
            "评价程序或工具链指纹缺失、变化"
        )));
    }
    let eval = left.protocol.evaluator.as_ref().ok_or_else(|| {
        mismatch(rd_core::tr!(
            "no evaluation script specified",
            "未指定评价脚本"
        ))
    })?;
    let variable = left.protocol.variable.as_ref().ok_or_else(|| {
        mismatch(rd_core::tr!(
            "no independent variable specified",
            "未指定唯一自变量"
        ))
    })?;
    if eval == variable
        || !lhs.files.iter().any(|f| &f.path == eval)
        || !lhs.files.iter().any(|f| &f.path == variable)
        || !rhs.files.iter().any(|f| &f.path == variable)
    {
        return Err(mismatch(rd_core::tr!(
            "evaluation script or independent variable lacks a separate snapshot",
            "评价脚本或自变量没有独立快照"
        )));
    }
    if lhs
        .files
        .iter()
        .filter(|f| within || &f.path != variable)
        .ne(rhs.files.iter().filter(|f| within || &f.path != variable))
    {
        return Err(mismatch(rd_core::tr!(
            "evaluation script, lockfiles or source outside the independent variable differ",
            "评价脚本、锁文件或非自变量源码存在差异"
        )));
    }
    Ok(())
}

/// Return the final step and value in the declared unit, rejecting ambiguous rows,
/// incomplete measurements, failed or drifted runs and mismatched source metadata.
/// This validates the in-memory record; callers citing a result must also verify its log.
pub fn final_sample(run: &Run) -> Result<(Option<u64>, f64)> {
    if run.status != RunStatus::Succeeded
        || run.exit_code != Some(0)
        || !run.drift.is_empty()
        || run.linked.is_some()
    {
        return Err(mismatch(rd_core::tr!(
            "run unsuccessful, conditions changed or only an external record linked",
            "运行未成功、条件漂移或仅关联了外部记录"
        )));
    }
    let mut steps = BTreeSet::new();
    for point in &run.observations {
        if !steps.insert(point.step) || point.step.is_none() && run.observations.len() > 1 {
            return Err(mismatch(rd_core::tr!(
                "multiple rows match one step. Filter to one row per step",
                "同一步匹配多行，请指定唯一行筛选条件"
            )));
        }
        if point.value.is_none() {
            return Err(mismatch(rd_core::tr!(
                "incomplete metric series",
                "指标序列不完整"
            )));
        }
        let Source::Run {
            id, stream, sha, ..
        } = &point.source
        else {
            return Err(mismatch(rd_core::tr!("missing run source", "缺少运行出处")));
        };
        if *id != run.id
            || run.digest(stream) != Some(*sha)
            || point.unit != run.experiment.protocol.metric.unit
        {
            return Err(mismatch(rd_core::tr!(
                "metric differs from the original log",
                "指标与原始日志不一致"
            )));
        }
    }
    let point = run
        .observations
        .iter()
        .max_by_key(|p| p.step)
        .ok_or_else(|| {
            mismatch(rd_core::tr!(
                "no matching primary metric",
                "没有匹配的主指标"
            ))
        })?;
    let value = point.value.filter(|v| v.is_finite()).ok_or_else(|| {
        mismatch(rd_core::tr!(
            "primary metric missing or not finite",
            "主指标缺失或非有限值"
        ))
    })?;
    Ok((point.step, value))
}

/// Compare only complete matched seed sets, with one final measurement per seed and arm.
pub fn compare(baseline: &[&Run], candidate: &[&Run]) -> Result<Comparison> {
    let arm = |runs: &[&Run]| -> Result<BTreeMap<u32, (Option<u64>, f64)>> {
        let first = *runs.first().ok_or_else(|| {
            mismatch(rd_core::tr!(
                "select a baseline and a child experiment",
                "请选择基线和子实验"
            ))
        })?;
        let mut values = BTreeMap::new();
        for run in runs {
            compatible(first, run, true)?;
            if values
                .insert(run.experiment.protocol.seed, final_sample(run)?)
                .is_some()
            {
                return Err(mismatch(rd_core::tr!(
                    "duplicate seed in the same group",
                    "同一组有重复 seed"
                )));
            }
        }
        Ok(values)
    };
    let a = arm(baseline)?;
    let b = arm(candidate)?;
    compatible(baseline[0], candidate[0], false)?;
    if a.keys().ne(b.keys()) {
        return Err(mismatch(rd_core::tr!(
            "seed sets differ",
            "seed 集合不一致"
        )));
    }
    if a.values()
        .chain(b.values())
        .any(|(step, _)| *step != a.first_key_value().unwrap().1 .0)
    {
        return Err(mismatch(rd_core::tr!(
            "evaluation steps differ",
            "评价步号不同"
        )));
    }
    let baseline = summarize(a.values().map(|p| p.1));
    let candidate = summarize(b.values().map(|p| p.1));
    let delta = candidate.mean - baseline.mean;
    if !delta.is_finite()
        || [baseline, candidate]
            .iter()
            .any(|s| s.sample_stddev.is_some_and(|v| !v.is_finite()))
    {
        return Err(mismatch(rd_core::tr!(
            "statistics exceed the finite range",
            "统计结果超出有限范围"
        )));
    }
    Ok(Comparison {
        baseline,
        candidate,
        delta,
    })
}
