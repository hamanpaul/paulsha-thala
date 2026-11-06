//! proptest 生成器（§2.3 `strategies.rs`）：`arb_workflow`、`arb_open_claim_facts`（六種具名子策略）、
//! `arb_legal_evolution`、`arb_provenance`、`arb_fence_events`。
//!
//! 生成器只產出可達狀態：facts 皆經 `builders::assert_facts_well_formed` 的不變式檢查
//! （spec／workflow 有效、plan 非 Invalid、evidence 與 ship candidate 指向存在的 candidate）。

use std::collections::BTreeSet;

use proptest::collection::vec;
use proptest::prelude::*;

use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::candidate::{CandidateOrigin, Surface};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
    Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CandidateId, ChildName, ClaimId, CommitId, EvidenceId, JobId,
    LedgerEntryId, OperationId, ReservationId, Seq, ShipCandidateId, StageId, WorktreeId,
};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::persona::Persona;
use thala_domain::plan::PlanTask;
use thala_domain::replacement_fence::FenceEvent;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::workflow::{
    ArtifactEvidenceBinding, BindingSource, ChildClaimDeclaration, ComparisonSchedule, FanIn,
    FanInSet, KindParams, ProducerInput, ProducerOutput, ProducerRole, SelectionContract, Workflow,
    WorkflowKind,
};
use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};

use crate::builders::{
    builder_model, reviewer_model, satisfy_until_done_workflow, ClaimFactsBuilder,
};

const WORKFLOW_KINDS: [WorkflowKind; 6] = [
    WorkflowKind::ClassifyChildren,
    WorkflowKind::MultiProducerIntegrate,
    WorkflowKind::CrossValidation,
    WorkflowKind::GenerateSelect,
    WorkflowKind::CompareTournament,
    WorkflowKind::SatisfyUntilDone,
];

fn criterion(value: &str) -> thala_domain::ids::AcceptanceCriterionId {
    thala_domain::ids::AcceptanceCriterionId::from(value)
}

fn producer(
    name: &str,
    persona: Persona,
    input: ProducerInput,
    output: ProducerOutput,
) -> ProducerRole {
    ProducerRole {
        name: name.to_owned(),
        persona,
        input,
        output,
    }
}

/// 依 kind 序號產生一個有效的 workflow 樣板（不含 runtime 欄位；identity 由內容決定）。
fn workflow_template(
    kind: usize,
    version: u32,
    reviews: u8,
    generators: u8,
    schedule: usize,
) -> Workflow {
    let kind = kind % WORKFLOW_KINDS.len();
    let child_workflow = satisfy_until_done_workflow().identity();
    match kind {
        0 => Workflow {
            kind: WorkflowKind::ClassifyChildren,
            version,
            producers: vec![producer(
                "classifier",
                Persona::Planner,
                ProducerInput::Spec,
                ProducerOutput::Plan,
            )],
            children: vec![
                ChildClaimDeclaration {
                    name: ChildName::from("child-a"),
                    workflow: child_workflow.clone(),
                    spec_template: "template-a".to_owned(),
                },
                ChildClaimDeclaration {
                    name: ChildName::from("child-b"),
                    workflow: child_workflow,
                    spec_template: "template-b".to_owned(),
                },
            ],
            fan_in: FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Children]),
            },
            params: KindParams::ClassifyChildren {
                classifier: "classifier".to_owned(),
            },
            bindings: vec![
                ArtifactEvidenceBinding {
                    from: BindingSource::Child(ChildName::from("child-a")),
                    satisfies: vec![criterion("AC-1")],
                },
                ArtifactEvidenceBinding {
                    from: BindingSource::Child(ChildName::from("child-b")),
                    satisfies: vec![criterion("AC-2")],
                },
            ],
        },
        1 => {
            let integrator_input = if schedule == 0 {
                ProducerInput::AllProducers
            } else {
                ProducerInput::CandidateOf("p1".to_owned())
            };
            Workflow {
                kind: WorkflowKind::MultiProducerIntegrate,
                version,
                producers: vec![
                    producer(
                        "p1",
                        Persona::Builder,
                        ProducerInput::Spec,
                        ProducerOutput::Candidate,
                    ),
                    producer(
                        "p2",
                        Persona::Builder,
                        ProducerInput::Spec,
                        ProducerOutput::Candidate,
                    ),
                    producer(
                        "integrator",
                        Persona::Builder,
                        integrator_input,
                        ProducerOutput::Candidate,
                    ),
                ],
                children: Vec::new(),
                fan_in: FanIn::AllOf {
                    of: BTreeSet::from([FanInSet::Producers]),
                },
                params: KindParams::MultiProducerIntegrate {
                    integrator: "integrator".to_owned(),
                },
                bindings: vec![ArtifactEvidenceBinding {
                    from: BindingSource::Producer("integrator".to_owned()),
                    satisfies: vec![criterion("AC-1")],
                }],
            }
        }
        2 => Workflow {
            kind: WorkflowKind::CrossValidation,
            version,
            producers: vec![
                producer(
                    "build",
                    Persona::Builder,
                    ProducerInput::Spec,
                    ProducerOutput::Candidate,
                ),
                producer(
                    "review",
                    Persona::Reviewer,
                    ProducerInput::CandidateOf("build".to_owned()),
                    ProducerOutput::Review,
                ),
            ],
            children: Vec::new(),
            fan_in: FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Reviews]),
            },
            params: KindParams::CrossValidation {
                required_independent_reviews: reviews.max(2),
                independence:
                    thala_domain::authorization::IndependenceRequirement::DifferentAgentModel,
            },
            bindings: vec![ArtifactEvidenceBinding {
                from: BindingSource::Producer("review".to_owned()),
                satisfies: vec![criterion("AC-1")],
            }],
        },
        3 => Workflow {
            kind: WorkflowKind::GenerateSelect,
            version,
            producers: vec![
                producer(
                    "gen",
                    Persona::Builder,
                    ProducerInput::Spec,
                    ProducerOutput::Candidate,
                ),
                producer(
                    "select",
                    Persona::Reviewer,
                    ProducerInput::AllProducers,
                    ProducerOutput::Review,
                ),
            ],
            children: Vec::new(),
            fan_in: FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Producers]),
            },
            params: KindParams::GenerateSelect {
                generators: generators.max(1),
                selection: SelectionContract {
                    selector: "select".to_owned(),
                    criteria: vec![criterion("AC-1")],
                },
            },
            bindings: vec![ArtifactEvidenceBinding {
                from: BindingSource::Producer("select".to_owned()),
                satisfies: vec![criterion("AC-1")],
            }],
        },
        4 => Workflow {
            kind: WorkflowKind::CompareTournament,
            version,
            producers: vec![
                producer(
                    "gen",
                    Persona::Builder,
                    ProducerInput::Spec,
                    ProducerOutput::Candidate,
                ),
                producer(
                    "compare",
                    Persona::Reviewer,
                    ProducerInput::AllProducers,
                    ProducerOutput::Review,
                ),
            ],
            children: Vec::new(),
            fan_in: FanIn::AllOf {
                of: BTreeSet::from([FanInSet::Reviews]),
            },
            params: KindParams::CompareTournament {
                comparisons: if schedule == 0 {
                    ComparisonSchedule::RoundRobin
                } else {
                    ComparisonSchedule::SingleElimination
                },
            },
            bindings: vec![ArtifactEvidenceBinding {
                from: BindingSource::Producer("compare".to_owned()),
                satisfies: vec![criterion("AC-2")],
            }],
        },
        _ => {
            let mut workflow = satisfy_until_done_workflow();
            workflow.version = version;
            workflow
        }
    }
}

