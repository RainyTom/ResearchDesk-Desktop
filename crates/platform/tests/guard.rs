#![cfg(windows)]

use rd_core::*;
use rd_platform::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::{Builder, TempDir};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Journal {
    staged: Mutex<Vec<PathBuf>>,
    finished: Mutex<Vec<FileRef>>,
    target: Mutex<Option<(RootId, PathBuf)>>,
    pending: Mutex<Vec<(FileRef, Revision, PathBuf)>>,
    completed: Mutex<Vec<RootId>>,
    interrupt: AtomicBool,
    tamper: AtomicBool,
    reject_target: AtomicBool,
    target_before_create: AtomicBool,
}

impl WriteJournal for Journal {
    fn pending(
        &self,
        file: &FileRef,
        _: Option<Revision>,
        after: Revision,
        stage: &Path,
    ) -> Result<()> {
        assert_eq!(Revision::file(stage)?, after);
        self.staged.lock().unwrap().push(stage.to_owned());
        self.pending
            .lock()
            .unwrap()
            .push((file.clone(), after, stage.to_owned()));
        if self.tamper.load(Ordering::Relaxed) {
            fs::write(stage, b"unapproved content")?;
        }
        Ok(())
    }

    fn finished(&self, file: &FileRef) -> Result<()> {
        if self.interrupt.load(Ordering::Relaxed) {
            return Err(DeskError::Unavailable("journal interrupted".into()));
        }
        self.finished.lock().unwrap().push(file.clone());
        Ok(())
    }

    fn target(&self, root: RootId, path: &Path) -> Result<()> {
        if self.reject_target.load(Ordering::Relaxed) {
            return Err(DeskError::Unavailable("target journal offline".into()));
        }
        self.target_before_create
            .store(!path.exists(), Ordering::Relaxed);
        *self.target.lock().unwrap() = Some((root, path.to_owned()));
        Ok(())
    }

    fn complete_target(&self, root: RootId) -> Result<()> {
        self.completed.lock().unwrap().push(root);
        Ok(())
    }
}

struct Fixture {
    temp: TempDir,
    root: PathBuf,
    id: RootId,
    roots: Roots,
    journal: Arc<Journal>,
}

impl Fixture {
    fn new(kind: RootKind) -> Self {
        let temp = Builder::new().prefix("研舟 guard ").tempdir().unwrap();
        let root = temp.path().join("project");
        fs::create_dir(&root).unwrap();
        let id = RootId::new();
        let journal = Arc::new(Journal::default());
        let mut roots = Roots::default().with_journal(journal.clone());
        roots.register(id, &root, kind).unwrap();
        Self {
            temp,
            root,
            id,
            roots,
            journal,
        }
    }

    fn file(&self, name: &str) -> FileRef {
        FileRef {
            root: self.id,
            path: RelPath::new(name).unwrap(),
        }
    }

    fn change(&self, name: &str, before: Option<Revision>, after: &str) -> Effect {
        Effect::Save(Change {
            file: self.file(name),
            before,
            after: after.into(),
        })
    }
}

fn approve(gate: &Gate, scope: Scope, effect: Effect) -> Permit {
    let id = gate.stage(scope, effect);
    gate.decide(id, Decision::Approve).unwrap().unwrap()
}

#[test]
fn saves_exact_bytes_outside_staging_and_keeps_the_displaced_version() {
    let f = Fixture::new(RootKind::Vault);
    let name = "论文写作/我的 课题/节一.md";
    let path = f.root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"\xef\xbb\xbfA\r\nB\r\n").unwrap();
    let original = f.roots.read_text(&f.file(name)).unwrap();
    assert_eq!(original.text, "A\nB\n");
    let gate = Gate::with_roots(f.roots.clone());
    let permit = approve(
        &gate,
        Scope::default(),
        Effect::Save(original.change("甲\n乙\n")),
    );
    let saved = f.roots.save(permit).unwrap();
    let bytes = "\u{feff}甲\r\n乙\r\n".as_bytes();
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(saved.revision, Some(Revision::of(bytes)));
    assert!(saved.bom && saved.crlf);
    let stage = &f.journal.staged.lock().unwrap()[0];
    assert!(!stage.starts_with(&f.root));
    assert_eq!(
        fs::read(backup_path(stage)).unwrap(),
        b"\xef\xbb\xbfA\r\nB\r\n"
    );
    assert_eq!(*f.journal.finished.lock().unwrap(), vec![f.file(name)]);
    fs::write(f.root.join(name), b"editable after publication").unwrap();
}

