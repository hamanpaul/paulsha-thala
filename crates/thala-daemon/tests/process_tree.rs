#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
fn runtime_record(
    pid: u32,
    process_start_time: u64,
    nonce: &str,
) -> thala_domain::job::RuntimeRecord {
    thala_domain::job::RuntimeRecord {
        format_version: 1,
        job: thala_domain::job::JobRef {
            job: thala_domain::ids::JobId::from("job-process-tree-auth"),
            attempt: 1,
        },
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: "instance-process-tree-auth".into(),
            pid: u64::from(pid),
            process_start_time,
            process_group_id: u64::from(pid),
            nonce: nonce.into(),
        },
        resolved_agent_model: thala_domain::authorization::AgentModel::local_gate(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup {
            pgid: u64::from(pid),
        },
        isolation: thala_domain::job::JobIsolation::SameUidOptIn,
        launched_unix: 0,
    }
}

#[cfg(unix)]
#[test]
fn linux_s11_2_process_group_kill_reaches_grandchildren() {
    let nonce = format!("tree-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "trap '' TERM; sleep 30 & wait",
            "job-wrapper",
            "--launch",
            "fake",
            &nonce_argument,
        ],
    )
    .unwrap();
    let pid = child.id();
    let runtime = thala_domain::job::RuntimeRecord {
        format_version: 1,
        job: thala_domain::job::JobRef {
            job: thala_domain::ids::JobId::from("job-process-tree"),
            attempt: 1,
        },
        envelope: thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: "instance-process-tree".into(),
            pid: u64::from(pid),
            process_start_time: thala_daemon::platform::unix::process_start_time(pid).unwrap(),
            process_group_id: u64::from(pid),
            nonce,
        },
        resolved_agent_model: thala_domain::authorization::AgentModel::local_gate(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup {
            pgid: u64::from(pid),
        },
        isolation: thala_domain::job::JobIsolation::SameUidOptIn,
        launched_unix: 0,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() < 1
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() >= 1);
    let facts = thala_daemon::platform::ProcessTreePort::probe(
        &thala_daemon::platform::unix::process_tree_port(),
        &runtime,
    );
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Alive
    );
    assert!(facts.tree_member_count.is_some_and(|count| count > 0));
    thala_daemon::platform::ProcessTreePort::kill_tree(
        &thala_daemon::platform::unix::process_tree_port(),
        &runtime,
        1,
    )
    .unwrap();
    let _ = child.wait().unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linux_s11_2_kill_by_nonce_uses_authenticated_wrapper_tree() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        std::collections::BTreeMap::new(),
        None,
    );
    launch.nonce = format!("nonce-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={}", launch.nonce);
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "sleep 30 & wait",
            "job-wrapper",
            "--launch",
            "unused",
            "--config",
            "unused",
            &nonce_argument,
        ],
    )
    .unwrap();
    let pid = child.id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() < 1
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    thala_daemon::platform::ProcessTreePort::kill_by_nonce(
        &thala_daemon::platform::unix::process_tree_port(),
        &launch,
        1,
    )
    .unwrap();
    let _ = child.wait().unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linux_c8_pid_reuse_start_time_mismatch_port_refuses_to_signal_process() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let start_time = thala_daemon::platform::unix::process_start_time(pid).unwrap();
    let runtime = runtime_record(pid, start_time + 1, "different-nonce");
    let port = thala_daemon::platform::unix::process_tree_port();
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime);
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::ForeignProcess
    );
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port, &runtime, 1).is_err());
    assert!(
        child.try_wait().unwrap().is_none(),
        "foreign process was killed"
    );
    child.kill().unwrap();
    let _ = child.wait().unwrap();
}

#[cfg(unix)]
#[test]
fn linux_c8_nonce_mismatch_port_refuses_to_signal_session_leader() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session("sleep", &["30"]).unwrap();
    let pid = child.id();
    let start_time = thala_daemon::platform::unix::process_start_time(pid).unwrap();
    let runtime = runtime_record(pid, start_time, "wrong-nonce");
    let port = thala_daemon::platform::unix::process_tree_port();
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime);
    assert_eq!(facts.leader_start_time_matches, Some(true));
    assert_eq!(facts.nonce_matches, Some(false));
    assert_eq!(facts.tree_member_count, Some(0));
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::ForeignProcess
    );
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port, &runtime, 1).is_err());
    assert!(
        child.try_wait().unwrap().is_none(),
        "nonce-mismatched process was killed"
    );
    child.kill().unwrap();
    let _ = child.wait().unwrap();
}

