#![cfg(windows)]
#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "test-support")]
static FAIL_NEXT_REAPER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "test-support")]
pub fn fail_next_reaper_for_test() {
    FAIL_NEXT_REAPER.store(true, std::sync::atomic::Ordering::SeqCst);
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

pub fn replace_file_atomic(temporary: &Path, target: &Path) -> io::Result<()> {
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
    // SAFETY: both paths are NUL-terminated and remain alive for the call.
    if unsafe {
        MoveFileExW(
            temporary.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct WindowsProcessTree;

pub fn process_tree_port() -> impl ProcessTreePort {
    WindowsProcessTree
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

impl ProcessTreePort for WindowsProcessTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<std::process::Child, LaunchError> {
        let name = job_object_name(launch);
        let job = windows_job::create_named_job_object(&name)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        windows_job::make_job_object_handle_inheritable(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;

        let executable = windows_job::current_executable_path()
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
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
            .envs(&launch.env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = child
            .spawn()
            .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        windows_job::make_job_object_handle_noninheritable(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        drop(job);
        Ok(child)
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
        let job = windows_job::open_named_job_object(name)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        let leader = runtime.envelope.pid as u32;
        let ids = windows_job::process_ids(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        if !ids.contains(&leader)
            || !windows_job::process_id_is_in_job(leader, &job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
            || windows_job::live_process_start_time(leader)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
                != Some(runtime.envelope.process_start_time)
        {
            return Err(LaunchError::Platform(
                "wrapper is no longer an authenticated Job Object member; keep for doctor".into(),
            ));
        }
        let descendants_deadline = Instant::now() + Duration::from_secs(grace_secs);
        loop {
            let members = windows_job::process_ids(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
            let active = windows_job::active_processes(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
            if members.is_empty() && active == 0 {
                return Ok(());
            }
            let descendants = members
                .into_iter()
                .filter(|process_id| *process_id != leader)
                .collect::<Vec<_>>();
            if descendants.is_empty() && active == 1 {
                break;
            }
            if Instant::now() >= descendants_deadline {
                return Err(LaunchError::Platform(
                    "Job Object descendants did not clear before wrapper grace; keep for doctor"
                        .into(),
                ));
            }
            for process_id in descendants {
                windows_job::terminate_job_member(process_id, &job, 1)
                    .map_err(|error| LaunchError::Platform(error.to_string()))?;
            }
            thread::sleep(Duration::from_millis(20));
        }

        // The wrapper gets its full grace interval to observe cancellation,
        // collect measurements, and publish terminal.json after its children exit.
        let wrapper_deadline = Instant::now() + Duration::from_secs(grace_secs);
        while Instant::now() < wrapper_deadline {
            let members = windows_job::process_ids(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
            let active = windows_job::active_processes(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
            if members.is_empty() && active == 0 {
                return Ok(());
            }
            if members.iter().any(|process_id| *process_id != leader) {
                return Err(LaunchError::Platform(
                    "Job Object gained a descendant while wrapper was finishing; keep for doctor"
                        .into(),
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }

        // Only after the wrapper's terminal-write grace expires may the exact
        // process handle be terminated. TerminateJobObject is the final fallback.
        if windows_job::terminate_job_member(leader, &job, 1)
            .map_err(|error| LaunchError::Platform(error.to_string()))?
        {
            let wrapper_deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
            while Instant::now() < wrapper_deadline {
                if windows_job::active_processes(&job)
                    .map_err(|error| LaunchError::Platform(error.to_string()))?
                    == 0
                {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        if windows_job::active_processes(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?
            > 0
        {
            windows_job::terminate_job_object(&job, 1)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
        }
        let final_deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
        while Instant::now() < final_deadline {
            if windows_job::active_processes(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
                == 0
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err(LaunchError::Platform(
            "Job Object members did not exit after final TerminateJobObject; keep for doctor"
                .into(),
        ))
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
        let job = match windows_job::open_named_job_object(&job_object_name(launch)) {
            Ok(job) => job,
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => return Ok(()),
            Err(error) => return Err(LaunchError::Platform(error.to_string())),
        };
        let members = windows_job::process_ids(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        let active = windows_job::active_processes(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        if active == 0 {
            return Ok(());
        }
        if active as usize != members.len() {
            return Err(LaunchError::Platform(
                "Job Object membership is incomplete; keep for doctor".into(),
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(grace_secs);
        while Instant::now() < deadline {
            if windows_job::active_processes(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
                == 0
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        if windows_job::active_processes(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?
            > 0
        {
            windows_job::terminate_job_object(&job, 1)
                .map_err(|error| LaunchError::Platform(error.to_string()))?;
        }
        let deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
        while Instant::now() < deadline {
            if windows_job::active_processes(&job)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
                == 0
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err(LaunchError::Platform(
            "nonce Job Object members did not exit; keep for doctor".into(),
        ))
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
