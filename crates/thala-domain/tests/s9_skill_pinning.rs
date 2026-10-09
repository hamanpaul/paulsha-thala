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
