use thala_domain::authorization::AgentModel;
use thala_domain::budget::{
    Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units,
};
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::evidence::{EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::git_operation::{GitOperation, GitOperationKind};
use thala_domain::ids::{
    BudgetId, CandidateId, DecisionId, EvidenceId, JobId, LedgerEntryId, OperationId,
    ReservationId, Seq, SpecId,
};
use thala_domain::job::{JobRef, JobState, RuntimeEnvelope};
use thala_domain::judgment::{
    Judgment, JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply, JudgmentRequest,
    QualificationKey,
};
use thala_domain::ship_candidate::{
    ConflictHunk, ConflictInfo, MergeStrategy, ShipCandidate, TargetTip,
};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::workflow::Workflow;
use thala_store::connection::open_in_memory;
use thala_store::facts::{
    load_candidates, load_decisions, load_evidence, load_git_operations, load_jobs, load_ledger,
    load_ship_candidates, load_snapshot, load_workflow,
};
use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

fn seeded() -> (rusqlite::Connection, thala_domain::facts::ClaimFacts) {
    let connection = thala_store::connection::open_fixture_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    (connection, facts)
}

#[test]
fn roundtrips_all_six_workflow_kinds() {
    let connection = open_in_memory().unwrap();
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
            workflow,
            "workflow kind {name}"
        );
    }
}

#[test]
fn workflow_validation_error_uses_unified_terms_without_debug_variants() {
    let connection = open_in_memory().unwrap();
    let mut workflow: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    workflow.producers.clear();

    let message = thala_store::write::insert_workflow(&connection, &workflow)
        .unwrap_err()
        .to_string();
    assert!(message.contains("workflow 定義不符合領域規則"));
    assert!(!message.contains("WorkflowValidationError"));
    assert!(!message.contains("ProducerNotFound"));
}

#[test]
fn roundtrips_git_and_blob_candidates() {
    let (connection, facts) = seeded();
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
    assert_eq!(candidates.len(), 2);
    assert!(candidates.contains(&facts.candidates[0]));
    assert!(candidates.contains(&blob));
}

#[test]
fn roundtrips_ship_candidate_and_evidence() {
    let (connection, facts) = seeded();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        facts.candidates[0].id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: thala_domain::ids::CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        thala_domain::ids::TreeId::from("ship-result-tree"),
        Some(ConflictInfo {
            hunks: vec![ConflictHunk {
                file: "src/lib.rs".into(),
                start: 2,
                end: 5,
            }],
        }),
        Seq(120),
    );
    thala_store::write::insert_ship_candidate(&connection, &ship).unwrap();

    assert_eq!(
        load_ship_candidates(&connection, &facts.claim.id).unwrap(),
        [ship]
    );
    assert_eq!(
        load_evidence(&connection, &facts.claim.id).unwrap(),
        facts.evidence
    );
}

