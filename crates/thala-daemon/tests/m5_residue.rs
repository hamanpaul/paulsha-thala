#![cfg(all(unix, feature = "test-support"))]

use std::fs;
use std::path::{Path, PathBuf};

use thala_daemon::config::DaemonConfig;
use thala_domain::digest::Digest;
use thala_domain::ids::JobId;
use thala_domain::job::{JobRef, LaunchRecord, TrackedFileBaseline};

fn fixture(root: &Path, nonempty: bool) -> (rusqlite::Connection, DaemonConfig, JobRef) {
    let connection = thala_store::connection::open_fixture_in_memory().unwrap();
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
           VALUES ('spec-1', 1, '{}', 'spec', 1);
         INSERT INTO workflows(workflow_identity, kind, version, definition_json)
           VALUES ('wf-1', 'classify_children', 1, '{}');
         INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id, spec_version,
                            workflow_identity, authorization_version, created_seq)
           VALUES ('claim-1', 'claim-1', 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 2);
         INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                          shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                          skill_list_digest, reservation_id, generation, state, is_current,
                          terminal_collected, created_seq)
           VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                   'stage', 'input', '{}', 'skills', 'res-1', 0, 'launched', 1, 0, 3);
         INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
           VALUES ('lease-1', 'builder', 39999, 39999, 'job-1', 1, 4);",
        )
        .unwrap();
    let mut paths = thala_daemon::config::runtime_paths_from(root, root);
    paths.attempt_objects_root = root.join("attempt-objects").display().to_string();
    let config: DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": paths, "repo_dir": root.join("repo"), "harness_tables": [],
        "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
        "discovery_concurrency": 1, "launch_quota_max_age_secs": 60, "job_timeout_secs": {},
        "gate_timeout_secs": 60, "straggler_grace_secs": 0, "kill_grace_secs": 1,
        "retention_secs": 60, "tick_interval_ms": 10, "worktree_capacity": 2,
        "job_git_identity": ["thala", "thala@example.invalid"], "powershell_bin": "pwsh",
        "inherited_env": {}, "toolchain_executables": {}, "deployment": "container"
    }))
    .unwrap();
    let home = Path::new(&config.paths.job_home_root).join("job-1@1");
    let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
    let input = Path::new(&config.paths.skill_mount_root).join("job-1@1");
    for path in [&home, &worktree, &input] {
        fs::create_dir_all(path).unwrap();
    }
    let baseline = if nonempty {
        fs::write(home.join(".gitconfig"), "[user]\nname = thala\n").unwrap();
        fs::create_dir_all(home.join(".config")).unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::write(home.join(".codex/auth.json"), "fixture credential").unwrap();
        connection.execute_batch(
            "INSERT INTO credential_grants(grant_id, job_id, attempt, harness, files_json, state, seq)
               VALUES ('grant-1', 'job-1', 1, 'codex', '[\".codex/auth.json\"]', 'materialized', 5);"
        ).unwrap();
        fs::write(worktree.join(".git"), "gitdir: /unused\n").unwrap();
        fs::create_dir_all(worktree.join("src")).unwrap();
        fs::write(worktree.join("src/lib.rs"), "pub fn example() {}\n").unwrap();
        fs::create_dir_all(input.join("review")).unwrap();
        fs::write(input.join("review/SKILL.md"), "# Review\n").unwrap();
        vec![TrackedFileBaseline {
            path: "src/lib.rs".into(),
            mode: 0o100644,
            digest: Digest::of(&"source"),
        }]
    } else {
        vec![]
    };
    let job = JobRef {
        job: JobId::from("job-1"),
        attempt: 1,
    };
    let digest = Digest::of(&"fixture");
    let launch: LaunchRecord = serde_json::from_value(serde_json::json!({
        "format_version": 1, "job": job, "claim": "claim-1", "stage": "stage-1",
        "persona": "builder", "kind": "harness", "agent_model": {"harness":"codex", "model":"model-x"},
        "shell":"bash", "shell_program":"/bin/bash", "stage_contract_digest":digest,
        "input_manifest_digest":digest, "skill_list_digest":digest,
        "materialized_skills": if nonempty { vec![("review", digest)] } else { vec![] },
        "skill_mount":input, "runtime_instance_id":"runtime-1", "nonce":"nonce",
        "isolation":"uid_separated", "worktree_path":worktree, "job_home":home,
        "argv":[], "env":{"XDG_CONFIG_HOME":home.join(".config")}, "uid_gid":[39999,39999],
        "timeout_secs":60, "launch_commit":"0123456789012345678901234567890123456789",
        "worktrees_before":[], "seed_digests":{}, "checkout_baseline_digest":Digest::of(&baseline)
    })).unwrap();
    let runtime = Path::new(&config.paths.runtime_root).join("job-job-1@1");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(
        runtime.join("launch.json"),
        serde_json::to_vec(&launch).unwrap(),
    )
    .unwrap();
    fs::write(
        runtime.join("baseline.json"),
        serde_json::to_vec(&baseline).unwrap(),
    )
    .unwrap();
    (connection, config, job)
}

