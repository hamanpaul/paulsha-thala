#![cfg(feature = "test-support")]

//! M5 WP5（`m5-interventions-audit`）的 CLI fixture（規格 §4.14、§13.2 WP5）。
//! 已實作的子命令改以行為 fixture 驗證（`record`：WP5-2；`confirm-witness`／`retract`：WP5-5）；其餘子命令仍只回「尚未實作」（退出碼 2），
//! 由後續子任務逐一以行為 fixture 取代。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Output;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use sha2::{Digest as _, Sha256};
use thala_daemon::cli_m5::ops::{audit_ops_file, audit_ops_log};
use thala_daemon::cli_m5::witness::witness_scan_once;
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::ids::{CandidateId, ClaimId, DecisionId, NonEmptyString, Seq, WorkDiffId};
use thala_domain::intervention::{
    counted_intervention_kinds, violates_direct_rescue, InterventionActionKind, InterventionKind,
    InterventionRecord, InterventionSourceKind,
};
use thala_domain::intervention::{CommandClassRecord, OperatorActionRecord, OperatorAuditVerdict};
use thala_domain::intervention::{WitnessMismatchKind, WitnessVerdict};
use thala_domain::measurement::{unattributed_break_glass, TAXONOMY_REVISION};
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

    // 無凍結且未指定 repo → REFUSED；CLI 不自行猜測 issue 所屬 repo。
    let no_repo = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "follow-up",
            "--intervention",
            &id,
            "--issue",
            "43",
        ],
    )
    .expect("run thala intervene follow-up");
    assert_eq!(no_repo.status.code(), Some(3), "{}", stderr_text(&no_repo));
    assert!(
        stderr_text(&no_repo).contains("repo"),
        "{}",
        stderr_text(&no_repo)
    );

    // issue 必須是無前導零的十進位正整數；錯誤格式屬用法錯誤（退出 2）。
    for issue in ["0", "012", "#12", "1.5"] {
        let malformed = common::cli::run(
            &runtime,
            &config,
            &[
                "intervene",
                "follow-up",
                "--intervention",
                &id,
                "--issue",
                issue,
                "--repo",
                "owner/repo",
            ],
        )
        .expect("run thala intervene follow-up");
        assert_eq!(
            malformed.status.code(),
            Some(2),
            "issue={issue}: {}",
            stderr_text(&malformed)
        );
    }

    // ManualRetry 即使有合法 issue key，也由 break-glass-only 觸發器拒絕。
    seed_claim(&runtime, &config, "claim-int7-follow-up");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let manual_retry = thala_store::write::record_intervention(
        &store,
        &store_intervention(Some("claim-int7-follow-up"), InterventionKind::ManualRetry),
        None,
    )
    .expect("seed ManualRetry intervention");
    let refused = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "follow-up",
            "--intervention",
            &manual_retry.id,
            "--issue",
            "44",
            "--repo",
            "owner/repo",
        ],
    )
    .expect("run thala intervene follow-up");
    assert_eq!(refused.status.code(), Some(3), "{}", stderr_text(&refused));
    assert!(
        stderr_text(&refused).contains("只能接 break-glass"),
        "{}",
        stderr_text(&refused)
    );
    assert!(thala_store::facts::load_intervention_follow_ups(&store)
        .expect("load follow-up rows")
        .is_empty());

    // break-glass 登記成功後會排入 forge 讀回請求，並輸出可貼入 issue 的標記與事件摘要。
    let follow_up = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "follow-up",
            "--intervention",
            &id,
            "--issue",
            "42",
            "--repo",
            "owner/repo",
        ],
    )
    .expect("run thala intervene follow-up");
    assert_eq!(
        follow_up.status.code(),
        Some(0),
        "{}",
        stderr_text(&follow_up)
    );
    let follow_up_text = stdout_text(&follow_up);
    assert!(
        follow_up_text.contains(&format!("thala-int:{id}")),
        "{follow_up_text}"
    );
    assert!(
        follow_up_text.contains(&format!("occurred_unix={occurred}")),
        "{follow_up_text}"
    );
    assert!(
        follow_up_text.contains("actions=manual_restart"),
        "{follow_up_text}"
    );
    assert!(follow_up_text.contains("owner/repo#42"), "{follow_up_text}");

    // 多筆 break-glass 可共用 issue；建議文字列出每筆標記，pending refresh 仍只一列。
    let second = common::cli::run(
        &runtime,
        &config,
        &record_args(
            None,
            "break_glass",
            &["--action", "manual_restart", "--occurred", &occurred],
        ),
    )
    .expect("record second break-glass");
    assert!(second.status.success(), "{}", stderr_text(&second));
    let second_id = thala_store::facts::load_interventions(&store)
        .expect("load interventions")
        .into_iter()
        .find(|record| record.id != id && record.kind == InterventionKind::BreakGlass)
        .expect("second break-glass")
        .id;
    let shared_issue = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "follow-up",
            "--intervention",
            &second_id,
            "--issue",
            "42",
            "--repo",
            "owner/repo",
        ],
    )
    .expect("register shared follow-up issue");
    assert_eq!(
        shared_issue.status.code(),
        Some(0),
        "{}",
        stderr_text(&shared_issue)
    );
    let shared_text = stdout_text(&shared_issue);
    assert!(
        shared_text.contains(&format!("thala-int:{id}")),
        "{shared_text}"
    );
    assert!(
        shared_text.contains(&format!("thala-int:{second_id}")),
        "{shared_text}"
    );
    let follow_ups = thala_store::facts::load_intervention_follow_ups(&store)
        .expect("load registered follow-ups");
    assert_eq!(follow_ups.len(), 2);
    assert!(follow_ups
        .iter()
        .all(|row| { row.issue.repo == "owner/repo" && row.issue.issue == "42" }));
    assert_eq!(
        count_on(
            &store,
            "SELECT count(*) FROM forge_refresh_requests WHERE object_key = 'issue:owner/repo#42' AND served_seq IS NULL"
        ),
        1,
        "shared issue refresh is pending only once"
    );

    // 已沖銷的 witness 列保留原列、標為 retracted，且無 follow-up；此處只驗純函式投影。
    let detected = witness_false_positive(&store);
    let retracted_output = retract_cli(&runtime, &config, &detected.id);
    assert_eq!(
        retracted_output.status.code(),
        Some(0),
        "{}",
        stderr_text(&retracted_output)
    );
    let retracted_ids = thala_store::facts::load_intervention_retractions(&store)
        .expect("load retractions")
        .into_iter()
        .map(|row| row.intervention)
        .collect();
    let unattributed = unattributed_break_glass(
        std::slice::from_ref(&detected),
        &retracted_ids,
        &[],
        &BTreeMap::new(),
    );
    assert_eq!(unattributed.len(), 1);
    assert!(unattributed[0].retracted);
    assert!(unattributed[0].follow_up.is_none());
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

