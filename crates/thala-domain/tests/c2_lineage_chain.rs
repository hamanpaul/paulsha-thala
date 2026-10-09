#[allow(dead_code)]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{continue_step, ensure_claim_budget};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord, Lineage,
    Surface,
};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, NotApplicableReason, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateIdentity};
use thala_domain::git_operation::{
    GitOperation, GitOperationKind, GitOperationResult, ResyncReceipt,
};
use thala_domain::ids::{
    AcceptanceCriterionId, CandidateId, CommitId, DecisionId, EvidenceId, GateId, GateRevision,
    JobId, OperationId, ReservationId, Seq, StageId, TreeId,
};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::next_step::{
    CriterionVerdict, DefinitionProblem, GitOperationIntent, NextAction, ProduceReason,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{AcceptanceProducer, GatePin, StageInput, StageOutput};
use thala_domain::ports::DeterministicFallback;
use thala_domain::ship_candidate::{approval_applicability, ApprovalApplicability, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::spec::{AcceptanceCriterion, VerificationKind};
use thala_domain::workflow::WorkflowKind;
use thala_testkit::builders::{
    assert_both_paths, assert_both_paths_with_git, reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::git_sim::SimGit;

fn development_facts() -> ClaimFacts {
    ClaimFactsBuilder::development_m2()
        .accepted_candidate("c2-s0-tree", "T0")
        .build()
}

fn simgit_with_source(facts: &ClaimFacts) -> (SimGit, CommitId) {
    let t0 = CommitId::from("T0");
    let mut git = SimGit::new();
    git.seed_branch_history(
        &facts.claim.repo,
        &facts.claim.target_branch,
        std::slice::from_ref(&t0),
    );
    let source = &facts.candidates[0];
    let CandidateIdentity::Git {
        tree,
        base,
        work_diff,
    } = &source.identity
    else {
        unreachable!("WP6 development candidate is Git-backed")
    };
    assert_eq!(base, &t0);
    let commit =
        git.commit_with_work_diff(std::slice::from_ref(&t0), tree.clone(), work_diff.clone());
    (git, commit)
}

fn advance_facts_and_git(facts: &mut ClaimFacts, git: &mut SimGit, tree: &str) -> CommitId {
    let tip = git.advance(&facts.claim.repo, &facts.claim.target_branch, tree);
    facts.merge_queue.current_tip = tip.clone();
    let previous = facts
        .snapshots
        .get(&SnapshotKind::GitTargetTip)
        .expect("development fixture has a target snapshot");
    let observed_seq = previous.observed_seq;
    let mut target = match previous.body.clone() {
        SnapshotBody::GitTargetTip(target) => target,
        _ => unreachable!("GitTargetTip snapshot carries its matching body"),
    };
    target.commit = tip.clone();
    facts.snapshots.insert(
        SnapshotKind::GitTargetTip,
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            observed_seq,
            SnapshotBody::GitTargetTip(target),
        )
        .expect("advanced target snapshot is valid"),
    );
    tip
}

fn resync_enabled(mut facts: ClaimFacts) -> ClaimFacts {
    facts
        .authorization
        .allowed_git_operations
        .insert(GitOperationKind::Resync);
    facts
}

fn add_source_candidate_ref(facts: &mut ClaimFacts, source_commit: &CommitId) {
    let candidate = facts.candidates[0].id.clone();
    let operation_id = OperationId::from("c2-source-candidate-ref");
    facts.git_operations.push(GitOperation {
        id: operation_id.clone(),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::CreateCandidateRef,
        expected_source: Some(source_commit.clone()),
        expected_target: None,
        strategy: None,
        expected_result: None,
        ship_candidate: None,
        requested_seq: Seq(facts.observed_seq.0 + 1),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: None,
            archive: None,
            completed_seq: Seq(facts.observed_seq.0 + 2),
        }),
    });
    facts.candidate_refs.push(CandidateRefRecord {
        claim: facts.claim.id.clone(),
        candidate: candidate.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", facts.claim.id, candidate),
        created_by: operation_id,
        recycled_by: None,
        retain_until_unix: None,
    });
}

