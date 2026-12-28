//! Single-use execution through rd-platform, exact raw streams, durable history and recovery.
use crate::{
    Experiment, MetricInput, Observation, RunOutput, RunSpec, executable_hash, extract_metrics,
};
use rd_core::{
    DeskError, Effect, FileRef, Launch, LineSpan, RelPath, Result, Revision, RootId, RunId, Scope,
    Source, Stream,
};
use rd_platform::{Permit, ProcessEvent, open_local_file, spawn_checked, validate_local_dir};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Process outcome. Interrupted and cancelled records are never implicitly resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

/// Paper edition and upstream implementation selected when preparing a reproduction.
/// The actual captured checkout is recorded separately by the source manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperOrigin {
    pub paper: rd_core::PaperId,
    pub pdf: Option<Revision>,
    pub repository: String,
    pub revision: String,
}

/// Historical record, including the immutable evaluation protocol and the actual executable digest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub experiment: Experiment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paper_origin: Option<PaperOrigin>,
    /// Ordered seeds planned for this series, not an execution grant. Empty for standalone runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series_seeds: Vec<u32>,
    pub created_ms: u64,
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub detail: String,
    pub tools: Vec<Revision>,
    pub executable_sha: Option<Revision>,
    pub stdout: Option<Revision>,
    pub stderr: Option<Revision>,
    pub artifacts: BTreeMap<RelPath, Revision>,
    pub observations: Vec<Observation>,
    pub drift: Vec<String>,
    pub linked: Option<PathBuf>,
    previous_output: Option<(Revision, SystemTime)>,
    replay_sha: Option<Revision>,
}

fn prior_binary(exe: &Path) -> Result<Option<(Revision, SystemTime)>> {
    if !exe.try_exists()? {
        return Ok(None);
    }
    let file = open_local_file(exe)?;
    let time = file.metadata()?.modified()?;
    Ok(Some((Revision::reader(file)?, time)))
}

impl Run {
    /// Freeze the program and toolchain fingerprints for a new approval. Does not execute anything.
    pub fn prepare(experiment: Experiment) -> Result<Self> {
        let spec = &experiment.protocol;
        let tools = spec.tool_hashes()?;
        let (executable_sha, previous_output) = if spec.build.is_empty() {
            (Some(executable_hash(&spec.executable)?), None)
        } else {
            (None, prior_binary(&spec.executable)?)
        };
        Ok(Self {
            id: RunId::new(),
            experiment,
            paper_origin: None,
            series_seeds: Vec::new(),
            created_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            status: RunStatus::Queued,
            exit_code: None,
            detail: String::new(),
            tools,
            executable_sha,
            previous_output,
            replay_sha: None,
            stdout: None,
            stderr: None,
            artifacts: BTreeMap::new(),
            observations: Vec::new(),
            drift: Vec::new(),
            linked: None,
        })
    }

    /// Pin the complete set of selected source files to an existing task and workspace.
    pub fn scope(&self, mut scope: Scope) -> Scope {
        scope
            .revisions
            .extend(self.experiment.source_manifest.files.iter().map(|f| {
                (
                    FileRef {
                        root: self.experiment.root_id,
                        path: f.path.clone(),
                    },
                    f.sha,
                )
            }));
        scope
    }

    /// Build the exact effect shown in the approval dialog. Imported histories are inert.
    pub fn effect(&self, runs_root: &Path) -> Result<Effect> {
        if self.linked.is_some() || self.status != RunStatus::Queued || !runs_root.is_absolute() {
            return Err(DeskError::Denied(rd_core::tr!("Only new, pending local runs can request approval.", "只能为本地待运行的新请求申请许可").into()));
        }
        let spec = &self.experiment.protocol;
        let root = &self.experiment.source_manifest.selection.root;
        let mut launches =
            spec.launches(root, self.id, &self.directory(runs_root).join("artifacts"));
        if launches.len() == 1 {
            Ok(Effect::Run(launches.remove(0)))
        } else {
            Ok(Effect::Build(launches))
        }
    }