#[cfg(unix)]
#[test]
fn linux_c8_reused_leader_with_old_tree_port_stays_alive_and_is_never_signalled() {
    let nonce = format!("tree-remains-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "trap '' TERM; sleep 30 & wait",
            "job-wrapper",
            "--launch",
            "fixture",
            &nonce_argument,
        ],
    )
    .unwrap();
    let pid = child.id();
    let start_time = thala_daemon::platform::unix::process_start_time(pid).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() == 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let runtime = runtime_record(pid, start_time + 1, &nonce);
    let port = thala_daemon::platform::unix::process_tree_port();
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime);
    assert_eq!(facts.leader_start_time_matches, Some(false));
    assert!(facts.tree_member_count.is_some_and(|count| count > 0));
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Alive
    );
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port, &runtime, 1).is_err());
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() > 0);
    thala_daemon::platform::unix::kill_test_session(pid, 1).unwrap();
    let _ = child.wait().unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "python3 -c 'import os,time; os.setpgid(0, 0); time.sleep(30)' & wait",
            "--thala-nonce=test-nonce",
        ],
    )
    .unwrap();
    let pid = child.id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() < 1
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() >= 1);
    thala_daemon::platform::unix::kill_session(pid, "test-nonce", 1).unwrap();
    let _ = child.wait().unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linux_s11_2_wrapper_reaper_waits_then_kills_setsid_stragglers() {
    for (label, script) in [
        ("session", "sleep 30 & wait"),
        (
            "setsid",
            "python3 -c 'import os,time; os.setsid(); time.sleep(30)' & wait",
        ),
        (
            "term-ignored",
            "python3 -c 'import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(30)' & wait",
        ),
    ] {
        let nonce = format!("reaper-{label}-{}", std::process::id());
        let nonce_argument = format!("--thala-nonce={nonce}");
        let mut child = thala_daemon::platform::unix::spawn_in_new_session(
            "sh",
            &[
                "-c",
                script,
                "job-wrapper",
                "--launch",
                "fixture-launch.json",
                "--config",
                "fixture-daemon.json",
                &nonce_argument,
            ],
        )
        .unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while thala_daemon::platform::unix::session_member_count(pid).unwrap() == 0
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() > 0);
        let killed = thala_daemon::platform::unix::reap_test_wrapper_stragglers(
            pid, &nonce, 1,
        );
        if let Err(error) = killed {
            let _ = thala_daemon::platform::unix::kill_test_session(pid, 1);
            let _ = child.wait();
            panic!("wrapper reaper failed for {label}: {error}");
        }
        assert_eq!(killed.unwrap(), 1, "{label}");
        let _ = child.wait().unwrap();
        assert_eq!(
            thala_daemon::platform::unix::session_member_count(pid).unwrap(),
            0,
            "{label}"
        );
    }
}

#[cfg(unix)]
#[test]
fn ci_pty_daemon_child_spawns_detached_job() {
    let (Some(ready), Some(marker)) = (
        std::env::var_os("THALA_PTY_CHILD_READY"),
        std::env::var_os("THALA_PTY_JOB_MARKER"),
    ) else {
        return;
    };
    let marker = marker.to_string_lossy().into_owned();
    let mut command = std::process::Command::new("sh");
    command.args([
        "-c",
        "sleep 1; printf alive > \"$1\"",
        "job-wrapper",
        &marker,
    ]);
    thala_daemon::platform::unix::install_session_leader(&mut command);
    let mut child = command.spawn().unwrap();
    std::fs::write(ready, child.id().to_string()).unwrap();
    let _ = child.wait();
}

#[cfg(unix)]
#[test]
fn linux_s11_2_daemon_pty_death_does_not_hup_detached_job() {
    let runtime = common::TestRuntime::new().unwrap();
    let ready = runtime.root.path().join("pty-child.ready");
    let marker = runtime.root.path().join("pty-job-finished");
    let executable = std::env::current_exe().unwrap();
    let script = common::find_executable("script").expect("script is available on Linux CI");
    let shell_quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let test_command = format!(
        "{} --exact ci_pty_daemon_child_spawns_detached_job --nocapture",
        shell_quote(&executable.to_string_lossy())
    );
    let mut daemon = std::process::Command::new(script)
        .args(["-qec", &test_command, "/dev/null"])
        .env_clear()
        .env("THALA_PTY_CHILD_READY", &ready)
        .env("THALA_PTY_JOB_MARKER", &marker)
        .env("HOME", &runtime.paths.credential_source_home)
        .env("USERPROFILE", &runtime.paths.credential_source_home)
        .env("PATH", "/usr/bin:/bin")
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ready.is_file() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ready.is_file(), "pty daemon did not spawn the detached job");
    daemon.kill().unwrap();
    let _ = daemon.wait();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !marker.is_file() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        marker.is_file(),
        "pty death delivered a hangup to the detached job"
    );
}

