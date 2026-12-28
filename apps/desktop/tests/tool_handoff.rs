//! Exercise scoped handoffs with disposable files and a synthetic console client.
use rd_core::{Decision, DeskError, FileRef, LineSpan, PaperId, RelPath, Result, Revision, RootId};
use rd_platform::RootKind;
use rd_store::Store;
use research_desk::{
    desk::{Desk, PaperInfo},
    flow::tools::{self, OpenAdapter, OpenApp, ToolTarget},
};
use std::{fs, path::Path};

#[test]
fn system_opens_documents_but_only_reveals_scripts_and_unknown_files() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("工程 #1");
    let root = bind(&mut cx, &folder)?;
    for (name, reveal) in [
        ("readme.Md", false),
        ("source.rs", false),
        ("report.txt", false),
        ("report.txt.Py", true),
        ("工具 & test.Js", true),
        ("run.PS1", true),
        ("eval.sh", true),
        ("Makefile", true),
        ("unknown.custom", true),
    ] {
        let path = folder.join(name);
        fs::write(&path, "text")?;
        let file = FileRef {
            root,
            path: RelPath::new(name)?,
        };
        let sha = Revision::of(b"text");
        let target = ToolTarget::CodeLocation {
            file: file.clone(),
            lines: LineSpan { start: 1, end: 1 },
            sha,
        };
        let plan = tools::plan(&cx, target, cx.scope())?;
        let bound = plan.bind(&OpenApp::System)?;
        assert_eq!(plan.scope().revisions, [(file, sha)]);
        assert_eq!(bound.description().path, path);
        assert_eq!(bound.description().revision, Some(sha));
        assert!(bound.description().launch.is_none());
        let expected = if reveal {
            rd_core::tr!("Show in folder", "在文件夹中显示")
        } else {
            rd_core::tr!("Windows default", "Windows 默认")
        };
        assert_eq!(bound.label(), expected, "{name}");
        assert_eq!(ToolTarget::source_label(&path), expected, "{name}");
    }
    Ok(())
}

