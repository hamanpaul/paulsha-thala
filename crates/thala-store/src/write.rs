//! Append-only writes and the few explicitly authorized one-time accept/close transitions.
//!
//! Every public mutation starts a `BEGIN IMMEDIATE` transaction. Helpers ending in `_tx`
//! participate in a caller-owned transaction and never commit it.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::authorization::Authorization;
use thala_domain::budget::{Budget, BudgetOwner, LedgerEntry};
use thala_domain::candidate::{Candidate, CandidateIdentity};
use thala_domain::claim::Claim;
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::{canonical_json, Digest};
use thala_domain::evidence::Evidence;
use thala_domain::facts::ClaimFacts;
use thala_domain::git_operation::{GitOperation, GitOperationResult};
use thala_domain::ids::{CandidateId, ClaimId, DecisionId, EvidenceId, OperationId, Seq};
use thala_domain::job::{
    accept_job_result as compare_job_result, Job, JobOutcome, JobResult, ResultAcceptance,
};
use thala_domain::judgment::Judgment;
use thala_domain::plan::Plan;
use thala_domain::preparation::Preparation;
use thala_domain::ship_candidate::{ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody};
use thala_domain::spec::Spec;
use thala_domain::workflow::{Workflow, WorkflowIdentity, WorkflowKind};

use crate::connection::StoreError;
use crate::merge_queue;
use crate::seq::next_seq;

fn immediate<T>(
    connection: &rusqlite::Connection,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    let result = operation(&tx)?;
    tx.commit()?;
    Ok(result)
}

trait JsonValue {
    fn canonical(&self) -> Result<String, StoreError>;
    fn value(&self) -> Result<serde_json::Value, StoreError>;
}

macro_rules! impl_json_value {
    ($($value_type:ty),+ $(,)?) => {
        $(
            impl JsonValue for $value_type {
                fn canonical(&self) -> Result<String, StoreError> {
                    String::from_utf8(canonical_json(self))
                        .map_err(|error| StoreError::InvalidData(format!("JSON 不是 UTF-8：{error}")))
                }
                fn value(&self) -> Result<serde_json::Value, StoreError> {
                    Ok(serde_json::to_value(self)?)
                }
            }
        )+
    };
}

impl_json_value!(
    thala_domain::spec::Spec,
    Workflow,
    thala_domain::closure::Closure,
    Authorization,
    thala_domain::snapshot::SnapshotBody,
    Plan,
    thala_domain::candidate::AcceptanceRecord,
    thala_domain::candidate::Lineage,
    thala_domain::ship_candidate::ConflictInfo,
    thala_domain::ship_candidate::MergeStrategy,
    thala_domain::persona::Persona,
    thala_domain::job::Shell,
    thala_domain::job::InputManifest,
    Vec<thala_domain::evidence::Finding>,
    BTreeSet<thala_domain::ids::AcceptanceCriterionId>,
    BTreeMap<thala_domain::candidate::Surface, Digest>,
    thala_domain::evidence::Provenance,
    thala_domain::evidence::FreshnessRule,
    serde_json::Value,
    thala_domain::judgment::QualificationKey,
    thala_domain::judgment::JudgmentOutcome,
    thala_domain::judgment::JudgmentRequest,
    thala_domain::decision::DecisionKind,
    thala_domain::git_operation::GitOperationKind,
    thala_domain::git_operation::GitOperationFailure,
    thala_domain::job::FailureClass,
    Vec<thala_domain::job::BindingMismatch>,
    thala_domain::job::JobResultBinding,
    Vec<(String, Digest)>,
    thala_domain::budget::LedgerKind,
    thala_domain::judgment::JudgmentPoint,
);

fn json<T: JsonValue + ?Sized>(value: &T) -> Result<String, StoreError> {
    value.canonical()
}

fn enum_tag<T: JsonValue + ?Sized>(value: &T) -> Result<String, StoreError> {
    let value = value.value()?;
    match value {
        serde_json::Value::String(name) => Ok(name),
        serde_json::Value::Object(map) => map
            .into_iter()
            .next()
            .map(|(name, _)| name)
            .ok_or_else(|| StoreError::InvalidData("空 enum object".into())),
        _ => Err(StoreError::InvalidData("無法取得 enum tag".into())),
    }
}

fn workflow_kind(kind: WorkflowKind) -> &'static str {
    match kind {
        WorkflowKind::ClassifyChildren => "classify_children",
        WorkflowKind::MultiProducerIntegrate => "multi_producer_integrate",
        WorkflowKind::CrossValidation => "cross_validation",
        WorkflowKind::GenerateSelect => "generate_select",
        WorkflowKind::CompareTournament => "compare_tournament",
        WorkflowKind::SatisfyUntilDone => "satisfy_until_done",
    }
}

fn identity_text(identity: &WorkflowIdentity) -> Result<String, StoreError> {
    Ok(serde_json::from_value::<String>(serde_json::to_value(
        identity,
    )?)?)
}

fn sqlite_seq(seq: Seq) -> Result<i64, StoreError> {
    i64::try_from(seq.0).map_err(|_| StoreError::InvalidData("序號超出 SQLite INTEGER 範圍".into()))
}

fn closure_json(closure: &Closure) -> Result<String, StoreError> {
    match closure {
        Closure::Done(_) => json(closure),
        Closure::Reject { reason, decided_by } => {
            json(&serde_json::json!({"reason": reason.as_str(), "decided_by": decided_by}))
        }
    }
}

fn bump_sequence(tx: &Transaction<'_>, seq: Seq) -> Result<(), StoreError> {
    let next = sqlite_seq(seq)?.saturating_add(1);
    tx.execute(
        "UPDATE sequence SET next = max(next, ?1) WHERE name = 'facts'",
        [next],
    )?;
    Ok(())
}