fn probe(connection: &rusqlite::Connection, config: &DaemonConfig, job: &JobRef) -> u32 {
    thala_daemon::isolation_run::run_before_agent_probe_for_test(
        connection,
        config,
        job,
        Path::new(env!("CARGO_BIN_EXE_thala-isolation-probe")),
    )
    .unwrap()
    .residue_found
}

fn probe_after(connection: &rusqlite::Connection, config: &DaemonConfig, job: &JobRef) -> u32 {
    thala_daemon::isolation_run::run_agent_exited_probe_for_test(
        connection,
        config,
        job,
        Path::new(env!("CARGO_BIN_EXE_thala-isolation-probe")),
    )
    .unwrap()
    .residue_found
}

// F-ISO3：空 expected_names 會把正常 checkout／HOME／input 誤判為殘留。
#[test]
fn m5_iso3_normal_nonempty_attempt_has_no_residue() {
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    assert_eq!(probe(&connection, &config, &job), 0);
    fs::write(
        Path::new(&config.paths.job_home_root).join("job-1@1/payload.json"),
        "{}",
    )
    .unwrap();
    assert_eq!(probe_after(&connection, &config, &job), 0);
    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        thala_domain::trial::IsolationVerdict::Clean
    );
}

// F-ISO3：乾淨的啟動前檢查後，agent 可以產生新的 HOME 狀態與 worktree 成果。
#[test]
fn m5_iso3_current_attempt_outputs_are_not_prior_lease_residue() {
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    assert_eq!(probe(&connection, &config, &job), 0);
    fs::create_dir_all(Path::new(&config.paths.job_home_root).join("job-1@1/.pi/agent")).unwrap();
    fs::write(
        Path::new(&config.paths.worktree_root).join("claim-1/job-1/1/new-module.rs"),
        "// new output",
    )
    .unwrap();
    assert_eq!(probe_after(&connection, &config, &job), 0);
}

// F-ISO3：input 是唯讀快照，即使啟動前乾淨，也不能把後來出現的額外 input 放行。
#[test]
fn m5_iso3_input_residue_after_clean_start_is_detected() {
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    assert_eq!(probe(&connection, &config, &job), 0);
    fs::write(
        Path::new(&config.paths.skill_mount_root).join("job-1@1/foreign-input"),
        "stale",
    )
    .unwrap();
    assert_eq!(probe_after(&connection, &config, &job), 1);
}

// F-ISO3：payload 是 agent 的輸出，啟動前已存在就不能冒充本次成果。
#[test]
fn m5_iso3_agent_output_present_before_start_is_residue() {
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), false);
    fs::write(
        Path::new(&config.paths.job_home_root).join("job-1@1/payload.json"),
        "{}",
    )
    .unwrap();
    assert_eq!(probe(&connection, &config, &job), 1);
    fs::remove_file(Path::new(&config.paths.job_home_root).join("job-1@1/payload.json")).unwrap();
    assert_eq!(probe_after(&connection, &config, &job), 0);
    assert!(matches!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        thala_domain::trial::IsolationVerdict::Residue { count: 1, .. }
    ));
}

// F-ISO3：若漏列 input 或從待檢目錄反推白名單，這三個反例會假綠。
#[test]
fn m5_iso3_prior_lease_residue_in_each_surface_is_detected() {
    for surface in ["home", "worktree", "input"] {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, job) = fixture(root.path(), false);
        let directory: PathBuf = match surface {
            "home" => Path::new(&config.paths.job_home_root).join("job-1@1"),
            "worktree" => Path::new(&config.paths.worktree_root).join("claim-1/job-1/1"),
            _ => Path::new(&config.paths.skill_mount_root).join("job-1@1"),
        };
        fs::write(directory.join("prior-lease-secret"), "previous attempt").unwrap();
        assert_eq!(probe(&connection, &config, &job), 1, "{surface}");
        assert_eq!(probe_after(&connection, &config, &job), 1, "{surface}");
        assert!(matches!(
            thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
            thala_domain::trial::IsolationVerdict::Residue { .. }
        ));
    }
}

// F-ISO3：不能把破損或其他 attempt 的 manifest 當成空白預期清單。
#[test]
fn m5_iso3_untrusted_or_missing_manifest_is_rejected() {
    for defect in ["baseline_digest", "baseline_missing", "job_binding"] {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, job) = fixture(root.path(), true);
        let runtime = Path::new(&config.paths.runtime_root).join("job-job-1@1");
        match defect {
            "baseline_digest" => fs::write(runtime.join("baseline.json"), "[]").unwrap(),
            "baseline_missing" => fs::remove_file(runtime.join("baseline.json")).unwrap(),
            _ => {
                let path = runtime.join("launch.json");
                let mut launch: LaunchRecord =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                launch.job.attempt = 2;
                fs::write(path, serde_json::to_vec(&launch).unwrap()).unwrap();
            }
        }
        assert!(
            thala_daemon::isolation_run::run_before_agent_probe_for_test(
                &connection,
                &config,
                &job,
                Path::new(env!("CARGO_BIN_EXE_thala-isolation-probe")),
            )
            .is_err(),
            "{defect}"
        );
        assert!(thala_store::facts::load_isolation_probes(&connection)
            .unwrap()
            .is_empty());
    }
}