// ---- WP5-4：可變表變更稽核判定、觸發器集合漂移與子 claim 直連旁路（§6.6 第 4～5 點、§13.4 同步清單 6、7、9；
// F-MUT1、F-MUT3、F-MUT4、F-MUT7、F-CHD19 的 daemon 半邊）----

/// 某列的 rowid（mutation_audit 以 table_name＋row_id 對應）。
fn rowid_of(connection: &Connection, table: &str, key_sql: &str, key: &str) -> i64 {
    connection
        .query_row(
            &format!("SELECT rowid FROM {table} WHERE {key_sql} = ?1"),
            [key],
            |row| row.get(0),
        )
        .expect("rowid of seeded row")
}

/// 該 (table, row_id) 在 mutation_audit 的最大 audit_id（§6.6 第 5 點：鍵取「該列當下最大 audit_id」）。
fn max_audit_id(connection: &Connection, table: &str, row_id: i64) -> i64 {
    connection
        .query_row(
            "SELECT max(audit_id) FROM mutation_audit WHERE table_name = ?1 AND row_id = ?2",
            rusqlite::params![table, row_id],
            |row| row.get(0),
        )
        .expect("max audit id")
}

/// 不一致的 (table, row_id) 集合（UnattestedMutation）。
fn unattested_cells(verdicts: &[WitnessVerdict]) -> BTreeSet<(String, i64)> {
    verdicts
        .iter()
        .filter_map(|verdict| match verdict {
            WitnessVerdict::UnattestedMutation { table, row_id, .. } => {
                Some((table.clone(), *row_id))
            }
            _ => None,
        })
        .collect()
}

fn detection_keys(config: &thala_daemon::config::DaemonConfig) -> BTreeSet<String> {
    detected_rows(config)
        .into_iter()
        .filter_map(|row| row.detection_key)
        .collect()
}

/// 自動列的共同形狀：source=detected_by_witness、kind=break_glass、actions 含 direct_db、無 claim。
fn assert_auto_break_glass_shape(rows: &[DetectedRow]) {
    for row in rows {
        assert_eq!(row.source, "detected_by_witness");
        assert_eq!(row.kind, "break_glass");
        assert_eq!(row.claim, None);
        assert!(row.actions.contains("direct_db"), "{}", row.actions);
    }
}

/// F-MUT1（daemon 半邊）：直連 UPDATE `claims`、`state_witness` → 各一個 `UnattestedMutation`，
/// 且 witness 掃描各寫一列自動 BreakGlass(DirectDb)（鍵＝`mutation:<表>:<row_id>:<該列最大 audit_id>`）。
/// `jobs` 的 INSERT／UPDATE 成對性由 store 測試 `m5_mut1_direct_update_recorded_unattested`（m5_store_api.rs）守護。
/// 變異（手動、未在本次實跑）：拿掉 `claims_mutation_audit_update` 即漏抓 claims；拿掉 TEMP 稽核則兩列皆被報。
#[test]
fn m5_mut1_direct_update_recorded_unattested() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-mut1");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());
    assert!(detected_rows(&config).is_empty());

    let direct = direct_connection(&config);
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'direct-mut1' WHERE claim_id = 'claim-mut1'",
            [],
        )
        .expect("direct update claims");
    direct
        .execute(
            "UPDATE state_witness SET expected_rows = expected_rows WHERE table_name = 'specs'",
            [],
        )
        .expect("direct update state_witness");

    let claim_row = rowid_of(&store, "claims", "claim_id", "claim-mut1");
    let witness_row = rowid_of(&store, "state_witness", "table_name", "specs");
    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert_eq!(
        unattested_cells(&verdicts),
        BTreeSet::from([
            ("claims".to_owned(), claim_row),
            ("state_witness".to_owned(), witness_row),
        ]),
        "{verdicts:?}"
    );
    let rows = detected_rows(&config);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_auto_break_glass_shape(&rows);
    assert_eq!(
        detection_keys(&config),
        BTreeSet::from([
            format!(
                "mutation:claims:{claim_row}:{}",
                max_audit_id(&store, "claims", claim_row)
            ),
            format!(
                "mutation:state_witness:{witness_row}:{}",
                max_audit_id(&store, "state_witness", witness_row)
            ),
        ])
    );
}

