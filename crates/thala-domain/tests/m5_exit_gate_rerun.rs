//! M5 出關整合修正包 P1（owner R61，issue #38）：gate 偶發失敗後，builder 判斷不需修改
//! （沒有新 commit，或重做出相同 tree）時，Core 改派該 criterion 的 gate stage 重跑，而不是再派 builder。
//!
//! 「integration Fail 先回 builder」的既有語意保留：只有 builder 回報無變更之後才重跑 gate；
//! gate 再失敗會產生較新的 evidence，回到 builder；每次無變更仍計一次 build 重試。

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{Candidate, CandidateIdentity, Surface};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
    Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, BuildId, CandidateId, CommitId, DecisionId, EvidenceId, JobId,
    NonEmptyString, ReservationId, Seq, ShipCandidateId, StageId, TreeId,
};
use thala_domain::job::{
    accept_job_result, FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult,
    JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, CriterionVerdict, Derivation, GitOperationIntent, NextAction,
    NextStep, ProduceReason, Producer, Question, WaitingCondition,
};
use thala_domain::persona::Persona;
use thala_domain::plan::StageInput;
use thala_domain::ports::{DeterministicFallback, GitHistoryPort};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    assert_both_paths, assert_both_paths_with_git, builder_model, facts_git_for_test,
    normalize_placeholder_gate_sources, reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

const BUILD: &str = "build";
const UNIT_GATE: &str = "unit-gate";
const INTEGRATION_GATE: &str = "integration-gate";

fn continue_step(derivation: Derivation) -> NextStep {
    match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("claim must stay open, closed with {closure:?}"),
    }
}

fn ready_stages(step: &NextStep) -> Vec<StageId> {
    step.actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job.stage.clone()),
            _ => None,
        })
        .collect()
}

fn add_claim_budget(facts: &mut ClaimFacts) {
    facts.budgets.push(
        Budget::new(
            BudgetId::from(format!("budget-{}", facts.claim.id)),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(50),
        )
        .expect("claim budget has matching owner"),
    );
}

/// 時序測試偶發失敗的 gate finding（R59：#35 已讓 builder 看得到測試名）。
fn flaky_gate_failure() -> EvidenceVerdict {
    EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "test s12a_ref_names_disjoint_across_concurrent_claims ... FAILED".into(),
            disposition: FindingDisposition::Repair,
        }],
    }
}

fn build_stage_digest(facts: &ClaimFacts) -> thala_domain::digest::Digest {
    facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id.as_ref() == BUILD))
        .expect("fixture plan has a builder stage")
        .contract_digest()
}

/// 加入 builder stage 的第 `attempt` 次修復：已收取、結果 Applied＋Completed，harvest 因沒有新 commit
/// （或重做出相同 tree，#40）記了 `CandidateNotRetained`，序號為 `decision_seq`。
fn add_unchanged_builder_attempt(
    facts: &mut ClaimFacts,
    attempt: u32,
    candidate_input: Option<CandidateId>,
    ship_candidate_input: Option<ShipCandidateId>,
    decision_seq: u64,
) -> JobRef {
    add_builder_attempt(
        facts,
        attempt,
        candidate_input,
        ship_candidate_input,
        decision_seq,
        JobOutcome::Completed {
            payload: serde_json::json!({"summary": "失敗是時序偶發，不需修改"}),
        },
    )
}

fn add_builder_attempt(
    facts: &mut ClaimFacts,
    attempt: u32,
    candidate_input: Option<CandidateId>,
    ship_candidate_input: Option<ShipCandidateId>,
    decision_seq: u64,
    outcome: JobOutcome,
) -> JobRef {
    let job_ref = JobRef {
        job: JobId::from("job-build-1"),
        attempt,
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: format!("r61-builder-runtime-{attempt}"),
        pid: 6100 + u64::from(attempt),
        process_start_time: 61,
        process_group_id: 6100 + u64::from(attempt),
        nonce: format!("r61-builder-{attempt}"),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: StageId::from(BUILD),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: build_stage_digest(facts),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input,
            ship_candidate_input,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from(format!("reservation-r61-build-{attempt}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    };
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome,
        used_skills: Vec::new(),
        result_seq: Seq(decision_seq),
        terminal_exit: Some(0),
    });
    facts.jobs.push(job);
    facts.decisions.push(Decision {
        id: DecisionId::from(format!("r61-not-retained-{attempt}")),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from(format!("r61-launch-commit-{attempt}")),
            job: job_ref.clone(),
            reason: NonEmptyString::new("builder 輸出未保留為 candidate").unwrap(),
        },
        seq: Seq(decision_seq),
    });
    job_ref
}

// ---- unit gate（非 integration criterion，producers_for_criterion 分支）----

fn unit_gate_fixture(claim: &str) -> (ClaimFacts, CandidateId, EvidenceId) {
    let mut facts = ClaimFactsBuilder::new(claim)
        .accepted_candidate(&format!("tree-{claim}"), "T0")
        .build();
    add_claim_budget(&mut facts);
    let candidate = facts.candidates[0].id.clone();
    let unit = facts
        .evidence
        .iter_mut()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
        .expect("fixture has unit gate evidence");
    unit.verdict = flaky_gate_failure();
    let failed = unit.id.clone();
    (facts, candidate, failed)
}

fn unit_gate_evidence(
    facts: &ClaimFacts,
    template: &EvidenceId,
    id: &str,
    attempt: u32,
    verdict: EvidenceVerdict,
) -> Evidence {
    let mut evidence = facts
        .evidence
        .iter()
        .find(|evidence| &evidence.id == template)
        .expect("template unit evidence")
        .clone();
    evidence.id = EvidenceId::from(id);
    evidence.origin = JobRef {
        job: JobId::from("job-r61-unit-gate"),
        attempt,
    };
    evidence.verdict = verdict;
    evidence
}

/// pure 路徑的 evidence 序號；`assert_both_paths` 由 store 發號，無法表達「evidence 晚於 decision」。
fn set_evidence_seq(facts: &mut ClaimFacts, seqs: &[(&EvidenceId, u64)]) {
    for evidence in &facts.evidence {
        facts
            .evidence_seq
            .entry(evidence.id.clone())
            .or_insert(Seq(1));
    }
    for (id, seq) in seqs {
        facts.evidence_seq.insert((*id).clone(), Seq(*seq));
    }
}

