#![cfg(feature = "test-support")]

//! M5 WP5（`m5-interventions-audit`）的 CLI fixture（規格 §4.14、§13.2 WP5）。
//! 已實作的子命令改以行為 fixture 驗證（`intervene record`：WP5-2）；其餘子命令仍只回「尚未實作」（退出碼 2），
//! 由後續子任務逐一以行為 fixture 取代。

mod common;

use std::collections::BTreeSet;
use std::process::Output;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use thala_daemon::cli_m5::witness::witness_scan_once;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::ids::{ClaimId, DecisionId, NonEmptyString, Seq};
use thala_domain::intervention::{
    counted_intervention_kinds, InterventionActionKind, InterventionKind, InterventionRecord,
    InterventionSourceKind,
};
use thala_domain::intervention::{WitnessMismatchKind, WitnessVerdict};
use thala_domain::measurement::TAXONOMY_REVISION;
use thala_store::connection::StoreError;

fn run_cli(args: &[&str]) -> Output {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    common::cli::run(&runtime, &config, args).expect("run thala")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// clap 說明的「Commands」段每行以子命令名起頭；以首個詞完整比對，避免誤中說明文字。
fn lists_subcommand(help: &str, name: &str) -> bool {
    help.lines()
        .any(|line| line.split_whitespace().next() == Some(name))
}

#[test]
fn m5_wp5_intervene_help_lists_subcommands() {
    let root = run_cli(&["--help"]);
    assert_eq!(root.status.code(), Some(0), "{}", stderr_text(&root));
    let root_help = stdout_text(&root);
    assert!(lists_subcommand(&root_help, "intervene"), "{root_help}");
    assert!(lists_subcommand(&root_help, "ops"), "{root_help}");

    let intervene = run_cli(&["intervene", "--help"]);
    assert_eq!(
        intervene.status.code(),
        Some(0),
        "{}",
        stderr_text(&intervene)
    );
    let intervene_help = stdout_text(&intervene);
    for name in [
        "record",
        "unclassified",
        "follow-up",
        "confirm-witness",
        "retract",
    ] {
        assert!(
            lists_subcommand(&intervene_help, name),
            "intervene help 缺少 {name}：{intervene_help}"
        );
    }

    let ops = run_cli(&["ops", "--help"]);
    assert_eq!(ops.status.code(), Some(0), "{}", stderr_text(&ops));
    let ops_help = stdout_text(&ops);
    assert!(lists_subcommand(&ops_help, "receipt"), "{ops_help}");

    let receipt = run_cli(&["ops", "receipt", "--help"]);
    assert_eq!(receipt.status.code(), Some(0), "{}", stderr_text(&receipt));
    let receipt_help = stdout_text(&receipt);
    assert!(
        receipt_help.contains("thala-ctl"),
        "ops receipt 說明須註明由 thala-ctl hook 呼叫：{receipt_help}"
    );
}

#[test]
fn m5_wp5_unimplemented_handlers_exit_2() {
    let cases: &[&[&str]] = &[
        &["intervene", "unclassified"],
        &[
            "intervene",
            "unclassified",
            "--classify",
            "op-1",
            "--reason",
            "triage",
        ],
        &[
            "intervene",
            "follow-up",
            "--intervention",
            "int-1",
            "--issue",
            "7",
        ],
        &[
            "intervene",
            "confirm-witness",
            "--intervention",
            "int-1",
            "--note",
            "rebase",
        ],
        &[
            "intervene",
            "retract",
            "--intervention",
            "int-1",
            "--signoff",
            "sig-1",
            "--reason",
            "false-positive",
        ],
        &["ops", "receipt", "--op", "op-1", "--head", "abc123"],
    ];
    for args in cases {
        let output = run_cli(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} 應為退出碼 2：stderr={}",
            stderr_text(&output)
        );
        assert!(
            stderr_text(&output).contains("尚未實作"),
            "{args:?} 應回「尚未實作」：stderr={}",
            stderr_text(&output)
        );
    }
}