/// F-MUT3：觸發器集合漂移（§6.6 第 3 點、§13.4 同步清單 2b）。缺少與多出各自獨立成立，皆非 Consistent、皆寫自動列。
#[test]
fn m5_mut3_trigger_set_drift_detected_missing() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-mut3a");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_connection(&config)
        .execute_batch("DROP TRIGGER jobs_mutation_audit_update;")
        .expect("drop audit trigger");
    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert!(
        verdicts.iter().any(|verdict| matches!(
            verdict,
            WitnessVerdict::TriggerSetDrift { missing, unexpected }
                if missing == &["jobs_mutation_audit_update".to_owned()] && unexpected.is_empty()
        )),
        "{verdicts:?}"
    );
    let rows = detected_rows(&config);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_auto_break_glass_shape(&rows);
    assert!(
        rows[0]
            .detection_key
            .as_deref()
            .is_some_and(|key| key.starts_with("triggers:")),
        "{rows:?}"
    );
}

#[test]
fn m5_mut3_trigger_set_drift_detected_unexpected() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-mut3b");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_connection(&config)
        .execute_batch(
            "CREATE TRIGGER m5_mut3_unexpected AFTER INSERT ON notifications
             BEGIN SELECT 1; END;",
        )
        .expect("create unlisted trigger");
    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert!(
        verdicts.iter().any(|verdict| matches!(
            verdict,
            WitnessVerdict::TriggerSetDrift { missing, unexpected }
                if missing.is_empty() && unexpected == &["m5_mut3_unexpected".to_owned()]
        )),
        "{verdicts:?}"
    );
    let rows = detected_rows(&config);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_auto_break_glass_shape(&rows);
}

/// F-MUT4：直連 `INSERT OR REPLACE`（recursive_triggers=OFF）不觸發任何 DELETE 守衛，但 INSERT 觀察留下未成對 observed。
/// 同句改在有 `budgets_no_delete` 的 `budgets` 上也照樣被報；store 連線同句則被守衛 ABORT。
#[test]
fn m5_mut4_direct_replace_dispatch_gates_reported() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-mut4");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    thala_store::write::set_dispatch_gate(
        &store,
        thala_domain::release::DispatchGateReason::IntakeClosed,
        "m5-mut4",
        "fixture gate",
        true,
    )
    .expect("open gate through store API");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    let direct = direct_connection(&config);
    let (gate_id, opened_seq): (String, i64) = direct
        .query_row(
            "SELECT gate_id, opened_seq FROM dispatch_gates WHERE reason = 'intake_closed' AND closed_seq IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("open gate row");
    direct
        .execute(
            "INSERT OR REPLACE INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
             VALUES (?1, 'intake_closed', 'm5-mut4', 'replaced directly', ?2)",
            rusqlite::params![gate_id, opened_seq],
        )
        .expect("direct replace dispatch gate");
    direct
        .execute(
            "INSERT OR REPLACE INTO budgets(budget_id, scope, claim_id, limit_units)
             VALUES ('budget-claim-mut4', 'claim', 'claim-mut4', 100)",
            [],
        )
        .expect("direct replace budget");

    // store 連線同句：REPLACE 的隱含 DELETE 觸發 budgets_no_delete → ABORT（且不留稽核列）。
    let store_replace = store.execute(
        "INSERT OR REPLACE INTO budgets(budget_id, scope, claim_id, limit_units)
         VALUES ('budget-claim-mut4', 'claim', 'claim-mut4', 100)",
        [],
    );
    assert!(store_replace.is_err(), "store 連線的 REPLACE 應被守衛擋下");

    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    let tables: BTreeSet<String> = unattested_cells(&verdicts)
        .into_iter()
        .map(|(table, _)| table)
        .collect();
    assert_eq!(
        tables,
        BTreeSet::from(["budgets".to_owned(), "dispatch_gates".to_owned()]),
        "{verdicts:?}"
    );
    // budgets 另有 §6.6 第 2 點的 rowid 跳號（RowidGapGrew，既有行為）；兩個 mutation 鍵都必須在。
    let rows = detected_rows(&config);
    assert_auto_break_glass_shape(&rows);
    let keys = detection_keys(&config);
    for table in ["budgets", "dispatch_gates"] {
        let row_id = if table == "budgets" {
            rowid_of(&store, "budgets", "budget_id", "budget-claim-mut4")
        } else {
            rowid_of(&store, "dispatch_gates", "gate_id", &gate_id)
        };
        let key = format!(
            "mutation:{table}:{row_id}:{}",
            max_audit_id(&store, table, row_id)
        );
        assert!(keys.contains(&key), "缺少 {key}：{keys:?}");
    }
}