fn blocker_case(kind: &str) -> (ClaimFacts, EvidenceId, JobRef) {
    let mut facts = ClaimFactsBuilder::new("builder-blocker")
        .accepted_candidate("tree-blocker", "T0")
        .build();
    add_claim_budget(&mut facts);
    let candidate = facts.candidates[0].id.clone();
    let review = facts
        .evidence
        .iter_mut()
        .find(|item| matches!(item.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap();
    review.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "待裁決".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    let evidence = review.id.clone();
    let seq = facts.observed_seq.0 + 1_000;
    let job = add_builder_attempt(
        &mut facts,
        2,
        Some(candidate),
        None,
        seq,
        JobOutcome::Completed {
            payload: serde_json::json!({"blocker": {
                "kind":kind, "evidence":evidence, "finding":"待裁決", "reason":"需要主 agent 指定處置"
            }}),
        },
    );
    (facts, evidence, job)
}

#[test]
fn m7_builder_blocker_asks_for_disposition_without_spending_a_retry() {
    use thala_domain::decision::{decision_for_answer, AnswerRecord};
    for kind in ["spec_conflict", "not_fixable_by_file_changes"] {
        let (mut facts, evidence, job) = blocker_case(kind);
        let step = continue_step(assert_both_paths(&facts, &DeterministicFallback));
        let [NextAction::AskMainAgent(question)] = step.actions() else {
            panic!("應只詢問主 agent：{:?}", step.actions());
        };
        let wire = serde_json::to_value(question).unwrap();
        assert_eq!(wire["builder_blocker"]["job"], serde_json::json!(job));
        assert_eq!(wire["builder_blocker"]["blocker"]["kind"], kind);
        let label = thala_domain::projection::next_step_view(&step)
            .actions
            .join(" ");
        for text in [evidence.as_ref(), "待裁決", "需要主 agent 指定處置"] {
            assert!(label.contains(text), "{label}");
        }
        assert!(!step
            .trace
            .reconciled
            .retry_counts
            .contains_key(&StageId::from(BUILD)));
        let answer = |disposition| {
            decision_for_answer(question, &AnswerRecord::Disposition { disposition }, &facts)
                .unwrap()
        };
        let dismiss = FindingDisposition::Dismissed {
            reason: NonEmptyString::new("不需修改").unwrap(),
        };
        let dismissed = answer(dismiss.clone());
        assert_eq!(
            dismissed,
            DecisionKind::FindingDispositionOverride {
                evidence: evidence.clone(),
                finding: "待裁決".into(),
                disposition: dismiss,
            }
        );
        let repair = answer(FindingDisposition::Repair);
        let mut confirmed = facts.clone();
        confirmed.decisions.push(Decision {
            id: DecisionId::from("confirm-dismissal"),
            claim: Some(facts.claim.id.clone()),
            kind: dismissed,
            seq: Seq(facts.observed_seq.0 + 2_000),
        });
        let step = continue_step(assert_both_paths(&confirmed, &DeterministicFallback));
        assert!(
            matches!(step.actions(), [NextAction::ReadyJob(job)] if job.stage == StageId::from("review"))
        );
        facts.decisions.push(Decision {
            id: DecisionId::from("allow-repair"),
            claim: Some(facts.claim.id.clone()),
            kind: repair,
            seq: Seq(facts.observed_seq.0 + 2_000),
        });
        let step = continue_step(assert_both_paths(&facts, &DeterministicFallback));
        assert_eq!(ready_stages(&step), [StageId::from(BUILD)]);
        assert!(!step
            .trace
            .reconciled
            .retry_counts
            .contains_key(&StageId::from(BUILD)));
    }
}

#[test]
fn m7_builder_blocker_does_not_accept_a_gate_failure_as_pass() {
    let (mut facts, candidate, failed) = unit_gate_fixture("gate-blocker");
    let EvidenceVerdict::Fail { findings } = flaky_gate_failure() else {
        unreachable!()
    };
    let finding = &findings[0].id;
    let seq = facts.observed_seq.0 + 1_000;
    add_builder_attempt(
        &mut facts,
        2,
        Some(candidate),
        None,
        seq,
        JobOutcome::Completed {
            payload: serde_json::json!({"blocker":{
                "kind":"spec_conflict","evidence":failed,"finding":finding,"reason":"超出範圍"
            }}),
        },
    );
    let step = continue_step(assert_both_paths(&facts, &DeterministicFallback));
    assert!(matches!(
        step.actions(),
        [NextAction::AskMainAgent(Question::BuilderBlocker { .. })]
    ));
    // 主 agent 不要求修復仍須重跑同一 gate，不能由 reviewer 取代機器驗收。
    facts.decisions.push(Decision {
        id: DecisionId::from("keep-gate"),
        claim: Some(facts.claim.id.clone()),
        seq: Seq(seq + 1),
        kind: DecisionKind::FindingDispositionOverride {
            evidence: failed,
            finding: finding.clone(),
            disposition: FindingDisposition::Dismissed {
                reason: NonEmptyString::new("重新量測").unwrap(),
            },
        },
    });
    let step = continue_step(assert_both_paths(&facts, &DeterministicFallback));
    assert_eq!(ready_stages(&step), [StageId::from(UNIT_GATE)]);
}

#[test]
fn m7_builder_blocker_requires_a_current_accepted_result() {
    let (mut facts, _, _) = blocker_case("spec_conflict");
    let result = facts.pending_results.last_mut().unwrap();
    result.binding.resolved_agent_model.model = "wrong-model".into();
    let step = continue_step(derive_next_step(
        &facts,
        &facts_git_for_test(&facts),
        &DeterministicFallback,
    ));
    assert!(!step
        .actions()
        .iter()
        .any(|a| matches!(a, NextAction::AskMainAgent(Question::BuilderBlocker { .. }))));
    assert_eq!(step.trace.reconciled.retry_counts[&StageId::from(BUILD)], 1);
}

#[test]
fn m5_exit_b01_unit_gate_fail_then_unchanged_builder_reruns_unit_gate() {
    let (mut facts, candidate, failed) = unit_gate_fixture("claim-r61-unit");

    // 首次失敗：既有語意，先派 builder 修復目前 candidate。
    let first = continue_step(assert_both_paths(&facts, &DeterministicFallback));
    assert_eq!(
        ready_stages(&first),
        vec![StageId::from(BUILD)],
        "the first unit failure still goes to the builder: {first:#?}"
    );

    // builder 判斷不需修改：沒有新 commit，harvest 記 CandidateNotRetained（晚於這份 evidence）。
    let decision_seq = facts.observed_seq.0 + 1_000;
    add_unchanged_builder_attempt(&mut facts, 2, Some(candidate.clone()), None, decision_seq);
    let rerun = continue_step(assert_both_paths(&facts, &DeterministicFallback));
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(UNIT_GATE)],
        "an unchanged builder after a gate failure must rerun that gate, not the builder: {rerun:#?}"
    );
    assert!(rerun.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from(UNIT_GATE)
                && job.input.candidate_input.as_ref() == Some(&candidate)
    )));
    assert!(
        rerun.trace.criteria.iter().any(|evaluation| {
            evaluation.id == AcceptanceCriterionId::from("AC-1")
                && matches!(&evaluation.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == &failed)
        }),
        "the failed evidence stays in force until the rerun produces a newer one"
    );
    assert_eq!(
        rerun
            .trace
            .reconciled
            .retry_counts
            .get(&StageId::from(BUILD)),
        Some(&1),
        "the unchanged builder attempt still counts as one build retry"
    );

    // gate 重跑通過：同一個 gate 的較新 Pass 蓋過舊 Fail，AC-1 成立，不再派 builder 或 unit gate。
    let pass = unit_gate_evidence(
        &facts,
        &failed,
        "r61-unit-rerun-pass",
        2,
        EvidenceVerdict::Pass,
    );
    facts.evidence.push(pass.clone());
    let passed = continue_step(assert_both_paths(&facts, &DeterministicFallback));
    assert!(passed.trace.criteria.iter().any(|evaluation| {
        evaluation.id == AcceptanceCriterionId::from("AC-1")
            && matches!(&evaluation.verdict, CriterionVerdict::Satisfied { evidence } if evidence == &pass.id)
    }));
    assert!(
        !ready_stages(&passed)
            .iter()
            .any(|stage| stage.as_ref() == BUILD || stage.as_ref() == UNIT_GATE),
        "a passing rerun leaves nothing for the builder or the unit gate: {passed:#?}"
    );
}

