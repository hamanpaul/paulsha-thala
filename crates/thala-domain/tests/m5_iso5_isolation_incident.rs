//! ISO-3（WP8 review5 第 3 項，審查 #4 隔離事故方案）：facts→domain 的 claim 級隔離事故阻擋。
//!
//! 純 domain：不啟動程序、不需 root、不碰檔案系統；facts 由 testkit 建構器產生，事故以
//! `ClaimFacts.unresolved_isolation_incidents` 注入（store 端載入另見 thala-store 的 m5_store_api）。

use std::collections::BTreeSet;

use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::candidate::{Candidate, CandidateIdentity, Surface};
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::facts::{ClaimFacts, IsolationIncidentRecord};
use thala_domain::git_operation::GitOperation;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CommitId, DecisionId, EvidenceId, JobId, NonEmptyString,
    OperationId, ReservationId, Seq,
};
use thala_domain::job::{Job, JobRef, JobState, RuntimeEnvelope, Shell};
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, ReadyJob,
};
use thala_domain::persona::Persona;
use thala_domain::ports::{DeterministicFallback, GitHistoryPort, GitOperationPort};
use thala_domain::projection::next_step_view;
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    facts_git_for_test, normalize_placeholder_gate_sources, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

fn derive(facts: &ClaimFacts) -> Derivation {
    let git = facts_git_for_test(facts);
    derive_next_step(facts, &git, &DeterministicFallback)
}

fn continue_step(derivation: Derivation) -> NextStep {
    match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("open claim closed unexpectedly: {closure:?}"),
    }
}

fn incident(id: &str, job: &JobRef, kind: &str) -> IsolationIncidentRecord {
    IsolationIncidentRecord {
        incident_id: id.to_owned(),
        job: job.job.clone(),
        attempt: job.attempt,
        kind: kind.to_owned(),
    }
}

fn isolation_blocked(job: &JobRef, kind: &str) -> NextAction {
    NextAction::Blocked {
        reason: BlockedReason::IsolationIncident {
            job: job.clone(),
            kind: kind.to_owned(),
        },
    }
}

fn ready_stages(step: &NextStep) -> BTreeSet<String> {
    step.actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(ready) => Some(ready.stage.to_string()),
            _ => None,
        })
        .collect()
}

fn launched(facts: &ClaimFacts, ready: &ReadyJob, job: &str) -> Job {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: facts.current_runtime_instance_id.clone(),
        pid: 4242,
        process_start_time: 7,
        process_group_id: 4242,
        nonce: format!("nonce-{job}"),
    };
    Job {
        r#ref: JobRef {
            job: JobId::from(job),
            attempt: ready.attempt,
        },
        claim: facts.claim.id.clone(),
        stage: ready.stage.clone(),
        persona: ready.persona,
        agent_model: ready.agent_model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: ready.stage_contract_digest,
        input: ready.input.clone(),
        reservation: ReservationId::from(format!("reservation-{job}")),
        generation: 1,
        state: JobState::Launched(envelope.clone()),
        last_runtime_envelope: Some(envelope),
        current: true,
    }
}

/// 同一 claim 兩個獨立 stage：review 已在執行（事故所在），unit-gate 本來可派工。
fn two_stage_facts() -> (ClaimFacts, JobRef) {
    let mut facts = ClaimFactsBuilder::new("claim-iso5-two-stage")
        .accepted_candidate("tree-iso5", "T0")
        .queue_position(0, &[])
        .build();
    facts.evidence.clear();
    facts.budgets.push(
        Budget::new(
            BudgetId::from("budget-iso5"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(500),
        )
        .expect("claim budget has a matching owner"),
    );
    let initial = continue_step(derive(&facts));
    assert_eq!(
        ready_stages(&initial),
        BTreeSet::from(["review".to_owned(), "unit-gate".to_owned()]),
        "fixture must offer two independent stages: {:?}",
        initial.actions()
    );
    let review = initial
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(ready) if ready.stage.as_ref() == "review" => Some(ready.clone()),
            _ => None,
        })
        .expect("review stage is ready");
    let job = launched(&facts, &review, "job-review-iso5");
    let job_ref = job.r#ref.clone();
    facts.jobs.push(job);
    (facts, job_ref)
}

