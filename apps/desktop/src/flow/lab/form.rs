//! Editable protocol fields. All text-to-path and argv interpretation stays outside the UI.
use super::{Binding, Work};
use rd_core::{tr, DeskError, RelPath, Result, Revision};
use rd_lab::{Direction, Experiment, MetricInput, MetricSpec, Program, Run, RunSpec};
use rd_platform::validate_local_dir;
use rd_research::ExperimentDraft;
use std::{
    collections::BTreeMap,
    fmt::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

const DEFAULT_TIMEOUT_S: u64 = 300;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Format {
    #[default]
    Jsonl,
    Project,
    Artifact,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct ProgramFields {
    pub exe: String,
    pub args: Vec<String>,
}

#[derive(Clone, Default)]
pub(crate) enum Mode {
    #[default]
    Baseline,
    Branch(Arc<Run>),
    Repair(Arc<Run>),
}

impl PartialEq for Mode {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Baseline, Self::Baseline) => true,
            (Self::Branch(a), Self::Branch(b)) | (Self::Repair(a), Self::Repair(b)) => a.id == b.id,
            _ => false,
        }
    }
}

/// Once a value has been proposed or corrected it stays explicit, even if the next parent
/// happens to have the same value. Never keep paths, environment or launch authority here.
#[derive(Clone, Default, PartialEq)]
struct Overrides {
    name: bool,
    data_scope: bool,
    constraints: bool,
    metric: bool,
    unit: bool,
    direction: bool,
    seed: bool,
    timeout: bool,
    step: bool,
    filters: bool,
}

/// Keep unknown values distinct from the manual editor's valid defaults (higher, seed zero).
#[derive(Clone, Default, PartialEq)]
pub(crate) struct DraftReview {
    pub missing_direction: bool,
    pub pending_seed: Option<String>,
    explicit: Overrides,
}

impl DraftReview {
    pub fn choose_direction(&mut self) {
        self.missing_direction = false;
        self.explicit.direction = true;
    }

