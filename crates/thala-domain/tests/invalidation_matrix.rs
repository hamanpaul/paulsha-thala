mod common;

use common::fixture;
use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;

use thala_domain::authorization::{AgentModel, ApiFallback, Authorization};
use thala_domain::budget::{
    balance, ledger_apply, Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind,
    SettlementKey, Units,
};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    Surface,
};
use thala_domain::decision::FinalApproval;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_applicability, evidence_surfaces_complete, Applicability, Evidence, EvidenceProducer,
    EvidenceSubject, EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    AcceptanceCriterionId, BudgetId, CommitId, EvidenceId, GateId, JobId, LedgerEntryId,
    ReservationId, Seq, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{generation_after, JobRef, JobState, RuntimeEnvelope, RuntimeEvent};
use thala_domain::next_step::{
    AuthorizedProducer, BlockedReason, CriterionVerdict, Derivation, GitOperationIntent,
    NextAction, Producer, WaitingCondition,
};
use thala_domain::plan::{AcceptanceProducer, GatePin, PlanTask, Stage, StageInput, StageOutput};
use thala_domain::ports::DeterministicFallback;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::ship_candidate::{
    approval_applicability, ApprovalApplicability, MergeStrategy, ShipCandidate, TargetTip,
};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{FreshnessClass, Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    adopt_plan_revision_and_reload, apply_runtime_event, assert_both_paths,
    assert_both_paths_with_git, assert_both_paths_with_snapshot_history, builder_model,
    insert_spec_revision_and_reload, reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

fn facts() -> ClaimFacts {
    ClaimFactsBuilder::t0()
}

fn candidate_evidence_applicability(
    facts: &ClaimFacts,
    candidate: &Candidate,
) -> Vec<Applicability> {
    let subject = EvidenceSubject::Candidate(candidate.id.clone());
    let spec = facts.latest_spec.as_ref().unwrap_or(&facts.spec);
    let surfaces = candidate.surfaces(spec.content_digest());
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    facts
        .evidence
        .iter()
        .filter(|evidence| matches!(evidence.subject, EvidenceSubject::Candidate(_)))
        .map(|evidence| evidence_applicability(evidence, &subject, &surfaces, &pins))
        .collect()
}

fn all_candidate_evidence_applicability(
    facts: &ClaimFacts,
) -> Vec<(EvidenceId, EvidenceSubject, Applicability)> {
    facts
        .evidence
        .iter()
        .filter_map(|evidence| {
            let EvidenceSubject::Candidate(candidate_id) = &evidence.subject else {
                return None;
            };
            let candidate = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == candidate_id)?;
            let spec = facts.latest_spec.as_ref().unwrap_or(&facts.spec);
            let surfaces = candidate.surfaces(spec.content_digest());
            let pins = facts
                .plan
                .as_ref()?
                .gate_pins
                .iter()
                .map(|pin| pin.identity())
                .collect::<Vec<_>>();
            Some((
                evidence.id.clone(),
                evidence.subject.clone(),
                evidence_applicability(evidence, &evidence.subject, &surfaces, &pins),
            ))
        })
        .collect()
}

fn set_latest_authorization(facts: &mut ClaimFacts, latest: Authorization) {
    facts.authorization_latest_version = latest.version;
    facts.latest_authorization = Some(latest);
}

fn add_candidate(
    facts: &mut ClaimFacts,
    identity: CandidateIdentity,
    seq: u64,
    origin: CandidateOrigin,
) -> Candidate {
    let parent = facts.candidates[0].clone();
    let acceptance = AcceptanceRecord::new(
        parent.accepted.as_ref().unwrap().by_job.clone(),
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
    .expect("fixture acceptance checks pass");
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        identity,
        facts.spec.version,
        Lineage {
            parent: Some(parent.id),
            origin,
        },
        Some(acceptance),
    );
    facts.candidates.push(candidate.clone());
    candidate
}

fn launch_job(facts: &mut ClaimFacts, index: usize) -> JobRef {
    let runtime_instance_id = facts.current_runtime_instance_id.clone();
    let job = &mut facts.jobs[index];
    let envelope = RuntimeEnvelope {
        runtime_instance_id,
        pid: 42 + index as u64,
        process_start_time: 7,
        process_group_id: 42 + index as u64,
        nonce: format!("runtime-nonce-{index}"),
    };
    job.state = JobState::Launched(envelope.clone());
    job.last_runtime_envelope = Some(envelope);
    job.current = true;
    job.r#ref.clone()
}

fn add_claim_budget(facts: &mut ClaimFacts, id: &str) {
    facts.budgets.push(
        Budget::new(
            BudgetId::from(id),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(20),
        )
        .expect("claim budget matches its owner"),
    );
}

fn remove_criterion_evidence(facts: &mut ClaimFacts, criterion: &str) {
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from(criterion))
    });
}

fn add_integration_gate_evidence(
    facts: &mut ClaimFacts,
    subject: EvidenceSubject,
    required_surfaces: BTreeMap<Surface, Digest>,
    id: &str,
) -> Evidence {
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id.as_ref() == "integration")
        .expect("fixture has integration gate");
    let evidence = Evidence::new(
        Evidence {
            id: id.into(),
            claim: facts.claim.id.clone(),
            subject,
            producer: EvidenceProducer::Gate {
                identity: gate.identity(),
            },
            criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
            required_surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from(format!("origin-{id}")),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: builder_model(),
                persona: thala_domain::persona::Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        },
        thala_domain::persona::Persona::Reviewer,
    )
    .expect("reviewer-origin gate evidence is valid");
    facts.evidence.push(evidence.clone());
    evidence
}

fn correctness_snapshot(kind: SnapshotKind, revision: u64) -> Snapshot {
    let body = match kind {
        SnapshotKind::GitTargetTip => SnapshotBody::GitTargetTip(TargetTip {
            repo: "snapshot-repo".into(),
            branch: "main".into(),
            commit: format!("target-{revision}").into(),
        }),
        SnapshotKind::PullRequest => SnapshotBody::PullRequest {
            number: 42,
            head: format!("pull-head-{revision}").into(),
            reviews: vec![format!("review-{revision}")],
            comments: vec![],
            state: "open".into(),
        },
        SnapshotKind::SkillList => SnapshotBody::SkillList(SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "fixture-skill".into(),
                description: "fixture skill snapshot".into(),
                digest: Digest::of(&format!("skill-content-{revision}")),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: Seq(revision),
            source: None,
        }),
        _ => unreachable!("only correctness snapshots are used here"),
    };
    Snapshot::new(kind, Seq(revision), body).expect("snapshot body matches its kind")
}

#[test]
fn s12_2_row_01_budget_increase() {
    let mut facts = facts();
    remove_criterion_evidence(&mut facts, "AC-2");
    add_claim_budget(&mut facts, "row-01-budget");
    let running_job = launch_job(&mut facts, 0);
    let before_plan = facts.plan.clone();
    let before_candidates = facts.candidates.clone();
    let before_authority =
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization);
    let before_evidence = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    assert!(before_evidence
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    let newly_allowed = AgentModel {
        harness: "agy".into(),
        model: "extra".into(),
    };
    latest.allowed_agent_models = vec![newly_allowed.clone(), reviewer_model(), builder_model()];
    set_latest_authorization(&mut facts, latest);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert_eq!(facts.plan, before_plan);
    assert_eq!(facts.candidates, before_candidates);
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization),
        before_authority
    );
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        before_evidence
    );
    assert!(step.trace.authorized.iter().any(|producer| matches!(
        producer,
        AuthorizedProducer::Stage { stage, agent_model, .. }
            if stage == &StageId::from("review") && agent_model == &newly_allowed
    )));
    assert!(step.trace.removed.is_empty());
    assert!(step.trace.reconciled.running_current.contains(&running_job));
}

#[test]
fn s12_2_row_02_authorization_tighten() {
    let mut facts = facts();
    remove_criterion_evidence(&mut facts, "AC-2");
    add_claim_budget(&mut facts, "row-02-budget");
    let running_job = launch_job(&mut facts, 0);
    let before_plan = facts.plan.clone();
    let before_candidates = facts.candidates.clone();
    let before_evidence = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    assert!(before_evidence
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    latest.allowed_agent_models = vec![builder_model()];
    set_latest_authorization(&mut facts, latest);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert_eq!(facts.plan, before_plan);
    assert_eq!(facts.candidates, before_candidates);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        before_evidence
    );
    assert!(step.trace.removed.iter().any(|(producer, reason)| matches!(
        (producer, reason),
        (
            Producer::Stage { stage, .. },
            BlockedReason::NoEligibleAgentModel
        ) if stage == &StageId::from("review")
    )));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("review")
    )));
    assert!(!facts.authorization.cancel_running_on_tighten);
    assert!(step.trace.reconciled.running_current.contains(&running_job));
}

#[test]
fn s12_2_row_03_spec_changed() {
    let mut before_change = facts();
    add_claim_budget(&mut before_change, "row-03-planner-budget");
    let historical_candidate = before_change.candidates[0].clone();
    let plan_before = before_change.plan.clone();
    let affected_job = launch_job(&mut before_change, 0);
    let mut revised_spec = before_change.spec.clone();
    revised_spec.version += 1;
    revised_spec.scope.push_str(" revised");
    let facts = insert_spec_revision_and_reload(&before_change, &revised_spec)
        .expect("persist revised spec and reload facts");
    assert_eq!(
        facts.spec, before_change.spec,
        "the store reload preserves the claim-pinned spec body"
    );
    assert_eq!(facts.latest_spec, Some(revised_spec.clone()));
    assert_eq!(facts.spec_latest_version, revised_spec.version);
    assert!(before_change.jobs[0].current);
    assert!(
        !facts.jobs[0].current,
        "the spec revision write invalidates its running input job"
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::SpecStale));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage { stage, input: thala_domain::plan::StageInput::Spec, .. }
            if stage == &StageId::from(StageId::PLANNING)
    )));
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from(StageId::PLANNING)
        )),
        "planner actions: {:#?}",
        step.actions()
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .any(|result| {
                *result
                    == Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(
                        Surface::Spec,
                    ))
            })
    );
    assert!(!step
        .trace
        .reconciled
        .running_current
        .contains(&affected_job));
    assert_eq!(facts.candidates, [historical_candidate]);
    assert_eq!(facts.plan, plan_before);
}

#[test]
fn s12_2_row_04_plan_revision_same_pins() {
    let mut facts = facts();
    let running_job = launch_job(&mut facts, 0);
    let candidates_before = facts.candidates.clone();
    let pins_before = facts.plan.as_ref().unwrap().gate_pins.clone();
    let authority = thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization);
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    assert!(evidence_before
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let plan = facts.plan.as_mut().unwrap();
    plan.revision += 1;
    plan.tasks.push(PlanTask {
        text: "task checkbox changed".into(),
        done: true,
    });
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert_eq!(
        thala_domain::claim::Claim::authority_digest(&facts.spec, &facts.authorization),
        authority
    );
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(facts.plan.as_ref().unwrap().gate_pins, pins_before);
    assert!(step.trace.reconciled.running_current.contains(&running_job));
}

#[test]
fn s12_2_row_05_new_gate_available() {
    let mut facts = facts();
    let running_job = launch_job(&mut facts, 0);
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    assert!(evidence_before
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let mut newer = facts.gates[0].clone();
    newer.revision = thala_domain::ids::GateRevision(2);
    facts.gates.push(newer);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert!(step.trace.reconciled.running_current.contains(&running_job));
}

#[test]
fn s12_2_row_06_gate_pin_changed() {
    let mut before_change = facts();
    let unit_stage = before_change
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| {
            stage.outputs.contains(&StageOutput::Evidence {
                gate: thala_domain::ids::GateId::from("unit"),
            })
        })
        .unwrap()
        .clone();
    before_change.jobs[0].stage = unit_stage.id.clone();
    before_change.jobs[0].persona = thala_domain::persona::Persona::Reviewer;
    before_change.jobs[0].agent_model = reviewer_model();
    before_change.jobs[0].stage_contract_digest = unit_stage.contract_digest();
    before_change.jobs[0].input.candidate_input = Some(before_change.candidates[0].id.clone());
    before_change.jobs[0].input.ship_candidate_input = None;
    let affected_job = launch_job(&mut before_change, 0);
    let mut revised_plan = before_change.plan.clone().unwrap();
    revised_plan.revision += 1;
    revised_plan
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate.as_ref() == "unit")
        .unwrap()
        .revision = thala_domain::ids::GateRevision(2);
    let candidates_before = before_change.candidates.clone();
    let facts = adopt_plan_revision_and_reload(&before_change, &revised_plan)
        .expect("adopt revised plan and reload facts");
    assert!(before_change.jobs[0].current);
    assert!(
        !facts.jobs[0].current,
        "adopting a changed gate pin invalidates its running gate job"
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .any(|result| {
                matches!(
                    result,
                    Applicability::NotApplicable(NotApplicableReason::GateNotPinned(_))
                )
            })
    );
    assert!(!step
        .trace
        .reconciled
        .running_current
        .contains(&affected_job));
    assert_eq!(facts.candidates, candidates_before);
}