fn add_resync_result(
    facts: &mut ClaimFacts,
    git: &mut SimGit,
    source_commit: &CommitId,
    new_base: &CommitId,
    suffix: &str,
) -> CandidateId {
    let parent = facts.candidates[0].clone();
    let CandidateIdentity::Git { work_diff, .. } = &parent.identity else {
        unreachable!("Resync parent is Git-backed")
    };
    let tree = TreeId::from(format!("c2-resync-tree-{suffix}"));
    let commit = git.commit_with_work_diff(
        std::slice::from_ref(new_base),
        tree.clone(),
        work_diff.clone(),
    );
    let touched = BTreeSet::from(["src/resynced.rs".to_owned()]);
    git.set_changed_paths(new_base, &commit, touched.clone());
    let operation_id = OperationId::from(format!("c2-resync-operation-{suffix}"));
    let completed_seq = Seq(facts.observed_seq.0 + 10);
    let receipt = ResyncReceipt {
        commit,
        tree: tree.clone(),
        work_diff: work_diff.clone(),
        touched_paths: touched.clone(),
    };
    let operation = GitOperation {
        id: operation_id.clone(),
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
        requested_seq: Seq(facts.observed_seq.0 + 9),
        result: Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: None,
            pr_number: None,
            resync: Some(receipt),
            archive: None,
            completed_seq,
        }),
    };
    let acceptance = AcceptanceRecord::new(
        None,
        Some(operation_id.clone()),
        completed_seq,
        parent
            .accepted
            .as_ref()
            .expect("source accepted")
            .checks
            .clone(),
    )
    .expect("Resync acceptance has exactly one operation source");
    let child = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree,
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
        Some(acceptance),
    );
    let child_id = child.id.clone();
    facts.candidates.push(child);
    facts
        .candidate_touched_paths
        .insert(child_id.clone(), touched);
    facts.git_operations.push(operation);
    child_id
}

fn add_gate(
    facts: &mut ClaimFacts,
    id: &str,
    surfaces: BTreeSet<Surface>,
    paths: BTreeSet<String>,
) -> GateIdentity {
    let gate = Gate {
        id: GateId::from(id),
        revision: GateRevision(1),
        how_to_execute: format!("run {id}"),
        required_environment: String::new(),
        evidence_surfaces: surfaces,
        ship_required: false,
        implementation_paths: paths,
    };
    let identity = gate.identity();
    facts
        .gate_sources
        .insert(identity, facts.merge_queue.current_tip.clone());
    facts.gates.push(gate);
    facts
        .gates
        .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    identity
}

fn add_spec_only_lint(facts: &mut ClaimFacts, with_base: bool) -> GateIdentity {
    let mut surfaces = BTreeSet::from([Surface::Spec]);
    if with_base {
        surfaces.insert(Surface::Base);
    }
    let identity = add_gate(facts, "lint", surfaces.clone(), BTreeSet::new());
    let criterion = AcceptanceCriterionId::from("AC-lint");
    facts.spec.acceptance_criteria.push(AcceptanceCriterion {
        id: criterion.clone(),
        statement: "lint gate passes".to_owned(),
        verification: VerificationKind::MachineGate {
            gate: GateId::from("lint"),
        },
        gherkin: Vec::new(),
    });
    let plan = facts.plan.as_mut().expect("development fixture has a plan");
    plan.gate_pins.push(GatePin {
        gate: GateId::from("lint"),
        revision: GateRevision(1),
    });
    plan.gate_pins
        .sort_by(|left, right| left.gate.cmp(&right.gate));
    let mut lint_stage = plan
        .stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .expect("development fixture has a unit gate stage")
        .clone();
    lint_stage.id = StageId::from("lint-gate");
    lint_stage.outputs = vec![StageOutput::Evidence {
        gate: GateId::from("lint"),
    }];
    plan.stages.push(lint_stage);
    plan.acceptance_mapping.insert(
        criterion.clone(),
        AcceptanceProducer::Stage(StageId::from("lint-gate")),
    );
    let spec_digest = facts.spec.content_digest();
    for evidence in &mut facts.evidence {
        if let Some(spec_surface) = evidence.required_surfaces.get_mut(&Surface::Spec) {
            *spec_surface = spec_digest;
        }
    }
    let candidate = &facts.candidates[0];
    let mut required_surfaces = BTreeMap::from([(Surface::Spec, spec_digest)]);
    if with_base {
        required_surfaces.insert(Surface::Base, Digest::of("T0"));
    }
    facts.evidence.push(Evidence {
        id: EvidenceId::from("c2-lint-evidence-s0"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate.id.clone()),
        producer: EvidenceProducer::Gate { identity },
        criteria: BTreeSet::from([criterion]),
        required_surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from("c2-lint-origin"),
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
    });
    identity
}

