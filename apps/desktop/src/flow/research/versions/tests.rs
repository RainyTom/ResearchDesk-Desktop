use super::*;
use rd_core::{RootId, WorkspaceId};
use rd_lab::{Direction, Experiment, MetricSpec, Run, RunSpec};
use std::fs;

fn archive(store: &Store, workspace: u128, project: u128) -> Archive {
    let project = ProjectId(Uuid::from_u128(project));
    let workspace = WorkspaceId(Uuid::from_u128(workspace));
    Archive {
        store: store.clone(),
        key: format!("{workspace}/{project}"),
        project,
    }
}

fn plan(status: Status, parents: &[Uuid], message: &str) -> Plan {
    let mut plan = Plan::new(status, parents.to_vec());
    plan.message = message.into();
    plan
}

#[test]
fn branches_dead_end_and_two_parent_merge_survive_reopen_offline() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-qa-versions-")
        .tempdir()?;
    let db = dir.path().join("data");
    let archive_a = archive(&Store::open(&db)?, 1, 2);
    let mut prefs = Project::default();
    let offline = dir.path().join("未挂载的结果盘");
    prefs.locations.results = offline.clone();
    archive_a
        .store
        .put(Table::Session, &archive_a.key, "research", &prefs)?;
    let mut base = plan(Status::Baseline, &[], "Fix the comparison protocol");
    base.folders.insert(Folder::Results, offline.clone());
    let history = archive_a.append(&archive_a.load()?, base)?;
    let original = &history.nodes()[0];
    let root = original.id;
    let a = archive_a.append(
        &history,
        plan(Status::Exploring, &[root], "A: split the index"),
    )?;
    let a_id = a.nodes()[1].id;
    let b = archive_a.append(&a, plan(Status::Proposed, &[root], "B: batch the reads"))?;
    let b_id = b.nodes()[2].id;
    let failed = archive_a.append(
        &b,
        plan(
            Status::DeadEnd,
            &[a_id],
            "Full replication exceeded the memory limit",
        ),
    )?;
    let merged = archive_a.append(
        &failed,
        plan(
            Status::Combined,
            &[a_id, b_id],
            "C: batch reads within each partition",
        ),
    )?;
    prefs.locations.results = dir.path().join("another-disk");
    archive_a
        .store
        .put(Table::Session, &archive_a.key, "research", &prefs)?;
    drop(archive_a);

    let reopened = archive(&Store::open(&db)?, 1, 2).load()?;
    assert_eq!(reopened, merged);
    let nodes = reopened.nodes();
    assert_eq!(&nodes[0], original);
    assert!(nodes[0].plan.parents.is_empty());
    assert_eq!(nodes[0].plan.folders[&Folder::Results], offline);
    assert!(!offline.exists());
    assert_eq!(nodes[1].plan.parents, [root]);
    assert_eq!(nodes[2].plan.parents, [root]);
    assert_eq!(nodes[3].plan.status, Status::DeadEnd);
    assert_eq!(nodes[3].plan.parents, [a_id]);
    assert_eq!(nodes[4].plan.parents, [a_id, b_id]);
    assert_eq!(nodes[4].plan.status, Status::Combined);
    assert_eq!(
        nodes[4].plan.message,
        "C: batch reads within each partition"
    );
    Ok(())
}

