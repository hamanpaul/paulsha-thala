use crate::agent::is_gate_stage;
use crate::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
use crate::budget::{balance_for_entries, BudgetOwner, BudgetScope, LedgerEntry, Units};
use crate::candidate::{
    candidate_ref_required, Candidate, CandidateIdentity, CandidateOrigin, SubjectSurfaces, Surface,
};
use crate::closure::{Closure, DoneRecord};
use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::evidence::{
    evidence_admissible_with_results, evidence_applicability, Applicability, Evidence,
    EvidenceProducer, EvidenceSubject, EvidenceVerdict, FindingDisposition, NotApplicableReason,
};
use crate::facts::ClaimFacts;
use crate::gate::{gate_self_modification, Gate, GateIdentity};
use crate::git_operation::{
    reconcile_merge, ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind,
    GitOperationResult, MergeReconciliation,
};
use crate::ids::{
    AcceptanceCriterionId, BuildId, CandidateId, ChildName, ClaimId, CommitId, EvidenceId,
    JudgmentId, OperationId, Seq, ShipCandidateId, StageId, WorkDiffId,
};
use crate::job::{
    accept_job_result, stage_required_skill_digests_with_adopted, BindingMismatch, FailureClass,
    InputManifest, Job, JobOutcome, JobRef, JobResult, JobState, Recovery,
};
use crate::judgment::{
    promote, Judgment, JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply,
    JudgmentRequest,
};
use crate::merge_queue::MergeQueueEvent;
use crate::persona::Persona;
use crate::plan::{
    validate_plan, validate_plan_against_gates, validate_plan_review, AcceptanceProducer, GatePin,
    Plan, PlanValidation, Stage, StageInput, StageOutput,
};
use crate::ports::{GitHistoryPort, JudgmentPort, MergePreview};
use crate::resource::AvailabilityDecision;
use crate::ship_candidate::{
    resolution_within_hunks, ship_eligibility, MergeStrategy, ResolutionSurface, ShipBinding,
    ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use crate::snapshot::{SnapshotBody, SnapshotKind};
use crate::spec::VerificationKind;
use crate::workflow::{ComparisonSchedule, KindParams, WorkflowKind};
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

#[path = "plan_review.rs"]
pub mod plan_review;

const LINEAGE_REUSE: bool = true;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum WaitingCondition {
    RateLimitRetryAfter {
        subscription: String,
        retry_after_secs: Option<u64>,
    },
    WindowReset {
        subscription: String,
    },
    WeeklyReset {
        subscription: String,
    },
    MergeQueueTurn {
        ahead: Vec<ClaimId>,
    },
    ChildClaims(Vec<ClaimId>),
    GitOperationPending(OperationId),
    RunningJob(JobRef),
    ExternalSnapshot(SnapshotKind),
    AgentCapacity,
    WorkspaceCapacity,
    ParentIntegration(ClaimId), // M5 additive（§4.3a，m5-owner-64）：引數＝父 claim；子 claim 就緒後等待父整合
}

#[cfg(test)]
mod m4_d23_tests {
    use super::*;
    use crate::authorization::ApiFallback;
    use crate::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use crate::digest::Digest;
    use crate::ids::{BudgetId, JobId, ReservationId};
    use crate::job::{Job, JobState, Shell};
    use crate::judgment::QualificationKey;
    use crate::ports::{DeterministicFallback, JudgmentPort};
    use crate::resource::{
        fallback_trace, SubscriptionAvailability, SubscriptionReservationRecord,
    };
    use proptest::prelude::*;
    use std::cell::Cell;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn model(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.into(),
            model: model.into(),
        }
    }

    fn facts(models: Vec<AgentModel>, fallback: ApiFallback, budget: u64) -> ClaimFacts {
        let external = ClaimFactsBuilder::development_m2().build();
        let mut facts: ClaimFacts =
            serde_json::from_value(serde_json::to_value(external).expect("serialize test facts"))
                .expect("decode test facts into current domain types");
        facts.resources.provider_of_model = models
            .iter()
            .filter(|model| model.harness == "pi")
            .map(|model| {
                (
                    model.clone(),
                    crate::measurement::ProviderClassKind::Classified(
                        crate::trial::ProviderKind::Anthropic,
                    ),
                )
            })
            .collect();
        facts.authorization.allowed_agent_models = models;
        facts.authorization.api_fallback = fallback;
        facts.resources.api_budget_remaining = Units(budget);
        facts.budgets.push(
            Budget::new(
                BudgetId::from("m4-d23-claim-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("fixture claim budget matches claim"),
        );
        facts.resources.subscriptions = vec![SubscriptionAvailability {
            subscription: "codex-sub".into(),
            agent_model: model("codex", "codex-model"),
            weekly_remaining_pct: Some(80),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }];
        facts
    }

    fn producer(facts: &ClaimFacts, reason: ProduceReason) -> Producer {
        Producer::Stage {
            stage: facts.plan.as_ref().unwrap().stages[0].id.clone(),
            input: StageInput::Spec,
            reason,
        }
    }

    fn producer_on_stage(stage: StageId, reason: ProduceReason) -> Producer {
        Producer::Stage {
            stage,
            input: StageInput::CurrentCandidate,
            reason,
        }
    }

    fn authorize_and_schedule(facts: &ClaimFacts, reason: ProduceReason) -> Scheduled {
        authorize_and_schedule_with(facts, reason, &DeterministicFallback)
    }

    fn authorize_and_schedule_with(
        facts: &ClaimFacts,
        reason: ProduceReason,
        judgment: &dyn JudgmentPort,
    ) -> Scheduled {
        let reconciled = reconcile_from_facts(facts);
        let authorized =
            apply_authorization(facts, &reconciled, vec![producer(facts, reason)], judgment);
        let mut scheduled = schedule_resources(facts, authorized.kept);
        scheduled.removed.extend(authorized.removed);
        scheduled.diagnostics.extend(authorized.diagnostics);
        scheduled
    }

    #[test]
    fn scheduling_fallback_respects_policy() {
        use crate::scheduling::{
            ProfileNameKind, SchedulingActivationRecord, SchedulingPolicyRecord,
            SchedulingPolicyVersionRecord, SchedulingSelectionFacts,
        };
        let first = model("claude", "claude-sonnet-5-5");
        let wrong_role = model("claude", "claude-opus-5-5");
        let unsupported = model("codex", "gpt-6.1-terra");
        let valid = model("codex", "gpt-6-luna");
        let mut facts = facts(
            vec![
                first.clone(),
                wrong_role.clone(),
                unsupported.clone(),
                valid.clone(),
            ],
            ApiFallback::Forbidden,
            0,
        );
        facts.plan.as_mut().unwrap().stages[0].persona = Persona::Builder;
        let authorized = apply_authorization(
            &facts,
            &reconcile_from_facts(&facts),
            vec![producer(&facts, ProduceReason::Initial)],
            &DeterministicFallback,
        );
        let mut producer = authorized.kept.into_iter().next().unwrap();
        if let AuthorizedProducer::Stage { agent_model, .. } = &mut producer {
            *agent_model = first.clone();
        } else {
            panic!("預期 stage");
        }
        let policy =
            SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
        let supported = vec![first.clone(), wrong_role.clone(), valid.clone()];
        facts.scheduling = Some(SchedulingSelectionFacts::new(
            SchedulingActivationRecord {
                version: SchedulingPolicyVersionRecord {
                    revision: policy.revision.clone(),
                    policy_digest: policy.digest(),
                    schema_version: policy.schema_version,
                    policy,
                    recorded_unix: 1,
                    recorded_seq: Seq(1),
                },
                profile: ProfileNameKind::Balanced,
                activated_seq: Seq(2),
                previous_activated_seq: None,
                reason: crate::ids::NonEmptyString::new("測試").unwrap(),
            },
            supported,
            vec![],
        ));
        let template = facts.resources.subscriptions[0].clone();
        facts.resources.subscriptions = [first, wrong_role, unsupported, valid.clone()]
            .into_iter()
            .map(|m| {
                let mut s = template.clone();
                s.subscription = m.harness.clone();
                s.agent_model = m;
                s
            })
            .collect();
        facts.resources.subscriptions[0].five_hour_exhausted = true;
        let result = schedule_resources(&facts, vec![producer]);
        assert!(result
            .scheduled
            .iter()
            .any(|p| matches!(p, ScheduledProducer::ReadyJob(job) if job.agent_model == valid)));
    }

    fn semantic_repair_facts(
        models: Vec<AgentModel>,
        fallback: ApiFallback,
        budget: u64,
    ) -> (ClaimFacts, ProduceReason) {
        let mut facts = facts(models, fallback, budget);
        let stage = facts.plan.as_ref().unwrap().stages[0].clone();
        let failed_attempt = JobRef {
            job: JobId::from("prior-pi-job"),
            attempt: 1,
        };
        facts.jobs.push(Job {
            r#ref: failed_attempt.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: model("pi", "api-model"),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: Digest([1; 32]),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: false,
        });
        (facts, ProduceReason::SemanticRepair { failed_attempt })
    }

    #[test]
    fn s17_1_fallback_trace_semantic_context_matches_actual_schedule() {
        let pi = model("pi", "api-model");
        let (facts, reason) = semantic_repair_facts(
            vec![model("codex", "codex-model"), pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let authorized = apply_authorization(
            &facts,
            &reconcile_from_facts(&facts),
            vec![producer(&facts, reason.clone())],
            &RejectJudgment,
        );
        let scheduled = schedule_resources(&facts, authorized.kept.clone());
        let traces = selection_traces_for(&facts, &authorized, &scheduled);
        let trace = traces.values().next().expect("same-derivation trace");
        assert_eq!(trace.selected, Some(pi));
        assert_eq!(trace.reason, Some(reason));
        assert!(trace
            .excluded
            .iter()
            .any(|(model, reason)| model.harness == "codex" && reason.contains("Semantic")));
        assert!(trace.entered_api);
    }

    #[test]
    fn s17_2_rpm_tpm_waits_not_pi_trace_comes_from_schedule() {
        let mut facts = facts(
            vec![model("codex", "codex-model"), model("pi", "api-model")],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        facts.resources.subscriptions[0].rate_limited_retry_after_secs = Some(30);
        let authorized = apply_authorization(
            &facts,
            &reconcile_from_facts(&facts),
            vec![producer(&facts, ProduceReason::Initial)],
            &DeterministicFallback,
        );
        let scheduled = schedule_resources(&facts, authorized.kept.clone());
        assert!(scheduled.scheduled.is_empty());
        assert!(matches!(
            scheduled.waits.as_slice(),
            [WaitingCondition::RateLimitRetryAfter { .. }]
        ));
        let traces = selection_traces_for(&facts, &authorized, &scheduled);
        let trace = traces.values().next().unwrap();
        assert!(trace.selected.is_none());
        assert!(!trace.entered_api);
        assert!(matches!(
            trace.skipped[0].decision,
            AvailabilityDecision::WaitingOnly { .. }
        ));
    }
    struct RejectJudgment;

    impl JudgmentPort for RejectJudgment {
        fn ask(&self, _request: &JudgmentRequest) -> JudgmentReply {
            panic!("SemanticRepair reusing the same pi model must not call JEV")
        }
    }

    struct ChoosePiJudgment {
        calls: Cell<u32>,
        qualification: QualificationKey,
    }

    impl JudgmentPort for ChoosePiJudgment {
        fn ask(&self, _request: &JudgmentRequest) -> JudgmentReply {
            self.calls.set(self.calls.get() + 1);
            JudgmentReply::Answer {
                value: serde_json::json!({ "harness": "pi", "model": "api-model" }),
                qualification: self.qualification.clone(),
            }
        }
    }

    #[test]
    fn f_pi4_excludes_pi_before_judgment_and_fallback_trace() {
        let codex = model("codex", "codex-model");
        let pi = model("pi", "api-model");
        let mut facts = facts(
            vec![codex.clone(), pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let qualification = QualificationKey {
            model_rev: "model-r1".into(),
            criteria_rev: "criteria-r1".into(),
            schema_rev: "schema-r1".into(),
            domain: "agent-model-selection".into(),
            dataset_rev: "dataset-r1".into(),
        };
        facts
            .authorization
            .auto_adopt_judgment
            .insert(JudgmentPoint::AgentModelSelection, qualification.clone());
        let judgment = ChoosePiJudgment {
            calls: Cell::new(0),
            qualification,
        };

        let scheduled = authorize_and_schedule_with(&facts, ProduceReason::Initial, &judgment);
        assert_eq!(judgment.calls.get(), 0, "pi must be excluded before JEV");
        assert!(scheduled.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == codex
        )));
        assert!(!scheduled.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == pi
        )));

        let trace = fallback_trace(
            &[codex.clone(), pi.clone()],
            &facts.resources,
            ApiFallback::AllowedAfterSubscriptions,
            Units(100),
        );
        assert_eq!(trace.selected, Some(codex));
        assert!(!trace.entered_api);
        assert!(!trace
            .skipped
            .iter()
            .any(|skip| skip.agent_model.harness == "pi"));
    }

    #[test]
    fn s17_2_subscription_first_pi_not_selected_while_available() {
        let facts = facts(
            vec![model("codex", "codex-model"), model("pi", "api-model")],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let schedule = authorize_and_schedule(&facts, ProduceReason::Initial);
        assert!(schedule.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == model("codex", "codex-model")
        )));
        assert!(!schedule.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
        )));
    }

    #[test]
    fn s17_2_empty_subscription_candidates_enter_api_lane_with_guards() {
        let allowed = facts(
            vec![model("pi", "api-model")],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let schedule = authorize_and_schedule(&allowed, ProduceReason::Initial);
        assert!(schedule.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
        )));

        for (fallback, budget) in [
            (ApiFallback::Forbidden, 500),
            (ApiFallback::AllowedAfterSubscriptions, 0),
        ] {
            let blocked = facts(vec![model("pi", "api-model")], fallback, budget);
            let schedule = authorize_and_schedule(&blocked, ProduceReason::Initial);
            assert!(!schedule.scheduled.iter().any(|item| matches!(
                item,
                ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
            )));
        }

        semantic_repair_reuses_pi_with_api_lane_guards();
    }

    #[test]
    fn semantic_repair_reuses_pi_only_when_api_lane_is_authorized_and_budgeted() {
        let mut facts = facts(
            vec![model("pi", "api-model")],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let stage = facts.plan.as_ref().unwrap().stages[0].clone();
        let failed_attempt = JobRef {
            job: JobId::from("prior-pi-job"),
            attempt: 1,
        };
        facts.jobs.push(Job {
            r#ref: failed_attempt.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: model("pi", "api-model"),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: Digest([1; 32]),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: false,
        });
        let reason = ProduceReason::SemanticRepair { failed_attempt };
        let scheduled = authorize_and_schedule(&facts, reason.clone());
        assert!(scheduled.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
        )));
        facts.authorization.api_fallback = ApiFallback::Forbidden;
        let blocked = authorize_and_schedule(&facts, reason);
        assert!(!blocked.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
        )));
    }

    fn semantic_repair_reuses_pi_with_api_lane_guards() {
        let codex = model("codex", "codex-model");
        let pi = model("pi", "api-model");
        let (facts, reason) = semantic_repair_facts(
            vec![codex.clone(), pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let scheduled = authorize_and_schedule_with(&facts, reason.clone(), &RejectJudgment);
        assert!(
            scheduled.scheduled.iter().any(|item| matches!(
                item,
                ScheduledProducer::ReadyJob(job) if job.agent_model == pi
            )),
            "unexpected schedule: scheduled={:?}, removed={:?}, waits={:?}",
            scheduled.scheduled,
            scheduled.removed,
            scheduled.waits
        );
        assert!(!scheduled.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == codex
        )));
        let trace = fallback_trace(
            std::slice::from_ref(&pi),
            &facts.resources,
            ApiFallback::AllowedAfterSubscriptions,
            Units(100),
        );
        assert_eq!(trace.selected, Some(pi.clone()));
        assert!(trace.entered_api);

        for (fallback, budget) in [
            (ApiFallback::AllowedAfterSubscriptions, 0),
            (ApiFallback::Forbidden, 500),
        ] {
            let (facts, reason) =
                semantic_repair_facts(vec![codex.clone(), pi.clone()], fallback, budget);
            let scheduled = authorize_and_schedule(&facts, reason);
            assert!(!scheduled.scheduled.iter().any(|item| matches!(
                item,
                ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
            )));
            assert!(scheduled
                .removed
                .iter()
                .any(|(_, reason)| { reason == &BlockedReason::NoEligibleAgentModel }));
            let trace = fallback_trace(
                std::slice::from_ref(&pi),
                &facts.resources,
                fallback,
                Units(100),
            );
            assert!(!trace.entered_api);
            assert_eq!(
                trace.refusal.as_deref(),
                Some(if budget == 0 {
                    "API budget 不足"
                } else {
                    "pi 不可用"
                })
            );
        }

        let (mut capacity_facts, reason) = semantic_repair_facts(
            vec![codex.clone(), pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        capacity_facts.resources.running_jobs_global =
            capacity_facts.authorization.max_concurrent_jobs_global;
        let capacity = authorize_and_schedule(&capacity_facts, reason);
        assert!(capacity.waits.contains(&WaitingCondition::AgentCapacity));
        assert!(capacity.removed.is_empty());
        assert!(!capacity
            .scheduled
            .iter()
            .any(|item| matches!(item, ScheduledProducer::ReadyJob(_))));

        let (facts, reason) =
            semantic_repair_facts(vec![codex], ApiFallback::AllowedAfterSubscriptions, 500);
        let unauthorized = authorize_and_schedule(&facts, reason);
        assert!(!unauthorized.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model.harness == "pi"
        )));
        assert!(unauthorized
            .removed
            .iter()
            .any(|(_, reason)| { reason == &BlockedReason::NoEligibleAgentModel }));
    }

    #[test]
    fn f_pi9_c_model_independence_can_empty_cli_lane_before_pi() {
        use crate::authorization::IndependenceRequirement;
        use crate::workflow::{KindParams, WorkflowKind};

        let external = ClaimFactsBuilder::development_m2()
            .accepted_candidate("pi-independent-review", "T0")
            .build();
        let mut facts: ClaimFacts = serde_json::from_value(
            serde_json::to_value(external).expect("serialize candidate fixture"),
        )
        .expect("decode candidate fixture");
        let codex = model("codex", "gpt-6-luna");
        let pi = model("pi", "api-model");
        facts.authorization.allowed_agent_models = vec![codex.clone(), pi.clone()];
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        facts.authorization.independence = IndependenceRequirement::DifferentAgentModel;
        facts.resources.api_budget_remaining = Units(500);
        facts.resources.provider_of_model.insert(
            pi.clone(),
            crate::measurement::ProviderClassKind::Classified(
                crate::trial::ProviderKind::Anthropic,
            ),
        );
        facts.budgets.push(
            Budget::new(
                BudgetId::from("pi-independent-claim-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("candidate fixture claim budget matches claim"),
        );
        facts.workflow.kind = WorkflowKind::CrossValidation;
        facts.workflow.params = KindParams::CrossValidation {
            required_independent_reviews: 2,
            independence: IndependenceRequirement::DifferentAgentModel,
        };
        facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
        facts.resources.subscriptions = [
            SubscriptionAvailability {
                subscription: "codex-sub".into(),
                agent_model: codex,
                weekly_remaining_pct: Some(80),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: None,
                valid_until_unix: None,
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            },
            SubscriptionAvailability {
                subscription: "pi-sub".into(),
                agent_model: pi.clone(),
                weekly_remaining_pct: Some(80),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: None,
                valid_until_unix: None,
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            },
        ]
        .into();
        let review = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == "review")
            .unwrap()
            .id
            .clone();
        let reconciled = reconcile_from_facts(&facts);
        let authorized = apply_authorization(
            &facts,
            &reconciled,
            vec![producer_on_stage(review, ProduceReason::Initial)],
            &DeterministicFallback,
        );
        let mut scheduled = schedule_resources(&facts, authorized.kept.clone());
        let traces = selection_traces_for(&facts, &authorized, &scheduled);
        let trace = traces.values().next().unwrap();
        assert_eq!(trace.selected, Some(pi.clone()));
        assert!(trace
            .excluded
            .iter()
            .any(|(model, reason)| model.harness == "codex" && reason.contains("獨立性")));
        scheduled.removed.extend(authorized.removed);
        assert!(scheduled.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == pi
        )), "pi should be selected after model_independent removes the CLI model; scheduled={:?}, waits={:?}, removed={:?}", scheduled.scheduled, scheduled.waits, scheduled.removed);
    }

    #[test]
    fn f_pi9_e_fresh_pi_candidate_waits_when_global_capacity_is_full() {
        let mut facts = facts(
            vec![model("pi", "api-model")],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        facts.resources.running_jobs_global = facts.authorization.max_concurrent_jobs_global;
        let scheduled = authorize_and_schedule(&facts, ProduceReason::Initial);
        assert!(scheduled.waits.contains(&WaitingCondition::AgentCapacity));
        assert!(scheduled.removed.is_empty());
        assert!(!scheduled
            .scheduled
            .iter()
            .any(|item| matches!(item, ScheduledProducer::ReadyJob(_))));
    }

    #[test]
    fn f_pi9_f_semantic_repair_never_changes_a_previous_non_pi_model() {
        let codex = model("codex", "codex-model");
        let pi = model("pi", "api-model");

        let (mut unauthorized, reason) = semantic_repair_facts(
            vec![pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        unauthorized.jobs.last_mut().unwrap().agent_model = codex.clone();
        let first = authorize_and_schedule(&unauthorized, reason);
        assert!(!first.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == pi
        )));
        assert!(first
            .removed
            .iter()
            .any(|(_, reason)| { reason == &BlockedReason::NoEligibleAgentModel }));

        let (mut unavailable, reason) = semantic_repair_facts(
            vec![codex.clone(), pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        unavailable.jobs.last_mut().unwrap().agent_model = codex;
        unavailable.resources.subscriptions[0].weekly_remaining_pct = Some(5);
        let second = authorize_and_schedule(&unavailable, reason);
        assert!(!second.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == pi
        )));
        assert!(second
            .removed
            .iter()
            .any(|(_, reason)| { reason == &BlockedReason::NoEligibleAgentModel }));
    }

    #[test]
    fn f_pi9_missing_failed_attempt_cannot_open_the_pi_api_lane() {
        let pi = model("pi", "api-model");
        let facts = facts(
            vec![pi.clone()],
            ApiFallback::AllowedAfterSubscriptions,
            500,
        );
        let reason = ProduceReason::SemanticRepair {
            failed_attempt: JobRef {
                job: JobId::from("missing-prior-job"),
                attempt: 1,
            },
        };
        let scheduled = authorize_and_schedule(&facts, reason);
        assert!(!scheduled.scheduled.iter().any(|item| matches!(
            item,
            ScheduledProducer::ReadyJob(job) if job.agent_model == pi
        )));
        assert!(scheduled
            .removed
            .iter()
            .any(|(_, reason)| { reason == &BlockedReason::NoEligibleAgentModel }));
    }

    /// 設計 §5.3 第 3 點：選模加入一次本次角色的 Q，與交易預留同一來源。
    #[test]
    fn m6_selection_applies_persona_quota_demand_like_the_reservation() {
        let codex = model("codex", "codex-model");
        let pi = model("pi", "api-model");
        let run = |remaining: u8, reserved: u8| {
            let mut facts = facts(
                vec![codex.clone(), pi.clone()],
                ApiFallback::AllowedAfterSubscriptions,
                500,
            );
            facts.resources.subscriptions[0].weekly_remaining_pct = Some(remaining);
            facts.resources.subscription_reservations = vec![SubscriptionReservationRecord {
                subscription: "codex-sub".into(),
                job: JobRef {
                    job: JobId::from("reservation-0"),
                    attempt: 1,
                },
                slot: true,
                quota_pct: reserved,
                reserved_seq: Seq(1),
                released_seq: None,
            }];
            authorize_and_schedule(&facts, ProduceReason::Initial)
                .scheduled
                .iter()
                .find_map(|item| match item {
                    ScheduledProducer::ReadyJob(job) => {
                        Some((job.agent_model.clone(), job.persona))
                    }
                    _ => None,
                })
        };
        let (_, persona) = run(100, 0).expect("無預留時可排程");
        let quota = crate::resource::default_reservation_quota_pct(persona);
        // R - S - Q = 9 < 10：選模排除該訂閱（交易預留同樣拒絕）。
        let (refused, _) = run(10 + 6 + quota - 1, 6).expect("改走 pi");
        assert_eq!(refused, pi);
        // R - S - Q = 10：恰好在下限，選模與交易預留都允許。
        let (allowed, _) = run(10 + 6 + quota, 6).expect("仍選訂閱");
        assert_eq!(allowed, codex);
    }

    proptest! {
        #[test]
        fn f_pi6_fallback_trace_selected_matches_next_step_derivation(
            has_snapshot in any::<bool>(),
            quota in 0u8..=100,
            five_hour_exhausted in any::<bool>(),
            waiting in any::<bool>(),
            credential_ok in any::<bool>(),
            cli_present in any::<bool>(),
            reservation_count in 0usize..=3,
            reservation_quota_pct in 0u8..=100,
            reservation_slot in any::<bool>(),
            reservation_released in any::<bool>(),
            api_allowed in any::<bool>(),
            budget in 0u64..=500,
        ) {
            let codex = model("codex", "codex-model");
            let pi = model("pi", "api-model");
            let fallback = if api_allowed {
                ApiFallback::AllowedAfterSubscriptions
            } else {
                ApiFallback::Forbidden
            };
            let mut facts = facts(vec![codex.clone(), pi.clone()], fallback, budget);
            if has_snapshot {
                facts.resources.subscriptions[0].weekly_remaining_pct = Some(quota);
                facts.resources.subscriptions[0].five_hour_exhausted = five_hour_exhausted;
                facts.resources.subscriptions[0].rate_limited_retry_after_secs = waiting.then_some(30);
                facts.resources.subscriptions[0].credential_ok = credential_ok;
                facts.resources.subscriptions[0].cli_present = cli_present;
            } else {
                facts.resources.subscriptions.clear();
            }
            facts.resources.subscription_reservations = (0..reservation_count)
                .map(|index| SubscriptionReservationRecord {
                    subscription: "codex-sub".into(),
                    job: JobRef {
                        job: JobId::from(format!("reservation-{index}")),
                        attempt: 1,
                    },
                    slot: reservation_slot,
                    quota_pct: reservation_quota_pct,
                    reserved_seq: Seq(index as u64 + 1),
                    released_seq: reservation_released.then_some(Seq(index as u64 + 10)),
                })
                .collect();

            let scheduled = authorize_and_schedule(&facts, ProduceReason::Initial);
            let derived = scheduled.scheduled.iter().find_map(|item| match item {
                ScheduledProducer::ReadyJob(job) => Some(job.agent_model.clone()),
                _ => None,
            });
            // 推導依 stage persona 帶入 Q；以無預留且額度充足的基準排程取得同一 persona。
            let mut baseline = facts.clone();
            baseline.resources.subscription_reservations.clear();
            if let Some(sub) = baseline.resources.subscriptions.first_mut() {
                sub.weekly_remaining_pct = Some(100);
                sub.five_hour_exhausted = false;
                sub.rate_limited_retry_after_secs = None;
                sub.credential_ok = true;
                sub.cli_present = true;
            }
            let persona = authorize_and_schedule(&baseline, ProduceReason::Initial)
                .scheduled
                .iter()
                .find_map(|item| match item {
                    ScheduledProducer::ReadyJob(job) => Some(job.persona),
                    _ => None,
                })
                .unwrap_or(Persona::Planner);
            let trace = crate::resource::fallback_trace_with_demand(
                &[codex, pi],
                &facts.resources,
                fallback,
                Units(100),
                &crate::resource::QuotaDemandFacts::new(
                    crate::resource::default_reservation_quota_pct(persona),
                ),
            );
            prop_assert_eq!(trace.selected.clone(), derived);
            if waiting && has_snapshot && credential_ok && cli_present {
                prop_assert!(trace.selected.is_none());
                prop_assert!(!trace.entered_api);
            }
        }
    }
}

#[cfg(test)]
mod m3_wp1_selection_tests {
    use super::*;
    use crate::ports::DeterministicFallback;
    use proptest::prelude::*;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn development_facts(tree: &str) -> ClaimFacts {
        let external = ClaimFactsBuilder::development_m2()
            .accepted_candidate(tree, "T0")
            .build();
        let facts: ClaimFacts = serde_json::from_value(
            serde_json::to_value(external).expect("testkit facts serialize"),
        )
        .expect("testkit facts deserialize into the crate test type");
        facts
    }

    fn stage(facts: &ClaimFacts, id: &str) -> Stage {
        facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == id)
            .unwrap()
            .clone()
    }

    fn budget_test_job(
        facts: &ClaimFacts,
        stage_id: &str,
        id: &str,
        reservation: &str,
        state: JobState,
        current: bool,
    ) -> crate::job::Job {
        let definition = stage(facts, stage_id);
        let input = InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: facts
                .candidates
                .first()
                .map(|candidate| candidate.id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        };
        crate::job::Job {
            r#ref: JobRef {
                job: crate::ids::JobId::from(id),
                attempt: 1,
            },
            claim: facts.claim.id.clone(),
            stage: definition.id.clone(),
            persona: definition.persona,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "budget-test".into(),
            },
            shell: crate::job::Shell::Bash,
            stage_contract_digest: definition.contract_digest(),
            input,
            reservation: crate::ids::ReservationId::from(reservation),
            generation: 0,
            state,
            last_runtime_envelope: None,
            current,
        }
    }

    fn append_budget_account(
        ledger: &mut Vec<crate::budget::LedgerEntry>,
        budget: &crate::ids::BudgetId,
        reservation: &crate::ids::ReservationId,
        job: &JobRef,
        amount: u64,
        settled: bool,
    ) {
        use crate::budget::{LedgerEntry, LedgerKind, SettlementKey};
        use crate::ids::{LedgerEntryId, Seq};

        fn push(
            ledger: &mut Vec<LedgerEntry>,
            budget: &crate::ids::BudgetId,
            reservation: &crate::ids::ReservationId,
            kind: LedgerKind,
            amount: u64,
            job: Option<JobRef>,
            settlement_key: Option<SettlementKey>,
        ) {
            ledger.push(LedgerEntry {
                id: LedgerEntryId::from(format!("budget-entry-{}", ledger.len() + 1)),
                budget: budget.clone(),
                reservation: reservation.clone(),
                kind,
                amount: Units(amount),
                job,
                settlement_key,
                seq: Seq(ledger.len() as u64 + 1),
            });
        }

        push(
            ledger,
            budget,
            reservation,
            LedgerKind::Estimate,
            amount,
            None,
            None,
        );
        push(
            ledger,
            budget,
            reservation,
            LedgerKind::Reserve,
            amount,
            None,
            None,
        );
        push(
            ledger,
            budget,
            reservation,
            LedgerKind::Bind,
            amount,
            Some(job.clone()),
            None,
        );
        if settled {
            push(
                ledger,
                budget,
                reservation,
                LedgerKind::Settle,
                amount,
                Some(job.clone()),
                Some(SettlementKey::new(format!(
                    "settle-{}",
                    reservation.as_ref()
                ))),
            );
        }
    }

    fn independent_budget_commitment(
        ledger: &[crate::budget::LedgerEntry],
        budget: &crate::ids::BudgetId,
    ) -> u64 {
        let reserved = ledger
            .iter()
            .filter(|entry| {
                entry.budget == *budget && entry.kind == crate::budget::LedgerKind::Reserve
            })
            .fold(0_u64, |sum, entry| sum.saturating_add(entry.amount.0));
        let released = ledger
            .iter()
            .filter(|entry| {
                entry.budget == *budget && entry.kind == crate::budget::LedgerKind::Release
            })
            .fold(0_u64, |sum, entry| sum.saturating_add(entry.amount.0));
        reserved.saturating_sub(released)
    }

    #[test]
    fn q29_local_gate_does_not_select_or_check_subscription_models() {
        let mut facts = development_facts("m3-local-gate-tree");
        facts.authorization.allowed_agent_models.clear();
        facts.resources.subscriptions.clear();
        facts.resources.running_jobs_global = 0;
        facts.resources.workspace_capacity = 2;
        facts.budgets.push(
            crate::budget::Budget::new(
                crate::ids::BudgetId::from("m3-local-gate-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );
        let reconciled = reconcile_from_facts(&facts);
        let gate = stage(&facts, "unit-gate");
        let producer = Producer::Stage {
            stage: gate.id.clone(),
            input: StageInput::CurrentCandidate,
            reason: ProduceReason::Initial,
        };

        let authorized =
            apply_authorization(&facts, &reconciled, vec![producer], &DeterministicFallback);
        assert!(
            authorized.removed.is_empty(),
            "removed: {:?}",
            authorized.removed
        );
        assert!(matches!(
            authorized.kept.as_slice(),
            [AuthorizedProducer::Stage { agent_model, .. }]
                if agent_model == &AgentModel::local_gate()
        ));
        let scheduled = schedule_resources(&facts, authorized.kept);
        assert!(scheduled.waits.is_empty());
        assert!(matches!(
            scheduled.scheduled.as_slice(),
            [ScheduledProducer::ReadyJob(job)]
                if job.agent_model == AgentModel::local_gate()
        ));
    }

    #[test]
    fn s7_2_budget_self_reservation_not_double_counted() {
        use crate::budget::{LedgerEntry, LedgerKind};
        use crate::ids::{BudgetId, JobId, ReservationId};
        use crate::job::{Job, JobRef, JobState, Shell};

        let mut facts = development_facts("m3-budget-self-reservation-tree");
        let budget_id = BudgetId::from("m3-budget-self-reservation");
        let budget = crate::budget::Budget::new(
            budget_id.clone(),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(1),
        )
        .unwrap();
        facts.budgets.push(budget);

        let reconciled = reconcile_from_facts(&facts);
        let review = stage(&facts, "review");
        let input =
            input_manifest(&facts, &review, &StageInput::CurrentCandidate, &reconciled).unwrap();
        let job_ref = JobRef {
            job: JobId::from("m3-budget-self-ready"),
            attempt: 1,
        };
        let reservation = ReservationId::from("m3-budget-self-reservation");
        let pending = Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: review.id.clone(),
            persona: review.persona,
            agent_model: crate::authorization::AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: review.contract_digest(),
            input: input.clone(),
            reservation: reservation.clone(),
            generation: 0,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        facts.ledger.push(LedgerEntry {
            id: crate::ids::LedgerEntryId::from("m3-budget-self-reserve-entry"),
            budget: budget_id,
            reservation,
            kind: LedgerKind::Reserve,
            amount: Units(1),
            job: Some(job_ref),
            settlement_key: None,
            seq: facts.observed_seq,
        });
        facts.jobs.push(pending.clone());

        let build = stage(&facts, "build");
        let producers = vec![
            Producer::Stage {
                stage: review.id.clone(),
                input: StageInput::CurrentCandidate,
                reason: ProduceReason::Initial,
            },
            Producer::Stage {
                stage: build.id.clone(),
                input: StageInput::CurrentCandidate,
                reason: ProduceReason::Initial,
            },
        ];
        let authorized =
            apply_authorization(&facts, &reconciled, producers, &DeterministicFallback);
        let scheduled = schedule_resources(&facts, authorized.kept);
        assert!(matches!(
            scheduled.scheduled.as_slice(),
            [ScheduledProducer::ReadyJob(ready)]
                if ready.stage == pending.stage
                    && ready.agent_model == pending.agent_model
                    && ready.input == pending.input
                    && ready.stage_contract_digest == pending.stage_contract_digest
        ));
        assert!(authorized.removed.iter().any(|(producer, reason)| {
            matches!(producer, Producer::Stage { stage, .. } if stage == &build.id)
                && *reason == BlockedReason::BudgetExhausted(BudgetScope::Claim)
        }));
    }

    #[test]
    fn stage_dispatch_balance_keeps_saturation_and_equal_sequence_order() {
        use crate::budget::{balance, Budget, LedgerKind};
        use crate::ids::{BudgetId, ReservationId, Seq};

        let mut facts = development_facts("dispatch-balance");
        let stage = StageId::from("review");
        let budget = Budget::new(
            BudgetId::from("active"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(30),
        )
        .unwrap();
        let ready = budget_test_job(&facts, "review", "ready", "excluded", JobState::Ready, true);
        let mut other = ready.clone();
        other.r#ref.job = "second".into();
        append_budget_account(
            &mut facts.ledger,
            &budget.id,
            &ready.reservation,
            &ready.r#ref,
            4,
            false,
        );
        facts.jobs.extend([other, ready]);
        let mut entry = facts.ledger.pop().unwrap();
        entry.reservation = ReservationId::from("retained");
        let mut retained = Vec::new();
        for (seq, kind, amount) in [
            (2, LedgerKind::Reserve, 17),
            (1, LedgerKind::Reserve, u64::MAX),
            (1, LedgerKind::Reserve, 5),
            (1, LedgerKind::Release, u64::MAX),
            (2, LedgerKind::Settle, 3),
        ] {
            entry.seq = Seq(seq);
            entry.kind = kind;
            entry.amount = Units(amount);
            retained.push(entry.clone());
        }
        entry.budget = BudgetId::from("elsewhere");
        facts.ledger.push(entry);
        facts.ledger.extend_from_slice(&retained);
        let expected = balance(&budget, &retained);
        assert_eq!(expected.remaining, Units(13));
        assert_eq!(stage_dispatch_balance(&facts, &stage, &budget), expected);
        facts.jobs.clear();
        assert_eq!(
            stage_dispatch_balance(&facts, &stage, &budget),
            balance(&budget, &facts.ledger),
        );
    }

    #[test]
    fn s7_2_budget_noncurrent_ready_and_launched_reservations_are_counted() {
        use crate::budget::{ledger_apply, Budget, BudgetOwner, BudgetScope};
        use crate::ids::{BudgetId, JobId, ReservationId};
        use crate::job::{JobRef, JobState, RuntimeEnvelope};

        let mut facts = development_facts("m3-budget-reservation-counterexamples");
        let budget_id = BudgetId::from("m3-budget-reservation-counterexamples");
        let budget = Budget::new(
            budget_id.clone(),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(10),
        )
        .unwrap();
        facts
            .budgets
            .retain(|existing| existing.scope != BudgetScope::Claim);
        facts.budgets.push(budget.clone());
        facts.ledger.clear();

        let self_ref = JobRef {
            job: JobId::from("self-ready"),
            attempt: 1,
        };
        let self_job = budget_test_job(
            &facts,
            "review",
            "self-ready",
            "self-reservation",
            JobState::Ready,
            true,
        );
        let noncurrent_ref = JobRef {
            job: JobId::from("same-stage-noncurrent-ready"),
            attempt: 1,
        };
        let noncurrent_job = budget_test_job(
            &facts,
            "review",
            "same-stage-noncurrent-ready",
            "same-stage-noncurrent-reservation",
            JobState::Ready,
            false,
        );
        let launched_ref = JobRef {
            job: JobId::from("same-stage-launched"),
            attempt: 1,
        };
        let mut launched_job = budget_test_job(
            &facts,
            "review",
            "same-stage-launched",
            "same-stage-launched-reservation",
            JobState::Launched(RuntimeEnvelope {
                runtime_instance_id: "runtime".into(),
                pid: 11,
                process_start_time: 12,
                process_group_id: 11,
                nonce: "same-stage-launched".into(),
            }),
            false,
        );
        launched_job.last_runtime_envelope = match &launched_job.state {
            JobState::Launched(envelope) => Some(envelope.clone()),
            _ => unreachable!(),
        };
        let other_stage_ref = JobRef {
            job: JobId::from("other-stage-ready"),
            attempt: 1,
        };
        let other_stage_job = budget_test_job(
            &facts,
            "build",
            "other-stage-ready",
            "other-stage-reservation",
            JobState::Ready,
            false,
        );
        facts
            .jobs
            .extend([self_job, noncurrent_job, launched_job, other_stage_job]);
        append_budget_account(
            &mut facts.ledger,
            &budget_id,
            &ReservationId::from("self-reservation"),
            &self_ref,
            1,
            false,
        );
        append_budget_account(
            &mut facts.ledger,
            &budget_id,
            &ReservationId::from("same-stage-noncurrent-reservation"),
            &noncurrent_ref,
            2,
            false,
        );
        append_budget_account(
            &mut facts.ledger,
            &budget_id,
            &ReservationId::from("same-stage-launched-reservation"),
            &launched_ref,
            3,
            false,
        );
        append_budget_account(
            &mut facts.ledger,
            &budget_id,
            &ReservationId::from("other-stage-reservation"),
            &other_stage_ref,
            4,
            false,
        );
        let mut validated = Vec::new();
        for entry in &facts.ledger {
            ledger_apply(&budget, &validated, entry).unwrap();
            validated.push(entry.clone());
        }

        let counted = budget_ledger_for_stage_dispatch(&facts, &StageId::from("review"));
        assert!(counted
            .iter()
            .all(|entry| entry.reservation != ReservationId::from("self-reservation")));
        for reservation in [
            "same-stage-noncurrent-reservation",
            "same-stage-launched-reservation",
            "other-stage-reservation",
        ] {
            assert!(counted
                .iter()
                .any(|entry| entry.reservation == ReservationId::from(reservation)));
        }
        assert_eq!(
            budget
                .limit
                .0
                .saturating_sub(independent_budget_commitment(&counted, &budget_id)),
            1,
            "only the current Ready job's full reservation account is excluded"
        );

        facts
            .jobs
            .iter_mut()
            .find(|job| job.r#ref == self_ref)
            .unwrap()
            .current = false;
        let noncurrent_counted = budget_ledger_for_stage_dispatch(&facts, &StageId::from("review"));
        assert!(noncurrent_counted
            .iter()
            .any(|entry| entry.reservation == ReservationId::from("self-reservation")));
        assert_eq!(
            budget.limit.0.saturating_sub(independent_budget_commitment(
                &noncurrent_counted,
                &budget_id
            )),
            0,
            "same-stage non-current Ready still consumes its Reserve"
        );
    }

    proptest! {
        #[test]
        fn s7_2_budget_self_exclusion_property(
            state_kind in 0u8..3,
            current in any::<bool>(),
            same_stage in any::<bool>(),
            target_amount in 1u64..8,
            other_ready_amount in 1u64..8,
            launched_amount in 1u64..8,
            other_stage_amount in 1u64..8,
            reservation_suffix in 0u8..32,
        ) {
            use crate::budget::{ledger_apply, Budget, BudgetOwner, BudgetScope};
            use crate::ids::{BudgetId, JobId, ReservationId};
            use crate::job::{JobRef, JobState, RuntimeEnvelope};

            let mut facts = development_facts("m3-budget-self-exclusion-property");
            let budget_id = BudgetId::from(format!("m3-budget-property-{reservation_suffix}"));
            let total = target_amount + other_ready_amount + launched_amount + other_stage_amount;
            let budget = Budget::new(
                budget_id.clone(),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(total),
            ).unwrap();
            facts.budgets.retain(|existing| existing.scope != BudgetScope::Claim);
            facts.budgets.push(budget.clone());
            facts.ledger.clear();

            let target_state = match state_kind {
                0 => JobState::Ready,
                1 => JobState::Launched(RuntimeEnvelope {
                    runtime_instance_id: "runtime".into(),
                    pid: 31,
                    process_start_time: 32,
                    process_group_id: 31,
                    nonce: "target-launched".into(),
                }),
                2 => JobState::Terminal { collected: true },
                _ => unreachable!(),
            };
            let target_stage = if same_stage { "review" } else { "build" };
            let target_id = format!("target-job-{reservation_suffix}");
            let target_reservation = ReservationId::from(format!("target-reservation-{reservation_suffix}"));
            let target_ref = JobRef { job: JobId::from(target_id.clone()), attempt: 1 };
            let mut target = budget_test_job(
                &facts,
                target_stage,
                &target_id,
                target_reservation.as_ref(),
                target_state,
                current,
            );
            if let JobState::Launched(envelope) = &target.state {
                target.last_runtime_envelope = Some(envelope.clone());
            }

            let noncurrent_ready_ref = JobRef { job: JobId::from("property-noncurrent-ready"), attempt: 1 };
            let noncurrent_ready = budget_test_job(
                &facts,
                "review",
                "property-noncurrent-ready",
                "property-noncurrent-ready-reservation",
                JobState::Ready,
                false,
            );
            let launched_ref = JobRef { job: JobId::from("property-launched"), attempt: 1 };
            let mut launched = budget_test_job(
                &facts,
                "review",
                "property-launched",
                "property-launched-reservation",
                JobState::Launched(RuntimeEnvelope {
                    runtime_instance_id: "runtime".into(),
                    pid: 41,
                    process_start_time: 42,
                    process_group_id: 41,
                    nonce: "property-launched".into(),
                }),
                false,
            );
            if let JobState::Launched(envelope) = &launched.state {
                launched.last_runtime_envelope = Some(envelope.clone());
            }
            let other_stage_ref = JobRef { job: JobId::from("property-other-stage"), attempt: 1 };
            let other_stage = budget_test_job(
                &facts,
                "build",
                "property-other-stage",
                "property-other-stage-reservation",
                JobState::Ready,
                false,
            );
            facts.jobs.extend([target, noncurrent_ready, launched, other_stage]);

            append_budget_account(
                &mut facts.ledger,
                &budget_id,
                &target_reservation,
                &target_ref,
                target_amount,
                state_kind == 2,
            );
            append_budget_account(
                &mut facts.ledger,
                &budget_id,
                &ReservationId::from("property-noncurrent-ready-reservation"),
                &noncurrent_ready_ref,
                other_ready_amount,
                false,
            );
            append_budget_account(
                &mut facts.ledger,
                &budget_id,
                &ReservationId::from("property-launched-reservation"),
                &launched_ref,
                launched_amount,
                false,
            );
            append_budget_account(
                &mut facts.ledger,
                &budget_id,
                &ReservationId::from("property-other-stage-reservation"),
                &other_stage_ref,
                other_stage_amount,
                false,
            );
            let mut validated = Vec::new();
            for entry in &facts.ledger {
                ledger_apply(&budget, &validated, entry).unwrap();
                validated.push(entry.clone());
            }

            let excluded = state_kind == 0 && current && same_stage;
            let expected = facts.ledger.iter()
                .filter(|entry| !(excluded && entry.reservation == target_reservation))
                .cloned()
                .collect::<Vec<_>>();
            let actual = budget_ledger_for_stage_dispatch(&facts, &StageId::from("review"));
            prop_assert_eq!(&actual, &expected);
            let remaining = budget.limit.0.saturating_sub(independent_budget_commitment(&actual, &budget_id));
            prop_assert_eq!(remaining, if excluded { target_amount } else { 0 });
        }
    }

    #[test]
    fn s7_5_non_gate_stage_selection_unchanged() {
        let mut facts = development_facts("m3-non-gate-tree");
        facts.budgets.push(
            crate::budget::Budget::new(
                crate::ids::BudgetId::from("m3-non-gate-budget"),
                crate::budget::BudgetScope::Claim,
                crate::budget::BudgetOwner::Claim(facts.claim.id.clone()),
                crate::budget::Units(100),
            )
            .unwrap(),
        );
        let expected = AgentModel {
            harness: "claude".into(),
            model: "reviewer-m3-non-gate".into(),
        };
        facts.authorization.allowed_agent_models = vec![expected.clone()];
        let reconciled = reconcile_from_facts(&facts);
        let review = stage(&facts, "review");
        let input = StageInput::CurrentCandidate;
        let expected_manifest = input_manifest(&facts, &review, &input, &reconciled).unwrap();
        let expected_attempt = facts
            .jobs
            .iter()
            .filter(|job| job.stage == review.id)
            .map(|job| job.r#ref.attempt)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let producer = Producer::Stage {
            stage: review.id.clone(),
            input: input.clone(),
            reason: ProduceReason::Initial,
        };
        let production =
            apply_authorization(&facts, &reconciled, vec![producer], &DeterministicFallback);
        assert!(
            production.removed.is_empty(),
            "removed: {:?}",
            production.removed
        );
        assert_eq!(
            production.kept,
            vec![AuthorizedProducer::Stage {
                stage: review.id.clone(),
                input: input.clone(),
                reason: ProduceReason::Initial,
                attempt: expected_attempt,
                agent_model: expected.clone(),
                input_manifest: expected_manifest.clone(),
                stage_contract_digest: review.contract_digest(),
                estimated_units: Units(1),
            }]
        );
        assert!(production.judgments.is_empty());
        assert!(production.diagnostics.is_empty());

        let review_contract_digest = review.contract_digest();
        let scheduled = schedule_resources(
            &facts,
            vec![AuthorizedProducer::Stage {
                stage: review.id.clone(),
                input,
                reason: ProduceReason::Initial,
                attempt: expected_attempt,
                agent_model: expected.clone(),
                input_manifest: expected_manifest.clone(),
                stage_contract_digest: review_contract_digest,
                estimated_units: Units(1),
            }],
        );
        assert!(scheduled.waits.is_empty());
        assert!(scheduled.removed.is_empty());
        assert_eq!(
            scheduled.scheduled,
            vec![ScheduledProducer::ReadyJob(ReadyJob {
                stage: review.id,
                persona: review.persona,
                attempt: expected_attempt,
                agent_model: expected,
                input: expected_manifest,
                stage_contract_digest: review_contract_digest,
                estimated_units: Units(1),
            })]
        );
    }

    proptest! {
        #[test]
        fn s7_5_non_gate_stage_selection_preserves_full_binding(model in "[a-z0-9]{1,12}") {
            let mut facts = development_facts("m3-non-gate-property-tree");
            facts.budgets.push(
                crate::budget::Budget::new(
                    crate::ids::BudgetId::from("m3-non-gate-property-budget"),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(facts.claim.id.clone()),
                    Units(100),
                ).unwrap(),
            );
            let expected = AgentModel {
                harness: "claude".into(),
                model: format!("reviewer-{model}"),
            };
            facts.authorization.allowed_agent_models = vec![expected.clone()];
            let reconciled = reconcile_from_facts(&facts);
            let review = stage(&facts, "review");
            let input = StageInput::CurrentCandidate;
            let expected_manifest = input_manifest(&facts, &review, &input, &reconciled).unwrap();
            let expected_attempt = facts.jobs.iter()
                .filter(|job| job.stage == review.id)
                .map(|job| job.r#ref.attempt)
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            let production = apply_authorization(
                &facts,
                &reconciled,
                vec![Producer::Stage {
                    stage: review.id.clone(),
                    input: input.clone(),
                    reason: ProduceReason::Initial,
                }],
                &DeterministicFallback,
            );
            prop_assert_eq!(production.kept, vec![AuthorizedProducer::Stage {
                stage: review.id.clone(),
                input,
                reason: ProduceReason::Initial,
                attempt: expected_attempt,
                agent_model: expected,
                input_manifest: expected_manifest,
                stage_contract_digest: review.contract_digest(),
                estimated_units: Units(1),
            }]);
            prop_assert!(production.removed.is_empty());
            prop_assert!(production.judgments.is_empty());
            prop_assert!(production.diagnostics.is_empty());
        }
    }

    fn planner_stage_named(id: &str) -> Stage {
        Stage {
            id: StageId::from(id),
            persona: Persona::Planner,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Plan],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        }
    }

    /// 與 `stage_for_ready_job` 採同一套 plan 無效判定（check_definitions 的 PlanMissing／PlanInvalid／PlanStale）。
    fn plan_definitions_ok(facts: &ClaimFacts) -> bool {
        let reconciled = reconcile_from_facts(facts);
        !check_definitions(facts, &reconciled, None)
            .problems
            .iter()
            .any(|problem| {
                matches!(
                    problem,
                    DefinitionProblem::PlanMissing
                        | DefinitionProblem::PlanInvalid
                        | DefinitionProblem::PlanStale
                )
            })
    }

    #[test]
    fn stage_for_ready_job_resolves_same_named_plan_stage() {
        let facts = development_facts("tree-stage-same-name");
        assert_eq!(
            stage_for_ready_job(&facts, &StageId::from("build")),
            Some(stage(&facts, "build"))
        );
        assert_eq!(
            stage_for_ready_job(&facts, &StageId::from("review")),
            Some(stage(&facts, "review"))
        );
        assert_eq!(
            stage_for_ready_job(&facts, &StageId::from("no-such-stage")),
            None
        );
    }

    #[test]
    fn stage_for_ready_job_planning_without_plan_is_bootstrap_planner() {
        let planning = StageId::from(StageId::PLANNING);
        let bootstrap = bootstrap_stage(planning.clone());
        assert_eq!(bootstrap.persona, Persona::Planner);
        assert_eq!(bootstrap.inputs, vec![StageInput::Spec]);
        assert_eq!(bootstrap.outputs, vec![StageOutput::Plan]);
        assert!(bootstrap.required_skill_digests.is_empty());
        assert!(bootstrap.required_skill_names.is_empty());

        let mut facts = development_facts("tree-stage-no-plan");
        facts.plan = None;
        assert_eq!(stage_for_ready_job(&facts, &planning), Some(bootstrap));
        assert_eq!(stage_for_ready_job(&facts, &StageId::from("build")), None);
    }

    #[test]
    fn stage_for_ready_job_planning_bootstraps_without_a_valid_planner() {
        let planning = StageId::from(StageId::PLANNING);
        let bootstrap = bootstrap_stage(planning.clone());

        // development plan 沒有 planner stage。
        let facts = development_facts("tree-stage-no-planner");
        assert!(!facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .any(|stage| stage.persona == Persona::Planner));
        assert_eq!(
            stage_for_ready_job(&facts, &planning),
            Some(bootstrap.clone())
        );

        // 非 planner 的同名 stage 不得冒充推導出的 bootstrap planner。
        let mut facts = development_facts("tree-stage-planning-name");
        facts
            .plan
            .as_mut()
            .unwrap()
            .stages
            .iter_mut()
            .find(|stage| stage.id.as_ref() == "build")
            .unwrap()
            .id = planning.clone();
        assert_eq!(
            stage_for_ready_job(&facts, &planning),
            Some(bootstrap.clone())
        );

        // planner 存在但 plan 無效（AC 未映射）→ bootstrap；planner 本身仍以 id 解析。
        let mut facts = development_facts("tree-stage-invalid-planner");
        let plan = facts.plan.as_mut().unwrap();
        plan.stages.push(planner_stage_named("plan"));
        plan.acceptance_mapping.clear();
        assert!(!plan_definitions_ok(&facts));
        assert_eq!(stage_for_ready_job(&facts, &planning), Some(bootstrap));
        assert_eq!(
            stage_for_ready_job(&facts, &StageId::from("plan")),
            Some(planner_stage_named("plan"))
        );
    }

    #[test]
    fn stage_for_ready_job_planning_yields_to_valid_planner_plan_stage() {
        let planning = StageId::from(StageId::PLANNING);
        let mut facts = development_facts("tree-stage-valid-planner");
        facts
            .plan
            .as_mut()
            .unwrap()
            .stages
            .push(planner_stage_named("plan"));
        assert!(plan_definitions_ok(&facts));
        assert_eq!(stage_for_ready_job(&facts, &planning), None);
        assert_eq!(
            stage_for_ready_job(&facts, &StageId::from("plan")),
            Some(planner_stage_named("plan"))
        );
    }

    #[test]
    fn stage_for_ready_job_same_named_planner_wins_even_when_plan_is_invalid() {
        let planning = StageId::from(StageId::PLANNING);
        let mut facts = development_facts("tree-stage-planner-named-planning");
        let plan = facts.plan.as_mut().unwrap();
        plan.stages.push(planner_stage_named(StageId::PLANNING));
        plan.acceptance_mapping.clear();
        assert!(!plan_definitions_ok(&facts));
        // 與 planner_stage 同一判準：推導端對無效 plan 仍以該 planner 派工，launch 必須解析到同一個 stage。
        assert_eq!(
            stage_for_ready_job(&facts, &planning),
            Some(planner_stage_named(StageId::PLANNING))
        );
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Derivation {
    Close(Closure),
    Continue(NextStep),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NextStep {
    actions: Vec<NextAction>,
    pub diagnostics: Vec<Diagnostic>,
    pub trace: DerivationTrace,
    /// Same-derivation selection context and claim-level fallback diagnostics (M4).
    pub selection_traces: BTreeMap<StageId, crate::resource::FallbackTrace>,
}

impl NextStep {
    pub fn new(
        first: NextAction,
        rest: Vec<NextAction>,
        diagnostics: Vec<Diagnostic>,
        trace: DerivationTrace,
    ) -> Self {
        let mut actions = Vec::with_capacity(rest.len() + 1);
        actions.push(first);
        actions.extend(rest);
        Self::from_actions(actions, diagnostics, trace)
    }

    // 已有完整清單時沿用原配置，保留至少一個動作的不變式。
    fn from_actions(
        actions: Vec<NextAction>,
        diagnostics: Vec<Diagnostic>,
        trace: DerivationTrace,
    ) -> Self {
        assert!(!actions.is_empty());
        Self {
            actions,
            diagnostics,
            trace,
            selection_traces: BTreeMap::new(),
        }
    }

    pub fn actions(&self) -> &[NextAction] {
        &self.actions
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    ReadyJob(ReadyJob),
    Waiting(WaitingCondition),
    Blocked { reason: BlockedReason },
    AskMainAgent(Question),
    GitOperation(GitOperationIntent),
    CreateChildClaim(crate::child_claim::ChildClaimIntent), // M5 additive（§4.3a）；產生由 WP16 接線
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyJob {
    pub stage: StageId,
    pub persona: Persona,
    pub attempt: u32,
    pub agent_model: AgentModel,
    pub input: InputManifest,
    pub stage_contract_digest: Digest,
    pub estimated_units: Units,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationIntent {
    FormShipCandidate {
        source: CandidateId,
        source_commit: CommitId,
        target: TargetTip,
        strategy: MergeStrategy,
    },
    Merge(ShipBinding),
    CreatePullRequest {
        source: CandidateId,
    },
    CreateCandidateRef {
        candidate: CandidateId,
        source_commit: CommitId,
    },
    RecycleCandidateRef,
    DeleteBranch,
    CloseIssue,
    Archive,
    Resync {
        source: CandidateId,
        source_commit: CommitId,
        new_base: TargetTip,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    SpecContradiction(String),
    DefinitionUnresolved(Vec<DefinitionProblem>),
    JobRecoveryBlocked(FailureClass),
    InputManifestUnavailable,
    AdversarialReviewExhausted {
        rounds: u32,
    },
    RetryExhausted(StageId),
    AuthorizationInsufficient(crate::git_operation::GitOperationKind),
    NoEligibleAgentModel,
    BudgetExhausted(BudgetScope),
    MergeResultMismatch(MergeReconciliation),
    RequiredSkillInvalid {
        name: String,
    },
    RequiredSkillMissing {
        name: String,
    },
    NoLegalPath {
        diagnostics: Vec<Diagnostic>,
    },
    // M5 additive（§4.3a；§1.3 的唯一例外）：子 claim 無法建立或失敗。
    ChildClaim {
        name: ChildName,
        reason: crate::child_claim::ChildClaimRefusalReason,
    },
    // ISO-3 additive（比照 ChildClaim）：claim 有未裁決的隔離事故；kind 為 isolation_incidents.kind 字串。
    IsolationIncident {
        job: JobRef,
        kind: String,
    },
}

pub(crate) const CONFLICT_BUILDER_UNCHANGED_BLOCK_REASON: &str =
    "與 target 衝突、builder 未產生變更";

/// 這些受阻原因需要新版授權才能重新計數，回答 Approve 無法解除。
pub(crate) fn authorization_revision_block(reason: &BlockedReason) -> Option<&str> {
    let BlockedReason::NoLegalPath { diagnostics } = reason else {
        return None;
    };
    diagnostics.iter().find_map(|diagnostic| match diagnostic {
        Diagnostic::ResourcePolicy(text)
            if text == CONFLICT_BUILDER_UNCHANGED_BLOCK_REASON
                || text == crate::job::BUILD_MEASUREMENT_BLOCK_REASON =>
        {
            Some(text.as_str())
        }
        _ => None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Question {
    SplitPlan {
        plan: crate::ids::PlanId,
        revision: u32,
        digest: Digest,
    },
    ApproveSpecChange {
        evidence: EvidenceId,
    },
    ResolveBlocked(BlockedReason),
    FinalApproval(ShipCandidateId),
    ConflictScopeNeedsApproval {
        ship_candidate_id: ShipCandidateId,
        resolution_candidate: CandidateId,
    },
    RejectOrAdjustAuthorization(crate::git_operation::GitOperationKind),
    JudgmentFallback(JudgmentPoint),
    ApproveChildClaim(ChildName),
    ApproveGateChange {
        gate: crate::ids::GateId,
        candidate: CandidateId,
    },
    SelectCandidate {
        considered: BTreeSet<CandidateId>,
    },
    FindingDisposition {
        evidence: EvidenceId,
        finding: String,
    },
    BuilderBlocker {
        job: JobRef,
        blocker: crate::job::BuilderBlockerRecord,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Diagnostic {
    NonApplicableEvidence {
        evidence: EvidenceId,
        reason: NotApplicableReason,
    },
    ResourcePolicy(String),
    DefinitionLowConfidence(Vec<&'static str>),
    HistoryOnlyResult(JobRef, Vec<BindingMismatch>),
    GateImplementationTouched {
        gate: crate::ids::GateId,
        candidate: CandidateId,
        path: String,
    },
    SelectionCriterionUnmapped {
        criterion: AcceptanceCriterionId,
    },
}

/// 解法改到衝突範圍以外，或沒有範圍可以比對。後面接第一個檔名。
pub(crate) const RESOLUTION_OUTSIDE_HUNKS: &str =
    "conflict resolution changes content outside the original hunks: ";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum DiagnosticWire {
    NonApplicableEvidence {
        evidence: EvidenceId,
        reason: NotApplicableReason,
    },
    ResourcePolicy(String),
    DefinitionLowConfidence(Vec<String>),
    HistoryOnlyResult(JobRef, Vec<BindingMismatch>),
    GateImplementationTouched {
        gate: crate::ids::GateId,
        candidate: CandidateId,
        path: String,
    },
    SelectionCriterionUnmapped {
        criterion: AcceptanceCriterionId,
    },
}

impl<'de> Deserialize<'de> for Diagnostic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match DiagnosticWire::deserialize(deserializer)? {
            DiagnosticWire::NonApplicableEvidence { evidence, reason } => {
                Ok(Self::NonApplicableEvidence { evidence, reason })
            }
            DiagnosticWire::ResourcePolicy(message) => Ok(Self::ResourcePolicy(message)),
            DiagnosticWire::DefinitionLowConfidence(fields) => Ok(Self::DefinitionLowConfidence(
                fields
                    .into_iter()
                    .map(|field| static_spec_field::<D::Error>(&field))
                    .collect::<Result<_, _>>()?,
            )),
            DiagnosticWire::HistoryOnlyResult(job, mismatches) => {
                Ok(Self::HistoryOnlyResult(job, mismatches))
            }
            DiagnosticWire::GateImplementationTouched {
                gate,
                candidate,
                path,
            } => Ok(Self::GateImplementationTouched {
                gate,
                candidate,
                path,
            }),
            DiagnosticWire::SelectionCriterionUnmapped { criterion } => {
                Ok(Self::SelectionCriterionUnmapped { criterion })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefinitionProblem {
    SpecInvalid,
    SpecStale,
    AuthorizationVersionMismatch,
    PlanMissing,
    PlanStale,
    PlanInvalid,
    GatePinUnresolved,
    SkillSnapshotMissing,
    WorkflowMismatch,
}

/// §4 names the uncertainty payload; §6.4 specifies its definition-problem cases.
pub type UnknownReason = DefinitionProblem;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DefinitionStatus {
    pub ok: bool,
    pub problems: Vec<DefinitionProblem>,
    pub low_confidence: Vec<&'static str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefinitionStatusWire {
    ok: bool,
    problems: Vec<DefinitionProblem>,
    low_confidence: Vec<String>,
}

impl<'de> Deserialize<'de> for DefinitionStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = DefinitionStatusWire::deserialize(deserializer)?;
        Ok(Self {
            ok: wire.ok,
            problems: wire.problems,
            low_confidence: wire
                .low_confidence
                .iter()
                .map(|field| static_spec_field::<D::Error>(field))
                .collect::<Result<_, _>>()?,
        })
    }
}

fn static_spec_field<E>(field: &str) -> Result<&'static str, E>
where
    E: serde::de::Error,
{
    match field {
        "task_class" => Ok("task_class"),
        "sizing_inputs" => Ok("sizing_inputs"),
        "uncertainty" => Ok("uncertainty"),
        "candidate_context" => Ok("candidate_context"),
        "agent_model_context" => Ok("agent_model_context"),
        _ => Err(E::custom("unknown low-confidence field")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceCriterionEvaluation {
    pub id: AcceptanceCriterionId,
    pub verdict: CriterionVerdict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionVerdict {
    Satisfied {
        evidence: EvidenceId,
    },
    Failed {
        evidence: EvidenceId,
        dispositions: Vec<FindingDisposition>,
    },
    Missing,
    Unknown(UnknownReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProduceReason {
    Initial,
    AlreadyRunning,
    SemanticRepair { failed_attempt: JobRef },
    ConflictResolutionReview { resolution: CandidateId },
    IntegrationRepair { evidence: EvidenceId },
    Retry,
    Reassign,
    Resync { from: CandidateId, to: CandidateId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Producer {
    Stage {
        stage: StageId,
        input: StageInput,
        reason: ProduceReason,
    },
    WaitChildren(Vec<ClaimId>),
    WaitGit(OperationId),
    WaitQueueTurn,
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
    CreateChild(ChildName), // M5 additive（§4.3a）；轉換時呼叫 child_spawn_evaluation（WP16）
    WaitParentIntegration(ClaimId), // M5 additive（§4.3a，m5-owner-64）：子 claim 端等待分支產生（§11.2 第 8 點）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizedProducer {
    Stage {
        stage: StageId,
        input: StageInput,
        reason: ProduceReason,
        attempt: u32,
        agent_model: AgentModel,
        input_manifest: InputManifest,
        stage_contract_digest: Digest,
        estimated_units: Units,
    },
    WaitChildren(Vec<ClaimId>),
    WaitGit(OperationId),
    WaitQueueTurn,
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
    CreateChildClaim(crate::child_claim::ChildClaimIntent),
    WaitParentIntegration(ClaimId), // M5 additive（§4.3a，m5-owner-64）：apply_authorization 原樣轉換
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledProducer {
    ReadyJob(ReadyJob),
    Waiting(WaitingCondition),
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
    CreateChildClaim(crate::child_claim::ChildClaimIntent),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconcileSummary {
    pub applied_results: Vec<JobResult>,
    pub history_only: Vec<(JobRef, Vec<BindingMismatch>)>,
    pub pending_git_ops: Vec<OperationId>,
    pub target_moved_to: Option<CommitId>,
    pub merge_reconciliation: Option<MergeReconciliation>,
    pub current_tip: CommitId,
    pub current_source: Option<CandidateId>,
    pub active_ship: Option<ShipCandidate>,
    pub children_terminal: BTreeMap<ChildName, Option<CandidateId>>,
    pub running_current: Vec<JobRef>,
    pub retry_counts: BTreeMap<StageId, u32>,
    pub adversarial_rounds: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationTrace {
    pub reconciled: ReconcileSummary,
    pub definitions: DefinitionStatus,
    pub criteria: Vec<AcceptanceCriterionEvaluation>,
    pub producers: Vec<Producer>,
    pub authorized: Vec<AuthorizedProducer>,
    pub removed: Vec<(Producer, BlockedReason)>,
    pub scheduled: Vec<ScheduledProducer>,
    pub judgments: Vec<Judgment>,
    pub queue_event: Option<MergeQueueEvent>,
    pub derived_approval: Option<DecisionKind>,
}

/// Reconcile immutable facts and derive the next available actions.
pub fn derive_next_step(
    facts: &ClaimFacts,
    git: &dyn GitHistoryPort,
    judgment: &dyn JudgmentPort,
) -> Derivation {
    if let Some(closure) = &facts.claim.closure {
        return Derivation::Close(closure.clone());
    }

    let live_tip = git.tip(&facts.claim.repo, &facts.claim.target_branch);
    // tip 與授權通常已是最新。只有本輪需要覆寫時才複製整份資料。
    let mut current_facts = Cow::Borrowed(facts);
    if facts.merge_queue.current_tip != live_tip {
        current_facts.to_mut().merge_queue.current_tip = live_tip.clone();
    }
    let reconciled = reconcile(&current_facts, git);
    // 合併完成後的結案推導只認 plan 已釘選的 gate：合併後才進入受管分支的新 ship-required gate
    // 或已釘選 gate 的新 revision，不得讓已合併的 claim 變成 PlanInvalid（見 docs/gate-change-approval.md）。
    // facts-only 的畫面投影（evaluate_criteria_for_progress）另以收據事實套用同一規則。
    if merge_completed_for_claim(&current_facts, &reconciled) {
        retain_pinned_gates(current_facts.to_mut());
    }
    let definitions = check_definitions(&current_facts, &reconciled, Some(git));
    let (criteria, mut diagnostics) =
        evaluate_criteria_with_diagnostics(&current_facts, &reconciled, &definitions);
    if facts.merge_queue.current_tip != live_tip {
        diagnostics.push(Diagnostic::ResourcePolicy(
            "Git target-tip hint differs from the live Git tip".into(),
        ));
    }
    if let Some(SnapshotBody::GitTargetTip(snapshot_tip)) = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .map(|snapshot| &snapshot.body)
    {
        if snapshot_tip.commit != live_tip {
            diagnostics.push(Diagnostic::ResourcePolicy(
                "Git target-tip snapshot differs from the live Git tip".into(),
            ));
        }
    }
    diagnostics.extend(
        reconciled.history_only.iter().map(|(job, mismatches)| {
            Diagnostic::HistoryOnlyResult(job.clone(), mismatches.clone())
        }),
    );
    if !definitions.low_confidence.is_empty() {
        diagnostics.push(Diagnostic::DefinitionLowConfidence(
            definitions.low_confidence.clone(),
        ));
    }
    if !facts.unresolved_isolation_incidents.is_empty() {
        return isolation_incident_blocked(facts, reconciled, definitions, criteria, diagnostics);
    }
    // 目標或 gate 已更新時沿用同一份資料。只有排程階段暫時套用最新授權。
    let mut effective_facts = current_facts;
    let mut bound_authorization = None;
    if facts.authorization_latest_version > facts.claim.authorization_version {
        if let Some(latest) = facts
            .latest_authorization
            .as_ref()
            .filter(|authorization| authorization.version == facts.authorization_latest_version)
        {
            bound_authorization = Some(std::mem::replace(
                &mut effective_facts.to_mut().authorization,
                latest.clone(),
            ));
            diagnostics.push(Diagnostic::ResourcePolicy(
                "latest authorization applied to stage authorization and resource scheduling"
                    .into(),
            ));
        } else {
            diagnostics.push(Diagnostic::ResourcePolicy(
                "latest authorization version is available but its content is missing".into(),
            ));
        }
    }

    let (mut producers, queue_event, derived_approval, producer_judgments, producer_diagnostics) =
        find_producers_with_trace(
            &effective_facts,
            &reconciled,
            &definitions,
            &criteria,
            git,
            judgment,
        );
    producers.extend(candidate_ref_producers(&effective_facts, git, &producers));
    diagnostics.extend(producer_diagnostics);
    let authorized =
        apply_authorization(&effective_facts, &reconciled, producers.clone(), judgment);
    let mut scheduled = schedule_resources(&effective_facts, authorized.kept.clone());
    let selection_traces = selection_traces_for(&effective_facts, &authorized, &scheduled);
    diagnostics.extend(authorized.diagnostics);
    diagnostics.append(&mut scheduled.diagnostics);
    let mut removed = authorized.removed;
    removed.append(&mut scheduled.removed);
    let mut judgments = producer_judgments;
    judgments.extend(authorized.judgments);
    judgments.sort_by(|left, right| left.id.cmp(&right.id));
    judgments.dedup_by(|left, right| left.id == right.id);

    let mut trace_scheduled = scheduled
        .scheduled
        .iter()
        .filter(|producer| {
            !matches!(
                producer,
                ScheduledProducer::Git(GitOperationIntent::CreateCandidateRef { .. })
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    trace_scheduled.extend(
        scheduled
            .waits
            .iter()
            .cloned()
            .map(ScheduledProducer::Waiting),
    );
    trace_scheduled.extend(
        scheduled
            .scheduled
            .iter()
            .filter(|producer| {
                matches!(
                    producer,
                    ScheduledProducer::Git(GitOperationIntent::CreateCandidateRef { .. })
                )
            })
            .cloned(),
    );
    let trace = DerivationTrace {
        reconciled,
        definitions,
        criteria,
        producers,
        authorized: authorized.kept,
        removed,
        scheduled: trace_scheduled,
        judgments,
        queue_event,
        derived_approval,
    };
    if let Some(bound) = bound_authorization {
        effective_facts.to_mut().authorization = bound;
    }
    let mut derivation = produce(&effective_facts, scheduled, diagnostics, trace);
    if let Derivation::Continue(step) = &mut derivation {
        step.selection_traces = selection_traces;
    }
    derivation
}

/// 本 claim 的合併已完成：最後一筆 merge 操作屬於本 claim 與其 ship candidate，且 reconcile 為
/// Done 或 ReceiptMissingRecovered。TreeMismatch、StrategyMismatch、NotInHistory、Pending 都不算。
fn merge_completed_for_claim(facts: &ClaimFacts, reconciled: &Reconciled) -> bool {
    if !matches!(
        reconciled.merge_reconciliation,
        Some(
            MergeReconciliation::Done { .. } | MergeReconciliation::ReceiptMissingRecovered { .. }
        )
    ) {
        return false;
    }
    merge_operation_for(facts).is_some_and(|operation| {
        operation.claim == facts.claim.id
            && operation.ship_candidate.as_ref().is_some_and(|id| {
                facts
                    .ship_candidates
                    .iter()
                    .any(|ship| &ship.id == id && ship.claim == facts.claim.id)
            })
    })
}

/// facts-only 版本（無 git）：最後一筆 merge 操作屬於本 claim 與其 ship candidate，且已成功並留有收據。
/// 無法比對 tree／strategy，只認收據這項可確認的事實；帶 git 的推導仍以 reconcile 為準。
fn merge_receipt_recorded_for_claim(facts: &ClaimFacts) -> bool {
    merge_operation_for(facts).is_some_and(|operation| {
        let Some(GitOperationResult::Succeeded { receipt, .. }) = operation.result.as_ref() else {
            return false;
        };
        if operation.claim != facts.claim.id {
            return false;
        }
        let Some(ship) = operation.ship_candidate.as_ref().and_then(|id| {
            facts
                .ship_candidates
                .iter()
                .find(|ship| &ship.id == id && ship.claim == facts.claim.id)
        }) else {
            return false;
        };
        // 可由事實判定的結果不符（tree／strategy）與 reconcile 的 TreeMismatch、StrategyMismatch、
        // NotInHistory 一致，不算已完成；收據遺失時無從比對，維持只認成功結果。
        if operation.strategy.unwrap_or(ship.strategy) != ship.strategy {
            return false;
        }
        receipt.as_ref().map_or(true, |receipt| {
            receipt.tree == ship.result_tree && receipt.strategy_used == ship.strategy
        })
    })
}

/// gates 與 gate_sources 只保留 plan.gate_pins 已釘選的 gate（以 GateIdentity 比對）。
fn retain_pinned_gates(facts: &mut ClaimFacts) {
    let pinned = facts
        .plan
        .as_ref()
        .map(|plan| {
            plan.gate_pins
                .iter()
                .map(GatePin::identity)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    facts.gates.retain(|gate| pinned.contains(&gate.identity()));
    facts
        .gate_sources
        .retain(|identity, _| pinned.contains(identity));
}

// ISO-3：未裁決的隔離事故是 stop-the-line。開放 claim 整張受阻，不跑 producer、授權、排程與 close
// 推導（不派任何 stage 的 ReadyJob、不發 judgment）；trace 只留 reconcile 與 criteria。只有 owner 裁決
// 能解除，ResolveBlocked 的回答清不掉事故，所以截止後也不轉成提問。同 job＋kind 只留一個，依偵測序。
fn isolation_incident_blocked(
    facts: &ClaimFacts,
    reconciled: Reconciled,
    definitions: DefinitionStatus,
    criteria: Vec<AcceptanceCriterionEvaluation>,
    diagnostics: Vec<Diagnostic>,
) -> Derivation {
    let mut actions = Vec::new();
    for incident in &facts.unresolved_isolation_incidents {
        let action = NextAction::Blocked {
            reason: BlockedReason::IsolationIncident {
                job: JobRef {
                    job: incident.job.clone(),
                    attempt: incident.attempt,
                },
                kind: incident.kind.clone(),
            },
        };
        if !actions.contains(&action) {
            actions.push(action);
        }
    }
    let trace = DerivationTrace {
        reconciled,
        definitions,
        criteria,
        producers: Vec::new(),
        authorized: Vec::new(),
        removed: Vec::new(),
        scheduled: Vec::new(),
        judgments: Vec::new(),
        queue_event: None,
        derived_approval: None,
    };
    Derivation::Continue(NextStep::from_actions(actions, diagnostics, trace))
}

// Project the authorization and scheduling decisions already made in this derivation.
// Selection always comes from the scheduled result, including semantic reuse and waits.
fn selection_traces_for(
    facts: &ClaimFacts,
    authorized: &Authorized,
    scheduled: &Scheduled,
) -> BTreeMap<StageId, crate::resource::FallbackTrace> {
    let mut traces = authorized.selection_context.clone();
    for (stage, trace) in &mut traces {
        let chosen = authorized.kept.iter().find_map(|producer| match producer {
            AuthorizedProducer::Stage {
                stage: id,
                agent_model,
                ..
            } if id == stage => Some(agent_model),
            _ => None,
        });
        let selected = scheduled
            .scheduled
            .iter()
            .find_map(|producer| match producer {
                ScheduledProducer::ReadyJob(ready) if &ready.stage == stage => {
                    Some(ready.agent_model.clone())
                }
                _ => None,
            });
        let mut order =
            if let Some(scheduling) = trace.scheduling.as_ref().filter(|s| !s.order.is_empty()) {
                scheduling
                    .order
                    .iter()
                    .map(|entry| entry.agent_model.clone())
                    .collect::<Vec<_>>()
            } else {
                chosen.cloned().into_iter().collect::<Vec<_>>()
            };
        order.extend(
            trace
                .candidates
                .iter()
                .filter(|model| Some(*model) != chosen && model.harness != "pi")
                .cloned(),
        );
        for model in order {
            if selected.as_ref() == Some(&model) {
                break;
            }
            if let Some(subscription) = facts
                .resources
                .subscriptions
                .iter()
                .find(|sub| sub.agent_model == model)
            {
                let decision = crate::resource::decide_availability_with_quota_gate(
                    subscription,
                    &facts.resources.subscription_reservations,
                    &stage_quota_demand(facts, stage, stage_persona(facts, stage)),
                )
                .0;
                let waiting = matches!(decision, AvailabilityDecision::WaitingOnly { .. });
                let available = matches!(
                    decision,
                    AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown
                );
                if !available {
                    trace.skipped.push(crate::resource::FallbackSkipRecord {
                        agent_model: model.clone(),
                        subscription: subscription.subscription.clone(),
                        reset_unix: match decision {
                            AvailabilityDecision::TemporarilyUnavailable => {
                                subscription.five_hour_reset_unix
                            }
                            _ => subscription.weekly_reset_unix,
                        },
                        decision,
                        effective_weekly_remaining_pct: subscription.weekly_remaining_pct,
                    });
                }
                if waiting || (trace.selected.is_none() && chosen == Some(&model) && available) {
                    break;
                }
            }
            if matches!(trace.reason, Some(ProduceReason::SemanticRepair { .. })) {
                break;
            }
        }
        if let (Some(scheduling), Some(model), Some(policy)) = (
            trace.scheduling.as_mut(),
            selected.as_ref(),
            facts.scheduling.as_ref(),
        ) {
            if let Some(index) = scheduling
                .order
                .iter()
                .position(|entry| &entry.agent_model == model)
                .filter(|&index| scheduling.order.len() == 1 || index + 1 < scheduling.order.len())
            {
                use crate::scheduling::{SameTierOrderKind, SelectionReasonKind as Kind};
                let current = &scheduling.order[index];
                let next = scheduling.order.get(index + 1);
                let kind = match next {
                    None if scheduling.order.len() == 1 => Kind::SingleCandidate,
                    None => Kind::SingleCandidate,
                    Some(other)
                        if current.tier_rank != other.tier_rank || current.tier != other.tier =>
                    {
                        Kind::TierPreference
                    }
                    Some(other) if current.expiry_unix != other.expiry_unix => Kind::ExpiryFirst,
                    Some(other)
                        if policy.active_profile_record().same_tier_order
                            == SameTierOrderKind::HigherRemainingFirst
                            && current.effective_remaining_pct != other.effective_remaining_pct =>
                    {
                        Kind::HigherRemainingFirst
                    }
                    Some(other)
                        if policy.active_profile_record().same_tier_order
                            == SameTierOrderKind::LeastRecentlySelectedFirst
                            && current.last_selected_seq != other.last_selected_seq =>
                    {
                        Kind::LeastRecentlySelectedFirst
                    }
                    _ => Kind::StableTieBreak,
                };
                if !scheduling
                    .reasons
                    .iter()
                    .any(|entry| entry.agent_model.as_ref() == Some(model) && entry.kind == kind)
                {
                    scheduling
                        .reasons
                        .push(crate::scheduling::SelectionReasonRecord {
                            agent_model: Some(model.clone()),
                            subscription: None,
                            kind,
                            detail: None,
                        });
                }
            }
        }
        trace.selected = selected;
        let stage_definition = plan_review::stage_definition(facts, stage)
            .unwrap_or_else(|| bootstrap_stage(stage.clone()));
        let source = current_source_from_facts(facts);
        trace.tier = m5_tier_selection_trace(
            facts,
            source.as_ref(),
            &stage_definition,
            &trace.excluded,
            &trace.candidates,
            trace.selected.as_ref(),
        );
        trace.entered_api = trace
            .selected
            .as_ref()
            .is_some_and(|model| model.harness == "pi");
        if trace.selected.is_none() {
            let removed = authorized.removed.iter().chain(&scheduled.removed).any(|(producer, _)| matches!(producer, Producer::Stage { stage: id, .. } if id == stage));
            trace.refusal = if !removed {
                Some("等待資源".into())
            } else if trace.candidates.iter().any(|model| model.harness == "pi")
                && facts.resources.api_budget_remaining.0 == 0
            {
                Some("API budget 不足".into())
            } else if matches!(trace.reason, Some(ProduceReason::SemanticRepair { .. })) {
                Some("SemanticRepair：沿用模型不可用或未獲授權".into())
            } else {
                Some("沒有符合授權與獨立性要求的可用模型".into())
            };
        }
    }
    traces
}

type Reconciled = ReconcileSummary;
type ProducerTrace = (
    Vec<Producer>,
    Option<MergeQueueEvent>,
    Option<DecisionKind>,
    Vec<Judgment>,
    Vec<Diagnostic>,
);
pub(crate) struct Authorized {
    selection_context: BTreeMap<StageId, crate::resource::FallbackTrace>,
    kept: Vec<AuthorizedProducer>,
    removed: Vec<(Producer, BlockedReason)>,
    judgments: Vec<Judgment>,
    diagnostics: Vec<Diagnostic>,
}

pub(crate) struct Scheduled {
    scheduled: Vec<ScheduledProducer>,
    waits: Vec<WaitingCondition>,
    // §6.7 does not name this output, but §6.8 requires schedule-level blocking reasons to
    // use the same unconditional Blocked and deadline-gated Ask path as authorization.
    removed: Vec<(Producer, BlockedReason)>,
    diagnostics: Vec<Diagnostic>,
}

pub(crate) fn reconcile(facts: &ClaimFacts, git: &dyn GitHistoryPort) -> Reconciled {
    reconcile_with_history(facts, Some(git))
}

pub(crate) fn reconcile_from_facts(facts: &ClaimFacts) -> Reconciled {
    reconcile_with_history(facts, None)
}

// 初次查找直接比對。只在實際有多筆查詢時才為同一批 job 建索引。
pub(crate) fn job_lookup<'a>(
    jobs: &'a [Job],
    queries: usize,
) -> impl FnMut(&JobRef) -> Option<&'a Job> {
    let mut first = true;
    let mut index = None;
    move |id| {
        if first || jobs.len() <= 48 {
            first = false;
            return jobs.iter().find(|job| &job.r#ref == id);
        }
        let find = index.get_or_insert_with(|| jobs_by_reference(jobs, queries));
        find(id)
    }
}

fn jobs_by_reference<'a>(
    jobs: impl IntoIterator<Item = &'a Job> + Clone + 'a,
    queries: usize,
) -> impl Fn(&JobRef) -> Option<&'a Job> + 'a {
    // 結果只有一、兩筆時直接搜尋。多次查詢才排序，同一 job 與 attempt 仍取第一筆。
    let sorted = (queries > 2).then(|| {
        let mut index = jobs.clone().into_iter().collect::<Vec<_>>();
        index.sort_by(|left, right| left.r#ref.cmp(&right.r#ref));
        index
    });
    move |id| {
        let Some(index) = &sorted else {
            return jobs.clone().into_iter().find(|job| &job.r#ref == id);
        };
        let i = index.partition_point(|job| &job.r#ref < id);
        index.get(i).copied().filter(|job| &job.r#ref == id)
    }
}

fn reconcile_with_history(facts: &ClaimFacts, git: Option<&dyn GitHistoryPort>) -> Reconciled {
    let mut results = facts.pending_results.iter().collect::<Vec<_>>();
    results.sort_by(|left, right| {
        (
            left.result_seq,
            &left.binding.job.job,
            left.binding.job.attempt,
        )
            .cmp(&(
                right.result_seq,
                &right.binding.job.job,
                right.binding.job.attempt,
            ))
    });
    let find_job = jobs_by_reference(&facts.jobs, results.len());
    let mut applied_results = Vec::new();
    let mut history_only = Vec::new();
    let mut measurement_failures = BTreeSet::new();
    for result in results {
        let Some(job) = find_job(&result.binding.job) else {
            history_only.push((result.binding.job.clone(), vec![BindingMismatch::JobId]));
            continue;
        };
        match accept_job_result(job, result) {
            crate::job::ResultAcceptance::Applied => applied_results.push(result.clone()),
            crate::job::ResultAcceptance::HistoryOnly(mismatches) => {
                if crate::job::history_only_failure(result, &mismatches)
                    == Some(FailureClass::ExecutorConfig)
                {
                    measurement_failures.insert(&result.binding.job);
                }
                history_only.push((result.binding.job.clone(), mismatches));
            }
        }
    }
    let contract_violation_jobs = history_only
        .iter()
        .filter_map(|(job, mismatches)| {
            (mismatches.contains(&BindingMismatch::AgentModel)
                || mismatches.contains(&BindingMismatch::BuildId))
            .then_some(job.clone())
        })
        .collect::<BTreeSet<_>>();

    let mut pending_git_ops = Vec::new();
    let mut target_moved_to = None;
    let mut merge_reconciliation = None;
    // 原本取穩定升冪排序的最後一筆，鍵相同時仍以後者對帳。
    if let Some(operation) = latest_merge(facts.git_operations.iter()) {
        match &operation.result {
            Some(GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch { actual },
                ..
            }) => target_moved_to = Some(actual.clone()),
            Some(GitOperationResult::Failed { .. }) => {
                merge_reconciliation = Some(MergeReconciliation::NotInHistory)
            }
            None | Some(GitOperationResult::Succeeded { .. }) => {
                let ship = operation
                    .ship_candidate
                    .as_ref()
                    .and_then(|id| facts.ship_candidates.iter().find(|ship| &ship.id == id));
                if let Some(ship) = ship {
                    merge_reconciliation =
                        git.map(|history| reconcile_merge(operation, ship, history));
                } else {
                    pending_git_ops.push(operation.id.clone());
                }
            }
        }
    }
    for operation in &facts.git_operations {
        if operation.kind != GitOperationKind::Merge && operation.result.is_none() {
            pending_git_ops.push(operation.id.clone());
        }
    }
    // 後續依操作編號二分搜尋尚未完成的 git 操作。
    pending_git_ops.sort_unstable();

    let current_source = current_source_for(facts, &contract_violation_jobs);
    let active_ship = current_source.as_ref().and_then(|source| {
        latest_ship_for_current_source(facts, source)
            .or_else(|| nearest_unresolved_conflict_ship_for_source(facts, source))
    });
    let conflict_resolution_candidates = active_ship
        .as_ref()
        .map(|ship| {
            facts
                .candidates
                .iter()
                .filter(|candidate| {
                    matches!(
                        &candidate.lineage.origin,
                        CandidateOrigin::ConflictResolution { ship_candidate, .. }
                            if ship_candidate == &ship.id
                    )
                })
                .map(|candidate| candidate.id.clone())
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();

    // 每個 job 與 attempt 只記一次，保留最先出現的 stage 和是否已符合重試條件。
    let mut retry_jobs = BTreeMap::new();
    for result in &applied_results {
        if let JobOutcome::Failed(class) = result.outcome {
            if matches!(
                class.recovery(),
                Recovery::Retry | Recovery::Semantic | Recovery::Reassign
            ) || (class == FailureClass::Sandbox
                && facts
                    .isolation_retried_attempts
                    .contains(&result.binding.job))
            {
                retry_jobs.insert(&result.binding.job, (None, true));
            }
        }
    }
    for job in &contract_violation_jobs {
        retry_jobs.insert(job, (None, true));
    }
    // 有效回報仍保留 CandidateNotRetained 供回收 worktree，並不消耗修復次數。
    let reported = applied_results
        .iter()
        .filter(|result| result.outcome.builder_blocker().is_some())
        .map(|result| &result.binding.job)
        .collect::<BTreeSet<_>>();
    for decision in &facts.decisions {
        if let DecisionKind::CandidateNotRetained { job, .. } = &decision.kind {
            if !reported.contains(job) {
                retry_jobs.entry(job).or_default();
            }
        }
    }
    // 量測失敗的 builder 仍要靠 CandidateNotRetained 清理 worktree，不能因此扣重試。
    for job in measurement_failures {
        retry_jobs.remove(job);
    }
    if !retry_jobs.is_empty() {
        for job in &facts.jobs {
            if let Some((stage, retry)) = retry_jobs.get_mut(&job.r#ref) {
                stage.get_or_insert(&job.stage);
                // candidate 未保留時，任一筆同次嘗試的已終止 builder 即符合條件。
                *retry |= job.persona == Persona::Builder
                    && matches!(job.state, JobState::Terminal { .. });
            }
        }
    }
    let mut retry_counts = BTreeMap::new();
    for (stage, retry) in retry_jobs.into_values() {
        if let (Some(stage), true) = (stage, retry) {
            *retry_counts.entry(stage.clone()).or_insert(0) += 1;
        }
    }

    let mut running_current = facts
        .jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Launched(_)) && job.current)
        .filter(|job| {
            if plan_review::plan_for_job(facts, job).is_some() {
                return true;
            }
            let Some(stage) = facts
                .plan
                .as_ref()
                .and_then(|plan| plan.stages.iter().find(|stage| stage.id == job.stage))
            else {
                return false;
            };
            if job.stage_contract_digest != stage.contract_digest() {
                return false;
            }
            if let Some(ship) = job.input.ship_candidate_input.as_ref() {
                return active_ship
                    .as_ref()
                    .is_some_and(|current| &current.id == ship);
            }
            if let Some(candidate) = job.input.candidate_input.as_ref() {
                return current_source.as_ref() == Some(candidate);
            }
            true
        })
        .map(|job| job.r#ref.clone())
        .collect::<Vec<_>>();
    running_current.sort_unstable();

    let mut children_terminal = BTreeMap::new();
    for child in &facts.children {
        children_terminal.insert(
            child.name.clone(),
            child.closure.as_ref().and(child.terminal_candidate.clone()),
        );
    }
    // 修復產出的 candidate 沒有 lineage parent，只看 lineage 會讓輪數在每次修復後歸零（#26）。
    let repaired_from = current_source
        .as_ref()
        .map(|source| repaired_from_ids(facts, source))
        .unwrap_or_default();
    let adversarial_rounds = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && subject_candidate(&evidence.subject).is_some_and(|candidate| {
                    repaired_from.contains(&candidate)
                        || conflict_resolution_candidates.contains(&candidate)
                })
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && matches!(evidence.verdict, EvidenceVerdict::Fail { .. })
        })
        .count();

    ReconcileSummary {
        applied_results,
        history_only,
        pending_git_ops,
        target_moved_to,
        merge_reconciliation,
        current_tip: facts.merge_queue.current_tip.clone(),
        current_source,
        active_ship,
        children_terminal,
        running_current,
        retry_counts,
        adversarial_rounds: u32::try_from(adversarial_rounds).unwrap_or(u32::MAX),
    }
}

pub(crate) fn check_definitions(
    facts: &ClaimFacts,
    _reconciled: &Reconciled,
    git: Option<&dyn GitHistoryPort>,
) -> DefinitionStatus {
    let mut problems = Vec::new();
    let mut low_confidence = Vec::new();
    if facts.spec.validate().is_err() {
        problems.push(DefinitionProblem::SpecInvalid);
    }
    if facts.spec_latest_version > facts.claim.spec.version {
        problems.push(DefinitionProblem::SpecStale);
    }
    if facts.authorization.version != facts.claim.authorization_version {
        problems.push(DefinitionProblem::AuthorizationVersionMismatch);
    }
    match &facts.plan {
        None => problems.push(DefinitionProblem::PlanMissing),
        Some(plan) => {
            if plan.spec_version != facts.spec.version {
                problems.push(DefinitionProblem::PlanStale);
            }
            match validate_plan(plan, &facts.spec, &facts.workflow) {
                PlanValidation::Invalid(_) => problems.push(DefinitionProblem::PlanInvalid),
                PlanValidation::ValidLowConfidence { missing_jev_fields } => {
                    low_confidence = missing_jev_fields;
                }
                PlanValidation::Valid => {}
            }
            if let Some(SnapshotBody::SkillList(skills)) = facts
                .snapshots
                .get(&SnapshotKind::SkillList)
                .map(|snapshot| &snapshot.body)
            {
                // §13.8 wp5-dev-05／07：gate 來源檢查是 git-backed——git 可用時只信 live history
                // （WP15：live tip 是權威）；facts-only 推導（git 為 None，只在測試與投影）沒有權威可判，
                // 不驗來源（production daemon 必帶 git，M3 契約）。
                let on_target = |commit: &CommitId| match git {
                    Some(history) => {
                        history.contains(&facts.claim.repo, &facts.claim.target_branch, commit)
                    }
                    None => true,
                };
                if validate_plan_against_gates(
                    plan,
                    // §13.8 wp5-dev-06：ClaimFacts 只有現行 plan，domain 的 previous 傳 None；
                    // 相對前一版的 GatePinDowngradeUnflagged 由 store `adopt_plan` 在採信時驗。
                    None,
                    &facts.gates,
                    &facts.gate_sources,
                    &on_target,
                    skills,
                    &facts.spec,
                    &facts.workflow,
                )
                .is_err()
                {
                    problems.push(DefinitionProblem::PlanInvalid);
                }
                let plan_review = facts
                    .decisions
                    .iter()
                    .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
                    .filter_map(|decision| match &decision.kind {
                        DecisionKind::PlanAdopted {
                            plan: adopted,
                            revision,
                            plan_review,
                        } if adopted == &plan.id && *revision == plan.revision => {
                            plan_review.as_ref()
                        }
                        _ => None,
                    })
                    .max_by_key(|evidence_id| {
                        facts
                            .evidence
                            .iter()
                            .find(|evidence| &evidence.id == *evidence_id)
                            .and_then(|evidence| facts.evidence_seq.get(&evidence.id))
                            .map(|seq| seq.0)
                            .unwrap_or_default()
                    })
                    .and_then(|evidence_id| {
                        facts
                            .evidence
                            .iter()
                            .find(|evidence| &evidence.id == evidence_id)
                    });
                let authorization = facts
                    .plan_adoption_authorization
                    .as_ref()
                    .unwrap_or_else(|| crate::child_claim::effective_authorization(facts));
                if validate_plan_review(plan, authorization, plan_review).is_err() {
                    problems.push(DefinitionProblem::PlanInvalid);
                }
            } else if plan
                .stages
                .iter()
                .any(|stage| !stage.required_skill_names.is_empty())
            {
                problems.push(DefinitionProblem::PlanInvalid);
            }
            for pin in &plan.gate_pins {
                if !facts
                    .gates
                    .iter()
                    .any(|gate| gate.id == pin.gate && gate.revision == pin.revision)
                {
                    problems.push(DefinitionProblem::GatePinUnresolved);
                    break;
                }
            }
            let skill_snapshot_present = facts
                .snapshots
                .get(&SnapshotKind::SkillList)
                .is_some_and(|snapshot| matches!(&snapshot.body, SnapshotBody::SkillList(_)));
            if !skill_snapshot_present {
                problems.push(DefinitionProblem::SkillSnapshotMissing);
            }
        }
    }
    if facts.workflow.validate().is_err() || facts.workflow.identity() != facts.claim.workflow {
        problems.push(DefinitionProblem::WorkflowMismatch);
    }
    problems.sort_unstable_by_key(definition_problem_order);
    problems.dedup();
    DefinitionStatus {
        ok: problems.is_empty(),
        problems,
        low_confidence,
    }
}

fn definition_problem_order(problem: &DefinitionProblem) -> u8 {
    match problem {
        DefinitionProblem::SpecInvalid => 0,
        DefinitionProblem::SpecStale => 1,
        DefinitionProblem::AuthorizationVersionMismatch => 2,
        DefinitionProblem::PlanMissing => 3,
        DefinitionProblem::PlanStale => 4,
        DefinitionProblem::PlanInvalid => 5,
        DefinitionProblem::GatePinUnresolved => 6,
        DefinitionProblem::SkillSnapshotMissing => 7,
        DefinitionProblem::WorkflowMismatch => 8,
    }
}

pub(crate) fn evaluate_criteria(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    definitions: &DefinitionStatus,
) -> Vec<AcceptanceCriterionEvaluation> {
    evaluate_criteria_with_diagnostics(facts, reconciled, definitions).0
}

pub(crate) fn evaluate_criteria_for_progress(
    facts: &ClaimFacts,
) -> Vec<AcceptanceCriterionEvaluation> {
    let reconciled = reconcile_from_facts(facts);
    // 與 derive_next_step 的結案推導一致：本 claim 合併收據已記錄時只認已釘選的 gate，
    // 否則終局投影會因合併後才出現的 gate 讓驗收顯示 0 項成立。
    let mut filtered;
    let facts = if merge_receipt_recorded_for_claim(facts) {
        filtered = facts.clone();
        retain_pinned_gates(&mut filtered);
        &filtered
    } else {
        facts
    };
    let definitions = check_definitions(facts, &reconciled, None);
    evaluate_criteria(facts, &reconciled, &definitions)
}

// 每輪只推進到已查過的最遠位置，重複的 identity 仍取原序第一個 gate。
fn evidence_gates<'a>(gates: &'a [Gate]) -> impl FnMut(GateIdentity) -> Option<&'a Gate> {
    let mut remaining = gates.iter();
    let mut seen = BTreeMap::new();
    move |identity| {
        if let Some(&gate) = seen.get(&identity) {
            return Some(gate);
        }
        for gate in remaining.by_ref() {
            let key = gate.identity();
            seen.entry(key).or_insert(gate);
            if key == identity {
                return Some(gate);
            }
        }
        None
    }
}

fn evidence_candidates<'a>(
    candidates: &'a [Candidate],
) -> impl FnMut(&CandidateId) -> Option<&'a Candidate> {
    let mut by_id = None;
    move |id| {
        let first = candidates.first()?;
        if &first.id == id {
            return Some(first);
        }
        by_id
            .get_or_insert_with(|| candidates_by_id(candidates))
            .get(id)
            .copied()
    }
}

fn pending_result_evidence_admissibility(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
) -> (BTreeSet<EvidenceId>, Vec<Diagnostic>) {
    let mut inadmissible = BTreeSet::new();
    let mut diagnostics = Vec::new();
    if (facts.pending_results.is_empty() && reconciled.history_only.is_empty())
        || !facts.evidence.iter().any(|item| item.accepted)
    {
        return (inadmissible, diagnostics);
    }
    let history = reconciled
        .history_only
        .iter()
        .map(|(job, _)| job)
        .collect::<BTreeSet<_>>();
    // 每個 job 和 attempt 只配對一次。保留第一個同名 job 及結果原序，
    // 讓同一來源的多筆 evidence 共用檢查結果，不複製 payload。
    let mut pending = BTreeMap::new();
    for item in &facts.evidence {
        if item.accepted && !history.contains(&item.origin) {
            pending.insert(&item.origin, (None, None));
        }
    }
    for job in &facts.jobs {
        if let Some((origin, _)) = pending.get_mut(&job.r#ref) {
            origin.get_or_insert(job);
        }
    }
    for result in &facts.pending_results {
        let Some((job, results)) = pending.get_mut(&result.binding.job) else {
            continue;
        };
        // 有結果但缺少 job 時要拒絕。沒有本輪結果的 evidence 則保留原判斷。
        let matching = results.get_or_insert_with(Vec::new);
        if let Some(job) = job {
            matching.push((result, accept_job_result(job, result)));
        }
    }
    let mut gate_by_identity = evidence_gates(&facts.gates);
    let mut candidate_by_id = evidence_candidates(&facts.candidates);
    for evidence in facts.evidence.iter().filter(|item| item.accepted) {
        if history.contains(&evidence.origin) {
            inadmissible.insert(evidence.id.clone());
            continue;
        }
        let Some((job, Some(matching))) = pending.get(&evidence.origin) else {
            continue;
        };
        if !job.is_some_and(|origin| {
            evidence_admissible_with_results(
                evidence,
                origin,
                matching,
                &mut gate_by_identity,
                &mut candidate_by_id,
            )
            .is_ok()
        }) {
            inadmissible.insert(evidence.id.clone());
            diagnostics.push(Diagnostic::NonApplicableEvidence {
                evidence: evidence.id.clone(),
                reason: NotApplicableReason::NotAccepted,
            });
        }
    }
    (inadmissible, diagnostics)
}

/// Evidence consumers outside criterion evaluation apply the same current-round admission
/// denials and HistoryOnly exclusions before selecting the latest evidence.
pub(crate) fn pending_evidence_admission_denials(facts: &ClaimFacts) -> BTreeSet<EvidenceId> {
    let reconciled = reconcile_from_facts(facts);
    pending_result_evidence_admissibility(facts, &reconciled).0
}

fn criterion_subject(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    criterion: &crate::spec::AcceptanceCriterion,
) -> Option<EvidenceSubject> {
    let mapping = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.acceptance_mapping.get(&criterion.id));
    if is_integration_criterion(facts, mapping, &criterion.id) {
        reconciled
            .active_ship
            .as_ref()
            .or_else(|| completed_ship(facts, reconciled))
            .map(|ship| EvidenceSubject::ShipCandidate(ship.id.clone()))
    } else {
        reconciled
            .current_source
            .as_ref()
            .map(|candidate| EvidenceSubject::Candidate(candidate.clone()))
    }
}

// 依輸入原序列出每項驗收標準已接受的 evidence。同 ID 的標準仍先取第一筆。
// gate 變更核准會查看全部已接受資料，是否可用於驗收則另依本輪結果判斷。
fn accepted_by_criterion(
    facts: &ClaimFacts,
) -> BTreeMap<&AcceptanceCriterionId, (&crate::spec::AcceptanceCriterion, Vec<&Evidence>)> {
    let mut by_id = BTreeMap::new();
    for criterion in &facts.spec.acceptance_criteria {
        by_id
            .entry(&criterion.id)
            .or_insert((criterion, Vec::new()));
    }
    for item in facts.evidence.iter().filter(|item| item.accepted) {
        for id in &item.criteria {
            if let Some((_, evidence)) = by_id.get_mut(id) {
                evidence.push(item);
            }
        }
    }
    by_id
}

fn usable_for_criterion(item: &Evidence, inadmissible: &BTreeSet<EvidenceId>) -> bool {
    // pending_result_evidence_admissibility 已排除所有 HistoryOnly 的來源，
    // 包含模型或 BuildId 不符的 attempt。
    !inadmissible.contains(&item.id)
        && !matches!(
            (&item.subject, &item.verdict),
            (
                EvidenceSubject::Plan { .. } | EvidenceSubject::CandidatePair { .. },
                _
            ) | (_, EvidenceVerdict::Preferred { .. })
        )
}

// 一輪驗收只會有一個 current candidate 和一個 ship candidate，兩者各自核對。
// 只有 candidate 才重用上游 evidence。走過的 parent 包含最後一個已知 id，
// 即使該 id 指向的 candidate 缺失，也沿用先比對 parent 才查找資料的規則。
struct CriterionSurfaces<'a> {
    facts: &'a ClaimFacts,
    subject: EvidenceSubject,
    current: SubjectSurfaces,
    ancestors: OnceCell<BTreeSet<&'a CandidateId>>,
}

impl<'a> CriterionSurfaces<'a> {
    fn new(facts: &'a ClaimFacts, reconciled: &Reconciled, subject: &EvidenceSubject) -> Self {
        Self {
            facts,
            subject: subject.clone(),
            current: subject_surfaces(facts, reconciled, subject),
            ancestors: OnceCell::new(),
        }
    }

    fn applicability_subject<'b>(&'b self, evidence: &'b Evidence) -> &'b EvidenceSubject {
        let (EvidenceSubject::Candidate(current), EvidenceSubject::Candidate(ancestor)) =
            (&self.subject, &evidence.subject)
        else {
            return &self.subject;
        };
        if LINEAGE_REUSE
            && current != ancestor
            && self
                .ancestors
                .get_or_init(|| {
                    candidate_lineage(current, &self.facts.candidates)
                        .filter_map(|candidate| candidate.lineage.parent.as_ref())
                        .collect()
                })
                .contains(ancestor)
        {
            &evidence.subject
        } else {
            &self.subject
        }
    }
}

fn reviewer_evidence_for_current_criterion<'a>(
    facts: &'a ClaimFacts,
    reconciled: &Reconciled,
    criterion: &crate::spec::AcceptanceCriterion,
    inadmissible: &BTreeSet<EvidenceId>,
) -> Vec<&'a Evidence> {
    let Some(subject) = criterion_subject(facts, reconciled, criterion) else {
        return Vec::new();
    };
    let current_surfaces = CriterionSurfaces::new(facts, reconciled, &subject);
    reviewer_evidence_for_criterion(
        criterion,
        &current_surfaces,
        facts.evidence.iter().filter(|item| {
            item.accepted
                && item.criteria.contains(&criterion.id)
                && usable_for_criterion(item, inadmissible)
        }),
    )
}

fn evaluate_criteria_with_diagnostics(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    definitions: &DefinitionStatus,
) -> (Vec<AcceptanceCriterionEvaluation>, Vec<Diagnostic>) {
    let (inadmissible_pending_evidence, mut diagnostics) =
        pending_result_evidence_admissibility(facts, reconciled);
    let unknown_definition = definitions.problems.iter().find(|problem| {
        matches!(
            problem,
            DefinitionProblem::PlanMissing
                | DefinitionProblem::PlanStale
                | DefinitionProblem::PlanInvalid
        )
    });
    let Some(plan) = facts.plan.as_ref() else {
        return (
            facts
                .spec
                .acceptance_criteria
                .iter()
                .map(|criterion| AcceptanceCriterionEvaluation {
                    id: criterion.id.clone(),
                    verdict: CriterionVerdict::Unknown(DefinitionProblem::PlanMissing),
                })
                .collect(),
            diagnostics,
        );
    };
    if let Some(problem) = unknown_definition {
        return (
            facts
                .spec
                .acceptance_criteria
                .iter()
                .map(|criterion| AcceptanceCriterionEvaluation {
                    id: criterion.id.clone(),
                    verdict: CriterionVerdict::Unknown((*problem).clone()),
                })
                .collect(),
            diagnostics,
        );
    }
    // 同一輪的驗收標準只會引用本輪的 candidate 或 ship candidate。
    // 依實際使用各計算一次，避免為每項標準重新計算整份 spec 的摘要。
    let mut candidate_surfaces = None;
    let mut ship_surfaces = None;
    // 只有 gate 的 evidence 會問 pin。保留每一對名稱與 identity，重複釘選也比照原來的 any。
    let pins = OnceCell::new();
    let pins = || {
        pins.get_or_init(|| {
            let mut pairs = plan
                .gate_pins
                .iter()
                .map(|pin| (pin.identity(), &pin.gate))
                .collect::<Vec<_>>();
            pairs.sort_unstable();
            pairs
        })
    };
    let accepted = accepted_by_criterion(facts);
    let mut gate_by_identity = evidence_gates(&facts.gates);
    let mut candidate_by_id = evidence_candidates(&facts.candidates);
    let mut evaluations = Vec::with_capacity(facts.spec.acceptance_criteria.len());
    for criterion in &facts.spec.acceptance_criteria {
        match &criterion.verification {
            VerificationKind::GitSnapshot { kind } => {
                if let Some(snapshot) = facts.snapshots.get(kind) {
                    // §6.4 makes the snapshot itself decisive; EvidenceId has no snapshot form.
                    // The stable prefix keeps this projection disjoint from persisted evidence IDs.
                    evaluations.push(AcceptanceCriterionEvaluation {
                        id: criterion.id.clone(),
                        verdict: CriterionVerdict::Satisfied {
                            evidence: EvidenceId::from(format!("snapshot:{}", snapshot.id.0)),
                        },
                    });
                } else {
                    evaluations.push(AcceptanceCriterionEvaluation {
                        id: criterion.id.clone(),
                        verdict: CriterionVerdict::Missing,
                    });
                }
                continue;
            }
            // c2-lint: contract-match
            VerificationKind::MachineGate { .. } | VerificationKind::Review { .. } => {}
        }

        let Some(subject) = criterion_subject(facts, reconciled, criterion) else {
            evaluations.push(AcceptanceCriterionEvaluation {
                id: criterion.id.clone(),
                verdict: CriterionVerdict::Missing,
            });
            continue;
        };
        let integration = matches!(subject, EvidenceSubject::ShipCandidate(_));
        let current_surfaces = if integration {
            &mut ship_surfaces
        } else {
            &mut candidate_surfaces
        }
        .get_or_insert_with(|| CriterionSurfaces::new(facts, reconciled, &subject));
        let mut seen_evidence = accepted[&criterion.id]
            .1
            .iter()
            .copied()
            .filter(|item| usable_for_criterion(item, &inadmissible_pending_evidence))
            .collect::<Vec<_>>();
        let mut applicable = reviewer_evidence_for_criterion(
            criterion,
            current_surfaces,
            seen_evidence.iter().copied(),
        );
        // 審查已按原順序納入。診斷只排其餘項目，但是否回退到 job 序號
        // 仍須以整組 evidence 判斷，包括已納入的審查及與它同 ID 的列。
        if applicable.len() == seen_evidence.len() {
            seen_evidence.clear();
        } else if seen_evidence.len() > 1 {
            let order = evidence_order(facts, &seen_evidence);
            if !applicable.is_empty() {
                let reviewer_ids = applicable
                    .iter()
                    .map(|&item| &item.id)
                    .collect::<BTreeSet<_>>();
                seen_evidence.retain(|item| !reviewer_ids.contains(&item.id));
            }
            seen_evidence.sort_by_cached_key(|evidence| order(evidence));
        }
        for evidence in seen_evidence {
            let applicability = crate::evidence::evidence_applicability_with_pins(
                evidence,
                current_surfaces.applicability_subject(evidence),
                &current_surfaces.current,
                |id| pins().binary_search_by_key(id, |pair| pair.0).is_ok(),
            );
            let contract_matches = match (&criterion.verification, evidence.producer) {
                (VerificationKind::MachineGate { gate }, EvidenceProducer::Gate { identity }) => {
                    pins().binary_search(&(identity, gate)).is_ok()
                }
                _ => false,
            };
            if applicability == Applicability::Applicable && contract_matches {
                applicable.push(evidence);
            } else {
                let reason = match applicability {
                    Applicability::NotApplicable(reason) => reason,
                    Applicability::Applicable => NotApplicableReason::SubjectMismatch,
                };
                diagnostics.push(Diagnostic::NonApplicableEvidence {
                    evidence: evidence.id.clone(),
                    reason,
                });
            }
        }
        applicable.retain(|evidence| {
            if let Some(diagnostic) = gate_implementation_diagnostic_with(
                facts,
                &evidence.subject,
                evidence,
                &subject,
                &mut gate_by_identity,
                &mut candidate_by_id,
            ) {
                diagnostics.push(diagnostic);
                return false;
            }
            true
        });
        let latest = latest_criterion_evidence(facts, Some(criterion), &applicable);
        let required_reviews = match (&facts.workflow.kind, &facts.workflow.params) {
            (
                WorkflowKind::CrossValidation,
                KindParams::CrossValidation {
                    required_independent_reviews,
                    ..
                },
                // c2-lint: contract-match
            ) if matches!(criterion.verification, VerificationKind::Review { .. }) => {
                usize::from(*required_independent_reviews)
            }
            _ if matches!(criterion.verification, VerificationKind::Review { .. }) => 1, // c2-lint: contract-match
            _ => 0,
        };
        let passing_reviews = latest
            .iter()
            .filter(|evidence| {
                matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                    && matches!(evidence.verdict, EvidenceVerdict::Pass)
            })
            .collect::<Vec<_>>();
        // 各組最新的 evidence 已按同一個順序排列，同鍵取最後一筆。
        let failed = latest
            .iter()
            .rfind(|evidence| matches!(evidence.verdict, EvidenceVerdict::Fail { .. }));
        let verdict = if let Some(evidence) = failed {
            CriterionVerdict::Failed {
                evidence: evidence.id.clone(),
                dispositions: evidence_dispositions(facts, evidence),
            }
        } else if required_reviews > 0 && passing_reviews.len() >= required_reviews {
            CriterionVerdict::Satisfied {
                evidence: passing_reviews.last().expect("review count met").id.clone(),
            }
        } else if required_reviews == 0 {
            if let Some(evidence) = latest
                .iter()
                .rfind(|evidence| matches!(evidence.verdict, EvidenceVerdict::Pass))
            {
                CriterionVerdict::Satisfied {
                    evidence: evidence.id.clone(),
                }
            } else {
                CriterionVerdict::Missing
            }
        } else {
            CriterionVerdict::Missing
        };
        evaluations.push(AcceptanceCriterionEvaluation {
            id: criterion.id.clone(),
            verdict,
        });
    }
    (evaluations, diagnostics)
}

/// 一個 criterion 的 evidence 依 gate identity 或 reviewer identity 分組，每組只取最新一份：同一個
/// gate／reviewer 較新的 evidence 蓋過舊的（較新的 Pass 蓋過舊的 Fail，反之亦然）。criterion 判定
/// （`evaluate_criteria_with_diagnostics`）與 builder 修復 prompt（M5 出關 P7）共用這一套規則；
/// 呼叫端負責先篩出適用的 evidence。`criterion` 為 `None` 時（對不到目前 spec 驗收標準的
/// evidence），reviewer identity 依 workflow 的 independence 決定。
pub fn latest_criterion_evidence<'a>(
    facts: &ClaimFacts,
    criterion: Option<&crate::spec::AcceptanceCriterion>,
    evidence: &[&'a Evidence],
) -> Vec<&'a Evidence> {
    latest_evidence_by_identity(facts, evidence, |evidence| match evidence.producer {
        EvidenceProducer::Gate { identity } => format!("gate:{identity:?}"),
        EvidenceProducer::Reviewer { .. } => reviewer_evidence_identity(facts, evidence, criterion),
    })
}

fn reviewer_evidence_identity(
    facts: &ClaimFacts,
    evidence: &Evidence,
    criterion: Option<&crate::spec::AcceptanceCriterion>,
) -> String {
    if !matches!(facts.workflow.kind, WorkflowKind::CrossValidation) {
        return "reviewer".into();
    }
    let independence = match (&facts.workflow.kind, &facts.workflow.params) {
        (WorkflowKind::CrossValidation, KindParams::CrossValidation { independence, .. }) => {
            *independence
        }
        _ => criterion
            .and_then(|criterion| match criterion.verification {
                VerificationKind::Review { independence } => Some(independence),
                VerificationKind::MachineGate { .. } | VerificationKind::GitSnapshot { .. } => None,
            })
            .unwrap_or(IndependenceRequirement::None),
    };
    match independence {
        IndependenceRequirement::None => format!("job:{:?}", evidence.origin),
        IndependenceRequirement::DifferentAgentModel => {
            format!("model:{:?}", evidence.provenance.agent_model)
        }
        IndependenceRequirement::DifferentHarness => {
            format!("harness:{}", evidence.provenance.agent_model.harness)
        }
    }
}

fn latest_reviewer_evidence_by_identity<'a>(
    facts: &ClaimFacts,
    evidence: &[&'a Evidence],
    criterion: Option<&crate::spec::AcceptanceCriterion>,
) -> Vec<&'a Evidence> {
    latest_evidence_by_identity(facts, evidence, |item| {
        reviewer_evidence_identity(facts, item, criterion)
    })
}

fn reviewer_evidence_for_criterion<'a>(
    criterion: &crate::spec::AcceptanceCriterion,
    surfaces: &CriterionSurfaces<'a>,
    evidence: impl Iterator<Item = &'a Evidence>,
) -> Vec<&'a Evidence> {
    let VerificationKind::Review { independence } = &criterion.verification else {
        return Vec::new();
    };
    evidence
        .filter(|evidence| {
            if !matches!(evidence.producer, EvidenceProducer::Reviewer { .. }) {
                return false;
            }
            let subject = surfaces.applicability_subject(evidence);
            // 已篩成 reviewer，適用性不讀取 gate 的 pin。
            evidence_applicability(evidence, subject, &surfaces.current, &[])
                == Applicability::Applicable
                && review_is_independent(surfaces.facts, subject, evidence, *independence)
        })
        .collect()
}

/// 讀取 `BlockedResolved` 中的 gate 變更核准（比照 `sizing_needs_answer`）。
/// 綁定以 plan 中該 gate 目前的 pin identity 重新計算，pin 改變即不相符。
fn gate_change_approved(
    facts: &ClaimFacts,
    candidate: &CandidateId,
    gate: &crate::ids::GateId,
) -> bool {
    let Some(pin) = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.gate_pins.iter().find(|pin| &pin.gate == gate))
    else {
        return false;
    };
    let expected = crate::gate::gate_change_resolution(
        &facts.claim.id,
        facts.spec.version,
        candidate,
        gate,
        &pin.identity(),
    );
    facts.decisions.iter().any(|decision| {
        decision.claim.as_ref() == Some(&facts.claim.id)
            && matches!(&decision.kind, DecisionKind::BlockedResolved { reason_resolved } if *reason_resolved == expected)
    })
}

/// 驗收／詢問所綁定的 source candidate（ship candidate 取其 source）。
fn subject_source_candidate(facts: &ClaimFacts, subject: &EvidenceSubject) -> Option<CandidateId> {
    match subject {
        EvidenceSubject::Candidate(candidate) => Some(candidate.clone()),
        EvidenceSubject::ShipCandidate(ship) => facts
            .ship_candidates
            .iter()
            .find(|candidate| &candidate.id == ship)
            .map(|candidate| candidate.source.clone()),
        EvidenceSubject::Spec(_)
        | EvidenceSubject::CandidatePair { .. }
        | EvidenceSubject::Plan { .. } => None,
    }
}

#[cfg(test)]
fn gate_implementation_diagnostic(
    facts: &ClaimFacts,
    subject: &EvidenceSubject,
    evidence: &Evidence,
) -> Option<Diagnostic> {
    gate_implementation_diagnostic_for(facts, subject, evidence, subject)
}

fn gate_implementation_diagnostic_for(
    facts: &ClaimFacts,
    subject: &EvidenceSubject,
    evidence: &Evidence,
    approval_subject: &EvidenceSubject,
) -> Option<Diagnostic> {
    gate_implementation_diagnostic_with(
        facts,
        subject,
        evidence,
        approval_subject,
        |identity| facts.gates.iter().find(|gate| gate.identity() == identity),
        |id| {
            facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == id)
        },
    )
}

/// 自我修改檢查看證據原 subject。gate 變更核准則只查目前驗收 subject 的 source candidate，
/// 因此 lineage 祖先的核准不會放行子 candidate，子 candidate 的核准也能解除子的問題。
fn gate_implementation_diagnostic_with<'a>(
    facts: &ClaimFacts,
    subject: &EvidenceSubject,
    evidence: &Evidence,
    approval_subject: &EvidenceSubject,
    gate_by_identity: impl FnOnce(GateIdentity) -> Option<&'a Gate>,
    candidate_by_id: impl FnOnce(&CandidateId) -> Option<&'a Candidate>,
) -> Option<Diagnostic> {
    let EvidenceProducer::Gate { identity } = evidence.producer else {
        return None;
    };
    let gate = gate_by_identity(identity)?;
    let candidate_id = subject_source_candidate(facts, subject)?;
    let candidate = candidate_by_id(&candidate_id)?;
    let mut touched = facts.candidate_touched_paths.get(&candidate_id);
    if let (CandidateIdentity::Git { work_diff, .. }, Some(paths)) = (&candidate.identity, touched)
    {
        static EMPTY_DIFF: std::sync::OnceLock<WorkDiffId> = std::sync::OnceLock::new();
        if paths.is_empty()
            && work_diff
                != EMPTY_DIFF.get_or_init(|| WorkDiffId::from(Digest::of("empty").to_string()))
        {
            touched = None;
        }
    }
    let path = gate_self_modification(gate, touched).err()?;
    // 已有綁定相符的 gate 變更核准時，這條自我修改不再成為診斷（證據判為有效、不再詢問）；
    // 核准綁定 claim、spec 版本、candidate、gate 與 pin identity，任一不同即不適用。
    let approval_candidate =
        subject_source_candidate(facts, approval_subject).unwrap_or_else(|| candidate_id.clone());
    if gate_change_approved(facts, &approval_candidate, &gate.id) {
        return None;
    }
    Some(Diagnostic::GateImplementationTouched {
        gate: gate.id.clone(),
        candidate: candidate_id,
        path,
    })
}

fn find_producers_with_trace(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    definitions: &DefinitionStatus,
    evaluations: &[AcceptanceCriterionEvaluation],
    git: &dyn GitHistoryPort,
    judgment: &dyn JudgmentPort,
) -> ProducerTrace {
    let mut trace = if let Some(producers) = plan_review::producers(facts, reconciled) {
        (producers, None, None, Vec::new(), Vec::new())
    } else {
        find_producers_inner(facts, reconciled, definitions, evaluations, git, judgment)
    };
    if let Some((stage, question)) = builder_blocker_question(facts, reconciled, evaluations) {
        let mut asked = false;
        trace.0.retain(|producer| {
            if matches!(producer, Producer::Stage { stage: id, .. } if id == stage) {
                asked = true;
                return false;
            }
            true
        });
        if asked {
            trace.0.push(Producer::Ask(question));
        }
    }
    let mut pending_kinds = facts
        .git_operations
        .iter()
        .filter(|operation| {
            reconciled
                .pending_git_ops
                .binary_search(&operation.id)
                .is_ok()
        })
        .map(|operation| operation.kind)
        .collect::<BTreeSet<_>>();
    if matches!(
        reconciled.merge_reconciliation,
        Some(MergeReconciliation::Pending)
    ) {
        if let Some(operation) = merge_operation_for(facts) {
            pending_kinds.insert(operation.kind);
        }
    }
    let mut waited = BTreeSet::new();
    trace.0.retain(|producer| match producer {
        Producer::Git(intent) => !pending_kinds.contains(&intent_kind(intent)),
        Producer::WaitGit(operation) => waited.insert(operation.clone()),
        _ => true,
    });
    trace
}

pub(crate) fn candidate_stage_lookup<'a>(
    jobs: &'a [Job],
    candidates: impl Iterator<Item = &'a Candidate> + Clone + 'a,
) -> impl FnMut(&StageId) -> bool + 'a {
    let origins = candidates.filter_map(|candidate| match &candidate.lineage.origin {
        CandidateOrigin::JobOutput(origin) => Some(origin),
        _ => None,
    });
    let mut has_output = id_lookup(origins, jobs.len());
    // 同一個 job 與 attempt 可以屬於多個 stage。逐一核對該 stage 的所有 job。
    move |stage| {
        jobs.iter()
            .any(|job| &job.stage == stage && has_output(&job.r#ref))
    }
}

fn has_selector_review(
    facts: &ClaimFacts,
    stage: &StageId,
    candidates: &[&Candidate],
    mapped: &BTreeSet<AcceptanceCriterionId>,
) -> bool {
    let Some((first, rest)) = candidates.split_first() else {
        return false;
    };
    let mut from_selector = id_lookup(
        facts
            .jobs
            .iter()
            .filter(|job| &job.stage == stage)
            .map(|job| &job.r#ref),
        facts.evidence.len(),
    );
    let mut by_id = None;
    let mut first_surfaces = None;
    let mut spec = None;
    facts.evidence.iter().any(|item| {
        let (EvidenceSubject::Candidate(id), EvidenceProducer::Reviewer { .. }) =
            (&item.subject, &item.producer)
        else {
            return false;
        };
        if !item.accepted {
            return false;
        }
        let mut applies = |candidate: &Candidate, current: &mut Option<SubjectSurfaces>| {
            if !mapped.is_subset(&item.criteria) || !from_selector(&item.origin) {
                return false;
            }
            let current = current.get_or_insert_with(|| {
                let digest = spec.get_or_insert_with(|| {
                    facts
                        .latest_spec
                        .as_ref()
                        .unwrap_or(&facts.spec)
                        .content_digest()
                });
                SubjectSurfaces::new(candidate.surfaces(*digest).surfaces, facts.observed_seq)
            });
            evidence_applicability(item, &item.subject, current, &[]) == Applicability::Applicable
        };
        // 首筆命中不建索引。同一筆 candidate 的多次審查共用 surfaces，同 ID 的不同列分開核對。
        if &first.id == id && applies(first, &mut first_surfaces) {
            return true;
        }
        if rest.is_empty() {
            return false;
        }
        let sorted = by_id.get_or_insert_with(|| {
            let mut sorted = rest.iter().map(|&c| (c, None)).collect::<Vec<_>>();
            sorted.sort_unstable_by_key(|(candidate, _)| &candidate.id);
            sorted
        });
        let start = sorted.partition_point(|(candidate, _)| &candidate.id < id);
        sorted[start..]
            .iter_mut()
            .take_while(|(candidate, _)| &candidate.id == id)
            .any(|(candidate, current)| applies(candidate, current))
    })
}

fn workflow_producers(facts: &ClaimFacts, plan: &Plan) -> Option<(Vec<Producer>, Vec<Diagnostic>)> {
    match (&facts.workflow.kind, &facts.workflow.params) {
        (
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators,
                selection,
            },
        ) => {
            let candidates =
                candidates_current_for_facts(facts, &agent_model_contract_violation_jobs(facts));
            let mut complete = candidate_stage_lookup(&facts.jobs, candidates.iter().copied());
            let missing = facts
                .workflow
                .producers
                .iter()
                .filter(|role| role.output == crate::workflow::ProducerOutput::Candidate)
                .flat_map(|role| crate::plan::producer_stage_ids(&facts.workflow, &role.name))
                .filter_map(|id| plan.stages.iter().find(|stage| stage.id == id))
                .find(|stage| !complete(&stage.id));
            if let Some(stage) = missing {
                return Some((
                    vec![Producer::Stage {
                        stage: stage.id.clone(),
                        input: stage.inputs.first().cloned().unwrap_or(StageInput::Spec),
                        reason: stage_reason_for_facts(
                            facts,
                            &reconcile_from_facts(facts),
                            &stage.id,
                        ),
                    }],
                    Vec::new(),
                ));
            }
            if candidates.len() < usize::from(*generators) {
                if let Some(stage) = builder_stage(plan) {
                    return Some((
                        vec![Producer::Stage {
                            stage: stage.id.clone(),
                            input: preferred_stage_input(stage),
                            reason: stage_reason_for_facts(
                                facts,
                                &reconcile_from_facts(facts),
                                &stage.id,
                            ),
                        }],
                        Vec::new(),
                    ));
                }
            }

            let mut in_spec = id_lookup(
                facts
                    .spec
                    .acceptance_criteria
                    .iter()
                    .map(|criterion| &criterion.id),
                selection.criteria.len(),
            );
            let mut mapped = BTreeSet::new();
            let mut diagnostics = Vec::new();
            for criterion in &selection.criteria {
                if in_spec(criterion) {
                    mapped.insert(criterion.clone());
                } else {
                    diagnostics.push(Diagnostic::SelectionCriterionUnmapped {
                        criterion: criterion.clone(),
                    });
                }
            }
            if selected_current_candidate(facts, &candidates).is_some() {
                return Some((Vec::new(), diagnostics));
            }
            let selector_stage = plan
                .stages
                .iter()
                .find(|stage| stage.id.0 == selection.selector);
            let selector_evidence_exists = selector_stage
                .is_some_and(|stage| has_selector_review(facts, &stage.id, &candidates, &mapped));
            if let Some(stage) = selector_stage.filter(|_| !selector_evidence_exists) {
                return Some((
                    vec![Producer::Stage {
                        stage: stage.id.clone(),
                        input: StageInput::Spec,
                        reason: stage_reason_for_facts(
                            facts,
                            &reconcile_from_facts(facts),
                            &stage.id,
                        ),
                    }],
                    diagnostics,
                ));
            }
            Some((
                vec![Producer::Ask(Question::SelectCandidate {
                    considered: candidates
                        .iter()
                        .map(|candidate| candidate.id.clone())
                        .collect(),
                })],
                diagnostics,
            ))
        }
        (WorkflowKind::CompareTournament, KindParams::CompareTournament { comparisons }) => {
            let candidates =
                candidates_current_for_facts(facts, &agent_model_contract_violation_jobs(facts));
            if candidates.len() < 2 {
                let stage = facts
                    .workflow
                    .producers
                    .iter()
                    .find(|role| role.output == crate::workflow::ProducerOutput::Candidate)
                    .and_then(|role| plan.stages.iter().find(|stage| stage.id.0 == role.name))
                    .or_else(|| builder_stage(plan));
                if let Some(stage) = stage {
                    return Some((
                        vec![Producer::Stage {
                            stage: stage.id.clone(),
                            input: stage.inputs.first().cloned().unwrap_or(StageInput::Spec),
                            reason: stage_reason_for_facts(
                                facts,
                                &reconcile_from_facts(facts),
                                &stage.id,
                            ),
                        }],
                        Vec::new(),
                    ));
                }
                return Some((
                    vec![Producer::Ask(Question::ResolveBlocked(
                        BlockedReason::DefinitionUnresolved(vec![DefinitionProblem::PlanInvalid]),
                    ))],
                    Vec::new(),
                ));
            }
            // 選定之後的 candidate 是修復版，不再加入比較。
            if selected_current_candidate(facts, &candidates).is_some() {
                return Some((Vec::new(), Vec::new()));
            }
            let (_, missing, winners) = comparison_schedule_state(facts, &candidates, *comparisons);
            if missing.is_some() {
                if let Some(stage) = comparison_stage(plan) {
                    return Some((
                        vec![Producer::Stage {
                            stage: stage.id.clone(),
                            input: StageInput::Spec,
                            reason: stage_reason_for_facts(
                                facts,
                                &reconcile_from_facts(facts),
                                &stage.id,
                            ),
                        }],
                        Vec::new(),
                    ));
                }
                return Some((
                    vec![Producer::Ask(Question::ResolveBlocked(
                        BlockedReason::DefinitionUnresolved(vec![DefinitionProblem::PlanInvalid]),
                    ))],
                    Vec::new(),
                ));
            }
            Some((
                vec![Producer::Ask(Question::SelectCandidate {
                    considered: winners,
                })],
                Vec::new(),
            ))
        }
        _ => None,
    }
}

fn candidate_selections(
    facts: &ClaimFacts,
) -> impl DoubleEndedIterator<Item = (Seq, &CandidateId)> {
    facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter_map(|decision| match &decision.kind {
            DecisionKind::CandidateSelected {
                selected,
                spec_version,
                ..
            } if *spec_version == facts.spec.version => Some((decision.seq, selected)),
            _ => None,
        })
}

fn selected_current_candidate(
    facts: &ClaimFacts,
    candidates: &[&Candidate],
) -> Option<CandidateId> {
    let (_, selected) = candidate_selections(facts).max_by_key(|(seq, _)| *seq)?;
    candidates
        .iter()
        .any(|candidate| &candidate.id == selected)
        .then(|| selected.clone())
}

#[allow(clippy::type_complexity)]
pub(crate) fn comparison_schedule_state(
    facts: &ClaimFacts,
    candidates: &[&Candidate],
    schedule: ComparisonSchedule,
) -> (
    usize,
    Option<(CandidateId, CandidateId)>,
    BTreeSet<CandidateId>,
) {
    let mut ids: Vec<_> = candidates.iter().map(|candidate| &candidate.id).collect();
    ids.sort_unstable();
    // 進度只需完成數。循環賽仍須計入第一個缺漏之後的比較，淘汰賽則在缺漏處停止。
    let mut done = 0;
    let mut by_pair = comparison_evidence(facts);
    if by_pair.is_empty() && ids.len() >= 2 {
        return (0, Some((ids[0].clone(), ids[1].clone())), BTreeSet::new());
    }
    let preferred_winner = preferred_winners(facts);
    match schedule {
        ComparisonSchedule::RoundRobin => {
            let mut wins = BTreeMap::<&CandidateId, usize>::new();
            // 只核對有審查紀錄的配對。相同 id 出現在多個位置時仍依位置計數。
            let mut counts = BTreeMap::<_, usize>::new();
            for &id in &ids {
                *counts.entry(id).or_default() += 1;
            }
            by_pair.retain(|&(left, right), entries| {
                let (Some(&n), Some(&m)) = (counts.get(left), counts.get(right)) else {
                    return false;
                };
                let copies = if left == right {
                    schedule.required_comparisons(n)
                } else {
                    n * m
                };
                if copies == 0 {
                    return false;
                }
                let Some(winner) = preferred_winner(left, right, entries) else {
                    return false;
                };
                done += copies;
                *wins.entry(winner).or_default() += copies;
                true
            });
            if done != schedule.required_comparisons(ids.len()) {
                // 只需找到第一個缺漏，無須列出後面所有尚未比較的配對。
                let missing = ids.iter().enumerate().find_map(|(i, &left)| {
                    ids[i + 1..]
                        .iter()
                        .find(|&&right| !by_pair.contains_key(&(left, right)))
                        .map(|&right| (left.clone(), right.clone()))
                });
                return (done, missing, BTreeSet::new());
            }
            let max = wins.values().copied().max().unwrap_or_default();
            let winners = wins
                .into_iter()
                .filter(|(_, count)| *count == max)
                .map(|(candidate, _)| candidate.clone())
                .collect();
            (done, None, winners)
        }
        ComparisonSchedule::SingleElimination => {
            let mut round = ids;
            while round.len() > 1 {
                let mut next = Vec::with_capacity(round.len().div_ceil(2));
                let mut chunks = round.chunks_exact(2);
                for pair in &mut chunks {
                    // 每組的勝者必為左右之一，故勝者和輪空的最後一位仍依 id 排序。
                    let Some(winner) = by_pair
                        .get_mut(&(pair[0], pair[1]))
                        .and_then(|entries| preferred_winner(pair[0], pair[1], entries))
                    else {
                        return (
                            done,
                            Some((pair[0].clone(), pair[1].clone())),
                            BTreeSet::new(),
                        );
                    };
                    done += 1;
                    next.push(winner);
                }
                next.extend_from_slice(chunks.remainder());
                round = next;
            }
            (done, None, round.into_iter().cloned().collect())
        }
    }
}

fn comparison_evidence(
    facts: &ClaimFacts,
) -> BTreeMap<(&CandidateId, &CandidateId), Vec<&Evidence>> {
    let mut by_pair = BTreeMap::new();
    for item in &facts.evidence {
        if let (
            EvidenceSubject::CandidatePair { left, right },
            EvidenceProducer::Reviewer { .. },
            EvidenceVerdict::Preferred { winner },
        ) = (&item.subject, &item.producer, &item.verdict)
        {
            if item.accepted && left <= right && (winner == left || winner == right) {
                by_pair
                    .entry((left, right))
                    .or_insert_with(|| Vec::with_capacity(1))
                    .push(item);
            }
        }
    }
    by_pair
}

fn preferred_winners<'a>(
    facts: &'a ClaimFacts,
) -> impl Fn(&CandidateId, &CandidateId, &mut Vec<&'a Evidence>) -> Option<&'a CandidateId> {
    let by_id = candidates_by_id(&facts.candidates);
    let spec = facts
        .latest_spec
        .as_ref()
        .unwrap_or(&facts.spec)
        .content_digest();
    move |left, right, entries| {
        let surfaces = candidate_pair_surfaces(
            by_id.get(left)?,
            by_id.get(right)?,
            spec,
            facts.observed_seq,
        );
        // 序號是否齊全只由這組配對的可用 evidence 決定，相同排序鍵仍取最後一筆。
        entries.retain(|item| {
            evidence_applicability(item, &item.subject, &surfaces, &[]) == Applicability::Applicable
        });
        let latest = match entries.as_slice() {
            [] => return None,
            [item] => *item,
            _ => {
                let order = evidence_order(facts, entries);
                entries.iter().copied().max_by_key(|item| order(item))?
            }
        };
        match &latest.verdict {
            EvidenceVerdict::Preferred { winner } => Some(winner),
            EvidenceVerdict::Pass | EvidenceVerdict::Fail { .. } => None,
        }
    }
}

fn candidate_pair_surfaces(
    left: &Candidate,
    right: &Candidate,
    spec: Digest,
    observed_seq: Seq,
) -> SubjectSurfaces {
    let mut surfaces = BTreeMap::from([(Surface::Spec, spec)]);
    if let (
        CandidateIdentity::Git {
            work_diff: left_diff,
            ..
        },
        CandidateIdentity::Git {
            work_diff: right_diff,
            ..
        },
    ) = (&left.identity, &right.identity)
    {
        surfaces.insert(Surface::WorkDiff, Digest::of(&(left_diff, right_diff)));
    }
    SubjectSurfaces::new(surfaces, observed_seq)
}

fn failed_resync_requires_p4(
    facts: &ClaimFacts,
    source: &CandidateId,
    source_commit: &CommitId,
    target: &TargetTip,
) -> bool {
    facts.git_operations.iter().any(|operation| {
        if operation.claim != facts.claim.id
            || operation.kind != GitOperationKind::Resync
            || operation.expected_source.as_ref() != Some(source_commit)
            || operation.expected_target.as_ref() != Some(target)
        {
            return false;
        }
        match operation.result.as_ref() {
            Some(GitOperationResult::Failed { failure, .. }) => match failure {
                GitOperationFailure::Conflict => true,
                GitOperationFailure::ProviderRejected { code, .. } => code == "resync-diff-drift",
                GitOperationFailure::ExpectedTargetMismatch { .. }
                | GitOperationFailure::ExpectedSourceMissing
                | GitOperationFailure::NotAuthorized => false,
            },
            None | Some(GitOperationResult::Succeeded { .. }) => false,
        }
    }) && facts.candidates.iter().any(|candidate| {
        candidate.id == *source && matches!(candidate.identity, CandidateIdentity::Git { .. })
    })
}

fn resync_required(
    facts: &ClaimFacts,
    current_source: &CandidateId,
    tip: &TargetTip,
    source_commit: &CommitId,
    preview: &MergePreview,
    evaluations: &[AcceptanceCriterionEvaluation],
) -> Option<GitOperationIntent> {
    if !preview.conflicts.is_empty() {
        return None;
    }
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == current_source)?;
    let CandidateIdentity::Git { tree, base, .. } = &candidate.identity else {
        return None;
    };
    if base == &tip.commit {
        return None;
    }
    if let CandidateOrigin::ConflictResolution { ship_candidate, .. } = &candidate.lineage.origin {
        if facts.ship_candidates.iter().any(|ship| {
            &ship.id == ship_candidate
                && ship.claim == facts.claim.id
                && &ship.expected_target == tip
                && ship.conflict.is_some()
                && preview.result_tree == *tree
        }) {
            return None;
        }
    }
    // §6.5 (d)／§13.8 wp5-dev-08：授權不含 Resync 是「不產生 Resync」的前置條件，不是 Blocked——
    // 走 M1 既有路徑（ship candidate 在新 tip 重建、integration 重跑、review 依 surface 沿用）。
    if !facts
        .authorization
        .allowed_git_operations
        .contains(&crate::git_operation::GitOperationKind::Resync)
    {
        return None;
    }
    let plan = facts.plan.as_ref()?;
    let criterion_requires_resync = evaluations.iter().any(|evaluation| {
        let Some(criterion) = facts
            .spec
            .acceptance_criteria
            .iter()
            .find(|criterion| criterion.id == evaluation.id)
        else {
            return false;
        };
        let mapped_gate_rechecks_on_base = plan
            .acceptance_mapping
            .get(&criterion.id)
            .and_then(|mapping| match mapping {
                AcceptanceProducer::Stage(stage_id) => {
                    plan.stages.iter().find(|stage| &stage.id == stage_id)
                }
                AcceptanceProducer::ChildClaim(_) | AcceptanceProducer::GitSnapshot(_) => None,
            })
            .is_some_and(|stage| {
                stage.inputs.contains(&StageInput::CurrentCandidate)
                    && stage.outputs.iter().any(|output| {
                        let StageOutput::Evidence { gate } = output else {
                            return false;
                        };
                        pinned_gate(facts, gate)
                            .is_some_and(|gate| gate.evidence_surfaces.contains(&Surface::Base))
                    })
            });
        let repair_uses_current_candidate =
            matches!(evaluation.verdict, CriterionVerdict::Failed { .. })
                && builder_stage(plan)
                    .is_some_and(|stage| stage.inputs.contains(&StageInput::CurrentCandidate));
        mapped_gate_rechecks_on_base || repair_uses_current_candidate
    });
    criterion_requires_resync.then(|| GitOperationIntent::Resync {
        source: current_source.clone(),
        source_commit: source_commit.clone(),
        new_base: tip.clone(),
    })
}

fn gate_change_needs_approval<'a>(
    facts: &'a ClaimFacts,
    reconciled: &Reconciled,
    criterion: &crate::spec::AcceptanceCriterion,
    integration: bool,
    surfaces: &mut Option<CriterionSurfaces<'a>>,
    pins: &mut Option<BTreeMap<&'a crate::ids::GateId, GateIdentity>>,
    accepted: &[&Evidence],
) -> Option<(crate::ids::GateId, CandidateId)> {
    let VerificationKind::MachineGate { gate } = &criterion.verification else {
        return None;
    };
    let subject = if integration {
        EvidenceSubject::ShipCandidate(reconciled.active_ship.as_ref()?.id.clone())
    } else {
        EvidenceSubject::Candidate(reconciled.current_source.as_ref()?.clone())
    };
    let candidate = subject_source_candidate(facts, &subject)?;
    let plan = facts.plan.as_ref()?;
    // 核准沿用同名的第一個 pin，與驗收比對所有 pin 的規則不同。
    let pins = pins.get_or_insert_with(|| {
        let mut by_gate = BTreeMap::new();
        for pin in &plan.gate_pins {
            by_gate.entry(&pin.gate).or_insert_with(|| pin.identity());
        }
        by_gate
    });
    let &identity = pins.get(gate)?;
    let touched = accepted.iter().copied().any(|evidence| {
        if evidence.producer != (EvidenceProducer::Gate { identity }) {
            return false;
        }
        let surfaces =
            surfaces.get_or_insert_with(|| CriterionSurfaces::new(facts, reconciled, &subject));
        evidence_applicability(
            evidence,
            surfaces.applicability_subject(evidence),
            &surfaces.current,
            &[identity],
        ) == Applicability::Applicable
            && gate_implementation_diagnostic_for(facts, &evidence.subject, evidence, &subject)
                .is_some()
    });
    touched.then(|| (gate.clone(), candidate))
}

fn find_producers_inner(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    definitions: &DefinitionStatus,
    evaluations: &[AcceptanceCriterionEvaluation],
    git: &dyn GitHistoryPort,
    judgment: &dyn JudgmentPort,
) -> ProducerTrace {
    let mut producers = Vec::new();
    let mut queue_event = None;
    let mut derived_approval = None;
    let mut judgments = Vec::new();
    let mut diagnostics = Vec::new();
    producers.extend(
        reconciled
            .pending_git_ops
            .iter()
            .cloned()
            .map(Producer::WaitGit),
    );
    if let Some(reconciliation) = &reconciled.merge_reconciliation {
        let operation = merge_operation_for(facts);
        match reconciliation {
            MergeReconciliation::Pending => {
                if let Some(operation) = operation {
                    if reconciled
                        .pending_git_ops
                        .binary_search(&operation.id)
                        .is_err()
                    {
                        producers.push(Producer::WaitGit(operation.id.clone()));
                    }
                }
            }
            MergeReconciliation::TreeMismatch { .. }
            | MergeReconciliation::StrategyMismatch { .. } => {
                producers.push(Producer::Ask(Question::ResolveBlocked(
                    BlockedReason::MergeResultMismatch(reconciliation.clone()),
                )));
                return (
                    producers,
                    queue_event,
                    derived_approval,
                    judgments,
                    diagnostics,
                );
            }
            MergeReconciliation::NotInHistory => {
                // Eligibility and queue-head checks below still apply before rebuilding.
            }
            MergeReconciliation::Done { .. }
            | MergeReconciliation::ReceiptMissingRecovered { .. } => {
                if let (Some(operation), Some(ship), Some(commit)) = (
                    operation,
                    operation.and_then(|op| {
                        op.ship_candidate
                            .as_ref()
                            .and_then(|id| facts.ship_candidates.iter().find(|ship| &ship.id == id))
                    }),
                    reconciliation_commit(reconciliation),
                ) {
                    if !criteria_all_satisfied(facts, evaluations) {
                        return (
                            producers,
                            queue_event,
                            derived_approval,
                            judgments,
                            diagnostics,
                        );
                    }
                    let source_commit = operation.expected_source.clone().or_else(|| {
                        source_identity(facts, &ship.source)
                            .and_then(|identity| git.commit_of_candidate(identity))
                    });
                    if let Some(source_commit) = source_commit {
                        let mut eligibility_facts = Cow::Borrowed(facts);
                        if !facts.merge_queue.is_head
                            || facts.merge_queue.current_tip != ship.expected_target.commit
                        {
                            let queue = &mut eligibility_facts.to_mut().merge_queue;
                            queue.current_tip = ship.expected_target.commit.clone();
                            queue.is_head = true;
                        }
                        if matches!(
                            ship_eligibility(
                                &eligibility_facts,
                                ship,
                                source_commit.clone(),
                                evaluations,
                            ),
                            ShipEligibility::Eligible(binding)
                                if binding.strategy() == ship.strategy
                                    && matches!(binding.expected_result(), ExpectedResult::ResultTree(tree) if tree == &ship.result_tree)
                        ) {
                            let closing = successful_closing_operations(facts, &ship.source);
                            let missing = facts.plan.as_ref().and_then(|plan| {
                                plan.required_closing_operations
                                    .iter()
                                    .find(|kind| !closing.iter().any(|op| op.kind == **kind))
                                    .copied()
                            });
                            if let Some(kind) = missing {
                                if let Some(intent) =
                                    closing_intent(kind, &ship.source, Some(&source_commit))
                                {
                                    producers.push(Producer::Git(intent));
                                } else {
                                    producers.push(Producer::Ask(
                                        Question::RejectOrAdjustAuthorization(kind),
                                    ));
                                }
                            } else {
                                producers.push(Producer::Close(DoneRecord {
                                    ship_candidate: ship.id.clone(),
                                    merge_operation: operation.id.clone(),
                                    merge_commit: commit,
                                    closing_operations: closing
                                        .iter()
                                        .map(|op| op.id.clone())
                                        .collect(),
                                }));
                            }
                        }
                    }
                }
                return (
                    producers,
                    queue_event,
                    derived_approval,
                    judgments,
                    diagnostics,
                );
            }
        }
    }

    if !definitions.ok {
        if definitions.problems.iter().any(|problem| {
            // §13.8 wp5-dev-11：§6.2「七個新錯誤都歸 PlanInvalid → 派 planner」（m1-spec §13.4）。
            matches!(
                problem,
                DefinitionProblem::PlanMissing
                    | DefinitionProblem::PlanInvalid
                    | DefinitionProblem::PlanStale
                    | DefinitionProblem::SpecStale
            )
        }) {
            let stage = planner_stage(facts);
            producers.push(Producer::Stage {
                stage: stage.id,
                input: StageInput::Spec,
                reason: ProduceReason::Initial,
            });
        } else {
            producers.push(Producer::Ask(Question::ResolveBlocked(
                BlockedReason::DefinitionUnresolved(definitions.problems.clone()),
            )));
        }
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }
    let Some(plan) = facts.plan.as_ref() else {
        producers.push(Producer::Stage {
            stage: planner_stage(facts).id,
            input: StageInput::Spec,
            reason: ProduceReason::Initial,
        });
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    };

    // 同一 stage 的多個違規結果共用最後一次失敗。仍依原始順序處理每一筆，
    // 同一 job 有多筆結果時也不得合併重試。
    let mut jobs = None;
    let mut failures = BTreeMap::new();
    for (job_ref, mismatches) in &reconciled.history_only {
        if !mismatches.contains(&BindingMismatch::AgentModel)
            && !mismatches.contains(&BindingMismatch::BuildId)
        {
            continue;
        }
        let find_job = jobs
            .get_or_insert_with(|| jobs_by_reference(&facts.jobs, reconciled.history_only.len()));
        let Some(job) = find_job(job_ref) else {
            continue;
        };
        let latest = failures
            .entry(&job.stage)
            .or_insert_with(|| latest_stage_failure(facts, &job.stage));
        if !matches!(latest.as_ref(), Some((FailureClass::ContractViolation, failed)) if failed == job_ref)
        {
            continue;
        }
        if let Some(stage) = plan.stages.iter().find(|stage| stage.id == job.stage) {
            producers.push(Producer::Stage {
                stage: stage.id.clone(),
                input: preferred_stage_input(stage),
                reason: ProduceReason::SemanticRepair {
                    failed_attempt: job_ref.clone(),
                },
            });
        }
    }
    if producers.iter().any(|producer| {
        matches!(
            producer,
            Producer::Stage {
                reason: ProduceReason::SemanticRepair { .. },
                ..
            }
        )
    }) {
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }

    if let Some((workflow_producers, workflow_diagnostics)) = workflow_producers(facts, plan) {
        let has_workflow_producers = !workflow_producers.is_empty();
        producers.extend(workflow_producers);
        diagnostics.extend(workflow_diagnostics);
        if has_workflow_producers {
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
    }

    // r7c (m5-owner-64): a spawned child whose parent did not declare its output has no legal
    // close path. For a declared output, hold a ready child before Resync so a parent merge that
    // advances the target cannot detach the child's accepted output from the parent's lineage.
    if let Some(spawn) = facts.spawn_record.as_ref() {
        match facts.parent_declares_child_output {
            Some(false) => {
                producers.push(Producer::Ask(Question::ResolveBlocked(
                    BlockedReason::NoLegalPath {
                        diagnostics: vec![Diagnostic::ResourcePolicy(
                            "父 plan 未宣告本子 claim 的 ChildOutput".into(),
                        )],
                    },
                )));
                return (
                    producers,
                    queue_event,
                    derived_approval,
                    judgments,
                    diagnostics,
                );
            }
            Some(true) => {
                let was_queued = facts.merge_queue.position.is_some();
                // 此處檢查離開佇列後的 child。其餘輸入仍使用本次推導的資料。
                if crate::child_claim::child_output_at_queue_position(facts, None).is_some() {
                    if was_queued {
                        queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
                    }
                    producers.push(Producer::WaitParentIntegration(spawn.parent.clone()));
                    return (
                        producers,
                        queue_event,
                        derived_approval,
                        judgments,
                        diagnostics,
                    );
                }
            }
            None => {}
        }
    }

    if let Some(source_id) = reconciled.current_source.as_ref() {
        let source = facts
            .candidates
            .iter()
            .find(|candidate| &candidate.id == source_id);
        if let Some(Candidate {
            identity: CandidateIdentity::Git { base, .. },
            ..
        }) = source
        {
            let tip = TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: reconciled.current_tip.clone(),
            };
            if base != &tip.commit {
                if let Some(source_commit) =
                    source.and_then(|candidate| git.commit_of_candidate(&candidate.identity))
                {
                    if !failed_resync_requires_p4(facts, source_id, &source_commit, &tip) {
                        let preview = git.merge_preview(&tip, &source_commit, plan.merge_strategy);
                        if let Some(intent) = resync_required(
                            facts,
                            source_id,
                            &tip,
                            &source_commit,
                            &preview,
                            evaluations,
                        ) {
                            producers.push(Producer::Git(intent));
                            return (
                                producers,
                                queue_event,
                                derived_approval,
                                judgments,
                                diagnostics,
                            );
                        }
                    }
                }
            }
        }
    }

    // 子 claim 的成果要先全部整合，才有東西可以審查與跑 gate。
    let verified = match unintegrated_children(facts, reconciled, plan) {
        None => None,
        Some(names) if names.is_empty() => {
            let verified = with_children_verified_by_gate(facts, plan);
            // 還沒驗收的標準若找不到 gate stage，不能當成已驗收，也不能重新整合。
            let unverifiable = evaluations.iter().any(|evaluation| {
                !matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })
                    && matches!(
                        verified.acceptance_mapping.get(&evaluation.id),
                        Some(AcceptanceProducer::ChildClaim(_))
                    )
            });
            if unverifiable {
                producers.push(Producer::Ask(Question::ResolveBlocked(
                    BlockedReason::DefinitionUnresolved(vec![DefinitionProblem::PlanInvalid]),
                )));
                return (
                    producers,
                    queue_event,
                    derived_approval,
                    judgments,
                    diagnostics,
                );
            }
            Some(verified)
        }
        Some(names) => {
            if facts.merge_queue.position.is_some() {
                queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
            }
            for name in names {
                for producer in m5_child_claim_producers_hook(facts, reconciled, plan, name) {
                    if !producers.contains(&producer) {
                        producers.push(producer);
                    }
                }
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
    };
    let plan = verified.as_ref().unwrap_or(plan);

    let mut ship_front_missing = false;
    let mut integration_missing = false;
    let mut integration_failed = false;
    let mut no_candidate_builder_produced = false;
    let mut candidate_surfaces = None;
    let mut ship_surfaces = None;
    let mut pins = None;
    let mut accepted = None;
    for evaluation in evaluations {
        if matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. }) {
            continue;
        }
        let by_id = accepted.get_or_insert_with(|| accepted_by_criterion(facts));
        let Some(&(criterion, ref evidence)) = by_id.get(&evaluation.id) else {
            continue;
        };
        let integration = is_integration_criterion(
            facts,
            plan.acceptance_mapping.get(&criterion.id),
            &criterion.id,
        );
        if integration
            && reconciled
                .active_ship
                .as_ref()
                .is_some_and(|ship| ship.conflict.is_some())
        {
            // Integration evidence can only describe a conflict-free result tree. Resolve the
            // ship's conflict first; the normal criterion path will run the gate on the new ship.
            continue;
        }
        if matches!(evaluation.verdict, CriterionVerdict::Unknown(_)) {
            producers.push(Producer::Stage {
                stage: planner_stage(facts).id,
                input: StageInput::Spec,
                reason: ProduceReason::Initial,
            });
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
        // 與驗收相同，分別重用本輪 candidate 和 ship candidate 的資料。
        let surfaces = if integration {
            &mut ship_surfaces
        } else {
            &mut candidate_surfaces
        };
        if let Some((gate, candidate)) = gate_change_needs_approval(
            facts,
            reconciled,
            criterion,
            integration,
            surfaces,
            &mut pins,
            evidence,
        ) {
            producers.push(Producer::Ask(Question::ApproveGateChange {
                gate,
                candidate,
            }));
            continue;
        }
        let git_snapshot = matches!(
            &criterion.verification,
            VerificationKind::GitSnapshot { .. }
        ) || matches!(
            plan.acceptance_mapping.get(&criterion.id),
            Some(AcceptanceProducer::GitSnapshot(_))
        );
        if !git_snapshot
            && reconciled.current_source.is_none()
            && matches!(evaluation.verdict, CriterionVerdict::Missing)
            && matches!(
                facts.workflow.kind,
                WorkflowKind::SatisfyUntilDone | WorkflowKind::CrossValidation
            )
        {
            if let Some(stage) = builder_stage(plan) {
                let producer = Producer::Stage {
                    stage: stage.id.clone(),
                    input: preferred_stage_input(stage),
                    reason: stage_reason_for_facts(facts, reconciled, &stage.id),
                };
                if !producers.contains(&producer) {
                    producers.push(producer);
                }
                no_candidate_builder_produced = true;
                continue;
            }
        }
        if let CriterionVerdict::Failed {
            evidence,
            dispositions,
        } = &evaluation.verdict
        {
            if all_dismissed(dispositions) {
                // 同一份 evidence 可涵蓋多條驗收標準，只問一次或派一次審查。
                if let Some(producer) =
                    dismissed_review_producer(facts, reconciled, plan, evidence, None)
                {
                    if !producers.contains(&producer) {
                        producers.push(producer);
                    }
                }
                integration_failed |= integration;
                ship_front_missing |= !integration;
                continue;
            }
        }
        if integration {
            match &evaluation.verdict {
                CriterionVerdict::Failed { evidence, .. } => {
                    integration_failed = true;
                    // owner R61（issue #38）＋M5 出關 P9：見 `integration_failure_producer`。
                    producers.extend(integration_failure_producer(
                        facts,
                        reconciled,
                        plan,
                        evidence,
                        mapped_stage(plan, &criterion.id),
                    ));
                }
                CriterionVerdict::Missing => {
                    integration_missing = true;
                    if reconciled.active_ship.is_some() {
                        if let Some(stage) = mapped_stage(plan, &criterion.id) {
                            producers.push(Producer::Stage {
                                stage: stage.id.clone(),
                                input: StageInput::ShipCandidate,
                                reason: stage_reason_for_facts(facts, reconciled, &stage.id),
                            });
                        }
                    }
                }
                CriterionVerdict::Satisfied { .. } | CriterionVerdict::Unknown(_) => {}
            }
        } else {
            ship_front_missing |= !git_snapshot;
            let mapped = producers_for_criterion(facts, reconciled, plan, criterion, evaluation);
            if spawned_child_mapping(facts, plan, &criterion.id) {
                for producer in mapped {
                    if !producers.contains(&producer) {
                        producers.push(producer);
                    }
                }
            } else {
                producers.extend(mapped);
            }
        }
    }
    if producers
        .iter()
        .any(|producer| matches!(producer, Producer::Ask(Question::ApproveGateChange { .. })))
    {
        producers.retain(|producer| {
            matches!(producer, Producer::Ask(Question::ApproveGateChange { .. }))
        });
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }
    if integration_failed {
        queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }
    if ship_front_missing || (integration_missing && reconciled.active_ship.is_some()) {
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }

    let Some(source_id) = reconciled.current_source.as_ref() else {
        if !no_candidate_builder_produced {
            let planner = planner_stage(facts);
            producers.push(Producer::Stage {
                stage: planner.id,
                input: StageInput::Spec,
                reason: ProduceReason::Initial,
            });
        }
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    };

    // r7c (m5-owner-64): a parent may enter or remain in the merge queue only after each spawned
    // child output declared by its integrator is present in the current source's lineage.
    if let Some(names) = spawned_integrator_child_names(facts, plan) {
        if !parent_child_outputs_integrated(facts, source_id, &names) {
            if facts.merge_queue.position.is_some() {
                queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
            }
            for name in names {
                for producer in m5_child_claim_producers_hook(facts, reconciled, plan, &name) {
                    if !producers.contains(&producer) {
                        producers.push(producer);
                    }
                }
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
    }

    if facts.merge_queue.position.is_none() {
        if let Some(spawn) = facts
            .spawn_record
            .as_ref()
            .filter(|_| facts.parent_declares_child_output == Some(true))
        {
            producers.push(Producer::WaitParentIntegration(spawn.parent.clone()));
        } else {
            producers.push(Producer::EnqueueMergeQueue);
        }
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }
    if !facts.merge_queue.is_head {
        producers.push(Producer::WaitQueueTurn);
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }
    if matches!(
        reconciled.merge_reconciliation,
        Some(MergeReconciliation::NotInHistory)
    ) {
        let failed_operation = merge_operation_for(facts);
        if !failed_operation.is_some_and(|operation| {
            rebuilt_ship_after_merge_failure(facts, operation, reconciled.active_ship.as_ref())
        }) {
            match form_ship_producer(facts, reconciled, git, source_id) {
                Ok(producer) => {
                    queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
                    producers.push(producer);
                }
                Err(unavailable) => {
                    // A failed git query is not a verdict: keep the queue position and retry.
                    if !matches!(unavailable, ShipSourceUnavailable::QueryFailed(_)) {
                        queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
                    }
                    note_ship_source_unavailable(
                        unavailable,
                        "current candidate commit is unavailable",
                        &mut producers,
                        &mut diagnostics,
                    );
                }
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
    }
    if reconciled.target_moved_to.is_some() && reconciled.active_ship.is_none() {
        match form_ship_producer(facts, reconciled, git, source_id) {
            Ok(producer) => producers.push(producer),
            Err(unavailable) => note_ship_source_unavailable(
                unavailable,
                "current candidate commit is unavailable",
                &mut producers,
                &mut diagnostics,
            ),
        }
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }
    let Some(ship) = reconciled.active_ship.as_ref() else {
        match form_ship_producer(facts, reconciled, git, source_id) {
            Ok(producer) => producers.push(producer),
            Err(unavailable) => note_ship_source_unavailable(
                unavailable,
                "current candidate commit is unavailable",
                &mut producers,
                &mut diagnostics,
            ),
        }
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    };

    if let Some(conflict) = &ship.conflict {
        let Some(resolution) = facts
            .candidates
            .iter()
            .filter(|candidate| {
                matches!(
                    &candidate.lineage.origin,
                    CandidateOrigin::ConflictResolution { ship_candidate, .. }
                        if ship_candidate == &ship.id
                )
            })
            .max_by_key(|candidate| {
                (
                    candidate
                        .accepted
                        .as_ref()
                        .map_or(0, |accepted| accepted.seq.0),
                    &candidate.id,
                )
            })
        else {
            if let Some(stage) = builder_stage(plan) {
                producers.push(Producer::Stage {
                    stage: stage.id.clone(),
                    input: StageInput::ShipCandidate,
                    reason: ProduceReason::Initial,
                });
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        };
        if conflict_resolution_rejection(facts, resolution).is_some() {
            if let Some(stage) = builder_stage(plan) {
                producers.push(Producer::Stage {
                    stage: stage.id.clone(),
                    input: StageInput::ShipCandidate,
                    reason: resolution
                        .accepted
                        .as_ref()
                        .and_then(|accepted| accepted.by_job.clone())
                        .map_or(ProduceReason::Initial, |failed_attempt| {
                            ProduceReason::SemanticRepair { failed_attempt }
                        }),
                });
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
        let Some(resolved_tree) = (match &resolution.identity {
            CandidateIdentity::Git { tree, .. } => Some(tree),
            CandidateIdentity::Blob { .. } => None,
        }) else {
            diagnostics.push(Diagnostic::ResourcePolicy(
                "conflict resolution candidate has no Git tree".into(),
            ));
            ask_or_form_resolution(
                facts,
                reconciled,
                git,
                ship,
                resolution,
                &mut producers,
                &mut diagnostics,
            );
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        };
        let resolution_diff = match git.resolution_diff_checked(&ship.result_tree, resolved_tree) {
            Ok(diff) => diff,
            Err(error) => {
                diagnostics.push(Diagnostic::ResourcePolicy(format!(
                    "conflict resolution diff failed: {error}"
                )));
                ask_or_form_resolution(
                    facts,
                    reconciled,
                    git,
                    ship,
                    resolution,
                    &mut producers,
                    &mut diagnostics,
                );
                return (
                    producers,
                    queue_event,
                    derived_approval,
                    judgments,
                    diagnostics,
                );
            }
        };
        match resolution_within_hunks(&resolution_diff, &conflict.hunks) {
            ResolutionSurface::OutsideHunks { first_violation } => {
                diagnostics.push(Diagnostic::ResourcePolicy(format!(
                    "{RESOLUTION_OUTSIDE_HUNKS}{:?}",
                    first_violation.file
                )));
                ask_or_form_resolution(
                    facts,
                    reconciled,
                    git,
                    ship,
                    resolution,
                    &mut producers,
                    &mut diagnostics,
                );
                return (
                    producers,
                    queue_event,
                    derived_approval,
                    judgments,
                    diagnostics,
                );
            }
            ResolutionSurface::WithinHunks => {}
        }

        let Some(reviewer_evidence) = latest_conflict_review(facts, reconciled, resolution) else {
            if let Some(stage) = review_stage(plan) {
                producers.push(Producer::Stage {
                    stage: stage.id.clone(),
                    input: StageInput::CurrentCandidate,
                    reason: ProduceReason::ConflictResolutionReview {
                        resolution: resolution.id.clone(),
                    },
                });
            } else {
                diagnostics.push(Diagnostic::ResourcePolicy(
                    "conflict resolution reviewer stage is missing".into(),
                ));
                ask_or_form_resolution(
                    facts,
                    reconciled,
                    git,
                    ship,
                    resolution,
                    &mut producers,
                    &mut diagnostics,
                );
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        };
        if matches!(reviewer_evidence.verdict, EvidenceVerdict::Fail { .. }) {
            if all_dismissed(&evidence_dispositions(facts, reviewer_evidence)) {
                producers.extend(dismissed_review_producer(
                    facts,
                    reconciled,
                    plan,
                    &reviewer_evidence.id,
                    Some(&resolution.id),
                ));
            } else if let Some(stage) = builder_stage(plan) {
                producers.push(Producer::Stage {
                    stage: stage.id.clone(),
                    input: StageInput::ShipCandidate,
                    reason: repair_reason(facts, &reviewer_evidence.id, ProduceReason::Initial),
                });
            }
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }

        if conflict_scope_final_approval_matches(facts, ship, resolution) {
            ask_or_form_resolution(
                facts,
                reconciled,
                git,
                ship,
                resolution,
                &mut producers,
                &mut diagnostics,
            );
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }

        let request = JudgmentRequest {
            point: JudgmentPoint::ConflictResolutionScope,
            claim: Some(facts.claim.id.clone()),
            input: JudgmentInput::ConflictScope {
                ship_candidate: ship.id.clone(),
                resolution: resolution_diff.clone(),
                hunks: conflict.hunks.clone(),
            },
        };
        let reply = judgment.ask(&request);
        let mut outcome = promote(
            &reply,
            &facts.authorization,
            JudgmentPoint::ConflictResolutionScope,
        );
        let scope_unchanged = match &reply {
            JudgmentReply::Answer { value, .. } => value
                .get("scope_unchanged")
                .and_then(serde_json::Value::as_bool),
            JudgmentReply::Unavailable | JudgmentReply::NotQualified => None,
        };
        if outcome == JudgmentOutcome::Adopted && scope_unchanged.is_none() {
            outcome = JudgmentOutcome::Fallback;
            diagnostics.push(Diagnostic::ResourcePolicy(
                "conflict scope judgment value was invalid; deterministic fallback used".into(),
            ));
        }
        let judgment = judgment_record(request, reply, outcome.clone(), facts.observed_seq);
        let scope_unchanged = scope_unchanged == Some(true);
        if outcome == JudgmentOutcome::Adopted && scope_unchanged {
            let parent = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id == ship.source);
            let original = facts
                .decisions
                .iter()
                .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
                .filter(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_)))
                .max_by_key(|decision| decision.seq)
                .and_then(|decision| match (&decision.kind, parent) {
                    (DecisionKind::FinalApproval(approval), Some(parent))
                        if approval.source_candidate == parent.id
                            && approval.spec_version == facts.spec.version
                            && matches!(
                                &parent.identity,
                                CandidateIdentity::Git { work_diff, .. }
                                    if work_diff == &approval.work_diff
                            ) =>
                    {
                        Some(decision.id.clone())
                    }
                    _ => None,
                });
            if let Some(original) = original {
                derived_approval = Some(DecisionKind::DerivedApproval {
                    original,
                    new_source: resolution.id.clone(),
                    resolution_diff: Digest::of(&resolution_diff),
                    reviewer_evidence: reviewer_evidence.id.clone(),
                    judgment: judgment.id.clone(),
                    authorization_version: facts.authorization.version,
                });
                judgments.push(judgment);
                match form_ship_producer(facts, reconciled, git, &resolution.id) {
                    Ok(producer) => producers.push(producer),
                    Err(unavailable) => note_ship_source_unavailable(
                        unavailable,
                        "conflict resolution candidate commit is unavailable",
                        &mut producers,
                        &mut diagnostics,
                    ),
                }
            } else {
                judgments.push(judgment);
                producers.push(Producer::Ask(Question::ConflictScopeNeedsApproval {
                    ship_candidate_id: ship.id.clone(),
                    resolution_candidate: resolution.id.clone(),
                }));
            }
        } else {
            judgments.push(judgment);
            producers.push(Producer::Ask(Question::ConflictScopeNeedsApproval {
                ship_candidate_id: ship.id.clone(),
                resolution_candidate: resolution.id.clone(),
            }));
        }
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    }

    let source_commit = match source_identity(facts, source_id)
        .map(|identity| git.commit_of_candidate_checked(identity))
        .unwrap_or(Ok(None))
    {
        Ok(commit) => commit,
        Err(error) => {
            // A failed git query must not turn into a (spurious) final-approval question.
            note_ship_source_unavailable(
                ShipSourceUnavailable::QueryFailed(error),
                "",
                &mut producers,
                &mut diagnostics,
            );
            return (
                producers,
                queue_event,
                derived_approval,
                judgments,
                diagnostics,
            );
        }
    };
    let Some(source_commit) = source_commit else {
        producers.push(Producer::Ask(Question::FinalApproval(ship.id.clone())));
        return (
            producers,
            queue_event,
            derived_approval,
            judgments,
            diagnostics,
        );
    };
    match ship_eligibility(facts, ship, source_commit.clone(), evaluations) {
        ShipEligibility::Eligible(binding) => {
            producers.push(Producer::Git(GitOperationIntent::Merge(binding)))
        }
        ShipEligibility::NotEligible(blockers) => {
            for blocker in blockers {
                match blocker {
                    ShipBlocker::ApprovalMissing | ShipBlocker::ApprovalNeedsRenewal(_) => {
                        producers.push(Producer::Ask(Question::FinalApproval(ship.id.clone())))
                    }
                    ShipBlocker::TargetMoved { actual, .. } => {
                        producers.push(Producer::Git(GitOperationIntent::FormShipCandidate {
                            source: source_id.clone(),
                            source_commit: source_commit.clone(),
                            target: TargetTip {
                                repo: facts.claim.repo.clone(),
                                branch: facts.claim.target_branch.clone(),
                                commit: actual,
                            },
                            strategy: plan.merge_strategy,
                        }));
                    }
                    ShipBlocker::NotQueueHead => producers.push(Producer::WaitQueueTurn),
                    ShipBlocker::Conflict => {
                        if let Some(stage) = builder_stage(plan) {
                            producers.push(Producer::Stage {
                                stage: stage.id.clone(),
                                input: StageInput::ShipCandidate,
                                reason: ProduceReason::Initial,
                            });
                        }
                    }
                    ShipBlocker::IntegrationEvidenceMissing(gate) => {
                        if let Some(stage) = integration_stage(plan, facts, gate) {
                            producers.push(Producer::Stage {
                                stage: stage.id.clone(),
                                input: StageInput::ShipCandidate,
                                reason: stage_reason_for_facts(facts, reconciled, &stage.id),
                            });
                        }
                    }
                    ShipBlocker::IntegrationEvidenceFailed(evidence) => {
                        // M5 出關 P10b（sol 審查 E）：與 criteria 迴圈的 integration Fail 分支相同。
                        let producer = unmapped_gate_failure(facts, reconciled, plan, &evidence);
                        if let Some(producer) = producer.filter(|p| !producers.contains(p)) {
                            producers.push(producer);
                        }
                    }
                    ShipBlocker::CriterionNotSatisfied(id) => {
                        if let Some(criterion) = facts
                            .spec
                            .acceptance_criteria
                            .iter()
                            .find(|criterion| criterion.id == id)
                        {
                            let evaluation =
                                evaluations.iter().find(|evaluation| evaluation.id == id);
                            if let Some(evaluation) = evaluation {
                                producers.extend(producers_for_criterion(
                                    facts, reconciled, plan, criterion, evaluation,
                                ));
                            }
                        }
                    }
                    ShipBlocker::IntegrationEvidenceNotApplicable(_) => {
                        if let Some(stage) = integration_stage_for_any(plan) {
                            producers.push(Producer::Stage {
                                stage: stage.id.clone(),
                                input: StageInput::ShipCandidate,
                                reason: stage_reason_for_facts(facts, reconciled, &stage.id),
                            });
                        }
                    }
                    ShipBlocker::SourceCandidateMissing => {
                        producers.push(Producer::Ask(Question::FinalApproval(ship.id.clone())))
                    }
                    ShipBlocker::ShipGateNotPassed(_) | ShipBlocker::SelectionMissing => {}
                }
            }
        }
    }
    (
        producers,
        queue_event,
        derived_approval,
        judgments,
        diagnostics,
    )
}

// 只排除目前 claim 與 stage 的 Ready job。整個預留帳戶都不再重複計入。
fn stage_budget_filter<'a>(
    facts: &'a ClaimFacts,
    stage: &StageId,
) -> Option<impl Fn(&LedgerEntry) -> bool + 'a> {
    let mut reservations = facts
        .jobs
        .iter()
        .filter(|job| {
            job.claim == facts.claim.id
                && job.current
                && job.state == JobState::Ready
                && &job.stage == stage
        })
        .map(|job| &job.reservation)
        .collect::<Vec<_>>();
    if reservations.is_empty() {
        return None;
    }
    reservations.sort_unstable();
    Some(move |entry: &LedgerEntry| reservations.binary_search(&&entry.reservation).is_err())
}

fn stage_dispatch_balance(
    facts: &ClaimFacts,
    stage: &StageId,
    budget: &crate::budget::Budget,
) -> crate::budget::Balance {
    match stage_budget_filter(facts, stage) {
        Some(counted) => balance_for_entries(budget, &facts.ledger, None, counted),
        None => crate::budget::balance(budget, &facts.ledger),
    }
}

// 測試需逐列核對原始帳戶，正式派工直接以相同條件讀取帳本。
#[cfg(test)]
fn budget_ledger_for_stage_dispatch<'a>(
    facts: &'a ClaimFacts,
    stage: &StageId,
) -> Cow<'a, [LedgerEntry]> {
    let Some(counted) = stage_budget_filter(facts, stage) else {
        return Cow::Borrowed(&facts.ledger);
    };
    Cow::Owned(
        facts
            .ledger
            .iter()
            .filter(|entry| counted(entry))
            .cloned()
            .collect(),
    )
}

fn conflict_builder_unchanged_attempts(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    stage: &StageId,
    input: &StageInput,
) -> Option<u32> {
    if !matches!(input, StageInput::ShipCandidate)
        || !reconciled
            .active_ship
            .as_ref()
            .is_some_and(|ship| ship.conflict.is_some())
    {
        return None;
    }
    let ship = reconciled.active_ship.as_ref()?;
    let builder = plan_review::stage_definition(facts, stage)
        .unwrap_or_else(|| bootstrap_stage(stage.clone()));
    if builder.persona != Persona::Builder {
        return None;
    }
    // 只有衝突後未產生變更的次數按授權版本分開計算。
    // 一般重試次數與對抗審查輪數沿用完整紀錄，修訂授權只能調整上限。
    let authorization_floor = facts.authorization_latest_seq;
    let mut attempts = BTreeSet::new();
    for decision in &facts.decisions {
        let DecisionKind::CandidateNotRetained { job, .. } = &decision.kind else {
            continue;
        };
        if authorization_floor.is_some_and(|floor| decision.seq <= floor) {
            continue;
        }
        let Some(record) = facts.jobs.iter().find(|record| &record.r#ref == job) else {
            continue;
        };
        if record.stage != *stage
            || record.input.ship_candidate_input.as_ref() != Some(&ship.id)
            || !facts.pending_results.iter().any(|result| {
                &result.binding.job == job
                    && matches!(result.outcome, JobOutcome::Completed { .. })
                    && result.outcome.builder_blocker().is_none()
            })
        {
            continue;
        }
        attempts.insert(job.clone());
    }
    Some(u32::try_from(attempts.len()).unwrap_or(u32::MAX))
}

/// 比照衝突後未產生變更的 builder，只算本版授權生效後的結果。
/// 按 attempt 取最後一筆結果，沒有結果的預留不計，量測成功就中斷連續失敗。
fn consecutive_measurement_failures(facts: &ClaimFacts, stage: &StageId) -> usize {
    let find_job = jobs_by_reference(
        facts.jobs.iter().filter(|job| &job.stage == stage),
        facts.pending_results.len(),
    );
    let mut attempts = BTreeMap::new();
    for result in &facts.pending_results {
        if facts
            .authorization_latest_seq
            .is_some_and(|floor| result.result_seq <= floor)
        {
            continue;
        }
        let Some(job) = find_job(&result.binding.job) else {
            continue;
        };
        let latest = attempts.entry(job.r#ref.attempt).or_insert((job, result));
        if result.result_seq >= latest.1.result_seq {
            *latest = (job, result);
        }
    }
    attempts
        .into_values()
        .rev()
        .take_while(|(job, result)| matches!(
            accept_job_result(job, result),
            crate::job::ResultAcceptance::HistoryOnly(mismatches)
                if crate::job::history_only_failure(result, &mismatches) == Some(FailureClass::ExecutorConfig)
        ))
        .count()
}

pub(crate) fn apply_authorization(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    producers: Vec<Producer>,
    judgment: &dyn JudgmentPort,
) -> Authorized {
    let mut kept = Vec::new();
    let mut child_names = BTreeSet::new();
    let mut selection_context = BTreeMap::new();
    let mut removed = Vec::new();
    let mut judgments = Vec::new();
    let mut diagnostics = Vec::new();
    for producer in producers {
        match producer.clone() {
            Producer::Stage {
                stage,
                input,
                reason,
            } => {
                if reason == ProduceReason::AlreadyRunning {
                    let running_job =
                        running_job_for_stage(&facts.jobs, &reconciled.running_current, &stage)
                            .and_then(|job_ref| {
                                facts.jobs.iter().find(|job| &job.r#ref == job_ref)
                            });
                    if let Some(job) = running_job {
                        kept.push(AuthorizedProducer::Stage {
                            stage: stage.clone(),
                            input,
                            reason,
                            attempt: job.r#ref.attempt,
                            agent_model: job.agent_model.clone(),
                            input_manifest: job.input.clone(),
                            stage_contract_digest: job.stage_contract_digest,
                            estimated_units: Units(0),
                        });
                        continue;
                    }
                }
                let stage_definition = plan_review::stage_definition(facts, &stage)
                    .unwrap_or_else(|| bootstrap_stage(stage.clone()));
                let local_gate_stage = is_gate_stage(&stage_definition);
                let attempt = facts
                    .jobs
                    .iter()
                    .filter(|job| job.stage == stage)
                    .map(|job| job.r#ref.attempt)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1);
                let retry_exhausted = reconciled.retry_counts.get(&stage).copied().unwrap_or(0)
                    >= crate::retry::limit(facts, &stage);
                let conflict_unchanged =
                    conflict_builder_unchanged_attempts(facts, reconciled, &stage, &input);
                if conflict_unchanged
                    .is_some_and(|count| count >= 2 || (count > 0 && retry_exhausted))
                {
                    removed.push((
                        producer,
                        BlockedReason::NoLegalPath {
                            diagnostics: vec![Diagnostic::ResourcePolicy(
                                CONFLICT_BUILDER_UNCHANGED_BLOCK_REASON.into(),
                            )],
                        },
                    ));
                    continue;
                }
                if retry_exhausted {
                    removed.push((producer, BlockedReason::RetryExhausted(stage)));
                    continue;
                }
                if let Some((class, failed_attempt, failed_at)) =
                    latest_stage_failure_with_seq(facts, &stage)
                {
                    if class == FailureClass::ExecutorConfig
                        && reconciled.history_only.iter().any(|(job, mismatches)| {
                            job == &failed_attempt && mismatches == &[BindingMismatch::BuildId]
                        })
                    {
                        if consecutive_measurement_failures(facts, &stage) >= 2 {
                            removed.push((
                                producer,
                                BlockedReason::NoLegalPath {
                                    diagnostics: vec![Diagnostic::ResourcePolicy(
                                        crate::job::BUILD_MEASUREMENT_BLOCK_REASON.into(),
                                    )],
                                },
                            ));
                            continue;
                        }
                    } else if stage_failure_recovery(facts, &class, &failed_attempt)
                        == Recovery::Blocked
                        && !explicit_authorization_after(facts, failed_at)
                    {
                        removed.push((producer, BlockedReason::JobRecoveryBlocked(class)));
                        continue;
                    }
                }
                if stage_definition.persona == Persona::Reviewer
                    && reconciled.adversarial_rounds >= facts.authorization.adversarial_review_limit
                    && latest_reviewer_failed(facts, reconciled)
                {
                    removed.push((
                        producer,
                        BlockedReason::AdversarialReviewExhausted {
                            rounds: reconciled.adversarial_rounds,
                        },
                    ));
                    continue;
                }
                let selection = model_selection_reason(facts, &stage_definition, &reason);
                let selection_reason = selection.reason.clone();
                let semantic_model = match &selection_reason {
                    ProduceReason::SemanticRepair { failed_attempt } => facts
                        .jobs
                        .iter()
                        .find(|job| &job.r#ref == failed_attempt)
                        .map(|job| job.agent_model.clone()),
                    _ => None,
                };
                let reassign_from = selection.reassign_from.clone();
                let mut policy_candidates = None;
                if !local_gate_stage {
                    let mut candidates = Vec::new();
                    let mut excluded = Vec::new();
                    for model in &facts.authorization.allowed_agent_models {
                        if crate::agent::harness_owner_disabled(facts, &model.harness) {
                            continue;
                        }
                        let exclusion = if reassign_from.as_ref() == Some(model) {
                            Some(reassign_exclusion_text(selection.why))
                        } else if semantic_model
                            .as_ref()
                            .is_some_and(|previous| previous != model)
                        {
                            Some("SemanticRepair：沿用前次模型".to_owned())
                        } else if let Some(tier_reason) = m5_tier_exclusion(
                            facts,
                            reconciled.current_source.as_ref(),
                            &stage_definition,
                            model,
                        ) {
                            Some(tier_reason.to_owned())
                        } else if !model_independent(facts, reconciled, &stage_definition, model) {
                            Some("未滿足獨立性要求".to_owned())
                        } else {
                            None
                        };
                        if let Some(reason) = exclusion {
                            excluded.push((model.clone(), reason));
                        } else {
                            candidates.push(model.clone());
                        }
                    }
                    // 退回改派：原模型被停用或移出授權時不在上面的迴圈內，仍要記下它與不能用的原因。
                    if let (Some(from), Some(why)) = (&reassign_from, selection.why) {
                        if !excluded.iter().any(|(model, _)| model == from) {
                            excluded.push((from.clone(), reassign_exclusion_text(Some(why))));
                        }
                    }
                    let mut context = crate::resource::fallback_trace_with_demand(
                        &[],
                        &facts.resources,
                        facts.authorization.api_fallback,
                        Units(0),
                        &stage_quota_demand(facts, &stage, stage_definition.persona),
                    );
                    context.candidates = candidates;
                    context.excluded = excluded;
                    context.reason = Some(selection_reason.clone());
                    if selection_reason != ProduceReason::AlreadyRunning {
                        if let (Some(policy), Some((candidates, unauthorized))) = (
                            facts.scheduling.as_ref(),
                            scheduling_candidates_from(
                                facts,
                                &stage_definition,
                                stage_definition.persona,
                                &selection_reason,
                                reassign_from.as_ref(),
                            ),
                        ) {
                            let inputs = candidates
                                .iter()
                                .filter(|candidate| eligible_or_rate_limited(&candidate.reasons))
                                .filter_map(|candidate| {
                                    crate::scheduling::candidate_order_facts(
                                        facts,
                                        &stage_definition,
                                        stage_definition.persona,
                                        &candidate.agent_model,
                                    )
                                    .ok()
                                })
                                .collect::<Vec<_>>();
                            let order =
                                if matches!(selection_reason, ProduceReason::SemanticRepair { .. })
                                {
                                    Vec::new()
                                } else {
                                    crate::scheduling::order_candidates(
                                        policy,
                                        stage_definition.persona,
                                        &inputs,
                                    )
                                };
                            // 紀錄保留授權順序，選模再依策略排列同一批候選。
                            let mut reasons = candidates
                                .iter()
                                .flat_map(|candidate| candidate.reasons.iter().cloned())
                                .collect::<Vec<_>>();
                            policy_candidates = Some(candidates);
                            reasons.extend(unauthorized);
                            use crate::scheduling::SelectionReasonKind as Kind;
                            for entry in &mut reasons {
                                if let Some(model) = &entry.agent_model {
                                    // 只修正紀錄的原因。選模仍用原候選，保留已預留 job 的改選規則。
                                    if entry.kind == Kind::FiveHourExhausted
                                        && policy.provider_cooldowns.contains(model)
                                    {
                                        entry.kind = Kind::RateLimited;
                                    }
                                    if entry.kind != Kind::QuotaUnknownGuardNotEvaluated {
                                        context.excluded.push((
                                            model.clone(),
                                            format!(
                                                "策略：{}",
                                                scheduling_exclusion_description(entry.kind)
                                            ),
                                        ));
                                    }
                                }
                            }
                            context.scheduling =
                                Some(crate::scheduling::SchedulingSelectionTrace {
                                    policy: crate::scheduling::SelectionPolicyRef {
                                        revision: policy.revision.clone(),
                                        policy_digest: policy.policy_digest,
                                        profile: policy.profile,
                                        activated_seq: policy.activated_seq,
                                    },
                                    reasons,
                                    order,
                                });
                        }
                    }
                    selection_context.insert(stage.clone(), context);
                }
                let frozen_model = if local_gate_stage {
                    None
                } else {
                    selection.keep.clone().or_else(|| {
                        frozen_ready_model(
                            facts,
                            &stage_definition,
                            stage_definition.persona,
                            &selection_reason,
                            reassign_from.as_ref(),
                        )
                    })
                };
                // 凍結的 stage 固定沿用預留的模型，不排序、不輪替、不進 API fallback。
                let mut waiting_candidate = frozen_model.is_some();
                let mut eligible = if local_gate_stage {
                    vec![AgentModel::local_gate()]
                } else if let Some(model) = &frozen_model {
                    vec![model.clone()]
                } else if let Some(mut candidates) = policy_candidates {
                    sort_scheduling_candidates(
                        facts,
                        &stage_definition,
                        stage_definition.persona,
                        &selection_reason,
                        &mut candidates,
                    );
                    let first = candidates
                        .iter()
                        .find(|candidate| eligible_or_rate_limited(&candidate.reasons));
                    if let Some(candidate) = first.filter(|candidate| {
                        matches!(
                            candidate.availability,
                            AvailabilityDecision::WaitingOnly { .. }
                        )
                    }) {
                        waiting_candidate = true;
                        vec![candidate.agent_model.clone()]
                    } else {
                        let mut available = candidates
                            .iter()
                            .filter(|candidate| candidate.eligible)
                            .map(|candidate| candidate.agent_model.clone())
                            .collect::<Vec<_>>();
                        // 只有訂閱或 provider 滿格時仍要等待容量，不得轉入 API。
                        if available.is_empty() {
                            if let Some(full) = candidates.iter().find(|c| slot_full_only(c)) {
                                waiting_candidate = true;
                                available.push(full.agent_model.clone());
                            }
                        }
                        available
                    }
                } else {
                    facts
                        .authorization
                        .allowed_agent_models
                        .iter()
                        .filter(|model| {
                            model.harness != "pi"
                                && !crate::agent::harness_owner_disabled(facts, &model.harness)
                                && reassign_from.as_ref() != Some(*model)
                                && semantic_model
                                    .as_ref()
                                    .map_or(true, |previous| *model == previous)
                                && model_independent(facts, reconciled, &stage_definition, model)
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                };
                // A valid SemanticRepair may reuse the exact model from its referenced failed
                // attempt, including Pi. A missing reference must not open the generic Pi lane.
                if eligible.is_empty()
                    && !local_gate_stage
                    && matches!(&selection_reason, ProduceReason::SemanticRepair { .. })
                {
                    if let Some(previous) = semantic_model
                        .as_ref()
                        .filter(|model| model.harness == "pi")
                    {
                        if let Some(api) = api_lane_pi(
                            facts,
                            reconciled,
                            &stage_definition,
                            reassign_from.as_ref(),
                            Some(previous),
                        ) {
                            eligible.push(api);
                        }
                    }
                }
                if eligible.is_empty()
                    && !local_gate_stage
                    && !matches!(&selection_reason, ProduceReason::SemanticRepair { .. })
                {
                    if let Some(policy) = facts.scheduling.as_ref() {
                        if facts.authorization.api_fallback
                            == ApiFallback::AllowedAfterSubscriptions
                        {
                            for api in
                                facts
                                    .authorization
                                    .allowed_agent_models
                                    .iter()
                                    .filter(|model| {
                                        model.harness == "pi"
                                            && pi_new_job_budget_available(facts, model)
                                            && reassign_from.as_ref() != Some(*model)
                                            && model_independent(
                                                facts,
                                                reconciled,
                                                &stage_definition,
                                                model,
                                            )
                                    })
                            {
                                match crate::scheduling::policy_eligibility(
                                    policy,
                                    stage_definition.persona,
                                    api,
                                ) {
                                    Ok(_) => {
                                        eligible.push(api.clone());
                                        break;
                                    }
                                    Err(kinds) => {
                                        if let Some(context) = selection_context.get_mut(&stage) {
                                            for kind in kinds {
                                                context.excluded.push((
                                                    api.clone(),
                                                    format!(
                                                        "策略：{}",
                                                        scheduling_exclusion_description(kind)
                                                    ),
                                                ));
                                                if let Some(trace) = context.scheduling.as_mut() {
                                                    trace.reasons.push(
                                                        crate::scheduling::SelectionReasonRecord {
                                                            agent_model: Some(api.clone()),
                                                            subscription: None,
                                                            kind,
                                                            detail: None,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if let Some(api) = api_lane_pi(
                        facts,
                        reconciled,
                        &stage_definition,
                        reassign_from.as_ref(),
                        semantic_model.as_ref(),
                    ) {
                        eligible.push(api);
                    }
                }
                if let (Some(policy), Some(api)) = (
                    facts.scheduling.as_ref(),
                    eligible.first().filter(|m| m.harness == "pi"),
                ) {
                    if let Err(kinds) =
                        crate::scheduling::policy_eligibility(policy, stage_definition.persona, api)
                    {
                        if let Some(context) = selection_context.get_mut(&stage) {
                            for kind in kinds {
                                context.excluded.push((
                                    api.clone(),
                                    format!("策略：{}", scheduling_exclusion_description(kind)),
                                ));
                                if let Some(trace) = context.scheduling.as_mut() {
                                    trace
                                        .reasons
                                        .push(crate::scheduling::SelectionReasonRecord {
                                            agent_model: Some(api.clone()),
                                            subscription: None,
                                            kind,
                                            detail: None,
                                        });
                                }
                            }
                        }
                        eligible.clear();
                    }
                }
                // api_deferred_subscription_first 與 api_no_subscription_applicable
                // 只描述一般選模，語意修復沿用既有模型路徑。
                if facts.scheduling.is_some()
                    && !local_gate_stage
                    && frozen_model.is_none()
                    && !matches!(
                        selection_reason,
                        ProduceReason::SemanticRepair { .. } | ProduceReason::AlreadyRunning
                    )
                {
                    use crate::scheduling::{SelectionReasonKind as Kind, SelectionReasonRecord};
                    let pi = facts
                        .authorization
                        .allowed_agent_models
                        .iter()
                        .find(|model| model.harness == "pi");
                    if let Some(trace) = selection_context
                        .get_mut(&stage)
                        .and_then(|context| context.scheduling.as_mut())
                    {
                        let kind = if !eligible.is_empty()
                            && !waiting_candidate
                            && eligible[0].harness != "pi"
                            && pi.is_some()
                        {
                            Some(Kind::ApiDeferredSubscriptionFirst)
                        } else if eligible.first().is_some_and(|model| model.harness == "pi") {
                            Some(Kind::ApiNoSubscriptionApplicable)
                        } else if eligible.is_empty()
                            && (pi.is_none()
                                || facts.authorization.api_fallback
                                    != ApiFallback::AllowedAfterSubscriptions)
                        {
                            Some(Kind::ApiNotAuthorized)
                        } else if eligible.is_empty()
                            && pi.is_some()
                            && facts.resources.api_budget_remaining.0 == 0
                        {
                            Some(Kind::ApiBudgetInsufficient)
                        } else {
                            None
                        };
                        if let Some(kind) = kind {
                            trace.reasons.push(SelectionReasonRecord {
                                agent_model: if kind == Kind::ApiNoSubscriptionApplicable {
                                    eligible.first().cloned()
                                } else {
                                    pi.cloned()
                                },
                                subscription: None,
                                kind,
                                detail: None,
                            });
                        }
                    }
                }
                if eligible.is_empty() {
                    removed.push((producer, BlockedReason::NoEligibleAgentModel));
                    continue;
                }
                let agent_model = if local_gate_stage {
                    AgentModel::local_gate()
                } else if eligible.len() == 1 {
                    if !waiting_candidate {
                        if let Some(trace) = selection_context
                            .get_mut(&stage)
                            .and_then(|context| context.scheduling.as_mut())
                        {
                            trace
                                .reasons
                                .push(crate::scheduling::SelectionReasonRecord {
                                    agent_model: Some(eligible[0].clone()),
                                    subscription: None,
                                    kind: crate::scheduling::SelectionReasonKind::SingleCandidate,
                                    detail: None,
                                });
                        }
                    }
                    eligible.remove(0)
                } else {
                    let request = JudgmentRequest {
                        point: JudgmentPoint::AgentModelSelection,
                        claim: Some(facts.claim.id.clone()),
                        input: JudgmentInput::AgentSelection {
                            persona: stage_definition.persona,
                            eligible: eligible.clone(),
                        },
                    };
                    let reply = judgment.ask(&request);
                    let mut outcome = promote(
                        &reply,
                        &facts.authorization,
                        JudgmentPoint::AgentModelSelection,
                    );
                    let selected = match (&outcome, &reply) {
                        (JudgmentOutcome::Adopted, JudgmentReply::Answer { value, .. }) => {
                            serde_json::from_value::<AgentModel>(value.clone())
                                .ok()
                                .filter(|selected| eligible.contains(selected))
                        }
                        _ => None,
                    };
                    if outcome == JudgmentOutcome::Adopted && selected.is_none() {
                        outcome = JudgmentOutcome::Fallback;
                        diagnostics.push(Diagnostic::ResourcePolicy(
                            "agent model judgment value was invalid; deterministic fallback used"
                                .into(),
                        ));
                        if let Some(trace) = selection_context
                            .get_mut(&stage)
                            .and_then(|context| context.scheduling.as_mut())
                        {
                            trace.reasons.push(crate::scheduling::SelectionReasonRecord { agent_model: None, subscription: None, kind: crate::scheduling::SelectionReasonKind::JudgmentOutputNotCandidate, detail: None });
                        }
                    }
                    if let Some(trace) = selection_context
                        .get_mut(&stage)
                        .and_then(|context| context.scheduling.as_mut())
                    {
                        let kind = match &outcome {
                            JudgmentOutcome::Adopted => {
                                crate::scheduling::SelectionReasonKind::JudgmentAdopted
                            }
                            JudgmentOutcome::Fallback => {
                                crate::scheduling::SelectionReasonKind::JudgmentFallback
                            }
                            JudgmentOutcome::AskMainAgent(_) => {
                                crate::scheduling::SelectionReasonKind::JudgmentAskMainAgent
                            }
                        };
                        trace
                            .reasons
                            .push(crate::scheduling::SelectionReasonRecord {
                                agent_model: selected.clone(),
                                subscription: None,
                                kind,
                                detail: None,
                            });
                    }
                    judgments.push(judgment_record(
                        request,
                        reply.clone(),
                        outcome.clone(),
                        facts.observed_seq,
                    ));
                    match (outcome, reply) {
                        (JudgmentOutcome::Adopted, JudgmentReply::Answer { value, .. }) => {
                            let _ = value;
                            selected.unwrap_or_else(|| eligible[0].clone())
                        }
                        (JudgmentOutcome::AskMainAgent(reason), _) => {
                            kept.push(AuthorizedProducer::Ask(Question::JudgmentFallback(
                                JudgmentPoint::AgentModelSelection,
                            )));
                            diagnostics.push(Diagnostic::ResourcePolicy(format!(
                                "agent model judgment needs decision: {reason:?}"
                            )));
                            continue;
                        }
                        (JudgmentOutcome::Fallback, _) => eligible[0].clone(),
                        (JudgmentOutcome::Adopted, _) => eligible[0].clone(),
                    }
                };
                let budget = facts.budgets.iter().find(|budget| {
                    budget.scope == BudgetScope::Claim
                        && matches!(&budget.owner, BudgetOwner::Claim(owner) if owner == &facts.claim.id)
                });
                if budget.map_or(true, |budget| {
                    stage_dispatch_balance(facts, &stage, budget).remaining.0 < 1
                }) {
                    removed.push((producer, BlockedReason::BudgetExhausted(BudgetScope::Claim)));
                    continue;
                }
                let mut input_manifest =
                    match input_manifest(facts, &stage_definition, &input, reconciled) {
                        Ok(input) => input,
                        Err(crate::ids::DomainError::RequiredSkillInvalid { name, .. }) => {
                            removed.push((producer, BlockedReason::RequiredSkillInvalid { name }));
                            continue;
                        }
                        Err(crate::ids::DomainError::RequiredSkillMissing { name }) => {
                            removed.push((producer, BlockedReason::RequiredSkillMissing { name }));
                            continue;
                        }
                        Err(_error) => {
                            removed.push((producer, BlockedReason::InputManifestUnavailable));
                            continue;
                        }
                    };
                if let ProduceReason::ConflictResolutionReview { resolution } = &reason {
                    let Some(resolution_candidate) = facts
                        .candidates
                        .iter()
                        .find(|candidate| &candidate.id == resolution)
                    else {
                        removed.push((producer, BlockedReason::InputManifestUnavailable));
                        continue;
                    };
                    input_manifest.candidate_input = Some(resolution.clone());
                    input_manifest.ship_candidate_input = None;
                    input_manifest.expected_build =
                        Some(BuildId::of_candidate(&resolution_candidate.identity));
                }
                kept.push(AuthorizedProducer::Stage {
                    stage: stage.clone(),
                    input,
                    reason,
                    attempt,
                    agent_model,
                    input_manifest,
                    stage_contract_digest: stage_definition.contract_digest(),
                    estimated_units: Units(1),
                });
            }
            Producer::Git(intent) => {
                let kind = intent_kind(&intent);
                if !facts.authorization.allowed_git_operations.contains(&kind) {
                    if kind == GitOperationKind::Resync {
                        removed.push((producer, BlockedReason::AuthorizationInsufficient(kind)));
                    } else {
                        kept.push(AuthorizedProducer::Ask(
                            Question::RejectOrAdjustAuthorization(kind),
                        ));
                    }
                } else {
                    kept.push(AuthorizedProducer::Git(intent));
                }
            }
            Producer::WaitChildren(children) => {
                kept.push(AuthorizedProducer::WaitChildren(children))
            }
            Producer::WaitGit(operation) => kept.push(AuthorizedProducer::WaitGit(operation)),
            Producer::WaitQueueTurn => kept.push(AuthorizedProducer::WaitQueueTurn),
            Producer::WaitParentIntegration(parent) => {
                kept.push(AuthorizedProducer::WaitParentIntegration(parent))
            }
            Producer::Ask(Question::ResolveBlocked(
                reason @ BlockedReason::MergeResultMismatch(_),
            )) => {
                kept.push(AuthorizedProducer::Ask(Question::ResolveBlocked(reason)));
            }
            Producer::Ask(Question::ResolveBlocked(reason)) => removed.push((
                Producer::Ask(Question::ResolveBlocked(reason.clone())),
                reason,
            )),
            Producer::Ask(question) => kept.push(AuthorizedProducer::Ask(question)),
            Producer::EnqueueMergeQueue => kept.push(AuthorizedProducer::EnqueueMergeQueue),
            Producer::Close(record) => kept.push(AuthorizedProducer::Close(record)),
            Producer::CreateChild(name) => {
                if !child_names.insert(name.clone()) {
                    continue;
                }
                match crate::child_claim::child_spawn_evaluation(facts, &name) {
                    Ok(intent) => kept.push(AuthorizedProducer::CreateChildClaim(intent)),
                    Err(reason) => removed.push((
                        Producer::CreateChild(name.clone()),
                        BlockedReason::ChildClaim { name, reason },
                    )),
                }
            }
        }
    }
    Authorized {
        selection_context,
        kept,
        removed,
        judgments,
        diagnostics,
    }
}

pub(crate) fn schedule_resources(
    facts: &ClaimFacts,
    producers: Vec<AuthorizedProducer>,
) -> Scheduled {
    let mut scheduled = Vec::new();
    let mut waits = Vec::new();
    let mut removed = Vec::new();
    let mut diagnostics = Vec::new();
    for producer in producers {
        match producer {
            AuthorizedProducer::Stage {
                stage,
                input,
                reason,
                attempt,
                agent_model,
                input_manifest,
                stage_contract_digest,
                estimated_units,
            } => {
                let source_producer = Producer::Stage {
                    stage: stage.clone(),
                    input: input.clone(),
                    reason: reason.clone(),
                };
                if reason == ProduceReason::AlreadyRunning {
                    if let Some(job) = facts.jobs.iter().find(|job| {
                        job.stage == stage
                            && matches!(job.state, JobState::Launched(_))
                            && job.current
                    }) {
                        waits.push(WaitingCondition::RunningJob(job.r#ref.clone()));
                        continue;
                    }
                }
                let reason_stage = plan_review::stage_definition(facts, &stage)
                    .unwrap_or_else(|| bootstrap_stage(stage.clone()));
                let selection = model_selection_reason(facts, &reason_stage, &reason);
                let selection_reason = selection.reason.clone();
                let reassign_from = selection.reassign_from.as_ref();
                let gate_stage = agent_model.is_local_gate();
                let policy = facts
                    .scheduling
                    .as_ref()
                    .filter(|_| !gate_stage && reason != ProduceReason::AlreadyRunning);
                if policy.is_some() {
                    // 凍結的 stage 已持有預留：限流、額度、滿格都不改選也不等待。
                    let stage_definition = plan_review::stage_definition(facts, &stage)
                        .unwrap_or_else(|| bootstrap_stage(stage.clone()));
                    let persona = stage_persona(facts, &stage);
                    if selection
                        .keep
                        .clone()
                        .or_else(|| {
                            frozen_ready_model(
                                facts,
                                &stage_definition,
                                persona,
                                &selection_reason,
                                reassign_from,
                            )
                        })
                        .as_ref()
                        == Some(&agent_model)
                    {
                        scheduled.push(ScheduledProducer::ReadyJob(ReadyJob {
                            stage: stage.clone(),
                            persona,
                            attempt,
                            agent_model,
                            input: input_manifest,
                            stage_contract_digest,
                            estimated_units,
                        }));
                        continue;
                    }
                }
                if !gate_stage && agent_model.harness == "pi" {
                    if facts.authorization.api_fallback != ApiFallback::AllowedAfterSubscriptions
                        || !pi_budget_available(facts, &stage, &agent_model)
                        || policy.is_some_and(|p| {
                            crate::scheduling::policy_eligibility(
                                p,
                                stage_persona(facts, &stage),
                                &agent_model,
                            )
                            .is_err()
                                || p.dispatch_disabled_harnesses.contains(&agent_model.harness)
                        })
                    {
                        removed.push((source_producer, BlockedReason::NoEligibleAgentModel));
                        continue;
                    }
                    if let Some(waiting) =
                        resource_capacity_wait(facts, &agent_model, &mut diagnostics)
                    {
                        waits.push(waiting);
                    } else {
                        scheduled.push(ScheduledProducer::ReadyJob(ReadyJob {
                            stage: stage.clone(),
                            persona: stage_persona(facts, &stage),
                            attempt,
                            agent_model,
                            input: input_manifest,
                            stage_contract_digest,
                            estimated_units,
                        }));
                    }
                    continue;
                }
                let matched = facts
                    .resources
                    .subscriptions
                    .iter()
                    .enumerate()
                    .filter(|(_, subscription)| subscription.agent_model == agent_model)
                    .collect::<Vec<_>>();
                let mut subscription_name = None;
                let mut availability = AvailabilityDecision::Available;
                if gate_stage {
                    // Local gates do not depend on harness discovery or quota.
                } else if let Some((_, subscription)) = matched.first() {
                    subscription_name = Some(subscription.subscription.clone());
                    let mut demand =
                        stage_quota_demand(facts, &stage, stage_persona(facts, &stage));
                    if let Some(policy) = policy {
                        demand.max_used_pct = policy.guard_line(&subscription.subscription);
                    }
                    availability = crate::resource::decide_availability_with_quota_gate(
                        subscription,
                        &facts.resources.subscription_reservations,
                        &demand,
                    )
                    .0;
                } else {
                    diagnostics.push(Diagnostic::ResourcePolicy(
                        "resource snapshot unavailable; treating agent as available".into(),
                    ));
                }
                match if gate_stage {
                    AvailabilityDecision::Available
                } else {
                    availability
                } {
                    AvailabilityDecision::WaitingOnly { retry_after_secs } => {
                        if let Some(subscription) = subscription_name {
                            waits.push(WaitingCondition::RateLimitRetryAfter {
                                subscription,
                                retry_after_secs,
                            });
                        } else {
                            diagnostics.push(Diagnostic::ResourcePolicy(
                                "rate-limit decision has no subscription snapshot".into(),
                            ));
                            removed.push((source_producer, BlockedReason::NoEligibleAgentModel));
                        }
                        continue;
                    }
                    AvailabilityDecision::SkipToNext
                    | AvailabilityDecision::TemporarilyUnavailable
                    | AvailabilityDecision::UnavailableDoctor => {
                        let persona = stage_persona(facts, &stage);
                        let stage_definition = plan_review::stage_definition(facts, &stage)
                            .unwrap_or_else(|| bootstrap_stage(stage.clone()));
                        let mut alternative_slots_full = false;
                        let alternative =
                            if matches!(&selection_reason, ProduceReason::SemanticRepair { .. }) {
                                None
                            } else if policy.is_some() {
                                scheduling_candidates_from(
                                    facts,
                                    &stage_definition,
                                    persona,
                                    &selection_reason,
                                    reassign_from,
                                )
                                .and_then(|(mut candidates, _)| {
                                    sort_scheduling_candidates(
                                        facts,
                                        &stage_definition,
                                        persona,
                                        &selection_reason,
                                        &mut candidates,
                                    );
                                    let found = candidates
                                        .iter()
                                        .find(|candidate| {
                                            candidate.agent_model != agent_model
                                                && candidate.eligible
                                        })
                                        .map(|candidate| candidate.agent_model.clone());
                                    alternative_slots_full = found.is_none()
                                        && candidates.iter().any(|candidate| {
                                            candidate.agent_model != agent_model
                                                && slot_full_only(candidate)
                                        });
                                    found
                                })
                            } else {
                                next_available_model(
                                    facts,
                                    &agent_model,
                                    &stage_definition,
                                    persona,
                                )
                            };
                        if matches!(&selection_reason, ProduceReason::SemanticRepair { .. }) {
                            removed.push((source_producer, BlockedReason::NoEligibleAgentModel));
                        } else if let Some(alternative) = alternative {
                            if let Some(waiting) =
                                resource_capacity_wait(facts, &alternative, &mut diagnostics)
                            {
                                waits.push(waiting);
                            } else {
                                scheduled.push(ScheduledProducer::ReadyJob(ReadyJob {
                                    stage: stage.clone(),
                                    persona,
                                    attempt,
                                    agent_model: alternative,
                                    input: input_manifest,
                                    stage_contract_digest,
                                    estimated_units,
                                }));
                            }
                        } else if alternative_slots_full {
                            // 其他候選只因訂閱滿格而被排除：等待容量，不進 API。
                            waits.push(WaitingCondition::AgentCapacity);
                        } else if facts.authorization.api_fallback
                            == ApiFallback::AllowedAfterSubscriptions
                        {
                            if let Some(api) =
                                facts
                                    .authorization
                                    .allowed_agent_models
                                    .iter()
                                    .find(|model| {
                                        model.harness == "pi"
                                            && pi_budget_available(facts, &stage, model)
                                            && policy.map_or(true, |p| {
                                                crate::scheduling::policy_eligibility(
                                                    p, persona, model,
                                                )
                                                .is_ok()
                                                    && !p
                                                        .dispatch_disabled_harnesses
                                                        .contains(&model.harness)
                                            })
                                            && model_independent_for_stage(
                                                facts,
                                                current_source_from_facts(facts).as_ref(),
                                                &stage_definition,
                                                model,
                                            )
                                    })
                            {
                                if let Some(waiting) =
                                    resource_capacity_wait(facts, api, &mut diagnostics)
                                {
                                    waits.push(waiting);
                                } else {
                                    scheduled.push(ScheduledProducer::ReadyJob(ReadyJob {
                                        stage: stage.clone(),
                                        persona,
                                        attempt,
                                        agent_model: api.clone(),
                                        input: input_manifest,
                                        stage_contract_digest,
                                        estimated_units,
                                    }));
                                }
                            } else {
                                removed
                                    .push((source_producer, BlockedReason::NoEligibleAgentModel));
                            }
                        } else {
                            removed.push((source_producer, BlockedReason::NoEligibleAgentModel));
                        }
                        continue;
                    }
                    AvailabilityDecision::AvailableQuotaUnknown => {
                        diagnostics.push(Diagnostic::ResourcePolicy("quota unknown".into()))
                    }
                    AvailabilityDecision::Available => {}
                }
                let capacity_wait = if gate_stage {
                    (facts.resources.running_jobs_global
                        >= facts.authorization.max_concurrent_jobs_global)
                        .then_some(WaitingCondition::AgentCapacity)
                        .or_else(|| {
                            (facts.resources.workspace_capacity == 0)
                                .then_some(WaitingCondition::WorkspaceCapacity)
                        })
                } else {
                    resource_capacity_wait(facts, &agent_model, &mut diagnostics)
                };
                if let Some(waiting) = capacity_wait {
                    waits.push(waiting);
                    continue;
                }
                scheduled.push(ScheduledProducer::ReadyJob(ReadyJob {
                    stage: stage.clone(),
                    persona: stage_persona(facts, &stage),
                    attempt,
                    agent_model,
                    input: input_manifest,
                    stage_contract_digest,
                    estimated_units,
                }));
                let _ = input;
            }
            AuthorizedProducer::WaitChildren(children) => {
                waits.push(WaitingCondition::ChildClaims(children))
            }
            AuthorizedProducer::WaitGit(operation) => {
                waits.push(WaitingCondition::GitOperationPending(operation))
            }
            AuthorizedProducer::WaitQueueTurn => waits.push(WaitingCondition::MergeQueueTurn {
                ahead: facts.merge_queue.ahead.clone(),
            }),
            AuthorizedProducer::WaitParentIntegration(parent) => {
                waits.push(WaitingCondition::ParentIntegration(parent))
            }
            AuthorizedProducer::Ask(question) => scheduled.push(ScheduledProducer::Ask(question)),
            AuthorizedProducer::Git(intent) => scheduled.push(ScheduledProducer::Git(intent)),
            AuthorizedProducer::EnqueueMergeQueue => {
                scheduled.push(ScheduledProducer::EnqueueMergeQueue)
            }
            AuthorizedProducer::Close(record) => scheduled.push(ScheduledProducer::Close(record)),
            AuthorizedProducer::CreateChildClaim(intent) => {
                scheduled.push(ScheduledProducer::CreateChildClaim(intent))
            }
        }
    }
    Scheduled {
        scheduled,
        waits,
        removed,
        diagnostics,
    }
}

fn produce(
    facts: &ClaimFacts,
    scheduled: Scheduled,
    diagnostics: Vec<Diagnostic>,
    mut trace: DerivationTrace,
) -> Derivation {
    let mut actions = Vec::new();
    let mut deferred_candidate_refs = Vec::new();
    let mut close_after_candidate_refs = None;
    let mut missing_snapshots = trace
        .criteria
        .iter()
        .filter(|evaluation| matches!(evaluation.verdict, CriterionVerdict::Missing))
        .filter_map(|evaluation| {
            let criterion = facts
                .spec
                .acceptance_criteria
                .iter()
                .find(|criterion| criterion.id == evaluation.id)?;
            match (
                &criterion.verification,
                facts.plan.as_ref()?.acceptance_mapping.get(&criterion.id),
            ) {
                (VerificationKind::GitSnapshot { kind }, _) => Some(*kind),
                (_, Some(AcceptanceProducer::GitSnapshot(kind))) => Some(*kind),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    missing_snapshots.sort_unstable();
    missing_snapshots.dedup();
    actions.extend(
        missing_snapshots
            .into_iter()
            .map(|kind| NextAction::Waiting(WaitingCondition::ExternalSnapshot(kind))),
    );
    for producer in scheduled.scheduled {
        match producer {
            ScheduledProducer::ReadyJob(job) => actions.push(NextAction::ReadyJob(job)),
            ScheduledProducer::Waiting(condition) => actions.push(NextAction::Waiting(condition)),
            ScheduledProducer::Ask(question) => actions.push(NextAction::AskMainAgent(question)),
            ScheduledProducer::Git(intent @ GitOperationIntent::CreateCandidateRef { .. }) => {
                deferred_candidate_refs.push(NextAction::GitOperation(intent));
            }
            ScheduledProducer::Git(intent) => actions.push(NextAction::GitOperation(intent)),
            ScheduledProducer::EnqueueMergeQueue => {
                actions.push(NextAction::Waiting(WaitingCondition::MergeQueueTurn {
                    ahead: facts.merge_queue.ahead.clone(),
                }));
                trace.queue_event = Some(MergeQueueEvent::ClaimReady {
                    claim: facts.claim.id.clone(),
                    seq: facts.observed_seq,
                });
            }
            ScheduledProducer::Close(record) => close_after_candidate_refs = Some(record),
            ScheduledProducer::CreateChildClaim(intent) => {
                actions.push(NextAction::CreateChildClaim(intent))
            }
        }
    }
    let candidate_ref_missing = close_after_candidate_refs.is_some()
        && facts.plan.as_ref().is_some_and(|plan| {
            plan.required_closing_operations
                .contains(&GitOperationKind::CreateCandidateRef)
        })
        && candidates_without_ref(facts).next().is_some();
    if deferred_candidate_refs.is_empty() && !candidate_ref_missing {
        if let Some(record) = close_after_candidate_refs {
            return Derivation::Close(Closure::Done(record));
        }
    }
    actions.extend(scheduled.waits.into_iter().map(NextAction::Waiting));
    // 等主 agent 決定期間不占用合併位置，讓後面的 claim 先合併。決定後重新排入。
    if trace.queue_event.is_none()
        && facts.merge_queue.position.is_some()
        && trace
            .removed
            .iter()
            .any(|(_, reason)| matches!(reason, BlockedReason::RetryExhausted(_)))
    {
        trace.queue_event = Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()));
    }
    for (_, reason) in &trace.removed {
        actions.push(NextAction::Blocked {
            reason: reason.clone(),
        });
        // 重試用完就是在等主 agent 決定，不必等期限。
        if facts.blocked_deadline_passed || matches!(reason, BlockedReason::RetryExhausted(_)) {
            actions.push(NextAction::AskMainAgent(Question::ResolveBlocked(
                reason.clone(),
            )));
        }
    }
    if actions.is_empty() && deferred_candidate_refs.is_empty() {
        let reason = BlockedReason::NoLegalPath {
            diagnostics: diagnostics.clone(),
        };
        actions.push(NextAction::Blocked {
            reason: reason.clone(),
        });
        if facts.blocked_deadline_passed {
            actions.push(NextAction::AskMainAgent(Question::ResolveBlocked(reason)));
        }
    }
    actions.extend(deferred_candidate_refs);
    Derivation::Continue(NextStep::from_actions(actions, diagnostics, trace))
}

// The following helpers keep the seven derivation stages pure and deterministic.

fn subject_candidate(subject: &EvidenceSubject) -> Option<CandidateId> {
    match subject {
        EvidenceSubject::Candidate(candidate) => Some(candidate.clone()),
        EvidenceSubject::ShipCandidate(_)
        | EvidenceSubject::Spec(_)
        | EvidenceSubject::CandidatePair { .. }
        | EvidenceSubject::Plan { .. } => None,
    }
}

// 與原先逐次 find 相同，重複 id 取原始順序第一筆，包含本輪以外的 candidate。
pub(crate) fn candidates_by_id(candidates: &[Candidate]) -> BTreeMap<&CandidateId, &Candidate> {
    let mut by_id = BTreeMap::new();
    for candidate in candidates {
        by_id.entry(&candidate.id).or_insert(candidate);
    }
    by_id
}

fn candidate_lineage<'a>(
    source: &CandidateId,
    candidates: &'a [Candidate],
) -> impl Iterator<Item = &'a Candidate> {
    let first = candidates.iter().find(|candidate| &candidate.id == source);
    let mut remaining = None;
    std::iter::successors(first, move |candidate| {
        let parent = candidate.lineage.parent.as_ref()?;
        // 真的要沿 parent 走時才建索引。走過的 id 移除後，循環會和缺少 parent 一樣停止。
        remaining
            .get_or_insert_with(|| {
                let mut by_id = candidates_by_id(candidates);
                by_id.remove(&candidate.id);
                by_id
            })
            .remove(parent)
    })
}

#[cfg(test)]
fn lineage_ids<'a>(source: &CandidateId, candidates: &'a [Candidate]) -> BTreeSet<&'a CandidateId> {
    candidate_lineage(source, candidates)
        .map(|candidate| &candidate.id)
        .collect()
}

fn evidence_order<'a>(
    facts: &'a ClaimFacts,
    evidence: &[&'a Evidence],
) -> impl Fn(&'a Evidence) -> (u64, &'a EvidenceId) + 'a {
    // 本輪任一筆缺少序號，整組改用來源 job。只為本輪涉及的 job 建立索引。
    let recorded = evidence
        .iter()
        .all(|item| facts.evidence_seq.contains_key(&item.id));
    let mut by_job = BTreeMap::new();
    if !recorded {
        for item in evidence {
            by_job.insert(&item.origin, (false, 0));
        }
        for result in &facts.pending_results {
            if let Some(key) = by_job.get_mut(&result.binding.job) {
                // 同一 job 先取最大的結果序號。即使為零，仍優先於 candidate 的接受序號。
                *key = (*key).max((true, result.result_seq.0));
            }
        }
        for accepted in facts.candidates.iter().filter_map(|c| c.accepted.as_ref()) {
            if let Some(key) = accepted.by_job.as_ref().and_then(|job| by_job.get_mut(job)) {
                *key = (*key).max((false, accepted.seq.0));
            }
        }
    }
    move |item| {
        let seq = if recorded {
            facts.evidence_seq[&item.id].0
        } else {
            by_job[&item.origin].1
        };
        (seq, &item.id)
    }
}

/// 每個 gate 或 reviewer 只保留最新一筆，再依本輪共用的時間順序回傳。
pub(crate) fn latest_evidence_by_identity<'a, Identity, Identify>(
    facts: &ClaimFacts,
    evidence: &[&'a Evidence],
    identify: Identify,
) -> Vec<&'a Evidence>
where
    Identity: Ord,
    Identify: Fn(&Evidence) -> Identity,
{
    if evidence.len() <= 1 {
        return evidence.to_vec();
    }
    let order = evidence_order(facts, evidence);
    let mut groups = BTreeMap::<Identity, &Evidence>::new();
    for &item in evidence {
        groups
            .entry(identify(item))
            .and_modify(|latest| {
                if order(item) >= order(latest) {
                    *latest = item;
                }
            })
            .or_insert(item);
    }
    let mut latest = groups.into_values().collect::<Vec<_>>();
    latest.sort_by_cached_key(|item| order(item));
    latest
}

fn completed_ship<'a>(facts: &'a ClaimFacts, reconciled: &Reconciled) -> Option<&'a ShipCandidate> {
    if !matches!(
        reconciled.merge_reconciliation,
        Some(
            MergeReconciliation::Done { .. } | MergeReconciliation::ReceiptMissingRecovered { .. }
        )
    ) {
        return None;
    }
    merge_operation_for(facts)
        .and_then(|operation| operation.ship_candidate.as_ref())
        .and_then(|ship| {
            facts
                .ship_candidates
                .iter()
                .find(|candidate| &candidate.id == ship)
        })
}

fn latest_merge<'a>(
    operations: impl Iterator<Item = &'a GitOperation>,
) -> Option<&'a GitOperation> {
    operations
        .filter(|operation| operation.kind == GitOperationKind::Merge)
        .max_by_key(|operation| (operation.requested_seq, &operation.id))
}

fn merge_operation_for(facts: &ClaimFacts) -> Option<&GitOperation> {
    // 此處原本取穩定降冪排序的第一筆，反向掃描保留同鍵的首筆。
    latest_merge(facts.git_operations.iter().rev())
}

fn rebuilt_ship_after_merge_failure(
    facts: &ClaimFacts,
    failed_merge: &GitOperation,
    active_ship: Option<&ShipCandidate>,
) -> bool {
    let Some(active_ship) = active_ship else {
        return false;
    };
    let failed_seq = match failed_merge.result.as_ref() {
        Some(GitOperationResult::Failed { completed_seq, .. })
        | Some(GitOperationResult::Succeeded { completed_seq, .. }) => *completed_seq,
        None => return false,
    };
    facts.git_operations.iter().any(|operation| {
        operation.kind == GitOperationKind::FormShipCandidate
            && operation.ship_candidate.as_ref() == Some(&active_ship.id)
            && operation.requested_seq > failed_seq
            && matches!(
                operation.result.as_ref(),
                Some(GitOperationResult::Succeeded { completed_seq, .. })
                    if *completed_seq > failed_seq
            )
    })
}

fn reconciliation_commit(reconciliation: &MergeReconciliation) -> Option<CommitId> {
    match reconciliation {
        MergeReconciliation::Done { merge_commit }
        | MergeReconciliation::ReceiptMissingRecovered { merge_commit } => {
            Some(merge_commit.clone())
        }
        MergeReconciliation::TreeMismatch { .. }
        | MergeReconciliation::StrategyMismatch { .. }
        | MergeReconciliation::NotInHistory
        | MergeReconciliation::Pending => None,
    }
}

pub(crate) fn successful_closing_operations<'a>(
    facts: &'a ClaimFacts,
    ship_source: &CandidateId,
) -> Vec<&'a GitOperation> {
    let Some(required) = facts
        .plan
        .as_ref()
        .map(|plan| &plan.required_closing_operations)
    else {
        return Vec::new();
    };
    let mut operations = facts
        .git_operations
        .iter()
        .filter(|operation| {
            required.contains(&operation.kind)
                && matches!(operation.result, Some(GitOperationResult::Succeeded { .. }))
                && operation.claim == facts.claim.id
                && (operation.kind != GitOperationKind::CreateCandidateRef
                    || operation.candidate.as_ref() == Some(ship_source))
        })
        .collect::<Vec<_>>();
    operations.sort_by(|left, right| {
        (left.requested_seq, &left.id).cmp(&(right.requested_seq, &right.id))
    });
    operations
}

// 單筆查詢與短清單直接比對，重複查詢才將同一批編號排序。
fn id_lookup<'a, T: Ord + 'a>(
    ids: impl Iterator<Item = &'a T> + Clone + 'a,
    queries: usize,
) -> impl FnMut(&T) -> bool + 'a {
    let short = queries <= 16 || ids.size_hint().1.is_some_and(|n| n <= 16);
    let mut first = true;
    let mut index = None;
    move |id| {
        if first || short {
            first = false;
            return ids.clone().any(|other| other == id);
        }
        index
            .get_or_insert_with(|| {
                let mut all = ids.clone().collect::<Vec<_>>();
                all.sort_unstable();
                all
            })
            .binary_search(&id)
            .is_ok()
    }
}

fn candidates_without_ref(facts: &ClaimFacts) -> impl Iterator<Item = &Candidate> {
    let mut live = id_lookup(
        facts
            .candidate_refs
            .iter()
            .filter(|reference| reference.recycled_by.is_none())
            .map(|reference| &reference.candidate),
        facts.candidates.len(),
    );
    facts.candidates.iter().filter(move |candidate| {
        candidate.accepted.is_some()
            && matches!(candidate.identity, CandidateIdentity::Git { .. })
            && candidate_ref_required(candidate, &facts.evidence, &facts.children)
            && !live(&candidate.id)
    })
}

/// 暫停時仍須保存已採用的產出。沿用正常推導的 plan、授權與去重規則。
pub fn collected_candidate_refs(
    facts: &ClaimFacts,
    git: &dyn GitHistoryPort,
) -> Vec<GitOperationIntent> {
    if !preserve_collected_candidates(facts) {
        return Vec::new();
    }
    candidate_ref_intents(facts, git, &[])
}

/// 收取交易和建立 ref 之間，原 job 尚有成果要保存。
pub fn jobs_awaiting_candidate_ref(facts: &ClaimFacts) -> impl Iterator<Item = &JobRef> {
    let preserve = preserve_collected_candidates(facts);
    candidates_without_ref(facts)
        .filter(move |_| preserve)
        .filter_map(|candidate| candidate.accepted.as_ref()?.by_job.as_ref())
}

fn preserve_collected_candidates(facts: &ClaimFacts) -> bool {
    facts.claim.closure.is_none()
        && facts.unresolved_isolation_incidents.is_empty()
        && candidate_refs_allowed(
            facts,
            facts
                .latest_authorization
                .as_ref()
                .unwrap_or(&facts.authorization),
        )
}

fn candidate_refs_allowed(
    facts: &ClaimFacts,
    authorization: &crate::authorization::Authorization,
) -> bool {
    facts.plan.as_ref().is_some_and(|plan| {
        plan.required_closing_operations
            .contains(&GitOperationKind::CreateCandidateRef)
    }) && authorization
        .allowed_git_operations
        .contains(&GitOperationKind::CreateCandidateRef)
}

fn candidate_ref_producers(
    facts: &ClaimFacts,
    git: &dyn GitHistoryPort,
    existing: &[Producer],
) -> Vec<Producer> {
    if !candidate_refs_allowed(facts, &facts.authorization) {
        return Vec::new();
    }
    candidate_ref_intents(facts, git, existing)
        .into_iter()
        .map(Producer::Git)
        .collect()
}

fn candidate_ref_intents(
    facts: &ClaimFacts,
    git: &dyn GitHistoryPort,
    existing: &[Producer],
) -> Vec<GitOperationIntent> {
    let operations = facts.git_operations.iter().filter_map(|operation| {
        if operation.kind == GitOperationKind::CreateCandidateRef
            && matches!(
                operation.result,
                None | Some(GitOperationResult::Succeeded { .. })
            )
        {
            operation.candidate.as_ref()
        } else {
            None
        }
    });
    let requests = existing.iter().filter_map(|producer| match producer {
        Producer::Git(GitOperationIntent::CreateCandidateRef { candidate, .. }) => Some(candidate),
        _ => None,
    });
    let mut requested = id_lookup(operations.chain(requests), facts.candidates.len());
    let mut candidates = candidates_without_ref(facts)
        .filter(|candidate| !requested(&candidate.id))
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| left.id.cmp(&right.id));

    candidates
        .into_iter()
        .filter_map(|candidate| {
            let source_commit = git.commit_of_candidate(&candidate.identity)?;
            Some(GitOperationIntent::CreateCandidateRef {
                candidate: candidate.id.clone(),
                source_commit,
            })
        })
        .collect()
}

fn closing_intent(
    kind: GitOperationKind,
    source: &CandidateId,
    source_commit: Option<&CommitId>,
) -> Option<GitOperationIntent> {
    match kind {
        GitOperationKind::CreatePullRequest => Some(GitOperationIntent::CreatePullRequest {
            source: source.clone(),
        }),
        GitOperationKind::CloseIssue => Some(GitOperationIntent::CloseIssue),
        GitOperationKind::Archive => Some(GitOperationIntent::Archive),
        GitOperationKind::CreateCandidateRef => Some(GitOperationIntent::CreateCandidateRef {
            candidate: source.clone(),
            source_commit: source_commit?.clone(),
        }),
        GitOperationKind::RecycleCandidateRef => Some(GitOperationIntent::RecycleCandidateRef),
        GitOperationKind::DeleteBranch => Some(GitOperationIntent::DeleteBranch),
        GitOperationKind::FormShipCandidate
        | GitOperationKind::Merge
        | GitOperationKind::Resync => None,
    }
}

pub(crate) fn criteria_all_satisfied(
    facts: &ClaimFacts,
    evaluations: &[AcceptanceCriterionEvaluation],
) -> bool {
    facts
        .spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| !matches!(criterion.verification, VerificationKind::GitSnapshot { .. }))
        .all(|criterion| {
            evaluations.iter().any(|evaluation| {
                evaluation.id == criterion.id
                    && matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })
            })
        })
}

fn subject_surfaces(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    subject: &EvidenceSubject,
) -> SubjectSurfaces {
    match subject {
        EvidenceSubject::Candidate(id) => facts
            .candidates
            .iter()
            .find(|candidate| &candidate.id == id)
            .map(|candidate| {
                SubjectSurfaces::new(
                    candidate
                        .surfaces(
                            facts
                                .latest_spec
                                .as_ref()
                                .unwrap_or(&facts.spec)
                                .content_digest(),
                        )
                        .surfaces,
                    facts.observed_seq,
                )
            })
            .unwrap_or_else(|| SubjectSurfaces::new(BTreeMap::new(), facts.observed_seq)),
        EvidenceSubject::ShipCandidate(id) => facts
            .ship_candidates
            .iter()
            .find(|ship| &ship.id == id)
            .and_then(|ship| {
                facts
                    .candidates
                    .iter()
                    .find(|candidate| candidate.id == ship.source)
                    .map(|candidate| {
                        SubjectSurfaces::new(
                            ship.surfaces(
                                candidate,
                                facts
                                    .latest_spec
                                    .as_ref()
                                    .unwrap_or(&facts.spec)
                                    .content_digest(),
                            )
                            .surfaces,
                            facts.observed_seq,
                        )
                    })
            })
            .unwrap_or_else(|| SubjectSurfaces::new(BTreeMap::new(), facts.observed_seq)),
        EvidenceSubject::Spec(_) => {
            let _ = reconciled;
            SubjectSurfaces::new(
                BTreeMap::from([(
                    Surface::Spec,
                    facts
                        .latest_spec
                        .as_ref()
                        .unwrap_or(&facts.spec)
                        .content_digest(),
                )]),
                facts.observed_seq,
            )
        }
        EvidenceSubject::CandidatePair { .. } | EvidenceSubject::Plan { .. } => {
            SubjectSurfaces::new(BTreeMap::new(), facts.observed_seq)
        }
    }
}

fn is_integration_criterion(
    facts: &ClaimFacts,
    mapping: Option<&AcceptanceProducer>,
    criterion: &AcceptanceCriterionId,
) -> bool {
    match mapping {
        Some(AcceptanceProducer::Stage(stage_id)) => facts
            .plan
            .as_ref()
            .and_then(|plan| plan.stages.iter().find(|stage| &stage.id == stage_id))
            .and_then(|stage| {
                stage.outputs.iter().find_map(|output| match output {
                    StageOutput::Evidence { gate: output_gate } => Some(output_gate),
                    StageOutput::Candidate | StageOutput::Review | StageOutput::Plan => None,
                })
            })
            .and_then(|gate_id| pinned_gate(facts, gate_id))
            .is_some_and(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree)),
        _ => facts
            .spec
            .acceptance_criteria
            .iter()
            .find(|item| &item.id == criterion)
            .and_then(|item| match &item.verification {
                VerificationKind::MachineGate { gate } => pinned_gate(facts, gate),
                _ => None,
            })
            .is_some_and(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree)),
    }
}

fn pinned_gate<'a>(facts: &'a ClaimFacts, gate_id: &crate::ids::GateId) -> Option<&'a Gate> {
    let pin = facts
        .plan
        .as_ref()?
        .gate_pins
        .iter()
        .find(|pin| &pin.gate == gate_id)?;
    let identity = pin.identity();
    facts.gates.iter().find(|gate| gate.identity() == identity)
}

pub(crate) fn review_is_independent(
    facts: &ClaimFacts,
    subject: &EvidenceSubject,
    evidence: &Evidence,
    requirement: IndependenceRequirement,
) -> bool {
    if requirement == IndependenceRequirement::None {
        return true;
    }
    let Some(candidate_id) = subject_candidate(subject) else {
        return false;
    };
    let Some(candidate) = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == candidate_id)
    else {
        return false;
    };
    let builder_job = candidate_builder_job(candidate, &facts.candidates)
        .and_then(|job_ref| facts.jobs.iter().find(|job| &job.r#ref == job_ref));
    let Some(builder) = builder_job else {
        return false;
    };
    match requirement {
        IndependenceRequirement::None => true,
        IndependenceRequirement::DifferentAgentModel => {
            evidence.provenance.agent_model != builder.agent_model
        }
        IndependenceRequirement::DifferentHarness => {
            evidence.provenance.agent_model.harness != builder.agent_model.harness
        }
    }
}

fn candidate_builder_job<'a>(
    candidate: &'a Candidate,
    candidates: &'a [Candidate],
) -> Option<&'a JobRef> {
    let mut cursor = candidate;
    let mut remaining = None;
    loop {
        match &cursor.lineage.origin {
            CandidateOrigin::JobOutput(job) => return Some(job),
            // M1 既有：Resync／ConflictResolution 沿 parent 追溯 builder；M2 §6.3-4 只是加上 Archive 子代。
            CandidateOrigin::Resync { .. }
            | CandidateOrigin::ConflictResolution { .. }
            | CandidateOrigin::Archive { .. } => {
                let parent = cursor.lineage.parent.as_ref()?;
                cursor = remaining
                    .get_or_insert_with(|| candidates_by_id(candidates))
                    .remove(parent)?;
            }
            CandidateOrigin::ChildOutput(_) | CandidateOrigin::Imported => return None,
        }
    }
}

fn reviewer_pass_count_for_criterion(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    criterion: &crate::spec::AcceptanceCriterion,
    independence: IndependenceRequirement,
    inadmissible: &BTreeSet<EvidenceId>,
) -> usize {
    let reviews =
        reviewer_evidence_for_current_criterion(facts, reconciled, criterion, inadmissible);
    let latest = latest_reviewer_evidence_by_identity(facts, &reviews, Some(criterion));
    let passing = latest
        .into_iter()
        .filter(|evidence| matches!(evidence.verdict, EvidenceVerdict::Pass))
        .cloned()
        .collect::<Vec<_>>();
    crate::projection::independent_review_count(&passing, independence)
}

pub(crate) fn reviewer_pass_count(
    facts: &ClaimFacts,
    independence: IndependenceRequirement,
) -> usize {
    let reconciled = reconcile_from_facts(facts);
    let (inadmissible, _) = pending_result_evidence_admissibility(facts, &reconciled);
    let counts = facts
        .spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| matches!(criterion.verification, VerificationKind::Review { .. }))
        .map(|criterion| {
            reviewer_pass_count_for_criterion(
                facts,
                &reconciled,
                criterion,
                independence,
                &inadmissible,
            )
        })
        .collect::<Vec<_>>();
    // §13.8 m2-adv-17 defines Reviews.satisfied as the lowest per-criterion Pass count.
    counts.into_iter().min().unwrap_or_default()
}

fn latest_conflict_review<'a>(
    facts: &'a ClaimFacts,
    reconciled: &Reconciled,
    resolution: &Candidate,
) -> Option<&'a Evidence> {
    let independence = facts
        .spec
        .acceptance_criteria
        .iter()
        .find_map(|criterion| match criterion.verification {
            VerificationKind::Review { independence } => Some(independence),
            VerificationKind::GitSnapshot { .. } | VerificationKind::MachineGate { .. } => None,
        })
        .unwrap_or(facts.authorization.independence);
    let reviewer_subject = EvidenceSubject::Candidate(resolution.id.clone());
    let reviewer_surfaces = subject_surfaces(facts, reconciled, &reviewer_subject);
    // §13.8 m2-adv-33：衝突修正的 reviewer evidence 與 criterion 評估共用可採過濾：未被本輪
    // pending result 的 admission 否決（admission 要求 Applied 結果，故 origin 有 HistoryOnly
    // 或孤兒結果者必在否決集合內，m2-adv-23）；未接受者由 evidence_applicability 的 NotAccepted 排除。
    let (denied_reviewer_evidence, _) = pending_result_evidence_admissibility(facts, reconciled);
    let reviewer_evidence = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.subject == reviewer_subject
                && !denied_reviewer_evidence.contains(&evidence.id)
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && evidence_applicability(evidence, &reviewer_subject, &reviewer_surfaces, &[])
                    == Applicability::Applicable
                && review_is_independent(facts, &reviewer_subject, evidence, independence)
        })
        .collect::<Vec<_>>();
    let order = evidence_order(facts, &reviewer_evidence);
    reviewer_evidence.into_iter().max_by_key(|item| order(item))
}

fn all_dismissed(dispositions: &[FindingDisposition]) -> bool {
    !dispositions.is_empty()
        && dispositions
            .iter()
            .all(|d| matches!(d, FindingDisposition::Dismissed { .. }))
}

/// 目前 spec 版本下仍有效的裁定，依先後排列。同一筆 finding 只看最後一次回答。
/// 採納新版 spec 後，先前的裁定不再帶入，仍需要的內容應寫進 spec。
pub fn main_agent_rulings(facts: &ClaimFacts) -> Vec<&crate::decision::FindingRulingRecord> {
    let mut decisions = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .collect::<Vec<_>>();
    decisions.sort_by_key(|decision| decision.seq);
    let mut answered = BTreeSet::new();
    let mut rulings = decisions
        .into_iter()
        .rev()
        .take_while(|decision| !matches!(decision.kind, DecisionKind::SpecAdopted { .. }))
        .filter(|decision| {
            decision
                .kind
                .finding_disposition()
                .is_some_and(|(evidence, finding, _)| answered.insert((evidence, finding)))
        })
        .filter_map(|decision| match &decision.kind {
            DecisionKind::FindingRuling(ruling) => Some(ruling),
            _ => None,
        })
        .collect::<Vec<_>>();
    rulings.reverse();
    rulings
}

/// 重新審查只帶這個 candidate 目前仍有效、且主 agent 逐筆確認的處置。
pub fn confirmed_dismissals<'a>(
    facts: &'a ClaimFacts,
    candidate: &CandidateId,
) -> BTreeMap<&'a EvidenceId, Vec<crate::evidence::Finding>> {
    use crate::evidence::Finding;

    let mut confirmed = BTreeMap::new();
    if !facts.decisions.iter().any(|decision| {
        matches!(
            decision.kind.finding_disposition(),
            Some((_, _, FindingDisposition::Dismissed { .. }))
        )
    }) {
        return confirmed;
    }
    let reconciled = reconcile_from_facts(facts);
    let mut collect = |item: &'a Evidence| {
        let EvidenceVerdict::Fail { findings } = &item.verdict else {
            return;
        };
        if item.claim != facts.claim.id || findings.is_empty() {
            return;
        }
        let overrides = findings_with_override(facts, &item.id, findings)
            .map(|(finding, value)| {
                let disposition =
                    value.filter(|d| matches!(d, FindingDisposition::Dismissed { .. }))?;
                Some(Finding {
                    id: finding.id.clone(),
                    disposition: disposition.clone(),
                })
            })
            .collect::<Option<Vec<_>>>();
        if let Some(overrides) = overrides {
            confirmed.insert(&item.id, overrides);
        }
    };
    if reconciled.current_source.as_ref() == Some(candidate) {
        let definitions = check_definitions(facts, &reconciled, None);
        for evaluation in evaluate_criteria(facts, &reconciled, &definitions) {
            if let CriterionVerdict::Failed { evidence, .. } = evaluation.verdict {
                if let Some(item) = facts.evidence.iter().find(|item| {
                    item.id == evidence
                        && matches!(item.producer, EvidenceProducer::Reviewer { .. })
                }) {
                    collect(item);
                }
            }
        }
    } else if let Some(resolution) = facts.candidates.iter().find(|c| {
        &c.id == candidate && matches!(c.lineage.origin, CandidateOrigin::ConflictResolution { .. })
    }) {
        if let Some(item) = latest_conflict_review(facts, &reconciled, resolution) {
            collect(item);
        }
    }
    confirmed
}

// 一個回答只確認同一份 evidence 的一筆 finding。全數確認也不會將 Fail 改為 Pass，
// 仍須在原 candidate 上取得新的審查結果。
fn dismissed_review_producer(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    plan: &Plan,
    evidence: &EvidenceId,
    resolution: Option<&CandidateId>,
) -> Option<Producer> {
    let failed = facts.evidence.iter().find(|item| &item.id == evidence)?;
    let EvidenceVerdict::Fail { findings } = &failed.verdict else {
        return None;
    };
    if let Some((finding, _)) =
        findings_with_override(facts, evidence, findings).find(|(_, value)| value.is_none())
    {
        return Some(Producer::Ask(Question::FindingDisposition {
            evidence: evidence.clone(),
            finding: finding.id.clone(),
        }));
    }
    // 機器 gate 的 Fail 只能由同一 gate 的新結果取代。
    if let EvidenceProducer::Gate { identity } = failed.producer {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.identity() == identity)?;
        let stage = plan.stages.iter().find(|s| {
            s.outputs.contains(&StageOutput::Evidence {
                gate: gate.id.clone(),
            })
        })?;
        return Some(Producer::Stage {
            stage: stage.id.clone(),
            input: preferred_stage_input(stage),
            reason: stage_reason_for_facts(facts, reconciled, &stage.id),
        });
    }
    let stage = comparison_stage(plan)?;
    let reason = match resolution {
        Some(id) if !stage_running_current(facts, reconciled, &stage.id) => {
            ProduceReason::ConflictResolutionReview {
                resolution: id.clone(),
            }
        }
        _ => stage_reason_for_facts(facts, reconciled, &stage.id),
    };
    Some(Producer::Stage {
        stage: stage.id.clone(),
        input: StageInput::CurrentCandidate,
        reason,
    })
}

fn evidence_dispositions(facts: &ClaimFacts, evidence: &Evidence) -> Vec<FindingDisposition> {
    use FindingDisposition::{Dismissed, ReReview, Repair, SpecIssue};

    let EvidenceVerdict::Fail { findings } = &evidence.verdict else {
        return Vec::new();
    };
    let mut dispositions = Vec::with_capacity(findings.len());
    let mut repairs = 0;
    let mut reviews = 0;
    for (finding, value) in findings_with_override(facts, &evidence.id, findings) {
        let disposition = value.unwrap_or(&finding.disposition);
        match disposition {
            Repair => repairs += 1,
            ReReview => reviews += 1,
            SpecIssue => {}
            Dismissed { .. } => dispositions.push(disposition.clone()),
        }
    }
    // 只有 Dismissed 帶理由，須保留相對順序。其餘三類依優先順序補齊。
    let dismissed = dispositions.len();
    dispositions.resize(dismissed + repairs, Repair);
    dispositions.resize(dismissed + repairs + reviews, ReReview);
    dispositions.resize(findings.len(), SpecIssue);
    dispositions.rotate_left(dismissed);
    dispositions
}

fn findings_with_override<'a>(
    facts: &'a ClaimFacts,
    evidence: &'a EvidenceId,
    findings: &'a [crate::evidence::Finding],
) -> impl Iterator<Item = (&'a crate::evidence::Finding, Option<&'a FindingDisposition>)> {
    let changes = facts.decisions.iter().filter_map(move |decision| {
        let (target, finding, disposition) = decision.kind.finding_disposition()?;
        (target == evidence && decision.claim.as_ref() == Some(&facts.claim.id)).then_some((
            finding,
            decision.seq,
            disposition,
        ))
    });
    let mut latest = None;
    findings.iter().enumerate().map(move |(index, finding)| {
        // 第一個未處理的 SpecIssue 就可能結束查找，少量 finding 也不必建立索引。
        let value = if index == 0 || findings.len() <= 16 {
            changes
                .clone()
                .filter(|(id, _, _)| *id == finding.id)
                .max_by_key(|(_, seq, _)| *seq)
                .map(|(_, _, value)| value)
        } else {
            let lookup = latest.get_or_insert_with(|| {
                let mut by_id = BTreeMap::new();
                for (id, seq, disposition) in changes.clone() {
                    let current = by_id.entry(id).or_insert((seq, disposition));
                    // 與 max_by_key 相同，序號相同取最後一筆。
                    if seq >= current.0 {
                        *current = (seq, disposition);
                    }
                }
                by_id
            });
            lookup.get(finding.id.as_str()).map(|(_, value)| *value)
        };
        (finding, value)
    })
}

/// M5 出關 P1（B-06，issue #41）：以 Disposition 回答 `ApproveSpecChange` 時要覆寫的 finding——
/// 套用既有 override 之後仍為 SpecIssue 的第一筆。多筆 spec_issue 逐筆回答。
pub(crate) fn first_spec_issue_finding(
    facts: &ClaimFacts,
    evidence: &EvidenceId,
) -> Option<String> {
    let failed = facts.evidence.iter().find(|value| &value.id == evidence)?;
    let EvidenceVerdict::Fail { findings } = &failed.verdict else {
        return None;
    };
    findings_with_override(facts, evidence, findings)
        .find(|(finding, value)| {
            *value.unwrap_or(&finding.disposition) == FindingDisposition::SpecIssue
        })
        .map(|(finding, _)| finding.id.clone())
}

// ---- M5 掛點（規格 §13.4；WP0 預留空函式，各包實作本體，不改既有行為）----

/// §13.4「子 claim 推導段」：`AcceptanceProducer::ChildClaim` 分支（WP16 實作）。
fn m5_child_claim_producers_hook(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    plan: &Plan,
    name: &ChildName,
) -> Vec<Producer> {
    use crate::child_claim::ChildClaimRefusalReason;

    if let Some(child) = facts.children.iter().find(|child| &child.name == name) {
        let spawned = facts
            .child_spawns
            .iter()
            .any(|spawn| spawn.child == child.id);
        let refusal = if spawned && matches!(&child.closure, Some(Closure::Reject { .. })) {
            Some(ChildClaimRefusalReason::ChildNotDone {
                child: child.id.clone(),
            })
        } else if !spawned
            && (facts.authorization.measurement_freeze.is_some()
                || facts.authorization.child_claim_allowance.is_some())
        {
            Some(ChildClaimRefusalReason::SpawnRecordMissing {
                child: child.id.clone(),
            })
        } else {
            None
        };
        if let Some(reason) = refusal {
            return vec![Producer::Ask(Question::ResolveBlocked(
                BlockedReason::ChildClaim {
                    name: name.clone(),
                    reason,
                },
            ))];
        }
        if spawned {
            // r7c（m5-owner-64，§11.2 第 9 點 (a)）：多子輸入 (i)。integrator stage 宣告的每個子產出都就緒，
            // 才對每個名稱推出相同的 integrator producer（呼叫端以 contains 去重）；部分就緒 → 等未就緒者。
            let stage = integrator_stage(facts, plan);
            let names = stage.map_or_else(
                || vec![name.clone()],
                |stage| integrator_child_names(stage, name),
            );
            let waiting = child_input_readiness(facts, &names)
                .into_iter()
                .flatten()
                .filter_map(|(_, readiness)| readiness.err())
                .collect::<Vec<_>>();
            if !waiting.is_empty() {
                return vec![Producer::WaitChildren(waiting)];
            }
            let Some(stage) = stage else {
                return vec![Producer::Stage {
                    stage: planner_stage(facts).id,
                    input: StageInput::Spec,
                    reason: ProduceReason::Initial,
                }];
            };
            return vec![Producer::Stage {
                stage: stage.id.clone(),
                input: StageInput::ChildOutput(names[0].clone()),
                reason: stage_reason_for_facts(facts, reconciled, &stage.id),
            }];
        }
        if child.closure.is_none() {
            return vec![Producer::WaitChildren(vec![child.id.clone()])];
        }
        let Some(stage) = integrator_stage(facts, plan) else {
            return vec![Producer::Stage {
                stage: planner_stage(facts).id,
                input: StageInput::Spec,
                reason: ProduceReason::Initial,
            }];
        };
        return vec![Producer::Stage {
            stage: stage.id.clone(),
            input: StageInput::ChildOutput(name.clone()),
            reason: stage_reason_for_facts(facts, reconciled, &stage.id),
        }];
    }
    if !facts
        .workflow
        .children
        .iter()
        .any(|child| &child.name == name)
    {
        return vec![Producer::Ask(Question::ResolveBlocked(
            BlockedReason::ChildClaim {
                name: name.clone(),
                reason: ChildClaimRefusalReason::UndeclaredChild,
            },
        ))];
    }
    let declared_child_id = ClaimId::from(name.as_ref());
    let deterministic_child_id = crate::child_claim::child_claim_id(&facts.claim.id, name);
    let authorized = facts.decisions.iter().any(|decision| {
        decision.claim.as_ref() == Some(&facts.claim.id)
            && matches!(
                &decision.kind,
                DecisionKind::ChildClaimAuthorized { child, .. }
                    if child == &declared_child_id || Some(child) == deterministic_child_id.as_ref()
            )
    });
    let allowed = facts
        .authorization
        .child_claim_allowance
        .as_ref()
        .is_some_and(|allowance| allowance.allowed_children.contains(name));
    if authorized || allowed {
        vec![Producer::CreateChild(name.clone())]
    } else {
        vec![Producer::Ask(Question::ApproveChildClaim(name.clone()))]
    }
}

/// r7c（(i)）：驗收標準對到有 spawn 列的子 claim 時，各名稱推出的 producer 相同，只留一個。
fn spawned_child_mapping(
    facts: &ClaimFacts,
    plan: &Plan,
    criterion: &AcceptanceCriterionId,
) -> bool {
    matches!(
        plan.acceptance_mapping.get(criterion),
        Some(AcceptanceProducer::ChildClaim(name))
            if facts.child_spawns.iter().any(|spawn| &spawn.name == name)
    )
}

/// r7c (m5-owner-64): names whose spawned child output the parent's integrator explicitly
/// consumes and whose acceptance criterion is mapped to that child.
fn spawned_integrator_child_names(facts: &ClaimFacts, plan: &Plan) -> Option<Vec<ChildName>> {
    // 兩邊各走一次。相同名稱可對應多條驗收標準，但每個子 claim 只列一次。
    fn intersect(names: &mut Vec<&ChildName>, mut allowed: Vec<&ChildName>) {
        allowed.sort_unstable();
        let mut remaining = allowed.into_iter().peekable();
        names.retain(|name| {
            while remaining.next_if(|item| item < name).is_some() {}
            remaining.peek() == Some(name)
        });
    }

    if facts.child_spawns.is_empty() || plan.acceptance_mapping.is_empty() {
        return None;
    }
    let stage = integrator_stage(facts, plan)?;
    let mut names = stage
        .inputs
        .iter()
        .filter_map(|input| match input {
            StageInput::ChildOutput(name) => Some(name),
            _ => None,
        })
        .collect::<Vec<_>>();
    if names.is_empty() {
        return None;
    }
    names.sort_unstable();
    names.dedup();
    let mapped = plan
        .acceptance_mapping
        .values()
        .filter_map(|producer| match producer {
            AcceptanceProducer::ChildClaim(name) => Some(name),
            _ => None,
        })
        .collect();
    intersect(&mut names, mapped);
    if names.is_empty() {
        return None;
    }
    intersect(
        &mut names,
        facts.child_spawns.iter().map(|spawn| &spawn.name).collect(),
    );
    (!names.is_empty()).then(|| names.into_iter().cloned().collect())
}

/// 驗收標準對到子 claim、成果還沒進入目前 candidate 的名稱。沒有對到子 claim，或有不是由 Core
/// 建立的子 claim 時為 None，走原本的路徑。
fn unintegrated_children<'a>(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    plan: &'a Plan,
) -> Option<BTreeSet<&'a ChildName>> {
    let names: BTreeSet<_> = plan
        .acceptance_mapping
        .values()
        .filter_map(|producer| match producer {
            AcceptanceProducer::ChildClaim(name) => Some(name),
            _ => None,
        })
        .collect();
    let spawned = |child: &ClaimId| facts.child_spawns.iter().any(|spawn| &spawn.child == child);
    if names.is_empty() || !facts.children.iter().all(|child| spawned(&child.id)) {
        return None;
    }
    let integrated = |name: &ChildName| {
        reconciled.current_source.as_ref().is_some_and(|source| {
            parent_child_outputs_integrated(facts, source, std::slice::from_ref(name))
        })
    };
    Some(names.into_iter().filter(|name| !integrated(name)).collect())
}

/// Return true only when every applicable child output occurs in the current source lineage.
fn parent_child_outputs_integrated(
    facts: &ClaimFacts,
    source: &CandidateId,
    names: &[ChildName],
) -> bool {
    let mut integrated = crate::child_claim::child_output_lookup(facts, source);
    names.iter().all(|name| {
        let Some(spawn) = facts.child_spawns.iter().find(|spawn| &spawn.name == name) else {
            return false;
        };
        let Some(child) = facts.children.iter().find(|child| child.id == spawn.child) else {
            return false;
        };
        let output = match &child.closure {
            None => facts.child_outputs.get(&child.id),
            Some(Closure::Done(_)) => child.terminal_candidate.as_ref(),
            Some(Closure::Reject { .. }) => None,
        };
        output.is_some_and(&mut integrated)
    })
}

/// r7c（(i)）：integrator stage 宣告的子產出名稱；`name` 不在宣告中時只有 `name`（N＝1 也走同一路徑）。
fn integrator_child_names(stage: &Stage, name: &ChildName) -> Vec<ChildName> {
    let declared = stage
        .inputs
        .iter()
        .filter_map(|input| match input {
            StageInput::ChildOutput(declared) => Some(declared.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    if declared.contains(name) {
        declared
    } else {
        vec![name.clone()]
    }
}

/// r7c（(i)）：`names` 中任一子 claim 有 spawn 列時為 Some（以 spawn 列為閘門，不以 N≥2）。每個名稱對到
/// 子產出：未結案者取 `child_outputs`、已 Done 者取 terminal candidate；未就緒（含 reject、尚未建立）
/// 為 Err(要等的子 claim)。
fn child_input_readiness(
    facts: &ClaimFacts,
    names: &[ChildName],
) -> Option<Vec<(ChildName, Result<CandidateId, ClaimId>)>> {
    if !names
        .iter()
        .any(|name| facts.child_spawns.iter().any(|spawn| &spawn.name == name))
    {
        return None;
    }
    Some(
        names
            .iter()
            .map(|name| {
                let readiness = match facts.children.iter().find(|child| &child.name == name) {
                    Some(child) => match &child.closure {
                        None => facts.child_outputs.get(&child.id).cloned(),
                        Some(Closure::Done(_)) => child.terminal_candidate.clone(),
                        Some(Closure::Reject { .. }) => None,
                    }
                    .ok_or_else(|| child.id.clone()),
                    None => Err(crate::child_claim::child_claim_id(&facts.claim.id, name)
                        .unwrap_or_else(|| ClaimId::from(name.as_ref()))),
                };
                (name.clone(), readiness)
            })
            .collect(),
    )
}

const TIER_REVIEWER_NOT_HIGHER: &str = "tier：reviewer 未高於 builder";
const TIER_UNKNOWN: &str = "tier：tier 未知";
const TIER_NO_HEADROOM: &str = "tier：無更高 tier 的可用 reviewer";

/// §13.4「tier 過濾」：在獨立性判定之前排除不合格 tier（WP12）。回傳排除原因；`None` 表示通過。
///
/// `Disabled` 維持 M4。reviewer 且輸出含 `Review` 時，builder 取受審 candidate 的 origin job；
/// 找不到 candidate 或 builder job 則 fail-closed（等同 `TierUnknown`，不推定同級）。
/// builder stage 僅在授權、獨立且目前可用的 reviewer 中存在更高 tier 時放行。
fn m5_tier_exclusion(
    facts: &ClaimFacts,
    source: Option<&CandidateId>,
    stage: &Stage,
    model: &AgentModel,
) -> Option<&'static str> {
    // R53: plan review requires an independent model, never reviewer > planner tier.
    // independent() is still enforced by model_independent_for_stage and launch recheck.
    if plan_review::plan_for_stage(facts, &stage.id).is_some() {
        return None;
    }
    let rule = facts.resources.reviewer_tier_rule;
    if rule == crate::capability::ReviewerTierRuleKind::Disabled {
        return None;
    }
    if stage.persona == Persona::Builder {
        let Some(tier_set) = facts.resources.capability_tiers.as_ref() else {
            return Some(TIER_UNKNOWN);
        };
        if crate::capability::tier_of(tier_set, model).is_none() {
            return Some(TIER_UNKNOWN);
        }
        let independence = match (&facts.workflow.kind, &facts.workflow.params) {
            (WorkflowKind::CrossValidation, KindParams::CrossValidation { independence, .. }) => {
                *independence
            }
            _ => facts.authorization.independence,
        };
        let reviewer_candidates = facts
            .authorization
            .allowed_agent_models
            .iter()
            .filter(|reviewer| match independence {
                IndependenceRequirement::None => true,
                IndependenceRequirement::DifferentAgentModel => *reviewer != model,
                IndependenceRequirement::DifferentHarness => reviewer.harness != model.harness,
            })
            .filter(|reviewer| {
                facts.scheduling.as_ref().map_or(true, |policy| {
                    crate::scheduling::policy_eligibility(policy, Persona::Reviewer, reviewer)
                        .is_ok()
                        && !policy
                            .dispatch_disabled_harnesses
                            .contains(&reviewer.harness)
                })
            })
            .filter(|reviewer| m5_reviewer_model_available(facts, &stage.id, reviewer))
            .cloned()
            .collect::<Vec<_>>();
        return if crate::capability::builder_keeps_reviewer_headroom(
            rule,
            facts.resources.capability_tiers.as_ref(),
            model,
            &reviewer_candidates,
        ) {
            None
        } else {
            Some(TIER_NO_HEADROOM)
        };
    }
    if stage.persona != Persona::Reviewer || !stage.outputs.contains(&StageOutput::Review) {
        return None;
    }
    let Some(builder) = m5_review_builder(facts, source) else {
        return Some(TIER_UNKNOWN);
    };
    match crate::capability::reviewer_tier_verdict(
        rule,
        facts.resources.capability_tiers.as_ref(),
        builder,
        model,
    ) {
        crate::capability::ReviewerTierVerdict::Satisfied { .. }
        | crate::capability::ReviewerTierVerdict::NotRequired => None,
        crate::capability::ReviewerTierVerdict::ReviewerNotHigher { .. } => {
            Some(TIER_REVIEWER_NOT_HIGHER)
        }
        crate::capability::ReviewerTierVerdict::TierUnknown { .. } => Some(TIER_UNKNOWN),
    }
}

/// review stage 的 builder：受審 candidate 沿 lineage 追溯到的 origin job agent＋model。
fn m5_review_builder<'a>(
    facts: &'a ClaimFacts,
    source: Option<&CandidateId>,
) -> Option<&'a AgentModel> {
    let source = source?;
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == source)?;
    let job_ref = candidate_builder_job(candidate, &facts.candidates)?;
    facts
        .jobs
        .iter()
        .find(|job| &job.r#ref == job_ref)
        .map(|job| &job.agent_model)
}

/// §10.2 第 3 點：每次選模的 tier 紀錄，寫進 `FallbackTrace.tier`。`Disabled` 不寫（M4 相容）。
/// builder stage 的 `downgraded_from` 只記錄被 headroom 排除、此刻可用且 tier 高於實際選中 builder 的候選；同 tier 取授權順序第一個。
/// 選中者不存在或 tier 未知時沿用既有規則。不可用者（訂閱暫時不可用等，fallback 會記入 skipped）不是「為保留 reviewer 空間而跳過」，不得記為 `downgraded_from`。
fn m5_tier_selection_trace(
    facts: &ClaimFacts,
    source: Option<&CandidateId>,
    stage: &Stage,
    excluded: &[(AgentModel, String)],
    candidates: &[AgentModel],
    selected: Option<&AgentModel>,
) -> Option<crate::capability::TierSelectionTrace> {
    use crate::capability::{ReviewerTierVerdict, TierSelectionTrace};
    let rule = facts.resources.reviewer_tier_rule;
    if rule == crate::capability::ReviewerTierRuleKind::Disabled {
        return None;
    }
    let set = facts.resources.capability_tiers.as_ref();
    let allowed = &facts.authorization.allowed_agent_models;
    let tier_set_revision = set.map(|set| set.revision.clone()).unwrap_or_default();
    if stage.persona == Persona::Builder {
        let selected_builder = selected
            .filter(|model| candidates.contains(model))
            .and_then(|model| set.and_then(|set| crate::capability::tier_of(set, model)));
        let downgraded_from = allowed
            .iter()
            .enumerate()
            .filter(|(_, model)| {
                excluded
                    .iter()
                    .any(|(out, reason)| out == *model && reason == TIER_NO_HEADROOM)
            })
            .filter(|(_, model)| m5_builder_currently_available(facts, &stage.id, model))
            .filter_map(|(_, model)| {
                let tier = set.and_then(|set| crate::capability::tier_of(set, model))?;
                if selected_builder.is_some_and(|selected_tier| tier <= selected_tier) {
                    return None;
                }
                Some((tier, model))
            })
            .fold(
                None,
                |best: Option<(crate::capability::CapabilityTierKind, &AgentModel)>,
                 (tier, model)| {
                    match best {
                        Some((best_tier, _)) if best_tier >= tier => best,
                        _ => Some((tier, model)),
                    }
                },
            )
            .map(|(_, model)| model.clone());
        return Some(TierSelectionTrace {
            tier_set_revision,
            rule,
            builder: None,
            verdict_per_candidate: Vec::new(),
            downgraded_from,
        });
    }
    let review = stage.persona == Persona::Reviewer && stage.outputs.contains(&StageOutput::Review);
    let builder = if review {
        plan_review::plan_for_stage(facts, &stage.id)
            .map(|(_, job)| &job.agent_model)
            .or_else(|| m5_review_builder(facts, source))
    } else {
        None
    };
    let verdict_per_candidate = allowed
        .iter()
        .map(|model| {
            let verdict = match (review, builder) {
                (false, _) => ReviewerTierVerdict::NotRequired,
                (true, Some(builder)) => {
                    crate::capability::reviewer_tier_verdict(rule, set, builder, model)
                }
                (true, None) => ReviewerTierVerdict::TierUnknown {
                    agent_model: model.clone(),
                },
            };
            (model.clone(), verdict)
        })
        .collect();
    Some(TierSelectionTrace {
        tier_set_revision,
        rule,
        builder: builder.cloned(),
        verdict_per_candidate,
        downgraded_from: None,
    })
}

/// `downgraded_from` 用的可用性：與 fallback 記入 skipped 的判定一致。有訂閱紀錄者需 Available／AvailableQuotaUnknown；
/// 無訂閱紀錄者不會被記入 skipped，視為可用；pi 不走訂閱，依 API fallback 條件判定。
fn m5_builder_currently_available(facts: &ClaimFacts, stage: &StageId, model: &AgentModel) -> bool {
    if model.harness == "pi" {
        return m5_reviewer_model_available(facts, stage, model);
    }
    match facts
        .resources
        .subscriptions
        .iter()
        .find(|subscription| &subscription.agent_model == model)
    {
        None => true,
        Some(subscription) => {
            matches!(
                crate::resource::decide_availability_with_quota_gate(
                    subscription,
                    &facts.resources.subscription_reservations,
                    &stage_quota_demand(facts, stage, Persona::Builder),
                )
                .0,
                AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown
            )
        }
    }
}

// 與 reconcile_pending_ready 的排序一致：同 stage 多筆時選 attempt 最小者，
// attempt 相同時以 JobRef 決定順序。
fn stage_ready_job<'a>(facts: &'a ClaimFacts, stage: &StageId) -> Option<&'a Job> {
    facts
        .jobs
        .iter()
        .filter(|job| {
            job.claim == facts.claim.id
                && job.current
                && job.state == JobState::Ready
                && &job.stage == stage
        })
        .min_by(|a, b| {
            a.r#ref
                .attempt
                .cmp(&b.r#ref.attempt)
                .then_with(|| a.r#ref.cmp(&b.r#ref))
        })
}

fn pi_new_job_budget_available(facts: &ClaimFacts, model: &AgentModel) -> bool {
    facts.api_budget_models.as_ref().map_or_else(
        || facts.resources.api_budget_remaining.0 > 0,
        |models| models.contains(&model.model),
    )
}

fn pi_budget_available(facts: &ClaimFacts, stage: &StageId, model: &AgentModel) -> bool {
    pi_new_job_budget_available(facts, model)
        || (facts.scheduling.is_none()
            && stage_ready_job(facts, stage).is_some_and(|job| {
                &job.agent_model == model && facts.api_reserved_jobs.contains(&job.r#ref)
            }))
}

pub(crate) fn stage_quota_demand<'a>(
    facts: &'a ClaimFacts,
    stage: &StageId,
    persona: Persona,
) -> crate::resource::QuotaDemandFacts<'a> {
    let mut demand =
        crate::resource::QuotaDemandFacts::new(facts.resources.reservation_quota_pct_for(persona));
    demand.release = stage_ready_job(facts, stage).map(|job| &job.r#ref);
    demand
}

/// 與 fallback／交易預留共用的可用性：含既有預留與該 persona 的預留比例 Q 之週額度門檻。
/// 既有預留不計入本 claim 在 `stage` 已預留、尚未啟動的 job 自己的預留，與該 stage 自己的額度判斷一致。
fn subscription_gated_available(
    facts: &ClaimFacts,
    stage: &StageId,
    subscription: &crate::resource::SubscriptionAvailability,
    persona: crate::persona::Persona,
) -> bool {
    let mut demand = stage_quota_demand(facts, stage, persona);
    if let Some(policy) = &facts.scheduling {
        demand.max_used_pct = policy.guard_line(&subscription.subscription);
    }
    matches!(
        crate::resource::decide_availability_with_quota_gate(
            subscription,
            &facts.resources.subscription_reservations,
            &demand,
        )
        .0,
        AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown
    )
}

/// reviewer 可用性判定（builder headroom 檢查用）。
///
/// `pi` 不走訂閱，依 API fallback 與 quota 判定。非 `pi` 的 reviewer 若有訂閱紀錄，需
/// `Available`／`AvailableQuotaUnknown` 才算可用；**無訂閱紀錄者視為可用**——discovery 尚未
/// 寫入快照時不把它當成「不可用」，與主派工路徑（`next_step.rs:5224`「resource snapshot
/// unavailable; treating agent as available」）及 `m5_builder_currently_available`（無快照
/// 回 `true`）同語意。這樣 builder 在選模時才不會因 discovery 未落盤而誤判較高 tier reviewer
/// 不可用、把合格 builder 跳過。
/// 檢查既有預留時不計入 `stage` 內 builder job 自己的預留，否則預留會讓自己因缺少 reviewer 被取代。
fn m5_reviewer_model_available(facts: &ClaimFacts, stage: &StageId, model: &AgentModel) -> bool {
    if crate::agent::harness_owner_disabled(facts, &model.harness) {
        return false;
    }
    if model.harness == "pi" {
        return facts.authorization.api_fallback == ApiFallback::AllowedAfterSubscriptions
            && pi_new_job_budget_available(facts, model);
    }
    match facts
        .resources
        .subscriptions
        .iter()
        .find(|subscription| &subscription.agent_model == model)
    {
        None => true,
        Some(subscription) => subscription_gated_available(
            facts,
            stage,
            subscription,
            crate::persona::Persona::Reviewer,
        ),
    }
}

#[cfg(test)]
mod wp12_tier_trace_tests {
    use super::{m5_tier_selection_trace, TIER_NO_HEADROOM};
    use crate::authorization::AgentModel;
    use crate::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    use crate::facts::ClaimFacts;
    use crate::ids::StageId;
    use crate::persona::Persona;
    use crate::plan::{Stage, StageInput, StageOutput};
    use std::collections::BTreeSet;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn model(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.into(),
            model: model.into(),
        }
    }

    #[test]
    fn s16_downgraded_from_ignores_lower_tier_than_selected_builder() {
        let tier1_excluded = model("claude", "tier1-builder");
        let tier2_selected = model("pi", "tier2-builder");
        let entry = |agent_model, tier| ModelCapabilityRecord {
            agent_model,
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "fixture-tier-trace".into(),
        };
        let encoded =
            serde_json::to_value(ClaimFactsBuilder::new("tier-trace-selected-builder").build())
                .expect("encode test facts");
        let mut facts: ClaimFacts = serde_json::from_value(encoded).expect("decode test facts");
        facts.authorization.allowed_agent_models =
            vec![tier1_excluded.clone(), tier2_selected.clone()];
        facts.resources.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
        facts.resources.capability_tiers = Some(CapabilityTierSetRecord {
            revision: "fixture-tier-trace".into(),
            entries: vec![
                entry(tier1_excluded.clone(), CapabilityTierKind::Tier1),
                entry(tier2_selected.clone(), CapabilityTierKind::Tier2),
            ],
        });
        let stage = Stage {
            id: StageId::from("build"),
            persona: Persona::Builder,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Candidate],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        };

        let trace = m5_tier_selection_trace(
            &facts,
            None,
            &stage,
            &[(tier1_excluded, TIER_NO_HEADROOM.to_owned())],
            std::slice::from_ref(&tier2_selected),
            Some(&tier2_selected),
        )
        .expect("enabled tier selection records a trace");

        assert_eq!(trace.downgraded_from, None);
    }
}

#[cfg(test)]
mod b4_fallback_quota_gate_tests {
    use super::{
        m5_builder_currently_available, next_available_model, subscription_gated_available,
    };
    use crate::authorization::AgentModel;
    use crate::facts::ClaimFacts;
    use crate::ids::{JobId, Seq, StageId};
    use crate::job::JobRef;
    use crate::persona::Persona;
    use crate::plan::{Stage, StageInput, StageOutput};
    use crate::resource::{SubscriptionAvailability, SubscriptionReservationRecord};
    use std::collections::BTreeSet;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn model(name: &str) -> AgentModel {
        AgentModel {
            harness: "codex".into(),
            model: name.into(),
        }
    }

    fn sub(name: &str) -> SubscriptionAvailability {
        SubscriptionAvailability {
            subscription: "s1".into(),
            agent_model: model(name),
            weekly_remaining_pct: Some(20),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }
    }

    /// R=20、S=6、builder Q=5 → 預留後剩餘 9 < 10：同訂閱的替代模型也不可被選。
    #[test]
    fn same_subscription_alternative_is_not_selected_when_reservation_would_be_refused() {
        let encoded = serde_json::to_value(ClaimFactsBuilder::new("b4-alt-gate").build())
            .expect("encode test facts");
        let mut facts: ClaimFacts = serde_json::from_value(encoded).expect("decode test facts");
        facts.authorization.allowed_agent_models = vec![model("m1"), model("m2")];
        facts.resources.subscriptions = vec![sub("m1"), sub("m2")];
        facts.resources.subscription_reservations = vec![SubscriptionReservationRecord {
            subscription: "s1".into(),
            job: JobRef {
                job: JobId("other".into()),
                attempt: 1,
            },
            slot: true,
            quota_pct: 6,
            reserved_seq: Seq(1),
            released_seq: None,
        }];
        facts
            .resources
            .reservation_quota_pct
            .insert(Persona::Builder, 5);
        let stage = Stage {
            id: StageId::from("build"),
            persona: Persona::Builder,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Candidate],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        };

        assert_eq!(
            next_available_model(&facts, &model("m1"), &stage, Persona::Builder),
            None
        );
        assert!(!subscription_gated_available(
            &facts,
            &"build".into(),
            &facts.resources.subscriptions[1],
            Persona::Builder
        ));
        assert!(!m5_builder_currently_available(
            &facts,
            &"build".into(),
            &model("m2")
        ));

        facts.resources.subscription_reservations.clear();
        assert_eq!(
            next_available_model(&facts, &model("m1"), &stage, Persona::Builder),
            Some(model("m2"))
        );
    }
}

/// §13.4「實際上限」：資源段（WP7 實作）。§8.2：實際上限＝min（設定，所有 active claim 授權最小值），
/// 逐維計算。`ResourceFacts.concurrency_limits` 由 daemon 以設定與其他 active claim 授權的最小值收斂好，
/// 本 claim 的授權在此再取一次最小值；None 時只看本 claim 授權。pi 的 provider 由 daemon 提供的
/// model 對應判定，與 store 派工交易共用同一份輸入。
fn m5_actual_limit_hook(
    facts: &ClaimFacts,
    model: &AgentModel,
) -> (u32, Option<u32>, Option<(crate::trial::ProviderKind, u32)>) {
    let provider =
        crate::measurement::ProviderClassKind::for_model(model, &facts.resources.provider_of_model)
            .and_then(crate::measurement::ProviderClassKind::provider);
    let (global, per_subscription, per_provider) = crate::measurement::effective_concurrency_limit(
        &[&facts.authorization],
        facts.resources.concurrency_limits.as_ref(),
        Some(model.harness.as_str()),
        provider,
    );
    let per_subscription = per_subscription.map(|limit| {
        let cap = facts
            .resources
            .policy_slot_caps
            .iter()
            .find(|(candidate, _)| candidate == model)
            .map(|(_, slots)| *slots);
        crate::scheduling::cap_subscription_limit(limit, cap)
    });
    (global, per_subscription, provider.zip(per_provider))
}

/// 退回：失敗 evidence 對應的 candidate 是哪個 builder job 產生的。subject 的 candidate（ship candidate
/// 取 source）沿 parent 找到第一個 `accepted.by_job` 有值者，且該 job 是 builder。衝突解法因此是解衝突的
/// job（`candidate_builder_job` 會跳過解法，不能用）；子 claim 或匯入的 candidate 找不到 job。
fn repair_origin_job(facts: &ClaimFacts, evidence: &EvidenceId) -> Option<JobRef> {
    let subject = &facts.evidence.iter().find(|e| &e.id == evidence)?.subject;
    let mut id = match subject {
        EvidenceSubject::Candidate(id) => id.clone(),
        EvidenceSubject::ShipCandidate(ship) => facts
            .ship_candidates
            .iter()
            .find(|s| &s.id == ship)?
            .source
            .clone(),
        _ => return None,
    };
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(id.clone()) {
            return None;
        }
        let candidate = facts.candidates.iter().find(|c| c.id == id)?;
        if let Some(job) = candidate.accepted.as_ref().and_then(|a| a.by_job.as_ref()) {
            return facts
                .jobs
                .iter()
                .find(|j| &j.r#ref == job && j.persona == Persona::Builder)
                .map(|j| j.r#ref.clone());
        }
        id = candidate.lineage.parent.clone()?;
    }
}

/// 因 gate、審查退回而派 builder 時，Initial、Retry、Resync 改為指向原 job 的 SemanticRepair；
/// AlreadyRunning、Reassign 與 job 自己失敗的 SemanticRepair 原樣保留。
fn repair_reason(
    facts: &ClaimFacts,
    evidence: &EvidenceId,
    reason: ProduceReason,
) -> ProduceReason {
    if !matches!(
        reason,
        ProduceReason::Initial | ProduceReason::Retry | ProduceReason::Resync { .. }
    ) {
        return reason;
    }
    repair_origin_job(facts, evidence).map_or(reason, |failed_attempt| {
        ProduceReason::SemanticRepair { failed_attempt }
    })
}

/// 選模用：退回（指向已產生 accepted candidate 的 builder job 的 SemanticRepair，或 IntegrationRepair）
/// 的原 job。直接傳入、指向沒有產生 candidate 的 job 的 SemanticRepair 不算，維持嚴格沿用。
fn repair_origin(facts: &ClaimFacts, reason: &ProduceReason) -> Option<JobRef> {
    match reason {
        ProduceReason::SemanticRepair { failed_attempt } => {
            let produced = facts.candidates.iter().any(|c| {
                c.accepted
                    .as_ref()
                    .and_then(|a| a.by_job.as_ref())
                    .is_some_and(|job| job == failed_attempt)
            });
            let builder = facts
                .jobs
                .iter()
                .any(|j| &j.r#ref == failed_attempt && j.persona == Persona::Builder);
            (produced && builder).then(|| failed_attempt.clone())
        }
        ProduceReason::IntegrationRepair { evidence } => repair_origin_job(facts, evidence),
        _ => None,
    }
}

fn producers_for_criterion(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    plan: &Plan,
    criterion: &crate::spec::AcceptanceCriterion,
    evaluation: &AcceptanceCriterionEvaluation,
) -> Vec<Producer> {
    let Some(mapping) = plan.acceptance_mapping.get(&criterion.id) else {
        return vec![Producer::Stage {
            stage: planner_stage(facts).id,
            input: StageInput::Spec,
            reason: ProduceReason::Initial,
        }];
    };
    match mapping {
        AcceptanceProducer::GitSnapshot(_) => Vec::new(),
        AcceptanceProducer::ChildClaim(name) => {
            m5_child_claim_producers_hook(facts, reconciled, plan, name)
        }
        AcceptanceProducer::Stage(stage_id) => {
            if let CriterionVerdict::Failed {
                evidence,
                dispositions,
            } = &evaluation.verdict
            {
                if dispositions.contains(&FindingDisposition::SpecIssue) {
                    return vec![Producer::Ask(Question::ApproveSpecChange {
                        evidence: evidence.clone(),
                    })];
                }
                if dispositions.contains(&FindingDisposition::ReReview) {
                    if let Some(stage) = review_stage(plan) {
                        return vec![Producer::Stage {
                            stage: stage.id.clone(),
                            input: StageInput::CurrentCandidate,
                            reason: stage_reason_for_facts(facts, reconciled, &stage.id),
                        }];
                    }
                }
                // owner R61（issue #38）：builder 判斷不需修改之後，落到下方的 mapped gate stage 重跑。
                if let Some(stage) = builder_stage(plan)
                    .filter(|_| !gate_rerun_after_unchanged_builder(facts, plan, evidence))
                {
                    return vec![Producer::Stage {
                        stage: stage.id.clone(),
                        input: StageInput::CurrentCandidate,
                        reason: repair_reason(
                            facts,
                            evidence,
                            stage_reason_for_facts(facts, reconciled, &stage.id),
                        ),
                    }];
                }
            }
            let Some(stage) = plan.stages.iter().find(|stage| &stage.id == stage_id) else {
                return vec![Producer::Stage {
                    stage: planner_stage(facts).id,
                    input: StageInput::Spec,
                    reason: ProduceReason::Initial,
                }];
            };
            let stage = if matches!(facts.workflow.params, KindParams::CrossValidation { .. })
                && stage.outputs.contains(&StageOutput::Review)
            {
                let (inadmissible, _) = pending_result_evidence_admissibility(facts, reconciled);
                let reviews = reviewer_evidence_for_current_criterion(
                    facts,
                    reconciled,
                    criterion,
                    &inadmissible,
                );
                crate::plan::producer_stage_ids(&facts.workflow, stage.id.as_ref())
                    .iter()
                    .filter_map(|id| plan.stages.iter().find(|stage| &stage.id == id))
                    .find(|stage| {
                        !reviews.iter().any(|e| {
                            matches!(e.verdict, EvidenceVerdict::Pass)
                                && facts
                                    .jobs
                                    .iter()
                                    .any(|job| job.r#ref == e.origin && job.stage == stage.id)
                        })
                    })
                    .unwrap_or(stage)
            } else {
                stage
            };
            vec![Producer::Stage {
                stage: stage.id.clone(),
                input: preferred_stage_input(stage),
                reason: stage_reason_for_facts(facts, reconciled, &stage.id),
            }]
        }
    }
}

/// integration gate 的 evidence 失敗時要派的 producer（owner R61／issue #38、M5 出關 P9、P10b）。
/// criteria 迴圈的 integration Fail 分支（`gate_stage` 取 AC mapping）與 ship eligibility 的
/// `IntegrationEvidenceFailed`（沒有對應 AC，`gate_stage` 依 evidence 的 gate identity 找）共用：
/// 1. 有 active ship、`gate_stage` 存在，且 builder 判斷不需修改（`gate_rerun_after_unchanged_builder`）
///    → 重跑同一個 ship 的 gate；
/// 2. 否則派 builder：builder stage 仍有在跑的 job（含 process tree 已結束、harvest 尚未收取）時
///    `AlreadyRunning`，等它收取；沒有才以 `IntegrationRepair` 派新的 attempt（受重試上限約束）。
fn integration_failure_producer(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    plan: &Plan,
    evidence: &EvidenceId,
    gate_stage: Option<&Stage>,
) -> Option<Producer> {
    if let Some(stage) = gate_stage.filter(|_| {
        reconciled.active_ship.is_some()
            && gate_rerun_after_unchanged_builder(facts, plan, evidence)
    }) {
        return Some(Producer::Stage {
            stage: stage.id.clone(),
            input: StageInput::ShipCandidate,
            reason: stage_reason_for_facts(facts, reconciled, &stage.id),
        });
    }
    let stage = builder_stage(plan)?;
    let reason = if stage_running_current(facts, reconciled, &stage.id) {
        ProduceReason::AlreadyRunning
    } else {
        ProduceReason::IntegrationRepair {
            evidence: evidence.clone(),
        }
    };
    Some(Producer::Stage {
        stage: stage.id.clone(),
        input: StageInput::ShipCandidate,
        reason,
    })
}

/// M5 出關 P10b（sol 審查 E）：ship eligibility 的 `IntegrationEvidenceFailed`。plan 釘了 ship-required
/// integration gate、卻沒有對應 integration AC 時才到達；gate stage 依失敗 evidence 的 gate identity
/// 找（`integration_stage`），不依賴 AC mapping，其餘與 criteria 迴圈相同。
fn unmapped_gate_failure(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    plan: &Plan,
    evidence: &EvidenceId,
) -> Option<Producer> {
    let gate_stage = facts
        .evidence
        .iter()
        .find(|item| &item.id == evidence)
        .and_then(|failed| match &failed.producer {
            EvidenceProducer::Gate { identity } => integration_stage(plan, facts, *identity),
            _ => None,
        });
    integration_failure_producer(facts, reconciled, plan, evidence, gate_stage)
}

/// 依執行中 job 的原始順序選出第一個符合 stage 的 job 與 attempt。
fn running_job_for_stage<'a>(
    jobs: &[Job],
    running: &'a [JobRef],
    stage: &StageId,
) -> Option<&'a JobRef> {
    let (first, rest) = running.split_at(running.len().min(2));
    let in_stage = |r: &JobRef| {
        jobs.iter()
            .any(|job| &job.r#ref == r && &job.stage == stage)
    };
    if let Some(r) = first.iter().find(|r| in_stage(r)) {
        return Some(r);
    }
    // 少量 job 直接比對。重建的記錄通常已排序，其他輸入仍依原順序選取。
    if rest.len() < 8 || rest.windows(2).any(|pair| pair[0] > pair[1]) {
        return rest.iter().find(|r| in_stage(r));
    }
    // 命中後只需找排在這筆之前的 job，仍以 running 的順序為準。
    let mut earlier = rest;
    for job in jobs
        .iter()
        .filter(|job| &job.stage == stage && job.r#ref >= rest[0])
    {
        if let Ok(pos) = earlier.binary_search(&job.r#ref) {
            if pos == 0 {
                return rest.first();
            }
            earlier = &earlier[..pos];
        }
    }
    rest.get(earlier.len())
}

/// 該 stage 是否有 current、仍 Launched 且輸入仍有效的 job（`reconciled.running_current`）。
/// process tree 已結束但 harvest 尚未收取的 job 仍在其中。
fn stage_running_current(facts: &ClaimFacts, reconciled: &Reconciled, stage: &StageId) -> bool {
    running_job_for_stage(&facts.jobs, &reconciled.running_current, stage).is_some()
}

fn stage_reason_for_facts(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    stage: &StageId,
) -> ProduceReason {
    if stage_running_current(facts, reconciled, stage) {
        return ProduceReason::AlreadyRunning;
    }
    let fallback = match latest_stage_failure(facts, stage) {
        Some((class, failed_attempt))
            if stage_failure_recovery(facts, &class, &failed_attempt) == Recovery::Retry =>
        {
            ProduceReason::Retry
        }
        Some((class, failed_attempt)) if class.recovery() == Recovery::Semantic => {
            ProduceReason::SemanticRepair { failed_attempt }
        }
        Some((class, _)) if class.recovery() == Recovery::Reassign => ProduceReason::Reassign,
        Some((_, _)) | None => ProduceReason::Initial,
    };
    if matches!(fallback, ProduceReason::Initial) {
        if latest_builder_output_not_retained(facts, stage) {
            ProduceReason::Retry
        } else {
            resync_reason_for_stage(facts, stage).unwrap_or(fallback)
        }
    } else {
        fallback
    }
}

/// 修復提示與阻塞回報只使用主 agent 處置後仍須修復的 finding。
pub fn repair_findings<'a>(
    facts: &'a ClaimFacts,
    item: &'a Evidence,
) -> impl Iterator<Item = crate::evidence::Finding> + 'a {
    let findings = match &item.verdict {
        EvidenceVerdict::Fail { findings } => findings.as_slice(),
        _ => &[],
    };
    findings_with_override(facts, &item.id, findings)
        .filter(|(finding, value)| {
            *value.unwrap_or(&finding.disposition) == FindingDisposition::Repair
        })
        .map(|(finding, _)| crate::evidence::Finding {
            id: finding.id.clone(),
            disposition: FindingDisposition::Repair,
        })
}

/// 只有目前失敗且仍待修復的 finding 才能成為阻塞。收取與下一步共用同一項檢查。
pub fn builder_blocker_is_applicable(
    facts: &ClaimFacts,
    job: &Job,
    blocker: &crate::job::BuilderBlockerRecord,
) -> bool {
    blocker_matches_repair(facts, job, blocker, &evaluate_criteria_for_progress(facts))
}

/// 修復只新增 commit、檔案內容與受審的 candidate 相同時，代 builder 回報這則審查意見無法靠改檔解決。
/// gate 失敗另有重跑規則，不在此列。
pub fn unchanged_repair_blocker(
    facts: &ClaimFacts,
    job: &Job,
) -> Option<crate::job::BuilderBlockerRecord> {
    let evaluations = evaluate_criteria_for_progress(facts);
    evaluations
        .iter()
        .filter_map(|evaluation| match &evaluation.verdict {
            CriterionVerdict::Failed { evidence, .. } => {
                facts.evidence.iter().find(|item| &item.id == evidence)
            }
            _ => None,
        })
        .filter(|item| matches!(item.producer, EvidenceProducer::Reviewer { .. }))
        .flat_map(|item| repair_findings(facts, item).map(move |finding| (item, finding)))
        .map(|(item, finding)| crate::job::BuilderBlockerRecord {
            kind: crate::job::BuilderBlockerKind::NotFixableByFileChanges,
            evidence: item.id.clone(),
            finding: finding.id,
            reason: crate::ids::NonEmptyString::new("修復只新增 commit，檔案內容沒有變更")
                .expect("固定文字不為空"),
        })
        .find(|blocker| blocker_matches_repair(facts, job, blocker, &evaluations))
}

fn blocker_matches_repair(
    facts: &ClaimFacts,
    job: &Job,
    blocker: &crate::job::BuilderBlockerRecord,
    evaluations: &[AcceptanceCriterionEvaluation],
) -> bool {
    let Some(stage) = facts.plan.as_ref().and_then(builder_stage) else {
        return false;
    };
    if job.claim != facts.claim.id || job.persona != Persona::Builder || job.stage != stage.id
        || job.stage_contract_digest != stage.contract_digest()
        || !evaluations.iter().any(|evaluation| matches!(
            &evaluation.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == &blocker.evidence
        )) {
        return false;
    }
    let Some(item) = facts
        .evidence
        .iter()
        .find(|item| item.id == blocker.evidence && item.claim == job.claim && item.accepted)
    else {
        return false;
    };
    let same_input = match &item.subject {
        EvidenceSubject::Candidate(id) => job.input.candidate_input.as_ref() == Some(id),
        EvidenceSubject::ShipCandidate(id) => job.input.ship_candidate_input.as_ref() == Some(id),
        _ => false,
    };
    same_input && repair_findings(facts, item).any(|finding| finding.id == blocker.finding)
}

fn builder_blocker_question<'a>(
    facts: &'a ClaimFacts,
    reconciled: &Reconciled,
    evaluations: &[AcceptanceCriterionEvaluation],
) -> Option<(&'a StageId, Question)> {
    let stage = builder_stage(facts.plan.as_ref()?)?;
    let job = facts
        .jobs
        .iter()
        .filter(|job| job.stage == stage.id && job.claim == facts.claim.id)
        .max_by_key(|job| job.r#ref.attempt)?;
    if !job.current || !matches!(job.state, JobState::Terminal { collected: true }) {
        return None;
    }
    let result = reconciled
        .applied_results
        .iter()
        .rev()
        .find(|r| r.binding.job == job.r#ref)?;
    let blocker = result.outcome.builder_blocker()?;
    if !blocker_matches_repair(facts, job, &blocker, evaluations)
        || !facts.decisions.iter().any(|d| {
            matches!(
                &d.kind, DecisionKind::CandidateNotRetained { job: id, .. } if id == &job.r#ref
            )
        })
        || facts.decisions.iter().any(|d| {
            d.claim.as_ref() == Some(&facts.claim.id)
                && d.seq > result.result_seq
                && d.kind
                    .finding_disposition()
                    .is_some_and(|(evidence, finding, _)| {
                        evidence == &blocker.evidence && finding == blocker.finding
                    })
        })
    {
        return None;
    }
    Some((
        &job.stage,
        Question::BuilderBlocker {
            job: job.r#ref.clone(),
            blocker,
        },
    ))
}

/// owner R61（issue #38）：gate 偶發失敗後，builder 判斷不需修改時改派 gate 重跑，不再派 builder。
/// 三項全部成立才重跑：
/// 1. 失敗的 evidence 由 Gate 產生；
/// 2. builder stage 最新 attempt 已結束，最新結果依 harvest 的同一判定（`harvest_acceptance`，含 job 仍為
///    current）是 Applied 且 Completed，並有該 attempt 的 `CandidateNotRetained`（沒有新 commit，或 #40 的
///    相同 tree）；harvest 改判 Failed 或 HistoryOnly 的拒收輸出不算；
/// 3. 該 decision 的序號大於這份 evidence 的 `evidence_seq`；查不到 evidence 序號時 fail-closed。
///
/// gate 再失敗會產生較新的 evidence，條件 3 失效而回到 builder；每次無變更仍計一次 build 重試，
/// 所以 gate 最多跑 1＋retry_limit 次。
fn gate_rerun_after_unchanged_builder(
    facts: &ClaimFacts,
    plan: &Plan,
    evidence: &EvidenceId,
) -> bool {
    let Some(failed) = facts.evidence.iter().find(|value| &value.id == evidence) else {
        return false;
    };
    if !matches!(failed.producer, EvidenceProducer::Gate { .. }) {
        return false;
    }
    let Some(evidence_seq) = facts.evidence_seq.get(evidence) else {
        return false;
    };
    let Some(builder) = builder_stage(plan) else {
        return false;
    };
    let Some(latest) = facts
        .jobs
        .iter()
        .filter(|job| job.stage == builder.id && job.persona == Persona::Builder)
        .max_by_key(|job| job.r#ref.attempt)
    else {
        return false;
    };
    if !matches!(latest.state, JobState::Terminal { .. }) {
        return false;
    }
    let applied_completed = facts
        .pending_results
        .iter()
        .filter(|result| result.binding.job == latest.r#ref)
        .max_by_key(|result| result.result_seq)
        .is_some_and(|result| {
            matches!(result.outcome, JobOutcome::Completed { .. })
                && result.outcome.builder_blocker().is_none()
                && matches!(
                    crate::agent::harvest_acceptance(latest, result),
                    crate::job::ResultAcceptance::Applied
                )
        });
    applied_completed
        && facts.decisions.iter().any(|decision| {
            decision.seq > *evidence_seq
                && matches!(
                    &decision.kind,
                    DecisionKind::CandidateNotRetained { job, .. } if job == &latest.r#ref
                )
        })
}

fn latest_builder_output_not_retained(facts: &ClaimFacts, stage: &StageId) -> bool {
    let Some(latest_builder) = facts
        .jobs
        .iter()
        .filter(|job| job.stage == *stage && job.persona == Persona::Builder)
        .max_by_key(|job| job.r#ref.attempt)
    else {
        return false;
    };
    matches!(latest_builder.state, JobState::Terminal { .. })
        && facts.decisions.iter().any(|decision| {
            matches!(
                &decision.kind,
                DecisionKind::CandidateNotRetained { job, .. }
                    if job == &latest_builder.r#ref
            )
        })
}

fn resync_reason_for_stage(facts: &ClaimFacts, stage_id: &StageId) -> Option<ProduceReason> {
    let plan = facts.plan.as_ref()?;
    let stage = plan.stages.iter().find(|stage| &stage.id == stage_id)?;
    if !stage.inputs.contains(&StageInput::CurrentCandidate) {
        return None;
    }
    let current = current_source_from_facts(facts)?;
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == current)?;
    let CandidateOrigin::Resync { from, .. } = &candidate.lineage.origin else {
        return None;
    };
    let base_sensitive_gate = stage.outputs.iter().any(|output| {
        let StageOutput::Evidence { gate } = output else {
            return false;
        };
        pinned_gate(facts, gate).is_some_and(|gate| gate.evidence_surfaces.contains(&Surface::Base))
    });
    base_sensitive_gate.then(|| ProduceReason::Resync {
        from: from.clone(),
        to: candidate.id.clone(),
    })
}

// 由操作者在失敗後明確修訂本 claim 的授權才可再派。啟動前的修訂、到期還原、
// 自動收窄與補子額度都不算。隔離事故在套用最新授權前就已攔下。
fn explicit_authorization_after(facts: &ClaimFacts, failed_at: Seq) -> bool {
    facts.authorization.version > facts.claim.authorization_version
        && facts.authorization.version == facts.authorization_latest_version
        && !facts.authorization_latest_automatic
        && facts
            .authorization_latest_seq
            .is_some_and(|seq| seq > failed_at)
}

fn latest_stage_failure(facts: &ClaimFacts, stage: &StageId) -> Option<(FailureClass, JobRef)> {
    latest_stage_failure_with_seq(facts, stage).map(|(class, job, _)| (class, job))
}

fn latest_stage_failure_with_seq(
    facts: &ClaimFacts,
    stage: &StageId,
) -> Option<(FailureClass, JobRef, Seq)> {
    if facts.pending_results.is_empty() {
        return None;
    }
    // 同一 job 與 attempt 也可能有不同 stage 的紀錄，先限制 stage 才能保留第一筆。
    let find_job = jobs_by_reference(
        facts.jobs.iter().filter(|job| &job.stage == stage),
        facts.pending_results.len(),
    );
    let latest = facts
        .pending_results
        .iter()
        .filter_map(|result| {
            let job = find_job(&result.binding.job)?;
            let failure = match accept_job_result(job, result) {
                crate::job::ResultAcceptance::Applied => match &result.outcome {
                    JobOutcome::Failed(class) => Some(*class),
                    JobOutcome::Completed { .. } => None,
                },
                crate::job::ResultAcceptance::HistoryOnly(mismatches) => {
                    Some(crate::job::history_only_failure(result, &mismatches)?)
                }
            };
            Some(((job.r#ref.attempt, result.result_seq, &job.r#ref), failure))
        })
        .max_by_key(|(key, _)| *key)?;
    let ((_, seq, job), failure) = latest;
    failure.map(|failure| (failure, job.clone(), seq))
}

// 最大 attempt 可能只是尚無結果的預留 job，不能代表造成本次改派的失敗。
// 只有最近一次失敗的 recovery() 是 Reassign 才回模型；否則（例如改派的 job 逾時）會排除錯的模型。
fn reassign_excluded_model<'a>(facts: &'a ClaimFacts, stage: &Stage) -> Option<&'a AgentModel> {
    let (class, failed) = latest_stage_failure(facts, &stage.id)?;
    if class.recovery() != Recovery::Reassign {
        return None;
    }
    let failed_model = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == failed)
        .map(|job| &job.agent_model)?;
    if facts.scheduling.is_some()
        && matches!(
            class,
            FailureClass::WeeklyQuotaLow | FailureClass::WeeklyQuotaExhausted
        )
    {
        // 額度失敗有新的可用性可查。模型恢復後若是唯一候選就能接回來，
        // 但其他模型恢復時不得因此取代已預留的 job。
        if crate::job::frozen_ready_job(facts, &stage.id)
            .is_some_and(|job| &job.agent_model == failed_model)
        {
            return None;
        }
        // 訂閱候選沿用完整策略檢查；API 也須能實際派工才算替代候選。
        let (candidates, _) = scheduling_candidates_from(
            facts,
            stage,
            stage.persona,
            &ProduceReason::Reassign,
            None,
        )?;
        if candidates
            .iter()
            .filter(|c| c.eligible)
            .map(|c| &c.agent_model)
            .eq([failed_model])
            && !facts
                .authorization
                .allowed_agent_models
                .iter()
                .any(|model| {
                    model.harness == "pi"
                        && model_ineligible(facts, stage, model).is_none()
                        && resource_capacity_wait(facts, model, &mut Vec::new()).is_none()
                })
        {
            return None;
        }
    }
    // 沒有其他授權模型能接這個 stage 時不排除失敗的模型，否則只會停在 NoEligibleAgentModel。
    // 其他失敗不依暫時的額度、限流、登入與格數放寬，避免立刻重派剛失敗的模型
    // （model_independent_for_stage 內的 reviewer 保留檢查會看 reviewer 的額度，沿用不改）。
    let other_can_take = facts
        .authorization
        .allowed_agent_models
        .iter()
        .any(|model| model != failed_model && model_ineligible(facts, stage, model).is_none());
    other_can_take.then_some(failed_model)
}

const RETRY_MODEL_CHOSEN: &str = "重試用完後已指定其他模型";

/// 重試用完後可以改用的模型：授權名單內、符合這個 stage 的資格，且不是最近一次使用的模型。
pub fn retry_models(facts: &ClaimFacts, stage: &StageId) -> Vec<AgentModel> {
    let Some(stage) = plan_review::stage_definition(facts, stage) else {
        return Vec::new();
    };
    // 先前指定的模型只限制派工，不限制這次可以選哪個。
    let mut open = facts.clone();
    open.authorization = crate::child_claim::effective_authorization(facts).clone();
    open.latest_authorization = None;
    open.decisions
        .retain(|decision| !crate::retry::is_grant(&decision.kind));
    let last = facts
        .jobs
        .iter()
        .filter(|job| job.stage == stage.id)
        .max_by_key(|job| job.r#ref.attempt)
        .map(|job| &job.agent_model);
    open.authorization
        .allowed_agent_models
        .iter()
        .filter(|model| Some(*model) != last && model_ineligible(&open, &stage, model).is_none())
        .cloned()
        .collect()
}

/// 模型不能接這個 stage 的資格原因（owner 停用、獨立性與 tier、策略、停派、pi 的 API 授權與預算）。
/// 不看額度、限流、登入與格數；`reassign_excluded_model` 與退回的原模型判斷共用。
fn model_ineligible(facts: &ClaimFacts, stage: &Stage, model: &AgentModel) -> Option<&'static str> {
    if crate::retry::model(facts, &stage.id).is_some_and(|chosen| &chosen != model) {
        return Some(RETRY_MODEL_CHOSEN);
    }
    if crate::agent::harness_owner_disabled(facts, &model.harness) {
        return Some("owner 停用");
    }
    let source = current_source_from_facts(facts);
    if !model_independent_for_stage(facts, source.as_ref(), stage, model) {
        return Some("tier 或獨立性不允許");
    }
    if let Some(policy) = facts.scheduling.as_ref() {
        if crate::scheduling::policy_eligibility(policy, stage.persona, model).is_err() {
            return Some("策略不允許");
        }
        if policy.dispatch_disabled_harnesses.contains(&model.harness) {
            return Some("停派");
        }
    }
    if model.harness == "pi"
        && !(facts.authorization.api_fallback == ApiFallback::AllowedAfterSubscriptions
            && pi_budget_available(facts, &stage.id, model))
    {
        return Some("pi 沒有 API 授權或預算");
    }
    None
}

/// 退回的原模型不能用的原因；能用回 None。除 `model_ineligible` 外看授權與額度（先忽略限流）：
/// 週額度過低或用盡、預留下限、守門線、5 小時用盡、登入失效、CLI 不存在。滿格與限流不算。
fn repair_model_unusable(
    facts: &ClaimFacts,
    stage: &Stage,
    model: &AgentModel,
) -> Option<&'static str> {
    if !facts.authorization.allowed_agent_models.contains(model) {
        return Some("未授權");
    }
    if let Some(why) = model_ineligible(facts, stage, model) {
        return Some(why);
    }
    if model.harness == "pi" {
        return None;
    }
    let mut subscription = facts
        .resources
        .subscriptions
        .iter()
        .find(|s| s.agent_model == *model)?
        .clone();
    subscription.rate_limited_retry_after_secs = None;
    let mut demand = stage_quota_demand(facts, &stage.id, stage.persona);
    if let Some(policy) = facts.scheduling.as_ref() {
        demand.max_used_pct = policy.guard_line(&subscription.subscription);
    }
    match crate::resource::decide_availability_with_quota_gate(
        &subscription,
        &facts.resources.subscription_reservations,
        &demand,
    )
    .0
    {
        AvailabilityDecision::SkipToNext => Some("週額度過低、用盡，或低於預留下限、到守門線"),
        AvailabilityDecision::TemporarilyUnavailable => Some("5 小時額度用盡"),
        AvailabilityDecision::UnavailableDoctor => Some("登入失效或 CLI 不存在"),
        _ => None,
    }
}

fn reassign_exclusion_text(why: Option<&str>) -> String {
    match why {
        Some(why) => format!("Reassign：原模型不能用（{why}）"),
        None => "Reassign：排除前次模型".to_owned(),
    }
}

/// 選模的結果：原因，與改派時要排除的模型、要沿用的已預留模型。
struct ModelSelection {
    reason: ProduceReason,
    reassign_from: Option<AgentModel>,
    /// 改派後已預留的 job 的模型：原模型恢復後仍沿用。
    keep: Option<AgentModel>,
    /// 退回改派時，原模型不能用的原因。
    why: Option<&'static str>,
}

impl ModelSelection {
    fn plain(reason: ProduceReason) -> Self {
        Self {
            reason,
            reassign_from: None,
            keep: None,
            why: None,
        }
    }
}

/// 選模用的原因：producer 的原因固定（例如 planner 的 Initial）時，也依最新失敗改派或沿用模型。
/// 只換選模判斷與選模紀錄；producer、AuthorizedProducer 的 reason 與輸入清單仍用推導的原因。
/// 最近一次失敗是 Reassign 或 Semantic 時依該失敗；否則退回（見 `repair_origin`）時，原模型能用就沿用
/// （SemanticRepair 指向原 job），不能用就改派（Reassign，原模型不列入候選）。
fn model_selection_reason(
    facts: &ClaimFacts,
    stage: &Stage,
    reason: &ProduceReason,
) -> ModelSelection {
    if *reason == ProduceReason::AlreadyRunning {
        return ModelSelection::plain(reason.clone());
    }
    match latest_stage_failure(facts, &stage.id) {
        Some((class, _)) if class.recovery() == Recovery::Reassign => {
            let reassign_from = reassign_excluded_model(facts, stage).cloned();
            return ModelSelection {
                reassign_from,
                ..ModelSelection::plain(ProduceReason::Reassign)
            };
        }
        Some((class, failed_attempt)) if class.recovery() == Recovery::Semantic => {
            let failed = facts.jobs.iter().find(|job| job.r#ref == failed_attempt);
            if let (Some(chosen), Some(failed)) = (crate::retry::model(facts, &stage.id), failed) {
                if chosen != failed.agent_model {
                    return ModelSelection {
                        reassign_from: Some(failed.agent_model.clone()),
                        why: Some(RETRY_MODEL_CHOSEN),
                        ..ModelSelection::plain(ProduceReason::Reassign)
                    };
                }
            }
            return ModelSelection::plain(ProduceReason::SemanticRepair { failed_attempt });
        }
        _ => {}
    }
    let Some(origin) = repair_origin(facts, reason) else {
        return ModelSelection::plain(reason.clone());
    };
    let Some(origin_model) = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == origin)
        .map(|job| job.agent_model.clone())
    else {
        return ModelSelection::plain(reason.clone());
    };
    // 改派後已預留（含 launch pending）的 job：原模型恢復後仍沿用；它自己不能用，或預留後策略、
    // 授權改變（ready_reselect_reason）時照既有規則重選。
    let reserved = facts
        .jobs
        .iter()
        .filter(|job| {
            job.stage == stage.id
                && job.current
                && job.state == JobState::Ready
                && !job.agent_model.is_local_gate()
                && job.agent_model != origin_model
                && crate::job::ready_reselect_reason(facts, job).is_none()
                && (repair_model_unusable(facts, stage, &job.agent_model).is_none()
                    || frozen_ready_model(
                        facts,
                        stage,
                        stage.persona,
                        &ProduceReason::Reassign,
                        Some(&origin_model),
                    ) == Some(job.agent_model.clone()))
        })
        .min_by(|a, b| {
            a.r#ref
                .attempt
                .cmp(&b.r#ref.attempt)
                .then_with(|| a.r#ref.cmp(&b.r#ref))
        });
    let why = repair_model_unusable(facts, stage, &origin_model);
    if let Some(job) = reserved {
        return ModelSelection {
            reason: ProduceReason::Reassign,
            reassign_from: Some(origin_model),
            keep: Some(job.agent_model.clone()),
            why,
        };
    }
    match why {
        None => ModelSelection::plain(ProduceReason::SemanticRepair {
            failed_attempt: origin,
        }),
        Some(_) => ModelSelection {
            reason: ProduceReason::Reassign,
            reassign_from: Some(origin_model),
            keep: None,
            why,
        },
    }
}

/// Core 在 provider 冷卻時要等待而不改派的模型：推導出來的選模原因是退回的 SemanticRepair
/// （原模型能用、還沒改派）時，原 job 的模型；授權取 `effective_authorization`，與推導一致。
pub fn repair_kept_model(facts: &ClaimFacts, step: &NextStep) -> Option<AgentModel> {
    let allowed = &crate::child_claim::effective_authorization(facts).allowed_agent_models;
    step.selection_traces.values().find_map(|trace| {
        let Some(ProduceReason::SemanticRepair { failed_attempt }) = &trace.reason else {
            return None;
        };
        repair_origin(
            facts,
            &ProduceReason::SemanticRepair {
                failed_attempt: failed_attempt.clone(),
            },
        )?;
        facts
            .jobs
            .iter()
            .find(|job| &job.r#ref == failed_attempt)
            .map(|job| job.agent_model.clone())
            .filter(|model| allowed.contains(model))
    })
}

fn stage_failure_recovery(
    facts: &ClaimFacts,
    class: &FailureClass,
    failed_attempt: &JobRef,
) -> Recovery {
    if *class == FailureClass::Sandbox && facts.isolation_retried_attempts.contains(failed_attempt)
    {
        Recovery::Retry
    } else {
        class.recovery()
    }
}

fn planner_stage(facts: &ClaimFacts) -> Stage {
    facts
        .plan
        .as_ref()
        .and_then(|plan| {
            plan.stages.iter().find(|stage| {
                stage.persona == Persona::Planner && stage.outputs.contains(&StageOutput::Plan)
            })
        })
        .cloned()
        .unwrap_or_else(|| bootstrap_stage(StageId::from(StageId::PLANNING)))
}

fn bootstrap_stage(id: StageId) -> Stage {
    Stage {
        id,
        persona: Persona::Planner,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Plan],
        required_skill_digests: Default::default(),
        required_skill_names: Default::default(),
    }
}

/// Core 派工與 daemon launch 共用的 ReadyJob stage 解析（唯一來源；m3-wp10-r2-rulings）。
///
/// - plan 內有同名 stage → 該 stage（clone）。`planning` 只承認 planner（與 `planner_stage` 同一判準），
///   否則 plan 內非 planner 的同名 stage 會冒充推導出的 bootstrap planner。
/// - `stage_id` 為 `planning`，且 plan 缺失、無效（`check_definitions` 的 PlanMissing／PlanInvalid／
///   PlanStale）或沒有 planner stage → `bootstrap_stage`。
/// - 其他 → None。
pub fn stage_for_ready_job(facts: &ClaimFacts, stage_id: &StageId) -> Option<Stage> {
    if let Some((plan, _)) = plan_review::plan_for_stage(facts, stage_id) {
        return Some(plan_review::review_stage(&plan));
    }
    let planning = stage_id.0 == StageId::PLANNING;
    let is_planner = |stage: &Stage| {
        stage.persona == Persona::Planner && stage.outputs.contains(&StageOutput::Plan)
    };
    if let Some(stage) = facts.plan.as_ref().and_then(|plan| {
        plan.stages
            .iter()
            .find(|stage| &stage.id == stage_id && (!planning || is_planner(stage)))
    }) {
        return Some(stage.clone());
    }
    let bootstrap = planning
        && match facts.plan.as_ref() {
            None => true,
            Some(plan) => {
                !plan.stages.iter().any(is_planner) || {
                    let reconciled = reconcile_from_facts(facts);
                    check_definitions(facts, &reconciled, None)
                        .problems
                        .iter()
                        .any(|problem| {
                            matches!(
                                problem,
                                DefinitionProblem::PlanMissing
                                    | DefinitionProblem::PlanInvalid
                                    | DefinitionProblem::PlanStale
                            )
                        })
                }
            }
        };
    bootstrap.then(|| bootstrap_stage(stage_id.clone()))
}

fn builder_stage(plan: &Plan) -> Option<&Stage> {
    plan.stages.iter().find(|stage| {
        stage.persona == Persona::Builder && stage.outputs.contains(&StageOutput::Candidate)
    })
}

fn review_stage(plan: &Plan) -> Option<&Stage> {
    plan.stages.iter().find(|stage| {
        stage.persona == Persona::Reviewer
            && (stage.outputs.contains(&StageOutput::Review)
                || stage
                    .outputs
                    .iter()
                    .any(|output| matches!(output, StageOutput::Evidence { .. })))
    })
}

fn comparison_stage(plan: &Plan) -> Option<&Stage> {
    plan.stages.iter().find(|stage| {
        stage.persona == Persona::Reviewer && stage.outputs.contains(&StageOutput::Review)
    })
}

fn mapped_stage<'a>(plan: &'a Plan, criterion: &AcceptanceCriterionId) -> Option<&'a Stage> {
    let AcceptanceProducer::Stage(stage) = plan.acceptance_mapping.get(criterion)? else {
        return None;
    };
    plan.stages.iter().find(|candidate| &candidate.id == stage)
}

/// 子 claim 的成果全部整合後，對到子 claim 的標準改由父 claim 的同名 gate stage 驗收。
fn with_children_verified_by_gate(facts: &ClaimFacts, plan: &Plan) -> Plan {
    let mut plan = plan.clone();
    for criterion in &facts.spec.acceptance_criteria {
        let (
            Some(producer @ AcceptanceProducer::ChildClaim(_)),
            VerificationKind::MachineGate { gate },
        ) = (
            plan.acceptance_mapping.get_mut(&criterion.id),
            &criterion.verification,
        )
        else {
            continue;
        };
        let stage = plan.stages.iter().find(|stage| {
            stage
                .outputs
                .iter()
                .any(|output| matches!(output, StageOutput::Evidence { gate: id } if id == gate))
        });
        if let Some(stage) = stage {
            *producer = AcceptanceProducer::Stage(stage.id.clone());
        }
    }
    plan
}

fn integrator_stage<'a>(facts: &'a ClaimFacts, plan: &'a Plan) -> Option<&'a Stage> {
    let role = match &facts.workflow.params {
        crate::workflow::KindParams::MultiProducerIntegrate { integrator } => integrator,
        _ => return builder_stage(plan),
    };
    plan.stages.iter().find(|stage| stage.id.0 == *role)
}

fn integration_stage<'a>(
    plan: &'a Plan,
    facts: &ClaimFacts,
    gate: GateIdentity,
) -> Option<&'a Stage> {
    let gate_id = facts
        .gates
        .iter()
        .find(|candidate| candidate.identity() == gate)
        .map(|candidate| candidate.id.clone());
    plan.stages.iter().find(|stage| {
        stage.inputs.contains(&StageInput::ShipCandidate)
            && stage.outputs.iter().any(|output| match output {
                StageOutput::Evidence { gate } => gate_id.as_ref().map_or(true, |id| id == gate),
                StageOutput::Candidate | StageOutput::Review | StageOutput::Plan => false,
            })
    })
}

fn integration_stage_for_any(plan: &Plan) -> Option<&Stage> {
    plan.stages.iter().find(|stage| {
        stage.inputs.contains(&StageInput::ShipCandidate)
            && stage
                .outputs
                .iter()
                .any(|output| matches!(output, StageOutput::Evidence { .. }))
    })
}

fn preferred_stage_input(stage: &Stage) -> StageInput {
    stage
        .inputs
        .iter()
        .find(|input| matches!(input, StageInput::ShipCandidate))
        .or_else(|| {
            stage
                .inputs
                .iter()
                .find(|input| matches!(input, StageInput::CurrentCandidate))
        })
        .or_else(|| {
            stage
                .inputs
                .iter()
                .find(|input| matches!(input, StageInput::ChildOutput(_)))
        })
        .or_else(|| stage.inputs.first())
        .cloned()
        .unwrap_or(StageInput::Spec)
}

fn source_identity<'a>(
    facts: &'a ClaimFacts,
    source: &CandidateId,
) -> Option<&'a CandidateIdentity> {
    facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == source)
        .map(|candidate| &candidate.identity)
}

/// Why a ship candidate cannot be formed from the current source right now.
enum ShipSourceUnavailable {
    /// The history query completed and found no commit for the candidate identity.
    Missing,
    /// The history query itself failed (git subprocess or parsing). No verdict about the
    /// candidate; the next tick retries.
    QueryFailed(String),
}

/// R102-F20: a failed query waits for the next tick (`WaitQueueTurn`, rendered as the existing
/// merge-queue wait) with a diagnostic; only a completed query with no match keeps the
/// deterministic "unavailable" diagnostic that can end in `NoLegalPath`.
fn note_ship_source_unavailable(
    unavailable: ShipSourceUnavailable,
    missing_message: &str,
    producers: &mut Vec<Producer>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match unavailable {
        ShipSourceUnavailable::Missing => {
            diagnostics.push(Diagnostic::ResourcePolicy(missing_message.into()));
        }
        ShipSourceUnavailable::QueryFailed(error) => {
            diagnostics.push(Diagnostic::ResourcePolicy(format!(
                "git history query failed; retrying on the next tick: {error}"
            )));
            producers.push(Producer::WaitQueueTurn);
        }
    }
}

fn form_ship_producer(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    git: &dyn GitHistoryPort,
    source: &CandidateId,
) -> Result<Producer, ShipSourceUnavailable> {
    let source_commit = match source_identity(facts, source)
        .map(|identity| git.commit_of_candidate_checked(identity))
    {
        Some(Ok(Some(commit))) => commit,
        Some(Err(error)) => return Err(ShipSourceUnavailable::QueryFailed(error)),
        Some(Ok(None)) | None => return Err(ShipSourceUnavailable::Missing),
    };
    Ok(Producer::Git(GitOperationIntent::FormShipCandidate {
        source: source.clone(),
        source_commit,
        target: TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: reconciled.current_tip.clone(),
        },
        strategy: facts
            .plan
            .as_ref()
            .map_or(MergeStrategy::MergeCommit, |plan| plan.merge_strategy),
    }))
}

fn input_manifest(
    facts: &ClaimFacts,
    stage: &Stage,
    stage_input: &StageInput,
    reconciled: &Reconciled,
) -> Result<InputManifest, crate::ids::DomainError> {
    let snapshot = facts.snapshots.get(&SnapshotKind::SkillList);
    let empty = crate::skill::SkillListSnapshot {
        entries: Vec::new(),
        scanned_seq: facts.observed_seq,
        source: None,
    };
    let (list, list_digest) = match snapshot.map(|snapshot| &snapshot.body) {
        Some(SnapshotBody::SkillList(list)) => (list, list.list_digest()),
        _ => (&empty, Digest::of("missing-skill-list")),
    };
    // r7c（(i)）：spawned 子 claim 的子產出經 child_inputs（integrator stage 宣告的全部名稱），
    // candidate_input＝None；無 spawn 列的 legacy 照舊取該子 claim 的 terminal candidate。
    let child_inputs = match stage_input {
        StageInput::ChildOutput(name) => {
            child_input_readiness(facts, &integrator_child_names(stage, name))
        }
        StageInput::Spec | StageInput::CurrentCandidate | StageInput::ShipCandidate => None,
    };
    let candidate_input = match stage_input {
        StageInput::ChildOutput(_) if child_inputs.is_some() => None,
        StageInput::ChildOutput(name) => facts
            .children
            .iter()
            .find(|child| &child.name == name)
            .and_then(|child| child.terminal_candidate.clone()),
        StageInput::Spec => None,
        // 重解衝突也從原 candidate 開始，和 expected_build、lineage 一致，否則產出不會被收下。
        StageInput::ShipCandidate => match &reconciled.active_ship {
            Some(ship) if ship.conflict.is_some() => Some(ship.source.clone()),
            _ => reconciled.current_source.clone(),
        },
        StageInput::CurrentCandidate => reconciled.current_source.clone(),
    };
    let ship_candidate_input = if matches!(stage_input, StageInput::ShipCandidate) {
        reconciled.active_ship.as_ref().map(|ship| ship.id.clone())
    } else {
        None
    };
    // §13.8 wp5-dev-13：名稱解析用最新清單，舊 digest 不在清單且 stage 有名稱宣告 → 退休（新 job 用新 digest）。
    let required_skill_digests =
        stage_required_skill_digests_with_adopted(stage, list, facts.adopted_skill_list.as_ref())?;
    let expected_build = match stage_input {
        StageInput::Spec => None,
        StageInput::CurrentCandidate | StageInput::ChildOutput(_) => candidate_input
            .as_ref()
            .and_then(|id| {
                facts
                    .candidates
                    .iter()
                    .find(|candidate| &candidate.id == id)
            })
            .map(|candidate| BuildId::of_candidate(&candidate.identity)),
        StageInput::ShipCandidate => reconciled.active_ship.as_ref().and_then(|ship| {
            if ship.conflict.is_some() || !crate::worktree::stage_checks_out_ship_tree(stage) {
                facts
                    .candidates
                    .iter()
                    .find(|candidate| candidate.id == ship.source)
                    .and_then(|candidate| match &candidate.identity {
                        CandidateIdentity::Git { tree, .. } => {
                            Some(BuildId::of_integration_tree(tree))
                        }
                        CandidateIdentity::Blob { .. } => None,
                    })
            } else {
                Some(BuildId::of_integration_tree(&ship.result_tree))
            }
        }),
    };
    let seed_inputs = plan_review::stage_seeds(facts, &stage.id)
        .unwrap_or_else(|| stage_seed_inputs(facts, stage));
    let manifest = InputManifest {
        skill_list_digest: list_digest,
        required_skill_digests,
        seed_inputs,
        candidate_input,
        ship_candidate_input,
        memory_bundle: None,
        expected_build,
        child_inputs: child_inputs
            .into_iter()
            .flatten()
            .filter_map(|(name, readiness)| Some((name, readiness.ok()?)))
            .collect(),
    };
    let manifest = InputManifest::new(manifest, list)?;
    crate::job::input_manifest_covers_stage_with_adopted(
        &manifest,
        stage,
        list,
        facts.adopted_skill_list.as_ref(),
    )?;
    Ok(manifest)
}

fn stage_seed_inputs(facts: &ClaimFacts, stage: &Stage) -> BTreeMap<String, Digest> {
    match (&facts.workflow.kind, &facts.workflow.params) {
        (WorkflowKind::GenerateSelect, KindParams::GenerateSelect { selection, .. })
            if stage.id.0 == selection.selector =>
        {
            candidates_current_for_facts(facts, &agent_model_contract_violation_jobs(facts))
                .into_iter()
                .map(|candidate| {
                    let build = BuildId::of_candidate(&candidate.identity);
                    (candidate.id.0.clone(), build.0)
                })
                .collect()
        }
        (WorkflowKind::CompareTournament, KindParams::CompareTournament { comparisons })
            if facts
                .plan
                .as_ref()
                .and_then(comparison_stage)
                .is_some_and(|review| review.id == stage.id) =>
        {
            let candidates =
                candidates_current_for_facts(facts, &agent_model_contract_violation_jobs(facts));
            let (_, missing, _) = comparison_schedule_state(facts, &candidates, *comparisons);
            let Some((left, right)) = missing else {
                return BTreeMap::new();
            };
            [("left", left), ("right", right)]
                .into_iter()
                .filter_map(|(key, id)| {
                    let candidate = facts
                        .candidates
                        .iter()
                        .find(|candidate| candidate.id == id)?;
                    Some((key.to_owned(), BuildId::of_candidate(&candidate.identity).0))
                })
                .collect()
        }
        _ => BTreeMap::new(),
    }
}

fn stage_persona(facts: &ClaimFacts, stage: &StageId) -> Persona {
    if plan_review::plan_for_stage(facts, stage).is_some() {
        return Persona::Reviewer;
    }
    facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|candidate| &candidate.id == stage))
        .map_or(Persona::Planner, |stage| stage.persona)
}

fn api_lane_pi(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    stage: &Stage,
    reassign_from: Option<&AgentModel>,
    semantic_model: Option<&AgentModel>,
) -> Option<AgentModel> {
    if facts.authorization.api_fallback != ApiFallback::AllowedAfterSubscriptions {
        return None;
    }
    facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| {
            model.harness == "pi"
                && pi_budget_available(facts, &stage.id, model)
                && reassign_from != Some(*model)
                && semantic_model.map_or(true, |previous| *model == previous)
                && model_independent(facts, reconciled, stage, model)
        })
        .cloned()
}

/// 策略啟用時，依授權順序計算訂閱候選；呼叫端決定何時採用結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulingCandidateRecord {
    pub agent_model: AgentModel,
    pub eligible: bool,
    pub availability: AvailabilityDecision,
    pub reasons: Vec<crate::scheduling::SelectionReasonRecord>,
    pub diagnostic: Option<String>,
}

/// 回傳授權候選及策略中未授權模型的紀錄；沒有啟用策略時回傳 None。
pub fn scheduling_candidates(
    facts: &ClaimFacts,
    stage: &Stage,
    persona: Persona,
    reason: &ProduceReason,
) -> Option<(
    Vec<SchedulingCandidateRecord>,
    Vec<crate::scheduling::SelectionReasonRecord>,
)> {
    let reassign_from = match reason {
        ProduceReason::Reassign => reassign_excluded_model(facts, stage),
        _ => None,
    };
    scheduling_candidates_from(facts, stage, persona, reason, reassign_from)
}

/// `reassign_from`：改派時排除的模型（退回改派不是 job 失敗，不能由失敗紀錄推得）。
fn scheduling_candidates_from(
    facts: &ClaimFacts,
    stage: &Stage,
    persona: Persona,
    reason: &ProduceReason,
    reassign_from: Option<&AgentModel>,
) -> Option<(
    Vec<SchedulingCandidateRecord>,
    Vec<crate::scheduling::SelectionReasonRecord>,
)> {
    use crate::resource::{QuotaGateOutcome, QuotaRefusalKind};
    use crate::scheduling::{
        policy_eligibility, SelectionReasonKind as Kind, SelectionReasonRecord,
    };
    let scheduling = facts.scheduling.as_ref()?;
    let reconciled = reconcile_from_facts(facts);
    let previous = match reason {
        ProduceReason::Reassign => reassign_from,
        ProduceReason::SemanticRepair { failed_attempt } => facts
            .jobs
            .iter()
            .find(|job| &job.r#ref == failed_attempt)
            .map(|job| &job.agent_model),
        _ => None,
    };
    let mut candidates = Vec::new();
    for model in facts
        .authorization
        .allowed_agent_models
        .iter()
        .filter(|model| model.harness != "pi")
    {
        let subscription = facts
            .resources
            .subscriptions
            .iter()
            .find(|s| s.agent_model == *model);
        let mut reasons = Vec::new();
        let mut add = |kind, detail| {
            reasons.push(SelectionReasonRecord {
                agent_model: Some(model.clone()),
                subscription: subscription.map(|s| s.subscription.clone()),
                kind,
                detail,
            })
        };
        if crate::agent::harness_owner_disabled(facts, &model.harness) {
            add(Kind::OwnerDisabled, None);
        }
        if matches!(reason, ProduceReason::Reassign) && previous == Some(model) {
            add(Kind::ReassignExcludesPrevious, None);
        }
        if matches!(reason, ProduceReason::SemanticRepair { .. })
            && previous.is_some_and(|m| m != model)
        {
            add(Kind::SemanticRepairKeepsModel, None);
        }
        if let Err(kinds) = policy_eligibility(scheduling, persona, model) {
            for kind in kinds {
                add(kind, None);
            }
        }
        if let Some(why) =
            m5_tier_exclusion(facts, reconciled.current_source.as_ref(), stage, model)
        {
            let kind = match why {
                TIER_NO_HEADROOM => Kind::ReviewerHeadroomMissing,
                TIER_REVIEWER_NOT_HIGHER => Kind::ReviewerNotHigher,
                TIER_UNKNOWN => Kind::TierUnknown,
                _ => Kind::NotIndependent,
            };
            add(kind, None);
        } else if !model_independent(facts, &reconciled, stage, model) {
            add(Kind::NotIndependent, None);
        }
        if scheduling
            .dispatch_disabled_harnesses
            .contains(&model.harness)
        {
            add(Kind::DispatchDisabled, None);
        }
        let (availability, diagnostic) = if let Some(subscription) = subscription {
            let mut demand = stage_quota_demand(facts, &stage.id, persona);
            demand.max_used_pct = scheduling.guard_line(&subscription.subscription);
            let (mut decision, mut gate) = crate::resource::decide_availability_with_quota_gate(
                subscription,
                &facts.resources.subscription_reservations,
                &demand,
            );
            let waiting = decision.clone();
            if matches!(waiting, AvailabilityDecision::WaitingOnly { .. }) {
                let mut without_rate_limit = subscription.clone();
                without_rate_limit.rate_limited_retry_after_secs = None;
                (decision, gate) = crate::resource::decide_availability_with_quota_gate(
                    &without_rate_limit,
                    &facts.resources.subscription_reservations,
                    &demand,
                );
            }
            match (&decision, gate) {
                (AvailabilityDecision::AvailableQuotaUnknown, _) => {
                    add(Kind::QuotaUnknownGuardNotEvaluated, None)
                }
                (AvailabilityDecision::SkipToNext, QuotaGateOutcome::Refused(refusal)) => {
                    let kind = match refusal.kind {
                        QuotaRefusalKind::BelowReserveFloor => Kind::ReserveFloorRefused,
                        QuotaRefusalKind::GuardLineReached => Kind::GuardLineReached,
                    };
                    add(kind, Some(refusal.to_string()));
                }
                (AvailabilityDecision::SkipToNext, _) => add(Kind::WeeklyQuotaLow, None),
                (AvailabilityDecision::TemporarilyUnavailable, _) => {
                    add(Kind::FiveHourExhausted, None)
                }
                (AvailabilityDecision::UnavailableDoctor, _) => {
                    add(Kind::SubscriptionDoctorUnavailable, None)
                }
                (AvailabilityDecision::WaitingOnly { .. }, _) => add(Kind::RateLimited, None),
                _ => {}
            }
            if matches!(waiting, AvailabilityDecision::WaitingOnly { .. })
                && matches!(
                    decision,
                    AvailabilityDecision::Available | AvailabilityDecision::AvailableQuotaUnknown
                )
            {
                add(Kind::RateLimited, None);
                decision = waiting;
            }
            (decision, None)
        } else {
            (
                AvailabilityDecision::Available,
                Some("resource snapshot unavailable; treating agent as available".into()),
            )
        };
        // 全域與 worktree 還有容量時才看訂閱／provider 滿格；上限與計數同 resource_capacity_wait。
        if eligible_or_rate_limited(&reasons) && scheduling_capacity_open(facts, model) {
            let (_, per_subscription, per_provider) = m5_actual_limit_hook(facts, model);
            let subscription_name = subscription.map(|s| s.subscription.clone());
            if let Some(limit) = per_subscription {
                let used = facts
                    .resources
                    .running_jobs_per_subscription
                    .get(&model.harness)
                    .copied()
                    .unwrap_or(0);
                if used >= limit {
                    reasons.push(SelectionReasonRecord {
                        agent_model: Some(model.clone()),
                        subscription: subscription_name.clone(),
                        kind: Kind::SubscriptionSlotsFull,
                        detail: Some(format!("進行中 {used}、上限 {limit}")),
                    });
                }
            }
            if let Some((provider, limit)) = per_provider {
                let used = facts
                    .resources
                    .running_jobs_per_provider
                    .get(&provider)
                    .copied()
                    .unwrap_or(0);
                if used >= limit {
                    reasons.push(SelectionReasonRecord {
                        agent_model: Some(model.clone()),
                        subscription: subscription_name,
                        kind: Kind::ProviderCapacityFull,
                        detail: Some(format!("進行中 {used}、上限 {limit}")),
                    });
                }
            }
        }
        let eligible = reasons
            .iter()
            .all(|r| r.kind == Kind::QuotaUnknownGuardNotEvaluated);
        candidates.push(SchedulingCandidateRecord {
            agent_model: model.clone(),
            eligible,
            availability,
            reasons,
            diagnostic,
        });
    }
    let unauthorized = scheduling
        .policy
        .models
        .iter()
        .filter(|entry| {
            entry.personas.contains(&persona)
                && !facts
                    .authorization
                    .allowed_agent_models
                    .contains(&entry.agent_model)
        })
        .map(|entry| SelectionReasonRecord {
            agent_model: Some(entry.agent_model.clone()),
            subscription: None,
            kind: Kind::NotAuthorized,
            detail: None,
        })
        .collect();
    Some((candidates, unauthorized))
}

/// 凍結 stage 的固定模型：`job::frozen_ready_job` 的模型，且授權與策略仍允許。
/// 只有下列原因單獨或同時出現不構成改選：QuotaUnknownGuardNotEvaluated、RateLimited、
/// SubscriptionSlotsFull、ProviderCapacityFull、ReserveFloorRefused、GuardLineReached；
/// 啟動中另忽略策略模型、角色、下限及 reviewer 守門線的變動；其他原因仍走原本選模。
fn frozen_ready_model(
    facts: &ClaimFacts,
    stage: &Stage,
    persona: Persona,
    reason: &ProduceReason,
    reassign_from: Option<&AgentModel>,
) -> Option<AgentModel> {
    use crate::scheduling::SelectionReasonKind as Kind;
    if *reason == ProduceReason::AlreadyRunning {
        return None;
    }
    let job = crate::job::frozen_ready_job(facts, &stage.id)?;
    let model = &job.agent_model;
    let policy = facts.scheduling.as_ref()?;
    if !facts.authorization.allowed_agent_models.contains(model) {
        return None;
    }
    if model.harness == "pi" {
        let independent = model_independent_for_stage(
            facts,
            current_source_from_facts(facts).as_ref(),
            stage,
            model,
        );
        return (!crate::agent::harness_owner_disabled(facts, &model.harness)
            && !policy.dispatch_disabled_harnesses.contains(&model.harness)
            && independent
            && crate::scheduling::policy_eligibility(policy, persona, model).is_ok())
        .then(|| model.clone());
    }
    let (candidates, _) = scheduling_candidates_from(facts, stage, persona, reason, reassign_from)?;
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.agent_model == *model)?;
    candidate
        .reasons
        .iter()
        .all(|r| {
            (facts.launch_pending_jobs.contains(&job.r#ref)
                && matches!(
                    r.kind,
                    Kind::TierUnknown
                        | Kind::RoleMismatch
                        | Kind::BelowRoleMinTier
                        | Kind::ReviewerHeadroomMissing
                ))
                || matches!(
                    r.kind,
                    Kind::QuotaUnknownGuardNotEvaluated
                        | Kind::RateLimited
                        | Kind::SubscriptionSlotsFull
                        | Kind::ProviderCapacityFull
                        | Kind::ReserveFloorRefused
                        | Kind::GuardLineReached
                )
        })
        .then(|| model.clone())
}

/// 全域與 worktree 還有容量（與 `resource_capacity_wait` 同一來源）；已滿時維持等待，不看訂閱滿格。
fn scheduling_capacity_open(facts: &ClaimFacts, model: &AgentModel) -> bool {
    let (global, _, _) = m5_actual_limit_hook(facts, model);
    facts.resources.running_jobs_global < global && facts.resources.workspace_capacity != 0
}

fn eligible_or_rate_limited(reasons: &[crate::scheduling::SelectionReasonRecord]) -> bool {
    use crate::scheduling::SelectionReasonKind as Kind;
    reasons.iter().all(|reason| {
        matches!(
            reason.kind,
            Kind::QuotaUnknownGuardNotEvaluated | Kind::RateLimited
        )
    })
}

/// 其餘條件都合格、只因訂閱或 provider 滿格而被排除的候選。
fn slot_full_only(candidate: &SchedulingCandidateRecord) -> bool {
    use crate::scheduling::SelectionReasonKind as Kind;
    candidate.reasons.iter().any(|r| {
        matches!(
            r.kind,
            Kind::SubscriptionSlotsFull | Kind::ProviderCapacityFull
        )
    }) && candidate.reasons.iter().all(|r| {
        matches!(
            r.kind,
            Kind::QuotaUnknownGuardNotEvaluated
                | Kind::RateLimited
                | Kind::SubscriptionSlotsFull
                | Kind::ProviderCapacityFull
        )
    })
}

fn sort_scheduling_candidates(
    facts: &ClaimFacts,
    stage: &Stage,
    persona: Persona,
    reason: &ProduceReason,
    candidates: &mut [SchedulingCandidateRecord],
) {
    use crate::scheduling::SelectionReasonKind as Kind;
    let Some(scheduling) = facts.scheduling.as_ref() else {
        return;
    };
    if !matches!(reason, ProduceReason::SemanticRepair { .. }) {
        let inputs = candidates
            .iter()
            .filter(|candidate| {
                candidate.reasons.iter().all(|reason| {
                    matches!(
                        reason.kind,
                        Kind::QuotaUnknownGuardNotEvaluated
                            | Kind::RateLimited
                            | Kind::SubscriptionSlotsFull
                            | Kind::ProviderCapacityFull
                    )
                })
            })
            .filter_map(|candidate| {
                crate::scheduling::candidate_order_facts(
                    facts,
                    stage,
                    persona,
                    &candidate.agent_model,
                )
                .ok()
            })
            .collect::<Vec<_>>();
        let order = crate::scheduling::order_candidates(scheduling, persona, &inputs);
        // 同一模型以首次出現的名次為準，未入列的候選維持原順序。
        let mut ranks = BTreeMap::new();
        for (i, entry) in order.iter().enumerate() {
            ranks.entry(&entry.agent_model).or_insert(i);
        }
        candidates.sort_by_cached_key(|candidate| {
            ranks
                .get(&candidate.agent_model)
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
}

fn scheduling_exclusion_description(kind: crate::scheduling::SelectionReasonKind) -> &'static str {
    use crate::scheduling::SelectionReasonKind as Kind;
    match kind {
        Kind::NotAuthorized => "未授權",
        Kind::RoleMismatch => "角色不符",
        Kind::BelowRoleMinTier => "低於角色最低 tier",
        Kind::TierUnknown => "tier 未知",
        Kind::AdapterUnsupported => "adapter 不支援",
        Kind::OwnerDisabled => "owner 停用",
        Kind::DispatchDisabled => "派工停用",
        Kind::NotIndependent => "未滿足獨立性",
        Kind::ReassignExcludesPrevious => "改派排除前次模型",
        Kind::SemanticRepairKeepsModel => "語意修復保留原模型",
        Kind::ReviewerHeadroomMissing => "缺少 reviewer 保留",
        Kind::ReviewerNotHigher => "reviewer tier 不夠高",
        Kind::WeeklyQuotaLow => "週額度不足",
        Kind::FiveHourExhausted => "5h 額度耗盡",
        Kind::SubscriptionDoctorUnavailable => "訂閱不可用",
        Kind::ReserveFloorRefused => "預留額度不足",
        Kind::GuardLineReached => "已達守門線",
        Kind::RateLimited => "速率限制",
        Kind::SubscriptionSlotsFull => "訂閱並行格數已滿",
        Kind::ProviderCapacityFull => "provider 並行上限已滿",
        _ => "不符合策略",
    }
}

fn model_independent(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    stage: &Stage,
    model: &AgentModel,
) -> bool {
    model_independent_for_stage(facts, reconciled.current_source.as_ref(), stage, model)
}

fn model_independent_for_stage(
    facts: &ClaimFacts,
    source: Option<&CandidateId>,
    stage: &Stage,
    model: &AgentModel,
) -> bool {
    // 重試用完後由主 agent 指定模型時，所有選模路徑只留下該模型。
    if crate::retry::model(facts, &stage.id).is_some_and(|chosen| &chosen != model) {
        return false;
    }
    if let Some((_, planner)) = plan_review::plan_for_stage(facts, &stage.id) {
        return m5_tier_exclusion(facts, source, stage, model).is_none()
            && plan_review::independent(facts, &planner.agent_model, model);
    }
    // pi API fallback 與 next_available_model 直接呼叫本函式、不經 model_independent。
    if m5_tier_exclusion(facts, source, stage, model).is_some() {
        return false;
    }
    if !model_independent_for_facts(facts, source, stage.persona, model) {
        return false;
    }
    if stage.persona != Persona::Reviewer || !stage.outputs.contains(&StageOutput::Review) {
        return true;
    }
    if !matches!(facts.workflow.kind, WorkflowKind::CrossValidation) {
        return true;
    }
    let independence = match (&facts.workflow.kind, &facts.workflow.params) {
        (WorkflowKind::CrossValidation, KindParams::CrossValidation { independence, .. }) => {
            *independence
        }
        _ => facts.authorization.independence,
    };
    if independence == IndependenceRequirement::None {
        return true;
    }
    let Some(source) = source else {
        return true;
    };
    let reconciled = reconcile_from_facts(facts);
    if reconciled.current_source.as_ref() != Some(source) {
        return false;
    }
    let (inadmissible, _) = pending_result_evidence_admissibility(facts, &reconciled);
    let required = match facts.workflow.params {
        KindParams::CrossValidation {
            required_independent_reviews,
            ..
        } => usize::from(required_independent_reviews),
        _ => 1,
    };
    let active_criteria = facts
        .spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| matches!(criterion.verification, VerificationKind::Review { .. }))
        .filter(|criterion| {
            matches!(
                facts
                    .plan
                    .as_ref()
                    .and_then(|plan| plan.acceptance_mapping.get(&criterion.id)),
                Some(AcceptanceProducer::Stage(mapped_stage)) if crate::plan::review_stage_serves(&facts.workflow, mapped_stage, &stage.id)
            )
        })
        .filter(|criterion| {
            let reviews = reviewer_evidence_for_current_criterion(
                facts,
                &reconciled,
                criterion,
                &inadmissible,
            );
            let latest = latest_reviewer_evidence_by_identity(facts, &reviews, Some(criterion));
            let has_latest_failure = latest
                .iter()
                .any(|evidence| matches!(evidence.verdict, EvidenceVerdict::Fail { .. }));
            let passing = latest
                .iter()
                .filter(|evidence| matches!(evidence.verdict, EvidenceVerdict::Pass))
                .map(|evidence| (**evidence).clone())
                .collect::<Vec<_>>();
            let passing_count = crate::projection::independent_review_count(&passing, independence);
            has_latest_failure || passing_count < required
        })
        .collect::<Vec<_>>();
    if active_criteria.is_empty() {
        return false;
    }
    // A Review stage may serve multiple mapped criteria. Keep a model available when at least
    // one still-short criterion lacks that model's latest Pass; a Pass on another criterion
    // cannot suppress re-review.
    active_criteria.iter().any(|criterion| {
        let reviews =
            reviewer_evidence_for_current_criterion(facts, &reconciled, criterion, &inadmissible);
        let latest = latest_reviewer_evidence_by_identity(facts, &reviews, Some(criterion));
        !latest.iter().any(|evidence| {
            matches!(evidence.verdict, EvidenceVerdict::Pass)
                && match independence {
                    IndependenceRequirement::None => false,
                    IndependenceRequirement::DifferentAgentModel => {
                        &evidence.provenance.agent_model == model
                    }
                    IndependenceRequirement::DifferentHarness => {
                        evidence.provenance.agent_model.harness == model.harness
                    }
                }
        })
    })
}

fn model_independent_for_facts(
    facts: &ClaimFacts,
    source: Option<&CandidateId>,
    persona: Persona,
    model: &AgentModel,
) -> bool {
    if persona != Persona::Reviewer {
        return true;
    }
    let independence = match (&facts.workflow.kind, &facts.workflow.params) {
        (WorkflowKind::CrossValidation, KindParams::CrossValidation { independence, .. }) => {
            *independence
        }
        _ => facts.authorization.independence,
    };
    if independence == IndependenceRequirement::None {
        return true;
    }
    // M1 既有語意（§13.8 wp5-dev-03 只還原「builder 缺失且要求獨立 → 不獨立」）：還沒有 candidate、
    // 或 source 不在 facts 時，獨立性無從比對，不在此處阻擋（派工前的其他檢查負責）。
    let Some(source) = source else {
        return true;
    };
    let Some(candidate) = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == source)
    else {
        return true;
    };
    let builder = candidate_builder_job(candidate, &facts.candidates)
        .and_then(|job| facts.jobs.iter().find(|candidate| &candidate.r#ref == job));
    let Some(builder) = builder else {
        return false;
    };
    let builder_independent = match independence {
        IndependenceRequirement::None => true,
        IndependenceRequirement::DifferentAgentModel => &builder.agent_model != model,
        IndependenceRequirement::DifferentHarness => builder.agent_model.harness != model.harness,
    };
    if !builder_independent {
        return false;
    }
    true
}

/// 目前 candidate 與它修復自的每一個 candidate。
fn repaired_from_ids<'a>(facts: &'a ClaimFacts, source: &CandidateId) -> BTreeSet<&'a CandidateId> {
    crate::review::repair_chain(facts, source)
        .into_iter()
        .map(|candidate| &candidate.id)
        .collect()
}

fn latest_reviewer_failed(facts: &ClaimFacts, reconciled: &Reconciled) -> bool {
    let Some(source) = reconciled.current_source.as_ref() else {
        return false;
    };
    // 剛修復、還沒審查的 candidate 沒有自己的 evidence，要看修復前那次審查，否則永遠不會到達上限。
    let repaired_from = repaired_from_ids(facts, source);
    let reviewer_evidence = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && subject_candidate(&evidence.subject)
                    .is_some_and(|candidate| repaired_from.contains(&candidate))
        })
        .collect::<Vec<_>>();
    let order = evidence_order(facts, &reviewer_evidence);
    reviewer_evidence
        .into_iter()
        .max_by_key(|item| order(item))
        .is_some_and(|evidence| matches!(evidence.verdict, EvidenceVerdict::Fail { .. }))
}

fn intent_kind(intent: &GitOperationIntent) -> GitOperationKind {
    match intent {
        GitOperationIntent::FormShipCandidate { .. } => GitOperationKind::FormShipCandidate,
        GitOperationIntent::Merge(_) => GitOperationKind::Merge,
        GitOperationIntent::CreatePullRequest { .. } => GitOperationKind::CreatePullRequest,
        GitOperationIntent::CreateCandidateRef { .. } => GitOperationKind::CreateCandidateRef,
        GitOperationIntent::RecycleCandidateRef => GitOperationKind::RecycleCandidateRef,
        GitOperationIntent::DeleteBranch => GitOperationKind::DeleteBranch,
        GitOperationIntent::CloseIssue => GitOperationKind::CloseIssue,
        GitOperationIntent::Archive => GitOperationKind::Archive,
        GitOperationIntent::Resync { .. } => GitOperationKind::Resync,
    }
}

fn judgment_record(
    request: JudgmentRequest,
    reply: JudgmentReply,
    outcome: JudgmentOutcome,
    seq: Seq,
) -> Judgment {
    let id = Digest::of(&(&request, &reply, &outcome));
    Judgment {
        id: JudgmentId::from(id.to_string()),
        request,
        reply,
        outcome,
        seq,
    }
}

fn next_available_model(
    facts: &ClaimFacts,
    unavailable: &AgentModel,
    stage: &Stage,
    persona: crate::persona::Persona,
) -> Option<AgentModel> {
    facts
        .authorization
        .allowed_agent_models
        .iter()
        .filter(|model| *model != unavailable)
        .filter(|model| !crate::agent::harness_owner_disabled(facts, &model.harness))
        .filter(|model| {
            model_independent_for_stage(
                facts,
                current_source_from_facts(facts).as_ref(),
                stage,
                model,
            )
        })
        .find(|model| {
            facts
                .resources
                .subscriptions
                .iter()
                .find(|subscription| &subscription.agent_model == *model)
                .is_some_and(|subscription| {
                    matches!(
                        crate::resource::decide_availability_with_quota_gate(
                            subscription,
                            &facts.resources.subscription_reservations,
                            &stage_quota_demand(facts, &stage.id, persona)
                        )
                        .0,
                        AvailabilityDecision::Available
                            | AvailabilityDecision::AvailableQuotaUnknown
                    )
                })
        })
        .cloned()
}

pub(crate) fn current_source_from_facts(facts: &ClaimFacts) -> Option<CandidateId> {
    let contract_violation_jobs = agent_model_contract_violation_jobs(facts);
    current_source_for(facts, &contract_violation_jobs)
}

// 先排除已不在本輪的選擇，再取最新決策。選擇階段的 selected_current_candidate
// 則先取最新決策才檢查它是否仍在本輪，兩者在最新選擇已過期時有別。
pub(crate) fn latest_current_selection<'a>(
    facts: &'a ClaimFacts,
    candidates: &[&Candidate],
) -> Option<&'a CandidateId> {
    let mut current = id_lookup(
        candidates.iter().map(|candidate| &candidate.id),
        facts.decisions.len(),
    );
    // 由後往前看，序號相同時保留最後一筆。只有可能取代目前選擇時才查 candidate。
    let mut latest = None;
    for (seq, selected) in candidate_selections(facts).rev() {
        if latest.is_some_and(|(best, _)| best >= seq) {
            continue;
        }
        if current(selected) {
            latest = Some((seq, selected));
        }
    }
    latest.map(|(_, selected)| selected)
}

/// 多案擇優或兩兩比較選定後，目前要審查與修復的 candidate。還沒選定時為 None。
pub fn selected_source(facts: &ClaimFacts) -> Option<CandidateId> {
    let candidates =
        current_candidates_unordered(facts, &agent_model_contract_violation_jobs(facts));
    latest_current_selection(facts, &candidates)?;
    current_source_from_facts(facts)
}

fn candidate_order(candidate: &Candidate) -> (u64, &CandidateId) {
    (
        candidate
            .accepted
            .as_ref()
            .map_or(0, |accepted| accepted.seq.0),
        &candidate.id,
    )
}

pub(crate) fn candidates_current_for_facts<'a>(
    facts: &'a ClaimFacts,
    contract_violation_jobs: &BTreeSet<JobRef>,
) -> Vec<&'a Candidate> {
    let mut candidates = current_candidates_unordered(facts, contract_violation_jobs);
    candidates.sort_by(|left, right| candidate_order(left).cmp(&candidate_order(right)));
    candidates
}

/// builder 再次產出既有內容時，`CandidateNotRetained` 記下是哪一個 candidate。
pub fn same_content_reason(candidate: &CandidateId) -> crate::ids::NonEmptyString {
    crate::ids::NonEmptyString::new(&format!("檔案內容與既有 candidate {candidate} 相同"))
        .expect("固定文字不為空")
}

/// candidate 是否可用於目前的 spec。內容相同的 candidate 不會重複建立，所以修訂 spec 後 builder
/// 產出與舊 candidate 相同的內容時，沿用舊的那一個，依新版重新審查。只認仍有效的 job，修訂前派出、
/// 採納後才收取的 builder 並沒有看過新版。
pub fn candidate_serves_spec(facts: &ClaimFacts, candidate: &Candidate) -> bool {
    if candidate.spec_version == facts.spec.version {
        return true;
    }
    let reason = same_content_reason(&candidate.id);
    facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter(|decision| {
            matches!(&decision.kind, DecisionKind::SpecAdopted { spec, .. }
                if spec.version == facts.spec.version)
        })
        .map(|decision| decision.seq)
        .max()
        .is_some_and(|adopted| {
            facts.decisions.iter().any(|decision| {
                decision.seq > adopted
                    && decision.claim.as_ref() == Some(&facts.claim.id)
                    && matches!(&decision.kind, DecisionKind::CandidateNotRetained { reason: text, job, .. }
                        if *text == reason
                            && facts.jobs.iter().any(|value| &value.r#ref == job && value.current))
            })
        })
}

fn current_candidates_unordered<'a>(
    facts: &'a ClaimFacts,
    contract_violation_jobs: &BTreeSet<JobRef>,
) -> Vec<&'a Candidate> {
    let excluded = if contract_violation_jobs.is_empty() {
        BTreeSet::new()
    } else {
        // 同一 id 的任一筆來源 job 違規，都會影響這個 id 和它的後代。
        let roots =
            facts
                .candidates
                .iter()
                .filter_map(|candidate| match &candidate.lineage.origin {
                    CandidateOrigin::JobOutput(job) if contract_violation_jobs.contains(job) => {
                        Some(&candidate.id)
                    }
                    _ => None,
                });
        candidate_descendants(&facts.candidates, roots)
    };
    facts
        .candidates
        .iter()
        .filter(|candidate| {
            candidate.claim == facts.claim.id
                && candidate_serves_spec(facts, candidate)
                && candidate.accepted.is_some()
                && !excluded.contains(&candidate.id)
        })
        .collect()
}

fn latest_ship_for_current_source(
    facts: &ClaimFacts,
    source: &CandidateId,
) -> Option<ShipCandidate> {
    facts
        .ship_candidates
        .iter()
        .filter(|ship| {
            ship.claim == facts.claim.id
                && ship.source == *source
                && ship.expected_target.commit == facts.merge_queue.current_tip
        })
        .max_by(|left, right| (left.created_seq, &left.id).cmp(&(right.created_seq, &right.id)))
        .cloned()
}

/// 不能由判斷服務沿用核准的解法，由主 agent 直接核准。核准過的就用它重建 ship candidate。
fn ask_or_form_resolution(
    facts: &ClaimFacts,
    reconciled: &Reconciled,
    git: &dyn GitHistoryPort,
    ship: &ShipCandidate,
    resolution: &Candidate,
    producers: &mut Vec<Producer>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if !conflict_scope_final_approval_matches(facts, ship, resolution) {
        producers.push(Producer::Ask(Question::ConflictScopeNeedsApproval {
            ship_candidate_id: ship.id.clone(),
            resolution_candidate: resolution.id.clone(),
        }));
        return;
    }
    match form_ship_producer(facts, reconciled, git, &resolution.id) {
        Ok(producer) => producers.push(producer),
        Err(unavailable) => note_ship_source_unavailable(
            unavailable,
            "conflict resolution candidate commit is unavailable",
            producers,
            diagnostics,
        ),
    }
}

/// 主 agent 駁回這份解法的理由。
pub fn conflict_resolution_rejection<'a>(
    facts: &'a ClaimFacts,
    resolution: &Candidate,
) -> Option<&'a crate::ids::NonEmptyString> {
    facts
        .decisions
        .iter()
        .find_map(|decision| match &decision.kind {
            DecisionKind::ConflictResolutionRejected {
                resolution: rejected,
                reason,
            } if decision.claim.as_ref() == Some(&facts.claim.id) && *rejected == resolution.id => {
                Some(reason)
            }
            _ => None,
        })
}

fn conflict_scope_final_approval_matches(
    facts: &ClaimFacts,
    ship: &ShipCandidate,
    resolution: &Candidate,
) -> bool {
    let Some(decision) = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_)))
        .max_by_key(|decision| decision.seq)
    else {
        return false;
    };
    let DecisionKind::FinalApproval(approval) = &decision.kind else {
        return false;
    };
    let CandidateIdentity::Git { work_diff, .. } = &resolution.identity else {
        return false;
    };
    approval.source_candidate == resolution.id
        && approval.ship_candidate_id.as_ref() == Some(&ship.id)
        && approval.spec_version == facts.spec.version
        && approval.work_diff == *work_diff
        && matches!(
            &resolution.lineage.origin,
            CandidateOrigin::ConflictResolution { ship_candidate, .. }
                if ship_candidate == &ship.id
        )
}

fn nearest_unresolved_conflict_ship_for_source(
    facts: &ClaimFacts,
    source: &CandidateId,
) -> Option<ShipCandidate> {
    for candidate in candidate_lineage(source, &facts.candidates) {
        if let CandidateOrigin::ConflictResolution { ship_candidate, .. } =
            &candidate.lineage.origin
        {
            if let Some(ship) = facts.ship_candidates.iter().find(|ship| {
                ship.id == *ship_candidate
                    && ship.claim == facts.claim.id
                    && ship.expected_target.commit == facts.merge_queue.current_tip
                    && ship.conflict.is_some()
            }) {
                return Some(ship.clone());
            }
        }
    }
    None
}

fn current_source_for(
    facts: &ClaimFacts,
    contract_violation_jobs: &BTreeSet<JobRef>,
) -> Option<CandidateId> {
    let mut candidates = current_candidates_unordered(facts, contract_violation_jobs);
    if let Some(selected) = latest_current_selection(facts, &candidates) {
        // 已選到本輪的 candidate，若沒有直接後代，也就沒有能取代它的後代。
        // builder 修復後的 candidate 沒有 lineage.parent，來源記在 job 的輸入。
        if !facts
            .candidates
            .iter()
            .any(|candidate| candidate.lineage.parent.as_ref() == Some(selected))
            && !facts
                .jobs
                .iter()
                .any(|job| job.input.candidate_input.as_ref() == Some(selected))
        {
            return Some(selected.clone());
        }
        let descendants = candidate_descendants(&facts.candidates, [selected]);
        candidates.retain(|candidate| {
            descendants.contains(&candidate.id)
                || crate::child_claim::child_output_lookup(facts, &candidate.id)(selected)
        });
    }
    let mut replaced = BTreeSet::new();
    for candidate in &candidates {
        if matches!(
            candidate.lineage.origin,
            CandidateOrigin::Resync { .. }
                | CandidateOrigin::ConflictResolution { .. }
                | CandidateOrigin::Archive { .. }
        ) {
            if let Some(parent) = &candidate.lineage.parent {
                replaced.insert(parent);
            }
        }
    }
    candidates
        .into_iter()
        .filter(|candidate| !replaced.contains(&candidate.id))
        .max_by_key(|candidate| candidate_order(candidate))
        .map(|candidate| candidate.id.clone())
}

pub(crate) fn agent_model_contract_violation_jobs(facts: &ClaimFacts) -> BTreeSet<JobRef> {
    if facts.pending_results.is_empty() {
        return BTreeSet::new();
    }
    let find_job = jobs_by_reference(&facts.jobs, facts.pending_results.len());
    facts
        .pending_results
        .iter()
        .filter_map(|result| {
            let job = find_job(&result.binding.job)?;
            match accept_job_result(job, result) {
                crate::job::ResultAcceptance::HistoryOnly(mismatches)
                    if mismatches.contains(&BindingMismatch::AgentModel)
                        || mismatches.contains(&BindingMismatch::BuildId) =>
                {
                    Some(result.binding.job.clone())
                }
                crate::job::ResultAcceptance::Applied
                | crate::job::ResultAcceptance::HistoryOnly(_) => None,
            }
        })
        .collect()
}

// 原本逐一向上查 lineage 時遇到相同 id 會採用第一筆的 parent。
// 依同一規則建立反向索引，從已知的起點走一次，包含起點並在遇到循環時停止。
fn candidate_descendants<'a>(
    candidates: &'a [Candidate],
    roots: impl IntoIterator<Item = &'a CandidateId>,
) -> BTreeSet<&'a CandidateId> {
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut descendants = BTreeSet::new();
    if pending.is_empty() {
        return descendants;
    }
    let mut children = BTreeMap::<_, Vec<_>>::new();
    for candidate in candidates_by_id(candidates).into_values() {
        if let Some(parent) = &candidate.lineage.parent {
            children.entry(parent).or_default().push(&candidate.id);
        }
    }
    while let Some(id) = pending.pop() {
        if descendants.insert(id) {
            if let Some(next) = children.remove(id) {
                pending.extend(next);
            }
        }
    }
    descendants
}

fn resource_capacity_wait(
    facts: &ClaimFacts,
    model: &AgentModel,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<WaitingCondition> {
    if crate::measurement::ProviderClassKind::for_model(model, &facts.resources.provider_of_model)
        .is_none()
    {
        diagnostics.push(Diagnostic::ResourcePolicy(format!(
            "pi profile 缺失、重複或不合法：{}",
            model.model
        )));
        return Some(WaitingCondition::AgentCapacity);
    }
    let (global, per_subscription, per_provider) = m5_actual_limit_hook(facts, model);
    if facts.resources.running_jobs_global >= global {
        return Some(WaitingCondition::AgentCapacity);
    }
    if let Some(limit) = per_subscription {
        if facts
            .resources
            .running_jobs_per_subscription
            .get(&model.harness)
            .copied()
            .unwrap_or(0)
            >= limit
        {
            return Some(WaitingCondition::AgentCapacity);
        }
    }
    if let Some((provider, limit)) = per_provider {
        if facts
            .resources
            .running_jobs_per_provider
            .get(&provider)
            .copied()
            .unwrap_or(0)
            >= limit
        {
            return Some(WaitingCondition::AgentCapacity);
        }
    }
    (facts.resources.workspace_capacity == 0).then_some(WaitingCondition::WorkspaceCapacity)
}

#[cfg(test)]
mod wp7_tests {
    use super::{
        BlockedReason, DefinitionProblem, DefinitionStatus, DerivationTrace, Diagnostic,
        NextAction, NextStep, ReconcileSummary, WaitingCondition,
    };
    use crate::budget::BudgetScope;
    use crate::evidence::NotApplicableReason;
    use crate::git_operation::{GitOperationKind, MergeReconciliation};
    use crate::ids::{CommitId, EvidenceId, StageId};
    use crate::job::FailureClass;
    use std::collections::BTreeMap;

    fn empty_trace() -> DerivationTrace {
        DerivationTrace {
            reconciled: ReconcileSummary {
                applied_results: Vec::new(),
                history_only: Vec::new(),
                pending_git_ops: Vec::new(),
                target_moved_to: None,
                merge_reconciliation: None,
                current_tip: CommitId::from("tip"),
                current_source: None,
                active_ship: None,
                children_terminal: BTreeMap::new(),
                running_current: Vec::new(),
                retry_counts: BTreeMap::new(),
                adversarial_rounds: 0,
            },
            definitions: DefinitionStatus {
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
        }
    }

    #[test]
    fn next_step_constructor_keeps_actions_nonempty() {
        let step = NextStep::new(
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel,
            },
            Vec::new(),
            Vec::new(),
            empty_trace(),
        );

        assert_eq!(step.actions().len(), 1);
        assert!(matches!(
            step.actions().first(),
            Some(NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            })
        ));
    }

    #[test]
    fn blocked_reason_variants_are_the_specified_set() {
        fn classify(reason: &BlockedReason) -> &'static str {
            match reason {
                BlockedReason::SpecContradiction(_) => "spec_contradiction",
                BlockedReason::DefinitionUnresolved(_) => "definition_unresolved",
                BlockedReason::JobRecoveryBlocked(_) => "job_recovery_blocked",
                BlockedReason::InputManifestUnavailable => "input_manifest_unavailable",
                BlockedReason::AdversarialReviewExhausted { .. } => "adversarial_review_exhausted",
                BlockedReason::RetryExhausted(_) => "retry_exhausted",
                BlockedReason::AuthorizationInsufficient(_) => "authorization_insufficient",
                BlockedReason::NoEligibleAgentModel => "no_eligible_agent_model",
                BlockedReason::BudgetExhausted(_) => "budget_exhausted",
                BlockedReason::MergeResultMismatch(_) => "merge_result_mismatch",
                BlockedReason::RequiredSkillInvalid { .. } => "required_skill_invalid",
                BlockedReason::RequiredSkillMissing { .. } => "required_skill_missing",
                BlockedReason::NoLegalPath { .. } => "no_legal_path",
                BlockedReason::ChildClaim { .. } => "child_claim",
                BlockedReason::IsolationIncident { .. } => "isolation_incident",
            }
        }

        assert_eq!(
            classify(&BlockedReason::NoEligibleAgentModel),
            "no_eligible_agent_model"
        );
    }

    #[test]
    fn next_step_and_blocked_reason_json_roundtrip() {
        let step = NextStep::new(
            NextAction::Waiting(WaitingCondition::AgentCapacity),
            vec![NextAction::Blocked {
                reason: BlockedReason::BudgetExhausted(BudgetScope::Claim),
            }],
            Vec::new(),
            empty_trace(),
        );
        let step_json = serde_json::to_value(&step).unwrap();
        assert_eq!(step_json["actions"].as_array().unwrap().len(), 2);
        assert_eq!(step_json["actions"][0]["waiting"], "agent_capacity");

        let reasons = [
            BlockedReason::SpecContradiction("conflicting constraints".into()),
            BlockedReason::DefinitionUnresolved(vec![DefinitionProblem::PlanMissing]),
            BlockedReason::JobRecoveryBlocked(FailureClass::Auth),
            BlockedReason::InputManifestUnavailable,
            BlockedReason::AdversarialReviewExhausted { rounds: 8 },
            BlockedReason::RetryExhausted(StageId::from("build")),
            BlockedReason::AuthorizationInsufficient(GitOperationKind::Merge),
            BlockedReason::NoEligibleAgentModel,
            BlockedReason::BudgetExhausted(BudgetScope::Claim),
            BlockedReason::MergeResultMismatch(MergeReconciliation::Pending),
            BlockedReason::RequiredSkillInvalid {
                name: "domain-modeling".into(),
            },
            BlockedReason::RequiredSkillMissing {
                name: "domain-modeling".into(),
            },
            BlockedReason::NoLegalPath {
                diagnostics: vec![Diagnostic::ResourcePolicy("unavailable".into())],
            },
        ];
        for reason in reasons {
            let value = serde_json::to_value(&reason).unwrap();
            let decoded: BlockedReason = serde_json::from_value(value).unwrap();
            assert_eq!(decoded, reason);
        }
    }

    #[test]
    fn handwritten_diagnostic_and_definition_status_deserializers_validate_wire_data() {
        let diagnostic = Diagnostic::NonApplicableEvidence {
            evidence: EvidenceId::from("evidence"),
            reason: NotApplicableReason::FreshnessExpired,
        };
        let diagnostic_value = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(
            serde_json::from_value::<Diagnostic>(diagnostic_value.clone()).unwrap(),
            diagnostic
        );
        let mut diagnostic_with_unknown_field = diagnostic_value;
        diagnostic_with_unknown_field["non_applicable_evidence"]["unexpected"] =
            serde_json::json!(true);
        assert!(serde_json::from_value::<Diagnostic>(diagnostic_with_unknown_field).is_err());

        let status = DefinitionStatus {
            ok: false,
            problems: vec![DefinitionProblem::PlanInvalid],
            low_confidence: vec!["task_class", "uncertainty"],
        };
        let status_value = serde_json::to_value(&status).unwrap();
        assert_eq!(
            serde_json::from_value::<DefinitionStatus>(status_value.clone()).unwrap(),
            status
        );
        let mut status_with_unknown_field = status_value;
        status_with_unknown_field["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<DefinitionStatus>(status_with_unknown_field).is_err());
        assert!(
            serde_json::from_value::<DefinitionStatus>(serde_json::json!({
                "ok": true,
                "problems": [],
                "low_confidence": ["not_a_spec_field"]
            }))
            .is_err()
        );

        let additive_diagnostics = [
            Diagnostic::GateImplementationTouched {
                gate: crate::ids::GateId::from("ci"),
                candidate: crate::ids::CandidateId::from("candidate"),
                path: "ci/check.sh".into(),
            },
            Diagnostic::SelectionCriterionUnmapped {
                criterion: crate::ids::AcceptanceCriterionId::from("AC-1"),
            },
        ];
        for diagnostic in additive_diagnostics {
            let value = serde_json::to_value(&diagnostic).unwrap();
            assert_eq!(
                serde_json::from_value::<Diagnostic>(value).unwrap(),
                diagnostic
            );
        }
    }
}

#[cfg(test)]
mod wp15_resource_tests {
    use super::resource_capacity_wait;
    use crate::authorization::AgentModel;
    use crate::facts::ClaimFacts;
    use crate::next_step::WaitingCondition;
    use crate::resource::SubscriptionAvailability;
    use std::collections::BTreeMap;
    use thala_testkit::builders::ClaimFactsBuilder;

    #[test]
    fn s12a_litellm_capacity_preserves_local_and_configured_limits() {
        use crate::agent::{ApiEndpointKind, ApiProfileRecord};
        use crate::budget::{BudgetUnitKind, Units};
        let model = AgentModel {
            harness: "pi".into(),
            model: "litellm-model".into(),
        };
        let profiles = vec![ApiProfileRecord {
            profile: "litellm".into(),
            endpoint: ApiEndpointKind::LiteLlm,
            base_url: "https://example.invalid".into(),
            models: vec![model.model.clone()],
            key_file: "pi/litellm".into(),
            unit_kind: BudgetUnitKind::KiloTokens,
            reserve_units_per_job: Units(10),
            budget_version: 1,
            provider_env: BTreeMap::new(),
        }];
        let mut facts: ClaimFacts = serde_json::from_value(
            serde_json::to_value(ClaimFactsBuilder::new("litellm-capacity").build()).unwrap(),
        )
        .unwrap();
        facts.resources.workspace_capacity = 10;
        facts.authorization.max_concurrent_jobs_global = 3;
        facts.authorization.max_concurrent_jobs_per_subscription = 2;
        facts.resources.provider_of_model = crate::measurement::provider_of(&model, &profiles)
            .map(|class| (model.clone(), class))
            .into_iter()
            .collect();
        for limits in [
            None,
            Some(crate::resource::ConcurrencyLimitRecord {
                global: 3,
                default_per_subscription: 2,
                per_subscription: BTreeMap::new(),
                per_provider: BTreeMap::from([(crate::trial::ProviderKind::Anthropic, 0)]),
            }),
        ] {
            facts.resources.concurrency_limits = limits;
            facts.resources.running_jobs_global = 1;
            facts.resources.running_jobs_per_subscription = BTreeMap::from([("pi".into(), 1)]);
            assert_eq!(
                resource_capacity_wait(&facts, &model, &mut Vec::new()),
                None,
                "合法 LiteLLM 可派工"
            );
            facts.resources.running_jobs_global = 3;
            assert_eq!(
                resource_capacity_wait(&facts, &model, &mut Vec::new()),
                Some(WaitingCondition::AgentCapacity)
            );
            facts.resources.running_jobs_global = 1;
            facts
                .resources
                .running_jobs_per_subscription
                .insert("pi".into(), 2);
            assert_eq!(
                resource_capacity_wait(&facts, &model, &mut Vec::new()),
                Some(WaitingCondition::AgentCapacity)
            );
        }
    }

    #[test]
    fn s12a_missing_pi_profile_is_diagnosed_and_fails_closed() {
        let facts: ClaimFacts = serde_json::from_value(
            serde_json::to_value(ClaimFactsBuilder::new("missing-profile").build()).unwrap(),
        )
        .unwrap();
        let model = AgentModel {
            harness: "pi".into(),
            model: "missing".into(),
        };
        let mut diagnostics = Vec::new();
        assert_eq!(
            resource_capacity_wait(&facts, &model, &mut diagnostics),
            Some(WaitingCondition::AgentCapacity)
        );
        assert!(diagnostics.iter().any(|diagnostic| matches!(diagnostic,
            crate::next_step::Diagnostic::ResourcePolicy(message) if message.contains("profile") && message.contains("missing"))));
    }

    #[test]
    fn per_subscription_capacity_uses_the_harness_identity_key() {
        let encoded = serde_json::to_value(ClaimFactsBuilder::new("subscription-key").build())
            .expect("testkit facts serialize");
        let mut facts: ClaimFacts = serde_json::from_value(encoded).expect("facts deserialize");
        let model = AgentModel {
            harness: "codex".into(),
            model: "model-a".into(),
        };
        facts.authorization.max_concurrent_jobs_per_subscription = 1;
        facts.resources.subscriptions = vec![SubscriptionAvailability {
            subscription: "codex-pro-seat".into(),
            agent_model: model.clone(),
            weekly_remaining_pct: Some(100),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,

            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }];
        facts.resources.running_jobs_per_subscription = BTreeMap::from([("codex".into(), 1)]);
        facts.resources.workspace_capacity = 10;

        assert_eq!(
            resource_capacity_wait(&facts, &model, &mut Vec::new()),
            Some(WaitingCondition::AgentCapacity)
        );
    }
}

#[cfg(test)]
mod wp5_domain_rule_tests {
    use super::*;
    use crate::authorization::{AgentModel, IndependenceRequirement};
    use crate::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use crate::candidate::{AcceptanceRecord, CandidateChecks, Lineage};
    use crate::decision::{Decision, DecisionKind};
    use crate::digest::Digest;
    use crate::evidence::{
        evidence_admissible, Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict,
        Provenance,
    };
    use crate::gate::Gate;
    use crate::git_operation::GitOperationKind;
    use crate::ids::{
        AcceptanceCriterionId, BudgetId, CommitId, DecisionId, EvidenceId, GateId, GateRevision,
        JobId, NonEmptyString, OperationId, Seq, TreeId, WorkDiffId,
    };
    use crate::persona::Persona;
    use crate::plan::{GatePin, StageInput};
    use crate::ports::DeterministicFallback;
    use crate::ports::MergePreview;
    use crate::ship_candidate::{ConflictHunk, ConflictInfo, ResolutionDiff, ShipCandidate};
    use crate::workflow::{ComparisonSchedule, KindParams, WorkflowKind};
    use std::collections::{BTreeMap, BTreeSet};
    use thala_testkit::builders::ClaimFactsBuilder;

    fn development_candidate() -> ClaimFacts {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("tree", "T0")
                .build(),
        )
        .unwrap();
        serde_json::from_value(encoded).unwrap()
    }

    #[test]
    fn running_stage_keeps_reference_order_then_first_record_for_that_attempt() {
        let mut facts = development_candidate();
        let mut state = reconcile_from_facts(&facts);
        let stage = StageId::from("run");
        let mut later = facts.jobs[0].clone();
        later.stage = stage.clone();
        later.r#ref = JobRef {
            job: JobId::from("z"),
            attempt: 3,
        };
        let mut earlier = later.clone();
        earlier.r#ref = JobRef {
            job: JobId::from("a"),
            attempt: 2,
        };
        let mut duplicate = earlier.clone();
        duplicate.stage = StageId::from("other");
        duplicate.stage_contract_digest = Digest::of("other");
        let mut missing = earlier.r#ref.clone();
        missing.attempt = 1;
        facts.jobs = vec![later.clone(), duplicate.clone(), earlier.clone()];
        state.running_current = vec![missing; 12];
        assert!(!stage_running_current(&facts, &state, &stage));
        state.running_current.extend([
            earlier.r#ref.clone(),
            earlier.r#ref.clone(),
            later.r#ref.clone(),
        ]);
        for expected in [&duplicate, &later] {
            assert!(stage_running_current(&facts, &state, &stage));
            let authorized = apply_authorization(
                &facts,
                &state,
                vec![Producer::Stage {
                    stage: stage.clone(),
                    input: StageInput::Spec,
                    reason: ProduceReason::AlreadyRunning,
                }],
                &DeterministicFallback,
            );
            assert!(matches!(authorized.kept.as_slice(),
                [AuthorizedProducer::Stage { attempt, stage_contract_digest, .. }]
                    if *attempt == expected.r#ref.attempt && *stage_contract_digest == expected.stage_contract_digest
            ));
            state.running_current[12..].reverse();
        }
    }

    fn definitions_ok() -> DefinitionStatus {
        DefinitionStatus {
            ok: true,
            problems: Vec::new(),
            low_confidence: Vec::new(),
        }
    }

    fn candidate(facts: &ClaimFacts) -> Candidate {
        facts.candidates[0].clone()
    }

    #[test]
    fn finding_overrides_keep_last_tie_first_spec_issue_and_dismissal_order() {
        use crate::evidence::Finding;
        use FindingDisposition::{Dismissed, ReReview, Repair, SpecIssue};

        let mut facts = development_candidate();
        let evidence = facts.evidence[0].id.clone();
        let dismissed = |reason: &str| Dismissed {
            reason: NonEmptyString::new(reason).unwrap(),
        };
        let finding = |id: &str, disposition| Finding {
            id: id.to_string(),
            disposition,
        };
        facts.evidence[0].verdict = EvidenceVerdict::Fail {
            findings: vec![
                finding("z", dismissed("first")),
                finding("b", SpecIssue),
                finding("x", Repair),
                finding("a", SpecIssue),
                finding("z", dismissed("second")),
                finding("c", ReReview),
                finding("b", ReReview),
            ],
        };
        let claim = &facts.claim.id;
        let change = |id: &str, claim, evidence, seq, disposition| Decision {
            id: DecisionId::from(id),
            claim,
            kind: DecisionKind::FindingDispositionOverride {
                evidence,
                finding: "b".into(),
                disposition,
            },
            seq: Seq(seq),
        };
        let same = Some(claim.clone());
        facts.decisions = vec![
            change("one", same.clone(), evidence.clone(), 4, ReReview),
            change("tie", same.clone(), evidence.clone(), 4, Repair),
            change("older", same.clone(), evidence.clone(), 3, SpecIssue),
            change("no-claim", None, evidence.clone(), 7, SpecIssue),
            change("other", same, EvidenceId::from("other"), 9, SpecIssue),
        ];
        let expected = vec![
            Repair,
            Repair,
            Repair,
            ReReview,
            SpecIssue,
            dismissed("first"),
            dismissed("second"),
        ];
        assert_eq!(evidence_dispositions(&facts, &facts.evidence[0]), expected);
        // 同時走過直接查找和建立索引的路徑。
        let EvidenceVerdict::Fail { findings } = &mut facts.evidence[0].verdict else {
            unreachable!()
        };
        findings.extend((0..16).map(|_| finding("b", SpecIssue)));
        let result = evidence_dispositions(&facts, &facts.evidence[0]);
        assert_eq!(result[..16], [const { Repair }; 16]);
        assert_eq!(result[16..], expected);
        assert_eq!(
            first_spec_issue_finding(&facts, &evidence).as_deref(),
            Some("a")
        );
        facts.decisions.clear();
        assert_eq!(
            first_spec_issue_finding(&facts, &evidence).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn evidence_order_falls_back_as_a_group_and_keeps_the_last_equal_key() {
        let mut facts = development_candidate();
        let job = &facts.jobs[0];
        let evidence = |id: &str, attempt| {
            let mut item = facts.evidence[0].clone();
            item.id = EvidenceId::from(id);
            item.origin = JobRef {
                job: job.r#ref.job.clone(),
                attempt,
            };
            item
        };
        let first = evidence("z", 1);
        let second = evidence("b", 2);
        let third = evidence("a", 3);
        let mut last = second.clone();
        last.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        let items = [&third, &second, &first, &last];
        let source = candidate(&facts);
        facts.candidates.clear();
        for (item, seq) in [(&first, 99), (&second, 9), (&second, 1)] {
            let mut accepted = source.clone();
            let record = accepted.accepted.as_mut().unwrap();
            record.by_job = Some(item.origin.clone());
            record.seq = Seq(seq);
            facts.candidates.push(accepted);
        }
        for (item, seq) in [(&first, 0), (&third, 10), (&third, 5)] {
            facts.pending_results.push(JobResult {
                binding: crate::job::JobResultBinding {
                    job: item.origin.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: "instance".into(),
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: job.input.expected_build,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::json!({}),
                },
                used_skills: Vec::new(),
                result_seq: Seq(seq),
                terminal_exit: Some(0),
            });
        }
        // 序號不全時，同一 job 的結果（即使為 0）優先於 candidate，並區分每次嘗試。
        facts.evidence_seq =
            BTreeMap::from([(first.id.clone(), Seq(100)), (third.id.clone(), Seq(1))]);
        let latest =
            |facts: &ClaimFacts| latest_evidence_by_identity(facts, &items, |e| e.origin.attempt);
        assert_eq!(latest(&facts), [&first, &last, &third]);
        // 補齊序號後只用 evidence 本身的序號，同序號依識別字決定順序。
        facts.evidence_seq.insert(second.id.clone(), Seq(1));
        assert_eq!(latest(&facts), [&third, &last, &first]);
    }

    fn accepted_conflict_resolution(
        parent: &Candidate,
        ship: &ShipCandidate,
        target: &CommitId,
        name: &str,
        seq: u64,
    ) -> Candidate {
        Candidate::new(
            parent.claim.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from(format!("{name}-tree")),
                base: target.clone(),
                work_diff: WorkDiffId::from(format!("{name}-diff")),
            },
            parent.spec_version,
            Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: parent.id.clone(),
                    ship_candidate: ship.id.clone(),
                },
            },
            Some(
                AcceptanceRecord::new(
                    Some(crate::job::JobRef {
                        job: JobId::from(format!("{name}-builder")),
                        attempt: 1,
                    }),
                    None,
                    Seq(seq),
                    CandidateChecks {
                        commit_exists: true,
                        lineage_ok: true,
                        within_allowed_scope: true,
                        branch_rules_ok: true,
                        terminal_collected: true,
                    },
                )
                .expect("accepted conflict resolution has valid checks"),
            ),
        )
    }

    fn archive_child(parent: &Candidate) -> Candidate {
        let mut accepted = parent.accepted.clone().expect("source is accepted");
        accepted.by_job = None;
        accepted.by_operation = Some(OperationId::from("archive-op"));
        accepted.seq = Seq(100);
        Candidate::new(
            parent.claim.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("archive-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from("archive-diff"),
            },
            parent.spec_version,
            Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::Archive {
                    from: parent.id.clone(),
                },
            },
            Some(accepted),
        )
    }

    #[test]
    fn candidate_refs_preserve_acceptance_order_retries_and_live_references() {
        let mut facts = development_candidate();
        let kind = GitOperationKind::CreateCandidateRef;
        facts
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .insert(kind);
        facts.authorization.allowed_git_operations.insert(kind);
        let original = candidate(&facts);
        let mut git = TestGit::default();
        facts.candidates.clear();
        for (id, commit) in [
            ("z", "z"),
            ("b", "first"),
            ("a", "a"),
            ("b", "second"),
            ("unaccepted", "d"),
            ("live", "l"),
            ("pending", "p"),
            ("requested", "r"),
        ] {
            let mut item = original.clone();
            item.id = CandidateId::from(id);
            let CandidateIdentity::Git { tree, .. } = &mut item.identity else {
                unreachable!()
            };
            *tree = TreeId::from(commit);
            git.candidate_commits
                .push((item.identity.clone(), CommitId::from(commit)));
            if id == "unaccepted" {
                item.accepted = None;
            }
            facts.candidates.push(item);
        }
        let mut recycled = crate::worktree::m2_test_support::candidate_ref(&facts.candidates[2]);
        recycled.recycled_by = Some(OperationId::from("recycled"));
        facts.candidate_refs = vec![
            recycled,
            crate::worktree::m2_test_support::candidate_ref(&facts.candidates[5]),
        ];
        let mut failed = failed_resync_operation(
            &facts,
            &CommitId::from("z"),
            &CommitId::from("T0"),
            GitOperationFailure::Conflict,
        );
        failed.kind = kind;
        failed.candidate = Some(CandidateId::from("z"));
        let mut pending = failed.clone();
        pending.id = OperationId::from("pending");
        pending.candidate = Some(CandidateId::from("pending"));
        pending.result = None;
        facts.git_operations = vec![failed, pending];
        let producer = |id: &str, commit: &str| {
            Producer::Git(GitOperationIntent::CreateCandidateRef {
                candidate: CandidateId::from(id),
                source_commit: CommitId::from(commit),
            })
        };
        let existing = [producer("requested", "r")];
        let expected = [
            producer("a", "a"),
            producer("b", "first"),
            producer("b", "second"),
            producer("z", "z"),
        ];
        assert_eq!(candidate_ref_producers(&facts, &git, &existing), expected);
        for _ in 0..17 {
            facts.candidates.push(facts.candidates[5].clone());
            facts.candidate_refs.push(facts.candidate_refs[0].clone());
            facts.git_operations.push(facts.git_operations[1].clone());
        }
        assert_eq!(candidate_ref_producers(&facts, &git, &existing), expected);
        facts.authorization.allowed_git_operations.remove(&kind);
        assert!(candidate_ref_producers(&facts, &git, &existing).is_empty());
    }

    #[test]
    fn m2_adv_08_successful_candidate_ref_closes_only_its_ship_source() {
        let mut facts = development_candidate();
        let source = candidate(&facts).id;
        facts
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .insert(GitOperationKind::CreateCandidateRef);
        let succeeded = |id: &str, candidate: CandidateId| GitOperation {
            id: OperationId::from(id),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from("source-commit")),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tree"))),
            ship_candidate: None,
            candidate: Some(candidate),
            child_candidate: None,
            requested_seq: Seq(10),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(11),
            }),
        };
        facts.git_operations.push(succeeded(
            "candidate-ref-for-another-candidate",
            CandidateId::from("different-candidate"),
        ));
        assert!(successful_closing_operations(&facts, &source).is_empty());

        facts
            .git_operations
            .push(succeeded("candidate-ref-for-source", source.clone()));
        let completed = successful_closing_operations(&facts, &source);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].candidate.as_ref(), Some(&source));
    }

    fn workflow_facts(
        kind: WorkflowKind,
        params: KindParams,
        candidate_count: usize,
    ) -> ClaimFacts {
        let mut facts = ClaimFactsBuilder::development_m2().accepted_candidate("tree-a", "T0");
        if candidate_count > 1 {
            facts = facts.accepted_candidate("tree-b", "T0");
        }
        let encoded = serde_json::to_value(facts.build()).unwrap();
        let mut facts: ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = kind;
        facts.workflow.params = params;
        let identity = facts.workflow.identity();
        facts.claim.workflow = identity.clone();
        facts.plan.as_mut().expect("development plan").workflow = identity;
        facts
    }

    fn fresh_workflow_facts(kind: WorkflowKind, params: KindParams) -> ClaimFacts {
        let encoded = serde_json::to_value(ClaimFactsBuilder::development_m2().build()).unwrap();
        let mut facts: ClaimFacts = serde_json::from_value(encoded).unwrap();
        facts.workflow.kind = kind;
        facts.workflow.params = params;
        let identity = facts.workflow.identity();
        facts.claim.workflow = identity.clone();
        facts.plan.as_mut().expect("development plan").workflow = identity;
        add_claim_budget(&mut facts);
        facts
    }

    fn add_claim_budget(facts: &mut ClaimFacts) {
        facts.budgets.push(
            Budget::new(
                BudgetId::from(format!("wp10-budget-{}", facts.claim.id)),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("fixture claim budget matches claim"),
        );
    }

    fn preferred_evidence(facts: &ClaimFacts, left: &Candidate, right: &Candidate) -> Evidence {
        let (first, second) = if left.id < right.id {
            (left, right)
        } else {
            (right, left)
        };
        let first_diff = match &first.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            CandidateIdentity::Blob { .. } => unreachable!("fixture candidates are Git"),
        };
        let second_diff = match &second.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            CandidateIdentity::Blob { .. } => unreachable!("fixture candidates are Git"),
        };
        Evidence {
            id: EvidenceId::from("preferred-a-b"),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::CandidatePair {
                left: first.id.clone(),
                right: second.id.clone(),
            },
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::from([
                (Surface::WorkDiff, Digest::of(&(first_diff, second_diff))),
                (
                    Surface::Spec,
                    facts
                        .latest_spec
                        .as_ref()
                        .unwrap_or(&facts.spec)
                        .content_digest(),
                ),
            ]),
            verdict: EvidenceVerdict::Preferred {
                winner: first.id.clone(),
            },
            origin: JobRef {
                job: JobId::from("job-comparison"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: AgentModel {
                    harness: "review-harness".into(),
                    model: "review-model".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        }
    }

    #[test]
    fn plan_invalid_dispatches_planner_instead_of_blocking() {
        // §13.8 wp5-dev-11：§6.2「七個新錯誤都歸 PlanInvalid → 派 planner」（m1-spec §13.4）。
        // 拿掉 ship_required gate 的 pin → validate_plan_against_gates 回 ShipGateNotPinned → PlanInvalid。
        let mut facts = development_candidate();
        facts
            .plan
            .as_mut()
            .expect("development plan")
            .gate_pins
            .retain(|pin| pin.gate != GateId::from("conventions"));
        facts.budgets.push(
            crate::budget::Budget::new(
                crate::ids::BudgetId::from("plan-invalid-planner-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );
        let (mut git, _, t0, _) = target_history();
        git.tip = Some(t0.clone());
        git.history = BTreeSet::from([t0]);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("definition problems keep the derivation on the Continue path");
        };
        assert!(step
            .trace
            .definitions
            .problems
            .contains(&DefinitionProblem::PlanInvalid));
        let planner = planner_stage(&facts).id;
        assert!(
            step.actions().iter().any(|action| matches!(action,
                NextAction::ReadyJob(job) if job.stage == planner
            )),
            "PlanInvalid dispatches the planner stage: {:?}",
            step.actions()
        );
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::DefinitionUnresolved(_)
            }
        )));
    }

    #[test]
    fn s8_m2_gate_classification_uses_pinned_revision_only() {
        let facts = development_candidate();
        let pin = GatePin {
            gate: GateId::from("unit"),
            revision: GateRevision(1),
        };
        let criterion = AcceptanceCriterionId::from("AC-1");
        let (git, _, _, _) = target_history();
        let mut first_derivation = None;
        for reverse in [false, true] {
            let mut shuffled = facts.clone();
            let old = shuffled
                .gates
                .iter_mut()
                .find(|gate| gate.id == pin.gate && gate.revision == pin.revision)
                .expect("pinned gate");
            old.evidence_surfaces =
                BTreeSet::from([Surface::WorkDiff, Surface::Base, Surface::Spec]);
            let mut newer = old.clone();
            newer.revision = GateRevision(2);
            newer.evidence_surfaces = BTreeSet::from([Surface::IntegrationTree]);
            shuffled.gates.push(newer);
            shuffled.gates.push(Gate {
                id: GateId::from("un-pinned-integration"),
                revision: GateRevision(1),
                how_to_execute: "test".into(),
                required_environment: String::new(),
                evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),
                ship_required: false,
                implementation_paths: BTreeSet::new(),
            });
            if reverse {
                shuffled.gates.reverse();
            }
            let plan = shuffled.plan.as_ref().expect("plan");
            assert!(plan.gate_pins.iter().any(|candidate| candidate == &pin));
            let mapping = plan.acceptance_mapping.get(&criterion);
            assert!(!is_integration_criterion(&shuffled, mapping, &criterion));
            let reconciled = reconcile_from_facts(&shuffled);
            assert!(matches!(
                evaluate_criteria(&shuffled, &reconciled, &definitions_ok())
                    .into_iter()
                    .find(|item| item.id == criterion)
                    .expect("AC-1 evaluation")
                    .verdict,
                CriterionVerdict::Satisfied { .. }
            ));
            let derivation =
                serde_json::to_vec(&derive_next_step(&shuffled, &git, &DeterministicFallback))
                    .expect("derivation serializes deterministically");
            if let Some(first) = first_derivation.as_ref() {
                assert_eq!(
                    first, &derivation,
                    "gate vector order changed derivation bytes"
                );
            } else {
                first_derivation = Some(derivation);
            }
        }
    }

    #[test]
    fn c4_1302_build_id_mismatch_filters_already_accepted_evidence() {
        let facts = development_candidate();
        let evidence = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .expect("unit evidence");
        let mut reconciled = reconcile_from_facts(&facts);
        reconciled
            .history_only
            .push((evidence.origin.clone(), vec![BindingMismatch::BuildId]));
        let result = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-1"))
            .expect("AC-1 evaluation");
        assert_eq!(result.verdict, CriterionVerdict::Missing);
    }

    #[test]
    fn c4_1302_pending_build_id_mismatch_is_contract_violation_and_retries_stage() {
        let mut facts = development_candidate();
        let stage_id = match facts
            .plan
            .as_ref()
            .unwrap()
            .acceptance_mapping
            .get(&AcceptanceCriterionId::from("AC-1"))
            .unwrap()
        {
            AcceptanceProducer::Stage(stage) => stage.clone(),
            _ => panic!("AC-1 is produced by a stage"),
        };
        let job_index = 0;
        let mut job = facts.jobs[job_index].clone();
        job.stage = stage_id.clone();
        let evidence_index = facts
            .evidence
            .iter()
            .position(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .expect("AC-1 evidence");
        facts.evidence[evidence_index].origin = job.r#ref.clone();
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "build-mismatch-runtime".into(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "build-mismatch-nonce".into(),
        };
        job.last_runtime_envelope = Some(runtime.clone());
        job.state = JobState::Terminal { collected: true };
        job.input.expected_build = Some(BuildId(Digest([1; 32])));
        facts.jobs[job_index] = job.clone();
        facts.pending_results.push(JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: Some(BuildId(Digest([2; 32]))),
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(251),
            terminal_exit: Some(0),
        });

        let reconciled = reconcile_from_facts(&facts);
        assert!(reconciled.history_only.iter().any(|(job_ref, mismatches)| {
            job_ref == &job.r#ref && mismatches.contains(&BindingMismatch::BuildId)
        }));
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        assert_eq!(
            evaluations
                .iter()
                .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-1"))
                .unwrap()
                .verdict,
            CriterionVerdict::Missing
        );
        let (_, diagnostics) =
            evaluate_criteria_with_diagnostics(&facts, &reconciled, &definitions_ok());
        assert!(!diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Diagnostic::NonApplicableEvidence { evidence, reason: NotApplicableReason::NotAccepted }
                if evidence == &facts.evidence[evidence_index].id
        )));
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(
            producers.0.iter().any(|producer| matches!(producer,
                Producer::Stage {
                    stage,
                    reason: ProduceReason::SemanticRepair { failed_attempt },
                    ..
                } if stage == &stage_id && failed_attempt == &job.r#ref
            )),
            "BuildId mismatch must retry the same stage: {:#?}",
            producers.0
        );
    }

    #[test]
    fn c4_1302_agent_model_mismatch_filters_already_accepted_evidence() {
        let facts = development_candidate();
        let evidence = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .expect("unit evidence");
        let mut reconciled = reconcile_from_facts(&facts);
        reconciled
            .history_only
            .push((evidence.origin.clone(), vec![BindingMismatch::AgentModel]));

        let evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-1"))
            .expect("AC-1 evaluation");
        assert_eq!(evaluation.verdict, CriterionVerdict::Missing);
    }

    #[test]
    fn independent_review_fails_closed_without_a_builder_for_imported_and_child_output() {
        for origin in [
            CandidateOrigin::Imported,
            CandidateOrigin::ChildOutput(crate::ids::ClaimId::from("child-claim")),
        ] {
            for requirement in [
                IndependenceRequirement::DifferentAgentModel,
                IndependenceRequirement::DifferentHarness,
            ] {
                let mut facts = development_candidate();
                facts.authorization.independence = requirement;
                facts.candidates[0].lineage = Lineage {
                    parent: None,
                    origin: origin.clone(),
                };
                let source = facts.candidates[0].id.clone();
                let model = AgentModel {
                    harness: "different-harness".into(),
                    model: "different-model".into(),
                };
                assert!(!model_independent_for_facts(
                    &facts,
                    Some(&source),
                    Persona::Reviewer,
                    &model,
                ));
                assert!(!review_is_independent(
                    &facts,
                    &EvidenceSubject::Candidate(source),
                    &facts.evidence[1],
                    requirement,
                ));
            }
        }
    }

    #[test]
    fn cross_validation_review_deduplication_does_not_block_reviewer_gate_dispatch() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 1,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        facts.budgets.push(
            crate::budget::Budget::new(
                crate::ids::BudgetId::from("reviewer-gate-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );
        let source = candidate(&facts);
        let builder_model = facts
            .jobs
            .iter()
            .find(|job| {
                source
                    .accepted
                    .as_ref()
                    .and_then(|accepted| accepted.by_job.as_ref())
                    == Some(&job.r#ref)
            })
            .unwrap()
            .agent_model
            .clone();
        let review_model = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .provenance
            .agent_model
            .clone();
        facts.authorization.allowed_agent_models = vec![builder_model, review_model.clone()];
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        });
        facts
            .plan
            .as_mut()
            .unwrap()
            .stages
            .iter_mut()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .outputs
            .push(StageOutput::Candidate);
        let plan = facts.plan.as_ref().unwrap();
        let gate_stage = plan
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .clone();
        let review_stage = plan
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap()
            .clone();
        assert!(model_independent_for_stage(
            &facts,
            Some(&source.id),
            &gate_stage,
            &review_model,
        ));
        assert!(!model_independent_for_stage(
            &facts,
            Some(&source.id),
            &review_stage,
            &review_model,
        ));

        let reconciled = reconcile_from_facts(&facts);
        let authorized = apply_authorization(
            &facts,
            &reconciled,
            vec![Producer::Stage {
                stage: gate_stage.id.clone(),
                input: StageInput::CurrentCandidate,
                reason: ProduceReason::Initial,
            }],
            &DeterministicFallback,
        );
        assert!(
            authorized.kept.iter().any(|producer| matches!(
                producer,
                AuthorizedProducer::Stage { stage, agent_model, .. }
                    if stage == &gate_stage.id && agent_model == &review_model
            )),
            "reviewer gate stage should remain dispatchable: kept={:?}, removed={:?}",
            authorized.kept,
            authorized.removed
        );
        assert!(authorized.removed.is_empty());
    }

    #[test]
    fn candidate_builder_job_follows_lineage_parent_for_resync_conflict_and_archive() {
        let facts = development_candidate();
        let parent = candidate(&facts);
        assert_eq!(
            candidate_builder_job(&archive_child(&parent), &facts.candidates),
            parent
                .accepted
                .as_ref()
                .and_then(|accepted| accepted.by_job.as_ref())
        );
        for origin in [
            CandidateOrigin::Resync {
                from: parent.id.clone(),
                new_base: CommitId::from("T1"),
            },
            CandidateOrigin::ConflictResolution {
                from: parent.id.clone(),
                ship_candidate: crate::ids::ShipCandidateId::from("ship-candidate"),
            },
        ] {
            let child = Candidate::new(
                parent.claim.clone(),
                CandidateIdentity::Git {
                    tree: TreeId::from("child-tree"),
                    base: CommitId::from("T0"),
                    work_diff: WorkDiffId::from("child-work-diff"),
                },
                parent.spec_version,
                Lineage {
                    parent: Some(parent.id.clone()),
                    origin,
                },
                None,
            );
            assert_eq!(
                candidate_builder_job(&child, &facts.candidates),
                parent
                    .accepted
                    .as_ref()
                    .and_then(|accepted| accepted.by_job.as_ref())
            );
        }
    }

    #[test]
    fn gate_source_check_is_git_backed_facts_only_skips_and_history_rejects_foreign_source() {
        // §13.8 wp5-dev-05／07：facts-only 推導沒有歷史權威，不驗 gate 來源；有 git 時只信 live history。
        let mut facts = development_candidate();
        let reconciled = reconcile_from_facts(&facts);
        let current = check_definitions(&facts, &reconciled, None);
        assert!(!current.problems.contains(&DefinitionProblem::PlanInvalid));

        for source in facts.gate_sources.values_mut() {
            *source = CommitId::from("unknown-target-history");
        }
        let reconciled = reconcile_from_facts(&facts);
        let facts_only = check_definitions(&facts, &reconciled, None);
        assert!(
            !facts_only
                .problems
                .contains(&DefinitionProblem::PlanInvalid),
            "facts-only 推導不驗 gate 來源（wp5-dev-07）"
        );

        let tip = facts.merge_queue.current_tip.clone();
        let mut git = TestGit {
            tip: Some(tip.clone()),
            ..TestGit::default()
        };
        git.history.insert(tip);
        let foreign = check_definitions(&facts, &reconciled, Some(&git as &dyn GitHistoryPort));
        assert!(
            foreign.problems.contains(&DefinitionProblem::PlanInvalid),
            "live history 不含 gate 來源 → GateSourceNotOnTarget → PlanInvalid"
        );

        git.history.insert(CommitId::from("unknown-target-history"));
        let on_history = check_definitions(&facts, &reconciled, Some(&git as &dyn GitHistoryPort));
        assert!(!on_history
            .problems
            .contains(&DefinitionProblem::PlanInvalid));
    }

    #[test]
    fn conflict_resolution_review_manifest_binds_the_resolution_build() {
        let mut facts = development_candidate();
        facts.budgets.push(
            crate::budget::Budget::new(
                crate::ids::BudgetId::from("resolution-review-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .expect("claim budget owner matches its scope"),
        );
        let source = candidate(&facts);
        let resolution = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resolved-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from("resolved-work-diff"),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source.id.clone(),
                    ship_candidate: ShipCandidateId::from("conflicted-ship"),
                },
            },
            None,
        );
        facts.candidates.push(resolution.clone());
        let reconciled = reconcile_from_facts(&facts);
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        let authorized = apply_authorization(
            &facts,
            &reconciled,
            vec![Producer::Stage {
                stage: review_stage.id.clone(),
                input: StageInput::CurrentCandidate,
                reason: ProduceReason::ConflictResolutionReview {
                    resolution: resolution.id.clone(),
                },
            }],
            &DeterministicFallback,
        );
        let manifest = authorized
            .kept
            .iter()
            .find_map(|producer| match producer {
                AuthorizedProducer::Stage {
                    reason: ProduceReason::ConflictResolutionReview { .. },
                    input_manifest,
                    ..
                } => Some(input_manifest),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "conflict resolution review was removed: kept={:?}, removed={:?}",
                    authorized.kept, authorized.removed
                )
            });
        assert_eq!(manifest.candidate_input, Some(resolution.id.clone()));
        assert_eq!(
            manifest.expected_build,
            Some(BuildId::of_candidate(&resolution.identity))
        );
        let skills = match &facts.snapshots[&SnapshotKind::SkillList].body {
            SnapshotBody::SkillList(skills) => skills,
            _ => unreachable!("fixture carries skill-list snapshot"),
        };
        assert!(crate::job::input_manifest_covers_stage(manifest, review_stage, skills).is_ok());
    }

    #[test]
    fn m3_wp10_r12_accepted_conflict_builder_keeps_its_ship_active_for_next_derivation() {
        let mut facts = development_candidate();
        let source = candidate(&facts);
        let target = facts.merge_queue.current_tip.clone();
        let ship = ship_candidate_with_gate_passes(
            &mut facts,
            &target,
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.rs".into(),
                    start: 1,
                    end: 5,
                }],
            }),
        );
        let builder_reconciled = reconcile_from_facts(&facts);
        let builder_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("build"))
            .unwrap();
        let builder_manifest = input_manifest(
            &facts,
            builder_stage,
            &StageInput::ShipCandidate,
            &builder_reconciled,
        )
        .unwrap();
        assert_eq!(
            builder_manifest.expected_build,
            Some(BuildId::of_integration_tree(match &source.identity {
                CandidateIdentity::Git { tree, .. } => tree,
                CandidateIdentity::Blob { .. } => panic!("source candidate has Git identity"),
            })),
            "a conflict builder checks out the source candidate commit/tree"
        );
        let builder = JobRef {
            job: JobId::from("accepted-conflict-builder"),
            attempt: 1,
        };
        let resolution = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resolved-tree"),
                base: facts.merge_queue.current_tip.clone(),
                work_diff: WorkDiffId::from("resolved-work-diff"),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source.id.clone(),
                    ship_candidate: ship.id.clone(),
                },
            },
            Some(
                AcceptanceRecord::new(
                    Some(builder),
                    None,
                    Seq(facts.observed_seq.0 + 2),
                    CandidateChecks {
                        commit_exists: true,
                        lineage_ok: true,
                        within_allowed_scope: true,
                        branch_rules_ok: true,
                        terminal_collected: true,
                    },
                )
                .expect("accepted conflict resolution has valid checks"),
            ),
        );
        let resolution_surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
        let resolution_evidence = facts
            .evidence
            .iter()
            .filter(|evidence| evidence.subject == EvidenceSubject::Candidate(source.id.clone()))
            .enumerate()
            .map(|(index, evidence)| {
                let mut evidence = evidence.clone();
                evidence.id = EvidenceId::from(format!("wp10-r12-resolution-evidence-{index}"));
                evidence.subject = EvidenceSubject::Candidate(resolution.id.clone());
                evidence.required_surfaces = resolution_surfaces.clone();
                evidence
            })
            .collect::<Vec<_>>();
        facts.evidence.extend(resolution_evidence);
        facts.candidates.push(resolution.clone());

        let reconciled = reconcile_from_facts(&facts);
        assert_eq!(reconciled.current_source, Some(resolution.id.clone()));
        assert_eq!(
            reconciled.active_ship.as_ref().map(|ship| &ship.id),
            Some(&ship.id),
            "accepted conflict resolution must keep its originating ship active"
        );
        let git = TestGit {
            tip: Some(facts.merge_queue.current_tip.clone()),
            ..TestGit::default()
        };
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &git,
            &DeterministicFallback,
        );
        assert!(producers.0.iter().any(|producer| matches!(
            producer,
            Producer::Ask(Question::ConflictScopeNeedsApproval {
                ship_candidate_id,
                resolution_candidate,
            }) if ship_candidate_id == &ship.id && resolution_candidate == &resolution.id
        )), "the accepted conflict builder output must continue to conflict-scope derivation: {:#?}", producers.0);
    }

    #[test]
    fn m3_wp10_r15_conflict_scope_approval_binds_resolution_and_expires_on_newer_output() {
        let mut facts = development_candidate();
        let source = candidate(&facts);
        let target = facts.merge_queue.current_tip.clone();
        let ship = ship_candidate_with_gate_passes(
            &mut facts,
            &target,
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.rs".into(),
                    start: 1,
                    end: 5,
                }],
            }),
        );
        let resolution = accepted_conflict_resolution(
            &source,
            &ship,
            &target,
            "r15-resolution",
            facts.observed_seq.0 + 2,
        );
        let copy_review_evidence =
            |facts: &mut ClaimFacts, resolution: &Candidate, prefix: &str| {
                let surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
                let copied = facts
                    .evidence
                    .iter()
                    .filter(|evidence| {
                        evidence.subject == EvidenceSubject::Candidate(source.id.clone())
                    })
                    .enumerate()
                    .map(|(index, evidence)| {
                        let mut evidence = evidence.clone();
                        evidence.id = EvidenceId::from(format!("{prefix}-{index}"));
                        evidence.subject = EvidenceSubject::Candidate(resolution.id.clone());
                        evidence.required_surfaces = surfaces.clone();
                        evidence
                    })
                    .collect::<Vec<_>>();
                facts.evidence.extend(copied);
            };
        copy_review_evidence(&mut facts, &resolution, "r15-review-first");
        facts.candidates.push(resolution.clone());

        let question = Question::ConflictScopeNeedsApproval {
            ship_candidate_id: ship.id.clone(),
            resolution_candidate: resolution.id.clone(),
        };
        let approval = crate::decision::decision_for_answer(
            &question,
            &crate::decision::AnswerRecord::Approve,
            &facts,
        )
        .expect("the current conflict-scope question accepts approval");
        let encoded = serde_json::to_value(&approval).expect("serialize approval decision");
        assert_eq!(
            encoded["final_approval"]["source_candidate"],
            resolution.id.as_ref(),
            "approval must bind to the accepted resolution candidate, not the original source"
        );
        assert_eq!(
            encoded["final_approval"]["ship_candidate_id"],
            ship.id.as_ref(),
            "approval must retain the conflicted ship candidate that scoped the question"
        );

        facts.decisions.push(Decision {
            id: DecisionId::from("r15-conflict-resolution-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: approval,
            seq: Seq(facts.observed_seq.0 + 3),
        });
        let definitions = definitions_ok();
        let git = TestGit {
            tip: Some(target.clone()),
            candidate_commits: vec![(
                resolution.identity.clone(),
                CommitId::from("r15-resolution-commit"),
            )],
            ..TestGit::default()
        };
        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions,
            &evaluate_criteria(&facts, &reconciled, &definitions),
            &git,
            &DeterministicFallback,
        );
        assert!(producers.0.iter().any(|producer| matches!(
            producer,
            Producer::Git(GitOperationIntent::FormShipCandidate { source, target: ship_target, .. })
                if source == &resolution.id
                    && ship_target.commit == target
        )), "effective approval of the resolution must form a ship from it at the unchanged target: {:#?}", producers.0);
        assert!(
            !producers.0.iter().any(|producer| matches!(
                producer,
                Producer::Ask(Question::ConflictScopeNeedsApproval { .. })
            )),
            "the approved conflict-scope question must disappear"
        );

        let newer_resolution = accepted_conflict_resolution(
            &source,
            &ship,
            &target,
            "r15-newer-resolution",
            facts.observed_seq.0 + 4,
        );
        copy_review_evidence(&mut facts, &newer_resolution, "r15-review-newer");
        facts.candidates.push(newer_resolution);
        assert_eq!(
            crate::decision::decision_for_answer(
                &question,
                &crate::decision::AnswerRecord::Approve,
                &facts,
            ),
            Err(crate::decision::AnswerError::AnswerNotApplicable),
            "an approval request for the earlier resolution must not be rebound to the newer candidate"
        );
        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions,
            &evaluate_criteria(&facts, &reconciled, &definitions),
            &git,
            &DeterministicFallback,
        );
        assert!(
            producers.0.iter().any(|producer| matches!(
                producer,
                Producer::Ask(Question::ConflictScopeNeedsApproval {
                    ship_candidate_id,
                    resolution_candidate,
                }) if ship_candidate_id == &ship.id
                    && resolution_candidate == &facts.candidates.last().unwrap().id
            )),
            "a newer resolution invalidates the prior approval and reopens the question: {:#?}",
            producers.0
        );
        assert!(
            !producers.0.iter().any(|producer| matches!(
                producer,
                Producer::Git(GitOperationIntent::FormShipCandidate { .. })
            )),
            "the superseded resolution must not form a ship"
        );
    }

    #[test]
    fn m3_wp10_r13_new_ship_on_current_resync_source_precedes_parent_conflict_ship() {
        use crate::ship_candidate::MergeStrategy;

        let mut facts = development_candidate();
        let original = candidate(&facts);
        let target = facts.merge_queue.current_tip.clone();
        let target_tip = || crate::ship_candidate::TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        };
        let old_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            original.id.clone(),
            target_tip(),
            MergeStrategy::MergeCommit,
            TreeId::from("r13-old-conflict-tree"),
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.rs".into(),
                    start: 1,
                    end: 3,
                }],
            }),
            Seq(400),
        );
        let resolution = accepted_conflict_resolution(
            &original,
            &old_ship,
            &target,
            "r13-parent-conflict-resolution",
            401,
        );
        let current_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            resolution.id.clone(),
            target_tip(),
            MergeStrategy::MergeCommit,
            TreeId::from("r13-new-integration-tree"),
            None,
            Seq(402),
        );
        facts
            .ship_candidates
            .extend([old_ship, current_ship.clone()]);
        facts.candidates.push(resolution.clone());

        let reconciled = reconcile_from_facts(&facts);

        assert_eq!(reconciled.current_source, Some(resolution.id));
        assert_eq!(
            reconciled.active_ship.as_ref().map(|ship| &ship.id),
            Some(&current_ship.id),
            "the newest ship formed from the current source and target must supersede its parent conflict ship"
        );
    }

    #[test]
    fn m3_wp10_r13_unresolved_conflict_ship_defers_integration_gate_to_conflict_builder() {
        let mut facts = development_candidate();
        let source = candidate(&facts);
        let target = facts.merge_queue.current_tip.clone();
        let ship = ship_candidate_with_gate_passes(
            &mut facts,
            &target,
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.rs".into(),
                    start: 1,
                    end: 5,
                }],
            }),
        );
        // 未解決衝突的 ship 尚無 integration 證據：只保留它的 conventions／preflight 證據。
        facts
            .evidence
            .retain(|evidence| evidence.id != EvidenceId::from("ship-gate-integration"));
        let reconciled = reconcile_from_facts(&facts);
        assert_eq!(
            reconciled.active_ship.as_ref().map(|active| &active.id),
            Some(&ship.id),
            "the unresolved conflict ship must stay the active ship"
        );

        let plan = facts.plan.as_ref().unwrap();
        let integration_criterion = facts
            .spec
            .acceptance_criteria
            .iter()
            .find(|criterion| {
                is_integration_criterion(
                    &facts,
                    plan.acceptance_mapping.get(&criterion.id),
                    &criterion.id,
                )
            })
            .expect("fixture has an integration criterion")
            .id
            .clone();
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        let integration_evaluation = evaluations
            .iter()
            .find(|evaluation| evaluation.id == integration_criterion)
            .expect("integration criterion is evaluated");
        assert!(
            matches!(integration_evaluation.verdict, CriterionVerdict::Missing),
            "integration must be missing for the conflicted ship: {integration_evaluation:#?}"
        );

        let git = TestGit {
            tip: Some(target.clone()),
            history: BTreeSet::from([target.clone()]),
            ..TestGit::default()
        };
        let (producers, ..) = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &git,
            &DeterministicFallback,
        );
        let build_stage = builder_stage(plan).expect("fixture has a builder stage");
        assert_eq!(
            producers,
            vec![Producer::Stage {
                stage: build_stage.id.clone(),
                input: StageInput::ShipCandidate,
                reason: ProduceReason::Initial,
            }],
            "an unresolved conflict must dispatch only the conflict builder, never the integration gate"
        );
        assert_eq!(build_stage.persona, Persona::Builder);
        let manifest = input_manifest(&facts, build_stage, &StageInput::ShipCandidate, &reconciled)
            .expect("conflict builder manifest");
        assert_eq!(
            manifest.expected_build,
            Some(BuildId::of_integration_tree(match &source.identity {
                CandidateIdentity::Git { tree, .. } => tree,
                CandidateIdentity::Blob { .. } => panic!("source candidate has Git identity"),
            })),
            "the conflict builder checks out the source candidate tree"
        );
    }

    /// #110：target 已前進（ship 樹 ≠ source candidate 樹）、ship 無衝突時的 expected_build 判斷。
    fn advanced_target_clean_ship_fixture() -> (ClaimFacts, Candidate, ShipCandidate) {
        use crate::ship_candidate::{MergeStrategy, TargetTip};

        let mut facts = development_candidate();
        let source = candidate(&facts);
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: facts.merge_queue.current_tip.clone(),
            },
            MergeStrategy::MergeCommit,
            TreeId::from("issue110-advanced-merged-tree"),
            None,
            Seq(600),
        );
        facts.ship_candidates.push(ship.clone());
        (facts, source, ship)
    }

    #[test]
    fn issue110_integration_repair_builder_expects_source_candidate_tree() {
        let (facts, source, ship) = advanced_target_clean_ship_fixture();
        let reconciled = reconcile_from_facts(&facts);
        assert_eq!(
            reconciled.active_ship.as_ref().map(|s| &s.id),
            Some(&ship.id)
        );
        let source_tree = match &source.identity {
            CandidateIdentity::Git { tree, .. } => tree.clone(),
            CandidateIdentity::Blob { .. } => panic!("source candidate has Git identity"),
        };
        assert_ne!(source_tree, ship.result_tree, "target advanced");
        let plan = facts.plan.as_ref().unwrap();
        let build_stage = builder_stage(plan).expect("fixture has a builder stage");
        let manifest = input_manifest(&facts, build_stage, &StageInput::ShipCandidate, &reconciled)
            .expect("repair builder manifest");
        assert_eq!(
            manifest.expected_build,
            Some(BuildId::of_candidate(&source.identity)),
            "repair builder worktree starts at the source candidate tree"
        );
        // wrapper 回報 of_integration_tree(launch_tree)；與 check_binding 的 BuildId 比對一致。
        let actual = Some(BuildId::of_integration_tree(&source_tree));
        assert_eq!(manifest.expected_build, actual);
    }

    #[test]
    fn issue110_integration_gate_stage_still_expects_merged_tree() {
        let (facts, _source, ship) = advanced_target_clean_ship_fixture();
        let reconciled = reconcile_from_facts(&facts);
        let plan = facts.plan.as_ref().unwrap();
        let gate_stage = integration_stage_for_any(plan).expect("fixture has an integration stage");
        let manifest = input_manifest(&facts, gate_stage, &StageInput::ShipCandidate, &reconciled)
            .expect("integration gate manifest");
        assert_eq!(
            manifest.expected_build,
            Some(BuildId::of_integration_tree(&ship.result_tree))
        );
    }

    #[test]
    fn m3_wp10_r13_integration_gate_follows_accepted_resolution_on_new_clean_ship() {
        use crate::ship_candidate::{MergeStrategy, TargetTip};

        let mut facts = development_candidate();
        let source = candidate(&facts);
        let target = facts.merge_queue.current_tip.clone();
        let target_tip = || TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        };
        let conflict_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            target_tip(),
            MergeStrategy::MergeCommit,
            TreeId::from("wp10-r13-conflict-tree"),
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.rs".into(),
                    start: 1,
                    end: 5,
                }],
            }),
            Seq(400),
        );
        let resolution = accepted_conflict_resolution(
            &source,
            &conflict_ship,
            &target,
            "wp10-r13-resolution",
            401,
        );
        // 衝突解決候選被接受後，以它為來源形成的新 ship 不帶衝突。
        let clean_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            resolution.id.clone(),
            target_tip(),
            MergeStrategy::MergeCommit,
            TreeId::from("wp10-r13-clean-tree"),
            None,
            Seq(402),
        );
        // 讓 resolution 沿用來源候選的 AC-1／AC-2 證據，使 criterion 評估只剩 ship 層級缺口。
        let resolution_surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
        let resolution_evidence = facts
            .evidence
            .iter()
            .filter(|evidence| evidence.subject == EvidenceSubject::Candidate(source.id.clone()))
            .enumerate()
            .map(|(index, evidence)| {
                let mut evidence = evidence.clone();
                evidence.id = EvidenceId::from(format!("wp10-r13-resolution-evidence-{index}"));
                evidence.subject = EvidenceSubject::Candidate(resolution.id.clone());
                evidence.required_surfaces = resolution_surfaces.clone();
                evidence
            })
            .collect::<Vec<_>>();
        facts.evidence.extend(resolution_evidence);
        facts
            .ship_candidates
            .extend([conflict_ship.clone(), clean_ship.clone()]);
        facts.candidates.push(resolution.clone());

        let reconciled = reconcile_from_facts(&facts);
        assert_eq!(reconciled.current_source, Some(resolution.id.clone()));
        assert_eq!(
            reconciled.active_ship.as_ref().map(|active| &active.id),
            Some(&clean_ship.id),
            "the clean ship formed from the accepted resolution must be active"
        );
        assert!(reconciled
            .active_ship
            .as_ref()
            .is_some_and(|active| active.conflict.is_none()));

        let plan = facts.plan.as_ref().unwrap();
        let build_stage = builder_stage(plan).expect("fixture has a builder stage");
        let integration_criterion = facts
            .spec
            .acceptance_criteria
            .iter()
            .find(|criterion| {
                is_integration_criterion(
                    &facts,
                    plan.acceptance_mapping.get(&criterion.id),
                    &criterion.id,
                )
            })
            .expect("fixture has an integration criterion")
            .id
            .clone();
        let integration_stage = mapped_stage(plan, &integration_criterion)
            .expect("integration criterion maps to a gate stage")
            .id
            .clone();
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        let git = TestGit {
            tip: Some(target.clone()),
            history: BTreeSet::from([target.clone()]),
            ..TestGit::default()
        };
        let (producers, ..) = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &git,
            &DeterministicFallback,
        );
        assert!(
            producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage { stage, input: StageInput::ShipCandidate, .. }
                    if stage == &integration_stage
            )),
            "the integration gate runs once the conflict is cleared by a new clean ship: {producers:#?}"
        );
        assert!(
            !producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage { stage, .. } if stage == &build_stage.id
            )),
            "a clean ship must not re-dispatch the conflict builder: {producers:#?}"
        );
    }

    #[test]
    fn m3_wp10_r13_current_conflict_resolution_uses_nearest_parent_ship() {
        use crate::candidate::CandidateIdentity;
        use crate::ship_candidate::{MergeStrategy, TargetTip};

        let mut facts = development_candidate();
        let original = candidate(&facts);
        let target = facts.merge_queue.current_tip.clone();
        let target_tip = || TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        };
        let first_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            original.id.clone(),
            target_tip(),
            MergeStrategy::MergeCommit,
            TreeId::from("r13-generation-one-conflict-tree"),
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "one.rs".into(),
                    start: 1,
                    end: 2,
                }],
            }),
            Seq(500),
        );
        let first_resolution = accepted_conflict_resolution(
            &original,
            &first_ship,
            &target,
            "r13-generation-one-resolution",
            501,
        );
        let second_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            first_resolution.id.clone(),
            target_tip(),
            MergeStrategy::MergeCommit,
            TreeId::from("r13-generation-two-conflict-tree"),
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "two.rs".into(),
                    start: 4,
                    end: 6,
                }],
            }),
            Seq(502),
        );
        // Pick a canonical candidate identity whose ID sorts after the first resolution. This
        // makes the old BTreeSet-based lineage scan deterministically select the wrong ship.
        let second_resolution = (0..128)
            .map(|suffix| {
                Candidate::new(
                    facts.claim.id.clone(),
                    CandidateIdentity::Git {
                        tree: TreeId::from(format!("r13-generation-two-resolution-{suffix}")),
                        base: target.clone(),
                        work_diff: WorkDiffId::from(format!(
                            "r13-generation-two-resolution-diff-{suffix}"
                        )),
                    },
                    facts.spec.version,
                    Lineage {
                        parent: Some(first_resolution.id.clone()),
                        origin: CandidateOrigin::ConflictResolution {
                            from: first_resolution.id.clone(),
                            ship_candidate: second_ship.id.clone(),
                        },
                    },
                    Some(
                        AcceptanceRecord::new(
                            Some(crate::job::JobRef {
                                job: JobId::from(format!("r13-generation-two-builder-{suffix}")),
                                attempt: 1,
                            }),
                            None,
                            Seq(503),
                            CandidateChecks {
                                commit_exists: true,
                                lineage_ok: true,
                                within_allowed_scope: true,
                                branch_rules_ok: true,
                                terminal_collected: true,
                            },
                        )
                        .expect("second resolution has valid checks"),
                    ),
                )
            })
            .find(|candidate| first_resolution.id < candidate.id)
            .expect("find a canonical candidate ID ordered after the first resolution");

        facts
            .ship_candidates
            .extend([first_ship, second_ship.clone()]);
        facts
            .candidates
            .extend([first_resolution, second_resolution.clone()]);

        let reconciled = reconcile_from_facts(&facts);

        assert_eq!(reconciled.current_source, Some(second_resolution.id));
        assert_eq!(
            reconciled.active_ship.as_ref().map(|ship| &ship.id),
            Some(&second_ship.id),
            "a multi-generation conflict must resume at the nearest unresolved parent ship"
        );
    }

    #[test]
    fn criterion_accepts_any_pinned_revision_but_distinguishes_gate_mismatches() {
        let mut facts = development_candidate();
        let evaluate = |facts: &ClaimFacts| {
            evaluate_criteria_with_diagnostics(
                facts,
                &reconcile_from_facts(facts),
                &definitions_ok(),
            )
        };
        let expected = evaluate(&facts);
        assert!(expected.1.is_empty());
        let pins = &mut facts.plan.as_mut().unwrap().gate_pins;
        let mut alternate = pins
            .iter()
            .find(|pin| pin.gate == GateId::from("unit"))
            .unwrap()
            .clone();
        alternate.revision.0 += 1;
        pins.insert(0, alternate.clone());
        assert_eq!(evaluate(&facts), expected);

        let id = facts.evidence[0].id.clone();
        alternate.gate = GateId::from("another");
        let identity = alternate.identity();
        facts.evidence[0].producer = EvidenceProducer::Gate { identity };
        let reason = |facts: &ClaimFacts| {
            evaluate(facts)
                .1
                .into_iter()
                .find_map(|diagnostic| match diagnostic {
                    Diagnostic::NonApplicableEvidence { evidence, reason } if evidence == id => {
                        Some(reason)
                    }
                    _ => None,
                })
        };
        assert_eq!(
            reason(&facts),
            Some(NotApplicableReason::GateNotPinned(identity))
        );
        facts.plan.as_mut().unwrap().gate_pins.push(alternate);
        assert_eq!(reason(&facts), Some(NotApplicableReason::SubjectMismatch));
    }

    #[test]
    fn criterion_evidence_preserves_subjects_and_review_diagnostic_ids() {
        let mut facts = development_candidate();
        let tip = facts.merge_queue.current_tip.clone();
        ship_candidate_with_gate_passes(&mut facts, &tip, None);
        let evaluate = |facts: &ClaimFacts| {
            evaluate_criteria_with_diagnostics(
                facts,
                &reconcile_from_facts(facts),
                &definitions_ok(),
            )
        };
        let (expected, diagnostics) = evaluate(&facts);
        assert!(diagnostics.is_empty());
        assert!(expected
            .iter()
            .all(|e| matches!(e.verdict, CriterionVerdict::Satisfied { .. })));
        let reviewer = &facts.evidence[1];
        let mut duplicate = facts.evidence[0].clone();
        duplicate.criteria = reviewer.criteria.clone();
        duplicate.id = reviewer.id.clone();
        facts.evidence.insert(0, duplicate);
        assert_eq!(evaluate(&facts), (expected.clone(), Vec::new()));
        facts.evidence[0].id = EvidenceId::from("unrelated-gate");
        let (actual, diagnostics) = evaluate(&facts);
        assert_eq!(actual, expected);
        assert!(
            matches!(&diagnostics[..], [Diagnostic::NonApplicableEvidence { evidence, .. }] if evidence == &facts.evidence[0].id)
        );
    }

    #[test]
    fn review_diagnostics_use_whole_group_before_removing_applicable_ids() {
        let mut facts = development_candidate();
        let tip = facts.merge_queue.current_tip.clone();
        ship_candidate_with_gate_passes(&mut facts, &tip, None);
        let reviewer = facts.evidence[1].clone();
        facts.evidence_seq.remove(&reviewer.id);
        for (id, seq) in [("z", 10), ("a", 20)] {
            let mut gate = facts.evidence[0].clone();
            gate.id = EvidenceId::from(id);
            gate.criteria = reviewer.criteria.clone();
            facts.evidence_seq.insert(gate.id.clone(), Seq(seq));
            facts.evidence.push(gate);
        }
        let diagnostics = |facts: &ClaimFacts| {
            evaluate_criteria_with_diagnostics(
                facts,
                &reconcile_from_facts(facts),
                &definitions_ok(),
            )
            .1
            .into_iter()
            .map(|diagnostic| match diagnostic {
                Diagnostic::NonApplicableEvidence { evidence, .. } => evidence,
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
        };
        // 兩筆 gate 來自同一 job，缺少審查序號時才以 ID 排序。
        assert_eq!(
            diagnostics(&facts),
            [EvidenceId::from("a"), EvidenceId::from("z")]
        );
        facts.evidence_seq.insert(reviewer.id, Seq(30));
        assert_eq!(
            diagnostics(&facts),
            [EvidenceId::from("z"), EvidenceId::from("a")]
        );
    }

    #[test]
    fn evidence_lookups_keep_first_match_after_a_later_hit_or_miss() {
        let mut facts = development_candidate();
        let first = facts.gates[0].clone();
        let mut duplicate = first.clone();
        duplicate.implementation_paths.insert("different.rs".into());
        facts.gates.insert(1, duplicate);
        let mut gates = evidence_gates(&facts.gates);
        let last = facts.gates.last().unwrap();
        assert_eq!(gates(last.identity()), Some(last));
        assert_eq!(gates(GateIdentity(Digest([0; 32]))), None);
        assert_eq!(gates(first.identity()), Some(&first));
        let mut later = candidate(&facts);
        later.id = CandidateId::from("later");
        let mut duplicate = later.clone();
        duplicate.accepted = None;
        facts.candidates.extend([later.clone(), duplicate]);
        let mut candidates = evidence_candidates(&facts.candidates);
        assert_eq!(candidates(&CandidateId::from("absent")), None);
        assert_eq!(candidates(&later.id), Some(&later));
        assert_eq!(
            candidates(&facts.candidates[0].id),
            facts.candidates.first()
        );
    }

    #[test]
    fn pending_evidence_keeps_first_job_first_completed_result_and_diagnostic_order() {
        let mut facts = development_candidate();
        let mut first = facts.evidence[0].clone();
        first.id = EvidenceId::from("z");
        let mut second = first.clone();
        second.id = EvidenceId::from("a");
        let mut other_attempt = first.clone();
        other_attempt.id = EvidenceId::from("another-attempt");
        other_attempt.origin.attempt += 1;
        facts.evidence = vec![first.clone(), other_attempt, second.clone()];
        let mut job = facts.jobs[0].clone();
        job.r#ref = first.origin.clone();
        job.persona = first.provenance.persona;
        job.agent_model = first.provenance.agent_model.clone();
        job.input.candidate_input = Some(facts.candidates[0].id.clone());
        job.last_runtime_envelope = Some(crate::job::RuntimeEnvelope {
            runtime_instance_id: "unit".into(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "unit".into(),
        });
        let result = |seq, exit| JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "unit".into(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(seq),
            terminal_exit: Some(exit),
        };
        facts.pending_results = vec![result(10, 0), result(1, 1)];
        let mut duplicate = job.clone();
        duplicate.last_runtime_envelope = None;
        facts.jobs.extend([job, duplicate]);
        let check = |facts: &ClaimFacts| {
            pending_result_evidence_admissibility(facts, &reconcile_from_facts(facts))
        };
        assert_eq!(check(&facts), (BTreeSet::new(), Vec::new()));
        facts.pending_results.reverse();
        let ids = [first.id, second.id];
        let expected = ids
            .iter()
            .cloned()
            .map(|evidence| Diagnostic::NonApplicableEvidence {
                evidence,
                reason: NotApplicableReason::NotAccepted,
            })
            .collect::<Vec<_>>();
        assert_eq!(check(&facts), (BTreeSet::from(ids.clone()), expected));
        facts.jobs.reverse();
        assert_eq!(check(&facts), (BTreeSet::from(ids), Vec::new()));
    }

    #[test]
    fn pending_result_evidence_must_pass_admissibility_and_reports_not_accepted() {
        let mut facts = development_candidate();
        let evidence_index = facts
            .evidence
            .iter()
            .position(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .expect("unit evidence");
        let mut job = facts.jobs[0].clone();
        job.persona = Persona::Builder;
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "pending-runtime".into(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "pending-nonce".into(),
        };
        job.last_runtime_envelope = Some(runtime.clone());
        job.state = JobState::Terminal { collected: true };
        facts.jobs[0] = job.clone();
        let evidence_id = facts.evidence[evidence_index].id.clone();
        facts.evidence[evidence_index].origin = job.r#ref.clone();
        facts.pending_results.push(JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(250),
            terminal_exit: Some(0),
        });

        let (evaluations, diagnostics) = evaluate_criteria_with_diagnostics(
            &facts,
            &reconcile_from_facts(&facts),
            &definitions_ok(),
        );
        assert_eq!(
            evaluations
                .iter()
                .find(|item| item.id == AcceptanceCriterionId::from("AC-1"))
                .unwrap()
                .verdict,
            CriterionVerdict::Missing
        );
        assert!(diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Diagnostic::NonApplicableEvidence { evidence, reason: NotApplicableReason::NotAccepted }
                if evidence == &evidence_id
        )));

        let definitions_without_plan = DefinitionStatus {
            ok: false,
            problems: vec![DefinitionProblem::PlanMissing],
            low_confidence: Vec::new(),
        };
        let (_, diagnostics) = evaluate_criteria_with_diagnostics(
            &facts,
            &reconcile_from_facts(&facts),
            &definitions_without_plan,
        );
        assert!(diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Diagnostic::NonApplicableEvidence { evidence, reason: NotApplicableReason::NotAccepted }
                if evidence == &evidence_id
        )));
    }

    #[test]
    fn c2_lineage_reuses_spec_only_gate_evidence_for_archive_descendant() {
        let mut facts = development_candidate();
        let parent = candidate(&facts);
        let child = archive_child(&parent);
        let unit_pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("unit"))
            .unwrap()
            .identity();
        let gate = facts
            .gates
            .iter_mut()
            .find(|gate| gate.identity() == unit_pin)
            .unwrap();
        gate.evidence_surfaces = BTreeSet::from([Surface::Spec]);
        let evidence = facts
            .evidence
            .iter_mut()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap();
        evidence.required_surfaces = BTreeMap::from([(Surface::Spec, facts.spec.content_digest())]);
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .clone();
        let job_ref = JobRef {
            job: JobId::from("archive-spec-only-gate-job"),
            attempt: 1,
        };
        evidence.origin = job_ref.clone();
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "archive-spec-only-runtime".into(),
            pid: 21,
            process_start_time: 22,
            process_group_id: 23,
            nonce: "archive-spec-only-nonce".into(),
        };
        let mut job = facts.jobs[0].clone();
        job.r#ref = job_ref.clone();
        job.stage = stage.id.clone();
        job.persona = Persona::Reviewer;
        job.agent_model = evidence.provenance.agent_model.clone();
        job.stage_contract_digest = stage.contract_digest();
        job.input.candidate_input = Some(parent.id.clone());
        job.input.expected_build = Some(BuildId::of_candidate(&parent.identity));
        job.last_runtime_envelope = Some(runtime.clone());
        job.state = JobState::Terminal { collected: true };
        let result = JobResult {
            binding: crate::job::JobResultBinding {
                job: job_ref,
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(500),
            terminal_exit: Some(0),
        };
        assert_eq!(
            crate::job::accept_job_result(&job, &result),
            crate::job::ResultAcceptance::Applied
        );
        assert!(evidence_admissible(
            evidence,
            &job,
            &[(result.clone(), crate::job::ResultAcceptance::Applied)],
            &facts.gates,
            &facts.candidates,
        )
        .is_ok());
        facts.jobs.push(job);
        facts.pending_results.push(result);
        assert!(crate::evidence::evidence_surfaces_complete(
            evidence,
            facts
                .gates
                .iter()
                .find(|gate| gate.identity() == unit_pin)
                .unwrap(),
        )
        .is_ok());
        let work_diff_gate = Gate {
            evidence_surfaces: BTreeSet::from([Surface::Spec, Surface::WorkDiff]),
            ..facts
                .gates
                .iter()
                .find(|gate| gate.identity() == unit_pin)
                .unwrap()
                .clone()
        };
        assert_eq!(
            crate::evidence::evidence_surfaces_complete(evidence, &work_diff_gate),
            Err(crate::ids::DomainError::EvidenceSurfacesIncomplete(
                Surface::WorkDiff
            ))
        );
        facts.candidates.push(child.clone());
        let mut reconciled = reconcile_from_facts(&facts);
        reconciled.current_source = Some(child.id.clone());
        assert!(facts.gates.iter().any(|gate| gate.identity() == unit_pin));
        let evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-1"))
            .unwrap();
        assert!(matches!(
            evaluation.verdict,
            CriterionVerdict::Satisfied { .. }
        ));
        assert_eq!(
            candidate_builder_job(&child, &facts.candidates),
            parent
                .accepted
                .as_ref()
                .and_then(|accepted| accepted.by_job.as_ref())
        );
    }

    #[test]
    fn c4_gate_self_modification_with_empty_touched_paths_asks_for_approval() {
        let mut facts = development_candidate();
        let current = candidate(&facts);
        facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
        facts
            .candidate_touched_paths
            .insert(current.id.clone(), BTreeSet::new());
        let reconciled = reconcile_from_facts(&facts);
        let (evaluations, diagnostics) =
            evaluate_criteria_with_diagnostics(&facts, &reconciled, &definitions_ok());
        assert!(diagnostics.iter().any(|item| matches!(
            item,
            Diagnostic::GateImplementationTouched { gate, candidate, path }
                if gate == &GateId::from("unit") && candidate == &current.id && path == "<unknown>"
        )));
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers
            .0
            .contains(&Producer::Ask(Question::ApproveGateChange {
                gate: GateId::from("unit"),
                candidate: current.id,
            })));
        assert!(producers
            .0
            .iter()
            .all(|producer| matches!(producer, Producer::Ask(Question::ApproveGateChange { .. }))));
    }

    fn approval_decision(
        facts: &ClaimFacts,
        spec_version: u32,
        candidate: &CandidateId,
        gate: &str,
        pin: &GatePin,
    ) -> crate::decision::Decision {
        crate::decision::Decision {
            id: crate::ids::DecisionId::from(format!("approve-{gate}").as_str()),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::BlockedResolved {
                reason_resolved: crate::gate::gate_change_resolution(
                    &facts.claim.id,
                    spec_version,
                    candidate,
                    &GateId::from(gate),
                    &pin.identity(),
                ),
            },
            seq: Seq(facts.observed_seq.0 + 1),
        }
    }

    fn self_modified_facts() -> ClaimFacts {
        let mut facts = development_candidate();
        let source = candidate(&facts);
        facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
        facts.candidate_touched_paths.insert(
            source.id.clone(),
            BTreeSet::from(["src/gate.rs".to_owned()]),
        );
        facts
    }

    fn asks_gate_change(facts: &ClaimFacts) -> bool {
        let reconciled = reconcile_from_facts(facts);
        let (evaluations, diagnostics) =
            evaluate_criteria_with_diagnostics(facts, &reconciled, &definitions_ok());
        let touched = diagnostics
            .iter()
            .any(|item| matches!(item, Diagnostic::GateImplementationTouched { .. }));
        let producers = find_producers_inner(
            facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &TestGit::default(),
            &DeterministicFallback,
        );
        let asked = producers
            .0
            .iter()
            .any(|p| matches!(p, Producer::Ask(Question::ApproveGateChange { .. })));
        // 診斷（證據不被採信）與詢問必須同步：核准時兩者同時消失。
        assert_eq!(touched, asked);
        asked
    }

    #[test]
    fn lineage_reused_evidence_uses_current_subject_candidate_for_approval() {
        let mut facts = self_modified_facts();
        let parent = candidate(&facts);
        let child = archive_child(&parent);
        let pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("unit"))
            .unwrap()
            .clone();
        let evidence = facts
            .evidence
            .iter()
            .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
            .unwrap()
            .clone();
        let parent_subject = EvidenceSubject::Candidate(parent.id.clone());
        let child_subject = EvidenceSubject::Candidate(child.id.clone());
        let version = facts.spec.version;
        // 只有父核准：不放行子。
        let d = approval_decision(&facts, version, &parent.id, "unit", &pin);
        facts.decisions.push(d);
        assert!(gate_implementation_diagnostic_for(
            &facts,
            &parent_subject,
            &evidence,
            &child_subject
        )
        .is_some());
        assert!(gate_implementation_diagnostic_for(
            &facts,
            &parent_subject,
            &evidence,
            &parent_subject
        )
        .is_none());
        // 子核准：解除子的問題。
        facts.decisions.clear();
        let mut d = approval_decision(&facts, version, &child.id, "unit", &pin);
        d.id = crate::ids::DecisionId::from("approve-child");
        facts.decisions.push(d);
        assert!(gate_implementation_diagnostic_for(
            &facts,
            &parent_subject,
            &evidence,
            &child_subject
        )
        .is_none());
        assert!(gate_implementation_diagnostic_for(
            &facts,
            &parent_subject,
            &evidence,
            &parent_subject
        )
        .is_some());
    }

    #[test]
    fn matching_gate_change_approval_stops_asking_and_accepts_evidence() {
        let mut facts = self_modified_facts();
        assert!(asks_gate_change(&facts));
        let source = candidate(&facts);
        let pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("unit"))
            .unwrap()
            .clone();
        let version = facts.spec.version;
        // 綁定任一項不符：仍詢問。
        for (v, c, g) in [
            (version + 1, source.id.clone(), "unit"),
            (version, CandidateId::from("other-candidate"), "unit"),
            (version, source.id.clone(), "integration"),
        ] {
            let mut wrong = facts.clone();
            let d = approval_decision(&wrong, v, &c, g, &pin);
            wrong.decisions.push(d);
            assert!(asks_gate_change(&wrong), "{v} {c} {g}");
        }
        // pin identity 不同：仍詢問。
        let mut repinned = facts.clone();
        let mut old_pin = pin.clone();
        old_pin.revision = crate::ids::GateRevision(pin.revision.0 + 7);
        let d = approval_decision(&repinned, version, &source.id, "unit", &old_pin);
        repinned.decisions.push(d);
        assert!(asks_gate_change(&repinned));
        // 相符：不再詢問，證據有效；仍不會直接合併（最終核准另計）。
        let d = approval_decision(&facts, version, &source.id, "unit", &pin);
        facts.decisions.push(d);
        assert!(!asks_gate_change(&facts));
        // 既有的已接受證據被判為有效（Satisfied），不再有 GateImplementationTouched 診斷。
        let reconciled = reconcile_from_facts(&facts);
        let (evaluations, diagnostics) =
            evaluate_criteria_with_diagnostics(&facts, &reconciled, &definitions_ok());
        assert!(diagnostics
            .iter()
            .all(|item| !matches!(item, Diagnostic::GateImplementationTouched { .. })));
        let ac1 = evaluations
            .iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-1"))
            .unwrap();
        assert!(matches!(ac1.verdict, CriterionVerdict::Satisfied { .. }));
        // 下一步推進到形成 ship candidate；不再詢問，也不會在沒有最終核准時合併。
        let (mut git, _, t0, _) = target_history();
        git.tip = Some(t0);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("核准後仍應繼續推導，不得直接結案");
        };
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )));
        assert!(step.actions().iter().all(|action| !matches!(
            action,
            NextAction::AskMainAgent(Question::ApproveGateChange { .. })
                | NextAction::GitOperation(GitOperationIntent::Merge(_))
        )));
        assert!(!facts
            .decisions
            .iter()
            .any(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_))));
    }

    /// 兩條 machine gate（unit／conventions）都有已接受證據，且 candidate 同時動到兩者的實作路徑。
    fn two_gates_self_modified_facts() -> ClaimFacts {
        let mut facts = self_modified_facts();
        let source = candidate(&facts);
        let unit_evidence = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap()
            .clone();
        let unit_surfaces = facts
            .gates
            .iter()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .evidence_surfaces
            .clone();
        // conventions 與 unit 同為 candidate 層級的 gate（不走 ship candidate）。
        let conventions_gate = facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("conventions"))
            .unwrap();
        conventions_gate.evidence_surfaces = unit_surfaces;
        let conventions = conventions_gate.identity();
        let mut extra = unit_evidence;
        extra.id = EvidenceId::from("ev-conventions-1");
        extra.criteria = BTreeSet::from([AcceptanceCriterionId::from("AC-4")]);
        extra.producer = EvidenceProducer::Gate {
            identity: conventions,
        };
        facts.evidence.push(extra);
        facts.candidate_touched_paths.insert(
            source.id.clone(),
            BTreeSet::from(["src/gate.rs".to_owned(), "scripts/gates.sh".to_owned()]),
        );
        facts
    }

    /// 回傳目前仍被詢問 ApproveGateChange 的 gate，以及下一步是否包含後續動作。
    fn asked_gates(facts: &ClaimFacts) -> (BTreeSet<GateId>, bool) {
        let (mut git, _, t0, _) = target_history();
        git.tip = Some(t0);
        let Derivation::Continue(step) = derive_next_step(facts, &git, &DeterministicFallback)
        else {
            panic!("推導應繼續");
        };
        let asked = step
            .actions()
            .iter()
            .filter_map(|action| match action {
                NextAction::AskMainAgent(Question::ApproveGateChange { gate, .. }) => {
                    Some(gate.clone())
                }
                _ => None,
            })
            .collect();
        let advanced = step.actions().iter().any(|action| {
            matches!(
                action,
                NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
            )
        });
        (asked, advanced)
    }

    #[test]
    fn approving_one_gate_keeps_asking_for_the_other_gate() {
        let mut facts = two_gates_self_modified_facts();
        let source = candidate(&facts);
        // 兩條都未核准：都詢問、不推進。
        let (asked, advanced) = asked_gates(&facts);
        assert_eq!(
            asked,
            BTreeSet::from([GateId::from("unit"), GateId::from("conventions")])
        );
        assert!(!advanced);
        let unit = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|p| p.gate == GateId::from("unit"))
            .unwrap()
            .clone();
        let version = facts.spec.version;
        let d = approval_decision(&facts, version, &source.id, "unit", &unit);
        facts.decisions.push(d);
        // 只核准 unit：conventions 仍詢問並擋住後續。
        let (asked, advanced) = asked_gates(&facts);
        assert_eq!(asked, BTreeSet::from([GateId::from("conventions")]));
        assert!(!advanced);
        assert!(!gate_change_approved(
            &facts,
            &source.id,
            &GateId::from("conventions")
        ));
    }

    #[test]
    fn gate_change_approval_blocks_enqueue_ship_and_integration_dispatch() {
        let (mut git, _, t0, _) = target_history();
        git.tip = Some(t0.clone());
        for position in [None, Some(0)] {
            let mut facts = development_candidate();
            let source = candidate(&facts);
            facts.merge_queue.position = position;
            facts.merge_queue.is_head = true;
            facts
                .gates
                .iter_mut()
                .find(|gate| gate.id == GateId::from("unit"))
                .unwrap()
                .implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
            facts.candidate_touched_paths.insert(
                source.id.clone(),
                BTreeSet::from(["src/gate.rs".to_owned()]),
            );

            let derivation = derive_next_step(&facts, &git, &DeterministicFallback);
            let Derivation::Continue(step) = derivation else {
                panic!("gate approval should keep derivation open: {derivation:?}");
            };
            assert!(step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ApproveGateChange { .. })
            )));
            assert!(step.actions().iter().all(|action| !matches!(
                action,
                NextAction::ReadyJob(_)
                    | NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
            )));
            assert!(!step.actions().iter().any(|action| matches!(
                action,
                NextAction::Waiting(WaitingCondition::MergeQueueTurn { .. })
            )));
            assert!(step.trace.queue_event.is_none());
        }

        let mut facts = development_candidate();
        let source = candidate(&facts);
        facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
        facts.candidate_touched_paths.insert(
            source.id.clone(),
            BTreeSet::from(["src/gate.rs".to_owned()]),
        );
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: facts.merge_queue.current_tip.clone(),
            },
            MergeStrategy::MergeCommit,
            TreeId::from("active-ship-tree"),
            None,
            Seq(500),
        );
        facts.ship_candidates.push(ship.clone());
        let mut reconciled = reconcile_from_facts(&facts);
        reconciled.active_ship = Some(ship);
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers
            .0
            .iter()
            .any(|producer| matches!(producer, Producer::Ask(Question::ApproveGateChange { .. }))));
        assert!(producers.0.iter().all(|producer| !matches!(
            producer,
            Producer::Stage {
                input: StageInput::ShipCandidate,
                ..
            }
        )));
    }

    #[test]
    fn gate_self_modification_requires_approval_for_pass_and_fail_evidence() {
        for verdict in [
            EvidenceVerdict::Pass,
            EvidenceVerdict::Fail {
                findings: Vec::new(),
            },
        ] {
            let mut facts = development_candidate();
            let source = candidate(&facts);
            facts
                .gates
                .iter_mut()
                .find(|gate| gate.id == GateId::from("unit"))
                .unwrap()
                .implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
            facts.candidate_touched_paths.insert(
                source.id.clone(),
                BTreeSet::from(["src/gate.rs".to_owned()]),
            );
            let evidence = facts
                .evidence
                .iter_mut()
                .find(|evidence| {
                    evidence
                        .criteria
                        .contains(&AcceptanceCriterionId::from("AC-1"))
                })
                .unwrap();
            evidence.verdict = verdict.clone();

            let reconciled = reconcile_from_facts(&facts);
            let (evaluations, diagnostics) =
                evaluate_criteria_with_diagnostics(&facts, &reconciled, &definitions_ok());
            assert!(diagnostics.iter().any(|diagnostic| matches!(
                diagnostic,
                Diagnostic::GateImplementationTouched { gate, candidate, .. }
                    if gate == &GateId::from("unit") && candidate == &source.id
            )));
            let producers = find_producers_inner(
                &facts,
                &reconciled,
                &definitions_ok(),
                &evaluations,
                &TestGit::default(),
                &DeterministicFallback,
            );
            assert!(
                producers.0.iter().any(|producer| matches!(
                    producer,
                    Producer::Ask(Question::ApproveGateChange { gate, candidate })
                        if gate == &GateId::from("unit") && candidate == &source.id
                )),
                "touched gate verdict {verdict:?} must ask for approval: {:#?}",
                producers.0
            );
            assert!(producers.0.iter().all(|producer| !matches!(
                producer,
                Producer::Stage { stage, .. } if stage == &StageId::from("unit-gate")
            )));
        }
    }

    #[test]
    fn gate_self_modification_touched_path_cases_are_candidate_aware() {
        let mut facts = development_candidate();
        let source = candidate(&facts);
        let unit_pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("unit"))
            .unwrap()
            .identity();
        facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .implementation_paths = BTreeSet::from(["src/gate.rs/".to_owned()]);
        let evidence = facts
            .evidence
            .iter()
            .find(|evidence| evidence.producer == EvidenceProducer::Gate { identity: unit_pin })
            .unwrap()
            .clone();

        facts.candidate_touched_paths.insert(
            source.id.clone(),
            BTreeSet::from(["src/gate.rs/check.rs".to_owned()]),
        );
        assert!(matches!(
            gate_implementation_diagnostic(
                &facts,
                &EvidenceSubject::Candidate(source.id.clone()),
                &evidence,
            ),
            Some(Diagnostic::GateImplementationTouched { path, .. }) if path == "src/gate.rs/"
        ));

        facts.candidate_touched_paths.remove(&source.id);
        assert!(matches!(
            gate_implementation_diagnostic(
                &facts,
                &EvidenceSubject::Candidate(source.id.clone()),
                &evidence,
            ),
            Some(Diagnostic::GateImplementationTouched { path, .. }) if path == "<unknown>"
        ));

        let empty_diff = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("empty-diff-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from(Digest::of("empty").to_string()),
            },
            facts.spec.version,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        facts
            .candidate_touched_paths
            .insert(empty_diff.id.clone(), BTreeSet::new());
        facts.candidates.push(empty_diff.clone());
        assert!(gate_implementation_diagnostic(
            &facts,
            &EvidenceSubject::Candidate(empty_diff.id),
            &evidence,
        )
        .is_none());

        let blob = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Blob {
                content_hash: Digest::of("blob-candidate"),
                artifact_type: "text/plain".to_owned(),
            },
            facts.spec.version,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        facts
            .candidate_touched_paths
            .insert(blob.id.clone(), BTreeSet::new());
        facts.candidates.push(blob.clone());
        assert!(gate_implementation_diagnostic(
            &facts,
            &EvidenceSubject::Candidate(blob.id),
            &evidence,
        )
        .is_none());
    }

    #[test]
    fn cross_validation_requires_the_configured_independent_review_count() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let candidate = candidate(&facts);
        let reconciled = reconcile_from_facts(&facts);
        let initial = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap()
            .verdict;
        assert_eq!(initial, CriterionVerdict::Missing);
        let mut second = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        second.id = EvidenceId::from("second-independent-review");
        second.origin = JobRef {
            job: JobId::from("reviewer-b"),
            attempt: 1,
        };
        second.provenance.agent_model.model = "different-model".into();
        facts.evidence.push(second);
        let satisfied = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap()
            .verdict;
        assert!(matches!(satisfied, CriterionVerdict::Satisfied { .. }));
        assert_eq!(current_source_from_facts(&facts), Some(candidate.id));
    }

    #[test]
    fn m2_adv_12_latest_reviewer_verdict_drives_count_projection_and_dispatch() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 1,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let review_index = facts
            .evidence
            .iter()
            .position(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
                    && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                    && matches!(evidence.verdict, EvidenceVerdict::Pass)
            })
            .expect("fixture has an accepted review for AC-2");
        let mut reviewer_a_pass = facts.evidence[review_index].clone();
        reviewer_a_pass.id = EvidenceId::from("reviewer-a-pass");
        reviewer_a_pass.origin.job = JobId::from("reviewer-a-first");

        let mut reviewer_a_fail = reviewer_a_pass.clone();
        reviewer_a_fail.id = EvidenceId::from("reviewer-a-fail");
        reviewer_a_fail.origin.job = JobId::from("reviewer-a-retry");
        reviewer_a_fail.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };

        let mut reviewer_b_pass = reviewer_a_pass.clone();
        reviewer_b_pass.id = EvidenceId::from("reviewer-b-pass");
        reviewer_b_pass.origin.job = JobId::from("reviewer-b");
        reviewer_b_pass.provenance.agent_model.model = "reviewer-model-b".into();

        facts.evidence.remove(review_index);
        facts.evidence.extend([
            reviewer_a_pass.clone(),
            reviewer_a_fail.clone(),
            reviewer_b_pass.clone(),
        ]);
        facts.evidence_seq = BTreeMap::from([
            (reviewer_a_pass.id.clone(), Seq(10)),
            (reviewer_b_pass.id.clone(), Seq(15)),
            (reviewer_a_fail.id.clone(), Seq(20)),
        ]);

        assert_eq!(
            reviewer_pass_count(&facts, IndependenceRequirement::DifferentAgentModel),
            1
        );
        assert_eq!(
            crate::projection::workflow_progress(&facts.workflow, &facts),
            crate::projection::WorkflowProgress::Reviews {
                satisfied: 1,
                required: 1,
            }
        );
        let evaluation =
            evaluate_criteria(&facts, &reconcile_from_facts(&facts), &definitions_ok())
                .into_iter()
                .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
                .expect("AC-2 evaluation exists");
        assert_eq!(
            evaluation.verdict,
            CriterionVerdict::Failed {
                evidence: reviewer_a_fail.id.clone(),
                dispositions: Vec::new(),
            }
        );

        let source = current_source_from_facts(&facts).expect("current source exists");
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .expect("review stage exists");
        assert!(model_independent_for_stage(
            &facts,
            Some(&source),
            review_stage,
            &reviewer_a_fail.provenance.agent_model,
        ));
    }

    #[test]
    fn astra_m2_adv_12_cross_reviewer_verdict_selection_uses_sequence_order() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let criterion = AcceptanceCriterionId::from("AC-2");
        let template = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence.criteria.contains(&criterion)
                    && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
            })
            .expect("fixture has reviewer evidence")
            .clone();
        facts.evidence.retain(|evidence| {
            !(evidence.criteria.contains(&criterion)
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        });

        let mut earlier_a = template.clone();
        earlier_a.id = EvidenceId::from("a-reviewer-earlier-fail");
        earlier_a.origin.job = JobId::from("reviewer-a");
        earlier_a.provenance.agent_model.model = "a-reviewer-model".into();
        earlier_a.verdict = EvidenceVerdict::Fail {
            findings: vec![crate::evidence::Finding {
                id: "repair".into(),
                disposition: FindingDisposition::Repair,
            }],
        };

        let mut later_b = template.clone();
        later_b.id = EvidenceId::from("z-reviewer-later-fail");
        later_b.origin.job = JobId::from("reviewer-b");
        later_b.provenance.agent_model.model = "z-reviewer-model".into();
        later_b.verdict = EvidenceVerdict::Fail {
            findings: vec![crate::evidence::Finding {
                id: "spec".into(),
                disposition: FindingDisposition::SpecIssue,
            }],
        };
        facts.evidence.extend([earlier_a.clone(), later_b.clone()]);
        facts.evidence_seq = BTreeMap::from([
            (earlier_a.id.clone(), Seq(10)),
            (later_b.id.clone(), Seq(20)),
        ]);

        let evaluate_and_derive = |facts: &ClaimFacts| {
            let evaluation =
                evaluate_criteria(facts, &reconcile_from_facts(facts), &definitions_ok())
                    .into_iter()
                    .find(|item| item.id == criterion)
                    .expect("review criterion exists");
            let (mut git, _, t0, _) = target_history();
            git.tip = Some(t0.clone());
            git.history.insert(t0);
            let derivation = derive_next_step(facts, &git, &DeterministicFallback);
            (evaluation, derivation)
        };

        let (evaluation, derivation) = evaluate_and_derive(&facts);
        assert_eq!(
            evaluation.verdict,
            CriterionVerdict::Failed {
                evidence: later_b.id.clone(),
                dispositions: vec![FindingDisposition::SpecIssue],
            }
        );
        let Derivation::Continue(step) = derivation else {
            panic!("failed review keeps the claim open");
        };
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ApproveSpecChange { evidence })
                if evidence == &later_b.id
        )));

        let mut pass_a = earlier_a.clone();
        pass_a.id = EvidenceId::from("a-reviewer-seq-10-pass");
        pass_a.verdict = EvidenceVerdict::Pass;
        let mut pass_b = later_b.clone();
        pass_b.id = EvidenceId::from("z-reviewer-seq-20-pass");
        pass_b.verdict = EvidenceVerdict::Pass;
        let mut passing_facts = facts.clone();
        passing_facts.evidence.retain(|evidence| {
            !(evidence.criteria.contains(&criterion)
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        });
        passing_facts
            .evidence
            .extend([pass_a.clone(), pass_b.clone()]);
        passing_facts.evidence_seq =
            BTreeMap::from([(pass_a.id.clone(), Seq(10)), (pass_b.id.clone(), Seq(20))]);
        let latest_pass = evaluate_criteria(
            &passing_facts,
            &reconcile_from_facts(&passing_facts),
            &definitions_ok(),
        )
        .into_iter()
        .find(|item| item.id == criterion)
        .expect("review criterion exists");
        assert_eq!(
            latest_pass.verdict,
            CriterionVerdict::Satisfied {
                evidence: pass_b.id.clone(),
            }
        );
        passing_facts.evidence.reverse();
        assert_eq!(
            evaluate_criteria(
                &passing_facts,
                &reconcile_from_facts(&passing_facts),
                &definitions_ok(),
            )
            .into_iter()
            .find(|item| item.id == criterion)
            .expect("review criterion exists"),
            latest_pass
        );

        let mut permuted = facts.clone();
        permuted.evidence.reverse();
        assert_eq!(
            evaluate_and_derive(&permuted),
            (evaluation, Derivation::Continue(step))
        );
    }

    #[test]
    fn astra_m2_adv_12_review_admission_and_criterion_scope_match_projection_and_dispatch() {
        #[derive(Clone, Copy)]
        enum InvalidAdmission {
            Subject,
            Provenance,
            BuildId,
        }

        for invalid in [
            InvalidAdmission::Subject,
            InvalidAdmission::Provenance,
            InvalidAdmission::BuildId,
        ] {
            let mut facts = workflow_facts(
                WorkflowKind::CrossValidation,
                KindParams::CrossValidation {
                    required_independent_reviews: 2,
                    independence: IndependenceRequirement::DifferentAgentModel,
                },
                2,
            );
            let source = current_source_from_facts(&facts).expect("accepted source exists");
            let source_candidate = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id == source)
                .expect("source candidate exists")
                .clone();
            let other_candidate = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id != source)
                .expect("second candidate exists")
                .clone();
            let criterion = AcceptanceCriterionId::from("AC-2");
            let mut evidence = facts
                .evidence
                .iter()
                .find(|evidence| {
                    evidence.criteria.contains(&criterion)
                        && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                })
                .expect("fixture has reviewer evidence")
                .clone();
            facts
                .evidence
                .retain(|evidence| !matches!(evidence.producer, EvidenceProducer::Reviewer { .. }));

            let reviewer_model = AgentModel {
                harness: "review-harness".into(),
                model: "origin-reviewer-model".into(),
            };
            let review_stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.id == StageId::from("review"))
                .expect("review stage exists")
                .clone();
            let mut job = facts.jobs[0].clone();
            job.r#ref = JobRef {
                job: JobId::from("admission-reviewer-origin"),
                attempt: 1,
            };
            job.stage = review_stage.id.clone();
            job.persona = Persona::Reviewer;
            job.agent_model = reviewer_model.clone();
            job.stage_contract_digest = review_stage.contract_digest();
            let input_candidate = if matches!(invalid, InvalidAdmission::Subject) {
                &other_candidate
            } else {
                &source_candidate
            };
            job.input.candidate_input = Some(input_candidate.id.clone());
            job.input.ship_candidate_input = None;
            job.input.expected_build = Some(BuildId::of_candidate(&input_candidate.identity));
            let runtime = crate::job::RuntimeEnvelope {
                runtime_instance_id: "admission-reviewer-runtime".into(),
                pid: 31,
                process_start_time: 32,
                process_group_id: 33,
                nonce: "admission-reviewer-nonce".into(),
            };
            job.last_runtime_envelope = Some(runtime.clone());
            job.state = JobState::Terminal { collected: true };

            evidence.id = EvidenceId::from("admission-rejected-review-pass");
            evidence.subject = EvidenceSubject::Candidate(source.clone());
            evidence.origin = job.r#ref.clone();
            evidence.provenance.agent_model = match invalid {
                InvalidAdmission::Provenance => AgentModel {
                    harness: "claimed-other-harness".into(),
                    model: "claimed-other-model".into(),
                },
                _ => reviewer_model.clone(),
            };
            evidence.provenance.persona = Persona::Reviewer;
            evidence.required_surfaces = source_candidate
                .surfaces(
                    facts
                        .latest_spec
                        .as_ref()
                        .unwrap_or(&facts.spec)
                        .content_digest(),
                )
                .surfaces;

            let actual_build = if matches!(invalid, InvalidAdmission::BuildId) {
                Some(BuildId(Digest::of("wrong-build-id")))
            } else {
                Some(BuildId::of_candidate(&input_candidate.identity))
            };
            let result = JobResult {
                binding: crate::job::JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: runtime.runtime_instance_id,
                    resolved_agent_model: reviewer_model.clone(),
                    actual_build,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                },
                used_skills: Vec::new(),
                result_seq: Seq(500),
                terminal_exit: Some(0),
            };
            facts.jobs.push(job);
            facts.pending_results.push(result);
            facts.evidence.push(evidence);
            facts.authorization.allowed_agent_models = vec![reviewer_model.clone()];
            facts.budgets.push(
                crate::budget::Budget::new(
                    crate::ids::BudgetId::from("admission-review-budget"),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(facts.claim.id.clone()),
                    Units(100),
                )
                .unwrap(),
            );

            let reconciled = reconcile_from_facts(&facts);
            let criterion_evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
                .into_iter()
                .find(|item| item.id == criterion)
                .expect("review criterion exists");
            assert_eq!(criterion_evaluation.verdict, CriterionVerdict::Missing);
            assert_eq!(
                reviewer_pass_count(&facts, IndependenceRequirement::DifferentAgentModel),
                0
            );
            assert_eq!(
                crate::projection::workflow_progress(&facts.workflow, &facts),
                crate::projection::WorkflowProgress::Reviews {
                    satisfied: 0,
                    required: 2,
                }
            );
            let review_stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.id == StageId::from("review"))
                .unwrap();
            assert!(model_independent_for_stage(
                &facts,
                Some(&source),
                review_stage,
                &reviewer_model,
            ));

            let (mut git, _, t0, _) = target_history();
            git.tip = Some(t0.clone());
            git.history.insert(t0);
            let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("rejected review evidence leaves the claim open");
            };
            assert!(
                step.actions().iter().any(|action| matches!(
                    action,
                    NextAction::ReadyJob(job)
                        if job.stage == StageId::from("review") && job.agent_model == reviewer_model
                )),
                "actions: {:?}; producers: {:?}; scheduled: {:?}",
                step.actions(),
                step.trace.producers,
                step.trace.scheduled
            );
        }
    }

    #[test]
    fn astra_m2_adv_12_other_criterion_pass_does_not_block_current_review_dispatch() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let criterion_x = AcceptanceCriterionId::from("AC-2");
        let criterion_y = AcceptanceCriterionId::from("AC-REVIEW-Y");
        let review_criterion = facts
            .spec
            .acceptance_criteria
            .iter()
            .find(|criterion| criterion.id == criterion_x)
            .expect("review criterion exists")
            .clone();
        let mut second_criterion = review_criterion.clone();
        second_criterion.id = criterion_y.clone();
        facts.spec.acceptance_criteria.push(second_criterion);
        let mapped_stage = facts.plan.as_ref().unwrap().acceptance_mapping[&criterion_x].clone();
        facts
            .plan
            .as_mut()
            .unwrap()
            .acceptance_mapping
            .insert(criterion_y.clone(), mapped_stage);

        let template = facts
            .evidence
            .iter()
            .find(|evidence| evidence.criteria.contains(&criterion_x))
            .expect("fixture has AC-X evidence")
            .clone();
        let source = current_source_from_facts(&facts).expect("current source exists");
        let current_surfaces = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == source)
            .unwrap()
            .surfaces(facts.spec.content_digest())
            .surfaces;
        facts
            .evidence
            .retain(|evidence| !matches!(evidence.producer, EvidenceProducer::Reviewer { .. }));
        let mut a_pass_x = template.clone();
        a_pass_x.id = EvidenceId::from("reviewer-a-pass-x");
        a_pass_x.origin.job = JobId::from("reviewer-a-x-first");
        a_pass_x.provenance.agent_model.model = "reviewer-a-model".into();
        a_pass_x.criteria = BTreeSet::from([criterion_x.clone()]);
        a_pass_x.subject = EvidenceSubject::Candidate(source.clone());
        a_pass_x.required_surfaces = current_surfaces.clone();
        a_pass_x.verdict = EvidenceVerdict::Pass;

        let mut b_pass_x = a_pass_x.clone();
        b_pass_x.id = EvidenceId::from("reviewer-b-pass-x");
        b_pass_x.origin.job = JobId::from("reviewer-b-x");
        b_pass_x.provenance.agent_model.model = "reviewer-b-model".into();

        let mut a_fail_x = a_pass_x.clone();
        a_fail_x.id = EvidenceId::from("reviewer-a-fail-x");
        a_fail_x.origin.job = JobId::from("reviewer-a-x-retry");
        a_fail_x.verdict = EvidenceVerdict::Fail {
            findings: vec![crate::evidence::Finding {
                id: "re-review-x".into(),
                disposition: FindingDisposition::ReReview,
            }],
        };

        let mut a_pass_y = a_pass_x.clone();
        a_pass_y.id = EvidenceId::from("reviewer-a-pass-y");
        a_pass_y.origin.job = JobId::from("reviewer-a-y");
        a_pass_y.criteria = BTreeSet::from([criterion_y.clone()]);

        let mut b_pass_y = b_pass_x.clone();
        b_pass_y.id = EvidenceId::from("reviewer-b-pass-y");
        b_pass_y.origin.job = JobId::from("reviewer-b-y");
        b_pass_y.criteria = BTreeSet::from([criterion_y.clone()]);

        facts.evidence.extend([
            a_pass_x.clone(),
            b_pass_x.clone(),
            a_fail_x.clone(),
            a_pass_y.clone(),
            b_pass_y.clone(),
        ]);
        facts.evidence_seq = BTreeMap::from([
            (a_pass_x.id.clone(), Seq(10)),
            (b_pass_x.id.clone(), Seq(15)),
            (a_fail_x.id.clone(), Seq(20)),
            (a_pass_y.id.clone(), Seq(30)),
            (b_pass_y.id.clone(), Seq(31)),
        ]);
        facts.authorization.allowed_agent_models = vec![
            a_pass_x.provenance.agent_model.clone(),
            b_pass_x.provenance.agent_model.clone(),
        ];
        facts.budgets.push(
            crate::budget::Budget::new(
                crate::ids::BudgetId::from("multi-review-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap(),
        );

        let reconciled = reconcile_from_facts(&facts);
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        assert!(
            matches!(
                evaluations
                    .iter()
                    .find(|item| item.id == criterion_x)
                    .unwrap()
                    .verdict,
                CriterionVerdict::Failed { .. }
            ),
            "AC-X: {:?}; all: {:?}; source: {:?}",
            evaluations
                .iter()
                .find(|item| item.id == criterion_x)
                .unwrap(),
            evaluations,
            source
        );
        assert!(matches!(
            evaluations
                .iter()
                .find(|item| item.id == criterion_y)
                .unwrap()
                .verdict,
            CriterionVerdict::Satisfied { .. }
        ));
        assert_eq!(
            crate::projection::workflow_progress(&facts.workflow, &facts),
            crate::projection::WorkflowProgress::Reviews {
                satisfied: 1,
                required: 2,
            }
        );
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        assert!(model_independent_for_stage(
            &facts,
            Some(&source),
            review_stage,
            &a_pass_x.provenance.agent_model,
        ));
        let (mut git, _, t0, _) = target_history();
        git.tip = Some(t0.clone());
        git.history.insert(t0);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("the claim still needs a reviewer for AC-X");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(job)
                    if job.stage == StageId::from("review")
                        && job.agent_model == a_pass_x.provenance.agent_model
            )),
            "actions: {:?}; producers: {:?}; scheduled: {:?}",
            step.actions(),
            step.trace.producers,
            step.trace.scheduled
        );
    }

    #[test]
    fn astra_m2_adv_12_reviewer_eligibility_uses_only_stage_responsible_criteria() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let criterion_x = AcceptanceCriterionId::from("AC-2");
        let criterion_y = AcceptanceCriterionId::from("AC-REVIEW-Y");
        let mut criterion_y_value = facts
            .spec
            .acceptance_criteria
            .iter()
            .find(|criterion| criterion.id == criterion_x)
            .expect("review criterion exists")
            .clone();
        criterion_y_value.id = criterion_y.clone();
        facts.spec.acceptance_criteria.push(criterion_y_value);

        let plan = facts.plan.as_mut().unwrap();
        let review_stage = plan
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .expect("review stage exists")
            .clone();
        let mut other_review_stage = review_stage.clone();
        other_review_stage.id = StageId::from("review-y");
        plan.stages.push(other_review_stage);
        plan.acceptance_mapping.insert(
            criterion_y.clone(),
            AcceptanceProducer::Stage(StageId::from("review-y")),
        );

        let template = facts
            .evidence
            .iter()
            .find(|evidence| evidence.criteria.contains(&criterion_x))
            .expect("fixture has review evidence")
            .clone();
        let source = current_source_from_facts(&facts).expect("current source exists");
        let current_surfaces = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == source)
            .unwrap()
            .surfaces(facts.spec.content_digest())
            .surfaces;
        facts
            .evidence
            .retain(|evidence| !matches!(evidence.producer, EvidenceProducer::Reviewer { .. }));
        let model_a = crate::authorization::AgentModel {
            harness: "review-harness-a".into(),
            model: "reviewer-a".into(),
        };
        let model_b = crate::authorization::AgentModel {
            harness: "review-harness-b".into(),
            model: "reviewer-b".into(),
        };
        let mut a_pass_x = template.clone();
        a_pass_x.id = EvidenceId::from("stage-x-a-pass");
        a_pass_x.origin.job = JobId::from("stage-x-a");
        a_pass_x.provenance.agent_model = model_a.clone();
        a_pass_x.provenance.workflow_kind = WorkflowKind::CrossValidation;
        a_pass_x.criteria = BTreeSet::from([criterion_x]);
        a_pass_x.subject = EvidenceSubject::Candidate(source.clone());
        a_pass_x.required_surfaces = current_surfaces.clone();
        let mut b_pass_y = a_pass_x.clone();
        b_pass_y.id = EvidenceId::from("stage-y-b-pass");
        b_pass_y.origin.job = JobId::from("stage-y-b");
        b_pass_y.provenance.agent_model = model_b.clone();
        b_pass_y.criteria = BTreeSet::from([criterion_y]);
        facts.evidence.extend([a_pass_x, b_pass_y]);
        facts.evidence_seq = BTreeMap::from([
            (EvidenceId::from("stage-x-a-pass"), Seq(10)),
            (EvidenceId::from("stage-y-b-pass"), Seq(20)),
        ]);
        facts.authorization.allowed_agent_models = vec![model_a.clone(), model_b];

        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        assert!(!model_independent_for_stage(
            &facts,
            Some(&source),
            stage,
            &model_a,
        ));
    }

    #[test]
    fn cross_validation_deduplicates_same_reviewer_across_parent_and_resync_child() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let parent = candidate(&facts);
        facts.merge_queue.current_tip = CommitId::from("T1");
        let mut parent_review = facts
            .evidence
            .iter_mut()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        parent_review.required_surfaces.remove(&Surface::Base);
        let parent_review_id = parent_review.id.clone();
        let parent_review_mut = facts
            .evidence
            .iter_mut()
            .find(|evidence| evidence.id == parent_review_id)
            .unwrap();
        parent_review_mut.required_surfaces.remove(&Surface::Base);

        let child = resync_child(&parent, &CommitId::from("T1"), 403);
        facts.candidates.push(child.clone());
        let mut child_review = parent_review.clone();
        child_review.id = EvidenceId::from("same-reviewer-resync-review");
        child_review.subject = EvidenceSubject::Candidate(child.id.clone());
        facts.evidence.push(child_review.clone());
        facts
            .evidence_seq
            .insert(parent_review.id.clone(), Seq(410));
        facts.evidence_seq.insert(child_review.id.clone(), Seq(411));

        let reconciled = reconcile_from_facts(&facts);
        assert_eq!(reconciled.current_source, Some(child.id.clone()));
        let evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap();
        assert_eq!(evaluation.verdict, CriterionVerdict::Missing);
        assert_eq!(
            crate::projection::workflow_progress(&facts.workflow, &facts),
            crate::projection::WorkflowProgress::Reviews {
                satisfied: 1,
                required: 2,
            }
        );

        let mut independent = child_review;
        independent.id = EvidenceId::from("independent-resync-review");
        independent.origin = JobRef {
            job: JobId::from("reviewer-independent"),
            attempt: 1,
        };
        independent.provenance.agent_model.model = "reviewer-independent-model".into();
        facts.evidence_seq.insert(independent.id.clone(), Seq(412));
        facts.evidence.push(independent);
        let satisfied = evaluate_criteria(&facts, &reconcile_from_facts(&facts), &definitions_ok())
            .into_iter()
            .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap();
        assert!(matches!(
            satisfied.verdict,
            CriterionVerdict::Satisfied { .. }
        ));
    }

    #[test]
    fn cross_validation_does_not_count_duplicate_model_and_dispatches_until_n() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let independent_model = AgentModel {
            harness: "claude".into(),
            model: "reviewer-new-model".into(),
        };
        facts
            .authorization
            .allowed_agent_models
            .push(independent_model.clone());
        let mut duplicate = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        duplicate.id = EvidenceId::from("same-model-review");
        duplicate.origin = JobRef {
            job: JobId::from("reviewer-same-model"),
            attempt: 1,
        };
        facts.evidence.push(duplicate);

        let reconciled = reconcile_from_facts(&facts);
        let evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap();
        assert_eq!(evaluation.verdict, CriterionVerdict::Missing);
        let source = current_source_from_facts(&facts).unwrap();
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        let already_passing_model = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .provenance
            .agent_model
            .clone();
        assert!(!model_independent_for_stage(
            &facts,
            Some(&source),
            review_stage,
            &already_passing_model,
        ));
        assert!(model_independent_for_stage(
            &facts,
            Some(&source),
            review_stage,
            &independent_model,
        ));
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &[evaluation],
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers.0.iter().any(|producer| matches!(producer,
            Producer::Stage { stage, .. } if stage == &StageId::from("review")
        )));
    }

    #[test]
    fn cross_validation_does_not_count_duplicate_harness_and_dispatches_until_n() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 2,
                independence: IndependenceRequirement::DifferentHarness,
            },
            1,
        );
        let independent_harness_model = AgentModel {
            harness: "openai".into(),
            model: "reviewer-model".into(),
        };
        facts
            .authorization
            .allowed_agent_models
            .push(independent_harness_model.clone());
        let mut duplicate = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        duplicate.id = EvidenceId::from("same-harness-review");
        duplicate.origin = JobRef {
            job: JobId::from("reviewer-same-harness"),
            attempt: 1,
        };
        duplicate.provenance.agent_model.model = "different-model".into();
        facts.evidence.push(duplicate);

        let reconciled = reconcile_from_facts(&facts);
        let evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
            .unwrap();
        assert_eq!(evaluation.verdict, CriterionVerdict::Missing);
        let source = current_source_from_facts(&facts).unwrap();
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        let already_passing_harness = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .provenance
            .agent_model
            .clone();
        assert!(!model_independent_for_stage(
            &facts,
            Some(&source),
            review_stage,
            &already_passing_harness,
        ));
        assert!(model_independent_for_stage(
            &facts,
            Some(&source),
            review_stage,
            &independent_harness_model,
        ));
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &[evaluation],
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers.0.iter().any(|producer| matches!(producer,
            Producer::Stage { stage, .. } if stage == &StageId::from("review")
        )));
    }

    #[test]
    fn later_independent_review_failure_overrides_earlier_cross_validation_passes() {
        let mut facts = workflow_facts(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 1,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
            1,
        );
        let mut failed = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        let pass_id = failed.id.clone();
        failed.id = EvidenceId::from("later-independent-fail");
        failed.origin = JobRef {
            job: JobId::from("reviewer-later"),
            attempt: 1,
        };
        failed.provenance.agent_model.model = "later-model".into();
        failed.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        facts.evidence_seq.insert(pass_id.clone(), Seq(10));
        facts.evidence_seq.insert(failed.id.clone(), Seq(11));
        facts.evidence.push(failed.clone());

        let evaluation =
            evaluate_criteria(&facts, &reconcile_from_facts(&facts), &definitions_ok())
                .into_iter()
                .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
                .unwrap();
        assert_eq!(
            evaluation.verdict,
            CriterionVerdict::Failed {
                evidence: failed.id,
                dispositions: Vec::new(),
            }
        );
    }

    #[test]
    fn later_review_failure_overrides_pass_even_when_model_differs() {
        let mut facts = development_candidate();
        let mut failed = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
                    && matches!(evidence.verdict, EvidenceVerdict::Pass)
            })
            .unwrap()
            .clone();
        let pass_id = failed.id.clone();
        failed.id = EvidenceId::from("later-review-fail");
        failed.origin = JobRef {
            job: JobId::from("reviewer-later"),
            attempt: 1,
        };
        failed.provenance.agent_model.model = "different-review-model".into();
        failed.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        facts.evidence_seq.insert(pass_id, Seq(20));
        facts.evidence_seq.insert(failed.id.clone(), Seq(21));
        facts.evidence.push(failed.clone());

        let evaluation =
            evaluate_criteria(&facts, &reconcile_from_facts(&facts), &definitions_ok())
                .into_iter()
                .find(|item| item.id == AcceptanceCriterionId::from("AC-2"))
                .unwrap();
        assert!(
            matches!(evaluation.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == failed.id)
        );
    }

    #[test]
    fn incomplete_evidence_sequences_fall_back_as_a_group_to_m1_order() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            2,
        );
        facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .implementation_paths
            .clear();
        let mut passed = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap()
            .clone();
        let passed_origin = facts.candidates[0]
            .accepted
            .as_ref()
            .and_then(|accepted| accepted.by_job.clone())
            .expect("first candidate was built by a job");
        let failed_origin = facts.candidates[1]
            .accepted
            .as_ref()
            .and_then(|accepted| accepted.by_job.clone())
            .expect("second candidate was built by a job");
        facts.candidates[0].accepted.as_mut().unwrap().seq = Seq(10);
        facts.candidates[1].accepted.as_mut().unwrap().seq = Seq(20);
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        });
        passed.id = EvidenceId::from("ordered-pass");
        passed.origin = passed_origin;
        passed.subject = EvidenceSubject::Candidate(facts.candidates[1].id.clone());
        passed.required_surfaces = BTreeMap::from([(
            Surface::Spec,
            facts
                .latest_spec
                .as_ref()
                .unwrap_or(&facts.spec)
                .content_digest(),
        )]);
        let mut failed = passed.clone();
        failed.id = EvidenceId::from("ordered-fail");
        failed.origin = failed_origin;
        failed.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        facts.evidence.extend([passed.clone(), failed.clone()]);
        facts.evidence_seq.insert(passed.id.clone(), Seq(500));

        let (evaluations, diagnostics) = evaluate_criteria_with_diagnostics(
            &facts,
            &reconcile_from_facts(&facts),
            &definitions_ok(),
        );
        let evaluation = evaluations
            .into_iter()
            .find(|item| item.id == AcceptanceCriterionId::from("AC-1"))
            .unwrap();
        assert!(
            matches!(&evaluation.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == &failed.id),
            "incomplete sequence set must use M1 order: {:?}; diagnostics={diagnostics:?}",
            evaluation.verdict
        );
    }

    #[test]
    fn generate_select_matches_every_stage_of_the_same_attempt_in_producer_order() {
        let mut facts = workflow_facts(
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators: 3,
                selection: crate::workflow::SelectionContract {
                    selector: "review".into(),
                    criteria: Vec::new(),
                },
            },
            1,
        );
        let plan = facts.plan.as_mut().unwrap();
        let build = plan
            .stages
            .iter()
            .find(|stage| stage.id.0 == "build")
            .unwrap()
            .clone();
        for name in ["build-3", "build-2"] {
            let mut stage = build.clone();
            stage.id = StageId::from(name);
            plan.stages.push(stage);
        }
        let mut other = facts
            .jobs
            .iter()
            .find(|job| job.stage == build.id)
            .unwrap()
            .clone();
        other.stage = StageId::from("build-2");
        let mut retry = other.clone();
        retry.r#ref.attempt += 1;
        // 讓同一案例也走到重複查詢的排序路徑。
        facts.jobs.extend(vec![retry; 17]);
        facts
            .candidates
            .extend(vec![facts.candidates[0].clone(); 17]);
        let missing = |facts: &ClaimFacts| {
            let (producers, diagnostics) =
                workflow_producers(facts, facts.plan.as_ref().unwrap()).unwrap();
            assert!(diagnostics.is_empty());
            let [Producer::Stage { stage, .. }] = producers.as_slice() else {
                panic!("應只派出第一個缺少 candidate 的 stage");
            };
            stage.clone()
        };
        assert_eq!(missing(&facts), StageId::from("build-2"));
        facts.jobs.push(other);
        assert_eq!(missing(&facts), StageId::from("build-3"));
    }

    #[test]
    fn selector_review_reuses_surfaces_but_checks_each_review() {
        let mut facts = development_candidate();
        let source = candidate(&facts);
        let stage = StageId::from("review");
        let mut job = facts.jobs[0].clone();
        let mut review = facts.evidence[1].clone();
        job.r#ref = review.origin.clone();
        job.stage = stage.clone();
        facts.jobs = vec![job];
        review.required_surfaces = source.surfaces(facts.spec.content_digest()).surfaces;
        let mut other = source.clone();
        other.id = CandidateId::from("other");
        let mut mismatch = review.clone();
        mismatch
            .required_surfaces
            .insert(Surface::Spec, Digest([99; 32]));
        let mut different = mismatch.clone();
        different.subject = EvidenceSubject::Candidate(other.id.clone());
        facts.evidence = vec![mismatch.clone(), different, mismatch];
        for candidates in [[&source, &other], [&other, &source]] {
            assert!(!has_selector_review(
                &facts,
                &stage,
                &candidates,
                &review.criteria
            ));
            facts.evidence.push(review.clone());
            assert!(has_selector_review(
                &facts,
                &stage,
                &candidates,
                &review.criteria
            ));
            facts.evidence.pop();
        }
    }

    #[test]
    fn selector_review_checks_every_candidate_surface_and_matching_attempt() {
        let mut facts = development_candidate();
        let review = facts.evidence[1].clone();
        let stage = StageId::from("review");
        let mut job = facts.jobs[0].clone();
        job.r#ref = review.origin.clone();
        job.stage = StageId::from("other");
        facts.jobs = vec![job.clone()];
        let source = candidate(&facts);
        let mut different = source.clone();
        different.identity = CandidateIdentity::Git {
            tree: TreeId::from("other-tree"),
            base: CommitId::from("other-base"),
            work_diff: WorkDiffId::from("other-diff"),
        };
        let mut valid = review.clone();
        valid.required_surfaces = source.surfaces(facts.spec.content_digest()).surfaces;
        let mut unrelated = valid.clone();
        unrelated.subject = EvidenceSubject::Candidate(CandidateId::from("other"));
        facts.evidence = vec![unrelated, valid];
        let both = [&different, &source];
        assert!(!has_selector_review(
            &facts,
            &stage,
            &both,
            &review.criteria
        ));
        job.stage = stage.clone();
        facts.jobs.push(job);
        assert!(!has_selector_review(
            &facts,
            &stage,
            &[&different],
            &review.criteria
        ));
        assert!(has_selector_review(&facts, &stage, &both, &review.criteria));
        assert!(!has_selector_review(
            &facts,
            &stage,
            &both,
            &BTreeSet::from([AcceptanceCriterionId::from("missing")])
        ));
        facts.evidence[1].accepted = false;
        assert!(!has_selector_review(
            &facts,
            &stage,
            &both,
            &BTreeSet::new()
        ));
    }

    #[test]
    fn generate_select_dispatches_selector_then_asks_for_selection() {
        let mut facts = workflow_facts(
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators: 1,
                selection: crate::workflow::SelectionContract {
                    selector: "review".into(),
                    criteria: vec![AcceptanceCriterionId::from("AC-2")],
                },
            },
            1,
        );
        let source = candidate(&facts);
        let review = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        let selector_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap()
            .clone();
        facts.evidence.retain(|evidence| evidence.id != review.id);
        facts
            .jobs
            .retain(|job| job.stage != StageId::from("review"));
        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers.0.iter().any(|producer| matches!(
            producer,
            Producer::Stage { stage, input: StageInput::Spec, .. }
                if stage == &StageId::from("review")
        )));
        assert_eq!(
            stage_seed_inputs(&facts, &selector_stage),
            BTreeMap::from([(
                source.id.0.clone(),
                BuildId::of_candidate(&source.identity).0,
            )])
        );

        let mut selector_job = facts.jobs[0].clone();
        selector_job.r#ref = review.origin.clone();
        selector_job.stage = StageId::from("review");
        facts.evidence.push(review);
        facts.jobs.push(selector_job);
        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers
            .0
            .contains(&Producer::Ask(Question::SelectCandidate {
                considered: BTreeSet::from([source.id]),
            })));

        let unmapped = AcceptanceCriterionId::from("AC-unmapped");
        facts.workflow.params = KindParams::GenerateSelect {
            generators: 1,
            selection: crate::workflow::SelectionContract {
                selector: "review".into(),
                criteria: vec![unmapped.clone()],
            },
        };
        let reconciled = reconcile_from_facts(&facts);
        let (_, _, _, _, diagnostics) = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(
            diagnostics.contains(&Diagnostic::SelectionCriterionUnmapped {
                criterion: unmapped,
            })
        );
    }

    #[test]
    fn current_candidate_selection_continues_without_asking_again() {
        let mut facts = workflow_facts(
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators: 1,
                selection: crate::workflow::SelectionContract {
                    selector: "review".into(),
                    criteria: vec![AcceptanceCriterionId::from("AC-2")],
                },
            },
            1,
        );
        let selected = candidate(&facts);
        let selector_evidence = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-2"))
            })
            .unwrap()
            .clone();
        let mut selector_job = facts.jobs[0].clone();
        selector_job.r#ref = selector_evidence.origin.clone();
        selector_job.stage = StageId::from("review");
        facts.jobs.push(selector_job);
        facts.decisions.push(crate::decision::Decision {
            id: crate::ids::DecisionId::from("selected-current-spec"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateSelected {
                selected: selected.id.clone(),
                considered: BTreeSet::from([selected.id]),
                selection_evidence: BTreeSet::from([selector_evidence.id]),
                spec_version: facts.spec.version,
            },
            seq: Seq(200),
        });

        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(!producers
            .0
            .iter()
            .any(|producer| matches!(producer, Producer::Ask(Question::SelectCandidate { .. }))));
    }

    #[test]
    fn selected_candidate_lineage_advances_to_resync_child_for_gate_input() {
        let (git, _, _, t1) = target_history();
        let mut facts = workflow_facts(
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators: 1,
                selection: crate::workflow::SelectionContract {
                    selector: "review".into(),
                    criteria: vec![AcceptanceCriterionId::from("AC-2")],
                },
            },
            1,
        );
        facts.merge_queue.current_tip = t1.clone();
        let selected = candidate(&facts);
        facts.decisions.push(crate::decision::Decision {
            id: crate::ids::DecisionId::from("selected-before-resync"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateSelected {
                selected: selected.id.clone(),
                considered: BTreeSet::from([selected.id.clone()]),
                selection_evidence: BTreeSet::new(),
                spec_version: facts.spec.version,
            },
            seq: Seq(200),
        });
        let child = resync_child(&selected, &t1, 402);
        facts.candidates.push(child.clone());

        assert_eq!(current_source_from_facts(&facts), Some(child.id.clone()));
        let reconciled = reconcile_from_facts(&facts);
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluations,
            &git,
            &DeterministicFallback,
        );
        assert!(!producers
            .0
            .iter()
            .any(|producer| matches!(producer, Producer::Git(GitOperationIntent::Resync { .. }))));
        assert!(producers.0.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                input: StageInput::CurrentCandidate,
                ..
            } if stage == &StageId::from("unit-gate")
        )));
        let unit_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap();
        let manifest = input_manifest(
            &facts,
            unit_stage,
            &StageInput::CurrentCandidate,
            &reconciled,
        )
        .unwrap();
        assert_eq!(manifest.candidate_input, Some(child.id));
    }

    #[test]
    fn comparison_tournament_generates_candidates_before_selection_with_zero_or_one() {
        for count in [0, 1] {
            let mut facts = workflow_facts(
                WorkflowKind::CompareTournament,
                KindParams::CompareTournament {
                    comparisons: ComparisonSchedule::RoundRobin,
                },
                count,
            );
            if count == 0 {
                facts.candidates.clear();
            }
            let reconciled = reconcile_from_facts(&facts);
            let producers = find_producers_inner(
                &facts,
                &reconciled,
                &definitions_ok(),
                &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
                &TestGit::default(),
                &DeterministicFallback,
            );
            assert!(
                producers.0.iter().any(|producer| matches!(
                    producer,
                    Producer::Stage { stage, .. } if stage == &StageId::from("build")
                )),
                "candidate count {count}: {:#?}",
                producers.0
            );
            assert!(!producers.0.iter().any(|producer| matches!(
                producer,
                Producer::Ask(Question::SelectCandidate { considered }) if considered.is_empty()
            )));
        }
    }

    #[test]
    fn child_outputs_share_a_walk_through_duplicate_jobs_cycles_and_dangling_ids() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            2,
        );
        let source = &facts.candidates[0].id;
        let second = &facts.candidates[1].id;
        let output = CandidateId::from("outside");
        let other = CandidateId::from("later");
        for (i, input) in [second, &output].into_iter().enumerate() {
            let CandidateOrigin::JobOutput(origin) = &facts.candidates[i].lineage.origin else {
                panic!("預期 candidate 由 job 產生");
            };
            let job = facts
                .jobs
                .iter_mut()
                .find(|job| &job.r#ref == origin)
                .unwrap();
            job.input.candidate_input = Some(input.clone());
            job.input
                .child_inputs
                .insert(ChildName::from("loop"), source.clone());
            let mut duplicate = job.clone();
            duplicate.input.candidate_input = Some(other.clone());
            facts.jobs.push(duplicate);
        }
        let mut duplicate = facts.candidates[1].clone();
        duplicate.lineage.origin = CandidateOrigin::Imported;
        facts.candidates.push(duplicate);
        let mut integrated =
            crate::child_claim::child_output_lookup(&facts, &facts.candidates[0].id);
        assert!(integrated(&facts.candidates[0].id));
        assert!(integrated(&facts.candidates[1].id));
        assert!(integrated(&output));
        assert!(!integrated(&other));
        assert!(integrated(&output));
        assert!(integrated(&facts.candidates[1].id));
    }

    #[test]
    fn latest_selection_keeps_the_last_equal_sequence_among_current_candidates() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            2,
        );
        let a = facts.candidates[0].id.clone();
        let b = facts.candidates[1].id.clone();
        let choice = |name: &str, seq: u64, selected: &CandidateId| Decision {
            id: DecisionId::from(name),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateSelected {
                selected: selected.clone(),
                considered: BTreeSet::new(),
                selection_evidence: BTreeSet::new(),
                spec_version: facts.spec.version,
            },
            seq: Seq(seq),
        };
        facts.decisions = vec![
            choice("first", 21, &a),
            choice("last", 21, &b),
            choice("earlier", 20, &a),
            choice("stale", 22, &CandidateId::from("expired")),
        ];
        let current = candidates_current_for_facts(&facts, &BTreeSet::new());
        assert_eq!(selected_current_candidate(&facts, &current), None);
        assert_eq!(latest_current_selection(&facts, &current), Some(&b));
        assert_eq!(current_source_from_facts(&facts), Some(b.clone()));

        facts.decisions.clear();
        for candidate in &mut facts.candidates {
            candidate.accepted.as_mut().unwrap().seq = Seq(20);
        }
        facts
            .candidates
            .sort_by(|left, right| right.id.cmp(&left.id));
        assert_eq!(current_source_from_facts(&facts), Some(a.max(b)));
    }

    #[test]
    fn candidate_lineage_keeps_first_parent_and_dangling_evidence_reference() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            2,
        );
        let mut a = facts.candidates[0].clone();
        let b = facts.candidates[1].clone();
        let child = archive_child(&a);
        let mut duplicate = child.clone();
        duplicate.lineage.parent = Some(b.id.clone());
        a.lineage.parent = Some(child.id.clone());
        facts.candidates = vec![a.clone(), b.clone(), child.clone(), duplicate];
        let cycle = BTreeSet::from([&a.id, &child.id]);
        assert_eq!(lineage_ids(&child.id, &facts.candidates), cycle);
        assert_eq!(candidate_descendants(&facts.candidates, [&a.id]), cycle);
        assert_eq!(
            candidate_descendants(&facts.candidates, [&b.id]),
            BTreeSet::from([&b.id])
        );

        // 缺少 parent 時，只能重用直接記錄的 evidence 來源，不可憑空增加 candidate。
        facts.candidates.remove(0);
        assert_eq!(
            lineage_ids(&child.id, &facts.candidates),
            BTreeSet::from([&child.id])
        );
        let mut evidence = preferred_evidence(&facts, &child, &a);
        evidence.subject = EvidenceSubject::Candidate(a.id);
        let surfaces = CriterionSurfaces::new(
            &facts,
            &reconcile_from_facts(&facts),
            &EvidenceSubject::Candidate(child.id),
        );
        assert_eq!(surfaces.applicability_subject(&evidence), &evidence.subject);
    }

    #[test]
    fn comparison_progress_keeps_later_pairs_byes_and_tied_winners() {
        use ComparisonSchedule::{RoundRobin, SingleElimination};
        let fixture = ClaimFactsBuilder::development_m2()
            .accepted_candidate("tree-a", "T0")
            .accepted_candidate("tree-b", "T0")
            .accepted_candidate("tree-c", "T0")
            .build();
        let mut facts: ClaimFacts =
            serde_json::from_value(serde_json::to_value(fixture).unwrap()).unwrap();
        let mut candidates = facts.candidates.clone();
        candidates.sort_by_key(|candidate| candidate.id.clone());
        let [a, b, c] = candidates.as_slice() else {
            unreachable!()
        };
        let state =
            |facts: &ClaimFacts, schedule| comparison_schedule_state(facts, &[c, b, a], schedule);
        let missing = Some((a.id.clone(), b.id.clone()));
        assert_eq!(
            state(&facts, RoundRobin),
            (0, missing.clone(), BTreeSet::new())
        );

        let mut bc = preferred_evidence(&facts, b, c);
        bc.id = EvidenceId::from("bc");
        facts.evidence.push(bc);
        assert_eq!(
            state(&facts, RoundRobin),
            (1, missing.clone(), BTreeSet::new())
        );
        assert_eq!(
            state(&facts, SingleElimination),
            (0, missing, BTreeSet::new())
        );

        let mut ab = preferred_evidence(&facts, a, b);
        ab.verdict = EvidenceVerdict::Preferred {
            winner: b.id.clone(),
        };
        facts.evidence.push(ab);
        assert_eq!(
            state(&facts, SingleElimination),
            (2, None, BTreeSet::from([b.id.clone()]))
        );

        let mut ac = preferred_evidence(&facts, a, c);
        ac.id = EvidenceId::from("ac");
        facts.evidence.push(ac);
        assert_eq!(
            state(&facts, RoundRobin),
            (3, None, BTreeSet::from([b.id.clone()]))
        );
        // b 擊敗 a，a 擊敗 c，改由 c 擊敗 b 時三方同分。
        let mut cb = preferred_evidence(&facts, b, c);
        cb.id = EvidenceId::from("cb");
        cb.verdict = EvidenceVerdict::Preferred {
            winner: c.id.clone(),
        };
        facts.evidence.push(cb);
        assert_eq!(
            state(&facts, RoundRobin),
            (
                3,
                None,
                BTreeSet::from([a.id.clone(), b.id.clone(), c.id.clone()])
            )
        );
        assert_eq!(
            state(&facts, SingleElimination),
            (2, None, BTreeSet::from([c.id.clone()]))
        );
    }

    #[test]
    fn comparison_orders_only_applicable_evidence_for_the_pair() {
        let schedule = ComparisonSchedule::RoundRobin;
        let mut facts = workflow_facts(
            WorkflowKind::CompareTournament,
            KindParams::CompareTournament {
                comparisons: schedule,
            },
            2,
        );
        let mut candidates = facts.candidates.clone();
        candidates.sort_by_key(|candidate| candidate.id.clone());
        let [a, b] = candidates.as_slice() else {
            unreachable!()
        };
        let state = |facts: &ClaimFacts| comparison_schedule_state(facts, &[a, b], schedule);
        let mut first = preferred_evidence(&facts, a, b);
        first.id = EvidenceId::from("a");
        let mut second = first.clone();
        second.id = EvidenceId::from("b");
        second.verdict = EvidenceVerdict::Preferred {
            winner: b.id.clone(),
        };
        let mut stale = second.clone();
        stale.id = EvidenceId::from("stale");
        stale
            .required_surfaces
            .insert(Surface::Spec, Digest([99; 32]));
        facts.evidence_seq =
            BTreeMap::from([(first.id.clone(), Seq(5)), (second.id.clone(), Seq(1))]);
        facts.evidence = vec![first.clone(), second.clone(), stale];
        assert_eq!(state(&facts), (1, None, BTreeSet::from([a.id.clone()])));

        // 可用資料才影響整組序號回退。同一來源和識別字並列時取最後一筆。
        facts.evidence_seq.remove(&second.id);
        assert_eq!(state(&facts), (1, None, BTreeSet::from([b.id.clone()])));
        first.id = second.id;
        facts.evidence.push(first);
        assert_eq!(state(&facts), (1, None, BTreeSet::from([a.id.clone()])));
    }

    #[test]
    fn comparison_tournament_dispatches_missing_pair_then_asks_for_selection() {
        let mut facts = workflow_facts(
            WorkflowKind::CompareTournament,
            KindParams::CompareTournament {
                comparisons: ComparisonSchedule::RoundRobin,
            },
            2,
        );
        facts
            .plan
            .as_mut()
            .unwrap()
            .stages
            .sort_by_key(|stage| usize::from(stage.outputs.contains(&StageOutput::Review)));
        let first = facts.candidates[0].clone();
        let second = facts.candidates[1].clone();
        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit::default(),
            &DeterministicFallback,
        );
        assert!(producers.0.iter().any(|producer| matches!(producer,
            Producer::Stage { stage, input: StageInput::Spec, .. } if stage == &StageId::from("review")
        )));
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap();
        let current =
            candidates_current_for_facts(&facts, &agent_model_contract_violation_jobs(&facts));
        let (_, missing, _) =
            comparison_schedule_state(&facts, &current, ComparisonSchedule::RoundRobin);
        let (left, right) = missing.expect("two candidates require a comparison");
        let identity_for = |id: &CandidateId| {
            facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == id)
                .map(|candidate| BuildId::of_candidate(&candidate.identity).0)
                .unwrap()
        };
        assert_eq!(
            stage_seed_inputs(&facts, review_stage),
            BTreeMap::from([
                ("left".to_owned(), identity_for(&left)),
                ("right".to_owned(), identity_for(&right)),
            ])
        );

        facts
            .evidence
            .push(preferred_evidence(&facts, &first, &second));
        let reconciled = reconcile_from_facts(&facts);
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit::default(),
            &DeterministicFallback,
        );
        let winner = if first.id < second.id {
            first.id.clone()
        } else {
            second.id.clone()
        };
        assert!(producers.0.iter().any(|producer| matches!(producer,
            Producer::Ask(Question::SelectCandidate { considered }) if considered == &BTreeSet::from([winner.clone()])
        )));
    }

    #[test]
    fn current_selection_without_selector_evidence_does_not_dispatch_selector() {
        let mut facts = workflow_facts(
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators: 1,
                selection: crate::workflow::SelectionContract {
                    selector: "review".into(),
                    criteria: vec![AcceptanceCriterionId::from("AC-2")],
                },
            },
            1,
        );
        let selected = candidate(&facts);
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        });
        facts
            .jobs
            .retain(|job| job.stage != StageId::from("review"));
        facts.decisions.push(crate::decision::Decision {
            id: crate::ids::DecisionId::from("selected-without-selector-evidence"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateSelected {
                selected: selected.id.clone(),
                considered: BTreeSet::from([selected.id]),
                selection_evidence: BTreeSet::new(),
                spec_version: facts.spec.version,
            },
            seq: Seq(200),
        });

        let producers = workflow_producers(&facts, facts.plan.as_ref().unwrap()).unwrap();
        assert!(producers.0.iter().all(|producer| !matches!(
            producer,
            Producer::Stage {
                stage,
                input: StageInput::Spec,
                ..
            } if stage == &StageId::from("review")
        )));
        assert!(!producers
            .0
            .iter()
            .any(|producer| matches!(producer, Producer::Ask(Question::SelectCandidate { .. }))));
    }

    #[test]
    fn comparison_without_review_stage_never_asks_from_an_empty_winner_set() {
        let mut facts = workflow_facts(
            WorkflowKind::CompareTournament,
            KindParams::CompareTournament {
                comparisons: ComparisonSchedule::RoundRobin,
            },
            2,
        );
        facts
            .plan
            .as_mut()
            .unwrap()
            .stages
            .retain(|stage| !stage.outputs.contains(&StageOutput::Review));
        assert!(facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .any(|stage| stage.persona == Persona::Reviewer
                && stage
                    .outputs
                    .iter()
                    .any(|output| matches!(output, StageOutput::Evidence { .. }))));
        let producers = workflow_producers(&facts, facts.plan.as_ref().unwrap()).unwrap();
        assert!(producers
            .0
            .contains(&Producer::Ask(Question::ResolveBlocked(
                BlockedReason::DefinitionUnresolved(vec![DefinitionProblem::PlanInvalid])
            ))));
        assert!(producers.0.iter().all(|producer| !matches!(
            producer,
            Producer::Ask(Question::SelectCandidate { .. }) | Producer::Stage { .. }
        )));
    }

    fn resync_facts() -> ClaimFacts {
        let mut facts = development_candidate();
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::Resync);
        facts
    }

    fn resync_child(parent: &Candidate, new_base: &CommitId, seq: u64) -> Candidate {
        let CandidateIdentity::Git { work_diff, .. } = &parent.identity else {
            unreachable!("Resync parent is a Git candidate")
        };
        let mut accepted = parent.accepted.clone().expect("accepted parent");
        accepted.by_job = None;
        accepted.by_operation = Some(OperationId::from(format!("resync-op-{seq}")));
        accepted.seq = Seq(seq);
        Candidate::new(
            parent.claim.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from(format!("resync-tree-{seq}")),
                base: new_base.clone(),
                work_diff: work_diff.clone(),
            },
            parent.spec_version,
            Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::Resync {
                    from: parent.id.clone(),
                    new_base: new_base.clone(),
                },
            },
            Some(accepted),
        )
    }

    fn ship_candidate_with_gate_passes(
        facts: &mut ClaimFacts,
        target: &CommitId,
        conflict: Option<ConflictInfo>,
    ) -> ShipCandidate {
        let source = facts
            .candidates
            .iter()
            .find(|candidate| candidate.accepted.is_some())
            .expect("accepted source candidate")
            .clone();
        facts.candidate_touched_paths.insert(
            source.id.clone(),
            BTreeSet::from(["src/main.rs".to_owned()]),
        );
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target.clone(),
            },
            MergeStrategy::MergeCommit,
            TreeId::from(format!("integration-tree-{target}")),
            conflict,
            Seq(300),
        );
        let spec_digest = facts
            .latest_spec
            .as_ref()
            .unwrap_or(&facts.spec)
            .content_digest();
        let surfaces = ship.surfaces(&source, spec_digest).surfaces;
        for (gate_id, criterion_id) in [
            ("integration", "AC-3"),
            ("conventions", "AC-4"),
            ("preflight-ci", "AC-5"),
        ] {
            let gate = facts
                .gates
                .iter()
                .find(|gate| gate.id == GateId::from(gate_id))
                .expect("ship gate definition");
            let required_surfaces = gate
                .evidence_surfaces
                .iter()
                .map(|surface| {
                    (
                        *surface,
                        *surfaces
                            .get(surface)
                            .expect("ship candidate provides required surface"),
                    )
                })
                .collect();
            let mut evidence = facts.evidence[0].clone();
            evidence.id = EvidenceId::from(format!("ship-gate-{gate_id}"));
            evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
            evidence.producer = EvidenceProducer::Gate {
                identity: gate.identity(),
            };
            evidence.criteria = BTreeSet::from([AcceptanceCriterionId::from(criterion_id)]);
            evidence.required_surfaces = required_surfaces;
            evidence.verdict = EvidenceVerdict::Pass;
            evidence.accepted = true;
            facts.evidence.push(evidence);
        }
        facts.ship_candidates.push(ship.clone());
        ship
    }

    #[test]
    fn latest_merge_preserves_ties_and_pending_non_merge_operations() {
        let (_, source, _, target) = target_history();
        let mut facts = resync_facts();
        let mut first =
            failed_resync_operation(&facts, &source, &target, GitOperationFailure::Conflict);
        first.kind = GitOperationKind::Merge;
        first.id = OperationId::from("merge-b");
        let mut last = first.clone();
        last.result = Some(GitOperationResult::Failed {
            failure: GitOperationFailure::ExpectedTargetMismatch {
                actual: target.clone(),
            },
            completed_seq: Seq(221),
        });
        let mut earlier = first.clone();
        earlier.id = OperationId::from("merge-a");
        let mut pending = first.clone();
        pending.kind = GitOperationKind::Resync;
        pending.requested_seq = Seq(222);
        pending.id = OperationId::from("pending");
        pending.result = None;
        let mut other = pending.clone();
        other.id = OperationId::from("another");
        other.requested_seq = Seq(223);
        facts.git_operations = vec![first.clone(), last, earlier, pending.clone(), other.clone()];

        assert_eq!(merge_operation_for(&facts), Some(&first));
        let reconciled = reconcile_from_facts(&facts);
        assert_eq!(reconciled.target_moved_to, Some(target));
        assert_eq!(reconciled.pending_git_ops, vec![other.id, pending.id]);
    }

    fn failed_resync_operation(
        facts: &ClaimFacts,
        source_commit: &CommitId,
        target: &CommitId,
        failure: GitOperationFailure,
    ) -> GitOperation {
        GitOperation {
            id: OperationId::from("failed-resync"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::Resync,
            expected_source: Some(source_commit.clone()),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: target.clone(),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(220),
            result: Some(GitOperationResult::Failed {
                failure,
                completed_seq: Seq(221),
            }),
        }
    }

    #[derive(Clone, Default)]
    struct TestGit {
        tip: Option<CommitId>,
        history: BTreeSet<CommitId>,
        candidate_commits: Vec<(CandidateIdentity, CommitId)>,
        conflicts: bool,
    }

    impl GitHistoryPort for TestGit {
        fn tip(&self, _repo: &crate::ids::RepoId, _branch: &crate::ids::BranchName) -> CommitId {
            self.tip.clone().expect("test Git has a target tip")
        }

        fn contains(
            &self,
            _repo: &crate::ids::RepoId,
            _branch: &crate::ids::BranchName,
            commit: &CommitId,
        ) -> bool {
            self.history.contains(commit)
        }

        fn tree_of(&self, _commit: &CommitId) -> Option<TreeId> {
            None
        }

        fn parents(&self, _commit: &CommitId) -> Option<Vec<CommitId>> {
            None
        }

        fn relation_to_tip(
            &self,
            _repo: &crate::ids::RepoId,
            _branch: &crate::ids::BranchName,
            commit: &CommitId,
        ) -> crate::ports::Relation {
            if self.tip.as_ref() == Some(commit) {
                crate::ports::Relation::IsTip
            } else if self.history.contains(commit) {
                crate::ports::Relation::Ancestor
            } else {
                crate::ports::Relation::NotInHistory
            }
        }

        fn merge_preview(
            &self,
            _target: &TargetTip,
            _source: &CommitId,
            _strategy: MergeStrategy,
        ) -> MergePreview {
            MergePreview {
                result_tree: TreeId::from("preview-tree"),
                conflicts: if self.conflicts {
                    vec![ConflictHunk {
                        file: "src/lib.rs".into(),
                        start: 1,
                        end: 1,
                    }]
                } else {
                    Vec::new()
                },
            }
        }

        fn find_by_expected_result(
            &self,
            _repo: &crate::ids::RepoId,
            _branch: &crate::ids::BranchName,
            _expected_target: &CommitId,
            _expected_source: Option<&CommitId>,
            _strategy: MergeStrategy,
            _expected: &ExpectedResult,
        ) -> Option<CommitId> {
            None
        }

        fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId> {
            self.candidate_commits
                .iter()
                .find(|(identity, _)| identity == candidate)
                .map(|(_, commit)| commit.clone())
        }

        fn resolution_diff(&self, _auto_merge: &TreeId, _resolved: &TreeId) -> ResolutionDiff {
            ResolutionDiff {
                regions: Vec::new(),
            }
        }
    }

    fn target_history() -> (TestGit, CommitId, CommitId, CommitId) {
        let facts = development_candidate();
        let t0 = CommitId::from("T0");
        let t1 = CommitId::from("T1");
        let candidate = &facts.candidates[0];
        let CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        } = &candidate.identity
        else {
            unreachable!("fixture source is Git")
        };
        assert_eq!(base, &t0);
        let source = CommitId::from("source-commit");
        let git = TestGit {
            tip: Some(t1.clone()),
            history: BTreeSet::from([t0.clone(), t1.clone()]),
            candidate_commits: vec![(
                CandidateIdentity::Git {
                    tree: tree.clone(),
                    base: base.clone(),
                    work_diff: work_diff.clone(),
                },
                source.clone(),
            )],
            conflicts: false,
        };
        (git, source, t0, t1)
    }

    #[test]
    fn live_tip_and_revised_authorization_apply_only_to_this_derivation() {
        let (git, _, previous, current) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = previous;
        ship_candidate_with_gate_passes(&mut facts, &current, None);
        let ready = |facts: &ClaimFacts| {
            let Derivation::Continue(step) = derive_next_step(facts, &git, &DeterministicFallback)
            else {
                panic!("預期 claim 仍有下一步");
            };
            step.actions().iter().any(|action| {
                matches!(action, NextAction::GitOperation(GitOperationIntent::Resync { new_base, .. }) if new_base.commit == current)
            })
        };
        assert!(ready(&facts));
        let mut revised = facts.authorization.clone();
        revised.version = facts.claim.authorization_version + 1;
        revised
            .allowed_git_operations
            .remove(&GitOperationKind::Resync);
        facts.authorization_latest_version = revised.version;
        facts.latest_authorization = Some(revised);
        let before = facts.clone();
        assert!(!ready(&facts));
        assert_eq!(facts, before);
        facts.latest_authorization = None;
        assert!(ready(&facts));
    }

    #[test]
    fn c2_resync_requires_moved_base_base_sensitive_criterion_clean_preview_and_authority() {
        let (git, source_commit, t0, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        ship_candidate_with_gate_passes(&mut facts, &t1, None);
        assert!(facts
            .authorization
            .allowed_git_operations
            .contains(&GitOperationKind::Resync));
        let reconciled = reconcile_from_facts(&facts);
        let evaluations = evaluate_criteria(&facts, &reconciled, &definitions_ok());
        assert_eq!(evaluations.len(), facts.spec.acceptance_criteria.len());
        assert!(
            evaluations
                .iter()
                .all(|evaluation| matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. })),
            "S0 must be fully green before Resync: {evaluations:#?}"
        );
        let derivation = derive_next_step(&facts, &git, &DeterministicFallback);
        assert!(matches!(derivation, Derivation::Continue(step)
            if step.actions().iter().any(|action| matches!(action,
                NextAction::GitOperation(GitOperationIntent::Resync { source, source_commit: actual, new_base })
                    if source == &facts.candidates[0].id && actual == &source_commit && new_base.commit == t1
            ))
        ));

        let mut no_authority = facts.clone();
        no_authority
            .authorization
            .allowed_git_operations
            .remove(&GitOperationKind::Resync);
        // §13.8 wp5-dev-08：授權不含 Resync → 不產生 Resync、也不 Blocked，走 M1 既有路徑。
        let Derivation::Continue(no_authority_step) =
            derive_next_step(&no_authority, &git, &DeterministicFallback)
        else {
            panic!("unauthorized Resync fixture must keep deriving");
        };
        assert!(!no_authority_step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Resync { .. })
                | NextAction::Blocked {
                    reason: BlockedReason::AuthorizationInsufficient(GitOperationKind::Resync)
                }
        )));
        let mut no_base_sensitive_work = facts.clone();
        no_base_sensitive_work
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap()
            .evidence_surfaces = BTreeSet::from([Surface::WorkDiff, Surface::Spec]);
        assert!(
            !matches!(derive_next_step(&no_base_sensitive_work, &git, &DeterministicFallback),
                Derivation::Continue(step) if step.actions().iter().any(|action| matches!(action, NextAction::GitOperation(GitOperationIntent::Resync { .. })))
            )
        );

        let mut conflicted_git = git.clone();
        conflicted_git.conflicts = true;
        assert!(
            !matches!(derive_next_step(&facts, &conflicted_git, &DeterministicFallback),
                Derivation::Continue(step) if step.actions().iter().any(|action| matches!(action, NextAction::GitOperation(GitOperationIntent::Resync { .. })))
            )
        );

        let mut unchanged_git = git;
        unchanged_git.tip = Some(t0);
        assert!(
            !matches!(derive_next_step(&facts, &unchanged_git, &DeterministicFallback),
                Derivation::Continue(step) if step.actions().iter().any(|action| matches!(action, NextAction::GitOperation(GitOperationIntent::Resync { .. })))
            )
        );
    }

    #[test]
    fn c2_resync_child_reuses_spec_only_gate_evidence_without_rerunning_gate() {
        let (git, _, _, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        let parent = candidate(&facts);
        let unit = facts
            .gates
            .iter_mut()
            .find(|gate| gate.id == GateId::from("unit"))
            .unwrap();
        unit.evidence_surfaces = BTreeSet::from([Surface::Spec]);
        let spec_digest = facts.spec.content_digest();
        let unit_evidence = facts
            .evidence
            .iter_mut()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap();
        unit_evidence.required_surfaces = BTreeMap::from([(Surface::Spec, spec_digest)]);
        let child = resync_child(&parent, &t1, 400);
        facts.candidates.push(child.clone());

        assert_eq!(current_source_from_facts(&facts), Some(child.id.clone()));
        let reconciled = reconcile_from_facts(&facts);
        let evaluation = evaluate_criteria(&facts, &reconciled, &definitions_ok())
            .into_iter()
            .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-1"))
            .unwrap();
        assert!(matches!(
            evaluation.verdict,
            CriterionVerdict::Satisfied { .. }
        ));
        let producers = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &git,
            &DeterministicFallback,
        );
        assert!(!producers.0.iter().any(|producer| matches!(
            producer,
            Producer::Stage { stage, .. } if stage == &StageId::from("unit-gate")
        )));
        assert!(!producers
            .0
            .iter()
            .any(|producer| matches!(producer, Producer::Git(GitOperationIntent::Resync { .. }))));
    }

    #[test]
    fn c2_resync_base_sensitive_gate_with_current_job_waits_instead_of_relaunching() {
        let (git, _, _, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        let parent = candidate(&facts);
        let child = resync_child(&parent, &t1, 401);
        let child_id = child.id.clone();
        facts.candidates.push(child.clone());
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .clone();
        let mut running = facts.jobs[0].clone();
        running.r#ref = JobRef {
            job: JobId::from("unit-gate-running"),
            attempt: 1,
        };
        running.stage = stage.id.clone();
        running.persona = Persona::Reviewer;
        running.stage_contract_digest = stage.contract_digest();
        running.input.skill_list_digest = facts.plan.as_ref().unwrap().skill_list_digest;
        running.input.candidate_input = Some(child_id);
        running.input.expected_build = Some(BuildId::of_candidate(&child.identity));
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "resync-running-runtime".into(),
            pid: 11,
            process_start_time: 12,
            process_group_id: 13,
            nonce: "resync-running-nonce".into(),
        };
        running.last_runtime_envelope = Some(runtime.clone());
        running.state = JobState::Launched(runtime);
        facts.jobs.push(running.clone());

        let derivation = derive_next_step(&facts, &git, &DeterministicFallback);
        let Derivation::Continue(step) = derivation else {
            panic!("running base-sensitive gate should wait: {derivation:?}");
        };
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::RunningJob(job)) if job == &running.r#ref
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
        )));
        assert!(!step.trace.scheduled.iter().any(|producer| matches!(
            producer,
            ScheduledProducer::ReadyJob(job) if job.stage == StageId::from("unit-gate")
        )));
    }

    #[test]
    fn m2_adv_13_skill_list_update_keeps_matching_running_stage_current_across_derivations() {
        let (git, _, _, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        let parent = candidate(&facts);
        let child = resync_child(&parent, &t1, 402);
        let child_id = child.id.clone();
        facts.candidates.push(child.clone());
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .clone();
        let skill_list_l1 = Digest([1; 32]);
        let skill_list_l2 = Digest([2; 32]);
        facts.plan.as_mut().unwrap().skill_list_digest = skill_list_l1;
        // The authoritative list advances before this job launches with L2.
        let mut running = facts.jobs[0].clone();
        running.r#ref = JobRef {
            job: JobId::from("unit-gate-skill-list-v2"),
            attempt: 1,
        };
        running.stage = stage.id.clone();
        running.persona = Persona::Reviewer;
        running.stage_contract_digest = stage.contract_digest();
        running.input.skill_list_digest = skill_list_l2;
        running.input.candidate_input = Some(child_id);
        running.input.expected_build = Some(BuildId::of_candidate(&child.identity));
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "skill-list-v2-runtime".into(),
            pid: 21,
            process_start_time: 22,
            process_group_id: 23,
            nonce: "skill-list-v2-nonce".into(),
        };
        running.last_runtime_envelope = Some(runtime.clone());
        running.state = JobState::Launched(runtime);
        facts.jobs.push(running.clone());

        for _ in 0..2 {
            let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("a current running job should keep the claim open");
            };
            assert!(step
                .trace
                .reconciled
                .running_current
                .contains(&running.r#ref));
            assert!(step.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage {
                    stage: producer_stage,
                    reason: ProduceReason::AlreadyRunning,
                    ..
                } if producer_stage == &stage.id
            )));
            assert!(!step.trace.scheduled.iter().any(|producer| matches!(
                producer,
                ScheduledProducer::ReadyJob(job) if job.stage == stage.id
            )));
        }
    }

    #[test]
    fn resync_rechecks_a_failed_criterion_repaired_from_current_candidate() {
        let (git, source_commit, _, t1) = target_history();
        let mut facts = resync_facts();
        let build = builder_stage(facts.plan.as_ref().unwrap())
            .unwrap()
            .id
            .clone();
        facts
            .plan
            .as_mut()
            .unwrap()
            .stages
            .iter_mut()
            .find(|stage| stage.id == build)
            .unwrap()
            .inputs
            .push(StageInput::CurrentCandidate);
        let mut evaluations =
            evaluate_criteria(&facts, &reconcile_from_facts(&facts), &definitions_ok());
        let failed_id = AcceptanceCriterionId::from("AC-2");
        evaluations
            .iter_mut()
            .find(|evaluation| evaluation.id == failed_id)
            .unwrap()
            .verdict = CriterionVerdict::Failed {
            evidence: EvidenceId::from("repair-fail"),
            dispositions: Vec::new(),
        };
        let target = TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: t1,
        };
        let preview = git.merge_preview(&target, &source_commit, MergeStrategy::MergeCommit);
        assert!(resync_required(
            &facts,
            &facts.candidates[0].id,
            &target,
            &source_commit,
            &preview,
            &evaluations,
        )
        .is_some());
    }

    #[test]
    fn failed_resync_conflict_or_diff_drift_enters_ship_conflict_path_without_retry() {
        let (git, source_commit, _, t1) = target_history();
        for failure in [
            GitOperationFailure::Conflict,
            GitOperationFailure::ProviderRejected {
                code: "resync-diff-drift".into(),
                message: "drift".into(),
            },
        ] {
            let mut facts = resync_facts();
            facts.git_operations.push(GitOperation {
                id: OperationId::from("failed-resync"),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::Resync,
                expected_source: Some(source_commit.clone()),
                expected_target: Some(TargetTip {
                    repo: facts.claim.repo.clone(),
                    branch: facts.claim.target_branch.clone(),
                    commit: t1.clone(),
                }),
                strategy: Some(MergeStrategy::MergeCommit),
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(220),
                result: Some(GitOperationResult::Failed {
                    failure,
                    completed_seq: Seq(221),
                }),
            });
            let derivation = derive_next_step(&facts, &git, &DeterministicFallback);
            assert!(
                matches!(derivation, Derivation::Continue(ref step)
                    if !step.actions().iter().any(|action| matches!(action,
                        NextAction::GitOperation(GitOperationIntent::Resync { .. })
                    ))
                    && step.actions().iter().any(|action| matches!(action,
                        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
                    ))
                ),
                "failed Resync must take P4 path: {derivation:?}"
            );
        }
    }

    #[test]
    fn failed_resync_with_a_conflict_ship_reuses_it_and_obeys_queue_head() {
        let (git, source_commit, _, t1) = target_history();
        for position in [0, 1] {
            let mut facts = resync_facts();
            facts.budgets.push(
                crate::budget::Budget::new(
                    crate::ids::BudgetId::from(format!("failed-resync-budget-{position}")),
                    BudgetScope::Claim,
                    BudgetOwner::Claim(facts.claim.id.clone()),
                    Units(100),
                )
                .unwrap(),
            );
            facts.merge_queue.position = Some(position);
            facts.merge_queue.is_head = position == 0;
            facts.merge_queue.ahead = if position == 0 {
                Vec::new()
            } else {
                vec![crate::ids::ClaimId::from("claim-ahead")]
            };
            facts.merge_queue.current_tip = t1.clone();
            let ship = ship_candidate_with_gate_passes(
                &mut facts,
                &t1,
                Some(ConflictInfo {
                    hunks: vec![ConflictHunk {
                        file: "src/lib.rs".into(),
                        start: 1,
                        end: 1,
                    }],
                }),
            );
            facts.git_operations.push(failed_resync_operation(
                &facts,
                &source_commit,
                &t1,
                GitOperationFailure::Conflict,
            ));
            facts.git_operations.push(GitOperation {
                id: OperationId::from("formed-conflict-ship"),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::FormShipCandidate,
                expected_source: Some(source_commit.clone()),
                expected_target: Some(ship.expected_target.clone()),
                strategy: Some(ship.strategy),
                expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(310),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: Some(ship.id.clone()),
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: Seq(311),
                }),
            });

            let derivation = derive_next_step(&facts, &git, &DeterministicFallback);
            let Derivation::Continue(step) = derivation else {
                panic!("failed Resync should continue through queue and P4: {derivation:?}");
            };
            assert!(!step.actions().iter().any(|action| matches!(
                action,
                NextAction::GitOperation(
                    GitOperationIntent::Resync { .. }
                        | GitOperationIntent::FormShipCandidate { .. }
                )
            )));
            if position == 0 {
                assert!(
                    step.actions().iter().any(|action| matches!(
                        action,
                        NextAction::ReadyJob(job)
                            if job.stage == StageId::from("build")
                                && job.input.ship_candidate_input.as_ref() == Some(&ship.id)
                    )),
                    "queue head should dispatch the conflict-resolution builder: {step:#?}"
                );
            } else {
                assert!(
                    step.actions().iter().any(|action| matches!(
                        action,
                        NextAction::Waiting(WaitingCondition::MergeQueueTurn { .. })
                    )),
                    "non-head claim must wait: {step:#?}"
                );
                assert!(!step
                    .actions()
                    .iter()
                    .any(|action| matches!(action, NextAction::ReadyJob(_))));
            }
        }
    }

    #[test]
    fn m3_wp10_fresh_satisfy_and_cross_validation_claims_dispatch_builder_first() {
        let workflows = [
            (
                WorkflowKind::SatisfyUntilDone,
                KindParams::SatisfyUntilDone {},
            ),
            (
                WorkflowKind::CrossValidation,
                KindParams::CrossValidation {
                    required_independent_reviews: 2,
                    independence: IndependenceRequirement::DifferentAgentModel,
                },
            ),
        ];

        for (kind, params) in workflows {
            let facts = fresh_workflow_facts(kind, params);
            assert!(facts.candidates.is_empty());
            let tip = facts.merge_queue.current_tip.clone();
            let git = TestGit {
                tip: Some(tip.clone()),
                history: BTreeSet::from([tip]),
                ..TestGit::default()
            };
            let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
            else {
                panic!("fresh open claim should continue: {kind:?}");
            };

            assert!(
                matches!(
                    step.actions().first(),
                    Some(NextAction::ReadyJob(job))
                        if job.stage == StageId::from("build") && job.attempt == 1
                ),
                "fresh {kind:?} claim must start with build#1: {step:#?}"
            );
            assert!(
                step.actions().iter().all(|action| matches!(
                    action,
                    NextAction::ReadyJob(job) if job.stage == StageId::from("build")
                )),
                "fresh {kind:?} claim must not dispatch gate or review first: {step:#?}"
            );
        }
    }

    fn sandbox_failure_facts() -> (ClaimFacts, crate::job::Job) {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            1,
        );
        add_claim_budget(&mut facts);
        facts.candidates.clear();
        facts.evidence.clear();
        facts.candidate_refs.clear();
        facts.candidate_touched_paths.clear();
        facts.pending_results.clear();
        let mut job = facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from("build"))
            .expect("accepted candidate fixture has its builder job")
            .clone();
        facts.jobs.retain(|candidate| candidate.r#ref == job.r#ref);
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "m5-sandbox-retry-runtime".into(),
            pid: 31,
            process_start_time: 32,
            process_group_id: 31,
            nonce: "m5-sandbox-retry-nonce".into(),
        };
        job.state = JobState::Terminal { collected: true };
        job.last_runtime_envelope = Some(runtime.clone());
        facts.jobs[0] = job.clone();
        facts.pending_results.push(JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Failed(FailureClass::Sandbox),
            used_skills: Vec::new(),
            result_seq: Seq(500),
            terminal_exit: None,
        });
        (facts, job)
    }

    #[test]
    fn m7_baseline_failed_builder_cleanup_does_not_charge_a_retry() {
        let (mut facts, mut job) = sandbox_failure_facts();
        job.input.expected_build = Some(BuildId::of_integration_tree(&crate::ids::TreeId::from(
            "tree",
        )));
        facts.jobs[0] = job.clone();
        let result = &mut facts.pending_results[0];
        result.binding.input_manifest_digest = job.input.digest();
        result.outcome = JobOutcome::Failed(FailureClass::ExecutorConfig);
        facts.decisions.push(Decision {
            id: DecisionId::from("m7-cleanup"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateNotRetained {
                commit: CommitId::from("launch"),
                job: job.r#ref.clone(),
                reason: NonEmptyString::new("未保留 candidate").unwrap(),
            },
            seq: Seq(501),
        });
        assert!(!reconcile_from_facts(&facts)
            .retry_counts
            .contains_key(&job.stage));
    }

    #[test]
    fn job_lookup_keeps_the_first_reference_with_or_without_a_stage_filter() {
        let (_, job) = sandbox_failure_facts();
        let mut other = job.clone();
        other.stage = StageId::from("other");
        let mut retry = job.clone();
        retry.r#ref.attempt += 1;
        let jobs = [other, retry, job.clone(), job.clone()];
        let mut missing = job.r#ref.clone();
        missing.attempt += 2;
        for queries in [1, 2, 3] {
            let all = jobs_by_reference(&jobs, queries);
            let stage = jobs_by_reference(jobs.iter().filter(|j| j.stage == job.stage), queries);
            assert!(std::ptr::eq(all(&job.r#ref).unwrap(), &jobs[0]));
            assert!(std::ptr::eq(stage(&job.r#ref).unwrap(), &jobs[2]));
            assert!(std::ptr::eq(stage(&jobs[1].r#ref).unwrap(), &jobs[1]));
            assert!(all(&missing).is_none());
            assert!(stage(&missing).is_none());
        }
    }

    #[test]
    fn latest_stage_failure_matches_first_job_in_stage_and_last_equal_result() {
        let (mut facts, job) = sandbox_failure_facts();
        let mut other = job.clone();
        other.stage = StageId::from("review");
        other.agent_model.model.push_str("-other");
        facts.jobs.insert(0, other.clone());
        let mut duplicate = other.clone();
        duplicate.stage = job.stage.clone();
        facts.jobs.push(duplicate);
        assert_eq!(
            agent_model_contract_violation_jobs(&facts),
            BTreeSet::from([job.r#ref.clone()])
        );
        assert_eq!(
            latest_stage_failure(&facts, &other.stage),
            Some((FailureClass::ContractViolation, job.r#ref.clone()))
        );
        assert_eq!(
            latest_stage_failure(&facts, &job.stage),
            Some((FailureClass::Sandbox, job.r#ref.clone()))
        );

        let mut later = facts.pending_results[0].clone();
        later.outcome = JobOutcome::Completed {
            payload: serde_json::Value::Null,
        };
        facts.pending_results.push(later);
        assert_eq!(latest_stage_failure(&facts, &job.stage), None);
        assert_eq!(
            latest_stage_failure(&facts, &other.stage),
            Some((FailureClass::ContractViolation, job.r#ref))
        );
    }

    #[test]
    fn m5_wp8_retry_resolved_sandbox_failure_dispatches_next_stage_attempt() {
        let (mut facts, job) = sandbox_failure_facts();
        facts.isolation_retried_attempts.insert(job.r#ref.clone());
        let tip = facts.merge_queue.current_tip.clone();
        let git = TestGit {
            tip: Some(tip.clone()),
            history: BTreeSet::from([tip]),
            ..TestGit::default()
        };

        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("retry-resolved sandbox failure should remain open");
        };
        assert!(
            step.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage { stage, reason: ProduceReason::Retry, .. }
                    if stage == &job.stage
            )),
            "sandbox retry should retain its stage and Retry reason: {step:#?}"
        );
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready)
                    if ready.stage == job.stage && ready.attempt == job.r#ref.attempt + 1
            )),
            "sandbox retry should dispatch the next same-stage attempt: {step:#?}"
        );
        assert!(
            !step.actions().iter().any(|action| matches!(
                action,
                NextAction::AskMainAgent(Question::ResolveBlocked(_))
            )),
            "retry-resolved sandbox failure must not ask ResolveBlocked: {step:#?}"
        );
    }

    #[test]
    fn m5_wp8_unresolved_sandbox_failure_remains_blocked() {
        let (facts, job) = sandbox_failure_facts();
        let tip = facts.merge_queue.current_tip.clone();
        let git = TestGit {
            tip: Some(tip.clone()),
            history: BTreeSet::from([tip]),
            ..TestGit::default()
        };

        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("unresolved sandbox failure should remain open");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::JobRecoveryBlocked(FailureClass::Sandbox)
                }
            )),
            "unresolved sandbox failure must remain blocked: {step:#?}"
        );
        assert!(
            !step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready) if ready.stage == job.stage
            )),
            "unresolved sandbox failure must not dispatch another attempt: {step:#?}"
        );
    }

    #[test]
    fn m5_wp8_retry_resolved_sandbox_failure_obeys_attempt_limit() {
        let (mut facts, job) = sandbox_failure_facts();
        facts.isolation_retried_attempts.insert(job.r#ref.clone());
        facts.authorization.retry_limit = 1;
        let tip = facts.merge_queue.current_tip.clone();
        let git = TestGit {
            tip: Some(tip.clone()),
            history: BTreeSet::from([tip]),
            ..TestGit::default()
        };

        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("retry-exhausted sandbox failure should remain open");
        };
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::RetryExhausted(stage)
                } if stage == &job.stage
            )),
            "retry limit must retain the existing RetryExhausted behavior: {step:#?}"
        );
        assert!(
            !step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready) if ready.stage == job.stage
            )),
            "retry-exhausted sandbox failure must not dispatch another attempt: {step:#?}"
        );
    }

    #[test]
    fn m3_wp10_builder_process_crash_retries_same_stage_attempt() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            1,
        );
        add_claim_budget(&mut facts);
        facts.candidates.clear();
        facts.evidence.clear();
        facts.candidate_refs.clear();
        facts.candidate_touched_paths.clear();
        facts.pending_results.clear();
        let mut job = facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from("build"))
            .expect("accepted candidate fixture has its builder job")
            .clone();
        facts.jobs.retain(|candidate| candidate.r#ref == job.r#ref);
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "wp10-builder-crash-runtime".into(),
            pid: 31,
            process_start_time: 32,
            process_group_id: 31,
            nonce: "wp10-builder-crash-nonce".into(),
        };
        job.state = JobState::Terminal { collected: true };
        job.last_runtime_envelope = Some(runtime.clone());
        facts.jobs[0] = job.clone();
        facts.pending_results.push(JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Failed(FailureClass::ProcessCrash),
            used_skills: Vec::new(),
            result_seq: Seq(500),
            terminal_exit: None,
        });

        let tip = facts.merge_queue.current_tip.clone();
        let git = TestGit {
            tip: Some(tip.clone()),
            history: BTreeSet::from([tip]),
            ..TestGit::default()
        };
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("crashed builder should remain open");
        };

        assert_eq!(step.trace.reconciled.retry_counts.get(&job.stage), Some(&1));
        assert!(
            step.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage { stage, reason: ProduceReason::Retry, .. }
                    if stage == &job.stage
            )),
            "the retry must retain its stage and Retry reason: {step:#?}"
        );
        assert!(
            matches!(
                step.actions().first(),
                Some(NextAction::ReadyJob(ready))
                    if ready.stage == job.stage && ready.attempt == job.r#ref.attempt + 1
            ),
            "builder crash must dispatch the next same-stage attempt: {step:#?}"
        );
    }

    #[test]
    fn candidate_not_retained_counts_the_first_matching_stage_once_per_attempt() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            1,
        );
        facts.pending_results.clear();
        let builder = facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from("build"))
            .unwrap()
            .clone();
        let mut first = builder.clone();
        first.stage = StageId::from("first");
        first.state = JobState::Ready;
        first.persona = Persona::Reviewer;
        let mut later = builder.clone();
        later.r#ref.attempt += 1;
        facts.jobs = vec![first.clone(), later];
        for seq in [501, 502] {
            facts.decisions.push(Decision {
                id: DecisionId::from(format!("discard-{seq}")),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::CandidateNotRetained {
                    commit: CommitId::from("unretained"),
                    job: builder.r#ref.clone(),
                    reason: NonEmptyString::new("unretained").unwrap(),
                },
                seq: Seq(seq),
            });
        }
        assert!(reconcile_from_facts(&facts).retry_counts.is_empty());

        // 同一次嘗試只要有已終止的 builder 即符合，重試歸到輸入順序的第一筆。
        facts.jobs.push(builder);
        assert_eq!(
            reconcile_from_facts(&facts).retry_counts,
            BTreeMap::from([(first.stage, 1)])
        );
    }

    #[test]
    fn m3_wp10_candidate_not_retained_counts_toward_builder_retry_exhaustion() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            1,
        );
        add_claim_budget(&mut facts);
        facts.candidates.clear();
        facts.evidence.clear();
        facts.candidate_refs.clear();
        facts.candidate_touched_paths.clear();
        facts.pending_results.clear();
        let job = facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from("build"))
            .expect("accepted candidate fixture has its builder job")
            .clone();
        facts.jobs.retain(|candidate| candidate.r#ref == job.r#ref);
        facts.decisions.push(Decision {
            id: DecisionId::from("wp10-builder-candidate-not-retained"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateNotRetained {
                commit: CommitId::from("wp10-unretained-commit"),
                job: job.r#ref.clone(),
                reason: NonEmptyString::new("builder output was not retained")
                    .expect("reason is nonempty"),
            },
            seq: Seq(501),
        });
        facts.authorization.retry_limit = 1;

        let tip = facts.merge_queue.current_tip.clone();
        let git = TestGit {
            tip: Some(tip.clone()),
            history: BTreeSet::from([tip]),
            ..TestGit::default()
        };
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("candidate-not-retained builder should remain open");
        };

        assert_eq!(
            step.trace.reconciled.retry_counts.get(&job.stage),
            Some(&1),
            "CandidateNotRetained counts as one failed builder attempt"
        );
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::RetryExhausted(stage)
                } if stage == &job.stage
            )),
            "retry limit must exhaust the builder stage: {step:#?}"
        );
        assert!(
            !step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(ready) if ready.stage == job.stage
            )),
            "exhausted builder must not be dispatched again: {step:#?}"
        );
    }

    #[test]
    fn m3_wp12b_r6_retry_failure_and_candidate_not_retained_count_job_once() {
        let mut facts = workflow_facts(
            WorkflowKind::SatisfyUntilDone,
            KindParams::SatisfyUntilDone {},
            1,
        );
        add_claim_budget(&mut facts);
        let mut job = facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from("build"))
            .expect("fixture contains builder job")
            .clone();
        facts.jobs.retain(|candidate| candidate.r#ref == job.r#ref);
        let runtime = crate::job::RuntimeEnvelope {
            runtime_instance_id: "wp12b-r6-double-retry-runtime".into(),
            pid: 31,
            process_start_time: 32,
            process_group_id: 31,
            nonce: "wp12b-r6-double-retry-nonce".into(),
        };
        job.state = JobState::Terminal { collected: true };
        job.last_runtime_envelope = Some(runtime.clone());
        facts.jobs[0] = job.clone();
        facts.pending_results.push(JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Failed(FailureClass::ProcessCrash),
            used_skills: Vec::new(),
            result_seq: Seq(500),
            terminal_exit: None,
        });
        facts.decisions.push(Decision {
            id: DecisionId::from("wp12b-r6-double-retry-not-retained"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateNotRetained {
                commit: CommitId::from("wp12b-r6-unretained-commit"),
                job: job.r#ref.clone(),
                reason: NonEmptyString::new("builder output was not retained")
                    .expect("reason is nonempty"),
            },
            seq: Seq(501),
        });

        let reconciled = reconcile_from_facts(&facts);

        assert_eq!(
            reconciled.retry_counts.get(&job.stage),
            Some(&1),
            "a Retry-class Failed result and CandidateNotRetained for one job count once"
        );
    }

    #[test]
    fn m3_wp10_other_workflow_kind_keeps_its_mapped_missing_stage() {
        let facts = fresh_workflow_facts(
            WorkflowKind::GenerateSelect,
            KindParams::GenerateSelect {
                generators: 1,
                selection: crate::workflow::SelectionContract {
                    selector: "review".into(),
                    criteria: vec![AcceptanceCriterionId::from("AC-2")],
                },
            },
        );
        let reconciled = reconcile_from_facts(&facts);
        let producer_trace = find_producers_inner(
            &facts,
            &reconciled,
            &definitions_ok(),
            &evaluate_criteria(&facts, &reconciled, &definitions_ok()),
            &TestGit {
                tip: Some(facts.merge_queue.current_tip.clone()),
                ..TestGit::default()
            },
            &DeterministicFallback,
        );

        assert!(
            producer_trace.0.iter().any(|producer| matches!(
                producer,
                Producer::Stage {
                    stage,
                    input: StageInput::Spec,
                    reason: ProduceReason::Initial,
                } if stage == &StageId::from("build")
            )),
            "GenerateSelect must retain its existing builder producer: {:#?}",
            producer_trace.0
        );
    }

    fn wp16_spawn_record(
        parent: &ClaimId,
        child: &ClaimId,
        name: &str,
    ) -> crate::child_claim::ChildClaimSpawnRecord {
        crate::child_claim::ChildClaimSpawnRecord {
            child: child.clone(),
            parent: parent.clone(),
            name: crate::ids::ChildName::from(name),
            source: crate::child_claim::ChildAuthorizationSourceKind::ParentAllowance,
            decision: DecisionId::from("wp16-child-authorized"),
            child_authorization_digest: Digest::of("wp16-child-authorization"),
            parent_authorization_version: 1,
            budget_units: Units(30),
            parent_reservation: crate::ids::ReservationId::from(format!("hold:{child}")),
            intent_digest: Digest::of("wp16-child-intent"),
            recorded_unix: 1,
            recorded_seq: Seq(1),
        }
    }

    fn wp16_make_child_output_ready(facts: &mut ClaimFacts) {
        let source = facts.candidates[0].id.clone();
        let operation = OperationId::from("wp16-create-candidate-ref");
        facts.plan.as_mut().unwrap().required_closing_operations =
            BTreeSet::from([GitOperationKind::CreateCandidateRef]);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        facts
            .candidate_refs
            .push(crate::candidate::CandidateRefRecord {
                claim: facts.claim.id.clone(),
                candidate: source.clone(),
                ref_name: "refs/thala/candidates/wp16".into(),
                created_by: operation.clone(),
                recycled_by: None,
                retain_until_unix: None,
            });
        facts.git_operations.push(GitOperation {
            id: operation,
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from("source-commit")),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from("tree"))),
            ship_candidate: None,
            candidate: Some(source),
            child_candidate: None,
            requested_seq: Seq(300),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(301),
            }),
        });
    }

    fn wp16_parent_with_child_output(
        integrated_children: usize,
        queued: bool,
    ) -> (ClaimFacts, TestGit) {
        let (mut git, _, t0, _) = target_history();
        git.tip = Some(t0.clone());
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t0.clone();
        ship_candidate_with_gate_passes(&mut facts, &t0, None);
        facts.merge_queue.position = queued.then_some(0);
        facts.merge_queue.is_head = queued;
        let child = ClaimId::from("parent+research");
        let second_child = ClaimId::from("parent+analysis");
        let research = crate::ids::ChildName::from("research");
        let analysis = crate::ids::ChildName::from("analysis");
        let research_output = CandidateId::from("research-output");
        let analysis_output = CandidateId::from("analysis-output");
        facts.child_spawns = vec![
            wp16_spawn_record(&facts.claim.id, &child, "research"),
            wp16_spawn_record(&facts.claim.id, &second_child, "analysis"),
        ];
        facts.children = vec![
            crate::facts::ChildClaimFact {
                id: child.clone(),
                name: research.clone(),
                closure: None,
                terminal_candidate: None,
            },
            crate::facts::ChildClaimFact {
                id: second_child.clone(),
                name: analysis.clone(),
                closure: None,
                terminal_candidate: None,
            },
        ];
        facts.child_outputs.insert(child, research_output.clone());
        facts.child_outputs.insert(second_child, analysis_output);
        let plan = facts.plan.as_mut().expect("development plan");
        let integrator = plan
            .stages
            .iter_mut()
            .find(|stage| stage.id == StageId::from("build"))
            .expect("builder stage");
        integrator
            .inputs
            .push(StageInput::ChildOutput(research.clone()));
        integrator
            .inputs
            .push(StageInput::ChildOutput(analysis.clone()));
        let first_criterion = facts.spec.acceptance_criteria[0].id.clone();
        let second_criterion = facts.spec.acceptance_criteria[1].id.clone();
        plan.acceptance_mapping.insert(
            first_criterion,
            AcceptanceProducer::ChildClaim(research.clone()),
        );
        plan.acceptance_mapping
            .insert(second_criterion, AcceptanceProducer::ChildClaim(analysis));

        if integrated_children > 0 {
            let source = facts.candidates[0].id.clone();
            let candidate = facts
                .candidates
                .iter_mut()
                .find(|candidate| candidate.id == source)
                .unwrap();
            let CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin else {
                panic!("fixture candidate must be a JobOutput");
            };
            let job_ref = job_ref.clone();
            let job = facts
                .jobs
                .iter_mut()
                .find(|job| job.r#ref == job_ref)
                .unwrap();
            job.input.child_inputs.insert(research, research_output);
            if integrated_children > 1 {
                job.input.child_inputs.insert(
                    crate::ids::ChildName::from("analysis"),
                    CandidateId::from("analysis-output"),
                );
            }
        }
        (facts, git)
    }

    #[test]
    fn integrator_names_require_mapping_declaration_and_spawn_once() {
        let (mut facts, _) = wp16_parent_with_child_output(0, false);
        let research = ChildName::from("research");
        let analysis = ChildName::from("analysis");
        let mut plan = facts.plan.clone().unwrap();
        plan.acceptance_mapping.insert(
            AcceptanceCriterionId::from("other"),
            AcceptanceProducer::ChildClaim(research.clone()),
        );
        facts.child_spawns.push(facts.child_spawns[0].clone());
        let names = spawned_integrator_child_names;
        assert_eq!(
            names(&facts, &plan),
            Some(vec![analysis.clone(), research.clone()])
        );
        facts.child_spawns.retain(|spawn| spawn.name == research);
        assert_eq!(names(&facts, &plan), Some(vec![research.clone()]));
        let undeclared = StageInput::ChildOutput(research);
        for stage in &mut plan.stages {
            stage.inputs.retain(|input| input != &undeclared);
        }
        assert_eq!(names(&facts, &plan), None);
        facts.child_spawns.push(wp16_spawn_record(
            &facts.claim.id,
            &ClaimId::from("unused"),
            "analysis",
        ));
        plan.acceptance_mapping.clear();
        assert_eq!(names(&facts, &plan), None);
    }

    #[test]
    fn m5_wp16_ready_child_does_not_resync_when_target_moves() {
        let (git, _, _, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        facts.merge_queue.position = None;
        facts.merge_queue.is_head = false;
        ship_candidate_with_gate_passes(&mut facts, &t1, None);
        wp16_make_child_output_ready(&mut facts);
        let child = ClaimId::from("parent+research");
        facts.spawn_record = Some(wp16_spawn_record(
            &ClaimId::from("parent"),
            &child,
            "research",
        ));
        facts.parent_declares_child_output = Some(true);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("ready child remains open");
        };
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::ParentIntegration(parent)) if parent == &ClaimId::from("parent")
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Resync { .. })
        )));
    }

    #[test]
    fn queued_child_checks_current_and_projected_positions_independently() {
        let (git, _, _, tip) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = tip.clone();
        ship_candidate_with_gate_passes(&mut facts, &tip, None);
        wp16_make_child_output_ready(&mut facts);
        let parent = ClaimId::from("parent");
        facts.spawn_record = Some(wp16_spawn_record(
            &parent,
            &ClaimId::from("parent+research"),
            "research",
        ));
        facts.parent_declares_child_output = Some(true);
        facts.merge_queue.position = Some(1);
        facts.merge_queue.is_head = false;
        facts.merge_queue.ahead = vec![ClaimId::from("first")];
        let before = facts.clone();
        assert_eq!(crate::child_claim::child_output_ready(&facts), None);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("預期子 claim 等待合併");
        };
        assert_eq!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()))
        );
        assert!(step.actions().contains(&NextAction::Waiting(
            WaitingCondition::ParentIntegration(parent)
        )));
        assert_eq!(facts, before);
        facts.merge_queue.position = None;
        facts.merge_queue.ahead.clear();
        assert!(crate::child_claim::child_output_ready(&facts).is_some());
    }

    #[test]
    fn m5_wp16_queued_child_leaves_merge_queue() {
        let (mut git, _, _, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        ship_candidate_with_gate_passes(&mut facts, &t1, None);
        wp16_make_child_output_ready(&mut facts);
        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        let child = ClaimId::from("parent+research");
        facts.spawn_record = Some(wp16_spawn_record(
            &ClaimId::from("parent"),
            &child,
            "research",
        ));
        facts.parent_declares_child_output = Some(true);
        git.tip = Some(t1);

        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("queued child remains open");
        };
        assert_eq!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()))
        );
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(WaitingCondition::ParentIntegration(parent)) if parent == &ClaimId::from("parent")
        )));
    }

    #[test]
    fn m5_wp16_parent_not_enqueued_until_all_child_outputs_integrated() {
        let (facts, git) = wp16_parent_with_child_output(1, false);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("parent remains open");
        };
        assert_ne!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimReady {
                claim: facts.claim.id.clone(),
                seq: facts.observed_seq,
            })
        );

        let (all_integrated, git) = wp16_parent_with_child_output(2, false);
        let Derivation::Continue(step) =
            derive_next_step(&all_integrated, &git, &DeterministicFallback)
        else {
            panic!("fully integrated parent remains open for merge");
        };
        assert!(matches!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimReady { claim, .. }) if claim == all_integrated.claim.id
        ));
    }

    #[test]
    fn m5_wp16_queued_parent_leaves_queue_when_child_output_changes() {
        let (facts, git) = wp16_parent_with_child_output(1, true);
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("parent remains open");
        };
        assert_eq!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()))
        );
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Merge(_))
        )));
    }

    #[test]
    fn m5_wp16_rejected_child_still_blocks_parent_child_not_done() {
        let (mut facts, git) = wp16_parent_with_child_output(0, true);
        facts.children[0].closure = Some(Closure::Reject {
            reason: NonEmptyString::new("child failed").unwrap(),
            decided_by: DecisionId::from("child-reject"),
        });
        facts.child_outputs.clear();
        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("parent remains blocked");
        };
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::ChildClaim {
                    reason: crate::child_claim::ChildClaimRefusalReason::ChildNotDone { .. },
                    ..
                }
            }
        )));
    }

    #[test]
    fn m5_wp16_child_with_undeclared_output_is_blocked_and_not_queued() {
        let (mut git, _, _, t1) = target_history();
        let mut facts = resync_facts();
        facts.merge_queue.current_tip = t1.clone();
        ship_candidate_with_gate_passes(&mut facts, &t1, None);
        let child = ClaimId::from("parent+research");
        facts.spawn_record = Some(wp16_spawn_record(
            &ClaimId::from("parent"),
            &child,
            "research",
        ));
        facts.parent_declares_child_output = Some(false);
        git.tip = Some(t1);

        let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback)
        else {
            panic!("undeclared output blocks the child");
        };
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked { reason: BlockedReason::NoLegalPath { diagnostics } }
                if diagnostics == &vec![Diagnostic::ResourcePolicy("父 plan 未宣告本子 claim 的 ChildOutput".into())]
        )));
        assert!(!matches!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimReady { .. })
        ));
    }
}
