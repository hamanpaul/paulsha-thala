//! WP14-25：`thala shadow audit`／`shadow export --since SEQ`（規格 §4.14、§10.3 第 5 點；F-SHD6、F-SHD7）。
//! 列由 store 既有寫入 API 建立；狀態、憑證與 env 值都是 tempdir 內的假值，不讀寫真實 `$HOME`、不連端點。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{json, Value};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::capability::{ShadowInputRecord, ShadowResultRecord};
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq, StageId};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
use thala_domain::judgment::{
    JudgmentInput, JudgmentPoint, JudgmentReply, JudgmentRequest, QualificationKey,
};
use thala_domain::judgment_provider::{
    JudgmentCallOutcomeKind, JudgmentProviderCallRecord, JudgmentProviderKind,
    JudgmentProxyEventRecord,
};
use thala_domain::persona::Persona;
use thala_store::write::{self, DispatchRecord};
use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

const PROCESS_ENV_VALUE: &str = "process-env-sentinel-77";
const INHERITED_ENV_VALUE: &str = "inherited-env-sentinel-88";
const SHORT_INHERITED_ENV_VALUE: &str = "1";
const PROVIDER_KEY_FILE: &str = "jev/key";
const EXTRA_KEY_FILE: &str = "extra/service-account.json";
const EXTRA_KEY_BASENAME: &str = "service-account.json";
const MATERIALIZED_SECRET: &str = "materialized-secret-sentinel-99";