fn make_review_evidence_base_independent(facts: &mut ClaimFacts) {
    for evidence in &mut facts.evidence {
        if evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
        {
            evidence.required_surfaces.remove(&Surface::Base);
        }
    }
}

fn c2_resynced_fixture(
    add_lint: bool,
    lint_with_base: bool,
    suffix: &str,
) -> (ClaimFacts, SimGit, CandidateId) {
    let mut facts = resync_enabled(development_facts());
    make_review_evidence_base_independent(&mut facts);
    let source_id = facts.candidates[0].id.clone();
    facts
        .candidate_touched_paths
        .insert(source_id, BTreeSet::from(["src/app.rs".to_owned()]));
    if add_lint {
        add_spec_only_lint(&mut facts, lint_with_base);
    }
    let (mut git, source_commit) = simgit_with_source(&facts);
    add_source_candidate_ref(&mut facts, &source_commit);
    let target = advance_facts_and_git(&mut facts, &mut git, "c2-target-t1");
    let child = add_resync_result(&mut facts, &mut git, &source_commit, &target, suffix);
    ensure_claim_budget(&mut facts);
    (facts, git, child)
}

#[test]
fn c2_1311_target_advance_reruns_only_base_gates() {
    let mut facts = resync_enabled(development_facts());
    make_review_evidence_base_independent(&mut facts);
    facts.candidate_touched_paths.insert(
        facts.candidates[0].id.clone(),
        BTreeSet::from(["src/app.rs".into()]),
    );
    let (mut git, source_commit) = simgit_with_source(&facts);
    add_source_candidate_ref(&mut facts, &source_commit);
    let t1 = advance_facts_and_git(&mut facts, &mut git, "c2-target-t1");
    let before = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&before);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Resync { source, source_commit: actual, new_base })
            if source == &facts.candidates[0].id && actual == &source_commit && new_base.commit == t1
    )));

    let resynced_id = add_resync_result(&mut facts, &mut git, &source_commit, &t1, "1311");
    let after = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&after);
    assert!(step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage {
            stage,
            input: StageInput::CurrentCandidate,
            reason: ProduceReason::Resync { from, to },
        } if stage == &StageId::from("unit-gate")
            && from == &facts.candidates[0].id
            && to == &resynced_id
    )));
    assert!(!step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("review")
    )));
    assert!(facts.candidates[0]
        .accepted
        .as_ref()
        .unwrap()
        .by_job
        .is_some());
    assert!(facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == resynced_id)
        .unwrap()
        .accepted
        .as_ref()
        .unwrap()
        .by_operation
        .is_some());
}

#[test]
fn c2_1311_spec_only_gate_not_rerun_after_resync() {
    let (facts, git, child) = c2_resynced_fixture(true, false, "spec-only");
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-lint")
            && matches!(criterion.verdict, CriterionVerdict::Satisfied { .. })
    }));
    assert!(!step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("lint-gate")
    )));

    let (counter, counter_git, _) = c2_resynced_fixture(true, true, "spec-and-base");
    let counter_derivation =
        assert_both_paths_with_git(&counter, &counter_git, &DeterministicFallback);
    let counter_step = continue_step(&counter_derivation);
    assert!(counter_step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-lint")
            && matches!(criterion.verdict, CriterionVerdict::Missing)
    }));
    assert!(counter_step.trace.producers.iter().any(|producer| matches!(
        producer,
        thala_domain::next_step::Producer::Stage { stage, .. }
            if stage == &StageId::from("lint-gate")
    )));
    assert!(facts
        .candidates
        .iter()
        .any(|candidate| candidate.id == child));
}

