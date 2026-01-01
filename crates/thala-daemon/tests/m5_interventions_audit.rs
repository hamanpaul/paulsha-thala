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

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest as _, Sha256};
use thala_daemon::cli::store_doctor_entries;
use thala_daemon::cli_m5::doctor_compact;
use thala_daemon::cli_m5::ops::{audit_ops_file, audit_ops_log, receipt_verdicts};
use thala_daemon::cli_m5::witness::witness_scan_once;
use thala_domain::agent::HarnessKind;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::child_claim::{child_spawn_evaluation, ChildClaimAllowanceRecord};
use thala_domain::decision::{DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    BranchName, BudgetId, BuildId, CandidateId, ChildName, ClaimId, CommitId, DecisionId,
    NonEmptyString, RepoId, Seq, SpecId, WorkDiffId,
};
use thala_domain::intervention::{
    candidate_intervention_kinds, classify_operator_action, rollup_range_eligible,
    MutationAuditKind, MutationAuditRecord, MutationOpKind, OperatorActionClassKind,
};
use thala_domain::intervention::{
    counted_intervention_kinds, violates_direct_rescue, InterventionActionKind, InterventionKind,
    InterventionRecord, InterventionSourceKind,
};
use thala_domain::intervention::{CommandClassRecord, OperatorActionRecord, OperatorAuditVerdict};
use thala_domain::intervention::{WitnessMismatchKind, WitnessVerdict};
use thala_domain::measurement::{
    unattributed_break_glass, CohortItemKey, CohortItemView, PriceTableRecord,
    RegisteredIssueRecord, TAXONOMY_REVISION,
};
use thala_domain::measurement::{
    LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind, SuspensionClockKind,
    WallClockPolicyKind,
};
use thala_domain::projection::{DoctorEntry, DoctorKind, SubmitPlacementRecord, SubmitRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};
use thala_domain::workflow::{ChildClaimDeclaration, Workflow};
use thala_store::connection::{StoreConnectionReceipt, StoreError};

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
    // WP5 的所有子命令（intervene 與 ops receipt）皆已實作；本清單已收斂為空。
    let cases: &[&[&str]] = &[];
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

fn answer_record_args<'a>(claim: &'a str, answer: &'a str, question: &'a str) -> Vec<&'a str> {
    vec![
        "intervene",
        "record",
        "--claim",
        claim,
        "--kind",
        "manual_retry",
        "--detail",
        "answered through CLI",
        "--answer",
        answer,
        "--question",
        question,
    ]
}

/// `load_claim_facts` 需要目標分支 snapshot；`thala submit` 不寫這列，CLI `--answer` 卻會載入 facts。
fn seed_target_tip(connection: &Connection, claim: &str) {
    let (repo, branch, next): (String, String, i64) = connection
        .query_row(
            "SELECT c.repo, c.target_branch, s.next
             FROM claims c, sequence s
             WHERE c.claim_id = ?1 AND s.name = 'facts'",
            [claim],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("claim target");
    let observed = u64::try_from(next).expect("facts sequence");
    let tip = Snapshot::new(
        SnapshotKind::GitTargetTip,
        Seq(observed),
        SnapshotBody::GitTargetTip(thala_domain::ship_candidate::TargetTip {
            repo: RepoId::from(repo),
            branch: BranchName::from(branch),
            commit: CommitId::from("T0"),
        }),
    )
    .expect("target tip snapshot");
    thala_store::write::insert_snapshot(connection, &tip).expect("insert tip snapshot");
}

/// 持久化一題 `ResolveBlocked`，讓 `intervene record --answer` 能經 `decision_for_answer` 產生合法 decision。
fn persist_answerable_question(connection: &Connection, claim: &str) {
    use thala_domain::next_step::{BlockedReason, Question};
    use thala_domain::projection::{DerivedViewRecord, NextStepView, WorkflowProgress};

    let facts_seq: i64 = connection
        .query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .expect("read facts sequence");
    let facts_seq = u64::try_from(facts_seq).expect("facts sequence is non-negative");
    let view = DerivedViewRecord {
        claim: ClaimId::from(claim),
        facts_seq: Seq(facts_seq),
        rendered: NextStepView {
            actions: vec!["請主 agent 處理阻塞：job 輸入資料不可用".to_owned()],
            action_attempts: vec![None],
            blocked_reasons: None,
            waiting_conditions: None,
            projection_errors: None,
            selection_traces: BTreeMap::new(),
        },
        questions: vec![Question::ResolveBlocked(
            BlockedReason::InputManifestUnavailable,
        )],
        progress: WorkflowProgress::Criteria {
            satisfied: 0,
            total: 1,
        },
        closed: false,
        derived_unix: 1_800_000_000,
        repo: None,
        workflow_identity: None,
        workflow_kind: None,
        target_branch: None,
        issue: None,
        parent: None,
        root: None,
    };
    thala_store::write::persist_derived_view(connection, &view).expect("persist open question");
}

/// decision、decision_clock 與介入列以 `decision_id` 串起的筆數（F-INT4 的「關聯」）。
fn manual_recovery_link_count(connection: &Connection) -> i64 {
    count_on(
        connection,
        "SELECT count(*)
         FROM interventions i
         JOIN decisions d ON d.decision_id = i.decision_id
         JOIN decision_clock k ON k.decision_id = d.decision_id
         WHERE d.origin = 'manual_recovery' AND d.kind = 'blocked_resolved'",
    )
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
    seed_target_tip(&connection, "claim-f4");
    persist_answerable_question(&connection, "claim-f4");
    thala_store::facts::load_claim_facts(&connection, &ClaimId::from("claim-f4"))
        .expect("submitted claim must be answerable");

    let answer = runtime.root.path().join("answer-f4.json");
    fs::write(&answer, br#""approve""#).expect("write answer fixture");
    let answer_path = answer.to_str().expect("UTF-8 temp path");

    // 注入失敗：decision 寫入之後、interventions 寫入時中止。必須走 CLI `--answer`，
    // 同一交易才會整筆回滾；handler 若在寫入前一律拒絕，退出碼會是 3 且碰不到此觸發器。
    connection
        .execute_batch(
            "CREATE TRIGGER f4_inject_intervention_failure BEFORE INSERT ON interventions
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .expect("install failure injection");
    let injected = common::cli::run(
        &runtime,
        &config,
        &answer_record_args("claim-f4", answer_path, "0"),
    )
    .expect("run thala intervene record --answer under injection");
    assert_eq!(
        injected.status.code(),
        Some(4),
        "注入必須發生在寫入路徑（一律拒絕會是退出 3）：{}",
        stderr_text(&injected)
    );
    assert!(
        stderr_text(&injected).contains("injected"),
        "寫入必須碰到注入觸發器：{}",
        stderr_text(&injected)
    );
    assert_eq!(
        manual_recovery_link_count(&connection),
        0,
        "注入失敗後 decision、介入列與關聯皆不得留下"
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM decisions"),
        0,
        "注入失敗後不得留下孤立的 decision"
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM decision_clock"),
        0
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM interventions"),
        0
    );

    // 對照：移除注入後，同一 CLI 回答把 decision、decision_clock、介入列與 decision_id 關聯一起寫入。
    connection
        .execute_batch("DROP TRIGGER f4_inject_intervention_failure;")
        .expect("remove failure injection");
    let written = common::cli::run(
        &runtime,
        &config,
        &answer_record_args("claim-f4", answer_path, "0"),
    )
    .expect("run thala intervene record --answer");
    assert!(
        written.status.success(),
        "合法 --answer 應寫入：{}",
        stderr_text(&written)
    );
    assert_eq!(manual_recovery_link_count(&connection), 1);
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decisions WHERE origin = 'manual_recovery' AND kind = 'blocked_resolved'"
        ),
        1
    );
    assert_eq!(
        count_on(
            &connection,
            "SELECT count(*) FROM decision_clock k
             JOIN decisions d USING(decision_id)
             WHERE d.origin = 'manual_recovery'"
        ),
        1
    );
    assert_eq!(
        count_on(&connection, "SELECT count(*) FROM interventions"),
        1
    );

    // CLI 反例：`--answer` 指向不存在的問題時 REFUSED（退出 3），不寫 decision 也不寫介入列。
    let refused = common::cli::run(
        &runtime,
        &config,
        &answer_record_args("claim-f4", answer_path, "7"),
    )
    .expect("run thala intervene record");
    assert_eq!(refused.status.code(), Some(3), "{}", stderr_text(&refused));
    assert_eq!(
        manual_recovery_link_count(&connection),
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

    // doctor：break-glass 尚未登記 follow-up → BreakGlassRecorded，detail 點名該筆 id。
    assert!(
        store_doctor(&config).iter().any(|entry| {
            entry.kind == DoctorKind::BreakGlassRecorded && entry.detail.contains(&id)
        }),
        "未登記 follow-up 的 break-glass 應由 doctor 點名"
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

    // follow-up 判定：登記後但尚無 forge 讀回 → Unverifiable（fail-closed，不得視為通過）。
    let authors = BTreeSet::from(["owner".to_owned()]);
    let verdict_of = |connection: &Connection| {
        let intervention = thala_store::facts::load_interventions(connection)
            .expect("load interventions")
            .into_iter()
            .find(|record| record.id == id)
            .expect("first break-glass");
        let follow_up = thala_store::facts::load_intervention_follow_ups(connection)
            .expect("load follow-ups")
            .into_iter()
            .find(|row| row.intervention == id);
        let checks = thala_store::facts::load_follow_up_issue_checks(connection)
            .expect("load follow-up checks");
        thala_domain::intervention::follow_up_issue_verdict(
            follow_up.as_ref(),
            &intervention,
            &checks,
            &authors,
            86_400,
            now,
        )
    };
    assert_eq!(
        verdict_of(&store),
        thala_domain::intervention::FollowUpIssueVerdict::Unverifiable
    );

    // forge 讀回 200、非 PR、作者在白名單、created 不早於事件 300 秒、標記含兩筆 break-glass → Verified。
    let key = thala_domain::forge::ForgeObjectKey("issue:owner/repo#42".into());
    let requested: i64 = store
        .query_row(
            "SELECT requested_seq FROM forge_refresh_requests WHERE object_key = ?1 AND served_seq IS NULL",
            [&key.0],
            |row| row.get(0),
        )
        .expect("pending refresh for shared issue");
    assert_eq!(
        thala_store::write::reserve_forge_api_request(&store, now, 10, 3_600).expect("reserve"),
        thala_domain::forge::ForgeRefreshVerdict::Allowed
    );
    let read_back = thala_domain::intervention::ForgeIssueRecord {
        http_status: 200,
        repository_url: Some("https://api.github.com/repos/owner/repo".into()),
        number: Some(42),
        is_pull_request: Some(false),
        created_unix: Some(now),
        author_login: Some("owner".into()),
        state: Some("open".into()),
        markers: BTreeSet::from([
            thala_domain::intervention::follow_up_issue_marker(&id),
            thala_domain::intervention::follow_up_issue_marker(&second_id),
        ]),
        body_digest: Some(Digest([4; 32])),
    };
    thala_store::write::record_forge_issue_response(
        &store,
        &key,
        thala_domain::ids::Seq(requested as u64),
        now / 3_600 * 3_600,
        now,
        10,
        3_600,
        &thala_domain::forge::ForgeResponseKind::Fresh,
        None,
        Some(&read_back),
    )
    .expect("record forge issue response");
    assert_eq!(
        verdict_of(&store),
        thala_domain::intervention::FollowUpIssueVerdict::Verified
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

/// 安裝 active 凍結，並建立一筆 cohort 根 claim（授權綁凍結 digest、帶 issue、無 lane，提交時間晚於凍結安裝）。
fn seed_cohort_claim(
    config: &thala_daemon::config::DaemonConfig,
    claim: &str,
) -> MeasurementFreezeRecord {
    common::initialize_test_store(config).expect("initialize test store");
    let freeze = install_frozen_command_map(config);
    let store = thala_store::connection::open_path(common::cli::state_db(config))
        .expect("open isolated state read-write");
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .expect("load satisfy_until_done workflow");
    thala_store::write::insert_workflow(&store, &workflow).expect("insert workflow");
    let registry = vec![RegisteredIssueRecord {
        issue: CohortItemKey {
            repo: freeze.target_repo.clone(),
            issue: "7".into(),
        },
        title: "issue 7".into(),
        created_date: "2026-10-01".into(),
        base_commit: "a".repeat(40),
        reproduction: NonEmptyString::new("reproduce at base").expect("non-empty"),
    }];

    let facts = thala_testkit::builders::ClaimFactsBuilder::new(claim).build();
    let mut authorization = facts.authorization;
    authorization.measurement_freeze = Some(freeze.freeze_digest);
    let budget = Budget::new(
        BudgetId::from(format!("budget-{claim}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(ClaimId::from(claim)),
        Units(100),
    )
    .expect("valid budget");
    let record = SubmitRecord {
        claim: ClaimId::from(claim),
        issue: Some("#7".into()),
        repo: freeze.target_repo.clone(),
        target_branch: freeze.trial_branch.clone(),
        spec: facts.spec,
        authorization,
        budget,
        workflow: workflow.kind,
    };
    thala_store::write::submit_claim_m5(
        &store,
        &record,
        &workflow,
        &SubmitPlacementRecord::default(),
        &registry,
        COHORT_SUBMITTED_UNIX,
    )
    .expect("submit cohort claim");
    freeze
}

/// 凍結安裝時間（`install_frozen_command_map` 寫入的 installed_unix）與 cohort 提交時間。
const FREEZE_INSTALLED_UNIX: u64 = 1_700_000_000;
const COHORT_SUBMITTED_UNIX: u64 = 1_800_000_000;

/// 正式統計入口（`load_cohort_items`）對 claim 所在 work item 的視圖；claim 必須只屬一個 item。
fn cohort_item_view(
    config: &thala_daemon::config::DaemonConfig,
    freeze: &MeasurementFreezeRecord,
) -> CohortItemView {
    let store = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("open isolated state read-only");
    let price_table = PriceTableRecord {
        revision: "p4".into(),
        effective_date: "2026-10-01".into(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let mut items = thala_store::facts::load_cohort_items(
        &store,
        freeze,
        FREEZE_INSTALLED_UNIX,
        &price_table,
        COHORT_SUBMITTED_UNIX + 100,
    )
    .expect("load cohort items");
    assert_eq!(items.len(), 1, "cohort must hold exactly one work item");
    items.remove(0)
}

/// F-P4-3：未 qualified 的重新核准記一列 `UnqualifiedReapproval`（不計入）；
/// 正式統計入口的計入數與去重種類數在記錄前後皆不變。計入種類 `manual_retry` 作對照，必須讓計入數 ＋1。
#[test]
fn p4_unqualified_scope_reapproval_recorded_not_counted() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let freeze = seed_cohort_claim(&config, "claim-p4");

    let before = cohort_item_view(&config, &freeze);
    assert_eq!(before.counted_interventions, 0);
    assert_eq!(before.distinct_counted_kinds, 0);

    // 未 qualified：主 agent 重新核准，記一列 UnqualifiedReapproval。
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

    let after = cohort_item_view(&config, &freeze);
    assert!(
        after
            .interventions
            .iter()
            .any(|row| row.kind == InterventionKind::UnqualifiedReapproval),
        "統計入口應看見介入列（不計入但可稽核）"
    );
    assert_eq!(
        after.counted_interventions, before.counted_interventions,
        "UnqualifiedReapproval 不得進入正式計入數"
    );
    assert_eq!(
        after.distinct_counted_kinds, before.distinct_counted_kinds,
        "UnqualifiedReapproval 不得增加去重計入種類"
    );

    // 對照：計入種類必須經同一入口讓計入數 ＋1，證明上面的不變是統計本身的結果。
    let control = common::cli::run(
        &runtime,
        &config,
        &record_args(Some("claim-p4"), "manual_retry", &[]),
    )
    .expect("run thala intervene record");
    assert!(control.status.success(), "{}", stderr_text(&control));
    let counted = cohort_item_view(&config, &freeze);
    assert_eq!(
        counted.counted_interventions,
        after.counted_interventions + 1
    );
    assert_eq!(
        counted.distinct_counted_kinds,
        after.distinct_counted_kinds + 1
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
    assert_eq!(row.detection_key.as_deref(), Some("witness:specs:e0:d1"));

    // 同一未符狀態重掃：仍回報不符，但不再寫列（§6.6 第 4 點 detection_key 去重）。
    let again = witness_scan_once(&store, now).expect("second witness scan");
    assert!(has_mismatch(
        &again,
        "specs",
        WitnessMismatchKind::RowsAdded
    ));
    assert_eq!(detected_rows(&config).len(), 1);
}

/// 發現 #7a：偵測寫入遇到 `detection_key` 唯一鍵衝突時視為「已存在」並繼續，
/// 不讓整次掃描回 Err，也不會重複寫列。
/// 設定一列 specs 直連 INSERT（RowsAdded，自動列鍵為 `witness:specs:e0:d1`）後，
/// 先以直連寫入同 `detection_key` 的自動介入列（模擬其他連線／掃描已先寫入），
/// 再跑 `witness_scan_once`。若去重機制失效，`record_intervention` 會撞上唯一索引回
/// `SQLITE_CONSTRAINT_UNIQUE`，使整次掃描回 Err；去重正常則仍回 Ok 且同一偵測不重複寫列。
#[test]
fn m5_wit2_duplicate_detection_key_treated_as_existing() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w2b");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    // 直連 INSERT 一列 specs（append-only、不 bump）製造 RowsAdded。
    direct_connection(&config)
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
             VALUES ('direct-w2b', 1, '{}', 'direct-digest', NULL, 999)",
            [],
        )
        .expect("direct insert");

    // 以直連預先寫入同鍵的自動介入列（`detection_key` 唯一索引已佔用）。
    direct_connection(&config)
        .execute(
            "INSERT INTO interventions(intervention_id, claim_id, freeze_digest, taxonomy_revision,
               kind, source, actions_json, detail, decision_id, op_id, signoff, detection_key,
               occurred_unix, recorded_unix, recorded_seq)
             VALUES ('int-pre', NULL, NULL, 'test-rev', 'break_glass', 'detected_by_witness',
               '[\"direct_db\"]', 'pre-existing witness detection', NULL, NULL, NULL,
               'witness:specs:e0:d1', ?1, ?1, 0)",
            params![now_unix()],
        )
        .expect("pre-existing detection_key row");

    // 掃描不得因唯一鍵衝突回 Err（finding #7a）。
    let verdicts =
        witness_scan_once(&store, now_unix()).expect("witness scan 不得因去重撞鍵回 Err");
    assert!(
        has_mismatch(&verdicts, "specs", WitnessMismatchKind::RowsAdded),
        "{verdicts:?}"
    );
    // 「同一偵測」（specs RowsAdded）不得重複寫列：`witness:specs:e0:d1` 只出现一次。
    // （直連 INSERT interventions 另行製造一列 `witness:interventions:e0:d1`，不計入。）
    let specs_hits: usize = detected_rows(&config)
        .into_iter()
        .filter(|row| row.detection_key.as_deref() == Some("witness:specs:e0:d1"))
        .count();
    assert_eq!(specs_hits, 1, "same detection must not duplicate");
}

/// 審查 #4：非唯一鍵的約束錯誤（此處為 BEFORE INSERT 的 RAISE(ABORT)，extended code 非 UNIQUE）
/// 不得被當成「已存在」略過；掃描必須回 Err，且不留下該偵測的列。
#[test]
fn m5_wit2_non_unique_constraint_error_propagates() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w2d");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());
    direct_connection(&config)
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
             VALUES ('direct-w2d', 1, '{}', 'direct-digest', NULL, 999)",
            [],
        )
        .expect("direct insert");
    store
        .execute_batch(
            "CREATE TEMP TRIGGER m5_wit2d_reject BEFORE INSERT ON interventions
             WHEN NEW.detection_key IS NOT NULL
             BEGIN SELECT RAISE(ABORT, 'm5 test rejects witness row'); END;",
        )
        .expect("reject trigger");

    let result = witness_scan_once(&store, now_unix());
    assert!(
        matches!(result, Err(StoreError::Sqlite(_))),
        "non-unique constraint error must propagate, got {result:?}"
    );
    assert!(detected_rows(&config).is_empty());
}

/// 發現 #7b：daemon 巡迴與 `report` 兩個掃描並行時都不因去重撞鍵回 Err，且同一偵測只寫一列。
///
/// 模擬規格 §6.6 第 4 點與 finding #7a／#7b：兩個各自獨立的連線（對應 daemon 每 60 秒巡迴與
/// `report` 觸發的一次掃描）在同一未符狀態上並行掃描。兩者都可能先讀到「鍵尚未存在」而嘗試寫列；
/// `interventions.detection_key` 唯一索引只讓一筆寫入成功，另一筆撞上唯一鍵——視為「已存在」
/// 並繼續（`witness_scan_once` 不回傳 Err，finding #7a）。兩者可同時成功，但同一偵測的
/// 自動 BreakGlass 列只有一筆。
#[test]
fn m5_wit2_concurrent_scans_both_succeed_one_detection() {
    use std::path::PathBuf;

    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-w2c");

    // 直連 INSERT 一列 specs（append-only、不 bump）製造 RowsAdded，供兩個掃描偵測。
    direct_connection(&config)
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
             VALUES ('concurrent-w2', 1, '{}', 'concurrent-digest', NULL, 997)",
            [],
        )
        .expect("direct insert");

    let now = now_unix();

    // 兩個獨立連線（daemon 與 report 各一），各自持有自己連線後並行掃描。
    let db_path: PathBuf = common::cli::state_db(&config).to_path_buf();
    let handles: Vec<std::thread::JoinHandle<Result<(), String>>> = (0..2)
        .map(|_| {
            let path = db_path.clone();
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path)
                    .map_err(|error| format!("open state_db: {error}"))?;
                witness_scan_once(&conn, now)
                    .map_err(|error| format!("witness scan: {error}"))
                    .map(|_| ())
            })
        })
        .collect();

    for handle in handles {
        handle
            .join()
            .expect("scan thread 不得 panic")
            .expect("並行掃描不得回 Err");
    }

    // 同一偵測只寫一列（detection_key 唯一索引／#7a 去重）。
    assert_eq!(
        detected_rows(&config).len(),
        1,
        "同一偵測不得寫入多列：{:?}",
        detected_rows(&config)
    );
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
            .any(|row| row.detection_key.as_deref() == Some("witness:specs:e0:d-1")),
        "RowsRemoved 應自動寫 BreakGlass：{rows:?}"
    );
}