// ---- WP5-2：`intervene record`（§6.2、§6.5、§4.14；F-INT1、F-INT4、F-INT7 的 record 部分、F-P4-3）----

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs()
}

fn count_rows(config: &thala_daemon::config::DaemonConfig, sql: &str) -> i64 {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("open isolated state read-only");
    connection
        .query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

fn count_on(connection: &Connection, sql: &str) -> i64 {
    connection
        .query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

/// 以 `thala submit` 建立一筆 claim（FK：介入與 decision 都綁 claim）。
fn seed_claim(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    claim: &str,
) {
    let input = common::cli::write_submit(runtime, claim, true).expect("write submit record");
    let output = common::cli::run(
        runtime,
        config,
        &["submit", "--file", input.to_str().expect("UTF-8 temp path")],
    )
    .expect("run thala submit");
    assert!(output.status.success(), "{}", stderr_text(&output));
}

fn record_args<'a>(claim: Option<&'a str>, kind: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["intervene", "record"];
    if let Some(claim) = claim {
        args.extend(["--claim", claim]);
    }
    args.extend(["--kind", kind, "--detail", "fixture detail"]);
    args.extend_from_slice(extra);
    args
}

fn store_intervention(claim: Option<&str>, kind: InterventionKind) -> InterventionRecord {
    InterventionRecord {
        id: String::new(),
        claim: claim.map(ClaimId::from),
        freeze: None,
        taxonomy_revision: TAXONOMY_REVISION.to_owned(),
        kind,
        source: InterventionSourceKind::MainAgentDeclared,
        actions: if kind == InterventionKind::BreakGlass {
            BTreeSet::from([InterventionActionKind::ManualRestart])
        } else {
            BTreeSet::new()
        },
        detail: NonEmptyString::new("fixture detail").expect("non-empty detail"),
        decision: None,
        op_id: None,
        signoff: None,
        detection_key: None,
        occurred_unix: 100,
        recorded_unix: 100,
        recorded_seq: Seq(0),
    }
}

#[test]
fn s18_1_intervene_refuses_kind_outside_frozen_taxonomy() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-f1");

    // 未知 kind：REFUSED（退出 3），不寫任何介入列。
    let unknown = common::cli::run(
        &runtime,
        &config,
        &record_args(Some("claim-f1"), "made_up_kind", &[]),
    )
    .expect("run thala intervene record");
    assert_eq!(unknown.status.code(), Some(3), "{}", stderr_text(&unknown));
    assert!(stderr_text(&unknown).contains("不在凍結的分類表"));
    assert_eq!(count_rows(&config, "SELECT count(*) FROM interventions"), 0);

    // 舊 taxonomy_revision：與 CLI 共用的 store 守門同一路徑，必為 REFUSED，且不寫列。
    let connection = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let mut stale = store_intervention(Some("claim-f1"), InterventionKind::ManualRetry);
    stale.taxonomy_revision = "m5-taxonomy-0".to_owned();
    match thala_store::write::record_intervention(&connection, &stale, None) {
        Err(StoreError::InvalidData(message)) => {
            assert!(message.starts_with("REFUSED"), "{message}");
        }
        other => panic!("舊 taxonomy_revision 應為 REFUSED：{other:?}"),
    }
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM interventions"),
        0
    );
}

