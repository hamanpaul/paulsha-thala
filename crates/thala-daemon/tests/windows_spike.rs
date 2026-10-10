#![cfg(windows)]

use std::fs;
use std::io::{Read, Write};
use std::process::{Child, Command, Output};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tempfile::tempdir;
use thala_daemon::platform::{windows_job, windows_pipe};

const HELPER_MODE: &str = "THALA_WINDOWS_SPIKE_HELPER_MODE";
const HELPER_JOB_NAME: &str = "THALA_WINDOWS_SPIKE_JOB_NAME";
const HELPER_MARKER: &str = "THALA_WINDOWS_SPIKE_MARKER";
const HELPER_WRAPPER_MARKER: &str = "THALA_WINDOWS_SPIKE_WRAPPER_MARKER";

struct JobGuard(Option<std::os::windows::io::OwnedHandle>);

impl JobGuard {
    fn new(handle: std::os::windows::io::OwnedHandle) -> Self {
        Self(Some(handle))
    }

    fn handle(&self) -> &std::os::windows::io::OwnedHandle {
        self.0.as_ref().expect("Job Object handle is open")
    }

    fn close(mut self) {
        drop(self.0.take());
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if let Some(job) = &self.0 {
            let _ = windows_job::terminate_job_object(job, 1);
        }
    }
}

fn unique_name(prefix: &str) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock is after unix epoch")
        .as_nanos();
    format!("Local\\thala-spike-{prefix}-{}-{stamp}", std::process::id())
}

fn helper_command(mode: &str, job_name: &str, marker: &std::path::Path) -> Command {
    let wrapper_marker = marker.with_file_name("wrapper.pid");
    let mut command = Command::new(std::env::current_exe().expect("test executable path"));
    command
        .args([
            "--ignored",
            "--exact",
            "windows_spike_job_helper",
            "--nocapture",
        ])
        .env(HELPER_MODE, mode)
        .env(HELPER_JOB_NAME, job_name)
        .env(HELPER_MARKER, marker)
        .env(HELPER_WRAPPER_MARKER, wrapper_marker);
    command
}

fn wait_for_file(path: &std::path::Path, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(contents) = fs::read_to_string(path) {
            return contents;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "helper did not create {} within {timeout:?}",
        path.display()
    );
}

fn wait_for_child(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("poll helper process") {
            return status;
        }
        assert!(Instant::now() < deadline, "helper process timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_empty_job(job: &std::os::windows::io::OwnedHandle, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if windows_job::active_processes(job).expect("query active process count") == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "Job Object did not become empty");
        thread::sleep(Duration::from_millis(20));
    }
}

fn assert_named_job_is_gone(job_name: &str) {
    // The kernel removes the name when the last handle closes; terminated processes release
    // their inherited handles during process rundown, which can trail the job's active-process
    // count reaching zero. Poll (as the daemon's exit detection does) instead of a single probe.
    let deadline = Instant::now() + Duration::from_secs(10);
    let error = loop {
        match windows_job::open_named_job_object(job_name) {
            Ok(handle) => {
                drop(handle);
                assert!(
                    Instant::now() < deadline,
                    "Job Object name remained 10s after every process and handle exited"
                );
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => break error,
        }
    };
    assert_eq!(
        error.raw_os_error(),
        Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32),
        "the exited Job Object must reopen as ERROR_FILE_NOT_FOUND"
    );
}

fn run_pwsh(script: &str) -> Output {
    Command::new("pwsh")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .output()
        .expect("pwsh must be installed on the Windows CI runner")
}

#[test]
fn windows_spike_windows_job_object_reopen_by_name_after_creator_exit() {
    let temp = tempdir().expect("temporary directory");
    let job_name = unique_name("reopen");
    let marker = temp.path().join("worker.pid");
    let mut creator = helper_command("creator", &job_name, &marker)
        .spawn()
        .expect("spawn Job Object creator helper");
    let status = wait_for_child(&mut creator, Duration::from_secs(10));
    assert!(status.success(), "creator helper failed with {status}");

    // The creator and self-assigning wrapper have exited. The surviving worker
    // must hold an inherited Job Object handle so the name remains openable.
    let job = JobGuard::new(
        windows_job::open_named_job_object(&job_name)
            .expect("reopen named Job Object after creator and wrapper exit"),
    );
    let worker_pid: u32 = wait_for_file(&marker, Duration::from_secs(2))
        .trim()
        .parse()
        .expect("worker PID marker is a u32");
    assert!(
        windows_job::active_processes(job.handle()).expect("query active process count") > 0,
        "surviving worker must keep the Job Object populated"
    );
    assert!(
        windows_job::process_id_is_in_job(worker_pid, job.handle())
            .expect("query worker Job Object membership"),
        "worker must remain in the named Job Object"
    );
    windows_job::terminate_job_object(job.handle(), 1).expect("terminate worker Job Object");
    wait_for_empty_job(job.handle(), Duration::from_secs(10));
    job.close();
    assert_named_job_is_gone(&job_name);
}

