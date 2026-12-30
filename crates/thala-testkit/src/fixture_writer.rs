//! Store fixtures are assembled through the same public write paths used in production.

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{GateIdentity, GateRecord};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{BuildId, JobId, OperationId, Seq};
use thala_domain::job::{Job, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_domain::merge_queue::{MergeQueueEvent, MergeQueueKey};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_domain::worktree::WorktreeEvent;
use thala_store::connection::{Connection, StoreError};

/// Write one complete fixture using production store inserts, then return its persisted projection.
pub fn write_claim_facts_fixture(
    connection: &Connection,
    facts: &ClaimFacts,
) -> Result<ClaimFacts, StoreError> {
    write_claim_facts_fixture_with_gate_records(connection, facts, &[])
}

/// Write fixture facts while preserving explicitly supplied gate record sequences.
pub fn write_claim_facts_fixture_with_gate_records(
    connection: &Connection,
    facts: &ClaimFacts,
    gate_records: &[GateRecord],
) -> Result<ClaimFacts, StoreError> {
    let mut materialized = facts.clone();
    add_evidence_origin_jobs_and_results(&mut materialized)?;
    validate_accepted_gate_evidence(&materialized)?;

    thala_store::write::insert_spec(connection, &materialized.spec)?;
    if let Some(latest) = &materialized.latest_spec {
        thala_store::write::insert_spec(connection, latest)?;
    }
    thala_store::write::insert_workflow(connection, &materialized.workflow)?;
    thala_store::write::insert_claim_with_authorization_for_fixture(
        connection,
        &materialized.claim,
        &materialized.authorization,
        materialized.latest_authorization.as_ref(),
    )?;
    for snapshot in materialized.snapshots.values() {
        thala_store::write::insert_snapshot_without_sequence_advance(connection, snapshot)?;
    }
    for budget in &materialized.budgets {
        thala_store::write::insert_budget(connection, budget)?;
    }
    // 沿用資料庫的序號。先前已有紀錄時，從 1 重新編號會讓舊 gate 早於首張 claim。
    let before_gates = persisted_sequence(connection)?.0;
    let multiple_repos: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM claims WHERE repo <> ?1)",
        [materialized.claim.repo.as_ref()],
        |row| row.get(0),
    )?;
    let mut explicit_gate_records = gate_records
        .iter()
        .map(|record| (record.gate.identity(), record.clone()))
        .collect::<BTreeMap<GateIdentity, GateRecord>>();
    for (index, gate) in materialized.gates.iter().enumerate() {
        let identity = gate.identity();
        let record = explicit_gate_records
            .remove(&identity)
            .unwrap_or_else(|| GateRecord {
                gate: gate.clone(),
                source_commit: materialized
                    .gate_sources
                    .get(&identity)
                    .cloned()
                    .unwrap_or_else(|| materialized.merge_queue.current_tip.clone()),
                content_digest: thala_domain::digest::Digest::of(gate),
                created_seq: Seq(before_gates + index as u64 + 1),
            });
        if record.gate != *gate {
            return Err(StoreError::InvalidData(format!(
                "gate record 與 facts 不一致：{}@{}",
                gate.id, gate.revision.0
            )));
        }
        if multiple_repos {
            thala_store::write::insert_repo_gate(connection, &materialized.claim.repo, &record)?;
        } else {
            thala_store::write::insert_gate(connection, &record)?;
        }
    }
    if !explicit_gate_records.is_empty() {
        return Err(StoreError::InvalidData(
            "gate records 含 facts 未宣告的 revision".into(),
        ));
    }
    if let Some(plan) = &materialized.plan {
        thala_store::write::insert_plan(connection, plan)?;
    }
    for job in &materialized.jobs {
        thala_store::write::insert_job(connection, job)?;
    }
    let generated_candidate_operations = materialized
        .git_operations
        .iter()
        .filter(|operation| operation_materializes_candidate(operation))
        .map(|operation| operation.id.clone())
        .collect::<BTreeSet<_>>();
    let generated_candidate_ids = materialized
        .candidates
        .iter()
        .filter(|candidate| {
            candidate.accepted.as_ref().is_some_and(|acceptance| {
                acceptance
                    .by_operation
                    .as_ref()
                    .is_some_and(|operation| generated_candidate_operations.contains(operation))
            })
        })
        .map(|candidate| candidate.id.clone())
        .collect::<BTreeSet<_>>();
    let mut available_candidates = BTreeSet::new();
    for candidate in &materialized.candidates {
        if generated_candidate_ids.contains(&candidate.id) {
            continue;
        }
        let mut identity = candidate.clone();
        identity.accepted = None;
        thala_store::write::insert_candidate_with_touched_paths(
            connection,
            &identity,
            materialized.candidate_touched_paths.get(&candidate.id),
        )?;
        available_candidates.insert(candidate.id.clone());
    }
    for candidate in &materialized.candidates {
        if let Some(acceptance) = candidate
            .accepted
            .as_ref()
            .filter(|acceptance| acceptance.by_operation.is_none())
        {
            thala_store::write::accept_candidate(connection, &candidate.id, acceptance)?;
        }
    }
    let operations = materialized
        .git_operations
        .iter()
        .map(|operation| (operation.id.clone(), operation))
        .collect::<BTreeMap<OperationId, &GitOperation>>();
    let mut inserted_operations = BTreeSet::new();
    let mut inserted_refs = BTreeSet::new();

    // Candidate refs for root candidates make those commits available to Archive and Resync.
    // Each receipt then materializes its accepted child, which can unlock the next ref and
    // operation in a multi-level lineage.
    loop {
        let mut progressed = false;
        for record in &materialized.candidate_refs {
            if inserted_refs.contains(&record.ref_name)
                || !available_candidates.contains(&record.candidate)
            {
                continue;
            }
            let operation = operations.get(&record.created_by).ok_or_else(|| {
                StoreError::InvalidData(format!(
                    "candidate ref {} 缺少建立 operation {}",
                    record.ref_name, record.created_by
                ))
            })?;
            if operation.kind != GitOperationKind::CreateCandidateRef {
                return Err(StoreError::InvalidData(format!(
                    "candidate ref {} 的建立 operation 類型錯誤",
                    record.ref_name
                )));
            }
            if inserted_operations.insert(operation.id.clone()) {
                thala_store::write::insert_git_operation(connection, operation)?;
            }
            let mut created = record.clone();
            created.recycled_by = None;
            thala_store::write::insert_candidate_ref(connection, &created)?;
            inserted_refs.insert(record.ref_name.clone());
            progressed = true;
        }

        for operation in &materialized.git_operations {
            if inserted_operations.contains(&operation.id)
                || !operation_materializes_candidate(operation)
            {
                continue;
            }
            let Some(source_commit) = operation.expected_source.as_ref() else {
                continue;
            };
            let source_ref_ready = materialized.candidate_refs.iter().any(|record| {
                inserted_refs.contains(&record.ref_name)
                    && operations
                        .get(&record.created_by)
                        .and_then(|ref_operation| ref_operation.expected_source.as_ref())
                        == Some(source_commit)
                    && record.recycled_by.is_none()
            });
            if !source_ref_ready {
                continue;
            }
            thala_store::write::insert_git_operation(connection, operation)?;
            inserted_operations.insert(operation.id.clone());
            for candidate in &materialized.candidates {
                if candidate.accepted.as_ref().is_some_and(|acceptance| {
                    acceptance.by_operation.as_ref() == Some(&operation.id)
                }) {
                    available_candidates.insert(candidate.id.clone());
                }
            }
            progressed = true;
        }
        if !progressed {
            break;
        }
    }

    for operation in &materialized.git_operations {
        if inserted_operations.contains(&operation.id)
            || operation.ship_candidate.is_some()
            || operation.kind == GitOperationKind::CreateCandidateRef
            || operation_materializes_candidate(operation)
        {
            continue;
        }
        thala_store::write::insert_git_operation(connection, operation)?;
        inserted_operations.insert(operation.id.clone());
    }
    for candidate in &materialized.candidates {
        if generated_candidate_ids.contains(&candidate.id) {
            continue;
        }
        if let Some(acceptance) = candidate
            .accepted
            .as_ref()
            .filter(|acceptance| acceptance.by_operation.is_some())
        {
            thala_store::write::accept_candidate(connection, &candidate.id, acceptance)?;
        }
    }
    if available_candidates.len() < materialized.candidates.len() {
        let missing = materialized
            .candidates
            .iter()
            .filter(|candidate| !available_candidates.contains(&candidate.id))
            .map(|candidate| candidate.id.as_ref())
            .collect::<Vec<_>>();
        return Err(StoreError::InvalidData(format!(
            "Archive／Resync lineage 無法依賴序寫入 candidates：{missing:?}"
        )));
    }
    for ship_candidate in &materialized.ship_candidates {
        thala_store::write::insert_ship_candidate(connection, ship_candidate)?;
    }
    let mut reserved_evidence = Vec::new();
    for evidence in &materialized.evidence {
        if evidence.accepted
            && matches!(
                evidence.producer,
                thala_domain::evidence::EvidenceProducer::Gate { .. }
            )
        {
            let accepted_seq = thala_store::write::insert_evidence_pending(connection, evidence)?;
            reserved_evidence.push((evidence.id.clone(), accepted_seq));
        } else if evidence.accepted {
            thala_store::write::insert_evidence_fixture_accepted(connection, evidence)?;
        } else {
            thala_store::write::insert_evidence(connection, evidence)?;
        }
    }
    for operation in &materialized.git_operations {
        if inserted_operations.insert(operation.id.clone()) {
            thala_store::write::insert_git_operation(connection, operation)?;
        }
    }
    for judgment in &materialized.judgments {
        thala_store::write::insert_judgment(connection, judgment)?;
    }
    for decision in &materialized.decisions {
        thala_store::write::insert_decision(connection, decision)?;
    }
    for entry in &materialized.ledger {
        thala_store::write::insert_ledger_entry(connection, entry)?;
    }
    for record in &materialized.worktrees {
        thala_store::write::insert_worktree_intent(connection, &record.intent)?;
        for (_, event) in record
            .events
            .iter()
            .filter(|(_, event)| !matches!(event, WorktreeEvent::Intended))
        {
            thala_store::write::append_worktree_event(connection, &record.intent.id, event)?;
        }
    }
    for record in &materialized.candidate_refs {
        if let Some(operation) = &record.recycled_by {
            let now = record.retain_until_unix.unwrap_or(i64::MAX);
            thala_store::write::recycle_candidate_ref(
                connection,
                &record.ref_name,
                operation,
                now,
            )?;
        }
    }
    persist_queue(connection, &materialized)?;

    for result in &materialized.pending_results {
        thala_store::write::accept_job_result(
            connection,
            job_for(
                &materialized.jobs,
                &result.binding.job.job,
                result.binding.job.attempt,
            )?,
            result,
        )?;
    }
    for (evidence, accepted_seq) in reserved_evidence {
        thala_store::write::accept_evidence_g1_at_seq(connection, &evidence, accepted_seq)?;
    }
    thala_store::write::advance_sequence_to(connection, materialized.observed_seq)?;

    let has_target_snapshot = materialized.snapshots.values().any(|snapshot| {
        matches!(
            &snapshot.body,
            SnapshotBody::GitTargetTip(target)
                if target.repo == materialized.claim.repo
                    && target.branch == materialized.claim.target_branch
        )
    });
    if !has_target_snapshot {
        materialized.observed_seq = persisted_sequence(connection)?;
        return Ok(materialized);
    }
    let loaded = thala_store::facts::load_claim_facts(connection, &materialized.claim.id)?;
    if let Err(diff) = compare_fixture_round_trip(
        &materialized.candidates,
        &loaded.candidates,
        &materialized.git_operations,
        &loaded.git_operations,
        &materialized.candidate_refs,
        &materialized.pending_results,
        &loaded.pending_results,
    ) {
        panic!("fixture round-trip 不符：{diff}");
    }
    materialized.observed_seq = loaded.observed_seq;
    materialized.candidates = loaded.candidates;
    materialized.git_operations = loaded.git_operations;
    materialized.pending_results = loaded.pending_results;
    materialized.resources.running_jobs_global = loaded.resources.running_jobs_global;
    materialized.resources.running_jobs_per_subscription =
        loaded.resources.running_jobs_per_subscription;
    let active_worktrees: u32 = connection.query_row(
        "SELECT count(*) FROM worktrees w
         WHERE w.deleted_seq IS NULL AND EXISTS (
             SELECT 1 FROM worktree_events e
             WHERE e.worktree_id = w.worktree_id AND e.kind = 'created'
         )",
        [],
        |row| row.get(0),
    )?;
    materialized.resources.workspace_capacity = materialized
        .authorization
        .max_concurrent_jobs_global
        .saturating_sub(active_worktrees);
    if materialized
        .budgets
        .iter()
        .any(|budget| budget.scope == thala_domain::budget::BudgetScope::Api)
    {
        materialized.resources.api_budget_remaining = loaded.resources.api_budget_remaining;
    }
    if materialized
        .snapshots
        .values()
        .any(|snapshot| snapshot.kind == SnapshotKind::Quota)
    {
        materialized.resources.subscriptions = loaded.resources.subscriptions;
    }
    if materialized.children.is_empty() {
        materialized.children = loaded.children;
    }
    materialized.spec_latest_version = materialized
        .spec_latest_version
        .max(loaded.spec_latest_version);
    materialized.authorization_latest_version = materialized
        .authorization_latest_version
        .max(loaded.authorization_latest_version);
    materialized.pending_results.sort_by(|left, right| {
        (
            left.result_seq,
            &left.binding.job.job,
            left.binding.job.attempt,
        )
            .cmp(&(
                right.result_seq,
                &right.binding.job.job,
                right.binding.job.attempt,
            ))
    });
    Ok(materialized)
}