#[test]
fn s18_1_intervene_answer_writes_manual_recovery_decision_atomically() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-f4");
    let connection = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");

    let decision = Decision {
        id: DecisionId::from("manual-recovery-f4"),
        claim: Some(ClaimId::from("claim-f4")),
        kind: DecisionKind::BlockedResolved {
            reason_resolved: "fixed".to_owned(),
        },
        seq: Seq(0),
    };
    let record = store_intervention(Some("claim-f4"), InterventionKind::ManualRetry);

    // 注入失敗：decision 寫入之後、interventions 寫入時中止（同一交易必須整筆回滾）。
    connection
        .execute_batch(
            "CREATE TRIGGER f4_inject_intervention_failure BEFORE INSERT ON interventions
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .expect("install failure injection");
    assert!(
        thala_store::write::record_intervention(&connection, &record, Some(&decision)).is_err()
    );
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decisions WHERE decision_id = 'manual-recovery-f4'"
        ),
        0,
        "注入失敗後不得留下孤立的 decision"
    );
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decision_clock WHERE decision_id = 'manual-recovery-f4'"
        ),
        0
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM interventions"),
        0
    );

    // 對照：移除注入後同一呼叫兩列皆寫入（證明上面的回滾來自注入，而非其他原因）。
    connection
        .execute_batch("DROP TRIGGER f4_inject_intervention_failure;")
        .expect("remove failure injection");
    let written = thala_store::write::record_intervention(&connection, &record, Some(&decision))
        .expect("record with answer");
    assert_eq!(written.decision, Some(decision.id.clone()));
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decisions WHERE decision_id = 'manual-recovery-f4' AND origin = 'manual_recovery'"
        ),
        1
    );
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decision_clock WHERE decision_id = 'manual-recovery-f4'"
        ),
        1
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM interventions"),
        1
    );

    // CLI 反例：`--answer` 指向不存在的問題時 REFUSED（退出 3），不寫 decision 也不寫介入列。
    let answer = runtime.root.path().join("answer-f4.json");
    std::fs::write(&answer, br#""approve""#).expect("write answer fixture");
    let refused = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "record",
            "--claim",
            "claim-f4",
            "--kind",
            "manual_retry",
            "--detail",
            "answer without question",
            "--answer",
            answer.to_str().expect("UTF-8 temp path"),
            "--question",
            "7",
        ],
    )
    .expect("run thala intervene record");
    assert_eq!(refused.status.code(), Some(3), "{}", stderr_text(&refused));
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decisions WHERE origin = 'manual_recovery'"
        ),
        1,
        "被拒的 --answer 不得新增 manual_recovery decision"
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM interventions"),
        1
    );
}