#[test]
fn windows_spike_windows_job_object_reopen_after_wrapper_killed_first() {
    let temp = tempdir().expect("temporary directory");
    let job_name = unique_name("wrapper-killed-first");
    let marker = temp.path().join("worker.pid");
    let wrapper_marker = temp.path().join("wrapper.pid");
    let mut creator = helper_command("creator-waiting", &job_name, &marker)
        .spawn()
        .expect("spawn Job Object creator helper");

    let worker_pid: u32 = wait_for_file(&marker, Duration::from_secs(10))
        .trim()
        .parse()
        .expect("worker PID marker is a u32");
    let wrapper_pid: u32 = wait_for_file(&wrapper_marker, Duration::from_secs(10))
        .trim()
        .parse()
        .expect("wrapper PID marker is a u32");

    // Verify both processes entered the Job Object, then close the test's probe
    // handle so it cannot keep the object name alive during the kill sequence.
    let probe = windows_job::open_named_job_object(&job_name)
        .expect("open Job Object while creator and wrapper are alive");
    assert!(
        windows_job::process_id_is_in_job(wrapper_pid, &probe)
            .expect("query wrapper Job Object membership"),
        "wrapper must self-assign before spawning the worker"
    );
    assert!(
        windows_job::process_id_is_in_job(worker_pid, &probe)
            .expect("query worker Job Object membership"),
        "worker must be in the same Job Object as its wrapper"
    );
    drop(probe);

    // First remove the creator's handle, then terminate the wrapper. Only the
    // worker's inherited handle can keep this Job Object name available.
    creator.kill().expect("terminate Job Object creator");
    let creator_status = wait_for_child(&mut creator, Duration::from_secs(10));
    assert!(
        !creator_status.success(),
        "creator should have been terminated before the wrapper"
    );
    windows_job::terminate_process_id(wrapper_pid, 1).expect("terminate wrapper process");

    let job = JobGuard::new(
        windows_job::open_named_job_object(&job_name)
            .expect("worker's inherited handle keeps the Job Object named after wrapper death"),
    );
    assert!(
        windows_job::active_processes(job.handle()).expect("query active process count") > 0,
        "worker must still be alive after its wrapper is terminated"
    );
    assert!(
        windows_job::process_id_is_in_job(worker_pid, job.handle())
            .expect("query worker Job Object membership"),
        "worker must remain in the named Job Object after wrapper death"
    );
    windows_job::terminate_job_object(job.handle(), 1).expect("terminate remaining Job Object");
    wait_for_empty_job(job.handle(), Duration::from_secs(10));
    job.close();
    assert_named_job_is_gone(&job_name);
}

#[test]
fn windows_spike_windows_named_pipe_round_trip() {
    let name = format!(
        "\\\\.\\pipe\\{}",
        unique_name("pipe").replace("Local\\", "")
    );
    let server = windows_pipe::create_server_pipe(&name)
        .expect("create current-user-only local Named Pipe server");
    let server_thread = thread::spawn(move || -> std::io::Result<()> {
        windows_pipe::connect_named_pipe(&server)?;
        let mut server = std::fs::File::from(server);
        let mut request = [0_u8; 4];
        server.read_exact(&mut request)?;
        assert_eq!(&request, b"ping");
        server.write_all(b"pong")
    });

    let mut client = windows_pipe::open_client_pipe(&name).expect("connect local pipe client");
    client.write_all(b"ping").expect("write request");
    let mut response = [0_u8; 4];
    client.read_exact(&mut response).expect("read response");
    assert_eq!(&response, b"pong");
    server_thread
        .join()
        .expect("server thread did not panic")
        .expect("server pipe round trip");
}

#[test]
fn windows_spike_pwsh_version_and_native_exit_code() {
    let version = run_pwsh("$PSVersionTable.PSVersion.ToString()");
    assert!(version.status.success(), "pwsh version probe failed");
    let version = String::from_utf8_lossy(&version.stdout);
    let mut parts = version.trim().split('.');
    let major: u32 = parts
        .next()
        .expect("major version")
        .parse()
        .expect("numeric major");
    let minor: u32 = parts
        .next()
        .expect("minor version")
        .parse()
        .expect("numeric minor");
    assert!(
        major > 7 || (major == 7 && minor >= 4),
        "pwsh 7.4 or newer is required, got {}",
        version.trim()
    );

    let prefix = "$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true; ";
    let after_cmdlet =
        format!("{prefix}cmd.exe /d /c exit 17; Write-Output done; exit $LASTEXITCODE");
    let after_native =
        format!("{prefix}cmd.exe /d /c exit 17; cmd.exe /d /c exit 0; exit $LASTEXITCODE");
    assert!(
        !run_pwsh(&after_cmdlet).status.success(),
        "a failed native command followed by a cmdlet must stay non-zero"
    );
    assert!(
        !run_pwsh(&after_native).status.success(),
        "a failed native command followed by a successful native command must stay non-zero"
    );
}

