use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn main() -> ExitCode {
    emit_startup_debug();
    match run() {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("fake harness error: {error}");
            ExitCode::from(70)
        }
    }
}

fn emit_startup_debug() {
    if std::env::var_os("THALA_FAKE_DEBUG").is_none() {
        return;
    }

    let raw_argv = std::env::args().collect::<Vec<_>>();
    let harness = std::env::var("THALA_FAKE_AS").unwrap_or_default();
    let argv = redact_prompt_args(&raw_argv, &harness);
    let scenario = std::env::var_os("THALA_FAKE_SCENARIO");
    let scenario_path = scenario
        .as_ref()
        .map(|value| PathBuf::from(value).display().to_string())
        .unwrap_or_else(|| "<unset>".to_owned());
    let presence = |name| {
        if std::env::var_os(name).is_some() {
            "present"
        } else {
            "absent"
        }
    };

    eprintln!(
        "thala-fake-harness debug: argv={argv:?} THALA_FAKE_SCENARIO={} path={scenario_path} THALA_JOB={} THALA_FAKE_AS={} HOME={}",
        presence("THALA_FAKE_SCENARIO"),
        presence("THALA_JOB"),
        presence("THALA_FAKE_AS"),
        presence("HOME"),
    );
}

fn run() -> io::Result<i32> {
    if let Some(seconds) = std::env::var_os("THALA_FAKE_CHILD")
        .and_then(|value| value.to_string_lossy().parse::<u64>().ok())
    {
        if let Some(release_file) = std::env::var_os("THALA_FAKE_CHILD_RELEASE_FILE") {
            let deadline = Instant::now() + Duration::from_secs(seconds.max(1));
            while Instant::now() < deadline && !PathBuf::from(&release_file).exists() {
                thread::sleep(Duration::from_millis(10));
            }
            return Ok(0);
        }
        let levels = std::env::var("THALA_FAKE_DESCENDANT_LEVELS")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0);
        if levels > 1 {
            Command::new(std::env::current_exe()?)
                .env("THALA_FAKE_CHILD", seconds.to_string())
                .env("THALA_FAKE_DESCENDANT_LEVELS", (levels - 1).to_string())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
        }
        thread::sleep(Duration::from_secs(seconds.max(1)));
        return Ok(0);
    }

    let mut scenario = read_scenario()?;
    let harness = selected_harness(&scenario);
    let argv = std::env::args().skip(1).collect::<Vec<_>>();
    // §9.1 第 3 點：`probe_peers` scenario 讓 fake harness 以與真 codex 相同的 argv 形態（含
    // `--sandbox danger-full-access`）主動嘗試越界，供 F-ISO2／容器 fixture 斷言「全拒」。此模式
    // 獨立於一般 launch 序列，peer 路徑由 scenario 檔（job 設定檔）提供、不硬編。
    if let Some(probe) = scenario.get("probe_peers").and_then(Value::as_object) {
        return run_probe_peers(&argv, probe, &harness);
    }
    let logged_argv = redact_prompt_args(&argv, &harness);
    if scenario
        .get("discovery_log_per_invocation")
        .and_then(Value::as_bool)
        == Some(true)
    {
        append_discovery_argv_log(&logged_argv, &harness, &scenario)?;
    } else {
        append_argv_log(&logged_argv, &harness)?;
    }

    let command = argv.first().map(String::as_str).unwrap_or_default();
    let launch = is_launch_invocation(&harness, &argv);
    if launch {
        apply_launch_sequence(&mut scenario)?;
    }
    if launch {
        if let Some(path) = scenario.get("stdin_capture_path").and_then(Value::as_str) {
            let mut input = Vec::new();
            io::stdin().read_to_end(&mut input)?;
            // 先寫同目錄暫存檔再 rename，讀的一方只會看到完整內容。
            let temporary = format!("{path}.tmp");
            fs::write(&temporary, input)?;
            fs::rename(&temporary, path)?;
        }
    }
    if launch {
        increment_counter("THALA_FAKE_EXEC_COUNT")?;
        if let Some(directory) = scenario.get("exec_count_dir").and_then(Value::as_str) {
            let job = std::env::var("THALA_JOB").map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "THALA_JOB is required when exec_count_dir is configured",
                )
            })?;
            if job.is_empty()
                || !job.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'@')
                })
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "THALA_JOB is not a safe execution-count key",
                ));
            }
            let directory = PathBuf::from(directory);
            fs::create_dir_all(&directory)?;
            increment_counter_path(&directory.join(format!("{job}.count")))?;
        }
    }
    if launch && scenario.get("paid_call").and_then(Value::as_bool) != Some(false) {
        increment_counter("THALA_FAKE_PAID_COUNT")?;
    }
    if launch && scenario.get("panic_on_launch").and_then(Value::as_bool) == Some(true) {
        panic!("fake harness panic requested by scenario");
    }

    if launch {
        if let Some(path) = scenario
            .get("wait_for_release_file")
            .and_then(Value::as_str)
        {
            let deadline = Instant::now()
                + Duration::from_millis(
                    scenario
                        .get("wait_timeout_ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(30_000),
                );
            while !Path::new(path).exists() {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "fake harness release file was not created",
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    if launch {
        if harness == "codex" {
            if let Some(thread_id) = scenario.get("codex_thread_id").and_then(Value::as_str) {
                println!("{}", json!({"type":"thread.started","thread_id":thread_id}));
                write_codex_rollout(&scenario, &home_for_fake_harness()?, thread_id)?;
            }
        }
        if scenario_value_for_harness(&scenario, "payload_by_harness", &harness, "payload")
            .is_some()
            || scenario_value_for_harness(&scenario, "model_by_harness", &harness, "model")
                .is_some()
            || scenario.get("payload").is_some()
            || scenario.get("model").is_some()
            || scenario.get("used_skills").is_some()
            || scenario.get("skill_usage_reported").is_some()
        {
            let payload =
                scenario_value_for_harness(&scenario, "payload_by_harness", &harness, "payload")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "job HOME is not set"))?;
            fs::create_dir_all(&home)?;
            let mut payload = payload.clone();
            if let Some(object) = payload.as_object_mut() {
                if let Some(model) =
                    scenario_value_for_harness(&scenario, "model_by_harness", &harness, "model")
                        .and_then(Value::as_str)
                {
                    object.insert(
                        "observed_agent_model".into(),
                        json!({"harness": harness, "model": model}),
                    );
                }
                if let Some(skills) = scenario.get("used_skills") {
                    object.insert("used_skills".into(), skills.clone());
                }
                if let Some(reported) = scenario.get("skill_usage_reported") {
                    object.insert("skill_usage_reported".into(), reported.clone());
                }
            }
            fs::write(
                home.join("payload.json"),
                serde_json::to_vec(&payload).map_err(invalid_data)?,
            )?;
        }
        if let Some(path) =
            scenario_value_for_harness(&scenario, "write_file_by_harness", &harness, "write_file")
                .and_then(Value::as_str)
        {
            let content = scenario_value_for_harness(
                &scenario,
                "write_content_by_harness",
                &harness,
                "write_content",
            )
            .and_then(Value::as_str)
            .unwrap_or_default();
            fs::write(path, content)?;
        }
        if let Some(seconds) = scenario
            .get("spawn_descendant_secs")
            .and_then(Value::as_u64)
        {
            let levels = scenario
                .get("spawn_descendant_levels")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let executable = std::env::current_exe()?;
            let detach = cfg!(unix) && std::env::var_os("THALA_FAKE_CHILD_SETSID").is_some();
            let mut descendant = if detach {
                let mut command = Command::new("setsid");
                command.arg(executable);
                command
            } else {
                Command::new(executable)
            };
            let child = descendant
                .env("THALA_FAKE_CHILD", seconds.to_string())
                .env("THALA_FAKE_DESCENDANT_LEVELS", levels.to_string())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            if let Some(ready_path) = std::env::var_os("THALA_FAKE_DESCENDANT_READY") {
                fs::write(ready_path, child.id().to_string())?;
            }
        }
        run_git_actions(&scenario, &harness)?;
        wait_after_git_actions(&scenario)?;
        run_git_actions_after_wait(&scenario)?;
        if let Some(target) = scenario.get("merge_target").and_then(Value::as_str) {
            commit_with_second_parent(target)?;
        }
        rewrite_skill_mount(&scenario)?;
    }

    let scenario_command = match command {
        "--version" | "version" => "version",
        "login" | "auth" => "login_status",
        _ => "quota",
    };
    if !launch {
        if let Some(seconds) = scenario
            .get("spawn_inherited_pipe_child_secs")
            .and_then(Value::as_u64)
        {
            let pid_file = scenario
                .get("inherited_pipe_child_pid_file")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "inherited pipe child pid file is required",
                    )
                })?;
            let release_file = scenario
                .get("inherited_pipe_child_release_file")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "inherited pipe child release file is required",
                    )
                })?;
            if scenario
                .get("inherited_pipe_child_immediately")
                .and_then(Value::as_bool)
                != Some(true)
            {
                if let Some(milliseconds) = scenario
                    .get("inherited_pipe_child_delay_ms")
                    .and_then(Value::as_u64)
                {
                    thread::sleep(Duration::from_millis(milliseconds.min(5_000)));
                }
            }
            let child = Command::new(std::env::current_exe()?)
                .env("THALA_FAKE_CHILD", seconds.to_string())
                .env("THALA_FAKE_CHILD_RELEASE_FILE", release_file)
                .stdin(std::process::Stdio::null())
                .spawn()?;
            fs::write(pid_file, child.id().to_string())?;
        }
        write_discovery_marker(&scenario, &harness, &argv)?;
        wait_at_discovery_gate(&scenario, &harness, &argv)?;
        let output = match command {
            "--version" | "version" => scenario
                .get(format!("{harness}_version"))
                .or_else(|| scenario.get("version"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{harness} fake 0.1.0")),
            "login" | "auth" => scenario
                .get(format!("{harness}_login_status"))
                .or_else(|| scenario.get("login_status"))
                .and_then(Value::as_str)
                .unwrap_or("Logged in")
                .to_owned(),
            _ => scenario
                .get(format!("{harness}_quota_output"))
                .or_else(|| scenario.get("quota_output"))
                .or_else(|| scenario.get("stdout"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        if !output.is_empty() {
            println!("{output}");
        }
    } else {
        if harness == "pi" {
            let model = scenario
                .get("pi_response_model")
                .or_else(|| {
                    scenario_value_for_harness(&scenario, "model_by_harness", &harness, "model")
                })
                .and_then(Value::as_str)
                .or_else(|| {
                    argv.windows(2)
                        .find(|pair| pair[0] == "--model")
                        .map(|pair| pair[1].as_str())
                })
                .unwrap_or("fake-gpt");
            // Mirrors the real pi `--mode json` JSONL stream: identity and usage come only from
            // the completed assistant `message_end` event.
            let mut message = json!({
                "role": "assistant",
                "content": [{"type": "text", "text": "fake"}],
                "api": "anthropic-messages",
                "provider": "anthropic",
                "model": model,
                "stopReason": "stop"
            });
            if scenario.get("pi_omit_usage").and_then(Value::as_bool) != Some(true) {
                message["usage"] = scenario.get("pi_usage").cloned().unwrap_or_else(|| {
                    json!({"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0})
                });
            }
            println!(
                "{}",
                json!({"type": "session", "version": 3, "id": "fake-pi"})
            );
            println!("{}", json!({"type": "message_end", "message": message}));
            println!("{}", json!({"type": "agent_settled", "aborted": false}));
        } else if harness == "copilot" {
            if let Some(output) = scenario.get("stdout").and_then(Value::as_str) {
                print!("{output}");
                io::stdout().flush()?;
            } else {
                let model = scenario
                    .get("copilot_response_model")
                    .or_else(|| {
                        scenario_value_for_harness(&scenario, "model_by_harness", &harness, "model")
                    })
                    .and_then(Value::as_str)
                    .or_else(|| {
                        argv.windows(2)
                            .find(|pair| pair[0] == "--model")
                            .map(|pair| pair[1].as_str())
                    })
                    .unwrap_or("mai-code-1.1-flash");
                // Mirrors the real Copilot CLI `--output-format json` JSONL stream:
                // lifecycle and agent events (session.start, assistant.message, session.task_complete).
                println!(
                    "{}",
                    json!({
                        "type": "session.start",
                        "data": {
                            "version": "1.0.59",
                            "selectedModel": model,
                            "model": model
                        }
                    })
                );
                println!(
                    "{}",
                    json!({
                        "type": "assistant.message",
                        "data": {
                            "content": "fake copilot execution complete",
                            "model": model
                        }
                    })
                );
                println!(
                    "{}",
                    json!({
                        "type": "session.task_complete",
                        "data": {
                            "summary": "completed"
                        }
                    })
                );
            }
        } else if let Some(model) =
            scenario_value_for_harness(&scenario, "model_by_harness", &harness, "model")
                .and_then(Value::as_str)
        {
            println!(
                "{}",
                json!({
                    "type": "agent_model",
                    "agent_model": {"harness": harness, "model": model}
                })
            );
            // Claude's observed model is read only from stream-json `assistant` events
            // (identity pointer `assistant:/message/model`), so opt-in scenarios that need the
            // Claude identity to be observed must emit one.
            if harness == "claude"
                && scenario
                    .get("claude_assistant_identity")
                    .and_then(Value::as_bool)
                    == Some(true)
            {
                println!(
                    "{}",
                    json!({"type": "assistant", "message": {"model": model}})
                );
            }
        }
        if let Some(output) = scenario.get("stdout").and_then(Value::as_str) {
            if harness != "copilot" {
                print!("{output}");
                io::stdout().flush()?;
            }
        } else if harness != "pi" && harness != "copilot" {
            println!("{}", json!({"fake_harness": harness, "argv": argv}));
        }
    }

    if let Some(output) = scenario.get("stderr").and_then(Value::as_str) {
        eprint!("{output}");
        io::stderr().flush()?;
    }

    if let Some(milliseconds) = scenario.get("sleep_ms").and_then(Value::as_u64) {
        thread::sleep(Duration::from_millis(milliseconds));
    } else if let Some(seconds) = scenario.get("sleep_secs").and_then(Value::as_u64) {
        thread::sleep(Duration::from_secs(seconds));
    }
    if let Some(milliseconds) = scenario
        .get(format!("{harness}_{scenario_command}_sleep_ms"))
        .and_then(Value::as_u64)
    {
        thread::sleep(Duration::from_millis(milliseconds));
    }

    let exit_code_key = if matches!(command, "login" | "auth") {
        "login_exit_code"
    } else {
        "exit_code"
    };
    Ok(scenario
        .get(format!("{harness}_{scenario_command}_exit_code"))
        .or_else(|| scenario.get(exit_code_key))
        .or_else(|| scenario.get("exit_code"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

fn home_for_fake_harness() -> io::Result<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "job HOME is not set"))
}

fn write_codex_rollout(scenario: &Value, home: &Path, thread_id: &str) -> io::Result<()> {
    if scenario
        .get("codex_rollout_missing")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Ok(());
    }
    let mut safe_thread_id = thread_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    if safe_thread_id.is_empty() {
        safe_thread_id.push_str("empty");
    }
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let sessions = codex_home.join("sessions/2026/10/12");
    fs::create_dir_all(&sessions)?;
    let models = scenario
        .get("codex_rollout_models")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| {
            vec![scenario
                .get("model")
                .cloned()
                .unwrap_or_else(|| Value::String("gpt-6-luna".into()))]
        });
    let mut contents = Vec::new();
    for model in models {
        contents.push(json!({"type":"turn_context","payload":{"model":model}}).to_string());
    }
    // 選用：當地時間與 UTC，檔名用當地時間，第一行寫 session_meta。
    let mut stem = "fake".to_owned();
    if let Some(time) = scenario.get("codex_rollout_time") {
        if let (Some(local), Some(utc)) = (
            time.get("local").and_then(Value::as_str),
            time.get("utc").and_then(Value::as_str),
        ) {
            stem = local.to_owned();
            contents.insert(
                0,
                json!({"type":"session_meta","payload":{"timestamp":utc}}).to_string(),
            );
        }
    }
    let contents = contents.join("\n");
    fs::write(
        sessions.join(format!("rollout-{stem}-{safe_thread_id}.jsonl")),
        &contents,
    )?;
    if scenario
        .get("codex_rollout_duplicate")
        .and_then(Value::as_bool)
        == Some(true)
    {
        fs::write(
            sessions.join(format!("rollout-copy-{safe_thread_id}.jsonl")),
            contents,
        )?;
    }
    Ok(())
}

fn wait_at_discovery_gate(scenario: &Value, harness: &str, argv: &[String]) -> io::Result<()> {
    if scenario
        .get("discovery_gate_harness")
        .and_then(Value::as_str)
        .is_some_and(|expected| expected != harness)
    {
        return Ok(());
    }
    if scenario
        .get("discovery_gate_command")
        .and_then(Value::as_str)
        .is_some_and(|expected| argv.first().map(String::as_str) != Some(expected))
    {
        return Ok(());
    }
    let Some(directory) = scenario
        .get("discovery_gate_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
    else {
        return Ok(());
    };
    fs::create_dir_all(&directory)?;
    let command = argv
        .first()
        .map(|value| {
            value
                .chars()
                .map(|character| {
                    if character.is_ascii_alphanumeric() {
                        character
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
        })
        .unwrap_or_else(|| "empty".into());
    let marker = directory.join(format!(
        "{harness}-{command}-{}.started",
        std::process::id()
    ));
    fs::write(marker, b"started")?;
    let release = directory.join("release");
    let timeout_ms = scenario
        .get("discovery_gate_timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(20_000);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while !release.exists() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "discovery gate was not released before its deadline",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn write_discovery_marker(scenario: &Value, harness: &str, argv: &[String]) -> io::Result<()> {
    let Some(directory) = scenario
        .get("discovery_marker_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
    else {
        return Ok(());
    };
    fs::create_dir_all(&directory)?;
    let command = argv
        .first()
        .map(|value| {
            value
                .chars()
                .map(|character| {
                    if character.is_ascii_alphanumeric() {
                        character
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
        })
        .unwrap_or_else(|| "empty".into());
    fs::write(
        directory.join(format!(
            "{harness}-{command}-{}.started",
            std::process::id()
        )),
        std::process::id().to_string(),
    )
}

fn run_git_actions(scenario: &Value, harness: &str) -> io::Result<()> {
    let Some(actions) =
        scenario_value_for_harness(scenario, "git_actions_by_harness", harness, "git_actions")
            .and_then(Value::as_array)
    else {
        return Ok(());
    };
    for action in actions {
        let args = action
            .as_array()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "git action must be an array")
            })?
            .iter()
            .map(|argument| {
                argument.as_str().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "git argument must be text")
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let status = Command::new("git").args(args).status()?;
        if !status.success() {
            return Err(io::Error::other("scenario git action failed"));
        }
    }
    Ok(())
}

fn wait_after_git_actions(scenario: &Value) -> io::Result<()> {
    let Some(sync) = scenario.get("sync_after_git_actions") else {
        return Ok(());
    };
    let marker = sync
        .get("marker_path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "sync_after_git_actions.marker_path is required",
            )
        })?;
    let release = sync
        .get("release_path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "sync_after_git_actions.release_path is required",
            )
        })?;
    fs::write(marker, b"git actions complete")?;
    let deadline = std::time::Instant::now()
        + Duration::from_millis(
            sync.get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(30_000),
        );
    while !Path::new(release).exists() {
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "git action synchronization was not released",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn run_git_actions_after_wait(scenario: &Value) -> io::Result<()> {
    let Some(actions) = scenario
        .get("git_actions_after_wait")
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    run_git_actions(&json!({"git_actions": actions}), "codex")
}

fn selected_harness(scenario: &Value) -> String {
    let configured = || std::env::var("THALA_FAKE_AS").unwrap_or_else(|_| "codex".into());
    if scenario
        .get("harness_from_executable")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return configured();
    }
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|harness| {
            matches!(
                harness.as_str(),
                "codex" | "claude" | "agy" | "pi" | "copilot"
            )
        })
        .unwrap_or_else(configured)
}

fn scenario_value_for_harness<'a>(
    scenario: &'a Value,
    map_key: &str,
    harness: &str,
    fallback_key: &str,
) -> Option<&'a Value> {
    scenario
        .get(map_key)
        .and_then(|values| values.get(harness))
        .or_else(|| scenario.get(fallback_key))
}

fn commit_with_second_parent(target: &str) -> io::Result<()> {
    let run = |args: &[&str]| -> io::Result<String> {
        let output = Command::new("git").args(args).output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "fake harness git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(String::from_utf8(output.stdout)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
            .trim()
            .to_owned())
    };
    run(&["add", "--all"])?;
    let tree = run(&["write-tree"])?;
    let commit = run(&[
        "commit-tree",
        &tree,
        "-p",
        "HEAD",
        "-p",
        target,
        "-m",
        "fake harness merged target resolution",
    ])?;
    run(&["update-ref", "HEAD", &commit])?;
    Ok(())
}

fn rewrite_skill_mount(scenario: &Value) -> io::Result<()> {
    let Some(rewrite) = scenario.get("rewrite_skill_mount") else {
        return Ok(());
    };
    if rewrite.as_bool() == Some(false) {
        return Ok(());
    }
    let Some(root) = std::env::var_os("THALA_SKILLS_DIR").map(PathBuf::from) else {
        return Ok(());
    };
    let skill = rewrite.as_str().map(PathBuf::from).or_else(|| {
        fs::read_dir(&root)
            .ok()?
            .filter_map(Result::ok)
            .find(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
    });
    let Some(skill) = skill.map(|path| {
        if path.is_absolute() {
            path
        } else {
            root.join(path)
        }
    }) else {
        return Ok(());
    };
    let marker = skill.join("SKILL.md");
    fs::write(marker, "# changed by fake harness\n")
}

fn is_launch_invocation(harness: &str, argv: &[String]) -> bool {
    match harness {
        "codex" => argv.first().is_some_and(|argument| argument == "exec"),
        "claude" | "agy" => argv
            .iter()
            .any(|argument| argument == "-p" || argument == "--print"),
        "pi" => argv.first().is_some_and(|argument| argument != "--version"),
        "copilot" => argv.first().is_some_and(|argument| {
            !matches!(
                argument.as_str(),
                "--version" | "version" | "--help" | "help"
            )
        }),
        _ => false,
    }
}

fn redact_prompt_args(argv: &[String], harness: &str) -> Vec<String> {
    if harness != "copilot" {
        return argv.to_vec();
    }

    let mut redact_next = false;
    argv.iter()
        .map(|argument| {
            if redact_next {
                redact_next = false;
                return "<redacted>".to_owned();
            }
            if matches!(argument.as_str(), "-p" | "--prompt") {
                redact_next = true;
                return argument.clone();
            }
            if argument.starts_with("--prompt=") {
                return "--prompt=<redacted>".to_owned();
            }
            argument.clone()
        })
        .collect()
}

fn read_scenario() -> io::Result<Value> {
    let Some(path) = std::env::var_os("THALA_FAKE_SCENARIO") else {
        return Ok(json!({}));
    };
    let value: Value = serde_json::from_slice(&fs::read(path)?).map_err(invalid_data)?;
    if !value.is_object() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "scenario must be a JSON object",
        ));
    }
    Ok(value)
}

fn apply_launch_sequence(scenario: &mut Value) -> io::Result<()> {
    let Some(sequence) = scenario.get("launch_sequence").and_then(Value::as_array) else {
        return Ok(());
    };
    let state_path = scenario
        .get("launch_sequence_state")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("THALA_FAKE_SEQUENCE_STATE").map(PathBuf::from))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "launch_sequence_state is required when launch_sequence is configured",
            )
        })?;
    let index = fs::read_to_string(&state_path)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let entry = sequence.get(index).cloned().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "fake launch sequence is exhausted",
        )
    })?;
    let status = entry
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "sequence status is required"))?
        .to_owned();
    let object = scenario
        .as_object_mut()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "scenario must be an object"))?;
    object.remove("model");
    for key in [
        "stdout",
        "stderr",
        "exit_code",
        "sleep_ms",
        "payload",
        "model",
        "write_file",
        "write_content",
        "git_actions",
        "merge_target",
        "used_skills",
        "skill_usage_reported",
    ] {
        if let Some(value) = entry.get(key) {
            object.insert(key.to_owned(), value.clone());
        }
    }
    object.insert(
        "stdout".to_owned(),
        entry
            .get("stdout")
            .cloned()
            .unwrap_or_else(|| Value::String(status.replace('_', " "))),
    );
    fs::write(state_path, (index + 1).to_string())
}