#[test]
fn s17d_6_break_glass_without_verified_follow_up_issue_blocks_finalize() {
    // 本測試先覆蓋 record 部分（WP5-2）；follow-up 讀回與定稿阻擋由 WP5-6／WP6 補上同名斷言。
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let now = now_unix();

    // 缺 --occurred → REFUSED（退出 3）。
    let missing_occurred = common::cli::run(
        &runtime,
        &config,
        &record_args(None, "break_glass", &["--action", "manual_restart"]),
    )
    .expect("run thala intervene record");
    assert_eq!(missing_occurred.status.code(), Some(3));
    assert!(stderr_text(&missing_occurred).contains("--occurred"));

    // 未列動作 → REFUSED。
    let no_action = common::cli::run(
        &runtime,
        &config,
        &record_args(None, "break_glass", &["--occurred", &now.to_string()]),
    )
    .expect("run thala intervene record");
    assert_eq!(no_action.status.code(), Some(3));

    // --occurred 晚於現在、或早於七天之前 → REFUSED。
    let future = (now + 3600).to_string();
    let too_old = (now - 8 * 24 * 60 * 60).to_string();
    for occurred in [future.as_str(), too_old.as_str()] {
        let output = common::cli::run(
            &runtime,
            &config,
            &record_args(
                None,
                "break_glass",
                &["--action", "manual_restart", "--occurred", occurred],
            ),
        )
        .expect("run thala intervene record");
        assert_eq!(
            output.status.code(),
            Some(3),
            "occurred={occurred}: {}",
            stderr_text(&output)
        );
    }
    assert_eq!(count_rows(&config, "SELECT count(*) FROM interventions"), 0);

    // 合法 break_glass（無 claim）：寫一列，建議 issue 文字含 thala-int:<id>。
    let occurred = now.to_string();
    let output = common::cli::run(
        &runtime,
        &config,
        &record_args(
            None,
            "break_glass",
            &["--action", "manual_restart", "--occurred", &occurred],
        ),
    )
    .expect("run thala intervene record");
    assert!(output.status.success(), "{}", stderr_text(&output));
    let id = {
        let connection = thala_store::connection::open_read_only(common::cli::state_db(&config))
            .expect("open isolated state read-only");
        connection
            .query_row(
                "SELECT intervention_id FROM interventions WHERE kind = 'break_glass'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("break_glass row")
    };
    let stdout = stdout_text(&output);
    assert!(
        stdout.contains(&format!("thala-int:{id}")),
        "建議 issue 文字須含標記 thala-int:{id}：{stdout}"
    );
    assert!(stdout.contains("follow-up"), "{stdout}");
    assert!(
        stdout.contains(&format!("occurred_unix={occurred}"))
            && stdout.contains("actions=manual_restart")
            && stdout.contains("claim=無"),
        "事件摘要須含時刻、動作與 claim：{stdout}"
    );
    assert_eq!(
        count_rows(
            &config,
            "SELECT count(*) FROM interventions WHERE kind = 'break_glass' AND claim_id IS NULL"
        ),
        1
    );
}

#[test]
fn p4_unqualified_scope_reapproval_recorded_not_counted() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-p4");

    let output = common::cli::run(
        &runtime,
        &config,
        &record_args(Some("claim-p4"), "unqualified_reapproval", &[]),
    )
    .expect("run thala intervene record");
    assert!(output.status.success(), "{}", stderr_text(&output));
    assert_eq!(
        count_rows(
            &config,
            "SELECT count(*) FROM interventions WHERE kind = 'unqualified_reapproval'"
        ),
        1
    );

    // 計入數不變：UnqualifiedReapproval 不在計入清單，計入種類的列數仍為 0。
    assert!(!counted_intervention_kinds().contains(&InterventionKind::UnqualifiedReapproval));
    let counted_names: Vec<String> = counted_intervention_kinds()
        .iter()
        .map(|kind| {
            serde_json::to_value(kind)
                .expect("kind serializes")
                .as_str()
                .expect("kind is a string")
                .to_owned()
        })
        .collect();
    let in_list = counted_names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        count_rows(
            &config,
            &format!("SELECT count(*) FROM interventions WHERE kind IN ({in_list})")
        ),
        0
    );
}

/// §6.2 第 2 點：非 break-glass 缺 claim、`MalfunctionDecision` 缺 decision → `REFUSED`（退出 3），不寫列。
#[test]
fn m5_wp5_record_refuses_structural_violations() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-s62");

    let without_claim =
        common::cli::run(&runtime, &config, &record_args(None, "manual_retry", &[]))
            .expect("run thala intervene record");
    assert_eq!(
        without_claim.status.code(),
        Some(3),
        "{}",
        stderr_text(&without_claim)
    );
    assert!(stderr_text(&without_claim).contains("--claim"));

    let malfunction_without_decision = common::cli::run(
        &runtime,
        &config,
        &record_args(Some("claim-s62"), "malfunction_decision", &[]),
    )
    .expect("run thala intervene record");
    assert_eq!(
        malfunction_without_decision.status.code(),
        Some(3),
        "{}",
        stderr_text(&malfunction_without_decision)
    );

    assert_eq!(count_rows(&config, "SELECT count(*) FROM interventions"), 0);
}

// ---- WP5-3：witness 掃描與自動 BreakGlass（§6.6 第 2～4 點；F-WIT2、F-WIT3、F-WIT6、F-WIT8）----

/// 自動列的欄位（witness 測試比對用）。
#[derive(Debug)]
struct DetectedRow {
    source: String,
    kind: String,
    claim: Option<String>,
    actions: String,
    detection_key: Option<String>,
}

fn detected_rows(config: &thala_daemon::config::DaemonConfig) -> Vec<DetectedRow> {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("open isolated state read-only");
    let mut statement = connection
        .prepare(
            "SELECT source, kind, claim_id, actions_json, detection_key FROM interventions
             WHERE source = 'detected_by_witness' ORDER BY recorded_seq",
        )
        .expect("prepare detected rows");
    statement
        .query_map([], |row| {
            Ok(DetectedRow {
                source: row.get(0)?,
                kind: row.get(1)?,
                claim: row.get(2)?,
                actions: row.get(3)?,
                detection_key: row.get(4)?,
            })
        })
        .expect("query detected rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect detected rows")
}

