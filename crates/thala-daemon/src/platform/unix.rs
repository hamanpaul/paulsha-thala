#![cfg(unix)]
#![allow(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CString, OsStr};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicPtr, AtomicU8, Ordering};
use std::thread;
use std::time::{Duration, Instant};

// 就緒通知只縮短等待。喚醒後由原本的迴圈檢查資料、結束狀態與期限。
#[cfg(target_os = "linux")]
pub(crate) fn wait_io(
    fd: &impl std::os::fd::AsFd,
    flags: rustix::event::PollFlags,
    timeout: Duration,
) {
    use rustix::event::{poll, PollFd, Timespec};
    let duration = Timespec::try_from(timeout).expect("輪詢間隔不超過 10 ms");
    if poll(&mut [PollFd::new(fd, flags)], Some(&duration)).is_err() {
        thread::sleep(timeout);
    }
}

#[cfg(feature = "test-support")]
static TEST_WRAPPER_NONCES: std::sync::OnceLock<std::sync::Mutex<BTreeSet<String>>> =
    std::sync::OnceLock::new();
#[cfg(feature = "test-support")]
static FAIL_NEXT_REAPER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "test-support")]
pub fn authorize_test_wrapper_reaper(nonce: &str) {
    TEST_WRAPPER_NONCES
        .get_or_init(|| std::sync::Mutex::new(BTreeSet::new()))
        .lock()
        .expect("test wrapper nonce set is not poisoned")
        .insert(nonce.to_owned());
}

#[cfg(feature = "test-support")]
fn test_wrapper_nonce_authorized(nonce: &str) -> bool {
    TEST_WRAPPER_NONCES
        .get()
        .is_some_and(|nonces| nonces.lock().is_ok_and(|nonces| nonces.contains(nonce)))
}

#[cfg(feature = "test-support")]
pub fn fail_next_reaper_for_test() {
    FAIL_NEXT_REAPER.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// 主機暫時無法建立行程（fork／spawn 回 EAGAIN，例如 PID 耗盡）。只認 errno，不看訊息文字：
/// 訊息相同但沒有 errno 的錯誤、以及 EPERM／ENOENT／ENOMEM 等其他原因都不算（V1 fail-closed）。
/// 呼叫端必須自己確認錯誤來自具名的建立行程呼叫點，本函式不判定來源。
pub fn is_process_creation_unavailable(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EAGAIN)
}

/// Run a serializable measurement as the Core UID and return only a complete JSON result.
pub fn run_as_uid<T>(uid: u32, gid: u32, operation: impl FnOnce() -> io::Result<T>) -> io::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    use std::os::fd::{FromRawFd, OwnedFd};

    let mut descriptors = [-1_i32; 2];
    // SAFETY: descriptors points to two writable integers for pipe output.
    if unsafe { libc::pipe2(descriptors.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fork has no pointer preconditions; the two descriptors are valid.
    let child = unsafe { libc::fork() };
    if child == -1 {
        let error = io::Error::last_os_error();
        // SAFETY: both pipe descriptors are owned by this process on fork failure.
        unsafe {
            libc::close(descriptors[0]);
            libc::close(descriptors[1]);
        }
        return Err(error);
    }
    if child == 0 {
        // SAFETY: the child closes its unused reader descriptor.
        unsafe { libc::close(descriptors[0]) };
        let result = (|| {
            // SAFETY: setgroups, setgid, and setuid change only this forked child.
            if unsafe { libc::setgroups(0, std::ptr::null()) } == -1 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the scalar group ID is supplied by validated daemon configuration.
            if unsafe { libc::setgid(gid) } == -1 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the scalar user ID is supplied by validated daemon configuration.
            if unsafe { libc::setuid(uid) } == -1 {
                return Err(io::Error::last_os_error());
            }
            operation()
        })()
        .map_err(|error| error.to_string());
        let bytes = serde_json::to_vec(&result).unwrap_or_default();
        let mut offset = 0;
        while offset < bytes.len() {
            // SAFETY: the remaining byte slice is readable and the descriptor is
            // the valid pipe writer created immediately before fork.
            let written = unsafe {
                libc::write(
                    descriptors[1],
                    bytes[offset..].as_ptr().cast(),
                    bytes.len() - offset,
                )
            };
            if written <= 0 {
                break;
            }
            offset += written as usize;
        }
        // SAFETY: the child owns its writer descriptor.
        unsafe {
            libc::close(descriptors[1]);
            libc::_exit(0);
        }
    }

    // SAFETY: the parent closes its unused writer descriptor.
    unsafe { libc::close(descriptors[1]) };
    // SAFETY: the reader descriptor is uniquely owned by this parent.
    let reader = unsafe { OwnedFd::from_raw_fd(descriptors[0]) };
    let mut file = std::fs::File::from(reader);
    let mut bytes = Vec::new();
    if let Err(error) = file
        .by_ref()
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
    {
        // SAFETY: this is the exact child returned by fork and may still be blocked writing.
        unsafe { libc::kill(child as i32, libc::SIGKILL) };
        let mut status = 0;
        // SAFETY: waitpid waits for the exact child returned by fork.
        unsafe { libc::waitpid(child, &mut status, 0) };
        return Err(error);
    }
    if bytes.len() > 64 * 1024 * 1024 {
        // SAFETY: this is the exact child returned by fork and may still be blocked writing.
        unsafe { libc::kill(child as i32, libc::SIGKILL) };
        let mut status = 0;
        // SAFETY: waitpid waits for the exact child returned by fork.
        unsafe { libc::waitpid(child, &mut status, 0) };
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Core-UID measurement result exceeds 64 MiB",
        ));
    }
    let mut status = 0;
    // SAFETY: waitpid waits for the exact child returned by fork.
    if unsafe { libc::waitpid(child, &mut status, 0) } == -1 {
        return Err(io::Error::last_os_error());
    }
    if !libc::WIFEXITED(status) || libc::WEXITSTATUS(status) != 0 {
        return Err(io::Error::other("Core-UID measurement process failed"));
    }
    let result: Result<T, String> = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    result.map_err(io::Error::other)
}

