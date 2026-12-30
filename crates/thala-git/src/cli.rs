use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

#[cfg(unix)]
const ETXTBSY_RAW_OS_ERROR: i32 = 26;
const SPAWN_ATTEMPTS: usize = 5;

#[path = "git_env.rs"]
mod git_env;
pub(crate) use git_env::git_path;
pub(crate) use git_env::isolated_git_command;

#[derive(Debug, Error)]
pub enum GitCliError {
    #[error("無法啟動 git 查詢：{command}: {source}")]
    Start { command: String, source: io::Error },
    #[error("{0}")]
    History(String),
    #[error("git 子程序失敗：{command}: {stderr}")]
    Command { command: String, stderr: String },
    #[error("git 輸出無法解析：{0}")]
    Parse(String),
    #[error("git merge-tree 發生合併衝突：{0}")]
    Conflict(String),
    #[error("commit 不存在或 history 被截斷：{0}")]
    Unavailable(String),
    #[error("git 版本不足：需要 ≥ 2.38，實際 {0}")]
    VersionTooOld(String),
}

#[derive(Debug, Clone)]
pub struct GitCli {
    pub repo_dir: PathBuf,
    pub git_bin: PathBuf,
}

#[derive(Clone, Copy)]
enum OutputStream {
    Stdout,
    Stderr,
}

enum OutputEvent {
    Data(OutputStream, Vec<u8>),
    Finished(OutputStream, Option<String>),
}

impl GitCli {
    pub fn open(repo_dir: impl Into<PathBuf>) -> Result<Self, GitCliError> {
        let repo_dir = repo_dir.into();
        let git_bin = std::env::var_os("THALA_GIT_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("git"));
        let cli = Self { repo_dir, git_bin };
        let version = cli.run_raw([OsString::from("--version")])?;
        if !version.status.success() {
            return Err(cli.command_error([OsString::from("--version")], &version.stderr));
        }
        let version_text = String::from_utf8(version.stdout)
            .map_err(|error| GitCliError::Parse(format!("git --version: {error}")))?;
        if !version_is_supported(&version_text) {
            return Err(GitCliError::VersionTooOld(version_text.trim().to_owned()));
        }
        cli.run([OsString::from("rev-parse"), OsString::from("--git-dir")])?;
        Ok(cli)
    }

    pub(crate) fn run<I, S>(&self, args: I) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_with_env(args, &[])
    }

