use super::*;
use rd_core::{Decision, Effect, Revision};
use rd_platform::{Gate, Roots, study_tools::StudyOpen};
use std::fs;
use tokio_util::sync::CancellationToken;

#[test]
fn asset_must_belong_to_a_configured_folder_not_a_similar_prefix() {
    let roots = [PathBuf::from(r"C:\研究\记录")];
    assert!(asset_base(&roots, Path::new(r"C:\研究\记录二\a.db")).is_err());
    assert!(asset_base(&roots, Path::new(r"C:\研究\记录\..\a.db")).is_err());
    assert!(asset_base(&roots, Path::new(r"C:\研究\记录\.git\x.ipynb")).is_err());
    assert_eq!(asset_base(&roots, Path::new(r"C:\研究\记录\结果\图.sqlite")).unwrap(), roots[0]);
}

#[test]
fn tern_handoff_checks_pinned_program_target_and_approval_before_dispatch() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-study-").tempdir()?;
    let folder = tmp.path().join("实验 & 模型");
    fs::create_dir(&folder)?;
    let program = tmp.path().join("tern.exe");
    // An inert fixture, never executable. Every call to handoff must fail before spawn.
    fs::write(&program, b"pinned bytes")?;
    let digest = Revision::of(b"pinned bytes").to_string();
    let target = folder.join("片段 ; 1.ipynb");
    fs::write(&target, b"{}")?;
    let roots = Roots::default();
    let gate = Gate::with_roots(roots.clone());
    let scope = rd_core::Scope::new(rd_core::WorkspaceId::new(), rd_core::ProjectId::new());
    let preview = Revision::of(b"{}");
    let prepare = |asset: (&Path, Revision), exe: &Path, pin: &str| {
        StudyOpen::prepare(&roots, scope.clone(), &folder, asset, exe, pin)
    };
    assert!(prepare((&target, preview), &program, "stale").is_err());
    let nested = folder.join("tern.exe");
    fs::copy(&program, &nested)?;
    assert!(prepare((&target, preview), &nested, &digest).is_err());
    assert!(prepare((&nested, preview), &program, &digest).is_err());
    assert!(matches!(
        prepare((&target, Revision::of(b"previous preview")), &program, &digest),
        Err(DeskError::Conflict(_))
    ));
    let other = folder.join("other.ipynb");
    fs::write(&other, b"{}")?;
    let separate = prepare((&other, preview), &program, &digest)?;
    let asset = prepare((&target, preview), &program, &digest)?;
    let Effect::Open(open) = asset.effect() else { panic!("not a handoff") };
    assert_eq!(open.revision, Some(preview));
    assert_eq!(open.launch.as_ref().unwrap().args, ["open", "--tab", target.to_str().unwrap()]);
    let approved = |effect: &Effect| gate.decide(gate.stage(scope.clone(), effect.clone()), Decision::Approve).unwrap().unwrap();
    let wrong = approved(separate.effect());
    assert!(matches!(asset.handoff(wrong), Err(DeskError::Denied(_))));
    let asset = prepare((&target, preview), &program, &digest)?;
    let permit = approved(asset.effect());
    fs::write(&target, b"changed")?;
    assert!(matches!(asset.handoff(permit), Err(DeskError::Conflict(_))));
    let permit = approved(separate.effect());
    gate.revoke_pending();
    assert!(matches!(separate.handoff(permit), Err(DeskError::Denied(_))));
    Ok(())
}

#[test]
fn git_discovery_ignores_loose_commands_and_projects_and_pins_the_native_binary() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-git-selection-").tempdir()?;
    let project = tmp.path().join("project");
    let installed = tmp.path().join("local tools/Git");
    let loose = tmp.path().join("tools");
    fs::create_dir_all(&loose)?;
    fs::write(loose.join("git.exe"), b"not a distribution")?;
    // Only the local test image's PE header is needed. These files are never executed.
    use std::io::Read;
    let mut header = [0_u8; 4096];
    fs::File::open(std::env::current_exe()?)?.read_exact(&mut header)?;
    for base in [&project, &installed] {
        fs::create_dir_all(base.join("cmd"))?;
        fs::create_dir_all(base.join("mingw64/bin"))?;
        fs::write(base.join("cmd/git.exe"), header)?;
        fs::write(base.join("mingw64/bin/git.exe"), header)?;
    }
    let roots = Roots::default();
    let dirs = [loose, project.join("cmd"), installed.join("cmd")];
    let (exe, digest) = git::detect(&roots, &[project], dirs)?;
    assert_eq!(exe, installed.join("mingw64/bin/git.exe"));
    fs::write(&exe, b"changed since review")?;
    assert!(git::pin(&exe, digest).is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "Set RD_HNSW_REPO to a disposable, explicitly authorized ordinary Git checkout"]
async fn approved_checkout_reads_head_without_updating_the_index() -> Result<()> {
    let folder = PathBuf::from(std::env::var_os("RD_HNSW_REPO").expect("RD_HNSW_REPO"));
    let roots = Roots::default();
    let gate = Gate::with_roots(roots.clone());
    let scope = rd_core::Scope::new(rd_core::WorkspaceId::new(), rd_core::ProjectId::new());
    let index = folder.join(".git/index");
    let before = fs::metadata(&index)?.modified()?;
    let (exe, digest) = git::resolve(&roots, std::slice::from_ref(&folder))?;
    let checkout = git::inspection(&folder, &exe)?;
    let permit = gate.decide(gate.stage(scope, checkout), Decision::Approve)?.unwrap();
    let report = git::read(roots, folder, digest, permit, CancellationToken::new()).await?;
    assert_eq!(report.head.as_deref(), Some(report.commits[0].id.as_str()));
    assert_eq!(fs::metadata(index)?.modified()?, before);
    Ok(())
}
