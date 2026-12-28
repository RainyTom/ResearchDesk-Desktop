use super::*;
use crate::{agents::Program, Gate, RootKind};
use rd_core::{Decision, ProjectId, RootId, WorkspaceId};
use std::time::{Duration, Instant};

fn project() -> (tempfile::TempDir, Roots, Scope, RootId) {
    let dir = tempfile::Builder::new()
        .prefix("rd-终端 ")
        .tempdir()
        .unwrap();
    let mut roots = Roots::default();
    let id = RootId::new();
    roots.register(id, dir.path(), RootKind::Project).unwrap();
    (
        dir,
        roots,
        Scope::new(WorkspaceId::new(), ProjectId::new()),
        id,
    )
}

fn approve(gate: &Gate, scope: Scope, effect: &Effect) -> Permit {
    let id = gate.stage(scope, effect.clone());
    gate.decide(id, Decision::Approve).unwrap().unwrap()
}

#[test]
fn refuses_other_task_registry_and_replaced_directory() {
    let (dir, roots, scope, _) = project();
    let gate = Gate::with_roots(roots.clone());
    let prepare =
        || TerminalPlan::prepare_checked(&roots, scope.clone(), dir.path(), None).unwrap();
    let plan = prepare();
    let wrong = Scope::new(scope.workspace_id, scope.project_id);
    let permit = approve(&gate, wrong, plan.effect());
    assert!(matches!(
        plan.launch(permit, 24, 80, Arc::new(|| {})),
        Err(DeskError::Denied(_))
    ));

    let plan = prepare();
    let other_gate = Gate::with_roots(Roots::default());
    let permit = approve(&other_gate, scope.clone(), plan.effect());
    assert!(matches!(
        plan.launch(permit, 24, 80, Arc::new(|| {})),
        Err(DeskError::Denied(_))
    ));

    let plan = prepare();
    let permit = approve(&gate, scope, plan.effect());
    let moved = tempfile::Builder::new()
        .prefix("rd-moved-")
        .tempdir()
        .unwrap();
    std::fs::rename(dir.path(), moved.path().join("original")).unwrap();
    std::fs::create_dir(dir.path()).unwrap();
    assert!(matches!(
        plan.launch(permit, 24, 80, Arc::new(|| {})),
        Err(DeskError::Conflict(_))
    ));
}

#[test]
fn checkout_must_still_be_the_registered_directory_before_review() {
    let (dir, roots, scope, checkout) = project();
    let moved = tempfile::Builder::new()
        .prefix("rd-moved-")
        .tempdir()
        .unwrap();
    assert!(
        TerminalPlan::prepare_checked(&roots, scope.clone(), moved.path(), Some(checkout)).is_err()
    );
    std::fs::rename(dir.path(), moved.path().join("old")).unwrap();
    std::fs::create_dir(dir.path()).unwrap();
    assert!(matches!(
        TerminalPlan::prepare_checked(&roots, scope, dir.path(), Some(checkout)),
        Err(DeskError::Conflict(_))
    ));
}

fn wait_for(terminal: &mut Terminal, expected: &str, timeout: Duration) -> Option<u32> {
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "terminal timed out waiting for {expected:?}"
        );
        match terminal.try_recv() {
            Some(Output::Data(data)) => {
                bytes.extend_from_slice(&data);
                if !expected.is_empty() && String::from_utf8_lossy(&bytes).contains(expected) {
                    return None;
                }
            }
            Some(Output::Failed(reason)) => panic!("terminal failed: {reason}"),
            Some(Output::Exited(code)) => {
                assert!(expected.is_empty(), "exit {code} before {expected:?}");
                return Some(code);
            }
            None => std::thread::park_timeout(remaining),
        }
    }
}