#[test]
fn m5_exit_b01_gate_rerun_failing_again_returns_to_builder() {
    let (mut facts, candidate, failed) = unit_gate_fixture("claim-r61-unit-refail");
    add_unchanged_builder_attempt(&mut facts, 2, Some(candidate), None, 200);
    let refail = unit_gate_evidence(
        &facts,
        &failed,
        "r61-unit-rerun-fail",
        2,
        flaky_gate_failure(),
    );
    facts.evidence.push(refail.clone());
    // E1 < D < E2：重跑的 Fail 晚於無變更的 decision，條件 3 不再成立。
    set_evidence_seq(&mut facts, &[(&failed, 100), (&refail.id, 300)]);

    let git = facts_git_for_test(&facts);
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert_eq!(
        ready_stages(&step),
        vec![StageId::from(BUILD)],
        "a newer gate failure goes back to the builder: {step:#?}"
    );
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from(BUILD) && job.attempt == 3
    )));
}

#[test]
fn m5_exit_b01_retry_limit_allows_last_gate_rerun_then_exhausts() {
    let (mut facts, candidate, failed) = unit_gate_fixture("claim-r61-unit-exhaust");
    facts.authorization.retry_limit = 1;
    add_unchanged_builder_attempt(&mut facts, 2, Some(candidate), None, 200);
    set_evidence_seq(&mut facts, &[(&failed, 100)]);

    // build 重試數已達上限，但最新的無變更晚於失敗：gate 最後一次重跑（1＋retry_limit 次）。
    let git = facts_git_for_test(&facts);
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert_eq!(
        step.trace
            .reconciled
            .retry_counts
            .get(&StageId::from(BUILD)),
        Some(&1)
    );
    assert_eq!(
        ready_stages(&step),
        vec![StageId::from(UNIT_GATE)],
        "the last rerun is still allowed: {step:#?}"
    );
    assert!(!step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::Blocked { .. })));

    // 重跑仍失敗：回到 builder，build 重試已用完 → RetryExhausted。
    let refail = unit_gate_evidence(
        &facts,
        &failed,
        "r61-unit-last-fail",
        2,
        flaky_gate_failure(),
    );
    facts.evidence.push(refail.clone());
    set_evidence_seq(&mut facts, &[(&refail.id, 300)]);
    let git = facts_git_for_test(&facts);
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::RetryExhausted(stage)
            } if stage == &StageId::from(BUILD)
        )),
        "exhausted build retries still block: {step:#?}"
    );
    assert!(ready_stages(&step).is_empty(), "{step:#?}");
}

#[test]
fn m5_exit_b01_rejected_output_or_reviewer_failure_keeps_builder_repair() {
    // 被拒收的輸出（harvest 改判 Failed，同樣記 CandidateNotRetained）不是「builder 判斷不需修改」。
    let (mut facts, candidate, failed) = unit_gate_fixture("claim-r61-unit-rejected");
    add_builder_attempt(
        &mut facts,
        2,
        Some(candidate.clone()),
        None,
        200,
        JobOutcome::Failed(FailureClass::BranchMutation),
    );
    set_evidence_seq(&mut facts, &[(&failed, 100)]);
    let git = facts_git_for_test(&facts);
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert_eq!(ready_stages(&step), vec![StageId::from(BUILD)], "{step:#?}");

    // 結果的模型與派工不符（history_only），也照舊回 builder。
    let (mut facts, candidate, failed) = unit_gate_fixture("claim-r61-unit-history");
    add_unchanged_builder_attempt(&mut facts, 2, Some(candidate.clone()), None, 200);
    facts
        .pending_results
        .last_mut()
        .unwrap()
        .binding
        .resolved_agent_model = AgentModel {
        harness: "codex".into(),
        model: "another-model".into(),
    };
    set_evidence_seq(&mut facts, &[(&failed, 100)]);
    let git = facts_git_for_test(&facts);
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert_eq!(ready_stages(&step), vec![StageId::from(BUILD)], "{step:#?}");

    // 失敗的 evidence 不是 Gate 產生（reviewer Fail）：builder 無變更之後仍回 builder。
    let mut facts = ClaimFactsBuilder::new("claim-r61-review-fail")
        .accepted_candidate("tree-claim-r61-review-fail", "T0")
        .build();
    add_claim_budget(&mut facts);
    let candidate = facts.candidates[0].id.clone();
    let review = facts
        .evidence
        .iter_mut()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Reviewer { .. }))
        .expect("fixture has review evidence");
    review.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "missing regression".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    let review_id = review.id.clone();
    add_unchanged_builder_attempt(&mut facts, 2, Some(candidate), None, 200);
    set_evidence_seq(&mut facts, &[(&review_id, 100)]);
    let git = facts_git_for_test(&facts);
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert_eq!(ready_stages(&step), vec![StageId::from(BUILD)], "{step:#?}");
}

// ---- integration gate（ship candidate；criteria 迴圈的 integration Fail 分支）----

fn integration_fixture(claim: &str) -> (ClaimFacts, SimGit, ShipCandidate) {
    let mut facts = ClaimFactsBuilder::new(claim)
        .accepted_candidate(&format!("tree-{claim}"), "T0")
        .queue_position(0, &[])
        .build();
    let repo = facts.claim.repo.clone();
    let branch = facts.claim.target_branch.clone();
    let mut git = SimGit::new();
    let base = git.create_branch(&repo, &branch, "target-base");
    let source_tree = match &facts.candidates[0].identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!("fixture candidate is git"),
    };
    let source_commit = git.commit(std::slice::from_ref(&base), source_tree.clone());
    let work_diff = git
        .patch_id(&source_commit)
        .expect("simulated source has a patch id");
    let old = facts.candidates[0].clone();
    let replacement = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree: source_tree,
            base: base.clone(),
            work_diff: work_diff.clone(),
        },
        old.spec_version,
        old.lineage.clone(),
        old.accepted.clone(),
    );
    let old_surfaces = old.surfaces(facts.spec.content_digest()).surfaces;
    let new_surfaces = replacement.surfaces(facts.spec.content_digest()).surfaces;
    for evidence in &mut facts.evidence {
        if evidence.subject == EvidenceSubject::Candidate(old.id.clone()) {
            evidence.subject = EvidenceSubject::Candidate(replacement.id.clone());
            for (surface, old_digest) in &old_surfaces {
                if evidence.required_surfaces.get(surface) == Some(old_digest) {
                    evidence
                        .required_surfaces
                        .insert(*surface, new_surfaces[surface]);
                }
            }
        }
    }
    facts.candidates[0] = replacement.clone();
    facts.merge_queue.current_tip = base.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            facts.observed_seq,
            SnapshotBody::GitTargetTip(TargetTip {
                repo: repo.clone(),
                branch: branch.clone(),
                commit: base.clone(),
            }),
        )
        .expect("target-tip snapshot matches its kind"),
    );
    let target = TargetTip {
        repo,
        branch,
        commit: base,
    };
    let preview = git.merge_preview(&target, &source_commit, MergeStrategy::MergeCommit);
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        replacement.id.clone(),
        target,
        MergeStrategy::MergeCommit,
        preview.result_tree,
        None,
        Seq(facts.observed_seq.0 + 2),
    );
    facts.ship_candidates.push(ship.clone());
    facts.decisions.push(Decision {
        id: DecisionId::from("final-approval"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff,
            spec_version: facts.spec.version,
            source_candidate: replacement.id.clone(),
            ship_candidate_id: None,
        }),
        seq: Seq(facts.observed_seq.0 + 1),
    });
    add_claim_budget(&mut facts);
    (facts, git, ship)
}