#[test]
fn c2_1336_verify_on_resync_candidate_is_dispatchable() {
    let (facts, git, child_id) = c2_resynced_fixture(false, false, "1336");
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    let ready = step.actions().iter().find_map(|action| match action {
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate") => Some(job),
        _ => None,
    });
    let ready = ready.unwrap_or_else(|| {
        panic!("base-sensitive verify stage is dispatchable after Resync: {step:?}")
    });
    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child_id)
        .unwrap();
    assert_eq!(ready.input.candidate_input, Some(child_id.clone()));
    assert_eq!(
        ready.input.expected_build,
        Some(thala_domain::ids::BuildId::of_candidate(&child.identity))
    );
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: thala_domain::next_step::BlockedReason::AuthorizationInsufficient(
                GitOperationKind::Resync
            )
        }
    )));
}

#[test]
fn c2_1345_repair_base_is_resync_candidate() {
    let (mut facts, git, child_id) = c2_resynced_fixture(false, false, "1345");
    add_unit_gate_evidence(
        &mut facts,
        &child_id,
        "c2-unit-fail-s1",
        EvidenceVerdict::Fail {
            findings: vec![thala_domain::evidence::Finding {
                id: "unit-failed".to_owned(),
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            }],
        },
        true,
    );
    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(
        step.trace.producers.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::Producer::Stage {
                input: StageInput::CurrentCandidate,
                reason: ProduceReason::SemanticRepair { .. },
                ..
            }
        )),
        "{step:?}"
    );
    let ready = step.actions().iter().find_map(|action| match action {
        NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate") => Some(job),
        _ => None,
    });
    let ready = ready.expect("failed unit gate dispatches a repair attempt");
    assert_eq!(ready.input.candidate_input, Some(child_id));
}

#[test]
fn c2_1356_review_reused_by_lineage_integration_not() {
    // This fixture follows the current LINEAGE_REUSE = true selection in next_step.rs.
    // docs/m2-spec.md §13.1 marks that policy as awaiting the owner decision.
    let (mut facts, git, child_id) = c2_resynced_fixture(false, false, "1356");
    for evidence in &mut facts.evidence {
        if evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
        {
            evidence.required_surfaces.remove(&Surface::Base);
        }
    }
    let parent_id = facts.candidates[0].id.clone();
    let parent_work_diff = match &facts.candidates[0].identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let approval = FinalApproval {
        work_diff: parent_work_diff,
        spec_version: facts.spec.version,
        source_candidate: parent_id,
    };
    facts.decisions.push(Decision {
        id: DecisionId::from("c2-1356-final-approval"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(approval.clone()),
        seq: Seq(facts.observed_seq.0 + 20),
    });
    let child = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == child_id)
        .unwrap();
    assert!(matches!(
        approval_applicability(
            &approval,
            child,
            &facts.candidates,
            facts.spec.version,
            Ok(()),
        ),
        ApprovalApplicability::ReusableByLineage { .. }
    ));

    let derivation = assert_both_paths_with_git(&facts, &git, &DeterministicFallback);
    let step = continue_step(&derivation);
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-2")
            && matches!(criterion.verdict, CriterionVerdict::Satisfied { .. })
    }));
    assert!(step.trace.criteria.iter().any(|criterion| {
        criterion.id == AcceptanceCriterionId::from("AC-3")
            && matches!(criterion.verdict, CriterionVerdict::Missing)
    }));
    assert!(facts
        .decisions
        .iter()
        .any(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_))));
}

