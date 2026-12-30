//! M5 WP3（`m5-store-api`）store API fixture（規格 §12.2；§13.2 WP3 列）。
//!
//! 只驗 store 層的寫入、交易邊界與唯讀查詢；daemon 行為由行為包負責（跨包端到端者標「半邊」）。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::authorization::Authorization;
use thala_domain::budget::{
    Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units,
};
use thala_domain::candidate::{
    Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord, Lineage, Surface,
};
use thala_domain::child_claim::{
    child_output_ready, child_spawn_evaluation, ChildAuthorizationSourceKind,
    ChildClaimAllowanceRecord, ChildClaimIntent, ChildClaimRefusalReason,
};
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
use thala_domain::digest::Digest;
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, CandidateId, ChildName, ClaimId, CommitId,
    EvidenceId, JobId, LedgerEntryId, NonEmptyString, OperationId, ReservationId, Seq,
    ShipCandidateId, StageId, TreeId, WorktreeId,
};
use thala_domain::intervention::{
    counted_intervention_kinds, InterventionActionKind, InterventionKind, InterventionRecord,
    InterventionSourceKind, WitnessVerdict,
};
use thala_domain::job::{
    Job, JobIsolation, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
};
use thala_domain::measurement::{
    freeze_digest, CohortIssueEventKind, CohortItemKey, CohortOutcomeKind, LaneKind,
    MeasurementFreezeRecord, RegisteredIssueRecord, RouteVersionKind, StatDefinitionKind,
    SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::next_step::{DerivationTrace, NextAction, NextStep, Question, ReconcileSummary};
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput, StageOutput};
use thala_domain::ports::GitHistoryPort;
use thala_domain::projection::{SubmitPlacementRecord, SubmitRecord};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::SnapshotKind;
use thala_domain::trial::{
    EnvelopeLimitKind, HarnessEnvelopeRecord, InjectionKind, SuspensionCauseKind,
    TrialEnvelopeRecord,
};
use thala_domain::workflow::{ChildClaimDeclaration, Workflow};
use thala_domain::worktree::{
    worktree_cleanup, worktree_condition, WorktreeEvent, WorktreeIntent, WorktreeOutcome,
    WorktreeReason,
};
use thala_store::connection::{
    open_fixture_in_memory, open_in_memory, StoreConnectionReceipt, StoreError,
};
use thala_store::facts;
use thala_store::write;
use thala_testkit::builders::{facts_git_for_test, reviewer_model, ClaimFactsBuilder};

// ---- 共用 ----

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn m5_iso5_incident_schema_is_available_on_fresh_database() {
    // 0006 尚未發布：只支援新建與 v5→v6；不升級已是 v6 的開發 DB。
    let conn = open_in_memory().unwrap();
    for table in [
        "isolation_incidents",
        "isolation_incident_resolutions",
        "isolation_incident_cleanups",
    ] {
        assert_eq!(count(&conn, &format!("SELECT count(*) FROM {table}")), 0);
    }
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

fn is_refused<T: std::fmt::Debug>(result: Result<T, StoreError>) -> bool {
    matches!(result, Err(StoreError::InvalidData(ref message)) if message.starts_with("REFUSED"))
}

fn sample_freeze(repo: &str) -> MeasurementFreezeRecord {
    let mut freeze = MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: repo.into(),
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
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            claude_kilo_tokens_per_basis_point: Default::default(),
            per_harness: vec![HarnessEnvelopeRecord {
                harness: thala_domain::agent::HarnessKind::Pi,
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
    freeze.freeze_digest = freeze_digest(&freeze);
    freeze
}

fn workflow_fixture(name: &str) -> Workflow {
    let source = match name {
        "multi_producer_integrate" => {
            include_str!("../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json")
        }
        "generate_select" => {
            include_str!("../../thala-domain/tests/fixtures/workflow/generate_select.json")
        }
        _ => include_str!("../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"),
    };
    serde_json::from_str(source).unwrap()
}

struct Submission {
    record: SubmitRecord,
    workflow: Workflow,
}

fn submission(id: &str, workflow: Workflow, issue: Option<&str>, branch: &str) -> Submission {
    let facts = ClaimFactsBuilder::new(id).build();
    let mut spec = facts.spec.clone();
    spec.id = thala_domain::ids::SpecId::from(format!("spec-{id}"));
    let budget = Budget::new(
        BudgetId::from(format!("budget-{id}")),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .unwrap();
    Submission {
        record: SubmitRecord {
            claim: facts.claim.id.clone(),
            issue: issue.map(str::to_owned),
            repo: facts.claim.repo.to_string(),
            target_branch: branch.into(),
            spec,
            authorization: facts.authorization.clone(),
            budget,
            workflow: workflow.kind,
        },
        workflow,
    }
}

fn frozen(mut submission: Submission, freeze: &MeasurementFreezeRecord) -> Submission {
    submission.record.authorization.measurement_freeze = Some(freeze.freeze_digest);
    submission
}

fn submit(
    conn: &Connection,
    submission: &Submission,
    placement: &SubmitPlacementRecord,
    registry: &[RegisteredIssueRecord],
) -> Result<ClaimId, StoreError> {
    write::submit_claim_m5(
        conn,
        &submission.record,
        &submission.workflow,
        placement,
        registry,
        1_000,
    )
}

fn repo() -> String {
    ClaimFactsBuilder::new("repo-probe")
        .build()
        .claim
        .repo
        .to_string()
}

fn registry(numbers: &[u64]) -> Vec<RegisteredIssueRecord> {
    numbers
        .iter()
        .map(|number| RegisteredIssueRecord {
            issue: CohortItemKey {
                repo: repo(),
                issue: number.to_string(),
            },
            title: format!("issue {number}"),
            created_date: "2026-10-01".into(),
            base_commit: "a".repeat(40),
            reproduction: NonEmptyString::new("reproduce at base").unwrap(),
        })
        .collect()
}

fn installed(conn: &Connection) -> MeasurementFreezeRecord {
    let freeze = sample_freeze(&repo());
    write::install_measurement_freeze(conn, &freeze, 500).unwrap();
    freeze
}

fn lane_placement(lane: &str) -> SubmitPlacementRecord {
    SubmitPlacementRecord {
        lane: Some(lane.into()),
        spec_inputs: Vec::new(),
    }
}

fn claim_writes(conn: &Connection) -> (i64, i64, i64, i64) {
    (
        count(conn, "SELECT count(*) FROM claims"),
        count(conn, "SELECT count(*) FROM claim_clock"),
        count(conn, "SELECT count(*) FROM claim_lanes"),
        count(conn, "SELECT count(*) FROM claim_spec_inputs"),
    )
}

fn done_closure(tag: &str) -> Closure {
    Closure::Done(DoneRecord {
        ship_candidate: ShipCandidateId::from(format!("ship-{tag}")),
        merge_operation: OperationId::from(format!("merge-{tag}")),
        merge_commit: CommitId::from(format!("commit-{tag}")),
        closing_operations: Vec::new(),
    })
}

fn unattested(conn: &Connection) -> Vec<WitnessVerdict> {
    facts::witness_check(conn)
        .unwrap()
        .into_iter()
        .filter(|verdict| matches!(verdict, WitnessVerdict::UnattestedMutation { .. }))
        .collect()
}

fn direct(conn: &Connection) {
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_temp_master WHERE type = 'trigger'")
        .unwrap();
    let names: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    drop(statement);
    for name in names {
        conn.execute_batch(&format!("DROP TRIGGER temp.{name};"))
            .unwrap();
    }
}

fn step_asking(question: Question) -> NextStep {
    NextStep::new(
        NextAction::AskMainAgent(question),
        Vec::new(),
        Vec::new(),
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: CommitId::from("T0"),
                current_source: None,
                active_ship: None,
                children_terminal: Default::default(),
                running_current: Vec::new(),
                retry_counts: Default::default(),
                adversarial_rounds: 0,
            },
            definitions: thala_domain::next_step::DefinitionStatus {
                ok: true,
                problems: Vec::new(),
                low_confidence: Vec::new(),
            },
            criteria: Vec::new(),
            producers: Vec::new(),
            authorized: Vec::new(),
            removed: Vec::new(),
            scheduled: Vec::new(),
            judgments: Vec::new(),
            queue_event: None,
            derived_approval: None,
        },
    )
}

// ---- F-FRZ6、F-LNE2、F-LNE6、F-TGT1、F-TGT2、F-CLK1、F-WF3、F-CHD1 ----

#[test]
fn measurement_freeze_views_keep_column_and_json_error_order() {
    let conn = open_fixture_in_memory().unwrap();
    assert_eq!(facts::load_active_measurement_freeze(&conn).unwrap(), None);
    assert!(facts::load_measurement_freezes(&conn).unwrap().is_empty());
    let freeze = installed(&conn);
    let seq = count(&conn, "SELECT installed_seq FROM measurement_freezes");
    conn.execute_batch(
        r"CREATE TEMP TABLE measurement_freezes AS SELECT * FROM main.measurement_freezes;
          UPDATE measurement_freezes SET content_json = replace(content_json, 'owner/', '\u006fwner/');",
    ).unwrap();
    assert_eq!(
        facts::load_active_measurement_freeze(&conn).unwrap(),
        Some((freeze.clone(), 500))
    );
    assert_eq!(
        facts::load_measurement_freezes(&conn).unwrap(),
        vec![(freeze, 500, Seq(seq as u64), None)]
    );

    // SQL 欄位檢查先於 JSON 解碼，非負整數檢查在解碼之後。
    let errors = || {
        [
            facts::load_active_measurement_freeze(&conn).unwrap_err(),
            facts::load_measurement_freezes(&conn).unwrap_err(),
        ]
    };
    conn.execute_batch("UPDATE measurement_freezes SET content_json='{', installed_unix='bad'")
        .unwrap();
    for error in errors() {
        assert!(matches!(
            error,
            StoreError::Sqlite(rusqlite::Error::InvalidColumnType(1, ..))
        ));
    }
    conn.execute_batch("UPDATE measurement_freezes SET installed_unix=-1")
        .unwrap();
    for error in errors() {
        assert!(matches!(error, StoreError::Json(_)));
    }
}

#[test]
fn s18_1_development_submit_refused_without_matching_freeze_digest() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let issues = registry(&[7]);
    let missing = submission(
        "frz-missing",
        workflow_fixture("sud"),
        Some("#7"),
        "m5-trial",
    );
    assert!(is_refused(submit(
        &conn,
        &missing,
        &SubmitPlacementRecord::default(),
        &issues
    )));
    let mut wrong = frozen(
        submission("frz-wrong", workflow_fixture("sud"), Some("#7"), "m5-trial"),
        &freeze,
    );
    wrong.record.authorization.measurement_freeze = Some(Digest([7; 32]));
    assert!(is_refused(submit(
        &conn,
        &wrong,
        &SubmitPlacementRecord::default(),
        &issues
    )));
    assert_eq!(claim_writes(&conn), (0, 0, 0, 0));

    let good = frozen(
        submission("frz-good", workflow_fixture("sud"), Some("#7"), "m5-trial"),
        &freeze,
    );
    let claim = submit(&conn, &good, &SubmitPlacementRecord::default(), &issues).unwrap();
    assert_eq!(facts::load_claim_clock(&conn, &claim).unwrap(), Some(1_000));
    // 既有入口（無登記清單）在凍結有效時一律被拒（迫使經 M5 提交路徑）。
    let legacy = frozen(
        submission(
            "frz-legacy",
            workflow_fixture("sud"),
            Some("#7"),
            "m5-trial",
        ),
        &freeze,
    );
    assert!(is_refused(write::submit_claim(
        &conn,
        &legacy.record,
        &legacy.workflow
    )));
}

#[test]
fn m5_lne2_lane_must_be_open_before_submit() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let coverage = |id: &str| {
        frozen(
            submission(
                id,
                workflow_fixture("multi_producer_integrate"),
                None,
                "m5-trial",
            ),
            &freeze,
        )
    };
    assert!(is_refused(submit(
        &conn,
        &coverage("lne-unknown"),
        &lane_placement("lane-404"),
        &[]
    )));
    let closed =
        write::open_measurement_lane(&conn, LaneKind::Coverage, "closed", None, "so-1", 600)
            .unwrap();
    write::close_measurement_lane(&conn, &closed.lane_id, 700).unwrap();
    assert!(is_refused(submit(
        &conn,
        &coverage("lne-closed"),
        &lane_placement(&closed.lane_id),
        &[]
    )));
    assert_eq!(claim_writes(&conn), (0, 0, 0, 0));

    let open =
        write::open_measurement_lane(&conn, LaneKind::Coverage, "open", None, "so-2", 800).unwrap();
    let claim = submit(
        &conn,
        &coverage("lne-open"),
        &lane_placement(&open.lane_id),
        &[],
    )
    .unwrap();
    assert_eq!(
        facts::load_claim_lane(&conn, &claim).unwrap(),
        Some(open.lane_id.clone())
    );
    let lanes = facts::load_measurement_lanes(&conn).unwrap();
    assert!(lanes
        .iter()
        .any(|(lane, usage)| lane.lane_id == open.lane_id && *usage == 1));
}

#[test]
fn s18_1_lane_kind_constrains_workflow_and_issue() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let coverage =
        write::open_measurement_lane(&conn, LaneKind::Coverage, "cov", None, "so-1", 600).unwrap();
    let fault = write::open_measurement_lane(
        &conn,
        LaneKind::FaultInjection,
        "fault",
        Some(InjectionKind::CoreKill),
        "so-2",
        600,
    )
    .unwrap();
    // coverage + SatisfyUntilDone
    let sud = frozen(
        submission("lk-sud", workflow_fixture("sud"), Some("#7"), "m5-trial"),
        &freeze,
    );
    assert!(is_refused(submit(
        &conn,
        &sud,
        &lane_placement(&coverage.lane_id),
        &registry(&[7])
    )));
    // fault lane 無 inject/ issue
    let no_inject = frozen(
        submission(
            "lk-noinject",
            workflow_fixture("multi_producer_integrate"),
            Some("#9"),
            "m5-inject",
        ),
        &freeze,
    );
    assert!(is_refused(submit(
        &conn,
        &no_inject,
        &lane_placement(&fault.lane_id),
        &[]
    )));
    // 無 lane 的 GenerateSelect
    let generate = frozen(
        submission(
            "lk-generate",
            workflow_fixture("generate_select"),
            Some("#7"),
            "m5-trial",
        ),
        &freeze,
    );
    assert!(is_refused(submit(
        &conn,
        &generate,
        &SubmitPlacementRecord::default(),
        &registry(&[7])
    )));
    // 凍結中 smoke
    let smoke = frozen(
        submission("lk-smoke", workflow_fixture("sud"), None, "m5-trial"),
        &freeze,
    );
    assert!(write::submit_smoke_claim(&conn, &smoke.record, &smoke.workflow).is_err());
    assert_eq!(claim_writes(&conn), (0, 0, 0, 0));
    // 反例：符合者接受
    let ok = frozen(
        submission(
            "lk-ok",
            workflow_fixture("multi_producer_integrate"),
            Some("inject/INJ-01"),
            "m5-inject",
        ),
        &freeze,
    );
    submit(&conn, &ok, &lane_placement(&fault.lane_id), &[]).unwrap();
}

#[test]
fn m5_tgt1_cohort_claim_target_must_be_trial_branch() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let issues = registry(&[7]);
    let main = frozen(
        submission("tgt-main", workflow_fixture("sud"), Some("#7"), "main"),
        &freeze,
    );
    assert!(is_refused(submit(
        &conn,
        &main,
        &SubmitPlacementRecord::default(),
        &issues
    )));
    assert_eq!(claim_writes(&conn), (0, 0, 0, 0));
    let trial = frozen(
        submission("tgt-trial", workflow_fixture("sud"), Some("#7"), "m5-trial"),
        &freeze,
    );
    submit(&conn, &trial, &SubmitPlacementRecord::default(), &issues).unwrap();
    assert_eq!(claim_writes(&conn), (1, 1, 0, 0));
}

#[test]
fn m5_tgt2_fault_lane_claim_must_target_inject_branch() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let fault = write::open_measurement_lane(
        &conn,
        LaneKind::FaultInjection,
        "fault",
        Some(InjectionKind::CoreKill),
        "so-2",
        600,
    )
    .unwrap();
    let make = |id: &str, branch: &str| {
        frozen(
            submission(
                id,
                workflow_fixture("multi_producer_integrate"),
                Some("inject/INJ-01"),
                branch,
            ),
            &freeze,
        )
    };
    assert!(is_refused(submit(
        &conn,
        &make("tgt2-trial", "m5-trial"),
        &lane_placement(&fault.lane_id),
        &[]
    )));
    assert!(is_refused(submit(
        &conn,
        &make("tgt2-nolane", "m5-inject"),
        &SubmitPlacementRecord::default(),
        &[]
    )));
    assert_eq!(claim_writes(&conn), (0, 0, 0, 0));
    submit(
        &conn,
        &make("tgt2-ok", "m5-inject"),
        &lane_placement(&fault.lane_id),
        &[],
    )
    .unwrap();
    assert_eq!(claim_writes(&conn), (1, 1, 1, 0));
}

#[test]
fn m5_clk1_submitted_unix_written_same_tx_as_submit() {
    let conn = open_fixture_in_memory().unwrap();
    // 交易中途失敗（spec 輸入指向不存在的 claim 被 trigger 拒）→ 整體回滾、無 claim_clock。
    conn.execute_batch(
        "CREATE TEMP TRIGGER inject_clock_failure BEFORE INSERT ON main.claim_clock
           BEGIN SELECT RAISE(ABORT, 'injected clock failure'); END;",
    )
    .unwrap();
    let failing = submission("clk-fail", workflow_fixture("sud"), None, "main");
    assert!(submit(&conn, &failing, &SubmitPlacementRecord::default(), &[]).is_err());
    assert_eq!(claim_writes(&conn), (0, 0, 0, 0));
    conn.execute_batch("DROP TRIGGER temp.inject_clock_failure;")
        .unwrap();
    let ok = submission("clk-ok", workflow_fixture("sud"), None, "main");
    let claim = submit(&conn, &ok, &SubmitPlacementRecord::default(), &[]).unwrap();
    assert_eq!(claim_writes(&conn), (1, 1, 0, 0));
    assert_eq!(facts::load_claim_clock(&conn, &claim).unwrap(), Some(1_000));
}

#[test]
fn p3_spec_input_requires_done_non_development_claim() {
    let conn = open_fixture_in_memory().unwrap();
    let research = submission(
        "wf3-research",
        workflow_fixture("multi_producer_integrate"),
        None,
        "main",
    );
    let research_id = submit(&conn, &research, &SubmitPlacementRecord::default(), &[]).unwrap();
    let development = submission("wf3-dev", workflow_fixture("sud"), None, "main");
    let development_id =
        submit(&conn, &development, &SubmitPlacementRecord::default(), &[]).unwrap();
    let placement = |input: &ClaimId| SubmitPlacementRecord {
        lane: None,
        spec_inputs: vec![input.clone()],
    };
    // 未結案
    let pending = submission("wf3-pending", workflow_fixture("sud"), None, "main");
    assert!(is_refused(submit(
        &conn,
        &pending,
        &placement(&research_id),
        &[]
    )));
    // SatisfyUntilDone（即使已 done）
    write::close_claim(&conn, &development_id, &done_closure("dev"), 2_000, 60).unwrap();
    let on_dev = submission("wf3-on-dev", workflow_fixture("sud"), None, "main");
    assert!(is_refused(submit(
        &conn,
        &on_dev,
        &placement(&development_id),
        &[]
    )));
    assert_eq!(count(&conn, "SELECT count(*) FROM claim_spec_inputs"), 0);
    // 已 done 的 research → 接受並寫 claim_spec_inputs
    write::close_claim(&conn, &research_id, &done_closure("research"), 2_000, 60).unwrap();
    let ok = submission("wf3-ok", workflow_fixture("sud"), None, "main");
    let claim = submit(&conn, &ok, &placement(&research_id), &[]).unwrap();
    assert_eq!(
        facts::load_claim_spec_inputs(&conn, &claim).unwrap(),
        vec![research_id]
    );
}

#[test]
fn m5_wp16_done_child_is_not_spec_input() {
    let mut parent = parent(
        "wp16-done-child-spec-input",
        Some(allowance(&["research"], 40, 100, 1)),
        false,
    );
    let spawn = parent.spawn("research").unwrap();
    write::close_claim(
        &parent.conn,
        &spawn.child,
        &done_closure("child"),
        3_000,
        60,
    )
    .unwrap();
    let placement = SubmitPlacementRecord {
        lane: None,
        spec_inputs: vec![spawn.child],
    };
    let candidate = submission(
        "wp16-child-spec-input",
        workflow_fixture("sud"),
        None,
        "main",
    );

    assert!(is_refused(submit(
        &parent.conn,
        &candidate,
        &placement,
        &[]
    )));
    assert_eq!(
        count(&parent.conn, "SELECT count(*) FROM claim_spec_inputs"),
        0
    );
    assert_eq!(count(&parent.conn, "SELECT count(*) FROM claim_clock"), 2);
}

#[test]
fn m5_chd1_submit_parent_flag_refused() {
    // 半邊：clap 未知參數（`thala submit --parent`）由 daemon CLI 測試守護；store 端只接受無 parent 的 placement。
    for json in [
        r#"{"parent":"p","lane":null}"#,
        r#"{"child_name":"research"}"#,
        r#"{"parent":"p","child_name":"research","spec_inputs":[]}"#,
    ] {
        assert!(
            serde_json::from_str::<SubmitPlacementRecord>(json).is_err(),
            "{json}"
        );
    }
    let conn = open_fixture_in_memory().unwrap();
    let submission = submission("chd1", workflow_fixture("sud"), None, "main");
    let claim = submit(&conn, &submission, &SubmitPlacementRecord::default(), &[]).unwrap();
    let parent: Option<String> = conn
        .query_row(
            "SELECT parent_claim_id FROM claims WHERE claim_id = ?1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(parent, None);
}

// ---- F-INT3、F-RPT8 ----

#[test]
fn s18_1_manual_recovery_origin_rejected_outside_intervene() {
    let (conn, facts, _) = seeded_m3(2);
    let question = Question::FinalApproval(ShipCandidateId::from("ship-x"));
    let request = AnswerRequest {
        claim: facts.claim.id.clone(),
        question: question.clone(),
        answer: AnswerRecord::Reject {
            reason: NonEmptyString::new("manual").unwrap(),
        },
        origin: DecisionOrigin::ManualRecovery,
    };
    let id = write::request_answer(&conn, &request).unwrap();
    write::apply_answer_request(&conn, &id, &step_asking(question)).unwrap();
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM decisions WHERE origin = 'manual_recovery'"
        ),
        0
    );
    let outcome: String = conn
        .query_row(
            "SELECT outcome FROM answer_requests WHERE request_id = ?1",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "unsupported");
    // 反例：intervene 入口（record_intervention 帶 answer）寫 manual_recovery decision＋介入列同交易。
    let decision = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("manual-1"),
        claim: Some(facts.claim.id.clone()),
        kind: thala_domain::decision::DecisionKind::BlockedResolved {
            reason_resolved: "fixed".into(),
        },
        seq: Seq(0),
    };
    let record = intervention(
        Some(&facts.claim.id),
        InterventionKind::ManualRetry,
        InterventionSourceKind::MainAgentDeclared,
    );
    let written = write::record_intervention(&conn, &record, Some(&decision)).unwrap();
    assert_eq!(written.decision, Some(decision.id.clone()));
    assert_eq!(
        count(&conn, "SELECT count(*) FROM decisions d JOIN decision_clock k USING(decision_id) WHERE d.origin = 'manual_recovery'"),
        1
    );
}

fn intervention(
    claim: Option<&ClaimId>,
    kind: InterventionKind,
    source: InterventionSourceKind,
) -> InterventionRecord {
    InterventionRecord {
        id: String::new(),
        claim: claim.cloned(),
        freeze: None,
        taxonomy_revision: TAXONOMY_REVISION.into(),
        kind,
        source,
        actions: if kind == InterventionKind::BreakGlass {
            BTreeSet::from([InterventionActionKind::DirectDb])
        } else {
            BTreeSet::new()
        },
        detail: NonEmptyString::new("detail").unwrap(),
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
fn m5_wp14_terminal_claim_ids_are_closed_only_and_sorted() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let issues = registry(&[7, 8, 9]);
    let mut ids = Vec::new();
    for (id, issue) in [
        ("terminal-z", "#7"),
        ("terminal-a", "#8"),
        ("still-open", "#9"),
    ] {
        let input = frozen(
            submission(id, workflow_fixture("sud"), Some(issue), "m5-trial"),
            &freeze,
        );
        ids.push(submit(&conn, &input, &SubmitPlacementRecord::default(), &issues).unwrap());
    }
    assert!(facts::load_terminal_claim_ids(&conn).unwrap().is_empty());
    for id in &ids[..2] {
        write::cancel_claim(&conn, id, "結案查詢測試", 1_100, 60).unwrap();
    }
    let mut expected = ids[..2].to_vec();
    expected.sort();
    assert_eq!(facts::load_terminal_claim_ids(&conn).unwrap(), expected);
    assert_eq!(
        facts::load_open_claims(&conn)
            .unwrap()
            .iter()
            .map(|claim| &claim.id)
            .collect::<Vec<_>>(),
        vec![&ids[2]]
    );
}

fn cohort_price_table() -> thala_domain::measurement::PriceTableRecord {
    thala_domain::measurement::PriceTableRecord {
        revision: "p".into(),
        effective_date: "2026-10-01".into(),
        currency: "USD".into(),
        entries: Vec::new(),
    }
}

#[test]
fn cohort_intervention_batches_keep_order_and_first_error() {
    let db = open_fixture_in_memory().unwrap();
    let freeze = installed(&db);
    let claim = m5_i0_submit_cohort_claim(&db, &freeze, "many-interventions");
    let table = cohort_price_table();
    let load = || facts::load_cohort_items(&db, &freeze, 500, &table, 1_200);
    db.execute_batch("CREATE TEMP TABLE interventions AS SELECT * FROM main.interventions WHERE 0")
        .unwrap();
    db.execute(
        "WITH RECURSIVE nums(n) AS (SELECT 0 UNION ALL SELECT n+1 FROM nums WHERE n<256)
         INSERT INTO interventions(intervention_id,claim_id,taxonomy_revision,kind,source,
                  actions_json,detail,occurred_unix,recorded_unix,recorded_seq)
         SELECT 'entry-'||n, ?1, 'v1', 'manual_retry', 'main_agent_declared',
                '[]','測試 '||n,1,1, n/7 FROM nums",
        [claim.as_ref()],
    )
    .unwrap();
    let records = facts::load_interventions(&db).unwrap();
    let items = load().unwrap();
    assert_eq!(records.len(), 257);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].counted_interventions, 257);
    assert_eq!(items[0].interventions, records);
    for row in [0, 127, 128, 255, 256] {
        let record = &records[row];
        assert_eq!(
            facts::load_intervention(&db, &record.id).unwrap().as_ref(),
            Some(record)
        );
    }
    assert_eq!(facts::load_intervention(&db, "missing").unwrap(), None);
    let id = &records[128].id;
    // 同一列的欄位型別錯誤先於內容錯誤。完整讀取與指定 id 讀取要回報同一個錯誤。
    for (assign, expected) in [
        ("kind='bad',recorded_unix='bad'", "recorded_unix"),
        ("recorded_unix=1,actions_json='bad'", "unknown variant"),
        ("kind='takeover',detail=CAST(x'ff' AS TEXT)", "utf-8"),
        ("detail='測試'", "expected value"),
        ("actions_json='[]',detail=NULL", "介入列缺 detail"),
    ] {
        db.execute(
            &format!("UPDATE interventions SET {assign} WHERE intervention_id=?1"),
            [id],
        )
        .unwrap();
        let error = facts::load_intervention(&db, id).unwrap_err().to_string();
        assert!(error.to_lowercase().contains(expected), "{error}");
        assert_eq!(load().unwrap_err().to_string(), error);
    }
}

#[test]
fn cohort_queries_reread_clocks_reviews_and_errors_on_the_same_connection() {
    let db = open_fixture_in_memory().unwrap();
    let freeze = installed(&db);
    let claim = m5_i0_submit_cohort_claim(&db, &freeze, "cohort-clock");
    let table = cohort_price_table();
    let load = || facts::load_cohort_items(&db, &freeze, 500, &table, 3_000);
    let original = load().unwrap();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].review_rounds, 0);
    db.execute_batch(
        "SAVEPOINT revised;
         CREATE TEMP TABLE claim_clock AS SELECT * FROM main.claim_clock;
         UPDATE claim_clock SET submitted_unix = 1800;
         CREATE TEMP TABLE evidence(claim_id,producer_kind,created_seq,accepted_seq,verdict,accepted);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO evidence VALUES (?1, 'reviewer', 5, 6, 'pass', 1)",
        [claim.as_ref()],
    )
    .unwrap();
    let changed = load().unwrap();
    assert_eq!(changed[0].raw_wall_secs, Some(1_200));
    assert_eq!(changed[0].review_rounds, 1);
    assert_eq!(changed[0].first_review_pass, Some(true));
    db.execute_batch("UPDATE evidence SET accepted='bad'")
        .unwrap();
    assert!(load().is_err());
    db.execute_batch("UPDATE claim_clock SET submitted_unix=-1")
        .unwrap();
    let error = facts::load_claim_clock(&db, &claim).unwrap_err();
    assert_eq!(load().unwrap_err().to_string(), error.to_string());
    db.execute_batch("ROLLBACK TO revised; RELEASE revised")
        .unwrap();
    assert_eq!(load().unwrap(), original);
}

#[test]
fn cohort_interventions_preserve_ties_counts_and_unrelated_errors() {
    let db = open_fixture_in_memory().unwrap();
    let freeze = installed(&db);
    let table = cohort_price_table();
    let load = || facts::load_cohort_items(&db, &freeze, 500, &table, 1_200);
    // 即使沒有根 claim，也必須解碼未歸屬的列。
    db.execute_batch(
        "CREATE TEMP TABLE interventions AS SELECT * FROM main.interventions WHERE 0;
        INSERT INTO interventions(intervention_id,taxonomy_revision,kind,source,actions_json,detail,
                                  occurred_unix,recorded_unix,recorded_seq)
        VALUES ('broken','v1','break_glass','main_agent_declared','bad','x',1,1,0)",
    )
    .unwrap();
    let expected = facts::load_interventions(&db).unwrap_err().to_string();
    assert_eq!(load().unwrap_err().to_string(), expected);
    db.execute_batch("DROP TABLE temp.interventions").unwrap();
    let first = m5_i0_submit_cohort_claim(&db, &freeze, "cohort-first");
    let second = frozen(
        submission(
            "cohort-second",
            workflow_fixture("sud"),
            Some("#2"),
            "m5-trial",
        ),
        &freeze,
    );
    let second = submit(
        &db,
        &second,
        &SubmitPlacementRecord::default(),
        &registry(&[2]),
    )
    .unwrap();
    db.execute_batch("CREATE TEMP TABLE interventions AS SELECT * FROM main.interventions WHERE 0")
        .unwrap();
    for (id, claim, kind, seq) in [
        ("e", Some(&first), "takeover", 3),
        ("c", Some(&second), "submission", 1),
        ("d", Some(&first), "manual_retry", 2),
        ("f", None, "break_glass", 2),
        ("b", Some(&first), "manual_retry", 2),
        ("a", Some(&first), "submission", 1),
    ] {
        db.execute(
            "INSERT INTO interventions(intervention_id,claim_id,taxonomy_revision,kind,source,
                 actions_json,detail,occurred_unix,recorded_unix,recorded_seq)
                VALUES (?1,?2,'v1',?3,'main_agent_declared','[]','x',1,1,?4)",
            params![id, claim.map(ClaimId::as_ref), kind, seq],
        )
        .unwrap();
    }
    let items = load().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].claims, [first]);
    assert_eq!(
        items[0]
            .interventions
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "d", "e"]
    );
    assert_eq!(
        (
            items[0].counted_interventions,
            items[0].distinct_counted_kinds
        ),
        (3, 2)
    );
    assert_eq!(items[1].claims, [second]);
    assert_eq!(items[1].interventions.len(), 1);
    assert_eq!(items[1].interventions[0].id, "c");
    assert_eq!(
        (
            items[1].counted_interventions,
            items[1].distinct_counted_kinds
        ),
        (0, 0)
    );

    // 同一份歷史在第二張為子 claim 時應回到父項，依原序插入。
    db.execute_batch("CREATE TEMP TABLE claims AS SELECT * FROM main.claims")
        .unwrap();
    db.execute(
        "UPDATE claims SET parent_claim_id=?1, root_claim_id=?1 WHERE claim_id=?2",
        params![items[0].claims[0].as_ref(), items[1].claims[0].as_ref()],
    )
    .unwrap();
    let combined = load().unwrap();
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].child_claims, items[1].claims);
    assert_eq!(
        combined[0]
            .interventions
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "c", "b", "d", "e"]
    );
    assert_eq!(combined[0].counted_interventions, 3);
    assert_eq!(combined[0].distinct_counted_kinds, 2);
}