#[test]
fn powershell_starts_in_the_reviewed_folder_and_returns_its_exit_code() {
    let (dir, roots, scope, checkout) = project();
    let gate = Gate::with_roots(roots.clone());
    let plan = TerminalPlan::prepare_powershell(&roots, scope.clone(), dir.path(), Some(checkout))
        .unwrap();
    let Effect::Run(launch) = plan.effect() else {
        panic!("expected terminal launch");
    };
    assert!(launch
        .exe
        .ends_with(r"WindowsPowerShell\v1.0\powershell.exe"));
    assert_eq!(launch.args, ["-NoLogo", "-NoProfile"]);
    assert_eq!(
        Path::new(&launch.env["COMSPEC"]),
        native::system_shell().unwrap()
    );
    std::fs::write(dir.path().join("proof.txt"), "rd-powershell-cwd-ok").unwrap();
    let permit = approve(&gate, scope, plan.effect());
    let owner = std::thread::current();
    let mut terminal = plan
        .launch(permit, 24, 120, Arc::new(move || owner.unpark()))
        .unwrap();
    wait_for(&mut terminal, "PS ", Duration::from_secs(10));
    terminal
        .write(b"Get-Content -LiteralPath .\\proof.txt\r".to_vec())
        .unwrap();
    wait_for(
        &mut terminal,
        "rd-powershell-cwd-ok",
        Duration::from_secs(10),
    );
    terminal.write(b"exit 23\r".to_vec()).unwrap();
    assert_eq!(
        wait_for(&mut terminal, "", Duration::from_secs(5)),
        Some(23)
    );
}

fn fixture(kind: Harness, program: Program) -> Installation {
    Installation {
        kind,
        program,
        models: Vec::new(),
        default_model: None,
        config: None,
        profile: Default::default(),
        environment: Vec::new(),
    }
}

fn argv(launch: &Launch) -> Vec<String> {
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};
    let line = native::command_line(launch);
    assert_eq!(line.last(), Some(&0));
    let mut count = 0;
    // SAFETY: the command line is NUL-terminated. The returned block contains count
    // pointers to NUL-terminated arguments, copied before freeing the block once.
    unsafe {
        let result = CommandLineToArgvW(line.as_ptr(), &mut count);
        assert!(!result.is_null());
        let mut args = Vec::new();
        for &arg in std::slice::from_raw_parts(result, count as usize) {
            let mut n = 0;
            while *arg.add(n) != 0 {
                n += 1;
            }
            args.push(String::from_utf16_lossy(std::slice::from_raw_parts(arg, n)));
        }
        LocalFree(result.cast());
        args
    }
}

