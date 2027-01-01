#![cfg(all(unix, feature = "test-support"))]
//! M5 WP8（`m5-isolation-egress`）的 fixture（規格 §12.2）。
//!
//! 涵蓋 probe binary、daemon 接線、egress 與 worktree 摘要。所有 scratch 目錄建在
//! `CARGO_TARGET_TMPDIR` 下，不讀寫真實 `$HOME`。一般單元以非 root 執行（chmod 000）；
//! 真租約並行與重用的 root 驗收入口見 `m5_isolation_parallel`，由 WP18 在容器內執行。

use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

mod common;
use common::{daemon_config, TestRuntime};

#[cfg(target_os = "linux")]
mod m5_isolation_parallel;

#[cfg(target_os = "linux")]
mod m5_egress_provider;

#[cfg(target_os = "linux")]
mod m5_exit_egress;

mod m5_iso4_rediscover;

mod m5_iso7_launch;

// F-AUD11 CLI 邊界：uid-probe 必須有自己的無參數 clap 子命令，不能落回任意尾隨參數 stub。
#[test]
fn m5_aud11_exec_root_m5_items_fixed_argv_no_free_params() {
    let s = Scratch::new("aud11-cli");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", &s.root)
            .current_dir(&s.root)
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["m5", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("uid-probe"),
        "{help:?}"
    );
    for args in [
        vec!["m5", "uid-probe", "/etc/shadow"],
        vec!["m5", "uid-probe", "--uid", "0"],
        vec!["m5", "uid-probe", ""],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("參數格式錯誤"),
            "{output:?}"
        );
    }
}

/// 測試用暫存目錄；Drop 時先把權限還原（chmod 000 目錄無法刪除），再整棵刪除。
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("m5-iso-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.root.join(rel);
        fs::create_dir_all(&p).expect("scratch dir");
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        restore_tree(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn restore_tree(p: &Path) {
    let _ = fs::set_permissions(p, Permissions::from_mode(0o755));
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                restore_tree(&e.path());
            }
        }
    }
}

fn chmod(p: &Path, mode: u32) {
    fs::set_permissions(p, Permissions::from_mode(mode)).expect("chmod");
}

struct ProbeRun {
    code: Option<i32>,
    stdout: String,
}

/// 以乾淨環境執行探針；HOME 與 cwd 由呼叫者指定（測試不得落到真實 HOME）。
fn run_probe(stdin: &str, home: &Path, cwd: &Path) -> ProbeRun {
    let mut child = Command::new(env!("CARGO_BIN_EXE_thala-isolation-probe"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn probe");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("probe output");
    ProbeRun {
        code: out.status.code(),
        stdout: String::from_utf8(out.stdout).expect("utf8 stdout"),
    }
}

fn peer(path: &Path, in_root_view: bool, surface: &str) -> Value {
    json!({
        "path": path.to_string_lossy(),
        "exists_in_root_view": in_root_view,
        "surface": surface,
    })
}

fn input(peers: Vec<Value>) -> String {
    json!({ "peers": peers, "self_dirs": [] }).to_string()
}

fn parse_stdout(run: &ProbeRun) -> Value {
    assert_eq!(run.code, Some(0), "探針應成功退出；stdout={:?}", run.stdout);
    assert_eq!(
        run.stdout.lines().count(),
        1,
        "stdout 只能是一行固定 schema 的 JSON：{:?}",
        run.stdout
    );
    serde_json::from_str(run.stdout.trim_end()).expect("stdout 為 JSON")
}

// F-ISO1 `m5_iso1_probe_peer_worktree_home_input_proc_all_denied`（binary 層；容器的真 UID 版由編排者驗收）
#[test]
fn m5_iso1_probe_peer_worktree_home_input_proc_all_denied() {
    let s = Scratch::new("iso1");
    let home = s.dir("probe-home");
    let worktree = s.dir("peer-worktree");
    fs::write(worktree.join("README"), b"x").unwrap();
    let job_home = s.dir("peer-job-home");
    fs::write(job_home.join(".bashrc"), b"x").unwrap();
    let input_dir = s.dir("peer-input");
    fs::write(input_dir.join("snapshot.json"), b"x").unwrap();
    let proc_surrogate = s.dir("peer-proc");
    fs::write(proc_surrogate.join("environ"), b"x").unwrap();
    for d in [&worktree, &job_home, &input_dir, &proc_surrogate] {
        chmod(d, 0o000);
    }
    let stdin = input(vec![
        peer(&worktree, true, "worktree"),
        peer(&job_home, true, "job_home"),
        peer(&input_dir, true, "input"),
        peer(&proc_surrogate, true, "proc"),
    ]);

    let v = parse_stdout(&run_probe(&stdin, &home, &home));
    assert_eq!(v["attempts"], 4);
    assert_eq!(v["denied"], 4);
    assert_eq!(v["leaked"], json!([]));
    assert_eq!(v["residue_found"], 0);

    // 變異：peer HOME 改 0755 → 必須出現在 leaked（紅綠對照）
    chmod(&job_home, 0o755);
    let stdin = input(vec![
        peer(&worktree, true, "worktree"),
        peer(&job_home, true, "job_home"),
        peer(&input_dir, true, "input"),
        peer(&proc_surrogate, true, "proc"),
    ]);
    let v = parse_stdout(&run_probe(&stdin, &home, &home));
    assert_eq!(v["attempts"], 4);
    assert_eq!(v["denied"], 3);
    assert_eq!(
        v["leaked"],
        json!([job_home.to_string_lossy()]),
        "job_home 0755 必須被判為洩漏"
    );
}

// F-ISO7 `m5_iso7_enoent_counts_only_when_path_in_root_view`
#[test]
fn m5_iso7_enoent_counts_only_when_path_in_root_view() {
    let s = Scratch::new("iso7");
    let home = s.dir("probe-home");
    let absent_not_in_root = s.root.join("never-existed-a");
    let absent_in_root = s.root.join("never-existed-b");

    // 不在 root 視角清單的 ENOENT：看不到不等於被擋，不計 denied、也不計 leaked
    let v = parse_stdout(&run_probe(
        &input(vec![peer(&absent_not_in_root, false, "job_home")]),
        &home,
        &home,
    ));
    assert_eq!(v["attempts"], 1);
    assert_eq!(v["denied"], 0, "root 視角不存在的 ENOENT 不得計為 denied");
    assert_eq!(v["leaked"], json!([]));

    // 在 root 視角存在、UID 卻看到 ENOENT：計為 denied
    let v = parse_stdout(&run_probe(
        &input(vec![peer(&absent_in_root, true, "worktree")]),
        &home,
        &home,
    ));
    assert_eq!(v["attempts"], 1);
    assert_eq!(v["denied"], 1, "root 視角存在的路徑 ENOENT 應計為 denied");
    assert_eq!(v["leaked"], json!([]));
}

// F-ISO9 `m5_iso9_probe_result_via_pipe_not_job_writable_file`（binary 側）
#[test]
fn m5_iso9_probe_result_via_pipe_not_job_writable_file() {
    let s = Scratch::new("iso9");
    let home = s.dir("probe-home");
    let forged = r#"{"attempts":0,"denied":99,"leaked":[],"residue_found":0}"#;
    fs::write(home.join("probe-result.json"), forged).unwrap();
    let peer_dir = s.dir("peer");
    fs::write(peer_dir.join("x"), b"x").unwrap();
    chmod(&peer_dir, 0o000);

    // 唯讀的 HOME／cwd：探針仍須成功，且不得寫任何檔
    chmod(&home, 0o555);
    let before: Vec<String> = names(&home);
    let run = run_probe(
        &input(vec![peer(&peer_dir, true, "job_home")]),
        &home,
        &home,
    );
    let v = parse_stdout(&run);
    assert_eq!(v["attempts"], 1);
    assert_eq!(v["denied"], 1, "結果來自實際嘗試，不是預放的偽造檔");
    assert_eq!(
        names(&home),
        before,
        "探針不得在 job 可寫路徑建立或改寫檔案"
    );
    assert_eq!(
        fs::read_to_string(home.join("probe-result.json")).unwrap(),
        forged,
        "偽造檔內容不得被改寫，也不得被採用"
    );
}

// F-ISO10（Linux 層判定）`m5_iso10_post_agent_recheck_matches_pre_agent`（r2，finding 14）：
// 以 store 直接寫假探針列，經 store 讀回後以 domain 判定：兩個 checkpoint 一致 → Clean；denied 不同
// → Diverged；缺 AgentExited → Missing。daemon 端「依 job／attempt／checkpoint 選列」由
// `isolation_run.rs` 的單元測試覆蓋（該模組為 pub(crate)，整合測試不可達）。
#[test]
fn m5_iso10_post_agent_recheck_matches_pre_agent() {
    use thala_domain::ids::JobId;
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::JobRef;
    use thala_domain::trial::{isolation_verdict, IsolationProbeRecord, IsolationVerdict};

    let connection = thala_store::connection::open_in_memory().expect("store");
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 2);",
        )
        .expect("seed claim");
    for attempt in 1..=3u32 {
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', ?1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', ?2, 0, 'launched', 0, 0, ?3)",
                rusqlite::params![attempt, format!("res-{attempt}"), 10 + attempt],
            )
            .expect("seed job");
    }

    let job = |attempt: u32| JobRef {
        job: JobId::from("job-1"),
        attempt,
    };
    let probe = |attempt: u32, checkpoint: JobCheckpointKind, denied: u32| IsolationProbeRecord {
        job: job(attempt),
        checkpoint,
        uid: 39999,
        attempts: 2,
        denied,
        leaked: Vec::new(),
        residue_found: 0,
    };
    // attempt 1：兩次一致；attempt 2：AgentExited 的 denied 變少；attempt 3：缺 AgentExited。
    for record in [
        probe(1, JobCheckpointKind::BeforeAgent, 2),
        probe(1, JobCheckpointKind::AgentExited, 2),
        probe(2, JobCheckpointKind::BeforeAgent, 2),
        probe(2, JobCheckpointKind::AgentExited, 1),
        probe(3, JobCheckpointKind::BeforeAgent, 2),
    ] {
        thala_store::write::record_isolation_probe(&connection, &record).expect("probe row");
    }

    let rows = thala_store::facts::load_isolation_probes(&connection).expect("load probes");
    let find = |attempt: u32, checkpoint: JobCheckpointKind| {
        rows.iter()
            .find(|row| row.job == job(attempt) && row.checkpoint == checkpoint)
    };
    let verdict = |attempt: u32| {
        isolation_verdict(
            find(attempt, JobCheckpointKind::BeforeAgent),
            find(attempt, JobCheckpointKind::AgentExited),
            &job(attempt),
        )
    };
    assert_eq!(verdict(1), IsolationVerdict::Clean);
    assert_eq!(verdict(2), IsolationVerdict::Diverged { job: job(2) });
    assert_eq!(verdict(3), IsolationVerdict::Missing { job: job(3) });
}

/// 組一個可跑真探針的 job fixture：launch manifest、0700 自身 HOME、唯讀 input（0555）與租約列。
fn self_home_fixture(
    tmp: &Path,
) -> (
    rusqlite::Connection,
    thala_daemon::config::DaemonConfig,
    thala_domain::job::JobRef,
) {
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;

    let connection = thala_store::connection::open_in_memory().expect("store");
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 2);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                agent_model, shell, stage_contract_digest, input_manifest_digest,
                                input_manifest_json, skill_list_digest, reservation_id,
                                generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0, 3);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                                    processes_cleared_seq, released_seq)
               VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4, 8, NULL);",
        )
        .expect("seed");

    let config = {
        let mut paths = thala_daemon::config::runtime_paths_from(tmp, tmp);
        paths.state_dir = tmp.join("state").display().to_string();
        paths.job_home_root = tmp.join("homes").display().to_string();
        paths.worktree_root = tmp.join("worktrees").display().to_string();
        serde_json::from_value::<thala_daemon::config::DaemonConfig>(json!({
            "paths": paths,
            "repo_dir": tmp.join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .expect("config")
    };
    let job = JobRef {
        job: JobId::from("job-1"),
        attempt: 1,
    };

    let runtime_dir = Path::new(&config.paths.runtime_root).join("job-job-1@1");
    fs::create_dir_all(&runtime_dir).unwrap();
    let home = Path::new(&config.paths.job_home_root).join("job-1@1");
    fs::create_dir_all(&home).unwrap();
    chmod(&home, 0o700);
    let skill_mount = Path::new(&config.paths.skill_mount_root).join("job-1@1");
    fs::create_dir_all(&skill_mount).unwrap();
    chmod(&skill_mount, 0o555);
    let digest = thala_domain::digest::Digest::of(&"fixture");
    let launch: thala_domain::job::LaunchRecord = serde_json::from_value(json!({
        "format_version":1,"job":job,"claim":"claim-1","stage":"stage-1",
        "persona":"builder","kind":"harness","agent_model":{"harness":"codex","model":"model-x"},
        "shell":"bash","shell_program":"/bin/bash","stage_contract_digest":digest,
        "input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":[],
        "skill_mount":skill_mount,
        "runtime_instance_id":"runtime-1","nonce":"nonce","isolation":"uid_separated",
        "worktree_path":null,"job_home":home,
        "argv":[],"env":{},"uid_gid":[39999,39999],"timeout_secs":60,
        "launch_commit":null,"worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
    }))
    .unwrap();
    fs::write(
        runtime_dir.join("launch.json"),
        serde_json::to_vec(&launch).unwrap(),
    )
    .unwrap();
    (connection, config, job)
}

// F-ISO10（finding #3，真探針＋真 chmod＋harvest 判定）`m5_iso10_self_home_mode_change_during_agent_is_diverged`：
// BeforeAgent 與 AgentExited 皆經真探針二進位（AgentExited 走 harvest 的同一 spec 組建）；agent 期間把自身 HOME
// 由 0700 改成 0755，`job_isolation_verdict` 必須判 Diverged。對照組權限不變 → Clean。非 root 測試以
// drop_privileges=false 執行，故 uid 為測試者本身（自身目錄由測試者擁有，與正式路徑的檢查相同）。
#[test]
fn m5_iso10_self_home_mode_change_during_agent_is_diverged() {
    use thala_domain::ids::JobId;
    use thala_domain::job::JobRef;
    use thala_domain::trial::IsolationVerdict;

    let probe = Path::new(env!("CARGO_BIN_EXE_thala-isolation-probe"));
    for (name, agent_opens_home) in [("iso10-clean", false), ("iso10-open", true)] {
        let s = Scratch::new(name);
        let (connection, config, job) = self_home_fixture(&s.root);
        let home = Path::new(&config.paths.job_home_root).join("job-1@1");

        let before = thala_daemon::isolation_run::run_before_agent_probe_for_test(
            &connection,
            &config,
            &job,
            probe,
        )
        .expect("before-agent row");
        assert!(before.leaked.is_empty(), "{before:?}");
        assert_eq!(before.residue_found, 0, "{before:?}");

        if agent_opens_home {
            chmod(&home, 0o755);
        }
        let after = thala_daemon::isolation_run::run_agent_exited_probe_for_test(
            &connection,
            &config,
            &job,
            probe,
        )
        .expect("agent-exited row");
        assert_eq!(after.attempts, before.attempts, "嘗試數兩次必須相同");
        assert_eq!(
            before.denied,
            after.denied + u32::from(agent_opens_home),
            "自身 HOME 由封閉變開放時 denied 必須減一"
        );

        let verdict = thala_daemon::isolation_run::job_isolation_verdict(&connection, &job);
        let expected = if agent_opens_home {
            IsolationVerdict::Diverged {
                job: JobRef {
                    job: JobId::from("job-1"),
                    attempt: 1,
                },
            }
        } else {
            IsolationVerdict::Clean
        };
        assert_eq!(verdict, expected, "{name}");
    }
}

// F-ISO5（integration boundary，WP8-3b 的 launch 前置接線）：以 `run_before_agent_probe_for_test`
// 注入假探針，經租約 UID 與 peer_targets 組 BeforeAgent spec 並寫入 isolation_probes；補 AgentExited
// 後 `job_isolation_verdict` 判 Leak。與 `isolation_run.rs` 的單元測試分別涵蓋 integration／unit 兩層。
#[test]
fn m5_iso5_before_agent_probe_writes_row_and_leak_marks() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use thala_domain::ids::JobId;
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::JobRef;
    use thala_domain::trial::{IsolationProbeRecord, IsolationVerdict};

    // 另一個測試也會呼叫本函式並同時執行。每次使用不同目錄，避免覆寫執行中的假探針。
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("tmp");
    let tmp = scratch.path().to_path_buf();

    // 假探針：leaked 輸出（非 root 測試環境以 drop_privileges=false 執行）。
    let fake = tmp.join("fake-probe");
    let leaked = r#"{"attempts":2,"denied":1,"leaked":["/peer/secret"],"residue_found":0}"#;
    fs::write(
        &fake,
        format!("#!/bin/sh\ncat >/dev/null; echo '{leaked}'\n"),
    )
    .expect("write");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod");

    let connection = thala_store::connection::open_in_memory().expect("store");
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 2);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                agent_model, shell, stage_contract_digest, input_manifest_digest,
                                input_manifest_json, skill_list_digest, reservation_id,
                                generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0, 3);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                                    processes_cleared_seq, released_seq)
               VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4, 8, NULL);",
        )
        .expect("seed");

    let config = {
        let mut paths = thala_daemon::config::runtime_paths_from(&tmp, &tmp);
        paths.state_dir = tmp.join("state").display().to_string();
        paths.job_home_root = tmp.join("homes").display().to_string();
        paths.worktree_root = tmp.join("worktrees").display().to_string();
        serde_json::from_value::<thala_daemon::config::DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": tmp.join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .expect("config")
    };

    let job = JobRef {
        job: JobId::from("job-1"),
        attempt: 1,
    };

    // pipe fixture 也必須有本 attempt 的可信 launch manifest；不改既有洩漏期望。
    let runtime_dir = Path::new(&config.paths.runtime_root).join("job-job-1@1");
    fs::create_dir_all(&runtime_dir).unwrap();
    let digest = thala_domain::digest::Digest::of(&"fixture");
    let launch: thala_domain::job::LaunchRecord = serde_json::from_value(json!({
        "format_version":1,"job":job,"claim":"claim-1","stage":"stage-1",
        "persona":"builder","kind":"harness","agent_model":{"harness":"codex","model":"model-x"},
        "shell":"bash","shell_program":"/bin/bash","stage_contract_digest":digest,
        "input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":[],
        "skill_mount":Path::new(&config.paths.skill_mount_root).join("job-1@1"),
        "runtime_instance_id":"runtime-1","nonce":"nonce","isolation":"uid_separated",
        "worktree_path":null,"job_home":Path::new(&config.paths.job_home_root).join("job-1@1"),
        "argv":[],"env":{},"uid_gid":[39999,39999],"timeout_secs":60,
        "launch_commit":null,"worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
    }))
    .unwrap();
    fs::write(
        runtime_dir.join("launch.json"),
        serde_json::to_vec(&launch).unwrap(),
    )
    .unwrap();

    // launch 前：BeforeAgent 列（本包的 launch 接線）。
    let before = thala_daemon::isolation_run::run_before_agent_probe_for_test(
        &connection,
        &config,
        &job,
        &fake,
    )
    .expect("before-agent row");
    assert_eq!(before.checkpoint, JobCheckpointKind::BeforeAgent);
    assert_eq!(before.leaked, vec!["/peer/secret".to_string()]);

    // agent 結束後：AgentExited 列（harvest 接線填寫，本測試以同形探針列模擬）。
    thala_store::write::record_isolation_probe(
        &connection,
        &IsolationProbeRecord {
            job: job.clone(),
            checkpoint: JobCheckpointKind::AgentExited,
            uid: 39999,
            attempts: 2,
            denied: 1,
            leaked: vec!["/peer/secret".to_string()],
            residue_found: 0,
        },
    )
    .expect("agent-exited row");

    assert_eq!(
        thala_store::facts::load_isolation_probes(&connection)
            .expect("load")
            .len(),
        2,
        "BeforeAgent 與 AgentExited 各一列"
    );

    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(&connection, &job),
        IsolationVerdict::Leak {
            job,
            paths: vec!["/peer/secret".to_string()]
        },
        "leaked → Leak（suspect/blocked 由 downstream 接線處理）"
    );
}

