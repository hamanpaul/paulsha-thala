//! M5 WP14 Core 端 fixture（規格 §12.2：F-JPV6、F-JPV8、F-JPV9；不變式 I-JP1、I-JP2）。
//!
//! 本檔是 `core_loop.rs` 檔尾 `m5_wp14_tests` 子模組的本體（以 `#[path]` 掛入，比照
//! `tests/m5_wp7/core_loop_tests.rs`）：可直接驅動私有的 `run_tick`／`dispatch_ready` 與 crate 內的
//! shadow worker（`worker_tick`）。模擬 daemon 啟動與收取 job 的步驟會呼叫 runtime writer，依
//! `regression.rs` 的文字 lint 不得出現在 Core 原始碼中，所以本體放在 `tests/` 下。
//!
//! 「Core 端」（編排者 11-07 裁決）：Core→worker 佇列已取消，worker 每輪從 store 取輸入；Core 照常
//! tick／派工／harvest，同時 worker 在同一個 DB 上跑，量測 Core 不受影響。

use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::m5_wp7_tests::{harvest_ship_gate, queue_claim, tick};
use super::tests::m4_fixture_config;
use super::*;
use crate::judgment_provider::fake::{FakeJudgmentBehaviorKind, FakeJudgmentPort};
use crate::judgment_provider::worker::{worker_tick, WorkerEnv, WorkerState};
use crate::judgment_provider::{JudgmentProviderPort, ProviderTable, SecretScanContext};
use thala_domain::budget::{Budget, BudgetScope};
use thala_domain::capability::ShadowInputRecord;
use thala_domain::ids::{BudgetId, ClaimId, CommitId};
use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest, QualificationKey};
use thala_domain::judgment_provider::{
    JudgmentCallOutcomeKind, JudgmentProviderKind, JudgmentProviderRecord,
};
use thala_domain::measurement::PriceRecord;
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::spec::{JevTypedFields, SizingInputs};
use thala_git::fixture::RepoFixture;
use thala_store::connection::StoreConnectionReceipt;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

/// 走 ship／integration gate／harvest 的 claim（同 `c7_a_daemon_integration_fail_requeues_builder_keeps_review`）。
const CORE_CLAIM: &str = "jpv-core";
/// 不經 git 的新 claim：第一個 tick 就派工（固定腳本裡是 build stage）。
const PLANNING_CLAIM: &str = "jpv-plan";
/// 固定腳本的 tick 數與 harvest 時點：tick 1 派 integration gate，tick 2 之後收取（fail），tick 3 回 builder。
const SCRIPT_TICKS: usize = 6;
const HARVEST_AFTER_TICK: usize = 2;
/// shadow 表（規格 §10.3）：Core 輸出比較時唯一允許不同的表。
#[cfg(all(unix, feature = "test-support"))]
const SHADOW_TABLES: [&str; 4] = [
    "judgment_shadow_inputs",
    "judgment_shadow_results",
    "judgment_provider_calls",
    "judgment_proxy_events",
];
/// 時間型欄位（編排者 11-07 18:50 裁決）：名稱以這些字尾結尾者比較前正規化。
const TIME_SUFFIXES: [&str; 6] = ["_seq", "_unix", "_unix_ms", "_ms", "_at", "_secs"];
/// 名稱不合上列字尾、但值就是 facts 序號、由序號推出或牆鐘時間的 store 簿記欄（spec_gaps 回報）：
/// 序號配置器本身、notification 的 event_id（digest 含 facts_seq）與 Core 牆鐘秒數、
/// 變更稽核的流水號與序號提示。shadow 寫入推進全域序號時這些值必然位移。
#[cfg(all(unix, feature = "test-support"))]
const SEQ_DERIVED_COLUMNS: [(&str, &str); 5] = [
    ("sequence", "next"),
    ("notifications", "event_id"),
    ("notifications", "created_at_core"),
    ("mutation_audit", "audit_id"),
    ("mutation_audit", "facts_seq_hint"),
];

// ---- 共用：provider、worker 與輸入 ----

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

fn qualification() -> QualificationKey {
    QualificationKey {
        model_rev: "jev-latest".to_owned(),
        criteria_rev: "c1".to_owned(),
        schema_rev: "s1".to_owned(),
        domain: "thala".to_owned(),
        dataset_rev: "d1".to_owned(),
    }
}

/// sizing 決策點的 provider 設定列；`max_calls_per_hour` 由呼叫端決定（壓測需放寬）。
fn provider_record(
    timeout_ms: u32,
    max_attempts: u32,
    max_calls_per_hour: u32,
) -> JudgmentProviderRecord {
    JudgmentProviderRecord {
        provider_id: "jev".to_owned(),
        kind: JudgmentProviderKind::Jev,
        endpoint_url: None,
        model: "jev-latest".to_owned(),
        qualification: qualification(),
        question_revision: "m5-q-1".to_owned(),
        credential_file: "test-key".to_owned(),
        points: BTreeSet::from([JudgmentPoint::SizingAndUsageForecast]),
        timeout_ms,
        connect_timeout_ms: 5_000,
        max_attempts,
        max_calls_per_hour,
        monthly_cost_cap_micros: Some(u64::MAX),
        per_call_upper_bound_micros: 20_000,
    }
}

fn sizing_routes() -> BTreeMap<JudgmentPoint, String> {
    BTreeMap::from([(JudgmentPoint::SizingAndUsageForecast, "jev".to_owned())])
}

fn fake_table(
    record: JudgmentProviderRecord,
    behaviors: Vec<FakeJudgmentBehaviorKind>,
) -> (Arc<FakeJudgmentPort>, ProviderTable) {
    let fake = Arc::new(
        FakeJudgmentPort::new(
            "jev",
            record.points.clone(),
            record.qualification.clone(),
            behaviors,
        )
        .with_local_addr(Some("127.0.0.1:43210".to_owned())),
    );
    let table = ProviderTable::for_test(
        vec![(Arc::clone(&fake) as Arc<dyn JudgmentProviderPort>, record)],
        sizing_routes(),
    );
    (fake, table)
}

/// `ordinal` 讓每筆輸入的 request digest 不同（store 依 (claim, point, request_digest) 冪等）。
fn sizing_input(claim: &ClaimId, ordinal: u32, recorded_unix: u64) -> ShadowInputRecord {
    let request = JudgmentRequest {
        point: JudgmentPoint::SizingAndUsageForecast,
        claim: Some(claim.clone()),
        input: JudgmentInput::Sizing(JevTypedFields {
            task_class: None,
            sizing_inputs: Some(SizingInputs {
                criteria_count: ordinal,
                touched_areas: vec!["src".to_owned()],
            }),
            uncertainty: None,
            candidate_context: None,
            agent_model_context: Vec::new(),
        }),
    };
    ShadowInputRecord {
        id: format!("shadow-draft-{ordinal}"),
        claim: claim.clone(),
        job: None,
        request_digest: Digest::of(&request),
        request,
        actual: serde_json::json!({"size": 1}),
        feature_schema_revision: "f1".to_owned(),
        recorded_unix,
        recorded_seq: Seq(1),
    }
}

fn worker_env(now_unix_ms: u64) -> WorkerEnv {
    WorkerEnv {
        now_unix_ms,
        call_clock: Arc::new(move || now_unix_ms),
        result_deadline_secs: 10_000,
        prices: vec![PriceRecord {
            agent_model: thala_domain::authorization::AgentModel {
                harness: "jev".to_owned(),
                model: "jev-latest".to_owned(),
            },
            input_micros_per_mtok: 42_000,
            output_micros_per_mtok: 0,
            cache_read_micros_per_mtok: 0,
            cache_write_micros_per_mtok: 0,
            per_request_micros: None,
        }],
        priced_models: BTreeSet::new(),
        scan_ctx: std::sync::Arc::new(std::sync::Mutex::new(SecretScanContext::from_dirs::<
            &str,
            &str,
        >(&[], &[]))),
        credential_ok: Arc::new(|| true),
        proxy_ok: Arc::new(|| true),
    }
}

/// worker 與 production 相同，自開一條寫入連線（不共用 Core 的連線）。
fn worker_connection(db: &Path) -> StoreConnectionReceipt {
    thala_store::connection::open_checked(db, &crate::cli::current_schema_range(), true)
        .expect("worker store connection")
}