/// F-MUT7：自動介入列以 `detection_key` 去重（§6.6 第 4 點、§4.13 第 4 節）。同一未成對狀態連掃三次只寫一列；
/// 同列再多一筆直連事件 → 最大 audit_id 改變 → 新鍵、多一列；`detected_by_witness` 缺鍵、其他來源帶鍵皆被 SQL CHECK 拒。
#[test]
fn m5_mut7_auto_intervention_deduplicated_by_detection_key() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-mut7");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let direct = direct_connection(&config);
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'a' WHERE claim_id = 'claim-mut7'",
            [],
        )
        .expect("first direct update");
    let claim_row = rowid_of(&store, "claims", "claim_id", "claim-mut7");

    for _ in 0..3 {
        let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
        assert!(unattested_cells(&verdicts).contains(&("claims".to_owned(), claim_row)));
    }
    let first_max = max_audit_id(&store, "claims", claim_row);
    assert_eq!(
        detection_keys(&config),
        BTreeSet::from([format!("mutation:claims:{claim_row}:{first_max}")])
    );
    assert_eq!(detected_rows(&config).len(), 1, "三次重掃只能有一列");

    // 同列再多一筆直連事件：殘差 2、最大 audit_id 改變 → 新鍵，多一列。
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'b' WHERE claim_id = 'claim-mut7'",
            [],
        )
        .expect("second direct update");
    witness_scan_once(&store, now_unix()).expect("witness scan");
    let second_max = max_audit_id(&store, "claims", claim_row);
    assert!(second_max > first_max);
    assert_eq!(
        detection_keys(&config),
        BTreeSet::from([
            format!("mutation:claims:{claim_row}:{first_max}"),
            format!("mutation:claims:{claim_row}:{second_max}"),
        ])
    );
    assert_eq!(detected_rows(&config).len(), 2);

    // SQL CHECK：detected_by_witness 缺鍵被拒；其他來源帶鍵被拒。
    let missing_key = direct.execute(
        "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, actions_json,
                                   detail, occurred_unix, recorded_unix, recorded_seq)
         VALUES ('m5-mut7-nokey', NULL, ?1, 'break_glass', 'detected_by_witness', '[\"direct_db\"]',
                 'fixture', 1, 1, 1)",
        [TAXONOMY_REVISION],
    );
    assert!(missing_key.is_err(), "detected_by_witness 缺鍵應被拒");
    let stray_key = direct.execute(
        "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, actions_json,
                                   detail, detection_key, occurred_unix, recorded_unix, recorded_seq)
         VALUES ('m5-mut7-stray', 'claim-mut7', ?1, 'manual_retry', 'main_agent_declared', '[]',
                 'fixture', 'witness:x:1:2', 1, 1, 1)",
        [TAXONOMY_REVISION],
    );
    assert!(stray_key.is_err(), "非 witness 來源帶鍵應被拒");
}

/// F-CHD19（直連半邊）：父 claim 仍開啟，直連（不經 store API）`INSERT INTO claims(parent_claim_id…)` 建子 claim
/// → `claims` 的變更稽核出 `UnattestedMutation`，並寫自動 BreakGlass 列。
/// 「經 store `spawn_child_claim` 建立者成對、不出 verdict」的正向半邊見 `m5_chd19_store_spawned_child_is_paired`。
#[test]
fn m5_chd19_direct_child_insert_flagged_by_mutation_audit() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-chd19");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_connection(&config)
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, repo, target_branch,
                                spec_id, spec_version, workflow_identity, authorization_version, created_seq)
             SELECT 'claim-chd19~direct', root_claim_id, claim_id, repo, target_branch,
                    spec_id, spec_version, workflow_identity, authorization_version, created_seq + 1
             FROM claims WHERE claim_id = 'claim-chd19'",
            [],
        )
        .expect("direct child insert");

    let child_row = rowid_of(&store, "claims", "claim_id", "claim-chd19~direct");
    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan");
    assert!(
        unattested_cells(&verdicts).contains(&("claims".to_owned(), child_row)),
        "{verdicts:?}"
    );
    // 父 claim 的 claims 計數也改變（既有 witness RowsAdded，§6.6 第 2 點）；mutation 鍵必須另外在。
    let rows = detected_rows(&config);
    assert_auto_break_glass_shape(&rows);
    let key = format!(
        "mutation:claims:{child_row}:{}",
        max_audit_id(&store, "claims", child_row)
    );
    assert!(detection_keys(&config).contains(&key), "缺少 {key}");
}

// ---- WP5-5：基線重設與 owner 誤報沖銷（§6.6 第 4～5 點；F-WIT4、F-WIT7、F-MUT6）----

/// 模擬 store 漏算一筆 witness bump；透過 store 連線改計數，避免另外製造未成對 mutation。
fn witness_false_positive(store: &Connection) -> InterventionRecord {
    store
        .execute(
            "UPDATE state_witness SET expected_rows = expected_rows + 1 WHERE table_name = 'specs'",
            [],
        )
        .expect("simulate incorrect witness baseline");
    witness_scan_once(store, now_unix()).expect("detect witness mismatch");
    thala_store::facts::load_interventions(store)
        .expect("load interventions")
        .into_iter()
        .find(|record| {
            record
                .detection_key
                .as_deref()
                .is_some_and(|key| key.starts_with("witness:specs:"))
        })
        .expect("automatic witness intervention")
}

