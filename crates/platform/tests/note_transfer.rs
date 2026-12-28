#![cfg(windows)]

//! NoteTransfer moves the note file itself into a scoped private archive and
//! back. Nothing is copied, overwritten or deleted; previews create nothing.

use rd_core::*;
use rd_platform::*;
use std::fs;
use std::path::PathBuf;
use tempfile::{Builder, TempDir};

const REL: &str = "收件箱/ResearchDesk/笔记.md";

struct Fixture {
    temp: TempDir,
    vault: PathBuf,
    vault_id: RootId,
    roots: Roots,
    workspace: WorkspaceId,
}

impl Fixture {
    fn new() -> Self {
        let temp = Builder::new().prefix("研舟 vaultops ").tempdir().unwrap();
        let vault = temp.path().join("vault");
        fs::create_dir_all(&vault).unwrap();
        let vault_id = RootId::new();
        let mut roots = Roots::default();
        roots.register(vault_id, &vault, RootKind::Vault).unwrap();
        Self {
            temp,
            vault,
            vault_id,
            roots,
            workspace: WorkspaceId::new(),
        }
    }

    fn file(&self, relative: &str) -> FileRef {
        FileRef {
            root: self.vault_id,
            path: RelPath::new(relative).unwrap(),
        }
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.vault.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn staging(&self) -> PathBuf {
        self.temp.path().join("ResearchDesk-Staging")
    }

    fn scope(&self, task: TaskId) -> Scope {
        let mut scope = Scope::new(self.workspace, ProjectId::new());
        scope.task_id = task;
        scope
    }

    fn effect(&self, relative: &str, revision: Revision, item: TaskId, restore: bool) -> Effect {
        Effect::NoteTransfer {
            file: self.file(relative),
            revision,
            item,
            restore,
        }
    }

    fn approve(&self, gate: &Gate, scope: Scope, effect: Effect) -> Permit {
        let id = gate.stage(scope, effect);
        gate.decide(id, Decision::Approve).unwrap().unwrap()
    }

    fn trashed(
        &self,
        roots: &Roots,
        relative: &str,
        item: TaskId,
        revision: Revision,
    ) -> Result<Document> {
        roots.trashed_note(self.workspace, &self.file(relative), item, revision)
    }

    /// The single token directory created for this workspace, for tamper tests.
    fn token_dir(&self) -> PathBuf {
        let ws = self.staging().join(self.workspace.to_string());
        let mut entries = fs::read_dir(&ws).unwrap();
        let token = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        token
    }
}

fn bom_crlf() -> Vec<u8> {
    let mut bytes = b"\xef\xbb\xbf".to_vec();
    bytes.extend_from_slice("标题\r\n正文\r\n".as_bytes());
    bytes
}

#[test]
fn trash_preview_and_restore_round_trip_preserves_exact_bytes() {
    let f = Fixture::new();
    let bytes = bom_crlf();
    let path = f.write(REL, &bytes);
    let revision = Revision::of(&bytes);
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());

    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    f.roots.transfer_note(permit).unwrap();
    assert!(!path.exists(), "the note itself moved into the archive");

    let preview = f.trashed(&f.roots, REL, item, revision).unwrap();
    assert_eq!(preview.text, "标题\n正文\n");
    assert!(preview.bom && preview.crlf);
    assert_eq!(preview.revision, Some(revision));

    // A fresh registry over the same vault (restart) still finds the archive.
    let mut reopened = Roots::default();
    reopened
        .register(f.vault_id, &f.vault, RootKind::Vault)
        .unwrap();
    let preview = f.trashed(&reopened, REL, item, revision).unwrap();
    assert_eq!(preview.text, "标题\n正文\n");

    let gate2 = Gate::with_roots(reopened.clone());
    let permit = f.approve(
        &gate2,
        f.scope(TaskId::new()),
        f.effect(REL, revision, item, true),
    );
    reopened.transfer_note(permit).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(matches!(
        f.trashed(&reopened, REL, item, revision),
        Err(DeskError::Missing(_))
    ));
}

#[test]
fn preview_never_creates_staging() {
    let f = Fixture::new();
    f.write(REL, b"note");
    let revision = Revision::of(b"note");
    assert!(matches!(
        f.trashed(&f.roots, REL, TaskId::new(), revision),
        Err(DeskError::Missing(_))
    ));
    assert!(!f.staging().exists());
    assert_eq!(fs::read(f.vault.join(REL)).unwrap(), b"note");
}

