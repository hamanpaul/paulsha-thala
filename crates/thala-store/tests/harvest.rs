mod common;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey, Units};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
};
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::decision::DecisionOrigin;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::ids::{
    BuildId, CommitId, DecisionId, JobId, LedgerEntryId, NonEmptyString, OperationId,
    ReservationId, Seq, ShipCandidateId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    CancelIntent, CancelReason, JobIsolation, JobOutcome, JobResult, JobResultBinding,
    ResultAcceptance, RuntimeEnvelope,
};
use thala_domain::resource::SubscriptionAvailability;
use thala_store::write::{
    begin_launch, dispatch_job, harvest_job_result, launch_job, DispatchOutcome, HarvestOutcome,
    HarvestRecord,
};

fn launched_job() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    HarvestRecord,
) {
    launched_job_with_build(None, None)
}

fn launched_job_with_build(
    expected_build: Option<BuildId>,
    actual_build: Option<BuildId>,
) -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    HarvestRecord,
) {
    let (connection, facts, budget) = seeded_m3(2);
    let mut dispatch = dispatch_record(&facts, &budget, "harvest-once", 1);
    dispatch.job.input.expected_build = expected_build;
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-harvest".into(),
        pid: 201,
        process_start_time: 202,
        process_group_id: 203,
        nonce: "nonce-harvest".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: dispatch.job.r#ref.clone(),
            stage_contract_digest: dispatch.job.stage_contract_digest,
            input_manifest_digest: dispatch.job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: dispatch.job.agent_model.clone(),
            actual_build,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"status": "ok"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let settle = LedgerEntry {
        id: LedgerEntryId::from("harvest-settle"),
        budget: budget.id.clone(),
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Settle,
        amount: Units(2),
        job: Some(dispatch.job.r#ref.clone()),
        settlement_key: Some(SettlementKey::new("harvest-once:1:terminal")),
        seq: Seq(0),
    };
    let release = LedgerEntry {
        id: LedgerEntryId::from("harvest-release"),
        budget: budget.id,
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Release,
        amount: Units(8),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    (
        connection,
        facts,
        HarvestRecord {
            job: dispatch.job.r#ref,
            result,
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: None,
            settle: Some(settle),
            release: Some(release),
            quota: None,
            quality: None,
        },
    )
}

fn launched_reviewer_with_candidate(
    branch_rules_ok: bool,
) -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    HarvestRecord,
    Candidate,
) {
    let (connection, facts, budget) = seeded_m3(3);
    let source = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("reviewer-source-tree"),
            base: CommitId::from("reviewer-source-base"),
            work_diff: WorkDiffId::from("reviewer-source-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &source).unwrap();
    let reviewer_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == thala_domain::persona::Persona::Reviewer)
        .unwrap();
    let mut dispatch = dispatch_record(&facts, &budget, "harvest-reviewer", 1);
    dispatch.job.stage = reviewer_stage.id.clone();
    dispatch.job.persona = thala_domain::persona::Persona::Reviewer;
    dispatch.job.agent_model = thala_testkit::builders::reviewer_model();
    dispatch.job.stage_contract_digest = reviewer_stage.contract_digest();
    dispatch.job.input.candidate_input = Some(source.id.clone());
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "harvest-reviewer-runtime".into(),
        pid: 401,
        process_start_time: 402,
        process_group_id: 403,
        nonce: "harvest-reviewer-nonce".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let mut candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("reviewer-output-tree"),
            base: CommitId::from("reviewer-output-base"),
            work_diff: WorkDiffId::from("reviewer-output-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::JobOutput(dispatch.job.r#ref.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(dispatch.job.r#ref.clone()),
                None,
                Seq(1),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    );
    if !branch_rules_ok {
        candidate.accepted.as_mut().unwrap().checks.branch_rules_ok = false;
    }
    let evidence = Evidence {
        id: thala_domain::ids::EvidenceId::from("harvest-reviewer-evidence"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(source.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::new(),
        required_surfaces: source.surfaces(facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: dispatch.job.r#ref.clone(),
        provenance: Provenance {
            agent_model: dispatch.job.agent_model.clone(),
            persona: dispatch.job.persona,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: dispatch.job.r#ref.clone(),
            stage_contract_digest: dispatch.job.stage_contract_digest,
            input_manifest_digest: dispatch.job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: dispatch.job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"review": "pass"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let settle = LedgerEntry {
        id: LedgerEntryId::from("harvest-reviewer-settle"),
        budget: budget.id.clone(),
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Settle,
        amount: Units(2),
        job: Some(dispatch.job.r#ref.clone()),
        settlement_key: Some(SettlementKey::new("harvest-reviewer:1:terminal")),
        seq: Seq(0),
    };
    let release = LedgerEntry {
        id: LedgerEntryId::from("harvest-reviewer-release"),
        budget: budget.id,
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Release,
        amount: Units(8),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    let record = HarvestRecord {
        job: dispatch.job.r#ref,
        result,
        isolation: JobIsolation::UidSeparated,
        candidate: Some(candidate.clone()),
        evidence: Some(evidence),
        settle: Some(settle),
        release: Some(release),
        quota: None,
        quality: None,
    };
    (connection, facts, record, candidate)
}

#[test]
fn harvest_job_result_is_idempotent() {
    let (connection, _facts, record) = launched_job();
    assert!(matches!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::Applied)
    ));
    assert_eq!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::AlreadyCollected
    );
    let rows: (i64, i64, Option<String>) = connection
        .query_row(
            "SELECT count(*), max(result_seq), max(isolation) FROM job_results",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(rows.0, 1);
    assert!(rows.1 > 0);
    assert_eq!(rows.2, Some("uid_separated".into()));
    let ledger: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    assert_eq!(ledger, 5);
    let budget = thala_store::facts::load_budgets(&connection, &_facts.claim.id)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let dispatch = dispatch_record(&_facts, &budget, "harvest-once", 1);
    assert_eq!(
        dispatch_job(&connection, &dispatch, 8, 22).unwrap(),
        DispatchOutcome::AlreadyDispatched
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        ledger
    );
}

#[test]
fn harvest_result_binding_job_mismatch_rolls_back_the_entire_harvest() {
    let (connection, _facts, mut record) = launched_job();
    record.result.binding.job.job = JobId::from("different-result-job");
    let before: (i64, i64, i64, i64, String, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM candidates),
                    (SELECT count(*) FROM evidence), (SELECT count(*) FROM budget_ledger),
                    state, terminal_collected
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    let error = harvest_job_result(&connection, &record, 20).unwrap_err();
    assert!(matches!(
        error,
        thala_store::connection::StoreError::InvalidData(message)
            if message == "harvest result binding 與 job 不一致"
    ));
    let after: (i64, i64, i64, i64, String, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM candidates),
                    (SELECT count(*) FROM evidence), (SELECT count(*) FROM budget_ledger),
                    state, terminal_collected
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(after, before);
}

#[test]
fn harvest_settle_release_contract_errors_roll_back_all_harvest_rows() {
    for failure in [
        "settle_job",
        "settlement_key",
        "release_reservation",
        "missing_settle",
        "closed_extra",
    ] {
        let (connection, _facts, mut record) = launched_job();
        if failure == "settle_job" {
            record.settle.as_mut().unwrap().job = Some(thala_domain::job::JobRef {
                job: "different-job".into(),
                attempt: 1,
            });
        } else if failure == "settlement_key" {
            record.settle.as_mut().unwrap().settlement_key =
                Some(SettlementKey::new("wrong:attempt:settlement"));
        } else if failure == "release_reservation" {
            record.release.as_mut().unwrap().reservation =
                ReservationId::from("different-reservation");
        } else if failure == "missing_settle" {
            record.settle = None;
        } else {
            let mut settle = record.settle.clone().unwrap();
            settle.id = LedgerEntryId::from("preclosed-harvest-settle");
            settle.settlement_key = Some(SettlementKey::new("already-closed"));
            settle.seq = Seq(50_000);
            thala_store::write::insert_ledger_entry(&connection, &settle).unwrap();
            let release = LedgerEntry {
                id: LedgerEntryId::from("preclosed-harvest-release"),
                budget: settle.budget.clone(),
                reservation: settle.reservation.clone(),
                kind: LedgerKind::Release,
                amount: Units(8),
                job: None,
                settlement_key: None,
                seq: Seq(50_001),
            };
            thala_store::write::insert_ledger_entry(&connection, &release).unwrap();
        }
        let before: (i64, i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM budget_ledger),
                        (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
                params![record.job.job.as_ref(), record.job.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(
            harvest_job_result(&connection, &record, 20).is_err(),
            "{failure}"
        );
        let after: (i64, i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM budget_ledger),
                        (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
                params![record.job.job.as_ref(), record.job.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(after, before, "{failure} must roll back harvest writes");
    }
}

#[test]
fn harvest_applied_accepts_candidate_and_reviewer_evidence() {
    let (connection, facts, record, candidate) = launched_reviewer_with_candidate(true);
    assert_eq!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::Applied)
    );
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let stored_candidate = loaded
        .candidates
        .iter()
        .find(|value| value.id == candidate.id)
        .unwrap();
    let result_seq: i64 = connection
        .query_row(
            "SELECT result_seq FROM job_results WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    let stored_evidence = loaded
        .evidence
        .iter()
        .find(|value| value.id.as_ref() == "harvest-reviewer-evidence")
        .unwrap();
    assert!(stored_evidence.accepted);
    let accepted_seq: i64 = connection
        .query_row(
            "SELECT accepted_seq FROM candidates WHERE candidate_id = ?1",
            [candidate.id.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(accepted_seq, result_seq + 2);
    assert_eq!(
        stored_candidate.accepted.as_ref().unwrap().seq.0,
        (result_seq + 2) as u64
    );
}

#[test]
fn harvest_candidate_with_failed_check_is_not_accepted() {
    for failed_check in [
        "commit_exists",
        "lineage_ok",
        "within_allowed_scope",
        "branch_rules_ok",
        "terminal_collected",
    ] {
        let (connection, _facts, mut record, candidate) = launched_reviewer_with_candidate(true);
        let checks = &mut record
            .candidate
            .as_mut()
            .unwrap()
            .accepted
            .as_mut()
            .unwrap()
            .checks;
        match failed_check {
            "commit_exists" => checks.commit_exists = false,
            "lineage_ok" => checks.lineage_ok = false,
            "within_allowed_scope" => checks.within_allowed_scope = false,
            "branch_rules_ok" => checks.branch_rules_ok = false,
            "terminal_collected" => checks.terminal_collected = false,
            _ => unreachable!(),
        }
        assert_eq!(
            harvest_job_result(&connection, &record, 20).unwrap(),
            HarvestOutcome::Collected(ResultAcceptance::Applied),
            "{failed_check} must independently prevent acceptance"
        );
        let accepted: Option<i64> = connection
            .query_row(
                "SELECT accepted_seq FROM candidates WHERE candidate_id = ?1",
                [candidate.id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(accepted, None, "{failed_check}");
    }
}

#[test]
fn harvest_evidence_database_error_rolls_back_instead_of_becoming_admission_refusal() {
    let (connection, facts, record, candidate) = launched_reviewer_with_candidate(true);
    let before: (i64, i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM candidates),
                    (SELECT count(*) FROM evidence), (SELECT count(*) FROM budget_ledger),
                    (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_harvest_evidence BEFORE INSERT ON evidence
             BEGIN SELECT RAISE(ABORT, 'forced evidence write failure'); END;",
        )
        .unwrap();
    let error = harvest_job_result(&connection, &record, 20).unwrap_err();
    assert!(error.to_string().contains("forced evidence write failure"));
    let after: (i64, i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM candidates),
                    (SELECT count(*) FROM evidence), (SELECT count(*) FROM budget_ledger),
                    (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(after, before);
    assert!(
        !thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
            .unwrap()
            .candidates
            .iter()
            .any(|value| value.id == candidate.id)
    );
}

#[test]
fn harvest_admission_read_error_rolls_back_instead_of_becoming_admission_refusal() {
    let (connection, facts, record, candidate) = launched_reviewer_with_candidate(true);
    let before: (i64, i64, i64, i64, String, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM candidates),
                    (SELECT count(*) FROM evidence), (SELECT count(*) FROM budget_ledger),
                    state, terminal_collected
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    connection.execute("DROP TABLE gates", []).unwrap();

    let error = harvest_job_result(&connection, &record, 20).unwrap_err();
    assert!(error.to_string().contains("no such table: gates"));
    let after: (i64, i64, i64, i64, String, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results), (SELECT count(*) FROM candidates),
                    (SELECT count(*) FROM evidence), (SELECT count(*) FROM budget_ledger),
                    state, terminal_collected
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(after, before);
    assert!(
        !thala_store::facts::load_candidates(&connection, &facts.claim.id)
            .unwrap()
            .iter()
            .any(|value| value.id == candidate.id)
    );
}

#[test]
fn harvest_rejects_evidence_not_representable_by_frozen_schema_without_writes() {
    for (suffix, verdict) in [
        ("pair-pass", EvidenceVerdict::Pass),
        (
            "pair-outside-winner",
            EvidenceVerdict::Preferred {
                winner: thala_domain::ids::CandidateId::from("outside-pair"),
            },
        ),
    ] {
        let (connection, facts, mut record) = launched_job();
        let evidence = Evidence {
            id: thala_domain::ids::EvidenceId::from(format!("unrepresentable-{suffix}")),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::CandidatePair {
                left: thala_domain::ids::CandidateId::from("candidate-a"),
                right: thala_domain::ids::CandidateId::from("candidate-b"),
            },
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::new(),
            verdict,
            origin: record.job.clone(),
            provenance: Provenance {
                agent_model: record.result.binding.resolved_agent_model.clone(),
                persona: thala_domain::persona::Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: false,
        };
        assert!(!thala_store::write::evidence_representable(&evidence));
        record.evidence = Some(evidence);
        let before: (i64, i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM job_results),
                        (SELECT count(*) FROM candidates),
                        (SELECT count(*) FROM budget_ledger)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(matches!(
            harvest_job_result(&connection, &record, 20),
            Err(thala_store::connection::StoreError::InvalidData(_))
        ));
        let after: (i64, i64, i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM job_results),
                        (SELECT count(*) FROM candidates),
                        (SELECT count(*) FROM budget_ledger),
                        (SELECT count(*) FROM evidence)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(after, (before.0, before.1, before.2, 0));
    }
}

#[test]
fn evidence_representability_matches_frozen_schema_cases() {
    let a = thala_domain::ids::CandidateId::from("candidate-a");
    let b = thala_domain::ids::CandidateId::from("candidate-b");
    let c = thala_domain::ids::CandidateId::from("candidate-c");
    let ship = ShipCandidateId::from("ship-a");
    let cases = [
        (
            EvidenceSubject::Candidate(a.clone()),
            EvidenceVerdict::Pass,
            true,
        ),
        (
            EvidenceSubject::Candidate(a.clone()),
            EvidenceVerdict::Preferred { winner: a.clone() },
            false,
        ),
        (
            EvidenceSubject::CandidatePair {
                left: a.clone(),
                right: b.clone(),
            },
            EvidenceVerdict::Preferred { winner: a.clone() },
            true,
        ),
        (
            EvidenceSubject::CandidatePair {
                left: a.clone(),
                right: b.clone(),
            },
            EvidenceVerdict::Preferred { winner: b.clone() },
            true,
        ),
        (
            EvidenceSubject::CandidatePair {
                left: a.clone(),
                right: b.clone(),
            },
            EvidenceVerdict::Preferred { winner: c },
            false,
        ),
        (
            EvidenceSubject::CandidatePair {
                left: b.clone(),
                right: a.clone(),
            },
            EvidenceVerdict::Preferred { winner: a.clone() },
            false,
        ),
        (
            EvidenceSubject::CandidatePair {
                left: a.clone(),
                right: a.clone(),
            },
            EvidenceVerdict::Preferred { winner: a.clone() },
            false,
        ),
        (
            EvidenceSubject::CandidatePair {
                left: a.clone(),
                right: b.clone(),
            },
            EvidenceVerdict::Pass,
            false,
        ),
        (
            EvidenceSubject::ShipCandidate(ship),
            EvidenceVerdict::Preferred { winner: a },
            false,
        ),
    ];
    let (connection, facts, record) = launched_job();
    for (index, (subject, verdict, expected)) in cases.into_iter().enumerate() {
        let evidence = Evidence {
            id: thala_domain::ids::EvidenceId::from(format!("representable-{index}")),
            claim: facts.claim.id.clone(),
            subject,
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::new(),
            verdict,
            origin: record.job.clone(),
            provenance: Provenance {
                agent_model: record.result.binding.resolved_agent_model.clone(),
                persona: thala_domain::persona::Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: false,
        };
        assert_eq!(
            thala_store::write::evidence_representable(&evidence),
            expected,
            "case {index}"
        );
        if !expected && index == 1 {
            let before: i64 = connection
                .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
                .unwrap();
            let error = thala_store::write::insert_evidence(&connection, &evidence).unwrap_err();
            assert!(
                matches!(error, thala_store::connection::StoreError::InvalidData(message)
                if message == "evidence 無法由 M2 schema 表示")
            );
            let after: i64 = connection
                .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
                .unwrap();
            assert_eq!(after, before, "public writer must reject before insertion");
        }
    }
}

#[test]
fn s15_2_event_written_in_same_transaction_as_state_change() {
    let (connection, facts, record) = launched_job();
    let before: (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_terminal_collected'),
                    (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_terminal_notification BEFORE INSERT ON notifications
             WHEN NEW.kind = 'job_terminal_collected'
             BEGIN SELECT RAISE(ABORT, 'forced event failure'); END;",
        )
        .unwrap();
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    let rolled_back: (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_terminal_collected'),
                    (SELECT terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2)",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(rolled_back, before);

    connection
        .execute_batch("DROP TRIGGER fail_terminal_notification;")
        .unwrap();
    assert!(matches!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let committed: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2),
                    (SELECT count(*) FROM notifications WHERE claim_id = ?3 AND kind = 'job_terminal_collected')",
            params![record.job.job.as_ref(), record.job.attempt, facts.claim.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(committed, (1, 1));
}

#[test]
fn harvest_rejects_result_for_ready_job() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "ready-harvest", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    let (_, _, record) = launched_job();
    let mut ready_record = record;
    ready_record.job = dispatch.job.r#ref;
    let error = harvest_job_result(&connection, &ready_record, 20).unwrap_err();
    assert!(error.to_string().contains("只有已 launch 且尚未收取的 job"));
}

#[test]
fn harvest_build_id_mismatch_is_history_only_and_still_settles() {
    let expected = BuildId::of_candidate(&CandidateIdentity::Git {
        tree: TreeId::from("harvest-expected-tree"),
        base: CommitId::from("harvest-base"),
        work_diff: WorkDiffId::from("harvest-work-diff"),
    });
    let actual = BuildId::of_candidate(&CandidateIdentity::Git {
        tree: TreeId::from("harvest-actual-tree"),
        base: CommitId::from("harvest-base"),
        work_diff: WorkDiffId::from("harvest-work-diff"),
    });
    let (connection, facts, record) = launched_job_with_build(Some(expected), Some(actual));
    assert_eq!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::HistoryOnly(vec![
            thala_domain::job::BindingMismatch::BuildId
        ]))
    );
    let result: (String, String, i64) = connection
        .query_row(
            "SELECT r.acceptance, j.state, j.terminal_collected
             FROM job_results r JOIN jobs j USING(job_id, attempt)
             WHERE r.job_id = ?1 AND r.attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(result, ("history_only".into(), "terminal".into(), 1));
    let ledger = thala_store::facts::load_ledger(&connection, &facts.claim.id).unwrap();
    let reservation = ledger
        .iter()
        .filter(|entry| entry.reservation == record.settle.as_ref().unwrap().reservation)
        .collect::<Vec<_>>();
    assert!(reservation
        .iter()
        .any(|entry| entry.kind == LedgerKind::Settle));
    assert!(reservation
        .iter()
        .any(|entry| entry.kind == LedgerKind::Release));
}

#[test]
fn harvest_writes_quota_snapshot_and_hint_in_same_transaction() {
    let (connection, _facts, mut record) = launched_job();
    record.quota = Some(SubscriptionAvailability {
        subscription: record.result.binding.resolved_agent_model.harness.clone(),
        agent_model: record.result.binding.resolved_agent_model.clone(),
        weekly_remaining_pct: Some(70),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: Some(20),
        valid_until_unix: Some(3_620),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    });
    let before: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_harvest_quota_hint BEFORE INSERT ON notifications
             WHEN NEW.kind = 'snapshot_changed'
             BEGIN SELECT RAISE(ABORT, 'forced quota hint failure'); END;",
        )
        .unwrap();
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    let rolled_back: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results),
                    (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(rolled_back, before);
    connection
        .execute_batch("DROP TRIGGER fail_harvest_quota_hint;")
        .unwrap();
    assert!(matches!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    let after: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_results WHERE job_id = ?1 AND attempt = ?2),
                    (SELECT count(*) FROM snapshots WHERE kind = 'quota'),
                    (SELECT count(*) FROM notifications WHERE kind = 'snapshot_changed')",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after.0, 1);
    assert_eq!(after.1, before.1 + 1);
    assert_eq!(after.2, before.2 + 1);
}

#[test]
fn s12_6_reserve_bind_settle_once_per_attempt() {
    let (connection, _facts, record) = launched_job();
    harvest_job_result(&connection, &record, 20).unwrap();
    harvest_job_result(&connection, &record, 21).unwrap();
    let transitions: Vec<(String, i64)> = connection
        .prepare(
            "SELECT kind, count(*) FROM budget_ledger
             WHERE reservation_id = ?1 GROUP BY kind ORDER BY kind",
        )
        .unwrap()
        .query_map(
            [record.settle.as_ref().unwrap().reservation.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        transitions,
        vec![
            ("bind".into(), 1),
            ("estimate".into(), 1),
            ("release".into(), 1),
            ("reserve".into(), 1),
            ("settle".into(), 1),
        ]
    );
}

#[test]
fn dispatch_after_terminal_collected_stage_owner_is_allowed() {
    let (connection, facts, record) = launched_job();
    harvest_job_result(&connection, &record, 20).unwrap();
    let budget = thala_store::facts::load_budgets(&connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let next = dispatch_record(&facts, &budget, "after-collected-stage", 1);
    assert_eq!(
        dispatch_job(&connection, &next, 8, 21).unwrap(),
        DispatchOutcome::Dispatched
    );
}

#[test]
fn reject_close_cancels_noncurrent_uncollected_launched_job() {
    let (connection, facts, record) = launched_job();
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
        )
        .unwrap();
    thala_store::write::close_claim_with_retention(
        &connection,
        &facts.claim.id,
        &Closure::Reject {
            reason: NonEmptyString::new("reject all attempts").unwrap(),
            decided_by: DecisionId::from("reject-noncurrent-launched"),
        },
        30,
        60,
    )
    .unwrap();
    let current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 0);
    assert!(
        thala_store::facts::load_uncollected_launched_jobs(&connection)
            .unwrap()
            .iter()
            .any(|job| job.r#ref == record.job)
    );
    let cancellation: (String, String) = connection
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancellation, ("claim_rejected".into(), "core".into()));
}

#[test]
fn done_close_defensively_cancels_noncurrent_uncollected_launched_job() {
    let (connection, facts, record) = launched_job();
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
        )
        .unwrap();
    thala_store::write::close_claim_with_retention(
        &connection,
        &facts.claim.id,
        &Closure::Done(DoneRecord {
            ship_candidate: ShipCandidateId::from("done-close-ship"),
            merge_operation: OperationId::from("done-close-operation"),
            merge_commit: "done-close-commit".into(),
            closing_operations: Vec::new(),
        }),
        30,
        60,
    )
    .unwrap();
    let current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 0);
    assert!(
        thala_store::facts::load_uncollected_launched_jobs(&connection)
            .unwrap()
            .iter()
            .any(|job| job.r#ref == record.job)
    );
    let cancellation: (String, String) = connection
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancellation, ("stale_attempt".into(), "core".into()));
}

#[test]
fn s11_7_settled_reservation_refuses_relaunch() {
    let (connection, _facts, record) = launched_job();
    harvest_job_result(&connection, &record, 20).unwrap();
    assert!(!begin_launch(&connection, &record.job, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "settled-relaunch-runtime".into(),
        pid: 801,
        process_start_time: 802,
        process_group_id: 803,
        nonce: "settled-relaunch-nonce".into(),
    };
    assert!(launch_job(&connection, &record.job, &envelope, 22).is_err());
    let terminal: (String, i64) = connection
        .query_row(
            "SELECT state, terminal_collected FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![record.job.job.as_ref(), record.job.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(terminal, ("terminal".into(), 1));
}

#[test]
fn harvest_after_cancel_keeps_candidate_history_only_and_admission_refusal_does_not_rollback() {
    let (connection, mut facts, mut record) = launched_job();
    let source = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("harvest-source-tree"),
            base: CommitId::from("harvest-source-base"),
            work_diff: WorkDiffId::from("harvest-source-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &source).unwrap();
    facts.candidates.push(source);
    let source = &facts.candidates[0];
    let (base, work_diff) = match &source.identity {
        CandidateIdentity::Git {
            base, work_diff, ..
        } => (base.clone(), work_diff.clone()),
        CandidateIdentity::Blob { .. } => unreachable!(),
    };
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: "history-only-tree".into(),
            base,
            work_diff,
        },
        source.spec_version,
        Lineage {
            parent: Some(source.id.clone()),
            origin: CandidateOrigin::JobOutput(record.job.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(record.job.clone()),
                None,
                Seq(1),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    );
    record.candidate = Some(candidate.clone());
    record.evidence = Some(Evidence {
        id: thala_domain::ids::EvidenceId::from("history-only-evidence"),
        claim: facts.claim.id.clone(),
        subject: EvidenceSubject::Candidate(source.id.clone()),
        producer: EvidenceProducer::Reviewer { round: 1 },
        criteria: BTreeSet::new(),
        required_surfaces: source.surfaces(facts.spec.content_digest()).surfaces,
        verdict: EvidenceVerdict::Pass,
        origin: record.job.clone(),
        provenance: Provenance {
            agent_model: record.result.binding.resolved_agent_model.clone(),
            persona: thala_domain::persona::Persona::Reviewer,
            workflow_kind: facts.workflow.kind,
            candidate_origin: None,
        },
        freshness: None,
        accepted: true,
    });
    thala_store::write::request_job_cancel(
        &connection,
        &CancelIntent {
            job: record.job.clone(),
            reason: CancelReason::StaleAttempt,
            detail: thala_domain::ids::NonEmptyString::new("stale before harvest").unwrap(),
            origin: DecisionOrigin::Core,
        },
    )
    .unwrap();

    assert_eq!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::HistoryOnly(Vec::new()))
    );
    let stored: (Option<i64>, i64, String, i64) = connection
        .query_row(
            "SELECT c.accepted_seq, e.accepted, j.state, j.terminal_collected
             FROM candidates c JOIN evidence e ON e.evidence_id = 'history-only-evidence'
             JOIN jobs j ON j.job_id = ?1 AND j.attempt = ?2
             WHERE c.candidate_id = ?3",
            params![
                record.job.job.as_ref(),
                record.job.attempt,
                candidate.id.as_ref()
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(stored, (None, 0, "terminal".into(), 1));
}

// ---- WP13（m5-review-quality，§10.4 第 3 點）：harvest 交易內寫 review_quality ----

/// 以 reviewer 任務組出與 evidence 綁定的 quality 列（stage 取計畫中的 reviewer stage）。
fn wp13_quality(facts: &thala_domain::facts::ClaimFacts, record: &HarvestRecord) -> HarvestQuality {
    use thala_domain::evidence::{QualityCaptureKind, QualityDimensionKind as D};
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == thala_domain::persona::Persona::Reviewer)
        .unwrap()
        .id
        .clone();
    let evidence = record.evidence.as_ref().unwrap().id.clone();
    thala_domain::evidence::ReviewQualityRecord {
        evidence,
        claim: facts.claim.id.clone(),
        stage,
        reviewer: record.result.binding.resolved_agent_model.clone(),
        builder: Some(thala_domain::authorization::AgentModel {
            harness: "claude".into(),
            model: "haiku".into(),
        }),
        capture: QualityCaptureKind::Reported {
            scores: BTreeMap::from([
                (D::Correctness, 4),
                (D::Maintainability, 3),
                (D::ScopeDiscipline, 5),
                (D::TestChangeQuality, 2),
            ]),
        },
        prompt_revision: "wp13-test".into(),
        recorded_seq: Seq(0),
    }
}

type HarvestQuality = thala_domain::evidence::ReviewQualityRecord;

fn wp13_count(connection: &thala_store::connection::Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn wp13_harvest_writes_evidence_and_review_quality_in_one_transaction() {
    let (connection, facts, mut record, _) = launched_reviewer_with_candidate(true);
    record.quality = Some(wp13_quality(&facts, &record));
    assert!(matches!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    assert_eq!(wp13_count(&connection, "SELECT count(*) FROM evidence"), 1);
    let rows = thala_store::facts::load_review_quality(&connection).unwrap();
    assert_eq!(rows.len(), 1, "恰一列 review_quality");
    assert_eq!(rows[0].evidence, record.evidence.as_ref().unwrap().id);
    assert_eq!(rows[0].claim, facts.claim.id);
    assert_eq!(rows[0].reviewer, record.result.binding.resolved_agent_model);
    assert_eq!(rows[0].builder, record.quality.as_ref().unwrap().builder);
    assert_eq!(rows[0].capture, record.quality.as_ref().unwrap().capture);
    assert_eq!(rows[0].prompt_revision, "wp13-test");
    // 重放（AlreadyCollected）不得再寫 quality 列（F-RQ5）。
    assert_eq!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::AlreadyCollected
    );
    assert_eq!(
        wp13_count(&connection, "SELECT count(*) FROM review_quality"),
        1
    );
}

#[test]
fn wp13_harvest_without_quality_writes_no_review_quality_row() {
    let (connection, _facts, record, _) = launched_reviewer_with_candidate(true);
    assert!(record.quality.is_none());
    assert!(matches!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    assert_eq!(wp13_count(&connection, "SELECT count(*) FROM evidence"), 1);
    assert_eq!(
        wp13_count(&connection, "SELECT count(*) FROM review_quality"),
        0
    );
}

#[test]
fn wp13_review_quality_insert_failure_rolls_back_evidence_and_collection() {
    let (connection, facts, mut record, _) = launched_reviewer_with_candidate(true);
    record.quality = Some(wp13_quality(&facts, &record));
    connection
        .execute_batch(
            "CREATE TRIGGER wp13_fail_review_quality BEFORE INSERT ON review_quality
             BEGIN SELECT RAISE(ABORT, 'wp13 injected quality failure'); END;",
        )
        .unwrap();
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    assert_eq!(wp13_count(&connection, "SELECT count(*) FROM evidence"), 0);
    assert_eq!(
        wp13_count(&connection, "SELECT count(*) FROM job_results"),
        0
    );
    assert_eq!(
        wp13_count(
            &connection,
            "SELECT count(*) FROM jobs WHERE terminal_collected = 1"
        ),
        0
    );
    assert_eq!(
        wp13_count(&connection, "SELECT count(*) FROM review_quality"),
        0
    );
}

#[test]
fn wp13_quality_must_bind_the_same_reviewer_evidence_or_nothing_is_written() {
    // 反例一：有 quality、無 evidence。
    let (connection, facts, mut record, _) = launched_reviewer_with_candidate(true);
    record.quality = Some(wp13_quality(&facts, &record));
    record.evidence = None;
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    assert_eq!(
        wp13_count(&connection, "SELECT count(*) FROM job_results"),
        0
    );
    assert_eq!(
        wp13_count(
            &connection,
            "SELECT count(*) FROM jobs WHERE terminal_collected = 1"
        ),
        0
    );

    // 反例二：quality 綁的 evidence id 與本次 evidence 不同。
    let (connection, facts, mut record, _) = launched_reviewer_with_candidate(true);
    let mut quality = wp13_quality(&facts, &record);
    quality.evidence = thala_domain::ids::EvidenceId::from("someone-else");
    record.quality = Some(quality);
    assert!(harvest_job_result(&connection, &record, 20).is_err());
    assert_eq!(wp13_count(&connection, "SELECT count(*) FROM evidence"), 0);
    assert_eq!(
        wp13_count(&connection, "SELECT count(*) FROM job_results"),
        0
    );
}

#[test]
fn harvest_updates_builder_performance() {
    let (connection, facts, mut record) = launched_job();
    let before = thala_store::facts::load_model_performance(&connection).unwrap();
    assert_eq!(before.models[0].builder_progress.missing, 1);
    record.candidate = Some(Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("performance-tree"),
            base: CommitId::from("performance-base"),
            work_diff: WorkDiffId::from("performance-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(record.job.clone()),
        },
        Some(
            AcceptanceRecord::new(
                Some(record.job.clone()),
                None,
                Seq(1),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        ),
    ));
    assert_eq!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::Applied)
    );
    let after = thala_store::facts::load_model_performance(&connection).unwrap();
    let model = &after.models[0];
    assert_eq!(
        (
            model.builder_progress.numerator,
            model.builder_progress.denominator,
            model.builder_progress.missing
        ),
        (1, 1, 0)
    );
    assert_eq!(model.first_gate_pass.missing, 1);
    assert_eq!(model.review_findings.missing, 1);
}
