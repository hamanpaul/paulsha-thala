//! Append-only writes and the few explicitly authorized one-time accept/close transitions.
//!
//! Every public mutation starts a `BEGIN IMMEDIATE` transaction. Helpers ending in `_tx`
//! participate in a caller-owned transaction and never commit it.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
use thala_domain::authorization::Authorization;
use thala_domain::budget::{Budget, BudgetOwner, LedgerEntry};
use thala_domain::candidate::{
    candidate_ref_recyclable, Candidate, CandidateIdentity, CandidateOrigin, CandidateRefRecord,
};
use thala_domain::claim::Claim;
use thala_domain::closure::Closure;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::{canonical_json, Digest};
use thala_domain::evidence::{evidence_admissible, Evidence, EvidenceVerdict};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::GateRecord;
use thala_domain::git_operation::{GitOperation, GitOperationResult};
use thala_domain::ids::{
    CandidateId, ClaimId, CommitId, DecisionId, EvidenceId, OperationId, Seq, WorktreeId,
};
use thala_domain::job::{
    accept_job_result as compare_job_result, Job, JobOutcome, JobResult, ResultAcceptance,
};
use thala_domain::judgment::Judgment;
use thala_domain::plan::{
    validate_plan, validate_plan_against_gates, validate_plan_review, Plan, PlanValidation,
};
use thala_domain::preparation::Preparation;
use thala_domain::ship_candidate::{ShipCandidate, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody};
use thala_domain::spec::Spec;
use thala_domain::workflow::{Workflow, WorkflowIdentity, WorkflowKind};
use thala_domain::worktree::{
    classify_directory, WorktreeEvent, WorktreeIntent, WorktreeOutcome, WorktreeReason,
    WorktreeRecord,
};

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
    BTreeSet<thala_domain::candidate::Surface>,
    BTreeSet<String>,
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

/// Insert an authorization payload under the claim's asserted version number.
pub fn insert_authorization_version(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    version: u32,
    authorization: &Authorization,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_authorization_version_tx(tx, claim, version, authorization)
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

/// Insert an observational snapshot without moving the fact-sequence watermark.
///
/// Testkit fixtures use this while assembling historical rows, then advance the watermark once
/// all fixture facts have been inserted.
#[doc(hidden)]
pub fn insert_snapshot_without_sequence_advance(
    connection: &rusqlite::Connection,
    snapshot: &Snapshot,
) -> Result<(), StoreError> {
    immediate(connection, |tx| insert_snapshot_row_tx(tx, snapshot, false))
}

/// Advance the fact sequence to an externally observed watermark after fixture assembly.
#[doc(hidden)]
pub fn advance_sequence_to(
    connection: &rusqlite::Connection,
    observed: Seq,
) -> Result<(), StoreError> {
    immediate(connection, |tx| bump_sequence(tx, observed))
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

/// Insert one immutable gate revision; a replay is accepted only when its digest is identical.
pub fn insert_gate(
    connection: &rusqlite::Connection,
    record: &GateRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        record
            .gate
            .validate()
            .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        let digest = Digest::of(&record.gate);
        if digest != record.content_digest {
            return Err(StoreError::InvalidData("gate content_digest 不一致".into()));
        }
        let existing: Option<String> = tx
            .query_row(
                "SELECT content_digest FROM gates WHERE gate_id = ?1 AND revision = ?2",
                params![record.gate.id.as_ref(), record.gate.revision.0],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            if existing == record.content_digest.to_string() {
                return Ok(());
            }
            return Err(StoreError::InvalidData(format!(
                "gate {}@{} 已存在不同內容",
                record.gate.id, record.gate.revision.0
            )));
        }
        bump_sequence(tx, record.created_seq)?;
        tx.execute(
            "INSERT INTO gates(gate_id, revision, how_to_execute, required_environment, evidence_surfaces_json, ship_required, implementation_paths_json, source_commit, content_digest, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![record.gate.id.as_ref(), record.gate.revision.0, record.gate.how_to_execute, record.gate.required_environment, json(&record.gate.evidence_surfaces)?, i64::from(record.gate.ship_required), json(&record.gate.implementation_paths)?, record.source_commit.to_string(), record.content_digest.to_string(), sqlite_seq(record.created_seq)?],
        )?;
        Ok(())
    })
}

/// Persist the worktree intent and its first `intended` event atomically.
pub fn insert_worktree_intent(
    connection: &rusqlite::Connection,
    intent: &WorktreeIntent,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let seq_value = allocate_seq(tx)?;
        let seq = Seq(u64::try_from(seq_value)
            .map_err(|_| StoreError::InvalidData("worktree seq 為負值".into()))?);
        WorktreeRecord {
            intent: intent.clone(),
            events: Vec::new(),
        }
        .apply(seq, WorktreeEvent::Intended)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        tx.execute(
            "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq, deleted_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
            params![intent.id.0, intent.job.job.as_ref(), intent.job.attempt, intent.claim.as_ref(), intent.path, intent.branch.as_ref().map(|branch| branch.as_ref()), intent.temp_ref, seq_value],
        )?;
        insert_worktree_event_tx(tx, &intent.id, &WorktreeEvent::Intended, seq_value)?;
        Ok(seq)
    })
}