#[test]
fn binary_zip_is_selected_without_decoding_or_activating_it() -> Result<()> {
    // Stored member "x", one byte FF (CRC32 FF000000), directory at byte 32.
    let zip = b"PK\x03\x04\x14\0\0\0\0\0\0\0\x21\0\0\0\0\xff\x01\0\0\0\x01\0\0\0\x01\0\0\0x\xff\
                PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\x21\0\0\0\0\xff\x01\0\0\0\x01\0\0\0\
                \x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0x\
                PK\x05\x06\0\0\0\0\x01\0\x01\0\x2f\0\0\0\x20\0\0\0\0\0";
    let temp = tempfile::Builder::new().prefix("rd-reveal-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("工程");
    let root = bind(&mut cx, &folder)?;
    let file = FileRef {
        root,
        path: RelPath::new("数据 & #1.ZIP")?,
    };
    let path = folder.join(&file.path);
    fs::write(&path, zip)?;
    assert!(cx.roots.read_text(&file).is_err());
    let target = ToolTarget::Reveal(file.clone());
    let plan = tools::plan(&cx, target.clone(), cx.scope())?;
    let sha = Revision::of(zip);
    assert_eq!(plan.scope().revisions, [(file, sha)]);
    assert_eq!(plan.target().allowed_adapters(), &[OpenAdapter::System]);
    let launch = plan.bind(&OpenApp::System)?;
    assert_eq!(
        launch.label(),
        rd_core::tr!("Show in folder", "在文件夹中显示")
    );
    assert_eq!(launch.description().path, path);
    assert_eq!(launch.description().revision, Some(sha));
    assert!(launch.description().launch.is_none());
    plan.revalidate(&cx.roots)?;

    let id = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
    let permit = cx.gate.decide(id, Decision::Approve)?.unwrap();
    fs::write(&path, b"changed")?;
    assert!(matches!(
        launch.handoff(permit),
        Err(DeskError::Conflict(_))
    ));
    fs::rename(&path, folder.join("old.zip"))?;
    fs::write(&path, zip)?;
    assert!(matches!(
        plan.revalidate(&cx.roots),
        Err(DeskError::Conflict(_))
    ));
    cx.project_roots[0].1 = temp.path().join("另一个工程");
    assert!(tools::plan(&cx, target, cx.scope()).is_err());
    Ok(())
}

#[test]
fn project_file_passes_only_the_pinned_binary_to_the_selected_application() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-open-with-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("工程 A");
    let root = bind(&mut cx, &folder)?;
    let file = FileRef {
        root,
        path: RelPath::new("扫描 & #1.CUSTOM")?,
    };
    let path = folder.join(&file.path);
    let bytes = [0xff, 0, 1];
    fs::write(&path, bytes)?;
    let plan = tools::plan(&cx, ToolTarget::ProjectFile(file.clone()), cx.scope())?;
    assert_eq!(
        plan.scope().revisions,
        [(file.clone(), Revision::of(&bytes))]
    );
    assert!(plan.bind(&OpenApp::System).is_err());
    let exe = temp.path().join("数据查看器 甲.exe");
    fs::write(&exe, b"not launched")?;
    let application = OpenApp::Program {
        exe: exe.clone(),
        adapter: OpenAdapter::File,
    };
    let bound = plan.bind(&application)?;
    let launch = bound.description().launch.as_ref().unwrap();
    assert_eq!(launch.exe, exe);
    assert_eq!(launch.args, [path.to_str().unwrap()]);
    assert_eq!(bound.description().path, path);
    let folder_app = OpenApp::Program {
        exe: exe.clone(),
        adapter: OpenAdapter::Folder,
    };
    assert!(plan.bind(&folder_app).is_err());
    let project = tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope())?;
    assert!(project.bind(&application).is_err());
    assert_eq!(
        project
            .bind(&folder_app)?
            .description()
            .launch
            .as_ref()
            .unwrap()
            .args,
        [folder.to_str().unwrap()]
    );
    let reveal = tools::plan(&cx, ToolTarget::Reveal(file.clone()), cx.scope())?;
    assert!(reveal.bind(&application).is_err());
    let id = cx.gate.stage(plan.scope().clone(), bound.effect().clone());
    let permit = cx.gate.decide(id, Decision::Approve)?.unwrap();
    fs::rename(&path, folder.join("old.custom"))?;
    fs::write(&path, bytes)?;
    assert!(matches!(bound.handoff(permit), Err(DeskError::Conflict(_))));
    assert_eq!(fs::read(&path)?, bytes);

    let script = FileRef {
        root,
        path: RelPath::new("分析脚本.Py")?,
    };
    fs::write(folder.join(&script.path), "text")?;
    let script_plan = tools::plan(&cx, ToolTarget::ProjectFile(script), cx.scope())?;
    assert!(script_plan.bind(&OpenApp::System).is_err());
    for name in ["cmd.exe", "python.exe", "explorer.exe", "script.cmd"] {
        let exe = temp.path().join(name);
        fs::write(&exe, b"not launched")?;
        assert!(
            script_plan
                .bind(&OpenApp::Program {
                    exe,
                    adapter: OpenAdapter::File
                })
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn explorer_selection_permission_cannot_activate_a_file_association() -> Result<()> {
    let temp = tempfile::Builder::new()
        .prefix("rd-open-effect-")
        .tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("linked");
    let root = bind(&mut cx, &folder)?;
    let file = FileRef {
        root,
        path: RelPath::new("same.txt")?,
    };
    let path = folder.join(&file.path);
    fs::write(&path, b"same revision")?;
    let scope = cx.scope();
    let reveal = tools::plan(&cx, ToolTarget::Reveal(file.clone()), scope.clone())?;
    let open = tools::plan(&cx, ToolTarget::ProjectFile(file), scope)?;
    assert_eq!(reveal.scope(), open.scope());
    let selection = reveal.bind(&OpenApp::System)?;
    let association = open.bind(&OpenApp::System)?;
    assert_eq!(selection.description().path, association.description().path);
    assert_eq!(
        selection.description().revision,
        association.description().revision
    );
    assert_ne!(selection.effect(), association.effect());
    assert_eq!(selection.description().association, None);
    assert_eq!(
        association.description().association.as_deref(),
        Some(".txt")
    );

    // Offline before either negative call: a regression cannot invoke a real Windows handler.
    fs::rename(path, folder.join("offline.txt"))?;
    let id = cx
        .gate
        .stage(open.scope().clone(), selection.effect().clone());
    assert!(matches!(
        association.handoff(cx.gate.decide(id, Decision::Approve)?.unwrap()),
        Err(DeskError::Denied(_))
    ));
    let association = open.bind(&OpenApp::System)?;
    let mut other = association.effect().clone();
    let rd_core::Effect::Open(description) = &mut other else {
        panic!("expected open")
    };
    description.association = Some(".md".into());
    let id = cx.gate.stage(open.scope().clone(), other);
    assert!(matches!(
        association.handoff(cx.gate.decide(id, Decision::Approve)?.unwrap()),
        Err(DeskError::Denied(_))
    ));
    Ok(())
}

#[test]
fn changing_the_application_retires_the_previous_approval() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-open-with-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("项目 A");
    let root = bind(&mut cx, &folder)?;
    let plan = tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope())?;
    let client = |name: &str| -> Result<_> {
        let exe = temp.path().join(name);
        fs::write(&exe, b"not launched")?;
        plan.bind(&OpenApp::Program {
            exe,
            adapter: OpenAdapter::Folder,
        })
    };
    let first = client("First editor.exe")?;
    let old = cx.gate.stage(plan.scope().clone(), first.effect().clone());
    let second = client("Other workspace.exe")?;
    let new = cx.gate.stage(plan.scope().clone(), second.effect().clone());
    assert!(cx.gate.decide(old, Decision::Approve).is_err());
    let permit = cx.gate.decide(new, Decision::Approve)?.unwrap();
    assert!(matches!(first.handoff(permit), Err(DeskError::Denied(_))));
    assert!(cx.gate.decide(new, Decision::Approve).is_err());
    Ok(())
}

