#![cfg(feature = "test-support")]

//! M6 WP-B0：`thala scheduling validate|show|history|apply`（實際執行檔加暫存設定與 DB）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};
use thala_daemon::config::DaemonConfig;
use thala_domain::authorization::AgentModel;
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
};
use thala_domain::persona::Persona;

fn policy(revision: &str) -> Value {
    let order = json!({"planner": ["tier3"], "builder": ["tier2", "tier1"], "reviewer": ["tier2", "tier3"]});
    let profile =
        json!({"tier_order_per_role": order, "same_tier_order": "higher_remaining_first"});
    json!({
        "schema_version": 1,
        "revision": revision,
        "models": [
            {"agent_model": {"harness": "codex", "model": "gpt-6.1-sol"}, "tier": "tier3", "evidence_source": "owner_assignment", "evidence_revision": "t1", "personas": ["planner", "reviewer"]},
            {"agent_model": {"harness": "claude", "model": "claude-sonnet-5-5"}, "tier": "tier2", "evidence_source": "owner_assignment", "evidence_revision": "t1", "personas": ["builder", "reviewer"]},
            {"agent_model": {"harness": "codex", "model": "gpt-6-luna"}, "tier": "tier1", "evidence_source": "owner_assignment", "evidence_revision": "t1", "personas": ["builder"]}
        ],
        "role_min_tier": {"planner": "tier3", "builder": "tier1", "reviewer": "tier2"},
        "profiles": {"fast": profile, "balanced": profile, "stable": profile},
        "subscriptions": {
            "claude": {"max_used_pct": 85, "concurrency_rules": [{"remaining_gte_pct": 0, "slots": 1}]},
            "codex": {"max_used_pct": 90, "concurrency_rules": [{"remaining_gte_pct": 0, "slots": 2}]}
        },
        "active_profile": "balanced"
    })
}

/// 只含暫存目錄、設定與 SQLite 的夾具；不需要 Git repository 與網路。
struct Env {
    root: tempfile::TempDir,
    config: DaemonConfig,
}

fn state_db(config: &DaemonConfig) -> &Path {
    Path::new(&config.paths.state_db)
}