/// Append one validated worktree lifecycle event and mirror deletion into `worktrees.deleted_seq`.
pub fn append_worktree_event(
    connection: &rusqlite::Connection,
    worktree: &WorktreeId,
    event: &WorktreeEvent,
) -> Result<Seq, StoreError> {
    immediate(connection, |tx| {
        let claim: String = tx.query_row(
            "SELECT claim_id FROM worktrees WHERE worktree_id = ?1",
            [worktree.0.as_str()],
            |row| row.get(0),
        )?;
        let records = crate::facts::load_worktrees(tx, &ClaimId::from(claim))?;
        let record = records
            .iter()
            .find(|record| record.intent.id == *worktree)
            .ok_or_else(|| StoreError::InvalidData(format!("worktree 未登記：{}", worktree.0)))?;
        let seq_value = allocate_seq(tx)?;
        let seq = Seq(u64::try_from(seq_value)
            .map_err(|_| StoreError::InvalidData("worktree seq 為負值".into()))?);
        record
            .apply(seq, event.clone())
            .map_err(|error| StoreError::InvalidData(error.to_string()))?;
        insert_worktree_event_tx(tx, worktree, event, seq_value)?;
        if matches!(event, WorktreeEvent::Deleted) {
            tx.execute("UPDATE worktrees SET deleted_seq = ?1 WHERE worktree_id = ?2 AND deleted_seq IS NULL", params![seq_value, worktree.0])?;
        }
        Ok(seq)
    })
}

/// Classify a directory against this claim's registered worktrees and record the doctor hint for
/// an unregistered directory without creating a worktree row.
pub fn classify_worktree_directory(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    path: &str,
    exists: bool,
) -> Result<Result<WorktreeEvent, WorktreeOutcome>, StoreError> {
    let records = crate::facts::load_worktrees(connection, claim)?;
    let outcome = classify_directory(path, exists, &records);
    if matches!(
        &outcome,
        Err(WorktreeOutcome::Keep { reasons })
            if reasons.contains(&WorktreeReason::NotRegistered)
    ) {
        insert_notification(connection, Some(claim), "worktree_not_registered")?;
    }
    Ok(outcome)
}

fn insert_worktree_event_tx(
    tx: &Transaction<'_>,
    worktree: &WorktreeId,
    event: &WorktreeEvent,
    seq: i64,
) -> Result<(), StoreError> {
    let (kind, detail) = match event {
        WorktreeEvent::Intended => ("intended", serde_json::json!({})),
        WorktreeEvent::Created => ("created", serde_json::json!({})),
        WorktreeEvent::Deleted => ("deleted", serde_json::json!({})),
        WorktreeEvent::CleanupFailed { reason } => {
            ("cleanup_failed", serde_json::json!({"reason": reason}))
        }
    };
    tx.execute(
        "INSERT INTO worktree_events(worktree_id, seq, kind, detail_json) VALUES (?1, ?2, ?3, ?4)",
        params![worktree.0, seq, kind, json(&detail)?],
    )?;
    Ok(())
}

