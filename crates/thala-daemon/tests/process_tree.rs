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
    let child = thala_daemon::platform::unix::spawn_in_new_session(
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
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &runtime,
    );
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Alive
    );
    assert!(facts.tree_member_count.is_some_and(|count| count > 0));
    thala_daemon::platform::ProcessTreePort::kill_tree(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &runtime,
        1,
    )
    .unwrap();
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s11_2_kill_tree_reaps_setsid_descendant_after_wrapper_exits() {
    use std::process::Command;

    let ready = tempfile::tempdir().unwrap();
    let ready_file = ready.path().join("setsid-child.pid");
    let nonce = format!("setsid-descendant-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    // The inner shell publishes its PID by rename, so the ready file is either absent or complete.
    let script = "trap 'exit 0' TERM; setsid bash -c 'trap \"\" TERM; printf \"%s\\n\" \"$$\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; while :; do sleep 1; done' bash \"$1\" & wait";
    let child = thala_daemon::platform::unix::spawn_in_new_session(
        "bash",
        &[
            "--noprofile",
            "--norc",
            "-c",
            script,
            "job-wrapper",
            ready_file.to_str().unwrap(),
            "--launch",
            "fixture-launch.json",
            "--config",
            "fixture-daemon.json",
            &nonce_argument,
        ],
    )
    .unwrap();
    let wrapper_pid = child.id();
    let runtime = runtime_record(
        wrapper_pid,
        thala_daemon::platform::unix::process_start_time(wrapper_pid).unwrap(),
        &nonce,
    );
    let descendant_pid = wait_for_published_pid(&ready_file);
    let descendant_start = thala_daemon::platform::unix::process_start_time(descendant_pid)
        .expect("setsid descendant remains alive before cancellation");

    let result = thala_daemon::platform::ProcessTreePort::kill_tree(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &runtime,
        1,
    );
    let descendant_gone = !process_still_running(descendant_pid, descendant_start);
    if !descendant_gone {
        let _ = Command::new("kill")
            .args(["-KILL", &descendant_pid.to_string()])
            .status();
    }
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
    result.unwrap();
    assert!(
        descendant_gone,
        "setsid descendant {descendant_pid} survived after wrapper exit"
    );
}

/// Waits until the fixture has published its PID. Checking only for the file can observe an
/// empty file while a writer is still filling it, so the content must parse before it is used.
#[cfg(target_os = "linux")]
fn wait_for_published_pid(path: &std::path::Path) -> u32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(pid) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        {
            return pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "descendant did not publish its pid"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Reports whether the process with this PID and start time is still running. A zombie has
/// already exited and only waits to be reaped by its adopter, yet `process_start_time` still
/// reports it, so the zombie state is checked explicitly.
#[cfg(target_os = "linux")]
fn process_still_running(pid: u32, start_time: u64) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(close) = stat.rfind(')') else {
        return false;
    };
    // Fields after the command name: state, ppid, pgrp, session, ..., starttime (field 22).
    let fields: Vec<&str> = stat[close + 1..].split_ascii_whitespace().collect();
    let state = fields.first().copied().unwrap_or_default();
    let observed_start = fields.get(19).and_then(|field| field.parse::<u64>().ok());
    observed_start == Some(start_time) && !matches!(state, "Z" | "X")
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s11_2_tracked_descendant_session_change_does_not_escape_reaping() {
    use std::process::Command;

    let ready = tempfile::tempdir().unwrap();
    let ready_file = ready.path().join("tracked-descendant.pid");
    let changed_file = ready.path().join("tracked-descendant.setsid");
    let nonce = format!("tracked-setsid-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    // The PID is published with an atomic rename, so the ready file is either absent or complete.
    let child_script = "import os,signal,sys,time; ready=sys.argv[1]; changed=sys.argv[2]; parent=os.getppid(); signal.signal(signal.SIGTERM, signal.SIG_IGN); tmp=ready+'.tmp'; fd=os.open(tmp, os.O_WRONLY|os.O_CREAT|os.O_TRUNC); os.write(fd, str(os.getpid()).encode()); os.close(fd); os.replace(tmp, ready);\nwhile os.getppid()==parent: time.sleep(.005)\nos.setsid(); open(changed,'w').write(str(os.getpid()));\nwhile True: time.sleep(1)";
    // The wrapper stays alive until kill_tree's SIGTERM ends this foreground sleep, so kill_tree
    // always finds it running even when the fixture starts slowly.
    let wrapper_script = "python3 -c \"$2\" \"$1\" \"$3\" & sleep 30";
    let child = thala_daemon::platform::unix::spawn_in_new_session(
        "bash",
        &[
            "--noprofile",
            "--norc",
            "-c",
            wrapper_script,
            "job-wrapper",
            ready_file.to_str().unwrap(),
            child_script,
            changed_file.to_str().unwrap(),
            "--launch",
            "fixture-launch.json",
            "--config",
            "fixture-daemon.json",
            &nonce_argument,
        ],
    )
    .unwrap();
    let wrapper_pid = child.id();
    let runtime = runtime_record(
        wrapper_pid,
        thala_daemon::platform::unix::process_start_time(wrapper_pid).unwrap(),
        &nonce,
    );
    let descendant_pid = wait_for_published_pid(&ready_file);
    let descendant_start = thala_daemon::platform::unix::process_start_time(descendant_pid)
        .expect("descendant is alive before the wrapper exits");

    let result = thala_daemon::platform::ProcessTreePort::kill_tree(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &runtime,
        1,
    );
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
    // Waits for the session change itself, which follows the wrapper's exit within milliseconds.
    let _ = common::poll_until(std::time::Duration::from_secs(2), || changed_file.exists());
    let descendant_gone = !process_still_running(descendant_pid, descendant_start);
    if !descendant_gone {
        let _ = Command::new("kill")
            .args(["-KILL", &descendant_pid.to_string()])
            .status();
    }
    result.unwrap();
    assert!(
        changed_file.exists(),
        "descendant never changed session after its wrapper exited"
    );
    assert!(
        descendant_gone,
        "tracked descendant {descendant_pid} survived after changing session"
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
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() > 0);
    assert!(
        child.try_wait().unwrap().is_none(),
        "target ended before kill_by_nonce"
    );
    thala_daemon::platform::ProcessTreePort::kill_by_nonce(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &launch,
        1,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "kill_by_nonce left the wrapper alive"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let _ = status;
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linux_s11_2_nonce_on_non_session_leader_is_not_killed() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        std::collections::BTreeMap::new(),
        None,
    );
    let mut parent = std::process::Command::new("sh");
    parent
        .args([
            "-c",
            "sh -c 'sleep 30' child --thala-nonce=\"$NONCE\" & wait",
        ])
        .env("NONCE", &launch.nonce)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    thala_daemon::platform::unix::install_session_leader(&mut parent);
    let mut child = parent.spawn().unwrap();
    let pid = child.id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let members = loop {
        let members = thala_daemon::platform::unix::session_member_count(pid).unwrap();
        if members > 0 {
            break members;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "nonce child did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(members > 0);
    let result = thala_daemon::platform::ProcessTreePort::kill_by_nonce(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &launch,
        1,
    );
    assert!(result.is_err(), "non-session leader nonce was accepted");
    assert!(
        child.try_wait().unwrap().is_none(),
        "non-session leader was killed"
    );
    thala_daemon::platform::unix::kill_test_session(pid, 1).unwrap();
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn linux_s11_2_straggler_exiting_within_grace_is_not_killed() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"spawn_descendant_secs": 2}))
        .unwrap();
    let ready = runtime.root.path().join("short-descendant.ready");
    let mut environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    environment.push((
        "THALA_FAKE_DESCENDANT_READY".into(),
        ready.to_string_lossy().into_owned(),
    ));
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("short-straggler");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.straggler_grace_secs = 5;
    let config_path = runtime_dir.join("daemon-config.json");
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let child = common::wrapper_child_command(&launch_path, &launch, &config, &config_path)
        .unwrap()
        .spawn()
        .unwrap();
    assert!(
        common::poll_until(std::time::Duration::from_secs(5), || ready.exists()),
        "descendant did not reach its ready point; stderr={}",
        std::fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
    );
    let status = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
    assert!(status.success(), "wrapper child failed: {status}");
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(terminal.stragglers_killed, 0);
}

#[cfg(unix)]
#[test]
fn linux_s11_2_production_reaper_rejects_non_wrapper_argv() {
    const CHILD_FLAG: &str = "THALA_TEST_NON_WRAPPER_REAPER_CHILD";
    if std::env::var_os(CHILD_FLAG).is_some() {
        let runtime = common::TestRuntime::new().unwrap();
        let launch = common::launch_record(
            &runtime,
            thala_domain::job::LaunchKind::Harness,
            Vec::new(),
            std::collections::BTreeMap::new(),
            None,
        );
        let error = thala_daemon::platform::unix::reap_current_session_stragglers(&launch, 0)
            .expect_err("production reaper accepted non-wrapper argv");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        return;
    }

    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "linux_s11_2_production_reaper_rejects_non_wrapper_argv",
            "--nocapture",
        ])
        .env_clear()
        .env(CHILD_FLAG, "1")
        .env("PATH", common::minimal_system_path());
    thala_daemon::platform::unix::install_session_leader(&mut child);
    let status =
        common::wait_for_child(child.spawn().unwrap(), std::time::Duration::from_secs(10)).unwrap();
    assert!(status.success(), "non-wrapper probe child failed: {status}");
}