fn allocate_seq(tx: &Transaction<'_>) -> Result<i64, StoreError> {
    next_seq(tx)
}

/// Insert an immutable spec version. The digest is always stored as lowercase hexadecimal.
pub fn insert_spec(connection: &rusqlite::Connection, spec: &Spec) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_spec_tx(tx, spec))
}

pub(crate) fn insert_spec_tx(tx: &Transaction<'_>, spec: &Spec) -> Result<(), StoreError> {
    if let Some(candidate) = &spec.derived_from {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM candidates WHERE candidate_id = ?1)",
            [candidate.as_ref()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::InvalidData(format!(
                "spec derived_from candidate 不存在：{candidate}"
            )));
        }
    }
    let created_seq = allocate_seq(tx)?;
    let content_json = json(spec)?;
    let digest = spec.content_digest().to_string();
    tx.execute(
        "INSERT INTO specs(spec_id, version, content_json, content_digest, derived_from_candidate_id, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![spec.id.as_ref(), spec.version, content_json, digest, spec.derived_from.as_ref().map(CandidateId::as_ref), created_seq],
    )?;
    invalidate_spec_input_jobs_tx(tx, spec)?;
    Ok(())
}

fn invalidate_spec_input_jobs_tx(tx: &Transaction<'_>, spec: &Spec) -> Result<(), StoreError> {
    let mut statement =
        tx.prepare("SELECT claim_id FROM claims WHERE spec_id = ?1 AND spec_version < ?2")?;
    let claim_ids = statement
        .query_map(params![spec.id.as_ref(), spec.version], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    for claim_id in claim_ids {
        let plan_json: Option<String> = tx
            .query_row(
                "SELECT content_json FROM plans WHERE claim_id = ?1 ORDER BY revision DESC LIMIT 1",
                [&claim_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(plan_json) = plan_json else {
            continue;
        };
        let plan: Plan = serde_json::from_str(&plan_json)?;
        for stage in plan
            .stages
            .iter()
            .filter(|stage| stage.inputs.contains(&thala_domain::plan::StageInput::Spec))
        {
            tx.execute(
                "UPDATE jobs SET is_current = 0 WHERE claim_id = ?1 AND stage_id = ?2 AND state = 'launched' AND is_current = 1",
                params![claim_id, stage.id.as_ref()],
            )?;
        }
    }
    Ok(())
}

/// Insert an immutable typed workflow by its canonical composition identity.
pub fn insert_workflow(
    connection: &rusqlite::Connection,
    workflow: &Workflow,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_workflow_tx(tx, workflow))
}

pub(crate) fn insert_workflow_tx(
    tx: &Transaction<'_>,
    workflow: &Workflow,
) -> Result<(), StoreError> {
    workflow
        .validate()
        .map_err(|_| StoreError::InvalidData("workflow 定義不符合領域規則".into()))?;
    let identity = identity_text(&workflow.identity())?;
    let definition = json(workflow)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT definition_json FROM workflows WHERE workflow_identity = ?1",
            [&identity],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        if existing != definition {
            return Err(StoreError::InvalidData(format!(
                "workflow identity 已綁定不同定義：{identity}"
            )));
        }
    } else {
        tx.execute(
            "INSERT INTO workflows(workflow_identity, kind, version, definition_json) VALUES (?1, ?2, ?3, ?4)",
            params![identity, workflow_kind(workflow.kind), workflow.version, definition],
        )?;
    }
    Ok(())
}

/// Insert a claim; its spec version and workflow must already exist.
pub fn insert_claim(connection: &rusqlite::Connection, claim: &Claim) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_claim_tx(tx, claim))
}

pub(crate) fn insert_claim_tx(tx: &Transaction<'_>, claim: &Claim) -> Result<(), StoreError> {
    let created_seq = allocate_seq(tx)?;
    insert_claim_at_seq_tx(tx, claim, created_seq)
}

fn insert_claim_at_seq_tx(
    tx: &Transaction<'_>,
    claim: &Claim,
    created_seq: i64,
) -> Result<(), StoreError> {
    let (closure_kind, closure_json, closure_seq) = match &claim.closure {
        None => (None, None, None),
        Some(closure) => (
            Some(match closure {
                Closure::Done(_) => "done",
                Closure::Reject { .. } => "reject",
            }),
            Some(closure_json(closure)?),
            Some(allocate_seq(tx)?),
        ),
    };
    let workflow = identity_text(&claim.workflow)?;
    tx.execute(
        "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, closure_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![claim.id.as_ref(), claim.root.as_ref(), claim.parent.as_ref().map(ClaimId::as_ref), claim.issue, claim.repo.as_ref(), claim.target_branch.as_ref(), claim.spec.spec_id.as_ref(), claim.spec.version, workflow, claim.authorization_version, created_seq, closure_kind, closure_json, closure_seq],
    )?;
    Ok(())
}

/// Insert one immutable authorization version.
pub fn insert_authorization(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_authorization_tx(tx, claim, authorization)
    })
}

pub(crate) fn insert_authorization_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    insert_authorization_version_tx(tx, claim, authorization.version, authorization)
}

fn insert_authorization_version_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    version: u32,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    authorization
        .validate()
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    let seq = allocate_seq(tx)?;
    tx.execute(
        "INSERT INTO authorization(claim_id, version, content_json, content_digest, decision_id, created_seq) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
        params![claim.as_ref(), version, json(authorization)?, authorization.content_digest().to_string(), seq],
    )?;
    Ok(())
}

/// Insert a typed snapshot. Skill-list body digests use the full list digest, including invalid entries.
pub fn insert_snapshot(
    connection: &rusqlite::Connection,
    snapshot: &Snapshot,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_snapshot_tx(tx, snapshot))
}