#[test]
fn wrong_revision_and_external_change_block_without_side_effects() {
    let f = Fixture::new();
    let path = f.write(REL, b"original");
    let revision = Revision::of(b"original");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());

    let permit = f.approve(
        &gate,
        f.scope(item),
        f.effect(REL, Revision::of(b"wrong"), item, false),
    );
    assert!(matches!(
        f.roots.transfer_note(permit),
        Err(DeskError::Conflict(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert!(!f.staging().exists());

    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    fs::write(&path, b"externally changed").unwrap();
    assert!(f.roots.transfer_note(permit).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"externally changed");
    assert!(!f.staging().exists());

    fs::write(&path, b"original").unwrap();
    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    f.roots.transfer_note(permit).unwrap();
    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, Revision::of(b"wrong"), item, true),
    );
    assert!(matches!(
        f.roots.transfer_note(permit),
        Err(DeskError::Conflict(_))
    ));
    assert!(!path.exists());
    f.trashed(&f.roots, REL, item, revision).unwrap();
    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, revision, item, true),
    );
    f.roots.transfer_note(permit).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"original");
}

#[test]
fn wrong_item_workspace_path_and_root_cannot_reach_archive() {
    let f = Fixture::new();
    let path = f.write(REL, b"bound");
    let revision = Revision::of(b"bound");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    f.roots.transfer_note(permit).unwrap();

    assert!(matches!(
        f.trashed(&f.roots, REL, TaskId::new(), revision),
        Err(DeskError::Missing(_))
    ));
    let other_workspace = WorkspaceId::new();
    assert!(matches!(
        f.roots
            .trashed_note(other_workspace, &f.file(REL), item, revision),
        Err(DeskError::Missing(_))
    ));

    let forged_path = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect("收件箱/ResearchDesk/别的.md", revision, item, true),
    );
    assert!(f.roots.transfer_note(forged_path).is_err());
    let forged_item = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, revision, TaskId::new(), true),
    );
    assert!(f.roots.transfer_note(forged_item).is_err());
    assert!(!path.exists());
    f.trashed(&f.roots, REL, item, revision).unwrap();

    // The same relative path under a different registered vault is a
    // different archive namespace.
    let other_vault = f.temp.path().join("vault2");
    fs::create_dir_all(other_vault.join("收件箱/ResearchDesk")).unwrap();
    fs::write(other_vault.join(REL), b"bound").unwrap();
    let other_id = RootId::new();
    let mut roots = f.roots.clone();
    roots
        .register(other_id, &other_vault, RootKind::Vault)
        .unwrap();
    let other_file = FileRef {
        root: other_id,
        path: RelPath::new(REL).unwrap(),
    };
    assert!(matches!(
        roots.trashed_note(f.workspace, &other_file, item, revision),
        Err(DeskError::Missing(_))
    ));
    let gate2 = Gate::with_roots(roots.clone());
    let id = gate2.stage(
        f.scope(TaskId::new()),
        Effect::NoteTransfer {
            file: other_file,
            revision,
            item,
            restore: true,
        },
    );
    let permit = gate2.decide(id, Decision::Approve).unwrap().unwrap();
    assert!(roots.transfer_note(permit).is_err());
    assert_eq!(fs::read(other_vault.join(REL)).unwrap(), b"bound");

    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, revision, item, true),
    );
    f.roots.transfer_note(permit).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"bound");
}