#[test]
fn an_external_save_or_create_collision_keeps_both_texts_for_review() {
    let f = Fixture::new(RootKind::Project);
    let name = "新 文.txt";
    let path = f.root.join(name);
    fs::write(&path, b"old").unwrap();
    let gate = Gate::with_roots(f.roots.clone());
    let pending = approve(
        &gate,
        Scope::default(),
        f.change(name, Some(Revision::of(b"old")), "draft"),
    );
    fs::write(&path, b"external").unwrap();
    assert!(matches!(f.roots.save(pending), Err(DeskError::Conflict(_))));
    let create = approve(&gate, Scope::default(), f.change(name, None, "another"));
    assert!(matches!(f.roots.save(create), Err(DeskError::Conflict(_))));
    assert_eq!(fs::read(path).unwrap(), b"external");
    let stages = f.journal.staged.lock().unwrap();
    assert_eq!(fs::read(&stages[0]).unwrap(), b"draft");
    assert_eq!(fs::read(&stages[1]).unwrap(), b"another");
    assert!(f.journal.finished.lock().unwrap().is_empty());
}

#[test]
fn rejection_edit_expiry_and_duplicate_decisions_grant_no_write() {
    let f = Fixture::new(RootKind::Project);
    let make = || f.change("new.txt", None, "approved");
    let scope = Scope::default();
    let gate = Gate::with_roots(f.roots.clone());
    let rejected = gate.stage(scope.clone(), make());
    assert!(gate.decide(rejected, Decision::Reject).unwrap().is_none());
    assert!(gate.decide(rejected, Decision::Approve).is_err());
    let superseded = approve(&gate, scope.clone(), make());
    let current = gate.stage(scope.clone(), make());
    assert!(f.roots.save(superseded).is_err());
    let expired_gate = Gate::with_roots_and_limits(f.roots.clone(), 1, Duration::ZERO);
    let expired = expired_gate.stage(scope, make());
    assert!(expired_gate.decide(expired, Decision::Approve).is_err());
    assert!(!f.root.join("new.txt").exists());
    assert!(f.journal.staged.lock().unwrap().is_empty());
    let once = gate.decide(current, Decision::Approve).unwrap().unwrap();
    assert!(gate.decide(current, Decision::Approve).is_err());
    f.roots.save(once).unwrap();
    assert_eq!(fs::read(f.root.join("new.txt")).unwrap(), b"approved");
}

#[test]
fn eviction_and_cancellation_retire_already_issued_authority() {
    let f = Fixture::new(RootKind::Project);
    let gate = Gate::with_roots_and_limits(f.roots.clone(), 1, Duration::from_secs(60));
    let old = approve(&gate, Scope::default(), f.change("one", None, "1"));
    let latest = approve(&gate, Scope::default(), f.change("two", None, "2"));
    assert!(f.roots.save(old).is_err());
    gate.clear();
    assert!(f.roots.save(latest).is_err());
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
}

#[test]
fn wrong_overlapping_and_rebound_roots_are_not_authority() {
    let mut f = Fixture::new(RootKind::Project);
    let nested = f.root.join("nested");
    fs::create_dir(&nested).unwrap();
    let external = f.temp.path().join("other");
    fs::create_dir(&external).unwrap();
    assert!(
        f.roots
            .register(RootId::new(), &nested, RootKind::Data)
            .is_err()
    );
    assert!(
        f.roots
            .register(f.id, &external, RootKind::Project)
            .is_err()
    );
    let mut wrong = f.file("a.txt");
    wrong.root = RootId::new();
    assert!(f.roots.resolve(&wrong).is_err());
    fs::rename(&f.root, f.temp.path().join("previous")).unwrap();
    fs::create_dir(&f.root).unwrap();
    fs::write(f.root.join("a.txt"), b"other tree").unwrap();
    assert!(f.roots.read_text(&f.file("a.txt")).is_err());
}

#[test]
fn vault_non_markdown_hidden_and_data_writes_are_rejected() {
    let f = Fixture::new(RootKind::Vault);
    let gate = Gate::with_roots(f.roots.clone());
    for name in ["notes.md", "附件/image.md", "论文精读/图.pdf"] {
        assert!(
            f.roots
                .save(approve(&gate, Scope::default(), f.change(name, None, "x")))
                .is_err()
        );
        assert!(!f.root.join(name).exists());
    }
    for name in [
        r"..\other.md",
        r".obsidian\config.md",
        "a.md:stream",
        "NUL.md",
        "a. ",
    ] {
        assert!(RelPath::new(name).is_err(), "{name}");
    }
    let data = Fixture::new(RootKind::Data);
    let gate = Gate::with_roots(data.roots.clone());
    assert!(
        data.roots
            .save(approve(
                &gate,
                Scope::default(),
                data.change("truth.txt", None, "x")
            ))
            .is_err()
    );
    assert!(!data.root.join("truth.txt").exists());
}