pub(crate) fn insert_snapshot_tx(
    tx: &Transaction<'_>,
    snapshot: &Snapshot,
) -> Result<(), StoreError> {
    insert_snapshot_row_tx(tx, snapshot, true)
}

fn insert_snapshot_row_tx(
    tx: &Transaction<'_>,
    snapshot: &Snapshot,
    advance_sequence: bool,
) -> Result<(), StoreError> {
    let (kind, freshness) = snapshot_tags(snapshot);
    let body_digest = match &snapshot.body {
        SnapshotBody::SkillList(list) => list.list_digest(),
        body => Digest::of(body),
    };
    let observed = sqlite_seq(snapshot.observed_seq)?;
    if advance_sequence {
        bump_sequence(tx, snapshot.observed_seq)?;
    }
    tx.execute(
        "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![snapshot.id.as_ref(), kind, observed, freshness, json(&snapshot.body)?, body_digest.to_string()],
    )?;
    Ok(())
}

fn snapshot_tags(snapshot: &Snapshot) -> (&'static str, &'static str) {
    use thala_domain::snapshot::{FreshnessClass, SnapshotKind};
    let kind = match snapshot.kind {
        SnapshotKind::GitTargetTip => "git_target_tip",
        SnapshotKind::PullRequest => "pull_request",
        SnapshotKind::Quota => "quota",
        SnapshotKind::AgentCapability => "agent_capability",
        SnapshotKind::ProviderStatus => "provider_status",
        SnapshotKind::SkillList => "skill_list",
    };
    let freshness = match snapshot.kind.freshness_class() {
        FreshnessClass::ResourceRace => "resource_race",
        FreshnessClass::Correctness => "correctness",
    };
    (kind, freshness)
}

/// Insert a budget using its scope/owner pair as the relational authority.
pub fn insert_budget(connection: &rusqlite::Connection, budget: &Budget) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_budget_tx(tx, budget))
}

pub(crate) fn insert_budget_tx(tx: &Transaction<'_>, budget: &Budget) -> Result<(), StoreError> {
    let (scope, claim, preparation, round, provider) = match (&budget.scope, &budget.owner) {
        (thala_domain::budget::BudgetScope::Preparation, BudgetOwner::Preparation(id)) => {
            ("preparation", None, Some(id.as_ref()), None, None)
        }
        (thala_domain::budget::BudgetScope::Claim, BudgetOwner::Claim(id)) => {
            ("claim", Some(id.as_ref()), None, None, None)
        }
        (thala_domain::budget::BudgetScope::Round, BudgetOwner::Round { claim, round }) => {
            ("round", Some(claim.as_ref()), None, Some(*round), None)
        }
        (thala_domain::budget::BudgetScope::Api, BudgetOwner::Api { provider }) => {
            ("api", None, None, None, Some(provider.as_str()))
        }
        _ => {
            return Err(StoreError::InvalidData(
                "budget scope 與 owner 不一致".into(),
            ))
        }
    };
    tx.execute(
        "INSERT INTO budgets(budget_id, scope, claim_id, preparation_id, round_no, provider, limit_units) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![budget.id.as_ref(), scope, claim, preparation, round, provider, i64::try_from(budget.limit.0).map_err(|_| StoreError::InvalidData("budget limit 超出 SQLite INTEGER 範圍".into()))?],
    )?;
    Ok(())
}

/// Insert an immutable plan revision. Adoption is a separate one-time operation.
pub fn insert_plan(connection: &rusqlite::Connection, plan: &Plan) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_plan_tx(tx, plan))
}

pub(crate) fn insert_plan_tx(tx: &Transaction<'_>, plan: &Plan) -> Result<(), StoreError> {
    let seq = allocate_seq(tx)?;
    tx.execute(
        "INSERT INTO plans(plan_id, revision, claim_id, spec_version, workflow_identity, content_json, content_digest, adopted_decision_id, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
        params![plan.id.as_ref(), plan.revision, plan.claim.as_ref(), plan.spec_version, identity_text(&plan.workflow)?, json(plan)?, Digest::of(plan).to_string(), seq],
    )?;
    Ok(())
}

/// Adopt a plan revision once; the decision is immutable and the trigger prevents a second adoption.
pub fn adopt_plan(
    connection: &rusqlite::Connection,
    plan_id: &thala_domain::ids::PlanId,
    revision: u32,
    decision: &DecisionId,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let target: Option<(String, String)> = tx
            .query_row(
                "SELECT claim_id, content_json FROM plans WHERE plan_id = ?1 AND revision = ?2 AND adopted_decision_id IS NULL",
                params![plan_id.as_ref(), revision],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((claim_id, target_json)) = target else {
            return Err(StoreError::InvalidData(
                "plan revision 不存在或已採信".into(),
            ));
        };
        let previous_json: Option<String> = tx
            .query_row(
                "SELECT content_json FROM plans WHERE claim_id = ?1 AND adopted_decision_id IS NOT NULL ORDER BY revision DESC LIMIT 1",
                [&claim_id],
                |row| row.get(0),
            )
            .optional()?;
        let changed = tx.execute(
            "UPDATE plans SET adopted_decision_id = ?1 WHERE plan_id = ?2 AND revision = ?3 AND adopted_decision_id IS NULL",
            params![decision.as_ref(), plan_id.as_ref(), revision],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(
                "plan revision 不存在或已採信".into(),
            ));
        }
        if let Some(previous_json) = previous_json {
            let previous: Plan = serde_json::from_str(&previous_json)?;
            let target: Plan = serde_json::from_str(&target_json)?;
            invalidate_changed_gate_jobs_tx(tx, &claim_id, &previous, &target)?;
        }
        Ok(())
    })
}

