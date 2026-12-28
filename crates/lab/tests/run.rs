#![cfg(windows)]

use rd_core::{Decision, ProjectId, RelPath, Result, Revision, RootId, Scope, Stream};
use rd_lab::*;
use rd_platform::{Gate, Permit, RootKind, Roots};
use std::{
    env, fs, io::Write, os::windows::fs::OpenOptionsExt, path::PathBuf, process::Command,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

// The child is the same test executable, so no shell, installed compiler or scripting host is needed.
fn child(mode: &str) {
    assert!(env::args().any(|a| a == "中文 空格参数"));
    let cwd = env::current_dir().unwrap();
    assert!(cwd.ends_with("中文 工程") || cwd.ends_with("中文 工程;v2"));
    assert!(PathBuf::from(env::var_os("RD_OUTPUT_DIR").unwrap()).is_dir());
    println!("{{\"step\":1,\"recall\":0.75}}");
    eprintln!("stderr-marker");
    match mode {
        "failure" => std::process::exit(7),
        "parent" => {
            let mut child = Command::new(env::current_exe().unwrap())
                .args(env::args().skip(1))
                .env("RD_TEST_MODE", "descendant")
                .spawn()
                .unwrap();
            child.wait().unwrap();
        }
        "descendant" => {
            let _guard = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .share_mode(0)
                .open("active.guard")
                .unwrap();
            println!("descendant-running");
            std::io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(15));
        }
        "timeout" => std::thread::sleep(Duration::from_secs(15)),
        "drift" => fs::write("src.rs", "changed").unwrap(),
        "write-csv" => fs::write("results/summary.csv", "recall\n0.875\n").unwrap(),
        "read-script" => {
            let script = PathBuf::from(env::var_os("RD_TEST_SCRIPT").unwrap());
            assert_eq!(script, env::current_dir().unwrap().join("src.rs"));
            assert_eq!(PathBuf::from(env::args_os().last().unwrap()), script);
            assert_eq!(fs::read_to_string(script).unwrap(), "fn main() {}");
        }
        "success" => (),
        _ => panic!("unexpected mode"),
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    gate: Gate,
    root_id: RootId,
    project: ProjectId,
}

impl Fixture {
    fn new() -> Result<Self> {
        Self::named("中文 工程")
    }

    fn named(name: &str) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("rd-run-").tempdir()?;
        let root = dir.path().join(name);
        fs::create_dir(&root)?;
        fs::write(root.join("src.rs"), "fn main() {}")?;
        let mut roots = Roots::default();
        let root_id = RootId::new();
        roots.register(root_id, &root, RootKind::Project)?;
        Ok(Self {
            dir,
            root,
            gate: Gate::with_roots(roots),
            root_id,
            project: ProjectId::new(),
        })
    }

    fn runs(&self) -> PathBuf {
        self.dir.path().join("runs")
    }

    fn ticket(&mut self, mode: &str) -> Result<(Run, Permit)> {
        self.configured(mode, |_| {})
    }

    fn configured(&mut self, mode: &str, edit: impl FnOnce(&mut RunSpec)) -> Result<(Run, Permit)> {
        let mut spec = RunSpec::new(
            env::current_exe()?,
            MetricSpec::new("recall", "ratio", Direction::Higher),
        );
        spec.args = [
            "--exact",
            "runs_real_processes_and_preserves_evidence",
            "--nocapture",
            "--skip",
            "中文 空格参数",
        ]
        .map(String::from)
        .to_vec();
        spec.env.insert("RD_TEST_MODE".into(), mode.into());
        spec.name = "top-k".into();
        spec.data_scope = "synthetic".into();
        spec.constraints = "k=4 threads=1".into();
        spec.timeout_s = if mode == "timeout" { 1 } else { 10 };
        spec.evaluator = Some(RelPath::new("src.rs")?);
        edit(&mut spec);
        let exp = Experiment::baseline(self.project, self.root_id, &self.root, "base", spec)?;
        let run = Run::prepare(exp)?;
        let scope = run.scope(Scope {
            project_id: self.project,
            ..Scope::default()
        });
        let pending = self.gate.stage(scope, run.effect(&self.runs())?);
        Ok((run, self.gate.decide(pending, Decision::Approve)?.unwrap()))
    }
}

