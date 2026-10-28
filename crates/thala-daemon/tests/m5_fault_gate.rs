#![cfg(feature = "test-support")]

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::{cli, TestRuntime};
use serde_json::{json, Value};
use thala_domain::candidate::CandidateRefRecord;
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{OperationId, Seq};
use thala_domain::job::RuntimeEnvelope;
use thala_domain::ports::GitHistoryPort;
use thala_git::cli::GitCli;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn json_output(output: &Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("exit gate stdout must be valid JSON")
}

#[test]
fn s17f_6_exit_gate_reports_four_numbers_and_exit_code() {
    let runtime = TestRuntime::new().unwrap();
    let config = cli::config(&runtime).unwrap();
    let clean = json_output(
        &cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap(),
        0,
    );
    assert_eq!(
        clean,
        json!({
            "view": {
                "orphan_worktrees": 0,
                "residual_local_branches": 0,
                "residual_temporary_refs": 0,
                "candidate_refs_retained": 0,
                "candidate_refs_unaccounted": 0,
                "active_jobs": 0
            },
            "verdict": "pass"
        })
    );

    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    assert!(git
        .update_ref_cas("refs/heads/thala/residual", &tip, None)
        .unwrap());
    let failed = json_output(
        &cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap(),
        3,
    );
    assert_eq!(failed["view"]["residual_local_branches"], 1);
    assert_eq!(
        failed["verdict"],
        json!({"fail": {"reasons": ["residual_local_branches=1"]}})
    );
    assert_eq!(
        git.local_branches("thala/").unwrap().len(),
        1,
        "doctor must not clean up"
    );
}

#[test]
fn s17f_6_exit_gate_refuses_with_active_jobs() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    // Persist a launched job without starting a process or contacting a provider.
    thala_store::write::launch_job(
        &connection,
        &job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "exit-gate-runtime".into(),
            pid: 42,
            process_start_time: 7,
            process_group_id: 42,
            nonce: "exit-gate-job".into(),
        },
        1_800_000_000,
    )
    .unwrap();
    let output = json_output(
        &cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap(),
        3,
    );
    assert_eq!(output["verdict"], "refused_active_jobs");
    assert_eq!(output["view"]["active_jobs"], 1);
    let text = cli::run(&runtime, &config, &["doctor", "--exit-gate", "--text"]).unwrap();
    assert_eq!(text.status.code(), Some(3));
    assert_eq!(String::from_utf8(text.stdout).unwrap(), "REFUSED active_jobs=1\norphan_worktrees=0\nresidual_local_branches=0\nresidual_temporary_refs=0\ncandidate_refs_retained=0\ncandidate_refs_unaccounted=0\nactive_jobs=1\n");
}

#[test]
fn s17f_6_candidate_ref_unaccounted_fails() {
    let runtime = TestRuntime::new().unwrap();
    let config = cli::config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let tree = git.tree_of(&tip).unwrap();
    let facts = ClaimFactsBuilder::new("exit-gate-closed")
        .accepted_candidate(tree.as_ref(), tip.as_ref())
        .build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let candidate = &facts.candidates[0];
    let operation = OperationId::from("exit-gate-create-ref");
    thala_store::write::insert_git_operation(
        &connection,
        &GitOperation {
            id: operation.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(tip.clone()),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: None,
            candidate: Some(candidate.id.clone()),
            child_candidate: None,
            requested_seq: Seq(200),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(201),
            }),
        },
    )
    .unwrap();
    let retained = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id);
    thala_store::write::insert_candidate_ref(
        &connection,
        &CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: candidate.id.clone(),
            ref_name: retained.clone(),
            created_by: operation,
            recycled_by: None,
            retain_until_unix: None,
        },
    )
    .unwrap();
    thala_store::write::cancel_claim(
        &connection,
        &facts.claim.id,
        "fixture closed",
        1_800_000_000,
        3600,
    )
    .unwrap();

    let unregistered = format!("refs/thala/candidates/{}/unregistered", facts.claim.id);
    assert!(git.update_ref_cas(&unregistered, &tip, None).unwrap());
    let failed = json_output(
        &cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap(),
        3,
    );
    assert_eq!(failed["view"]["candidate_refs_unaccounted"], 1);
    assert_eq!(
        failed["verdict"],
        json!({"fail": {"reasons": ["candidate_refs_unaccounted=1"]}})
    );
    git.run_with_timeout(
        ["update-ref", "-d", &unregistered, tip.as_ref()],
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    assert!(git.update_ref_cas(&retained, &tip, None).unwrap());
    let passed = json_output(
        &cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap(),
        0,
    );
    assert_eq!(passed["verdict"], "pass");
    assert_eq!(passed["view"]["candidate_refs_unaccounted"], 0);
    assert_eq!(passed["view"]["candidate_refs_retained"], 1);
    assert_eq!(passed["view"]["residual_temporary_refs"], 0);
}

#[test]
fn s17f_6_exit_gate_text_and_conflicting_doctor_options() {
    let runtime = TestRuntime::new().unwrap();
    let config = cli::config(&runtime).unwrap();
    let text = cli::run(&runtime, &config, &["doctor", "--exit-gate", "--text"]).unwrap();
    assert_eq!(text.status.code(), Some(0));
    assert_eq!(String::from_utf8(text.stdout).unwrap(), "PASS\norphan_worktrees=0\nresidual_local_branches=0\nresidual_temporary_refs=0\ncandidate_refs_retained=0\ncandidate_refs_unaccounted=0\nactive_jobs=0\n");
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    assert!(git
        .update_ref_cas("refs/heads/thala/residual", &tip, None)
        .unwrap());
    let text = cli::run(&runtime, &config, &["doctor", "--exit-gate", "--text"]).unwrap();
    assert_eq!(text.status.code(), Some(3));
    assert_eq!(String::from_utf8(text.stdout).unwrap(), "FAIL\norphan_worktrees=0\nresidual_local_branches=1\nresidual_temporary_refs=0\ncandidate_refs_retained=0\ncandidate_refs_unaccounted=0\nactive_jobs=0\n");
    for options in [
        vec!["--strict"],
        vec!["--confirm-absent", "job@1"],
        vec!["--reason", "fixture"],
        vec!["compact-audit"],
    ] {
        let mut args = vec!["doctor", "--exit-gate"];
        args.extend(options);
        let output = cli::run(&runtime, &config, &args).unwrap();
        assert_eq!(output.status.code(), Some(2), "args={args:?}");
        assert!(
            output.stdout.is_empty(),
            "conflicting options must not run the gate"
        );
    }
}

#[test]
fn s17f_6_exit_gate_read_errors_exit_four() {
    let runtime = TestRuntime::new().unwrap();
    let mut config = cli::config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    config.repo_dir = runtime
        .root
        .path()
        .join("missing-repo")
        .to_string_lossy()
        .into_owned();
    let output = cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    config = cli::config(&runtime).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    connection.execute("DROP TABLE candidate_refs", []).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    assert!(git
        .update_ref_cas("refs/thala/candidates/missing/ref", &tip, None)
        .unwrap());
    // cli::run reopens the store for initialization; this case must pass the damaged
    // store directly to the CLI so the CLI's exit code is what the test observes.
    let config_path = cli::write_config(&runtime, &config).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
    command
        .arg("--config")
        .arg(config_path)
        .args(["doctor", "--exit-gate"])
        .env_clear()
        .envs(&config.inherited_env)
        .env("HOME", &config.paths.credential_source_home)
        .env("USERPROFILE", &config.paths.credential_source_home)
        .current_dir(runtime.root.path());
    common::add_git_to_command_path(&mut command);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
}
