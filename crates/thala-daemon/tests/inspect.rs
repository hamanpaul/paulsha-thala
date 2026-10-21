#![cfg(feature = "test-support")]

mod common;

use std::process::Child;
#[cfg(windows)]
use std::process::{Command, Stdio};
use std::time::Duration;

use thala_domain::job::{
    InspectOutcome, LaunchRecord, ProcessTreeRef, RuntimeEnvelope, RuntimeRecord,
};

fn probe_child(launch: &LaunchRecord) -> Child {
    #[cfg(unix)]
    {
        let _ = launch;
        thala_daemon::platform::unix::spawn_in_new_session("sleep", &["30"]).unwrap()
    }
    #[cfg(windows)]
    {
        Command::new(&launch.shell_program)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }
}

fn runtime_record(launch: &LaunchRecord, child: &Child, process_start_time: u64) -> RuntimeRecord {
    RuntimeRecord {
        format_version: 1,
        job: launch.job.clone(),
        envelope: RuntimeEnvelope {
            runtime_instance_id: launch.runtime_instance_id.clone(),
            pid: u64::from(child.id()),
            process_start_time,
            process_group_id: u64::from(child.id()),
            nonce: launch.nonce.clone(),
        },
        resolved_agent_model: launch.agent_model.clone(),
        process_tree: process_tree_ref(launch, child),
        isolation: launch.isolation,
        launched_unix: 0,
    }
}

fn process_tree_ref(launch: &LaunchRecord, child: &Child) -> ProcessTreeRef {
    #[cfg(unix)]
    {
        let _ = launch;
        ProcessTreeRef::ProcessGroup {
            pgid: u64::from(child.id()),
        }
    }
    #[cfg(windows)]
    {
        let _ = child;
        ProcessTreeRef::JobObject {
            name: thala_daemon::platform::windows::job_object_name(launch),
        }
    }
}

fn port() -> impl thala_daemon::platform::ProcessTreePort {
    #[cfg(unix)]
    {
        thala_daemon::platform::unix::process_tree_port(Default::default())
    }
    #[cfg(windows)]
    {
        thala_daemon::platform::windows::process_tree_port(Default::default())
    }
}

#[cfg(windows)]
fn create_job(launch: &LaunchRecord) -> std::os::windows::io::OwnedHandle {
    thala_daemon::platform::windows_job::create_named_job_object(
        &thala_daemon::platform::windows::job_object_name(launch),
    )
    .unwrap()
}

#[cfg(windows)]
fn assign_child(child: &Child, job: &std::os::windows::io::OwnedHandle) {
    thala_daemon::platform::windows_job::assign_process_id(child.id(), job).unwrap();
}

fn stop_child(mut child: Child) {
    let _ = child.kill();
    let _ = common::wait_for_child(child, Duration::from_secs(5)).unwrap();
}

fn launch(runtime: &common::TestRuntime) -> LaunchRecord {
    common::launch_record(
        runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        Default::default(),
        None,
    )
}

#[test]
fn daemon_calls_only_runtime_writer_entry_points() {
    fn rust_files(directory: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, files);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }

    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&source, &mut files);
    let expected = [
        ("launch_job", "launch.rs"),
        ("begin_launch", "launch.rs"),
        ("clear_launch_pending", "launch.rs"),
        ("record_process_tree_exit", "rediscover.rs"),
        ("record_runtime_instance", "bin/thala-daemon.rs"),
    ];
    for (writer, allowed_relative_path) in expected {
        let call_sites = files
            .iter()
            .filter_map(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                text.contains(writer).then_some((path, text))
            })
            .collect::<Vec<_>>();
        assert!(
            !call_sites.is_empty(),
            "writer {writer} has no daemon call site"
        );
        for (path, _) in call_sites {
            let relative = path
                .strip_prefix(&source)
                .unwrap()
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            assert_eq!(
                relative, allowed_relative_path,
                "runtime writer {writer} used outside its daemon entry module"
            );
        }
    }
}