#[test]
fn roundtrips_all_nine_decision_kinds() {
    let connection = open_in_memory().unwrap();
    let mut facts = ClaimFactsBuilder::t0();
    facts.observed_seq = Seq(500);
    let source = &facts.candidates[0];
    let work_diff = match &source.identity {
        CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let original = Decision {
        id: DecisionId::from("roundtrip-final-approval"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FinalApproval(FinalApproval {
            work_diff,
            spec_version: facts.spec.version,
            source_candidate: source.id.clone(),
            ship_candidate_id: None,
        }),
        seq: Seq(200),
    };
    let conflict = Candidate::new(
        facts.claim.id.clone(),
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
    let judgment = Judgment {
        id: thala_domain::ids::JudgmentId::from("derived-approval-judgment"),
        request: JudgmentRequest {
            point: JudgmentPoint::ConflictResolutionScope,
            claim: Some(facts.claim.id.clone()),
            input: JudgmentInput::Opaque(serde_json::json!({})),
        },
        reply: JudgmentReply::Answer {
            value: serde_json::json!({"scope_unchanged": true}),
            qualification: QualificationKey {
                model_rev: "m".into(),
                criteria_rev: "c".into(),
                schema_rev: "s".into(),
                domain: "d".into(),
                dataset_rev: "ds".into(),
            },
        },
        outcome: JudgmentOutcome::Adopted,
        seq: Seq(201),
    };
    facts.candidates.push(conflict.clone());
    facts.judgments.push(judgment.clone());
    let variants = vec![
        original.clone(),
        Decision {
            id: DecisionId::from("roundtrip-derived-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::DerivedApproval {
                original: original.id.clone(),
                new_source: conflict.id.clone(),
                resolution_diff: Digest([7; 32]),
                reviewer_evidence: facts.evidence[0].id.clone(),
                judgment: judgment.id,
                authorization_version: facts.authorization.version,
            },
            seq: Seq(202),
        },
        Decision {
            id: DecisionId::from("roundtrip-reject"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::Reject {
                reason: thala_domain::ids::NonEmptyString::new("rejected").unwrap(),
            },
            seq: Seq(203),
        },
        Decision {
            id: DecisionId::from("roundtrip-spec-adopted"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::SpecAdopted {
                spec: facts.claim.spec.clone(),
                derived_from: None,
            },
            seq: Seq(204),
        },
        Decision {
            id: DecisionId::from("roundtrip-plan-adopted"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::PlanAdopted {
                plan: facts.plan.as_ref().unwrap().id.clone(),
                revision: 1,
                plan_review: None,
            },
            seq: Seq(205),
        },
        Decision {
            id: DecisionId::from("roundtrip-authorization-changed"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::AuthorizationChanged { version: 2 },
            seq: Seq(206),
        },
        Decision {
            id: DecisionId::from("roundtrip-child-authorized"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::ChildClaimAuthorized {
                child: thala_domain::ids::ClaimId::from("child"),
                name: thala_domain::ids::ChildName::default(),
            },
            seq: Seq(207),
        },
        Decision {
            id: DecisionId::from("roundtrip-blocked-resolved"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::BlockedResolved {
                reason_resolved: "resolved".into(),
            },
            seq: Seq(208),
        },
        Decision {
            id: DecisionId::from("roundtrip-finding-override"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FindingDispositionOverride {
                evidence: facts.evidence[0].id.clone(),
                finding: "finding".into(),
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            },
            seq: Seq(209),
        },
    ];
    facts.decisions = variants.clone();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();

    assert_eq!(
        load_decisions(&connection, &facts.claim.id).unwrap(),
        variants
    );
}

#[test]
fn roundtrips_job_with_runtime_envelope() {
    let (connection, facts) = seeded();
    let runtime = RuntimeEnvelope {
        runtime_instance_id: "runtime-roundtrip".into(),
        pid: 51,
        process_start_time: 52,
        process_group_id: 53,
        nonce: "n-54".into(),
    };
    let mut job = facts.jobs[0].clone();
    job.r#ref = JobRef {
        job: JobId::from("roundtrip-job"),
        attempt: 1,
    };
    job.reservation = thala_domain::ids::ReservationId::from("historic-real-reservation");
    job.state = JobState::Launched(runtime.clone());
    job.last_runtime_envelope = Some(runtime);
    job.current = true;
    thala_store::write::insert_job(&connection, &job).unwrap();

    let jobs = load_jobs(&connection, &facts.claim.id).unwrap();
    assert!(jobs.contains(&job));
    assert!(jobs
        .iter()
        .any(|loaded| { loaded.reservation.as_ref() == "historic-real-reservation" }));
}

#[test]
fn roundtrips_all_six_snapshot_kinds() {
    let (connection, facts) = seeded();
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

                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: None,
                valid_until_unix: None,
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            }),
        )
        .unwrap(),
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(303),
            SnapshotBody::AgentCapability {
                available: vec![builder_model()],

                discovered: Vec::new(),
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

#[test]
fn digest_uses_lowercase_hex_in_json_and_database() {
    let (connection, facts) = seeded();
    let digest = Digest([0xab; 32]);
    let hex = digest.to_string();
    assert_eq!(hex.len(), 64);
    assert!(hex
        .chars()
        .all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character)));
    assert_eq!(
        serde_json::to_value(digest).unwrap(),
        serde_json::json!(hex)
    );

    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Blob {
            content_hash: digest,
            artifact_type: "digest-check".into(),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &candidate).unwrap();
    let stored: String = connection
        .query_row(
            "SELECT content_hash FROM candidates WHERE candidate_id = ?1",
            [candidate.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, hex);
}

#[test]
fn roundtrips_failing_evidence_with_findings() {
    let (connection, facts) = seeded();
    let mut evidence = facts.evidence[0].clone();
    evidence.id = EvidenceId::from("roundtrip-failing-evidence");
    evidence.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "finding-one".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    thala_store::write::insert_evidence(&connection, &evidence).unwrap();
    let loaded = load_evidence(&connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .find(|loaded| loaded.id == evidence.id)
        .unwrap();
    assert_eq!(loaded, evidence);
}

#[test]
fn insert_spec_checks_derived_candidate_and_roundtrips_link() {
    let (connection, facts) = seeded();
    let mut missing = facts.spec.clone();
    missing.id = SpecId::from("spec-derived-missing-candidate");
    missing.derived_from = Some(CandidateId::from("missing-candidate"));
    assert!(matches!(
        thala_store::write::insert_spec(&connection, &missing),
        Err(thala_store::connection::StoreError::InvalidData(message))
            if message.contains("derived_from")
    ));

    let mut linked = facts.spec.clone();
    linked.id = SpecId::from("spec-derived-existing-candidate");
    linked.derived_from = Some(facts.candidates[0].id.clone());
    thala_store::write::insert_spec(&connection, &linked).unwrap();
    let (content, derived_from): (String, Option<String>) = connection
        .query_row(
            "SELECT content_json, derived_from_candidate_id FROM specs WHERE spec_id = ?1 AND version = ?2",
            [linked.id.as_ref(), linked.version.to_string().as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<thala_domain::spec::Spec>(&content).unwrap(),
        linked
    );
    assert_eq!(
        derived_from.as_deref(),
        Some(facts.candidates[0].id.as_ref())
    );
}

#[test]
fn insert_candidate_roundtrips_acceptance_present_at_insert() {
    let (connection, facts) = seeded();
    let acceptance = facts.candidates[0].accepted.clone().unwrap();
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: thala_domain::ids::TreeId::from("accepted-at-insert-tree"),
            base: thala_domain::ids::CommitId::from("T0"),
            work_diff: thala_domain::ids::WorkDiffId::from("accepted-at-insert-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        Some(acceptance),
    );
    thala_store::write::insert_candidate(&connection, &candidate).unwrap();
    assert!(load_candidates(&connection, &facts.claim.id)
        .unwrap()
        .contains(&candidate));
}

#[test]
fn roundtrips_all_git_operation_kinds_and_budget_ledger_kinds() {
    let (connection, facts) = seeded();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        facts.candidates[0].id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: thala_domain::ids::CommitId::from("T0"),
        },
        MergeStrategy::MergeCommit,
        thala_domain::ids::TreeId::from("all-git-kinds-tree"),
        None,
        Seq(150),
    );
    thala_store::write::insert_ship_candidate(&connection, &ship).unwrap();
    let kinds = [
        GitOperationKind::FormShipCandidate,
        GitOperationKind::CreatePullRequest,
        GitOperationKind::Merge,
        GitOperationKind::CloseIssue,
        GitOperationKind::Archive,
        GitOperationKind::CreateCandidateRef,
        GitOperationKind::RecycleCandidateRef,
        GitOperationKind::DeleteBranch,
    ];
    let operations = kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            let target = TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: thala_domain::ids::CommitId::from("T0"),
            };
            let candidate = (kind == GitOperationKind::CreateCandidateRef
                || kind == GitOperationKind::RecycleCandidateRef)
                .then(|| facts.candidates[0].id.clone());
            let expected_result = match kind {
                GitOperationKind::Merge => {
                    Some(thala_domain::git_operation::ExpectedResult::ResultTree(
                        ship.result_tree.clone(),
                    ))
                }
                GitOperationKind::CreateCandidateRef => {
                    let thala_domain::candidate::CandidateIdentity::Git { tree, .. } =
                        &facts.candidates[0].identity
                    else {
                        panic!("roundtrip candidate is Git")
                    };
                    Some(thala_domain::git_operation::ExpectedResult::ResultTree(
                        tree.clone(),
                    ))
                }
                _ => None,
            };
            GitOperation {
                id: OperationId::from(format!("roundtrip-git-{index}")),
                claim: facts.claim.id.clone(),
                kind,
                expected_source: (kind == GitOperationKind::FormShipCandidate
                    || kind == GitOperationKind::Merge
                    || kind == GitOperationKind::CreateCandidateRef)
                    .then(|| {
                        thala_domain::ids::CommitId::from(
                            if kind == GitOperationKind::CreateCandidateRef {
                                "base-1"
                            } else {
                                "source"
                            },
                        )
                    }),
                expected_target: (kind == GitOperationKind::FormShipCandidate
                    || kind == GitOperationKind::Merge)
                    .then_some(target),
                strategy: (kind == GitOperationKind::FormShipCandidate
                    || kind == GitOperationKind::Merge)
                    .then_some(MergeStrategy::MergeCommit),
                expected_result,
                ship_candidate: (kind == GitOperationKind::Merge).then(|| ship.id.clone()),
                candidate,
                child_candidate: None,
                requested_seq: Seq(200 + index as u64),
                result: None,
            }
        })
        .collect::<Vec<_>>();
    for operation in &operations {
        thala_store::write::insert_git_operation(&connection, operation).unwrap();
    }
    assert_eq!(
        load_git_operations(&connection, &facts.claim.id).unwrap(),
        operations
    );

    let budget = Budget::new(
        BudgetId::from("roundtrip-ledger-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(500),
    )
    .unwrap();
    thala_store::write::insert_budget(&connection, &budget).unwrap();
    let kinds = [
        LedgerKind::Estimate,
        LedgerKind::Reserve,
        LedgerKind::Bind,
        LedgerKind::Usage,
        LedgerKind::Settle,
        LedgerKind::Release,
    ];
    let entries = kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| LedgerEntry {
            id: LedgerEntryId::from(format!("roundtrip-ledger-{index}")),
            budget: budget.id.clone(),
            reservation: ReservationId::from(format!("roundtrip-reservation-{index}")),
            kind,
            amount: Units(index as u64 + 1),
            job: matches!(
                kind,
                LedgerKind::Bind | LedgerKind::Usage | LedgerKind::Settle
            )
            .then(|| facts.jobs[0].r#ref.clone()),
            settlement_key: (kind == LedgerKind::Settle)
                .then(|| SettlementKey::new("roundtrip-settlement")),
            seq: Seq(300 + index as u64),
        })
        .collect::<Vec<_>>();
    for entry in &entries {
        thala_store::write::insert_ledger_entry(&connection, entry).unwrap();
    }
    assert_eq!(load_ledger(&connection, &facts.claim.id).unwrap(), entries);
}
