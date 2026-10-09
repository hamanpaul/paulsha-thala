use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitCliError {
    #[error("git 子程序失敗：{command}: {stderr}")]
    Command { command: String, stderr: String },
    #[error("git 輸出無法解析：{0}")]
    Parse(String),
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
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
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
        command.output().map_err(|error| GitCliError::Command {
            command: self.command_label(&args),
            stderr: error.to_string(),
        })
    }

    fn command(
        &self,
        args: &[OsString],
        extra_env: &[(&str, OsString)],
    ) -> Result<(Command, tempfile::NamedTempFile), GitCliError> {
        let global_config = tempfile::Builder::new()
            .prefix("thala-git-empty-global-")
            .tempfile()
            .map_err(|error| {
                GitCliError::Parse(format!("無法建立隔離的空 git global config：{error}"))
            })?;
        let mut command = Command::new(&self.git_bin);
        command
            .current_dir(&self.repo_dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", global_config.path())
            .env("HOME", &self.repo_dir)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0");
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_PREFIX",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
        ] {
            command.env_remove(key);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        Ok((command, global_config))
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
    use super::version_is_supported;

    #[test]
    fn git_version_gate_accepts_238_and_newer() {
        assert!(version_is_supported("git version 2.38.0"));
        assert!(version_is_supported("git version 2.43.0.windows.1"));
        assert!(version_is_supported("git version 3.0.0"));
        assert!(!version_is_supported("git version 2.37.9"));
        assert!(!version_is_supported("git version unknown"));
    }
}