#[test]
fn s12_2_row_07_work_diff_changed() {
    let mut facts = facts();
    let plan_before = facts.plan.clone();
    let old = facts.candidates[0].clone();
    let affected_job = launch_job(&mut facts, 0);
    facts.jobs[0].input.candidate_input = Some(old.id.clone());
    let base = match &old.identity {
        CandidateIdentity::Git { base, .. } => base.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let candidate = add_candidate(
        &mut facts,
        CandidateIdentity::Git {
            tree: TreeId::from("tree-work-diff-v2"),
            base,
            work_diff: WorkDiffId::from("work-diff-v2"),
        },
        old.accepted.as_ref().unwrap().seq.0 + 1,
        CandidateOrigin::JobOutput(old.accepted.as_ref().unwrap().by_job.clone().unwrap()),
    );
    assert_ne!(candidate.id, old.id);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(candidate_evidence_applicability(&facts, &candidate)
        .iter()
        .all(|result| {
            matches!(
                result,
                Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
            )
        }));
    assert!(!step
        .trace
        .reconciled
        .running_current
        .contains(&affected_job));
    assert_eq!(facts.plan, plan_before);
}

#[test]
fn s12_2_row_08_base_resync() {
    let mut facts = facts();
    let old_job = launch_job(&mut facts, 0);
    facts.jobs[0].input.candidate_input = Some(facts.candidates[0].id.clone());
    let plan_before = facts.plan.clone();
    let old = facts.candidates[0].clone();
    let (tree, work_diff) = match &old.identity {
        CandidateIdentity::Git {
            tree, work_diff, ..
        } => (tree.clone(), work_diff.clone()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let new_base = CommitId::from("base-resync");
    let resync = add_candidate(
        &mut facts,
        CandidateIdentity::Git {
            tree,
            base: new_base.clone(),
            work_diff: work_diff.clone(),
        },
        old.accepted.as_ref().unwrap().seq.0 + 1,
        CandidateOrigin::Resync {
            from: old.id.clone(),
            new_base,
        },
    );
    facts.candidates.last_mut().unwrap().lineage.parent = Some(old.id.clone());
    let old_surfaces = old.surfaces(facts.spec.content_digest()).surfaces;
    let mut old_integration_surfaces = old_surfaces.clone();
    old_integration_surfaces.insert(
        Surface::IntegrationTree,
        Digest::of("integration-before-resync"),
    );
    let integration_evidence = add_integration_gate_evidence(
        &mut facts,
        EvidenceSubject::Candidate(resync.id.clone()),
        old_integration_surfaces,
        "row-08-integration-before-resync",
    );
    let review = facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    review.required_surfaces.clear();
    for surface in [Surface::WorkDiff, Surface::Spec] {
        review
            .required_surfaces
            .insert(surface, old_surfaces[&surface]);
    }
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(
        matches!(
            step.trace
                .criteria
                .iter()
                .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
                .map(|criterion| &criterion.verdict),
            Some(CriterionVerdict::Satisfied { .. })
        ),
        "expected Resync review evidence reuse, got {:?}",
        step.trace.criteria
    );
    let approval = FinalApproval {
        work_diff,
        spec_version: facts.spec.version,
        source_candidate: old.id,
        ship_candidate_id: None,
    };
    assert!(matches!(
        approval_applicability(
            &approval,
            &resync,
            &facts.candidates,
            facts.spec.version,
            Ok(())
        ),
        ApprovalApplicability::ReusableByLineage { .. }
    ));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(
        evidence_applicability(
            &integration_evidence,
            &EvidenceSubject::Candidate(resync.id.clone()),
            &resync.surfaces(facts.spec.content_digest()),
            &facts
                .plan
                .as_ref()
                .unwrap()
                .gate_pins
                .iter()
                .map(|pin| pin.identity())
                .collect::<Vec<_>>(),
        ),
        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
    );
    assert!(!step.trace.reconciled.running_current.contains(&old_job));
}

#[test]
fn s12_2_row_09_target_advanced() {
    let mut facts = facts();
    let repo = facts.claim.repo.clone();
    let branch = facts.claim.target_branch.clone();
    let old = facts.candidates[0].clone();
    let (tree, _) = match &old.identity {
        CandidateIdentity::Git { tree, .. } => (tree.clone(), ()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let mut git = SimGit::new();
    let base = git.create_branch(&repo, &branch, "matrix-base");
    let source = git.commit(std::slice::from_ref(&base), tree.clone());
    let work_diff = git.patch_id(&source).unwrap();
    let replacement = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree,
            base: base.clone(),
            work_diff,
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
            for (surface, digest) in &old_surfaces {
                if evidence.required_surfaces.get(surface) == Some(digest) {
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
        .unwrap(),
    );
    let old_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        replacement.id.clone(),
        TargetTip {
            repo: repo.clone(),
            branch: branch.clone(),
            commit: base.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("result-before-target-advance"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    facts.ship_candidates.push(old_ship.clone());
    let old_ship_surfaces = old_ship.surfaces(&replacement, facts.spec.content_digest());
    let integration_evidence = add_integration_gate_evidence(
        &mut facts,
        EvidenceSubject::ShipCandidate(old_ship.id.clone()),
        old_ship_surfaces.surfaces,
        "row-09-integration-old-target",
    );
    let mut old_ship_job = facts.jobs[0].clone();
    old_ship_job.r#ref = JobRef {
        job: JobId::from("job-old-ship-candidate"),
        attempt: 1,
    };
    old_ship_job.reservation = ReservationId::from("reservation-old-ship-candidate");
    old_ship_job.input.candidate_input = Some(replacement.id.clone());
    old_ship_job.input.ship_candidate_input = Some(old_ship.id.clone());
    let old_ship_job_index = facts.jobs.len();
    facts.jobs.push(old_ship_job);
    let old_ship_job_ref = launch_job(&mut facts, old_ship_job_index);
    let before_move = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(before_move) = before_move else {
        unreachable!()
    };
    assert_eq!(
        before_move.trace.reconciled.active_ship,
        Some(old_ship.clone())
    );
    assert!(before_move
        .trace
        .reconciled
        .running_current
        .contains(&old_ship_job_ref));
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &replacement);
    assert!(evidence_before
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let old_job_input = facts.jobs[old_ship_job_index].input.clone();

    let advanced = git.advance(&repo, &branch, "main-advanced");
    facts.merge_queue.current_tip = advanced.clone();
    facts.observed_seq = Seq(facts.observed_seq.0 + 1);
    let snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        facts.observed_seq,
        SnapshotBody::GitTargetTip(TargetTip {
            repo: repo.clone(),
            branch: branch.clone(),
            commit: advanced.clone(),
        }),
    )
    .unwrap();
    facts.snapshots.insert(SnapshotKind::GitTargetTip, snapshot);
    let new_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        replacement.id.clone(),
        TargetTip {
            repo,
            branch,
            commit: advanced.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("result-after-target-advance"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    assert_ne!(old_ship.id, new_ship.id);
    // §13.4 WP13 adjudicates exact subject matching before checking surfaces.
    assert_eq!(
        evidence_applicability(
            &integration_evidence,
            &EvidenceSubject::ShipCandidate(new_ship.id.clone()),
            &new_ship.surfaces(&replacement, facts.spec.content_digest()),
            &facts
                .plan
                .as_ref()
                .unwrap()
                .gate_pins
                .iter()
                .map(|pin| pin.identity())
                .collect::<Vec<_>>(),
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
            if target.commit == advanced
    )));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &replacement),
        evidence_before
    );
    assert!(candidate_evidence_applicability(&facts, &replacement)
        .iter()
        .all(|result| *result == Applicability::Applicable));
    assert_eq!(step.trace.reconciled.active_ship, None);
    assert!(!step
        .trace
        .reconciled
        .running_current
        .contains(&old_ship_job_ref));
    assert_eq!(
        facts.jobs[old_ship_job_index].input, old_job_input,
        "old job remains bound to its original ship candidate"
    );
    assert_ne!(
        facts.jobs[old_ship_job_index].input.ship_candidate_input,
        Some(new_ship.id)
    );
}

#[test]
fn s12_2_row_10_memory_bundle_changed() {
    let mut facts = facts();
    let running_job = launch_job(&mut facts, 0);
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let old_manifest = facts.jobs[0].input.clone();
    let mut new_manifest = old_manifest.clone();
    new_manifest.memory_bundle = Some(Digest::of("new-memory-bundle"));
    assert_eq!(old_manifest.memory_bundle, None);
    assert_ne!(new_manifest.digest(), old_manifest.digest());
    let mut new_job = facts.jobs[0].clone();
    new_job.r#ref = JobRef {
        job: JobId::from("job-new-memory-bundle"),
        attempt: 1,
    };
    new_job.reservation = ReservationId::from("reservation-new-memory-bundle");
    new_job.state = JobState::Ready;
    new_job.last_runtime_envelope = None;
    new_job.current = false;
    new_job.input = new_manifest;
    facts.jobs.push(new_job);
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert_eq!(facts.jobs[0].input, old_manifest);
    assert_ne!(facts.jobs[1].input.digest(), facts.jobs[0].input.digest());
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(step.trace.reconciled.running_current.contains(&running_job));
}

#[test]
fn s12_2_row_11_reviewer_model_changed() {
    let mut facts = facts();
    let running_job = launch_job(&mut facts, 0);
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    assert!(before
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let review_evidence = facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence.accepted
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && matches!(evidence.subject, EvidenceSubject::Candidate(_))
        })
        .expect("fixture has accepted candidate review evidence");
    let previous_persona = review_evidence.provenance.persona;
    let previous_model = review_evidence.provenance.agent_model.clone();
    review_evidence.provenance.persona = thala_domain::persona::Persona::Planner;
    review_evidence.provenance.agent_model = AgentModel {
        harness: "claude".into(),
        model: "reviewer-provenance-v2".into(),
    };
    assert_ne!(review_evidence.provenance.persona, previous_persona);
    assert_ne!(review_evidence.provenance.agent_model, previous_model);
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    latest.allowed_agent_models = vec![
        builder_model(),
        AgentModel {
            harness: "claude".into(),
            model: "sonnet-v2".into(),
        },
    ];
    let new_model = latest.allowed_agent_models[1].clone();
    set_latest_authorization(&mut facts, latest);
    let new_model_job = facts.jobs[0].clone();
    assert_eq!(new_model_job.agent_model, builder_model());
    assert_ne!(new_model_job.agent_model, new_model);
    assert!(facts
        .latest_authorization
        .as_ref()
        .unwrap()
        .allowed_agent_models
        .contains(&new_model));
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        before
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert!(step.trace.reconciled.running_current.contains(&running_job));

    let mut launch_facts = facts.clone();
    launch_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    launch_facts.budgets.push(
        Budget::new(
            BudgetId::from("reviewer-model-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(launch_facts.claim.id.clone()),
            Units(10),
        )
        .expect("claim budget scope matches owner"),
    );
    let Derivation::Continue(launch) = assert_both_paths(&launch_facts, &DeterministicFallback)
    else {
        unreachable!()
    };
    assert!(launch.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("review") && job.agent_model == new_model
    )));
}

#[test]
fn s12_2_row_12_skill_list_changed() {
    let mut facts = facts();
    remove_criterion_evidence(&mut facts, "AC-2");
    add_claim_budget(&mut facts, "row-12-review-budget");
    let running_job = launch_job(&mut facts, 0);
    let old_snapshot = facts.snapshots[&SnapshotKind::SkillList].clone();
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    assert!(evidence_before
        .iter()
        .all(|result| *result == Applicability::Applicable));
    let old_digest = facts.plan.as_ref().unwrap().skill_list_digest;
    let old_job_input = facts.jobs[0].input.clone();
    let old_list = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => unreachable!(),
    };
    let new_list = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "new-skill".into(),
            description: "fixture skill".into(),
            digest: Digest::of("new-skill-content"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(facts.observed_seq.0 + 1),
        source: None,
    };
    let new_digest = new_list.list_digest();
    let snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        new_list.scanned_seq,
        SnapshotBody::SkillList(new_list),
    )
    .unwrap();
    facts.snapshots.insert(SnapshotKind::SkillList, snapshot);
    assert_eq!(facts.plan.as_ref().unwrap().skill_list_digest, old_digest);
    assert_eq!(facts.jobs[0].input, old_job_input);
    assert_ne!(old_list.list_digest(), new_digest);

    let derivation =
        assert_both_paths_with_snapshot_history(&facts, &[old_snapshot], &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.input.skill_list_digest == new_digest
        )),
        "newly derived job binds the changed skill-list snapshot; actions: {:#?}",
        step.actions()
    );
    assert_eq!(facts.jobs[0].input, old_job_input);
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );
    assert!(step.trace.reconciled.running_current.contains(&running_job));
}

#[test]
fn s12_2_row13_generation_identity_on_restart() {
    let mut facts = facts();
    remove_criterion_evidence(&mut facts, "AC-2");
    let plan_before = facts.plan.clone();
    let candidates_before = facts.candidates.clone();
    let evidence_before = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let candidate_id = facts.candidates[0].id.clone();
    let running_job = launch_job(&mut facts, 0);
    let job = &mut facts.jobs[0];
    job.stage = review_stage.id.clone();
    job.persona = thala_domain::persona::Persona::Reviewer;
    job.agent_model = reviewer_model();
    job.stage_contract_digest = review_stage.contract_digest();
    job.input.candidate_input = Some(candidate_id);
    job.input.ship_candidate_input = None;
    job.generation = 5;
    apply_runtime_event(&mut facts, &running_job, RuntimeEvent::CoreRestart);
    assert_eq!(facts.jobs[0].generation, 5);
    assert_eq!(generation_after(5, &RuntimeEvent::DaemonRestart), 5);
    assert_eq!(generation_after(5, &RuntimeEvent::ConfirmedAbsent), 6);
    assert!(facts.jobs[0].current);
    assert!(matches!(facts.jobs[0].state, JobState::Launched(_)));
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let Derivation::Continue(step) = derivation else {
        unreachable!()
    };
    assert!(step.trace.reconciled.running_current.contains(&running_job));
    assert!(step
        .actions()
        .contains(&NextAction::Waiting(WaitingCondition::RunningJob(
            running_job.clone()
        ))));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(ready) if ready.stage == review_stage.id
    )));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(facts.candidates, candidates_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
}

#[test]
fn s12_4_freshness_class_correctness_requires_recheck() {
    for kind in [
        SnapshotKind::GitTargetTip,
        SnapshotKind::PullRequest,
        SnapshotKind::SkillList,
    ] {
        assert_eq!(kind.freshness_class(), FreshnessClass::Correctness);
        let pinned_snapshot = correctness_snapshot(kind, 1);
        let changed_snapshot = correctness_snapshot(kind, 2);
        assert_ne!(pinned_snapshot.body, changed_snapshot.body);
        let changed = thala_domain::job::LaunchRecheck {
            job_current: true,
            authorization_applies: true,
            agent_model_eligible: true,
            reservation_valid: true,
            pinned_snapshots_present: pinned_snapshot.id == changed_snapshot.id,
        };
        assert!(
            changed.may_launch().is_err(),
            "{kind:?} change blocks launch"
        );
    }
    let pinned = correctness_snapshot(SnapshotKind::GitTargetTip, 1);
    let unchanged = thala_domain::job::LaunchRecheck {
        job_current: true,
        authorization_applies: true,
        agent_model_eligible: true,
        reservation_valid: true,
        pinned_snapshots_present: pinned.id == pinned.clone().id,
    };
    assert!(unchanged.may_launch().is_ok());
    assert_eq!(
        SnapshotKind::Quota.freshness_class(),
        FreshnessClass::ResourceRace
    );
    // LaunchRecheck represents snapshot pins with one bool, so it cannot distinguish
    // ResourceRace quota snapshots from Correctness snapshots. Quota changes are checked
    // by re-deriving the resource decision from updated facts in the cases below.

    let (mut weekly, first, second, _) = resource_race_facts();
    weekly.resources.subscriptions[0].weekly_remaining_pct = Some(12);
    let quota_12 = Snapshot::new(
        SnapshotKind::Quota,
        Seq(weekly.observed_seq.0),
        SnapshotBody::Quota(weekly.resources.subscriptions[0].clone()),
    )
    .unwrap();
    assert_initial_subscription_choice(&weekly, &first);
    weekly.resources.subscriptions[0].weekly_remaining_pct = Some(8);
    let quota_8 = Snapshot::new(
        SnapshotKind::Quota,
        Seq(weekly.observed_seq.0 + 1),
        SnapshotBody::Quota(weekly.resources.subscriptions[0].clone()),
    )
    .unwrap();
    assert_ne!(quota_12.id, quota_8.id);
    assert!(thala_domain::job::LaunchRecheck {
        job_current: true,
        authorization_applies: true,
        agent_model_eligible: true,
        reservation_valid: true,
        pinned_snapshots_present: true,
    }
    .may_launch()
    .is_ok());
    let after_weekly = next_step_both_paths(&weekly);
    assert!(after_weekly
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));
    assert!(!after_weekly.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(thala_domain::next_step::WaitingCondition::WeeklyReset { .. })
    )));

    let (mut five_hour, first, second, _) = resource_race_facts();
    assert_initial_subscription_choice(&five_hour, &first);
    five_hour.resources.subscriptions[0].five_hour_exhausted = true;
    let after_five_hour = next_step_both_paths(&five_hour);
    assert!(after_five_hour
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));

    let (mut rate_limited, first, second, _) = resource_race_facts();
    assert_initial_subscription_choice(&rate_limited, &first);
    rate_limited.resources.subscriptions[0].rate_limited_retry_after_secs = Some(30);
    let after_rate_limit = next_step_both_paths(&rate_limited);
    assert!(after_rate_limit.actions().iter().any(|action| matches!(
        action,
        NextAction::Waiting(thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
            subscription,
            retry_after_secs: Some(30),
        }) if subscription == "subscription-s1"
    )));
    assert!(!after_rate_limit
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == second)));

    let (mut exhausted, first, _, api) = resource_race_facts();
    assert_initial_subscription_choice(&exhausted, &first);
    exhausted
        .authorization
        .allowed_agent_models
        .push(api.clone());
    exhausted.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    exhausted.resources.subscriptions[0].weekly_remaining_pct = Some(5);
    exhausted.resources.subscriptions[1].weekly_remaining_pct = Some(5);
    exhausted.resources.api_budget_remaining = Units(2);
    let after_exhaustion = next_step_both_paths(&exhausted);
    assert!(after_exhaustion
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::ReadyJob(job) if job.agent_model == api)));

    exhausted.authorization.api_fallback = ApiFallback::Forbidden;
    let after_forbidden = next_step_both_paths(&exhausted);
    assert!(after_forbidden.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::NoEligibleAgentModel
        }
    )));
}

