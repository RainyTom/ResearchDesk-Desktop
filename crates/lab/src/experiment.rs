//! Experiment lineage and reproducible process descriptors. No shell interpolation.
use crate::{Manifest, MetricInput, MetricSpec, SnapshotSelection, capture};
use rd_core::{
    DeskError, ExperimentId, Launch, ProjectId, RelPath, Result, Revision, RootId, RunId,
};
use rd_platform::{open_local_file, validate_local_dir};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// An explicit local executable and a literal argument vector, never a shell command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub exe: PathBuf,
    pub args: Vec<String>,
}

/// The immutable evaluation protocol. Program paths and declared data are absolute;
/// working directory, evaluator and variable paths are relative to the project root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSpec {
    pub name: String,
    pub data_scope: String,
    pub constraints: String,
    pub metric: MetricSpec,
    pub build: Vec<Program>,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<RelPath>,
    pub env: BTreeMap<String, String>,
    pub timeout_s: u64,
    pub seed: u32,
    pub inputs: Vec<PathBuf>,
    pub extra: Vec<RelPath>,
    pub evaluator: Option<RelPath>,
    pub variable: Option<RelPath>,
}

impl RunSpec {
    /// Start an editable protocol; name, scope and constraints must be supplied before capture.
    pub fn new(executable: PathBuf, metric: MetricSpec) -> Self {
        Self {
            executable,
            metric,
            name: String::new(),
            data_scope: String::new(),
            constraints: String::new(),
            build: Vec::new(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            timeout_s: 300,
            seed: 0,
            inputs: Vec::new(),
            extra: Vec::new(),
            evaluator: None,
            variable: None,
        }
    }

    /// Validate configuration before any data gathering or launch approval.
    pub fn validate(&self, root: &Path) -> Result<()> {
        if [
            &self.name,
            &self.data_scope,
            &self.constraints,
            &self.metric.column,
            &self.metric.unit,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
        {
            return Err(DeskError::Invalid(
                rd_core::tr!("Enter the protocol name, data scope, constraints, primary metric and unit.", "请填写协议名、数据范围、约束、主指标和单位").into(),
            ));
        }
        if self.timeout_s == 0 {
            return Err(DeskError::Invalid(rd_core::tr!("Set a positive timeout in seconds.", "超时需为正秒数").into()));
        }
        if self.variable.is_some() && self.evaluator == self.variable {
            return Err(DeskError::Invalid(
                rd_core::tr!("Use separate files for the evaluation script and the independent variable.", "评价脚本与唯一自变量不能是同一文件").into(),
            ));
        }
        let mut keys = BTreeSet::new();
        for (name, value) in &self.env {
            let key = name.to_ascii_uppercase();
            if name.is_empty()
                || name.contains(['=', '\0'])
                || value.contains('\0')
                || !keys.insert(key.clone())
                || matches!(
                    key.as_str(),
                    "RD_RUN_ID" | "RD_OUTPUT_DIR" | "RD_SEED" | "PYTHONHASHSEED"
                )
                || [
                    "TOKEN",
                    "SECRET",
                    "PASSWORD",
                    "CREDENTIAL",
                    "API_KEY",
                    "APIKEY",
                    "PRIVATE_KEY",
                    "ACCESS_KEY",
                ]
                .iter()
                .any(|s| key.contains(*s))
            {
                return Err(DeskError::Denied(
                    rd_core::tr!("Remove reserved names, duplicates, credentials and invalid characters from the environment variables.", "环境变量含保留名、重复项、凭据或非法字符，请移除").into(),
                ));
            }
        }
        for exe in self
            .build
            .iter()
            .map(|p| &p.exe)
            .chain(std::iter::once(&self.executable))
        {
            if !exe.is_absolute()
                || !exe
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                return Err(DeskError::Invalid(rd_core::trf!(
                    "Choose an absolute .exe path: {}",
                    "请选择绝对 .exe 路径：{}",
                    exe.display()
                )));
            }
        }
        if !self.build.is_empty() {
            let rel = self
                .executable
                .strip_prefix(root)
                .map_err(|_| DeskError::Denied(rd_core::tr!("Build output must be a predeclared program in the current code folder.", "构建产物必须是当前工程内预声明的程序").into()))?;
            RelPath::new(rel)?;
        }
        if let MetricInput::ProjectCsv(path) = &self.metric.input
            && !path
                .as_path()
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
        {
            return Err(DeskError::Invalid(rd_core::tr!("Results must be a CSV file in the code folder.", "结果文件必须为工程内的 CSV").into()));
        }
        validate_local_dir(&self.directory(root))?;
        Ok(())
    }

    // Only a complete, unambiguous path token is portable. Never perform a substring
    // replacement in an opaque argument, PATH list, response file or interpreter expression.
    pub(crate) fn relocate(&mut self, old: &Path, new: &Path) -> Result<()> {
        if old == new {
            return Ok(());
        }
        let old_text = old.to_string_lossy();
        let old_root = Path::new(old_text.strip_prefix(r"\\?\").unwrap_or(&old_text));
        let ambiguous = || {
            DeskError::Conflict(
                rd_core::tr!("Arguments, environment or inputs reference old code paths that cannot be safely migrated. Create a branch and set the paths again.", "参数、环境或输入中有无法安全迁移的旧工程引用，请新建分支重新指定路径").into(),
            )
        };
        // Typed paths are indivisible: ';' is legal in a Windows directory name.
        let relative = |text: &str| -> Option<PathBuf> {
            let path = Path::new(text.strip_prefix(r"\\?\").unwrap_or(text));
            let mut components = path.components();
            // Windows components fold redundant separators and interior ".".
            old_root
                .components()
                .all(|wanted| {
                    components.next().is_some_and(|actual| {
                        wanted == actual
                            || wanted.as_os_str().to_string_lossy().to_uppercase()
                                == actual
                                    .as_os_str()
                                    .to_string_lossy()
                                    .trim_end_matches([' ', '.'])
                                    .to_uppercase()
                    })
                })
                .then(|| components.collect())
        };
        let target = |suffix: PathBuf| -> Result<PathBuf> {
            if suffix.as_os_str().is_empty() {
                return Ok(new.to_owned());
            }
            Ok(new.join(RelPath::new(suffix)?))
        };
        for input in &self.inputs {
            if relative(&input.to_string_lossy()).is_some() {
                return Err(ambiguous());
            }
        }
        for path in
            std::iter::once(&mut self.executable).chain(self.build.iter_mut().map(|p| &mut p.exe))
        {
            if let Some(suffix) = relative(&path.to_string_lossy()) {
                *path = target(suffix)?;
            }
        }
        for token in self
            .args
            .iter_mut()
            .chain(self.env.values_mut())
            .chain(self.build.iter_mut().flat_map(|p| p.args.iter_mut()))
        {
            if token.split(['/', '\\']).any(|part| part.trim_end() == "..") {
                return Err(ambiguous());
            }
            // Match the whole token before considering delimiters, including a semicolon
            // inside the registered root. Declared external inputs retain their exact spelling.
            if let Some(suffix) = relative(token) {
                if suffix.to_string_lossy().contains(';') {
                    return Err(ambiguous());
                }
                *token = target(suffix)?.to_string_lossy().into_owned();
                continue;
            }
            if self.inputs.iter().any(|p| p == Path::new(token.as_str())) {
                continue;
            }
            // A reference embedded in a switch or list cannot be safely rewritten. Try
            // complete drive-absolute candidates, then possible expression boundaries.
            for (offset, drive) in token.as_bytes().windows(3).enumerate() {
                if !drive[0].is_ascii_alphabetic()
                    || drive[1] != b':'
                    || !matches!(drive[2], b'/' | b'\\')
                {
                    continue;
                }
                let candidate = &token[offset..];
                if relative(candidate).is_some()
                    || candidate
                        .match_indices([';', '"', '\n', '\r', '|'])
                        .any(|(end, _)| relative(&candidate[..end]).is_some())
                {
                    return Err(ambiguous());
                }
            }
        }
        Ok(())
    }

    fn directory(&self, root: &Path) -> PathBuf {
        self.cwd
            .as_ref()
            .map_or_else(|| root.to_owned(), |p| root.join(p))
    }

    pub(crate) fn tool_hashes(&self) -> Result<Vec<Revision>> {
        self.build.iter().map(|p| executable_hash(&p.exe)).collect()
    }

    pub(crate) fn launches(&self, root: &Path, id: RunId, artifacts: &Path) -> Vec<Launch> {
        let mut env = self.env.clone();
        env.insert("RD_RUN_ID".into(), id.to_string());
        env.insert(
            "RD_OUTPUT_DIR".into(),
            artifacts.to_string_lossy().into_owned(),
        );
        env.insert("RD_SEED".into(), self.seed.to_string());
        let cwd = self.directory(root);
        let mut launches = Vec::with_capacity(self.build.len() + 1);
        for step in &self.build {
            launches.push(Launch {
                exe: step.exe.clone(),
                args: step.args.clone(),
                cwd: cwd.clone(),
                env: env.clone(),
                timeout_s: self.timeout_s,
            });
        }
        if self.executable.file_stem().is_some_and(|s| {
            let stem = s.to_string_lossy().to_ascii_lowercase();
            stem.starts_with("python") || matches!(stem.as_str(), "py" | "pypy" | "pypy3")
        }) {
            env.insert("PYTHONHASHSEED".into(), self.seed.to_string());
        }
        launches.push(Launch {
            exe: self.executable.clone(),
            args: self.args.clone(),
            cwd,
            env,
            timeout_s: self.timeout_s,
        });
        launches
    }
}

pub(crate) fn executable_hash(path: &Path) -> Result<Revision> {
    let file = open_local_file(path).map_err(|e| {
        DeskError::Missing(rd_core::trf!(
            "Cannot open program {}: {e}. Select it again or install the toolchain.",
            "程序 {} 无法打开：{e}，请重新选择或安装工具链",
            path.display()
        ))
    })?;
    Revision::reader(file)
}

/// A baseline or a child; immutable historical versions live in the associated run records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Experiment {
    pub id: ExperimentId,
    pub project_id: ProjectId,
    pub root_id: RootId,
    pub parent_id: Option<ExperimentId>,
    pub hypothesis: String,
    pub protocol: RunSpec,
    pub source_manifest: Manifest,
}

impl Experiment {
    /// Capture a new independent baseline from a registered root and the working bytes.
    pub fn baseline(
        project_id: ProjectId,
        root_id: RootId,
        root: &Path,
        hypothesis: &str,
        protocol: RunSpec,
    ) -> Result<Self> {
        protocol.validate(root)?;
        if hypothesis.trim().is_empty() {
            return Err(DeskError::Invalid(rd_core::tr!("Enter an experiment goal or hypothesis.", "请输入实验目标或假设").into()));
        }
        let mut extra = protocol.extra.clone();
        for path in protocol.variable.iter().chain(protocol.evaluator.iter()) {
            if !extra.contains(path) {
                extra.push(path.clone());
            }
        }
        let source_manifest = capture(&SnapshotSelection {
            root: root.into(),
            extra,
            inputs: protocol.inputs.clone(),
        })?;
        Ok(Self {
            id: ExperimentId::new(),
            project_id,
            root_id,
            parent_id: None,
            hypothesis: hypothesis.trim().into(),
            protocol,
            source_manifest,
        })
    }

    /// Branch with an edited copy of the parent's protocol. The parent remains unchanged.
    pub fn branch(&self, hypothesis: &str, protocol: RunSpec) -> Result<Self> {
        let mut next = Self::baseline(
            self.project_id,
            self.root_id,
            &self.source_manifest.selection.root,
            hypothesis,
            protocol,
        )?;
        next.parent_id = Some(self.id);
        Ok(next)
    }
}