struct Fixture {
    root: tempfile::TempDir,
    facts: ClaimFacts,
    budget: Budget,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut paths = thala_daemon::config::runtime_paths_from(root.path(), root.path());
        paths.credential_cache_dir = root.path().join("cred").to_string_lossy().into_owned();
        let config = json!({
            "paths": paths, "repo_dir": root.path().join("repo"), "harness_tables": [],
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 0,
            "kill_grace_secs": 1, "retention_secs": 60, "tick_interval_ms": 10,
            "worktree_capacity": 4, "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {
                "JOB_SHARED_ENV": INHERITED_ENV_VALUE,
                "JOB_SHORT_ENV": SHORT_INHERITED_ENV_VALUE,
            },
            "toolchain_executables": {},
            "deployment": "container",
            "judgment_providers": [
                {"provider_id": "jev", "credential_file": PROVIDER_KEY_FILE},
                {"provider_id": "extra", "credential_file": EXTRA_KEY_FILE},
            ],
        });
        fs::write(root.path().join("config.json"), config.to_string()).unwrap();
        fs::create_dir_all(root.path().join("cred/jev")).unwrap();
        fs::write(root.path().join("cred/jev/key"), MATERIALIZED_SECRET).unwrap();

        let db = PathBuf::from(paths.state_db.as_str());
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let connection = thala_store::connection::open_path(&db).unwrap();
        let mut facts = ClaimFactsBuilder::development_m3().build();
        facts.authorization.max_concurrent_jobs_global = 20;
        facts.authorization.max_concurrent_jobs_per_subscription = 20;
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let budget = Budget::new(
            BudgetId::from("wp14-25-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        write::insert_budget(&connection, &budget).unwrap();
        Self {
            root,
            facts,
            budget,
        }
    }

    fn connection(&self) -> thala_store::connection::StoreConnectionReceipt {
        let paths = thala_daemon::config::runtime_paths_from(self.root.path(), self.root.path());
        thala_store::connection::open_path(&PathBuf::from(paths.state_db.as_str())).unwrap()
    }

    fn job_home_root(&self) -> String {
        self.root
            .path()
            .join("job-homes")
            .to_string_lossy()
            .into_owned()
    }

    fn remove_credential_cache(&self) {
        fs::remove_dir_all(self.root.path().join("cred")).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", self.root.path().join("operator-home"))
            .env("THALA_HOST_ROOT", self.root.path().join("host-root"))
            .env("SHADOW_TEST_ENV", PROCESS_ENV_VALUE)
            .env("SHADOW_TEST_SHORT_ENV", "e")
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args(args)
            .output()
            .unwrap()
    }

    fn dispatch(&self, index: usize) {
        let connection = self.connection();
        write::dispatch_job(
            &connection,
            &dispatch_record(&self.facts, &self.budget, &format!("job-{index}")),
            100,
            10,
        )
        .unwrap();
    }

    fn input(&self, index: usize, actual: Value) -> ShadowInputRecord {
        let request = JudgmentRequest {
            point: JudgmentPoint::AgentModelSelection,
            claim: Some(self.facts.claim.id.clone()),
            input: JudgmentInput::AgentSelection {
                persona: Persona::Builder,
                eligible: vec![AgentModel {
                    harness: "claude".into(),
                    model: format!("haiku-{index}"),
                }],
            },
        };
        write::record_shadow_input(
            &self.connection(),
            &ShadowInputRecord {
                id: String::new(),
                claim: self.facts.claim.id.clone(),
                job: None,
                request_digest: Digest::of(&request),
                request,
                actual,
                feature_schema_revision: "f1".into(),
                recorded_unix: 100,
                recorded_seq: Seq(0),
            },
        )
        .unwrap()
        .unwrap()
    }

    fn answer(&self, shadow: &str, index: usize, value: Value) -> (Seq, Seq) {
        let connection = self.connection();
        let event = write::record_judgment_proxy_event(
            &connection,
            &JudgmentProxyEventRecord {
                event_id: String::new(),
                peer_addr: format!("127.0.0.1:{}", 40_000 + index),
                peer_uid: Some(23_013),
                target: Some("api.typesafe.ai:443".into()),
                refusal: None,
                upstream_local_addr: Some("172.17.0.2:5000".into()),
                upstream_remote_addr: Some("1.2.3.4:443".into()),
                opened_unix_ms: 1_000,
                closed_unix_ms: 1_200,
                bytes_up: 1,
                bytes_down: 1,
                recorded_seq: Seq(0),
            },
        )
        .unwrap();
        let (call, result) = write::record_judgment_shadow_result(
            &connection,
            &JudgmentProviderCallRecord {
                call_id: String::new(),
                provider_id: "jev".into(),
                kind: JudgmentProviderKind::Jev,
                shadow: shadow.into(),
                attempt: 1,
                outcome: JudgmentCallOutcomeKind::Answer,
                http_status: Some(200),
                started_unix_ms: 1_000,
                finished_unix_ms: 1_100,
                local_addr: Some(event.peer_addr.clone()),
                proxy_event: Some(event.event_id),
                endpoint_host: "api.typesafe.ai".into(),
                model: "jev-latest".into(),
                input_tokens: Some(11),
                output_tokens: Some(3),
                cost_micros: 5,
                cost_estimated: false,
                deferral: None,
                recorded_seq: Seq(0),
            },
            &ShadowResultRecord {
                shadow: shadow.into(),
                provider_id: "jev".into(),
                final_call: String::new(),
                requested: qualification(),
                reply: JudgmentReply::Answer {
                    value,
                    qualification: qualification(),
                },
                agrees: None,
                evaluated_unix: 200,
                recorded_seq: Seq(0),
            },
        )
        .unwrap();
        (call.recorded_seq, result.recorded_seq)
    }
}

fn qualification() -> QualificationKey {
    QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "d".into(),
        dataset_rev: "x".into(),
    }
}

