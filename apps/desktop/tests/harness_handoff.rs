//! Local synthetic material and a console probe; never starts a real provider or uses a profile.
use rd_core::*;
use rd_research::{Action, Goal, Material, build_context};
use rd_store::Store;
use research_desk::{desk::Desk, flow::research::harness::{Plan, Provenance, Request}};
use std::{fs, path::PathBuf, process::Command, sync::Arc};

struct Fixture {
    desk: Desk,
    exe: PathBuf,
    note: PathBuf,
    result: PathBuf,
    id: TaskId,
    context: Arc<rd_research::Context>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("rd-harness-").tempdir()?;
        let vault = dir.path().join("测试库");
        fs::create_dir_all(vault.join("研究概念"))?;
        let note = vault.join("研究概念/仅此一段.md");
        fs::write(&note, "---\nproject: 测试课题\n---\nChosen passage\nDo not send this line")?;
        let mut desk = Desk::new(
            Store::open(&dir.path().join("缓存"))?,
            tokio::runtime::Handle::current(),
        )?;
        desk.bind_vault(&vault)?;
        let project = desk.add_project("测试课题".into());
        desk.change_project(project);
        let exe = dir.path().join("omp.exe");
        fs::write(&exe, b"not an executable")?;
        let doc = desk.roots.read_text(&FileRef {
            root: desk.vault_id,
            path: RelPath::new("研究概念/仅此一段.md")?,
        })?;
        let evidence = Evidence {
            id: EvidenceId::new(),
            source: Source::Text {
                file: doc.file.clone(),
                sha: doc.revision.unwrap(),
                lines: LineSpan { start: 4, end: 4 },
            },
            excerpt: "Chosen passage".into(),
            verified: false,
        };
        let item = Material::editable(desk.project_id, evidence).in_document(&doc)?;
        let context = Arc::new(build_context(desk.project_id, &[item], "请解释选段")?);
        let result = dir.path().join("回传.json");
        Ok(Self { desk, exe, note, result, context, id: TaskId::new(), _dir: dir })
    }

    fn request(&self) -> Result<Request> {
        Request::capture(&self.desk, self.id, Goal::Ask, self.context.clone())
    }

    fn plan(&self) -> Result<Plan> {
        self.request()?.prepare(self.exe.clone())
    }

    fn answer(&self, handoff: &Provenance, answer: serde_json::Value) -> Result<()> {
        fs::write(&self.result, serde_json::json!({
            "handoff": handoff.id(), "answer": answer
        }).to_string())?;
        Ok(())
    }

    fn stage(&self, plan: &Plan) -> ProposalId {
        self.desk.gate.stage(plan.scope().clone(), Effect::Run(plan.launch().clone()))
    }
}

fn valid() -> serde_json::Value {
    serde_json::json!({"text":"Check [S1]", "sources":["S1"], "action":null})
}

