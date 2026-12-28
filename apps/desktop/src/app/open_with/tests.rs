use super::*;
use rd_core::{FileRef, RelPath, RootId};
use rd_platform::{RootKind, Roots};
use std::fs;

#[test]
fn open_with_remembers_by_type_without_reusing_an_approval_or_a_folder_choice()
-> rd_core::Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-open-with-").tempdir()?;
    let store = rd_store::Store::open(&temp.path().join("settings"))?;
    let root = RootId::new();
    let folder = temp.path().join("linked code");
    fs::create_dir(&folder)?;
    let mut roots = Roots::default();
    roots.register(root, &folder, RootKind::Project)?;
    let file = |name: &str| -> rd_core::Result<_> {
        fs::write(folder.join(name), b"one")?;
        ToolTarget::ProjectFile(FileRef {
            root,
            path: RelPath::new(name)?,
        })
        .prepare(&roots, rd_core::Scope::default())
    };
    let folder_plan = || ToolTarget::CodeProject(root).prepare(&roots, rd_core::Scope::default());
    let app = |name: &str, adapter| -> rd_core::Result<_> {
        let exe = temp.path().join(name);
        fs::write(&exe, b"never launched")?;
        Ok(OpenApp::Program { exe, adapter })
    };
    let first = app("Signal viewer.exe", OpenAdapter::File)?;
    let second = app("Other viewer.exe", OpenAdapter::File)?;
    let ide = app("Code.exe", OpenAdapter::VsCode)?;
    let workspace = app("Workspace viewer.exe", OpenAdapter::Folder)?;
    let mut picker = AppPicker::new(&store, file("one.SIG")?, None, false)?;
    assert!(
        picker.review.is_none(),
        "unknown types have no default open"
    );
    picker.choose(first.clone());
    picker.remember(&store)?;
    drop(picker);
    let mut picker = AppPicker::new(&store, file("second.sig")?, None, false)?;
    assert_eq!(picker.selected.as_ref(), Some(&first));
    let explicit = AppPicker::new(&store, file("third.SiG")?, Some(second.clone()), false)?;
    assert_eq!(
        explicit
            .review
            .as_ref()
            .unwrap()
            .description()
            .launch
            .as_ref()
            .unwrap()
            .exe,
        temp.path().join("Other viewer.exe")
    );
    picker.choose(second.clone());
    picker.remember(&store)?;
    drop((picker, explicit));
    fs::rename(
        temp.path().join("Other viewer.exe"),
        temp.path().join("moved.exe"),
    )?;
    let mut missing = AppPicker::new(&store, file("fourth.SIG")?, None, false)?;
    assert_eq!(missing.selected.as_ref(), Some(&second));
    assert!(missing.review.is_none() && !missing.error.is_empty());
    missing.forget(&store)?;
    assert!(
        AppPicker::new(&store, file("fifth.sig")?, None, false)?
            .saved
            .is_none()
    );

    let mut picker = AppPicker::new(&store, folder_plan()?, None, false)?;
    picker.choose(workspace.clone());
    picker.remember(&store)?;
    assert_eq!(
        AppPicker::new(&store, folder_plan()?, None, false)?.selected,
        Some(workspace)
    );
    let shortcut = AppPicker::new(&store, folder_plan()?, Some(ide.clone()), false)?;
    assert_eq!(shortcut.selected, Some(ide));
    assert!(
        AppPicker::new(&store, file("Makefile")?, None, false)?
            .saved
            .is_none()
    );
    assert!(
        AppPicker::new(&store, file("named.folder")?, None, false)?
            .saved
            .is_none()
    );
    Ok(())
}

#[test]
fn open_with_unicode_file_types_are_inert_and_remembered_without_key_collisions() -> Result<()> {
    let temp = tempfile::Builder::new()
        .prefix("rd-unicode-app-")
        .tempdir()?;
    let store = Store::open(&temp.path().join("settings"))?;
    let folder = temp.path().join("linked");
    fs::create_dir(&folder)?;
    let root = RootId::new();
    let mut roots = Roots::default();
    roots.register(root, &folder, RootKind::Project)?;
    let project_file = |name: &str| -> Result<_> {
        fs::write(folder.join(name), [0xff, 0])?;
        ToolTarget::ProjectFile(FileRef {
            root,
            path: RelPath::new(name)?,
        })
        .prepare(&roots, rd_core::Scope::default())
    };
    let exe = temp.path().join("Local viewer.exe");
    fs::write(&exe, b"never launched")?;
    let app = OpenApp::Program {
        exe,
        adapter: OpenAdapter::File,
    };
    let file = project_file("样本.É观测+")?;
    assert!(file.bind(&OpenApp::System).is_err());
    let mut picker = AppPicker::new(&store, file, Some(app.clone()), false)?;
    picker.remember(&store)?;
    drop(picker);
    let next = AppPicker::new(&store, project_file("同行.é观测+")?, None, false)?;
    assert_eq!(next.saved, Some(app));
    assert_eq!(
        next.review
            .unwrap()
            .description()
            .launch
            .as_ref()
            .unwrap()
            .args,
        [folder.join("同行.é观测+").to_str().unwrap()]
    );
    for name in [
        "literal.%C3%A9%E8%A7%82%E6%B5%8B%2B",
        "long.extension_longer_than_twenty_four_bytes",
    ] {
        let file = project_file(name)?;
        assert!(file.bind(&OpenApp::System).is_err());
        assert!(AppPicker::new(&store, file, None, false)?.saved.is_none());
    }
    for name in [
        "样本.观测.LnK",
        "script.CmD",
        "unsafe.code-workspace",
        "misleading. txt",
    ] {
        assert!(project_file(name).is_err(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn open_with_archived_pdf_uses_the_document_preference_without_a_filename_extension()
-> Result<()> {
    let temp = tempfile::Builder::new()
        .prefix("rd-pdf-choice-")
        .tempdir()?;
    let cx = Desk::new(
        Store::open(&temp.path().join("settings"))?,
        tokio::runtime::Handle::current(),
    )?;
    let original = temp.path().join("Paper.PDF");
    fs::write(&original, b"%PDF-1.7\npicker fixture")?;
    let sha = cx.store.put_object(&original)?;
    let pdf = |path| ToolTarget::Pdf { path, sha }.prepare(&cx.roots, cx.scope());
    let archive = cx.store.object_path(sha);
    assert!(archive.extension().is_none());
    let exe = temp.path().join("Reader.exe");
    fs::write(&exe, b"never launched")?;
    let reader = OpenApp::Program {
        exe,
        adapter: OpenAdapter::File,
    };
    let mut picker = AppPicker::new(&cx.store, pdf(original)?, None, false)?;
    picker.choose(reader.clone());
    picker.remember(&cx.store)?;
    let archived = AppPicker::new(&cx.store, pdf(archive.clone())?, None, false)?;
    assert_eq!(archived.selected, Some(reader));
    let review = archived.review.unwrap();
    assert_eq!(
        review.description().launch.as_ref().unwrap().args,
        [archive.to_str().unwrap()]
    );
    Ok(())
}
