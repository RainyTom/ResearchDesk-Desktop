use super::*;
use rd_core::Result;
use rd_platform::RootKind;
use rd_store::Store;
use std::fs;
use tokio::runtime::Handle;

async fn sample(branches: &mut Branches, cx: &Desk, ctx: &egui::Context) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            branches.update(cx, ctx);
            if branches.pending.is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("branch read did not finish");
}

#[tokio::test]
async fn only_current_explicit_roots_survive_switches_and_deletion() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-branch-").tempdir()?;
    let mut cx = Desk::new(Store::open(&tmp.path().join("data"))?, Handle::current())?;
    let a = cx.add_project("A".into());
    let b = cx.add_project("B".into());
    let home = tmp.path().join("课题 A");
    let code = home.join("code");
    let other = tmp.path().join("unregistered");
    for (path, branch) in [(&home, "main"), (&code, "feature/q"), (&other, "unrelated")] {
        fs::create_dir_all(path.join(".git"))?;
        fs::write(path.join(".git/HEAD"), format!("ref: refs/heads/{branch}"))?;
    }
    let ctx = egui::Context::default();
    let mut branches = Branches::default();
    cx.change_project(a);
    cx.project_home = Some(home.clone());
    let id = RootId::new();
    cx.roots.register(id, &code, RootKind::Project)?;
    cx.project_roots = vec![(id, code.clone()), (RootId::new(), other.clone())];
    cx.project_roots_ready = true;
    sample(&mut branches, &cx, &ctx).await;
    assert_eq!(
        branches.current(&cx),
        &[
            ("课题 A".into(), "main".into()),
            ("code".into(), "feature/q".into())
        ]
    );
    cx.project_roots[0].1 = other;
    assert!(branches.current(&cx).is_empty());
    branches.update(&cx, &ctx);
    cx.change_project(b);
    branches.update(&cx, &ctx);
    cx.change_project(a);
    cx.project_home = Some(home.clone());
    fs::write(home.join(".git/HEAD"), "ref: refs/heads/changed")?;
    assert!(branches.current(&cx).is_empty());
    sample(&mut branches, &cx, &ctx).await;
    assert_eq!(
        branches.current(&cx),
        &[("课题 A".into(), "changed".into())]
    );
    fs::remove_file(home.join(".git/HEAD"))?;
    branches.refresh = None;
    sample(&mut branches, &cx, &ctx).await;
    assert!(branches.current(&cx).is_empty());
    fs::write(
        home.join(".git/HEAD"),
        "ref: refs/heads/feature/sk-syntheticprivatevalue",
    )?;
    branches.refresh = None;
    sample(&mut branches, &cx, &ctx).await;
    assert!(branches.current(&cx).is_empty());
    fs::rename(&home, tmp.path().join("moved"))?;
    fs::create_dir_all(home.join(".git"))?;
    fs::write(home.join(".git/HEAD"), "ref: refs/heads/replacement")?;
    branches.refresh = None;
    sample(&mut branches, &cx, &ctx).await;
    assert!(branches.current(&cx).is_empty());
    // A list change while another refresh is outstanding must not adopt the replacement.
    branches.refresh = None;
    branches.update(&cx, &ctx);
    let added = tmp.path().join("R&D");
    fs::create_dir_all(added.join(".git"))?;
    fs::write(added.join(".git/HEAD"), "ref: refs/heads/main")?;
    let linked = RootId::new();
    cx.roots.register(linked, &added, RootKind::Project)?;
    cx.project_roots_ready = true;
    cx.project_roots.push((linked, added));
    sample(&mut branches, &cx, &ctx).await;
    assert_eq!(branches.current(&cx), &[("R&D".into(), "main".into())]);
    cx.project_roots.clear();
    sample(&mut branches, &cx, &ctx).await;
    assert!(branches.current(&cx).is_empty());
    cx.leave_project();
    cx.project_home = Some(code);
    sample(&mut branches, &cx, &ctx).await;
    assert!(branches.current(&cx).is_empty());
    Ok(())
}

#[test]
fn project_labels_keep_punctuation_but_hide_credentials_and_direction_overrides() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-label-").tempdir()?;
    for (folder, visible) in [
        ("R&D", true),
        ("O'Reilly", true),
        ("sk-syntheticprivatevalue", false),
        ("password=synthetic", false),
        ("main\u{202e}bad", false),
    ] {
        let path = tmp.path().join(folder);
        fs::create_dir_all(path.join(".git"))?;
        fs::write(path.join(".git/HEAD"), "ref: refs/heads/main")?;
        let repo = GitMetadata::project(&Roots::default(), &path, None)?;
        assert_eq!(
            row(&path, &repo),
            visible.then(|| (folder.to_owned(), "main".to_owned()))
        );
    }
    Ok(())
}

#[test]
fn metadata_junctions_and_gitdir_redirects_never_supply_a_branch() -> Result<()> {
    let tmp = tempfile::Builder::new().prefix("rd-reparse-").tempdir()?;
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("HEAD"), "ref: refs/heads/unrelated")?;

    let junction_home = tmp.path().join("junction-home");
    fs::create_dir(&junction_home)?;
    let junction_repo = GitMetadata::project(&Roots::default(), &junction_home, None)?;
    let junction_git = junction_home.join(".git");
    junction::create(&outside, &junction_git).unwrap();
    assert!(rd_lab::git_branch(&junction_repo).is_none());
    junction::delete(&junction_git).unwrap();
    assert_eq!(
        fs::read_to_string(outside.join("HEAD"))?.as_str(),
        "ref: refs/heads/unrelated"
    );

    let redirect_home = tmp.path().join("redirect-home");
    fs::create_dir(&redirect_home)?;
    let redirect_repo = GitMetadata::project(&Roots::default(), &redirect_home, None)?;
    fs::write(
        redirect_home.join(".git"),
        format!("gitdir: {}", outside.display()),
    )?;
    assert!(rd_lab::git_branch(&redirect_repo).is_none());
    assert_eq!(
        fs::read_to_string(outside.join("HEAD"))?.as_str(),
        "ref: refs/heads/unrelated"
    );
    Ok(())
}