#[test]
fn m5_rpt8_withdrawn_derived_from_cancel_decision() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let issues = registry(&[7, 8]);
    let first = frozen(
        submission(
            "rpt8-cancel",
            workflow_fixture("sud"),
            Some("#7"),
            "m5-trial",
        ),
        &freeze,
    );
    let cancelled = submit(&conn, &first, &SubmitPlacementRecord::default(), &issues).unwrap();
    let second = frozen(
        submission(
            "rpt8-reject",
            workflow_fixture("sud"),
            Some("#8"),
            "m5-trial",
        ),
        &freeze,
    );
    let rejected = submit(&conn, &second, &SubmitPlacementRecord::default(), &issues).unwrap();
    write::cancel_claim(&conn, &cancelled, "operator withdrew", 1_100, 60).unwrap();
    let decision = thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("reject-rpt8"),
        claim: Some(rejected.clone()),
        kind: thala_domain::decision::DecisionKind::Reject {
            reason: NonEmptyString::new("not good").unwrap(),
        },
        seq: Seq(0),
    };
    write::insert_decision(&conn, &decision).unwrap();
    write::close_claim(
        &conn,
        &rejected,
        &Closure::Reject {
            reason: NonEmptyString::new("not good").unwrap(),
            decided_by: decision.id.clone(),
        },
        1_100,
        60,
    )
    .unwrap();
    assert_eq!(
        facts::load_cohort_outcome(&conn, &cancelled, &freeze, 1_200).unwrap(),
        CohortOutcomeKind::Withdrawn
    );
    assert_eq!(
        facts::load_cohort_outcome(&conn, &rejected, &freeze, 1_200).unwrap(),
        CohortOutcomeKind::Rejected
    );
    let table = thala_domain::measurement::PriceTableRecord {
        revision: "p".into(),
        effective_date: "2026-10-01".into(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let items = facts::load_cohort_items(&conn, &freeze, 500, &table, 1_200).unwrap();
    let outcomes: Vec<_> = items.iter().map(|item| item.outcome).collect();
    assert_eq!(
        outcomes,
        vec![CohortOutcomeKind::Withdrawn, CohortOutcomeKind::Rejected]
    );
}

// ---- F-WIT1、F-MUT1、F-MUT2、F-MUT5、F-MUT6、F-MUT8、F-MUT9 ----

#[test]
fn m5_wit1_witness_consistent_after_normal_run() {
    let (conn, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "wit1", 1);
    write::dispatch_job(&conn, &dispatch, 8, 10).unwrap();
    assert!(write::begin_launch(&conn, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-wit1".into(),
        pid: 301,
        process_start_time: 302,
        process_group_id: 303,
        nonce: "nonce-wit1".into(),
    };
    write::launch_job(&conn, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: dispatch.job.r#ref.clone(),
            stage_contract_digest: dispatch.job.stage_contract_digest,
            input_manifest_digest: dispatch.job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            resolved_agent_model: dispatch.job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"status": "ok"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let entry = |id: &str, kind, amount, job: Option<JobRef>, key: Option<&str>| LedgerEntry {
        id: LedgerEntryId::from(id),
        budget: budget.id.clone(),
        reservation: dispatch.job.reservation.clone(),
        kind,
        amount: Units(amount),
        job,
        settlement_key: key.map(SettlementKey::new),
        seq: Seq(0),
    };
    let record = write::HarvestRecord {
        job: dispatch.job.r#ref.clone(),
        result,
        isolation: JobIsolation::UidSeparated,
        candidate: None,
        evidence: None,
        settle: Some(entry(
            "wit1-settle",
            LedgerKind::Settle,
            2,
            Some(dispatch.job.r#ref.clone()),
            Some("wit1:1:terminal"),
        )),
        release: Some(entry("wit1-release", LedgerKind::Release, 8, None, None)),
        quota: None,
        quality: None,
    };
    write::harvest_job_result(&conn, &record, 20).unwrap();
    write::close_claim(&conn, &facts.claim.id, &done_closure("wit1"), 30, 60).unwrap();
    assert_eq!(count(&conn, "SELECT count(*) FROM job_result_clock"), 1);
    let verdicts = facts::witness_check(&conn).unwrap();
    assert!(verdicts.is_empty(), "{verdicts:?}");
    assert!(count(&conn, "SELECT count(*) FROM mutation_audit") > 0);
}

#[test]
fn m5_mut1_direct_update_recorded_unattested() {
    let (conn, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "mut1", 1);
    write::dispatch_job(&conn, &dispatch, 8, 10).unwrap();
    assert!(write::begin_launch(&conn, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    // store 連線的 INSERT／UPDATE jobs 皆成對（含 insert 與 update 兩種 op）。
    let ops: BTreeSet<String> = {
        let mut statement = conn
            .prepare("SELECT DISTINCT op FROM mutation_audit WHERE table_name = 'jobs'")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert!(ops.contains("insert") && ops.contains("update"), "{ops:?}");
    assert!(unattested(&conn).is_empty());
    // 直連 UPDATE claims、state_witness → 各一筆 UnattestedMutation。
    direct(&conn);
    conn.execute(
        "UPDATE claims SET issue_ref = 'x' WHERE claim_id = ?1",
        [facts.claim.id.as_ref()],
    )
    .unwrap();
    conn.execute(
        "UPDATE state_witness SET expected_rows = expected_rows WHERE table_name = 'jobs'",
        [],
    )
    .unwrap();
    let tables: BTreeSet<String> = unattested(&conn)
        .into_iter()
        .filter_map(|verdict| match verdict {
            WitnessVerdict::UnattestedMutation { table, .. } => Some(table),
            _ => None,
        })
        .collect();
    assert_eq!(
        tables,
        BTreeSet::from(["claims".to_owned(), "state_witness".to_owned()])
    );
}

#[test]
fn m5_mut2_audit_triggers_do_not_break_existing_write_paths() {
    // 全新 volume 初始化：seed 與 migration 同交易，helper 在 seed 前安裝 → 0 未成對、witness 計入 seed。
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let seed = |tx: &rusqlite::Transaction<'_>| -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq) VALUES ('g', 'intake_closed', 'installer', 'seed', 1)",
            [],
        )?;
        tx.execute(
            "INSERT INTO volume_identity(singleton, volume_set_key, created_unix) VALUES (1, 'vol', 1)",
            [],
        )?;
        Ok(())
    };
    let receipt = thala_store::connection::open_for_migration(&path, None, Some(&seed)).unwrap();
    assert!(unattested(&receipt).is_empty());
    let verdicts = facts::witness_check(&receipt).unwrap();
    assert!(verdicts.is_empty(), "{verdicts:?}");
    assert!(
        count(
            &receipt,
            "SELECT count(*) FROM mutation_audit WHERE table_name = 'dispatch_gates'"
        ) >= 2
    );
    // 被既有 BEFORE 觸發器 ABORT 的 UPDATE 不留稽核列。
    let before = count(&receipt, "SELECT count(*) FROM mutation_audit");
    assert!(receipt
        .execute("UPDATE volume_identity SET volume_set_key = 'other'", [])
        .is_err());
    assert_eq!(
        count(&receipt, "SELECT count(*) FROM mutation_audit"),
        before
    );
}

#[test]
fn m5_mut5_direct_delete_insert_merge_queue_reported_store_path_paired() {
    let conn = common::seeded();
    // store 連線（TEMP 觸發器在）走 reducer 形狀：先刪同 target 全部列、再逐列 INSERT → 全成對。
    conn.execute_batch(
        "INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES ('org/repo', 'main', 'claim-1', 1);
         DELETE FROM merge_queue WHERE repo = 'org/repo' AND target_branch = 'main';
         INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES ('org/repo', 'main', 'claim-1', 2);",
    )
    .unwrap();
    let merge_findings = |conn: &Connection| {
        unattested(conn)
            .into_iter()
            .filter(|verdict| matches!(verdict, WitnessVerdict::UnattestedMutation { table, .. } if table == "merge_queue"))
            .collect::<Vec<_>>()
    };
    assert!(merge_findings(&conn).is_empty());
    // UPSERT 形狀（launch_refusals）只記 update 且成對。
    for _ in 0..2 {
        conn.execute(
            "INSERT INTO launch_refusals(job_id, attempt, refusals_json, observed_seq) VALUES ('job-1', 1, '[]', 1)
             ON CONFLICT(job_id, attempt) DO UPDATE SET refusals_json = excluded.refusals_json",
            [],
        )
        .unwrap();
    }
    assert!(unattested(&conn)
        .iter()
        .all(|verdict| !matches!(verdict, WitnessVerdict::UnattestedMutation { table, .. } if table == "launch_refusals")));
    // 直連 DELETE＋INSERT（rowid 重用）→ 差額 2 被報。
    direct(&conn);
    conn.execute_batch(
        "DELETE FROM merge_queue WHERE repo = 'org/repo';
         INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES ('org/repo', 'main', 'claim-1', 3);",
    )
    .unwrap();
    let findings = merge_findings(&conn);
    let residual: i64 = findings
        .iter()
        .map(|verdict| match verdict {
            WitnessVerdict::UnattestedMutation {
                observed,
                attested,
                retracted,
                ..
            } => *observed as i64 - *attested as i64 - *retracted as i64,
            _ => 0,
        })
        .sum();
    assert_eq!(residual, 2);
}

fn witness_intervention(conn: &Connection, table: &str, row_id: i64) -> InterventionRecord {
    let max = write::last_unpaired_observed_audit_id(conn, table, row_id)
        .unwrap()
        .expect("應有未成對 observed");
    let mut record = intervention(
        None,
        InterventionKind::BreakGlass,
        InterventionSourceKind::DetectedByWitness,
    );
    record.detection_key = Some(format!("mutation:{table}:{row_id}:{max}"));
    write::record_intervention(conn, &record, None).unwrap()
}

/// store 連線（open_path，有 TEMP 觸發器）與同一檔案的直連（無 TEMP 觸發器）。
fn store_and_direct() -> (
    tempfile::TempDir,
    thala_store::connection::StoreConnectionReceipt,
    Connection,
) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let store = thala_store::connection::open_path(&path).unwrap();
    store.execute_batch(common::BASE_SEED).unwrap();
    let direct = Connection::open(&path).unwrap();
    (directory, store, direct)
}

#[test]
fn m5_mut6_retraction_clears_residual_unretracted_still_blocks() {
    let (_directory, store, direct) = store_and_direct();
    let row = |id: &str| -> i64 {
        store
            .query_row(
                "SELECT rowid FROM claims WHERE claim_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
    };
    let (first, second) = (row("claim-1"), row("claim-2"));
    assert!(unattested(&store).is_empty());
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'a' WHERE claim_id = 'claim-1'",
            [],
        )
        .unwrap();
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'b' WHERE claim_id = 'claim-2'",
            [],
        )
        .unwrap();
    assert_eq!(unattested(&store).len(), 2);
    let first_detection = witness_intervention(&store, "claims", first);
    // 同一偵測重掃（detection_key 相同）不重寫列。
    let again =
        witness_intervention_with_key(&store, first_detection.detection_key.clone().unwrap());
    assert_eq!(again.id, first_detection.id);
    write::retract_intervention(&store, &first_detection.id, "so-9", "owner retract", 200).unwrap();
    let remaining = unattested(&store);
    assert_eq!(remaining.len(), 1, "{remaining:?}");
    assert!(
        matches!(&remaining[0], WitnessVerdict::UnattestedMutation { row_id, .. } if *row_id == second)
    );
    assert_eq!(
        facts::load_mutation_audit_retractions(&store)
            .unwrap()
            .len(),
        1
    );
    // 原介入列仍在、另列已沖銷。
    assert!(facts::load_intervention(&store, &first_detection.id)
        .unwrap()
        .is_some());
    assert_eq!(
        facts::load_intervention_retractions(&store).unwrap().len(),
        1
    );
    // 兩列皆沖銷 → 殘差 0。
    let second_detection = witness_intervention(&store, "claims", second);
    write::retract_intervention(&store, &second_detection.id, "so-10", "owner retract", 210)
        .unwrap();
    assert!(unattested(&store).is_empty());
    // 沖銷後同列再被直連 → 殘差 1 重新被報。
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'c' WHERE claim_id = 'claim-1'",
            [],
        )
        .unwrap();
    let reopened = unattested(&store);
    assert_eq!(reopened.len(), 1);
    assert!(
        matches!(&reopened[0], WitnessVerdict::UnattestedMutation { row_id, retracted, .. } if *row_id == first && *retracted == 1)
    );
    // 未綁已沖銷介入列的沖銷 → 觸發器拒（不能對非 witness 列沖銷）。
    let declared = write::record_intervention(
        &store,
        &intervention(
            Some(&ClaimId::from("claim-1")),
            InterventionKind::ManualRetry,
            InterventionSourceKind::MainAgentDeclared,
        ),
        None,
    )
    .unwrap();
    assert!(
        write::retract_intervention(&store, &declared.id, "so-11", "not a witness row", 220)
            .is_err()
    );
}

fn witness_intervention_with_key(conn: &Connection, key: String) -> InterventionRecord {
    let mut record = intervention(
        None,
        InterventionKind::BreakGlass,
        InterventionSourceKind::DetectedByWitness,
    );
    record.detection_key = Some(key);
    write::record_intervention(conn, &record, None).unwrap()
}

#[test]
fn m5_mut8_attest_helper_covers_every_writable_open_path() {
    let expected = thala_store::immutability::MUTATION_ATTEST_TABLES.len() as i64 * 3;
    assert_eq!(expected, 93);
    let temp_triggers = |conn: &Connection| {
        count(
            conn,
            "SELECT count(*) FROM sqlite_temp_master WHERE type = 'trigger'",
        )
    };
    let paired_insert = |conn: &Connection| {
        conn.execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq) VALUES ('mut8', 'intake_closed', 'installer', 'x', 1)",
            [],
        )
        .unwrap();
        let rows = count(conn, "SELECT count(*) FROM mutation_audit WHERE table_name = 'dispatch_gates' AND row_id = (SELECT rowid FROM dispatch_gates WHERE gate_id = 'mut8')");
        assert_eq!(rows, 2);
        assert!(unattested(conn).is_empty());
    };
    // open_in_memory
    let memory = open_in_memory().unwrap();
    assert_eq!(temp_triggers(&memory), expected);
    paired_insert(&memory);
    // open_migration（含 seed）
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let migration = thala_store::connection::open_for_migration(&path, None, None).unwrap();
    assert_eq!(temp_triggers(&migration), expected);
    paired_insert(&migration);
    drop(migration);
    // open_checked（寫入）
    let range = thala_domain::release::SchemaRangeRecord {
        readable_min: 6,
        readable_max: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        writable_min: 6,
        writable_max: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        migrates_to: None,
    };
    let writer = thala_store::connection::open_checked(&path, &range, true).unwrap();
    assert_eq!(temp_triggers(&writer), expected);
    writer
        .execute("DELETE FROM dispatch_gates WHERE gate_id = 'mut8'", [])
        .unwrap();
    assert!(unattested(&writer).is_empty());
    drop(writer);
    // open_checked（唯讀）不裝
    let reader = thala_store::connection::open_checked(&path, &range, false).unwrap();
    assert_eq!(temp_triggers(&reader), 0);
    drop(reader);
    let read_only = thala_store::connection::open_read_only(&path).unwrap();
    assert_eq!(temp_triggers(&read_only), 0);
    drop(read_only);
    // open_path（test-support）
    let other = directory.path().join("other.db");
    let opened = thala_store::connection::open_path(&other).unwrap();
    assert_eq!(temp_triggers(&opened), expected);
    paired_insert(&opened);
    drop(opened);

    // 靜態掃描：connection.rs 的每個 Connection::open* 呼叫都在開檔點表內，且 open_for_restore 之外皆呼叫 helper。
    let source = include_str!("../src/connection.rs");
    let mut functions = Vec::new();
    for (index, _) in source.match_indices("Connection::open") {
        let head = &source[..index];
        let function = head
            .rfind("\npub fn ")
            .max(head.rfind("\nfn "))
            .map(|start| {
                let rest = &head[start..];
                let rest = rest
                    .trim_start_matches("\npub fn ")
                    .trim_start_matches("\nfn ");
                rest.split(['(', '<']).next().unwrap().to_owned()
            })
            .unwrap();
        functions.push(function);
    }
    let allowed = BTreeSet::from([
        "open_in_memory",
        "open_checked",
        "open_migration",
        "open_for_restore",
        "open_path",
        "open_read_only",
    ]);
    for function in &functions {
        assert!(
            allowed.contains(function.as_str()),
            "未登記的開檔點：{function}"
        );
    }
    for writable in [
        "open_in_memory",
        "open_checked",
        "open_migration",
        "open_path",
    ] {
        let start = source.find(&format!("fn {writable}(")).unwrap();
        let end = source[start + 1..]
            .find("\npub fn ")
            .or_else(|| source[start + 1..].find("\nfn "))
            .map_or(source.len(), |offset| start + 1 + offset);
        assert!(
            source[start..end].contains("install_mutation_attest("),
            "{writable} 未呼叫 helper"
        );
    }
    let restore_start = source.find("fn open_for_restore(").unwrap();
    let restore_end = restore_start + source[restore_start + 1..].find("\npub fn ").unwrap();
    assert!(!source[restore_start..restore_end].contains("install_mutation_attest("));
    // open_for_restore 的 production 呼叫端（release.rs）不得對其連線執行資料 DML。
    let release = include_str!("../../thala-daemon/src/release.rs");
    let production = release.split("#[cfg(test)]").next().unwrap();
    for (index, _) in production.match_indices("open_for_restore(") {
        let window = &production[index..production.len().min(index + 1_200)];
        let statement_end = window.find("\n    }").unwrap_or(window.len());
        let body = &window[..statement_end];
        for dml in ["INSERT INTO", "UPDATE ", "DELETE FROM"] {
            assert!(
                !body.contains(dml),
                "open_for_restore 連線執行 {dml}：{body}"
            );
        }
    }
}

#[test]
fn m5_mut9_compact_digest_matches_canonical_rows_and_keeps_tail() {
    let (_directory, store, _direct) = store_and_direct();
    for n in 0..20 {
        store
            .execute(
                "UPDATE claims SET issue_ref=?1 WHERE claim_id='claim-1'",
                [n.to_string()],
            )
            .unwrap();
    }
    let rows = store
        .prepare(
            "SELECT audit_id, table_name, row_id, op, kind FROM mutation_audit ORDER BY audit_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let rollup = write::compact_mutation_audit(&store, 3, 100)
        .unwrap()
        .unwrap();
    // 保留奇數筆時，不能拆開相鄰的一對。
    let covered = &rows[..rows.len() - 4];
    assert_eq!(rollup.rows_digest, Digest::of(covered));
    assert_eq!(rollup.row_count as usize, covered.len());
    assert_eq!(rollup.last_audit_id, covered.last().unwrap().0);
    assert_eq!(rollup.per_table.values().sum::<u64>(), rollup.row_count);
    let max_before = rows.last().unwrap().0;
    assert_eq!(
        count(
            &store,
            &format!("SELECT count(*) FROM mutation_audit WHERE audit_id <= {max_before}")
        ),
        4
    );
    // 封存更新 state_witness 也要留下成對的稽核列。
    assert_eq!(
        count(&store, &format!("SELECT count(*) FROM mutation_audit WHERE audit_id > {max_before} AND table_name='state_witness'")),
        2
    );
}

#[test]
fn m5_mut9_rollup_only_balanced_ranges_without_active_freeze() {
    let (_directory, store, direct) = store_and_direct();
    // 只測 audit 封存；既有非執行資料刻意保留歷史 None。
    let mut freeze = sample_freeze("org/repo");
    freeze.measurement_input = None;
    freeze.freeze_digest = freeze_digest(&freeze);
    write::install_measurement_freeze(&store, &freeze, 10).unwrap();
    // active 凍結期間 → REFUSED；直接 INSERT rollup → 觸發器拒。
    assert!(is_refused(write::compact_mutation_audit(&store, 0, 20)));
    assert!(direct
        .execute(
            "INSERT INTO mutation_audit_rollups(first_audit_id, last_audit_id, row_count, per_table_json, rows_digest, recorded_unix, recorded_seq)
             VALUES (1, 2, 2, '{}', ?1, 1, 1)",
            ["0".repeat(64)],
        )
        .is_err());
    write::supersede_measurement_freeze(&store, "trial over").unwrap();
    // 中段製造一筆未成對列（直連），之後再加成對列。
    let paired_end = count(&store, "SELECT max(audit_id) FROM mutation_audit");
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'x' WHERE claim_id = 'claim-1'",
            [],
        )
        .unwrap();
    let unpaired = count(&store, "SELECT max(audit_id) FROM mutation_audit");
    store
        .execute(
            "UPDATE claims SET issue_ref = 'y' WHERE claim_id = 'claim-2'",
            [],
        )
        .unwrap();
    let verdicts_before = unattested(&store);
    assert_eq!(verdicts_before.len(), 1);
    let rollup = write::compact_mutation_audit(&store, 0, 30)
        .unwrap()
        .expect("合格範圍");
    // 只涵蓋未成對列之前的成對前綴。
    assert_eq!(rollup.last_audit_id, paired_end);
    assert_eq!(
        rollup.row_count as i64,
        paired_end - rollup.first_audit_id + 1
    );
    assert_eq!(
        count(
            &store,
            &format!("SELECT count(*) FROM mutation_audit WHERE audit_id <= {paired_end}")
        ),
        0
    );
    assert_eq!(
        count(
            &store,
            &format!("SELECT count(*) FROM mutation_audit WHERE audit_id = {unpaired}")
        ),
        1
    );
    let residuals = |verdicts: Vec<WitnessVerdict>| -> Vec<(String, i64, i64)> {
        verdicts
            .into_iter()
            .filter_map(|verdict| match verdict {
                WitnessVerdict::UnattestedMutation {
                    table,
                    row_id,
                    observed,
                    attested,
                    retracted,
                } => Some((
                    table,
                    row_id,
                    observed as i64 - attested as i64 - retracted as i64,
                )),
                _ => None,
            })
            .collect()
    };
    assert_eq!(residuals(unattested(&store)), residuals(verdicts_before));
    // 再壓縮：最小列就是未成對列 → 沒有合格範圍。
    assert!(write::compact_mutation_audit(&store, 0, 40)
        .unwrap()
        .is_none());
    // rollup 不可刪改；範圍外列不可刪。
    assert!(direct
        .execute("DELETE FROM mutation_audit_rollups", [])
        .is_err());
    assert!(direct
        .execute(
            &format!("DELETE FROM mutation_audit WHERE audit_id = {unpaired}"),
            []
        )
        .is_err());
    assert_eq!(
        facts::load_mutation_audit_rollups(&store).unwrap(),
        vec![rollup]
    );
}

// ---- F-RSV4、F-PAR5、F-PAR10、F-QUE4 ----

#[test]
fn reservation_audit_counts_each_ledger_entry_once_for_a_shared_id() {
    let conn = common::seeded();
    par_job(&conn, "claim-2", "job-2", 2, 3);
    conn.execute_batch(
        "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq)
           VALUES ('e1','b-1','res-1','reserve',10,10),
                  ('e2','b-1','res-1','release',3,11),
                  ('e3','b-1','res-2','reserve',5,12);
         INSERT INTO subscription_reservations
           (job_id,attempt,subscription,slot,quota_pct,ledger_reservation_id,reserved_seq)
           VALUES ('job-1',1,'z',0,10,'res-1',7), ('job-2',1,'a',1,10,'res-1',8);",
    )
    .unwrap();
    for reverse in [false, true] {
        conn.pragma_update(None, "reverse_unordered_selects", reverse)
            .unwrap();
        let first: String = conn.query_row(
            "SELECT subscription FROM subscription_reservations WHERE ledger_reservation_id='res-1'",
            [],
            |row| row.get(0),
        ).unwrap();
        let audit = facts::load_reservation_audit(&conn, 100).unwrap();
        assert_eq!(audit.len(), 2);
        let subscription = audit.iter().find(|view| view.scope == first).unwrap();
        assert_eq!(subscription.reserved_total, 10);
        assert_eq!(subscription.released_total, 3);
        let claim = audit.iter().find(|view| view.scope == "claim").unwrap();
        assert_eq!(claim.reserved_total, 5);
    }
}

#[test]
fn reservation_audit_counts_overlaps_but_not_touching_or_empty_intervals() {
    let conn = common::seeded();
    conn.execute(
        "INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq)
         VALUES ('e1','b-1','res-1','reserve',10,10)",
        [],
    )
    .unwrap();
    par_job(&conn, "claim-1", "first", 1, 3);
    par_job(&conn, "claim-1", "next", 3, 7);
    par_job(&conn, "claim-2", "empty", 4, 4);
    par_job(&conn, "claim-2", "reversed", 5, 1);
    let peak = || facts::load_reservation_audit(&conn, 100).unwrap()[0].slots_peak;
    assert_eq!(peak(), 1);
    par_job(&conn, "claim-2", "overlap", 2, 5);
    assert_eq!(peak(), 2);
}

#[test]
fn reservation_audit_reports_the_same_subscription_column_for_invalid_types() {
    let conn = common::seeded();
    conn.execute_batch(
        "INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq)
           VALUES ('e1','b-1','res-1','reserve',10,10);
         INSERT INTO subscription_reservations
           (job_id,attempt,subscription,slot,quota_pct,ledger_reservation_id,reserved_seq)
           VALUES ('job-1',1,x'80',0,10,'res-1',7);",
    )
    .unwrap();
    let error = facts::load_reservation_audit(&conn, 100).unwrap_err();
    let StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
        6,
        name,
        rusqlite::types::Type::Blob,
    )) = error
    else {
        panic!("{error:?}");
    };
    assert_eq!(
        name,
        "(SELECT s.subscription FROM subscription_reservations s WHERE s.ledger_reservation_id = l.reservation_id)"
    );
}

#[test]
fn s12a_reservation_audit_no_double_settle_across_restart() {
    let conn = common::seeded();
    let entry = |id: &str, kind: &str, amount: i64, key: Option<&str>, seq: i64| {
        conn.execute(
            "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq)
             VALUES (?1, 'b-1', 'res-1', ?2, ?3, CASE WHEN ?2 IN ('settle') THEN 'job-1' END, CASE WHEN ?2 IN ('settle') THEN 1 END, ?4, ?5)",
            params![id, kind, amount, key, seq],
        )
        .unwrap();
    };
    entry("e1", "reserve", 10, None, 10);
    entry("e2", "settle", 4, Some("k1"), 11);
    let clean = facts::load_reservation_audit(&conn, 100).unwrap();
    assert!(
        clean.iter().all(|view| view.double_settled.is_empty()),
        "{clean:?}"
    );
    entry("e3", "settle", 4, Some("k2"), 12);
    let audit = facts::load_reservation_audit(&conn, 100).unwrap();
    assert!(
        audit
            .iter()
            .any(|view| view.double_settled == vec!["res-1".to_owned()]),
        "{audit:?}"
    );
}

fn par_seed(conn: &Connection, claims: &[&str]) {
    let freeze = sample_freeze("org/repo");
    write::install_measurement_freeze(conn, &freeze, 500).unwrap();
    conn.execute_batch(
        "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq) VALUES ('par-spec', 1, '{}', 'd', 1);
         INSERT INTO workflows(workflow_identity, kind, version, definition_json) VALUES ('par-wf', 'generate_select', 1, '{\"params\":{\"generate_select\":{\"selection\":{\"selector\":\"select\"}}}}');",
    )
    .unwrap();
    for claim in claims {
        conn.execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id,
               spec_version, workflow_identity, authorization_version, created_seq)
             VALUES (?1, ?1, NULL, NULL, 'org/repo', 'm5-trial', 'par-spec', 1, 'par-wf', 1, 2)",
            [claim],
        )
        .unwrap();
        let mut authorization = ClaimFactsBuilder::new(claim).build().authorization;
        authorization.measurement_freeze = Some(freeze.freeze_digest);
        write::insert_authorization_version(conn, &ClaimId::from(*claim), 1, &authorization)
            .unwrap();
        conn.execute(
            "INSERT INTO claim_clock(claim_id,submitted_unix) VALUES (?1,1000)",
            [claim],
        )
        .unwrap();
    }
}

fn par_job(conn: &Connection, claim: &str, job: &str, start: i64, end: i64) {
    conn.execute(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
           stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
           generation, state, is_current, terminal_collected, created_seq, launched_unix)
         VALUES (?1, 1, ?2, CASE WHEN ?1 LIKE 'selector%' THEN 'select' ELSE 'build' END, 'builder', 'claude', 'haiku', 'bash', 'd', 'd', '{}', 'd', 'r', 0, 'terminal', 1, 0, 3, ?3)",
        params![job, claim, start],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO job_result_clock(job_id, attempt, terminal_unix) VALUES (?1, 1, ?2)",
        params![job, end],
    )
    .unwrap();
}

#[test]
fn s12a_parallel_window_requires_three_active_jobs_thirty_minutes() {
    let freeze = sample_freeze("org/repo");
    // 29 分鐘 → 不算
    let short = open_fixture_in_memory().unwrap();
    par_seed(&short, &["a", "b", "c"]);
    for claim in ["a", "b", "c"] {
        par_job(&short, claim, &format!("{claim}-1"), 1_000, 1_000 + 29 * 60);
    }
    assert!(facts::load_parallel_windows(&short, &freeze, 10_000)
        .unwrap()
        .is_empty());
    // 31 分鐘 → 一個時段，min 3
    let long = open_fixture_in_memory().unwrap();
    par_seed(&long, &["a", "b", "c"]);
    for claim in ["a", "b", "c"] {
        par_job(&long, claim, &format!("{claim}-1"), 1_000, 1_000 + 31 * 60);
    }
    let windows = facts::load_parallel_windows(&long, &freeze, 10_000).unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].min_concurrent_claims, 3);
    assert_eq!(windows[0].claims.len(), 3);
    assert!(!windows[0].certified, "沒有探針與摘要的並行不得 certified");
    // 3 claim 皆 awaiting（無 active job）→ 不算
    let awaiting = open_fixture_in_memory().unwrap();
    par_seed(&awaiting, &["a", "b", "c"]);
    assert!(facts::load_parallel_windows(&awaiting, &freeze, 10_000)
        .unwrap()
        .is_empty());
}

#[test]
fn s12a_parallel_window_tolerates_frozen_gap() {
    let freeze = sample_freeze("org/repo");
    let build = |gap: i64, awaiting: bool| {
        let conn = open_fixture_in_memory().unwrap();
        par_seed(&conn, &["a", "b", "c"]);
        for claim in ["a", "b", "c"] {
            // 每張 claim 三個 job，中間兩段空檔。
            let mut start = 1_000;
            for index in 0..3 {
                let end = start + 11 * 60;
                par_job(&conn, claim, &format!("{claim}-{index}"), start, end);
                start = end + gap;
            }
        }
        if awaiting {
            conn.execute(
                "INSERT INTO approval_waits(claim_id, ship_candidate_id, opened_unix, opened_seq) VALUES ('a', 's', ?1, 9)",
                [1_000 + 11 * 60 + 10],
            )
            .unwrap();
        }
        facts::load_parallel_windows(&conn, &freeze, 100_000).unwrap()
    };
    assert_eq!(build(300, false).len(), 1);
    assert!(build(301, false).is_empty());
    assert!(build(300, true).is_empty());
}

#[test]
fn s12a_queue_telemetry_counts_resync_and_wait() {
    // 半邊：F-QUE1 的 daemon 資料由 WP7 產生；store 端以等價列驗計數口徑。
    let conn = common::seeded();
    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, repo, target_branch, expected_source_commit,
           expected_target_commit, requested_seq)
         VALUES ('op-resync', 'claim-2', 'resync', 'org/repo', 'main', 'src', 'tgt', 10);
         INSERT INTO decisions(decision_id, claim_id, kind, content_json, source_candidate_id, origin, created_seq)
           VALUES ('fa-1', 'claim-1', 'final_approval', '{}', 'cand-1', 'main_agent_cli', 20);",
    )
    .unwrap();
    let telemetry = facts::load_queue_telemetry(&conn).unwrap();
    let view = telemetry
        .iter()
        .find(|view| view.repo == "org/repo")
        .unwrap();
    assert_eq!(view.resync_operations, 1);
    assert_eq!(view.re_approvals, 0);
}

// ---- F-TIER7、F-SHD6、F-JPV10、F-RQ6、F-RQ8 ----

#[test]
fn s16_tier_set_loaded_once_per_revision() {
    let conn = open_fixture_in_memory().unwrap();
    let set = thala_domain::capability::CapabilityTierSetRecord {
        revision: "tier-1".into(),
        entries: vec![thala_domain::capability::ModelCapabilityRecord {
            agent_model: thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            tier: thala_domain::capability::CapabilityTierKind::Tier1,
            evidence_source: thala_domain::capability::CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "r1".into(),
        }],
    };
    let mut inserted = 0;
    for restart in 0..3 {
        if write::record_capability_tier_set(&conn, &set, 100 + restart).unwrap() {
            inserted += 1;
        }
    }
    assert_eq!(inserted, 1);
    assert_eq!(count(&conn, "SELECT count(*) FROM capability_tier_sets"), 1);
    let mut changed = set.clone();
    changed.entries[0].evidence_revision = "r2".into();
    assert!(is_refused(write::record_capability_tier_set(
        &conn, &changed, 200
    )));
    assert_eq!(facts::load_capability_tier_sets(&conn).unwrap(), vec![set]);
}

fn shadow_input(
    claim: &ClaimId,
    index: usize,
    actual: serde_json::Value,
) -> thala_domain::capability::ShadowInputRecord {
    let request = thala_domain::judgment::JudgmentRequest {
        point: thala_domain::judgment::JudgmentPoint::AgentModelSelection,
        claim: Some(claim.clone()),
        input: thala_domain::judgment::JudgmentInput::AgentSelection {
            persona: thala_domain::persona::Persona::Builder,
            eligible: vec![thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: format!("haiku-{index}"),
            }],
        },
    };
    thala_domain::capability::ShadowInputRecord {
        id: String::new(),
        claim: claim.clone(),
        job: None,
        request_digest: Digest::of(&request),
        request,
        actual,
        feature_schema_revision: "f1".into(),
        recorded_unix: 100,
        recorded_seq: Seq(0),
    }
}

fn provider_call(
    shadow: &str,
    attempt: u32,
    outcome: thala_domain::judgment_provider::JudgmentCallOutcomeKind,
) -> thala_domain::judgment_provider::JudgmentProviderCallRecord {
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind as Outcome;
    let offline = matches!(outcome, Outcome::PayloadRefused | Outcome::Expired);
    thala_domain::judgment_provider::JudgmentProviderCallRecord {
        call_id: String::new(),
        provider_id: "jev".into(),
        kind: thala_domain::judgment_provider::JudgmentProviderKind::Jev,
        shadow: shadow.into(),
        attempt,
        outcome,
        http_status: if offline {
            None
        } else if outcome == Outcome::HttpError {
            Some(500)
        } else {
            None
        },
        started_unix_ms: 1_000 + u64::from(attempt),
        finished_unix_ms: 1_100 + u64::from(attempt),
        local_addr: None,
        proxy_event: None,
        endpoint_host: "api.typesafe.ai".into(),
        model: "jev-latest".into(),
        input_tokens: None,
        output_tokens: None,
        cost_micros: if offline { 0 } else { 5 },
        cost_estimated: !offline,
        deferral: (outcome == Outcome::Expired).then_some(
            thala_domain::judgment_provider::JudgmentCallDeferralReason::CredentialMissing,
        ),
        recorded_seq: Seq(0),
    }
}

fn qualification() -> thala_domain::judgment::QualificationKey {
    thala_domain::judgment::QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "d".into(),
        dataset_rev: "x".into(),
    }
}