#[cfg(unix)]
#[test]
fn linux_s11_2_wrapper_ignoring_term_is_killed_after_grace() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        std::collections::BTreeMap::new(),
        None,
    );
    let nonce = launch.nonce.clone();
    let nonce_argument = format!("--thala-nonce={nonce}");
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "bash",
        &[
            "--noprofile",
            "--norc",
            "-c",
            "trap '' TERM; sleep 30 & wait; while :; do read -t 0.1 || :; done",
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
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() == 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() > 0);

    let result = thala_daemon::platform::ProcessTreePort::kill_by_nonce(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &launch,
        1,
    );
    if let Err(error) = result {
        let _ = thala_daemon::platform::unix::kill_test_session(pid, 1);
        let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
        panic!("kill_by_nonce failed: {error}");
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = thala_daemon::platform::unix::kill_test_session(pid, 1);
            let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
            panic!("TERM-ignoring wrapper was not killed after its grace period");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(!status.success());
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
    let port = thala_daemon::platform::unix::process_tree_port(Default::default());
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
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
}

#[cfg(unix)]
#[test]
fn linux_c8_nonce_mismatch_port_refuses_to_signal_session_leader() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session("sleep", &["30"]).unwrap();
    let pid = child.id();
    let start_time = thala_daemon::platform::unix::process_start_time(pid).unwrap();
    let runtime = runtime_record(pid, start_time, "wrong-nonce");
    let port = thala_daemon::platform::unix::process_tree_port(Default::default());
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
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
}