fn add_integration_evidence(
    facts: &mut ClaimFacts,
    ship: &ShipCandidate,
    id: &str,
    attempt: u32,
    verdict: EvidenceVerdict,
) -> EvidenceId {
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == ship.source)
        .expect("ship candidate has a source");
    let surfaces = ship.surfaces(source, facts.spec.content_digest()).surfaces;
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "integration")
        .expect("fixture has the integration gate");
    let required_surfaces = [Surface::Base, Surface::IntegrationTree]
        .into_iter()
        .map(|surface| (surface, surfaces[&surface]))
        .collect();
    let evidence_id = EvidenceId::from(id);
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: evidence_id.clone(),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
                required_surfaces,
                verdict,
                // 同一個 integration gate job 的兩個 attempt：store 必須收得下同一 ship 的第二份 evidence。
                origin: JobRef {
                    job: JobId::from("job-r61-integration-gate"),
                    attempt,
                },
                provenance: Provenance {
                    agent_model: reviewer_model(),
                    persona: Persona::Reviewer,
                    workflow_kind: facts.workflow.kind,
                    candidate_origin: None,
                },
                freshness: None,
                accepted: true,
            },
            Persona::Reviewer,
        )
        .expect("reviewer-origin integration evidence is valid"),
    );
    evidence_id
}

#[test]
fn m5_exit_b01_integration_fail_then_unchanged_builder_reruns_integration_gate_then_ships() {
    let (mut facts, git, ship) = integration_fixture("claim-r61-integration");
    let failed = add_integration_evidence(
        &mut facts,
        &ship,
        "r61-integration-fail",
        1,
        flaky_gate_failure(),
    );

    // 首次失敗：既有語意，先派 builder（IntegrationRepair）。
    let first = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&first),
        vec![StageId::from(BUILD)],
        "{first:#?}"
    );
    assert!(first.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            input: StageInput::ShipCandidate,
            reason: ProduceReason::IntegrationRepair { evidence },
        } if stage == &StageId::from(BUILD) && evidence == &failed
    )));

    // builder 判斷不需修改（#40 的相同 tree 也走這裡）：改派同一個 ship 的 integration gate。
    let decision_seq = facts.observed_seq.0 + 1_000;
    add_unchanged_builder_attempt(&mut facts, 2, None, Some(ship.id.clone()), decision_seq);
    let rerun = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(INTEGRATION_GATE)],
        "an unchanged builder after an integration failure must rerun the integration gate: {rerun:#?}"
    );
    assert!(rerun.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from(INTEGRATION_GATE)
                && job.input.ship_candidate_input == Some(ship.id.clone())
    )));
    assert!(!rerun.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));

    // 重跑通過：同一個 ship 的較新 Pass 生效，可以 merge。
    let passed = add_integration_evidence(
        &mut facts,
        &ship,
        "r61-integration-rerun-pass",
        2,
        EvidenceVerdict::Pass,
    );
    let ship_step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    let binding = ship_step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::GitOperation(GitOperationIntent::Merge(binding)) => Some(binding.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the passing rerun ships: {ship_step:#?}"));
    assert_eq!(
        binding.integration_evidence(),
        std::slice::from_ref(&passed)
    );
}

// ---- P9：integration Fail 之後，上一個 builder attempt 尚未收取（R75 #08）----
//
// R75 彩排（image thala-rc:cab6042）#08 的實際序列：integration gate@1 的 Fail evidence 序號 364；
// build@3 的 process tree 在 391 結束，Core 在 393 就派了 build@4，build@3 的 harvest（401～414，
// CandidateNotRetained 413）晚於派工。之後 build@4／@5 同樣在 process tree 結束後、harvest 之前被派出
// （431→433、471→473），最新的 builder attempt 永遠還在跑，R61 的 gate 重跑條件一次都沒成立，最後
// build 重試上限 4 耗盡。根因是 integration Fail 分支的 builder producer 固定帶 `IntegrationRepair`，
// 沒有像 `producers_for_criterion` 一樣在 builder 仍在跑時給 `AlreadyRunning`；store 的
// `StageOccupied` 只擋到 process tree 結束為止。

const P9_SHIP_BUILDER_JOB: &str = "job-build-1";

/// #08 的形狀：ship candidate 已建立、沒有 FinalApproval（R75 的 #08 尚未核准），並發上限與 R75 授權
/// 相同（global 4、每個 subscription 3），仍在跑的 builder 不會讓派工落到 `AgentCapacity`。
fn p9_integration_fixture(claim: &str) -> (ClaimFacts, SimGit, ShipCandidate) {
    let (mut facts, git, ship) = integration_fixture(claim);
    facts
        .decisions
        .retain(|decision| !matches!(decision.kind, DecisionKind::FinalApproval(_)));
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 3;
    (facts, git, ship)
}

/// pure 路徑（可自訂 evidence 序號）；gate source 佔位 tip 比照 `assert_both_paths_with_git` 正規化。
fn p9_derive(facts: &ClaimFacts, git: &SimGit) -> NextStep {
    let facts = normalize_placeholder_gate_sources(facts, Some(git));
    continue_step(derive_next_step(&facts, git, &DeterministicFallback))
}

/// builder stage 的第 `attempt` 次修復已派出且仍 Launched（尚未收取，也還沒有結果與 decision）。
fn add_running_builder_attempt(
    facts: &mut ClaimFacts,
    attempt: u32,
    ship: &ShipCandidate,
) -> JobRef {
    let job_ref = JobRef {
        job: JobId::from(P9_SHIP_BUILDER_JOB),
        attempt,
    };
    let envelope = RuntimeEnvelope {
        runtime_instance_id: format!("p9-builder-runtime-{attempt}"),
        pid: 9100 + u64::from(attempt),
        process_start_time: 91,
        process_group_id: 9100 + u64::from(attempt),
        nonce: format!("p9-builder-{attempt}"),
    };
    facts.jobs.push(Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: StageId::from(BUILD),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: build_stage_digest(facts),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: Some(ship.id.clone()),
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from(format!("reservation-p9-build-{attempt}")),
        generation: 1,
        state: JobState::Launched(envelope.clone()),
        last_runtime_envelope: Some(envelope),
        current: true,
    });
    job_ref
}