fn resource_race_facts() -> (ClaimFacts, AgentModel, AgentModel, AgentModel) {
    let first = AgentModel {
        harness: "claude".into(),
        model: "sonnet-resource".into(),
    };
    let second = AgentModel {
        harness: "agy".into(),
        model: "reviewer-resource".into(),
    };
    let api = AgentModel {
        harness: "pi".into(),
        model: "api-resource".into(),
    };
    let mut facts = ClaimFactsBuilder::scenario_a();
    facts.resources.provider_of_model.insert(
        api.clone(),
        thala_domain::measurement::ProviderClassKind::Classified(
            thala_domain::trial::ProviderKind::Anthropic,
        ),
    );
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    facts.budgets.push(
        Budget::new(
            BudgetId::from("resource-race-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(10),
        )
        .expect("claim budget scope matches owner"),
    );
    facts.authorization.allowed_agent_models = vec![first.clone(), second.clone()];
    facts.resources.subscriptions = vec![
        subscription("subscription-s1", first.clone()),
        subscription("subscription-s2", second.clone()),
    ];
    (facts, first, second, api)
}

fn subscription(subscription: &str, agent_model: AgentModel) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: subscription.into(),
        agent_model,
        weekly_remaining_pct: Some(50),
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

fn assert_initial_subscription_choice(facts: &ClaimFacts, expected: &AgentModel) {
    let step = next_step_both_paths(facts);
    assert!(
        step.actions().iter().any(
            |action| matches!(action, NextAction::ReadyJob(job) if &job.agent_model == expected)
        ),
        "expected {expected:?} in initial actions {:?}",
        step.actions()
    );
}

fn next_step_both_paths(facts: &ClaimFacts) -> thala_domain::next_step::NextStep {
    match assert_both_paths(facts, &DeterministicFallback) {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("resource fixture unexpectedly closed: {closure:?}"),
    }
}

proptest! {
    #[test]
    fn s12_6_ledger_no_overspend_no_double_settle(
        reserve_and_settle in prop::collection::vec((1u64..=150, 1u64..=150), 1..=8)
    ) {
        let mut facts = facts();
        let budget = Budget::new(
            BudgetId::from("ledger-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        ).unwrap();
        let job = facts.jobs[0].r#ref.clone();
        let mut history = Vec::<LedgerEntry>::new();
        let mut seq = 1u64;

        for (index, (reserve_amount, settlement_amount)) in
            reserve_and_settle.into_iter().enumerate()
        {
            let reservation = ReservationId::from(format!("reservation-{index}"));
            let estimate = LedgerEntry {
                id: LedgerEntryId::from(format!("entry-{seq}")),
                budget: budget.id.clone(),
                reservation: reservation.clone(),
                kind: LedgerKind::Estimate,
                amount: Units(reserve_amount),
                job: None,
                settlement_key: None,
                seq: Seq(seq),
            };
            prop_assert_eq!(ledger_apply(&budget, &history, &estimate), Ok(()));
            history.push(estimate);
            let current = balance(&budget, &history);
            prop_assert!(current.reserved.0 + current.settled.0 <= budget.limit.0);
            seq += 1;

            let reserve = LedgerEntry {
                id: LedgerEntryId::from(format!("entry-{seq}")),
                budget: budget.id.clone(),
                reservation: reservation.clone(),
                kind: LedgerKind::Reserve,
                amount: Units(reserve_amount),
                job: None,
                settlement_key: None,
                seq: Seq(seq),
            };
            match ledger_apply(&budget, &history, &reserve) {
                Ok(()) => history.push(reserve),
                Err(error) => {
                    prop_assert_eq!(error, thala_domain::budget::LedgerError::Overspend);
                    seq += 1;
                    continue;
                }
            }
            let current = balance(&budget, &history);
            prop_assert!(current.reserved.0 + current.settled.0 <= budget.limit.0);
            seq += 1;

            let bind = LedgerEntry {
                id: LedgerEntryId::from(format!("entry-{seq}")),
                budget: budget.id.clone(),
                reservation: reservation.clone(),
                kind: LedgerKind::Bind,
                amount: Units(reserve_amount),
                job: Some(job.clone()),
                settlement_key: None,
                seq: Seq(seq),
            };
            prop_assert_eq!(ledger_apply(&budget, &history, &bind), Ok(()));
            history.push(bind);
            let current = balance(&budget, &history);
            prop_assert!(current.reserved.0 + current.settled.0 <= budget.limit.0);
            seq += 1;

            let settlement_key = SettlementKey::new(format!("settlement-{index}"));
            let settle = LedgerEntry {
                id: LedgerEntryId::from(format!("entry-{seq}")),
                budget: budget.id.clone(),
                reservation,
                kind: LedgerKind::Settle,
                amount: Units(settlement_amount.min(reserve_amount)),
                job: Some(job.clone()),
                settlement_key: Some(settlement_key.clone()),
                seq: Seq(seq),
            };
            prop_assert_eq!(ledger_apply(&budget, &history, &settle), Ok(()));
            history.push(settle.clone());
            let current = balance(&budget, &history);
            prop_assert!(current.reserved.0 + current.settled.0 <= budget.limit.0);
            seq += 1;

            let duplicate = LedgerEntry {
                id: LedgerEntryId::from(format!("duplicate-settlement-{index}")),
                seq: Seq(seq),
                ..settle
            };
            prop_assert_eq!(
                ledger_apply(&budget, &history, &duplicate),
                Err(thala_domain::budget::LedgerError::DuplicateSettlement)
            );
            let current = balance(&budget, &history);
            prop_assert!(current.reserved.0 + current.settled.0 <= budget.limit.0);
            seq += 1;
        }

        facts.budgets.push(budget.clone());
        facts.ledger.extend(history.clone());
        let current = balance(&budget, &history);
        prop_assert!(current.reserved.0 + current.settled.0 <= budget.limit.0);
        prop_assert!(matches!(
            assert_both_paths(&facts, &DeterministicFallback),
            Derivation::Continue(_)
        ));
    }
}

#[test]
fn s12_2_row_14_archive_changes_tree_reruns_by_surface() {
    use thala_domain::next_step::CriterionVerdict;

    let mut fixture = fixture();
    let mut facts = fixture.facts;
    add_claim_budget(&mut facts, "row-14-archive-budget");
    let source = facts.candidates[0].clone();
    let source_surfaces = source.surfaces(facts.spec.content_digest()).surfaces;
    let unit_evidence_id = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap()
        .id
        .clone();
    let old_plan = facts.plan.clone();
    let running = launch_job(&mut facts, 0);
    facts.jobs[0].input.candidate_input = Some(source.id.clone());
    for evidence in &mut facts.evidence {
        if evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
        {
            evidence.required_surfaces =
                BTreeMap::from([(Surface::Spec, source_surfaces[&Surface::Spec])]);
        }
    }
    let child = add_archive_child(
        &mut facts,
        CandidateOrigin::Archive {
            from: source.id.clone(),
        },
        &mut fixture.git,
    );

    assert!(add_admissible_unit_result(&mut facts, &source, "AC-1"));
    let derivation = assert_both_paths_with_git(&facts, &fixture.git, &DeterministicFallback);
    let step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("archive fixture unexpectedly closed: {closure:?}"),
    };
    assert_eq!(step.trace.reconciled.current_source, Some(child.id.clone()));
    assert_eq!(facts.plan, old_plan, "Archive does not change the plan");
    assert!(!step.trace.reconciled.running_current.contains(&running));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { .. })
    ));
    // wp7-dev-05: this candidate-level gate evidence declares WorkDiff, so its invalidation is
    // determined by that surface. ShipCandidate gate evidence uses its own declared surfaces.
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::NonApplicableEvidence {
            evidence,
            reason: NotApplicableReason::SurfaceChanged(Surface::WorkDiff),
        } if evidence == &unit_evidence_id
    )));
}