fn invalidate_changed_gate_jobs_tx(
    tx: &Transaction<'_>,
    claim_id: &str,
    previous: &Plan,
    target: &Plan,
) -> Result<(), StoreError> {
    let previous_pins = previous
        .gate_pins
        .iter()
        .map(|pin| (pin.gate.clone(), pin.revision))
        .collect::<BTreeMap<_, _>>();
    let target_pins = target
        .gate_pins
        .iter()
        .map(|pin| (pin.gate.clone(), pin.revision))
        .collect::<BTreeMap<_, _>>();
    let changed_gates = previous_pins
        .keys()
        .chain(target_pins.keys())
        .filter(|gate| previous_pins.get(*gate) != target_pins.get(*gate))
        .cloned()
        .collect::<BTreeSet<_>>();

    for stage in previous.stages.iter().filter(|stage| {
        stage.outputs.iter().any(|output| {
            matches!(output, thala_domain::plan::StageOutput::Evidence { gate } if changed_gates.contains(gate))
        })
    }) {
        tx.execute(
            "UPDATE jobs SET is_current = 0 WHERE claim_id = ?1 AND stage_id = ?2 AND state = 'launched' AND is_current = 1",
            params![claim_id, stage.id.as_ref()],
        )?;
    }
    Ok(())
}

/// Insert a candidate identity. Acceptance is recorded in the same row at insertion when present.
pub fn insert_candidate(
    connection: &rusqlite::Connection,
    candidate: &Candidate,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_candidate_tx(tx, candidate))
}

pub(crate) fn insert_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &Candidate,
) -> Result<(), StoreError> {
    let (kind, tree, base, work_diff, content_hash, artifact_type) = match &candidate.identity {
        CandidateIdentity::Git {
            tree,
            base,
            work_diff,
        } => (
            "git",
            Some(tree.to_string()),
            Some(base.to_string()),
            Some(work_diff.to_string()),
            None,
            None,
        ),
        CandidateIdentity::Blob {
            content_hash,
            artifact_type,
        } => (
            "blob",
            None,
            None,
            None,
            Some(content_hash.to_string()),
            Some(artifact_type.as_str()),
        ),
    };
    let (accepted_seq, accepted_job, accepted_attempt, acceptance_json) = match &candidate.accepted
    {
        Some(accepted) => (
            Some(sqlite_seq(accepted.seq)?),
            accepted.by_job.as_ref().map(|job| job.job.as_ref()),
            accepted.by_job.as_ref().map(|job| job.attempt),
            Some(json(accepted)?),
        ),
        None => (None, None, None, None),
    };
    let created = allocate_seq(tx)?;
    if let Some(seq) = accepted_seq {
        bump_sequence(tx, Seq(seq as u64))?;
    }
    tx.execute(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq, accepted_seq, accepted_job_id, accepted_attempt, acceptance_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![candidate.id.as_ref(), candidate.claim.as_ref(), kind, tree, base, work_diff, content_hash, artifact_type, candidate.spec_version, json(&candidate.lineage)?, created, accepted_seq, accepted_job, accepted_attempt, acceptance_json],
    )?;
    Ok(())
}

/// Accept one previously unaccepted candidate. The trigger enforces the one-time transition.
pub fn accept_candidate(
    connection: &rusqlite::Connection,
    candidate: &CandidateId,
    acceptance: &thala_domain::candidate::AcceptanceRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        accept_candidate_tx(tx, candidate, acceptance)
    })
}

pub(crate) fn accept_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &CandidateId,
    acceptance: &thala_domain::candidate::AcceptanceRecord,
) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE candidates SET accepted_seq = ?1, accepted_job_id = ?2, accepted_attempt = ?3, acceptance_json = ?4 WHERE candidate_id = ?5 AND accepted_seq IS NULL",
        params![sqlite_seq(acceptance.seq)?, acceptance.by_job.as_ref().map(|job| job.job.as_ref()), acceptance.by_job.as_ref().map(|job| job.attempt), json(acceptance)?, candidate.as_ref()],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "candidate 不存在或已接受：{candidate}"
        )));
    }
    bump_sequence(tx, acceptance.seq)
}

/// Insert an immutable ship candidate. Ship bindings are derived and are never deserialized here.
pub fn insert_ship_candidate(
    connection: &rusqlite::Connection,
    candidate: &ShipCandidate,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_ship_candidate_tx(tx, candidate))
}

pub(crate) fn insert_ship_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &ShipCandidate,
) -> Result<(), StoreError> {
    let TargetTip {
        repo,
        branch,
        commit,
    } = &candidate.expected_target;
    tx.execute(
        "INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id, repo, target_branch, expected_target_commit, strategy, result_tree, conflict_json, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![candidate.id.as_ref(), candidate.claim.as_ref(), candidate.source.as_ref(), repo.as_ref(), branch.as_ref(), commit.to_string(), enum_tag(&candidate.strategy)?, candidate.result_tree.to_string(), candidate.conflict.as_ref().map(json).transpose()?, sqlite_seq(candidate.created_seq)?],
    )?;
    bump_sequence(tx, candidate.created_seq)
}

/// Insert a job only when its skill-list snapshot exists in the same store.
pub fn insert_job(connection: &rusqlite::Connection, job: &Job) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_job_tx(tx, job))
}