/// 任意有效的 workflow（六種 kind 之一，版本與參數隨機）。
pub fn arb_workflow() -> BoxedStrategy<Workflow> {
    (0usize..6, 1u32..=3, 2u8..=4, 1u8..=3, 0usize..2)
        .prop_map(|(kind, version, reviews, generators, schedule)| {
            workflow_template(kind, version, reviews, generators, schedule)
        })
        .boxed()
}

/// 子策略 1：定義失效（spec／authorization 的 latest version 超前於 claim 所綁定的版本）。
pub fn arb_definition_invalid() -> BoxedStrategy<ClaimFacts> {
    (1u32..=3, 1u32..=3)
        .prop_map(|(spec_bump, auth_bump)| {
            let mut facts = ClaimFactsBuilder::scenario_a();
            facts.spec_latest_version += spec_bump;
            facts.authorization_latest_version += auth_bump;
            facts
        })
        .boxed()
}

/// 子策略 2：evidence 全部 NotApplicable（產出當下的 surface 值與現行不同）。
pub fn arb_all_evidence_not_applicable() -> BoxedStrategy<ClaimFacts> {
    (1u64..=1000)
        .prop_map(|salt| {
            let mut facts = ClaimFactsBuilder::scenario_a();
            for evidence in &mut facts.evidence {
                for value in evidence.required_surfaces.values_mut() {
                    *value = Digest::of(&("stale-surface", salt));
                }
            }
            facts
        })
        .boxed()
}

/// 子策略 3：budget 為 0（claim 範圍預算上限 0，且無任何 settle）。
pub fn arb_zero_budget() -> BoxedStrategy<ClaimFacts> {
    (1u32..=1000)
        .prop_map(|n| {
            let mut facts = ClaimFactsBuilder::scenario_b();
            let claim = facts.claim.id.clone();
            let budget = Budget::new(
                BudgetId::from(format!("budget-{n}")),
                BudgetScope::Claim,
                BudgetOwner::Claim(claim),
                Units(0),
            )
            .expect("claim-scope budget with claim owner");
            facts.budgets.push(budget);
            facts
        })
        .boxed()
}

/// 子策略 4：授權空集合（沒有任何可用 agent+model，也沒有任何允許的 git 操作）。
pub fn arb_empty_authorization() -> BoxedStrategy<ClaimFacts> {
    Just(())
        .prop_map(|()| {
            let mut facts = ClaimFactsBuilder::scenario_a();
            facts.authorization.allowed_agent_models.clear();
            facts.authorization.allowed_git_operations.clear();
            facts
        })
        .boxed()
}

