#![allow(dead_code, unused_imports)]
use super::*;
use crate::authorization::{AgentModel, ApiFallback, Authorization, IndependenceRequirement};
use crate::candidate::{
    candidate_ref_recyclable, candidate_ref_required, AcceptanceRecord, Candidate, CandidateChecks,
    CandidateIdentity, CandidateOrigin, CandidateRefRecord, CandidateRefRetainReason,
    ContentManifest, Lineage, Surface,
};
use crate::closure::Closure;
use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::evidence::{
    evidence_admissible, evidence_surfaces_complete, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict, Provenance,
};
use crate::gate::{bootstrap_gate_pins, gate_self_modification, ship_required_gate_ids, Gate};
use crate::ids::{
    AcceptanceCriterionId, BranchName, BuildId, CandidateId, ChildName, ClaimId, CommitId,
    DecisionId, DomainError, EvidenceId, GateId, GateRevision, JobId, OperationId, PlanId, RepoId,
    ReservationId, Seq, ShipCandidateId, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId,
    WorktreeId,
};
use crate::job::{
    accept_job_result, input_manifest_covers_stage, BindingMismatch, InputManifest, Job,
    JobOutcome, JobRef, JobResult, JobResultBinding, JobState, ResultAcceptance, RuntimeEnvelope,
    Shell,
};
use crate::persona::Persona;
use crate::plan::{
    resolve_required_skills, validate_plan_against_gates, validate_plan_review, GatePin, Plan,
    PlanTask, PlanValidationError, PlanningRisk, Stage, StageInput, StageOutput,
};
use crate::projection::independent_review_count;
use crate::ship_candidate::MergeStrategy;
use crate::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use crate::spec::{AcceptanceCriterion, JevTypedFields, Spec, VerificationKind};
use crate::workflow::Workflow;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn model(harness: &str, model: &str) -> AgentModel {
    AgentModel {
        harness: harness.to_owned(),
        model: model.to_owned(),
    }
}

pub(crate) fn valid_checks() -> CandidateChecks {
    CandidateChecks {
        commit_exists: true,
        lineage_ok: true,
        within_allowed_scope: true,
        branch_rules_ok: true,
        terminal_collected: true,
    }
}

pub(crate) fn job_ref() -> JobRef {
    JobRef {
        job: JobId("job".into()),
        attempt: 1,
    }
}

pub(crate) fn manifest(expected_build: Option<BuildId>) -> InputManifest {
    InputManifest {
        skill_list_digest: Digest([1; 32]),
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build,
        child_inputs: BTreeMap::new(),
    }
}

pub(crate) fn job(persona: Persona, expected_build: Option<BuildId>) -> Job {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "instance".into(),
        pid: 7,
        process_start_time: 8,
        process_group_id: 9,
        nonce: "nonce".into(),
    };
    Job {
        r#ref: job_ref(),
        claim: ClaimId("claim".into()),
        stage: StageId("build".into()),
        persona,
        agent_model: model("codex", "model-a"),
        shell: Shell::Bash,
        stage_contract_digest: Digest([2; 32]),
        input: manifest(expected_build),
        reservation: ReservationId("reservation".into()),
        generation: 1,
        state: JobState::Launched(envelope.clone()),
        last_runtime_envelope: Some(envelope),
        current: true,
    }
}

pub(crate) fn result(
    job: &Job,
    actual_build: Option<BuildId>,
    terminal_exit: Option<i32>,
) -> JobResult {
    JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "instance".into(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::Value::Null,
        },
        used_skills: Vec::new(),
        result_seq: Seq(2),
        terminal_exit,
    }
}

pub(crate) fn gate(id: &str, revision: u32, surfaces: &[Surface]) -> Gate {
    Gate {
        id: GateId(id.into()),
        revision: GateRevision(revision),
        how_to_execute: "run gate".into(),
        required_environment: "".into(),
        evidence_surfaces: surfaces.iter().copied().collect(),
        ship_required: false,
        implementation_paths: BTreeSet::new(),
    }
}

pub(crate) fn evidence(
    subject: EvidenceSubject,
    producer: EvidenceProducer,
    verdict: EvidenceVerdict,
    required_surfaces: BTreeMap<Surface, Digest>,
    persona: Persona,
    model_name: &str,
) -> Evidence {
    Evidence {
        id: EvidenceId("evidence".into()),
        claim: ClaimId("claim".into()),
        subject,
        producer,
        criteria: BTreeSet::new(),
        required_surfaces,
        verdict,
        origin: job_ref(),
        provenance: Provenance {
            agent_model: model("codex", model_name),
            persona,
            workflow_kind: crate::workflow::WorkflowKind::SatisfyUntilDone,
            candidate_origin: None,
        },
        freshness: None,
        accepted: false,
    }
}

pub(crate) fn skills(entries: Vec<SkillListEntry>) -> SkillListSnapshot {
    SkillListSnapshot {
        entries,
        scanned_seq: Seq(1),
        source: None,
    }
}

pub(crate) fn skill(name: &str, digest: Digest, validation: SkillValidation) -> SkillListEntry {
    SkillListEntry {
        name: name.into(),
        description: "skill".into(),
        digest,
        validation,
    }
}

