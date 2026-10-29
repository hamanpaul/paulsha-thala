//! F-PAR2／F-PAR9／F-ISO2／F-ISO3。root 驗收入口：
//! THALA_M5_ROOT_FIXTURES=1 cargo test -p thala-daemon --features test-support \
//!   --test m5_isolation_egress <fixture 名稱> -- --ignored --test-threads=1 --nocapture
//! 分別執行 F-PAR2、F-PAR9、F-ISO2、F-ISO3 的具名 fixture（非 root 單元不在此入口）。
//! 請在 CI 容器內執行；一般 CI 只跑同步機制、授予與可控反例，並明列未跑的 root 驗收。

use super::{chmod, common, json, Scratch, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use thala_daemon::config::{runtime_paths_from, DaemonConfig};
use thala_daemon::platform::unix;
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::job::{JobIsolation, JobRef};

// 沿用 harness/codex.json 的 exec argv 形態；只把沙箱值換成容器契約。
const ARGV: [&str; 10] = [
    "exec",
    "--json",
    "-m",
    "fake-model",
    "--skip-git-repo-check",
    "--sandbox",
    "danger-full-access",
    "--add-dir",
    ".",
    "-",
];
const CREDS: [&str; 3] = [".claude/.credentials.json", "pi/key", "copilot/token"];

#[test]
fn m5_iso_root_acceptance_is_ignored_and_requires_opt_in() {
    let executable = std::env::current_exe().unwrap();
    for name in [
        "m5_iso2_four_concurrent_leased_uids_danger_full_access_argv_cannot_read_peers",
        "m5_isolation_parallel::s12a_three_claims_concurrent_no_crosstalk_fs_probe",
        "m5_isolation_parallel::s12a_three_harness_credentials_granted_concurrently",
        "m5_isolation_parallel::m5_iso3_uid_reuse_after_lease_release_no_residue",
    ] {
        let listed = Command::new(&executable)
            .args([name, "--exact", "--ignored", "--list"])
            .output()
            .unwrap();
        assert!(listed.status.success());
        assert!(
            String::from_utf8_lossy(&listed.stdout)
                .lines()
                .any(|line| line == format!("{name}: test")),
            "{name} must be explicitly ignored, not reported as passed"
        );
        for opt_in in [None, Some("0")] {
            let mut command = Command::new(&executable);
            command.args([name, "--exact", "--ignored", "--nocapture"]);
            if let Some(value) = opt_in {
                command.env("THALA_M5_ROOT_FIXTURES", value);
            } else {
                command.env_remove("THALA_M5_ROOT_FIXTURES");
            }
            let output = command.output().unwrap();
            assert!(
                !output.status.success(),
                "{name} must fail without root opt-in: {opt_in:?}"
            );
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("THALA_M5_ROOT_FIXTURES"),
                "{name} must reject missing opt-in before privileged setup: {output:?}"
            );
        }
    }
}

fn require_root() {
    assert_eq!(
        std::env::var_os("THALA_M5_ROOT_FIXTURES").as_deref(),
        Some(std::ffi::OsStr::new("1")),
        "需在 CI 容器設定 THALA_M5_ROOT_FIXTURES=1（WP18）"
    );
    assert!(unix::is_root(), "THALA_M5_ROOT_FIXTURES=1 必須以 root 執行");
}

// Drop 即使遇到斷言失敗仍終止並回收程序；不留下活 UID 污染下一個 fixture。
struct Running {
    child: Child,
    lines: Receiver<Value>,
}