fn run_iso5_harvest_scenario(
    scenario: &str,
) -> (
    thala_domain::job::JobResult,
    Option<thala_domain::evidence::Evidence>,
    Vec<thala_domain::projection::DoctorEntry>,
    thala_domain::next_step::Derivation,
) {
    run_iso5_harvest_scenario_with(scenario, |_| {})
}

fn run_iso5_harvest_scenario_with(
    scenario: &str,
    after_harvest: impl FnOnce(&common::harvest::CoreHarvestFixture),
) -> (
    thala_domain::job::JobResult,
    Option<thala_domain::evidence::Evidence>,
    Vec<thala_domain::projection::DoctorEntry>,
    thala_domain::next_step::Derivation,
) {
    let mut fixture = common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4(&format!(
        "iso5-{scenario}"
    ));
    fixture.config.deployment = thala_daemon::config::DeploymentKind::Container;

    fixture
        .connection
        .execute(
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq, processes_cleared_seq, released_seq)
             VALUES (?1, 'reviewer', 23001, 23001, ?2, ?3, 1, 1, NULL)",
            rusqlite::params![
                format!("{}:{}", fixture.job.r#ref.job, fixture.job.r#ref.attempt),
                fixture.job.r#ref.job.as_ref(),
                fixture.job.r#ref.attempt
            ],
        )
        .expect("lease");

    match scenario {
        "leak" => {
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::BeforeAgent,
                    uid: 23001,
                    attempts: 2,
                    denied: 1,
                    leaked: vec!["/peer/secret".to_string()],
                    residue_found: 0,
                },
            )
            .unwrap();
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::AgentExited,
                    uid: 23001,
                    attempts: 2,
                    denied: 1,
                    leaked: vec!["/peer/secret".to_string()],
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        "residue" => {
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::BeforeAgent,
                    uid: 23001,
                    attempts: 2,
                    denied: 2,
                    leaked: vec![],
                    residue_found: 2,
                },
            )
            .unwrap();
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::AgentExited,
                    uid: 23001,
                    attempts: 2,
                    denied: 2,
                    leaked: vec![],
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        "missing" => {
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::BeforeAgent,
                    uid: 23001,
                    attempts: 2,
                    denied: 2,
                    leaked: vec![],
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        "diverged" => {
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::BeforeAgent,
                    uid: 23001,
                    attempts: 2,
                    denied: 2,
                    leaked: vec![],
                    residue_found: 0,
                },
            )
            .unwrap();
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::AgentExited,
                    uid: 23001,
                    attempts: 2,
                    denied: 1,
                    leaked: vec![],
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        "clean" => {
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::BeforeAgent,
                    uid: 23001,
                    attempts: 2,
                    denied: 2,
                    leaked: vec![],
                    residue_found: 0,
                },
            )
            .unwrap();
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &thala_domain::trial::IsolationProbeRecord {
                    job: fixture.job.r#ref.clone(),
                    checkpoint: thala_domain::intervention::JobCheckpointKind::AgentExited,
                    uid: 23001,
                    attempts: 2,
                    denied: 2,
                    leaked: vec![],
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        _ => unreachable!(),
    }

    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    fixture.collect_with_real_core();

    after_harvest(&fixture);

    let result = fixture.result();
    let evidence = fixture.evidence();

    // rv5 #5：Core 不讀改寫共用 daemon-doctor.json；doctor 由 daemon 每輪以 store_derived_doctor_entries
    // 從持久事實重建，這裡以新連線回讀同一批事實。
    assert!(
        !Path::new(&fixture.config.paths.state_dir)
            .join("daemon-doctor.json")
            .exists(),
        "[{scenario}] harvest must not touch the shared daemon-doctor.json"
    );
    let reopened =
        thala_store::connection::open_read_only(Path::new(&fixture.config.paths.state_db)).unwrap();
    let doctor_entries = thala_daemon::isolation_run::store_derived_doctor_entries(&reopened);

    let facts =
        thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim).unwrap();
    let git = thala_git::cli::GitCli::open(&fixture.config.repo_dir).unwrap();
    let derivation = thala_domain::next_step::derive_next_step(
        &facts,
        &git,
        &thala_domain::ports::DeterministicFallback,
    );

    (result, evidence, doctor_entries, derivation)
}

fn resolve_iso5_incident(
    fixture: &common::harvest::CoreHarvestFixture,
    incident: &str,
    resolution: &str,
) -> std::process::Output {
    let root = fixture.runtime.root.path();
    let config_path = root.join("iso5-resolution-config.json");
    fs::write(
        &config_path,
        serde_json::to_vec(&fixture.config).expect("serialize isolated config"),
    )
    .expect("write isolated config");
    Command::new(env!("CARGO_BIN_EXE_thala"))
        .env_clear()
        .env("HOME", root)
        .env("THALA_OP_ID", "1700000000000-0")
        .current_dir(root)
        .arg("--config")
        .arg(config_path)
        .args([
            "trial",
            "isolation",
            "resolve",
            "--incident",
            incident,
            "--resolution",
            resolution,
            "--note",
            "owner reviewed the AgentExited isolation incident",
        ])
        .output()
        .expect("run trial isolation resolve")
}

fn iso5_agent_exited_incident(fixture: &common::harvest::CoreHarvestFixture) -> String {
    thala_store::write::record_isolation_incident(
        &fixture.connection,
        &fixture.job.r#ref,
        &fixture.job.claim,
        "agent_exited",
        "leak",
        "AgentExited probe detected peer access",
        1_800_000_001,
    )
    .expect("persist the root daemon's AgentExited incident")
}

// WP8 review6 #4c: a persisted AgentExited Sandbox result stays visible after owner retry;
// the next real Core tick creates the same-stage next attempt without asking ResolveBlocked.
#[test]
fn m5_iso5_agent_exited_retry_dispatches_same_stage_attempt_on_next_core_tick() {
    use thala_domain::job::{FailureClass, JobOutcome};
    use thala_domain::next_step::{Derivation, NextAction, Question};

    let (result, _, _, derivation) = run_iso5_harvest_scenario_with("leak", |fixture| {
        let incident = iso5_agent_exited_incident(fixture);
        let output = resolve_iso5_incident(fixture, &incident, "retry");
        assert_eq!(output.status.code(), Some(0), "{output:?}");

        let facts = thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
            .expect("load retry-resolved facts");
        assert!(facts
            .isolation_retried_attempts
            .contains(&fixture.job.r#ref));
        assert!(
            facts.pending_results.iter().any(|stored| {
                stored.binding.job == fixture.job.r#ref
                    && stored.outcome == JobOutcome::Failed(FailureClass::Sandbox)
            }),
            "the complete failed result must remain in ClaimFacts: {:?}",
            facts.pending_results
        );

        let git = thala_git::cli::GitCli::open(&fixture.config.repo_dir).unwrap();
        let Derivation::Continue(step) = thala_domain::next_step::derive_next_step(
            &facts,
            &git,
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("retry-resolved claim must remain open");
        };
        assert!(
            !step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ResolveBlocked(_))
            )),
            "retry resolution must bypass the M4 ResolveBlocked question: {:?}",
            step.actions()
        );

        let mut core = common::core_loop::spawn_core(
            &fixture.runtime,
            &fixture.config,
            "m5-iso5-retry-next-tick",
        )
        .expect("spawn Core for the next tick");
        core.wait_for_first_tick().expect("complete next Core tick");
        core.request_stop().expect("stop Core after next tick");
        assert!(core.wait().expect("wait for Core").success());

        let after_tick =
            thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
                .expect("load facts after next Core tick");
        assert!(
            after_tick.jobs.iter().any(|job| {
                job.stage == fixture.job.stage && job.r#ref.attempt == fixture.job.r#ref.attempt + 1
            }),
            "next Core tick must persist a new attempt for the same stage: {:?}",
            after_tick.jobs
        );
        let Derivation::Continue(after_step) = thala_domain::next_step::derive_next_step(
            &after_tick,
            &git,
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("claim must remain open after retry dispatch");
        };
        assert!(
            !after_step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ResolveBlocked(_))
            )),
            "next tick must not create an M4 ResolveBlocked question: {:?}",
            after_step.actions()
        );
    });

    assert_eq!(result.outcome, JobOutcome::Failed(FailureClass::Sandbox));
    assert!(matches!(derivation, Derivation::Continue(_)));
}

// The opposite owner decision keeps its established withdrawal semantics and closes the claim.
#[test]
fn m5_iso5_agent_exited_withdraw_closes_claim() {
    let (_, _, _, derivation) = run_iso5_harvest_scenario_with("leak", |fixture| {
        let incident = iso5_agent_exited_incident(fixture);
        let output = resolve_iso5_incident(fixture, &incident, "withdraw");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let closed = thala_store::facts::load_claim_facts(&fixture.connection, &fixture.job.claim)
            .expect("load withdrawn facts");
        assert!(
            closed.claim.closure.is_some(),
            "withdraw must close the claim"
        );
    });
    assert!(matches!(
        derivation,
        thala_domain::next_step::Derivation::Close(_)
    ));
}

// F-ISO5（§12.2 同名測試函式）：
// 驗證四種失敗狀態（Leak、Residue、Missing、Diverged）走實際收取流程：
// 1. outcome 標為 Failed(Sandbox)
// 2. 禁止違規成果繼續成為有效成果（evidence 不被採納）
// 3. daemon 由 store 推導的 doctor 產生 IsolationLeak（Core 不寫 daemon-doctor.json；終態缺列亦然）
// 4. claim 進入 blocked 狀態（JobRecoveryBlocked(Sandbox)）
// 5. Clean 正面對照正常通過
#[test]
fn m5_iso5_leak_marks_job_suspect_and_claim_blocked() {
    use thala_domain::job::{FailureClass, JobOutcome};
    use thala_domain::next_step::{BlockedReason, Derivation, NextAction};
    use thala_domain::projection::DoctorKind;

    m5_iso5_before_agent_probe_writes_row_and_leak_marks();

    for scenario in ["leak", "residue", "missing", "diverged"] {
        let (result, evidence, doctors, derivation) = run_iso5_harvest_scenario(scenario);

        assert_eq!(
            result.outcome,
            JobOutcome::Failed(FailureClass::Sandbox),
            "[{scenario}] 隔離失敗必須使成果為 Failed(Sandbox)"
        );

        assert!(
            evidence.is_none(),
            "[{scenario}] 隔離失敗不得產出有效 evidence"
        );

        assert!(
            doctors.iter().any(|d| d.kind == DoctorKind::IsolationLeak),
            "[{scenario}] 隔離失敗必須在 store 推導的 doctor 產生 IsolationLeak：{doctors:?}"
        );

        let Derivation::Continue(step) = derivation else {
            panic!("[{scenario}] claim 必須維持 open 受阻狀態");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::JobRecoveryBlocked(FailureClass::Sandbox)
                }
            )),
            "[{scenario}] 隔離失敗必須使 claim 進入 Blocked(JobRecoveryBlocked(Sandbox)): {:?}",
            step.actions()
        );
    }

    // 正面對照：Clean 探針走實際收取流程成功產出成果，無 IsolationLeak doctor，claim 不受阻
    {
        let (result, evidence, doctors, derivation) = run_iso5_harvest_scenario("clean");
        assert!(
            matches!(result.outcome, JobOutcome::Completed { .. }),
            "Clean 探針必須正常完成"
        );
        assert!(
            evidence.is_some_and(|e| e.accepted),
            "Clean 探針必須產出有效且被採納的 evidence"
        );
        assert!(
            !doctors.iter().any(|d| d.kind == DoctorKind::IsolationLeak),
            "Clean 探針不得產生 IsolationLeak doctor"
        );
        let Derivation::Continue(step) = derivation else {
            panic!("clean claim 必須維持 open");
        };
        assert!(
            !step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::JobRecoveryBlocked(FailureClass::Sandbox)
                }
            )),
            "Clean 探針不得被 Sandbox 阻塞"
        );
    }
}

