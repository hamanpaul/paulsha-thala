mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use proptest::prelude::*;
use std::collections::BTreeSet;
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::gate::{ship_required_gate_ids, Gate};
use thala_domain::ids::{
    AcceptanceCriterionId, DecisionId, DomainError, EvidenceId, GateId, GateRevision, JobId, Seq,
    StageId, TreeId,
};
use thala_domain::job::{
    input_manifest_covers_stage, stage_required_skill_digests,
    stage_required_skill_digests_with_adopted, InputManifest, JobRef,
};
use thala_domain::next_step::{BlockedReason, GitOperationIntent, NextAction};
use thala_domain::persona::Persona;
use thala_domain::plan::{validate_plan_against_gates, GatePin, PlanValidationError};
use thala_domain::ship_candidate::{
    ship_eligibility, MergeStrategy, ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{
    assert_both_paths_with_plan_validation_error, assert_both_paths_with_snapshot_history,
    reviewer_model, ClaimFactsBuilder,
};
use thala_testkit::judgment_stub::JudgmentStub;

fn invalid_skill_list(digest: Digest) -> SkillListSnapshot {
    SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "fixture-skill".into(),
            description: "fixture invalid skill".into(),
            digest,
            validation: SkillValidation::Invalid {
                reason: "parse error".into(),
            },
        }],
        scanned_seq: Seq(101),
        source: None,
    }
}

fn facts_for_current_skill_list(facts: &mut thala_domain::facts::ClaimFacts, digest: Digest) {
    // ClaimFacts holds one snapshot per kind; the separate prior job assertion preserves the
    // original manifest while this store projection can only reference the current snapshot.
    for job in &mut facts.jobs {
        job.input.skill_list_digest = digest;
    }
}

#[test]
fn s9_skill_pinning() {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    let original_job = fixture.facts.jobs[0].clone();
    let absent = Digest::of("required-but-absent");
    let list = match &fixture.facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => panic!("skill-list snapshot has a skill-list body"),
    };
    let manifest = InputManifest {
        skill_list_digest: list.list_digest(),
        required_skill_digests: BTreeSet::from([absent]),
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,

        expected_build: None,
        child_inputs: Default::default(),
    };
    assert!(matches!(
        InputManifest::new(manifest, &list),
        Err(DomainError::RequiredSkillMissing { .. })
    ));

    let old_skill_digest = Digest::of("required-skill-before-update");
    let new_skill_digest = Digest::of("required-skill-after-update");
    let old_list = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "fixture-skill".into(),
            description: "pinned skill before update".into(),
            digest: old_skill_digest,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(101),
        source: None,
    };
    let old_list_digest = old_list.list_digest();
    let mut old_manifest = original_job.input.clone();
    old_manifest.skill_list_digest = old_list_digest;
    old_manifest.required_skill_digests = BTreeSet::from([old_skill_digest]);
    let old_manifest = InputManifest::new(old_manifest, &old_list).unwrap();

    fixture.facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            old_list.scanned_seq,
            SnapshotBody::SkillList(old_list.clone()),
        )
        .unwrap(),
    );
    fixture.facts.plan.as_mut().unwrap().skill_list_digest = old_list_digest;
    fixture.facts.jobs[0].input = old_manifest.clone();
    let pinned_old_job = fixture.facts.jobs[0].clone();

    let new_list = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "fixture-skill".into(),
            description: "pinned skill after update".into(),
            digest: new_skill_digest,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(102),
        source: None,
    };
    let mut new_manifest = pinned_old_job.input.clone();
    new_manifest.skill_list_digest = new_list.list_digest();
    new_manifest.required_skill_digests = BTreeSet::from([new_skill_digest]);
    let new_manifest = InputManifest::new(new_manifest, &new_list).unwrap();
    assert_eq!(old_list.entries[0].name, new_list.entries[0].name);
    assert_ne!(old_skill_digest, new_skill_digest);
    assert_eq!(
        old_manifest.required_skill_digests,
        BTreeSet::from([old_skill_digest])
    );
    assert_eq!(
        new_manifest.required_skill_digests,
        BTreeSet::from([new_skill_digest])
    );
    assert_ne!(
        old_manifest.digest(),
        new_manifest.digest(),
        "a changed required skill digest changes the pinned input manifest"
    );

    let snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        new_list.scanned_seq,
        SnapshotBody::SkillList(new_list.clone()),
    )
    .unwrap();
    fixture
        .facts
        .snapshots
        .insert(SnapshotKind::SkillList, snapshot);
    let plan = fixture.facts.plan.as_mut().unwrap();
    plan.skill_list_digest = new_list.list_digest();
    plan.stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .required_skill_digests
        .insert(new_skill_digest);
    fixture.facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-1"))
    });
    assert_eq!(fixture.facts.jobs[0], pinned_old_job);
    assert_eq!(fixture.facts.jobs[0].input.digest(), old_manifest.digest());
    let mut roundtrip_facts = fixture.facts.clone();
    facts_for_current_skill_list(&mut roundtrip_facts, new_list.list_digest());
    let derivation = assert_paths(&roundtrip_facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::ReadyJob(job)
            if job.stage == StageId::from("unit-gate")
                && job.input.skill_list_digest == new_list.list_digest()
                && job.input.required_skill_digests.contains(&new_skill_digest)
    )));
}