/// Materialize the nearest persistable projection for a both-path derivation comparison.
///
/// Both-path comparison can project explicitly supplied C4 history-only evidence into the G1
/// legal SQLite state. The returned facts expose that projection (`accepted: false`); the caller
/// retains its original pure facts separately for derivation. An implicit result downgrade fails.
pub(crate) fn write_claim_facts_fixture_for_both_paths(
    connection: &Connection,
    facts: &ClaimFacts,
) -> Result<ClaimFacts, StoreError> {
    let explicitly_supplied_result_origins = facts
        .pending_results
        .iter()
        .map(|result| result.binding.job.clone())
        .collect::<BTreeSet<_>>();
    let mut persisted = facts.clone();
    add_evidence_origin_jobs_and_results(&mut persisted)?;
    for evidence in &mut persisted.evidence {
        if !evidence.accepted
            || !matches!(
                evidence.producer,
                thala_domain::evidence::EvidenceProducer::Gate { .. }
            )
        {
            continue;
        }
        let Some(origin) = persisted
            .jobs
            .iter()
            .find(|job| job.r#ref == evidence.origin)
        else {
            return Err(StoreError::InvalidData(format!(
                "gate evidence origin job 不存在：{}",
                evidence.origin.job
            )));
        };
        let explicit_results = persisted
            .pending_results
            .iter()
            .filter(|result| result.binding.job == evidence.origin)
            .collect::<Vec<_>>();
        let has_g1_eligible_result = explicit_results.iter().any(|result| {
            matches!(
                thala_domain::job::accept_job_result(origin, result),
                thala_domain::job::ResultAcceptance::Applied
            ) && matches!(
                result.outcome,
                thala_domain::job::JobOutcome::Completed { .. }
            ) && (!matches!(
                evidence.verdict,
                thala_domain::evidence::EvidenceVerdict::Pass
            ) || result.terminal_exit == Some(0))
        });
        if !has_g1_eligible_result {
            if explicitly_supplied_result_origins.contains(&evidence.origin) {
                evidence.accepted = false;
            } else {
                return Err(StoreError::InvalidData(format!(
                    "C4: gate evidence {} 缺少明確提供且符合 G1 的結果",
                    evidence.id
                )));
            }
        }
    }
    write_claim_facts_fixture(connection, &persisted)
}

fn operation_materializes_candidate(operation: &GitOperation) -> bool {
    matches!(
        (operation.kind, operation.result.as_ref()),
        (
            GitOperationKind::Archive,
            Some(GitOperationResult::Succeeded {
                archive: Some(_),
                ..
            })
        ) | (
            GitOperationKind::Resync,
            Some(GitOperationResult::Succeeded {
                resync: Some(_),
                ..
            })
        )
    )
}

pub(crate) fn compare_fixture_round_trip(
    expected_candidates: &[Candidate],
    loaded_candidates: &[Candidate],
    expected_operations: &[GitOperation],
    loaded_operations: &[GitOperation],
    expected_candidate_refs: &[CandidateRefRecord],
    expected_results: &[JobResult],
    loaded_results: &[JobResult],
) -> Result<(), String> {
    let mut differences = Vec::new();
    let mut expected_candidates_with_receipt_children = expected_candidates.to_vec();
    for operation in expected_operations.iter().filter(|operation| {
        matches!(
            operation.kind,
            GitOperationKind::Archive | GitOperationKind::Resync
        )
    }) {
        let Some(child) = candidate_from_success_receipt(
            operation,
            expected_candidates,
            expected_operations,
            expected_candidate_refs,
        ) else {
            continue;
        };
        if let Some(declared_child) = expected_candidates_with_receipt_children
            .iter()
            .find(|candidate| candidate.id == child.id)
        {
            let mut declared_child = declared_child.clone();
            let mut derived_child = child;
            if let Some(accepted) = declared_child.accepted.as_mut() {
                accepted.seq = Seq(0);
            }
            if let Some(accepted) = derived_child.accepted.as_mut() {
                accepted.seq = Seq(0);
            }
            if declared_child != derived_child {
                differences.push(format!(
                    "candidates: declared receipt child {} differs from successful receipt",
                    declared_child.id
                ));
            }
        } else {
            expected_candidates_with_receipt_children.push(child);
        }
    }
    if let Some(diff) = duplicate_record_keys(
        "candidates",
        &expected_candidates_with_receipt_children,
        loaded_candidates,
        |candidate| candidate.id.to_string(),
    ) {
        differences.push(diff);
    }
    if let Some(diff) = compare_records(
        "candidates",
        &expected_candidates_with_receipt_children,
        loaded_candidates,
        |candidate| candidate.id.to_string(),
        |candidate| {
            if let Some(accepted) = candidate.accepted.as_mut() {
                accepted.seq = Seq(0);
            }
        },
    ) {
        differences.push(diff);
    }
    if let Some(diff) = duplicate_record_keys(
        "git_operations",
        expected_operations,
        loaded_operations,
        |operation| operation.id.to_string(),
    ) {
        differences.push(diff);
    }
    if let Some(diff) = compare_records(
        "git_operations",
        expected_operations,
        loaded_operations,
        |operation| operation.id.to_string(),
        |operation| {
            operation.requested_seq = Seq(0);
            if let Some(result) = operation.result.as_mut() {
                match result {
                    GitOperationResult::Succeeded { completed_seq, .. }
                    | GitOperationResult::Failed { completed_seq, .. } => {
                        *completed_seq = Seq(0);
                    }
                }
            }
        },
    ) {
        differences.push(diff);
    }
    if let Some(diff) = compare_records(
        "pending_results",
        expected_results,
        loaded_results,
        |result| format!("{}#{}", result.binding.job.job, result.binding.job.attempt),
        |result| result.result_seq = Seq(0),
    ) {
        differences.push(diff);
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(differences.join("; "))
    }
}

fn compare_records<T, Key, Normalize>(
    name: &str,
    expected: &[T],
    actual: &[T],
    key: Key,
    normalize: Normalize,
) -> Option<String>
where
    T: Clone + PartialEq + std::fmt::Debug,
    Key: Fn(&T) -> String,
    Normalize: Fn(&mut T),
{
    let mut expected = expected.to_vec();
    let mut actual = actual.to_vec();
    expected.iter_mut().for_each(&normalize);
    actual.iter_mut().for_each(&normalize);
    let expected = expected
        .iter()
        .map(|record| (key(record), format!("{record:?}")))
        .collect::<Vec<_>>();
    let actual = actual
        .iter()
        .map(|record| (key(record), format!("{record:?}")))
        .collect::<Vec<_>>();
    let mut expected_by_key = BTreeMap::<String, Vec<String>>::new();
    let mut actual_by_key = BTreeMap::<String, Vec<String>>::new();
    for (record_key, signature) in expected {
        expected_by_key
            .entry(record_key)
            .or_default()
            .push(signature);
    }
    for (record_key, signature) in actual {
        actual_by_key.entry(record_key).or_default().push(signature);
    }
    expected_by_key
        .values_mut()
        .for_each(|values| values.sort());
    actual_by_key.values_mut().for_each(|values| values.sort());
    let all_keys = expected_by_key
        .keys()
        .chain(actual_by_key.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let differences = all_keys
        .into_iter()
        .filter_map(|record_key| {
            let expected_values = expected_by_key.get(&record_key).cloned().unwrap_or_default();
            let actual_values = actual_by_key.get(&record_key).cloned().unwrap_or_default();
            (expected_values != actual_values).then(|| {
                let mut remaining_actual = actual_values.clone();
                let mut missing = Vec::new();
                for expected_value in &expected_values {
                    if let Some(index) = remaining_actual.iter().position(|value| value == expected_value) {
                        remaining_actual.remove(index);
                    } else {
                        missing.push(expected_value.clone());
                    }
                }
                format!(
                    "{record_key}: expected_count={}, actual_count={}, missing={missing:?}, added={remaining_actual:?}",
                    expected_values.len(),
                    actual_values.len(),
                )
            })
        })
        .collect::<Vec<_>>();
    (!differences.is_empty()).then(|| format!("{name}: {}", differences.join(", ")))
}

fn duplicate_record_keys<T, Key>(
    name: &str,
    expected: &[T],
    actual: &[T],
    key: Key,
) -> Option<String>
where
    Key: Fn(&T) -> String,
{
    let duplicates = [expected, actual]
        .into_iter()
        .flat_map(|records| {
            let mut counts = BTreeMap::<String, usize>::new();
            for record in records {
                *counts.entry(key(record)).or_default() += 1;
            }
            counts
                .into_iter()
                .filter(|(_, count)| *count > 1)
                .map(|(record_key, count)| format!("{record_key} x{count}"))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    (!duplicates.is_empty()).then(|| format!("{name}: duplicate keys={duplicates:?}"))
}

fn candidate_from_success_receipt(
    operation: &GitOperation,
    expected_candidates: &[Candidate],
    operations: &[GitOperation],
    candidate_refs: &[CandidateRefRecord],
) -> Option<Candidate> {
    let GitOperationResult::Succeeded {
        completed_seq,
        resync,
        archive,
        ..
    } = operation.result.as_ref()?
    else {
        return None;
    };
    let expected_source = operation.expected_source.as_ref()?;
    let parents = candidate_refs
        .iter()
        .filter(|candidate_ref| candidate_ref.claim == operation.claim)
        .filter_map(|candidate_ref| {
            let has_successful_source_ref = operations.iter().any(|create_ref| {
                create_ref.id == candidate_ref.created_by
                    && create_ref.claim == candidate_ref.claim
                    && create_ref.kind == GitOperationKind::CreateCandidateRef
                    && create_ref.candidate.as_ref() == Some(&candidate_ref.candidate)
                    && create_ref.expected_source.as_ref() == Some(expected_source)
                    && matches!(
                        create_ref.result.as_ref(),
                        Some(GitOperationResult::Succeeded { .. })
                    )
            });
            if !has_successful_source_ref {
                return None;
            }
            let parent = expected_candidates.iter().find(|parent| {
                parent.id == candidate_ref.candidate && parent.claim == candidate_ref.claim
            })?;
            Some(parent)
        })
        .map(|parent| (parent.id.clone(), parent))
        .collect::<BTreeMap<_, _>>();
    if parents.len() != 1 {
        return None;
    }
    let parent = *parents
        .values()
        .next()
        .expect("one resolved source candidate");
    let parent_acceptance = parent.accepted.as_ref()?;
    let from = &parent.id;
    let (identity, expected_origin) = match (operation.kind, resync, archive) {
        (GitOperationKind::Resync, Some(receipt), None) => {
            let target = operation.expected_target.as_ref()?;
            let CandidateIdentity::Git { work_diff, .. } = &parent.identity else {
                return None;
            };
            if work_diff != &receipt.work_diff {
                return None;
            }
            (
                CandidateIdentity::Git {
                    tree: receipt.tree.clone(),
                    base: target.commit.clone(),
                    work_diff: receipt.work_diff.clone(),
                },
                CandidateOrigin::Resync {
                    from: from.clone(),
                    new_base: target.commit.clone(),
                },
            )
        }
        (GitOperationKind::Archive, None, Some(receipt)) => {
            let CandidateIdentity::Git { base, .. } = &parent.identity else {
                return None;
            };
            (
                CandidateIdentity::Git {
                    tree: receipt.tree.clone(),
                    base: base.clone(),
                    work_diff: receipt.work_diff.clone(),
                },
                CandidateOrigin::Archive { from: from.clone() },
            )
        }
        _ => return None,
    };
    let acceptance = AcceptanceRecord::new(
        None,
        Some(operation.id.clone()),
        *completed_seq,
        parent_acceptance.checks.clone(),
    )
    .ok()?;
    Some(Candidate::new(
        parent.claim.clone(),
        identity,
        parent.spec_version,
        thala_domain::candidate::Lineage {
            parent: Some(parent.id.clone()),
            origin: expected_origin,
        },
        Some(acceptance),
    ))
}

fn persisted_sequence(connection: &Connection) -> Result<Seq, StoreError> {
    let value: i64 = connection.query_row(
        "SELECT next - 1 FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get(0),
    )?;
    u64::try_from(value)
        .map(Seq)
        .map_err(|_| StoreError::InvalidData(format!("SQLite 序號為負值：{value}")))
}

fn validate_accepted_gate_evidence(facts: &ClaimFacts) -> Result<(), StoreError> {
    for evidence in facts.evidence.iter().filter(|evidence| {
        evidence.accepted
            && matches!(
                evidence.producer,
                thala_domain::evidence::EvidenceProducer::Gate { .. }
            )
    }) {
        let origin = facts
            .jobs
            .iter()
            .find(|job| job.r#ref == evidence.origin)
            .ok_or_else(|| {
                StoreError::InvalidData(format!(
                    "C4: gate evidence {} 的 origin job 不存在",
                    evidence.id
                ))
            })?;
        let has_g1_result = facts
            .pending_results
            .iter()
            .filter(|result| result.binding.job == evidence.origin)
            .any(|result| {
                matches!(
                    thala_domain::job::accept_job_result(origin, result),
                    thala_domain::job::ResultAcceptance::Applied
                ) && matches!(
                    result.outcome,
                    thala_domain::job::JobOutcome::Completed { .. }
                ) && (!matches!(
                    evidence.verdict,
                    thala_domain::evidence::EvidenceVerdict::Pass
                ) || result.terminal_exit == Some(0))
            });
        if !has_g1_result {
            return Err(StoreError::InvalidData(format!(
                "C4: gate evidence {} 缺少 applied、completed 且符合 verdict 的結果",
                evidence.id
            )));
        }
    }
    Ok(())
}

fn job_for<'a>(jobs: &'a [Job], id: &JobId, attempt: u32) -> Result<&'a Job, StoreError> {
    jobs.iter()
        .find(|job| job.r#ref.job == *id && job.r#ref.attempt == attempt)
        .ok_or_else(|| {
            StoreError::InvalidData(format!("job result references missing job {id}#{attempt}"))
        })
}

fn add_evidence_origin_jobs_and_results(facts: &mut ClaimFacts) -> Result<(), StoreError> {
    let skill_list_digest = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::SkillList(list) => Some(list.list_digest()),
            _ => None,
        })
        .ok_or_else(|| StoreError::InvalidData("facts 缺少 skill_list snapshot".into()))?;
    for evidence in &facts.evidence {
        if facts.jobs.iter().any(|job| job.r#ref == evidence.origin) {
            continue;
        }
        let (candidate_input, ship_candidate_input, seed_inputs, expected_build) =
            match &evidence.subject {
                thala_domain::evidence::EvidenceSubject::Candidate(candidate_id) => {
                    let candidate = facts
                        .candidates
                        .iter()
                        .find(|candidate| &candidate.id == candidate_id)
                        .ok_or_else(|| {
                            StoreError::InvalidData(format!(
                                "evidence origin job candidate input 不存在：{candidate_id}"
                            ))
                        })?;
                    (
                        Some(candidate_id.clone()),
                        None,
                        BTreeMap::new(),
                        Some(BuildId::of_candidate(&candidate.identity)),
                    )
                }
                thala_domain::evidence::EvidenceSubject::ShipCandidate(ship_candidate_id) => {
                    let ship_candidate = facts
                        .ship_candidates
                        .iter()
                        .find(|ship_candidate| &ship_candidate.id == ship_candidate_id)
                        .ok_or_else(|| {
                            StoreError::InvalidData(format!(
                            "evidence origin job ship candidate input 不存在：{ship_candidate_id}"
                        ))
                        })?;
                    (
                        None,
                        Some(ship_candidate_id.clone()),
                        BTreeMap::new(),
                        Some(BuildId::of_integration_tree(&ship_candidate.result_tree)),
                    )
                }
                thala_domain::evidence::EvidenceSubject::CandidatePair { left, right } => {
                    let build = |candidate_id: &thala_domain::ids::CandidateId| {
                        facts
                            .candidates
                            .iter()
                            .find(|candidate| &candidate.id == candidate_id)
                            .map(|candidate| BuildId::of_candidate(&candidate.identity).0)
                            .ok_or_else(|| {
                                StoreError::InvalidData(format!(
                                "evidence origin job candidate pair input 不存在：{candidate_id}"
                            ))
                            })
                    };
                    (
                        None,
                        None,
                        BTreeMap::from([
                            ("left".to_owned(), build(left)?),
                            ("right".to_owned(), build(right)?),
                        ]),
                        None,
                    )
                }
                thala_domain::evidence::EvidenceSubject::Spec(_)
                | thala_domain::evidence::EvidenceSubject::Plan { .. } => {
                    (None, None, BTreeMap::new(), None)
                }
            };
        let stage = thala_domain::ids::StageId::from("fixture-evidence-origin");
        let runtime = RuntimeEnvelope {
            runtime_instance_id: format!(
                "fixture-runtime-{}-{}",
                evidence.origin.job, evidence.origin.attempt
            ),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "fixture".into(),
        };
        facts.jobs.push(Job {
            r#ref: evidence.origin.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.clone(),
            persona: evidence.provenance.persona,
            agent_model: evidence.provenance.agent_model.clone(),
            shell: thala_domain::job::Shell::Bash,
            stage_contract_digest: thala_domain::digest::Digest::of(&stage),
            input: thala_domain::job::InputManifest {
                skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs,
                candidate_input,
                ship_candidate_input,
                memory_bundle: None,
                expected_build,
                child_inputs: BTreeMap::new(),
            },
            reservation: thala_domain::ids::ReservationId::from(format!(
                "fixture-{}-{}",
                evidence.origin.job, evidence.origin.attempt
            )),
            generation: 0,
            state: thala_domain::job::JobState::Terminal { collected: true },
            last_runtime_envelope: Some(runtime),
            current: false,
        });
    }
    facts
        .jobs
        .sort_by(|left, right| left.r#ref.cmp(&right.r#ref));
    let gate_origins = facts
        .evidence
        .iter()
        .filter(|evidence| {
            matches!(
                evidence.producer,
                thala_domain::evidence::EvidenceProducer::Gate { .. }
            )
        })
        .map(|evidence| evidence.origin.clone())
        .collect::<BTreeSet<_>>();
    for origin in gate_origins {
        if facts
            .pending_results
            .iter()
            .any(|result| result.binding.job == origin)
        {
            continue;
        }
        let job = facts
            .jobs
            .iter_mut()
            .find(|job| job.r#ref == origin)
            .ok_or_else(|| StoreError::InvalidData("gate evidence origin job missing".into()))?;
        if job.last_runtime_envelope.is_none() {
            job.last_runtime_envelope = Some(RuntimeEnvelope {
                runtime_instance_id: format!("fixture-runtime-{}-{}", origin.job, origin.attempt),
                pid: 1,
                process_start_time: 1,
                process_group_id: 1,
                nonce: "fixture".into(),
            });
        }
        let runtime_instance_id = job
            .last_runtime_envelope
            .as_ref()
            .map(|env| env.runtime_instance_id.clone())
            .unwrap_or_default();
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: job.input.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"fixture": true}),
            },
            used_skills: Vec::new(),
            result_seq: facts.observed_seq,
            terminal_exit: Some(0),
        });
    }
    Ok(())
}