#[test]
fn native_ides_receive_only_the_selected_project_folder() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    bind(&mut cx, &temp.path().join("首个工程"))?;
    let folder = temp.path().join("指定工程 & #2");
    let root = bind(&mut cx, &folder)?;
    let plan = tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope())?;
    for (adapter, name) in [
        (OpenAdapter::VsCode, "Code.exe"),
        (OpenAdapter::PyCharm, "pycharm64.exe"),
        (OpenAdapter::Idea, "idea64.exe"),
    ] {
        let exe = temp.path().join(name);
        fs::write(&exe, b"not launched")?;
        let bound = plan.bind(&OpenApp::Program {
            exe: exe.clone(),
            adapter,
        })?;
        let launch = bound.description().launch.as_ref().unwrap();
        assert_eq!(launch.exe, exe);
        assert_eq!(launch.args, [folder.to_str().unwrap()]);
        assert!(!bound.description().new_console);
        let wrong = if adapter == OpenAdapter::Idea {
            OpenAdapter::PyCharm
        } else {
            OpenAdapter::Idea
        };
        assert!(
            plan.bind(&OpenApp::Program {
                exe,
                adapter: wrong
            })
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn explicit_neovim_uses_new_console_and_only_fixed_arguments() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("研究 #1");
    let root = bind(&mut cx, &folder)?;
    let path = folder.join("评估 & 复现.rs");
    fs::write(&path, "one\ntwo")?;
    let plan = tools::plan(
        &cx,
        ToolTarget::CodeLocation {
            file: FileRef {
                root,
                path: RelPath::new("评估 & 复现.rs")?,
            },
            lines: LineSpan { start: 2, end: 2 },
            sha: Revision::of(b"one\ntwo"),
        },
        cx.scope(),
    )?;
    let interpreter = temp.path().join("cmd.exe");
    fs::write(&interpreter, b"not launched")?;
    assert!(
        plan.bind(&OpenApp::Program {
            exe: interpreter,
            adapter: OpenAdapter::File
        })
        .is_err()
    );
    let exe = temp.path().join("nvim.exe");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/handoff_console.rs");
    let compiled = std::process::Command::new("rustc")
        .arg(source)
        .arg("--edition=2024")
        .arg("-o")
        .arg(&exe)
        .output()?;
    assert!(
        compiled.status.success(),
        "fixture compile: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let nvim = OpenApp::Program {
        exe,
        adapter: OpenAdapter::Neovim,
    };
    let launch = plan.bind(&nvim)?;
    assert!(launch.description().new_console);
    let args = &launch.description().launch.as_ref().unwrap().args;
    assert_eq!(
        &args[args.len() - 3..],
        ["+2", "--", path.to_str().unwrap()]
    );
    assert_eq!(launch.description().launch.as_ref().unwrap().timeout_s, 0);
    let rejected = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
    assert!(cx.gate.decide(rejected, Decision::Reject)?.is_none());
    let trace = temp.path().join("handoff.completed");
    assert!(!trace.exists());
    let id = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
    launch.handoff(cx.gate.decide(id, Decision::Approve)?.unwrap())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let report = loop {
        match fs::read_to_string(&trace) {
            Ok(report) => break report,
            Err(err)
                if err.kind() == std::io::ErrorKind::NotFound
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(err) => return Err(err.into()),
        }
    };
    let lines: Vec<_> = report.lines().collect();
    assert_eq!(
        lines,
        [
            "true",
            "-u",
            "NORC",
            "--cmd",
            "set nomodeline noexrc",
            "+2",
            "--",
            path.to_str().unwrap()
        ]
    );
    assert!(cx.gate.decide(id, Decision::Approve).is_err());
    let folder = tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope())?;
    assert!(
        folder
            .bind(&OpenApp::System)?
            .description()
            .launch
            .is_none()
    );
    Ok(())
}