    pub fn edit_seed(&mut self) {
        self.explicit.seed = true;
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Form {
    pub mode: Mode,
    pub draft: Option<DraftReview>,
    pub baseline: Option<crate::flow::baselines::Baseline>,
    pub hypothesis: String,
    pub name: String,
    pub data_scope: String,
    pub constraints: String,
    pub metric: String,
    pub unit: String,
    pub direction: Direction,
    pub step: String,
    pub filters: String,
    pub format: Format,
    pub csv: String,
    pub build: Vec<ProgramFields>,
    pub program: ProgramFields,
    pub cwd: String,
    pub env: String,
    pub timeout_s: u64,
    pub seed: u32,
    pub more_seeds: String,
    pub inputs: String,
    pub extra: String,
    pub evaluator: String,
    pub variable: String,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            mode: Mode::Baseline,
            draft: None,
            baseline: None,
            hypothesis: String::new(),
            name: String::new(),
            data_scope: String::new(),
            constraints: String::new(),
            metric: String::new(),
            unit: String::new(),
            direction: Direction::Higher,
            step: String::new(),
            filters: String::new(),
            format: Format::Jsonl,
            csv: String::new(),
            build: Vec::new(),
            program: ProgramFields::default(),
            cwd: String::new(),
            env: String::new(),
            timeout_s: DEFAULT_TIMEOUT_S,
            seed: 0,
            more_seeds: String::new(),
            inputs: String::new(),
            extra: String::new(),
            evaluator: String::new(),
            variable: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Field {
    Program,
    Builder(usize),
    Input,
    DataFolder,
    Config,
    Evaluator,
    Variable,
    Csv,
    Cwd,
}

fn parse_pairs(raw: &str) -> Result<BTreeMap<String, String>> {
    let mut pairs = BTreeMap::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let (key, value) = line.split_once('=').ok_or_else(|| {
            DeskError::Invalid(
                tr!(
                    "Enter one name=value pair per line",
                    "请按每行一组 名称=值 填写"
                )
                .into(),
            )
        })?;
        if key.trim().is_empty()
            || pairs
                .insert(key.trim().to_owned(), value.to_owned())
                .is_some()
        {
            return Err(DeskError::Invalid(
                tr!(
                    "Field names must be nonempty and unique",
                    "字段名不能为空或重复"
                )
                .into(),
            ));
        }
    }
    Ok(pairs)
}
fn pairs(values: &BTreeMap<String, String>) -> String {
    values
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}
fn relative(path: &str) -> Result<Option<RelPath>> {
    (!path.is_empty()).then(|| RelPath::new(path)).transpose()
}
fn program_path(path: &str, root: &Path) -> Result<PathBuf> {
    if path.is_empty() {
        return Err(DeskError::Invalid(
            tr!(
                "Select the final executable or enter its build output path",
                "请选择最终程序或填写其生成路径"
            )
            .into(),
        ));
    }
    if Path::new(path).is_absolute() {
        Ok(path.into())
    } else {
        Ok(root.join(RelPath::new(path)?))
    }
}
fn append(text: &mut String, value: String) {
    if text.lines().any(|line| line == value) {
        return;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&value);
}

impl Form {
    pub fn suggested(
        hypothesis: String,
        program: Option<PathBuf>,
        args: Vec<String>,
        protocol: Option<Box<ExperimentDraft>>,
    ) -> Self {
        let mut form = Self {
            hypothesis,
            program: ProgramFields {
                exe: program.map(|p| p.display().to_string()).unwrap_or_default(),
                args,
            },
            ..Self::default()
        };
        let mut review = DraftReview {
            missing_direction: true,
            pending_seed: Some(String::new()),
            explicit: Overrides::default(),
        };
        if let Some(draft) = protocol {
            form.name = draft.name.unwrap_or_default();
            form.data_scope = draft.data_scope.unwrap_or_default();
            form.constraints = draft.constraints.unwrap_or_default();
            form.metric = draft.metric.unwrap_or_default();
            form.unit = draft.unit.unwrap_or_default();
            if let Some(direction) = match draft.direction.as_deref() {
                Some("higher") => Some(Direction::Higher),
                Some("lower") => Some(Direction::Lower),
                _ => None,
            } {
                form.direction = direction;
                review.missing_direction = false;
            }
            if let Some((&first, rest)) = draft.seeds.split_first() {
                form.seed = first;
                review.pending_seed = None;
                for seed in rest {
                    if !form.more_seeds.is_empty() {
                        form.more_seeds.push(',');
                    }
                    write!(form.more_seeds, "{seed}").expect("write to string");
                }
            }
        }
        form.draft = Some(review);
        form
    }

    /// Only an explicit parent choice can supply local files, environment and launch settings.
    pub fn choose_parent(&mut self, run: Arc<Run>) {
        let mut inherited = Self::inherit(run, false);
        if self.draft.is_none()
            && matches!(self.mode, Mode::Baseline)
            && !self.program.exe.is_empty()
        {
            inherited.program = std::mem::take(&mut self.program);
        }
        self.change_base(inherited);
    }

    pub fn choose_baseline(&mut self) {
        if self.draft.is_some() {
            self.change_base(Self::default());
        } else {
            self.mode = Mode::Baseline;
        }
    }

    fn change_base(&mut self, mut next: Self) {
        next.hypothesis = std::mem::take(&mut self.hypothesis);
        if let Some(mut review) = self.draft.take() {
            let previous = match &self.mode {
                Mode::Branch(run) | Mode::Repair(run) => Some(&run.experiment.protocol),
                Mode::Baseline => None,
            };
            let baseline = matches!(next.mode, Mode::Baseline);
            let keep = &mut review.explicit;
            // Compare with the actual previous parent, never with the newly chosen run.
            let overlay =
                |explicit: &mut bool, current: &mut String, prior: &str, target: &mut String| {
                    *explicit |= current.as_str() != prior;
                    if *explicit {
                        *target = std::mem::take(current);
                    }
                };
            let different_metric = !self.metric.is_empty() && self.metric != next.metric;
            let prior_unit = previous.map_or("", |p| {
                if self.metric != p.metric.column && self.unit.is_empty() {
                    ""
                } else {
                    p.metric.unit.as_str()
                }
            });
            overlay(
                &mut keep.name,
                &mut self.name,
                previous.map_or("", |p| p.name.as_str()),
                &mut next.name,
            );
            overlay(
                &mut keep.data_scope,
                &mut self.data_scope,
                previous.map_or("", |p| p.data_scope.as_str()),
                &mut next.data_scope,
            );
            overlay(
                &mut keep.constraints,
                &mut self.constraints,
                previous.map_or("", |p| p.constraints.as_str()),
                &mut next.constraints,
            );
            overlay(
                &mut keep.metric,
                &mut self.metric,
                previous.map_or("", |p| p.metric.column.as_str()),
                &mut next.metric,
            );
            overlay(&mut keep.unit, &mut self.unit, prior_unit, &mut next.unit);
            overlay(
                &mut keep.step,
                &mut self.step,
                previous
                    .and_then(|p| p.metric.step.as_deref())
                    .unwrap_or(""),
                &mut next.step,
            );
            overlay(
                &mut keep.filters,
                &mut self.filters,
                &previous
                    .map(|p| pairs(&p.metric.filters))
                    .unwrap_or_default(),
                &mut next.filters,
            );
            let incompatible = keep.metric && different_metric;
            if incompatible && !keep.unit {
                next.unit.clear();
            }
            keep.direction |= !review.missing_direction
                && previous.is_none_or(|p| self.direction != p.metric.direction);
            if keep.direction {
                next.direction = self.direction;
            }
            review.missing_direction = !keep.direction && (baseline || incompatible);
            keep.seed |=
                review.pending_seed.is_none() && previous.is_none_or(|p| self.seed != p.seed);
            if keep.seed {
                next.seed = self.seed;
            } else if review.pending_seed.as_deref().is_none_or(str::is_empty) {
                review.pending_seed = baseline.then(String::new);
            }
            // A parent represents one run; extra seeds are always draft-specific.
            next.more_seeds = std::mem::take(&mut self.more_seeds);
            keep.timeout |= self.timeout_s != previous.map_or(DEFAULT_TIMEOUT_S, |p| p.timeout_s);
            if keep.timeout {
                next.timeout_s = self.timeout_s;
            }
            next.draft = Some(review);
        }
        *self = next;
    }

    pub fn inherit(run: Arc<Run>, repair: bool) -> Self {
        let spec = &run.experiment.protocol;
        let metric = &spec.metric;
        let (format, csv) = match &metric.input {
            MetricInput::Jsonl => (Format::Jsonl, String::new()),
            MetricInput::ProjectCsv(path) => (Format::Project, path.to_string()),
            MetricInput::ArtifactCsv(path) => (Format::Artifact, path.to_string()),
        };
        let field =
            |path: &Option<RelPath>| path.as_ref().map(ToString::to_string).unwrap_or_default();
        Self {
            baseline: None,
            draft: None,
            hypothesis: if repair {
                run.experiment.hypothesis.clone()
            } else {
                String::new()
            },
            name: spec.name.clone(),
            data_scope: spec.data_scope.clone(),
            constraints: spec.constraints.clone(),
            metric: metric.column.clone(),
            unit: metric.unit.clone(),
            direction: metric.direction,
            step: metric.step.clone().unwrap_or_default(),
            filters: pairs(&metric.filters),
            format,
            csv,
            build: spec
                .build
                .iter()
                .map(|p| ProgramFields {
                    exe: p.exe.display().to_string(),
                    args: p.args.clone(),
                })
                .collect(),
            program: ProgramFields {
                exe: spec.executable.display().to_string(),
                args: spec.args.clone(),
            },
            cwd: field(&spec.cwd),
            env: pairs(&spec.env),
            seed: spec.seed,
            more_seeds: String::new(),
            timeout_s: spec.timeout_s,
            inputs: spec
                .inputs
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            extra: spec
                .extra
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
            evaluator: field(&spec.evaluator),
            variable: field(&spec.variable),
            mode: if repair {
                Mode::Repair(run)
            } else {
                Mode::Branch(run)
            },
        }
    }

    pub fn assign(&mut self, field: Field, value: String) {
        match field {
            Field::Program => self.program.exe = value,
            Field::Builder(i) => {
                if let Some(p) = self.build.get_mut(i) {
                    p.exe = value;
                }
            }
            Field::Input | Field::DataFolder => append(&mut self.inputs, value),
            Field::Config => append(&mut self.extra, value),
            Field::Evaluator => self.evaluator = value,
            Field::Variable => self.variable = value,
            Field::Csv => self.csv = value,
            Field::Cwd => self.cwd = value,
        }
    }

    pub fn prepare(self, work: &Work, binding: &Binding) -> Result<(Run, Vec<String>)> {
        if let Some(review) = &self.draft {
            if review.missing_direction {
                return Err(DeskError::Invalid(
                    tr!(
                    "The metric direction is unspecified. Review the protocol or inherit a run.",
                    "指标方向未指定，请核对协议或继承已有运行。"
                )
                    .into(),
                ));
            }
            if review.pending_seed.is_some() {
                return Err(DeskError::Invalid(
                    tr!(
                        "No valid first seed. Review the protocol or inherit a run.",
                        "首个种子未指定或无效，请核对协议或继承已有运行。"
                    )
                    .into(),
                ));
            }
        }
        if self.hypothesis.trim().is_empty() {
            return Err(DeskError::Invalid(
                tr!("Enter the experiment objective.", "请填写实验目标。").into(),
            ));
        }
        let root = &binding.path;
        let mut metric = MetricSpec::new(self.metric.trim(), self.unit.trim(), self.direction);
        metric.step = (!self.step.trim().is_empty()).then(|| self.step.trim().to_owned());
        metric.input = match self.format {
            Format::Jsonl => MetricInput::Jsonl,
            Format::Project => MetricInput::ProjectCsv(RelPath::new(self.csv)?),
            Format::Artifact => MetricInput::ArtifactCsv(RelPath::new(self.csv)?),
        };
        metric.filters = parse_pairs(&self.filters)?;
        let mut spec = RunSpec::new(program_path(&self.program.exe, root)?, metric);
        spec.args = self.program.args;
        spec.build = self
            .build
            .into_iter()
            .map(|step| {
                Ok(Program {
                    exe: program_path(&step.exe, root)?,
                    args: step.args,
                })
            })
            .collect::<Result<_>>()?;
        spec.name = self.name;
        spec.data_scope = self.data_scope;
        spec.constraints = self.constraints;
        spec.cwd = relative(&self.cwd)?;
        spec.env = parse_pairs(&self.env)?;
        spec.timeout_s = self.timeout_s;
        spec.seed = self.seed;
        spec.inputs = self
            .inputs
            .lines()
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect();
        for input in &spec.inputs {
            work.allow_input(input)?;
        }
        spec.extra = self
            .extra
            .lines()
            .filter(|l| !l.is_empty())
            .map(RelPath::new)
            .collect::<Result<_>>()?;
        spec.evaluator = relative(&self.evaluator)?;
        spec.variable = relative(&self.variable)?;
        let mut changes = Vec::new();
        let run = match &self.mode {
            Mode::Baseline => {
                let mut run = Run::prepare(Experiment::baseline(
                    work.scope.project_id,
                    binding.id,
                    root,
                    &self.hypothesis,
                    spec,
                )?)?;
                if let Some(base) = self.baseline {
                    let stored = work.store.get::<crate::flow::baselines::Baseline>(
                        rd_store::Table::Session,
                        &format!("{}/paper-baselines", work.key),
                        &base.paper.to_string(),
                    )?;
                    if stored.as_ref() != Some(&base)
                        || base.project != work.scope.project_id
                        || base.implementation.checkout.as_ref() != Some(root)
                    {
                        return Err(DeskError::Conflict(
                            tr!(
                            "The paper baseline or checkout changed. Open it again from Papers.",
                            "基线论文或代码位置已变化，请从课题论文重新进入。"
                        )
                            .into(),
                        ));
                    }
                    let revision = base.implementation.revision;
                    let head = run.experiment.source_manifest.git_head.as_deref();
                    if matches!(revision.len(), 40 | 64)
                        && revision.bytes().all(|b| b.is_ascii_hexdigit())
                        && !head.is_some_and(|h| h.eq_ignore_ascii_case(&revision))
                    {
                        return Err(DeskError::Conflict(tr!(
                            "The checkout no longer matches the pinned commit. Review the paper's code link.",
                            "当前代码与基线固定的提交号不符，请核对论文代码。"
                        ).into()));
                    }
                    run.paper_origin = Some(rd_lab::PaperOrigin {
                        paper: base.paper,
                        pdf: base.pdf,
                        repository: base.implementation.repo,
                        revision,
                    });
                }
                run
            }
            Mode::Branch(parent) | Mode::Repair(parent) => {
                if parent.linked.is_some()
                    || parent.experiment.project_id != work.scope.project_id
                    || parent.experiment.root_id != binding.id
                    || parent.experiment.source_manifest.selection.root != *root
                {
                    return Err(DeskError::Denied(
                        tr!(
                            "The parent experiment belongs to a different code folder",
                            "父实验不属于当前工程"
                        )
                        .into(),
                    ));
                }
                let next = if matches!(self.mode, Mode::Repair(_)) {
                    work.require_repairable(&parent)?;
                    parent.repair(&self.hypothesis, spec)?
                } else {
                    let mut child =
                        Run::prepare(parent.experiment.branch(&self.hypothesis, spec)?)?;
                    child.paper_origin.clone_from(&parent.paper_origin);
                    child
                };
                changes = parent
                    .experiment
                    .source_manifest
                    .differences(&next.experiment.source_manifest);
                if parent.experiment.protocol != next.experiment.protocol {
                    changes.push(
                        tr!(
                            "Protocol or parameters changed. Review the conditions.",
                            "协议或参数变化，请核对条件"
                        )
                        .into(),
                    );
                }
                next
            }
        };
        Ok((run, changes))
    }
}

pub(crate) fn pick_field(binding: &Binding, field: Field) -> Result<String> {
    let picker = rfd::FileDialog::new().set_directory(&binding.path);
    let selected = match field {
        Field::Program | Field::Builder(_) => picker
            .add_filter(tr!("Executables", "可执行程序"), &["exe"])
            .pick_file(),
        Field::Csv => picker
            .add_filter(tr!("Results", "结果表"), &["csv"])
            .pick_file(),
        Field::Cwd | Field::DataFolder => picker.pick_folder(),
        _ => picker.pick_file(),
    }
    .ok_or(DeskError::Cancelled)?;
    if matches!(
        field,
        Field::Program | Field::Builder(_) | Field::Input | Field::DataFolder
    ) {
        return Ok(selected.display().to_string());
    }
    let relative = selected.strip_prefix(&binding.path).map_err(|_| {
        DeskError::Denied(
            tr!(
                "Choose a relative path inside the current code folder",
                "请选择当前工程内的相对路径"
            )
            .into(),
        )
    })?;
    if relative.as_os_str().is_empty() && matches!(field, Field::Cwd) {
        return Ok(String::new());
    }
    Ok(RelPath::new(relative)?.to_string())
}

pub(crate) fn path_key(path: &Path) -> Result<String> {
    Ok(Revision::of(
        validate_local_dir(path)?
            .to_string_lossy()
            .to_lowercase()
            .as_bytes(),
    )
    .to_string())
}
