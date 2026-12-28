use rd_core::{Decision, Effect, RelPath, Result, Revision, RootId, Scope};
use rd_lab::{capture, list_entries, search_project, Restore, SnapshotSelection};
use rd_platform::{Gate, RootKind, Roots, WriteJournal};
use rd_store::{Store, Table};
use std::{fs, path::Path, sync::Arc};

struct Journal(Store);
impl WriteJournal for Journal {
    fn target(&self, root: RootId, target: &Path) -> Result<()> {
        self.0.put(
            Table::Journal,
            "restore-targets",
            &root.to_string(),
            &target,
        )
    }

    fn complete_target(&self, root: RootId) -> Result<()> {
        self.0
            .remove(Table::Journal, "restore-targets", &root.to_string())
    }

    fn pending(
        &self,
        file: &rd_core::FileRef,
        before: Option<Revision>,
        after: Revision,
        stage: &Path,
    ) -> Result<()> {
        self.0.put(
            Table::Journal,
            &file.root.to_string(),
            &file.path.to_string(),
            &(file, before, after, stage),
        )
    }

    fn finished(&self, file: &rd_core::FileRef) -> Result<()> {
        self.0.remove(
            Table::Journal,
            &file.root.to_string(),
            &file.path.to_string(),
        )
    }
}

#[test]
fn non_git_working_bytes_are_deduplicated_and_restore_never_overwrites() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-lab-").tempdir()?;
    let root = tmp.path().join("工程 文件");
    let dest = tmp.path().join("还原");
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir(root.join("datasets"))?;
    fs::create_dir(&dest)?;
    let data = tmp.path().join("应用数据");
    let store = Store::open(&data)?;
    let bytes = b"\xef\xbb\xbf// local unsaved in Git\r\n";
    fs::write(root.join("src/one.rs"), bytes)?;
    fs::write(root.join("src/two.rs"), bytes)?;
    fs::write(root.join(".env.production"), "not source")?;
    fs::write(root.join("credentials.json"), "private")?;
    fs::write(root.join("datasets/huge.rs"), "private")?;
    fs::write(root.join("params.txt"), "k=4")?;
    let mut roots = Roots::default()
        .with_data_dir(store.root())?
        .with_journal(Arc::new(Journal(store.clone())));
    let id = RootId::new();
    roots.register(id, &root, RootKind::Project)?;
    let entries = list_entries(&root, None)?;
    assert!(entries
        .iter()
        .any(|e| e.path.as_path() == std::path::Path::new("src") && e.directory));
    assert!(!entries
        .iter()
        .any(|e| e.path.to_string().contains("datasets")));
    let hits = search_project(&roots, id, &root, "local unsaved")?;
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].line, 1);
    let mut selection = SnapshotSelection::new(&root);
    selection.extra.push(RelPath::new("params.txt")?);
    let manifest = capture(&selection)?;
    assert!(manifest.git_head.is_none());
    assert_eq!(manifest.files.len(), 3);
    manifest.archive(|p| store.put_object(p))?;
    assert_eq!(fs::read_dir(store.root().join("objects"))?.count(), 2);
    let resolve = |sha| store.object_path(sha);
    let restore = Restore {
        roots: &roots,
        object_path: &resolve,
    };
    assert!(restore.plan_restore(&manifest, &root).is_err());
    let plan = restore.plan_restore(&manifest, &dest)?;
    let gate = Gate::with_roots(roots.clone());
    let pending = gate.stage(Scope::default(), Effect::Materialize(plan));
    assert!(gate.decide(pending, Decision::Reject)?.is_none());
    assert!(!dest.join("src/one.rs").exists());

    // A delayed response cannot stage a revoked restore or consume a newer preview.
    let mut request = rd_lab::Preparation::default();
    let old = Scope::default();
    let current = Scope::default();
    request.start(old.task_id);
    request.cancel();
    request.start(current.task_id);
    let plan = Effect::Materialize(restore.plan_restore(&manifest, &dest)?);
    assert!(request.stage(&gate, old.task_id, &old, &plan).is_none());
    let pending = request
        .stage(&gate, current.task_id, &current, &plan)
        .unwrap();
    let permit = gate.decide(pending, Decision::Approve)?.unwrap();
    let (queued, control) = rd_lab::DirectoryCommit::queue(permit);
    assert!(control.cancel());
    assert!(queued.begin().and_then(|p| restore.restore(p)).is_err());
    assert!(fs::read_dir(&dest)?.next().is_none());

    fs::write(root.join("src/one.rs"), "working change")?;
    assert!(manifest.verify().is_err());
    let pending = gate.stage(
        Scope::default(),
        Effect::Materialize(restore.plan_restore(&manifest, &dest)?),
    );
    restore.restore(gate.decide(pending, Decision::Approve)?.unwrap())?;
    assert_eq!(fs::read(dest.join("src/one.rs"))?, bytes);
    assert_eq!(fs::read(root.join("src/one.rs"))?, b"working change");
    assert_eq!(fs::read(dest.join("params.txt"))?, b"k=4");
    assert!(!dest.join("datasets").exists());
    assert!(restore.plan_restore(&manifest, &dest).is_err());
    Ok(())
}