#[test]
fn s9_launch_time_skill_list_readable_by_digest() {
    let mut fixture = fixture();
    let launch_snapshot = fixture.facts.snapshots[&SnapshotKind::SkillList].clone();
    let launch_list = fixture_skill_list(&fixture.facts);
    let launch_digest = launch_list.list_digest();
    assert_eq!(fixture.facts.jobs[0].input.skill_list_digest, launch_digest);

    let current_list = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "refreshed-fixture-skill".into(),
            description: "skill scan after launch".into(),
            digest: Digest::of("refreshed-fixture-skill-content"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(launch_list.scanned_seq.0 + 1),
        source: None,
    };
    let current_digest = current_list.list_digest();
    fixture.facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            current_list.scanned_seq,
            SnapshotBody::SkillList(current_list.clone()),
        )
        .unwrap(),
    );

    let derivation = assert_both_paths_with_snapshot_history(
        &fixture.facts,
        std::slice::from_ref(&launch_snapshot),
        &JudgmentStub::unavailable(),
    );
    assert!(matches!(
        derivation,
        thala_domain::next_step::Derivation::Continue(_)
    ));
    assert_eq!(fixture.facts.jobs[0].input.skill_list_digest, launch_digest);
    assert_ne!(launch_digest, current_digest);
    assert_eq!(
        match &launch_snapshot.body {
            SnapshotBody::SkillList(list) => list.list_digest(),
            _ => unreachable!(),
        },
        launch_digest
    );
    assert_eq!(
        thala_testkit::builders::load_skill_list_by_digest_for_test(
            &fixture.facts,
            std::slice::from_ref(&launch_snapshot),
            &launch_digest,
        )
        .expect("load historical skill-list snapshot by the persisted job digest"),
        match &launch_snapshot.body {
            SnapshotBody::SkillList(list) => Some(list.clone()),
            _ => unreachable!(),
        }
    );
    assert_eq!(
        thala_testkit::builders::load_skill_list_by_digest_for_test(
            &fixture.facts,
            std::slice::from_ref(&launch_snapshot),
            &Digest::of("unknown-historical-skill-list"),
        )
        .expect("unknown skill-list digest lookup succeeds without a match"),
        None
    );
}

#[test]
fn s9_required_skill_invalid_rejected() {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    let digest = Digest::of("invalid-required-skill");
    let list = invalid_skill_list(digest);
    let invalid_list_digest = list.list_digest();
    assert_eq!(list.list_digest(), invalid_list_digest);
    let mut valid_list = list.clone();
    valid_list.entries[0].validation = SkillValidation::Valid;
    assert_ne!(invalid_list_digest, valid_list.list_digest());
    let manifest = InputManifest {
        skill_list_digest: invalid_list_digest,
        required_skill_digests: BTreeSet::from([digest]),
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,

        expected_build: None,
        child_inputs: Default::default(),
    };
    assert!(matches!(
        InputManifest::new(manifest, &list),
        Err(DomainError::RequiredSkillInvalid { name, .. }) if name == "fixture-skill"
    ));
    fixture.facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            list.scanned_seq,
            SnapshotBody::SkillList(list.clone()),
        )
        .unwrap(),
    );
    let plan = fixture.facts.plan.as_mut().unwrap();
    plan.skill_list_digest = invalid_list_digest;
    plan.stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .required_skill_digests
        .insert(digest);
    fixture.facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-1"))
    });
    let mut roundtrip_facts = fixture.facts.clone();
    facts_for_current_skill_list(&mut roundtrip_facts, invalid_list_digest);
    let derivation = assert_paths(&roundtrip_facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(continue_step(&derivation)
        .actions()
        .iter()
        .any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::RequiredSkillInvalid { name }
            } if name == "fixture-skill"
        )));
    assert!(continue_step(&derivation)
        .actions()
        .iter()
        .all(|action| !matches!(action, NextAction::ReadyJob(_))));
}