#[cfg(unix)]
#[test]
fn c8_harvest_never_while_tree_alive() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "sleep 30 & child=$!; exit 0",
            "--thala-nonce=test-nonce",
        ],
    )
    .unwrap();
    let pid = child.id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() == 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let count = thala_daemon::platform::unix::session_member_count(pid).unwrap();
    assert!(count > 0);
    let outcome = thala_domain::job::inspect_outcome(&thala_domain::job::ProcessFacts {
        readable: true,
        leader_present: false,
        leader_start_time_matches: None,
        nonce_matches: None,
        tree_member_count: Some(count as u32),
    });
    assert_eq!(outcome, thala_domain::job::InspectOutcome::Alive);
    // The launcher has exited, so product cancellation correctly keeps the
    // unprovable leader for doctor; reap this isolated test process group.
    thala_daemon::platform::unix::kill_test_session(pid, 1).unwrap();
    let _ = child.wait();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(windows)]
#[test]
fn windows_s11_2_job_object_name_reopens_and_rejects_collision() {
    let name = format!("Local\\thala-test-{}", std::process::id());
    let job = thala_daemon::platform::windows_job::create_named_job_object(&name).unwrap();
    thala_daemon::platform::windows_job::make_job_object_handle_inheritable(&job).unwrap();
    assert_eq!(
        thala_daemon::platform::windows_job::active_processes(&job).unwrap(),
        0
    );
    assert_eq!(
        thala_daemon::platform::windows_job::create_named_job_object(&name)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let reopened = thala_daemon::platform::windows_job::open_named_job_object(&name).unwrap();
    thala_daemon::platform::windows_job::terminate_job_object(&reopened, 1).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_s11_2_job_object_contains_assigned_process() {
    let name = format!("Local\\thala-test-tree-{}", std::process::id());
    let job = thala_daemon::platform::windows_job::create_named_job_object(&name).unwrap();
    thala_daemon::platform::windows_job::assign_current_process(&job).unwrap();
    assert!(
        thala_daemon::platform::windows_job::process_id_is_in_job(std::process::id(), &job)
            .unwrap()
    );
    assert!(thala_daemon::platform::windows_job::active_processes(&job).unwrap() > 0);
}

#[cfg(windows)]
#[test]
fn windows_s11_2_terminate_job_object_clears_child_tree() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let name = format!("Local\\thala-test-descendants-{}", std::process::id());
    let job = thala_daemon::platform::windows_job::create_named_job_object(&name).unwrap();
    let pid_file = runtime.root.path().join("job-child.pid");
    let mut environment = common::runtime_shell_environment(&runtime);
    environment.insert(
        "THALA_CHILD_PID_FILE".into(),
        pid_file.to_string_lossy().into_owned(),
    );
    let script = "$ErrorActionPreference='Stop'; Start-Sleep -Milliseconds 500; $child=Start-Process -FilePath $env:COMSPEC -ArgumentList '/c','ping -t 127.0.0.1' -PassThru; Set-Content -NoNewline -Path $env:THALA_CHILD_PID_FILE -Value $child.Id; Start-Sleep -Seconds 30";
    let mut child = std::process::Command::new(&config.powershell_bin)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .env_clear()
        .envs(&environment)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    thala_daemon::platform::windows_job::assign_process_id(child.id(), &job).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !pid_file.is_file() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(pid_file.is_file(), "PowerShell did not start its child");
    let grandchild: u32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    let members = thala_daemon::platform::windows_job::process_ids(&job).unwrap();
    assert!(members.contains(&child.id()));
    assert!(members.contains(&grandchild));
    assert!(members.len() >= 2);

    thala_daemon::platform::windows_job::terminate_job_object(&job, 1).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while thala_daemon::platform::windows_job::active_processes(&job).unwrap() != 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        thala_daemon::platform::windows_job::active_processes(&job).unwrap(),
        0,
        "TerminateJobObject left a child in the process tree"
    );
    let _ = child.wait();
}