/// 子策略 5：8 輪 adversarial review 用完（移除原 AC-2 Pass 審查後，8 筆 accepted reviewer evidence 全數 Fail）。
pub fn arb_eight_rounds_exhausted() -> BoxedStrategy<ClaimFacts> {
    (1u32..=3)
        .prop_map(|repair_seed| {
            let mut facts = ClaimFactsBuilder::scenario_a();
            let template = facts
                .evidence
                .iter()
                .find(|evidence| evidence.criteria.contains(&criterion("AC-2")))
                .cloned()
                .expect("scenario_a carries a review evidence");
            // 移除 scenario_a 原有的 AC-2 Pass 審查，使「8 筆 accepted reviewer evidence 全 Fail」成立。
            facts
                .evidence
                .retain(|evidence| !evidence.criteria.contains(&criterion("AC-2")));
            for round in 1..=8u32 {
                let mut failed: Evidence = template.clone();
                failed.id = thala_domain::ids::EvidenceId::from(format!("ev-review-round-{round}"));
                failed.producer = thala_domain::evidence::EvidenceProducer::Reviewer { round };
                failed.origin = JobRef {
                    job: JobId::from(format!("job-review-{round}")),
                    attempt: 1,
                };
                failed.verdict = EvidenceVerdict::Fail {
                    findings: vec![Finding {
                        id: format!("finding-{round}-{repair_seed}"),
                        disposition: FindingDisposition::Repair,
                    }],
                };
                let failed = Evidence::new(failed, Persona::Reviewer)
                    .expect("reviewer-origin evidence is accepted");
                facts.evidence.push(failed);
            }
            facts
        })
        .boxed()
}

/// 子策略 6：running job＋late result（目前 attempt 仍在執行，舊 attempt 的結果晚到）。
pub fn arb_running_job_late_result() -> BoxedStrategy<ClaimFacts> {
    (1u64..=1000)
        .prop_map(|pid| {
            let mut facts = ClaimFactsBuilder::scenario_a();
            facts
                .evidence
                .retain(|evidence| !evidence.criteria.contains(&criterion("AC-1")));
            facts.authorization.allowed_agent_models.clear();
            let candidate = facts.candidates[0].id.clone();
            let plan = facts.plan.as_ref().expect("scenario_a has a plan");
            let stage = plan
                .stages
                .iter()
                .find(|stage| stage.id == StageId::from("unit-gate"))
                .expect("scenario_a has the unit-gate stage")
                .clone();
            let input = InputManifest {
                skill_list_digest: plan.skill_list_digest,
                required_skill_digests: stage.required_skill_digests.clone(),
                seed_inputs: Default::default(),
                candidate_input: Some(candidate),
                ship_candidate_input: None,
                memory_bundle: None,

                expected_build: None,
                child_inputs: Default::default(),
            };
            let old_envelope = RuntimeEnvelope {
                runtime_instance_id: "runtime-old".to_owned(),
                pid,
                process_start_time: 42,
                process_group_id: pid,
                nonce: "nonce-old-attempt".to_owned(),
            };
            let job_id = JobId::from("job-unit-gate-running");
            let old_job_ref = JobRef {
                job: job_id.clone(),
                attempt: 1,
            };
            facts.jobs.push(Job {
                r#ref: old_job_ref.clone(),
                claim: facts.claim.id.clone(),
                stage: stage.id.clone(),
                persona: stage.persona,
                agent_model: reviewer_model(),
                shell: Shell::Bash,
                stage_contract_digest: stage.contract_digest(),
                input: input.clone(),
                reservation: ReservationId::from("reservation-unit-gate-old"),
                generation: 1,
                state: JobState::Terminal { collected: true },
                last_runtime_envelope: Some(old_envelope.clone()),
                current: false,
            });
            let current_envelope = RuntimeEnvelope {
                runtime_instance_id: facts.current_runtime_instance_id.clone(),
                pid: pid.saturating_add(1),
                process_start_time: 43,
                process_group_id: pid.saturating_add(1),
                nonce: "nonce-running-attempt".to_owned(),
            };
            let running_ref = JobRef {
                job: job_id,
                attempt: 2,
            };
            facts.jobs.push(Job {
                r#ref: running_ref.clone(),
                claim: facts.claim.id.clone(),
                stage: stage.id.clone(),
                persona: stage.persona,
                agent_model: reviewer_model(),
                shell: Shell::Bash,
                stage_contract_digest: stage.contract_digest(),
                input: input.clone(),
                reservation: ReservationId::from("reservation-unit-gate-running"),
                generation: 1,
                state: JobState::Launched(current_envelope.clone()),
                last_runtime_envelope: Some(current_envelope),
                current: true,
            });
            let budget_id = BudgetId::from("claim-budget-running");
            facts.budgets.push(
                Budget::new(
                    budget_id.clone(),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(facts.claim.id.clone()),
                    Units(1),
                )
                .expect("claim budget matches its owner"),
            );
            facts.ledger.push(LedgerEntry {
                id: LedgerEntryId::from("running-job-reservation"),
                budget: budget_id,
                reservation: ReservationId::from("reservation-unit-gate-running"),
                kind: LedgerKind::Reserve,
                amount: Units(1),
                job: None,
                settlement_key: None,
                seq: Seq(facts.observed_seq.0 + 1),
            });
            facts.pending_results.push(JobResult {
                binding: JobResultBinding {
                    job: old_job_ref,
                    stage_contract_digest: Digest::of("late-old-stage-contract"),
                    input_manifest_digest: input.digest(),
                    runtime_instance_id: old_envelope.runtime_instance_id,
                    resolved_agent_model: reviewer_model(),

                    actual_build: None,
                },
                outcome: JobOutcome::Failed(FailureClass::Timeout),
                used_skills: Vec::new(),
                result_seq: Seq(facts.observed_seq.0 + 2),

                terminal_exit: None,
            });
            facts
        })
        .boxed()
}