#[test]
fn x8_shadow_audit_lists_coverage_and_disagreement() {
    // 半邊：記錄點與 worker 由 WP14 交付；store 端驗計數口徑。
    let (conn, facts, budget) = seeded_m3(20);
    for index in 0..10 {
        let dispatch = dispatch_record(&facts, &budget, &format!("shd-{index}"), 1);
        write::dispatch_job(&conn, &dispatch, 100, 10).unwrap();
    }
    let mut shadows = Vec::new();
    for index in 0..9 {
        let input = write::record_shadow_input(
            &conn,
            &shadow_input(&facts.claim.id, index, serde_json::json!("haiku")),
        )
        .unwrap()
        .unwrap();
        shadows.push(input.id);
    }
    // 7 個結果：5 一致、2 不一致
    for (index, shadow) in shadows.iter().take(7).enumerate() {
        use thala_domain::judgment_provider::JudgmentCallOutcomeKind as Outcome;
        let mut call = provider_call(shadow, 1, Outcome::Answer);
        call.http_status = Some(200);
        let event = write::record_judgment_proxy_event(
            &conn,
            &thala_domain::judgment_provider::JudgmentProxyEventRecord {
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
        call.local_addr = Some(event.peer_addr.clone());
        call.proxy_event = Some(event.event_id.clone());
        let answer = if index < 5 { "haiku" } else { "sonnet" };
        let result = thala_domain::capability::ShadowResultRecord {
            shadow: shadow.clone(),
            provider_id: "jev".into(),
            final_call: String::new(),
            requested: qualification(),
            reply: thala_domain::judgment::JudgmentReply::Answer {
                value: serde_json::json!(answer),
                qualification: qualification(),
            },
            agrees: Some(true),
            evaluated_unix: 200,
            recorded_seq: Seq(0),
        };
        write::record_judgment_shadow_result(&conn, &call, &result).unwrap();
    }
    let audit = facts::load_shadow_audit(&conn).unwrap();
    let selection = audit
        .iter()
        .find(|view| view.point == thala_domain::judgment::JudgmentPoint::AgentModelSelection)
        .unwrap();
    assert_eq!(selection.decisions_total, 10);
    assert_eq!(selection.inputs_recorded, 9);
    assert_eq!(selection.missing_inputs, 1);
    assert_eq!(selection.results_recorded, 7);
    assert_eq!(selection.agreements, 5);
    assert_eq!(selection.disagreements, 2);
    assert_eq!(selection.pending_results, 2);
    assert_eq!(selection.provider_calls, 7);
}

#[test]
fn shadow_audit_counts_pending_inputs_once_with_multiple_providers() {
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply};
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind;

    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let item = frozen(
        submission(
            "shadow-audit",
            workflow_fixture("sud"),
            Some("#7"),
            "m5-trial",
        ),
        &freeze,
    );
    let claim = submit(
        &conn,
        &item,
        &SubmitPlacementRecord::default(),
        &registry(&[7]),
    )
    .unwrap();
    let input = |index| {
        write::record_shadow_input(&conn, &shadow_input(&claim, index, serde_json::json!("a")))
            .unwrap()
            .unwrap()
    };
    let first = input(0);
    input(1);
    for provider in ["first", "second"] {
        let mut call = provider_call(&first.id, 0, JudgmentCallOutcomeKind::Expired);
        call.provider_id = provider.into();
        let result = thala_domain::capability::ShadowResultRecord {
            shadow: first.id.clone(),
            provider_id: call.provider_id.clone(),
            final_call: String::new(),
            requested: qualification(),
            reply: JudgmentReply::Unavailable,
            agrees: None,
            evaluated_unix: 300,
            recorded_seq: Seq(0),
        };
        write::record_judgment_shadow_result(&conn, &call, &result).unwrap();
    }
    let read = |c: &Connection| {
        [
            facts::load_shadow_audit(c).unwrap(),
            facts::load_shadow_audit_for_freeze(c, &freeze.freeze_digest).unwrap(),
        ]
    };
    let separate = read(&conn);
    let tx = conn.unchecked_transaction().unwrap();
    let grouped = read(&tx);
    assert_eq!(grouped, separate);
    for audit in grouped {
        let view = audit
            .iter()
            .find(|row| row.point == JudgmentPoint::AgentModelSelection)
            .unwrap();
        assert_eq!((view.inputs_recorded, view.pending_results), (2, 1));
        assert_eq!((view.results_recorded, view.unavailable), (2, 2));
        assert_eq!((view.agreements, view.disagreements), (0, 0));
    }
}

#[test]
fn plan_and_shadow_preserve_canonical_bytes_and_digests() {
    use thala_domain::digest::canonical_json;
    let (conn, facts, _) = seeded_m3(2);
    let mut plan = facts.plan.unwrap();
    plan.revision += 1;
    write::insert_plan(&conn, &plan).unwrap();
    let pair = |sql: &str| {
        conn.query_row(sql, [], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .unwrap()
    };
    let (text, digest) =
        pair("SELECT content_json, content_digest FROM plans ORDER BY created_seq DESC LIMIT 1");
    assert_eq!(text.as_bytes(), canonical_json(&plan));
    assert_eq!(digest, Digest::of(&plan).to_string());

    let mut input = shadow_input(&facts.claim.id, 0, serde_json::json!("haiku"));
    let request = &input.request;
    write::record_shadow_input(&conn, &input).unwrap().unwrap();
    let (text, digest) = pair("SELECT request_json, request_digest FROM judgment_shadow_inputs");
    assert_eq!(text.as_bytes(), canonical_json(request));
    assert_eq!(digest, Digest::of(request).to_string());
    let before = facts_seq(&conn);
    input.request_digest = Digest::of("mismatch");
    assert!(
        matches!(write::record_shadow_input(&conn, &input), Err(thala_store::connection::StoreError::InvalidData(ref detail))
        if detail == "shadow request_digest 與 request 不符")
    );
    assert_eq!(facts_seq(&conn), before);
}

#[test]
fn repeated_shadow_writes_observe_new_triggers_and_rollback() {
    let (conn, facts, _) = seeded_m3(2);
    let input = |index| shadow_input(&facts.claim.id, index, serde_json::json!("haiku"));
    let first = write::record_shadow_input(&conn, &input(0))
        .unwrap()
        .unwrap();
    assert!(write::record_shadow_input(&conn, &input(0))
        .unwrap()
        .is_none());
    let before = facts_seq(&conn);

    // 同一條連線上的預備陳述式仍須執行後加的觸發器，失敗時連同序號回滾。
    conn.execute_batch(
        "CREATE TEMP TRIGGER reject_shadow BEFORE INSERT ON main.judgment_shadow_inputs
         BEGIN SELECT RAISE(ABORT, 'reject_shadow'); END;",
    )
    .unwrap();
    let error = write::record_shadow_input(&conn, &input(1)).unwrap_err();
    assert!(matches!(error, StoreError::Sqlite(_)));
    assert!(error.to_string().contains("reject_shadow"));
    assert_eq!(facts_seq(&conn), before);
    conn.execute_batch("DROP TRIGGER temp.reject_shadow")
        .unwrap();
    let second = write::record_shadow_input(&conn, &input(1))
        .unwrap()
        .unwrap();
    assert_eq!(facts_seq(&conn), before + 1);
    assert_eq!(facts::load_shadow_inputs(&conn).unwrap(), [first, second]);

    // 參數越界與表格欄位錯誤同時出現時，仍然先回報參數。
    conn.execute_batch("CREATE TEMP TABLE judgment_shadow_inputs(other INTEGER)")
        .unwrap();
    let mut invalid = input(2);
    invalid.recorded_unix = u64::MAX;
    assert!(matches!(
        write::record_shadow_input(&conn, &invalid),
        Err(StoreError::InvalidData(_))
    ));
    assert_eq!(facts_seq(&conn), before + 1);
}

#[test]
fn shadow_writes_assign_returned_ids_and_reject_negative_sequences_before_commit() {
    use thala_domain::judgment::JudgmentReply;
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind;

    let (conn, facts, _) = seeded_m3(2);
    let mut input = shadow_input(
        &facts.claim.id,
        0,
        serde_json::json!({"選擇": ["甲", "乙"]}),
    );
    input.id = "supplied".into();
    input.recorded_seq = Seq(u64::MAX);
    // 暫存表只遮住序號來源，讓 INSERT 成功後的序號轉換失敗。交易必須連同該列一起回滾。
    conn.execute_batch(
        "CREATE TEMP TABLE sequence(name TEXT PRIMARY KEY, next INTEGER NOT NULL);
         INSERT INTO sequence VALUES ('facts', -1);",
    )
    .unwrap();
    assert!(matches!(
        write::record_shadow_input(&conn, &input),
        Err(StoreError::InvalidData(ref message)) if message == "facts 序號為負值"
    ));
    assert_eq!(facts_seq(&conn), -2);
    assert!(facts::load_shadow_inputs(&conn).unwrap().is_empty());
    conn.execute_batch("DROP TABLE temp.sequence").unwrap();

    let seq = u64::try_from(facts_seq(&conn)).unwrap() + 1;
    let saved = write::record_shadow_input(&conn, &input).unwrap().unwrap();
    input.id = format!("shadow-{seq}");
    input.recorded_seq = Seq(seq);
    assert_eq!(saved, input);
    let mut call = provider_call(&saved.id, 0, JudgmentCallOutcomeKind::Expired);
    call.call_id = "supplied".into();
    call.recorded_seq = Seq(u64::MAX);
    let mut result = thala_domain::capability::ShadowResultRecord {
        shadow: saved.id,
        provider_id: call.provider_id.clone(),
        final_call: "supplied".into(),
        requested: qualification(),
        reply: JudgmentReply::Unavailable,
        agrees: Some(true),
        evaluated_unix: u64::MAX,
        recorded_seq: Seq(u64::MAX),
    };
    assert!(matches!(
        write::record_judgment_shadow_result(&conn, &call, &result),
        Err(StoreError::InvalidData(_))
    ));
    assert_eq!(facts_seq(&conn), seq as i64);
    assert!(facts::load_judgment_provider_calls(&conn)
        .unwrap()
        .is_empty());
    result.evaluated_unix = 200;
    let saved = write::record_judgment_shadow_result(&conn, &call, &result).unwrap();
    call.call_id = format!("jpc-{}", seq + 1);
    call.recorded_seq = Seq(seq + 1);
    result.final_call = call.call_id.clone();
    result.agrees = None;
    result.recorded_seq = Seq(seq + 2);
    assert_eq!(saved, (call, result));
}

#[test]
fn shadow_result_checks_column_types_before_tags_and_json() {
    use thala_domain::judgment::JudgmentReply;
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind;

    let (conn, facts, _) = seeded_m3(2);
    let input = shadow_input(&facts.claim.id, 0, serde_json::json!("haiku"));
    let saved = write::record_shadow_input(&conn, &input).unwrap().unwrap();
    let call = provider_call(&saved.id, 0, JudgmentCallOutcomeKind::Expired);
    let result = thala_domain::capability::ShadowResultRecord {
        shadow: saved.id,
        provider_id: call.provider_id.clone(),
        final_call: String::new(),
        requested: qualification(),
        reply: JudgmentReply::Unavailable,
        agrees: None,
        evaluated_unix: 200,
        recorded_seq: Seq(0),
    };
    let record = || write::record_judgment_shadow_result(&conn, &call, &result);
    let seq = facts_seq(&conn);
    conn.execute_batch(
        "CREATE TEMP TABLE judgment_shadow_inputs AS
            SELECT shadow_id, 'bad_point' AS point, x'FF' AS actual_json
            FROM main.judgment_shadow_inputs;",
    )
    .unwrap();
    assert!(matches!(
        record(),
        Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
            1,
            _,
            _
        )))
    ));
    conn.execute_batch("UPDATE temp.judgment_shadow_inputs SET actual_json = '{';")
        .unwrap();
    assert!(
        matches!(record(), Err(StoreError::Json(error)) if error.to_string().contains("bad_point"))
    );
    conn.execute_batch("UPDATE temp.judgment_shadow_inputs SET point = 'agent_model_selection';")
        .unwrap();
    assert!(matches!(record(), Err(StoreError::Json(error)) if error.is_eof()));
    assert_eq!(facts_seq(&conn), seq);
    assert!(facts::load_judgment_provider_calls(&conn)
        .unwrap()
        .is_empty());
    conn.execute_batch("DROP TABLE temp.judgment_shadow_inputs;")
        .unwrap();
    record().unwrap();
}

#[test]
fn shadow_input_scans_keep_order_limit_and_column_error_priority() {
    let (conn, facts, _) = seeded_m3(2);
    let expected: Vec<_> = (0..2)
        .map(|i| {
            let input = shadow_input(
                &facts.claim.id,
                i,
                serde_json::json!({"value": "測試".repeat(8192)}),
            );
            write::record_shadow_input(&conn, &input).unwrap().unwrap()
        })
        .collect();
    // 分別破壞第一筆內容和第二筆欄位型別。暫存表不動原有的 append-only 觸發器。
    conn.execute_batch(
        "CREATE TEMP TABLE judgment_shadow_inputs AS
            SELECT * FROM main.judgment_shadow_inputs ORDER BY recorded_seq DESC;",
    )
    .unwrap();
    let all = || facts::load_shadow_inputs(&conn);
    let pending = |limit| facts::load_unconverged_shadow_inputs(&conn, "jev", limit);
    assert_eq!(all().unwrap(), expected);
    assert_eq!(pending(1).unwrap(), expected[..1]);
    assert!(pending(0).unwrap().is_empty());
    conn.execute(
        "UPDATE temp.judgment_shadow_inputs SET actual_json = '{' WHERE shadow_id=?1",
        [&expected[0].id],
    )
    .unwrap();
    assert!(matches!(all(), Err(StoreError::Json(_))));
    conn.execute(
        "UPDATE temp.judgment_shadow_inputs SET recorded_unix = 'invalid' WHERE shadow_id=?1",
        [&expected[1].id],
    )
    .unwrap();
    assert!(matches!(pending(1), Err(StoreError::Json(_))));
    for result in [all(), pending(2)] {
        assert!(matches!(
            result,
            Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
                8,
                _,
                _
            )))
        ));
    }
}

#[test]
fn unordered_shadow_scan_keeps_the_same_pending_inputs_at_the_limit() {
    let (conn, sample, _) = seeded_m3(2);
    for index in 0..4 {
        let input = shadow_input(&sample.claim.id, index, serde_json::json!({"index": index}));
        write::record_shadow_input(&conn, &input).unwrap().unwrap();
    }
    conn.pragma_update(None, "reverse_unordered_selects", true)
        .unwrap();
    let scan = |limit| {
        let mut inputs = Vec::new();
        facts::visit_unconverged_shadow_inputs_unordered(&conn, "jev", limit, &mut |input| {
            inputs.push(input)
        })?;
        inputs.sort_unstable_by_key(|input| input.recorded_seq);
        Ok::<_, StoreError>(inputs)
    };
    for limit in [0, 1, 3, 4, u32::MAX] {
        assert_eq!(
            scan(limit).unwrap(),
            facts::load_unconverged_shadow_inputs(&conn, "jev", limit).unwrap()
        );
    }
    conn.execute_batch(
        "CREATE TEMP TABLE judgment_shadow_inputs AS SELECT * FROM main.judgment_shadow_inputs;
         UPDATE judgment_shadow_inputs SET request_json='{' WHERE recorded_seq =
            (SELECT max(recorded_seq) FROM judgment_shadow_inputs);",
    )
    .unwrap();
    assert_eq!(scan(3).unwrap().len(), 3);
    assert!(matches!(scan(u32::MAX), Err(StoreError::Json(_))));
}

#[test]
fn judgment_calls_for_shadow_preserve_order_and_filter_both_keys() {
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind as Outcome;
    let (conn, sample, _) = seeded_m3(2);
    let mut inputs = Vec::new();
    for i in 0..2 {
        let input = write::record_shadow_input(
            &conn,
            &shadow_input(&sample.claim.id, i, serde_json::json!("haiku")),
        )
        .unwrap()
        .unwrap();
        for attempt in 1..=2 {
            write::record_judgment_provider_call(
                &conn,
                &provider_call(&input.id, attempt, Outcome::Timeout),
            )
            .unwrap();
        }
        inputs.push(input);
    }
    let calls = facts::load_judgment_provider_calls(&conn).unwrap();
    let selected = |shadow: &str, provider: &str| {
        facts::load_judgment_calls_for_shadow(&conn, shadow, provider).unwrap()
    };
    assert_eq!(selected(&inputs[0].id, "jev"), calls[..2]);
    assert_eq!(selected(&inputs[1].id, "jev"), calls[2..]);
    assert!(selected(&inputs[0].id, "other").is_empty());
    assert!(selected("unknown", "jev").is_empty());
    conn.execute_batch(
        "CREATE TEMP TABLE judgment_provider_calls AS
             SELECT * FROM main.judgment_provider_calls ORDER BY recorded_seq DESC;",
    )
    .unwrap();
    assert_eq!(selected(&inputs[0].id, "jev"), calls[..2]);
}

#[test]
fn judgment_provider_ids_are_unique_and_still_check_every_call() {
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind as Outcome;
    let (conn, sample, _) = seeded_m3(2);
    let input = write::record_shadow_input(
        &conn,
        &shadow_input(&sample.claim.id, 1, serde_json::json!("haiku")),
    )
    .unwrap()
    .unwrap();
    for attempt in 1..=3 {
        let mut call = provider_call(&input.id, attempt, Outcome::Timeout);
        if attempt == 2 {
            call.provider_id = "另一個".into();
        }
        write::record_judgment_provider_call(&conn, &call).unwrap();
    }
    let ids = || facts::load_judgment_provider_ids(&conn);
    assert_eq!(
        ids().unwrap(),
        BTreeSet::from(["jev".into(), "另一個".into()])
    );
    conn.execute_batch(
        "CREATE TEMP TABLE judgment_provider_calls AS
         SELECT * FROM main.judgment_provider_calls ORDER BY recorded_seq;",
    )
    .unwrap();
    // 第三筆的 provider 已出現過，仍須逐欄檢查這筆呼叫。
    for update in [
        "UPDATE temp.judgment_provider_calls SET outcome='?' WHERE attempt=3",
        "UPDATE temp.judgment_provider_calls SET outcome='timeout', cost_micros=-1 WHERE attempt=3",
        "UPDATE temp.judgment_provider_calls SET model=x'80' WHERE attempt=3",
    ] {
        conn.execute_batch(update).unwrap();
        let error = facts::load_judgment_provider_calls(&conn).unwrap_err();
        assert_eq!(format!("{:?}", ids().unwrap_err()), format!("{error:?}"));
    }
}

#[test]
fn m5_jpv10_worker_restart_no_duplicate_attempts() {
    use thala_domain::judgment_provider::JudgmentCallOutcomeKind as Outcome;
    let (conn, facts, _) = seeded_m3(2);
    let input = write::record_shadow_input(
        &conn,
        &shadow_input(&facts.claim.id, 1, serde_json::json!("haiku")),
    )
    .unwrap()
    .unwrap();
    // 同一輸入重送 → 不重寫
    assert!(write::record_shadow_input(
        &conn,
        &shadow_input(&facts.claim.id, 1, serde_json::json!("haiku"))
    )
    .unwrap()
    .is_none());
    assert_eq!(
        facts::next_judgment_attempt(&conn, &input.id, "jev").unwrap(),
        1
    );
    write::record_judgment_provider_call(&conn, &provider_call(&input.id, 1, Outcome::Timeout))
        .unwrap();
    // 「重啟」後依已有連網列續做 attempt 2；重複 attempt 被 UNIQUE 拒。
    assert_eq!(
        facts::next_judgment_attempt(&conn, &input.id, "jev").unwrap(),
        2
    );
    assert!(write::record_judgment_provider_call(
        &conn,
        &provider_call(&input.id, 1, Outcome::Timeout)
    )
    .is_err());
    assert_eq!(
        facts::load_unconverged_shadow_inputs(&conn, "jev", 10)
            .unwrap()
            .len(),
        1
    );
    // 逾 deadline → 一列 expired（attempt 0）收尾，結果至多一列。
    let expired = provider_call(&input.id, 0, Outcome::Expired);
    let result = thala_domain::capability::ShadowResultRecord {
        shadow: input.id.clone(),
        provider_id: "jev".into(),
        final_call: String::new(),
        requested: qualification(),
        reply: thala_domain::judgment::JudgmentReply::Unavailable,
        agrees: Some(true),
        evaluated_unix: 300,
        recorded_seq: Seq(0),
    };
    let (_, stored) = write::record_judgment_shadow_result(&conn, &expired, &result).unwrap();
    assert_eq!(stored.agrees, None, "缺失不推定一致");
    assert!(write::record_judgment_shadow_result(&conn, &expired, &result).is_err());
    assert!(facts::load_unconverged_shadow_inputs(&conn, "jev", 10)
        .unwrap()
        .is_empty());
    let (calls, cost) = facts::judgment_provider_usage(&conn, "jev", 2_000).unwrap();
    assert_eq!((calls, cost), (1, 5));
}

fn reviewer_evidence(
    conn: &Connection,
    id: &str,
    claim: &str,
    accepted_seq: Option<i64>,
    verdict: &str,
) {
    conn.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, review_round,
           origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, provenance_json, accepted,
           created_seq, accepted_seq)
         VALUES (?1, ?2, 'candidate', 'cand-1', 'reviewer', 1, 'job-1', 1, '[]', '{}', ?3, '{}', ?4, ?5, ?6)",
        params![id, claim, verdict, accepted_seq.is_some(), accepted_seq.unwrap_or(10) - 1, accepted_seq],
    )
    .unwrap();
}

fn quality(
    conn: &Connection,
    evidence: &str,
    claim: &str,
    builder: &str,
    capture: thala_domain::evidence::QualityCaptureKind,
) {
    write::record_review_quality(
        conn,
        &thala_domain::evidence::ReviewQualityRecord {
            evidence: thala_domain::ids::EvidenceId::from(evidence),
            claim: ClaimId::from(claim),
            stage: thala_domain::ids::StageId::from("review"),
            reviewer: thala_domain::authorization::AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            },
            builder: Some(thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: builder.into(),
            }),
            capture,
            prompt_revision: "q1".into(),
            recorded_seq: Seq(0),
        },
    )
    .unwrap();
}

fn reported() -> thala_domain::evidence::QualityCaptureKind {
    use thala_domain::evidence::QualityDimensionKind as D;
    thala_domain::evidence::QualityCaptureKind::Reported {
        scores: BTreeMap::from([
            (D::Correctness, 4),
            (D::Maintainability, 3),
            (D::ScopeDiscipline, 5),
            (D::TestChangeQuality, 2),
        ]),
    }
}

fn missing_quality() -> thala_domain::evidence::QualityCaptureKind {
    thala_domain::evidence::QualityCaptureKind::Missing {
        reason: thala_domain::evidence::QualityMissingReason::Absent,
    }
}

/// F-RQ5 的 store 替代情境：同 DB 三份 reviewer evidence 各一列，重複 evidence_id 拒絕。
/// 真 Core 的 harvest／重放／非 reviewer 分支由 daemon 的 F-RQ5 fixture 負責。
#[test]
fn provider_usage_rechecks_independent_windows_after_writes_and_schema_changes() {
    let c = Connection::open_in_memory().unwrap();
    // 1970-02-01 00:00 UTC。前一小時跨月，attempt 0 只計費。
    const MONTH: u64 = 31 * 86_400_000;
    c.execute_batch(
        "CREATE TABLE judgment_provider_calls(provider_id, started_unix_ms, attempt, cost_micros);
         INSERT INTO judgment_provider_calls VALUES
           ('a', 2674799999, 1, 64), ('a', 2674800000, 1, 32), ('a', 2678399999, 1, 16),
           ('a', 2678400000, 0, 8), ('b', 2678400000, 1, 4);",
    )
    .unwrap();
    let usage = |time| facts::judgment_provider_usage(&c, "a", time);
    assert_eq!(usage(MONTH).unwrap(), (2, 8));
    assert_eq!(usage(MONTH + 1).unwrap(), (1, 8));
    c.execute(
        "INSERT INTO judgment_provider_calls VALUES ('a', ?1, 1, 2)",
        [MONTH + 1],
    )
    .unwrap();
    assert_eq!(usage(MONTH + 1).unwrap(), (2, 10));
    assert_eq!(usage(MONTH + 3_600_002).unwrap(), (0, 10));
    c.execute_batch("CREATE TEMP TABLE judgment_provider_calls AS SELECT * FROM main.judgment_provider_calls WHERE 0").unwrap();
    assert_eq!(usage(MONTH).unwrap(), (0, 0));
    c.execute_batch("DROP TABLE temp.judgment_provider_calls")
        .unwrap();
    assert_eq!(usage(MONTH).unwrap(), (3, 10));
    c.execute(
        "INSERT INTO judgment_provider_calls VALUES ('a', ?1, 1, 1.25)",
        [MONTH],
    )
    .unwrap();
    assert!(matches!(usage(MONTH),
        Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(1, name, rusqlite::types::Type::Real)))
        if name=="(SELECT coalesce(sum(cost_micros), 0) FROM judgment_provider_calls WHERE provider_id = ?1 AND started_unix_ms >= ?3)"
    ));
    c.execute(
        "DELETE FROM judgment_provider_calls WHERE cost_micros=1.25",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO judgment_provider_calls VALUES ('a', ?1, 1, ?2)",
        params![MONTH, i64::MAX],
    )
    .unwrap();
    assert!(matches!(
        usage(MONTH),
        Err(thala_store::connection::StoreError::Sqlite(_))
    ));
}

#[test]
fn r23_three_reviewer_evidence_have_unique_quality_rows() {
    let conn = common::seeded();
    for (round, id) in [(1, "rq5-round-1"), (2, "rq5-round-2"), (3, "rq5-round-3")] {
        conn.execute(
            "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind,
               review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json,
               verdict, provenance_json, created_seq)
             VALUES (?1, 'claim-1', 'candidate', 'cand-1', 'reviewer', ?2, 'job-1', 1,
               '[]', '{}', 'pass', '{}', ?2)",
            params![id, round],
        )
        .expect("insert distinct reviewer evidence for each round");
        quality(&conn, id, "claim-1", "haiku", missing_quality());
        let rows = facts::load_review_quality(&conn).expect("load cumulative quality rows");
        assert_eq!(
            rows.len(),
            round as usize,
            "each round adds one quality row"
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.evidence.as_ref() == id)
                .count(),
            1
        );
    }
    let rows = facts::load_review_quality(&conn).expect("load three review quality rows");
    assert_eq!(
        rows.iter()
            .map(|row| row.evidence.as_ref())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["rq5-round-1", "rq5-round-2", "rq5-round-3"])
    );
    for row in &rows {
        let error = write::record_review_quality(&conn, row)
            .expect_err("duplicate evidence_id must be rejected");
        let StoreError::Sqlite(error) = error else {
            panic!("duplicate must fail on its primary key: {error}");
        };
        common::assert_constraint(&error, "review_quality.evidence_id");
    }
    assert_eq!(
        facts::load_review_quality(&conn).expect("load quality after rejected duplicates"),
        rows,
        "duplicate inserts must preserve all three original rows"
    );
}

#[test]
fn r23_model_evidence_view_groups_first_accepted_review_by_builder() {
    let conn = common::seeded();
    // builder haiku：claim-1 兩輪（只計第一份被接受者）；builder sonnet：claim-2 兩輪。
    reviewer_evidence(&conn, "rv-1a", "claim-1", Some(20), "fail");
    reviewer_evidence(&conn, "rv-1b", "claim-1", Some(30), "pass");
    reviewer_evidence(&conn, "rv-2a", "claim-2", Some(21), "pass");
    reviewer_evidence(&conn, "rv-2b", "claim-2", Some(31), "pass");
    quality(&conn, "rv-1a", "claim-1", "haiku", reported());
    quality(&conn, "rv-1b", "claim-1", "haiku", reported());
    quality(&conn, "rv-2a", "claim-2", "sonnet", reported());
    quality(&conn, "rv-2b", "claim-2", "sonnet", reported());
    let views = facts::load_model_evidence(&conn).unwrap();
    assert_eq!(views.len(), 2);
    for view in &views {
        assert_eq!(view.first_reviews, 1, "{view:?}");
    }
    let haiku = views
        .iter()
        .find(|view| view.builder.model == "haiku")
        .unwrap();
    assert_eq!(haiku.first_review_pass, 0);
    let sonnet = views
        .iter()
        .find(|view| view.builder.model == "sonnet")
        .unwrap();
    assert_eq!(sonnet.first_review_pass, 1);
}

#[test]
fn m5_rq8_missing_quality_never_counts_as_pass_or_score() {
    let conn = common::seeded();
    conn.execute_batch(
        "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch,
           spec_id, spec_version, workflow_identity, authorization_version, created_seq)
         VALUES ('claim-3', 'claim-3', NULL, NULL, 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 4);",
    )
    .unwrap();
    reviewer_evidence(&conn, "rq-1", "claim-1", Some(20), "pass");
    reviewer_evidence(&conn, "rq-2", "claim-2", Some(21), "fail");
    reviewer_evidence(&conn, "rq-3", "claim-3", Some(22), "pass");
    quality(&conn, "rq-1", "claim-1", "haiku", reported());
    quality(&conn, "rq-2", "claim-2", "haiku", missing_quality());
    quality(&conn, "rq-3", "claim-3", "haiku", missing_quality());
    let views = facts::load_model_evidence(&conn).unwrap();
    assert_eq!(views.len(), 1);
    let view = &views[0];
    assert_eq!((view.first_reviews, view.reported, view.missing), (3, 1, 2));
    assert_eq!(view.first_review_pass, 2);
    use thala_domain::evidence::QualityDimensionKind as D;
    assert_eq!(view.score_sums.get(&D::Correctness), Some(&4));
}

// ---- 子 claim：F-WF1、F-CHD3、F-CHD6、F-CHD7、F-CHD14～F-CHD17、F-BUD9 ----

const TEMPLATE: &str = r#"{"id":"{parent_claim}+{child_name}","version":1,"goal":"research for {issue}","scope":"scope","non_goals":[],"constraints":[],"acceptance_criteria":[{"id":"ac","statement":"statement","verification":{"review":{"independence":"none"}},"gherkin":[]}],"derived_from":null,"jev_fields":{"task_class":null,"sizing_inputs":null,"uncertainty":null,"candidate_context":null,"agent_model_context":[]}}"#;

fn allowance(names: &[&str], per: u64, total: u64, max: u32) -> ChildClaimAllowanceRecord {
    ChildClaimAllowanceRecord {
        allowed_children: names.iter().map(|name| ChildName::from(*name)).collect(),
        budget_units_per_child: Units(per),
        total_budget_units: Units(total),
        max_children: max,
    }
}

struct Parent {
    conn: TestConnection,
    facts: ClaimFacts,
}

enum TestConnection {
    InMemory(Connection),
    Path(StoreConnectionReceipt),
}

impl Deref for TestConnection {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::InMemory(connection) => connection,
            Self::Path(receipt) => receipt,
        }
    }
}

/// 父 claim：research workflow 宣告三個 producer 子名稱；父授權帶 allowance；claim budget 100。
fn parent(id: &str, allowance: Option<ChildClaimAllowanceRecord>, lane: bool) -> Parent {
    let research = workflow_fixture("multi_producer_integrate");
    let children = ["research", "other", "third"]
        .iter()
        .map(|name| ChildClaimDeclaration {
            name: ChildName::from(*name),
            workflow: research.identity(),
            spec_template: TEMPLATE.into(),
        })
        .collect();
    parent_declaring(id, allowance, lane, children)
}

/// 同 `parent`，子名稱宣告由呼叫端給定（子 workflow 須已寫入或與父 workflow 相同）。
fn parent_declaring(
    id: &str,
    allowance: Option<ChildClaimAllowanceRecord>,
    lane: bool,
    children: Vec<ChildClaimDeclaration>,
) -> Parent {
    parent_declaring_with_connection(
        TestConnection::InMemory(open_fixture_in_memory().unwrap()),
        id,
        allowance,
        lane,
        children,
    )
}

fn parent_declaring_with_connection(
    conn: TestConnection,
    id: &str,
    allowance: Option<ChildClaimAllowanceRecord>,
    lane: bool,
    children: Vec<ChildClaimDeclaration>,
) -> Parent {
    let research = workflow_fixture("multi_producer_integrate");
    write::insert_workflow(&conn, &research).unwrap();
    let mut workflow = research.clone();
    workflow.children = children;
    let mut submission = submission(
        id,
        workflow.clone(),
        Some("#7"),
        if lane { "m5-trial" } else { "main" },
    );
    submission.record.authorization.allowed_git_operations = [
        GitOperationKind::FormShipCandidate,
        GitOperationKind::Merge,
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::Resync,
    ]
    .into_iter()
    .collect();
    submission.record.authorization.child_claim_allowance = allowance;
    let mut placement = SubmitPlacementRecord::default();
    if lane {
        let freeze = installed(&conn);
        submission.record.authorization.measurement_freeze = Some(freeze.freeze_digest);
        let lane =
            write::open_measurement_lane(&conn, LaneKind::Coverage, "research", None, "so-1", 600)
                .unwrap();
        placement.lane = Some(lane.lane_id);
    }
    let claim = submit(&conn, &submission, &placement, &[]).unwrap();
    let tip = thala_domain::snapshot::Snapshot::new(
        thala_domain::snapshot::SnapshotKind::GitTargetTip,
        Seq(1),
        thala_domain::snapshot::SnapshotBody::GitTargetTip(
            thala_domain::ship_candidate::TargetTip {
                repo: thala_domain::ids::RepoId::from(submission.record.repo.clone()),
                branch: thala_domain::ids::BranchName::from(
                    submission.record.target_branch.clone(),
                ),
                commit: CommitId::from("T0"),
            },
        ),
    )
    .unwrap();
    write::insert_snapshot(&conn, &tip).unwrap();
    let mut facts = ClaimFactsBuilder::new(id).build();
    facts.claim = facts::load_open_claims(&conn)
        .unwrap()
        .into_iter()
        .find(|row| row.id == claim)
        .unwrap();
    facts.workflow = workflow;
    facts.authorization = submission.record.authorization.clone();
    facts.budgets = vec![submission.record.budget.clone()];
    facts.ledger = facts::load_ledger(&conn, &claim).unwrap();
    facts.decisions = Vec::new();
    facts.child_spawns = Vec::new();
    facts.children = Vec::new();
    Parent { conn, facts }
}

impl Parent {
    fn refresh(&mut self) {
        self.facts.ledger = facts::load_ledger(&self.conn, &self.facts.claim.id).unwrap();
        self.facts.child_spawns =
            facts::load_child_spawns(&self.conn, &self.facts.claim.id).unwrap();
        let (version, authorization) = latest_authorization(&self.conn, &self.facts.claim.id);
        assert_eq!(version, authorization.version);
        self.facts.authorization = authorization;
    }

    fn intent(&mut self, name: &str) -> Result<ChildClaimIntent, ChildClaimRefusalReason> {
        self.refresh();
        child_spawn_evaluation(&self.facts, &ChildName::from(name))
    }

    fn spawn(
        &mut self,
        name: &str,
    ) -> Result<thala_domain::child_claim::ChildClaimSpawnRecord, ChildClaimRefusalReason> {
        let intent = self.intent(name)?;
        write::spawn_child_claim(&self.conn, &intent, 2_000).unwrap()
    }
}

#[test]
fn child_outputs_keep_parent_subscriptions_scoped_to_each_read() {
    use thala_domain::snapshot::Snapshot;

    let names = ["research", "other", "third"];
    let mut parent = parent("quota-family", Some(allowance(&names, 10, 100, 3)), false);
    let id = parent.facts.claim.id.clone();
    let quota = |remaining| {
        let body = serde_json::from_value(serde_json::json!({
            "quota": {
                "subscription": "codex", "agent_model": thala_testkit::builders::builder_model(),
                "weekly_remaining_pct": remaining, "five_hour_exhausted": false,
                "rate_limited_retry_after_secs": null, "credential_ok": true, "cli_present": true,
                "observed_unix": 100, "valid_until_unix": 500
            }
        }))
        .unwrap();
        Snapshot::new(SnapshotKind::Quota, Seq(100), body).unwrap()
    };
    let mut rows = [quota(10), quota(50)];
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    for row in &rows {
        write::insert_snapshot(&parent.conn, row).unwrap();
    }

    // 直接讀取與 runtime 讀取各自沿用同序號時的排序。加入子 claim 不得改變父端結果。
    let subscriptions = |conn: &Connection| {
        let read = facts::load_claim_facts(conn, &id).unwrap();
        let runtime = facts::load_claim_facts_with_runtime(conn, &id, "test", 110).unwrap();
        (
            read.resources.subscriptions,
            runtime.resources.subscriptions,
        )
    };
    let before = subscriptions(&parent.conn);
    assert_eq!((before.0.len(), before.1.len()), (1, 1));
    for name in names {
        parent.spawn(name).unwrap();
    }
    assert_eq!(subscriptions(&parent.conn), before);
    for row in &rows {
        write::isolate_snapshot(&parent.conn, &row.id, "test").unwrap();
    }
    assert_eq!(subscriptions(&parent.conn), (vec![], vec![]));
}