#[test]
fn windows_argv_preserves_empty_arguments_quotes_and_final_backslashes() {
    let launch = Launch {
        exe: r"C:\Program Files\test.exe".into(),
        args: vec![String::new(), r"C:\研究 目录\".into(), r#"a\"b"#.into()],
        cwd: r"C:\test".into(),
        env: Default::default(),
        timeout_s: 0,
    };
    assert_eq!(
        argv(&launch),
        [
            r"C:\Program Files\test.exe",
            "",
            r"C:\研究 目录\",
            r#"a\"b"#
        ]
    );
}

#[test]
fn native_harness_has_no_initial_input_and_web_handoff_is_refused() {
    let (dir, roots, scope, checkout) = project();
    let tools = tempfile::Builder::new()
        .prefix("rd-tools 测试 ")
        .tempdir()
        .unwrap();
    let mut item = fixture(
        Harness::Antigravity,
        Program {
            exe: tools.path().join("agy.exe"),
            script: None,
        },
    );
    std::fs::write(&item.program.exe, b"original").unwrap();
    let plan =
        TerminalPlan::prepare_harness(&roots, scope.clone(), dir.path(), Some(checkout), &item)
            .unwrap();
    assert_eq!(plan.harness(), Some(&item));
    let Effect::Run(launch) = plan.effect() else {
        panic!("expected terminal launch");
    };
    assert_eq!(argv(launch), [item.program.exe.to_str().unwrap()]);
    let gate = Gate::with_roots(roots.clone());
    let permit = approve(&gate, scope.clone(), plan.effect());
    std::fs::write(&item.program.exe, b"replaced").unwrap();
    assert!(matches!(
        plan.launch(permit, 24, 80, Arc::new(|| {})),
        Err(DeskError::Conflict(_))
    ));

    item.profile
        .insert("NODE_OPTIONS".into(), "--require=evil.js".into());
    assert!(TerminalPlan::prepare_harness(&roots, scope.clone(), dir.path(), None, &item).is_err());
    item.profile.clear();
    item.kind = Harness::Dsh;
    item.program.exe = tools.path().join("dsh.exe");
    std::fs::write(&item.program.exe, b"web only").unwrap();
    assert!(TerminalPlan::prepare_harness(&roots, scope, dir.path(), None, &item).is_err());
}

#[test]
fn profile_paths_reject_case_aliases_in_either_direction_but_not_sibling_prefixes() {
    let mut item = fixture(
        Harness::OpenCode,
        Program {
            exe: r"C:\Tools\opencode.exe".into(),
            script: None,
        },
    );
    item.profile
        .insert("OPENCODE_CONFIG".into(), r"C:\App\opencode.json".into());
    item.profile
        .insert("XDG_STATE_HOME".into(), r"C:\DATA\State".into());
    for cwd in [r"C:\app", r"C:\Data\state", r"C:\data\STATE\work"] {
        assert!(matches!(
            check_profile_location(&item, Path::new(cwd)),
            Err(DeskError::Denied(_))
        ));
    }
    check_profile_location(&item, Path::new(r"C:\Data\StateLab")).unwrap();
}

#[test]
fn npm_entry_is_one_literal_argument_and_changed_script_blocks_launch() {
    // Isolate the profile override without mutating the parallel test runner's environment.
    if std::env::var_os("RD_TERMINAL_TEST_HOME").is_none() {
        let home = tempfile::Builder::new()
            .prefix("rd-profile ")
            .tempdir()
            .unwrap();
        let profile = home.path().join("Account");
        std::fs::create_dir_all(profile.join("work")).unwrap();
        let profile = crate::validate_local_dir(&profile).unwrap();
        let name =
            "terminal::tests::npm_entry_is_one_literal_argument_and_changed_script_blocks_launch";
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env_clear()
            .envs(native::environment(&native::system_shell().unwrap()))
            .env("RD_TERMINAL_TEST_HOME", &profile)
            .env("CODEX_HOME", &profile)
            .env("OPENAI_API_KEY", "must-not-be-inherited")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains(name),
            "{output:?}"
        );
        return;
    }
    let (dir, roots, scope, checkout) = project();
    let tools = tempfile::Builder::new()
        .prefix("rd-npm 中文 & ")
        .tempdir()
        .unwrap();
    let entry = tools
        .path()
        .join(r"node_modules\@openai\codex\bin\codex.js");
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(&entry, b"original").unwrap();
    let mut item = fixture(
        Harness::Codex,
        Program {
            exe: tools.path().join("node.exe"),
            script: Some(entry.clone()),
        },
    );
    std::fs::write(&item.program.exe, b"runtime").unwrap();
    let home = std::env::var("RD_TERMINAL_TEST_HOME").unwrap();
    item.profile.insert("CODEX_HOME".into(), home.clone());
    let profile = Path::new(&home);
    for cwd in [profile.parent().unwrap(), profile, &profile.join("work")] {
        assert!(matches!(
            TerminalPlan::prepare_harness(&roots, scope.clone(), cwd, None, &item),
            Err(DeskError::Denied(_))
        ));
    }
    let plan =
        TerminalPlan::prepare_harness(&roots, scope.clone(), dir.path(), Some(checkout), &item)
            .unwrap();
    let Effect::Run(launch) = plan.effect() else {
        panic!("expected terminal launch");
    };
    assert_eq!(launch.env["CODEX_HOME"], home);
    assert!(!launch.env.contains_key("OPENAI_API_KEY"));
    assert_eq!(
        argv(launch),
        [item.program.exe.to_str().unwrap(), entry.to_str().unwrap()]
    );
    let gate = Gate::with_roots(roots);
    let permit = approve(&gate, scope, plan.effect());
    std::fs::write(&entry, b"modified").unwrap();
    assert!(matches!(
        plan.launch(permit, 24, 80, Arc::new(|| {})),
        Err(DeskError::Conflict(_))
    ));
}