/// Adopt a plan revision once; the decision is immutable and the trigger prevents a second adoption.
pub fn adopt_plan(
    connection: &rusqlite::Connection,
    plan_id: &thala_domain::ids::PlanId,
    revision: u32,
    decision: &DecisionId,
    on_target: &dyn Fn(&CommitId) -> bool,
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
        let plan: Plan = serde_json::from_str(&target_json)?;
        let decision_json: String = tx
            .query_row(
                "SELECT content_json FROM decisions WHERE decision_id = ?1 AND claim_id = ?2 AND kind = 'plan_adopted'",
                params![decision.as_ref(), claim_id],
                |row| row.get(0),
            )
            .map_err(|_| StoreError::InvalidData("plan adoption decision 不存在".into()))?;
        let decision_kind: DecisionKind = serde_json::from_str(&decision_json)?;
        let review_id = match decision_kind {
            DecisionKind::PlanAdopted {
                plan: decision_plan,
                revision: decision_revision,
                plan_review,
            } if decision_plan == *plan_id && decision_revision == revision => plan_review,
            _ => {
                return Err(StoreError::InvalidData(
                    "plan adoption decision 與 revision 不一致".into(),
                ))
            }
        };
        validate_plan_for_adoption_tx(tx, &plan, review_id.as_ref(), on_target)?;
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

fn validate_plan_for_adoption_tx(
    tx: &Transaction<'_>,
    plan: &Plan,
    review_id: Option<&EvidenceId>,
    on_target: &dyn Fn(&CommitId) -> bool,
) -> Result<(), StoreError> {
    let (spec_json, workflow_json, auth_json, previous_json): (String, String, String, Option<String>) = tx.query_row(
        "SELECT s.content_json, w.definition_json, a.content_json,
                (SELECT p.content_json FROM plans p WHERE p.claim_id = c.claim_id AND p.adopted_decision_id IS NOT NULL ORDER BY p.revision DESC LIMIT 1)
         FROM claims c JOIN specs s ON s.spec_id = c.spec_id AND s.version = ?2
         JOIN workflows w ON w.workflow_identity = ?3
         JOIN authorization a ON a.claim_id = c.claim_id AND a.version = c.authorization_version
         WHERE c.claim_id = ?1",
        params![plan.claim.as_ref(), plan.spec_version, identity_text(&plan.workflow)?],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let spec: Spec = serde_json::from_str(&spec_json)?;
    let workflow: Workflow = serde_json::from_str(&workflow_json)?;
    let authorization: Authorization = serde_json::from_str(&auth_json)?;
    let previous = previous_json
        .as_deref()
        .map(serde_json::from_str::<Plan>)
        .transpose()?;
    match validate_plan(plan, &spec, &workflow) {
        PlanValidation::Valid | PlanValidation::ValidLowConfidence { .. } => {}
        PlanValidation::Invalid(errors) => {
            return Err(StoreError::InvalidData(format!("plan 無效：{errors:?}")))
        }
    }
    let mut statement = tx.prepare(
        "SELECT gate_id, revision, how_to_execute, required_environment, evidence_surfaces_json, ship_required, implementation_paths_json, source_commit, content_digest, created_seq FROM gates ORDER BY gate_id, revision",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, u32>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, i64>(9)?,
        ))
    })?;
    let records = rows
        .map(|row| {
            let (
                id,
                revision,
                how_to_execute,
                required_environment,
                surfaces,
                ship_required,
                paths,
                source_commit,
                digest,
                created_seq,
            ) = row?;
            let gate = thala_domain::gate::Gate {
                id: thala_domain::ids::GateId::from(id),
                revision: thala_domain::ids::GateRevision(revision),
                how_to_execute,
                required_environment,
                evidence_surfaces: serde_json::from_str(&surfaces)?,
                ship_required: ship_required != 0,
                implementation_paths: serde_json::from_str(&paths)?,
            };
            Ok::<_, StoreError>(GateRecord {
                gate,
                source_commit: CommitId::from(source_commit),
                content_digest: serde_json::from_str(&format!("\"{digest}\""))?,
                created_seq: Seq(u64::try_from(created_seq)
                    .map_err(|_| StoreError::InvalidData("gate created_seq 為負值".into()))?),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let gates = records
        .iter()
        .map(|record| record.gate.clone())
        .collect::<Vec<_>>();
    let sources = records
        .iter()
        .map(|record| (record.gate.identity(), record.source_commit.clone()))
        .collect::<BTreeMap<_, _>>();
    let skill_digest: Option<String> = tx.query_row(
        "SELECT body_digest FROM snapshots WHERE kind = 'skill_list' ORDER BY observed_seq DESC, snapshot_id LIMIT 1",
        [], |row| row.get(0),
    ).optional()?;
    let skill_digest = skill_digest
        .ok_or_else(|| StoreError::InvalidData("plan adoption 缺少 skill_list snapshot".into()))?;
    let skill_digest: Digest = serde_json::from_str(&format!("\"{skill_digest}\""))?;
    let skills = crate::facts::load_skill_list_by_digest(tx, &skill_digest)?.ok_or_else(|| {
        StoreError::InvalidData("plan adoption skill_list snapshot 不存在".into())
    })?;
    validate_plan_against_gates(
        plan,
        previous.as_ref(),
        &gates,
        &sources,
        on_target,
        &skills,
        &spec,
        &workflow,
    )
    .map_err(|errors| StoreError::InvalidData(format!("plan 與 gates 不符：{errors:?}")))?;
    let review = review_id
        .map(|id| {
            crate::facts::load_evidence(tx, &plan.claim)
                .map(|rows| rows.into_iter().find(|row| &row.id == id))
        })
        .transpose()?
        .flatten();
    if review_id.is_some() && review.is_none() {
        return Err(StoreError::InvalidData(
            "plan review evidence 不存在".into(),
        ));
    }
    validate_plan_review(plan, &authorization, review.as_ref())
        .map_err(|error| StoreError::InvalidData(format!("plan review 不符：{error:?}")))?;
    Ok(())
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

/// Insert a candidate with an optional changed-path observation from the git adapter.
pub fn insert_candidate_with_touched_paths(
    connection: &rusqlite::Connection,
    candidate: &Candidate,
    touched_paths: Option<&BTreeSet<String>>,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        insert_candidate_with_touched_paths_tx(tx, candidate, touched_paths)
    })
}

pub(crate) fn insert_candidate_tx(
    tx: &Transaction<'_>,
    candidate: &Candidate,
) -> Result<(), StoreError> {
    insert_candidate_with_touched_paths_tx(tx, candidate, None)
}

pub(crate) fn insert_candidate_with_touched_paths_tx(
    tx: &Transaction<'_>,
    candidate: &Candidate,
    touched_paths: Option<&BTreeSet<String>>,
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
    let (accepted_seq, accepted_job, accepted_attempt, accepted_operation, acceptance_json) =
        match &candidate.accepted {
            Some(accepted) => (
                Some(sqlite_seq(accepted.seq)?),
                accepted.by_job.as_ref().map(|job| job.job.as_ref()),
                accepted.by_job.as_ref().map(|job| job.attempt),
                accepted.by_operation.as_ref().map(OperationId::as_ref),
                Some(json(accepted)?),
            ),
            None => (None, None, None, None, None),
        };
    let created = allocate_seq(tx)?;
    if let Some(seq) = accepted_seq {
        bump_sequence(tx, Seq(seq as u64))?;
    }
    tx.execute(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq, accepted_seq, accepted_job_id, accepted_attempt, accepted_operation_id, acceptance_json, touched_paths_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![candidate.id.as_ref(), candidate.claim.as_ref(), kind, tree, base, work_diff, content_hash, artifact_type, candidate.spec_version, json(&candidate.lineage)?, created, accepted_seq, accepted_job, accepted_attempt, accepted_operation, acceptance_json, touched_paths.map(json).transpose()?],
    )?;
    let edge = match &candidate.lineage.origin {
        CandidateOrigin::Resync { from, .. } => Some((from.clone(), "resync")),
        CandidateOrigin::ConflictResolution { from, .. } => {
            Some((from.clone(), "conflict_resolution"))
        }
        CandidateOrigin::Archive { from } => Some((from.clone(), "archive")),
        CandidateOrigin::ChildOutput(child) => {
            // The child claim's terminal candidate is its latest accepted candidate, matching
            // `load_children`; a ChildOutput without that authority is malformed, not edge-free.
            let parent: String = tx.query_row(
                "SELECT candidate_id FROM candidates WHERE claim_id = ?1 AND accepted_seq IS NOT NULL ORDER BY accepted_seq DESC, candidate_id LIMIT 1",
                [child.as_ref()], |row| row.get(0),
            ).optional()?.ok_or_else(|| {
                StoreError::InvalidData(format!("ChildOutput claim {child} 沒有 terminal candidate"))
            })?;
            Some((CandidateId::from(parent), "child_output"))
        }
        CandidateOrigin::JobOutput(job) => {
            let parent: Option<String> = tx.query_row(
                "SELECT json_extract(input_manifest_json, '$.candidate_input') FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                params![job.job.as_ref(), job.attempt], |row| row.get(0),
            ).optional()?.flatten();
            parent
                .map(CandidateId::from)
                .filter(|parent| parent != &candidate.id)
                .map(|parent| (parent, "chain_input"))
        }
        CandidateOrigin::Imported => None,
    };
    if let Some((parent, kind)) = edge {
        tx.execute(
            "INSERT INTO candidate_edges(parent_candidate_id, child_candidate_id, kind) VALUES (?1, ?2, ?3)",
            params![parent.as_ref(), candidate.id.as_ref(), kind],
        )?;
    }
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
        "UPDATE candidates SET accepted_seq = ?1, accepted_job_id = ?2, accepted_attempt = ?3, accepted_operation_id = ?4, acceptance_json = ?5 WHERE candidate_id = ?6 AND accepted_seq IS NULL",
        params![sqlite_seq(acceptance.seq)?, acceptance.by_job.as_ref().map(|job| job.job.as_ref()), acceptance.by_job.as_ref().map(|job| job.attempt), acceptance.by_operation.as_ref().map(OperationId::as_ref), json(acceptance)?, candidate.as_ref()],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "candidate 不存在或已接受：{candidate}"
        )));
    }
    bump_sequence(tx, acceptance.seq)
}

