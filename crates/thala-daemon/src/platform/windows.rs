#![cfg(windows)]
#![allow(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Write};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(feature = "test-support")]
static FAIL_NEXT_REAPER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "test-support")]
pub fn fail_next_reaper_for_test() {
    FAIL_NEXT_REAPER.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// 雙平台契約：Windows 沒有 EAGAIN 語意的行程建立暫缺判定，一律回 false。
pub fn is_process_creation_unavailable(_error: &io::Error) -> bool {
    false
}

use thala_domain::job::{
    inspect_outcome, InspectOutcome, LaunchRecord, ProcessFacts, ProcessTreeRef, RuntimeRecord,
};
use windows_sys::Win32::Foundation::{
    SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Pipes::CreatePipe;

use super::windows_job;
use super::{LaunchError, ProcessTreePort};

static DAEMON_SHUTDOWN_SIGNALS: AtomicU8 = AtomicU8::new(0);
static DAEMON_READY_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

unsafe extern "system" fn daemon_shutdown_control_handler(control_type: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    if control_type != CTRL_C_EVENT && control_type != CTRL_BREAK_EVENT {
        return 0;
    }
    if DAEMON_SHUTDOWN_SIGNALS.fetch_add(1, Ordering::Relaxed) > 0 {
        if let Some(path) = DAEMON_READY_PATH.get() {
            let _ = std::fs::remove_file(path);
        }
        // SAFETY: ExitProcess is the required immediate second-signal path; it
        // removes stale readiness first and does not terminate any job tree.
        unsafe { windows_sys::Win32::System::Threading::ExitProcess(0) };
    }
    1
}

/// Register Ctrl+C and Ctrl+Break for cooperative daemon shutdown.
pub fn install_daemon_shutdown_handler(ready_path: &Path) -> io::Result<()> {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    DAEMON_SHUTDOWN_SIGNALS.store(0, Ordering::Relaxed);
    DAEMON_READY_PATH
        .set(ready_path.to_owned())
        .map_err(|_| io::Error::other("daemon ready path was already registered"))?;
    // SAFETY: the callback is static and remains valid for the process lifetime.
    if unsafe { SetConsoleCtrlHandler(Some(daemon_shutdown_control_handler), 1) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn shutdown_requested() -> bool {
    DAEMON_SHUTDOWN_SIGNALS.load(Ordering::Acquire) > 0
}

/// Signal the Core's cooperative stop file. The Core checks it between ticks.
pub fn write_core_stop_flag(state_dir: &Path) -> io::Result<()> {
    let path = state_dir.join("core-stop");
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(b"stop"),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(feature = "test-support")]
pub fn send_ctrl_break_to_process_group(process_group_id: u32) -> io::Result<()> {
    use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
    // SAFETY: GenerateConsoleCtrlEvent is given the process-group ID of the
    // daemon process created specifically for the shutdown integration test.
    if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, process_group_id) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

const KILL_TREE_TERMINATION_EXIT_CODE: u32 = 0xE000_0001;

/// Total time a replacement keeps retrying transient refusals while other writers or readers hold
/// the target or the temporary. Eight writers replacing one target can starve each other well past
/// 500 ms on a loaded runner, so the budget is 5 s.
const REPLACE_TRANSIENT_RETRY_LIMIT: Duration = Duration::from_secs(5);
/// First backoff between attempts; it doubles per attempt up to `REPLACE_TRANSIENT_BACKOFF_MAX`.
const REPLACE_TRANSIENT_BACKOFF_START: Duration = Duration::from_millis(1);
const REPLACE_TRANSIENT_BACKOFF_MAX: Duration = Duration::from_millis(50);

pub fn replace_file_atomic(temporary: &Path, target: &Path) -> io::Result<()> {
    use crate::envelope_io::is_transient_replace_error;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let temporary = temporary
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let target = target
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    // A reader that holds the target without FILE_SHARE_DELETE (std::fs::read does) makes the
    // replacement fail with a sharing error until the reader closes the file, so the daemon's
    // periodic writes of daemon-doctor.json race the monitor's Doctor reads. Concurrent writers
    // replacing the same target fail the same way, and MoveFileExW can report ACCESS_DENIED
    // (5) rather than a sharing code while another replacement of that target is in flight.
    // MoveFileExW either replaces the file or leaves it unchanged, so a refused attempt is
    // retried for a bounded time.
    let deadline = Instant::now() + REPLACE_TRANSIENT_RETRY_LIMIT;
    let mut attempts: u32 = 0;
    let mut backoff = REPLACE_TRANSIENT_BACKOFF_START;
    loop {
        attempts += 1;
        // SAFETY: both paths are NUL-terminated and remain alive for the call.
        if unsafe {
            MoveFileExW(
                temporary.as_ptr(),
                target.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } != 0
        {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        let transient =
            matches!(error.raw_os_error(), Some(code) if is_transient_replace_error(code));
        if !transient {
            return Err(error);
        }
        if Instant::now() >= deadline {
            let code = error.raw_os_error().unwrap_or_default();
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "replace still refused after {attempts} attempts over {:?}, last os error {code}: {error}",
                    REPLACE_TRANSIENT_RETRY_LIMIT
                ),
            ));
        }
        thread::sleep(backoff);
        backoff = (backoff * 2).min(REPLACE_TRANSIENT_BACKOFF_MAX);
    }
}

/// The daemon's Windows process-tree port. `inherited_env` is the daemon's machine environment
/// (`DaemonConfig.inherited_env`); only `spawn_wrapper` reads it. Probe, nonce, and kill operations
/// ignore it, so a caller that never spawns a wrapper may pass an empty map.
struct WindowsProcessTree {
    inherited_env: BTreeMap<String, String>,
}

pub fn process_tree_port(inherited_env: BTreeMap<String, String>) -> impl ProcessTreePort {
    WindowsProcessTree { inherited_env }
}

/// Deterministic name includes the runtime instance, job attempt, and nonce.
pub fn job_object_name(launch: &LaunchRecord) -> String {
    let job = format!("{}@{}", launch.job.job, launch.job.attempt);
    let safe = |value: &str| {
        value
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                    character
                } else {
                    '-'
                }
            })
            .collect::<String>()
    };
    format!(
        r"Local\thala-{}-{}-{}",
        safe(&launch.runtime_instance_id),
        safe(&job),
        safe(&launch.nonce)
    )
}