#[cfg(unix)]
#[test]
fn linux_c8_reused_leader_with_old_tree_port_stays_alive_and_is_never_signalled() {
    let nonce = format!("tree-remains-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    let child = thala_daemon::platform::unix::spawn_in_new_session(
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
    let port = thala_daemon::platform::unix::process_tree_port(Default::default());
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime);
    assert_eq!(facts.leader_start_time_matches, Some(false));
    assert!(facts.tree_member_count.is_some_and(|count| count > 0));
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        thala_domain::job::InspectOutcome::Alive
    );
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port, &runtime, 1).is_err());
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() > 0);
    thala_daemon::platform::unix::kill_test_process_group(pid).unwrap();
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed() {
    let nonce = format!("setpgid-child-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    let child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "python3 -c 'import os,time; os.setpgid(0, 0); time.sleep(30)' & wait",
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
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() >= 1);
    thala_daemon::platform::unix::kill_session(pid, &nonce, 1).unwrap();
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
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
        let child = thala_daemon::platform::unix::spawn_in_new_session(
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
            let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
            panic!("wrapper reaper failed for {label}: {error}");
        }
        assert_eq!(killed.unwrap(), 1, "{label}");
        let _ = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(
            thala_daemon::platform::unix::session_member_count(pid).unwrap(),
            0,
            "{label}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s11_2_kill_tree_does_not_treat_slow_wrapper_git_child_as_straggler() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason};

    for (case, reason, expected_timeout) in [
        ("timeout", CancelReason::Timeout, true),
        ("rejected", CancelReason::ClaimRejected, false),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.kill_grace_secs = 10;
        // The wrapper's git children finish slowly; kill_tree must not count them as stragglers.
        let real_git = config.toolchain_executables.get("git").unwrap().clone();
        let slow = runtime.root.path().join("slow-git");
        fs::write(
            &slow,
            format!("#!/bin/sh\nsleep 0.4\nexec '{real_git}' \"$@\"\n"),
        )
        .unwrap();
        fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
        config
            .toolchain_executables
            .insert("git".into(), slow.to_string_lossy().into_owned());
        let runtime_dir = Path::new(&runtime.paths.runtime_root).join(format!("kill-{case}"));
        let mut launch = common::gate_launch(&runtime, "printf 'THALA_JOB_READY\\n'; sleep 30");
        launch.timeout_secs = 120;
        launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
        let git = thala_git::cli::GitCli {
            repo_dir: runtime.repo_dir.clone(),
            git_bin: PathBuf::from(config.toolchain_executables.get("git").unwrap()),
        };
        let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
        launch.launch_commit = Some(git.head_commit(&runtime.repo_dir).unwrap().unwrap());
        launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
        common::write_launch(&runtime_dir, &launch).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let config_path = runtime_dir.join("daemon-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch.nonce);
        let launch_path = runtime_dir.join("launch.json");
        let helper_stdout_path = runtime_dir.join("wrapper-helper.stdout.log");
        let helper_stderr_path = runtime_dir.join("wrapper-helper.stderr.log");
        let mut helper_command =
            common::wrapper_child_command(&launch_path, &launch, &config, &config_path).unwrap();
        helper_command
            .stdout(fs::File::create(&helper_stdout_path).unwrap())
            .stderr(fs::File::create(&helper_stderr_path).unwrap());
        let mut child = helper_command.spawn().unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let runtime_record = loop {
            if let Ok(record) = thala_daemon::envelope_io::read_json::<
                thala_domain::job::RuntimeRecord,
            >(runtime_dir.join("runtime.json"))
            {
                break record;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "wrapper did not write runtime.json; child status={:?}; stderr={}",
                child.try_wait().unwrap(),
                fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let stdout = fs::read_to_string(runtime_dir.join("stdout.log")).unwrap_or_default();
            if stdout.lines().any(|line| line.trim() == "THALA_JOB_READY") {
                break;
            }
            assert!(
                std::time::Instant::now() < ready_deadline,
                "job command did not reach its ready marker; child status={:?}; stdout={stdout:?}; stderr={}",
                child.try_wait().unwrap(),
                fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let port = thala_daemon::platform::unix::process_tree_port(Default::default());
        let probe_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime_record);
        while facts.tree_member_count.is_some_and(|count| count == 0)
            && !runtime_dir.join("terminal.json").exists()
            && std::time::Instant::now() < probe_deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
            facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime_record);
        }
        let observation = serde_json::to_string(&facts).unwrap();
        assert!(
            facts.tree_member_count.is_some_and(|count| count > 0),
            "observation={observation}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
        assert!(!runtime_dir.join("terminal.json").exists());
        thala_daemon::envelope_io::write_json_atomic(
            runtime_dir.join("cancel.json"),
            &CancelIntent {
                job: launch.job.clone(),
                reason,
                detail: NonEmptyString::new("kill_tree slow wrapper git fixture").unwrap(),
                origin: thala_domain::decision::DecisionOrigin::Core,
            },
        )
        .unwrap();
        let kill_grace_secs = config.kill_grace_secs;
        let kill_started = std::time::Instant::now();
        thala_daemon::platform::ProcessTreePort::kill_tree(&port, &runtime_record, kill_grace_secs)
            .unwrap_or_else(|error| {
                panic!(
                    "kill_tree failed after {:?} (grace={}s, wrapper_pid={}, wrapper_start_time={}): {error}\n{}",
                    kill_started.elapsed(),
                    kill_grace_secs,
                    runtime_record.envelope.pid,
                    runtime_record.envelope.process_start_time,
                    common::gate_diagnostics(&runtime_dir)
                )
            });
        let kill_elapsed = kill_started.elapsed();
        let status = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
        let helper_stdout = fs::read_to_string(&helper_stdout_path).unwrap_or_default();
        let helper_stderr = fs::read_to_string(&helper_stderr_path).unwrap_or_default();
        if !status.success() {
            assert_ne!(
                status.code(),
                Some(1),
                "ambiguous helper exit code 1 after kill_tree (grace={}s, elapsed={kill_elapsed:?}, wrapper_pid={}, wrapper_start_time={}); a forced kill must use the dedicated diagnostic exit code\nhelper stdout:\n{helper_stdout}\nhelper stderr:\n{helper_stderr}\njob diagnostics:\n{}",
                kill_grace_secs,
                runtime_record.envelope.pid,
                runtime_record.envelope.process_start_time,
                common::gate_diagnostics(&runtime_dir)
            );
        }
        assert!(
            status.success(),
            "wrapper helper failed with {status} after kill_tree (grace={}s, elapsed={kill_elapsed:?}, wrapper_pid={}, wrapper_start_time={})\nhelper stdout:\n{helper_stdout}\nhelper stderr:\n{helper_stderr}\njob diagnostics:\n{}",
            kill_grace_secs,
            runtime_record.envelope.pid,
            runtime_record.envelope.process_start_time,
            common::gate_diagnostics(&runtime_dir)
        );
        let terminal: thala_domain::job::TerminalRecord =
            thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
        assert_eq!(terminal.timed_out, expected_timeout, "{case}");
        assert!(runtime_dir.join("terminal.json").is_file(), "{case}");
        assert!(
            terminal.build_location.is_some(),
            "measurement missing: {case}"
        );
        let workspace_check = terminal.workspace_check.expect("workspace check missing");
        assert!(
            workspace_check.head_descends_from_launch,
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.head_branch.is_some(),
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.head_commit.is_some(),
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.registered_branch.is_none(),
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.worktrees_after.iter().any(|path| {
                common::canonical_path_for_display(Path::new(path)).ok()
                    == common::canonical_path_for_display(&runtime.repo_dir).ok()
            }),
            "measured worktree path missing: {case}: {workspace_check:?}"
        );
        assert_eq!(
            workspace_check.seed_digests_after.len(),
            launch.seed_digests.len()
        );
    }
}

#[test]
fn s11_2_kill_tree_waits_for_wrapper_terminal_after_children_exit() {
    use std::fs;
    use std::path::{Path, PathBuf};
    use thala_domain::ids::NonEmptyString;
    use thala_domain::job::{CancelIntent, CancelReason};

    for (case, reason, expected_timeout) in [
        ("timeout", CancelReason::Timeout, true),
        ("rejected", CancelReason::ClaimRejected, false),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.kill_grace_secs = 10;
        let runtime_dir = Path::new(&runtime.paths.runtime_root).join(format!("kill-{case}"));
        let command = if cfg!(windows) {
            "Write-Output 'THALA_JOB_READY'; Start-Sleep -Seconds 30"
        } else {
            "printf 'THALA_JOB_READY\\n'; sleep 30"
        };
        let mut launch = common::gate_launch(&runtime, command);
        launch.timeout_secs = 120;
        launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
        let git = thala_git::cli::GitCli {
            repo_dir: runtime.repo_dir.clone(),
            git_bin: PathBuf::from(config.toolchain_executables.get("git").unwrap()),
        };
        let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
        launch.launch_commit = Some(git.head_commit(&runtime.repo_dir).unwrap().unwrap());
        launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
        common::write_launch(&runtime_dir, &launch).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let config_path = runtime_dir.join("daemon-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();

        #[cfg(windows)]
        let _job = thala_daemon::platform::windows_job::create_named_job_object(
            &thala_daemon::platform::windows::job_object_name(&launch),
        )
        .unwrap();
        #[cfg(unix)]
        thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch.nonce);
        let launch_path = runtime_dir.join("launch.json");
        let helper_stdout_path = runtime_dir.join("wrapper-helper.stdout.log");
        let helper_stderr_path = runtime_dir.join("wrapper-helper.stderr.log");
        let mut helper_command =
            common::wrapper_child_command(&launch_path, &launch, &config, &config_path).unwrap();
        helper_command
            .stdout(fs::File::create(&helper_stdout_path).unwrap())
            .stderr(fs::File::create(&helper_stderr_path).unwrap());
        let mut child = helper_command.spawn().unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let runtime_record = loop {
            if let Ok(record) = thala_daemon::envelope_io::read_json::<
                thala_domain::job::RuntimeRecord,
            >(runtime_dir.join("runtime.json"))
            {
                break record;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "wrapper did not write runtime.json; child status={:?}; stderr={}",
                child.try_wait().unwrap(),
                fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let stdout = fs::read_to_string(runtime_dir.join("stdout.log")).unwrap_or_default();
            if stdout.lines().any(|line| line.trim() == "THALA_JOB_READY") {
                break;
            }
            assert!(
                std::time::Instant::now() < ready_deadline,
                "job command did not reach its ready marker; child status={:?}; stdout={stdout:?}; stderr={}",
                child.try_wait().unwrap(),
                fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        #[cfg(unix)]
        let port = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let port = thala_daemon::platform::windows::process_tree_port(Default::default());
        let probe_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime_record);
        while facts.tree_member_count.is_some_and(|count| count == 0)
            && !runtime_dir.join("terminal.json").exists()
            && std::time::Instant::now() < probe_deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
            facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime_record);
        }
        let observation = serde_json::to_string(&facts).unwrap();
        assert!(
            facts.tree_member_count.is_some_and(|count| count > 0),
            "observation={observation}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
        assert!(!runtime_dir.join("terminal.json").exists());
        thala_daemon::envelope_io::write_json_atomic(
            runtime_dir.join("cancel.json"),
            &CancelIntent {
                job: launch.job.clone(),
                reason,
                detail: NonEmptyString::new("WP6 cancellation fixture").unwrap(),
                origin: thala_domain::decision::DecisionOrigin::Core,
            },
        )
        .unwrap();
        let kill_grace_secs = config.kill_grace_secs;
        let kill_started = std::time::Instant::now();
        thala_daemon::platform::ProcessTreePort::kill_tree(
            &port,
            &runtime_record,
            kill_grace_secs,
        )
        .unwrap_or_else(|error| {
            panic!(
                "kill_tree failed after {:?} (grace={}s, wrapper_pid={}, wrapper_start_time={}): {error}\n{}",
                kill_started.elapsed(),
                kill_grace_secs,
                runtime_record.envelope.pid,
                runtime_record.envelope.process_start_time,
                common::gate_diagnostics(&runtime_dir)
            )
        });
        let kill_elapsed = kill_started.elapsed();
        let status = common::wait_for_child(child, std::time::Duration::from_secs(10)).unwrap();
        let helper_stdout = fs::read_to_string(&helper_stdout_path).unwrap_or_default();
        let helper_stderr = fs::read_to_string(&helper_stderr_path).unwrap_or_default();
        if !status.success() {
            assert_ne!(
                status.code(),
                Some(1),
                "ambiguous helper exit code 1 after kill_tree (grace={}s, elapsed={kill_elapsed:?}, wrapper_pid={}, wrapper_start_time={}); a forced kill must use the dedicated diagnostic exit code\nhelper stdout:\n{helper_stdout}\nhelper stderr:\n{helper_stderr}\njob diagnostics:\n{}",
                kill_grace_secs,
                runtime_record.envelope.pid,
                runtime_record.envelope.process_start_time,
                common::gate_diagnostics(&runtime_dir)
            );
        }
        assert!(
            status.success(),
            "wrapper helper failed with {status} after kill_tree (grace={}s, elapsed={kill_elapsed:?}, wrapper_pid={}, wrapper_start_time={})\nhelper stdout:\n{helper_stdout}\nhelper stderr:\n{helper_stderr}\njob diagnostics:\n{}",
            kill_grace_secs,
            runtime_record.envelope.pid,
            runtime_record.envelope.process_start_time,
            common::gate_diagnostics(&runtime_dir)
        );
        let terminal: thala_domain::job::TerminalRecord =
            thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
        assert_eq!(terminal.timed_out, expected_timeout, "{case}");
        assert!(runtime_dir.join("terminal.json").is_file(), "{case}");
        assert!(
            terminal.build_location.is_some(),
            "measurement missing: {case}"
        );
        let workspace_check = terminal.workspace_check.expect("workspace check missing");
        assert!(
            workspace_check.head_descends_from_launch,
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.head_branch.is_some(),
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.head_commit.is_some(),
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.registered_branch.is_none(),
            "{case}: {workspace_check:?}"
        );
        assert!(
            workspace_check.worktrees_after.iter().any(|path| {
                common::canonical_path_for_display(Path::new(path)).ok()
                    == common::canonical_path_for_display(&runtime.repo_dir).ok()
            }),
            "measured worktree path missing: {case}: {workspace_check:?}"
        );
        assert_eq!(
            workspace_check.seed_digests_after.len(),
            launch.seed_digests.len()
        );
    }
}

#[test]
fn c4_harness_spawn_descendant_is_reaped_before_terminal() {
    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"spawn_descendant_secs": 30}))
        .unwrap();
    let ready_path = runtime.root.path().join("harness-descendant.ready");
    let mut environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    environment.push((
        "THALA_FAKE_DESCENDANT_READY".into(),
        ready_path.to_string_lossy().into_owned(),
    ));
    #[cfg(unix)]
    environment.push(("THALA_FAKE_CHILD_SETSID".into(), "1".into()));
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.timeout_secs = 60;
    let runtime_dir = std::path::Path::new(&runtime.paths.runtime_root).join("harness-straggler");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.straggler_grace_secs = 3;
    let config_path = runtime_dir.join("daemon-config.json");
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    #[cfg(windows)]
    let _job = thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(&launch),
    )
    .unwrap();
    let wrapper = common::wrapper_child_command(&launch_path, &launch, &config, &config_path)
        .unwrap()
        .spawn()
        .unwrap();
    #[cfg(unix)]
    let port = thala_daemon::platform::unix::process_tree_port(Default::default());
    #[cfg(windows)]
    let port = thala_daemon::platform::windows::process_tree_port(Default::default());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready_path.exists() {
        if std::time::Instant::now() >= deadline {
            let _ = thala_daemon::platform::ProcessTreePort::kill_by_nonce(&port, &launch, 1);
            let _ = common::wait_for_child(wrapper, std::time::Duration::from_secs(10));
            panic!(
                "fake harness descendant did not reach its ready point; stderr={}",
                std::fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ready_path.is_file());
    assert!(
        !runtime_dir.join("terminal.json").exists(),
        "wrapper published terminal while its detached descendant was alive"
    );
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port, &runtime_record);
    assert!(
        facts.tree_member_count.is_some_and(|count| count > 0),
        "{facts:?}"
    );

    let status = common::wait_for_child(wrapper, std::time::Duration::from_secs(10)).unwrap();
    assert!(
        status.success(),
        "wrapper child failed with {status}; stderr={}",
        std::fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
    );
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert_eq!(terminal.stragglers_killed, 1);
    assert!(runtime_dir.join("terminal.json").is_file());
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
    let child = command.spawn().unwrap();
    std::fs::write(ready, child.id().to_string()).unwrap();
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(5));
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
    let _ = common::wait_for_child(daemon, std::time::Duration::from_secs(5));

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
    let nonce = format!("c8-harvest-{}", std::process::id());
    let nonce_argument = format!("--thala-nonce={nonce}");
    let child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &["-c", "sleep 30 & child=$!; exit 0", &nonce_argument],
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
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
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

/// PowerShell body for the descendant scenario. It waits until the test has put it into the job,
/// starts a PowerShell grandchild that sleeps (a `cmd /c ping -t` grandchild exited with code 1
/// within 300 ms on windows-latest, so the old test only passed when it polled the job before that
/// exit), waits 300 ms, and then records `grandchild|parent|alive` or `grandchild|parent|exited:<ExitCode>`.
/// The record tells a grandchild that exited early apart from one still running outside the job.
#[cfg(windows)]
const WINDOWS_DESCENDANT_SCRIPT: &str = "$ErrorActionPreference='Stop'; $deadline=[DateTime]::UtcNow.AddSeconds(30); while (-not (Test-Path -LiteralPath $env:THALA_JOB_ASSIGNED_FILE)) { if ([DateTime]::UtcNow -ge $deadline) { [Console]::Error.WriteLine('timed out waiting for job assignment: ' + $env:THALA_JOB_ASSIGNED_FILE); exit 3 }; Start-Sleep -Milliseconds 20 }; $grandchild=Start-Process -FilePath ([System.Diagnostics.Process]::GetCurrentProcess().MainModule.FileName) -ArgumentList '-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60' -PassThru; Start-Sleep -Milliseconds 300; if ($grandchild.HasExited) { $state='exited:' + $grandchild.ExitCode } else { $state='alive' }; Set-Content -NoNewline -Path $env:THALA_CHILD_PID_FILE -Value ($grandchild.Id.ToString() + '|' + $PID.ToString() + '|' + $state); Start-Sleep -Seconds 30";

#[cfg(windows)]
enum WindowsDescendantState {
    Alive,
    Exited(i32),
}

/// Parses `grandchild|parent|state`. `None` means the record is missing, malformed, or only
/// partly written; the caller keeps polling until the deadline.
#[cfg(windows)]
fn parse_windows_descendant_record(record: &str) -> Option<(u32, u32, WindowsDescendantState)> {
    let mut fields = record.split('|');
    let grandchild: u32 = fields.next()?.parse().ok()?;
    let parent: u32 = fields.next()?.parse().ok()?;
    let state = match fields.next()? {
        "alive" => WindowsDescendantState::Alive,
        exited => {
            WindowsDescendantState::Exited(exited.strip_prefix("exited:")?.parse::<i32>().ok()?)
        }
    };
    fields
        .next()
        .is_none()
        .then_some((grandchild, parent, state))
}

/// Reports whether `process_id` is still running, by looking for its PID column in `tasklist`.
#[cfg(windows)]
fn windows_process_is_running(process_id: u32) -> bool {
    let filter = format!("PID eq {process_id}");
    let output = std::process::Command::new("tasklist")
        .args(["/FI", filter.as_str(), "/NH", "/FO", "CSV"])
        .output()
        .expect("run tasklist");
    // Every CSV field is quoted, so `"<pid>"` can only match the PID column.
    String::from_utf8_lossy(&output.stdout).contains(&format!("\"{process_id}\""))
}

/// Terminates the attempt's job (which also stops the PowerShell parent) and reaps the parent.
#[cfg(windows)]
fn windows_abandon_attempt(job: &std::os::windows::io::OwnedHandle, child: std::process::Child) {
    thala_daemon::platform::windows_job::terminate_job_object(job, 1).unwrap();
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
}

/// Runs one attempt in its own job. `Err` means the grandchild exited before it could be checked
/// against the job, so the caller may retry with a new job name and new files.
#[cfg(windows)]
fn windows_descendant_job_attempt(
    runtime: &common::TestRuntime,
    powershell_bin: &str,
    attempt: u32,
) -> Result<(), String> {
    let name = format!(
        "Local\\thala-test-descendants-{}-{attempt}",
        std::process::id()
    );
    let job = thala_daemon::platform::windows_job::create_named_job_object(&name).unwrap();
    let pid_file = runtime.root.path().join(format!("job-child-{attempt}.pid"));
    let assigned_file = runtime.root.path().join(format!("job-assigned-{attempt}"));
    let stderr_file = runtime
        .root
        .path()
        .join(format!("job-child-{attempt}.stderr"));
    let mut environment = common::runtime_shell_environment(runtime);
    environment.insert(
        "THALA_CHILD_PID_FILE".into(),
        pid_file.to_string_lossy().into_owned(),
    );
    environment.insert(
        "THALA_JOB_ASSIGNED_FILE".into(),
        assigned_file.to_string_lossy().into_owned(),
    );
    // Sync point: the grandchild is started only after the test has put the child into `job`
    // (the test creates `assigned_file` right after assign_process_id succeeds).
    // A grandchild created before that would escape the job and never be listed in it.
    let mut command = std::process::Command::new(powershell_bin);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            WINDOWS_DESCENDANT_SCRIPT,
        ])
        .env_clear()
        .envs(&environment)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&stderr_file).unwrap());
    common::add_git_to_command_path(&mut command);
    let child = command.spawn().unwrap();
    let parent = child.id();
    thala_daemon::platform::windows_job::assign_process_id(parent, &job).unwrap();
    std::fs::write(&assigned_file, "assigned").unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (grandchild, grandchild_parent, state) = loop {
        // Set-Content creates the file before it writes the record, so an empty or partial file
        // can be observed; keep polling until all three fields parse.
        let record = std::fs::read_to_string(&pid_file).unwrap_or_default();
        if let Some(parsed) = parse_windows_descendant_record(&record) {
            break parsed;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "PowerShell did not start its child; stderr={}; pid_file_content={record:?}",
                std::fs::read_to_string(&stderr_file).unwrap_or_default()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(
        grandchild_parent,
        parent,
        "Start-Process child parent mismatch; job={name}; grandchild_pid={grandchild}; parent_pid={parent}"
    );
    if let WindowsDescendantState::Exited(exit_code) = state {
        windows_abandon_attempt(&job, child);
        return Err(format!(
            "grandchild {grandchild} had already exited (ExitCode {exit_code}) 300 ms after start; job={name}"
        ));
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let members = loop {
        let members = thala_daemon::platform::windows_job::process_ids(&job).unwrap();
        if members.contains(&grandchild) || std::time::Instant::now() >= deadline {
            break members;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    if !members.contains(&grandchild) {
        if windows_process_is_running(grandchild) {
            panic!(
                "grandchild is running but was not listed in JobObjectBasicProcessIdList; members={members:?}; grandchild_pid={grandchild}; alive=true; parent_pid={grandchild_parent}; job={name}"
            );
        }
        windows_abandon_attempt(&job, child);
        return Err(format!(
            "grandchild {grandchild} was not listed in the job and is no longer running (alive=false); job={name}"
        ));
    }
    assert!(
        members.contains(&parent),
        "parent missing from JobObjectBasicProcessIdList; members={members:?}; grandchild_pid={grandchild}; parent_pid={grandchild_parent}; job={name}"
    );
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
    let _ = common::wait_for_child(child, std::time::Duration::from_secs(10));
    Ok(())
}

/// Retries the descendant scenario with a fresh job when the grandchild exits before it is
/// checked. A grandchild that is still running outside the job fails the test immediately.
#[cfg(windows)]
#[test]
fn windows_s11_2_terminate_job_object_clears_child_tree() {
    const MAX_ATTEMPTS: u32 = 3;
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let mut early_exits = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        match windows_descendant_job_attempt(&runtime, &config.powershell_bin, attempt) {
            Ok(()) => return,
            Err(reason) => early_exits.push(format!("attempt {attempt}: {reason}")),
        }
    }
    panic!(
        "grandchild exited before it could be checked against the job in all {MAX_ATTEMPTS} attempts; {}",
        early_exits.join("; ")
    );
}

#[cfg(windows)]
#[test]
fn windows_s11_2_kill_by_nonce_uses_exact_job_object_and_confirms_absence() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        std::collections::BTreeMap::new(),
        None,
    );
    let port = thala_daemon::platform::windows::process_tree_port(Default::default());
    assert_eq!(
        thala_daemon::platform::ProcessTreePort::nonce_process_exists(
            &port,
            &launch.nonce,
            &launch,
        ),
        Some(false)
    );
    thala_daemon::platform::ProcessTreePort::kill_by_nonce(&port, &launch, 5).unwrap();

    let name = thala_daemon::platform::windows::job_object_name(&launch);
    let job = thala_daemon::platform::windows_job::create_named_job_object(&name).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let mut command = std::process::Command::new(&config.powershell_bin);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30",
        ])
        .env_clear()
        .envs(common::runtime_shell_environment(&runtime))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    common::add_git_to_command_path(&mut command);
    let child = command.spawn().unwrap();
    thala_daemon::platform::windows_job::assign_process_id(child.id(), &job).unwrap();
    assert!(thala_daemon::platform::windows_job::process_ids(&job)
        .unwrap()
        .contains(&child.id()));
    assert_eq!(
        thala_daemon::platform::ProcessTreePort::nonce_process_exists(
            &port,
            &launch.nonce,
            &launch,
        ),
        Some(true)
    );

    let kill_started = std::time::Instant::now();
    thala_daemon::platform::ProcessTreePort::kill_by_nonce(&port, &launch, 5).unwrap();
    assert!(
        kill_started.elapsed() < std::time::Duration::from_secs(3),
        "confirmed Job Object was not terminated promptly"
    );
    assert!(
        !common::wait_for_child(child, std::time::Duration::from_secs(10))
            .unwrap()
            .success()
    );
    assert_eq!(
        thala_daemon::platform::windows_job::active_processes(&job).unwrap(),
        0
    );
    assert_eq!(
        thala_daemon::platform::ProcessTreePort::nonce_process_exists(
            &port,
            &launch.nonce,
            &launch,
        ),
        Some(false)
    );
}