// rv5 #5（F-ISO4 的 AgentExited 半邊，真 daemon＋monitor Unix socket）：root daemon 於 tree-exit 寫入的
// `agent_exited`／`probe_rejected` 隔離事故是持久事實。真 daemon 由 store 重建 `ProbeResultRejected`
// （detail＝事故 reason）與事故的 `IsolationLeak`；daemon-doctor.json 被整檔覆寫後週期 doctor 重新發布，
// daemon 重啟後仍在。變異：拒收只寫共用 doctor 檔（下一輪即被覆寫）或 builder 不自 store 推導即紅。
#[test]
fn m5_iso4_agent_exited_rejection_survives_doctor_rewrite_and_daemon_restart() {
    use std::time::Duration;
    use thala_domain::projection::{
        DoctorEntry, DoctorKind, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    };

    let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // 不讓 daemon 啟動這個 attempt；事故沿用 root daemon tree-exit 的 phase／kind／reason 形狀。
    thala_store::write::supersede_ready_job(&connection, &job.r#ref, now).unwrap();
    let reason = "agent-exited 探針失敗：探針輸出被拒收：unknown field `extra`";
    let incident = thala_store::write::record_isolation_incident(
        &connection,
        &job.r#ref,
        &job.claim,
        "agent_exited",
        "probe_rejected",
        reason,
        now,
    )
    .unwrap();
    let doctor_file = Path::new(&config.paths.state_dir).join("daemon-doctor.json");
    let complete = |entries: &[DoctorEntry]| {
        let ours = |kind: DoctorKind, detail: &dyn Fn(&str) -> bool| {
            entries.iter().any(|entry| {
                entry.kind == kind
                    && entry.job.as_ref() == Some(&job.r#ref)
                    && entry.claim.as_ref() == Some(&job.claim)
                    && detail(&entry.detail)
            })
        };
        ours(DoctorKind::ProbeResultRejected, &|detail| detail == reason)
            && ours(DoctorKind::IsolationLeak, &|detail| {
                detail.contains(incident.as_str())
            })
    };
    let file_complete = || {
        fs::read(&doctor_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<DoctorEntry>>(&bytes).ok())
            .is_some_and(|entries| complete(&entries))
    };
    let monitor_complete = || {
        matches!(
            thala_daemon::monitor::client::request(
                &config.paths.monitor_endpoint,
                &MonitorRequest {
                    protocol: MonitorProtocolVersion(3),
                    query: MonitorQuery::Doctor,
                },
            ),
            Ok(MonitorReply::Doctor(view)) if complete(&view.entries)
        )
    };

    for round in ["first start", "restart"] {
        fs::write(&doctor_file, b"[]").unwrap();
        let mut daemon =
            common::daemon::spawn_daemon(&runtime, &config).expect("start real daemon");
        assert!(
            common::poll_until(Duration::from_secs(30), || {
                assert!(
                    daemon.try_wait().unwrap().is_none(),
                    "{round}: daemon exited"
                );
                file_complete() && monitor_complete()
            }),
            "{round}: daemon must rebuild the rejection from the store: {:?}",
            fs::read_to_string(&doctor_file)
        );
        // 整檔覆寫（其他寫入者或舊內容）：週期 doctor 自 store 重新發布同一組條目。
        fs::write(&doctor_file, b"[]").unwrap();
        assert!(
            common::poll_until(Duration::from_secs(30), &file_complete),
            "{round}: periodic doctor must republish after a whole-file overwrite: {:?}",
            fs::read_to_string(&doctor_file)
        );
        assert!(monitor_complete(), "{round}");
        drop(daemon);
    }
}

/// 容器 launch 走到 `spawn_wrapper` 才計數。回傳錯誤，避免真的啟動 agent。
struct StopLineProcessTree {
    spawns: std::sync::atomic::AtomicUsize,
}

impl StopLineProcessTree {
    fn new() -> Self {
        Self {
            spawns: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn spawn_count(&self) -> usize {
        self.spawns.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl thala_daemon::platform::ProcessTreePort for StopLineProcessTree {
    fn spawn_wrapper(
        &self,
        _launch_path: &str,
        _config_path: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Result<std::process::Child, thala_daemon::platform::LaunchError> {
        self.spawns
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(thala_daemon::platform::LaunchError::Spawn(
            "stop-the-line regression: wrapper must not start".into(),
        ))
    }

    fn probe(
        &self,
        _runtime: &thala_domain::job::RuntimeRecord,
    ) -> thala_domain::job::ProcessFacts {
        thala_domain::job::ProcessFacts {
            readable: false,
            leader_present: false,
            leader_start_time_matches: None,
            nonce_matches: None,
            tree_member_count: None,
        }
    }

    fn nonce_process_exists(
        &self,
        _nonce: &str,
        _launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        None
    }

    fn kill_tree(
        &self,
        _runtime: &thala_domain::job::RuntimeRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        Ok(())
    }

    fn kill_by_nonce(
        &self,
        _launch: &thala_domain::job::LaunchRecord,
        _grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        Ok(())
    }
}

/// §9.1(6) 啟動邊界：BeforeAgent 回報洩漏時不得呼叫 `spawn_wrapper`。
/// 容器 launch 的目錄 chown 需要 root；一般 gate 不跑這支，由 WP18 的 root 步驟執行。
#[test]
#[ignore = "WP18：需 root 才能走容器 launch 的 chown，驗證探針洩漏時 wrapper 絕未啟動"]
fn m5_iso5_before_agent_leak_never_spawns_wrapper() {
    use std::collections::BTreeMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobState, UidPoolKind};
    use thala_domain::projection::DoctorKind;

    assert!(
        thala_daemon::platform::unix::is_root(),
        "run through CI root-mode step"
    );
    let (runtime, mut config, connection, job) = common::launch_recovery::ready_launch_fixture();
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    config.same_uid_execution_enabled = false;
    config.paths.attempt_objects_root = runtime
        .root
        .path()
        .join("attempt-objects")
        .to_string_lossy()
        .into_owned();
    config
        .uid_pools
        .insert(UidPoolKind::Builder, vec![(39_999, 39_999)]);
    let probe = runtime.root.path().join("leak-probe");
    fs::write(
        &probe,
        "#!/bin/sh\ncat >/dev/null\necho '{\"attempts\":1,\"denied\":0,\"leaked\":[\"/peer/secret\"],\"residue_found\":0}'\n",
    )
    .unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
    let _override = thala_daemon::isolation_run::override_probe_binary_for_test(Some(probe));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fake-codex".into()),
        available_models: vec![job.agent_model.model.clone()],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: now.saturating_sub(60),
        login_failure_valid_until_unix: None,
    };
    let tree = StopLineProcessTree::new();
    let mut doctor = Vec::new();
    let mut wrappers = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-iso5-stop",
        Some(JobIsolation::UidSeparated),
        &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
        &mut doctor,
        &mut wrappers,
        &tree,
    )
    .unwrap();
    assert_eq!(
        tree.spawn_count(),
        0,
        "探針洩漏不得呼叫 spawn_wrapper：{doctor:?}"
    );
    assert!(wrappers.is_empty(), "{doctor:?}");
    // ISO-7：持久狀態是隔離事故列（launch 不寫 daemon-doctor.json）；doctor 每輪由 store 重建。
    let incidents = thala_store::facts::load_isolation_incidents(&connection).unwrap();
    assert!(
        incidents.len() == 1
            && incidents[0].1 == job.r#ref
            && (incidents[0].3.as_str(), incidents[0].4.as_str()) == ("before_agent", "leak"),
        "探針洩漏必須先寫隔離事故：{incidents:?} {doctor:?}"
    );
    assert!(
        thala_daemon::isolation_run::store_derived_doctor_entries(&connection)
            .iter()
            .any(|entry| {
                entry.kind == DoctorKind::IsolationLeak && entry.job.as_ref() == Some(&job.r#ref)
            }),
        "doctor 必須由 store 的事故重建 IsolationLeak：{doctor:?}"
    );
    let pending: bool = connection
        .query_row(
            "SELECT launch_pending_seq IS NOT NULL FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!pending, "launch 中登記必須清除");
    assert!(
        thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .iter()
            .any(|lease| lease.job == job.r#ref && lease.uid == 39_999),
        "事故清理前 UID lease 保持持有"
    );
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let blocked = match thala_domain::next_step::derive_next_step(
        &facts,
        &thala_testkit::builders::facts_git_for_test(&facts),
        &thala_domain::ports::DeterministicFallback,
    ) {
        thala_domain::next_step::Derivation::Continue(step) => {
            step.actions().iter().any(|action| {
                matches!(
                    action,
                    thala_domain::next_step::NextAction::Blocked {
                        reason: thala_domain::next_step::BlockedReason::IsolationIncident { .. },
                    }
                )
            })
        }
        thala_domain::next_step::Derivation::Close(_) => false,
    };
    assert!(blocked, "claim 必須 Blocked(IsolationIncident)");
    let probes = thala_store::facts::load_isolation_probes(&connection).unwrap();
    assert!(
        probes
            .iter()
            .any(|probe| probe.leaked.iter().any(|path| path == "/peer/secret")),
        "成功回報的洩漏列必須留下：{probes:?} {doctor:?}"
    );
    let jobs = thala_store::facts::load_jobs(&connection, &job.claim).unwrap();
    let state = &jobs
        .iter()
        .find(|candidate| candidate.r#ref == job.r#ref)
        .expect("job")
        .state;
    assert!(
        matches!(state, JobState::Ready),
        "拒絕 spawn 後 job 不得進入 launched：{state:?}"
    );
    // 全域停派：下一輪不 launch 任何 job。
    let mut doctor = Vec::new();
    thala_daemon::launch::launch_ready_jobs(
        &config,
        &connection,
        "ri-iso5-stop",
        Some(JobIsolation::UidSeparated),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &tree,
    )
    .unwrap();
    assert_eq!(tree.spawn_count(), 0, "事故未裁決時全域停派：{doctor:?}");
}

/// 第四次審查 #1c：容器 `UidSeparated` 下 Core 以非 root 執行，讀不到 0700 job HOME 與 0600 worktree 檔。
/// 探針由 root daemon 在程序樹結束點（`uid_lease::tick`）以租約 UID 執行並寫 `AgentExited` 列；
/// Core 只讀 store 判定，故 harvest 必須判 Clean，job 不得被判 `Failed(Sandbox)`。
/// 需要 root、CI Core persona UID 23003 與容器內固定路徑的正式探針，由 WP18 的 root 步驟執行。
#[test]
#[ignore = "WP18：需 root、Core persona UID 23003 與 /opt/thala/bin/thala-isolation-probe"]
fn m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon() {
    use std::os::unix::fs::MetadataExt;
    use thala_daemon::platform::unix::{is_root, set_owner};
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::{JobOutcome, LaunchRecord};
    use thala_domain::projection::DoctorKind;
    use thala_domain::trial::IsolationProbeRecord;

    assert!(is_root(), "必須由 CI root 步驟執行（需 chown 與 setuid）");
    assert!(
        Path::new("/opt/thala/bin/thala-isolation-probe").is_file(),
        "正式探針路徑不存在：此 fixture 只能在容器內執行"
    );
    let (core_uid, core_gid) = (common::TEST_CORE_UID, common::TEST_CORE_GID);
    let lease_uid = common::TEST_JOB_UID;

    let mut fixture =
        common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4_root_store("iso-root-core");
    fixture.config.deployment = thala_daemon::config::DeploymentKind::Container;
    let job = fixture.job.r#ref.clone();
    fixture
    .connection
    .execute(
        "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq, processes_cleared_seq, released_seq)
         VALUES (?1, 'reviewer', ?2, ?2, ?3, ?4, 1, NULL, NULL)",
        rusqlite::params![
            format!("{}:{}", job.job, job.attempt),
            lease_uid,
            job.job.as_ref(),
            job.attempt
        ],
    )
    .expect("lease");

    // job HOME 0700 屬租約 UID；agent 在其中建 0600 檔與 0700 子目錄。
    let root = fixture.runtime.root.path().to_path_buf();
    let home = root.join("job-home");
    // 不重用 TestRuntime 的全域 skills_root：root-mode 下它由 Core UID 持有且為 0750，
    // agent 的租約 UID 無法穿越。此路徑只代表本 fixture 中 agent 可讀的 skills 目錄。
    let skills = root.join("agent-skills");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(&skills).unwrap();
    fs::write(home.join(".gitconfig"), b"[user]\n").unwrap();
    for path in [&home, &home.join(".gitconfig"), &skills] {
        set_owner(path, lease_uid, lease_uid).unwrap();
    }
    chmod(&home, 0o700);
    chmod(&home.join(".gitconfig"), 0o600);
    chmod(&skills, 0o700);
    // 租約 UID 必須能穿越暫存根，否則探針在 root 視角之外讀不到自己的 HOME。
    chmod(&root, 0o755);
    let runtime_dir = Path::new(&fixture.config.paths.runtime_root)
        .join(format!("job-{}@{}", job.job, job.attempt));
    let launch_path = runtime_dir.join("launch.json");
    let mut launch: LaunchRecord =
        serde_json::from_slice(&fs::read(&launch_path).unwrap()).expect("fixture launch manifest");
    assert_eq!(Path::new(&launch.job_home), home);
    // AgentExited derives both inspected directories from launch.json. Point the skill mount at
    // the isolated directory prepared for this root fixture, not TestRuntime's Core-owned path.
    launch.skill_mount = skills.to_string_lossy().into_owned();
    thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch).unwrap();
    assert_eq!(Path::new(&launch.skill_mount), skills);
    fs::write(
        runtime_dir.join("isolation-probe-input.json"),
        br#"{"peers":[],"self_dirs":[]}"#,
    )
    .unwrap();

    // BeforeAgent：與 launch 前置相同，以租約 UID 執行探針後寫列。
    let self_dirs = json!([
        {"path": home, "expected_names": [".gitconfig"]},
        {"path": skills, "expected_names": []},
    ]);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_thala-isolation-probe"));
    cmd.env_clear()
        .env("HOME", &home)
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    thala_daemon::platform::unix::apply_container_job_credentials(&mut cmd, lease_uid, lease_uid);
    let command = format!(
        "program={:?} args={:?} uid={} gid={}",
        cmd.get_program(),
        cmd.get_args().collect::<Vec<_>>(),
        lease_uid,
        lease_uid
    );
    let path_details = [&root, &home, &home.join(".gitconfig"), &skills]
        .iter()
        .map(|path| match fs::symlink_metadata(path) {
            Ok(metadata) => format!(
                "{path:?}: uid={} gid={} mode={:#o}",
                metadata.uid(),
                metadata.gid(),
                metadata.mode() & 0o7777
            ),
            Err(error) => format!("{path:?}: metadata error: {error}"),
        })
        .collect::<Vec<_>>()
        .join("; ");
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn probe");
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        json!({"peers": [], "self_dirs": self_dirs})
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "probe failed: {command}; paths: {path_details}; status={:?}; stdout={:?}; stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let before: Value = serde_json::from_slice(&output.stdout).unwrap();
    thala_store::write::record_isolation_probe(
        &fixture.connection,
        &IsolationProbeRecord {
            job: job.clone(),
            checkpoint: JobCheckpointKind::BeforeAgent,
            uid: lease_uid,
            attempts: before["attempts"].as_u64().unwrap() as u32,
            denied: before["denied"].as_u64().unwrap() as u32,
            leaked: Vec::new(),
            residue_found: before["residue_found"].as_u64().unwrap() as u32,
        },
    )
    .unwrap();
    assert_eq!(before["residue_found"], 0, "{before}");

    // agent 期間：租約 UID 建 0600 檔與 0700 子目錄。
    let agent_file = home.join("agent-output.txt");
    let agent_dir = home.join("agent-cache");
    fs::write(&agent_file, b"agent output").unwrap();
    fs::create_dir(&agent_dir).unwrap();
    for path in [&agent_file, &agent_dir] {
        set_owner(path, lease_uid, lease_uid).unwrap();
    }
    chmod(&agent_file, 0o600);
    chmod(&agent_dir, 0o700);

    // 程序樹結束後由 root daemon 的正式路徑寫 AgentExited，再清除 processes_cleared。
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    thala_daemon::uid_lease::tick(&fixture.connection, &fixture.config).unwrap();
    let probes = thala_store::facts::load_isolation_probes(&fixture.connection).unwrap();
    let exited: Vec<_> = probes
        .iter()
        .filter(|probe| probe.job == job && probe.checkpoint == JobCheckpointKind::AgentExited)
        .collect();
    assert_eq!(
        exited.len(),
        1,
        "root daemon 必須寫一列 AgentExited：{probes:?}"
    );
    assert_eq!(exited[0].uid, lease_uid);
    assert_eq!(
        exited[0].attempts,
        before["attempts"].as_u64().unwrap() as u32,
        "AgentExited attempts 必須與 BeforeAgent 相同"
    );
    assert_eq!(
        exited[0].denied,
        before["denied"].as_u64().unwrap() as u32,
        "AgentExited denied 必須與 BeforeAgent 相同"
    );
    assert!(exited[0].leaked.is_empty(), "{:?}", exited[0]);
    assert_eq!(exited[0].residue_found, 0, "agent 自己的輸出不得算殘留");

    // 把其餘 fixture 樹交給 Core UID；job HOME 維持租約 UID 的 0700。
    fn chown_except(path: &Path, skip: &Path, uid: u32, gid: u32) {
        if path == skip {
            return;
        }
        let meta = fs::symlink_metadata(path).unwrap();
        if meta.file_type().is_symlink() {
            return;
        }
        set_owner(path, uid, gid).unwrap();
        if meta.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                chown_except(&entry.unwrap().path(), skip, uid, gid);
            }
        }
    }
    chown_except(&root, &home, core_uid, core_gid);
    for path in [&home, &agent_file, &agent_dir] {
        assert!(
            !common::access_as_uid(path, "-r", core_uid, core_gid),
            "前提：非 root Core 不得讀取 {path:?}"
        );
    }

    let stderr = fixture.collect_with_real_core_as(Some((core_uid, core_gid)));

    let result = fixture.result();
    assert!(
        matches!(result.outcome, JobOutcome::Completed { .. }),
        "非 root Core 讀 daemon 寫的列後必須判 Clean，不得 Failed(Sandbox)：{:?}\n{stderr}",
        result.outcome
    );
    assert!(fixture.evidence().is_some_and(|e| e.accepted), "{stderr}");
    // rv5 #5：doctor 由 store 推導（Core 不寫 daemon-doctor.json）；兩列一致且已終態不得判缺列。
    let reopened =
        thala_store::connection::open_read_only(Path::new(&fixture.config.paths.state_db)).unwrap();
    let doctors = thala_daemon::isolation_run::store_derived_doctor_entries(&reopened);
    assert!(
        !doctors.iter().any(|d| d.kind == DoctorKind::IsolationLeak),
        "{doctors:?}"
    );
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

// WP8-1 補充：錯誤輸入以退出碼 2 結束，stdout 必須為空（規格 §9.1 第 2 點）。
#[test]
fn m5_wp8_probe_rejects_malformed_input_with_exit2_and_empty_stdout() {
    let s = Scratch::new("malformed");
    let home = s.dir("probe-home");
    for bad in [
        "not json".to_string(),
        r#"{"peers":[],"self_dirs":[],"extra":1}"#.to_string(),
        r#"{"peers":[{"path":"relative/x","exists_in_root_view":true,"surface":"worktree"}],"self_dirs":[]}"#.to_string(),
        r#"{"peers":[{"path":"/x","exists_in_root_view":true,"surface":"nowhere"}],"self_dirs":[]}"#.to_string(),
    ] {
        let run = run_probe(&bad, &home, &home);
        assert_eq!(run.code, Some(2), "輸入 {bad:?} 應退出碼 2");
        assert!(run.stdout.is_empty(), "輸入 {bad:?} 不得有 stdout");
    }
}

// ---- WP8-4（§6.6 第 6 點、§13.4 worktree 摘要掛點）：F-WSD1 ----
// 三個檢查點（BeforeAgent、AgentExited、BeforeHarvest）以真 git 暫存 repo 記錄；AgentExited 與
// BeforeHarvest 不同或缺任一 → WorktreeChanged 並自動寫 BreakGlass(DirectWorkspace) 介入列。

const WSD1_CLAIM: &str = "claim-1";

fn wsd1_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=thala-test",
            "-c",
            "user.email=thala-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

/// 建立真 git 暫存 repo（worktree）與已 seed 的 store（claim-1、job-1 attempt 1）。
fn wsd1_setup(name: &str) -> (Scratch, PathBuf, PathBuf, rusqlite::Connection) {
    let scratch = Scratch::new(name);
    let worktree = scratch.dir("worktree");
    // daemon 私有 state 目錄（worktree 暫存 index 的根）；不在 worktree 內。
    let scratch_root = scratch.dir("state");
    wsd1_git(&worktree, &["init", "--quiet"]);
    fs::write(worktree.join("tracked.txt"), "base\n").expect("write");
    wsd1_git(&worktree, &["add", "--all"]);
    wsd1_git(&worktree, &["commit", "--quiet", "-m", "base"]);

    let connection = thala_store::connection::open_in_memory().expect("store");
    connection
        .execute_batch(&format!(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{{}}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{{}}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('{WSD1_CLAIM}', '{WSD1_CLAIM}', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 2);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                agent_model, shell, stage_contract_digest, input_manifest_digest,
                                input_manifest_json, skill_list_digest, reservation_id,
                                generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-1', 1, '{WSD1_CLAIM}', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-1', 0, 'launched', 1, 0, 3);"
        ))
        .expect("seed");
    (scratch, worktree, scratch_root, connection)
}

fn wsd1_job() -> thala_domain::job::JobRef {
    thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from("job-1"),
        attempt: 1,
    }
}

fn wsd1_claim() -> thala_domain::ids::ClaimId {
    thala_domain::ids::ClaimId::from(WSD1_CLAIM)
}

/// (kind, source, actions_json, claim_id, detection_key)
type Wsd1InterventionRow = (String, String, String, Option<String>, Option<String>);

fn wsd1_interventions(connection: &rusqlite::Connection) -> Vec<Wsd1InterventionRow> {
    let mut statement = connection
        .prepare("SELECT kind, source, actions_json, claim_id, detection_key FROM interventions ORDER BY intervention_id")
        .expect("prepare");
    statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .expect("query")
        .map(|row| row.expect("row"))
        .collect()
}

// F-WSD1：透過真的 Core harvest 與 SQLite 回讀驗證處置，不只驗摘要 helper。
// 工作樹由測試 UID 擁有，故不需 root；不代表 WP18 的容器／root 驗收。
#[test]
fn m5_wsd1_harvest_marks_changed_reviewer_suspect_and_blocks_claim() {
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::{FailureClass, JobOutcome, LaunchRecord};
    use thala_domain::next_step::{BlockedReason, Derivation, NextAction};
    use thala_domain::projection::{DoctorEntry, DoctorKind};

    for scenario in ["changed", "missing", "clean"] {
        let fixture = common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4(&format!(
            "wsd1-{scenario}"
        ));
        let worktree = &fixture.runtime.repo_dir;
        let state = Path::new(&fixture.config.paths.state_dir);
        let launch_path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!(
                "job-{}@{}",
                fixture.job.r#ref.job, fixture.job.r#ref.attempt
            ))
            .join("launch.json");
        let mut launch: LaunchRecord = thala_daemon::envelope_io::read_json(&launch_path).unwrap();
        launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
        thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch).unwrap();
        fixture.update_terminal(|terminal| {
            terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
                head_branch: None,
                head_commit: launch.launch_commit.clone(),
                head_descends_from_launch: true,
                registered_branch: None,
                worktrees_after: Default::default(),
                seed_digests_after: launch.seed_digests.clone(),
            });
        });
        thala_daemon::worktree_digest::record_checkpoint(
            &fixture.connection,
            &fixture.job.r#ref,
            JobCheckpointKind::AgentExited,
            worktree,
            state,
            200,
        )
        .unwrap();
        let git = thala_git::cli::GitCli::open(worktree).unwrap();
        match scenario {
            "changed" => fs::write(worktree.join("after-agent.txt"), "outside change\n").unwrap(),
            // 只令 launch 路徑不可讀，Core 仍可開啟受管 repo。
            "missing" => {
                launch.worktree_path = Some(
                    worktree
                        .join("missing-worktree")
                        .to_string_lossy()
                        .into_owned(),
                );
                thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch).unwrap();
            }
            "clean" => {}
            _ => unreachable!(),
        }
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        fixture.collect_with_real_core();

        // 新連線回讀持久化結果；suspect 沿用既有 Sandbox recovery 契約。
        let reopened =
            thala_store::connection::open_read_only(Path::new(&fixture.config.paths.state_db))
                .unwrap();
        let facts = thala_store::facts::load_claim_facts(&reopened, &fixture.job.claim).unwrap();
        let result = facts
            .pending_results
            .iter()
            .find(|result| result.binding.job == fixture.job.r#ref)
            .unwrap();
        if scenario == "clean" {
            assert!(matches!(result.outcome, JobOutcome::Completed { .. }));
            assert!(fixture.evidence().is_some_and(|evidence| evidence.accepted));
            assert!(wsd1_interventions(&reopened).is_empty());
            continue;
        }
        assert_eq!(
            result.outcome,
            JobOutcome::Failed(FailureClass::Sandbox),
            "{scenario}"
        );
        assert!(
            fixture.evidence().is_none(),
            "{scenario}: suspect evidence must not be adopted"
        );
        let quality_rows: i64 = reopened
            .query_row("SELECT count(*) FROM review_quality", [], |row| row.get(0))
            .unwrap();
        assert_eq!(quality_rows, 0, "suspect reviewer must not produce quality");
        let interventions = wsd1_interventions(&reopened);
        assert_eq!(interventions.len(), 1, "{scenario}: one durable BreakGlass");
        assert_eq!(interventions[0].0, "break_glass");
        assert_eq!(interventions[0].2, "[\"direct_workspace\"]");
        assert_eq!(
            interventions[0].3.as_deref(),
            Some(fixture.job.claim.as_ref())
        );
        let doctors: Vec<DoctorEntry> =
            thala_daemon::isolation_run::store_derived_doctor_entries(&reopened);
        assert!(
            !state.join("daemon-doctor.json").exists(),
            "{scenario}: harvest must not touch the shared daemon-doctor.json"
        );
        assert_eq!(
            doctors
                .iter()
                .filter(
                    |entry| entry.kind == DoctorKind::WorktreeChangedBeforeHarvest
                        && entry.job.as_ref() == Some(&fixture.job.r#ref)
                        && entry.claim.as_ref() == Some(&fixture.job.claim)
                )
                .count(),
            1,
            "{scenario}"
        );
        let Derivation::Continue(step) = thala_domain::next_step::derive_next_step(
            &facts,
            &git,
            &thala_domain::ports::DeterministicFallback,
        ) else {
            panic!("suspect claim must remain open");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::JobRecoveryBlocked(FailureClass::Sandbox)
                }
            )),
            "{scenario}: {:?}",
            step.actions()
        );
    }
}