/// 直連（不經 store API、不 bump）的連線：recursive_triggers=OFF（§6.6 第 2 點直連 REPLACE 情境）、
/// foreign_keys=OFF（模擬不受 store 守門的連線；被 claim 參照的 spec 才能被直接刪除，供 F-WIT3 使用）。
fn direct_connection(config: &thala_daemon::config::DaemonConfig) -> Connection {
    let connection =
        Connection::open(common::cli::state_db(config)).expect("open direct connection");
    connection
        .pragma_update(None, "recursive_triggers", "OFF")
        .expect("direct connection recursive_triggers OFF");
    connection
        .pragma_update(None, "foreign_keys", "OFF")
        .expect("direct connection foreign_keys OFF");
    connection
}

fn has_mismatch(verdicts: &[WitnessVerdict], table: &str, kind: WitnessMismatchKind) -> bool {
    verdicts.iter().any(|verdict| {
        matches!(
            verdict,
            WitnessVerdict::Mismatch { table: found, kind: found_kind, .. }
                if found == table && *found_kind == kind
        )
    })
}

/// F-WIT2：另一連線直接 INSERT → RowsAdded＋自動 BreakGlass(DirectDb)；同一偵測重掃不重寫（detection_key 去重）。
/// 變異驗證（手動、未在本次實跑）：拿掉 store 的 `witness_bump`（write.rs 各 INSERT 路徑）後，`seed_claim` 寫入的
/// specs 列不再計入 `state_witness`，經 store 寫入後的基線掃描（下方第一個斷言）就會誤報 RowsAdded，本測試即紅；
/// 拿掉 `witness_check` 的計數比對（witness_verdict）同樣使直連 INSERT 的 RowsAdded 斷言即紅。
#[test]
fn m5_wit2_direct_insert_detected_rows_added() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w2");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");

    // 經 store API 寫入後基線一致，無自動列。
    let baseline = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert!(baseline.is_empty(), "{baseline:?}");
    assert!(detected_rows(&config).is_empty());

    // 直連 INSERT 一列 specs（append-only、不 bump）。
    direct_connection(&config)
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
             VALUES ('direct-w2', 1, '{}', 'direct-digest', NULL, 999)",
            [],
        )
        .expect("direct insert");

    let now = now_unix();
    let verdicts = witness_scan_once(&store, now).expect("witness scan");
    assert!(
        has_mismatch(&verdicts, "specs", WitnessMismatchKind::RowsAdded),
        "{verdicts:?}"
    );
    let rows = detected_rows(&config);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(row.source, "detected_by_witness");
    assert_eq!(row.kind, "break_glass");
    assert_eq!(row.claim, None);
    assert!(row.actions.contains("direct_db"), "{}", row.actions);
    assert_eq!(row.detection_key.as_deref(), Some("witness:specs:1:2"));

    // 同一未符狀態重掃：仍回報不符，但不再寫列（§6.6 第 4 點 detection_key 去重）。
    let again = witness_scan_once(&store, now).expect("second witness scan");
    assert!(has_mismatch(
        &again,
        "specs",
        WitnessMismatchKind::RowsAdded
    ));
    assert_eq!(detected_rows(&config).len(), 1);
}