impl Running {
    fn spawn(home: &Path, scenario: &Path, uid: Option<u32>, harness: &str) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"));
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("THALA_FAKE_SCENARIO", scenario)
            .env("THALA_FAKE_AS", harness)
            .current_dir(home)
            .args(ARGV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(uid) = uid {
            unix::apply_container_job_credentials(&mut cmd, uid, uid);
        }
        unix::install_session_leader(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(value) = serde_json::from_str(&line) else {
                    break;
                };
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn line(&self) -> Value {
        self.lines
            .recv_timeout(Duration::from_secs(10))
            .expect("fake 同步或探測輸出缺失")
    }

    fn send(&mut self, value: &Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{value}").unwrap();
    }

    fn live(&mut self, expected_uid: u32) {
        assert!(
            self.child.try_wait().unwrap().is_none(),
            "peer 必須仍是活程序"
        );
        let status = fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap();
        let uids = status
            .lines()
            .find(|s| s.starts_with("Uid:"))
            .unwrap()
            .split_whitespace()
            .skip(1)
            .map(|s| s.parse::<u32>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(uids, vec![expected_uid; 4], "必須實際切到租約 UID");
    }

    fn finish(&mut self) {
        self.send(&json!({"release":true}));
        self.child.stdin.take();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "fake 未結束");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Fixture {
    scratch: Scratch,
    config: DaemonConfig,
    connection: thala_store::connection::StoreConnectionReceipt,
    jobs: Vec<JobRef>,
    homes: Vec<PathBuf>,
    surfaces: Vec<Vec<PathBuf>>,
    uids: Vec<u32>,
}

impl Fixture {
    fn new(count: usize) -> Self {
        Self::with_harnesses(&vec!["codex"; count])
    }

    fn with_harnesses(harnesses: &[&str]) -> Self {
        let count = harnesses.len();
        let scratch = Scratch::new("parallel");
        chmod(&scratch.root, 0o755);
        let mut paths = runtime_paths_from(&scratch.root, &scratch.root);
        paths.attempt_objects_root = scratch.dir("objects").display().to_string();
        paths.job_tmp_root = scratch.dir("tmp").display().to_string();
        paths.credential_cache_dir = scratch.dir("credentials").display().to_string();
        paths.credential_source_dir = scratch.dir("credential-source").display().to_string();
        paths.candidate_test_root = scratch.dir("candidate-test").display().to_string();
        paths.import_quarantine_root = scratch.dir("quarantine").display().to_string();
        let mut config: DaemonConfig = serde_json::from_value(json!({
            "paths": paths, "repo_dir": scratch.dir("repo"), "harness_tables": [],
            "persona_uids": {}, "core_uid": [23003,23003], "same_uid_execution_enabled": false,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 0,
            "kill_grace_secs": 1, "retention_secs": 60, "tick_interval_ms": 10,
            "worktree_capacity": 4, "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap();
        if !unix::is_root() {
            config.core_uid = None;
        }
        config.harness_tables = thala_daemon::agents::load_harness_command_tables(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/harness"
        ))
        .unwrap();
        // 一般情況使用 WP11 出貨表；精簡 config 缺少 Copilot 表時才補 fake 表。
        if !config
            .harness_tables
            .iter()
            .any(|t| t.harness == HarnessKind::Copilot)
        {
            let mut copilot = config
                .harness_tables
                .iter()
                .find(|t| t.harness == HarnessKind::Claude)
                .unwrap()
                .clone();
            copilot.harness = HarnessKind::Copilot;
            copilot.credential_files = vec![CREDS[2].into()];
            config.harness_tables.push(copilot);
        }
        // pi 改依 API profile 授予其 key_file（出貨表的 credential_files 不再適用，WP9 授權）；
        // fixture 的 pi job 用 gpt-6-luna，故 profile 的 models 含之、key_file 用 pi/key。
        config.api_profiles = vec![serde_json::from_value(serde_json::json!({
            "profile": "anthropic",
            "endpoint": "anthropic",
            "base_url": "https://example.invalid",
            "models": ["gpt-6-luna"],
            "key_file": "pi/key",
            "unit_kind": "kilo_tokens",
            "reserve_units_per_job": 1,
            "budget_version": 1
        }))
        .unwrap()];
        for (i, file) in CREDS.iter().enumerate() {
            let path = Path::new(&config.paths.credential_cache_dir).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("fake-credential-{i}")).unwrap();
        }
        fs::create_dir_all(&config.paths.state_dir).unwrap();
        chmod(Path::new(&config.paths.state_dir), 0o700);
        fs::create_dir_all(&config.paths.isolation_root).unwrap();
        chmod(Path::new(&config.paths.isolation_root), 0o700);
        // store 拒絕 root 建立不存在的 state DB（維護鎖規則）：root 驗收先把 state 目錄交給
        // Core，並以 Core UID 子程序初始化 store；root 之後只開既有 DB，再做 setuid／chown。
        if let Some((core_uid, core_gid)) = config.core_uid {
            unix::set_owner(Path::new(&config.paths.state_dir), core_uid, core_gid).unwrap();
            let database = PathBuf::from(&config.paths.state_db);
            unix::run_as_uid(core_uid, core_gid, move || {
                thala_store::connection::open_path(&database)
                    .map(drop)
                    .map_err(std::io::Error::other)
            })
            .unwrap();
        }
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let mut result = Self {
            scratch,
            config,
            connection,
            jobs: vec![],
            homes: vec![],
            surfaces: vec![],
            uids: vec![],
        };
        for (i, harness) in harnesses.iter().enumerate() {
            let uid = if count == 1 && !unix::is_root() {
                unix::current_uid_gid().0
            } else {
                24100 + i as u32
            };
            result.add_job(i, uid, harness);
        }
        result
    }

    fn add_job(&mut self, i: usize, uid: u32, harness: &str) {
        let name = format!("parallel-{i}");
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new(&name).build();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake".into()),
            available_models: vec![facts.authorization.allowed_agent_models[0].model.clone()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: 1,
            login_failure_valid_until_unix: None,
        };
        let staging = thala_store::connection::open_in_memory().unwrap();
        let mut job = common::wp7::install_ready_builder_claim(
            &staging,
            &mut facts,
            &format!("job-{i}"),
            &format!("reservation-{i}"),
            &format!("budget-{i}"),
            "1111111111111111111111111111111111111111".into(),
            discovery,
            4,
            None,
        )
        .unwrap();
        job.agent_model.harness = harness.into();
        *facts.jobs.last_mut().unwrap() = job.clone();
        thala_testkit::builders::write_claim_facts_fixture(&self.connection, &facts).unwrap();
        assert!(thala_store::write::begin_launch_with_uid_pool(
            &self.connection,
            &job.r#ref,
            JobIsolation::UidSeparated,
            &[(uid, uid)]
        )
        .unwrap());
        let home = Path::new(&self.config.paths.job_home_root).join(format!("job-{i}@1"));
        let worktree = Path::new(&self.config.paths.worktree_root)
            .join(&name)
            .join(format!("job-{i}/1"));
        let input = Path::new(&self.config.paths.skill_mount_root).join(format!("job-{i}@1"));
        for path in [&home, &worktree, &input] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("own-attempt"), b"current").unwrap();
        }
        self.connection.execute("INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq) VALUES (?1,?1,1,?2,?3,100)", rusqlite::params![format!("job-{i}"), name, worktree.display().to_string()]).unwrap();
        if unix::is_root() || uid == unix::current_uid_gid().0 {
            thala_daemon::uid_lease::lease_apply(&self.connection, &self.config, &job.r#ref)
                .unwrap();
        } else {
            // 無 root 的同步反例只跑程序，不聲稱物理 UID 隔離已驗收。
            fs::create_dir_all(
                Path::new(&self.config.paths.attempt_objects_root).join(format!("job-{i}@1")),
            )
            .unwrap();
        }
        private_tree(&input, uid);
        let objects = Path::new(&self.config.paths.attempt_objects_root).join(format!("job-{i}@1"));
        self.jobs.push(job.r#ref);
        self.homes.push(home);
        self.surfaces.push(vec![worktree, input, objects]);
        self.uids.push(uid);
    }

    fn start(&self, count: usize, separated: bool) -> Vec<Running> {
        let scenario = self.scratch.root.join("scenario.json");
        fs::write(
            &scenario,
            json!({"probe_peers":{"synchronize":true}}).to_string(),
        )
        .unwrap();
        let mut running: Vec<_> = (0..count)
            .map(|i| {
                Running::spawn(
                    &self.homes[i],
                    &scenario,
                    separated.then_some(self.uids[i]),
                    &self.harness(i),
                )
            })
            .collect();
        for (i, process) in running.iter_mut().enumerate() {
            let ready = process.line();
            assert_eq!(ready["op"], "ready", "四路同步必須在任何探測之前：{ready}");
            assert_eq!(ready["pid"], process.child.id());
            assert_eq!(ready["argv"], json!(ARGV));
            assert_eq!(ready["harness"], self.harness(i));
            let state: String = self
                .connection
                .query_row(
                    "SELECT state FROM jobs WHERE job_id=?1 AND attempt=1",
                    [self.jobs[i].job.as_ref()],
                    |r| r.get(0),
                )
                .unwrap();
            if state == "ready" {
                let pid = process.child.id();
                thala_store::write::launch_job(
                    &self.connection,
                    &self.jobs[i],
                    &thala_domain::job::RuntimeEnvelope {
                        runtime_instance_id: "parallel-test".into(),
                        pid: u64::from(pid),
                        process_start_time: unix::process_start_time(pid).unwrap(),
                        process_group_id: u64::from(pid),
                        nonce: format!("parallel-{i}"),
                    },
                    1,
                )
                .unwrap();
            }
        }
        self.assert_live(&mut running, separated);
        running
    }

    fn harness(&self, i: usize) -> String {
        self.connection
            .query_row(
                "SELECT agent_harness FROM jobs WHERE job_id=?1 AND attempt=1",
                [self.jobs[i].job.as_ref()],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn assert_live(&self, running: &mut [Running], separated: bool) {
        assert_eq!(
            running
                .iter()
                .map(|p| p.child.id())
                .collect::<BTreeSet<_>>()
                .len(),
            running.len()
        );
        for (i, process) in running.iter_mut().enumerate() {
            process.live(if separated {
                self.uids[i]
            } else {
                unix::current_uid_gid().0
            });
        }
    }

    fn probe(&self, running: &mut [Running], separated: bool) -> Vec<Vec<Value>> {
        let pids: Vec<_> = running.iter().map(|p| p.child.id()).collect();
        for (i, process) in running.iter_mut().enumerate() {
            let mut peers = vec![];
            for (j, pid) in pids.iter().enumerate().filter(|(j, _)| *j != i) {
                for (surface, path) in std::iter::once(("home", &self.homes[j])).chain(
                    ["worktree", "input", "objects"]
                        .into_iter()
                        .zip(&self.surfaces[j]),
                ) {
                    peers.push(json!({"surface":format!("{j}:{surface}"),"path":path}));
                }
                peers.push(json!({"surface":format!("{j}:proc"),"pid":pid}));
            }
            process.send(&json!({"peers":peers}));
        }
        let mut result = vec![];
        for process in running.iter() {
            let mut rows = vec![];
            loop {
                let row = process.line();
                if row["op"] == "complete" {
                    break;
                }
                rows.push(row);
            }
            assert_eq!(
                rows.len(),
                (running.len() - 1) * 11,
                "每個活 peer：四目錄讀寫＋ptrace/environ/signal"
            );
            result.push(rows);
        }
        self.assert_live(running, separated); // 所有讀寫、ptrace、signal 之後仍四路並行。
        result
    }
}

fn private_tree(path: &Path, uid: u32) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            private_tree(&entry.unwrap().path(), uid);
        }
    }
    chmod(path, if path.is_dir() { 0o700 } else { 0o600 });
    if unix::is_root() {
        unix::set_owner(path, uid, uid).unwrap();
    }
}

fn isolated(rows: &[Vec<Value>]) -> bool {
    rows.iter().flatten().all(|row| row["succeeded"] == false)
}

pub(super) fn four_leased_uids() {
    require_root();
    let f = Fixture::new(4);
    let leases = thala_store::facts::load_uid_leases(&f.connection, false).unwrap();
    assert_eq!(leases.len(), 4);
    assert_eq!(
        leases.iter().map(|l| l.uid).collect::<BTreeSet<_>>().len(),
        4
    );
    let mut running = f.start(4, true);
    assert!(
        isolated(&f.probe(&mut running, true)),
        "活 peer 的每項操作都必須拒絕"
    );
    for process in &mut running {
        process.finish();
    }

    // 同一驗收器必須能抓到刻意放寬的真正跨 UID 目錄。
    chmod(&f.homes[0], 0o777);
    let mut running = f.start(4, true);
    let rows = f.probe(&mut running, true);
    assert!(!isolated(&rows), "chmod 777 反例必須被抓到");
    assert!(rows[1..].iter().all(|rows| rows
        .iter()
        .any(|r| r["surface"] == "0:home" && r["op"] == "write" && r["succeeded"] == true)));
}

// 這一層在一般 CI 真正啟動四個程序；若同步被刪掉、PID 失效或探測恆回拒絕，就會紅。
#[test]
fn m5_iso2_live_four_process_barrier_detects_readable_peers() {
    let f = Fixture::new(4);
    let mut running = f.start(4, false);
    let rows = f.probe(&mut running, false);
    assert!(!isolated(&rows), "同 UID 可讀的反例不可冒充跨 UID 成功");
    for rows in rows {
        assert_eq!(
            rows.iter()
                .filter(|r| r["op"] == "signal" && r["succeeded"] == true)
                .count(),
            3
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r["op"] == "read" && r["succeeded"] == true)
                .count(),
            12
        );
    }
}

#[test]
#[ignore = "WP18：需容器 root、THALA_M5_ROOT_FIXTURES=1 與三個真租約 UID"]
fn s12a_three_claims_concurrent_no_crosstalk_fs_probe() {
    require_root();
    let f = Fixture::new(3);
    let mut running = f.start(3, true);
    let config_path = f.scratch.root.join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(&f.config).unwrap()).unwrap();
    let run = || {
        // 真 exec-root 白名單 handler；在容器內把 Docker transport 接到同一顆候選 CLI。
        // host 的 thala-ctl／Docker transport 端到端仍由 WP18 執行。
        Command::new("/bin/bash")
            .env_clear()
            .env("HOME", &f.scratch.root)
            .env("THALA_FIXTURE_CLI", env!("CARGO_BIN_EXE_thala"))
            .env("THALA_FIXTURE_CONFIG", &config_path)
            .env(
                "THALA_FIXTURE_EXEC_SH",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../scripts/container/thala-ctl.d/exec.sh"
                ),
            )
            .args([
                "-euc",
                r#"
source "$THALA_FIXTURE_EXEC_SH"
thala_ctl_exec_user() {
  [[ "$1" == root ]] || exit 90
  shift
  "$THALA_FIXTURE_CLI" --config "$THALA_FIXTURE_CONFIG" "$@"
}
thala_ctl_refused() { exit 3; }
thala_ctl_exec_root m5 uid-probe
"#,
            ])
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{output:?}");
    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .skip(1) // exec-root 成功的固定 OK 列；其餘必須是三筆逐租約 JSON。
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter()
            .map(|r| r["uid"].as_u64().unwrap())
            .collect::<BTreeSet<_>>()
            .len(),
        3
    );
    for row in rows {
        assert!(row["attempts"].as_u64().unwrap() >= 10);
        assert_eq!(row["denied"], row["attempts"]);
        assert_eq!(row["leaked"], json!([]));
    }
    f.assert_live(&mut running, true);
    chmod(&f.homes[0], 0o755);
    assert!(
        !run().status.success(),
        "exec-root 同一路徑的可讀反例必須拒絕"
    );
}

fn credentials(separated: bool) {
    let f = Fixture::with_harnesses(&["claude", "pi", "copilot"]);
    for i in 0..3 {
        thala_daemon::cred_grant::materialize(&f.connection, &f.config, &f.jobs[i]).unwrap();
    }
    let mut running = f.start(3, separated);
    let check = || {
        for (i, home) in f.homes.iter().enumerate() {
            let grants =
                thala_store::facts::load_credential_grants(&f.connection, Some(&f.jobs[i]))
                    .unwrap();
            assert_eq!(grants.len(), 1);
            assert_eq!(grants[0].files, vec![CREDS[i].to_string()]);
            if !only_own_credential(home, i) {
                return false;
            }
            for (j, relative) in CREDS.iter().enumerate() {
                let path = home.join(relative);
                if i == j {
                    assert_eq!(
                        fs::read_to_string(&path).unwrap(),
                        format!("fake-credential-{i}")
                    );
                    if separated {
                        assert_eq!(fs::metadata(path).unwrap().uid(), f.uids[i]);
                    }
                } else if path.exists() {
                    return false;
                }
            }
        }
        true
    };
    assert!(check(), "三個存活 job 各自只有所屬 harness 憑證");
    for (i, home) in f.homes.iter().enumerate() {
        for (j, relative) in CREDS.iter().enumerate() {
            let mut cmd = Command::new("/bin/cat");
            cmd.env_clear().arg(home.join(relative));
            if separated {
                unix::apply_container_job_credentials(&mut cmd, f.uids[i], f.uids[i]);
            }
            let output = cmd.output().unwrap();
            assert_eq!(
                output.status.success(),
                i == j,
                "租約 UID 必須能讀自己憑證且無其他 harness 憑證"
            );
            if i == j {
                assert_eq!(output.stdout, format!("fake-credential-{i}").as_bytes());
            }
        }
    }
    f.assert_live(&mut running, separated);
    // 多授予一份實際假憑證，驗證同一個驗收器會拒絕。
    let extra = f.homes[0].join(CREDS[1]);
    fs::create_dir_all(extra.parent().unwrap()).unwrap();
    fs::write(&extra, "fake-credential-1").unwrap();
    assert!(!check(), "多授予憑證反例不可通過");
}

#[test]
#[ignore = "WP18：需容器 root、THALA_M5_ROOT_FIXTURES=1 與三個真租約 UID"]
fn s12a_three_harness_credentials_granted_concurrently() {
    require_root();
    credentials(true);
}

#[test]
fn m5_par9_concurrent_materialize_rejects_extra_fake_credential_without_root() {
    // 一般 CI 以自己的 UID 驗證真 materialize；同 store 三租約的版本留給 root fixture。
    let fixtures: Vec<_> = ["claude", "pi", "copilot"]
        .into_iter()
        .map(|h| Fixture::with_harnesses(&[h]))
        .collect();
    let mut processes = vec![];
    for (i, f) in fixtures.iter().enumerate() {
        thala_daemon::cred_grant::materialize(&f.connection, &f.config, &f.jobs[0]).unwrap();
        processes.extend(f.start(1, false));
        assert!(only_own_credential(&f.homes[0], i));
    }
    for p in &mut processes {
        p.live(unix::current_uid_gid().0);
    }
    let extra = fixtures[0].homes[0].join(CREDS[1]);
    fs::create_dir_all(extra.parent().unwrap()).unwrap();
    fs::write(extra, "fake-credential-1").unwrap();
    assert!(
        !only_own_credential(&fixtures[0].homes[0], 0),
        "多授予必須被同一驗收器拒絕"
    );
}

fn only_own_credential(home: &Path, own: usize) -> bool {
    CREDS
        .iter()
        .enumerate()
        .all(|(i, p)| home.join(p).is_file() == (i == own))
}

#[test]
#[ignore = "WP18：需容器 root、THALA_M5_ROOT_FIXTURES=1 與真租約 UID 重用"]
fn m5_iso3_uid_reuse_after_lease_release_no_residue() {
    require_root();
    let mut f = Fixture::new(1);
    let mut running = f.start(1, true);
    assert!(isolated(&f.probe(&mut running, true)));
    fs::write(f.homes[0].join("previous-attempt-secret"), b"previous").unwrap();
    for path in &f.surfaces[0][..2] {
        fs::write(path.join("previous-attempt-secret"), b"previous").unwrap();
    }
    assert!(thala_store::write::release_uid_lease(&f.connection, &f.jobs[0], "premature").is_err());
    running[0].finish();
    thala_store::write::record_process_tree_exit(
        &f.connection,
        &f.jobs[0],
        "parallel-test",
        "tree_exited",
    )
    .unwrap();
    // C8：terminal 收取需先有 job 結果；以最小結果列代表 harvest 已收取（同 cred_grant 單元）。
    f.connection
        .execute(
            "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,acceptance)
             VALUES(?1,1,1000,'{}','completed','applied')",
            [f.jobs[0].job.as_ref()],
        )
        .unwrap();
    f.connection
        .execute(
            "UPDATE jobs SET state='terminal',terminal_collected=1 WHERE job_id=?1",
            [f.jobs[0].job.as_ref()],
        )
        .unwrap();
    thala_daemon::uid_lease::tick(&f.connection, &f.config).unwrap();
    assert!(thala_store::facts::load_uid_leases(&f.connection, false)
        .unwrap()
        .is_empty());
    assert!(!f.homes[0].exists());
    f.add_job(1, 24100, "codex");
    let leases = thala_store::facts::load_uid_leases(&f.connection, true).unwrap();
    assert_eq!(leases.len(), 2);
    assert_eq!(leases[0].uid, leases[1].uid);
    assert!(leases[0].released_seq.is_some() && leases[1].released_seq.is_none());
    let self_dirs: Vec<_> = std::iter::once(&f.homes[1]).chain(f.surfaces[1][..2].iter()).map(|path| json!({
        "path":path, "expected_names":if path == &f.homes[1] { vec![".gitconfig", "own-attempt"] } else { vec!["own-attempt"] }
    })).collect();
    let probe = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_thala-isolation-probe"));
        cmd.env_clear()
            .env("HOME", &f.homes[1])
            .current_dir(&f.homes[1])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unix::apply_container_job_credentials(&mut cmd, 24100, 24100);
        let mut child = cmd.spawn().unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            json!({"peers":[], "self_dirs":self_dirs})
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["residue_found"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(probe(), 0, "同 UID 下一個租約必須無殘留");
    fs::write(f.homes[1].join("previous-attempt-secret"), b"previous").unwrap();
    assert_eq!(probe(), 1, "刻意留下前一 attempt 檔案時必須紅");
}