/// 六種具名子策略的並集（§11 A `s7_2_next_step_nonempty` 的輸入）。
pub fn arb_open_claim_facts() -> BoxedStrategy<ClaimFacts> {
    prop_oneof![
        arb_definition_invalid(),
        arb_all_evidence_not_applicable(),
        arb_zero_budget(),
        arb_empty_authorization(),
        arb_eight_rounds_exhausted(),
        arb_running_job_late_result(),
    ]
    .boxed()
}

/// 合法演進（不改變 authority）：PlanRevisionSamePins、PrCreated、Archived、PrSnapshotUpdated 之一。
pub type LegalEvolution = fn(ClaimFacts) -> ClaimFacts;

fn next_seq(facts: &mut ClaimFacts) -> Seq {
    facts.observed_seq = Seq(facts.observed_seq.0 + 1);
    facts.observed_seq
}

/// 重新勾選 tasks 並把 plan 升為新 revision；stages／gate pins／mapping 不變。
pub fn plan_revision_same_pins(mut facts: ClaimFacts) -> ClaimFacts {
    next_seq(&mut facts);
    if let Some(plan) = facts.plan.as_mut() {
        plan.revision += 1;
        plan.tasks = vec![PlanTask {
            text: "checked item".to_owned(),
            done: true,
        }];
    }
    facts
}

fn git_operation(facts: &mut ClaimFacts, kind: GitOperationKind, result: GitOperationResult) {
    let seq = next_seq(facts);
    facts.git_operations.push(GitOperation {
        id: OperationId::from(format!("op-{kind:?}-{}", seq.0)),
        claim: facts.claim.id.clone(),
        kind,
        expected_source: None,
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: seq,
        result: Some(result),
    });
}

/// 建立 PR 成功（PR 編號寫入紀錄，claim id／authority 不變）。
pub fn pr_created(mut facts: ClaimFacts) -> ClaimFacts {
    let completed = Seq(facts.observed_seq.0 + 1);
    git_operation(
        &mut facts,
        GitOperationKind::CreatePullRequest,
        GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: Some(7),
            archive: None,
            completed_seq: completed,

            resync: None,
        },
    );
    facts
}

/// Archive 成功。
pub fn archived(mut facts: ClaimFacts) -> ClaimFacts {
    let completed = Seq(facts.observed_seq.0 + 1);
    git_operation(
        &mut facts,
        GitOperationKind::Archive,
        GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            archive: None,
            completed_seq: completed,

            resync: None,
        },
    );
    facts
}

/// PR snapshot 更新（reviews／comments／head 改變，authority 不變）。
pub fn pr_snapshot_updated(mut facts: ClaimFacts) -> ClaimFacts {
    let seq = next_seq(&mut facts);
    let snapshot = Snapshot::new(
        SnapshotKind::PullRequest,
        seq,
        SnapshotBody::PullRequest {
            number: 7,
            head: CommitId::from(format!("head-{}", seq.0)),
            reviews: vec![format!("review-{}", seq.0)],
            comments: vec![format!("comment-{}", seq.0)],
            state: "open".to_owned(),
        },
    )
    .expect("pull request snapshot matches its kind");
    facts.snapshots.insert(SnapshotKind::PullRequest, snapshot);
    facts
}

/// 任意長度 0..=6 的合法演進序列。
pub fn arb_legal_evolution() -> BoxedStrategy<Vec<LegalEvolution>> {
    vec(
        prop_oneof![
            Just(plan_revision_same_pins as LegalEvolution),
            Just(pr_created as LegalEvolution),
            Just(archived as LegalEvolution),
            Just(pr_snapshot_updated as LegalEvolution),
        ],
        0..=6,
    )
    .boxed()
}

/// 任意 provenance（persona、workflow kind、agent model、candidate origin 皆隨機；V3 的變異來源）。
pub fn arb_provenance() -> BoxedStrategy<Provenance> {
    (0usize..3, 0usize..6, 0usize..2, 0usize..7, any::<u32>())
        .prop_map(|(persona, kind, model, origin, seed)| {
            let persona = [Persona::Planner, Persona::Builder, Persona::Reviewer][persona];
            let agent_model: AgentModel = if model == 0 {
                builder_model()
            } else {
                reviewer_model()
            };
            let candidate = CandidateId::from(format!("candidate-{seed}"));
            let candidate_origin = match origin {
                0 => None,
                1 => Some(CandidateOrigin::Imported),
                2 => Some(CandidateOrigin::Archive { from: candidate }),
                3 => Some(CandidateOrigin::Resync {
                    from: candidate,
                    new_base: CommitId::from(format!("base-{seed}")),
                }),
                4 => Some(CandidateOrigin::ConflictResolution {
                    from: candidate,
                    ship_candidate: ShipCandidateId::from(format!("ship-{seed}")),
                }),
                5 => Some(CandidateOrigin::ChildOutput(ClaimId::from(format!(
                    "child-{seed}"
                )))),
                _ => Some(CandidateOrigin::JobOutput(JobRef {
                    job: JobId::from(format!("job-{seed}")),
                    attempt: 1,
                })),
            };
            Provenance {
                agent_model,
                persona,
                workflow_kind: WORKFLOW_KINDS[kind],
                candidate_origin,
            }
        })
        .boxed()
}

