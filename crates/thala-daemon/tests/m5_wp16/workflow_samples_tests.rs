//! WP16-12／WP16-13：F-WF6 generate/select 與 F-WF9 pairwise 的 daemon 端到端（§11.2 第 9 點 (b)、(c)；
//! m5-owner-16：兩者各自獨立必備）。
//!
//! 以 production `run_tick`（含主迴圈頂端的 hold 檢查點）推進真 Git repo 與 in-memory store。fake harness
//! 只扮演 agent 與 runtime：builder 在 target tip 上提交 Git candidate；gate／reviewer 只交出輸出
//! payload，evidence 一律由 production `harvest::build_evidence` 依 launch 種類組出（selector 走 GS1 的
//! `recommended`、comparison 走 GS1 的 `preferred` 輸出契約，ship gate 走 GS2 的 Base 面）；都經 store 的
//! harvest 交易收取（同 `m5_wp7_tests`）。主 agent 的回答經 `request_answer`（同 `thala decide`）交 Core
//! 套用。workflow 用出貨的 `generate_select.json`／`compare_tournament.json`（不改；identity 須等於 `cli.rs`
//! 鎖定的內建 workflow）。

use super::tests::m4_fixture_config;
use super::{run_tick, TargetTipWatch};
use crate::config::DaemonConfig;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use thala_domain::authorization::{AgentModel, IndependenceRequirement};
use thala_domain::budget::{
    Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units,
};
use thala_domain::candidate::{
    candidate_ref_required, AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity,
    CandidateOrigin, Lineage,
};
use thala_domain::closure::Closure;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::digest::Digest;
use thala_domain::evidence::{Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict};
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::{GitOperationKind, GitOperationResult};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, CandidateId, ClaimId, GateId, JobId, LedgerEntryId,
    ReservationId, Seq, StageId,
};
use thala_domain::job::{
    InputManifest, Job, JobIsolation, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    LaunchKind, LaunchRecord, RuntimeEnvelope, Shell,
};
use thala_domain::measurement::{
    freeze_digest, LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
    SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::next_step::{Derivation, NextAction, Question};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, StageInput, StageOutput};
use thala_domain::projection::{workflow_progress, WorkflowProgress};
use thala_domain::snapshot::{Snapshot, SnapshotBody};
use thala_domain::spec::{AcceptanceCriterion, VerificationKind};
use thala_domain::trial::TrialEnvelopeRecord;
use thala_domain::workflow::{ComparisonSchedule, KindParams, Workflow};
use thala_git::fixture::RepoFixture;
use thala_store::connection::{open_in_memory, Connection};
use thala_store::{facts, write};
use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

const CLAIM: &str = "GS";
/// generate/select 的三個 generator candidate 與一次 selector（pairwise 的三次 comparison）、unit gate、ship、
/// integration gate、final approval、merge 各只需一兩個 tick；上限留餘裕但不允許無界重試（不用牆鐘）。
const TICK_LIMIT: usize = 30;

/// 出貨的 `generate_select.json`（不改）：generators=3、selector=`select`、selection criteria=[AC-1]。
fn shipped_generate_select() -> Workflow {
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../../thala-domain/tests/fixtures/workflow/generate_select.json"
    ))
    .unwrap();
    workflow.validate().unwrap();
    let identity = serde_json::to_value(workflow.identity()).unwrap();
    assert!(
        crate::cli::built_in_workflow_identities()
            .iter()
            .any(|known| identity.as_str() == Some(known.as_str())),
        "generate_select.json 必須是 CLI 鎖定 digest 的出貨版本"
    );
    workflow
}

/// testkit 根 claim 對齊 fixture repo 的 target tip：gate source、merge queue 與 target tip snapshot。
fn target_tip_claim(fixture: &RepoFixture) -> ClaimFacts {
    let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    // testkit 的 integration gate 只宣告 IntegrationTree（不手加 Base）：ship gate evidence 的 Base 面由
    // production `build_evidence` 依 GS2 補上。
    let mut claim = ClaimFactsBuilder::new(CLAIM).build();
    claim.gate_sources = claim
        .gates
        .iter()
        .map(|gate| (gate.identity(), tip.clone()))
        .collect();
    // 剛提交的 claim 尚無 candidate，不先佔 merge queue（builder 預設在 queue 首位）。
    claim.merge_queue.position = None;
    claim.merge_queue.is_head = false;
    claim.merge_queue.current_tip = tip.clone();
    for snapshot in claim.snapshots.values_mut() {
        if let SnapshotBody::GitTargetTip(target) = &snapshot.body {
            let mut target = target.clone();
            target.commit = tip.clone();
            *snapshot = Snapshot::new(
                snapshot.kind,
                snapshot.observed_seq,
                SnapshotBody::GitTargetTip(target),
            )
            .unwrap();
        }
    }
    claim
}