/// Register the canonical ref created by a successful `create_candidate_ref` operation.
pub fn insert_candidate_ref(
    connection: &rusqlite::Connection,
    record: &CandidateRefRecord,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        if record.ref_name
            != format!(
                "refs/thala/candidates/{}/{}",
                record.claim, record.candidate
            )
        {
            return Err(StoreError::InvalidData(
                "candidate ref 名稱非 canonical 路徑".into(),
            ));
        }
        require_successful_operation_tx(
            tx,
            &record.created_by,
            "create_candidate_ref",
            &record.claim,
        )?;
        let (operation_candidate, expected_result_kind, expected_result_id): (
            Option<String>,
            Option<String>,
            Option<String>,
        ) = tx.query_row(
            "SELECT candidate_id, expected_result_kind, expected_result_id
             FROM git_operations WHERE operation_id = ?1 AND claim_id = ?2",
            params![record.created_by.as_ref(), record.claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if operation_candidate.as_deref() != Some(record.candidate.as_ref()) {
            return Err(StoreError::InvalidData(
                "create_candidate_ref operation candidate 與 CandidateRefRecord 不一致".into(),
            ));
        }
        if expected_result_kind.as_deref() != Some("result_tree") {
            return Err(StoreError::InvalidData(
                "create_candidate_ref operation 必須宣告 result tree".into(),
            ));
        }
        let candidate_tree: Option<String> = tx.query_row(
            "SELECT tree_id FROM candidates WHERE candidate_id = ?1 AND claim_id = ?2",
            params![record.candidate.as_ref(), record.claim.as_ref()],
            |row| row.get(0),
        )?;
        if candidate_tree
            .as_deref()
            .is_some_and(|tree| Some(tree) != expected_result_id.as_deref())
        {
            return Err(StoreError::InvalidData(
                "create_candidate_ref result tree 與 candidate identity 不一致".into(),
            ));
        }
        if record.recycled_by.is_some() {
            return Err(StoreError::InvalidData(
                "新 candidate ref 不可預先帶 recycled_by".into(),
            ));
        }
        tx.execute(
            "INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by, recycled_by, retain_until_unix) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            params![record.ref_name, record.claim.as_ref(), record.candidate.as_ref(), record.created_by.as_ref(), record.retain_until_unix],
        )?;
        Ok(())
    })
}

/// Recycle a candidate ref only after the domain retention/reference checks pass.
pub fn recycle_candidate_ref(
    connection: &rusqlite::Connection,
    ref_name: &str,
    operation: &OperationId,
    now_unix: i64,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let (claim_text, recycled_by): (String, Option<String>) = tx.query_row(
            "SELECT claim_id, recycled_by FROM candidate_refs WHERE ref_name = ?1",
            [ref_name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if recycled_by.is_some() {
            return Err(StoreError::InvalidData("candidate ref 已回收".into()));
        }
        let claim = ClaimId::from(claim_text);
        require_successful_operation_tx(tx, operation, "recycle_candidate_ref", &claim)?;
        let facts = crate::facts::load_claim_facts_in_transaction(tx, &claim)?;
        let parent_closed = if let Some(parent) = facts.claim.parent.as_ref() {
            Some(tx.query_row(
                "SELECT closure_kind IS NOT NULL FROM claims WHERE claim_id = ?1",
                [parent.as_ref()],
                |row| row.get::<_, bool>(0),
            )?)
        } else {
            None
        };
        let record = facts
            .candidate_refs
            .iter()
            .find(|record| record.ref_name == ref_name)
            .ok_or_else(|| StoreError::InvalidData("candidate ref facts 不存在".into()))?;
        candidate_ref_recyclable(record, &facts, parent_closed, now_unix).map_err(|reason| {
            StoreError::InvalidData(format!("candidate ref 尚不可回收：{reason:?}"))
        })?;
        let changed = tx.execute(
            "UPDATE candidate_refs SET recycled_by = ?1 WHERE ref_name = ?2 AND recycled_by IS NULL",
            params![operation.as_ref(), ref_name],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(
                "candidate ref 不存在或已回收".into(),
            ));
        }
        Ok(())
    })
}