fn latest_authorization(conn: &Connection, claim: &ClaimId) -> (u32, Authorization) {
    let (version, content): (u32, String) = conn
        .query_row(
            "SELECT version, content_json FROM authorization WHERE claim_id = ?1 ORDER BY version DESC LIMIT 1",
            [claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    (version, serde_json::from_str(&content).unwrap())
}

#[test]
fn s9_core_spawned_child_sets_parent_root_name_and_inherits_target() {
    let mut parent = parent("wf1", Some(allowance(&["research"], 40, 100, 3)), true);
    let spawn = parent.spawn("research").unwrap();
    let child = ClaimId::from("wf1+research");
    assert_eq!(spawn.child, child);
    let row: (String, String, String, Option<String>, String, String) = parent
        .conn
        .query_row(
            "SELECT root_claim_id, parent_claim_id, child_name, issue_ref, repo, target_branch FROM claims WHERE claim_id = ?1",
            [child.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "wf1".into(),
            "wf1".into(),
            "research".into(),
            Some("#7".into()),
            parent.facts.claim.repo.to_string(),
            "m5-trial".into()
        )
    );
    // claim_clock 只能在 spawn 列存在後寫入（觸發器 claim_clock_child_requires_spawn）；兩者皆在、同 lane。
    assert_eq!(
        count(
            &parent.conn,
            "SELECT count(*) FROM child_claim_spawns WHERE child_claim_id = 'wf1+research'"
        ),
        1
    );
    assert_eq!(
        facts::load_claim_clock(&parent.conn, &child).unwrap(),
        Some(2_000)
    );
    assert_eq!(
        facts::load_claim_lane(&parent.conn, &child).unwrap(),
        facts::load_claim_lane(&parent.conn, &parent.facts.claim.id).unwrap()
    );
}

#[test]
fn m5_wp16_child_facts_reconcile_parent_integrator_plan_each_load() {
    let mut parent = parent(
        "parent-output-fact",
        Some(allowance(&["research"], 30, 30, 1)),
        false,
    );
    parent.spawn("research").unwrap();
    let child = ClaimId::from("parent-output-fact+research");

    // Missing parent plan is fail closed for a spawned child.
    assert_eq!(
        facts::load_claim_facts(&parent.conn, &child)
            .unwrap()
            .parent_declares_child_output,
        Some(false)
    );
    assert_eq!(
        facts::load_claim_facts(&parent.conn, &parent.facts.claim.id)
            .unwrap()
            .parent_declares_child_output,
        None
    );

    let mut plan = parent.facts.plan.clone().unwrap();
    plan.workflow = parent.facts.claim.workflow.clone();
    plan.stages = vec![Stage {
        id: StageId::from("integrator"),
        persona: Persona::Builder,
        inputs: vec![StageInput::ChildOutput(ChildName::from("research"))],
        outputs: vec![StageOutput::Candidate],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    }];
    thala_store::write::insert_plan(&parent.conn, &plan).unwrap();
    assert_eq!(
        facts::load_claim_facts(&parent.conn, &child)
            .unwrap()
            .parent_declares_child_output,
        Some(true)
    );

    // A new adopted/latest revision that names another child is observed on the next load.
    let mut revised = plan;
    revised.revision += 1;
    revised.stages[0].inputs = vec![StageInput::ChildOutput(ChildName::from("other"))];
    thala_store::write::insert_plan(&parent.conn, &revised).unwrap();
    assert_eq!(
        facts::load_claim_facts(&parent.conn, &child)
            .unwrap()
            .parent_declares_child_output,
        Some(false)
    );
}

#[test]
fn m5_wp16_latest_plan_preserves_parent_and_child_read_errors() {
    let mut parent = parent(
        "plan-read",
        Some(allowance(&["research"], 30, 30, 1)),
        false,
    );
    parent.spawn("research").unwrap();
    let child = ClaimId::from("plan-read+research");
    let db = &parent.conn;
    // 只在這條連線以暫存表模擬無法通過正式寫入檢查的資料。
    db.execute_batch(
        "CREATE TEMP TABLE plans(claim_id, revision, content_json);
         INSERT INTO plans VALUES ('plan-read', 3, '{');",
    )
    .unwrap();
    assert!(matches!(
        facts::load_claim_facts(db, &parent.facts.claim.id),
        Err(StoreError::Json(_))
    ));
    assert_eq!(
        facts::load_claim_facts(db, &child)
            .unwrap()
            .parent_declares_child_output,
        Some(false)
    );
    db.execute("INSERT INTO plans VALUES ('plan-read', 4, 42)", [])
        .unwrap();
    for id in [&parent.facts.claim.id, &child] {
        assert!(matches!(
            facts::load_claim_facts(db, id),
            Err(StoreError::Sqlite(rusqlite::Error::InvalidColumnType(
                0,
                ..
            )))
        ));
    }
}

#[test]
fn m5_chd3_allowance_covered_child_spawned_by_core_with_core_decision() {
    let mut parent = parent("chd3", Some(allowance(&["research"], 40, 100, 3)), false);
    let intent = parent.intent("research").unwrap();
    assert_eq!(intent.source, ChildAuthorizationSourceKind::ParentAllowance);
    write::spawn_child_claim(&parent.conn, &intent, 2_000)
        .unwrap()
        .unwrap();
    let conn = &parent.conn;
    assert_eq!(
        count(conn, "SELECT count(*) FROM decisions WHERE kind = 'child_claim_authorized' AND origin = 'core' AND claim_id = 'chd3'"),
        1
    );
    assert_eq!(
        count(
            conn,
            "SELECT count(*) FROM authorization WHERE claim_id = 'chd3+research'"
        ),
        1
    );
    assert_eq!(
        count(
            conn,
            "SELECT count(*) FROM budgets WHERE claim_id = 'chd3+research'"
        ),
        1
    );
    assert_eq!(
        count(
            conn,
            "SELECT count(*) FROM budget_holds WHERE kind = 'hold' AND amount = 40"
        ),
        1
    );
    assert_eq!(count(conn, "SELECT count(*) FROM child_claim_spawns"), 1);
    assert_eq!(
        count(
            conn,
            "SELECT count(*) FROM decision_clock WHERE decision_id LIKE 'spawn-%'"
        ),
        1
    );
    // 父 lane 已關 → LaneClosed（store 交易把關）。
    let mut laned = parent_with_closed_lane();
    let intent = laned.intent("research").unwrap();
    assert_eq!(
        write::spawn_child_claim(&laned.conn, &intent, 2_000).unwrap(),
        Err(ChildClaimRefusalReason::LaneClosed)
    );
    assert_eq!(
        count(&laned.conn, "SELECT count(*) FROM child_claim_spawns"),
        0
    );
}

fn parent_with_closed_lane() -> Parent {
    let parent = parent("chd3l", Some(allowance(&["research"], 40, 100, 3)), true);
    let lane = facts::load_claim_lane(&parent.conn, &parent.facts.claim.id)
        .unwrap()
        .unwrap();
    write::close_measurement_lane(&parent.conn, &lane, 900).unwrap();
    parent
}

#[test]
fn m5_chd6_child_budget_held_from_parent_never_overspends() {
    let mut parent = parent(
        "chd6",
        Some(allowance(&["research", "other", "third"], 40, 100, 3)),
        false,
    );
    parent.spawn("research").unwrap();
    parent.spawn("other").unwrap();
    let third = parent.intent("third");
    assert!(matches!(
        third,
        Err(ChildClaimRefusalReason::BudgetInsufficient {
            requested: Units(40),
            remaining: Units(20)
        })
    ));
    assert_eq!(
        count(
            &parent.conn,
            "SELECT count(*) FROM budget_holds WHERE kind = 'hold'"
        ),
        2
    );
    let budget = parent.facts.budgets[0].clone();
    let balance = thala_domain::budget::balance(
        &budget,
        &facts::load_ledger(&parent.conn, &parent.facts.claim.id).unwrap(),
    );
    assert_eq!(balance.remaining, Units(20));
    // max_children 2 → CountExceeded
    let mut capped = parent_capped();
    capped.spawn("research").unwrap();
    capped.spawn("other").unwrap();
    assert_eq!(
        capped.intent("third").unwrap_err(),
        ChildClaimRefusalReason::CountExceeded
    );
}

fn parent_capped() -> Parent {
    parent(
        "chd6c",
        Some(allowance(&["research", "other", "third"], 10, 100, 2)),
        false,
    )
}

fn child_job_spend(conn: &Connection, child: &ClaimId, spent: u64, reserved: u64) {
    conn.execute(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
           stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
           generation, state, is_current, terminal_collected, created_seq)
         VALUES (?1, 1, ?2, 'build', 'builder', 'claude', 'haiku', 'bash', 'd', 'd', '{}', 'd', 'child-res', 0, 'terminal', 1, 0, 3)",
        params![format!("{child}-job"), child.as_ref()],
    )
    .unwrap();
    let job = JobRef {
        job: JobId::from(format!("{child}-job")),
        attempt: 1,
    };
    let budget = BudgetId::from(format!("{child}:budget"));
    for (index, (kind, amount, with_job, key)) in [
        (LedgerKind::Estimate, reserved, false, None),
        (LedgerKind::Reserve, reserved, false, None),
        (LedgerKind::Bind, reserved, true, None),
        (
            LedgerKind::Settle,
            spent,
            true,
            Some(format!("{child}:settle")),
        ),
        (LedgerKind::Release, reserved - spent, false, None),
    ]
    .into_iter()
    .enumerate()
    {
        write::insert_ledger_entry(
            conn,
            &LedgerEntry {
                id: LedgerEntryId::from(format!("{child}-ledger-{index}")),
                budget: budget.clone(),
                reservation: ReservationId::from("child-res"),
                kind,
                amount: Units(amount),
                job: with_job.then(|| job.clone()),
                settlement_key: key.map(SettlementKey::new),
                seq: Seq(5_000 + index as u64),
            },
        )
        .unwrap();
    }
}

#[test]
fn m5_chd7_child_hold_settles_after_subtree_final() {
    let mut parent = parent("chd7", Some(allowance(&["research"], 40, 100, 3)), false);
    parent.spawn("research").unwrap();
    let child = ClaimId::from("chd7+research");
    child_job_spend(&parent.conn, &child, 15, 30);
    // 子 claim 未結案 → SubtreeOpen、不寫列
    assert!(matches!(
        write::settle_child_hold(&parent.conn, &child, 3_000).unwrap(),
        Err(thala_domain::budget::HoldSettlementRefusalReason::SubtreeOpen { .. })
    ));
    let before = facts::load_ledger(&parent.conn, &parent.facts.claim.id).unwrap();
    write::close_claim(&parent.conn, &child, &done_closure("chd7"), 3_000, 60).unwrap();
    // 結案交易本身不動父 ledger。
    assert_eq!(
        facts::load_ledger(&parent.conn, &parent.facts.claim.id).unwrap(),
        before
    );
    let outcome = write::settle_child_hold(&parent.conn, &child, 3_100)
        .unwrap()
        .unwrap();
    assert_eq!(
        (outcome.held, outcome.settle, outcome.release),
        (Units(40), Units(15), Units(25))
    );
    let budget = parent.facts.budgets[0].clone();
    let balance = thala_domain::budget::balance(
        &budget,
        &facts::load_ledger(&parent.conn, &parent.facts.claim.id).unwrap(),
    );
    assert_eq!(balance.remaining, Units(85));
    // 重跑不重複
    assert_eq!(
        write::settle_child_hold(&parent.conn, &child, 3_200).unwrap(),
        Err(thala_domain::budget::HoldSettlementRefusalReason::HoldAlreadySettled)
    );
    assert_eq!(count(&parent.conn, "SELECT count(*) FROM budget_holds"), 3);
    // 對帳：hold 不算孤兒、open_holds 清空
    let audit = facts::load_reservation_audit(&parent.conn, 10_000).unwrap();
    assert!(audit.iter().all(|view| view.open_holds.is_empty()
        && view
            .orphan_reservations
            .iter()
            .all(|r| !r.starts_with("hold:"))));
}

#[test]
fn m5_chd14_parent_authorization_change_narrows_open_children() {
    let mut parent = parent(
        "chd14",
        Some(allowance(&["research", "other"], 40, 100, 3)),
        false,
    );
    // spawn 前一刻父授權收緊 → ParentAuthorizationChanged，0 列
    let intent = parent.intent("research").unwrap();
    let mut tightened = parent.facts.authorization.clone();
    tightened.version = 2;
    tightened.retry_limit = tightened.retry_limit.saturating_sub(1);
    write::insert_authorization_version(&parent.conn, &parent.facts.claim.id, 2, &tightened)
        .unwrap();
    assert_eq!(
        write::spawn_child_claim(&parent.conn, &intent, 2_000).unwrap(),
        Err(ChildClaimRefusalReason::ParentAuthorizationChanged {
            expected: 1,
            actual: 2
        })
    );
    assert_eq!(
        count(&parent.conn, "SELECT count(*) FROM child_claim_spawns"),
        0
    );
    // 下一 tick 依新版本重推並建立
    parent.spawn("research").unwrap();
    let child = ClaimId::from("chd14+research");
    // spawn 後父授權再收緊 → 同交易寫子授權新版本，authorization_within 恆真
    let mut narrower = tightened.clone();
    narrower.version = 3;
    narrower.max_concurrent_jobs_global = 1;
    narrower
        .allowed_git_operations
        .remove(&GitOperationKind::Resync);
    write::insert_authorization_version(&parent.conn, &parent.facts.claim.id, 3, &narrower)
        .unwrap();
    let (child_version, child_authorization) = latest_authorization(&parent.conn, &child);
    assert_eq!(child_version, 2);
    assert!(thala_domain::child_claim::authorization_within(
        &child_authorization,
        &narrower
    ));
    assert!(!child_authorization
        .allowed_git_operations
        .contains(&GitOperationKind::Resync));
    // 放寬父（例如 approve 補 allowance）→ 子授權不變寬
    let mut wider = narrower.clone();
    wider.version = 4;
    wider.max_concurrent_jobs_global = 9;
    write::insert_authorization_version(&parent.conn, &parent.facts.claim.id, 4, &wider).unwrap();
    let (after_version, after) = latest_authorization(&parent.conn, &child);
    assert_eq!(after_version, 2);
    assert_eq!(
        after.max_concurrent_jobs_global,
        child_authorization.max_concurrent_jobs_global
    );
}

/// D7（§11.2 第 5a 點、I-CH7）：有 spawn 列的子 claim，直接寫入（CLI 修訂授權走同一 store 入口）的新授權版本
/// 不得比 `rederive_child_authorization(父最新, 子最新)` 寬；收窄照常成功；沒有 spawn 列的子 claim 行為不變。
#[test]
fn m5_wp16_child_authorization_widening_is_refused() {
    let mut parent = parent(
        "d7",
        Some(allowance(&["research", "other"], 40, 100, 3)),
        false,
    );
    parent.spawn("research").unwrap();
    let child = ClaimId::from("d7+research");
    let rows = |conn: &Connection| {
        count(
            conn,
            "SELECT count(*) FROM authorization WHERE claim_id = 'd7+research'",
        )
    };
    let (version, current) = latest_authorization(&parent.conn, &child);
    assert_eq!(version, 1);
    // 直接放寬子授權 → 明確拒絕、不寫入
    let widenings: [fn(&mut Authorization); 5] = [
        |authorization| authorization.retry_limit += 1,
        |authorization| authorization.max_concurrent_jobs_global += 1,
        |authorization| {
            authorization
                .allowed_git_operations
                .insert(GitOperationKind::Merge);
        },
        |authorization| {
            authorization
                .allowed_git_operations
                .insert(GitOperationKind::DeleteBranch);
        },
        |authorization| {
            authorization.child_claim_allowance = Some(allowance(&["nested"], 1, 1, 1));
        },
    ];
    for widen in widenings {
        let mut wider = current.clone();
        wider.version = 2;
        widen(&mut wider);
        assert!(is_refused(write::insert_authorization_version(
            &parent.conn,
            &child,
            2,
            &wider
        )));
        assert_eq!(rows(&parent.conn), 1, "放寬被拒時不得寫入任何授權列");
    }
    // 父放寬後子授權落後：直接把子拉到父的新值仍是放寬（上界是 rederive 的結果，不是父授權本身）
    let mut parent_wider = parent.facts.authorization.clone();
    parent_wider.version = 2;
    parent_wider.max_concurrent_jobs_global = current.max_concurrent_jobs_global + 5;
    write::insert_authorization_version(&parent.conn, &parent.facts.claim.id, 2, &parent_wider)
        .unwrap();
    assert_eq!(rows(&parent.conn), 1);
    let mut lagging = current.clone();
    lagging.version = 2;
    lagging.max_concurrent_jobs_global = parent_wider.max_concurrent_jobs_global;
    assert!(is_refused(write::insert_authorization_version(
        &parent.conn,
        &child,
        2,
        &lagging
    )));
    assert_eq!(rows(&parent.conn), 1);
    // 直接收窄子授權仍成功
    let mut narrower = current.clone();
    narrower.version = 2;
    assert!(narrower
        .allowed_git_operations
        .remove(&GitOperationKind::Resync));
    write::insert_authorization_version(&parent.conn, &child, 2, &narrower).unwrap();
    assert_eq!(
        latest_authorization(&parent.conn, &child),
        (2, narrower.clone())
    );
    // 父授權收緊的 narrow 路徑（同交易寫子授權新版本）仍通過
    let mut parent_tighter = parent_wider.clone();
    parent_tighter.version = 3;
    parent_tighter.retry_limit = narrower.retry_limit.saturating_sub(1);
    parent_tighter.max_concurrent_jobs_global = 1;
    write::insert_authorization_version(&parent.conn, &parent.facts.claim.id, 3, &parent_tighter)
        .unwrap();
    let (narrowed_version, narrowed) = latest_authorization(&parent.conn, &child);
    assert_eq!(narrowed_version, 3);
    assert_eq!(narrowed.max_concurrent_jobs_global, 1);
    assert!(thala_domain::child_claim::authorization_within(
        &narrowed,
        &parent_tighter
    ));
    // 沒有 spawn 列的子 claim（M1～M4 形式）不受影響：放寬照舊寫入
    let mut legacy = parent.facts.claim.clone();
    legacy.id = ClaimId::from("d7-legacy-child");
    legacy.parent = Some(parent.facts.claim.id.clone());
    write::insert_claim(&parent.conn, &legacy).unwrap();
    write::insert_authorization(&parent.conn, &legacy.id, &current).unwrap();
    let mut legacy_wider = current.clone();
    legacy_wider.version = 2;
    legacy_wider.retry_limit += 1;
    legacy_wider
        .allowed_git_operations
        .insert(GitOperationKind::Merge);
    write::insert_authorization_version(&parent.conn, &legacy.id, 2, &legacy_wider).unwrap();
    assert_eq!(
        latest_authorization(&parent.conn, &legacy.id),
        (2, legacy_wider)
    );
}

// ---- WP16 CC2（m5-owner-64）：父 done 的分區級聯（F-CHD26～F-CHD28）、cleanup 保護 child_inputs（F-CHD30）----

/// 子 claim 的內容：與 domain 的 `ready_child`（`m5_wp16_child_claims.rs`）同構——ClaimFactsBuilder 的已採信 Git
/// candidate、plan 只要求 CreateCandidateRef、ref 已在該 candidate 上建立；只留 Review 驗收標準 AC-2（gate evidence
/// 的採信必須經 job result，C4 觸發器，不屬本 store 單元）。job／evidence id 帶子 claim id，讓多個子 claim 同存一個
/// store。spec 與 workflow 經父 workflow 的 children 宣告由 spawn 交易寫入，其餘由 `write_child_content` 寫入。
struct ChildContent {
    facts: ClaimFacts,
    candidate: CandidateId,
}

fn old_runtime(key: &str) -> RuntimeEnvelope {
    RuntimeEnvelope {
        runtime_instance_id: "old-runtime".into(),
        pid: 10,
        process_start_time: 20,
        process_group_id: 30,
        nonce: format!("nonce-{key}"),
    }
}

fn child_content(parent: &str, name: &str) -> ChildContent {
    let claim = format!("{parent}+{name}");
    let mut facts = ClaimFactsBuilder::new(&claim)
        .accepted_candidate(&format!("tree-{claim}"), "T0")
        .build();
    let review = AcceptanceCriterionId::from("AC-2");
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id == review);
    for binding in &mut facts.workflow.bindings {
        binding.satisfies.retain(|id| id == &review);
    }
    let workflow = facts.workflow.identity();
    let plan = facts.plan.as_mut().unwrap();
    plan.workflow = workflow;
    plan.acceptance_mapping.retain(|id, _| id == &review);
    plan.required_closing_operations = BTreeSet::from([GitOperationKind::CreateCandidateRef]);
    let build = JobRef {
        job: JobId::from(format!("job-build-{claim}")),
        attempt: 1,
    };
    facts.jobs[0].r#ref = build.clone();
    facts.jobs[0].last_runtime_envelope = Some(old_runtime(&claim));
    let candidate = &mut facts.candidates[0];
    candidate.lineage.origin = CandidateOrigin::JobOutput(build.clone());
    candidate.accepted.as_mut().unwrap().by_job = Some(build);
    let candidate = candidate.id.clone();
    let spec_digest = facts.spec.content_digest();
    facts
        .evidence
        .retain(|evidence| evidence.criteria.contains(&review));
    let evidence = &mut facts.evidence[0];
    evidence.id = EvidenceId::from(format!("ev-review-{claim}"));
    evidence.origin = JobRef {
        job: JobId::from(format!("job-review-{claim}")),
        attempt: 1,
    };
    if let Some(digest) = evidence.required_surfaces.get_mut(&Surface::Spec) {
        *digest = spec_digest;
    }
    // reviewer evidence 的 origin job（FK）；已收取、非 current，不影響就緒判定。
    let mut origin = facts.jobs[0].clone();
    origin.r#ref = evidence.origin.clone();
    origin.stage = StageId::from("review");
    origin.persona = Persona::Reviewer;
    origin.agent_model = reviewer_model();
    origin.input.candidate_input = Some(candidate.clone());
    origin.last_runtime_envelope = Some(old_runtime(&format!("review-{claim}")));
    origin.current = false;
    facts.jobs.push(origin);
    let operation = OperationId::from(format!("ref-{claim}"));
    let identity = facts.candidates[0].identity.clone();
    let CandidateIdentity::Git { tree, .. } = &identity else {
        panic!("fixture candidate is Git")
    };
    let source = facts_git_for_test(&facts).commit_of_candidate(&identity);
    facts.git_operations.push(GitOperation {
        id: operation.clone(),
        claim: ClaimId::from(claim.as_str()),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: source,
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(tree.clone())),
        ship_candidate: None,
        candidate: Some(candidate.clone()),
        child_candidate: None,
        requested_seq: Seq(600),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(601),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: ClaimId::from(claim.as_str()),
        candidate: candidate.clone(),
        ref_name: format!("refs/thala/candidates/{claim}/{candidate}"),
        created_by: operation,
        recycled_by: None,
        retain_until_unix: None,
    });
    ChildContent { facts, candidate }
}

fn insert_accepted_candidate(conn: &Connection, candidate: &Candidate) {
    let mut identity = candidate.clone();
    let acceptance = identity.accepted.take().unwrap();
    write::insert_candidate_with_touched_paths(conn, &identity, None).unwrap();
    write::accept_candidate(conn, &candidate.id, &acceptance).unwrap();
}

fn write_child_content(conn: &Connection, content: &ChildContent) {
    let facts = &content.facts;
    write::insert_plan(conn, facts.plan.as_ref().unwrap()).unwrap();
    for job in &facts.jobs {
        write::insert_job(conn, job).unwrap();
    }
    for candidate in &facts.candidates {
        insert_accepted_candidate(conn, candidate);
    }
    for evidence in &facts.evidence {
        write::insert_evidence_fixture_accepted(conn, evidence).unwrap();
    }
    for operation in &facts.git_operations {
        write::insert_git_operation(conn, operation).unwrap();
    }
    for reference in &facts.candidate_refs {
        write::insert_candidate_ref(conn, reference).unwrap();
    }
}

/// 父 claim（allowance 每子 30、合計 100）與 names 的 Core 建立子 claim，每個子 claim 都已就緒待父整合。
struct Family {
    parent: Parent,
    children: BTreeMap<&'static str, ChildContent>,
}

impl Family {
    fn child(&self, name: &str) -> ClaimId {
        ClaimId::from(format!("{}+{name}", self.parent.facts.claim.id))
    }

    fn output(&self, name: &str) -> CandidateId {
        self.children[name].candidate.clone()
    }

    fn conn(&self) -> &Connection {
        &self.parent.conn
    }

    /// 某子 claim 再產出一個更新的已採信 candidate（沒有 evidence、沒有 ref → 不再就緒）。
    fn newer_output(&self, name: &str) -> CandidateId {
        let child = self.child(name);
        let mut newer = ClaimFactsBuilder::new(child.as_ref())
            .accepted_candidate(&format!("tree-{child}-newer"), "T0")
            .build();
        let job = JobRef {
            job: JobId::from(format!("job-rebuild-{child}")),
            attempt: 1,
        };
        newer.jobs[0].r#ref = job.clone();
        let candidate = &mut newer.candidates[0];
        candidate.lineage.origin = CandidateOrigin::JobOutput(job.clone());
        let acceptance = candidate.accepted.as_mut().unwrap();
        acceptance.by_job = Some(job);
        acceptance.seq = Seq(8_000);
        write::insert_job(self.conn(), &newer.jobs[0]).unwrap();
        insert_accepted_candidate(self.conn(), candidate);
        candidate.id.clone()
    }
}

