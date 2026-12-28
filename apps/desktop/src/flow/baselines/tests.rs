use super::*;

fn imp(revision: &str) -> Implementation {
    Implementation { repo: "https://github.com/nmslib/hnswlib".into(), revision: revision.into(), checkout: None }
}
fn seed(cx:&mut Desk,id:PaperId,key:&str, projects:Vec<ProjectId>){
    cx.papers.retain(|p|p.id!=id);
    cx.papers.push(PaperInfo{id,title:"Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs".into(),key:key.into(),bibtex:String::new(),report:None,pdf:None,sha:Some(Revision::of(b"HNSW")),projects});
}
fn boot(path: &std::path::Path, id: PaperId) -> rd_core::Result<(Desk, ProjectId, ProjectId)> {
    let mut cx = Desk::new(rd_store::Store::open(path)?, tokio::runtime::Handle::current())?;
    let p1 = cx.add_project("Alpha".into());
    let p2 = cx.add_project("Beta".into());
    seed(&mut cx, id, "1603.09320", vec![p1, p2]);
    cx.change_project(p1);
    Ok((cx, p1, p2))
}

#[tokio::test]
async fn shared_code_snapshot_and_switches() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-baselines-").tempdir().expect("tempdir");
    let id = PaperId::new();
    let (mut cx, p1, p2) = boot(&dir.path().join("ws1"), id)?;
    set_code(&cx, id, &imp("v0.9"))?;
    let pinned = pin(&cx, id)?;
    assert_eq!(pinned.paper, id); assert_eq!(pinned.project, p1); assert!(pinned.implementation == imp("v0.9"));
    set_code(&cx, id, &imp("v1.0"))?;
    assert_eq!(code(&cx, id)?.unwrap().revision, "v1.0");
    let saved = baselines(&cx)?; assert_eq!(saved.len(), 1); assert_eq!(saved[0].implementation.revision, "v0.9");
    cx.change_project(p2); assert!(baselines(&cx)?.is_empty()); assert!(code(&cx, id)?.unwrap() == imp("v1.0"));
    assert_eq!(pin(&cx, id)?.implementation.revision, "v1.0");
    cx.change_project(p1); assert_eq!(baselines(&cx)?[0].implementation.revision, "v0.9");
    cx.leave_project(); assert!(!cx.has_project()); assert!(baselines(&cx).map_or(true, |b| b.is_empty())); assert!(pin(&cx, id).is_err());
    assert_eq!(code(&cx, id)?.unwrap().revision, "v1.0"); Ok(())
}

#[tokio::test]
async fn unlinked_and_stale_paper_cannot_pin() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-baselines-").tempdir().expect("tempdir");
    let id = PaperId::new(); let (mut cx, p1, p2) = boot(&dir.path().join("ws1"), id)?;
    set_code(&cx, id, &imp("v1"))?; let _ = pin(&cx, id)?; set_code(&cx, id, &imp("v2"))?;
    let other = PaperId::new(); seed(&mut cx, other, "unlinked", vec![p1]); set_code(&cx, other, &imp("v1"))?; seed(&mut cx, other, "unlinked", vec![]); assert!(pin(&cx, other).is_err());
    seed(&mut cx, id, "1603.09320", vec![p2]); assert!(pin(&cx, id).is_err());
    assert!(baselines(&cx).map_or(true, |b| !b.iter().any(|x| x.paper == other) && b.iter().all(|x| x.implementation.revision == "v1"))); Ok(())
}

#[tokio::test]
async fn unpin_keeps_global_code() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-baselines-").tempdir().expect("tempdir");
    let id = PaperId::new(); let (cx, p1, _) = boot(&dir.path().join("ws1"), id)?;
    set_code(&cx, id, &imp("v1"))?; let _ = pin(&cx, id)?; unpin(&cx, id)?;
    assert!(baselines(&cx)?.is_empty()); assert!(code(&cx, id)?.unwrap() == imp("v1"));
    set_code(&cx, id, &imp("v2"))?; let repinned = pin(&cx, id)?;
    assert_eq!(repinned.project, p1); assert_eq!(baselines(&cx)?[0].implementation.revision, "v2"); Ok(())
}

