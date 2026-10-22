#![cfg(feature = "test-support")]

//! M5 WP4（`m5-trial-gate`）的 CLI 測試。WP4-1 只驗參數樹與退出碼；各 handler 的實際行為由後續子任務補上。

mod common;

use std::process::Output;

/// 在獨立的測試執行環境下呼叫 `thala trial …`；`args` 不含 `trial` 本身。
fn run_trial(args: &[&str]) -> Output {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let mut full = vec!["trial"];
    full.extend_from_slice(args);
    common::cli::run(&runtime, &config, &full).expect("run thala trial")
}

/// 規格 §4.14 `thala trial …` 的全部葉命令（含必填參數）。
const LEAF_COMMANDS: &[&[&str]] = &[
    &["preflight"],
    &["preflight", "--format", "json"],
    &["freeze", "install", "--file", "freeze.json"],
    &["freeze", "status"],
    &["freeze", "supersede", "--reason", "r"],
    &[
        "lane",
        "open",
        "--kind",
        "coverage",
        "--reason",
        "r",
        "--signoff",
        "s",
    ],
    &[
        "lane",
        "open",
        "--kind",
        "fault_injection",
        "--reason",
        "r",
        "--signoff",
        "s",
        "--scenario",
        "INJ-01",
    ],
    &["lane", "close", "--lane", "lane-1"],
    &[
        "issue",
        "skip",
        "--issue",
        "12",
        "--reason-kind",
        "duplicate",
        "--evidence",
        "e",
        "--signoff",
        "s",
        "--reason",
        "r",
    ],
    &["issue", "add-rc-defect", "--issue", "12", "--reason", "r"],
    &["envelope", "status"],
    &["envelope", "suspend", "--reason", "r"],
    &["envelope", "resume", "--note", "n"],
    &["envelope", "resume", "--note", "n", "--signoff", "s"],
    &["throttle", "status"],
    &["parallel-window", "certify"],
    &["reservation", "audit"],
];

#[test]
fn m5_wp4_trial_help_lists_all_subcommands() {
    let top = run_trial(&["--help"]);
    assert!(top.status.success(), "trial --help 必須可見且退出 0");
    let text = String::from_utf8_lossy(&top.stdout);
    for name in [
        "preflight",
        "freeze",
        "lane",
        "issue",
        "envelope",
        "throttle",
        "parallel-window",
        "reservation",
    ] {
        assert!(text.contains(name), "trial --help 缺少 {name}：\n{text}");
    }

    let group_helps: &[&[&str]] = &[
        &["freeze", "--help"],
        &["freeze", "install", "--help"],
        &["lane", "open", "--help"],
        &["lane", "close", "--help"],
        &["issue", "skip", "--help"],
        &["issue", "add-rc-defect", "--help"],
        &["envelope", "status", "--help"],
        &["envelope", "suspend", "--help"],
        &["envelope", "resume", "--help"],
        &["throttle", "status", "--help"],
        &["parallel-window", "certify", "--help"],
        &["reservation", "audit", "--help"],
        &["preflight", "--help"],
    ];
    for args in group_helps {
        let output = run_trial(args);
        assert!(output.status.success(), "{args:?} --help 必須退出 0");
    }
}

#[test]
fn m5_wp4_trial_unimplemented_handlers_exit_2() {
    for args in LEAF_COMMANDS {
        let output = run_trial(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}：{stderr}");
        assert!(
            stderr.contains("尚未實作"),
            "{args:?} 應回「尚未實作」：{stderr}"
        );
    }
}

#[test]
fn m5_wp4_trial_required_flags_are_enforced_by_clap() {
    // 參數錯誤必須在 handler 之前以用法錯誤結束（退出碼 2、無「尚未實作」）。
    let invalid: &[&[&str]] = &[
        &["preflight", "--format", "text"],
        &["freeze", "install"],
        &["freeze", "supersede"],
        &["lane", "open", "--kind", "coverage", "--reason", "r"],
        &[
            "lane",
            "open",
            "--kind",
            "bogus",
            "--reason",
            "r",
            "--signoff",
            "s",
        ],
        &["lane", "close"],
        &[
            "issue",
            "skip",
            "--issue",
            "12",
            "--reason-kind",
            "duplicate",
            "--evidence",
            "e",
            "--reason",
            "r",
        ],
        &[
            "issue",
            "skip",
            "--issue",
            "12",
            "--reason-kind",
            "unknown",
            "--evidence",
            "e",
            "--signoff",
            "s",
            "--reason",
            "r",
        ],
        &["issue", "add-rc-defect", "--issue", "12"],
        &["envelope", "suspend"],
        &["envelope", "resume"],
    ];
    for args in invalid {
        let output = run_trial(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}：{stderr}");
        assert!(
            !stderr.contains("尚未實作"),
            "{args:?} 應在 handler 前被 clap 拒絕：{stderr}"
        );
    }
}