    /// Restart recovery changes only in-flight states; it never reissues a permit.
    pub fn interrupt(&mut self) -> bool {
        if !matches!(self.status, RunStatus::Queued | RunStatus::Running) {
            return false;
        }
        self.status = RunStatus::Interrupted;
        self.detail = rd_core::tr!("Previous session ended. Run not restarted.", "上次会话已结束，未再次执行").into();
        true
    }

    /// Preserve partial logs after a crash. A file left on disk cannot certify a successful exit.
    pub fn recover(&mut self, runs_root: &Path) -> Result<bool> {
        // Store startup marks in-flight rows Interrupted before the project is loaded.
        if self.linked.is_some() || self.stdout.is_some() {
            return Ok(false);
        }
        if self.status != RunStatus::Interrupted && !self.interrupt() {
            return Ok(false);
        }
        self.detail = rd_core::tr!("Previous session ended. Run not restarted.", "上次会话已结束，未再次执行").into();
        let dir = self.directory(runs_root);
        if dir.try_exists()? {
            for (name, slot) in [
                ("stdout.log", &mut self.stdout),
                ("stderr.log", &mut self.stderr),
            ] {
                let path = dir.join(name);
                if path.try_exists()? {
                    *slot = Some(hash(&path)?);
                }
            }
            if !dir.join("manifest.json").try_exists()? {
                self.write_manifest(&dir)?;
            }
        }
        Ok(true)
    }

    /// Re-evaluate with the original work tree only if all required conditions remain available.
    pub fn replay(&self) -> Result<Self> {
        let exp = &self.experiment;
        self.replay_at(exp.root_id, &exp.source_manifest.selection.root)
    }

    /// Re-evaluate a restored tree, verifying all original bytes, data and tools before approval.
    pub fn replay_at(&self, root_id: RootId, root: &Path) -> Result<Self> {
        let original = &self.experiment;
        if self.linked.is_some()
            || self.status != RunStatus::Succeeded
            || !self.drift.is_empty()
            || self.executable_sha.is_none()
        {
            return Err(DeskError::Denied(
                rd_core::tr!("Only successful local runs with unchanged conditions can be repeated as originally run.", "仅本地成功且条件未漂移的运行可按原条件重跑").into(),
            ));
        }
        if original.source_manifest.inputs.is_empty() || original.protocol.evaluator.is_none() {
            return Err(DeskError::Conflict(
                rd_core::tr!("External inputs or evaluation script not declared. Create a branch to add them.", "外部输入或评价脚本未声明，请新建分支补充").into(),
            ));
        }
        let old_root = &original.source_manifest.selection.root;
        let mut spec = original.protocol.clone();
        spec.relocate(old_root, root)?;
        let mut exp = Experiment::baseline(
            original.project_id,
            root_id,
            root,
            &original.hypothesis,
            spec,
        )?;
        let mut changes = original.source_manifest.differences(&exp.source_manifest);
        if root_id != original.root_id && exp.source_manifest.git_head.is_none() {
            changes.retain(|d| !d.starts_with("Git HEAD"));
        }
        if !changes.is_empty() {
            return Err(DeskError::Conflict(rd_core::trf!(
                "{}. Create a branch for the changed conditions.",
                "{}；请新建不同条件分支",
                changes.join(rd_core::tr!("; ", "；"))
            )));
        }
        if root_id == original.root_id {
            exp.id = original.id;
            exp.parent_id = original.parent_id;
        } else {
            exp.parent_id = Some(original.id);
        }
        let mut next = Self::prepare(exp)?;
        next.paper_origin.clone_from(&self.paper_origin);
        if next.tools != self.tools
            || next
                .executable_sha
                .is_some_and(|sha| Some(sha) != self.executable_sha)
            || next
                .previous_output
                .is_some_and(|(sha, _)| Some(sha) != self.executable_sha)
        {
            return Err(DeskError::Conflict(
                rd_core::tr!("Program or build tools changed. Create a branch.", "程序或构建工具已变化，请另建分支").into(),
            ));
        }
        next.replay_sha = self.executable_sha;
        Ok(next)
    }