#[test]
fn s9_5_ship_gate_evidence_is_authority_not_skill() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let ship = development_ship_candidate(&facts);
    facts.ship_candidates.push(ship.clone());
    let criteria = satisfied_criteria(&facts);
    let skill = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(list) => list.entries.first(),
            _ => None,
        })
        .expect("development fixture includes the conventions skill");
    assert_eq!(skill.name, "paulsha-conventions");
    let (skill_name, skill_digest) = (skill.name.clone(), skill.digest);
    add_used_skill_result(&mut facts, skill_name.clone(), skill_digest);
    let derivation =
        thala_testkit::builders::assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = common::continue_step(&derivation);
    assert_eq!(step.trace.reconciled.active_ship, Some(ship.clone()));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::GitOperation(GitOperationIntent::Merge(_))
    )));

    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("ship-gate derivation retains its candidate");
    assert_eq!(active_ship, &ship);
    let without_gate_evidence =
        ship_eligibility(&facts, active_ship, "source-commit".into(), &criteria);
    let persisted = thala_testkit::builders::persist_claim_facts_for_test(&facts)
        .expect("persist ship candidate and failed gate-evidence facts");
    let persisted_ship = persisted
        .ship_candidates
        .iter()
        .find(|candidate| candidate.id == ship.id)
        .expect("SQLite projection retains the active ship candidate");
    assert_eq!(
        ship_eligibility(
            &persisted,
            persisted_ship,
            "source-commit".into(),
            &criteria
        ),
        without_gate_evidence,
        "SQLite reload preserves the concrete ship blockers"
    );
    assert!(matches!(
        without_gate_evidence,
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                && blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
                && blockers.contains(&ShipBlocker::IntegrationEvidenceMissing(
                    facts.plan.as_ref().unwrap().gate_pins.iter()
                        .find(|pin| pin.gate == GateId::from("integration")).unwrap().identity()
                ))
                && blockers.contains(&ShipBlocker::ApprovalMissing)
                && !blockers.iter().any(|blocker| matches!(blocker, ShipBlocker::CriterionNotSatisfied(_)))
    ));
    assert_eq!(
        facts.pending_results[0].used_skills,
        [(skill_name, skill_digest)]
    );

    let mut authorized = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree-positive", "T0")
        .build();
    authorized.merge_queue.is_head = true;
    authorized.merge_queue.position = Some(0);
    let authorized_ship = development_ship_candidate(&authorized);
    authorized.ship_candidates.push(authorized_ship.clone());
    let source = authorized.candidates[0].clone();
    authorized.candidate_touched_paths.insert(
        source.id.clone(),
        BTreeSet::from(["src/ship-gate-positive.rs".to_owned()]),
    );
    let work_diff = match &source.identity {
        thala_domain::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        thala_domain::candidate::CandidateIdentity::Blob { .. } => unreachable!(),
    };
    authorized.decisions.push(Decision {
        id: DecisionId::from("s9-ship-final-approval"),
        claim: Some(authorized.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff,
            spec_version: authorized.spec.version,
            source_candidate: source.id,
            ship_candidate_id: None,
        }),
        seq: Seq(authorized.observed_seq.0 + 1),
    });
    let gate_passes = ["conventions", "preflight-ci", "integration"]
        .map(|gate_id| development_ship_gate_evidence(&authorized, &authorized_ship, gate_id));
    authorized.evidence.extend(gate_passes);
    let derivation =
        thala_testkit::builders::assert_both_paths(&authorized, &JudgmentStub::unavailable());
    let step = common::continue_step(&derivation);
    assert_eq!(
        step.trace.reconciled.active_ship,
        Some(authorized_ship.clone())
    );
    assert!(
        step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Merge(binding))
                if binding.ship_candidate() == &authorized_ship.id
        )),
        "expected a merge action for the ship candidate, got {:?}",
        step.actions()
    );
    let criteria = satisfied_criteria(&authorized);
    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("authorized derivation retains its ship candidate");
    assert_eq!(active_ship, &authorized_ship);
    let eligibility = ship_eligibility(&authorized, active_ship, "source-commit".into(), &criteria);
    assert!(matches!(eligibility, ShipEligibility::Eligible(_)));
    let persisted = thala_testkit::builders::persist_claim_facts_for_test(&authorized)
        .expect("persist ship candidate, approval, and gate evidence");
    let persisted_ship = persisted
        .ship_candidates
        .iter()
        .find(|candidate| candidate.id == authorized_ship.id)
        .expect("SQLite projection retains the eligible ship candidate");
    assert_eq!(
        ship_eligibility(
            &persisted,
            persisted_ship,
            "source-commit".into(),
            &criteria
        ),
        eligibility,
        "SQLite reload preserves the concrete eligibility result"
    );
}

#[test]
fn s9_5_ship_gate_omitted_from_plan_is_plan_invalid() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let ship = development_ship_candidate(&facts);
    facts.ship_candidates.push(ship.clone());
    let mut plan = facts.plan.clone().unwrap();
    plan.gate_pins
        .retain(|pin| pin.gate != GateId::from("conventions"));
    facts.plan = Some(plan.clone());
    let derivation = assert_both_paths_with_plan_validation_error(
        &facts,
        PlanValidationError::ShipGateNotPinned(GateId::from("conventions")),
        &[PlanValidationError::AutomatedCriterionNotPinned(
            AcceptanceCriterionId::from("AC-4"),
        )],
        &JudgmentStub::unavailable(),
    );
    let step = continue_step(&derivation);
    assert!(step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("both derivation paths retain the ship candidate for invalid-plan reporting");
    assert_eq!(active_ship, &ship);
    assert!(matches!(
        ship_eligibility(
            &facts,
            active_ship,
            facts.merge_queue.current_tip.clone(),
            &satisfied_criteria(&facts),
        ),
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
    ));
    assert!(step.actions().iter().all(|action| !matches!(
        action,
        NextAction::GitOperation(thala_domain::next_step::GitOperationIntent::Merge(_))
    )));
}

#[test]
fn s9_5_ship_gate_without_pass_is_ineligible_even_if_criteria_satisfied() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let ship = development_ship_candidate(&facts);
    facts.ship_candidates.push(ship.clone());
    let derivation =
        thala_testkit::builders::assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = common::continue_step(&derivation);
    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("both derivation paths retain the ship candidate without gate passes");
    assert_eq!(active_ship, &ship);
    let criteria = satisfied_criteria(&facts);
    assert_eq!(criteria.len(), facts.spec.acceptance_criteria.len());

    assert!(matches!(
        ship_eligibility(&facts, active_ship, "source-commit".into(), &criteria),
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                && blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
    ));
}

