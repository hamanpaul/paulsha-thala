use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::common::{self, TestRuntime};
use thala_domain::job::{LaunchKind, LaunchRecord};

/// Start the real daemon with an isolated config and only explicitly selected environment values.
/// The caller owns and must stop the returned child process.
pub fn spawn_daemon(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
) -> io::Result<Child> {
    spawn_daemon_with_env(runtime, config, &[])
}

/// Like [`spawn_daemon`], with extra variables set on the daemon process only (not on jobs).
pub fn spawn_daemon_with_env(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    daemon_env: &[(&str, &str)],
) -> io::Result<Child> {
    let _connection = thala_store::connection::open_path(Path::new(&runtime.paths.state_db))
        .map_err(|error| io::Error::other(error.to_string()))?;
    let config_path = runtime.root.path().join("daemon-test-config.json");
    fs::write(&config_path, serde_json::to_vec(config)?)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-daemon"));
    command
        .args(["--config", &config_path.to_string_lossy()])
        .env_clear()
        .envs(&config.inherited_env)
        .envs(daemon_env.iter().copied())
        .env("THALA_RUNTIME_INSTANCE_ID", "ri-wp7-test")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    common::add_git_to_command_path(&mut command);
    for table in &config.harness_tables {
        let kind = table.harness;
        let executable = config
            .harness_executables
            .get(&kind)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "fake harness is unresolved"))?;
        command.env(&table.executable_env, executable);
    }
    command.spawn()
}

/// Stops a daemon child and returns what it wrote to stderr. Failing tests call this from their
/// guards while unwinding, so the daemon's own diagnostics reach the test report.
///
/// A Core child inherits the daemon's stderr pipe and can outlive the daemon, so the read is bounded:
/// a pipe still held open after the daemon exits is reported as unread instead of blocking the test.
pub fn stop_daemon_and_read_stderr(child: &mut Child) -> String {
    let _ = child.kill();
    let _ = child.wait();
    let Some(mut stderr) = child.stderr.take() else {
        return "<daemon stderr is not piped or was already read>".to_owned();
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = io::Read::read_to_end(&mut stderr, &mut bytes);
        let _ = sender.send(bytes);
    });
    match receiver.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => "<daemon stderr is still open in a child process; not read>".to_owned(),
    }
}

/// Daemon-process environment that shortens the Core restart backoff for fixtures whose Core is a stub.
///
/// `thala-core` is still an empty binary (WP10), so each spawned Core exits at once. With the
/// production backoff (1, 2, 4 ... s) the daemon's tick loop sleeps between restarts and does not
/// rediscover job exits for seconds. Only test-support builds read these keys.
///
/// These must not go into `config.inherited_env`: that map becomes every job's `launch.env`, and the
/// wrapper refuses `THALA_*` keys other than `THALA_FAKE_*`.
pub const FAST_CORE_RESTART_ENV: [(&str, &str); 2] = [
    ("THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS", "50"),
    ("THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS", "50"),
];

pub fn prompt_launch(runtime: &TestRuntime, scenario: &Path) -> io::Result<LaunchRecord> {
    let environment = runtime
        .fake_harness_env("codex", scenario)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    Ok(common::launch_record(
        runtime,
        LaunchKind::Harness,
        [
            "exec",
            "--json",
            "-m",
            "gpt-6-luna",
            "--skip-git-repo-check",
            "-",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        environment,
        None,
    ))
}

pub fn write_prompt(runtime_dir: &Path, prompt: &str) -> io::Result<()> {
    fs::create_dir_all(runtime_dir)?;
    fs::write(runtime_dir.join("prompt.md"), prompt)
}
