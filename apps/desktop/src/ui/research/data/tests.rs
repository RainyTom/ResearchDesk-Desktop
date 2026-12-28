use super::*;
use rd_platform::RootKind;
use std::fs;

#[test]
fn switching_project_or_removing_a_folder_discards_late_file_picks() {
    let mut data = Data::default();
    let locations = Locations::default();
    let checkout = [(RootId::new(), PathBuf::from(r"C:\project\code"))];
    data.bind("workspace/a".into(), &locations, &checkout);
    let (tx, rx) = mpsc::sync_channel(1);
    data.database.pending = Some(rx);
    data.bind("workspace/b".into(), &locations, &checkout);
    assert!(tx
        .send(Ok(Outcome::Picked(Some(checkout[0].1.join("old.db")))))
        .is_err());

    let (tx, rx) = mpsc::sync_channel(1);
    data.notebook.pending = Some(rx);
    data.bind("workspace/b".into(), &locations, &[]);
    assert!(tx
        .send(Ok(Outcome::Picked(Some(checkout[0].1.join("old.ipynb")))))
        .is_err());
}

#[test]
fn independently_linked_role_folders_allow_only_their_own_assets() {
    let temp = tempfile::Builder::new()
        .prefix("rd-roles-")
        .tempdir()
        .unwrap();
    let mut locations = Locations {
        root: temp.path().join("project"),
        ..Default::default()
    };
    fs::create_dir(&locations.root).unwrap();
    let roles = [
        "code",
        "writing",
        "baselines",
        "datasets",
        "results",
        "plots",
    ];
    for (index, name) in roles.iter().enumerate() {
        let parent = temp.path().join(name);
        fs::create_dir(&parent).unwrap();
        fs::write(parent.join("runs.db"), b"synthetic").unwrap();
        locations.set_path(index, parent);
    }
    let roots = Roots::default();
    let grants = Grants::new(&locations, &[]);
    for name in roles {
        let path = temp.path().join(name).join("runs.db");
        assert!(grants.open(&roots, &path, false).is_ok(), "{name}");
    }
    let outside = temp.path().join("runs.db");
    fs::write(&outside, b"unlinked").unwrap();
    assert!(grants.open(&roots, &outside, false).is_err());
    locations.results.clear();
    let revoked = Grants::new(&locations, &[]);
    assert!(revoked
        .open(&roots, &temp.path().join("results/runs.db"), false)
        .is_err());
}

#[test]
fn reads_string_and_multiline_sources_without_rendering_outputs_or_credentials() {
    let temp = tempfile::Builder::new()
        .prefix("rd-notebook-")
        .tempdir()
        .unwrap();
    let path = temp.path().join("分析.IPYNB");
    let input = serde_json::json!({
        "nbformat":4, "metadata":{"private":"not a cell"},
        "cells":[
            {"cell_type":"markdown", "source":["# Result\n", "A", "B"]},
            {"cell_type":"code", "source":"print(1)\u{1b}", "outputs":[{"data":{"text/html":"<script>private</script>"}}]},
            {"cell_type":"raw", "source":"password = 'synthetic'"},
            {"cell_type":"code", "source":"x".repeat(80_000)}
        ]
    }).to_string();
    fs::write(&path, &input).unwrap();
    let grants = Grants {
        folders: vec![temp.path().to_owned()],
        ..Default::default()
    };
    let file = grants.open(&Roots::default(), &path, true).unwrap();
    let (book, sha) = notebook::Book::read(file).unwrap();
    assert_eq!(sha, Revision::of(input.as_bytes()));
    assert_eq!(book.cells[0].text, "# Result\nAB");
    assert_eq!(book.cells[1].text, "print(1)�");
    assert!(book.cells[2].redacted && book.cells[2].text.is_empty());
    assert!(book.cells[3].clipped && book.cells[3].text.len() < 80_000);
    assert_eq!(fs::read_to_string(&path).unwrap(), input);
    fs::write(&path, r#"{"nbformat":4,"cells":[]}"#).unwrap();
    assert_ne!(sha, Revision::file(&path).unwrap());
}

#[test]
fn rejects_malformed_or_oversized_notebooks_without_loading_the_body() {
    let mut file = tempfile::tempfile().unwrap();
    use std::io::{Seek, Write};
    for text in [
        "{}",
        r#"{"nbformat":3,"cells":[]}"#,
        r#"{"nbformat":4,"cells":[{"cell_type":"code","source":[1]}]}"#,
        r#"{"nbformat":4,"cells":[{"cell_type":"code"}]}"#,
    ] {
        file.rewind().unwrap();
        file.set_len(0).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.rewind().unwrap();
        assert!(notebook::Book::read(file.try_clone().unwrap()).is_err());
    }
    file.set_len(9 * 1024 * 1024).unwrap();
    file.rewind().unwrap();
    assert!(notebook::Book::read(file).is_err());
}

#[test]
fn protects_project_boundaries_links_and_reserved_files() {
    let temp = tempfile::Builder::new()
        .prefix("rd-asset-")
        .tempdir()
        .unwrap();
    let root = temp.path().join("课题");
    let vault = temp.path().join("vault");
    let data = temp.path().join("app");
    let checkout = temp.path().join("checkout");
    let other = temp.path().join("other");
    for folder in [&root, &vault, &data, &checkout, &other] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("test.db"), b"synthetic").unwrap();
    }
    let mut roots = Roots::default().with_data_dir(&data).unwrap();
    roots
        .register(RootId::new(), &vault, RootKind::Vault)
        .unwrap();
    let id = RootId::new();
    roots.register(id, &checkout, RootKind::Project).unwrap();
    let grants = Grants {
        folders: vec![root.clone(), vault.clone(), data.clone()],
        checkouts: vec![(id, checkout.clone())],
    };
    assert!(grants.open(&roots, &root.join("test.db"), false).is_ok());
    assert!(grants
        .open(&roots, &checkout.join("test.db"), false)
        .is_ok());
    assert!(grants.open(&roots, &root.join("test.db"), true).is_err());
    fs::create_dir(root.join("folder.db")).unwrap();
    fs::create_dir(root.join(".private")).unwrap();
    fs::write(root.join(".private/sample.sqlite3"), b"sample").unwrap();
    for name in [
        "credentials.db",
        "login_data.sqlite",
        "sample.csv",
        "tokens.sqlite3",
    ] {
        fs::write(root.join(name), b"sample").unwrap();
        assert!(grants.open(&roots, &root.join(name), false).is_err());
    }
    for path in [
        vault.join("test.db"),
        data.join("test.db"),
        other.join("test.db"),
        root.join("missing.db"),
        root.join("folder.db"),
        root.join(".private/sample.sqlite3"),
        root.join("../other/test.db"),
    ] {
        assert!(grants.open(&roots, &path, false).is_err(), "{path:?}");
    }
    assert!(!root.join("missing.db").exists());
    fs::hard_link(other.join("test.db"), root.join("linked.db")).unwrap();
    assert!(grants.open(&roots, &root.join("linked.db"), false).is_err());
    junction::create(&other, root.join("jump")).unwrap();
    assert!(grants
        .open(&roots, &root.join("jump/test.db"), false)
        .is_err());
    junction::delete(root.join("jump")).unwrap();
    fs::write(root.join("test.db-wal"), b"pending").unwrap();
    assert!(grants.open(&roots, &root.join("test.db"), false).is_err());
}