#[test]
fn approved_pdf_binds_the_exact_path_and_revision() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let path = temp.path().join("原文 #1%.PDF");
    let bytes = b"%PDF-1.7\nsynthetic";
    fs::write(&path, bytes)?;
    let sha = Revision::of(bytes);
    let target = ToolTarget::Pdf {
        path: path.clone(),
        sha,
    };
    assert!(matches!(
        tools::plan(&cx, target.clone(), cx.scope()),
        Err(DeskError::Denied(_))
    ));
    cx.papers.push(PaperInfo {
        id: PaperId::new(),
        title: "PDF fixture".into(),
        key: "fixture".into(),
        bibtex: String::new(),
        report: None,
        pdf: Some(path.clone()),
        sha: Some(sha),
        projects: vec![cx.project_id],
    });
    assert_eq!(cx.store.put_object(&path)?, sha);
    let archived = cx.store.object_path(sha);
    let stored = tools::plan(
        &cx,
        ToolTarget::Pdf {
            path: archived.clone(),
            sha,
        },
        cx.scope(),
    )?;
    assert_eq!(stored.bind(&OpenApp::System)?.description().path, archived);
    let plan = tools::plan(&cx, target.clone(), cx.scope())?;
    let launch = plan.bind(&OpenApp::System)?;
    assert_eq!(launch.description().path, path);
    assert_eq!(launch.description().revision, Some(sha));
    assert!(launch.description().launch.is_none());
    let rejected = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
    assert!(cx.gate.decide(rejected, Decision::Reject)?.is_none());
    let id = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
    let permit = cx.gate.decide(id, Decision::Approve)?.unwrap();
    fs::write(&path, b"%PDF-1.7\nchanged")?;
    assert!(matches!(
        launch.handoff(permit),
        Err(DeskError::Conflict(_))
    ));
    assert!(cx.gate.decide(id, Decision::Approve).is_err());
    fs::rename(&path, temp.path().join("old.pdf"))?;
    fs::write(&path, bytes)?;
    assert!(matches!(
        plan.revalidate(&cx.roots),
        Err(DeskError::Conflict(_))
    ));
    let eligible = tools::plan(&cx, target, cx.scope())?;
    let viewer = temp.path().join("Viewer.exe");
    fs::write(&viewer, b"not launched")?;
    let direct = eligible.bind(&OpenApp::Program {
        exe: viewer,
        adapter: OpenAdapter::File,
    })?;
    let launch = direct.description().launch.as_ref().unwrap();
    assert_eq!(launch.args, [path.to_str().unwrap()]);
    for basename in ["fixture.lnk", "fixture.exe", "fixture.url"] {
        let path = fs::canonicalize(temp.path())?.join(basename);
        fs::write(&path, bytes)?;
        assert!(
            ToolTarget::Pdf { path, sha }
                .prepare(&cx.roots, cx.scope())
                .is_err()
        );
    }
    Ok(())
}