fn family(id: &str, names: &[&'static str]) -> Family {
    family_with_connection(
        TestConnection::InMemory(open_fixture_in_memory().unwrap()),
        id,
        names,
    )
}

fn family_with_connection(conn: TestConnection, id: &str, names: &[&'static str]) -> Family {
    let children: BTreeMap<_, _> = names
        .iter()
        .map(|name| (*name, child_content(id, name)))
        .collect();
    let declarations = children
        .iter()
        .map(|(name, content)| ChildClaimDeclaration {
            name: ChildName::from(*name),
            workflow: content.facts.workflow.identity(),
            spec_template: serde_json::to_string(&content.facts.spec).unwrap(),
        })
        .collect();
    let mut parent = parent_declaring_with_connection(
        conn,
        id,
        Some(allowance(names, 30, 100, 3)),
        false,
        declarations,
    );
    let (sample, gates) = ClaimFactsBuilder::new(id).build_with_gate_records();
    let workflow = &children.values().next().unwrap().facts.workflow;
    write::insert_workflow(&parent.conn, workflow).unwrap();
    for record in &gates {
        write::insert_gate(&parent.conn, record).unwrap();
    }
    write::insert_snapshot(&parent.conn, &sample.snapshots[&SnapshotKind::SkillList]).unwrap();
    for (name, content) in &children {
        parent.spawn(name).unwrap();
        write_child_content(&parent.conn, content);
    }
    Family { parent, children }
}

/// 父 integrator（current job 以 child_inputs 取 names 的子產出）產出父 candidate（JobOutput）並形成 ship candidate；
/// 回傳父 merge 對帳後推出的 DoneRecord（merge 已入 target）。
fn integrate(family: &Family, names: &[&str]) -> DoneRecord {
    let conn = family.conn();
    let parent = family.parent.facts.claim.clone();
    let template = ClaimFactsBuilder::new(parent.id.as_ref())
        .accepted_candidate(&format!("tree-{}-integrated", parent.id), "T0")
        .build();
    let mut job = template.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from(format!("job-integrate-{}", parent.id)),
        attempt: 1,
    };
    job.input.child_inputs = names
        .iter()
        .map(|name| (ChildName::from(*name), family.output(name)))
        .collect();
    write::insert_job(conn, &job).unwrap();
    let mut candidate = template.candidates[0].clone();
    candidate.lineage.origin = CandidateOrigin::JobOutput(job.r#ref.clone());
    let acceptance = candidate.accepted.as_mut().unwrap();
    acceptance.by_job = Some(job.r#ref.clone());
    acceptance.seq = Seq(7_000);
    insert_accepted_candidate(conn, &candidate);
    let ship = ShipCandidate::new(
        parent.id.clone(),
        candidate.id.clone(),
        TargetTip {
            repo: parent.repo.clone(),
            branch: parent.target_branch.clone(),
            commit: CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from(format!("merged-{}", parent.id)),
        None,
        Seq(7_001),
    );
    write::insert_ship_candidate(conn, &ship).unwrap();
    DoneRecord {
        ship_candidate: ship.id,
        merge_operation: OperationId::from(format!("merge-{}", parent.id)),
        merge_commit: CommitId::from(format!("M-{}", parent.id)),
        closing_operations: Vec::new(),
    }
}

fn facts_seq(conn: &Connection) -> i64 {
    count(conn, "SELECT next - 1 FROM sequence WHERE name = 'facts'")
}

/// (closure_kind, closure_seq, closure_unix)；未結案為 (None, None, None)。
fn closure_columns(
    conn: &Connection,
    claim: &ClaimId,
) -> (Option<String>, Option<i64>, Option<i64>) {
    conn.query_row(
        "SELECT closure_kind, closure_seq, closure_unix FROM claims WHERE claim_id = ?1",
        [claim.as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

/// 子 claim 的 reject 結案是 Core 的 `Reject{parent_closed:<parent>}` decision（含 decision_clock）所決定。
fn parent_closed_reject(conn: &Connection, child: &ClaimId) -> (String, String) {
    conn.query_row(
        "SELECT json_extract(c.closure_json, '$.reason'), d.origin
         FROM claims c JOIN decisions d ON d.decision_id = json_extract(c.closure_json, '$.decided_by')
         JOIN decision_clock k ON k.decision_id = d.decision_id
         WHERE c.claim_id = ?1 AND c.closure_kind = 'reject' AND d.kind = 'reject' AND d.claim_id = ?1",
        [child.as_ref()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

fn borrowed_done(done: &DoneRecord, child: &ClaimId) -> Closure {
    Closure::Done(DoneRecord {
        closing_operations: vec![OperationId::from(format!("ref-{child}"))],
        ..done.clone()
    })
}

fn cascade_rollback_state(conn: &Connection, claims: &[ClaimId]) -> Vec<String> {
    let mut state = Vec::new();
    let mut sequence = conn
        .prepare("SELECT name, next FROM sequence ORDER BY name")
        .unwrap();
    let rows = sequence
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap();
    for row in rows {
        let (name, next) = row.unwrap();
        state.push(format!("sequence:{name}:{next}"));
    }
    for claim in claims {
        state.push(format!(
            "closure:{claim}:{:?}",
            closure_columns(conn, claim)
        ));
    }
    for (name, sql) in [
        ("decisions", "SELECT count(*) FROM decisions"),
        ("decision_clock", "SELECT count(*) FROM decision_clock"),
        (
            "retained_refs",
            "SELECT count(*) FROM candidate_refs WHERE retain_until_unix IS NOT NULL",
        ),
        ("budget_holds", "SELECT count(*) FROM budget_holds"),
        ("budget_ledger", "SELECT count(*) FROM budget_ledger"),
    ] {
        state.push(format!("{name}:{}", count(conn, sql)));
    }
    state
}

#[test]
fn paused_child_defers_parent_done_and_all_sibling_closures_until_resume() {
    use thala_domain::projection::PauseKey;
    use thala_store::write::pauses;
    for integrated in [true, false] {
        let family = family("pause-family", &["research", "other"]);
        let conn = family.conn();
        let parent = &family.parent.facts.claim.id;
        let child = family.child("research");
        let other = family.child("other");
        let done = Closure::Done(integrate(
            &family,
            if integrated {
                &["other", "research"]
            } else {
                &["other"]
            },
        ));
        let scope = PauseKey::Claim(child.clone());
        pauses::pause(conn, &scope, "cli", "確認結果").unwrap();
        let before = facts_seq(conn);
        let result = write::close_claim(conn, parent, &done, 5_000, 60);
        assert!(matches!(result, Err(StoreError::ClaimPaused)), "{result:?}");
        assert_eq!(facts_seq(conn), before);
        for id in [parent, &child, &other] {
            assert_eq!(closure_columns(conn, id), (None, None, None));
        }
        assert!(pauses::resume(conn, &scope, "cli", None).unwrap().changed);
        write::close_claim(conn, parent, &done, 5_100, 60).unwrap();
        assert_eq!(closure_columns(conn, parent).0.as_deref(), Some("done"));
        assert_eq!(closure_columns(conn, &other).0.as_deref(), Some("done"));
        assert_eq!(
            closure_columns(conn, &child).0.as_deref(),
            Some(if integrated { "done" } else { "reject" })
        );
    }
}

#[test]
fn m5_wp16_parent_done_closes_integrated_children_same_transaction() {
    // F-CHD26：父 done 的同一結案交易，已整合的子 claim 以父的 ship／merge 紀錄 Done。
    let family = family("cc26", &["research", "other"]);
    let conn = family.conn();
    let parent = family.parent.facts.claim.id.clone();
    // 夾具自證：兩個子 claim 都有 spawn 列且就緒，父端 loader 以同一判定推得 child_outputs。
    for name in ["research", "other"] {
        let loaded = facts::load_claim_facts(conn, &family.child(name)).unwrap();
        assert!(loaded.spawn_record.is_some(), "{name} 缺 spawn_record");
        assert_eq!(
            child_output_ready(&loaded),
            Some(family.output(name)),
            "{name}"
        );
    }
    assert_eq!(
        facts::load_claim_facts(conn, &parent)
            .unwrap()
            .child_outputs,
        BTreeMap::from([
            (family.child("research"), family.output("research")),
            (family.child("other"), family.output("other")),
        ])
    );
    let done = integrate(&family, &["research", "other"]);
    let holds = count(conn, "SELECT count(*) FROM budget_holds");
    let before = facts_seq(conn);
    write::close_claim(conn, &parent, &Closure::Done(done.clone()), 5_000, 60).unwrap();
    let after = facts_seq(conn);
    let (kind, parent_seq, parent_unix) = closure_columns(conn, &parent);
    assert_eq!(kind.as_deref(), Some("done"));
    let parent_seq = parent_seq.unwrap();
    assert!(before < parent_seq && parent_seq <= after);
    for name in ["research", "other"] {
        let child = family.child(name);
        let (kind, seq, unix) = closure_columns(conn, &child);
        assert_eq!(kind.as_deref(), Some("done"), "{name} 未隨父結案");
        let seq = seq.unwrap();
        assert!(
            parent_seq < seq && seq <= after,
            "{name} 的結案必須寫在父結案的同一交易（{before} < {parent_seq} < {seq} ≤ {after}）"
        );
        assert_eq!(unix, parent_unix, "{name}");
        assert_eq!(
            facts::load_claim_facts(conn, &child).unwrap().claim.closure,
            Some(borrowed_done(&done, &child)),
            "{name}：ship／merge 借用父的，closing 操作取子 claim 在就緒 candidate 上成功者"
        );
        assert_eq!(
            count(
                conn,
                &format!("SELECT retain_until_unix FROM candidate_refs WHERE claim_id = '{child}'")
            ),
            5_060,
            "{name}"
        );
    }
    assert_eq!(
        count(conn, "SELECT count(*) FROM decisions WHERE kind = 'reject'"),
        0
    );
    assert_eq!(count(conn, "SELECT count(*) FROM budget_holds"), holds);
}

#[test]
fn m5_wp16_parent_done_rejects_unintegrated_open_child() {
    // F-CHD27：已整合者 Done；未整合（仍就緒，但父 plan 改版後不再對應）者走 reject 級聯單元；已 reject 者不動。
    let family = family("cc27", &["research", "other", "third"]);
    let conn = family.conn();
    let parent = family.parent.facts.claim.id.clone();
    let (research, other, third) = (
        family.child("research"),
        family.child("other"),
        family.child("third"),
    );
    write::cancel_claim(conn, &third, "operator cancelled", 4_000, 60).unwrap();
    let third_before = closure_columns(conn, &third);
    let mut stale = family.children["other"].facts.jobs[0].clone();
    stale.r#ref = JobRef {
        job: JobId::from(format!("job-stale-{other}")),
        attempt: 1,
    };
    stale.state = JobState::Launched(old_runtime("stale"));
    stale.last_runtime_envelope = Some(old_runtime("stale"));
    stale.current = false;
    write::insert_job(conn, &stale).unwrap();
    assert_eq!(
        child_output_ready(&facts::load_claim_facts(conn, &other).unwrap()),
        Some(family.output("other")),
        "夾具：other 仍就緒，只是父不再整合它"
    );
    let done = integrate(&family, &["research"]);
    write::close_claim(conn, &parent, &Closure::Done(done.clone()), 5_000, 60).unwrap();
    assert_eq!(
        facts::load_claim_facts(conn, &research)
            .unwrap()
            .claim
            .closure,
        Some(borrowed_done(&done, &research))
    );
    assert_eq!(
        parent_closed_reject(conn, &other),
        (format!("parent_closed:{parent}"), "core".to_owned()),
        "未整合的子 claim 不得被標 Done，也不得留成孤兒"
    );
    let cancel: (String, String) = conn
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1",
            [stale.r#ref.job.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancel, ("claim_rejected".into(), "core".into()));
    assert_eq!(closure_columns(conn, &third), third_before);
    assert_eq!(
        count(
            conn,
            &format!(
                "SELECT count(*) FROM decisions WHERE claim_id = '{third}' AND kind = 'reject'"
            )
        ),
        1
    );
    assert_eq!(closure_columns(conn, &parent).0.as_deref(), Some("done"));
}

#[test]
fn m5_wp16_parent_done_never_rolls_back_after_merge() {
    // F-CHD28：merge 已入 target，分區結果不構成回滾理由；只有 store 真錯誤回滾，且重推可完成。
    let family = family("cc28", &["research", "other"]);
    let conn = family.conn();
    let parent = family.parent.facts.claim.id.clone();
    let (research, other) = (family.child("research"), family.child("other"));
    let done = integrate(&family, &["research", "other"]);
    // (1) merge 後、close 前主 agent `thala cancel P+research`。
    write::cancel_claim(conn, &research, "operator cancelled after merge", 4_500, 60).unwrap();
    let research_before = closure_columns(conn, &research);
    // (2) other 在 merge 後出現新的已採信 candidate → 不再就緒。
    family.newer_output("other");
    assert_eq!(
        child_output_ready(&facts::load_claim_facts(conn, &other).unwrap()),
        None
    );
    // 注入 store 錯誤：子 claim 的結案寫入被擋 → 整個父結案交易回滾，父子都未結案。
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER inject_child_close BEFORE UPDATE OF closure_kind ON main.claims
           WHEN NEW.claim_id = '{other}' BEGIN SELECT RAISE(ABORT, 'injected'); END;"
    ))
    .unwrap();
    assert!(
        write::close_claim(conn, &parent, &Closure::Done(done.clone()), 5_000, 60).is_err(),
        "子 claim 結案失敗必須讓整個父結案交易回滾"
    );
    assert_eq!(closure_columns(conn, &parent), (None, None, None));
    assert_eq!(closure_columns(conn, &other), (None, None, None));
    assert_eq!(closure_columns(conn, &research), research_before);
    conn.execute_batch("DROP TRIGGER temp.inject_child_close;")
        .unwrap();
    // 下一次重推 Close：父 Done 成功，other 走 reject 分區，已 cancel 者不動。
    write::close_claim(conn, &parent, &Closure::Done(done), 5_100, 60).unwrap();
    assert_eq!(closure_columns(conn, &parent).0.as_deref(), Some("done"));
    assert_eq!(
        parent_closed_reject(conn, &other),
        (format!("parent_closed:{parent}"), "core".to_owned())
    );
    assert_eq!(closure_columns(conn, &research), research_before);
}

#[test]
fn m5_wp16_parent_done_cascade_store_error_rolls_back_all_children() {
    // CC9-2 / F-CHD28: both children begin open and ready. The name order writes research Done
    // before third's parent_closed reject, so either injected UPDATE proves atomic rollback.
    for (case, failed_child_name) in [("research", "research"), ("third", "third")] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite3");
        let receipt = thala_store::connection::open_path(&path).unwrap();
        let family = family_with_connection(
            TestConnection::Path(receipt),
            &format!("cc9-{case}"),
            &["research", "third"],
        );
        let parent = family.parent.facts.claim.id.clone();
        let research = family.child("research");
        let third = family.child("third");
        let claims = [parent.clone(), research.clone(), third.clone()];
        for name in ["research", "third"] {
            let child = family.child(name);
            let loaded = facts::load_claim_facts(family.conn(), &child).unwrap();
            assert!(loaded.spawn_record.is_some(), "{name} 缺 spawn_record");
            assert_eq!(
                child_output_ready(&loaded),
                Some(family.output(name)),
                "{name}"
            );
            assert_eq!(closure_columns(family.conn(), &child), (None, None, None));
        }
        let done = integrate(&family, &["research"]);
        let before = cascade_rollback_state(family.conn(), &claims);
        let holds_before = count(family.conn(), "SELECT count(*) FROM budget_holds");
        // Test-local faulty snapshots prove that both a parent-only check and a missed later
        // child failure are distinguishable by the full rollback assertion below.
        let mut parent_only_leak = before.clone();
        let parent_closure = parent_only_leak
            .iter_mut()
            .find(|row| row.starts_with(&format!("closure:{parent}:")))
            .unwrap();
        *parent_closure = format!("closure:{parent}:(Some(\"done\"), Some(1), Some(5000))");
        assert_ne!(
            parent_only_leak, before,
            "control: parent-only closure leak must be detected"
        );
        let mut earlier_child_leak = before.clone();
        let child_closure = earlier_child_leak
            .iter_mut()
            .find(|row| row.starts_with(&format!("closure:{research}:")))
            .unwrap();
        *child_closure = format!("closure:{research}:(Some(\"done\"), Some(2), Some(5000))");
        assert_ne!(
            earlier_child_leak, before,
            "control: a later reject fault must expose an earlier integrated-child Done leak"
        );
        family
            .conn()
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER inject_cc9_{case} BEFORE UPDATE OF closure_kind ON main.claims
                   WHEN NEW.claim_id = 'cc9-{case}+{failed_child_name}'
                   BEGIN SELECT RAISE(ABORT, 'cc9-injected-{failed_child_name}'); END;"
            ))
            .unwrap();
        let error = write::close_claim_with_retention(
            family.conn(),
            &parent,
            &Closure::Done(done.clone()),
            5_000,
            60,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("cc9-injected-{failed_child_name}")),
            "必須保留注入錯誤標記，實際錯誤：{error}"
        );
        assert_eq!(
            cascade_rollback_state(family.conn(), &claims),
            before,
            "{failed_child_name} closure UPDATE 失敗後不得留下父、前序子 Done、decision、sequence、ref retention 或 hold 的部分寫入"
        );
        drop(family);

        // Reopen through the production path: TEMP trigger vanished and the failed transaction
        // left no durable partial state. The same parent Done can then be retried.
        let receipt = thala_store::connection::open_path(&path).unwrap();
        assert_eq!(
            count(
                &receipt,
                &format!(
                    "SELECT count(*) FROM sqlite_temp_master WHERE name = 'inject_cc9_{case}'"
                )
            ),
            0,
            "TEMP fault trigger must not survive reopening"
        );
        assert_eq!(
            cascade_rollback_state(&receipt, &claims),
            before,
            "reopened database must retain the full rollback state"
        );
        write::close_claim_with_retention(
            &receipt,
            &parent,
            &Closure::Done(done.clone()),
            5_000,
            60,
        )
        .unwrap();
        assert_eq!(
            closure_columns(&receipt, &parent).0.as_deref(),
            Some("done")
        );
        assert_eq!(
            facts::load_claim_facts(&receipt, &research)
                .unwrap()
                .claim
                .closure,
            Some(borrowed_done(&done, &research)),
            "integrated child must borrow parent ship/merge and close on its own ready candidate"
        );
        assert_eq!(
            parent_closed_reject(&receipt, &third),
            (format!("parent_closed:{parent}"), "core".to_owned())
        );
        for child in [&research, &third] {
            assert_eq!(
                count(
                    &receipt,
                    &format!(
                        "SELECT retain_until_unix FROM candidate_refs WHERE claim_id = '{child}'"
                    )
                ),
                5_060,
                "child candidate refs must be retained through parent closure"
            );
        }
        assert_eq!(
            count(
                &receipt,
                &format!(
                    "SELECT count(*) FROM decisions WHERE claim_id = '{third}' AND kind = 'reject'"
                )
            ),
            1,
            "retry must write exactly one parent_closed reject decision"
        );
        assert_eq!(
            count(&receipt, "SELECT count(*) FROM budget_holds"),
            holds_before,
            "cascade must not create or settle budget holds"
        );
    }
}

#[cfg(unix)]
#[test]
fn m5_wp16_parent_done_cascade_abort_before_after() {
    use std::os::unix::process::ExitStatusExt;

    for mode in ["before", "after"] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store.sqlite3");
        let receipt = thala_store::connection::open_path(&path).unwrap();
        let family = family_with_connection(
            TestConnection::Path(receipt),
            &format!("cc9-abort-{mode}"),
            &["research", "third"],
        );
        let parent = family.parent.facts.claim.id.clone();
        let research = family.child("research");
        let third = family.child("third");
        let claims = [parent.clone(), research.clone(), third.clone()];
        for name in ["research", "third"] {
            let child = family.child(name);
            let loaded = facts::load_claim_facts(family.conn(), &child).unwrap();
            assert!(loaded.spawn_record.is_some(), "{name} 缺 spawn_record");
            assert_eq!(
                child_output_ready(&loaded),
                Some(family.output(name)),
                "{name}"
            );
            assert_eq!(closure_columns(family.conn(), &child), (None, None, None));
        }
        let done = integrate(&family, &["research"]);
        let before = cascade_rollback_state(family.conn(), &claims);
        let holds_before = count(family.conn(), "SELECT count(*) FROM budget_holds");
        assert_eq!(closure_columns(family.conn(), &parent), (None, None, None));
        assert_eq!(
            count(
                family.conn(),
                "SELECT count(*) FROM decisions WHERE kind = 'reject'"
            ),
            0
        );
        drop(family);

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "m5_wp16_parent_done_cascade_abort_helper",
                "--nocapture",
            ])
            .env_clear()
            .env("THALA_TEST_WP16_CLOSE_DB", &path)
            .env("THALA_TEST_WP16_CLOSE_PARENT", parent.as_ref())
            .env(
                "THALA_TEST_WP16_CLOSE_DONE",
                serde_json::to_string(&done).unwrap(),
            )
            .env("THALA_TEST_WP16_CLOSE_MODE", mode)
            .current_dir(directory.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.signal(),
            Some(libc::SIGABRT),
            "{mode}: 子行程必須由指定結案點 SIGABRT；status={:?}, stdout={}, stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let receipt = thala_store::connection::open_path(&path).unwrap();
        if mode == "before" {
            assert_eq!(
                cascade_rollback_state(&receipt, &claims),
                before,
                "close 呼叫前 abort 不得改動持久狀態"
            );
            assert_eq!(closure_columns(&receipt, &parent), (None, None, None));
            assert_eq!(closure_columns(&receipt, &research), (None, None, None));
            assert_eq!(closure_columns(&receipt, &third), (None, None, None));
            write::close_claim_with_retention(
                &receipt,
                &parent,
                &Closure::Done(done.clone()),
                5_000,
                60,
            )
            .unwrap();
        }

        assert_eq!(
            facts::load_claim_facts(&receipt, &parent)
                .unwrap()
                .claim
                .closure,
            Some(Closure::Done(done.clone())),
            "父 claim 必須以傳入的 ship／merge closing 操作完成 Done"
        );
        assert_eq!(
            facts::load_claim_facts(&receipt, &research)
                .unwrap()
                .claim
                .closure,
            Some(borrowed_done(&done, &research)),
            "已整合子 claim 必須借用父 ship/merge 並使用自己的成功 closing 操作"
        );
        assert_eq!(
            parent_closed_reject(&receipt, &third),
            (format!("parent_closed:{parent}"), "core".to_owned())
        );
        assert_eq!(
            count(
                &receipt,
                &format!(
                    "SELECT retain_until_unix FROM candidate_refs WHERE claim_id = '{research}'"
                )
            ),
            5_060
        );
        assert_eq!(
            count(
                &receipt,
                &format!("SELECT retain_until_unix FROM candidate_refs WHERE claim_id = '{third}'")
            ),
            5_060
        );
        assert_eq!(
            count(
                &receipt,
                &format!(
                    "SELECT count(*) FROM decisions WHERE claim_id = '{third}' AND kind = 'reject'"
                )
            ),
            1,
            "未整合子應恰有一筆 parent_closed reject"
        );
        assert_eq!(
            count(&receipt, "SELECT count(*) FROM budget_holds"),
            holds_before,
            "父結案級聯不得新增或結算 hold"
        );

        let closed = cascade_rollback_state(&receipt, &claims);
        let retry =
            write::close_claim_with_retention(&receipt, &parent, &Closure::Done(done), 5_000, 60)
                .unwrap_err();
        assert!(
            retry.to_string().contains("已結案"),
            "重送必須遵循 AlreadyClosed 契約：{retry}"
        );
        assert_eq!(
            cascade_rollback_state(&receipt, &claims),
            closed,
            "AlreadyClosed 重送不得新增 closure、reject、sequence、retention 或 hold 列"
        );
    }
}

#[cfg(unix)]
#[test]
fn m5_wp16_parent_done_cascade_abort_helper() {
    let Some(path) = std::env::var_os("THALA_TEST_WP16_CLOSE_DB") else {
        return;
    };
    let parent = ClaimId::from(std::env::var("THALA_TEST_WP16_CLOSE_PARENT").unwrap());
    let done: DoneRecord =
        serde_json::from_str(&std::env::var("THALA_TEST_WP16_CLOSE_DONE").unwrap()).unwrap();
    let mode = std::env::var("THALA_TEST_WP16_CLOSE_MODE").unwrap();
    assert!(matches!(mode.as_str(), "before" | "after"));
    let connection = thala_store::connection::open_path(std::path::Path::new(&path)).unwrap();
    if mode == "before" {
        std::process::abort();
    }
    write::close_claim_with_retention(&connection, &parent, &Closure::Done(done), 5_000, 60)
        .unwrap();
    std::process::abort();
}

#[test]
fn m5_wp16_cleanup_protects_child_inputs() {
    // F-CHD30：父 integrator 的 current job 以 child_inputs 引用子 candidate → 子 claim 的 cleanup 保護；收取後解除。
    let family = family("cc30", &["research"]);
    let conn = family.conn();
    let child = family.child("research");
    let output = family.output("research");
    // 子 claim 之後有更新的已採信 candidate：output 不再是子 claim 的 terminal candidate，只剩 child_inputs 引用它。
    family.newer_output("research");
    let build = JobRef {
        job: JobId::from(format!("job-build-{child}")),
        attempt: 1,
    };
    let worktree = WorktreeIntent {
        id: WorktreeId(format!("{}@{}", build.job, build.attempt)),
        job: build.clone(),
        claim: child.clone(),
        path: "tmp/cc30-research".into(),
        branch: None,
        temp_ref: None,
    };
    write::insert_worktree_intent(conn, &worktree).unwrap();
    write::append_worktree_event(conn, &worktree.id, &WorktreeEvent::Created).unwrap();
    let parent = family.parent.facts.claim.id.clone();
    let mut integrator = family.children["research"].facts.jobs[0].clone();
    integrator.r#ref = JobRef {
        job: JobId::from(format!("job-integrate-{parent}")),
        attempt: 1,
    };
    integrator.claim = parent.clone();
    integrator.input.candidate_input = None;
    integrator.input.child_inputs = BTreeMap::from([(ChildName::from("research"), output.clone())]);
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "parent-runtime".into(),
        pid: 41,
        process_start_time: 42,
        process_group_id: 43,
        nonce: "cc30-integrator".into(),
    };
    integrator.state = JobState::Launched(runtime.clone());
    integrator.last_runtime_envelope = Some(runtime.clone());
    integrator.current = true;
    integrator.reservation = ReservationId::from(format!("reservation-integrate-{parent}"));
    write::insert_job(conn, &integrator).unwrap();
    // 收取需要 job 綁定的 claim budget 預留（Estimate → Reserve → Bind）。
    for (index, (kind, bound)) in [
        (LedgerKind::Estimate, false),
        (LedgerKind::Reserve, false),
        (LedgerKind::Bind, true),
    ]
    .into_iter()
    .enumerate()
    {
        write::insert_ledger_entry(
            conn,
            &LedgerEntry {
                id: LedgerEntryId::from(format!("{parent}-integrate-ledger-{index}")),
                budget: family.parent.facts.budgets[0].id.clone(),
                reservation: integrator.reservation.clone(),
                kind,
                amount: Units(10),
                job: bound.then(|| integrator.r#ref.clone()),
                settlement_key: None,
                seq: Seq(9_000 + index as u64),
            },
        )
        .unwrap();
    }
    let outcome = |expected: WorktreeOutcome| {
        let mut loaded = facts::load_claim_facts(conn, &child).unwrap();
        loaded.current_runtime_instance_id = "current-runtime".into();
        let record = loaded
            .worktrees
            .iter()
            .find(|record| record.intent.id == worktree.id)
            .unwrap();
        let condition = worktree_condition(&loaded, record);
        assert_eq!(worktree_cleanup(record, &condition), expected);
        loaded.cleanup_candidate_references.contains(&output)
    };
    assert!(
        outcome(WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::StillReferenced],
        }),
        "child_inputs 引用的子 candidate 必須受 cleanup 保護"
    );
    let result = JobResult {
        binding: JobResultBinding {
            job: integrator.r#ref.clone(),
            stage_contract_digest: integrator.stage_contract_digest,
            input_manifest_digest: integrator.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id.clone(),
            resolved_agent_model: integrator.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    write::harvest_job_result(
        conn,
        &write::HarvestRecord {
            job: integrator.r#ref.clone(),
            result,
            isolation: JobIsolation::SameUidOptIn,
            candidate: None,
            evidence: None,
            settle: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{parent}-integrate-settle")),
                budget: family.parent.facts.budgets[0].id.clone(),
                reservation: integrator.reservation.clone(),
                kind: LedgerKind::Settle,
                amount: Units(4),
                job: Some(integrator.r#ref.clone()),
                settlement_key: Some(SettlementKey::new(format!(
                    "{}:{}:terminal",
                    integrator.r#ref.job, integrator.r#ref.attempt
                ))),
                seq: Seq(0),
            }),
            release: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{parent}-integrate-release")),
                budget: family.parent.facts.budgets[0].id.clone(),
                reservation: integrator.reservation.clone(),
                kind: LedgerKind::Release,
                amount: Units(6),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            }),
            quota: None,
            quality: None,
        },
        6_000,
    )
    .unwrap();
    assert!(
        !outcome(WorktreeOutcome::Delete),
        "job terminal 收取後不再保護（否則永久保護）"
    );
}

/// r7c（(i)）：父 integrator job（`child_inputs`＝inputs、`candidate_input`＝None、非 current）與其
/// JobOutput candidate（已採信，綁定該 job）；label 區分 job、reservation 與 tree。
fn integrator_output(
    family: &Family,
    label: &str,
    inputs: &[(&str, &CandidateId)],
) -> (Job, Candidate) {
    let parent = family.parent.facts.claim.id.clone();
    let template = ClaimFactsBuilder::new(parent.as_ref())
        .accepted_candidate(&format!("tree-{parent}-{label}"), "T0")
        .build();
    let mut job = template.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from(format!("job-{label}-{parent}")),
        attempt: 1,
    };
    job.reservation = ReservationId::from(format!("reservation-{label}-{parent}"));
    job.current = false;
    job.input.candidate_input = None;
    job.input.child_inputs = inputs
        .iter()
        .map(|(name, candidate)| (ChildName::from(*name), (*candidate).clone()))
        .collect();
    let mut candidate = template.candidates[0].clone();
    candidate.lineage.origin = CandidateOrigin::JobOutput(job.r#ref.clone());
    candidate.accepted.as_mut().unwrap().by_job = Some(job.r#ref.clone());
    (job, candidate)
}

/// 指向 candidate 的 (parent_candidate_id, kind)，依內容排序。
fn edges_into(conn: &Connection, candidate: &CandidateId) -> Vec<(String, String)> {
    conn.prepare(
        "SELECT parent_candidate_id, kind FROM candidate_edges WHERE child_candidate_id = ?1
         ORDER BY parent_candidate_id, kind",
    )
    .unwrap()
    .query_map([candidate.as_ref()], |row| Ok((row.get(0)?, row.get(1)?)))
    .unwrap()
    .collect::<Result<Vec<_>, _>>()
    .unwrap()
}

fn child_output_edges(outputs: &[&CandidateId]) -> Vec<(String, String)> {
    let mut edges = outputs
        .iter()
        .map(|output| (output.to_string(), "child_output".to_owned()))
        .collect::<Vec<_>>();
    edges.sort();
    edges
}

#[test]
fn m5_wp16_integrator_edges_one_per_child_input() {
    // F-CHD32：integrator 產出（JobOutput）對每個 child_inputs 值恰寫一條 child_output 邊、沒有 chain_input；
    // 只讀 candidate_input 會少邊；不驗靜態事實，不屬 <P>+<name>、無 spawn 列或未採信的 candidate 也會成為子產出邊。
    let family = family("cc32", &["research", "other"]);
    let conn = family.conn();
    let parent = family.parent.facts.claim.clone();
    let (research, other) = (family.output("research"), family.output("other"));
    let (job, candidate) = integrator_output(
        &family,
        "integrate",
        &[("research", &research), ("other", &other)],
    );
    write::insert_job(conn, &job).unwrap();
    insert_accepted_candidate(conn, &candidate);
    assert_eq!(
        edges_into(conn, &candidate.id),
        child_output_edges(&[&research, &other])
    );

    // 無 spawn 列：直連建立的 `<P>~legacy`（M1～M4 形式），其已採信 candidate。
    let legacy = ClaimId::from(format!("{}~legacy", parent.id));
    let mut legacy_claim = parent.clone();
    legacy_claim.id = legacy.clone();
    legacy_claim.parent = Some(parent.id.clone());
    write::insert_claim(conn, &legacy_claim).unwrap();
    let legacy_facts = ClaimFactsBuilder::new(legacy.as_ref())
        .accepted_candidate("tree-cc32-legacy", "T0")
        .build();
    let mut legacy_job = legacy_facts.jobs[0].clone();
    legacy_job.r#ref = JobRef {
        job: JobId::from(format!("job-build-{legacy}")),
        attempt: 1,
    };
    legacy_job.reservation = ReservationId::from(format!("reservation-build-{legacy}"));
    write::insert_job(conn, &legacy_job).unwrap();
    let mut legacy_output = legacy_facts.candidates[0].clone();
    legacy_output.lineage.origin = CandidateOrigin::JobOutput(legacy_job.r#ref.clone());
    legacy_output.accepted.as_mut().unwrap().by_job = Some(legacy_job.r#ref.clone());
    insert_accepted_candidate(conn, &legacy_output);
    // 未採信：`<P>+research` 名下尚未採信的 candidate。
    let unaccepted = Candidate::new(
        family.child("research"),
        CandidateIdentity::Git {
            tree: TreeId::from("tree-cc32-unaccepted"),
            base: CommitId::from("T0"),
            work_diff: thala_domain::ids::WorkDiffId::from("wd-cc32-unaccepted"),
        },
        family.children["research"].facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    write::insert_candidate(conn, &unaccepted).unwrap();
    for (label, name, input) in [
        ("missing", "research", CandidateId::from("cc32-missing")),
        ("foreign", "research", other.clone()),
        ("unspawned", "legacy", legacy_output.id.clone()),
        ("unaccepted", "research", unaccepted.id.clone()),
    ] {
        let (job, mut candidate) = integrator_output(&family, label, &[(name, &input)]);
        write::insert_job(conn, &job).unwrap();
        candidate.accepted = None;
        let error = write::insert_candidate(conn, &candidate).unwrap_err();
        assert!(
            matches!(&error, StoreError::InvalidData(message) if message.contains("child_inputs")),
            "{label}: {error:?}"
        );
        assert_eq!(
            count(
                conn,
                &format!(
                    "SELECT count(*) FROM candidates WHERE candidate_id = '{}'",
                    candidate.id
                )
            ),
            0,
            "{label}：candidate 與邊必須整體回滾"
        );
        assert!(edges_into(conn, &candidate.id).is_empty(), "{label}");
    }
}

#[test]
fn m5_wp16_harvest_accepts_child_input_superseded_by_newer_child_candidate() {
    // F-CHD33：integrator 執行中子 claim 又有更新的已採信 candidate；套用 legacy「子 claim 最新已採信者」規則，
    // harvest 交易會整體回滾、reservation 不 release。邊必須指向 manifest 宣告的那個子 candidate。
    let family = family("cc33", &["research", "other"]);
    let conn = family.conn();
    let parent = family.parent.facts.claim.id.clone();
    let budget = family.parent.facts.budgets[0].id.clone();
    let (research, other) = (family.output("research"), family.output("other"));
    let (mut job, candidate) = integrator_output(
        &family,
        "integrate",
        &[("research", &research), ("other", &other)],
    );
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "parent-runtime".into(),
        pid: 51,
        process_start_time: 52,
        process_group_id: 53,
        nonce: "cc33-integrator".into(),
    };
    job.state = JobState::Launched(runtime.clone());
    job.last_runtime_envelope = Some(runtime.clone());
    job.current = true;
    write::insert_job(conn, &job).unwrap();
    for (index, (kind, bound)) in [
        (LedgerKind::Estimate, false),
        (LedgerKind::Reserve, false),
        (LedgerKind::Bind, true),
    ]
    .into_iter()
    .enumerate()
    {
        write::insert_ledger_entry(
            conn,
            &LedgerEntry {
                id: LedgerEntryId::from(format!("{parent}-integrate-ledger-{index}")),
                budget: budget.clone(),
                reservation: job.reservation.clone(),
                kind,
                amount: Units(10),
                job: bound.then(|| job.r#ref.clone()),
                settlement_key: None,
                seq: Seq(9_000 + index as u64),
            },
        )
        .unwrap();
    }
    // integrator 執行中，research 子 claim 產出更新的已採信 candidate。
    let newer = family.newer_output("research");
    assert_ne!(newer, research);
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id.clone(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    write::harvest_job_result(
        conn,
        &write::HarvestRecord {
            job: job.r#ref.clone(),
            result,
            isolation: JobIsolation::SameUidOptIn,
            candidate: Some(candidate.clone()),
            evidence: None,
            settle: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{parent}-integrate-settle")),
                budget: budget.clone(),
                reservation: job.reservation.clone(),
                kind: LedgerKind::Settle,
                amount: Units(4),
                job: Some(job.r#ref.clone()),
                settlement_key: Some(SettlementKey::new(format!(
                    "{}:{}:terminal",
                    job.r#ref.job, job.r#ref.attempt
                ))),
                seq: Seq(0),
            }),
            release: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{parent}-integrate-release")),
                budget: budget.clone(),
                reservation: job.reservation.clone(),
                kind: LedgerKind::Release,
                amount: Units(6),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            }),
            quota: None,
            quality: None,
        },
        6_000,
    )
    .expect("子 claim 有更新的 candidate，manifest 宣告的子產出仍是合法輸入");
    assert_eq!(
        edges_into(conn, &candidate.id),
        child_output_edges(&[&research, &other])
    );
    assert_eq!(
        count(
            conn,
            &format!(
                "SELECT count(*) FROM candidates WHERE candidate_id = '{}' AND accepted_seq IS NOT NULL",
                candidate.id
            )
        ),
        1
    );
    assert_eq!(
        count(
            conn,
            &format!(
                "SELECT count(*) FROM budget_ledger WHERE reservation_id = '{}' AND kind = 'release'",
                job.reservation
            )
        ),
        1,
        "reservation 必須 release"
    );
}

#[test]
fn m5_chd15_spawn_transaction_idempotent_store_unit() {
    for table in [
        "decisions",
        "specs",
        "claims",
        "authorization",
        "budgets",
        "budget_holds",
        "child_claim_spawns",
        "claim_clock",
    ] {
        let mut parent = parent(
            &format!("chd15{}", table.len()),
            Some(allowance(&["research"], 40, 100, 3)),
            false,
        );
        let intent = parent.intent("research").unwrap();
        let before = count(&parent.conn, "SELECT count(*) FROM claims")
            + count(&parent.conn, "SELECT count(*) FROM budget_holds");
        parent
            .conn
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER inject_{table} BEFORE INSERT ON main.{table}
                   BEGIN SELECT RAISE(ABORT, 'injected'); END;"
            ))
            .unwrap();
        assert!(
            write::spawn_child_claim(&parent.conn, &intent, 2_000).is_err(),
            "{table}"
        );
        parent
            .conn
            .execute_batch(&format!("DROP TRIGGER temp.inject_{table};"))
            .unwrap();
        let after = count(&parent.conn, "SELECT count(*) FROM claims")
            + count(&parent.conn, "SELECT count(*) FROM budget_holds");
        assert_eq!(before, after, "{table} 注入後必須整體回滾");
        assert_eq!(
            count(&parent.conn, "SELECT count(*) FROM child_claim_spawns"),
            0
        );
        // 同 intent 重送 → 第一次建立、第二次冪等
        let first = write::spawn_child_claim(&parent.conn, &intent, 2_000)
            .unwrap()
            .unwrap();
        let again = write::spawn_child_claim(&parent.conn, &intent, 2_001)
            .unwrap()
            .unwrap();
        assert_eq!(first, again);
        // 不同 intent（同名）→ SpawnConflict
        let mut conflicting = intent.clone();
        conflicting.spec_template_digest = Digest([5; 32]);
        let mut value = serde_json::to_value(&conflicting).unwrap();
        value.as_object_mut().unwrap().remove("intent_digest");
        conflicting.intent_digest = Digest::of(&value);
        assert_eq!(
            write::spawn_child_claim(&parent.conn, &conflicting, 2_002).unwrap(),
            Err(ChildClaimRefusalReason::SpawnConflict)
        );
        assert_eq!(
            count(&parent.conn, "SELECT count(*) FROM child_claim_spawns"),
            1
        );
    }
}

#[test]
fn m5_chd16_parent_reject_cascade_store_unit() {
    let mut parent = parent(
        "chd16",
        Some(allowance(&["research", "other"], 40, 100, 3)),
        false,
    );
    parent.spawn("research").unwrap();
    parent.spawn("other").unwrap();
    let running = ClaimId::from("chd16+research");
    parent
        .conn
        .execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
               stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
               generation, state, is_current, terminal_collected, created_seq, launched_unix)
             VALUES ('chd16-run', 1, ?1, 'build', 'builder', 'claude', 'haiku', 'bash', 'd', 'd', '{}', 'd', 'r', 0, 'launched', 1, 0, 3, 10)",
            [running.as_ref()],
        )
        .unwrap();
    let holds_before = count(&parent.conn, "SELECT count(*) FROM budget_holds");
    write::cancel_claim(
        &parent.conn,
        &parent.facts.claim.id,
        "operator cancelled",
        3_000,
        60,
    )
    .unwrap();
    let rows: Vec<(String, String, String)> = {
        let mut statement = parent
            .conn
            .prepare(
                "SELECT c.claim_id, json_extract(c.closure_json, '$.decided_by'), d.origin
                 FROM claims c JOIN decisions d ON d.decision_id = json_extract(c.closure_json, '$.decided_by')
                 JOIN decision_clock k ON k.decision_id = d.decision_id
                 WHERE c.parent_claim_id = 'chd16' AND c.closure_kind = 'reject' AND d.kind = 'reject'
                 ORDER BY c.claim_id",
            )
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows
        .iter()
        .all(|(_, decided_by, origin)| decided_by.starts_with("cascade-") && origin == "core"));
    let cancel: (String, String) = parent
        .conn
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = 'chd16-run'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancel, ("claim_rejected".into(), "core".into()));
    assert_eq!(
        count(&parent.conn, "SELECT count(*) FROM budget_holds"),
        holds_before
    );
}

#[test]
fn m5_chd17_approve_without_allowance_supplements_parent_authorization() {
    // 半邊：下一 tick 推導 CreateChildClaim 由 WP16 守護；store 端驗同交易補 allowance。
    let parent = parent("chd17", None, false);
    let cap = allowance(&[], 30, 300, 5);
    let question = Question::ApproveChildClaim(ChildName::from("research"));
    let request = AnswerRequest {
        claim: parent.facts.claim.id.clone(),
        question: question.clone(),
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = write::request_answer(&parent.conn, &request).unwrap();
    write::apply_answer_request_with_child_allowance_cap(
        &parent.conn,
        &id,
        &step_asking(question.clone()),
        Some(&cap),
    )
    .unwrap();
    let (version, authorization) = latest_authorization(&parent.conn, &parent.facts.claim.id);
    assert_eq!(version, 2);
    assert_eq!(
        authorization.child_claim_allowance,
        Some(allowance(&["research"], 30, 30, 1))
    );
    assert_eq!(
        count(&parent.conn, "SELECT count(*) FROM decisions WHERE kind = 'authorization_changed' AND origin = 'main_agent_cli'"),
        1
    );
    assert_eq!(
        count(
            &parent.conn,
            "SELECT count(*) FROM decisions WHERE kind = 'child_claim_authorized'"
        ),
        1
    );
    // cap 為 None → 不補
    let uncapped = self::parent("chd17n", None, false);
    let request = AnswerRequest {
        claim: uncapped.facts.claim.id.clone(),
        ..request
    };
    let id = write::request_answer(&uncapped.conn, &request).unwrap();
    write::apply_answer_request(&uncapped.conn, &id, &step_asking(question)).unwrap();
    assert_eq!(
        latest_authorization(&uncapped.conn, &uncapped.facts.claim.id).0,
        1
    );
}

#[test]
fn m5_bud9_every_ledger_apply_site_sees_holds() {
    let mut parent = parent("bud9", Some(allowance(&["research"], 40, 100, 3)), false);
    parent.spawn("research").unwrap();
    let ledger = facts::load_ledger(&parent.conn, &parent.facts.claim.id).unwrap();
    assert!(ledger
        .iter()
        .any(|entry| entry.kind == LedgerKind::Hold && entry.job.is_none()));
    // limit 100、hold 40、父 job 再 reserve 70 → Overspend（ledger_apply 經 load_ledger 看得到 hold）。
    let budget = parent.facts.budgets[0].clone();
    let reserve = LedgerEntry {
        id: LedgerEntryId::from("bud9-reserve"),
        budget: budget.id.clone(),
        reservation: ReservationId::from("bud9-job"),
        kind: LedgerKind::Reserve,
        amount: Units(70),
        job: None,
        settlement_key: None,
        seq: Seq(9_000),
    };
    let estimate = LedgerEntry {
        id: LedgerEntryId::from("bud9-estimate"),
        kind: LedgerKind::Estimate,
        seq: Seq(8_999),
        ..reserve.clone()
    };
    let mut history = ledger.clone();
    thala_domain::budget::ledger_apply(&budget, &history, &estimate).unwrap();
    history.push(estimate);
    assert_eq!(
        thala_domain::budget::ledger_apply(&budget, &history, &reserve),
        Err(thala_domain::budget::LedgerError::Overspend)
    );
    // hold 類寫進 budget_holds、job 類寫進 budget_ledger；hold 類寫進 budget_ledger 被既有 kind CHECK 拒。
    assert_eq!(count(&parent.conn, "SELECT count(*) FROM budget_holds"), 1);
    assert_eq!(
        count(
            &parent.conn,
            "SELECT count(*) FROM budget_ledger WHERE reservation_id LIKE 'hold:%'"
        ),
        0
    );
    assert!(parent
        .conn
        .execute(
            "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq) VALUES ('x', ?1, 'hold:x', 'hold', 1, 1)",
            [budget.id.as_ref()],
        )
        .is_err());
    // api scope 與 cost view 查詢不含 hold。
    let cost = facts::load_cost_view(&parent.conn, &parent.facts.claim.id).unwrap();
    assert_eq!(
        (cost.claim_jobs_settled, cost.api_settled),
        (Units(0), Units(0))
    );
}

// ---- forge issue 讀回（§11.1 第 5 點 (e)）----

#[test]
fn m5_wp3_record_forge_issue_response_writes_check_and_applies_served_rule() {
    use thala_domain::forge::{ForgeObjectKey, ForgeResponseKind};
    let conn = open_fixture_in_memory().unwrap();
    let record = intervention(
        None,
        InterventionKind::BreakGlass,
        InterventionSourceKind::MainAgentDeclared,
    );
    let written = write::record_intervention(&conn, &record, None).unwrap();
    let issue = CohortItemKey {
        repo: "owner/repo".into(),
        issue: "42".into(),
    };
    write::record_intervention_follow_up(&conn, &written.id, &issue, 150).unwrap();
    let key = ForgeObjectKey("issue:owner/repo#42".into());
    let requested: i64 = conn
        .query_row(
            "SELECT requested_seq FROM forge_refresh_requests WHERE object_key = ?1",
            [&key.0],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        write::reserve_forge_api_request(&conn, 3_600, 10, 3_600).unwrap(),
        thala_domain::forge::ForgeRefreshVerdict::Allowed
    );
    // Transport → 寫 forge_unavailable、仍 pending
    write::record_forge_issue_response(
        &conn,
        &key,
        Seq(requested as u64),
        3_600,
        3_601,
        10,
        3_600,
        &ForgeResponseKind::Transport,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM follow_up_issue_checks WHERE fetch = 'forge_unavailable'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM forge_refresh_requests WHERE served_seq IS NULL"
        ),
        1
    );
    // 200 → fetched、served
    let detail = thala_domain::intervention::ForgeIssueRecord {
        http_status: 200,
        repository_url: Some("https://api.github.com/repos/owner/repo".into()),
        number: Some(42),
        is_pull_request: Some(false),
        created_unix: Some(120),
        author_login: Some("owner".into()),
        state: Some("open".into()),
        markers: BTreeSet::from([format!("thala-int:{}", written.id)]),
        body_digest: Some(Digest([4; 32])),
    };
    write::record_forge_issue_response(
        &conn,
        &key,
        Seq(requested as u64),
        3_600,
        3_602,
        10,
        3_600,
        &ForgeResponseKind::Fresh,
        Some("\"e\""),
        Some(&detail),
    )
    .unwrap();
    let checks = facts::load_follow_up_issue_checks(&conn).unwrap();
    assert_eq!(checks.len(), 2);
    assert_eq!(
        checks[1].fetch,
        thala_domain::intervention::FollowUpFetchKind::Fetched
    );
    assert_eq!(checks[1].markers, detail.markers);
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM forge_refresh_requests WHERE served_seq IS NULL"
        ),
        0
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM snapshots"), 0);
    assert_eq!(count(&conn, "SELECT count(*) FROM forge_etags"), 0);
    // 已被服務的請求再回應 → 不寫 check 列
    write::record_forge_issue_response(
        &conn,
        &key,
        Seq(requested as u64),
        3_600,
        3_603,
        10,
        3_600,
        &ForgeResponseKind::Fresh,
        None,
        Some(&detail),
    )
    .unwrap();
    assert_eq!(
        count(&conn, "SELECT count(*) FROM follow_up_issue_checks"),
        2
    );
}