#[test]
fn junction_hardlink_and_case_alias_never_modify_the_real_target() {
    let f = Fixture::new(RootKind::Project);
    let outside = f.temp.path().join("external");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("leaf.txt"), b"outside").unwrap();
    let portal = f.root.join("portal");
    junction::create(&outside, &portal).unwrap();
    assert!(f.roots.resolve(&f.file("portal/leaf.txt")).is_err());
    fs::hard_link(outside.join("leaf.txt"), f.root.join("linked.txt")).unwrap();
    fs::write(f.root.join("Case.txt"), b"outside").unwrap();
    let gate = Gate::with_roots(f.roots.clone());
    for name in ["portal/leaf.txt", "linked.txt", "case.txt"] {
        let permit = approve(
            &gate,
            Scope::default(),
            f.change(name, Some(Revision::of(b"outside")), "wrong"),
        );
        assert!(f.roots.save(permit).is_err(), "{name}");
    }
    assert_eq!(fs::read(outside.join("leaf.txt")).unwrap(), b"outside");
    assert_eq!(fs::read(f.root.join("Case.txt")).unwrap(), b"outside");
    junction::delete(&portal).unwrap();
}

fn disclosure() -> Effect {
    Effect::Send(Disclosure {
        route: RouteSnapshot {
            provider_id: ProviderId::new(),
            kind: ProviderKind::LocalEndpoint,
            base_url: "http://127.0.0.1:8080/v1".into(),
            revision: 9,
            model_id: "selected".into(),
            weights: None,
            workspace: None,
        },
        requests: ["one", "two"]
            .map(|s| ModelRequest {
                system: None,
                messages: vec![Message {
                    role: "user".into(),
                    content: s.into(),
                }],
            })
            .into(),
        description: "选定两段".into(),
    })
}

#[test]
fn each_disclosed_call_rechecks_sources_and_task_cancellation_before_handoff() {
    let f = Fixture::new(RootKind::Project);
    fs::write(f.root.join("source"), b"original").unwrap();
    let mut scope = Scope::default();
    scope
        .revisions
        .push((f.file("source"), Revision::of(b"original")));
    let gate = Gate::with_roots(f.roots.clone());
    let mut calls = approve(&gate, scope.clone(), disclosure())
        .into_calls()
        .unwrap()
        .into_iter();
    let (route, request) = calls.next().unwrap().try_into_parts().unwrap();
    assert_eq!(route.model_id, "selected");
    assert_eq!(request.messages[0].content, "one");
    fs::write(f.root.join("source"), b"revised").unwrap();
    assert!(calls.next().unwrap().try_into_parts().is_err());
    assert!(calls.next().is_none());
    let calls = approve(&gate, Scope::default(), disclosure())
        .into_calls()
        .unwrap();
    gate.clear();
    assert!(calls.into_iter().all(|call| call.try_into_parts().is_err()));
    let unbound = Gate::default();
    let id = unbound.stage(scope, disclosure());
    assert!(
        unbound
            .decide(id, Decision::Approve)
            .and_then(|p| p.unwrap().into_calls())
            .is_err()
    );
}

#[test]
fn materialize_publishes_verified_bytes_only_to_an_empty_outside_directory() {
    let f = Fixture::new(RootKind::Project);
    let input = f.root.join("input.txt");
    let target = f.temp.path().join("恢复 副本");
    fs::write(&input, b"bytes\x00\xff").unwrap();
    fs::create_dir(&target).unwrap();
    let file = RelPath::new("目录/文件.txt").unwrap();
    let manifest = |target: &Path, sha| {
        Effect::Materialize(FileManifest {
            target: target.to_owned(),
            files: vec![(file.clone(), input.clone(), sha)],
        })
    };
    let gate = Gate::with_roots(f.roots.clone());
    assert!(
        f.roots
            .materialize(approve(
                &gate,
                Scope::default(),
                manifest(&target, Revision::of(b"stale"))
            ))
            .is_err()
    );
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    let sha = Revision::of(b"bytes\x00\xff");
    let id = f
        .roots
        .materialize(approve(&gate, Scope::default(), manifest(&target, sha)))
        .unwrap();
    assert_eq!(*f.journal.completed.lock().unwrap(), vec![id]);
    let resolved = f
        .roots
        .resolve(&FileRef {
            root: id,
            path: file.clone(),
        })
        .unwrap();
    assert_eq!(fs::read(resolved).unwrap(), b"bytes\x00\xff");
    assert!(
        f.roots
            .materialize(approve(&gate, Scope::default(), manifest(&target, sha)))
            .is_err()
    );
    assert!(
        f.roots
            .materialize(approve(
                &gate,
                Scope::default(),
                manifest(&f.root.join("nested"), sha)
            ))
            .is_err()
    );
    assert!(!f.root.join("nested").exists());
}