#[test]
fn s9_5_archive_ship_gate_evidence_follows_surfaces() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("s9-archive-gate-source", "T0")
        .build();
    let mut git = SimGit::new();
    let tip = git.create_branch(
        &facts.claim.repo,
        &facts.claim.target_branch,
        "s9-archive-gate-target",
    );
    facts.merge_queue.current_tip = tip.clone();
    facts.merge_queue.position = None;
    facts.merge_queue.is_head = false;
    facts.merge_queue.ahead.clear();
    for source in facts.gate_sources.values_mut() {
        *source = tip.clone();
    }
    let target_seq = facts.snapshots[&SnapshotKind::GitTargetTip].observed_seq;
    let mut target = match facts.snapshots[&SnapshotKind::GitTargetTip].body.clone() {
        SnapshotBody::GitTargetTip(target) => target,
        _ => panic!("target-tip snapshot has the matching body"),
    };
    target.commit = tip;
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("new target-tip snapshot is valid"),
    );
    add_claim_budget(&mut facts, "s9-archive-gate-budget");
    let source = facts.candidates[0].clone();
    let spec_digest = facts.spec.content_digest();
    let old_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("s9-archive-before-tree"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    facts.ship_candidates.push(old_ship.clone());

    let mut old_ship_gate_evidence: Vec<_> = [("conventions", "AC-4"), ("preflight-ci", "AC-5")]
        .into_iter()
        .map(|(gate_id, criterion)| {
            let gate = facts
                .gates
                .iter()
                .find(|gate| gate.id == GateId::from(gate_id))
                .unwrap();
            let evidence = Evidence::new(
                Evidence {
                    id: EvidenceId::from(format!("s9-archive-{gate_id}")),
                    claim: facts.claim.id.clone(),
                    subject: EvidenceSubject::ShipCandidate(old_ship.id.clone()),
                    producer: EvidenceProducer::Gate {
                        identity: gate.identity(),
                    },
                    criteria: BTreeSet::from([AcceptanceCriterionId::from(criterion)]),
                    // wp7-dev-05: ship gate evidence declares IntegrationTree, Base, and Spec.
                    required_surfaces: {
                        let surfaces = old_ship.surfaces(&source, spec_digest).surfaces;
                        BTreeMap::from([
                            (
                                Surface::IntegrationTree,
                                surfaces[&Surface::IntegrationTree],
                            ),
                            (Surface::Base, surfaces[&Surface::Base]),
                            (Surface::Spec, surfaces[&Surface::Spec]),
                        ])
                    },
                    verdict: EvidenceVerdict::Pass,
                    origin: JobRef {
                        job: JobId::from(format!("s9-archive-{gate_id}-job")),
                        attempt: 1,
                    },
                    provenance: Provenance {
                        agent_model: reviewer_model(),
                        persona: thala_domain::persona::Persona::Reviewer,
                        workflow_kind: facts.workflow.kind,
                        candidate_origin: None,
                    },
                    freshness: None,
                    accepted: true,
                },
                thala_domain::persona::Persona::Reviewer,
            )
            .expect("old ship gate evidence has its declared ship-candidate subject");
            evidence_surfaces_complete(&evidence, gate)
                .expect("ship gate evidence contains every declared surface");
            assert!(!evidence.required_surfaces.contains_key(&Surface::WorkDiff));
            evidence
        })
        .collect();
    facts
        .evidence
        .extend(old_ship_gate_evidence.iter().cloned());

    let lint_gate = thala_domain::gate::Gate {
        id: GateId::from("lint"),
        revision: thala_domain::ids::GateRevision(1),
        how_to_execute: "run lint gate".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::Spec]),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    };
    facts
        .gate_sources
        .insert(lint_gate.identity(), facts.merge_queue.current_tip.clone());
    facts.gates.push(lint_gate.clone());
    let lint_criterion = AcceptanceCriterionId::from("AC-lint-archive");
    facts
        .spec
        .acceptance_criteria
        .push(thala_domain::spec::AcceptanceCriterion {
            id: lint_criterion.clone(),
            statement: "Spec-only lint gate passes".into(),
            verification: thala_domain::spec::VerificationKind::MachineGate {
                gate: lint_gate.id.clone(),
            },
            gherkin: Vec::new(),
        });
    let spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if evidence.required_surfaces.contains_key(&Surface::Spec) {
            evidence
                .required_surfaces
                .insert(Surface::Spec, spec_digest);
        }
    }
    for evidence in &mut old_ship_gate_evidence {
        if evidence.required_surfaces.contains_key(&Surface::Spec) {
            evidence
                .required_surfaces
                .insert(Surface::Spec, spec_digest);
        }
    }
    let plan = facts.plan.as_mut().unwrap();
    plan.gate_pins.push(GatePin {
        gate: lint_gate.id.clone(),
        revision: lint_gate.revision,
    });
    plan.stages.push(Stage {
        id: StageId::from("lint-gate"),
        persona: thala_domain::persona::Persona::Reviewer,
        inputs: vec![StageInput::CurrentCandidate],
        outputs: vec![StageOutput::Evidence {
            gate: lint_gate.id.clone(),
        }],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.acceptance_mapping.insert(
        lint_criterion.clone(),
        AcceptanceProducer::Stage(StageId::from("lint-gate")),
    );
    plan.gate_pins
        .sort_by(|left, right| (&left.gate, left.revision).cmp(&(&right.gate, right.revision)));
    facts
        .plan
        .as_mut()
        .unwrap()
        .gate_pins
        .sort_by(|left, right| (&left.gate, left.revision).cmp(&(&right.gate, right.revision)));
    let lint_evidence = Evidence::new(
        Evidence {
            id: EvidenceId::from("s9-archive-lint"),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(source.id.clone()),
            producer: EvidenceProducer::Gate {
                identity: lint_gate.identity(),
            },
            criteria: BTreeSet::from([lint_criterion.clone()]),
            required_surfaces: BTreeMap::from([(
                Surface::Spec,
                source.surfaces(spec_digest).surfaces[&Surface::Spec],
            )]),
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from("s9-archive-lint-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: thala_domain::persona::Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        },
        thala_domain::persona::Persona::Reviewer,
    )
    .expect("Spec-only lint evidence is valid");
    facts.evidence.push(lint_evidence.clone());

    let baseline = assert_both_paths(&facts, &DeterministicFallback);
    assert!(matches!(baseline, Derivation::Continue(_)));
    let baseline_step = common::continue_step(&baseline);
    assert_eq!(
        baseline_step.trace.reconciled.active_ship.as_ref(),
        Some(&old_ship),
        "both derivation paths retain the baseline ship candidate"
    );
    assert!(old_ship_gate_evidence
        .iter()
        .all(|evidence| { !evidence.required_surfaces.contains_key(&Surface::WorkDiff) }));
    assert!(
        baseline_step.trace.criteria.iter().any(|criterion| {
            criterion.id == lint_criterion
                && criterion.verdict
                    == CriterionVerdict::Satisfied {
                        evidence: lint_evidence.id.clone(),
                    }
        }),
        "Spec-only lint evidence must satisfy its mapped criterion before Archive"
    );
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();

    for evidence in &old_ship_gate_evidence {
        assert_eq!(
            evidence_applicability(
                evidence,
                &EvidenceSubject::ShipCandidate(old_ship.id.clone()),
                &old_ship.surfaces(&source, spec_digest),
                &pins,
            ),
            Applicability::Applicable,
            "the old ship gate has a valid, green baseline"
        );
    }
    let baseline_criteria = facts
        .spec
        .acceptance_criteria
        .iter()
        .map(
            |criterion| thala_domain::next_step::AcceptanceCriterionEvaluation {
                id: criterion.id.clone(),
                verdict: CriterionVerdict::Satisfied {
                    evidence: EvidenceId::from("s9-archive-green-baseline"),
                },
            },
        )
        .collect::<Vec<_>>();
    let baseline_eligibility = thala_domain::ship_candidate::ship_eligibility(
        &facts,
        baseline_step
            .trace
            .reconciled
            .active_ship
            .as_ref()
            .expect("baseline derivation has an active ship candidate"),
        facts.merge_queue.current_tip.clone(),
        &baseline_criteria,
    );
    assert!(!matches!(
        baseline_eligibility,
        thala_domain::ship_candidate::ShipEligibility::NotEligible(ref blockers)
            if blockers.contains(&thala_domain::ship_candidate::ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                || blockers.contains(&thala_domain::ship_candidate::ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
    ));

    let child = add_archive_child(
        &mut facts,
        CandidateOrigin::Archive {
            from: source.id.clone(),
        },
        &mut git,
    );
    let new_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        child.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("s9-archive-after-tree"),
        None,
        Seq(facts.observed_seq.0 + 4),
    );
    facts.ship_candidates.push(new_ship.clone());
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = common::continue_step(&derivation);
    assert_eq!(
        step.trace.reconciled.active_ship.as_ref(),
        Some(&new_ship),
        "both derivation paths select the replacement ship candidate"
    );
    assert!(
        step.trace.criteria.iter().any(|criterion| {
            criterion.id == lint_criterion
                && criterion.verdict
                    == CriterionVerdict::Satisfied {
                        evidence: lint_evidence.id.clone(),
                    }
        }),
        "the ancestor-bound Spec-only lint evidence remains satisfied after Archive"
    );
    assert!(
        !step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage { stage, .. } if stage == &StageId::from("lint-gate")
        )),
        "Archive must not re-dispatch a still-applicable Spec-only lint gate"
    );
    for expected_stage in ["conventions-gate", "preflight-ci-gate"] {
        assert!(
            step.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage { stage, .. } if stage == &StageId::from(expected_stage)
            )),
            "archive must re-dispatch {expected_stage}"
        );
    }
    assert_ne!(old_ship.id, new_ship.id);

    // wp7-dev-05: ship gate evidence follows its declared IntegrationTree, Base, and Spec
    // surfaces. A changed tree forms a new ShipCandidate, so the old subject is mismatched.
    for evidence in &old_ship_gate_evidence {
        assert_eq!(
            evidence_applicability(
                evidence,
                &EvidenceSubject::ShipCandidate(new_ship.id.clone()),
                &new_ship.surfaces(&child, spec_digest),
                &pins,
            ),
            Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
        );
    }
    let after_eligibility = thala_domain::ship_candidate::ship_eligibility(
        &facts,
        step.trace
            .reconciled
            .active_ship
            .as_ref()
            .expect("Archive derivation has the replacement ship candidate"),
        facts.merge_queue.current_tip.clone(),
        &baseline_criteria,
    );
    assert!(matches!(
        after_eligibility,
        thala_domain::ship_candidate::ShipEligibility::NotEligible(blockers)
            if blockers.contains(&thala_domain::ship_candidate::ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                && blockers.contains(&thala_domain::ship_candidate::ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
    ));

    assert_eq!(
        evidence_applicability(
            &lint_evidence,
            &EvidenceSubject::Candidate(source.id.clone()),
            &child.surfaces(spec_digest),
            &pins,
        ),
        Applicability::Applicable,
        "Archive carries ancestor Spec-only lint evidence by lineage without changing its subject"
    );

    let mut revised_spec = facts.spec.clone();
    revised_spec.version += 1;
    revised_spec.scope.push_str(" revised after Archive");
    let spec_updated_facts = insert_spec_revision_and_reload(&facts, &revised_spec)
        .expect("persist a spec revision after Archive");
    let revised = assert_both_paths_with_git(&spec_updated_facts, &git, &DeterministicFallback);
    let revised_step = common::continue_step(&revised);
    assert!(revised_step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::SpecStale));
    assert!(
        revised_step.trace.criteria.iter().any(|criterion| {
            criterion.id == lint_criterion && criterion.verdict == CriterionVerdict::Missing
        }),
        "a changed Spec invalidates the same ancestor-bound lint evidence"
    );
}

#[test]
fn s9_5_archive_child_ref_and_ship_candidate_roundtrip() {
    use thala_domain::candidate::CandidateRefRecord;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::OperationId;
    use thala_domain::ports::GitOperationPort;

    let mut fixture = fixture();
    let mut facts = fixture.facts.clone();
    add_claim_budget(&mut facts, "s9-archive-roundtrip-budget");
    let source_id = facts.candidates[0].id.clone();
    let child = add_archive_child(
        &mut facts,
        CandidateOrigin::Archive { from: source_id },
        &mut fixture.git,
    );
    let archive_receipt = facts
        .git_operations
        .iter()
        .find(|operation| operation.kind == GitOperationKind::Archive)
        .and_then(|operation| operation.result.as_ref())
        .and_then(|result| match result {
            GitOperationResult::Succeeded {
                archive: Some(receipt),
                ..
            } => Some(receipt.clone()),
            _ => None,
        })
        .expect("Archive child was created from a receipt");

    let operation_id = OperationId::from("s9-archive-child-ref");
    let ref_name = format!("refs/thala/candidates/{}/{}", facts.claim.id, child.id);
    let mut operation = GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(archive_receipt.commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(archive_receipt.tree.clone())),
        ship_candidate: None,
        candidate: Some(child.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 3),
        result: None,
    };
    fixture.git.bind_operation_ref(&operation_id, &ref_name);
    let result = fixture
        .git
        .execute(&operation)
        .expect("SimGit creates the Archive child's candidate ref");
    assert!(matches!(result, GitOperationResult::Succeeded { .. }));
    operation.result = Some(result);
    let child_ref = CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: child.id.clone(),
        ref_name,
        created_by: operation_id,
        recycled_by: None,
        retain_until_unix: None,
    };
    let child_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        child.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        archive_receipt.tree,
        None,
        Seq(facts.observed_seq.0 + 4),
    );

    facts.git_operations.push(operation);
    facts.candidate_refs.push(child_ref.clone());
    facts.ship_candidates.push(child_ship.clone());
    assert!(facts.candidate_refs.iter().any(|record| {
        record.candidate == child.id && record.created_by == child_ref.created_by
    }));
    assert!(facts
        .ship_candidates
        .iter()
        .any(|ship| ship.id == child_ship.id && ship.source == child.id));

    facts
        .candidate_refs
        .sort_by(|left, right| left.candidate.cmp(&right.candidate));
    let json = serde_json::to_string(&facts).unwrap();
    let round_trip: ClaimFacts = serde_json::from_str(&json).unwrap();
    assert_eq!(
        round_trip, facts,
        "Archive child ref and ship facts round-trip"
    );
    let derivation = assert_both_paths_with_git(&round_trip, &fixture.git, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
}

#[test]
fn s9_5_archive_resync_descendants_roundtrip_in_lineage_order() {
    use thala_domain::candidate::CandidateRefRecord;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::OperationId;
    use thala_domain::ports::GitOperationPort;

    let mut fixture = fixture();
    let mut facts = fixture.facts.clone();
    add_claim_budget(&mut facts, "s9-archive-resync-lineage-budget");
    let root = facts.candidates[0].clone();
    let archive_child = add_archive_child(
        &mut facts,
        CandidateOrigin::Archive {
            from: root.id.clone(),
        },
        &mut fixture.git,
    );
    let archive_receipt = facts
        .git_operations
        .iter()
        .find(|operation| operation.kind == GitOperationKind::Archive)
        .and_then(|operation| operation.result.as_ref())
        .and_then(|result| match result {
            GitOperationResult::Succeeded {
                archive: Some(receipt),
                ..
            } => Some(receipt.clone()),
            _ => None,
        })
        .expect("Archive receipt materializes the first child");

    let ref_id = OperationId::from("s9-archive-resync-child-ref");
    let ref_name = format!(
        "refs/thala/candidates/{}/{}",
        facts.claim.id, archive_child.id
    );
    let mut ref_operation = GitOperation {
        id: ref_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(archive_receipt.commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(archive_receipt.tree.clone())),
        ship_candidate: None,
        candidate: Some(archive_child.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 3),
        result: None,
    };
    fixture.git.bind_operation_ref(&ref_id, &ref_name);
    ref_operation.result = Some(
        fixture
            .git
            .execute(&ref_operation)
            .expect("SimGit creates the Archive child's ref"),
    );
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: archive_child.id.clone(),
        ref_name,
        created_by: ref_id,
        recycled_by: None,
        retain_until_unix: None,
    });

    let target = facts.merge_queue.current_tip.clone();
    let touched_paths = BTreeSet::from(["src/resynced-after-archive.rs".to_owned()]);
    fixture
        .git
        .set_changed_paths(&target, &archive_receipt.commit, touched_paths.clone());
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Resync);
    let resync_id = OperationId::from("s9-resync-after-archive");
    let mut resync_operation = GitOperation {
        id: resync_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(archive_receipt.commit.clone()),
        expected_target: Some(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        }),
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 4),
        result: None,
    };
    let resync_result = fixture
        .git
        .execute(&resync_operation)
        .expect("SimGit returns a Resync receipt for the Archive child");
    let (resync_receipt, completed_seq) = match &resync_result {
        GitOperationResult::Succeeded {
            resync: Some(receipt),
            completed_seq,
            ..
        } => (receipt.clone(), *completed_seq),
        other => panic!("Resync must materialize the second child: {other:?}"),
    };
    resync_operation.result = Some(resync_result);
    facts.git_operations.push(ref_operation);
    facts.git_operations.push(resync_operation);
    let acceptance = AcceptanceRecord::new(
        None,
        Some(resync_id),
        completed_seq,
        archive_child
            .accepted
            .as_ref()
            .expect("Archive child is accepted")
            .checks
            .clone(),
    )
    .expect("Resync acceptance is attributed to its operation");
    let resync_child = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: resync_receipt.tree,
            base: target.clone(),
            work_diff: resync_receipt.work_diff,
        },
        archive_child.spec_version,
        Lineage {
            parent: Some(archive_child.id.clone()),
            origin: CandidateOrigin::Resync {
                from: archive_child.id.clone(),
                new_base: target.clone(),
            },
        },
        Some(acceptance),
    );
    facts
        .candidate_touched_paths
        .insert(resync_child.id.clone(), touched_paths);
    facts.candidates.push(resync_child.clone());
    facts.ship_candidates.push(ShipCandidate::new(
        facts.claim.id.clone(),
        archive_child.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        },
        MergeStrategy::MergeCommit,
        archive_receipt.tree,
        None,
        Seq(facts.observed_seq.0 + 5),
    ));
    facts.ship_candidates.push(ShipCandidate::new(
        facts.claim.id.clone(),
        resync_child.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target,
        },
        MergeStrategy::MergeCommit,
        match &resync_child.identity {
            CandidateIdentity::Git { tree, .. } => tree.clone(),
            CandidateIdentity::Blob { .. } => unreachable!(),
        },
        None,
        Seq(facts.observed_seq.0 + 6),
    ));
    facts
        .candidate_refs
        .sort_by(|left, right| left.candidate.cmp(&right.candidate));

    let derivation = assert_both_paths_with_git(&facts, &fixture.git, &DeterministicFallback);
    assert!(matches!(derivation, Derivation::Continue(_)));
}

#[test]
fn s12_2_row_14_archive_candidate_review_still_independent() {
    let mut fixture = fixture();
    let mut facts = fixture.facts;
    add_claim_budget(&mut facts, "row-14-review-budget");
    let source = facts.candidates[0].clone();
    let child = add_archive_child(
        &mut facts,
        CandidateOrigin::Archive {
            from: source.id.clone(),
        },
        &mut fixture.git,
    );
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    add_archive_review(
        &mut facts,
        &child,
        "row-14-archive-new-review",
        reviewer_model(),
    );

    let derivation = assert_both_paths_with_git(&facts, &fixture.git, &DeterministicFallback);
    let step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => {
            panic!("archive review fixture unexpectedly closed: {closure:?}")
        }
    };
    assert!(matches!(
        step.trace.criteria.iter().find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2")).map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { evidence }) if evidence == &EvidenceId::from("row-14-archive-new-review")
    ));

    let mut same_model_fixture = common::fixture();
    let mut same_model_facts = same_model_fixture.facts;
    add_claim_budget(&mut same_model_facts, "row-14-same-model-budget");
    let same_source = same_model_facts.candidates[0].clone();
    let same_child = add_archive_child(
        &mut same_model_facts,
        CandidateOrigin::Archive {
            from: same_source.id.clone(),
        },
        &mut same_model_fixture.git,
    );
    remove_criterion_evidence(&mut same_model_facts, "AC-2");
    add_archive_review(
        &mut same_model_facts,
        &same_child,
        "row-14-same-model-review",
        builder_model(),
    );
    let same_model_derivation = assert_both_paths_with_git(
        &same_model_facts,
        &same_model_fixture.git,
        &DeterministicFallback,
    );
    let same_model_step = common::continue_step(&same_model_derivation);
    assert!(matches!(
        same_model_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));

    let mut missing_builder_fixture = common::fixture();
    let mut missing_builder_facts = missing_builder_fixture.facts;
    add_claim_budget(&mut missing_builder_facts, "row-14-no-builder-budget");
    let missing_source = missing_builder_facts.candidates[0].clone();
    let missing_child = add_archive_child(
        &mut missing_builder_facts,
        CandidateOrigin::Archive {
            from: missing_source.id.clone(),
        },
        &mut missing_builder_fixture.git,
    );
    remove_criterion_evidence(&mut missing_builder_facts, "AC-2");
    add_archive_review(
        &mut missing_builder_facts,
        &missing_child,
        "row-14-no-builder-review",
        reviewer_model(),
    );
    missing_builder_facts
        .jobs
        .retain(|job| job.agent_model != builder_model());
    let missing_builder_derivation = thala_domain::next_step::derive_next_step(
        &missing_builder_facts,
        &missing_builder_fixture.git,
        &DeterministicFallback,
    );
    let missing_builder_step = common::continue_step(&missing_builder_derivation);
    assert!(matches!(
        missing_builder_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));
}

