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
    let mut scenario = scenario.clone();
    if let Some(object) = scenario.as_object_mut() {
        object
            .entry("harness_from_executable")
            .or_insert(Value::Bool(true));
    }
    let scenario = runtime.write_scenario(&scenario)?;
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
        config.paths.credential_source_dir.clone(),
        config.api_profiles.clone(),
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
            let mut records = Vec::new();
            for path in files {
                // Each per-invocation record is one document with no trailing newline.
                let bytes = fs::read(path)?;
                records.extend(parse_argv_record(&bytes, !bytes.ends_with(b"\n"))?);
            }
            return Ok(records);
        }
    }
    let path = runtime.root.path().join("job-homes/job-test/argv.log");
    match fs::read(path) {
        Ok(bytes) => parse_argv_lines(&bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Parses one argv record. The fake harness can be caught partway through writing an unterminated
/// record, which then fails with end-of-input. That record is skipped, and a later poll reads it
/// whole. Any other parse failure is an error, including one in a newline-terminated line.
fn parse_argv_record(record: &[u8], unterminated: bool) -> io::Result<Option<Value>> {
    match serde_json::from_slice::<Value>(record) {
        Ok(value) => Ok(Some(value)),
        Err(error) if unterminated && error.is_eof() => Ok(None),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// Parses the newline-delimited argv log. Only its last segment can lack a trailing newline.
fn parse_argv_lines(bytes: &[u8]) -> io::Result<Vec<Value>> {
    let mut records = Vec::new();
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        if let Some(record) = parse_argv_record(line, !line.ends_with(b"\n"))? {
            records.push(record);
        }
    }
    Ok(records)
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
