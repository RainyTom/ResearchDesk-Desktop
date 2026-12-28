use super::*;

fn visible(directory: &Directory) -> Vec<usize> {
    directory
        .rows
        .iter()
        .filter_map(|row| match row {
            Row::Model(index) => Some(*index),
            Row::Heading(..) => None,
        })
        .collect()
}

#[test]
fn supplier_and_publisher_are_separate_filters_on_original_ids() {
    let ids = [
        "opencode-go/claude-sonnet-4",
        "opencode-go/deepseek-v4-pro",
        "work/claude-sonnet-4",
        "deepseek-v4-pro",
        "claude-sonnet-4",
        "work/未知模型",
        "other/claude-sonnet-4",
    ]
    .map(str::to_owned);
    let mut directory = Directory::default();
    directory.sync(&ids);
    assert_eq!(directory.groups[0].name, "opencode-go");
    assert_eq!(directory.groups[1].name, "work");
    assert_eq!(directory.groups[2].name, "DeepSeek");
    directory.filter = Filter::Supplier(0);
    directory.project(&ids);
    assert_eq!(visible(&directory), [0, 1]);
    let publisher = brand::vendor("claude-sonnet-4").expect("Claude publisher");
    directory.filter = Filter::Publisher(publisher);
    directory.project(&ids);
    assert_eq!(visible(&directory), [0, 2, 4, 6]);
    directory.query = " WORK ".into();
    directory.project(&ids);
    assert_eq!(visible(&directory), [2]);
}

#[test]
fn search_finds_inactive_models_in_folded_suppliers_without_reindexing_sources() {
    let ids: Vec<_> = (0..128)
        .map(|n| format!("账号{n}/alpha-{n}"))
        .chain(["账号0/独有尾项".to_owned()])
        .collect();
    let mut directory = Directory::default();
    directory.sync(&ids);
    assert!(!visible(&directory).contains(&117));
    directory.query = "ALPHA-117".into();
    directory.project(&ids);
    assert_eq!(visible(&directory), [117]);
    directory.query = "尾项".into();
    directory.project(&ids);
    assert_eq!(visible(&directory), [128]);
    directory.query.clear();
    directory.filter = Filter::Supplier(117);
    directory.project(&ids);
    assert_eq!(visible(&directory), [117]);
    directory.filter = Filter::All;
    directory.project(&ids);
    assert!(!visible(&directory).contains(&117));
}

#[test]
fn refreshed_catalog_cannot_retarget_a_supplier_by_its_old_position() {
    let mut directory = Directory::default();
    directory.sync(&["team-a/new".into(), "team-b/old".into()]);
    directory.filter = Filter::Supplier(1);
    let refreshed = ["team-b/new".into(), "team-a/old".into()];
    directory.sync(&refreshed);
    assert_eq!(visible(&directory), [0]);
    directory.sync(&["team-c/first".into(), "team-a/old".into()]);
    assert_eq!(visible(&directory), [0, 1]);
}

#[test]
fn custom_account_labels_disambiguate_even_when_short_uuid_tags_collide() {
    let one = "8123cdef-4b59-4289-8901-037900778899";
    let two = "8123cdef-4b59-4989-8901-037900778899";
    let name = "实验室 / East";
    assert_eq!(compact_account(name, one, std::iter::empty()), name);
    let a = compact_account(name, one, std::iter::once(two.to_owned()));
    let b = compact_account(name, two, std::iter::once(one.to_owned()));
    assert!(a.starts_with(name) && b.starts_with(name));
    assert_ne!(a, b);
    assert!(!a.contains(one) && !b.contains(two));
}