fn add_archive_review(
    facts: &mut ClaimFacts,
    child: &Candidate,
    id: &str,
    agent_model: AgentModel,
) {
    let review_ref = JobRef {
        job: JobId::from(format!("{id}-job")),
        attempt: 1,
    };
    let mut review_job = facts.jobs[0].clone();
    review_job.r#ref = review_ref.clone();
    review_job.stage = StageId::from("arbitrary-review-stage");
    review_job.persona = thala_domain::persona::Persona::Reviewer;
    review_job.agent_model = agent_model.clone();
    review_job.input.candidate_input = Some(child.id.clone());
    review_job.state = JobState::Terminal { collected: true };
    facts.jobs.push(review_job);
    let surfaces = child.surfaces(facts.spec.content_digest()).surfaces;
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: id.into(),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::Candidate(child.id.clone()),
                producer: EvidenceProducer::Reviewer { round: 1 },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
                required_surfaces: BTreeMap::from([
                    (Surface::WorkDiff, surfaces[&Surface::WorkDiff]),
                    (Surface::Spec, surfaces[&Surface::Spec]),
                ]),
                verdict: EvidenceVerdict::Pass,
                origin: review_ref,
                provenance: Provenance {
                    agent_model,
                    persona: thala_domain::persona::Persona::Reviewer,
                    workflow_kind: facts.workflow.kind,
                    candidate_origin: None,
                },
                freshness: None,
                accepted: true,
            },
            thala_domain::persona::Persona::Reviewer,
        )
        .expect("archive child review evidence is valid"),
    );
}

// wp7-dev-04: persona and stage axes run through both paths with an ArchiveReceipt-backed child;
// origin labels stay pure derivation because the store reconstructs only Archive from that
// receipt. Resync and Git are covered by row 16/c2_1311; Imported/ChildOutput are not lineage origins.
proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]
        #[test]
        fn s12_2_row_14_counter_no_phase_or_stage_special_case(stage_suffix in "[a-z0-9-]{1,20}", persona_selector in 0u8..2, origin_selector in 0u8..4) {
            let mut fixture = fixture();
            let source = fixture.facts.candidates[0].clone();
            let builder_ref = source.accepted.as_ref().unwrap().by_job.clone().unwrap();
            add_claim_budget(&mut fixture.facts, "row-14-property-budget");
            launch_job(&mut fixture.facts, 0);
            fixture.facts.jobs[0].input.candidate_input = Some(source.id.clone());
            let child = add_archive_child(
                &mut fixture.facts,
                CandidateOrigin::Archive { from: source.id.clone() },
                &mut fixture.git,
            );
            let lint_criterion = add_archive_spec_only_gate(&mut fixture.facts, &source);
            let baseline_derivation = assert_both_paths_with_git(&fixture.facts, &fixture.git, &DeterministicFallback);
            let baseline = archive_property_projection(&fixture.facts, &baseline_derivation);
            let baseline_step = common::continue_step(&baseline_derivation);
            prop_assert!(baseline_step.trace.criteria.iter().any(|criterion|
                criterion.id == lint_criterion
                    && matches!(criterion.verdict, CriterionVerdict::Satisfied { .. })
            ), "Archive baseline must retain the declared Spec-only lint gate");
            prop_assert!(baseline_step.trace.criteria.iter().any(|criterion|
                criterion.id == AcceptanceCriterionId::from("AC-2")
                    && matches!(criterion.verdict, CriterionVerdict::Missing)
            ), "Archive must invalidate the original WorkDiff-sensitive review");
            prop_assert!(baseline_step.trace.criteria.iter().any(|criterion|
                criterion.id == AcceptanceCriterionId::from("AC-1")
                    && matches!(criterion.verdict, CriterionVerdict::Missing)
            ), "Archive must invalidate the original candidate-specific gate evidence");
            let stage = StageId::from(format!("property-{stage_suffix}"));
            let persona = if persona_selector == 0 {
                thala_domain::persona::Persona::Reviewer
            } else {
                thala_domain::persona::Persona::Planner
            };
            // Vary the job that produced the parent candidate independently from reviewer
            // evidence origins. The Archive child traces its candidate producer through this
            // parent job; lineage reuse must not depend on that job's persona or stage.
            let mut candidate_producer_variant = fixture.facts.clone();
            let candidate_producer = candidate_producer_variant.jobs.iter_mut()
                .find(|job| job.r#ref == builder_ref)
                .expect("parent candidate builder job is present");
            candidate_producer.persona = persona;
            candidate_producer.stage = stage.clone();
            let candidate_producer_derivation = assert_both_paths_with_git(
                &candidate_producer_variant,
                &fixture.git,
                &DeterministicFallback,
            );
            prop_assert_eq!(
                archive_property_projection(&candidate_producer_variant, &candidate_producer_derivation),
                baseline.clone(),
                "candidate producer persona and stage do not change archive lineage results"
            );

            let review_origins = fixture.facts.evidence.iter()
                .filter(|evidence| evidence.provenance.persona == thala_domain::persona::Persona::Reviewer)
                .map(|evidence| (evidence.origin.clone(), evidence.provenance.agent_model.clone()))
                .collect::<Vec<_>>();
            for evidence in &mut fixture.facts.evidence {
                if evidence.provenance.persona == thala_domain::persona::Persona::Reviewer {
                    evidence.provenance.persona = persona;
                }
            }
            for (origin, agent_model) in review_origins {
                if let Some(index) = fixture.facts.jobs.iter().position(|job| job.r#ref == origin) {
                    fixture.facts.jobs[index].persona = persona;
                    fixture.facts.jobs[index].stage = stage.clone();
                } else {
                    let generated_job_index = fixture.facts.jobs.len();
                    let mut review_job = fixture.facts.jobs[0].clone();
                    review_job.r#ref = origin;
                    review_job.persona = persona;
                    review_job.agent_model = agent_model;
                    review_job.stage = stage.clone();
                    review_job.state = JobState::Terminal { collected: true };
                    review_job.current = false;
                    if let Some(envelope) = &mut review_job.last_runtime_envelope {
                        envelope.runtime_instance_id = format!("row14-property-{generated_job_index}");
                        envelope.pid = 10_000 + generated_job_index as u64;
                        envelope.process_start_time = generated_job_index as u64 + 1;
                        envelope.process_group_id = envelope.pid;
                        envelope.nonce = format!("row14-property-{generated_job_index}");
                    }
                    fixture.facts.jobs.push(review_job);
                }
            }
            // Vary persona and arbitrary stage on the ArchiveReceipt-backed fixture in both paths.
            let path_derivation = assert_both_paths_with_git(&fixture.facts, &fixture.git, &DeterministicFallback);
            prop_assert_eq!(archive_property_projection(&fixture.facts, &path_derivation), baseline.clone());

            // The canonical ArchiveReceipt input is checked through both paths above. Exercise
            // alternate parent-bearing origin labels at the pure domain boundary: the store
            // correctly reconstructs Archive children from ArchiveReceipt and cannot persist
            // a different operation kind under that same receipt.
            let mut origin_variant = fixture.facts.clone();
            let child_variant = origin_variant
                .candidates
                .iter_mut()
                .find(|candidate| candidate.id == child.id)
                .expect("Archive child remains in the variant facts");
            child_variant.lineage.origin = archive_test_origin(
                origin_selector,
                &source.id,
                fixture.facts.merge_queue.current_tip.as_ref(),
                &builder_ref,
            );
            let derivation = thala_domain::next_step::derive_next_step(
                &origin_variant,
                &fixture.git,
                &DeterministicFallback,
            );
            let projection = archive_property_projection(&origin_variant, &derivation);
            prop_assert_eq!(projection, baseline);
        }
}

fn add_archive_spec_only_gate(facts: &mut ClaimFacts, source: &Candidate) -> AcceptanceCriterionId {
    use thala_domain::gate::Gate;
    use thala_domain::ids::GateRevision;

    let gate = Gate {
        id: GateId::from("archive-spec-lint"),
        revision: GateRevision(1),
        how_to_execute: "run Spec-only lint gate".into(),
        required_environment: String::new(),
        evidence_surfaces: BTreeSet::from([Surface::Spec]),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    };
    facts
        .gate_sources
        .insert(gate.identity(), facts.merge_queue.current_tip.clone());
    facts.gates.push(gate.clone());
    let criterion = AcceptanceCriterionId::from("AC-archive-spec-lint");
    facts
        .spec
        .acceptance_criteria
        .push(thala_domain::spec::AcceptanceCriterion {
            id: criterion.clone(),
            statement: "Archive Spec-only lint gate passes".into(),
            verification: thala_domain::spec::VerificationKind::MachineGate {
                gate: gate.id.clone(),
            },
            gherkin: Vec::new(),
        });
    let spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if evidence.required_surfaces.contains_key(&Surface::Spec) {
            evidence
                .required_surfaces
                .insert(Surface::Spec, spec_digest);
        }
    }
    let plan = facts.plan.as_mut().expect("fixture has a plan");
    plan.gate_pins.push(GatePin {
        gate: gate.id.clone(),
        revision: gate.revision,
    });
    plan.stages.push(Stage {
        id: StageId::from("archive-spec-lint"),
        persona: thala_domain::persona::Persona::Reviewer,
        inputs: vec![StageInput::CurrentCandidate],
        outputs: vec![StageOutput::Evidence {
            gate: gate.id.clone(),
        }],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.acceptance_mapping.insert(
        criterion.clone(),
        AcceptanceProducer::Stage(StageId::from("archive-spec-lint")),
    );
    plan.gate_pins
        .sort_by(|left, right| (&left.gate, left.revision).cmp(&(&right.gate, right.revision)));
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: EvidenceId::from("row-14-spec-only-lint"),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::Candidate(source.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([criterion.clone()]),
                required_surfaces: BTreeMap::from([(
                    Surface::Spec,
                    source.surfaces(spec_digest).surfaces[&Surface::Spec],
                )]),
                verdict: EvidenceVerdict::Pass,
                origin: JobRef {
                    job: JobId::from("row-14-spec-only-lint-job"),
                    attempt: 1,
                },
                provenance: Provenance {
                    agent_model: reviewer_model(),
                    persona: thala_domain::persona::Persona::Reviewer,
                    workflow_kind: facts.workflow.kind,
                    candidate_origin: None,
                },
                freshness: None,
                accepted: true,
            },
            thala_domain::persona::Persona::Reviewer,
        )
        .expect("Spec-only gate evidence is valid"),
    );
    criterion
}

#[test]
fn s12_2_row_15_archive_without_tree_change_keeps_all() {
    let mut fixture = fixture();
    let mut facts = fixture.facts;
    let development = ClaimFactsBuilder::development_m2().build();
    let development_plan = development.plan.as_ref().unwrap();
    for (gate_id, criterion_id, stage_id) in [
        ("conventions", "AC-4", "conventions-gate"),
        ("preflight-ci", "AC-5", "preflight-ci-gate"),
    ] {
        let gate = development
            .gates
            .iter()
            .find(|gate| gate.id == GateId::from(gate_id))
            .unwrap()
            .clone();
        facts
            .gate_sources
            .insert(gate.identity(), facts.merge_queue.current_tip.clone());
        facts.gates.push(gate);
        let criterion = development
            .spec
            .acceptance_criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from(criterion_id))
            .unwrap()
            .clone();
        facts.spec.acceptance_criteria.push(criterion);
        let producer =
            development_plan.acceptance_mapping[&AcceptanceCriterionId::from(criterion_id)].clone();
        assert_eq!(producer, AcceptanceProducer::Stage(StageId::from(stage_id)));
        facts
            .plan
            .as_mut()
            .unwrap()
            .acceptance_mapping
            .insert(AcceptanceCriterionId::from(criterion_id), producer);
        let stage = development_plan
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from(stage_id))
            .unwrap()
            .clone();
        facts.plan.as_mut().unwrap().stages.push(stage);
        facts.plan.as_mut().unwrap().gate_pins.push(
            development_plan
                .gate_pins
                .iter()
                .find(|pin| pin.gate == GateId::from(gate_id))
                .unwrap()
                .clone(),
        );
    }
    facts
        .gates
        .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    facts
        .plan
        .as_mut()
        .unwrap()
        .gate_pins
        .sort_by(|left, right| (&left.gate, left.revision).cmp(&(&right.gate, right.revision)));
    let updated_spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if evidence.required_surfaces.contains_key(&Surface::Spec) {
            evidence
                .required_surfaces
                .insert(Surface::Spec, updated_spec_digest);
        }
    }
    let candidates = facts.candidates.clone();
    let source = facts.candidates[0].clone();
    facts.candidate_touched_paths.insert(
        source.id.clone(),
        BTreeSet::from(["src/row-15-unrelated.rs".to_owned()]),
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
        TreeId::from("row-15-integration-tree"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    facts.ship_candidates.push(ship.clone());
    let ship_surfaces = ship.surfaces(&source, facts.spec.content_digest()).surfaces;
    let mut ship_gate_evidence_ids = BTreeSet::new();
    for (gate_id, criterion, suffix) in [
        ("conventions", "AC-4", "conventions"),
        ("preflight-ci", "AC-5", "preflight-ci"),
    ] {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.id == GateId::from(gate_id))
            .unwrap();
        let required_surfaces = gate
            .evidence_surfaces
            .iter()
            .map(|surface| (*surface, ship_surfaces[surface]))
            .collect::<BTreeMap<_, _>>();
        let evidence = Evidence::new(
            Evidence {
                id: EvidenceId::from(format!("row-15-{suffix}-gate-pass")),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from(criterion)]),
                // wp7-dev-05: formal ship gates declare IntegrationTree, Base, and Spec only.
                required_surfaces,
                verdict: EvidenceVerdict::Pass,
                origin: JobRef {
                    job: JobId::from(format!("row-15-{suffix}-gate-job")),
                    attempt: 1,
                },
                provenance: Provenance {
                    agent_model: reviewer_model(),
                    persona: thala_domain::persona::Persona::Reviewer,
                    workflow_kind: facts.workflow.kind,
                    candidate_origin: None,
                },
                freshness: None,
                accepted: true,
            },
            thala_domain::persona::Persona::Reviewer,
        )
        .expect("ship gate evidence uses the declared ship-candidate subject");
        evidence_surfaces_complete(&evidence, gate)
            .expect("ship gate evidence contains every declared surface");
        assert!(!evidence.required_surfaces.contains_key(&Surface::WorkDiff));
        ship_gate_evidence_ids.insert(evidence.id.clone());
        facts.evidence.push(evidence);
    }
    let evidence = candidate_evidence_applicability(&facts, &facts.candidates[0]);
    let running = launch_job(&mut facts, 0);
    let before = common::assert_paths(&facts, &fixture.git, &DeterministicFallback);
    let before_step = common::continue_step(&before);
    let before_source = before_step.trace.reconciled.current_source.clone();
    assert_eq!(
        before_step.trace.reconciled.active_ship.as_ref(),
        Some(&ship),
        "both derivation paths retain the same ship candidate before Archive"
    );
    for (criterion_id, evidence_id, stage_id) in [
        (
            AcceptanceCriterionId::from("AC-4"),
            EvidenceId::from("row-15-conventions-gate-pass"),
            StageId::from("conventions-gate"),
        ),
        (
            AcceptanceCriterionId::from("AC-5"),
            EvidenceId::from("row-15-preflight-ci-gate-pass"),
            StageId::from("preflight-ci-gate"),
        ),
    ] {
        assert!(
            before_step.trace.criteria.iter().any(|criterion| {
                criterion.id == criterion_id
                    && criterion.verdict
                        == CriterionVerdict::Satisfied {
                            evidence: evidence_id.clone(),
                        }
            }),
            "baseline criteria: {:?}",
            before_step.trace.criteria
        );
        assert!(!before_step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage { stage, .. } if stage == &stage_id
        )));
    }
    add_archive_without_tree_change(&mut facts, &mut fixture.git);
    let derivation = common::assert_paths(&facts, &fixture.git, &DeterministicFallback);
    let step = common::continue_step(&derivation);

    assert_eq!(facts.candidates, candidates);
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence
    );
    assert_eq!(facts.ship_candidates, vec![ship.clone()]);
    assert_eq!(
        step.trace.reconciled.active_ship.as_ref(),
        Some(&ship),
        "both derivation paths retain the same ship candidate after unchanged Archive"
    );
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    let ship_surfaces_after = ship.surfaces(&source, facts.spec.content_digest());
    for ship_evidence in facts
        .evidence
        .iter()
        .filter(|evidence| ship_gate_evidence_ids.contains(&evidence.id))
    {
        assert_eq!(
            evidence_applicability(
                ship_evidence,
                &EvidenceSubject::ShipCandidate(ship.id.clone()),
                &ship_surfaces_after,
                &pins,
            ),
            Applicability::Applicable,
            "wp7-dev-05: unchanged Archive surfaces keep ship gate evidence applicable"
        );
    }
    for (criterion_id, evidence_id, stage_id) in [
        (
            AcceptanceCriterionId::from("AC-4"),
            EvidenceId::from("row-15-conventions-gate-pass"),
            StageId::from("conventions-gate"),
        ),
        (
            AcceptanceCriterionId::from("AC-5"),
            EvidenceId::from("row-15-preflight-ci-gate-pass"),
            StageId::from("preflight-ci-gate"),
        ),
    ] {
        assert!(step.trace.criteria.iter().any(|criterion| {
            criterion.id == criterion_id
                && criterion.verdict
                    == CriterionVerdict::Satisfied {
                        evidence: evidence_id.clone(),
                    }
        }));
        assert!(!step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage { stage, .. } if stage == &stage_id
        )));
    }
    assert_eq!(step.trace.reconciled.current_source, before_source);
    assert_eq!(
        step.trace.reconciled.running_current,
        before_step.trace.reconciled.running_current
    );
    assert!(step.trace.reconciled.running_current.contains(&running));
}