/// harvest 收取仍在跑的 builder attempt：Applied＋Completed，沒有新 commit，記 `CandidateNotRetained`。
fn harvest_unchanged_builder(facts: &mut ClaimFacts, job_ref: &JobRef, decision_seq: u64) {
    let job = facts
        .jobs
        .iter_mut()
        .find(|job| &job.r#ref == job_ref)
        .expect("the running builder attempt exists");
    job.state = JobState::Terminal { collected: true };
    let job = job.clone();
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: job
                .last_runtime_envelope
                .as_ref()
                .unwrap()
                .runtime_instance_id
                .clone(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"summary": "integration 失敗是時序偶發，不需修改"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(decision_seq + 1),
        terminal_exit: Some(0),
    });
    facts.decisions.push(Decision {
        id: DecisionId::from(format!("p9-not-retained-{}", job_ref.attempt)),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from(format!("p9-launch-commit-{}", job_ref.attempt)),
            job: job_ref.clone(),
            reason: NonEmptyString::new("builder 輸出未保留為 candidate").unwrap(),
        },
        seq: Seq(decision_seq),
    });
}

fn waits_on(step: &NextStep, job: &JobRef) -> bool {
    step.actions().iter().any(|action| {
        matches!(action, NextAction::Waiting(WaitingCondition::RunningJob(running)) if running == job)
    })
}

#[test]
fn m5_exit_p9_integration_fail_waits_for_unharvested_builder_then_reruns_gate() {
    let (mut facts, git, ship) = p9_integration_fixture("claim-p9-integration");
    let failed = add_integration_evidence(
        &mut facts,
        &ship,
        "p9-integration-fail",
        1,
        flaky_gate_failure(),
    );

    // build@2（IntegrationRepair）已派出，process tree 已結束但 harvest 尚未收取（R75：391～401）。
    // 修正前這個 tick 會派 build@3（R75：393 派出 build@4）；修正後等 build@2 收取。
    let running = add_running_builder_attempt(&mut facts, 2, &ship);
    let waiting = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert!(
        ready_stages(&waiting).is_empty(),
        "an unharvested builder must not get a successor attempt: {waiting:#?}"
    );
    assert!(
        waits_on(&waiting, &running),
        "Core waits for the running builder: {waiting:#?}"
    );

    // harvest 收取 build@2：無變更（CandidateNotRetained 晚於 integration Fail）→ 重跑同一個 ship 的 integration gate。
    let decision_seq = facts.observed_seq.0 + 1_000;
    harvest_unchanged_builder(&mut facts, &running, decision_seq);
    let rerun = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(INTEGRATION_GATE)],
        "{rerun:#?}"
    );
    assert!(rerun.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from(INTEGRATION_GATE)
                && job.input.ship_candidate_input == Some(ship.id.clone())
    )));
    assert!(rerun.trace.criteria.iter().any(|evaluation| {
        evaluation.id == AcceptanceCriterionId::from("AC-3")
            && matches!(&evaluation.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == &failed)
    }));

    // 重跑通過（id 刻意排在 Fail 之前，順序只能由 evidence 序號決定）：AC-3 成立，沒有 FinalApproval → 問 FinalApproval。
    let passed = add_integration_evidence(
        &mut facts,
        &ship,
        "p9-a-integration-rerun-pass",
        2,
        EvidenceVerdict::Pass,
    );
    let approval = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert!(approval.trace.criteria.iter().any(|evaluation| {
        evaluation.id == AcceptanceCriterionId::from("AC-3")
            && matches!(&evaluation.verdict, CriterionVerdict::Satisfied { evidence } if evidence == &passed)
    }));
    assert!(
        approval.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::FinalApproval(id)) if id == &ship.id
        )),
        "a passing integration rerun reaches FinalApproval: {approval:#?}"
    );
    assert!(ready_stages(&approval).is_empty(), "{approval:#?}");
}

#[test]
fn m5_exit_p9_r75_hot_upgrade_mid_flight_waits_for_running_builder_then_reruns_gate() {
    // 熱升級時 #08 的形狀：build@2 已收取且無變更，但 build@3 已在修正前被派出、仍在跑（R75：414 的 build@4）。
    let (mut facts, git, ship) = p9_integration_fixture("claim-p9-mid-flight");
    add_integration_evidence(
        &mut facts,
        &ship,
        "p9-mid-integration-fail",
        1,
        flaky_gate_failure(),
    );
    let earlier = add_running_builder_attempt(&mut facts, 2, &ship);
    let decision_seq = facts.observed_seq.0 + 1_000;
    harvest_unchanged_builder(&mut facts, &earlier, decision_seq);
    let running = add_running_builder_attempt(&mut facts, 3, &ship);

    let step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert!(ready_stages(&step).is_empty(), "{step:#?}");
    assert!(waits_on(&step, &running), "{step:#?}");

    harvest_unchanged_builder(&mut facts, &running, decision_seq + 10);
    let rerun = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(INTEGRATION_GATE)],
        "{rerun:#?}"
    );
}

#[test]
fn m5_exit_p9_running_builder_at_retry_limit_waits_then_allows_last_integration_rerun() {
    // R75 #08 的最後一段（494）：build 重試數已達上限，而修正前多派的 builder 仍在跑時，Core 直接判
    // RetryExhausted。修正後先等它收取；無變更時 integration gate 還有一次重跑，重跑再 Fail 才耗盡。
    let (mut facts, git, ship) = p9_integration_fixture("claim-p9-retry-limit");
    facts.authorization.retry_limit = 1;
    let failed = add_integration_evidence(
        &mut facts,
        &ship,
        "p9-limit-integration-fail",
        1,
        flaky_gate_failure(),
    );
    let earlier = add_running_builder_attempt(&mut facts, 2, &ship);
    harvest_unchanged_builder(&mut facts, &earlier, 200);
    let running = add_running_builder_attempt(&mut facts, 3, &ship);
    set_evidence_seq(&mut facts, &[(&failed, 100)]);

    let step = p9_derive(&facts, &git);
    assert_eq!(
        step.trace
            .reconciled
            .retry_counts
            .get(&StageId::from(BUILD)),
        Some(&1),
        "{step:#?}"
    );
    assert!(waits_on(&step, &running), "{step:#?}");
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::Blocked { .. })),
        "a running builder is waited for, not reported as exhausted: {step:#?}"
    );

    harvest_unchanged_builder(&mut facts, &running, 210);
    let rerun = p9_derive(&facts, &git);
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(INTEGRATION_GATE)],
        "{rerun:#?}"
    );

    let refail = add_integration_evidence(
        &mut facts,
        &ship,
        "p9-limit-integration-refail",
        2,
        flaky_gate_failure(),
    );
    set_evidence_seq(&mut facts, &[(&refail, 300)]);
    let exhausted = p9_derive(&facts, &git);
    assert!(
        exhausted.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::RetryExhausted(stage)
            } if stage == &StageId::from(BUILD)
        )),
        "{exhausted:#?}"
    );
    assert!(ready_stages(&exhausted).is_empty(), "{exhausted:#?}");
}

// ---- P10b：plan 釘了 ship-required integration gate、卻沒有 integration AC（sol 審查 E）----
//
// 這時 criteria 迴圈看不到 integration criterion，失敗的 gate 由 ship eligibility 的
// `ShipBlocker::IntegrationEvidenceFailed` 處理。P9 之前這裡固定派 builder（`IntegrationRepair`）：
// builder 在跑也照派下一個 attempt，收取無變更也不重跑 gate。

