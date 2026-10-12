#![cfg(feature = "test-support")]

mod common;

use std::fs;
#[cfg(target_os = "linux")]
use std::io;
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

struct RunningDaemon(std::process::Child);

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // The test is failing: keep the daemon's own stderr in the report.
            eprintln!(
                "daemon stderr:\n{}",
                common::daemon::stop_daemon_and_read_stderr(&mut self.0)
            );
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_ready(daemon: &mut std::process::Child, runtime: &common::TestRuntime) {
    let path = Path::new(&runtime.paths.state_dir).join("daemon-ready.json");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if path.is_file() {
            return;
        }
        if let Some(status) = daemon.try_wait().expect("daemon wait failed") {
            let mut stderr = String::new();
            daemon
                .stderr
                .take()
                .expect("daemon stderr is piped")
                .read_to_string(&mut stderr)
                .expect("read daemon stderr");
            panic!(
                "daemon exited before ready ({status}): {stderr}; {}",
                common::wp7::runtime_directory_diagnostic(Path::new(&runtime.paths.state_dir))
            );
        }
        assert!(
            Instant::now() < deadline,
            "root daemon did not become ready; {}",
            common::wp7::runtime_directory_diagnostic(Path::new(&runtime.paths.state_dir))
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_root_daemon_db_sidecars_owned_by_core_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let database = Path::new(&runtime.paths.state_db).to_path_buf();
    let core_uid = common::TEST_CORE_UID;
    let core_gid = common::TEST_CORE_GID;
    thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, move || {
        thala_store::connection::open_path(&database)
            .map(|_| ())
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .expect("Core UID must initialize its state database");
    for suffix in ["-wal", "-shm"] {
        fs::write(format!("{}{suffix}", runtime.paths.state_db), b"").unwrap();
    }

    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let mut sidecars = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let path = Path::new(&format!("{}{suffix}", runtime.paths.state_db)).to_path_buf();
        let metadata = fs::symlink_metadata(&path)
            .unwrap_or_else(|error| panic!("daemon did not create {suffix} sidecar: {error}"));
        assert!(
            metadata.is_file(),
            "sidecar must be a regular file: {path:?}"
        );
        assert_eq!(
            metadata.uid(),
            common::TEST_CORE_UID,
            "sidecar owner: {path:?}"
        );
        sidecars.push(path);
    }

    let query_path = Path::new(&runtime.paths.state_db).to_path_buf();
    let runtime_rows = thala_daemon::platform::unix::run_as_uid(core_uid, core_gid, move || {
        let connection = thala_store::connection::open_path(&query_path)
            .map_err(|error| io::Error::other(error.to_string()))?;
        connection
            .query_row("SELECT count(*) FROM runtime_instances", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(io::Error::other)
    })
    .expect("Core UID must reopen the database after daemon sidecar repair");
    assert_eq!(runtime_rows, 1);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires root and CI core persona UID 23003"]
fn s11_6_daemon_refuses_root_mode_when_db_owner_mismatch() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let database = Path::new(&runtime.paths.state_db);
    let connection = thala_store::connection::open_path(database).unwrap();
    drop(connection);
    assert_eq!(
        fs::symlink_metadata(database).unwrap().uid(),
        0,
        "database fixture must be root-owned to exercise the mismatch"
    );
    let mut daemon = common::daemon::spawn_daemon(&runtime, &config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "mismatched database owner was accepted: {database:?}"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    daemon
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(!status.success());
    assert!(
        stderr.contains("state database owner does not match Core UID"),
        "stderr: {stderr}"
    );
    assert!(!Path::new(&runtime.paths.state_dir)
        .join("daemon-ready.json")
        .exists());
}

#[test]
fn s11_6_same_uid_without_opt_in_launches_nothing() {
    use std::time::Instant;
    use thala_domain::job::JobState;
    use thala_domain::projection::{
        DoctorKind, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };

    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.same_uid_execution_enabled = false;
    drop(connection);
    let mut daemon = RunningDaemon(common::daemon::spawn_daemon(&runtime, &config).unwrap());
    wait_for_ready(&mut daemon.0, &runtime);
    let ready: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(&runtime.paths.state_dir).join("daemon-ready.json")).unwrap(),
    )
    .unwrap();
    assert!(ready["isolation"].is_null());

    let request = MonitorRequest {
        protocol: MonitorProtocolVersion(1),
        query: MonitorQuery::Doctor,
    };
    let reply = thala_daemon::monitor::client::request(&config.paths.monitor_endpoint, &request)
        .expect("observe-mode monitor remains available");
    let MonitorReply::Doctor(doctor) = reply else {
        panic!("monitor Doctor query returned a different response");
    };
    assert!(doctor
        .entries
        .iter()
        .any(|entry| entry.kind == DoctorKind::UidSeparationUnavailable));
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(
        !runtime_dir.exists(),
        "observe mode must not create a runtime dir"
    );
    let exec_count = config
        .inherited_env
        .get("THALA_FAKE_EXEC_COUNT")
        .map(Path::new)
        .expect("fake harness count path is configured");
    assert!(
        !exec_count.exists(),
        "observe mode must not start a harness"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    let state = loop {
        let connection =
            thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
        let state = thala_store::facts::load_jobs(&connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.r#ref == job.r#ref)
            .unwrap()
            .state;
        if Instant::now() >= deadline || state != JobState::Ready {
            break state;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(state, JobState::Ready);
}

#[test]
fn s11_6_same_uid_opt_in_results_marked() {
    use rusqlite::OptionalExtension;

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    assert!(config.same_uid_execution_enabled);
    drop(connection);
    let mut daemon = RunningDaemon(
        common::daemon::spawn_daemon_with_env(
            &runtime,
            &config,
            &common::daemon::FAST_CORE_RESTART_ENV,
        )
        .unwrap(),
    );
    wait_for_ready(&mut daemon.0, &runtime);

    // The real Core is still a stub (WP10). Once the daemon records the fake job's tree exit,
    // the test plays Core and harvests the terminal record.
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let exit_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let connection =
            thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
        let exited: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM process_tree_exits WHERE job_id = ?1 AND attempt = ?2)",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        if exited && runtime_dir.join("terminal.json").is_file() {
            break;
        }
        assert!(
            Instant::now() < exit_deadline,
            "daemon did not record the fake job exit; {}",
            common::wp7::launch_tree_diagnostic(&runtime.paths, Some(&job.r#ref))
        );
        thread::sleep(Duration::from_millis(50));
    }
    let connection =
        thala_store::connection::open_path(Path::new(&runtime.paths.state_db)).unwrap();
    assert!(matches!(
        common::launch_recovery::stub_core_harvest(&connection, &config, &job).unwrap(),
        thala_store::write::HarvestOutcome::Collected(_)
    ));

    let isolation: Option<String> = connection
        .query_row(
            "SELECT r.isolation FROM job_results r JOIN jobs j ON j.job_id = r.job_id AND j.attempt = r.attempt WHERE j.job_id = ?1 AND j.attempt = ?2 ORDER BY r.result_seq DESC LIMIT 1",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(isolation.as_deref(), Some("same_uid_opt_in"));
}

/// Asserts that Git output captured before the builder attempt is byte-identical afterwards.
/// On mismatch the message carries both outputs as text plus a line diff for CI diagnosis.
#[cfg(target_os = "linux")]
fn assert_git_output_unchanged(label: &str, before: &[u8], after: &[u8]) {
    if before == after {
        return;
    }
    let before_text = String::from_utf8_lossy(before);
    let after_text = String::from_utf8_lossy(after);
    panic!(
        "{label} changed across the builder attempt ({} -> {} bytes)\n\
         --- before ---\n{before_text}\n\
         --- after ---\n{after_text}\n\
         --- line diff (- only before, + only after) ---\n{}",
        before.len(),
        after.len(),
        line_diff(&before_text, &after_text),
    );
}

/// Longest-common-subsequence line diff, used only when an assertion fails.
#[cfg(target_os = "linux")]
fn line_diff(before: &str, after: &str) -> String {
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();
    let (rows, cols) = (before_lines.len(), after_lines.len());
    // lcs[i][j] is the length of the longest common subsequence of before_lines[i..] and after_lines[j..].
    let mut lcs = vec![vec![0usize; cols + 1]; rows + 1];
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            lcs[i][j] = if before_lines[i] == after_lines[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut diff = String::new();
    let (mut i, mut j) = (0, 0);
    while i < rows || j < cols {
        if i < rows && j < cols && before_lines[i] == after_lines[j] {
            diff.push_str(&format!("  {}\n", before_lines[i]));
            i += 1;
            j += 1;
        } else if j == cols || (i < rows && lcs[i + 1][j] >= lcs[i][j + 1]) {
            diff.push_str(&format!("- {}\n", before_lines[i]));
            i += 1;
        } else {
            diff.push_str(&format!("+ {}\n", after_lines[j]));
            j += 1;
        }
    }
    diff
}

/// Reads the `git worktree list --porcelain` block whose path is `worktree`. When `head` is given,
/// that block's `HEAD` line is replaced; the listing is returned rewritten, together with the
/// block's original `HEAD` value. Panics unless exactly one block names `worktree`.
#[cfg(target_os = "linux")]
fn porcelain_for_worktree(
    porcelain: &[u8],
    worktree: &Path,
    head: Option<&str>,
) -> (String, String) {
    let porcelain = String::from_utf8_lossy(porcelain);
    let wanted = fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let mut in_block = false;
    let mut blocks = 0;
    let mut block_head = None;
    let mut rewritten = String::new();
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            let path = Path::new(path);
            let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            in_block = canonical == wanted;
            if in_block {
                blocks += 1;
            }
        }
        let head_value = if in_block {
            line.strip_prefix("HEAD ")
        } else {
            None
        };
        if let Some(value) = head_value {
            block_head = Some(value.to_owned());
            rewritten.push_str(&format!("HEAD {}\n", head.unwrap_or(value)));
        } else {
            rewritten.push_str(line);
            rewritten.push('\n');
        }
    }
    assert_eq!(
        blocks,
        1,
        "expected exactly one worktree block for {}:\n{porcelain}",
        worktree.display()
    );
    (
        rewritten,
        block_head.expect("the worktree block has a HEAD line"),
    )
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "executed by the sudo root-mode CI step with SUDO_UID cleared"]
fn linux_e7_uid_builder_cannot_write_refs_or_worktree_metadata() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use thala_domain::job::JobIsolation;
    use thala_domain::persona::Persona;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let job = common::worktree::job(Some(common::worktree::expected_build()));
    let checkout = common::worktree::checkout(&runtime);
    let target = Path::new(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join(job.r#ref.attempt.to_string());
    let intent = common::worktree::intent(&job, &target);
    let connection = common::worktree::seeded_connection(&job);
    let mut config = common::daemon_config(&runtime).unwrap();
    config.persona_uids.insert(
        Persona::Builder,
        (common::TEST_JOB_UID, common::TEST_JOB_GID),
    );
    config.core_uid = Some((common::TEST_CORE_UID, common::TEST_CORE_GID));
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::platform::unix::set_owner(&runtime_dir, 0, common::TEST_CORE_GID).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o750)).unwrap();
    let mut diagnostics = Vec::new();
    let mut doctor_entries = Vec::new();
    thala_daemon::worktree::ensure_worktree_created(
        &config,
        &connection,
        &job,
        &intent,
        &checkout,
        JobIsolation::UidSeparated,
        &mut diagnostics,
        &mut doctor_entries,
    )
    .unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert!(doctor_entries.is_empty(), "{doctor_entries:?}");

    let safe_directory = format!("safe.directory={}", runtime.repo_dir.display());
    let root_git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", &safe_directory])
            .args(args)
            .current_dir(&runtime.repo_dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &config.paths.credential_source_home)
            .env("GIT_CONFIG_GLOBAL", &runtime.empty_git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "root Git command {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    root_git(&[
        "update-ref",
        "refs/heads/protected-target",
        checkout.as_ref(),
    ]);
    let refs_before = root_git(&["show-ref"]).stdout;
    let worktrees_before = root_git(&["worktree", "list", "--porcelain"]).stdout;
    let worktree = target.clone();
    let git_config = runtime.empty_git_config.clone();
    let home = Path::new(&config.paths.credential_source_home).to_path_buf();
    let run_as_job = move |args: Vec<String>| {
        let worktree = worktree.clone();
        let git_config = git_config.clone();
        let home = home.clone();
        thala_daemon::platform::unix::run_as_uid(
            common::TEST_JOB_UID,
            common::TEST_JOB_GID,
            move || {
                let output = Command::new("git")
                    .args(args)
                    .current_dir(worktree)
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", home)
                    .env("GIT_CONFIG_GLOBAL", git_config)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_ATTR_NOSYSTEM", "1")
                    .env("LC_ALL", "C")
                    .output()?;
                Ok((
                    output.status.success(),
                    String::from_utf8_lossy(&output.stdout).into_owned(),
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ))
            },
        )
        .unwrap()
    };
    let commit = checkout.to_string();
    for args in [
        vec![
            "update-ref".to_owned(),
            "refs/heads/protected-target".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/thala/claims/claim-worktree".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/thala/candidates/candidate-worktree".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/thala/ship/claim-worktree/candidate-worktree".to_owned(),
            commit.clone(),
        ],
        vec![
            "update-ref".to_owned(),
            "refs/heads/thala/claim-worktree/build/1".to_owned(),
            commit.clone(),
        ],
        vec![
            "branch".to_owned(),
            "builder-unauthorized-branch".to_owned(),
        ],
        vec![
            "worktree".to_owned(),
            "add".to_owned(),
            target
                .join("unauthorized-child")
                .to_string_lossy()
                .into_owned(),
            commit.clone(),
        ],
    ] {
        let (success, _stdout, stderr) = run_as_job(args.clone());
        assert!(!success, "builder unexpectedly succeeded at {:?}", args);
        assert!(
            stderr.contains("Permission denied") || stderr.contains("cannot lock ref"),
            "builder failure was not an access denial (Permission denied or valid-ref lock failure) for {:?}: {}",
            args,
            stderr
        );
    }
    // 被拒的嘗試之後、允許的 detached commit 之前：worktree 登記不得有任何變動。
    assert_git_output_unchanged(
        "git worktree list --porcelain (after rejected builder attempts)",
        &worktrees_before,
        &root_git(&["worktree", "list", "--porcelain"]).stdout,
    );
    let (commit_success, _stdout, commit_stderr) = run_as_job(vec![
        "-c".to_owned(),
        "user.name=Builder".to_owned(),
        "-c".to_owned(),
        "user.email=builder@example.invalid".to_owned(),
        "commit".to_owned(),
        "--allow-empty".to_owned(),
        "-m".to_owned(),
        "detached builder commit".to_owned(),
    ]);
    assert!(
        commit_success,
        "detached commit must remain available: {}",
        commit_stderr
    );
    let (head_success, head_stdout, head_stderr) =
        run_as_job(vec!["rev-parse".to_owned(), "HEAD".to_owned()]);
    assert!(head_success, "builder rev-parse failed: {}", head_stderr);
    let new_head = head_stdout.trim().to_owned();
    assert_ne!(
        new_head, commit,
        "the detached commit must create a new HEAD"
    );
    assert_git_output_unchanged(
        "git show-ref",
        &refs_before,
        &root_git(&["show-ref"]).stdout,
    );
    // commit 之後：builder worktree 的 HEAD 等於新 commit，porcelain 與基準相比只有該行不同。
    let worktrees_after = root_git(&["worktree", "list", "--porcelain"]).stdout;
    let (_, builder_head_after) = porcelain_for_worktree(&worktrees_after, &target, None);
    assert_eq!(
        builder_head_after, new_head,
        "builder worktree HEAD must equal the new detached commit"
    );
    let (expected_after, _) =
        porcelain_for_worktree(&worktrees_before, &target, Some(new_head.as_str()));
    assert_git_output_unchanged(
        "git worktree list --porcelain (builder HEAD line only)",
        expected_after.as_bytes(),
        &worktrees_after,
    );
}

#[test]
fn s11_6_same_uid_requires_authorization_opt_in_rechecked_at_launch() {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, LaunchRefusal};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .get(&thala_domain::snapshot::SnapshotKind::AgentCapability)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    assert!(facts.authorization.same_uid_opt_in);
    let mut withdrawn = facts.authorization.clone();
    withdrawn.version += 1;
    withdrawn.same_uid_opt_in = false;
    thala_store::write::insert_authorization_version(
        &connection,
        &job.claim,
        withdrawn.version,
        &withdrawn,
    )
    .unwrap();

    let process_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let mut doctor_entries = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-same-uid-launch-recheck",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor_entries,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();

    assert_eq!(process_tree.spawn_count(), 0);
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    assert!(!runtime_dir.exists());
    assert_eq!(
        thala_store::facts::load_launch_refusals(&connection, &job.claim).unwrap(),
        vec![(
            job.r#ref.clone(),
            vec![LaunchRefusal::AuthorizationDoesNotApply]
        )]
    );
}