#[test]
fn non_vault_and_non_markdown_targets_rejected() {
    let f = Fixture::new();
    let gate = Gate::with_roots(f.roots.clone());
    let item = TaskId::new();

    let project = f.temp.path().join("project");
    fs::create_dir_all(project.join("收件箱")).unwrap();
    fs::write(project.join("收件箱/a.md"), b"code").unwrap();
    let project_id = RootId::new();
    let mut roots = f.roots.clone();
    roots
        .register(project_id, &project, RootKind::Project)
        .unwrap();
    let gate2 = Gate::with_roots(roots.clone());
    let id = gate2.stage(
        f.scope(item),
        Effect::NoteTransfer {
            file: FileRef {
                root: project_id,
                path: RelPath::new("收件箱/a.md").unwrap(),
            },
            revision: Revision::of(b"code"),
            item,
            restore: false,
        },
    );
    let permit = gate2.decide(id, Decision::Approve).unwrap().unwrap();
    assert!(matches!(
        roots.transfer_note(permit),
        Err(DeskError::Denied(_))
    ));
    assert_eq!(fs::read(project.join("收件箱/a.md")).unwrap(), b"code");

    for relative in ["收件箱/a.txt", "笔记.md", "其他/a.md"] {
        let path = f.write(relative, b"x");
        let permit = f.approve(
            &gate,
            f.scope(item),
            f.effect(relative, Revision::of(b"x"), item, false),
        );
        assert!(
            matches!(f.roots.transfer_note(permit), Err(DeskError::Denied(_))),
            "{relative}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"x");
    }
    assert!(!f.staging().exists());
}

#[test]
fn reject_cancel_stale_scope_and_foreign_registry_grant_nothing() {
    let f = Fixture::new();
    let path = f.write(REL, b"guarded");
    let revision = Revision::of(b"guarded");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let effect = || f.effect(REL, revision, item, false);

    let rejected = gate.stage(f.scope(item), effect());
    assert!(gate.decide(rejected, Decision::Reject).unwrap().is_none());
    assert!(gate.decide(rejected, Decision::Approve).is_err());

    let permit = f.approve(&gate, f.scope(item), effect());
    gate.cancel(item);
    assert!(f.roots.transfer_note(permit).is_err());

    let mut stale = f.scope(item);
    stale.revisions = vec![(f.file(REL), Revision::of(b"bogus"))];
    let permit = f.approve(&gate, stale, effect());
    assert!(f.roots.transfer_note(permit).is_err());

    let mut foreign = Roots::default();
    foreign
        .register(f.vault_id, &f.vault, RootKind::Vault)
        .unwrap();
    let foreign_gate = Gate::with_roots(foreign.clone());
    let permit = f.approve(&foreign_gate, f.scope(item), effect());
    assert!(f.roots.transfer_note(permit).is_err());

    assert_eq!(fs::read(&path).unwrap(), b"guarded");
    assert!(!f.staging().exists());

    let id = gate.stage(f.scope(item), effect());
    let permit = gate.decide(id, Decision::Approve).unwrap().unwrap();
    assert!(gate.decide(id, Decision::Approve).is_err());
    f.roots.transfer_note(permit).unwrap();
    assert!(!path.exists());
}

#[test]
fn overwrite_never_happens_in_either_direction() {
    let f = Fixture::new();
    let path = f.write(REL, b"only copy");
    let revision = Revision::of(b"only copy");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    f.roots.transfer_note(permit).unwrap();

    // Recreate the identical note externally: a second trash must refuse
    // rather than replace the archived copy, and restore must refuse
    // rather than replace the live file.
    f.write(REL, b"only copy");
    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    assert!(matches!(
        f.roots.transfer_note(permit),
        Err(DeskError::Conflict(_))
    ));
    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, revision, item, true),
    );
    assert!(matches!(
        f.roots.transfer_note(permit),
        Err(DeskError::Conflict(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), b"only copy");
    f.trashed(&f.roots, REL, item, revision).unwrap();

    fs::remove_file(&path).unwrap();
    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, revision, item, true),
    );
    f.roots.transfer_note(permit).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"only copy");
}

#[test]
fn hardlink_and_junction_ancestors_rejected() {
    let f = Fixture::new();
    let gate = Gate::with_roots(f.roots.clone());
    let item = TaskId::new();

    let linked = f.write("收件箱/linked.md", b"shared");
    let copy = f.vault.join("收件箱/copy.md");
    fs::hard_link(&linked, &copy).unwrap();
    let permit = f.approve(
        &gate,
        f.scope(item),
        f.effect("收件箱/linked.md", Revision::of(b"shared"), item, false),
    );
    assert!(matches!(
        f.roots.transfer_note(permit),
        Err(DeskError::Denied(_))
    ));
    assert_eq!(fs::read(&linked).unwrap(), b"shared");
    assert_eq!(fs::read(&copy).unwrap(), b"shared");

    let outside = f.temp.path().join("external");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("inner.md"), b"outside").unwrap();
    let portal = f.vault.join("收件箱/portal");
    junction::create(&outside, &portal).unwrap();
    let permit = f.approve(
        &gate,
        f.scope(item),
        f.effect(
            "收件箱/portal/inner.md",
            Revision::of(b"outside"),
            item,
            false,
        ),
    );
    assert!(f.roots.transfer_note(permit).is_err());
    assert_eq!(fs::read(outside.join("inner.md")).unwrap(), b"outside");
    junction::delete(&portal).unwrap();
    assert!(!f.staging().exists());
}

