#![cfg(feature = "test-support")]

#[cfg(unix)]
#[test]
fn linux_s11_2_process_group_kill_reaches_grandchildren() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &["-c", "sleep 30 & wait", "test-nonce"],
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
            nonce: "test-nonce".into(),
        },
        resolved_agent_model: thala_domain::authorization::AgentModel::local_gate(),
        process_tree: thala_domain::job::ProcessTreeRef::ProcessGroup {
            pgid: u64::from(pid),
        },
        isolation: thala_domain::job::JobIsolation::SameUidOptIn,
        launched_unix: 0,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() < 2
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() >= 2);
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
fn linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "python3 -c 'import os,time; os.setpgid(0, 0); time.sleep(30)' & wait",
            "test-nonce",
        ],
    )
    .unwrap();
    let pid = child.id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while thala_daemon::platform::unix::session_member_count(pid).unwrap() < 2
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(thala_daemon::platform::unix::session_member_count(pid).unwrap() >= 2);
    thala_daemon::platform::unix::kill_session(pid, 1).unwrap();
    let _ = child.wait().unwrap();
    assert_eq!(
        thala_daemon::platform::unix::session_member_count(pid).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn c8_harvest_never_while_tree_alive() {
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &["-c", "sleep 30 & child=$!; exit 0", "test-nonce"],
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
    thala_daemon::platform::unix::kill_session(pid, 1).unwrap();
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