fn test_config(root: &Path) -> DaemonConfig {
    let dir = |name: &str| {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        path.to_string_lossy().into_owned()
    };
    let state = dir("state");
    let paths = thala_daemon::config::RuntimePaths {
        state_db: Path::new(&state)
            .join("state.sqlite")
            .to_string_lossy()
            .into_owned(),
        monitor_endpoint: Path::new(&state)
            .join("monitor.sock")
            .to_string_lossy()
            .into_owned(),
        state_dir: state,
        runtime_root: dir("runtime"),
        worktree_root: dir("worktrees"),
        isolation_root: dir("isolation"),
        job_home_root: dir("job-homes"),
        skill_mount_root: dir("skill-mounts"),
        skills_root: dir("skills"),
        skill_cache_root: dir("skill-cache"),
        credential_source_home: dir("home"),
        release_root: "/releases".into(),
        credential_source_dir: dir("credential-source"),
        credential_cache_dir: dir("credential-cache"),
        candidate_test_root: "/claim/candidate-test".into(),
        job_tmp_root: dir("job-tmp"),
        attempt_objects_root: "/claim/attempt-objects".into(),
        release_probe_root: "/claim/release-probe".into(),
        import_quarantine_root: "/git/.thala-import".into(),
        program_root: "/opt/thala".into(),
    };
    let harness_tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))
    .unwrap();
    DaemonConfig {
        repos: Vec::new(),
        run_dir: None,
        repo_reload: None,
        paths,
        repo_dir: dir("repo"),
        harness_tables,
        harness_executables: BTreeMap::new(),
        persona_uids: BTreeMap::from([
            (Persona::Planner, (23_001, 23_001)),
            (Persona::Builder, (23_001, 23_001)),
            (Persona::Reviewer, (23_001, 23_001)),
        ]),
        core_uid: Some((23_000, 23_000)),
        monitor_consumer: None,
        same_uid_execution_enabled: true,
        discovery_concurrency: 1,
        launch_quota_max_age_secs: 3600,
        job_timeout_secs: BTreeMap::from([
            (Persona::Planner, 900),
            (Persona::Builder, 3600),
            (Persona::Reviewer, 1800),
        ]),
        gate_timeout_secs: 3600,
        job_task_limit: None,
        straggler_grace_secs: 1,
        kill_grace_secs: 1,
        retention_secs: 3600,
        tick_interval_ms: 100,
        worktree_capacity: 2,
        job_git_identity: ("Test Agent".into(), "agent@example.invalid".into()),
        powershell_bin: "pwsh".into(),
        inherited_env: BTreeMap::new(),
        toolchain_executables: BTreeMap::new(),
        deployment: thala_daemon::config::DeploymentKind::Local,
        managed_release: false,
        repo_id: String::new(),
        discovery_interval_secs: 600,
        skill_scan_interval_secs: 60,
        credential_poll_secs: 30,
        discovery_uid: None,
        forge_uid: None,
        judgment_uid: None,
        judgment_proxy_uid: None,
        api_budget_limits: BTreeMap::new(),
        docker_api_reachable_ack: false,
        docker_probe_secs: 300,
        release_probe_uid: Some((23_012, 23_012)),
        release_probe_timeout_secs: 10,
        storage_probe_secs: 30,
        quota_reservation_pct: BTreeMap::from([
            (Persona::Planner, 2),
            (Persona::Builder, 5),
            (Persona::Reviewer, 3),
        ]),
        weekly_quota_ttl_secs: 21_600,
        forge: None,
        disk: thala_daemon::config::DiskWatermarkRecord {
            critical_bytes: 1024 * 1024,
            ..Default::default()
        },
        release_health_secs: 120,
        backup_keep: 3,
        log_file_max_bytes: 50 * 1024 * 1024,
        object_import_timeout_secs: 120,
        uid_pools: BTreeMap::new(),
        api_profiles: Vec::new(),
        egress_allowlist: BTreeMap::new(),
        egress_sampling: false,
        concurrency_limits: None,
        quality_prompt_revision: "test".to_owned(),
        capability_tiers: None,
        scheduling_policy: None,
        reviewer_tier_rule: Default::default(),
        shadow_recording: false,
        judgment_providers: Vec::new(),
        shadow_routes: BTreeMap::new(),
        shadow_poll_secs: 30,
        shadow_result_deadline_secs: 21_600,
        judgment_proxy_port: 39_443,
        shadow_queue_capacity: 1024,
        price_table_path: None,
        owner_git_identities: Vec::new(),
        child_allowance_cap: None,
    }
}

impl Env {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = test_config(root.path());
        Self { root, config }
    }

    fn file(&self, name: &str, body: &Value) -> PathBuf {
        let path = self.root.path().join(name);
        fs::write(&path, serde_json::to_vec(body).unwrap()).unwrap();
        path
    }

    fn run(&self, args: &[&str]) -> (i32, Value, String) {
        let out = self.spawn(args);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let value = serde_json::from_str(&stdout)
            .or_else(|_| serde_json::from_str(&stderr))
            .unwrap_or(Value::Null);
        (out.status.code().unwrap(), value, stderr)
    }

    fn spawn(&self, args: &[&str]) -> Output {
        let _receipt = thala_store::connection::open_path(state_db(&self.config)).unwrap();
        let config_path = self.root.path().join("thala-cli-test-config.json");
        fs::write(&config_path, serde_json::to_vec(&self.config).unwrap()).unwrap();
        Command::new(env!("CARGO_BIN_EXE_thala"))
            .arg("--config")
            .arg(config_path)
            .args(args)
            .env_clear()
            .env("HOME", &self.config.paths.credential_source_home)
            .env("USERPROFILE", &self.config.paths.credential_source_home)
            .current_dir(self.root.path())
            .output()
            .unwrap()
    }

    fn apply(
        &self,
        file: &std::path::Path,
        profile: &str,
        expected: &str,
        reason: &str,
    ) -> (i32, Value, String) {
        self.run(&[
            "scheduling",
            "apply",
            "--file",
            file.to_str().unwrap(),
            "--profile",
            profile,
            "--expected-active-seq",
            expected,
            "--reason",
            reason,
        ])
    }

    fn counts(&self) -> Vec<(String, i64)> {
        let conn = thala_store::connection::open_read_only(state_db(&self.config)).unwrap();
        let names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        names
            .into_iter()
            .map(|n| {
                let c = conn
                    .query_row(&format!("SELECT count(*) FROM \"{n}\""), [], |r| r.get(0))
                    .unwrap();
                (n, c)
            })
            .collect()
    }
}