#[test]
fn s9_5_ship_required_decided_by_latest_revision() {
    let mut turned_off_facts = ClaimFactsBuilder::development_m2().build();
    let mut conventions = turned_off_facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .clone();
    conventions.ship_required = true;
    turned_off_facts
        .gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .ship_required = true;
    let mut latest = conventions.clone();
    latest.revision = GateRevision(2);
    latest.ship_required = false;
    turned_off_facts.gate_sources.insert(
        latest.identity(),
        turned_off_facts.merge_queue.current_tip.clone(),
    );
    turned_off_facts.gates.push(latest);
    assert!(!ship_required_gate_ids(&turned_off_facts.gates).contains(&GateId::from("conventions")));
    let mut omitted = turned_off_facts.plan.clone().unwrap();
    omitted
        .gate_pins
        .retain(|pin| pin.gate != GateId::from("conventions"));
    let errors = validate_plan_against_gates(
        &omitted,
        None,
        &turned_off_facts.gates,
        &turned_off_facts.gate_sources,
        &|_| true,
        &fixture_skill_list(&turned_off_facts),
        &turned_off_facts.spec,
        &turned_off_facts.workflow,
    )
    .err()
    .unwrap_or_default();
    assert!(
        !errors.contains(&PlanValidationError::ShipGateNotPinned(GateId::from(
            "conventions"
        )))
    );

    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let ship = development_ship_candidate(&facts);
    facts.ship_candidates.push(ship.clone());
    let mut conventions = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .clone();
    conventions.ship_required = false;
    facts
        .gates
        .iter_mut()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .ship_required = false;
    let mut turned_on = conventions;
    turned_on.revision = GateRevision(2);
    turned_on.ship_required = true;
    facts
        .gate_sources
        .insert(turned_on.identity(), facts.merge_queue.current_tip.clone());
    facts.gates.push(turned_on.clone());
    assert!(ship_required_gate_ids(&facts.gates).contains(&GateId::from("conventions")));
    assert!(
        !facts
            .gates
            .iter()
            .find(|gate| gate.id == GateId::from("conventions") && gate.revision == GateRevision(1))
            .unwrap()
            .ship_required
    );
    assert!(turned_on.ship_required);
    let errors = validate_plan_against_gates(
        facts.plan.as_ref().unwrap(),
        None,
        &facts.gates,
        &facts.gate_sources,
        &|_| true,
        &fixture_skill_list(&facts),
        &facts.spec,
        &facts.workflow,
    )
    .unwrap_err();
    assert!(
        errors.contains(&PlanValidationError::GatePinDowngradeUnflagged(GatePin {
            gate: GateId::from("conventions"),
            revision: GateRevision(1),
        }))
    );

    let mut explicitly_flagged = facts.plan.as_ref().unwrap().clone();
    explicitly_flagged
        .planning_risk
        .modifies_gate_infrastructure = true;
    assert_eq!(
        validate_plan_against_gates(
            &explicitly_flagged,
            None,
            &facts.gates,
            &facts.gate_sources,
            &|_| true,
            &fixture_skill_list(&facts),
            &facts.spec,
            &facts.workflow,
        ),
        Ok(())
    );

    // Domain validates the latest ship-required revision immediately; previous-plan comparison
    // remains a store adopt_plan responsibility per wp5-dev-06.
    let current_plan = facts.plan.as_ref().unwrap().clone();
    let derivation =
        thala_testkit::builders::assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(continue_step(&derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
    let mut next = current_plan.clone();
    next.revision += 1;
    next.gate_pins
        .iter_mut()
        .find(|pin| pin.gate == GateId::from("conventions"))
        .unwrap()
        .revision = GateRevision(2);
    assert_eq!(
        validate_plan_against_gates(
            &next,
            None,
            &facts.gates,
            &facts.gate_sources,
            &|_| true,
            &fixture_skill_list(&facts),
            &facts.spec,
            &facts.workflow,
        ),
        Ok(())
    );

    let surfaces = ship
        .surfaces(&facts.candidates[0], facts.spec.content_digest())
        .surfaces;
    let current_pin = facts
        .plan
        .as_ref()
        .unwrap()
        .gate_pins
        .iter()
        .find(|pin| pin.gate == GateId::from("conventions"))
        .unwrap()
        .identity();
    let pinned_revision = facts
        .gates
        .iter()
        .find(|gate| gate.identity() == current_pin)
        .unwrap()
        .clone();
    let make_evidence = |gate: &Gate, id: &str| {
        Evidence::new(
            Evidence {
                id: id.into(),
                claim: facts.claim.id.clone(),
                subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
                producer: EvidenceProducer::Gate {
                    identity: gate.identity(),
                },
                criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-4")]),
                required_surfaces: surfaces.clone(),
                verdict: EvidenceVerdict::Pass,
                origin: JobRef {
                    job: JobId::from(format!("{id}-origin")),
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
        .unwrap()
    };
    facts
        .evidence
        .push(make_evidence(&turned_on, "s9-revision-2-pass"));
    let derivation =
        thala_testkit::builders::assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = common::continue_step(&derivation);
    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("revision-2 evidence derivation retains the ship candidate");
    assert_eq!(active_ship, &ship);
    let only_new_pin = ship_eligibility(
        &facts,
        active_ship,
        "source-commit".into(),
        &satisfied_criteria(&facts),
    );
    assert!(matches!(
        only_new_pin,
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
    ));
    facts
        .evidence
        .push(make_evidence(&pinned_revision, "s9-revision-1-pass"));
    let derivation =
        thala_testkit::builders::assert_both_paths(&facts, &JudgmentStub::unavailable());
    let step = common::continue_step(&derivation);
    let active_ship = step
        .trace
        .reconciled
        .active_ship
        .as_ref()
        .expect("current-pin evidence derivation retains the ship candidate");
    assert_eq!(active_ship, &ship);
    let current_pin_pass = ship_eligibility(
        &facts,
        active_ship,
        "source-commit".into(),
        &satisfied_criteria(&facts),
    );
    assert!(matches!(
        current_pin_pass,
        ShipEligibility::NotEligible(blockers)
            if !blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                && blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
    ));
}

#[test]
fn s9_m2_required_skill_names_resolve_to_digest() {
    let facts = ClaimFactsBuilder::development_m2().build();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap();
    let list = fixture_skill_list(&facts);

    let resolved = thala_domain::plan::resolve_required_skills(&stage.required_skill_names, &list)
        .expect("the development fixture resolves each named skill");
    assert_eq!(resolved, stage.required_skill_digests);
    assert_eq!(resolved.len(), 1);
    assert!(list.entries.iter().any(|entry| {
        stage.required_skill_names.contains(&entry.name) && resolved.contains(&entry.digest)
    }));
}

#[test]
fn s9_m2_input_manifest_must_cover_stage_required_skills() {
    let fixture = fixture();
    let list = fixture_skill_list(&fixture.facts);
    let mut stage = fixture
        .facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    stage.required_skill_names.insert("fixture-skill".into());
    let digest = Digest::of("fixture-skill-content");
    let digest_only = Digest::of("digest-only-required-skill");
    stage.required_skill_digests.insert(digest_only);
    let mut list = list;
    list.entries.push(SkillListEntry {
        name: "fixture-skill".into(),
        description: "required by this stage".into(),
        digest,
        validation: SkillValidation::Valid,
    });
    let mut manifest = fixture.facts.jobs[0].input.clone();
    manifest.skill_list_digest = list.list_digest();
    manifest.required_skill_digests = stage.required_skill_digests.clone();
    manifest.required_skill_digests.insert(digest);
    assert_eq!(
        input_manifest_covers_stage(&manifest, &stage, &list),
        Ok(())
    );

    manifest.required_skill_digests.remove(&digest);
    assert!(matches!(
        input_manifest_covers_stage(&manifest, &stage, &list),
        Err(DomainError::RequiredSkillMissing { .. })
    ));

    let mut explicit_pin_stage = stage.clone();
    explicit_pin_stage.required_skill_names.clear();
    manifest.required_skill_digests = BTreeSet::from([digest_only]);
    // §13.8 wp5-dev-13: a missing explicit digest remains fail-closed when no name declaration
    // can explain it as a superseded resolution.
    assert!(matches!(
        InputManifest::new(manifest.clone(), &list),
        Err(DomainError::RequiredSkillMissing { .. })
    ));
    manifest.required_skill_digests.clear();
    assert!(matches!(
        input_manifest_covers_stage(&manifest, &explicit_pin_stage, &list),
        Err(DomainError::RequiredSkillMissing { .. })
    ));

    let mut launch_facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("manifest-coverage-source", "T0")
        .build();
    let launch_stage = launch_facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("review"))
        .unwrap()
        .clone();
    let launch_list = fixture_skill_list(&launch_facts);
    let resolved = thala_domain::plan::resolve_required_skills(
        &launch_stage.required_skill_names,
        &launch_list,
    )
    .unwrap();
    assert_eq!(resolved, launch_stage.required_skill_digests);
    launch_facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });
    ensure_claim_budget(&mut launch_facts);
    let derivation =
        thala_testkit::builders::assert_both_paths(&launch_facts, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    let ready_review = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == StageId::from("review") => Some(job),
            _ => None,
        })
        .expect("valid named required skill allows the review stage to launch");
    assert_eq!(
        ready_review.input.skill_list_digest,
        launch_list.list_digest()
    );
    assert_eq!(ready_review.input.required_skill_digests, resolved);
    assert_eq!(
        input_manifest_covers_stage(&ready_review.input, &launch_stage, &launch_list),
        Ok(())
    );
}

#[test]
fn s9_skill_update_keeps_old_plan_valid_and_new_job_uses_new_digest() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("skill-update-source", "T0")
        .build();
    ensure_claim_budget(&mut facts);
    let original_snapshot = facts.snapshots[&SnapshotKind::SkillList].clone();
    let old_seq = original_snapshot.observed_seq;
    let new_seq = Seq(old_seq.0 + 1);
    let d1 = Digest::of("skill-x-v1");
    let d2 = Digest::of("skill-x-v2");
    let list1 = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x".into(),
            description: "skill x revision one".into(),
            digest: d1,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: old_seq,
        source: None,
    };
    let l1_digest = list1.list_digest();
    facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            old_seq,
            SnapshotBody::SkillList(list1.clone()),
        )
        .expect("L1 skill snapshot is valid"),
    );
    let review_stage_id = StageId::from("review");
    let review_stage = facts
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id == review_stage_id)
        .unwrap();
    review_stage.required_skill_names = BTreeSet::from(["x".to_owned()]);
    review_stage.required_skill_digests = BTreeSet::from([d1]);
    facts.plan.as_mut().unwrap().skill_list_digest = l1_digest;
    for job in &mut facts.jobs {
        job.input.skill_list_digest = l1_digest;
        job.input.required_skill_digests.insert(d1);
    }
    let old_job_ref = facts.jobs[0].r#ref.clone();
    facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&AcceptanceCriterionId::from("AC-2"))
    });

    let baseline = thala_testkit::builders::assert_both_paths(&facts, &JudgmentStub::unavailable());
    assert!(common::continue_step(&baseline).trace.definitions.ok);
    let l1_history = Snapshot::new(
        SnapshotKind::SkillList,
        old_seq,
        SnapshotBody::SkillList(list1),
    )
    .expect("the job's L1 skill-list snapshot remains readable");

    // §13.8 wp5-dev-13: use the natural update containing only x -> d2. The named resolution
    // retires absent d1 for this stage, so launch uses d2 while the old plan remains valid.
    let natural_list2 = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x".into(),
            description: "skill x revision two".into(),
            digest: d2,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: new_seq,
        source: None,
    };
    let review_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == review_stage_id)
        .unwrap();
    assert_eq!(
        review_stage.required_skill_digests,
        BTreeSet::from([d1]),
        "the accepted plan still pins the original d1"
    );
    assert_eq!(
        stage_required_skill_digests(review_stage, &natural_list2),
        Ok(BTreeSet::from([d2])),
        "wp5-dev-13 retires the superseded named digest from the launch manifest"
    );
    let list2 = natural_list2;
    let l2_digest = list2.list_digest();
    let mut natural_facts = facts.clone();
    natural_facts.observed_seq = new_seq;
    natural_facts.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            new_seq,
            SnapshotBody::SkillList(list2.clone()),
        )
        .expect("natural L2 skill snapshot is valid"),
    );
    let natural_derivation = thala_testkit::builders::assert_both_paths_with_snapshot_history(
        &natural_facts,
        std::slice::from_ref(&l1_history),
        &JudgmentStub::unavailable(),
    );
    let step = common::continue_step(&natural_derivation);
    assert!(step.trace.definitions.ok);
    assert!(!step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
    let ready_review = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::ReadyJob(job) if job.stage == review_stage_id => Some(job),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the review stage is not dispatched: {:?}", step.actions()));
    assert_eq!(ready_review.input.skill_list_digest, l2_digest);
    assert_eq!(
        ready_review.input.required_skill_digests,
        BTreeSet::from([d2])
    );
    assert_eq!(
        input_manifest_covers_stage(&ready_review.input, review_stage, &list2),
        Ok(())
    );
    let updated_review_stage = natural_facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == review_stage_id)
        .unwrap();
    assert_eq!(
        input_manifest_covers_stage(&ready_review.input, updated_review_stage, &list2),
        Ok(())
    );
    let old_job = natural_facts
        .jobs
        .iter()
        .find(|job| job.r#ref == old_job_ref)
        .expect("the old job remains in the SQLite round-trip fixture");
    assert_eq!(old_job.input.skill_list_digest, l1_digest);
    assert!(old_job.input.required_skill_digests.contains(&d1));
    assert!(old_job.current, "the existing L1 job remains current");

    let list2_without_x = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x-previous-revision".into(),
            description: "retained immutable skill x revision one".into(),
            digest: d1,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: new_seq,
        source: None,
    };
    let mut missing_skill = natural_facts.clone();
    missing_skill.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            new_seq,
            SnapshotBody::SkillList(list2_without_x),
        )
        .expect("skill-list snapshot without x is valid"),
    );
    let missing_derivation = thala_testkit::builders::assert_both_paths_with_snapshot_history(
        &missing_skill,
        std::slice::from_ref(&l1_history),
        &JudgmentStub::unavailable(),
    );
    let missing_step = common::continue_step(&missing_derivation);
    assert!(missing_step
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));

    let mut wrong_stage_digest = natural_facts.clone();
    let wrong_digest = Digest::of("skill-x-wrong-stage-pin");
    wrong_stage_digest
        .plan
        .as_mut()
        .unwrap()
        .stages
        .iter_mut()
        .find(|stage| stage.id == review_stage_id)
        .unwrap()
        .required_skill_digests = BTreeSet::from([wrong_digest]);
    wrong_stage_digest.observed_seq = old_seq;
    wrong_stage_digest.snapshots.insert(
        SnapshotKind::SkillList,
        Snapshot::new(
            SnapshotKind::SkillList,
            old_seq,
            SnapshotBody::SkillList(SkillListSnapshot {
                entries: vec![SkillListEntry {
                    name: "x".into(),
                    description: "skill x revision one".into(),
                    digest: d1,
                    validation: SkillValidation::Valid,
                }],
                scanned_seq: old_seq,
                source: None,
            }),
        )
        .expect("L1 skill snapshot is valid for the wrong-pin counterexample"),
    );
    let wrong_pin_derivation = thala_testkit::builders::assert_both_paths(
        &wrong_stage_digest,
        &JudgmentStub::unavailable(),
    );
    assert!(common::continue_step(&wrong_pin_derivation)
        .trace
        .definitions
        .problems
        .contains(&thala_domain::next_step::DefinitionProblem::PlanInvalid));
}