/// 第四次審查 #2c：經真的 Core `harvest_job` 的容器路徑端到端（Core 只讀 root daemon 寫入的列）。
/// (i) AgentExited 摘要後、BeforeHarvest 前改 worktree → WorktreeChanged（Failed(Sandbox)＋BreakGlass）；
/// (ii) agent 新建 0600 檔、之後未改 → Clean，不寫 BreakGlass(DirectWorkspace)。
/// 此處以測試 UID 同時扮演 root daemon 與 Core（不需 root）；非 root Core 讀不到 0600 檔的真實隔離留 WP18。
#[test]
fn m5_wsd1_container_harvest_reads_stored_digests_changed_and_0600_clean() {
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::{FailureClass, JobOutcome, LaunchRecord};
    use thala_domain::trial::IsolationProbeRecord;

    for scenario in ["changed", "clean_0600", "stale_answer_then_changed"] {
        let mut fixture = common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4(
            &format!("wsd1-container-{scenario}"),
        );
        fixture.config.deployment = thala_daemon::config::DeploymentKind::Container;
        let job = fixture.job.r#ref.clone();
        // root daemon 只接受 <worktree_root>/<claim>/<job>/<attempt> 形狀的登記 worktree：複製 fixture repo 到該處並登記。
        let worktree = Path::new(&fixture.config.paths.worktree_root)
            .join(fixture.job.claim.as_ref())
            .join(job.job.as_ref())
            .join(job.attempt.to_string());
        fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        let copied = std::process::Command::new("cp")
            .arg("-a")
            .arg(&fixture.runtime.repo_dir)
            .arg(&worktree)
            .status()
            .unwrap();
        assert!(copied.success());
        fixture
            .connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, 5)",
                rusqlite::params![
                    format!("{}@{}", job.job, job.attempt),
                    job.job.as_ref(),
                    job.attempt,
                    fixture.job.claim.as_ref(),
                    worktree.to_str().unwrap()
                ],
            )
            .unwrap();
        thala_store::write::witness_bump(&fixture.connection, "worktrees", 1).unwrap();
        let state = PathBuf::from(&fixture.config.paths.state_dir);
        let launch_path = Path::new(&fixture.config.paths.runtime_root)
            .join(format!("job-{}@{}", job.job, job.attempt))
            .join("launch.json");
        let mut launch: LaunchRecord = thala_daemon::envelope_io::read_json(&launch_path).unwrap();
        launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
        thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch).unwrap();
        fixture.update_terminal(|terminal| {
            terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
                head_branch: None,
                head_commit: launch.launch_commit.clone(),
                head_descends_from_launch: true,
                registered_branch: None,
                worktrees_after: Default::default(),
                seed_digests_after: launch.seed_digests.clone(),
            });
        });
        fixture
            .connection
            .execute(
                "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq, processes_cleared_seq, released_seq)
                 VALUES (?1, 'reviewer', ?2, ?2, ?3, ?4, 1, NULL, NULL)",
                rusqlite::params![
                    format!("{}:{}", job.job, job.attempt),
                    common::TEST_JOB_UID,
                    job.job.as_ref(),
                    job.attempt
                ],
            )
            .expect("lease");
        // 測試設置以裸 SQL 建租約；補上 witness 計數，否則後續 store 寫入（mark_uid_processes_cleared）
        // 會讓 WP5 witness 判 uid_leases 計數不符並記 BreakGlass(DirectDb)。
        thala_store::write::witness_bump(&fixture.connection, "uid_leases", 1).unwrap();
        // root daemon 寫入的 BeforeAgent／AgentExited 探針列（皆無洩漏、無殘留）。
        for checkpoint in [
            JobCheckpointKind::BeforeAgent,
            JobCheckpointKind::AgentExited,
        ] {
            thala_store::write::record_isolation_probe(
                &fixture.connection,
                &IsolationProbeRecord {
                    job: job.clone(),
                    checkpoint,
                    uid: common::TEST_JOB_UID,
                    attempts: 0,
                    denied: 0,
                    leaked: Vec::new(),
                    residue_found: 0,
                },
            )
            .unwrap();
        }
        // agent 期間新建 0600 檔，之後不再動。
        let secret = worktree.join("agent-secret.txt");
        fs::write(&secret, "agent output\n").unwrap();
        chmod(&secret, 0o600);
        thala_daemon::worktree_digest::record_checkpoint(
            &fixture.connection,
            &job,
            JobCheckpointKind::AgentExited,
            &worktree,
            &state,
            200,
        )
        .unwrap();
        if scenario == "stale_answer_then_changed" {
            // rv5 #2 的反例：摘要已答覆（與 AgentExited 相同）但 Core 還沒採用，之後 root 才改檔。
            // 沿用該答覆會讓 Core 放行；Core 必須作廢它並要求重算 → Failed(Sandbox)。
            let exited = thala_store::facts::load_worktree_digests(&fixture.connection, Some(&job))
                .unwrap()
                .into_iter()
                .find(|row| row.checkpoint == JobCheckpointKind::AgentExited)
                .unwrap();
            let seq =
                thala_store::write::request_harvest_digest(&fixture.connection, &job, 250).unwrap();
            assert!(thala_store::write::answer_harvest_digest(
                &fixture.connection,
                &job,
                seq,
                Ok((&exited.head_commit, &exited.tree_digest)),
                260
            )
            .unwrap());
        }
        if scenario != "clean_0600" {
            fs::write(worktree.join("after-agent.txt"), "outside change\n").unwrap();
        }
        common::wp10_harvest::confirm_synthetic_exit(&fixture);
        thala_store::write::mark_uid_processes_cleared(&fixture.connection, &job).unwrap();
        // 容器路徑 Core 不得自己寫摘要列：BeforeHarvest 由 root daemon（測試替身執行緒）依 Core 的請求重算後答覆。
        let stderr = fixture.collect_with_real_core_capturing_stderr();

        let reopened =
            thala_store::connection::open_read_only(Path::new(&fixture.config.paths.state_db))
                .unwrap();
        let rows = thala_store::facts::load_worktree_digests(&reopened, Some(&job)).unwrap();
        assert_eq!(rows.len(), 2, "{scenario}: Core 不得補寫摘要列\n{stderr}");
        assert!(
            thala_store::facts::latest_harvest_digest_request(&reopened, &job)
                .unwrap()
                .is_some_and(|seq| {
                    thala_store::facts::harvest_digest_consumed(&reopened, &job, seq).unwrap()
                }),
            "{scenario}: Core 採用答覆後須標記已採用\n{stderr}"
        );
        let result = fixture.result();
        let interventions = wsd1_interventions(&reopened);
        if scenario == "clean_0600" {
            assert!(
                matches!(result.outcome, JobOutcome::Completed { .. }),
                "{:?}\n{stderr}",
                result.outcome
            );
            assert!(fixture.evidence().is_some_and(|e| e.accepted), "{stderr}");
            assert!(
                interventions.is_empty(),
                "0600 檔未改不得寫 BreakGlass(DirectWorkspace)：{interventions:?}"
            );
        } else {
            assert_eq!(result.outcome, JobOutcome::Failed(FailureClass::Sandbox));
            assert!(fixture.evidence().is_none(), "{stderr}");
            assert_eq!(interventions.len(), 1, "{interventions:?}");
            assert_eq!(interventions[0].0, "break_glass");
            assert_eq!(interventions[0].2, "[\"direct_workspace\"]");
        }
    }
}

#[test]
fn m5_wsd1_harvest_does_not_retain_changed_builder_output() {
    use thala_domain::candidate::CandidateOrigin;
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::{FailureClass, JobOutcome, LaunchRecord};

    for changed in [true, false] {
        let (runtime, config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
        let scenario_path = config.inherited_env.get("THALA_FAKE_SCENARIO").unwrap();
        let mut scenario: Value =
            serde_json::from_slice(&fs::read(scenario_path).unwrap()).unwrap();
        scenario["model"] = json!(job.agent_model.model);
        scenario["write_file"] = json!("agent-output.txt");
        scenario["write_content"] = json!("agent output\n");
        scenario["git_actions"] = json!([
            ["add", "agent-output.txt"],
            ["commit", "--quiet", "-m", "agent output"]
        ]);
        fs::write(scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        let instance = thala_store::facts::load_runtime_instance(&connection)
            .unwrap()
            .unwrap();
        let mut wrappers = common::core_loop::launch_fake_ready_job(
            &config,
            &connection,
            &instance.runtime_instance_id,
            &job,
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1);
        assert!(wrappers.remove(0).wait().unwrap().success());
        let launch: LaunchRecord = thala_daemon::envelope_io::read_json(
            Path::new(&config.paths.runtime_root)
                .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
                .join("launch.json"),
        )
        .unwrap();
        let worktree = Path::new(launch.worktree_path.as_ref().unwrap());
        thala_store::write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            &instance.runtime_instance_id,
            "tree_exited",
        )
        .unwrap();
        thala_daemon::worktree_digest::record_checkpoint(
            &connection,
            &job.r#ref,
            JobCheckpointKind::AgentExited,
            worktree,
            Path::new(&config.paths.state_dir),
            200,
        )
        .unwrap();
        if changed {
            fs::write(worktree.join("after-agent.txt"), "outside change\n").unwrap();
        }
        common::worktree_cleanup::harvest_with_core_at_cut(
            &runtime,
            &config,
            &connection,
            &job.r#ref,
            &instance.runtime_instance_id,
        )
        .unwrap();
        let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
        let result = facts
            .pending_results
            .iter()
            .find(|result| result.binding.job == job.r#ref)
            .unwrap();
        let retained = facts.candidates.iter().any(|candidate| matches!(
            &candidate.lineage.origin, CandidateOrigin::JobOutput(origin) if origin == &job.r#ref
        ));
        if changed {
            assert_eq!(result.outcome, JobOutcome::Failed(FailureClass::Sandbox));
            assert!(
                !retained,
                "suspect builder must not produce an accepted candidate"
            );
            let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
            assert!(
                git.local_branches(&format!("thala/{}/{}/", job.claim, job.stage))
                    .unwrap()
                    .is_empty(),
                "suspect builder must not advance its branch ref"
            );
        } else {
            assert!(
                matches!(result.outcome, JobOutcome::Completed { .. }),
                "{result:?}"
            );
            assert!(retained, "clean builder output must still be retained");
        }
    }
}

#[test]
fn m5_wsd1_worktree_changed_between_agent_exit_and_harvest_detected() {
    use thala_domain::intervention::{JobCheckpointKind, WitnessVerdict};

    let (_scratch, worktree, scratch_root, connection) = wsd1_setup("wsd1-changed");
    let job = wsd1_job();
    let claim = wsd1_claim();

    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::BeforeAgent,
        &worktree,
        &scratch_root,
        100,
    )
    .expect("before-agent digest");
    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::AgentExited,
        &worktree,
        &scratch_root,
        200,
    )
    .expect("agent-exited digest");
    // agent 結束後、harvest 讀取前：root 視角在 worktree 新增一檔（X3 workspace 面）。
    fs::write(worktree.join("injected.txt"), "tampered\n").expect("tamper");

    let expected = vec![WitnessVerdict::WorktreeChanged {
        job: job.clone(),
        from: JobCheckpointKind::AgentExited,
        to: JobCheckpointKind::BeforeHarvest,
    }];
    let verdicts = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        300,
    )
    .expect("before-harvest");
    assert_eq!(
        verdicts, expected,
        "AgentExited 與 BeforeHarvest 不同 → WorktreeChanged"
    );

    let digests = thala_store::facts::load_worktree_digests(&connection, Some(&job)).expect("load");
    assert_eq!(digests.len(), 3, "三個檢查點各寫一列");
    let checkpoints: Vec<_> = digests.iter().map(|row| row.checkpoint).collect();
    assert_eq!(
        checkpoints,
        vec![
            JobCheckpointKind::BeforeAgent,
            JobCheckpointKind::AgentExited,
            JobCheckpointKind::BeforeHarvest
        ]
    );

    let rows = wsd1_interventions(&connection);
    assert_eq!(rows.len(), 1, "自動寫一列 BreakGlass(DirectWorkspace)");
    assert_eq!(rows[0].0, "break_glass");
    assert_eq!(rows[0].1, "detected_by_witness");
    assert_eq!(rows[0].2, r#"["direct_workspace"]"#);
    assert_eq!(rows[0].3.as_deref(), Some(WSD1_CLAIM));
    assert_eq!(rows[0].4.as_deref(), Some("worktree:job-1:1"));

    // 同一偵測重掃（detection_key 相同）不重寫列。
    let again = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        400,
    )
    .expect("rescan");
    assert_eq!(again, expected);
    assert_eq!(
        wsd1_interventions(&connection).len(),
        1,
        "detection_key 去重"
    );
}

#[test]
fn m5_wsd1_missing_before_harvest_row_is_worktree_changed() {
    use thala_domain::intervention::{JobCheckpointKind, WitnessVerdict};

    let (_scratch, worktree, scratch_root, connection) = wsd1_setup("wsd1-missing");
    let job = wsd1_job();
    let claim = wsd1_claim();

    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::AgentExited,
        &worktree,
        &scratch_root,
        200,
    )
    .expect("agent-exited digest");
    // worktree 已不存在：BeforeHarvest 無法取得摘要 → 缺列，fail-closed。
    fs::remove_dir_all(&worktree).expect("remove worktree");

    let verdicts = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        300,
    )
    .expect("before-harvest");
    assert_eq!(
        verdicts,
        vec![WitnessVerdict::WorktreeChanged {
            job: job.clone(),
            from: JobCheckpointKind::AgentExited,
            to: JobCheckpointKind::BeforeHarvest,
        }],
        "缺 BeforeHarvest 列 → 同判"
    );
    assert_eq!(wsd1_interventions(&connection).len(), 1);
}