fn require_successful_operation_tx(
    tx: &Transaction<'_>,
    operation: &OperationId,
    expected_kind: &str,
    claim: &ClaimId,
) -> Result<(), StoreError> {
    let valid: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM git_operations WHERE operation_id = ?1 AND claim_id = ?2 AND kind = ?3 AND result_kind = 'succeeded')",
        params![operation.as_ref(), claim.as_ref(), expected_kind],
        |row| row.get(0),
    )?;
    if valid {
        Ok(())
    } else {
        Err(StoreError::InvalidData(format!(
            "git operation {operation} 未成功完成 {expected_kind}"
        )))
    }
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
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell, stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id, generation, state, is_current, terminal_collected, runtime_instance_id, pid, process_start_time, process_group_id, nonce, created_seq, expected_build_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
        params![job.r#ref.job.as_ref(), job.r#ref.attempt, job.claim.as_ref(), job.stage.as_ref(), enum_tag(&job.persona)?, job.agent_model.harness, job.agent_model.model, enum_tag(&job.shell)?, job.stage_contract_digest.to_string(), job.input.digest().to_string(), json(&job.input)?, digest, job.reservation.as_ref(), job.generation, state, i64::from(job.current), i64::from(terminal_collected), runtime_id, pid, start, group, nonce, created_seq, job.input.expected_build.map(|build| build.0.to_string())],
    )?;
    Ok(())
}

/// Insert an evidence observation. Accepted observations receive their own sequence.
pub fn insert_evidence(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        if evidence.accepted {
            validate_evidence_admission_tx(tx, evidence)?;
        }
        insert_evidence_tx(tx, evidence)
    })
}

/// Insert evidence as unaccepted while reserving its accepted sequence for the testkit fixture writer.
#[doc(hidden)]
pub fn insert_evidence_pending(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<Seq, StoreError> {
    if !evidence.accepted {
        return Err(StoreError::InvalidData(
            "insert_evidence_pending 需要 accepted evidence".into(),
        ));
    }
    immediate(connection, |tx| {
        let mut pending = evidence.clone();
        pending.accepted = false;
        insert_evidence_tx(tx, &pending)?;
        let seq = allocate_seq(tx)?;
        u64::try_from(seq)
            .map(Seq)
            .map_err(|_| StoreError::InvalidData(format!("SQLite 序號為負值：{seq}")))
    })
}

/// Insert accepted evidence directly for legacy fixture facts that intentionally predate
/// admission checks. Production code must use `insert_evidence` or `accept_evidence`.
/// This wp4-dev-03 fixture escape hatch is scheduled for `cfg(feature = "fixtures")` in M3.
#[doc(hidden)]
pub fn insert_evidence_fixture_accepted(
    connection: &rusqlite::Connection,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    if !evidence.accepted {
        return Err(StoreError::InvalidData(
            "insert_evidence_fixture_accepted 需要 accepted evidence".into(),
        ));
    }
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
    let (subject_kind, subject_id, subject_right_id) = match &evidence.subject {
        thala_domain::evidence::EvidenceSubject::Candidate(id) => {
            ("candidate", id.as_ref().to_owned(), None)
        }
        thala_domain::evidence::EvidenceSubject::ShipCandidate(id) => {
            ("ship_candidate", id.as_ref().to_owned(), None)
        }
        thala_domain::evidence::EvidenceSubject::Spec(version) => (
            "spec",
            format!("{}:{}", version.spec_id, version.version),
            None,
        ),
        thala_domain::evidence::EvidenceSubject::CandidatePair { left, right } => (
            "candidate_pair",
            left.as_ref().to_owned(),
            Some(right.as_ref()),
        ),
        thala_domain::evidence::EvidenceSubject::Plan { plan, revision } => {
            ("plan", format!("{}@{}", plan, revision), None)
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
    let (verdict, findings, winner) = match &evidence.verdict {
        EvidenceVerdict::Pass => ("pass", "[]".to_owned(), None),
        EvidenceVerdict::Fail { findings } => ("fail", json(findings)?, None),
        EvidenceVerdict::Preferred { winner } => {
            ("preferred", "[]".to_owned(), Some(winner.as_ref()))
        }
    };
    tx.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, subject_right_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, winner_candidate_id, findings_json, provenance_json, freshness_json, accepted, created_seq, accepted_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
        params![evidence.id.as_ref(), evidence.claim.as_ref(), subject_kind, subject_id, subject_right_id, producer_kind, gate, review_round, evidence.origin.job.as_ref(), evidence.origin.attempt, json(&evidence.criteria)?, json(&evidence.required_surfaces)?, verdict, winner, findings, json(&evidence.provenance)?, evidence.freshness.as_ref().map(json).transpose()?, i64::from(evidence.accepted), created_seq, accepted_seq],
    )?;
    Ok(())
}

/// Accept previously unaccepted evidence exactly once.
pub fn accept_evidence(
    connection: &rusqlite::Connection,
    evidence: &EvidenceId,
) -> Result<(), StoreError> {
    immediate(connection, |tx| accept_evidence_tx(tx, evidence))
}

/// Accept staged fixture evidence at its reserved sequence, relying on the G1 trigger for the
/// applied/completed/terminal-exit invariant. Domain-level admissibility remains in
/// `accept_evidence` for production transitions.
#[doc(hidden)]
pub fn accept_evidence_g1_at_seq(
    connection: &rusqlite::Connection,
    evidence: &EvidenceId,
    accepted_seq: Seq,
) -> Result<(), StoreError> {
    immediate(connection, |tx| {
        let producer_kind: String = tx.query_row(
            "SELECT producer_kind FROM evidence WHERE evidence_id = ?1",
            [evidence.as_ref()],
            |row| row.get(0),
        )?;
        if producer_kind != "gate" {
            return Err(StoreError::InvalidData(
                "G1 fixture acceptance 只適用於 gate evidence".into(),
            ));
        }
        let accepted_seq = sqlite_seq(accepted_seq)?;
        let changed = tx.execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = ?1 WHERE evidence_id = ?2 AND accepted = 0",
            params![accepted_seq, evidence.as_ref()],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(format!(
                "evidence 不存在或已接受：{evidence}"
            )));
        }
        bump_sequence(tx, Seq(accepted_seq as u64))?;
        Ok(())
    })
}