fn add_used_skill_result(
    facts: &mut thala_domain::facts::ClaimFacts,
    skill_name: String,
    skill_digest: Digest,
) {
    use thala_domain::job::{JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope};

    let mut job = facts.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from("s9-used-skill-job"),
        attempt: 1,
    };
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "s9-used-skill-runtime".into(),
        pid: 10,
        process_start_time: 1,
        process_group_id: 10,
        nonce: "s9-used-skill".into(),
    };
    job.state = JobState::Terminal { collected: true };
    job.last_runtime_envelope = Some(runtime.clone());
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: runtime.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: job.input.expected_build,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"skill_use": skill_name}),
        },
        used_skills: vec![(skill_name, skill_digest)],
        result_seq: facts.observed_seq,
        terminal_exit: Some(0),
    });
    facts.jobs.push(job);
}

fn fixture_skill_list(facts: &thala_domain::facts::ClaimFacts) -> SkillListSnapshot {
    match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => panic!("fixture skill-list snapshot has the matching body"),
    }
}

fn development_ship_candidate(facts: &thala_domain::facts::ClaimFacts) -> ShipCandidate {
    ShipCandidate::new(
        facts.claim.id.clone(),
        facts.candidates[0].id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("development-integration-tree"),
        None,
        Seq(facts.observed_seq.0 + 1),
    )
}