/// F-WIT6：檢查與另一交易（INSERT＋bump）並行時不誤報。writer 持有未提交的 INSERT＋state_witness 更新，
/// F-WIT6：檢查與另一交易（INSERT＋bump）並行時不誤報。writer 在讀完 expected、讀 actual 之前提交；
/// 檢查只能看到提交前的一致快照（同一 read transaction 保證），不得因分兩次讀而誤報 RowsAdded；提交後再次檢查仍一致。
#[test]
#[allow(unsafe_code)]
fn m5_wit6_witness_compare_in_single_read_snapshot() {
    use std::ffi::CStr;
    use std::os::raw::{c_char, c_int, c_void};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    struct BarrierContext {
        witness_read: AtomicBool,
        triggered: AtomicBool,
        tx_trigger: mpsc::SyncSender<()>,
        rx_done: Mutex<mpsc::Receiver<()>>,
    }

    unsafe extern "C" fn sync_authorizer(
        user_data: *mut c_void,
        _action_code: c_int,
        param1: *const c_char,
        _param2: *const c_char,
        _db_name: *const c_char,
        _trigger_or_view: *const c_char,
    ) -> c_int {
        if user_data.is_null() {
            return 0; // SQLITE_OK
        }
        let ctx = &*(user_data as *const BarrierContext);
        if !param1.is_null() {
            if let Ok(name) = CStr::from_ptr(param1).to_str() {
                if name == "state_witness" {
                    ctx.witness_read.store(true, Ordering::SeqCst);
                } else if name == "specs"
                    && ctx.witness_read.load(Ordering::SeqCst)
                    && !ctx.triggered.swap(true, Ordering::SeqCst)
                {
                    // 讀完 expected、準備讀 actual(specs) 之前觸發 writer COMMIT
                    let _ = ctx.tx_trigger.send(());
                    if let Ok(rx) = ctx.rx_done.lock() {
                        let _ = rx.recv();
                    }
                }
            }
        }
        0 // SQLITE_OK
    }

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

    let (tx_trigger, rx_trigger) = mpsc::sync_channel::<()>(0);
    let (tx_done, rx_done) = mpsc::sync_channel::<()>(0);
    let barrier_ctx = Arc::new(BarrierContext {
        witness_read: AtomicBool::new(false),
        triggered: AtomicBool::new(false),
        tx_trigger,
        rx_done: Mutex::new(rx_done),
    });

    let writer_handle = std::thread::spawn(move || {
        rx_trigger.recv().expect("wait for trigger in reader");
        writer
            .execute_batch("COMMIT;")
            .expect("commit writer during scan");
        tx_done.send(()).expect("notify reader that commit is done");
    });

    // SAFETY: store 是有效的 SQLite 連線；barrier_ctx 由 Arc 持有且存活到 authorizer 卸載之後。
    unsafe {
        rusqlite::ffi::sqlite3_set_authorizer(
            store.handle(),
            Some(sync_authorizer),
            Arc::as_ptr(&barrier_ctx) as *mut c_void,
        );
    }

    // 檢查進行中，writer 在讀完 expected、讀 actual(specs) 之前 COMMIT。
    // 因同一個 read transaction 維持快照，此時仍看到提交前一致狀態，不得誤報。
    let during = witness_scan_once(&store, now_unix()).expect("witness scan during write");
    assert!(during.is_empty(), "檢查進行中提交不得造成誤報：{during:?}");

    // SAFETY: 清理 authorizer，確保後續操作不再呼叫已結束的 sync_authorizer。
    unsafe {
        rusqlite::ffi::sqlite3_set_authorizer(store.handle(), None, std::ptr::null_mut());
    }

    writer_handle.join().expect("join writer thread");
    assert!(
        barrier_ctx.triggered.load(Ordering::SeqCst),
        "同步屏障必須被觸發（確保 writer 確實是在讀完 expected、讀 actual 之前提交）"
    );

    // 掃描結束後，新讀取會看到已提交的新資料，計數與列皆已增加，仍應一致。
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
            && row.detection_key.as_deref() == Some("rowid:specs:e0:1")),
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

#[test]
fn m5_mut3_trigger_set_drift_detected() {
    m5_mut3_trigger_set_drift_detected_missing();
    m5_mut3_trigger_set_drift_detected_unexpected();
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
                 'fixture', 'witness:x:e0:d1', 1, 1, 1)",
        [TAXONOMY_REVISION],
    );
    assert!(stray_key.is_err(), "非 witness 來源帶鍵應被拒");
}

// ---- 審查 #1c：`interventions` 表自身的直連寫入也須被 witness 偵測（F-MUT7；§6.6 第 2～5 點）----

/// 直連 INSERT 一列 `interventions`（不經 store、不 bump）。`interventions` 沒有 INSERT 守衛觸發器，
/// 因此不需停用任何觸發器；觸發器集合維持基線，只報列數不符。
fn direct_insert_intervention(direct: &Connection, id: &str, seq: i64) {
    direct
        .execute(
            "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, actions_json,
                                       detail, occurred_unix, recorded_unix, recorded_seq)
             VALUES (?1, NULL, ?2, 'break_glass', 'main_agent_declared', '[\"direct_db\"]',
                     'direct insert fixture', 1, 1, ?3)",
            params![id, TAXONOMY_REVISION, seq],
        )
        .expect("direct insert interventions");
}

/// 直連刪除一列 `interventions`：`interventions_no_delete` 先取原 DDL 停用，刪除後依原 DDL 還原，
/// 讓觸發器集合維持基線，只剩列數不符（否則另報 TriggerSetDrift，會多出一列）。
fn direct_delete_intervention(direct: &Connection, id: &str) {
    let guard_ddl: String = direct
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'interventions_no_delete'",
            [],
            |row| row.get(0),
        )
        .expect("append-only guard ddl");
    direct
        .execute_batch("DROP TRIGGER interventions_no_delete;")
        .expect("disable append-only guard");
    let deleted = direct
        .execute("DELETE FROM interventions WHERE intervention_id = ?1", [id])
        .expect("direct delete intervention");
    assert_eq!(deleted, 1, "應只刪除一列 interventions");
    direct
        .execute_batch(&guard_ddl)
        .expect("restore append-only guard");
}

fn witness_interventions_rows(store: &Connection) -> Vec<InterventionRecord> {
    thala_store::facts::load_interventions(store)
        .expect("load interventions")
        .into_iter()
        .filter(|record| {
            record
                .detection_key
                .as_deref()
                .is_some_and(|key| key.starts_with("witness:interventions:"))
        })
        .collect()
}

fn has_table_mismatch(verdicts: &[WitnessVerdict], table: &str) -> bool {
    verdicts.iter().any(|verdict| {
        matches!(
            verdict,
            WitnessVerdict::Mismatch { table: found, .. } if found.as_str() == table
        )
    })
}

/// 連掃三次：每次都須報該表不符（不符持續存在），但自動列只能有一列（由呼叫端斷言）。
fn scan_three_times_report(store: &Connection, table: &str) {
    for _ in 0..3 {
        let verdicts = witness_scan_once(store, now_unix()).expect("witness scan");
        assert!(has_table_mismatch(&verdicts, table), "{verdicts:?}");
    }
}

/// 審查 #1c（a）：直連 INSERT 一列 `interventions` → 連掃三次只多一列自動列（差額鍵 `:d1` 去重；
/// 自動列寫入的 bump 不改變差額）；沖銷後基線重設，下一輪掃描不再偵測、不再寫列。
#[test]
fn m5_mut7_interventions_direct_insert_detected_once_and_retractable() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-mut7-ins");
    let store =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open store");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_insert_intervention(&direct_connection(&config), "m5-mut7-ins-a", 9001);
    scan_three_times_report(&store, "interventions");
    let detected = witness_interventions_rows(&store);
    assert_eq!(detected.len(), 1, "三次重掃只能多一列自動列：{detected:?}");
    assert_eq!(
        detected[0].source,
        InterventionSourceKind::DetectedByWitness
    );
    assert!(
        detected[0]
            .detection_key
            .as_deref()
            .is_some_and(|key| key.ends_with(":d1")),
        "{detected:?}"
    );

    let output = retract_cli(&runtime, &config, &detected[0].id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
    assert!(witness_scan_once(&store, now_unix())
        .expect("rescan after retract")
        .is_empty());
    assert_eq!(witness_interventions_rows(&store), detected);
}

/// 審查 #1c（b）：停用 `interventions_no_delete` 後直連刪列 → 連掃三次只多一列自動列（`:d-1`）。
#[test]
fn m5_mut7_interventions_direct_delete_detected_once_and_retractable() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-mut7-del");
    let store =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open store");
    let mut declared = store_intervention(None, InterventionKind::BreakGlass);
    declared.actions = BTreeSet::from([InterventionActionKind::DirectDb]);
    let declared = thala_store::write::record_intervention(&store, &declared, None)
        .expect("store intervention");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_delete_intervention(&direct_connection(&config), &declared.id);
    scan_three_times_report(&store, "interventions");
    let detected = witness_interventions_rows(&store);
    assert_eq!(detected.len(), 1, "三次重掃只能多一列自動列：{detected:?}");
    assert!(
        detected[0]
            .detection_key
            .as_deref()
            .is_some_and(|key| key.ends_with(":d-1")),
        "{detected:?}"
    );

    let output = retract_cli(&runtime, &config, &detected[0].id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
    assert!(witness_scan_once(&store, now_unix())
        .expect("rescan after retract")
        .is_empty());
    assert_eq!(witness_interventions_rows(&store), detected);
}

/// 審查 #1c（c）：直連 UPDATE `state_witness` 的 `interventions` expected_rows → 連掃三次只多一列自動列；沖銷後不再偵測。
#[test]
fn m5_mut7_interventions_direct_baseline_update_detected_once_and_retractable() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-mut7-base");
    let store =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open store");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_connection(&config)
        .execute(
            "UPDATE state_witness SET expected_rows = expected_rows + 1 WHERE table_name = 'interventions'",
            [],
        )
        .expect("direct baseline update");
    scan_three_times_report(&store, "interventions");
    let detected = witness_interventions_rows(&store);
    assert_eq!(
        detected.len(),
        1,
        "三次重掃只能多一列 witness 自動列：{detected:?}"
    );
    // 直連 UPDATE `state_witness` 本身也是未經 store 的可變表變更（F-MUT1）：另寫一列 mutation 自動列，三次重掃同鍵只一列。
    let mutation_rows: Vec<InterventionRecord> = thala_store::facts::load_interventions(&store)
        .expect("load interventions")
        .into_iter()
        .filter(|record| {
            record
                .detection_key
                .as_deref()
                .is_some_and(|key| key.starts_with("mutation:state_witness:"))
        })
        .collect();
    assert_eq!(mutation_rows.len(), 1, "{mutation_rows:?}");

    for id in [&detected[0].id, &mutation_rows[0].id] {
        let output = retract_cli(&runtime, &config, id);
        assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    }
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
    assert!(witness_scan_once(&store, now_unix())
        .expect("rescan after retract")
        .is_empty());
    assert_eq!(witness_interventions_rows(&store), detected);
}

/// 審查 #1c（d）：沖銷後再直連 INSERT 一列 → 新偵測（沖銷使 epoch 遞增，新鍵不同）、多一列；新偵測可再沖銷。
#[test]
fn m5_mut7_interventions_direct_insert_after_retraction_is_new_detection() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-mut7-after");
    let store =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open store");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_insert_intervention(&direct_connection(&config), "m5-mut7-after-a", 9011);
    scan_three_times_report(&store, "interventions");
    let first = witness_interventions_rows(&store);
    assert_eq!(first.len(), 1, "{first:?}");
    let output = retract_cli(&runtime, &config, &first[0].id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(witness_scan_once(&store, now_unix())
        .expect("rescan after retract")
        .is_empty());

    direct_insert_intervention(&direct_connection(&config), "m5-mut7-after-b", 9012);
    scan_three_times_report(&store, "interventions");
    let second = witness_interventions_rows(&store);
    assert_eq!(
        second.len(),
        2,
        "沖銷後的新直連寫入應產生新的一列：{second:?}"
    );
    assert_ne!(
        second[1].detection_key, first[0].detection_key,
        "epoch 應已遞增"
    );

    let output = retract_cli(&runtime, &config, &second[1].id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
    assert_eq!(witness_interventions_rows(&store), second);
}

/// 審查 #1c（e）：直連 INSERT 一列 `interventions` 後改走 `confirm-witness` 確認 → 成功、基線重設、不再偵測。
#[test]
fn m5_mut7_interventions_direct_insert_confirm_witness_resets_baseline() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-mut7-confirm");
    let store =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open store");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_insert_intervention(&direct_connection(&config), "m5-mut7-confirm-a", 9021);
    scan_three_times_report(&store, "interventions");
    let detected = witness_interventions_rows(&store);
    assert_eq!(detected.len(), 1, "三次重掃只能多一列自動列：{detected:?}");

    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "confirm-witness",
            "--intervention",
            detected[0].id.as_str(),
            "--note",
            "reconcile direct interventions insert",
        ],
    )
    .expect("run confirm-witness");
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
    assert!(witness_scan_once(&store, now_unix())
        .expect("rescan after confirm")
        .is_empty());
    assert_eq!(witness_interventions_rows(&store), detected);
    // 直連列＋自動列＋確認列（重設基線本身是一列介入）。
    assert_eq!(
        thala_store::facts::load_interventions(&store)
            .unwrap()
            .len(),
        3
    );
}

const CHILD_SPEC_TEMPLATE: &str = r#"{"id":"{parent_claim}+{child_name}","version":1,"goal":"research for {issue}","scope":"scope","non_goals":[],"constraints":[],"acceptance_criteria":[{"id":"ac","statement":"statement","verification":{"review":{"independence":"none"}},"gherkin":[]}],"derived_from":null,"jev_fields":{"task_class":null,"sizing_inputs":null,"uncertainty":null,"candidate_context":null,"agent_model_context":[]}}"#;