use thala_domain::job::{
    inspect_outcome, InspectOutcome, LaunchRecord, ProcessFacts, ProcessTreeRef, RuntimeRecord,
};

use super::{LaunchError, ProcessTreePort};

static DAEMON_SHUTDOWN_SIGNALS: AtomicU8 = AtomicU8::new(0);
static DAEMON_READY_PATH: AtomicPtr<libc::c_char> = AtomicPtr::new(std::ptr::null_mut());

extern "C" fn daemon_shutdown_signal_handler(_signal: libc::c_int) {
    if DAEMON_SHUTDOWN_SIGNALS.fetch_add(1, Ordering::Relaxed) > 0 {
        let path = DAEMON_READY_PATH.load(Ordering::Relaxed);
        if !path.is_null() {
            // SAFETY: the CString is leaked before handler installation and
            // unlink is async-signal-safe; no job process is touched here.
            unsafe { libc::unlink(path) };
        }
        // SAFETY: _exit is async-signal-safe and the second signal must bypass
        // ordinary shutdown after removing the stale readiness marker.
        unsafe { libc::_exit(0) };
    }
}

/// Register the daemon's first-signal shutdown request and second-signal fast exit.
pub fn install_daemon_shutdown_handlers(ready_path: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let ready_path = CString::new(ready_path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ready path contains NUL"))?;
    DAEMON_READY_PATH.store(ready_path.into_raw(), Ordering::Release);
    DAEMON_SHUTDOWN_SIGNALS.store(0, Ordering::Relaxed);
    // SAFETY: sigaction is a plain C struct; zero initializes its optional fields
    // before the mask, flags, and handler are assigned below.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = daemon_shutdown_signal_handler as *const () as usize;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: action.sa_mask is a valid writable signal set.
    if unsafe { libc::sigemptyset(&mut action.sa_mask) } == -1 {
        return Err(io::Error::last_os_error());
    }
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: action is initialized and remains live for the syscall.
        if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn shutdown_requested() -> bool {
    DAEMON_SHUTDOWN_SIGNALS.load(Ordering::Acquire) > 0
}

/// Ask the identified Core process to stop without touching job process groups.
pub fn send_sigterm(pid: u32) -> io::Result<()> {
    // SAFETY: kill receives the positive PID from the daemon's Core identity record.
    if unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == -1 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        }
    } else {
        Ok(())
    }
}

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

/// Drop a container job to `uid`/`gid` and clear supplementary groups.
///
/// `CommandExt::uid`/`gid` do not clear supplementary groups, and `groups()` is
/// still unstable. The child therefore runs the same `setgroups(0, NULL)`,
/// `setgid`, `setuid` sequence as `run_as_uid`. The existing call at the
/// measurement path is left unchanged.
pub fn apply_container_job_credentials(command: &mut Command, uid: u32, gid: u32) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before exec. It calls only
    // async-signal-safe credential calls and does not allocate. A count of zero
    // means the null group list is not read. The same sequence is the container
    // job drop; `run_as_uid`'s call is a different function and is not edited.
    unsafe {
        command.pre_exec(move || {
            if libc::setgroups(0, std::ptr::null()) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::setgid(gid) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::setuid(uid) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Reap one child of this process without blocking.
///
/// `true` means no child was ready (`0`) or this process has no children (`ECHILD`).
pub fn reap_one_child_is_idle() -> bool {
    let mut status = 0;
    // SAFETY: `status` is a writable int that outlives the call. `waitpid(-1, WNOHANG)`
    // reaps one child of this process or reports that none is ready.
    let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
    pid <= 0
}

#[cfg(feature = "test-support")]
pub fn session_member_count(session_id: u32) -> io::Result<usize> {
    Ok(tree_members(session_id, session_id)?.len())
}

#[cfg(feature = "test-support")]
pub fn kill_session(session_id: u32, nonce: &str, grace_secs: u64) -> io::Result<()> {
    let identity = read_identity(session_id)?
        .filter(|identity| identity.session == session_id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "session leader is absent"))?;
    if !process_has_nonce(session_id, nonce)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "session leader nonce does not match",
        ));
    }
    terminate_confirmed_tree(identity, nonce, grace_secs, true)?;
    Ok(())
}

/// 對整個程序群組直接送 SIGKILL（不另起程序）；失敗回 `io::Error`。
pub(crate) fn kill_process_group(group_id: u32) -> io::Result<()> {
    // SAFETY: 呼叫端傳入自己以 process_group(0) 建立的子程序群組，只對群組發訊號。
    if unsafe { libc::kill(-(group_id as i32), libc::SIGKILL) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(feature = "test-support")]
pub fn kill_test_process_group(group_id: u32) -> io::Result<()> {
    kill_process_group(group_id)?;
    // 只有另開 session 的測試會緊接著檢查存活數。技能測試自行處理群組的期限。
    if !matches!(read_proc_stat(group_id)?, Some(stat) if stat.session == group_id) {
        return Ok(());
    }
    // SIGKILL 只保證已送出。等同組成員退出，保留主程序給持有 Child 的測試回收。
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_map()?
        .values()
        .any(|stat| stat.session == group_id && stat.pgrp == group_id && !stat.zombie)
    {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "測試程序群組未在期限內退出",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(feature = "test-support")]
pub fn kill_test_session(session_id: u32, grace_secs: u64) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
    loop {
        for member in tree_members(session_id, session_id)? {
            let Some(current) = read_identity(member.pid)? else {
                continue;
            };
            if current != member || member.session != session_id {
                continue;
            }
            // SAFETY: PID/start time/session were revalidated for this isolated test session.
            if unsafe { libc::kill(member.pid as i32, libc::SIGKILL) } == -1 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error);
                }
            }
        }
        if tree_members(session_id, session_id)?.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "test process session did not become empty",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn reap_current_session_stragglers(launch: &LaunchRecord, grace_secs: u64) -> io::Result<u32> {
    #[cfg(feature = "test-support")]
    if FAIL_NEXT_REAPER.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Err(io::Error::other("injected process-tree reap failure"));
    }
    // SAFETY: getpid has no preconditions.
    let current = unsafe { libc::getpid() as u32 };
    let wrapper_identity = read_identity(current)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wrapper identity is absent"))?;
    let invocation_matches = process_is_wrapper(current, &launch.nonce)?;
    #[cfg(feature = "test-support")]
    // A child integration-test process cannot carry production wrapper argv;
    // require an exact nonce marker and fresh session-leader identity instead.
    let test_wrapper_matches = test_wrapper_nonce_authorized(&launch.nonce);
    #[cfg(not(feature = "test-support"))]
    let test_wrapper_matches = false;
    if !invocation_matches && !test_wrapper_matches {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "straggler cleanup caller is not the authenticated wrapper",
        ));
    }
    if wrapper_identity.session != current || wrapper_identity.pgrp != current {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "straggler cleanup caller is not a session leader",
        ));
    }
    let grace_deadline = Instant::now() + Duration::from_secs(grace_secs);
    loop {
        reap_adopted_children(current)?;
        if tree_members(current, current)?.is_empty() {
            return Ok(0);
        }
        if Instant::now() >= grace_deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let identity = read_identity(current)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wrapper identity is absent"))?;
    let nonce_matches = process_has_nonce(current, &launch.nonce)?;
    #[cfg(not(feature = "test-support"))]
    if !nonce_matches {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrapper nonce does not match launch record",
        ));
    }
    #[cfg(feature = "test-support")]
    if !nonce_matches && identity.session == current && !test_wrapper_matches {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "session leader nonce does not match launch record",
        ));
    }
    reap_session_descendants(current, identity, &launch.nonce, grace_secs, nonce_matches)
}