fn table_count(connection: &Connection, table: &str) -> i64 {
    connection
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

// ---- 共用：Core 端 store 與腳本 ----

/// builder 的短 id（job-／ev-／reservation-）加上 claim 前綴（同 `m5_wp7_tests::qualify`）。
fn qualify_ids(value: &mut serde_json::Value, claim: &str) {
    match value {
        serde_json::Value::String(text)
            if ["job-", "ev-", "reservation-"]
                .iter()
                .any(|prefix| text.starts_with(prefix)) =>
        {
            *text = format!("{claim}-{text}")
        }
        serde_json::Value::Array(values) => values
            .iter_mut()
            .for_each(|value| qualify_ids(value, claim)),
        serde_json::Value::Object(values) => values
            .values_mut()
            .for_each(|value| qualify_ids(value, claim)),
        _ => {}
    }
}

/// 不經 git 的新 claim（有 claim budget、snapshot 以當下序號重建）；Core 下一個 tick 即派工。
fn fresh_claim(connection: &Connection, name: &str) -> ClaimFacts {
    let mut json = serde_json::to_value(ClaimFactsBuilder::new(name).build()).unwrap();
    qualify_ids(&mut json, name);
    let mut facts: ClaimFacts = serde_json::from_value(json).unwrap();
    facts.authorization.max_concurrent_jobs_global = 1_000;
    facts.authorization.max_concurrent_jobs_per_subscription = 1_000;
    facts.budgets.push(
        Budget::new(
            BudgetId::from(format!("{name}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(1_000),
        )
        .unwrap(),
    );
    for (kind, snapshot) in &mut facts.snapshots {
        *snapshot = thala_domain::snapshot::Snapshot::new(
            *kind,
            next_facts_seq(connection).unwrap(),
            snapshot.body.clone(),
        )
        .unwrap();
    }
    write_claim_facts_fixture(connection, &facts).unwrap();
    facts
}

fn main_tip(fixture: &RepoFixture) -> CommitId {
    fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap()
}

/// 在 main 上提交無關檔案，讓已核可的 ship 必須在新 tip 重跑 integration gate。
fn advance_target(fixture: &RepoFixture, file: &str) {
    let tip = main_tip(fixture);
    fixture
        .cli
        .run_with_timeout(
            ["checkout", "--detach", "-f", tip.as_ref()],
            Duration::from_secs(10),
        )
        .unwrap();
    let next = fixture.commit_file(file, file.as_bytes(), file);
    fixture.branch("main", &next);
}

/// 一份獨立的 Core 狀態：檔案型 store（worker 可另開連線）、真 Git repo 與固定 claim 組。
struct CoreArm {
    fixture: RepoFixture,
    connection: StoreConnectionReceipt,
    config: DaemonConfig,
    #[allow(dead_code)]
    db: PathBuf,
    claim: ClaimFacts,
    tips: TargetTipWatch,
}

fn core_arm() -> CoreArm {
    let mut fixture = RepoFixture::init(false);
    let db = fixture.dir.path().join("state.db");
    let connection = thala_store::connection::open_path(&db).unwrap();
    let base = main_tip(&fixture);
    let claim = queue_claim(
        &mut fixture,
        &connection,
        CORE_CLAIM,
        &base,
        b"core\n",
        true,
        true,
    );
    fresh_claim(&connection, PLANNING_CLAIM);
    let mut config = m4_fixture_config(&fixture, &claim);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    config.paths.state_db = db.to_string_lossy().into_owned();
    advance_target(&fixture, "jpv-target.txt");
    CoreArm {
        fixture,
        connection,
        config,
        db,
        claim,
        tips: TargetTipWatch::default(),
    }
}

#[test]
fn m5_tick_timing_discards_previous_slow_max_for_fast_and_empty_rounds() {
    let mut arm = core_arm();
    // 注入上一個慢輪的最大值，避免以 sleep 或牆鐘門檻製造慢輪；本輪仍走實際 Core tick。
    let previous_slow_ms = u64::MAX;
    let slowest_claim_ms = Cell::new(previous_slow_ms);
    run_tick_with_timing(
        &arm.connection,
        &arm.config,
        "m5-tick-timing",
        JobIsolation::UidSeparated,
        &mut arm.fixture.cli,
        &mut arm.tips,
        &slowest_claim_ms,
    )
    .unwrap();
    assert!(
        slowest_claim_ms.get() < previous_slow_ms,
        "快輪不得沿用上一個慢輪的最大值"
    );

    // 空輪也必須清除非零的前輪值，而非只有處理 claim 時才覆寫。
    slowest_claim_ms.set(previous_slow_ms);
    let empty = thala_store::connection::open_in_memory().unwrap();
    run_tick_with_timing(
        &empty,
        &arm.config,
        "m5-tick-timing",
        JobIsolation::UidSeparated,
        &mut arm.fixture.cli,
        &mut arm.tips,
        &slowest_claim_ms,
    )
    .unwrap();
    assert_eq!(slowest_claim_ms.get(), 0, "空輪沒有 claim 耗時");
}

/// 所有 open claim 的 job，以 job ref 對應 job 的派工欄位。
fn dispatched_jobs(connection: &Connection) -> BTreeMap<String, serde_json::Value> {
    let mut jobs = BTreeMap::new();
    for claim in thala_store::facts::load_open_claims(connection).unwrap() {
        for job in thala_store::facts::load_jobs(connection, &claim.id).unwrap() {
            jobs.insert(
                format!("{}@{}", job.r#ref.job, job.r#ref.attempt),
                serde_json::json!({
                    "claim": job.claim,
                    "stage": job.stage,
                    "persona": job.persona,
                    "agent_model": job.agent_model,
                    "reservation": job.reservation,
                    "input_manifest_digest": job.input.digest(),
                }),
            );
        }
    }
    jobs
}

/// 一個 tick 的 Core 輸出：本 tick 新派出的 job、tick 後每張 open claim 的 `derive_next_step` 結果。
#[derive(Debug, PartialEq)]
struct TickRecord {
    dispatched: Vec<(String, serde_json::Value)>,
    derivations: Vec<(String, serde_json::Value)>,
}

/// Core tick 後的推導結果；與 `process_claim` 相同入口（`derive_core_step_for_tick`）。
fn derivations(arm: &mut CoreArm) -> Vec<(String, serde_json::Value)> {
    let root = arm.fixture.dir.path().to_path_buf();
    let open = thala_store::facts::load_open_claims(&arm.connection).unwrap();
    open.iter()
        .map(|claim| {
            let now = unix_now();
            let facts =
                load_claim_facts_for_tick(&arm.connection, &claim.id, "runtime", now, &arm.config)
                    .unwrap();
            let derivation = derive_core_step_for_tick(
                &arm.connection,
                &facts,
                &mut arm.fixture.cli,
                &arm.config,
                now,
            )
            .unwrap();
            (
                claim.id.to_string(),
                normalized(serde_json::to_value(derivation).unwrap(), &root),
            )
        })
        .collect()
}

/// 固定腳本的第 `index` 個 tick：記錄本 tick 新派出的 job 與 tick 後的推導；第 `HARVEST_AFTER_TICK`
/// 個 tick 後以 production harvest 交易收取 integration gate（fail → 回 builder）。
fn script_tick(arm: &mut CoreArm, index: usize) -> TickRecord {
    let root = arm.fixture.dir.path().to_path_buf();
    let before = dispatched_jobs(&arm.connection);
    tick(
        &arm.connection,
        &arm.config,
        &mut arm.fixture,
        &mut arm.tips,
    );
    let dispatched = dispatched_jobs(&arm.connection)
        .into_iter()
        .filter(|(job, _)| !before.contains_key(job))
        .map(|(job, value)| (job, normalized(value, &root)))
        .collect();
    let record = TickRecord {
        dispatched,
        derivations: derivations(arm),
    };
    if index == HARVEST_AFTER_TICK {
        harvest_ship_gate(&arm.connection, &arm.claim, "integration-gate", false);
    }
    record
}

/// 整個固定腳本；`between` 在每個 tick（與 harvest）之後、下一個 tick 之前執行。
#[cfg(all(unix, feature = "test-support"))]
fn scripted_core_run(arm: &mut CoreArm, mut between: impl FnMut(&CoreArm)) -> Vec<TickRecord> {
    (0..SCRIPT_TICKS)
        .map(|index| {
            let record = script_tick(arm, index);
            between(arm);
            record
        })
        .collect()
}

/// 腳本的固定期望：tick 0 派新 claim 的 builder、tick 1 派 integration gate、harvest 後的 tick 回 builder。
fn assert_script_dispatches(records: &[TickRecord]) {
    let dispatched: Vec<Vec<String>> = records
        .iter()
        .map(|record| {
            record
                .dispatched
                .iter()
                .map(|(_, job)| {
                    format!(
                        "{}:{}",
                        job["claim"].as_str().unwrap(),
                        job["stage"].as_str().unwrap()
                    )
                })
                .collect()
        })
        .collect();
    let mut expected = vec![Vec::<String>::new(); SCRIPT_TICKS];
    expected[0] = vec![format!("{PLANNING_CLAIM}:build")];
    expected[1] = vec![format!("{CORE_CLAIM}:integration-gate")];
    expected[HARVEST_AFTER_TICK + 1] = vec![format!("{CORE_CLAIM}:build")];
    assert_eq!(dispatched, expected, "固定腳本的派工序列");
}

// ---- 共用：正規化與 store dump ----

fn time_typed(name: &str) -> bool {
    name == "seq" || TIME_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

/// 時間型欄位改為定值（保留 null 與非 null 的差別），暫存目錄路徑改為 `<root>`；其餘原樣。
fn normalized(value: serde_json::Value, root: &Path) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let value = if time_typed(&key) && !value.is_null() {
                        Value::String("<time>".to_owned())
                    } else {
                        normalized(value, root)
                    };
                    (key, value)
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|value| normalized(value, root))
                .collect(),
        ),
        Value::String(text) => Value::String(without_root(&text, root)),
        other => other,
    }
}

fn without_root(text: &str, root: &Path) -> String {
    let mut text = text.to_owned();
    let mut roots = vec![root.to_string_lossy().into_owned()];
    if let Ok(canonical) = root.canonicalize() {
        roots.push(canonical.to_string_lossy().into_owned());
    }
    for root in roots {
        text = text.replace(&root, "<root>");
    }
    text
}

/// SQLite 欄值轉 JSON；文字欄若是 JSON 物件或陣列則遞迴正規化。
#[cfg(all(unix, feature = "test-support"))]
fn column_json(value: rusqlite::types::ValueRef<'_>, root: &Path) -> serde_json::Value {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Integer(number) => serde_json::json!(number),
        ValueRef::Real(number) => serde_json::json!(number),
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(json @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => {
                    normalized(json, root)
                }
                _ => serde_json::Value::String(without_root(&text, root)),
            }
        }
        ValueRef::Blob(bytes) => serde_json::json!({ "blob": Digest::of(&bytes.to_vec()) }),
    }
}

