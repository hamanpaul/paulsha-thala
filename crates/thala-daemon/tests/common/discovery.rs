use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;
use thala_daemon::agents::{load_harness_command_tables, HarnessCommandTable};
use thala_domain::agent::DiscoveryRecord;

use super::TestRuntime;

pub static DISCOVERY_TEST_LOCK: Mutex<()> = Mutex::new(());

pub fn harness_tables() -> io::Result<Vec<HarnessCommandTable>> {
    load_harness_command_tables(concat!(env!("CARGO_MANIFEST_DIR"), "/harness"))
}

pub fn fake_discovery_environment(
    runtime: &TestRuntime,
    scenario: &Value,
) -> io::Result<BTreeMap<String, String>> {
    let scenario = runtime.write_scenario(scenario)?;
    Ok(runtime
        .fake_harness_env("codex", &scenario)?
        .into_iter()
        .collect())
}

pub fn run_fake_discovery(
    runtime: &TestRuntime,
    scenario: &Value,
    concurrency: u32,
) -> io::Result<Vec<DiscoveryRecord>> {
    let config = super::daemon_config(runtime)?;
    let receiver = thala_daemon::discovery::queue_discovery(
        harness_tables()?,
        runtime.harness_executables.clone(),
        fake_discovery_environment(runtime, scenario)?,
        runtime.paths.credential_source_home.clone(),
        runtime.paths.state_dir.clone(),
        config.toolchain_executables,
        concurrency,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut records = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "discovery workers did not finish within 30 seconds",
            ));
        }
        match receiver.recv_timeout(remaining) {
            Ok(record) => records.push(record),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "discovery workers did not finish within 30 seconds",
                ));
            }
        }
    }
    records.sort_by_key(|record| record.harness);
    Ok(records)
}

pub fn argv_log(runtime: &TestRuntime) -> io::Result<Vec<Value>> {
    let scenario_path = runtime.root.path().join("scenario.json");
    if let Ok(scenario) = fs::read(&scenario_path)
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(io::Error::other))
    {
        if let Some(directory) = scenario.get("discovery_log_dir").and_then(Value::as_str) {
            let mut files = fs::read_dir(directory)?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .is_some_and(|extension| extension == "json")
                })
                .collect::<Vec<_>>();
            files.sort();
            return files
                .into_iter()
                .map(|path| {
                    let bytes = fs::read(path)?;
                    serde_json::from_slice(&bytes).map_err(io::Error::other)
                })
                .collect();
        }
    }
    let path = runtime.root.path().join("job-homes/job-test/argv.log");
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    content
        .lines()
        .map(|line| serde_json::from_str(line).map_err(io::Error::other))
        .collect()
}

pub fn paid_call_count(runtime: &TestRuntime) -> io::Result<u64> {
    let path = runtime.root.path().join("job-homes/job-test/paid.count");
    match fs::read_to_string(path) {
        Ok(content) => content
            .trim()
            .parse()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}
