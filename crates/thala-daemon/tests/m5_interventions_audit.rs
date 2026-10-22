#![cfg(feature = "test-support")]

//! M5 WP5（`m5-interventions-audit`）的 CLI 骨架 fixture（規格 §4.14、§13.2 WP5）。
//! 各子命令 handler 在本子任務只回「尚未實作」（退出碼 2）；後續子任務逐一以行為 fixture 取代。

mod common;

use std::process::Output;

fn run_cli(args: &[&str]) -> Output {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    common::cli::run(&runtime, &config, args).expect("run thala")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// clap 說明的「Commands」段每行以子命令名起頭；以首個詞完整比對，避免誤中說明文字。
fn lists_subcommand(help: &str, name: &str) -> bool {
    help.lines()
        .any(|line| line.split_whitespace().next() == Some(name))
}

#[test]
fn m5_wp5_intervene_help_lists_subcommands() {
    let root = run_cli(&["--help"]);
    assert_eq!(root.status.code(), Some(0), "{}", stderr_text(&root));
    let root_help = stdout_text(&root);
    assert!(lists_subcommand(&root_help, "intervene"), "{root_help}");
    assert!(lists_subcommand(&root_help, "ops"), "{root_help}");

    let intervene = run_cli(&["intervene", "--help"]);
    assert_eq!(
        intervene.status.code(),
        Some(0),
        "{}",
        stderr_text(&intervene)
    );
    let intervene_help = stdout_text(&intervene);
    for name in [
        "record",
        "unclassified",
        "follow-up",
        "confirm-witness",
        "retract",
    ] {
        assert!(
            lists_subcommand(&intervene_help, name),
            "intervene help 缺少 {name}：{intervene_help}"
        );
    }

    let ops = run_cli(&["ops", "--help"]);
    assert_eq!(ops.status.code(), Some(0), "{}", stderr_text(&ops));
    let ops_help = stdout_text(&ops);
    assert!(lists_subcommand(&ops_help, "receipt"), "{ops_help}");

    let receipt = run_cli(&["ops", "receipt", "--help"]);
    assert_eq!(receipt.status.code(), Some(0), "{}", stderr_text(&receipt));
    let receipt_help = stdout_text(&receipt);
    assert!(
        receipt_help.contains("thala-ctl"),
        "ops receipt 說明須註明由 thala-ctl hook 呼叫：{receipt_help}"
    );
}

#[test]
fn m5_wp5_unimplemented_handlers_exit_2() {
    let cases: &[&[&str]] = &[
        &[
            "intervene",
            "record",
            "--claim",
            "claim-1",
            "--kind",
            "manual_retry",
            "--detail",
            "retry",
        ],
        &["intervene", "unclassified"],
        &[
            "intervene",
            "unclassified",
            "--classify",
            "op-1",
            "--reason",
            "triage",
        ],
        &[
            "intervene",
            "follow-up",
            "--intervention",
            "int-1",
            "--issue",
            "7",
        ],
        &[
            "intervene",
            "confirm-witness",
            "--intervention",
            "int-1",
            "--note",
            "rebase",
        ],
        &[
            "intervene",
            "retract",
            "--intervention",
            "int-1",
            "--signoff",
            "sig-1",
            "--reason",
            "false-positive",
        ],
        &["ops", "receipt", "--op", "op-1", "--head", "abc123"],
    ];
    for args in cases {
        let output = run_cli(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} 應為退出碼 2：stderr={}",
            stderr_text(&output)
        );
        assert!(
            stderr_text(&output).contains("尚未實作"),
            "{args:?} 應回「尚未實作」：stderr={}",
            stderr_text(&output)
        );
    }
}