#[tokio::test]
async fn runs_real_processes_and_preserves_evidence() -> Result<()> {
    if let Ok(mode) = env::var("RD_TEST_MODE") {
        child(&mode);
        return Ok(());
    }
    let mut fixture = Fixture::new()?;
    let runs = fixture.runs();
    for (mode, expected) in [
        ("success", RunStatus::Succeeded),
        ("failure", RunStatus::Failed),
        ("timeout", RunStatus::TimedOut),
        ("drift", RunStatus::Succeeded),
    ] {
        let (run, permit) = fixture.ticket(mode)?;
        let dir = runs.join(run.id.to_string());
        let result = execute(run, permit, &runs, CancellationToken::new(), |_| {}).await?;
        assert_eq!(result.status, expected, "{:?}", result.detail);
        assert!(fs::read_to_string(dir.join("stderr.log"))?.contains("stderr-marker"));
        assert!(fs::read_to_string(dir.join("stdout.log"))?.contains("0.75"));
        assert_eq!(
            result.stdout,
            Some(Revision::file(&dir.join("stdout.log"))?)
        );
        assert_eq!(result.drift.is_empty(), mode != "drift");
        if mode == "failure" {
            assert_eq!(result.exit_code, Some(7));
        }
        if mode == "success" {
            let imported = reattach(&dir, Some(result.id))?;
            assert_eq!(imported.observations[0].value, Some(0.75));
            assert!(reattach(&dir, Some(rd_core::RunId::new())).is_err());
            fs::write(dir.join("stdout.log"), "tampered")?;
            assert!(reattach(&dir, Some(result.id)).is_err());
        }
    }
    let (run, permit) = fixture.ticket("parent")?;
    let marker = fixture.dir.path().join("中文 工程/active.guard");
    let token = CancellationToken::new();
    let mut bytes = Vec::new();
    let result = execute(run, permit, &runs, token.clone(), |event| {
        if event.stream == Stream::Stdout {
            bytes.extend_from_slice(&event.bytes);
            if String::from_utf8_lossy(&bytes).contains("descendant-running") {
                token.cancel();
            }
        }
    })
    .await?;
    assert_eq!(result.status, RunStatus::Cancelled);
    assert!(marker.exists());
    fs::OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(marker)?;
    Ok(())
}

#[tokio::test]
async fn restored_argv_and_environment_cannot_read_a_changed_original_script() -> Result<()> {
    replay_script("中文 工程").await
}

#[tokio::test]
async fn semicolon_in_project_name_is_not_a_path_list_separator() -> Result<()> {
    replay_script("中文 工程;v2").await
}

