use super::*;

const SHA: &str = "abcdef0123456789abcdef0123456789abcdef01";

#[test]
fn records_preserve_spaces_and_never_expose_url_credentials() -> Result<()> {
    let status = format!("# branch.oid {SHA}\0# branch.head main\0# branch.upstream origin/main\x001 .M N... 100644 100644 100644 {SHA} {SHA} src/研究 1.rs\0? new folder/\0");
    let log = format!("{SHA}\x002026-01-10\0Merge https://name:embedded@example.invalid/trunk\0");
    let report = parse(status.as_bytes(), log.as_bytes(), 0)?;
    assert_eq!(report.changes[0].path.as_deref(), Some("src/研究 1.rs"));
    assert_eq!(report.changes[0].status, ".M");
    assert_eq!(report.changes[1].path.as_deref(), Some("new folder/"));
    assert!(!report.commits[0].subject.contains("embedded"));
    Ok(())
}

#[test]
fn long_paths_keep_distinct_leaf_names_and_private_paths_are_not_copyable() -> Result<()> {
    let shared = "measurements/".repeat(48);
    let first = format!("{shared}数据一.csv");
    let second = format!("{shared}数据二.csv");
    let status = format!(
        "# branch.oid (initial)\0# branch.head main\0? {first}\0? {second}\0? {shared}password=secret.txt\0"
    );
    let report = parse(status.as_bytes(), &[], 128)?;
    assert_eq!(report.changes[0].path.as_deref(), Some(first.as_str()));
    assert_eq!(report.changes[1].path.as_deref(), Some(second.as_str()));
    assert!(report.changes[2].path.is_none());
    Ok(())
}

#[test]
fn distinguishes_empty_history_from_failed_or_stale_inspection() -> Result<()> {
    let unborn = b"# branch.oid (initial)\0# branch.head main\0";
    let report = parse(unborn, &[], 128)?;
    assert!(report.head.is_none());
    assert_eq!(report.branch, "main");
    let status = format!("# branch.oid {SHA}\0# branch.head (detached)\0");
    assert!(parse(status.as_bytes(), &[], 128).is_err());
    let log = "0000000000000000000000000000000000000000\x002026-01-09\0other\0";
    assert!(parse(status.as_bytes(), log.as_bytes(), 0).is_err());
    assert!(parse(
        b"# branch.oid (initial)\0# branch.head main\0? ../outside\0",
        &[],
        128
    )
    .is_err());
    assert!(parse(
        b"# branch.oid (initial)\0# branch.head main\0? cut",
        &[],
        128
    )
    .is_err());
    Ok(())
}