#[test]
fn s12_2_row_16_resync_reruns_base_gates_only() {
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::OperationId;
    use thala_domain::ports::GitOperationPort;

    let mut fixture = fixture();
    let mut facts = fixture.facts;
    let old = facts.candidates[0].clone();
    let old_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        old.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("row-16-old-integration-tree"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    let old_ship_surfaces = old_ship
        .surfaces(&old, facts.spec.content_digest())
        .surfaces;
    let old_integration = add_integration_gate_evidence(
        &mut facts,
        EvidenceSubject::ShipCandidate(old_ship.id.clone()),
        BTreeMap::from([
            (Surface::Base, old_ship_surfaces[&Surface::Base]),
            (
                Surface::IntegrationTree,
                old_ship_surfaces[&Surface::IntegrationTree],
            ),
        ]),
        "row-16-old-integration-pass",
    );
    facts.ship_candidates.push(old_ship.clone());
    let old_review = facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap();
    old_review
        .required_surfaces
        .retain(|surface, _| matches!(surface, Surface::WorkDiff | Surface::Spec));
    let new_base = fixture.git.advance(
        &facts.claim.repo,
        &facts.claim.target_branch,
        "row-16-resync-tree",
    );
    facts.merge_queue.current_tip = new_base.clone();
    let target_snapshot = facts.snapshots[&SnapshotKind::GitTargetTip].clone();
    let mut target = match target_snapshot.body {
        SnapshotBody::GitTargetTip(target) => target,
        _ => unreachable!(),
    };
    target.commit = new_base.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            target_snapshot.observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .unwrap(),
    );
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Resync);
    let CandidateIdentity::Git {
        tree: source_tree,
        work_diff: source_work_diff,
        ..
    } = &old.identity
    else {
        unreachable!()
    };
    let source_commit =
        fixture
            .git
            .commit_with_work_diff(&[], source_tree.clone(), source_work_diff.clone());
    let source_ref_operation_id = OperationId::from("row-16-source-ref");
    let source_ref_name = format!("refs/thala/candidates/{}/{}", facts.claim.id, old.id);
    let mut source_ref_operation = GitOperation {
        id: source_ref_operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree.clone())),
        ship_candidate: None,
        candidate: Some(old.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 2),
        result: None,
    };
    fixture
        .git
        .bind_operation_ref(&source_ref_operation_id, &source_ref_name);
    let source_ref_result = fixture
        .git
        .execute(&source_ref_operation)
        .expect("SimGit creates the source candidate ref");
    assert!(matches!(
        source_ref_result,
        GitOperationResult::Succeeded { .. }
    ));
    source_ref_operation.result = Some(source_ref_result);
    facts.git_operations.push(source_ref_operation);
    facts
        .candidate_refs
        .push(thala_domain::candidate::CandidateRefRecord {
            claim: facts.claim.id.clone(),
            candidate: old.id.clone(),
            ref_name: source_ref_name,
            created_by: source_ref_operation_id,
            recycled_by: None,
            retain_until_unix: None,
        });

    let resync_operation_id = OperationId::from("row-16-resync-operation");
    let touched_paths = BTreeSet::from(["src/resynced.rs".to_owned()]);
    fixture
        .git
        .set_changed_paths(&new_base, &source_commit, touched_paths.clone());
    let mut resync_operation = GitOperation {
        id: resync_operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Resync,
        expected_source: Some(source_commit.clone()),
        expected_target: Some(TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: new_base.clone(),
        }),
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 4),
        result: None,
    };
    let resync_result = fixture
        .git
        .execute(&resync_operation)
        .expect("SimGit returns a definitive Resync receipt");
    let (receipt, completed_seq) = match &resync_result {
        GitOperationResult::Succeeded {
            resync: Some(receipt),
            completed_seq,
            ..
        } => (receipt.clone(), *completed_seq),
        other => panic!("SimGit Resync must return a receipt: {other:?}"),
    };
    resync_operation.result = Some(resync_result);
    facts.git_operations.push(resync_operation);
    let child_acceptance = AcceptanceRecord::new(
        None,
        Some(resync_operation_id.clone()),
        completed_seq,
        old.accepted
            .as_ref()
            .expect("source candidate is accepted")
            .checks
            .clone(),
    )
    .expect("Resync child acceptance is attributed to its operation");
    let child = Candidate::new(
        old.claim.clone(),
        CandidateIdentity::Git {
            tree: receipt.tree,
            base: new_base.clone(),
            work_diff: receipt.work_diff,
        },
        old.spec_version,
        Lineage {
            parent: Some(old.id.clone()),
            origin: CandidateOrigin::Resync {
                from: old.id.clone(),
                new_base: new_base.clone(),
            },
        },
        Some(child_acceptance),
    );
    facts
        .candidate_touched_paths
        .insert(child.id.clone(), receipt.touched_paths);
    facts.candidates.push(child.clone());
    let CandidateIdentity::Git {
        work_diff: source_work_diff,
        ..
    } = &old.identity
    else {
        unreachable!()
    };
    let CandidateIdentity::Git {
        work_diff: resynced_work_diff,
        base: resynced_base,
        ..
    } = &child.identity
    else {
        unreachable!()
    };
    assert_eq!(resynced_work_diff, source_work_diff);
    assert_eq!(resynced_base, &new_base);
    assert_eq!(
        child.accepted.as_ref().unwrap().by_job,
        None,
        "Resync does not claim a builder job"
    );
    assert_eq!(
        child.accepted.as_ref().unwrap().by_operation,
        Some(resync_operation_id)
    );
    let old_job = launch_job(&mut facts, 0);
    facts.jobs[0].input.candidate_input = Some(old.id.clone());
    // Keep evidence bound to the ancestor; derivation must carry it through
    // the Resync lineage and compare its surfaces against the child.
    let new_ship = ShipCandidate::new(
        facts.claim.id.clone(),
        child.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("row-16-new-integration-tree"),
        None,
        Seq(facts.observed_seq.0 + 20),
    );
    facts.ship_candidates.push(new_ship.clone());
    let build_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap()
        .clone();
    let mut spec_job = facts.jobs[0].clone();
    spec_job.r#ref = JobRef {
        job: JobId::from("row-16-spec-input"),
        attempt: 1,
    };
    spec_job.stage = build_stage.id.clone();
    spec_job.persona = thala_domain::persona::Persona::Builder;
    spec_job.agent_model = builder_model();
    spec_job.input.candidate_input = None;
    spec_job.input.expected_build = None;
    spec_job.stage_contract_digest = build_stage.contract_digest();
    facts.jobs.push(spec_job);
    let spec_job_index = facts.jobs.len() - 1;
    let spec_job_ref = launch_job(&mut facts, spec_job_index);
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 4;
    add_claim_budget(&mut facts, "row-16-resync-budget");

    let derivation = common::assert_paths(&facts, &fixture.git, &DeterministicFallback);
    let step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => panic!("resync fixture unexpectedly closed: {closure:?}"),
    };
    assert_eq!(step.trace.reconciled.current_source, Some(child.id));
    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == step.trace.reconciled.current_source.clone().unwrap())
        .unwrap();
    let mut unit_evidence = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap()
        .clone();
    let mut review_evidence = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        })
        .unwrap()
        .clone();
    // The standalone applicability helper compares an evidence row directly
    // with a subject, so project the ancestor evidence onto the lineage child
    // after the two-path derivation has verified the actual carry-forward.
    unit_evidence.subject = EvidenceSubject::Candidate(child.id.clone());
    review_evidence.subject = EvidenceSubject::Candidate(child.id.clone());
    let new_surfaces = child.surfaces(facts.spec.content_digest());
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    assert_eq!(
        evidence_applicability(
            &unit_evidence,
            &EvidenceSubject::Candidate(child.id.clone()),
            &new_surfaces,
            &pins
        ),
        Applicability::NotApplicable(NotApplicableReason::SurfaceChanged(Surface::Base))
    );
    assert_eq!(
        evidence_applicability(
            &review_evidence,
            &EvidenceSubject::Candidate(child.id.clone()),
            &new_surfaces,
            &pins
        ),
        Applicability::Applicable
    );
    let new_ship_surfaces = new_ship.surfaces(child, facts.spec.content_digest());
    assert_eq!(
        evidence_applicability(
            &old_integration,
            &EvidenceSubject::ShipCandidate(new_ship.id.clone()),
            &new_ship_surfaces,
            &pins
        ),
        Applicability::NotApplicable(NotApplicableReason::SubjectMismatch)
    );
    assert!(!step.trace.reconciled.running_current.contains(&old_job));
    assert!(step
        .trace
        .reconciled
        .running_current
        .contains(&spec_job_ref));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { .. })
    ));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage { stage, .. } if stage == &StageId::from("unit-gate")
    )));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage { stage, .. } if stage == &StageId::from("integration-gate")
    )));
    assert!(step.trace.producers.iter().all(|producer| !matches!(
        producer,
        Producer::Stage { stage, .. } if stage == &StageId::from("review") || stage == &StageId::from("build")
    )));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
    )));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from("integration-gate")
    )));
}

#[test]
fn s12_2_row_17_gate_record_added_does_not_move_pin() {
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2()
        .accepted_candidate("row-17-tree", "T0")
        .build();
    let plan = facts.plan.clone().unwrap();
    let candidate_before = facts.candidates[0].clone();
    let evidence_before = candidate_evidence_applicability(&facts, &candidate_before);
    let running = launch_job(&mut facts, 0);
    let baseline = assert_both_paths(&facts, &DeterministicFallback);
    let baseline_step = common::continue_step(&baseline);
    let baseline_source = baseline_step.trace.reconciled.current_source.clone();
    let baseline_running = baseline_step.trace.reconciled.running_current.clone();
    assert!(baseline_running.contains(&running));
    let mut newest = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .clone();
    newest.revision = thala_domain::ids::GateRevision(2);
    newest.ship_required = false;
    let identity = newest.identity();
    facts.gate_sources.insert(identity, "T0".into());
    facts.gates.push(newest);
    facts.gates.reverse();

    assert_eq!(facts.plan.as_ref(), Some(&plan));
    assert!(facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .contains(&thala_domain::plan::GatePin {
            gate: GateId::from("conventions"),
            revision: thala_domain::ids::GateRevision(1),
        }));
    assert!(!thala_domain::gate::ship_required_gate_ids(&facts.gates)
        .contains(&GateId::from("conventions")));
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = common::continue_step(&derivation);
    assert_eq!(step.trace.reconciled.current_source, baseline_source);
    assert_eq!(step.trace.reconciled.running_current, baseline_running);
    assert!(step.trace.reconciled.running_current.contains(&running));
    assert_eq!(facts.candidates[0], candidate_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );
}