async fn replay_script(name: &str) -> Result<()> {
    let mut fixture = Fixture::named(name)?;
    let root = fixture.root.clone();
    let restored = fixture.dir.path().join("恢复/中文 工程");
    fs::create_dir_all(&restored)?;
    fs::copy(root.join("src.rs"), restored.join("src.rs"))?;
    let mut inputs = Vec::new();
    for sibling in ["中文 工程-data", "中文 工程;data"] {
        let data = fixture.dir.path().join(sibling);
        fs::create_dir(&data)?;
        let input = data.join("truth.txt");
        fs::write(&input, "external")?;
        inputs.push(input);
    }
    let script = root.join("src.rs").display().to_string();
    let dotted = format!(r"{}\.\{name}\src.rs", fixture.dir.path().display());
    let (run, permit) = fixture.configured("read-script", |spec| {
        spec.inputs.clone_from(&inputs);
        spec.args
            .extend(["--skip".into(), inputs[1].display().to_string()]);
        spec.args.extend(["--skip".into(), dotted.clone()]);
        spec.env.insert("RD_TEST_SCRIPT".into(), script.clone());
    })?;
    let mut original = execute(
        run,
        permit,
        &fixture.runs(),
        CancellationToken::new(),
        |_| {},
    )
    .await?;
    assert_eq!(original.status, RunStatus::Succeeded);
    let id = RootId::new();
    let mut roots = Roots::default();
    roots.register(id, &restored, RootKind::Project)?;
    let gate = Gate::with_roots(roots);
    let replay = original.replay_at(id, &restored)?;
    assert_eq!(replay.experiment.protocol.inputs, inputs);
    assert!(
        replay
            .experiment
            .protocol
            .args
            .contains(&inputs[1].display().to_string())
    );
    assert_eq!(
        replay.experiment.protocol.args.last().unwrap(),
        &restored.join("src.rs").display().to_string()
    );
    let scope = replay.scope(Scope {
        project_id: fixture.project,
        ..Scope::default()
    });
    let ticket = gate.stage(scope, replay.effect(&fixture.runs())?);
    let permit = gate.decide(ticket, Decision::Approve)?.unwrap();
    fs::write(root.join("src.rs"), "wrong tree")?;
    let result = execute(
        replay,
        permit,
        &fixture.runs(),
        CancellationToken::new(),
        |_| {},
    )
    .await?;
    assert_eq!(result.status, RunStatus::Succeeded, "{}", result.detail);
    original
        .experiment
        .protocol
        .env
        .insert("MODULES".into(), format!("{script};other"));
    assert!(original.replay_at(id, &restored).is_err());
    original.experiment.protocol.env.remove("MODULES");
    original
        .experiment
        .protocol
        .args
        .push(format!("--script={dotted}"));
    assert!(original.replay_at(id, &restored).is_err());
    Ok(())
}

#[tokio::test]
async fn old_project_csv_is_not_a_measurement_of_a_noop_success() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let root = fixture.dir.path().join("中文 工程");
    fs::create_dir(root.join("results"))?;
    fs::write(root.join("results/summary.csv"), "recall\n0.99\n")?;
    let file = RelPath::new("results/summary.csv")?;
    let configure = |spec: &mut RunSpec| spec.metric.input = MetricInput::ProjectCsv(file.clone());
    let (run, permit) = fixture.configured("success", configure)?;
    let stale = execute(
        run,
        permit,
        &fixture.runs(),
        CancellationToken::new(),
        |_| {},
    )
    .await?;
    assert_eq!(stale.status, RunStatus::Succeeded);
    assert!(stale.observations.is_empty());
    assert!(stale.digest(&Stream::Artifact(file.clone())).is_none());
    assert_eq!(
        fs::read_to_string(root.join("results/summary.csv"))?,
        "recall\n0.99\n"
    );
    let (run, permit) = fixture.configured("write-csv", configure)?;
    let updated = execute(
        run,
        permit,
        &fixture.runs(),
        CancellationToken::new(),
        |_| {},
    )
    .await?;
    assert_eq!(updated.observations[0].value, Some(0.875));
    Ok(())
}

#[tokio::test]
async fn stale_approval_and_restart_cannot_run() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let (mut run, permit) = fixture.ticket("success")?;
    run.status = RunStatus::Running;
    assert!(run.interrupt());
    assert_eq!(run.status, RunStatus::Interrupted);
    assert!(!run.interrupt());
    assert!(
        execute(
            run,
            permit,
            &fixture.runs(),
            CancellationToken::new(),
            |_| {}
        )
        .await
        .is_err()
    );
    let (run, permit) = fixture.ticket("success")?;
    let stdout = fixture.runs().join(run.id.to_string()).join("stdout.log");
    fs::write(
        fixture.dir.path().join("中文 工程/src.rs"),
        "modified after approval",
    )?;
    let outcome = execute(
        run,
        permit,
        &fixture.runs(),
        CancellationToken::new(),
        |_| {},
    )
    .await;
    assert!(!matches!(outcome, Ok(r) if r.status == RunStatus::Succeeded));
    assert!(!stdout.exists() || fs::metadata(stdout)?.len() == 0);
    Ok(())
}
