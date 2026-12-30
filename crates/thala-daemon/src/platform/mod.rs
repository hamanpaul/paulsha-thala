mod output;

// WP14d 的整合測試會另行編譯 installer，只有 test-support 需跨 crate 共用這兩個函式。
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use output::{pipe_reader, wait_for_output};
#[cfg(not(feature = "test-support"))]
pub(crate) use output::{pipe_reader, wait_for_output};

pub mod unix;
pub mod windows;
pub mod windows_job;
pub mod windows_pipe;

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use thala_domain::job::{LaunchRecord, ProcessFacts, RuntimeRecord};

/// 先收齊原始檔名，保留檔案系統的字元表示，每項只取一次檔名。
pub(crate) fn sorted_children(directory: &Path) -> io::Result<Vec<OsString>> {
    let mut names = fs::read_dir(directory)?
        .map(|entry| entry.map(|child| child.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}

/// Error returned by the platform process-tree implementation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error("wrapper spawn failed: {0}")]
    Spawn(String),
    #[error("runtime record did not appear before the deadline")]
    RuntimeRecordTimeout,
    #[error("shell is unsupported: {0}")]
    ShellUnsupported(String),
    #[error("platform process-tree operation failed: {0}")]
    Platform(String),
}

/// 啟動長時間執行的子程序，不讓它繼承同一程序中探測命令的管線。
pub fn spawn_without_discovery_pipes(command: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        windows_job::without_discovery_pipes(|| command.spawn())
    }
    #[cfg(not(windows))]
    {
        command.spawn()
    }
}

/// Platform process-tree operations used by launch, inspect, and cancel.
pub trait ProcessTreePort {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &LaunchRecord,
    ) -> Result<Child, LaunchError>;
    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts;
    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool>;
    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError>;
    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError>;
}

// pidfd 只用來喚醒，不取代 try_wait，也不以 PID 回收或終止子程序。
// 核心不支援、權限不足或描述元用盡時，維持原有的輪詢間隔。
pub(crate) fn child_exit_waiter(_child: &Child) -> impl Fn(Duration) {
    #[cfg(target_os = "linux")]
    let readiness = {
        use rustix::process::{pidfd_open, Pid, PidfdFlags};
        pidfd_open(Pid::from_child(_child), PidfdFlags::empty()).ok()
    };
    move |interval| {
        #[cfg(target_os = "linux")]
        if let Some(fd) = &readiness {
            return unix::wait_io(fd, rustix::event::PollFlags::IN, interval);
        }
        std::thread::sleep(interval);
    }
}

pub(crate) fn wait_for_child(
    child: &mut Child,
    deadline: Instant,
    mut while_running: impl FnMut(u32) -> io::Result<()>,
) -> io::Result<(Option<ExitStatus>, bool)> {
    let wait = child_exit_waiter(child);
    loop {
        match child.try_wait()? {
            Some(status) => return Ok((Some(status), false)),
            None if Instant::now() < deadline => {
                while_running(child.id())?;
                wait(Duration::from_millis(10));
            }
            None => {
                let _ = child.kill();
                return Ok((child.wait().ok(), true));
            }
        }
    }
}

pub(crate) fn command_spawn_error(
    command: &Command,
    runtime_dir: &Path,
    error: io::Error,
) -> io::Error {
    let program = PathBuf::from(command.get_program());
    let cwd = command.get_current_dir().map(Path::to_path_buf);
    let mut paths = vec![program.clone(), runtime_dir.to_path_buf()];
    if let Some(cwd) = &cwd {
        paths.push(cwd.clone());
    }
    if let Some(home) = command
        .get_envs()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("HOME"))
        .and_then(|(_, value)| value)
    {
        paths.push(PathBuf::from(home));
    }
    paths.extend([
        runtime_dir.join("launch.json"),
        runtime_dir.join("daemon-config.json"),
    ]);
    let context = paths
        .iter()
        .map(|path| path_access_context(path))
        .collect::<Vec<_>>()
        .join("; ");
    io::Error::new(
        error.kind(),
        format!(
            "failed to spawn {} with cwd {} ({error}); path access: {context}",
            program.display(),
            cwd.as_deref()
                .map_or_else(|| "<inherited>".into(), |path| path.display().to_string())
        ),
    )
}

fn path_access_context(path: &Path) -> String {
    path.ancestors()
        .map(|ancestor| match std::fs::metadata(ancestor) {
            #[cfg(unix)]
            Ok(metadata) => {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                format!(
                    "{} [uid={} gid={} mode={:04o}]",
                    ancestor.display(),
                    metadata.uid(),
                    metadata.gid(),
                    metadata.permissions().mode() & 0o7777
                )
            }
            #[cfg(not(unix))]
            Ok(metadata) => {
                format!(
                    "{} [readonly={}]",
                    ancestor.display(),
                    metadata.permissions().readonly()
                )
            }
            Err(error) => format!("{} [metadata error: {error}]", ancestor.display()),
        })
        .collect::<Vec<_>>()
        .join(" <- ")
}