fn accept_evidence_tx(tx: &Transaction<'_>, evidence: &EvidenceId) -> Result<(), StoreError> {
    let evidence_rows = crate::facts::load_evidence(tx, &claim_for_evidence_tx(tx, evidence)?)?;
    let value = evidence_rows
        .into_iter()
        .find(|row| row.id == *evidence)
        .ok_or_else(|| StoreError::InvalidData(format!("evidence 不存在：{evidence}")))?;
    validate_evidence_admission_tx(tx, &value)?;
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
}

fn validate_evidence_admission_tx(
    tx: &Transaction<'_>,
    evidence: &Evidence,
) -> Result<(), StoreError> {
    let jobs = crate::facts::load_jobs(tx, &evidence.claim)?;
    let origin = jobs
        .iter()
        .find(|job| job.r#ref == evidence.origin)
        .ok_or_else(|| StoreError::InvalidData("evidence origin job 不存在".into()))?;
    let results = crate::facts::load_job_results(tx, &evidence.claim)?;
    let mut paired_results = Vec::with_capacity(results.len());
    for result in results {
        let (acceptance, mismatch): (String, Option<String>) = tx.query_row(
                "SELECT acceptance, mismatch_json FROM job_results WHERE job_id = ?1 AND attempt = ?2 AND result_seq = ?3",
                params![result.binding.job.job.as_ref(), result.binding.job.attempt, sqlite_seq(result.result_seq)?],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
        let acceptance = match acceptance.as_str() {
            "applied" => ResultAcceptance::Applied,
            "history_only" => ResultAcceptance::HistoryOnly(
                mismatch
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?
                    .unwrap_or_default(),
            ),
            other => {
                return Err(StoreError::InvalidData(format!(
                    "未知 job result acceptance：{other}"
                )))
            }
        };
        paired_results.push((result, acceptance));
    }
    let gates = crate::facts::load_gate_records(tx)?
        .into_iter()
        .map(|record| record.gate)
        .collect::<Vec<_>>();
    let candidates = crate::facts::load_candidates(tx, &evidence.claim)?;
    evidence_admissible(evidence, origin, &paired_results, &gates, &candidates)
        .map_err(|error| StoreError::InvalidData(error.to_string()))?;
    Ok(())
}

fn claim_for_evidence_tx(
    tx: &Transaction<'_>,
    evidence: &EvidenceId,
) -> Result<ClaimId, StoreError> {
    let claim: String = tx.query_row(
        "SELECT claim_id FROM evidence WHERE evidence_id = ?1",
        [evidence.as_ref()],
        |row| row.get(0),
    )?;
    Ok(ClaimId::from(claim))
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
    let (
        original,
        source,
        resolution_digest,
        reviewer_evidence,
        judgment,
        auth_version,
        not_retained_commit,
        not_retained_job,
        not_retained_attempt,
    ) = match &decision.kind {
        DecisionKind::FinalApproval(value) => (
            None,
            Some(value.source_candidate.as_ref()),
            None,
            None,
            None,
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
            None,
            None,
            None,
        ),
        DecisionKind::PlanAdopted { plan_review, .. } => (
            None,
            None,
            None,
            plan_review.as_ref().map(EvidenceId::as_ref),
            None,
            None,
            None,
            None,
            None,
        ),
        DecisionKind::CandidateSelected { selected, .. } => (
            None,
            Some(selected.as_ref()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
        DecisionKind::CandidateNotRetained { commit, job, .. } => (
            None,
            None,
            None,
            None,
            None,
            None,
            Some(commit.to_string()),
            Some(job.job.as_ref()),
            Some(job.attempt),
        ),
        _ => (None, None, None, None, None, None, None, None, None),
    };
    bump_sequence(tx, decision.seq)?;
    let content = match &decision.kind {
        DecisionKind::Reject { reason } => json(&serde_json::json!({"reason": reason.as_str()}))?,
        _ => json(&decision.kind)?,
    };
    tx.execute(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, original_decision_id, source_candidate_id, resolution_diff_digest, reviewer_evidence_id, judgment_id, authorization_version, not_retained_commit, not_retained_job_id, not_retained_attempt, created_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![decision.id.as_ref(), decision.claim.as_ref().map(ClaimId::as_ref), kind, content, original, source, resolution_digest, reviewer_evidence, judgment, auth_version, not_retained_commit, not_retained_job, not_retained_attempt, sqlite_seq(decision.seq)?],
    )?;
    if let DecisionKind::CandidateSelected {
        selected,
        considered,
        ..
    } = &decision.kind
    {
        for candidate in considered.iter().filter(|candidate| *candidate != selected) {
            tx.execute(
                "INSERT INTO candidate_edges(parent_candidate_id, child_candidate_id, kind) VALUES (?1, ?2, 'selection')",
                params![candidate.as_ref(), selected.as_ref()],
            )?;
        }
    }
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
        "INSERT INTO git_operations(operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, candidate_id, requested_seq, result_kind, completed_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, NULL)",
        params![operation.id.as_ref(), operation.claim.as_ref(), enum_tag(&operation.kind)?, target.map(|value| value.repo.as_ref()), target.map(|value| value.branch.as_ref()), operation.expected_source.as_ref().map(ToString::to_string), target.map(|value| value.commit.to_string()), operation.strategy.map(|value| enum_tag(&value)).transpose()?, expected_result_kind, expected_result_id, operation.ship_candidate.as_ref().map(|id| id.as_ref()), operation.candidate.as_ref().map(|id| id.as_ref()), sqlite_seq(operation.requested_seq)?],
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
    let (operation_kind, claim, expected_source, expected_target): (
        String,
        ClaimId,
        Option<CommitId>,
        Option<CommitId>,
    ) = tx.query_row(
        "SELECT kind, claim_id, expected_source_commit, expected_target_commit
         FROM git_operations WHERE operation_id = ?1 AND result_kind IS NULL",
        [operation.as_ref()],
        |row| {
            Ok((
                row.get(0)?,
                ClaimId::from(row.get::<_, String>(1)?),
                row.get::<_, Option<String>>(2)?.map(CommitId::from),
                row.get::<_, Option<String>>(3)?.map(CommitId::from),
            ))
        },
    )?;
    let mut result_candidate = None;
    let mut result_tree = None;
    let mut result_work_diff = None;
    if let ResultValue::Succeeded {
        receipt,
        resync,
        archive,
        completed_seq,
        ..
    } = result
    {
        if operation_kind == "archive" {
            if receipt.is_some() || resync.is_some() {
                return Err(StoreError::InvalidData(
                    "Archive 結果不可攜帶 merge／Resync receipt".into(),
                ));
            }
            if let Some(archive_receipt) = archive {
                let source_commit = expected_source.as_ref().ok_or_else(|| {
                    StoreError::InvalidData("Archive operation 缺少 source commit".into())
                })?;
                let source_id = candidate_for_operation_source_tx(tx, &claim, source_commit)?;
                let source = crate::facts::load_candidates(tx, &claim)?
                    .into_iter()
                    .find(|candidate| candidate.id == source_id)
                    .ok_or_else(|| {
                        StoreError::InvalidData("Archive source candidate 不存在".into())
                    })?;
                let (source_tree, source_base) = match &source.identity {
                    CandidateIdentity::Git { tree, base, .. } => (tree, base),
                    CandidateIdentity::Blob { .. } => {
                        return Err(StoreError::InvalidData(
                            "Archive source candidate 必須是 Git candidate".into(),
                        ))
                    }
                };
                if &archive_receipt.tree == source_tree {
                    return Err(StoreError::InvalidData(
                        "Archive receipt tree 未改變".into(),
                    ));
                }
                let checks = source
                    .accepted
                    .as_ref()
                    .ok_or_else(|| {
                        StoreError::InvalidData("Archive source candidate 尚未採信".into())
                    })?
                    .checks
                    .clone();
                let candidate = Candidate::new(
                    claim.clone(),
                    CandidateIdentity::Git {
                        tree: archive_receipt.tree.clone(),
                        base: source_base.clone(),
                        work_diff: archive_receipt.work_diff.clone(),
                    },
                    source.spec_version,
                    thala_domain::candidate::Lineage {
                        parent: Some(source.id.clone()),
                        origin: CandidateOrigin::Archive {
                            from: source.id.clone(),
                        },
                    },
                    Some(
                        thala_domain::candidate::AcceptanceRecord::new(
                            None,
                            Some(operation.clone()),
                            *completed_seq,
                            checks,
                        )
                        .map_err(|error| StoreError::InvalidData(error.to_string()))?,
                    ),
                );
                insert_candidate_with_touched_paths_tx(
                    tx,
                    &candidate,
                    Some(&archive_receipt.touched_paths),
                )?;
                result_candidate = Some(candidate.id.to_string());
                result_tree = Some(archive_receipt.tree.to_string());
                result_work_diff = Some(archive_receipt.work_diff.to_string());
            }
        } else if archive.is_some() {
            return Err(StoreError::InvalidData(
                "非 Archive 操作不可帶 ArchiveReceipt".into(),
            ));
        }
        match (operation_kind.as_str(), resync) {
            ("resync", Some(receipt)) => {
                let source_commit = expected_source.as_ref().ok_or_else(|| {
                    StoreError::InvalidData("Resync operation 缺少 source commit".into())
                })?;
                let base = expected_target.as_ref().ok_or_else(|| {
                    StoreError::InvalidData("Resync operation 缺少 target commit".into())
                })?;
                let source_id = candidate_for_operation_source_tx(tx, &claim, source_commit)?;
                let source = crate::facts::load_candidates(tx, &claim)?
                    .into_iter()
                    .find(|candidate| candidate.id == source_id)
                    .ok_or_else(|| {
                        StoreError::InvalidData("Resync source candidate 不存在".into())
                    })?;
                let source_work_diff = match &source.identity {
                    CandidateIdentity::Git { work_diff, .. } => work_diff,
                    CandidateIdentity::Blob { .. } => {
                        return Err(StoreError::InvalidData(
                            "Resync source candidate 必須是 Git candidate".into(),
                        ))
                    }
                };
                if source_work_diff != &receipt.work_diff {
                    return Err(StoreError::InvalidData(
                        "Resync work_diff 與 source candidate 不一致".into(),
                    ));
                }
                let checks = source
                    .accepted
                    .as_ref()
                    .ok_or_else(|| {
                        StoreError::InvalidData("Resync source candidate 尚未採信".into())
                    })?
                    .checks
                    .clone();
                let candidate = Candidate::new(
                    claim.clone(),
                    CandidateIdentity::Git {
                        tree: receipt.tree.clone(),
                        base: base.clone(),
                        work_diff: receipt.work_diff.clone(),
                    },
                    source.spec_version,
                    thala_domain::candidate::Lineage {
                        parent: Some(source.id.clone()),
                        origin: CandidateOrigin::Resync {
                            from: source.id,
                            new_base: base.clone(),
                        },
                    },
                    Some(
                        thala_domain::candidate::AcceptanceRecord::new(
                            None,
                            Some(operation.clone()),
                            *completed_seq,
                            checks,
                        )
                        .map_err(|error| StoreError::InvalidData(error.to_string()))?,
                    ),
                );
                insert_candidate_with_touched_paths_tx(
                    tx,
                    &candidate,
                    Some(&receipt.touched_paths),
                )?;
                result_candidate = Some(candidate.id.to_string());
                result_tree = Some(receipt.tree.to_string());
                result_work_diff = Some(receipt.work_diff.to_string());
            }
            ("resync", None) => {
                return Err(StoreError::InvalidData(
                    "Resync 成功結果缺少 ResyncReceipt".into(),
                ))
            }
            (_, Some(_)) => {
                return Err(StoreError::InvalidData(
                    "非 Resync 操作不可帶 ResyncReceipt".into(),
                ))
            }
            (_, None) => {}
        }
    }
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
    let commit = if operation_kind == "resync" {
        match result {
            ResultValue::Succeeded {
                resync: Some(receipt),
                ..
            } => Some(receipt.commit.to_string()),
            _ => None,
        }
    } else if operation_kind == "archive" {
        match result {
            ResultValue::Succeeded {
                archive: Some(receipt),
                ..
            } => Some(receipt.commit.to_string()),
            _ => None,
        }
    } else {
        commit
    };
    let changed = tx.execute(
        "UPDATE git_operations SET result_kind = ?1, receipt_commit = ?2, receipt_tree = ?3, receipt_strategy = ?4, result_ship_candidate_id = ?5, result_pr_number = ?6, failure_json = ?7, completed_seq = ?8, result_candidate_id = ?9, result_tree = ?10, result_work_diff_id = ?11 WHERE operation_id = ?12 AND result_kind IS NULL",
        params![kind, commit, tree, strategy, ship_candidate, pr_number, failure, sqlite_seq(completed)?, result_candidate, result_tree, result_work_diff, operation.as_ref()],
    )?;
    if changed != 1 {
        return Err(StoreError::InvalidData(format!(
            "git operation 不存在或已有結果：{operation}"
        )));
    }
    bump_sequence(tx, completed)
}

fn candidate_for_operation_source_tx(
    tx: &Transaction<'_>,
    claim: &ClaimId,
    source_commit: &CommitId,
) -> Result<CandidateId, StoreError> {
    let mut statement = tx.prepare(
        "SELECT DISTINCT r.candidate_id FROM candidate_refs r
         JOIN git_operations o ON o.operation_id = r.created_by
         WHERE r.claim_id = ?1 AND r.recycled_by IS NULL AND o.expected_source_commit = ?2
           AND o.kind = 'create_candidate_ref' AND o.result_kind = 'succeeded'
         ORDER BY r.candidate_id",
    )?;
    let rows = statement.query_map(params![claim.as_ref(), source_commit.to_string()], |row| {
        row.get::<_, String>(0)
    })?;
    let candidates = rows.collect::<Result<Vec<_>, _>>()?;
    match candidates.as_slice() {
        [candidate] => Ok(CandidateId::from(candidate.as_str())),
        [] => Err(StoreError::InvalidData(format!(
            "source commit {source_commit} 沒有對應的 live candidate ref"
        ))),
        _ => Err(StoreError::InvalidData(format!(
            "source commit {source_commit} 對應多個 candidate ref"
        ))),
    }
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
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json, failure_class, used_skills_json, acceptance, mismatch_json, actual_build_id, terminal_exit) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![result.binding.job.job.as_ref(), result.binding.job.attempt, sqlite_seq(result.result_seq)?, json(&result.binding)?, outcome, payload, failure, json(&result.used_skills)?, acceptance_tag, mismatch, result.binding.actual_build.map(|build| build.0.to_string()), result.terminal_exit],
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
    closure_unix: i64,
    retention_secs: i64,
) -> Result<(), StoreError> {
    close_claim_with_retention(connection, claim, closure, closure_unix, retention_secs)
}

/// Close a claim and set its live candidate-ref retention deadline using caller-supplied time.
pub fn close_claim_with_retention(
    connection: &rusqlite::Connection,
    claim: &ClaimId,
    closure: &Closure,
    closure_unix: i64,
    retention_secs: i64,
) -> Result<(), StoreError> {
    if retention_secs < 0 {
        return Err(StoreError::InvalidData(
            "candidate ref retention_secs 不可為負值".into(),
        ));
    }
    let retain_until = closure_unix
        .checked_add(retention_secs)
        .ok_or_else(|| StoreError::InvalidData("candidate ref retain_until_unix 溢位".into()))?;
    immediate(connection, |tx| {
        let (kind, value) = match closure {
            Closure::Done(_) => ("done", closure_json(closure)?),
            Closure::Reject { .. } => ("reject", closure_json(closure)?),
        };
        let seq = allocate_seq(tx)?;
        let changed = tx.execute(
            "UPDATE claims SET closure_kind = ?1, closure_json = ?2, closure_seq = ?3, closure_unix = ?4 WHERE claim_id = ?5 AND closure_kind IS NULL",
            params![kind, value, seq, closure_unix, claim.as_ref()],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidData(format!(
                "claim 不存在或已結案：{claim}"
            )));
        }
        tx.execute(
            "UPDATE candidate_refs SET retain_until_unix = ?1 WHERE claim_id = ?2 AND recycled_by IS NULL",
            params![retain_until, claim.as_ref()],
        )?;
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

/// Deprecated bulk-fixture compatibility entrypoint. The fixture writer now lives in testkit;
/// callers must use `thala_testkit::builders::write_claim_facts_fixture` instead.
#[doc(hidden)]
pub fn insert_claim_facts(
    _connection: &rusqlite::Connection,
    _facts: &ClaimFacts,
) -> Result<Seq, StoreError> {
    Err(StoreError::InvalidData(
        "bulk facts writer 已移至 thala-testkit::builders::write_claim_facts_fixture".into(),
    ))
}