#[test]
fn c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = launch(&runtime);
    #[cfg(windows)]
    let _empty_job = create_job(&launch);
    let mut child = probe_child(&launch);
    #[cfg(windows)]
    assign_child(&child, &_empty_job);
    let start = thala_daemon::platform::process_start_time(child.id()).unwrap();
    let record = runtime_record(&launch, &child, start + 1);
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port(), &record);
    assert_eq!(facts.leader_start_time_matches, Some(false), "{facts:?}");
    assert_eq!(facts.tree_member_count, Some(0), "{facts:?}");
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        InspectOutcome::ForeignProcess
    );
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port(), &record, 1).is_err());
    assert!(
        child.try_wait().unwrap().is_none(),
        "the reused PID was signalled"
    );
    stop_child(child);
}

#[test]
fn c8_pid_reuse_nonce_mismatch_is_foreign() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = launch(&runtime);
    #[cfg(windows)]
    let _empty_job = create_job(&launch);
    let mut child = probe_child(&launch);
    let start = thala_daemon::platform::process_start_time(child.id()).unwrap();
    let mut record = runtime_record(&launch, &child, start);
    record.envelope.nonce.push_str("-wrong");
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port(), &record);
    assert_eq!(facts.leader_start_time_matches, Some(true), "{facts:?}");
    assert_eq!(facts.nonce_matches, Some(false), "{facts:?}");
    assert_eq!(facts.tree_member_count, Some(0), "{facts:?}");
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        InspectOutcome::ForeignProcess
    );
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port(), &record, 1).is_err());
    assert!(
        child.try_wait().unwrap().is_none(),
        "the nonce-mismatched process was signalled"
    );
    stop_child(child);
}

#[test]
fn c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = launch(&runtime);
    #[cfg(windows)]
    let job = create_job(&launch);

    #[cfg(unix)]
    let mut child = thala_daemon::platform::unix::spawn_in_new_session(
        "sh",
        &[
            "-c",
            "sleep 30 & wait",
            "job-wrapper",
            "--launch",
            "fixture",
            &format!("--thala-nonce={}", launch.nonce),
        ],
    )
    .unwrap();
    #[cfg(windows)]
    let mut child = probe_child(&launch);
    #[cfg(windows)]
    assign_child(&child, &job);
    #[cfg(windows)]
    let mut other_member = probe_child(&launch);
    #[cfg(windows)]
    assign_child(&other_member, &job);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut record = loop {
        let start = thala_daemon::platform::process_start_time(child.id()).unwrap();
        let record = runtime_record(&launch, &child, start + 1);
        let facts = thala_daemon::platform::ProcessTreePort::probe(&port(), &record);
        if facts.tree_member_count.is_some_and(|count| count > 0) {
            assert_eq!(
                thala_domain::job::inspect_outcome(&facts),
                InspectOutcome::Alive
            );
            break record;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "child tree was not observed: {facts:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(thala_daemon::platform::ProcessTreePort::kill_tree(&port(), &record, 1).is_err());
    assert!(
        child.try_wait().unwrap().is_none(),
        "the reused PID was signalled"
    );
    #[cfg(windows)]
    assert!(
        other_member.try_wait().unwrap().is_none(),
        "the retained tree member was signalled"
    );

    #[cfg(unix)]
    thala_daemon::platform::unix::kill_test_session(child.id(), 1).unwrap();
    #[cfg(windows)]
    {
        thala_daemon::platform::windows_job::terminate_job_object(&job, 1).unwrap();
    }
    let _ = child.kill();
    let _ = common::wait_for_child(child, Duration::from_secs(5)).unwrap();
    #[cfg(windows)]
    let _ = common::wait_for_child(other_member, Duration::from_secs(5)).unwrap();

    #[cfg(unix)]
    {
        record.process_tree = ProcessTreeRef::JobObject {
            name: "unavailable-on-unix".into(),
        };
    }
    #[cfg(windows)]
    {
        record.process_tree = ProcessTreeRef::ProcessGroup {
            pgid: record.envelope.pid,
        };
    }
    let facts = thala_daemon::platform::ProcessTreePort::probe(&port(), &record);
    assert_eq!(
        thala_domain::job::inspect_outcome(&facts),
        InspectOutcome::Unreadable
    );
}
