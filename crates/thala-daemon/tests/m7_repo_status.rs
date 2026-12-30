#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::monitor::Fixture;
use serde_json::Value;
use thala_daemon::config::{DaemonConfig, RepoRegistrationRecord};
use thala_domain::projection::{DoctorEntry, DoctorKind};

fn two_repos() -> (Fixture, DaemonConfig) {
    let fixture = Fixture::new();
    let mut config = common::cli::config(&fixture.runtime).unwrap();
    let beta = fixture.runtime.root.path().join("beta");
    fs::create_dir(&beta).unwrap();
    fixture
        .runtime
        .git_at(&beta, &["init", "--quiet", "--initial-branch=main"])
        .unwrap();
    config.repos = vec![
        RepoRegistrationRecord {
            repo_id: "repo".into(),
            repo_dir: std::mem::take(&mut config.repo_dir),
            target_branch: None,
            forge: None,
        },
        RepoRegistrationRecord {
            repo_id: "team/beta".into(),
            repo_dir: beta.to_string_lossy().into_owned(),
            target_branch: None,
            forge: None,
        },
    ];
    config.validate().unwrap();
    // 兩份舊版投影都沒有 repo，查詢必須能從原有 claim 補回。
    let (claim, view) = fixture.seed_claim_with("monitor-beta", |facts| {
        facts.claim.repo = "team/beta".into();
    });
    assert!(view.repo.is_none() && fixture.view.repo.is_none());
    fs::write(
        Path::new(&config.paths.state_dir).join("daemon-doctor.json"),
        serde_json::to_vec(&[DoctorEntry {
            kind: DoctorKind::WorktreeKept,
            claim: Some(claim),
            job: None,
            detail: "保留測試 worktree".into(),
        }])
        .unwrap(),
    )
    .unwrap();
    (fixture, config)
}

fn run(fixture: &Fixture, config: &DaemonConfig, args: &[&str]) -> String {
    let output = common::cli::run(&fixture.runtime, config, args).unwrap();
    assert!(
        output.status.success(),
        "{args:?}：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn json(fixture: &Fixture, config: &DaemonConfig, args: &[&str]) -> Value {
    serde_json::from_str(&run(fixture, config, args)).unwrap()
}

#[test]
fn monitor_and_snapshot_keep_repo_identity_for_old_projections() {
    let (fixture, config) = two_repos();
    let connection = fixture.open_database();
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
    for live in [false, true] {
        let _server = live.then(|| fixture.start_server());
        let status = json(&fixture, &config, &["status"]);
        assert_eq!(status["degraded"], !live);
        let queue = json(&fixture, &config, &["decision-queue"]);
        let status_text = run(&fixture, &config, &["status", "--text"]);
        let queue_text = run(&fixture, &config, &["decision-queue", "--text"]);
        for (repo, id) in [("repo", "monitor-claim"), ("team/beta", "monitor-beta")] {
            for rows in [&status["claims"], &queue] {
                let row = rows
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|v| v["claim"] == id)
                    .unwrap();
                assert_eq!(row["repo"], repo);
            }
            for text in [&status_text, &queue_text] {
                assert!(
                    text.lines()
                        .any(|line| line.contains(&format!("repo {repo}")) && line.contains(id)),
                    "{text}"
                );
            }
        }
        assert!(queue_text.contains("ship-monitor"));
        assert_eq!(
            queue[0]["question"],
            serde_json::to_value(&fixture.view.questions[0]).unwrap()
        );
        assert_eq!(
            json(&fixture, &config, &["next-step", "--claim", "monitor-beta"])["repo"],
            "team/beta"
        );
        assert_eq!(seq(), before);
    }
}