fn dispatch_record(facts: &ClaimFacts, budget: &Budget, job_name: &str) -> DispatchRecord {
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap();
    let job = Job {
        r#ref: JobRef {
            job: JobId::from(job_name),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: plan.skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from(format!("reservation-{job_name}")),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let entry = |suffix: &str, kind| LedgerEntry {
        id: LedgerEntryId::from(format!("{suffix}-{job_name}")),
        budget: budget.id.clone(),
        reservation: job.reservation.clone(),
        kind,
        amount: Units(10),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    DispatchRecord {
        estimate: entry("estimate", LedgerKind::Estimate),
        reserve: entry("reserve", LedgerKind::Reserve),
        job,
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn succeed(output: Output) -> String {
    assert!(
        output.status.success(),
        "exit={:?} stderr={}",
        output.status.code(),
        stderr(&output)
    );
    stdout(&output)
}

/// 命中掃描：退出碼 3、stdout 完全空、stderr 也不帶命中內容。
fn assert_refused_without_fragment(output: &Output, sentinel: &str) {
    assert_eq!(output.status.code(), Some(3), "stderr={}", stderr(output));
    assert!(output.stdout.is_empty(), "stdout={}", stdout(output));
    assert!(
        !stderr(output).contains(sentinel),
        "stderr 洩漏命中內容：{}",
        stderr(output)
    );
}

/// F-SHD7 列管的值：job HOME、憑證路徑與檔名、程序與 job 的 env 值、物化憑證值，以及掃描器內建的三條規則。
fn listed_values(fixture: &Fixture) -> [String; 9] {
    [
        format!("{}/job-1/.config", fixture.job_home_root()),
        format!("讀取 {PROVIDER_KEY_FILE} 失敗"),
        format!("讀取 {EXTRA_KEY_BASENAME} 失敗"),
        PROCESS_ENV_VALUE.to_owned(),
        INHERITED_ENV_VALUE.to_owned(),
        MATERIALIZED_SECRET.to_owned(),
        "ghp_notarealtoken".to_owned(),
        "see /run/thala".to_owned(),
        "/var/lib/other".to_owned(),
    ]
}

fn selection_row(rows: &[Value]) -> &Value {
    rows.iter()
        .find(|row| row["point"] == "agent_model_selection")
        .unwrap()
}

#[test]
fn x8_shadow_audit_lists_coverage_and_disagreement() {
    let fixture = Fixture::new();
    for index in 0..10 {
        fixture.dispatch(index);
    }
    let shadows: Vec<String> = (0..9)
        .map(|index| fixture.input(index, json!("haiku")).id)
        .collect();
    for (index, shadow) in shadows.iter().take(7).enumerate() {
        let answer = if index < 5 { "haiku" } else { "sonnet" };
        fixture.answer(shadow, index, json!(answer));
    }

    let raw = succeed(fixture.run(&["shadow", "audit"]));
    assert!(!raw.contains("adopt") && !raw.contains("採用"), "{raw}");
    let rows: Vec<Value> = serde_json::from_str(&raw).unwrap();
    assert_eq!(rows.len(), 4, "每個 shadow 決策點一列");
    let row = selection_row(&rows);
    assert_eq!(row["decisions_total"], 10);
    assert_eq!(row["inputs_recorded"], 9);
    assert_eq!(row["missing_inputs"], 1);
    assert_eq!(row["results_recorded"], 7);
    assert_eq!(row["agreements"], 5);
    assert_eq!(row["disagreements"], 2);
    assert_eq!(row["pending_results"], 2);
    assert_eq!(row["provider_calls"], 7);
    assert_eq!(row["provider_cost_micros"], 35);
    assert_eq!(row["missing_results"], json!({}));
    assert_eq!(row["expired_by_deferral"], json!({}));
    // 補裁決 11-07：分組只在 daemon 記憶體，空 map 必須帶來源；inputs_dropped 在推導模式恆為 0。
    assert_eq!(row["pending_by_deferral"], json!({}));
    assert_eq!(row["pending_by_deferral_source"], "worker_memory");
    assert_eq!(row["inputs_dropped"], 0);
    assert_eq!(row["inputs_dropped_source"], "derive");

    let text = succeed(fixture.run(&["shadow", "audit", "--text"]));
    assert_eq!(text.lines().count(), 4, "{text}");
    let line = text
        .lines()
        .find(|line| line.starts_with("point=agent_model_selection "))
        .unwrap();
    for expected in [
        "decisions_total=10",
        "missing_inputs=1",
        "agreements=5",
        "disagreements=2",
        "pending_results=2",
        "provider_calls=7",
        "provider_cost_micros=35",
        "inputs_dropped=0",
        "inputs_dropped_source=derive",
        "pending_by_deferral_source=worker_memory",
        "分組僅 daemon 內可得，排查看 doctor",
    ] {
        assert!(line.contains(expected), "缺 {expected}：{line}");
    }
}

#[test]
fn x8_shadow_export_contains_no_secret_or_home_path() {
    // 乾淨列：匯出成功，只含白名單欄位，且不含任何列管值。
    let clean = Fixture::new();
    let first = clean.input(0, json!("haiku"));
    clean.input(1, json!("haiku"));
    clean.answer(&first.id, 0, json!("haiku"));
    let raw = succeed(clean.run(&["shadow", "export", "--since", "0"]));
    for forbidden in [
        MATERIALIZED_SECRET,
        PROCESS_ENV_VALUE,
        INHERITED_ENV_VALUE,
        PROVIDER_KEY_FILE,
        EXTRA_KEY_FILE,
        clean.job_home_root().as_str(),
        "authorization",
        "x-api-key",
        "local_addr",
    ] {
        assert!(!raw.contains(forbidden), "含 {forbidden}：{raw}");
    }
    let document: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(document["since"], 0);
    assert_eq!(document["secret_scan_skipped_files"], 0);
    assert_eq!(document["inputs"].as_array().unwrap().len(), 2);
    assert_eq!(document["results"].as_array().unwrap().len(), 1);
    let calls = document["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    let call_fields: BTreeSet<&str> = calls[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        call_fields,
        BTreeSet::from([
            "attempt",
            "call_id",
            "cost_estimated",
            "cost_micros",
            "deferral",
            "endpoint_host",
            "finished_unix_ms",
            "http_status",
            "input_tokens",
            "kind",
            "model",
            "outcome",
            "output_tokens",
            "provider_id",
            "recorded_seq",
            "shadow",
            "started_unix_ms",
        ])
    );
    let result = &document["results"][0];
    assert_eq!(result["shadow"], first.id.as_str());
    assert_eq!(result["reply_kind"], "answer");
    assert_eq!(result["answer"], "haiku");
    assert_eq!(result["agrees"], true);
    assert_eq!(result["qualification"], json!(qualification()));

    // 每一類列管值各自一個 fixture：列不可刪，且要證明單獨命中就足以拒絕。
    for index in 0..9 {
        let fixture = Fixture::new();
        let sentinel = listed_values(&fixture)[index].clone();
        fixture.input(0, json!({ "note": sentinel }));
        let output = fixture.run(&["shadow", "export", "--since", "0"]);
        assert_refused_without_fragment(&output, &sentinel);
        assert!(stderr(&output).contains("REFUSED"), "{sentinel}");
    }

    // 掃描必須涵蓋結果列與物件鍵，不只輸入列的字串值。
    let answer_value = Fixture::new();
    let input = answer_value.input(0, json!("haiku"));
    answer_value.answer(&input.id, 0, json!(PROCESS_ENV_VALUE));
    assert_refused_without_fragment(
        &answer_value.run(&["shadow", "export", "--since", "0"]),
        PROCESS_ENV_VALUE,
    );
    let object_key = Fixture::new();
    object_key.input(0, json!({ "/var/lib/other": true }));
    assert_refused_without_fragment(
        &object_key.run(&["shadow", "export", "--since", "0"]),
        "/var/lib/other",
    );
}

#[test]
fn x8_shadow_export_since_filters_by_recorded_seq() {
    let fixture = Fixture::new();
    let older = fixture.input(0, json!({ "note": PROCESS_ENV_VALUE }));
    let newer = fixture.input(1, json!("haiku"));
    let (call_seq, result_seq) = fixture.answer(&newer.id, 1, json!("haiku"));

    // 視窗內有列管值 → 拒絕；視窗外的舊列不影響。
    assert_refused_without_fragment(
        &fixture.run(&["shadow", "export", "--since", "0"]),
        PROCESS_ENV_VALUE,
    );
    let since = older.recorded_seq.0.to_string();
    let raw = succeed(fixture.run(&["shadow", "export", "--since", &since]));
    let document: Value = serde_json::from_str(&raw).unwrap();
    let inputs = document["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0]["id"], newer.id.as_str());

    // 嚴格大於：剛好等於 SEQ 的列不輸出，三類各自依自己的 recorded_seq 過濾。
    let since = call_seq.0.to_string();
    let raw = succeed(fixture.run(&["shadow", "export", "--since", &since]));
    let document: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(document["inputs"], json!([]));
    assert_eq!(document["calls"], json!([]));
    assert_eq!(document["results"].as_array().unwrap().len(), 1);
    assert_eq!(document["results"][0]["recorded_seq"], result_seq.0);

    let since = result_seq.0.to_string();
    let raw = succeed(fixture.run(&["shadow", "export", "--since", &since]));
    let document: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(document["results"], json!([]));

    let usage = fixture.run(&["shadow", "export"]);
    assert_eq!(usage.status.code(), Some(2), "--since 必填");
    assert!(usage.stdout.is_empty());
}

#[test]
fn shadow_export_preserves_nested_values_and_since_above_sqlite_integer() {
    let fixture = Fixture::new();
    let first = fixture.input(0, json!({"old": "甲".repeat(8192)}));
    let next = fixture.input(1, json!({"乙": [{"a": "\n\t"}, null, 7, true]}));
    for (since, inputs) in [(first.recorded_seq.0, vec![next]), (u64::MAX, Vec::new())] {
        let expected = json!({
            "since": since, "inputs": inputs, "results": [], "calls": [],
            "secret_scan_skipped_files": 0
        });
        let raw = succeed(fixture.run(&["shadow", "export", "--since", &since.to_string()]));
        assert_eq!(
            raw,
            format!("{}\n", serde_json::to_string_pretty(&expected).unwrap())
        );
    }
}

#[test]
fn x8_shadow_export_reports_unreadable_credential_store() {
    let fixture = Fixture::new();
    fixture.remove_credential_cache();
    fixture.input(0, json!("haiku"));
    let raw = succeed(fixture.run(&["shadow", "export", "--since", "0"]));
    let document: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(document["secret_scan_skipped_files"], 1);
}

#[test]
fn x8_shadow_export_scan_is_the_outbound_function() {
    let cli = include_str!("../src/cli_m5/shadow.rs");
    let worker = include_str!("../src/judgment_provider/worker.rs");
    let scan = include_str!("../src/judgment_provider/scan.rs");
    assert!(cli.contains("outbound_secret_scan("));
    assert!(worker.contains("outbound_secret_scan("));
    assert!(scan.contains("fn outbound_secret_scan("));
    assert!(
        !cli.contains("fn outbound_secret_scan("),
        "不得另寫一份掃描"
    );
}

#[test]
fn m5_wp14_shadow_import_absent() {
    let fixture = Fixture::new();
    let output = fixture.run(&["shadow", "import"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(stderr(&output).trim(), "參數格式錯誤");

    let top = fixture.run(&["--help"]);
    assert!(stdout(&top).contains("shadow"), "shadow 不再隱藏");
    let help = stdout(&fixture.run(&["shadow", "--help"]));
    assert!(help.contains("export") && help.contains("audit"), "{help}");
    assert!(!help.contains("import"), "{help}");
}