    pub(crate) fn run_with_env<I, S>(
        &self,
        args: I,
        env: &[(&str, OsString)],
    ) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args = collect_args(args);
        let output = self.run_raw_with_env(&args, env)?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(self.status_error(args, &output))
        }
    }

    /// R102-F20: a failed command keeps its exit status in the message (a signal death has no code).
    pub(crate) fn status_error<I, S>(&self, args: I, output: &Output) -> GitCliError
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut error = self.command_error(args, &output.stderr);
        if let GitCliError::Command { command, .. } = &mut error {
            match output.status.code() {
                Some(code) => command.push_str(&format!(" (exit status {code})")),
                None => command.push_str(" (terminated by signal)"),
            }
        }
        error
    }

    /// Run a Git command with a caller supplied deadline.
    pub fn run_with_timeout<I, S>(&self, args: I, timeout: Duration) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_with_timeout_env(args, timeout, &[], true)
    }

    /// Deadline-bounded Git command with extra environment applied after isolation stripping.
    ///
    /// `require_success` false returns a non-zero status as `Ok`, so exit 1 can mean "no such
    /// object" (`rev-parse`) or "not an ancestor" (`merge-base --is-ancestor`). A timeout is
    /// still `Err`.
    pub fn run_with_timeout_env<I, S>(
        &self,
        args: I,
        timeout: Duration,
        extra_env: &[(&str, OsString)],
        require_success: bool,
    ) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args = collect_args(args);
        let (mut command, _global_config) = self.command(&args, extra_env)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child =
            with_etxtbsy_retry(|| command.spawn()).map_err(|error| GitCliError::Command {
                command: self.command_label(&args),
                stderr: error.to_string(),
            })?;
        // 讀取端被排程延遲時，最多排隊八段輸出。完整 stdout 與 stderr 仍依序收集。
        let (output_tx, output_rx) = mpsc::sync_channel(8);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stdout_reader = spawn_output_reader(
            child.stdout.take().ok_or_else(|| GitCliError::Command {
                command: self.command_label(&args),
                stderr: "git stdout pipe was not created".into(),
            })?,
            OutputStream::Stdout,
            output_tx.clone(),
            Arc::clone(&cancelled),
        );
        let stderr_reader = spawn_output_reader(
            child.stderr.take().ok_or_else(|| GitCliError::Command {
                command: self.command_label(&args),
                stderr: "git stderr pipe was not created".into(),
            })?,
            OutputStream::Stderr,
            output_tx,
            Arc::clone(&cancelled),
        );
        let spawn_error = stdout_reader
            .as_ref()
            .err()
            .or_else(|| stderr_reader.as_ref().err())
            .map(ToString::to_string);
        let (stdout_reader, stderr_reader) = match (stdout_reader, stderr_reader) {
            (Ok(stdout_reader), Ok(stderr_reader)) => (stdout_reader, stderr_reader),
            (stdout_result, stderr_result) => {
                terminate_timed_child(&mut child);
                let _ = child.wait();
                cancelled.store(true, Ordering::Release);
                if let Ok(reader) = stdout_result {
                    drop(reader);
                }
                if let Ok(reader) = stderr_result {
                    drop(reader);
                }
                return Err(GitCliError::Command {
                    command: self.command_label(&args),
                    stderr: format!(
                        "could not collect Git output: {}",
                        spawn_error.expect("one output reader failed to start")
                    ),
                });
            }
        };
        let started = Instant::now();
        let mut status = None;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut stdout_finished = false;
        let mut stderr_finished = false;
        let mut read_error = None;
        let mut pending = None;
        let mut exit_poll = Duration::from_micros(50);
        loop {
            // 連續輸出時也要定期檢查期限。
            for _ in 0..64 {
                match pending.take().map_or_else(|| output_rx.try_recv(), Ok) {
                    Ok(OutputEvent::Data(OutputStream::Stdout, bytes)) => stdout.extend(bytes),
                    Ok(OutputEvent::Data(OutputStream::Stderr, bytes)) => stderr.extend(bytes),
                    Ok(OutputEvent::Finished(OutputStream::Stdout, error)) => {
                        stdout_finished = true;
                        if let Some(error) = error {
                            read_error.get_or_insert(error);
                        }
                    }
                    Ok(OutputEvent::Finished(OutputStream::Stderr, error)) => {
                        stderr_finished = true;
                        if let Some(error) = error {
                            read_error.get_or_insert(error);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if !stdout_finished || !stderr_finished {
                            read_error
                                .get_or_insert_with(|| "Git output reader disconnected".into());
                            stdout_finished = true;
                            stderr_finished = true;
                        }
                        break;
                    }
                }
            }
            if status.is_none() {
                match child.try_wait() {
                    Ok(Some(exit_status)) => status = Some(exit_status),
                    Ok(None) => {}
                    Err(error) => {
                        terminate_timed_child(&mut child);
                        let _ = child.wait();
                        cancelled.store(true, Ordering::Release);
                        drop(stdout_reader);
                        drop(stderr_reader);
                        return Err(GitCliError::Command {
                            command: self.command_label(&args),
                            stderr: error.to_string(),
                        });
                    }
                }
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                terminate_timed_child(&mut child);
                if status.is_none() {
                    child.wait().map_err(|error| GitCliError::Command {
                        command: self.command_label(&args),
                        stderr: error.to_string(),
                    })?;
                }
                cancelled.store(true, Ordering::Release);
                while let Ok(event) = output_rx.try_recv() {
                    match event {
                        OutputEvent::Data(OutputStream::Stdout, bytes) => stdout.extend(bytes),
                        OutputEvent::Data(OutputStream::Stderr, bytes) => stderr.extend(bytes),
                        OutputEvent::Finished(_, _) => {}
                    }
                }
                drop(stdout_reader);
                drop(stderr_reader);
                let stderr = String::from_utf8_lossy(&stderr);
                return Err(GitCliError::Command {
                    command: self.command_label(&args),
                    stderr: format!(
                        "timed out after {} ms{}{}",
                        timeout.as_millis(),
                        if stderr.is_empty() { "" } else { ": " },
                        stderr.trim()
                    ),
                });
            }
            if let Some(exit_status) = status {
                if stdout_finished && stderr_finished {
                    drop(stdout_reader);
                    drop(stderr_reader);
                    if let Some(error) = read_error {
                        return Err(GitCliError::Command {
                            command: self.command_label(&args),
                            stderr: format!("could not collect Git output: {error}"),
                        });
                    }
                    let output = Output {
                        status: exit_status,
                        stdout,
                        stderr,
                    };
                    return if !require_success || output.status.success() {
                        Ok(output)
                    } else {
                        Err(self.command_error(args, &output.stderr))
                    };
                }
            }
            let remaining = timeout - elapsed;
            if stdout_finished && stderr_finished {
                // Git 通常在關閉管線後立即退出。若提前關閉兩條管線，逐步回到原本的輪詢間隔。
                thread::sleep(remaining.min(exit_poll));
                exit_poll = (exit_poll * 2).min(Duration::from_millis(10));
            } else {
                pending = output_rx
                    .recv_timeout(remaining.min(Duration::from_millis(10)))
                    .ok();
            }
        }
    }

    /// Run a deadline-bounded Git command with both the main repository and a worktree
    /// authorized through `safe.directory`.
    pub fn run_with_timeout_in_worktree<I, S>(
        &self,
        worktree: &Path,
        args: I,
        timeout: Duration,
    ) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let worktree = worktree.canonicalize().map_err(|error| {
            GitCliError::Parse(format!(
                "cannot resolve worktree {}: {error}",
                worktree.display()
            ))
        })?;
        let worktree_path = git_path(&worktree);
        let mut command_args = vec![
            OsString::from("-c"),
            OsString::from(format!("safe.directory={worktree_path}")),
            OsString::from("-C"),
            OsString::from(worktree_path),
        ];
        command_args.extend(args.into_iter().map(|arg| arg.as_ref().to_os_string()));
        self.run_with_timeout(command_args, timeout)
    }

    /// M5 v8（N-16）：所有 ref（與 HEAD）可達的 commit，略過 tip 物件不存在的 ref。
    ///
    /// `git rev-list --all` 只要有一個 ref 指向缺少的物件就整體失敗（`fatal: bad object`）。builder 在自己的
    /// worktree 提交時，物件寫進 job 專屬的 attempt 物件目錄，分支 ref 卻在受管 repo 的共用 refs；在那個
    /// worktree 被清除之前，`--all` 對所有其他 claim 都會失敗，Core 因此找不到 candidate 的 commit、不建
    /// candidate ref。這裡先列出 ref tip，再交給 `rev-list --ignore-missing --stdin`，缺物件的 tip 直接略過。
    pub(crate) fn commits_reachable_from_existing_refs(&self) -> Result<String, GitCliError> {
        let refs = self.run([
            OsString::from("for-each-ref"),
            OsString::from("--format=%(objectname)"),
        ])?;
        let mut input = crate::identity::output_text(refs.stdout, "for-each-ref objectname")?;
        if !input.is_empty() && !input.ends_with('\n') {
            input.push('\n');
        }
        input.push_str("HEAD\n");
        // `rev-list --all` 也掃每個 linked worktree 的 HEAD；job worktree 以 --detach 建立，builder 的提交
        // 可能只有那個 HEAD 走得到。指向缺少物件的 HEAD 與缺物件的 ref 一樣由 --ignore-missing 略過。
        for worktree in self.worktree_list()? {
            if let Some(head) = worktree.head {
                input.push_str(head.as_ref());
                input.push('\n');
            }
        }
        let args = [
            OsString::from("rev-list"),
            OsString::from("--ignore-missing"),
            OsString::from("--stdin"),
        ];
        let output = self.run_input(args.iter(), input.as_bytes())?;
        if !output.status.success() {
            return Err(self.status_error(args.iter(), &output));
        }
        crate::identity::output_text(output.stdout, "rev-list reachable from existing refs")
    }

    pub(crate) fn run_raw<I, S>(&self, args: I) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_raw_with_env(args, &[])
    }

    pub(crate) fn run_input<I, S>(&self, args: I, input: &[u8]) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_input_with_env(args, input, &[])
    }

    pub(crate) fn run_input_with_env<I, S>(
        &self,
        args: I,
        input: &[u8],
        extra_env: &[(&str, OsString)],
    ) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args = collect_args(args);
        let (mut command, _global_config) = self.command(&args, extra_env)?;
        let mut child = with_etxtbsy_retry(|| {
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        })
        .map_err(|source| GitCliError::Start {
            command: self.command_label(&args),
            source,
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| GitCliError::Parse("git 子程序沒有 stdin pipe".into()))?;
        match stdin.write_all(input) {
            Ok(()) => {}
            // 子程序可能在讀完 stdin 前就退出；此時 EPIPE 只是結果，真正原因在其 stderr 與退出碼，
            // 交由下面的 wait_with_output 取回，不能讓 Broken pipe 遮蔽子程序的錯誤。
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
            Err(error) => {
                return Err(GitCliError::Command {
                    command: self.command_label(&args),
                    stderr: error.to_string(),
                })
            }
        }
        drop(stdin);
        child
            .wait_with_output()
            .map_err(|error| GitCliError::Command {
                command: self.command_label(&args),
                stderr: error.to_string(),
            })
    }

    pub(crate) fn run_raw_with_env<I, S>(
        &self,
        args: I,
        extra_env: &[(&str, OsString)],
    ) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args = collect_args(args);
        let (mut command, _global_config) = self.command(&args, extra_env)?;
        with_etxtbsy_retry(|| command.output()).map_err(|source| GitCliError::Start {
            command: self.command_label(&args),
            source,
        })
    }

    fn command(
        &self,
        args: &[OsString],
        extra_env: &[(&str, OsString)],
    ) -> Result<(Command, tempfile::NamedTempFile), GitCliError> {
        isolated_git_command(
            &self.git_bin,
            &self.repo_dir,
            args.iter().cloned(),
            extra_env,
        )
        .map_err(|source| GitCliError::Start {
            command: self.command_label(args),
            source,
        })
    }

    pub(crate) fn command_error<I, S>(&self, args: I, stderr: &[u8]) -> GitCliError
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args = collect_args(args);
        GitCliError::Command {
            command: self.command_label(&args),
            stderr: String::from_utf8_lossy(stderr).trim().to_owned(),
        }
    }

    fn command_label(&self, args: &[OsString]) -> String {
        let rendered = args
            .iter()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        format!("{} {rendered}", self.git_bin.display())
    }
}

