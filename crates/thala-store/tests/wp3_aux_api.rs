use thala_domain::authorization::AgentModel;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units, UsageRecord, UsageSourceKind};
use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
use thala_domain::digest::Digest;
use thala_domain::forge::{
    ForgeEtagRecord, ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason, ForgeRefreshVerdict,
    ForgeResponseKind,
};
use thala_domain::git_operation::{
    ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
};
use thala_domain::ids::{BudgetId, CommitId, OperationId, Seq, TreeId, WorkDiffId};
use thala_domain::release::{
    PromotionEvent, PromotionId, PromotionOutcome, PromotionStateKind, RefreshKind, ReleaseId,
    ReleasePromotionRecord, VolumeSetKey,
};
use thala_domain::resource::{FallbackTrace, SubscriptionAvailability};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, ShipRefRecord, TargetTip};
use thala_domain::snapshot::SnapshotBody;
use thala_store::connection::open_in_memory;
use thala_store::facts::{
    load_cost_view, load_external_api_budget, load_forge_etag, load_forge_refresh_requests,
    load_job_selection_trace, load_refresh_freshness, load_volume_identity,
};
use thala_store::write::{
    dispatch_job, insert_budget, record_forge_api_response, record_forge_etag,
    record_git_operation_result_with_ship_candidate_and_ref, record_job_selection_trace,
    record_job_usage, record_refresh_freshness, record_volume_identity, request_forge_refresh,
    reserve_forge_api_request, DispatchOutcome,
};
mod common;

use common::m3::{dispatch_record, seeded_m3};

#[test]
fn m4_wp3_discovery_batch_rolls_back_agent_and_quota_together() {
    let connection = open_in_memory().unwrap();
    let agent = SnapshotBody::AgentCapability {
        available: Vec::new(),
        discovered: Vec::new(),
    };
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: AgentModel {
            harness: "codex".into(),
            model: "fixture-model".into(),
        },
        weekly_remaining_pct: Some(80),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(9_000),
        five_hour_reset_unix: None,
        observed_unix: Some(1_000),
        valid_until_unix: Some(9_000),
        weekly_observed_unix: Some(1_000),
        five_hour_observed_unix: None,
    };
    connection
        .execute_batch(
            "CREATE TRIGGER reject_quota_snapshot BEFORE INSERT ON snapshots
             WHEN NEW.kind = 'quota' BEGIN SELECT RAISE(ABORT, 'reject quota'); END;",
        )
        .unwrap();

    assert!(
        thala_store::write::persist_discovery_batch(&connection, &agent, Some(&quota), 1_000)
            .is_err()
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM snapshots", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn m4_wp3_refresh_and_volume_facts_roundtrip_without_rewriting_identity() {
    let connection = open_in_memory().unwrap();
    let key = VolumeSetKey("volume-set-a".into());
    record_volume_identity(&connection, &key, 100).unwrap();
    record_volume_identity(&connection, &key, 200).unwrap();
    assert_eq!(load_volume_identity(&connection).unwrap(), Some((key, 100)));

    record_refresh_freshness(&connection, RefreshKind::DockerApiProbe, 100, None).unwrap();
    record_refresh_freshness(
        &connection,
        RefreshKind::DockerApiProbe,
        200,
        Some("probe failed"),
    )
    .unwrap();
    let rows = load_refresh_freshness(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].last_ok_unix, Some(100));
    assert_eq!(rows[0].last_error.as_deref(), Some("probe failed"));
}

#[test]
fn m4_wp3_forge_refresh_merges_pending_keys_and_charges_before_spawn() {
    let connection = open_in_memory().unwrap();
    let intent = ForgeRefreshIntent {
        key: ForgeObjectKey("provider:github".into()),
        reason: ForgeRefreshReason::Periodic,
        claim: None,
        requested_seq: Seq(0),
    };
    assert!(request_forge_refresh(&connection, &intent).unwrap());
    assert!(!request_forge_refresh(&connection, &intent).unwrap());
    assert_eq!(
        load_forge_refresh_requests(&connection, true)
            .unwrap()
            .len(),
        1
    );

    assert_eq!(
        reserve_forge_api_request(&connection, 3_600, 1, 3_600).unwrap(),
        ForgeRefreshVerdict::Allowed
    );
    assert!(matches!(
        reserve_forge_api_request(&connection, 3_601, 1, 3_600).unwrap(),
        ForgeRefreshVerdict::BudgetExhausted { until_unix: 7_200 }
    ));
    record_forge_api_response(
        &connection,
        3_600,
        3_610,
        1,
        3_600,
        &ForgeResponseKind::NotModified,
    )
    .unwrap();
    let budget = load_external_api_budget(&connection, 3_611, 1, 3_600).unwrap();
    assert_eq!(budget.used_requests, 1);

    let etag = ForgeEtagRecord {
        key: intent.key.clone(),
        etag: Some("etag-1".into()),
        last_response: ForgeResponseKind::NotModified,
        fetched_unix: 3_610,
    };
    record_forge_etag(&connection, &etag, None).unwrap();
    assert_eq!(
        load_forge_etag(&connection, &intent.key).unwrap(),
        Some(etag)
    );
}