#[test]
fn archive_junction_is_not_followed() {
    let f = Fixture::new();
    let path = f.write(REL, b"archived");
    let revision = Revision::of(b"archived");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let permit = f.approve(&gate, f.scope(item), f.effect(REL, revision, item, false));
    f.roots.transfer_note(permit).unwrap();

    let token = f.token_dir();
    let mut names = fs::read_dir(&token).unwrap();
    let archived_name = names.next().unwrap().unwrap().file_name();
    let evil = f.temp.path().join("evil");
    fs::create_dir_all(&evil).unwrap();
    fs::write(evil.join(&archived_name), b"forged").unwrap();
    let held = token.with_extension("held");
    fs::rename(&token, &held).unwrap();
    junction::create(&evil, &token).unwrap();

    assert!(f.trashed(&f.roots, REL, item, revision).is_err());
    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(REL, revision, item, true),
    );
    assert!(f.roots.transfer_note(permit).is_err());
    assert_eq!(fs::read(evil.join(&archived_name)).unwrap(), b"forged");
    assert!(!path.exists());

    junction::delete(&token).unwrap();
    fs::rename(&held, &token).unwrap();
    f.trashed(&f.roots, REL, item, revision).unwrap();
}

#[test]
fn binary_markdown_rejected_before_any_move() {
    let f = Fixture::new();
    let bytes = [0xff, 0x00, b'x'];
    let path = f.write(REL, &bytes);
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let permit = f.approve(
        &gate,
        f.scope(item),
        f.effect(REL, Revision::of(&bytes), item, false),
    );
    assert!(matches!(
        f.roots.transfer_note(permit),
        Err(DeskError::Invalid(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(!f.staging().exists());
}

#[test]
fn unapproved_gate_cannot_grant_transfer() {
    let f = Fixture::new();
    let path = f.write(REL, b"note");
    let item = TaskId::new();
    let gate = Gate::default();
    let id = gate.stage(
        f.scope(item),
        f.effect(REL, Revision::of(b"note"), item, false),
    );
    assert!(matches!(
        gate.decide(id, Decision::Approve),
        Err(DeskError::Denied(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), b"note");
    assert!(!f.staging().exists());
}

#[test]
fn restore_recreates_missing_approved_parent_chain() {
    let f = Fixture::new();
    let relative = "收件箱/ResearchDesk/子目录/笔记.md";
    let path = f.write(relative, b"nested");
    let revision = Revision::of(b"nested");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let permit = f.approve(
        &gate,
        f.scope(item),
        f.effect(relative, revision, item, false),
    );
    f.roots.transfer_note(permit).unwrap();

    // The emptied original folders go away while the note is archived.
    fs::remove_dir(f.vault.join("收件箱/ResearchDesk/子目录")).unwrap();
    fs::remove_dir(f.vault.join("收件箱/ResearchDesk")).unwrap();

    let permit = f.approve(
        &gate,
        f.scope(TaskId::new()),
        f.effect(relative, revision, item, true),
    );
    f.roots.transfer_note(permit).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"nested");
}

#[test]
fn cancelled_restore_recreates_no_parent() {
    let f = Fixture::new();
    let relative = "收件箱/ResearchDesk/子目录/笔记.md";
    let path = f.write(relative, b"nested");
    let revision = Revision::of(b"nested");
    let item = TaskId::new();
    let gate = Gate::with_roots(f.roots.clone());
    let permit = f.approve(
        &gate,
        f.scope(item),
        f.effect(relative, revision, item, false),
    );
    f.roots.transfer_note(permit).unwrap();
    fs::remove_dir(f.vault.join("收件箱/ResearchDesk/子目录")).unwrap();
    fs::remove_dir(f.vault.join("收件箱/ResearchDesk")).unwrap();

    let task = TaskId::new();
    let permit = f.approve(
        &gate,
        f.scope(task),
        f.effect(relative, revision, item, true),
    );
    gate.cancel(task);
    assert!(f.roots.transfer_note(permit).is_err());
    assert!(!path.parent().unwrap().exists());
    assert!(!f.vault.join("收件箱/ResearchDesk").exists());
    f.trashed(&f.roots, relative, item, revision).unwrap();
}