fn retract_cli(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    id: &str,
) -> Output {
    common::cli::run(
        runtime,
        config,
        &[
            "intervene",
            "retract",
            "--intervention",
            id,
            "--signoff",
            "owner-witness-retraction",
            "--reason",
            "store witness false positive",
        ],
    )
    .expect("run retract")
}

/// F-WIT4：基線重設必須同時留下帶 note 與原列 id 的 DirectDb 介入；不能靜默重設，不能確認申報列。
#[test]
fn m5_wit4_confirm_witness_creates_intervention_row() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-wit4");
    let store =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open store");
    let detected = witness_false_positive(&store);
    let before = thala_store::facts::load_interventions(&store).expect("load original rows");
    assert_eq!(before.len(), 1);

    for extra in [vec![], vec!["--note", "   "]] {
        let mut args = vec![
            "intervene",
            "confirm-witness",
            "--intervention",
            &detected.id,
        ];
        args.extend(extra);
        let output = common::cli::run(&runtime, &config, &args).expect("missing or blank note");
        assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
        assert_eq!(
            thala_store::facts::load_interventions(&store).unwrap(),
            before
        );
        assert!(!thala_store::facts::witness_check(&store)
            .unwrap()
            .is_empty());
    }
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "confirm-witness",
            "--intervention",
            &detected.id,
            "--note",
            "reconcile verified baseline",
        ],
    )
    .expect("confirm witness");
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let after = thala_store::facts::load_interventions(&store).unwrap();
    assert_eq!(
        after.len(),
        before.len() + 1,
        "must record the baseline reset"
    );
    assert_eq!(
        after[0], detected,
        "original evidence must remain unchanged"
    );
    let reset = &after[1];
    assert_ne!(reset.id, detected.id);
    assert_eq!(reset.kind, InterventionKind::BreakGlass);
    assert_eq!(reset.source, InterventionSourceKind::MainAgentDeclared);
    assert_eq!(
        reset.actions,
        BTreeSet::from([InterventionActionKind::DirectDb])
    );
    assert!(reset
        .detail
        .as_str()
        .contains("reconcile verified baseline"));
    assert!(reset.detail.as_str().contains(&detected.id));
    assert_eq!(reset.detection_key, None);
    assert!(reset.recorded_seq > detected.recorded_seq);
    assert!(stdout_text(&output).contains(&reset.id));
    let verdicts = thala_store::facts::witness_check(&store).unwrap();
    assert!(verdicts.is_empty(), "baseline reset findings: {verdicts:?}");

    // 拒絕不存在或非自動偵測的列，且不重設剛製造的不一致基線。
    store
        .execute(
            "UPDATE state_witness SET expected_rows = expected_rows + 1 WHERE table_name = 'specs'",
            [],
        )
        .unwrap();
    for id in ["unknown-intervention", reset.id.as_str()] {
        let output = common::cli::run(
            &runtime,
            &config,
            &[
                "intervene",
                "confirm-witness",
                "--intervention",
                id,
                "--note",
                "must refuse",
            ],
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
        assert_eq!(
            thala_store::facts::load_interventions(&store).unwrap(),
            after
        );
        assert!(!thala_store::facts::witness_check(&store)
            .unwrap()
            .is_empty());
    }
}

/// F-WIT7（WP5 半邊）：簽註沖銷只排除 witness 誤報的 X3 判定，原列保留；報表呈現由 WP6 驗收。
#[test]
fn m5_wit7_owner_retraction_excludes_false_positive_from_x3() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-wit7");
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let detected = witness_false_positive(&store);
    assert!(violates_direct_rescue(&detected, &BTreeSet::new()));
    for extra in [vec![], vec!["--signoff", "   "]] {
        let mut args = vec![
            "intervene",
            "retract",
            "--intervention",
            &detected.id,
            "--reason",
            "false positive",
        ];
        args.extend(extra);
        let output = common::cli::run(&runtime, &config, &args).unwrap();
        assert_eq!(
            output.status.code(),
            Some(3),
            "missing signoff must be REFUSED: {}",
            stderr_text(&output)
        );
    }
    for extra in [vec![], vec!["--reason", "   "]] {
        let mut args = vec![
            "intervene",
            "retract",
            "--intervention",
            &detected.id,
            "--signoff",
            "owner",
        ];
        args.extend(extra);
        let output = common::cli::run(&runtime, &config, &args).unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
    }
    assert!(thala_store::facts::load_intervention_retractions(&store)
        .unwrap()
        .is_empty());
    let output = retract_cli(&runtime, &config, &detected.id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(stdout_text(&output).contains(&detected.id));
    let retractions = thala_store::facts::load_intervention_retractions(&store).unwrap();
    assert_eq!(retractions.len(), 1);
    assert_eq!(retractions[0].signoff, "owner-witness-retraction");
    assert_eq!(
        retractions[0].reason.as_str(),
        "store witness false positive"
    );
    let retracted = retractions
        .iter()
        .map(|row| row.intervention.clone())
        .collect();
    assert!(!violates_direct_rescue(&detected, &retracted));
    assert_eq!(
        thala_store::facts::load_intervention(&store, &detected.id).unwrap(),
        Some(detected.clone())
    );
    assert!(thala_store::facts::load_mutation_audit_retractions(&store)
        .unwrap()
        .is_empty());

    let mut declared = store_intervention(None, InterventionKind::BreakGlass);
    declared.actions = BTreeSet::from([InterventionActionKind::DirectDb]);
    let declared = thala_store::write::record_intervention(&store, &declared, None).unwrap();
    let refused = retract_cli(&runtime, &config, &declared.id);
    assert_eq!(refused.status.code(), Some(3), "{}", stderr_text(&refused));
    assert!(
        stderr_text(&refused).contains("只能沖銷 witness"),
        "must expose trigger refusal"
    );
    assert!(violates_direct_rescue(&declared, &retracted));
    assert_eq!(
        thala_store::facts::load_intervention(&store, &declared.id).unwrap(),
        Some(declared)
    );
    for id in [&detected.id, "unknown-intervention"] {
        let refused = retract_cli(&runtime, &config, id);
        assert_eq!(refused.status.code(), Some(3), "{}", stderr_text(&refused));
    }
    assert_eq!(
        thala_store::facts::load_intervention_retractions(&store).unwrap(),
        retractions
    );
}