#[test]
fn adoption_is_explicit_and_reversible_across_legacy_reopen_and_branch_saves() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-v0-").tempdir()?;
    let db = archive(&Store::open(dir.path())?, 1, 2);
    let id = Uuid::from_u128(7);
    let original = serde_json::json!({
        "key": db.key,
        "nodes": [{
            "id": id, "unix_seconds": 0,
            "plan": {"message": "First method", "status": "Baseline", "parents": [],
                     "folders": {}, "run": null}
        }]
    });
    db.store.put(Table::Session, &db.key, RECORD, &original)?;
    let legacy = db.load()?;
    assert_eq!(legacy.adopted_index(), None);
    assert_eq!(legacy.nodes()[0].plan.outcome, Outcome::Undecided);
    assert!(legacy.nodes()[0].plan.motivation.is_empty());
    assert!(legacy.nodes()[0].plan.reason.is_empty());
    let current = db.adopt(&legacy, id)?;
    let mut proposal = plan(Status::Proposed, &[id], "Try B");
    proposal.motivation = "Reduce repeated computation\nKeep the protocol fixed".into();
    proposal.outcome = Outcome::Succeeded;
    proposal.reason = "No repeated lookups in the recorded trace".into();
    let proposed = db.append(&current, proposal)?;
    assert_eq!(proposed.adopted_index(), Some(0));
    let next = db.adopt(&proposed, proposed.nodes()[1].id)?;
    assert_eq!(next.adopted_index(), Some(1));
    assert!(db
        .append(&proposed, plan(Status::Exploring, &[id], "Stale"))
        .is_err());
    assert!(db.adopt(&proposed, id).is_err());
    assert_eq!(db.load()?, next);
    db.adopt(&next, id)?;
    drop(db);
    let reopened = archive(&Store::open(dir.path())?, 1, 2).load()?;
    assert_eq!(reopened.adopted_index(), Some(0));
    assert_eq!(reopened.nodes(), proposed.nodes());
    assert_eq!(reopened.nodes()[1].plan.outcome, Outcome::Succeeded);
    assert!(reopened.nodes()[1].plan.motivation.contains("protocol"));
    assert!(reopened.nodes()[1].plan.reason.contains("lookups"));
    Ok(())
}

#[test]
fn adoption_rejects_unknown_dead_end_and_cross_scope_ids_without_rewriting_records() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-adopt-").tempdir()?;
    let store = Store::open(dir.path())?;
    let db = archive(&store, 1, 2);
    let first = db.append(&db.load()?, plan(Status::Baseline, &[], "Original"))?;
    let id = first.nodes()[0].id;
    let dead = db.append(&first, plan(Status::DeadEnd, &[id], "No fit"))?;
    let mut failed = plan(Status::Exploring, &[id], "Retry");
    failed.outcome = Outcome::Failed;
    let history = db.append(&dead, failed)?;
    assert!(db.adopt(&history, history.nodes()[2].id).is_err());
    for other in [archive(&store, 1, 3), archive(&store, 4, 2)] {
        let foreign = other.append(&other.load()?, plan(Status::Baseline, &[], "Other"))?;
        assert!(db.adopt(&foreign, foreign.nodes()[0].id).is_err());
        assert!(db.adopt(&history, foreign.nodes()[0].id).is_err());
        assert!(other.adopt(&foreign, id).is_err());
        assert_eq!(other.load()?, foreign);
    }
    for bad in [history.nodes()[1].id, Uuid::nil(), Uuid::from_u128(10)] {
        assert!(db.adopt(&history, bad).is_err());
        assert_eq!(db.load()?, history);
        let mut broken = history.clone();
        broken.adopted = Some(bad);
        store.put(Table::Session, &db.key, RECORD, &broken)?;
        assert!(db.load().is_err());
        assert_eq!(
            store.get::<History>(Table::Session, &db.key, RECORD)?,
            Some(broken)
        );
        store.put(Table::Session, &db.key, RECORD, &history)?;
    }
    Ok(())
}