pub(crate) fn spec(criteria: Vec<AcceptanceCriterion>) -> Spec {
    Spec {
        id: SpecId("spec".into()),
        version: 1,
        goal: "goal".into(),
        scope: "scope".into(),
        non_goals: Vec::new(),
        constraints: Vec::new(),
        acceptance_criteria: criteria,
        derived_from: None,
        jev_fields: JevTypedFields {
            task_class: None,
            sizing_inputs: None,
            uncertainty: None,
            candidate_context: None,
            agent_model_context: Vec::new(),
        },
    }
}

pub(crate) fn criterion(id: &str, gate: &str) -> AcceptanceCriterion {
    AcceptanceCriterion {
        id: AcceptanceCriterionId(id.into()),
        statement: "criterion".into(),
        verification: VerificationKind::MachineGate {
            gate: GateId(gate.into()),
        },
        gherkin: Vec::new(),
    }
}

pub(crate) fn workflow() -> Workflow {
    crate::workflow::test_satisfy_until_done()
}

pub(crate) fn plan(workflow: &Workflow, pins: Vec<GatePin>, stages: Vec<Stage>) -> Plan {
    Plan {
        id: PlanId("plan".into()),
        claim: ClaimId("claim".into()),
        revision: 1,
        spec_version: 1,
        workflow: workflow.identity(),
        stages,
        gate_pins: pins,
        acceptance_mapping: BTreeMap::new(),
        merge_strategy: MergeStrategy::MergeCommit,
        required_closing_operations: BTreeSet::new(),
        tasks: Vec::<PlanTask>::new(),
        planning_risk: PlanningRisk {
            sizing_not_green: false,
            planner_uncertainty: false,
            privileged_git_operation: false,
            modifies_gate_infrastructure: false,
            crosses_repo_or_domain: false,
        },
        skill_list_digest: Digest([3; 32]),
    }
}

pub(crate) fn workflow_stages() -> Vec<Stage> {
    vec![
        Stage {
            id: StageId("build".into()),
            persona: Persona::Builder,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Candidate],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        },
        Stage {
            id: StageId("review".into()),
            persona: Persona::Reviewer,
            inputs: vec![StageInput::CurrentCandidate],
            outputs: vec![StageOutput::Review],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        },
    ]
}

pub(crate) fn pin(gate: &Gate) -> GatePin {
    GatePin {
        gate: gate.id.clone(),
        revision: gate.revision,
    }
}

pub(crate) fn authorization(require_plan_review_on_risk: bool) -> Authorization {
    Authorization {
        version: 1,
        allowed_agent_models: Vec::new(),
        retry_limit: 1,
        adversarial_review_limit: 8,
        allowed_git_operations: BTreeSet::new(),
        api_fallback: ApiFallback::Forbidden,
        auto_adopt_judgment: BTreeMap::new(),
        independence: IndependenceRequirement::None,
        max_concurrent_jobs_global: 1,
        max_concurrent_jobs_per_subscription: 1,
        cancel_running_on_tighten: false,
        require_plan_review_on_risk,
        blocked_ask_after_secs: None,
        same_uid_opt_in: false,
        measurement_freeze: None,
        child_claim_allowance: None,
        expiry: None,
    }
}

pub(crate) fn worktree_record() -> WorktreeRecord {
    WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId("job@1".into()),
            job: job_ref(),
            claim: ClaimId("claim".into()),
            path: "/tmp/claim/job/1".into(),
            branch: None,
            temp_ref: None,
        },
        events: Vec::new(),
    }
}

pub(crate) fn candidate(accepted: bool) -> Candidate {
    Candidate::new(
        ClaimId("claim".into()),
        CandidateIdentity::Git {
            tree: TreeId::from("tree"),
            base: CommitId::from("base"),
            work_diff: WorkDiffId::from("diff"),
        },
        1,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        if accepted {
            Some(AcceptanceRecord::new(Some(job_ref()), None, Seq(1), valid_checks()).unwrap())
        } else {
            None
        },
    )
}

pub(crate) fn ship_candidate_for(candidate: &Candidate) -> crate::ship_candidate::ShipCandidate {
    crate::ship_candidate::ShipCandidate::new(
        ClaimId("claim".into()),
        candidate.id.clone(),
        crate::ship_candidate::TargetTip {
            repo: RepoId("repo".into()),
            branch: BranchName("main".into()),
            commit: CommitId::from("base"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("integration-tree"),
        None,
        Seq(5),
    )
}

pub(crate) fn candidate_ref(candidate: &Candidate) -> CandidateRefRecord {
    CandidateRefRecord {
        claim: candidate.claim.clone(),
        candidate: candidate.id.clone(),
        ref_name: format!("refs/thala/candidates/{}/{}", candidate.claim, candidate.id),
        created_by: OperationId("create-ref".into()),
        recycled_by: None,
        retain_until_unix: Some(100),
    }
}

pub(crate) fn closed_facts() -> crate::facts::ClaimFacts {
    let mut facts = crate::facts::tests::test_claim_facts();
    facts.claim.closure = Some(Closure::Reject {
        reason: crate::ids::NonEmptyString::new("closed").unwrap(),
        decided_by: DecisionId("decision".into()),
    });
    facts
}