#[test]
fn materialize_rejects_case_colliding_destinations_before_publication() {
    let f = Fixture::new(RootKind::Project);
    let input = f.root.join("input.txt");
    fs::write(&input, b"data").unwrap();
    let target = f.temp.path().join("copy");
    let effect = Effect::Materialize(FileManifest {
        target: target.clone(),
        files: ["A/b.txt", "a/c.txt"]
            .map(|s| {
                (
                    RelPath::new(s).unwrap(),
                    input.clone(),
                    Revision::of(b"data"),
                )
            })
            .into(),
    });
    let gate = Gate::with_roots(f.roots.clone());
    assert!(
        f.roots
            .materialize(approve(&gate, Scope::default(), effect))
            .is_err()
    );
    assert!(!target.exists());
}

#[test]
#[ignore = "subprocess fixture launched by the parent guard test"]
fn pipe_fixture() {
    assert_eq!(std::env::var("RD_TEST_TEXT").as_deref(), Ok("中文 有空格"));
    assert!(std::env::var_os("LLAMA_API_KEY").is_none());
    println!("stdout: 中文 有空格");
    eprintln!("stderr: 独立流");
    if let Some(signal) = std::env::var_os("RD_TEST_WAIT") {
        use std::io::Write;
        let signal = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(signal)
            .unwrap();
        std::io::stdout().flush().unwrap();
        signal.lock().unwrap();
    }
    if let Some(path) = std::env::var_os("RD_TEST_TOUCH") {
        fs::write(path, b"ran").unwrap();
    }
    std::process::exit(7);
}

#[tokio::test]
async fn failed_build_drains_both_pipes_and_does_not_run_the_next_step() {
    let f = Fixture::new(RootKind::Project);
    let mut launch = Launch {
        exe: std::env::current_exe().unwrap(),
        cwd: f.root.clone(),
        args: ["--ignored", "--exact", "pipe_fixture", "--nocapture"]
            .map(String::from)
            .into(),
        env: BTreeMap::from([("RD_TEST_TEXT".into(), "中文 有空格".into())]),
        timeout_s: 10,
    };
    let first = launch.clone();
    let marker = f.root.join("second-step");
    launch
        .env
        .insert("RD_TEST_TOUCH".into(), marker.to_str().unwrap().into());
    let permit = approve(
        &Gate::default(),
        Scope::default(),
        Effect::Build(vec![first, launch]),
    );
    let (tx, mut rx) = mpsc::channel::<ProcessEvent>(1);
    let collect = async move {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        while let Some(event) = rx.recv().await {
            assert_eq!(event.step, 0);
            match event.stream {
                Stream::Stdout => out.extend(event.bytes),
                Stream::Stderr => err.extend(event.bytes),
                _ => unreachable!(),
            }
        }
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    };
    let (status, (out, err)) = tokio::join!(
        spawn_approved(permit, CancellationToken::new(), tx),
        collect
    );
    assert_eq!(status.unwrap(), 7);
    assert!(out.contains("stdout: 中文 有空格") && err.contains("stderr: 独立流"));
    assert!(!marker.exists());
}

#[test]
#[ignore = "subprocess fixture launched by the job cancellation test"]
fn job_tree_fixture() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    if std::env::var_os("RD_GUARD_LEAF").is_none() {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "job_tree_fixture", "--nocapture"])
            .env("RD_GUARD_LEAF", "1")
            .status()
            .unwrap();
        std::process::exit(child.code().unwrap_or(1));
    }
    let _exclusive = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open("descendant.lock")
        .unwrap();
    println!("descendant-ready");
    std::io::stdout().flush().unwrap();
    std::thread::park_timeout(Duration::from_secs(30));
}