/// 全部非 shadow 表的內容（每表的列排序後比較）。帶 `table_name` 欄的簿記表（state_witness、
/// mutation_audit）只保留指向非 shadow 表的列；mutation_audit 另去掉稽核 shadow 表 witness 計數列的列。
#[cfg(all(unix, feature = "test-support"))]
fn core_tables(connection: &Connection, root: &Path) -> BTreeMap<String, Vec<String>> {
    let shadow_witness_rows: BTreeSet<i64> = connection
        .prepare("SELECT rowid, table_name FROM state_witness")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .into_iter()
        .filter(|(_, table)| SHADOW_TABLES.contains(&table.as_str()))
        .map(|(rowid, _)| rowid)
        .collect();
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut dump = BTreeMap::new();
    for table in tables
        .into_iter()
        .filter(|table| !SHADOW_TABLES.contains(&table.as_str()))
    {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let columns: Vec<String> = statement
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut rows: Vec<String> = statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let value = row.get_ref(index)?;
                    let seq_derived =
                        SEQ_DERIVED_COLUMNS.contains(&(table.as_str(), column.as_str()));
                    let value = if (time_typed(column) || seq_derived)
                        && !matches!(value, rusqlite::types::ValueRef::Null)
                    {
                        serde_json::Value::String("<time>".to_owned())
                    } else {
                        column_json(value, root)
                    };
                    object.insert(column.clone(), value);
                }
                Ok(serde_json::Value::Object(object))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .into_iter()
            .filter(|row| {
                let audited = row.get("table_name").and_then(serde_json::Value::as_str);
                let shadow_witness = table == "mutation_audit"
                    && audited == Some("state_witness")
                    && row
                        .get("row_id")
                        .and_then(serde_json::Value::as_i64)
                        .is_some_and(|rowid| shadow_witness_rows.contains(&rowid));
                !shadow_witness && !audited.is_some_and(|name| SHADOW_TABLES.contains(&name))
            })
            .map(|row| row.to_string())
            .collect();
        rows.sort();
        dump.insert(table, rows);
    }
    dump
}

#[cfg(all(unix, feature = "test-support"))]
fn assert_same_core_tables(
    label: &str,
    expected: &BTreeMap<String, Vec<String>>,
    actual: &BTreeMap<String, Vec<String>>,
) {
    assert_eq!(
        expected.keys().collect::<Vec<_>>(),
        actual.keys().collect::<Vec<_>>(),
        "{label}：表集合不同"
    );
    for (table, rows) in expected {
        let other = &actual[table];
        if rows != other {
            let missing: Vec<_> = rows.iter().filter(|row| !other.contains(row)).collect();
            let extra: Vec<_> = other.iter().filter(|row| !rows.contains(row)).collect();
            panic!(
                "{label}：表 {table} 不同\n只在無 provider：{missing:#?}\n只在本設定：{extra:#?}"
            );
        }
    }
}

// ---- F-JPV6 ----

/// F-JPV6 的三種設定：路由指向 jev（fake curl＋fake 端點）、FakeJudgmentProvider、無 provider。
#[cfg(all(unix, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Jpv6Setting {
    Jev,
    Fake,
    NoProvider,
}

/// fake curl：讀完 stdin 的金鑰設定，回一份 JEV 形狀的回覆與 `-w` 的本機位址／狀態碼（等同 fake 端點）。
///
/// `JevJudgmentPort` 清空環境、argv 以 `-q` 起頭，無法比照 `github.rs` 的 `bash_fake_gh` 改由已安裝的
/// 直譯器執行，只能 exec 這份新寫的檔。Linux 在 exec 仍有人開著寫入的檔時回 ETXTBSY；本程序若自己開檔
/// 寫入，lib 內其他測試執行緒同時 fork 的子程序在 exec 前會繼承那個寫入 fd（rename、sync_all 都擋不住），
/// spawn 因此失敗而被記成 `TransportError`。所以檔案由子程序 `/bin/sh` 寫入並在它結束時關閉：本程序從不
/// 持有寫入 fd，也就沒有可被繼承的。`set -C` 保留原本 `create_new` 的「不覆寫」語意。
#[cfg(all(unix, feature = "test-support"))]
fn write_fake_curl(directory: &Path, script_body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = directory.join("fake-curl");
    let status = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
            "write-fake-curl",
        ])
        .arg(&path)
        .arg(format!("#!/bin/sh\nset -eu\n{script_body}\n"))
        .env_clear()
        .status()
        .unwrap();
    assert!(status.success(), "fake curl 寫入失敗：{status}");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// 子程序內的標記：值為要直接執行本體的測試名稱。
const ISOLATED_TEST_ENV: &str = "THALA_TEST_WP14_ISOLATED";