pub(crate) fn insert_job_tx(tx: &Transaction<'_>, job: &Job) -> Result<(), StoreError> {
    let digest = job.input.skill_list_digest.to_string();
    let has_list: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM snapshots WHERE kind = 'skill_list' AND body_digest = ?1)",
        [&digest],
        |row| row.get(0),
    )?;
    if !has_list {
        return Err(StoreError::InvalidData(format!(
            "job {} 指向不存在的 skill_list snapshot {}",
            job.r#ref.job, digest
        )));
    }
    let (state, terminal_collected, runtime) = match &job.state {
        thala_domain::job::JobState::Ready => ("ready", false, job.last_runtime_envelope.as_ref()),
        thala_domain::job::JobState::Launched(envelope) => ("launched", false, Some(envelope)),
        thala_domain::job::JobState::Terminal { collected } => {
            ("terminal", *collected, job.last_runtime_envelope.as_ref())
        }
    };
    let (runtime_id, pid, start, group, nonce) = match runtime {
        Some(envelope) => (
            Some(envelope.runtime_instance_id.as_str()),
            Some(
                i64::try_from(envelope.pid)
                    .map_err(|_| StoreError::InvalidData("runtime pid 超出範圍".into()))?,
            ),
            Some(
                i64::try_from(envelope.process_start_time)
                    .map_err(|_| StoreError::InvalidData("runtime start 超出範圍".into()))?,
            ),
            Some(
                i64::try_from(envelope.process_group_id)
                    .map_err(|_| StoreError::InvalidData("runtime group 超出範圍".into()))?,
            ),
            Some(envelope.nonce.as_str()),
        ),
        None => (None, None, None, None, None),
    };
    let created_seq = allocate_seq(tx)?;
    tx.execute(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell, stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id, generation, state, is_current, terminal_collected, runtime_instance_id, pid, process_start_time, process_group_id, nonce, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![job.r#ref.job.as_ref(), job.r#ref.attempt, job.claim.as_ref(), job.stage.as_ref(), enum_tag(&job.persona)?, job.agent_model.harness, job.agent_model.model, enum_tag(&job.shell)?, job.stage_contract_digest.to_string(), job.input.digest().to_string(), json(&job.input)?, digest, job.reservation.as_ref(), job.generation, state, i64::from(job.current), i64::from(terminal_collected), runtime_id, pid, start, group, nonce, created_seq],
    )?;
    Ok(())
}

/// Insert an evidence observation. Accepted observations receive their own sequence.
pub fn insert_evidence(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_evidence_tx(tx, evidence))
}

pub(crate) fn insert_evidence_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    let created_seq = allocate_seq(tx)?;
    let accepted_seq = if evidence.accepted {
        Some(allocate_seq(tx)?)
    } else {
        None
    };
    insert_evidence_at_seq_tx(tx, evidence, created_seq, accepted_seq)
}

fn insert_evidence_at_seq_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
    created_seq: i64,
    accepted_seq: Option<i64>,
) -> Result<(), StoreError> {
    let (subject_kind, subject_id) = match &evidence.subject {
        thala_domain::evidence::EvidenceSubject::Candidate(id) => {
            ("candidate", id.as_ref().to_owned())
        }
        thala_domain::evidence::EvidenceSubject::ShipCandidate(id) => {
            ("ship_candidate", id.as_ref().to_owned())
        }
        thala_domain::evidence::EvidenceSubject::Spec(version) => {
            ("spec", format!("{}:{}", version.spec_id, version.version))
        }
        thala_domain::evidence::EvidenceSubject::CandidatePair { .. }
        | thala_domain::evidence::EvidenceSubject::Plan { .. } => {
            return Err(StoreError::InvalidData(
                "待 WP4 支援 CandidatePair／Plan evidence subject 寫入".into(),
            ));
        }
    };
    let (producer_kind, gate, review_round) = match evidence.producer {
        thala_domain::evidence::EvidenceProducer::Gate { identity } => {
            ("gate", Some(identity.0.to_string()), None)
        }
        thala_domain::evidence::EvidenceProducer::Reviewer { round } => {
            ("reviewer", None, Some(round))
        }
    };
    let (verdict, findings) = match &evidence.verdict {
        thala_domain::evidence::EvidenceVerdict::Pass => ("pass", "[]".to_owned()),
        thala_domain::evidence::EvidenceVerdict::Fail { findings } => ("fail", json(findings)?),
        thala_domain::evidence::EvidenceVerdict::Preferred { .. } => {
            return Err(StoreError::InvalidData(
                "待 WP4 支援 Preferred evidence verdict 寫入".into(),
            ));
        }
    };
    tx.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, findings_json, provenance_json, freshness_json, accepted, created_seq, accepted_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![evidence.id.as_ref(), evidence.claim.as_ref(), subject_kind, subject_id, producer_kind, gate, review_round, evidence.origin.job.as_ref(), evidence.origin.attempt, json(&evidence.criteria)?, json(&evidence.required_surfaces)?, verdict, findings, json(&evidence.provenance)?, evidence.freshness.as_ref().map(json).transpose()?, i64::from(evidence.accepted), created_seq, accepted_seq],
    )?;
    Ok(())
}

/// Accept previously unaccepted evidence exactly once.
pub fn accept_evidence(
    connection: &rusqlite::Connection,
    evidence: &EvidenceId,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let accepted_seq = allocate_seq(tx)?;
        let changed = tx.execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = ?1 WHERE evidence_id = ?2 AND accepted = 0",
            params![accepted_seq, evidence.as_ref()],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(format!(
                "evidence 不存在或已接受：{evidence}"
            )));
        }
        Ok(())
    })
}

/// Insert a preparation row; M1 stores only the immutable spec draft.
pub fn insert_preparation(
    connection: &rusqlite::Connection,
    preparation: &Preparation,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let seq = allocate_seq(tx)?;
        tx.execute(
            "INSERT INTO preparations(preparation_id, spec_draft_json, created_seq) VALUES (?1, ?2, ?3)",
            params![preparation.id.as_ref(), json(&preparation.spec_draft)?, seq],
        )?;
        Ok(())
    })
}

/// Insert one judgment row using the schema's typed outcome columns.
pub fn insert_judgment(
    connection: &rusqlite::Connection,
    judgment: &Judgment,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_judgment_tx(tx, judgment))
}