/// 建立帶 `measurement_freeze` 與 `child_claim_allowance` 的父 claim（F-CHD19）。
fn seed_parent_with_freeze(
    config: &thala_daemon::config::DaemonConfig,
    claim: &str,
) -> (StoreConnectionReceipt, MeasurementFreezeRecord) {
    common::initialize_test_store(config).expect("initialize test store");
    let freeze = install_frozen_command_map(config);
    let store = thala_store::connection::open_path(common::cli::state_db(config))
        .expect("open isolated state read-write");

    let research: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .expect("load multi_producer_integrate workflow");
    thala_store::write::insert_workflow(&store, &research).expect("insert research workflow");

    let mut workflow = research.clone();
    workflow.children = vec![ChildClaimDeclaration {
        name: ChildName::from("research"),
        workflow: research.identity(),
        spec_template: CHILD_SPEC_TEMPLATE.into(),
    }];

    let allowance = ChildClaimAllowanceRecord {
        allowed_children: BTreeSet::from([ChildName::from("research")]),
        max_children: 3,
        budget_units_per_child: Units(40),
        total_budget_units: Units(100),
    };

    let facts = thala_testkit::builders::ClaimFactsBuilder::new(claim).build();
    let mut spec = facts.spec;
    spec.id = SpecId::from(format!("spec-{claim}"));

    let mut authorization = facts.authorization;
    authorization.allowed_git_operations = [
        GitOperationKind::FormShipCandidate,
        GitOperationKind::Merge,
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::Resync,
    ]
    .into_iter()
    .collect();
    authorization.measurement_freeze = Some(freeze.freeze_digest);
    authorization.child_claim_allowance = Some(allowance);

    let budget = Budget::new(
        BudgetId::from(format!("budget-{claim}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(ClaimId::from(claim)),
        Units(100),
    )
    .expect("valid budget");

    let record = SubmitRecord {
        claim: ClaimId::from(claim),
        issue: Some("#7".into()),
        repo: freeze.target_repo.clone(),
        target_branch: freeze.trial_branch.clone(),
        spec,
        authorization,
        budget,
        workflow: workflow.kind,
    };

    let lane = thala_store::write::open_measurement_lane(
        &store,
        LaneKind::Coverage,
        "research",
        None,
        "so-1",
        600,
    )
    .expect("open coverage lane");

    let placement = SubmitPlacementRecord {
        lane: Some(lane.lane_id),
        spec_inputs: Vec::new(),
    };

    thala_store::write::submit_claim_m5(&store, &record, &workflow, &placement, &[], 1_000)
        .expect("submit parent claim with freeze");

    let tip = Snapshot::new(
        SnapshotKind::GitTargetTip,
        Seq(1),
        SnapshotBody::GitTargetTip(thala_domain::ship_candidate::TargetTip {
            repo: RepoId::from(record.repo.clone()),
            branch: BranchName::from(record.target_branch.clone()),
            commit: CommitId::from("T0"),
        }),
    )
    .expect("target tip snapshot");
    thala_store::write::insert_snapshot(&store, &tip).expect("insert tip snapshot");

    (store, freeze)
}

/// F-CHD19（直連半邊）：父授權帶 `measurement_freeze`，直連（不經 store API）`INSERT INTO claims(parent_claim_id…)` 建子 claim
/// → `claims` 的變更稽核出 `UnattestedMutation`，並寫自動 BreakGlass 列。
/// 「經 store `spawn_child_claim` 建立者成對、不出 verdict」的正向半邊見 `m5_chd19_store_spawned_child_is_paired`。
#[test]
fn m5_chd19_direct_child_insert_flagged_by_mutation_audit() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let (store, freeze) = seed_parent_with_freeze(&config, "claim-chd19");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    direct_connection(&config)
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, repo, target_branch,
                                spec_id, spec_version, workflow_identity, authorization_version, created_seq)
             SELECT 'claim-chd19+direct', root_claim_id, claim_id, repo, target_branch,
                    spec_id, spec_version, workflow_identity, authorization_version, created_seq + 1
             FROM claims WHERE claim_id = 'claim-chd19'",
            [],
        )
        .expect("direct child insert");

    let child_row = rowid_of(&store, "claims", "claim_id", "claim-chd19+direct");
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
    let interventions = thala_store::facts::load_interventions(&store).expect("load interventions");
    let auto_row = interventions
        .iter()
        .find(|row| row.detection_key.as_deref() == Some(&key))
        .expect("auto break glass record");
    assert_eq!(
        auto_row.freeze,
        Some(freeze.freeze_digest),
        "自動 BreakGlass 列須綁定 active 凍結"
    );
}

/// F-CHD19（正常建立半邊）：父授權帶 `measurement_freeze`，經 store `spawn_child_claim` 正常建立子 claim
/// → 成對、不出 `UnattestedMutation` verdict，也不寫任何自動 BreakGlass 列。
#[test]
fn m5_chd19_store_spawned_child_is_paired() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let (store, _freeze) = seed_parent_with_freeze(&config, "claim-chd19-paired");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan before spawn")
        .is_empty());

    let facts = thala_store::facts::load_claim_facts(&store, &ClaimId::from("claim-chd19-paired"))
        .expect("load parent claim facts");
    let intent = child_spawn_evaluation(&facts, &ChildName::from("research"))
        .expect("evaluate child spawn intent");

    let record = thala_store::write::spawn_child_claim(&store, &intent, now_unix())
        .expect("spawn store call")
        .expect("child claim spawned successfully");
    assert_eq!(record.child, ClaimId::from("claim-chd19-paired+research"));

    let child_row = rowid_of(&store, "claims", "claim_id", "claim-chd19-paired+research");
    let verdicts = witness_scan_once(&store, now_unix()).expect("witness scan after spawn");
    assert!(
        !unattested_cells(&verdicts).contains(&("claims".to_owned(), child_row)),
        "正常 spawn 的子 claim 不得被判定為 UnattestedMutation: {verdicts:?}"
    );
    assert!(
        verdicts.is_empty(),
        "正常 spawn 後 witness 比對應完全成對無不符: {verdicts:?}"
    );
    let keys = detection_keys(&config);
    assert!(
        !keys
            .iter()
            .any(|k| k.contains("claim-chd19-paired+research")),
        "正常 spawn 的子 claim 不得產生任何自動 BreakGlass 介入: {keys:?}"
    );
    assert!(
        detected_rows(&config).is_empty(),
        "正常流程不應產生任何自動 BreakGlass 列"
    );
}

/// WP5 claim ID regression: real Core/store-spawned children must pass record, ManualRecovery
/// input parsing, and ops classification with the canonical `<parent>+<name>` ID.
#[test]
fn m5_wp5_intervention_paths_accept_store_spawned_child_claim_id() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let ops_path = runtime.root.path().join("child-ops.jsonl");
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    let (store, _freeze) = seed_parent_with_freeze(&config, "claim-wp5-child");
    let facts = thala_store::facts::load_claim_facts(&store, &ClaimId::from("claim-wp5-child"))
        .expect("load parent claim facts");
    let intent = child_spawn_evaluation(&facts, &ChildName::from("research"))
        .expect("evaluate child spawn intent");
    let child = thala_store::write::spawn_child_claim(&store, &intent, now_unix())
        .expect("spawn child claim")
        .expect("child claim created");
    assert_eq!(child.child.as_ref(), "claim-wp5-child+research");

    // `record` stores the spawned child ID as an ordinary claim-bound intervention.
    let recorded = common::cli::run(
        &runtime,
        &config,
        &record_args(Some(child.child.as_ref()), "manual_retry", &[]),
    )
    .expect("run intervention record for spawned child");
    assert_eq!(
        recorded.status.code(),
        Some(0),
        "{}",
        stderr_text(&recorded)
    );
    let stored = thala_store::facts::load_interventions(&store)
        .expect("load interventions")
        .into_iter()
        .find(|record| record.claim.as_ref() == Some(&child.child))
        .expect("child intervention was recorded");
    assert_eq!(stored.kind, InterventionKind::ManualRetry);

    // The ManualRecovery route must get past claim ID validation. This freshly spawned claim
    // has no open question yet, so the expected REFUSED comes from question lookup, not parsing.
    let answer = runtime.root.path().join("child-answer.json");
    fs::write(&answer, br#"{"reject":{"reason":"fixture"}}"#)
        .expect("write isolated answer fixture");
    let answered = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "record",
            "--claim",
            child.child.as_ref(),
            "--kind",
            "manual_retry",
            "--detail",
            "child manual recovery",
            "--answer",
            answer.to_str().expect("UTF-8 temp path"),
            "--question",
            "0",
        ],
    )
    .expect("run ManualRecovery route for spawned child");
    assert_eq!(
        answered.status.code(),
        Some(3),
        "{}",
        stderr_text(&answered)
    );
    assert!(
        stderr_text(&answered).contains("目前沒有可回答的問題")
            || stderr_text(&answered).contains("問題索引不存在或已失效"),
        "child ID should pass validation before the missing-question refusal: {}",
        stderr_text(&answered)
    );

    // `unclassified --classify` reads the same claim ID from the ops record and persists it.
    // 子 claim 於 spawn 時提交；列的事件時刻取其後一秒，使其在事件當下為 active（否則屬窗內 idle）。
    let child_restart = OpRow {
        at_unix_ms: (now_unix() + 1) * 1_000,
        ..op_row(
            "op-child-restart",
            "restart",
            &[],
            Some(child.child.as_ref()),
        )
    };
    write_ops_log(&ops_path, &chain_of(&[child_restart]));
    let classified = common::cli::run(
        &runtime,
        &config,
        &classify_args("op-child-restart", Some("manual_retry"), None),
    )
    .expect("run ops classification for spawned child");
    assert_eq!(
        classified.status.code(),
        Some(0),
        "{}",
        stderr_text(&classified)
    );
    let classified_row = classified_row(&store, "op-child-restart")
        .expect("classified child operation was recorded");
    assert_eq!(classified_row.0, "manual_retry");
    assert_eq!(
        thala_store::facts::load_interventions(&store)
            .expect("load interventions")
            .into_iter()
            .find(|record| record.op_id.as_deref() == Some("op-child-restart"))
            .and_then(|record| record.claim),
        Some(child.child)
    );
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
    // 沖銷同交易重設該表基線：不符消失、下一輪掃描不再偵測，也沒有新的介入列（不帶 DirectDb）。
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
    let rows_after_retract = thala_store::facts::load_interventions(&store).unwrap();
    assert_eq!(rows_after_retract, vec![detected.clone()]);
    witness_scan_once(&store, now_unix()).expect("rescan after retract");
    assert_eq!(
        thala_store::facts::load_interventions(&store).unwrap(),
        rows_after_retract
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

/// F-WIT7 反例（WP5 半邊）：偵測後若又有直連變更，偵測鍵已過時，沖銷必須 REFUSED 且不重設基線；
/// 下一輪掃描產生新偵測後，新偵測才可沖銷。
#[test]
fn m5_wit7_stale_witness_detection_refuses_retraction() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-wit7-stale");
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let detected = witness_false_positive(&store);
    let key = detected
        .detection_key
        .clone()
        .expect("witness detection key");
    assert!(key.starts_with("witness:specs:"), "{key}");
    let baseline_before: (i64, Option<i64>) = store
        .query_row(
            "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = 'specs'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let interventions_before = thala_store::facts::load_interventions(&store).unwrap();

    // 偵測後再直連兩列 specs：實際筆數改變，偵測鍵內的實際值過時。
    for id in ["direct-wit7-a", "direct-wit7-b"] {
        direct_connection(&config)
            .execute(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
                 VALUES (?1, 1, '{}', 'direct-digest', NULL, 999)",
                [id],
            )
            .expect("direct insert");
    }
    let output = retract_cli(&runtime, &config, &detected.id);
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("偵測鍵已過時"),
        "{}",
        stderr_text(&output)
    );
    assert!(thala_store::facts::load_intervention_retractions(&store)
        .unwrap()
        .is_empty());
    let baseline_after: (i64, Option<i64>) = store
        .query_row(
            "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = 'specs'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        baseline_after, baseline_before,
        "refused retraction must not reset baseline"
    );
    assert_eq!(
        thala_store::facts::load_interventions(&store).unwrap(),
        interventions_before
    );

    // 下一輪掃描依當下不符產生新偵測（鍵不同），該新偵測可沖銷。
    witness_scan_once(&store, now_unix()).expect("rescan after direct change");
    let fresh = thala_store::facts::load_interventions(&store)
        .unwrap()
        .into_iter()
        .find(|record| {
            record
                .detection_key
                .as_deref()
                .is_some_and(|k| k.starts_with("witness:specs:") && k != key)
        })
        .expect("fresh witness detection after rescan");
    let output = retract_cli(&runtime, &config, &fresh.id);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(thala_store::facts::witness_check(&store)
        .unwrap()
        .is_empty());
}

/// F-MUT6 反例（審查 #1b）：沖銷以偵測鍵記錄的 audit_id 為上限；偵測後同列再發生直連變更時，
/// 沖銷不得吸收該新事件，下一輪掃描仍須對它產生偵測。
#[test]
fn m5_mut6_retraction_is_capped_at_detected_audit_id() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    let input = common::cli::write_submit(&runtime, "claim-mut6-cap", true).unwrap();
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    record["spec"]["id"] = serde_json::Value::String("spec-claim-mut6-cap".to_owned());
    std::fs::write(&input, serde_json::to_vec(&record).unwrap()).unwrap();
    let output = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().unwrap()],
    )
    .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let direct = direct_connection(&config);
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'direct-1' WHERE claim_id = 'claim-mut6-cap'",
            [],
        )
        .unwrap();
    let row = rowid_of(&store, "claims", "claim_id", "claim-mut6-cap");
    witness_scan_once(&store, now_unix()).unwrap();
    let detection = thala_store::facts::load_interventions(&store)
        .unwrap()
        .into_iter()
        .find(|record| {
            record
                .detection_key
                .as_deref()
                .is_some_and(|key| key.starts_with(&format!("mutation:claims:{row}:")))
        })
        .unwrap();
    let key = detection.detection_key.clone().unwrap();
    let capped: i64 = key.rsplit(':').next().unwrap().parse().unwrap();

    // 偵測後的新直連變更：audit_id 大於偵測鍵的上限，沖銷不得涵蓋它。
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'direct-2' WHERE claim_id = 'claim-mut6-cap'",
            [],
        )
        .unwrap();
    // 新偵測鍵格式（u＝最後一筆未成對 observed）下，舊鍵在新事件後已過時：沖銷 REFUSED，
    // 不得吸收新事件，也不寫任何沖銷列。
    let output = retract_cli(&runtime, &config, &detection.id);
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("偵測鍵已過時"),
        "{}",
        stderr_text(&output)
    );
    assert!(thala_store::facts::load_mutation_audit_retractions(&store)
        .unwrap()
        .is_empty());
    let remaining = thala_store::facts::mutation_audit_findings(&store).unwrap();
    assert_eq!(
        unattested_cells(&remaining),
        BTreeSet::from([("claims".to_owned(), row)])
    );

    witness_scan_once(&store, now_unix()).unwrap();
    let redetected: Vec<String> = thala_store::facts::load_interventions(&store)
        .unwrap()
        .into_iter()
        .filter_map(|record| record.detection_key)
        .filter(|candidate| {
            candidate.starts_with(&format!("mutation:claims:{row}:")) && *candidate != key
        })
        .collect();
    assert_eq!(redetected.len(), 1, "下一輪掃描應對新事件重新偵測");
    let fresh: i64 = redetected[0].rsplit(':').next().unwrap().parse().unwrap();
    assert!(fresh > capped);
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

/// 依 ops hook 的序列化契約簽署 ASCII fixture；不呼叫待測的匯入或簽收驗證碼。
fn sign_ops_record(record: &mut OperatorActionRecord) {
    let mut payload = serde_json::to_value(&*record).expect("serialize ops payload");
    payload.as_object_mut().unwrap().remove("hash");
    let json = serde_json::to_string(&payload).unwrap();
    assert!(
        json.is_ascii(),
        "non-ASCII fixtures must come from the real hook"
    );
    record.hash = format!(
        "{:x}",
        Sha256::digest(format!("{}\n{json}", record.prev_hash).as_bytes())
    );
}