fn add_unit_gate_evidence(
    facts: &mut ClaimFacts,
    candidate_id: &CandidateId,
    evidence_id: &str,
    verdict: EvidenceVerdict,
    accepted: bool,
) -> EvidenceId {
    let candidate = facts
        .candidates
        .iter()
        .find(|candidate| &candidate.id == candidate_id)
        .expect("evidence candidate exists")
        .clone();
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .clone();
    let unit_pin = plan
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap();
    let job_ref = JobRef {
        job: JobId::from(format!("origin-{evidence_id}")),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: format!("runtime-{evidence_id}"),
        pid: 500,
        process_start_time: 501,
        process_group_id: 502,
        nonce: format!("nonce-{evidence_id}"),
    };
    let expected_build = thala_domain::ids::BuildId::of_candidate(&candidate.identity);
    let input = InputManifest {
        skill_list_digest: plan.skill_list_digest,
        required_skill_digests: stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate_id.clone()),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected_build),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from(format!("reservation-{evidence_id}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: false,
    };
    facts.jobs.push(job);
    let evidence = Evidence {
        id: EvidenceId::from(evidence_id),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(candidate_id.clone()),
        producer: EvidenceProducer::Gate {
            identity: unit_pin.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-1")]),
        required_surfaces: candidate.surfaces(facts.spec.content_digest()).surfaces,
        verdict,
        origin: job_ref.clone(),
        provenance: Provenance {
            agent_model: reviewer_model(),
            persona: Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: Some(candidate.lineage.origin.clone()),
        },
        freshness: None,
        accepted,
    };
    let evidence = Evidence::new(evidence, Persona::Reviewer).expect("reviewer evidence origin");
    facts.evidence.push(evidence.clone());
    evidence.id
}

#[test]
fn c2_501_contract_identity_never_overwritten_by_evidence() {
    let mut facts = development_facts();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
    });
    let candidate = facts.candidates[0].id.clone();
    let evidence_id = add_unit_gate_evidence(
        &mut facts,
        &candidate,
        "c2-501-unit-pass",
        EvidenceVerdict::Pass,
        true,
    );
    let job = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == facts.evidence.last().unwrap().origin)
        .unwrap()
        .clone();
    let contract_before = job.stage_contract_digest;
    let input_before = job.input.digest();
    let skill_before = job.input.skill_list_digest;
    assert_ne!(evidence_id.to_string(), contract_before.to_string());
    assert_ne!(evidence_id.to_string(), input_before.to_string());
    assert_ne!(evidence_id.to_string(), skill_before.to_string());
    assert_both_paths(&facts, &DeterministicFallback);
    let still_bound = facts
        .jobs
        .iter()
        .find(|value| value.r#ref == job.r#ref)
        .unwrap();
    assert_eq!(still_bound.stage_contract_digest, contract_before);
    assert_eq!(still_bound.input.digest(), input_before);
    assert_eq!(still_bound.input.skill_list_digest, skill_before);

    let mut changed_pin = facts.clone();
    let plan = changed_pin.plan.as_mut().unwrap();
    let unit = plan
        .gate_pins
        .iter_mut()
        .find(|pin| pin.gate == GateId::from("unit"))
        .unwrap();
    unit.revision = GateRevision(2);
    let evidence = changed_pin
        .evidence
        .iter()
        .find(|evidence| evidence.id == evidence_id)
        .unwrap();
    let candidate = changed_pin.candidates[0].clone();
    assert!(matches!(
        evidence_applicability(
            evidence,
            &EvidenceSubject::Candidate(candidate.id.clone()),
            &candidate.surfaces(changed_pin.spec.content_digest()),
            &changed_pin
                .plan
                .as_ref()
                .unwrap()
                .gate_pins
                .iter()
                .map(GatePin::identity)
                .collect::<Vec<_>>(),
        ),
        Applicability::NotApplicable(NotApplicableReason::GateNotPinned(_))
    ));
    let changed = assert_both_paths(&changed_pin, &DeterministicFallback);
    assert!(!continue_step(&changed).trace.definitions.ok);
}