#[test]
fn m5_wp3_cohort_issue_event_requires_active_freeze() {
    let conn = open_fixture_in_memory().unwrap();
    let event = thala_domain::measurement::CohortIssueEventRecord {
        freeze: Digest([1; 32]),
        issue: CohortItemKey {
            repo: repo(),
            issue: "7".into(),
        },
        kind: CohortIssueEventKind::RcDefectAdded,
        reason: NonEmptyString::new("rc defect").unwrap(),
        skip_reason: None,
        evidence: None,
        signoff: None,
        recorded_unix: 10,
        recorded_seq: Seq(0),
    };
    assert!(is_refused(write::record_cohort_issue_event(&conn, &event)));
    let freeze = installed(&conn);
    let event = thala_domain::measurement::CohortIssueEventRecord {
        freeze: freeze.freeze_digest,
        ..event
    };
    let stored = write::record_cohort_issue_event(&conn, &event).unwrap();
    assert_eq!(
        facts::load_cohort_issue_events(&conn).unwrap(),
        vec![stored]
    );
    // rc_defect issue 進 cohort（不受登記順序約束）
    let bug = frozen(
        submission("rc-bug", workflow_fixture("sud"), Some("#7"), "m5-trial"),
        &freeze,
    );
    submit(
        &conn,
        &bug,
        &SubmitPlacementRecord::default(),
        &registry(&[1, 2]),
    )
    .unwrap();
}

fn suspension_span_count(conn: &Connection) -> i64 {
    count(conn, "SELECT COUNT(*) FROM suspension_spans")
}

fn m5_i0_installed_with_clock(
    conn: &Connection,
    suspension_clock: SuspensionClockKind,
) -> MeasurementFreezeRecord {
    let mut freeze = sample_freeze(&repo());
    freeze.suspension_clock = suspension_clock;
    freeze.freeze_digest = freeze_digest(&freeze);
    write::install_measurement_freeze(conn, &freeze, 500).unwrap();
    freeze
}