fn desk(base: &Path, runtime: &tokio::runtime::Runtime) -> Result<Desk> {
    Desk::new(
        Store::open(&base.join("应用数据"))?,
        runtime.handle().clone(),
    )
}

fn bind(cx: &mut Desk, folder: &Path) -> Result<RootId> {
    if !cx.has_project() {
        let project = cx.add_project("工具交接验收课题".into());
        cx.change_project(project);
    }
    fs::create_dir_all(folder)?;
    let root = RootId::new();
    cx.roots.register(root, folder, RootKind::Project)?;
    cx.project_roots.push((root, folder.to_owned()));
    Ok(root)
}

#[test]
fn opens_selected_code_location_with_chinese_path() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("实验 A #2");
    let root = bind(&mut cx, &folder)?;
    let path = folder.join("检索 & 评价.rs");
    let text = "// 摘要\r\nfn main() {\r\n}\r\n";
    fs::write(&path, text)?;
    let file = FileRef {
        root,
        path: RelPath::new("检索 & 评价.rs")?,
    };
    let sha = Revision::of(text.as_bytes());
    let location = ToolTarget::CodeLocation {
        file: file.clone(),
        lines: LineSpan { start: 2, end: 3 },
        sha,
    };
    let plan = tools::plan(&cx, location, cx.scope())?;
    assert_eq!(plan.scope().revisions, [(file, sha)]);
    assert_eq!(plan.path(), path);
    let exe = temp.path().join("Code.exe");
    fs::write(&exe, b"not launched")?;
    let vscode = OpenApp::Program {
        exe,
        adapter: OpenAdapter::VsCode,
    };
    assert_eq!(
        plan.bind(&vscode)?
            .description()
            .launch
            .as_ref()
            .unwrap()
            .args,
        ["--new-window", "--goto", &format!("{}:2", path.display())]
    );
    Ok(())
}

#[test]
fn opens_exact_note_when_vault_names_are_equal() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let mut requests = Vec::new();
    let exe = temp.path().join("Obsidian.exe");
    fs::write(&exe, b"not launched")?;
    let obsidian = OpenApp::Program {
        exe,
        adapter: OpenAdapter::Obsidian,
    };
    for parent in ["甲 #1", "乙 & 2"] {
        let vault = temp.path().join(parent).join("同名库");
        fs::create_dir_all(vault.join("论文精读"))?;
        let path = vault.join("论文精读").join("A + B %23.md");
        let text = "\u{feff}---\r\nstatus: 已精读\r\n---\r\n原稿\r\n";
        fs::write(&path, text)?;
        cx.bind_vault(&vault)?;
        let file = FileRef {
            root: cx.vault_id,
            path: RelPath::new("论文精读/A + B %23.md")?,
        };
        let mut scope = cx.scope();
        scope
            .revisions
            .push((file.clone(), Revision::of(text.as_bytes())));
        let plan = tools::plan(&cx, ToolTarget::Note(file), scope)?;
        let bound = plan.bind(&obsidian)?;
        let [uri] = bound.description().launch.as_ref().unwrap().args.as_slice() else {
            panic!("expected one URI argument")
        };
        assert!(uri.contains("A%20%2B%20B%20%2523.md"));
        if parent == "甲 #1" {
            assert!(uri.contains("%20%231"));
        }
        let url = url::Url::parse(uri).unwrap();
        assert_eq!(url.scheme(), "obsidian");
        assert_eq!(url.host_str(), Some("open"));
        assert!(url.fragment().is_none());
        assert_eq!(
            url.query_pairs().into_owned().collect::<Vec<_>>(),
            [("path".to_owned(), path.to_str().unwrap().to_owned())]
        );
        assert_eq!(fs::read(&path)?, text.as_bytes());
        requests.push(uri.clone());
    }
    assert_ne!(requests[0], requests[1]);
    Ok(())
}