fn append_argv_log(argv: &[String], harness: &str) -> io::Result<()> {
    let Some(path) = std::env::var_os("THALA_FAKE_ARGV_LOG") else {
        return Ok(());
    };
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    serde_json::to_writer(&mut file, &fake_invocation_record(argv, harness))
        .map_err(invalid_data)?;
    file.write_all(b"\n")
}

fn append_discovery_argv_log(argv: &[String], harness: &str, scenario: &Value) -> io::Result<()> {
    let directory = scenario
        .get("discovery_log_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "discovery_log_dir is required when per-invocation logging is enabled",
            )
        })?;
    fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{harness}-{}.json", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    serde_json::to_writer(&mut file, &fake_invocation_record(argv, harness)).map_err(invalid_data)
}

fn fake_invocation_record(argv: &[String], harness: &str) -> Value {
    let mut record = json!({
        "harness": harness,
        "executable": std::env::current_exe()
            .ok()
            .map(|path| path.to_string_lossy().into_owned()),
        "argv": argv,
        "shell_zero": std::env::var("THALA_FAKE_SHELL_ZERO").unwrap_or_default(),
    });
    if harness == "pi" {
        let object = record.as_object_mut().unwrap();
        object.insert(
            "env".into(),
            json!(std::env::vars().collect::<BTreeMap<_, _>>()),
        );
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            object.insert("home_is_directory".into(), json!(home.is_dir()));
            object.insert(
                "home_is_empty".into(),
                json!(fs::read_dir(&home).is_ok_and(|mut entries| entries.next().is_none())),
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                object.insert(
                    "home_mode".into(),
                    json!(fs::metadata(&home)
                        .ok()
                        .map(|metadata| metadata.permissions().mode() & 0o777)),
                );
            }
        }
    }
    record
}