#[test]
fn git_branch_distinguishes_unborn_packed_detached_and_invalid_heads() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-head-").tempdir()?;
    let git = tmp.path().join(".git");
    fs::create_dir(&git)?;
    let head = git.join("HEAD");
    let repo = rd_platform::study_tools::GitMetadata::project(&Roots::default(), tmp.path(), None)?;
    let sha = "b6c8fa642a82ec344b1d7eb22cd8948353c2c358";
    fs::write(&head, "ref: refs/heads/feature/实验-2\r\n")?;
    assert_eq!(rd_lab::git_branch(&repo).as_deref(), Some("feature/实验-2"));
    assert_eq!(rd_lab::git_head(tmp.path()), None);
    fs::write(
        git.join("packed-refs"),
        format!("{sha} refs/heads/feature/实验-2\n"),
    )?;
    assert_eq!(rd_lab::git_head(tmp.path()).as_deref(), Some(sha));
    fs::write(&head, sha)?;
    assert_eq!(rd_lab::git_head(tmp.path()).as_deref(), Some(sha));
    let detached = rd_lab::git_branch(&repo).unwrap();
    assert!(detached.contains("b6c8fa64") && !detached.contains(sha));
    for bad in [
        "../other",
        "a//b",
        "a\u{202e}b",
        "main\nsecond",
        "v.lock",
        "C:\\data",
    ] {
        fs::write(&head, format!("ref: refs/heads/{bad}"))?;
        assert!(rd_lab::git_branch(&repo).is_none());
    }
    fs::write(&head, format!("ref: refs/heads/{}", "a".repeat(512)))?;
    assert!(rd_lab::git_branch(&repo).is_none());
    fs::remove_file(head)?;
    assert!(rd_lab::git_branch(&repo).is_none());
    Ok(())
}

#[test]
fn input_contents_environment_locks_and_uncommitted_changes_invalidate_preview() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-lab-").tempdir()?;
    let root = tmp.path().join("repo");
    let dataset = tmp.path().join("data");
    fs::create_dir_all(root.join(".git/refs/heads"))?;
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n")?;
    let head = "b6c8fa642a82ec344b1d7eb22cd8948353c2c358";
    fs::write(root.join(".git/refs/heads/main"), head)?;
    fs::write(root.join("run.py"), "print(1)")?;
    fs::write(root.join("Cargo.lock"), "lock1")?;
    fs::create_dir(&dataset)?;
    fs::write(dataset.join("truth.txt"), "1 2 3 4")?;
    let mut selection = SnapshotSelection::new(&root);
    selection.inputs.push(dataset.clone());
    let initial = capture(&selection)?;
    assert_eq!(initial.git_head.as_deref(), Some(head));
    assert_eq!(initial.files.len(), 2);
    assert_eq!(initial.inputs[0].files[0].sha, Revision::of(b"1 2 3 4"));
    fs::write(dataset.join("truth.txt"), "1 2 3 9")?;
    assert!(initial.verify().is_err());
    fs::write(dataset.join("truth.txt"), "1 2 3 4")?;
    fs::write(root.join("Cargo.lock"), "lock2")?;
    assert!(initial.verify().is_err());
    fs::write(root.join("run.py"), "print(2)")?;
    let dirty = capture(&selection)?;
    assert_eq!(dirty.git_head, initial.git_head);
    assert!(dirty
        .files
        .iter()
        .any(|f| f.sha == Revision::of(b"print(2)")));
    Ok(())
}