/// Generate legal worktree lifecycle histories, including direct retirement of an Intended row.
pub fn arb_worktree_events() -> BoxedStrategy<WorktreeRecord> {
    (0u32..10_000, vec(0u8..4, 0..=12))
        .prop_map(|(seed, attempted_events)| {
            let intent = WorktreeIntent {
                id: WorktreeId(format!("worktree-{seed}")),
                job: JobRef {
                    job: JobId::from(format!("job-{seed}")),
                    attempt: 1,
                },
                claim: ClaimId::from("claim-worktree-events"),
                path: format!("/tmp/worktree-{seed}"),
                branch: None,
                temp_ref: None,
            };
            let mut record = WorktreeRecord {
                intent,
                events: Vec::new(),
            }
            .apply(Seq(1), WorktreeEvent::Intended)
            .expect("intent starts a legal lifecycle");
            for (index, choice) in attempted_events.into_iter().enumerate() {
                let event = match choice {
                    0 => WorktreeEvent::Created,
                    1 => WorktreeEvent::Deleted,
                    2 => WorktreeEvent::CleanupFailed {
                        reason: format!("cleanup-{seed}-{index}"),
                    },
                    _ => WorktreeEvent::Intended,
                };
                if let Ok(updated) = record.apply(Seq(index as u64 + 2), event) {
                    record = updated;
                }
            }
            record
        })
        .boxed()
}

/// Generate accepted Preferred evidence over an ordered, non-degenerate candidate pair.
pub fn arb_candidate_pair_evidence() -> BoxedStrategy<Evidence> {
    (0u32..10_000, any::<bool>())
        .prop_map(|(seed, right_wins)| {
            let left = CandidateId::from(format!("candidate-{seed}-a"));
            let right = CandidateId::from(format!("candidate-{seed}-b"));
            let winner = if right_wins {
                right.clone()
            } else {
                left.clone()
            };
            Evidence::new(
                Evidence {
                    id: EvidenceId::from(format!("pair-evidence-{seed}")),
                    claim: ClaimId::from("claim-candidate-pair"),
                    subject: EvidenceSubject::CandidatePair { left, right },
                    producer: EvidenceProducer::Reviewer { round: 1 },
                    criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-pair")]),
                    required_surfaces: std::collections::BTreeMap::<Surface, Digest>::new(),
                    verdict: EvidenceVerdict::Preferred { winner },
                    origin: JobRef {
                        job: JobId::from(format!("review-pair-{seed}")),
                        attempt: 1,
                    },
                    provenance: Provenance {
                        agent_model: reviewer_model(),
                        persona: Persona::Reviewer,
                        workflow_kind: WorkflowKind::CompareTournament,
                        candidate_origin: Some(CandidateOrigin::Imported),
                    },
                    freshness: None,
                    accepted: true,
                },
                Persona::Reviewer,
            )
            .expect("reviewer evidence is valid")
        })
        .boxed()
}

fn arb_fence_event() -> BoxedStrategy<FenceEvent> {
    prop_oneof![
        Just(FenceEvent::AuthorityScan),
        (0u8..3).prop_map(|i| FenceEvent::LegacyCreateClaim {
            id: format!("legacy-{i}"),
            by: "legacy-writer".to_owned(),
        }),
        Just(FenceEvent::Establish),
        Just(FenceEvent::StopLegacy),
        (0u8..2).prop_map(|i| FenceEvent::WriterWrite {
            writer: format!("w{i}"),
        }),
        (0u8..2).prop_map(|i| FenceEvent::WriterRestart {
            writer: format!("w{i}"),
        }),
        (0u8..2).prop_map(|i| FenceEvent::WriterStopped {
            writer: format!("w{i}"),
        }),
        Just(FenceEvent::AttemptSettled),
        Just(FenceEvent::GitOpReconciled),
        Just(FenceEvent::RequestDestructiveDelete),
    ]
    .boxed()
}