fn satisfied_criteria(
    facts: &thala_domain::facts::ClaimFacts,
) -> Vec<thala_domain::next_step::AcceptanceCriterionEvaluation> {
    facts
        .spec
        .acceptance_criteria
        .iter()
        .map(
            |criterion| thala_domain::next_step::AcceptanceCriterionEvaluation {
                id: criterion.id.clone(),
                verdict: thala_domain::next_step::CriterionVerdict::Satisfied {
                    evidence: EvidenceId::from("fixture-satisfied"),
                },
            },
        )
        .collect()
}

fn development_ship_gate_evidence(
    facts: &thala_domain::facts::ClaimFacts,
    ship: &ShipCandidate,
    gate_id: &str,
) -> Evidence {
    let gate = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from(gate_id))
        .expect("development fixture declares this ship gate");
    let evidence = Evidence {
        id: EvidenceId::from(format!("{gate_id}-ship-gate-pass")),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
        producer: EvidenceProducer::Gate {
            identity: gate.identity(),
        },
        criteria: BTreeSet::from([AcceptanceCriterionId::from(match gate_id {
            "conventions" => "AC-4",
            "preflight-ci" => "AC-5",
            "integration" => "AC-3",
            _ => unreachable!("development fixture gate has a criterion"),
        })]),
        required_surfaces: ship
            .surfaces(&facts.candidates[0], facts.spec.content_digest())
            .surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: JobRef {
            job: JobId::from(format!("{gate_id}-gate-job")),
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
    };
    Evidence::new(evidence, Persona::Reviewer).expect("gate pass fixture evidence is valid")
}