#[tokio::test]
async fn separate_workspace_is_isolated() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-baselines-").tempdir().expect("tempdir");
    let id = PaperId::new(); let (cx1, _, _) = boot(&dir.path().join("ws1"), id)?;
    set_code(&cx1, id, &imp("v1"))?; let _ = pin(&cx1, id)?;
    let (cx2, _, _) = boot(&dir.path().join("ws2"), id)?;
    assert!(code(&cx2, id)?.is_none()); assert!(baselines(&cx2)?.is_empty());
    set_code(&cx2, id, &imp("v2"))?; let _ = pin(&cx2, id)?;
    assert_eq!(baselines(&cx1)?[0].implementation.revision, "v1"); assert_eq!(baselines(&cx2)?[0].implementation.revision, "v2"); Ok(())
}

#[tokio::test]
#[ignore = "opt-in: requires local RD_HNSW_REPO and RD_HNSW_PDF fixtures"]
async fn real_hnsw_pinned_protocol_two_projects() -> anyhow::Result<()> {
    use crate::flow::lab::{Binding, Form, Message, Work};
    let repo = std::path::PathBuf::from(std::env::var("RD_HNSW_REPO")?);
    let pdf = std::path::PathBuf::from(std::env::var("RD_HNSW_PDF")?);
    anyhow::ensure!(repo.join("hnswlib/hnswlib.h").is_file(), "RD_HNSW_REPO lacks hnswlib/hnswlib.h");
    anyhow::ensure!(pdf.is_file(), "RD_HNSW_PDF is not a file");
    let pdf_sha = Revision::file(&pdf)?;
    anyhow::ensure!(pdf_sha.to_string() == "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8", "RD_HNSW_PDF SHA mismatch");
    let head = rd_lab::git_head(&repo).ok_or_else(|| anyhow::anyhow!("RD_HNSW_REPO has no readable Git HEAD"))?;
    anyhow::ensure!((head.len() == 40 || head.len() == 64) && head.bytes().all(|b| b.is_ascii_hexdigit()), "RD_HNSW_REPO HEAD is not a full hex commit");
    let workspace = tempfile::Builder::new().prefix("rd-hnsw-real-").tempdir()?;
    let id = PaperId::new();
    let (mut cx, project_a, project_b) = boot(&workspace.path().join("ws"), id)?;
    let paper = cx.papers.iter_mut().find(|paper| paper.id == id).ok_or_else(|| anyhow::anyhow!("seeded paper missing"))?;
    paper.sha = Some(pdf_sha);
    paper.pdf = Some(pdf);
    let mut code_a = imp(&head);
    code_a.checkout = Some(repo);
    let saved_code = set_code(&cx, id, &code_a)?;
    let checkout = saved_code.checkout.clone().expect("validated code folder");
    let binding = Binding::selected(checkout.clone());
    let baseline_a = pin(&cx, id)?;
    let work_a = Work::new(&cx)?;
    let mut form = Form { baseline: Some(baseline_a), ..Default::default() };
    form.name = "hnsw-pinned-baseline".into();
    form.hypothesis = "The pinned local hnswlib HEAD is the paper implementation.".into();
    form.data_scope = "local read-only hnswlib fixture".into();
    form.constraints = "local inputs only; no network; no execution".into();
    form.metric = "recall".into();
    form.unit = "fraction".into();
    form.program.exe = std::env::current_exe()?.display().to_string();
    let run_a = std::sync::Arc::new(form.clone().prepare(&work_a, &binding)?.0);
    let origin_a = run_a.paper_origin.as_ref().ok_or_else(|| anyhow::anyhow!("baseline run lacks paper_origin"))?;
    assert_eq!(origin_a.paper, id);
    assert_eq!(origin_a.pdf, Some(pdf_sha));
    assert_eq!(origin_a.revision, head);
    assert_eq!(origin_a.repository, saved_code.repo);
    work_a.persist(&run_a)?;
    cx.change_project(project_b);
    assert_eq!(code(&cx, id)?, Some(saved_code.clone()));
    assert!(baselines(&cx)?.is_empty());
    assert!(cx.store.list::<rd_lab::Run>(rd_store::Table::Run, &cx.key())?.is_empty());
    let work_b = Work::new(&cx)?;
    assert!(form.clone().prepare(&work_b, &binding).is_err());
    let baseline_b = pin(&cx, id)?;
    assert_eq!(baseline_b.project, project_b);
    assert_eq!(baseline_b.implementation.revision, head);
    let other_head = format!("{}{}", if head.starts_with('0') { "1" } else { "0" }, &head[1..]);
    let mut code_other = imp(&other_head);
    code_other.checkout = Some(checkout.clone());
    set_code(&cx, id, &code_other)?;
    let baseline_b_other = pin(&cx, id)?;
    assert_eq!(baseline_b_other.implementation.revision, other_head);
    let mut form_b = form.clone();
    form_b.baseline = Some(baseline_b_other);
    assert!(matches!(form_b.prepare(&work_b, &binding), Err(rd_core::DeskError::Conflict(_))));
    cx.change_project(project_a);
    let pins_a = baselines(&cx)?;
    assert_eq!(pins_a.len(), 1);
    assert_eq!(pins_a[0].implementation.revision, head);
    let (valid_a, _) = form.prepare(&Work::new(&cx)?, &binding)?;
    assert_eq!(valid_a.paper_origin.as_ref().map(|origin| &origin.revision), Some(&head));
    let Message::Loaded(session) = Work::new(&cx)?.load()? else { unreachable!() };
    let durable = session.runs.iter().find(|run| run.id == run_a.id).expect("persisted A run");
    let durable_origin = durable.paper_origin.as_ref().ok_or_else(|| anyhow::anyhow!("durable run lacks paper_origin"))?;
    assert_eq!(durable_origin.paper, id);
    assert_eq!(durable_origin.pdf, Some(pdf_sha));
    assert_eq!(durable_origin.revision, head);
    let mut branch = Form::inherit(run_a.clone(), false);
    branch.hypothesis = "Branch retains the pinned paper origin.".into();
    let (branch_run, _) = branch.prepare(&Work::new(&cx)?, &binding)?;
    assert_eq!(branch_run.experiment.parent_id, Some(run_a.experiment.id));
    let branch_origin = branch_run.paper_origin.as_ref().ok_or_else(|| anyhow::anyhow!("branch run lacks paper_origin"))?;
    assert_eq!(branch_origin.paper, id);
    assert_eq!(branch_origin.pdf, Some(pdf_sha));
    assert_eq!(branch_origin.revision, head);
    println!("{pdf_sha} {head}");
    Ok(())
}
#[tokio::test]
#[ignore = "opt-in: requires local RD_HNSW_REPO and RD_HNSW_PDF fixtures; same-binary child reports pdf_bytes"]
async fn real_run_paper_smoke() -> anyhow::Result<()> {
    use rd_core::{Decision, Evidence, Source};
    const DIGEST: &str = "f34f054861414fc3e86ce5200c02707cd615860b862b3d928ea6991528ac07e8";
    if std::env::var("RD_PAPER_SMOKE_CHILD").as_deref() == Ok("1") {
        anyhow::ensure!(std::env::var_os("RD_OUTPUT_DIR").is_some());
        let pdf = std::path::PathBuf::from(std::env::var("RD_HNSW_PDF")?);
        anyhow::ensure!(Revision::file(&pdf)?.to_string() == DIGEST);
        println!("\n{{\"pdf_bytes\":{}}}", std::fs::metadata(&pdf)?.len());
        return Ok(());
    }
    use crate::flow::lab::{Binding, Form, Message, Work};
    let pdf = std::path::PathBuf::from(std::env::var("RD_HNSW_PDF")?);
    let repo = std::path::PathBuf::from(std::env::var("RD_HNSW_REPO")?);
    anyhow::ensure!(pdf.is_absolute() && pdf.is_file(), "RD_HNSW_PDF must be an absolute file");
    anyhow::ensure!(repo.join("hnswlib/hnswlib.h").is_file(), "RD_HNSW_REPO lacks hnswlib/hnswlib.h");
    let pdf_sha = Revision::file(&pdf)?;
    anyhow::ensure!(pdf_sha.to_string() == DIGEST, "RD_HNSW_PDF SHA mismatch");
    let pdf_len = std::fs::metadata(&pdf)?.len();
    let head = rd_lab::git_head(&repo).ok_or_else(|| anyhow::anyhow!("RD_HNSW_REPO has no readable Git HEAD"))?;
    anyhow::ensure!((head.len() == 40 || head.len() == 64) && head.bytes().all(|b| b.is_ascii_hexdigit()), "RD_HNSW_REPO HEAD is not a full hex commit");
    let tmp = tempfile::Builder::new().prefix("rd-paper-run-").tempdir()?;
    let id = PaperId::new();
    let (mut cx, project_a, project_b) = boot(&tmp.path().join("app-data"), id)?;
    let seeded = cx.papers.iter_mut().find(|p| p.id == id).ok_or_else(|| anyhow::anyhow!("seeded paper missing"))?;
    seeded.sha = Some(pdf_sha); seeded.pdf = Some(pdf.clone());
    let mut code_a = imp(&head); code_a.checkout = Some(repo.clone());
    let saved_code = set_code(&cx, id, &code_a)?;
    let checkout = saved_code.checkout.clone().expect("validated code folder");
    let pinned = pin(&cx, id)?;
    let ingested = cx.store.put_object(&pdf)?;
    anyhow::ensure!(ingested == pdf_sha, "store ingest SHA mismatch");
    let scope = format!("{}/library", cx.workspace_key());
    let mut paper = rd_library::Paper::default();
    paper.id = id; paper.key = "1603.09320".into();
    paper.meta.title = "Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs".into();
    paper.meta.authors = "Yu A. Malkov and D. A. Yashunin".into();
    paper.meta.year = "2020".into(); paper.meta.arxiv = "1603.09320".into(); paper.meta.doi = "10.1109/TPAMI.2018.2889473".into();
    paper.folders = vec!["Vector search".into()]; paper.tags = vec!["ANN".into(), "Graph search".into()]; paper.projects = vec![project_a, project_b];
    paper.attach(pdf_sha, "1603.09320", None);
    for version in &paper.versions {
        cx.store.put(rd_store::Table::PaperVersion, &scope, &format!("{}:{}", paper.id, version.sha), &(paper.id, version))?;
    }
    cx.store.put(rd_store::Table::Paper, &scope, &paper.id.to_string(), &paper)?;
    for project in [project_a, project_b] {
        cx.store.put(rd_store::Table::ProjectPaper, &scope, &format!("{project}:{id}"), &(project, id))?;
    }
    let worker = rd_reader::PdfWorker::new()?;
    let document = worker.open(&cx.store.object_path(pdf_sha), Some(pdf_sha), None)?;
    let layout = worker.layout(document.sha, 1)?;
    let block = layout.blocks.iter().find(|b| b.text.contains("Hierarchical"))
        .ok_or_else(|| anyhow::anyhow!("missing HNSW title in the original"))?;
    cx.remember(Evidence {
        id: Default::default(),
        source: Source::Pdf { sha: pdf_sha, page: 1, boxes: block.lines.iter().map(|line| line.bounds).collect() },
        excerpt: block.text.chars().take(160).collect(),
        verified: false,
    });
    drop(worker);
    let work = Work::new(&cx)?;
    let binding = match work.bind(Binding::selected(checkout.clone()), &tokio_util::sync::CancellationToken::new())? {
        Message::Attached(b) => b,
        _ => anyhow::bail!("Work::bind did not attach a persistent binding"),
    };
    assert_eq!(binding.path, checkout);
    let work = Work::new(&cx)?;
    let mut form = Form { baseline: Some(pinned), ..Default::default() };
    form.name = "hnsw-paper-smoke".into(); form.hypothesis = "Check the archived HNSW input size".into();
    form.data_scope = "HNSW manuscript · arXiv:1603.09320".into(); form.constraints = "Input integrity check only · no ANN evaluation".into();
    form.metric = "pdf_bytes".into(); form.unit = "bytes".into();
    form.program.exe = std::env::current_exe()?.display().to_string();
    form.program.args = ["--ignored", "--exact", "flow::baselines::tests::real_run_paper_smoke", "--nocapture", "--test-threads=1"].map(String::from).to_vec();
    form.inputs = pdf.display().to_string();
    form.env = format!("RD_PAPER_SMOKE_CHILD=1\nRD_HNSW_PDF={}", pdf.display());
    form.timeout_s = 30;
    let run = form.clone().prepare(&work, &binding)?.0;
    let origin = run.paper_origin.as_ref().ok_or_else(|| anyhow::anyhow!("baseline run lacks paper_origin"))?;
    assert_eq!(origin.paper, id); assert_eq!(origin.pdf, Some(pdf_sha));
    assert_eq!(origin.revision, head); assert_eq!(origin.repository, saved_code.repo);
    let runs = cx.store.root().join("runs");
    run.experiment.source_manifest.archive(|path| cx.store.put_object(path))?;
    let pending = cx.gate.stage(run.scope(cx.scope()), run.effect(&runs)?);
    let permit = cx.gate.decide(pending, Decision::Approve)?.expect("explicit test approval");
    let run_origin = run.paper_origin.clone();
    let end = rd_lab::execute(run, permit, &runs, tokio_util::sync::CancellationToken::new(), |_| {}).await?;
    assert_eq!(end.status, rd_lab::RunStatus::Succeeded, "{}", end.detail);
    work.persist(&end)?;
    assert_eq!(end.observations.len(), 1); assert_eq!(end.observations[0].value, Some(pdf_len as f64));
    assert!(end.drift.is_empty());
    assert_eq!(end.paper_origin, run_origin);
    println!("Input-only smoke · pdf_bytes={pdf_len} · {head} · run {}", end.id);
    cx.change_project(project_b);
    assert_eq!(code(&cx, id)?, Some(saved_code.clone())); assert!(baselines(&cx)?.is_empty());
    assert!(cx.store.list::<rd_lab::Run>(rd_store::Table::Run, &cx.key())?.is_empty());
    let work_b = Work::new(&cx)?; assert!(form.clone().prepare(&work_b, &binding).is_err());
    cx.change_project(project_a);
    assert_eq!(baselines(&cx)?.len(), 1); assert_eq!(cx.store.list::<rd_lab::Run>(rd_store::Table::Run, &cx.key())?.len(), 1);
    if std::env::var("RD_KEEP_RUN_PROFILE").as_deref() == Ok("1") {
        println!("rd-paper-run profile retained at {}", tmp.keep().display());
    }
    Ok(())
}
#[tokio::test]
async fn url_injection_rejected() -> rd_core::Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-baselines-").tempdir().expect("tempdir");
    let id = PaperId::new(); let (cx, _, _) = boot(&dir.path().join("ws1"), id)?;
    set_code(&cx, id, &imp("v1"))?;
    let bad_repos = [
        "http://github.com/nmslib/hnswlib",
        "git@github.com:nmslib/hnswlib.git",
        "ftp://github.com/nmslib/hnswlib",
        "https://user:secret@github.com/nmslib/hnswlib",
        "https://github.com@evil.com/nmslib/hnswlib",
        "https://github.com.evil.com/nmslib/hnswlib",
        "https://example.com/nmslib/hnswlib",
        "https://github.com/nmslib/hnswlib#fragment",
        "https://github.com/nmslib/hnswlib?access_token=secret",
    ];
    for repo in bad_repos { let bad = Implementation { repo: repo.into(), revision: "v1".into(), checkout: None }; assert!(bad.validated().is_err(), "{repo}"); assert!(set_code(&cx, id, &bad).is_err(), "{repo}"); }
    for revision in [ "v1;ghp_secret123", "v1\nsecret", "v1 $(id)"] { let bad = Implementation { repo: "https://github.com/nmslib/hnswlib".into(), revision: revision.into(), checkout: None }; assert!(bad.validated().is_err(), "{revision:?}"); assert!(set_code(&cx, id, &bad).is_err(), "{revision:?}"); }
    assert_eq!(code(&cx, id)?.unwrap().revision, "v1"); Ok(())
}
