use std::collections::{BTreeMap, BTreeSet};

use thala_domain::authorization::AgentModel;
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, DecisionId, JobId, Seq};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, RuntimeEnvelope, Shell};
use thala_domain::persona::Persona;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::workflow::Workflow;
use thala_store::connection::open_in_memory;
use thala_store::facts::{
    load_candidates, load_decisions, load_jobs, load_snapshot, load_workflow,
};
use thala_testkit::builders::{builder_model, ClaimFactsBuilder};

#[test]
fn roundtrips_workflows_candidates_decisions_jobs_and_snapshots() {
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::t0();

    for (name, source) in [
        (
            "classify_children",
            include_str!("../../thala-domain/tests/fixtures/workflow/classify_children.json"),
        ),
        (
            "multi_producer_integrate",
            include_str!(
                "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
            ),
        ),
        (
            "cross_validation",
            include_str!("../../thala-domain/tests/fixtures/workflow/cross_validation.json"),
        ),
        (
            "generate_select",
            include_str!("../../thala-domain/tests/fixtures/workflow/generate_select.json"),
        ),
        (
            "compare_tournament",
            include_str!("../../thala-domain/tests/fixtures/workflow/compare_tournament.json"),
        ),
        (
            "satisfy_until_done",
            include_str!("../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"),
        ),
    ] {
        let workflow: Workflow =
            serde_json::from_str(source).unwrap_or_else(|error| panic!("{name}: {error}"));
        thala_store::write::insert_workflow(&connection, &workflow).unwrap();
        assert_eq!(
            load_workflow(&connection, &workflow.identity()).unwrap(),
            workflow
        );
    }

    thala_store::write::insert_claim_facts(&connection, &facts).unwrap();
    let claim = facts.claim.id.clone();
    let blob = Candidate::new(
        claim.clone(),
        CandidateIdentity::Blob {
            content_hash: Digest([9; 32]),
            artifact_type: "report".into(),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &blob).unwrap();
    let candidates = load_candidates(&connection, &claim).unwrap();
    assert!(candidates.contains(&facts.candidates[0]));
    assert!(candidates.iter().any(|candidate| candidate == &blob));

    let source = candidates
        .iter()
        .find(|candidate| matches!(candidate.identity, CandidateIdentity::Git { .. }))
        .unwrap();
    let approval = Decision {
        id: DecisionId::from("roundtrip-final-approval"),
        claim: Some(claim.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff: match &source.identity {
                CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
                _ => unreachable!(),
            },
            spec_version: facts.spec.version,
            source_candidate: source.id.clone(),
        }),
        seq: Seq(200),
    };
    thala_store::write::insert_decision(&connection, &approval).unwrap();
    let conflict = Candidate::new(
        claim.clone(),
        CandidateIdentity::Git {
            tree: thala_domain::ids::TreeId::from("conflict-tree"),
            base: thala_domain::ids::CommitId::from("conflict-base"),
            work_diff: thala_domain::ids::WorkDiffId::from("conflict-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::ConflictResolution {
                from: source.id.clone(),
                ship_candidate: thala_domain::ids::ShipCandidateId::from("ship"),
            },
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &conflict).unwrap();
    let qualification = thala_domain::judgment::QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "d".into(),
        dataset_rev: "ds".into(),
    };
    let judgment = thala_domain::judgment::Judgment {
        id: thala_domain::ids::JudgmentId::from("derived-approval-judgment"),
        request: thala_domain::judgment::JudgmentRequest {
            point: thala_domain::judgment::JudgmentPoint::ConflictResolutionScope,
            claim: Some(claim.clone()),
            input: thala_domain::judgment::JudgmentInput::Opaque(serde_json::json!({})),
        },
        reply: thala_domain::judgment::JudgmentReply::Answer {
            value: serde_json::json!({"scope_unchanged": true}),
            qualification,
        },
        outcome: thala_domain::judgment::JudgmentOutcome::Adopted,
        seq: Seq(202),
    };
    thala_store::write::insert_judgment(&connection, &judgment).unwrap();
    let variants = vec![
        approval.clone(),
        Decision {
            id: DecisionId::from("roundtrip-derived-approval"),
            claim: Some(claim.clone()),
            kind: DecisionKind::DerivedApproval {
                original: approval.id.clone(),
                new_source: conflict.id.clone(),
                resolution_diff: Digest([7; 32]),
                reviewer_evidence: facts.evidence[0].id.clone(),
                judgment: judgment.id,
                authorization_version: facts.authorization.version,
            },
            seq: Seq(203),
        },
        Decision {
            id: DecisionId::from("roundtrip-reject"),
            claim: Some(claim.clone()),
            kind: DecisionKind::Reject {
                reason: thala_domain::ids::NonEmptyString::new("rejected").unwrap(),
            },
            seq: Seq(204),
        },
        Decision {
            id: DecisionId::from("roundtrip-spec-adopted"),
            claim: Some(claim.clone()),
            kind: DecisionKind::SpecAdopted {
                spec: facts.claim.spec.clone(),
                derived_from: None,
            },
            seq: Seq(205),
        },
        Decision {
            id: DecisionId::from("roundtrip-plan-adopted"),
            claim: Some(claim.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: facts.plan.as_ref().unwrap().id.clone(),
                revision: 1,
                plan_review: None,
            },
            seq: Seq(206),
        },
        Decision {
            id: DecisionId::from("roundtrip-authorization-changed"),
            claim: Some(claim.clone()),
            kind: DecisionKind::AuthorizationChanged { version: 2 },
            seq: Seq(207),
        },
        Decision {
            id: DecisionId::from("roundtrip-child-authorized"),
            claim: Some(claim.clone()),
            kind: DecisionKind::ChildClaimAuthorized {
                child: thala_domain::ids::ClaimId::from("child"),
            },
            seq: Seq(208),
        },
        Decision {
            id: DecisionId::from("roundtrip-blocked-resolved"),
            claim: Some(claim.clone()),
            kind: DecisionKind::BlockedResolved {
                reason_resolved: "resolved".into(),
            },
            seq: Seq(209),
        },
        Decision {
            id: DecisionId::from("roundtrip-finding-override"),
            claim: Some(claim.clone()),
            kind: DecisionKind::FindingDispositionOverride {
                evidence: facts.evidence[0].id.clone(),
                finding: "finding".into(),
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            },
            seq: Seq(210),
        },
    ];
    for decision in variants.iter().skip(1) {
        thala_store::write::insert_decision(&connection, decision).unwrap();
    }
    assert_eq!(load_decisions(&connection, &claim).unwrap(), variants);

    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-roundtrip".into(),
        pid: 51,
        process_start_time: 52,
        process_group_id: 53,
        nonce: "n-54".into(),
    };
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("roundtrip-job"),
            attempt: 1,
        },
        claim: claim.clone(),
        stage: facts.plan.as_ref().unwrap().stages[0].id.clone(),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: Digest([3; 32]),
        input: InputManifest {
            skill_list_digest: match &facts.snapshots[&SnapshotKind::SkillList].body {
                SnapshotBody::SkillList(list) => list.list_digest(),
                _ => unreachable!(),
            },
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None::<CandidateId>,
            ship_candidate_input: None,
            memory_bundle: None,
        },
        reservation: thala_domain::ids::ReservationId::from("roundtrip-reservation"),
        generation: 2,
        state: JobState::Launched(runtime.clone()),
        last_runtime_envelope: Some(runtime),
        current: true,
    };
    thala_store::write::insert_job(&connection, &job).unwrap();
    assert!(load_jobs(&connection, &claim).unwrap().contains(&job));

    let snapshots = [
        Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(300),
            facts.snapshots[&SnapshotKind::GitTargetTip].body.clone(),
        )
        .unwrap(),
        Snapshot::new(
            SnapshotKind::PullRequest,
            Seq(301),
            SnapshotBody::PullRequest {
                number: 1,
                head: thala_domain::ids::CommitId::from("head"),
                reviews: vec![],
                comments: vec![],
                state: "open".into(),
            },
        )
        .unwrap(),
        Snapshot::new(
            SnapshotKind::Quota,
            Seq(302),
            SnapshotBody::Quota(thala_domain::resource::SubscriptionAvailability {
                subscription: "s".into(),
                agent_model: AgentModel {
                    harness: "codex".into(),
                    model: "luna".into(),
                },
                weekly_remaining_pct: Some(80),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
            }),
        )
        .unwrap(),
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(303),
            SnapshotBody::AgentCapability {
                available: vec![builder_model()],
            },
        )
        .unwrap(),
        Snapshot::new(
            SnapshotKind::ProviderStatus,
            Seq(304),
            SnapshotBody::ProviderStatus {
                provider: "git".into(),
                healthy: true,
            },
        )
        .unwrap(),
        Snapshot::new(
            SnapshotKind::SkillList,
            Seq(305),
            facts.snapshots[&SnapshotKind::SkillList].body.clone(),
        )
        .unwrap(),
    ];
    for snapshot in snapshots {
        thala_store::write::insert_snapshot(&connection, &snapshot).unwrap();
        assert_eq!(load_snapshot(&connection, &snapshot.id).unwrap(), snapshot);
    }
}