/// F-MUT6（WP5 半邊）：逐列沖銷扣除殘差、保留明細，同列新增變更重新阻擋；定稿與報表屬 WP6。
#[test]
fn m5_mut6_retraction_clears_residual_unretracted_still_blocks() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    for id in ["claim-mut6-a", "claim-mut6-b"] {
        let input = common::cli::write_submit(&runtime, id, true).unwrap();
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
        // common 的單次提交模板共用 spec id；兩個獨立 claim 需各自的 spec identity。
        record["spec"]["id"] = serde_json::Value::String(format!("spec-{id}"));
        std::fs::write(&input, serde_json::to_vec(&record).unwrap()).unwrap();
        let output = common::cli::run(
            &runtime,
            &config,
            &["submit", "--file", input.to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    }
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let direct = direct_connection(&config);
    for id in ["claim-mut6-a", "claim-mut6-b"] {
        direct
            .execute(
                "UPDATE claims SET issue_ref = 'direct' WHERE claim_id = ?1",
                [id],
            )
            .unwrap();
    }
    let first = rowid_of(&store, "claims", "claim_id", "claim-mut6-a");
    let second = rowid_of(&store, "claims", "claim_id", "claim-mut6-b");
    assert_eq!(
        unattested_cells(&thala_store::facts::mutation_audit_findings(&store).unwrap()),
        BTreeSet::from([("claims".to_owned(), first), ("claims".to_owned(), second)])
    );
    witness_scan_once(&store, now_unix()).unwrap();
    let originals = thala_store::facts::load_interventions(&store).unwrap();
    assert_eq!(originals.len(), 2);
    let detected = |row_id| {
        originals
            .iter()
            .find(|record| {
                record
                    .detection_key
                    .as_deref()
                    .is_some_and(|key| key.starts_with(&format!("mutation:claims:{row_id}:")))
            })
            .unwrap()
    };
    let output = retract_cli(&runtime, &config, &detected(first).id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let remaining = thala_store::facts::mutation_audit_findings(&store).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(
        unattested_cells(&remaining),
        BTreeSet::from([("claims".to_owned(), second)])
    );
    let retractions = thala_store::facts::load_mutation_audit_retractions(&store).unwrap();
    assert_eq!(retractions.len(), 1);
    let r = &retractions[0];
    assert_eq!(r.observed_count - r.attested_count, 1);
    assert_eq!(r.intervention, detected(first).id);
    let intervention_retractions =
        thala_store::facts::load_intervention_retractions(&store).unwrap();
    assert_eq!(r.signoff, intervention_retractions[0].signoff);
    assert_eq!(r.recorded_seq, intervention_retractions[0].recorded_seq);

    // 計數錯誤、through 不遞增、未綁已沖銷介入列，均由既有觸發器拒絕。
    for (through, observed, intervention) in [
        (
            r.through_audit_id + 1,
            r.observed_count + 1,
            r.intervention.as_str(),
        ),
        (
            r.through_audit_id,
            r.observed_count,
            r.intervention.as_str(),
        ),
        (
            r.through_audit_id + 1,
            r.observed_count,
            detected(second).id.as_str(),
        ),
    ] {
        let error = store.execute("INSERT INTO mutation_audit_retractions(table_name, row_id, through_audit_id,
            observed_count, attested_count, intervention_id, signoff, reason, recorded_unix, recorded_seq)
            VALUES ('claims', ?1, ?2, ?3, ?4, ?5, 'owner', 'invalid retraction', 200, 1)",
            rusqlite::params![first, through, observed, r.attested_count, intervention]).unwrap_err();
        assert!(error.to_string().contains("稽核沖銷必須核對"), "{error}");
    }
    // 第二張表拒絕時，CLI 必須保留同交易 rollback，不能只寫第一張沖銷表。
    store
        .execute_batch(
            "CREATE TRIGGER fixture_retraction_failure BEFORE INSERT ON mutation_audit_retractions
        BEGIN SELECT RAISE(ABORT, 'fixture retraction failure'); END;",
        )
        .unwrap();
    let audit_count = count_on(&store, "SELECT count(*) FROM mutation_audit");
    let output = retract_cli(&runtime, &config, &detected(second).id);
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert_eq!(
        count_on(&store, "SELECT count(*) FROM mutation_audit"),
        audit_count
    );
    assert_eq!(
        thala_store::facts::load_intervention_retractions(&store).unwrap(),
        intervention_retractions
    );
    assert_eq!(
        thala_store::facts::load_mutation_audit_retractions(&store).unwrap(),
        retractions
    );
    store
        .execute_batch("DROP TRIGGER fixture_retraction_failure")
        .unwrap();

    let output = retract_cli(&runtime, &config, &detected(second).id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(thala_store::facts::mutation_audit_findings(&store)
        .unwrap()
        .is_empty());
    assert_eq!(
        thala_store::facts::load_intervention_retractions(&store)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        thala_store::facts::load_mutation_audit_retractions(&store)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        thala_store::facts::load_interventions(&store).unwrap(),
        originals
    );
    for row_id in [first, second] {
        let observed: i64 = store
            .query_row(
                "SELECT sum(kind = 'observed') - sum(kind = 'attested')
            FROM mutation_audit WHERE table_name = 'claims' AND row_id = ?1",
                [row_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            observed, 1,
            "original unpaired detail must survive retraction"
        );
    }
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'direct-again' WHERE claim_id = 'claim-mut6-a'",
            [],
        )
        .unwrap();
    let reopened = thala_store::facts::mutation_audit_findings(&store).unwrap();
    assert_eq!(reopened.len(), 1);
    assert!(
        matches!(&reopened[0], WitnessVerdict::UnattestedMutation { row_id, observed, attested, retracted, .. }
        if *row_id == first && observed - attested - retracted == 1)
    );
}

// ---- WP5-7：ops.jsonl 唯讀匯入與稽核判定（§6.4 第 3～5 點；F-AUD2、F-AUD3、F-AUD4、F-AUD7、F-AUD10）----

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// 測試用的 §6.4 命令映射（凍結表由 trial freeze 提供；此處只取本 fixture 需要的列）。
fn ops_command_map() -> Vec<CommandClassRecord> {
    vec![
        CommandClassRecord {
            command: "exec submit".to_owned(),
            flag_names: Vec::new(),
            kinds: BTreeSet::from([InterventionKind::Submission]),
        },
        CommandClassRecord {
            command: "exec decide".to_owned(),
            flag_names: Vec::new(),
            kinds: BTreeSet::from([
                InterventionKind::FinalApproval,
                InterventionKind::SpecQuestionAnswer,
                InterventionKind::UnqualifiedReapproval,
                InterventionKind::MalfunctionDecision,
            ]),
        },
        CommandClassRecord {
            command: "exec cancel".to_owned(),
            flag_names: Vec::new(),
            kinds: BTreeSet::from([InterventionKind::ManualRetry, InterventionKind::Takeover]),
        },
    ]
}

/// (op_id, command, mutating, declared_purpose) → 串成 hash 鏈。hash＝sha256(prev|op_id|command)，只供測試；
/// 判定只比對相鄰行的 prev_hash 與 hash。
fn ops_chain(specs: &[(&str, &str, bool, Option<&str>)]) -> Vec<OperatorActionRecord> {
    let mut previous = GENESIS_HASH.to_owned();
    specs
        .iter()
        .map(|(op_id, command, mutating, purpose)| {
            let hash = format!(
                "{:x}",
                Sha256::digest(format!("{previous}|{op_id}|{command}").as_bytes())
            );
            let record = OperatorActionRecord {
                op_id: (*op_id).to_owned(),
                at_unix_ms: 1_700_000_000_000,
                command: (*command).to_owned(),
                flag_names: Vec::new(),
                mutating: *mutating,
                claim: None,
                declared_purpose: purpose.map(str::to_owned),
                prev_hash: previous.clone(),
                hash: hash.clone(),
            };
            previous = hash;
            record
        })
        .collect()
}

fn write_ops_log(path: &Path, records: &[OperatorActionRecord]) {
    let mut text = String::new();
    for record in records {
        text.push_str(&serde_json::to_string(record).expect("serialize ops row"));
        text.push('\n');
    }
    fs::write(path, text).expect("write ops.jsonl fixture");
}

#[test]
fn m5_aud2_unclassified_mutating_op_blocks_finalize() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(
        &path,
        &ops_chain(&[
            ("op-1", "exec status", false, None),
            ("op-2", "exec cancel", true, None),
        ]),
    );
    let (verdict, not_counted) = audit_ops_file(
        &path,
        &BTreeSet::new(),
        &BTreeMap::new(),
        &ops_command_map(),
    );
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-2".to_owned()],
        },
        "唯讀的 op-1 不得阻擋；未分類的變更動作 op-2 必須是 Unclassified"
    );
    assert!(not_counted.is_empty(), "未分類者不得自動列為不計入");

    let classified = BTreeSet::from(["op-2".to_owned()]);
    let (verdict, _) = audit_ops_file(&path, &classified, &BTreeMap::new(), &ops_command_map());
    assert_eq!(verdict, OperatorAuditVerdict::Clean, "已分類後才 Clean");
}