#[test]
fn m4_wp3_late_forge_response_carries_backoff_into_current_window() {
    let connection = open_in_memory().unwrap();
    assert_eq!(
        reserve_forge_api_request(&connection, 3_590, 5, 3_600).unwrap(),
        ForgeRefreshVerdict::Allowed
    );
    assert_eq!(
        reserve_forge_api_request(&connection, 3_600, 5, 3_600).unwrap(),
        ForgeRefreshVerdict::Allowed
    );

    record_forge_api_response(
        &connection,
        0,
        3_610,
        5,
        3_600,
        &ForgeResponseKind::TooManyRequests {
            retry_after_secs: Some(600),
            reset_unix: None,
        },
    )
    .unwrap();

    assert_eq!(
        reserve_forge_api_request(&connection, 3_611, 5, 3_600).unwrap(),
        ForgeRefreshVerdict::Deferred { until_unix: 4_210 }
    );
}

#[test]
fn m4_wp3_late_forge_response_carries_backoff_when_current_window_is_missing() {
    let connection = open_in_memory().unwrap();
    assert_eq!(
        reserve_forge_api_request(&connection, 9, 5, 10).unwrap(),
        ForgeRefreshVerdict::Allowed
    );
    assert_eq!(
        reserve_forge_api_request(&connection, 10, 5, 10).unwrap(),
        ForgeRefreshVerdict::Allowed
    );

    record_forge_api_response(
        &connection,
        0,
        21,
        5,
        10,
        &ForgeResponseKind::TooManyRequests {
            retry_after_secs: Some(60),
            reset_unix: None,
        },
    )
    .unwrap();

    assert_eq!(
        reserve_forge_api_request(&connection, 22, 5, 10).unwrap(),
        ForgeRefreshVerdict::Deferred { until_unix: 81 }
    );
}