/// (op_id, command, mutating, declared_purpose) → 串成 hook 格式的 hash 鏈。
fn ops_chain(specs: &[(&str, &str, bool, Option<&str>)]) -> Vec<OperatorActionRecord> {
    let mut previous = GENESIS_HASH.to_owned();
    specs
        .iter()
        .map(|(op_id, command, mutating, purpose)| {
            let mut record = OperatorActionRecord {
                op_id: (*op_id).to_owned(),
                at_unix_ms: 1_700_000_000_000,
                command: (*command).to_owned(),
                flag_names: Vec::new(),
                mutating: *mutating,
                claim: None,
                declared_purpose: purpose.map(str::to_owned),
                preflight_digest: None,
                prev_hash: previous.clone(),
                hash: String::new(),
            };
            sign_ops_record(&mut record);
            previous = record.hash.clone();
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
fn m5_aud3_payload_rewrite_with_original_hash_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.jsonl");
    let original = ops_chain(&[("1700000000000-0", "exec cancel", true, None)]);
    let classified = BTreeSet::from([original[0].op_id.clone()]);
    write_ops_log(&path, &original);
    assert_eq!(
        audit_ops_file(&path, &classified, &BTreeMap::new(), &ops_command_map()).0,
        OperatorAuditVerdict::Clean
    );

    // 每次只改一個 payload 欄位，保留已記錄的 hash；第一項即審查所指的繞過方式。
    for (field, value) in [
        ("mutating", serde_json::json!(false)),
        ("command", serde_json::json!("exec submit")),
        ("claim", serde_json::json!("other-claim")),
        ("declared_purpose", serde_json::json!("gc_readback")),
        ("flag_names", serde_json::json!(["--force"])),
        ("at_unix_ms", serde_json::json!(1_700_000_000_001_u64)),
        ("op_id", serde_json::json!("1700000000000-1")),
        ("prev_hash", serde_json::json!("a".repeat(64))),
    ] {
        let mut payload = serde_json::to_value(&original[0]).unwrap();
        payload[field] = value;
        let rewritten: OperatorActionRecord = serde_json::from_value(payload).unwrap();
        let bytes = format!("{}\n", serde_json::to_string(&rewritten).unwrap());
        fs::write(&path, &bytes).unwrap();
        let (verdict, not_counted) =
            audit_ops_file(&path, &classified, &BTreeMap::new(), &ops_command_map());
        assert_eq!(
            verdict,
            OperatorAuditVerdict::ChainBroken {
                at_op_id: rewritten.op_id,
            },
            "payload 欄位 {field} 被竄改，不能信任原 hash"
        );
        assert!(not_counted.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    }
}

#[test]
fn m5_aud3_truncated_prefix_is_rejected_at_genesis() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.jsonl");
    let chain = ops_chain(&[
        ("1700000000000-0", "exec submit", true, None),
        ("1700000000000-1", "exec submit", true, None),
        ("1700000000000-2", "exec submit", true, None),
    ]);
    // 剩餘每行的內容 hash 與相鄰鏈都正確，唯首行未接 genesis。
    write_ops_log(&path, &chain[1..]);
    assert_eq!(
        audit_ops_file(
            &path,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &ops_command_map()
        )
        .0,
        OperatorAuditVerdict::ChainBroken {
            at_op_id: chain[1].op_id.clone(),
        }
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

// ---- WP5-8：`intervene unclassified`（§4.14、§6.3、§6.4 第 4 點；F-AUD8、F-INT9）----

const OPS_LOG_ENV: &str = "THALA_OPS_LOG";

/// 凍結命令映射（§6.4 第 4 點列舉的內容）；WP5-8 fixture 以此安裝 active 凍結。
fn frozen_command_map() -> Vec<CommandClassRecord> {
    let document = include_str!("../../../docs/m5-measurement-freeze.md");
    let json = document
        .split_once("```json\n")
        .and_then(|(_, rest)| rest.split_once("\n```"))
        .map(|(json, _)| json)
        .expect("凍結文件必須交付 command_map JSON");
    serde_json::from_str(json).expect("command_map 必須符合 CommandClassRecord 契約")
}

/// 含凍結 `command_map` 與 ClaimFactsBuilder 明示角色的量測夾具。
fn frozen_command_map_fixture() -> MeasurementFreezeRecord {
    let mut freeze = MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: "owner/target".into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: "a".repeat(40),
        issue_registry_digest: Digest([1; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: counted_intervention_kinds(),
        min_cohort_items: 8,
        wall_limit_secs: 172_800,
        wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
        suspension_clock: SuspensionClockKind::ExcludeSuspended,
        approval_wait_cap_secs: 43_200,
        deduction_total_cap_secs: 86_400,
        mean_intervention_max_milli: 1_000,
        zero_intervention_min_milli: 750,
        cost_ratio_max_milli: 1_500,
        statistic: StatDefinitionKind::NearestRank,
        regression_window_secs: 604_800,
        parallel_window_secs: 1_800,
        parallel_min_active_claims: 3,
        parallel_gap_tolerance_secs: 300,
        price_table_digest: Digest([2; 32]),
        control_group_schema_revision: "m5-control-1".into(),
        size_rule_revision: "m5-size-1".into(),
        route_version: RouteVersionKind::Full,
        tier_set_revision: "tier-1".into(),
        tier_set_digest: Digest([3; 32]),
        command_map: frozen_command_map(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            per_harness: vec![HarnessEnvelopeRecord {
                harness: HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
                share_basis_points: None,
            }],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
            claude_kilo_tokens_per_basis_point: Default::default(),
        },
        lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec!["F-RC1".into()],
        follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    };
    thala_testkit::m5_input::attach(&mut freeze, thala_testkit::m5_input::claim_builder());
    freeze
}

fn install_frozen_command_map(
    config: &thala_daemon::config::DaemonConfig,
) -> MeasurementFreezeRecord {
    let freeze = frozen_command_map_fixture();
    let connection = thala_store::connection::open_path(common::cli::state_db(config))
        .expect("open isolated state read-write");
    thala_testkit::m5_input::bind_seeded_claims(&connection, &freeze);
    thala_store::write::install_measurement_freeze(&connection, &freeze, FREEZE_INSTALLED_UNIX)
        .expect("install fixture freeze");
    freeze
}

/// 一行 ops.jsonl 的欄位；hash 鏈由 `chain_of` 串接。
#[derive(Clone)]
struct OpRow {
    op_id: String,
    command: String,
    flags: Vec<String>,
    claim: Option<String>,
    purpose: Option<String>,
    at_unix_ms: u64,
}

fn op_row(op_id: &str, command: &str, flags: &[&str], claim: Option<&str>) -> OpRow {
    OpRow {
        op_id: op_id.to_owned(),
        command: command.to_owned(),
        flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
        claim: claim.map(str::to_owned),
        purpose: None,
        at_unix_ms: 1_700_000_000_000,
    }
}

fn chain_of(rows: &[OpRow]) -> Vec<OperatorActionRecord> {
    let mut previous = GENESIS_HASH.to_owned();
    rows.iter()
        .map(|row| {
            let mut record = OperatorActionRecord {
                op_id: row.op_id.clone(),
                at_unix_ms: row.at_unix_ms,
                command: row.command.clone(),
                flag_names: row.flags.clone(),
                mutating: true,
                claim: row.claim.clone(),
                declared_purpose: row.purpose.clone(),
                preflight_digest: None,
                prev_hash: previous.clone(),
                hash: String::new(),
            };
            sign_ops_record(&mut record);
            previous = record.hash.clone();
            record
        })
        .collect()
}

/// 隔離的 CLI 設定；`ops_log` 有值時以 `THALA_OPS_LOG` 指向 fixture 的 ops.jsonl（只經子行程環境傳入）。
fn config_with_ops_log(
    runtime: &common::TestRuntime,
    ops_log: Option<&Path>,
) -> thala_daemon::config::DaemonConfig {
    let mut config = common::cli::config(runtime).expect("build injected CLI config");
    if let Some(path) = ops_log {
        config.inherited_env.insert(
            OPS_LOG_ENV.to_owned(),
            path.to_str().expect("UTF-8 temp path").to_owned(),
        );
    }
    config
}

/// F-AUD8：stdin 是 host ops 的受控交付；缺、空、壞或鏈斷不得分類。
#[test]
fn m5_aud8_unclassified_imports_stdin_and_rejects_missing_empty_or_bad_input() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    // 列所屬 claim 須在事件當下為 active cohort claim；否則屬窗內 idle（r41，§14.3e (c)）。
    common::initialize_test_store(&config).unwrap();
    let freeze = install_frozen_command_map(&config);
    seed_owner_binding_claim(&config, &freeze, "claim-stdin", FREEZE_INSTALLED_UNIX, None);
    let config_path = common::cli::write_config(&runtime, &config).unwrap();
    let run = |args: &[&str], input: Option<&[u8]>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .arg("--config")
            .arg(&config_path)
            .args(args)
            .env_clear()
            .envs(&config.inherited_env)
            .env("HOME", &config.paths.credential_source_home)
            .env("USERPROFILE", &config.paths.credential_source_home)
            .current_dir(runtime.root.path())
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if let Some(input) = input {
            child.stdin.take().unwrap().write_all(input).unwrap();
        }
        child.wait_with_output().unwrap()
    };
    let state = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let chain = chain_of(&[op_row("op-stdin", "exec cancel", &[], Some("claim-stdin"))]);
    let valid = format!("{}\n", serde_json::to_string(&chain[0]).unwrap());
    let broken = valid.replace("exec cancel", "exec mystery");
    let args = classify_args("op-stdin", Some("takeover"), None);
    for input in [
        None,
        Some(&b""[..]),
        Some(&b" \n"[..]),
        Some(&b"not-json\n"[..]),
        Some(broken.as_bytes()),
    ] {
        let output = run(&args, input);
        assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
        assert_eq!(count_for_op(&state, "op-stdin"), 0);
    }
    let listing = run(&["intervene", "unclassified"], Some(valid.as_bytes()));
    assert_eq!(listing.status.code(), Some(0), "{}", stderr_text(&listing));
    assert!(stdout_text(&listing).contains("op-stdin"));
    let classified = run(&args, Some(valid.as_bytes()));
    assert_eq!(
        classified.status.code(),
        Some(0),
        "{}",
        stderr_text(&classified)
    );
    assert_eq!(count_for_op(&state, "op-stdin"), 1);
}

fn kind_name(kind: InterventionKind) -> String {
    serde_json::to_value(kind)
        .expect("kind serializes")
        .as_str()
        .expect("kind is a string")
        .to_owned()
}

fn kind_names(kinds: &BTreeSet<InterventionKind>) -> String {
    kinds
        .iter()
        .map(|kind| kind_name(*kind))
        .collect::<Vec<_>>()
        .join(",")
}

fn classify_args<'a>(
    op_id: &'a str,
    as_kind: Option<&'a str>,
    signoff: Option<&'a str>,
) -> Vec<&'a str> {
    let mut args = vec![
        "intervene",
        "unclassified",
        "--classify",
        op_id,
        "--reason",
        "fixture reason",
    ];
    if let Some(kind) = as_kind {
        args.extend(["--as", kind]);
    }
    if let Some(signoff) = signoff {
        args.extend(["--signoff", signoff]);
    }
    args
}

/// Owner 歸屬驗證用真 store claim；時間由 fixture 注入，不改 clock／結案資料。
fn seed_owner_binding_claim(
    config: &thala_daemon::config::DaemonConfig,
    freeze: &MeasurementFreezeRecord,
    claim: &str,
    submitted: u64,
    lane: Option<&str>,
) {
    let store = thala_store::connection::open_path(common::cli::state_db(config)).unwrap();
    let facts = thala_testkit::builders::ClaimFactsBuilder::new(claim).build();
    let workflow: Workflow = serde_json::from_str(if lane.is_some() {
        include_str!("../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json")
    } else {
        include_str!("../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json")
    })
    .unwrap();
    let mut authorization = facts.authorization;
    authorization.measurement_freeze = Some(freeze.freeze_digest);
    let record = SubmitRecord {
        claim: ClaimId::from(claim),
        issue: Some("#7".into()),
        repo: freeze.target_repo.clone(),
        target_branch: freeze.trial_branch.clone(),
        spec: facts.spec,
        authorization,
        budget: Budget::new(
            BudgetId::from(format!("budget-{claim}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(ClaimId::from(claim)),
            Units(100),
        )
        .unwrap(),
        workflow: workflow.kind,
    };
    let registry = [thala_domain::measurement::RegisteredIssueRecord {
        issue: thala_domain::measurement::CohortItemKey {
            repo: record.repo.clone(),
            issue: "7".into(),
        },
        title: "owner binding fixture".into(),
        created_date: "2026-10-27".into(),
        base_commit: freeze.base_commit.clone(),
        reproduction: NonEmptyString::new("fixture").unwrap(),
    }];
    thala_store::write::submit_claim_m5(
        &store,
        &record,
        &workflow,
        &SubmitPlacementRecord {
            lane: lane.map(str::to_owned),
            spec_inputs: Vec::new(),
        },
        &registry,
        submitted,
    )
    .unwrap();
}

#[cfg(unix)]
fn classify_with_stdin(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    args: &[&str],
    input: &[u8],
) -> Output {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_thala"))
        .arg("--config")
        .arg(common::cli::write_config(runtime, config).unwrap())
        .args(args)
        .env_clear()
        .envs(&config.inherited_env)
        .env("HOME", &config.paths.credential_source_home)
        .env("USERPROFILE", &config.paths.credential_source_home)
        .current_dir(runtime.root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

/// F-AUD8／F-INT9：真 host hook → stdin → 分類與簽收。只執行 hook，未重啟真容器或同步真憑證。
/// 退化：拒收無 claim 的 restart／sync-creds、漏寫 owner 來源、或重複計入同一 op。
#[cfg(unix)]
#[test]
fn m5_aud8_owner_claim_classifies_restart_and_sync_creds_from_hook() {
    use std::process::Command;
    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&config).unwrap();
    let freeze = install_frozen_command_map(&config);
    // 審查 finding #8（r52）：owner 歸屬以 op 事件時刻驗證（須已提交、未結案、在 cohort／lane 內）。
    // 提交時刻用凍結安裝之後的固定值，不再依賴秒級 wall clock（now-1），避免全 workspace 負載下
    // op 事件時刻與提交時刻僅差一秒的邊界偶發失敗。op 事件時刻由 hook 的 real clock 決定，仍
    // 晚於提交時刻，歸屬判定保持不變。
    const OWNER_SUBMITTED_UNIX: u64 = FREEZE_INSTALLED_UNIX + 1;
    seed_owner_binding_claim(&config, &freeze, "claim-owner", OWNER_SUBMITTED_UNIX, None);
    seed_owner_binding_claim(&config, &freeze, "claim-other", OWNER_SUBMITTED_UNIX, None);
    let config_path = common::cli::write_config(&runtime, &config).unwrap();
    let host = runtime.root.path().join("host");
    let hook = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/container/thala-ctl.d/ops-log.sh");
    for command in ["restart", "sync-creds"] {
        let output = Command::new("bash")
            .args([
                "-c",
                r#"set -euo pipefail
source "$1"
shift
thala_ctl_exec_user() { shift; "$THALA_TEST_BIN" --config "$THALA_TEST_CONFIG" "$@"; }
thala_ctl_ops_hook "$@"
"#,
                "hook",
            ])
            .arg(&hook)
            .arg(command)
            .env_clear()
            .envs(&config.inherited_env)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &config.paths.credential_source_home)
            .env("THALA_HOST_ROOT", &host)
            .env("THALA_TEST_BIN", env!("CARGO_BIN_EXE_thala"))
            .env("THALA_TEST_CONFIG", &config_path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr_text(&output));
    }
    let ops_path = host.join("audit/ops.jsonl");
    let original = fs::read(&ops_path).unwrap();
    let actions: Vec<OperatorActionRecord> = std::str::from_utf8(&original)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(actions.len(), 2);
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    for (action, expected) in actions.iter().zip([
        InterventionKind::ManualRetry,
        InterventionKind::DataSupplement,
    ]) {
        assert_eq!(action.claim, None);
        let mut args = if action.command == "sync-creds" {
            vec![
                "intervene",
                "unclassified",
                &action.op_id,
                "--reason",
                "fixture reason",
            ]
        } else {
            classify_args(&action.op_id, None, None)
        };
        args.extend(["--claim", "claim-owner"]);
        let output = classify_with_stdin(&runtime, &config, &args, &original);
        assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
        let rows = thala_store::facts::load_interventions(&store).unwrap();
        let record = rows
            .iter()
            .find(|row| row.op_id.as_ref() == Some(&action.op_id))
            .unwrap();
        assert_eq!(record.claim, Some(ClaimId::from("claim-owner")));
        assert_eq!(record.kind, expected);
        assert_eq!(
            record.source,
            InterventionSourceKind::ClassifiedFromOperatorAction
        );
        assert_eq!(record.occurred_unix, action.at_unix_ms / 1_000);
        assert!(record.detail.as_str().contains("owner 指定"));
        assert!(record.detail.as_str().contains("fixture reason"));
        let repeated = classify_with_stdin(&runtime, &config, &args, &original);
        assert_eq!(
            repeated.status.code(),
            Some(3),
            "{}",
            stderr_text(&repeated)
        );
        assert_eq!(count_for_op(&store, &action.op_id), 1);
    }
    assert_eq!(
        count_on(
            &store,
            "SELECT count(*) FROM interventions WHERE claim_id = 'claim-other'"
        ),
        0
    );
    let classified = classified_op_ids(&store);
    let (verdict, _) = audit_ops_file(
        &ops_path,
        &classified,
        &BTreeMap::new(),
        &freeze.command_map,
    );
    assert_eq!(verdict, OperatorAuditVerdict::Clean);
    assert!(receipt_verdicts(
        &actions,
        &thala_store::facts::load_ops_chain_receipts(&store).unwrap()
    )
    .is_empty());
    assert_eq!(fs::read(&ops_path).unwrap(), original);
}

/// F-AUD8：歸屬以事件當下的提交、結案、cohort／lane 時窗判斷；不能只看現在未結案。
#[test]
fn m5_aud8_owner_claim_requires_active_membership_at_op_time() {
    const EVENT: u64 = 1_700_000_100;
    for (case, submitted, closure, lane_times, accepted) in [
        ("cohort", EVENT, None, None, true),
        ("later-submit", EVENT + 1, None, None, false),
        ("before-freeze", 1_699_999_999, None, None, false),
        ("closed-before", EVENT - 2, Some(EVENT - 1), None, false),
        // 審查 #2（owner 裁決）：結案秒與 op 秒相同即視為仍 active（cancel 的結案發生在 hook 記錄之後）。
        ("closed-at", EVENT - 2, Some(EVENT), None, true),
        ("closed-after", EVENT - 2, Some(EVENT + 1), None, true),
        ("lane", EVENT - 1, None, Some((EVENT - 2, None)), true),
        (
            "lane-not-open",
            EVENT - 1,
            None,
            Some((EVENT + 1, None)),
            false,
        ),
        (
            "lane-closed",
            EVENT - 1,
            None,
            Some((EVENT - 2, Some(EVENT))),
            false,
        ),
        (
            "lane-closed-after",
            EVENT - 1,
            None,
            Some((EVENT - 2, Some(EVENT + 1))),
            true,
        ),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let ops_path = runtime.root.path().join("ops.jsonl");
        let config = config_with_ops_log(&runtime, Some(&ops_path));
        common::initialize_test_store(&config).unwrap();
        let freeze = install_frozen_command_map(&config);
        let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
        let lane = lane_times.map(|(opened, _)| {
            thala_store::write::open_measurement_lane(
                &store,
                LaneKind::Coverage,
                "fixture",
                None,
                "owner",
                opened,
            )
            .unwrap()
        });
        seed_owner_binding_claim(
            &config,
            &freeze,
            "claim-owner",
            submitted,
            lane.as_ref().map(|lane| lane.lane_id.as_str()),
        );
        if let Some(closed) = closure {
            thala_store::write::close_claim(
                &store,
                &ClaimId::from("claim-owner"),
                &thala_domain::closure::Closure::Reject {
                    reason: NonEmptyString::new("fixture").unwrap(),
                    decided_by: DecisionId::from("fixture-reject"),
                },
                closed as i64,
                0,
            )
            .unwrap();
        }
        if let Some((_, Some(closed))) = lane_times {
            thala_store::write::close_measurement_lane(
                &store,
                &lane.as_ref().unwrap().lane_id,
                closed,
            )
            .unwrap();
        }
        let mut actions = chain_of(&[op_row("op-owner", "restart", &[], None)]);
        actions[0].at_unix_ms = EVENT * 1_000;
        sign_ops_record(&mut actions[0]);
        write_ops_log(&ops_path, &actions);
        let mut args = classify_args("op-owner", None, None);
        args.extend(["--claim", "claim-owner"]);
        let output = common::cli::run(&runtime, &config, &args).unwrap();
        assert_eq!(
            output.status.code(),
            Some(if accepted { 0 } else { 3 }),
            "{case}: {}",
            stderr_text(&output)
        );
        assert_eq!(
            count_for_op(&store, "op-owner"),
            i64::from(accepted),
            "{case}"
        );
        if !accepted {
            assert!(
                stderr_text(&output).contains("active"),
                "{case}: {}",
                stderr_text(&output)
            );
        }
    }
}

/// F-AUD8：單一 op 不可用重複 --claim 或覆寫 hook claim 分攤、轉移歸屬。
#[test]
fn m5_aud8_owner_claim_refuses_duplicates_and_hook_claim_override() {
    let runtime = common::TestRuntime::new().unwrap();
    let ops_path = runtime.root.path().join("ops.jsonl");
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    common::initialize_test_store(&config).unwrap();
    let freeze = install_frozen_command_map(&config);
    for claim in ["claim-owner", "claim-other"] {
        seed_owner_binding_claim(&config, &freeze, claim, 1_700_000_000, None);
    }
    write_ops_log(
        &ops_path,
        &chain_of(&[op_row("op-owner", "restart", &[], Some("claim-owner"))]),
    );
    for (extra, code) in [
        (vec!["--claim", "claim-owner", "--claim", "claim-other"], 2),
        (vec!["--claim", "claim-owner", "--claim", "claim-owner"], 2),
        (vec!["--claim", "claim-other"], 3),
        (vec!["--claim", "claim-missing"], 3),
    ] {
        let mut args = classify_args("op-owner", None, None);
        args.extend(extra);
        let output = common::cli::run(&runtime, &config, &args).unwrap();
        assert_eq!(output.status.code(), Some(code), "{}", stderr_text(&output));
        assert!(stderr_text(&output).contains("claim"));
        assert_eq!(count_rows(&config, "SELECT count(*) FROM interventions"), 0);
    }
}

/// F-AUD8：無歸屬、未知 claim、非凍結 claim、無 active 凍結皆拒絕；BreakGlass 不能替代歸屬。
#[test]
fn m5_aud8_owner_claim_refuses_missing_or_non_cohort_claim() {
    let runtime = common::TestRuntime::new().unwrap();
    let ops_path = runtime.root.path().join("ops.jsonl");
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    seed_claim(&runtime, &config, "claim-legacy");
    let freeze = install_frozen_command_map(&config);
    seed_owner_binding_claim(&config, &freeze, "claim-owner", 1_700_000_000, None);
    write_ops_log(
        &ops_path,
        &chain_of(&[op_row("op-unbound", "restart", &[], None)]),
    );
    for (claim, kind, message) in [
        (None, "manual_retry", "--claim"),
        (Some("claim-missing"), "manual_retry", "active"),
        (Some("claim-legacy"), "manual_retry", "active"),
        (Some("claim-owner"), "break_glass", "REFUSED"),
    ] {
        let mut args = classify_args("op-unbound", Some(kind), None);
        if let Some(claim) = claim {
            args.extend(["--claim", claim]);
        }
        let output = common::cli::run(&runtime, &config, &args).unwrap();
        assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
        assert!(
            stderr_text(&output).contains(message),
            "{}",
            stderr_text(&output)
        );
        assert_eq!(count_rows(&config, "SELECT count(*) FROM interventions"), 0);
    }
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    thala_store::write::supersede_measurement_freeze(&store, "fixture").unwrap();
    let mut args = classify_args("op-unbound", Some("manual_retry"), None);
    args.extend(["--claim", "claim-owner"]);
    let output = common::cli::run(&runtime, &config, &args).unwrap();
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert!(
        stderr_text(&output).contains("active"),
        "{}",
        stderr_text(&output)
    );
    assert_eq!(count_for_op(&store, "op-unbound"), 0);
}

fn classified_op_ids(connection: &Connection) -> BTreeSet<String> {
    let mut statement = connection
        .prepare("SELECT op_id FROM interventions WHERE op_id IS NOT NULL")
        .expect("prepare classified op ids");
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query classified op ids")
        .collect::<Result<_, _>>()
        .expect("collect classified op ids")
}

/// 以 op_id 取得已寫入的分類列：(kind, source, signoff, decision_id)。
fn classified_row(
    connection: &Connection,
    op_id: &str,
) -> Option<(String, String, Option<String>, Option<String>)> {
    connection
        .query_row(
            "SELECT kind, source, signoff, decision_id FROM interventions WHERE op_id = ?1",
            params![op_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .expect("query classified row")
}

fn count_for_op(connection: &Connection, op_id: &str) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM interventions WHERE op_id = ?1",
            params![op_id],
            |row| row.get(0),
        )
        .expect("count classified rows")
}

/// 直接建立綁 op_id 的 decision（與 store 的 `decision_clock.op_id` 同形）；不改行程環境變數，避免與其他測試競態。
fn insert_fixture_decision(connection: &Connection, decision: &str, claim: &str, op_id: &str) {
    let kind = DecisionKind::BlockedResolved {
        reason_resolved: "fixture".to_owned(),
    };
    let content = serde_json::to_string(&kind).expect("serialize decision kind");
    connection
        .execute(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq)
             VALUES (?1, ?2, 'blocked_resolved', ?3, 1)",
            params![decision, claim, content],
        )
        .expect("insert fixture decision");
    connection
        .execute(
            "INSERT INTO decision_clock(decision_id, decided_unix, op_id) VALUES (?1, 1700000000, ?2)",
            params![decision, op_id],
        )
        .expect("insert fixture decision clock");
}

#[test]
fn m5_aud8_classification_restricted_to_frozen_command_map() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let base = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&base).unwrap();
    let freeze = install_frozen_command_map(&base);
    seed_owner_binding_claim(&base, &freeze, "claim-aud8", FREEZE_INSTALLED_UNIX, None);

    let dir = tempfile::tempdir().expect("temp dir");
    let ops_path = dir.path().join("ops.jsonl");
    let chain = chain_of(&[
        op_row("op-cancel", "exec cancel", &[], Some("claim-aud8")),
        op_row("op-unlisted", "exec mystery", &[], Some("claim-aud8")),
        op_row("op-submit", "exec submit", &[], Some("claim-aud8")),
    ]);
    write_ops_log(&ops_path, &chain);
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    let state = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let map = frozen_command_map();

    // 映射只有 exec cancel 的候選；未列命令的候選＝全部介入種類（§6.4 第 4 點，預設計入）。
    let (verdict, not_counted) =
        audit_ops_file(&ops_path, &BTreeSet::new(), &BTreeMap::new(), &map);
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-cancel".to_owned(), "op-unlisted".to_owned()],
        },
        "未分類的變更動作必須列為 Unclassified，自動不計入的 submit 不列入"
    );
    assert_eq!(not_counted, BTreeSet::from(["op-submit".to_owned()]));

    // 列出：候選種類必須顯示；自動不計入者不列。
    let listing = common::cli::run(&runtime, &config, &["intervene", "unclassified"])
        .expect("run thala intervene unclassified");
    assert_eq!(listing.status.code(), Some(0), "{}", stderr_text(&listing));
    let listing_text = stdout_text(&listing);
    assert!(listing_text.contains("op-cancel"), "{listing_text}");
    assert!(listing_text.contains("op-unlisted"), "{listing_text}");
    assert!(!listing_text.contains("op-submit"), "{listing_text}");
    assert!(listing_text.contains("takeover"), "{listing_text}");
    assert!(listing_text.contains("manual_retry"), "{listing_text}");

    // 未設定 THALA_OPS_LOG → REFUSED（退出 3），不得猜測路徑。
    let no_log = config_with_ops_log(&runtime, None);
    let unset = common::cli::run(&runtime, &no_log, &["intervene", "unclassified"])
        .expect("run thala intervene unclassified");
    assert_eq!(unset.status.code(), Some(3), "{}", stderr_text(&unset));

    // --as 不在候選內（exec cancel 只有 manual_retry／takeover）→ REFUSED，不寫列。
    let outside = common::cli::run(
        &runtime,
        &config,
        &classify_args("op-cancel", Some("submission"), Some("SIG-AUD8-0")),
    )
    .expect("run thala intervene unclassified");
    assert_eq!(outside.status.code(), Some(3), "{}", stderr_text(&outside));
    assert_eq!(count_for_op(&state, "op-cancel"), 0);

    // 映射不唯一（兩個候選）而省略 --as → REFUSED，要求指定。
    let ambiguous = common::cli::run(&runtime, &config, &classify_args("op-cancel", None, None))
        .expect("run thala intervene unclassified");
    assert_eq!(
        ambiguous.status.code(),
        Some(3),
        "{}",
        stderr_text(&ambiguous)
    );
    assert!(
        stderr_text(&ambiguous).contains("--as"),
        "{}",
        stderr_text(&ambiguous)
    );
    assert_eq!(count_for_op(&state, "op-cancel"), 0);

    // 候選內的 K（takeover）被接受：source=classified_from_operator_action、claim 取自 action。
    let accepted = common::cli::run(
        &runtime,
        &config,
        &classify_args("op-cancel", Some("takeover"), None),
    )
    .expect("run thala intervene unclassified");
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "{}",
        stderr_text(&accepted)
    );
    let stored = classified_row(&state, "op-cancel").expect("classified row written");
    assert_eq!(stored.0, "takeover");
    assert_eq!(stored.1, "classified_from_operator_action");
    assert_eq!(stored.2, None, "計入種類不需簽註");
    let claim: Option<String> = state
        .query_row(
            "SELECT claim_id FROM interventions WHERE op_id = 'op-cancel'",
            [],
            |row| row.get(0),
        )
        .expect("claim column");
    assert_eq!(claim.as_deref(), Some("claim-aud8"));

    // 自動不計入（exec submit）不需人工歸類 → REFUSED。
    let auto = common::cli::run(&runtime, &config, &classify_args("op-submit", None, None))
        .expect("run thala intervene unclassified");
    assert_eq!(auto.status.code(), Some(3), "{}", stderr_text(&auto));
    assert_eq!(count_for_op(&state, "op-submit"), 0);

    // 未列命令：省略 --as 有多個候選 → REFUSED。
    let unlisted_default =
        common::cli::run(&runtime, &config, &classify_args("op-unlisted", None, None))
            .expect("run thala intervene unclassified");
    assert_eq!(
        unlisted_default.status.code(),
        Some(3),
        "{}",
        stderr_text(&unlisted_default)
    );
    assert_eq!(count_for_op(&state, "op-unlisted"), 0);

    // 不計入種類（submission）無 --signoff → REFUSED（CLI），且 SQL CHECK 亦擋下直寫。
    let no_signoff = common::cli::run(
        &runtime,
        &config,
        &classify_args("op-unlisted", Some("submission"), None),
    )
    .expect("run thala intervene unclassified");
    assert_eq!(
        no_signoff.status.code(),
        Some(3),
        "{}",
        stderr_text(&no_signoff)
    );
    assert_eq!(count_for_op(&state, "op-unlisted"), 0);
    let mut direct = store_intervention(Some("claim-aud8"), InterventionKind::Submission);
    direct.source = InterventionSourceKind::ClassifiedFromOperatorAction;
    direct.op_id = Some("op-unlisted".to_owned());
    assert!(
        thala_store::write::record_intervention(&state, &direct, None).is_err(),
        "無 signoff 的不計入分類必須被 SQL CHECK 擋下"
    );
    assert_eq!(count_for_op(&state, "op-unlisted"), 0);

    // 同一未列命令：候選內的不計入種類附 owner 簽註 → 接受。
    let signed = common::cli::run(
        &runtime,
        &config,
        &classify_args("op-unlisted", Some("submission"), Some("SIG-AUD8-1")),
    )
    .expect("run thala intervene unclassified");
    assert_eq!(signed.status.code(), Some(0), "{}", stderr_text(&signed));
    let stored = classified_row(&state, "op-unlisted").expect("signed row written");
    assert_eq!(stored.0, "submission");
    assert_eq!(stored.2.as_deref(), Some("SIG-AUD8-1"));

    // 收尾：已分類者不再列為未分類；自動不計入的 submit 仍不計入；未分類清單為空。
    let classified = classified_op_ids(&state);
    let (verdict, not_counted) = audit_ops_file(&ops_path, &classified, &BTreeMap::new(), &map);
    assert_eq!(verdict, OperatorAuditVerdict::Clean);
    assert_eq!(not_counted, BTreeSet::from(["op-submit".to_owned()]));
}

