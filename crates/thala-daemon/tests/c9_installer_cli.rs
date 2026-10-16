#![cfg(feature = "test-support")]
mod common;
use std::fs;
use thala_domain::release::DispatchGateReason;

// F-C9-9's CLI half uses a real temporary database. Container admission remains WP4b acceptance.
#[test]
fn c9_new_thala_intake_closed_until_smoke_passes_cli_half() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "installer",
        "C9",
        true,
    )
    .unwrap();
    let input = common::cli::write_submit(&runtime, "smoke-fixed", true).unwrap();
    let file = input.to_str().unwrap();
    assert_eq!(
        common::cli::run(&runtime, &config, &["submit", "--file", file])
            .unwrap()
            .status
            .code(),
        Some(3)
    );
    let before: i64 = connection
        .query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let accepted =
        common::cli::run(&runtime, &config, &["submit", "--smoke", "--file", file]).unwrap();
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    let first: i64 = connection
        .query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(first > before);
    assert!(
        common::cli::run(&runtime, &config, &["submit", "--smoke", "--file", file])
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        connection
            .query_row::<i64, _, _>("SELECT next FROM sequence WHERE name = 'facts'", [], |r| r
                .get(0))
            .unwrap(),
        first
    );
    let original = fs::read(&input).unwrap();
    let mut changed: serde_json::Value = serde_json::from_slice(&original).unwrap();
    changed["spec"]["goal"] = "different".into();
    fs::write(&input, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert_eq!(
        common::cli::run(&runtime, &config, &["submit", "--smoke", "--file", file])
            .unwrap()
            .status
            .code(),
        Some(3)
    );
    common::cli::write_submit(&runtime, "smoke-second", true).unwrap();
    assert_eq!(
        common::cli::run(&runtime, &config, &["submit", "--smoke", "--file", file])
            .unwrap()
            .status
            .code(),
        Some(3)
    );
    assert_eq!(
        connection
            .query_row::<i64, _, _>("SELECT count(*) FROM claims", [], |r| r.get(0))
            .unwrap(),
        1
    );
}

// F-REL14: same valid SubmitRecord with and without ReleaseSwitch; never hide behind bad input.
#[test]
fn s17c_9_cli_writes_refused_during_release_switch_smoke() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::IntakeClosed,
        "installer",
        "C9",
        true,
    )
    .unwrap();
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "promotion",
        "switch",
        true,
    )
    .unwrap();
    let input = common::cli::write_submit(&runtime, "smoke-maintenance", true).unwrap();
    let args = ["submit", "--smoke", "--file", input.to_str().unwrap()];
    let rejected = common::cli::run(&runtime, &config, &args).unwrap();
    assert_eq!(rejected.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("維護中"));
    assert_eq!(
        connection
            .query_row::<i64, _, _>("SELECT count(*) FROM claims", [], |r| r.get(0))
            .unwrap(),
        0
    );
    thala_store::write::set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "promotion",
        "switch",
        false,
    )
    .unwrap();
    assert!(common::cli::run(&runtime, &config, &args)
        .unwrap()
        .status
        .success());
}

#[test]
fn c9_smoke_flag_cannot_revise_existing_authority() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_thala"))
        .args([
            "submit",
            "--smoke",
            "--revise-spec",
            "a",
            "--file",
            "unused",
        ])
        .env_clear()
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}
