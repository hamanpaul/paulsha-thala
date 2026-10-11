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
    windows_job::assign_current_process(&job)?;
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
                killed.insert(pid);
                windows_job::terminate_process_id(pid, 1)?;
            }
            return Ok(killed.len() as u32);
        }
        for pid in children {
            if killed.insert(pid) {
                windows_job::terminate_process_id(pid, 1)?;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
}

impl ProcessTreePort for WindowsProcessTree {
    fn spawn_wrapper(&self, launch_path: &str, launch: &LaunchRecord) -> Result<u64, LaunchError> {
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
                &format!("--thala-nonce={}", launch.nonce),
            ])
            .env_clear()
            .envs(&launch.env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = child
            .spawn()
            .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        let pid = child.id();
        let runtime_path = Path::new(launch_path)
            .parent()
            .unwrap_or(Path::new("."))
            .join("runtime.json");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(runtime) = crate::envelope_io::read_json::<RuntimeRecord>(&runtime_path) {
                if runtime.envelope.nonce == launch.nonce
                    && runtime.process_tree == (ProcessTreeRef::JobObject { name: name.clone() })
                {
                    drop(job);
                    return Ok(u64::from(pid));
                }
                let _ = windows_job::terminate_job_object(&job, 1);
                return Err(LaunchError::Platform(
                    "wrapper runtime record does not match the launched Job Object".into(),
                ));
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|error| LaunchError::Platform(error.to_string()))?
            {
                return Err(LaunchError::Spawn(format!(
                    "wrapper exited before runtime.json was written: {status}"
                )));
            }
            if Instant::now() >= deadline {
                return Err(LaunchError::RuntimeRecordTimeout);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
        let ProcessTreeRef::JobObject { name } = &runtime.process_tree else {
            return unreadable_facts();
        };
        let job = match windows_job::open_named_job_object(name) {
            Ok(job) => job,
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => {
                return ProcessFacts {
                    readable: true,
                    leader_present: false,
                    leader_start_time_matches: None,
                    nonce_matches: None,
                    tree_member_count: Some(0),
                }
            }
            Err(_) => return unreadable_facts(),
        };
        let count = windows_job::active_processes(&job).ok();
        let member = windows_job::process_id_is_in_job(runtime.envelope.pid as u32, &job).ok();
        let start_time = windows_job::process_start_time(runtime.envelope.pid as u32).ok();
        if count == Some(0) {
            drop(job);
            return match windows_job::open_named_job_object(name) {
                Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => ProcessFacts {
                    readable: true,
                    leader_present: false,
                    leader_start_time_matches: None,
                    nonce_matches: None,
                    tree_member_count: Some(0),
                },
                Ok(reopened) if windows_job::active_processes(&reopened).ok() == Some(0) => {
                    unreadable_facts()
                }
                Ok(_) | Err(_) => unreadable_facts(),
            };
        }
        ProcessFacts {
            readable: count.is_some() && member.is_some(),
            leader_present: member == Some(true),
            leader_start_time_matches: start_time
                .map(|time| time == runtime.envelope.process_start_time),
            nonce_matches: Some(name.contains(&runtime.envelope.nonce)),
            tree_member_count: count,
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
                        None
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
        for pid in windows_job::process_ids(&job)
            .map_err(|error| LaunchError::Platform(error.to_string()))?
        {
            if pid != runtime.envelope.pid as u32 {
                let _ = windows_job::terminate_process_id(pid, 1);
            }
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
        windows_job::terminate_job_object(&job, 1)
            .map_err(|error| LaunchError::Platform(error.to_string()))
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, _grace_secs: u64) -> Result<(), LaunchError> {
        let job = match windows_job::open_named_job_object(&job_object_name(launch)) {
            Ok(job) => job,
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3)) => return Ok(()),
            Err(error) => return Err(LaunchError::Platform(error.to_string())),
        };
        windows_job::terminate_job_object(&job, 1)
            .map_err(|error| LaunchError::Platform(error.to_string()))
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