#[tokio::test]
async fn cancellation_waits_until_the_descendant_releases_its_handle() {
    let f = Fixture::new(RootKind::Project);
    let launch = Launch {
        exe: std::env::current_exe().unwrap(),
        cwd: f.root.clone(),
        args: ["--ignored", "--exact", "job_tree_fixture", "--nocapture"]
            .map(String::from)
            .into(),
        env: BTreeMap::new(),
        timeout_s: 10,
    };
    let permit = approve(&Gate::default(), Scope::default(), Effect::Run(launch));
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel::<ProcessEvent>(1);
    let reader = async {
        let mut out = Vec::new();
        while let Some(event) = rx.recv().await {
            if event.stream == Stream::Stdout {
                out.extend(event.bytes);
                if String::from_utf8_lossy(&out).contains("descendant-ready") {
                    cancel.cancel();
                }
            }
        }
    };
    let (result, ()) = tokio::join!(spawn_approved(permit, cancel.clone(), tx), reader);
    assert!(matches!(result, Err(DeskError::Cancelled)));
    fs::write(f.root.join("descendant.lock"), b"released").unwrap();
}

#[test]
fn late_registration_is_visible_but_a_rebound_destination_cannot_spend_a_permit() {
    let f = Fixture::new(RootKind::Project);
    let gate = Gate::with_roots(f.roots.clone());
    let source_id = RootId::new();
    let other = f.temp.path().join("另一资料目录");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("scope.txt"), b"v1").unwrap();
    let mut scope = Scope::default();
    scope.revisions.push((
        FileRef {
            root: source_id,
            path: RelPath::new("scope.txt").unwrap(),
        },
        Revision::of(b"v1"),
    ));
    f.roots
        .clone()
        .register(source_id, &other, RootKind::Data)
        .unwrap();
    let permit = approve(&gate, scope.clone(), f.change("a", None, "A"));
    let mut rebound = Roots::default().with_journal(f.journal.clone());
    rebound.register(f.id, &other, RootKind::Project).unwrap();
    assert!(rebound.save(permit).is_err());
    assert!(!other.join("a").exists());
    let correct = approve(&gate, scope, f.change("a", None, "A"));
    f.roots.save(correct).unwrap();
    assert_eq!(fs::read(f.root.join("a")).unwrap(), b"A");
}

#[test]
fn only_the_bound_private_data_directory_may_receive_build_exports() {
    let f = Fixture::new(RootKind::Vault);
    let private = f.temp.path().join("应用数据");
    let dataset = f.temp.path().join("原始数据");
    fs::create_dir(&private).unwrap();
    fs::create_dir(&dataset).unwrap();
    assert!(f.roots.validate_data_dir(&private).is_err());
    let mut roots = f.roots.clone().with_data_dir(&private).unwrap();
    roots
        .register(RootId::new(), &dataset, RootKind::Data)
        .unwrap();
    assert_eq!(roots.validate_data_dir(&private).unwrap(), private);
    assert!(roots.validate_data_dir(&f.root).is_err());
    assert!(roots.validate_data_dir(&dataset).is_err());
    fs::rename(&private, f.temp.path().join("previous-data")).unwrap();
    fs::create_dir(&private).unwrap();
    assert!(roots.validate_data_dir(&private).is_err());
}

#[test]
fn an_unjournaled_save_never_creates_a_user_file() {
    let f = Fixture::new(RootKind::Project);
    let mut roots = Roots::default();
    roots.register(f.id, &f.root, RootKind::Project).unwrap();
    let gate = Gate::with_roots(roots.clone());
    let permit = approve(&gate, Scope::default(), f.change("untracked", None, "x"));
    assert!(roots.save(permit).is_err());
    assert!(!f.root.join("untracked").exists());
}

#[test]
fn only_an_existing_unlinked_partial_in_the_private_models_folder_is_appendable() {
    use std::io::Write;
    let f = Fixture::new(RootKind::Project);
    let data = f.temp.path().join("private");
    let models = data.join("models");
    fs::create_dir_all(&models).unwrap();
    let roots = f.roots.clone().with_data_dir(&data).unwrap();
    let name = Path::new("weights.gguf.part");
    let part = models.join(name);
    assert!(roots.open_model_partial(name).is_err());
    fs::write(&part, b"GGUF").unwrap();
    assert_eq!(roots.model_directory().unwrap(), models);
    roots
        .open_model_partial(name)
        .unwrap()
        .write_all(b"xx")
        .unwrap();
    assert_eq!(fs::read(&part).unwrap(), b"GGUFxx");
    let secret = f.root.join("private.part");
    fs::hard_link(&part, &secret).unwrap();
    assert!(roots.open_model_partial(name).is_err());
    assert!(roots.open_model_partial(&secret).is_err());
}