fn persist_queue(connection: &Connection, facts: &ClaimFacts) -> Result<(), StoreError> {
    let queue = &facts.merge_queue;
    match queue.position {
        Some(position) if position == queue.ahead.len() => {}
        Some(_) => {
            return Err(StoreError::InvalidData(
                "merge queue fixture position 與 ahead 長度不一致".into(),
            ))
        }
        None if !queue.ahead.is_empty() => {
            return Err(StoreError::InvalidData(
                "merge queue fixture 有 ahead claims 但沒有 position".into(),
            ))
        }
        None => return Ok(()),
    }
    let key = MergeQueueKey {
        repo: facts.claim.repo.clone(),
        branch: facts.claim.target_branch.clone(),
    };
    for ahead in &queue.ahead {
        if *ahead == facts.claim.id {
            return Err(StoreError::InvalidData(
                "merge queue fixture 不可把 claim 自身列為 ahead".into(),
            ));
        }
        let mut claim = facts.claim.clone();
        claim.id = ahead.clone();
        claim.root = ahead.clone();
        claim.parent = None;
        claim.issue = None;
        claim.closure = None;
        thala_store::write::insert_claim(connection, &claim)?;
        thala_store::merge_queue::apply_event(
            connection,
            &key,
            &MergeQueueEvent::ClaimReady {
                claim: ahead.clone(),
                seq: Seq(0),
            },
        )?;
    }
    thala_store::merge_queue::apply_event(
        connection,
        &key,
        &MergeQueueEvent::ClaimReady {
            claim: facts.claim.id.clone(),
            seq: Seq(0),
        },
    )?;
    Ok(())
}

