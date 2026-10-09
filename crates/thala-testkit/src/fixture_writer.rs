//! Store fixtures are assembled through the same public write paths used in production.

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{GateIdentity, GateRecord};
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{CommitId, JobId, OperationId, Seq};
use thala_domain::job::{Job, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_domain::merge_queue::{MergeQueueEvent, MergeQueueKey};
use thala_domain::digest::Digest;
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
    thala_store::write::insert_claim(connection, &materialized.claim)?;
    thala_store::write::insert_authorization_version(
        connection,
        &materialized.claim.id,
        materialized.claim.authorization_version,
        &materialized.authorization,
    )?;
    if let Some(latest) = &materialized.latest_authorization {
        if latest.version != materialized.authorization.version {
            thala_store::write::insert_authorization(connection, &materialized.claim.id, latest)?;
        }
    }
    for snapshot in materialized.snapshots.values() {
        thala_store::write::insert_snapshot_without_sequence_advance(connection, snapshot)?;
    }
    for budget in &materialized.budgets {
        thala_store::write::insert_budget(connection, budget)?;
    }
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
                created_seq: Seq(index as u64 + 1),
            });
        if record.gate != *gate {
            return Err(StoreError::InvalidData(format!(
                "gate record 與 facts 不一致：{}@{}",
                gate.id, gate.revision.0
            )));
        }
        thala_store::write::insert_gate(connection, &record)?;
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
    let candidate_commits = materialized
        .candidates
        .iter()
        .map(|candidate| {
            (
                candidate.id.clone(),
                CommitId::from(format!("candidate-{}", Digest::of(&candidate.identity))),
            )
        })
        .collect::<BTreeMap<_, _>>();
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
                    && candidate_commits.get(&record.candidate) == Some(source_commit)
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
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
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
