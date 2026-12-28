//! End-to-end, no network or model: exercise real storage, PDFium, processes, publishing and migration.
#![cfg(windows)]
use rd_core::*;
use rd_lab::{Direction, Experiment, MetricSpec, Program, Restore, Run, RunSpec, RunStatus};
use rd_platform::{Permit, RootKind};
use rd_reader::PdfWorker;
use rd_research::{NoteInput, NoteKind, draft_note};
use rd_store::Store;
use rd_writing::{
    Candidate, Manuscript, Mode, Reference, Revisions, bind, evidence_paragraph,
    project_manuscript, scan_markers,
};
use research_desk::desk::Desk;
use std::{fs, path::PathBuf};
use tokio_util::sync::CancellationToken;

fn approve(cx: &Desk, scope: Scope, effect: Effect) -> Result<Permit> {
    let id = cx.gate.stage(scope, effect);
    Ok(cx
        .gate
        .decide(id, Decision::Approve)?
        .expect("explicit test approval"))
}
async fn evaluate(cx: &Desk, exp: Experiment) -> anyhow::Result<Run> {
    let runs = cx.store.root().join("runs");
    let run = Run::prepare(exp)?;
    run.experiment
        .source_manifest
        .archive(|file| cx.store.put_object(file))?;
    let permit = approve(cx, run.scope(cx.scope()), run.effect(&runs)?)?;
    let end = rd_lab::execute(run, permit, &runs, CancellationToken::new(), |_| {}).await?;
    assert_eq!(
        end.status,
        RunStatus::Succeeded,
        "{}: build={:?}, evaluation={:?}",
        end.detail,
        fs::read_to_string(
            runs.join(end.id.to_string())
                .join("artifacts/build-1.stderr.log")
        ),
        fs::read_to_string(runs.join(end.id.to_string()).join("stderr.log"))
    );
    Ok(end)
}

