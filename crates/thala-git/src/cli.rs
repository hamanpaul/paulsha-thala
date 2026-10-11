use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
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
        let args = collect_args(args);
        let output = self.run_raw(args.iter().cloned())?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(self.command_error(args, &output.stderr))
        }
    }

    /// Run a Git command with a caller supplied deadline.
    pub fn run_with_timeout<I, S>(&self, args: I, timeout: Duration) -> Result<Output, GitCliError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args = collect_args(args);
        let (mut command, _global_config) = self.command(&args, &[])?;
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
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
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    let output =
                        child
                            .wait_with_output()
                            .map_err(|error| GitCliError::Command {
                                command: self.command_label(&args),
                                stderr: error.to_string(),
                            })?;
                    return if output.status.success() {
                        Ok(output)
                    } else {
                        Err(self.command_error(args, &output.stderr))
                    };
                }
                Ok(None) => {}
                Err(error) => {
                    terminate_timed_child(&mut child);
                    return Err(GitCliError::Command {
                        command: self.command_label(&args),
                        stderr: error.to_string(),
                    });
                }
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                terminate_timed_child(&mut child);
                let output = child
                    .wait_with_output()
                    .map_err(|error| GitCliError::Command {
                        command: self.command_label(&args),
                        stderr: error.to_string(),
                    })?;
                let stderr = String::from_utf8_lossy(&output.stderr);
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
            thread::sleep((timeout - elapsed).min(Duration::from_millis(10)));
        }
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
        .map_err(|error| GitCliError::Command {
            command: self.command_label(&args),
            stderr: error.to_string(),
        })?;
        child
            .stdin
            .take()
            .ok_or_else(|| GitCliError::Parse("git 子程序沒有 stdin pipe".into()))?
            .write_all(input)
            .map_err(|error| GitCliError::Command {
                command: self.command_label(&args),
                stderr: error.to_string(),
            })?;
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
        with_etxtbsy_retry(|| command.output()).map_err(|error| GitCliError::Command {
            command: self.command_label(&args),
            stderr: error.to_string(),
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
        .map_err(|error| GitCliError::Parse(format!("無法建立隔離的 git 環境：{error}")))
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

fn terminate_timed_child(child: &mut std::process::Child) {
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

    #[test]
    fn git_version_gate_accepts_238_and_newer() {
        assert!(version_is_supported("git version 2.38.0"));
        assert!(version_is_supported("git version 2.43.0.windows.1"));
        assert!(version_is_supported("git version 3.0.0"));
        assert!(!version_is_supported("git version 2.37.9"));
        assert!(!version_is_supported("git version unknown"));
    }
}