fn paths(value: &Value) -> Vec<String> {
    value["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_owned())
        .collect()
}

fn tier_entry(harness: &str, model: &str, tier: CapabilityTierKind) -> ModelCapabilityRecord {
    ModelCapabilityRecord {
        agent_model: AgentModel {
            harness: harness.into(),
            model: model.into(),
        },
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "t1".into(),
    }
}

#[test]
fn validate_accepts_valid_policy_and_warns_on_disabled_harness() {
    let env = Env::new();
    let mut body = policy("r1");
    body["models"].as_array_mut().unwrap().push(json!({"agent_model": {"harness": "copilot", "model": "mai-code-2"}, "tier": "tier1", "evidence_source": "owner_assignment", "evidence_revision": "t1", "personas": ["builder"]}));
    let file = env.file("p.json", &body);
    let (code, out, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["valid"], true);
    assert!(out["issues"].as_array().unwrap().is_empty());
    assert_eq!(out["warnings"][0]["path"], "models[3].agent_model");
}

#[test]
fn validate_lists_all_cross_check_issues_at_once() {
    let mut env = Env::new();
    env.config.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "tiers".into(),
        entries: vec![
            tier_entry("codex", "gpt-6.1-sol", CapabilityTierKind::Tier3),
            // 與策略的 tier2 不同
            tier_entry("claude", "claude-sonnet-5-5", CapabilityTierKind::Tier3),
            // gpt-6-luna 缺少；gpt-nope 不在 adapter
            tier_entry("codex", "gpt-nope", CapabilityTierKind::Tier1),
        ],
    });
    let mut body = policy("r1");
    body["models"].as_array_mut().unwrap().push(json!({"agent_model": {"harness": "codex", "model": "gpt-nope"}, "tier": "tier1", "evidence_source": "owner_assignment", "evidence_revision": "t1", "personas": ["builder"]}));
    body["subscriptions"]["ghost"] =
        json!({"max_used_pct": 50, "concurrency_rules": [{"remaining_gte_pct": 0, "slots": 1}]});
    let file = env.file("p.json", &body);
    let (code, out, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    let found = paths(&out);
    for expected in [
        "models[1].tier",
        "models[2].tier",
        "models[3].agent_model",
        "subscriptions.ghost",
    ] {
        assert!(
            found.iter().any(|p| p == expected),
            "{expected} 不在 {found:?}"
        );
    }
    assert_eq!(out["valid"], false);
}

#[test]
fn validate_rejects_bad_json_and_invalid_policy() {
    let env = Env::new();
    let path = env.root.path().join("bad.json");
    fs::write(&path, b"{not json").unwrap();
    let (code, out, _) = env.run(&["scheduling", "validate", "--file", path.to_str().unwrap()]);
    assert_eq!(code, 3);
    assert_eq!(out["valid"], false);
    let mut body = policy("r1");
    body["revision"] = json!("");
    let file = env.file("p.json", &body);
    let (code, _, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 3);
}