#[test]
fn m5_aud3_hash_chain_break_detected() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    let chain = ops_chain(&[
        ("op-1", "exec submit", true, None),
        ("op-2", "exec submit", true, None),
        ("op-3", "exec submit", true, None),
    ]);
    write_ops_log(&path, &chain);
    let (intact, _) = audit_ops_file(
        &path,
        &BTreeSet::new(),
        &BTreeMap::new(),
        &ops_command_map(),
    );
    assert_eq!(
        intact,
        OperatorAuditVerdict::Clean,
        "完整鏈＋全部自動不計入"
    );

    let broken: Vec<OperatorActionRecord> = chain
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != 1)
        .map(|(_, record)| record.clone())
        .collect();
    write_ops_log(&path, &broken);
    let (verdict, _) = audit_ops_file(
        &path,
        &BTreeSet::new(),
        &BTreeMap::new(),
        &ops_command_map(),
    );
    assert_eq!(
        verdict,
        OperatorAuditVerdict::ChainBroken {
            at_op_id: "op-3".to_owned(),
        },
        "刪中間一行必須是 ChainBroken，不得判 Clean"
    );
}

#[test]
fn m5_aud7_missing_ops_log_is_not_clean() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    let map = ops_command_map();
    let (verdict, _) = audit_ops_file(&path, &BTreeSet::new(), &BTreeMap::new(), &map);
    assert_eq!(verdict, OperatorAuditVerdict::Missing, "不存在 → Missing");

    fs::write(&path, "").expect("write empty ops.jsonl");
    let (verdict, _) = audit_ops_file(&path, &BTreeSet::new(), &BTreeMap::new(), &map);
    assert_eq!(verdict, OperatorAuditVerdict::Missing, "空檔不得當 Clean");

    fs::write(&path, "not-json\n").expect("write malformed ops.jsonl");
    let (verdict, _) = audit_ops_file(&path, &BTreeSet::new(), &BTreeMap::new(), &map);
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Missing,
        "格式錯誤 → fail-closed"
    );
}