/// The wrapper's first platform action: open by name, self-assign, and keep an
/// inheritable handle alive for descendants (the WP3-selected fallback).
pub fn attach_current_wrapper_to_job(name: &str) -> io::Result<std::os::windows::io::OwnedHandle> {
    let job = windows_job::open_named_job_object(name)?;
    if !windows_job::current_process_is_in_job(&job)? {
        windows_job::assign_current_process(&job)?;
    }
    windows_job::make_job_object_handle_inheritable(&job)?;
    Ok(job)
}

pub fn create_evidence_pipe() -> io::Result<(File, File, String)> {
    let mut read_handle: HANDLE = std::ptr::null_mut();
    let mut write_handle: HANDLE = std::ptr::null_mut();
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: output pointers and SECURITY_ATTRIBUTES remain writable and alive;
    // the API creates an inheritable anonymous pipe for the child evidence writer.
    if unsafe { CreatePipe(&mut read_handle, &mut write_handle, &security, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreatePipe returned valid owned handles; prevent the child from
    // inheriting the reader endpoint while preserving inheritance of the writer.
    if unsafe { SetHandleInformation(read_handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
        // SAFETY: both handles were returned successfully by CreatePipe and are not yet owned.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(read_handle);
            windows_sys::Win32::Foundation::CloseHandle(write_handle);
        }
        return Err(io::Error::last_os_error());
    }
    if read_handle.is_null()
        || write_handle.is_null()
        || read_handle == INVALID_HANDLE_VALUE
        || write_handle == INVALID_HANDLE_VALUE
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the two handles are distinct and ownership transfers to their File wrappers.
    let reader = unsafe { File::from(OwnedHandle::from_raw_handle(read_handle)) };
    // SAFETY: the two handles are distinct and ownership transfers to their File wrappers.
    let writer = unsafe { File::from(OwnedHandle::from_raw_handle(write_handle)) };
    Ok((reader, writer, (write_handle as usize).to_string()))
}

pub fn reap_job_stragglers(name: &str, grace_secs: u64) -> io::Result<u32> {
    #[cfg(feature = "test-support")]
    if FAIL_NEXT_REAPER.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Err(io::Error::other("injected process-tree reap failure"));
    }
    let job = windows_job::open_named_job_object(name)?;
    let current = std::process::id();
    let mut killed = BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(grace_secs);
    loop {
        let children = windows_job::process_ids(&job)?
            .into_iter()
            .filter(|pid| *pid != current)
            .collect::<Vec<_>>();
        if children.is_empty() {
            return Ok(killed.len() as u32);
        }
        if Instant::now() >= deadline {
            for pid in children {
                if windows_job::terminate_job_member(pid, &job, 1)? {
                    killed.insert(pid);
                }
            }
            let kill_deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
            while Instant::now() < kill_deadline {
                if windows_job::process_ids(&job)?
                    .into_iter()
                    .all(|pid| pid == current)
                {
                    return Ok(killed.len() as u32);
                }
                thread::sleep(Duration::from_millis(20));
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Job Object stragglers did not exit after termination",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Spawns `<executable> job-wrapper ...` in the named Job Object for `launch`. The wrapper's
/// environment is `inherited_env` with `launch.env` laid over it (m3-wp7-r10-rulings). The port
/// passes the daemon's own executable; tests pass the daemon binary explicitly, as the Unix port
/// does with `unix::spawn_wrapper_with_executable`.
pub fn spawn_wrapper_with_executable(
    executable: &Path,
    launch_path: &str,
    config_path: &str,
    launch: &LaunchRecord,
    inherited_env: &BTreeMap<String, String>,
) -> Result<std::process::Child, LaunchError> {
    let name = job_object_name(launch);
    let job = windows_job::create_named_job_object(&name)
        .map_err(|error| LaunchError::Platform(error.to_string()))?;
    windows_job::make_job_object_handle_inheritable(&job)
        .map_err(|error| LaunchError::Platform(error.to_string()))?;

    let stderr_log = crate::launch::open_wrapper_stderr_log(Path::new(launch_path))
        .map_err(|error| LaunchError::Platform(format!("wrapper stderr log: {error}")))?;
    let mut child = Command::new(executable);
    child
        .args([
            "job-wrapper",
            "--launch",
            launch_path,
            "--config",
            config_path,
            &format!("--thala-nonce={}", launch.nonce),
        ])
        .env_clear()
        .envs(crate::launch::wrapper_process_environment(
            inherited_env,
            &launch.env,
        ))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::from(stderr_log));
    let child = super::spawn_without_discovery_pipes(&mut child)
        .map_err(|error| LaunchError::Spawn(error.to_string()))?;
    windows_job::make_job_object_handle_noninheritable(&job)
        .map_err(|error| LaunchError::Platform(error.to_string()))?;
    drop(job);
    Ok(child)
}

impl ProcessTreePort for WindowsProcessTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<std::process::Child, LaunchError> {
        let executable = windows_job::current_executable_path()
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        spawn_wrapper_with_executable(
            &executable,
            launch_path,
            config_path,
            launch,
            &self.inherited_env,
        )
    }

    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
        let ProcessTreeRef::JobObject { name } = &runtime.process_tree else {
            return unreadable_facts();
        };
        let job = match windows_job::open_named_job_object(name) {
            Ok(job) => job,
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => {
                return match windows_job::live_process_start_time(runtime.envelope.pid as u32) {
                    Ok(Some(start_time)) => ProcessFacts {
                        readable: true,
                        leader_present: true,
                        leader_start_time_matches: Some(
                            start_time == runtime.envelope.process_start_time,
                        ),
                        nonce_matches: Some(false),
                        tree_member_count: Some(0),
                    },
                    Ok(None) => ProcessFacts {
                        readable: true,
                        leader_present: false,
                        leader_start_time_matches: None,
                        nonce_matches: None,
                        tree_member_count: Some(0),
                    },
                    Err(_) => unreadable_facts(),
                };
            }
            Err(_) => return unreadable_facts(),
        };
        let ids = match windows_job::process_ids(&job) {
            Ok(ids) => ids,
            Err(_) => return unreadable_facts(),
        };
        let active = match windows_job::active_processes(&job) {
            Ok(active) if active as usize == ids.len() => active,
            _ => return unreadable_facts(),
        };
        let pid = runtime.envelope.pid as u32;
        let member = ids.contains(&pid);
        if member && windows_job::process_id_is_in_job(pid, &job).ok() != Some(true) {
            return unreadable_facts();
        }
        let start_time = match windows_job::live_process_start_time(pid) {
            Ok(start_time) => start_time,
            Err(_) => return unreadable_facts(),
        };
        let Some(start_time) = start_time else {
            return ProcessFacts {
                readable: true,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: Some(active.saturating_sub(u32::from(member))),
            };
        };
        ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(start_time == runtime.envelope.process_start_time),
            nonce_matches: Some(member),
            tree_member_count: Some(active.saturating_sub(u32::from(member))),
        }
    }

    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool> {
        if nonce != launch.nonce {
            return Some(false);
        }
        match windows_job::open_named_job_object(&job_object_name(launch)) {
            Ok(job) => {
                let count = windows_job::active_processes(&job).ok()?;
                if count > 0 {
                    return Some(true);
                }
                drop(job);
                match windows_job::open_named_job_object(&job_object_name(launch)) {
                    Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => Some(false),
                    Ok(reopened) if windows_job::active_processes(&reopened).ok() == Some(0) => {
                        Some(false)
                    }
                    Ok(_) => Some(true),
                    Err(_) => None,
                }
            }
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => Some(false),
            Err(_) => None,
        }
    }

    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError> {
        let mut diagnostics = Vec::new();
        if inspect_outcome(&self.probe(runtime)) != InspectOutcome::Alive {
            return Err(LaunchError::Platform(
                "process tree is not confirmed alive".into(),
            ));
        }
        let ProcessTreeRef::JobObject { name } = &runtime.process_tree else {
            return Err(LaunchError::Platform(
                "runtime process tree is not a Job Object".into(),
            ));
        };
        let job = windows_job::open_named_job_object(name).map_err(|error| {
            LaunchError::Platform(format!(
                "kill_tree phase=open_job failed (job={name:?}, wrapper_pid={}, wrapper_start_time={}): {error}",
                runtime.envelope.pid, runtime.envelope.process_start_time
            ))
        })?;
        let leader = runtime.envelope.pid as u32;
        let ids = windows_job::process_ids(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        let wrapper_start_time = windows_job::live_process_start_time(leader)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        let wrapper_is_member = ids.contains(&leader)
            && windows_job::process_id_is_in_job(leader, &job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
        if !wrapper_is_member || wrapper_start_time != Some(runtime.envelope.process_start_time) {
            return Err(LaunchError::Platform(
                format!(
                    "kill_tree wrapper identity check failed; keep for doctor (runtime_pid={}, expected_start_time={}, observed_start_time={wrapper_start_time:?}, in_job={wrapper_is_member})",
                    runtime.envelope.pid, runtime.envelope.process_start_time
                ),
            ));
        }
        diagnostics.push(format!(
            "phase=identity wrapper_pid={leader} expected_start_time={} observed_start_time={wrapper_start_time:?} in_job={wrapper_is_member}",
            runtime.envelope.process_start_time
        ));
        let membership_started = Instant::now();
        let initial_deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
        let initial_members = loop {
            let members = windows_job::process_ids(&job).map_err(|error| {
                kill_tree_failure(
                    format!("phase=membership_snapshot failed: {error}"),
                    &diagnostics,
                )
            })?;
            let active = windows_job::active_processes(&job).map_err(|error| {
                kill_tree_failure(
                    format!("phase=membership_snapshot active-count failed: {error}"),
                    &diagnostics,
                )
            })?;
            if active as usize == members.len() {
                diagnostics.push(format!(
                    "phase=membership_snapshot waited_ms={} active_processes={active} process_ids={members:?} process_images={:?}",
                    membership_started.elapsed().as_millis(),
                    process_image_snapshot(&members)
                ));
                break members;
            }
            if Instant::now() >= initial_deadline {
                return Err(kill_tree_failure(
                    format!(
                        "phase=membership_snapshot timed_out=true waited_ms={} active_processes={active} process_ids={:?} process_images={:?}; keep for doctor",
                        membership_started.elapsed().as_millis(),
                        members,
                        process_image_snapshot(&members)
                    ),
                    &diagnostics,
                ));
            }
            thread::sleep(Duration::from_millis(20));
        };
        let first_stage_started = Instant::now();
        let mut terminated_pids = Vec::new();
        let mut access_denied_live_pids = Vec::new();
        let mut skipped_wrapper_identity = None;
        for process_id in initial_members.iter().copied() {
            let observed_start_time = if process_id == leader {
                windows_job::live_process_start_time(process_id)
                    .map_err(|error| {
                        kill_tree_failure(
                            format!("phase=first_stage wrapper identity read failed for pid={process_id}: {error}"),
                            &diagnostics,
                        )
                    })?
            } else {
                None
            };
            let is_runtime_wrapper = process_id == leader
                && observed_start_time == Some(runtime.envelope.process_start_time);
            if is_runtime_wrapper {
                skipped_wrapper_identity = Some((process_id, observed_start_time));
                continue;
            }
            let termination = windows_job::terminate_job_member(
                process_id,
                &job,
                KILL_TREE_TERMINATION_EXIT_CODE,
            );
            match termination {
                Ok(true) => terminated_pids.push(process_id),
                Ok(false) => {}
                Err(error) if error.raw_os_error() == Some(5) => {
                    let image = process_image_snapshot(&[process_id]);
                    match windows_job::process_exit_code(process_id) {
                        Ok(None) => diagnostics.push(format!(
                            "phase=first_stage terminate_access_denied_but_exited pid={process_id} image={image:?}"
                        )),
                        Ok(Some(exit_code))
                            if exit_code != windows_job::PROCESS_STILL_ACTIVE =>
                        {
                            diagnostics.push(format!(
                                "phase=first_stage terminate_access_denied_but_exited pid={process_id} image={image:?} exit_code={exit_code}"
                            ));
                        }
                        Ok(Some(exit_code)) => {
                            access_denied_live_pids.push(process_id);
                            diagnostics.push(format!(
                                "phase=first_stage terminate_access_denied_temporarily_unavailable pid={process_id} image={image:?} exit_code={exit_code}; deferred_to_wrapper_exit_and_final_confirmation"
                            ));
                        }
                        Err(check_error) => {
                            access_denied_live_pids.push(process_id);
                            diagnostics.push(format!(
                                "phase=first_stage terminate_access_denied_exit_check_failed pid={process_id} image={image:?} error={check_error}; deferred_to_wrapper_exit_and_final_confirmation"
                            ));
                        }
                    }
                }
                Err(error) => {
                    return Err(kill_tree_failure(
                        format!(
                            "phase=first_stage terminate failed for pid={process_id} image={:?}: {error}",
                            process_image_snapshot(&[process_id])
                        ),
                        &diagnostics,
                    ));
                }
            }
        }
        diagnostics.push(format!(
            "phase=first_stage elapsed_ms={} initial_process_ids={initial_members:?} process_images={:?} wrapper_identity_skipped={skipped_wrapper_identity:?} terminated_pids={terminated_pids:?} access_denied_live_pids={access_denied_live_pids:?}",
            first_stage_started.elapsed().as_millis(),
            process_image_snapshot(&initial_members)
        ));

        // During wrapper cleanup, new measurement children are allowed. Wait
        // only for the authenticated wrapper identity during this phase.
        let wrapper_wait_started = Instant::now();
        let wrapper_deadline = Instant::now() + Duration::from_secs(grace_secs);
        let mut observed_wrapper_start_time = windows_job::live_process_start_time(leader)
            .map_err(|error| {
                kill_tree_failure(
                    format!("phase=wrapper_grace initial identity read failed: {error}"),
                    &diagnostics,
                )
            })?;
        while observed_wrapper_start_time == Some(runtime.envelope.process_start_time)
            && Instant::now() < wrapper_deadline
        {
            thread::sleep(Duration::from_millis(20));
            observed_wrapper_start_time =
                windows_job::live_process_start_time(leader).map_err(|error| {
                    kill_tree_failure(
                        format!("phase=wrapper_grace identity read failed: {error}"),
                        &diagnostics,
                    )
                })?;
        }
        let wrapper_timed_out =
            observed_wrapper_start_time == Some(runtime.envelope.process_start_time);
        diagnostics.push(format!(
            "phase=wrapper_grace wrapper_pid={leader} expected_start_time={} observed_start_time={observed_wrapper_start_time:?} waited_ms={} timed_out={wrapper_timed_out}",
            runtime.envelope.process_start_time,
            wrapper_wait_started.elapsed().as_millis()
        ));
        if wrapper_timed_out {
            let remaining_pids = windows_job::process_ids(&job).unwrap_or_default();
            diagnostics.push(format!(
                "phase=wrapper_timeout_termination exit_code=0x{KILL_TREE_TERMINATION_EXIT_CODE:08x} process_ids={remaining_pids:?} process_images={:?}",
                process_image_snapshot(&remaining_pids)
            ));
            emit_kill_tree_diagnostics(name, &diagnostics);
            windows_job::terminate_job_object(&job, KILL_TREE_TERMINATION_EXIT_CODE).map_err(
                |error| {
                    kill_tree_failure(
                        format!("phase=wrapper_timeout_termination failed: {error}"),
                        &diagnostics,
                    )
                },
            )?;
            return confirm_job_empty(&job, Duration::from_secs(5)).map_err(|error| {
                kill_tree_failure(
                    format!("phase=wrapper_timeout_confirmation failed: {error}"),
                    &diagnostics,
                )
            });
        }

        let drain_started = Instant::now();
        let drain_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < drain_deadline {
            let members = windows_job::process_ids(&job).map_err(|error| {
                kill_tree_failure(
                    format!("phase=post_wrapper_drain member listing failed: {error}"),
                    &diagnostics,
                )
            })?;
            let active = windows_job::active_processes(&job).map_err(|error| {
                kill_tree_failure(
                    format!("phase=post_wrapper_drain active-count failed: {error}"),
                    &diagnostics,
                )
            })?;
            if active == 0 && members.is_empty() {
                diagnostics.push(format!(
                    "phase=post_wrapper_drain elapsed_ms={} active_processes=0 process_ids=[] terminated_pids=[]",
                    drain_started.elapsed().as_millis()
                ));
                emit_kill_tree_diagnostics(name, &diagnostics);
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        let residual = windows_job::process_ids(&job).map_err(|error| {
            kill_tree_failure(
                format!("phase=post_wrapper_drain timed_out=true member listing failed: {error}"),
                &diagnostics,
            )
        })?;
        let residual_active = windows_job::active_processes(&job).map_err(|error| {
            kill_tree_failure(
                format!("phase=post_wrapper_drain active-count failed: {error}"),
                &diagnostics,
            )
        })?;
        if residual_active == 0 && residual.is_empty() {
            diagnostics.push(format!(
                "phase=post_wrapper_drain elapsed_ms={} active_processes=0 process_ids=[] process_images=[]",
                drain_started.elapsed().as_millis()
            ));
            emit_kill_tree_diagnostics(name, &diagnostics);
            return Ok(());
        }
        diagnostics.push(format!(
            "phase=post_wrapper_job_termination timed_out=true elapsed_ms={} active_processes={residual_active} residual_pids={residual:?} process_images={:?} exit_code=0x{KILL_TREE_TERMINATION_EXIT_CODE:08x}",
            drain_started.elapsed().as_millis(),
            process_image_snapshot(&residual)
        ));
        emit_kill_tree_diagnostics(name, &diagnostics);
        windows_job::terminate_job_object(&job, KILL_TREE_TERMINATION_EXIT_CODE).map_err(
            |error| {
                kill_tree_failure(
                    format!("phase=post_wrapper_job_termination failed: {error}"),
                    &diagnostics,
                )
            },
        )?;
        confirm_job_empty(&job, Duration::from_secs(5)).map_err(|error| {
            kill_tree_failure(
                format!("phase=post_wrapper_job_confirmation failed: {error}"),
                &diagnostics,
            )
        })
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
        let job = match windows_job::open_named_job_object(&job_object_name(launch)) {
            Ok(job) => job,
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => return Ok(()),
            Err(error) => return Err(LaunchError::Platform(error.to_string())),
        };
        let deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
        loop {
            let members = windows_job::process_ids(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
            let active = windows_job::active_processes(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
            if active == 0 && members.is_empty() {
                return Ok(());
            }
            if active as usize == members.len() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(LaunchError::Platform(
                    "nonce Job Object membership remained incomplete; keep for doctor".into(),
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
        windows_job::terminate_job_object(&job, KILL_TREE_TERMINATION_EXIT_CODE)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        confirm_job_empty(&job, Duration::from_secs(grace_secs.max(1)))
    }
}

fn process_image_snapshot(process_ids: &[u32]) -> Vec<(u32, String)> {
    process_ids
        .iter()
        .copied()
        .map(|process_id| {
            let image = match windows_job::process_image_name(process_id) {
                Ok(Some(image)) => image,
                Ok(None) => "<exited-or-unavailable>".into(),
                Err(error) => format!("<unavailable: {error}>"),
            };
            (process_id, image)
        })
        .collect()
}

fn kill_tree_failure(message: String, diagnostics: &[String]) -> LaunchError {
    LaunchError::Platform(format!(
        "{message}; kill_tree phase diagnostics: {}",
        diagnostics.join(" | ")
    ))
}

fn emit_kill_tree_diagnostics(job_name: &str, diagnostics: &[String]) {
    eprintln!(
        "windows kill_tree job={job_name:?}: {}",
        diagnostics.join(" | ")
    );
}

fn confirm_job_empty(
    job: &std::os::windows::io::OwnedHandle,
    timeout: Duration,
) -> Result<(), LaunchError> {
    let deadline = Instant::now() + timeout;
    loop {
        let members = windows_job::process_ids(job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        let active = windows_job::active_processes(job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        if active == 0 && members.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(LaunchError::Platform(
                "Job Object members did not clear after termination; keep for doctor".into(),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn unreadable_facts() -> ProcessFacts {
    ProcessFacts {
        readable: false,
        leader_present: false,
        leader_start_time_matches: None,
        nonce_matches: None,
        tree_member_count: None,
    }
}
