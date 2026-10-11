#![cfg(unix)]
#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::job::{
    inspect_outcome, InspectOutcome, LaunchRecord, ProcessFacts, ProcessTreeRef, RuntimeRecord,
};

use super::{LaunchError, ProcessTreePort};

pub fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and does not dereference pointers.
    unsafe { libc::geteuid() == 0 }
}

pub fn current_uid_gid() -> (u32, u32) {
    // SAFETY: these process identity queries have no preconditions.
    unsafe { (libc::geteuid(), libc::getegid()) }
}

pub fn create_evidence_pipe() -> io::Result<(fs::File, fs::File, String)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let mut descriptors = [-1_i32; 2];
    // SAFETY: descriptors points to two writable integers for pipe2 output.
    if unsafe { libc::pipe2(descriptors.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the write descriptor is a valid descriptor returned by pipe2.
    let flags = unsafe { libc::fcntl(descriptors[1], libc::F_GETFD) };
    if flags == -1
        // SAFETY: F_SETFD updates only the close-on-exec flag on this valid descriptor.
        || unsafe { libc::fcntl(descriptors[1], libc::F_SETFD, flags & !libc::FD_CLOEXEC) } == -1
    {
        let error = io::Error::last_os_error();
        // SAFETY: both descriptors were returned by pipe2 and are closed here on setup failure.
        unsafe {
            libc::close(descriptors[0]);
            libc::close(descriptors[1]);
        }
        return Err(error);
    }
    let handle = descriptors[1].to_string();
    // SAFETY: pipe2 returned unique owned descriptors, transferred to File.
    let reader = unsafe { fs::File::from_raw_fd(descriptors[0]) };
    // SAFETY: pipe2 returned unique owned descriptors, transferred to File.
    let writer = unsafe { fs::File::from_raw_fd(descriptors[1]) };
    let _ = writer.as_raw_fd();
    Ok((reader, writer, handle))
}

pub fn spawn_in_new_session(program: impl AsRef<OsStr>, args: &[&str]) -> io::Result<Child> {
    let mut command = Command::new(program);
    command.args(args);
    install_session_leader(&mut command);
    command.spawn()
}

pub fn install_session_leader(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: this closure calls only async-signal-safe session/process setup
    // functions and returns an OS error without allocating after fork.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

pub fn session_member_count(session_id: u32) -> io::Result<usize> {
    Ok(session_members(session_id)?.len())
}

pub fn kill_session(session_id: u32, grace_secs: u64) -> io::Result<()> {
    terminate_session_members(session_id, None, grace_secs)
}

pub fn reap_current_session_stragglers(grace_secs: u64) -> io::Result<u32> {
    // SAFETY: getpid has no preconditions.
    let current = unsafe { libc::getpid() as u32 };
    let count = session_members(current)?
        .into_iter()
        .filter(|(pid, _)| *pid != current)
        .count() as u32;
    terminate_session_members(current, Some(current), grace_secs)?;
    for pid in session_zombie_children(current)? {
        // SAFETY: waitpid names only this session's zombie child adopted by the wrapper.
        let _ = unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) };
    }
    Ok(count)
}

pub fn process_start_time(pid: u32) -> io::Result<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    parse_proc_stat(&stat)
        .map(|record| record.start_time)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed /proc stat"))
}

fn current_executable_path() -> io::Result<PathBuf> {
    fs::read_link("/proc/self/exe")
}

#[derive(Clone, Copy)]
struct ProcStat {
    parent_pid: u32,
    pgrp: u32,
    session: u32,
    start_time: u64,
    zombie: bool,
}

fn parse_proc_stat(line: &str) -> Option<ProcStat> {
    let close = line.rfind(')')?;
    let fields = line
        .get(close + 1..)?
        .split_ascii_whitespace()
        .collect::<Vec<_>>();
    // `fields[0]` is field 3 (state); session is field 6 and start time is field 22.
    Some(ProcStat {
        zombie: matches!(fields.first().copied()?, "Z" | "X"),
        parent_pid: fields.get(1)?.parse().ok()?,
        pgrp: fields.get(2)?.parse().ok()?,
        session: fields.get(3)?.parse().ok()?,
        start_time: fields.get(19)?.parse().ok()?,
    })
}

fn session_zombie_children(session_id: u32) -> io::Result<Vec<u32>> {
    // SAFETY: getpid has no preconditions.
    let current = unsafe { libc::getpid() as u32 };
    let mut children = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if parse_proc_stat(&stat).is_some_and(|record| {
            record.session == session_id && record.parent_pid == current && record.zombie
        }) {
            children.push(pid);
        }
    }
    Ok(children)
}

fn session_members(session_id: u32) -> io::Result<Vec<(u32, u32)>> {
    let mut members = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let stat = match fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(error),
        };
        if let Some(parsed) = parse_proc_stat(&stat) {
            if parsed.session == session_id && !parsed.zombie {
                members.push((pid, parsed.pgrp));
            }
        }
    }
    Ok(members)
}

