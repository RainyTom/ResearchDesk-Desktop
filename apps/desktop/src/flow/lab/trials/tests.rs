use super::*;

#[test]
fn one_default_or_an_ordered_finite_set_never_silently_truncates() {
    assert_eq!(seeds(12, " ").unwrap(), [12]);
    assert_eq!(seeds(9, "3, 0，4294967295").unwrap(), [9, 3, 0, u32::MAX]);
    for invalid in [
        "09",
        "3,03",
        "3,",
        ",3",
        "-1",
        "+2",
        "3 4",
        "4294967296",
        "0,1,2,3,4,5,6,7",
    ] {
        assert!(seeds(9, invalid).is_err(), "{invalid}");
    }
}

#[test]
fn trial_budget_counts_build_steps_and_rejects_overflow() {
    assert_eq!(budget(3, 2, 10).unwrap(), 90);
    assert!(budget(8, 2, 300).is_err());
    assert!(budget(2, 0, u64::MAX).is_err());
    assert!(budget(2, 0, 0).is_err());
}
