mod common;

use common::{assert_paths, continue_step, ensure_claim_budget, fixture};
use std::collections::BTreeSet;
use thala_domain::digest::Digest;
use thala_domain::ids::{DomainError, Seq, StageId};
use thala_domain::job::InputManifest;
use thala_domain::next_step::{BlockedReason, NextAction};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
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
    };
    assert!(matches!(
        InputManifest::new(manifest, &list),
        Err(DomainError::RequiredSkillMissing { .. })
    ));

    let invalid_digest = Digest::of("invalid-skill");
    let invalid_list = invalid_skill_list(invalid_digest);
    assert_eq!(invalid_list.list_digest(), invalid_list.list_digest());
    let mut changed_validation = invalid_list.clone();
    changed_validation.entries[0].validation = SkillValidation::Invalid {
        reason: "different validation result".into(),
    };
    assert_ne!(invalid_list.list_digest(), changed_validation.list_digest());
    let manifest = InputManifest {
        skill_list_digest: invalid_list.list_digest(),
        required_skill_digests: BTreeSet::from([invalid_digest]),
        seed_inputs: Default::default(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
    };
    assert!(matches!(
        InputManifest::new(manifest, &invalid_list),
        Err(DomainError::RequiredSkillInvalid { name, .. }) if name == "fixture-skill"
    ));

    let snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        invalid_list.scanned_seq,
        SnapshotBody::SkillList(invalid_list.clone()),
    )
    .unwrap();
    fixture
        .facts
        .snapshots
        .insert(SnapshotKind::SkillList, snapshot);
    let plan = fixture.facts.plan.as_mut().unwrap();
    plan.skill_list_digest = invalid_list.list_digest();
    plan.stages
        .iter_mut()
        .find(|stage| stage.id == StageId::from("unit-gate"))
        .unwrap()
        .required_skill_digests
        .insert(invalid_digest);
    fixture.facts.evidence.retain(|evidence| {
        !evidence
            .criteria
            .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-1"))
    });
    assert_eq!(fixture.facts.jobs[0], original_job);
    let mut roundtrip_facts = fixture.facts.clone();
    facts_for_current_skill_list(&mut roundtrip_facts, invalid_list.list_digest());
    let derivation = assert_paths(&roundtrip_facts, &fixture.git, &JudgmentStub::unavailable());
    let step = continue_step(&derivation);
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked {
            reason: BlockedReason::RequiredSkillInvalid { name }
        } if name == "fixture-skill"
    )));
    assert!(step
        .actions()
        .iter()
        .all(|action| !matches!(action, NextAction::ReadyJob(_))));
}

#[test]
fn s9_required_skill_invalid_rejected() {
    let mut fixture = fixture();
    ensure_claim_budget(&mut fixture.facts);
    let digest = Digest::of("invalid-required-skill");
    let list = invalid_skill_list(digest);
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
    plan.skill_list_digest = list.list_digest();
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
    facts_for_current_skill_list(&mut roundtrip_facts, list.list_digest());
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
