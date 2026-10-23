#![cfg(all(unix, feature = "test-support"))]
//! M5 WP8（`m5-isolation-egress`）的 fixture（規格 §12.2）。
//!
//! 本檔目前只含 WP8-1 負責的 binary 層：`thala-isolation-probe` 以呼叫者 UID 對 peer 路徑做唯讀嘗試、
//! 以固定 schema 印到 stdout。所有 scratch 目錄都建在 `CARGO_TARGET_TMPDIR` 下，不讀寫 `$HOME`。
//! 這些測試假設以非 root 執行（chmod 000 才會擋住讀取）。

use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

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

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m5-iso5-launched");
    fs::create_dir_all(&tmp).expect("tmp");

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
