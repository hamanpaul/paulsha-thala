#![cfg(feature = "test-support")]

mod common;

use common::monitor::Fixture;
use thala_domain::projection::{MonitorQuery, MonitorReply};

#[test]
fn query_help_shows_host_examples() {
    let fixture = Fixture::new();
    let config = common::cli::config(&fixture.runtime).unwrap();
    for (command, example) in [
        ("decision-queue", "thala-ctl exec decision-queue"),
        ("next-step", "thala-ctl exec next-step --claim <CLAIM>"),
    ] {
        let output = common::cli::run(&fixture.runtime, &config, &[command, "--help"]).unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains(example));
    }
}

#[test]
fn monitor_queries_match_cli_and_do_not_change_facts() {
    let fixture = Fixture::new();
    let config = common::cli::config(&fixture.runtime).unwrap();
    let _server = fixture.start_server();
    let connection =
        thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let seq = || {
        connection
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    let before = seq();
    let MonitorReply::DecisionQueue(queue) = fixture.request(MonitorQuery::DecisionQueue) else {
        panic!("queue")
    };
    assert!(!queue.is_empty());
    let MonitorReply::NextStep(view) = fixture.request(MonitorQuery::NextStep {
        claim: fixture.claim.clone(),
    }) else {
        panic!("next step")
    };
    for (args, expected) in [
        (vec!["decision-queue"], serde_json::to_value(queue).unwrap()),
        (
            vec!["next-step", "--claim", "monitor-claim"],
            serde_json::to_value(view).unwrap(),
        ),
    ] {
        let output = common::cli::run(&fixture.runtime, &config, &args).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            expected
        );
        assert_eq!(seq(), before);
    }
    let missing = common::cli::run(
        &fixture.runtime,
        &config,
        &["next-step", "--claim", "missing"],
    )
    .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("找不到指定 claim"));
    assert_eq!(seq(), before);
}

#[cfg(unix)]
#[test]
fn ctl_classifies_queries_readonly() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/container/thala-ctl.d/ops-log.sh");
    let output = std::process::Command::new("bash").arg("-c").arg("source \"$1\"; thala_ctl_is_readonly exec decision-queue && thala_ctl_is_readonly exec next-step --claim example && ! thala_ctl_is_readonly exec decide --claim example").arg("test").arg(script).output().unwrap();
    assert!(output.status.success());
}
