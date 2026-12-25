//! 出貨 harness 表與正式設定對齊：adapter 支援的模型與啟動參數（不含 tier／角色）。
//! 只用暫存目錄，不讀真實 HOME 狀態。
#![cfg(unix)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn generate(extra: &[&str]) -> Value {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let result = Command::new("python3")
        .arg(repo_root().join("docker/generate-default-config.py"))
        .arg(repo_root().join("crates/thala-daemon/harness"))
        .arg(&output)
        .args(extra)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap()
}

fn table<'a>(config: &'a Value, name: &str) -> &'a Value {
    config["harness_tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["harness"] == name)
        .unwrap()
}

fn strs(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect()
}

const CLAUDE_ARGV: &[&str] = &[
    "-p",
    "--model",
    "{model}",
    "--output-format",
    "stream-json",
    "--verbose",
    "--permission-mode",
    "acceptEdits",
    "--add-dir",
    "{skills}",
    "--disallowedTools",
    "ScheduleWakeup,CronCreate,CronDelete,CronList,Monitor",
];
const COPILOT_ARGV: &[&str] = &[
    "-p",
    "{prompt}",
    "--allow-all-tools",
    "--no-ask-user",
    "--no-auto-update",
    "--output-format",
    "json",
    "--no-custom-instructions",
    "--disable-builtin-mcps",
    "--secret-env-vars",
    "COPILOT_GITHUB_TOKEN",
    "--model",
    "{model}",
    "--reasoning-effort",
    "max",
];

#[test]
fn generated_tables_match_approved_models_and_argv() {
    for (flags, enabled) in [(vec![], false), (vec!["--copilot-enable"], true)] {
        let config = generate(&flags);
        assert_eq!(
            strs(&table(&config, "claude")["models"]),
            ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"]
        );
        assert_eq!(strs(&table(&config, "claude")["launch_argv"]), CLAUDE_ARGV);
        let codex = strs(&table(&config, "codex")["models"]);
        assert_eq!(
            codex,
            ["gpt-6-luna", "gpt-6-astra", "gpt-6.1-terra", "gpt-6.1-sol"]
        );
        let copilot = table(&config, "copilot");
        assert_eq!(
            strs(&copilot["models"]),
            ["mai-code-1.1-flash", "mai-code-2"]
        );
        assert_eq!(strs(&copilot["launch_argv"]), COPILOT_ARGV);
        assert_eq!(copilot["dispatch_enabled"], enabled);
        if enabled {
            assert_eq!(copilot["identity_pointer"], "assistant.message:/data/model");
        }
    }
}