#[test]
fn self_asserted_runtime_hashes_and_invalid_weights_cannot_enable_native_code() {
    let f = Fixture::new(RootKind::Project);
    let dll = f.root.join("pdfium.dll");
    fs::write(&dll, b"not a library").unwrap();
    let sha = Revision::of(b"not a library");
    fs::write(
        f.root.join("runtime-manifest.json"),
        format!(r#"{{"pdfium.dll":"{sha}"}}"#),
    )
    .unwrap();
    assert!(verified_pdfium_in(&f.root).is_err());
    assert!(
        ManagedLaunch::prepare(&dll, sha, Default::default(), ManagedLaunch::DEFAULT_SLOTS).is_err()
    );
}

#[tokio::test]
async fn revoked_run_and_failed_preflight_do_not_start_the_program() {
    let f = Fixture::new(RootKind::Project);
    let effect = Effect::Run(Launch {
        exe: std::env::current_exe().unwrap(),
        cwd: f.root.clone(),
        args: ["--ignored", "--exact", "pipe_fixture"]
            .map(String::from)
            .into(),
        env: BTreeMap::from([
            ("RD_TEST_TEXT".into(), "中文 有空格".into()),
            ("RD_TEST_TOUCH".into(), "unexpected".into()),
        ]),
        timeout_s: 10,
    });
    let gate = Gate::default();
    let first = approve(&gate, Scope::default(), effect.clone());
    gate.cancel(first.scope().task_id);
    let (tx, _rx) = mpsc::channel(16);
    assert!(
        spawn_approved(first, CancellationToken::new(), tx.clone())
            .await
            .is_err()
    );
    let second = approve(&gate, Scope::default(), effect);
    let status = spawn_checked(second, CancellationToken::new(), tx, |_, _| {
        Err(DeskError::Conflict("changed input".into()))
    })
    .await;
    assert!(matches!(status, Err(DeskError::Conflict(_))));
    assert!(!f.root.join("unexpected").exists());
}

#[test]
fn unbound_or_foreign_gates_cannot_write_through_aliased_or_empty_registries() {
    let f = Fixture::new(RootKind::Vault);
    let other = f.temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let empty = Roots::default().with_journal(f.journal.clone());
    let mut rebound = Roots::default().with_journal(f.journal.clone());
    rebound.register(f.id, &other, RootKind::Project).unwrap();
    let save = f.change("收件箱/rebound.md", None, "do not write");
    let restore = Effect::Materialize(FileManifest {
        target: f.root.join("leak"),
        files: vec![],
    });
    let gate = Gate::default();
    for effect in [save.clone(), restore.clone()] {
        let id = gate.stage(Scope::default(), effect);
        assert!(gate.decide(id, Decision::Approve).is_err());
    }
    let bound = Gate::with_roots(f.roots.clone());
    assert!(
        rebound
            .save(approve(&bound, Scope::default(), save))
            .is_err()
    );
    assert!(
        empty
            .materialize(approve(&bound, Scope::default(), restore))
            .is_err()
    );
    assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
    assert!(f.journal.pending.lock().unwrap().is_empty());
    assert!(f.journal.target.lock().unwrap().is_none());
}

#[test]
fn private_partials_reject_vault_decoys_and_swapped_models_directories() {
    let f = Fixture::new(RootKind::Vault);
    let name = Path::new("partial.gguf.part");
    let decoy = f.root.join("models");
    fs::create_dir(&decoy).unwrap();
    fs::write(decoy.join(name), b"private").unwrap();
    let data = f.temp.path().join("private");
    fs::create_dir(&data).unwrap();
    let roots = f.roots.clone().with_data_dir(&data).unwrap();
    assert!(roots.open_model_partial(&decoy.join(name)).is_err());
    assert!(
        roots
            .open_model_partial(Path::new("../project/models/partial.gguf.part"))
            .is_err()
    );
    let junction = data.join("models");
    junction::create(&decoy, &junction).unwrap();
    assert!(roots.model_directory().is_err());
    assert!(roots.open_model_partial(name).is_err());
    junction::delete(&junction).unwrap();
    assert_eq!(fs::read(decoy.join(name)).unwrap(), b"private");
}

fn two_files(f: &Fixture, target: &Path) -> Effect {
    let input = f.root.join("source.txt");
    fs::write(&input, b"approved").unwrap();
    Effect::Materialize(FileManifest {
        target: target.to_owned(),
        files: ["one.txt", "two.txt"]
            .map(|name| {
                (
                    RelPath::new(name).unwrap(),
                    input.clone(),
                    Revision::of(b"approved"),
                )
            })
            .into(),
    })
}

#[test]
fn empty_project_creation_requires_a_durable_target_before_creating_the_directory() {
    let f = Fixture::new(RootKind::Project);
    let path = f.temp.path().join("new-project");
    let empty = || {
        Effect::Materialize(FileManifest {
            target: path.clone(),
            files: vec![],
        })
    };
    let mut bare = Roots::default();
    bare.register(f.id, &f.root, RootKind::Project).unwrap();
    let gate = Gate::with_roots(bare.clone());
    assert!(
        bare.materialize(approve(&gate, Scope::default(), empty()))
            .is_err()
    );
    assert!(!path.exists());

    let roots = bare.with_journal(f.journal.clone());
    f.journal.reject_target.store(true, Ordering::Relaxed);
    assert!(
        roots
            .materialize(approve(&gate, Scope::default(), empty()))
            .is_err()
    );
    assert!(!path.exists());

    f.journal.reject_target.store(false, Ordering::Relaxed);
    let id = roots
        .materialize(approve(&gate, Scope::default(), empty()))
        .unwrap();
    assert!(path.is_dir());
    assert!(f.journal.target_before_create.load(Ordering::Relaxed));
    assert_eq!(*f.journal.target.lock().unwrap(), Some((id, path)));
    assert_eq!(*f.journal.completed.lock().unwrap(), vec![id]);
    assert!(f.journal.pending.lock().unwrap().is_empty());
}

#[test]
fn restore_requires_a_journal_and_an_interruption_preserves_a_locatable_manifest() {
    let f = Fixture::new(RootKind::Project);
    let target = f.temp.path().join("recovered");
    let mut bare = Roots::default();
    bare.register(f.id, &f.root, RootKind::Project).unwrap();
    let gate = Gate::with_roots(bare.clone());
    let permit = approve(&gate, Scope::default(), two_files(&f, &target));
    assert!(bare.materialize(permit).is_err());
    assert!(!target.exists());

    f.journal.interrupt.store(true, Ordering::Relaxed);
    let gate = Gate::with_roots(f.roots.clone());
    let permit = approve(&gate, Scope::default(), two_files(&f, &target));
    assert!(f.roots.materialize(permit).is_err());
    let (id, base) = f.journal.target.lock().unwrap().clone().unwrap();
    assert_eq!(base, target);
    let rows = f.journal.pending.lock().unwrap();
    assert_eq!(rows.len(), 2);
    for (reference, digest, stage) in rows.iter() {
        assert_eq!(reference.root, id);
        let installed = base.join(reference.path.as_path());
        if reference.path.as_path() == Path::new("one.txt") {
            assert_eq!(Revision::file(&installed).unwrap(), *digest);
        } else {
            assert_eq!(Revision::file(stage).unwrap(), *digest);
            assert!(!installed.exists());
        }
    }
    assert!(f.journal.completed.lock().unwrap().is_empty());
}

#[test]
fn hidden_attributes_on_a_parent_or_an_empty_target_block_all_material_access() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
    let f = Fixture::new(RootKind::Project);
    let hidden = f.temp.path().join("not-dot-prefixed");
    fs::create_dir(&hidden).unwrap();
    let wide: Vec<_> = hidden.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: wide is a NUL-terminated UTF-16 path to this fixture's own directory.
    assert_ne!(
        unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN) },
        0
    );
    let gate = Gate::with_roots(f.roots.clone());
    assert!(
        f.roots
            .materialize(approve(&gate, Scope::default(), two_files(&f, &hidden)))
            .is_err()
    );
    assert_eq!(fs::read_dir(&hidden).unwrap().count(), 0);
    assert!(f.journal.target.lock().unwrap().is_none());
    fs::create_dir(hidden.join("ordinary")).unwrap();
    let secret = hidden.join("ordinary/visible.txt");
    fs::write(&secret, b"private").unwrap();
    assert!(open_local_file(&secret).is_err());
    assert!(validate_local_dir(&hidden.join("ordinary")).is_err());
}