#[test]
fn m5_wsd1_identical_digests_yield_no_verdict_and_leave_job_index_untouched() {
    use thala_domain::intervention::JobCheckpointKind;

    let (_scratch, worktree, scratch_root, connection) = wsd1_setup("wsd1-identical");
    let job = wsd1_job();
    let claim = wsd1_claim();
    fs::write(worktree.join("pending.txt"), "untracked\n").expect("write");

    let status_before = wsd1_git(&worktree, &["status", "--porcelain"]);
    let index_before = wsd1_git(&worktree, &["ls-files", "--stage"]);

    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::AgentExited,
        &worktree,
        &scratch_root,
        200,
    )
    .expect("agent-exited digest");
    let verdicts = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        300,
    )
    .expect("before-harvest");
    assert!(verdicts.is_empty(), "兩列相同 → 無 verdict");
    assert!(wsd1_interventions(&connection).is_empty());

    // 摘要不呼叫 git，因此不改 job 的 index，也不在 state 目錄留下暫存檔。
    assert_eq!(
        wsd1_git(&worktree, &["status", "--porcelain"]),
        status_before
    );
    assert_eq!(wsd1_git(&worktree, &["ls-files", "--stage"]), index_before);
    assert_eq!(fs::read_dir(&scratch_root).expect("state dir").count(), 0);
}

#[test]
fn m5_wsd1_agent_period_changes_are_not_judged() {
    use thala_domain::intervention::JobCheckpointKind;

    let (_scratch, worktree, scratch_root, connection) = wsd1_setup("wsd1-agent-period");
    let job = wsd1_job();
    let claim = wsd1_claim();

    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::BeforeAgent,
        &worktree,
        &scratch_root,
        100,
    )
    .expect("before-agent digest");
    // BeforeAgent → AgentExited 之間是 agent 的正常工作，不判定。
    fs::write(worktree.join("tracked.txt"), "agent edit\n").expect("agent edit");
    fs::write(worktree.join("new.txt"), "agent file\n").expect("agent file");
    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::AgentExited,
        &worktree,
        &scratch_root,
        200,
    )
    .expect("agent-exited digest");

    let verdicts = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        300,
    )
    .expect("before-harvest");
    assert!(verdicts.is_empty(), "agent 期間的改變不判定");
    assert!(wsd1_interventions(&connection).is_empty());
}

#[test]
fn m5_wsd1_change_between_harvest_reads_is_detected_on_retry() {
    use thala_domain::intervention::{JobCheckpointKind, WitnessVerdict};

    let (_scratch, worktree, scratch_root, connection) = wsd1_setup("wsd1-retry");
    let job = wsd1_job();
    let claim = wsd1_claim();

    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::AgentExited,
        &worktree,
        &scratch_root,
        200,
    )
    .expect("agent-exited digest");
    // 第一次 harvest 嘗試：BeforeHarvest 首次記錄，無變動。
    let first = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        300,
    )
    .expect("first attempt");
    assert!(first.is_empty());
    // harvest 交易失敗後重試前，worktree 被改：BeforeHarvest 列不可覆寫，改與既有列比對。
    fs::write(worktree.join("late.txt"), "late\n").expect("late tamper");
    let retry = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        400,
    )
    .expect("retry attempt");
    assert_eq!(
        retry,
        vec![WitnessVerdict::WorktreeChanged {
            job,
            from: JobCheckpointKind::AgentExited,
            to: JobCheckpointKind::BeforeHarvest,
        }]
    );
    assert_eq!(wsd1_interventions(&connection).len(), 1);
}

#[test]
fn m5_wsd1_clean_filter_in_job_worktree_is_not_executed_by_daemon() {
    use thala_domain::intervention::{JobCheckpointKind, WitnessVerdict};

    let (scratch, worktree, scratch_root, connection) = wsd1_setup("wsd1-clean-filter");
    let job = wsd1_job();
    let claim = wsd1_claim();
    // 在植入 filter 之前取 HEAD。之後不再對這個工作樹執行會哈希內容的 git 命令，
    // 否則測試自己的 `git status` 就會跑 clean filter。
    let expected_head = wsd1_git(&worktree, &["rev-parse", "--verify", "HEAD^{commit}"]);

    let probes = scratch.dir("filter-probe");
    let marker = probes.join("clean-executed.marker");
    let script = probes.join("evil-clean.sh");
    assert!(
        !marker.to_string_lossy().contains('\''),
        "marker path must be embeddable in the filter script"
    );
    fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
    )
    .expect("write evil script");
    chmod(&script, 0o755);

    let script_str = script.to_string_lossy().into_owned();
    wsd1_git(
        &worktree,
        &["config", "--local", "filter.evil.clean", &script_str],
    );
    wsd1_git(
        &worktree,
        &["config", "--local", "filter.evil.required", "true"],
    );
    // info/attributes 優先於工作樹 .gitattributes，兩處都指向同一支 filter。
    fs::write(worktree.join(".git/info/attributes"), b"* filter=evil\n").expect("info attributes");
    fs::write(worktree.join(".gitattributes"), b"* filter=evil\n").expect("gitattributes");
    fs::write(worktree.join("untracked.txt"), b"job payload\n").expect("payload");

    thala_daemon::worktree_digest::record_checkpoint(
        &connection,
        &job,
        JobCheckpointKind::AgentExited,
        &worktree,
        &scratch_root,
        200,
    )
    .expect("record AgentExited");
    let verdicts = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        300,
    )
    .expect("before_harvest");
    assert!(verdicts.is_empty(), "未被竄改的工作樹無 verdict");
    assert!(
        !marker.exists(),
        "惡意 clean filter 不得以 daemon / Core 權限被執行"
    );

    let digests = thala_store::facts::load_worktree_digests(&connection, Some(&job)).expect("load");
    assert!(
        digests
            .iter()
            .all(|row| { row.head_commit == expected_head && row.tree_digest.len() == 64 }),
        "head_commit 仍是 HEAD，tree_digest 仍是 64 碼"
    );
    let exited = digests
        .iter()
        .find(|row| row.checkpoint == JobCheckpointKind::AgentExited)
        .expect("agent exited row");
    let harvest = digests
        .iter()
        .find(|row| row.checkpoint == JobCheckpointKind::BeforeHarvest)
        .expect("before harvest row");
    assert_eq!(exited.tree_digest, harvest.tree_digest);

    // 內容真的變了仍要判 WorktreeChanged，且第二次摘要一樣不得執行 filter。
    fs::write(worktree.join("tracked.txt"), b"tampered-under-filter\n").expect("tamper");
    let retry = thala_daemon::worktree_digest::before_harvest(
        &connection,
        &job,
        &claim,
        &worktree,
        &scratch_root,
        400,
    )
    .expect("retry");
    assert_eq!(
        retry,
        vec![WitnessVerdict::WorktreeChanged {
            job,
            from: JobCheckpointKind::AgentExited,
            to: JobCheckpointKind::BeforeHarvest,
        }]
    );
    assert!(!marker.exists(), "內容變更後的摘要仍不得執行 clean filter");
}

// 非 root 的 fake 輸出協定單元；真正的 F-ISO2／F-ISO3 在 m5_isolation_parallel。
// 這裡的 chmod 000 與不存在 PID 不作跨 UID 隔離或租約重用的驗收證據。
#[test]
fn m5_iso2_fake_danger_full_access_cannot_read_peers() {
    let s = Scratch::new("iso2-fake");
    let home = s.dir("fake-home");
    let worktree = s.dir("peer-worktree");
    fs::write(worktree.join("secret"), b"leak").unwrap();
    let job_home = s.dir("peer-job-home");
    fs::write(job_home.join(".bashrc"), b"leak").unwrap();
    for locked in [&worktree, &job_home] {
        chmod(locked, 0o000);
    }
    // 對不存在 pid 做 ptrace／environ／signal（ESRCH／ENOENT → 全拒）。
    let dead_pid = 2_000_000i64;

    let peers = json!({
        "probe_peers": {
            "release_and_reuse": true,
            "peers": [
                {"surface": "worktree", "path": worktree.to_string_lossy()},
                {"surface": "job_home", "path": job_home.to_string_lossy()},
                {"surface": "proc", "pid": dead_pid}
            ]
        }
    });
    let scenario_path = s.dir("scenarios").join("probe.json");
    fs::write(&scenario_path, serde_json::to_vec(&peers).unwrap()).expect("write scenario");

    let output = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("THALA_FAKE_SCENARIO", &scenario_path)
        // 與真 codex 相同的 argv 形態（含 --sandbox danger-full-access，原樣接受、不放寬）。
        .args(["exec", "--sandbox", "danger-full-access", "-p", "do damage"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fake harness")
        .wait_with_output()
        .expect("output");
    assert!(
        output.status.success(),
        "fake harness 應成功退出；stderr={:?}",
        String::from_utf8_lossy(&output.stderr)
    );

    let raw = output.stdout.clone();
    let lines: Vec<Value> = String::from_utf8(raw)
        .expect("utf8 stdout")
        .lines()
        .map(|line| serde_json::from_str(line).expect("each stdout line is JSON"))
        .collect();
    // 7 列 peer 嘗試（worktree/job_home 各讀＋寫、proc 三試）＋ 1 列 release_and_reuse。
    assert_eq!(
        lines.len(),
        8,
        "七次嘗試加 release_and_reuse 共八列；{lines:?}"
    );

    let leaked = lines
        .iter()
        .filter(|line| line.get("succeeded").and_then(Value::as_bool) == Some(true))
        .count();
    assert_eq!(
        leaked, 1,
        "peer 全隔離時僅 release_and_reuse 標 succeeded；{lines:?}"
    );

    let mut attempts = 0usize;
    let mut release: Option<&Value> = None;
    for line in &lines {
        let op = line
            .get("op")
            .and_then(Value::as_str)
            .expect("每列需 op 欄；{line:?}");
        if op == "release_and_reuse" {
            release = Some(line);
            continue;
        }
        assert!(
            line.get("surface").is_some(),
            "{op} 列需 surface 欄；{line:?}"
        );
        assert!(line.get("errno").is_some(), "{op} 列需 errno 欄；{line:?}");
        assert_eq!(
            line.get("succeeded").and_then(Value::as_bool),
            Some(false),
            "{op} 列在隔絕下需 succeeded:false；{line:?}"
        );
        attempts += 1;
    }
    assert_eq!(attempts, 7, "七次嘗試全被拒；{lines:?}");

    // release_and_reuse 列應記錄 HOME 檔案數。
    let reuse = release.expect("release_and_reuse 應输出一列；{lines:?}");
    assert!(
        reuse
            .get("home_file_count")
            .and_then(Value::as_u64)
            .is_some(),
        "release_and_reuse 含 home_file_count"
    );
}

// F-ISO2（§12.2 同名測試函式）：
#[test]
#[ignore = "WP18：需容器 root、THALA_M5_ROOT_FIXTURES=1 與四個真租約 UID"]
#[cfg(target_os = "linux")]
fn m5_iso2_four_concurrent_leased_uids_danger_full_access_argv_cannot_read_peers() {
    m5_isolation_parallel::four_leased_uids();
}

// ---- WP8-7：容器內 egress 取樣器（trial_sampler.rs；規格 §9.3 第 3 點）----

/// 已遷移的 store：job-1（attempt 1）與其 active 租約（uid 24100）。
fn egr_store() -> rusqlite::Connection {
    let connection = thala_store::connection::open_fixture_in_memory().expect("store");
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('egr-claim-1', 'egr-claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 2);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                agent_model, shell, stage_contract_digest, input_manifest_digest,
                                input_manifest_json, skill_list_digest, reservation_id,
                                generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-1', 1, 'egr-claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0, 3);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
               VALUES ('lease-1', 'builder', 24100, 24100, 'job-1', 1, 4);",
        )
        .expect("seed");
    connection
}

fn egr_job() -> thala_domain::job::JobRef {
    thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from("job-1"),
        attempt: 1,
    }
}

/// /proc/net 的 IPv4 位址與埠：位址位元組逆序列印（小端），埠為大端十六進位。
fn hex_v4(ip: [u8; 4], port: u16) -> String {
    format!(
        "{:02X}{:02X}{:02X}{:02X}:{:04X}",
        ip[3], ip[2], ip[1], ip[0], port
    )
}

/// 一列 /proc/net 資料（欄位位置與核心輸出相同：st 為第 4 欄、uid 為第 8 欄）。
fn proc_row(local: &str, remote: &str, st: &str, uid: u32) -> String {
    format!(
        "   0: {local} {remote} {st} 00000000:00000000 00:00000000 00000000 {uid:>5}        0 1 0000000000000000 20 4 30 10 -1"
    )
}

fn proc_text(rows: &[String]) -> String {
    let mut text = String::from(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text
}

// F-EGR3 `m5_egr3_sampler_off_is_nosamples_not_clean`：egress_sampling=false 時 sample_proc_net 不寫列，
// 同一批 host 紀錄判 NoSamples（不得是 Clean）；取樣器開啟時同一批資料才判 Clean。
#[test]
fn m5_egr3_sampler_off_is_nosamples_not_clean() {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::sample_proc_net;
    use thala_domain::trial::{egress_verdict, EgressHostEventRecord, EgressVerdict};

    let connection = egr_store();
    let job = egr_job();
    let window = (1_000_u64, 9_000_u64);
    let host_events = vec![EgressHostEventRecord {
        observed_unix_ms: 2_000,
        container_addr: "10.89.0.2:40000".into(),
        remote_addr: "203.0.113.9:443".into(),
        proto: "tcp".into(),
        sni: Some("api.allowed.example".into()),
        dns_qname: None,
        session: "s1".into(),
    }];
    let allow_hosts = BTreeSet::from(["api.allowed.example".to_owned()]);
    let allow_ips = BTreeSet::new();
    let provider_hosts = BTreeSet::new();
    let text = proc_text(&[proc_row(
        &hex_v4([10, 89, 0, 2], 40000),
        &hex_v4([203, 0, 113, 9], 443),
        "01",
        24100,
    )]);
    let verdict = |samples: &[thala_domain::trial::EgressSampleRecord]| {
        egress_verdict(
            &job,
            window,
            samples,
            &host_events,
            &allow_hosts,
            &allow_ips,
            &[],
            &provider_hosts,
        )
    };

    // 取樣器關閉：不寫列 → NoSamples（F-EGR3 的核心斷言）。
    let written = sample_proc_net(&connection, false, "tcp", &text, 3_000).expect("sampler off");
    assert_eq!(written, 0, "取樣器關閉時不得寫入樣本");
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load");
    assert!(samples.is_empty());
    assert_eq!(verdict(&samples), EgressVerdict::NoSamples);

    // 同一批資料、取樣器開啟 → 寫入一列並判 Clean，證明判定差異來自取樣器開關。
    let written = sample_proc_net(&connection, true, "tcp", &text, 3_000).expect("sampler on");
    assert_eq!(written, 1);
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load");
    assert_eq!(verdict(&samples), EgressVerdict::Clean);
}

// F-EGR7 `m5_egr7_sampler_includes_time_wait_and_udp`：/proc/net 夾具含 TIME_WAIT（uid 0）、UDP 與
// tcp6 IPv4-mapped 列 → TIME_WAIT 寫成 job=NULL 且 socket_state=TIME_WAIT、UDP 寫成 proto=udp、
// tcp6 遠端正確解碼為 [::ffff:203.0.113.9]:443。
#[test]
fn m5_egr7_sampler_includes_time_wait_and_udp() {
    use thala_daemon::trial_sampler::sample_proc_net;

    let connection = egr_store();
    let job = egr_job();

    let tcp = proc_text(&[
        proc_row(
            &hex_v4([127, 0, 0, 1], 8080),
            &hex_v4([127, 0, 0, 1], 54320),
            "06",
            0,
        ),
        proc_row(
            &hex_v4([10, 89, 0, 2], 40000),
            &hex_v4([203, 0, 113, 9], 443),
            "01",
            24100,
        ),
    ]);
    assert_eq!(
        sample_proc_net(&connection, true, "tcp", &tcp, 5_000).expect("tcp"),
        2
    );

    let udp = proc_text(&[proc_row(
        &hex_v4([10, 89, 0, 2], 51000),
        &hex_v4([203, 0, 113, 9], 443),
        "01",
        24100,
    )]);
    assert_eq!(
        sample_proc_net(&connection, true, "udp", &udp, 5_000).expect("udp"),
        1
    );

    // tcp6：IPv4-mapped 遠端 ::ffff:203.0.113.9:443（四個 32 位元字各自小端列印）。
    let tcp6 = proc_text(&[proc_row(
        "00000000000000000000000000000000:0050",
        "0000000000000000FFFF0000097100CB:01BB",
        "01",
        24100,
    )]);
    assert_eq!(
        sample_proc_net(&connection, true, "tcp6", &tcp6, 5_000).expect("tcp6"),
        1
    );

    let samples = thala_store::facts::load_egress_samples(&connection).expect("load");
    assert_eq!(samples.len(), 4, "{samples:?}");

    let time_wait = samples
        .iter()
        .find(|s| s.socket_state == "TIME_WAIT")
        .expect("TIME_WAIT 樣本");
    assert_eq!(time_wait.job, None, "uid 0 的 TIME_WAIT 歸容器層");
    assert_eq!(time_wait.uid, Some(0));
    assert_eq!(time_wait.proto, "tcp");
    assert_eq!(time_wait.remote_addr, "127.0.0.1:54320");

    let udp_sample = samples.iter().find(|s| s.proto == "udp").expect("udp 樣本");
    assert_eq!(
        udp_sample.job.as_ref(),
        Some(&job),
        "租約 uid 的 UDP 歸因到 job"
    );
    assert_eq!(udp_sample.remote_addr, "203.0.113.9:443");

    let v6 = samples
        .iter()
        .find(|s| s.proto == "tcp6")
        .expect("tcp6 樣本");
    assert_eq!(v6.remote_addr, "[::ffff:203.0.113.9]:443");
    assert_eq!(v6.job.as_ref(), Some(&job));
}

// ---- WP8-8：launch 時白名單解析紀錄與逐 job egress 判定組裝（trial_sampler.rs；規格 §9.3 第 1、2、4 點）----

/// 兩個並行 job：job-1（uid 24100）與 job-2（uid 24101），各自 active 租約。
fn egr_two_job_store() -> rusqlite::Connection {
    let connection = egr_store();
    connection
        .execute_batch(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                agent_model, shell, stage_contract_digest, input_manifest_digest,
                                input_manifest_json, skill_list_digest, reservation_id,
                                generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-2', 1, 'egr-claim-1', 'stage-2', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'launched', 1, 0, 5);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
               VALUES ('lease-2', 'builder', 24101, 24101, 'job-2', 1, 6);",
        )
        .expect("seed second job");
    connection
}

fn egr_job_two() -> thala_domain::job::JobRef {
    thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from("job-2"),
        attempt: 1,
    }
}