#[test]
fn m5_aud8_classification_requires_reason_before_ops_import() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let missing_log = runtime.root.path().join("missing-ops.jsonl");
    // 用法錯誤不依賴 ops 匯入路徑是否已設定或可讀。
    for path in [None, Some(missing_log.as_path())] {
        let config = config_with_ops_log(&runtime, path);
        for reason in [None, Some(""), Some(" \t ")] {
            let mut args = vec!["intervene", "unclassified", "--classify", "op-reason"];
            if let Some(reason) = reason {
                args.extend(["--reason", reason]);
            }
            let output = common::cli::run(&runtime, &config, &args).expect("run classification");
            assert_eq!(
                output.status.code(),
                Some(2),
                "path={path:?}, reason={reason:?}: {}",
                stderr_text(&output)
            );
            assert!(stderr_text(&output).contains("--reason"));
            assert_eq!(count_rows(&config, "SELECT count(*) FROM interventions"), 0);
        }
    }
    assert!(!missing_log.exists(), "ops 匯入不得建立或寫入來源檔");
}

#[test]
fn m5_int9_malfunction_decision_must_belong_to_action_claim() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let ops_path = runtime.root.path().join("ops.jsonl");
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    seed_claim(&runtime, &config, "claim-int9-action");
    let input = common::cli::write_submit(&runtime, "claim-int9-other", true)
        .expect("write other claim input");
    let mut other: thala_domain::projection::SubmitRecord =
        serde_json::from_slice(&fs::read(&input).expect("read other claim input"))
            .expect("parse other claim input");
    other.spec.id = thala_domain::ids::SpecId::from("spec-int9-other");
    fs::write(
        &input,
        serde_json::to_vec(&other).expect("serialize other claim"),
    )
    .expect("write distinct spec");
    let submitted = common::cli::run(
        &runtime,
        &config,
        &["submit", "--file", input.to_str().expect("UTF-8 temp path")],
    )
    .expect("submit other claim");
    assert!(submitted.status.success(), "{}", stderr_text(&submitted));
    install_frozen_command_map(&config);
    let chain = chain_of(&[op_row(
        "op-int9-foreign-decision",
        "exec decide",
        &[],
        Some("claim-int9-action"),
    )]);
    write_ops_log(&ops_path, &chain);
    let before = fs::read(&ops_path).expect("read ops before classification");
    let state = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    insert_fixture_decision(
        &state,
        "dec-int9-other",
        "claim-int9-other",
        "op-int9-foreign-decision",
    );

    let output = common::cli::run(
        &runtime,
        &config,
        &classify_args(
            "op-int9-foreign-decision",
            Some("malfunction_decision"),
            None,
        ),
    )
    .expect("run classification");
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert_eq!(count_for_op(&state, "op-int9-foreign-decision"), 0);
    assert_eq!(
        fs::read(&ops_path).expect("read ops after classification"),
        before
    );
    let (verdict, _) = audit_ops_file(
        &ops_path,
        &classified_op_ids(&state),
        &BTreeMap::new(),
        &frozen_command_map(),
    );
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-int9-foreign-decision".to_owned()],
        },
        "其他 claim 的 decision 不得解除此動作的未分類狀態"
    );
}