fn spawn_output_reader<R>(
    mut reader: R,
    stream: OutputStream,
    sender: mpsc::SyncSender<OutputEvent>,
    cancelled: Arc<AtomicBool>,
) -> io::Result<thread::JoinHandle<()>>
where
    R: Read + Send + 'static,
{
    thread::Builder::new()
        .name(match stream {
            OutputStream::Stdout => "thala-git-stdout".into(),
            OutputStream::Stderr => "thala-git-stderr".into(),
        })
        .spawn(move || {
            let mut buffer = [0; 8192];
            let mut error = None;
            while !cancelled.load(Ordering::Acquire) {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        if sender
                            .send(OutputEvent::Data(stream, buffer[..count].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(read_error) if read_error.kind() == io::ErrorKind::Interrupted => {}
                    Err(read_error) => {
                        error = Some(read_error.to_string());
                        break;
                    }
                }
            }
            let _ = sender.send(OutputEvent::Finished(stream, error));
        })
}

/// 終止逾時的 git 子程序。Unix 上先以外部 `/bin/kill` 終止整個 process group（涵蓋 filter 等
/// 衍生子程序）；找不到 kill 時退化為只終止 git 本身。
pub(crate) fn terminate_timed_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let process_group = format!("-{}", child.id());
        let group_killed = Command::new("/bin/kill")
            .args(["-KILL", "--", process_group.as_str()])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !group_killed {
            let _ = child.kill();
        }
    }
    #[cfg(windows)]
    {
        let _ = child.kill();
    }
}