#[tokio::test]
async fn console_receives_only_fixed_flags_and_an_empty_private_directory() -> anyhow::Result<()> {
    let f = Fixture::new()?;
    let source = f.exe.with_extension("rs");
    let receipt = f.exe.with_extension("receipt");
    fs::write(&source, r#"
        use std::{env, fs, io::{self, IsTerminal}};
        fn main() {
            let out = env::current_exe().unwrap().with_extension("receipt");
            let cwd = env::current_dir().unwrap();
            let flags = env::args().skip(1).collect::<Vec<_>>().join(" ");
            let console = io::stdin().is_terminal() && io::stdout().is_terminal();
            let keys = env::vars().map(|(name, _)| name).collect::<Vec<_>>().join("|");
            let n = fs::read_dir(&cwd).unwrap().count();
            fs::write(out, format!("{flags}\n{}\n{console}\n{n}\n{keys}", cwd.display())).unwrap();
        }
    "#)?;
    let build = Command::new("rustc").args(["--edition=2024", "--crate-name", "probe"])
        .arg(&source).arg("-o").arg(&f.exe).output()?;
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let plan = f.plan()?;
    let rejected = f.stage(&plan);
    assert!(f.desk.gate.decide(rejected, Decision::Reject)?.is_none());
    assert!(f.desk.gate.decide(rejected, Decision::Approve).is_err());
    assert!(!receipt.exists() && !plan.launch().cwd.exists());
    let id = f.stage(&plan);
    let permit = f.desk.gate.decide(id, Decision::Approve)?.unwrap();
    assert!(f.desk.gate.decide(id, Decision::Approve).is_err());
    let cwd = plan.launch().cwd.clone();
    let profile = plan.launch().env.clone();
    assert!(profile.keys().all(|k| matches!(k.as_str(), "PI_CODING_AGENT_DIR" | "PI_CONFIG_DIR")));
    assert_eq!(cwd.parent(), Some(f.desk.store.root()));
    let (console, _) = plan.open(permit)?;
    console.wait()?;
    let observed = fs::read_to_string(receipt)?;
    let mut lines = observed.lines();
    assert_eq!(lines.next(), Some("--no-session --no-tools --no-context-files --no-rules --no-skills"));
    assert_eq!(lines.next(), cwd.to_str());
    assert_eq!(lines.next(), Some("true"));
    assert_eq!(lines.next(), Some("0"));
    let keys = lines.next().unwrap().split('|').collect::<Vec<_>>();
    assert!(keys.iter().all(|k| profile.contains_key(*k) || matches!(
        k.to_ascii_uppercase().as_str(),
        "SYSTEMROOT" | "WINDIR" | "TEMP" | "TMP" | "USERPROFILE" | "APPDATA" | "LOCALAPPDATA" | "SYSTEMDRIVE" | "PROGRAMDATA"
    )));
    assert!(profile.keys().all(|key| keys.contains(&key.as_str())));
    Ok(())
}

#[tokio::test]
async fn a_verbatim_path_cannot_launch_an_omp_from_the_vault() -> Result<()> {
    let mut f = Fixture::new()?;
    let program = f.note.with_file_name("omp.exe");
    fs::write(&program, b"not an installed CLI")?;
    f.exe = fs::canonicalize(program)?;
    assert!(matches!(f.plan(), Err(DeskError::Denied(_))));
    Ok(())
}

#[tokio::test]
async fn unapproved_material_is_not_sent() -> Result<()> {
    let f = Fixture::new()?;
    let plan = f.plan()?;
    let preview = f.request()?.preview(plan.provenance(), false)?;
    assert!(preview.text().contains("请解释选段") && preview.text().contains("Chosen passage"));
    assert!(!preview.text().contains("Do not send") && !preview.text().contains("仅此一段.md"));
    assert!(!preview.text().contains(&f.desk.project_id.to_string()));
    assert!(matches!(preview.copy(Decision::Reject), Err(DeskError::Denied(_))));
    let approved = f.request()?.preview(plan.provenance(), false)?;
    let shown = approved.text().to_owned();
    assert_eq!(approved.copy(Decision::Approve)?.value, shown);
    let stale = f.request()?.preview(plan.provenance(), false)?;
    fs::write(&f.note, "Changed")?;
    assert!(stale.copy(Decision::Approve).is_err());
    Ok(())
}

#[tokio::test]
async fn late_harness_result_cannot_cross_scope() -> Result<()> {
    let mut f = Fixture::new()?;
    let handoff = f.plan()?.provenance().clone();
    f.answer(&handoff, valid())?;
    let restored: Provenance = serde_json::from_slice(&serde_json::to_vec(&handoff)?)?;
    assert_eq!(f.request()?.import(&restored, &f.result)?.value.answer.text, "Check [S1]");
    assert!(f.request()?.import(f.plan()?.provenance(), &f.result).is_err());
    let old = f.id;
    f.id = TaskId::new();
    assert!(f.request()?.import(&restored, &f.result).is_err());
    f.id = old;
    Arc::make_mut(&mut f.context).query = "different question".into();
    assert!(f.request()?.import(&restored, &f.result).is_err());
    let other = f.desk.add_project("其他课题".into());
    f.desk.change_project(other);
    assert!(f.request().is_err());
    Ok(())
}

#[tokio::test]
async fn queued_import_pins_evidence_until_task_linkage() -> Result<()> {
    let f = Fixture::new()?;
    let handoff = f.plan()?.provenance().clone();
    f.answer(&handoff, valid())?;
    let delivery = f.request()?.import(&handoff, &f.result)?;
    assert_eq!(delivery.value.sha, Revision::file(&f.result)?);
    assert_eq!(delivery.value.answer.sources, ["S1"]);
    assert!(fs::write(&f.note, "Changed").is_err());
    drop(delivery);
    fs::write(&f.note, "---\nproject: 测试课题\n---\nChosen passage\nChanged outside the selection")?;
    assert!(f.request()?.import(&handoff, &f.result).is_err());
    Ok(())
}

#[tokio::test]
async fn changed_program_or_modified_arguments_revoke_the_handoff() -> Result<()> {
    let f = Fixture::new()?;
    let plan = f.plan()?;
    let mut command = plan.launch().clone();
    command.args.push("--continue".into());
    let id = f.desk.gate.stage(plan.scope().clone(), Effect::Run(command));
    let permit = f.desk.gate.decide(id, Decision::Approve)?.unwrap();
    assert!(matches!(plan.open(permit), Err(DeskError::Denied(_))));
    let plan = f.plan()?;
    let permit = f.desk.gate.decide(f.stage(&plan), Decision::Approve)?.unwrap();
    fs::write(&f.exe, b"other bytes")?;
    assert!(matches!(plan.open(permit), Err(DeskError::Conflict(_))));
    Ok(())
}

#[tokio::test]
async fn unknown_citation_cannot_be_linked() -> Result<()> {
    let f = Fixture::new()?;
    let handoff = f.plan()?.provenance().clone();
    for (text, sources) in [
        ("Unknown", vec!["S2"]), ("Missing", vec![]),
        ("Hidden [S2]", vec!["S1"]), ("Duplicate", vec!["S1", "S1"]),
    ] {
        f.answer(&handoff, serde_json::json!({"text":text, "sources":sources, "action":null}))?;
        assert!(f.request()?.import(&handoff, &f.result).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn harness_action_is_only_a_proposal() -> Result<()> {
    let f = Fixture::new()?;
    let handoff = f.plan()?.provenance().clone();
    let original = fs::read(&f.note)?;
    f.answer(&handoff, serde_json::json!({
        "text": "Check [S1]", "sources": ["S1"],
        "action": { "type": "replace", "file": "S1", "base": Revision::of(&original),
                    "original": "Chosen", "replacement": "Proposed" }
    }))?;
    let result = f.request()?.import(&handoff, &f.result)?;
    assert!(matches!(result.value.answer.action, Some(Action::Replace { file, .. }) if file == "S1"));
    assert_eq!(fs::read(&f.note)?, original);
    Ok(())
}

#[tokio::test]
async fn unsupported_output_never_becomes_a_result() -> Result<()> {
    let f = Fixture::new()?;
    let handoff = f.plan()?.provenance().clone();
    for raw in ["tool transcript", "", "{}", &valid().to_string()] {
        fs::write(&f.result, raw)?;
        assert!(f.request()?.import(&handoff, &f.result).is_err());
    }
    for bad in [
        serde_json::json!({"text":"[S1]", "sources":["S1"], "action":{"type":"run","exe":"cmd.exe"}}),
        serde_json::json!({"text":"[S1]", "sources":["S1"], "action":null, "verified":true}),
        serde_json::json!({"text":"x".repeat(512 * 1024), "sources":["S1"], "action":null}),
    ] {
        f.answer(&handoff, bad)?;
        assert!(f.request()?.import(&handoff, &f.result).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn missing_harness_does_not_switch_provider() -> Result<()> {
    let mut f = Fixture::new()?;
    f.exe = f.exe.with_file_name("gone").join("omp.exe");
    assert!(matches!(f.plan(), Err(DeskError::Missing(_))));
    Ok(())
}