fn terminate_session_members(
    session_id: u32,
    keep_pid: Option<u32>,
    grace_secs: u64,
) -> io::Result<()> {
    signal_session_members(session_id, keep_pid, libc::SIGTERM)?;
    let deadline = Instant::now() + Duration::from_secs(grace_secs);
    loop {
        let remaining = session_members(session_id)?
            .into_iter()
            .filter(|(pid, _)| Some(*pid) != keep_pid)
            .collect::<Vec<_>>();
        if remaining.is_empty() || Instant::now() >= deadline {
            if !remaining.is_empty() {
                signal_session_members(session_id, keep_pid, libc::SIGKILL)?;
            }
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn signal_session_members(session_id: u32, keep_pid: Option<u32>, signal: i32) -> io::Result<()> {
    let members = session_members(session_id)?;
    let mut groups = BTreeSet::new();
    for (pid, pgrp) in members {
        if Some(pid) == keep_pid {
            continue;
        }
        if keep_pid == Some(pgrp) {
            // The wrapper and ordinary children share a process group. Signal
            // those children by PID so TERM/KILL cannot take the wrapper down
            // before it writes terminal.json.
            // SAFETY: PID was just observed as a live member of the target session.
            if unsafe { libc::kill(pid as i32, signal) } == -1 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error);
                }
            }
        } else {
            groups.insert(pgrp);
        }
    }
    for group in groups {
        // SAFETY: this process group was observed in the target session.
        if unsafe { libc::kill(-(group as i32), signal) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn process_has_nonce(pid: u32, nonce: &str) -> Option<bool> {
    let bytes = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(bytes.split(|byte| *byte == 0).any(|argument| {
        argument == nonce.as_bytes()
            || argument
                .strip_prefix(b"--thala-nonce=")
                .is_some_and(|value| value == nonce.as_bytes())
    }))
}

fn find_nonce_process(nonce: &str) -> Option<(u32, u32)> {
    fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
        let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
        if process_has_nonce(pid, nonce) != Some(true) {
            return None;
        }
        let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
        let parsed = parse_proc_stat(&stat)?;
        Some((pid, parsed.session))
    })
}

struct UnixProcessTree;

pub fn process_tree_port() -> impl ProcessTreePort {
    UnixProcessTree
}

impl ProcessTreePort for UnixProcessTree {
    fn spawn_wrapper(&self, launch_path: &str, launch: &LaunchRecord) -> Result<u64, LaunchError> {
        let executable =
            current_executable_path().map_err(|error| LaunchError::Platform(error.to_string()))?;
        let mut command = Command::new(executable);
        command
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
        install_session_leader(&mut command);
        let child = command
            .spawn()
            .map_err(|error| LaunchError::Spawn(error.to_string()))?;
        Ok(child.id() as u64)
    }

    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
        let ProcessTreeRef::ProcessGroup { pgid } = runtime.process_tree else {
            return unreadable_facts();
        };
        let pid = runtime.envelope.pid as u32;
        let leader = fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| parse_proc_stat(&stat));
        let count = session_member_count(pgid as u32)
            .ok()
            .map(|count| count as u32);
        let Some(leader) = leader else {
            return ProcessFacts {
                readable: count.is_some(),
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: count,
            };
        };
        ProcessFacts {
            readable: count.is_some(),
            leader_present: true,
            leader_start_time_matches: Some(
                leader.start_time == runtime.envelope.process_start_time,
            ),
            nonce_matches: process_has_nonce(pid, &runtime.envelope.nonce),
            tree_member_count: count,
        }
    }

    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool> {
        if nonce != launch.nonce {
            return Some(false);
        }
        Some(find_nonce_process(nonce).is_some())
    }

    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError> {
        if inspect_outcome(&self.probe(runtime)) != InspectOutcome::Alive {
            return Err(LaunchError::Platform(
                "process tree is not confirmed alive".into(),
            ));
        }
        let ProcessTreeRef::ProcessGroup { pgid } = runtime.process_tree else {
            return Err(LaunchError::Platform(
                "runtime process tree is not a process group".into(),
            ));
        };
        terminate_session_members(pgid as u32, Some(runtime.envelope.pid as u32), grace_secs)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        let leader = runtime.envelope.pid as i32;
        let deadline = Instant::now() + Duration::from_secs(grace_secs);
        while Instant::now() < deadline {
            if !session_members(pgid as u32)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
                .iter()
                .any(|(pid, _)| *pid == leader as u32)
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: the process start time is checked again to avoid signalling a reused PID.
        if process_start_time(leader as u32).ok() == Some(runtime.envelope.process_start_time) {
            // SAFETY: PID identity was revalidated immediately above.
            if unsafe { libc::kill(leader, libc::SIGTERM) } == -1 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(LaunchError::Platform(error.to_string()));
                }
            }
            let deadline = Instant::now() + Duration::from_millis(200);
            while Instant::now() < deadline {
                if !session_members(pgid as u32)
                    .map_err(|error| LaunchError::Platform(error.to_string()))?
                    .iter()
                    .any(|(pid, _)| *pid == leader as u32)
                {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
            if process_start_time(leader as u32).ok() == Some(runtime.envelope.process_start_time) {
                // SAFETY: identity was rechecked immediately before the signal.
                let _ = unsafe { libc::kill(leader, libc::SIGKILL) };
            }
        }
        Ok(())
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
        let Some((_, session)) = find_nonce_process(&launch.nonce) else {
            return Ok(());
        };
        terminate_session_members(session, None, grace_secs)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        Ok(())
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

pub fn set_owner(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: path is a valid NUL-terminated filesystem path; uid/gid are scalar IDs.
    if unsafe { libc::chown(path.as_ptr(), uid, gid) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