proptest! {
    #[test]
    fn s9_m3_without_adopted_list_matches_m2_behavior(
        required_digest_mask in any::<u8>(),
        required_name_mask in any::<u8>(),
        present_mask in any::<u8>(),
        invalid_mask in any::<u8>(),
    ) {
        let digests = [Digest::of("skill-alpha"), Digest::of("skill-beta"), Digest::of("explicit-pin")];
        let names = ["alpha", "beta"];
        let mut entries = Vec::new();
        for index in 0..2 {
            if present_mask & (1 << index) != 0 {
                entries.push(SkillListEntry {
                    name: names[index].into(),
                    description: format!("skill {}", names[index]),
                    digest: digests[index],
                    validation: if invalid_mask & (1 << index) != 0 {
                        SkillValidation::Invalid {
                            reason: "invalid fixture".into(),
                        }
                    } else {
                        SkillValidation::Valid
                    },
                });
            }
        }
        let list = SkillListSnapshot {
            entries,
            scanned_seq: Seq(1),
            source: None,
        };
        let stage = thala_domain::plan::Stage {
            id: StageId::from("review"),
            persona: Persona::Reviewer,
            inputs: vec![thala_domain::plan::StageInput::Spec],
            outputs: vec![thala_domain::plan::StageOutput::Review],
            required_skill_digests: (0..3)
                .filter(|index| required_digest_mask & (1 << index) != 0)
                .map(|index| digests[index])
                .collect(),
            required_skill_names: (0..2)
                .filter(|index| required_name_mask & (1 << index) != 0)
                .map(|index| names[index].into())
                .collect(),
        };

        prop_assert_eq!(
            stage_required_skill_digests_with_adopted(&stage, &list, None),
            stage_required_skill_digests(&stage, &list),
        );
    }
}