/// 長度 0..=`max` 的 fence 事件序列（C9 bounded model-check 的輸入）。
pub fn arb_fence_events(max: usize) -> BoxedStrategy<Vec<FenceEvent>> {
    vec(arb_fence_event(), 0..=max).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builders::{assert_facts_well_formed, ClaimFactsBuilder};
    use proptest::test_runner::TestRunner;
    use thala_domain::claim::Claim;
    use thala_domain::evidence::{
        evidence_applicability, Applicability, EvidenceSubject, NotApplicableReason,
    };
    use thala_domain::replacement_fence::{fence_apply, ReplacementFence};

    #[test]
    fn worktree_event_strategy_keeps_created_and_deleted_exclusive() {
        let mut runner = TestRunner::default();
        for _ in 0..64 {
            let record = arb_worktree_events()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(!(record.is_created() && record.is_deleted()));
            let replayed = record.events.iter().fold(
                WorktreeRecord {
                    intent: record.intent.clone(),
                    events: Vec::new(),
                },
                |state, (seq, event)| state.apply(*seq, event.clone()).unwrap(),
            );
            assert_eq!(
                replayed, record,
                "generated events are a valid arbitrary history"
            );
            let mut facts = ClaimFactsBuilder::t0();
            let mut fact_record = record;
            fact_record.intent.claim = facts.claim.id.clone();
            fact_record.intent.job = facts.jobs[0].r#ref.clone();
            facts.worktrees.push(fact_record);
            assert_facts_well_formed(&facts);
        }
    }

    #[test]
    fn candidate_pair_strategy_emits_ordered_preferred_subjects() {
        let mut runner = TestRunner::default();
        for _ in 0..64 {
            let evidence = arb_candidate_pair_evidence()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let EvidenceSubject::CandidatePair { left, right } = &evidence.subject else {
                panic!("pair subject expected")
            };
            assert!(left < right);
            assert!(
                matches!(&evidence.verdict, EvidenceVerdict::Preferred { winner } if winner == left || winner == right)
            );
            let mut facts = ClaimFactsBuilder::new("claim-candidate-pair").build();
            let left_candidate = thala_domain::candidate::Candidate::new(
                facts.claim.id.clone(),
                thala_domain::candidate::CandidateIdentity::Git {
                    tree: thala_domain::ids::TreeId::from("pair-left-tree"),
                    base: thala_domain::ids::CommitId::from("T0"),
                    work_diff: thala_domain::ids::WorkDiffId::from("pair-left-diff"),
                },
                facts.spec.version,
                thala_domain::candidate::Lineage {
                    parent: None,
                    origin: CandidateOrigin::Imported,
                },
                None,
            );
            let right_candidate = thala_domain::candidate::Candidate::new(
                facts.claim.id.clone(),
                thala_domain::candidate::CandidateIdentity::Git {
                    tree: thala_domain::ids::TreeId::from("pair-right-tree"),
                    base: thala_domain::ids::CommitId::from("T0"),
                    work_diff: thala_domain::ids::WorkDiffId::from("pair-right-diff"),
                },
                facts.spec.version,
                thala_domain::candidate::Lineage {
                    parent: None,
                    origin: CandidateOrigin::Imported,
                },
                None,
            );
            let (pair_left, pair_right) = if left_candidate.id < right_candidate.id {
                (left_candidate.id.clone(), right_candidate.id.clone())
            } else {
                (right_candidate.id.clone(), left_candidate.id.clone())
            };
            let pair_evidence = Evidence {
                id: evidence.id,
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::CandidatePair {
                    left: pair_left.clone(),
                    right: pair_right.clone(),
                },
                verdict: EvidenceVerdict::Preferred { winner: pair_left },
                ..evidence
            };
            facts.candidates.extend([left_candidate, right_candidate]);
            facts.evidence.push(pair_evidence);
            assert_facts_well_formed(&facts);
        }
    }

    #[test]
    fn development_m2_builder_loads_its_plan_fixture() {
        let facts = ClaimFactsBuilder::development_m2().build();
        assert_facts_well_formed(&facts);
        let plan = facts.plan.as_ref().unwrap();
        assert_eq!(plan.revision, 1);
        assert!(plan.stages.iter().any(|stage| {
            stage.id == StageId::from("conventions-gate")
                && stage.persona == Persona::Reviewer
                && stage.inputs == [thala_domain::plan::StageInput::ShipCandidate]
                && stage.outputs
                    == [thala_domain::plan::StageOutput::Evidence {
                        gate: thala_domain::ids::GateId::from("conventions"),
                    }]
        }));
        assert!(plan.stages.iter().any(|stage| {
            stage.id == StageId::from("preflight-ci-gate")
                && stage.persona == Persona::Reviewer
                && stage.inputs == [thala_domain::plan::StageInput::ShipCandidate]
                && stage.outputs
                    == [thala_domain::plan::StageOutput::Evidence {
                        gate: thala_domain::ids::GateId::from("preflight-ci"),
                    }]
        }));
        let review = plan
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        assert!(review.required_skill_names.contains("paulsha-conventions"));
        let skills = match &facts.snapshots[&SnapshotKind::SkillList].body {
            SnapshotBody::SkillList(list) => list,
            _ => panic!("development_m2 must carry its skill list"),
        };
        let conventions_skill = skills
            .entries
            .iter()
            .find(|entry| entry.name == "paulsha-conventions")
            .unwrap();
        assert!(review
            .required_skill_digests
            .contains(&conventions_skill.digest));
        assert!(thala_domain::plan::validate_plan_against_gates(
            plan,
            None,
            &facts.gates,
            &facts.gate_sources,
            &|_| true,
            skills,
            &facts.spec,
            &facts.workflow,
        )
        .is_ok());
        for gate_id in ["conventions", "preflight-ci"] {
            let gate = facts
                .gates
                .iter()
                .find(|gate| gate.id == thala_domain::ids::GateId::from(gate_id))
                .unwrap();
            assert!(gate.ship_required);
            assert_eq!(
                gate.evidence_surfaces,
                BTreeSet::from([Surface::IntegrationTree, Surface::Base, Surface::Spec,])
            );
            assert_eq!(
                facts.gate_sources.get(&gate.identity()),
                Some(&facts.merge_queue.current_tip)
            );
            let expected_paths = match gate_id {
                "conventions" => BTreeSet::from([
                    ".project-policy.yml".to_owned(),
                    "scripts/gates.sh".to_owned(),
                ]),
                "preflight-ci" => BTreeSet::from([".github/workflows/".to_owned()]),
                _ => unreachable!(),
            };
            assert_eq!(gate.implementation_paths, expected_paths);
            assert!(plan.gate_pins.iter().any(|pin| pin.gate == gate.id));
            assert!(facts.spec.acceptance_criteria.iter().any(|criterion| {
                matches!(
                    &criterion.verification,
                    thala_domain::spec::VerificationKind::MachineGate { gate: id }
                        if id == &gate.id
                )
            }));
        }
        assert_eq!(
            plan.required_closing_operations,
            BTreeSet::from([
                GitOperationKind::Archive,
                GitOperationKind::DeleteBranch,
                GitOperationKind::CreateCandidateRef,
            ])
        );
    }

    /// 依現行 candidate 的 surfaces 與 gate pins 重新判定一筆 evidence 的 applicability。
    fn applicability_now(facts: &ClaimFacts, evidence: &Evidence) -> Applicability {
        let candidate = facts
            .candidates
            .iter()
            .find(|c| EvidenceSubject::Candidate(c.id.clone()) == evidence.subject)
            .expect("evidence subject must be an existing candidate");
        let current = candidate.surfaces(facts.spec.content_digest());
        let pins: Vec<_> = facts
            .plan
            .as_ref()
            .map(|plan| plan.gate_pins.iter().map(|pin| pin.identity()).collect())
            .unwrap_or_default();
        evidence_applicability(evidence, &evidence.subject, &current, &pins)
    }

    proptest! {
        #[test]
        fn named_definition_invalid_facts_are_well_formed(facts in arb_definition_invalid()) {
            assert_facts_well_formed(&facts);
            // 語意：spec 或授權的 latest 版本超前於 claim 所綁定的版本（定義失效）。
            prop_assert!(facts.spec_latest_version > facts.claim.spec.version);
            prop_assert!(facts.authorization_latest_version > facts.claim.authorization_version);
        }

        #[test]
        fn named_all_evidence_not_applicable_facts_are_well_formed(facts in arb_all_evidence_not_applicable()) {
            assert_facts_well_formed(&facts);
            // 語意：每筆 evidence 都因 surface 已變而判定為 NotApplicable（不是 NotAccepted／SubjectMismatch）。
            prop_assert!(!facts.evidence.is_empty());
            for evidence in &facts.evidence {
                let verdict = applicability_now(&facts, evidence);
                prop_assert!(
                    matches!(
                        verdict,
                        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(_))
                    ),
                    "evidence {} expected SurfaceChanged, got {:?}",
                    evidence.id,
                    verdict
                );
            }
        }

        #[test]
        fn named_zero_budget_facts_are_well_formed(facts in arb_zero_budget()) {
            assert_facts_well_formed(&facts);
            prop_assert_eq!(facts.budgets.len(), 1);
            // 語意：claim 範圍預算上限為 0，且尚無任何 ledger 紀錄（沒有 settle）。
            let budget = &facts.budgets[0];
            prop_assert_eq!(budget.limit, Units(0));
            prop_assert_eq!(budget.scope, BudgetScope::Claim);
            prop_assert!(
                matches!(&budget.owner, BudgetOwner::Claim(id) if *id == facts.claim.id),
                "budget must be owned by the claim"
            );
            prop_assert!(facts.ledger.is_empty());
        }

        #[test]
        fn named_empty_authorization_facts_are_well_formed(facts in arb_empty_authorization()) {
            assert_facts_well_formed(&facts);
            // 語意：沒有任何可用 agent+model，也沒有任何允許的 git 操作。
            prop_assert!(facts.authorization.allowed_agent_models.is_empty());
            prop_assert!(facts.authorization.allowed_git_operations.is_empty());
        }

        #[test]
        fn named_eight_rounds_exhausted_facts_are_well_formed(facts in arb_eight_rounds_exhausted()) {
            assert_facts_well_formed(&facts);
            let fails = facts
                .evidence
                .iter()
                .filter(|e| matches!(e.verdict, EvidenceVerdict::Fail { .. }))
                .count();
            prop_assert_eq!(fails, 8);
            let reviewer_evidence: Vec<_> = facts
                .evidence
                .iter()
                .filter(|e| matches!(e.producer, thala_domain::evidence::EvidenceProducer::Reviewer { .. }))
                .collect();
            prop_assert_eq!(reviewer_evidence.len(), 8);
            let all_fail = reviewer_evidence
                .iter()
                .all(|e| matches!(e.verdict, EvidenceVerdict::Fail { .. }));
            prop_assert!(all_fail, "every reviewer evidence must be Fail");
            // 語意：失敗次數恰等於授權的 adversarial review 上限（用完），且 AC-2 沒有任何採信的 Pass。
            prop_assert_eq!(fails as u32, facts.authorization.adversarial_review_limit);
            let accepted_ac2_pass = facts.evidence.iter().any(|e| {
                e.accepted
                    && matches!(e.verdict, EvidenceVerdict::Pass)
                    && e.criteria.contains(&criterion("AC-2"))
            });
            prop_assert!(!accepted_ac2_pass, "no accepted AC-2 Pass may remain");
        }

        #[test]
        fn named_running_job_late_result_facts_are_well_formed(facts in arb_running_job_late_result()) {
            assert_facts_well_formed(&facts);
            prop_assert_eq!(facts.jobs.len(), 3);
            prop_assert_eq!(facts.pending_results.len(), 1);
            // 語意：目前 attempt 仍在執行（Launched），晚到的結果屬於較舊的 attempt。
            let source_job = match &facts.candidates[0].lineage.origin {
                CandidateOrigin::JobOutput(job) => job,
                _ => unreachable!("fixture candidate was produced by a builder job"),
            };
            prop_assert!(facts.jobs.iter().any(|job| &job.r#ref == source_job));
            let plan = facts.plan.as_ref().expect("fixture contains its plan");
            let stage = plan.stages.iter()
                .find(|stage| stage.id == StageId::from("unit-gate"))
                .expect("fixture contains its unit-gate stage");
            let running = facts.jobs.iter().find(|job| {
                job.current && job.r#ref.job == JobId::from("job-unit-gate-running")
            }).expect("fixture contains its current running job");
            let late = &facts.pending_results[0];
            prop_assert!(matches!(running.state, JobState::Launched(_)));
            prop_assert!(running.current);
            prop_assert_eq!(&running.stage, &stage.id);
            prop_assert_eq!(running.stage_contract_digest, stage.contract_digest());
            prop_assert_eq!(running.input.skill_list_digest, plan.skill_list_digest);
            prop_assert_eq!(&running.input.required_skill_digests, &stage.required_skill_digests);
            prop_assert_eq!(&late.binding.job.job, &running.r#ref.job);
            prop_assert!(
                late.binding.job.attempt < running.r#ref.attempt,
                "late result attempt {} must be older than running attempt {}",
                late.binding.job.attempt,
                running.r#ref.attempt
            );
            prop_assert_ne!(late.binding.stage_contract_digest, running.stage_contract_digest,
                "late result must be isolated as HistoryOnly by its stale binding");
        }

        #[test]
        fn open_claim_facts_union_is_well_formed(facts in arb_open_claim_facts()) {
            assert_facts_well_formed(&facts);
        }

        #[test]
        fn workflow_strategy_generates_valid_round_trippable_workflows(workflow in arb_workflow()) {
            prop_assert!(workflow.validate().is_ok(), "{:?}", workflow.validate());
            let json = serde_json::to_string(&workflow).expect("serialize");
            let back: Workflow = serde_json::from_str(&json).expect("deserialize");
            prop_assert_eq!(back.identity(), workflow.identity());
        }

        #[test]
        fn legal_evolution_keeps_authority_digest_and_evidence(steps in arb_legal_evolution()) {
            let base = ClaimFactsBuilder::scenario_a();
            let before_authority = Claim::authority_digest(&base.spec, &base.authorization);
            let before_evidence = base.evidence.clone();
            let evolved = steps.iter().fold(base, |facts, step| step(facts));
            prop_assert_eq!(
                Claim::authority_digest(&evolved.spec, &evolved.authorization),
                before_authority
            );
            prop_assert_eq!(&evolved.evidence, &before_evidence);
            assert_facts_well_formed(&evolved);
        }

        #[test]
        fn provenance_strategy_round_trips(provenance in arb_provenance()) {
            let json = serde_json::to_string(&provenance).expect("serialize");
            let back: Provenance = serde_json::from_str(&json).expect("deserialize");
            prop_assert_eq!(&back, &provenance);
            let mut facts = ClaimFactsBuilder::t0();
            facts.evidence[0].provenance = provenance;
            assert_facts_well_formed(&facts);
        }

        #[test]
        fn fence_events_are_bounded_and_applicable(events in arb_fence_events(10)) {
            prop_assert!(events.len() <= 10);
            let mut fence = ReplacementFence::default();
            for event in &events {
                fence = fence_apply(&fence, event).0;
            }
        }
    }

    #[test]
    fn named_substrategies_are_exposed_as_six_distinct_entry_points() {
        // 六種具名子策略各自可獨立取用（編譯期即驗證簽名）。
        let _ = [
            arb_definition_invalid,
            arb_all_evidence_not_applicable,
            arb_zero_budget,
            arb_empty_authorization,
            arb_eight_rounds_exhausted,
            arb_running_job_late_result,
        ];
        assert_eq!(WORKFLOW_KINDS.len(), 6);
    }

    #[test]
    fn workflow_templates_cover_all_six_kinds() {
        for (index, expected) in WORKFLOW_KINDS.iter().enumerate() {
            let workflow = workflow_template(index, 1, 2, 1, 0);
            assert_eq!(&workflow.kind, expected);
            assert!(
                workflow.validate().is_ok(),
                "kind {index}: {:?}",
                workflow.validate()
            );
        }
    }
}