/// P1 的 integration fixture（含 FinalApproval）去掉 integration AC：spec、workflow binding 與 plan
/// mapping 都不再有 AC-3，plan 仍釘 integration gate（ship-required）。spec 與 workflow 的 digest 隨之
/// 改變，evidence 的 spec surface、claim 與 plan 的 workflow identity 一併換成新值。
fn p10b_unmapped_gate_fixture(claim: &str) -> (ClaimFacts, SimGit, ShipCandidate) {
    let (mut facts, git, ship) = integration_fixture(claim);
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 3;
    let integration_ac = AcceptanceCriterionId::from("AC-3");
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == ship.source)
        .expect("ship candidate has a source")
        .clone();
    let old_spec = facts.spec.content_digest();
    facts
        .spec
        .acceptance_criteria
        .retain(|criterion| criterion.id != integration_ac);
    let new_spec = facts.spec.content_digest();
    for binding in &mut facts.workflow.bindings {
        binding
            .satisfies
            .retain(|criterion| criterion != &integration_ac);
    }
    let workflow = facts.workflow.identity();
    facts.claim.workflow = workflow.clone();
    let plan = facts.plan.as_mut().expect("fixture plan");
    plan.workflow = workflow;
    plan.acceptance_mapping.remove(&integration_ac);
    assert!(
        plan.gate_pins
            .iter()
            .any(|pin| pin.gate.as_ref() == "integration"),
        "the plan still pins the ship-required integration gate"
    );
    let old_surfaces = source.surfaces(old_spec).surfaces;
    let new_surfaces = source.surfaces(new_spec).surfaces;
    for evidence in &mut facts.evidence {
        evidence.criteria.remove(&integration_ac);
        for (surface, old_digest) in &old_surfaces {
            if evidence.required_surfaces.get(surface) == Some(old_digest) {
                evidence
                    .required_surfaces
                    .insert(*surface, new_surfaces[surface]);
            }
        }
    }
    (facts, git, ship)
}

/// 沒有對應 AC 的 integration gate evidence：criteria 為空。
fn add_unmapped_gate_evidence(
    facts: &mut ClaimFacts,
    ship: &ShipCandidate,
    id: &str,
    attempt: u32,
    verdict: EvidenceVerdict,
) -> EvidenceId {
    let evidence = add_integration_evidence(facts, ship, id, attempt, verdict);
    facts
        .evidence
        .iter_mut()
        .find(|item| item.id == evidence)
        .expect("evidence just added")
        .criteria
        .clear();
    evidence
}

#[test]
fn m5_exit_p10b_unmapped_integration_gate_waits_then_reruns_then_merges() {
    let (mut facts, git, ship) = p10b_unmapped_gate_fixture("claim-p10b-unmapped");
    add_unmapped_gate_evidence(&mut facts, &ship, "p10b-gate-fail", 1, flaky_gate_failure());

    // builder@2 已派出、尚未收取：等它，不派 builder@3。
    let running = add_running_builder_attempt(&mut facts, 2, &ship);
    let waiting = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert!(
        !waiting
            .trace
            .criteria
            .iter()
            .any(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-3")),
        "the fixture has no integration AC: {waiting:#?}"
    );
    assert!(
        ready_stages(&waiting).is_empty(),
        "an unharvested builder must not get a successor: {waiting:#?}"
    );
    assert!(waits_on(&waiting, &running), "{waiting:#?}");

    // 收取無變更 → 依 evidence 的 gate identity 重跑同一個 ship 的 integration gate。
    let decision_seq = facts.observed_seq.0 + 1_000;
    harvest_unchanged_builder(&mut facts, &running, decision_seq);
    let rerun = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(INTEGRATION_GATE)],
        "{rerun:#?}"
    );
    assert!(rerun.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from(INTEGRATION_GATE)
                && job.input.ship_candidate_input == Some(ship.id.clone())
    )));

    // 重跑通過（id 排在 Fail 之前）：可以 merge，binding 用重跑的 Pass。
    let passed = add_unmapped_gate_evidence(
        &mut facts,
        &ship,
        "p10b-a-gate-rerun-pass",
        2,
        EvidenceVerdict::Pass,
    );
    let ship_step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    let binding = ship_step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::GitOperation(GitOperationIntent::Merge(binding)) => Some(binding.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the passing rerun ships: {ship_step:#?}"));
    assert_eq!(
        binding.integration_evidence(),
        std::slice::from_ref(&passed)
    );
}

#[test]
fn m5_exit_p10b_unmapped_integration_gate_refail_returns_to_builder_within_retry_limit() {
    let (mut facts, git, ship) = p10b_unmapped_gate_fixture("claim-p10b-unmapped-limit");
    facts.authorization.retry_limit = 1;
    let failed = add_unmapped_gate_evidence(
        &mut facts,
        &ship,
        "p10b-limit-gate-fail",
        1,
        flaky_gate_failure(),
    );
    let running = add_running_builder_attempt(&mut facts, 2, &ship);
    harvest_unchanged_builder(&mut facts, &running, 200);
    set_evidence_seq(&mut facts, &[(&failed, 100)]);

    // 收取無變更（重試數 1＝上限）→ 仍放行最後一次 gate 重跑。
    let rerun = p9_derive(&facts, &git);
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(INTEGRATION_GATE)],
        "{rerun:#?}"
    );

    // 重跑再 Fail（晚於無變更）→ 回 builder，重試已用完 → RetryExhausted。
    let refail = add_unmapped_gate_evidence(
        &mut facts,
        &ship,
        "p10b-limit-gate-refail",
        2,
        flaky_gate_failure(),
    );
    set_evidence_seq(&mut facts, &[(&refail, 300)]);
    let exhausted = p9_derive(&facts, &git);
    assert!(
        exhausted.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::RetryExhausted(stage)
            } if stage == &StageId::from(BUILD)
        )),
        "{exhausted:#?}"
    );
    assert!(ready_stages(&exhausted).is_empty(), "{exhausted:#?}");
}

// ---- P11：第二個 ship-required gate（衛生 gate，owner R87）----
//
// 衛生 gate 與 integration 一樣在 ship candidate 上執行（evidence 面含 IntegrationTree），Core 以同一套
// integration criterion 規則處理：Fail 先回 builder，builder 無變更就只重跑衛生 gate，不重跑已通過的
// integration gate；兩個 gate 都 Pass 才 merge。

const HYGIENE_GATE: &str = "hygiene-gate";