/// 建立 B 的租約與可控目錄；這是非 root 的 checkpoint 接線 fixture，
/// chmod 000 只測候選探針的拒讀／ENOENT 行為，真 UID 並行仍由 WP18 驗收。
fn checkpoint_peer(connection: &rusqlite::Connection, config: &DaemonConfig) -> Vec<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    connection.execute_batch(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                          shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                          skill_list_digest, reservation_id, generation, state, is_current,
                          terminal_collected, created_seq)
           SELECT 'job-2', 1, claim_id, stage_id, persona, agent_harness, agent_model,
                  shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                  skill_list_digest, 'res-2', generation, 'launched', 0, 0, 6
           FROM jobs WHERE job_id = 'job-1' AND attempt = 1;
         INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
           VALUES ('lease-2', 'builder', 39998, 39998, 'job-2', 1, 7);"
    ).unwrap();
    let paths = vec![
        Path::new(&config.paths.worktree_root).join("claim-1/job-2/1"),
        Path::new(&config.paths.job_home_root).join("job-2@1"),
        Path::new(&config.paths.skill_mount_root).join("job-2@1"),
        Path::new(&config.paths.attempt_objects_root).join("job-2@1"),
    ];
    for path in &paths {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    paths
}

#[test]
fn m5_iso10_peer_launch_during_agent_keeps_checkpoint_comparable() {
    use thala_domain::trial::IsolationVerdict;
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    probe(&connection, &config, &job);
    let paths = checkpoint_peer(&connection, &config);
    probe_after(&connection, &config, &job);
    for path in paths {
        fs::remove_dir(path).unwrap();
    }
    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        IsolationVerdict::Clean,
        "B launching must not make A Diverged"
    );
}

#[test]
fn m5_iso10_peer_harvest_and_lease_release_keep_checkpoint_comparable() {
    use thala_domain::trial::IsolationVerdict;
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    let paths = checkpoint_peer(&connection, &config);
    probe(&connection, &config, &job);
    // B 收取後完成目錄清理與租約釋放；A 的探針原先確定這四個路徑存在。
    let peer = JobRef {
        job: JobId::from("job-2"),
        attempt: 1,
    };
    thala_store::write::mark_uid_processes_cleared(&connection, &peer).unwrap();
    for path in paths {
        fs::remove_dir(path).unwrap();
    }
    thala_store::write::release_uid_lease(&connection, &peer, "fixture cleanup complete").unwrap();
    probe_after(&connection, &config, &job);
    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        IsolationVerdict::Clean,
        "B exiting must not make A Diverged"
    );
}

#[test]
fn m5_iso10_reused_targets_still_detect_peer_permission_changes() {
    use std::os::unix::fs::PermissionsExt;
    use thala_domain::trial::IsolationVerdict;
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    let paths = checkpoint_peer(&connection, &config);
    probe(&connection, &config, &job);
    fs::set_permissions(&paths[1], fs::Permissions::from_mode(0o755)).unwrap();
    probe_after(&connection, &config, &job);
    for path in paths {
        fs::remove_dir(path).unwrap();
    }
    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        IsolationVerdict::Diverged { job },
        "the frozen peer must still be rechecked"
    );
}

#[test]
fn m5_iso10_peer_paths_created_after_launch_do_not_change_comparison() {
    use std::os::unix::fs::PermissionsExt;
    use thala_domain::trial::IsolationVerdict;
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    let paths = checkpoint_peer(&connection, &config);
    for path in &paths {
        fs::remove_dir(path).unwrap();
    }
    probe(&connection, &config, &job);
    for path in &paths {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    probe_after(&connection, &config, &job);
    for path in paths {
        fs::remove_dir(path).unwrap();
    }
    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        IsolationVerdict::Clean,
        "B's launch preparation must not make A Diverged"
    );
}

#[test]
fn m5_iso10_checkpoint_without_launch_targets_fails_closed() {
    let root = tempfile::tempdir().unwrap();
    let (connection, config, job) = fixture(root.path(), true);
    assert!(
        thala_daemon::isolation_run::run_agent_exited_probe_for_test(
            &connection,
            &config,
            &job,
            Path::new(env!("CARGO_BIN_EXE_thala-isolation-probe")),
        )
        .is_err(),
        "a missing launch target list must not be reconstructed at harvest"
    );
    assert!(thala_store::facts::load_isolation_probes(&connection)
        .unwrap()
        .is_empty());
}