#[test]
fn refuses_stale_source_and_unbound_directory() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("工程");
    let root = bind(&mut cx, &folder)?;
    let path = folder.join("src.rs");
    fs::write(&path, "one\ntwo")?;
    let location = |start, end| ToolTarget::CodeLocation {
        file: FileRef {
            root,
            path: RelPath::new("src.rs").unwrap(),
        },
        lines: LineSpan { start, end },
        sha: Revision::of(b"one\ntwo"),
    };
    for invalid in [location(0, 1), location(2, 1), location(1, 3)] {
        assert!(tools::plan(&cx, invalid, cx.scope()).is_err());
    }
    let plan = tools::plan(&cx, location(2, 2), cx.scope())?;
    fs::write(&path, "some other source")?;
    assert!(matches!(
        tools::plan(&cx, location(2, 2), cx.scope()),
        Err(DeskError::Conflict(_))
    ));
    assert!(matches!(
        plan.revalidate(&cx.roots),
        Err(DeskError::Conflict(_))
    ));
    let old = cx.scope();
    let other = cx.add_project("另一个课题".into());
    cx.change_project(other);
    assert!(tools::plan(&cx, ToolTarget::CodeProject(root), old).is_err());
    assert!(tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope()).is_err());
    cx.project_roots.push((root, folder.clone()));
    fs::rename(&folder, temp.path().join("原工程"))?;
    fs::create_dir(&folder)?;
    assert!(matches!(
        tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope()),
        Err(DeskError::Conflict(_))
    ));
    Ok(())
}

#[test]
fn unavailable_tool_does_not_trigger_fallback() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let root = bind(&mut cx, &temp.path().join("工程"))?;
    let plan = tools::plan(&cx, ToolTarget::CodeProject(root), cx.scope())?;
    let missing = temp.path().join("Code.exe");
    assert!(matches!(
        plan.bind(&OpenApp::Program {
            exe: missing,
            adapter: OpenAdapter::VsCode
        }),
        Err(DeskError::Unavailable(_))
    ));
    for name in ["cmd.exe", "code.cmd", "Obsidian.exe"] {
        let wrong = temp.path().join(name);
        fs::write(&wrong, b"not a client")?;
        assert!(matches!(
            plan.bind(&OpenApp::Program {
                exe: wrong,
                adapter: OpenAdapter::VsCode
            }),
            Err(DeskError::Denied(_))
        ));
    }
    let inside = temp.path().join("工程").join("Code.exe");
    fs::write(&inside, b"project-controlled client")?;
    assert!(
        plan.bind(&OpenApp::Program {
            exe: inside,
            adapter: OpenAdapter::VsCode
        })
        .is_err()
    );
    Ok(())
}