#[test]
fn c2_501_reviewer_launch_failure_causes_zero_churn() {
    let mut facts = development_facts();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-1"))
            && !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    let candidate = facts.candidates[0].id.clone();
    add_unit_gate_evidence(
        &mut facts,
        &candidate,
        "c2-501-successful-unit-evidence",
        EvidenceVerdict::Pass,
        true,
    );
    let plan = facts.plan.as_ref().unwrap();
    let review_stage = plan
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let review_job_ref = JobRef {
        job: JobId::from("c2-501-review-attempt"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "c2-501-review-runtime".into(),
        pid: 601,
        process_start_time: 602,
        process_group_id: 603,
        nonce: "c2-501-review-nonce".into(),
    };
    let review_candidate = facts.candidates[0].clone();
    let expected = thala_domain::ids::BuildId::of_candidate(&review_candidate.identity);
    let input = InputManifest {
        skill_list_digest: plan.skill_list_digest,
        required_skill_digests: review_stage.required_skill_digests.clone(),
        seed_inputs: BTreeMap::new(),
        candidate_input: Some(candidate),
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: Some(expected),
    };
    let review_job = Job {
        r#ref: review_job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: review_stage.id.clone(),
        persona: Persona::Reviewer,
        agent_model: reviewer_model(),
        shell: Shell::Bash,
        stage_contract_digest: review_stage.contract_digest(),
        input: input.clone(),
        reservation: ReservationId::from("c2-501-review-reservation"),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(runtime.clone()),
        current: true,
    };
    facts.jobs.push(review_job.clone());
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: review_job_ref,
            stage_contract_digest: review_job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: review_job.agent_model,
            actual_build: Some(expected),
        },
        outcome: JobOutcome::Failed(FailureClass::ExecutorConfig),
        used_skills: Vec::new(),
        result_seq: Seq(facts.observed_seq.0 + 1),
        terminal_exit: Some(1),
    });

    let mut failed_evidence = facts.clone();
    let evidence = failed_evidence
        .evidence
        .iter_mut()
        .find(|evidence| {
            evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        })
        .unwrap();
    evidence.verdict = EvidenceVerdict::Fail {
        findings: Vec::new(),
    };
    let before = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == review_job.r#ref)
        .unwrap();
    let contract = (
        before.stage_contract_digest,
        before.input.digest(),
        before.input.skill_list_digest,
    );
    let _ = assert_both_paths(&failed_evidence, &DeterministicFallback);
    let after = failed_evidence
        .jobs
        .iter()
        .find(|job| job.r#ref == review_job.r#ref)
        .unwrap();
    assert_eq!(
        (
            after.stage_contract_digest,
            after.input.digest(),
            after.input.skill_list_digest
        ),
        contract,
        "failed evidence must not overwrite immutable job contract fields"
    );

    let expected_evidence_count = facts.evidence.len();
    let mut diagnostic_count = None;
    for _ in 0..5 {
        let derivation = assert_both_paths(&facts, &DeterministicFallback);
        let step = continue_step(&derivation);
        assert!(step.trace.definitions.ok);
        assert!(step.trace.criteria.iter().any(|criterion| {
            criterion.id == AcceptanceCriterionId::from("AC-1")
                && matches!(criterion.verdict, CriterionVerdict::Satisfied { .. })
        }));
        assert!(!step
            .trace
            .definitions
            .problems
            .iter()
            .any(|problem| matches!(
                problem,
                DefinitionProblem::GatePinUnresolved
                    | DefinitionProblem::PlanStale
                    | DefinitionProblem::SpecStale
            )));
        let count = step.diagnostics.len();
        if let Some(previous) = diagnostic_count {
            assert_eq!(
                count, previous,
                "repeated derives keep diagnostic count stable"
            );
        }
        diagnostic_count = Some(count);
        assert_eq!(facts.evidence.len(), expected_evidence_count);
        assert!(
            step.actions().iter().any(|action| matches!(
                action,
                NextAction::ReadyJob(job) if job.stage == StageId::from("review")
            )),
            "reviewer failure must leave the review stage dispatchable: {step:?}"
        );
        assert!(!step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::Blocked { .. })));
    }
}

#[test]
fn c2_chain_ignores_persona_job_kind_and_stage() {
    let mut facts = development_facts();
    let baseline = assert_both_paths(&facts, &DeterministicFallback);
    let baseline = serde_json::to_vec(&baseline).unwrap();
    for evidence in &mut facts.evidence {
        evidence.provenance.persona = Persona::Planner;
        evidence.provenance.workflow_kind = WorkflowKind::ClassifyChildren;
        evidence.provenance.candidate_origin = Some(CandidateOrigin::Imported);
    }
    for job in &mut facts.jobs {
        job.stage = StageId::from("arbitrary-stage");
    }
    let varied = assert_both_paths(&facts, &DeterministicFallback);
    assert_eq!(serde_json::to_vec(&varied).unwrap(), baseline);
}