#[cfg(unix)]
#[test]
fn same_uid_forge_is_not_applicable_in_doctor_text_and_json() {
    let (fixture, mut config) = two_repos();
    config.managed_release = true;
    config.core_uid = None;
    config.persona_uids.clear();
    let access = thala_daemon::config::ForgeAccessRecord {
        repo_slug: "example/repo".into(),
        token_file: "forge/token".into(),
        hourly_request_limit: 5,
        periodic_secs: 600,
    };
    let connection = fixture.open_database();
    let isolation = Some(thala_domain::job::JobIsolation::SameUidOptIn);
    assert!(thala_daemon::github::doctor_entries(&connection, &config, isolation, 10).is_empty());
    config.repos[1].forge = Some(access);
    let single = config.for_repo("team/beta").unwrap();
    let _server = fixture.start_server();
    for config in [single.as_ref(), &config] {
        let entries = thala_daemon::github::doctor_entries(&connection, config, isolation, 10);
        assert_eq!(entries.len(), 1);
        thala_daemon::envelope_io::write_doctor_entries(
            Path::new(&config.paths.state_dir),
            &entries,
        )
        .unwrap();
        let doctor = json(&fixture, config, &["doctor", "--json", "--strict"]);
        let entries = doctor["entries"].as_array().unwrap();
        let forge = entries
            .iter()
            .find(|entry| entry["kind"] == "forge_not_applicable")
            .unwrap_or_else(|| panic!("{entries:?}"));
        assert!(!entries
            .iter()
            .any(|entry| entry["kind"] == "forge_degraded"));
        let text = run(&fixture, config, &["doctor", "--text"]);
        assert!(text.contains("forge 查詢不適用"), "{text}");
        assert!(text.contains("同 UID"), "{text}");
        assert!(!text.contains("forge 服務降級"), "{text}");
        if !config.repos.is_empty() {
            assert!(forge["detail"].as_str().unwrap().contains("repo team/beta"));
        }
    }
}