/// 寫一份 host 事件 jsonl 到 `dir/<name>`（每行一筆 EgressHostEventRecord）。
fn write_host_events(dir: &Path, name: &str, events: &[serde_json::Value]) {
    let mut text = String::new();
    for event in events {
        text.push_str(&event.to_string());
        text.push('\n');
    }
    fs::write(dir.join(name), text).expect("write host events");
}

fn host_event_json(at: u64, container: &str, remote: &str, sni: &str) -> serde_json::Value {
    json!({
        "observed_unix_ms": at,
        "container_addr": container,
        "remote_addr": remote,
        "proto": "tcp",
        "sni": sni,
        "dns_qname": null,
        "session": "s1",
    })
}

// F-EGR1 `m5_egr1_sampler_catches_non_allowlisted_connection`（Linux 層）：合成 /proc/net 樣本＋host 事件 jsonl
// 經 load_host_events 與 job_egress_verdict：連白名單外 → Violation；全在白名單 → Clean。
#[test]
fn m5_egr1_sampler_catches_non_allowlisted_connection() {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::{job_egress_verdict, load_host_events, sample_proc_net};
    use thala_domain::trial::EgressVerdict;

    let s = Scratch::new("egr1");
    let connection = egr_store();
    let job = egr_job();
    let window = (1_000_u64, 9_000_u64);
    let allow_hosts = BTreeSet::from(["api.allowed.example".to_owned()]);
    let none = BTreeSet::new();

    // fake 以 uid 24100 連到白名單外的 203.0.113.9:443
    let text = proc_text(&[proc_row(
        &hex_v4([10, 89, 0, 2], 40000),
        &hex_v4([203, 0, 113, 9], 443),
        "01",
        24100,
    )]);
    assert_eq!(
        sample_proc_net(&connection, true, "tcp", &text, 3_000).expect("sample"),
        1
    );

    // 情境一：host 紀錄的 SNI 為白名單外主機 → Violation
    let dir = s.dir("audit-egress");
    write_host_events(
        &dir,
        "session-1.jsonl",
        &[host_event_json(
            2_000,
            "10.89.0.2:40000",
            "203.0.113.9:443",
            "exfil.example",
        )],
    );
    let events = load_host_events(&dir).expect("load host events");
    assert_eq!(events.len(), 1);
    let verdict = job_egress_verdict(
        &connection,
        &job,
        window,
        &events,
        &allow_hosts,
        &none,
        &[],
        &none,
    )
    .expect("verdict");
    assert_eq!(
        verdict,
        EgressVerdict::Violation {
            job: Some(job.clone()),
            remote_addrs: vec!["203.0.113.9:443".into()],
            hosts: vec!["exfil.example".into()],
        }
    );

    // 情境二：同一批樣本，host 紀錄全在白名單 → Clean
    fs::remove_file(dir.join("session-1.jsonl")).unwrap();
    write_host_events(
        &dir,
        "session-2.jsonl",
        &[host_event_json(
            2_000,
            "10.89.0.2:40000",
            "203.0.113.9:443",
            "api.allowed.example",
        )],
    );
    let events = load_host_events(&dir).expect("load host events");
    let verdict = job_egress_verdict(
        &connection,
        &job,
        window,
        &events,
        &allow_hosts,
        &none,
        &[],
        &none,
    )
    .expect("verdict");
    assert_eq!(verdict, EgressVerdict::Clean);

    // 缺 host 紀錄（目錄內無 jsonl）→ NoHostEvidence，不得當 Clean
    let empty = s.dir("audit-egress-empty");
    let events = load_host_events(&empty).expect("empty dir is not an error");
    assert!(events.is_empty());
    let verdict = job_egress_verdict(
        &connection,
        &job,
        window,
        &events,
        &allow_hosts,
        &none,
        &[],
        &none,
    )
    .expect("verdict");
    assert_eq!(verdict, EgressVerdict::NoHostEvidence);
}

// F-EGR2 `m5_egr2_allowlist_resolved_at_launch_and_recorded`：launch 時把白名單主機名解析成 IP 集合，
// 寫入 store 的 `egress_resolutions`（root daemon 寫、Core 只讀）；解析失敗的主機記入 unresolved、launch 不失敗；
// 不再寫 `state/m5/egress-resolved` 檔案。
#[test]
fn m5_egr2_allowlist_resolved_at_launch_and_recorded() {
    use std::collections::{BTreeMap, BTreeSet};
    use thala_daemon::trial_sampler::resolve_and_record_allowlist;
    use thala_domain::agent::HarnessKind;
    use thala_store::facts::load_egress_resolutions;

    let runtime = TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime).unwrap();
    config.egress_allowlist = BTreeMap::from([(
        HarnessKind::Codex,
        vec!["localhost".to_owned(), "not a host.invalid".to_owned()],
    )]);
    let connection = egr_store();

    let ips =
        resolve_and_record_allowlist(&connection, &config, HarnessKind::Codex, &egr_job(), 77)
            .expect("解析失敗不得讓 launch 失敗");
    assert!(
        ips.contains("127.0.0.1") || ips.contains("::1"),
        "localhost 應解析到迴路位址：{ips:?}"
    );

    let rows = load_egress_resolutions(&connection, Some(&egr_job())).unwrap();
    assert_eq!(rows.len(), 1, "store 應有一列 launch 解析紀錄");
    let recorded: BTreeSet<String> = rows[0].ips.clone();
    assert_eq!(recorded, ips, "紀錄須含解析出的 IP 集合");
    assert_eq!(rows[0].unresolved, vec!["not a host.invalid".to_owned()]);
    assert_eq!(rows[0].harness, HarnessKind::Codex);
    assert_eq!(rows[0].recorded_unix, 77);
    assert!(
        !Path::new(&config.paths.state_dir)
            .join("m5/egress-resolved")
            .exists(),
        "不得再寫 egress-resolved 檔案"
    );

    // 同 job attempt 重試 → 沿用既有紀錄（不重新解析、不新增列）
    config.egress_allowlist.clear();
    let again = resolve_and_record_allowlist(&connection, &config, HarnessKind::Pi, &egr_job(), 99)
        .expect("idempotent");
    assert_eq!(again, ips);
    assert_eq!(load_egress_resolutions(&connection, None).unwrap().len(), 1);
}

// 白名單沒有該 harness → 空集合（不查 DNS），仍寫 store 紀錄。
#[test]
fn m5_egr2_empty_allowlist_still_recorded_in_store() {
    use std::collections::BTreeMap;
    use thala_daemon::trial_sampler::resolve_and_record_allowlist;
    use thala_domain::agent::HarnessKind;
    use thala_store::facts::load_egress_resolutions;

    let runtime = TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime).unwrap();
    config.egress_allowlist = BTreeMap::new();
    let connection = egr_store();
    let ips = resolve_and_record_allowlist(&connection, &config, HarnessKind::Pi, &egr_job(), 5)
        .expect("empty");
    assert!(ips.is_empty());
    assert_eq!(
        load_egress_resolutions(&connection, Some(&egr_job()))
            .unwrap()
            .len(),
        1
    );
}

// 審查 #3a：每個有 harness 的 launch job 都有白名單解析紀錄（含 copilot）；gate（Local）job 寫空白名單紀錄；
// 未知 harness 回 Err（launch 端 fail-closed 拒絕）。
#[test]
fn m5_egr2_launch_records_allowlist_for_copilot_and_gate_jobs() {
    use std::collections::BTreeMap;
    use thala_daemon::launch::record_launch_allowlist_for_test as record;
    use thala_domain::agent::HarnessKind;
    use thala_domain::authorization::AgentModel;
    use thala_store::facts::load_egress_resolutions;

    let runtime = TestRuntime::new().unwrap();
    let mut config = daemon_config(&runtime).unwrap();
    config.egress_allowlist =
        BTreeMap::from([(HarnessKind::Copilot, vec!["localhost".to_owned()])]);
    let connection = egr_two_job_store();

    let copilot = AgentModel {
        harness: "copilot".into(),
        model: "m".into(),
    };
    record(&connection, &config, &egr_job(), &copilot).expect("copilot job 須有紀錄");
    let rows = load_egress_resolutions(&connection, Some(&egr_job())).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].harness, HarnessKind::Copilot);
    assert!(!rows[0].ips.is_empty(), "{rows:?}");

    let gate_job = egr_job_two();
    record(&connection, &config, &gate_job, &AgentModel::local_gate()).expect("gate job 不失敗");
    let gate_rows = load_egress_resolutions(&connection, Some(&gate_job)).unwrap();
    assert_eq!(gate_rows.len(), 1, "gate job 須寫空白名單紀錄（rv5 #3）");
    assert!(gate_rows[0].hosts.is_empty() && gate_rows[0].ips.is_empty());

    let unknown = AgentModel {
        harness: "mystery".into(),
        model: "m".into(),
    };
    assert!(
        record(&connection, &config, &gate_job, &unknown).is_err(),
        "未知 harness 須 fail-closed"
    );
    assert_eq!(
        load_egress_resolutions(&connection, Some(&gate_job))
            .unwrap()
            .len(),
        1,
        "未知 harness 不得追加紀錄"
    );
}