#[test]
fn legacy_version_history_can_link_a_source_without_copying_the_excerpt() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-plan-papers-")
        .tempdir()?;
    let db = archive(&Store::open(dir.path())?, 4, 2);
    let base = db.append(
        &db.load()?,
        plan(Status::Baseline, &[], "Existing baseline"),
    )?;
    assert!(serde_json::to_value(&base)?["nodes"][0]["plan"]
        .get("papers")
        .is_none());
    let original = rd_core::Evidence {
        id: rd_core::EvidenceId::new(),
        source: rd_core::Source::Pdf {
            sha: Revision::of(b"paper version"),
            page: 6,
            boxes: vec![],
        },
        excerpt: "Only in project evidence".into(),
        verified: false,
    };
    let link = papers::PaperLink::capture(&original, papers::Role::Challenges).unwrap();
    let mut next = plan(
        Status::Proposed,
        &[base.nodes()[0].id],
        "Rerun the baseline",
    );
    next.papers.push(link.clone());
    assert!(db.append(&base, next.clone()).is_err());
    db.store.put(
        Table::Evidence,
        &db.key,
        &original.id.to_string(),
        &original,
    )?;
    let revised = db.append(&base, next)?;
    assert!(!serde_json::to_string(&revised)?.contains(&original.excerpt));
    db.store
        .remove(Table::Evidence, &db.key, &original.id.to_string())?;
    let reopened = db.load()?;
    assert_eq!(reopened.nodes()[1].plan.papers, [link]);
    assert_eq!(reopened.nodes()[0], base.nodes()[0]);
    Ok(())
}

#[test]
fn stale_writers_and_foreign_histories_cannot_replace_a_project() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-qa-scope-").tempdir()?;
    let store = Store::open(dir.path())?;
    let a = archive(&store, 1, 2);
    let b = archive(&store, 1, 3);
    let c = archive(&store, 4, 2);
    let stale = a.load()?;
    let saved = a.append(&stale, plan(Status::Baseline, &[], "Private A"))?;
    let branch = plan(Status::Proposed, &[saved.nodes()[0].id], "A only");
    assert!(a
        .append(&stale, plan(Status::Baseline, &[], "Stale"))
        .is_err());
    for other in [b, c] {
        let empty = other.load()?;
        assert!(empty.nodes().is_empty());
        assert!(other.append(&saved, branch.clone()).is_err());
        let own = other.append(&empty, plan(Status::Baseline, &[], "Different"))?;
        assert!(other.append(&own, branch.clone()).is_err());
        assert_eq!(other.load()?, own);
        store.put(Table::Session, &other.key, RECORD, &saved)?;
        assert!(other.load().is_err());
    }
    assert_eq!(a.load()?, saved);
    Ok(())
}

#[test]
fn invalid_messages_and_parent_sets_never_enter_history() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-qa-parents-")
        .tempdir()?;
    let a = archive(&Store::open(dir.path())?, 1, 2);
    let saved = a.append(&a.load()?, plan(Status::Baseline, &[], "Base"))?;
    let root = saved.nodes()[0].id;
    for invalid in [
        plan(Status::Proposed, &[root], "  \t"),
        plan(Status::Exploring, &[root], "two\nlines"),
        plan(Status::Exploring, &[root], &"文".repeat(MESSAGE_LIMIT + 1)),
        plan(Status::Proposed, &[], "orphan"),
        plan(Status::Baseline, &[], "second root"),
        plan(Status::Combined, &[root], "not a merge"),
        plan(Status::Combined, &[root, root], "duplicate parent"),
        plan(Status::Proposed, &[Uuid::from_u128(4)], "missing parent"),
    ] {
        assert!(a.append(&saved, invalid).is_err());
    }
    assert_eq!(a.load()?, saved);
    Ok(())
}

#[test]
fn malformed_cycles_and_repeated_ids_are_rejected_without_resetting_the_row() -> Result<()> {
    let dir = tempfile::Builder::new()
        .prefix("rd-qa-corrupt-")
        .tempdir()?;
    let a = archive(&Store::open(dir.path())?, 1, 2);
    let base = a.append(&a.load()?, plan(Status::Baseline, &[], "Base"))?;
    let child = a.append(&base, plan(Status::Proposed, &[base.nodes()[0].id], "A"))?;
    let parent = child.nodes()[1].id;
    let good = a.append(&child, plan(Status::Exploring, &[parent], "B"))?;
    let mut cycle = good.clone();
    cycle.nodes[1].plan.parents[0] = good.nodes()[2].id;
    let mut duplicate = good.clone();
    duplicate.nodes[2].id = parent;
    let mut missing = good.clone();
    missing.nodes[1].plan.parents[0] = Uuid::from_u128(6);
    for broken in [cycle, duplicate, missing] {
        a.store.put(Table::Session, &a.key, RECORD, &broken)?;
        assert!(a.load().is_err());
        assert!(a
            .append(&good, plan(Status::Proposed, &[parent], "Later"))
            .is_err());
        assert_eq!(
            a.store.get::<History>(Table::Session, &a.key, RECORD)?,
            Some(broken)
        );
    }
    Ok(())
}