#[test]
fn m4_wp3_cost_view_and_selection_trace_use_persisted_usage() {
    let (connection, facts, budget) = seeded_m3(4);
    let record = dispatch_record(&facts, &budget, "cost-view", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    let usage = UsageRecord {
        job: record.job.r#ref.clone(),
        agent_model: record.job.agent_model.clone(),
        source: UsageSourceKind::HarnessEvents,
        input_tokens: 120,
        output_tokens: 40,
        cache_read_tokens: 10,
        cache_write_tokens: 5,
        cost_micros: Some(25),
    };
    record_job_usage(&connection, &usage, record.reserve.amount, Units(0)).unwrap();
    let trace = FallbackTrace {
        candidates: Vec::new(),
        excluded: Vec::new(),
        reason: None,
        skipped: Vec::new(),
        selected: Some(record.job.agent_model.clone()),
        entered_api: false,
        api_budget_remaining: None,
        api_estimate: None,
        refusal: None,
        tier: None,
        quota_gate_notes: Vec::new(),
        scheduling: None,
    };
    record_job_selection_trace(&connection, &record.job.r#ref, &trace).unwrap();
    assert_eq!(
        load_job_selection_trace(&connection, &record.job.r#ref).unwrap(),
        Some(trace)
    );

    let cost = load_cost_view(&connection, &facts.claim.id).unwrap();
    assert_eq!(cost.claim_tokens, 160);
    assert_eq!(cost.root_tokens, 160);
    assert_eq!(cost.cost_micros, Some(25));
    assert_eq!(cost.unobserved_jobs, 0);
}

#[test]
fn m4_wp3_form_ship_candidate_and_ship_ref_commit_atomically() {
    let (connection, facts, _budget) = seeded_m3(2);
    let candidate = Candidate::new(
        facts.claim.id.clone(),
        CandidateIdentity::Git {
            tree: TreeId::from("ship-ref-source-tree"),
            base: CommitId::from("ship-ref-source-base"),
            work_diff: WorkDiffId::from("ship-ref-source-diff"),
        },
        facts.spec.version,
        Lineage {
            parent: None,
            origin: CandidateOrigin::Imported,
        },
        None,
    );
    thala_store::write::insert_candidate(&connection, &candidate).unwrap();
    let source = candidate.id.clone();
    let target = TargetTip {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
        commit: CommitId::from("ship-ref-target"),
    };
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.clone(),
        target.clone(),
        MergeStrategy::MergeCommit,
        TreeId::from("ship-ref-result-tree"),
        None,
        Seq(150),
    );
    let operation = GitOperation {
        id: OperationId::from("ship-ref-form-operation"),
        claim: facts.claim.id.clone(),
        kind: GitOperationKind::FormShipCandidate,
        expected_source: Some(CommitId::from("ship-ref-source")),
        expected_target: Some(target),
        strategy: Some(MergeStrategy::MergeCommit),
        expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
        ship_candidate: None,
        candidate: Some(source),
        child_candidate: None,
        requested_seq: Seq(140),
        result: None,
    };
    thala_store::write::insert_git_operation(&connection, &operation).unwrap();
    let result = GitOperationResult::Succeeded {
        receipt: None,
        ship_candidate: Some(ship.id.clone()),
        pr_number: None,
        resync: None,
        archive: None,
        completed_seq: Seq(151),
    };
    let ship_ref = ShipRefRecord {
        ship_candidate: ship.id.clone(),
        claim: facts.claim.id.clone(),
        reference: format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id),
        created_seq: Seq(152),
        recycled_seq: None,
    };
    connection
        .execute_batch(
            "CREATE TRIGGER reject_ship_ref BEFORE INSERT ON ship_refs
             BEGIN SELECT RAISE(ABORT, 'forced ship ref failure'); END;",
        )
        .unwrap();

    assert!(record_git_operation_result_with_ship_candidate_and_ref(
        &connection,
        &operation.id,
        &result,
        &ship,
        &ship_ref,
    )
    .is_err());
    assert_eq!(
        connection
            .query_row(
                "SELECT (SELECT count(*) FROM ship_candidates WHERE ship_candidate_id = ?1),
                        (SELECT count(*) FROM ship_refs WHERE ship_candidate_id = ?1),
                        (SELECT count(*) FROM git_operations
                         WHERE operation_id = ?2 AND result_kind IS NOT NULL)",
                rusqlite::params![ship.id.as_ref(), operation.id.as_ref()],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?
                )),
            )
            .unwrap(),
        (0, 0, 0)
    );

    connection
        .execute_batch("DROP TRIGGER reject_ship_ref;")
        .unwrap();
    record_git_operation_result_with_ship_candidate_and_ref(
        &connection,
        &operation.id,
        &result,
        &ship,
        &ship_ref,
    )
    .unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT (SELECT count(*) FROM ship_candidates WHERE ship_candidate_id = ?1),
                        (SELECT count(*) FROM ship_refs WHERE ship_candidate_id = ?1),
                        (SELECT count(*) FROM git_operations
                         WHERE operation_id = ?2 AND result_kind = 'succeeded')",
                rusqlite::params![ship.id.as_ref(), operation.id.as_ref()],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?
                )),
            )
            .unwrap(),
        (1, 1, 1)
    );
}