#[test]
fn m5_int9_gray_zone_table_classification() {
    /// 人工歸類的路徑：Classify＝CLI 寫入預期種類；BreakGlass＝只接受 `--as break_glass` 且須帶
    /// `--occurred`／`--action`，綁定該動作自己的 op_id；
    /// DefaultCounted＝映射不唯一、預設計入：未指定 --as 或不計入種類無簽註皆 REFUSED。
    #[derive(Clone, Copy)]
    enum GrayOutcome {
        Classify,
        BreakGlass,
        DefaultCounted,
    }
    struct GrayRow {
        scenario: &'static str,
        op_id: &'static str,
        command: &'static str,
        flags: &'static [&'static str],
        claim: &'static str,
        expected: InterventionKind,
        outcome: GrayOutcome,
    }
    // §6.3 灰區表逐列。DefaultCounted 列的 expected 為「主 agent 若要歸為不計入」的種類（需 owner 簽註）。
    const GRAY_ZONE_ROWS: [GrayRow; 10] = [
        GrayRow {
            scenario: "blocked 後回答 spec 本來要問的問題",
            op_id: "op-int9-spec",
            command: "exec decide",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::SpecQuestionAnswer,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "憑證修復、sync-creds、補 token",
            op_id: "op-int9-creds",
            command: "sync-creds",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::DataSupplement,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "額度耗盡或 provider 限流後手動續跑",
            op_id: "op-int9-resume",
            command: "exec trial envelope resume",
            flags: &["--note"],
            claim: "claim-int9",
            expected: InterventionKind::ManualRetry,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "因 Thala 誤判而多做一次 decide（綁該 decision）",
            op_id: "op-int9-malfunction",
            command: "exec decide",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::MalfunctionDecision,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "P4 JEV 點未 qualified 的重新核准",
            op_id: "op-int9-reapprove",
            command: "exec decide",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::UnqualifiedReapproval,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "手動換 agent／模型（refresh --agents 之外的指定）",
            op_id: "op-int9-switch",
            command: "exec refresh",
            flags: &["--model"],
            claim: "claim-int9",
            expected: InterventionKind::ManualAgentSwitch,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "thala-ctl exec-root 白名單以外的變更（至少 break_glass）",
            op_id: "op-int9-breakglass",
            command: "exec-root fs-edit",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::BreakGlass,
            outcome: GrayOutcome::BreakGlass,
        },
        GrayRow {
            scenario: "release install 做 RC hotfix",
            op_id: "op-int9-hotfix",
            command: "exec release install",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::ManualGitFix,
            outcome: GrayOutcome::Classify,
        },
        GrayRow {
            scenario: "r4：父授權未涵蓋子名稱，Core 提問後主 agent 的回答",
            op_id: "op-int9-childq",
            command: "exec decide",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::SpecQuestionAnswer,
            outcome: GrayOutcome::DefaultCounted,
        },
        GrayRow {
            scenario: "r4：子 claim reject 後父 Blocked 的處置",
            op_id: "op-int9-childrej",
            command: "exec decide",
            flags: &[],
            claim: "claim-int9",
            expected: InterventionKind::SpecQuestionAnswer,
            outcome: GrayOutcome::DefaultCounted,
        },
    ];

    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let base = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&base).unwrap();
    let freeze = install_frozen_command_map(&base);
    seed_owner_binding_claim(&base, &freeze, "claim-int9", FREEZE_INSTALLED_UNIX, None);
    let map = frozen_command_map();

    let mut rows: Vec<OpRow> = GRAY_ZONE_ROWS
        .iter()
        .map(|row| op_row(row.op_id, row.command, row.flags, Some(row.claim)))
        .collect();
    rows.push(op_row(
        "op-int9-final",
        "exec decide",
        &[],
        Some("claim-int9"),
    ));
    rows.push(op_row(
        "op-int9-submit",
        "exec submit",
        &[],
        Some("claim-int9"),
    ));
    rows.push(OpRow {
        purpose: Some("gc_readback".to_owned()),
        ..op_row(
            "op-int9-gc",
            "exec-root m5 gc-readback",
            &[],
            Some("claim-int9"),
        )
    });
    rows.push(OpRow {
        purpose: Some("uid_probe".to_owned()),
        ..op_row(
            "op-int9-uid",
            "exec-root m5 uid-probe",
            &[],
            Some("claim-int9"),
        )
    });
    let chain = chain_of(&rows);
    let dir = tempfile::tempdir().expect("temp dir");
    let ops_path = dir.path().join("ops.jsonl");
    write_ops_log(&ops_path, &chain);
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    let state = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    // MalfunctionDecision 必須綁該動作的 decision（decision_clock.op_id）。
    insert_fixture_decision(
        &state,
        "dec-int9-malfunction",
        "claim-int9",
        "op-int9-malfunction",
    );

    for row in &GRAY_ZONE_ROWS {
        let action = chain
            .iter()
            .find(|action| action.op_id == row.op_id)
            .expect("gray-zone row has an action");
        let candidates = candidate_intervention_kinds(action, &map);
        let counted = counted_intervention_kinds().contains(&row.expected);
        match row.outcome {
            GrayOutcome::Classify => {
                assert!(
                    candidates.contains(&row.expected),
                    "{}：映射候選 {} 不含預期種類",
                    row.scenario,
                    kind_names(&candidates)
                );
                assert_eq!(
                    classify_operator_action(action, &map, None),
                    OperatorActionClassKind::Unclassified,
                    "{}：人工歸類列不得自動不計入",
                    row.scenario
                );
                let as_kind = (candidates.len() > 1).then(|| kind_name(row.expected));
                let signoff = (!counted).then_some("SIG-INT9-OWNER");
                let output = common::cli::run(
                    &runtime,
                    &config,
                    &classify_args(row.op_id, as_kind.as_deref(), signoff),
                )
                .expect("run thala intervene unclassified");
                assert_eq!(
                    output.status.code(),
                    Some(0),
                    "{}：{}",
                    row.scenario,
                    stderr_text(&output)
                );
                let stored = classified_row(&state, row.op_id)
                    .unwrap_or_else(|| panic!("{}：未寫入分類列", row.scenario));
                assert_eq!(stored.0, kind_name(row.expected), "{}", row.scenario);
                assert_eq!(
                    stored.1, "classified_from_operator_action",
                    "{}",
                    row.scenario
                );
                assert_eq!(
                    stored.2.as_deref(),
                    signoff,
                    "{}：不計入須保留簽註",
                    row.scenario
                );
                if row.expected == InterventionKind::MalfunctionDecision {
                    assert_eq!(
                        stored.3.as_deref(),
                        Some("dec-int9-malfunction"),
                        "{}：必須綁該動作的 decision",
                        row.scenario
                    );
                }
            }
            GrayOutcome::BreakGlass => {
                assert!(
                    candidates.contains(&InterventionKind::BreakGlass),
                    "{}：未列命令的候選應含 break_glass",
                    row.scenario
                );
                // 缺 --as（候選不唯一）、缺 --occurred、缺 --action、時刻越界、未知動作皆 REFUSED。
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("clock after epoch")
                    .as_secs();
                let valid_occurred = (now - 3_600).to_string();
                let future_occurred = (now + 3_600).to_string();
                let stale_occurred = (now - 8 * 24 * 3_600).to_string();
                let refused: [(&str, Vec<&str>); 6] = [
                    (
                        "缺 --as",
                        vec![
                            "--occurred",
                            &valid_occurred,
                            "--action",
                            "direct_workspace",
                        ],
                    ),
                    (
                        "缺 --occurred",
                        vec!["--as", "break_glass", "--action", "direct_workspace"],
                    ),
                    (
                        "缺 --action",
                        vec!["--as", "break_glass", "--occurred", &valid_occurred],
                    ),
                    (
                        "occurred 晚於現在",
                        vec![
                            "--as",
                            "break_glass",
                            "--occurred",
                            &future_occurred,
                            "--action",
                            "direct_workspace",
                        ],
                    ),
                    (
                        "occurred 早於七天前",
                        vec![
                            "--as",
                            "break_glass",
                            "--occurred",
                            &stale_occurred,
                            "--action",
                            "direct_workspace",
                        ],
                    ),
                    (
                        "未知動作",
                        vec![
                            "--as",
                            "break_glass",
                            "--occurred",
                            &valid_occurred,
                            "--action",
                            "teleport",
                        ],
                    ),
                ];
                for (label, extra) in refused {
                    let mut args = classify_args(row.op_id, None, None);
                    args.extend(extra);
                    let output = common::cli::run(&runtime, &config, &args)
                        .expect("run thala intervene unclassified");
                    assert_eq!(
                        output.status.code(),
                        Some(3),
                        "{}：{label} 須 REFUSED：{}",
                        row.scenario,
                        stderr_text(&output)
                    );
                    assert_eq!(
                        count_for_op(&state, row.op_id),
                        0,
                        "{}：{label}",
                        row.scenario
                    );
                }
                // --occurred／--action 搭配其他種類是用法錯誤。
                let mut stray = classify_args(row.op_id, Some("manual_retry"), None);
                stray.extend(["--occurred", &valid_occurred]);
                let output = common::cli::run(&runtime, &config, &stray)
                    .expect("run thala intervene unclassified");
                assert_eq!(output.status.code(), Some(2), "{}", stderr_text(&output));
                assert_eq!(count_for_op(&state, row.op_id), 0, "{}", row.scenario);

                // 合法：綁定該動作自己的 op_id，不是 record 命令的 op_id。
                let mut args = classify_args(row.op_id, Some("break_glass"), None);
                args.extend([
                    "--occurred",
                    &valid_occurred,
                    "--action",
                    "direct_workspace",
                    "--action",
                    "manual_git",
                ]);
                let output = common::cli::run(&runtime, &config, &args)
                    .expect("run thala intervene unclassified");
                assert_eq!(
                    output.status.code(),
                    Some(0),
                    "{}：break_glass 須可綁定 op_id：{}",
                    row.scenario,
                    stderr_text(&output)
                );
                assert!(
                    stdout_text(&output).contains("--intervention"),
                    "須提示 follow-up"
                );
                let stored = classified_row(&state, row.op_id)
                    .unwrap_or_else(|| panic!("{}：未寫入分類列", row.scenario));
                assert_eq!(stored.0, "break_glass", "{}", row.scenario);
                assert_eq!(
                    stored.1, "classified_from_operator_action",
                    "{}",
                    row.scenario
                );
                assert_eq!(count_for_op(&state, row.op_id), 1, "{}", row.scenario);
                let (claim, actions, occurred): (Option<String>, String, i64) = state
                    .query_row(
                        "SELECT claim_id, actions_json, occurred_unix FROM interventions WHERE op_id = ?1",
                        params![row.op_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .expect("query break_glass row");
                assert_eq!(claim.as_deref(), Some(row.claim), "{}", row.scenario);
                assert_eq!(
                    actions, r#"["direct_workspace","manual_git"]"#,
                    "{}",
                    row.scenario
                );
                assert_eq!(occurred.to_string(), valid_occurred, "{}", row.scenario);
                // 已綁定即不得再歸類（避免重複計數）。
                let again = common::cli::run(&runtime, &config, &args)
                    .expect("run thala intervene unclassified");
                assert_eq!(again.status.code(), Some(3), "{}", stderr_text(&again));
                assert_eq!(count_for_op(&state, row.op_id), 1, "{}", row.scenario);
            }
            GrayOutcome::DefaultCounted => {
                assert!(
                    candidates.contains(&row.expected)
                        && candidates
                            .iter()
                            .any(|kind| counted_intervention_kinds().contains(kind)),
                    "{}：映射不唯一時候選須同時含計入與不計入",
                    row.scenario
                );
                let no_as =
                    common::cli::run(&runtime, &config, &classify_args(row.op_id, None, None))
                        .expect("run thala intervene unclassified");
                assert_eq!(no_as.status.code(), Some(3), "{}", row.scenario);
                let unsigned = common::cli::run(
                    &runtime,
                    &config,
                    &classify_args(row.op_id, Some(&kind_name(row.expected)), None),
                )
                .expect("run thala intervene unclassified");
                assert_eq!(
                    unsigned.status.code(),
                    Some(3),
                    "{}：不計入種類無簽註須 REFUSED：{}",
                    row.scenario,
                    stderr_text(&unsigned)
                );
                assert_eq!(count_for_op(&state, row.op_id), 0, "{}", row.scenario);
            }
        }
    }

    // 自動不計入（§6.4 第 4 點）：最終核准（op_id 對到 final_approval）、submit、固定 declared_purpose。
    let final_approval = DecisionKind::FinalApproval(FinalApproval {
        work_diff: WorkDiffId::from("diff-int9"),
        spec_version: 1,
        source_candidate: CandidateId::from("candidate-int9"),
        ship_candidate_id: None,
    });
    let auto_cases: [(&str, &str, Option<DecisionKind>); 4] = [
        ("最終核准", "op-int9-final", Some(final_approval.clone())),
        ("提交 claim", "op-int9-submit", None),
        ("exec-root m5 gc-readback", "op-int9-gc", None),
        ("exec-root m5 uid-probe", "op-int9-uid", None),
    ];
    for (scenario, op_id, decision) in auto_cases {
        let action = chain
            .iter()
            .find(|action| action.op_id == op_id)
            .expect("auto row has an action");
        assert_eq!(
            classify_operator_action(action, &map, decision),
            OperatorActionClassKind::NotCounted,
            "{scenario}：應自動不計入"
        );
    }

    // 收尾：break_glass 列已綁定 op_id 而不再未分類；未分類清單恰為 DefaultCounted 列，CLI 列出的內容與之一致。
    let classified = classified_op_ids(&state);
    let decision_kinds = BTreeMap::from([("op-int9-final".to_owned(), final_approval)]);
    let (verdict, not_counted) = audit_ops_file(&ops_path, &classified, &decision_kinds, &map);
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-int9-childq".to_owned(), "op-int9-childrej".to_owned(),],
        }
    );
    assert_eq!(
        not_counted,
        BTreeSet::from([
            "op-int9-final".to_owned(),
            "op-int9-submit".to_owned(),
            "op-int9-gc".to_owned(),
            "op-int9-uid".to_owned(),
        ])
    );
    let listing = common::cli::run(&runtime, &config, &["intervene", "unclassified"])
        .expect("run thala intervene unclassified");
    assert_eq!(listing.status.code(), Some(0), "{}", stderr_text(&listing));
    let listing_text = stdout_text(&listing);
    for op_id in ["op-int9-childq", "op-int9-childrej"] {
        assert!(listing_text.contains(op_id), "{listing_text}");
    }
    assert!(
        !listing_text.contains("op-int9-breakglass"),
        "{listing_text}"
    );
    assert!(!listing_text.contains("op-int9-spec"), "{listing_text}");
}

#[test]
fn m5_int9_unclassified_break_glass_claimless_and_candidate_bound() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let dir = tempfile::tempdir().expect("temp dir");
    let ops_path = dir.path().join("ops.jsonl");
    let config = config_with_ops_log(&runtime, Some(&ops_path));
    common::initialize_test_store(&config).unwrap();
    install_frozen_command_map(&config);
    let chain = chain_of(&[
        op_row("op-int9-bg-claimless", "exec-root fs-edit", &[], None),
        // 映射為 {ManualRetry, Takeover} 的命令：候選不含 break_glass。
        op_row("op-int9-bg-mapped", "exec cancel", &[], None),
    ]);
    write_ops_log(&ops_path, &chain);
    let state = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs();
    let occurred = (now - 600).to_string();
    let bg_args = |op: &'static str| {
        let mut args = classify_args(op, Some("break_glass"), None);
        args.extend(["--occurred", "PLACEHOLDER", "--action", "direct_db"]);
        let slot = args
            .iter()
            .position(|value| *value == "PLACEHOLDER")
            .unwrap();
        (args, slot)
    };

    // 候選外：映射命令不含 break_glass → REFUSED，沒有任何列。
    let (mut args, slot) = bg_args("op-int9-bg-mapped");
    args[slot] = &occurred;
    let output = common::cli::run(&runtime, &config, &args).expect("run classification");
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert_eq!(count_for_op(&state, "op-int9-bg-mapped"), 0);

    // 無 claim 的動作：break_glass 允許 claim=None，綁定自己的 op_id。
    let (mut args, slot) = bg_args("op-int9-bg-claimless");
    args[slot] = &occurred;
    let output = common::cli::run(&runtime, &config, &args).expect("run classification");
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let (claim, kind): (Option<String>, String) = state
        .query_row(
            "SELECT claim_id, kind FROM interventions WHERE op_id = 'op-int9-bg-claimless'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("query claimless break_glass");
    assert_eq!((claim, kind.as_str()), (None, "break_glass"));

    // 非 break_glass 的無 claim 動作仍須 --claim（不因本變更放寬）。
    let output = common::cli::run(
        &runtime,
        &config,
        &classify_args("op-int9-bg-mapped", Some("manual_retry"), None),
    )
    .expect("run classification");
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert_eq!(count_for_op(&state, "op-int9-bg-mapped"), 0);

    // 只剩映射命令那筆仍未分類；break_glass 那筆已解除。
    let (verdict, _) = audit_ops_file(
        &ops_path,
        &classified_op_ids(&state),
        &BTreeMap::new(),
        &frozen_command_map(),
    );
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-int9-bg-mapped".to_owned()],
        }
    );
}

// ---- WP5-9：F-OPS1 ops 鏈簽收（`thala ops receipt`）與簽收比對（§6.4 第 6 點、§4.14）----

#[test]
fn m5_ops1_payload_rewrite_with_original_receipt_is_rejected() {
    let runtime = common::TestRuntime::new().unwrap();
    let path = runtime.root.path().join("ops.jsonl");
    let config = config_with_ops_log(&runtime, Some(&path));
    let state = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let mut chain = ops_chain(&[("1700000000000-0", "exec cancel", true, None)]);
    thala_store::write::record_ops_chain_receipt(
        &state,
        &chain[0].op_id,
        &chain[0].hash,
        1_700_000_000,
    )
    .unwrap();
    let receipts = thala_store::facts::load_ops_chain_receipts(&state).unwrap();
    assert!(receipt_verdicts(&chain, &receipts).is_empty());

    chain[0].mutating = false;
    assert_eq!(
        receipt_verdicts(&chain, &receipts),
        vec![WitnessVerdict::OpsReceiptMismatch {
            op_id: chain[0].op_id.clone(),
        }],
        "保留 op_id/hash/prev_hash 不能使竄改的已簽收 payload 通過"
    );
    write_ops_log(&path, &chain);
    let before = fs::read(&path).unwrap();
    let output = common::cli::run(&runtime, &config, &["intervene", "unclassified"]).unwrap();
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
    assert!(stderr_text(&output).contains("REFUSED"));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        thala_store::facts::load_ops_chain_receipts(&state).unwrap(),
        receipts
    );
    assert!(thala_store::facts::load_interventions(&state)
        .unwrap()
        .is_empty());
}