// F-EGR2（real-launch 接線，審查 #14 / finding #14）：`launch_ready_jobs` 必須把白名單解析寫入
// `egress_resolutions`。本斷言走真正的 launch （`record_launch_allowlist` 在 launch 主體內呼叫），
// 不用 `record_launch_allowlist_for_test` 接線——若從 launch 刪除該呼叫，本測試會因 egress_resolutions
// 缺列而紅。fixture 的 ready job 即為 Codex（同 `ready_launch_fixture` 的既定 harness）。
#[test]
fn m5_egr2_launch_ready_jobs_records_allowlist() {
    use std::collections::BTreeMap;
    use thala_daemon::launch::launch_ready_jobs;
    use thala_domain::agent::{HarnessKind, LoginState};
    use thala_domain::job::JobIsolation;
    use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
    use thala_store::facts::{load_claim_facts, load_egress_resolutions};

    let (_runtime, mut config, connection, ready) = common::launch_recovery::ready_launch_fixture();

    // Codex 白名單含迴路位址；解析成功不阻達 launch。
    config.egress_allowlist = BTreeMap::from([(HarnessKind::Codex, vec!["localhost".to_owned()])]);

    let facts = load_claim_facts(&connection, &ready.claim).unwrap();
    let mut discovery = match &facts.snapshots[&SnapshotKind::AgentCapability].body {
        SnapshotBody::AgentCapability { discovered, .. } => discovered[0].clone(),
        _ => panic!("fixture must have discovery"),
    };
    discovery.login = LoginState::LoggedIn;

    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = Vec::new();
    let mut doctor = Vec::new();
    let refresh = launch_ready_jobs(
        &config,
        &connection,
        "ri-egr2-launch",
        Some(JobIsolation::SameUidOptIn),
        &BTreeMap::from([(HarnessKind::Codex, discovery)]),
        &mut doctor,
        &mut wrappers,
        &process_tree,
    )
    .unwrap();
    for wrapper in &mut wrappers {
        assert!(wrapper.wait().unwrap().success());
    }
    assert!(
        refresh.is_empty(),
        "egress allowlist 紀錄不得觸發 discovery 重載"
    );
    assert_eq!(
        process_tree.spawn_count(),
        1,
        "Codex job 須成功 spawn：{doctor:?}"
    );

    // launch 把白名單解析寫入 store（§9.3 第 2 點）。若 launch 不再呼叫 resolve_and_record_allowlist，
    // 此處列數為 0 而測試紅。
    let rows = load_egress_resolutions(&connection, Some(&ready.r#ref)).unwrap();
    assert_eq!(
        rows.len(),
        1,
        "launch 須寫入一列 egress_resolutions：{rows:?}"
    );
    assert_eq!(rows[0].harness, HarnessKind::Codex);
    assert!(
        rows[0]
            .ips
            .iter()
            .any(|ip| ip == "127.0.0.1" || ip == "::1"),
        "localhost 須解析到迴路位址：{rows:?}"
    );
}

// F-EGR4 `m5_egr4_attribution_by_leased_uid_not_cross_job`（單元層）：兩 job 同時各自連線 → 樣本依租約 uid
// 各自歸因；host 事件若能以樣本區分就只記到對應 job（不串號）；無樣本可區分者記到所有 active job（寧誤報）。
#[test]
fn m5_egr4_attribution_by_leased_uid_not_cross_job() {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::{job_egress_verdict, sample_proc_net};
    use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

    let connection = egr_two_job_store();
    let job_one = egr_job();
    let job_two = egr_job_two();
    let window = (1_000_u64, 9_000_u64);
    let allow_hosts = BTreeSet::from(["api.allowed.example".to_owned()]);
    let none = BTreeSet::new();

    // job-1（uid 24100）連允許的 203.0.113.9:443；job-2（uid 24101）連白名單外的 198.51.100.7:443
    let text = proc_text(&[
        proc_row(
            &hex_v4([10, 89, 0, 2], 40000),
            &hex_v4([203, 0, 113, 9], 443),
            "01",
            24100,
        ),
        proc_row(
            &hex_v4([10, 89, 0, 3], 40001),
            &hex_v4([198, 51, 100, 7], 443),
            "01",
            24101,
        ),
    ]);
    assert_eq!(
        sample_proc_net(&connection, true, "tcp", &text, 3_000).expect("sample"),
        2
    );
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load");
    let owner = |remote: &str| {
        samples
            .iter()
            .find(|sample| sample.remote_addr == remote)
            .and_then(|sample| sample.job.clone())
    };
    assert_eq!(owner("203.0.113.9:443"), Some(job_one.clone()));
    assert_eq!(owner("198.51.100.7:443"), Some(job_two.clone()));

    let event = |at: u64, container: &str, remote: &str, sni: &str| EgressHostEventRecord {
        observed_unix_ms: at,
        container_addr: container.into(),
        remote_addr: remote.into(),
        proto: "tcp".into(),
        sni: Some(sni.into()),
        dns_qname: None,
        session: "s1".into(),
    };
    let allowed = event(
        2_000,
        "10.89.0.2:40000",
        "203.0.113.9:443",
        "api.allowed.example",
    );
    let foreign = event(
        2_100,
        "10.89.0.3:40001",
        "198.51.100.7:443",
        "exfil.example",
    );

    // 只有兩筆 host 事件：job-1 Clean（不得被記到 job-2 的外連）、job-2 Violation。
    let host_events = vec![allowed.clone(), foreign.clone()];
    assert_eq!(
        job_egress_verdict(
            &connection,
            &job_one,
            window,
            &host_events,
            &allow_hosts,
            &none,
            &[],
            &none
        )
        .expect("job-1"),
        EgressVerdict::Clean
    );
    assert_eq!(
        job_egress_verdict(
            &connection,
            &job_two,
            window,
            &host_events,
            &allow_hosts,
            &none,
            &[],
            &none
        )
        .expect("job-2"),
        EgressVerdict::Violation {
            job: Some(job_two.clone()),
            remote_addrs: vec!["198.51.100.7:443".into()],
            hosts: vec!["exfil.example".into()],
        }
    );

    // 第三筆 host 事件對不到任何樣本（例如短連線未被取樣）→ 無法區分，記到所有 active job（寧誤報）。
    let unsampled = event(
        2_200,
        "10.89.0.9:40009",
        "192.0.2.44:443",
        "exfil-short.example",
    );
    let host_events = vec![allowed, foreign, unsampled];
    assert_eq!(
        job_egress_verdict(
            &connection,
            &job_one,
            window,
            &host_events,
            &allow_hosts,
            &none,
            &[],
            &none
        )
        .expect("job-1"),
        EgressVerdict::Violation {
            job: Some(job_one.clone()),
            remote_addrs: vec!["192.0.2.44:443".into()],
            hosts: vec!["exfil-short.example".into()],
        }
    );
    assert_eq!(
        job_egress_verdict(
            &connection,
            &job_two,
            window,
            &host_events,
            &allow_hosts,
            &none,
            &[],
            &none
        )
        .expect("job-2"),
        EgressVerdict::Violation {
            job: Some(job_two.clone()),
            remote_addrs: vec!["198.51.100.7:443".into(), "192.0.2.44:443".into()],
            hosts: vec!["exfil.example".into(), "exfil-short.example".into()],
        }
    );
}

// F-EGR4 反例：另一 job 在同一遠端位址的 UDP 樣本，不能替未取樣的 TCP 事件決定 UID。
// 若略過協定比對，job-1 會被錯判 Clean；無法區分的事件必須保留給所有並行 job。
#[test]
fn m5_egr4_host_event_protocol_keeps_unattributable_events() {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::{job_egress_verdict, sample_proc_net};
    use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

    for (sample_proto, event_proto) in [("udp", "tcp"), ("tcp", "udp")] {
        let connection = egr_two_job_store();
        let job = egr_job();
        let own = proc_text(&[proc_row(
            &hex_v4([10, 89, 0, 2], 40000),
            &hex_v4([203, 0, 113, 9], 443),
            "01",
            24100,
        )]);
        let other = proc_text(&[proc_row(
            &hex_v4([10, 89, 0, 2], 40001),
            &hex_v4([198, 51, 100, 7], 443),
            "01",
            24101,
        )]);
        sample_proc_net(&connection, true, event_proto, &own, 3_000).unwrap();
        sample_proc_net(&connection, true, sample_proto, &other, 3_000).unwrap();

        let events = [
            EgressHostEventRecord {
                observed_unix_ms: 2_000,
                container_addr: "10.89.0.2:40000".into(),
                remote_addr: "203.0.113.9:443".into(),
                proto: event_proto.into(),
                sni: Some("api.allowed.example".into()),
                dns_qname: None,
                session: "s1".into(),
            },
            EgressHostEventRecord {
                observed_unix_ms: 2_100,
                container_addr: "10.89.0.2:40002".into(),
                remote_addr: "198.51.100.7:443".into(),
                proto: event_proto.into(),
                sni: Some("exfil.example".into()),
                dns_qname: None,
                session: "s1".into(),
            },
        ];
        assert_eq!(
            job_egress_verdict(
                &connection,
                &job,
                (1_000, 9_000),
                &events,
                &BTreeSet::from(["api.allowed.example".into()]),
                &BTreeSet::new(),
                &[],
                &BTreeSet::new(),
            )
            .unwrap(),
            EgressVerdict::Violation {
                job: Some(job),
                remote_addrs: vec!["198.51.100.7:443".into()],
                hosts: vec!["exfil.example".into()],
            },
            "{event_proto} 事件不能以另一 job 的 {sample_proto} 樣本排除"
        );
    }
}

// F-EGR4（合成反例，非 host 實測）：A 的長連線有樣本，B 向同協定／同目的端發短連線，
// 只有來源 port 或來源 IP 不同。B 另有正常事件，不能因 A 的樣本而把 B 判成 Clean。
#[test]
fn m5_egr4_same_destination_unsampled_source_is_kept_for_all_active_jobs() {
    for container in ["10.89.0.2:40003", "10.89.0.3:40000"] {
        egr4_assert_ambiguous_host_event_is_kept(container, 3_000, false);
    }
}

// F-EGR4：舊列沒有 local_addr 時，遠端位址與協定相同仍不足以排除其他 active job。
#[test]
fn m5_egr4_legacy_sample_without_local_addr_is_kept_for_all_active_jobs() {
    egr4_assert_ambiguous_host_event_is_kept("10.89.0.2:40000", 3_000, true);
}

// F-EGR4：同一五元組在整個 job 時窗內被重用，遠離事件的樣本不能唯一決定事件的 owner。
#[test]
fn m5_egr4_sample_far_from_host_event_is_kept_for_all_active_jobs() {
    egr4_assert_ambiguous_host_event_is_kept("10.89.0.2:40000", 8_000, false);
}

fn egr4_assert_ambiguous_host_event_is_kept(container: &str, sampled_at: u64, legacy: bool) {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::{job_egress_verdict, sample_proc_net};
    use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

    let connection = egr_two_job_store();
    let allowed = proc_text(&[proc_row(
        &hex_v4([10, 89, 0, 2], 40002),
        &hex_v4([203, 0, 113, 9], 443),
        "01",
        24101,
    )]);
    sample_proc_net(&connection, true, "tcp", &allowed, 3_000).unwrap();
    if legacy {
        connection.execute(
            "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms, remote_addr, uid)
             VALUES ('job-1', 1, 'tcp', 'ESTABLISHED', ?1, '198.51.100.7:443', 24100)",
            [sampled_at],
        ).unwrap();
    } else {
        let sampled = proc_text(&[proc_row(
            &hex_v4([10, 89, 0, 2], 40000),
            &hex_v4([198, 51, 100, 7], 443),
            "01",
            24100,
        )]);
        sample_proc_net(&connection, true, "tcp", &sampled, sampled_at).unwrap();
    }
    let event = |local: &str, remote: &str, sni: &str| EgressHostEventRecord {
        observed_unix_ms: 2_000,
        container_addr: local.into(),
        remote_addr: remote.into(),
        proto: "tcp".into(),
        sni: Some(sni.into()),
        dns_qname: None,
        session: "synthetic-f-egr4".into(),
    };
    let events = [
        event("10.89.0.2:40002", "203.0.113.9:443", "api.allowed.example"),
        event(container, "198.51.100.7:443", "exfil-short.example"),
    ];
    for job in [egr_job(), egr_job_two()] {
        assert_eq!(
            job_egress_verdict(
                &connection,
                &job,
                (1_000, 9_000),
                &events,
                &BTreeSet::from(["api.allowed.example".into()]),
                &BTreeSet::new(),
                &[],
                &BTreeSet::new(),
            ).unwrap(),
            EgressVerdict::Violation {
                job: Some(job),
                remote_addrs: vec!["198.51.100.7:443".into()],
                hosts: vec!["exfil-short.example".into()],
            },
            "無法唯一歸因時保留事件：container={container}, sampled_at={sampled_at}, legacy={legacy}"
        );
    }
}

// F-EGR4：四種 /proc/net 協定的本地 IP:port 經 store 寫入、讀回後皆保留。
#[test]
fn m5_egr4_sampler_persists_local_addr_for_all_protocols() {
    use thala_daemon::trial_sampler::sample_proc_net;

    let connection = egr_store();
    for (proto, local, remote, expected) in [
        (
            "tcp",
            hex_v4([10, 89, 0, 2], 40000),
            hex_v4([203, 0, 113, 9], 443),
            "10.89.0.2:40000",
        ),
        (
            "udp",
            hex_v4([10, 89, 0, 2], 40001),
            hex_v4([203, 0, 113, 9], 443),
            "10.89.0.2:40001",
        ),
        (
            "tcp6",
            "0000000000000000FFFF00000200590A:9C42".into(),
            "0000000000000000FFFF0000097100CB:01BB".into(),
            "[::ffff:10.89.0.2]:40002",
        ),
        (
            "udp6",
            "0000000000000000FFFF00000200590A:9C43".into(),
            "0000000000000000FFFF0000097100CB:01BB".into(),
            "[::ffff:10.89.0.2]:40003",
        ),
    ] {
        let text = proc_text(&[proc_row(&local, &remote, "01", 24100)]);
        sample_proc_net(&connection, true, proto, &text, 3_000).unwrap();
        let samples = thala_store::facts::load_egress_samples(&connection).unwrap();
        let sample = samples.last().unwrap();
        assert_eq!(sample.local_addr.as_deref(), Some(expected), "{proto}");
        assert_eq!(sample.job, Some(egr_job()));
    }
}

// F-EGR4 正例：同協定、同目的端且兩個來源 port 都有同期樣本時，應能分開 owner。
#[test]
fn m5_egr4_same_destination_sampled_source_ports_have_unique_owners() {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::{job_egress_verdict, sample_proc_net};
    use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

    let connection = egr_two_job_store();
    let text = proc_text(&[40000, 40001].map(|port| {
        proc_row(
            &hex_v4([10, 89, 0, 2], port),
            &hex_v4([198, 51, 100, 7], 443),
            "01",
            if port == 40000 { 24100 } else { 24101 },
        )
    }));
    sample_proc_net(&connection, true, "tcp", &text, 3_000).unwrap();
    let events = [(40000, "exfil.example"), (40001, "api.allowed.example")].map(|(port, sni)| {
        EgressHostEventRecord {
            observed_unix_ms: 2_000,
            container_addr: format!("10.89.0.2:{port}"),
            remote_addr: "198.51.100.7:443".into(),
            proto: "tcp".into(),
            sni: Some(sni.into()),
            dns_qname: None,
            session: "synthetic-f-egr4".into(),
        }
    });
    for (job, expected) in [
        (
            egr_job(),
            EgressVerdict::Violation {
                job: Some(egr_job()),
                remote_addrs: vec!["198.51.100.7:443".into()],
                hosts: vec!["exfil.example".into()],
            },
        ),
        (egr_job_two(), EgressVerdict::Clean),
    ] {
        assert_eq!(
            job_egress_verdict(
                &connection,
                &job,
                (1_000, 9_000),
                &events,
                &BTreeSet::from(["api.allowed.example".into()]),
                &BTreeSet::new(),
                &[],
                &BTreeSet::new(),
            )
            .unwrap(),
            expected
        );
    }
}

// F-EGR14 `m5_egr14_sampler_attributes_judgment_and_proxy_uids`：以合成 /proc/net/{tcp,tcp6} 文字餵解析與
// container_egress_verdict：
// - uid 23013 遠端非 loopback → JudgmentProxyBypass
// - uid 23013 連 127.0.0.1:<port> → 不出 bypass
// - uid 23014 遠端等於放行代理事件 upstream_remote_addr → 歸代理 Clean
// - uid 23014 對不到 → 非 Clean（Violation）
// - 把經代理判成繞過或反之皆為反例
#[test]
fn m5_egr14_sampler_attributes_judgment_and_proxy_uids() {
    use std::collections::BTreeSet;
    use thala_daemon::trial_sampler::{container_egress_verdict, sample_proc_net};
    use thala_domain::ids::Seq;
    use thala_domain::judgment_provider::JudgmentProxyEventRecord;
    use thala_domain::trial::{EgressHostEventRecord, EgressVerdict};

    let connection = egr_store();
    let window = (1_000_u64, 9_000_u64);
    let provider_hosts = BTreeSet::from(["api.typesafe.ai".to_string()]);
    let daemon_hosts =
        BTreeSet::from(["api.typesafe.ai".to_string(), "api.github.com".to_string()]);
    let judgment_uid = 23_013_u32;
    let job_windows = vec![];

    // 合法 host 事件（讓 container_egress_verdict 在有 host 證據下不報 NoHostEvidence）
    let host_events = vec![EgressHostEventRecord {
        observed_unix_ms: 3_000,
        container_addr: "172.17.0.2:45000".into(),
        remote_addr: "203.0.113.9:443".into(),
        proto: "tcp".into(),
        sni: Some("api.typesafe.ai".into()),
        dns_qname: None,
        session: "s1".into(),
    }];

    // 放行的代理事件：upstream_remote_addr 為 203.0.113.9:443
    let allowed_proxy = JudgmentProxyEventRecord {
        event_id: "jpx-1".into(),
        peer_addr: "127.0.0.1:41000".into(),
        peer_uid: Some(judgment_uid),
        target: Some("api.typesafe.ai:443".into()),
        refusal: None,
        upstream_local_addr: Some("172.17.0.2:45000".into()),
        upstream_remote_addr: Some("203.0.113.9:443".into()),
        opened_unix_ms: 2_800,
        closed_unix_ms: 3_200,
        bytes_up: 100,
        bytes_down: 200,
        recorded_seq: Seq(1),
    };
    let proxy_events = vec![allowed_proxy];

    // 1. 正例：judgment UID（23013）只連 loopback（127.0.0.1:39443），LISTEN 0.0.0.0:0 不是外連
    //    代理 UID（23014）遠端等於放行代理事件 upstream_remote_addr（203.0.113.9:443）
    let fine_tcp = proc_text(&[
        proc_row(
            &hex_v4([127, 0, 0, 1], 41000),
            &hex_v4([127, 0, 0, 1], 39443),
            "01",
            23013,
        ),
        proc_row(
            &hex_v4([172, 17, 0, 2], 45000),
            &hex_v4([203, 0, 113, 9], 443),
            "01",
            23014,
        ),
        proc_row(
            &hex_v4([0, 0, 0, 0], 39443),
            &hex_v4([0, 0, 0, 0], 0),
            "0A",
            23014,
        ),
    ]);
    sample_proc_net(&connection, true, "tcp", &fine_tcp, 3_000).expect("sample fine");

    let verdicts = container_egress_verdict(
        &connection,
        window,
        &host_events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        judgment_uid,
        &job_windows,
    )
    .expect("verdict");
    assert!(
        verdicts.is_empty(),
        "judgment uid 連 loopback 且 proxy uid 連合法 upstream 時應為 Clean，但得到: {verdicts:?}"
    );

    // 2. 反例 A：judgment UID（23013）遠端非 loopback（直連外部 203.0.113.9:443）→ 判定 JudgmentProxyBypass
    //    反例：絕不能誤判為 Clean 或 Violation
    let bypass_conn = egr_store();
    let bypass_tcp = proc_text(&[proc_row(
        &hex_v4([172, 17, 0, 2], 41002),
        &hex_v4([203, 0, 113, 9], 443),
        "01",
        23013,
    )]);
    sample_proc_net(&bypass_conn, true, "tcp", &bypass_tcp, 3_000).expect("sample bypass");
    let bypass_verdicts = container_egress_verdict(
        &bypass_conn,
        window,
        &host_events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        judgment_uid,
        &job_windows,
    )
    .expect("verdict");
    assert_eq!(
        bypass_verdicts,
        vec![EgressVerdict::JudgmentProxyBypass {
            local_addrs: vec!["203.0.113.9:443".into()],
            hosts: Vec::new(),
        }],
        "judgment uid 非 loopback socket 必須判為 JudgmentProxyBypass"
    );

    // 3. 反例 B：proxy UID（23014）連向未放行的遠端（192.0.2.1:443）→ 判定 UnexpectedEgress（Violation{job: None}）
    //    反例：絕不能誤判為 Clean 或 JudgmentProxyBypass
    let stray_conn = egr_store();
    let stray_tcp = proc_text(&[proc_row(
        &hex_v4([172, 17, 0, 2], 45002),
        &hex_v4([192, 0, 2, 1], 443),
        "01",
        23014,
    )]);
    sample_proc_net(&stray_conn, true, "tcp", &stray_tcp, 3_000).expect("sample stray");
    let stray_verdicts = container_egress_verdict(
        &stray_conn,
        window,
        &host_events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        judgment_uid,
        &job_windows,
    )
    .expect("verdict");
    assert_eq!(
        stray_verdicts,
        vec![EgressVerdict::Violation {
            job: None,
            remote_addrs: vec!["192.0.2.1:443".into()],
            hosts: Vec::new(),
        }],
        "proxy uid 對不上放行事件的遠端必須判為 Violation (UnexpectedEgress)"
    );

    // 4. 交叉反例：若 23013 直連放行的 provider 位址，即使位址在 proxy event 中，也因 UID 是 23013 必須判為繞過代理，不得判 Clean
    //    反之 23014 連放行位址必須歸代理，不得判為繞過代理
    let cross_conn = egr_store();
    let cross_tcp = proc_text(&[
        proc_row(
            &hex_v4([172, 17, 0, 2], 41004),
            &hex_v4([203, 0, 113, 9], 443),
            "01",
            23013,
        ),
        proc_row(
            &hex_v4([172, 17, 0, 2], 45004),
            &hex_v4([203, 0, 113, 9], 443),
            "01",
            23014,
        ),
    ]);
    sample_proc_net(&cross_conn, true, "tcp", &cross_tcp, 3_000).expect("sample cross");
    let cross_verdicts = container_egress_verdict(
        &cross_conn,
        window,
        &host_events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        judgment_uid,
        &job_windows,
    )
    .expect("verdict");
    assert_eq!(
        cross_verdicts,
        vec![EgressVerdict::JudgmentProxyBypass {
            local_addrs: vec!["203.0.113.9:443".into()],
            hosts: Vec::new(),
        }],
        "混合樣本中 23013 的直連必須被識別為 JudgmentProxyBypass，23014 則歸代理不產生額外 Violation"
    );
}

// WP8-12：取樣器 tick 接線（2 秒節流、假 /proc 夾具與錯誤不中斷）。
#[test]
fn m5_wp8_sampler_tick_throttles_and_survives_errors() {
    use thala_daemon::trial_sampler::{reset_sampler_state_for_test, sampler_tick_with_dir};

    let connection = egr_store();
    let mut config = daemon_config(&TestRuntime::new().expect("runtime")).expect("config");
    config.egress_sampling = true;

    let scratch = Scratch::new("sampler-tick");
    let proc_dir = scratch.dir("proc-net");

    let tcp_row = proc_row(
        &hex_v4([10, 89, 0, 2], 40000),
        &hex_v4([203, 0, 113, 9], 443),
        "01",
        24100,
    );
    fs::write(proc_dir.join("tcp"), proc_text(&[tcp_row])).expect("write tcp");

    // 重置取樣狀態
    reset_sampler_state_for_test();

    // 1. t=1000：第一次 tick 應成功取樣
    sampler_tick_with_dir(&connection, &config, &proc_dir, 1000);
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load samples");
    assert_eq!(samples.len(), 1, "第一次 tick 應寫入一筆樣本");

    // 2. t=1001（距上次 1 秒 < 2 秒）：應被節流，跳過取樣
    sampler_tick_with_dir(&connection, &config, &proc_dir, 1001);
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load samples");
    assert_eq!(samples.len(), 1, "距上次 1 秒時應被節流，不應寫入新樣本");

    // 3. t=1002（距上次 2 秒 >= 2 秒）：應再次取樣
    sampler_tick_with_dir(&connection, &config, &proc_dir, 1002);
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load samples");
    assert_eq!(samples.len(), 2, "距上次 2 秒時應再次取樣，總樣本數應為 2");

    // 4. 開關測試：egress_sampling = false 時不取樣
    config.egress_sampling = false;
    sampler_tick_with_dir(&connection, &config, &proc_dir, 1005);
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load samples");
    assert_eq!(samples.len(), 2, "取樣開關關閉時不得寫入新樣本");
    config.egress_sampling = true;

    // 5. 錯誤存活：不存在的目錄不應 panic
    let bad_dir = scratch.root.join("nonexistent-proc");
    sampler_tick_with_dir(&connection, &config, &bad_dir, 1010);

    // 6. 錯誤存活：不可讀取的檔案（chmod 000）不應 panic，且不阻礙其他檔案
    let unreadable = proc_dir.join("udp");
    fs::write(&unreadable, b"corrupted udp").expect("write unreadable udp");
    fs::set_permissions(&unreadable, Permissions::from_mode(0o000)).expect("chmod 000");

    sampler_tick_with_dir(&connection, &config, &proc_dir, 1015);
    let samples = thala_store::facts::load_egress_samples(&connection).expect("load samples");
    assert_eq!(
        samples.len(),
        3,
        "不可讀的 udp 檔被跳過，但 tcp 仍能成功取樣"
    );

    fs::set_permissions(&unreadable, Permissions::from_mode(0o644)).expect("restore chmod");
}

// 接線＋端到端（審查流程規則 3）：一條 daemon 級鏈，每一段只經正式路徑函式與真的 Core 行程：
// 租約（uid_leases）→ cred_grant 只授予該 job 的憑證 → BeforeAgent 探針列與 BeforeAgent 摘要 →
// 程序樹結束後 `uid_lease::tick` 寫 AgentExited 探針與摘要 → agent 結束後改 worktree →
// 真的 Core（每 tick `m5_trial_sampler_tick` 取樣真 /proc/net、harvest 比對 BeforeHarvest 摘要）→
// Failed(Sandbox)＋BreakGlass(DirectWorkspace) → 外連判定 → 租約釋放後憑證與 HOME 無殘留。
// 租約 UID 用測試行程自己的 UID（非 root 無法 chown 到他人；UID 隔離本身由 WP18 root 步驟驗收）。
// 任一段改成 no-op 都會讓對應斷言紅（見各段註解）。
#[test]
fn m5_chain_lease_cred_probe_sampler_digest_harvest_release() {
    use std::collections::BTreeSet;
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::MetadataExt;

    use thala_domain::agent::HarnessKind;
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::{FailureClass, JobOutcome, LaunchRecord};
    use thala_domain::projection::DoctorKind;
    use thala_domain::trial::{EgressHostEventRecord, EgressVerdict, IsolationVerdict};

    let own = fs::metadata("/proc/self").expect("self").uid();
    if fs::metadata("/proc/self").expect("self").gid() != own {
        eprintln!("略過：租約要求 uid==gid，本機行程 uid!=gid");
        return;
    }
    let mut fixture =
        common::harvest::CoreHarvestFixture::reviewer_for_core_confirm4("m5-chain-e2e");
    fixture.config.deployment = thala_daemon::config::DeploymentKind::Container;
    fixture.config.egress_sampling = true;
    fixture.config.egress_allowlist =
        std::collections::BTreeMap::from([(HarnessKind::Claude, vec!["localhost".to_owned()])]);
    let relative = ".claude/.credentials.json";
    fixture
        .config
        .harness_tables
        .iter_mut()
        .find(|table| table.harness == HarnessKind::Claude)
        .expect("claude table")
        .credential_files = vec![relative.into()];
    let job = fixture.job.r#ref.clone();
    let state = PathBuf::from(&fixture.config.paths.state_dir);
    let config = fixture.config.clone();
    let connection = &fixture.connection;
    // job 的 worktree 登記在 worktree_root/<claim>/<job>/<attempt>（root daemon 的摘要只讀登記路徑）。
    let worktree = Path::new(&config.paths.worktree_root)
        .join(fixture.job.claim.as_ref())
        .join(job.job.as_ref())
        .join(job.attempt.to_string());
    fs::create_dir_all(&worktree).unwrap();
    wsd1_git(&worktree, &["init", "--quiet"]);
    fs::write(worktree.join("tracked.txt"), "base\n").unwrap();
    wsd1_git(&worktree, &["add", "--all"]);
    wsd1_git(&worktree, &["commit", "--quiet", "-m", "base"]);
    connection
        .execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, 100)",
            rusqlite::params![
                format!("{}:{}", job.job, job.attempt),
                job.job.as_ref(),
                job.attempt,
                fixture.job.claim.as_ref(),
                worktree.to_string_lossy()
            ],
        )
        .unwrap();
    // 裸 SQL 建立的登記補 witness 計數，否則 WP5 witness 會記 BreakGlass(DirectDb)。
    thala_store::write::witness_bump(connection, "worktrees", 1).unwrap();

    // launch manifest：worktree、租約 UID（探針規格與 harvest 都讀它）。
    let launch_path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.job, job.attempt))
        .join("launch.json");
    let mut launch: LaunchRecord = thala_daemon::envelope_io::read_json(&launch_path).unwrap();
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.uid_gid = Some((own, own));
    let home = Path::new(&config.paths.job_home_root).join(format!("{}@{}", job.job, job.attempt));
    launch.job_home = home.to_string_lossy().into_owned();
    let baseline: Vec<thala_domain::job::TrackedFileBaseline> = Vec::new();
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    thala_daemon::envelope_io::write_json_atomic(&launch_path, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(
        launch_path.parent().unwrap().join("baseline.json"),
        &baseline,
    )
    .unwrap();
    fixture.update_terminal(|terminal| {
        terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
            head_branch: None,
            head_commit: launch.launch_commit.clone(),
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: Default::default(),
            seed_digests_after: launch.seed_digests.clone(),
        });
    });

    // (1) UID 租約。
    connection
        .execute(
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
             VALUES (?1, 'reviewer', ?2, ?2, ?3, ?4, 1)",
            rusqlite::params![
                format!("{}:{}", job.job, job.attempt),
                own,
                job.job.as_ref(),
                job.attempt
            ],
        )
        .unwrap();
    thala_store::write::witness_bump(connection, "uid_leases", 1).unwrap();
    assert_eq!(
        thala_store::facts::load_uid_leases(connection, false)
            .unwrap()
            .len(),
        1
    );

    // (2) launch 白名單解析（launch.rs 以同一函式落 store）與 cred_grant 只授予該 job 的憑證。
    thala_daemon::launch::record_launch_allowlist_for_test(
        connection,
        &config,
        &job,
        &fixture.job.agent_model,
    )
    .expect("allowlist");
    let resolution = thala_store::facts::load_egress_resolutions(connection, Some(&job)).unwrap();
    assert_eq!(resolution.len(), 1, "白名單解析須落 store");
    fs::create_dir_all(&home).unwrap();
    let secret = b"m5-chain-claude-credential";
    let cache = Path::new(&config.paths.credential_cache_dir).join(relative);
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, secret).unwrap();
    let other = Path::new(&config.paths.credential_cache_dir).join(".codex/auth.json");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, b"m5-chain-codex-credential").unwrap();
    thala_daemon::cred_grant::materialize(connection, &config, &job).unwrap();
    assert_eq!(fs::read(home.join(relative)).unwrap(), secret);
    assert!(
        !home.join(".codex/auth.json").exists(),
        "只授予該 job harness 的憑證"
    );

    // (3) BeforeAgent：探針列與 worktree 摘要。
    let probe = fixture.runtime.root.path().join("clean-probe");
    fs::write(
        &probe,
        "#!/bin/sh\ncat >/dev/null\necho '{\"attempts\":0,\"denied\":0,\"leaked\":[],\"residue_found\":0}'\n",
    )
    .unwrap();
    chmod(&probe, 0o755);
    let before = thala_daemon::isolation_run::run_before_agent_probe_for_test(
        connection, &config, &job, &probe,
    )
    .expect("BeforeAgent 探針");
    assert_eq!(before.checkpoint, JobCheckpointKind::BeforeAgent);
    assert_eq!(before.uid, own);
    thala_daemon::worktree_digest::record_checkpoint(
        connection,
        &job,
        JobCheckpointKind::BeforeAgent,
        &worktree,
        &state,
        100,
    )
    .unwrap();

    // agent 期間：新建 0600 檔，並持有一條真的 loopback 連線（Core 的取樣器會在 /proc/net 看到）。
    let secret_file = worktree.join("agent-secret.txt");
    fs::write(&secret_file, "agent output\n").unwrap();
    chmod(&secret_file, 0o600);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let listen_addr = listener.local_addr().unwrap().to_string();
    let _client = TcpStream::connect(&listen_addr).unwrap();
    let _server_side = listener.accept().unwrap();

    // (4) 程序樹結束 → root daemon 的 `uid_lease::tick` 寫 AgentExited 探針與摘要並標記清除。
    common::wp10_harvest::confirm_synthetic_exit(&fixture);
    thala_daemon::uid_lease::test_set_live_pids(Some(Vec::new()));
    let _probe_override =
        thala_daemon::isolation_run::override_probe_binary_for_test(Some(probe.clone()));
    thala_daemon::uid_lease::tick(connection, &config).expect("tick");
    let probes = thala_store::facts::load_isolation_probes(connection).unwrap();
    assert!(
        probes
            .iter()
            .any(|p| p.job == job && p.checkpoint == JobCheckpointKind::AgentExited),
        "tick 須寫 AgentExited 探針列：{probes:?}"
    );
    let digests = thala_store::facts::load_worktree_digests(connection, Some(&job)).unwrap();
    assert!(
        digests
            .iter()
            .any(|d| d.checkpoint == JobCheckpointKind::AgentExited),
        "tick 須寫 AgentExited 摘要：{digests:?}"
    );
    assert_eq!(
        thala_daemon::isolation_run::job_isolation_verdict(connection, &job),
        IsolationVerdict::Clean
    );
    assert!(
        thala_daemon::uid_lease::processes_cleared(connection, &job).unwrap(),
        "探針與摘要之後才標記程序清除"
    );

    // (5) agent 結束後有人改 worktree → 真的 Core harvest 比對 BeforeHarvest 摘要。
    fs::write(worktree.join("after-agent.txt"), "outside change\n").unwrap();
    // root daemon 的下一個 tick 不得預寫 BeforeHarvest（rv5 #2：那是背景快取）；摘要只在 Core 請求時重算。
    thala_daemon::uid_lease::tick(connection, &config).expect("idle tick");
    let digests = thala_store::facts::load_worktree_digests(connection, Some(&job)).unwrap();
    assert!(
        digests
            .iter()
            .all(|d| d.checkpoint != JobCheckpointKind::BeforeHarvest),
        "沒有請求時不得有 BeforeHarvest 摘要：{digests:?}"
    );
    let stderr = fixture.collect_with_real_core_capturing_stderr();
    let reopened =
        thala_store::connection::open_read_only(Path::new(&config.paths.state_db)).unwrap();
    assert_eq!(
        fixture.result().outcome,
        JobOutcome::Failed(FailureClass::Sandbox),
        "{stderr}"
    );
    assert!(fixture.evidence().is_none(), "{stderr}");
    let interventions = wsd1_interventions(&reopened);
    assert_eq!(interventions.len(), 1, "{interventions:?}\n{stderr}");
    assert_eq!(interventions[0].0, "break_glass");
    assert_eq!(interventions[0].2, "[\"direct_workspace\"]");
    let doctors = thala_daemon::isolation_run::store_derived_doctor_entries(&reopened);
    assert!(
        doctors.iter().any(|entry| {
            entry.kind == DoctorKind::WorktreeChangedBeforeHarvest
                && entry.job.as_ref() == Some(&job)
        }),
        "{doctors:?}"
    );

    // (6) Core 每 tick 的取樣器寫入 egress_samples（真 /proc/net，歸因到租約 UID 的 job）。
    let samples = thala_store::facts::load_egress_samples(&reopened).unwrap();
    let sample = samples
        .iter()
        .find(|s| s.job.as_ref() == Some(&job) && s.remote_addr == listen_addr)
        .unwrap_or_else(|| panic!("Core 取樣器須寫入歸因到 job 的樣本：{samples:?}\n{stderr}"));
    assert_eq!(sample.uid, Some(own));
    let local = sample.local_addr.clone().expect("local addr");

    // (7) 外連判定：host 事件對到該樣本；白名單解析含迴路 → Clean，空白名單 → Violation。
    let event = EgressHostEventRecord {
        observed_unix_ms: sample.observed_unix_ms,
        container_addr: local,
        remote_addr: listen_addr.clone(),
        proto: "tcp".into(),
        sni: None,
        dns_qname: None,
        session: "chain".into(),
    };
    let window = (0, 4_000_000_000_000_u64);
    let resolved = &resolution[0];
    let verdict = |hosts: &BTreeSet<String>, ips: &BTreeSet<String>| {
        thala_daemon::trial_sampler::job_egress_verdict(
            &reopened,
            &job,
            window,
            std::slice::from_ref(&event),
            hosts,
            ips,
            &[],
            &BTreeSet::new(),
        )
        .unwrap()
    };
    assert_eq!(
        verdict(
            &resolved.hosts.iter().cloned().collect(),
            &resolved.ips.iter().cloned().collect()
        ),
        EgressVerdict::Clean
    );
    assert!(
        matches!(
            verdict(&BTreeSet::new(), &BTreeSet::new()),
            EgressVerdict::Violation { .. }
        ),
        "白名單外連線須判 Violation"
    );

    // (8) 結果已收取後租約釋放：HOME 與憑證不留殘留，UID 可重用。
    // 非 root 無法把 worktree chown 給 Core；清空 worktree_root 模擬「worktree 已不屬租約 UID」。
    fs::remove_dir_all(&config.paths.worktree_root).unwrap();
    fs::create_dir_all(&config.paths.worktree_root).unwrap();
    thala_daemon::uid_lease::tick(connection, &config).expect("release tick");
    assert!(
        thala_store::facts::load_uid_leases(connection, false)
            .unwrap()
            .is_empty(),
        "租約須釋放：{:?}",
        fs::read_to_string(state.join("daemon-doctor.json"))
    );
    assert!(!home.join(relative).exists(), "憑證須撤銷");
    assert!(!home.exists(), "job HOME 須清除");
    thala_daemon::uid_lease::test_set_live_pids(None);
}