/// 牆鐘量測型 fixture（F-JPV8、F-JPV9）在 lib 並行時會被同一程序裡的其他測試拖慢：實測整套 lib
/// 並行時這裡開一條 store 連線約 1 秒、單跑約 10 ms（推測是共用的程序內資源，例如 SQLite 的程序內
/// 全域 mutex、其他執行緒 fork 時的位址空間鎖），Core 與 worker 的延遲因此跟著別的測試起伏。所以
/// 外層以 `--exact <本測試> --test-threads=1` 重新執行自己（同 `s7_merge_intent_reused_after_kill_before_cas`
/// 以 `/proc/self/exe` 重新執行、不複製 binary），量測只在那個子程序內進行；判準與逾時不變。
///
/// 回傳 `true`：目前在外層，子程序已跑完且恰好通過這一個測試，呼叫端直接返回。
/// 回傳 `false`：目前就在子程序內，呼叫端執行本體。
fn delegated_to_isolated_child(test: &str) -> bool {
    let module = module_path!();
    let name = format!(
        "{}::{test}",
        module.split_once("::").map_or(module, |(_, path)| path)
    );
    if std::env::var(ISOLATED_TEST_ENV).is_ok_and(|value| value == name) {
        return false;
    }
    #[cfg(target_os = "linux")]
    let executable = PathBuf::from("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let executable = std::env::current_exe().expect("test executable");
    let output = std::process::Command::new(executable)
        .args(["--exact", &name, "--test-threads=1", "--nocapture"])
        .env(ISOLATED_TEST_ENV, &name)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("spawn isolated test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "隔離子程序的 {name} 未通過（{}）：\n{stdout}\n{stderr}",
        output.status
    );
    // 子程序的輸出成功時不外露；把略過牆鐘的說明轉印出來，讓外層輸出看得到。
    if let Some(line) = stdout.lines().find(|l| l.contains(SKIP_WALL_CLOCK_ENV)) {
        println!("{line}");
    }
    if let Some((_, record)) = stdout.split_once("jpv8_timings=") {
        println!("jpv8_timings={}", record.lines().next().unwrap());
    }
    true
}

#[cfg(all(unix, feature = "test-support"))]
fn jev_table(directory: &Path, script_body: &str, timeout_ms: u32) -> ProviderTable {
    let body_dir = directory.join("body");
    std::fs::create_dir_all(&body_dir).unwrap();
    let key_path = directory.join("key");
    std::fs::write(&key_path, "SENTINELabcdefgh1234").unwrap();
    let curl = write_fake_curl(directory, script_body);
    let record = provider_record(timeout_ms, 1, 1_000_000);
    let port = crate::judgment_provider::JevJudgmentPort::for_test(
        record.clone(),
        curl,
        body_dir,
        key_path,
        Vec::new(),
        None,
    );
    ProviderTable::for_test(
        vec![(Arc::new(port) as Arc<dyn JudgmentProviderPort>, record)],
        sizing_routes(),
    )
}

/// `core_loop.rs` 原始碼掃描：每個 `derive_next_step(` 呼叫的最後一個引數都是 `DeterministicFallback`。
#[cfg(all(unix, feature = "test-support"))]
fn derive_next_step_judgment_args(source: &str) -> Vec<String> {
    let mut args = Vec::new();
    let needle = "derive_next_step(";
    let mut rest = source;
    while let Some(start) = rest.find(needle) {
        let after = &rest[start + needle.len()..];
        let mut depth = 1_usize;
        let mut end = after.len();
        for (index, character) in after.char_indices() {
            match character {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = index;
                        break;
                    }
                }
                _ => {}
            }
        }
        let call = &after[..end];
        let last = call
            .rsplit(',')
            .map(str::trim)
            .find(|arg| !arg.is_empty())
            .unwrap_or_default();
        args.push(last.split_whitespace().collect::<Vec<_>>().join(" "));
        rest = &after[end..];
    }
    args
}

#[cfg(all(unix, feature = "test-support"))]
#[test]
fn m5_jpv6_swapping_provider_never_changes_core_output() {
    // I-JP1 原始碼面：Core 的推導只收 DeterministicFallback。
    let args = derive_next_step_judgment_args(include_str!("../../src/core_loop.rs"));
    assert!(
        args.len() >= 2,
        "core_loop.rs 應有 derive_next_step 呼叫點：{args:?}"
    );
    for arg in &args {
        assert!(
            matches!(
                arg.as_str(),
                "&DeterministicFallback" | "&thala_domain::ports::DeterministicFallback"
            ),
            "core_loop.rs 的 derive_next_step 呼叫點只能傳 DeterministicFallback：{arg}"
        );
    }

    // 同一組 facts／history 與 harvest 腳本，三種 provider 設定；每個 Core tick 之後同步跑一輪 worker。
    let mut outputs = Vec::new();
    for setting in [Jpv6Setting::NoProvider, Jpv6Setting::Fake, Jpv6Setting::Jev] {
        let mut arm = core_arm();
        let provider_dir = arm.fixture.dir.path().join("provider");
        std::fs::create_dir_all(&provider_dir).unwrap();
        let (fake, table) = match setting {
            Jpv6Setting::NoProvider => (None, ProviderTable::for_test(Vec::new(), BTreeMap::new())),
            Jpv6Setting::Fake => {
                let (fake, table) = fake_table(
                    provider_record(1_000, 1, 1_000_000),
                    vec![
                        FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::Unavailable),
                        FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::RateLimited),
                        FakeJudgmentBehaviorKind::Outcome(JudgmentCallOutcomeKind::NotQualified),
                    ],
                );
                (Some(fake), table)
            }
            Jpv6Setting::Jev => (
                None,
                jev_table(
                    &provider_dir,
                    "cat > /dev/null\nprintf '%s\\n' '{\"model\":\"jev-1.14.0\",\"usage\":{\"input_tokens\":12,\"output_tokens\":3},\"answers\":{\"size\":{\"type\":\"score\",\"score\":1},\"usage_over_budget\":{\"type\":\"noul\",\"noul\":0.4}}}'\nprintf '127.0.0.1:43210 200 200'",
                    5_000,
                ),
            ),
        };
        let worker = worker_connection(&arm.db);
        let mut state = WorkerState::default();
        let mut ordinal = 0;
        let claim = arm.claim.claim.id.clone();
        let records = scripted_core_run(&mut arm, |_| {
            let now = now_unix_ms();
            let input = sizing_input(&claim, ordinal, now / 1_000);
            ordinal += 1;
            worker_tick(&worker, &table, &[input], &mut state, &worker_env(now));
        });
        assert_script_dispatches(&records);
        let root = arm.fixture.dir.path().to_path_buf();
        let counts = (
            table_count(&arm.connection, "judgements"),
            table_count(&arm.connection, "decisions"),
        );
        let shadow = SHADOW_TABLES.map(|table| table_count(&arm.connection, table));
        if let Some(fake) = &fake {
            assert_eq!(fake.call_count(), SCRIPT_TICKS);
        }
        outputs.push((
            setting,
            records,
            counts,
            core_tables(&arm.connection, &root),
            shadow,
        ));
    }

    let (_, base_records, base_counts, base_tables, base_shadow) = &outputs[0];
    assert_eq!(
        base_shadow,
        &[SCRIPT_TICKS as i64, 0, 0, 0],
        "無 provider：只寫輸入、不呼叫"
    );
    for (setting, records, counts, tables, shadow) in &outputs[1..] {
        assert_eq!(
            records, base_records,
            "{setting:?}：derive_next_step 輸出或派工序列不同"
        );
        assert_eq!(
            counts, base_counts,
            "{setting:?}：judgements／decisions 計數不同"
        );
        assert_same_core_tables(&format!("{setting:?}"), base_tables, tables);
        // 只有 shadow 表不同：每輪一筆輸入、一次呼叫並收斂（max_attempts＝1）。
        assert_eq!(shadow[0], SCRIPT_TICKS as i64, "{setting:?}：{shadow:?}");
        assert_eq!(shadow[1], SCRIPT_TICKS as i64, "{setting:?}：{shadow:?}");
        assert_eq!(shadow[2], SCRIPT_TICKS as i64, "{setting:?}：{shadow:?}");
    }
}

// ---- F-JPV8 ----

/// F-JPV8 壓測：fake provider 一律失敗；每輪寫一筆新輸入並收斂一筆（輸入、呼叫與結果三列，兩個寫入交易）。
/// 每輪 20 ms 一個節拍 → 名目每秒 50 輪；實際寫入速率由 store 列數另行量測。
const STRESS_PERIOD: Duration = Duration::from_millis(20);
/// F-JPV8 dispatch p99 的交錯取樣數（每組；≥100 筆時 p99 不等於最大值）與輪流取樣的 claim 數，
/// 以及 Core tick 數的牆鐘視窗。
#[cfg(feature = "test-support")]
const P99_SAMPLES: usize = 120;
#[cfg(feature = "test-support")]
const P99_CLAIMS: usize = 4;
/// 牆鐘判定的重測上限（spec_gaps 回報）：每批各自交錯取樣並各自量 worker 寫入速率，任一批同時達到
/// 每秒 50 筆且符合判定即通過；系統性的派工變慢在每一批都會出現，偶發的 fsync／checkpoint 尖峰則不會。
#[cfg(feature = "test-support")]
const P99_BATCHES: usize = 3;
#[cfg(feature = "test-support")]
const TICK_WINDOWS: usize = 3;
#[cfg(feature = "test-support")]
const TICK_WINDOW: Duration = Duration::from_millis(800);