#[test]
fn the_replacement_namespace_cannot_accept_an_impostor_after_the_file_handle_closes() {
    let f = Fixture::new(RootKind::Project);
    let gate = Gate::with_roots(f.roots.clone());
    let target = f.root.join("entry.txt");
    fs::write(&target, b"original").unwrap();
    let save = f.change("entry.txt", Some(Revision::of(b"original")), "approved");
    f.roots
        .save(approve(&gate, Scope::default(), save))
        .unwrap();
    let stages = f.journal.staged.lock().unwrap();
    let stage = &stages[0];
    assert!(!stage.exists());
    // The original no-delete-share handle has been closed and the name is vacant. The private
    // namespace still has the exact ACL used at ReplaceFileW's exclusive reopen boundary.
    let decoy = f.temp.path().join("different.txt");
    fs::write(&decoy, b"not approved").unwrap();
    assert_eq!(
        fs::rename(&decoy, stage).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::File::create_new(stage).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read(&target).unwrap(), b"approved");
    assert_eq!(fs::read(backup_path(stage)).unwrap(), b"original");
}

#[test]
fn an_attempt_to_rewrite_the_stage_during_review_leaves_both_versions_intact() {
    let f = Fixture::new(RootKind::Project);
    let path = f.root.join("chapter.md");
    fs::write(&path, b"original").unwrap();
    f.journal.tamper.store(true, Ordering::Relaxed);
    let gate = Gate::with_roots(f.roots.clone());
    let change = f.change("chapter.md", Some(Revision::of(b"original")), "approved");
    assert!(
        f.roots
            .save(approve(&gate, Scope::default(), change))
            .is_err()
    );
    let staged = f.journal.staged.lock().unwrap();
    assert_eq!(fs::read(&staged[0]).unwrap(), b"approved");
    assert_eq!(fs::read(path).unwrap(), b"original");
}