fn reap_session_descendants(
    wrapper_pid: u32,
    identity: ProcIdentity,
    nonce: &str,
    grace_secs: u64,
    require_nonce: bool,
) -> io::Result<u32> {
    let mut killed = BTreeSet::new();
    killed.extend(signal_tree(identity, nonce, libc::SIGTERM, require_nonce)?);
    let term_deadline = Instant::now() + Duration::from_secs(grace_secs);
    while Instant::now() < term_deadline {
        reap_adopted_children(wrapper_pid)?;
        if tree_members(wrapper_pid, identity.session)?.is_empty() {
            return Ok(killed.len() as u32);
        }
        thread::sleep(Duration::from_millis(20));
    }
    killed.extend(signal_tree(identity, nonce, libc::SIGKILL, require_nonce)?);
    let kill_deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
    loop {
        reap_adopted_children(wrapper_pid)?;
        if tree_members(wrapper_pid, identity.session)?.is_empty() {
            return Ok(killed.len() as u32);
        }
        if Instant::now() >= kill_deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "straggler process tree did not become empty after SIGKILL",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(feature = "test-support")]
pub fn reap_test_wrapper_stragglers(
    wrapper_pid: u32,
    nonce: &str,
    grace_secs: u64,
) -> io::Result<u32> {
    let identity = read_identity(wrapper_pid)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "test wrapper is absent"))?;
    if identity.session != wrapper_pid
        || identity.pgrp != wrapper_pid
        || !process_is_wrapper(wrapper_pid, nonce)?
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "test process is not the named session wrapper",
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(grace_secs);
    loop {
        reap_adopted_children(wrapper_pid)?;
        if tree_members(wrapper_pid, wrapper_pid)?.is_empty() {
            return Ok(0);
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    reap_session_descendants(wrapper_pid, identity, nonce, grace_secs, true)
}

pub fn process_start_time(pid: u32) -> io::Result<u64> {
    read_proc_stat(pid)?
        .map(|record| record.start_time)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "process disappeared"))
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

/// Session and process group are used only for initial tree membership. Once a
/// member is observed, PID plus start time identify that process incarnation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ProcIdentity {
    pid: u32,
    start_time: u64,
    pgrp: u32,
    session: u32,
}

fn parse_proc_stat(line: &str) -> Option<ProcStat> {
    let close = line.rfind(')')?;
    let mut fields = line.get(close + 1..)?.split_ascii_whitespace();
    // 從第 3 欄狀態讀至第 6 欄 session，接著跳過第 7 至 21 欄。
    Some(ProcStat {
        zombie: matches!(fields.next()?, "Z" | "X"),
        parent_pid: fields.next()?.parse().ok()?,
        pgrp: fields.next()?.parse().ok()?,
        session: fields.next()?.parse().ok()?,
        start_time: fields.nth(15)?.parse().ok()?,
    })
}

fn read_identity(pid: u32) -> io::Result<Option<ProcIdentity>> {
    let Some(parsed) = read_proc_stat(pid)? else {
        return Ok(None);
    };
    if parsed.zombie {
        return Ok(None);
    }
    Ok(Some(ProcIdentity {
        pid,
        start_time: parsed.start_time,
        pgrp: parsed.pgrp,
        session: parsed.session,
    }))
}

fn read_proc_stat(pid: u32) -> io::Result<Option<ProcStat>> {
    let path = format!("/proc/{pid}/stat");
    parse_proc_stat_retry(pid, &path, || read_proc_text(&path))
}

/// procfs 檔案沒有可用的長度。當成串流讀到 EOF，省去預估大小的查詢與定位。
pub(crate) fn open_proc(path: impl AsRef<Path>) -> io::Result<impl Read> {
    Ok(fs::File::open(path)?.take(u64::MAX))
}