#[test]
fn s12_2_row_17b_ship_required_turned_on_binds_next_plan_revision() {
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m2()
        .accepted_candidate("row-17b-tree", "T0")
        .build();
    add_claim_budget(&mut facts, "row-17b-planner-budget");
    facts.authorization.max_concurrent_jobs_global = 4;
    facts.authorization.max_concurrent_jobs_per_subscription = 4;
    let old_plan = facts.plan.clone().unwrap();
    let source_before = facts.candidates[0].clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source_before.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("row-17b-integration-tree"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    facts.ship_candidates.push(ship.clone());
    let conventions = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .clone();
    assert_eq!(conventions.revision, thala_domain::ids::GateRevision(1));
    let ship_surfaces = ship
        .surfaces(&source_before, facts.spec.content_digest())
        .surfaces;
    facts.evidence.push(
        Evidence::new(
            Evidence {
                id: EvidenceId::from("row-17b-conventions-pin-1-pass"),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: conventions.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-4")]),
                required_surfaces: BTreeMap::from([
                    (
                        Surface::IntegrationTree,
                        ship_surfaces[&Surface::IntegrationTree],
                    ),
                    (Surface::Base, ship_surfaces[&Surface::Base]),
                    (Surface::Spec, ship_surfaces[&Surface::Spec]),
                ]),
                verdict: EvidenceVerdict::Pass,
                origin: JobRef {
                    job: JobId::from("row-17b-conventions-pin-1-job"),
                    attempt: 1,
                },
                provenance: Provenance {
                    agent_model: reviewer_model(),
                    persona: thala_domain::persona::Persona::Reviewer,
                    workflow_kind: facts.workflow.kind,
                    candidate_origin: None,
                },
                freshness: None,
                accepted: true,
            },
            thala_domain::persona::Persona::Reviewer,
        )
        .expect("conventions Pass evidence is bound to the current pin and ship candidate"),
    );
    let evidence_before = candidate_evidence_applicability(&facts, &source_before);
    let running = launch_job(&mut facts, 0);
    let baseline = assert_both_paths(&facts, &DeterministicFallback);
    let baseline_step = common::continue_step(&baseline);
    let baseline_source = baseline_step.trace.reconciled.current_source.clone();
    let baseline_running = baseline_step.trace.reconciled.running_current.clone();
    let mut gates = facts.gates.clone();
    let conventions = gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap();
    conventions.ship_required = false;
    let mut new_revision = conventions.clone();
    new_revision.revision = thala_domain::ids::GateRevision(2);
    new_revision.ship_required = true;
    gates.push(new_revision.clone());
    let mut sources = facts.gate_sources.clone();
    sources.insert(
        new_revision.identity(),
        facts.merge_queue.current_tip.clone(),
    );
    facts.gates = gates.clone();
    facts.gate_sources = sources.clone();
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = common::continue_step(&derivation);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job) if job.stage == StageId::from(StageId::PLANNING)
    )));
    assert!(step.actions().iter().all(|action| !matches!(
        action,
        NextAction::Blocked {
            reason: BlockedReason::DefinitionUnresolved(_)
        }
    )));
    assert_eq!(facts.plan, Some(old_plan.clone()));
    assert_eq!(facts.plan.as_ref().unwrap().gate_pins, old_plan.gate_pins);
    assert_eq!(step.trace.reconciled.current_source, baseline_source);
    assert_eq!(step.trace.reconciled.running_current, baseline_running);
    assert!(step.trace.reconciled.running_current.contains(&running));
    assert_eq!(facts.candidates[0], source_before);
    assert_eq!(
        candidate_evidence_applicability(&facts, &facts.candidates[0]),
        evidence_before
    );
    assert!(
        candidate_evidence_applicability(&facts, &facts.candidates[0])
            .iter()
            .all(|result| *result == Applicability::Applicable)
    );

    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("row 17b derivation retains the current ship candidate");
    assert_eq!(active_ship, &ship);
    let satisfied = facts
        .spec
        .acceptance_criteria
        .iter()
        .map(
            |criterion| thala_domain::next_step::AcceptanceCriterionEvaluation {
                id: criterion.id.clone(),
                verdict: CriterionVerdict::Satisfied {
                    evidence: EvidenceId::from("row-17b-satisfied"),
                },
            },
        )
        .collect::<Vec<_>>();
    let eligibility = thala_domain::ship_candidate::ship_eligibility(
        &facts,
        active_ship,
        facts.merge_queue.current_tip.clone(),
        &satisfied,
    );
    let blockers = match eligibility {
        thala_domain::ship_candidate::ShipEligibility::Eligible(_) => Vec::new(),
        thala_domain::ship_candidate::ShipEligibility::NotEligible(blockers) => blockers,
    };
    assert!(
        !blockers.contains(
            &thala_domain::ship_candidate::ShipBlocker::ShipGateNotPassed(GateId::from(
                "conventions"
            ))
        ),
        "ship eligibility still reads the accepted evidence using the current pin (conventions, 1)"
    );
    let mut without_current_pin_pass = facts.clone();
    without_current_pin_pass
        .evidence
        .retain(|evidence| evidence.id != EvidenceId::from("row-17b-conventions-pin-1-pass"));
    assert!(
        matches!(
            thala_domain::ship_candidate::ship_eligibility(
                &without_current_pin_pass,
                active_ship,
                facts.merge_queue.current_tip.clone(),
                &satisfied,
            ),
            thala_domain::ship_candidate::ShipEligibility::NotEligible(blockers)
                if blockers.contains(
                    &thala_domain::ship_candidate::ShipBlocker::ShipGateNotPassed(
                        GateId::from("conventions")
                    )
                )
        ),
        "removing the pinned revision's Pass evidence restores the conventions blocker"
    );

    let skills = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => unreachable!(),
    };
    let error = thala_domain::plan::validate_plan_against_gates(
        facts.plan.as_ref().unwrap(),
        None,
        &gates,
        &sources,
        &|_| true,
        &skills,
        &facts.spec,
        &facts.workflow,
    )
    .unwrap_err();
    assert!(error.contains(
        &thala_domain::plan::PlanValidationError::GatePinDowngradeUnflagged(
            thala_domain::plan::GatePin {
                gate: GateId::from("conventions"),
                revision: thala_domain::ids::GateRevision(1),
            }
        )
    ));

    let mut next = old_plan.clone();
    next.revision += 1;
    next.gate_pins
        .iter_mut()
        .find(|pin| pin.gate == GateId::from("conventions"))
        .unwrap()
        .revision = new_revision.revision;
    assert_eq!(
        thala_domain::plan::validate_plan_against_gates(
            &next,
            None,
            &gates,
            &sources,
            &|_| true,
            &skills,
            &facts.spec,
            &facts.workflow,
        ),
        Ok(())
    );
}

#[test]
fn s12_2_row_18_gate_self_modification_blocks_only_that_gate() {
    let mut facts = facts();
    let candidate = facts.candidates[0].clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        candidate.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("row-18-integration-tree"),
        None,
        Seq(facts.observed_seq.0 + 1),
    );
    let ship_surfaces = ship
        .surfaces(&candidate, facts.spec.content_digest())
        .surfaces;
    let integration = add_integration_gate_evidence(
        &mut facts,
        EvidenceSubject::ShipCandidate(ship.id.clone()),
        BTreeMap::from([
            (Surface::Base, ship_surfaces[&Surface::Base]),
            (
                Surface::IntegrationTree,
                ship_surfaces[&Surface::IntegrationTree],
            ),
        ]),
        "row-18-integration-pass",
    );
    facts.ship_candidates.push(ship.clone());
    launch_job(&mut facts, 0);
    facts.jobs[0].input.candidate_input = Some(candidate.id.clone());
    add_claim_budget(&mut facts, "row-18-running-budget");
    let pins = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .map(|pin| pin.identity())
        .collect::<Vec<_>>();
    let integration_applicability_before = evidence_applicability(
        &integration,
        &EvidenceSubject::ShipCandidate(ship.id.clone()),
        &ship.surfaces(&candidate, facts.spec.content_digest()),
        &pins,
    );
    let before_derivation = assert_both_paths(&facts, &DeterministicFallback);
    let before = common::continue_step(&before_derivation);
    let before_running = before.trace.reconciled.running_current.clone();
    assert!(matches!(
        before
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { .. })
    ));
    assert!(matches!(
        before
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-3"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { .. })
    ));

    facts
        .gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .implementation_paths
        .insert("scripts/unit/".into());
    facts
        .gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("integration"))
        .unwrap()
        .implementation_paths
        .insert("ci/integration/".into());
    facts.candidate_touched_paths.insert(
        candidate.id.clone(),
        BTreeSet::from(["scripts/unit/check.sh".into()]),
    );

    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => {
            panic!("gate modification fixture unexpectedly closed: {closure:?}")
        }
    };
    assert_eq!(step.trace.reconciled.running_current, before_running);
    assert_eq!(
        evidence_applicability(
            &integration,
            &EvidenceSubject::ShipCandidate(ship.id.clone()),
            &ship.surfaces(&candidate, facts.spec.content_digest()),
            &pins,
        ),
        integration_applicability_before
    );
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-2"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { .. })
    ));
    assert!(step.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        thala_domain::next_step::Diagnostic::GateImplementationTouched { gate, .. }
            if gate == &GateId::from("unit")
    )));
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-3"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { .. })
    ));
}

#[test]
fn s12_2_row_19_selection_does_not_change_applicability() {
    use thala_domain::ids::BuildId;

    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("row-19-selection")
        .accepted_candidate("row-19-tree-a", "T0")
        .accepted_candidate("row-19-tree-b", "T0")
        .build();
    facts.candidates[0].accepted.as_mut().unwrap().seq = Seq(50);
    facts.candidates[1].accepted.as_mut().unwrap().seq = Seq(40);
    let source_a = facts.candidates[0].id.clone();
    let selected_candidate = facts.candidates[1].id.clone();
    let spec_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap()
        .clone();
    let mut spec_job = facts.jobs[0].clone();
    spec_job.r#ref = JobRef {
        job: JobId::from("row-19-spec-running"),
        attempt: 1,
    };
    spec_job.stage = spec_stage.id.clone();
    spec_job.persona = thala_domain::persona::Persona::Builder;
    spec_job.agent_model = builder_model();
    spec_job.input.candidate_input = None;
    spec_job.input.expected_build = None;
    spec_job.stage_contract_digest = spec_stage.contract_digest();
    facts.jobs.push(spec_job);
    let spec_job_index = facts.jobs.len() - 1;
    let spec_job_ref = launch_job(&mut facts, spec_job_index);

    let candidate_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let mut candidate_job = facts.jobs[0].clone();
    candidate_job.r#ref = JobRef {
        job: JobId::from("row-19-candidate-running"),
        attempt: 1,
    };
    candidate_job.stage = candidate_stage.id.clone();
    candidate_job.persona = candidate_stage.persona;
    candidate_job.input.candidate_input = Some(source_a.clone());
    candidate_job.input.expected_build = Some(BuildId::of_candidate(&facts.candidates[0].identity));
    candidate_job.stage_contract_digest = candidate_stage.contract_digest();
    facts.jobs.push(candidate_job);
    let candidate_job_index = facts.jobs.len() - 1;
    let candidate_job_ref = launch_job(&mut facts, candidate_job_index);
    add_claim_budget(&mut facts, "row-19-selection-budget");
    let baseline_applicability = all_candidate_evidence_applicability(&facts);
    let baseline = assert_both_paths(&facts, &DeterministicFallback);
    let baseline_step = common::continue_step(&baseline);
    assert_eq!(
        baseline_step.trace.reconciled.current_source,
        Some(source_a.clone())
    );
    assert!(baseline_step
        .trace
        .reconciled
        .running_current
        .contains(&spec_job_ref));
    assert!(baseline_step
        .trace
        .reconciled
        .running_current
        .contains(&candidate_job_ref));
    let candidate_job_state_before = facts.jobs[candidate_job_index].state.clone();
    assert!(matches!(&candidate_job_state_before, JobState::Launched(_)));
    let considered = facts
        .candidates
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    facts.decisions.push(thala_domain::decision::Decision {
        id: thala_domain::ids::DecisionId::from("row-19-selection"),
        claim: Some(facts.claim.id.clone()),
        kind: thala_domain::decision::DecisionKind::CandidateSelected {
            selected: selected_candidate.clone(),
            considered,
            selection_evidence: BTreeSet::new(),
            spec_version: facts.spec.version,
        },
        seq: Seq(facts.observed_seq.0 + 1),
    });
    assert_eq!(
        all_candidate_evidence_applicability(&facts),
        baseline_applicability
    );
    let derivation = assert_both_paths(&facts, &DeterministicFallback);
    let step = common::continue_step(&derivation);
    assert_eq!(
        step.trace.reconciled.current_source,
        Some(selected_candidate)
    );
    assert_ne!(step.trace.reconciled.current_source, Some(source_a));
    assert!(step
        .trace
        .reconciled
        .running_current
        .contains(&spec_job_ref));
    assert!(!step
        .trace
        .reconciled
        .running_current
        .contains(&candidate_job_ref));
    // The process remains launched, while `running_current` tracks whether its input candidate
    // is still current. Selection changes currentness; it does not cancel the running process.
    assert_eq!(
        facts.jobs[candidate_job_index].state,
        candidate_job_state_before
    );
    assert_eq!(facts.jobs[candidate_job_index].r#ref, candidate_job_ref);
}

#[test]
fn s12_2_row_20_build_id_mismatch_history_only() {
    use thala_domain::ids::BuildId;
    use thala_domain::job::{JobOutcome, JobResult, JobResultBinding};

    let fixture = fixture();
    let mut facts = fixture.facts.clone();
    let candidate = facts.candidates[0].clone();
    let plan_before = facts.plan.clone();
    let applicability_before = candidate_evidence_applicability(&facts, &candidate);
    let expected = BuildId::of_candidate(&candidate.identity);
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let unrelated_job_index = facts
        .jobs
        .iter()
        .position(|existing| existing.stage != stage.id)
        .expect("fixture has a separate job whose running state must remain unchanged");
    let unchanged_running_ref = launch_job(&mut facts, unrelated_job_index);
    let unchanged_running_job = facts
        .jobs
        .iter()
        .find(|existing| existing.r#ref == unchanged_running_ref)
        .unwrap()
        .clone();
    let before_attempt = assert_both_paths(&facts, &DeterministicFallback);
    let running_before = common::continue_step(&before_attempt)
        .trace
        .reconciled
        .running_current
        .clone();
    let mut job = facts.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from("row-20-unit-gate"),
        attempt: 1,
    };
    job.stage = stage.id.clone();
    job.persona = thala_domain::persona::Persona::Reviewer;
    job.agent_model = reviewer_model();
    job.input.candidate_input = Some(candidate.id.clone());
    job.input.expected_build = Some(expected);
    job.stage_contract_digest = stage.contract_digest();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "row-20-runtime".into(),
        pid: 420,
        process_start_time: 7,
        process_group_id: 420,
        nonce: "row-20-nonce".into(),
    };
    job.last_runtime_envelope = Some(envelope.clone());
    job.state = JobState::Terminal { collected: true };
    job.current = true;
    let job_ref = job.r#ref.clone();
    let bad_actual = BuildId(Digest::of("other-tree"));
    let result = JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: Some(bad_actual),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"target":"ignored"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(0),
    };
    job.input.expected_build = Some(expected);
    facts.jobs.push(job);
    facts.pending_results.push(result);
    let unit_evidence = facts
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap();
    unit_evidence.origin = job_ref.clone();
    let unit_evidence_id = unit_evidence.id.clone();
    let budget_id = "row-20-build-id-budget";
    add_claim_budget(&mut facts, budget_id);

    // Inspect the original accepted=true evidence before the both-path fixture writer projects
    // the BuildId-mismatched result into its persisted history-only representation.
    let raw_facts =
        thala_testkit::builders::normalize_placeholder_gate_sources(&facts, Some(&fixture.git));
    let raw_derivation =
        thala_domain::next_step::derive_next_step(&raw_facts, &fixture.git, &DeterministicFallback);
    let raw_step = common::continue_step(&raw_derivation);
    assert!(raw_step.trace.reconciled.history_only.contains(&(
        job_ref.clone(),
        vec![thala_domain::job::BindingMismatch::BuildId]
    )));
    assert!(!raw_step
        .trace
        .reconciled
        .applied_results
        .iter()
        .any(|applied| applied.binding.job == job_ref));
    assert!(matches!(
        raw_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));
    assert!(raw_step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("unit-gate")
                && job.attempt == 2
                && job.input.expected_build == Some(expected)
    )));
    assert!(raw_facts
        .evidence
        .iter()
        .any(|evidence| evidence.id == unit_evidence_id && evidence.accepted));

    let mut matching_build_facts = raw_facts.clone();
    matching_build_facts
        .pending_results
        .iter_mut()
        .find(|result| result.binding.job == job_ref)
        .expect("positive control has the same result binding")
        .binding
        .actual_build = Some(expected);
    let matching_build = thala_domain::next_step::derive_next_step(
        &matching_build_facts,
        &fixture.git,
        &DeterministicFallback,
    );
    let matching_build_step = common::continue_step(&matching_build);
    assert!(matching_build_step
        .trace
        .reconciled
        .applied_results
        .iter()
        .any(|applied| applied.binding.job == job_ref));
    assert!(matches!(
        matching_build_step
            .trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Satisfied { evidence }) if evidence == &unit_evidence_id
    ));

    let derivation = common::assert_paths(&facts, &fixture.git, &DeterministicFallback);
    let step = match derivation {
        Derivation::Continue(step) => step,
        Derivation::Close(closure) => {
            panic!("build-id mismatch fixture unexpectedly closed: {closure:?}")
        }
    };
    assert!(step.trace.reconciled.history_only.contains(&(
        job_ref.clone(),
        vec![thala_domain::job::BindingMismatch::BuildId]
    )));
    assert!(!step
        .trace
        .reconciled
        .applied_results
        .iter()
        .any(|applied| applied.binding.job == job_ref));
    assert_eq!(step.trace.reconciled.retry_counts.get(&stage.id), Some(&1));
    assert_eq!(step.trace.reconciled.running_current, running_before);
    assert!(facts
        .jobs
        .iter()
        .any(|existing| existing == &unchanged_running_job));
    assert_eq!(facts.plan, plan_before);
    assert_eq!(
        step.trace.reconciled.current_source,
        Some(candidate.id.clone())
    );
    assert_eq!(
        candidate_evidence_applicability(&facts, &candidate),
        applicability_before
    );
    assert!(matches!(
        step.trace
            .criteria
            .iter()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
            .map(|criterion| &criterion.verdict),
        Some(CriterionVerdict::Missing)
    ));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("unit-gate")
                && job.attempt == 2
                && job.input.expected_build == Some(expected)
    )));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage: producer_stage,
            reason: thala_domain::next_step::ProduceReason::SemanticRepair { failed_attempt },
            ..
        } if producer_stage == &stage.id && failed_attempt == &job_ref
    )));
}

