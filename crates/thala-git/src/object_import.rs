//! Strict pack import into a private quarantine (spec §8.5, D-2).

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::{isolated_git_command, terminate_timed_child, GitCli, GitCliError};

/// Pipe `pack-objects --revs` from the attempt object directory into `index-pack --strict`
/// inside `quarantine`. Nothing is written to the shared object store.
pub fn import_revs_to_quarantine(
    git: &GitCli,
    rev_text: &str,
    attempt_objects: &Path,
    shared_objects: &Path,
    quarantine: &Path,
    timeout: Duration,
) -> Result<(), GitCliError> {
    let attempt = attempt_objects.to_string_lossy().into_owned();
    let shared = shared_objects.to_string_lossy().into_owned();
    let quarantine_text = quarantine.to_string_lossy().into_owned();
    let pack_env = [
        ("GIT_OBJECT_DIRECTORY", OsString::from(&attempt)),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", OsString::from(&shared)),
    ];
    let index_env = [
        ("GIT_OBJECT_DIRECTORY", OsString::from(&quarantine_text)),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", OsString::from(&shared)),
    ];
    let pack_args = [
        OsString::from("pack-objects"),
        OsString::from("--revs"),
        OsString::from("--stdout"),
        OsString::from("--delta-base-offset"),
    ];
    let index_args = [
        OsString::from("index-pack"),
        OsString::from("--strict"),
        OsString::from("--stdin"),
    ];
    let (mut pack_command, _pack_config) = isolated_git_command(
        &git.git_bin,
        &git.repo_dir,
        pack_args.iter().cloned(),
        &pack_env,
    )
    .map_err(|error| GitCliError::Parse(format!("無法建立隔離的 git 環境：{error}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        pack_command.process_group(0);
    }
    pack_command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut pack = pack_command.spawn().map_err(|error| GitCliError::Command {
        command: "git pack-objects --revs --stdout".into(),
        stderr: error.to_string(),
    })?;
    let pack_stdout = pack.stdout.take().ok_or_else(|| GitCliError::Command {
        command: "git pack-objects --revs --stdout".into(),
        stderr: "stdout pipe was not created".into(),
    })?;
    let (mut index_command, _index_config) = isolated_git_command(
        &git.git_bin,
        &git.repo_dir,
        index_args.iter().cloned(),
        &index_env,
    )
    .map_err(|error| GitCliError::Parse(format!("無法建立隔離的 git 環境：{error}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        index_command.process_group(0);
    }
    index_command
        .stdin(Stdio::from(pack_stdout))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut index = index_command
        .spawn()
        .map_err(|error| GitCliError::Command {
            command: "git index-pack --strict --stdin".into(),
            stderr: error.to_string(),
        })?;
    let mut pack_stderr = pack.stderr.take();
    let mut index_stderr = index.stderr.take();
    let pack_err_thread = pack_stderr
        .take()
        .map(|mut pipe| thread::spawn(move || read_to_end(&mut pipe)));
    let index_err_thread = index_stderr
        .take()
        .map(|mut pipe| thread::spawn(move || read_to_end(&mut pipe)));
    if let Some(mut stdin) = pack.stdin.take() {
        let _ = stdin.write_all(rev_text.as_bytes());
        drop(stdin);
    }
    let started = Instant::now();
    let mut pack_status = None;
    let mut index_status = None;
    loop {
        if pack_status.is_none() {
            match pack.try_wait() {
                Ok(status) => pack_status = status,
                Err(error) => {
                    terminate_timed_child(&mut pack);
                    terminate_timed_child(&mut index);
                    let _ = pack.wait();
                    let _ = index.wait();
                    return Err(GitCliError::Command {
                        command: "git pack-objects --revs --stdout".into(),
                        stderr: error.to_string(),
                    });
                }
            }
        }
        if index_status.is_none() {
            match index.try_wait() {
                Ok(status) => index_status = status,
                Err(error) => {
                    terminate_timed_child(&mut pack);
                    terminate_timed_child(&mut index);
                    let _ = pack.wait();
                    let _ = index.wait();
                    return Err(GitCliError::Command {
                        command: "git index-pack --strict --stdin".into(),
                        stderr: error.to_string(),
                    });
                }
            }
        }
        if pack_status.is_some() && index_status.is_some() {
            break;
        }
        if started.elapsed() >= timeout {
            terminate_timed_child(&mut pack);
            terminate_timed_child(&mut index);
            let _ = pack.wait();
            let _ = index.wait();
            return Err(GitCliError::Command {
                command: "git pack-objects | index-pack".into(),
                stderr: format!("timed out after {} ms", timeout.as_millis()),
            });
        }
        thread::sleep(Duration::from_millis(10));
    }
    let pack_stderr = join_stderr(pack_err_thread);
    let index_stderr = join_stderr(index_err_thread);
    let pack_ok = pack_status.is_some_and(|status| status.success());
    let index_ok = index_status.is_some_and(|status| status.success());
    if pack_ok && index_ok {
        return Ok(());
    }
    // An empty rev list still makes pack-objects exit 0 and index-pack reject the empty pack.
    if pack_ok && index_stderr.to_ascii_lowercase().contains("empty") {
        return Ok(());
    }
    Err(GitCliError::Command {
        command: "git pack-objects | index-pack --strict".into(),
        stderr: format!(
            "pack-objects: {}; index-pack: {}",
            pack_stderr.trim(),
            index_stderr.trim()
        ),
    })
}

fn read_to_end(pipe: &mut impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    bytes
}

fn join_stderr(thread: Option<thread::JoinHandle<Vec<u8>>>) -> String {
    thread
        .and_then(|handle| handle.join().ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}