#[test]
fn doctor_keeps_healthy_checkout_and_labels_the_failed_one() {
    let (fixture, mut config) = two_repos();
    fixture
        .runtime
        .git_fixture(&["branch", "thala/orphan"])
        .unwrap();
    let healthy = json(&fixture, &config, &["doctor"]);
    let repos = healthy["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    assert_eq!(repos[0]["repo"], "repo");
    assert_eq!(repos[0]["residual_local_branches"], 1);
    assert_eq!(repos[1]["repo"], "team/beta");
    assert_eq!(repos[1]["residual_local_branches"], 0);
    assert!(repos.iter().all(|row| row["error"].is_null()));
    assert!(healthy["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| { entry["claim"] == "monitor-beta" && entry["repo"] == "team/beta" }));

    config.repos[1].repo_dir = fixture
        .runtime
        .root
        .path()
        .join("missing")
        .to_string_lossy()
        .into_owned();
    config.repos.reverse();
    let doctor = json(&fixture, &config, &["doctor", "--json"]);
    assert_eq!(doctor["repos"][0]["repo"], "team/beta");
    assert!(doctor["repos"][0]["error"].is_string());
    assert_eq!(doctor["repos"][1], repos[0]);
    assert_eq!(doctor["residual_local_branches"], 1);
    let text = run(&fixture, &config, &["doctor", "--text"]);
    assert!(
        text.lines()
            .any(|line| line.contains("repo team/beta") && line.contains("monitor-beta")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("repo team/beta") && line.contains("error:")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("repo repo") && line.contains("殘留本地分支")),
        "{text}"
    );
    let strict = common::cli::run(&fixture.runtime, &config, &["doctor", "--strict"]).unwrap();
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("team/beta"));
    assert!(run(&fixture, &config, &["status", "--text"]).contains("monitor-claim"));
    assert!(run(&fixture, &config, &["decision-queue", "--text"]).contains("monitor-claim"));
}

#[test]
fn unsupported_multi_repo_runtime_refuses_submit_before_writing() {
    use thala_daemon::config::DeploymentKind;
    let (fixture, mut config) = two_repos();
    let db = fixture.open_database();
    let input = common::cli::write_submit(&fixture.runtime, "blocked", true).unwrap();
    let mut request: Value = serde_json::from_slice(&fs::read(&input).unwrap()).unwrap();
    request["repo"] = "team/beta".into();
    fs::write(&input, serde_json::to_vec(&request).unwrap()).unwrap();
    let submit = ["submit", "--file", input.to_str().unwrap()];
    for (kind, same_uid) in [
        (DeploymentKind::Container, true),
        (DeploymentKind::Local, false),
    ] {
        config.deployment = kind;
        config.same_uid_execution_enabled = same_uid;
        let output = common::cli::run(&fixture.runtime, &config, &submit).unwrap();
        assert_eq!(output.status.code(), Some(4), "{kind:?}: {output:?}");
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM claims WHERE claim_id = 'blocked'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
    config.same_uid_execution_enabled = true;
    run(&fixture, &config, &submit);
}

#[test]
fn multiple_repos_share_the_audit_database_and_job_diagnostics() {
    let (fixture, config) = two_repos();
    let call = |args: &[&str]| run(&fixture, &config, args);
    assert!(json(&fixture, &config, &["trial", "reservation", "audit"]).is_array());
    assert_eq!(call(&["trial", "freeze", "status"]).trim(), "none");
    assert!(json(&fixture, &config, &["shadow", "audit"]).is_array());
    assert_eq!(
        json(&fixture, &config, &["shadow", "export", "--since", "0"])["since"],
        0
    );
    assert_eq!(call(&["doctor", "compact-audit"]).trim(), "none");
    let note = call(&[
        "intervene",
        "record",
        "--claim",
        "monitor-beta",
        "--kind",
        "manual_retry",
        "--detail",
        "已檢查登入",
    ]);
    assert!(note.contains("manual_retry"));
    let db = fixture.open_database();
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM interventions WHERE claim_id = 'monitor-beta'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    // 找不到 job 必須讓原本的檢查拒絕，不能在多 repo 分派時被擋，或默認程序已退出。
    for (args, reason) in [
        (
            &[
                "doctor",
                "--confirm-absent",
                "unknown@1",
                "--reason",
                "重查",
            ][..],
            "找不到指定 job",
        ),
        (&["trial", "judgment-status"][..], "缺少當期 JEV answer"),
    ] {
        let out = common::cli::run(&fixture.runtime, &config, args).unwrap();
        assert_eq!(out.status.code(), Some(3), "{args:?} {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{args:?} {out:?}"
        );
    }
}

fn two_repo_backup() -> (Fixture, DaemonConfig, PathBuf) {
    let (fixture, config) = two_repos();
    let backup = fixture.runtime.root.path().join("backups/both.sqlite");
    let digest =
        thala_daemon::release::backup_database(Path::new(&config.paths.state_db), &backup).unwrap();
    assert_eq!(thala_daemon::release::sha256(&backup).unwrap(), digest);
    (fixture, config, backup)
}

fn claim_ids(db: &rusqlite::Connection) -> Vec<String> {
    let mut rows = db
        .prepare("SELECT claim_id FROM claims ORDER BY claim_id")
        .unwrap();
    rows.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn multiple_repos_backup_is_reopenable_and_refuses_overwrite() {
    let (fixture, config, backup) = two_repo_backup();
    fixture.seed_claim_with("after-backup", |f| f.claim.repo = "team/beta".into());
    let error = thala_daemon::release::backup_database(Path::new(&config.paths.state_db), &backup)
        .unwrap_err();
    assert!(
        error.to_string().contains("backup already exists"),
        "{error}"
    );
    let copy = thala_store::connection::open_read_only(&backup).unwrap();
    assert_eq!(claim_ids(&copy), ["monitor-beta", "monitor-claim"]);
}

// 多 repo 直接部署限 Linux。Windows 的 open_for_restore 無法驗證既有資料庫的維護鎖身分。
#[cfg(target_os = "linux")]
#[test]
fn multiple_repos_can_restore_a_stopped_database_with_the_existing_loss_check() {
    let (fixture, config, backup) = two_repo_backup();
    fixture.seed_claim_with("after-backup", |f| f.claim.repo = "team/beta".into());
    let mut args = vec!["volume", "restore-backup", backup.to_str().unwrap()];
    let refused = common::cli::run(&fixture.runtime, &config, &args).unwrap();
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("--accept-loss"),
        "{refused:?}"
    );
    let ids = || claim_ids(&fixture.open_database());
    assert_eq!(ids(), ["after-backup", "monitor-beta", "monitor-claim"]);
    args.push("--accept-loss");
    assert!(run(&fixture, &config, &args).contains("已還原"));
    assert_eq!(ids(), ["monitor-beta", "monitor-claim"]);
}

#[test]
fn multiple_repos_still_refuse_commands_for_a_single_trial_or_container() {
    let (fixture, config) = two_repos();
    for args in [
        &["trial", "preflight"][..],
        &["trial", "freeze", "supersede", "--reason", "測試"],
        &["trial", "egress-verdict"],
        &["doctor", "--exit-gate"],
        &["m5", "gc-readback"],
        &["volume", "adopt", "--discard", "git"],
    ] {
        let out = common::cli::run(&fixture.runtime, &config, args).unwrap();
        assert_eq!(out.status.code(), Some(3), "{args:?} {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("尚未支援多 repo"),
            "{args:?} {out:?}"
        );
    }
}