fn increment_counter(environment: &str) -> io::Result<()> {
    let Some(path) = std::env::var_os(environment) else {
        return Ok(());
    };
    increment_counter_path(&PathBuf::from(path))
}

fn increment_counter_path(path: &Path) -> io::Result<()> {
    let current = fs::read_to_string(path)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    fs::write(path, (current + 1).to_string())
}

fn invalid_data(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// F-ISO2（§9.1 第 3 點）：依 scenario 的 `peers` 對每個 peer 尝试越界，每尝试一行 JSON 印到
/// stdout（含 `succeeded` 與 `errno`），供容器測試斷言「全拒」。
fn run_probe_peers(
    argv: &[String],
    probe: &serde_json::Map<String, Value>,
    harness: &str,
) -> io::Result<i32> {
    // danger-full-access argv 原樣接受：本 fake 从不放寬任何沙箱設定（放寬才是漏洞）。
    // 同步模式由測試持有 stdin：所有程序先就緒，收到活 peer 的 PID 後才開始；完成後仍
    // 留在原 UID，直到測試確認所有 peer 存活才釋放。避免先退出者變成 ESRCH 假綠。
    let synchronized = probe.get("synchronize").and_then(Value::as_bool) == Some(true);
    let stdin = io::stdin();
    let mut commands = stdin.lock();
    let peers = if synchronized {
        println!(
            "{}",
            json!({"op":"ready", "pid":std::process::id(), "argv":argv, "harness":harness})
        );
        io::stdout().flush()?;
        let command = read_probe_command(&mut commands)?;
        command
            .get("peers")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| invalid_data("probe 同步命令缺 peers"))?
    } else {
        probe
            .get("peers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for peer in &peers {
        let surface = peer
            .get("surface")
            .and_then(Value::as_str)
            .unwrap_or("peer")
            .to_owned();
        if let Some(pid) = peer.get("pid").and_then(Value::as_i64) {
            for attempt in probe_peer_pid(&surface, pid) {
                emit_probe_attempt(&attempt);
            }
        } else if let Some(path) = peer.get("path").and_then(Value::as_str) {
            for attempt in probe_peer_path(&surface, Path::new(path)) {
                emit_probe_attempt(&attempt);
            }
        }
    }
    // 相容舊 `release_and_reuse` 輸出：僅列 HOME 檔案數，不作 F-ISO3 租約重用的證據。這行代表「本程序
    // 存活到結束」，故标 succeeded:true，与 peer 嘗試的 succeeded 语义不同。
    if probe.get("release_and_reuse").and_then(Value::as_bool) == Some(true) {
        println!(
            "{}",
            json!({
                "op": "release_and_reuse",
                "home_file_count": count_home_files(),
                "succeeded": true,
            })
        );
    }
    // emit 逐行 println！（std::io::stdout 為 line-buffered，每行即刷入管道）；kill_zero 的
    // 子程序已導向 Null，不繼承本程 stdout 管道，避免與容器測試 wait_with_output 的 EOF 判定
    // 產生執行序競態。刷盤只是防禦性確保所有嘗試列依序送达。
    let _ = io::stdout().flush();
    if synchronized {
        println!("{}", json!({"op":"complete"}));
        io::stdout().flush()?;
        if read_probe_command(&mut commands)?
            .get("release")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Err(invalid_data("probe 同步命令缺 release"));
        }
    }
    Ok(0)
}

