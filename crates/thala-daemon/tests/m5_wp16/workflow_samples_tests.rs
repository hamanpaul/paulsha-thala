//! WP16-11：F-WF5 research multi-producer→integrate 的 daemon 端到端（§11.2 第 8 點、第 9 點 (a)）。
//!
//! 以 production `run_tick`（含主迴圈頂端的 hold 檢查點）推進真 Git repo 與 store；fake harness 的
//! 產出以 store 的 harvest 交易收取（同 `m5_wp7_tests`）。測試資料在測試內自建，不改出貨的 workflow
//! fixture（`cli.rs` 的 `WORKFLOW_FIXTURES` 鎖定其 digest）。

use super::tests::m4_fixture_config;
use super::{run_tick, TargetTipWatch};
use crate::config::DaemonConfig;
use std::time::Duration;
use thala_domain::authorization::IndependenceRequirement;
use thala_domain::budget::{
    balance, Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units,
};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateOrigin, Lineage,
};
use thala_domain::child_claim::{authorization_within, ChildClaimAllowanceRecord};
use thala_domain::closure::Closure;
use thala_domain::digest::Digest;
use thala_domain::evidence::{Evidence, EvidenceProducer, EvidenceSubject, Provenance};
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, ChildName, ClaimId, EvidenceId, GateId, GateRevision,
    LedgerEntryId, PlanId, Seq, StageId,
};
use thala_domain::job::{
    Job, JobIsolation, JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
};
use thala_domain::measurement::{
    freeze_digest, LaneKind, MeasurementFreezeRecord, RouteVersionKind, StatDefinitionKind,
    SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::next_step::Question;
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, GatePin, Plan, StageInput};
use thala_domain::snapshot::{Snapshot, SnapshotBody};
use thala_domain::spec::{AcceptanceCriterion, VerificationKind};
use thala_domain::trial::TrialEnvelopeRecord;
use thala_domain::workflow::{
    ArtifactEvidenceBinding, BindingSource, ChildClaimDeclaration, FanIn, FanInSet, KindParams,
    ProducerInput, ProducerOutput, ProducerRole, Workflow, WorkflowKind,
};
use thala_git::fixture::RepoFixture;
use thala_store::connection::{open_in_memory, Connection};
use thala_store::{facts, write};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

const PARENT: &str = "P";
const PRODUCERS: [&str; 2] = ["p1", "p2"];