pub(crate) fn read_proc_bytes(path: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(512);
    open_proc(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// 核心把程序名稱截成 15 位元組，可能切在多位元組字元中間；其餘欄位皆為 ASCII，
/// 因此以替代字元讀取是安全的。
fn read_proc_text(path: &str) -> io::Result<String> {
    Ok(String::from_utf8(read_proc_bytes(path)?)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

fn parse_proc_stat_retry(
    pid: u32,
    path: &str,
    mut read_stat: impl FnMut() -> io::Result<String>,
) -> io::Result<Option<ProcStat>> {
    for attempt in 0..2 {
        let stat = match read_stat() {
            Ok(stat) => stat,
            Err(error) if process_entry_disappeared(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        if let Some(parsed) = parse_proc_stat(&stat) {
            return Ok(Some(parsed));
        }
        if attempt == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("malformed {path} after retry for pid {pid}"),
    ))
}

fn process_entry_disappeared(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

fn process_map() -> io::Result<BTreeMap<u32, ProcStat>> {
    let mut processes = BTreeMap::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(parsed) = read_proc_stat(pid)? else {
            continue;
        };
        processes.insert(pid, parsed);
    }
    Ok(processes)
}

/// Live members are session members plus every descendant adopted by the wrapper,
/// even after that descendant creates a new session. The wrapper itself is excluded.
fn tree_members(wrapper_pid: u32, session_id: u32) -> io::Result<Vec<ProcIdentity>> {
    let processes = process_map()?;
    let mut descendants = BTreeSet::from([wrapper_pid]);
    loop {
        let before = descendants.len();
        for (&pid, stat) in &processes {
            if descendants.contains(&stat.parent_pid) {
                descendants.insert(pid);
            }
        }
        if before == descendants.len() {
            break;
        }
    }
    Ok(processes
        .into_iter()
        .filter(|(pid, stat)| {
            *pid != wrapper_pid
                && !stat.zombie
                && (stat.session == session_id || descendants.contains(pid))
        })
        .map(|(pid, stat)| ProcIdentity {
            pid,
            start_time: stat.start_time,
            pgrp: stat.pgrp,
            session: stat.session,
        })
        .collect())
}

fn process_has_nonce(pid: u32, nonce: &str) -> io::Result<bool> {
    let bytes = match read_proc_bytes(&format!("/proc/{pid}/cmdline")) {
        Ok(bytes) => bytes,
        Err(error) if process_entry_disappeared(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    let argv_matches = bytes.split(|byte| *byte == 0).any(|argument| {
        argument
            .strip_prefix(b"--thala-nonce=")
            .is_some_and(|value| value == nonce.as_bytes())
    });
    if argv_matches {
        return Ok(true);
    }
    #[cfg(feature = "test-support")]
    if test_wrapper_nonce_authorized(nonce) {
        return Ok(read_identity(pid)?.is_some_and(|identity| {
            identity.pid == identity.pgrp && identity.pid == identity.session
        }));
    }
    Ok(false)
}

fn find_nonce_process(nonce: &str) -> io::Result<Option<ProcIdentity>> {
    let processes = process_map()?;
    let mut found = None;
    for (&pid, stat) in &processes {
        if stat.zombie || !process_has_nonce(pid, nonce)? {
            continue;
        }
        let identity = ProcIdentity {
            pid,
            start_time: stat.start_time,
            pgrp: stat.pgrp,
            session: stat.session,
        };
        if found.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "nonce matched more than one process",
            ));
        }
        found = Some(identity);
    }
    Ok(found)
}

fn nonce_scan_result(scan: io::Result<Option<ProcIdentity>>) -> Option<bool> {
    scan.ok().map(|identity| identity.is_some())
}

fn wrapper_still_matches(
    identity: ProcIdentity,
    nonce: &str,
    require_nonce: bool,
) -> io::Result<()> {
    let current = read_identity(identity.pid)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wrapper process is absent"))?;
    if current != identity || (require_nonce && !process_has_nonce(identity.pid, nonce)?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrapper identity no longer matches launch record",
        ));
    }
    Ok(())
}

fn signal_tree(
    wrapper: ProcIdentity,
    nonce: &str,
    signal: i32,
    require_nonce: bool,
) -> io::Result<BTreeSet<ProcIdentity>> {
    wrapper_still_matches(wrapper, nonce, require_nonce)?;
    let snapshot = tree_members(wrapper.pid, wrapper.session)?;
    let mut signalled = BTreeSet::new();
    for member in snapshot {
        // The wrapper may exit naturally when its last child receives SIGTERM.
        // Authenticate the wrapper before taking this snapshot, then validate
        // each member by PID and start time before signalling it. This avoids
        // requiring a still-live leader and does not lose members that changed
        // process group or session after initial discovery.
        let Some(current) = read_identity(member.pid)? else {
            continue;
        };
        if !same_process_incarnation(current, member) {
            continue;
        }
        // SAFETY: the wrapper authenticated this tree snapshot and the target
        // PID/start time still identify the captured process incarnation.
        if unsafe { libc::kill(member.pid as i32, signal) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        } else {
            signalled.insert(member);
        }
    }
    Ok(signalled)
}

// R40: only authenticated wrappers may reap their adopted zombies.
// The active Command child is always excluded: Child::try_wait owns its status.
#[cfg(target_os = "linux")]
pub(crate) fn reap_capture_adopted_children(nonce: &str, main_pid: u32) -> io::Result<()> {
    // SAFETY: getpid has no preconditions.
    let current = unsafe { libc::getpid() as u32 };
    let identity = read_identity(current)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wrapper identity is absent"))?;
    let invocation_matches = process_is_wrapper(current, nonce)?;
    #[cfg(feature = "test-support")]
    let test_wrapper_matches = test_wrapper_nonce_authorized(nonce);
    #[cfg(not(feature = "test-support"))]
    let test_wrapper_matches = false;
    if (!invocation_matches && !test_wrapper_matches)
        || identity.session != current
        || identity.pgrp != current
        || (!process_has_nonce(current, nonce)? && !test_wrapper_matches)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "capture reap caller is not the authenticated session-leading wrapper",
        ));
    }
    let child = read_proc_stat(main_pid)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "capture child is absent"))?;
    if main_pid == current || child.parent_pid != current {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "capture main PID is not a direct child of the wrapper",
        ));
    }
    reap_adopted_children_except(current, Some(main_pid))
}

fn reap_adopted_children(wrapper_pid: u32) -> io::Result<()> {
    reap_adopted_children_except(wrapper_pid, None)
}