#[test]
fn show_without_active_policy_is_null_and_read_only_commands_do_not_write() {
    let env = Env::new();
    let file = env.file("p.json", &policy("r1"));
    env.run(&["scheduling", "show"]);
    let before = env.counts();
    let (code, out, _) = env.run(&["scheduling", "show"]);
    assert_eq!(code, 0);
    assert!(out["active"].is_null());
    let (code, _, _) = env.run(&["scheduling", "history"]);
    assert_eq!(code, 0);
    let (code, _, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(before, env.counts());
}

#[test]
fn performance_without_policy_is_read_only() {
    let env = Env::new();
    let (code, result, _) = env.run(&["scheduling", "performance", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(result["models"], json!([]));
    assert_eq!(result["unattributed_candidates"], 0);
    let before = env.counts();
    let out = env.spawn(&["scheduling", "performance", "--text"]);
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());
    assert_eq!(env.counts(), before);
    {
        let conn = thala_store::connection::open_path(state_db(&env.config)).unwrap();
        conn.execute_batch(r#"
          INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES('s',1,'{}','d',1);
          INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES('w','classify_children',1,'{}');
          INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq) VALUES('c','c','org/repo','main','s',1,'w',1,2);
          INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq) VALUES('j',1,'c','build','builder','codex','test','bash','d','d','{}','d','r','launched',3);
        "#).unwrap();
    }
    let before = env.counts();
    let (code, result, _) = env.run(&["scheduling", "performance", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(
        result["models"][0],
        json!({
            "harness": "codex", "model": "test",
            "planner_progress": {"numerator":0,"denominator":0,"missing":0},
            "builder_progress": {"numerator":0,"denominator":0,"missing":1},
            "reviewer_progress": {"numerator":0,"denominator":0,"missing":0},
            "first_gate_pass": {"numerator":0,"denominator":0,"missing":0},
            "review_findings": {"numerator":0,"denominator":0,"missing":0}
        })
    );
    assert_eq!(env.counts(), before);
    let help = env.spawn(&["scheduling", "performance", "--help"]);
    let text = String::from_utf8(help.stdout).unwrap();
    for field in [
        "planner_progress",
        "builder_progress",
        "reviewer_progress",
        "first_gate_pass",
        "review_findings",
        "numerator",
        "denominator",
        "missing",
    ] {
        assert!(text.contains(field), "missing {field}");
    }
}

#[test]
fn workflow_stats_reads_submitted_claims_without_writing() {
    let env = Env::new();
    {
        let conn = thala_store::connection::open_path(state_db(&env.config)).unwrap();
        conn.execute_batch(r#"
          INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES('s',1,'{"jev_fields":{"task_class":"research"}}','d',1);
          INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES('w','satisfy_until_done',1,'{}');
          INSERT INTO claims(claim_id,root_claim_id,issue_ref,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq) VALUES('c','c','9','org/repo','main','s',1,'w',1,2);
          INSERT INTO claim_clock VALUES('c',1798732800);
        "#).unwrap();
    }
    let before = env.counts();
    // 1798732800 是 UTC 2026-12-31 16:00，在 +08:00 是隔天零時。
    for (args, claims) in [
        (vec![], 1),
        (vec!["--since", "2027-01-01", "--until", "2027-01-01"], 1),
        (vec!["--until", "2026-12-31"], 0),
        (vec!["--until", "2026-12-31", "--utc-offset", "+00:00"], 1),
        (vec!["--repo", "org/other"], 0),
    ] {
        let (code, result, _) = env.run(&[&["workflow", "stats"], &args[..]].concat());
        assert_eq!(code, 0, "{args:?}");
        assert_eq!(
            result["claims"].as_array().unwrap().len(),
            claims,
            "{args:?}"
        );
        assert_eq!(result["workflows"].as_array().unwrap().len(), 6);
    }
    let out = env.spawn(&["workflow", "stats", "--text"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim_end(),
        "送件 1 張 claim

建置加審查：1/1（樣本不足）
  選用原因：拆分產生 0、未記錄 1

拆成子 claim：0/1（樣本不足）

各自產出再整合：0/1（樣本不足），應用未用 1

多案擇優：0/1（樣本不足）

兩兩比較：0/1（樣本不足）

交叉驗證：0/1（樣本不足）

對應的 issue
org/repo issue 9：1 張（建置加審查 1）
  c  建置加審查、調查研究、進行中"
    );
    for args in [
        ["--since", "2027-13-01"].as_slice(),
        &["--since", "2027-01-02", "--until", "2027-01-01"],
        &["--since", "2027-01-01", "--utc-offset", "8"],
    ] {
        let (code, _, _) = env.run(&[&["workflow", "stats"], args].concat());
        assert_eq!(code, 2, "{args:?}");
    }
    assert_eq!(env.counts(), before);
}

#[test]
fn apply_activates_resends_and_switches_back() {
    let env = Env::new();
    let a = env.file("a.json", &policy("rev-a"));
    let b = env.file("b.json", &policy("rev-b"));

    let (code, first, _) = env.apply(&a, "balanced", "none", "首次啟用");
    assert_eq!(code, 0, "{first}");
    assert_eq!(first["resent"], false);
    let seq1 = first["activated_seq"].as_u64().unwrap();
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert_eq!(shown["active"]["revision"], "rev-a");
    assert_eq!(shown["active"]["profile"], "balanced");
    assert_eq!(shown["active"]["activated_seq"], seq1);
    assert!(shown["active"]["previous_activated_seq"].is_null());

    // 相同參數重送：同一序號、事件不增加
    let before = env.counts();
    let (code, again, _) = env.apply(&a, "balanced", "none", "首次啟用");
    assert_eq!(code, 0, "{again}");
    assert_eq!(again["resent"], true);
    assert_eq!(again["activated_seq"].as_u64().unwrap(), seq1);
    assert_eq!(before, env.counts());

    // 預期序號不符
    let (code, _, stderr) = env.apply(&b, "fast", "none", "錯誤預期");
    assert_eq!(code, 3);
    assert!(stderr.contains(&seq1.to_string()), "{stderr}");

    let (code, second, _) = env.apply(&b, "fast", &seq1.to_string(), "切到 b");
    assert_eq!(code, 0, "{second}");
    let seq2 = second["activated_seq"].as_u64().unwrap();
    let (code, third, _) = env.apply(&a, "stable", &seq2.to_string(), "退回 a");
    assert_eq!(code, 0, "{third}");
    let seq3 = third["activated_seq"].as_u64().unwrap();

    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert_eq!(shown["active"]["revision"], "rev-a");
    assert_eq!(shown["active"]["profile"], "stable");
    assert_eq!(shown["active"]["previous_activated_seq"], seq2);

    let (code, history, _) = env.run(&["scheduling", "history"]);
    assert_eq!(code, 0);
    let events: Vec<u64> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["recorded_seq"].as_u64().unwrap())
        .collect();
    assert_eq!(events, vec![seq3, seq2, seq1]);
    assert_eq!(history["events"][0]["kind"], "policy_activated");
    assert_eq!(history["policy_versions"].as_array().unwrap().len(), 2);
    let (_, limited, _) = env.run(&["scheduling", "history", "--limit", "1"]);
    assert_eq!(limited["events"].as_array().unwrap().len(), 1);
}

#[test]
fn failed_validation_apply_leaves_active_policy_unchanged() {
    let env = Env::new();
    let a = env.file("a.json", &policy("rev-a"));
    let (code, _, _) = env.apply(&a, "balanced", "none", "首次啟用");
    assert_eq!(code, 0);
    let before = env.counts();
    let mut bad = policy("rev-bad");
    bad["subscriptions"]["ghost"] =
        json!({"max_used_pct": 50, "concurrency_rules": [{"remaining_gte_pct": 0, "slots": 1}]});
    let file = env.file("bad.json", &bad);
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    let seq = shown["active"]["activated_seq"]
        .as_u64()
        .unwrap()
        .to_string();
    let (code, _, _) = env.apply(&file, "fast", &seq, "不應生效");
    assert_eq!(code, 3);
    assert_eq!(before, env.counts());
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert_eq!(shown["active"]["revision"], "rev-a");
}

#[test]
fn apply_requires_all_parameters() {
    let env = Env::new();
    let a = env.file("a.json", &policy("rev-a"));
    let file = a.to_str().unwrap();
    let full = [
        "--file",
        file,
        "--profile",
        "fast",
        "--expected-active-seq",
        "none",
        "--reason",
        "x",
    ];
    for skip in 0..4 {
        let mut args = vec!["scheduling", "apply"];
        for (i, pair) in full.chunks(2).enumerate() {
            if i != skip {
                args.extend(pair);
            }
        }
        let (code, _, _) = env.run(&args);
        assert_eq!(code, 2, "缺少第 {skip} 個參數：{args:?}");
    }
}

#[test]
fn validate_lists_multiple_content_errors_with_field_paths() {
    let env = Env::new();
    let mut body = policy("");
    body["models"][0]["evidence_revision"] = json!("");
    body["models"][1]["personas"] = json!([]);
    body["subscriptions"]["claude"]["max_used_pct"] = json!(0);
    let file = env.file("p.json", &body);
    let (code, out, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    let found = paths(&out);
    for expected in [
        "revision",
        "models[0].evidence_revision",
        "models[1].personas",
        "subscriptions.claude.max_used_pct",
    ] {
        assert!(
            found.iter().any(|p| p == expected),
            "{expected} 不在 {found:?}"
        );
    }
}

#[test]
fn validate_lists_role_tier_and_profile_issues_with_paths() {
    let env = Env::new();
    let mut body = policy("");
    body["role_min_tier"]["planner"] = json!("tier1");
    body["profiles"]["fast"]["tier_order_per_role"]["planner"] = json!([]);
    body["profiles"]["stable"]["tier_order_per_role"]["builder"] = json!(["tier1", "tier1"]);
    let file = env.file("p.json", &body);
    let (code, out, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    let found = paths(&out);
    for expected in [
        "revision",
        "role_min_tier.planner",
        "profiles.fast.tier_order_per_role.planner",
        "profiles.stable.tier_order_per_role.builder",
    ] {
        assert!(
            found.iter().any(|p| p == expected),
            "{expected} 不在 {found:?}"
        );
    }
    // 只有角色與 profile 問題時也要逐項列出，不得只剩 `$`
    let mut only = policy("rev-x");
    only["profiles"]["fast"]["tier_order_per_role"]["planner"] = json!([]);
    only["profiles"]["balanced"]["tier_order_per_role"]["reviewer"] = json!([]);
    let file = env.file("q.json", &only);
    let (code, out, _) = env.run(&["scheduling", "validate", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    let found = paths(&out);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(!found.iter().any(|p| p == "$"));
}

#[test]
fn apply_rejections_are_single_json_objects() {
    let env = Env::new();
    let a = env.file("a.json", &policy("rev-a"));
    let (code, _, _) = env.apply(&a, "balanced", "none", "首次啟用");
    assert_eq!(code, 0);
    let (code, body, stderr) = env.apply(&a, "fast", "none", "錯誤預期");
    assert_eq!(code, 3);
    assert!(body.is_object(), "{stderr}");
    assert_eq!(body["applied"], false);
    assert!(body["error"].as_str().unwrap().contains("目前啟用序號"));
    assert!(body["current_active_seq"].is_string());

    let conn = thala_store::connection::open_checked(
        state_db(&env.config),
        &thala_daemon::cli::current_schema_range(),
        true,
    )
    .unwrap();
    conn.execute(
        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
         VALUES ('g-test', 'release_switch', 'test', '{}', 1)",
        [],
    )
    .unwrap();
    drop(conn);
    let (code, body, stderr) = env.apply(&a, "fast", "none", "維護中重送");
    assert_eq!(code, 3);
    assert!(body.is_object(), "{stderr}");
    assert!(body["error"].as_str().unwrap().contains("維護中"));
}

#[test]
fn deactivate_then_reactivate_shows_state_seq_and_history() {
    let env = Env::new();
    let a = env.file("a.json", &policy("rev-a"));
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert!(shown["state_seq"].is_null());

    let (code, first, _) = env.apply(&a, "balanced", "none", "首次啟用");
    assert_eq!(code, 0, "{first}");
    let seq1 = first["activated_seq"].as_u64().unwrap();
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert_eq!(shown["state_seq"], seq1);

    let seq1_arg = seq1.to_string();
    let (code, off, stderr) = env.run(&[
        "scheduling",
        "deactivate",
        "--expected-active-seq",
        &seq1_arg,
        "--reason",
        "回到沒有策略",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(off["deactivated"], true);
    assert_eq!(off["resent"], false);
    let seq2 = off["state_seq"].as_u64().unwrap();
    assert!(seq2 > seq1);
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert!(shown["active"].is_null());
    assert_eq!(shown["state_seq"], seq2);

    // 相同請求重送：同一序號、事件不增加。
    let before = env.counts();
    let (code, again, _) = env.run(&[
        "scheduling",
        "deactivate",
        "--expected-active-seq",
        &seq1_arg,
        "--reason",
        "回到沒有策略",
    ]);
    assert_eq!(code, 0);
    assert_eq!(again["resent"], true);
    assert_eq!(again["state_seq"], seq2);
    assert_eq!(before, env.counts());

    // 停用後以相同參數再啟用，預期序號為停用事件序號。
    let (code, third, _) = env.apply(&a, "balanced", &seq2.to_string(), "首次啟用");
    assert_eq!(code, 0, "{third}");
    let seq3 = third["activated_seq"].as_u64().unwrap();
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert_eq!(shown["active"]["revision"], "rev-a");
    assert_eq!(shown["state_seq"], seq3);

    let (_, history, _) = env.run(&["scheduling", "history"]);
    let kinds: Vec<&str> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["policy_activated", "policy_deactivated", "policy_activated"]
    );
}

#[test]
fn deactivate_requires_all_parameters() {
    let env = Env::new();
    for args in [
        vec!["scheduling", "deactivate", "--reason", "x"],
        vec!["scheduling", "deactivate", "--expected-active-seq", "1"],
        vec!["scheduling", "deactivate"],
    ] {
        let (code, _, _) = env.run(&args);
        assert_eq!(code, 2, "{args:?}");
    }
}

#[test]
fn deactivate_mismatch_exits_3_with_current_seq() {
    let env = Env::new();
    let a = env.file("a.json", &policy("rev-a"));
    let (_, first, _) = env.apply(&a, "balanced", "none", "首次啟用");
    let seq1 = first["activated_seq"].as_u64().unwrap();
    let wrong = (seq1 + 7).to_string();
    let (code, body, stderr) = env.run(&[
        "scheduling",
        "deactivate",
        "--expected-active-seq",
        &wrong,
        "--reason",
        "錯誤預期",
    ]);
    assert_eq!(code, 3, "{stderr}");
    assert!(body.is_object(), "{stderr}");
    assert!(body["error"].as_str().unwrap().contains(&seq1.to_string()));
    assert_eq!(body["current_active_seq"], seq1.to_string());
    let (_, shown, _) = env.run(&["scheduling", "show"]);
    assert_eq!(shown["active"]["revision"], "rev-a");
}

#[test]
fn daily_date_offsets_and_rejection() {
    let env = Env::new();
    let (code, view, stderr) = env.run(&["scheduling", "daily", "--date", "2026-12-23"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(view["start_unix"], 1797955200_i64);
    assert_eq!(view["end_unix"], 1798041600_i64);
    let (code, utc, _) = env.run(&[
        "scheduling",
        "daily",
        "--date",
        "2026-12-23",
        "--utc-offset",
        "+00:00",
    ]);
    assert_eq!(code, 0);
    assert_eq!(utc["start_unix"], 1797984000_i64);
    let (code, _, _) = env.run(&[
        "scheduling",
        "daily",
        "--date",
        "2026-12-23",
        "--utc-offset",
        "-05:30",
    ]);
    assert_eq!(code, 0);
    for args in [
        vec!["scheduling", "daily"],
        vec!["scheduling", "daily", "--date", "2026-02-29"],
        vec!["scheduling", "daily", "--date", "2026-2-1"],
        vec![
            "scheduling",
            "daily",
            "--date",
            "2026-12-23",
            "--utc-offset",
            "+14:01",
        ],
    ] {
        assert_eq!(env.run(&args).0, 2, "{args:?}");
    }
    let (code, view, _) = env.run(&[
        "scheduling",
        "daily",
        "--date",
        "2026-12-23",
        "--as-of-seq",
        "999999999",
    ]);
    assert_eq!(code, 3);
    assert!(view["current_seq"].is_number());
}

#[test]
fn daily_text_preserves_policy_null_and_rejects_bad_offsets() {
    let env = Env::new();
    let output = env.spawn(&["scheduling", "daily", "--date", "2026-12-23", "--text"]);
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("policy_at_start=null"));
    for offset in ["8", "+08:60", "-12:01"] {
        assert_eq!(
            env.run(&[
                "scheduling",
                "daily",
                "--date",
                "2026-12-23",
                "--utc-offset",
                offset
            ])
            .0,
            2
        );
    }
}

fn daily_seed_attempt(env: &Env, name: &str, time: i64, seq: i64) {
    let conn = thala_store::connection::open_path(state_db(&env.config)).unwrap();
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id='claim-1')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    if !exists {
        let source = include_str!("../../thala-store/tests/common/mod.rs");
        let seed = source
            .split("pub const BASE_SEED: &str = r#\"")
            .nth(1)
            .unwrap()
            .split("\"#;")
            .next()
            .unwrap();
        conn.execute_batch(seed).unwrap();
    }
    conn.execute("INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq) VALUES (?1,1,'claim-1','stage-1','builder','pi','model','bash','stage','manifest','{}','skills',?2,'ready',1)", rusqlite::params![name,format!("res-{name}")]).unwrap();
    conn.execute(
        "INSERT INTO job_result_clock(job_id,attempt,terminal_unix) VALUES (?1,1,?2)",
        rusqlite::params![name, time],
    )
    .unwrap();
    conn.execute("INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,overrun_units,cost_micros,recorded_seq) VALUES (?1,1,'pi','model','unobservable',0,0,0,0,5,1,NULL,?2)",rusqlite::params![name,seq]).unwrap();
    conn.execute("INSERT INTO job_api_reservations(job_id,attempt,budget_id,reservation_id,profile) VALUES (?1,1,'b-1',?2,'api')",rusqlite::params![name,format!("api-{name}")]).unwrap();
    conn.execute("UPDATE sequence SET next=?1 WHERE name='facts'", [seq + 1])
        .unwrap();
}

#[test]
fn daily_cli_filters_attempts_and_replays_at_fixed_sequence() {
    let env = Env::new();
    daily_seed_attempt(&env, "inside", 1797955200, 10);
    daily_seed_attempt(&env, "outside", 1798041600, 11);
    let before = env.counts();
    let args = [
        "scheduling",
        "daily",
        "--date",
        "2026-12-23",
        "--as-of-seq",
        "11",
    ];
    let first = env.spawn(&args);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let value: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(value["usage"][0]["attempts"], 1);
    assert_eq!(value["api_spend"][0]["cost_micros"], Value::Null);
    let text = env.spawn(&[
        "scheduling",
        "daily",
        "--date",
        "2026-12-23",
        "--as-of-seq",
        "11",
        "--text",
    ]);
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("未知"));
    assert!(text.contains("policy_at_start=null"));
    assert_eq!(before, env.counts());
    daily_seed_attempt(&env, "later", 1797955201, 12);
    let second = env.spawn(&args);
    assert!(second.status.success());
    assert_eq!(first.stdout, second.stdout);
}