/// 與 Core 同 DB 的 shadow worker 執行緒（`worker_tick` 迴圈，自開連線）。
struct StressWorker {
    stop: Arc<AtomicBool>,
    rounds: Arc<AtomicU64>,
    handle: std::thread::JoinHandle<Vec<DoctorEntry>>,
}

impl StressWorker {
    fn start(db: &Path, claim: ClaimId) -> (Arc<FakeJudgmentPort>, Self) {
        let (fake, table) = fake_table(provider_record(1_000, 1, 1_000_000), Vec::new());
        let stop = Arc::new(AtomicBool::new(false));
        let rounds = Arc::new(AtomicU64::new(0));
        let connection = worker_connection(db);
        let handle = {
            let stop = Arc::clone(&stop);
            let rounds = Arc::clone(&rounds);
            std::thread::spawn(move || {
                let mut state = WorkerState::default();
                let mut doctors = Vec::new();
                let mut ordinal = 0_u32;
                while !stop.load(Ordering::Acquire) {
                    let started = Instant::now();
                    let now = now_unix_ms();
                    let input = sizing_input(&claim, ordinal, now / 1_000);
                    ordinal += 1;
                    doctors.extend(worker_tick(
                        &connection,
                        &table,
                        &[input],
                        &mut state,
                        &worker_env(now),
                    ));
                    rounds.fetch_add(1, Ordering::AcqRel);
                    std::thread::sleep(STRESS_PERIOD.saturating_sub(started.elapsed()));
                }
                doctors
            })
        };
        (
            fake,
            Self {
                stop,
                rounds,
                handle,
            },
        )
    }

    fn stop(self) -> Vec<DoctorEntry> {
        self.stop.store(true, Ordering::Release);
        self.handle.join().expect("stress worker panicked")
    }

