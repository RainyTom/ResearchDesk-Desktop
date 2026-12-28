use super::*;
use rd_core::RootId;

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("rd-recipes-")
        .tempdir()
        .unwrap()
}

fn put(base: &Path, name: &str, text: &str) -> PathBuf {
    let path = base.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

const REVIEW: &str = "---\nname: reviewer\ndescription: Check evidence\n---\nCheck the sources.";
const CODEX: &str = "name = 'reviewer'\ndescription = '核对实验'\ndeveloper_instructions = '''\n查证。\n保留出处。'''\nmodel = 'not-in-the-body'";

#[test]
fn saved_recipe_matches_across_locales_but_not_moves_edits_or_identical_replacements() {
    let temp = fixture();
    let roots = Roots::default();
    let project = temp.path().join("课题");
    let path = put(&project, ".claude/agents/审稿.md", REVIEW);
    let read = || {
        discover_in(&roots, Some(&project), false, None, || false)
            .unwrap()
            .entries
            .pop()
            .unwrap()
    };
    let mut first = read();
    let original = first.fingerprint();
    first.origin = "different UI language".into();
    assert_eq!(original, first.fingerprint());
    assert_eq!(original, read().fingerprint());

    fs::write(
        &path,
        REVIEW.replace("Check the sources.", "Check the tables."),
    )
    .unwrap();
    assert_ne!(original, read().fingerprint());
    fs::write(&path, REVIEW).unwrap();
    assert_eq!(original, read().fingerprint());
    fs::rename(&path, path.with_file_name("moved.md")).unwrap();
    assert_ne!(original, read().fingerprint());
    fs::rename(path.with_file_name("moved.md"), project.join("retained.md")).unwrap();
    fs::write(&path, REVIEW).unwrap();
    assert_ne!(original, read().fingerprint());
}

#[test]
fn cancelling_during_enumeration_aborts_instead_of_skipping_a_directory() {
    use std::cell::Cell;
    let temp = fixture();
    let project = temp.path().join("project");
    let home = temp.path().join("personal");
    for name in ["one", "two", "three", "four", "five"] {
        put(
            &project,
            &format!(".agents/skills/{name}/SKILL.md"),
            &REVIEW.replace("reviewer", name),
        );
    }
    put(&home, ".codex/agents/review.toml", CODEX);
    // A single cancellation pulse must abort the scan, not yield partial results or
    // continue with the personal tree as if the project directory were unreadable.
    let remaining = Cell::new(5usize);
    let result = discover_in(&Roots::default(), Some(&project), true, Some(&home), || {
        let n = remaining.get();
        remaining.set(n.wrapping_sub(1));
        n == 0
    });
    assert!(matches!(result, Err(DeskError::Cancelled)));
}

#[test]
fn project_only_never_merges_personal_names_and_load_returns_only_the_selected_body() {
    let temp = fixture();
    let roots = Roots::default();
    let project = temp.path().join("课题 甲");
    let home = temp.path().join("用户");
    put(&project, ".claude/agents/review.md", REVIEW);
    put(&home, ".codex/agents/review.toml", CODEX);
    put(
        &home,
        ".config/opencode/agents/reviewer.md",
        "---\ndescription: Second opinion\n---\nRead the report.",
    );
    let scan =
        |personal| discover_in(&roots, Some(&project), personal, Some(&home), || false).unwrap();
    let local = scan(false);
    assert_eq!(local.entries.len(), 1);
    assert_eq!(
        local.entries[0].load(&roots, Some(&project)).unwrap(),
        "Check the sources."
    );
    let all = scan(true);
    assert_eq!(all.entries, scan(true).entries);
    assert_eq!(all.entries.len(), 3);
    let mut bodies = Vec::new();
    for entry in &all.entries {
        assert_eq!(entry.kind, Kind::Agent);
        assert_eq!(entry.name, "reviewer");
        assert!(entry.load(&roots, None).is_err());
        assert!(entry.load(&roots, Some(temp.path())).is_err());
        bodies.push(entry.load(&roots, Some(&project)).unwrap());
    }
    bodies.sort();
    assert_eq!(
        bodies,
        [
            "Check the sources.",
            "Read the report.",
            "查证。\n保留出处。"
        ]
    );
    assert_ne!(all.entries[0].origin, all.entries[1].origin);
    assert!(discover_in(&roots, Some(&home), false, Some(&home), || false).is_err());
}

#[test]
fn unicode_skill_uses_only_its_frontmatter_and_never_imports_sibling_material() {
    let temp = fixture();
    let roots = Roots::default();
    let home = temp.path();
    let base = ".omp/agent/managed-skills/精读";
    put(home, &format!("{base}/SKILL.md"), "\u{feff}---\r\nname: 精读\r\ndescription: >-\r\n  检查\r\n  证据\r\nmetadata:\r\n  references: private.md\r\n---\r\n# 阅读\r\n---\r\n正文");
    put(home, &format!("{base}/private.md"), REVIEW);
    put(home, &format!("{base}/scripts/embedded/SKILL.md"), REVIEW);
    put(home, ".omp/agent/skills/other.md", REVIEW);
    put(home, ".omp/agent/agents/README.md", REVIEW);
    put(home, ".codex/agents/config.toml", CODEX);
    put(home, ".claude/hooks/hidden.md", REVIEW);
    let all = discover_in(&roots, None, true, Some(home), || false).unwrap();
    assert_eq!(all.entries.len(), 1);
    let entry = &all.entries[0];
    assert_eq!(entry.kind, Kind::Skill);
    assert_eq!(entry.name, "精读");
    assert_eq!(entry.description, "检查 证据");
    assert_eq!(entry.load(&roots, None).unwrap(), "# 阅读\r\n---\r\n正文");
}

#[test]
fn handoff_pin_holds_the_definition_and_its_directory_until_drop() {
    let temp = fixture();
    let project = temp.path().join("project");
    let roots = Roots::default();
    put(&project, ".agents/skills/reviewer/SKILL.md", REVIEW);
    put(&project, ".claude/agents/reviewer.md", REVIEW);
    let entries = discover_in(&roots, Some(&project), false, None, || false)
        .unwrap()
        .entries;
    assert_eq!(entries.len(), 2);
    for entry in entries {
        assert!(entry.pin(&roots, None).is_err());
        let pin = entry.pin(&roots, Some(&project)).unwrap();
        let parent = entry.path.parent().unwrap();
        assert!(fs::write(&entry.path, "replacement").is_err());
        assert!(fs::rename(parent, parent.with_file_name("renamed")).is_err());
        drop(pin);
        fs::write(&entry.path, "replacement").unwrap();
        assert!(entry.pin(&roots, Some(&project)).is_err());
    }
}

#[test]
fn changed_bytes_replaced_files_and_rebound_project_are_not_a_fresh_selection() {
    let temp = fixture();
    let project = temp.path().join("original");
    let roots = Roots::default();
    let path = put(&project, ".agents/skills/reviewer/SKILL.md", REVIEW);
    let scan = || {
        discover_in(&roots, Some(&project), false, None, || false)
            .unwrap()
            .entries
            .remove(0)
    };
    let entry = scan();
    fs::write(
        &path,
        REVIEW.replace("Check the sources.", "Other instructions"),
    )
    .unwrap();
    assert!(entry.load(&roots, Some(&project)).is_err());
    fs::rename(&path, path.with_extension("old")).unwrap();
    fs::write(&path, REVIEW).unwrap();
    assert!(entry.load(&roots, Some(&project)).is_err());
    let entry = scan();
    let mut changed = entry.clone();
    changed.path = put(&project, "arbitrary.md", REVIEW);
    assert!(changed.load(&roots, Some(&project)).is_err());
    let previous = temp.path().join("old");
    fs::rename(&project, &previous).unwrap();
    fs::create_dir(&project).unwrap();
    fs::rename(previous.join(".agents"), project.join(".agents")).unwrap();
    assert!(entry.load(&roots, Some(&project)).is_err());
}

#[test]
fn a_registered_checkout_cannot_be_replaced_before_discovery() {
    let temp = fixture();
    let project = temp.path().join("project");
    let mut roots = Roots::default();
    put(&project, ".omp/agents/review.md", REVIEW);
    roots
        .register(RootId::new(), &project, RootKind::Project)
        .unwrap();
    assert_eq!(
        discover_in(&roots, Some(&project), false, None, || false)
            .unwrap()
            .entries
            .len(),
        1
    );
    fs::rename(&project, temp.path().join("old")).unwrap();
    put(&project, ".omp/agents/review.md", REVIEW);
    assert!(discover_in(&roots, Some(&project), false, None, || false).is_err());
}

#[test]
fn malformed_or_active_metadata_is_not_a_recipe() {
    let temp = fixture();
    let project = temp.path();
    for (i, header) in [
        "name: x\ndescription: !!str tagged",
        "name: &alias x\ndescription: *alias",
        "name: x\nname: y\ndescription: ambiguous",
        "name: x\ndescription: simple\nmetadata: !include private.md",
        "name: x\ndescription: broken\na: [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[x",
        "description: missing name",
        "name: x\ndescription: [not, text]",
    ]
    .iter()
    .enumerate()
    {
        put(
            project,
            &format!(".claude/agents/a{i}.md"),
            &format!("---\n{header}\n---\nbody"),
        );
    }
    put(
        project,
        ".codex/agents/not-role.toml",
        "name='x'\ndescription='missing body'\ninstructions='ignored'",
    );
    put(project, ".agents/skills/other/SKILL.md", REVIEW);
    put(
        project,
        ".pi/skills/reviewer/SKILL.md",
        &format!("{REVIEW}{}", "x".repeat(1 << 20)),
    );
    let all = discover_in(&Roots::default(), Some(project), false, None, || false).unwrap();
    assert!(all.entries.is_empty());
    assert!(all.skipped > 0);
}

#[test]
fn hardlinks_hidden_children_and_junctions_do_not_grant_read_access() {
    use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
    let temp = fixture();
    let project = temp.path().join("project");
    let outside = temp.path().join("outside");
    let file = put(&outside, "reviewer/SKILL.md", REVIEW);
    let hidden = put(&project, ".claude/skills/reviewer/SKILL.md", REVIEW);
    // Verbatim Win32 paths do not translate the portable fixture's forward slashes.
    let parent = crate::paths::absolute(hidden.parent().unwrap(), Access::Harness).unwrap();
    let wide = crate::paths::wide(&parent);
    // SAFETY: wide is a NUL-terminated UTF-16 path to this fixture's own directory.
    assert_ne!(
        unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN) },
        0
    );
    fs::create_dir_all(project.join(".claude/agents")).unwrap();
    fs::hard_link(&file, project.join(".claude/agents/review.md")).unwrap();
    let other = temp.path().join("other");
    put(&other, "reviewer/SKILL.md", REVIEW);
    fs::create_dir_all(project.join(".agents")).unwrap();
    junction::create(&other, project.join(".agents/skills")).unwrap();
    put(&project, ".omp/skills/.config/SKILL.md", REVIEW);
    let all = discover_in(&Roots::default(), Some(&project), false, None, || false).unwrap();
    assert!(all.entries.is_empty());
    assert!(all.skipped > 0);
}

#[test]
fn protected_locations_are_checked_at_discovery_and_again_at_load() {
    let temp = fixture();
    let project = temp.path().join("project");
    put(&project, ".opencode/agents/review.md", REVIEW);
    let data = temp.path().join("data");
    fs::create_dir(&data).unwrap();
    let mut roots = Roots::default().with_data_dir(&data).unwrap();
    let entry = discover_in(&roots, Some(&project), false, None, || false)
        .unwrap()
        .entries
        .remove(0);
    roots
        .register(RootId::new(), &project, RootKind::Vault)
        .unwrap();
    assert!(entry.load(&roots, Some(&project)).is_err());
    assert!(discover_in(&roots, Some(&project), false, None, || false).is_err());
    assert!(discover_in(&roots, Some(&data), false, None, || false).is_err());
    assert!(discover_in(&roots, None, true, Some(&project), || false)
        .unwrap()
        .entries
        .is_empty());
}