#[test]
fn m5_iso5_blocked_unresolved_incident_blocks_whole_claim_and_independent_stage() {
    let (mut facts, review) = two_stage_facts();
    let baseline = continue_step(derive(&facts));
    assert_eq!(
        ready_stages(&baseline),
        BTreeSet::from(["unit-gate".to_owned()])
    );
    assert!(baseline.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(thala_domain::next_step::WaitingCondition::RunningJob(job)) if job == &review
    )));

    facts.unresolved_isolation_incidents = vec![incident("isolation-41", &review, "leak")];
    let step = continue_step(derive(&facts));
    assert_eq!(
        step.actions(),
        [isolation_blocked(&review, "leak")],
        "an unresolved incident must block the whole claim before any producer"
    );
    assert!(ready_stages(&step).is_empty());
    assert!(step.trace.producers.is_empty());
    assert!(step.trace.authorized.is_empty());
    assert!(step.trace.scheduled.is_empty());
    assert!(step.trace.queue_event.is_none());
    // 推導前段（reconcile、criteria）照常保留在 trace 供 inspect／progress 使用。
    assert_eq!(step.trace.criteria, baseline.trace.criteria);
    assert_eq!(step.trace.reconciled, baseline.trace.reconciled);

    let rendered = next_step_view(&step).actions.join(" ");
    assert!(rendered.contains("job-review-iso5@1"), "{rendered}");
    assert!(rendered.contains("隔離事故"), "{rendered}");
    assert!(!rendered.contains("IsolationIncident"), "{rendered}");
}

#[test]
fn m5_iso5_blocked_incident_of_other_job_still_blocks_claim_without_asks() {
    let (mut facts, review) = two_stage_facts();
    let build = facts
        .jobs
        .iter()
        .find(|job| job.stage.as_ref() == "build")
        .map(|job| job.r#ref.clone())
        .expect("fixture has the collected build job");
    // 同 job／kind 的不同 phase 事故只成為一個阻擋；另一 kind 與另一 job 各自保留，依偵測序。
    facts.unresolved_isolation_incidents = vec![
        incident("isolation-50", &build, "residue"),
        incident("isolation-51", &review, "diverged"),
        incident("isolation-52", &build, "residue"),
        incident("isolation-53", &build, "probe_error"),
    ];
    // 事故只能由 owner 裁決解除；ResolveBlocked 的回答無法清除事故，故截止後也不轉成提問。
    facts.blocked_deadline_passed = true;
    let step = continue_step(derive(&facts));
    assert_eq!(
        step.actions(),
        [
            isolation_blocked(&build, "residue"),
            isolation_blocked(&review, "diverged"),
            isolation_blocked(&build, "probe_error"),
        ]
    );
}

#[test]
fn m5_iso5_blocked_resolved_incident_restores_baseline_derivation() {
    let (mut facts, review) = two_stage_facts();
    let baseline = derive(&facts);
    facts.unresolved_isolation_incidents = vec![incident("isolation-60", &review, "missing")];
    assert!(matches!(
        continue_step(derive(&facts)).actions(),
        [NextAction::Blocked {
            reason: BlockedReason::IsolationIncident { .. }
        }]
    ));
    // 裁決後 store 不再把該事故放進 unresolved 清單：推導與從未發生事故時完全相同。
    facts.unresolved_isolation_incidents.clear();
    assert_eq!(derive(&facts), baseline);
}

#[test]
fn m5_iso5_blocked_closed_claim_keeps_persisted_closure() {
    let (mut facts, review) = two_stage_facts();
    let closure = Closure::Reject {
        reason: NonEmptyString::new("owner withdrew the claim").unwrap(),
        decided_by: DecisionId::from("cancel-claim-iso5-two-stage-9"),
    };
    facts.claim.closure = Some(closure.clone());
    facts.unresolved_isolation_incidents = vec![incident("isolation-70", &review, "leak")];
    assert_eq!(derive(&facts), Derivation::Close(closure));
}

fn reviewer_model() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "sonnet".into(),
    }
}