/// F-WIT3：停用 `specs_no_delete` 後直連刪列 → RowsRemoved（並由觸發器集合比對另報 TriggerSetDrift）。
#[test]
fn m5_wit3_direct_delete_detected_rows_removed() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w3");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    let direct = direct_connection(&config);
    direct
        .execute_batch("DROP TRIGGER specs_no_delete;")
        .expect("disable append-only guard");
    let deleted = direct
        .execute("DELETE FROM specs", [])
        .expect("direct delete");
    assert_eq!(deleted, 1, "seeded claim 應只有一列 specs");

    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert!(
        has_mismatch(&verdicts, "specs", WitnessMismatchKind::RowsRemoved),
        "{verdicts:?}"
    );
    let rows = detected_rows(&config);
    assert!(
        rows.iter()
            .any(|row| row.detection_key.as_deref() == Some("witness:specs:1:0")),
        "RowsRemoved 應自動寫 BreakGlass：{rows:?}"
    );
}

/// F-WIT6：檢查與另一交易（INSERT＋bump）並行時不誤報。writer 持有未提交的 INSERT＋state_witness 更新，
/// 檢查只能看到提交前的一致快照（不得出現「列已加、計數未加」或反向的不一致）；提交後仍一致。
#[test]
fn m5_wit6_witness_compare_in_single_read_snapshot() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w6");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");

    // writer 走 store 連線（帶 TEMP 稽核觸發器），以 witness_bump 更新計數，與 store 寫入路徑一致。
    let writer =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open writer");
    writer
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("begin writer transaction");
    writer
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
             VALUES ('inflight-w6', 1, '{}', 'inflight-digest', NULL, 998)",
            [],
        )
        .expect("in-flight insert");
    // 與 store 寫入同交易：列與計數一起提交。
    thala_store::write::witness_bump(&writer, "specs", 1).expect("in-flight bump");

    let during = witness_scan_once(&store, now_unix()).expect("witness scan during write");
    assert!(during.is_empty(), "未提交的交易不得造成誤報：{during:?}");

    writer.execute_batch("COMMIT;").expect("commit writer");
    let after = witness_scan_once(&store, now_unix()).expect("witness scan after commit");
    assert!(after.is_empty(), "同交易提交後仍應一致：{after:?}");
    assert!(detected_rows(&config).is_empty());
}

/// F-WIT8：直連（recursive_triggers=OFF）`INSERT OR REPLACE` 一列 specs → 筆數不變、rowid 跳號 → RowidGapGrew＋自動列；
/// store 連線同句因 `specs_no_delete` ABORT。變異：拿掉 rowid_gap 比對即漏抓（此時筆數與基線皆相同）。
#[test]
fn m5_wit8_direct_replace_append_only_detected_rowid_gap() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w8");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    let (spec_id, version, content_json, content_digest, created_seq): (
        String,
        i64,
        String,
        String,
        i64,
    ) = store
        .query_row(
            "SELECT spec_id, version, content_json, content_digest, created_seq FROM specs LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .expect("seeded spec row");

    // store 連線（recursive_triggers=ON）同句：REPLACE 的隱含 DELETE 觸發 specs_no_delete → ABORT。
    let replace_sql = "INSERT OR REPLACE INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
                       VALUES (?1, ?2, ?3, ?4, NULL, ?5)";
    let params = rusqlite::params![spec_id, version, content_json, content_digest, created_seq];
    let aborted = store.execute(replace_sql, params);
    assert!(
        aborted.is_err(),
        "store 連線的 REPLACE 應被 specs_no_delete 擋下"
    );
    assert!(aborted
        .expect_err("abort")
        .to_string()
        .contains("append-only"));

    // 直連 REPLACE：不觸發 DELETE 守衛，筆數不變、新列取得 max(rowid)+1。
    direct_connection(&config)
        .execute(replace_sql, params)
        .expect("direct replace");
    assert_eq!(
        count_on(&store, "SELECT count(*) FROM specs"),
        1,
        "直連 REPLACE 後筆數應不變"
    );

    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert!(
        has_mismatch(&verdicts, "specs", WitnessMismatchKind::RowidGapGrew),
        "{verdicts:?}"
    );
    let rows = detected_rows(&config);
    assert!(
        rows.iter().any(|row| row.kind == "break_glass"
            && row.detection_key.as_deref() == Some("rowid:specs:1")),
        "RowidGapGrew 應自動寫 BreakGlass：{rows:?}"
    );
}