#[test]
fn m5_ops1_chain_receipt_detects_rewrite_before_receipt() {
    // 半邊：待 WP5-11 補齊容器停機期間的 hook 補簽部分
    let runtime = common::TestRuntime::new().expect("test runtime");
    let config = common::cli::config(&runtime).expect("cli config");
    let state =
        thala_store::connection::open_path(common::cli::state_db(&config)).expect("open state db");

    let specs = &[
        ("1700000000000-1", "exec submit", true, None),
        ("1700000000000-2", "exec decide", true, None),
        ("1700000000000-3", "exec cancel", true, None),
        ("1700000000000-4", "exec refresh", true, None),
        ("1700000000000-5", "exec decide", true, None),
    ];
    let original_chain = ops_chain(specs);
    assert_eq!(original_chain.len(), 5);

    // 1. 輸入驗證：格式必須為 <unix_ms>-<seq>；head 必須為 64 位元 hex
    let bad_op = common::cli::run(
        &runtime,
        &config,
        &[
            "ops",
            "receipt",
            "--op",
            "invalid-op-id",
            "--head",
            &original_chain[0].hash,
        ],
    )
    .expect("run ops receipt with bad op");
    assert_eq!(
        bad_op.status.code(),
        Some(2),
        "格式不符應為退出碼 2：stderr={}",
        stderr_text(&bad_op)
    );

    let bad_head = common::cli::run(
        &runtime,
        &config,
        &[
            "ops",
            "receipt",
            "--op",
            "1700000000000-1",
            "--head",
            "not-a-valid-sha256-hash",
        ],
    )
    .expect("run ops receipt with bad head");
    assert_eq!(
        bad_head.status.code(),
        Some(2),
        "head 格式不符應為退出碼 2：stderr={}",
        stderr_text(&bad_head)
    );

    // 2. 依序簽收前 3 行
    for row in &original_chain[..3] {
        let output = common::cli::run(
            &runtime,
            &config,
            &["ops", "receipt", "--op", &row.op_id, "--head", &row.hash],
        )
        .expect("run ops receipt");
        assert_eq!(
            output.status.code(),
            Some(0),
            "簽收應成功：op_id={} stderr={}",
            row.op_id,
            stderr_text(&output)
        );
        assert!(stdout_text(&output).contains(&row.op_id));
    }

    // 3. 冪等簽收：op_id 已簽收且 head 相同 → 成功
    let idempotent = common::cli::run(
        &runtime,
        &config,
        &[
            "ops",
            "receipt",
            "--op",
            &original_chain[2].op_id,
            "--head",
            &original_chain[2].hash,
        ],
    )
    .expect("run idempotent ops receipt");
    assert_eq!(
        idempotent.status.code(),
        Some(0),
        "冪等簽收應成功：stderr={}",
        stderr_text(&idempotent)
    );

    // 4. head 不符拒絕：op_id 已簽收但 head 不同 → REFUSED（退出碼 3）
    let fake_head = "1111111111111111111111111111111111111111111111111111111111111111";
    let refused = common::cli::run(
        &runtime,
        &config,
        &[
            "ops",
            "receipt",
            "--op",
            &original_chain[2].op_id,
            "--head",
            fake_head,
        ],
    )
    .expect("run conflicting ops receipt");
    assert_eq!(
        refused.status.code(),
        Some(3),
        "head 不符應為 REFUSED（退出碼 3）：stderr={}",
        stderr_text(&refused)
    );
    assert!(
        stderr_text(&refused).contains("REFUSED"),
        "stderr 應包含 REFUSED：{}",
        stderr_text(&refused)
    );

    // 5. 簽收比對：原始鏈無 mismatch
    let stored_receipts =
        thala_store::facts::load_ops_chain_receipts(&state).expect("load receipts");
    assert_eq!(stored_receipts.len(), 3);
    let verdicts = receipt_verdicts(&original_chain, &stored_receipts);
    assert!(
        verdicts.is_empty(),
        "未改寫前應無 OpsReceiptMismatch：{verdicts:?}"
    );

    // 6. 竄改偵測：第 3 行被改寫（例如 command 改為 exec takeover）並重新計算後續鏈頭
    let rewritten_specs = &[
        ("1700000000000-1", "exec submit", true, None),
        ("1700000000000-2", "exec decide", true, None),
        ("1700000000000-3", "exec takeover", true, None), // 改寫
        ("1700000000000-4", "exec refresh", true, None),
        ("1700000000000-5", "exec decide", true, None),
    ];
    let rewritten_chain = ops_chain(rewritten_specs);
    let verdicts = receipt_verdicts(&rewritten_chain, &stored_receipts);
    assert_eq!(
        verdicts,
        vec![WitnessVerdict::OpsReceiptMismatch {
            op_id: "1700000000000-3".to_owned(),
        }],
        "第 3 行改寫後應偵測出 OpsReceiptMismatch"
    );

    // 7. 漏行偵測：若第 3 行在日誌中消失，亦判定 OpsReceiptMismatch
    let missing_row_chain: Vec<_> = original_chain
        .iter()
        .filter(|row| row.op_id != "1700000000000-3")
        .cloned()
        .collect();
    let verdicts = receipt_verdicts(&missing_row_chain, &stored_receipts);
    assert_eq!(
        verdicts,
        vec![WitnessVerdict::OpsReceiptMismatch {
            op_id: "1700000000000-3".to_owned(),
        }],
        "第 3 行消失應判定 OpsReceiptMismatch"
    );
}

/// F-MUT9：m5_mut9_rollup_only_balanced_ranges_without_active_freeze
/// r3（finding 5）：
/// 1. active 凍結期間 doctor compact-audit → REFUSED、直接 INSERT rollup → 觸發器拒；
/// 2. supersede 後：含未成對列、含最大 audit_id、筆數不符、重疊的範圍 → 拒（觸發器與純函式皆拒）；
/// 3. 合格範圍 → 接受、明細刪除、mutation_audit_findings 與沖銷殘差不變；
/// 4. 範圍外列、rollup 本身 → 不可刪改（反例：可刪未成對證據）。
#[test]
fn m5_mut9_rollup_only_balanced_ranges_without_active_freeze() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    // 1. 初始化並建立成對資料
    seed_claim(&runtime, &config, "claim-mut9");

    // 2. 安裝 active 凍結
    install_frozen_command_map(&config);

    // active 凍結期間 doctor compact-audit → REFUSED (退出碼 3)
    let active_output = common::cli::run(
        &runtime,
        &config,
        &["doctor", "compact-audit", "--keep-rows", "0"],
    )
    .expect("run actual thala binary");
    assert!(
        active_output.status.code() == Some(3),
        "active 凍結期間 doctor compact-audit 必須退出 3：stderr={} stdout={}",
        stderr_text(&active_output),
        stdout_text(&active_output)
    );
    assert!(
        stderr_text(&active_output).contains("REFUSED"),
        "active 凍結期間必須輸出 REFUSED：{}",
        stderr_text(&active_output)
    );

    // 直接 INSERT rollup → 觸發器拒 (mutation_audit_rollups_balanced_only)
    let direct = direct_connection(&config);
    assert!(
        direct
            .execute(
                "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix, recorded_seq)
                 VALUES (1, 2, 2, '{}', ?1, 1, 1)",
                ["0".repeat(64)],
            )
            .is_err(),
        "active 凍結期間直連 INSERT rollup 必須被觸發器拒絕"
    );

    // 3. 凍結 supersede
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open store read-write");
    thala_store::write::supersede_measurement_freeze(&store, "trial finished for test")
        .expect("supersede freeze");

    // 4. 構造資料：[成對列 1..=paired_end] + [未成對列 unpaired_id] + [成對列 latest_id]
    store
        .execute(
            "UPDATE claims SET issue_ref = 'paired-end' WHERE claim_id = 'claim-mut9'",
            [],
        )
        .expect("store update claims");
    let paired_end = count_on(&store, "SELECT max(audit_id) FROM mutation_audit");
    assert!(paired_end >= 2, "預期已有成對列");

    // 直連 UPDATE 一列 claims 造成未成對列
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'unpaired-m9' WHERE claim_id = 'claim-mut9'",
            [],
        )
        .expect("direct update claims");
    let unpaired_id = count_on(&store, "SELECT max(audit_id) FROM mutation_audit");
    assert_eq!(unpaired_id, paired_end + 1);

    // store 連線再寫一列成對列（使得未成對列後面還有更新的列）
    store
        .execute(
            "UPDATE claims SET issue_ref = 'paired-again' WHERE claim_id = 'claim-mut9'",
            [],
        )
        .expect("store update claims");
    let latest_id = count_on(&store, "SELECT max(audit_id) FROM mutation_audit");
    assert!(latest_id > unpaired_id);

    // 記錄目前的 verdict 與殘差
    let verdicts_before = witness_scan_once(&store, now_unix()).expect("witness scan");
    let unattested_before = unattested_cells(&verdicts_before);
    assert_eq!(unattested_before.len(), 1, "應恰好一筆未成對");

    // 5. supersede 後不合格範圍驗證：
    // (a) 含未成對列 → 觸發器拒
    assert!(
        direct
            .execute(
                "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix, recorded_seq)
                 VALUES (1, ?1, ?1, '{}', ?2, 1, 100)",
                params![unpaired_id, "0".repeat(64)],
            )
            .is_err(),
        "含未成對列的 rollup 必須被觸發器拒絕"
    );

    // (b) 含最大 audit_id → 觸發器拒
    assert!(
        direct
            .execute(
                "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix, recorded_seq)
                 VALUES (1, ?1, ?1, '{}', ?2, 1, 101)",
                params![latest_id, "0".repeat(64)],
            )
            .is_err(),
        "含最大 audit_id 的 rollup 必須被觸發器拒絕"
    );

    // (c) 筆數不符 → 觸發器拒
    assert!(
        direct
            .execute(
                "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix, recorded_seq)
                 VALUES (1, ?1, 99999, '{}', ?2, 1, 102)",
                params![paired_end, "0".repeat(64)],
            )
            .is_err(),
        "筆數不符的 rollup 必須被觸發器拒絕"
    );

    // (d) 純函式 rollup_range_eligible 驗證
    let dummy_paired_rows = vec![
        MutationAuditRecord {
            audit_id: 1,
            table: "claims".into(),
            row_id: 1,
            op: MutationOpKind::Update,
            kind: MutationAuditKind::Attested,
            facts_seq_hint: None,
        },
        MutationAuditRecord {
            audit_id: 2,
            table: "claims".into(),
            row_id: 1,
            op: MutationOpKind::Update,
            kind: MutationAuditKind::Observed,
            facts_seq_hint: None,
        },
        MutationAuditRecord {
            audit_id: 3,
            table: "claims".into(),
            row_id: 2,
            op: MutationOpKind::Update,
            kind: MutationAuditKind::Observed,
            facts_seq_hint: None,
        },
    ];
    assert!(
        !rollup_range_eligible(&dummy_paired_rows, 1, 3, 10, false),
        "含未成對列應不合格"
    );
    assert!(
        !rollup_range_eligible(&dummy_paired_rows, 1, 2, 2, false),
        "last >= max 應不合格"
    );
    assert!(
        !rollup_range_eligible(&dummy_paired_rows, 1, 2, 10, true),
        "freeze_active 應不合格"
    );
    assert!(
        rollup_range_eligible(&dummy_paired_rows, 1, 2, 10, false),
        "成對範圍應合格"
    );

    // 6. 合格範圍執行 compact-audit
    let compacted = common::cli::run(
        &runtime,
        &config,
        &["doctor", "compact-audit", "--keep-rows", "0"],
    )
    .expect("run actual thala binary");
    assert_eq!(
        compacted.status.code(),
        Some(0),
        "supersede 後 doctor compact-audit 必須成功：stderr={}",
        stderr_text(&compacted)
    );
    let output = stdout_text(&compacted);
    assert!(
        output.contains(&format!("{paired_end}")),
        "輸出應包含彙總終點 {paired_end}：{output}"
    );

    // 7. 明細刪除驗證：已彙總範圍明細刪除，未成對列保留
    assert_eq!(
        count_on(
            &store,
            &format!("SELECT count(*) FROM mutation_audit WHERE audit_id <= {paired_end}")
        ),
        0,
        "合格範圍內已彙總的明細列必須被刪除"
    );
    assert_eq!(
        count_on(
            &store,
            &format!("SELECT count(*) FROM mutation_audit WHERE audit_id = {unpaired_id}")
        ),
        1,
        "未成對列永不刪除"
    );

    // 8. mutation_audit 判定與沖銷殘差不變
    let verdicts_after = witness_scan_once(&store, now_unix()).expect("witness scan");
    let unattested_after = unattested_cells(&verdicts_after);
    assert_eq!(
        unattested_before, unattested_after,
        "未成對列判定殘差在壓縮後必須不變"
    );

    // 9. 範圍外列與 rollup 本身不可刪改
    // (a) 不可刪除 rollup
    assert!(
        direct
            .execute("DELETE FROM mutation_audit_rollups", [])
            .is_err(),
        "mutation_audit_rollups 必須不可 DELETE"
    );
    // (b) 不可 UPDATE rollup
    assert!(
        direct
            .execute("UPDATE mutation_audit_rollups SET row_count = 0", [])
            .is_err(),
        "mutation_audit_rollups 必須不可 UPDATE"
    );
    // (c) 不可刪除未成對列（未彙總列守衛）
    assert!(
        direct
            .execute(
                &format!("DELETE FROM mutation_audit WHERE audit_id = {unpaired_id}"),
                [],
            )
            .is_err(),
        "未彙總的 mutation_audit 列必須不可被直接刪除"
    );

    // (d) 重疊範圍驗證：再次 INSERT 重疊範圍被拒
    assert!(
        direct
            .execute(
                "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix, recorded_seq)
                 VALUES (1, ?1, ?1, '{}', ?2, 1, 200)",
                params![paired_end, "0".repeat(64)],
            )
            .is_err(),
        "與既有 rollup 重疊的範圍必須被拒絕"
    );

    // (e) 再次執行 compact-audit：無合格範圍輸出 none
    let output_none =
        doctor_compact::execute_compact_audit(&config, 0).expect("再次 compact-audit");
    assert_eq!(output_none, "none", "無合格範圍時必須輸出 none");
}

// ---- r41（整包審查 #1）：沒有 claim 的營運動作稽核窗（§6.4 第 5 點；§14.3e 裁決 (b)(c)）----

/// 稽核窗前一秒、窗後一段的事件時刻（毫秒）；凍結 installed_unix 為 `FREEZE_INSTALLED_UNIX`。
#[cfg(unix)]
const WINDOW_BEFORE_MS: u64 = (FREEZE_INSTALLED_UNIX - 1) * 1_000;
#[cfg(unix)]
const WINDOW_AFTER_MS: u64 = (FREEZE_INSTALLED_UNIX + 100) * 1_000;

#[cfg(unix)]
fn op_row_at(op_id: &str, command: &str, claim: Option<&str>, at_unix_ms: u64) -> OpRow {
    OpRow {
        at_unix_ms,
        ..op_row(op_id, command, &[], claim)
    }
}

/// 整條 ops 鏈的 JSONL 文字（與 hook 寫入 ops.jsonl 的格式相同）。
#[cfg(unix)]
fn listing_input(rows: &[OpRow]) -> String {
    chain_of(rows)
        .iter()
        .map(|record| format!("{}\n", serde_json::to_string(record).unwrap()))
        .collect()
}

/// 以 stdin 交付整條 ops 鏈並執行 `intervene unclassified`（與 hook 交付路徑相同）。
#[cfg(unix)]
fn list_unclassified_with_stdin(
    runtime: &common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    rows: &[OpRow],
) -> (Output, String) {
    let output = classify_with_stdin(
        runtime,
        config,
        &["intervene", "unclassified"],
        listing_input(rows).as_bytes(),
    );
    let listing = stdout_text(&output);
    (output, listing)
}

/// 列出輸出中含 `op_id` 的行（未分類清單或 idle 清單的各一行）。
#[cfg(unix)]
fn lines_mentioning<'a>(listing: &'a str, op_id: &str) -> Vec<&'a str> {
    listing
        .lines()
        .filter(|line| line.starts_with(&format!("{op_id}\t")))
        .collect()
}

/// 凍結前（T0 的 up／sync-creds／build）不得擋定稿：窗前的行不需分類。
#[cfg(unix)]
#[test]
fn m5_aud2_pre_freeze_ops_do_not_block_finalize() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&config).unwrap();
    let freeze = install_frozen_command_map(&config);
    let rows = [
        op_row_at("op-pre-up", "up", None, WINDOW_BEFORE_MS),
        op_row_at("op-pre-sync", "sync-creds", None, WINDOW_BEFORE_MS + 100),
        op_row_at("op-pre-build", "build", None, WINDOW_BEFORE_MS + 200),
    ];

    let (output, listing) = list_unclassified_with_stdin(&runtime, &config, &rows);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(listing.contains("未分類的營運動作：無"), "{listing}");
    assert!(
        !listing.contains("op-pre-"),
        "窗前的行不得出現在清單：{listing}"
    );

    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(&path, &chain_of(&rows));
    let (verdict, _) = audit_ops_log(&path, &store, &BTreeSet::new(), &freeze.command_map)
        .expect("audit with store");
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Clean,
        "凍結前的行不得使定稿卡住"
    );
}

/// 凍結後、無未結案 active claim 的 restart：排除出未分類，並在輸出逐筆列出 op_id 與原因；不得歸類。
#[cfg(unix)]
#[test]
fn m5_aud2_idle_restart_after_freeze_is_excluded_and_listed() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&config).unwrap();
    let freeze = install_frozen_command_map(&config);
    let rows = [op_row_at("op-idle", "restart", None, WINDOW_AFTER_MS)];

    let (output, listing) = list_unclassified_with_stdin(&runtime, &config, &rows);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert!(listing.contains("未分類的營運動作：無"), "{listing}");
    let idle = lines_mentioning(&listing, "op-idle");
    assert_eq!(idle.len(), 1, "idle 必須逐筆列出：{listing}");
    assert!(
        idle[0].contains("reason=idle_no_active_cohort_claim"),
        "{}",
        idle[0]
    );

    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(&path, &chain_of(&rows));
    let (verdict, _) = audit_ops_log(&path, &store, &BTreeSet::new(), &freeze.command_map)
        .expect("audit with store");
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Clean,
        "idle 行不得使定稿卡住"
    );

    let refused = classify_with_stdin(
        &runtime,
        &config,
        &classify_args("op-idle", None, None),
        listing_input(&rows).as_bytes(),
    );
    assert_eq!(refused.status.code(), Some(3), "{}", stderr_text(&refused));
    assert_eq!(count_for_op(&store, "op-idle"), 0);
}