/// P1 的 integration fixture（含 FinalApproval）加上 ship-required 的 hygiene gate：spec 多 AC-4、
/// workflow binding 與 plan（stage、pin、mapping）同步。spec 與 workflow 的 digest 隨之改變，
/// evidence 的 spec surface、claim 與 plan 的 workflow identity 一併換成新值（比照 P10b fixture）。
fn p11_hygiene_fixture(claim: &str) -> (ClaimFacts, SimGit, ShipCandidate) {
    use thala_domain::gate::Gate;
    use thala_domain::ids::{GateId, GateRevision};
    use thala_domain::plan::{AcceptanceProducer, GatePin, Stage, StageOutput};
    use thala_domain::spec::{AcceptanceCriterion, VerificationKind};

    let (mut facts, git, ship) = integration_fixture(claim);
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 3;
    let hygiene_ac = AcceptanceCriterionId::from("AC-4");
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == ship.source)
        .expect("ship candidate has a source")
        .clone();
    let old_spec = facts.spec.content_digest();
    facts.spec.acceptance_criteria.push(AcceptanceCriterion {
        id: hygiene_ac.clone(),
        statement: "ship-required hygiene gate 在 ship candidate 上執行並通過。".into(),
        verification: VerificationKind::MachineGate {
            gate: GateId::from("hygiene"),
        },
        gherkin: Vec::new(),
    });
    let new_spec = facts.spec.content_digest();
    for binding in &mut facts.workflow.bindings {
        if binding
            .satisfies
            .contains(&AcceptanceCriterionId::from("AC-3"))
        {
            binding.satisfies.push(hygiene_ac.clone());
        }
    }
    let workflow = facts.workflow.identity();
    facts.claim.workflow = workflow.clone();
    let gate = Gate {
        id: GateId::from("hygiene"),
        revision: GateRevision(1),
        how_to_execute: ".thala/gates/hygiene/run.py --clippy".into(),
        required_environment: "runner=worktree-exec\npackage=thala_hygiene".into(),
        evidence_surfaces: BTreeSet::from([Surface::Base, Surface::Spec, Surface::IntegrationTree]),
        ship_required: true,
        implementation_paths: BTreeSet::from([".thala/gates/hygiene.json".into()]),
    };
    let source_commit = facts
        .gate_sources
        .values()
        .next()
        .expect("fixture gates have sources")
        .clone();
    facts.gate_sources.insert(gate.identity(), source_commit);
    facts.gates.push(gate);
    // 衛生 gate 宣告 implementation_paths：candidate 的 touched paths 必須已知且不含它們，
    // 否則 Core 先要求核准 gate 變更（GateImplementationTouched），與正式 harvest 記錄的路徑一致。
    facts.candidate_touched_paths.insert(
        source.id.clone(),
        BTreeSet::from(["crates/thala-daemon/src/lib.rs".to_owned()]),
    );
    let plan = facts.plan.as_mut().expect("fixture plan");
    plan.workflow = workflow;
    plan.stages.push(Stage {
        id: StageId::from(HYGIENE_GATE),
        persona: Persona::Reviewer,
        inputs: vec![StageInput::ShipCandidate],
        outputs: vec![StageOutput::Evidence {
            gate: GateId::from("hygiene"),
        }],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.gate_pins.push(GatePin {
        gate: GateId::from("hygiene"),
        revision: GateRevision(1),
    });
    plan.acceptance_mapping.insert(
        hygiene_ac,
        AcceptanceProducer::Stage(StageId::from(HYGIENE_GATE)),
    );
    let old_surfaces = source.surfaces(old_spec).surfaces;
    let new_surfaces = source.surfaces(new_spec).surfaces;
    for evidence in &mut facts.evidence {
        for (surface, old_digest) in &old_surfaces {
            if evidence.required_surfaces.get(surface) == Some(old_digest) {
                evidence
                    .required_surfaces
                    .insert(*surface, new_surfaces[surface]);
            }
        }
    }
    (facts, git, ship)
}

fn add_hygiene_evidence(
    facts: &mut ClaimFacts,
    ship: &ShipCandidate,
    id: &str,
    attempt: u32,
    verdict: EvidenceVerdict,
) -> EvidenceId {
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == ship.source)
        .expect("ship candidate has a source");
    let surfaces = ship.surfaces(source, facts.spec.content_digest()).surfaces;
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "hygiene")
        .expect("fixture has the hygiene gate");
    let required_surfaces = gate
        .evidence_surfaces
        .iter()
        .map(|surface| (*surface, surfaces[surface]))
        .collect();
    let evidence_id = EvidenceId::from(id);
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: evidence_id.clone(),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-4")]),
                required_surfaces,
                verdict,
                origin: JobRef {
                    job: JobId::from("job-p11-hygiene-gate"),
                    attempt,
                },
                provenance: Provenance {
                    agent_model: reviewer_model(),
                    persona: Persona::Reviewer,
                    workflow_kind: facts.workflow.kind,
                    candidate_origin: None,
                },
                freshness: None,
                accepted: true,
            },
            Persona::Reviewer,
        )
        .expect("reviewer-origin hygiene evidence is valid"),
    );
    evidence_id
}

/// R76 #19 的污染形狀：衛生 gate 的 fmt finding。
fn hygiene_fmt_failure() -> EvidenceVerdict {
    EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "test hygiene/fmt crates/thala-daemon/tests/wp4b_scripts.rs 未經 rustfmt 格式化 ... FAILED"
                .into(),
            disposition: FindingDisposition::Repair,
        }],
    }
}

#[test]
fn m5_exit_p11_hygiene_fail_returns_to_builder_then_reruns_only_hygiene_then_ships() {
    let (mut facts, git, ship) = p11_hygiene_fixture("claim-p11-hygiene");
    let integration = add_integration_evidence(
        &mut facts,
        &ship,
        "p11-integration-pass",
        1,
        EvidenceVerdict::Pass,
    );

    // integration 已 Pass、衛生 gate 尚無 evidence：只派衛生 gate，不 merge。
    let missing = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&missing),
        vec![StageId::from(HYGIENE_GATE)],
        "{missing:#?}"
    );
    assert!(!missing.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));

    // 衛生 gate Fail：與 integration Fail 相同，先派 builder 修復（IntegrationRepair 帶衛生 evidence）。
    let failed = add_hygiene_evidence(
        &mut facts,
        &ship,
        "p11-hygiene-fail",
        1,
        hygiene_fmt_failure(),
    );
    let repair = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&repair),
        vec![StageId::from(BUILD)],
        "{repair:#?}"
    );
    assert!(repair.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            input: StageInput::ShipCandidate,
            reason: ProduceReason::IntegrationRepair { evidence },
        } if stage == &StageId::from(BUILD) && evidence == &failed
    )));
    assert!(repair.trace.criteria.iter().any(|evaluation| {
        evaluation.id == AcceptanceCriterionId::from("AC-4")
            && matches!(&evaluation.verdict, CriterionVerdict::Failed { evidence, .. } if evidence == &failed)
    }));

    // builder 無變更：只重跑同一個 ship 的衛生 gate，已通過的 integration gate 不重跑。
    let decision_seq = facts.observed_seq.0 + 1_000;
    add_unchanged_builder_attempt(&mut facts, 2, None, Some(ship.id.clone()), decision_seq);
    let rerun = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert_eq!(
        ready_stages(&rerun),
        vec![StageId::from(HYGIENE_GATE)],
        "{rerun:#?}"
    );
    assert!(rerun.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from(HYGIENE_GATE)
                && job.input.ship_candidate_input == Some(ship.id.clone())
    )));

    // 衛生 gate 重跑 Pass（id 排在 Fail 之前）：兩個 ship gate 都通過才 merge，binding 帶兩份 evidence。
    let passed = add_hygiene_evidence(
        &mut facts,
        &ship,
        "p11-a-hygiene-rerun-pass",
        2,
        EvidenceVerdict::Pass,
    );
    let ship_step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    let binding = ship_step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::GitOperation(GitOperationIntent::Merge(binding)) => Some(binding.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("both ship gates passed: {ship_step:#?}"));
    assert_eq!(
        binding
            .integration_evidence()
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([integration, passed])
    );
}