    /// Repair a failed local node under a new run ID, preserving the old protocol in history.
    pub fn repair(&self, hypothesis: &str, spec: RunSpec) -> Result<Self> {
        if self.linked.is_some()
            || !matches!(
                self.status,
                RunStatus::Failed
                    | RunStatus::TimedOut
                    | RunStatus::Cancelled
                    | RunStatus::Interrupted
            )
        {
            return Err(DeskError::Denied(
                rd_core::tr!("Experiments with results cannot be edited in place. Create a child experiment.", "已产生结果的节点不能原地修改，请创建子实验").into(),
            ));
        }
        let mut exp = self.experiment.branch(hypothesis, spec)?;
        exp.id = self.experiment.id;
        exp.parent_id = self.experiment.parent_id;
        let mut repaired = Self::prepare(exp)?;
        repaired.paper_origin.clone_from(&self.paper_origin);
        Ok(repaired)
    }

    /// Resolve the immutable local run directory or a user-selected, reattached history directory.
    pub fn directory(&self, runs_root: &Path) -> PathBuf {
        self.linked
            .clone()
            .unwrap_or_else(|| runs_root.join(self.id.to_string()))
    }

    /// Return the captured SHA for one exact stream; unknown artifacts never resolve by basename.
    pub fn digest(&self, stream: &Stream) -> Option<Revision> {
        match stream {
            Stream::Stdout => self.stdout,
            Stream::Stderr => self.stderr,
            Stream::Artifact(p) => self.artifacts.get(p).copied(),
        }
    }

    fn write_manifest(&self, dir: &Path) -> Result<()> {
        validate_local_dir(dir)?;
        let mut file = File::create_new(dir.join("manifest.json"))?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.sync_all()?;
        Ok(())
    }

    fn check_step(&mut self, step: usize, launch: &Launch) -> Result<()> {
        let spec = &self.experiment.protocol;
        let manifest = &self.experiment.source_manifest;
        manifest.verify()?;
        if step == 0
            && !spec.build.is_empty()
            && prior_binary(&spec.executable)? != self.previous_output
        {
            return Err(DeskError::Conflict(rd_core::tr!("Declared build output changed after approval.", "审批后预声明的生成程序已变化").into()));
        }
        if let Some(sha) = self.tools.get(step) {
            if executable_hash(&launch.exe)? != *sha {
                return Err(DeskError::Conflict(rd_core::tr!("Build tools changed after approval.", "审批后构建工具已变化").into()));
            }
        } else {
            let actual = if spec.build.is_empty() {
                executable_hash(&launch.exe)?
            } else {
                let generated = prior_binary(&launch.exe)?
                    .ok_or_else(|| DeskError::Missing(rd_core::tr!("Build did not produce the approved program.", "构建没有生成批准的程序").into()))?;
                if self.previous_output == Some(generated) {
                    return Err(DeskError::Conflict(rd_core::tr!("Build did not update the target. The old program will not run.", "构建未更新目标，拒绝运行旧程序").into()));
                }
                generated.0
            };
            if self
                .executable_sha
                .or(self.replay_sha)
                .is_some_and(|expected| expected != actual)
            {
                return Err(DeskError::Conflict(
                    rd_core::tr!("Program hash differs from the approved or original run hash.", "实际程序与批准或原条件重跑指纹不一致").into(),
                ));
            }
            self.executable_sha = Some(actual);
        }
        Ok(())
    }

    /// Verify identity, complete SHA and one-based inclusive bounds before returning an excerpt.
    pub fn excerpt(&self, runs_root: &Path, source: &Source) -> Result<String> {
        let Source::Run {
            id,
            stream,
            sha,
            lines,
        } = source
        else {
            return Err(DeskError::Invalid(rd_core::tr!("Not a run source.", "不是运行出处").into()));
        };
        if *id != self.id || self.digest(stream) != Some(*sha) {
            return Err(DeskError::Conflict(rd_core::tr!("Run ID or version differs from the source.", "运行 ID 或版本与出处不符").into()));
        }
        let page = self.read_lines(runs_root, stream, *lines)?;
        if page.rows.len() as u64 != u64::from(lines.end - lines.start) + 1 {
            return Err(DeskError::Missing(rd_core::tr!("Referenced log lines no longer exist.", "引用的日志行已不存在").into()));
        }
        Ok(page.rows.join("\n"))
    }