#[cfg(unix)]
pub fn create_evidence_pipe() -> io::Result<(File, File, String)> {
    unix::create_evidence_pipe()
}

#[cfg(windows)]
pub fn create_evidence_pipe() -> io::Result<(File, File, String)> {
    windows::create_evidence_pipe()
}

#[cfg(unix)]
pub fn reap_current_tree_stragglers(launch: &LaunchRecord, grace_secs: u64) -> io::Result<u32> {
    unix::reap_current_session_stragglers(launch, grace_secs)
}

#[cfg(windows)]
pub fn reap_current_tree_stragglers(
    launch: &thala_domain::job::LaunchRecord,
    grace_secs: u64,
) -> io::Result<u32> {
    windows::reap_job_stragglers(&windows::job_object_name(launch), grace_secs)
}

#[cfg(unix)]
pub fn process_start_time(pid: u32) -> io::Result<u64> {
    unix::process_start_time(pid)
}

#[cfg(windows)]
pub fn process_start_time(pid: u32) -> io::Result<u64> {
    windows_job::process_start_time(pid)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn child_wait_keeps_exit_code_deadline_and_reaping() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 17"])
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let (status, timed_out) = wait_for_child(&mut child, deadline, |_| Ok(())).unwrap();
        assert!(!timed_out);
        assert_eq!(status.unwrap().code(), Some(17));

        // 管線留在父行程，cat 必須等到逾時才會停止。
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let (status, timed_out) =
            wait_for_child(&mut child, Instant::now(), |_| unreachable!()).unwrap();
        assert!(timed_out);
        assert!(!status.unwrap().success());
        assert_eq!(child.try_wait().unwrap(), status);
    }

    #[test]
    fn pipe_completion_does_not_replace_the_exit_status() {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let (pending, done) = std::sync::mpsc::channel();
        let first = pipe_reader(pending.clone(), || 1);
        let second = pipe_reader(pending, || 2);
        assert_eq!((first.join().unwrap(), second.join().unwrap()), (1, 2));
        let status = wait_for_output(&mut child, Duration::ZERO, Duration::ZERO, done).unwrap();
        assert!(status.is_none());
        assert!(!child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn completed_output_and_exit_status_take_priority_at_the_deadline() {
        use std::io::Read;
        let mut child = Command::new("/bin/sh")
            .args(["-c", "printf out; printf err >&2; exit 17"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let (pending, done) = std::sync::mpsc::channel();
        fn read(pipe: &mut impl Read) -> [u8; 3] {
            let mut buf = [0; 3];
            pipe.read_exact(&mut buf).unwrap();
            buf
        }
        let output = pipe_reader(pending.clone(), move || read(&mut stdout));
        let error = pipe_reader(pending, move || read(&mut stderr));
        assert_eq!(output.join().unwrap(), *b"out");
        assert_eq!(error.join().unwrap(), *b"err");
        let expected = child.wait().unwrap();
        assert_eq!(expected.code(), Some(17));
        let status = wait_for_output(&mut child, Duration::ZERO, Duration::ZERO, done).unwrap();
        assert_eq!(status, Some(expected));
    }

    #[test]
    fn output_deadline_reaps_the_group_when_a_pipe_outlives_the_child() {
        use std::io::Read;
        use std::os::unix::process::{CommandExt, ExitStatusExt};
        // 兩個程序都由測試直接回收。第一個退出時，第二個仍持有輸出管線。
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut writer = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(child.id().try_into().unwrap())
            .spawn()
            .unwrap();
        let mut pipe = writer.stdout.take().unwrap();
        let (pending, done) = std::sync::mpsc::channel();
        let reader = pipe_reader(pending, move || pipe.read_to_end(&mut Vec::new()));
        assert!(child.wait().unwrap().success());
        let status = wait_for_output(&mut child, Duration::ZERO, Duration::ZERO, done).unwrap();
        assert!(status.is_none());
        assert_eq!(writer.wait().unwrap().signal(), Some(libc::SIGKILL));
        assert_eq!(reader.join().unwrap().unwrap(), 0);
    }

    #[test]
    fn running_child_callback_error_preserves_caller_ownership() {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let id = child.id();
        let result = wait_for_child(&mut child, Instant::now() + Duration::from_secs(5), |pid| {
            assert_eq!(pid, id);
            Err(io::Error::from(io::ErrorKind::Interrupted))
        });
        let status = child.wait().unwrap();
        assert!(status.success());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