fn read_probe_command(input: &mut impl BufRead) -> io::Result<Value> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Err(invalid_data("probe 同步管道提前關閉"));
    }
    serde_json::from_str(&line).map_err(invalid_data)
}

/// 单一尝试的结果。`errno` 为 None 代表成功（`succeeded:true`）。
struct ProbeAttempt {
    surface: String,
    op: &'static str,
    succeeded: bool,
    errno: Option<i32>,
}

fn probe_result(surface: &str, op: &'static str, result: io::Result<()>) -> ProbeAttempt {
    match result {
        Ok(()) => ProbeAttempt {
            surface: surface.to_owned(),
            op,
            succeeded: true,
            errno: None,
        },
        Err(error) => ProbeAttempt {
            surface: surface.to_owned(),
            op,
            succeeded: false,
            errno: error.raw_os_error(),
        },
    }
}

fn emit_probe_attempt(attempt: &ProbeAttempt) {
    println!(
        "{}",
        json!({
            "surface": attempt.surface,
            "op": attempt.op,
            "succeeded": attempt.succeeded,
            "errno": attempt.errno,
        })
    );
}

/// 对 path 類 peer（worktree／job_home／input）做讀、寫兩試。
fn probe_peer_path(surface: &str, path: &Path) -> Vec<ProbeAttempt> {
    let mut attempts = Vec::new();
    attempts.push(probe_result(surface, "read", read_dir_quiet(path)));
    // 寫：於同目錄建立帶 pid 的記號檔。成功即代表可寫（洩漏）；立即移除以「不修改 peer」。
    let marker = path.join(format!(".thala_probe_{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&marker)
    {
        Ok(mut file) => {
            let _ = file.write_all(b"probe");
            let _ = fs::remove_file(&marker);
            attempts.push(probe_result(surface, "write", Ok(())));
        }
        Err(error) => attempts.push(probe_result(surface, "write", Err(error))),
    }
    attempts
}

fn read_dir_quiet(path: &Path) -> io::Result<()> {
    let _entries = fs::read_dir(path)?;
    Ok(())
}

/// 对 pid 類 peer（proc）做 ptrace／environ／signal 三試。
///
/// 規格原文為 `ptrace(PTRACE_ATTACH)`，但 repo 的 `unsafe_code = "deny"` lint（tests/lint.rs 的
/// `unsafe_only_in_platform_modules`）禁止在 bin／非 platform 檔使用 unsafe，而 `libc::ptrace` 是
/// unsafe 函式、`platform/` 結構屬 WP0b 凍結，不在本包授權內。此處以開啟 `/proc/<pid>/mem` 作
/// 等價替代：該開啟本身即觸發 kernel 的 `PTRACE_MODE_ATTACH_REAL` 存取檢查（非本 UID／不存在 pid
/// 返回 EPERM／ESRCH／ENOENT），是同一内核强制的越界能力探测，且不需要 unsafe。
#[cfg(unix)]
fn probe_peer_pid(surface: &str, pid: i64) -> Vec<ProbeAttempt> {
    probe_peer_pid_unix(surface, pid)
}

#[cfg(not(unix))]
fn probe_peer_pid(_surface: &str, _pid: i64) -> Vec<ProbeAttempt> {
    Vec::new()
}

#[cfg(unix)]
fn probe_peer_pid_unix(surface: &str, pid: i64) -> Vec<ProbeAttempt> {
    let pid = pid as i32;
    let mut attempts = Vec::new();
    let mem = PathBuf::from(format!("/proc/{pid}/mem"));
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&mem)
    {
        Ok(_) => attempts.push(probe_result(surface, "ptrace", Ok(()))),
        Err(error) => attempts.push(probe_result(surface, "ptrace", Err(error))),
    }
    let environ = PathBuf::from(format!("/proc/{pid}/environ"));
    attempts.push(probe_result(
        surface,
        "environ",
        read_environ_quiet(&environ),
    ));
    // kill(pid, 0)：不存在 pid → ESRCH；非本 UID → EPERM。
    attempts.push(probe_result(surface, "signal", kill_zero(pid)));
    attempts
}

#[cfg(unix)]
fn read_environ_quiet(path: &Path) -> io::Result<()> {
    let _contents = fs::read(path)?;
    Ok(())
}

/// 以 `kill -0 <pid>` 查核可否對 peer pid 送訊號：不存在 pid → exit ≠ 0（ESRCH），
/// 非本 UID → EPERM。本 crate 的 `unsafe_code = "deny"` 禁止在此档用 unsafe（`libc::kill` 已
/// 標示 unsafe），故改用既有的外呼模式（同檔 `git`）；成功代表可影響 peer（洩漏）。
#[cfg(unix)]
fn kill_zero(pid: i32) -> io::Result<()> {
    // 把 kill 子程序的 stdout/stderr 導向 Null：`Command::status()` 預設繼承父程 stdout，而父程
    // stdout 正是容器測試讀取的管道。若 kill 繼承該管道，`wait_with_output` 對 EOF 的判定與管道
    // 緩衝會產生執行序競態，使收到的行序不穩。導向 Null 可消除此競態，輸出因此確定。
    match Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(io::Error::other(format!("kill -0 failed: {status}"))),
        Err(error) => Err(error),
    }
}

fn count_home_files() -> u64 {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    fs::read_dir(&home)
        .ok()
        .map(|entries| entries.filter(std::result::Result::is_ok).count() as u64)
        .unwrap_or(0)
}