    /// Read just one requested line window; hash the entire opened file to rule out stale links.
    pub fn read_lines(
        &self,
        runs_root: &Path,
        stream: &Stream,
        lines: LineSpan,
    ) -> Result<LogPage> {
        if lines.start == 0 || lines.start > lines.end || lines.end - lines.start >= 10000 {
            return Err(DeskError::Invalid(
                rd_core::tr!("Enter a valid log range. Lines start at 1, with up to 10,000 lines per request.", "请指定从 1 起的有效日志行范围（单次至多 10000 行）").into(),
            ));
        }
        let sha = self
            .digest(stream)
            .ok_or_else(|| DeskError::Missing(rd_core::tr!("Log or artifact not found.", "没有该日志或产物").into()))?;
        let path = stream_path(&self.directory(runs_root), stream);
        let mut file = open_local_file(&path)?;
        if Revision::reader(&mut file)? != sha {
            return Err(DeskError::Conflict(rd_core::tr!("Log hash changed. Evidence is no longer linked.", "日志摘要已变化，不再关联该证据").into()));
        }
        file.rewind()?;
        let mut rows = Vec::new();
        let mut iter = BufReader::new(file)
            .split(b'\n')
            .skip(lines.start as usize - 1);
        for bytes in iter.by_ref().take((lines.end - lines.start + 1) as usize) {
            let mut bytes = bytes?;
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            rows.push(String::from_utf8_lossy(&bytes).into_owned());
        }
        let more = iter.next().transpose()?.is_some();
        Ok(LogPage {
            stream: stream.clone(),
            sha,
            first: lines.start,
            rows,
            more,
        })
    }
}

/// One page of a hash-checked log, starting at `first` (one-based).
#[derive(Clone, Debug)]
pub struct LogPage {
    pub stream: Stream,
    pub sha: Revision,
    pub first: u32,
    pub rows: Vec<String>,
    pub more: bool,
}

fn stream_path(dir: &Path, stream: &Stream) -> PathBuf {
    match stream {
        Stream::Stdout => dir.join("stdout.log"),
        Stream::Stderr => dir.join("stderr.log"),
        Stream::Artifact(path) => dir.join("artifacts").join(path),
    }
}
fn hash(path: &Path) -> Result<Revision> {
    Revision::reader(open_local_file(path)?)
}

fn metric_stream(run: &Run) -> Stream {
    match &run.experiment.protocol.metric.input {
        MetricInput::Jsonl => Stream::Stdout,
        MetricInput::ProjectCsv(path) | MetricInput::ArtifactCsv(path) => {
            Stream::Artifact(path.clone())
        }
    }
}

