#![cfg(feature = "test-support")]

mod common;

/// Removing the runner's exact executable invocation/digest measurement must fail:
/// an installed binary on PATH cannot produce this candidate's execution marker.
#[test]
fn c4_1302_container_parity_candidate_binary_executed() {
    use sha2::{Digest as _, Sha256};
    use std::fs;
    use thala_domain::agent::GateRunnerKind;
    use thala_domain::digest::Digest;
    use thala_domain::job::LaunchKind;

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = &runtime.repo_dir;
    fs::create_dir_all(worktree.join("src")).unwrap();
    fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"wp14-candidate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        worktree.join("src/lib.rs"),
        "#[test] fn candidate_runs() { println!(\"WP14 candidate binary executed\"); }\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "-q", "-m", "WP14 candidate target"])
        .unwrap();
    runtime
        .git_fixture(&["checkout", "--detach", "--quiet"])
        .unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: common::find_executable("git").unwrap(),
    };
    let baseline = git.tracked_file_baseline(worktree).unwrap();
    let directory = std::path::Path::new(&runtime.paths.runtime_root).join("wp14-measurement");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("baseline.json"),
        serde_json::to_vec(&baseline).unwrap(),
    )
    .unwrap();
    let mut launch = common::gate_launch(&runtime, "cargo test --offline --lib -- --nocapture");
    if let LaunchKind::Gate { runner, .. } = &mut launch.kind {
        *runner = Some(GateRunnerKind::CargoTest);
    }
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.launch_commit = git.head_commit(worktree).unwrap();
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.worktrees_before = git
        .worktree_list()
        .unwrap()
        .into_iter()
        .map(|record| record.path)
        .collect();
    launch.timeout_secs = 120;
    let mut config = common::daemon_config(&runtime).unwrap();
    let (cargo, rustc) = common::direct_rust_toolchain().unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    config
        .toolchain_executables
        .insert("rustc".into(), rustc.to_string_lossy().into_owned());
    let launch_path = common::write_launch(&directory, &launch).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0), "{terminal:#?}");
    assert!(!terminal.timed_out);
    let location = terminal.build_location.as_ref().unwrap();
    assert_eq!(location.gate_build_succeeded, Some(true));
    assert_eq!(location.artifacts_verified, Some(true));
    let artifacts = location
        .executed_artifacts
        .as_ref()
        .expect("runner must record executed candidates");
    assert_eq!(artifacts.len(), 1);
    for artifact in artifacts {
        let path = worktree.join(&artifact.path);
        assert!(path
            .canonicalize()
            .unwrap()
            .starts_with(worktree.join("target").canonicalize().unwrap()));
        // M3 m3-wp5-r1-rulings-2: artifact/baseline identity is the
        // canonical ["raw", lowercase_hex(sha256(bytes))] digest.
        let bytes_sha = format!("{:x}", Sha256::digest(fs::read(path).unwrap()));
        let identity = format!("[\"raw\",\"{bytes_sha}\"]");
        assert_eq!(
            artifact.digest,
            Digest(Sha256::digest(identity.as_bytes()).into())
        );
        assert!(artifact.unchanged_after_run);
    }
    let commit = launch.launch_commit.as_ref().unwrap();
    let candidate = git
        .candidate_identity_of(&launch.claim, commit, commit)
        .unwrap();
    let expected = thala_domain::ids::BuildId::of_candidate(&candidate);
    let runtime_record: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(directory.join("runtime.json")).unwrap();
    // This test calls the domain function directly instead of going through harvest, so it
    // applies harvest's comparison form itself (harvest.rs `comparable_worktree_path`): launch
    // keeps the raw `git worktree list` text (`C:/...` on Windows), while the wrapper records
    // `worktrees_after` in the canonical display form (`C:\...`). Without this the same
    // repository directory compares as a new worktree and the gate becomes BranchMutation.
    #[cfg(not(windows))]
    let comparable_launch = &launch;
    #[cfg(windows)]
    let comparable_launch = &{
        let mut comparable = launch.clone();
        comparable.worktrees_before = launch
            .worktrees_before
            .iter()
            .map(|path| {
                thala_daemon::config::canonical_windows_path_for_display(std::path::Path::new(path))
                    .map(|canonical| canonical.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| path.clone())
            })
            .collect();
        comparable
    };
    let result = thala_domain::agent::job_result_from_terminal(
        comparable_launch,
        &runtime_record,
        Some(&terminal),
        None,
        &Default::default(),
        false,
        &[],
        &Default::default(),
        thala_domain::ids::Seq(1),
    );
    assert_eq!(result.binding.actual_build, Some(expected), "{location:#?}");
    assert!(
        matches!(
            result.outcome,
            thala_domain::job::JobOutcome::Completed { .. }
        ),
        "{result:#?}\n{terminal:#?}"
    );
    assert!(fs::read_to_string(directory.join("stdout.log"))
        .unwrap()
        .contains("WP14 candidate binary executed"));
}
