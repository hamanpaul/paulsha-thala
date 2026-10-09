mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::BTreeSet;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::gate::ship_required_gate_ids;
use thala_domain::ids::{
    AcceptanceCriterionId, DomainError, EvidenceId, GateId, GateRevision, JobId, Seq, StageId,
    TreeId,
};
use thala_domain::job::{input_manifest_covers_stage, InputManifest, JobRef};
use thala_domain::next_step::{BlockedReason, NextAction};
use thala_domain::persona::Persona;
use thala_domain::plan::{validate_plan_against_gates, GatePin, PlanValidationError};
use thala_domain::ship_candidate::{
    ship_eligibility, MergeStrategy, ShipBlocker, ShipCandidate, ShipEligibility, TargetTip,
};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_testkit::builders::{reviewer_model, ClaimFactsBuilder};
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

    let without_gate_evidence = ship_eligibility(&facts, &ship, "source-commit".into(), &criteria);
    assert!(matches!(
        without_gate_evidence,
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                && blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
    ));

    facts.evidence.extend([
        development_ship_gate_evidence(&facts, &ship, "conventions"),
        development_ship_gate_evidence(&facts, &ship, "preflight-ci"),
    ]);
    let with_gate_evidence_but_no_skill_usage =
        ship_eligibility(&facts, &ship, "source-commit".into(), &criteria);
    assert!(matches!(
        with_gate_evidence_but_no_skill_usage,
        ShipEligibility::NotEligible(blockers)
            if !blockers.iter().any(|blocker| matches!(blocker, ShipBlocker::ShipGateNotPassed(_)))
    ));
}

#[test]
fn s9_5_ship_gate_omitted_from_plan_is_plan_invalid() {
    let facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let mut plan = facts.plan.clone().unwrap();
    plan.gate_pins
        .retain(|pin| pin.gate != GateId::from("conventions"));
    let skills = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(list) => list.clone(),
        _ => unreachable!(),
    };

    let errors = validate_plan_against_gates(
        &plan,
        None,
        &facts.gates,
        &facts.gate_sources,
        &|_| true,
        &skills,
        &facts.spec,
        &facts.workflow,
    )
    .unwrap_err();
    assert!(
        errors.contains(&PlanValidationError::ShipGateNotPinned(GateId::from(
            "conventions"
        )))
    );
}

#[test]
fn s9_5_ship_gate_without_pass_is_ineligible_even_if_criteria_satisfied() {
    let facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let ship = development_ship_candidate(&facts);
    let criteria = satisfied_criteria(&facts);
    assert_eq!(criteria.len(), facts.spec.acceptance_criteria.len());

    assert!(matches!(
        ship_eligibility(&facts, &ship, "source-commit".into(), &criteria),
        ShipEligibility::NotEligible(blockers)
            if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("conventions")))
                && blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("preflight-ci")))
    ));
}

#[test]
fn s9_5_ship_required_decided_by_latest_revision() {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("ship-source-tree", "T0")
        .build();
    let mut conventions = facts
        .gates
        .iter()
        .find(|gate| gate.id == GateId::from("conventions"))
        .unwrap()
        .clone();
    conventions.revision = GateRevision(2);
    conventions.ship_required = false;
    let identity = conventions.identity();
    facts
        .gate_sources
        .insert(identity, facts.merge_queue.current_tip.clone());
    facts.gates.push(conventions.clone());
    assert!(!ship_required_gate_ids(&facts.gates).contains(&GateId::from("conventions")));
    assert_eq!(
        validate_plan_against_gates(
            facts.plan.as_ref().unwrap(),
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

    let mut turned_on = conventions;
    turned_on.ship_required = true;
    let identity = turned_on.identity();
    facts
        .gate_sources
        .insert(identity, facts.merge_queue.current_tip.clone());
    facts.gates.pop();
    facts.gates.push(turned_on.clone());
    assert!(ship_required_gate_ids(&facts.gates).contains(&GateId::from("conventions")));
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
    let mut list = list;
    list.entries.push(SkillListEntry {
        name: "fixture-skill".into(),
        description: "required by this stage".into(),
        digest,
        validation: SkillValidation::Valid,
    });
    let mut manifest = fixture.facts.jobs[0].input.clone();
    manifest.skill_list_digest = list.list_digest();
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
        criteria: BTreeSet::from([AcceptanceCriterionId::from(if gate_id == "conventions" {
            "AC-4"
        } else {
            "AC-5"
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
