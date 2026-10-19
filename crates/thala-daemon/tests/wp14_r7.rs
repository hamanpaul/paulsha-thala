#![cfg(feature = "test-support")]

mod common;

use std::{collections::BTreeSet, fs, path::Path};
use thala_domain::{
    agent::GateRunnerKind,
    ids::{ClaimId, JobId, WorktreeId},
    job::{FailureClass, JobOutcome, JobState, WorkspaceCheckFacts},
    worktree::WorktreeIntent,
};

// The wrapper observes the whole repository. A second claim can register a
// worktree after this job launches, and can even finish before it is collected.
fn collect_with_other_worktree(registered: bool, deleted: bool) -> (JobOutcome, String) {
    let fixture = common::harvest::CoreHarvestFixture::measured_gate(
        "wp14-c6-local-gate",
        GateRunnerKind::WorktreeExec,
    );
    let path = fixture.runtime.root.path().join("other-claim-worktree");
    if registered {
        let input = common::cli::write_submit(&fixture.runtime, "wp14-other", true).unwrap();
        let submit: thala_domain::projection::SubmitRecord =
            serde_json::from_slice(&fs::read(input).unwrap()).unwrap();
        let workflow =
            thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
                .unwrap()
                .workflow;
        thala_store::write::submit_claim(&fixture.connection, &submit, &workflow).unwrap();
        let mut other = fixture.job.clone();
        other.r#ref.job = JobId::from("wp14-other-job");
        other.claim = ClaimId::from("wp14-other");
        other.state = JobState::Ready;
        other.last_runtime_envelope = None;
        thala_store::write::insert_job(&fixture.connection, &other).unwrap();
        let intent = WorktreeIntent {
            id: WorktreeId("wp14-other-worktree".into()),
            job: other.r#ref,
            claim: other.claim,
            path: path.to_string_lossy().into_owned(),
            branch: None,
            temp_ref: None,
        };
        thala_store::write::insert_worktree_intent(&fixture.connection, &intent).unwrap();
        if deleted {
            fixture
                .connection
                .execute(
                    "UPDATE worktrees SET deleted_seq = created_seq + 1 WHERE worktree_id = ?1",
                    [&intent.id.0],
                )
                .unwrap();
        }
    }
    fixture.update_terminal(|terminal| {
        terminal.workspace_check = Some(WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: BTreeSet::from([path.to_string_lossy().into_owned()]),
            seed_digests_after: Default::default(),
        });
    });
    let instance: String = fixture
        .connection
        .query_row(
            "SELECT runtime_instance_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.r#ref.job.as_ref(), fixture.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    thala_store::write::record_process_tree_exit(
        &fixture.connection,
        &fixture.job.r#ref,
        &instance,
        "tree_exited",
    )
    .unwrap();
    let diagnostics = fixture.collect_with_real_core_capturing_stderr();
    (fixture.result().outcome, diagnostics)
}

#[test]
fn c6_subset_registered_other_claim_worktree_is_not_branch_mutation() {
    for deleted in [false, true] {
        let (outcome, diagnostics) = collect_with_other_worktree(true, deleted);
        assert!(
            matches!(outcome, JobOutcome::Completed { .. }),
            "{outcome:?}\n{diagnostics}"
        );
    }
}

#[test]
fn c6_subset_unregistered_worktree_remains_branch_mutation_with_path_diagnostic() {
    let (outcome, diagnostics) = collect_with_other_worktree(false, false);
    assert_eq!(outcome, JobOutcome::Failed(FailureClass::BranchMutation));
    assert!(
        diagnostics.contains("other-claim-worktree"),
        "{diagnostics}"
    );
}