fn marker_launch(f: &Fixture) -> Launch {
    Launch {
        exe: std::env::current_exe().unwrap(),
        cwd: f.root.clone(),
        args: ["--ignored", "--exact", "pipe_fixture", "--nocapture"]
            .map(String::from)
            .into(),
        env: BTreeMap::from([
            ("RD_TEST_TEXT".into(), "中文 有空格".into()),
            ("RD_TEST_TOUCH".into(), "child-marker".into()),
        ]),
        timeout_s: 10,
    }
}

#[tokio::test]
async fn a_source_edited_in_preflight_blocks_process_creation() {
    let f = Fixture::new(RootKind::Project);
    let path = f.root.join("source.rs");
    fs::write(&path, b"v1").unwrap();
    let mut scope = Scope::default();
    scope
        .revisions
        .push((f.file("source.rs"), Revision::of(b"v1")));
    let gate = Gate::with_roots(f.roots.clone());
    let permit = approve(&gate, scope, Effect::Run(marker_launch(&f)));
    let (tx, _rx) = mpsc::channel(32);
    let result = spawn_checked(permit, CancellationToken::new(), tx, |_, _| {
        fs::write(&path, b"v2")?;
        Ok(())
    })
    .await;
    assert!(matches!(result, Err(DeskError::Conflict(_))));
    assert!(!f.root.join("child-marker").exists());
}

#[tokio::test]
async fn an_unrelated_proposal_cannot_evict_a_running_job() {
    let f = Fixture::new(RootKind::Project);
    let gate = Gate::with_limits(1, Duration::from_secs(60));
    let mut launch = marker_launch(&f);
    launch.env.insert("RD_TEST_WAIT".into(), "signal".into());
    let signal = fs::File::create(f.root.join("signal")).unwrap();
    signal.lock().unwrap();
    let permit = approve(&gate, Scope::default(), Effect::Run(launch));
    let (tx, mut rx) = mpsc::channel::<ProcessEvent>(1);
    let reader = async {
        let mut out = Vec::new();
        let mut released = false;
        while let Some(event) = rx.recv().await {
            if !released && event.stream == Stream::Stdout {
                out.extend(event.bytes);
                if String::from_utf8_lossy(&out).contains("stdout: 中文 有空格") {
                    let id = gate.stage(Scope::default(), disclosure());
                    gate.decide(id, Decision::Reject).unwrap();
                    signal.unlock().unwrap();
                    released = true;
                }
            }
        }
        assert!(released);
    };
    let (result, ()) = tokio::join!(spawn_approved(permit, CancellationToken::new(), tx), reader);
    assert_eq!(result.unwrap(), 7);
    assert_eq!(fs::read(f.root.join("child-marker")).unwrap(), b"ran");
}

#[test]
fn credentials_are_bound_to_both_provider_and_endpoint() {
    let c = Credentials::default();
    let provider = ProviderId::new();
    let endpoint = "https://a.invalid/v1";
    c.set(provider, endpoint, "fixture-only").unwrap();
    let read = c.clone().get(provider, endpoint).unwrap();
    let other = c.get(provider, "https://b.invalid/v1").unwrap();
    c.remove(provider, endpoint).unwrap();
    assert_eq!(read.as_deref(), Some("fixture-only"));
    assert_eq!(other, None);
    assert_eq!(c.get(provider, endpoint).unwrap(), None);
}