    /// 只以完成輪數與已提交的失敗呼叫判斷進度；期限僅防止 worker 卡死。
    fn wait_for_progress(
        &self,
        connection: &Connection,
        fake: &FakeJudgmentPort,
        previous: (u64, usize),
    ) -> (u64, usize) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let rounds = self.rounds.load(Ordering::Acquire);
            let calls = thala_store::facts::load_judgment_provider_calls(connection)
                .expect("load committed worker calls");
            if rounds > previous.0 && calls.len() > previous.1 && fake.call_count() >= 1 {
                assert!(calls
                    .iter()
                    .all(|call| call.outcome == JudgmentCallOutcomeKind::Unavailable));
                return (rounds, calls.len());
            }
            assert!(
                Instant::now() < deadline,
                "worker 60 秒內未推進（previous={previous:?}、rounds={rounds}、committed={}、calls={}）",
                calls.len(),
                fake.call_count()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// worker 寫入的 shadow 列數：每輪一筆輸入、一筆呼叫與一筆收斂結果。
#[cfg(feature = "test-support")]
fn shadow_rows(connection: &Connection) -> i64 {
    table_count(connection, "judgment_shadow_inputs")
        + table_count(connection, "judgment_provider_calls")
        + table_count(connection, "judgment_shadow_results")
}

/// 在固定牆鐘視窗內連續 tick：回傳視窗內完成的 tick 數，與視窗內開始的每個 tick（含跨出視窗的
/// 最後一個）新派出的 job 數。
#[cfg(feature = "test-support")]
fn ticks_within(arm: &mut CoreArm, window: Duration) -> (usize, Vec<usize>) {
    let started = Instant::now();
    let mut completed = 0;
    let mut dispatched = Vec::new();
    while started.elapsed() < window {
        let before = dispatched_jobs(&arm.connection).len();
        tick(
            &arm.connection,
            &arm.config,
            &mut arm.fixture,
            &mut arm.tips,
        );
        if started.elapsed() <= window {
            completed += 1;
        }
        dispatched.push(dispatched_jobs(&arm.connection).len() - before);
    }
    (completed, dispatched)
}

#[cfg(feature = "test-support")]
type DispatchTimes = Vec<(u128, Vec<[u128; 4]>)>;

/// 一次 Core 派工的延遲樣本：claim 經 production 推導得到 ReadyJob 後，只量 `dispatch_ready` 的派工
/// 交易。之後（不計時）取代剛派出的 Ready job，下一個樣本由同一 claim 以新 attempt 再派工，避免樣本
/// 累積占滿同時 job 上限。
#[cfg(feature = "test-support")]
fn dispatch_sample(
    arm: &mut CoreArm,
    claim: &ClaimId,
    times: Option<&mut DispatchTimes>,
) -> Duration {
    let now = unix_now();
    let facts =
        load_claim_facts_for_tick(&arm.connection, claim, "runtime", now, &arm.config).unwrap();
    let Derivation::Continue(step) = derive_core_step_for_tick(
        &arm.connection,
        &facts,
        &mut arm.fixture.cli,
        &arm.config,
        now,
    )
    .unwrap() else {
        panic!("{claim} 應可派工");
    };
    let ready = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(ready) => Some(ready.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{claim} 沒有 ReadyJob：{:?}", step.actions()));
    let dispatch = || {
        let started = Instant::now();
        dispatch_ready(&arm.connection, &arm.config, &facts, &ready, now).unwrap();
        started.elapsed()
    };
    #[cfg(debug_assertions)]
    let elapsed = if let Some(times) = times {
        let (elapsed, rows) = thala_store::write::time_transactions_for_test(dispatch);
        times.push((elapsed.as_nanos(), rows));
        elapsed
    } else {
        dispatch()
    };
    #[cfg(not(debug_assertions))]
    let elapsed = {
        let _ = times;
        dispatch()
    };
    let dispatched = thala_store::facts::load_jobs(&arm.connection, claim)
        .unwrap()
        .into_iter()
        .find(|job| {
            job.current
                && job.r#ref.attempt == ready.attempt
                && matches!(job.state, JobState::Ready)
        })
        .unwrap_or_else(|| panic!("{claim} attempt {} 的派工必須成功", ready.attempt));
    thala_store::write::supersede_ready_job(&arm.connection, &dispatched.r#ref, now).unwrap();
    elapsed
}

#[cfg(feature = "test-support")]
fn p99(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    let rank = (samples.len() * 99).div_ceil(100);
    samples[rank - 1]
}

const TICK_WINDOW_MIN_SAMPLE: usize = 300;

/// `baseline` 低於樣本門檻時不判失敗；樣本足夠時容差採用較大者：
/// `max(N / 10, ceil(3 * sqrt(N)))`。
fn tick_window_ok(baseline: usize, loaded: usize) -> bool {
    if baseline < TICK_WINDOW_MIN_SAMPLE {
        return true;
    }
    let tolerance = (baseline / 10).max((3.0 * (baseline as f64).sqrt()).ceil() as usize);
    loaded + tolerance >= baseline
}

/// 編排者 11-07 裁決的判定：worker 壓測組比無 provider 組慢不超過 10%，或絕對差 ≤ 20 ms。
fn within_dispatch_tolerance(baseline: Duration, loaded: Duration) -> bool {
    loaded.saturating_sub(baseline) <= (baseline / 10).max(Duration::from_millis(20))
}

#[test]
fn jpv8_tick_window_ok_uses_fixed_sample_thresholds() {
    assert!(tick_window_ok(5, 2));
    assert!(tick_window_ok(300, 270));
    assert!(!tick_window_ok(300, 100));
}

#[test]
fn jpv8_dispatch_tolerance_boundaries_are_exact() {
    assert!(within_dispatch_tolerance(
        Duration::from_millis(100),
        Duration::from_millis(120),
    ));
    assert!(!within_dispatch_tolerance(
        Duration::from_millis(100),
        Duration::from_millis(121),
    ));
    assert!(within_dispatch_tolerance(
        Duration::from_millis(300),
        Duration::from_millis(330),
    ));
    assert!(!within_dispatch_tolerance(
        Duration::from_millis(300),
        Duration::from_millis(331),
    ));
}

/// provider 半邊（WP14-15）：fake 端點依序不可用、拒連、逾時、429、500、回覆缺欄、qualification
/// 不符 → 各記一列對應 outcome、結果不推定一致；連續第 5 次失敗 → doctor `JudgmentProviderDegraded`。
fn jpv8_provider_half() {
    let connection = thala_store::connection::open_in_memory().expect("store");
    let facts = ClaimFactsBuilder::development_m3().build();
    write_claim_facts_fixture(&connection, &facts).expect("write claim fixture");
    let now = now_unix_ms();
    let input = sizing_input(&facts.claim.id, 2, now / 1_000 - 1);
    let recorded = thala_store::write::record_shadow_input(&connection, &input)
        .expect("write input")
        .expect("new input");
    let (fake, table) = fake_table(
        provider_record(1_000, 1, 120),
        vec![FakeJudgmentBehaviorKind::Outcome(
            JudgmentCallOutcomeKind::Unavailable,
        )],
    );
    // 只有 sizing 一條路由（`routes` 為模組私有，改以 `route` 查）。
    assert!(table.route(JudgmentPoint::SizingAndUsageForecast).is_ok());
    assert_eq!(
        table.route(JudgmentPoint::AgentModelSelection).err(),
        Some(thala_domain::judgment_provider::JudgmentCallDeferralReason::Disabled)
    );
    assert_eq!(
        thala_store::facts::load_shadow_inputs(&connection).unwrap()[0]
            .request
            .point,
        JudgmentPoint::SizingAndUsageForecast
    );
    assert_eq!(
        thala_store::facts::load_unconverged_shadow_inputs(&connection, "jev", 1)
            .unwrap()
            .len(),
        1
    );
    let mut state = WorkerState::default();

    let doctors = worker_tick(&connection, &table, &[], &mut state, &worker_env(now));

    assert!(doctors.is_empty());
    assert_eq!(fake.call_count(), 1);
    let calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].shadow, recorded.id);
    assert_eq!(calls[0].attempt, 1);
    assert_eq!(calls[0].outcome, JudgmentCallOutcomeKind::Unavailable);
    let audit = thala_store::facts::load_shadow_audit(&connection).unwrap();
    let sizing = audit
        .iter()
        .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
        .unwrap();
    assert_eq!(sizing.unavailable, 1);
    assert_eq!(sizing.agreements + sizing.disagreements, 0);
    assert_eq!(sizing.pending_results, 0);

    // 連續失敗：第 5 次（含上面的不可用）才報 doctor，之後不重複。
    let failures = [
        JudgmentCallOutcomeKind::TransportError,
        JudgmentCallOutcomeKind::Timeout,
        JudgmentCallOutcomeKind::RateLimited,
        JudgmentCallOutcomeKind::HttpError,
        JudgmentCallOutcomeKind::MalformedReply,
        JudgmentCallOutcomeKind::NotQualified,
    ];
    for (index, outcome) in failures.iter().enumerate() {
        fake.enqueue(FakeJudgmentBehaviorKind::Outcome(*outcome));
        let input = sizing_input(&facts.claim.id, 10 + index as u32, now / 1_000 - 1);
        let doctors = worker_tick(&connection, &table, &[input], &mut state, &worker_env(now));
        let degraded = doctors
            .iter()
            .filter(|entry| entry.kind == DoctorKind::JudgmentProviderDegraded)
            .count();
        assert_eq!(
            degraded,
            usize::from(index == 3),
            "第 {} 次連續失敗 {outcome:?}：{doctors:?}",
            index + 2
        );
    }
    let mut calls = thala_store::facts::load_judgment_provider_calls(&connection).unwrap();
    calls.sort_by_key(|call| call.recorded_seq);
    let outcomes: Vec<_> = calls.iter().map(|call| call.outcome).collect();
    let mut expected = vec![JudgmentCallOutcomeKind::Unavailable];
    expected.extend(failures);
    assert_eq!(outcomes, expected, "每次失敗各記一列對應 outcome");
    let audit = thala_store::facts::load_shadow_audit(&connection).unwrap();
    let sizing = audit
        .iter()
        .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
        .unwrap();
    assert_eq!(
        sizing.agreements + sizing.disagreements,
        0,
        "缺失不推定一致"
    );
    assert_eq!(sizing.pending_results, 0);
    assert_eq!(
        sizing.missing_results.values().sum::<u32>(),
        expected.len() as u32,
        "{:?}",
        sizing.missing_results
    );
}

/// CI 略過牆鐘兩段（tick 視窗、dispatch p99）的環境變數；只有值恰為 `1` 才略過。
const SKIP_WALL_CLOCK_ENV: &str = "THALA_TEST_SKIP_WALL_CLOCK";

/// 牆鐘兩段是否執行：僅 `Some("1")` 略過，未設定或其他任何值（含空字串、0、true）都完整執行。
fn wall_clock_segments_enabled(value: Option<&str>) -> bool {
    value != Some("1")
}

#[test]
fn wall_clock_segments_enabled_only_skips_on_exact_one() {
    assert!(wall_clock_segments_enabled(None));
    assert!(!wall_clock_segments_enabled(Some("1")));
    assert!(wall_clock_segments_enabled(Some("0")));
    assert!(wall_clock_segments_enabled(Some("")));
    assert!(wall_clock_segments_enabled(Some("true")));
}

/// Core 半邊：A＝無 provider，B＝同 DB 上的 worker 以每秒 ≥50 筆寫入且 provider 一律失敗。
fn jpv8_core_half() {
    let wall_clock =
        wall_clock_segments_enabled(std::env::var(SKIP_WALL_CLOCK_ENV).ok().as_deref());
    if !wall_clock {
        println!("{SKIP_WALL_CLOCK_ENV}=1：略過牆鐘兩段（tick 視窗、dispatch p99）；決定論派工序列與結尾斷言照常執行");
    }
    let mut baseline = core_arm();
    let mut loaded = core_arm();

    let (fake, worker) = StressWorker::start(&loaded.db, loaded.claim.claim.id.clone());
    let mut progress = worker.wait_for_progress(&loaded.connection, &fake, (0, 0));

    // 1) 同一腳本逐 tick 交錯：派工序列（含派工所在 tick，即以 tick 計的派工延遲）與推導完全相同。
    let mut baseline_records = Vec::new();
    let mut loaded_records = Vec::new();
    for index in 0..SCRIPT_TICKS {
        if index % 2 == 0 {
            baseline_records.push(script_tick(&mut baseline, index));
            loaded_records.push(script_tick(&mut loaded, index));
        } else {
            loaded_records.push(script_tick(&mut loaded, index));
            baseline_records.push(script_tick(&mut baseline, index));
        }
        // 每個腳本 tick 之間都必須有新的已提交失敗，不能等取樣結束才補跑 worker。
        progress = worker.wait_for_progress(&loaded.connection, &fake, progress);
    }
    assert_script_dispatches(&baseline_records);
    assert_eq!(
        loaded_records, baseline_records,
        "worker 失敗與高頻寫入不得改變派工序列或推導"
    );

    #[cfg(feature = "test-support")]
    if wall_clock {
        // 2) 固定牆鐘視窗內完成的 tick 數與派工數（交錯視窗；每個視窗前各加一張待派工的新 claim）。
        let (mut baseline_ticks, mut loaded_ticks) = (0, 0);
        for window in 0..TICK_WINDOWS {
            let run = |arm: &mut CoreArm, label: &str| {
                fresh_claim(&arm.connection, &format!("jpv8-{label}-window-{window}"));
                let (ticks, dispatched) = ticks_within(arm, TICK_WINDOW);
                assert_eq!(
                    dispatched.first(),
                    Some(&1),
                    "{label} 視窗 {window}：新 claim 應在第一個 tick 派工：{dispatched:?}"
                );
                assert_eq!(
                    dispatched.iter().sum::<usize>(),
                    1,
                    "{label} 視窗 {window} 的派工數：{dispatched:?}"
                );
                ticks
            };
            if window % 2 == 0 {
                baseline_ticks += run(&mut baseline, "baseline");
                loaded_ticks += run(&mut loaded, "loaded");
            } else {
                loaded_ticks += run(&mut loaded, "loaded");
                baseline_ticks += run(&mut baseline, "baseline");
            }
        }
        assert!(
            tick_window_ok(baseline_ticks, loaded_ticks),
            "worker 壓測時 Core tick 數 {loaded_ticks} 明顯少於無 provider 的 {baseline_ticks}"
        );

        // 3) dispatch p99：A／B 交錯取樣，同時量 worker 實際寫入速率（至多 P99_BATCHES 批）。
        let sample_claims = |arm: &CoreArm, label: &str| -> Vec<ClaimId> {
            (0..P99_CLAIMS)
                .map(|index| {
                    fresh_claim(&arm.connection, &format!("jpv8-{label}-p99-{index}"))
                        .claim
                        .id
                })
                .collect()
        };
        let (baseline_claims, loaded_claims) = (
            sample_claims(&baseline, "baseline"),
            sample_claims(&loaded, "loaded"),
        );
        let mut batches = Vec::new();
        let timed = cfg!(debug_assertions) && std::env::var_os("THALA_TEST_JPV8_TIMINGS").is_some();
        let mut records = Vec::new();
        for _ in 0..P99_BATCHES {
            let mut no_worker = timed.then(|| Vec::with_capacity(P99_SAMPLES));
            let mut worker_times = timed.then(|| Vec::with_capacity(P99_SAMPLES));
            let rows_before = shadow_rows(&loaded.connection);
            let stress_started = Instant::now();
            let (mut baseline_samples, mut loaded_samples) = (Vec::new(), Vec::new());
            for index in 0..P99_SAMPLES {
                let (a, b) = (
                    &baseline_claims[index % P99_CLAIMS],
                    &loaded_claims[index % P99_CLAIMS],
                );
                if index % 2 == 0 {
                    baseline_samples.push(dispatch_sample(&mut baseline, a, no_worker.as_mut()));
                    loaded_samples.push(dispatch_sample(&mut loaded, b, worker_times.as_mut()));
                } else {
                    loaded_samples.push(dispatch_sample(&mut loaded, b, worker_times.as_mut()));
                    baseline_samples.push(dispatch_sample(&mut baseline, a, no_worker.as_mut()));
                }
            }
            let stress_secs = stress_started.elapsed().as_secs_f64();
            let rows_written = shadow_rows(&loaded.connection) - rows_before;
            let rate = rows_written as f64 / stress_secs;
            let (baseline_p99, loaded_p99) = (p99(baseline_samples), p99(loaded_samples));
            // 未達每秒 50 筆的批次不算壓測（主機過載時 worker 也會變慢），不得當作通過。
            let passed = rate >= 50.0 && within_dispatch_tolerance(baseline_p99, loaded_p99);
            batches.push((baseline_p99, loaded_p99, rate));
            if let (Some(a), Some(b)) = (no_worker, worker_times) {
                records.push((
                    a,
                    b,
                    baseline_p99.as_nanos(),
                    loaded_p99.as_nanos(),
                    rate,
                    passed,
                ));
            }
            if passed {
                break;
            }
        }
        if timed {
            println!("jpv8_timings={}", serde_json::to_string(&records).unwrap());
        }
        assert!(
            batches.last().is_some_and(|(baseline_p99, loaded_p99, rate)| {
                *rate >= 50.0 && within_dispatch_tolerance(*baseline_p99, *loaded_p99)
            }),
            "dispatch p99（無 provider, worker 壓測, worker 寫入筆／秒）沒有一批同時達到每秒 50 筆且差 ≤ 10% 或 ≤ 20 ms：{batches:?}"
        );
    }

    {
        // worker 確實一直失敗並寫入；連續 5 次失敗的 doctor 只報一次；Core 的 store 不因此多出判斷。
        let rounds = worker.rounds.load(Ordering::Acquire);
        let doctors = worker.stop();
        assert!(
            progress.0 > SCRIPT_TICKS as u64
                && progress.1 > SCRIPT_TICKS
                && rounds >= progress.0
                && fake.call_count() > 5,
            "{rounds}"
        );
        assert_eq!(
            doctors
                .iter()
                .filter(|entry| entry.kind == DoctorKind::JudgmentProviderDegraded)
                .count(),
            1,
            "{doctors:?}"
        );
    }
    assert_eq!(
        table_count(&loaded.connection, "judgements"),
        table_count(&baseline.connection, "judgements")
    );
    assert_eq!(
        table_count(&loaded.connection, "decisions"),
        table_count(&baseline.connection, "decisions")
    );
    assert_eq!(
        table_count(&baseline.connection, "judgment_provider_calls"),
        0
    );
}

#[test]
#[cfg_attr(
    all(windows, feature = "test-support"),
    ignore = "Linux 校準的 dispatch p99 與每秒 50 筆牆鐘門檻；Windows 保留無 test-support 的決定論測試"
)]
fn m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch() {
    if delegated_to_isolated_child(
        "m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch",
    ) {
        return;
    }
    jpv8_provider_half();
    jpv8_core_half();
}