#[test]
fn refuses_aliases_private_sources_and_workspace_redirects() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("工程");
    let root = bind(&mut cx, &folder)?;
    let outside = temp.path().join("外部源码.rs");
    fs::write(&outside, "text")?;
    fs::hard_link(&outside, folder.join("alias.rs"))?;
    for name in [
        "credentials.json",
        "another.code-workspace",
        "alias.rs",
        "redirect.lnk",
        "remote.url",
        "program.exe",
        "readme.md.cmd",
        "fake\u{202e}txt.rs",
        "trick. txt",
    ] {
        if name != "alias.rs" {
            fs::write(folder.join(name), "text")?;
        }
        let target = ToolTarget::CodeLocation {
            file: FileRef {
                root,
                path: RelPath::new(name)?,
            },
            lines: LineSpan { start: 1, end: 1 },
            sha: Revision::of(b"text"),
        };
        let reveal = ToolTarget::Reveal(target.file().unwrap().clone());
        assert!(tools::plan(&cx, target, cx.scope()).is_err(), "{name}");
        assert!(tools::plan(&cx, reveal, cx.scope()).is_err(), "{name}");
    }
    Ok(())
}

#[test]
fn approval_rechecks_the_original_file_and_cannot_be_reused() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let folder = temp.path().join("工程");
    let root = bind(&mut cx, &folder)?;
    let file = FileRef {
        root,
        path: RelPath::new("evaluate.rs")?,
    };
    fs::write(folder.join(&file.path), b"old")?;
    let target = ToolTarget::CodeLocation {
        file: file.clone(),
        lines: LineSpan { start: 1, end: 1 },
        sha: Revision::of(b"old"),
    };
    let plan = tools::plan(&cx, target, cx.scope())?;
    // Only negative authorization paths are exercised. No runnable fixture or external editor.
    let program = temp.path().join("Code.exe");
    fs::write(&program, b"not an executable")?;
    let client = plan.bind(&OpenApp::Program {
        exe: program,
        adapter: OpenAdapter::VsCode,
    })?;
    let rejected = cx.gate.stage(plan.scope().clone(), client.effect().clone());
    assert!(cx.gate.decide(rejected, Decision::Reject)?.is_none());
    assert!(cx.gate.decide(rejected, Decision::Approve).is_err());
    let id = cx.gate.stage(plan.scope().clone(), client.effect().clone());
    let permit = cx.gate.decide(id, Decision::Approve)?.unwrap();
    fs::write(folder.join(&file.path), b"new")?;
    assert!(matches!(
        client.handoff(permit),
        Err(DeskError::Conflict(_))
    ));
    assert!(cx.gate.decide(id, Decision::Approve).is_err());
    assert_eq!(fs::read(folder.join(&file.path))?, b"new");
    Ok(())
}

#[test]
fn note_needs_its_own_revision_and_an_authorized_markdown_path() -> Result<()> {
    let temp = tempfile::Builder::new().prefix("rd-handoff-").tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let mut cx = desk(temp.path(), &runtime)?;
    let vault = temp.path().join("知识库");
    fs::create_dir_all(vault.join("论文写作"))?;
    cx.bind_vault(&vault)?;
    let project = cx.add_project("稿件验收".into());
    cx.change_project(project);
    let note = |path| FileRef {
        root: cx.vault_id,
        path: RelPath::new(path).unwrap(),
    };
    let chapter = note("论文写作/章节.md");
    fs::write(vault.join(&chapter.path), "正文")?;
    let sha = Revision::of("正文".as_bytes());
    let target = ToolTarget::Note(chapter.clone());
    assert!(tools::plan(&cx, target.clone(), cx.scope()).is_err());
    let mut scope = cx.scope();
    scope.revisions.push((chapter.clone(), sha));
    for file in [
        note("论文写作/章节.tex"),
        note("索引.md"),
        note("论文写作/另一章.md"),
    ] {
        fs::write(vault.join(&file.path), "正文")?;
        assert!(tools::plan(&cx, ToolTarget::Note(file.clone()), scope.clone()).is_err());
        if !file.path.to_string().contains("另一章") {
            let mut own = cx.scope();
            own.revisions.push((file.clone(), sha));
            assert!(tools::plan(&cx, ToolTarget::Note(file), own).is_err());
        }
    }
    let plan = tools::plan(&cx, target, scope)?;
    fs::write(vault.join(&chapter.path), "外部已更新")?;
    assert!(matches!(
        plan.revalidate(&cx.roots),
        Err(DeskError::Conflict(_))
    ));
    Ok(())
}