/// 凍結後：有未結案 active claim 時的 restart 仍須分類；映射未列（unmapped）的 build 即使無 claim 也不是 idle。
#[cfg(unix)]
#[test]
fn m5_aud2_active_claim_restart_still_classified_and_unmapped_never_idle() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&config).unwrap();
    let freeze = install_frozen_command_map(&config);
    // claim-live 於 +200 秒才提交：+100 秒時沒有 active claim，+300 秒時有。
    seed_owner_binding_claim(
        &config,
        &freeze,
        "claim-live",
        FREEZE_INSTALLED_UNIX + 200,
        None,
    );
    let rows = [
        op_row_at("op-quiet-restart", "restart", None, WINDOW_AFTER_MS),
        op_row_at("op-quiet-build", "build", None, WINDOW_AFTER_MS),
        op_row_at(
            "op-busy-restart",
            "restart",
            None,
            (FREEZE_INSTALLED_UNIX + 300) * 1_000,
        ),
    ];

    let (output, listing) = list_unclassified_with_stdin(&runtime, &config, &rows);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    assert_eq!(
        lines_mentioning(&listing, "op-busy-restart").len(),
        1,
        "{listing}"
    );
    assert_eq!(
        lines_mentioning(&listing, "op-quiet-build").len(),
        1,
        "{listing}"
    );
    let quiet = lines_mentioning(&listing, "op-quiet-restart");
    assert_eq!(quiet.len(), 1, "{listing}");
    assert!(
        quiet[0].contains("reason=idle_no_active_cohort_claim"),
        "{}",
        quiet[0]
    );
    assert!(
        lines_mentioning(&listing, "op-busy-restart")
            .iter()
            .all(|line| !line.contains("reason=")),
        "有 active claim 的 restart 不得判為 idle"
    );

    let owner = classify_with_stdin(
        &runtime,
        &config,
        &classify_args("op-busy-restart", None, None)
            .into_iter()
            .chain(["--claim", "claim-live"])
            .collect::<Vec<_>>(),
        listing_input(&rows).as_bytes(),
    );
    assert_eq!(owner.status.code(), Some(0), "{}", stderr_text(&owner));
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    assert_eq!(count_for_op(&store, "op-busy-restart"), 1);

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("ops.jsonl");
    write_ops_log(&path, &chain_of(&rows));
    let (verdict, _) = audit_ops_log(
        &path,
        &store,
        &classified_op_ids(&store),
        &freeze.command_map,
    )
    .expect("audit with store");
    assert_eq!(
        verdict,
        OperatorAuditVerdict::Unclassified {
            op_ids: vec!["op-quiet-build".to_owned()],
        },
        "映射未列的 build 不是 idle，仍須分類"
    );
}

/// F-AUD2（r66）：cohort 取提交時的第一版授權；後續合法修訂不改寫同一份 ops 的判定。
/// F10：active 期間移除 freeze 的修訂須被拒絕，不再當成合法歷史寫入。
#[test]
fn m5_aud2_cohort_restart_uses_first_authorization_after_updates() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    let claim = ClaimId::from("claim-original-cohort");
    let freeze = seed_cohort_claim(&config, claim.as_ref());
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let path = runtime.root.path().join("ops.jsonl");
    let row = OpRow {
        at_unix_ms: (COHORT_SUBMITTED_UNIX + 100) * 1_000,
        ..op_row("op-cohort-restart", "restart", &[], None)
    };
    write_ops_log(&path, &chain_of(&[row]));

    let mut authorization = thala_testkit::builders::ClaimFactsBuilder::new(claim.as_ref())
        .build()
        .authorization;
    for (version, measurement_freeze) in [
        (1, Some(freeze.freeze_digest)),
        (2, None),
        (2, Some(freeze.freeze_digest)),
        (3, Some(freeze.freeze_digest)),
    ] {
        if version > 1 {
            authorization.version = version;
            authorization.measurement_freeze = measurement_freeze;
            authorization.allowed_agent_models =
                thala_testkit::builders::ClaimFactsBuilder::new(claim.as_ref())
                    .build()
                    .authorization
                    .allowed_agent_models;
            if version == 2 && measurement_freeze.is_some() {
                authorization.allowed_agent_models.truncate(1);
            }
            let result = thala_store::write::insert_authorization_version(
                &store,
                &claim,
                version,
                &authorization,
            );
            if measurement_freeze.is_none() {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("授權未綁定當前凍結"));
            } else {
                // 以合法的候選收窄／恢復取代解除凍結綁定，保留授權更新的原測試意圖。
                result.expect("append authorization through store API");
            }
        }
        let (verdict, _) =
            audit_ops_log(&path, &store, &BTreeSet::new(), &freeze.command_map).unwrap();
        assert_eq!(
            verdict,
            OperatorAuditVerdict::Unclassified {
                op_ids: vec!["op-cohort-restart".to_owned()],
            },
            "授權 v{version} 不得抹去事件當下已有 cohort claim 的事實"
        );
    }
}

/// F-AUD2（r66 反例）：第一版無 freeze 的 claim，事後補 digest 不得追溯加入 cohort。
/// 退化：改用最新授權版本時，v2 會把 idle restart 誤判為 Unclassified。
#[test]
fn m5_aud2_non_cohort_restart_uses_first_authorization_after_updates() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = config_with_ops_log(&runtime, None);
    common::initialize_test_store(&config).unwrap();
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let claim = ClaimId::from("claim-original-non-cohort");
    let facts = thala_testkit::builders::ClaimFactsBuilder::new(claim.as_ref()).build();
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    let record = SubmitRecord {
        claim: claim.clone(),
        issue: Some("#7".into()),
        repo: "owner/target".into(),
        target_branch: "m5-trial".into(),
        spec: facts.spec,
        authorization: facts.authorization,
        budget: Budget::new(
            BudgetId::from("budget-original-non-cohort"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.clone()),
            Units(100),
        )
        .unwrap(),
        workflow: workflow.kind,
    };
    assert_eq!(record.authorization.measurement_freeze, None);
    // 先建立未綁 freeze 的歷史資料，再安裝注入時間的凍結；提交秒晚於 installed_unix，
    // 使排除原因只剩第一版授權未綁定，而非提交時間、repo、branch、issue 或 lane。
    thala_store::write::submit_claim_m5(
        &store,
        &record,
        &workflow,
        &SubmitPlacementRecord::default(),
        &[],
        COHORT_SUBMITTED_UNIX,
    )
    .unwrap();
    let freeze = frozen_command_map_fixture();
    let refused =
        thala_store::write::install_measurement_freeze(&store, &freeze, FREEZE_INSTALLED_UNIX)
            .unwrap_err();
    assert!(refused.to_string().contains("授權未綁定當前凍結"));
    // F10 安裝拒絕未綁定的 active 授權；先追加 v2，不更動原始 v1 歷史。
    thala_testkit::m5_input::bind_seeded_claims(&store, &freeze);
    install_frozen_command_map(&config);
    let path = runtime.root.path().join("ops.jsonl");
    let row = OpRow {
        at_unix_ms: (COHORT_SUBMITTED_UNIX + 100) * 1_000,
        ..op_row("op-non-cohort-restart", "restart", &[], None)
    };
    write_ops_log(&path, &chain_of(&[row]));

    let mut authorization = record.authorization;
    for version in [2, 3] {
        if version > 2 {
            authorization.version = version;
            authorization.measurement_freeze = Some(freeze.freeze_digest);
            thala_store::write::insert_authorization_version(
                &store,
                &claim,
                version,
                &authorization,
            )
            .expect("append authorization through store API");
        }
        let (verdict, _) =
            audit_ops_log(&path, &store, &BTreeSet::new(), &freeze.command_map).unwrap();
        assert_eq!(
            verdict,
            OperatorAuditVerdict::Clean,
            "授權 v{version} 不得把原本非 cohort 的 claim 追溯納入"
        );
    }
}

/// F-WIT4（審查 #5）：確認只重設偵測鍵所指的表；其他表的竄改仍須留下自己的不符；已沖銷或過時的偵測列被拒。
#[test]
fn m5_wit4_confirm_witness_resets_only_detected_table() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("injected CLI config");
    seed_claim(&runtime, &config, "claim-wit4-scope");
    let store = thala_store::connection::open_path(common::cli::state_db(&config)).unwrap();
    let detected = witness_false_positive(&store);
    // specs 偵測之後，另一張表的基線被竄改（尚未掃描）。
    store
        .execute(
            "UPDATE state_witness SET expected_rows = expected_rows + 1 WHERE table_name = 'decisions'",
            [],
        )
        .unwrap();
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "confirm-witness",
            "--intervention",
            &detected.id,
            "--note",
            "scoped reset",
        ],
    )
    .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let verdicts = thala_store::facts::witness_check(&store).unwrap();
    assert!(
        verdicts
            .iter()
            .any(|verdict| format!("{verdict:?}").contains("decisions")),
        "decisions mismatch must survive: {verdicts:?}"
    );
    assert!(
        !verdicts
            .iter()
            .any(|verdict| format!("{verdict:?}").contains("specs")),
        "specs must be reset: {verdicts:?}"
    );
    // 過時：同一偵測列的數值已不等於當下（specs 已重設），再次確認被拒。
    store
        .execute(
            "UPDATE state_witness SET expected_rows = expected_rows + 5 WHERE table_name = 'specs'",
            [],
        )
        .unwrap();
    let output = common::cli::run(
        &runtime,
        &config,
        &[
            "intervene",
            "confirm-witness",
            "--intervention",
            &detected.id,
            "--note",
            "stale",
        ],
    )
    .unwrap();
    assert_eq!(output.status.code(), Some(3), "{}", stderr_text(&output));
}

// ---- 修正審查 #6b：doctor 由 store facts 推導 witness／稽核項目（§6.6 第 4 點、§6.5、§4.13）----

/// 只讀取 store facts 推導的 doctor 項目（不經 daemon 監控端、不寫列）。
fn store_doctor(config: &thala_daemon::config::DaemonConfig) -> Vec<DoctorEntry> {
    let connection = thala_store::connection::open_read_only(common::cli::state_db(config))
        .expect("open isolated state read-only");
    store_doctor_entries(&connection, None).expect("derive doctor entries from store facts")
}

fn has_doctor_kind(entries: &[DoctorEntry], kind: DoctorKind) -> bool {
    entries.iter().any(|entry| entry.kind == kind)
}

/// 無篡改的 store 不產生任何 witness／稽核 doctor 項目（五種皆不產生的基線）。
#[test]
fn m5_doctor_witness_entries_absent_on_consistent_store() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-doc0");
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    assert!(witness_scan_once(&store, now_unix())
        .expect("witness scan")
        .is_empty());

    let entries = store_doctor(&config);
    assert!(entries.is_empty(), "{entries:?}");
}

/// StateWitnessMismatch：直連 INSERT append-only 列 → 產生；基線時不產生。
#[test]
fn m5_doctor_state_witness_mismatch_entry() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-doc1");
    assert!(!has_doctor_kind(
        &store_doctor(&config),
        DoctorKind::StateWitnessMismatch
    ));

    direct_connection(&config)
        .execute(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq)
             VALUES ('doctor-w1', 1, '{}', 'direct-digest', NULL, 999)",
            [],
        )
        .expect("direct insert");
    let entries = store_doctor(&config);
    let entry = entries
        .iter()
        .find(|entry| entry.kind == DoctorKind::StateWitnessMismatch)
        .unwrap_or_else(|| panic!("{entries:?}"));
    assert!(entry.detail.starts_with("error:"), "{}", entry.detail);
    assert!(entry.detail.contains("specs"), "{}", entry.detail);
}

/// MutationUnattested：直連 UPDATE claims（未經 store API）→ 產生；基線時不產生。
#[test]
fn m5_doctor_mutation_unattested_entry() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-doc2");
    assert!(!has_doctor_kind(
        &store_doctor(&config),
        DoctorKind::MutationUnattested
    ));

    direct_connection(&config)
        .execute(
            "UPDATE claims SET issue_ref = 'direct-doc2' WHERE claim_id = 'claim-doc2'",
            [],
        )
        .expect("direct update claims");
    let entries = store_doctor(&config);
    let entry = entries
        .iter()
        .find(|entry| entry.kind == DoctorKind::MutationUnattested)
        .unwrap_or_else(|| panic!("{entries:?}"));
    assert!(entry.detail.starts_with("error:"), "{}", entry.detail);
    assert!(entry.detail.contains("claims"), "{}", entry.detail);
}

/// TriggerSetDrift：DROP 稽核觸發器 → 產生（missing 方向）；基線時不產生。
#[test]
fn m5_doctor_trigger_set_drift_entry() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-doc3");
    assert!(!has_doctor_kind(
        &store_doctor(&config),
        DoctorKind::TriggerSetDrift
    ));

    direct_connection(&config)
        .execute_batch("DROP TRIGGER jobs_mutation_audit_update;")
        .expect("drop audit trigger");
    let entries = store_doctor(&config);
    let entry = entries
        .iter()
        .find(|entry| entry.kind == DoctorKind::TriggerSetDrift)
        .unwrap_or_else(|| panic!("{entries:?}"));
    assert!(entry.detail.starts_with("error:"), "{}", entry.detail);
    assert!(
        entry.detail.contains("jobs_mutation_audit_update"),
        "{}",
        entry.detail
    );
}

/// OpsReceiptMismatch：已簽收的 op 被改寫 → 產生；未改寫或 ops.jsonl 未明示（None）→ 不產生。
#[test]
fn m5_doctor_ops_receipt_mismatch_entry() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    let state = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let mut chain = ops_chain(&[("1700000000000-1", "exec cancel", true, None)]);
    thala_store::write::record_ops_chain_receipt(
        &state,
        &chain[0].op_id,
        &chain[0].hash,
        1_700_000_000,
    )
    .expect("record ops chain receipt");
    let read = thala_store::connection::open_read_only(common::cli::state_db(&config))
        .expect("open isolated state read-only");

    let intact = store_doctor_entries(&read, Some(&chain)).expect("doctor entries");
    assert!(
        !has_doctor_kind(&intact, DoctorKind::OpsReceiptMismatch),
        "{intact:?}"
    );
    let unchecked = store_doctor_entries(&read, None).expect("doctor entries");
    assert!(
        !has_doctor_kind(&unchecked, DoctorKind::OpsReceiptMismatch),
        "無 ops.jsonl 時不做簽收比對：{unchecked:?}"
    );

    chain[0].mutating = false;
    let rewritten = store_doctor_entries(&read, Some(&chain)).expect("doctor entries");
    let entry = rewritten
        .iter()
        .find(|entry| entry.kind == DoctorKind::OpsReceiptMismatch)
        .unwrap_or_else(|| panic!("{rewritten:?}"));
    assert!(entry.detail.starts_with("error:"), "{}", entry.detail);
    assert!(entry.detail.contains("1700000000000-1"), "{}", entry.detail);
}

/// R60：doctor 的簽收比對限縮在生效凍結稽核窗；窗外簽收不報，窗內照報；無生效凍結時不分窗。
#[test]
fn m5_exit_a02_doctor_receipt_mismatch_limited_to_audit_window() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    common::initialize_test_store(&config).expect("init store");
    let state = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let chain = ops_chain(&[("1700000000000-1", "exec cancel", true, None)]);
    let wrong = "f".repeat(64);
    // 無生效凍結：任何簽收都在窗內。
    thala_store::write::record_ops_chain_receipt(
        &state,
        "outside-op",
        &wrong,
        FREEZE_INSTALLED_UNIX - 10,
    )
    .expect("receipt");
    let read = thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let before = store_doctor_entries(&read, Some(&chain)).expect("doctor entries");
    assert!(
        has_doctor_kind(&before, DoctorKind::OpsReceiptMismatch),
        "{before:?}"
    );
    drop(read);

    install_frozen_command_map(&config);
    thala_store::write::record_ops_chain_receipt(
        &state,
        "inside-op",
        &wrong,
        FREEZE_INSTALLED_UNIX + 10,
    )
    .expect("receipt");
    let read = thala_store::connection::open_read_only(common::cli::state_db(&config)).unwrap();
    let entries = store_doctor_entries(&read, Some(&chain)).expect("doctor entries");
    let details: Vec<_> = entries
        .iter()
        .filter(|entry| entry.kind == DoctorKind::OpsReceiptMismatch)
        .map(|entry| entry.detail.clone())
        .collect();
    assert_eq!(details.len(), 1, "{details:?}");
    assert!(details[0].contains("inside-op"), "{details:?}");
}

/// BreakGlassRecorded：break-glass 列無 follow-up → 產生（claim 無或有皆然）；
/// owner 沖銷的 witness 自動列除外（與 violates_direct_rescue 同口徑）。
#[test]
fn m5_doctor_break_glass_recorded_entry() {
    let runtime = common::TestRuntime::new().expect("isolated CLI runtime");
    let config = common::cli::config(&runtime).expect("build injected CLI config");
    seed_claim(&runtime, &config, "claim-doc5");
    assert!(!has_doctor_kind(
        &store_doctor(&config),
        DoctorKind::BreakGlassRecorded
    ));

    // 事件時刻取早於現在的時點：CLI 以自己的時鐘判定 `--occurred <= now`，測試端與 CLI 兩次讀取之間不得卡在邊界。
    let occurred = (now_unix() - 60).to_string();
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
    let entries = store_doctor(&config);
    assert!(
        has_doctor_kind(&entries, DoctorKind::BreakGlassRecorded),
        "{entries:?}"
    );

    // 自動 witness 列（claim=None）未沖銷時亦產生；沖銷後不再因該列產生。
    let store = thala_store::connection::open_path(common::cli::state_db(&config))
        .expect("open isolated state read-write");
    let detected = witness_false_positive(&store);
    let before = store_doctor(&config);
    assert!(
        before.iter().any(|entry| {
            entry.kind == DoctorKind::BreakGlassRecorded && entry.detail.contains(&detected.id)
        }),
        "{before:?}"
    );
    let retracted = retract_cli(&runtime, &config, &detected.id);
    assert!(retracted.status.success(), "{}", stderr_text(&retracted));
    let after = store_doctor(&config);
    assert!(
        !after.iter().any(|entry| {
            entry.kind == DoctorKind::BreakGlassRecorded && entry.detail.contains(&detected.id)
        }),
        "沖銷後的 witness 列不應再產生 BreakGlassRecorded：{after:?}"
    );
}

/// 審查 #10：ops.jsonl 最後一行毀損或缺換行時，hook 以退出碼 4 拒絕且不改檔，
/// 不得靜默從 genesis 重開鏈。退化：吞掉解析錯誤後續寫。
#[cfg(unix)]
#[test]
fn m5_ops1_hook_refuses_corrupt_or_unterminated_last_line() {
    use std::process::Command;
    let hook = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/container/thala-ctl.d/ops-log.sh");
    for content in [
        "{\"op_id\":\"1-0\",\"ha\n",
        "{\"op_id\":\"1-0\",\"ha",
        "garbage\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let ops = dir.path().join("audit/ops.jsonl");
        fs::create_dir_all(ops.parent().unwrap()).unwrap();
        fs::write(&ops, content).unwrap();
        let output = Command::new("bash")
            .args([
                "-c",
                r#"set -euo pipefail
source "$1"
shift
thala_ctl_exec_user() { :; }
thala_ctl_ops_hook "$@"
"#,
                "hook",
            ])
            .arg(&hook)
            .arg("restart")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("THALA_HOST_ROOT", dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(4), "{content:?}");
        assert_eq!(fs::read_to_string(&ops).unwrap(), content);
    }
}