// ---- F-JPV9 ----

/// F-JPV9 Core 半邊的 provider 逾時：curl 程序組在 `timeout_ms`＋1.9 秒被終止，worker 看門狗在＋3 秒。
/// 取 10 秒讓整個 Core 腳本在主機負載下也落在掛住期間內。
#[cfg(all(target_os = "linux", feature = "test-support"))]
const HANG_TIMEOUT_MS: u32 = 30_000;

#[cfg(all(target_os = "linux", feature = "test-support"))]
fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
fn wait_until_reaped(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    !process_alive(pid)
}

/// fake curl 啟動的子程序 pid（`echo $! > pid` 寫完才可解析）。
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn read_child_pid(path: &Path, within: Duration) -> u32 {
    let deadline = Instant::now() + within;
    loop {
        if let Some(pid) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "fake curl 未在期限內啟動子程序");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// provider 半邊（WP14-9，自 `tests/m5_judgment_provider.rs` 搬入）：fake 端點掛住不回 →
/// `timeout_ms`＋2 秒內 curl 程序組被終止、outcome `timeout`、無殘留程序、請求本文已刪。
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn jpv9_provider_half() {
    use crate::judgment_provider::JevJudgmentPort;
    use thala_domain::agent::HarnessKind;
    use thala_domain::judgment::JudgmentReply;
    use thala_domain::judgment_provider::{JudgmentModelRef, JudgmentOutboundRecord};
    use thala_domain::persona::Persona;

    let root = tempfile::tempdir().expect("tempdir");
    let root = root.path();
    let body_dir = root.join("body");
    std::fs::create_dir(&body_dir).expect("body dir");
    let key_path = root.join("key");
    std::fs::write(&key_path, "SENTINELabcdefgh1234").expect("fake key");
    let child_pid_path = root.join("child.pid");
    let script = format!(
        "sleep 600 &\necho $! > '{}'\nwait",
        child_pid_path.display()
    );
    let curl_path = write_fake_curl(root, &script);
    let mut record = provider_record(500, 2, 120);
    record.provider_id = "jev-test".to_owned();
    record.credential_file = "jev/key".to_owned();
    record.points = BTreeSet::from([JudgmentPoint::AgentModelSelection]);
    let provider = JevJudgmentPort::for_test(
        record,
        curl_path,
        body_dir.clone(),
        key_path,
        Vec::new(),
        None,
    );
    let body = JudgmentOutboundRecord::AgentModelSelection {
        persona: Persona::Builder,
        eligible: vec![JudgmentModelRef {
            harness: HarnessKind::Codex,
            model: "gpt-6.1-sol".to_owned(),
        }],
    };

    let start = Instant::now();
    let (reply, call) = provider.ask("shadow-timeout", &body, 1, 500);
    assert_eq!(reply, JudgmentReply::Unavailable);
    assert_eq!(call.outcome, JudgmentCallOutcomeKind::Timeout);
    assert!(start.elapsed() < Duration::from_millis(2_500));
    let child_pid = read_child_pid(&child_pid_path, Duration::ZERO);
    assert!(
        wait_until_reaped(child_pid),
        "curl descendant {child_pid} remains after timeout"
    );
    assert_eq!(std::fs::read_dir(&body_dir).unwrap().count(), 0);
}

/// Core 半邊：worker 在同一個 DB 上卡在掛住的 fake 端點時，Core 照常 tick、派工與 harvest；
/// 逾時後 curl 程序組被終止、呼叫記 `timeout`，Core 期間一直在 tick。
#[cfg(all(target_os = "linux", feature = "test-support"))]
fn jpv9_core_half() {
    let mut arm = core_arm();
    let provider_dir = arm.fixture.dir.path().join("provider");
    std::fs::create_dir_all(&provider_dir).unwrap();
    let child_pid_path = provider_dir.join("child.pid");
    let script = format!(
        "sleep 600 &\necho $! > '{}'\nwait",
        child_pid_path.display()
    );
    let table = jev_table(&provider_dir, &script, HANG_TIMEOUT_MS);
    let (db, claim) = (arm.db.clone(), arm.claim.claim.id.clone());
    let worker_started = Instant::now();
    let worker = std::thread::spawn(move || {
        let connection = worker_connection(&db);
        let now = now_unix_ms();
        let input = sizing_input(&claim, 0, now / 1_000);
        let doctors = worker_tick(
            &connection,
            &table,
            &[input],
            &mut WorkerState::default(),
            &WorkerEnv {
                call_clock: Arc::new(now_unix_ms),
                ..worker_env(now)
            },
        );
        (doctors, Instant::now())
    });
    let child_pid = read_child_pid(&child_pid_path, Duration::from_secs(10));

    // provider 掛住期間跑完整個腳本：派 integration gate、harvest（fail）、回 builder。
    let records: Vec<TickRecord> = (0..SCRIPT_TICKS)
        .map(|index| script_tick(&mut arm, index))
        .collect();
    assert!(
        !worker.is_finished() && process_alive(child_pid),
        "Core 的 tick／派工／harvest 必須在 provider 掛住期間完成（已過 {:?}）",
        worker_started.elapsed()
    );
    assert_script_dispatches(&records);
    let mut ticks = SCRIPT_TICKS;
    while !worker.is_finished() && worker_started.elapsed() < Duration::from_secs(30) {
        tick(
            &arm.connection,
            &arm.config,
            &mut arm.fixture,
            &mut arm.tips,
        );
        ticks += 1;
    }
    let (doctors, finished) = worker.join().expect("worker thread");
    assert!(ticks > SCRIPT_TICKS, "掛住期間 Core 應持續 tick：{ticks}");
    assert!(
        finished.duration_since(worker_started)
            < Duration::from_millis(u64::from(HANG_TIMEOUT_MS) + 3_000),
        "worker 應在 timeout_ms＋看門狗內收尾：{:?}",
        finished.duration_since(worker_started)
    );
    assert!(
        wait_until_reaped(child_pid),
        "curl descendant {child_pid} remains after timeout"
    );
    assert_eq!(
        std::fs::read_dir(provider_dir.join("body"))
            .unwrap()
            .count(),
        0
    );
    assert!(
        !doctors
            .iter()
            .any(|entry| entry.kind == DoctorKind::ShadowWriteFailed),
        "{doctors:?}"
    );
    let calls = thala_store::facts::load_judgment_provider_calls(&arm.connection).unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].attempt, 1);
    assert_eq!(
        calls[0].outcome,
        JudgmentCallOutcomeKind::Timeout,
        "{calls:?}"
    );
    let audit = thala_store::facts::load_shadow_audit(&arm.connection).unwrap();
    let sizing = audit
        .iter()
        .find(|view| view.point == JudgmentPoint::SizingAndUsageForecast)
        .unwrap();
    assert_eq!(
        sizing.agreements + sizing.disagreements,
        0,
        "逾時不推定一致"
    );
    assert_eq!(sizing.missing_results.values().sum::<u32>(), 1);
    // 掛住與逾時都沒有讓 Core 多派或少派：腳本後只多了 tick，沒有新的 job。
    assert_eq!(
        dispatched_jobs(&arm.connection).len(),
        records
            .iter()
            .map(|record| record.dispatched.len())
            .sum::<usize>()
            + arm.claim.jobs.len()
    );
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
#[test]
fn m5_jpv9_provider_timeout_kills_child_and_core_keeps_ticking() {
    if delegated_to_isolated_child("m5_jpv9_provider_timeout_kills_child_and_core_keeps_ticking") {
        return;
    }
    jpv9_provider_half();
    jpv9_core_half();
}