#[test]
fn interactive_cwd_resize_interrupt_and_nonzero_exit() {
    let (dir, roots, scope, checkout) = project();
    let proof = uuid::Uuid::new_v4().to_string();
    std::fs::write(dir.path().join("proof.txt"), format!("{proof}\r\n")).unwrap();
    let gate = Gate::with_roots(roots.clone());
    let plan =
        TerminalPlan::prepare_checked(&roots, scope.clone(), dir.path(), Some(checkout)).unwrap();
    let permit = approve(&gate, scope, plan.effect());
    let owner = std::thread::current();
    let mut terminal = plan
        .launch(permit, 24, 100, Arc::new(move || owner.unpark()))
        .unwrap();
    terminal.write(b"type proof.txt\r".to_vec()).unwrap();
    wait_for(&mut terminal, &proof, Duration::from_secs(5));

    terminal.resize(36, 137).unwrap();
    // The computed width cannot be in the echoed command. The bounded child would keep
    // the shell busy past the deadline unless Ctrl+C really reaches its console.
    terminal
        .write(
            concat!(
        "\"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" ",
        "-NoProfile -NoLogo -NonInteractive -Command ",
        "\"[Console]::WriteLine('rd-width=' + [Console]::WindowWidth); Start-Sleep -Seconds 20\"\r"
    )
            .as_bytes()
            .to_vec(),
        )
        .unwrap();
    wait_for(&mut terminal, "rd-width=137", Duration::from_secs(8));
    terminal.write(vec![3]).unwrap();
    wait_for(&mut terminal, ">", Duration::from_secs(5));
    terminal.write(b"exit 19\r".to_vec()).unwrap();
    assert_eq!(
        wait_for(&mut terminal, "", Duration::from_secs(5)),
        Some(19)
    );
}

#[test]
fn stop_reports_completion_only_after_the_child_has_exited() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };

    let (dir, roots, scope, checkout) = project();
    let gate = Gate::with_roots(roots.clone());
    let plan =
        TerminalPlan::prepare_checked(&roots, scope.clone(), dir.path(), Some(checkout)).unwrap();
    let permit = approve(&gate, scope, plan.effect());
    let owner = std::thread::current();
    let mut terminal = plan
        .launch(permit, 24, 100, Arc::new(move || owner.unpark()))
        .unwrap();
    let command = concat!(
        "\"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" ",
        "-NoProfile -NoLogo -NonInteractive -Command ",
        "\"[IO.File]::WriteAllText('child.pid', [string]$PID); ",
        "[Console]::WriteLine('rd-child-' + 'ready'); Start-Sleep -Seconds 20\"\r"
    );
    terminal.write(command.as_bytes().to_vec()).unwrap();
    wait_for(&mut terminal, "rd-child-ready", Duration::from_secs(8));
    let pid = std::fs::read_to_string(dir.path().join("child.pid"))
        .unwrap()
        .parse()
        .unwrap();
    // SAFETY: only request synchronization rights for the fixture's child. Own the non-null
    // handle until the last observation so PID reuse cannot make the test pass accidentally.
    let child = unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        assert!(!handle.is_null());
        OwnedHandle::from_raw_handle(handle)
    };
    // SAFETY: the process handle is valid for each zero-timeout wait.
    let status = || unsafe { WaitForSingleObject(child.as_raw_handle(), 0) };
    assert_eq!(status(), WAIT_TIMEOUT);
    terminal.stop();
    assert!(matches!(
        terminal.write(b"dir\r".to_vec()),
        Err(DeskError::Cancelled)
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "terminal did not report shutdown");
        match terminal.try_recv() {
            Some(Output::Data(_)) => (),
            Some(Output::Exited(_) | Output::Failed(_)) => break,
            None => std::thread::park_timeout(remaining),
        }
    }
    assert_eq!(status(), WAIT_OBJECT_0);
}