#[test]
fn run_links_require_current_scoped_records_and_preserve_artifact_digests() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-qa-links-").tempdir()?;
    let store = Store::open(&dir.path().join("data"))?;
    let scope = archive(&store, 1, 2);
    let other = archive(&store, 1, 3);
    let root = dir.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("experiment.rs"), "fn main() {}")?;
    let mut spec = RunSpec::new(
        std::env::current_exe()?,
        MetricSpec::new("recall", "ratio", Direction::Higher),
    );
    spec.name = "test".into();
    spec.constraints = "single thread".into();
    spec.data_scope = "fixture".into();
    let mut run = Run::prepare(Experiment::baseline(
        scope.project,
        RootId::new(),
        &root,
        "A",
        spec,
    )?)?;
    run.status = RunStatus::Failed;
    let path = RelPath::new("trace.csv")?;
    let sha = Revision::of(b"step\n1\n");
    run.artifacts.insert(path.clone(), sha);
    let key = run.id.to_string();
    store.put(Table::Run, &scope.key, &key, &run)?;
    store.put(Table::Run, &other.key, &key, &run)?;
    assert!(other.runs()?.is_empty());
    let mut draft = plan(Status::Baseline, &[], "Check the failed trace");
    draft.run = Some(scope.runs()?.remove(0));
    assert!(other.append(&other.load()?, draft.clone()).is_err());
    let empty = scope.load()?;
    run.artifacts.clear();
    store.put(Table::Run, &scope.key, &key, &run)?;
    assert!(scope.append(&empty, draft.clone()).is_err());
    run.artifacts.insert(path.clone(), sha);
    store.put(Table::Run, &scope.key, &key, &run)?;
    let failed = scope.append(&empty, draft)?;
    let root_id = failed.nodes()[0].id;
    assert!(scope.adopt(&failed, root_id).is_err());
    run.status = RunStatus::Succeeded;
    run.exit_code = Some(0);
    store.put(Table::Run, &scope.key, &key, &run)?;
    assert!(scope.adopt(&failed, root_id).is_err());
    let mut branch = plan(Status::Exploring, &[root_id], "Retry");
    branch.run = Some(scope.runs()?.remove(0));
    let retry = scope.append(&failed, branch)?;
    let retry_id = retry.nodes()[1].id;
    run.drift.push("changed inputs".into());
    store.put(Table::Run, &scope.key, &key, &run)?;
    assert!(scope.adopt(&retry, retry_id).is_err());
    run.drift.clear();
    run.exit_code = Some(1);
    store.put(Table::Run, &scope.key, &key, &run)?;
    assert!(scope.adopt(&retry, retry_id).is_err());
    run.exit_code = Some(0);
    store.put(Table::Run, &scope.key, &key, &run)?;
    let adopted = scope.adopt(&retry, retry_id)?;
    assert_eq!(adopted.adopted_index(), Some(1));
    store.remove(Table::Run, &scope.key, &key)?;
    assert!(scope.adopt(&adopted, retry_id).is_err());
    let history = scope.load()?;
    let linked = history.nodes()[0].plan.run.as_ref().unwrap();
    assert_eq!(linked.id, run.id);
    assert_eq!(linked.status, RunStatus::Failed);
    assert_eq!(linked.artifacts[&path], sha);
    Ok(())
}