#[test]
fn s12_2_row_21_gate_pin_downgrade_unflagged_is_plan_invalid() {
    // This validator fixture supplies the previous revision directly. Production ClaimFacts
    // carries only the current plan; store adopt_plan owns the previous-plan comparison (wp5-dev-06).
    let fixture = fixture();
    let current = fixture.facts.plan.clone().unwrap();
    let mut previous = current.clone();
    let unit = fixture
        .facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .clone();
    let mut newer = unit.clone();
    newer.revision = thala_domain::ids::GateRevision(2);
    previous
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == unit.id)
        .unwrap()
        .revision = newer.revision;
    let mut gates = fixture.facts.gates.clone();
    gates.push(newer.clone());
    let mut sources = fixture.facts.gate_sources.clone();
    sources.insert(
        newer.identity(),
        fixture.facts.merge_queue.current_tip.clone(),
    );
    let skills = match &fixture.facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => unreachable!(),
    };

    let errors = thala_domain::plan::validate_plan_against_gates(
        &current,
        Some(&previous),
        &gates,
        &sources,
        &|_| true,
        &skills,
        &fixture.facts.spec,
        &fixture.facts.workflow,
    )
    .unwrap_err();
    assert!(errors.contains(
        &thala_domain::plan::PlanValidationError::GatePinDowngradeUnflagged(
            thala_domain::plan::GatePin {
                gate: GateId::from("unit"),
                revision: unit.revision,
            }
        )
    ));

    // The domain cannot compare with the previous adopted plan (wp5-dev-06). Exercise the
    // independently enforceable ship-required maximum-revision rule through both derivation
    // paths, including the matrix's evidence and running-job columns.
    let mut ship_facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("row-21-ship-required-tree", "T0")
        .build();
    add_claim_budget(&mut ship_facts, "row-21-planner-budget");
    ship_facts.authorization.max_concurrent_jobs_global = 4;
    ship_facts
        .authorization
        .max_concurrent_jobs_per_subscription = 4;
    let source = ship_facts.candidates[0].clone();
    let plan_before = ship_facts.plan.clone();
    let evidence_before = candidate_evidence_applicability(&ship_facts, &source);
    let running = launch_job(&mut ship_facts, 0);
    let baseline = assert_both_paths(&ship_facts, &DeterministicFallback);
    let baseline_step = common::continue_step(&baseline);
    let current_source = baseline_step.trace.reconciled.current_source.clone();
    let running_current = baseline_step.trace.reconciled.running_current.clone();
    assert!(running_current.contains(&running));

    let unit = ship_facts
        .gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap();
    unit.ship_required = true;
    unit.implementation_paths = BTreeSet::from(["scripts/gates.sh".to_owned()]);
    let mut latest = unit.clone();
    latest.revision = thala_domain::ids::GateRevision(2);
    ship_facts.gate_sources.insert(
        latest.identity(),
        ship_facts.merge_queue.current_tip.clone(),
    );
    ship_facts.gates.push(latest.clone());

    let derivation = assert_both_paths(&ship_facts, &DeterministicFallback);
    let step = common::continue_step(&derivation);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        Producer::Stage {
            stage,
            input: thala_domain::plan::StageInput::Spec,
            ..
        } if stage == &StageId::from(StageId::PLANNING)
    )));
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from(StageId::PLANNING)
    )));
    assert!(step.actions().iter().all(|action| !matches!(
        action,
        NextAction::Blocked {
            reason: BlockedReason::DefinitionUnresolved(_)
        }
    )));
    assert_eq!(step.trace.reconciled.current_source, current_source);
    assert_eq!(step.trace.reconciled.running_current, running_current);
    assert_eq!(ship_facts.plan, plan_before);
    assert_eq!(
        candidate_evidence_applicability(&ship_facts, &source),
        evidence_before
    );

    let mut flagged = ship_facts.plan.as_ref().unwrap().clone();
    flagged.planning_risk.modifies_gate_infrastructure = true;
    assert_eq!(
        thala_domain::plan::validate_plan_against_gates(
            &flagged,
            None,
            &ship_facts.gates,
            &ship_facts.gate_sources,
            &|_| true,
            &match &ship_facts.snapshots[&SnapshotKind::SkillList].body {
                SnapshotBody::SkillList(list) => list.clone(),
                _ => unreachable!(),
            },
            &ship_facts.spec,
            &ship_facts.workflow,
        ),
        Ok(())
    );

    // Relative pin downgrade belongs to the store adoption boundary (wp5-dev-06). Exercise
    // that boundary with a non-ship-required gate so this is not the separate maximum-revision
    // defense tested above.
    let mut adoption_facts = ClaimFactsBuilder::development_m2().build();
    let mut adopted_v1 = adoption_facts.plan.clone().unwrap();
    let unit = adoption_facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("unit"))
        .unwrap()
        .clone();
    assert!(!unit.ship_required, "unit isolates the previous-plan rule");
    let mut unit_v2 = unit.clone();
    unit_v2.revision = thala_domain::ids::GateRevision(2);
    adoption_facts.gate_sources.insert(
        unit_v2.identity(),
        adoption_facts.merge_queue.current_tip.clone(),
    );
    adoption_facts.gates.push(unit_v2.clone());
    adopted_v1
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == unit.id)
        .unwrap()
        .revision = unit_v2.revision;
    adoption_facts.plan = Some(adopted_v1.clone());

    let mut downgraded_v2 = adopted_v1;
    downgraded_v2.revision += 1;
    downgraded_v2
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == unit.id)
        .unwrap()
        .revision = unit.revision;
    let adoption_error = adopt_plan_revision_and_reload(&adoption_facts, &downgraded_v2)
        .expect_err("store must reject a silent pin downgrade during adoption");
    let message = adoption_error.to_string();
    assert!(
        message.contains("GatePinDowngradeUnflagged"),
        "store rejection should identify the relative downgrade: {message}"
    );
}

fn append_archive_operation(
    facts: &mut ClaimFacts,
    git: &mut SimGit,
    tree: TreeId,
    work_diff: WorkDiffId,
    touched_paths: BTreeSet<String>,
) -> (
    thala_domain::ids::OperationId,
    thala_domain::git_operation::GitOperationResult,
) {
    use thala_domain::candidate::CandidateRefRecord;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::OperationId;
    use thala_domain::ports::GitOperationPort;

    let source = facts.candidates[0].clone();
    let source_tree = match &source.identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!("Archive fixture source is a Git candidate"),
    };
    let source_commit = git.commit(&[], source_tree.clone());
    let ref_operation_id = OperationId::from("wp7-archive-source-ref");
    let ref_name = format!("refs/thala/candidates/{}/{}", facts.claim.id, source.id);
    let mut ref_operation = GitOperation {
        id: ref_operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: Some(ExpectedResult::ResultTree(source_tree.clone())),
        ship_candidate: None,
        candidate: Some(source.id.clone()),
        child_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 1),
        result: None,
    };
    git.bind_operation_ref(&ref_operation_id, &ref_name);
    let ref_result = git
        .execute(&ref_operation)
        .expect("SimGit creates the source candidate ref");
    assert!(matches!(ref_result, GitOperationResult::Succeeded { .. }));
    ref_operation.result = Some(ref_result);
    facts.git_operations.push(ref_operation);
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: source.id.clone(),
        ref_name,
        created_by: ref_operation_id,
        recycled_by: None,
        retain_until_unix: None,
    });
    let operation_id = OperationId::from("wp7-archive-operation");
    let seq = Seq(facts.observed_seq.0 + 2);
    let mut operation = GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::Archive,
        expected_source: Some(source_commit),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        candidate: None,
        child_candidate: None,
        requested_seq: seq,
        result: None,
    };
    git.set_archive_tree_for_operation(&operation_id, tree, work_diff, touched_paths);
    let result = git
        .execute(&operation)
        .expect("SimGit returns a definitive Archive result");
    operation.result = Some(result.clone());
    facts.git_operations.push(operation);
    (operation_id, result)
}

fn add_archive_child(
    facts: &mut ClaimFacts,
    origin: CandidateOrigin,
    git: &mut SimGit,
) -> Candidate {
    use thala_domain::git_operation::GitOperationResult;
    use thala_domain::ids::{TreeId, WorkDiffId};
    use thala_domain::ports::GitHistoryPort;

    let source = facts.candidates[0].clone();
    let touched_paths = BTreeSet::from(["docs/renamed.md".to_owned()]);
    let (operation_id, result) = append_archive_operation(
        facts,
        git,
        TreeId::from("wp7-archive-tree"),
        WorkDiffId::from("wp7-archive-work-diff"),
        touched_paths.clone(),
    );
    let (receipt, completed_seq) = match result {
        GitOperationResult::Succeeded {
            archive: Some(receipt),
            completed_seq,
            ..
        } => (receipt, completed_seq),
        result => panic!("changed SimGit Archive tree must return an ArchiveReceipt: {result:?}"),
    };
    assert_eq!(git.tree_of(&receipt.commit), Some(receipt.tree.clone()));
    let base = match &source.identity {
        CandidateIdentity::Git { base, .. } => base.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let accepted = AcceptanceRecord::new(
        None,
        Some(operation_id),
        completed_seq,
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .expect("Archive acceptance is attributed to its git operation");
    let candidate = Candidate::new(
        source.claim.clone(),
        CandidateIdentity::Git {
            tree: receipt.tree,
            base,
            work_diff: receipt.work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id),
            origin,
        },
        Some(accepted),
    );
    facts
        .candidate_touched_paths
        .insert(candidate.id.clone(), receipt.touched_paths);
    facts.candidates.push(candidate.clone());
    candidate
}

fn add_archive_without_tree_change(facts: &mut ClaimFacts, git: &mut SimGit) {
    let source = facts.candidates[0].clone();
    let source_tree = match &source.identity {
        CandidateIdentity::Git { tree, .. } => tree.clone(),
        CandidateIdentity::Blob { .. } => unreachable!("Archive fixture source is a Git candidate"),
    };
    let (_, result) = append_archive_operation(
        facts,
        git,
        source_tree,
        WorkDiffId::from("wp7-unchanged-work-diff"),
        BTreeSet::new(),
    );
    assert!(matches!(
        result,
        thala_domain::git_operation::GitOperationResult::Succeeded { archive: None, .. }
    ));
}

fn archive_test_origin(
    kind: u8,
    parent: &thala_domain::ids::CandidateId,
    base: &str,
    builder: &JobRef,
) -> CandidateOrigin {
    match kind {
        0 => CandidateOrigin::Archive {
            from: parent.clone(),
        },
        1 => CandidateOrigin::Resync {
            from: parent.clone(),
            new_base: base.into(),
        },
        2 => CandidateOrigin::ConflictResolution {
            from: parent.clone(),
            ship_candidate: thala_domain::ids::ShipCandidateId::from("archive-counter-ship"),
        },
        _ => CandidateOrigin::JobOutput(builder.clone()),
    }
}

fn archive_property_projection(facts: &ClaimFacts, derivation: &Derivation) -> serde_json::Value {
    let step = common::continue_step(derivation);
    serde_json::to_value((
        facts.plan.clone(),
        step.trace.reconciled.current_source.clone(),
        step.trace.criteria.clone(),
        step.diagnostics.clone(),
        step.trace.reconciled.running_current.clone(),
    ))
    .unwrap()
}

fn add_admissible_unit_result(
    facts: &mut ClaimFacts,
    candidate: &Candidate,
    criterion: &str,
) -> bool {
    use thala_domain::evidence::evidence_admissible;
    use thala_domain::ids::BuildId;
    use thala_domain::job::{JobOutcome, JobResult, JobResultBinding};

    let evidence = facts
        .evidence
        .iter()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from(criterion))
        })
        .expect("fixture includes the criterion evidence")
        .clone();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap();
    let mut origin = facts.jobs[0].clone();
    origin.r#ref = evidence.origin.clone();
    origin.stage = stage.id.clone();
    origin.persona = thala_domain::persona::Persona::Reviewer;
    origin.agent_model = evidence.provenance.agent_model.clone();
    origin.stage_contract_digest = stage.contract_digest();
    origin.input.candidate_input = Some(candidate.id.clone());
    let build = BuildId::of_candidate(&candidate.identity);
    origin.input.expected_build = Some(build);
    origin.state = JobState::Terminal { collected: true };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "row-14-unit-origin-runtime".into(),
        pid: 42,
        process_start_time: 7,
        process_group_id: 42,
        nonce: "row-14-unit-origin".into(),
    };
    origin.last_runtime_envelope = Some(runtime.clone());
    let result = JobResult {
        binding: JobResultBinding {
            job: evidence.origin.clone(),
            stage_contract_digest: origin.stage_contract_digest,
            input_manifest_digest: origin.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: origin.agent_model.clone(),
            actual_build: Some(build),
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"fixture": true}),
        },
        used_skills: Vec::new(),
        result_seq: facts.observed_seq,
        terminal_exit: Some(0),
    };
    let acceptance = thala_domain::job::accept_job_result(&origin, &result);
    let admissible = evidence_admissible(
        &evidence,
        &origin,
        &[(result.clone(), acceptance)],
        &facts.gates,
        &facts.candidates,
    )
    .is_ok();
    facts.jobs.push(origin);
    facts.pending_results.push(result);
    admissible
}