/// coverage lane 的 generate/select 根 claim：spec 的 AC-1 是 selection 準則（Review，對到 selector
/// stage），AC-2 是 unit gate，AC-3 是 ship 上的 integration gate。回傳 (facts, lane id)。
fn seed(fixture: &RepoFixture, connection: &Connection) -> (ClaimFacts, String) {
    let mut claim = target_tip_claim(fixture);
    let workflow = shipped_generate_select();
    let KindParams::GenerateSelect { selection, .. } = &workflow.params else {
        panic!("generate_select.json 必須是 GenerateSelect");
    };
    assert_eq!(selection.criteria, [AcceptanceCriterionId::from("AC-1")]);
    let criterion = |id: &str, statement: &str, verification| AcceptanceCriterion {
        id: AcceptanceCriterionId::from(id),
        statement: statement.into(),
        verification,
        gherkin: Vec::new(),
    };
    claim.spec.acceptance_criteria = vec![
        criterion(
            "AC-1",
            "selector 推薦的 candidate 是三個替代方案中最合適者",
            VerificationKind::Review {
                independence: IndependenceRequirement::DifferentAgentModel,
            },
        ),
        criterion(
            "AC-2",
            "unit gate passes",
            VerificationKind::MachineGate {
                gate: GateId::from("unit"),
            },
        ),
        criterion(
            "AC-3",
            "integration gate passes",
            VerificationKind::MachineGate {
                gate: GateId::from("integration"),
            },
        ),
    ];
    claim.claim.workflow = workflow.identity();
    let plan = claim.plan.as_mut().unwrap();
    plan.workflow = workflow.identity();
    let stage = |id: &str| {
        plan.stages
            .iter()
            .find(|stage| stage.id == StageId::from(id))
            .unwrap()
            .clone()
    };
    // stage 名稱對到 workflow 的 producer：gen（builder）與 select（selector reviewer，輸入只有 spec）。
    let mut generate = stage("build");
    generate.id = StageId::from("gen");
    let mut select = stage("review");
    select.id = StageId::from("select");
    select.inputs = vec![StageInput::Spec];
    plan.stages = vec![
        generate,
        select,
        stage("unit-gate"),
        stage("integration-gate"),
    ];
    plan.acceptance_mapping = [
        ("AC-1", "select"),
        ("AC-2", "unit-gate"),
        ("AC-3", "integration-gate"),
    ]
    .into_iter()
    .map(|(criterion, stage)| {
        (
            AcceptanceCriterionId::from(criterion),
            AcceptanceProducer::Stage(StageId::from(stage)),
        )
    })
    .collect();
    // 每個已接受 candidate 都以 candidate ref 保留（candidate_ref_required），結案前必須齊全。
    plan.required_closing_operations = BTreeSet::from([GitOperationKind::CreateCandidateRef]);
    claim.workflow = workflow;
    claim
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::CreateCandidateRef);
    claim.budgets.push(
        Budget::new(
            BudgetId::from("GS-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    install_claim(connection, &claim, "F-WF6", "F-WF6 generate/select sample")
}

/// 寫入根 claim、安裝 coverage lane 的凍結並開 lane；回傳 (facts, lane id)。
fn install_claim(
    connection: &Connection,
    claim: &ClaimFacts,
    rc_fixture: &str,
    description: &str,
) -> (ClaimFacts, String) {
    write_claim_facts_fixture(connection, claim).unwrap();
    install_freeze(connection, claim, rc_fixture);
    let lane = write::open_measurement_lane(
        connection,
        LaneKind::Coverage,
        description,
        None,
        "fixture-owner-signoff",
        600,
    )
    .unwrap();
    // fixture writer 不寫 claim_clock；比照提交交易，先接 lane 再寫 claim_clock（保留 SQL 守衛）。
    connection
        .execute(
            "INSERT INTO claim_lanes(claim_id, lane_id) VALUES (?1, ?2)",
            [CLAIM, lane.lane_id.as_str()],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO claim_clock(claim_id, submitted_unix) VALUES (?1, 1000)",
            [CLAIM],
        )
        .unwrap();
    (
        facts::load_claim_facts(connection, &claim.claim.id).unwrap(),
        lane.lane_id,
    )
}

/// coverage lane 需要 active 凍結（`open_measurement_lane`）；數值沿用 WP16 其他 fixture。
/// generate/select 與 pairwise 都沒有子 claim，凍結不帶 child allowance cap。
fn install_freeze(connection: &Connection, claim: &ClaimFacts, rc_fixture: &str) {
    let mut freeze = MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: claim.claim.repo.to_string(),
        trial_branch: claim.claim.target_branch.to_string(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: "a".repeat(40),
        issue_registry_digest: Digest([1; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: thala_domain::intervention::counted_intervention_kinds(),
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
            per_harness: Vec::new(),
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
        },
        lane_caps: [(LaneKind::Coverage, 6)].into_iter().collect(),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec![rc_fixture.into()],
        follow_up_issue_authors: ["owner".into()].into_iter().collect(),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    };
    thala_testkit::m5_input::attach_basic_claim(&mut freeze);
    thala_testkit::m5_input::bind_seeded_claims(connection, &freeze);
    freeze.freeze_digest = freeze_digest(&freeze);
    write::install_measurement_freeze(connection, &freeze, 500).unwrap();
    // R105-F6：凍結期間 launch 授權要求近期的包絡觀測；本 fixture 不跑包絡 tick，補一列現在的觀測。
    write::record_fresh_envelope_observation_for_test(connection, crate::core_loop::unix_now())
        .unwrap();
}

fn tick(
    connection: &Connection,
    config: &DaemonConfig,
    fixture: &mut RepoFixture,
    tips: &mut TargetTipWatch,
) {
    super::m5_hold_checkpoint(connection, super::unix_now()).unwrap();
    run_tick(
        connection,
        config,
        "runtime",
        JobIsolation::UidSeparated,
        &mut fixture.cli,
        tips,
    )
    .unwrap();
}

fn load(connection: &Connection) -> ClaimFacts {
    facts::load_claim_facts(connection, &ClaimId::from(CLAIM)).unwrap()
}

fn rendered(connection: &Connection) -> Vec<String> {
    facts::load_derived_view(connection, &ClaimId::from(CLAIM))
        .unwrap()
        .map(|view| view.rendered.actions)
        .unwrap_or_default()
}

fn questions(connection: &Connection) -> Vec<Question> {
    facts::load_derived_view(connection, &ClaimId::from(CLAIM))
        .unwrap()
        .map(|view| view.questions)
        .unwrap_or_default()
}

/// 每個 tick 的進展指紋：job（含狀態）、candidate、evidence、decision、git 操作結果、ship、candidate ref、
/// 回答要求、queue 位置與結案。derived view 重寫不算進展。
fn progress(connection: &Connection) -> Digest {
    let facts = load(connection);
    let answers: i64 = connection
        .query_row(
            "SELECT count(*) FROM answer_requests WHERE claim_id = ?1",
            [CLAIM],
            |row| row.get(0),
        )
        .unwrap();
    Digest::of(&(
        facts
            .jobs
            .iter()
            .map(|job| format!("{}@{}:{:?}", job.r#ref.job, job.r#ref.attempt, job.state))
            .collect::<Vec<_>>(),
        facts
            .candidates
            .iter()
            .map(|candidate| (candidate.id.clone(), candidate.accepted.is_some()))
            .collect::<Vec<_>>(),
        facts
            .evidence
            .iter()
            .map(|evidence| evidence.id.clone())
            .collect::<Vec<_>>(),
        facts
            .decisions
            .iter()
            .map(|decision| decision.id.clone())
            .collect::<Vec<_>>(),
        facts
            .git_operations
            .iter()
            .map(|operation| (operation.id.clone(), operation.result.is_some()))
            .collect::<Vec<_>>(),
        facts
            .ship_candidates
            .iter()
            .map(|ship| ship.id.clone())
            .collect::<Vec<_>>(),
        facts
            .candidate_refs
            .iter()
            .map(|reference| reference.ref_name.clone())
            .collect::<Vec<_>>(),
        answers,
        (facts.merge_queue.position, facts.merge_queue.is_head),
        facts.claim.closure.is_some(),
    ))
}

fn ready_jobs(facts: &ClaimFacts) -> Vec<Job> {
    facts
        .jobs
        .iter()
        .filter(|job| job.current && matches!(job.state, JobState::Ready))
        .cloned()
        .collect()
}

/// 模擬 runtime 的 launch record：production `build_evidence` 只讀它的 `kind`。種類比照
/// `launch::gate_launch_kind`：local gate 模型的 job → plan 釘住的 gate；其餘 → Harness。
fn launch_record(facts: &ClaimFacts, job: &Job, envelope: &RuntimeEnvelope) -> LaunchRecord {
    let kind = if job.agent_model == AgentModel::local_gate() {
        let stage = thala_domain::next_step::stage_for_ready_job(facts, &job.stage)
            .expect("Ready gate job 有對應 stage");
        let gate = stage
            .outputs
            .iter()
            .find_map(|output| match output {
                StageOutput::Evidence { gate } => Some(gate),
                _ => None,
            })
            .expect("gate stage 有 evidence gate 輸出");
        let pin = facts
            .plan
            .as_ref()
            .and_then(|plan| plan.gate_pins.iter().find(|pin| &pin.gate == gate))
            .expect("gate stage 有 plan pin");
        let gate = facts
            .gates
            .iter()
            .find(|definition| definition.id == pin.gate && definition.revision == pin.revision)
            .expect("釘住的 gate 在 facts 內");
        LaunchKind::Gate {
            gate: gate.identity(),
            command: gate.how_to_execute.clone(),
            required_environment: gate.required_environment.clone(),
            runner: None,
        }
    } else {
        LaunchKind::Harness
    };
    LaunchRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        stage: job.stage.clone(),
        persona: job.persona,
        kind,
        agent_model: job.agent_model.clone(),
        shell: job.shell,
        shell_program: "bash".into(),
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        skill_list_digest: job.input.skill_list_digest,
        materialized_skills: Vec::new(),
        skill_mount: "skills".into(),
        runtime_instance_id: envelope.runtime_instance_id.clone(),
        nonce: envelope.nonce.clone(),
        isolation: JobIsolation::UidSeparated,
        worktree_path: None,
        job_home: "home".into(),
        argv: Vec::new(),
        env: BTreeMap::new(),
        uid_gid: None,
        timeout_secs: 60,
        launch_commit: None,
        worktrees_before: BTreeSet::new(),
        seed_digests: job.input.seed_inputs.clone(),
        checkout_baseline_digest: None,
        build_input: None,
    }
}

/// 模擬 runtime 與 fake harness：啟動 Core 派出的 Ready job，以給定輸出走 production 的 harvest 交易。
/// evidence 不由測試組：啟動後重讀 facts（同 production 收取時），交 production `harvest::build_evidence`
/// 依 launch 種類與 payload 組出；回傳收取時帶上的 evidence。
fn harvest(
    connection: &Connection,
    job: &Job,
    payload: serde_json::Value,
    candidate: Option<Candidate>,
) -> Option<Evidence> {
    assert!(write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 801,
        process_start_time: 802,
        process_group_id: 803,
        nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
    };
    write::launch_job(connection, &job.r#ref, &envelope, 12).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome: JobOutcome::Completed { payload },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let facts = load(connection);
    let evidence = crate::harvest::build_evidence(
        &facts,
        job,
        &launch_record(&facts, job, &envelope),
        &result,
    );
    let reserve = facts::load_ledger(connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
        .expect("job reservation");
    let spent = Units(1).min(reserve.amount);
    let record = write::HarvestRecord {
        quality: None,
        job: job.r#ref.clone(),
        result,
        isolation: JobIsolation::UidSeparated,
        candidate,
        evidence: evidence.clone(),
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("{}-{}-settle", job.r#ref.job, job.r#ref.attempt)),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: spent,
            job: Some(job.r#ref.clone()),
            settlement_key: Some(SettlementKey::new(format!(
                "{}:{}:terminal",
                job.r#ref.job, job.r#ref.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("{}-{}-release", job.r#ref.job, job.r#ref.attempt)),
            budget: reserve.budget.clone(),
            reservation: job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: Units(reserve.amount.0 - spent.0),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
    };
    let outcome = write::harvest_job_result_with_usage(connection, &record, None, 13).unwrap();
    assert!(
        matches!(outcome, write::HarvestOutcome::Collected(_)),
        "{outcome:?}"
    );
    evidence
}

/// fake harness 的 builder 產出：在 target tip 上提交一個檔案（Git candidate）。
fn git_candidate(fixture: &RepoFixture, facts: &ClaimFacts, job: &Job, file: &str) -> Candidate {
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    fixture
        .cli
        .run_with_timeout(
            ["checkout", "--detach", "-f", base.as_ref()],
            Duration::from_secs(10),
        )
        .unwrap();
    let head = fixture.commit_file(file, file.as_bytes(), file);
    fixture.branch(&format!("thala/{}", job.r#ref.job), &head);
    let identity = fixture
        .cli
        .candidate_identity_of(&job.claim, &head, &base)
        .unwrap();
    let accepted = AcceptanceRecord::new(
        Some(job.r#ref.clone()),
        None,
        Seq(0),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .unwrap();
    Candidate::new(
        job.claim.clone(),
        identity,
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(job.r#ref.clone()),
        },
        Some(accepted),
    )
}

/// selector reviewer 的 evidence：accepted、出自 `select` stage 的 job、subject 為 candidate、涵蓋 AC-1。
fn selection_evidence(facts: &ClaimFacts) -> Vec<Evidence> {
    facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && matches!(evidence.subject, EvidenceSubject::Candidate(_))
                && evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
                && facts
                    .jobs
                    .iter()
                    .any(|job| job.r#ref == evidence.origin && job.stage == StageId::from("select"))
        })
        .cloned()
        .collect()
}

fn selection_edges(connection: &Connection) -> Vec<(String, String)> {
    connection
        .prepare(
            "SELECT parent_candidate_id, child_candidate_id FROM candidate_edges
              WHERE kind = 'selection' ORDER BY 1",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn answer(connection: &Connection, question: Question, answer: AnswerRecord) {
    write::request_answer(
        connection,
        &AnswerRequest {
            claim: ClaimId::from(CLAIM),
            question,
            answer,
            origin: DecisionOrigin::MainAgentCli,
        },
    )
    .unwrap();
}

/// F-WF6（§11.2 第 9 點 (b)）：coverage lane 的 GenerateSelect 根 claim，3 個 generator candidate →
/// selector 產生 selection evidence → 主 agent 的 CandidateSelected decision → 被選中者走 ship 路徑到
/// done；未選中的 candidate ref 依引用規則保留。退化會紅：selection evidence 缺、未選中但被引用的 ref
/// 被回收、任一 tick 沒有進展或在 tick 上限內未到達結案。
#[test]
fn s9_generate_select_daemon_e2e() {
    let mut fixture = RepoFixture::init(false);
    let connection = open_in_memory().unwrap();
    let (claim, lane) = seed(&fixture, &connection);
    let config = m4_fixture_config(&fixture, &claim);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let mut tips = TargetTipWatch::default();
    assert_eq!(
        connection
            .query_row(
                "SELECT lane_id FROM claim_lanes WHERE claim_id = ?1",
                [CLAIM],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        lane
    );

    let mut log: Vec<(usize, Vec<String>)> = Vec::new();
    let mut generated = 0_usize;
    let mut recommended: Option<CandidateId> = None;
    let mut closed_at = None;
    for round in 1..=TICK_LIMIT {
        let before = progress(&connection);
        tick(&connection, &config, &mut fixture, &mut tips);
        let facts = load(&connection);
        log.push((round, rendered(&connection)));
        if facts.claim.closure.is_some() {
            closed_at = Some(round);
            break;
        }
        for job in ready_jobs(&facts) {
            let facts = load(&connection);
            match (job.persona, job.stage.as_ref()) {
                (Persona::Builder, "gen") => {
                    generated += 1;
                    let candidate = git_candidate(
                        &fixture,
                        &facts,
                        &job,
                        &format!("alternative-{generated}.md"),
                    );
                    let evidence = harvest(
                        &connection,
                        &job,
                        serde_json::json!({"status": "ok"}),
                        Some(candidate),
                    );
                    assert_eq!(evidence, None, "builder job 不產 evidence");
                }
                (Persona::Reviewer, "select") => {
                    // selector 只看 seed inputs（三個 candidate 的 BuildId），推薦其中一個。
                    let considered = facts
                        .candidates
                        .iter()
                        .filter(|candidate| candidate.accepted.is_some())
                        .collect::<Vec<_>>();
                    assert_eq!(
                        considered.len(),
                        3,
                        "selector 必須在 3 個 candidate 齊全後才派出"
                    );
                    for candidate in &considered {
                        assert_eq!(
                            job.input.seed_inputs.get(candidate.id.as_ref()),
                            Some(&BuildId::of_candidate(&candidate.identity).0),
                            "selector 的 seed inputs 必須列出每個 candidate"
                        );
                    }
                    // GS1 輸出契約：payload 頂層 `recommended` 是 seed inputs 內的 candidate id。
                    let pick = considered[1].id.clone();
                    let payload = serde_json::json!({"findings": [], "recommended": pick});
                    let evidence = harvest(&connection, &job, payload, None);
                    let selected = selection_evidence(&load(&connection));
                    assert!(
                        selected
                            .iter()
                            .any(|evidence| evidence.subject == EvidenceSubject::Candidate(pick.clone())),
                        "selection evidence 缺：selector job {}@{}（candidate_input={:?}、seed_inputs={} 個）\
                         收取後沒有以被推薦 candidate 為 subject、涵蓋 AC-1 的 accepted reviewer evidence；\
                         production `build_evidence` 回 {evidence:?}，store 內：{selected:?}",
                        job.r#ref.job,
                        job.r#ref.attempt,
                        job.input.candidate_input,
                        job.input.seed_inputs.len()
                    );
                    recommended = Some(pick);
                }
                _ => {
                    let payload = serde_json::json!({"status": "ok", "findings": []});
                    let evidence = harvest(&connection, &job, payload, None);
                    assert!(
                        evidence.is_some(),
                        "production `build_evidence` 組不出 {}（{}）的 evidence：{:?}",
                        job.r#ref.job,
                        job.stage,
                        job.input
                    );
                }
            }
        }
        for question in questions(&connection) {
            match &question {
                Question::SelectCandidate { .. } => {
                    let pick = recommended
                        .clone()
                        .expect("SelectCandidate 出現在 selector 之後");
                    answer(
                        &connection,
                        question,
                        AnswerRecord::Select { candidate: pick },
                    );
                }
                Question::FinalApproval(_) => answer(&connection, question, AnswerRecord::Approve),
                _ => {}
            }
        }
        assert_ne!(
            before,
            progress(&connection),
            "第 {round} 個 tick 沒有任何進展（流程卡住）：{:?}",
            log.last()
        );
    }
    let closed_at =
        closed_at.unwrap_or_else(|| panic!("在 {TICK_LIMIT} 個 tick 內未到達結案：{log:#?}"));

    let facts = load(&connection);
    let selected = recommended.expect("selector 必須推薦一個 candidate");
    // 三個 generator candidate，皆出自 gen stage 的 job、皆已接受。
    let generator_candidates = facts
        .candidates
        .iter()
        .filter(|candidate| {
            matches!(&candidate.lineage.origin, CandidateOrigin::JobOutput(origin)
                if facts.jobs.iter().any(|job| &job.r#ref == origin && job.stage == StageId::from("gen")))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        generator_candidates.len(),
        3,
        "{closed_at}: {:?}",
        facts.candidates
    );
    assert!(generator_candidates
        .iter()
        .all(|candidate| candidate.accepted.is_some()));
    let all: BTreeSet<CandidateId> = generator_candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect();
    // 每個 stage 的 job 只派所需次數：selection evidence 與 ship gate evidence 一次即被採信，Core 不得
    // 重派 selector 或 integration gate（無界重試會耗 budget；tick 上限之外的第二道防線）。
    let dispatched = |stage: &str| {
        facts
            .jobs
            .iter()
            .filter(|job| job.stage == StageId::from(stage))
            .count()
    };
    for (stage, expected) in [
        ("gen", 3),
        ("select", 1),
        ("unit-gate", 1),
        ("integration-gate", 1),
    ] {
        assert_eq!(
            dispatched(stage),
            expected,
            "{stage} 的 job 派出次數：{:?}",
            facts
                .jobs
                .iter()
                .map(|job| (job.stage.clone(), job.r#ref.attempt, job.state.clone()))
                .collect::<Vec<_>>()
        );
    }

    // selection evidence 與主 agent 的 decision（considered＝三個 candidate）；store 寫 selection edge。
    let evidence = selection_evidence(&facts);
    assert_eq!(evidence.len(), 1, "{evidence:?}");
    assert_eq!(
        evidence[0].subject,
        EvidenceSubject::Candidate(selected.clone())
    );
    let decision = facts
        .decisions
        .iter()
        .find_map(|decision| match &decision.kind {
            DecisionKind::CandidateSelected {
                selected: chosen,
                considered,
                spec_version,
                ..
            } => Some((
                decision.id.clone(),
                chosen.clone(),
                considered.clone(),
                *spec_version,
            )),
            _ => None,
        })
        .expect("CandidateSelected decision");
    assert_eq!(decision.1, selected);
    assert_eq!(decision.2, all);
    assert_eq!(decision.3, facts.spec.version);
    let origin: String = connection
        .query_row(
            "SELECT origin FROM decisions WHERE decision_id = ?1",
            [decision.0.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(origin, "main_agent_cli");
    let unselected: Vec<&CandidateId> = all.iter().filter(|id| **id != selected).collect();
    assert_eq!(
        selection_edges(&connection),
        unselected
            .iter()
            .map(|id| (id.to_string(), selected.to_string()))
            .collect::<Vec<_>>()
    );

    // 被選中者走 ship 路徑：done 綁的 ship 以 selected 為 source，FormShipCandidate／Merge 成功，
    // target 只含被選中 candidate 的變更。
    let Some(Closure::Done(done)) = &facts.claim.closure else {
        panic!("claim 必須以 done 結案：{:?}", facts.claim.closure);
    };
    let ship = facts
        .ship_candidates
        .iter()
        .find(|ship| ship.id == done.ship_candidate)
        .unwrap();
    assert_eq!(ship.source, selected);
    for kind in [GitOperationKind::FormShipCandidate, GitOperationKind::Merge] {
        assert!(
            facts
                .git_operations
                .iter()
                .any(|operation| operation.kind == kind
                    && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))),
            "{kind:?} 必須成功"
        );
    }
    let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    assert_eq!(tip, done.merge_commit);
    let tracked = String::from_utf8(
        fixture
            .cli
            .run_with_timeout(
                ["ls-tree", "-r", "--name-only", tip.as_ref()],
                Duration::from_secs(10),
            )
            .unwrap()
            .stdout,
    )
    .unwrap();
    let files = generator_candidates
        .iter()
        .map(|candidate| {
            let CandidateOrigin::JobOutput(origin) = &candidate.lineage.origin else {
                unreachable!()
            };
            let index = facts
                .jobs
                .iter()
                .filter(|job| job.stage == StageId::from("gen"))
                .position(|job| &job.r#ref == origin)
                .unwrap();
            (
                candidate.id.clone(),
                format!("alternative-{}.md", index + 1),
            )
        })
        .collect::<Vec<_>>();
    for (candidate, file) in &files {
        assert_eq!(
            tracked.lines().any(|line| line == file),
            *candidate == selected,
            "{file}：只有被選中 candidate 的變更進 target"
        );
    }

    // 未選中的 candidate ref 依引用規則保留（candidate_ref_required：已接受或被 evidence 引用者）：
    // 結案後三個 ref 都仍登記、未回收，且 Git ref 仍指向各自的 commit。
    for candidate in &generator_candidates {
        assert!(candidate_ref_required(
            candidate,
            &facts.evidence,
            &facts.children
        ));
        let reference = facts
            .candidate_refs
            .iter()
            .find(|reference| reference.candidate == candidate.id)
            .unwrap_or_else(|| {
                panic!(
                    "{} 沒有 candidate ref：{:?}",
                    candidate.id, facts.candidate_refs
                )
            });
        assert!(
            reference.recycled_by.is_none(),
            "{} 的 ref 被回收：{reference:?}",
            candidate.id
        );
        let CandidateIdentity::Git { .. } = &candidate.identity else {
            panic!("generate/select 樣本是 Git candidate");
        };
        let created = facts
            .git_operations
            .iter()
            .find(|operation| operation.id == reference.created_by)
            .unwrap();
        assert_eq!(created.kind, GitOperationKind::CreateCandidateRef);
        assert_eq!(
            fixture.cli.resolve_ref(&reference.ref_name).unwrap(),
            created.expected_source,
            "{} 的 Git ref 必須保留在 candidate 的 commit",
            reference.ref_name
        );
    }
}

/// 出貨的 `compare_tournament.json`（不改）：producers=gen（builder）、compare（reviewer）、RoundRobin。
fn shipped_compare_tournament() -> Workflow {
    let workflow: Workflow = serde_json::from_str(include_str!(
        "../../../thala-domain/tests/fixtures/workflow/compare_tournament.json"
    ))
    .unwrap();
    workflow.validate().unwrap();
    let identity = serde_json::to_value(workflow.identity()).unwrap();
    assert!(
        crate::cli::built_in_workflow_identities()
            .iter()
            .any(|known| identity.as_str() == Some(known.as_str())),
        "compare_tournament.json 必須是 CLI 鎖定 digest 的出貨版本"
    );
    workflow
}

/// coverage lane 的 CompareTournament 根 claim（同一 claim id，各測試各自一個 in-memory store）：spec 的 AC-1
/// 是 unit gate、AC-2 是 ship 上的 integration gate；pairwise 的 Preferred evidence 不參與 criterion 判定
/// （M2 §6.3 第 2 點），compare stage 不對應任何驗收標準。
///
/// 3 個 candidate 由 fixture 預置：Core 的 CompareTournament 段只在 current candidate 少於 2 個時派 gen
/// （`next_step.rs` 的 `candidates.len() < 2`，本包不改），不會自己產出第 3 個。每個 candidate 是 target tip
/// 上的真 commit，出自一個已收取的 gen job（同 harvest 收取後的 facts）。回傳 (facts, lane id,
/// candidate → 產生順序)。
fn seed_pairwise(
    fixture: &RepoFixture,
    connection: &Connection,
) -> (ClaimFacts, String, BTreeMap<CandidateId, usize>) {
    let mut claim = target_tip_claim(fixture);
    let workflow = shipped_compare_tournament();
    assert_eq!(
        workflow.params,
        KindParams::CompareTournament {
            comparisons: ComparisonSchedule::RoundRobin
        }
    );
    let gate = |id: &str, statement: &str, gate: &str| AcceptanceCriterion {
        id: AcceptanceCriterionId::from(id),
        statement: statement.into(),
        verification: VerificationKind::MachineGate {
            gate: GateId::from(gate),
        },
        gherkin: Vec::new(),
    };
    claim.spec.acceptance_criteria = vec![
        gate("AC-1", "unit gate passes", "unit"),
        gate("AC-2", "integration gate passes", "integration"),
    ];
    claim.claim.workflow = workflow.identity();
    let plan = claim.plan.as_mut().unwrap();
    plan.workflow = workflow.identity();
    let stage = |id: &str| {
        plan.stages
            .iter()
            .find(|stage| stage.id == StageId::from(id))
            .unwrap()
            .clone()
    };
    // stage 名稱對到 workflow 的 producer：gen（builder）與 compare（plan 第一個輸出 Review 的 reviewer
    // stage，即 comparison stage；輸入只有 spec，pair 經 seed inputs 交給它）。
    let mut generate = stage("build");
    generate.id = StageId::from("gen");
    let mut compare = stage("review");
    compare.id = StageId::from("compare");
    compare.inputs = vec![StageInput::Spec];
    plan.stages = vec![
        generate,
        compare,
        stage("unit-gate"),
        stage("integration-gate"),
    ];
    plan.acceptance_mapping = [("AC-1", "unit-gate"), ("AC-2", "integration-gate")]
        .into_iter()
        .map(|(criterion, stage)| {
            (
                AcceptanceCriterionId::from(criterion),
                AcceptanceProducer::Stage(StageId::from(stage)),
            )
        })
        .collect();
    let generate = plan.stages[0].clone();
    let skill_list_digest = plan.skill_list_digest;
    claim.workflow = workflow;
    let mut generation = BTreeMap::new();
    for index in 1..=3_u64 {
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(format!("gen-{index}")),
                attempt: 1,
            },
            claim: claim.claim.id.clone(),
            stage: generate.id.clone(),
            persona: Persona::Builder,
            agent_model: builder_model(),
            shell: Shell::Bash,
            stage_contract_digest: generate.contract_digest(),
            input: InputManifest {
                skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from(format!("reservation-gen-{index}")),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: true,
        };
        let file = format!("pairwise-{index}.md");
        let mut candidate = git_candidate(fixture, &claim, &job, &file);
        candidate.accepted.as_mut().unwrap().seq = Seq(claim.observed_seq.0 + index);
        claim
            .candidate_touched_paths
            .insert(candidate.id.clone(), BTreeSet::from([file]));
        generation.insert(candidate.id.clone(), index as usize);
        claim.candidates.push(candidate);
        claim.jobs.push(job);
    }
    claim.budgets.push(
        Budget::new(
            BudgetId::from("GS-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(claim.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let (facts, lane) = install_claim(connection, &claim, "F-WF9", "F-WF9 pairwise sample");
    (facts, lane, generation)
}

/// comparison job 的 seed（`left`／`right` → BuildId）所指的 candidate id。
fn seeded_pair(facts: &ClaimFacts, job: &Job) -> (CandidateId, CandidateId) {
    let side = |key: &str| {
        let build =
            job.input.seed_inputs.get(key).unwrap_or_else(|| {
                panic!("comparison job 的 seed inputs 缺 {key}：{:?}", job.input)
            });
        let matches = facts
            .candidates
            .iter()
            .filter(|candidate| BuildId::of_candidate(&candidate.identity).0 == *build)
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1, "seed {key} 必須對到唯一 candidate");
        matches[0].id.clone()
    };
    (side("left"), side("right"))
}

/// accepted、出自 compare stage 的 job、subject 為 CandidatePair、verdict 為 Preferred 的 reviewer evidence。
fn comparison_evidence(facts: &ClaimFacts) -> Vec<Evidence> {
    facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && matches!(evidence.subject, EvidenceSubject::CandidatePair { .. })
                && matches!(evidence.verdict, EvidenceVerdict::Preferred { .. })
                && facts.jobs.iter().any(|job| {
                    job.r#ref == evidence.origin && job.stage == StageId::from("compare")
                })
        })
        .cloned()
        .collect()
}

/// 測試自己的 oracle：只由 store 內的 pairwise evidence 推導 RoundRobin 勝出集合（M2 §6.4 第 3 點：
/// 每個 pair 取 accepted Preferred 的 winner，勝場最多者）。每個排程 pair 恰有一筆 evidence。
fn pairwise_winners(facts: &ClaimFacts) -> (usize, BTreeSet<CandidateId>) {
    let mut ids = facts
        .candidates
        .iter()
        .filter(|candidate| {
            candidate.accepted.is_some() && candidate.spec_version == facts.spec.version
        })
        .map(|candidate| candidate.id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    let evidence = comparison_evidence(facts);
    let mut pairs = 0;
    let mut wins = BTreeMap::<CandidateId, usize>::new();
    for (index, left) in ids.iter().enumerate() {
        for right in &ids[index + 1..] {
            pairs += 1;
            let subject = EvidenceSubject::CandidatePair {
                left: left.clone(),
                right: right.clone(),
            };
            let verdicts = evidence
                .iter()
                .filter(|evidence| evidence.subject == subject)
                .map(|evidence| &evidence.verdict)
                .collect::<Vec<_>>();
            let [EvidenceVerdict::Preferred { winner }] = verdicts.as_slice() else {
                panic!("pair ({left}, {right}) 必須恰有一筆 Preferred evidence：{verdicts:?}");
            };
            *wins.entry(winner.clone()).or_default() += 1;
        }
    }
    let max = wins.values().copied().max().unwrap_or_default();
    (
        pairs,
        wins.into_iter()
            .filter_map(|(candidate, count)| (count == max).then_some(candidate))
            .collect(),
    )
}

/// production Core 推導出的 SelectCandidate 問題的 considered（沒有則 None）。
fn derived_selection(derivation: &Derivation) -> Option<BTreeSet<CandidateId>> {
    let Derivation::Continue(step) = derivation else {
        return None;
    };
    step.actions().iter().find_map(|action| match action {
        NextAction::AskMainAgent(Question::SelectCandidate { considered }) => {
            Some(considered.clone())
        }
        _ => None,
    })
}

/// F-WF9（§11.2 第 9 點 (c)）：coverage lane 的 CompareTournament 根 claim，用出貨的
/// `compare_tournament.json`：3 個 candidate → RoundRobin 每個 pair 派一次 comparison job → production
/// harvest 依 GS1 `preferred` 組出 CandidatePair／Preferred evidence → Core 由 evidence 推導勝出集合問
/// SelectCandidate → 被選中者走 ship 路徑到 done。round 只作 projection：store 沒有 round 專用列，勝出集合
/// 由 evidence 重推得同值，同 facts 重推兩次結果相等。退化會紅：勝出集合與 evidence 推導不符、任一 tick
/// 沒有進展或在 tick 上限內未結案、出現可變 round 紀錄。
#[test]
fn s9_pairwise_compare_daemon_e2e() {
    let mut fixture = RepoFixture::init(false);
    let connection = open_in_memory().unwrap();
    let (claim, lane, generation) = seed_pairwise(&fixture, &connection);
    let config = m4_fixture_config(&fixture, &claim);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let mut tips = TargetTipWatch::default();
    assert_eq!(
        connection
            .query_row(
                "SELECT lane_id FROM claim_lanes WHERE claim_id = ?1",
                [CLAIM],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        lane
    );

    // fake reviewer 的偏好：第 2 個 candidate > 第 3 個 > 第 1 個（勝出者不是產生順序的首尾）。
    let strength = |generation: usize| [0, 1, 3, 2][generation];
    let mut log: Vec<(usize, Vec<String>)> = Vec::new();
    let mut compared = Vec::<(CandidateId, CandidateId)>::new();
    let mut asked: Option<BTreeSet<CandidateId>> = None;
    let mut closed_at = None;
    for round in 1..=TICK_LIMIT {
        let before = progress(&connection);
        tick(&connection, &config, &mut fixture, &mut tips);
        let facts = load(&connection);
        log.push((round, rendered(&connection)));
        if facts.claim.closure.is_some() {
            closed_at = Some(round);
            break;
        }
        for job in ready_jobs(&facts) {
            let facts = load(&connection);
            match (job.persona, job.stage.as_ref()) {
                (Persona::Builder, _) => {
                    panic!("已有 3 個 current candidate，Core 不得再派 builder：{job:?}")
                }
                (Persona::Reviewer, "compare") => {
                    // comparison job 只看 seed inputs 的 left／right，交出 GS1 的 `preferred`。
                    assert_eq!(job.input.candidate_input, None);
                    let (left, right) = seeded_pair(&facts, &job);
                    assert!(
                        left < right,
                        "seed pair 依 candidate id 排序：{left} {right}"
                    );
                    assert!(
                        !compared.contains(&(left.clone(), right.clone())),
                        "pair ({left}, {right}) 已有 Preferred evidence，Core 不得重派"
                    );
                    let preferred = if strength(generation[&left]) > strength(generation[&right]) {
                        left.clone()
                    } else {
                        right.clone()
                    };
                    let payload = serde_json::json!({"findings": [], "preferred": preferred});
                    let evidence = harvest(&connection, &job, payload, None).unwrap_or_else(|| {
                        panic!(
                            "production `build_evidence` 組不出 comparison job {}@{} 的 evidence：{:?}",
                            job.r#ref.job, job.r#ref.attempt, job.input
                        )
                    });
                    assert_eq!(
                        evidence.subject,
                        EvidenceSubject::CandidatePair {
                            left: left.clone(),
                            right: right.clone()
                        }
                    );
                    assert_eq!(
                        evidence.verdict,
                        EvidenceVerdict::Preferred { winner: preferred }
                    );
                    compared.push((left, right));
                }
                _ => {
                    let payload = serde_json::json!({"status": "ok", "findings": []});
                    let evidence = harvest(&connection, &job, payload, None);
                    assert!(
                        evidence.is_some(),
                        "production `build_evidence` 組不出 {}（{}）的 evidence：{:?}",
                        job.r#ref.job,
                        job.stage,
                        job.input
                    );
                }
            }
        }
        for question in questions(&connection) {
            match &question {
                // 回答在下一個 tick 才由 Core 套用；套用前 derived view 仍列著同一問題，只答一次。
                Question::SelectCandidate { considered } if asked.is_none() => {
                    // 勝出集合只由 evidence 推導：與測試 oracle、與 projection 的進度一致，且同 facts
                    // 重推兩次（含重新載入、evidence 順序反轉）結果相等。
                    let facts = load(&connection);
                    let (pairs, winners) = pairwise_winners(&facts);
                    assert_eq!(
                        considered, &winners,
                        "SelectCandidate 的勝出集合必須等於由 pairwise evidence 推導者"
                    );
                    assert_eq!(
                        workflow_progress(&facts.workflow, &facts),
                        WorkflowProgress::Comparisons {
                            done: pairs,
                            required: pairs
                        }
                    );
                    let first = super::derive_core_step(&facts, &mut fixture.cli, &[]);
                    let second = super::derive_core_step(&load(&connection), &mut fixture.cli, &[]);
                    assert_eq!(first, second, "同 facts 重推兩次結果必須相等");
                    let mut reordered = facts.clone();
                    reordered.evidence.reverse();
                    assert_eq!(
                        derived_selection(&super::derive_core_step(
                            &reordered,
                            &mut fixture.cli,
                            &[]
                        )),
                        Some(winners.clone()),
                        "勝出集合不得依 evidence 的排列順序改變"
                    );
                    assert_eq!(derived_selection(&first), Some(winners.clone()));
                    let pick = winners.first().unwrap().clone();
                    asked = Some(winners);
                    answer(
                        &connection,
                        question,
                        AnswerRecord::Select { candidate: pick },
                    );
                }
                Question::FinalApproval(_) => answer(&connection, question, AnswerRecord::Approve),
                _ => {}
            }
        }
        assert_ne!(
            before,
            progress(&connection),
            "第 {round} 個 tick 沒有任何進展（流程卡住）：{:?}",
            log.last()
        );
    }
    let closed_at =
        closed_at.unwrap_or_else(|| panic!("在 {TICK_LIMIT} 個 tick 內未到達結案：{log:#?}"));

    let facts = load(&connection);
    // 3 個 candidate，每個 pair（RoundRobin：3 個）恰比較一次。
    let candidates = facts
        .candidates
        .iter()
        .filter(|candidate| candidate.accepted.is_some())
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(candidates.len(), 3, "{closed_at}: {:?}", facts.candidates);
    let (pairs, winners) = pairwise_winners(&facts);
    assert_eq!(pairs, 3);
    assert_eq!(compared.len(), pairs, "{compared:?}");
    let comparisons = comparison_evidence(&facts);
    assert_eq!(comparisons.len(), pairs, "{comparisons:?}");
    // fake reviewer 的偏好下第 2 個 candidate 兩勝：勝出集合恰為它。
    let strongest = generation
        .iter()
        .find(|(_, index)| **index == 2)
        .map(|(candidate, _)| candidate.clone())
        .expect("第 2 個 candidate");
    assert_eq!(winners, BTreeSet::from([strongest.clone()]));
    assert_eq!(
        asked.as_ref(),
        Some(&winners),
        "SelectCandidate 必須問且只問勝出集合"
    );
    let dispatched = |stage: &str| {
        facts
            .jobs
            .iter()
            .filter(|job| job.stage == StageId::from(stage))
            .count()
    };
    for (stage, expected) in [
        ("gen", 3),
        ("compare", pairs),
        ("unit-gate", 1),
        ("integration-gate", 1),
    ] {
        assert_eq!(
            dispatched(stage),
            expected,
            "{stage} 的 job 派出次數：{:?}",
            facts
                .jobs
                .iter()
                .map(|job| (job.stage.clone(), job.r#ref.attempt, job.state.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 主 agent 的 CandidateSelected decision：considered＝勝出集合，引用的 evidence 只來自 pairwise evidence。
    let (selected, considered, selection_evidence) = facts
        .decisions
        .iter()
        .find_map(|decision| match &decision.kind {
            DecisionKind::CandidateSelected {
                selected,
                considered,
                selection_evidence,
                spec_version,
            } if *spec_version == facts.spec.version => Some((
                selected.clone(),
                considered.clone(),
                selection_evidence.clone(),
            )),
            _ => None,
        })
        .expect("CandidateSelected decision");
    assert_eq!(selected, strongest);
    assert_eq!(considered, winners);
    let comparison_ids = comparisons
        .iter()
        .map(|evidence| evidence.id.clone())
        .collect::<BTreeSet<_>>();
    assert!(selection_evidence.is_subset(&comparison_ids));

    // round 只作 projection：沒有 tournament／round 專用的表，也沒有 round 範圍的 budget；結案後由 evidence
    // 重推的勝出集合仍等於 decision 的 considered。
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'view')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for name in &tables {
        let name = name.to_ascii_lowercase();
        assert!(
            !["round", "tournament", "standing", "bracket", "comparison"]
                .iter()
                .any(|word| name.contains(word)),
            "store 不得有 round 專用的表：{name}"
        );
    }
    let round_budgets: i64 = connection
        .query_row(
            "SELECT count(*) FROM budgets WHERE scope = 'round'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(round_budgets, 0);
    assert_eq!(
        workflow_progress(&facts.workflow, &facts),
        WorkflowProgress::Comparisons {
            done: pairs,
            required: pairs
        }
    );

    // 被選中者走 ship 路徑：done 綁的 ship 以 selected 為 source，FormShipCandidate／Merge 成功，target 只含
    // 被選中 candidate 的變更。
    let Some(Closure::Done(done)) = &facts.claim.closure else {
        panic!("claim 必須以 done 結案：{:?}", facts.claim.closure);
    };
    let ship = facts
        .ship_candidates
        .iter()
        .find(|ship| ship.id == done.ship_candidate)
        .unwrap();
    assert_eq!(ship.source, selected);
    for kind in [GitOperationKind::FormShipCandidate, GitOperationKind::Merge] {
        assert!(
            facts
                .git_operations
                .iter()
                .any(|operation| operation.kind == kind
                    && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))),
            "{kind:?} 必須成功"
        );
    }
    let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    assert_eq!(tip, done.merge_commit);
    let tracked = String::from_utf8(
        fixture
            .cli
            .run_with_timeout(
                ["ls-tree", "-r", "--name-only", tip.as_ref()],
                Duration::from_secs(10),
            )
            .unwrap()
            .stdout,
    )
    .unwrap();
    for (candidate, index) in &generation {
        assert_eq!(
            tracked
                .lines()
                .any(|line| line == format!("pairwise-{index}.md")),
            *candidate == selected,
            "pairwise-{index}.md：只有被選中 candidate 的變更進 target"
        );
    }
}

// F-WF5 專用遷移版：隔離舊 r12 helper 的 seed、API 綁定與常數，避免影響 F-WF6/F-WF9。
mod wf5_r12_migration {
    use super::*;
    use thala_domain::authorization::IndependenceRequirement;
    use thala_domain::budget::{balance, BudgetOwner, BudgetScope, SettlementKey};
    use thala_domain::child_claim::{
        authorization_within, ChildClaimAllowanceRecord, ChildClaimRefusalReason,
    };
    use thala_domain::ids::{ChildName, GateRevision, PlanId};
    use thala_domain::measurement::{
        freeze_digest, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
        SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
    };
    use thala_domain::plan::{AcceptanceProducer, GatePin, Plan};
    use thala_domain::snapshot::{Snapshot, SnapshotBody};
    use thala_domain::trial::TrialEnvelopeRecord;
    use thala_domain::workflow::{
        ArtifactEvidenceBinding, BindingSource, ChildClaimDeclaration, FanIn, FanInSet, KindParams,
        ProducerInput, ProducerOutput, ProducerRole, WorkflowKind,
    };
    use thala_store::connection::Connection;

    const WF5_PARENT: &str = "P";
    const WF5_PRODUCERS: [&str; 2] = ["p1", "p2"];

    fn wf5_child_workflow() -> Workflow {
        Workflow {
            kind: WorkflowKind::CrossValidation,
            version: 1,
            producers: vec![ProducerRole {
                name: "build".into(),
                persona: Persona::Builder,
                input: ProducerInput::Spec,
                output: ProducerOutput::Candidate,
            }],
            children: Vec::new(),
            fan_in: FanIn::AllOf {
                of: [FanInSet::Producers].into_iter().collect(),
            },
            params: KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            bindings: vec![ArtifactEvidenceBinding {
                from: BindingSource::Producer("build".into()),
                satisfies: vec![AcceptanceCriterionId::from("AC-1")],
            }],
        }
    }

    fn wf5_seed(fixture: &RepoFixture, connection: &Connection) -> (ClaimFacts, String) {
        use thala_domain::projection::{SubmitPlacementRecord, SubmitRecord};
        let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        let (mut parent, mut gate_records) =
            ClaimFactsBuilder::new(WF5_PARENT).build_with_gate_records();
        parent
            .gate_sources
            .values_mut()
            .for_each(|source| *source = tip.clone());
        parent.merge_queue.position = None;
        parent.merge_queue.is_head = false;
        parent.merge_queue.current_tip = tip.clone();
        for snapshot in parent.snapshots.values_mut() {
            if let SnapshotBody::GitTargetTip(target) = &snapshot.body {
                let mut target = target.clone();
                target.commit = tip.clone();
                *snapshot = Snapshot::new(
                    snapshot.kind,
                    snapshot.observed_seq,
                    SnapshotBody::GitTargetTip(target),
                )
                .unwrap();
            }
        }

        let child = wf5_child_workflow();
        child.validate().unwrap();
        write::insert_workflow(connection, &child).unwrap();
        let mut template = serde_json::to_value(&parent.spec).unwrap();
        template["id"] = "{parent_claim}+{child_name}".into();
        template["goal"] = "research {child_name} for {parent_claim}".into();
        template["acceptance_criteria"] = serde_json::json!([{
            "id": "AC-1",
            "statement": "{child_name} research passes the unit gate",
            "verification": {"machine_gate": {"gate": "unit"}},
            "gherkin": []
        }]);
        let template = serde_json::to_string(&template).unwrap();
        for name in WF5_PRODUCERS {
            parent.spec.acceptance_criteria.push(AcceptanceCriterion {
                id: AcceptanceCriterionId::from(format!("AC-{name}")),
                statement: format!("{name} output integrated"),
                verification: VerificationKind::MachineGate {
                    gate: GateId::from("unit"),
                },
                gherkin: Vec::new(),
            });
        }
        let workflow = Workflow {
            kind: WorkflowKind::MultiProducerIntegrate,
            version: 1,
            producers: vec![
                ProducerRole {
                    name: "build".into(),
                    persona: Persona::Builder,
                    input: ProducerInput::AllChildren,
                    output: ProducerOutput::Candidate,
                },
                ProducerRole {
                    name: "review".into(),
                    persona: Persona::Reviewer,
                    input: ProducerInput::CandidateOf("build".into()),
                    output: ProducerOutput::Review,
                },
            ],
            children: WF5_PRODUCERS
                .into_iter()
                .map(|name| ChildClaimDeclaration {
                    name: ChildName::from(name),
                    workflow: child.identity(),
                    spec_template: template.clone(),
                })
                .collect(),
            fan_in: FanIn::AllOf {
                of: [FanInSet::Children, FanInSet::Producers]
                    .into_iter()
                    .collect(),
            },
            params: KindParams::MultiProducerIntegrate {
                integrator: "build".into(),
            },
            bindings: WF5_PRODUCERS
                .into_iter()
                .map(|name| ArtifactEvidenceBinding {
                    from: BindingSource::Child(ChildName::from(name)),
                    satisfies: vec![AcceptanceCriterionId::from(format!("AC-{name}"))],
                })
                .chain([ArtifactEvidenceBinding {
                    from: BindingSource::Producer("review".into()),
                    satisfies: vec![AcceptanceCriterionId::from("AC-2")],
                }])
                .collect(),
        };
        workflow.validate().unwrap();
        parent.workflow = workflow;
        parent.claim.workflow = parent.workflow.identity();
        let plan = parent.plan.as_mut().unwrap();
        plan.workflow = parent.workflow.identity();
        let build = plan
            .stages
            .iter_mut()
            .find(|stage| stage.id == StageId::from("build"))
            .unwrap();
        build.inputs = WF5_PRODUCERS
            .into_iter()
            .map(|name| StageInput::ChildOutput(ChildName::from(name)))
            .collect();
        for name in WF5_PRODUCERS {
            plan.acceptance_mapping.insert(
                AcceptanceCriterionId::from(format!("AC-{name}")),
                AcceptanceProducer::ChildClaim(ChildName::from(name)),
            );
        }
        parent.authorization.max_concurrent_jobs_global = 8;
        parent.authorization.max_concurrent_jobs_per_subscription = 8;
        parent
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        parent.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
            allowed_children: WF5_PRODUCERS.into_iter().map(ChildName::from).collect(),
            budget_units_per_child: Units(30),
            total_budget_units: Units(90),
            max_children: 4,
        });
        parent.budgets.push(
            Budget::new(
                BudgetId::from("WF5-parent-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(parent.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );

        let freeze = wf5_install_freeze(connection, &parent);
        parent.authorization.measurement_freeze = Some(freeze.freeze_digest);
        let lane = write::open_measurement_lane(
            connection,
            LaneKind::Coverage,
            "F-WF5 research multi-producer sample",
            None,
            "fixture-owner-signoff",
            600,
        )
        .unwrap();
        let record = SubmitRecord {
            claim: parent.claim.id.clone(),
            issue: parent.claim.issue.clone(),
            repo: parent.claim.repo.to_string(),
            target_branch: parent.claim.target_branch.to_string(),
            spec: parent.spec.clone(),
            authorization: parent.authorization.clone(),
            budget: parent.budgets[0].clone(),
            workflow: parent.workflow.kind,
        };
        let submitted = write::submit_claim_m5(
            connection,
            &record,
            &parent.workflow,
            &SubmitPlacementRecord {
                lane: Some(lane.lane_id.clone()),
                spec_inputs: Vec::new(),
            },
            &[],
            1_000,
        )
        .unwrap();
        assert_eq!(submitted, parent.claim.id);

        for snapshot in parent.snapshots.values() {
            write::insert_snapshot_without_sequence_advance(connection, snapshot).unwrap();
        }
        for record in &mut gate_records {
            record.source_commit = tip.clone();
            write::insert_gate(connection, record).unwrap();
        }
        write::insert_plan(connection, parent.plan.as_ref().unwrap()).unwrap();
        (
            facts::load_claim_facts(connection, &parent.claim.id).unwrap(),
            lane.lane_id,
        )
    }

    fn wf5_producers() -> [&'static str; 2] {
        ["p1", "p2"]
    }

    fn wf5_child_id(parent: &ClaimId, name: &str) -> ClaimId {
        thala_domain::child_claim::child_claim_id(parent, &ChildName::from(name)).unwrap()
    }

    fn wf5_install_freeze(connection: &Connection, parent: &ClaimFacts) -> MeasurementFreezeRecord {
        let mut freeze = MeasurementFreezeRecord {
            measurement_input: None,
            freeze_digest: Digest([0; 32]),
            schema_version: 1,
            source_repo: "owner/repo".into(),
            rc_build_id: BuildId(Digest([9; 32])),
            target_repo: parent.claim.repo.to_string(),
            trial_branch: parent.claim.target_branch.to_string(),
            inject_branch: "m5-inject".into(),
            evidence_branch: "m5-evidence".into(),
            base_commit: parent.merge_queue.current_tip.to_string(),
            issue_registry_digest: Digest([1; 32]),
            taxonomy_revision: TAXONOMY_REVISION.into(),
            counted_kinds: thala_domain::intervention::counted_intervention_kinds(),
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
                per_harness: Vec::new(),
                per_claim_job_max: 24,
                warn_basis_points: 8_000,
                suspend_basis_points: 10_000,
                max_consecutive_429: 6,
                cooldown_secs: 300,
                throttle_suspend_secs: 7_200,
            },
            lane_caps: [(LaneKind::Coverage, 6)].into_iter().collect(),
            skip_cap: 1,
            break_glass_readiness_threshold: 2,
            rc_subset_fixtures: vec!["F-WF5".into()],
            follow_up_issue_authors: ["owner".into()].into_iter().collect(),
            follow_up_check_max_age_secs: 86_400,
            break_glass_event_gap_secs: 1_800,
            child_allowance_cap: parent.authorization.child_claim_allowance.clone(),
            judgment_outbound_revision: "m5-outbound-1".into(),
        };
        thala_testkit::m5_input::attach_basic_claim(&mut freeze);
        thala_testkit::m5_input::bind_seeded_claims(connection, &freeze);
        freeze.freeze_digest = freeze_digest(&freeze);
        write::install_measurement_freeze(connection, &freeze, 500).unwrap();
        // R105-F6：凍結期間 launch 授權要求近期的包絡觀測；補一列現在的觀測。
        write::record_fresh_envelope_observation_for_test(connection, crate::core_loop::unix_now())
            .unwrap();
        freeze
    }

    fn wf5_ready(connection: &Connection, claim: &ClaimId, stage: &str) -> Job {
        facts::load_claim_facts(connection, claim)
            .unwrap()
            .jobs
            .into_iter()
            .find(|job| {
                job.current && job.stage.as_ref() == stage && matches!(job.state, JobState::Ready)
            })
            .unwrap_or_else(|| {
                panic!(
                    "{claim} 沒有 Ready 的 {stage} job：{:?}",
                    facts::load_derived_view(connection, claim)
                        .unwrap()
                        .map(|view| view.rendered.actions)
                )
            })
    }

    fn wf5_harvest(
        connection: &Connection,
        job: &Job,
        payload: serde_json::Value,
        candidate: Option<Candidate>,
    ) {
        assert!(write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated).unwrap());
        let facts = facts::load_claim_facts(connection, &job.claim).unwrap();
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 801,
            process_start_time: 802,
            process_group_id: 803,
            nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
        };
        let launch = launch_record(&facts, job, &envelope);
        write::launch_job(connection, &job.r#ref, &envelope, 12).unwrap();
        let reserve = facts::load_ledger(connection, &job.claim)
            .unwrap()
            .into_iter()
            .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
            .expect("job reservation");
        let spent = Units(1).min(reserve.amount);
        let result = JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed { payload },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(0),
        };
        let evidence = crate::harvest::build_evidence(&facts, job, &launch, &result);
        let record = write::HarvestRecord {
            quality: None,
            job: job.r#ref.clone(),
            result,
            isolation: JobIsolation::UidSeparated,
            candidate,
            evidence,
            settle: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{}-{}-settle", job.r#ref.job, job.r#ref.attempt)),
                budget: reserve.budget.clone(),
                reservation: job.reservation.clone(),
                kind: LedgerKind::Settle,
                amount: spent,
                job: Some(job.r#ref.clone()),
                settlement_key: Some(SettlementKey::new(format!(
                    "{}:{}:terminal",
                    job.r#ref.job, job.r#ref.attempt
                ))),
                seq: Seq(0),
            }),
            release: Some(LedgerEntry {
                id: LedgerEntryId::from(format!("{}-{}-release", job.r#ref.job, job.r#ref.attempt)),
                budget: reserve.budget.clone(),
                reservation: job.reservation.clone(),
                kind: LedgerKind::Release,
                amount: Units(reserve.amount.0 - spent.0),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            }),
            quota: None,
        };
        let outcome = write::harvest_job_result_with_usage(connection, &record, None, 13)
            .unwrap_or_else(|error| {
                panic!(
                    "harvest {}@{} stage={} candidate={:?}: {error}",
                    job.r#ref.job, job.r#ref.attempt, job.stage, record.candidate
                )
            });
        assert!(
            matches!(outcome, write::HarvestOutcome::Collected(_)),
            "{outcome:?}"
        );
    }

    fn wf5_child_plan(child: &ClaimFacts, parent: &ClaimFacts) -> Plan {
        let template = parent.plan.as_ref().unwrap();
        let stage = |id: &str| {
            template
                .stages
                .iter()
                .find(|stage| stage.id == StageId::from(id))
                .unwrap()
                .clone()
        };
        let mut build = stage("build");
        build.inputs = vec![StageInput::Spec];
        Plan {
            id: PlanId::from(format!("plan-{}", child.claim.id)),
            claim: child.claim.id.clone(),
            revision: 1,
            spec_version: child.spec.version,
            workflow: child.workflow.identity(),
            stages: vec![build, stage("unit-gate")],
            gate_pins: vec![GatePin {
                gate: GateId::from("unit"),
                revision: GateRevision(1),
            }],
            acceptance_mapping: [(
                AcceptanceCriterionId::from("AC-1"),
                AcceptanceProducer::Stage(StageId::from("unit-gate")),
            )]
            .into_iter()
            .collect(),
            merge_strategy: template.merge_strategy,
            required_closing_operations: [GitOperationKind::CreateCandidateRef]
                .into_iter()
                .collect(),
            tasks: Vec::new(),
            planning_risk: template.planning_risk.clone(),
            skill_list_digest: template.skill_list_digest,
        }
    }

    fn wf5_git_candidate(
        connection: &Connection,
        fixture: &RepoFixture,
        job: &Job,
        file: &str,
    ) -> Candidate {
        let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        fixture
            .cli
            .run_with_timeout(
                ["checkout", "--detach", "-f", base.as_ref()],
                Duration::from_secs(10),
            )
            .unwrap();
        let head = fixture.commit_file(file, file.as_bytes(), file);
        fixture.branch(&format!("thala/{}", job.r#ref.job), &head);
        let identity = fixture
            .cli
            .candidate_identity_of(&job.claim, &head, &base)
            .unwrap();
        let accepted = AcceptanceRecord::new(
            Some(job.r#ref.clone()),
            None,
            Seq(0),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap();
        let spec_version = facts::load_claim_facts(connection, &job.claim)
            .unwrap()
            .spec
            .version;
        Candidate::new(
            job.claim.clone(),
            identity,
            spec_version,
            Lineage {
                parent: None,
                origin: CandidateOrigin::JobOutput(job.r#ref.clone()),
            },
            Some(accepted),
        )
    }

    fn wf5_integrator_candidate(
        connection: &Connection,
        fixture: &RepoFixture,
        job: &Job,
    ) -> Candidate {
        assert!(job.input.candidate_input.is_none());
        let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        fixture
            .cli
            .run_with_timeout(
                ["checkout", "--detach", "-f", base.as_ref()],
                Duration::from_secs(10),
            )
            .unwrap();
        for (name, candidate_id) in &job.input.child_inputs {
            let child = wf5_child_id(&job.claim, name.as_ref());
            let child_facts = facts::load_claim_facts(connection, &child).unwrap();
            let reference = child_facts
                .candidate_refs
                .iter()
                .find(|reference| &reference.candidate == candidate_id)
                .unwrap_or_else(|| panic!("{child}/{candidate_id} 沒有 live candidate ref"));
            let commit = fixture
                .cli
                .resolve_ref(&reference.ref_name)
                .unwrap()
                .unwrap_or_else(|| panic!("{child}/{candidate_id} 的 ref 不存在"));
            fixture
                .cli
                .run_with_timeout(
                    ["merge", "--no-ff", "--no-edit", commit.as_ref()],
                    Duration::from_secs(10),
                )
                .unwrap();
        }
        let head = thala_domain::ids::CommitId::from(
            String::from_utf8(
                fixture
                    .cli
                    .run_with_timeout(["rev-parse", "HEAD"], Duration::from_secs(10))
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim()
            .to_owned(),
        );
        fixture.branch(&format!("thala/{}", job.r#ref.job), &head);
        let identity = fixture
            .cli
            .candidate_identity_of(&job.claim, &head, &base)
            .unwrap();
        let accepted = AcceptanceRecord::new(
            Some(job.r#ref.clone()),
            None,
            Seq(0),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap();
        let spec_version = facts::load_claim_facts(connection, &job.claim)
            .unwrap()
            .spec
            .version;
        Candidate::new(
            job.claim.clone(),
            identity,
            spec_version,
            Lineage {
                parent: None,
                origin: CandidateOrigin::JobOutput(job.r#ref.clone()),
            },
            Some(accepted),
        )
    }

    fn wf5_child_rows(connection: &Connection) -> Vec<(String, String)> {
        connection
        .prepare(
            "SELECT claim_id, child_name FROM claims WHERE parent_claim_id = ?1 ORDER BY claim_id",
        )
        .unwrap()
        .query_map([WF5_PARENT], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    fn wf5_authorization_rows(connection: &Connection, child: &ClaimId) -> (i64, u32, String) {
        connection
            .query_row(
                "SELECT count(*), max(version), (SELECT content_digest FROM authorization WHERE claim_id = ?1 ORDER BY version DESC LIMIT 1) FROM authorization WHERE claim_id = ?1",
                [child.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }

    fn wf5_spawn_decisions(connection: &Connection) -> Vec<(String, String)> {
        connection
        .prepare(
            "SELECT json_extract(content_json, '$.child_claim_authorized.child'), origin FROM decisions
              WHERE claim_id = ?1 AND kind = 'child_claim_authorized' ORDER BY 1",
        )
        .unwrap()
        .query_map([WF5_PARENT], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    fn wf5_hold_rows(connection: &Connection) -> Vec<(String, String, u64)> {
        connection
        .prepare(
            "SELECT child_claim_id, kind, amount FROM budget_holds ORDER BY child_claim_id, seq",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    fn wf5_lane_of(connection: &Connection, claim: &ClaimId) -> Option<String> {
        connection
            .query_row(
                "SELECT lane_id FROM claim_lanes WHERE claim_id = ?1",
                [claim.as_ref()],
                |row| row.get(0),
            )
            .ok()
    }

    fn wf5_questions(connection: &Connection, claim: &ClaimId) -> Vec<Question> {
        facts::load_derived_view(connection, claim)
            .unwrap()
            .map(|view| view.questions)
            .unwrap_or_default()
    }

    fn wf5_assert_child_waiting(connection: &Connection, parent: &ClaimId, child: &ClaimId) {
        let child_facts = facts::load_claim_facts(connection, child).unwrap();
        assert!(child_facts.claim.closure.is_none(), "{child} 已結案");
        assert!(
            thala_domain::child_claim::child_output_ready(&child_facts).is_some(),
            "{child} 必須有可交父整合的 candidate: refs={:?}, operations={:?}, evidence={:?}, plan={:?}",
            child_facts.candidate_refs,
            child_facts.git_operations,
            child_facts.evidence,
            child_facts.plan.as_ref().map(|plan| &plan.required_closing_operations)
        );
        let step = match thala_domain::next_step::derive_next_step(
            &child_facts,
            &thala_testkit::builders::facts_git_for_test(&child_facts),
            &thala_domain::ports::DeterministicFallback,
        ) {
            Derivation::Continue(step) => step,
            Derivation::Close(closure) => panic!("{child} 不得自行結案：{closure:?}"),
        };
        assert_eq!(
            step.actions(),
            [NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::ParentIntegration(parent.clone())
            )]
        );
        assert!(child_facts.merge_queue.position.is_none());
        assert!(!child_facts.git_operations.iter().any(|operation| matches!(
            operation.kind,
            GitOperationKind::FormShipCandidate | GitOperationKind::Merge
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::RejectOrAdjustAuthorization(_))
        )));
        assert!(!wf5_questions(connection, child)
            .iter()
            .any(|question| matches!(question, Question::RejectOrAdjustAuthorization(_))));
    }

    fn wf5_prepare_integrator(
        fixture: &mut RepoFixture,
        connection: &Connection,
        config: &DaemonConfig,
        tips: &mut TargetTipWatch,
        parent: &ClaimFacts,
        lane: &str,
    ) -> (Vec<ClaimId>, Job, BTreeMap<ChildName, CandidateId>) {
        let children = wf5_producers().map(|name| wf5_child_id(&parent.claim.id, name));
        assert!(wf5_child_rows(connection).is_empty());
        assert!(wf5_hold_rows(connection).is_empty());

        // Core 依父 allowance 建立 producer 子 claim，並原子寫 spawn、decision 與 hold。
        super::tick(connection, config, fixture, tips);
        assert_eq!(
            wf5_child_rows(connection),
            WF5_PRODUCERS.map(|name| (
                wf5_child_id(&parent.claim.id, name).to_string(),
                name.to_owned()
            )),
            "Core 必須自動建立兩個子 claim：{:?}",
            wf5_questions(connection, &parent.claim.id)
        );
        assert_eq!(
            wf5_spawn_decisions(connection),
            WF5_PRODUCERS.map(|name| (
                wf5_child_id(&parent.claim.id, name).to_string(),
                "core".into()
            ))
        );
        assert_eq!(
            facts::load_child_spawns(connection, &parent.claim.id)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            wf5_hold_rows(connection),
            WF5_PRODUCERS.map(|name| (
                wf5_child_id(&parent.claim.id, name).to_string(),
                "hold".into(),
                30
            ))
        );
        let after_spawn = facts::load_claim_facts(connection, &parent.claim.id).unwrap();
        let job_reserved: u64 = after_spawn
            .ledger
            .iter()
            .filter(|entry| entry.kind == LedgerKind::Reserve)
            .map(|entry| entry.amount.0)
            .sum();
        assert_eq!(
            balance(&after_spawn.budgets[0], &after_spawn.ledger).remaining,
            Units(100 - 60 - job_reserved)
        );
        assert!(!wf5_questions(connection, &parent.claim.id)
            .iter()
            .any(|question| matches!(question, Question::ApproveChildClaim(_))));
        for child in &children {
            assert_eq!(wf5_lane_of(connection, child).as_deref(), Some(lane));
            let authorization = facts::load_claim_facts(connection, child)
                .unwrap()
                .authorization;
            assert!(authorization_within(
                &authorization,
                &after_spawn.authorization
            ));
            for kind in [
                GitOperationKind::FormShipCandidate,
                GitOperationKind::Merge,
                GitOperationKind::CreatePullRequest,
                GitOperationKind::CloseIssue,
            ] {
                assert!(!authorization.allowed_git_operations.contains(&kind));
            }
        }

        // Fake planner → builder → unit gate。子 plan 明列 CreateCandidateRef，且父授權容許該操作。
        super::tick(connection, config, fixture, tips);
        for child in &children {
            let job = wf5_ready(connection, child, "planning");
            let child_facts = facts::load_claim_facts(connection, child).unwrap();
            let plan = wf5_child_plan(&child_facts, parent);
            assert_eq!(
                plan.required_closing_operations,
                [GitOperationKind::CreateCandidateRef].into_iter().collect()
            );
            wf5_harvest(connection, &job, serde_json::to_value(plan).unwrap(), None);
        }
        super::tick(connection, config, fixture, tips);
        for (child, name) in children.iter().zip(wf5_producers()) {
            let job = wf5_ready(connection, child, "build");
            let candidate = wf5_git_candidate(connection, fixture, &job, &format!("{name}.md"));
            wf5_harvest(
                connection,
                &job,
                serde_json::json!({"status": "ok"}),
                Some(candidate),
            );
        }
        super::tick(connection, config, fixture, tips);
        for child in &children {
            let job = wf5_ready(connection, child, "unit-gate");
            wf5_harvest(connection, &job, serde_json::json!({"status": "ok"}), None);
        }
        for _ in 0..4 {
            super::tick(connection, config, fixture, tips);
        }
        for child in &children {
            wf5_assert_child_waiting(connection, &parent.claim.id, child);
        }
        assert!(wf5_hold_rows(connection)
            .iter()
            .all(|(_, kind, _)| kind == "hold"));

        let parent_facts = facts::load_claim_facts(connection, &parent.claim.id).unwrap();
        let ready_integrators = parent_facts
            .jobs
            .iter()
            .filter(|job| {
                job.current && job.stage.as_ref() == "build" && matches!(job.state, JobState::Ready)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ready_integrators.len(),
            1,
            "只能派一個 integrator Ready job"
        );
        let integrator = ready_integrators[0].clone();
        assert!(integrator.input.candidate_input.is_none());
        let inputs: BTreeMap<_, _> = wf5_producers()
            .into_iter()
            .map(|name| {
                (
                    ChildName::from(name),
                    parent_facts.child_outputs[&wf5_child_id(&parent.claim.id, name)].clone(),
                )
            })
            .collect();
        assert_eq!(integrator.input.child_inputs, inputs);
        (children.to_vec(), integrator, inputs)
    }

    fn wf5_collect_integrator(
        fixture: &mut RepoFixture,
        connection: &Connection,
        integrator: &Job,
        expected_inputs: &BTreeMap<ChildName, CandidateId>,
    ) {
        let candidate = wf5_integrator_candidate(connection, fixture, integrator);
        let candidate_id = candidate.id.clone();
        assert!(matches!(
            candidate.lineage.origin,
            CandidateOrigin::JobOutput(ref job) if job == &integrator.r#ref
        ));
        wf5_harvest(
            connection,
            integrator,
            serde_json::json!({"status": "ok"}),
            Some(candidate),
        );

        let integrated_commit = fixture
            .cli
            .resolve_ref(&format!("refs/heads/thala/{}", integrator.r#ref.job))
            .unwrap()
            .unwrap();
        let tracked = String::from_utf8(
            fixture
                .cli
                .run_with_timeout(
                    ["ls-tree", "-r", "--name-only", integrated_commit.as_ref()],
                    Duration::from_secs(10),
                )
                .unwrap()
                .stdout,
        )
        .unwrap();
        for name in wf5_producers() {
            assert!(tracked.lines().any(|path| path == format!("{name}.md")));
        }

        let edges: Vec<(String, String)> = connection
            .prepare(
                "SELECT parent_candidate_id, kind FROM candidate_edges
                 WHERE child_candidate_id = ?1 ORDER BY parent_candidate_id, kind",
            )
            .unwrap()
            .query_map([candidate_id.as_ref()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut expected_edges: Vec<_> = expected_inputs
            .values()
            .map(|candidate| (candidate.to_string(), "child_output".into()))
            .collect();
        expected_edges.sort();
        assert_eq!(
            edges, expected_edges,
            "每個子輸入恰有 child_output edge，且無 chain_input"
        );
    }

    fn wf5_facts_seq(connection: &Connection) -> i64 {
        connection
            .query_row(
                "SELECT next - 1 FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn wf5_closure_columns(connection: &Connection, claim: &ClaimId) -> (String, i64, i64) {
        connection
            .query_row(
                "SELECT closure_kind, closure_seq, closure_unix FROM claims WHERE claim_id = ?1",
                [claim.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }

    fn wf5_hold_snapshot(
        connection: &Connection,
    ) -> Vec<(String, String, u64, Option<String>, u64)> {
        connection
            .prepare(
                "SELECT child_claim_id, kind, amount, settlement_key, seq
                 FROM budget_holds ORDER BY child_claim_id, seq",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn wf5_drive_parent_to_done(
        fixture: &mut RepoFixture,
        connection: &Connection,
        config: &DaemonConfig,
        tips: &mut TargetTipWatch,
        parent: &ClaimFacts,
    ) -> (i64, i64) {
        let mut closure_window = None;
        let mut log = Vec::new();
        for round in 1..=TICK_LIMIT {
            let before = wf5_facts_seq(connection);
            super::tick(connection, config, fixture, tips);
            let after = wf5_facts_seq(connection);
            let facts = facts::load_claim_facts(connection, &parent.claim.id).unwrap();
            let derived = facts::load_derived_view(connection, &parent.claim.id)
                .unwrap()
                .map(|view| (view.rendered.actions, view.questions));
            let job_summary = facts
                .jobs
                .iter()
                .filter(|job| job.current)
                .map(|job| {
                    (
                        job.stage.clone(),
                        job.r#ref.attempt,
                        job.state.clone(),
                        job.input.candidate_input.clone(),
                        job.input.child_inputs.len(),
                    )
                })
                .collect::<Vec<_>>();
            if round <= 3 {
                let current_source = match thala_domain::next_step::derive_next_step(
                    &facts,
                    &thala_testkit::builders::facts_git_for_test(&facts),
                    &thala_domain::ports::DeterministicFallback,
                ) {
                    Derivation::Continue(step) => step.trace.reconciled.current_source,
                    Derivation::Close(_) => None,
                };
                log.push((
                    round,
                    facts.claim.closure.clone(),
                    facts.merge_queue.position,
                    derived,
                    current_source,
                    job_summary,
                    facts
                        .candidates
                        .iter()
                        .map(|candidate| (candidate.id.clone(), candidate.accepted.is_some()))
                        .collect::<Vec<_>>(),
                ));
            }
            if matches!(facts.claim.closure, Some(Closure::Done(_))) {
                closure_window = Some((before, after));
                break;
            }

            let ready_jobs = facts
                .jobs
                .iter()
                .filter(|job| job.current && matches!(job.state, JobState::Ready))
                .cloned()
                .collect::<Vec<_>>();
            for job in ready_jobs {
                // F-WF5 has already harvested the sole integrator output above. While it is
                // waiting for production review/gate evidence, another Ready builder could
                // replace the source before those jobs are collected and make their evidence
                // stale. Leave that job for Core to supersede once the current candidate passes.
                if job.persona == Persona::Builder {
                    continue;
                }
                wf5_harvest(
                    connection,
                    &job,
                    serde_json::json!({"status": "ok", "findings": []}),
                    None,
                );
            }

            // This sample has no selector decision. Only answer the parent's final approval.
            for question in wf5_questions(connection, &parent.claim.id) {
                if matches!(question, Question::FinalApproval(_)) {
                    write::request_answer(
                        connection,
                        &AnswerRequest {
                            claim: parent.claim.id.clone(),
                            question,
                            answer: AnswerRecord::Approve,
                            origin: DecisionOrigin::MainAgentCli,
                        },
                    )
                    .unwrap();
                }
            }
        }
        closure_window.unwrap_or_else(|| {
            panic!("父 claim 在 {TICK_LIMIT} 次有界 production tick 內未經正式路徑 Done：{log:#?}")
        })
    }

    /// 建立僅宣告 p1 輸入的歷史 JobOutput candidate；不修改 Core 已派出的 integrator job。
    fn wf5_insert_partial_integrator_candidate(
        fixture: &mut RepoFixture,
        connection: &Connection,
        parent: &ClaimFacts,
        integrator: &Job,
        p1_output: &CandidateId,
    ) -> Candidate {
        let mut job = integrator.clone();
        job.r#ref = JobRef {
            job: JobId::from("wf5-partial-integrator-origin"),
            attempt: 1,
        };
        job.reservation = ReservationId::from("wf5-partial-integrator-reservation");
        job.current = false;
        job.state = JobState::Terminal { collected: true };
        job.input.candidate_input = None;
        job.input.child_inputs = [(ChildName::from("p1"), p1_output.clone())]
            .into_iter()
            .collect();
        write::insert_job(connection, &job).unwrap();

        let candidate = wf5_integrator_candidate(connection, fixture, &job);
        assert!(matches!(
            candidate.lineage.origin,
            CandidateOrigin::JobOutput(ref origin) if origin == &job.r#ref
        ));
        write::insert_candidate_with_touched_paths(connection, &candidate, None).unwrap();

        // Register the candidate's real Git commit with the existing candidate-ref write API.
        let commit = fixture
            .cli
            .resolve_ref(&format!("refs/heads/thala/{}", job.r#ref.job))
            .unwrap()
            .unwrap();
        let CandidateIdentity::Git { tree, .. } = &candidate.identity else {
            panic!("WF5 partial integrator candidate must be Git-backed")
        };
        let operation_id = thala_domain::ids::OperationId::from("wf5-partial-candidate-ref");
        let observed = facts::load_claim_facts(connection, &parent.claim.id)
            .unwrap()
            .observed_seq
            .0;
        let requested_seq = Seq(observed + 10);
        let operation = thala_domain::git_operation::GitOperation {
            id: operation_id.clone(),
            claim: parent.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(commit.clone()),
            expected_target: None,
            strategy: None,
            expected_result: Some(thala_domain::git_operation::ExpectedResult::ResultTree(
                tree.clone(),
            )),
            ship_candidate: None,
            candidate: Some(candidate.id.clone()),
            child_candidate: None,
            requested_seq,
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(requested_seq.0 + 1),
            }),
        };
        let ref_name = format!("refs/thala/candidates/{}/{}", parent.claim.id, candidate.id);
        fixture
            .cli
            .run_with_timeout(
                ["update-ref", &ref_name, commit.as_ref()],
                Duration::from_secs(10),
            )
            .unwrap();
        write::insert_git_operation(connection, &operation).unwrap();
        write::insert_candidate_ref(
            connection,
            &thala_domain::candidate::CandidateRefRecord {
                claim: parent.claim.id.clone(),
                candidate: candidate.id.clone(),
                ref_name,
                created_by: operation_id,
                recycled_by: None,
                retain_until_unix: None,
            },
        )
        .unwrap();
        candidate
    }

    fn wf5_insert_partial_candidate_evidence(
        connection: &Connection,
        parent: &ClaimFacts,
        integrator: &Job,
        candidate: &Candidate,
    ) {
        let required_surfaces = candidate.surfaces(parent.spec.content_digest()).surfaces;
        let provenance = thala_domain::evidence::Provenance {
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            persona: thala_domain::persona::Persona::Reviewer,
            workflow_kind: parent.workflow.kind,
            candidate_origin: Some(candidate.lineage.origin.clone()),
        };
        let unit_gate = parent
            .gates
            .iter()
            .find(|gate| gate.id.as_ref() == "unit")
            .expect("WF5 fixture has a unit gate")
            .identity();
        for (id, stage_id, producer, criteria) in [
            (
                "wf5-partial-unit-evidence",
                "unit-gate",
                EvidenceProducer::Gate {
                    identity: unit_gate,
                },
                ["AC-p1", "AC-p2"]
                    .into_iter()
                    .map(AcceptanceCriterionId::from)
                    .collect::<BTreeSet<_>>(),
            ),
            (
                "wf5-partial-review-evidence",
                "review",
                EvidenceProducer::Reviewer { round: 1 },
                ["AC-2"]
                    .into_iter()
                    .map(AcceptanceCriterionId::from)
                    .collect::<BTreeSet<_>>(),
            ),
        ] {
            let stage = parent
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.id.as_ref() == stage_id)
                .unwrap();
            let mut job = integrator.clone();
            job.r#ref = JobRef {
                job: JobId::from(format!("{id}-origin")),
                attempt: 1,
            };
            job.claim = parent.claim.id.clone();
            job.stage = stage.id.clone();
            job.persona = thala_domain::persona::Persona::Reviewer;
            job.agent_model = provenance.agent_model.clone();
            job.stage_contract_digest = stage.contract_digest();
            job.input.candidate_input = Some(candidate.id.clone());
            job.input.child_inputs.clear();
            job.reservation = ReservationId::from(format!("{id}-reservation"));
            job.current = false;
            let envelope = RuntimeEnvelope {
                runtime_instance_id: format!("{id}-runtime"),
                pid: 901,
                process_start_time: 902,
                process_group_id: 903,
                nonce: format!("{id}-nonce"),
            };
            job.last_runtime_envelope = Some(envelope.clone());
            job.state = JobState::Terminal { collected: true };
            let result = JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: envelope.runtime_instance_id,
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: job.input.expected_build,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::json!({}),
                },
                used_skills: Vec::new(),
                result_seq: Seq(0),
                terminal_exit: Some(0),
            };
            write::insert_job(connection, &job).unwrap();
            assert_eq!(
                write::accept_job_result(connection, &job, &result).unwrap(),
                thala_domain::job::ResultAcceptance::Applied
            );
            let evidence = Evidence::new(
                Evidence {
                    id: thala_domain::ids::EvidenceId::from(id),
                    claim: parent.claim.id.clone(),
                    subject: EvidenceSubject::Candidate(candidate.id.clone()),
                    producer,
                    criteria,
                    required_surfaces: required_surfaces.clone(),
                    verdict: EvidenceVerdict::Pass,
                    origin: job.r#ref.clone(),
                    provenance: provenance.clone(),
                    freshness: None,
                    accepted: true,
                },
                thala_domain::persona::Persona::Reviewer,
            )
            .unwrap();
            write::insert_evidence_fixture_accepted(connection, &evidence).unwrap();
        }
    }

    #[test]
    fn s9_multi_producer_integrate_daemon_e2e_core_spawns_children() {
        let mut fixture = RepoFixture::init(false);
        let connection = open_in_memory().unwrap();
        let (parent, lane) = wf5_seed(&fixture, &connection);
        let config = m4_fixture_config(&fixture, &parent);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        let mut tips = TargetTipWatch::default();
        let (children, integrator, expected_inputs) = wf5_prepare_integrator(
            &mut fixture,
            &connection,
            &config,
            &mut tips,
            &parent,
            &lane,
        );
        for child in &children {
            wf5_assert_child_waiting(&connection, &parent.claim.id, child);
        }
        wf5_collect_integrator(&mut fixture, &connection, &integrator, &expected_inputs);

        // The production integrator candidate exists, but children remain open until parent
        // integration is accepted and the parent's real merge completes.
        assert!(facts::load_claim_facts(&connection, &parent.claim.id)
            .unwrap()
            .claim
            .closure
            .is_none());
        super::tick(&connection, &config, &mut fixture, &mut tips);
        for child in &children {
            wf5_assert_child_waiting(&connection, &parent.claim.id, child);
        }
        assert!(
            wf5_hold_rows(&connection)
                .iter()
                .all(|(_, kind, _)| kind == "hold"),
            "父未 merge 前不得結算任何子 hold"
        );

        let spawn_decisions = wf5_spawn_decisions(&connection);
        let child_rows = wf5_child_rows(&connection);
        let (closure_before, closure_after) =
            wf5_drive_parent_to_done(&mut fixture, &connection, &config, &mut tips, &parent);
        let parent_facts = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
        let Some(Closure::Done(parent_done)) = &parent_facts.claim.closure else {
            panic!(
                "父 claim 必須由正式 merge 路徑 Done：{:?}",
                parent_facts.claim.closure
            );
        };
        let merge = parent_facts
            .git_operations
            .iter()
            .find(|operation| operation.id == parent_done.merge_operation)
            .expect("父 DoneRecord.merge_operation");
        assert_eq!(merge.kind, GitOperationKind::Merge);
        assert!(matches!(
            merge.result,
            Some(GitOperationResult::Succeeded { .. })
        ));
        let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        assert_eq!(
            tip, parent_done.merge_commit,
            "target tip 必須等於父 DoneRecord.merge_commit"
        );

        let (parent_kind, parent_seq, parent_unix) =
            wf5_closure_columns(&connection, &parent.claim.id);
        assert_eq!(parent_kind, "done");
        let parent_seq = parent_seq as u64;
        assert!(closure_before < parent_seq as i64 && parent_seq as i64 <= closure_after);
        for (name, child) in WF5_PRODUCERS.into_iter().zip(&children) {
            let child_facts = facts::load_claim_facts(&connection, child).unwrap();
            let Some(Closure::Done(child_done)) = &child_facts.claim.closure else {
                panic!(
                    "父 merge tick 後 {child} 必須 Done：{:?}",
                    child_facts.claim.closure
                );
            };
            assert_eq!(child_done.ship_candidate, parent_done.ship_candidate);
            assert_eq!(child_done.merge_operation, parent_done.merge_operation);
            assert_eq!(child_done.merge_commit, parent_done.merge_commit);
            let output = &expected_inputs[&ChildName::from(name)];
            let child_ref = child_facts
                .git_operations
                .iter()
                .find(|operation| {
                    operation.kind == GitOperationKind::CreateCandidateRef
                        && operation.candidate.as_ref() == Some(output)
                        && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
                })
                .expect("子就緒 candidate 上成功的 CreateCandidateRef");
            assert_eq!(
                child_done.closing_operations.as_slice(),
                std::slice::from_ref(&child_ref.id)
            );
            assert_ne!(
                child_done.closing_operations,
                parent_done.closing_operations
            );

            let (kind, seq, unix) = wf5_closure_columns(&connection, child);
            assert_eq!(kind, "done");
            assert!(closure_before < seq && seq <= closure_after,
                "父子 closure_seq 須落在同一結案 tick 的序號範圍，無須相等：{closure_before} < {seq} ≤ {closure_after}");
            assert_eq!(unix, parent_unix, "同一交易的父子 closure_unix");
        }
        assert_eq!(
            wf5_child_rows(&connection),
            child_rows,
            "正式結案不得重生子 claim"
        );
        assert_eq!(wf5_spawn_decisions(&connection), spawn_decisions);
        assert!(
            wf5_hold_rows(&connection)
                .iter()
                .all(|(_, kind, _)| kind == "hold"),
            "父結案 tick 內的預檢查點不能提前結算尚未結案的子 claim"
        );

        // The next production tick runs the same Core hold checkpoint. It may settle only after
        // the children and every child reservation are terminal/released.
        super::tick(&connection, &config, &mut fixture, &mut tips);
        let settled_holds = wf5_hold_snapshot(&connection);
        assert_eq!(
            settled_holds.len(),
            6,
            "每個 child 各一筆 hold／hold_settle／hold_release"
        );
        for child in &children {
            let spent: u64 = facts::load_ledger(&connection, child)
                .unwrap()
                .iter()
                .filter(|entry| entry.kind == LedgerKind::Settle)
                .map(|entry| entry.amount.0)
                .sum();
            let rows = settled_holds
                .iter()
                .filter(|(id, _, _, _, _)| id == child.as_ref())
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 3, "{child}: hold 轉移列數");
            assert_eq!(rows[0].1, "hold");
            assert!(spent <= 30, "{child}: 子 budget 花費不得超過 hold");
            let hold_settle = rows.iter().find(|row| row.1 == "hold_settle").unwrap();
            let hold_release = rows.iter().find(|row| row.1 == "hold_release").unwrap();
            assert_eq!(
                hold_settle.2, spent,
                "{child}: hold_settle 應等於子樹 settle 合計"
            );
            assert_eq!(
                hold_release.2,
                30 - spent,
                "{child}: hold_release 應退回剩餘額度"
            );
            assert_eq!(
                hold_settle.3.as_deref(),
                Some(thala_domain::budget::hold_settlement_key(child).as_str())
            );
            assert_eq!(hold_release.3, None);
        }

        // Repeating both checkpoint and tick is idempotent: no duplicate spawn, closure, or hold rows.
        super::tick(&connection, &config, &mut fixture, &mut tips);
        assert_eq!(wf5_hold_snapshot(&connection), settled_holds);
        assert_eq!(wf5_child_rows(&connection), child_rows);
        assert_eq!(wf5_spawn_decisions(&connection), spawn_decisions);
        assert!(matches!(
            facts::load_claim_facts(&connection, &parent.claim.id)
                .unwrap()
                .claim
                .closure,
            Some(Closure::Done(_))
        ));
        for child in &children {
            assert!(matches!(
                facts::load_claim_facts(&connection, child)
                    .unwrap()
                    .claim
                    .closure,
                Some(Closure::Done(_))
            ));
        }
    }

    #[test]
    fn s9_multi_producer_integrate_daemon_children_wait_for_parent_and_integrator_has_all_inputs() {
        let mut fixture = RepoFixture::init(false);
        let connection = open_in_memory().unwrap();
        let (parent, _) = wf5_seed(&fixture, &connection);
        let lane = wf5_lane_of(&connection, &parent.claim.id).unwrap();
        let config = m4_fixture_config(&fixture, &parent);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        let mut tips = TargetTipWatch::default();
        let (children, integrator, expected_inputs) = wf5_prepare_integrator(
            &mut fixture,
            &connection,
            &config,
            &mut tips,
            &parent,
            &lane,
        );
        for child in &children {
            wf5_assert_child_waiting(&connection, &parent.claim.id, child);
        }
        wf5_collect_integrator(&mut fixture, &connection, &integrator, &expected_inputs);
    }

    #[test]
    fn s9_multi_producer_integrate_daemon_partial_child_input_blocks_parent_merge() {
        let mut fixture = RepoFixture::init(false);
        let connection = open_in_memory().unwrap();
        let (parent, _) = wf5_seed(&fixture, &connection);
        let lane = wf5_lane_of(&connection, &parent.claim.id).unwrap();
        let config = m4_fixture_config(&fixture, &parent);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        let mut tips = TargetTipWatch::default();
        let (children, integrator, expected_inputs) = wf5_prepare_integrator(
            &mut fixture,
            &connection,
            &config,
            &mut tips,
            &parent,
            &lane,
        );
        assert_eq!(
            parent
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.id.as_ref() == "build")
                .unwrap()
                .inputs,
            [
                StageInput::ChildOutput(ChildName::from("p1")),
                StageInput::ChildOutput(ChildName::from("p2"))
            ]
        );

        let p1_output = &expected_inputs[&ChildName::from("p1")];
        let p2_output = &expected_inputs[&ChildName::from("p2")];
        let partial = wf5_insert_partial_integrator_candidate(
            &mut fixture,
            &connection,
            &parent,
            &integrator,
            p1_output,
        );
        let facts = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
        let edges: Vec<(String, String)> = connection
            .prepare(
                "SELECT parent_candidate_id, kind FROM candidate_edges
                 WHERE child_candidate_id = ?1 ORDER BY parent_candidate_id, kind",
            )
            .unwrap()
            .query_map([partial.id.as_ref()], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            edges,
            [(p1_output.to_string(), "child_output".to_owned())],
            "反例 candidate 必須真的只有 p1 lineage"
        );
        assert!(thala_domain::child_claim::child_output_integrated(
            &facts,
            &partial.id,
            p1_output
        ));
        assert!(!thala_domain::child_claim::child_output_integrated(
            &facts,
            &partial.id,
            p2_output
        ));
        wf5_insert_partial_candidate_evidence(&connection, &parent, &integrator, &partial);

        for _ in 0..4 {
            super::tick(&connection, &config, &mut fixture, &mut tips);
        }
        let facts = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
        let source_evidence = facts.evidence.iter().filter(|evidence| {
            evidence.subject == EvidenceSubject::Candidate(partial.id.clone())
                && evidence.accepted
                && matches!(evidence.verdict, EvidenceVerdict::Pass)
        });
        let mut gate_criteria = BTreeSet::new();
        let mut has_review = false;
        let unit_gate = facts
            .gates
            .iter()
            .find(|gate| gate.id.as_ref() == "unit")
            .unwrap()
            .identity();
        for evidence in source_evidence {
            match evidence.producer {
                EvidenceProducer::Gate { identity } if identity == unit_gate => {
                    gate_criteria.extend(evidence.criteria.iter().cloned());
                }
                EvidenceProducer::Reviewer { .. } => {
                    has_review |= evidence
                        .criteria
                        .contains(&AcceptanceCriterionId::from("AC-2"));
                }
                _ => {}
            }
        }
        assert!(gate_criteria.contains(&AcceptanceCriterionId::from("AC-p1")));
        assert!(gate_criteria.contains(&AcceptanceCriterionId::from("AC-p2")));
        assert!(
            has_review,
            "partial candidate 必須有 accepted review evidence"
        );
        let derived = match thala_domain::next_step::derive_next_step(
            &facts,
            &thala_testkit::builders::facts_git_for_test(&facts),
            &thala_domain::ports::DeterministicFallback,
        ) {
            Derivation::Continue(step) => step,
            Derivation::Close(closure) => panic!("partial candidate 不得結案：{closure:?}"),
        };
        assert_eq!(
            derived.trace.reconciled.current_source.as_ref(),
            Some(&partial.id),
            "守衛必須針對這個只有 p1 lineage 的 current source"
        );
        for criterion in ["AC-p1", "AC-p2"] {
            assert!(
                derived.trace.criteria.iter().any(|evaluation| {
                    evaluation.id.as_ref() == criterion
                        && matches!(
                            evaluation.verdict,
                            thala_domain::next_step::CriterionVerdict::Satisfied { .. }
                        )
                }),
                "{criterion} 必須已滿足，不能靠缺 gate evidence 假綠"
            );
        }
        assert!(!derived.trace.producers.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::Producer::EnqueueMergeQueue
        )));

        for _ in 0..8 {
            super::tick(&connection, &config, &mut fixture, &mut tips);
        }
        let facts = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
        assert!(facts.claim.closure.is_none(), "父不可因只整合 p1 而 Done");
        assert!(facts.merge_queue.position.is_none(), "父不可進 merge queue");
        assert!(
            facts.ship_candidates.is_empty(),
            "不得為缺 p2 lineage 的 source 建 ship candidate"
        );
        assert!(!facts.git_operations.iter().any(|operation| {
            matches!(
                operation.kind,
                GitOperationKind::FormShipCandidate | GitOperationKind::Merge
            ) && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
        }));
        for child in &children {
            assert!(
                facts::load_claim_facts(&connection, child)
                    .unwrap()
                    .claim
                    .closure
                    .is_none(),
                "兩個 child claim 都必須保持未結案"
            );
        }
        let build_jobs = facts
            .jobs
            .iter()
            .filter(|job| {
                job.current
                    && job.stage.as_ref() == "build"
                    && matches!(job.state, JobState::Ready | JobState::Launched(_))
            })
            .collect::<Vec<_>>();
        assert!(
            build_jobs
                .iter()
                .all(|job| job.input.child_inputs == expected_inputs),
            "若 Core 重派 integrator，必須重新帶齊兩個 child_inputs: {build_jobs:?}"
        );
    }

    #[test]
    fn s9_multi_producer_integrate_daemon_rejected_child_blocks_parent_no_respawn() {
        let mut fixture = RepoFixture::init(false);
        let connection = open_in_memory().unwrap();
        let (parent, _) = wf5_seed(&fixture, &connection);
        let config = m4_fixture_config(&fixture, &parent);
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        let mut tips = TargetTipWatch::default();
        let children = wf5_producers().map(|name| wf5_child_id(&parent.claim.id, name));

        // Use production Core to create both children and their holds, then drive each through
        // planning, builder harvest, and the unit gate. Reject p1 before another Core tick can
        // dispatch the parent integrator.
        super::tick(&connection, &config, &mut fixture, &mut tips);
        assert_eq!(
            wf5_child_rows(&connection),
            WF5_PRODUCERS.map(|name| (
                wf5_child_id(&parent.claim.id, name).to_string(),
                name.to_owned()
            ))
        );
        let spawn_decisions = wf5_spawn_decisions(&connection);
        let initial_holds = wf5_hold_rows(&connection);
        assert_eq!(spawn_decisions.len(), 2);
        assert_eq!(initial_holds.len(), 2);

        super::tick(&connection, &config, &mut fixture, &mut tips);
        for child in &children {
            let job = wf5_ready(&connection, child, "planning");
            let child_facts = facts::load_claim_facts(&connection, child).unwrap();
            let plan = wf5_child_plan(&child_facts, &parent);
            wf5_harvest(&connection, &job, serde_json::to_value(plan).unwrap(), None);
        }
        super::tick(&connection, &config, &mut fixture, &mut tips);
        for (child, name) in children.iter().zip(wf5_producers()) {
            let job = wf5_ready(&connection, child, "build");
            let candidate = wf5_git_candidate(&connection, &fixture, &job, &format!("{name}.md"));
            wf5_harvest(
                &connection,
                &job,
                serde_json::json!({"status": "ok"}),
                Some(candidate),
            );
        }
        super::tick(&connection, &config, &mut fixture, &mut tips);
        for child in &children {
            let job = wf5_ready(&connection, child, "unit-gate");
            wf5_harvest(&connection, &job, serde_json::json!({"status": "ok"}), None);
        }

        let rejected = &children[0];
        write::cancel_claim(
            &connection,
            rejected,
            "research rejected before parent integration",
            4_000,
            0,
        )
        .unwrap();

        // Bounded production ticks let p2 produce an output while the parent keeps failing
        // closed on p1. The hold checkpoint settles only the terminal child's hold.
        for _ in 0..6 {
            super::tick(&connection, &config, &mut fixture, &mut tips);
        }
        let mut parent_facts = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
        let child_facts = facts::load_claim_facts(&connection, rejected).unwrap();
        assert!(matches!(
            child_facts.claim.closure,
            Some(Closure::Reject { .. })
        ));
        let other = &children[1];
        assert!(
            facts::load_claim_facts(&connection, other)
                .unwrap()
                .claim
                .closure
                .is_none(),
            "另一子 claim 應保持開啟"
        );
        assert!(parent_facts.child_outputs.contains_key(other));
        assert!(!parent_facts.child_outputs.contains_key(rejected));

        let parent_step = match thala_domain::next_step::derive_next_step(
            &parent_facts,
            &thala_testkit::builders::facts_git_for_test(&parent_facts),
            &thala_domain::ports::DeterministicFallback,
        ) {
            Derivation::Continue(step) => step,
            Derivation::Close(closure) => panic!("父 claim 不得結案：{closure:?}"),
        };
        assert!(
            parent_step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: thala_domain::next_step::BlockedReason::ChildClaim {
                        name,
                        reason: ChildClaimRefusalReason::ChildNotDone { child },
                    },
                } if name.as_ref() == "p1" && child == rejected
            )),
            "父 claim 必須 Blocked(ChildNotDone)：{:?}",
            parent_step.actions()
        );
        assert!(parent_facts.claim.closure.is_none(), "父 claim 不得 Done");
        assert!(!parent_facts.git_operations.iter().any(|operation| {
            operation.kind == GitOperationKind::Merge
                && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
        }));
        assert!(
            !parent_facts.jobs.iter().any(|job| {
                job.current
                    && job.stage.as_ref() == "build"
                    && matches!(job.state, JobState::Ready | JobState::Launched(_))
            }),
            "另一子輸出不得讓父派出 integrator"
        );

        let rejected_ledger = facts::load_ledger(&connection, rejected).unwrap();
        assert!(
            rejected_ledger
                .iter()
                .filter(|entry| entry.kind == LedgerKind::Reserve)
                .all(|reserve| rejected_ledger.iter().any(|entry| {
                    entry.reservation == reserve.reservation && entry.kind == LedgerKind::Release
                })),
            "被 reject 子 claim 的所有 reservation 必須先 terminal/release"
        );
        let parent_ledger = facts::load_ledger(&connection, &parent.claim.id).unwrap();
        let rejected_hold = thala_domain::budget::hold_reservation_id(rejected);
        let other_hold = thala_domain::budget::hold_reservation_id(other);
        assert_eq!(
            parent_ledger
                .iter()
                .filter(|entry| {
                    entry.reservation == rejected_hold && entry.kind == LedgerKind::HoldSettle
                })
                .count(),
            1,
            "已 reject 且 reservation 全部 release 的子 hold 應結算一次"
        );
        assert!(
            !parent_ledger.iter().any(|entry| {
                entry.reservation == other_hold
                    && matches!(entry.kind, LedgerKind::HoldSettle | LedgerKind::HoldRelease)
            }),
            "仍開啟的子 claim hold 不得提前結算"
        );

        assert_eq!(wf5_child_rows(&connection).len(), 2);
        assert_eq!(wf5_spawn_decisions(&connection), spawn_decisions);
        assert_eq!(
            wf5_hold_rows(&connection)
                .iter()
                .filter(|(child, kind, _)| { child == rejected.as_ref() && kind == "hold_settle" })
                .count(),
            1,
            "reject 子的 hold 不得重複結算"
        );

        let holds_before_recheck = wf5_hold_rows(&connection);
        for _ in 0..2 {
            super::tick(&connection, &config, &mut fixture, &mut tips);
        }
        parent_facts = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
        assert!(matches!(
            facts::load_claim_facts(&connection, rejected)
                .unwrap()
                .claim
                .closure,
            Some(Closure::Reject { .. })
        ));
        assert!(parent_facts.claim.closure.is_none());
        assert_eq!(wf5_child_rows(&connection).len(), 2, "不得重生子 claim");
        assert_eq!(wf5_spawn_decisions(&connection), spawn_decisions);
        assert_eq!(wf5_hold_rows(&connection), holds_before_recheck);
        let final_parent_ledger = facts::load_ledger(&connection, &parent.claim.id).unwrap();
        assert_eq!(
            final_parent_ledger
                .iter()
                .filter(|entry| {
                    entry.reservation == rejected_hold && entry.kind == LedgerKind::HoldSettle
                })
                .count(),
            1
        );
    }

    #[test]
    fn s9_multi_producer_integrate_daemon_cli_refuses_child_authorization_widening() {
        use std::ffi::OsString;
        use thala_domain::authorization::Authorization;
        use thala_domain::git_operation::GitOperationKind;
        use thala_store::connection::open_path;

        let mut fixture = RepoFixture::init(false);
        let config_facts = target_tip_claim(&fixture);
        let mut config = super::super::tests::m4_fixture_config(&fixture, &config_facts);
        config.paths.state_db = fixture
            .dir
            .path()
            .join("wf5-state.sqlite")
            .to_string_lossy()
            .into_owned();
        let config_path = fixture.dir.path().join("wf5-config.json");
        let authorization_path = fixture.dir.path().join("wf5-authorization.json");
        let config_paths = serde_json::to_value(&config).unwrap()["paths"]
            .as_object()
            .unwrap()
            .values()
            .map(|value| std::path::PathBuf::from(value.as_str().unwrap()))
            .collect::<Vec<_>>();
        for path in config_paths {
            assert!(
                path.starts_with(fixture.dir.path()),
                "路徑必須位於 WF5 暫存根：{path:?}"
            );
            if path == std::path::Path::new(&config.paths.state_db)
                || path == std::path::Path::new(&config.paths.monitor_endpoint)
            {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            } else {
                std::fs::create_dir_all(path).unwrap();
            }
        }
        std::fs::create_dir_all(&config.paths.skills_root).unwrap();
        std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
        std::fs::write(&config_path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();

        let connection = open_path(std::path::Path::new(&config.paths.state_db)).unwrap();
        let (parent, lane) = wf5_seed(&fixture, &connection);
        let mut tips = TargetTipWatch::default();
        let (children, _, _) = wf5_prepare_integrator(
            &mut fixture,
            &connection,
            &config,
            &mut tips,
            &parent,
            &lane,
        );
        let child = &children[0];
        let current = facts::load_claim_facts(&connection, child)
            .unwrap()
            .authorization;
        assert!(!current
            .allowed_git_operations
            .contains(&GitOperationKind::FormShipCandidate));
        assert!(!current
            .allowed_git_operations
            .contains(&GitOperationKind::Merge));
        let before = wf5_authorization_rows(&connection, child);

        for operation in [GitOperationKind::FormShipCandidate, GitOperationKind::Merge] {
            let mut widened: Authorization = facts::load_claim_facts(&connection, child)
                .unwrap()
                .authorization;
            widened.version += 1;
            widened.allowed_git_operations.insert(operation);
            std::fs::write(
                &authorization_path,
                serde_json::to_vec_pretty(&widened).unwrap(),
            )
            .unwrap();
            let exit = crate::cli::run(
                [
                    OsString::from("--config"),
                    config_path.as_os_str().to_owned(),
                    OsString::from("submit"),
                    OsString::from("--revise-authorization"),
                    OsString::from(child.as_ref()),
                    OsString::from("--file"),
                    authorization_path.as_os_str().to_owned(),
                ],
                None,
                BTreeMap::new(),
            );
            // The store guard rejects the write, though revise_authorization currently maps
            // StoreError::InvalidData to the generic store-failure exit code.
            assert_ne!(exit, 0, "CLI 不得接受放寬子授權：{operation:?}");
            assert_eq!(wf5_authorization_rows(&connection, child), before);
        }

        let latest = facts::load_claim_facts(&connection, child)
            .unwrap()
            .authorization;
        assert_eq!(latest.version, before.1);
        assert_eq!(latest.content_digest().to_string(), before.2);
        assert!(!latest
            .allowed_git_operations
            .contains(&GitOperationKind::FormShipCandidate));
        assert!(!latest
            .allowed_git_operations
            .contains(&GitOperationKind::Merge));

        super::tick(&connection, &config, &mut fixture, &mut tips);
        wf5_assert_child_waiting(&connection, &parent.claim.id, child);
        let child_facts = facts::load_claim_facts(&connection, child).unwrap();
        assert!(!child_facts.git_operations.iter().any(|operation| {
            matches!(
                operation.kind,
                GitOperationKind::FormShipCandidate | GitOperationKind::Merge
            )
        }));
    }
}