fn reap_adopted_children_except(wrapper_pid: u32, preserved_pid: Option<u32>) -> io::Result<()> {
    let processes = process_map()?;
    for (&pid, stat) in &processes {
        if stat.parent_pid != wrapper_pid || !stat.zombie || Some(pid) == preserved_pid {
            continue;
        }
        let mut status = 0;
        // SAFETY: this PID is a zombie direct child adopted by this wrapper.
        let waited = unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) };
        if waited == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ECHILD) {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn terminate_confirmed_tree(
    wrapper: ProcIdentity,
    nonce: &str,
    grace_secs: u64,
    require_nonce: bool,
) -> io::Result<BTreeSet<ProcIdentity>> {
    let mut killed = BTreeSet::new();
    // Keep the exact identities of every process positively observed below
    // the authenticated wrapper. A setsid descendant may be reparented as
    // soon as the wrapper exits, so rediscovering only by parent links loses it.
    let mut tracked = BTreeSet::new();
    // Stage one is a single signal to the member snapshot taken now. The
    // wrapper itself remains alive to observe cancellation and write terminal.
    killed.extend(signal_session_snapshot(
        wrapper,
        nonce,
        libc::SIGTERM,
        require_nonce,
        false,
        &mut tracked,
    )?);
    let wrapper_deadline = Instant::now() + Duration::from_secs(grace_secs);
    while read_identity(wrapper.pid)? == Some(wrapper) && Instant::now() < wrapper_deadline {
        tracked.extend(tree_members(wrapper.pid, wrapper.session)?);
        thread::sleep(Duration::from_millis(20));
    }

    if read_identity(wrapper.pid)? == Some(wrapper) {
        // The wrapper used its full cleanup grace. Now terminate the complete
        // current tree, wait briefly for TERM handlers, then force survivors.
        killed.extend(signal_session_snapshot(
            wrapper,
            nonce,
            libc::SIGTERM,
            require_nonce,
            true,
            &mut tracked,
        )?);
        let term_deadline = Instant::now() + Duration::from_secs(grace_secs.max(1));
        while read_identity(wrapper.pid)? == Some(wrapper) && Instant::now() < term_deadline {
            tracked.extend(tree_members(wrapper.pid, wrapper.session)?);
            thread::sleep(Duration::from_millis(20));
        }
        killed.extend(signal_session_snapshot(
            wrapper,
            nonce,
            libc::SIGKILL,
            require_nonce,
            true,
            &mut tracked,
        )?);
        signal_tracked_members(&tracked, libc::SIGKILL, &mut killed)?;
        return confirm_unix_tree_empty(wrapper, Duration::from_secs(5), &mut killed, &tracked);
    }

    // New children started by wrapper cleanup are allowed. Once the wrapper
    // exits, give its remaining members up to five seconds to finish naturally.
    // Continue collecting while the wrapper is alive so that cleanup children
    // are retained before their parent can disappear.
    let drain_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < drain_deadline {
        let members = tree_members(wrapper.pid, wrapper.session)?;
        tracked.extend(members.iter().copied());
        if members.is_empty() && !tracked_members_alive(&tracked)? {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if !tree_members(wrapper.pid, wrapper.session)?.is_empty() {
        killed.extend(signal_session_snapshot(
            wrapper,
            nonce,
            libc::SIGKILL,
            require_nonce,
            false,
            &mut tracked,
        )?);
    }
    signal_tracked_members(&tracked, libc::SIGKILL, &mut killed)?;
    confirm_unix_tree_empty(wrapper, Duration::from_secs(5), &mut killed, &tracked)
}

fn signal_session_snapshot(
    wrapper: ProcIdentity,
    nonce: &str,
    signal: i32,
    require_nonce: bool,
    include_wrapper: bool,
    tracked: &mut BTreeSet<ProcIdentity>,
) -> io::Result<BTreeSet<ProcIdentity>> {
    if include_wrapper {
        if let Err(error) = wrapper_still_matches(wrapper, nonce, require_nonce) {
            if read_identity(wrapper.pid)? == Some(wrapper) {
                return Err(error);
            }
        }
    }
    let mut snapshot = tree_members(wrapper.pid, wrapper.session)?;
    if include_wrapper && read_identity(wrapper.pid)? == Some(wrapper) {
        snapshot.push(wrapper);
    }
    let mut signalled = BTreeSet::new();
    for member in snapshot {
        tracked.insert(member);
        let Some(current) = read_identity(member.pid)? else {
            continue;
        };
        if !same_process_incarnation(current, member) {
            continue;
        }
        // SAFETY: this member was taken from the authenticated wrapper tree or
        // session snapshot and its PID/start-time identity was revalidated.
        if unsafe { libc::kill(member.pid as i32, signal) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        } else {
            signalled.insert(member);
        }
    }
    Ok(signalled)
}

fn tracked_members_alive(tracked: &BTreeSet<ProcIdentity>) -> io::Result<bool> {
    for member in tracked {
        if read_identity(member.pid)?
            .is_some_and(|current| same_process_incarnation(current, *member))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn signal_tracked_members(
    tracked: &BTreeSet<ProcIdentity>,
    signal: i32,
    signalled: &mut BTreeSet<ProcIdentity>,
) -> io::Result<()> {
    for member in tracked {
        if !read_identity(member.pid)?
            .is_some_and(|current| same_process_incarnation(current, *member))
        {
            continue;
        }
        // SAFETY: each retained PID/start-time identity is checked immediately
        // before signalling, so a reused PID is never targeted. Session and
        // process-group changes do not invalidate a positively identified member.
        if unsafe { libc::kill(member.pid as i32, signal) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        } else {
            signalled.insert(*member);
        }
    }
    Ok(())
}

fn same_process_incarnation(current: ProcIdentity, tracked: ProcIdentity) -> bool {
    current.pid == tracked.pid && current.start_time == tracked.start_time
}

fn confirm_unix_tree_empty(
    wrapper: ProcIdentity,
    timeout: Duration,
    killed: &mut BTreeSet<ProcIdentity>,
    tracked: &BTreeSet<ProcIdentity>,
) -> io::Result<BTreeSet<ProcIdentity>> {
    let deadline = Instant::now() + timeout;
    loop {
        let wrapper_alive = read_identity(wrapper.pid)? == Some(wrapper);
        let members = tree_members(wrapper.pid, wrapper.session)?;
        if !wrapper_alive && members.is_empty() && !tracked_members_alive(tracked)? {
            return Ok(std::mem::take(killed));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "process tree did not become empty after termination",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn process_is_wrapper(pid: u32, nonce: &str) -> io::Result<bool> {
    let bytes = match read_proc_bytes(&format!("/proc/{pid}/cmdline")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let arguments = bytes
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .collect::<Vec<_>>();
    let argv_matches = arguments.iter().any(|argument| *argument == b"job-wrapper")
        && arguments.iter().any(|argument| *argument == b"--launch")
        && arguments.iter().any(|argument| {
            argument
                .strip_prefix(b"--thala-nonce=")
                .is_some_and(|value| value == nonce.as_bytes())
        });
    if argv_matches {
        return Ok(true);
    }
    #[cfg(feature = "test-support")]
    if test_wrapper_nonce_authorized(nonce) {
        return Ok(read_identity(pid)?.is_some_and(|identity| {
            identity.pid == identity.pgrp && identity.pid == identity.session
        }));
    }
    Ok(false)
}

/// The daemon's Unix process-tree port. `inherited_env` is the daemon's machine environment
/// (`DaemonConfig.inherited_env`); only `spawn_wrapper` reads it. Probe, nonce, and kill operations
/// ignore it, so a caller that never spawns a wrapper may pass an empty map.
struct UnixProcessTree {
    inherited_env: BTreeMap<String, String>,
}

pub fn process_tree_port(inherited_env: BTreeMap<String, String>) -> impl ProcessTreePort {
    UnixProcessTree { inherited_env }
}

/// Spawns `<executable> job-wrapper ...` in a new session. The wrapper's environment is
/// `inherited_env` with `launch.env` laid over it (m3-wp7-r10-rulings). The wrapper's own stderr is
/// appended to `<runtime_dir>/wrapper.stderr.log` (diagnostic only; never authority).
pub fn spawn_wrapper_with_executable(
    executable: &Path,
    launch_path: &str,
    config_path: &str,
    launch: &LaunchRecord,
    inherited_env: &BTreeMap<String, String>,
) -> Result<Child, LaunchError> {
    let stderr_log = crate::launch::open_wrapper_stderr_log(Path::new(launch_path))
        .map_err(|error| LaunchError::Platform(format!("wrapper stderr log: {error}")))?;
    let mut command = Command::new(executable);
    command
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
    install_session_leader(&mut command);
    command
        .spawn()
        .map_err(|error| LaunchError::Spawn(error.to_string()))
}

impl ProcessTreePort for UnixProcessTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError> {
        let executable =
            current_executable_path().map_err(|error| LaunchError::Platform(error.to_string()))?;
        spawn_wrapper_with_executable(
            &executable,
            launch_path,
            config_path,
            launch,
            &self.inherited_env,
        )
    }

    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts {
        let ProcessTreeRef::ProcessGroup { pgid } = runtime.process_tree else {
            return unreadable_facts();
        };
        let pid = runtime.envelope.pid as u32;
        let count = match tree_members(pid, pgid as u32) {
            Ok(members) => Some(members.len() as u32),
            Err(_) => return unreadable_facts(),
        };
        let leader = match read_identity(pid) {
            Ok(leader) => leader,
            Err(_) => return unreadable_facts(),
        };
        let Some(leader) = leader else {
            return ProcessFacts {
                readable: true,
                leader_present: false,
                leader_start_time_matches: None,
                nonce_matches: None,
                tree_member_count: count,
            };
        };
        let nonce_matches = match process_has_nonce(pid, &runtime.envelope.nonce) {
            Ok(matches) => Some(matches),
            Err(_) => return unreadable_facts(),
        };
        ProcessFacts {
            readable: true,
            leader_present: true,
            leader_start_time_matches: Some(
                leader.start_time == runtime.envelope.process_start_time
                    && leader.session == pgid as u32,
            ),
            nonce_matches,
            tree_member_count: count,
        }
    }

    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool> {
        if nonce != launch.nonce {
            return Some(false);
        }
        nonce_scan_result(find_nonce_process(nonce))
    }

    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError> {
        if inspect_outcome(&self.probe(runtime)) != InspectOutcome::Alive {
            return Err(LaunchError::Platform(
                "process tree is not confirmed alive".into(),
            ));
        }
        let pid = runtime.envelope.pid as u32;
        let ProcessTreeRef::ProcessGroup { pgid } = runtime.process_tree else {
            return Err(LaunchError::Platform(
                "runtime process tree is not a process group".into(),
            ));
        };
        if pid != pgid as u32 {
            return Err(LaunchError::Platform(
                "wrapper PID and process group do not match".into(),
            ));
        }
        let identity = read_identity(pid)
            .map_err(|error| LaunchError::Platform(error.to_string()))?
            .ok_or_else(|| {
                LaunchError::Platform("wrapper leader is absent; keep for doctor".into())
            })?;
        if identity.start_time != runtime.envelope.process_start_time
            || identity.pgrp != pid
            || identity.session != pid
            || !process_is_wrapper(pid, &runtime.envelope.nonce)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
        {
            return Err(LaunchError::Platform(
                "wrapper identity is not confirmed; keep for doctor".into(),
            ));
        }
        terminate_confirmed_tree(identity, &runtime.envelope.nonce, grace_secs, true)
            .map_err(|error| LaunchError::Platform(error.to_string()))?;
        Ok(())
    }

    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError> {
        let identity = find_nonce_process(&launch.nonce).map_err(|error| {
            LaunchError::Platform(format!(
                "nonce scan is unreadable; keep for doctor: {error}"
            ))
        })?;
        let Some(identity) = identity else {
            return Err(LaunchError::Platform(
                "nonce wrapper is absent or unprovable; keep for doctor".into(),
            ));
        };
        if identity.pgrp != identity.pid
            || identity.session != identity.pid
            || !process_is_wrapper(identity.pid, &launch.nonce)
                .map_err(|error| LaunchError::Platform(error.to_string()))?
        {
            return Err(LaunchError::Platform(
                "nonce process is not a confirmed wrapper; keep for doctor".into(),
            ));
        }
        terminate_confirmed_tree(identity, &launch.nonce, grace_secs, true)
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

/// Change the owner and mode of a file that is already open, through its descriptor. The inode and
/// any OS lock held on it stay the same, so a lock file is re-owned rather than deleted and recreated.
pub fn set_open_file_owner_and_mode(
    file: &std::fs::File,
    uid: u32,
    gid: u32,
    mode: u32,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let descriptor = file.as_raw_fd();
    // SAFETY: descriptor belongs to `file`, which outlives this call; uid and gid are scalar IDs.
    if unsafe { libc::fchown(descriptor, uid, gid) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: descriptor belongs to `file`, which outlives this call; mode is a scalar permission value.
    if unsafe { libc::fchmod(descriptor, mode as libc::mode_t) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// Release syscalls stay behind safe platform entry points (M4 WP11 r3).
/// Apply the daemon Core-spawn lock contract to the release supervisor's probes as well.
/// O_NONBLOCK lets us reject a FIFO without waiting for its other endpoint. All validation
/// and ownership changes use the opened descriptor; the lock inode is never replaced.
pub(crate) fn open_release_core_lock(
    path: &Path,
    owner: Option<(u32, u32)>,
) -> io::Result<fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "core.lock is not a regular file",
        ));
    }
    if let Some((uid, gid)) = owner {
        set_open_file_owner_and_mode(&file, uid, gid, 0o600)?;
    } else {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn release_error(detail: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.to_string())
}

#[cfg(target_os = "linux")]
pub(crate) fn open_release_source(root: &Path, source: &Path) -> io::Result<fs::File> {
    use std::ffi::CString;
    use std::fs::{File, OpenOptions};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let relative = source
        .strip_prefix(root)
        .map_err(|_| release_error("UnsafeSource: outside claim root"))?;
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || relative.as_os_str().is_empty()
    {
        return Err(release_error("UnsafeSource: invalid relative path"));
    }
    let root = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    let name = CString::new(relative.as_os_str().as_bytes()).map_err(release_error)?;
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    let how = OpenHow {
        flags: (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK) as u64,
        mode: 0,
        resolve: 0x01 | 0x02 | 0x04 | 0x08,
    };
    // SAFETY: root is a live directory fd, name is NUL terminated, and OpenHow has Linux ABI layout.
    let descriptor = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            name.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    let file = if descriptor >= 0 {
        // SAFETY: syscall returned a fresh owned file descriptor.
        unsafe { File::from_raw_fd(descriptor as i32) }
    } else {
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS) | Some(libc::EINVAL)
        ) {
            return Err(release_error(format!("UnsafeSource: {error}")));
        }
        let device = root.metadata()?.dev();
        let components = relative.components().collect::<Vec<_>>();
        let mut directory = root;
        let mut result = None;
        for (index, component) in components.iter().enumerate() {
            let name = CString::new(component.as_os_str().as_bytes()).map_err(release_error)?;
            let flags = libc::O_RDONLY
                | libc::O_CLOEXEC
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | if index + 1 < components.len() {
                    libc::O_DIRECTORY
                } else {
                    0
                };
            // SAFETY: parent fd is live; O_NOFOLLOW rejects symlinks in every component.
            let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
            if fd < 0 {
                return Err(release_error(format!(
                    "UnsafeSource: {}",
                    io::Error::last_os_error()
                )));
            }
            // SAFETY: openat returned a fresh owned descriptor.
            let next = unsafe { File::from_raw_fd(fd) };
            if next.metadata()?.dev() != device {
                return Err(release_error("UnsafeSource: crossed filesystem"));
            }
            if index + 1 == components.len() {
                result = Some(next);
            } else {
                directory = next;
            }
        }
        result.ok_or_else(|| release_error("UnsafeSource: empty path"))?
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > 512 * 1024 * 1024 {
        return Err(release_error(
            "UnsafeSource: not a single-link regular file <=512 MiB",
        ));
    }
    Ok(file)
}
pub(crate) fn configure_job_task_limit(command: &mut Command, limit: u64) {
    use std::os::unix::process::CommandExt;
    // SAFETY: 子行程只呼叫 async-signal-safe 的 setrlimit。
    unsafe {
        command.pre_exec(move || {
            let limits = libc::rlimit {
                rlim_cur: limit as libc::rlim_t,
                rlim_max: limit as libc::rlim_t,
            };
            if libc::setrlimit(libc::RLIMIT_NPROC, &limits) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn configure_release_probe(command: &mut Command, uid: u32, gid: u32) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only async-signal-safe syscalls are used between fork and exec. No allocations,
    // locks or Rust runtime callbacks are performed in the child.
    unsafe {
        command.pre_exec(move || {
            for (resource, limit) in [
                (libc::RLIMIT_CPU, 5),
                (libc::RLIMIT_AS, 1024 * 1024 * 1024),
                (libc::RLIMIT_NPROC, 32),
                (libc::RLIMIT_FSIZE, 1024 * 1024),
            ] {
                let limits = libc::rlimit {
                    rlim_cur: limit,
                    rlim_max: limit,
                };
                if libc::setrlimit(resource, &limits) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(gid) != 0
                || libc::setuid(uid) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn release_probe_nonblocking(stdout: &std::process::ChildStdout) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: stdout owns a live descriptor; F_GETFL only reads its status flags.
    let flags = unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the live descriptor's status flags are preserved except for O_NONBLOCK.
    if unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn kill_release_process(pid: u32) -> io::Result<()> {
    // SAFETY: kill has no pointer arguments. ESRCH means the process has already exited.
    if unsafe { libc::kill(pid as i32, libc::SIGKILL) } != 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn reap_capture_adopted_children_for_test(nonce: &str, main_pid: u32) -> io::Result<()> {
    reap_capture_adopted_children(nonce, main_pid)
}

#[cfg(test)]
mod process_entry_tests {
    use super::{
        nonce_scan_result, parse_proc_stat_retry, process_entry_disappeared, read_proc_text,
        same_process_incarnation, ProcIdentity,
    };
    use std::io;

    fn proc_stat(pid: u32) -> String {
        let mut fields = vec!["0".to_owned(); 20];
        fields[0] = "S".into();
        fields[1] = "1".into();
        fields[2] = pid.to_string();
        fields[3] = pid.to_string();
        fields[19] = "12345".into();
        format!("{pid} (fixture) {}", fields.join(" "))
    }

    #[cfg(all(target_os = "linux", feature = "test-support"))]
    #[test]
    fn isolated_group_cleanup_waits_for_exit_but_leaves_reaping_to_parent() {
        use std::os::unix::process::ExitStatusExt;
        for _ in 0..4 {
            let mut child = super::spawn_in_new_session("sleep", &["30"]).unwrap();
            let pid = child.id();
            super::kill_test_process_group(pid).unwrap();
            let identity = super::read_identity(pid);
            assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
            assert!(identity.unwrap().is_none());
        }
    }

    #[test]
    fn proc_reads_keep_long_arguments_and_stat_field_positions() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cmdline");
        let path = path.to_str().unwrap();
        for size in [0, 511, 512, 513, 8193, 131_072] {
            let mut bytes = vec![b'x'; size];
            if size != 0 {
                bytes[0] = 0;
                bytes[size - 1] = 0xff;
            }
            std::fs::write(path, &bytes).unwrap();
            assert_eq!(super::read_proc_bytes(path).unwrap(), bytes);
            assert_eq!(
                read_proc_text(path).unwrap(),
                String::from_utf8_lossy(&bytes)
            );
        }
        let mut line = "77 (a) b) X 1 2 3".to_owned();
        for field in 7..=21 {
            line.push_str(&format!(" {field}"));
        }
        assert!(super::parse_proc_stat(&line).is_none());
        line.push_str("\t987654321 23 24\n");
        let stat = super::parse_proc_stat(&line).unwrap();
        assert!(stat.zombie);
        assert_eq!((stat.parent_pid, stat.pgrp, stat.session), (1, 2, 3));
        assert_eq!(stat.start_time, 987654321);
    }

    #[test]
    fn linux_proc_stat_accepts_a_process_name_that_is_not_utf8() {
        // 一個 ASCII 字母接中文，15 位元組截斷後停在字元中間。
        let mut name = b"a".to_vec();
        name.extend_from_slice("測試程式名稱".as_bytes());
        name.truncate(15);
        let mut raw = b"4242 (".to_vec();
        raw.extend_from_slice(&name);
        let tail = proc_stat(4242);
        raw.extend_from_slice(tail.trim_start_matches("4242 (fixture").as_bytes());
        assert!(std::str::from_utf8(&raw).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stat");
        std::fs::write(&path, &raw).unwrap();
        let path = path.to_str().unwrap().to_owned();
        let parsed = parse_proc_stat_retry(4242, &path, || read_proc_text(&path))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.parent_pid, 1);
        assert_eq!(parsed.session, 4242);
        assert_eq!(parsed.start_time, 12345);
    }

    #[test]
    fn linux_proc_esrch_and_not_found_mean_the_process_disappeared() {
        assert!(process_entry_disappeared(&io::Error::from(
            io::ErrorKind::NotFound
        )));
        assert!(process_entry_disappeared(&io::Error::from_raw_os_error(
            libc::ESRCH
        )));
        assert!(!process_entry_disappeared(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }

    #[test]
    fn linux_tracked_process_identity_ignores_session_and_group_changes() {
        let tracked = ProcIdentity {
            pid: 17,
            start_time: 23,
            pgrp: 17,
            session: 17,
        };
        let changed_session = ProcIdentity {
            pgrp: 31,
            session: 31,
            ..tracked
        };
        let reused_pid = ProcIdentity {
            start_time: 24,
            ..changed_session
        };
        assert!(same_process_incarnation(changed_session, tracked));
        assert!(!same_process_incarnation(reused_pid, tracked));
    }

    #[test]
    fn linux_s11_2_nonce_scan_distinguishes_found_absent_and_unreadable() {
        let identity = ProcIdentity {
            pid: 17,
            start_time: 23,
            pgrp: 17,
            session: 17,
        };
        assert_eq!(nonce_scan_result(Ok(Some(identity))), Some(true));
        assert_eq!(nonce_scan_result(Ok(None)), Some(false));
        assert_eq!(
            nonce_scan_result(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "injected unreadable process scan",
            ))),
            None
        );
    }

    #[test]
    fn linux_proc_stat_retries_a_transient_truncated_entry() {
        let mut reads = 0;
        let valid = proc_stat(17);
        let parsed = parse_proc_stat_retry(17, "/proc/17/stat", || {
            reads += 1;
            Ok(if reads == 1 {
                "17 (fixture) S 1".into()
            } else {
                valid.clone()
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(reads, 2);
        assert_eq!(parsed.start_time, 12345);
    }

    #[test]
    fn linux_proc_stat_remains_fail_closed_when_repeatedly_malformed() {
        let error = parse_proc_stat_retry(17, "/proc/17/stat", || Ok("17 (fixture) S 1".into()))
            .err()
            .expect("repeatedly malformed proc stat should fail closed");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("/proc/17/stat"));
    }
}

#[cfg(test)]
mod process_creation_unavailable_tests {
    use super::is_process_creation_unavailable;
    use std::io;

    #[test]
    fn only_eagain_errno_is_process_creation_unavailable() {
        assert!(is_process_creation_unavailable(
            &io::Error::from_raw_os_error(libc::EAGAIN)
        ));
        for errno in [libc::EPERM, libc::ENOENT, libc::ENOMEM] {
            assert!(
                !is_process_creation_unavailable(&io::Error::from_raw_os_error(errno)),
                "errno {errno} 不是資源暫缺"
            );
        }
        // 訊息相同但沒有 errno（例如經字串包裝後重建）不算。
        let message = io::Error::from_raw_os_error(libc::EAGAIN).to_string();
        assert!(!is_process_creation_unavailable(&io::Error::other(message)));
    }
}