#[test]
fn s9_m3_name_resolution_retires_old_digest_with_adopted_list() {
    let old_digest = Digest::of("skill-x-v1");
    let new_digest = Digest::of("skill-x-v2");
    let old = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x".into(),
            description: "old".into(),
            digest: old_digest,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(1),
        source: None,
    };
    let latest = SkillListSnapshot {
        entries: vec![
            SkillListEntry {
                name: "x".into(),
                description: "new".into(),
                digest: new_digest,
                validation: SkillValidation::Valid,
            },
            SkillListEntry {
                name: "x-old".into(),
                description: "stale backup with a mismatched name".into(),
                digest: old_digest,
                validation: SkillValidation::Invalid {
                    reason: "名稱與目錄不一致".into(),
                },
            },
        ],
        scanned_seq: Seq(2),
        source: None,
    };
    let stage = thala_domain::plan::Stage {
        id: StageId::from("review"),
        persona: Persona::Reviewer,
        inputs: vec![thala_domain::plan::StageInput::Spec],
        outputs: vec![thala_domain::plan::StageOutput::Review],
        required_skill_digests: BTreeSet::from([old_digest]),
        required_skill_names: BTreeSet::from(["x".into()]),
    };
    let required = stage_required_skill_digests_with_adopted(&stage, &latest, Some(&old)).unwrap();
    assert_eq!(required, BTreeSet::from([new_digest]));
    let manifest = InputManifest {
        skill_list_digest: latest.list_digest(),
        required_skill_digests: required,
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: Default::default(),
    };
    assert!(InputManifest::new(manifest, &latest).is_ok());

    let explicit_digest = Digest::of("independent-explicit-pin");
    let mut latest_with_explicit = latest.clone();
    latest_with_explicit.entries.push(SkillListEntry {
        name: "explicit-skill".into(),
        description: "independently pinned".into(),
        digest: explicit_digest,
        validation: SkillValidation::Valid,
    });
    let stage_with_explicit = thala_domain::plan::Stage {
        required_skill_digests: BTreeSet::from([old_digest, explicit_digest]),
        ..stage
    };
    let required = stage_required_skill_digests_with_adopted(
        &stage_with_explicit,
        &latest_with_explicit,
        Some(&old),
    )
    .unwrap();
    assert_eq!(required, BTreeSet::from([new_digest, explicit_digest]));
    let manifest = InputManifest {
        skill_list_digest: latest_with_explicit.list_digest(),
        required_skill_digests: required,
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: Default::default(),
    };
    assert!(InputManifest::new(manifest, &latest_with_explicit).is_ok());
}

#[test]
fn s9_m3_explicit_pin_removed_fails_closed() {
    let old_named = Digest::of("skill-x-v1");
    let new_named = Digest::of("skill-x-v2");
    let explicit = Digest::of("explicit-pin-not-in-list");
    let adopted = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x".into(),
            description: "old".into(),
            digest: old_named,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(1),
        source: None,
    };
    let latest = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x".into(),
            description: "new".into(),
            digest: new_named,
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(2),
        source: None,
    };
    let stage = thala_domain::plan::Stage {
        id: StageId::from("review"),
        persona: Persona::Reviewer,
        inputs: vec![thala_domain::plan::StageInput::Spec],
        outputs: vec![thala_domain::plan::StageOutput::Review],
        required_skill_digests: BTreeSet::from([old_named, explicit]),
        required_skill_names: BTreeSet::from(["x".into()]),
    };
    let required =
        stage_required_skill_digests_with_adopted(&stage, &latest, Some(&adopted)).unwrap();
    assert_eq!(required, BTreeSet::from([new_named, explicit]));
    let manifest = InputManifest {
        skill_list_digest: latest.list_digest(),
        required_skill_digests: required,
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: Default::default(),
    };
    assert!(matches!(
        InputManifest::new(manifest, &latest),
        Err(DomainError::RequiredSkillMissing { .. })
    ));
}

#[test]
fn s9_wp1_r9_non_required_adopted_digest_is_preserved() {
    let x_v1 = Digest::of("x-v1");
    let x_v2 = Digest::of("x-v2");
    let b_db = Digest::of("b-db");
    let adopted = SkillListSnapshot {
        entries: vec![
            SkillListEntry {
                name: "x".into(),
                description: "adopted x".into(),
                digest: x_v1,
                validation: SkillValidation::Valid,
            },
            SkillListEntry {
                name: "b".into(),
                description: "adopted b".into(),
                digest: b_db,
                validation: SkillValidation::Valid,
            },
        ],
        scanned_seq: Seq(1),
        source: None,
    };
    let latest = SkillListSnapshot {
        entries: vec![
            SkillListEntry {
                name: "x".into(),
                description: "latest x".into(),
                digest: x_v2,
                validation: SkillValidation::Valid,
            },
            SkillListEntry {
                name: "b".into(),
                description: "latest b".into(),
                digest: b_db,
                validation: SkillValidation::Valid,
            },
        ],
        scanned_seq: Seq(2),
        source: None,
    };
    let stage = thala_domain::plan::Stage {
        id: StageId::from("review"),
        persona: Persona::Reviewer,
        inputs: vec![thala_domain::plan::StageInput::Spec],
        outputs: vec![thala_domain::plan::StageOutput::Review],
        required_skill_names: BTreeSet::from(["x".into()]),
        required_skill_digests: BTreeSet::from([x_v1, b_db]),
    };

    assert_eq!(
        stage_required_skill_digests_with_adopted(&stage, &latest, Some(&adopted)).unwrap(),
        BTreeSet::from([x_v2, b_db]),
    );
}