pub(crate) fn insert_judgment_tx(
    tx: &Transaction<'_>,
    judgment: &Judgment,
) -> Result<(), StoreError> {
    use thala_domain::judgment::{AskReason, JudgmentOutcome, JudgmentReply};
    let (reply_kind, answer_json, qualification_json) = match &judgment.reply {
        JudgmentReply::Answer {
            value,
            qualification,
        } => ("answer", Some(json(value)?), Some(json(qualification)?)),
        JudgmentReply::Unavailable => ("unavailable", None, None),
        JudgmentReply::NotQualified => ("not_qualified", None, None),
    };
    let (outcome, ask_reason) = match &judgment.outcome {
        JudgmentOutcome::Adopted => ("adopted", None),
        JudgmentOutcome::Fallback => ("fallback", None),
        JudgmentOutcome::AskMainAgent(reason) => {
            let tag = match reason {
                AskReason::Unavailable => "unavailable",
                AskReason::NotQualified => "not_qualified",
                AskReason::KeyMismatch { .. } => "key_mismatch",
                AskReason::NotAuthorized => "not_authorized",
                AskReason::NoDeterministicRule => "no_deterministic_rule",
            };
            ("ask_main_agent", Some(tag))
        }
    };
    // KeyMismatch carries two qualification keys; retain both in the otherwise optional column.
    let qualification_json = match &judgment.outcome {
        JudgmentOutcome::AskMainAgent(AskReason::KeyMismatch { .. }) => {
            Some(json(&judgment.outcome)?)
        }
        _ => qualification_json,
    };
    let seq = sqlite_seq(judgment.seq)?;
    bump_sequence(tx, judgment.seq)?;
    tx.execute(
        "INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, answer_json, qualification_json, outcome, ask_reason, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![judgment.id.as_ref(), judgment.request.claim.as_ref().map(ClaimId::as_ref), enum_tag(&judgment.request.point)?, json(&judgment.request)?, reply_kind, answer_json, qualification_json, outcome, ask_reason, seq],
    )?;
    Ok(())
}

/// Insert one immutable main-agent decision. Derived approvals are validated by SQLite's P4 guards.
pub fn insert_decision(
    connection: &rusqlite::Connection,
    decision: &Decision,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_decision_tx(tx, decision))
}

pub(crate) fn insert_decision_tx(
    tx: &Transaction<'_>,
    decision: &Decision,
) -> Result<(), StoreError> {
    let kind = enum_tag(&decision.kind)?;
    let (original, source, resolution_digest, reviewer_evidence, judgment, auth_version) =
        match &decision.kind {
            DecisionKind::FinalApproval(value) => (
                None,
                Some(value.source_candidate.as_ref()),
                None,
                None,
                None,
                None,
            ),
            DecisionKind::DerivedApproval {
                original,
                new_source,
                resolution_diff,
                reviewer_evidence,
                judgment,
                authorization_version,
            } => (
                Some(original.as_ref()),
                Some(new_source.as_ref()),
                Some(resolution_diff.to_string()),
                Some(reviewer_evidence.as_ref()),
                Some(judgment.as_ref()),
                Some(*authorization_version),
            ),
            _ => (None, None, None, None, None, None),
        };
    bump_sequence(tx, decision.seq)?;
    let content = match &decision.kind {
        DecisionKind::Reject { reason } => json(&serde_json::json!({"reason": reason.as_str()}))?,
        _ => json(&decision.kind)?,
    };
    tx.execute(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, original_decision_id, source_candidate_id, resolution_diff_digest, reviewer_evidence_id, judgment_id, authorization_version, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![decision.id.as_ref(), decision.claim.as_ref().map(ClaimId::as_ref), kind, content, original, source, resolution_digest, reviewer_evidence, judgment, auth_version, sqlite_seq(decision.seq)?],
    )?;
    Ok(())
}

/// Insert an immutable git operation request and, when supplied, its definitive result.
pub fn insert_git_operation(
    connection: &rusqlite::Connection,
    operation: &GitOperation,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_git_operation_tx(tx, operation))
}

pub(crate) fn insert_git_operation_tx(
    tx: &Transaction<'_>,
    operation: &GitOperation,
) -> Result<(), StoreError> {
    let target = operation.expected_target.as_ref();
    let (expected_result_kind, expected_result_id) = match &operation.expected_result {
        Some(thala_domain::git_operation::ExpectedResult::MergeCommit(commit)) => {
            (Some("merge_commit"), Some(commit.to_string()))
        }
        Some(thala_domain::git_operation::ExpectedResult::ResultTree(tree)) => {
            (Some("result_tree"), Some(tree.to_string()))
        }
        None => (None, None),
    };
    tx.execute(
        "INSERT INTO git_operations(operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, requested_seq, result_kind, completed_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL)",
        params![operation.id.as_ref(), operation.claim.as_ref(), enum_tag(&operation.kind)?, target.map(|value| value.repo.as_ref()), target.map(|value| value.branch.as_ref()), operation.expected_source.as_ref().map(ToString::to_string), target.map(|value| value.commit.to_string()), operation.strategy.map(|value| enum_tag(&value)).transpose()?, expected_result_kind, expected_result_id, operation.ship_candidate.as_ref().map(|id| id.as_ref()), sqlite_seq(operation.requested_seq)?],
    )?;
    bump_sequence(tx, operation.requested_seq)?;
    if let Some(result) = &operation.result {
        record_git_operation_result_tx(tx, &operation.id, result)?;
    }
    Ok(())
}

/// Record a provider receipt or definitive failure once. Ambiguous outcomes have no type-level representation.
pub fn record_git_operation_result(
    connection: &rusqlite::Connection,
    operation: &OperationId,
    result: &GitOperationResult,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        record_git_operation_result_tx(tx, operation, result)
    })
}

