#![allow(unused_imports)]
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
    DecisionId, DomainError, EvidenceId, GateId, GateRevision, JobId, OperationId, PlanId,
    ReservationId, Seq, ShipCandidateId, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId,
    WorktreeId,
};
use crate::job::{
    accept_job_result, input_manifest_covers_stage, liveness, BindingMismatch, InputManifest, Job,
    JobOutcome, JobRef, JobResult, JobResultBinding, JobState, Liveness, LivenessReason,
    ResultAcceptance, RuntimeEnvelope, Shell,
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
use crate::worktree::m2_test_support::*;
use crate::worktree::*;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn m2_input_manifest_covers_stage_required_skill_digests_and_names() {
    let digest = Digest([5; 32]);
    let list = skills(vec![skill("named", digest, SkillValidation::Valid)]);
    let mut stage = workflow_stages().remove(0);
    stage.required_skill_names.insert("named".into());
    let covered = InputManifest {
        required_skill_digests: BTreeSet::from([digest]),
        ..manifest(None)
    };
    assert_eq!(input_manifest_covers_stage(&covered, &stage, &list), Ok(()));
    let missing = InputManifest {
        required_skill_digests: BTreeSet::new(),
        ..manifest(None)
    };
    assert!(matches!(
        input_manifest_covers_stage(&missing, &stage, &list),
        Err(DomainError::RequiredSkillMissing { .. })
    ));
}

#[test]
fn m2_accept_job_result_compares_build_identity_four_ways() {
    let expected = BuildId(Digest([6; 32]));
    let expected_job = job(Persona::Builder, Some(expected));
    assert_eq!(
        accept_job_result(&expected_job, &result(&expected_job, Some(expected), None)),
        ResultAcceptance::Applied
    );
    assert_eq!(
        accept_job_result(
            &expected_job,
            &result(&expected_job, Some(BuildId(Digest([7; 32]))), None)
        ),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
    assert_eq!(
        accept_job_result(&expected_job, &result(&expected_job, None, None)),
        ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
    );
    let no_expected = job(Persona::Planner, None);
    assert_eq!(
        accept_job_result(&no_expected, &result(&no_expected, None, None)),
        ResultAcceptance::Applied
    );
}

#[test]
fn m2_job_result_legacy_json_defaults_additive_build_and_exit_fields() {
    let current_job = job(Persona::Builder, None);
    let current = result(&current_job, None, None);
    let mut m1_json = serde_json::to_value(&current).unwrap();
    let binding = m1_json["binding"].as_object_mut().unwrap();
    binding.remove("actual_build");
    m1_json.as_object_mut().unwrap().remove("terminal_exit");

    let decoded: JobResult = serde_json::from_value(m1_json).unwrap();
    assert_eq!(decoded.binding.actual_build, None);
    assert_eq!(decoded.terminal_exit, None);
    let encoded = serde_json::to_value(decoded).unwrap();
    assert!(!encoded["binding"]
        .as_object()
        .unwrap()
        .contains_key("actual_build"));
    assert!(!encoded.as_object().unwrap().contains_key("terminal_exit"));
}

#[test]
fn m2_liveness_empty_current_instance_is_unknown() {
    let JobState::Launched(envelope) = job(Persona::Builder, None).state else {
        panic!("test job must be launched");
    };
    assert_eq!(liveness(&envelope, ""), Liveness::Unknown);
    assert_eq!(
        liveness(&envelope, "different-instance"),
        Liveness::Impossible(LivenessReason::DifferentRuntimeInstance)
    );
}

#[test]
fn s8_stage_contract_digest_unchanged_for_m1_stages() {
    let stage = Stage {
        id: StageId("build".into()),
        persona: Persona::Builder,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Candidate],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    };
    let old_stage = serde_json::json!({
        "id":"build", "persona":"builder", "inputs":["spec"],
        "outputs":["candidate"], "required_skill_digests":[]
    });
    assert_eq!(stage.contract_digest(), Digest::of(&old_stage));
}

#[test]
fn v4_input_manifest_digest_unchanged_when_expected_build_none() {
    let input = manifest(None);
    let old_input = serde_json::json!({
        "skill_list_digest":Digest([1;32]), "required_skill_digests":[],
        "seed_inputs":{}, "candidate_input":null,
        "ship_candidate_input":null, "memory_bundle":null
    });
    assert_eq!(input.digest(), Digest::of(&old_input));
    assert!(!serde_json::to_value(&input)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("expected_build"));
}

#[test]
fn m2_stage_required_skill_digests_retire_superseded_name_resolutions() {
    // §13.8 wp5-dev-13：名稱用最新清單解析；舊 digest 仍在清單者保留、不在清單且 stage 有名稱宣告者退休；
    // 無名稱宣告的 stage 保留全部明確 pin，消失的 pin 由 InputManifest::new fail-closed。
    use crate::digest::Digest;
    use crate::ids::{DomainError, Seq, StageId};
    use crate::job::{input_manifest_covers_stage, stage_required_skill_digests, InputManifest};
    use crate::persona::Persona;
    use crate::plan::{Stage, StageInput, StageOutput};
    use crate::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use std::collections::{BTreeMap, BTreeSet};

    fn list(entries: &[(&str, Digest)]) -> SkillListSnapshot {
        SkillListSnapshot {
            entries: entries
                .iter()
                .map(|(name, digest)| SkillListEntry {
                    name: (*name).to_owned(),
                    description: String::new(),
                    digest: *digest,
                    validation: SkillValidation::Valid,
                })
                .collect(),
            scanned_seq: Seq(1),
            source: None,
        }
    }
    fn stage(names: &[&str], digests: &[Digest]) -> Stage {
        Stage {
            id: StageId::from("planning"),
            persona: Persona::Planner,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Plan],
            required_skill_digests: digests.iter().copied().collect(),
            required_skill_names: names.iter().map(|name| (*name).to_owned()).collect(),
        }
    }
    fn manifest(list: &SkillListSnapshot, digests: BTreeSet<Digest>) -> InputManifest {
        InputManifest {
            skill_list_digest: list.list_digest(),
            required_skill_digests: digests,
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        }
    }

    let d1 = Digest::of(&"skill-x-v1");
    let d2 = Digest::of(&"skill-x-v2");
    let named = stage(&["x"], &[d1]);
    let adopted = list(&[("x", d1)]);
    let updated = list(&[("x", d2)]);
    let both_kept = list(&[("x", d2), ("x-previous", d1)]);

    // 採信當下：解析結果就是 d1。
    assert_eq!(
        stage_required_skill_digests(&named, &adopted).unwrap(),
        BTreeSet::from([d1])
    );
    // 自然情境：清單更新後 d1 消失 → 退休，新 job 只用 d2；manifest {d2} 可建立且涵蓋 stage。
    let required = stage_required_skill_digests(&named, &updated).unwrap();
    assert_eq!(required, BTreeSet::from([d2]));
    let launch = InputManifest::new(manifest(&updated, required.clone()), &updated).unwrap();
    assert!(input_manifest_covers_stage(&launch, &named, &updated).is_ok());
    assert!(matches!(
        input_manifest_covers_stage(&manifest(&updated, BTreeSet::new()), &named, &updated),
        Err(DomainError::RequiredSkillMissing { name }) if name == "x"
    ));
    // 清單仍保留舊 digest → 聯集 {d1, d2}。
    assert_eq!(
        stage_required_skill_digests(&named, &both_kept).unwrap(),
        BTreeSet::from([d1, d2])
    );
    // 無名稱宣告的 stage：明確 pin 一律保留，消失的 pin 由 InputManifest::new fail-closed。
    let pinned = stage(&[], &[d1]);
    let kept = stage_required_skill_digests(&pinned, &updated).unwrap();
    assert_eq!(kept, BTreeSet::from([d1]));
    assert!(matches!(
        InputManifest::new(manifest(&updated, kept), &updated),
        Err(DomainError::RequiredSkillMissing { .. })
    ));
    // 名稱解析失敗一律錯誤。
    assert!(matches!(
        stage_required_skill_digests(&named, &list(&[])),
        Err(DomainError::RequiredSkillUnresolved { name }) if name == "x"
    ));
}