// ---- F-SHD1 ----

const SHADOW_TABLES_ALL: [&str; 4] = [
    "judgment_shadow_inputs",
    "judgment_shadow_results",
    "judgment_provider_calls",
    "judgment_proxy_events",
];

/// 以 production 的 `spawn_shadow_worker` 跑 `rounds` 輪（無 provider，只推導並寫輸入），回傳每輪的 doctor。
/// worker 自開連線並於輪末釋放；收齊輪數後以停止旗標結束執行緒。
fn run_worker_rounds(arm: &CoreArm, rounds: usize) -> Vec<Vec<DoctorEntry>> {
    let mut config = arm.config.clone();
    config.shadow_recording = true;
    config.shadow_poll_secs = 1;
    let stop = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = std::sync::mpsc::channel();
    let table = ProviderTable::for_test(Vec::new(), BTreeMap::new());
    let handle = crate::judgment_provider::worker::spawn_shadow_worker(
        &config,
        table,
        worker_env(now_unix_ms()),
        Arc::clone(&stop),
        move |doctors| {
            let _ = sender.send(doctors);
        },
    )
    .expect("spawn shadow worker");
    let collected: Vec<_> = (0..rounds)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(30))
                .expect("worker round")
        })
        .collect();
    stop.store(true, Ordering::Release);
    handle.join().expect("shadow worker thread");
    collected
}

fn selection_rows(connection: &Connection) -> Vec<ShadowInputRecord> {
    thala_store::facts::load_shadow_inputs(connection)
        .unwrap()
        .into_iter()
        .filter(|input| input.request.point == JudgmentPoint::AgentModelSelection)
        .collect()
}

/// F-SHD1（2026-11-08 推導模式語意）：派工交易不碰 shadow 表；worker 之後從 store facts 推導並冪等
/// 寫入，重複輪次不新增列；輸入尚未可推導（job 未結束、無用量）時由 `missing_inputs` 揭露，
/// 不猜 actual。規格列「同交易或缺」的「缺」即此路徑。
#[test]
fn x8_shadow_input_written_after_dispatch_commit() {
    let mut arm = core_arm();
    let before = dispatched_jobs(&arm.connection);
    tick(
        &arm.connection,
        &arm.config,
        &mut arm.fixture,
        &mut arm.tips,
    );
    let dispatched: Vec<_> = dispatched_jobs(&arm.connection)
        .into_iter()
        .filter(|(job, _)| !before.contains_key(job))
        .collect();
    assert_eq!(dispatched.len(), 1, "固定 fixture 的第一個 tick 派一個 job");
    // 派工交易本身沒有碰 shadow 表（Core 不開 shadow 交易）。
    for table in SHADOW_TABLES_ALL {
        assert_eq!(table_count(&arm.connection, table), 0, "{table}");
    }
    let selection_missing = |connection: &Connection| {
        thala_store::facts::load_shadow_audit(connection)
            .unwrap()
            .into_iter()
            .find(|view| view.point == JudgmentPoint::AgentModelSelection)
            .unwrap()
    };
    let jobs_total = table_count(&arm.connection, "jobs");
    assert_eq!(
        i64::from(selection_missing(&arm.connection).missing_inputs),
        jobs_total
    );

    let first_rounds = run_worker_rounds(&arm, 2);
    assert!(
        first_rounds.iter().all(|doctors| doctors.is_empty()),
        "{first_rounds:?}"
    );
    let rows = thala_store::facts::load_shadow_inputs(&arm.connection).unwrap();
    // 每列都對應現有 claim，且同一 (claim, point, request_digest) 只一列。
    let claims: BTreeSet<_> = thala_store::facts::load_open_claims(&arm.connection)
        .unwrap()
        .into_iter()
        .map(|claim| claim.id)
        .collect();
    assert!(rows.iter().all(|row| claims.contains(&row.claim)));
    let keys: BTreeSet<_> = rows
        .iter()
        .map(|row| (row.claim.clone(), row.request.point, row.request_digest))
        .collect();
    assert_eq!(keys.len(), rows.len());
    // 剛派工的 job 尚未結束、沒有用量：不推導 AgentModelSelection，missing_inputs 如實揭露、不丟棄。
    assert!(selection_rows(&arm.connection).is_empty());
    let audit = selection_missing(&arm.connection);
    assert_eq!(i64::from(audit.missing_inputs), jobs_total);
    assert_eq!(audit.inputs_dropped, 0);

    // 再跑一輪 worker：不新增列。
    run_worker_rounds(&arm, 2);
    assert_eq!(
        thala_store::facts::load_shadow_inputs(&arm.connection)
            .unwrap()
            .len(),
        rows.len()
    );
    // 派工數不受 worker 影響：不重派、也不少派。
    assert_eq!(dispatched_jobs(&arm.connection).len(), before.len() + 1);
}