pub(crate) fn record_git_operation_result_tx(
    tx: &Transaction<'_>,
    operation: &OperationId,
    result: &GitOperationResult,
) -> Result<(), StoreError> {
    use thala_domain::git_operation::GitOperationResult as ResultValue;
    let (kind, commit, tree, strategy, ship_candidate, pr_number, failure, completed) = match result
    {
        ResultValue::Succeeded {
            receipt,
            ship_candidate,
            pr_number,
            completed_seq,
            ..
        } => {
            let (commit, tree, strategy) = match receipt {
                Some(receipt) => (
                    Some(receipt.commit.to_string()),
                    Some(receipt.tree.to_string()),
                    Some(enum_tag(&receipt.strategy_used)?),
                ),
                None => (None, None, None),
            };
            let pr_number = match pr_number {
                Some(value) => Some(i64::try_from(*value).map_err(|_| {
                    StoreError::InvalidData("PR number 超出 SQLite INTEGER 範圍".into())
                })?),
                None => None,
            };
            (
                "succeeded",
                commit,
                tree,
                strategy,
                ship_candidate.as_ref().map(|id| id.as_ref()),
                pr_number,
                None,
                *completed_seq,
            )
        }
        ResultValue::Failed {
            failure,
            completed_seq,
        } => (
            "failed",
            None,
            None,
            None,
            None,
            None,
            Some(json(failure)?),
            *completed_seq,
        ),
    };
    let changed = tx.execute(
        "UPDATE git_operations SET result_kind = ?1, receipt_commit = ?2, receipt_tree = ?3, receipt_strategy = ?4, result_ship_candidate_id = ?5, result_pr_number = ?6, failure_json = ?7, completed_seq = ?8 WHERE operation_id = ?9 AND result_kind IS NULL",
        params![kind, commit, tree, strategy, ship_candidate, pr_number, failure, sqlite_seq(completed)?, operation.as_ref()],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "git operation 不存在或已有結果：{operation}"
        )));
    }
    bump_sequence(tx, completed)
}

/// Insert a job result and classify it as applied or history-only in that same transaction.
pub fn accept_job_result(
    connection: &rusqlite::Connection,
    job: &Job,
    result: &JobResult,
) -> Result<ResultAcceptance, StoreError> {
    immediate(connection, |tx| {
        accept_job_result_tx(tx, &job.r#ref, result)
    })
}

pub(crate) fn accept_job_result_tx(
    tx: &Transaction<'_>,
    job_ref: &thala_domain::job::JobRef,
    result: &JobResult,
) -> Result<ResultAcceptance, StoreError> {
    let claim_id: String = tx.query_row(
        "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
        params![job_ref.job.as_ref(), job_ref.attempt],
        |row| row.get(0),
    )?;
    let claim_id = ClaimId::from(claim_id);
    let stored_job = crate::facts::load_jobs(tx, &claim_id)?
        .into_iter()
        .find(|stored| stored.r#ref == *job_ref)
        .ok_or_else(|| StoreError::InvalidData("job 不存在".into()))?;
    let acceptance = compare_job_result(&stored_job, result);
    let (outcome, payload, failure) = match &result.outcome {
        JobOutcome::Completed { payload } => ("completed", Some(json(payload)?), None),
        JobOutcome::Failed(class) => ("failed", None, Some(enum_tag(class)?)),
    };
    let (acceptance_tag, mismatch) = match &acceptance {
        ResultAcceptance::Applied => ("applied", None),
        ResultAcceptance::HistoryOnly(mismatches) => ("history_only", Some(json(mismatches)?)),
    };
    bump_sequence(tx, result.result_seq)?;
    tx.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json, failure_class, used_skills_json, acceptance, mismatch_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![result.binding.job.job.as_ref(), result.binding.job.attempt, sqlite_seq(result.result_seq)?, json(&result.binding)?, outcome, payload, failure, json(&result.used_skills)?, acceptance_tag, mismatch],
    )?;
    Ok(acceptance)
}

/// Insert an immutable ledger entry.
pub fn insert_ledger_entry(
    connection: &rusqlite::Connection,
    entry: &LedgerEntry,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_ledger_entry_tx(tx, entry))
}

pub(crate) fn insert_ledger_entry_tx(
    tx: &Transaction<'_>,
    entry: &LedgerEntry,
) -> Result<(), StoreError> {
    let (job_id, attempt) = entry
        .job
        .as_ref()
        .map(|job| (Some(job.job.as_ref()), Some(job.attempt)))
        .unwrap_or((None, None));
    tx.execute(
        "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![entry.id.as_ref(), entry.budget.as_ref(), entry.reservation.as_ref(), enum_tag(&entry.kind)?, i64::try_from(entry.amount.0).map_err(|_| StoreError::InvalidData("ledger amount 超出 SQLite INTEGER 範圍".into()))?, job_id, attempt, entry.settlement_key.as_ref().map(|key| key.as_str()), sqlite_seq(entry.seq)?],
    )?;
    bump_sequence(tx, entry.seq)
}

/// Close an open claim exactly once.
pub fn close_claim(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    closure: &Closure,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let (kind, value) = match closure {
            Closure::Done(_) => ("done", closure_json(closure)?),
            Closure::Reject { .. } => ("reject", closure_json(closure)?),
        };
        let seq = allocate_seq(tx)?;
        let changed = tx.execute(
            "UPDATE claims SET closure_kind = ?1, closure_json = ?2, closure_seq = ?3 WHERE claim_id = ?4 AND closure_kind IS NULL",
            params![kind, value, seq, claim.as_ref()],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(format!(
                "claim 不存在或已結案：{claim}"
            )));
        }
        Ok(())
    })
}