/// 測試專用：用來寫入正式入口會拒絕的授權（已到期，或還原目標無效）。
pub fn write_expiring_authorization_fixture(
    connection: &Connection,
    claim: &thala_domain::ids::ClaimId,
    authorization: &thala_domain::authorization::Authorization,
) -> Result<(), StoreError> {
    let tx = connection.unchecked_transaction()?;
    let seq = thala_store::seq::next_seq(&tx)?;
    let n = tx.execute(
        "INSERT INTO authorization(claim_id, version, content_json, content_digest, decision_id, created_seq) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
        rusqlite::params![claim.as_ref(), authorization.version, serde_json::to_string(authorization)?, authorization.content_digest().to_string(), seq],
    )?;
    thala_store::write::witness_bump(&tx, "authorization", n)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::compare_fixture_round_trip;
    use std::collections::BTreeSet;
    use thala_domain::authorization::AgentModel;
    use thala_domain::candidate::{
        AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
        CandidateRefRecord, Lineage,
    };
    use thala_domain::digest::Digest;
    use thala_domain::git_operation::{
        ArchiveReceipt, ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
        ResyncReceipt,
    };
    use thala_domain::ids::{
        BranchName, CandidateId, ClaimId, CommitId, JobId, OperationId, RepoId, Seq, TreeId,
        WorkDiffId,
    };
    use thala_domain::job::{JobOutcome, JobRef, JobResult, JobResultBinding};
    use thala_domain::ship_candidate::TargetTip;

    fn candidate(tree: &str) -> Candidate {
        Candidate::new(
            ClaimId::from("claim"),
            CandidateIdentity::Git {
                tree: TreeId::from(tree),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        )
    }

    fn result() -> JobResult {
        JobResult {
            binding: JobResultBinding {
                job: JobRef {
                    job: JobId::from("result-job"),
                    attempt: 1,
                },
                stage_contract_digest: Digest([1; 32]),
                input_manifest_digest: Digest([2; 32]),
                runtime_instance_id: "runtime".into(),
                resolved_agent_model: AgentModel {
                    harness: "test-harness".into(),
                    model: "test-model".into(),
                },
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(17),
            terminal_exit: Some(0),
        }
    }

    #[test]
    fn m2_adv_15_fixture_round_trip_reports_missing_result_and_changed_candidate_identity() {
        let expected_candidate = candidate("tree-a");
        let expected_result = result();
        let missing_result = compare_fixture_round_trip(
            std::slice::from_ref(&expected_candidate),
            std::slice::from_ref(&expected_candidate),
            &[],
            &[],
            &[],
            std::slice::from_ref(&expected_result),
            &[],
        )
        .expect_err("a missing loaded result must fail round-trip comparison");
        assert!(missing_result.contains("pending_results"));
        assert!(missing_result.contains("result-job#1"));

        let changed_candidate = candidate("tree-b");
        let changed_identity = compare_fixture_round_trip(
            std::slice::from_ref(&expected_candidate),
            std::slice::from_ref(&changed_candidate),
            &[],
            &[],
            &[],
            std::slice::from_ref(&expected_result),
            std::slice::from_ref(&expected_result),
        )
        .expect_err("a changed candidate identity must fail round-trip comparison");
        assert!(changed_identity.contains("candidates"));
        assert!(changed_identity.contains(expected_candidate.id.as_ref()));
        assert!(changed_identity.contains(changed_candidate.id.as_ref()));
    }

    #[test]
    fn m2_adv_15_fixture_round_trip_preserves_multiple_results_for_one_attempt() {
        let expected_candidate = candidate("tree-a");
        let mut first = result();
        first.result_seq = Seq(17);
        first.used_skills = vec![("first-result".into(), Digest([1; 32]))];
        let mut second = result();
        second.result_seq = Seq(18);
        second.used_skills = vec![("second-result".into(), Digest([2; 32]))];

        let missing_earlier = compare_fixture_round_trip(
            std::slice::from_ref(&expected_candidate),
            std::slice::from_ref(&expected_candidate),
            &[],
            &[],
            &[],
            &[first.clone(), second.clone()],
            std::slice::from_ref(&second),
        )
        .expect_err("dropping the earlier same-attempt result must be detected");
        assert!(missing_earlier.contains("pending_results"));
        assert!(missing_earlier.contains("expected_count=2"));
        assert!(missing_earlier.contains("actual_count=1"));

        let mut changed_earlier = first.clone();
        changed_earlier.binding.runtime_instance_id = "wrong-runtime".into();
        let modified_earlier = compare_fixture_round_trip(
            std::slice::from_ref(&expected_candidate),
            std::slice::from_ref(&expected_candidate),
            &[],
            &[],
            &[],
            &[first, second.clone()],
            &[changed_earlier, second],
        )
        .expect_err("changing an earlier result must be detected even when a later one exists");
        assert!(modified_earlier.contains("pending_results"));
        assert!(modified_earlier.contains("result-job#1"));
    }

    fn accepted_candidate(tree: &str) -> Candidate {
        let mut candidate = candidate(tree);
        candidate.accepted = Some(
            AcceptanceRecord::new(
                Some(JobRef {
                    job: JobId::from("source-job"),
                    attempt: 1,
                }),
                None,
                Seq(10),
                CandidateChecks {
                    commit_exists: true,
                    lineage_ok: true,
                    within_allowed_scope: true,
                    branch_rules_ok: true,
                    terminal_collected: true,
                },
            )
            .unwrap(),
        );
        candidate
    }

    fn successful_create_ref(
        id: &str,
        candidate: &CandidateId,
        source: &str,
        tree: &str,
        completed_seq: u64,
    ) -> GitOperation {
        GitOperation {
            id: OperationId::from(id),
            claim: ClaimId::from("claim"),
            kind: GitOperationKind::CreateCandidateRef,
            expected_source: Some(CommitId::from(source)),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from(tree))),
            ship_candidate: None,
            candidate: Some(candidate.clone()),
            child_candidate: None,
            requested_seq: Seq(completed_seq - 1),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: None,
                completed_seq: Seq(completed_seq),
            }),
        }
    }

    fn candidate_ref(candidate: &Candidate, created_by: &GitOperation) -> CandidateRefRecord {
        CandidateRefRecord {
            claim: candidate.claim.clone(),
            candidate: candidate.id.clone(),
            ref_name: format!("refs/thala/candidates/{}/{}", candidate.claim, candidate.id),
            created_by: created_by.id.clone(),
            recycled_by: None,
            retain_until_unix: None,
        }
    }

    fn archive_receipt_fixture(from: &CandidateId) -> (GitOperation, Candidate) {
        let receipt = ArchiveReceipt {
            commit: CommitId::from("archive-commit"),
            tree: TreeId::from("archive-child-tree"),
            work_diff: WorkDiffId::from("archive-child-diff"),
            touched_paths: BTreeSet::from(["src/archive.rs".into()]),
        };
        let source = CommitId::from("source-commit-a");
        let operation = GitOperation {
            id: OperationId::from("archive-operation"),
            claim: ClaimId::from("claim"),
            kind: GitOperationKind::Archive,
            expected_source: Some(source),
            expected_target: None,
            strategy: None,
            expected_result: Some(ExpectedResult::ResultTree(receipt.tree.clone())),
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(29),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: None,
                archive: Some(receipt.clone()),
                completed_seq: Seq(30),
            }),
        };
        let acceptance = AcceptanceRecord::new(
            None,
            Some(operation.id.clone()),
            Seq(30),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap();
        let child = Candidate::new(
            ClaimId::from("claim"),
            CandidateIdentity::Git {
                tree: receipt.tree,
                base: CommitId::from("base"),
                work_diff: receipt.work_diff,
            },
            1,
            Lineage {
                parent: Some(from.clone()),
                origin: CandidateOrigin::Archive { from: from.clone() },
            },
            Some(acceptance),
        );
        (operation, child)
    }

    fn resync_receipt_fixture(from: &CandidateId) -> (GitOperation, Candidate) {
        let receipt = ResyncReceipt {
            commit: CommitId::from("resync-commit"),
            tree: TreeId::from("resync-child-tree"),
            work_diff: WorkDiffId::from("diff"),
            touched_paths: BTreeSet::from(["src/resync.rs".into()]),
        };
        let new_base = CommitId::from("resync-new-base");
        let operation = GitOperation {
            id: OperationId::from("resync-operation"),
            claim: ClaimId::from("claim"),
            kind: GitOperationKind::Resync,
            expected_source: Some(CommitId::from("source-commit-a")),
            expected_target: Some(TargetTip {
                repo: RepoId::from("repo"),
                branch: BranchName::from("main"),
                commit: new_base.clone(),
            }),
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(39),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: None,
                resync: Some(receipt.clone()),
                archive: None,
                completed_seq: Seq(40),
            }),
        };
        let acceptance = AcceptanceRecord::new(
            None,
            Some(operation.id.clone()),
            Seq(40),
            CandidateChecks {
                commit_exists: true,
                lineage_ok: true,
                within_allowed_scope: true,
                branch_rules_ok: true,
                terminal_collected: true,
            },
        )
        .unwrap();
        let child = Candidate::new(
            ClaimId::from("claim"),
            CandidateIdentity::Git {
                tree: receipt.tree,
                base: new_base.clone(),
                work_diff: receipt.work_diff,
            },
            1,
            Lineage {
                parent: Some(from.clone()),
                origin: CandidateOrigin::Resync {
                    from: from.clone(),
                    new_base,
                },
            },
            Some(acceptance),
        );
        (operation, child)
    }

    #[test]
    fn m2_adv_32_fixture_round_trip_requires_archive_and_resync_receipt_children() {
        let source = accepted_candidate("source-tree");
        let create = successful_create_ref(
            "create-source-ref",
            &source.id,
            "source-commit-a",
            "source-tree",
            20,
        );
        let source_ref = candidate_ref(&source, &create);

        for (operation, child) in [
            archive_receipt_fixture(&source.id),
            resync_receipt_fixture(&source.id),
        ] {
            let operations = vec![create.clone(), operation.clone()];
            let expected = std::slice::from_ref(&source);
            let loaded = vec![source.clone(), child];
            assert!(compare_fixture_round_trip(
                expected,
                &loaded,
                &operations,
                &operations,
                std::slice::from_ref(&source_ref),
                &[],
                &[],
            )
            .is_ok());

            let missing_child = compare_fixture_round_trip(
                expected,
                expected,
                &operations,
                &operations,
                std::slice::from_ref(&source_ref),
                &[],
                &[],
            )
            .expect_err("dropping a receipt-derived child from loaded facts must fail");
            assert!(missing_child.contains("candidates"));
        }
    }

    #[test]
    fn m2_adv_15_receipt_child_lineage_is_resolved_from_successful_source_ref() {
        let source_a = accepted_candidate("tree-a");
        let source_b = accepted_candidate("tree-b");
        let create_a = successful_create_ref(
            "create-ref-a",
            &source_a.id,
            "source-commit-a",
            "tree-a",
            20,
        );
        let create_b = successful_create_ref(
            "create-ref-b",
            &source_b.id,
            "source-commit-b",
            "tree-b",
            21,
        );
        let refs = vec![
            candidate_ref(&source_a, &create_a),
            candidate_ref(&source_b, &create_b),
        ];
        let (archive, correct_child) = archive_receipt_fixture(&source_a.id);
        let operations = vec![create_a, create_b, archive];
        let expected = vec![source_a.clone(), source_b.clone()];
        let loaded = vec![source_a.clone(), source_b.clone(), correct_child.clone()];

        assert!(compare_fixture_round_trip(
            &expected,
            &loaded,
            &operations,
            &operations,
            &refs,
            &[],
            &[],
        )
        .is_ok());

        let wrong_parent_child = match &correct_child.identity {
            CandidateIdentity::Git {
                tree,
                base,
                work_diff,
            } => Candidate::new(
                correct_child.claim.clone(),
                CandidateIdentity::Git {
                    tree: tree.clone(),
                    base: base.clone(),
                    work_diff: work_diff.clone(),
                },
                correct_child.spec_version,
                Lineage {
                    parent: Some(source_b.id.clone()),
                    origin: CandidateOrigin::Archive {
                        from: source_b.id.clone(),
                    },
                },
                correct_child.accepted.clone(),
            ),
            CandidateIdentity::Blob { .. } => unreachable!("archive receipt is Git"),
        };
        let wrong_lineage = compare_fixture_round_trip(
            &expected,
            &[source_a, source_b, wrong_parent_child],
            &operations,
            &operations,
            &refs,
            &[],
            &[],
        )
        .expect_err("receipt child parent must come from its source commit ref");
        assert!(wrong_lineage.contains("candidates"));
        assert!(wrong_lineage.contains("archive-child"));
    }

    #[test]
    fn m2_adv_15_round_trip_reports_duplicate_candidate_and_operation_keys() {
        let duplicate_candidate = candidate("duplicate-candidate");
        let candidate_error = compare_fixture_round_trip(
            &[duplicate_candidate.clone(), duplicate_candidate.clone()],
            &[duplicate_candidate.clone(), duplicate_candidate.clone()],
            &[],
            &[],
            &[],
            &[],
            &[],
        )
        .expect_err("duplicate candidate identity keys must be reported");
        assert!(candidate_error.contains("candidates: duplicate keys"));

        let operation = successful_create_ref(
            "duplicate-create-ref",
            &CandidateId::from("candidate"),
            "source",
            "tree",
            2,
        );
        let operation_error = compare_fixture_round_trip(
            &[],
            &[],
            &[operation.clone(), operation.clone()],
            &[operation.clone(), operation],
            &[],
            &[],
            &[],
        )
        .expect_err("duplicate operation identity keys must be reported");
        assert!(operation_error.contains("git_operations: duplicate keys"));
    }
}