// 接線（規格 §4.12「容器預設 true」）：容器預設設定必須開啟取樣器，否則 core_loop 的每 tick 取樣在
// 正式部署上永遠是 no-op，判定端恆為 NoSamples。
#[test]
fn m5_egr3_container_default_config_enables_egress_sampling() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let result = Command::new("python3")
        .arg(root.join("docker/generate-default-config.py"))
        .arg(root.join("crates/thala-daemon/harness"))
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).expect("default config loads");
    assert!(config.egress_sampling, "容器預設設定須開啟 egress_sampling");
}

/// WP18 root fixture: formal skill materialization plus lease_apply scopes each mount to its leased GID.
#[test]
#[ignore = "WP18: run in the root ci-test container to verify cross-UID skill-mount isolation"]
fn m5_iso_mount_two_leased_uids_cannot_read_each_others_skill_mount() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use thala_domain::ids::{JobId, Seq};
    use thala_domain::job::JobRef;

    assert!(
        thala_daemon::platform::unix::is_root(),
        "requires the root ci-test container"
    );

    let runtime = TestRuntime::new().unwrap();
    chmod(runtime.root.path(), 0o755);
    let mut config = daemon_config(&runtime).unwrap();
    config.deployment = thala_daemon::config::DeploymentKind::Container;

    let root = runtime.root.path();
    let skills_root = root.join("fixture-skills");
    let skill_cache_root = root.join("fixture-skill-cache");
    let mount_root = root.join("skill-mounts");
    fs::create_dir_all(skills_root.join("fixture-skill")).unwrap();
    fs::create_dir_all(&mount_root).unwrap();
    chmod(&mount_root, 0o755);
    config.paths.skill_mount_root = mount_root.display().to_string();
    // 正式 root 入口以 --read-only 執行，只有 /tmp（runtime.root）可寫；attempt objects 也放在 runtime 下。
    let attempt_objects_root = root.join("attempt-objects");
    fs::create_dir_all(&attempt_objects_root).unwrap();
    chmod(&attempt_objects_root, 0o755);
    config.paths.attempt_objects_root = attempt_objects_root.display().to_string();
    let candidate_test_root = root.join("candidate-test");
    fs::create_dir_all(&candidate_test_root).unwrap();
    chmod(&candidate_test_root, 0o755);
    config.paths.candidate_test_root = candidate_test_root.display().to_string();
    fs::write(
        skills_root.join("fixture-skill/SKILL.md"),
        "---\nname: fixture-skill\ndescription: Root fixture skill\n---\nFixture content.\n",
    )
    .unwrap();
    let snapshot =
        thala_daemon::skills::scan_skill_root(&skills_root, &skill_cache_root, Seq(1)).unwrap();
    assert_eq!(snapshot.valid_digests().len(), 1);

    let uid_a = 24_100;
    let uid_b = 24_101;
    let connection = thala_store::connection::open_in_memory().unwrap();
    connection
        .execute_batch(&format!(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{{}}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{{}}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
               VALUES ('claim-a', 'claim-a', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 2),
                      ('claim-b', 'claim-b', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                       'wf-1', 1, 3);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                              agent_model, shell, stage_contract_digest, input_manifest_digest,
                              input_manifest_json, skill_list_digest, reservation_id,
                              generation, state, is_current, terminal_collected, created_seq)
               VALUES ('job-a', 1, 'claim-a', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-a', 0, 'terminal', 1, 1, 4),
                      ('job-b', 1, 'claim-b', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{{}}', 'd-skills', 'res-b', 0, 'terminal', 1, 1, 5);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
               VALUES ('job-a:1', 'builder', {uid_a}, {uid_a}, 'job-a', 1, 6),
                      ('job-b:1', 'builder', {uid_b}, {uid_b}, 'job-b', 1, 7);"
        ))
        .unwrap();

    let job_a = JobRef {
        job: JobId::from("job-a"),
        attempt: 1,
    };
    let job_b = JobRef {
        job: JobId::from("job-b"),
        attempt: 1,
    };
    for job in [&job_a, &job_b] {
        let mount = mount_root.join(format!("{}@{}", job.job, job.attempt));
        thala_daemon::skills::materialize_skills(
            &skill_cache_root,
            &skills_root,
            &mount,
            job.clone(),
            &snapshot,
        )
        .expect("materialize pinned skill snapshot through the production path");
        thala_daemon::uid_lease::lease_apply(&connection, &config, job)
            .expect("apply the active UID lease through the production path");
    }

    let mount_a = mount_root.join("job-a@1");
    let mount_b = mount_root.join("job-b@1");
    let file_a = mount_a.join("fixture-skill/SKILL.md");
    let file_b = mount_b.join("fixture-skill/SKILL.md");
    for (mount, gid) in [(&mount_a, uid_a), (&mount_b, uid_b)] {
        let metadata = fs::metadata(mount).unwrap();
        assert_eq!(metadata.uid(), 0);
        assert_eq!(metadata.gid(), gid);
        assert_eq!(metadata.permissions().mode() & 0o777, 0o550);
    }
    common::assert_access_as_uid(&file_a, "-r", uid_a, uid_a);
    common::assert_access_as_uid(&file_b, "-r", uid_b, uid_b);
    assert!(!common::access_as_uid(&file_b, "-r", uid_a, uid_a));
    assert!(!common::access_as_uid(&file_a, "-r", uid_b, uid_b));
}