fn extract(run: &Run, dir: &Path) -> Result<Vec<Observation>> {
    let stream = metric_stream(run);
    let mut file = open_local_file(&stream_path(dir, &stream))?;
    if file.metadata()?.len() > 64 * 1024 * 1024 {
        return Err(DeskError::Unavailable(
            rd_core::tr!("Metric stream exceeds 64 MiB. Full original retained; truncated metrics will not be used.", "指标流超过 64 MiB，原始文件完整保留，不使用截断指标").into(),
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    if run.digest(&stream) != Some(Revision::of(&bytes)) {
        return Err(DeskError::Conflict(rd_core::tr!("Metric stream changed.", "指标流已变化").into()));
    }
    extract_metrics(
        &RunOutput {
            id: run.id,
            stream,
            bytes: &bytes,
            truncated: false,
        },
        &run.experiment.protocol.metric,
    )
}

fn csv_path(run: &Run, dir: &Path) -> Option<PathBuf> {
    match &run.experiment.protocol.metric.input {
        MetricInput::Jsonl => None,
        MetricInput::ProjectCsv(path) => {
            Some(run.experiment.source_manifest.selection.root.join(path))
        }
        MetricInput::ArtifactCsv(path) => Some(dir.join("artifacts").join(path)),
    }
}

fn save_csv(run: &mut Run, dir: &Path, previous: Option<Revision>) -> Result<()> {
    let Some(path_on_disk) = csv_path(run, dir) else {
        return Ok(());
    };
    let mut source = open_local_file(&path_on_disk)?;
    let digest = Revision::reader(&mut source)?;
    if Some(digest) == previous {
        return Err(DeskError::Conflict(
            rd_core::tr!("CSV unchanged after evaluation. To verify results for this run, write to its dedicated RD_OUTPUT_DIR.", "评价前后 CSV 内容未变，不能证明是本次结果；请输出到本次独立 RD_OUTPUT_DIR").into(),
        ));
    }
    let stream = metric_stream(run);
    let Stream::Artifact(path) = &stream else {
        return Ok(());
    };
    let dest = stream_path(dir, &stream);
    if let MetricInput::ProjectCsv(path) = &run.experiment.protocol.metric.input {
        source.rewind()?;
        let mut parent = dir.join("artifacts");
        validate_local_dir(&parent)?;
        if let Some(parts) = path.as_path().parent() {
            for name in parts.iter() {
                parent.push(name);
                if !parent.try_exists()? {
                    fs::create_dir(&parent)?;
                }
                validate_local_dir(&parent)?;
            }
        }
        let mut snapshot = File::create_new(&dest)?;
        io::copy(&mut source, &mut snapshot)?;
        snapshot.sync_all()?;
    }
    run.artifacts.insert(path.clone(), digest);
    Ok(())
}

/// Attach only the supplied manifest and hash-matched logs. Never run commands from an import.
pub fn reattach(dir: &Path, expected: Option<RunId>) -> Result<Run> {
    validate_local_dir(dir)?;
    let file = open_local_file(&dir.join("manifest.json"))?;
    let mut run: Run = serde_json::from_reader(BufReader::new(file))?;
    let named_id = dir
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.parse::<RunId>().ok());
    if expected.or(named_id) != Some(run.id)
        || named_id.is_some_and(|id| id != run.id)
        || matches!(run.status, RunStatus::Queued | RunStatus::Running)
    {
        return Err(DeskError::Conflict(
            rd_core::tr!("Run ID mismatch or run still in progress. Choose the original run folder.", "运行 ID 不匹配或运行尚未结束，请选原始运行目录").into(),
        ));
    }
    for stream in [Stream::Stdout, Stream::Stderr]
        .into_iter()
        .chain(run.artifacts.keys().cloned().map(Stream::Artifact))
    {
        if run.digest(&stream) != Some(hash(&stream_path(dir, &stream))?) {
            return Err(DeskError::Conflict(rd_core::tr!("Historical output missing or hash mismatch.", "历史输出缺失或摘要不匹配").into()));
        }
    }
    run.linked = Some(dir.into());
    if !run.observations.is_empty() && extract(&run, dir)? != run.observations {
        return Err(DeskError::Conflict(rd_core::tr!("Historical metrics differ from the original rows.", "历史指标与原始行不符").into()));
    }
    Ok(run)
}

/// Execute one frozen capability and persist exact streams under `runs_root/<id>/`.
/// Call on a worker: fingerprinting, archival and launch validation use blocking local I/O.
pub async fn execute(
    mut run: Run,
    permit: Permit,
    runs_root: &Path,
    cancel: CancellationToken,
    mut progress: impl FnMut(&ProcessEvent) + Send,
) -> Result<Run> {
    let expected = run.effect(runs_root)?;
    if permit.effect() != &expected
        || permit.scope().project_id != run.experiment.project_id
        || permit.scope().revisions != run.scope(Scope::default()).revisions
    {
        return Err(DeskError::Denied(
            rd_core::tr!("Approved scope or command differs from the run manifest. Request approval again.", "批准范围或命令与运行清单不符，请重新审批").into(),
        ));
    }
    if !runs_root.try_exists()? {
        validate_local_dir(
            runs_root
                .parent()
                .ok_or_else(|| DeskError::Invalid(rd_core::tr!("Run folder has no parent.", "运行目录无父级").into()))?,
        )?;
        match fs::create_dir(runs_root) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => (),
        }
    }
    validate_local_dir(runs_root)?;
    let dir = run.directory(runs_root);
    fs::create_dir(&dir)?;
    fs::create_dir(dir.join("artifacts"))?;
    let steps = run.experiment.protocol.build.len();
    let mut outputs = Vec::with_capacity(steps + 1);
    let mut build_logs = Vec::with_capacity(2 * steps);
    for step in 0..steps {
        let stdout = RelPath::new(format!("build-{}.stdout.log", step + 1))?;
        let stderr = RelPath::new(format!("build-{}.stderr.log", step + 1))?;
        outputs.push((
            File::create_new(dir.join("artifacts").join(&stdout))?,
            File::create_new(dir.join("artifacts").join(&stderr))?,
        ));
        build_logs.extend([stdout, stderr]);
    }
    outputs.push((
        File::create_new(dir.join("stdout.log"))?,
        File::create_new(dir.join("stderr.log"))?,
    ));
    run.status = RunStatus::Running;
    let (tx, mut rx) = mpsc::channel::<ProcessEvent>(32);
    let mut previous_csv = None;
    let process = spawn_checked(permit, cancel.clone(), tx, |step, launch| {
        run.check_step(step, launch)?;
        // Record after all build steps, immediately before the evaluator is started.
        if step == steps
            && let Some(path) = csv_path(&run, &dir)
            && path.try_exists()?
        {
            previous_csv = Some(hash(&path)?);
        }
        Ok(())
    });
    let drain = async {
        let mut write_error = None;
        while let Some(event) = rx.recv().await {
            if write_error.is_some() {
                continue;
            }
            let target = &mut outputs[event.step];
            let file = if event.stream == Stream::Stdout {
                &mut target.0
            } else {
                &mut target.1
            };
            if let Err(error) = file.write_all(&event.bytes) {
                write_error = Some(error);
                cancel.cancel();
            } else {
                progress(&event);
            }
        }
        write_error
    };
    let (status, write_error) = tokio::join!(process, drain);
    for (out, err) in outputs {
        out.sync_all()?;
        err.sync_all()?;
    }
    run.status = match status {
        Ok(code) => {
            run.exit_code = Some(code);
            if code == 0 {
                RunStatus::Succeeded
            } else {
                run.detail = rd_core::trf!("Program exit code: {code}", "程序退出码 {code}");
                RunStatus::Failed
            }
        }
        Err(DeskError::Cancelled) => RunStatus::Cancelled,
        Err(DeskError::Io(e)) if e.kind() == io::ErrorKind::TimedOut => RunStatus::TimedOut,
        Err(error) => {
            run.detail = error.to_string();
            RunStatus::Failed
        }
    };
    if let Some(error) = write_error {
        run.status = RunStatus::Failed;
        run.detail = rd_core::trf!("Log write failed: {error}", "写入日志失败：{error}");
    }
    run.stdout = Some(hash(&dir.join("stdout.log"))?);
    run.stderr = Some(hash(&dir.join("stderr.log"))?);
    for name in build_logs {
        run.artifacts
            .insert(name.clone(), hash(&dir.join("artifacts").join(&name))?);
    }
    if let Err(error) = run.experiment.source_manifest.verify() {
        run.drift
            .push(rd_core::trf!("Source or inputs changed during the run: {error}", "运行期间源码变化或输入漂移：{error}"));
    }
    if run.status == RunStatus::Succeeded {
        match save_csv(&mut run, &dir, previous_csv).and_then(|_| extract(&run, &dir)) {
            Ok(rows) => run.observations = rows,
            Err(error) => run.detail = rd_core::trf!("Missing primary metric: {error}", "主指标缺失：{error}"),
        }
    }
    run.write_manifest(&dir)?;
    Ok(run)
}