/// 與 c7 的 merge 情境同形：已採信 candidate、ship candidate、integration Pass、final approval，
/// 經 SimGit 合併後推導會 Close(Done)。
fn merged_facts() -> (ClaimFacts, SimGit) {
    let mut facts = ClaimFactsBuilder::new("claim-iso5-merged")
        .accepted_candidate("tree-iso5-merged", "T0")
        .queue_position(0, &[])
        .build();
    let repo = facts.claim.repo.clone();
    let branch = facts.claim.target_branch.clone();
    let mut git = SimGit::new();
    let base = git.create_branch(&repo, &branch, "target-base");
    let old = facts.candidates[0].clone();
    let CandidateIdentity::Git { tree, .. } = &old.identity else {
        unreachable!("builder candidates are git candidates")
    };
    let source = git.commit(std::slice::from_ref(&base), tree.clone());
    let replacement = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree: tree.clone(),
            base: base.clone(),
            work_diff: git
                .patch_id(&source)
                .expect("simulated source has a patch id"),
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
    facts.candidates[0] = replacement;
    let target = TargetTip {
        repo,
        branch,
        commit: base.clone(),
    };
    facts.merge_queue.current_tip = base.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            facts.observed_seq,
            SnapshotBody::GitTargetTip(target.clone()),
        )
        .expect("target-tip snapshot matches its kind"),
    );

    let preview = git.merge_preview(&target, &source, MergeStrategy::MergeCommit);
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        facts.candidates[0].id.clone(),
        target,
        MergeStrategy::MergeCommit,
        preview.result_tree,
        None,
        Seq(facts.observed_seq.0 + 2),
    );
    facts.ship_candidates.push(ship.clone());
    let ship_surfaces = ship
        .surfaces(&facts.candidates[0], facts.spec.content_digest())
        .surfaces;
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "integration")
        .expect("fixture has the integration gate")
        .identity();
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: EvidenceId::from("integration-iso5"),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate { identity: gate },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
                required_surfaces: [Surface::Base, Surface::IntegrationTree]
                    .into_iter()
                    .map(|surface| (surface, ship_surfaces[&surface]))
                    .collect(),
                verdict: EvidenceVerdict::Pass,
                origin: JobRef {
                    job: JobId::from("origin-integration-iso5"),
                    attempt: 1,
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
    let CandidateIdentity::Git { work_diff, .. } = &facts.candidates[0].identity else {
        unreachable!("replacement is a git candidate")
    };
    facts.decisions.push(Decision {
        id: DecisionId::from("final-approval"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff: work_diff.clone(),
            spec_version: facts.spec.version,
            source_candidate: facts.candidates[0].id.clone(),
            ship_candidate_id: None,
        }),
        seq: Seq(facts.observed_seq.0 + 1),
    });

    // builder 以佔位 tip 填 gate_sources；SimGit 不認識的佔位來源正規化為當前 target tip（同 testkit 雙路徑）。
    let mut facts = normalize_placeholder_gate_sources(&facts, Some(&git));
    let ready = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    let binding = ready
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::GitOperation(thala_domain::next_step::GitOperationIntent::Merge(
                binding,
            )) => Some(binding.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected merge intent; actions: {:?}", ready.actions()));
    assert_eq!(binding.source_commit(), &source);
    let mut operation = GitOperation::merge(
        OperationId::from("merge-iso5"),
        facts.claim.id.clone(),
        &binding,
        Seq(facts.observed_seq.0 + 10),
    );
    operation.result = Some(
        git.execute(&operation)
            .expect("merge has a definitive receipt"),
    );
    facts.git_operations.push(operation);
    (facts, git)
}

#[test]
fn m5_iso5_blocked_unresolved_incident_overrides_close_derivation() {
    let (mut facts, git) = merged_facts();
    let tip: CommitId = git.tip(&facts.claim.repo, &facts.claim.target_branch);
    assert_ne!(
        tip, facts.merge_queue.current_tip,
        "the simulated merge moved the target"
    );
    assert!(matches!(
        derive_next_step(&facts, &git, &DeterministicFallback),
        Derivation::Close(Closure::Done(_))
    ));

    let origin = facts.jobs[0].r#ref.clone();
    facts.unresolved_isolation_incidents = vec![incident("isolation-80", &origin, "residue")];
    let step = continue_step(derive_next_step(&facts, &git, &DeterministicFallback));
    assert_eq!(step.actions(), [isolation_blocked(&origin, "residue")]);
}

#[test]
fn m5_iso5_blocked_wire_shape_and_facts_default() {
    let job = JobRef {
        job: JobId::from("job-wire"),
        attempt: 3,
    };
    let reason = BlockedReason::IsolationIncident {
        job: job.clone(),
        kind: "lease_unsafe".into(),
    };
    let value = serde_json::to_value(&reason).unwrap();
    assert_eq!(value["isolation_incident"]["job"]["job"], "job-wire");
    assert_eq!(value["isolation_incident"]["job"]["attempt"], 3);
    assert_eq!(value["isolation_incident"]["kind"], "lease_unsafe");
    assert_eq!(
        serde_json::from_value::<BlockedReason>(value).unwrap(),
        reason
    );

    let mut facts = ClaimFactsBuilder::new("claim-iso5-wire").build();
    let mut value = serde_json::to_value(&facts).unwrap();
    assert!(
        value.get("unresolved_isolation_incidents").is_none(),
        "empty list keeps the pre-ISO-3 wire shape"
    );
    value
        .as_object_mut()
        .unwrap()
        .remove("unresolved_isolation_incidents");
    assert_eq!(
        serde_json::from_value::<ClaimFacts>(value).unwrap(),
        facts,
        "facts written before ISO-3 decode with no unresolved incidents"
    );
    facts.unresolved_isolation_incidents =
        vec![incident("isolation-90", &job, "credential_failed")];
    let value = serde_json::to_value(&facts).unwrap();
    assert_eq!(
        value["unresolved_isolation_incidents"][0],
        serde_json::json!({
            "incident_id": "isolation-90",
            "job": "job-wire",
            "attempt": 3,
            "kind": "credential_failed"
        })
    );
    assert_eq!(serde_json::from_value::<ClaimFacts>(value).unwrap(), facts);
}