fn with_etxtbsy_retry<T>(mut spawn: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for attempt in 1..=SPAWN_ATTEMPTS {
        match spawn() {
            Err(error) if is_etxtbsy(&error) && attempt < SPAWN_ATTEMPTS => {
                // A concurrent fork can briefly retain a script's write fd before exec,
                // making Linux reject this spawn with ETXTBSY. Retry only that race.
                thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
    unreachable!("the final spawn attempt returns its result")
}

#[cfg(unix)]
fn is_etxtbsy(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ETXTBSY_RAW_OS_ERROR)
}

#[cfg(not(unix))]
fn is_etxtbsy(_error: &io::Error) -> bool {
    false
}

fn collect_args<I, S>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    args.into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect()
}

fn version_is_supported(text: &str) -> bool {
    let version = text.split_whitespace().last().unwrap_or_default();
    let mut parts = version.split('.');
    let major = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .map(|part| {
            part.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    major > 2 || (major == 2 && minor >= 38)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io;

    #[cfg(unix)]
    use super::SPAWN_ATTEMPTS;
    use super::{version_is_supported, with_etxtbsy_retry};

    #[test]
    fn spawn_retry_only_retries_etxtbsy_and_is_bounded() {
        let attempts = Cell::new(0);
        let error = with_etxtbsy_retry(|| {
            attempts.set(attempts.get() + 1);
            Err::<(), _>(io::Error::from_raw_os_error(26))
        })
        .expect_err("repeated ETXTBSY should eventually be returned");
        assert_eq!(error.raw_os_error(), Some(26));
        #[cfg(unix)]
        assert_eq!(attempts.get(), SPAWN_ATTEMPTS);
        #[cfg(not(unix))]
        assert_eq!(attempts.get(), 1);

        let attempts = Cell::new(0);
        let error = with_etxtbsy_retry(|| {
            attempts.set(attempts.get() + 1);
            Err::<(), _>(io::Error::from_raw_os_error(2))
        })
        .expect_err("non-ETXTBSY errors should be returned immediately");
        assert_eq!(error.raw_os_error(), Some(2));
        assert_eq!(attempts.get(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn timed_git_drains_both_pipes_and_waits_for_exit_after_eof() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let git_bin = root.path().join("git");
        let stdout = (0..=255u8).collect::<Vec<_>>().repeat(4097);
        let stderr = b"0123456789abcdef\n".repeat(65_536);
        fs::write(root.path().join("out"), &stdout).unwrap();
        fs::write(root.path().join("err"), &stderr).unwrap();
        fs::write(
            &git_bin,
            "#!/bin/sh\ncat out &\ncat err >&2\nwait\nexec 1>&- 2>&-\nsleep 0.02\nexit 17\n",
        )
        .unwrap();
        fs::set_permissions(&git_bin, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = super::GitCli {
            repo_dir: root.path().to_owned(),
            git_bin,
        };
        let output = cli
            .run_with_timeout_env(["version"], Duration::from_secs(10), &[], false)
            .unwrap();
        assert_eq!(output.status.code(), Some(17));
        assert!(output.stdout == stdout);
        assert!(output.stderr == stderr);
    }

    #[test]
    fn git_version_gate_accepts_238_and_newer() {
        assert!(version_is_supported("git version 2.38.0"));
        assert!(version_is_supported("git version 2.43.0.windows.1"));
        assert!(version_is_supported("git version 3.0.0"));
        assert!(!version_is_supported("git version 2.37.9"));
        assert!(!version_is_supported("git version unknown"));
    }
}
