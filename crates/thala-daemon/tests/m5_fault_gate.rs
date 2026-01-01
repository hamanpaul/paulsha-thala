#![cfg(feature = "test-support")]

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::{cli, TestRuntime};
use serde_json::{json, Value};
use thala_domain::candidate::CandidateRefRecord;
use thala_domain::digest::Digest;
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{BuildId, ClaimId, OperationId, Seq};
use thala_domain::job::RuntimeEnvelope;
use thala_domain::ports::GitHistoryPort;
use thala_domain::release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord};
use thala_domain::snapshot::Snapshot;
use thala_git::cli::GitCli;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
use thala_testkit::m5_fake_freeze::fake_freeze_bundle;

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

/// 結案時刻夠早，`cancel_claim` 寫入的 `retain_until_unix`（結案時刻＋3600）必在現在之前。
const EXPIRED_CLOSURE_UNIX: i64 = 1_000_000_000;

/// 建立已登記、未回收、retention 已過期的結案 claim candidate ref，並在 Git 建立該 ref。
/// `keep_evidence` 保留 `accepted_candidate` 附帶、指向該 candidate 的 AC-1／AC-2 evidence；
/// `parent` 讓此 claim 成為子 claim。回傳 ref 名稱。
fn expired_candidate_ref(
    runtime: &TestRuntime,
    connection: &thala_store::connection::Connection,
    claim: &str,
    parent: Option<&ClaimId>,
    keep_evidence: bool,
) -> String {
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let tree = git.tree_of(&tip).unwrap();
    let mut facts = ClaimFactsBuilder::new(claim)
        .accepted_candidate(tree.as_ref(), tip.as_ref())
        .build();
    if !keep_evidence {
        facts.evidence.clear();
        facts.evidence_seq.clear();
    }
    if let Some(parent) = parent {
        facts.claim.root = parent.clone();
        facts.claim.parent = Some(parent.clone());
    }
    write_claim_facts_fixture(connection, &facts).unwrap();
    let candidate = &facts.candidates[0];
    let operation = OperationId::from(format!("{claim}-create-ref"));
    thala_store::write::insert_git_operation(
        connection,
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
    let reference = format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate.id);
    thala_store::write::insert_candidate_ref(
        connection,
        &CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: candidate.id.clone(),
            ref_name: reference.clone(),
            created_by: operation,
            recycled_by: None,
            retain_until_unix: None,
        },
    )
    .unwrap();
    thala_store::write::cancel_claim(
        connection,
        &facts.claim.id,
        "fixture closed",
        EXPIRED_CLOSURE_UNIX,
        3600,
    )
    .unwrap();
    // 前提：已登記、未回收、retention 已過期，且 evidence 引用與否符合要求。
    let (retain_until, recycled): (Option<i64>, bool) = connection
        .query_row(
            "SELECT retain_until_unix, recycled_by IS NOT NULL FROM candidate_refs WHERE ref_name = ?1",
            [&reference],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(retain_until, Some(EXPIRED_CLOSURE_UNIX + 3600));
    assert!(!recycled);
    let referencing_evidence: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM evidence WHERE subject_kind = 'candidate' AND subject_id = ?1",
            [candidate.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(referencing_evidence > 0, keep_evidence);
    assert!(git.update_ref_cas(&reference, &tip, None).unwrap());
    reference
}

fn exit_gate_view(
    runtime: &TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    code: i32,
) -> Value {
    json_output(
        &cli::run(runtime, config, &["doctor", "--exit-gate"]).unwrap(),
        code,
    )
}

/// F-CZ4 反例：結案 claim 已登記、未回收、retention 已過期且無 evidence 引用的 candidate ref
/// 沒有保留理由，經 `doctor --exit-gate` 必須計為 unaccounted 並退出 3；同一 ref 有 evidence
/// 引用時才計為 retained 並 Pass。doctor 不回收 ref。
#[test]
fn s17f_6_candidate_ref_unaccounted_fails_when_expired_unless_evidence_retains() {
    for keep_evidence in [false, true] {
        let runtime = TestRuntime::new().unwrap();
        let config = cli::config(&runtime).unwrap();
        common::initialize_test_store(&config).unwrap();
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let reference = expired_candidate_ref(
            &runtime,
            &connection,
            "exit-gate-expired",
            None,
            keep_evidence,
        );
        let (code, retained, unaccounted, verdict) = if keep_evidence {
            (0, 1, 0, json!("pass"))
        } else {
            (
                3,
                0,
                1,
                json!({"fail": {"reasons": ["candidate_refs_unaccounted=1"]}}),
            )
        };
        let output = exit_gate_view(&runtime, &config, code);
        assert_eq!(
            output,
            json!({
                "view": {
                    "orphan_worktrees": 0,
                    "residual_local_branches": 0,
                    "residual_temporary_refs": 0,
                    "candidate_refs_retained": retained,
                    "candidate_refs_unaccounted": unaccounted,
                    "active_jobs": 0
                },
                "verdict": verdict
            }),
            "keep_evidence={keep_evidence}"
        );
        let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
        assert!(
            git.for_each_ref("refs/thala/candidates/")
                .unwrap()
                .iter()
                .any(|(name, _)| name == &reference),
            "doctor must not recycle the candidate ref"
        );
    }
}

/// F-CZ4 反例：父 claim 未結案時，子 claim 過期且無 evidence 引用的 candidate ref 仍有保留理由
/// （retained、Pass）；同一 ref 在父 claim 結案後即無保留理由（unaccounted、退出 3）。
#[test]
fn s17f_6_candidate_ref_unaccounted_fails_once_parent_claim_closes() {
    let runtime = TestRuntime::new().unwrap();
    let config = cli::config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let mut parent = ClaimFactsBuilder::new("exit-gate-parent").build();
    // 父子 fixture 的 snapshot 內容相同；父 claim 換 observed_seq，snapshot id 才不相撞。
    for snapshot in parent.snapshots.values_mut() {
        *snapshot = Snapshot::new(
            snapshot.kind,
            Seq(snapshot.observed_seq.0 - 1),
            snapshot.body.clone(),
        )
        .unwrap();
    }
    write_claim_facts_fixture(&connection, &parent).unwrap();
    expired_candidate_ref(
        &runtime,
        &connection,
        "exit-gate-child",
        Some(&parent.claim.id),
        false,
    );

    let retained = exit_gate_view(&runtime, &config, 0);
    assert_eq!(retained["verdict"], "pass");
    assert_eq!(retained["view"]["candidate_refs_retained"], 1);
    assert_eq!(retained["view"]["candidate_refs_unaccounted"], 0);
    assert_eq!(retained["view"]["residual_temporary_refs"], 0);

    thala_store::write::cancel_claim(
        &connection,
        &parent.claim.id,
        "fixture parent closed",
        EXPIRED_CLOSURE_UNIX,
        3600,
    )
    .unwrap();
    let failed = exit_gate_view(&runtime, &config, 3);
    assert_eq!(failed["view"]["candidate_refs_retained"], 0);
    assert_eq!(failed["view"]["candidate_refs_unaccounted"], 1);
    assert_eq!(
        failed["verdict"],
        json!({"fail": {"reasons": ["candidate_refs_unaccounted=1"]}})
    );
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

/// docker/tests/fixtures/m5-fault-gate: fake-mode freeze templates and the trial driver's
/// injection claim template.
fn fault_gate_fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/tests/fixtures/m5-fault-gate")
        .join(name);
    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
}

/// WP17-15 (r19 ruling 4(a)): the bundle `thala-m5-fake-freeze` builds from the fixture templates
/// installs through `thala trial freeze install`, its batch lane signoff opens the INJ-01
/// fault_injection lane, and the driver's injection claim template submits under that lane. The
/// generator refuses a container whose branch tip does not carry the image source tree.
#[test]
fn m5_inj12_fake_freeze_bundle_installs_and_injection_claim_submits_under_lane() {
    let runtime = TestRuntime::new().unwrap();
    let mut config = cli::config(&runtime).unwrap();
    let git = GitCli::open(runtime.repo_dir.clone()).unwrap();
    let tip = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let tree = git.tree_of(&tip).unwrap();
    for branch in ["refs/heads/m5-trial", "refs/heads/m5-inject"] {
        assert!(git.update_ref_cas(branch, &tip, None).unwrap());
    }
    config
        .inherited_env
        .insert("THALA_BUILD_SOURCE_TREE".into(), tree.as_ref().to_owned());
    let releases = runtime.root.path().join("releases");
    config.paths.release_root = releases.to_string_lossy().into_owned();
    common::initialize_test_store(&config).unwrap();
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let build = BuildId::of_integration_tree(&tree);
    let binary = Digest::of(&("fake-freeze-core", build));
    let release = ReleaseId(binary.to_string()[..16].to_owned());
    thala_store::write::record_release_manifest(
        &connection,
        &ReleaseManifestRecord {
            format_version: 1,
            release: release.clone(),
            source_tree: Some(build),
            binary_sha256: binary,
            schema_version: 6,
            daemon_protocol: 2,
            monitor_wire: 2,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::TestSupport,
        },
    )
    .unwrap();
    std::fs::create_dir_all(&releases).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(format!("build-{}", release.0), releases.join("current")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(format!("build-{}", release.0), releases.join("current"))
        .unwrap();
    let mut template: thala_domain::measurement::MeasurementFreezeRecord =
        serde_json::from_value(fault_gate_fixture("freeze-template.json")).unwrap();
    let input = thala_testkit::m5_input::no_copilot_trial();
    let tiers = input.tier_set.clone();
    config.capability_tiers = Some(tiers.clone());
    config.api_profiles = vec![thala_domain::agent::ApiProfileRecord {
        profile: "google-vertex".into(),
        endpoint: thala_domain::agent::ApiEndpointKind::GoogleVertex,
        base_url: "https://example.invalid".into(),
        models: vec!["gemini-4-argon".into()],
        key_file: "pi/key".into(),
        unit_kind: thala_domain::budget::BudgetUnitKind::KiloTokens,
        reserve_units_per_job: thala_domain::budget::Units(1),
        budget_version: 1,
        provider_env: std::collections::BTreeMap::from([
            ("GOOGLE_CLOUD_PROJECT".into(), "fixture".into()),
            ("GOOGLE_CLOUD_LOCATION".into(), "global".into()),
        ]),
    }];
    thala_testkit::m5_input::attach(&mut template, input);
    thala_store::write::record_capability_tier_set(&connection, &tiers, 1).unwrap();

    let templates = json!({
        "freeze": template,
        "price_table": fault_gate_fixture("price-table.json"),
        "signoffs": fault_gate_fixture("signoffs.json"),
    });
    let stamp = "20261029T000000Z";
    let other_tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    assert!(
        fake_freeze_bundle(&templates, &runtime.repo_dir, other_tree, &tiers, stamp).is_err(),
        "a tip whose tree is not the image source tree must not yield a freeze"
    );
    let bundle =
        fake_freeze_bundle(&templates, &runtime.repo_dir, tree.as_ref(), &tiers, stamp).unwrap();
    assert_eq!(
        bundle.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "fake-bundle.json",
            "freeze.json",
            "issues.json",
            "preflight-20261029T000000Z.json",
            "price-table.json",
            "signoffs.json",
        ]
    );
    let freeze = &bundle["freeze.json"];
    assert_eq!(freeze["base_commit"], json!(tip.as_ref()));
    assert_eq!(freeze["lane_caps"]["fault_injection"], json!(14));
    assert_eq!(
        bundle["fake-bundle.json"],
        json!({"generator": "thala-m5-fake-freeze", "freeze_digest": freeze["freeze_digest"]})
    );
    assert!(bundle["issues.json"].as_array().unwrap().len() >= 12);
    let dir = runtime.root.path().join("m5-exit");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, value) in &bundle {
        std::fs::write(dir.join(name), serde_json::to_vec_pretty(value).unwrap()).unwrap();
    }

    // F-INJ-12 submits its cohort claim (no lane) before any freeze exists.
    let cohort_file = runtime.root.path().join("cohort-claim.json");
    let mut cohort_record = fault_gate_fixture("cohort-claim.json");
    cohort_record["authorization"]["measurement_freeze"] = freeze["freeze_digest"].clone();
    std::fs::write(
        &cohort_file,
        serde_json::to_vec_pretty(&cohort_record).unwrap(),
    )
    .unwrap();
    let cohort = cli::run(
        &runtime,
        &config,
        &["submit", "--file", cohort_file.to_str().unwrap()],
    )
    .unwrap();
    assert_eq!(
        cohort.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&cohort.stderr)
    );

    let file = dir.join("freeze.json");
    let installed = cli::run(
        &runtime,
        &config,
        &[
            "trial",
            "freeze",
            "install",
            "--file",
            file.to_str().unwrap(),
        ],
    )
    .unwrap();
    assert_eq!(
        installed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let digest = freeze["freeze_digest"].as_str().unwrap();
    assert!(String::from_utf8_lossy(&installed.stdout).starts_with(&format!("OK freeze={digest} ")));

    let signoff = bundle["signoffs.json"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["subject"] == "lane_open" && row["subject_ref"] == "INJ-01")
        .and_then(|row| row["signoff_id"].as_str())
        .unwrap()
        .to_owned();
    let opened = cli::run(
        &runtime,
        &config,
        &[
            "trial",
            "lane",
            "open",
            "--kind",
            "fault_injection",
            "--reason",
            "INJ-01 fault injection claim",
            "--signoff",
            &signoff,
            "--scenario",
            "INJ-01",
        ],
    )
    .unwrap();
    let opened_text = String::from_utf8(opened.stdout).unwrap();
    assert_eq!(opened.status.code(), Some(0), "{opened_text}");
    let lane = opened_text
        .split_whitespace()
        .find_map(|word| word.strip_prefix("lane="))
        .unwrap()
        .to_owned();

    // The same fields m5_trial_driver.py fills in before `thala submit --lane`.
    let claim = "inject-inj-01-fixture";
    let mut record = fault_gate_fixture("inject-claim.json");
    record["claim"] = json!(claim);
    record["issue"] = json!("inject/INJ-01");
    record["repo"] = freeze["target_repo"].clone();
    record["target_branch"] = freeze["inject_branch"].clone();
    record["spec"]["id"] = json!(format!("spec-{claim}"));
    record["budget"]["id"] = json!(format!("budget-{claim}"));
    record["budget"]["owner"]["claim"] = json!(claim);
    record["authorization"]["measurement_freeze"] = json!(digest);
    let claim_file = runtime.root.path().join("inject-claim.json");
    std::fs::write(&claim_file, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    let submitted = cli::run(
        &runtime,
        &config,
        &[
            "submit",
            "--file",
            claim_file.to_str().unwrap(),
            "--lane",
            &lane,
        ],
    )
    .unwrap();
    assert_eq!(
        submitted.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&submitted.stderr)
    );
    let claim_lane: String = connection
        .query_row(
            "SELECT lane_id FROM claim_lanes WHERE claim_id = ?1",
            [claim],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(claim_lane, lane);
    let cohort_lanes: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM claim_lanes WHERE claim_id = 'm5-inj12-cohort'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cohort_lanes, 0, "the cohort claim has no lane");

    // Without the inject branch the container cannot carry the freeze's base commit.
    git.run_with_timeout(
        ["update-ref", "-d", "refs/heads/m5-inject"],
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    assert!(
        fake_freeze_bundle(&templates, &runtime.repo_dir, tree.as_ref(), &tiers, stamp).is_err()
    );
}

/// M5 出關整合修正包 P8a（owner R84）：正式入口為模型外連寫下的 `egress_suspect`（持久化欄位不變）不再讓
/// `doctor --strict`（upgrade-image／rollback-image 的閘門）拒絕；docker API 目標仍拒絕。`doctor --exit-gate`
/// 只看四個清理數字與 active job，兩種情形都照樣通過。`daemon-doctor.json` 依 daemon 每輪的做法，由
/// `isolation_run::store_derived_doctor_entries` 從 store 推導後整檔寫入。
#[cfg(unix)]
#[test]
fn m5_p8a_r84_model_egress_suspect_does_not_fail_doctor_strict_or_exit_gate() {
    use thala_domain::trial::{EgressVerdict, EgressVerdictRecord};
    let runtime = TestRuntime::new().unwrap();
    let config = cli::config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    std::fs::create_dir_all(&config.paths.state_dir).unwrap();
    let doctor = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let record = |remote: &str| EgressVerdictRecord {
        session: "p8a".into(),
        job: None,
        egress_suspect: true,
        verdict: EgressVerdict::Violation {
            job: None,
            remote_addrs: vec![remote.into()],
            hosts: Vec::new(),
        },
        recorded_unix: 1,
        recorded_seq: Seq(0),
    };
    let rebuild_doctor = || {
        let entries = thala_daemon::isolation_run::store_derived_doctor_entries(&connection);
        assert!(
            entries
                .iter()
                .any(|entry| entry.kind == thala_domain::projection::DoctorKind::UnexpectedEgress),
            "{entries:?}"
        );
        std::fs::write(&doctor, serde_json::to_vec(&entries).unwrap()).unwrap();
    };
    let strict = || {
        cli::run(&runtime, &config, &["doctor", "--strict", "--json"])
            .unwrap()
            .status
            .code()
    };
    let exit_gate = || {
        json_output(
            &cli::run(&runtime, &config, &["doctor", "--exit-gate"]).unwrap(),
            0,
        )["verdict"]
            .clone()
    };

    thala_store::write::record_egress_verdicts(&connection, &[record("198.51.100.8:443")]).unwrap();
    rebuild_doctor();
    assert_eq!(strict(), Some(0), "模型外連不得讓 doctor --strict 拒絕");
    assert_eq!(exit_gate(), json!("pass"));

    thala_store::write::record_egress_verdicts(&connection, &[record("172.17.0.1:2375")]).unwrap();
    rebuild_doctor();
    assert_eq!(
        strict(),
        Some(3),
        "docker API 目標仍讓 doctor --strict 拒絕"
    );
    assert_eq!(exit_gate(), json!("pass"));
}

#[cfg(unix)]
#[test]
fn accepted_docker_api_remains_visible_and_strict_passes() {
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    let runtime = TestRuntime::new().unwrap();
    let config = cli::config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    let path = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let entry = DoctorEntry {
        kind: DoctorKind::DockerApiReachable,
        claim: None,
        job: None,
        detail: "accepted: docker_api_reachable_ack".into(),
    };
    std::fs::write(&path, serde_json::to_vec(&[&entry]).unwrap()).unwrap();
    let output = cli::run(&runtime, &config, &["doctor", "--strict", "--json"]).unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("accepted: docker_api_reachable_ack"));
    let output = cli::run(&runtime, &config, &["doctor", "--text"]).unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("owner 已接受："));
    let error = DoctorEntry {
        detail: "error: synthetic".into(),
        ..entry.clone()
    };
    std::fs::write(&path, serde_json::to_vec(&[entry, error]).unwrap()).unwrap();
    assert_eq!(
        cli::run(&runtime, &config, &["doctor", "--strict", "--json"])
            .unwrap()
            .status
            .code(),
        Some(3)
    );
}