#[tokio::test]
async fn read_propose_measure_publish_and_recover_without_the_original_database()
-> anyhow::Result<()> {
    let tmp = tempfile::Builder::new().prefix("研舟 联调 ").tempdir()?;
    let fixture = xtask::fixtures::write_fixture(&tmp.path().join("研究样本"))?;
    let data = tmp.path().join("工作台数据");
    let mut cx = Desk::new(Store::open(&data)?, tokio::runtime::Handle::current())?;
    cx.bind_vault(&fixture.vault)?;
    let project = cx.add_project("recall-check".into());
    cx.change_project(project);
    let mut inv = rd_library::scan(&fixture.vault)?;
    let mut catalog = rd_library::Catalog::default();
    catalog.reconcile(&mut inv)?;
    let report = catalog
        .notes
        .iter()
        .find(|n| n.paired.is_some())
        .unwrap()
        .id;
    let paper_id = catalog
        .papers
        .iter()
        .find(|p| p.reports.contains(&report))
        .unwrap()
        .id;
    assert_eq!(catalog.notes.iter().filter(|n| n.report).count(), 2);
    let paired = catalog
        .notes
        .iter()
        .find_map(|n| n.paired.as_ref())
        .unwrap();
    assert_eq!(fixture.vault.join(paired), fixture.pdf);
    assert!(catalog.notes.iter().any(|n| n.report && n.paired.is_none()));
    let worker = PdfWorker::new()?;
    let sha = cx.store.put_object(&fixture.pdf)?;
    let original = worker.open(&cx.store.object_path(sha), Some(sha), None)?;
    let frame = worker.render_page(sha, 1, 960)?;
    let block = frame
        .layout
        .blocks
        .iter()
        .find(|b| b.text.contains("32 vectors"))
        .unwrap();
    let source = Source::Pdf {
        sha,
        page: 1,
        boxes: block.lines.iter().map(|l| l.bounds).collect(),
    };
    let claim = Evidence {
        id: EvidenceId::new(),
        verified: true,
        excerpt: block.text.clone(),
        source: source.clone(),
    };
    cx.remember(claim.clone());
    let mut note = NoteInput {
        vault: cx.vault_id,
        project: cx.project_name.clone(),
        name: "候选排序".into(),
        kind: NoteKind::Idea,
        body: "候选顺序会改变召回率".into(),
        next_action: "固定真值并替换候选".into(),
        ..Default::default()
    };
    note.pdf_keys.insert(sha, "VectorProbe2026".into());
    let proposal = draft_note(&note, std::slice::from_ref(&claim))?;
    let saved = cx
        .roots
        .save(approve(&cx, cx.scope(), Effect::Save(proposal))?)?;
    assert!(saved.text.contains("status: raw"));
    let root = RootId::new();
    cx.roots
        .register(root, &fixture.project, RootKind::Project)?;
    let compiler = std::env::var_os("RD_TEST_RUSTC")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let out = std::process::Command::new("rustup")
                .args(["which", "rustc"])
                .output()
                .expect("rustup");
            PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
        });
    let mut spec = RunSpec::new(
        fixture.project.join("evaluate.exe"),
        MetricSpec::new("recall", "ratio", Direction::Higher),
    );
    spec.build.push(Program {
        exe: compiler,
        args: ["--edition=2024", "evaluate.rs", "-o", "evaluate.exe"]
            .map(String::from)
            .to_vec(),
    });
    spec.name = "top4".into();
    spec.constraints = "k=4,threads=1".into();
    spec.data_scope = "truth".into();
    spec.inputs.push(fixture.truth.clone());
    spec.args.push(fixture.truth.display().to_string());
    spec.evaluator = Some(RelPath::new("evaluate.rs")?);
    spec.variable = Some(RelPath::new("candidates.txt")?);
    let base = evaluate(
        &cx,
        Experiment::baseline(project, root, &fixture.project, "基线", spec.clone())?,
    )
    .await?;
    let file = FileRef {
        root,
        path: RelPath::new("candidates.txt")?,
    };
    let change = cx.roots.read_text(&file)?.change("1 2 3 4\n");
    let refused = cx.gate.stage(cx.scope(), Effect::Save(change.clone()));
    assert!(cx.gate.decide(refused, Decision::Reject)?.is_none());
    assert_eq!(fs::read_to_string(&fixture.candidates)?.trim(), "1 2 3 9");
    cx.roots
        .save(approve(&cx, cx.scope(), Effect::Save(change))?)?;
    let next = evaluate(&cx, base.experiment.branch("替换末项", spec)?).await?;
    assert_eq!(rd_lab::compare(&[&base], &[&next])?.delta, 0.25);
    let recovered = tmp.path().join("独立还原");
    fs::create_dir(&recovered)?;
    let resolve = |rev| cx.store.object_path(rev);
    let restore = Restore {
        roots: &cx.roots,
        object_path: &resolve,
    };
    let manifest = restore.plan_restore(&base.experiment.source_manifest, &recovered)?;
    restore.restore(approve(&cx, cx.scope(), Effect::Materialize(manifest))?)?;
    assert_eq!(
        fs::read_to_string(recovered.join("candidates.txt"))?.trim(),
        "1 2 3 9"
    );
    assert_eq!(fs::read_to_string(&fixture.candidates)?.trim(), "1 2 3 4");
    assert!(!recovered.join("truth.txt").exists());
    fs::write(&fixture.truth, "9 8 7 6")?;
    assert!(next.replay().is_err());
    let log = data
        .join("runs")
        .join(next.id.to_string())
        .join("stdout.log");
    let bytes = fs::read(&log)?;
    let observed = &next.observations[0];
    assert_eq!(observed.value, Some(1.0));
    let result = Evidence {
        id: EvidenceId::new(),
        verified: true,
        excerpt: "候选替换后召回率为 1.00。".into(),
        source: observed.source.clone(),
    };
    let chapter = FileRef {
        root: cx.vault_id,
        path: RelPath::new(fixture.chapter.strip_prefix(&fixture.vault)?)?,
    };
    let d = cx.roots.read_text(&chapter)?;
    let body = format!(
        "{}\n\n{}\n\n{}\n",
        d.text,
        evidence_paragraph(&claim, Some("VectorProbe2026"), Mode::Markdown)?,
        evidence_paragraph(&result, None, Mode::Markdown)?
    );
    cx.roots
        .save(approve(&cx, cx.scope(), Effect::Save(d.change(&body)))?)?;
    let bib = fs::read_to_string(&fixture.bib)?;
    let mut ms = Manuscript::new(project, Mode::Markdown);
    ms.add(chapter)?;
    let input = project_manuscript(
        &ms,
        Revisions {
            roots: &cx.roots,
            data_root: &data,
            expected: &[],
            papers: &[Reference {
                id: paper_id,
                versions: &[sha],
                key: "VectorProbe2026",
                bibtex: &bib,
            }],
        },
    )?;
    assert!(input.issues.is_empty(), "{:?}", input.issues);
    let mut scope = cx.scope();
    scope.revisions = input.sources.clone();
    let compiled = input
        .compile(
            &cx.roots,
            approve(&cx, scope, Effect::Build(input.launches()?))?,
            CancellationToken::new(),
        )
        .await?;
    let published = worker.open(&compiled.path, Some(compiled.sha), None)?;
    let mut text = String::new();
    for page in 1..=published.pages {
        text.push_str(&worker.text(published.sha, page)?);
    }
    assert!(!text.contains("rd:v1") && text.contains("Quartz"));
    drop(cx);
    let mut fresh = Desk::new(
        Store::open(&tmp.path().join("新机器"))?,
        tokio::runtime::Handle::current(),
    )?;
    fresh.bind_vault(&fixture.vault)?;
    assert!(fresh.evidence.is_empty());
    let scan = scan_markers(&fs::read_to_string(&fixture.chapter)?, Mode::Markdown);
    assert_eq!(scan.markers.len(), 2);
    let paper = bind(
        &scan.markers[0].anchor,
        Candidate::Pdf {
            sha: original.sha,
            pages: original.pages,
        },
    )?;
    assert_eq!(paper.source, source);
    let anchor = &scan.markers[1].anchor;
    let record = bind(
        anchor,
        Candidate::Run {
            id: next.id,
            stream: &Stream::Stdout,
            bytes: &bytes,
        },
    )?;
    assert_eq!(record.source, observed.source);
    assert!(!record.verified);
    assert!(
        bind(
            anchor,
            Candidate::Run {
                id: next.id,
                stream: &Stream::Stdout,
                bytes: b"modified"
            }
        )
        .is_err()
    );
    println!(
        "actual fixture recall: {:?} -> {:?}; compiled {} pages; recovered both sources",
        base.observations[0].value, observed.value, published.pages
    );
    Ok(())
}