fn child_workflow() -> Workflow {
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

/// research 父 claim：workflow 宣告 producer 子名稱 p1、p2，plan 把 AC-p1／AC-p2 逐一對到子 claim，
/// integrator（`build` stage）的輸入是兩個子 claim 的產出；放在 coverage lane。回傳 (facts, lane id)。
fn seed(fixture: &RepoFixture, connection: &Connection) -> (ClaimFacts, String) {
    let tip = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let mut parent = ClaimFactsBuilder::new(PARENT).build();
    parent
        .gate_sources
        .values_mut()
        .for_each(|source| *source = tip.clone());
    // 父 claim 尚未有任何 candidate，不得先佔 merge queue（builder 預設在 queue 首位）。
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
    let child = child_workflow();
    child.validate().unwrap();
    write::insert_workflow(connection, &child).unwrap();
    let mut template = serde_json::to_value(&parent.spec).unwrap();
    template["id"] = "{parent_claim}~{child_name}".into();
    template["goal"] = "research {child_name} for {parent_claim}".into();
    template["acceptance_criteria"] = serde_json::json!([{
        "id": "AC-1",
        "statement": "{child_name} research passes the unit gate",
        "verification": {"machine_gate": {"gate": "unit"}},
        "gherkin": []
    }]);
    let template = serde_json::to_string(&template).unwrap();
    for name in PRODUCERS {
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
        children: PRODUCERS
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
        bindings: PRODUCERS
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
    build.inputs = PRODUCERS
        .into_iter()
        .map(|name| StageInput::ChildOutput(ChildName::from(name)))
        .collect();
    for name in PRODUCERS {
        plan.acceptance_mapping.insert(
            AcceptanceCriterionId::from(format!("AC-{name}")),
            AcceptanceProducer::ChildClaim(ChildName::from(name)),
        );
    }
    parent.authorization.max_concurrent_jobs_global = 8;
    parent.authorization.max_concurrent_jobs_per_subscription = 8;
    // m5-owner-57 coverage research 範本：allowed_children＝宣告的 producer、每子 30%、合計 90%、最多 4。
    parent.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: PRODUCERS.into_iter().map(ChildName::from).collect(),
        budget_units_per_child: Units(30),
        total_budget_units: Units(90),
        max_children: 4,
    });
    parent.budgets.push(
        Budget::new(
            BudgetId::from("P-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(parent.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    write_claim_facts_fixture(connection, &parent).unwrap();
    install_freeze(connection, &parent);
    let lane = write::open_measurement_lane(
        connection,
        LaneKind::Coverage,
        "F-WF5 research multi-producer sample",
        None,
        "fixture-owner-signoff",
        600,
    )
    .unwrap();
    // fixture writer 不寫 claim_clock；比照提交交易，先接 lane 再寫 claim_clock（保留 SQL 守衛）。
    connection
        .execute(
            "INSERT INTO claim_lanes(claim_id, lane_id) VALUES (?1, ?2)",
            [PARENT, lane.lane_id.as_str()],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO claim_clock(claim_id, submitted_unix) VALUES (?1, 1000)",
            [PARENT],
        )
        .unwrap();
    (
        facts::load_claim_facts(connection, &parent.claim.id).unwrap(),
        lane.lane_id,
    )
}

/// coverage lane 需要 active 凍結（`open_measurement_lane`）；數值沿用 WP16 其他 fixture。
fn install_freeze(connection: &Connection, parent: &ClaimFacts) {
    let mut freeze = MeasurementFreezeRecord {
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: parent.claim.repo.to_string(),
        trial_branch: parent.claim.target_branch.to_string(),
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
    freeze.freeze_digest = freeze_digest(&freeze);
    write::install_measurement_freeze(connection, &freeze, 500).unwrap();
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

fn ready(connection: &Connection, claim: &ClaimId, stage: &str) -> Job {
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

/// 模擬 runtime 與 fake harness：啟動 Core 派出的 Ready job，以給定輸出走 production 的 harvest 交易。
fn harvest(
    connection: &Connection,
    job: &Job,
    payload: serde_json::Value,
    candidate: Option<Candidate>,
    evidence: Option<Evidence>,
) {
    assert!(write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime".into(),
        pid: 801,
        process_start_time: 802,
        process_group_id: 803,
        nonce: format!("nonce-{}-{}", job.r#ref.job, job.r#ref.attempt),
    };
    write::launch_job(connection, &job.r#ref, &envelope, 12).unwrap();
    let reserve = facts::load_ledger(connection, &job.claim)
        .unwrap()
        .into_iter()
        .find(|entry| entry.reservation == job.reservation && entry.kind == LedgerKind::Reserve)
        .expect("job reservation");
    let spent = Units(1).min(reserve.amount);
    let record = write::HarvestRecord {
        quality: None,
        job: job.r#ref.clone(),
        result: JobResult {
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
        },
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
    let outcome = write::harvest_job_result_with_usage(connection, &record, None, 13).unwrap();
    assert!(
        matches!(outcome, write::HarvestOutcome::Collected(_)),
        "{outcome:?}"
    );
}

/// 子 claim 的 planner 產出：build（Spec→Candidate）與 unit gate（CurrentCandidate→Evidence）。
fn child_plan(child: &ClaimFacts, parent: &ClaimFacts) -> Plan {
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
        required_closing_operations: Default::default(),
        tasks: Vec::new(),
        planning_risk: template.planning_risk.clone(),
        skill_list_digest: template.skill_list_digest,
    }
}

/// fake harness 的 builder 產出：在 target tip 上提交一個檔案（Git candidate；Blob 見 §11.2 第 8 點回報）。
fn git_candidate(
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

/// gate runner 的產出：以 job 的 candidate 與 gate 定義組 evidence（同 production `build_evidence`）。
fn gate_evidence(connection: &Connection, job: &Job, gate: &str) -> Evidence {
    let facts = facts::load_claim_facts(connection, &job.claim).unwrap();
    let candidate_id = job
        .input
        .candidate_input
        .clone()
        .expect("gate 的受測 candidate");
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == candidate_id)
        .unwrap();
    let gate = facts
        .gates
        .iter()
        .find(|definition| definition.id == GateId::from(gate))
        .unwrap();
    let surfaces = candidate.surfaces(facts.spec.content_digest()).surfaces;
    let subject = EvidenceSubject::Candidate(candidate.id.clone());
    let producer = EvidenceProducer::Gate {
        identity: gate.identity(),
    };
    Evidence::new(
        Evidence {
            id: EvidenceId::from(format!(
                "e-{}",
                &Digest::of(&(&job.r#ref, &subject, &producer, Some(0))).to_string()[..16]
            )),
            claim: job.claim.clone(),
            subject,
            producer,
            criteria: facts
                .spec
                .acceptance_criteria
                .iter()
                .filter(|criterion| {
                    matches!(&criterion.verification, VerificationKind::MachineGate { gate: id } if id == &gate.id)
                })
                .map(|criterion| criterion.id.clone())
                .collect(),
            required_surfaces: surfaces
                .into_iter()
                .filter(|(surface, _)| gate.evidence_surfaces.contains(surface))
                .collect(),
            verdict: thala_domain::agent::gate_verdict_from_exit(Some(0), Vec::new()),
            origin: job.r#ref.clone(),
            provenance: Provenance {
                agent_model: job.agent_model.clone(),
                persona: job.persona,
                workflow_kind: facts.workflow.kind,
                candidate_origin: Some(candidate.lineage.origin.clone()),
            },
            freshness: None,
            accepted: true,
        },
        job.persona,
    )
    .unwrap()
}

fn child_rows(connection: &Connection) -> Vec<(String, String)> {
    connection
        .prepare(
            "SELECT claim_id, child_name FROM claims WHERE parent_claim_id = ?1 ORDER BY claim_id",
        )
        .unwrap()
        .query_map([PARENT], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// 父 claim 的 ChildClaimAuthorized decision：(子 claim id, origin)。
fn spawn_decisions(connection: &Connection) -> Vec<(String, String)> {
    connection
        .prepare(
            "SELECT json_extract(content_json, '$.child_claim_authorized.child'), origin FROM decisions
              WHERE claim_id = ?1 AND kind = 'child_claim_authorized' ORDER BY 1",
        )
        .unwrap()
        .query_map([PARENT], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn hold_rows(connection: &Connection) -> Vec<(String, String, u64)> {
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

fn lane_of(connection: &Connection, claim: &ClaimId) -> Option<String> {
    connection
        .query_row(
            "SELECT lane_id FROM claim_lanes WHERE claim_id = ?1",
            [claim.as_ref()],
            |row| row.get(0),
        )
        .ok()
}

fn questions(connection: &Connection, claim: &ClaimId) -> Vec<Question> {
    facts::load_derived_view(connection, claim)
        .unwrap()
        .map(|view| view.questions)
        .unwrap_or_default()
}

/// F-WF5（§11.2 第 9 點 (a)、第 8 點）。退化會紅：Core 未自動建立子 claim（停在 Ask 或 Blocked）、
/// 子 claim 不是 origin=core 的授權或沒有父 hold、子授權被放寬到含 ship 類操作、非 SatisfyUntilDone
/// 子 claim 結案仍需 FormShipCandidate／Merge。
///
/// candidate 形式：production builder harvest 只收 Git candidate（Blob 產出判 BranchMutation），
/// 依 m5-owner-16 降為 Git candidate。
#[test]
fn s9_multi_producer_integrate_daemon_e2e_core_spawns_children() {
    let mut fixture = RepoFixture::init(false);
    let connection = open_in_memory().unwrap();
    let (parent, lane) = seed(&fixture, &connection);
    let config = m4_fixture_config(&fixture, &parent);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let mut tips = TargetTipWatch::default();
    let children = PRODUCERS.map(|name| ClaimId::from(format!("{PARENT}~{name}")));

    // 主 agent 不提交任何子 claim：Core tick 之前沒有子 claim、spawn 列或 hold。
    assert!(child_rows(&connection).is_empty());
    assert!(hold_rows(&connection).is_empty());

    // (1) 一次 Core tick：依父授權 allowance 自動建立兩個 producer 子 claim。
    tick(&connection, &config, &mut fixture, &mut tips);
    assert_eq!(
        child_rows(&connection),
        [("P~p1".into(), "p1".into()), ("P~p2".into(), "p2".into())],
        "Core 必須自動建立兩個子 claim：{:?}",
        questions(&connection, &parent.claim.id)
    );
    assert_eq!(
        spawn_decisions(&connection),
        [
            ("P~p1".into(), "core".into()),
            ("P~p2".into(), "core".into())
        ]
    );
    assert_eq!(
        facts::load_child_spawns(&connection, &parent.claim.id)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        hold_rows(&connection),
        [
            ("P~p1".into(), "hold".into(), 30),
            ("P~p2".into(), "hold".into(), 30)
        ]
    );
    let after_spawn = facts::load_claim_facts(&connection, &parent.claim.id).unwrap();
    // 父 budget 的 remaining 計入兩筆 hold（另扣父自己已派 job 的 reserve）。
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
    assert!(
        !questions(&connection, &parent.claim.id)
            .iter()
            .any(|question| matches!(question, Question::ApproveChildClaim(_))),
        "allowance 涵蓋的子名稱不得再問主 agent"
    );
    for child in &children {
        assert_eq!(lane_of(&connection, child).as_ref(), Some(&lane));
        // 子授權不寬於父且不含 ship 類 git 操作（§11.2 第 3 點）：本測試不得以放寬子授權取得 done。
        let authorization = facts::load_claim_facts(&connection, child)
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
            assert!(
                !authorization.allowed_git_operations.contains(&kind),
                "{child} 的授權含 {kind:?}"
            );
        }
    }

    // (2) 兩個子 claim 經 fake harness：planner → builder（Git candidate）→ unit gate。
    tick(&connection, &config, &mut fixture, &mut tips);
    for child in &children {
        let job = ready(&connection, child, "planning");
        let facts = facts::load_claim_facts(&connection, child).unwrap();
        let plan = child_plan(&facts, &parent);
        harvest(
            &connection,
            &job,
            serde_json::to_value(&plan).unwrap(),
            None,
            None,
        );
    }
    tick(&connection, &config, &mut fixture, &mut tips);
    for (child, name) in children.iter().zip(PRODUCERS) {
        let job = ready(&connection, child, "build");
        let candidate = git_candidate(&connection, &fixture, &job, &format!("{name}.md"));
        harvest(
            &connection,
            &job,
            serde_json::json!({"status": "ok"}),
            Some(candidate),
            None,
        );
    }
    tick(&connection, &config, &mut fixture, &mut tips);
    for child in &children {
        let job = ready(&connection, child, "unit-gate");
        let evidence = gate_evidence(&connection, &job, "unit");
        harvest(
            &connection,
            &job,
            serde_json::json!({"status": "ok"}),
            None,
            Some(evidence),
        );
    }
    // 子 claim 未結案：hold 不得結算。
    tick(&connection, &config, &mut fixture, &mut tips);
    assert!(hold_rows(&connection)
        .iter()
        .all(|(_, kind, _)| kind == "hold"));

    // (3) §11.2 第 8 點：非 SatisfyUntilDone 子 claim 的結案不得需要 Merge（子授權不含 ship 類操作）。
    for _ in 0..3 {
        tick(&connection, &config, &mut fixture, &mut tips);
    }
    let pending: Vec<_> = children
        .iter()
        .filter_map(|child| {
            let facts = facts::load_claim_facts(&connection, child).unwrap();
            (!matches!(facts.claim.closure, Some(Closure::Done(_)))).then(|| {
                (
                    child.clone(),
                    facts::load_derived_view(&connection, child)
                        .unwrap()
                        .map(|view| view.rendered.actions),
                    questions(&connection, child),
                )
            })
        })
        .collect();
    assert!(
        pending.is_empty(),
        "§11.2 第 8 點：子 claim 未以 done 結案，結案路徑仍需 FormShipCandidate／Merge，\
         而子授權不含（不得放寬，記 §14.6 交編排者裁決）：{pending:?}"
    );
}