#[test]
fn windows_spike_windows_wrapper_self_assign_before_spawn() {
    let temp = tempdir().expect("temporary directory");
    let job_name = unique_name("self-assign");
    let marker = temp.path().join("worker.pid");
    let job = JobGuard::new(
        windows_job::create_named_job_object(&job_name).expect("create named Job Object"),
    );
    let mut wrapper = helper_command("self-assign", &job_name, &marker)
        .spawn()
        .expect("spawn wrapper helper");
    let worker_pid: u32 = wait_for_file(&marker, Duration::from_secs(10))
        .trim()
        .parse()
        .expect("worker PID marker is a u32");

    assert!(
        windows_job::process_id_is_in_job(wrapper.id(), job.handle())
            .expect("query wrapper Job Object membership"),
        "wrapper must assign itself before spawning its child"
    );
    assert!(
        windows_job::process_id_is_in_job(worker_pid, job.handle())
            .expect("query child Job Object membership"),
        "a child spawned after self-assignment must inherit Job Object membership"
    );
    assert!(
        windows_job::active_processes(job.handle()).expect("query active process count") >= 2,
        "wrapper and child must both be in the Job Object"
    );

    windows_job::terminate_job_object(job.handle(), 1).expect("terminate Job Object tree");
    let status = wait_for_child(&mut wrapper, Duration::from_secs(10));
    assert!(
        !status.success(),
        "terminating the Job Object must stop the wrapper"
    );
}

#[test]
fn windows_spike_windows_boot_id_stable_within_boot() {
    let first = windows_job::read_boot_id().expect("read Windows BootId from registry");
    let second = windows_job::read_boot_id().expect("read Windows BootId again");
    assert_eq!(first, second, "BootId must stay stable within one boot");
}

#[test]
#[ignore = "helper process entry point; invoked by the named Windows spike tests"]
#[allow(clippy::zombie_processes)] // Dropping the worker handle is the behavior this Job Object spike must exercise.
fn windows_spike_job_helper() {
    let mode = std::env::var(HELPER_MODE).expect("helper mode is required");
    let job_name = std::env::var(HELPER_JOB_NAME).expect("Job Object name is required");
    let marker = std::path::PathBuf::from(
        std::env::var_os(HELPER_MARKER).expect("helper marker path is required"),
    );
    let wrapper_marker = std::path::PathBuf::from(
        std::env::var_os(HELPER_WRAPPER_MARKER).expect("wrapper marker path is required"),
    );

    match mode.as_str() {
        "creator" => {
            let job = windows_job::create_named_job_object(&job_name)
                .expect("create Job Object in creator helper");
            let mut wrapper = helper_command("worker", &job_name, &marker)
                .spawn()
                .expect("spawn wrapper helper");
            fs::write(&wrapper_marker, wrapper.id().to_string()).expect("write wrapper PID marker");
            let status = wait_for_child(&mut wrapper, Duration::from_secs(10));
            assert!(status.success(), "wrapper helper failed with {status}");
            drop(job);
        }
        "creator-waiting" => {
            let job = windows_job::create_named_job_object(&job_name)
                .expect("create Job Object in creator helper");
            let mut wrapper = helper_command("worker-waiting", &job_name, &marker)
                .spawn()
                .expect("spawn long-running wrapper helper");
            fs::write(&wrapper_marker, wrapper.id().to_string()).expect("write wrapper PID marker");
            let status = wait_for_child(&mut wrapper, Duration::from_secs(60));
            assert!(status.success(), "wrapper helper failed with {status}");
            drop(job);
        }
        "worker" => {
            let job = windows_job::open_named_job_object(&job_name)
                .expect("open Job Object in wrapper helper");
            windows_job::assign_current_process(&job).expect("wrapper self-assignment");
            windows_job::make_job_object_handle_inheritable(&job)
                .expect("make wrapper Job Object handle inheritable by the shell");
            let worker = Command::new("cmd.exe")
                .args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"])
                .spawn()
                .expect("spawn surviving worker");
            fs::write(marker, worker.id().to_string()).expect("write worker PID marker");
        }
        "worker-waiting" => {
            let job = windows_job::open_named_job_object(&job_name)
                .expect("open Job Object in wrapper helper");
            windows_job::assign_current_process(&job).expect("wrapper self-assignment");
            windows_job::make_job_object_handle_inheritable(&job)
                .expect("make wrapper Job Object handle inheritable by the shell");
            let worker = Command::new("cmd.exe")
                .args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"])
                .spawn()
                .expect("spawn surviving worker");
            fs::write(&marker, worker.id().to_string()).expect("write worker PID marker");
            thread::sleep(Duration::from_secs(60));
        }
        "self-assign" => {
            let job = windows_job::open_named_job_object(&job_name)
                .expect("open Job Object in wrapper helper");
            windows_job::assign_current_process(&job).expect("wrapper self-assignment");
            let worker = Command::new("cmd.exe")
                .args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"])
                .spawn()
                .expect("spawn child after self-assignment");
            fs::write(marker, worker.id().to_string()).expect("write child PID marker");
            thread::sleep(Duration::from_secs(30));
        }
        other => panic!("unknown helper mode {other}"),
    }
}