#[test]
fn s17c_10_strict_doctor_accepts_candidate_count_but_rejects_errors_and_malformed_report() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    let report = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    for (content, expected) in [
        (
            r#"[{"kind":"candidate_ref_count","claim":null,"job":null,"detail":"candidate ref：1 個"}]"#,
            0,
        ),
        (
            r#"[{"kind":"thala_ref_residual","claim":null,"job":null,"detail":"error: orphan candidate ref"}]"#,
            3,
        ),
        ("not-json", 3),
    ] {
        fs::write(&report, content).unwrap();
        let result =
            common::cli::run(&runtime, &config, &["doctor", "--strict", "--json"]).unwrap();
        assert_eq!(result.status.code(), Some(expected), "{result:?}");
    }
}

#[cfg(unix)]
#[test]
fn s17c_10_strict_doctor_reports_the_unreadable_file_instead_of_bare_io() {
    use std::os::unix::fs::PermissionsExt;
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    let report = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    fs::write(&report, "[]").unwrap();
    fs::set_permissions(&report, fs::Permissions::from_mode(0o000)).unwrap();
    let result = common::cli::run(&runtime, &config, &["doctor", "--strict"]).unwrap();
    fs::set_permissions(&report, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(result.status.code(), Some(4), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("daemon-doctor.json"),
        "{result:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "root and Core UID in the WP14 ci-test container"]
fn s17c_10_root_daemon_report_is_readable_by_strict_core_cli_after_every_replace() {
    use std::{
        os::unix::fs::{MetadataExt, PermissionsExt},
        process::Command,
    };
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    assert!(thala_daemon::platform::unix::is_root());
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::cli::config(&runtime).unwrap();
    common::initialize_test_store(&config).unwrap();
    let config_path = common::cli::write_config(&runtime, &config).unwrap();
    let uid = 23003;
    assert!(Command::new("chown")
        .args(["-R", "23003:23003"])
        .arg(runtime.root.path())
        .status()
        .unwrap()
        .success());
    fs::set_permissions(runtime.root.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let state = Path::new(&config.paths.state_dir);
    fs::set_permissions(state, fs::Permissions::from_mode(0o700)).unwrap();
    let report = state.join("daemon-doctor.json");
    // Use a traversable copy also when host Cargo lives below a private HOME.
    let executable = runtime.root.path().join("thala-cli");
    fs::copy(env!("CARGO_BIN_EXE_thala"), &executable).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o555)).unwrap();
    let strict = || {
        thala_daemon::platform::unix::run_as_uid(uid, uid, || {
            let mut command = Command::new(&executable);
            command
                .arg("--config")
                .arg(&config_path)
                .args(["doctor", "--strict", "--json"])
                .env_clear()
                .envs(&config.inherited_env)
                .env("HOME", &config.paths.credential_source_home)
                .current_dir(runtime.root.path());
            common::add_git_to_command_path(&mut command);
            let result = command.output()?;
            Ok((result.status.code(), result.stdout, result.stderr))
        })
        .unwrap()
    };
    let info = DoctorEntry {
        kind: DoctorKind::CandidateRefCount,
        claim: None,
        job: None,
        detail: "candidate ref：1 個".into(),
    };
    // Reproduce the old root-owned 0640 report. This is an I/O failure, not
    // a rejection of the legitimate candidate count.
    thala_daemon::envelope_io::write_json_atomic(&report, &std::slice::from_ref(&info)).unwrap();
    let (code, _, error) = strict();
    assert_eq!(code, Some(4), "{error:?}");
    for entries in [vec![info.clone()], vec![], vec![info]] {
        thala_daemon::envelope_io::write_doctor_entries(state, &entries).unwrap();
        let metadata = fs::metadata(&report).unwrap();
        assert_eq!(
            (metadata.uid(), metadata.gid(), metadata.mode() & 0o777),
            (uid, uid, 0o640)
        );
        let (code, output, error) = strict();
        assert_eq!(code, Some(0), "{output:?}\n{error:?}");
    }
    thala_daemon::envelope_io::write_doctor_entries(
        state,
        &[DoctorEntry {
            kind: DoctorKind::ThalaRefResidual,
            claim: None,
            job: None,
            detail: "error: orphan ref".into(),
        }],
    )
    .unwrap();
    let (code, _, error) = strict();
    assert_eq!(code, Some(3), "{error:?}");
}