#[test]
fn m5_exit_p11_fresh_ship_dispatches_both_ship_gates() {
    // 每張 claim 都會經過的形狀：ship candidate 剛建立，兩個 ship gate 都還沒有 evidence。
    let (facts, git, ship) = p11_hygiene_fixture("claim-p11-fresh-ship");
    let step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    let mut ready = ready_stages(&step);
    ready.sort();
    assert_eq!(
        ready,
        vec![StageId::from(HYGIENE_GATE), StageId::from(INTEGRATION_GATE)],
        "{step:#?}"
    );
    assert!(step.actions().iter().all(|action| match action {
        NextAction::ReadyJob(job) => job.input.ship_candidate_input == Some(ship.id.clone()),
        _ => true,
    }));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));
}

#[test]
fn m5_exit_p11_both_ship_gates_fail_dispatch_one_builder_then_rerun_both() {
    // R76 #19 的形狀：同一個 ship 上衛生 gate（fmt 污染）與 integration gate（時序偶發）同時 Fail。
    let (mut facts, git, ship) = p11_hygiene_fixture("claim-p11-both-fail");
    let integration_failed = add_integration_evidence(
        &mut facts,
        &ship,
        "p11-both-integration-fail",
        1,
        flaky_gate_failure(),
    );
    let hygiene_failed = add_hygiene_evidence(
        &mut facts,
        &ship,
        "p11-both-hygiene-fail",
        1,
        hygiene_fmt_failure(),
    );
    let repair = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    // 兩個失敗各有一個 `IntegrationRepair` producer（evidence 不同、producer 不去重），NextStep 因此帶
    // 兩個完全相同的 `ReadyJob(build@2)`。daemon 的派工以 claim＋stage＋contract digest 決定 job id，
    // 第二個回 `AlreadyDispatched`，實際只有一個 builder attempt；這裡鎖定「只有一個不同的 builder
    // attempt」，不鎖定重複的筆數。
    let builders = repair
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from(BUILD) => Some(job.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(!builders.is_empty(), "{repair:#?}");
    assert!(
        builders
            .iter()
            .all(|job| job == &builders[0] && job.attempt == 2),
        "two failed ship gates dispatch one builder attempt: {repair:#?}"
    );
    assert!(
        ready_stages(&repair)
            .iter()
            .all(|stage| stage == &StageId::from(BUILD)),
        "{repair:#?}"
    );
    for failed in [&integration_failed, &hygiene_failed] {
        assert!(
            repair.trace.criteria.iter().any(|evaluation| matches!(
                &evaluation.verdict,
                CriterionVerdict::Failed { evidence, .. } if evidence == failed
            )),
            "{repair:#?}"
        );
    }

    // builder 判斷不需修改：兩個失敗的 ship gate 都在同一個 ship 上重跑。
    let decision_seq = facts.observed_seq.0 + 1_000;
    add_unchanged_builder_attempt(&mut facts, 2, None, Some(ship.id.clone()), decision_seq);
    let rerun = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    let mut ready = ready_stages(&rerun);
    ready.sort();
    assert_eq!(
        ready,
        vec![StageId::from(HYGIENE_GATE), StageId::from(INTEGRATION_GATE)],
        "{rerun:#?}"
    );
}

// #110：integration gate 在 ship candidate 上失敗、target 已前進（ship 樹 ≠ source candidate 樹）、
// ship 無衝突時，Core 派出的 IntegrationRepair builder 的 worktree 起點是 source candidate 的樹，
// expected_build 必須與它一致；integration gate stage 仍用合併後的樹。
fn issue110_advanced_fixture(claim: &str) -> (ClaimFacts, SimGit, ShipCandidate, EvidenceId) {
    let (mut facts, git, ship) = integration_fixture(claim);
    let advanced = ShipCandidate::new(
        ship.claim.clone(),
        ship.source.clone(),
        ship.expected_target.clone(),
        MergeStrategy::MergeCommit,
        TreeId::from("issue110-advanced-merged-tree"),
        None,
        ship.created_seq,
    );
    facts.ship_candidates.clear();
    facts.ship_candidates.push(advanced.clone());
    let failed = add_integration_evidence(
        &mut facts,
        &advanced,
        "issue110-integration-fail",
        1,
        flaky_gate_failure(),
    );
    (facts, git, advanced, failed)
}

fn issue110_source_tree(facts: &ClaimFacts) -> TreeId {
    match &facts.candidates[0].identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!("fixture candidate is git"),
    }
}

#[test]
fn issue110_repair_builder_expected_build_is_source_tree_and_binding_applies() {
    let (facts, git, ship, failed) = issue110_advanced_fixture("claim-issue110-repair");
    let source_tree = issue110_source_tree(&facts);
    assert_ne!(source_tree, ship.result_tree, "target 已前進");

    let step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            input: StageInput::ShipCandidate,
            reason: ProduceReason::IntegrationRepair { evidence },
        } if stage == &StageId::from(BUILD) && evidence == &failed
    )));
    let ready = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from(BUILD) => Some(job.clone()),
            _ => None,
        })
        .expect("Core 派出 IntegrationRepair builder job");
    assert_eq!(
        ready.input.expected_build,
        Some(BuildId::of_candidate(&facts.candidates[0].identity))
    );

    // 以 ReadyJob 組出已結束的 Job，wrapper 回報 launch tree＝source candidate 樹。
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 1,
        process_start_time: 1,
        process_group_id: 1,
        nonce: "issue110".into(),
    };
    let job_ref = JobRef {
        job: JobId::from("job-issue110-repair"),
        attempt: ready.attempt,
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: ReservationId::from("issue110-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: false },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    };
    let result_with = |actual_build| JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(0),
    };
    assert_eq!(
        accept_job_result(
            &job,
            &result_with(Some(BuildId::of_integration_tree(&source_tree)))
        ),
        ResultAcceptance::Applied
    );
    // 反向：以合併後的樹當 expected_build 時（修正前的行為）會是 HistoryOnly。
    assert!(matches!(
        accept_job_result(
            &job,
            &result_with(Some(BuildId::of_integration_tree(&ship.result_tree)))
        ),
        ResultAcceptance::HistoryOnly(_)
    ));
}

#[test]
fn issue110_integration_gate_stage_still_expects_merged_tree_after_failure() {
    let (mut facts, git, ship, _failed) = issue110_advanced_fixture("claim-issue110-gate");
    // builder 判斷不需修改後，Core 改派同一個 ship 的 integration gate。
    let decision_seq = facts.observed_seq.0 + 1_000;
    add_unchanged_builder_attempt(&mut facts, 2, None, Some(ship.id.clone()), decision_seq);
    let step = continue_step(assert_both_paths_with_git(
        &facts,
        &git,
        &DeterministicFallback,
    ));
    let gate = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from(INTEGRATION_GATE) => {
                Some(job.clone())
            }
            _ => None,
        })
        .expect("integration gate 重跑");
    assert_eq!(
        gate.input.expected_build,
        Some(BuildId::of_integration_tree(&ship.result_tree))
    );
}