#[test]
fn m5_aud4_auto_classification_submission_and_final_approval() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(
        &path,
        &ops_chain(&[
            ("op-submit", "exec submit", true, None),
            ("op-approve", "exec decide", true, None),
            ("op-unmatched", "exec decide", true, None),
        ]),
    );
    let approval = DecisionKind::FinalApproval(FinalApproval {
        work_diff: WorkDiffId::from("diff-1"),
        spec_version: 1,
        source_candidate: CandidateId::from("candidate-1"),
        ship_candidate_id: None,
    });
    let decision_kinds = BTreeMap::from([("op-approve".to_owned(), approval)]);
    let map = ops_command_map();
    let expected_not_counted = BTreeSet::from(["op-submit".to_owned(), "op-approve".to_owned()]);

    let (verdict, not_counted) = audit_ops_file(&path, &BTreeSet::new(), &decision_kinds, &map);
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-unmatched".to_owned()],
        },
        "submit 與對到 final_approval 的 decide 自動不計入；對不到 decision 的 decide 不得自動不計入"
    );
    assert_eq!(not_counted, expected_not_counted);

    let classified = BTreeSet::from(["op-unmatched".to_owned()]);
    let (verdict, not_counted) = audit_ops_file(&path, &classified, &decision_kinds, &map);
    assert_eq!(verdict, OperatorAuditVerdict::Clean);
    assert_eq!(not_counted, expected_not_counted);
}

#[test]
fn m5_aud10_non_final_decide_not_auto_not_counted() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(
        &path,
        &ops_chain(&[
            ("op-blocked", "exec decide", true, None),
            ("op-missing", "exec decide", true, None),
        ]),
    );
    let blocked = DecisionKind::BlockedResolved {
        reason_resolved: "spec 已補".to_owned(),
    };
    let decision_kinds = BTreeMap::from([("op-blocked".to_owned(), blocked)]);
    let (verdict, not_counted) =
        audit_ops_file(&path, &BTreeSet::new(), &decision_kinds, &ops_command_map());
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-blocked".to_owned(), "op-missing".to_owned()],
        },
        "blocked_resolved 與缺 op_id 的 decide 都不得自動不計入"
    );
    assert!(not_counted.is_empty());
}

#[test]
fn m5_aud10_store_decision_kind_by_op_id_not_auto_not_counted() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-aud10");
    let state_db = common::cli::state_db(&config).to_path_buf();
    let store = thala_store::connection::open_path(&state_db).expect("open store");
    // 以 THALA_OP_ID 寫入的 decision（cancel 產生 reject）；store 只寫 decision_clock.op_id。
    std::env::set_var("THALA_OP_ID", "op-reject");
    let now = now_unix() as i64;
    let written = thala_store::write::cancel_claim(
        &store,
        &ClaimId::from("claim-aud10"),
        "fixture reject",
        now,
        60,
    );
    std::env::remove_var("THALA_OP_ID");
    written.expect("cancel writes decision with op id");

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(
        &path,
        &ops_chain(&[
            ("op-reject", "exec decide", true, None),
            ("op-none", "exec decide", true, None),
        ]),
    );
    let (verdict, not_counted) = audit_ops_log(&path, &store, &BTreeSet::new(), &ops_command_map())
        .expect("audit with store decision kinds");
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-reject".to_owned(), "op-none".to_owned()],
        },
        "decision_clock.op_id 對到 reject 或完全沒有對應，都不得自動不計入"
    );
    assert!(not_counted.is_empty());
}