#[test]
fn m4_wp3_release_promotion_rejects_conflicting_backup_identity() {
    let connection = open_in_memory().unwrap();
    connection
        .execute(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES ('release-after', '{}', 'sha256', 1)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES ('release-before', '{}', 'sha256-before', 0)",
            [],
        )
        .unwrap();
    let id = PromotionId("promotion-backup-identity".into());
    let requested = ReleasePromotionRecord {
        id: id.clone(),
        from: Some(ReleaseId("release-before".into())),
        to: ReleaseId("release-after".into()),
        approved_sha256: Digest([1; 32]),
        origin: "test".into(),
        state: PromotionStateKind::Requested,
        backup: None,
        backup_sha256: None,
        reason: None,
        requested_seq: Seq(0),
        updated_seq: Seq(0),
    };
    thala_store::write::insert_release_promotion(&connection, &requested).unwrap();

    let first_digest = Digest([2; 32]);
    let first = thala_store::write::advance_release_promotion(
        &connection,
        &id,
        &PromotionEvent::BackupWritten {
            path: "/backup/first.db".into(),
        },
        Some(&first_digest),
    )
    .unwrap();
    assert_eq!(first.0.backup.as_deref(), Some("/backup/first.db"));
    assert_eq!(first.0.backup_sha256, Some(first_digest));
    assert_eq!(first.1, PromotionOutcome::SwitchNow);

    let replay = thala_store::write::advance_release_promotion(
        &connection,
        &id,
        &PromotionEvent::BackupWritten {
            path: "/backup/first.db".into(),
        },
        Some(&first_digest),
    )
    .unwrap();
    assert_eq!(replay.0.backup.as_deref(), Some("/backup/first.db"));
    assert_eq!(replay.0.backup_sha256, Some(first_digest));

    let conflicting_digest = thala_store::write::advance_release_promotion(
        &connection,
        &id,
        &PromotionEvent::BackupWritten {
            path: "/backup/first.db".into(),
        },
        Some(&Digest([3; 32])),
    );
    assert!(conflicting_digest.is_err());

    let stored: (String, String) = connection
        .query_row(
            "SELECT backup_path, backup_sha256 FROM release_promotions WHERE promotion_id = ?1",
            [id.0.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored.0, "/backup/first.db");
    assert_eq!(stored.1, first_digest.to_string());

    let conflicting_path = thala_store::write::advance_release_promotion(
        &connection,
        &id,
        &PromotionEvent::BackupWritten {
            path: "/backup/second.db".into(),
        },
        Some(&first_digest),
    );
    assert!(conflicting_path.is_err());

    let stored_after_path_conflict: (String, String) = connection
        .query_row(
            "SELECT backup_path, backup_sha256 FROM release_promotions WHERE promotion_id = ?1",
            [id.0.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored_after_path_conflict.0, "/backup/first.db");
    assert_eq!(stored_after_path_conflict.1, first_digest.to_string());
}

#[test]
fn m4_wp3_release_promotion_requires_digest_before_backup_written_commits() {
    let connection = open_in_memory().unwrap();
    connection
        .execute(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES ('release-digest-required', '{}', 'sha256', 1)",
            [],
        )
        .unwrap();
    let id = PromotionId("promotion-digest-required".into());
    let requested = ReleasePromotionRecord {
        id: id.clone(),
        from: None,
        to: ReleaseId("release-digest-required".into()),
        approved_sha256: Digest([1; 32]),
        origin: "test".into(),
        state: PromotionStateKind::Requested,
        backup: None,
        backup_sha256: None,
        reason: None,
        requested_seq: Seq(0),
        updated_seq: Seq(0),
    };
    thala_store::write::insert_release_promotion(&connection, &requested).unwrap();
    let before_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();

    assert!(thala_store::write::advance_release_promotion(
        &connection,
        &id,
        &PromotionEvent::BackupWritten {
            path: "/backup/required.db".into(),
        },
        None,
    )
    .is_err());
    let after: (String, Option<String>, i64, i64) = connection
        .query_row(
            "SELECT state, backup_sha256, requested_seq, updated_seq
             FROM release_promotions WHERE promotion_id = ?1",
            [id.0.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    let after_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after, ("requested".into(), None, 1, 1));
    assert_eq!(after_seq, before_seq);
}

#[test]
fn m4_wp3_api_budget_versions_handle_v_prefixed_profiles_and_malformed_ids() {
    for profile in ["vllm", "v1", "v2"] {
        let (connection, facts, claim_budget) = seeded_m3(4);
        for (version, limit) in [(1, 20), (2, 100)] {
            let budget = Budget::new(
                BudgetId::from(format!("api:pi:{profile}:v{version}")),
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: format!("pi:{profile}"),
                },
                Units(limit),
            )
            .unwrap();
            insert_budget(&connection, &budget).unwrap();
        }
        let malformed = Budget::new(
            BudgetId::from(format!("api:pi:{profile}:invalid")),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: format!("pi:{profile}"),
            },
            Units(10_000),
        )
        .unwrap();
        insert_budget(&connection, &malformed).unwrap();
        assert!(thala_store::facts::load_claim_facts(&connection, &facts.claim.id).is_ok());

        let mut record = dispatch_record(&facts, &claim_budget, &format!("profile-{profile}"), 1);
        record.job.agent_model = AgentModel {
            harness: "pi".into(),
            model: "test-model".into(),
        };
        assert_eq!(
            thala_store::write::dispatch_job_with_api_budget(
                &connection,
                &record,
                8,
                10,
                Some(profile),
                Some(Units(50)),
                &common::m3::pi_provider_mapping(&record.job.agent_model),
            )
            .unwrap(),
            DispatchOutcome::Dispatched,
            "profile {profile} should select v2 and ignore malformed IDs"
        );
        let selected: String = connection
            .query_row(
                "SELECT budget_id FROM job_api_reservations WHERE job_id = ?1 AND attempt = 1",
                [format!("profile-{profile}")],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(selected, format!("api:pi:{profile}:v2"));
    }
}