/// Notifications are disposable hints; cursor_seq points back to authoritative facts.
pub fn insert_notification(
    connection: &rusqlite::Connection,
    claim: Option<&ClaimId>,
    kind: &str,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let cursor: i64 = tx.query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO notifications(claim_id, kind, cursor_seq) VALUES (?1, ?2, ?3)",
            params![claim.map(ClaimId::as_ref), kind, cursor],
        )?;
        Ok(())
    })
}

/// Admit a projected action, then atomically apply the derivation's queue event and derived approval.
pub fn admit(
    connection: &rusqlite::Connection,
    facts: &ClaimFacts,
    step: &thala_domain::next_step::NextStep,
    requested: &thala_domain::projection::RequestedAction,
) -> Result<(), StoreError> {
    thala_domain::projection::admit(step, requested)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    immediate(connection, |tx| {
        if let Some(event) = &step.trace.queue_event {
            let key =
                merge_queue::key_for(facts.claim.repo.clone(), facts.claim.target_branch.clone());
            merge_queue::apply(tx, &key, event)?;
        }
        if let Some(kind) = &step.trace.derived_approval {
            let seq = Seq(allocate_seq(tx)? as u64);
            let decision = Decision {
                id: DecisionId::from(format!("derived-approval-{}", seq.0)),
                claim: Some(facts.claim.id.clone()),
                kind: kind.clone(),
                seq,
            };
            insert_decision_tx(tx, &decision)?;
        }
        Ok(())
    })
}

/// Write a complete, fully materialized fact fixture in dependency order for store roundtrips.
///
/// This bulk fixture helper does not invent origin jobs or queue claims. Referenced rows must be
/// supplied explicitly, and queue fixture events are written by thala-testkit.
#[doc(hidden)]
pub fn insert_claim_facts(
    connection: &rusqlite::Connection,
    facts: &ClaimFacts,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        insert_claim_facts_tx(tx, facts)?;
        let value: i64 = tx.query_row(
            "SELECT next - 1 FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )?;
        u64::try_from(value)
            .map(Seq)
            .map_err(|_| StoreError::InvalidData(format!("SQLite 序號為負值：{value}")))
    })
}

fn insert_claim_facts_tx(tx: &Transaction<'_>, facts: &ClaimFacts) -> Result<(), StoreError> {
    insert_spec_tx(tx, &facts.spec)?;
    if let Some(latest) = &facts.latest_spec {
        if latest.id != facts.claim.spec.spec_id || latest.version <= facts.claim.spec.version {
            return Err(StoreError::InvalidData(
                "latest_spec 必須是 claim 所綁 spec 的更新版本".into(),
            ));
        }
        insert_spec_tx(tx, latest)?;
    }
    insert_workflow_tx(tx, &facts.workflow)?;
    insert_claim_tx(tx, &facts.claim)?;
    insert_authorization_version_tx(
        tx,
        &facts.claim.id,
        facts.claim.authorization_version,
        &facts.authorization,
    )?;
    if let Some(latest) = &facts.latest_authorization {
        if latest.version != facts.claim.authorization_version {
            insert_authorization_tx(tx, &facts.claim.id, latest)?;
        }
    }
    for snapshot in facts.snapshots.values() {
        // A fixture snapshot records the sequence it observed; it does not create a new fact
        // sequence. The fixture advances the store to ClaimFacts::observed_seq after seeding.
        insert_snapshot_row_tx(tx, snapshot, false)?;
    }
    for budget in &facts.budgets {
        insert_budget_tx(tx, budget)?;
    }
    if let Some(plan) = &facts.plan {
        insert_plan_tx(tx, plan)?;
    }
    for job in &facts.jobs {
        insert_job_tx(tx, job)?;
    }
    for candidate in &facts.candidates {
        let mut identity = candidate.clone();
        identity.accepted = None;
        insert_candidate_tx(tx, &identity)?;
    }
    for ship in &facts.ship_candidates {
        insert_ship_candidate_tx(tx, ship)?;
    }
    for evidence in &facts.evidence {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1 AND attempt = ?2 AND claim_id = ?3)",
            params![evidence.origin.job.as_ref(), evidence.origin.attempt, facts.claim.id.as_ref()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::InvalidData(format!(
                "evidence {} 的 origin job {}#{} 未寫入 facts",
                evidence.id, evidence.origin.job, evidence.origin.attempt
            )));
        }
    }
    for evidence in &facts.evidence {
        insert_evidence_tx(tx, evidence)?;
    }
    for candidate in &facts.candidates {
        if let Some(acceptance) = &candidate.accepted {
            accept_candidate_tx(tx, &candidate.id, acceptance)?;
        }
    }
    for result in &facts.pending_results {
        let job = facts
            .jobs
            .iter()
            .find(|job| job.r#ref == result.binding.job)
            .ok_or_else(|| {
                StoreError::InvalidData(format!(
                    "job result {}#{} 沒有對應 job",
                    result.binding.job.job, result.binding.job.attempt
                ))
            })?;
        accept_job_result_tx(tx, &job.r#ref, result)?;
    }
    for judgment in &facts.judgments {
        insert_judgment_tx(tx, judgment)?;
    }
    for decision in &facts.decisions {
        insert_decision_tx(tx, decision)?;
    }
    for operation in &facts.git_operations {
        insert_git_operation_tx(tx, operation)?;
    }
    for entry in &facts.ledger {
        insert_ledger_entry_tx(tx, entry)?;
    }
    if facts.merge_queue.position.is_some() || !facts.merge_queue.ahead.is_empty() {
        return Err(StoreError::InvalidData(
            "insert_claim_facts 不建立 synthetic merge queue claims；請由 testkit 明確寫入 queue fixture".into(),
        ));
    }
    bump_sequence(tx, facts.observed_seq)?;
    Ok(())
}