#[test]
fn m5_iso12_store_resume_refuses_incident_without_mutation() {
    use std::cell::Cell;
    use thala_domain::trial::{EnvelopeCondition, EnvelopeUsageView};

    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("resume-isolation-incident.db");
    let conn = thala_store::connection::open_path(&path).unwrap();
    let freeze = installed(&conn);
    write::set_dispatch_gate(
        &conn,
        thala_domain::release::DispatchGateReason::Drain,
        "m5_iso12_test",
        "existing gate",
        true,
    )
    .unwrap();
    write::record_envelope_observation(
        &conn,
        &EnvelopeUsageView {
            harness: thala_domain::agent::HarnessKind::Pi,
            profile: Some("vertex".into()),
            model: Some("gemini-4-argon".into()),
            trial_used_basis_points: 100,
            account_exhausted: false,
            condition: EnvelopeCondition::Within,
            observed_unix: 900,
        },
    )
    .unwrap();
    let span = write::start_suspension_if_none(
        &conn,
        SuspensionCauseKind::IsolationIncident,
        "isolation incident",
        1_000,
    )
    .unwrap();
    let expected_seq =
        Seq(count(&conn, "SELECT next - 1 FROM sequence WHERE name = 'facts'") as u64);

    #[derive(Debug, PartialEq)]
    struct SuspensionSpanState {
        span_id: String,
        cause: String,
        started_unix: i64,
        ended_unix: Option<i64>,
        start_reason: String,
        resume_note: Option<String>,
        signoff: Option<String>,
    }

    #[derive(Debug, PartialEq)]
    struct EnvelopeObservationState {
        observation_id: String,
        harness: String,
        profile: Option<String>,
        model: Option<String>,
        trial_used_basis_points: i64,
        account_exhausted: bool,
        condition: String,
        observed_unix: i64,
    }

    #[derive(Debug, PartialEq)]
    struct PersistedState {
        spans: Vec<SuspensionSpanState>,
        observations: Vec<EnvelopeObservationState>,
        gates: Vec<thala_domain::release::DispatchGateRecord>,
        witness: Vec<thala_domain::intervention::StateWitnessRecord>,
        facts_seq: i64,
    }

    fn persisted_state(conn: &Connection) -> PersistedState {
        let spans = {
            let mut statement = conn
                .prepare(
                    "SELECT span_id, cause, started_unix, ended_unix, start_reason, resume_note, signoff
                     FROM suspension_spans ORDER BY span_id",
                )
                .unwrap();
            statement
                .query_map([], |row| {
                    Ok(SuspensionSpanState {
                        span_id: row.get(0)?,
                        cause: row.get(1)?,
                        started_unix: row.get(2)?,
                        ended_unix: row.get(3)?,
                        start_reason: row.get(4)?,
                        resume_note: row.get(5)?,
                        signoff: row.get(6)?,
                    })
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let observations = {
            let mut statement = conn
                .prepare(
                    "SELECT observation_id, harness, profile, model, trial_used_basis_points,
                            account_exhausted, condition, observed_unix
                     FROM envelope_observations ORDER BY observation_id",
                )
                .unwrap();
            statement
                .query_map([], |row| {
                    Ok(EnvelopeObservationState {
                        observation_id: row.get(0)?,
                        harness: row.get(1)?,
                        profile: row.get(2)?,
                        model: row.get(3)?,
                        trial_used_basis_points: row.get(4)?,
                        account_exhausted: row.get(5)?,
                        condition: row.get(6)?,
                        observed_unix: row.get(7)?,
                    })
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        PersistedState {
            spans,
            observations,
            gates: facts::load_dispatch_gates(conn).unwrap(),
            witness: facts::load_state_witness(conn).unwrap(),
            facts_seq: count(conn, "SELECT next - 1 FROM sequence WHERE name = 'facts'"),
        }
    }

    let before = persisted_state(&conn);
    drop(conn);

    let measure_called = Cell::new(false);
    let reopened = thala_store::connection::open_path(&path).unwrap();
    let result = write::resume_suspension(
        &reopened,
        (&freeze.freeze_digest, &span, expected_seq),
        "resume after incident",
        Some("owner signoff"),
        1_200,
        |_, _| {
            measure_called.set(true);
            Ok(Vec::new())
        },
    );

    assert!(
        matches!(result, Err(StoreError::InvalidData(ref message))
            if message.starts_with("REFUSED") && message.contains("隔離事故必須經 isolation resolve 裁決")),
        "expected isolation-resolution refusal, got {result:?}"
    );
    assert!(
        !measure_called.get(),
        "measure must not run for an incident span"
    );
    assert_eq!(persisted_state(&reopened), before);
}

fn m5_i0_submit_cohort_claim(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    id: &str,
) -> ClaimId {
    let submission = frozen(
        submission(id, workflow_fixture("sud"), Some("#1"), "m5-trial"),
        freeze,
    );
    submit(
        conn,
        &submission,
        &SubmitPlacementRecord::default(),
        &registry(&[1]),
    )
    .unwrap()
}

fn m5_i0_assert_clock_and_cohort(
    conn: &Connection,
    freeze: &MeasurementFreezeRecord,
    claim: &ClaimId,
    now_unix: u64,
    expected_adjusted: u64,
    expected_suspended: u64,
) {
    let clock = facts::load_claim_clock_view(conn, claim, freeze, now_unix).unwrap();
    assert_eq!(clock.raw_wall_secs, Some(2_000));
    assert_eq!(clock.adjusted_wall_secs, Some(expected_adjusted));
    assert_eq!(clock.suspended_secs, expected_suspended);

    let table = thala_domain::measurement::PriceTableRecord {
        revision: "p".into(),
        effective_date: "2026-10-01".into(),
        currency: "USD".into(),
        entries: Vec::new(),
    };
    let items = facts::load_cohort_items(conn, freeze, 500, &table, now_unix).unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.clocks, vec![clock]);
    assert_eq!(item.raw_wall_secs, Some(2_000));
    assert_eq!(item.adjusted_wall_secs, Some(expected_adjusted));
}

#[test]
fn m5_i0_clock_and_cohort_preserve_isolation_incident_time() {
    for (index, cause, expected_adjusted, expected_suspended) in [
        (0, SuspensionCauseKind::IsolationIncident, 2_000, 0),
        (1, SuspensionCauseKind::EnvelopeTrialUsage, 1_800, 200),
        (2, SuspensionCauseKind::ExternalExhaustion, 2_000, 0),
        (3, SuspensionCauseKind::ProviderThrottle, 2_000, 0),
        (4, SuspensionCauseKind::Manual, 2_000, 0),
    ] {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join(format!("clock-{index}.db"));
        let conn = thala_store::connection::open_path(&path).unwrap();
        let freeze = m5_i0_installed_with_clock(&conn, SuspensionClockKind::ExcludeSuspended);
        let claim = m5_i0_submit_cohort_claim(&conn, &freeze, &format!("i0-clock-{index}"));
        let span = write::start_suspension_if_none(&conn, cause, "clock test", 1_100).unwrap();
        write::end_suspension(&conn, &span, "clock test complete", None, 1_300).unwrap();

        m5_i0_assert_clock_and_cohort(
            &conn,
            &freeze,
            &claim,
            3_000,
            expected_adjusted,
            expected_suspended,
        );
    }
}

#[test]
fn m5_i0_open_isolation_incident_span_does_not_deduct() {
    for (index, suspension_clock, cause, expected_adjusted, expected_suspended) in [
        (
            0,
            SuspensionClockKind::ExcludeSuspended,
            SuspensionCauseKind::IsolationIncident,
            2_000,
            0,
        ),
        (
            1,
            SuspensionClockKind::ExcludeSuspended,
            SuspensionCauseKind::EnvelopeTrialUsage,
            100,
            1_900,
        ),
        (
            2,
            SuspensionClockKind::CountSuspended,
            SuspensionCauseKind::IsolationIncident,
            2_000,
            0,
        ),
        (
            3,
            SuspensionClockKind::CountSuspended,
            SuspensionCauseKind::EnvelopeTrialUsage,
            2_000,
            1_900,
        ),
    ] {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join(format!("open-clock-{index}.db"));
        let conn = thala_store::connection::open_path(&path).unwrap();
        let freeze = m5_i0_installed_with_clock(&conn, suspension_clock);
        let claim = m5_i0_submit_cohort_claim(&conn, &freeze, &format!("i0-open-{index}"));
        write::start_suspension_if_none(&conn, cause, "open clock test", 1_100).unwrap();

        m5_i0_assert_clock_and_cohort(
            &conn,
            &freeze,
            &claim,
            3_000,
            expected_adjusted,
            expected_suspended,
        );
    }
}

#[test]
fn m5_i0_store_isolation_incident_span_roundtrip() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("isolation-incident.db");
    let conn = thala_store::connection::open_path(&path).unwrap();
    let freeze = installed(&conn);

    let span = write::start_suspension_if_none(
        &conn,
        SuspensionCauseKind::IsolationIncident,
        "isolation incident",
        1_000,
    )
    .unwrap();
    let raw_cause: String = conn
        .query_row(
            "SELECT cause FROM suspension_spans WHERE span_id = ?1",
            [&span],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw_cause, "isolation_incident");
    assert_eq!(
        facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap(),
        vec![(
            span.clone(),
            SuspensionCauseKind::IsolationIncident,
            1_000,
            None,
        )]
    );

    write::end_suspension(&conn, &span, "resolved", None, 1_300).unwrap();
    assert!(is_refused(write::end_suspension(
        &conn,
        &span,
        "duplicate close",
        None,
        1_400,
    )));
    assert_eq!(
        facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap(),
        vec![(
            span,
            SuspensionCauseKind::IsolationIncident,
            1_000,
            Some(1_300),
        )]
    );
}

#[test]
fn m5_i0_store_isolation_incident_respects_existing_open_span() {
    for cause in [
        SuspensionCauseKind::EnvelopeTrialUsage,
        SuspensionCauseKind::ExternalExhaustion,
        SuspensionCauseKind::ProviderThrottle,
        SuspensionCauseKind::Manual,
    ] {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let path = directory.path().join("existing-suspension.db");
        let conn = thala_store::connection::open_path(&path).unwrap();
        let freeze = installed(&conn);
        let span = write::start_suspension_if_none(&conn, cause, "existing", 1_000).unwrap();

        assert!(is_refused(write::start_suspension_if_none(
            &conn,
            SuspensionCauseKind::IsolationIncident,
            "isolation incident",
            1_100,
        )));
        let raw: (String, Option<i64>) = conn
            .query_row(
                "SELECT cause, ended_unix FROM suspension_spans WHERE span_id = ?1",
                [&span],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            raw.0,
            match cause {
                SuspensionCauseKind::EnvelopeTrialUsage => "envelope_trial_usage",
                SuspensionCauseKind::ExternalExhaustion => "external_exhaustion",
                SuspensionCauseKind::ProviderThrottle => "provider_throttle",
                SuspensionCauseKind::Manual => "manual",
                SuspensionCauseKind::IsolationIncident => unreachable!(),
            }
        );
        assert_eq!(raw.1, None);
        assert_eq!(
            facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap(),
            vec![(span.clone(), cause, 1_000, None)]
        );

        write::end_suspension(&conn, &span, "resolved", None, 1_200).unwrap();
        let isolation_span = write::start_suspension_if_none(
            &conn,
            SuspensionCauseKind::IsolationIncident,
            "isolation incident",
            1_300,
        )
        .unwrap();
        let spans = facts::load_suspension_spans(&conn, &freeze.freeze_digest).unwrap();
        assert_eq!(
            spans.last(),
            Some(&(
                isolation_span,
                SuspensionCauseKind::IsolationIncident,
                1_300,
                None,
            ))
        );
    }
}

#[test]
fn m5_i0_store_suspension_unknown_cause_fails_closed() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("unknown-suspension-cause.db");
    let conn = thala_store::connection::open_path(&path).unwrap();
    let freeze = installed(&conn);

    let insert = conn.execute(
        "INSERT INTO suspension_spans(
             span_id, freeze_digest, cause, started_unix, start_reason
         ) VALUES ('unknown-cause', ?1, 'unknown', 1000, 'injected for fail-closed test')",
        [freeze.freeze_digest.to_string()],
    );
    let error = insert.expect_err("unknown cause must fail the SQL CHECK");
    assert!(format!("{error:?}").contains("CHECK constraint failed: cause IN"));

    conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
        .unwrap();
    conn.execute(
        "INSERT INTO suspension_spans(
             span_id, freeze_digest, cause, started_unix, start_reason
         ) VALUES ('unknown-cause', ?1, 'unknown', 1000, 'injected for fail-closed test')",
        [freeze.freeze_digest.to_string()],
    )
    .unwrap();
    conn.execute_batch("PRAGMA ignore_check_constraints = OFF;")
        .unwrap();

    assert!(facts::load_suspension_spans(&conn, &freeze.freeze_digest).is_err());
}

#[test]
fn m5_sus1_start_if_none_refuses_second_open_span_without_writing() {
    let conn = open_fixture_in_memory().unwrap();
    installed(&conn);
    let first = write::start_suspension_if_none(&conn, SuspensionCauseKind::Manual, "first", 1_000)
        .unwrap();
    assert!(is_refused(write::start_suspension_if_none(
        &conn,
        SuspensionCauseKind::EnvelopeTrialUsage,
        "second",
        1_100,
    )));
    assert_eq!(suspension_span_count(&conn), 1);
    write::end_suspension(&conn, &first, "resume", None, 1_200).unwrap();
    write::start_suspension_if_none(&conn, SuspensionCauseKind::Manual, "again", 1_300).unwrap();
    assert_eq!(suspension_span_count(&conn), 2);
}

#[test]
fn m5_sus2_start_if_none_requires_active_freeze_and_reason() {
    let conn = open_fixture_in_memory().unwrap();
    assert!(is_refused(write::start_suspension_if_none(
        &conn,
        SuspensionCauseKind::Manual,
        "no freeze",
        1_000,
    )));
    installed(&conn);
    let blank = write::start_suspension_if_none(&conn, SuspensionCauseKind::Manual, "  ", 1_000);
    assert!(matches!(blank, Err(StoreError::InvalidData(ref m)) if !m.starts_with("REFUSED")));
    assert_eq!(suspension_span_count(&conn), 0);
}

#[test]
fn m5_sus3_start_if_none_two_connections_admit_exactly_one_open_span() {
    let directory = tempfile::tempdir().expect("temporary state directory");
    let path = directory.path().join("suspension-race.db");
    let first = thala_store::connection::open_path(&path).unwrap();
    installed(&first);
    let second = thala_store::connection::open_path(&path).unwrap();
    let results = [
        write::start_suspension_if_none(&first, SuspensionCauseKind::Manual, "a", 1_000),
        write::start_suspension_if_none(&second, SuspensionCauseKind::Manual, "b", 1_000),
    ];
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let refused = results
        .iter()
        .filter(|r| matches!(r, Err(StoreError::InvalidData(m)) if m.starts_with("REFUSED")))
        .count();
    assert_eq!(refused, 1);
    assert_eq!(suspension_span_count(&first), 1);
}

#[test]
fn m5_wit_key_epoch_and_unpaired_u_unaffected_by_auto_rows() {
    let (_directory, store, direct) = store_and_direct();
    let table = "ops_chain_receipts";
    assert_eq!(write::witness_epoch(&store, table).unwrap(), 0);
    // mutation：直連改 claims → 一筆未成對 observed；寫自動列（會 witness_bump）不改 u。
    let row: i64 = store
        .query_row(
            "SELECT rowid FROM claims WHERE claim_id = 'claim-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        write::last_unpaired_observed_audit_id(&store, "claims", row).unwrap(),
        None
    );
    direct
        .execute(
            "UPDATE claims SET issue_ref = 'a' WHERE claim_id = 'claim-1'",
            [],
        )
        .unwrap();
    let u = write::last_unpaired_observed_audit_id(&store, "claims", row).unwrap();
    assert!(u.is_some());
    let detection = witness_intervention(&store, "claims", row);
    assert_eq!(
        write::last_unpaired_observed_audit_id(&store, "claims", row).unwrap(),
        u
    );
    assert_eq!(
        detection.detection_key,
        Some(format!("mutation:claims:{row}:{}", u.unwrap()))
    );
    // witness：直連多一列 → delta=+1；自動列寫入前後 epoch 不變，沖銷後 epoch+1。
    direct
        .execute(
            "INSERT INTO ops_chain_receipts(op_id, head_hash, received_unix, received_seq) VALUES ('x', ?1, 1, 1)",
            ["a".repeat(64)],
        )
        .unwrap();
    let key = format!("witness:{table}:e0:d1");
    let auto = witness_intervention_with_key(&store, key.clone());
    assert_eq!(write::witness_epoch(&store, table).unwrap(), 0);
    // 舊格式與錯誤 epoch／delta 的鍵視為過時，沖銷被拒。
    for stale in [
        format!("witness:{table}:3:4"),
        format!("witness:{table}:e1:d1"),
        format!("witness:{table}:e0:d2"),
    ] {
        let old = witness_intervention_with_key(&store, stale);
        assert!(write::retract_intervention(&store, &old.id, "so-1", "stale", 300).is_err());
    }
    write::retract_intervention(&store, &auto.id, "so-2", "false positive", 310).unwrap();
    assert_eq!(write::witness_epoch(&store, table).unwrap(), 1);
}

// WP6-6 additive facts queries authorized by the orchestrator on 2026-10-29.
mod m5_report_facts {
    use super::*;
    use thala_domain::release::*;

    #[test]
    fn supersessions_retain_reason_and_sequence_and_exclude_active_freeze() {
        let conn = open_fixture_in_memory().unwrap();
        let first = installed(&conn);
        assert!(facts::load_measurement_freeze_supersessions(&conn)
            .unwrap()
            .is_empty());
        write::supersede_measurement_freeze(&conn, "replace first").unwrap();
        let mut second = first.clone();
        second.rc_build_id = BuildId(Digest([8; 32]));
        second.freeze_digest = freeze_digest(&second);
        write::install_measurement_freeze(&conn, &second, 400).unwrap();
        write::supersede_measurement_freeze(&conn, "replace second").unwrap();
        let mut active = second.clone();
        active.rc_build_id = BuildId(Digest([7; 32]));
        active.freeze_digest = freeze_digest(&active);
        write::install_measurement_freeze(&conn, &active, 300).unwrap();
        let rows = facts::load_measurement_freeze_supersessions(&conn).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, first.freeze_digest);
        assert_eq!(rows[0].2, "replace first");
        assert_eq!(rows[1].0, second.freeze_digest);
        assert_eq!(rows[1].2, "replace second");
        assert!(rows[0].1 < rows[1].1);
        for (digest, seq, _) in rows {
            let stored: u64 = conn
                .query_row(
                    "SELECT superseded_seq FROM measurement_freezes WHERE freeze_digest = ?1",
                    [digest.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(seq, Seq(stored));
        }
    }

    #[test]
    fn root_submission_sequences_exclude_spawned_child() {
        let mut parent = parent(
            "report-parent",
            Some(allowance(&["research"], 40, 40, 1)),
            true,
        );
        parent.spawn("research").unwrap();
        let rows = facts::load_root_claim_submission_seqs(&parent.conn).unwrap();
        assert_eq!(rows.len(), 1);
        let stored: u64 = parent
            .conn
            .query_row(
                "SELECT created_seq FROM claims WHERE claim_id = 'report-parent'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            rows.get(&ClaimId::from("report-parent")),
            Some(&Seq(stored))
        );
        assert!(!rows.contains_key(&ClaimId::from("report-parent~research")));
    }

    fn requested(
        conn: &Connection,
        label: &str,
        build: Option<BuildId>,
        linked: bool,
    ) -> PromotionId {
        let release = ReleaseId(label.into());
        let digest = Digest::of(&release);
        write::record_release_manifest(
            conn,
            &ReleaseManifestRecord {
                format_version: 1,
                release: release.clone(),
                source_tree: build,
                binary_sha256: digest,
                schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
                daemon_protocol: 1,
                monitor_wire: 1,
                envelope_format: 1,
                terminal_contract: 1,
                stage_contract: 1,
                build_flavor: BuildFlavorKind::Release,
            },
        )
        .unwrap();
        let id = if linked {
            let request = write::insert_release_request(
                conn,
                &ReleaseRequestRecord {
                    kind: ReleaseRequestKind::Promote,
                    release: Some(release.clone()),
                    source_path: None,
                    expect_source_tree: build,
                    approved_sha256: Some(digest),
                    origin: "test".into(),
                    requested_seq: Seq(0),
                },
                123,
            )
            .unwrap();
            write::complete_release_request(conn, request.requested_seq, 456, "done", None)
                .unwrap();
            PromotionId(format!("promotion-{}", request.requested_seq.0))
        } else {
            PromotionId(label.into())
        };
        write::insert_release_promotion(
            conn,
            &ReleasePromotionRecord {
                id: id.clone(),
                from: None,
                to: release,
                approved_sha256: digest,
                origin: "test".into(),
                state: PromotionStateKind::Requested,
                backup: None,
                backup_sha256: None,
                reason: None,
                requested_seq: Seq(0),
                updated_seq: Seq(0),
            },
        )
        .unwrap();
        id
    }

    fn healthy(conn: &Connection, id: &PromotionId) -> Seq {
        for event in [
            PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::HotSwitch),
            PromotionEvent::CurrentSwitched,
        ] {
            write::advance_release_promotion(conn, id, &event, None).unwrap();
        }
        write::advance_release_promotion(
            conn,
            id,
            &PromotionEvent::CoreHealthy { build: None },
            None,
        )
        .unwrap()
        .0
        .updated_seq
    }

    #[test]
    fn healthy_builds_use_updated_sequence_and_only_linked_processed_time() {
        let conn = open_fixture_in_memory().unwrap();
        let older = requested(&conn, "older", Some(BuildId(Digest([1; 32]))), true);
        let cutoff = healthy(&conn, &older);
        let first = requested(&conn, "first", Some(BuildId(Digest([2; 32]))), true);
        let second = requested(&conn, "second", Some(BuildId(Digest([3; 32]))), false);
        let second_seq = healthy(&conn, &second);
        let first_seq = healthy(&conn, &first);
        // Requested but not healthy must never create an interval.
        requested(&conn, "pending", Some(BuildId(Digest([4; 32]))), true);
        assert_eq!(
            facts::load_healthy_release_builds(&conn, cutoff).unwrap(),
            vec![
                (BuildId(Digest([3; 32])), second_seq, 0),
                (BuildId(Digest([2; 32])), first_seq, 456),
            ]
        );
    }

    #[test]
    fn healthy_builds_use_builtin_mapping_if_manifest_has_no_source_tree() {
        let conn = open_fixture_in_memory().unwrap();
        let id = requested(&conn, "builtin", None, false);
        let build = BuildId(Digest([5; 32]));
        write::record_image_builtin_release(&conn, &build, &ReleaseId("builtin".into())).unwrap();
        let seq = healthy(&conn, &id);
        assert_eq!(
            facts::load_healthy_release_builds(&conn, Seq(0)).unwrap(),
            [(build, seq, 0)]
        );
    }

    #[test]
    fn healthy_builds_refuse_unknown_build_instead_of_dropping_promotion() {
        let conn = open_fixture_in_memory().unwrap();
        let id = requested(&conn, "unknown", None, false);
        healthy(&conn, &id);
        assert!(matches!(
            facts::load_healthy_release_builds(&conn, Seq(0)),
            Err(StoreError::InvalidData(_))
        ));
    }

    // WP6-11：X3 #1302 與 restart 稽核的唯讀查詢（缺口 6 裁決）。
    #[test]
    fn job_result_acceptances_keep_stored_tag_and_raw_mismatch() {
        use thala_domain::job::{Job, JobState};

        let (conn, facts, budget) = seeded_m3(2);
        let launched = |name: &str, expected_build| {
            let mut job = dispatch_record(&facts, &budget, name, 1).job;
            job.input.expected_build = expected_build;
            let envelope = RuntimeEnvelope {
                runtime_instance_id: "runtime-x3".into(),
                pid: 401,
                process_start_time: 402,
                process_group_id: 401,
                nonce: format!("nonce-{name}"),
            };
            job.state = JobState::Launched(envelope.clone());
            job.last_runtime_envelope = Some(envelope);
            write::insert_job(&conn, &job).unwrap();
            job
        };
        let result = |job: &Job, actual_build, result_seq| JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "runtime-x3".into(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"status": "ok"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(result_seq),
            terminal_exit: Some(0),
        };
        let mismatched = launched("x3-history", Some(BuildId(Digest([4; 32]))));
        let matching = launched("x3-applied", None);
        let wrong_build = result(&mismatched, Some(BuildId(Digest([5; 32]))), 900);
        write::accept_job_result(&conn, &mismatched, &wrong_build).unwrap();
        write::accept_job_result(&conn, &matching, &result(&matching, None, 901)).unwrap();
        assert_eq!(
            facts::load_job_result_acceptances(&conn, &facts.claim.id).unwrap(),
            vec![
                (
                    mismatched.r#ref.clone(),
                    Seq(900),
                    false,
                    Some(r#"["build_id"]"#.to_owned())
                ),
                (matching.r#ref.clone(), Seq(901), true, None),
            ]
        );
        assert!(
            facts::load_job_result_acceptances(&conn, &ClaimId::from("x3-other"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn runtime_restarts_cross_installation_and_validate_every_column() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq);
             INSERT INTO runtime_instances VALUES
                ('c','boot_epoch','third',15,5),('a','injected','first',11,3),
                ('b','injected','second',12,5),('','injected','last',16,6);",
        ).unwrap();
        for seq in [0, 3, 4, 5, 6, 7] {
            let all = facts::load_runtime_instances(&db).unwrap();
            let expected = all
                .windows(2)
                .filter(|pair| pair[1].1 > Seq(seq))
                .map(|pair| {
                    (
                        pair[0].0.runtime_instance_id.clone(),
                        pair[1].0.runtime_instance_id.clone(),
                    )
                })
                .collect::<Vec<_>>();
            let mut actual = Vec::new();
            facts::visit_runtime_restarts(&db, Seq(seq), &mut |a, b| {
                actual.push((a.to_owned(), b.to_owned()))
            })
            .unwrap();
            assert_eq!(expected, actual);
        }
        for data in [
            "x'ff','injected','e',17,9",
            "'d','invalid','e',17,9",
            "'d','boot_epoch',x'ff',17,9",
            "'d','injected',cast(x'ff' as text),17,9",
            "'d','injected','e',-1,9",
            "'d','injected','e',17,-1",
            "'d','invalid','e',-1,'bad'",
            "'d','invalid',NULL,-1,9",
        ] {
            db.execute_batch(&format!(
                "SAVEPOINT invalid; INSERT INTO runtime_instances VALUES ({data})"
            ))
            .unwrap();
            let expected = facts::load_runtime_instances(&db).unwrap_err();
            let actual = facts::visit_runtime_restarts(&db, Seq(u64::MAX), &mut |_, _| {
                panic!("安裝前不計重啟")
            })
            .unwrap_err();
            assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
            db.execute_batch("ROLLBACK TO invalid; RELEASE invalid")
                .unwrap();
        }
    }

    #[test]
    fn runtime_instances_list_every_instance_change_in_creation_order() {
        use thala_domain::job::RuntimeInstanceSource;

        let conn = open_fixture_in_memory().unwrap();
        assert!(facts::load_runtime_instances(&conn).unwrap().is_empty());
        let first = write::record_runtime_instance(
            &conn,
            RuntimeInstanceSource::Injected,
            "x3-epoch-a",
            100,
        )
        .unwrap();
        // 同一 epoch＝instance 未變的重啟，不新增列。
        write::record_runtime_instance(&conn, RuntimeInstanceSource::Injected, "x3-epoch-a", 150)
            .unwrap();
        let second = write::record_runtime_instance(
            &conn,
            RuntimeInstanceSource::Injected,
            "x3-epoch-b",
            200,
        )
        .unwrap();
        let rows = facts::load_runtime_instances(&conn).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, first);
        assert_eq!(rows[1].0, second);
        assert!(rows[0].1 < rows[1].1);
        for (record, seq) in rows {
            let stored: u64 = conn
                .query_row(
                    "SELECT created_seq FROM runtime_instances WHERE runtime_instance_id = ?1",
                    [&record.runtime_instance_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(seq, Seq(stored));
        }
    }
}
// ---------------------------------------------------------------- rv5 #2：harvest 前摘要請求／答覆

#[test]
fn rv5_2_harvest_digest_request_answer_consume_state_machine() {
    let connection = open_fixture_in_memory().unwrap();
    par_seed(&connection, &["hd-claim"]);
    par_job(&connection, "hd-claim", "hd-job", 1, 2);
    let job = thala_domain::job::JobRef {
        job: thala_domain::ids::JobId::from("hd-job"),
        attempt: 1,
    };
    use thala_store::facts::{
        harvest_digest_answer, harvest_digest_consumed, latest_harvest_digest_request,
        pending_harvest_digest_requests,
    };
    use thala_store::write::{
        answer_harvest_digest, consume_harvest_digest, request_harvest_digest,
    };

    assert_eq!(
        latest_harvest_digest_request(&connection, &job).unwrap(),
        None
    );
    assert_eq!(request_harvest_digest(&connection, &job, 1).unwrap(), 1);
    assert_eq!(
        request_harvest_digest(&connection, &job, 2).unwrap(),
        1,
        "未採用前冪等"
    );
    assert_eq!(
        pending_harvest_digest_requests(&connection).unwrap(),
        vec![(job.clone(), 1)]
    );
    assert!(
        consume_harvest_digest(&connection, &job, 1, 3).is_err(),
        "尚無答覆不可採用"
    );
    assert!(
        answer_harvest_digest(&connection, &job, 9, Err("x"), 3).is_err(),
        "請求不存在"
    );

    assert!(answer_harvest_digest(
        &connection,
        &job,
        1,
        Ok((&"a".repeat(40), &"b".repeat(64))),
        4
    )
    .unwrap());
    assert!(
        !answer_harvest_digest(&connection, &job, 1, Err("late"), 5).unwrap(),
        "不覆寫既有答覆"
    );
    assert_eq!(
        harvest_digest_answer(&connection, &job, 1).unwrap(),
        Some(Ok(("a".repeat(40), "b".repeat(64))))
    );
    assert!(pending_harvest_digest_requests(&connection)
        .unwrap()
        .is_empty());
    assert!(consume_harvest_digest(&connection, &job, 1, 6).unwrap());
    assert!(!consume_harvest_digest(&connection, &job, 1, 7).unwrap());
    assert!(harvest_digest_consumed(&connection, &job, 1).unwrap());

    assert_eq!(
        request_harvest_digest(&connection, &job, 8).unwrap(),
        2,
        "採用後須新序號"
    );
    assert!(answer_harvest_digest(&connection, &job, 2, Err("EACCES"), 9).unwrap());
    assert_eq!(
        harvest_digest_answer(&connection, &job, 2).unwrap(),
        Some(Err("EACCES".to_owned())),
        "計算失敗持久化"
    );
    // append-only：直接改寫／刪除被觸發器擋下。
    assert!(connection
        .execute("UPDATE harvest_digest_events SET detail = 'x'", [])
        .is_err());
    assert!(connection
        .execute("DELETE FROM harvest_digest_events", [])
        .is_err());
}

// ISO-1：僅 store 測試，不啟動程序、不需 root；資料全在記憶體或暫存 DB。
fn iso5_job() -> (Connection, ClaimId, JobRef) {
    let (conn, claim_facts, budget) = seeded_m3(4);
    let dispatch = dispatch_record(&claim_facts, &budget, "iso5-job", 1);
    write::dispatch_job(&conn, &dispatch, 8, 10).unwrap();
    (conn, claim_facts.claim.id, dispatch.job.r#ref)
}

fn iso5_incident(conn: &Connection, claim: &ClaimId, job: &JobRef, phase: &str) -> String {
    write::record_isolation_incident(conn, job, claim, phase, "leak", "peer readable", 20).unwrap()
}

// ISO-1 守衛測試刻意繞過 ISO-2 裁決／清理 API（不帶 supersede／釋放），直接以 transaction 與 witness 寫入 API 建立旁表前置。
fn iso5_resolution(conn: &Connection, incident: &str, resolution: &str) {
    let tx = conn.unchecked_transaction().unwrap();
    let n = tx
        .execute(
            "INSERT INTO isolation_incident_resolutions VALUES (?1, ?2, 'owner decision', 30, 300)",
            params![incident, resolution],
        )
        .unwrap();
    write::witness_bump(&tx, "isolation_incident_resolutions", n).unwrap();
    tx.commit().unwrap();
}

fn iso5_cleanup(conn: &Connection, incident: &str) {
    let tx = conn.unchecked_transaction().unwrap();
    let n = tx
        .execute(
            "INSERT INTO isolation_incident_cleanups VALUES (?1, 40, 400, 'attempt removed')",
            [incident],
        )
        .unwrap();
    write::witness_bump(&tx, "isolation_incident_cleanups", n).unwrap();
    tx.commit().unwrap();
}

fn iso5_lease_held(conn: &Connection) -> bool {
    count(
        conn,
        "SELECT count(*) FROM uid_leases WHERE released_seq IS NULL",
    ) == 1
}

#[test]
fn m5_iso5_incident_retry_is_idempotent_and_preserves_first_detection() {
    let (conn, claim, job) = iso5_job();
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    let original = facts::load_isolation_incidents(&conn).unwrap();
    let audit_before = count(&conn, "SELECT count(*) FROM mutation_audit");
    assert_eq!(
        write::record_isolation_incident(
            &conn,
            &job,
            &claim,
            "before_agent",
            "residue",
            "later observation",
            99
        )
        .unwrap(),
        incident
    );
    assert_eq!(facts::load_isolation_incidents(&conn).unwrap(), original);
    assert_eq!(
        count(&conn, "SELECT count(*) FROM mutation_audit"),
        audit_before
    );
    assert_eq!(original.len(), 1);
    let row = &original[0];
    assert_eq!((&row.0, &row.1, &row.2), (&incident, &job, &claim));
    assert_eq!(
        (&*row.3, &*row.4, &*row.5, row.6),
        ("before_agent", "leak", "peer readable", 20)
    );
    assert!(row.7 .0 > 0);
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_incident_phases_and_history_are_independent_of_resolution_and_cleanup() {
    let (conn, claim, job) = iso5_job();
    let phases = [
        "before_agent",
        "agent_exited",
        "before_harvest",
        "launch_prepare",
    ];
    let incidents: Vec<_> = phases
        .iter()
        .map(|phase| iso5_incident(&conn, &claim, &job, phase))
        .collect();
    assert_eq!(incidents.iter().collect::<BTreeSet<_>>().len(), 4);
    iso5_resolution(&conn, &incidents[0], "retry");
    iso5_resolution(&conn, &incidents[1], "withdraw");
    iso5_cleanup(&conn, &incidents[1]);
    iso5_cleanup(&conn, &incidents[2]); // 清理證據不等於 owner 已裁決。
    let all = facts::load_isolation_incidents(&conn).unwrap();
    assert_eq!(all.iter().map(|r| r.3.as_str()).collect::<Vec<_>>(), phases);
    assert!(all.windows(2).all(|r| r[0].7 < r[1].7));
    assert_eq!(
        facts::load_unresolved_isolation_incidents(&conn).unwrap(),
        all[2..]
    );
    assert_eq!(
        facts::load_isolation_incidents_pending_cleanup(&conn).unwrap(),
        vec![all[0].clone(), all[3].clone()]
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    // 同 key 在裁決／清理後重送仍是同一筆事故。
    assert_eq!(iso5_incident(&conn, &claim, &job, phases[1]), incidents[1]);
    assert_eq!(facts::load_isolation_incidents(&conn).unwrap().len(), 4);
}

#[test]
fn m5_iso5_incident_fk_checks_and_invalid_inputs_leave_no_partial_writes() {
    let (conn, claim, job) = iso5_job();
    let missing = JobRef {
        job: JobId::from("missing-job"),
        attempt: 1,
    };
    let wrong_attempt = JobRef {
        attempt: 2,
        ..job.clone()
    };
    for absent in [&missing, &wrong_attempt] {
        assert!(write::record_isolation_incident(
            &conn,
            absent,
            &claim,
            "before_agent",
            "leak",
            "failure",
            20
        )
        .is_err());
        let error = conn.execute(
            "INSERT INTO isolation_incidents VALUES ('invalid', ?1, ?2, ?3, 'before_agent', 'leak', 'failure', 20, 200)",
            params![absent.job.as_ref(), absent.attempt, claim.as_ref()],
        ).unwrap_err();
        assert!(error.to_string().contains("FOREIGN KEY"), "{error}");
    }
    for (phase, kind, reason) in [
        ("unknown", "leak", "failure"),
        ("before_agent", "unknown", "failure"),
        ("before_agent", "leak", ""),
    ] {
        assert!(
            write::record_isolation_incident(&conn, &job, &claim, phase, kind, reason, 20).is_err()
        );
    }
    assert!(write::record_isolation_incident(
        &conn,
        &job,
        &claim,
        "before_agent",
        "leak",
        "failure",
        u64::MAX
    )
    .is_err());
    assert!(write::record_isolation_incident(
        &conn,
        &job,
        &ClaimId::from("other-claim"),
        "before_agent",
        "leak",
        "failure",
        20
    )
    .is_err());
    for table in [
        "isolation_incident_resolutions",
        "isolation_incident_cleanups",
    ] {
        let values = if table.ends_with("resolutions") {
            "'missing', 'retry', 'note', 30, 300"
        } else {
            "'missing', 40, 400, 'cleaned'"
        };
        let error = conn
            .execute(&format!("INSERT INTO {table} VALUES ({values})"), [])
            .unwrap_err();
        assert!(error.to_string().contains("FOREIGN KEY"), "{error}");
    }
    assert!(facts::load_isolation_incidents(&conn).unwrap().is_empty());
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_incident_all_kinds_are_recordable() {
    for kind in [
        "leak",
        "residue",
        "missing",
        "diverged",
        "probe_error",
        "probe_rejected",
        "lease_unsafe",
        "credential_failed",
    ] {
        let (conn, claim, job) = iso5_job();
        write::record_isolation_incident(
            &conn,
            &job,
            &claim,
            "launch_prepare",
            kind,
            "failure",
            20,
        )
        .unwrap();
        assert_eq!(facts::load_isolation_incidents(&conn).unwrap()[0].4, kind);
        assert!(facts::witness_check(&conn).unwrap().is_empty());
    }
}

#[test]
fn m5_iso5_incident_tables_are_append_only_and_audit_pairs_match() {
    let (conn, claim, job) = iso5_job();
    let incident = iso5_incident(&conn, &claim, &job, "launch_prepare");
    for (resolution, note) in [("unknown", "note"), ("retry", "")] {
        assert!(conn
            .execute(
                "INSERT INTO isolation_incident_resolutions VALUES (?1, ?2, ?3, 30, 300)",
                params![incident, resolution, note]
            )
            .is_err());
    }
    iso5_resolution(&conn, &incident, "retry");
    iso5_cleanup(&conn, &incident);
    for table in [
        "isolation_incidents",
        "isolation_incident_resolutions",
        "isolation_incident_cleanups",
    ] {
        let before = count(&conn, "SELECT count(*) FROM mutation_audit");
        for sql in [
            format!("UPDATE {table} SET incident_id = incident_id"),
            format!("DELETE FROM {table}"),
            format!("INSERT OR REPLACE INTO {table} SELECT * FROM {table}"),
        ] {
            assert!(conn.execute(&sql, []).is_err(), "{sql}");
        }
        assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), before);
        assert_eq!(count(&conn, &format!("SELECT count(*) FROM {table}")), 1);
        let paired: (i64, i64) = conn.query_row(
            "SELECT sum(kind='observed'), sum(kind='attested') FROM mutation_audit WHERE table_name=?1 AND op='insert'",
            [table], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(paired, (1, 1), "{table}");
    }
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_incident_uncleaned_holds_uid_through_supersede_cancel_and_clear_pending() {
    for action in ["supersede", "cancel", "clear_pending"] {
        for resolution in [None, Some("retry"), Some("withdraw")] {
            let (conn, claim, job) = iso5_job();
            assert!(write::begin_launch_with_uid_pool(
                &conn,
                &job,
                JobIsolation::UidSeparated,
                &[(23001, 23001)]
            )
            .unwrap());
            let first = iso5_incident(&conn, &claim, &job, "before_agent");
            let second = iso5_incident(&conn, &claim, &job, "launch_prepare");
            iso5_cleanup(&conn, &first); // 有一筆清理仍不夠；另一 phase 必須繼續持有。
            if let Some(resolution) = resolution {
                iso5_resolution(&conn, &second, resolution);
            }
            if action != "clear_pending" {
                write::clear_launch_pending(&conn, &job).unwrap();
            }
            if action == "supersede" {
                write::supersede_ready_job(&conn, &job, 50).unwrap();
            } else {
                write::cancel_claim(&conn, &claim, "operator withdraw", 50, 60).unwrap();
            }
            if action == "clear_pending" {
                write::clear_launch_pending(&conn, &job).unwrap();
            }
            assert!(
                iso5_lease_held(&conn),
                "{action} / {resolution:?}: uncleaned incident must hold UID"
            );
            let current: bool = conn
                .query_row(
                    "SELECT is_current FROM jobs WHERE job_id=?1 AND attempt=?2",
                    params![job.job.as_ref(), job.attempt],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!current, "supersede/cancel must still commit");
            if action != "supersede" {
                assert!(facts::load_claim_facts(&conn, &claim)
                    .unwrap()
                    .claim
                    .closure
                    .is_some());
            }
            assert!(facts::witness_check(&conn).unwrap().is_empty());
            // 全部清理後，既有釋放入口可重試；不依賴是否已裁決。
            iso5_cleanup(&conn, &second);
            write::supersede_ready_job(&conn, &job, 60).unwrap();
            assert!(!iso5_lease_held(&conn));
        }
    }
}

#[test]
fn m5_iso5_incident_absent_keeps_existing_unlaunched_release_behavior() {
    for action in ["supersede", "cancel", "clear_pending"] {
        let (conn, claim, job) = iso5_job();
        assert!(write::begin_launch_with_uid_pool(
            &conn,
            &job,
            JobIsolation::UidSeparated,
            &[(23001, 23001)]
        )
        .unwrap());
        if action != "clear_pending" {
            write::clear_launch_pending(&conn, &job).unwrap();
        }
        if action == "supersede" {
            write::supersede_ready_job(&conn, &job, 50).unwrap();
        } else {
            write::cancel_claim(&conn, &claim, "operator withdraw", 50, 60).unwrap();
        }
        if action == "clear_pending" {
            write::clear_launch_pending(&conn, &job).unwrap();
        }
        assert!(!iso5_lease_held(&conn), "{action}");
        assert!(facts::witness_check(&conn).unwrap().is_empty());
    }
}

// ISO-2：owner 裁決（retry／withdraw）與 root daemon 清理紀錄的原子 store 操作；只用記憶體 DB。
const ISO5_UID_POOL: &[(u32, u32)] = &[(23001, 23001)];
const ISO5_RELEASED: [&str; 5] = ["estimate", "reserve", "bind", "settle", "release"];

// daemon 偵測事故後已清除 launch 中登記（B3）；attempt 仍為 Ready、UID 仍持有。
fn iso5_unlaunched(conn: &Connection, job: &JobRef) {
    assert!(write::begin_launch_with_uid_pool(
        conn,
        job,
        JobIsolation::UidSeparated,
        ISO5_UID_POOL
    )
    .unwrap());
    write::clear_launch_pending(conn, job).unwrap();
}

fn iso5_pi_job() -> (Connection, ClaimId, JobRef) {
    let (conn, claim_facts, budget) = seeded_m3(4);
    let api = Budget::new(
        BudgetId::from("api:pi:p:v1"),
        BudgetScope::Api,
        BudgetOwner::Api {
            provider: "pi:p".into(),
        },
        Units(200),
    )
    .unwrap();
    write::insert_budget(&conn, &api).unwrap();
    let mut dispatch = dispatch_record(&claim_facts, &budget, "iso5-pi", 1);
    dispatch.job.agent_model = thala_domain::authorization::AgentModel {
        harness: "pi".into(),
        model: "test-model".into(),
    };
    let mapping = common::m3::pi_provider_mapping(&dispatch.job.agent_model);
    assert_eq!(
        write::dispatch_job_with_api_budget(
            &conn,
            &dispatch,
            8,
            10,
            Some("p"),
            Some(Units(100)),
            &mapping
        )
        .unwrap(),
        write::DispatchOutcome::Dispatched
    );
    (conn, claim_facts.claim.id, dispatch.job.r#ref)
}

fn iso5_ledger_kinds(conn: &Connection, reservation: &str) -> Vec<String> {
    let mut statement = conn
        .prepare("SELECT kind FROM budget_ledger WHERE reservation_id = ?1 ORDER BY seq")
        .unwrap();
    let kinds = statement
        .query_map([reservation], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<String>, _>>()
        .unwrap();
    kinds
}

fn iso5_job_current(conn: &Connection, job: &JobRef) -> bool {
    conn.query_row(
        "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
        params![job.job.as_ref(), job.attempt],
        |row| row.get(0),
    )
    .unwrap()
}

fn iso5_claim_open(conn: &Connection, claim: &ClaimId) -> bool {
    conn.query_row(
        "SELECT closure_kind IS NULL FROM claims WHERE claim_id = ?1",
        [claim.as_ref()],
        |row| row.get(0),
    )
    .unwrap()
}

fn iso5_resolution_row(conn: &Connection, incident: &str) -> Option<(String, String, i64, i64)> {
    conn.query_row(
        "SELECT resolution, note, resolved_unix, resolved_seq
         FROM isolation_incident_resolutions WHERE incident_id = ?1",
        [incident],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .optional()
    .unwrap()
}

fn iso5_cleanup_row(conn: &Connection, incident: &str) -> Option<(i64, i64, String)> {
    conn.query_row(
        "SELECT cleaned_unix, cleaned_seq, detail FROM isolation_incident_cleanups
         WHERE incident_id = ?1",
        [incident],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
    .unwrap()
}

fn iso5_next_seq(conn: &Connection) -> i64 {
    count(conn, "SELECT next FROM sequence WHERE name = 'facts'")
}

fn iso5_active_subscriptions(conn: &Connection) -> i64 {
    count(
        conn,
        "SELECT count(*) FROM subscription_reservations WHERE released_seq IS NULL",
    )
}

#[test]
fn m5_iso5_resolve_retry_supersedes_attempt_and_recovers_reservations_while_holding_uid() {
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    assert_eq!(
        iso5_ledger_kinds(&conn, "reservation-iso5-job-1"),
        ["estimate", "reserve"]
    );
    assert_eq!(iso5_active_subscriptions(&conn), 1);

    let seq =
        write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).unwrap();

    assert_eq!(
        iso5_resolution_row(&conn, &incident),
        Some(("retry".into(), "owner retry".into(), 30, seq.0 as i64))
    );
    assert!(
        !iso5_job_current(&conn, &job),
        "舊 Ready attempt 不得再是 current"
    );
    assert!(iso5_claim_open(&conn, &claim), "retry 不結案");
    assert_eq!(
        iso5_ledger_kinds(&conn, "reservation-iso5-job-1"),
        ISO5_RELEASED
    );
    assert_eq!(iso5_active_subscriptions(&conn), 0);
    assert!(iso5_lease_held(&conn), "未清理前 UID 必須保持持有");
    assert!(facts::load_unresolved_isolation_incidents(&conn)
        .unwrap()
        .is_empty());
    assert_eq!(
        facts::load_isolation_incidents_pending_cleanup(&conn)
            .unwrap()
            .len(),
        1
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_retry_recovers_api_reservation_while_holding_uid() {
    let (conn, claim, job) = iso5_pi_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "launch_prepare");
    assert_eq!(
        iso5_ledger_kinds(&conn, "api:iso5-pi:1"),
        ["estimate", "reserve"]
    );

    write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).unwrap();

    assert_eq!(iso5_ledger_kinds(&conn, "api:iso5-pi:1"), ISO5_RELEASED);
    assert_eq!(
        iso5_ledger_kinds(&conn, "reservation-iso5-pi-1"),
        ISO5_RELEASED
    );
    assert!(!iso5_job_current(&conn, &job));
    assert!(iso5_lease_held(&conn));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_cleanup_after_retry_releases_uid_and_replays_idempotently() {
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).unwrap();
    assert!(iso5_lease_held(&conn));

    let cleaned =
        write::record_isolation_cleanup(&conn, &incident, "attempt home removed", 40).unwrap();

    assert_eq!(
        iso5_cleanup_row(&conn, &incident),
        Some((40, cleaned.0 as i64, "attempt home removed".into()))
    );
    assert!(!iso5_lease_held(&conn), "清理完成後釋放 UID");
    // 同一交易：UID 釋放序號緊接在 cleanup 之後。
    assert_eq!(
        count(
            &conn,
            "SELECT released_seq FROM uid_leases WHERE released_seq IS NOT NULL"
        ),
        cleaned.0 as i64 + 1
    );
    assert!(facts::load_isolation_incidents_pending_cleanup(&conn)
        .unwrap()
        .is_empty());

    let audit = count(&conn, "SELECT count(*) FROM mutation_audit");
    let next = iso5_next_seq(&conn);
    assert_eq!(
        write::record_isolation_cleanup(&conn, &incident, "later detail", 99).unwrap(),
        cleaned
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);
    assert_eq!(iso5_next_seq(&conn), next);
    assert_eq!(
        iso5_cleanup_row(&conn, &incident),
        Some((40, cleaned.0 as i64, "attempt home removed".into()))
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_cleanup_before_retry_keeps_uid_until_attempt_superseded() {
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");

    write::record_isolation_cleanup(&conn, &incident, "attempt home removed", 40).unwrap();
    // attempt 仍是開放 claim 的 current Ready：清理證據已在，UID 留待裁決後由 supersede 釋放。
    assert!(iso5_job_current(&conn, &job));
    assert!(iso5_lease_held(&conn));

    write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 50, 0).unwrap();
    assert!(!iso5_job_current(&conn, &job));
    assert!(!iso5_lease_held(&conn));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_withdraw_closes_claim_and_holds_uid_until_cleanup() {
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");

    let seq =
        write::resolve_isolation_incident(&conn, &incident, "withdraw", "owner withdraw", 30, 60)
            .unwrap();

    assert_eq!(
        iso5_resolution_row(&conn, &incident),
        Some(("withdraw".into(), "owner withdraw".into(), 30, seq.0 as i64))
    );
    let closure = facts::load_claim_facts(&conn, &claim)
        .unwrap()
        .claim
        .closure
        .expect("withdraw 必須結案");
    let Closure::Reject { reason, decided_by } = closure else {
        panic!("withdraw 走既有撤回語意（Reject）：{closure:?}");
    };
    assert!(decided_by.as_ref().starts_with("cancel-"), "{decided_by}");
    assert!(reason.as_str().contains(&incident), "{reason}");
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM decisions WHERE origin = 'main_agent_cli'"
        ),
        1
    );
    assert!(!iso5_job_current(&conn, &job));
    assert_eq!(
        iso5_ledger_kinds(&conn, "reservation-iso5-job-1"),
        ISO5_RELEASED
    );
    assert_eq!(iso5_active_subscriptions(&conn), 0);
    assert!(iso5_lease_held(&conn), "withdraw 不代表已清理");

    write::record_isolation_cleanup(&conn, &incident, "attempt home removed", 40).unwrap();
    assert!(!iso5_lease_held(&conn));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_replay_returns_existing_resolution_without_writes() {
    for resolution in ["retry", "withdraw"] {
        let (conn, claim, job) = iso5_job();
        iso5_unlaunched(&conn, &job);
        let incident = iso5_incident(&conn, &claim, &job, "before_agent");
        let first =
            write::resolve_isolation_incident(&conn, &incident, resolution, "first note", 30, 0)
                .unwrap();
        let audit = count(&conn, "SELECT count(*) FROM mutation_audit");
        let next = iso5_next_seq(&conn);

        assert_eq!(
            write::resolve_isolation_incident(&conn, &incident, resolution, "second note", 99, 0)
                .unwrap(),
            first,
            "{resolution}"
        );
        assert_eq!(
            count(&conn, "SELECT count(*) FROM mutation_audit"),
            audit,
            "{resolution}"
        );
        assert_eq!(iso5_next_seq(&conn), next, "{resolution}");
        assert_eq!(
            iso5_resolution_row(&conn, &incident),
            Some((resolution.into(), "first note".into(), 30, first.0 as i64))
        );
        assert!(facts::witness_check(&conn).unwrap().is_empty());
    }
}

#[test]
fn m5_iso5_resolve_opposite_resolution_is_refused() {
    for (first, second) in [("retry", "withdraw"), ("withdraw", "retry")] {
        let (conn, claim, job) = iso5_job();
        iso5_unlaunched(&conn, &job);
        let incident = iso5_incident(&conn, &claim, &job, "before_agent");
        let seq =
            write::resolve_isolation_incident(&conn, &incident, first, "first", 30, 0).unwrap();
        let audit = count(&conn, "SELECT count(*) FROM mutation_audit");

        assert!(
            is_refused(write::resolve_isolation_incident(
                &conn, &incident, second, "second", 40, 0
            )),
            "{first}→{second}"
        );
        assert_eq!(
            iso5_resolution_row(&conn, &incident),
            Some((first.into(), "first".into(), 30, seq.0 as i64))
        );
        assert_eq!(iso5_claim_open(&conn, &claim), first == "retry");
        assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);
        assert!(facts::witness_check(&conn).unwrap().is_empty());
    }
}

#[test]
fn m5_iso5_resolve_claim_closed_by_cancel_refuses_retry_and_withdraw_only_records() {
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    write::cancel_claim(&conn, &claim, "operator withdraw", 50, 60).unwrap();
    let closure_seq = count(&conn, "SELECT closure_seq FROM claims");
    let decisions = count(&conn, "SELECT count(*) FROM decisions");
    let audit = count(&conn, "SELECT count(*) FROM mutation_audit");

    assert!(is_refused(write::resolve_isolation_incident(
        &conn,
        &incident,
        "retry",
        "owner retry",
        60,
        0
    )));
    assert_eq!(iso5_resolution_row(&conn, &incident), None);
    assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);

    let seq =
        write::resolve_isolation_incident(&conn, &incident, "withdraw", "owner withdraw", 70, 60)
            .unwrap();
    assert_eq!(
        iso5_resolution_row(&conn, &incident),
        Some(("withdraw".into(), "owner withdraw".into(), 70, seq.0 as i64))
    );
    assert_eq!(count(&conn, "SELECT closure_seq FROM claims"), closure_seq);
    assert_eq!(count(&conn, "SELECT count(*) FROM decisions"), decisions);
    assert!(iso5_lease_held(&conn));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_launched_attempt_retry_marks_claim_facts_and_keeps_uid_held() {
    let (conn, claim, job) = iso5_job();
    assert!(write::begin_launch_with_uid_pool(
        &conn,
        &job,
        JobIsolation::UidSeparated,
        ISO5_UID_POOL
    )
    .unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-iso5".into(),
        pid: 401,
        process_start_time: 402,
        process_group_id: 403,
        nonce: "nonce-iso5".into(),
    };
    write::launch_job(&conn, &job, &envelope, 12).unwrap();
    let incident = iso5_incident(&conn, &claim, &job, "agent_exited");
    let ledger = iso5_ledger_kinds(&conn, "reservation-iso5-job-1");

    write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).unwrap();
    // 已啟動的 attempt 沒有 Ready attempt 可 supersede；facts 仍標記 owner retry 裁決。
    assert!(iso5_job_current(&conn, &job));
    assert_eq!(iso5_ledger_kinds(&conn, "reservation-iso5-job-1"), ledger);
    assert!(iso5_claim_open(&conn, &claim));
    assert_eq!(
        facts::load_claim_facts(&conn, &claim)
            .unwrap()
            .isolation_retried_attempts,
        [job.clone()]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        "Core needs the retry-resolved attempt while retaining the full result history"
    );

    // 已啟動 attempt 的 UID 由既有 process 回收路徑釋放；清理紀錄不得繞過。
    write::record_isolation_cleanup(&conn, &incident, "attempt home removed", 40).unwrap();
    assert!(iso5_lease_held(&conn));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn m5_iso5_resolve_invalid_inputs_are_refused_without_writes() {
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    let audit = count(&conn, "SELECT count(*) FROM mutation_audit");
    let next = iso5_next_seq(&conn);

    assert!(is_refused(write::resolve_isolation_incident(
        &conn, "missing", "retry", "note", 30, 0
    )));
    for (resolution, note) in [("unknown", "note"), ("retry", ""), ("withdraw", "  ")] {
        assert!(
            is_refused(write::resolve_isolation_incident(
                &conn, &incident, resolution, note, 30, 0
            )),
            "{resolution:?} {note:?}"
        );
    }
    assert!(
        write::resolve_isolation_incident(&conn, &incident, "retry", "note", u64::MAX, 0).is_err()
    );
    assert!(
        write::resolve_isolation_incident(&conn, &incident, "withdraw", "note", 30, u64::MAX)
            .is_err()
    );
    assert!(is_refused(write::record_isolation_cleanup(
        &conn, "missing", "detail", 40
    )));
    assert!(write::record_isolation_cleanup(&conn, &incident, "detail", u64::MAX).is_err());

    assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);
    assert_eq!(iso5_next_seq(&conn), next);
    assert_eq!(iso5_resolution_row(&conn, &incident), None);
    assert_eq!(iso5_cleanup_row(&conn, &incident), None);
    assert!(iso5_job_current(&conn, &job));
    assert!(iso5_claim_open(&conn, &claim));
    assert!(iso5_lease_held(&conn));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

// 兩交易實作的反例：後半段失敗時前半段已提交。以 TEMP trigger 在後半段注入失敗，
// 斷言裁決／清理紀錄一併回滾；成功時後半段的序號緊接裁決序號（中間沒有別的交易）。
#[test]
fn m5_iso5_resolve_retry_withdraw_and_cleanup_commit_in_single_transaction() {
    let inject = |conn: &Connection, on: &str| {
        conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER iso5_inject BEFORE UPDATE OF {on}
             BEGIN SELECT RAISE(ABORT, 'iso5 injected'); END;"
        ))
        .unwrap();
    };
    let lift = |conn: &Connection| conn.execute_batch("DROP TRIGGER temp.iso5_inject").unwrap();

    // retry：supersede 的 jobs 更新失敗 → resolution 不得留下。
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    let audit = count(&conn, "SELECT count(*) FROM mutation_audit");
    inject(&conn, "is_current ON jobs");
    assert!(
        write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).is_err()
    );
    lift(&conn);
    assert_eq!(iso5_resolution_row(&conn, &incident), None);
    assert!(iso5_job_current(&conn, &job));
    assert_eq!(
        iso5_ledger_kinds(&conn, "reservation-iso5-job-1"),
        ["estimate", "reserve"]
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);
    let seq =
        write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).unwrap();
    let mut written: Vec<i64> = {
        let mut statement = conn
            .prepare(
                "SELECT seq FROM budget_ledger WHERE reservation_id = 'reservation-iso5-job-1'
                   AND kind IN ('bind','settle','release')
                 UNION ALL SELECT released_seq FROM subscription_reservations",
            )
            .unwrap();
        let seqs = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        seqs
    };
    written.sort_unstable();
    let expected: Vec<i64> = (1..=written.len() as i64)
        .map(|n| seq.0 as i64 + n)
        .collect();
    assert_eq!(written, expected, "supersede 與 resolution 同一交易");
    assert!(facts::witness_check(&conn).unwrap().is_empty());

    // cleanup：UID 釋放失敗 → cleanup 不得留下。
    let audit = count(&conn, "SELECT count(*) FROM mutation_audit");
    inject(&conn, "released_seq ON uid_leases");
    assert!(write::record_isolation_cleanup(&conn, &incident, "removed", 40).is_err());
    lift(&conn);
    assert_eq!(iso5_cleanup_row(&conn, &incident), None);
    assert!(iso5_lease_held(&conn));
    assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);
    assert!(facts::witness_check(&conn).unwrap().is_empty());

    // withdraw：結案更新失敗 → resolution 與 decision 都不得留下。
    let (conn, claim, job) = iso5_job();
    iso5_unlaunched(&conn, &job);
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    let audit = count(&conn, "SELECT count(*) FROM mutation_audit");
    inject(&conn, "closure_kind ON claims");
    assert!(write::resolve_isolation_incident(
        &conn,
        &incident,
        "withdraw",
        "owner withdraw",
        30,
        60
    )
    .is_err());
    lift(&conn);
    assert_eq!(iso5_resolution_row(&conn, &incident), None);
    assert!(iso5_claim_open(&conn, &claim));
    assert!(iso5_job_current(&conn, &job));
    assert_eq!(count(&conn, "SELECT count(*) FROM decisions"), 0);
    assert_eq!(count(&conn, "SELECT count(*) FROM mutation_audit"), audit);
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

// ISO-3：ClaimFacts 共同載入器只帶本 claim 尚未裁決的事故；清理證據不等於裁決，裁決後歷史仍保留。
fn iso5_other_claim_job(conn: &Connection, claim: &ClaimId) -> (ClaimId, JobRef) {
    let loaded = facts::load_claim_facts(conn, claim).unwrap();
    let mut other = loaded.claim.clone();
    other.id = ClaimId::from("claim-iso5-other");
    other.root = other.id.clone();
    write::insert_claim(conn, &other).unwrap();
    write::insert_authorization_version(
        conn,
        &other.id,
        other.authorization_version,
        &loaded.authorization,
    )
    .unwrap();
    let mut job = loaded.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from("iso5-other-job"),
        attempt: 1,
    };
    job.claim = other.id.clone();
    job.reservation = ReservationId::from("reservation-iso5-other");
    job.current = false;
    write::insert_job(conn, &job).unwrap();
    (other.id, job.r#ref)
}

fn iso5_facts_incident(
    id: &str,
    job: &JobRef,
    kind: &str,
) -> thala_domain::facts::IsolationIncidentRecord {
    thala_domain::facts::IsolationIncidentRecord {
        incident_id: id.to_owned(),
        job: job.job.clone(),
        attempt: job.attempt,
        kind: kind.to_owned(),
    }
}

#[test]
fn m5_iso5_facts_loader_lists_only_unresolved_incidents_of_this_claim() {
    let (conn, claim, job) = iso5_job();
    assert!(facts::load_claim_facts(&conn, &claim)
        .unwrap()
        .unresolved_isolation_incidents
        .is_empty());
    let (other_claim, other_job) = iso5_other_claim_job(&conn, &claim);
    let resolved = iso5_incident(&conn, &claim, &job, "before_agent");
    let other = write::record_isolation_incident(
        &conn,
        &other_job,
        &other_claim,
        "before_agent",
        "residue",
        "foreign residue",
        21,
    )
    .unwrap();
    let cleaned = write::record_isolation_incident(
        &conn,
        &job,
        &claim,
        "agent_exited",
        "diverged",
        "peer mode changed",
        22,
    )
    .unwrap();
    let pending = write::record_isolation_incident(
        &conn,
        &job,
        &claim,
        "before_harvest",
        "missing",
        "no before_harvest digest",
        23,
    )
    .unwrap();
    iso5_resolution(&conn, &resolved, "retry");
    iso5_cleanup(&conn, &cleaned); // 清理證據不等於 owner 已裁決。

    let loaded = facts::load_claim_facts(&conn, &claim).unwrap();
    assert_eq!(
        loaded.unresolved_isolation_incidents,
        vec![
            iso5_facts_incident(&cleaned, &job, "diverged"),
            iso5_facts_incident(&pending, &job, "missing"),
        ],
        "本 claim 未裁決者依 detected_seq；已裁決與他 claim 的事故不在其中"
    );
    assert_eq!(
        facts::load_claim_facts(&conn, &other_claim)
            .unwrap()
            .unresolved_isolation_incidents,
        vec![iso5_facts_incident(&other, &other_job, "residue")]
    );
    // 歷史（suspect 的來源）不因裁決或清理而隱藏。
    assert_eq!(facts::load_isolation_incidents(&conn).unwrap().len(), 4);
}

#[test]
fn m5_iso5_facts_loader_tracks_retry_attempts_without_changing_history() {
    use thala_domain::job::JobRef;

    let (conn, claim, job) = iso5_job();
    let loaded_before = facts::load_claim_facts(&conn, &claim).unwrap();
    let add_job = |id: &str| {
        let mut record = loaded_before.jobs[0].clone();
        record.r#ref = JobRef {
            job: JobId::from(id),
            attempt: 1,
        };
        record.reservation = ReservationId::from(format!("reservation-{id}"));
        write::insert_job(&conn, &record).unwrap();
        record.r#ref
    };
    let withdrawn_job = add_job("iso5-withdraw-job");
    let unresolved_job = add_job("iso5-unresolved-job");
    let retry_incident = iso5_incident(&conn, &claim, &job, "before_agent");
    let withdraw_incident = iso5_incident(&conn, &claim, &withdrawn_job, "before_agent");
    let pending_incident = iso5_incident(&conn, &claim, &unresolved_job, "before_agent");

    iso5_resolution(&conn, &retry_incident, "retry");
    iso5_resolution(&conn, &withdraw_incident, "withdraw");

    let loaded = facts::load_claim_facts(&conn, &claim).unwrap();
    assert_eq!(
        loaded.isolation_retried_attempts,
        [job.clone()]
            .into_iter()
            .collect::<std::collections::BTreeSet<JobRef>>()
    );
    assert!(loaded
        .unresolved_isolation_incidents
        .iter()
        .all(|incident| {
            incident.incident_id != retry_incident && incident.incident_id != withdraw_incident
        }));
    assert!(loaded
        .unresolved_isolation_incidents
        .iter()
        .any(|incident| incident.incident_id == pending_incident));

    let encoded = serde_json::to_value(&loaded).unwrap();
    assert!(encoded["isolation_retried_attempts"].is_array());
    let decoded: ClaimFacts = serde_json::from_value(encoded).unwrap();
    assert_eq!(
        decoded.isolation_retried_attempts,
        loaded.isolation_retried_attempts
    );

    let mut empty_facts = loaded.clone();
    empty_facts.isolation_retried_attempts.clear();
    let empty_json = serde_json::to_value(&empty_facts).unwrap();
    assert!(empty_json.get("isolation_retried_attempts").is_none());
    let mut legacy_json = serde_json::to_value(&loaded).unwrap();
    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("isolation_retried_attempts");
    let empty: ClaimFacts = serde_json::from_value(legacy_json).unwrap();
    assert!(empty.isolation_retried_attempts.is_empty());
    assert!(serde_json::to_value(empty)
        .unwrap()
        .get("isolation_retried_attempts")
        .is_none());
}

#[test]
fn m5_iso5_facts_loaded_incident_blocks_claim_until_owner_resolution() {
    use thala_domain::next_step::{derive_next_step, BlockedReason, Derivation};
    use thala_domain::ports::DeterministicFallback;
    use thala_testkit::builders::facts_git_for_test;

    let derive = |loaded: &ClaimFacts| {
        let git = facts_git_for_test(loaded);
        match derive_next_step(loaded, &git, &DeterministicFallback) {
            Derivation::Continue(step) => step.actions().to_vec(),
            Derivation::Close(closure) => panic!("open claim closed: {closure:?}"),
        }
    };
    let (conn, claim, job) = iso5_job();
    let incident = iso5_incident(&conn, &claim, &job, "before_agent");
    let blocked = derive(&facts::load_claim_facts(&conn, &claim).unwrap());
    assert_eq!(
        blocked,
        vec![NextAction::Blocked {
            reason: BlockedReason::IsolationIncident {
                job: job.clone(),
                kind: "leak".into(),
            },
        }]
    );

    write::resolve_isolation_incident(&conn, &incident, "retry", "owner retry", 30, 0).unwrap();
    let loaded = facts::load_claim_facts(&conn, &claim).unwrap();
    assert!(loaded.unresolved_isolation_incidents.is_empty());
    assert!(!derive(&loaded).iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: BlockedReason::IsolationIncident { .. }
        }
    )));
    let history = facts::load_isolation_incidents(&conn).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!((&history[0].0, &history[0].1), (&incident, &job));
}

// P13 G2: no mutable derived views or notifications as historical clocks.
#[test]
fn select_wait_breaks_parallel_gap() {
    let conn = open_fixture_in_memory().unwrap();
    par_seed(&conn, &["a", "b", "c"]);
    for claim in ["a", "b", "c"] {
        par_job(&conn, claim, &format!("selector-{claim}"), 1000, 2000);
        par_job(&conn, claim, &format!("{claim}-2"), 2010, 3000);
    }
    assert!(
        facts::load_parallel_windows(&conn, &sample_freeze("org/repo"), 4000)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ordinary_handoff_within_tolerance_remains_active() {
    let conn = open_fixture_in_memory().unwrap();
    par_seed(&conn, &["a", "b", "c"]);
    for claim in ["a", "b", "c"] {
        par_job(&conn, claim, &format!("{claim}-1"), 1000, 2000);
        par_job(&conn, claim, &format!("{claim}-2"), 2010, 3000);
    }
    assert_eq!(
        facts::load_parallel_windows(&conn, &sample_freeze("org/repo"), 4000)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn rotating_claim_members_preserve_window() {
    let conn = open_fixture_in_memory().unwrap();
    par_seed(&conn, &["a", "b", "c", "d"]);
    par_job(&conn, "a", "a1", 1000, 4000);
    par_job(&conn, "b", "b1", 1000, 4000);
    par_job(&conn, "c", "c1", 1000, 2500);
    par_job(&conn, "d", "d1", 2400, 4000);
    let windows = facts::load_parallel_windows(&conn, &sample_freeze("org/repo"), 5000).unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].claims.len(), 4);
}

#[test]
fn historical_window_cannot_satisfy_current_freeze() {
    let conn = open_fixture_in_memory().unwrap();
    par_seed(&conn, &["a", "b", "c"]);
    for claim in ["a", "b", "c"] {
        par_job(&conn, claim, claim, 1000, 4000);
    }
    let freeze = sample_freeze("org/repo");
    let mut other = freeze.clone();
    other.rc_build_id = BuildId(Digest([8; 32]));
    other.freeze_digest = freeze_digest(&other);
    write::supersede_measurement_freeze(&conn, "replace freeze").unwrap();
    // 最新授權合法綁定新凍結；cohort 仍依第一版授權歸屬舊凍結。
    thala_testkit::m5_input::bind_seeded_claims(&conn, &other);
    write::install_measurement_freeze(&conn, &other, 500).unwrap();
    assert_eq!(
        facts::load_historical_parallel_windows(&conn, &other, 5000)
            .unwrap()
            .len(),
        1
    );
    // The installed current freeze cannot reuse roots bound to the old freeze.
    assert!(facts::load_parallel_windows(&conn, &other, 5000)
        .unwrap()
        .is_empty());
}

#[test]
fn throttle_fence_retries_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("throttle.db");
    let conn = thala_store::connection::open_path(&path).unwrap();
    write::set_dispatch_gate(
        &conn,
        thala_domain::release::DispatchGateReason::Drain,
        "core-provider-throttle",
        "pending",
        true,
    )
    .unwrap();
    drop(conn);
    let conn = thala_store::connection::open_path(&path).unwrap();
    assert!(write::retry_provider_throttle_fence(&conn).unwrap());
    assert!(!write::retry_provider_throttle_fence(&conn).unwrap());
    assert!(thala_domain::release::launch_allowed(
        &facts::load_dispatch_gates(&conn).unwrap()
    ));
}

#[test]
fn registry_order_keeps_repo_and_input_order_for_equal_numbers() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let record = frozen(
        submission("ordered", workflow_fixture("sud"), Some("#2"), "m5-trial"),
        &freeze,
    );
    let placement = SubmitPlacementRecord::default();
    let run = |rows: &[RegisteredIssueRecord]| submit(&conn, &record, &placement, rows);
    let mut rows = registry(&[3, 2, 2]);
    rows[2].issue.repo = "0".into();
    assert!(is_refused(run(&rows))); // 同編號但 repo 在前。
    rows[2].issue = rows[1].issue.clone();
    rows[2].issue.issue = "02".into();
    rows.swap(1, 2);
    assert!(is_refused(run(&rows))); // 數值同為 2，保留原清單先後。
    rows.swap(1, 2);
    rows.push(rows[1].clone()); // 完全相同的鍵以第一筆為準。
    run(&rows).unwrap();
}

#[test]
fn registry_order_still_checks_events_after_a_matching_rc_defect() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let record = frozen(
        submission("defect", workflow_fixture("sud"), Some("#7"), "m5-trial"),
        &freeze,
    );
    let run = || submit(&conn, &record, &SubmitPlacementRecord::default(), &[]);
    assert!(is_refused(run()));
    write::record_cohort_issue_event(
        &conn,
        &thala_domain::measurement::CohortIssueEventRecord {
            freeze: freeze.freeze_digest,
            issue: registry(&[7]).pop().unwrap().issue,
            kind: CohortIssueEventKind::RcDefectAdded,
            reason: NonEmptyString::new("rc defect").unwrap(),
            skip_reason: None,
            evidence: None,
            signoff: None,
            recorded_unix: 700,
            recorded_seq: Seq(0),
        },
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TEMP TABLE cohort_issue_events AS SELECT * FROM main.cohort_issue_events;
         INSERT INTO cohort_issue_events SELECT 'bad',freeze_digest,repo,'8',kind,reason,
           skip_reason,evidence,signoff,recorded_unix,recorded_seq+1 FROM main.cohort_issue_events;
         UPDATE cohort_issue_events SET kind='invalid' WHERE event_id='bad'",
    )
    .unwrap();
    let expected = facts::load_cohort_issue_events(&conn).unwrap_err();
    assert_eq!(run().unwrap_err().to_string(), expected.to_string());
    conn.execute_batch("DROP TABLE temp.cohort_issue_events")
        .unwrap();
    run().unwrap();
}

#[test]
fn registry_order_resolves_only_submitted_and_skipped_predecessors() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    m5_i0_submit_cohort_claim(&conn, &freeze, "registry-first");
    let large = std::env::var("THALA_TEST_REGISTRY_SCALE").as_deref() == Ok("1");
    let last = if large { 8192 } else { 8 };
    let mut item = registry(&[1]).pop().unwrap();
    let rows: Vec<_> = (1..=last)
        .rev()
        .map(|i| {
            item.issue.issue = i.to_string();
            item.clone()
        })
        .collect();
    let skip = |i: usize| {
        write::record_cohort_issue_event(
            &conn,
            &thala_domain::measurement::CohortIssueEventRecord {
                freeze: freeze.freeze_digest,
                issue: rows[last - i].issue.clone(),
                kind: CohortIssueEventKind::Skip,
                reason: NonEmptyString::new("duplicate").unwrap(),
                skip_reason: Some(thala_domain::measurement::IssueSkipReason::Duplicate),
                evidence: Some("duplicate evidence".into()),
                signoff: Some("reviewed".into()),
                recorded_unix: 700,
                recorded_seq: Seq(0),
            },
        )
        .unwrap();
    };
    for i in 2..last - 1 {
        skip(i);
    }
    let record = frozen(
        submission(
            "registry-last",
            workflow_fixture("sud"),
            Some(&format!("#{last}")),
            "m5-trial",
        ),
        &freeze,
    );
    let run = || submit(&conn, &record, &SubmitPlacementRecord::default(), &rows);
    let timer = std::time::Instant::now();
    assert!(is_refused(run()));
    let refused = timer.elapsed();
    skip(last - 1);
    let timer = std::time::Instant::now();
    run().unwrap();
    if large {
        println!(
            "registry rows={last} refused_ns={} accepted_ns={}",
            refused.as_nanos(),
            timer.elapsed().as_nanos()
        );
    }
}

#[test]
fn old_submission_does_not_satisfy_registry_order() {
    let conn = open_fixture_in_memory().unwrap();
    let old = submission("old-root", workflow_fixture("sud"), Some("#1"), "main");
    write::submit_claim(&conn, &old.record, &old.workflow).unwrap();
    let freeze = sample_freeze(&repo());
    thala_testkit::m5_input::bind_seeded_claims(&conn, &freeze);
    write::install_measurement_freeze(&conn, &freeze, 500).unwrap();
    let new = frozen(
        submission("new-root", workflow_fixture("sud"), Some("#2"), "m5-trial"),
        &freeze,
    );
    assert!(is_refused(submit(
        &conn,
        &new,
        &SubmitPlacementRecord::default(),
        &registry(&[1, 2])
    )));
}

#[test]
fn coverage_cap_spans_multiple_lanes() {
    let conn = open_fixture_in_memory().unwrap();
    let mut freeze = sample_freeze(&repo());
    freeze.lane_caps.insert(LaneKind::Coverage, 1);
    freeze.freeze_digest = freeze_digest(&freeze);
    write::install_measurement_freeze(&conn, &freeze, 500).unwrap();
    let first =
        write::open_measurement_lane(&conn, LaneKind::Coverage, "one", None, "so-1", 600).unwrap();
    let second =
        write::open_measurement_lane(&conn, LaneKind::Coverage, "two", None, "so-2", 700).unwrap();
    let sample = |id| {
        frozen(
            submission(
                id,
                workflow_fixture("multi_producer_integrate"),
                None,
                "m5-trial",
            ),
            &freeze,
        )
    };
    submit(
        &conn,
        &sample("coverage-one"),
        &lane_placement(&first.lane_id),
        &[],
    )
    .unwrap();
    assert!(is_refused(submit(
        &conn,
        &sample("coverage-two"),
        &lane_placement(&second.lane_id),
        &[]
    )));
}

#[test]
fn f_f10_revise_freeze_is_atomic_and_uses_active_snapshot() {
    let conn = open_fixture_in_memory().unwrap();
    let freeze = installed(&conn);
    let submission = frozen(
        submission(
            "f10-revise",
            workflow_fixture("satisfy_until_done"),
            Some("1"),
            "m5-trial",
        ),
        &freeze,
    );
    let id = submit(
        &conn,
        &submission,
        &SubmitPlacementRecord::default(),
        &registry(&[1]),
    )
    .unwrap();
    let original = latest_authorization(&conn, &id).1;
    let before = || {
        (
            count(&conn, "SELECT next FROM sequence WHERE name='facts'"),
            count(&conn, "SELECT count(*) FROM authorization"),
            count(&conn, "SELECT count(*) FROM notifications"),
        )
    };
    for invalid in 0..3 {
        let mut auth = original.clone();
        auth.version = 2;
        match invalid {
            0 => auth
                .allowed_agent_models
                .push(thala_testkit::m5_input::model("claude", "outside")),
            1 => auth.measurement_freeze = None,
            _ => auth.measurement_freeze = Some(Digest([7; 32])),
        }
        let baseline = before();
        assert!(is_refused(write::insert_authorization_version(
            &conn, &id, 2, &auth
        )));
        assert_eq!(before(), baseline, "拒絕不得提交 seq／授權／通知");
    }
    let mut narrowed = original.clone();
    narrowed.version = 2;
    narrowed.allowed_agent_models.truncate(1);
    write::insert_authorization_version(&conn, &id, 2, &narrowed).unwrap();
    let mut expanded = original;
    expanded.version = 3;
    write::insert_authorization_version(&conn, &id, 3, &expanded).unwrap();
    write::supersede_measurement_freeze(&conn, "switch").unwrap();
    let mut other = freeze.clone();
    other.base_commit = "b".repeat(40);
    other.freeze_digest = freeze_digest(&other);
    // Unfinished claims are bound to the previous snapshot: installing another round is refused.
    let baseline = before();
    assert!(is_refused(write::install_measurement_freeze(
        &conn, &other, 1_001
    )));
    assert_eq!(before(), baseline);
    assert!(facts::load_active_measurement_freeze(&conn)
        .unwrap()
        .is_none());
}

#[test]
fn f_f10_store_snapshot_shape_digest_and_rollback() {
    let conn = open_fixture_in_memory().unwrap();
    let valid = sample_freeze(&repo());
    let baseline = count(&conn, "SELECT next FROM sequence WHERE name='facts'");
    for fault in 0..5 {
        let mut invalid = valid.clone();
        let input = invalid.measurement_input.as_mut().unwrap();
        match fault {
            0 => input.builders.push(input.builders[0].clone()),
            1 => {
                input.required_routes.pop();
            }
            2 => {
                input.tier_set.entries.pop();
            }
            3 => {
                input.reviewers.clear();
            }
            _ => {
                input.planners[0].model = "tampered".into();
            }
        }
        if fault != 4 {
            invalid.freeze_digest = freeze_digest(&invalid);
        }
        assert!(write::install_measurement_freeze(&conn, &invalid, 500).is_err());
        assert_eq!(count(&conn, "SELECT count(*) FROM measurement_freezes"), 0);
        assert_eq!(
            count(&conn, "SELECT next FROM sequence WHERE name='facts'"),
            baseline
        );
    }
    write::install_measurement_freeze(&conn, &valid, 500).unwrap();
    assert_eq!(
        facts::load_active_measurement_freeze(&conn)
            .unwrap()
            .unwrap()
            .0,
        valid
    );
    let content: String = conn
        .query_row("SELECT content_json FROM measurement_freezes", [], |r| {
            r.get(0)
        })
        .unwrap();
    write::supersede_measurement_freeze(&conn, "read historical").unwrap();
    let after: String = conn
        .query_row("SELECT content_json FROM measurement_freezes", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(after, content);
    assert!(facts::witness_check(&conn).unwrap().is_empty());
}

#[test]
fn authorization_restore_narrows_open_children_in_the_same_transaction() {
    use thala_domain::authorization::{
        AgentModel, AuthorizationExpiryRecord, AuthorizationRestoreKind,
    };
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::write_expiring_authorization_fixture;
    let mut parent = parent(
        "restore-children",
        Some(allowance(&["research", "other"], 40, 100, 3)),
        false,
    );
    parent.spawn("research").unwrap();
    parent.spawn("other").unwrap();
    let research = ClaimId::from("restore-children+research");
    let other = ClaimId::from("restore-children+other");
    let extra = AgentModel {
        harness: "synthetic".into(),
        model: "temporary".into(),
    };
    let mut temporary = parent.facts.authorization.clone();
    temporary.version = 2;
    temporary.allowed_agent_models.push(extra.clone());
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    write_expiring_authorization_fixture(&parent.conn, &parent.facts.claim.id, &temporary).unwrap();
    for child in [&research, &other] {
        let (version, mut authorization) = latest_authorization(&parent.conn, child);
        if child == &other {
            authorization.allowed_agent_models.push(extra.clone());
        }
        authorization.version = version + 1;
        authorization.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 42,
            restore: AuthorizationRestoreKind::WithParent,
        });
        write_expiring_authorization_fixture(&parent.conn, child, &authorization).unwrap();
    }
    assert_eq!(
        facts::load_due_authorization_expiries(&parent.conn, 42).unwrap(),
        vec![(parent.facts.claim.id.clone(), 2)]
    );
    let counts = || -> (i64, i64, i64, i64) {
        parent.conn.query_row("SELECT (SELECT count(*) FROM authorization), (SELECT count(*) FROM scheduling_events), (SELECT count(*) FROM notifications), (SELECT next FROM sequence WHERE name='facts')", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap()
    };
    let before = counts();
    parent.conn.execute_batch("CREATE TEMP TRIGGER fail_child_restore BEFORE INSERT ON authorization WHEN NEW.claim_id = 'restore-children+other' BEGIN SELECT RAISE(ABORT, 'test'); END;").unwrap();
    assert!(restore_expired_authorization(&parent.conn, &parent.facts.claim.id, 2, 42).is_err());
    assert_eq!(counts(), before);
    parent
        .conn
        .execute_batch("DROP TRIGGER fail_child_restore")
        .unwrap();
    assert_eq!(
        restore_expired_authorization(&parent.conn, &parent.facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
    let (_, restored_parent) = latest_authorization(&parent.conn, &parent.facts.claim.id);
    for child in [&research, &other] {
        let (version, authorization) = latest_authorization(&parent.conn, child);
        assert_eq!(version, 3);
        assert!(authorization.expiry.is_none());
        assert!(!authorization.allowed_agent_models.contains(&extra));
        assert!(thala_domain::child_claim::authorization_within(
            &authorization,
            &restored_parent
        ));
        let (event_version, detail): (u32, String) = parent.conn.query_row("SELECT authorization_version, detail_json FROM scheduling_events WHERE kind='authorization_restored' AND claim_id=?1", [child.as_ref()], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(event_version, version);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&detail).unwrap(),
            serde_json::json!({"expired_version": 2, "parent": parent.facts.claim.id.as_ref(), "parent_version": 3})
        );
    }
    let after = counts();
    assert_eq!(after.1, before.1 + 3);
    assert_eq!(
        restore_expired_authorization(&parent.conn, &parent.facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
    assert_eq!(counts(), after);
}

/// b0authexpc：子 claim 的授權版本來源（Automatic／Parent）與取消判定。
struct RevisionFixture {
    parent: Parent,
    child: ClaimId,
    reviewer: thala_domain::authorization::AgentModel,
    b: thala_domain::authorization::AgentModel,
}

impl RevisionFixture {
    /// 父 v1 含 A、B，子 claim 由它建立並啟動 B（v1 之後預留）；父 v2 明確撤銷 B（子 v2 收窄）、
    /// v3 暫時加回 B（子 v3 收窄）、到期還原為父 v4、子 v4：之後的版本都不是明確修訂。
    fn restored(id: &str) -> Self {
        let mut parent = parent(id, Some(allowance(&["research"], 40, 100, 3)), false);
        let reviewer = reviewer_model();
        let b = thala_testkit::builders::builder_model();
        let claim = parent.facts.claim.id.clone();
        let child = parent.spawn("research").unwrap().child;
        let manifest = thala_domain::job::InputManifest {
            skill_list_digest: Digest([1; 32]),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        };
        parent
            .conn
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                   stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id,
                   generation, state, is_current, terminal_collected, created_seq, launched_unix,
                   runtime_instance_id, pid, process_start_time, process_group_id, nonce)
                 VALUES ('rev-b', 1, ?1, 'build', 'builder', ?2, ?3, 'bash', ?7, ?4, ?5, ?6, 'rev-res', 0, 'launched', 1, 0, 1, 10,
                   'rev-runtime', 401, 402, 403, 'rev-nonce')",
                params![
                    child.as_ref(),
                    b.harness,
                    b.model,
                    manifest.digest().to_string(),
                    serde_json::to_string(&manifest).unwrap(),
                    manifest.skill_list_digest.to_string(),
                    Digest([2; 32]).to_string()
                ],
            )
            .unwrap();
        let budget: String = parent
            .conn
            .query_row(
                "SELECT budget_id FROM budgets WHERE claim_id = ?1 AND scope = 'claim'",
                [child.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        let tx = parent.conn.unchecked_transaction().unwrap();
        let seq = thala_store::seq::next_seq(&tx).unwrap();
        tx.execute(
            "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq) VALUES ('rev-reserve', ?1, 'rev-res', 'reserve', 1, ?2)",
            params![budget, seq],
        )
        .unwrap();
        tx.commit().unwrap();
        let mut v2 = parent.facts.authorization.clone();
        v2.version = 2;
        v2.allowed_agent_models = vec![reviewer.clone()];
        v2.cancel_running_on_tighten = true;
        write::insert_authorization_version(&parent.conn, &claim, 2, &v2).unwrap();
        let mut v3 = v2.clone();
        v3.version = 3;
        v3.allowed_agent_models.push(b.clone());
        v3.expiry = Some(thala_domain::authorization::AuthorizationExpiryRecord {
            expires_at_unix: 42,
            restore: thala_domain::authorization::AuthorizationRestoreKind::Version(2),
        });
        write_expiring_authorization_fixture(&parent.conn, &claim, &v3).unwrap();
        // fixture 不收窄子 claim：子 v3 另外寫入。
        let (_, child_latest) = latest_authorization(&parent.conn, &child);
        let mut child_v3 =
            thala_domain::child_claim::rederive_child_authorization(&v3, &child_latest);
        child_v3.version = child_latest.version + 1;
        write_expiring_authorization_fixture(&parent.conn, &child, &child_v3).unwrap();
        assert_eq!(
            write::restore_expired_authorization(&parent.conn, &claim, 3, 42).unwrap(),
            write::AuthorizationRestoreOutcome::Restored(4)
        );
        let fixture = Self {
            parent,
            child,
            reviewer,
            b,
        };
        assert_eq!(fixture.sources(), Self::restored_sources());
        assert!(!fixture.cancels());
        fixture
    }

    fn restored_sources() -> Vec<(u32, Source)> {
        vec![
            (1, Source::Explicit),
            (2, Source::Parent),
            (2, Source::Automatic),
            (3, Source::Parent),
            (3, Source::Automatic),
            (4, Source::Automatic),
        ]
    }

    fn claim(&self) -> ClaimId {
        self.parent.facts.claim.id.clone()
    }

    fn child_facts(&self) -> ClaimFacts {
        facts::load_claim_facts(&self.parent.conn, &self.child).unwrap()
    }

    fn sources(&self) -> Vec<(u32, Source)> {
        self.child_facts()
            .authorization_revisions
            .iter()
            .map(|record| (record.authorization.version, record.source))
            .collect()
    }

    fn cancels(&self) -> bool {
        let facts = self.child_facts();
        assert!(facts.jobs.iter().any(|job| job.current));
        !thala_domain::agent::cancel_targets(
            &facts,
            thala_domain::job::CancelReason::AuthorizationTightened,
            JobIsolation::UidSeparated,
        )
        .is_empty()
    }

    /// 以父最新授權為底寫入明確的新版本。
    fn revise_parent(&self, models: &[&thala_domain::authorization::AgentModel]) -> Authorization {
        let (version, mut authorization) = latest_authorization(&self.parent.conn, &self.claim());
        authorization.version = version + 1;
        authorization.allowed_agent_models = models.iter().map(|model| (*model).clone()).collect();
        write::insert_authorization_version(
            &self.parent.conn,
            &self.claim(),
            authorization.version,
            &authorization,
        )
        .unwrap();
        authorization
    }
}

use thala_domain::facts::AuthorizationRevisionSourceKind as Source;
use thala_testkit::builders::write_expiring_authorization_fixture;

#[test]
fn authorization_revisions_only_match_strictly_between_child_versions() {
    let fixture = RevisionFixture::restored("rev-equal-seq");
    let conn = &fixture.parent.conn;
    let claim = fixture.claim();
    let (_, mut parent) = latest_authorization(conn, &claim);
    let (_, mut child) = latest_authorization(conn, &fixture.child);
    let insert = |id: &ClaimId, auth: &Authorization, seq: u32| {
        conn.execute(
            "INSERT INTO authorization(claim_id, version, content_json, content_digest, created_seq)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.as_ref(), auth.version, serde_json::to_string(auth).unwrap(), auth.content_digest().to_string(), seq],
        ).unwrap();
    };

    // 父 v5 與子 v5 同序，父 v6 與前一筆子版本同序，兩者都不能把新子版本判為自動收窄。
    // 父 v7、v8 同序且都落在區間內，只有 v8 吻合。父 v9 在最後一個子版本之後。
    for (version, seq, child_seq) in [
        (5, 1000, Some(1000)),
        (6, 1000, Some(1001)),
        (7, 1002, None),
        (8, 1002, Some(1003)),
        (9, 1004, None),
    ] {
        parent.version = version;
        parent.blocked_ask_after_secs = Some(u64::from(version));
        insert(&claim, &parent, seq);
        if let Some(child_seq) = child_seq {
            child = thala_domain::child_claim::rederive_child_authorization(&parent, &child);
            insert(&fixture.child, &child, child_seq);
        }
    }
    let records = facts::load_authorization_revisions(conn, &fixture.child).unwrap();
    let sources: Vec<_> = records
        .iter()
        .filter(|record| record.seq.0 >= 1000)
        .map(|record| (record.authorization.version, record.source))
        .collect();
    assert_eq!(
        sources,
        [
            (5, Source::Explicit),
            (5, Source::Parent),
            (6, Source::Parent),
            (6, Source::Explicit),
            (7, Source::Parent),
            (8, Source::Parent),
            (7, Source::Automatic),
            (9, Source::Parent)
        ]
    );
}

#[test]
fn authorization_revisions_mark_allowance_supplement_and_follow_parent_revision() {
    // 核准另一個子名稱只補父 allowance：父新版本是 Automatic，子清單不變、不取消。
    let fixture = RevisionFixture::restored("rev-approve");
    let cap = allowance(&[], 30, 300, 5);
    let question = Question::ApproveChildClaim(ChildName::from("other"));
    let request = AnswerRequest {
        claim: fixture.claim(),
        question: question.clone(),
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = write::request_answer(&fixture.parent.conn, &request).unwrap();
    write::apply_answer_request_with_child_allowance_cap(
        &fixture.parent.conn,
        &id,
        &step_asking(question),
        Some(&cap),
    )
    .unwrap();
    assert_eq!(
        latest_authorization(&fixture.parent.conn, &fixture.claim()).0,
        5
    );
    let parent_facts = facts::load_claim_facts(&fixture.parent.conn, &fixture.claim()).unwrap();
    assert_eq!(
        parent_facts
            .authorization_revisions
            .iter()
            .map(|record| (record.authorization.version, record.source))
            .collect::<Vec<_>>(),
        vec![
            (1, Source::Explicit),
            (2, Source::Explicit),
            (3, Source::Explicit),
            (4, Source::Automatic),
            (5, Source::Automatic)
        ]
    );
    assert_eq!(fixture.sources(), RevisionFixture::restored_sources());
    assert!(!fixture.cancels());

    // 父的明確修訂仍含 B、子 claim 沒有新版本：看父版本，不取消。
    let fixture = RevisionFixture::restored("rev-parent-b");
    fixture.revise_parent(&[&fixture.reviewer, &fixture.b]);
    assert_eq!(
        fixture.sources(),
        [
            RevisionFixture::restored_sources(),
            vec![(5, Source::Parent)]
        ]
        .concat()
    );
    assert!(!fixture.cancels());

    // 第二次暫時授權使子 claim 多一個 Automatic 版本，之後再還原：父版本仍含 B，不取消。
    let (_, parent_latest) = latest_authorization(&fixture.parent.conn, &fixture.claim());
    let mut second = parent_latest.clone();
    second.version = 6;
    second.expiry = Some(thala_domain::authorization::AuthorizationExpiryRecord {
        expires_at_unix: 43,
        restore: thala_domain::authorization::AuthorizationRestoreKind::Version(5),
    });
    write_expiring_authorization_fixture(&fixture.parent.conn, &fixture.claim(), &second).unwrap();
    let (_, child_latest) = latest_authorization(&fixture.parent.conn, &fixture.child);
    let mut narrowed =
        thala_domain::child_claim::rederive_child_authorization(&second, &child_latest);
    narrowed.version = child_latest.version + 1;
    write_expiring_authorization_fixture(&fixture.parent.conn, &fixture.child, &narrowed).unwrap();
    assert_eq!(
        fixture.sources().last().unwrap(),
        &(narrowed.version, Source::Automatic)
    );
    assert!(!fixture.cancels());
    write::restore_expired_authorization(&fixture.parent.conn, &fixture.claim(), 6, 43).unwrap();
    let sources = fixture.sources();
    assert_eq!(sources.last(), Some(&(6, Source::Automatic)));
    assert!(sources.contains(&(5, Source::Parent)) && sources.contains(&(6, Source::Parent)));
    assert!(!fixture.cancels());

    // 父撤銷 B 而沒有新的子版本：取消。
    let fixture = RevisionFixture::restored("rev-parent-revoke");
    fixture.revise_parent(&[&fixture.reviewer]);
    assert_eq!(
        fixture.sources(),
        [
            RevisionFixture::restored_sources(),
            vec![(5, Source::Parent)]
        ]
        .concat()
    );
    assert!(fixture.cancels());

    // 以相同內容直接修訂子 claim 是明確撤銷；父之後加回 B 並使子 claim 多一個版本，仍取消。
    let fixture = RevisionFixture::restored("rev-child-explicit");
    let (_, mut same) = latest_authorization(&fixture.parent.conn, &fixture.child);
    same.version += 1;
    write::insert_authorization_version(&fixture.parent.conn, &fixture.child, same.version, &same)
        .unwrap();
    assert!(fixture.cancels());
    let (version, mut revised) = latest_authorization(&fixture.parent.conn, &fixture.claim());
    revised.version = version + 1;
    revised.allowed_agent_models = [fixture.reviewer.clone(), fixture.b.clone()]
        .into_iter()
        .collect();
    revised.blocked_ask_after_secs = Some(77);
    write::insert_authorization_version(
        &fixture.parent.conn,
        &fixture.claim(),
        revised.version,
        &revised,
    )
    .unwrap();
    let sources = fixture.sources();
    assert!(
        sources.contains(&(6, Source::Automatic)) && sources.contains(&(5, Source::Explicit)),
        "{sources:?}"
    );
    assert!(fixture.cancels());
}

#[test]
fn temporary_authorization_target_must_satisfy_the_active_freeze() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    let conn = open_fixture_in_memory().unwrap();
    let freeze = sample_freeze(&repo());
    let base = submission("freeze-target", workflow_fixture("sud"), None, "main");
    // v1 沒有綁定凍結；v2 已綁定；安裝凍結前都能寫入。
    let claim = write::submit_claim(&conn, &base.record, &base.workflow).unwrap();
    let mut v2 = base.record.authorization.clone();
    v2.version = 2;
    v2.measurement_freeze = Some(freeze.freeze_digest);
    write::insert_authorization(&conn, &claim, &v2).unwrap();
    write::install_measurement_freeze(&conn, &freeze, 500).unwrap();

    let temporary = |version: u32, restore_to: u32| {
        let mut authorization = v2.clone();
        authorization.version = version;
        authorization.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 4_000_000_000,
            restore: AuthorizationRestoreKind::Version(restore_to),
        });
        authorization
    };
    let count = || count(&conn, "SELECT count(*) FROM authorization");
    let before = count();
    assert!(is_refused(write::insert_authorization(
        &conn,
        &claim,
        &temporary(3, 1)
    )));
    assert_eq!(count(), before);
    write::insert_authorization(&conn, &claim, &temporary(3, 2)).unwrap();
    assert_eq!(
        restore_expired_authorization(&conn, &claim, 3, 4_000_000_000).unwrap(),
        AuthorizationRestoreOutcome::Restored(4)
    );
    let (version, restored) = latest_authorization(&conn, &claim);
    assert_eq!(version, 4);
    assert!(restored.expiry.is_none());
    assert_eq!(restored.measurement_freeze, Some(freeze.freeze_digest));
}

#[test]
fn temporary_authorization_revision_covers_existing_and_new_children() {
    use thala_domain::authorization::{
        AgentModel, AuthorizationExpiryRecord, AuthorizationRestoreKind,
    };
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    let mut parent = parent(
        "temp-children",
        Some(allowance(&["research", "other"], 40, 100, 3)),
        false,
    );
    parent.spawn("research").unwrap();
    let parent_id = parent.facts.claim.id.clone();
    let research = ClaimId::from("temp-children+research");
    let other = ClaimId::from("temp-children+other");
    let expiry = |at: u64, restore| {
        Some(AuthorizationExpiryRecord {
            expires_at_unix: at,
            restore,
        })
    };
    let mut temporary = parent.facts.authorization.clone();
    temporary.version = 2;
    temporary.allowed_agent_models.push(AgentModel {
        harness: "synthetic".into(),
        model: "temporary".into(),
    });
    temporary.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::Version(1));
    write::insert_authorization(&parent.conn, &parent_id, &temporary).unwrap();

    // 既有子 claim 多一個 with_parent 版本。
    let (version, existing) = latest_authorization(&parent.conn, &research);
    assert_eq!(version, 2);
    assert_eq!(
        existing.expiry,
        expiry(4_000_000_000, AuthorizationRestoreKind::WithParent)
    );
    // 期限內新建子 claim：v1 帶 with_parent。
    parent.spawn("other").unwrap();
    let (version, created) = latest_authorization(&parent.conn, &other);
    assert_eq!(version, 1);
    assert_eq!(
        created.expiry,
        expiry(4_000_000_000, AuthorizationRestoreKind::WithParent)
    );

    // 子 claim 的修訂：不帶 expiry、帶 version、期限不同都拒絕；相同時成功。
    let revise = |expiry_record: Option<AuthorizationExpiryRecord>| {
        let (version, mut authorization) = latest_authorization(&parent.conn, &research);
        authorization.version = version + 1;
        authorization.expiry = expiry_record;
        write::insert_authorization(&parent.conn, &research, &authorization)
    };
    let before = count(&parent.conn, "SELECT count(*) FROM authorization");
    assert!(is_refused(revise(None)));
    assert!(is_refused(revise(expiry(
        4_000_000_000,
        AuthorizationRestoreKind::Version(1)
    ))));
    assert!(is_refused(revise(expiry(
        4_000_000_100,
        AuthorizationRestoreKind::WithParent
    ))));
    assert_eq!(
        count(&parent.conn, "SELECT count(*) FROM authorization"),
        before
    );
    revise(expiry(4_000_000_000, AuthorizationRestoreKind::WithParent)).unwrap();

    // 有 parent、沒有 spawn 列的 claim：with_parent 的修訂被拒。
    let orphan = {
        let fixture = submission("temp-orphan", workflow_fixture("sud"), None, "main");
        let child = write::submit_claim(&parent.conn, &fixture.record, &fixture.workflow).unwrap();
        // 夾具：以暫時關閉身分不可改寫的觸發器製造「有 parent、沒有 spawn 列」的 claim。
        parent
            .conn
            .execute_batch("DROP TRIGGER claims_identity_immutable")
            .unwrap();
        parent
            .conn
            .execute(
                "UPDATE claims SET parent_claim_id = ?1 WHERE claim_id = ?2",
                params![parent_id.as_ref(), child.as_ref()],
            )
            .unwrap();
        child
    };
    let mut orphan_revision = latest_authorization(&parent.conn, &orphan).1;
    orphan_revision.version = 2;
    orphan_revision.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::WithParent);
    assert!(is_refused(write::insert_authorization(
        &parent.conn,
        &orphan,
        &orphan_revision
    )));

    // 還原後兩個子授權都沒有 expiry。
    assert_eq!(
        restore_expired_authorization(&parent.conn, &parent_id, 2, 4_000_000_000).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
    for child in [&research, &other] {
        assert!(latest_authorization(&parent.conn, child).1.expiry.is_none());
    }
}

#[test]
fn r23_model_evidence_keeps_tied_first_reviews_and_validates_later_rows() {
    let conn = common::seeded();
    for (id, seq, verdict) in [
        ("first", Some(20), "pass"),
        ("tied", Some(20), "fail"),
        ("not-accepted", None, "pass"),
        ("later", Some(30), "pass"),
    ] {
        reviewer_evidence(&conn, id, "claim-1", seq, verdict);
        quality(&conn, id, "claim-1", "one", reported());
    }
    // 另一個 stage 的第一次審查較晚，仍須列入。
    reviewer_evidence(&conn, "other", "claim-1", Some(40), "pass");
    let mut other = facts::load_review_quality(&conn).unwrap().pop().unwrap();
    other.evidence = thala_domain::ids::EvidenceId::from("other");
    other.stage = thala_domain::ids::StageId::from("other");
    other.capture = missing_quality();
    write::record_review_quality(&conn, &other).unwrap();
    let views = facts::load_model_evidence(&conn).unwrap();
    assert_eq!(views.len(), 1);
    let view = &views[0];
    assert_eq!(
        (
            view.first_reviews,
            view.first_review_pass,
            view.reported,
            view.missing
        ),
        (3, 2, 2, 1)
    );

    // 即使不在報表內，較晚的審查也要解碼並回報缺少的分數。
    conn.execute_batch(
        "CREATE TEMP VIEW review_quality AS
        SELECT evidence_id, claim_id, stage_id, reviewer_harness, reviewer_model,
               builder_harness, builder_model, capture,
               CASE WHEN evidence_id='later' THEN NULL ELSE scores_json END AS scores_json,
               missing_reason, prompt_revision, recorded_seq
        FROM main.review_quality",
    )
    .unwrap();
    assert!(matches!(facts::load_model_evidence(&conn),
        Err(StoreError::InvalidData(message)) if message=="reported quality 缺 scores"
    ));
}

#[test]
fn automatic_revision_after_approval_or_parent_narrowing_does_not_request_dispatch() {
    let mut parent = parent("resume", None, false);
    let claim = &parent.facts.claim.id;
    let question = Question::ApproveChildClaim(ChildName::from("research"));
    let request = AnswerRequest {
        claim: claim.clone(),
        question: question.clone(),
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = write::request_answer(&parent.conn, &request).unwrap();
    write::apply_answer_request_with_child_allowance_cap(
        &parent.conn,
        &id,
        &step_asking(question),
        Some(&allowance(&[], 30, 300, 5)),
    )
    .unwrap();
    assert!(
        facts::load_claim_facts(&parent.conn, claim)
            .unwrap()
            .authorization_latest_automatic
    );
    parent.spawn("research").unwrap();
    let claim = &parent.facts.claim.id;
    let child = ClaimId::from("resume+research");
    let (_, mut tighter) = latest_authorization(&parent.conn, claim);
    tighter.version += 1;
    tighter
        .allowed_git_operations
        .remove(&GitOperationKind::Resync);
    write::insert_authorization_version(&parent.conn, claim, tighter.version, &tighter).unwrap();
    let narrowed = facts::load_claim_facts(&parent.conn, &child).unwrap();
    assert!(narrowed.authorization_latest_automatic);
    assert!(narrowed.authorization_revisions.is_empty());
    let (_, mut explicit) = latest_authorization(&parent.conn, &child);
    explicit.version += 1;
    write::insert_authorization_version(&parent.conn, &child, explicit.version, &explicit).unwrap();
    assert!(
        !facts::load_claim_facts(&parent.conn, &child)
            .unwrap()
            .authorization_latest_automatic
    );
}
